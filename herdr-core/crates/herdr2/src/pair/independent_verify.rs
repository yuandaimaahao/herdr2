//! Core-executed, environment-sanitized independent verification.
//!
//! Runs the dispatch's `verify_cmd` inside the worker's isolated checkout before review.
//! Internal Herdr2/terminal identity variables are removed, output is bounded and a timeout
//! kills the whole process group. The worktree is re-checked for drift immediately afterwards
//! so a verification command can never smuggle unverified mutations into a pending candidate.

use super::verify::head_and_tail_truncate_utf8;
use super::*;
use std::ffi::OsString;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

const MAX_VERIFY_OUTPUT_BYTES: usize = 32 * 1024;
const DEFAULT_VERIFY_TIMEOUT_SECS: f64 = 300.0;
const TIMEOUT_ENV: &str = "H2_PAIR_VERIFY_TIMEOUT_SECS";

const SCRUBBED_ENV: &[&str] = &[
    "H2_PAIR_ROLE",
    "H2_PAIR_MAIN",
    "H2_PAIR_DISPATCH_ID",
    "H2_PAIR_RECEIPT_KEY",
    "H2_TERMINAL_ID",
    "H2_TERMINAL_SOCKET",
    "H2_AGENT_ID",
    "H2_SESSION",
    "H2_SCOPE",
    "H2_BIN",
];

/// Outcome of the independent verification gate in `finalize`.
#[derive(Default)]
pub(super) struct Gate {
    /// Result recorded on the dispatch (`None` when the gate did not execute a command).
    pub verify: Option<PairVerifyResult>,
    /// True when the dispatch must settle as `verify_failed`.
    pub failed: bool,
    /// Post-verify worktree drift; settles as `workspace_changed`.
    pub drift: Option<String>,
    /// Failure line appended to the dispatch summary.
    pub summary: Option<String>,
}

/// Evaluates the verification gate. `settled_clean` is false for interrupted, paused, drifted
/// or evidence-incomplete attempts; those never execute the command.
pub(super) async fn gate(
    ctx: &DispatchFinalizeCtx,
    candidate: Option<&crate::worktree::Candidate>,
    settled_clean: bool,
    worker_check: Option<&PairWorkerCheck>,
) -> Gate {
    if ctx.verify_mode == PairVerifyMode::Worker || !settled_clean {
        return Gate::default();
    }
    if ctx.verify_mode == PairVerifyMode::Both && !worker_check.is_some_and(|c| c.status == PairCheckStatus::Passed) {
        return Gate {
            failed: true,
            summary: Some(
                "verify_failed (verify mode: both): workerCheck must be reported as passed before independent verification; missing, skipped or failed workerCheck is rejected".into(),
            ),
            ..Default::default()
        };
    }
    let cmd = ctx.verify_cmd.as_deref().map(str::trim).unwrap_or("");
    if cmd.is_empty() {
        let verify = error_result(
            cmd,
            verified_commit(ctx, candidate),
            "environment_error",
            "verify mode requires a non-empty --verify command".into(),
        );
        let summary = failure_summary(&verify);
        return Gate { verify: Some(verify), failed: true, drift: None, summary };
    }
    let mut verify = execute(ctx, candidate, cmd).await;
    let mut drift = isolation::check_drift(ctx.isolation.as_ref(), candidate).await;
    if drift.is_some() {
        verify.ok = false;
        verify.reason = Some("workspace_changed".into());
        verify.changed_files = changed_files_after_verify(ctx, candidate).await;
        drift = Some(format!("{}; independent verify_cmd modified the isolated worktree", drift.unwrap_or_default()));
    }
    let failed = !verify.ok && drift.is_none();
    let summary = if failed { failure_summary(&verify) } else { None };
    Gate { verify: Some(verify), failed, drift, summary }
}

fn verified_commit(ctx: &DispatchFinalizeCtx, candidate: Option<&crate::worktree::Candidate>) -> Option<String> {
    candidate.map(|c| c.commit.clone()).or_else(|| ctx.isolation.as_ref().map(|i| i.base_commit.clone()))
}

fn failure_summary(verify: &PairVerifyResult) -> Option<String> {
    if verify.ok {
        return None;
    }
    let reason = verify.reason.as_deref().unwrap_or("failed");
    let exit = verify.exit_code.map(|code| format!(", exit {code}")).unwrap_or_default();
    let (cmd, _) = truncate_utf8(&verify.cmd, 160);
    Some(format!("verify_failed (independent verify: {reason}{exit}): `{cmd}`"))
}

/// Task-branch delivery requires a complete, matching reported head SHA; Core never merges on trust.
pub(super) fn head_receipt_failure(
    iso: Option<&isolation::IsolationCtx>,
    candidate: Option<&crate::worktree::Candidate>,
    interrupted: bool,
    reported_head: Option<&str>,
) -> Option<String> {
    let (Some(iso), Some(cand)) = (iso, candidate) else { return None };
    if interrupted || iso.task_branch.is_none() {
        return None;
    }
    match reported_head {
        Some(reported) if reported == cand.commit => None,
        Some(reported) => {
            Some(format!("reported head SHA {reported} does not match the verified task-branch HEAD {}", cand.commit))
        }
        None => Some(format!(
            "completion receipt lacks the task-branch head SHA (expected {}); the worker must resend the <pair-result> line with a matching \"head\"",
            cand.commit
        )),
    }
}

fn verify_timeout() -> Duration {
    std::env::var(TIMEOUT_ENV)
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(Duration::from_secs_f64)
        .unwrap_or_else(|| Duration::from_secs_f64(DEFAULT_VERIFY_TIMEOUT_SECS))
}

/// True for internal Herdr2 identity/credential variables that must never leak to verify_cmd.
fn scrub_env(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    SCRUBBED_ENV.contains(&upper.as_str()) || upper.starts_with("H2_PAIR_") || upper.starts_with("H2_TERMINAL_")
}

fn clean_env() -> Vec<(OsString, OsString)> {
    std::env::vars_os().filter(|(k, _)| !scrub_env(&k.to_string_lossy())).collect()
}

fn error_result(cmd: &str, verified_commit: Option<String>, reason: &str, output: String) -> PairVerifyResult {
    PairVerifyResult {
        verified_commit,
        reason: Some(reason.into()),
        cmd: cmd.to_string(),
        ok: false,
        output,
        duration_ms: 0,
        ..Default::default()
    }
}

async fn execute(
    ctx: &DispatchFinalizeCtx,
    candidate: Option<&crate::worktree::Candidate>,
    cmd: &str,
) -> PairVerifyResult {
    let verified = verified_commit(ctx, candidate);
    let Some(iso) = ctx.isolation.as_ref() else {
        return error_result(
            cmd,
            verified,
            "environment_error",
            "no isolated local checkout is available for independent verification".into(),
        );
    };
    let cwd =
        if iso.exec_subdir.is_empty() { iso.worktree_dir.clone() } else { iso.worktree_dir.join(&iso.exec_subdir) };
    if !cwd.is_dir() {
        return error_result(
            cmd,
            verified,
            "environment_error",
            format!("isolated checkout directory {} is unavailable", cwd.display()),
        );
    }
    let timeout = verify_timeout();
    let started = Instant::now();
    let mut command = crate::platform::shell_command(cmd);
    command
        .current_dir(&cwd)
        .env_clear()
        .envs(clean_env())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::platform::exec_group(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            return error_result(cmd, verified, "environment_error", format!("failed to start verify_cmd: {e}"));
        }
    };
    let group = match crate::platform::ExecGroup::new(&child) {
        Ok(group) => group,
        Err(e) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return error_result(cmd, verified, "environment_error", format!("failed to contain verify_cmd: {e}"));
        }
    };
    let out_buf = Arc::new(Mutex::new(Vec::new()));
    let err_buf = Arc::new(Mutex::new(Vec::new()));
    let out_cut = Arc::new(AtomicBool::new(false));
    let err_cut = Arc::new(AtomicBool::new(false));
    let mut out_task = child.stdout.take().map(|pipe| tokio::spawn(pump(pipe, out_buf.clone(), out_cut.clone())));
    let mut err_task = child.stderr.take().map(|pipe| tokio::spawn(pump(pipe, err_buf.clone(), err_cut.clone())));
    let (status, timed_out) = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(result) => (result.ok(), false),
        Err(_) => {
            group.kill();
            (child.wait().await.ok(), true)
        }
    };
    let drain = async {
        if let Some(task) = out_task.as_mut() {
            let _ = task.await;
        }
        if let Some(task) = err_task.as_mut() {
            let _ = task.await;
        }
    };
    if tokio::time::timeout(Duration::from_secs(2), drain).await.is_err() {
        for task in [out_task.as_ref(), err_task.as_ref()].into_iter().flatten() {
            task.abort();
        }
    }
    let duration_ms = started.elapsed().as_millis() as u64;
    let stdout = crate::platform::decode_process_output(&out_buf.lock().unwrap_or_else(|p| p.into_inner()));
    let stderr = crate::platform::decode_process_output(&err_buf.lock().unwrap_or_else(|p| p.into_inner()));
    let mut combined = String::new();
    if !stdout.is_empty() {
        combined.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    if timed_out {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&format!("verification timed out after {}s", timeout.as_secs_f64()));
    }
    let (output, combined_cut) = head_and_tail_truncate_utf8(&combined, MAX_VERIFY_OUTPUT_BYTES);
    let ok = !timed_out && status.as_ref().is_some_and(|s| s.success());
    let reason = if timed_out {
        "timeout"
    } else if ok {
        "passed"
    } else {
        "failed"
    };
    PairVerifyResult {
        verified_commit: verified,
        reason: Some(reason.into()),
        changed_files: Vec::new(),
        cmd: cmd.to_string(),
        exit_code: if timed_out { None } else { status.as_ref().and_then(|s| s.code()) },
        ok,
        output,
        truncated: out_cut.load(AtomicOrdering::SeqCst) || err_cut.load(AtomicOrdering::SeqCst) || combined_cut,
        duration_ms,
        ..Default::default()
    }
}

async fn pump(mut pipe: impl AsyncReadExt + Unpin, dst: Arc<Mutex<Vec<u8>>>, cut: Arc<AtomicBool>) {
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut guard = dst.lock().unwrap_or_else(|p| p.into_inner());
                let room = MAX_VERIFY_OUTPUT_BYTES.saturating_sub(guard.len());
                if n > room {
                    cut.store(true, AtomicOrdering::SeqCst);
                }
                guard.extend_from_slice(&buf[..n.min(room)]);
            }
        }
    }
}

async fn changed_files_after_verify(
    ctx: &DispatchFinalizeCtx,
    candidate: Option<&crate::worktree::Candidate>,
) -> Vec<String> {
    let Some(iso) = ctx.isolation.clone() else { return Vec::new() };
    let cand = candidate.cloned();
    tokio::task::spawn_blocking(move || {
        if iso.multi_repo_manifest.is_some() || provider::managed(&iso.worktree_dir) {
            return Vec::new();
        }
        if let Some(c) = cand.as_ref() {
            if c.provider_repos.is_empty()
                && c.multi_repo.is_none()
                && let Ok(report) = crate::worktree::check_drift(&iso.worktree_dir, c)
            {
                let mut files = Vec::new();
                files.extend(report.added);
                files.extend(report.modified);
                files.extend(report.deleted);
                files.sort();
                files.dedup();
                return files;
            }
            return Vec::new();
        }
        if let Ok((tree, _)) = crate::worktree::pin_tree(&iso.worktree_dir, &iso.base_commit)
            && let Ok(files) = crate::worktree::changed_files_between(&iso.worktree_dir, &iso.base_commit, &tree)
        {
            return files.into_iter().map(|f| f.path).collect();
        }
        Vec::new()
    })
    .await
    .unwrap_or_default()
}
