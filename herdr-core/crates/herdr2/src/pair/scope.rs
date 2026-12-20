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
    multi_repo: bool,
    multi_repo_before: Option<Candidate>,
}

impl Start {
    pub(super) fn attempt_base(&self) -> Option<&str> {
        (self.provider || self.cleanup.is_some() || self.multi_repo).then_some(&self.before)
    }

    pub(super) fn retained(&self) -> Option<(&str, &str)> {
        self.cleanup.as_ref().map(|(_, name)| (self.before.as_str(), name.as_str()))
    }

    pub(super) fn multi_repo_before(&self) -> Option<&Candidate> {
        self.multi_repo_before.as_ref()
    }

    pub(super) fn retain_for_history(mut self) {
        self.cleanup.take();
    }

    pub(super) fn base(iso: &IsolationCtx) -> Self {
        Self {
            before: iso.base_commit.clone(),
            cleanup: None,
            provider: false,
            multi_repo: false,
            multi_repo_before: None,
        }
    }
    pub(super) async fn capture(iso: &IsolationCtx, reference: Option<String>) -> Result<Self, RpcError> {
        let Some(reference) = reference else {
            return Ok(Self::base(iso));
        };
        let iso = iso.clone();
        tokio::task::spawn_blocking(move || {
            if super::provider::managed(&iso.worktree_dir) {
                let before = super::provider::checkpoint(&iso).map_err(RpcError::internal)?;
                return Ok(Self { before, cleanup: None, provider: true, multi_repo: false, multi_repo_before: None });
            }
            if let Some(manifest) = &iso.multi_repo_manifest {
                let current = crate::worktree::multi_repo::candidate::build_multi_repo_candidate(manifest)
                    .map_err(RpcError::internal)?;
                let before = current.as_ref().map_or_else(|| iso.base_commit.clone(), |c| c.commit.clone());
                return Ok(Self {
                    before,
                    cleanup: None,
                    provider: false,
                    multi_repo: true,
                    multi_repo_before: current,
                });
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
            Ok(Self {
                before,
                provider: false,
                cleanup: Some((iso.repo_root, reference)),
                multi_repo: false,
                multi_repo_before: None,
            })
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
    let multi_repo_before = start.multi_repo_before.clone();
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
        if let Some(manifest) = &iso.multi_repo_manifest {
            let candidate = crate::worktree::multi_repo::candidate::build_multi_repo_candidate(manifest)
                .map_err(|e| RpcError::internal(format!("multi-repository candidate rejected: {e}")))?;
            if let Some(candidate) = &candidate {
                crate::worktree::multi_repo::validate_multi_repo_candidate(candidate).map_err(RpcError::internal)?;
            }
            let mut result = Scoped {
                repo: iso.repo_root.clone(),
                candidate,
                has_attempt_changes: false,
                unhinted: vec![],
                reverted: vec![],
            };
            let changes = if before == iso.base_commit {
                result.candidate.as_ref().map(|c| c.changed_files.clone()).unwrap_or_default()
            } else {
                match &result.candidate {
                    Some(current) => crate::worktree::multi_repo::candidate::multi_repo_changed_files_between(
                        multi_repo_before.as_ref(),
                        current,
                    )
                    .map_err(RpcError::internal)?,
                    None => multi_repo_before
                        .as_ref()
                        .map(|previous| previous.changed_files.clone())
                        .unwrap_or_default(),
                }
            };
            result.has_attempt_changes = !changes.is_empty();
            if hints.is_empty() {
                return Ok(result);
            }
            result.unhinted = if strict {
                changes.iter().filter(|f| outside(&f.path, &hints)).map(|f| f.path.clone()).collect()
            } else {
                compute_unhinted_files(&changed_file_stats(&changes), &hints)
            };
            if strict && !result.unhinted.is_empty() {
                return Err(RpcError::invalid_params(format!(
                    "multi-repository task-branch scope exceeded, retained for repair — revert or move the out-of-scope edits on the aggregate task branches: {}",
                    result.unhinted.join(", ")
                )));
            }
            return Ok(result);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair::isolation::ensure_dispatch_isolation;
    use crate::pair::types::{PairBinding, PairSubSpec};
    use crate::worktree::multi_repo::candidate::{
        multi_repo_candidate_patch, multi_repo_changed_files_between, validate_multi_repo_candidate,
    };
    use std::fs;
    use std::process::Command;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = crate::test_tmp().join(format!("h2-pair-scope-{label}-{}", crate::platform::random_hex()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn run_git(dir: &std::path::Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} in {} failed: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn init_repo(path: &std::path::Path) {
        fs::create_dir_all(path).unwrap();
        run_git(path, &["init", "-b", "main"]);
        fs::write(path.join("README.md"), "base\n").unwrap();
        run_git(path, &["add", "."]);
        run_git(path, &["commit", "-m", "base"]);
        run_git(path, &["config", "herdr2.pairDelivery", "commits"]);
    }

    fn commit_file(worktree: &std::path::Path, name: &str, content: &str) {
        fs::write(worktree.join(name), content).unwrap();
        run_git(worktree, &["add", name]);
        run_git(worktree, &["commit", "-m", &format!("change {name}")]);
    }

    async fn setup_iso(label: &str) -> (Scratch, IsolationCtx) {
        let scratch = Scratch::new(label);
        let workspace = scratch.path.join("workspace");
        let state_dir = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state_dir).unwrap();
        init_repo(&workspace.join("A1"));
        init_repo(&workspace.join("group/A2"));
        let binding: PairBinding = serde_json::from_value(serde_json::json!({
            "mainAddr": "t1",
            "cwd": workspace.to_string_lossy(),
            "spec": PairSubSpec::with_agent("fake"),
            "boundMs": 1,
            "updatedMs": 1
        }))
        .unwrap();
        let decision = ensure_dispatch_isolation(&state_dir, &binding, false, "dp_scope_task", true, false).unwrap();
        assert!(decision.ctx.multi_repo_manifest.is_some());
        (scratch, decision.ctx)
    }

    #[tokio::test]
    async fn pins_validated_aggregate_candidate_and_previews_prefixed_diff() {
        let (_scratch, iso) = setup_iso("pin").await;
        let manifest = iso.multi_repo_manifest.as_ref().unwrap();
        let a1 = &manifest.repos[0];
        let a2 = &manifest.repos[1];
        fs::write(a1.worktree_path.join("README.md"), "A1 change\n").unwrap();
        run_git(&a1.worktree_path, &["add", "README.md"]);
        run_git(&a1.worktree_path, &["commit", "-m", "a1 readme"]);
        commit_file(&a1.worktree_path, "only-a1.txt", "a1\n");
        fs::write(a2.worktree_path.join("README.md"), "A2 change\n").unwrap();
        run_git(&a2.worktree_path, &["add", "README.md"]);
        run_git(&a2.worktree_path, &["commit", "-m", "a2 readme"]);

        let start = Start::capture(&iso, None).await.unwrap();
        let scoped = pin(&iso, &start, &[], false, false).await.unwrap();
        let candidate = scoped.candidate.as_ref().expect("aggregate candidate pinned");
        validate_multi_repo_candidate(candidate).unwrap();
        candidate.validate().unwrap();
        let multi = candidate.multi_repo.as_ref().unwrap();
        assert_eq!(multi.repos.len(), 2);
        assert_eq!(
            candidate.changed_files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            vec!["A1/README.md", "A1/only-a1.txt", "group/A2/README.md"]
        );
        assert_eq!(scoped.unhinted, Vec::<String>::new());

        let patch = multi_repo_candidate_patch(candidate, None, None).unwrap();
        assert!(patch.contains("diff --git a/A1/README.md b/A1/README.md"), "{patch}");
        assert!(patch.contains("diff --git a/A1/only-a1.txt b/A1/only-a1.txt"), "{patch}");
        assert!(patch.contains("diff --git a/group/A2/README.md b/group/A2/README.md"), "{patch}");
        let a1_only = multi_repo_candidate_patch(candidate, None, Some("A1")).unwrap();
        assert!(a1_only.contains("a/A1/README.md"), "{a1_only}");
        assert!(!a1_only.contains("group/A2"), "{a1_only}");
        let one_path = multi_repo_candidate_patch(candidate, None, Some("group/A2/README.md")).unwrap();
        assert!(one_path.contains("a/group/A2/README.md"), "{one_path}");
        assert!(!one_path.contains("A1/"), "{one_path}");

        let error =
            match pin(&iso, &start, &["A1/README.md".to_string(), "A1/only-a1.txt".to_string()], true, false).await {
                Ok(_) => panic!("expected strict scope violation"),
                Err(error) => error,
            };
        assert_eq!(error.kind, "invalid_params");
        assert!(error.message.contains("multi-repository task-branch scope exceeded"), "{}", error.message);
        assert!(error.message.contains("group/A2/README.md"), "{}", error.message);

        let all_hints = candidate.changed_files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        let scoped = pin(&iso, &start, &all_hints, true, false).await.unwrap();
        assert!(scoped.unhinted.is_empty());
        assert!(scoped.candidate.is_some());
    }

    #[tokio::test]
    async fn rework_attempt_captures_aggregate_baseline_and_delta() {
        let (_scratch, iso) = setup_iso("rework").await;
        let manifest = iso.multi_repo_manifest.as_ref().unwrap();
        commit_file(&manifest.repos[0].worktree_path, "first.txt", "first\n");
        let first_start = Start::capture(&iso, None).await.unwrap();
        let first_scoped = pin(&iso, &first_start, &[], false, false).await.unwrap();
        let first = first_scoped.candidate.clone().unwrap();
        validate_multi_repo_candidate(&first).unwrap();

        let second_start = Start::capture(&iso, Some("refs/heads/unused".into())).await.unwrap();
        assert!(second_start.retained().is_none(), "multi-repo does not create a single-repo ref");
        assert_eq!(second_start.attempt_base(), Some(first.commit.as_str()));
        assert_eq!(second_start.multi_repo_before(), Some(&first));

        commit_file(&manifest.repos[1].worktree_path, "second.txt", "second\n");
        let scoped = pin(&iso, &second_start, &["group/A2/second.txt".to_string()], true, false).await.unwrap();
        let second = scoped.candidate.as_ref().unwrap();
        validate_multi_repo_candidate(second).unwrap();
        assert_ne!(second.commit, first.commit);
        assert_eq!(second.base_commit, first.base_commit);
        assert!(scoped.has_attempt_changes);
        assert!(scoped.unhinted.is_empty());
        let delta = multi_repo_changed_files_between(Some(&first), second).unwrap();
        assert_eq!(delta.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["group/A2/second.txt"]);
        let patch = multi_repo_candidate_patch(second, Some(&first), None).unwrap();
        assert!(patch.contains("a/group/A2/second.txt"), "{patch}");
        assert!(!patch.contains("first.txt"), "{patch}");
        assert!(!patch.contains("README.md"), "{patch}");
    }
}
