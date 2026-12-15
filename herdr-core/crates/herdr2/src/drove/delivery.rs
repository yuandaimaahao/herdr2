//! Worker completion freezes a private candidate. Only the coordinator integrates it.
use super::{http::ApiErr, integrate, notify::notify_coordinator, types::*};
use crate::{
    runtime::Core,
    worktree::{self, MergeOutcome, RepoMergeGuard},
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

fn invalid(reason: impl Into<String>) -> ApiErr {
    ApiErr::new(409, "invalid_state", reason)
}
fn stale() -> ApiErr {
    ApiErr::new(409, "stale_attempt", "The candidate changed. Inspect the task again.")
}
fn drift(phase: &str, why: impl std::fmt::Display) -> ApiErr {
    ApiErr::new(
        422,
        "workspace_changed",
        format!(
            "{phase}: {why}. Clean the isolated worktree or run h2 drove worker patch-export and repeat verification and review."
        ),
    )
}
pub(super) fn reserved(task: &Task) -> bool {
    // A coordinator takeover hold (idle or mid-verification) keeps the checkout reserved:
    // no warm worker reuse, no reset, no cleanup while the coordinator owns it.
    task.takeover.is_some()
        || task.status == TaskStatus::AwaitingApproval
        || task.exec_phase == Some(TaskPhase::Rework)
        || (!matches!(task.status, TaskStatus::Cancelled | TaskStatus::Succeeded | TaskStatus::Skipped)
            && task.review_circuit.as_ref().is_some_and(|c| c.handoff_to_coordinator))
}

pub(super) fn retained(core: &Core, run: &Run, dir: &str) -> bool {
    core.drove
        .store
        .list_tasks(&run.id)
        .iter()
        .any(|t| reserved(t) && t.delivery.as_ref().is_some_and(|d| d.worktree == dir))
}

pub(super) fn start(run: &Run, task: &Task, dir: Option<&str>, attempt: &Attempt) -> Result<Option<Delivery>, String> {
    let Some(dir) = dir else { return Ok(None) };
    if dir == run.cwd {
        return Err("Worker cannot use the owner checkout".into());
    }
    let (base, branch) = if integrate::is_external(&run.cwd) {
        (String::new(), String::new())
    } else if let Some(d) = task.delivery.as_ref().filter(|d| d.worktree == dir && reserved(task)) {
        (d.base.clone(), d.branch.clone())
    } else {
        let owner = worktree::normalize_owner(Path::new(&run.cwd))?;
        (worktree::git_head_of(Path::new(dir))?, owner.branch.ok_or("A checked-out target branch is required")?)
    };
    if !base.is_empty() {
        worktree::validate_owned_worktree(Path::new(&run.cwd), Path::new(dir))?;
    }
    let owner = Path::new(&run.cwd);
    let provider_base = if base.is_empty() && worktree::provider::supported(owner) {
        if let Some(prior) = task.delivery.as_ref().filter(|d| d.worktree == dir && reserved(task)) {
            prior.provider_base.clone()
        } else {
            let baseline = worktree::provider::create(owner, Path::new(dir), None)?;
            if !baseline.files.is_empty() {
                return Err("Provider baseline contains edits".into());
            }
            Some(baseline.id)
        }
    } else {
        None
    };
    Ok(Some(Delivery {
        provider_base,
        base,
        branch,
        worktree: dir.into(),
        worker_id: attempt.worker_id.clone(),
        attempt_id: attempt.id.clone(),
        candidate: None,
        provider_hash: None,
        refresh_required: false,
        integration_interrupted: None,
        landed: None,
        reverted: None,
    }))
}

fn legacy_diff(run: &Run, dir: &str) -> Result<(String, crate::worktree::provider::Status), ApiErr> {
    let mut diff =
        integrate::provider_status(&run.cwd, dir, false).ok_or_else(|| drift("provider", "unavailable diff"))?;
    diff.changed_files.sort();
    if diff.truncated
        || (diff.tree_sha.as_deref().unwrap_or_default().is_empty()
            && (diff.file_hashes.is_empty() || diff.changed_files.iter().any(|p| !diff.file_hashes.contains_key(p))))
    {
        return Err(drift("provider", "incomplete tree identity"));
    }
    let hash = super::crypto::sha256_hex(
        json!([diff.tree_sha, diff.changed_files, diff.file_hashes, diff.patch]).to_string().as_bytes(),
    );
    Ok((hash, diff))
}

fn manifest_patch(run: &Run, id: &str) -> Result<String, ApiErr> {
    let diff = worktree::provider::diff(Path::new(&run.cwd), id, None, None).map_err(invalid)?;
    if diff.truncated {
        return Err(drift("review", "incomplete Provider diff"));
    }
    Ok(diff.patch)
}

/// Patch of the frozen candidate exactly as the `diff` decision reports it:
/// commit-backed candidates diff their pinned tree, provider manifests diff their
/// pinned manifest, and legacy live provider diffs are re-hashed with a drift guard.
pub(super) fn candidate_patch(run: &Run, d: &Delivery) -> Result<String, ApiErr> {
    let token = d.candidate.as_ref().map(|c| c.commit.as_str()).or(d.provider_hash.as_deref());
    if let Some(c) = d.candidate.as_ref() {
        return worktree::diff_patch(Path::new(&run.cwd), c, &[]).map_err(invalid);
    }
    if d.provider_base.is_some() {
        return manifest_patch(run, d.provider_hash.as_deref().ok_or_else(stale)?);
    }
    if d.provider_hash.is_some() {
        let (hash, diff) = legacy_diff(run, &d.worktree)?;
        if Some(hash.as_str()) != token {
            return Err(drift("diff", "provider changed"));
        }
        return Ok(diff.patch);
    }
    Err(invalid("No pinned candidate to inspect"))
}

pub(super) fn export_provider_review(run: &Run, d: &Delivery, expected: &str) -> Result<(), ApiErr> {
    if d.provider_base.is_some() {
        let patch = manifest_patch(run, expected)?;
        super::review_patch::write_patch_file(&super::review_patch::attempt_patch_path(&d.attempt_id), &patch)
            .ok_or_else(|| invalid("Cannot export pinned review material"))?;
        return Ok(());
    }
    let (hash, diff) = legacy_diff(run, &d.worktree)?;
    if hash != expected {
        return Err(drift("review", "provider changed"));
    }
    super::review_patch::write_patch_file(&super::review_patch::attempt_patch_path(&d.attempt_id), &diff.patch)
        .ok_or_else(|| invalid("Cannot save provider candidate diff for review"))?;
    Ok(())
}

/// Drop the hidden ref when a gate fails or cancellation races completion.
/// A successful pending task takes ownership until merge, reject or discard.
#[derive(Default)]
pub(super) struct TemporaryRef(pub Option<(String, worktree::Candidate)>);
impl Drop for TemporaryRef {
    fn drop(&mut self) {
        if let Some((root, c)) = &self.0 {
            let _ = worktree::drop_candidate_ref(Path::new(root), c);
        }
    }
}

pub(super) fn pin(run: &Run, delivery: &mut Delivery) -> Result<Vec<String>, ApiErr> {
    if delivery.refresh_required && !super::review_patch::has_attempt_patch(&delivery.attempt_id) {
        check(run, delivery, "before retry")?;
    }
    delivery.refresh_required = false;
    if let Some(base) = delivery.provider_base.as_deref() {
        let pin = worktree::provider::create(Path::new(&run.cwd), Path::new(&delivery.worktree), Some(base))
            .map_err(invalid)?;
        delivery.branch = pin.target;
        delivery.provider_hash = Some(pin.id);
        return Ok(pin.files.into_iter().map(|f| f.path).collect());
    }
    if delivery.base.is_empty() {
        let (hash, diff) = legacy_diff(run, &delivery.worktree)?;
        delivery.provider_hash = Some(hash);
        return Ok(diff.changed_files);
    }
    let wt = Path::new(&delivery.worktree);
    delivery.candidate = worktree::pin_candidate(wt, &delivery.base, &delivery.branch).map_err(invalid)?;
    let Some(c) = &delivery.candidate else { return Ok(vec![]) };
    let patch = worktree::diff_patch(wt, c, &[]).map_err(invalid)?;
    super::review_patch::write_patch_file(&super::review_patch::attempt_patch_path(&delivery.attempt_id), &patch)
        .ok_or_else(|| invalid("Cannot save candidate diff"))?;
    Ok(c.changed_files.iter().map(|f| f.path.clone()).collect())
}

pub(super) fn check(run: &Run, d: &Delivery, phase: &str) -> Result<(), ApiErr> {
    if let Some(hash) = &d.provider_hash {
        if d.provider_base.is_some() {
            return worktree::provider::action(Path::new(&run.cwd), "check", hash, Some(Path::new(&d.worktree)))
                .map_err(|e| drift(phase, e));
        }
        if &legacy_diff(run, &d.worktree)?.0 != hash {
            return Err(drift(phase, "provider tree changed"));
        }
    } else {
        worktree::check_workspace(Path::new(&d.worktree), &d.base, d.candidate.as_ref())
            .map_err(|e| drift(phase, e))?;
    }
    Ok(())
}

/// An identical done retry must never silently include output from a previous gate.
/// The saved tree must be restored, or the author must explicitly refresh the export.
pub(super) fn check_gate(core: &Core, run: &Run, task: &Task, d: &Delivery, phase: &str) -> Result<(), ApiErr> {
    if let Err(error) = check(run, d, phase) {
        let mut stale = d.clone();
        stale.refresh_required = true;
        let path = super::review_patch::attempt_patch_path(&d.attempt_id);
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| invalid(e.to_string()))?;
        }
        core.drove.store.change_task(
            &task.id,
            |t| {
                t.status == TaskStatus::Running
                    && t.execution_version == task.execution_version
                    && t.delivery.as_ref().is_some_and(|old| old.attempt_id == d.attempt_id)
            },
            |t| t.delivery = Some(stale),
        );
        return Err(error);
    }
    Ok(())
}

pub(super) async fn announce(core: &Arc<Core>, run: &Run, task: &Task, d: &Delivery) {
    let id = d.candidate.as_ref().map(|c| c.commit.as_str()).or(d.provider_hash.as_deref()).unwrap_or("");
    notify_coordinator(core,run,"awaiting_approval","Candidate ready",
        &format!("[drove] {} awaits your decision. Inspect with h2 drove diff {}. Use --candidate {} with merge, merged --commit, reject or rollback.",task.key,task.id,id),
        Some(&task.id),Some(&d.attempt_id),Some(&d.worker_id),None).await;
}

pub(super) fn release(core: &Core, run: &Run, d: &Delivery) {
    if let Some(c) = &d.candidate {
        let _ = worktree::drop_candidate_ref(Path::new(&run.cwd), c);
    }
    if d.worker_id == "exec" && Path::new(&d.worktree).exists() {
        super::retention::retire(core, run, &d.worktree);
    }
}

pub(super) async fn action(core: &Arc<Core>, id: &str, action: &str, body: &Value) -> Result<Value, ApiErr> {
    decide(core, id, action, body, None).await
}

pub(super) async fn approve_reviewed(
    core: &Arc<Core>,
    expected: &Run,
    task: &Task,
    token: &str,
) -> Result<Value, ApiErr> {
    decide(core, &task.id, "merge", &json!({"candidate":token}), Some((expected, task))).await
}

async fn decide(
    core: &Arc<Core>,
    id: &str,
    action: &str,
    body: &Value,
    batch: Option<(&Run, &Task)>,
) -> Result<Value, ApiErr> {
    let store = &core.drove.store;
    let task = store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let run = store.get_run(&task.run_id).ok_or_else(stale)?;
    if let Some((expected, reviewed)) = batch
        && (!super::approval::can_apply(&run, expected) || &task != reviewed)
    {
        return Err(stale());
    }
    let d = task.delivery.clone().ok_or_else(|| invalid("No isolated delivery"))?;
    if action != "diff"
        && let Some(hold) = task.takeover.as_ref()
    {
        return Err(ApiErr::new(
            409,
            "task_held",
            format!(
                "Task `{}` is held by a coordinator takeover (since {}). Verify or release it before deciding the delivery.",
                task.key, hold.taken_at
            ),
        ));
    }
    let candidate = d.candidate.as_ref();
    let token = candidate.map(|c| c.commit.as_str()).or(d.provider_hash.as_deref());
    if action != "diff" {
        let preview = action == "rollback" && body["dryRun"].as_bool() == Some(true);
        let expected = body["candidate"].as_str().filter(|v| !v.trim().is_empty());
        if expected.is_none() && !preview {
            return Err(ApiErr::new(
                400,
                "candidate_required",
                "Pass the exact candidate commit or provider digest from h2 drove diff TASK",
            ));
        }
        if let Some(expected) = expected
            && Some(expected) != token
        {
            return Err(stale());
        }
    }
    if action == "diff" {
        let patch = candidate_patch(&run, &d)?;
        return Ok(json!({"delivery":d,"patch":patch,"taskId":id,"status":task.status}));
    }
    if task.exec_phase == Some(TaskPhase::Integrating) {
        return Err(ApiErr::new(409, "merge_in_progress", "Integration has started. Wait for the result."));
    }
    let pending = task.status == TaskStatus::AwaitingApproval;
    let same = |t: &Task| {
        t.status == task.status
            && t.execution_version == task.execution_version
            && t.delivery == task.delivery
            && t.exec_phase == task.exec_phase
            && t.takeover.is_none()
    };
    if action == "reject" {
        if !pending {
            return Err(stale());
        }
        let reason = body["reason"].as_str().unwrap_or("Rework the pending candidate");
        let t = store
            .change_task(id, same, |t| {
                t.status = TaskStatus::Ready;
                t.exec_phase = Some(TaskPhase::Rework);
                t.result = None;
                t.execution_version = Some(t.execution_version.unwrap_or_default() + 1);
            })
            .ok_or_else(stale)?;
        record_wait(core, &d);
        if let Some(c) = candidate {
            let _ = worktree::drop_candidate_ref(Path::new(&run.cwd), c);
        }
        core.drove.set_task_hint(id, reason.into());
        core.drove.wake_scheduler();
        return Ok(json!({"task":t,"ok":true}));
    }
    if action == "rollback" {
        let dry = body["dryRun"].as_bool() == Some(true);
        let expected_tree = parse_expected_tree(body)?;
        if pending {
            if dry {
                return preview_discard(core, &run, &task, &d, token).await;
            }
            if d.base.is_empty() {
                // Provider pending discards keep their legacy behavior: no local Git
                // fingerprint exists to confirm, so no token is accepted either.
                if expected_tree.is_some() {
                    return Err(unsupported_preview(
                        "Provider deliveries have no safe discard preview; confirm without --expected-tree.",
                    ));
                }
                return super::routes::cancel_task_snapshot(core, task, body, None).await;
            }
            worktree::validate_owned_worktree(Path::new(&run.cwd), Path::new(&d.worktree))
                .map_err(|e| ApiErr::new(422, "no_safe_checkout", e))?;
            let mut discard_guard = None;
            match expected_tree {
                Some(expected) => {
                    // Fingerprint the checkout and the live task/run/downstream state, then
                    // confirm the whole token; the guarded cancellation re-verifies the
                    // graph half inside its own store lock before any mutation.
                    let dir = Path::new(&d.worktree).to_path_buf();
                    let base = d.base.clone();
                    let git_fp = tokio::task::spawn_blocking(move || worktree::inspect_discard(&dir, &base))
                        .await
                        .map_err(|e| invalid(e.to_string()))?
                        .map_err(|e| drift("rollback", e))?
                        .0;
                    let live = core.drove.store.get_task(id).unwrap_or_else(|| task.clone());
                    let live_run = core.drove.store.get_run(&run.id).unwrap_or_else(|| run.clone());
                    let plan = core.drove.store.rollback_plan(&live_run, &live, false, "discard", &git_fp)?;
                    if plan.token != expected {
                        return Err(stale_rollback_token());
                    }
                    discard_guard = Some((git_fp, expected.to_string()));
                }
                None => {
                    // Legacy discard: refuse to silently throw away edits that drifted
                    // since the pin. A confirmation token from a fresh preview is required.
                    check(&run, &d, "rollback").map_err(|e| {
                        ApiErr::new(
                            e.status,
                            "workspace_changed",
                            format!(
                                "{} Run h2 drove rollback --dry-run and confirm the new expectedTree to discard the drift.",
                                e.message
                            ),
                        )
                    })?;
                }
            }
            return super::routes::cancel_task_snapshot(core, task, body, discard_guard).await;
        }
        if d.reverted.is_some() {
            return Ok(json!({"task":task,"ok":true}));
        }
        if task.status != TaskStatus::Succeeded {
            return Err(stale());
        }
        let record = d.landed.clone().ok_or_else(|| invalid("No isolated landed commit. Revert manually."))?;
        let mode = if record.worktree_applied { "applied_delta" } else { "revert" };
        if dry {
            return preview_landed(core, &run, &task, &d, &record, token).await;
        }
        // Provider landings have no preview primitive, so they stay legacy (no token).
        if d.provider_base.is_some() && expected_tree.is_some() {
            return Err(unsupported_preview(
                "Provider landings have no non-mutating revert preview; roll back without --expected-tree after inspecting the receipt.",
            ));
        }
        let permit = core
            .drove
            .try_complete_run(&run.id)
            .ok_or_else(|| ApiErr::new(409, "completion_in_progress", "Wait for completion or rollback to finish"))?;
        let guard = core.drove.run_merge_lock(&run.id).lock_owned().await;
        let store = store.clone();
        let owned_expected = expected_tree.map(str::to_string);
        let provider = d.provider_base.is_some();
        let worktree_applied = record.worktree_applied;
        // Keep both locks and the state transition alive even if the HTTP caller disconnects.
        return tokio::task::spawn_blocking(move || {
            let _locks = (guard, permit);
            // Gather the Git half of the fingerprint AFTER the locks, immediately before
            // the claim: the pre-lock value must never be trusted past the wait. The claim
            // rebuilds the state half and compares inside its own store lock.
            let git_fp = if provider {
                String::new()
            } else {
                let owner = Path::new(&run.cwd);
                let head = worktree::git_head_of(owner).map_err(|e| drift("rollback", e))?;
                let paths = if worktree_applied {
                    worktree::snapshot::undo(owner, &record, true)
                } else {
                    worktree::preview_revert(owner, &record)
                }
                .map_err(|e| drift("rollback", e))?;
                format!("{head}\0{}\0{}", record.landed_commit, paths.join("\0"))
            };
            let affected = store.claim_rollback(&run, &task, mode, &git_fp, owned_expected.as_deref())?;
            let owner = Path::new(&run.cwd);
            let applied = record.worktree_applied;
            let mut provider_reverts = None;
            let result = if d.provider_base.is_some() {
                worktree::provider::rollback(owner, &record.landed_commit).map(|r| {
                    provider_reverts = Some(r.landed);
                    Some(format!("provider:{}", r.receipt))
                })
            } else if applied {
                worktree::snapshot::revert_applied_delta(owner, &record).map(|_| None)
            } else {
                worktree::revert_landed(owner, &record).map(Some)
            };
            let reverted = result.as_ref().ok().map(|commit| commit.clone().unwrap_or_else(|| "worktree".into()));
            let mut response = store.finish_rollback(&task, Some(affected), reverted)?;
            let commit = result.map_err(invalid)?;
            if let Some(reverts) = provider_reverts {
                response["providerReverts"] = json!(reverts);
                response["revertCommit"] = serde_json::Value::Null;
            } else {
                response["revertCommit"] = json!(commit);
            }
            response["worktreeReverted"] = json!(applied);
            Ok(response)
        })
        .await
        .map_err(|e| invalid(e.to_string()))?;
    }
    if !pending || run.trashed_at.is_some() || !matches!(run.status, RunStatus::Active | RunStatus::Paused) {
        return Err(stale());
    }
    let lock = core.drove.run_merge_lock(&run.id);
    let cancel = core.drove.task_cancel_rx(id);
    let _run_guard =
        tokio::select! {g=lock.lock()=>g,_=super::child::cancelled_now(cancel.clone())=>return Err(stale())};
    let guard = if action == "merge" && candidate.is_some() {
        let cwd = run.cwd.clone();
        Some(tokio::select! {
            result=tokio::task::spawn_blocking(move||RepoMergeGuard::acquire(Path::new(&cwd)))=>result.map_err(|e|invalid(e.to_string()))?.map_err(invalid)?,
            _=super::child::cancelled_now(cancel.clone())=>return Err(stale())
        })
    } else {
        None
    };
    let stale_batch = || batch.is_some_and(|(expected, t)| !store.approval_current(expected, t));
    if stale_batch() {
        return Err(stale());
    }
    if action == "merge" {
        check(&run, &d, "merge")?;
    }
    let replay = if action == "merge"
        && let Some(c) = candidate
    {
        let cwd = run.cwd.clone();
        let original = c.clone();
        let next = tokio::task::spawn_blocking(move || worktree::snapshot::replay(Path::new(&cwd), &original))
            .await
            .map_err(|e| invalid(e.to_string()))?
            .map_err(manual_required)?;
        if let Some(ref updated) = next {
            if stale_batch() {
                return Err(stale());
            }
            if batch.is_some() {
                super::approval::check_overlap(&run, c, &updated.base_commit)?;
            }
            super::verify::verify_replay(core, &run, &task, updated, cancel.clone()).await.map_err(manual_required)?;
            check(&run, &d, "after combined verification")?;
        }
        next
    } else {
        None
    };
    // Claim the irreversible write only AFTER getting both locks. Cancellation wins until here.
    store.claim_integration(&task, batch.map(|(r, _)| r))?;
    record_wait(core, &d);
    let operation = action.to_string();
    let manual = body["commit"].as_str().unwrap_or("").to_string();
    let root = run.cwd.clone();
    let mut result = d.clone();
    let integration = tokio::task::spawn_blocking(move || {
        let owner = Path::new(&root);
        if let Some(updated) = &replay
            && !worktree::baseline_is_current(owner, &updated.base_commit)
        {
            return Err(manual_required("workspace changed during combined verification".into()));
        }
        if let Some(c) = replay.as_ref().or(result.candidate.as_ref()) {
            let record = if operation == "merged" {
                worktree::record_manual_merge(owner, &c.base_commit, &c.target_branch, &manual, Some(c))
                    .map_err(invalid)?
            } else {
                match worktree::merge_candidate_guarded(owner, c, &guard.ok_or_else(stale)?).map_err(invalid)? {
                    MergeOutcome::Merged { landed_commit, target_branch } => worktree::LandedRecord {
                        base_commit: c.base_commit.clone(),
                        target_branch,
                        landed_commit,
                        manual: false,
                        auto_revert_safe: true,
                        candidate: Some(c.clone()),
                        worktree_applied: false,
                    },
                    MergeOutcome::AppliedToWorktree { commit, target_branch, .. } => worktree::LandedRecord {
                        base_commit: c.base_commit.clone(),
                        target_branch,
                        landed_commit: commit,
                        manual: false,
                        auto_revert_safe: true,
                        candidate: Some(c.clone()),
                        worktree_applied: true,
                    },
                    MergeOutcome::ManualRequired { reason, files } => {
                        return Err(ApiErr::new(
                            409,
                            "manual_required",
                            format!(
                                "{reason} {files:?}. Integrate manually, then use h2 drove merged <task> --candidate <reviewed-sha> --commit <landed-sha>"
                            ),
                        ));
                    }
                }
            };
            result.integration_interrupted = None;
            result.landed = Some(record);
        } else if result.provider_hash.is_some() && operation == "merge" {
            if let Some(base) = &result.provider_base {
                let id = result.provider_hash.as_deref().ok_or_else(stale)?;
                worktree::provider::action(owner, "merge", id, Some(Path::new(&result.worktree))).map_err(invalid)?;
                result.landed = Some(worktree::LandedRecord {
                    base_commit: base.clone(),
                    landed_commit: id.to_owned(),
                    target_branch: result.branch.clone(),
                    manual: false,
                    auto_revert_safe: true,
                    candidate: None,
                    worktree_applied: false,
                });
            } else {
                integrate::merge_legacy_provider(&root, &result.worktree)?;
            }
        } else {
            return Err(invalid("No Git candidate for manual registration"));
        }
        Ok(result)
    })
    .await
    .unwrap_or_else(|e| Err(invalid(e.to_string())));
    let t = store
        .change_task(
            id,
            |t| t.exec_phase == Some(TaskPhase::Integrating) && t.delivery == task.delivery,
            |t| {
                t.exec_phase = None;
                if let Ok(delivery) = &integration {
                    t.delivery = Some(delivery.clone());
                    t.status = TaskStatus::Succeeded;
                }
            },
        )
        .ok_or_else(stale)?;
    let landed = integration?;
    if landed.provider_hash.is_some() {
        super::pool::retire_ephemeral_worktree_worker(core, &landed.worker_id, false).await;
    }
    release(core, &run, &landed);
    if landed.worker_id != "exec"
        && store.get_worker(&landed.worker_id).is_none_or(|w| w.worktree.as_deref() != Some(landed.worktree.as_str()))
    {
        super::retention::retire(core, &run, &landed.worktree);
    }
    super::retention::flush(core, Some(&run.id)).await;
    core.drove.wake_scheduler();
    Ok(json!({"ok":true,"task":t,"delivery":landed}))
}

fn record_wait(core: &Core, delivery: &Delivery) {
    let now = parse_iso_ms(&now_iso());
    core.drove.store.update_attempt(&delivery.attempt_id, |a| {
        if a.approval_wait_ms.is_none()
            && let (Some(now), Some(end)) = (now, a.ended_at.as_deref().and_then(parse_iso_ms))
        {
            a.approval_wait_ms = now.checked_sub(end);
        }
    });
}

fn manual_required(why: String) -> ApiErr {
    ApiErr::new(
        409,
        "manual_required",
        format!(
            "{why}. Resolve manually and register the commit with h2 drove merged TASK --candidate REVIEWED --commit LANDED."
        ),
    )
}

fn unsupported_preview(why: &str) -> ApiErr {
    ApiErr::new(422, "unsupported_preview", why.to_string())
}

fn stale_rollback_token() -> ApiErr {
    ApiErr::new(
        409,
        "rollback_stale",
        "The rollback fingerprint changed since the dry-run preview (checkout, task, run or downstream state). Re-run h2 drove rollback --dry-run and confirm the new expectedTree.",
    )
}

/// `expectedTree` must be a well-formed confirmation token when supplied at all.
fn parse_expected_tree(body: &Value) -> Result<Option<&str>, ApiErr> {
    let Some(raw) = body.get("expectedTree").filter(|v| !v.is_null()) else { return Ok(None) };
    let Some(token) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(ApiErr::new(
            400,
            "bad_request",
            "expectedTree must be a non-empty token from h2 drove rollback --dry-run",
        ));
    };
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiErr::new(400, "bad_request", "expectedTree is malformed; re-run h2 drove rollback --dry-run"));
    }
    Ok(Some(token))
}

/// Non-mutating preview of a pending-candidate discard: fingerprints the retained
/// checkout and the task/run/downstream state into one `expectedTree` confirmation
/// token, lists what would be thrown away and which dependents would be skipped.
async fn preview_discard(
    core: &Arc<Core>,
    run: &Run,
    task: &Task,
    d: &Delivery,
    token: Option<&str>,
) -> Result<Value, ApiErr> {
    if d.base.is_empty() {
        return Err(unsupported_preview(
            "Provider deliveries have no safe non-mutating discard preview. Inspect the manifest diff instead.",
        ));
    }
    worktree::validate_owned_worktree(Path::new(run.cwd.as_str()), Path::new(&d.worktree))
        .map_err(|e| ApiErr::new(422, "no_safe_checkout", e))?;
    let dir = PathBuf::from(&d.worktree);
    let base = d.base.clone();
    let (git_fp, paths) = tokio::task::spawn_blocking(move || worktree::inspect_discard(&dir, &base))
        .await
        .map_err(|e| invalid(e.to_string()))?
        .map_err(|e| drift("rollback preview", e))?;
    let plan = core.drove.store.rollback_plan(run, task, false, "discard", &git_fp)?;
    Ok(json!({
        "ok": true, "dryRun": true, "mode": "discard",
        "taskId": task.id, "candidate": token, "expectedTree": plan.token,
        "affectedPaths": paths, "blockers": plan.blockers, "wouldInvalidate": plan.would_invalidate,
        "worktree": d.worktree,
        "summary": format!("would cancel `{}` and discard the listed files in the retained checkout", task.key),
    }))
}

/// Non-mutating preview of a landed Git revert or worktree snapshot undo. Git-side
/// unsafety (dirty tree, moved HEAD, unsafe record) surfaces as in-band blockers.
async fn preview_landed(
    core: &Arc<Core>,
    run: &Run,
    task: &Task,
    d: &Delivery,
    record: &crate::worktree::LandedRecord,
    token: Option<&str>,
) -> Result<Value, ApiErr> {
    if d.provider_base.is_some() {
        return Err(unsupported_preview(
            "Provider landings have no non-mutating revert preview. Roll back the provider explicitly after inspecting its receipt.",
        ));
    }
    let mode = if record.worktree_applied { "applied_delta" } else { "revert" };
    let owner = PathBuf::from(&run.cwd);
    let rec = record.clone();
    let git = tokio::task::spawn_blocking(move || -> Result<(String, Vec<String>), String> {
        let head = worktree::git_head_of(&owner)?;
        let paths = if rec.worktree_applied {
            worktree::snapshot::undo(&owner, &rec, true)?
        } else {
            worktree::preview_revert(&owner, &rec)?
        };
        Ok((format!("{head}\0{}\0{}", rec.landed_commit, paths.join("\0")), paths))
    })
    .await
    .map_err(|e| invalid(e.to_string()))?;
    let (git_fp, paths) = match git {
        Ok(pair) => pair,
        Err(reason) => {
            let mut blockers = core.drove.store.rollback_plan(run, task, true, mode, "")?.blockers;
            blockers.push(reason);
            return Ok(json!({
                "ok": true, "dryRun": true, "mode": mode,
                "taskId": task.id, "candidate": token, "expectedTree": Value::Null,
                "affectedPaths": [], "blockers": blockers, "wouldInvalidate": [],
                "landedCommit": record.landed_commit,
                "summary": format!("cannot yet revert landing {} of `{}`", record.landed_commit, task.key),
            }));
        }
    };
    let plan = core.drove.store.rollback_plan(run, task, true, mode, &git_fp)?;
    Ok(json!({
        "ok": true, "dryRun": true, "mode": mode,
        "taskId": task.id, "candidate": token, "expectedTree": plan.token,
        "affectedPaths": paths, "blockers": plan.blockers, "wouldInvalidate": plan.would_invalidate,
        "landedCommit": record.landed_commit,
        "summary": format!(
            "would revert landing {} of `{}` and invalidate {} downstream task(s)",
            record.landed_commit,
            task.key,
            plan.would_invalidate.len()
        ),
    }))
}
