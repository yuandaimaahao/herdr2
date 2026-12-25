//! `h2_pair` MCP tool surface: routing of `tools/call` arguments onto `pair.*` JSON-RPC methods
//! plus the tool definition advertised via `tools/list`. Extracted from `mcp.rs` so the generic
//! stdio MCP server stays small; sub-agents AND reviewers are blocked from recursive orchestration.

use super::report::{self, Section};
use crate::pair::is_pair_child_role;
use crate::rpc::RpcError;
use serde_json::{Value, json};

/// Consume display options locally, including when connected to an older daemon.
pub(crate) fn invoke(
    me: Option<&str>,
    mut args: Value,
    call: &impl Fn(&str, Value) -> Result<Value, RpcError>,
) -> Result<Value, RpcError> {
    let obj = args.as_object_mut().ok_or_else(|| RpcError::invalid_params("expected pair arguments"))?;
    let compact = match obj.remove("compact") {
        None => false,
        Some(Value::Bool(flag)) => flag,
        // The context action is `"action": "compact"`. A non-boolean `compact` key is never that action.
        _ => return Err(RpcError::invalid_params("compact must be boolean")),
    };
    let action = obj.get("action").and_then(Value::as_str).unwrap_or_default();
    // Boolean `compact` is only the status/dispatch view. `{"action":"compact","compact":true}` is rejected.
    if compact && !matches!(action, "status" | "get" | "dispatch" | "plan") {
        return Err(RpcError::invalid_params("compact requires status or dispatch"));
    }
    if matches!(action, "plan" | "stats") {
        let role = std::env::var("H2_PAIR_ROLE").ok();
        let (method, params) = route_with_role(me, &args, role.as_deref()).map_err(RpcError::invalid_params)?;
        let response = call(method, json!({"main":params["main"],"caller":params["caller"],"on":params["on"]}))?;
        if args["action"] == "stats" {
            let task = params
                .get("taskId")
                .map(|id| id.as_str().ok_or_else(|| RpcError::invalid_params("task_id must be a string")))
                .transpose()?;
            return super::insights::stats(&response, task).map_err(RpcError::invalid_params);
        }
        return Ok(report::status(&response));
    }
    let detail = if action == "result" {
        let id = obj
            .remove("dispatch_id")
            .or_else(|| obj.remove("dispatchId"))
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| RpcError::invalid_params("result requires dispatch_id"))?;
        let section = obj
            .remove("section")
            .map(serde_json::from_value::<Section>)
            .transpose()
            .map_err(|e| RpcError::invalid_params(e.to_string()))?
            .unwrap_or(Section::Summary);
        obj.insert("action".into(), json!("status"));
        Some((id, section))
    } else {
        if obj.contains_key("section") {
            return Err(RpcError::invalid_params("section requires result"));
        }
        None
    };
    let role = std::env::var("H2_PAIR_ROLE").ok();
    let (method, params) = route_with_role(me, &args, role.as_deref()).map_err(RpcError::invalid_params)?;
    let response = call(method, params)?;
    if let Some((id, section)) = detail {
        return report::result(&response, &id, section).map_err(RpcError::invalid_params);
    }
    Ok(match (compact, method) {
        (true, "pair.dispatch") => report::summary(&response),
        (true, "pair.get") => report::status(&response),
        _ => response,
    })
}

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
        ("reply_to", "replyTo"),
        ("task_rev", "taskRev"),
        ("notice_id", "noticeId"),
        ("files_hint", "filesHint"),
        ("check_cmd", "checkCmd"),
        ("verify_cmd", "verifyCmd"),
        ("sync_context", "syncContext"),
        ("wake_main", "wakeMain"),
        ("strict_files", "strictFiles"),
        ("task_id", "taskId"),
        ("evidence_digest", "evidenceDigest"),
        ("external_repo", "externalRepo"),
        ("expected_tree", "expectedTree"),
        ("dispatch_id", "dispatchId"),
        ("delegate_conflicts", "delegateConflicts"),
        ("kill_sub", "killSub"),
        ("dry_run", "dryRun"),
        ("auto_checkpoint", "autoCheckpoint"),
        ("auto_sync_context", "autoSyncContext"),
        ("dispatch_timeout_sec", "dispatchTimeoutSec"),
        ("idle_ttl_sec", "idleTtlSec"),
        ("system_prompt", "systemPrompt"),
        ("new_task", "newTask"),
        ("from_dirty", "fromDirty"),
        ("out_of_scope", "outOfScope"),
        ("allow_large", "allowLarge"),
        ("split_guard_mode", "splitGuardMode"),
        ("split_guard", "splitGuardMode"),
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
        ("init_empty_commit", "initEmptyCommit"),
    ] {
        if !obj.contains_key(camel)
            && let Some(v) = obj.remove(snake)
        {
            obj.insert(camel.into(), v);
        }
    }
    // `delegate` is the ergonomic shorthand for the rebase conflict hand-off.
    if action == "rebase"
        && !obj.contains_key("delegateConflicts")
        && let Some(v) = obj.remove("delegate")
    {
        obj.insert("delegateConflicts".into(), v);
    }
    if action == "dispatch"
        && (obj.contains_key("mode") || obj.contains_key("read_only") || obj.contains_key("readOnly"))
    {
        return Err("dispatch is writable. For a read-only investigation use action=explore".into());
    }
    let method = match action.as_str() {
        "inbox" | "reply" | "wait" | "resume" | "nudge" => {
            let caller = me.ok_or("mailbox requires the calling main session")?;
            if obj.contains_key("main") || obj.contains_key("on") {
                return Err("mailbox only applies to the calling local main".into());
            }
            obj.insert("caller".into(), json!(caller));
            if action == "resume" {
                "pair.resume"
            } else if action == "nudge" {
                "pair.nudge"
            } else {
                obj.insert("action".into(), json!(action));
                "pair.mailbox"
            }
        }
        "acknowledge" => {
            let caller = me.ok_or("acknowledge requires a bound main session")?;
            if obj.contains_key("main") || obj.contains_key("on") {
                return Err("acknowledge only applies to the calling main".into());
            }
            let id = obj.get("noticeId").and_then(Value::as_str).ok_or("acknowledge requires notice_id")?;
            return Ok(("pair.acknowledge", json!({"caller":caller,"noticeId":id})));
        }
        "bypass" => "pair.bypass",
        "status" | "get" | "plan" | "stats" => "pair.get",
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
        "explore" => "pair.explore",
        "dispatch" => "pair.dispatch",
        "steer" if obj.contains_key("dispatchId") => "pair.steer.active",
        "steer" => "pair.steer",
        "inspect" => "pair.inspect",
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
        "finish" => "pair.finish",
        "merge" => "pair.merge",
        "merged" => "pair.merged",
        "reject" => "pair.reject",
        "rebase" => "pair.rebase",
        "reset" => "pair.reset",
        "clear" => "pair.clear",
        "compact" => {
            if !obj.contains_key("focus")
                && let Some(v) = obj.remove("instructions")
            {
                obj.insert("focus".into(), v);
            }
            "pair.compact"
        }
        "config" => "pair.config.get",
        other => {
            return Err(format!(
                "unknown h2_pair action {other:?} (use status, inbox, wait, reply, resume, acknowledge, bypass, result, plan, stats, explore, inspect, list, bind, unbind, dispatch, steer, diff, takeover, finish, merge, merged, reject, rebase, rollback, reset, clear, compact, config)"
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
            "enum": ["status", "inbox", "wait", "reply", "resume", "acknowledge", "bypass", "result", "plan", "stats", "explore", "inspect", "list", "bind", "unbind", "dispatch", "steer", "diff", "takeover", "finish", "merge", "merged", "reject", "rebase", "rollback", "reset", "clear", "compact", "config"]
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
        "lazy": { "type": "boolean", "description": "Deprecated/advanced: defer eager worker startup until first dispatch or explore" },
        "idle_ttl_sec": { "type": "integer", "minimum": 0 },
        "reviewer_agent": { "type": "string", "description": "Enable an independent reviewer, prompt-only by default (ACP preset)" },
        "reviewer_enabled": { "type": "boolean", "description": "Enable/disable the bound reviewer (false removes it)" },
        "reviewer_kind": { "type": "string", "enum": ["acp", "cli"], "description": "Reviewer execution plane (cli default)" },
        "reviewer_argv": { "type": "array", "items": { "type": "string" }, "description": "Custom CLI command when reviewer kind='cli'" },
        "reviewer_model": { "type": "string" },
        "reviewer_effort": { "type": "string", "enum": ["low", "medium", "high", "xhigh"] },
        "reviewer_fast": { "type": "boolean" },
        "reviewer_max_rounds": { "type": "integer", "minimum": 1, "maximum": 5, "description": "Review rounds per subtask (default 2)" },
        "task": { "type": "string", "description": "Task for dispatch or question for read-only explore" },
        "mode": { "type": "string", "enum": ["worker", "restricted"], "description": "explore only. worker (default) reuses the bound worker and its isolated checkout; restricted starts a fresh read-only ACP process (Linux bwrap + sandbox required)" },
        "title": { "type": "string" },
        "files_hint": { "type": "array", "items": { "type": "string" } },
        "acceptance": { "type": "string" },
        "constraints": { "type": "string" },
        "check_cmd": { "type": "string", "description": "Optional fast syntax/type check command" },
        "verify_cmd": { "type": "string", "description": "Optional verification expectations or suggested checks injected into the worker prompt. Core never executes it; the worker adapts verification dynamically and reports workerCheck, with Main as the final backstop." },
        "sync_context": { "type": "boolean" },
        "wait": { "type": "boolean" },
        "timeout": { "type": "number" },
        "new_task": { "type": "boolean", "description": "Save unfinished work and refresh the checkout for an unrelated task. Resolve pending work first." },
        "review_mode": { "type": "string", "enum": ["auto", "force", "skip"], "description": "Review policy for this dispatch: auto (default; skip when no local files changed), force (review even without local file changes, e.g. remote/external edits), skip (low-risk mechanical slices)" },
        "text": { "type": "string", "description": "Steering guidance or reply to a question" },
        "interrupt": { "type": "boolean" },
        "dispatch_id": { "type": "string" },
        "path": { "type": "string" },
        "force": { "type": "boolean", "description": "Legacy records only. Force a full snapshot restore." },
        "dry_run": { "type": "boolean", "description": "Preview rollback mode/affectedFiles/conflicts/warnings without side effects" },
        "kill_sub": { "type": "boolean" }
    });
    props["out_of_scope"] = json!({
        "type": "string",
        "description": "Explicit boundaries this slice must NOT touch."
    });
    props["slice"] = json!({
        "type": "object",
        "description": "Optional slice metadata for a multi-slice plan (1-based index, total, label, overall plan summary).",
        "properties": {
            "index": { "type": "integer", "minimum": 1 },
            "total": { "type": "integer", "minimum": 1 },
            "label": { "type": "string" },
            "plan_summary": { "type": "string" }
        },
        "required": ["index"]
    });
    props["allow_large"] = json!({
        "type": "boolean",
        "description": "Allow an intentionally large dispatch without size advisories."
    });
    props["init_empty_commit"] = json!({
        "type": "boolean",
        "description": "bind: explicit opt-in to create an empty root commit in a freshly git-init'd repository (no commits yet) so the isolated checkout can be prepared. Never runs git init or commits existing files."
    });
    props["after"] =
        json!({"type":"integer","minimum":0,"description":"inbox/wait: cursor returned by this dispatch, initially 0"});
    props["selected"] = json!({"type":"string","description":"reply to proposal: exact option text"});
    props["reply_to"] = json!({"type":"string","description":"reply: question messageId from inbox"});
    props["task_rev"] = json!({"type":"integer","minimum":0,"description":"reply/resume: observed taskRev"});
    props["focus"] = json!({"type":"string","description":"What pair compact should keep. One line."});
    props["instructions"] = json!({"type":"string","description":"Alias of focus for pair compact."});
    props["timeout"] = json!({"type":"number","description":"Mailbox wait: integer seconds 0-30 (default 15). Seconds to wait for pair clear or compact (1-600, default 120). Also used by other pair actions that already accept timeout."});
    props["from_dirty"] = json!({
        "type": "boolean",
        "description": "Dispatch from a temporary working-tree snapshot when the main worktree has uncommitted edits, without touching HEAD, branch or index. Merging applies the worker delta to the working tree and stays reversible via rollback."
    });
    props["delegate_conflicts"] = json!({
        "type": "boolean",
        "description": "rebase only. On conflicts keep the rebase paused in the isolated worktree and let the bound worker resolve it"
    });
    props["revision"] = json!({"type":"object","description":"Steer task-record revision. kind append (default), correct or replace; targetVersion names the revision version rewritten (0 = original goal); mismatch refuses so a stale client never overwrites a newer requirement.","properties":{"kind":{"type":"string","enum":["append","correct","replace"]},"target_version":{"type":"integer","minimum":0},"task_id":{"type":"string"}}});
    props["notice_id"] = json!({ "type":"string", "description":"For acknowledge, copy the current binding.awareness.noticeId after checking the workspace and worker. No authorization or dispatch." });
    props["reason"] = json!({ "type":"string", "description":"For bypass, short explanation of why direct local editing is needed for this turn (expires on the next user turn)." });
    props["wake_main"] = json!({ "type": "boolean", "description": "Allow one automatic ACP Main turn on completion. Requires wait=false." });
    props["risk"] = json!({"type":"string","enum":["low","normal","high","unknown"],"description":"Ignored legacy plan option. Main assesses risk from the task and code."});
    props["compact"] = json!({"type":"boolean","description":"Prefer true for status and coding dispatches. Omits history, worker reply, diff and logs. Inspect diff before merge."});
    props["verification"] = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["target", "required"],
        "description": "Optional provider verification requirement (does not grant device or build permissions). Persisted across rework, rebase, resume and merge checks.",
        "properties": {
            "target": { "type": "string", "minLength": 1, "maxLength": 128 },
            "required": {
                "type": "array",
                "minItems": 1,
                "uniqueItems": true,
                "items": { "type": "string", "enum": ["build", "deploy", "device-check", "feature-check"] }
            }
        }
    });
    props["section"] = json!({"type":"string","enum":["summary","verify","review","files","evidence","task"],"description":"result only, requires dispatch_id. task returns the persistent requirement record with revisions and progress"});
    props["evidence_digest"] = json!({"type":"string","description":"inspect with candidate for external patches"});
    props["external_repo"] = json!({"type":"string","description":"diff only the named external repository"});
    props["reviewer_access"] = json!({"type":"string","enum":["prompt","restricted"],"description":"restricted requires ACP and Linux bwrap, rejects non-read permission requests"});
    props["strict_files"] = json!({ "type": "boolean", "description": "Restrict this round to relative files_hint paths. Earlier work is preserved." });
    props["task_id"] = json!({"type":"string","description":"Task ID for stats or optional guard for finish, which directly integrates Main edits."});
    props["attempt"] = json!({"type":"boolean","description":"Show only changes in this worker rework round."});
    props["expected_tree"] =
        json!({"type":"string","description":"Fingerprint from the latest checkout preview. Include dispatch_id."});
    props["live"] = json!({"type":"boolean","description":"For diff, inspect the current isolated worktree against its base. Omit to review the pinned candidate."});
    props["candidate"] = json!({"type":"string","description":"Expected isolated candidate commit"});
    props["commit"] = json!({"type":"string","description":"Landed commit SHA for manual integration"});
    json!({
        "name": "h2_pair",
        "description": "Prefer dispatch with wait=false. Use wait or inbox with dispatch_id and after cursor. Answer open questions via reply with dispatch_id, task_rev, reply_to and text. For proposals include selected. Decisions clarify only. If canResume, explicitly resume with dispatch_id and task_rev after all decisions. Use steer for changed requirements. Use compact status for activeTask.nextActions, blockers and reviewerEnabled. Main decides scope, delegation and review. Legacy plan returns compact status. Use explore for read-only investigation (default: bound worker and isolated checkout; restricted: fresh sandboxed ACP), dispatch for coding, inspect for read receipts and stats for usage. Check worker reports, review and cumulative diff before explicit worker merge. After takeover, finish integrates Main edits directly. Read retained details with result by dispatch_id.",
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
    fn wake_main_is_explicit_in_async_dispatch() {
        let args = json!({"action":"dispatch","task":"fixture","wait":false,"wake_main":true});
        invoke(Some("a7"), args, &|method, params| {
            assert_eq!(method, "pair.dispatch");
            assert_eq!(params, json!({"caller":"a7","task":"fixture","wait":false,"wakeMain":true}));
            Ok(json!({}))
        })
        .unwrap();
    }

    #[test]
    fn compact_and_result_use_existing_methods_without_forwarding_display_options() {
        let call = |method: &str, params: Value| {
            assert_eq!(method, "pair.get");
            assert_eq!(params, json!({"caller":"a7","main":"t2"}));
            Ok(json!({"bound":true,"binding":{"history":[{"id":"dp","verify":{"ok":true,"output":"test log"}}]}}))
        };
        let args = json!({"action":"result","main":"t2","dispatch_id":"dp","section":"verify"});
        let part = invoke(Some("a7"), args, &call).unwrap();
        assert_eq!(part["verify"]["output"], "test log");
        let brief = invoke(Some("a7"), json!({"action":"status","main":"t2","compact":true}), &call).unwrap();
        assert!(brief["binding"].get("history").is_none());
        assert_eq!(brief["binding"]["latest"]["verify"]["ok"], true);
        let never = |_: &str, _: Value| panic!("invalid display options must fail before RPC");
        for invalid in [
            json!({"action":"result"}),
            json!({"action":"result","dispatch_id":"dp","section":"other"}),
            json!({"action":"dispatch","section":"files"}),
            json!({"action":"merge","compact":true}),
        ] {
            assert!(invoke(None, invalid, &never).is_err());
        }
    }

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
        for action in ["takeover", "finish"] {
            assert!(def["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap().iter().any(|x| x == action));
            let args = json!({"action":action,"task_id":"dp_1","dispatch_id":"dp_2"});
            let (method, params) = route_with_role(Some("a1"), &args, None).unwrap();
            assert_eq!(method, if action == "finish" { "pair.finish" } else { "pair.takeover" });
            assert_eq!(params["taskId"], "dp_1");
            assert_eq!(params["dispatchId"], "dp_2");
            for role in ["sub", "reviewer"] {
                assert!(route_with_role(None, &args, Some(role)).is_err());
            }
        }
    }

    #[test]
    fn from_dirty_is_aliased_and_advertised() {
        let (method, params) =
            route_with_role(Some("a7"), &json!({"action":"dispatch","task":"t","from_dirty":true}), None).unwrap();
        assert_eq!(method, "pair.dispatch");
        assert_eq!(params["fromDirty"], true);
        let def = pair_tool_definition();
        assert_eq!(def["inputSchema"]["properties"]["from_dirty"]["type"], "boolean");
    }

    #[test]
    fn slice_out_of_scope_and_allow_large_are_aliased_and_advertised() {
        let (method, params) = route_with_role(
            Some("a7"),
            &json!({
                "action": "dispatch",
                "task": "slice 1",
                "out_of_scope": "no docs",
                "allow_large": true,
                "slice": {"index": 1, "total": 3, "label": "types", "plan_summary": "plan"}
            }),
            None,
        )
        .unwrap();
        assert_eq!(method, "pair.dispatch");
        assert_eq!(params["outOfScope"], "no docs");
        assert_eq!(params["allowLarge"], true);
        assert_eq!(params["slice"]["index"], 1);
        assert_eq!(params["slice"]["plan_summary"], "plan");
        let def = pair_tool_definition();
        let props = &def["inputSchema"]["properties"];
        assert_eq!(props["out_of_scope"]["type"], "string");
        assert_eq!(props["allow_large"]["type"], "boolean");
        assert_eq!(props["slice"]["type"], "object");
        assert_eq!(props["slice"]["properties"]["index"]["type"], "integer");
        assert_eq!(props["slice"]["properties"]["plan_summary"]["type"], "string");
        assert_eq!(props["slice"]["required"], json!(["index"]));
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
            &json!({ "action": "dispatch", "new_task": true, "strict_files": true, "reviewer_agent": "claude", "review_mode": "force" }),
            None,
        )
        .unwrap();
        assert_eq!(method, "pair.dispatch");
        assert_eq!(params["caller"], "a7");
        assert_eq!(params["newTask"], true);
        assert_eq!(params["strictFiles"], true);
        assert_eq!(params["reviewerAgent"], "claude");
        assert_eq!(params["reviewMode"], "force");

        // The advertised tool schema exposes the review_mode enum.
        let def = pair_tool_definition();
        for key in ["strict_files", "new_task"] {
            assert_eq!(def["inputSchema"]["properties"][key]["type"], "boolean");
        }
        let rm = &def["inputSchema"]["properties"]["review_mode"];
        assert_eq!(rm["type"], "string");
        assert_eq!(rm["enum"], json!(["auto", "force", "skip"]), "{def}");
    }

    #[test]
    fn clear_and_compact_are_main_only_and_accept_focus_aliases() {
        let def = pair_tool_definition();
        let actions = def["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap();
        assert!(actions.iter().any(|v| v == "clear") && actions.iter().any(|v| v == "compact"));
        let (method, params) = route_with_role(
            Some("a1"),
            &json!({"action": "compact", "instructions": "keep the API", "timeout": 30}),
            None,
        )
        .unwrap();
        assert_eq!(method, "pair.compact");
        assert_eq!(params["focus"], "keep the API");
        assert_eq!(params["timeout"], 30);
        let (method, _) = route_with_role(Some("t1"), &json!({"action": "clear", "timeout": 10}), None).unwrap();
        assert_eq!(method, "pair.clear");
        for role in ["sub", "reviewer", "explorer"] {
            assert!(route_with_role(None, &json!({"action": "clear"}), Some(role)).is_err(), "{role}");
            assert!(route_with_role(None, &json!({"action": "compact", "focus": "x"}), Some(role)).is_err(), "{role}");
        }
    }

    #[test]
    fn compact_flag_rejects_non_booleans_and_the_context_action() {
        let never = |_: &str, _: Value| panic!("invalid compact must fail before RPC");
        let bad = invoke(Some("a1"), json!({"action": "status", "compact": "yes"}), &never).unwrap_err();
        assert_eq!(bad.message, "compact must be boolean");
        let mixed =
            invoke(Some("a1"), json!({"action": "compact", "compact": true, "focus": "keep"}), &never).unwrap_err();
        assert_eq!(mixed.message, "compact requires status or dispatch");
        let sent = invoke(Some("a1"), json!({"action": "compact", "focus": "keep"}), &|method, params| {
            assert_eq!(method, "pair.compact");
            assert_eq!(params["focus"], "keep");
            assert!(params.get("compact").is_none());
            Ok(json!({}))
        })
        .unwrap();
        assert!(sent.get("compact").is_none());
    }
    #[test]
    fn split_guard_aliases_route_to_split_guard_mode() {
        for key in ["split_guard_mode", "split_guard"] {
            let (method, params) =
                route_with_role(Some("a1"), &json!({"action": "config", key: "warn"}), None).unwrap();
            assert_eq!(method, "pair.config.get");
            assert_eq!(params["splitGuardMode"], "warn");
            assert!(params.get(key).is_none());
        }
    }
}
