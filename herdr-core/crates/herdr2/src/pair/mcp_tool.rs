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
        "bind" => "pair.bind",
        "unbind" => "pair.unbind",
        "dispatch" => "pair.dispatch",
        "steer" => "pair.steer",
        "diff" => "pair.diff",
        "rollback" => {
            // Previews route through the dedicated RPC method so a legacy remote core can never
            // ignore `dry_run` and roll back for real.
            if obj.get("dryRun").and_then(Value::as_bool) == Some(true)
                || obj.get("dry_run").and_then(Value::as_bool) == Some(true)
            {
                "pair.rollback.preview"
            } else {
                "pair.rollback"
            }
        }
        "merge" => "pair.merge",
        "merged" => "pair.merged",
        "reject" => "pair.reject",
        "reset" => "pair.reset",
        "config" => "pair.config.get",
        other => {
            return Err(format!(
                "unknown h2_pair action {other:?} (use status, list, bind, unbind, dispatch, steer, diff, merge, merged, reject, rollback, reset, config)"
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
            "enum": ["status", "list", "bind", "unbind", "dispatch", "steer", "diff", "merge", "merged", "reject", "rollback", "reset", "config"]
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
        "reviewer_agent": { "type": "string", "description": "Enable an independent read-only reviewer agent (ACP preset)" },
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
        "new_task": { "type": "boolean", "description": "Start a fresh review cycle for an unrelated subtask" },
        "review_mode": { "type": "string", "enum": ["auto", "force", "skip"], "description": "Review policy for this dispatch: auto (default; skip when no local files changed), force (review even without local file changes, e.g. remote/external edits), skip (low-risk mechanical slices)" },
        "text": { "type": "string", "description": "Steering guidance text" },
        "interrupt": { "type": "boolean" },
        "dispatch_id": { "type": "string" },
        "path": { "type": "string" },
        "force": { "type": "boolean", "description": "Legacy records only. Force a full snapshot restore." },
        "dry_run": { "type": "boolean", "description": "Preview rollback mode/affectedFiles/conflicts/warnings without side effects" },
        "kill_sub": { "type": "boolean" }
    });
    props["live"] = json!({"type":"boolean","description":"For diff, inspect the current isolated worktree against its base. Omit to review the pinned candidate."});
    props["candidate"] = json!({"type":"string","description":"Expected isolated candidate commit"});
    props["commit"] = json!({"type":"string","description":"Landed commit SHA for manual integration"});
    json!({
        "name": "h2_pair",
        "description": "1-to-1 paired sub-agent orchestration (status, list, bind, unbind, dispatch, steer, diff, merge, merged, reject, rollback, reset, config). Sub-agents are headless ACP agents by default or background PTY CLI sessions (kind='cli'). Delegate implementation/tests/build-fix via `dispatch`, then review `diffExcerpt`, `verify`, and the independent reviewer `review` verdict when a reviewer is bound.",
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
            &json!({ "action": "dispatch", "new_task": true, "reviewer_agent": "claude", "review_mode": "force" }),
            None,
        )
        .unwrap();
        assert_eq!(method, "pair.dispatch");
        assert_eq!(params["caller"], "a7");
        assert_eq!(params["newTask"], true);
        assert_eq!(params["reviewerAgent"], "claude");
        assert_eq!(params["reviewMode"], "force");

        // The advertised tool schema exposes the review_mode enum.
        let def = pair_tool_definition();
        let rm = &def["inputSchema"]["properties"]["review_mode"];
        assert_eq!(rm["type"], "string");
        assert_eq!(rm["enum"], json!(["auto", "force", "skip"]), "{def}");
    }
}
