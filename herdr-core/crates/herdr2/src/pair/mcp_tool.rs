//! `h2_pair` MCP tool surface: routing of `tools/call` arguments onto `pair.*` JSON-RPC methods
//! plus the tool definition advertised via `tools/list`. Extracted from `mcp.rs` so the generic
//! stdio MCP server stays small; sub-agents AND reviewers are blocked from recursive orchestration.

use crate::pair::is_pair_child_role;
use serde_json::{Value, json};

/// Routes an `h2_pair` `tools/call` invocation to its `pair.*` RPC method + params.
/// Returns `Err(text)` for tool-level rejections (unknown action, recursion guard).
pub(crate) fn route(me: Option<&str>, args: &Value) -> Result<(&'static str, Value), String> {
    let role = std::env::var("H2_PAIR_ROLE").ok();
    route_with_role(me, args, role.as_deref())
}

/// Role-injected variant of [`route`] so the recursion guard is unit-testable.
pub(crate) fn route_with_role(
    me: Option<&str>,
    args: &Value,
    role: Option<&str>,
) -> Result<(&'static str, Value), String> {
    let mut obj = args.as_object().cloned().unwrap_or_default();
    let action = obj.remove("action").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    let is_pair_child = is_pair_child_role(role.map(str::trim));
    if is_pair_child && !matches!(action.as_str(), "status" | "get" | "list" | "ls" | "diff") {
        return Err(
            "pair sub-agent cannot invoke pair orchestration mutations or dispatches (recursive delegation is disabled)"
                .into(),
        );
    }
    if let Some(caller) = me {
        obj.insert("caller".into(), json!(caller));
    }
    // Accept snake_case aliases for ergonomics in LLM tool calls.
    for (snake, camel) in [
        ("files_hint", "filesHint"),
        ("check_cmd", "checkCmd"),
        ("verify_cmd", "verifyCmd"),
        ("sync_context", "syncContext"),
        ("strict_files", "strictFiles"),
        ("auto_fix", "autoFix"),
        ("task_id", "taskId"),
        ("external_repo", "externalRepo"),
        ("expected_tree", "expectedTree"),
        ("dispatch_id", "dispatchId"),
        ("kill_sub", "killSub"),
        ("dry_run", "dryRun"),
        ("auto_checkpoint", "autoCheckpoint"),
        ("auto_sync_context", "autoSyncContext"),
        ("dispatch_timeout_sec", "dispatchTimeoutSec"),
        ("verify_timeout_sec", "verifyTimeoutSec"),
        ("idle_ttl_sec", "idleTtlSec"),
        ("system_prompt", "systemPrompt"),
        ("new_task", "newTask"),
        ("review_mode", "reviewMode"),
        ("reviewer_enabled", "reviewerEnabled"),
        ("reviewer_access", "reviewerAccess"),
        ("reviewer_agent", "reviewerAgent"),
        ("reviewer_kind", "reviewerKind"),
        ("reviewer_argv", "reviewerArgv"),
        ("reviewer_model", "reviewerModel"),
        ("reviewer_effort", "reviewerEffort"),
        ("reviewer_fast", "reviewerFast"),
        ("reviewer_max_rounds", "reviewerMaxRounds"),
    ] {
        if !obj.contains_key(camel)
            && let Some(v) = obj.remove(snake)
        {
            obj.insert(camel.into(), v);
        }
    }
    let method = match action.as_str() {
        "status" | "get" => "pair.get",
        "list" | "ls" => "pair.list",
        "bind"
            if obj.get("reviewerAccess").is_some_and(|v| v == "restricted")
                || obj.get("reviewer").is_some_and(|v| v["access"] == "restricted") =>
        {
            "pair.bind.restricted"
        }
        "bind" => "pair.bind",
        "unbind" if obj.get("killSub") == Some(&Value::Bool(false)) => "pair.unbind.keep",
        "unbind" => "pair.unbind",
        "dispatch" => "pair.dispatch",
        "steer" if obj.contains_key("dispatchId") => "pair.steer.active",
        "steer" => "pair.steer",
        "diff" => "pair.diff",
        "rollback" => {
            // Previews route through the dedicated RPC method so a legacy remote core can never
            // ignore `dry_run` and roll back for real.
            if obj.get("dryRun").and_then(Value::as_bool) == Some(true)
                || obj.get("dry_run").and_then(Value::as_bool) == Some(true)
            {
                "pair.rollback.preview"
            } else if obj.contains_key("expectedTree") {
                "pair.rollback.confirmed"
            } else {
                "pair.rollback"
            }
        }
        "takeover" => "pair.takeover",
        "verify" if obj.contains_key("dispatchId") => "pair.verify.active",
        "verify" => "pair.verify",
        "merge" => "pair.merge",
        "merged" => "pair.merged",
        "reject" => "pair.reject",
        "reset" => "pair.reset",
        "config" => "pair.config.get",
        other => {
            return Err(format!(
                "unknown h2_pair action {other:?} (use status, list, bind, unbind, dispatch, steer, diff, takeover, verify, merge, merged, reject, rollback, reset, config)"
            ));
        }
    };
    Ok((method, Value::Object(obj)))
}

/// The `h2_pair` tool definition (omitted entirely for Pair child sessions).
pub(crate) fn pair_tool_definition() -> Value {
    let mut props = json!({
        "action": {
            "type": "string",
            "enum": ["status", "list", "bind", "unbind", "dispatch", "steer", "diff", "takeover", "verify", "merge", "merged", "reject", "rollback", "reset", "config"]
        },
        "main": { "type": "string" },
        "agent": { "type": "string", "description": "ACP preset (codex, claude, agy, qwen, ...); omit for default" },
        "kind": { "type": "string", "enum": ["acp", "cli"], "description": "Sub-agent execution plane: acp (default, headless ACP a*) or cli (background PTY CLI t*)" },
        "argv": { "type": "array", "items": { "type": "string" }, "description": "Optional custom CLI command/arguments when kind='cli'" },
        "model": { "type": "string" },
        "effort": { "type": "string", "enum": ["low", "medium", "high", "xhigh"] },
        "fast": { "type": "boolean" },
        "permissions": { "type": "string", "enum": ["approve-all", "approve-reads", "ask", "deny-all"] },
        "sandbox": { "type": "boolean" },
        "lazy": { "type": "boolean" },
        "idle_ttl_sec": { "type": "integer", "minimum": 0 },
        "reviewer_agent": { "type": "string", "description": "Enable an independent reviewer, prompt-only by default (ACP preset)" },
        "reviewer_enabled": { "type": "boolean", "description": "Enable/disable the bound reviewer (false removes it)" },
        "reviewer_kind": { "type": "string", "enum": ["acp", "cli"], "description": "Reviewer execution plane (acp default)" },
        "reviewer_argv": { "type": "array", "items": { "type": "string" }, "description": "Custom CLI command when reviewer kind='cli'" },
        "reviewer_model": { "type": "string" },
        "reviewer_effort": { "type": "string", "enum": ["low", "medium", "high", "xhigh"] },
        "reviewer_fast": { "type": "boolean" },
        "reviewer_max_rounds": { "type": "integer", "minimum": 1, "maximum": 5, "description": "Review rounds per subtask (default 2)" },
        "task": { "type": "string", "description": "Actionable task spec for dispatch" },
        "title": { "type": "string" },
        "files_hint": { "type": "array", "items": { "type": "string" } },
        "acceptance": { "type": "string" },
        "constraints": { "type": "string" },
        "check_cmd": { "type": "string", "description": "Optional fast syntax/type check command" },
        "verify_cmd": { "type": "string", "description": "Independent shell verification command" },
        "sync_context": { "type": "boolean" },
        "wait": { "type": "boolean" },
        "timeout": { "type": "number" },
        "verify_timeout_sec": { "type": "integer", "minimum": 0, "description": "Independent verify command timeout in seconds (default 200; 0 disables hard timeout)" },
        "new_task": { "type": "boolean", "description": "Save unfinished work and refresh the checkout for an unrelated task. Resolve pending work first." },
        "review_mode": { "type": "string", "enum": ["auto", "force", "skip"], "description": "Review policy for this dispatch: auto (default; skip when no local files changed), force (review even without local file changes, e.g. remote/external edits), skip (low-risk mechanical slices)" },
        "text": { "type": "string", "description": "Steering guidance text" },
        "interrupt": { "type": "boolean" },
        "dispatch_id": { "type": "string" },
        "path": { "type": "string" },
        "force": { "type": "boolean", "description": "Legacy records only. Force a full snapshot restore." },
        "dry_run": { "type": "boolean", "description": "Preview rollback mode/affectedFiles/conflicts/warnings without side effects" },
        "kill_sub": { "type": "boolean" }
    });
    props["external_repo"] = json!({"type":"string","description":"diff only the named external repository"});
    props["reviewer_access"] = json!({"type":"string","enum":["prompt","restricted"],"description":"restricted requires ACP and Linux bwrap, rejects non-read permission requests"});
    props["strict_files"] = json!({ "type": "boolean", "description": "Restrict this round to relative files_hint paths. Earlier work is preserved." });
    props["auto_fix"] =
        json!({ "type": "boolean", "description": "Allow one repair after a failed verify with no workspace drift" });
    props["task_id"] = json!({"type":"string","description":"Task returned by takeover. Required for verify."});
    props["attempt"] = json!({"type":"boolean","description":"Show only changes in this worker rework round."});
    props["expected_tree"] =
        json!({"type":"string","description":"Fingerprint from the latest checkout preview. Include dispatch_id."});
    props["live"] = json!({"type":"boolean","description":"For diff, inspect the current isolated worktree against its base. Omit to review the pinned candidate."});
    props["candidate"] = json!({"type":"string","description":"Expected isolated candidate commit"});
    props["commit"] = json!({"type":"string","description":"Landed commit SHA for manual integration"});
    json!({
        "name": "h2_pair",
        "description": "1-to-1 paired sub-agent orchestration (status, list, bind, unbind, dispatch, steer, diff, takeover, verify, merge, merged, reject, rollback, reset, config). Sub-agents are headless ACP agents by default or background PTY CLI sessions (kind='cli'). Delegate implementation/tests/build-fix via `dispatch`, then review `diffExcerpt`, `verify`, and the independent reviewer `review` verdict when a reviewer is bound.",
        "inputSchema": {
            "type": "object",
            "required": ["action"],
            "properties": props
        }
    })
}

/// `true` when this process is a Pair child (sub-agent or reviewer) that must not see `h2_pair`.
pub(crate) fn is_pair_child_env() -> bool {
    std::env::var("H2_PAIR_ROLE").is_ok_and(|v| is_pair_child_role(Some(v.trim())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricted_binds_and_external_diffs_route_without_downgrade() {
        let (method, p) =
            route_with_role(Some("a1"), &json!({"action":"bind","reviewer_access":"restricted"}), None).unwrap();
        assert_eq!(method, "pair.bind.restricted");
        assert_eq!(p["reviewerAccess"], "restricted");
        let (method, p) =
            route_with_role(Some("a1"), &json!({"action":"diff","external_repo":"second"}), None).unwrap();
        assert_eq!(method, "pair.diff");
        assert_eq!(p["externalRepo"], "second");
        for (args, expected) in [
            (json!({"action":"unbind","kill_sub":false}), "pair.unbind.keep"),
            (json!({"action":"rollback","dispatch_id":"dp_1","expected_tree":"digest"}), "pair.rollback.confirmed"),
        ] {
            assert_eq!(route_with_role(Some("a1"), &args, None).unwrap().0, expected);
        }
    }

    #[test]
    fn main_takeover_is_advertised_and_guarded() {
        let def = pair_tool_definition();
        for action in ["takeover", "verify"] {
            assert!(def["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap().iter().any(|x| x == action));
            let args = json!({"action":action,"task_id":"dp_1","dispatch_id":"dp_2"});
            let (method, params) = route_with_role(Some("a1"), &args, None).unwrap();
            assert_eq!(method, if action == "verify" { "pair.verify.active" } else { "pair.takeover" });
            assert_eq!(params["taskId"], "dp_1");
            assert_eq!(params["dispatchId"], "dp_2");
            for role in ["sub", "reviewer"] {
                assert!(route_with_role(None, &args, Some(role)).is_err());
            }
        }
    }

    #[test]
    fn reviewer_and_sub_roles_reject_mutations_but_allow_read_actions() {
        let dispatch_args = json!({ "action": "dispatch", "task": "re-enter", "new_task": true });
        for role in ["sub", "reviewer"] {
            let err = route_with_role(None, &dispatch_args, Some(role)).unwrap_err();
            assert!(err.contains("recursive delegation is disabled"), "{role}: {err}");
            let bind_err =
                route_with_role(None, &json!({ "action": "bind", "agent": "codex" }), Some(role)).unwrap_err();
            assert!(bind_err.contains("recursive delegation is disabled"), "{role}: {bind_err}");
            let (method, params) =
                route_with_role(None, &json!({ "action": "status", "main": "t1" }), Some(role)).unwrap();
            assert_eq!(method, "pair.get");
            assert_eq!(params["main"], "t1");
        }
        // Main agents (no role) dispatch freely, with snake_case aliases + caller injected.
        let (method, params) = route_with_role(
            Some("a7"),
            &json!({ "action": "dispatch", "new_task": true, "strict_files": true, "auto_fix": false, "reviewer_agent": "claude", "review_mode": "force" }),
            None,
        )
        .unwrap();
        assert_eq!(method, "pair.dispatch");
        assert_eq!(params["caller"], "a7");
        assert_eq!(params["newTask"], true);
        assert_eq!(params["strictFiles"], true);
        assert_eq!(params["autoFix"], false);
        assert_eq!(params["reviewerAgent"], "claude");
        assert_eq!(params["reviewMode"], "force");

        // The advertised tool schema exposes the review_mode enum.
        let def = pair_tool_definition();
        for key in ["strict_files", "auto_fix", "new_task"] {
            assert_eq!(def["inputSchema"]["properties"][key]["type"], "boolean");
        }
        let rm = &def["inputSchema"]["properties"]["review_mode"];
        assert_eq!(rm["type"], "string");
        assert_eq!(rm["enum"], json!(["auto", "force", "skip"]), "{def}");
    }
}
