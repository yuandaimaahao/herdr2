//! Manual and opt-in automatic completion share one verification and publication path.
use super::{http::ApiErr, notify::notify_coordinator, pool::stop_worker, store::PostMessageInput, types::*};
use crate::runtime::Core;
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) fn validate_policy(
    goal: Option<&GoalPolicy>,
    verify: Option<&VerifySpec>,
    has_verify_policy: bool,
) -> Result<(), ApiErr> {
    if let Some(goal) = goal {
        if goal.reviewer_access == Some(super::reviewer_access::ReviewerAccess::Restricted) {
            super::reviewer_access::require_mounts(super::sandbox::sandbox_backend())?;
        }
        super::store::drive::validate_rules(&goal.recovery)?;
        if goal.individual_paths.len() > 128
            || goal.individual_paths.iter().any(|p| {
                p.len() > 1024
                    || p.trim() != p
                    || p.contains(['\\', '*', '?', '[', ']'])
                    || p.split('/').any(|s| matches!(s, "" | "." | ".."))
            })
        {
            return Err(ApiErr::new(
                400,
                "invalid_policy",
                "individualPaths requires literal repository-relative paths, without globs or trailing slash",
            ));
        }
    }
    if !matches!(goal.and_then(|g| g.batch_approval.as_deref()), None | Some("off" | "low" | "medium")) {
        return Err(ApiErr::new(400, "invalid_policy", "goal.batchApproval must be off, low or medium"));
    }
    if goal.and_then(|g| g.auto_complete) == Some(true)
        && !has_verify_policy
        && !verify.is_some_and(|v| {
            let cmd = match v {
                VerifySpec::Cmd(c) => c,
                VerifySpec::Obj(o) => &o.cmd,
            };
            !cmd.trim().is_empty()
        })
    {
        return Err(ApiErr::new(400, "verify_required", "goal.autoComplete requires a non-empty Run verify command"));
    }
    Ok(())
}

pub(super) fn automatic(run: &Run) -> bool {
    run.goal.as_ref().and_then(|g| g.auto_complete) == Some(true)
}

pub(super) fn verifying(run: &Run) -> bool {
    run.finalization.as_ref().is_some_and(|f| f.state == "verifying")
}

pub(super) fn verify_failed(run: &Run) -> bool {
    run.finalization.as_ref().is_some_and(|f| f.state == "verify_failed")
}

/// No completed work, discarded work, rollback in progress, or outstanding
/// review is a reason to ask the coordinator instead of assuming success.
pub(super) fn eligible(tasks: &[Task]) -> bool {
    tasks.iter().any(|t| t.template != Some(true) && t.status == TaskStatus::Succeeded)
        && tasks.iter().all(|t| {
            matches!(t.status, TaskStatus::Succeeded | TaskStatus::Skipped)
                && t.exec_phase != Some(TaskPhase::Integrating)
        })
        && super::review_patch::validate_run_review_completion_guard(tasks).is_ok()
}

pub(super) fn generation(run: &Run) -> u64 {
    run.finalization
        .as_ref()
        .map_or(1, |f| if f.state == "verifying" { f.generation } else { f.generation.saturating_add(1) })
}

// Never automatically re-execute an interrupted command. It may have made
// external writes even though the temporary checkout is disposable.
fn interrupt(core: &Core, run: &Run, reason: &str) {
    core.drove.store.change_run(
        &run.id,
        |r| r.finalization == run.finalization && verifying(r),
        |r| {
            if let Some(f) = &mut r.finalization {
                f.state = "verify_failed".into();
                f.last_failure = Some(reason.chars().take(1800).collect());
            }
        },
    );
}

pub(super) fn recover_interrupted(core: &Core) {
    let store = &core.drove.store;
    for run in store.list_runs().iter().filter(|r| verifying(r)) {
        interrupt(core, run, "Core restarted during verification. Inspect the workspace and run complete explicitly.");
    }
    for task in store.interrupted_integrations() {
        match task.status {
            TaskStatus::Succeeded => {
                if let Err(e) = store.finish_rollback(&task, None, None) {
                    eprintln!("drove: cannot recover interrupted rollback {}: {}", task.id, e.message);
                }
            }
            TaskStatus::AwaitingApproval => {
                // The previous process might have modified the checkout before
                // it could record a landing. Never assume the write is safe to repeat.
                store.change_task(
                    &task.id,
                    |t| t == &task,
                    |t| {
                        t.exec_phase = None;
                        if let Some(d) = &mut t.delivery {
                            d.integration_interrupted = Some(true);
                        }
                    },
                );
            }
            _ => {}
        }
    }
}

pub(super) fn on_settled(core: &Arc<Core>, run: &Run, tasks: Vec<Task>) {
    if verifying(run) || verify_failed(run) || !eligible(&tasks) || core.drove.store.has_pending_action(&run.id) {
        return;
    }
    if !automatic(run) {
        ready_notice(core, run, &tasks);
        return;
    }
    if validate_policy(run.goal.as_ref(), run.verify.as_ref(), run.verify_policy.is_some()).is_err() {
        return;
    }
    let Some(permit) = core.drove.try_complete_run(&run.id) else { return };
    // Persist a single claim before spawning. The same graph, policy, owner
    // and inbox checks run again when publishing either a proof or a repair.
    let claim = core.drove.store.finish_verification(run, Some(&tasks), None, |r| {
        r.verified_at = None;
        r.finalization = Some(RunFinalization {
            state: "verifying".into(),
            generation: generation(r),
            tree_sha: None,
            verified_tree_sha: None,
            command_id: None,
            log_artifact_id: None,
            repairs_used: r.finalization.as_ref().map_or(0, |f| f.repairs_used),
            last_failure: None,
        });
    });
    let run = match claim {
        Ok(run) => run,
        Err(e) => {
            if e.status >= 500 {
                eprintln!("drove: failed to persist verification claim for {}: {}", run.id, e.message);
            }
            return;
        }
    };
    let core = core.clone();
    tokio::spawn(async move {
        let result = finish(&core, &run, &tasks, false, &Value::Null).await;
        let (kind, title) = match result {
            Ok(r) if r["repairing"] == true => return,
            Ok(_) => ("run_verified", "Run verification passed"),
            Err(e) => {
                interrupt(&core, &run, &e.message);
                ("run_verify_failed", "Run verification needs attention")
            }
        };
        drop(permit);
        let Some(current) = core.drove.store.get_run(&run.id) else { return };
        if current.coordinator.generation != run.coordinator.generation
            || current.trashed_at.is_some()
            || current.pause_reason.is_some()
            || (current.status != RunStatus::Done && !verify_failed(&current))
        {
            return;
        }
        notify_coordinator(
            &core,
            &current,
            kind,
            title,
            &format!("[drove] {title}. Inspect with h2 drove wait {} --now", run.id),
            None,
            None,
            None,
            None,
        )
        .await;
    });
}

/// A settled generation can be reached by an Agent, Exec, approval, or skip.
/// Coalesce scheduler ticks and defer busy terminal delivery without forcing input.
fn ready_notice(core: &Arc<Core>, run: &Run, tasks: &[Task]) {
    if run.coordinator.host_session == "coordinator"
        || super::pool::local_session_part(core, &run.coordinator.host_session).is_none()
    {
        return;
    }
    let key = super::crypto::sha256_hex(
        json!([
            run.coordinator.generation,
            tasks.iter().map(|t| (&t.id, t.execution_version, t.status)).collect::<Vec<_>>()
        ])
        .to_string()
        .as_bytes(),
    );
    {
        let mut tracking = core.drove.lock_tracking();
        let rt = tracking.runs.entry(run.id.clone()).or_default();
        if rt.ready_notice.as_ref() == Some(&key) {
            return;
        }
        rt.ready_notice = Some(key);
    }
    let core = core.clone();
    let run = run.clone();
    tokio::spawn(async move {
        let Some(cur) = core.drove.store.get_run(&run.id) else { return };
        if cur.status != RunStatus::Active
            || cur.coordinator.generation != run.coordinator.generation
            || core.drove.store.has_pending_action(&run.id)
            || automatic(&cur)
            || !eligible(&core.drove.store.list_tasks(&run.id))
        {
            return;
        }
        notify_coordinator(
            &core,
            &cur,
            "run_ready",
            "All tasks finished",
            &format!("[drove] Tasks settled. Inspect h2 drove wait {} --now before completion.", run.id),
            None,
            None,
            None,
            None,
        )
        .await;
    });
}

pub(super) async fn complete_run_http(core: &Arc<Core>, run_id: &str, body: &Value) -> Result<Value, ApiErr> {
    let _permit = core
        .drove
        .try_complete_run(run_id)
        .ok_or_else(|| ApiErr::new(409, "completion_in_progress", "Another completion is in progress"))?;
    let run = core.drove.store.get_run(run_id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    if run.status != RunStatus::Active {
        return Err(ApiErr::new(409, "invalid_state", "Only an active run can complete"));
    }
    let force = body["force"].as_bool() == Some(true);
    if force && run.verify_policy.is_some() {
        return Err(ApiErr::new(
            409,
            "verify_policy_requires_run_verify",
            "verifyPolicy requires the final Run verification; resolve tasks and complete without --force",
        ));
    }
    let tasks = core.drove.store.list_tasks(run_id);
    let active_left = tasks.iter().any(|t| {
        matches!(t.status, TaskStatus::Pending | TaskStatus::Ready | TaskStatus::Running | TaskStatus::Blocked)
    });
    if active_left && !force {
        return Err(ApiErr::new(
            409,
            "tasks_incomplete",
            "run still has non-terminal tasks (pass force=true to complete anyway)",
        ));
    }
    if !force
        && tasks
            .iter()
            .any(|t| t.status == TaskStatus::Cancelled && t.delivery.as_ref().is_some_and(|d| d.reverted.is_some()))
    {
        return Err(ApiErr::new(
            409,
            "delivery_reverted",
            "Retry the rolled back task or explicitly complete with --force",
        ));
    }
    let failed_left = tasks.iter().any(|t| t.status == TaskStatus::Failed);
    if failed_left && !force {
        return Err(ApiErr::new(
            409,
            "tasks_failed",
            "run has failed tasks (retry/cancel them or pass force=true / --force to complete anyway)",
        ));
    }
    if !force {
        super::review_patch::validate_run_review_completion_guard(&tasks)?;
        if automatic(&run) && core.drove.store.has_pending_action(run_id) {
            return Err(ApiErr::new(409, "pending_action", "Resolve pending coordinator messages before completion"));
        }
    }

    if tasks.iter().any(|t| t.status == TaskStatus::AwaitingApproval || t.exec_phase == Some(TaskPhase::Integrating)) {
        return Err(ApiErr::new(409, "awaiting_approval", "Resolve pending candidates before completion"));
    }
    if force {
        let (cancelled, workers) = core
            .drove
            .store
            .cancel_open_tasks(&run.id, false)
            .map_err(|_| ApiErr::new(409, "merge_in_progress", "Wait for the merge result"))?;
        for t in cancelled {
            core.drove.fire_task_cancel(&t.id);
        }
        for worker in workers {
            stop_worker(core, &worker).await;
        }
    }
    finish(core, &run, &tasks, force, body).await
}

async fn finish(core: &Arc<Core>, run: &Run, tasks: &[Task], force: bool, body: &Value) -> Result<Value, ApiErr> {
    let proof = if !force {
        let (proof, repair_task) =
            super::verify::run_level_verify_gate(core, run, tasks, core.drove.run_cancel_rx(&run.id)).await?;
        if let Some(rt) = repair_task {
            return Ok(
                json!({ "ok": false, "repairing": true, "repairTask": rt, "run": core.drove.store.get_run(&run.id) }),
            );
        }
        proof
    } else {
        None
    };

    // A run cancelled while its verification ran never finalizes.
    if *core.drove.run_cancel_rx(&run.id).borrow() {
        return Err(ApiErr::new(409, "run_cancelled", "run was cancelled during completion"));
    }

    // Shares the store lock with `Integrating` flips and run cancellation: a run cancelled
    // while its verify ran never finalizes (and vice versa, cancellation never splits a run
    // that just completed).
    let updated = core.drove.store.finish_verification(run, (!force).then_some(tasks), None, |r| {
        r.status = RunStatus::Done;
        r.verified_at = proof.as_ref().map(|_| now_iso());
        r.finalization = Some(RunFinalization {
            state: "done".into(),
            generation: generation(r),
            tree_sha: proof.as_ref().map(|p| p.tree.clone()),
            verified_tree_sha: proof.as_ref().map(|p| p.tree.clone()),
            command_id: proof.as_ref().map(|p| p.command_id.clone()),
            repairs_used: r.finalization.as_ref().map(|f| f.repairs_used).unwrap_or(0),
            last_failure: None,
            log_artifact_id: proof.map(|p| p.log_id),
        });
    })?;
    // Healthy idle workers and their tokens remain available for a later add/retry.
    let _ = core.drove.store.post_message(PostMessageInput {
        run_id: run.id.clone(),
        kind: MessageType::RunDone,
        from: "drove".into(),
        to: "coordinator".into(),
        thread_id: None,
        task_id: None,
        attempt_id: None,
        subject: format!("Run `{}` completed", run.id),
        body: body["summary"].as_str().map(String::from),
        options: None,
        recommend: None,
        why: None,
        raised_by: Some("drove".into()),
        raised_by_worker: None,
        tag: None,
        ai_draft: None,
        needs_action: false,
    });
    super::ai::spawn_run_narrator(core.clone(), run.id.clone());
    core.drove.wake_scheduler();
    Ok(json!({ "ok": true, "run": updated }))
}

/// An explicit transfer cannot override a live owner or reopen a manual pause.
pub(super) async fn takeover(core: &Arc<Core>, id: &str, session: &str) -> Result<Value, ApiErr> {
    let store = &core.drove.store;
    let run = store.get_run(id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    let closed = || ApiErr::new(409, "fenced", "Takeover requires a closed owner and a live local replacement");
    if run.status != RunStatus::Paused
        || run.pause_reason.as_deref() != Some("coordinator_closed")
        || run.trashed_at.is_some()
        || !super::pool::is_coordinator_closed(core, &run)
        || super::http::is_local_session_bound(core, session) != Some(true)
        || session.contains('/')
    {
        return Err(closed());
    }
    let (agent, model, pid, _, _) = super::http::resolve_session_meta_and_entries(core, session, true, false).await;
    let mut next = run.clone();
    next.coordinator.generation = run.coordinator.generation.checked_add(1).ok_or_else(closed)?;
    next.coordinator.host_session = session.into();
    next.coordinator.agent = agent;
    next.coordinator.model = model;
    next.coordinator.host_pid = pid;
    next.coordinator.session_bound = Some(true);
    next.coordinator.notification = None;
    next.status = RunStatus::Active;
    next.pause_reason = None;
    next.updated_at = now_iso();
    if super::pool::is_coordinator_closed(core, &next) || !super::pool::is_coordinator_closed(core, &run) {
        return Err(closed());
    }
    store.transfer_owner(&run, &next)?;
    core.drove.wake_scheduler();
    Ok(json!(next))
}
