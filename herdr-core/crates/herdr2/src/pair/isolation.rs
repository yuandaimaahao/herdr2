//! One daemon-owned checkout per binding keeps both agents in their original cwd.
//! Concluded tasks refresh in place on the next dispatch. Repairs keep their
//! edits and pinned base. Pending candidates block replacement until resolved.

use crate::rpc::RpcError;
use crate::runtime::now_ms;
use crate::worktree::visibility::View;
use std::path::{Path, PathBuf};

use super::types::PairBinding;

/// Isolation context captured at dispatch start and carried through finalization.
#[derive(Clone, Debug)]
pub(crate) struct IsolationCtx {
    /// Daemon-owned detached worktree directory the sub-agent executes in.
    pub worktree_dir: PathBuf,
    /// Owner repository root (kept for discard/lifecycle calls).
    pub repo_root: PathBuf,
    /// Commit the worktree is detached at — the immutable pin base.
    pub base_commit: String,
    /// Owner branch recorded at worktree creation (fast-forward merge target). Persisted on
    /// the binding so repairs keep the original target even if the owner switches branches.
    pub target_branch: String,
    /// Owner sub-directory (repo-relative, `""` for the root) mirrored into the worktree for
    /// the spawned sub-agent cwd.
    pub exec_subdir: String,
    pub notice: String,
}

impl IsolationCtx {
    /// cwd the sub-agent process executes in: the owner subdirectory
    /// preserved inside the isolated worktree.
    pub fn exec_cwd(&self) -> PathBuf {
        let dir = if self.exec_subdir.is_empty() {
            self.worktree_dir.clone()
        } else {
            self.worktree_dir.join(&self.exec_subdir)
        };
        if !dir.exists() {
            let _ = std::fs::create_dir_all(&dir);
        }
        dir
    }

    /// Exec cwd as a display string.
    pub fn exec_cwd_string(&self) -> String {
        self.exec_cwd().to_string_lossy().into_owned()
    }
}

/// Result of the pre-dispatch isolation decision.
#[derive(Clone, Debug)]
pub(crate) struct IsolationDecision {
    pub ctx: IsolationCtx,
    /// True when a brand-new worktree was created (forces a fresh sub-agent spawn in it).
    pub freshly_created: bool,
    pub continuing: bool,
}

/// Result of preparing the isolated checkout for a worker-mode exploration.
#[derive(Clone, Debug)]
pub(super) struct ExploreDecision {
    pub ctx: IsolationCtx,
    /// True when existing pending/rework edits are retained and investigated as-is.
    pub preserved: bool,
}

/// Root directory owning all Pair worktrees for this daemon pair dir (`<state>/pair/worktrees`).
pub(crate) fn worktrees_root(pair_dir: &std::path::Path) -> PathBuf {
    pair_dir.join("worktrees")
}

/// Legacy double-nested directory (`<state>/pair/pair/worktrees`) created by earlier versions.
/// Kept read/governance-compatible in place without migrating live checkouts.
pub(crate) fn legacy_worktrees_root(pair_dir: &std::path::Path) -> PathBuf {
    pair_dir.join("pair").join("worktrees")
}

/// Record statuses that mean "the pending worktree is still this subtask's active workspace"
/// and a follow-up (repair / rework) dispatch must continue in it without losing work.
pub(super) fn repairable_status(status: &str) -> bool {
    matches!(
        status,
        "workspace_changed"
            | "manual_required"
            | "verify_failed"
            | "changes_requested"
            | "blocked"
            | "rejected"
            | "timeout"
            | "error"
            | "recovery_failed"
    )
}

/// Newest record sharing this worktree (decisions never read a stale older record).
fn newest_record_for<'a>(binding: &'a PairBinding, active: &str) -> Option<&'a super::types::PairDispatchRecord> {
    binding.history.iter().rev().find(|r| r.worktree.as_deref() == Some(active))
}

pub(super) fn needs_resolution(binding: &PairBinding, dir: &str) -> bool {
    newest_record_for(binding, dir)
        .is_some_and(|r| matches!(r.status.as_str(), "dispatching" | "pending") || repairable_status(&r.status))
}

impl super::PairRuntime {
    /// The caller holds the per-main lifecycle lock. Keep slow Git I/O off
    /// both the runtime thread and the shared Pair state lock.
    pub(super) async fn prepare_checkout(
        &self,
        binding: PairBinding,
        new_task: bool,
    ) -> Result<(PairBinding, IsolationDecision), RpcError> {
        let state = self.state_dir();
        let main = binding.main_addr.clone();
        let bound = binding.bound_ms;
        let decision = tokio::task::spawn_blocking(move || ensure_dispatch_isolation(&state, &binding, new_task))
            .await
            .map_err(|e| RpcError::internal(format!("worktree preparation failed: {e}")))??;
        let ctx = &decision.ctx;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if decision.freshly_created
            && super::provider::managed(&ctx.worktree_dir)
            && let Some(old) =
                inner.state.bindings.get(&main).filter(|b| b.bound_ms == bound && b.active_worktree.is_some()).cloned()
        {
            self.retire_checkout(&mut inner.state, &old);
        }
        let Some(b) = inner.state.bindings.get_mut(&main).filter(|b| b.bound_ms == bound) else {
            drop(inner);
            if decision.freshly_created {
                let _ = crate::worktree::discard_owned_worktree(&ctx.repo_root, &ctx.worktree_dir);
            }
            return Err(RpcError::invalid_params("binding closed while preparing its checkout"));
        };
        if !decision.continuing {
            b.consecutive_failures = 0;
            b.last_review_main_turn = None;
            b.review_round = 0;
            b.review_base_ref = None;
            b.review_handoff_turn = None;
        }
        b.active_worktree = Some(ctx.worktree_dir.to_string_lossy().into_owned());
        b.active_worktree_base = Some(ctx.base_commit.clone());
        b.active_worktree_branch = Some(ctx.target_branch.clone());
        b.active_worktree_subdir = Some(ctx.exec_subdir.clone());
        let updated = b.clone();
        self.persist_state_locked(&inner.state);
        Ok((updated, decision))
    }

    /// Prepares the isolated checkout for a read-only worker investigation without starting a
    /// dispatch, creating a candidate, or mutating history/review/rework counters. Existing
    /// pending or rework edits and their base are preserved; an idle checkout is refreshed to
    /// the current owner baseline.
    pub(super) async fn prepare_explore_checkout(
        &self,
        binding: PairBinding,
    ) -> Result<(PairBinding, ExploreDecision), RpcError> {
        let state = self.state_dir();
        let main = binding.main_addr.clone();
        let bound = binding.bound_ms;
        let decision = tokio::task::spawn_blocking(move || ensure_explore_isolation(&state, &binding))
            .await
            .map_err(|e| RpcError::internal(format!("explore worktree preparation failed: {e}")))??;
        let ctx = &decision.ctx;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(b) = inner.state.bindings.get_mut(&main).filter(|b| b.bound_ms == bound) else {
            return Err(RpcError::invalid_params("binding closed while preparing its checkout"));
        };
        let wt = ctx.worktree_dir.to_string_lossy().into_owned();
        let same_subdir = b.active_worktree_subdir.as_deref().unwrap_or("") == ctx.exec_subdir;
        let changed = b.active_worktree.as_deref() != Some(wt.as_str())
            || b.active_worktree_base.as_deref() != Some(ctx.base_commit.as_str())
            || b.active_worktree_branch.as_deref() != Some(ctx.target_branch.as_str())
            || !same_subdir;
        if changed {
            b.active_worktree = Some(wt);
            b.active_worktree_base = Some(ctx.base_commit.clone());
            b.active_worktree_branch = Some(ctx.target_branch.clone());
            b.active_worktree_subdir = Some(ctx.exec_subdir.clone());
            b.updated_ms = now_ms();
            b.last_active_ms = b.updated_ms;
        }
        let updated = b.clone();
        if changed {
            self.persist_state_locked(&inner.state);
        }
        drop(inner);
        Ok((updated, decision))
    }
}

/// Preserves an existing pending/rework checkout (worker or provider) for read-only
/// investigation. Returns `Ok(None)` for idle/concluded bindings so the normal dispatch
/// isolation path can refresh or create the checkout from the current owner baseline.
fn explore_retained_worktree(binding: &PairBinding) -> Result<Option<ExploreDecision>, RpcError> {
    let provider = super::provider::bound(Path::new(&binding.cwd))
        || binding.active_worktree.as_ref().is_some_and(|d| super::provider::managed(Path::new(d)));
    let Some(active) = binding.active_worktree.as_deref() else { return Ok(None) };
    let newest = newest_record_for(binding, active);
    if provider {
        let Some(newest) = newest else { return Ok(None) };
        if !super::provider::managed(Path::new(active)) {
            return Err(RpcError::invalid_params("workspace provider changed; unbind first"));
        }
        if newest.status != "pending" && !repairable_status(&newest.status) {
            return Err(RpcError::new(
                "cannot_isolate",
                "worker exploration on a workspace provider supports the active task checkout only",
                "resolve or dispatch a new task first, or use `--mode restricted`",
            ));
        }
        let ctx = super::provider::retained(binding, PathBuf::from(active))?;
        return Ok(Some(ExploreDecision { ctx, preserved: true }));
    }
    let Some(newest) = newest else { return Ok(None) };
    if newest.status != "pending" && !repairable_status(&newest.status) {
        return Ok(None);
    }
    let dir = PathBuf::from(active);
    if dir.symlink_metadata().is_err() {
        return Err(RpcError::new(
            "unavailable",
            format!("isolated worktree {active} is missing for dispatch {} ({})", newest.id, newest.status),
            "restore or resolve the retained checkout before exploring",
        ));
    }
    let norm = crate::worktree::normalize_owner(Path::new(&binding.cwd)).map_err(|e| {
        RpcError::new(
            "cannot_isolate",
            format!(
                "Pair requires an isolated Git worktree, but the bound cwd {} cannot be isolated: {e}",
                binding.cwd
            ),
            "initialize the workspace as a Git repository with at least one commit, then retry",
        )
    })?;
    crate::worktree::validate_owned_worktree(&norm.repo_root, &dir).map_err(RpcError::internal)?;
    let Some(target_branch) = binding.active_worktree_branch.clone().or(norm.branch.clone()) else {
        return Err(RpcError::new(
            "cannot_isolate",
            "Pair requires a checked-out target branch",
            "check out the main agent's target branch first",
        ));
    };
    let base_commit = binding
        .active_worktree_base
        .clone()
        .or_else(|| newest.candidate.as_ref().map(|c| c.base_commit.clone()))
        .ok_or_else(|| RpcError::internal(format!("isolated worktree {active} lost its base commit")))?;
    let notice = if newest.status == "pending" {
        format!("Read-only investigation of the pending candidate at base {base_commit}.")
    } else {
        crate::worktree::reuse::continuation(&base_commit)
    };
    Ok(Some(ExploreDecision {
        ctx: IsolationCtx {
            worktree_dir: dir,
            repo_root: norm.repo_root,
            notice,
            base_commit,
            target_branch,
            exec_subdir: norm.subdir,
        },
        preserved: true,
    }))
}

/// Resolves the checkout a worker-mode investigation should use: pending/rework worktrees are
/// preserved as-is, while idle/concluded bindings reuse the dispatch isolation path so they see
/// the current owner baseline with the same data-safety gates.
fn ensure_explore_isolation(state_dir: &Path, binding: &PairBinding) -> Result<ExploreDecision, RpcError> {
    if let Some(decision) = explore_retained_worktree(binding)? {
        return Ok(decision);
    }
    let decision = ensure_dispatch_isolation(state_dir, binding, false)?;
    Ok(ExploreDecision { ctx: decision.ctx, preserved: false })
}

/// Resolves or creates the isolated worktree for a new dispatch. Fails closed when the owner
/// path is not a Git work tree with a HEAD commit on a named branch.
pub(crate) fn ensure_dispatch_isolation(
    state_dir: &std::path::Path,
    binding: &PairBinding,
    new_task: bool,
) -> Result<IsolationDecision, RpcError> {
    if super::provider::bound(std::path::Path::new(&binding.cwd))
        || binding.active_worktree.as_ref().is_some_and(|d| super::provider::managed(std::path::Path::new(d)))
    {
        return super::provider::prepare(state_dir, binding, new_task);
    }
    let norm = crate::worktree::normalize_owner(std::path::Path::new(&binding.cwd)).map_err(|e| {
        RpcError::new(
            "cannot_isolate",
            format!(
                "Pair v2 requires an isolated Git worktree, but the bound cwd {} cannot be isolated: {e}",
                binding.cwd
            ),
            "initialize the workspace as a Git repository with at least one commit, then re-dispatch",
        )
    })?;

    if norm.branch.is_none() {
        return Err(RpcError::new(
            "cannot_isolate",
            "Pair requires a checked-out target branch",
            "check out the main agent's target branch first",
        ));
    }
    if let Some(active) = binding.active_worktree.clone() {
        let worktree_dir = PathBuf::from(&active);
        let newest = newest_record_for(binding, &active);
        let last_status = newest.map(|r| r.status.clone());
        match last_status.as_deref() {
            Some(status) if repairable_status(status) => {
                if !new_task && binding.review_handoff_turn.is_some() {
                    return Err(RpcError::new(
                        "review_handoff",
                        "review reached its round limit for this task",
                        "finish the task in main, or pass --new-task for an unrelated assignment",
                    ));
                }
                crate::worktree::validate_owned_worktree(&norm.repo_root, &worktree_dir).map_err(RpcError::internal)?;
                // Repair: same worktree, persisted base + branch (creation-authoritative).
                let base_commit = binding
                    .active_worktree_base
                    .clone()
                    .or_else(|| newest.and_then(|r| r.candidate.as_ref().map(|c| c.base_commit.clone())))
                    .ok_or_else(|| RpcError::internal(format!("isolated worktree {active} lost its base commit")))?;
                let target_branch = binding
                    .active_worktree_branch
                    .clone()
                    .ok_or_else(|| RpcError::internal(format!("isolated worktree {active} lost its target branch")))?;
                if new_task {
                    // Explicitly switching tasks must not silently destroy unfinished or uncovered edits.
                    // Keep-ignored mode: ignored files never block (the non-destructive refresh
                    // below preserves them); loss-capable content still refuses.
                    let id = &newest.expect("status from record").id;
                    let outcome = crate::worktree::save_verified_keep_ignored(
                        &norm.repo_root,
                        &worktree_dir,
                        &base_commit,
                        id,
                        None,
                    );
                    if !outcome.is_safe_to_clear() {
                        return Err(RpcError::new(
                            "recovery_incomplete",
                            format!(
                                "cannot switch tasks safely without losing worktree data: {}",
                                outcome.summary_reason()
                            ),
                            "inspect or move the uncovered files in the worktree, or resolve the current task before passing --new-task",
                        ));
                    }
                } else {
                    return Ok(IsolationDecision {
                        continuing: true,
                        ctx: IsolationCtx {
                            worktree_dir,
                            repo_root: norm.repo_root,
                            notice: crate::worktree::reuse::continuation(&base_commit),
                            base_commit,
                            target_branch,
                            exec_subdir: norm.subdir,
                        },
                        freshly_created: false,
                    });
                }
            }
            Some("pending") => {
                return Err(RpcError::new(
                    "pending_candidate",
                    format!(
                        "dispatch {} left an approved candidate awaiting owner integration in {}",
                        newest.map(|r| r.id.clone()).unwrap_or_else(|| "?".into()),
                        active
                    ),
                    "run `h2 pair merge` (or `h2 pair merged --commit <sha>` after a manual integration), or `h2 pair reject` to return it to the worker for edits",
                ));
            }
            Some("dispatching") => {
                return Err(RpcError::new(
                    "busy",
                    format!("a dispatch is still running in the isolated worktree {active}"),
                    "wait for it to finish",
                ));
            }
            _ => {}
        }
    }

    let base = crate::worktree::snapshot::current(&norm)
        .map_err(|e| RpcError::new("cannot_isolate", e, "check the owner workspace and baseline configuration"))?;
    if let Some(active) = &binding.active_worktree {
        let dir = PathBuf::from(active);
        // Never remove a live worker's cwd as a fallback for a failed refresh.
        if !dir.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            let newest = newest_record_for(binding, active);
            let prev_base = binding
                .active_worktree_base
                .as_deref()
                .or_else(|| newest.and_then(|r| r.candidate.as_ref().map(|c| c.base_commit.as_str())))
                .unwrap_or(&base.commit);
            let landed_candidate = newest
                .filter(|r| r.status == "merged" && r.landed.as_ref().is_some_and(|l| !l.manual))
                .and_then(|r| r.candidate.as_ref());
            let recovery_id = newest
                .map(|r| format!("pre_refresh_{}", r.id))
                .unwrap_or_else(|| format!("pre_refresh_{}", crate::drove::crypto::rand_id("wt")));
            // Non-destructive refresh: same checkout, no `git clean` — ignored artifacts and
            // user-protected files survive the switch; Git itself refuses blocked paths.
            let (notice, _) = crate::worktree::refresh_owned_worktree_keep_ignored(
                &norm.repo_root,
                &dir,
                prev_base,
                &base.commit,
                &recovery_id,
                landed_candidate,
            )
            .map_err(|e| {
                RpcError::new(
                    "worktree_protected",
                    e,
                    "resolve the conflicting or retained worktree paths before starting a new dispatch",
                )
            })?;
            return Ok(IsolationDecision {
                ctx: IsolationCtx {
                    notice,
                    worktree_dir: dir,
                    repo_root: norm.repo_root,
                    base_commit: base.commit,
                    target_branch: norm.branch.unwrap_or_default(),
                    exec_subdir: norm.subdir,
                },
                freshly_created: false,
                continuing: false,
            });
        }
    }
    let parent = worktrees_root(state_dir);
    let owned = crate::worktree::create_at(&norm.repo_root, &parent, &base.commit).map_err(|e| {
        RpcError::new(
            "cannot_isolate",
            format!("failed creating isolated worktree under {}: {e}", parent.display()),
            "check disk space and Git worktree permissions, then re-dispatch",
        )
    })?;
    Ok(IsolationDecision {
        ctx: IsolationCtx {
            notice: format!("New isolated checkout at base {}. Read current files.", owned.base_commit),
            worktree_dir: owned.dir,
            repo_root: owned.repo_root,
            base_commit: owned.base_commit,
            target_branch: norm.branch.unwrap_or_default(),
            exec_subdir: norm.subdir,
        },
        freshly_created: true,
        continuing: false,
    })
}

/// Execution cwd for a binding's sub-agent: the active worktree with the owner subdirectory
/// mirrored in (falling back to the owner cwd only for non-Git bindings awaiting a dispatch
/// that will fail closed).
pub(crate) fn binding_exec_cwd(binding: &PairBinding) -> String {
    if let Some(dir) = binding.active_worktree.clone() {
        let subdir = binding.active_worktree_subdir.clone().unwrap_or_default();
        let exec = if subdir.is_empty() { PathBuf::from(dir) } else { PathBuf::from(dir).join(subdir) };
        if !exec.as_os_str().is_empty() && !exec.exists() {
            let _ = std::fs::create_dir_all(&exec);
        }
        return exec.to_string_lossy().into_owned();
    }
    binding.cwd.clone()
}

pub(crate) fn pair_view(b: &PairBinding) -> Option<View> {
    let wt = b.active_worktree.as_ref()?;
    let last = b.history.last().filter(|r| r.worktree.as_ref() == Some(wt));
    let (id, status, candidate) = match &b.active_dispatch_id {
        Some(id) => (id, b.status.as_str(), None),
        None => {
            let r = last?;
            if r.status != "pending" && !repairable_status(&r.status) {
                return None;
            }
            (&r.id, r.status.as_str(), r.candidate.as_ref().map(|c| c.commit.clone()))
        }
    };
    Some(View {
        owner: b.cwd.clone(),
        id: id.clone(),
        key: "pair".into(),
        worker_id: b.sub_addr.clone().unwrap_or_default(),
        status: status.into(),
        worktree: wt.clone(),
        base: b.active_worktree_base.clone()?,
        candidate,
        ..View::default()
    })
}

/// Maps worktree changed files (pinned candidate or live diff) to checkpoint-style file stats.
pub(crate) fn changed_file_stats(files: &[crate::worktree::ChangedFile]) -> Vec<crate::checkpoint::CheckpointFileStat> {
    files
        .iter()
        .map(|f| crate::checkpoint::CheckpointFileStat {
            path: f.path.clone(),
            status: Some(match f.change {
                crate::worktree::FileChange::Added => "added".to_string(),
                crate::worktree::FileChange::Modified => "modified".to_string(),
                crate::worktree::FileChange::Deleted => "deleted".to_string(),
            }),
            added: 0,
            deleted: 0,
            binary: false,
        })
        .collect()
}

pub(super) fn fill_diff_stats(files: &mut [crate::checkpoint::CheckpointFileStat], patch: &str) {
    let stats: std::collections::HashMap<_, _> =
        super::diff_parse::parse_unified_diff_stats(patch).into_iter().map(|s| (s.path.clone(), s)).collect();
    for file in files {
        if let Some(stat) = stats.get(&file.path) {
            file.added = stat.added;
            file.deleted = stat.deleted;
            file.binary = stat.binary;
        }
    }
}

/// Maps a pinned candidate's changed files to checkpoint-style file stats.
pub(crate) fn candidate_file_stats(
    candidate: &crate::worktree::Candidate,
) -> Vec<crate::checkpoint::CheckpointFileStat> {
    changed_file_stats(&candidate.changed_files)
}

pub(super) async fn check_drift(
    iso: Option<&IsolationCtx>,
    candidate: Option<&crate::worktree::Candidate>,
) -> Option<String> {
    let iso = iso?.clone();
    let c = candidate.cloned();
    tokio::task::spawn_blocking(move || drift(&iso, c.as_ref())).await.unwrap_or_else(|e| Some(e.to_string()))
}

pub(super) fn drift(i: &IsolationCtx, candidate: Option<&crate::worktree::Candidate>) -> Option<String> {
    if super::provider::managed(&i.worktree_dir) {
        return super::provider::action(
            &i.repo_root,
            "check",
            candidate.map_or(&i.base_commit, |c| &c.commit),
            Some(&i.worktree_dir),
        )
        .err();
    }
    crate::worktree::check_workspace(&i.worktree_dir, &i.base_commit, candidate).err()
}

pub(super) fn release_candidates(b: &PairBinding) {
    let root = PathBuf::from(&b.cwd);
    let refs: Vec<_> = b.history.iter().filter_map(|r| r.candidate.clone()).collect();
    if refs.is_empty() {
        return;
    }
    let release = move || {
        for c in refs {
            let _ = crate::worktree::drop_candidate_ref(&root, &c);
        }
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(release);
    } else {
        release();
    }
}
