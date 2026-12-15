//! CLI handlers for task inspection (`h2 drove inspect`), including the coordinator-only
//! incremental candidate reads (`--since-read` / `--record-read`).
use super::*;
use clap::Args;

/// Arguments for `h2 drove inspect TARGET`.
#[derive(Args)]
pub struct InspectArgs {
    /// Task key or ID.
    pub target: String,
    /// Show only what changed since your last acknowledged read of the frozen candidate.
    #[arg(long)]
    pub since_read: bool,
    /// Acknowledge the current frozen candidate as your latest read.
    #[arg(long)]
    pub record_read: bool,
    /// Exact pinned candidate commit, required with --record-read.
    #[arg(long)]
    pub candidate: Option<String>,
    /// Run ID for a task key.
    #[arg(long)]
    pub run: Option<String>,
    /// Number of recent transcript items to return (1..=200, default 30).
    #[arg(long, default_value_t = 30)]
    pub tail: usize,
    /// Target remote machine.
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
}

pub(super) fn run_inspect(paths: &Paths, a: &InspectArgs) -> Result<(Value, String), RpcError> {
    if a.record_read && a.since_read {
        return Err(RpcError::invalid_params("--record-read and --since-read are separate steps"));
    }
    if a.record_read && a.candidate.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(RpcError::invalid_params(
            "--record-read requires the exact pinned candidate from h2 drove diff TASK",
        ));
    }
    if a.candidate.is_some() && !a.record_read {
        return Err(RpcError::invalid_params("--candidate belongs to --record-read"));
    }
    if (a.record_read || a.since_read) && std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
        return Err(RpcError::invalid_params("Only the coordinator can read or acknowledge candidate increments"));
    }
    let tid = resolve_task_id(
        paths,
        a.on.as_deref(),
        a.run.clone(),
        &a.target,
        if a.record_read { ResolveMode::Write } else { ResolveMode::Read },
    )?;
    if a.record_read {
        let body = json!({"candidate": a.candidate});
        let res = proxy_call(paths, a.on.as_deref(), "POST", &format!("/api/tasks/{tid}/inspect-ack"), "", Some(body))?;
        let human = format!(
            "recorded read of {tid} at {} (candidate {})\nnext inspect --since-read shows only changes after this point",
            res["receipt"]["readAt"].as_str().unwrap_or(""),
            res["receipt"]["candidate"].as_str().unwrap_or(""),
        );
        return Ok((res, human));
    }
    if a.since_read {
        let res = proxy_call(paths, a.on.as_deref(), "POST", &format!("/api/tasks/{tid}/inspect-since"), "", None)?;
        let human = since_read_human(&res, &a.target);
        return Ok((res, human));
    }
    let query = format!("tail={}", a.tail.clamp(1, 200));
    let res = proxy_call(paths, a.on.as_deref(), "GET", &format!("/api/tasks/{tid}/inspect"), &query, None)?;
    let human = serde_json::to_string_pretty(&res).unwrap_or_else(|_| res.to_string());
    Ok((res, human))
}

fn since_read_human(res: &Value, target: &str) -> String {
    let mode = res["mode"].as_str().unwrap_or("full");
    let candidate = res["candidate"].as_str().unwrap_or("");
    let mut out = match mode {
        "unchanged" => format!(
            "inspect {}: unchanged since your last read (candidate {candidate})",
            res["taskId"].as_str().unwrap_or("")
        ),
        "delta" => format!(
            "inspect {}: changed since your last read (candidate {candidate})",
            res["taskId"].as_str().unwrap_or("")
        ),
        _ => format!(
            "inspect {}: full patch ({})",
            res["taskId"].as_str().unwrap_or(""),
            res["reason"].as_str().unwrap_or(mode)
        ),
    };
    if mode != "unchanged" {
        if let Some(patch) = res["patch"].as_str().filter(|p| !p.is_empty()) {
            out.push('\n');
            out.push_str(patch);
        }
        if !candidate.is_empty() {
            out.push_str(&format!(
                "\nacknowledge this read with: h2 drove inspect {target} --record-read --candidate {candidate}"
            ));
        }
    }
    out
}
