//! CLI handler for `h2 drove rollback` including the non-mutating `--dry-run` preview.
use super::*;

/// Arguments for `h2 drove rollback TASK`.
#[derive(Args)]
pub struct RollbackArgs {
    /// Task key or ID.
    pub task: String,
    /// Run ID for a task key.
    #[arg(long)]
    pub run: Option<String>,
    /// Target remote machine.
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
    /// Exact candidate commit or provider digest from h2 drove diff TASK (required unless --dry-run).
    #[arg(long)]
    pub candidate: Option<String>,
    /// Preview the discard or revert without mutating tasks, refs, worktrees, the owner checkout or the index.
    #[arg(long)]
    pub dry_run: bool,
    /// Fingerprint token from a --dry-run preview; the rollback refuses to run if the checkout, task, run or downstream state drifted.
    #[arg(long = "expected-tree", value_name = "TOKEN")]
    pub expected_tree: Option<String>,
}

pub(super) fn run_rollback(
    paths: &Paths,
    task: String,
    run: Option<String>,
    on: Option<String>,
    candidate: Option<String>,
    dry_run: bool,
    expected_tree: Option<String>,
) -> Result<(Value, String), RpcError> {
    if std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
        return Err(RpcError::invalid_params("Only the coordinator can manage task deliveries"));
    }
    if !dry_run && candidate.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(RpcError::invalid_params(
            "rollback execution requires the exact --candidate from h2 drove diff TASK (only --dry-run may omit it)",
        ));
    }
    let tid = resolve_task_id(paths, on.as_deref(), run, &task, ResolveMode::Write)?;
    let res = proxy_call(
        paths,
        on.as_deref(),
        "POST",
        &format!("/api/tasks/{tid}/rollback"),
        "",
        Some(json!({"candidate": candidate, "dryRun": dry_run, "expectedTree": expected_tree})),
    )?;
    let human = if dry_run {
        let mode = res["mode"].as_str().unwrap_or("unknown");
        let tree = res["expectedTree"].as_str().unwrap_or("-");
        let paths_list: Vec<&str> =
            res["affectedPaths"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let invalidate: Vec<&str> =
            res["wouldInvalidate"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let blockers: Vec<&str> =
            res["blockers"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let mut out = format!("dry-run {mode} {tid}: {}", res["summary"].as_str().unwrap_or(""));
        if !paths_list.is_empty() {
            out.push_str(&format!("\npaths: {}", paths_list.join(", ")));
        }
        out.push_str(&format!("\nexpectedTree: {tree}"));
        if !invalidate.is_empty() {
            out.push_str(&format!("\nwould invalidate: {}", invalidate.join(", ")));
        }
        if !blockers.is_empty() {
            out.push_str(&format!("\nblockers: {}", blockers.join("; ")));
        }
        if blockers.is_empty() && !tree.is_empty() && tree != "-" {
            out.push_str(&format!(
                "\nconfirm with: h2 drove rollback {tid} --candidate {} --expected-tree {tree}",
                res["candidate"].as_str().unwrap_or("")
            ));
        }
        out
    } else {
        let outcome = if res["delivery"]["landed"]["worktreeApplied"] == true || res["worktreeReverted"] == true {
            "undid working-tree changes, HEAD and index unchanged"
        } else {
            res["delivery"]["landed"]["landedCommit"].as_str().or_else(|| res["revertCommit"].as_str()).unwrap_or("")
        };
        let mut out = format!("rollback {tid} {outcome}");
        if let Some(keys) = res["invalidated"].as_array().filter(|keys| !keys.is_empty()) {
            out.push_str(&format!(
                "  invalidated={}",
                keys.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")
            ));
        }
        out
    };
    Ok((res, human))
}
