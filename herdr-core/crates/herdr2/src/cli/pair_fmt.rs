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
    Some(format!("Reviewer: {}{model} [{kind}, {state}, max {} rounds]", spec_display(rev), rev["maxRounds"]))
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

pub(super) fn format_status(r: &Value) -> String {
    let main_a = r["mainAddr"].as_str().unwrap_or("?");
    if r["bound"].as_bool() != Some(true) {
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
    let sub = b["subAddr"].as_str().unwrap_or("lazy");
    let status = b["status"].as_str().unwrap_or("ready");
    let mut lines =
        vec![format!("{main_a} -> {}{model} [{kind}, sub={sub}, status={status}]", spec_display(&b["spec"]))];
    if let Some(line) = b["spec"]
        .get("reviewer")
        .and_then(|r| reviewer_line(r, b["reviewerLive"].as_bool(), b["reviewerAddr"].as_str()))
    {
        lines.push(line);
    }
    if let Some(err) = b["lastError"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("Last error: {err}"));
    }
    if let Some(u) = b.get("totalUsage").filter(|v| v.is_object()) {
        lines.push(usage_line(u, "Sub-agent"));
    }
    if let Some(u) = b.get("reviewerTotalUsage").filter(|v| v.is_object())
        && u.as_object().is_some_and(|o| !o.is_empty())
    {
        lines.push(usage_line(u, "Reviewer"));
    }
    if let Some(hist) = b["history"].as_array()
        && let Some(last) = hist.last()
    {
        lines.push(format!(
            "Last dispatch: {} [{}] {}",
            last["id"].as_str().unwrap_or("?"),
            last["status"].as_str().unwrap_or("?"),
            last["summary"].as_str().unwrap_or(""),
        ));
    }
    lines.join("\n")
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
        let sub = b["subAddr"].as_str().unwrap_or("lazy");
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
        lines.push(format!("Summary: {summary}"));
    }
    if r["circuitBreakerTripped"].as_bool() == Some(true) {
        lines.push(format!(
            "Circuit breaker: {} consecutive failed dispatches — rollback and complete directly in main session.",
            r["consecutiveFailures"].as_u64().unwrap_or(2)
        ));
    }
    if let Some(rv) = r.get("review").filter(|v| !v.is_null()) {
        lines.push(format!(
            "Review: {} [round {}/{}]{}",
            rv["verdict"].as_str().unwrap_or("?"),
            rv["round"].as_u64().unwrap_or(0),
            rv["maxRounds"].as_u64().unwrap_or(0),
            if rv["handoffToMain"].as_bool() == Some(true) { " (HANDOFF to main)" } else { "" },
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
    }
    if let Some(u) = r.get("usage").filter(|v| v.is_object()) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
}
