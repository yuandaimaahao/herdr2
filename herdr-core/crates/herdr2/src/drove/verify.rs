//! Task `spec.verify` and Run-level `run.verify` gates with artifact logs and stagnant-failure caps.

mod checkout;

use super::child::run_controlled;
use super::crypto::sha256_hex;
use super::http::ApiErr;
use super::notify::notify_coordinator;
use super::pool::mark_worker_idle;
use super::store::NewDaemonEvent;
use super::types::*;
use crate::runtime::Core;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

#[derive(Debug)]
pub struct CommandRunOutput {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// `true` when the command was ended by a task/run cancellation signal: no exit code,
    /// and the output never claims the process terminated by itself.
    pub cancelled: bool,
    pub combined_output: String,
    pub output_hash: String,
}

/// Executes a shell verification command with timeout and cancellation, returning combined
/// output + SHA-256 hash. The command's whole process group is ended and reaped on timeout
/// or cancellation, so nothing it started keeps writing to the workspace afterwards.
pub async fn run_verify_command(
    cwd: &str,
    cmd_str: &str,
    timeout_sec: u64,
    cancel: watch::Receiver<bool>,
) -> CommandRunOutput {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = super::bg_tokio_command("cmd");
        c.args(["/C", cmd_str]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = super::bg_tokio_command("sh");
        c.args(["-c", cmd_str]);
        c
    };
    cmd.envs(crate::worktree::reuse::cache_env(cwd));
    cmd.current_dir(cwd).env("H2_DROVE_WORKER_ID", "verify");
    let res = match run_controlled(cmd, Duration::from_secs(timeout_sec.clamp(1, 3600)), cancel).await {
        Ok(out) => out,
        Err(msg) => {
            let output_hash = sha256_hex(msg.as_bytes());
            return CommandRunOutput {
                success: false,
                exit_code: None,
                timed_out: false,
                cancelled: false,
                combined_output: msg,
                output_hash,
            };
        }
    };
    let combined = res.combined();
    let msg_override = if res.cancelled {
        Some(format!("verify command cancelled (task or run cancelled mid-verify); `{cmd_str}` did not finish"))
    } else {
        None
    };
    let combined = msg_override.unwrap_or(combined);
    let output_hash = sha256_hex(combined.as_bytes());
    CommandRunOutput {
        success: res.success,
        exit_code: res.exit_code,
        timed_out: res.timed_out,
        cancelled: res.cancelled,
        combined_output: combined,
        output_hash,
    }
}

async fn run_logged(
    core: &Core,
    run: &Run,
    source: checkout::Source<'_>,
    cmd: &str,
    seconds: u64,
    cancel: watch::Receiver<bool>,
    artifact_id: &str,
) -> Result<checkout::Checked, ApiErr> {
    let checked = checkout::run(core, run, source, cmd, seconds, cancel).await?;
    let res = &checked.output;
    let verdict = crate::verify_quality::classify_verification(verification_snapshot(res));
    let shown = crate::verify_quality::annotate_for_log(&res.combined_output, verdict);
    let log_body = format!(
        "$ {cmd}\ncwd: {}\ntree: {}\nexit: {:?} timedOut: {} reason: {}\n\n{}\n",
        checked.cwd,
        checked.tree,
        res.exit_code,
        res.timed_out,
        verdict.as_str(),
        shown
    );
    core.drove
        .store
        .write_artifact(&run.id, artifact_id, log_body.as_bytes())
        .map_err(|e| ApiErr::new(500, "verify_log_failed", e.to_string()))?;
    Ok(checked)
}

pub(super) async fn verify_replay(
    core: &Core,
    run: &Run,
    task: &Task,
    candidate: &crate::worktree::Candidate,
    cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    let Some(plan) = task_verify_gate(run, task).map_err(|e| e.message)? else {
        return Ok(());
    };
    let cmd = plan.cmd.as_str();
    if cmd.trim().is_empty() {
        return Ok(());
    }
    let id = format!("verify-replay-{}-{}", task.id, candidate.commit);
    let checked =
        run_logged(core, run, checkout::Source::Replay(&candidate.commit), cmd, plan.timeout_sec, cancel, &id)
            .await
            .map_err(|e| e.message)?;
    let verdict = crate::verify_quality::classify_verification(verification_snapshot(&checked.output));
    if crate::verify_quality::blocks_automatic_code_repair(verdict) {
        let note = crate::verify_quality::annotate_for_log(&checked.output.combined_output, verdict);
        return Err(format!("combined verification rejected (log {id}): {}", tail_lines(&note, 500)));
    }
    if !checked.output.success {
        return Err(format!(
            "combined verification failed (log {id}): {}",
            tail_lines(&checked.output.combined_output, 500)
        ));
    }
    Ok(())
}

fn verification_snapshot(res: &CommandRunOutput) -> crate::verify_quality::VerifySnapshot<'_> {
    crate::verify_quality::VerifySnapshot {
        success: res.success,
        exit_code: res.exit_code,
        timed_out: res.timed_out,
        cancelled: res.cancelled,
        output: &res.combined_output,
    }
}

fn filtered_zero_detail(output: &str) -> String {
    let annotated = crate::verify_quality::annotate_for_log(output, crate::verify_quality::VerifyVerdict::FilteredZero);
    tail_lines(&annotated, 1800)
}

/// A filter that matches nothing is a bad command, so the author is not asked to edit code.
async fn reject_filtered_zero(
    core: &Arc<Core>,
    run: &Run,
    task: &Task,
    author: Option<Author<'_>>,
    attempt: &Attempt,
    artifact_id: String,
    res: &CommandRunOutput,
) -> Result<Option<String>, ApiErr> {
    let next_n = attempt.verify_rejections.unwrap_or(0) + 1;
    let detail = filtered_zero_detail(&res.combined_output);
    let _ = core.drove.store.update_attempt(&attempt.id, |a| {
        a.verify_rejections = Some(next_n);
        a.last_verify_hash = Some(res.output_hash.clone());
        a.verify_log_artifact_id = Some(artifact_id);
    });
    core.drove.store.append_daemon_event(NewDaemonEvent {
        run_id: Some(run.id.clone()),
        task_id: Some(task.id.clone()),
        attempt_id: Some(attempt.id.clone()),
        worker_id: author.as_ref().map(|a| a.worker.id.clone()),
        message_id: None,
        category: "verify".into(),
        kind: "task_verify".into(),
        status: "rejected".into(),
        title: format!("Task `{}` verify matched no tests", task.key),
        detail: Some(detail.clone()),
        duration_ms: None,
        tokens: None,
        cost: None,
    });
    let _ = core.drove.store.update_task(&task.id, |t| t.exec_phase = None);
    let message = format!("verify_zero_tests: {detail}");
    if let Some(Author { worker, .. }) = author {
        let _ = core.drove.store.update_attempt(&attempt.id, |a| {
            a.outcome = Some(Outcome::Failed);
            a.ended_at = Some(now_iso());
            a.failure = Some(AttemptFailure { kind: FailureKind::VerificationFailed, message: message.clone() });
        });
        mark_worker_idle(core, &worker.id);
        super::fail_or_retry_task(core, &run.id, &task.id, &attempt.id, FailureKind::VerificationFailed, &message, 0)
            .await;
    }
    Err(ApiErr::new(422, "verify_zero_tests", message))
}

fn tail_lines(text: &str, max_chars: usize) -> String {
    if text.len() <= max_chars {
        return text.to_string();
    }
    let mut idx = text.len() - max_chars;
    while !text.is_char_boundary(idx) {
        idx += 1;
    }
    format!("...\n{}", &text[idx..])
}

impl Spec {
    /// Effective verification mode; absent means the historical `independent` default.
    pub fn verify_mode(&self) -> VerifyMode {
        self.verify_mode.unwrap_or_default()
    }

    /// The independent `spec.verify` command, when a non-empty one is configured.
    pub fn verify_cmd(&self) -> Option<&str> {
        let cmd = match self.verify.as_ref()? {
            VerifySpec::Cmd(s) => s.as_str(),
            VerifySpec::Obj(o) => o.cmd.as_str(),
        };
        (!cmd.trim().is_empty()).then_some(cmd)
    }
}

/// Outcome of the pure worker-check decision for one completion call.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WorkerCheckDecision {
    /// The report satisfies the task's mode (or is informational in `independent` mode).
    Ok,
    /// The worker explicitly reported failed checks. Never a pass in any mode.
    Failed(String),
    /// The mode demands evidence this call did not supply (missing, skipped, or summary-less).
    Required(String),
}

/// Fail-closed decision for worker self-reports. Core never fabricates a report:
/// `independent` only rejects an explicit failure, while `worker`/`both` additionally
/// require an explicit `passed` report with a non-empty summary.
pub(crate) fn evaluate_worker_check(mode: VerifyMode, report: Option<&WorkerCheckReport>) -> WorkerCheckDecision {
    let mode_requires = matches!(mode, VerifyMode::Worker | VerifyMode::Both);
    let Some(report) = report else {
        return if mode_requires {
            WorkerCheckDecision::Required(format!(
                "verifyMode {mode:?} requires a passed workerCheck report in drove_finish / `h2 drove worker done`"
            ))
        } else {
            WorkerCheckDecision::Ok
        };
    };
    let summary = report.summary.trim();
    match report.status {
        WorkerCheckStatus::Failed => WorkerCheckDecision::Failed(format!(
            "worker reported its own checks failed{}",
            if summary.is_empty() { String::new() } else { format!(": {summary}") }
        )),
        WorkerCheckStatus::Skipped => {
            if mode_requires {
                WorkerCheckDecision::Required(format!(
                    "a skipped workerCheck is not a pass for verifyMode {mode:?}: run the checks and report passed with a summary"
                ))
            } else {
                WorkerCheckDecision::Ok
            }
        }
        WorkerCheckStatus::Passed => {
            if !mode_requires {
                return WorkerCheckDecision::Ok;
            }
            if summary.is_empty() {
                WorkerCheckDecision::Required(
                    "a passed workerCheck needs a non-empty summary of the commands run and their outcomes".into(),
                )
            } else {
                WorkerCheckDecision::Ok
            }
        }
    }
}

/// Parse the explicit worker self-report from a completion body. Absent or null means
/// the worker did not report; a malformed or aliased-conflicting report is a 400,
/// never silently ignored.
pub(super) fn parse_worker_check(body: &Value) -> Result<Option<WorkerCheckReport>, ApiErr> {
    let camel = body.get("workerCheck").filter(|v| !v.is_null());
    let snake = body.get("worker_check").filter(|v| !v.is_null());
    if let (Some(c), Some(s)) = (camel, snake)
        && c != s
    {
        return Err(ApiErr::new(
            400,
            "invalid_worker_check",
            "conflicting workerCheck and worker_check fields; supply exactly one",
        ));
    }
    let Some(raw) = camel.or(snake) else { return Ok(None) };
    let report: WorkerCheckReport = serde_json::from_value(raw.clone())
        .map_err(|e| ApiErr::new(400, "invalid_worker_check", format!("invalid workerCheck: {e}")))?;
    Ok(Some(WorkerCheckReport { status: report.status, summary: report.summary.trim().to_string() }))
}

/// Gate 0 for task completion: enforce the task's `spec.verifyMode` worker-report contract.
/// Synchronous and side-effect-light so callers run it before any settle accounting.
///
/// The report is evidence bound to this attempt: an explicit submission overwrites the
/// previous one, but in `independent` mode a previously recorded failure sticks until the
/// worker re-reports — omitting the field on a resubmission can never launder it into a
/// pass. In `worker`/`both` modes every call must carry the report itself, so a stale
/// stored pass authorizes nothing and is cleared rather than left on record. Persistence
/// lands only while the attempt is still open.
pub(super) fn run_worker_check_gate(
    core: &Core,
    run: &Run,
    task: &Task,
    attempt: &Attempt,
    body: &Value,
) -> Result<Option<WorkerCheckReport>, ApiErr> {
    let submitted = parse_worker_check(body)?;
    let mode = task.spec.verify_mode();
    let prior_failure = attempt.worker_check.as_ref().filter(|r| r.status == WorkerCheckStatus::Failed);
    let effective = submitted.as_ref().or(prior_failure);
    if effective != attempt.worker_check.as_ref() {
        let _ = core.drove.store.update_attempt(&attempt.id, |a| {
            if a.outcome.is_none() && a.ended_at.is_none() {
                a.worker_check = effective.cloned();
            }
        });
    }
    let err = match evaluate_worker_check(mode, effective) {
        WorkerCheckDecision::Ok => return Ok(submitted),
        WorkerCheckDecision::Failed(msg) => ApiErr::new(422, "worker_check_failed", msg),
        WorkerCheckDecision::Required(msg) => ApiErr::new(422, "worker_check_required", msg),
    };
    core.drove.store.append_daemon_event(NewDaemonEvent {
        run_id: Some(run.id.clone()),
        task_id: Some(task.id.clone()),
        attempt_id: Some(attempt.id.clone()),
        worker_id: Some(attempt.worker_id.clone()),
        message_id: None,
        category: "verify".into(),
        kind: "worker_check".into(),
        status: "rejected".into(),
        title: format!("Task `{}` worker check rejected", task.key),
        detail: Some(err.message.clone()),
        duration_ms: None,
        tokens: None,
        cost: None,
    });
    Err(err)
}

/// Task author information used only by the ACP rework path.
pub(super) struct Author<'a> {
    pub worker: &'a Worker,
    pub cwd: &'a str,
}

struct TaskVerifyGate {
    cmd: String,
    timeout_sec: u64,
    max_rejections: u32,
    max_stagnant_rejections: u32,
}

fn task_verify_gate(run: &Run, task: &Task) -> Result<Option<TaskVerifyGate>, ApiErr> {
    match super::verify_policy::task_plan(run, task)? {
        super::verify_policy::TaskPlan::Default => {
            let Some(vspec) = &task.spec.verify else {
                return Ok(None);
            };
            Ok(Some(match vspec {
                VerifySpec::Cmd(s) => {
                    TaskVerifyGate { cmd: s.clone(), timeout_sec: 300, max_rejections: 5, max_stagnant_rejections: 3 }
                }
                VerifySpec::Obj(o) => TaskVerifyGate {
                    cmd: o.cmd.clone(),
                    timeout_sec: o.timeout_sec.unwrap_or(300),
                    max_rejections: o.max_rejections.unwrap_or(5),
                    max_stagnant_rejections: o.max_stagnant_rejections.unwrap_or(3),
                },
            }))
        }
        super::verify_policy::TaskPlan::WorkerCheckOnly => Ok(None),
        super::verify_policy::TaskPlan::Local(cmd) => {
            let (timeout_sec, max_rejections, max_stagnant_rejections) = match task.spec.verify.as_ref() {
                Some(VerifySpec::Obj(o)) => (
                    o.timeout_sec.unwrap_or(300),
                    o.max_rejections.unwrap_or(5),
                    o.max_stagnant_rejections.unwrap_or(3),
                ),
                _ => (300, 5, 3),
            };
            Ok(Some(TaskVerifyGate { cmd, timeout_sec, max_rejections, max_stagnant_rejections }))
        }
    }
}

/// Exec and ACP share the actual checkout, log and rejection accounting. Only
/// an ACP author has a live session in which a failed verification can be fixed.
pub(super) async fn run_task_verify_gate(
    core: &Arc<Core>,
    run: &Run,
    task: &Task,
    author: Option<Author<'_>>,
    attempt: &Attempt,
    delivery: Option<&Delivery>,
    cancel: watch::Receiver<bool>,
) -> Result<Option<String>, ApiErr> {
    let Some(plan) = task_verify_gate(run, task)? else {
        return Ok(None);
    };
    let cmd_str = plan.cmd.as_str();
    if cmd_str.trim().is_empty() {
        return Ok(None);
    }
    let timeout_sec = plan.timeout_sec;
    let max_rej = plan.max_rejections;
    let max_stag = plan.max_stagnant_rejections;

    core.drove
        .store
        .transition_task_if_live(&task.id, Some(&attempt.id), task.execution_version.unwrap_or(0), |t| {
            t.exec_phase = Some(TaskPhase::Verifying)
        })
        .ok_or_else(|| ApiErr::new(409, "stale_attempt", "Attempt changed before verification"))?;
    let next_n = attempt.verify_rejections.unwrap_or(0) + 1;
    let artifact_id = format!("verify-{}-{next_n}", attempt.id);
    let start = std::time::Instant::now();
    let checked =
        run_logged(core, run, checkout::Source::Task(delivery), cmd_str, timeout_sec, cancel, &artifact_id).await;
    let elapsed = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    core.drove.store.update_attempt(&attempt.id, |a| {
        a.verify_ms = Some(a.verify_ms.unwrap_or_default().saturating_add(elapsed));
    });
    let res = checked?.output;
    let verdict = crate::verify_quality::classify_verification(verification_snapshot(&res));
    if crate::verify_quality::blocks_automatic_code_repair(verdict) {
        return reject_filtered_zero(core, run, task, author, attempt, artifact_id, &res).await;
    }

    if res.success {
        let _ = core.drove.store.update_attempt(&attempt.id, |a| {
            a.verify_log_artifact_id = Some(artifact_id.clone());
        });
        return Ok(Some(artifact_id));
    }

    let prev_hash = attempt.last_verify_hash.as_deref();
    let next_stag =
        if prev_hash == Some(res.output_hash.as_str()) { attempt.stagnant_rejections.unwrap_or(0) + 1 } else { 1 };
    let tail = tail_lines(&res.combined_output, 1800);
    let _ = core.drove.store.update_attempt(&attempt.id, |a| {
        a.verify_rejections = Some(next_n);
        a.stagnant_rejections = Some(next_stag);
        a.last_verify_hash = Some(res.output_hash.clone());
        a.verify_log_artifact_id = Some(artifact_id.clone());
    });

    core.drove.store.append_daemon_event(NewDaemonEvent {
        run_id: Some(run.id.clone()),
        task_id: Some(task.id.clone()),
        attempt_id: Some(attempt.id.clone()),
        worker_id: author.as_ref().map(|a| a.worker.id.clone()),
        message_id: None,
        category: "verify".into(),
        kind: "task_verify".into(),
        status: "failed".into(),
        title: format!("Task `{}` verify failed (#{next_n})", task.key),
        detail: Some(tail.clone()),
        duration_ms: None,
        tokens: None,
        cost: None,
    });
    super::ai::spawn_verify_digest(core.clone(), run.id.clone(), attempt.id.clone(), cmd_str.to_string(), tail.clone());

    let msg = format!(
        "Verification failed (attempt {next_n}/{max_rej}, stagnant {next_stag}/{max_stag}): `{cmd_str}`\n{tail}"
    );
    let Some(Author { worker, cwd: work_cwd }) = author else {
        return Err(ApiErr::new(422, "verify_failed", format!("Exec verification failed: {cmd_str}\n{tail}")));
    };
    let max_item_id = core.drove.store.list_items(&worker.id, Some(&attempt.id), None, 64).last().map_or(0, |it| it.id);
    let baseline = core.drove.get_attempt_baseline(&attempt.id).unwrap_or_default();
    let sib = super::review_patch::concurrent_shared_cwd_sibling_files(&core.drove, worker, attempt);
    let cur_touched: Vec<String> =
        super::roles::diff_touched_paths(work_cwd, &baseline).into_iter().filter(|p| !sib.contains(p)).collect();
    core.drove.snapshot_attempt_patch_on_verify_fail(&attempt.id, max_item_id, cur_touched);
    let _ = core.drove.store.update_task(&task.id, |t| t.exec_phase = Some(TaskPhase::Rework));
    if next_n >= max_rej || next_stag >= max_stag {
        let _ = core.drove.store.update_attempt(&attempt.id, |a| {
            a.outcome = Some(Outcome::Failed);
            a.ended_at = Some(now_iso());
            a.failure = Some(AttemptFailure { kind: FailureKind::VerificationFailed, message: msg.clone() });
        });
        mark_worker_idle(core, &worker.id);
        super::fail_or_retry_task(core, &run.id, &task.id, &attempt.id, FailureKind::VerificationFailed, &msg, 0).await;
        return Err(ApiErr::new(422, "verify_failed_exhausted", msg));
    }

    let patch_path = super::review_patch::attempt_patch_path(&attempt.id);
    Err(ApiErr::new(
        422,
        "verify_failed",
        format!(
            "{msg}\n[PATCH REFRESH] If you edit files to fix this verification failure, re-export your updated diff (`h2 drove worker patch-export` or remote `git diff` into `{}`) before calling `drove_finish`.",
            patch_path.display()
        ),
    ))
}

pub(super) struct RunProof {
    pub log_id: String,
    pub tree: String,
    pub command_id: String,
}

pub(super) async fn run_level_verify_gate(
    core: &Arc<Core>,
    run: &Run,
    tasks: &[Task],
    cancel: watch::Receiver<bool>,
) -> Result<(Option<RunProof>, Option<Task>), ApiErr> {
    super::verify_policy::validate_completion(run, tasks)?;
    let Some(vspec) = &run.verify else {
        return Ok((None, None));
    };
    let (cmd_str, timeout_sec) = match vspec {
        VerifySpec::Cmd(s) => (s.as_str(), 300u64),
        VerifySpec::Obj(o) => (o.cmd.as_str(), o.timeout_sec.unwrap_or(300)),
    };
    if cmd_str.trim().is_empty() {
        return Ok((None, None));
    }

    let generation = super::coordinator::generation(run);
    let artifact_id = format!("verify-run-{}-{generation}", run.id);
    let checked =
        run_logged(core, run, checkout::Source::Run, cmd_str, timeout_sec, cancel.clone(), &artifact_id).await?;
    let res = checked.output;
    let command_id = sha256_hex(cmd_str.as_bytes());
    let verdict = crate::verify_quality::classify_verification(verification_snapshot(&res));
    if verdict == crate::verify_quality::VerifyVerdict::Passed {
        return Ok((Some(RunProof { log_id: artifact_id, tree: checked.tree, command_id }), None));
    }
    if crate::verify_quality::blocks_automatic_code_repair(verdict) {
        let detail = filtered_zero_detail(&res.combined_output);
        core.drove.store.finish_verification(run, Some(tasks), None, |r| {
            r.verified_at = None;
            r.finalization = Some(RunFinalization {
                state: "verify_failed".into(),
                generation,
                tree_sha: Some(checked.tree),
                verified_tree_sha: None,
                command_id: Some(command_id),
                repairs_used: run.finalization.as_ref().map(|f| f.repairs_used).unwrap_or(0),
                last_failure: Some(detail.clone()),
                log_artifact_id: Some(artifact_id),
            });
        })?;
        return Err(ApiErr::new(422, "run_verify_zero_tests", format!("Run verification rejected: {detail}")));
    }

    let tail = tail_lines(&res.combined_output, 1800);
    let used = run.finalization.as_ref().map(|f| f.repairs_used).unwrap_or(0);
    let auto = run.goal.as_ref().and_then(|g| g.auto_repair).unwrap_or(false);
    let max_repairs = run.goal.as_ref().and_then(|g| g.max_rounds).unwrap_or(2);

    if auto && used < max_repairs {
        // A run cancelled right after its verify finished never spawns a repair task.
        if *cancel.borrow() {
            return Err(ApiErr::new(409, "run_cancelled", "run was cancelled during completion"));
        }
        let next_repairs = used + 1;
        let mut key = format!("repair-r{next_repairs}");
        if tasks.iter().any(|t| t.key == key || t.key.starts_with(&format!("{key}#"))) {
            key = format!("{key}-{}", super::crypto::rand_id("auto"));
        }
        let mut repair_task = super::store::Store::prepare_task(super::store::CreateTaskInput {
            run_id: run.id.clone(),
            key,
            title: format!("Auto-repair run verify failure (round {next_repairs})"),
            phase: Some("repair".into()),
            spec: Spec {
                target: run.cwd.clone(),
                change: format!(
                    "The run-level verify command `{cmd_str}` failed during completion. \
                     Diagnose and fix the root cause shown below, then re-verify cleanly.\n\n{tail}"
                ),
                constraints: None,
                ownership: None,
                acceptance: format!("`{cmd_str}` passes cleanly"),
                verify: Some(VerifySpec::Cmd(cmd_str.to_string())),
                verify_mode: None,
            },
            tags: vec!["auto-repair".into()],
            files: Vec::new(),
            strict_files: None,
            deps: Vec::new(),
            output_schema: None,
            isolation: Isolation::None,
            timeout_sec: Some(timeout_sec),
            stall_warn_sec: None,
            stall_kill_sec: None,
            when: None,
            assign: Some(Assign { role: Some("coder".into()), ..Default::default() }),
            status: TaskStatus::Ready,
            result: None,
            kind: None,
            trigger_rule: None,
            context: None,
            exec: None,
            foreach_from: None,
            template: None,
            expanded_from: None,
            review: None,
            cache: None,
            cached_from: None,
            retry_on_worker_reported: None,
            fork_from: None,
            fork_mode: None,
            channels: Vec::new(),
            research_refs: Vec::new(),
        });
        core.drove.store.finish_verification(run, Some(tasks), Some(&mut repair_task), |r| {
            r.verified_at = None;
            r.finalization = Some(RunFinalization {
                state: "repairing".into(),
                generation,
                tree_sha: Some(checked.tree),
                verified_tree_sha: None,
                command_id: Some(command_id),
                repairs_used: next_repairs,
                last_failure: Some(tail.clone()),
                log_artifact_id: Some(artifact_id.clone()),
            });
        })?;
        core.drove.wake_scheduler();
        notify_coordinator(
            core,
            run,
            "auto_repair",
            "Run verify failed — auto-repair spawned",
            &format!("[drove] Run verify failed; auto-repair task `{}` dispatched", repair_task.key),
            Some(&repair_task.id),
            None,
            None,
            None,
        )
        .await;
        return Ok((None, Some(repair_task)));
    }

    core.drove.store.finish_verification(run, Some(tasks), None, |r| {
        r.verified_at = None;
        r.finalization = Some(RunFinalization {
            state: "verify_failed".into(),
            generation,
            tree_sha: Some(checked.tree),
            verified_tree_sha: None,
            command_id: Some(command_id),
            repairs_used: used,
            last_failure: Some(tail.clone()),
            log_artifact_id: Some(artifact_id.clone()),
        });
    })?;
    Err(ApiErr::new(422, "run_verify_failed", format!("Run verification failed: `{cmd_str}`\n{tail}")))
}

#[cfg(test)]
mod worker_check_tests {
    use super::*;
    use serde_json::json;

    fn report(status: WorkerCheckStatus, summary: &str) -> WorkerCheckReport {
        WorkerCheckReport { status, summary: summary.into() }
    }

    #[test]
    fn independent_mode_only_rejects_explicit_failures() {
        assert_eq!(evaluate_worker_check(VerifyMode::Independent, None), WorkerCheckDecision::Ok);
        assert_eq!(
            evaluate_worker_check(VerifyMode::Independent, Some(&report(WorkerCheckStatus::Passed, ""))),
            WorkerCheckDecision::Ok
        );
        assert_eq!(
            evaluate_worker_check(VerifyMode::Independent, Some(&report(WorkerCheckStatus::Skipped, "n/a"))),
            WorkerCheckDecision::Ok
        );
        match evaluate_worker_check(VerifyMode::Independent, Some(&report(WorkerCheckStatus::Failed, "cargo test"))) {
            WorkerCheckDecision::Failed(msg) => assert!(msg.contains("cargo test"), "{msg}"),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn required_modes_demand_explicit_passed_report_with_summary() {
        for mode in [VerifyMode::Worker, VerifyMode::Both] {
            match evaluate_worker_check(mode, None) {
                WorkerCheckDecision::Required(msg) => assert!(msg.contains("workerCheck"), "{msg}"),
                other => panic!("{mode:?}: expected Required, got {other:?}"),
            }
            assert!(matches!(
                evaluate_worker_check(mode, Some(&report(WorkerCheckStatus::Skipped, "no tests"))),
                WorkerCheckDecision::Required(_)
            ));
            assert!(matches!(
                evaluate_worker_check(mode, Some(&report(WorkerCheckStatus::Passed, "  "))),
                WorkerCheckDecision::Required(_)
            ));
            assert!(matches!(
                evaluate_worker_check(mode, Some(&report(WorkerCheckStatus::Failed, "red"))),
                WorkerCheckDecision::Failed(_)
            ));
            assert_eq!(
                evaluate_worker_check(mode, Some(&report(WorkerCheckStatus::Passed, "cargo test -p x: 12 passed"))),
                WorkerCheckDecision::Ok
            );
        }
    }

    #[test]
    fn parse_accepts_aliases_but_rejects_conflicts_and_garbage() {
        assert!(parse_worker_check(&json!({})).unwrap().is_none());
        assert!(parse_worker_check(&json!({"workerCheck": null})).unwrap().is_none());
        let via_camel = parse_worker_check(&json!({"workerCheck": {"status": "passed", "summary": " s "}})).unwrap();
        assert_eq!(via_camel, Some(report(WorkerCheckStatus::Passed, "s")));
        let via_snake = parse_worker_check(&json!({"worker_check": {"status": "skipped"}})).unwrap();
        assert_eq!(via_snake, Some(report(WorkerCheckStatus::Skipped, "")));
        let conflict = parse_worker_check(&json!({
            "workerCheck": {"status": "passed", "summary": "a"},
            "worker_check": {"status": "failed"}
        }));
        assert_eq!(conflict.unwrap_err().code, "invalid_worker_check");
        let bad = parse_worker_check(&json!({"workerCheck": {"status": "maybe"}}));
        assert_eq!(bad.unwrap_err().code, "invalid_worker_check");
        let shape = parse_worker_check(&json!({"workerCheck": "passed"}));
        assert_eq!(shape.unwrap_err().code, "invalid_worker_check");
    }

    #[test]
    fn spec_defaults_keep_independent_mode_and_treat_blank_verify_as_absent() {
        let mut spec = Spec {
            target: "t".into(),
            change: "c".into(),
            constraints: None,
            ownership: None,
            acceptance: "a".into(),
            verify: None,
            verify_mode: None,
        };
        assert_eq!(spec.verify_mode(), VerifyMode::Independent);
        assert!(spec.verify_cmd().is_none());
        spec.verify = Some(VerifySpec::Cmd("   ".into()));
        assert!(spec.verify_cmd().is_none(), "blank verify cmd must not count as a gate");
        spec.verify = Some(VerifySpec::Obj(VerifySpecObj {
            cmd: "cargo test".into(),
            timeout_sec: None,
            max_rejections: None,
            max_stagnant_rejections: None,
        }));
        assert_eq!(spec.verify_cmd(), Some("cargo test"));
        spec.verify_mode = Some(VerifyMode::Both);
        assert_eq!(spec.verify_mode(), VerifyMode::Both);
    }

    #[test]
    fn policy_local_gate_preserves_task_timeout_and_rejection_limits() {
        let full = "cargo test --all".to_string();
        let run: Run = serde_json::from_value(json!({
            "id": "run_1", "objective": "o", "cwd": "/tmp",
            "coordinator": {"host": "local", "hostSession": "t1", "generation": 1},
            "maxConcurrency": 2, "status": "active",
            "verify": full,
            "verifyPolicy": {
                "mode": "defer_to_run",
                "tasks": ["a", "b"],
                "localVerify": {"a": "test -f a"},
                "command": full
            },
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        let task = |key: &str, kind: Option<&str>, mode: Option<VerifyMode>| -> Task {
            serde_json::from_value(json!({
                "id": format!("tsk_{key}"), "runId": "run_1", "key": key, "title": key,
                "kind": kind,
                "spec": {
                    "target": key, "change": "c", "acceptance": "a",
                    "verify": {"cmd": full, "timeoutSec": 45, "maxRejections": 9, "maxStagnantRejections": 4},
                    "verifyMode": mode
                },
                "status": "ready", "failures": 0,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
            }))
            .unwrap()
        };
        let local = task_verify_gate(&run, &task("a", Some("exec"), None)).unwrap().unwrap();
        assert_eq!(local.cmd, "test -f a");
        assert_eq!(local.timeout_sec, 45);
        assert_eq!(local.max_rejections, 9);
        assert_eq!(local.max_stagnant_rejections, 4);
        assert!(task_verify_gate(&run, &task("b", None, Some(VerifyMode::Both))).unwrap().is_none());
    }
}
