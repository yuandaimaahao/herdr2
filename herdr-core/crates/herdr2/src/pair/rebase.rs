//! `pair.rebase`: rebases a pinned commit-mode task-branch candidate onto the latest target
//! branch tip — strictly inside its isolated worktree, never the owner checkout.
//!
//! Owner-only operation. A stale base (the target moved since the candidate was pinned) is
//! the trigger: the engine runs [`wt_rebase::preflight_merge`] diagnostics, then
//! [`wt_rebase::rebase_branch_in_worktree`] with a recovery ref. On a clean rebase the pending
//! candidate is re-pinned at the new base so a subsequent `pair.merge` fast-forwards again.
//! On conflicts the rebase either aborts back to the old tip (default) or stays paused while
//! `--delegate` hands conflict resolution to the bound worker in the isolated worktree.

use super::*;
use crate::worktree::rebase as wt_rebase;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `pair.rebase` parameters (owner only).
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRebaseParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Dispatch ID whose candidate should rebase (defaults to the latest pending candidate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    /// On conflicts, keep the rebase paused and let the bound worker resolve it in the
    /// isolated worktree. Default aborts back to the old tip and reports the conflicts.
    #[serde(default, alias = "delegate")]
    pub delegate_conflicts: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

/// `pair.rebase` result.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRebaseResult {
    pub dispatch_id: String,
    /// Stable task ID (`dispatch_id` when the record predates task IDs).
    pub task_id: String,
    pub main_addr: String,
    pub target_branch: String,
    /// `"up_to_date" | "rebased" | "conflict"`.
    pub status: String,
    /// Candidate base before the rebase.
    pub old_base: String,
    /// Target tip the candidate now sits on (equals `old_base` when up to date).
    pub new_base: String,
    /// Candidate tip before the rebase.
    pub old_candidate: Option<String>,
    /// Re-pinned candidate tip after a successful rebase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_candidate: Option<String>,
    /// Hidden ref (`refs/herdr2/recovery/…`) retaining the pre-rebase tip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_ref: Option<String>,
    /// Read-only merge diagnostics gathered before the rebase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight: Option<crate::worktree::rebase::MergePreflight>,
    /// Conflicted paths (conflict status only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflict_files: Vec<String>,
    /// True when the bound worker finished the delegated conflict resolution.
    #[serde(default)]
    pub resolved_by_worker: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Locates the dispatch record a rebase applies to: owner controls, no dispatch in flight,
/// latest record with a commit-mode task-branch candidate in a rebaseable status.
fn resolve_rebase_record(
    this: &PairRuntime,
    main_addr: &str,
    dispatch_id: Option<&str>,
) -> Result<(String, PairBinding, PairDispatchRecord), RpcError> {
    let inner = this.inner.lock().unwrap_or_else(|p| p.into_inner());
    let b = inner.state.bindings.get(main_addr).ok_or_else(|| {
        RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
    })?;
    if b.takeover.is_some() {
        return Err(RpcError::invalid_params("a takeover owns this checkout; finish or end it before rebasing"));
    }
    if b.active_dispatch_id.is_some() || b.status == PairStatus::Dispatching {
        return Err(RpcError::new("busy", "a dispatch is in flight; wait for it to settle before rebasing", ""));
    }
    let rec = if let Some(id) = dispatch_id.map(str::trim).filter(|s| !s.is_empty()) {
        b.history.iter().rev().find(|r| r.id == id)
    } else {
        b.history.iter().rev().find(|r| r.candidate.is_some())
    }
    .ok_or_else(|| RpcError::new("not_found", "no dispatch with a pinned candidate found for this pair", ""))?;
    if b.history.last().is_none_or(|r| r.id != rec.id) || b.active_worktree != rec.worktree {
        return Err(RpcError::invalid_params("stale dispatch"));
    }
    if !matches!(rec.status.as_str(), "pending" | "manual_required" | "rejected" | "workspace_changed") {
        return Err(RpcError::new(
            "invalid_state",
            format!(
                "dispatch {} is `{}`; only a pending, rejected, workspace-changed or manual-required candidate can be rebased",
                rec.id, rec.status
            ),
            "",
        ));
    }
    if !rec.candidate.as_ref().is_some_and(|c| c.branch.is_some() || !c.provider_repos.is_empty()) {
        return Err(RpcError::invalid_params("only a commit-mode task-branch or Provider candidate can be rebased"));
    }
    Ok((b.cwd.clone(), b.clone(), rec.clone()))
}

impl PairRuntime {
    /// `pair.rebase` — move a pinned task-branch candidate onto the current target tip.
    pub async fn rebase(&self, core: &Arc<Core>, p: PairRebaseParams) -> Result<PairRebaseResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        super::takeover::check_caller(core, &main_addr, p.caller.as_deref())?;
        if p.delegate_conflicts {
            eligibility::check_worker_access(core, &main_addr)?;
        }
        let _guard = integration::lock_pair(self, &main_addr)?;

        let (cwd, binding, record) = resolve_rebase_record(self, &main_addr, p.dispatch_id.as_deref())?;
        let dispatch_id = record.id.clone();
        let task_id = record.task_id.clone().unwrap_or_else(|| dispatch_id.clone());
        let candidate = record.candidate.clone().expect("validated candidate");
        if !candidate.provider_repos.is_empty() {
            if p.delegate_conflicts {
                return Err(RpcError::invalid_params(
                    "Provider rebase restores the previous candidate on conflict; omit --delegate",
                ));
            }
            let wt =
                PathBuf::from(record.worktree.ok_or_else(|| RpcError::invalid_params("missing Provider checkout"))?);
            let dir = wt.clone();
            let prior = candidate.clone();
            let result =
                tokio::task::spawn_blocking(move || crate::worktree::provider::rebase(Path::new(&cwd), &dir, &prior))
                    .await
                    .map_err(|e| RpcError::internal(e.to_string()))?
                    .map_err(RpcError::invalid_params)?;
            let mut response = PairRebaseResult {
                dispatch_id: dispatch_id.clone(),
                task_id,
                main_addr: main_addr.clone(),
                target_branch: candidate.target_branch.clone(),
                status: result.status.clone(),
                old_base: candidate.base_commit.clone(),
                new_base: result.base.clone(),
                old_candidate: Some(candidate.commit.clone()),
                conflict_files: result.conflict_files,
                ..Default::default()
            };
            match result.status.as_str() {
                "rebased" => {
                    let pin = result.candidate.ok_or_else(|| RpcError::internal("missing rebased manifest"))?;
                    let next =
                        provider::candidate(pin, &result.base, &candidate.target_branch).map_err(RpcError::internal)?;
                    if next.commit == candidate.commit
                        || result.base == candidate.base_commit
                        || next.provider_repos.keys().ne(candidate.provider_repos.keys())
                        || next
                            .changed_files
                            .iter()
                            .any(|f| !candidate.changed_files.iter().any(|old| old.path == f.path))
                    {
                        return Err(RpcError::internal("rebased Provider identity or path scope changed unexpectedly"));
                    }
                    let recovery = format!("provider:{}", candidate.commit);
                    self.persist_rebased_candidate(
                        core,
                        &main_addr,
                        &dispatch_id,
                        &wt,
                        &result.base,
                        &next,
                        (&recovery, None),
                    )?;
                    response.recovery_ref = Some(recovery);
                    response.new_candidate = Some(next.commit);
                    response.hint =
                        Some(format!("review pair diff --id {dispatch_id} and recheck the new manifest before merge"));
                }
                "conflict" => {
                    response.hint = Some(
                        "Original checkout retained. Reject and repair the conflicting changes before retrying.".into(),
                    )
                }
                "up_to_date" => {}
                _ => return Err(RpcError::internal("unknown Provider rebase result")),
            }
            return Ok(response);
        }
        let branch = candidate.branch.clone().expect("validated candidate");
        let target_branch = candidate.target_branch.clone();
        let old_base = candidate.base_commit.clone();
        let worktree_dir = record.worktree.clone().expect("active worktree");
        let old_candidate = candidate.commit.clone();

        let owner = PathBuf::from(&cwd);
        let wt = PathBuf::from(&worktree_dir);
        // Owner-side read-only checks: target tip, checked-out branch, in-progress ops.
        let owner_checks = {
            let owner = owner.clone();
            let target_branch = target_branch.clone();
            let old_base = old_base.clone();
            move || -> Result<String, String> {
                let target_ref = format!("refs/heads/{target_branch}");
                let out = crate::checkpoint::run_git_bytes(&owner, &["rev-parse", "--verify", &target_ref], &[], None)
                    .map_err(|e| format!("target branch {target_branch} check failed: {e}"))?;
                let target_head = String::from_utf8_lossy(&out).trim().to_string();
                wt_rebase::refuse_in_progress_in(&owner).map_err(|e| format!("owner checkout busy: {e}"))?;
                if wt_rebase::checked_out_branch_of(&owner).as_deref() != Some(target_branch.as_str()) {
                    return Err(format!(
                        "owner checkout is not on {target_branch}; check it out before rebasing the candidate"
                    ));
                }
                if !crate::worktree::branch::is_ancestor(&owner, &old_base, &target_head)? {
                    return Err(format!(
                        "target {target_branch} at {target_head} no longer descends from the candidate base {old_base}"
                    ));
                }
                Ok(target_head)
            }
        };
        let target_head = tokio::task::spawn_blocking(owner_checks)
            .await
            .map_err(|e| RpcError::internal(format!("owner check task failed: {e}")))?
            .map_err(RpcError::invalid_params)?;

        if target_head == old_base {
            return Ok(PairRebaseResult {
                dispatch_id,
                task_id,
                main_addr,
                target_branch,
                status: "up_to_date".into(),
                old_base,
                new_base: target_head,
                old_candidate: Some(old_candidate),
                hint: Some("already at the target tip; run `h2 pair merge --id <id> --candidate <sha>`".into()),
                ..Default::default()
            });
        }

        // The pinned candidate must still match its worktree before anything moves.
        {
            let wt = wt.clone();
            let cand = candidate.clone();
            let verified = tokio::task::spawn_blocking(move || {
                crate::worktree::branch::verify_task_branch_delivery(&wt, &cand).err()
            })
            .await
            .map_err(|e| RpcError::internal(format!("delivery verification failed: {e}")))?;
            if let Some(reason) = verified {
                return Err(RpcError::new(
                    "invalid_state",
                    format!("dispatch {} worktree changed after pinning: {reason}", dispatch_id),
                    "re-dispatch the drift as a new round, or run `h2 pair reject`",
                ));
            }
        }

        let preflight = {
            let owner = owner.clone();
            let old_base = old_base.clone();
            let target_branch = target_branch.clone();
            let commit = candidate.commit.clone();
            tokio::task::spawn_blocking(move || {
                wt_rebase::preflight_merge(&owner, &old_base, &target_branch, &commit).ok()
            })
            .await
            .map_err(|e| RpcError::internal(format!("preflight task failed: {e}")))?
        };

        // The rebase engine: recovery ref first, then rebase --onto with the conflict policy.
        let outcome = {
            let wt = wt.clone();
            let old_base = old_base.clone();
            let target_head = target_head.clone();
            let branch = branch.clone();
            let tag = format!("rebase-{dispatch_id}");
            let abort_on_conflict = !p.delegate_conflicts;
            tokio::task::spawn_blocking(move || {
                wt_rebase::rebase_branch_in_worktree(&wt, &branch, &old_base, &target_head, &tag, abort_on_conflict)
            })
            .await
            .map_err(|e| RpcError::internal(format!("rebase task failed: {e}")))?
            .map_err(RpcError::invalid_params)?
        };

        match outcome {
            crate::worktree::rebase::RebaseOutcome::Clean {
                new_head, new_tree, recovery_ref, changed_files, ..
            } => {
                let mut new_candidate = candidate.clone();
                new_candidate.base_commit = target_head.clone();
                new_candidate.commit = new_head;
                new_candidate.tree = new_tree;
                new_candidate.snapshot_parent = None;
                new_candidate.changed_files = changed_files;
                self.persist_rebased_candidate(
                    core,
                    &main_addr,
                    &dispatch_id,
                    &wt,
                    &target_head,
                    &new_candidate,
                    (&recovery_ref, preflight.as_ref()),
                )?;
                let hint = Some(format!(
                    "re-review with `h2 pair diff --id {dispatch_id}`, then merge with `h2 pair merge --id {dispatch_id} --candidate {}`",
                    new_candidate.commit
                ));
                Ok(PairRebaseResult {
                    dispatch_id,
                    task_id,
                    main_addr,
                    target_branch,
                    status: "rebased".into(),
                    old_base,
                    new_base: target_head,
                    old_candidate: Some(old_candidate),
                    new_candidate: Some(new_candidate.commit),
                    recovery_ref: Some(recovery_ref),
                    preflight,
                    hint,
                    ..Default::default()
                })
            }
            crate::worktree::rebase::RebaseOutcome::Conflict { recovery_ref, conflict_files, reason, .. } => {
                if !p.delegate_conflicts {
                    let hint = Some(format!(
                        "{reason}; rerun `h2 pair rebase --id {dispatch_id} --delegate` to let the worker resolve the \
                         conflicts in the isolated worktree, or integrate manually with `h2 pair merged`"
                    ));
                    return Ok(PairRebaseResult {
                        dispatch_id,
                        task_id,
                        main_addr,
                        target_branch,
                        status: "conflict".into(),
                        old_base,
                        new_base: target_head,
                        old_candidate: Some(old_candidate),
                        recovery_ref: Some(recovery_ref),
                        preflight,
                        conflict_files,
                        hint,
                        ..Default::default()
                    });
                }
                self.delegate_conflict_resolution(
                    core,
                    &main_addr,
                    binding,
                    record,
                    target_head,
                    target_branch,
                    branch,
                    old_base,
                    old_candidate,
                    preflight,
                    recovery_ref,
                    conflict_files,
                )
                .await
            }
        }
    }

    /// Delegated conflict resolution: the paused rebase stays in the isolated worktree while
    /// the bound worker resolves, continues the rebase and verifies; the owner waits for the
    /// turn to settle and then re-pins the candidate (or reports the leftover state).
    #[allow(clippy::too_many_arguments)]
    async fn delegate_conflict_resolution(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        binding: PairBinding,
        record: PairDispatchRecord,
        target_head: String,
        target_branch: String,
        branch: String,
        old_base: String,
        old_candidate: String,
        preflight: Option<crate::worktree::rebase::MergePreflight>,
        recovery_ref: String,
        conflict_files: Vec<String>,
    ) -> Result<PairRebaseResult, RpcError> {
        let dispatch_id = record.id.clone();
        let task_id = record.task_id.clone().unwrap_or_else(|| dispatch_id.clone());
        let conflict_result = |resolved: bool, files: Vec<String>, hint: String| PairRebaseResult {
            dispatch_id: dispatch_id.clone(),
            task_id: task_id.clone(),
            main_addr: main_addr.to_string(),
            target_branch: target_branch.clone(),
            status: "conflict".into(),
            old_base: old_base.clone(),
            new_base: target_head.clone(),
            old_candidate: Some(old_candidate.clone()),
            recovery_ref: Some(recovery_ref.clone()),
            preflight: preflight.clone(),
            conflict_files: files,
            resolved_by_worker: resolved,
            hint: Some(hint),
            ..Default::default()
        };

        // Bring the bound worker up in the isolated worktree and hand it a focused prompt.
        let (sub_target, sub_addr) = match self.ensure_sub_agent(core, &binding).await {
            Ok((target, addr, _, _)) => (target, addr),
            Err(e) => {
                return Ok(conflict_result(
                    false,
                    conflict_files,
                    format!(
                        "worker unavailable ({}); the rebase stays paused — retry `h2 pair rebase --id {dispatch_id} --delegate`, \
                         run `h2 pair takeover --id {dispatch_id}`, or `git rebase --abort` in the worktree",
                        e.message
                    ),
                ));
            }
        };
        let prompt = delegation_prompt(
            &record,
            &branch,
            &target_branch,
            &target_head,
            &recovery_ref,
            &conflict_files,
            preflight.as_ref(),
        );
        let mut ctx = DispatchFinalizeCtx {
            core: core.clone(),
            main_addr: main_addr.to_string(),
            sub_target,
            sub_addr,
            sub_agent_name: binding.spec.agent.clone(),
            custom_argv: !binding.spec.argv.is_empty(),
            cwd: isolation::binding_exec_cwd(&binding),
            session_slug: self.session_slug.clone(),
            dispatch_id: dispatch_id.clone(),
            task_id: task_id.clone(),
            task_title: record.task_title.clone(),
            task: record.task.clone(),
            files_hint: conflict_files.clone(),
            verify_cmd: record.verify_cmd.clone(),
            verification: record.verification.clone(),
            strict_files: false,
            acceptance: None,
            constraints: None,
            pre_ref: None,
            checkpoint_skipped: true,
            pre_context_used: 0,
            after_turn: 0,
            start_transcript_cursor: 0,
            cli_boundary: cli_telemetry::CliTurnBoundary::default(),
            stall_timeout_secs: 0.0,
            created_ms: now_ms(),
            started_at: std::time::Instant::now(),
            reviewer: None,
            prior_review: None,
            prev_review_round: 0,
            prev_review_base_ref: None,
            main_turn: 0,
            review_mode: Default::default(),
            isolation: None,
            explore_send_base: None,
        };
        let Some(after_turn) = verify::send_sub_followup_prompt(&ctx, &prompt).await else {
            return Ok(conflict_result(
                false,
                conflict_files,
                format!(
                    "could not deliver the conflict-resolution prompt; the rebase stays paused — run \
                     `h2 pair takeover --id {dispatch_id}` or `git rebase --abort` in the worktree"
                ),
            ));
        };
        ctx.after_turn = after_turn;
        let _wait = telemetry::wait_while_sub_working(&mut ctx).await;

        // Inspect the settled worktree: rebase concluded cleanly and linearly?
        let wt = wt_dir_of(&binding, &dispatch_id);
        let inspected = {
            let wt = wt.clone();
            let target_head = target_head.clone();
            let branch = branch.clone();
            let target_branch = target_branch.clone();
            tokio::task::spawn_blocking(move || inspect_delegated(&wt, &branch, &target_branch, &target_head))
                .await
                .map_err(|e| RpcError::internal(format!("inspection task failed: {e}")))?
        };
        let Some(new_candidate) = inspected else {
            let files = tokio::task::spawn_blocking(move || wt_rebase::unmerged_files_in(&wt).unwrap_or_default())
                .await
                .unwrap_or_default();
            return Ok(conflict_result(
                false,
                files,
                format!(
                    "worker did not conclude the rebase cleanly; it is still paused in the isolated worktree — \
                     take over with `h2 pair takeover --id {dispatch_id}` and resolve there, or run \
                     `git -C <worktree> rebase --abort` to return to the old tip"
                ),
            ));
        };
        self.persist_rebased_candidate(
            core,
            main_addr,
            &dispatch_id,
            &wt,
            &target_head,
            &new_candidate,
            (&recovery_ref, preflight.as_ref()),
        )?;
        let hint = Some(format!(
            "worker resolved the conflicts; re-review with `h2 pair diff --id {dispatch_id}`, then merge with \
             `h2 pair merge --id {dispatch_id} --candidate {}`",
            new_candidate.commit
        ));
        Ok(PairRebaseResult {
            dispatch_id,
            task_id,
            main_addr: main_addr.to_string(),
            target_branch,
            status: "rebased".into(),
            old_base,
            new_base: target_head,
            old_candidate: Some(old_candidate),
            new_candidate: Some(new_candidate.commit),
            recovery_ref: Some(recovery_ref),
            preflight,
            resolved_by_worker: true,
            hint,
            ..Default::default()
        })
    }

    /// Persists a successful rebase: re-pinned candidate on the latest record, refreshed
    /// active base (binding + worktree marker), `pending` status and task progress.
    #[allow(clippy::too_many_arguments)]
    fn persist_rebased_candidate(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        dispatch_id: &str,
        worktree_dir: &Path,
        target_head: &str,
        new_candidate: &crate::worktree::Candidate,
        evidence: (&str, Option<&crate::worktree::rebase::MergePreflight>),
    ) -> Result<(), RpcError> {
        let (recovery_ref, preflight) = evidence;
        let overlap = preflight.is_some_and(|p| !p.overlapping_files.is_empty());
        let summary = format!(
            "rebased onto {target_head}; re-verify before merge{}",
            if overlap { " (overlapping target files changed)" } else { "" }
        );
        let saved = self.try_update_binding_state(core, main_addr, |b| {
            if let Some(rec) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                if let Some(old) = rec.candidate.as_ref()
                    && (old.commit != new_candidate.commit || old.base_commit != new_candidate.base_commit)
                {
                    rec.prior_evidence.push(PairPriorEvidence {
                        commit: old.commit.clone(),
                        base_commit: old.base_commit.clone(),
                        recovery_ref: recovery_ref.into(),
                        worker_check: rec.worker_check.take(),
                        verify: rec.verify.take(),
                        review: rec.review.take(),
                        review_skipped_reason: rec.review_skipped_reason.take(),
                        receipt_state: rec.receipt_state.replace("superseded".into()),
                        submitted_receipt: rec.submitted_receipt.take(),
                        inspection: rec.inspection.take(),
                    });
                    rec.patch_file = None;
                    rec.patch_hash = None;
                    rec.patch_truncated = false;
                    b.review_base_ref = None;
                    b.review_round = 0;
                    // Keep an outstanding mandatory handoff until the main settles it.
                }
                rec.candidate = Some(new_candidate.clone());
                rec.verification_result = None;
                rec.attempt_base = None;
                rec.post_ref = new_candidate.provider_repos.is_empty().then(|| new_candidate.commit.clone());
                rec.files = isolation::candidate_file_stats(new_candidate);
                rec.status = "pending".to_string();
                rec.summary = summary.clone();
                integration::record_decision(rec, &mut b.tasks, "rebased");
            }
            b.active_worktree_base = Some(target_head.to_string());
        })?;
        if !saved {
            return Err(RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), ""));
        }
        if new_candidate.provider_repos.is_empty() {
            crate::worktree::reuse::write_active_base(worktree_dir, target_head);
        }
        Ok(())
    }
}

fn wt_dir_of(binding: &PairBinding, dispatch_id: &str) -> PathBuf {
    binding
        .active_worktree
        .clone()
        .or_else(|| binding.history.last().and_then(|r| r.worktree.clone()))
        .unwrap_or_else(|| format!("<missing worktree for {dispatch_id}>"))
        .into()
}

/// Focused conflict-resolution prompt for the bound worker: what conflicted, why, the task
/// goal, and exactly how to conclude.
fn delegation_prompt(
    record: &PairDispatchRecord,
    branch: &str,
    target_branch: &str,
    target_head: &str,
    recovery_ref: &str,
    conflict_files: &[String],
    preflight: Option<&crate::worktree::rebase::MergePreflight>,
) -> String {
    let ahead = preflight
        .map(|p| {
            p.ahead_commits
                .iter()
                .map(|c| format!("- {} {}", &c.sha[..c.sha.len().min(10)], c.subject))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "- (unavailable)".into());
    let verify = record
        .verify_cmd
        .as_deref()
        .map(|c| format!("\nAfter the rebase completes, run the checks: {c}\n"))
        .unwrap_or_default();
    format!(
        "Your isolated task worktree is mid-rebase: the task branch `{branch}` hit conflicts while being rebased \
         onto the updated target branch `{target_branch}` (tip {target_head}). Resolve them now.\n\n\
         Original task: {}\n{}\n\
         Commits already on the target branch (preserve their intent):\n{ahead}\n\n\
         Conflicted files:\n{}\n\n\
         Instructions:\n\
         1. Read the conflicted files and the commits on both sides (`git log --oneline {target_head}` shows the target commits).\n\
         2. Resolve ONLY the conflicts so both the target-branch changes and this task's changes are preserved. Never revert target-branch work, never amend or rewrite delivered commits, never abort the rebase, never switch branches.\n\
         3. `git add` the resolved files and run `GIT_EDITOR=true git rebase --continue`; repeat until the rebase finishes.\n\
         4. Leave the worktree CLEAN on branch `{branch}` with the task commits appended on top of {target_head}.\n{verify}\n\
         Finish with the final HEAD SHA of `{branch}`. The original tip is preserved at {recovery_ref}.",
        record.task_title,
        record.task,
        conflict_files.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n"),
    )
}

/// Post-settle inspection of a delegated rebase: `Some(candidate)` only when the rebase is
/// concluded, the worktree is clean, HEAD is on the task branch, and the tip is a linear
/// chain of commits on top of the new base.
fn inspect_delegated(
    wt: &Path,
    branch: &str,
    target_branch: &str,
    target_head: &str,
) -> Option<crate::worktree::Candidate> {
    if wt_rebase::rebase_in_progress_in(wt) {
        return None;
    }
    if crate::worktree::branch::clean_worktree_reason(wt).is_some() {
        return None;
    }
    if wt_rebase::checked_out_branch_of(wt).as_deref() != Some(branch) {
        return None;
    }
    let head = crate::checkpoint::run_git_bytes(wt, &["rev-parse", "HEAD"], &[], None).ok()?;
    let head = String::from_utf8_lossy(&head).trim().to_string();
    if crate::worktree::branch::is_ancestor(wt, target_head, &head).ok() != Some(true) {
        return None;
    }
    crate::worktree::branch::pin_branch_candidate(wt, target_head, target_branch, branch, None, false).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair::mcp_tool;
    use crate::runtime::Core;
    use serde_json::json;
    use std::path::PathBuf;
    use std::process::Command;

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo(tag: &str) -> PathBuf {
        let root = crate::test_tmp().join(format!("h2-pair-rebase-{tag}-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&root).unwrap();
        run(&root, &["init", "-b", "main"]);
        run(&root, &["config", "user.name", "Test"]);
        run(&root, &["config", "user.email", "test@example.com"]);
        root
    }

    fn commit_all(dir: &Path, path: &str, content: &str, msg: &str) -> String {
        std::fs::write(dir.join(path), content).unwrap();
        run(dir, &["add", "-A"]);
        run(dir, &["commit", "-m", msg]);
        run(dir, &["rev-parse", "HEAD"])
    }

    /// Owner repo at base A on `main`, a detached daemon worktree with the task branch
    /// `herdr2/task/dp_<tag>` holding one worker commit, and the candidate pinned to `main`.
    fn fixture(
        tag: &str,
        worker_path: &str,
        worker_content: &str,
    ) -> (PathBuf, String, PathBuf, String, crate::worktree::Candidate) {
        let owner = init_repo(tag);
        let base = commit_all(&owner, "f.txt", "base\n", "base");
        let parent = crate::test_tmp().join(format!("h2-pair-rebase-wt-{tag}-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&parent).unwrap();
        let wt = crate::worktree::create_at(&owner, &parent, &base).unwrap().dir;
        let task_id = format!("dp_{tag}");
        let branch = format!("herdr2/task/{task_id}");
        crate::worktree::branch::open_task_branch(&wt, &base, &task_id).unwrap();
        let tip = commit_all(&wt, worker_path, worker_content, "task adds g");
        let cand = crate::worktree::branch::pin_branch_candidate(&wt, &base, "main", &branch, None, false)
            .unwrap()
            .expect("candidate");
        assert_eq!(cand.commit, tip);
        (owner, base, wt, branch, cand)
    }

    async fn test_core(
        tag: &str,
        owner: &Path,
        wt: &Path,
        base: &str,
        cand: &crate::worktree::Candidate,
    ) -> (Arc<Core>, String) {
        let root = crate::test_tmp().join(format!("h2-pair-rebase-core-{tag}-{}", crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.clone(),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
        let main = {
            let mut st = core.lock();
            let id = st
                .reg
                .create(
                    crate::agents::NewAgent {
                        argv: vec!["main".into()],
                        cwd: owner.to_string_lossy().into(),
                        keep: true,
                        ..Default::default()
                    },
                    1,
                )
                .unwrap();
            st.reg.agents[&id].address.clone()
        };
        core.pair
            .bind(
                &core,
                PairBindParams {
                    main: Some(main.clone()),
                    agent: Some("claude".into()),
                    lazy: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let wt_str = wt.to_string_lossy().into_owned();
        let mut inner = core.pair.inner.lock().unwrap();
        let b = inner.state.bindings.get_mut(&main).unwrap();
        b.status = PairStatus::Ready;
        b.active_worktree = Some(wt_str.clone());
        b.active_worktree_base = Some(base.to_string());
        b.history.push(PairDispatchRecord {
            id: "dp_test1".into(),
            status: "pending".into(),
            worktree: Some(wt_str),
            candidate: Some(cand.clone()),
            task_title: "add g file".into(),
            task: "Add the g file on the task branch.".into(),
            ..Default::default()
        });
        drop(inner);
        (core, main)
    }

    fn rebase_params(main: &str, delegate: bool) -> PairRebaseParams {
        PairRebaseParams {
            main: Some(main.to_string()),
            dispatch_id: Some("dp_test1".into()),
            delegate_conflicts: delegate,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn rebase_repins_and_merge_then_revert_succeed_end_to_end() {
        let (owner, base, wt, _branch, cand) = fixture("clean", "g.txt", "task g\n");
        // Main moves ahead with a disjoint file.
        let target = commit_all(&owner, "h.txt", "main h\n", "main adds h");
        let (core, main) = test_core("clean", &owner, &wt, &base, &cand).await;

        {
            let mut inner = core.pair.inner.lock().unwrap();
            let b = inner.state.bindings.get_mut(&main).unwrap();
            b.review_round = 1;
            let r = b.history.last_mut().unwrap();
            r.worker_check = Some(PairWorkerCheck { status: PairCheckStatus::Passed, summary: "old".into() });
            r.verify =
                Some(PairVerifyResult { ok: true, verified_commit: Some(cand.commit.clone()), ..Default::default() });
            r.receipt_state = Some("received".into());
            r.review = Some(
                serde_json::from_value(json!({"reviewerAddr":"a4","verdict":"approved","round":1,
                "maxRounds":2,"summary":"old","durationMs":12}))
                .unwrap(),
            );
        }
        // A stale-base merge is refused with diagnostics and leaves the record usable.
        let merge_view = core
            .pair
            .merge(
                &core,
                crate::pair::types::PairMergeParams {
                    main: Some(main.clone()),
                    dispatch_id: Some("dp_test1".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(merge_view.status, "manual_required");
        assert!(merge_view.preflight.is_some(), "stale base must carry preflight");
        assert!(merge_view.preflight.as_ref().unwrap().clean_mergeable);

        let res = core.pair.rebase(&core, rebase_params(&main, false)).await.unwrap();
        assert_eq!(res.status, "rebased");
        assert_eq!(res.new_base, target);
        assert_eq!(res.old_candidate.as_deref(), Some(cand.commit.as_str()));
        assert!(!res.resolved_by_worker);
        assert!(
            res.recovery_ref.as_deref().is_some_and(|r| r.starts_with(crate::worktree::rebase::RECOVERY_REF_PREFIX))
        );

        let new_cand = {
            let inner = core.pair.inner.lock().unwrap();
            let b = inner.state.bindings.get(&main).unwrap();
            assert_eq!(b.active_worktree_base.as_deref(), Some(target.as_str()));
            let rec = b.history.last().unwrap();
            assert_eq!(rec.status, "pending");
            assert_eq!(rec.post_ref.as_deref(), res.new_candidate.as_deref());
            assert_eq!(b.review_round, 0);
            assert!(rec.verify.is_none() && rec.worker_check.is_none() && rec.review.is_none());
            let old = &rec.prior_evidence[0];
            assert_eq!(old.commit, cand.commit);
            assert_eq!(old.recovery_ref, res.recovery_ref.as_deref().unwrap());
            assert_eq!(old.review.as_ref().unwrap().verdict, "approved");
            assert!(old.verify.as_ref().unwrap().ok);
            assert_eq!(old.receipt_state.as_deref(), Some("received"));
            let summary = report::summary(&serde_json::to_value(rec).unwrap());
            assert!(summary["verify"].is_null() && summary["review"].is_null());
            assert_eq!(summary["acceptance"]["receipt"]["state"], "superseded");
            assert!(
                summary["acceptance"]["blockers"].as_array().unwrap().contains(&json!("candidate_requires_recheck"))
            );
            rec.candidate.clone().unwrap()
        };
        let denied = core
            .pair
            .merge(
                &core,
                PairMergeParams {
                    main: Some(main.clone()),
                    dispatch_id: Some("dp_test1".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(denied.message.contains("--candidate"));
        assert_eq!(run(&owner, &["rev-parse", "HEAD"]), target);
        assert_eq!(new_cand.base_commit, target);
        assert_ne!(new_cand.commit, cand.commit);
        // The worktree HEAD is the re-pinned tip; the recovery ref holds the old tip.
        assert_eq!(run(&wt, &["rev-parse", "HEAD"]), new_cand.commit);
        assert_eq!(run(&owner, &["rev-parse", res.recovery_ref.as_deref().unwrap()]), cand.commit);

        // The re-pinned candidate now fast-forwards cleanly and supports rollback.
        let owner2 = owner.clone();
        let outcome =
            tokio::task::spawn_blocking(move || crate::worktree::merge_candidate(&owner2, &new_cand).unwrap())
                .await
                .unwrap();
        let crate::worktree::MergeOutcome::Merged { landed_commit, target_branch } = outcome else {
            panic!("expected a clean fast-forward after rebase");
        };
        assert_eq!(target_branch, "main");
        let landed = crate::worktree::LandedRecord {
            base_commit: target,
            landed_commit,
            target_branch: "main".into(),
            manual: false,
            auto_revert_safe: true,
            candidate: None,
            worktree_applied: false,
        };
        let owner3 = owner.clone();
        tokio::task::spawn_blocking(move || crate::worktree::revert_landed(&owner3, &landed).unwrap()).await.unwrap();
        // The task's file is gone again; main's own commit stays.
        assert!(!owner.join("g.txt").exists());
        assert_eq!(std::fs::read(owner.join("h.txt")).unwrap(), b"main h\n");
    }

    #[tokio::test]
    async fn rebase_conflict_without_delegate_reports_and_restores() {
        let (owner, base, wt, branch, cand) = fixture("conflict", "f.txt", "task overwrite\n");
        // Main rewrites the same file differently → textual conflict.
        let target = commit_all(&owner, "f.txt", "main overwrite\n", "main rewrites f");
        let (core, main) = test_core("conflict", &owner, &wt, &base, &cand).await;

        let res = core.pair.rebase(&core, rebase_params(&main, false)).await.unwrap();
        assert_eq!(res.status, "conflict");
        assert!(!res.conflict_files.is_empty());
        assert!(!res.resolved_by_worker);
        assert!(res.hint.as_deref().is_some_and(|h| h.contains("--delegate")));
        assert_eq!(run(&owner, &["rev-parse", res.recovery_ref.as_deref().unwrap()]), cand.commit);
        assert_eq!(run(&owner, &["rev-parse", "HEAD"]), target);
        // Aborted cleanly back to the old tip; the record keeps its old candidate.
        assert_eq!(run(&wt, &["rev-parse", "HEAD"]), cand.commit);
        assert_eq!(run(&wt, &["symbolic-ref", "--short", "HEAD"]), branch);
        let inner = core.pair.inner.lock().unwrap();
        let b = inner.state.bindings.get(&main).unwrap();
        assert_eq!(b.history.last().unwrap().candidate.as_ref().unwrap().base_commit, base);
        assert_eq!(b.active_worktree_base.as_deref(), Some(base.as_str()));
    }

    #[tokio::test]
    async fn rebase_reports_up_to_date_without_mutation() {
        let (owner, base, wt, _branch, cand) = fixture("uptodate", "g.txt", "task g\n");
        let (core, main) = test_core("uptodate", &owner, &wt, &base, &cand).await;

        let res = core.pair.rebase(&core, rebase_params(&main, false)).await.unwrap();
        assert_eq!(res.status, "up_to_date");
        assert_eq!(res.new_base, base);
        let inner = core.pair.inner.lock().unwrap();
        let b = inner.state.bindings.get(&main).unwrap();
        assert_eq!(b.history.last().unwrap().candidate.as_ref().unwrap().commit, cand.commit);
        assert_eq!(b.active_worktree_base.as_deref(), Some(base.as_str()));
    }

    #[test]
    fn mcp_rebase_routes_and_blocks_sub_roles() {
        let (method, params) =
            mcp_tool::route_with_role(None, &json!({ "action": "rebase", "main": "t1" }), None).unwrap();
        assert_eq!(method, "pair.rebase");
        assert_eq!(params["main"], "t1");
        // `delegate` maps onto delegateConflicts; the snake_case alias works too.
        let (_, params) =
            mcp_tool::route_with_role(None, &json!({ "action": "rebase", "delegate": true }), None).unwrap();
        assert_eq!(params["delegateConflicts"], true);
        let (_, params) =
            mcp_tool::route_with_role(None, &json!({ "action": "rebase", "delegate_conflicts": true }), None).unwrap();
        assert_eq!(params["delegateConflicts"], true);
        for role in ["sub", "reviewer"] {
            let err = mcp_tool::route_with_role(None, &json!({ "action": "rebase" }), Some(role)).unwrap_err();
            assert!(err.contains("recursive delegation is disabled"), "{role}: {err}");
        }
    }
}
