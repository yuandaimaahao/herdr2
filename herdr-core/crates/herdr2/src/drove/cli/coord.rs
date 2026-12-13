use super::*;
pub(super) fn format_wait_human(run_id: &str, res: &Value) -> String {
    let settled = res["settled"].as_bool().unwrap_or(false);
    let timed_out = res["timedOut"].as_bool().unwrap_or(false);
    let needs_attention = res["needsAttention"].as_bool().unwrap_or(false);
    let msgs = res["messages"].as_array().map(|a| a.len()).unwrap_or(0);
    let mut parts = vec![
        format!("settled={settled}"),
        format!("timedOut={timed_out}"),
        format!("needsAttention={needs_attention}"),
        format!("messages={msgs}"),
    ];
    for action in res["nextActions"].as_array().into_iter().flatten() {
        let kind = action["kind"].as_str().unwrap_or("unknown");
        let id = action["taskId"].as_str().or_else(|| action["messageId"].as_str()).unwrap_or(run_id);
        parts.push(format!("next={kind}({id})"));
    }
    let awaiting = res["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["status"] == "awaiting_approval" && t["execPhase"] != "integrating");
    if matches!(res["run"]["goal"]["batchApproval"].as_str(), Some("low" | "medium"))
        && awaiting.clone().next().is_some()
    {
        parts.push(format!("review h2 drove candidates {run_id}, then h2 drove approve {run_id} --file reviewed.json for explicitly selected eligible items"));
    }
    for task in awaiting {
        let id = task["id"].as_str().unwrap_or("?");
        if task["delivery"]["integrationInterrupted"] == true {
            parts.push(format!(
                "interrupted integration: check HEAD, working files and h2 drove diff {id} before any further action"
            ));
            continue;
        }
        parts.push(format!("awaiting_approval (h2 drove diff {id}, then pass --candidate <reviewed-id> to merge, merged --commit <sha>, reject or rollback)"));
    }
    if let Some(newly) = res["newlyCompleted"].as_array().filter(|a| !a.is_empty()) {
        let keys: Vec<&str> = newly.iter().filter_map(Value::as_str).collect();
        parts.push(format!("newlyCompleted=[{}]", keys.join(",")));
    }
    if let Some(verdicts) = res["reviewVerdicts"].as_array().filter(|a| !a.is_empty()) {
        let items: Vec<String> = verdicts
            .iter()
            .map(|v| format!("{}:{}", v["taskKey"].as_str().unwrap_or("?"), v["verdict"].as_str().unwrap_or("?")))
            .collect();
        parts.push(format!("reviewVerdicts=[{}]", items.join(",")));
    }
    if let Some(circuits) = res["reviewCircuits"].as_array().filter(|a| !a.is_empty()) {
        let items: Vec<String> = circuits
            .iter()
            .map(|c| {
                format!(
                    "{}:{}(r{}/{})",
                    c["taskKey"].as_str().unwrap_or("?"),
                    c["stage"].as_str().unwrap_or("?"),
                    c["reviewRounds"].as_u64().unwrap_or(0),
                    c["maxNormalRounds"].as_u64().unwrap_or(2),
                )
            })
            .collect();
        parts.push(format!("reviewCircuits=[{}]", items.join(",")));
    }
    if let Some(hl) = res["run"]["briefing"]["headline"].as_str().filter(|s| !s.is_empty()) {
        parts.push(format!("headline={hl:?}"));
    }
    format!("run {run_id}: {}", parts.join(" "))
}

pub(super) fn wait_loop(
    paths: &Paths,
    on: Option<&str>,
    run_id: &str,
    timeout_sec: u64,
    since_seq: u64,
    compact: bool,
    on_task_done: bool,
) -> Result<Value, RpcError> {
    let known_done = if on_task_done {
        proxy_call(paths, on, "GET", &format!("/api/runs/{run_id}"), "", None).ok().and_then(|snap| {
            snap["tasks"].as_array().map(|arr| {
                arr.iter()
                    .filter(|t| {
                        t["template"] != true
                            && matches!(t["status"].as_str(), Some("succeeded" | "failed" | "skipped" | "cancelled"))
                    })
                    .filter_map(|t| t["id"].as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            })
        })
    } else {
        None
    };

    let deadline = Instant::now() + Duration::from_secs(timeout_sec.max(1));
    let mut disconnected_since: Option<Instant> = None;
    let mut backoff_ms: u64 = 250;
    loop {
        let remain = deadline.saturating_duration_since(Instant::now()).as_secs().clamp(1, 20);
        let mut q = format!("timeoutSec={remain}&sinceSeq={since_seq}");
        if compact {
            q.push_str("&compact=1");
        }
        if on_task_done {
            q.push_str("&onTaskDone=1");
            if let Some(ids) = &known_done {
                q.push_str("&knownDone=");
                q.push_str(ids);
            }
        }
        match proxy_call(paths, on, "GET", &format!("/api/runs/{run_id}/wait"), &q, None) {
            Ok(res) => {
                disconnected_since = None;
                backoff_ms = 250;
                if !res["timedOut"].as_bool().unwrap_or(false) || Instant::now() >= deadline {
                    return Ok(res);
                }
            }
            Err(err) if err.kind == "unavailable" => {
                let now = Instant::now();
                let first_fail = *disconnected_since.get_or_insert(now);
                if now >= deadline || now.saturating_duration_since(first_fail) >= WAIT_RECONNECT_BUDGET {
                    return Err(err);
                }
                let sleep_dur = Duration::from_millis(backoff_ms)
                    .min(deadline.saturating_duration_since(now))
                    .min(WAIT_RECONNECT_BUDGET.saturating_sub(now.saturating_duration_since(first_fail)));
                if !sleep_dur.is_zero() {
                    // Synchronous CLI process waiting for its daemon to reconnect.
                    std::thread::sleep(sleep_dur); // arch-guard: blocking-thread-ok
                }
                backoff_ms = (backoff_ms * 2).min(2000);
            }
            Err(err) => return Err(err),
        }
    }
}

pub(super) fn batch(
    paths: &Paths,
    on: Option<&str>,
    run: String,
    offset: usize,
    file: Option<PathBuf>,
    resume: Option<String>,
) -> Result<(Value, String), RpcError> {
    if std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
        return Err(RpcError::invalid_params("Only the coordinator can review or approve batches"));
    }
    let (on, run) = target(&run, on)?;
    let path = format!("/api/runs/{run}/candidates");
    let res = if let Some(file) = file {
        let mut body = read_json_file(&file, false)?;
        if let Some(items) = body.as_array_mut() {
            for item in items {
                if let Some(id) = item["taskId"].as_str() {
                    item["taskId"] = json!(local_id(id, on)?);
                }
            }
        }
        if let Some(id) = resume {
            body = json!({"resume":id,"items":body});
        }
        proxy_call(paths, on, "POST", &path, "", Some(body))?
    } else {
        proxy_call(paths, on, "GET", &path, &format!("offset={offset}"), None)?
    };
    let mut human = serde_json::to_string_pretty(&res).unwrap_or_default();
    if let Some(rows) = res["candidates"].as_array() {
        human = format!(
            "Run {run}  policy={}  pending={}  blocked={}  nextOffset={}",
            res["policy"], res["total"], res["blocked"], res["nextOffset"]
        );
        for row in rows {
            let mut meta = row.clone();
            if let Some(m) = meta.as_object_mut() {
                m.remove("patch");
            }
            human.push_str(&format!("\n{meta}\n{}", terminal_patch(row["patch"].as_str().unwrap_or(""))));
        }
    }
    Ok((res, human))
}

pub(super) fn target<'a>(input: &'a str, on: Option<&'a str>) -> Result<(Option<&'a str>, &'a str), RpcError> {
    let machine = on.or_else(|| input.split_once('/').map(|(m, _)| m));
    Ok((machine, local_id(input, machine)?))
}

pub(super) fn local_id<'a>(input: &'a str, on: Option<&str>) -> Result<&'a str, RpcError> {
    let id = if let Some((m, id)) = input.split_once('/') {
        if m.is_empty() || Some(m) != on {
            return Err(RpcError::invalid_params("All IDs must target the same machine"));
        }
        id
    } else {
        input
    };
    if id.is_empty() || id.contains(['/', '%', '?', '#']) {
        return Err(RpcError::invalid_params("Invalid resource ID"));
    }
    Ok(id)
}

fn terminal_patch(patch: &str) -> String {
    let mut out = String::new();
    for ch in patch.chars() {
        if ch.is_control() && !matches!(ch, '\n' | '\t') { out.extend(ch.escape_default()) } else { out.push(ch) }
    }
    out
}

#[test]
fn target_prefixes_are_consistent() {
    assert_eq!(target("linux/run_example", None).unwrap(), (Some("linux"), "run_example"));
    assert!(target("mac/tsk_example", Some("linux")).is_err());
    assert!(local_id("linux/tsk_example", None).is_err());
    assert!(local_id("linux/run/x", Some("linux")).is_err());
    assert!(!terminal_patch("+\x1b[31m").contains('\x1b'));
}

pub(super) fn format_inbox_human(run_id: &str, res: &Value) -> String {
    let msgs = res["messages"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if msgs.is_empty() {
        return format!("0 pending message(s) in {run_id}");
    }
    let mut lines = vec![format!("{} pending message(s) in {run_id}:", msgs.len())];
    for m in msgs {
        let id = m["id"].as_str().unwrap_or("msg_?");
        let kind = m["type"].as_str().unwrap_or("message");
        let task = m["taskId"].as_str().unwrap_or("");
        let subject = m["subject"].as_str().unwrap_or("").trim();
        let body = m["body"].as_str().unwrap_or("").trim();
        let header = if task.is_empty() {
            format!("- {id} [{kind}] {subject}")
        } else {
            format!("- {id} [{kind} · {task}] {subject}")
        };
        lines.push(header);
        if let Some(opts) = m["options"].as_array().filter(|a| !a.is_empty()) {
            let opt_str: Vec<&str> = opts.iter().filter_map(Value::as_str).collect();
            if !opt_str.is_empty() {
                lines.push(format!("  options: {}", opt_str.join(" | ")));
            }
        }
        if !body.is_empty() {
            let preview: String = body.chars().take(280).collect();
            let suffix = if body.chars().count() > 280 { "…" } else { "" };
            lines.push(format!("  {}{}", preview.replace('\n', "\n  "), suffix));
        }
        if kind == "question" {
            lines.push(format!("  -> h2 drove reply {id} \"<answer>\""));
        } else {
            lines.push(format!("  -> h2 drove ack {id}  (details: h2 drove show {id})"));
        }
    }
    lines.join("\n")
}
