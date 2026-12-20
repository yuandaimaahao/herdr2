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
    /// Commit-mode delivery: the Core-owned task branch (`refs/heads/herdr2/task/<task id>`)
    /// the worker commits on. `None` for provider bindings, legacy snapshot mode and
    /// read-only explorations.
    pub task_branch: Option<String>,
    /// Tip of the previous round's delivered candidate on the same task branch (tamper check).
    pub prev_candidate: Option<String>,
    /// Multi-repository aggregate task checkout metadata for non-Git workspaces. `None` for
    /// single-repository Git, provider and legacy snapshot checkouts.
    pub multi_repo_manifest: Option<crate::worktree::multi_repo::task::MultiRepoTaskCheckoutManifest>,
}

/// The task id a dispatch operates on: the newest record's task id when continuing in the same
/// worktree, otherwise the fresh dispatch id. Shared by isolation (task-branch naming) and
/// dispatch (task records) so both always agree.
pub(super) fn effective_task_id(binding: &PairBinding, iso_dir: &str, continuing: bool, dispatch_id: &str) -> String {
    if let Some(manifest) = &binding.multi_repo_manifest
        && binding.active_worktree.as_deref() == Some(iso_dir)
        && binding.history.iter().all(|r| r.worktree.as_deref() != Some(iso_dir))
    {
        // Eager bind prepared this verified aggregate checkout before any dispatch existed.
        // The first formal dispatch adopts its Core-owned task branches and uses that task id.
        return manifest.task_id.clone();
    }
    binding
        .history
        .last()
        .filter(|r| continuing && r.worktree.as_deref() == Some(iso_dir))
        .map(|r| r.task_id.clone().unwrap_or_else(|| r.id.clone()))
        .unwrap_or_else(|| dispatch_id.to_string())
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

    /// Removes a freshly created, never-delivered checkout after an aborted preparation.
    /// Multi-repository aggregate checkouts use their own ownership-verified cleanup.
    pub(super) fn cleanup_fresh_checkout(&self) -> Result<(), String> {
        if let Some(manifest) = &self.multi_repo_manifest {
            crate::worktree::multi_repo::task::cleanup_multi_repo_task_checkout(&manifest.session_root)?;
            Ok(())
        } else {
            crate::worktree::discard_owned_worktree(&self.repo_root, &self.worktree_dir)
        }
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
    ///
    /// `formal` is true for real dispatches (commit-mode task branches allowed) and false for
    /// binds and read-only explorations, which only ever prepare a detached checkout.
    pub(super) async fn prepare_checkout(
        &self,
        binding: PairBinding,
        new_task: bool,
        dispatch_id: &str,
        formal: bool,
        from_dirty: bool,
    ) -> Result<(PairBinding, IsolationDecision), RpcError> {
        let state = self.state_dir();
        let main = binding.main_addr.clone();
        let bound = binding.bound_ms;
        let dispatch_id = dispatch_id.to_owned();
        let decision = tokio::task::spawn_blocking(move || {
            ensure_dispatch_isolation(&state, &binding, new_task, &dispatch_id, formal, from_dirty)
        })
        .await
        .map_err(|e| RpcError::internal(format!("worktree preparation failed: {e}")))??;
        self.apply_prepared_checkout(&main, bound, decision)
    }

    /// Eager bind preparation: single-repository bindings keep the legacy detached checkout,
    /// while a non-Git multi-repository root gets a verified preflight aggregate checkout that
    /// the worker starts in and the first formal dispatch reuses.
    pub(super) async fn prepare_bind_checkout(
        &self,
        binding: PairBinding,
        dispatch_id: &str,
    ) -> Result<(PairBinding, IsolationDecision), RpcError> {
        let state = self.state_dir();
        let main = binding.main_addr.clone();
        let bound = binding.bound_ms;
        let dispatch_id = dispatch_id.to_owned();
        let decision = tokio::task::spawn_blocking(move || ensure_bind_isolation(&state, &binding, &dispatch_id))
            .await
            .map_err(|e| RpcError::internal(format!("worktree preparation failed: {e}")))??;
        self.apply_prepared_checkout(&main, bound, decision)
    }

    fn apply_prepared_checkout(
        &self,
        main: &str,
        bound: u64,
        decision: IsolationDecision,
    ) -> Result<(PairBinding, IsolationDecision), RpcError> {
        let ctx = &decision.ctx;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let old_binding =
            inner.state.bindings.get(main).filter(|b| b.bound_ms == bound && b.active_worktree.is_some()).cloned();
        let new_checkout = ctx.worktree_dir.to_string_lossy();
        let retire_old = decision.freshly_created
            && (super::provider::managed(&ctx.worktree_dir)
                || (ctx.multi_repo_manifest.is_some()
                    && old_binding
                        .as_ref()
                        .and_then(|b| b.active_worktree.as_deref())
                        .is_some_and(|old| old != new_checkout)));
        if retire_old && let Some(old) = old_binding {
            self.retire_checkout(&mut inner.state, &old);
        }
        let Some(b) = inner.state.bindings.get_mut(main).filter(|b| b.bound_ms == bound) else {
            drop(inner);
            if decision.freshly_created {
                let _ = ctx.cleanup_fresh_checkout();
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
        b.multi_repo_manifest = ctx.multi_repo_manifest.clone();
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
    let norm = match crate::worktree::normalize_owner(Path::new(&binding.cwd)) {
        Ok(norm) => norm,
        Err(e) => {
            if let Some(error) = multi_repo_isolation_error(&binding.cwd) {
                return Err(error);
            }
            return Err(RpcError::new(
                "cannot_isolate",
                format!(
                    "Pair requires an isolated Git worktree, but the bound cwd {} cannot be isolated: {e}",
                    binding.cwd
                ),
                "initialize the workspace as a Git repository with at least one commit, then retry",
            ));
        }
    };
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
            task_branch: None,
            prev_candidate: None,
            multi_repo_manifest: None,
        },
        preserved: true,
    }))
}

/// Resolves the checkout a worker-mode investigation should use: pending/rework worktrees are
/// preserved as-is, while idle/concluded bindings reuse the dispatch isolation path so they see
/// the current owner baseline with the same data-safety gates. Explorations never use
/// task-branch (commit-mode) isolation — they are read-only.
fn ensure_explore_isolation(state_dir: &Path, binding: &PairBinding) -> Result<ExploreDecision, RpcError> {
    if let Some(decision) = explore_retained_worktree(binding)? {
        return Ok(decision);
    }
    let decision = ensure_dispatch_isolation(state_dir, binding, false, "explore", false, false)?;
    Ok(ExploreDecision { ctx: decision.ctx, preserved: false })
}

mod bind;
pub(crate) use bind::ensure_bind_isolation;
mod multi_repo;

/// Precise fail-closed error when a Pair binding starts at a non-Git workspace containing
/// independent Git repositories on a read-only / non-formal path.
pub(super) fn multi_repo_isolation_error(cwd: &str) -> Option<RpcError> {
    multi_repo::isolation_error(cwd)
}

/// Resolves or creates the isolated worktree for a new dispatch. Fails closed when the owner
/// path is not a Git work tree with a HEAD commit on a named branch.
///
/// `allow_branch_mode` is false for read-only explorations, which always use the legacy
/// snapshot semantics; formal dispatches enable the default commit-mode (task-branch) flow.
pub(crate) fn ensure_dispatch_isolation(
    state_dir: &std::path::Path,
    binding: &PairBinding,
    new_task: bool,
    dispatch_id: &str,
    allow_branch_mode: bool,
    from_dirty: bool,
) -> Result<IsolationDecision, RpcError> {
    if super::provider::bound(std::path::Path::new(&binding.cwd))
        || binding.active_worktree.as_ref().is_some_and(|d| super::provider::managed(std::path::Path::new(d)))
    {
        return super::provider::prepare(state_dir, binding, new_task);
    }
    let norm = match crate::worktree::normalize_owner(std::path::Path::new(&binding.cwd)) {
        Ok(norm) => norm,
        Err(e) => {
            if let Some((workspace_root, repos)) = multi_repo::workspace(&binding.cwd) {
                return multi_repo::ensure_multi_repo_dispatch_isolation(
                    state_dir,
                    binding,
                    new_task,
                    dispatch_id,
                    allow_branch_mode,
                    from_dirty,
                    &workspace_root,
                    &repos,
                );
            }
            return Err(RpcError::new(
                "cannot_isolate",
                format!(
                    "Pair v2 requires an isolated Git worktree, but the bound cwd {} cannot be isolated: {e}",
                    binding.cwd
                ),
                "initialize the workspace as a Git repository with at least one commit, then re-dispatch",
            ));
        }
    };

    if norm.branch.is_none() {
        return Err(RpcError::new(
            "cannot_isolate",
            "Pair requires a checked-out target branch",
            "check out the main agent's target branch first",
        ));
    }
    let mut force_snapshot = false;
    if allow_branch_mode {
        // The delivery mode of a CONTINUING task comes from its persisted record (a mid-task
        // config flip must not change semantics). An explicit `--new-task` and any concluded
        // worktree start a NEW task, which reads the CURRENT repository config; records from
        // older cores carry no mode and keep the legacy snapshot flow.
        let recorded = if new_task { None } else { continuing_task_delivery(binding) };
        if from_dirty {
            if recorded == Some(crate::worktree::DeliveryMode::Commits) {
                return Err(RpcError::invalid_params(
                    "cannot switch an in-progress commit-mode task to --from-dirty; clean the owner checkout for rework or pass --new-task --from-dirty for a new snapshot-baseline task",
                ));
            }
            if let Err(e) = crate::worktree::refuse_in_progress(&norm.repo_root) {
                return Err(RpcError::new(
                    "dirty_owner",
                    e,
                    "finish or abort the in-progress Git operation before dispatching",
                ));
            }
            force_snapshot = true;
        } else {
            let mode = match recorded {
                Some(mode) => mode,
                None => crate::worktree::delivery_mode(&norm.repo_root)
                    .map_err(|e| RpcError::new("cannot_isolate", e, "fix the herdr2.pairDelivery repository config"))?,
            };
            if mode == crate::worktree::DeliveryMode::Commits {
                return ensure_branch_isolation(state_dir, &norm, binding, new_task, dispatch_id);
            }
        }
    }
    // Every path that continues with the legacy snapshot flow (formal snapshot-mode dispatches,
    // binds, read-only explorations) first detaches a CLEANLY CONCLUDED commit-mode checkout
    // from its task branch in place, so the legacy refresh never trips over the attached HEAD.
    // Unsettled tasks (pending, running, repairable) keep their worktree exactly as it is —
    // they error out before any refresh anyway.
    if let Some(active) = binding.active_worktree.as_deref() {
        let settled = newest_record_for(binding, active)
            .is_none_or(|r| r.status != "pending" && r.status != "dispatching" && !repairable_status(&r.status));
        if settled {
            crate::worktree::detach_readonly(std::path::Path::new(active)).map_err(|e| {
                RpcError::new(
                    "worktree_protected",
                    e,
                    "resolve or commit the task worktree work, then retry the dispatch or exploration",
                )
            })?;
        }
    }
    ensure_snapshot_isolation(state_dir, &norm, binding, new_task, force_snapshot)
}

/// The persisted delivery mode of the task that still owns the active worktree (a repairable
/// record). `None` when no such task exists — the next dispatch then starts a NEW task and the
/// repository config decides. `pending`/`dispatching` records never reach mode selection.
fn continuing_task_delivery(binding: &PairBinding) -> Option<crate::worktree::DeliveryMode> {
    let dir = binding.active_worktree.as_deref()?;
    let newest = newest_record_for(binding, dir)?;
    (repairable_status(&newest.status)).then_some(match newest.delivery.as_deref() {
        Some("commits") => crate::worktree::DeliveryMode::Commits,
        _ => crate::worktree::DeliveryMode::Snapshots,
    })
}

/// Last delivered candidate tip recorded ANYWHERE in this task's history (across failed
/// rounds): the tamper baseline for rework must survive rounds that pinned no candidate.
pub(super) fn last_delivered_tip(binding: &PairBinding, task_id: &str, branch: &str) -> Option<String> {
    binding
        .history
        .iter()
        .rev()
        .filter(|r| r.task_id.as_deref().unwrap_or(&r.id) == task_id)
        .find_map(|r| r.candidate.as_ref().filter(|c| c.branch.as_deref() == Some(branch)).map(|c| c.commit.clone()))
}

/// Refreshes a detached snapshot-mode worktree onto a normal commit baseline before switching it
/// onto a fresh task branch. Commit-mode worktrees never take this path: they keep the strict
/// clean-worktree guard in `switch_task_branch`.
fn refresh_snapshot_worktree_for_branch(
    repo_root: &Path,
    worktree_dir: &Path,
    new_base: &str,
    prev_base: &str,
    newest: Option<&super::types::PairDispatchRecord>,
) -> Result<(), RpcError> {
    let landed_candidate = newest
        .filter(|r| r.status == "merged" && r.landed.as_ref().is_some_and(|l| !l.manual))
        .and_then(|r| r.candidate.as_ref());
    let recovery_id = newest
        .map(|r| format!("pre_refresh_{}", r.id))
        .unwrap_or_else(|| format!("pre_refresh_{}", crate::drove::crypto::rand_id("wt")));
    crate::worktree::refresh_owned_worktree_keep_ignored(
        repo_root,
        worktree_dir,
        prev_base,
        new_base,
        &recovery_id,
        landed_candidate,
    )
    .map(|_| ())
    .map_err(|e| {
        RpcError::new(
            "worktree_protected",
            e,
            "resolve the blocking worktree paths or recover prior edits, then re-dispatch",
        )
    })
}

/// Commit-mode isolation: the worker commits each round on a Core-owned task branch created
/// from the current owner HEAD. Core never stages, commits, cleans or snapshots task work.
fn ensure_branch_isolation(
    state_dir: &std::path::Path,
    norm: &crate::worktree::NormalizedOwner,
    binding: &PairBinding,
    new_task: bool,
    dispatch_id: &str,
) -> Result<IsolationDecision, RpcError> {
    let repo_root = norm.repo_root.clone();
    let exec_subdir = norm.subdir.clone();
    let target_branch = norm.branch.clone().unwrap_or_default();
    // EVERY commit-mode dispatch (fresh, rework, post-reject, post-merge) requires a clean
    // owner: the merge target must stay predictable and a dirty main cannot review or land a
    // fast-forward. Core only blocks — informing the user and committing local work by
    // authorization is the main agent's job.
    if let Some(reason) = crate::worktree::owner_dirty_reason(&repo_root) {
        return Err(RpcError::new(
            "dirty_owner",
            reason,
            "review git status and .gitignore, notify the user and commit only identified work and ignore rules for known build outputs. Resolve unknown or sensitive changes separately, or pass --from-dirty (MCP from_dirty=true) to dispatch from a temporary working-tree snapshot without touching HEAD",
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
                crate::worktree::validate_owned_worktree(&repo_root, &worktree_dir).map_err(RpcError::internal)?;
                let base_commit = binding
                    .active_worktree_base
                    .clone()
                    .or_else(|| newest.and_then(|r| r.candidate.as_ref().map(|c| c.base_commit.clone())))
                    .ok_or_else(|| RpcError::internal(format!("isolated worktree {active} lost its base commit")))?;
                let persisted_target = binding
                    .active_worktree_branch
                    .clone()
                    .ok_or_else(|| RpcError::internal(format!("isolated worktree {active} lost its target branch")))?;
                if new_task {
                    // The abandoned task keeps its branch and commits; nothing is cleared. A
                    // prior snapshot-mode task is refreshed non-destructively onto the current
                    // owner baseline first; commit-mode worktrees keep the strict clean guard.
                    if newest.is_some_and(|r| r.delivery.as_deref() != Some("commits")) {
                        refresh_snapshot_worktree_for_branch(
                            &repo_root,
                            &worktree_dir,
                            &norm.head,
                            &base_commit,
                            newest,
                        )?;
                    }
                    let branch = crate::worktree::switch_task_branch(&repo_root, &worktree_dir, &norm.head, dispatch_id)
                        .map_err(|e| {
                            RpcError::new(
                                "worktree_protected",
                                e,
                                "resolve or commit the previous task's work (takeover, rollback or manual cleanup), then retry --new-task",
                            )
                        })?;
                    return Ok(IsolationDecision {
                        freshly_created: false,
                        continuing: false,
                        ctx: IsolationCtx {
                            notice: task_branch_notice(&branch, &norm.head),
                            worktree_dir,
                            repo_root,
                            base_commit: norm.head.clone(),
                            target_branch,
                            exec_subdir,
                            task_branch: Some(branch),
                            prev_candidate: None,
                            multi_repo_manifest: None,
                        },
                    });
                }
                // Rework continues on the SAME task branch, appending commits.
                let task_id = effective_task_id(binding, &active, true, dispatch_id);
                crate::worktree::adopt_task_branch(&worktree_dir, &task_id).map_err(|e| {
                    RpcError::new(
                        "cannot_isolate",
                        format!("cannot continue the task branch for dispatch {dispatch_id}: {e}"),
                        "inspect the isolated worktree before re-dispatching",
                    )
                })?;
                let branch = crate::worktree::task_branch_name(&task_id)
                    .map_err(|e| RpcError::internal(format!("invalid task id {task_id:?}: {e}")))?;
                // Tamper baseline: the LAST delivered tip of this task, even if the most
                // recent rounds failed before pinning a new candidate.
                let prev_candidate = last_delivered_tip(binding, &task_id, &branch);
                return Ok(IsolationDecision {
                    freshly_created: false,
                    continuing: true,
                    ctx: IsolationCtx {
                        notice: format!(
                            "Rework continues on task branch {branch} at base {base_commit}. Prior delivered commits remain — append fixes as new commits, never rewrite them. Re-read current files and address this task only."
                        ),
                        worktree_dir,
                        repo_root,
                        base_commit,
                        target_branch: persisted_target,
                        exec_subdir,
                        task_branch: Some(branch),
                        prev_candidate,
                        multi_repo_manifest: None,
                    },
                });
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
        // Concluded task (or no record): switch the retained worktree onto a fresh task branch.
        // A concluded snapshot-mode task (e.g. `--from-dirty`) leaves pinned edits uncommitted
        // in the worktree; refresh it non-destructively onto the current owner baseline first.
        if newest.is_some_and(|r| r.delivery.as_deref() != Some("commits")) {
            let prev_base = binding
                .active_worktree_base
                .as_deref()
                .or_else(|| newest.and_then(|r| r.candidate.as_ref().map(|c| c.base_commit.as_str())))
                .unwrap_or(&norm.head);
            refresh_snapshot_worktree_for_branch(&repo_root, &worktree_dir, &norm.head, prev_base, newest)?;
        }
        let branch =
            crate::worktree::switch_task_branch(&repo_root, &worktree_dir, &norm.head, dispatch_id).map_err(|e| {
                RpcError::new(
                    "worktree_protected",
                    e,
                    "commit or remove the blocking paths (Core never clears task worktrees), then re-dispatch",
                )
            })?;
        return Ok(IsolationDecision {
            freshly_created: false,
            continuing: false,
            ctx: IsolationCtx {
                notice: task_branch_notice(&branch, &norm.head),
                worktree_dir,
                repo_root,
                base_commit: norm.head.clone(),
                target_branch,
                exec_subdir,
                task_branch: Some(branch),
                prev_candidate: None,
                multi_repo_manifest: None,
            },
        });
    }
    // No retained worktree: create the detached checkout and open the task branch on it.
    let parent = worktrees_root(state_dir);
    let owned = crate::worktree::create_at(&repo_root, &parent, &norm.head).map_err(|e| {
        RpcError::new(
            "cannot_isolate",
            format!("failed creating isolated worktree under {}: {e}", parent.display()),
            "check disk space and Git worktree permissions, then re-dispatch",
        )
    })?;
    let branch = crate::worktree::open_task_branch(&owned.dir, &norm.head, dispatch_id).map_err(|e| {
        let _ = crate::worktree::discard_owned_worktree(&owned.repo_root, &owned.dir);
        RpcError::new(
            "cannot_isolate",
            format!("failed opening task branch: {e}"),
            "check repository refs, then re-dispatch",
        )
    })?;
    Ok(IsolationDecision {
        ctx: IsolationCtx {
            notice: task_branch_notice(&branch, &owned.base_commit),
            worktree_dir: owned.dir,
            repo_root: owned.repo_root,
            base_commit: owned.base_commit,
            target_branch,
            exec_subdir,
            task_branch: Some(branch),
            prev_candidate: None,
            multi_repo_manifest: None,
        },
        freshly_created: true,
        continuing: false,
    })
}

fn task_branch_notice(branch: &str, base: &str) -> String {
    format!(
        "New isolated checkout on task branch {branch} at base {base}. Commit your work there round by round with clear messages; never rewrite delivered commits, never switch branches, never run destructive Git commands. Read current files before editing."
    )
}

/// Legacy snapshot-mode isolation (also used by read-only explorations): tree-pin candidates,
/// snapshot baselines and keep-ignored refreshes — the pre-task-branch behavior, unchanged.
fn ensure_snapshot_isolation(
    state_dir: &std::path::Path,
    norm: &crate::worktree::NormalizedOwner,
    binding: &PairBinding,
    new_task: bool,
    force_snapshot: bool,
) -> Result<IsolationDecision, RpcError> {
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
                            repo_root: norm.repo_root.clone(),
                            notice: crate::worktree::reuse::continuation(&base_commit),
                            base_commit,
                            target_branch,
                            exec_subdir: norm.subdir.clone(),
                            task_branch: None,
                            prev_candidate: None,
                            multi_repo_manifest: None,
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

    let base = if force_snapshot {
        crate::worktree::snapshot::snapshot_baseline(
            &norm.repo_root,
            &norm.head,
            crate::worktree::snapshot::BaselineMode::Snapshot,
        )
    } else {
        crate::worktree::snapshot::current(norm)
    }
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
                    repo_root: norm.repo_root.clone(),
                    base_commit: base.commit,
                    target_branch: norm.branch.clone().unwrap_or_default(),
                    exec_subdir: norm.subdir.clone(),
                    task_branch: None,
                    prev_candidate: None,
                    multi_repo_manifest: None,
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
            target_branch: norm.branch.clone().unwrap_or_default(),
            exec_subdir: norm.subdir.clone(),
            task_branch: None,
            prev_candidate: None,
            multi_repo_manifest: None,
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
    if i.multi_repo_manifest.is_some() {
        return multi_repo::drift(i, candidate);
    }
    if super::provider::managed(&i.worktree_dir) {
        return super::provider::action(
            &i.repo_root,
            "check",
            candidate.map_or(&i.base_commit, |c| &c.commit),
            Some(&i.worktree_dir),
        )
        .err();
    }
    if i.task_branch.is_some() {
        // Direct verification — never a temp-index `git add -A` tree pin on this path.
        return match candidate {
            Some(c) => crate::worktree::branch::verify_task_branch_delivery(&i.worktree_dir, c).err(),
            None => crate::worktree::clean_worktree_reason(&i.worktree_dir)
                .map(|reason| format!("task worktree is not settled before verification: {reason}")),
        };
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
            // Task branches (commit-mode retention) are intentionally KEPT: reclaiming refs by
            // name prefix alone is unsafe; `pair refs` inventories them for manual cleanup.
        }
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(release);
    } else {
        release();
    }
}
