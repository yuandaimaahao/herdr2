//! CLI handlers for coordinator task takeover and verification (`h2 drove takeover/verify`).
use super::*;
use clap::Args;

/// Arguments for `h2 drove takeover TASK`.
#[derive(Args)]
pub struct TakeoverArgs {
    /// Task key or ID.
    pub task: String,
    /// Release an existing hold and restore the pre-takeover state (edits are kept).
    #[arg(long)]
    pub release: bool,
    /// Fencing token from the takeover result (required with --release).
    #[arg(long)]
    pub token: Option<String>,
    /// Exact pinned candidate commit, required when taking over a pending candidate.
    #[arg(long)]
    pub candidate: Option<String>,
    /// Run ID for a task key.
    #[arg(long)]
    pub run: Option<String>,
    /// Target remote machine.
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
}

/// Arguments for `h2 drove verify TASK`.
#[derive(Args)]
pub struct VerifyArgs {
    /// Task key or ID.
    pub task: String,
    /// Fencing token from the takeover result.
    #[arg(long)]
    pub token: String,
    /// Optional completion summary recorded on the verification attempt.
    #[arg(long)]
    pub summary: Option<String>,
    /// Optional JSON matching the task outputSchema.
    #[arg(long)]
    pub data: Option<String>,
    /// Self-reported check verdict; required when the task's verifyMode is `worker` or `both`.
    #[arg(long)]
    pub check_status: Option<String>,
    /// Commands run and their outcomes for the self-reported check (required when status is passed).
    #[arg(long)]
    pub check_summary: Option<String>,
    /// Run ID for a task key.
    #[arg(long)]
    pub run: Option<String>,
    /// Target remote machine.
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
}

pub(super) fn run_takeover(
    paths: &Paths,
    task: &str,
    release: bool,
    token: Option<String>,
    candidate: Option<String>,
    run: Option<String>,
    on: Option<String>,
) -> Result<(Value, String), RpcError> {
    if std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
        return Err(RpcError::invalid_params("Only the coordinator can manage task takeovers"));
    }
    if release && token.is_none() {
        return Err(RpcError::invalid_params("--release requires the fencing token from the takeover result"));
    }
    let tid = resolve_task_id(paths, on.as_deref(), run, task, ResolveMode::Write)?;
    let body = json!({"release": release, "token": token, "candidate": candidate});
    let res = proxy_call(paths, on.as_deref(), "POST", &format!("/api/tasks/{tid}/takeover"), "", Some(body))?;
    let human = if release {
        format!("released {tid}; pre-takeover state restored, retained edits kept")
    } else {
        format!(
            "took over {tid}\nworktree: {}\nverifyCmd: {}\ntoken: {}\nedit the checkout, then: h2 drove verify {task} --run <RUN> --token {}\nexit safely with: h2 drove takeover {task} --release --run <RUN> --token {}",
            res["takeover"]["worktree"].as_str().unwrap_or(""),
            res["takeover"]["verifyCmd"].as_str().unwrap_or("(none)"),
            res["takeover"]["token"].as_str().unwrap_or(""),
            res["takeover"]["token"].as_str().unwrap_or(""),
            res["takeover"]["token"].as_str().unwrap_or(""),
        )
    };
    Ok((res, human))
}

pub(super) fn run_verify(paths: &Paths, a: &VerifyArgs) -> Result<(Value, String), RpcError> {
    let VerifyArgs { task, token, summary, data, check_status, check_summary, run, on } = a;
    if std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
        return Err(RpcError::invalid_params("Only the coordinator can verify a held task"));
    }
    let parsed_data = data
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(serde_json::from_str::<Value>)
        .transpose()
        .map_err(|e| RpcError::invalid_params(format!("--data must be valid JSON: {e}")))?;
    let worker_check = if check_status.is_some() || check_summary.is_some() {
        let status = check_status.clone().unwrap_or_default();
        if !matches!(status.as_str(), "passed" | "failed" | "skipped") {
            return Err(RpcError::invalid_params(format!(
                "--check-status must be passed, failed or skipped (got {status:?})"
            )));
        }
        Some(json!({"status": status, "summary": check_summary.clone().unwrap_or_default()}))
    } else {
        None
    };
    let tid = resolve_task_id(paths, on.as_deref(), run.clone(), task, ResolveMode::Write)?;
    let res = proxy_call(
        paths,
        on.as_deref(),
        "POST",
        &format!("/api/tasks/{tid}/verify"),
        "",
        Some(json!({"token": token, "summary": summary, "data": parsed_data, "workerCheck": worker_check})),
    )?;
    let candidate = res["candidate"].as_str().unwrap_or("");
    let human = if res["awaitingApproval"] == true {
        format!(
            "verified {tid}; frozen candidate {candidate}\ninspect: h2 drove diff {task} --run <RUN>\napprove: h2 drove merge {task} --run <RUN> --candidate {candidate}"
        )
    } else {
        format!("verified {tid}; no remaining local changes")
    };
    Ok((res, human))
}
