//! Pair v2 owner integration: explicit `pair.merge` / `pair.merged` / `pair.reject` calls that
//! conclude a pinned pending candidate. These are owner-only operations — the paired sub-agent
//! and the independent reviewer can never invoke them (`assert_not_sub_caller`), and stale,
//! failed, rework-in-progress, concurrent or duplicate calls never write the owner repository.

use super::PairRuntime;
use super::types::*;
use crate::rpc::RpcError;
use crate::worktree::{self, MergeOutcome};
use std::path::Path;
use std::sync::Arc;

use crate::runtime::Core;

/// Locates the record a v2 owner operation applies to, enforcing the state machine.
fn resolve_v2_record(
    this: &PairRuntime,
    main_addr: &str,
    dispatch_id: Option<&str>,
    require_pending: bool,
) -> Result<(String, PairDispatchRecord), RpcError> {
    let inner = this.inner.lock().unwrap_or_else(|p| p.into_inner());
    let b = inner.state.bindings.get(main_addr).ok_or_else(|| {
        RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
    })?;
    let rec = if let Some(id) = dispatch_id.map(str::trim).filter(|s| !s.is_empty()) {
        b.history.iter().rev().find(|r| r.id == id)
    } else {
        // Default: the latest record with a pinned candidate.
        b.history.iter().rev().find(|r| r.candidate.is_some())
    }
    .ok_or_else(|| RpcError::new("not_found", "no dispatch with a pinned candidate found for this pair", ""))?;
    if b.history.last().is_none_or(|r| r.id != rec.id) || b.active_worktree != rec.worktree {
        return Err(RpcError::invalid_params("stale dispatch"));
    }
    if rec.by_main && require_pending && dispatch_id != Some(rec.id.as_str()) {
        return Err(RpcError::invalid_params("give the Main dispatch ID with --id"));
    }
    if rec.candidate.is_none() {
        return Err(RpcError::new(
            "invalid_state",
            format!("dispatch {} is a legacy record without a pinned candidate", rec.id),
            "",
        ));
    }
    if require_pending && rec.status != "pending" && !(rec.by_main && rec.status == "manual_required") {
        return Err(RpcError::new(
            "invalid_state",
            format!("dispatch {} is `{}`, not `pending`", rec.id, rec.status),
            match rec.status.as_str() {
                _ if b.takeover.is_some() => "fix the retained checkout and run pair finish".to_string(),
                "changes_requested" if b.review_handoff_turn.is_some() => "use pair takeover for the current task".to_string(),
                "verify_failed" => "re-dispatch so the sub-agent repairs the work, or run `h2 pair reject` to return it to the worker for edits".to_string(),
                "changes_requested" => "re-dispatch the review findings, or run `h2 pair reject` to return the work to the worker".to_string(),
                "merged" => "already integrated; see `h2 pair rollback` to undo it".to_string(),
                "rejected" | "rolled_back" => "this dispatch's work is no longer pending".to_string(),
                other => format!("current status is {other:?}; no owner write performed"),
            },
        ));
    }
    // Old takeover records may carry a Core check. Preserve their commit match on upgrade.
    if require_pending
        && rec.by_main
        && let Some(v) = &rec.verify
        && (!v.ok || v.verified_commit.as_ref() != rec.candidate.as_ref().map(|c| &c.commit))
    {
        return Err(RpcError::invalid_params("outdated legacy verification"));
    }
    Ok((b.cwd.clone(), rec.clone()))
}

/// Acquires the per-main dispatch lock so concurrent merge/reject/dispatch calls serialize.
pub(super) fn lock_pair(this: &PairRuntime, main_addr: &str) -> Result<tokio::sync::OwnedMutexGuard<()>, RpcError> {
    let lock = this.dispatch_lock_for(main_addr);
    lock.try_lock_owned().map_err(|_| {
        RpcError::new(
            "busy",
            format!("pair sub-agent for {main_addr} is executing a dispatch"),
            "wait for it to finish before integrating",
        )
    })
}

pub(super) fn record_decision(
    rec: &mut PairDispatchRecord,
    tasks: &mut std::collections::BTreeMap<String, super::task_record::PairTaskRecord>,
    status: &str,
) {
    let now = super::now_ms();
    if !rec.by_main
        && rec.status == "pending"
        && let Some(m) = rec.meter.as_mut()
    {
        m.decision_latency_ms = now.checked_sub(rec.created_ms.saturating_add(rec.elapsed_ms));
    }
    if let Some(task) = rec.task_id.as_ref().and_then(|id| tasks.get_mut(id)) {
        task.push_progress(status, Some(rec.id.clone()), now);
    }
}

impl PairRuntime {
    async fn check_external(&self, core: &Core, main: &str, record: &PairDispatchRecord) -> Result<(), RpcError> {
        if record.external_patches.is_empty() {
            return Ok(());
        }
        let patches = record.external_patches.clone();
        if let Err(issue) = tokio::task::spawn_blocking(move || super::evidence::check(&patches))
            .await
            .map_err(|e| RpcError::internal(e.to_string()))?
        {
            self.update_binding_state(core, main, |b| {
                if let Some(r) = b.history.last_mut().filter(|r| r.id == record.id) {
                    r.status = "changes_requested".into();
                    r.summary = issue.clone();
                    r.evidence_issues.push(issue.clone());
                    if let Some(review) = r.review.as_mut() {
                        review.verdict = "changes_requested".into();
                        review.summary = issue.clone();
                    }
                }
            });
            return Err(RpcError::new("invalid_state", issue, "export the external patches again and repeat review"));
        }
        Ok(())
    }
    /// Integrate the pending worker candidate or a legacy Main candidate.
    pub async fn merge(&self, core: &Arc<Core>, p: PairMergeParams) -> Result<PairMergeResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = super::resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        super::takeover::check_caller(core, &main_addr, p.caller.as_deref())?;
        let _guard = lock_pair(self, &main_addr)?;

        let (cwd, record) = resolve_v2_record(self, &main_addr, p.dispatch_id.as_deref(), true)?;
        self.note_turn_pair_activity(core, &main_addr);
        let result = self.integrate_locked(core, main_addr, cwd, record, p.candidate).await?;
        if result.merged || result.partial {
            self.note_pair_integration(core, &result.main_addr);
        }
        Ok(result)
    }

    /// The caller holds the per-Main lock from candidate selection through landing.
    pub(super) async fn integrate_locked(
        &self,
        core: &Core,
        main_addr: String,
        cwd: String,
        record: PairDispatchRecord,
        expected: Option<String>,
    ) -> Result<PairMergeResult, RpcError> {
        self.check_external(core, &main_addr, &record).await?;
        if !record.prior_evidence.is_empty() && expected.as_deref().is_none_or(|sha| sha.trim().is_empty()) {
            return Err(RpcError::invalid_params("re-check the rebased candidate and pass its SHA with --candidate"));
        }
        let dispatch_id = record.id.clone();
        let worktree_dir = record.worktree.clone().unwrap_or_default();
        let candidate = record.candidate.clone().expect("validated candidate");
        if record.by_main && expected.as_deref().is_none_or(|v| v.trim().is_empty()) {
            return Err(RpcError::invalid_params("give the Main candidate SHA with --candidate"));
        }
        if let Some(explicit) = expected.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && explicit != candidate.commit
        {
            return Err(RpcError::new(
                "invalid_params",
                format!(
                    "--candidate {explicit} does not match dispatch {dispatch_id}'s pinned candidate {}",
                    candidate.commit
                ),
                "",
            ));
        }
        let target_branch = candidate.target_branch.clone();

        // Check that the pinned tree still matches the checkout before writing the owner.
        let provider = !candidate.provider_repos.is_empty();
        if provider && expected.as_deref() != Some(&candidate.commit) {
            return Err(RpcError::invalid_params("confirm the Provider manifest with --candidate"));
        }
        if candidate.multi_repo.is_some() {
            return self
                .integrate_multi_repo_locked(core, &main_addr, &dispatch_id, &record, &candidate, &worktree_dir)
                .await;
        }
        if !provider && !worktree_dir.is_empty() {
            let dir = worktree_dir.clone();
            let cand = candidate.clone();
            // Task-branch deliveries are verified DIRECTLY (branch + HEAD SHA + clean worktree
            // + no in-progress operation) instead of re-pinning a temp tree: identical trees
            // under different SHAs are rejected, and no temp-index `git add -A` ever runs.
            // Legacy candidates keep the original drift report with its changed-path list.
            let (drift_reason, drift_files): (Option<String>, Vec<String>) = if cand.branch.is_some() {
                let reason = tokio::task::spawn_blocking(move || {
                    worktree::branch::verify_task_branch_delivery(Path::new(&dir), &cand).err()
                })
                .await
                .map_err(|e| RpcError::internal(format!("delivery verification failed: {e}")))?;
                (reason, Vec::new())
            } else {
                let drift = tokio::task::spawn_blocking(move || worktree::check_drift(Path::new(&dir), &cand))
                    .await
                    .map_err(|e| RpcError::internal(format!("drift check failed: {e}")))?
                    .map_err(|e| RpcError::internal(format!("drift check failed: {e}")))?;
                let mut files = Vec::new();
                if drift.drifted {
                    files.extend(drift.added.iter().cloned());
                    files.extend(drift.modified.iter().cloned());
                    files.extend(drift.deleted.iter().cloned());
                    (Some(format!("worktree changed after pinning ({})", files.join(", "))), files)
                } else {
                    (None, Vec::new())
                }
            };
            if let Some(reason) = drift_reason {
                if record.status != "dispatching" {
                    self.update_binding_state(core, &main_addr, |b| {
                        if let Some(r) = b.history.last_mut() {
                            r.status = "workspace_changed".into();
                        }
                    });
                }
                return Ok(PairMergeResult {
                    external_repos: record.external_repos,
                    dispatch_id,
                    main_addr: main_addr.clone(),
                    merged: false,
                    status: "rejected_stale".into(),
                    landed_commit: None,
                    target_branch,
                    reason: Some(reason),
                    files: drift_files,
                    preflight: None,
                    partial: false,
                    repos: Vec::new(),
                    hint: Some(if record.by_main {
                        "run pair finish again in the retained Main checkout".into()
                    } else {
                        "re-dispatch the drift as a new round, or run `h2 pair reject`".into()
                    }),
                    auto_context_action: None,
                });
            }
        }

        // Enforce required provider verification right before merge so missing or expired evidence never lands.
        if let Some(spec) = record.verification.clone() {
            if !provider {
                return Err(RpcError::new("invalid_state", "verification requires a workspace provider candidate", ""));
            }
            let owner_check = cwd.clone();
            let dir_check = worktree_dir.clone();
            let cand_id = candidate.commit.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                super::verification::verify_provider(Path::new(&owner_check), Path::new(&dir_check), &cand_id, &spec)
            })
            .await
            .map_err(|e| RpcError::internal(format!("verification check failed: {e}")))?;
            if !outcome.ok {
                let reason = outcome.reason.clone().unwrap_or_else(|| "missing or stale verification evidence".into());
                self.update_binding_state(core, &main_addr, |b| {
                    if let Some(r) = b.history.last_mut().filter(|r| r.id == dispatch_id) {
                        r.verification_result = Some(outcome.clone());
                        r.status = "verify_failed".into();
                        r.summary = format!("provider verification failed: {reason}");
                    }
                });
                return Err(RpcError::new(
                    "verification_required",
                    format!("provider verification failed: {reason}"),
                    "collect fresh passing verification evidence for this candidate before merging",
                ));
            }
            self.update_binding_state(core, &main_addr, |b| {
                if let Some(r) = b.history.last_mut().filter(|r| r.id == dispatch_id) {
                    r.verification_result = Some(outcome);
                }
            });
        }

        let owner = cwd.clone();
        let cand = candidate.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            if provider {
                worktree::provider::validate_locations(Path::new(&worktree_dir), &cand.provider_repos)?;
                super::provider::action(Path::new(&owner), "merge", &cand.commit, Some(Path::new(&worktree_dir)))?;
                Ok(MergeOutcome::Merged { landed_commit: cand.commit, target_branch: cand.target_branch })
            } else {
                worktree::merge_candidate(Path::new(&owner), &cand)
            }
        })
        .await
        .map_err(|e| RpcError::internal(format!("merge task failed: {e}")))?
        .map_err(|e| RpcError::internal(format!("merge failed: {e}")))?;

        match outcome {
            MergeOutcome::Merged { landed_commit, target_branch: landed_branch } => {
                let landed = worktree::LandedRecord {
                    base_commit: candidate.base_commit.clone(),
                    landed_commit: landed_commit.clone(),
                    target_branch: landed_branch.clone(),
                    manual: false,
                    auto_revert_safe: true,
                    candidate: Some(candidate.clone()),
                    worktree_applied: false,
                };
                self.conclude_record(core, &main_addr, &dispatch_id, "merged", Some(landed), &candidate).await?;
                let auto_context_action = self.auto_govern_context_after_merge(core, &main_addr).await;
                Ok(PairMergeResult {
                    external_repos: record.external_repos,
                    dispatch_id,
                    main_addr: main_addr.clone(),
                    merged: true,
                    status: "merged".into(),
                    landed_commit: Some(landed_commit),
                    target_branch: landed_branch,
                    reason: None,
                    files: Vec::new(),
                    preflight: None,
                    partial: false,
                    repos: Vec::new(),
                    hint: None,
                    auto_context_action,
                })
            }
            MergeOutcome::AppliedToWorktree { commit, target_branch: landed_branch, files } => {
                // Snapshot baseline: only the worker delta landed in the owner working tree;
                // HEAD, the branch and the index are untouched — the owner reviews and commits.
                let landed = worktree::LandedRecord {
                    base_commit: candidate.base_commit.clone(),
                    landed_commit: commit,
                    target_branch: landed_branch.clone(),
                    manual: false,
                    auto_revert_safe: true,
                    candidate: Some(candidate.clone()),
                    worktree_applied: true,
                };
                self.conclude_record(core, &main_addr, &dispatch_id, "merged", Some(landed), &candidate).await?;
                let auto_context_action = self.auto_govern_context_after_merge(core, &main_addr).await;
                Ok(PairMergeResult {
                    external_repos: record.external_repos,
                    dispatch_id,
                    main_addr: main_addr.clone(),
                    merged: true,
                    status: "applied".into(),
                    landed_commit: None,
                    target_branch: landed_branch,
                    reason: Some(
                        "snapshot baseline: the worker delta was applied to the working tree only; HEAD, the branch and the index are untouched".into(),
                    ),
                    files,
                    preflight: None,
                    partial: false,
                    repos: Vec::new(),
                    hint: Some("commit the applied delta when satisfied, or run `h2 pair rollback` to undo it".into()),
                    auto_context_action,
                })
            }
            MergeOutcome::ManualRequired { reason, files, preflight } => {
                let hint = if preflight.is_some() {
                    format!(
                        "rebase the retained task worktree onto the updated target branch (`h2 pair rebase --id {dispatch_id}`), \
                         or integrate manually and register it with `h2 pair merged --id {dispatch_id} --commit <sha>`"
                    )
                } else {
                    format!(
                        "integrate manually in the owner workspace, then run `h2 pair merged --id {dispatch_id} --commit <sha>`"
                    )
                };
                Ok(PairMergeResult {
                    external_repos: record.external_repos,
                    dispatch_id: dispatch_id.clone(),
                    main_addr: main_addr.clone(),
                    merged: false,
                    status: "manual_required".into(),
                    landed_commit: None,
                    target_branch,
                    reason: Some(reason),
                    files,
                    preflight,
                    partial: false,
                    repos: Vec::new(),
                    hint: Some(hint),
                    auto_context_action: None,
                })
            }
        }
    }

    async fn integrate_multi_repo_locked(
        &self,
        core: &Core,
        main_addr: &str,
        dispatch_id: &str,
        record: &PairDispatchRecord,
        candidate: &worktree::Candidate,
        worktree_dir: &str,
    ) -> Result<PairMergeResult, RpcError> {
        if record.verification.is_some() {
            return Err(RpcError::new("invalid_state", "verification requires a workspace provider candidate", ""));
        }
        let dir = worktree_dir.to_string();
        let expected = candidate.clone();
        let drift = tokio::task::spawn_blocking(move || -> Result<Option<String>, String> {
            crate::worktree::multi_repo::validate_multi_repo_candidate(&expected)?;
            if expected.multi_repo.as_ref().is_none_or(|multi| multi.repos.is_empty()) {
                return Ok(Some("multi-repository candidate contains no repositories".into()));
            }
            if dir.is_empty() {
                return Ok(Some("multi-repository candidate has no retained aggregate checkout".into()));
            }
            match crate::worktree::multi_repo::candidate::build_multi_repo_candidate_at(Path::new(&dir))? {
                Some(current) if current == expected => Ok(None),
                Some(current) => Ok(Some(format!(
                    "multi-repository worktree changed after pinning (current candidate {})",
                    current.commit
                ))),
                None => Ok(Some("multi-repository task branches no longer contain the pinned changes".into())),
            }
        })
        .await
        .map_err(|e| RpcError::internal(format!("multi-repository drift check failed: {e}")))?
        .map_err(RpcError::internal)?;
        if let Some(reason) = drift {
            if record.status != "dispatching" {
                self.update_binding_state(core, main_addr, |b| {
                    if let Some(r) = b.history.last_mut() {
                        r.status = "workspace_changed".into();
                    }
                });
            }
            return Ok(PairMergeResult {
                external_repos: record.external_repos.clone(),
                dispatch_id: dispatch_id.to_string(),
                main_addr: main_addr.to_string(),
                merged: false,
                status: "rejected_stale".into(),
                landed_commit: None,
                target_branch: candidate.target_branch.clone(),
                reason: Some(reason),
                files: Vec::new(),
                preflight: None,
                partial: false,
                repos: Vec::new(),
                hint: Some("re-dispatch the drift as a new round, or run `h2 pair reject`".into()),
                auto_context_action: None,
            });
        }
        let repos = candidate.multi_repo.as_ref().map(|multi| multi.repos.clone()).unwrap_or_default();
        let outcomes =
            tokio::task::spawn_blocking(move || crate::worktree::multi_repo::merge::merge_multi_repo_candidate(&repos))
                .await
                .map_err(|e| RpcError::internal(format!("multi-repository merge task failed: {e}")))?;
        let failed: Vec<&crate::worktree::multi_repo::merge::MultiRepoMergeOutcome> =
            outcomes.iter().filter(|outcome| !outcome.merged).collect();
        if failed.is_empty() {
            let landed = worktree::LandedRecord {
                base_commit: candidate.base_commit.clone(),
                landed_commit: candidate.commit.clone(),
                target_branch: candidate.target_branch.clone(),
                manual: true,
                auto_revert_safe: false,
                candidate: Some(candidate.clone()),
                worktree_applied: false,
            };
            self.conclude_record(core, main_addr, dispatch_id, "merged", Some(landed), candidate).await?;
            let auto_context_action = self.auto_govern_context_after_merge(core, main_addr).await;
            return Ok(PairMergeResult {
                external_repos: record.external_repos.clone(),
                dispatch_id: dispatch_id.to_string(),
                main_addr: main_addr.to_string(),
                merged: true,
                status: "merged".into(),
                landed_commit: None,
                target_branch: candidate.target_branch.clone(),
                reason: None,
                files: Vec::new(),
                preflight: None,
                partial: false,
                repos: outcomes,
                hint: Some(
                    "multi-repository changes merged per repository (see repos for each landed commit); no cross-repository automatic rollback is available"
                        .into(),
                ),
                auto_context_action,
            });
        }
        let any_merged = outcomes.iter().any(|outcome| outcome.status == "merged");
        let partial = any_merged;
        let reason = failed
            .iter()
            .map(|outcome| {
                format!(
                    "{}: {}",
                    outcome.logical_name,
                    outcome.reason.clone().unwrap_or_else(|| outcome.status.clone())
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        let mut files = Vec::new();
        for outcome in &failed {
            for file in &outcome.files {
                let path = if file.starts_with(&format!("{}/", outcome.logical_name)) {
                    file.clone()
                } else {
                    format!("{}/{}", outcome.logical_name, file)
                };
                if !files.contains(&path) {
                    files.push(path);
                }
            }
        }
        let preflight = failed.iter().find_map(|outcome| outcome.preflight.clone());
        let hint = if partial {
            format!(
                "already merged repositories remain landed; resolve the failed repositories manually, then re-run `h2 pair merge --id {dispatch_id}` for the remaining work (no cross-repository automatic rollback)"
            )
        } else {
            format!(
                "resolve the blocking repository state, then retry `h2 pair merge --id {dispatch_id}` (no cross-repository automatic rollback)"
            )
        };
        Ok(PairMergeResult {
            external_repos: record.external_repos.clone(),
            dispatch_id: dispatch_id.to_string(),
            main_addr: main_addr.to_string(),
            merged: false,
            status: if partial { "partial_merged".into() } else { "manual_required".into() },
            landed_commit: None,
            target_branch: candidate.target_branch.clone(),
            reason: Some(reason),
            files,
            preflight,
            partial,
            repos: outcomes,
            hint: Some(hint),
            auto_context_action: None,
        })
    }

    /// `pair.merged` — register the real commit a manual integration produced. Validates the
    /// commit is genuinely new since the base and reachable on the target branch; a landing
    /// whose content/parent does not exactly match the candidate is marked manual (mixed), which
    /// disables automatic revert.
    pub async fn merged(&self, core: &Arc<Core>, p: PairMergedParams) -> Result<PairMergedResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let commit = p.commit.trim().to_string();
        if commit.is_empty() {
            return Err(RpcError::invalid_params("`commit` (the real integrated commit SHA) is required"));
        }
        let (main_addr, _) = super::resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        super::takeover::check_caller(core, &main_addr, p.caller.as_deref())?;
        let _guard = lock_pair(self, &main_addr)?;

        let (cwd, record) = resolve_v2_record(self, &main_addr, p.dispatch_id.as_deref(), true)?;
        self.note_turn_pair_activity(core, &main_addr);
        self.check_external(core, &main_addr, &record).await?;
        let dispatch_id = record.id;
        let candidate = record.candidate.expect("validated candidate");
        let owner = cwd.clone();
        if !candidate.provider_repos.is_empty() {
            return Err(RpcError::invalid_params("a single manual commit cannot confirm a Provider manifest"));
        }
        if candidate.multi_repo.is_some() {
            return Err(RpcError::invalid_params(
                "multi-repository candidates merge per repository; a single manual commit cannot confirm them",
            ));
        }
        let base = candidate.base_commit.clone();
        let branch = candidate.target_branch.clone();
        let cand = candidate.clone();
        let landed_commit = commit.clone();
        let landed = tokio::task::spawn_blocking(move || {
            worktree::record_manual_merge(Path::new(&owner), &base, &branch, &landed_commit, Some(&cand))
        })
        .await
        .map_err(|e| RpcError::internal(format!("record task failed: {e}")))?
        .map_err(|e| RpcError::new("invalid_state", e, "land the candidate on the target branch first, then re-run"))?;

        let exact = !landed.manual;
        let manual = landed.manual;
        let result = PairMergedResult {
            external_repos: record.external_repos,
            dispatch_id: dispatch_id.clone(),
            main_addr: main_addr.clone(),
            landed_commit: landed.landed_commit.clone(),
            target_branch: landed.target_branch.clone(),
            exact,
            manual,
        };
        self.conclude_record(core, &main_addr, &dispatch_id, "merged", Some(landed), &candidate).await?;
        let _ = self.auto_govern_context_after_merge(core, &main_addr).await;
        self.note_pair_integration(core, &main_addr);
        Ok(result)
    }

    /// `pair.reject` — return a pending candidate to the worker for edits: the isolated
    /// worktree and the warm sub-agent context are KEPT for the next dispatch as a rework
    /// round, and any prior approval is invalidated (the record leaves `pending`). Nothing is
    /// discarded — only rollback discards. Never writes the owner repository.
    pub async fn reject(&self, core: &Arc<Core>, p: PairRejectParams) -> Result<PairRejectResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = super::resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        super::takeover::check_caller(core, &main_addr, p.caller.as_deref())?;
        let _guard = lock_pair(self, &main_addr)?;

        let (_, record) = resolve_v2_record(self, &main_addr, p.dispatch_id.as_deref(), false)?;
        let PairDispatchRecord { id: dispatch_id, status, patch_file, .. } = record;
        if !matches!(
            status.as_str(),
            "workspace_changed" | "pending" | "verify_failed" | "changes_requested" | "blocked"
        ) {
            return Err(RpcError::new(
                "invalid_state",
                format!(
                    "dispatch {} is `{}`; only pending or rework-in-progress dispatches can be returned to the worker",
                    dispatch_id, status
                ),
                "",
            ));
        }
        // Invalidate the approval and mark the rework request; the worktree, its pinned
        // candidate reference, and the sub-agent stay in place for the next dispatch.
        self.update_binding_state(core, &main_addr, |b| {
            if let Some(rec) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                record_decision(rec, &mut b.tasks, "rejected");
                rec.status = "rejected".to_string();
                rec.landed = None;
            }
        });
        Ok(PairRejectResult { dispatch_id, main_addr, status: "rejected".into(), patch_file })
    }

    /// Persist the concluded state transactionally, then release the candidate ref on a blocking
    /// thread. If `state.json` persistence fails or the binding vanished, keep the candidate ref
    /// intact and surface an actionable error so the landed commit is never silently lost (N5).
    async fn conclude_record(
        &self,
        core: &Core,
        main_addr: &str,
        dispatch_id: &str,
        new_status: &str,
        landed: Option<worktree::LandedRecord>,
        candidate: &worktree::Candidate,
    ) -> Result<(), RpcError> {
        let landed_desc = landed
            .as_ref()
            .map(|l| format!(" (landed {} on {})", l.landed_commit, l.target_branch))
            .unwrap_or_default();
        let mut repo_root: Option<std::path::PathBuf> = None;
        let mut updated_record = false;
        let snap_input = (new_status == "merged")
            .then(|| {
                let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner.state.bindings.get(main_addr).and_then(|b| {
                    let rec = b.history.iter().rev().find(|r| r.id == dispatch_id)?.clone();
                    Some((std::path::PathBuf::from(&b.cwd), rec))
                })
            })
            .flatten();
        let captured_snapshot = if let Some((owner_dir, rec_snap)) = snap_input {
            let cand_files = candidate.changed_files.clone();
            let ts = super::now_ms();
            tokio::task::spawn_blocking(move || {
                super::interface_snap::capture_from_landed(&owner_dir, &rec_snap, &cand_files, ts)
            })
            .await
            .ok()
            .flatten()
        } else {
            None
        };
        let persisted = self
            .try_update_binding_state(core, main_addr, |b| {
                if let Some(ref snap) = captured_snapshot {
                    b.last_slice_snapshot = Some(snap.clone());
                }
                if let Some(rec) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                    if rec.by_main {
                        if let Some(m) = &mut rec.meter {
                            m.delivery = Some(new_status.into());
                        }
                        rec.elapsed_ms = super::now_ms().saturating_sub(rec.created_ms);
                        rec.summary = if landed.as_ref().is_some_and(|l| l.worktree_applied) {
                            "Main changes applied to the working tree."
                        } else {
                            "Main changes merged."
                        }
                        .into();
                        b.consecutive_failures = 0;
                        if b.active_dispatch_id.as_deref() == Some(dispatch_id) {
                            b.active_dispatch_id = None;
                            b.status = PairStatus::Ready;
                            b.total_dispatches = b.total_dispatches.saturating_add(1);
                        }
                    }
                    b.takeover = None;
                    b.review_handoff_turn = None;
                    b.review_round = 0;
                    b.review_base_ref = None;
                    record_decision(rec, &mut b.tasks, new_status);
                    rec.status = new_status.to_string();
                    rec.landed = landed.clone();
                    updated_record = true;
                }
                repo_root = Some(std::path::PathBuf::from(&b.cwd));
            })
            .map_err(|e| {
                RpcError::internal(format!(
                    "failed persisting pair state after integration{landed_desc}: {}; candidate ref {} was preserved",
                    e.message, candidate.commit
                ))
            })?;
        if !persisted || !updated_record {
            return Err(RpcError::internal(format!(
                "pair binding or dispatch {dispatch_id} vanished before persisting integration{landed_desc}; candidate ref {} was preserved",
                candidate.commit
            )));
        }
        if let Some(root) = repo_root {
            let cand = candidate.clone();
            let _ = tokio::task::spawn_blocking(move || worktree::drop_candidate_ref(&root, &cand)).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
