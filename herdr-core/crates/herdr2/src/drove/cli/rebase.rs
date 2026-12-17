//! `h2 drove rebase TASK [--delegate]`.
use super::*;

#[derive(Args)]
pub struct RebaseArgs {
    /// Task key or ID.
    pub task: String,
    /// Run ID when using a task key.
    #[arg(long)]
    pub run: Option<String>,
    /// Exact pinned candidate. Omit to rebase the current pin.
    #[arg(long)]
    pub candidate: Option<String>,
    /// Leave a conflict paused in the isolated worktree and hand it back to a worker.
    #[arg(long)]
    pub delegate: bool,
    /// Target remote machine.
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
}

pub(super) fn run_rebase(paths: &Paths, args: RebaseArgs) -> Result<(Value, String), RpcError> {
    if std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
        return Err(RpcError::invalid_params("Only the coordinator can rebase a delivery"));
    }
    let tid = resolve_task_id(paths, args.on.as_deref(), args.run, &args.task, ResolveMode::Write)?;
    let res = proxy_call(
        paths,
        args.on.as_deref(),
        "POST",
        &format!("/api/tasks/{tid}/rebase"),
        "",
        Some(json!({"candidate": args.candidate, "delegate": args.delegate})),
    )?;
    Ok((res.clone(), summary(&res)))
}

fn summary(res: &Value) -> String {
    let status = res["status"].as_str().unwrap_or("unknown");
    match status {
        "up_to_date" => format!("up to date at {}", res["candidate"].as_str().unwrap_or("")),
        "rebased" => format!(
            "rebased {} -> {} (recovery {})",
            res["oldCandidate"].as_str().unwrap_or(""),
            res["newCandidate"].as_str().unwrap_or(""),
            res["recoveryRef"].as_str().unwrap_or("")
        ),
        "conflict" => {
            let files = res["conflictFiles"].as_array().map(|a| a.len()).unwrap_or(0);
            format!(
                "conflict ({files} files, delegated={}) recovery {}. {}",
                res["delegated"].as_bool().unwrap_or(false),
                res["recoveryRef"].as_str().unwrap_or(""),
                res["hint"].as_str().unwrap_or("")
            )
        }
        _ => status.to_string(),
    }
}

/// Extra HTTP fields travel in the RPC hint so `--json` can surface `preflight`.
pub(super) fn extra_hint(body: &Value) -> String {
    let Some(obj) = body.as_object() else { return String::new() };
    let extra: serde_json::Map<String, Value> =
        obj.iter().filter(|(k, _)| *k != "error" && *k != "message").map(|(k, v)| (k.clone(), v.clone())).collect();
    if extra.is_empty() { String::new() } else { Value::Object(extra).to_string() }
}

pub(super) fn error_json(err: &RpcError) -> Value {
    let mut body = json!({"error": {"kind": err.kind, "message": err.message, "hint": err.hint}});
    if let Ok(extra) = serde_json::from_str::<Value>(&err.hint)
        && let (Some(root), Some(obj)) = (body.as_object_mut(), extra.as_object())
    {
        for (k, v) in obj {
            root.insert(k.clone(), v.clone());
        }
    }
    body
}
