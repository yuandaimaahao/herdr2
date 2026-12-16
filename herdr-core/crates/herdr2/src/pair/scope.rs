//! A task's candidate is cumulative. File limits apply to this attempt's edits only.
use super::isolation::{IsolationCtx, changed_file_stats};
use super::verify::{
    compute_unhinted_files, glob_matches, restore_paths_from_pre_ref, select_collateral_paths_to_revert,
};
use crate::rpc::RpcError;
use crate::worktree::{self, Candidate};
use std::path::PathBuf;

pub(super) fn validate_hints(hints: &[String], strict: bool) -> Result<(), RpcError> {
    if strict
        && (hints.is_empty()
            || hints.iter().any(|hint| {
                let path = hint.trim().replace('\\', "/");
                path.starts_with('/')
                    || path.as_bytes().get(1) == Some(&b':')
                    || path.split('/').any(|part| part == "..")
                    || path.split('/').all(|part| part.is_empty() || part == ".")
            }))
    {
        return Err(RpcError::invalid_params("--strict-files requires relative --files paths inside the repository"));
    }
    Ok(())
}

fn normalized(hints: &[String], subdir: &str) -> Vec<String> {
    hints
        .iter()
        .map(|hint| {
            let path = hint.trim().replace('\\', "/");
            let clean = path.split('/').filter(|part| !part.is_empty() && *part != ".").collect::<Vec<_>>().join("/");
            let rel = clean.as_str();
            if rel.is_empty() {
                return String::new();
            }
            if subdir.is_empty() || rel == subdir || rel.strip_prefix(subdir).is_some_and(|rest| rest.starts_with('/'))
            {
                rel.to_owned()
            } else {
                format!("{subdir}/{rel}")
            }
        })
        .filter(|p| !p.is_empty())
        .collect()
}

fn outside(path: &str, hints: &[String]) -> bool {
    !hints.iter().any(|hint| {
        path == hint
            || path.strip_prefix(hint).is_some_and(|r| r.starts_with('/'))
            || (hint.contains(['*', '?']) && glob_matches(hint.as_bytes(), path.as_bytes()))
    })
}

/// Keep the exact initial tree reachable until the round ends. Reuse the
/// per-dispatch pre-ref namespace so startup can also clean up interrupted pins.
pub(super) struct Start {
    before: String,
    cleanup: Option<(PathBuf, String)>,
    provider: bool,
}

impl Start {
    pub(super) fn attempt_base(&self) -> Option<&str> {
        (self.provider || self.cleanup.is_some()).then_some(&self.before)
    }

    pub(super) fn retained(&self) -> Option<(&str, &str)> {
        self.cleanup.as_ref().map(|(_, name)| (self.before.as_str(), name.as_str()))
    }

    pub(super) fn retain_for_history(mut self) {
        self.cleanup.take();
    }

    pub(super) fn base(iso: &IsolationCtx) -> Self {
        Self { before: iso.base_commit.clone(), cleanup: None, provider: false }
    }
    pub(super) async fn capture(iso: &IsolationCtx, reference: Option<String>) -> Result<Self, RpcError> {
        let Some(reference) = reference else {
            return Ok(Self::base(iso));
        };
        let iso = iso.clone();
        tokio::task::spawn_blocking(move || {
            if super::provider::managed(&iso.worktree_dir) {
                let pin = super::provider::pin(&iso).map_err(RpcError::internal)?;
                return Ok(Self { before: pin.commit, cleanup: None, provider: true });
            }
            // Task-branch mode: commits are the reference — record the chain HEAD directly
            // instead of pinning a temp tree (no temp-index `git add -A` on this path).
            let before = if iso.task_branch.is_some() {
                worktree::git_head_of(&iso.worktree_dir)
                    .map_err(|e| RpcError::internal(format!("failed reading the task branch HEAD: {e}")))?
            } else {
                let (before, _) = worktree::pin_tree(&iso.worktree_dir, &iso.base_commit)
                    .map_err(|e| RpcError::internal(format!("failed pinning attempt start: {e}")))?;
                before
            };
            crate::checkpoint::run_git_bytes(&iso.repo_root, &["update-ref", &reference, &before, ""], &[], None)
                .map_err(RpcError::internal)?;
            Ok(Self { before, provider: false, cleanup: Some((iso.repo_root, reference)) })
        })
        .await
        .map_err(|e| RpcError::internal(e.to_string()))?
    }
}

impl Drop for Start {
    fn drop(&mut self) {
        if let Some((root, reference)) = self.cleanup.take() {
            super::spawn_delete_pair_refs(root.to_string_lossy().into_owned(), vec![reference]);
        }
    }
}

/// Own the temporary ref until the dispatch record takes responsibility for it.
/// On an early error, superseded dispatch or failed re-pin, the checkout survives.
#[derive(Default)]
pub(super) struct Scoped {
    repo: PathBuf,
    pub has_attempt_changes: bool,
    pub candidate: Option<Candidate>,
    pub unhinted: Vec<String>,
    pub reverted: Vec<String>,
}

impl Drop for Scoped {
    fn drop(&mut self) {
        if let Some(old) = self.candidate.take() {
            let _ = worktree::drop_candidate_ref(&self.repo, &old);
        }
    }
}

pub(super) async fn pin(
    iso: &IsolationCtx,
    start: &Start,
    hints: &[String],
    strict: bool,
    lenient: bool,
) -> Result<Scoped, RpcError> {
    let iso = iso.clone();
    let hints = normalized(hints, &iso.exec_subdir);
    let before = start.before.clone();
    tokio::task::spawn_blocking(move || {
        let dir = &iso.worktree_dir;
        if super::provider::managed(dir) {
            let c = super::provider::pin(&iso).map_err(RpcError::internal)?;
            let changes = if before == iso.base_commit {
                c.changed_files.clone()
            } else {
                super::provider::diff(&iso.repo_root, &c.commit, Some(&before), None).map_err(RpcError::internal)?.files
            };
            // A retry must not carry out-of-scope edits from a failed strict round.
            let scope = if strict { &c.changed_files } else { &changes };
            let unhinted: Vec<_> = scope
                .iter()
                .filter(|f| !hints.is_empty() && outside(&f.path, &hints))
                .map(|f| f.path.clone())
                .collect();
            if strict && !unhinted.is_empty() {
                return Err(RpcError::invalid_params(format!(
                    "Provider scope exceeded, retained for repair: {}",
                    unhinted.join(", ")
                )));
            }
            return Ok(Scoped {
                repo: iso.repo_root,
                has_attempt_changes: !changes.is_empty(),
                unhinted,
                reverted: vec![],
                candidate: (!c.changed_files.is_empty()).then_some(c),
            });
        }
        if let Some(branch) = iso.task_branch.clone() {
            // Commit-mode delivery: the candidate IS the task-branch HEAD. Core never stages,
            // commits or reverts anything here — strict scope violations block the delivery and
            // go back to the worker; plain hints stay advisory exactly like the legacy path.
            let capture = || {
                worktree::pin_branch_candidate(
                    dir,
                    &iso.base_commit,
                    &iso.target_branch,
                    &branch,
                    iso.prev_candidate.as_deref(),
                    lenient,
                )
                .map_err(|e| RpcError::internal(format!("task-branch delivery rejected: {e}")))
            };
            let mut result = Scoped {
                repo: iso.repo_root.clone(),
                candidate: capture()?,
                has_attempt_changes: false,
                unhinted: vec![],
                reverted: vec![],
            };
            let after = result.candidate.as_ref().map_or(&iso.base_commit, |c| &c.commit);
            // The worker may undo prior edits, so the attempt delta is measured against the
            // turn's start reference regardless of whether hints were supplied.
            let changes = if before == iso.base_commit {
                result.candidate.as_ref().map(|c| c.changed_files.clone()).unwrap_or_default()
            } else {
                worktree::changed_files_between(dir, &before, after).map_err(RpcError::internal)?
            };
            result.has_attempt_changes = !changes.is_empty();
            if hints.is_empty() {
                return Ok(result);
            }
            result.unhinted = if strict {
                // A refused delivery can leave commits on this branch. Do not let another
                // attempt silently grandfather those files into the allowed scope.
                let delivered = iso.prev_candidate.as_ref().unwrap_or(&iso.base_commit);
                let scope = if delivered == &before {
                    changes
                } else {
                    worktree::changed_files_between(dir, delivered, after).map_err(RpcError::internal)?
                };
                scope.into_iter().filter(|f| outside(&f.path, &hints)).map(|f| f.path).collect()
            } else {
                compute_unhinted_files(&changed_file_stats(&changes), &hints)
            };
            if strict && !result.unhinted.is_empty() {
                return Err(RpcError::invalid_params(format!(
                    "task-branch scope exceeded, retained for repair — revert or move the out-of-scope edits on task branch {branch}: {}",
                    result.unhinted.join(", ")
                )));
            }
            return Ok(result);
        }
        let capture = || {
            worktree::pin_candidate(dir, &iso.base_commit, &iso.target_branch)
                .map_err(|e| RpcError::internal(format!("failed pinning isolated worktree: {e}")))
        };
        let mut result = Scoped {
            repo: iso.repo_root.clone(),
            candidate: capture()?,
            has_attempt_changes: false,
            unhinted: vec![],
            reverted: vec![],
        };
        if hints.is_empty() {
            return Ok(result);
        }
        let after = result.candidate.as_ref().map_or(&iso.base_commit, |c| &c.commit);
        // The worker may undo all prior edits. In that case the end tree is the
        // task base, and there is still an attempt delta to inspect.
        let changes = if before == iso.base_commit {
            result.candidate.as_ref().map(|c| c.changed_files.clone()).unwrap_or_default()
        } else {
            worktree::changed_files_between(dir, &before, after).map_err(RpcError::internal)?
        };
        result.has_attempt_changes = !changes.is_empty();
        result.unhinted = if strict {
            changes.iter().filter(|f| outside(&f.path, &hints)).map(|f| f.path.clone()).collect()
        } else {
            compute_unhinted_files(&changed_file_stats(&changes), &hints)
        };
        result.reverted = select_collateral_paths_to_revert(&result.unhinted, &hints, strict);
        if !result.reverted.is_empty() {
            worktree::check_workspace(dir, &iso.base_commit, result.candidate.as_ref()).map_err(RpcError::internal)?;
            restore_paths_from_pre_ref(&dir.to_string_lossy(), &before, after, &result.reverted)
                .map_err(RpcError::internal)?;
            if let Some(old) = result.candidate.take() {
                let _ = worktree::drop_candidate_ref(&iso.repo_root, &old);
            }
            result.candidate = capture()?;
            let clean = result.candidate.as_ref().map_or(&iso.base_commit, |c| &c.commit);
            let remaining = worktree::changed_files_between(dir, &before, clean).map_err(RpcError::internal)?;
            result.has_attempt_changes = !remaining.is_empty();
            if remaining.iter().any(|f| result.reverted.contains(&f.path) || (strict && outside(&f.path, &hints))) {
                return Err(RpcError::internal("workspace changed during scope restoration"));
            }
            result.unhinted.retain(|p| !result.reverted.contains(p));
        }
        Ok(result)
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?
}

/// Candidate refs can be released on merge or redispatch. Keep an independent
/// per-dispatch ref until the matching history record is evicted or unbound.
pub(super) fn retain_commit(
    runtime: &super::PairRuntime,
    main: &str,
    id: &str,
    iso: &IsolationCtx,
    candidate: &Candidate,
) -> Result<String, RpcError> {
    let name = super::pair_checkpoint_ref(&runtime.session_slug, main, id, "post");
    crate::checkpoint::run_git_bytes(&iso.repo_root, &["update-ref", &name, &candidate.commit, ""], &[], None)
        .map_err(RpcError::internal)?;
    Ok(name)
}
