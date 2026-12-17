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

/// Human mode must not dump the JSON payload from [`extra_hint`]. `--json` keeps that payload.
pub(super) fn human_hint(hint: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(hint) else {
        return hint.to_string();
    };
    let Some(obj) = value.as_object() else {
        return hint.to_string();
    };
    if let Some(line) = preflight_hint(obj) {
        return line;
    }
    let files = names(obj.get("files"));
    if !files.is_empty() {
        return format!("files: {}", files.join(", "));
    }
    if obj.is_empty() {
        return String::new();
    }
    format!("extra: {}", obj.keys().cloned().collect::<Vec<_>>().join(", "))
}

fn names(value: Option<&Value>) -> Vec<&str> {
    value.and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).collect()).unwrap_or_default()
}

fn preflight_hint(obj: &serde_json::Map<String, Value>) -> Option<String> {
    let pre = obj.get("preflight")?.as_object()?;
    let ahead = pre.get("aheadCommits").and_then(Value::as_array).map(|items| items.len()).unwrap_or(0);
    let conflicts = names(pre.get("conflictFiles"));
    let listed = if conflicts.is_empty() { names(obj.get("files")) } else { conflicts.clone() };
    let mut line = format!("preflight: {ahead} ahead commit(s), {} conflict(s)", conflicts.len());
    if !listed.is_empty() {
        line.push_str(": ");
        line.push_str(&listed.join(", "));
    }
    Some(line)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_hint_formats_preflight_and_leaves_prose() {
        let hint = json!({
            "files": ["f.txt"],
            "preflight": {
                "aheadCommits": [{"sha": "abc", "subject": "main"}],
                "conflictFiles": ["f.txt", "g.txt"],
                "cleanMergeable": false
            }
        })
        .to_string();
        assert_eq!(human_hint(&hint), "preflight: 1 ahead commit(s), 2 conflict(s): f.txt, g.txt");
        assert_eq!(human_hint("see `drove --help`"), "see `drove --help`");
        assert_eq!(human_hint(&json!({"files": ["a.txt"]}).to_string()), "files: a.txt");
        assert_eq!(human_hint(""), "");
        assert!(!human_hint(&hint).contains("aheadCommits"));
    }

    #[test]
    fn error_json_keeps_the_structured_hint() {
        let hint = json!({"preflight": {"aheadCommits": [], "conflictFiles": ["f.txt"]}}).to_string();
        let err = RpcError::new("manual_required", "stale base", &hint);
        let body = error_json(&err);
        assert_eq!(body["error"]["hint"], hint);
        assert_eq!(body["preflight"]["conflictFiles"][0], "f.txt");
    }
}
