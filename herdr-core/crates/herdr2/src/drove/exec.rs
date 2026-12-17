//! Deterministic tasks use the same pinned candidate, validation and review gates as ACP.
use super::{http::ApiErr, types::*, worktree_for_task};
use crate::runtime::Core;
use serde_json::Value;
use std::{sync::Arc, time::Duration};

pub(super) async fn run_exec_task(core: Arc<Core>, run: Run, task: Task, batch: super::integrate::WorktreeBatch) {
    let attempt_id = super::crypto::rand_id("att");
    let mut attempt = Attempt {
        id: attempt_id.clone(),
        task_id: task.id.clone(),
        run_id: run.id.clone(),
        worker_id: "exec".into(),
        agent: "exec".into(),
        model: None,
        effort: None,
        fast: None,
        route_reason: "exec".into(),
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
        kind: Some("exec".into()),
        review_round: None,
        verifying: None,
        verify_rejections: None,
        stagnant_rejections: None,
        last_verify_hash: None,
        last_tree_sha: None,
        round_base_tree: None,
        round_base_commit: None,
        verify_log_artifact_id: None,
        verify_ms: None,
        approval_wait_ms: None,
        verify_ai_digest: None,
        worker_check: None,
        ai_diagnosis: None,
        spinning_detected_at: None,
        acknowledged_spec_version: None,
        unconfirmed_revisions: Vec::new(),
    };
    let (cwd, dir, _) = match worktree_for_task(&core, &run, &task, None, batch).await {
        Ok((cwd, Some(dir), notice)) => (cwd, dir, notice),
        _ => {
            core.drove.release_task_reservation(&task.id);
            super::fail_or_retry_task(
                &core,
                &run.id,
                &task.id,
                "",
                FailureKind::AgentError,
                "Cannot create isolated exec worktree",
                0,
            )
            .await;
            return;
        }
    };
    let mut delivery = match super::delivery::start(&run, &task, Some(&dir), &attempt) {
        Ok(Some(d)) => d,
        _ => {
            core.drove.release_task_reservation(&task.id);
            super::retention::retire(&core, &run, &dir);
            super::fail_or_retry_task(
                &core,
                &run.id,
                &task.id,
                "",
                FailureKind::AgentError,
                "Cannot identify exec baseline",
                0,
            )
            .await;
            return;
        }
    };
    match super::rounds::capture_round_base(&run, &delivery) {
        Ok(Some(rb)) => {
            attempt.round_base_tree = Some(rb.tree);
            attempt.round_base_commit = Some(rb.commit);
        }
        Ok(None) => {}
        Err(err) => {
            core.drove.release_task_reservation(&task.id);
            super::delivery::release(&core, &run, &delivery);
            super::fail_or_retry_task(
                &core,
                &run.id,
                &task.id,
                "",
                FailureKind::AgentError,
                &format!("Round baseline snapshot failed: {err}"),
                0,
            )
            .await;
            return;
        }
    }
    core.drove.store.insert_attempt(attempt.clone());
    // Start guard: a task cancelled between the scheduler's Ready snapshot and here never
    // resurrects — settle the fresh attempt as cancelled instead of running it.
    if core.drove.store.mark_task_running_if_ready(&task, |t| t.delivery = Some(delivery.clone())).is_none() {
        let _ = core.drove.store.settle_attempt_if_open(&attempt_id, |a| {
            a.outcome = Some(Outcome::Failed);
            a.ended_at = Some(now_iso());
            a.failure = Some(AttemptFailure { kind: FailureKind::Cancelled, message: "Cancelled before start".into() });
        });
        core.drove.cleanup_attempt(&attempt_id);
        super::delivery::release(&core, &run, &delivery);
        core.drove.release_task_reservation(&task.id);
        core.drove.wake_scheduler();
        return;
    }
    core.drove.release_task_reservation(&task.id);
    let exec_version = task.execution_version.unwrap_or(0);
    let cancel_rx = core.drove.task_cancel_rx(&task.id);

    let spec = task.exec.clone().unwrap_or(ExecSpec {
        cmd: Some(task.spec.change.clone()),
        program: None,
        args: None,
        env: None,
        timeout_sec: task.timeout_sec,
        parse_json: None,
    });
    let timeout = Duration::from_secs(spec.timeout_sec.or(task.timeout_sec).unwrap_or(300));
    let mut cmd = if let Some(prog) = &spec.program {
        let mut c = super::bg_tokio_command(prog);
        if let Some(args) = &spec.args {
            c.args(args);
        }
        c
    } else {
        #[cfg(windows)]
        let c = {
            let mut cmd = super::bg_tokio_command("cmd");
            cmd.args(["/C", spec.cmd.as_deref().unwrap_or("")]);
            cmd
        };
        #[cfg(not(windows))]
        let c = {
            let mut cmd = super::bg_tokio_command("sh");
            cmd.args(["-c", spec.cmd.as_deref().unwrap_or("")]);
            cmd
        };
        c
    };
    cmd.current_dir(&cwd).envs(crate::worktree::reuse::cache_env(&cwd));
    if let Some(env_map) = &spec.env {
        cmd.envs(env_map);
    }

    cmd.env("H2_DROVE_WORKER_ID", "exec");
    // Scoped, cancellable execution: the exec's whole process group is ended and reaped on
    // timeout or task cancellation, so nothing it started keeps writing to the workspace.
    let out = super::child::run_controlled(cmd, timeout, cancel_rx.clone()).await;
    let cancelled = out.as_ref().map(|o| o.cancelled).unwrap_or(false);
    let stale = !core
        .drove
        .store
        .get_task(&task.id)
        .is_some_and(|t| t.execution_version.unwrap_or(0) == exec_version && t.status == TaskStatus::Running)
        || core.drove.store.get_attempt(&attempt_id).is_some_and(|a| a.outcome.is_some());
    if stale || cancelled {
        let msg = if cancelled {
            "exec cancelled by coordinator".to_string()
        } else {
            "exec settled by a newer generation or cancellation".to_string()
        };
        let _ = core.drove.store.settle_attempt_if_open(&attempt_id, |a| {
            a.outcome = Some(Outcome::Failed);
            a.ended_at = Some(now_iso());
            a.failure = Some(AttemptFailure { kind: FailureKind::Cancelled, message: msg.clone() });
        });
        core.drove.cleanup_attempt(&attempt_id);
        super::delivery::release(&core, &run, &delivery);
        core.drove.wake_scheduler();
        return;
    }
    match out {
        Ok(o) if o.timed_out => {
            let msg = format!("exec timed out after {}s", timeout.as_secs());
            let _ = core.drove.store.settle_attempt_if_task_live(&task.id, &attempt_id, exec_version, |a| {
                a.outcome = Some(Outcome::Failed);
                a.ended_at = Some(now_iso());
                a.failure = Some(AttemptFailure { kind: FailureKind::Timeout, message: msg.clone() });
            });
            super::fail_or_retry_task(&core, &run.id, &task.id, &attempt_id, FailureKind::Timeout, &msg, 0).await;
        }
        Ok(o) => {
            let stdout = o.stdout.trim().to_string();
            let stderr = o.stderr.trim().to_string();
            if o.success {
                let parsed_data = if spec.parse_json.unwrap_or(true) && !stdout.is_empty() {
                    serde_json::from_str::<Value>(&stdout).ok()
                } else {
                    None
                };
                let summary =
                    if stdout.is_empty() { "exec succeeded".into() } else { stdout.chars().take(400).collect() };
                let prepared = async {
                    if task.output_schema.is_some() && parsed_data.is_none() {
                        return Err(ApiErr::new(422, "schema_validation_failed", "exec stdout must contain JSON"));
                    }
                    super::routes::validate_task_output(&task, parsed_data.as_ref())?;
                    let files = super::delivery::pin(&run, &mut delivery)?;
                    super::roles::check_strict_files(&task, &files, "reporting exec completion")?;
                    if let Some(hash) = delivery.provider_hash.as_ref()
                        && task.review.is_some()
                        && !files.is_empty()
                    {
                        super::delivery::export_provider_review(&run, &delivery, hash)?;
                    }
                    super::verify::run_task_verify_gate(
                        &core,
                        &run,
                        &task,
                        None,
                        &attempt,
                        Some(&delivery),
                        cancel_rx.clone(),
                    )
                    .await?;
                    if task.spec.verify.is_some() || task.review.is_some() {
                        super::delivery::check(&run, &delivery, "verify")?;
                    }
                    if task.review.is_some() {
                        super::review::run_adversarial_review_gate(
                            &core,
                            &run,
                            &task,
                            super::review::Author::Exec(&stdout),
                            &attempt,
                            &cwd,
                            Some(&delivery),
                            cancel_rx.clone(),
                        )
                        .await?;
                        super::delivery::check(&run, &delivery, "review")?;
                    }
                    Ok(files)
                }
                .await;
                let files = match prepared {
                    Ok(files) => files,
                    Err(error) => {
                        let kind = match error.code.as_str() {
                            "schema_validation_failed" => FailureKind::Schema,
                            "verify_failed"
                            | "verify_zero_tests"
                            | "verify_isolation_unavailable"
                            | "verify_log_failed"
                            | "workspace_changed" => FailureKind::VerificationFailed,
                            "review_changes_requested" | "review_circuit_open" | "review_handoff_to_coordinator" => {
                                FailureKind::ReviewRejected
                            }
                            "reviewer_unavailable" => FailureKind::ReviewerUnavailable,
                            _ => FailureKind::AgentError,
                        };
                        let msg = if error.code == "verify_zero_tests" {
                            error.message
                        } else {
                            format!("{}: {}", error.code, error.message)
                        };
                        if kind == FailureKind::ReviewerUnavailable
                            && super::reviewer_outage::block_task_for_reviewer_outage(
                                &core,
                                &task,
                                &attempt_id,
                                Some(&delivery),
                                &msg,
                            )
                            .is_ok()
                        {
                            // Pinned candidate and checkout stay. Do not charge the author
                            // or advance the review circuit for a missing reviewer.
                            super::reviewer_outage::announce_reviewer_outage(
                                &core,
                                &run,
                                &task,
                                &attempt_id,
                                None,
                                &msg,
                            )
                            .await;
                            return;
                        }
                        if let Some(c) = delivery.candidate.take() {
                            let _ = crate::worktree::drop_candidate_ref(std::path::Path::new(&run.cwd), &c);
                        }
                        if core
                            .drove
                            .store
                            .settle_attempt_if_task_live(&task.id, &attempt_id, exec_version, |a| {
                                a.outcome = Some(Outcome::Failed);
                                a.ended_at = Some(now_iso());
                                a.failure = Some(AttemptFailure { kind, message: msg.clone() });
                            })
                            .is_some()
                        {
                            super::fail_or_retry_task(&core, &run.id, &task.id, &attempt_id, kind, &msg, 0).await;
                        }
                        core.drove.cleanup_attempt(&attempt_id);
                        if !super::delivery::retained(&core, &run, &delivery.worktree) {
                            super::delivery::release(&core, &run, &delivery);
                        }
                        core.drove.wake_scheduler();
                        return;
                    }
                };
                let pending = !files.is_empty();
                let tr = TaskResult {
                    summary,
                    compact_summary: None,
                    data: parsed_data,
                    files_modified: pending.then_some(files),
                    blockers: None,
                    output_file_hashes: None,
                };
                // Task + attempt settle together in ONE critical section (no split state).
                let finished = core.drove.store.finish_task_and_attempt_atomic(
                    &task.id,
                    &attempt_id,
                    exec_version,
                    |a| {
                        a.outcome = Some(Outcome::Succeeded);
                        a.ended_at = Some(now_iso());
                        a.result = Some(tr.clone());
                    },
                    |t| {
                        t.status = if pending { TaskStatus::AwaitingApproval } else { TaskStatus::Succeeded };
                        t.delivery = pending.then(|| delivery.clone());
                        t.exec_phase = None;
                        t.result = Some(tr.clone());
                    },
                );
                core.drove.cleanup_attempt(&attempt_id);
                if pending && finished.is_some() {
                    super::delivery::announce(&core, &run, &task, &delivery).await;
                    return;
                }
            } else {
                let msg = format!("exec exited {:?}: {}", o.exit_code, if stderr.is_empty() { stdout } else { stderr });
                let _ = core.drove.store.settle_attempt_if_task_live(&task.id, &attempt_id, exec_version, |a| {
                    a.outcome = Some(Outcome::Failed);
                    a.ended_at = Some(now_iso());
                    a.failure = Some(AttemptFailure { kind: FailureKind::AgentError, message: msg.clone() });
                });
                super::fail_or_retry_task(&core, &run.id, &task.id, &attempt_id, FailureKind::AgentError, &msg, 0)
                    .await;
            }
        }
        Err(e) => {
            let msg = format!("exec spawn failed: {e}");
            let _ = core.drove.store.settle_attempt_if_task_live(&task.id, &attempt_id, exec_version, |a| {
                a.outcome = Some(Outcome::Failed);
                a.ended_at = Some(now_iso());
                a.failure = Some(AttemptFailure { kind: FailureKind::AgentError, message: msg.clone() });
            });
            super::fail_or_retry_task(&core, &run.id, &task.id, &attempt_id, FailureKind::AgentError, &msg, 0).await;
        }
    }
    if !super::delivery::retained(&core, &run, &delivery.worktree) {
        super::delivery::release(&core, &run, &delivery);
    }
    core.drove.wake_scheduler();
}
