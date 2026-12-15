//! CLI handler for explicit coordinator takeover round-file revert (`h2 drove revert-round`).
use super::*;
use clap::Args;

/// Arguments for `h2 drove revert-round TASK`.
#[derive(Args)]
pub struct RevertRoundArgs {
    /// Task key or ID.
    pub task: String,
    /// Fencing token from the takeover result.
    #[arg(long)]
    pub token: String,
    /// Current author/exec attempt ID of the round to revert.
    #[arg(long, value_name = "ATTEMPT")]
    pub attempt: String,
    /// Exact repository-relative file to restore to the round start (repeatable).
    #[arg(long = "file", value_name = "PATH", action = clap::ArgAction::Append)]
    pub files: Vec<String>,
    /// Read-only preview; prints the expectedTree token required by apply.
    #[arg(long)]
    pub dry_run: bool,
    /// Confirmation token from --dry-run; required for apply.
    #[arg(long, value_name = "TOKEN")]
    pub expected_tree: Option<String>,
    /// Run ID for a task key.
    #[arg(long)]
    pub run: Option<String>,
    /// Target remote machine (`h2 machine ls`).
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
}

pub(super) fn run_revert_round(paths: &Paths, a: &RevertRoundArgs) -> Result<(Value, String), RpcError> {
    if std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
        return Err(RpcError::invalid_params("Only the coordinator can revert takeover round files"));
    }
    if a.files.is_empty() {
        return Err(RpcError::invalid_params("provide at least one exact --file PATH"));
    }
    if !a.dry_run && a.expected_tree.is_none() {
        return Err(RpcError::invalid_params("apply requires --expected-tree from h2 drove revert-round --dry-run"));
    }
    let tid = resolve_task_id(paths, a.on.as_deref(), a.run.clone(), &a.task, ResolveMode::Write)?;
    let mut body = json!({
        "token": a.token,
        "attempt": a.attempt,
        "files": a.files,
        "dryRun": a.dry_run,
    });
    if let Some(token) = a.expected_tree.as_deref() {
        body["expectedTree"] = json!(token);
    }
    let res = proxy_call(paths, a.on.as_deref(), "POST", &format!("/api/tasks/{tid}/revert-round"), "", Some(body))?;
    let paths_list = res["affectedPaths"]
        .as_array()
        .or_else(|| res["revertedPaths"].as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    let human = if res["dryRun"] == true {
        format!(
            "round revert preview for {tid} (attempt {})\nfiles: {}\nexpectedTree: {}\napply with: h2 drove revert-round {} --run <RUN> --token <TOKEN> --attempt {} --file <PATH>... --expected-tree {}",
            res["attemptId"].as_str().unwrap_or(""),
            paths_list,
            res["expectedTree"].as_str().unwrap_or(""),
            a.task,
            res["attemptId"].as_str().unwrap_or(""),
            res["expectedTree"].as_str().unwrap_or(""),
        )
    } else {
        format!(
            "reverted {} file(s) on {tid} to round start {}\nrecoveryRef: {}\nold candidate/evidence invalidated; next: h2 drove verify {} --run <RUN> --token <TOKEN>",
            res["revertedPaths"].as_array().map_or(0, Vec::len),
            res["roundBaseCommit"].as_str().unwrap_or(""),
            res["recoveryRef"].as_str().unwrap_or(""),
            a.task,
        )
    };
    Ok((res, human))
}
