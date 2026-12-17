//! Coordinator task takeover: hold one retained Git delivery for direct edits, then
//! verify those edits as a new attributable attempt without spawning a coding worker.
//!
//! The hold is persisted on the task, so the scheduler, retry, edits, delivery decisions,
//! batch approval, cancellation and auto-recovery all leave the task alone across daemon
//! restarts. Verification reuses the isolated verify, review and drift gates against a
//! freshly pinned candidate; success freezes that candidate for explicit approval and
//! never merges by itself.
use super::routes::has_live_running_attempt;
use super::store::NewDaemonEvent;
use super::{http::ApiErr, types::*};
use crate::runtime::Core;
use crate::worktree;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

fn invalid(reason: impl Into<String>) -> ApiErr {
    ApiErr::new(409, "invalid_state", reason)
}

/// Only the live run coordinator session may hold, verify, release or inspect a task.
pub(super) fn fenced_run(core: &Core, task: &Task, session: Option<&str>) -> Result<Run, ApiErr> {
    let run = core.drove.store.get_run(&task.run_id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    let session = session.map(str::trim).filter(|s| !s.is_empty());
    if run.coordinator.host_session == "coordinator" || session != Some(run.coordinator.host_session.as_str()) {
        return Err(ApiErr::new(
            403,
            "fenced",
            "Only the live run coordinator session can take over, verify or release a task",
        ));
    }
    Ok(run)
}

/// A claim or verify start re-checks the fencing after its store transition so a run
/// generation change (resume takeover) can never race a stale coordinator write through.
fn still_fenced(core: &Core, run: &Run, task_id: &str) -> Result<(), ApiErr> {
    let task = core.drove.store.get_task(task_id).ok_or_else(|| invalid("Task disappeared"))?;
    fenced_run(core, &task, Some(run.coordinator.host_session.as_str()))
        .map_err(|_| ApiErr::new(409, "fenced", "Run coordinator changed. Refresh and retry."))
        .and_then(|current| {
            (current.coordinator.generation == run.coordinator.generation)
                .then_some(())
                .ok_or_else(|| ApiErr::new(409, "fenced", "Run coordinator changed. Refresh and retry."))
        })
}

fn held_token(task: &Task) -> Result<&TaskTakeover, ApiErr> {
    task.takeover.as_deref().ok_or_else(|| invalid("Task is not held by a coordinator takeover"))
}

fn matching_token(hold: &TaskTakeover, body: &Value) -> Result<(), ApiErr> {
    if body["token"].as_str() != Some(hold.token.as_str()) {
        return Err(ApiErr::new(
            409,
            "stale_attempt",
            "Fencing token mismatch. Re-read the task; another coordinator generation may hold it.",
        ));
    }
    Ok(())
}

/// Eligibility: a retained (reserved) delivery in a post-handoff, rework or pending-candidate
/// state. Bare failures without a handoff are excluded because their checkout was already
/// reset or may be recycled by another task. `awaiting_user_decision` stays excluded: the
/// user decides first. Interrupted landings need manual resolution, not a takeover.
fn eligible_state(task: &Task) -> Result<(), ApiErr> {
    if let Some(d) = task.delivery.as_ref()
        && d.integration_interrupted == Some(true)
    {
        return Err(invalid(
            "The previous integration was interrupted. Resolve the owner workspace manually before taking over.",
        ));
    }
    if super::review::is_standalone_reviewer_task(task) {
        return Err(invalid("Standalone reviewer tasks cannot be taken over"));
    }
    if let Some(rc) = task.review_circuit.as_ref()
        && rc.stage == ReviewCircuitStage::AwaitingUserDecision
    {
        return Err(ApiErr::new(
            409,
            "review_circuit_open",
            format!(
                "Task `{}` awaits an explicit user decision. Report status and recommendation first; only the user can unblock it.",
                task.key
            ),
        ));
    }
    if super::delivery::reserved(task)
        && matches!(task.status, TaskStatus::Failed | TaskStatus::AwaitingApproval | TaskStatus::Ready)
    {
        return Ok(());
    }
    Err(invalid(format!(
        "Task `{}` ({:?}{}) has no retained takeover-eligible delivery. Takeover needs a post-handoff or failed retained task, a rejected-candidate rework, or a pending candidate.",
        task.key,
        task.status,
        task.exec_phase.map(|p| format!("/{p:?}")).unwrap_or_default()
    )))
}

/// Fail closed unless a validated local Git checkout is retained for this task. Stale
/// request protection for pending candidates comes from the exact `--candidate` compare,
/// never from a live-tree drift check: an edited (released or in-progress) checkout must
/// stay retake-able.
fn validated_delivery(run: &Run, task: &Task) -> Result<Delivery, ApiErr> {
    let unsupported = |why: &str| ApiErr::new(422, "unsupported_provider", why.to_string());
    let d = task
        .delivery
        .clone()
        .ok_or_else(|| invalid(format!("Task `{}` has no retained isolated delivery to take over", task.key)))?;
    if super::integrate::is_external(&run.cwd) {
        return Err(unsupported("Takeover requires a local Git run workspace"));
    }
    if d.provider_base.is_some() || d.base.is_empty() {
        return Err(unsupported("Takeover supports retained local Git deliveries only"));
    }
    let dir = Path::new(&d.worktree);
    if !dir.is_dir() {
        return Err(ApiErr::new(422, "no_safe_checkout", format!("Retained checkout {} is gone", d.worktree)));
    }
    worktree::validate_owned_worktree(Path::new(&run.cwd), dir).map_err(|e| ApiErr::new(422, "no_safe_checkout", e))?;
    if worktree::git_head_of(dir).unwrap_or_default() != d.base {
        return Err(ApiErr::new(
            422,
            "workspace_changed",
            format!("Retained checkout {} no longer sits on its base commit", d.worktree),
        ));
    }
    Ok(d)
}

fn prior_evidence(core: &Core, task: &Task) -> Value {
    let attempts = core.drove.store.list_attempts(None, Some(&task.id), None);
    let prior = attempts
        .iter()
        .rev()
        .find(|a| a.kind.as_deref() != Some("review"))
        .map(|a| {
            json!({
                "attemptId": a.id,
                "agent": a.agent,
                "model": a.model,
                "outcome": a.outcome,
                "failure": a.failure,
                "endedAt": a.ended_at,
            })
        })
        .unwrap_or(Value::Null);
    json!({
        "priorAttempt": prior,
        "reviewCircuit": task.review_circuit,
        "failures": task.failures,
        "verifyCmd": task.spec.verify.as_ref().map(|v| match v {
            VerifySpec::Cmd(c) => c.clone(),
            VerifySpec::Obj(o) => o.cmd.clone(),
        }),
    })
}

fn takeover_next_actions(task: &Task, hold: &TaskTakeover) -> Vec<Value> {
    vec![
        json!({"kind":"edit_checkout","taskId":task.id,"worktree":hold.delivery_before.as_ref().map_or("", |d| d.worktree.as_str())}),
        json!({"kind":"verify","taskId":task.id,"token":hold.token}),
        json!({"kind":"release","taskId":task.id,"token":hold.token}),
    ]
}

#[allow(clippy::too_many_arguments)]
fn hold_event(
    core: &Core,
    run: &Run,
    task: &Task,
    kind: &str,
    status: &str,
    title: String,
    detail: String,
    attempt: Option<&str>,
) {
    core.drove.store.append_daemon_event(NewDaemonEvent {
        run_id: Some(run.id.clone()),
        task_id: Some(task.id.clone()),
        attempt_id: attempt.map(String::from),
        worker_id: None,
        message_id: None,
        category: "takeover".into(),
        kind: kind.into(),
        status: status.into(),
        title,
        detail: Some(detail),
        duration_ms: None,
        tokens: None,
        cost: None,
    });
}

pub(super) async fn takeover_task_http(
    core: &Arc<Core>,
    id: &str,
    session: Option<&str>,
    body: &Value,
) -> Result<Value, ApiErr> {
    let task = core.drove.store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let run = fenced_run(core, &task, session)?;
    let session = session.unwrap_or_default().trim();
    if body["release"].as_bool() == Some(true) {
        return release_hold(core, &run, &task, body);
    }
    claim_hold(core, &run, &task, session, body)
}

fn claim_hold(core: &Arc<Core>, run: &Run, task: &Task, session: &str, body: &Value) -> Result<Value, ApiErr> {
    if run.trashed_at.is_some() || !matches!(run.status, RunStatus::Active | RunStatus::Paused) {
        return Err(invalid("Takeover needs an active or paused, untrashed run"));
    }
    if let Some(current) = task.takeover.as_ref() {
        return Err(ApiErr::new(
            409,
            "task_held",
            format!("Task `{}` is already held by `{}` since {}", task.key, current.by, current.taken_at),
        ));
    }
    if task.exec_phase == Some(TaskPhase::Integrating) {
        return Err(ApiErr::new(409, "merge_in_progress", "Integration has started. Wait for the result."));
    }
    if task.status == TaskStatus::Running || has_live_running_attempt(core, task) {
        return Err(ApiErr::new(409, "busy", "A worker is still active on this task. Resolve or reset it first."));
    }
    eligible_state(task)?;
    let delivery = validated_delivery(run, task)?;
    // A pending-candidate claim must repeat the exact pinned candidate token.
    if task.status == TaskStatus::AwaitingApproval {
        let pinned = delivery
            .candidate
            .as_ref()
            .map(|c| c.commit.as_str())
            .or(delivery.provider_hash.as_deref())
            .ok_or_else(|| invalid("The pending candidate is not pinned. Resolve it first."))?;
        if body["candidate"].as_str() != Some(pinned) {
            return Err(ApiErr::new(
                409,
                "stale_attempt",
                "Candidate mismatch. Pass the exact pinned candidate from h2 drove diff TASK.",
            ));
        }
    }
    let dir = delivery.worktree.clone();
    if core.drove.store.list_workers(Some(&run.id)).iter().any(|w| {
        matches!(w.state, WorkerState::Busy | WorkerState::Starting) && w.worktree.as_deref() == Some(dir.as_str())
    }) {
        return Err(ApiErr::new(409, "busy", "Another worker is writing this checkout. Wait for it to finish."));
    }
    if core.drove.store.list_tasks(&run.id).iter().any(|t| {
        t.id != task.id && super::delivery::reserved(t) && t.delivery.as_ref().is_some_and(|d| d.worktree == dir)
    }) {
        return Err(ApiErr::new(409, "worktree_shared", "Another retained task reserves this checkout."));
    }
    let token = super::crypto::rand_id("tko");
    let (round_base_tree, round_base_commit) =
        if !delivery.base.is_empty() && delivery.provider_base.is_none() && !super::integrate::is_external(&run.cwd) {
            let snap = worktree::pin_round_start(Path::new(&delivery.worktree), &delivery.base).map_err(|e| {
                ApiErr::new(422, "round_baseline_unavailable", format!("Cannot preserve takeover round baseline: {e}"))
            })?;
            (Some(snap.tree), Some(snap.commit))
        } else {
            (None, None)
        };
    let hold = TaskTakeover {
        token,
        by: session.to_string(),
        taken_at: now_iso(),
        status_before: task.status,
        exec_phase_before: task.exec_phase,
        delivery_before: Some(Box::new(delivery.clone())),
        expected_candidate: delivery.candidate.as_ref().map(|c| c.commit.clone()),
        attempt_id: None,
        round_base_tree,
        round_base_commit,
    };
    let expected = hold.clone();
    let updated = core
        .drove
        .store
        .change_task(
            &task.id,
            |t| {
                t.takeover.is_none()
                    && t.status == task.status
                    && t.exec_phase == task.exec_phase
                    && t.delivery == task.delivery
            },
            |t| t.takeover = Some(Box::new(expected)),
        )
        .ok_or_else(|| {
            ApiErr::new(409, "task_changed", "Task changed before the takeover claim. Refresh and retry.")
        })?;
    if still_fenced(core, run, &task.id).is_err() {
        let _ = core.drove.store.change_task(
            &task.id,
            |t| t.takeover.as_ref().is_some_and(|k| k.token == hold.token),
            |t| t.takeover = None,
        );
        return Err(ApiErr::new(409, "fenced", "Run coordinator changed. Refresh and retry."));
    }
    hold_event(
        core,
        run,
        task,
        "task_takeover",
        "ok",
        format!("Coordinator takeover on `{}`", task.key),
        format!("Held checkout {} (base {})", delivery.worktree, delivery.base),
        None,
    );
    core.drove.wake_scheduler();
    let evidence = prior_evidence(core, task);
    let mut hold_json = json!({
        "token": hold.token,
        "by": hold.by,
        "takenAt": hold.taken_at,
        "worktree": delivery.worktree,
        "base": delivery.base,
        "branch": delivery.branch,
        "expectedCandidate": hold.expected_candidate,
        "roundBaseTree": hold.round_base_tree,
        "roundBaseCommit": hold.round_base_commit,
        "evidence": evidence,
    });
    hold_json["verifyCmd"] = evidence["verifyCmd"].clone();
    Ok(json!({
        "ok": true,
        "task": updated,
        "takeover": hold_json,
        "nextActions": takeover_next_actions(task, &hold),
    }))
}

fn release_hold(core: &Arc<Core>, run: &Run, task: &Task, body: &Value) -> Result<Value, ApiErr> {
    let hold = held_token(task)?.clone();
    matching_token(&hold, body)?;
    if hold.attempt_id.is_some() {
        return Err(ApiErr::new(409, "in_progress", "Coordinator verification is still running"));
    }
    // Drop only a coordinator re-pin that never got approved; the checkout and its edits,
    // plus any pinned pending candidate, always survive a release.
    let stale_candidate = task
        .delivery
        .as_ref()
        .and_then(|d| d.candidate.clone())
        .filter(|cur| hold.delivery_before.as_ref().and_then(|b| b.candidate.as_ref()) != Some(cur));
    let updated = core
        .drove
        .store
        .change_task(
            &task.id,
            // The in-flight check lives in the predicate so a verify claim that lands
            // between the snapshot and this write can never be released underneath.
            |t| {
                t.takeover.as_ref().map(|k| k.token.as_str()) == Some(hold.token.as_str())
                    && t.takeover.as_ref().and_then(|k| k.attempt_id.clone()).is_none()
            },
            |t| {
                t.status = hold.status_before;
                t.exec_phase = hold.exec_phase_before;
                t.delivery = hold.delivery_before.as_deref().cloned();
                t.takeover = None;
            },
        )
        .ok_or_else(|| ApiErr::new(409, "in_progress", "Coordinator verification is still running"))?;
    if let Some(c) = stale_candidate {
        let _ = worktree::drop_candidate_ref(Path::new(&run.cwd), &c);
    }
    hold_event(
        core,
        run,
        task,
        "task_takeover_release",
        "ok",
        format!("Coordinator takeover released on `{}`", task.key),
        "Restored the pre-takeover task state; retained edits stay in the checkout".into(),
        None,
    );
    core.drove.wake_scheduler();
    Ok(json!({ "ok": true, "task": updated }))
}

pub(super) async fn verify_task_http(
    core: &Arc<Core>,
    id: &str,
    session: Option<&str>,
    body: &Value,
) -> Result<Value, ApiErr> {
    let task = core.drove.store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let run = fenced_run(core, &task, session)?;
    let hold = held_token(&task)?.clone();
    matching_token(&hold, body)?;
    if hold.attempt_id.is_some() {
        return Err(ApiErr::new(409, "in_progress", "Coordinator verification is already running"));
    }
    if task.exec_phase == Some(TaskPhase::Integrating) {
        return Err(ApiErr::new(409, "merge_in_progress", "Integration has started. Wait for the result."));
    }
    if run.trashed_at.is_some() || !matches!(run.status, RunStatus::Active | RunStatus::Paused) {
        return Err(invalid("Verification needs an active or paused, untrashed run"));
    }
    if task.status != hold.status_before || task.delivery.as_ref() != hold.delivery_before.as_deref() {
        return Err(ApiErr::new(409, "task_changed", "The held task changed. Refresh before verifying."));
    }
    // The hard review circuit breaker binds the coordinator too: once the post-handoff
    // final review rejected, only an explicit user decision can unblock the task.
    if task.review_circuit.as_ref().is_some_and(|rc| rc.stage == ReviewCircuitStage::AwaitingUserDecision) {
        return Err(ApiErr::new(
            409,
            "review_circuit_open",
            format!(
                "Task `{}` awaits an explicit user decision after its post-handoff final review rejected. Report status and recommendation to the user first.",
                task.key
            ),
        ));
    }
    // A real verification command is mandatory: coordinator edits are never exempt from gates.
    // The one exception mirrors the worker contract: a `verifyMode: worker` task has no
    // command by design, so the coordinator must instead file the same explicit passed
    // self-report the worker would have supplied.
    let mode = task.spec.verify_mode();
    let worker_check = super::verify::parse_worker_check(body)?;
    let check_rejection = match super::verify::evaluate_worker_check(mode, worker_check.as_ref()) {
        super::verify::WorkerCheckDecision::Ok => None,
        super::verify::WorkerCheckDecision::Failed(msg) => Some(("worker_check_failed", msg)),
        super::verify::WorkerCheckDecision::Required(msg) => Some(("worker_check_required", msg)),
    };
    let verify_cmd = task.spec.verify_cmd().map(str::to_string).unwrap_or_default();
    if verify_cmd.trim().is_empty() && mode != VerifyMode::Worker {
        return Err(ApiErr::new(
            422,
            "verify_required",
            format!(
                "Task `{}` has no verification command. Set spec.verify via h2 drove edit before verifying coordinator edits.",
                task.key
            ),
        ));
    }
    if let Some((code, msg)) = check_rejection {
        return Err(ApiErr::new(422, code, msg));
    }
    // After coordinator edits the live tree no longer matches the old pin; validate the
    // checkout without the claim-time drift comparison.
    let mut delivery = task.delivery.clone().ok_or_else(|| invalid("No retained delivery on the held task"))?;
    validated_delivery(&run, &task)?;
    let summary = body["summary"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Coordinator takeover verification")
        .chars()
        .take(400)
        .collect::<String>();
    let raw_data = body.get("data").filter(|v| !v.is_null()).cloned();
    super::routes::validate_task_output(&task, raw_data.as_ref())?;
    let data = if run.exploration == Some(true) {
        let report = super::explore::validate_report(raw_data.as_ref(), std::path::Path::new(&run.cwd))?;
        Some(serde_json::to_value(report).map_err(|e| ApiErr::new(500, "internal", e.to_string()))?)
    } else {
        raw_data
    };

    let attempt = Attempt {
        id: super::crypto::rand_id("att"),
        task_id: task.id.clone(),
        run_id: run.id.clone(),
        worker_id: "coordinator".into(),
        agent: run.coordinator.agent.clone().unwrap_or_else(|| "coordinator".into()),
        model: run.coordinator.model.clone(),
        effort: None,
        fast: None,
        route_reason: "coordinator_takeover".into(),
        reused: false,
        retry_of: None,
        hint: None,
        started_at: now_iso(),
        ended_at: None,
        awaiting_late_done: None,
        tokens: TokenCounts::default(),
        cost: None,
        estimated: None,
        outcome: None,
        failure: None,
        result: None,
        kind: Some("author".into()),
        review_round: None,
        verifying: None,
        verify_rejections: None,
        stagnant_rejections: None,
        last_verify_hash: None,
        last_tree_sha: None,
        round_base_tree: hold.round_base_tree.clone(),
        round_base_commit: hold.round_base_commit.clone(),
        verify_log_artifact_id: None,
        verify_ms: None,
        approval_wait_ms: None,
        verify_ai_digest: None,
        worker_check: worker_check.clone(),
        ai_diagnosis: None,
        spinning_detected_at: None,
        acknowledged_spec_version: None,
        unconfirmed_revisions: Vec::new(),
    };
    core.drove.store.insert_attempt(attempt.clone());
    let version = task.execution_version.unwrap_or(0);
    let att_id = attempt.id.clone();
    let claimed = core.drove.store.change_task(
        id,
        |t| {
            t.takeover.as_ref().map(|k| k.token.as_str()) == Some(hold.token.as_str())
                && t.takeover.as_ref().and_then(|k| k.attempt_id.clone()).is_none()
                && t.status == hold.status_before
                && t.exec_phase == hold.exec_phase_before
                && t.delivery.as_ref() == hold.delivery_before.as_deref()
        },
        |t| {
            t.status = TaskStatus::Running;
            t.exec_phase = Some(TaskPhase::Verifying);
            if let Some(k) = t.takeover.as_mut() {
                k.attempt_id = Some(att_id.clone());
            }
            // Attribute the delivery to the coordinator attempt BEFORE pinning so the new
            // candidate and its review patch land on this attempt, never on prior artifacts.
            if let Some(d) = t.delivery.as_mut() {
                d.attempt_id = att_id.clone();
                d.worker_id = "coordinator".into();
            }
        },
    );
    if claimed.is_none() {
        abandon_attempt(core, &attempt.id);
        return Err(ApiErr::new(409, "task_changed", "The hold changed before verification. Refresh and retry."));
    }
    // Keep the local delivery in sync with the claim: pin, patch export and drift checks
    // must all target the NEW coordinator attempt, never the prior worker's artifacts.
    // The old pinned candidate ref stays alive via `hold.delivery_before` until success.
    delivery.attempt_id = attempt.id.clone();
    delivery.worker_id = "coordinator".into();
    delivery.candidate = None;
    delivery.refresh_required = false;
    if still_fenced(core, &run, id).is_err() {
        unclaim_verify(core, &task, &hold, &attempt.id, version);
        abandon_attempt(core, &attempt.id);
        return Err(ApiErr::new(409, "fenced", "Run coordinator changed. Refresh and retry."));
    }
    let cancel = core.drove.task_cancel_rx(id);

    let mut candidate_guard = super::delivery::TemporaryRef::default();
    let mut promoted_post_handoff = false;
    let gates = async {
        let files = super::delivery::pin(&run, &mut delivery)?;
        // Guard the fresh ref immediately: even a scope rejection below must not leak it.
        candidate_guard.0 = delivery.candidate.clone().map(|c| (run.cwd.clone(), c));
        // Enforce the task role's file-access scope on the coordinator's actual edits.
        // An unknown role fails closed instead of falling back to a permissive default.
        let role_name = task.assign.as_ref().and_then(|a| a.role.clone()).unwrap_or_else(|| "coder".into());
        let cfg = core.drove.config_snapshot();
        let Some(role_cfg) = super::config::resolve_role_config(&cfg, &role_name) else {
            return Err(ApiErr::new(
                422,
                "unknown_role",
                format!("Role `{role_name}` is no longer configured. Fix Drove roles before verifying coordinator edits."),
            ));
        };
        let violations = super::roles::find_scope_violations(&role_cfg, &files);
        if !violations.is_empty() {
            return Err(ApiErr::new(
                422,
                "role_scope_violation",
                format!(
                    "Role `{role_name}` cannot modify these workspace file(s): {}. Revert or move the edits before verifying.",
                    violations.join(", ")
                ),
            ));
        }
        super::roles::check_strict_files(&task, &files, "verifying")?;
        super::verify::run_task_verify_gate(core, &run, &task, None, &attempt, Some(&delivery), cancel.clone()).await?;
        super::delivery::check_gate(core, &run, &task, &delivery, "verify")?;
        // The single post-handoff final-review slot is consumed only AFTER verification
        // passed, exactly like the one retry a handoff allows.
        if task.review.is_some()
            && task.review_circuit.as_ref().is_some_and(|rc| rc.stage == ReviewCircuitStage::HandoffToCoordinator)
        {
            promoted_post_handoff = core.drove.store.change_task(
                &task.id,
                |t| {
                    t.takeover.as_ref().map(|k| k.token.as_str()) == Some(hold.token.as_str())
                        && t.status == TaskStatus::Running
                        && t.takeover.as_ref().and_then(|k| k.attempt_id.clone()).is_some()
                        && t.review_circuit.as_ref().is_some_and(|rc| rc.stage == ReviewCircuitStage::HandoffToCoordinator)
                },
                |t| {
                    if let Some(rc) = t.review_circuit.as_mut() {
                        rc.stage = ReviewCircuitStage::PostHandoffReview;
                        rc.post_handoff_review_used = true;
                        rc.awaiting_user_decision = false;
                    }
                },
            )
            .is_some();
        }
        let refreshed_att = core.drove.store.get_attempt(&attempt.id).unwrap_or(attempt.clone());
        let refreshed_task = core.drove.store.get_task(&task.id).unwrap_or_else(|| task.clone());
        if task.review.is_some() {
            super::review::run_adversarial_review_gate(
                core,
                &run,
                &refreshed_task,
                super::review::Author::Exec(&summary),
                &refreshed_att,
                &delivery.worktree,
                Some(&delivery),
                cancel.clone(),
            )
            .await?;
            super::delivery::check_gate(core, &run, &task, &delivery, "review")?;
        }
        Ok(files)
    }
    .await;

    match gates {
        Ok(files) if files.is_empty() && hold.delivery_before.as_ref().is_some_and(|d| d.candidate.is_some()) => {
            // An emptied patch must never silently succeed a task past its approval
            // decision. The coordinator releases the hold and rejects/merges instead.
            let message = "Coordinator edits produced an empty candidate while a pinned candidate awaits decision. Release the hold and merge or reject the pending candidate instead.".to_string();
            let _ = core.drove.store.settle_attempt_if_open(&attempt.id, |a| {
                a.outcome = Some(Outcome::Failed);
                a.ended_at = Some(now_iso());
                a.failure = Some(AttemptFailure { kind: FailureKind::VerificationFailed, message: message.clone() });
            });
            unclaim_verify(core, &task, &hold, &attempt.id, version);
            core.drove.cleanup_attempt(&attempt.id);
            hold_event(
                core,
                &run,
                &task,
                "task_takeover_verify",
                "failed",
                format!("Coordinator verification emptied the candidate on `{}`", task.key),
                message.clone(),
                Some(&attempt.id),
            );
            core.drove.wake_scheduler();
            Err(ApiErr::new(422, "empty_candidate", message))
        }
        Ok(files) => {
            let pending = !files.is_empty();
            let result = TaskResult {
                summary: summary.clone(),
                compact_summary: None,
                data,
                files_modified: pending.then_some(files),
                blockers: None,
                output_file_hashes: None,
            };
            let settled = core.drove.store.finish_task_and_attempt_atomic(
                &task.id,
                &attempt.id,
                version,
                |a| {
                    a.outcome = Some(Outcome::Succeeded);
                    a.ended_at = Some(now_iso());
                    a.result = Some(result.clone());
                },
                |t| {
                    t.status = if pending { TaskStatus::AwaitingApproval } else { TaskStatus::Succeeded };
                    t.delivery = pending.then(|| delivery.clone());
                    t.exec_phase = None;
                    t.result = Some(result.clone());
                    t.takeover = None;
                    // The review circuit is only ever cleared by an approving review round
                    // (`record_review_passed` inside the gate), never manually here.
                },
            );
            let Some((updated, upd_att)) = settled else {
                // Cancellation or a newer generation won while the gates ran; no leaked attempt.
                let _ = core.drove.store.settle_attempt_if_open(&attempt.id, |a| {
                    a.outcome = Some(Outcome::Failed);
                    a.ended_at = Some(now_iso());
                    a.failure = Some(AttemptFailure {
                        kind: FailureKind::Cancelled,
                        message: "Task changed during coordinator verification".into(),
                    });
                });
                unclaim_verify(core, &task, &hold, &attempt.id, version);
                core.drove.cleanup_attempt(&attempt.id);
                return Err(ApiErr::new(409, "task_cancelled", "Task changed during coordinator verification"));
            };
            if pending {
                candidate_guard.0 = None;
                // Retire the superseded pin only after its replacement landed safely.
                if let Some(old) = hold.delivery_before.as_ref().and_then(|d| d.candidate.clone())
                    && delivery.candidate.as_ref().is_none_or(|new| new.commit != old.commit)
                {
                    let _ = worktree::drop_candidate_ref(Path::new(&run.cwd), &old);
                }
                super::delivery::announce(core, &run, &updated, &delivery).await;
            } else if Path::new(&delivery.worktree).exists()
                && core.drove.store.list_workers(Some(&run.id)).iter().all(|w| {
                    w.worktree.as_deref() != Some(delivery.worktree.as_str())
                        || matches!(w.state, WorkerState::Closed | WorkerState::Dead)
                })
            {
                // A no-change success frees the retained checkout when no worker holds it.
                super::retention::retire(core, &run, &delivery.worktree);
                super::retention::flush(core, Some(&run.id)).await;
            }
            // Descendants skipped while this task was failed must wait on the approval
            // (or immediate success) instead of staying Skipped forever.
            super::routes::reopen_skipped_dependents(core, &task);
            hold_event(
                core,
                &run,
                &task,
                "task_takeover_verify",
                "ok",
                format!("Coordinator verification passed on `{}`", task.key),
                format!("Frozen candidate awaiting explicit approval (attempt {})", attempt.id),
                Some(&attempt.id),
            );
            core.drove.wake_scheduler();
            let candidate = delivery.candidate.as_ref().map(|c| c.commit.as_str()).unwrap_or("");
            let next_actions = if pending {
                vec![json!({
                    "kind": "inspect_candidate", "taskId": task.id, "candidate": candidate,
                    "hint": format!("h2 drove diff {} then merge --candidate {candidate}", task.key),
                })]
            } else {
                vec![json!({"kind":"done","taskId":task.id})]
            };
            Ok(json!({
                "ok": true,
                "task": updated,
                "attempt": upd_att,
                "awaitingApproval": pending,
                "candidate": candidate,
                "nextActions": next_actions,
            }))
        }
        Err(error) => {
            let kind = match error.code.as_str() {
                "verify_failed"
                | "verify_zero_tests"
                | "verify_isolation_unavailable"
                | "verify_log_failed"
                | "workspace_changed"
                | "role_scope_violation" => FailureKind::VerificationFailed,
                "review_changes_requested" | "review_circuit_open" | "review_handoff_to_coordinator" => {
                    FailureKind::ReviewRejected
                }
                "reviewer_unavailable" => FailureKind::ReviewerUnavailable,
                _ => FailureKind::AgentError,
            };
            let message = format!("{}: {}", error.code, error.message);
            let _ = core.drove.store.settle_attempt_if_open(&attempt.id, |a| {
                a.outcome = Some(Outcome::Failed);
                a.ended_at = Some(now_iso());
                a.failure = Some(AttemptFailure { kind, message: message.clone() });
            });
            // Restore the held state unless the review circuit or a cancellation already
            // moved the task (their decisions stand). The hold itself always survives a
            // gate failure, so the coordinator can fix the checkout and verify again.
            // A missing reviewer must not burn the single post-handoff review slot.
            if error.code == "reviewer_unavailable" && promoted_post_handoff {
                let _ = core.drove.store.update_task(&task.id, |t| {
                    if let Some(rc) = t.review_circuit.as_mut() {
                        super::reviewer_outage::restore_unburned_post_handoff(rc);
                    }
                });
            }
            unclaim_verify(core, &task, &hold, &attempt.id, version);
            core.drove.cleanup_attempt(&attempt.id);
            hold_event(
                core,
                &run,
                &task,
                "task_takeover_verify",
                "failed",
                format!("Coordinator verification failed on `{}`", task.key),
                message.chars().take(1800).collect::<String>(),
                Some(&attempt.id),
            );
            core.drove.wake_scheduler();
            if error.code.starts_with("task_cancelled") || error.code == "run_cancelled" {
                return Err(error);
            }
            let hint = format!(
                "\n[held] The takeover hold persists. Fix the retained checkout `{}` and run h2 drove verify {} --token {} again, or h2 drove takeover {} --release --token {} to exit safely.",
                delivery.worktree, task.key, hold.token, task.key, hold.token
            );
            Err(ApiErr::new(error.status, error.code, format!("{}{hint}", error.message)))
        }
    }
}

/// Settle a never-started attempt and drop its bookkeeping.
fn abandon_attempt(core: &Core, attempt_id: &str) {
    let _ = core.drove.store.settle_attempt_if_open(attempt_id, |a| {
        a.outcome = Some(Outcome::Failed);
        a.ended_at = Some(now_iso());
        a.failure =
            Some(AttemptFailure { kind: FailureKind::Cancelled, message: "Verification claim was superseded".into() });
    });
    core.drove.cleanup_attempt(attempt_id);
}

/// Revert the Running/attempt claim without touching the hold snapshot.
fn unclaim_verify(core: &Core, task: &Task, hold: &TaskTakeover, attempt_id: &str, version: u64) {
    let _ = core.drove.store.change_task(
        &task.id,
        |t| t.takeover.as_ref().map(|k| k.token.as_str()) == Some(hold.token.as_str()),
        |t| {
            if t.takeover.as_ref().and_then(|k| k.attempt_id.clone()).as_deref() == Some(attempt_id) {
                if t.status == TaskStatus::Running && t.execution_version.unwrap_or(0) == version {
                    t.status = hold.status_before;
                    t.exec_phase = hold.exec_phase_before;
                    t.delivery = hold.delivery_before.as_deref().cloned();
                }
                if let Some(k) = t.takeover.as_mut() {
                    k.attempt_id = None;
                }
            }
        },
    );
}

/// A daemon restart during coordinator verification settles the attempt as interrupted
/// and restores the hold, mirroring interrupted integration recovery. The checkout and
/// all edits survive; only the claim is rolled back.
pub(super) fn recover_interrupted(core: &Core) {
    for task in core.drove.store.held_takeover_tasks() {
        let Some(hold) = task.takeover.clone() else { continue };
        let Some(att_id) = hold.attempt_id.clone() else { continue };
        let _ = core.drove.store.settle_attempt_if_open(&att_id, |a| {
            a.outcome = Some(Outcome::Failed);
            a.ended_at = Some(now_iso());
            a.failure = Some(AttemptFailure {
                kind: FailureKind::AgentError,
                message: "Core restarted during coordinator verification. Inspect the checkout and verify again."
                    .into(),
            });
        });
        let version = task.execution_version.unwrap_or(0);
        unclaim_verify(core, &task, &hold, &att_id, version);
    }
}
