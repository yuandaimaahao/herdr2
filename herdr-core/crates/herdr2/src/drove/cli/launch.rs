//! Short-form run launchers.
use super::*;

#[derive(Args)]
pub struct QuickArgs {
    prompt: String,
    #[arg(long, default_value = "coder")]
    role: String,
    #[arg(long)]
    cwd: Option<String>,
    #[arg(long)]
    verify: Option<String>,
    #[arg(long)]
    worktree: bool,
    /// Warm-fork initial context from `coordinator`.
    #[arg(long, value_name = "SOURCE")]
    fork_from: Option<String>,
    #[arg(long)]
    wait: bool,
    #[arg(long, value_name = "MACHINE")]
    on: Option<String>,
}
pub(super) fn quick(paths: &Paths, args: QuickArgs) -> Result<(Value, String), RpcError> {
    let QuickArgs { prompt, role, cwd, verify, worktree, fork_from, wait, on } = args;
    let cwd_resolved =
        cwd.unwrap_or_else(|| std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| ".".into()));
    let mut one_task = json!({
        "key": "task",
        "title": prompt.chars().take(60).collect::<String>(),
        "spec": {
            "target": "workspace",
            "change": prompt,
            "acceptance": "Complete task cleanly",
            "verify": verify,
        },
        "assign": { "role": role },
        "isolation": if worktree { "worktree" } else { "none" },
    });
    if let Some(fk) = fork_from {
        one_task["forkFrom"] = Value::String(fk);
    }
    let mut run_body = json!({
        "hostSession": default_host_session(None),
        "objective": prompt,
        "cwd": cwd_resolved,
        "maxConcurrency": 2,
    });
    if let Some(v) = &verify {
        run_body["verify"] = Value::String(v.clone());
    }
    run_body["tasks"] = json!([one_task]);
    let out = proxy_call(paths, on.as_deref(), "POST", "/api/plans", "", Some(run_body))?;
    let run_id = out["run"]["id"].as_str().ok_or_else(|| RpcError::internal("missing quick run ID"))?.to_string();
    if on.is_none() {
        save_current_run(paths, &run_id);
    }
    if wait {
        let waited = wait_loop(paths, on.as_deref(), &run_id, 600, 0, true, false)?;
        return Ok((waited.clone(), format_wait_human(&run_id, &waited)));
    }
    let mut human = format!("started quick run {run_id}");
    if let Some(w) = out["worktreeWarning"].as_str() {
        human.push_str(&format!("\n{w}"));
    }
    Ok((out, human))
}

#[derive(Args)]
pub struct ExploreArgs {
    /// One quoted question per independent researcher.
    #[arg(required=true,num_args=1..=8,value_name="TOPIC")]
    topics: Vec<String>,
    /// Repository on the target machine.
    #[arg(long)]
    cwd: Option<String>,
    #[arg(long,default_value_t=4,value_parser=clap::value_parser!(u32).range(1..=8))]
    max_concurrency: u32,
    /// Opt in to reusing an idle healthy read-only researcher within this explore Run (default starts fresh restricted ACP sessions).
    #[arg(long)]
    reuse_researcher: bool,
    /// Wait for results or a coordinator decision.
    #[arg(long)]
    wait: bool,
    /// Maximum wait in seconds.
    #[arg(long,requires="wait",value_parser=clap::value_parser!(u64).range(1..=86400))]
    timeout: Option<u64>,
    /// Target remote machine.
    #[arg(long)]
    on: Option<String>,
}

pub(super) fn explore(paths: &Paths, args: ExploreArgs) -> Result<(Value, String), RpcError> {
    let machine = args.on.as_deref();
    let cwd = match args.cwd {
        Some(dir) => dir,
        None if machine.is_some() => {
            return Err(RpcError::invalid_params("Specify the target directory with --cwd when using --on"));
        }
        None => std::env::current_dir().map_err(|e| RpcError::internal(e.to_string()))?.display().to_string(),
    };
    let body = json!({"hostSession":default_host_session(None),"cwd":cwd,"topics":args.topics,"maxConcurrency":args.max_concurrency,"reuseResearcher":args.reuse_researcher});
    let created = proxy_call(paths, machine, "POST", "/api/explore", "", Some(body))?;
    let id = created["run"]["id"].as_str().ok_or_else(|| RpcError::internal("Missing exploration Run ID"))?;
    if machine.is_none() {
        save_current_run(paths, id);
    }
    let waited;
    let snapshot = if args.wait {
        waited = wait_loop(paths, machine, id, args.timeout.unwrap_or(600), 0, false, false)?;
        &waited
    } else {
        &created
    };
    let results: Vec<_> = snapshot["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            json!({
                "key": t["key"], "title": t["title"], "status": t["status"],
                "summary": t["result"]["summary"], "data": t["result"]["data"]
            })
        })
        .collect();
    let out = json!({
        "runId": id, "settled": snapshot["settled"].as_bool().unwrap_or(false),
        "timedOut": snapshot["timedOut"].as_bool().unwrap_or(false),
        "needsAttention": snapshot["needsAttention"].as_bool().unwrap_or(false),
        "pending": snapshot["messages"].as_array().map_or(0,Vec::len),
        "reuseResearcher": created["run"]["reuseResearcher"].as_bool().unwrap_or(false),
        "tasks": results
    });
    let text = serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string());
    Ok((out, text))
}
