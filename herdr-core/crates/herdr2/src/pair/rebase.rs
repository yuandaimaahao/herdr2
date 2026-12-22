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

/// Explicit fail-closed refusal for rebasing a multi-repository Pair candidate. Performs no I/O
/// and never mutates owner repositories, worktrees, task branches, refs, or Pair state.
pub(crate) fn refuse_multi_repo_rebase(
    record: &PairDispatchRecord,
    candidate: &crate::worktree::Candidate,
) -> RpcError {
    let repos: Vec<String> = candidate
        .multi_repo
        .as_ref()
        .map(|multi| {
            multi
                .repos
                .iter()
                .map(|repo| format!("{} ({} -> {})", repo.logical_name, repo.branch, repo.target_branch))
                .collect()
        })
        .unwrap_or_default();
    let repo_list = if repos.is_empty() { String::new() } else { format!(" Repositories: {}.", repos.join(", ")) };
    RpcError::new(
        "invalid_state",
        format!(
            "dispatch {} is a multi-repository candidate; `h2 pair rebase` does not automatically rebase independent repositories",
            record.id
        ),
        format!(
            "Nothing was changed. Rebase or merge each repository's task branch manually in its isolated worktree (or re-dispatch a fresh multi-repository task), then re-pin and review with `h2 pair diff --id {}`; no cross-repository automatic rebase is provided.{repo_list}",
            record.id
        ),
    )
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
    if let Some(candidate) = rec.candidate.as_ref().filter(|candidate| candidate.multi_repo.is_some()) {
        return Err(refuse_multi_repo_rebase(rec, candidate));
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
            verify_mode: record.verify_mode,
            verification: record.verification.clone(),
            strict_files: false,
            acceptance: None,
            constraints: None,
            out_of_scope: None,
            slice: None,
            split_advisory: None,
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
mod tests;
