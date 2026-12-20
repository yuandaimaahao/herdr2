//! Human-readable output formatters for `h2 pair` commands (config, status, list, dispatch),
//! including reviewer configuration, live state/usage, and review verdict rendering.

use serde_json::Value;

/// Human-readable sub-spec: agent preset, or the CLI argv when `agent` is empty.
pub(super) fn spec_display(spec: &Value) -> String {
    let agent = spec["agent"].as_str().filter(|s| !s.is_empty());
    let argv: Vec<&str> =
        spec["argv"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    match (agent, argv.as_slice()) {
        (Some(a), []) => (*a).to_string(),
        (Some(a), args) => format!("{a} {}", args.join(" ")),
        (None, args) if !args.is_empty() => args.join(" "),
        (None, _) => "?".into(),
    }
}

pub(super) fn spec_kind(spec: &Value) -> &str {
    spec["kind"].as_str().unwrap_or("acp")
}

fn reviewer_line(rev: &Value, live: Option<bool>, addr: Option<&str>) -> Option<String> {
    if !rev.is_object() {
        return None;
    }
    let kind = rev["kind"].as_str().unwrap_or("acp");
    let model = rev["model"].as_str().map(|m| format!("/{m}")).unwrap_or_default();
    let state = match (live, addr) {
        (Some(true), Some(a)) => format!("live {a}"),
        (Some(false), _) | (None, _) => "lazy".to_string(),
        (Some(true), None) => "live".to_string(),
    };
    Some(format!(
        "Reviewer: {}{model} [{kind}, {state}, max {} rounds] · {}",
        spec_display(rev),
        rev["maxRounds"],
        if rev["access"] == "restricted" {
            "restricted ACP, read-only checkout mounts"
        } else {
            "read-only by prompt, local change check"
        }
    ))
}

pub(super) fn format_config(r: &Value) -> String {
    let mut lines = Vec::new();
    if let Some(sub) = r.get("defaultSub").filter(|v| !v.is_null()) {
        let kind = spec_kind(sub);
        let model = sub["model"].as_str().unwrap_or("default");
        let effort = sub["effort"].as_str().unwrap_or("default");
        let perm = sub["permissions"].as_str().unwrap_or("approve-all");
        lines.push(format!(
            "Default {kind} sub-agent: {} (model={model}, effort={effort}, permissions={perm})",
            spec_display(sub)
        ));
        if let Some(line) = sub.get("reviewer").and_then(|r| reviewer_line(r, None, None)) {
            lines.push(line);
        }
    } else {
        lines.push("Default sub-agent: (not configured)".into());
    }
    let auto_bind = r["autoBindNewSessions"].as_bool().unwrap_or(false);
    lines.push(format!("Auto-bind new sessions: {auto_bind}"));
    let guard_mode = r["guardMode"].as_str().unwrap_or("confirm_once");
    lines.push(format!("Delegation guard mode: {guard_mode}"));
    if let Some(ws) = r.get("workspaces").and_then(Value::as_object)
        && !ws.is_empty()
    {
        lines.push(format!("Workspace overrides: {}", ws.len()));
        for (dir, spec) in ws {
            lines.push(format!("  {dir} -> {} [{}]", spec_display(spec), spec_kind(spec)));
            if let Some(line) = spec.get("reviewer").and_then(|r| reviewer_line(r, None, None)) {
                lines.push(format!("    {line}"));
            }
        }
    }
    lines.join("\n")
}

pub(super) fn first_turn_hint(b: &Value) -> Option<&'static str> {
    if !b["mainAddr"].as_str()?.rsplit('/').next()?.starts_with('t')
        || b["status"] != "ready"
        || !b["activeDispatchId"].is_null()
        || !b["takeover"].is_null()
        || b["history"].as_array().is_some_and(|h| !h.is_empty())
        || b["totalDispatches"].as_u64().unwrap_or(0) > 0
    {
        return None;
    }
    if matches!(b["awareness"]["launchSource"].as_str(), Some("fresh_fallback" | "shell")) {
        return Some("Original conversation unavailable. Review the previous task before using a new binding.");
    }
    if b["awareness"]["hookIssue"] == "core_unreachable" {
        return None;
    }
    let epoch = b["bindingEpoch"].as_u64()?;
    let returned = b["fullSpecInjectedEpoch"].as_u64()?;
    if epoch == 0 || returned > epoch {
        return None;
    }
    let injected = returned == epoch;
    Some(if injected {
        "Pair instructions returned to the CLI. Awaiting first dispatch."
    } else if b["awareness"]["cliKind"].as_str().is_some_and(|k| k != "codex") {
        "Waiting for the next prompt hook. If still waiting after a new message, check the CLI hook configuration."
    } else {
        "Waiting for the next prompt hook. If still waiting after a new message in Codex CLI, check the Herdr2 UserPromptSubmit, PostToolUse and PostCompact commands and trust in /hooks."
    })
}

pub(super) fn format_status(r: &Value) -> String {
    let main_a = r["mainAddr"].as_str().unwrap_or("?");
    let manual = r["manualCliMain"] == true;
    if r["bound"].as_bool() != Some(true) {
        if manual {
            return format!("{main_a}: {}", crate::pair::MANUAL_CLI_MESSAGE);
        }
        let hint = r
            .get("suggestedDefault")
            .filter(|v| !v.is_null())
            .map(|v| format!(" (default configured: {}; run `h2 pair bind`)", spec_display(v)))
            .unwrap_or_else(|| " (run `h2 pair bind --agent <preset>`)".into());
        return format!("{main_a}: not bound{hint}");
    }
    let b = &r["binding"];
    let kind = spec_kind(&b["spec"]);
    let model = b["spec"]["model"].as_str().map(|m| format!("/{m}")).unwrap_or_default();
    let sub = b["subAddr"].as_str().unwrap_or("not started");
    let status = b["status"].as_str().unwrap_or("ready");
    let phase_part = b["activeTask"]["phase"]
        .as_str()
        .filter(|ph| !ph.is_empty() && *ph != status)
        .map(|ph| format!(", phase={ph}"))
        .unwrap_or_default();
    let mut lines = vec![format!(
        "{main_a} -> {}{model} [{kind}, sub={sub}, status={status}{phase_part}]",
        spec_display(&b["spec"])
    )];
    if manual {
        lines.push(crate::pair::MANUAL_CLI_MESSAGE.into());
    } else if let Some(hint) = first_turn_hint(b) {
        lines.push(hint.into());
    }
    if let Some(source) = b["awareness"]["launchSource"].as_str() {
        let evidence = &b["awareness"];
        lines.push(format!("Launch: {source}"));
        if let (Some(event), Some(ms)) = (evidence["lastHook"].as_str(), evidence["lastHookMs"].as_u64()) {
            lines.push(format!("Last hook: {event} at {ms} ms"));
        }
        if !manual && !matches!(source, "shell" | "fresh_fallback") {
            match evidence["hookIssue"].as_str() {
                Some("core_unreachable") => lines.push(
                    "A hook could not reach Core. Check the current session and retry status before sending more work."
                        .into(),
                ),
                Some("custom_settings") => {
                    lines.push("Custom hook settings detected. Check the prompt hook configuration in this CLI.".into())
                }
                _ => {}
            }
            if let Some(ms) = evidence["acknowledgedMs"].as_u64() {
                lines.push(format!("Main confirmed binding at {ms} ms."));
            } else if let Some(id) = evidence["noticeId"].as_str() {
                lines.push(format!("Awaiting main confirmation (notice {id})."));
            }
        }
        if let Some(files) = evidence["localEditDriftFiles"].as_u64().filter(|&n| n > 0) {
            lines.push(format!(
                "Warning: main edited {files} repo file(s) directly while worker stayed idle (use `h2 pair dispatch --from-dirty` to hand work back)."
            ));
        }
    }
    if let Some(exec_cwd) = b["execCwd"].as_str().filter(|s| !s.is_empty())
        && b["cwd"].as_str() != Some(exec_cwd)
    {
        lines.push(format!("Exec checkout: {exec_cwd}"));
    }
    if let Some(obs) = b.get("subModel").filter(|v| v.is_object()) {
        let m = obs["model"].as_str().unwrap_or("?").trim();
        let src = obs["source"].as_str().unwrap_or("?").trim();
        let line = match b["spec"]["model"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            Some(req) => format!("Model: requested {req}, observed {m} (source: {src})"),
            None => format!("Model: observed {m} (source: {src})"),
        };
        lines.push(line);
    }
    if let Some(notice) = b["bindNotice"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!(
            "Binding reminder: {notice} (not yet delivered; dispatches so far: {})",
            b["totalDispatches"].as_u64().unwrap_or(0)
        ));
    }
    if let Some(line) = b["spec"]
        .get("reviewer")
        .and_then(|r| reviewer_line(r, b["reviewerLive"].as_bool(), b["reviewerAddr"].as_str()))
    {
        lines.push(line);
    }
    if let Some(err) = b["lastError"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("Last error: {err}"));
    }
    if let Some(t) = b["takeover"]["taskId"].as_str() {
        lines.push(format!("Main takeover {t} in {}", b["activeWorktree"].as_str().unwrap_or("?")));
    } else if let Some(t) = b.get("reviewHandoffTurn").filter(|v| !v.is_null()).and_then(Value::as_u64) {
        lines.push(format!("Review handoff to main: active (turn {t})"));
    } else if b["reviewRound"].as_u64().unwrap_or(0) > 0 {
        lines.push(format!(
            "Review round: {}/{}",
            b["reviewRound"].as_u64().unwrap_or(0),
            b["spec"]["reviewer"]["maxRounds"].as_u64().unwrap_or(0),
        ));
    }
    if let Some(u) = b.get("totalUsage").filter(|v| v.is_object() && usage_has_nonzero(v)) {
        lines.push(usage_line(u, "Sub-agent"));
    }
    if let Some(u) = b.get("reviewerTotalUsage").filter(|v| v.is_object() && usage_has_nonzero(v)) {
        lines.push(usage_line(u, "Reviewer"));
    }
    if let Some(hist) = b["history"].as_array()
        && let Some(last) = hist.last()
    {
        // Core appends `review.summary` after `\n`. Keep a single headline: the first
        // non-empty summary line, plus an optional `[review: <verdict>]` tag.
        let summary_line =
            last["summary"].as_str().unwrap_or("").lines().map(str::trim).find(|s| !s.is_empty()).unwrap_or("");
        let review_tag = last
            .get("review")
            .and_then(|rv| rv.get("verdict"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|v| format!(" [review: {v}]"))
            .unwrap_or_default();
        let summary_suffix = if summary_line.is_empty() { String::new() } else { format!(" {summary_line}") };
        // Live elapsed ticks only while the dispatch is in flight; completed records keep
        // the frozen finalize-time value.
        let elapsed_part = (last["status"].as_str() == Some("dispatching"))
            .then(|| last["elapsedMs"].as_u64().filter(|&e| e > 0))
            .flatten()
            .map(|e| format!(" ({}s)", (e as f64 / 1000.0).round() as u64))
            .unwrap_or_default();
        lines.push(format!(
            "Last dispatch: {} [{}]{}{}{}",
            last["id"].as_str().unwrap_or("?"),
            last["status"].as_str().unwrap_or("?"),
            elapsed_part,
            review_tag,
            summary_suffix,
        ));
    }
    lines.join("\n")
}

/// True when at least one token/context counter in a usage JSON object is non-zero.
fn usage_has_nonzero(u: &Value) -> bool {
    ["inputTokens", "outputTokens", "cachedReadTokens", "contextUsed", "deltaContextTokens"]
        .iter()
        .any(|k| u[*k].as_u64().unwrap_or(0) > 0)
}

fn usage_line(u: &Value, label: &str) -> String {
    let inp = u["inputTokens"].as_u64().unwrap_or(0);
    let out = u["outputTokens"].as_u64().unwrap_or(0);
    let cached = u["cachedReadTokens"].as_u64().unwrap_or(0);
    let ctx_used = u["contextUsed"].as_u64().unwrap_or(0);
    let delta_ctx = u["deltaContextTokens"].as_u64().unwrap_or(0);
    if inp == 0 && out == 0 && (ctx_used > 0 || delta_ctx > 0) {
        format!("{label} context: used={ctx_used} (+{delta_ctx})")
    } else {
        let total_in = inp.saturating_add(cached);
        let cache_str = if cached > 0 && total_in > 0 {
            let pct = ((cached as f64 / total_in as f64) * 100.0).round() as u64;
            format!(" (+{cached} cached, {pct}% hit)")
        } else {
            String::new()
        };
        format!("{label} usage: in={inp}{cache_str}, out={out}, context_used={ctx_used}")
    }
}

pub(super) fn format_list(r: &Value) -> String {
    let bindings = r["bindings"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if bindings.is_empty() {
        return format!("No active pair bindings.\n{}", format_config(&r["config"]));
    }
    let mut lines =
        vec![format!("{:<8} {:<16} {:<5} {:<10} {:<12} {}", "MAIN", "SUB SPEC", "KIND", "SUB", "STATUS", "CWD")];
    for b in bindings {
        let main_a = b["mainAddr"].as_str().unwrap_or("-");
        let sub = b["subAddr"].as_str().unwrap_or("not started");
        let status = b["status"].as_str().unwrap_or("-");
        let cwd = b["cwd"].as_str().unwrap_or("-");
        let reviewer_tag = if b["spec"]["reviewer"].is_object() { " +rev" } else { "" };
        lines.push(format!(
            "{main_a:<8} {:<16} {:<5} {sub:<10} {status:<12} {cwd}{reviewer_tag}",
            spec_display(&b["spec"]),
            spec_kind(&b["spec"]),
        ));
    }
    lines.join("\n")
}

pub(super) fn format_dispatch(r: &Value) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Dispatch {} [{}] via {} ({} ms)",
        r["dispatchId"].as_str().unwrap_or("?"),
        r["status"].as_str().unwrap_or("?"),
        r["subAddr"].as_str().unwrap_or("?"),
        r["elapsedMs"].as_u64().unwrap_or(0),
    ));
    if let Some(summary) = r["summary"].as_str().filter(|s| !s.is_empty()) {
        // Core appends `review.summary` verbatim after a newline; the Review block below already
        // renders it, so print only the pre-review dispatch summary line (no verbatim duplicate).
        let shown = match r.get("review").and_then(|rv| rv["summary"].as_str().filter(|s| !s.is_empty())) {
            Some(review_summary) => match summary.strip_suffix(review_summary) {
                Some(head) if head.ends_with('\n') => head.trim_end_matches('\n'),
                _ => summary,
            },
            None => summary,
        };
        if !shown.trim().is_empty() {
            lines.push(format!("Summary: {}", shown.trim()));
        }
    }
    if r["circuitBreakerTripped"].as_bool() == Some(true) {
        lines.push(format!(
            "Circuit breaker: {} consecutive failed dispatches. Review the cause before retrying or taking over.",
            r["consecutiveFailures"].as_u64().unwrap_or(2)
        ));
    }
    if let Some(rv) = r.get("review").filter(|v| !v.is_null()) {
        let mut trailer = String::new();
        if let Some(addr) = rv["reviewerAddr"].as_str().filter(|s| !s.is_empty()) {
            trailer.push_str(&format!(" via {addr}"));
        }
        if let Some(ms) = rv["durationMs"].as_u64().filter(|ms| *ms > 0) {
            trailer.push_str(&format!(" ({ms} ms)"));
        }
        if rv["handoffToMain"].as_bool() == Some(true) {
            trailer.push_str(" (HANDOFF to main)");
        }
        lines.push(format!(
            "Review: {} [round {}/{}]{trailer}",
            rv["verdict"].as_str().unwrap_or("?"),
            rv["round"].as_u64().unwrap_or(0),
            rv["maxRounds"].as_u64().unwrap_or(0),
        ));
        if let Some(s) = rv["summary"].as_str().filter(|s| !s.is_empty()) {
            lines.push(format!("  {s}"));
        }
        if let Some(findings) = rv["findings"].as_array()
            && !findings.is_empty()
        {
            lines.push("  Findings:".into());
            for f in findings {
                let loc = f["file"]
                    .as_str()
                    .map(|p| match f["line"].as_u64() {
                        Some(l) => format!(" {p}:{l}"),
                        None => format!(" {p}"),
                    })
                    .unwrap_or_default();
                lines.push(format!(
                    "   [{}]{} {}",
                    f["severity"].as_str().unwrap_or("?"),
                    loc,
                    f["message"].as_str().unwrap_or(""),
                ));
            }
        }
        if let Some(u) = rv.get("usage").filter(|v| usage_has_nonzero(v)) {
            lines.push(format!("  {}", usage_line(u, "Reviewer")));
        }
    } else if let Some(reason) = r["reviewSkippedReason"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("Review: skipped ({reason})"));
    }
    if let Some(u) = r.get("usage").filter(|v| usage_has_nonzero(v)) {
        let inp = u["inputTokens"].as_u64().unwrap_or(0);
        let out = u["outputTokens"].as_u64().unwrap_or(0);
        let cached = u["cachedReadTokens"].as_u64().unwrap_or(0);
        let ctx_used = u["contextUsed"].as_u64().unwrap_or(0);
        let delta_ctx = u["deltaContextTokens"].as_u64().unwrap_or(0);
        if inp == 0 && out == 0 && (ctx_used > 0 || delta_ctx > 0) {
            lines.push(format!("Context: used={ctx_used}, +context={delta_ctx}"));
        } else {
            let total_in = inp.saturating_add(cached);
            let cache_str = if cached > 0 && total_in > 0 {
                let pct = ((cached as f64 / total_in as f64) * 100.0).round() as u64;
                format!(" (+{cached} cached, {pct}% hit)")
            } else {
                String::new()
            };
            lines.push(format!("Tokens: in={inp}{cache_str}, out={out}, +context={delta_ctx}"));
        }
    }
    if let Some(unhinted) = r["unhintedFiles"].as_array()
        && !unhinted.is_empty()
    {
        let joined: Vec<&str> = unhinted.iter().filter_map(Value::as_str).collect();
        lines.push(format!("Out-of-hint files: {}", joined.join(", ")));
    }
    if let Some(reverted) = r["revertedUnhintedFiles"].as_array()
        && !reverted.is_empty()
    {
        let joined: Vec<&str> = reverted.iter().filter_map(Value::as_str).collect();
        lines.push(format!("Reverted collateral files: {}", joined.join(", ")));
    }
    if let Some(files) = r["files"].as_array()
        && !files.is_empty()
    {
        lines.push("Changed files:".into());
        for f in files {
            lines.push(format!(
                "  {} (+{} / -{})",
                f["path"].as_str().unwrap_or("?"),
                f["added"].as_u64().unwrap_or(0),
                f["deleted"].as_u64().unwrap_or(0),
            ));
        }
        if !matches!(r["status"].as_str(), Some("done" | "dispatching" | "changes_requested")) {
            lines.push("(inspect with 'h2 pair diff' or revert with 'h2 pair rollback')".into());
        }
    }
    if let Some(repos) = r["externalRepos"].as_array()
        && !repos.is_empty()
    {
        let joined: Vec<&str> = repos.iter().filter_map(Value::as_str).collect();
        lines.push(format!("External repos: {}", joined.join(", ")));
    }
    if let Some(patches) = r["externalPatches"].as_array() {
        for p in patches {
            lines.push(format!(
                "  {} batch {}: {}{}",
                p["repo"].as_str().unwrap_or("?"),
                p["batch"],
                p["patchFile"].as_str().unwrap_or("?"),
                if p["truncated"] == true { " (truncated)" } else { "" }
            ));
        }
        lines.push("Inspect each repository with h2 pair diff --external-repo NAME".into());
    }
    if let Some(ext_files) = r["externalFiles"].as_array()
        && !ext_files.is_empty()
    {
        lines.push("External touched files:".into());
        for f in ext_files.iter().filter_map(Value::as_str) {
            lines.push(format!("  {f}"));
        }
    }
    if let Some(pf) = r["patchFile"].as_str().filter(|s| !s.is_empty()) {
        if r["patchTruncated"].as_bool() == Some(true) {
            lines.push(format!("Patch file: {pf} (TRUNCATED at 2 MiB — inspect source files directly)"));
        } else {
            lines.push(format!("Patch file: {pf}"));
        }
    }
    if let Some(check) = r.get("workerCheck") {
        lines.push(format!(
            "Worker checks [{}] {}",
            check["status"].as_str().unwrap_or("unknown"),
            check["summary"].as_str().unwrap_or("")
        ));
    }
    if let Some(v) = r.get("verify").filter(|v| !v.is_null()) {
        let pass = v["ok"].as_bool() == Some(true);
        let tag = if v["skippedDuplicate"].as_bool() == Some(true) {
            "PASS · deduped"
        } else if pass && v["autoRetried"].as_bool() == Some(true) {
            "PASS · after 1 auto-fix"
        } else if pass {
            "PASS"
        } else {
            "FAIL"
        };
        lines.push(format!("Verify [{tag}]: {}", v["cmd"].as_str().unwrap_or("")));
        if let Some(out) = v["output"].as_str().filter(|s| !s.is_empty()) {
            lines.push(out.to_string());
        }
        if !pass && let Some(d) = v["digest"].as_str().filter(|s| !s.is_empty()) {
            lines.push(format!("Verify root cause: {d}"));
        }
    }
    if let Some(reply) = r["subReply"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("\nSub-agent reply:\n{reply}"));
    }
    if let Some(diff) = r["diffExcerpt"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("\nDiff excerpt:\n{diff}"));
        if r["diffTruncated"].as_bool() == Some(true) {
            lines.push("(diff truncated; run `h2 pair diff --path <file>` for full patch)".into());
        }
    }
    lines.join("\n")
}

/// Human-readable `h2 pair rebase` outcome.
pub(super) fn format_rebase(r: &Value) -> String {
    let id = r["dispatchId"].as_str().unwrap_or("?");
    let base = r["newBase"].as_str().unwrap_or("?");
    let mut human = match r["status"].as_str().unwrap_or("?") {
        "up_to_date" => format!("Dispatch {id} is already at the target tip {base}; nothing to rebase."),
        "rebased" => {
            let by = if r["resolvedByWorker"].as_bool() == Some(true) { " resolved by the worker" } else { "" };
            format!(
                "Rebased dispatch {id} onto {base}{by}; candidate tip {}.",
                r["newCandidate"].as_str().unwrap_or("?")
            )
        }
        "conflict" => {
            let files = r["conflictFiles"]
                .as_array()
                .map(|fs| fs.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "(unknown)".into());
            let mut out = format!("Rebase of dispatch {id} hit conflicts in: {files}");
            if r["resolvedByWorker"].as_bool() != Some(true)
                && let Some(rec) = r["recoveryRef"].as_str()
            {
                out.push_str(&format!(
                    "\n  recovery ref: {rec} (abort with `git rebase --abort` in the isolated worktree)"
                ));
            }
            out
        }
        other => format!("Dispatch {id} rebase status: {other}"),
    };
    if let Some(h) = r["hint"].as_str() {
        human.push_str(&format!("\n  hint: {h}"));
    }
    human
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cli_first_turn_distinguishes_missing_hook_from_waiting_for_dispatch() {
        let mut v = json!({"bound":true, "mainAddr":"t2", "binding":{
            "mainAddr":"t2", "status":"ready", "bindingEpoch":2, "fullSpecInjectedEpoch":1,
            "history":[], "spec":{"agent":"fake"}
        }});
        assert!(format_status(&v).contains("/hooks"));
        v["binding"]["awareness"] = json!({"cliKind":"claude","launchSource":"managed","hookIssue":"custom_settings"});
        assert!(format_status(&v).contains("Custom hook settings"));
        assert!(!format_status(&v).contains("/hooks"));
        v["binding"]["awareness"]["hookIssue"] = json!("core_unreachable");
        assert!(format_status(&v).contains("could not reach Core"));
        assert!(!format_status(&v).contains("Waiting for the next prompt hook"));
        v["binding"]["history"] = json!([{"status": "merged"}]);
        assert!(format_status(&v).contains("could not reach Core"));
        v["binding"]["history"] = json!([]);
        v["binding"]["awareness"] = Value::Null;
        v["binding"]["fullSpecInjectedEpoch"] = json!(2);
        assert!(format_status(&v).contains("Awaiting first dispatch"));
        assert!(!format_status(&v).contains("/hooks"));
        v["binding"]["mainAddr"] = json!("a2");
        assert!(first_turn_hint(&v["binding"]).is_none());
        v["binding"]["mainAddr"] = json!("t2");
        v["binding"]["history"] = json!([{"id":"d1"}]);
        assert!(first_turn_hint(&v["binding"]).is_none());
    }

    #[test]
    fn format_status_shows_last_error_and_cache_hit_percentage() {
        let v = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "claude", "model": "glm" },
                "subAddr": "a1",
                "status": "error",
                "lastError": "spawn failed",
                "totalUsage": {
                    "inputTokens": 76398,
                    "cachedReadTokens": 306496,
                    "outputTokens": 4404,
                    "contextUsed": 45825
                }
            }
        });
        let out = format_status(&v);
        assert!(out.contains("Last error: spawn failed"), "out: {out}");
        assert!(out.contains("(+306496 cached, 80% hit)"), "out: {out}");
    }

    #[test]
    fn format_status_shows_model_provenance_notice_and_live_elapsed() {
        let v = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "claude", "model": "claude/opus" },
                "subAddr": "t9",
                "status": "dispatching",
                "activeDispatchId": "dp1",
                "totalDispatches": 0,
                "subModel": { "model": "zcode/GLM-5.3[1m]", "source": "cli_status_bar" },
                "bindNotice": "queued",
                "history": [{ "id": "dp1", "status": "dispatching", "elapsedMs": 138000,
                              "summary": "dispatch in progress" }]
            }
        });
        let out = format_status(&v);
        assert!(
            out.contains("Model: requested claude/opus, observed zcode/GLM-5.3[1m] (source: cli_status_bar)"),
            "out: {out}"
        );
        assert!(out.contains("Binding reminder: queued (not yet delivered; dispatches so far: 0)"), "out: {out}");
        assert!(out.contains("Last dispatch: dp1 [dispatching] (138s)"), "out: {out}");
        // Completed records keep the frozen elapsed value (no live suffix re-formatting).
        let mut done = v;
        done["binding"]["status"] = json!("ready");
        done["binding"]["activeDispatchId"] = Value::Null;
        done["binding"]["history"][0]["status"] = json!("pending");
        done["binding"]["bindNotice"] = Value::Null;
        let done_out = format_status(&done);
        assert!(done_out.contains("Last dispatch: dp1 [pending] dispatch in progress"), "out: {done_out}");
        assert!(!done_out.contains("(138s)"), "out: {done_out}");
    }

    #[test]
    fn format_dispatch_shows_changed_files_and_hint_on_non_done_status() {
        let v = json!({
            "dispatchId": "dp_1",
            "status": "timeout",
            "subAddr": "a1",
            "elapsedMs": 1200,
            "files": [{ "path": "src/a.rs", "added": 3, "deleted": 1 }]
        });
        let out = format_dispatch(&v);
        assert!(out.contains("Changed files:"), "out: {out}");
        assert!(out.contains("src/a.rs (+3 / -1)"), "out: {out}");
        assert!(out.contains("(inspect with 'h2 pair diff' or revert with 'h2 pair rollback')"), "out: {out}");
    }

    #[test]
    fn format_status_and_dispatch_show_context_only_when_in_and_out_zero() {
        let status_v = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "claude" },
                "status": "ready",
                "totalUsage": {
                    "inputTokens": 0,
                    "outputTokens": 0,
                    "contextUsed": 4096,
                    "deltaContextTokens": 4096
                }
            }
        });
        let status_out = format_status(&status_v);
        assert!(status_out.contains("Sub-agent context: used=4096 (+4096)"), "out: {status_out}");

        let dispatch_v = json!({
            "dispatchId": "dp_2",
            "status": "done",
            "subAddr": "a1",
            "elapsedMs": 100,
            "usage": {
                "inputTokens": 0,
                "outputTokens": 0,
                "contextUsed": 4096,
                "deltaContextTokens": 4096
            }
        });
        let dispatch_out = format_dispatch(&dispatch_v);
        assert!(dispatch_out.contains("Context: used=4096, +context=4096"), "out: {dispatch_out}");
    }

    #[test]
    fn format_outputs_render_reviewer_config_and_verdict() {
        let cfg = json!({
            "defaultSub": { "agent": "codex", "reviewer": { "agent": "claude", "maxRounds": 3 } },
            "autoBindNewSessions": false
        });
        let cfg_out = format_config(&cfg);
        assert!(cfg_out.contains("Reviewer: claude [acp, lazy, max 3 rounds]"), "out: {cfg_out}");

        let st = json!({
            "mainAddr": "t1",
            "bound": true,
            "binding": {
                "spec": { "agent": "codex", "reviewer": { "agent": "claude", "kind": "acp", "maxRounds": 2 } },
                "subAddr": "a1",
                "reviewerAddr": "a2",
                "reviewerLive": true,
                "status": "ready",
                "reviewerTotalUsage": { "inputTokens": 10, "outputTokens": 5, "contextUsed": 0, "deltaContextTokens": 0 }
            }
        });
        let st_out = format_status(&st);
        assert!(st_out.contains("Reviewer: claude [acp, live a2, max 2 rounds]"), "out: {st_out}");
        assert!(st_out.contains("Reviewer usage: in=10, out=5"), "out: {st_out}");

        let d = json!({
            "dispatchId": "dp_3",
            "status": "changes_requested",
            "subAddr": "a1",
            "elapsedMs": 900,
            "review": {
                "verdict": "changes_requested",
                "round": 1,
                "maxRounds": 2,
                "handoffToMain": false,
                "summary": "missing null check",
                "findings": [ { "severity": "major", "file": "src/a.rs", "line": 7, "message": "NPE on empty input" } ]
            }
        });
        let d_out = format_dispatch(&d);
        assert!(d_out.contains("Review: changes_requested [round 1/2]"), "out: {d_out}");
        assert!(d_out.contains("[major] src/a.rs:7 NPE on empty input"), "out: {d_out}");
        let handoff = json!({
            "dispatchId": "dp_4",
            "status": "changes_requested",
            "subAddr": "a1",
            "elapsedMs": 900,
            "review": { "verdict": "changes_requested", "round": 2, "maxRounds": 2, "handoffToMain": true, "summary": "x" }
        });
        assert!(format_dispatch(&handoff).contains("(HANDOFF to main)"));
    }

    #[test]
    fn format_dispatch_review_shows_reviewer_addr_duration_and_usage() {
        let d = json!({
            "dispatchId": "dp_5",
            "status": "changes_requested",
            "subAddr": "a1",
            "elapsedMs": 5000,
            "review": {
                "verdict": "changes_requested",
                "round": 1,
                "maxRounds": 3,
                "reviewerAddr": "a9",
                "durationMs": 4321,
                "handoffToMain": false,
                "usage": { "inputTokens": 150, "outputTokens": 40, "cachedReadTokens": 50, "contextUsed": 500 }
            }
        });
        let out = format_dispatch(&d);
        assert!(out.contains("Review: changes_requested [round 1/3] via a9 (4321 ms)"), "out: {out}");
        assert!(out.contains("  Reviewer usage: in=150 (+50 cached, 25% hit), out=40, context_used=500"), "out: {out}");
    }

    #[test]
    fn format_dispatch_review_keeps_handoff_suffix_after_addr_and_duration() {
        let d = json!({
            "dispatchId": "dp_6",
            "status": "changes_requested",
            "subAddr": "a1",
            "elapsedMs": 900,
            "review": {
                "verdict": "changes_requested",
                "round": 3,
                "maxRounds": 3,
                "reviewerAddr": "a9",
                "durationMs": 100,
                "handoffToMain": true
            }
        });
        let out = format_dispatch(&d);
        assert!(out.contains("Review: changes_requested [round 3/3] via a9 (100 ms) (HANDOFF to main)"), "out: {out}");
    }

    #[test]
    fn format_dispatch_review_omits_empty_addr_zero_duration_and_all_zero_usage() {
        let d = json!({
            "dispatchId": "dp_7",
            "status": "done",
            "subAddr": "a1",
            "elapsedMs": 100,
            "review": {
                "verdict": "approved",
                "round": 1,
                "maxRounds": 2,
                "reviewerAddr": "",
                "durationMs": 0,
                "usage": { "inputTokens": 0, "outputTokens": 0, "cachedReadTokens": 0, "contextUsed": 0, "deltaContextTokens": 0 }
            }
        });
        let out = format_dispatch(&d);
        assert_eq!(out.lines().nth(1), Some("Review: approved [round 1/2]"), "out: {out}");
        assert!(!out.contains("Reviewer usage"), "out: {out}");
        assert!(!out.contains("Reviewer context"), "out: {out}");
    }

    #[test]
    fn format_status_omits_all_zero_usage_and_shows_review_round() {
        let v = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "codex", "reviewer": { "agent": "claude", "maxRounds": 3 } },
                "subAddr": "a1",
                "status": "reviewing",
                "reviewRound": 1,
                "totalUsage": { "inputTokens": 0, "outputTokens": 0, "contextUsed": 0, "deltaContextTokens": 0 },
                "reviewerTotalUsage": { "inputTokens": 0, "outputTokens": 0 }
            }
        });
        let out = format_status(&v);
        assert!(!out.contains("Sub-agent usage"), "out: {out}");
        assert!(!out.contains("Sub-agent context"), "out: {out}");
        assert!(!out.contains("Reviewer usage"), "out: {out}");
        assert!(!out.contains("Reviewer context"), "out: {out}");
        assert!(out.contains("Review round: 1/3"), "out: {out}");
    }

    #[test]
    fn format_status_prefers_active_review_handoff_over_round() {
        let v = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "codex", "reviewer": { "agent": "claude", "maxRounds": 2 } },
                "subAddr": "a1",
                "status": "ready",
                "reviewRound": 2,
                "reviewHandoffTurn": 7
            }
        });
        let out = format_status(&v);
        assert!(out.contains("Review handoff to main: active (turn 7)"), "out: {out}");
        assert!(!out.contains("Review round:"), "out: {out}");
    }

    #[test]
    fn format_status_shows_no_review_state_line_when_round_zero_and_no_handoff() {
        let v = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "codex", "reviewer": { "agent": "claude", "maxRounds": 2 } },
                "subAddr": "a1",
                "status": "ready",
                "reviewRound": 0
            }
        });
        let out = format_status(&v);
        assert!(!out.contains("Review round:"), "out: {out}");
        assert!(!out.contains("Review handoff"), "out: {out}");
    }

    #[test]
    fn format_status_last_dispatch_uses_first_summary_line_and_review_verdict() {
        let v = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "codex" },
                "subAddr": "a1",
                "status": "ready",
                "history": [{
                    "id": "dp_1",
                    "status": "done",
                    "summary": "2 file(s) changed · verify passed\n[REVIEW 1/1: approved] looks good",
                    "review": { "verdict": "approved", "summary": "[REVIEW 1/1: approved] looks good" }
                }]
            }
        });
        let out = format_status(&v);
        assert!(
            out.contains("Last dispatch: dp_1 [done] [review: approved] 2 file(s) changed · verify passed"),
            "out: {out}"
        );
        assert!(!out.contains("[REVIEW 1/1: approved]"), "review body must stay off the headline: {out}");
        assert_eq!(out.lines().filter(|l| l.starts_with("Last dispatch:")).count(), 1);

        let no_verdict = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "codex" },
                "subAddr": "a1",
                "status": "ready",
                "history": [{
                    "id": "dp_2",
                    "status": "timeout",
                    "summary": "\npartial work\nstill going"
                }]
            }
        });
        let out2 = format_status(&no_verdict);
        assert!(out2.contains("Last dispatch: dp_2 [timeout] partial work"), "out: {out2}");
        assert!(!out2.contains("still going"), "out: {out2}");
        assert!(!out2.contains("[review:"), "out: {out2}");

        let empty_verdict = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "codex" },
                "subAddr": "a1",
                "status": "ready",
                "history": [{
                    "id": "dp_3",
                    "status": "done",
                    "summary": "",
                    "review": { "verdict": "  " }
                }]
            }
        });
        let out3 = format_status(&empty_verdict);
        assert!(out3.contains("Last dispatch: dp_3 [done]"), "out: {out3}");
        assert!(!out3.contains("[review:"), "out: {out3}");
        assert!(!out3.lines().any(|l| l.starts_with("Last dispatch:") && l.ends_with(' ')), "out: {out3}");
    }

    #[test]
    fn format_dispatch_renders_review_skipped_reason_without_review_block() {
        let d = json!({
            "dispatchId": "dp_8",
            "status": "done",
            "subAddr": "a1",
            "elapsedMs": 100,
            "reviewSkippedReason": "skipped by --review skip"
        });
        let out = format_dispatch(&d);
        assert!(out.contains("Review: skipped (skipped by --review skip)"), "out: {out}");
        assert!(!out.contains("Review: done"), "out: {out}");

        let auto = json!({
            "dispatchId": "dp_9",
            "status": "done",
            "subAddr": "a1",
            "elapsedMs": 100,
            "reviewSkippedReason": "no local file changes (pass --review force for remote edits)"
        });
        let auto_out = format_dispatch(&auto);
        assert!(
            auto_out.contains("Review: skipped (no local file changes (pass --review force for remote edits))"),
            "out: {auto_out}"
        );
    }

    #[test]
    fn format_dispatch_summary_dedups_verbatim_review_summary_suffix() {
        let d = json!({
            "dispatchId": "dp_10",
            "status": "changes_requested",
            "subAddr": "a1",
            "elapsedMs": 900,
            "summary": "1 file(s) changed · verify passed\n[REVIEW 1/2: changes_requested] missing null guard — audit these findings first",
            "review": {
                "verdict": "changes_requested",
                "round": 1,
                "maxRounds": 2,
                "summary": "[REVIEW 1/2: changes_requested] missing null guard — audit these findings first"
            }
        });
        let out = format_dispatch(&d);
        assert!(out.contains("Summary: 1 file(s) changed · verify passed"), "out: {out}");
        assert_eq!(out.matches("[REVIEW 1/2: changes_requested] missing null guard").count(), 1, "out: {out}");

        // A summary that does NOT end with the review summary passes through unchanged.
        let plain = json!({
            "dispatchId": "dp_11",
            "status": "changes_requested",
            "subAddr": "a1",
            "elapsedMs": 900,
            "summary": "2 file(s) changed",
            "review": { "verdict": "changes_requested", "round": 1, "maxRounds": 2, "summary": "unrelated" }
        });
        let plain_out = format_dispatch(&plain);
        assert!(plain_out.contains("Summary: 2 file(s) changed"), "out: {plain_out}");
    }

    #[test]
    fn format_dispatch_omits_all_zero_sub_agent_usage() {
        let d = json!({
            "dispatchId": "dp_12",
            "status": "done",
            "subAddr": "a1",
            "elapsedMs": 100,
            "usage": { "inputTokens": 0, "outputTokens": 0, "contextUsed": 0, "deltaContextTokens": 0 }
        });
        let out = format_dispatch(&d);
        assert!(!out.contains("Tokens:"), "out: {out}");
        assert!(!out.contains("Context:"), "out: {out}");
    }

    #[test]
    fn format_dispatch_marks_truncated_patch_file() {
        let d = json!({
            "dispatchId": "dp_13",
            "status": "done",
            "subAddr": "a1",
            "elapsedMs": 100,
            "patchFile": "/tmp/herdr2-pair-diffs/dp_13.patch",
            "patchTruncated": true
        });
        let out = format_dispatch(&d);
        assert!(out.contains("Patch file: /tmp/herdr2-pair-diffs/dp_13.patch (TRUNCATED at 2 MiB"), "out: {out}");
    }
}
