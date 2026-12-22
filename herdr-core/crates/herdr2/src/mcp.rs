//! Built-in stdio MCP server (`h2 mcp`), auto-injected into ACP agents by default.

use crate::client;
use crate::paths::Paths;
use crate::rpc::RpcError;
use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Framing {
    ContentLength,
    Ndjson,
}

/// Serves MCP JSON-RPC 2.0 over stdin/stdout, auto-detecting Content-Length vs NDJSON framing.
pub fn serve_stdio() -> Result<(), RpcError> {
    serve_stdio_profile(None)
}

/// Serves MCP JSON-RPC 2.0 for the requested tool surface profile (`None`/`"default"`, `"pair-main"` or `"pair-worker"`).
pub fn serve_stdio_profile(profile: Option<&str>) -> Result<(), RpcError> {
    let effective = profile
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("H2_MCP_PROFILE").ok().map(|s| s.trim().to_ascii_lowercase()));
    let stdin = io::stdin();
    let stdout = io::stdout();
    let profile = match effective.as_deref() {
        Some("pair-worker") => Profile::Worker(crate::pair_worker_mcp::PairWorkerIdentity::from_env()?),
        Some("pair-main")
            if !crate::pair::mcp_tool::is_pair_child_env()
                && client::agent_id().or_else(client::terminal_id).is_some() =>
        {
            Profile::Main
        }
        Some("pair-main") => return Err(RpcError::invalid_params("pair-main requires a main session")),
        None | Some("default") | Some("") => Profile::Default,
        _ => return Err(RpcError::invalid_params("unknown MCP profile")),
    };
    let paths = Paths::from_env()?;
    let call = |method: &str, params: Value| {
        let stream = if matches!(profile, Profile::Default) {
            client::connect_or_start(&paths)?
        } else {
            client::connect_existing(&paths).ok_or_else(|| RpcError::new("unavailable", "Pair Core unavailable", ""))?
        };
        client::call(&stream, method, params).map_err(|e| client::explain_closed(&paths, e))
    };
    serve_streams(BufReader::new(stdin.lock()), stdout.lock(), &profile, &call)
        .map_err(|e| RpcError::internal(format!("mcp stdio failed: {e}")))
}

pub(crate) enum Profile {
    Default,
    Main,
    Worker(crate::pair_worker_mcp::PairWorkerIdentity),
}

pub(crate) fn serve_streams<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    profile: &Profile,
    call: &impl Fn(&str, Value) -> Result<Value, RpcError>,
) -> io::Result<()> {
    let mut framing: Option<Framing> = None;
    while let Some((msg, detected)) = read_message(&mut reader, framing)? {
        if framing.is_none() {
            framing = Some(detected);
        }
        let active_framing = framing.unwrap_or(detected);
        if let Some(reply) = handle_json_rpc(msg, profile, call) {
            write_message(&mut writer, &reply, active_framing)?;
        }
    }
    Ok(())
}

fn read_message<R: BufRead>(reader: &mut R, hint: Option<Framing>) -> io::Result<Option<(Value, Framing)>> {
    let mut first = String::new();
    loop {
        first.clear();
        if reader.read_line(&mut first)? == 0 {
            return Ok(None);
        }
        let trimmed = first.trim();
        if trimmed.is_empty() {
            continue;
        }
        if hint == Some(Framing::ContentLength) || first.to_ascii_lowercase().starts_with("content-length:") {
            let mut content_length: Option<usize> = parse_content_length(&first);
            let mut header = String::new();
            loop {
                header.clear();
                if reader.read_line(&mut header)? == 0 {
                    return Ok(None);
                }
                if header.trim().is_empty() {
                    break;
                }
                if let Some(len) = parse_content_length(&header) {
                    content_length = Some(len);
                }
            }
            let len = content_length
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length header"))?;
            let mut buf = vec![0u8; len];
            reader.read_exact(&mut buf)?;
            let val: Value = serde_json::from_slice(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(Some((val, Framing::ContentLength)));
        }
        let val: Value = serde_json::from_str(trimmed).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        return Ok(Some((val, Framing::Ndjson)));
    }
}

fn parse_content_length(line: &str) -> Option<usize> {
    let (k, v) = line.split_once(':')?;
    k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok()).flatten()
}

fn write_message<W: Write>(writer: &mut W, msg: &Value, framing: Framing) -> io::Result<()> {
    let json = serde_json::to_string(msg).map_err(io::Error::other)?;
    match framing {
        Framing::ContentLength => {
            write!(writer, "Content-Length: {}\r\n\r\n{}", json.len(), json)?;
        }
        Framing::Ndjson => {
            writer.write_all(json.as_bytes())?;
            writer.write_all(b"\n")?;
        }
    }
    writer.flush()
}

pub(crate) fn handle_json_rpc(
    msg: Value,
    profile: &Profile,
    call: &impl Fn(&str, Value) -> Result<Value, RpcError>,
) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str);
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    let Some(id) = id else {
        // Notification (e.g. notifications/initialized): no response.
        return None;
    };

    let name = match profile {
        Profile::Default => "herdr2",
        Profile::Main => "herdr2-pair-main",
        Profile::Worker(_) => "herdr2-pair-worker",
    };
    let result = match method {
        Some("initialize") => {
            let protocol = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2024-11-05");
            json!({
                "protocolVersion": protocol,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": name, "version": env!("CARGO_PKG_VERSION") }
            })
        }
        Some("ping") => json!({}),
        Some("tools/list") => json!({"tools": match profile {
            Profile::Default=>tool_definitions(),
            Profile::Main=>json!([crate::pair::mcp_tool::pair_tool_definition()]),
            Profile::Worker(_)=>crate::pair_worker_mcp::tool_definitions(),
        }}),
        Some("tools/call") => match profile {
            Profile::Worker(identity) => crate::pair_worker_mcp::dispatch_tool(&params, identity, call),
            Profile::Main if params["name"] != "h2_pair" => tool_error("pair-main exposes only h2_pair".into()),
            _ => dispatch_tool(&params, call),
        },
        Some(other) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("unknown MCP method {other:?}") }
            }));
        }
        None => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32600, "message": "invalid JSON-RPC request" }
            }));
        }
    };

    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn dispatch_tool(params: &Value, call: &impl Fn(&str, Value) -> Result<Value, RpcError>) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let me = client::agent_id().or_else(client::terminal_id);

    let rpc = match name {
        "h2_run" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            if let Some(me) = &me {
                if !obj.contains_key("parent") {
                    obj.insert("parent".into(), json!(me));
                }
                if !obj.contains_key("caller") {
                    obj.insert("caller".into(), json!(me));
                }
            }
            ("agent.run", Value::Object(obj))
        }
        "h2_send" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            if let Some(me) = &me {
                if !obj.contains_key("from") {
                    obj.insert("from".into(), json!(me));
                }
                if !obj.contains_key("caller") {
                    obj.insert("caller".into(), json!(me));
                }
            }
            ("agent.send", Value::Object(obj))
        }
        "h2_wait" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            if let Some(caller) = &me
                && !obj.contains_key("caller")
            {
                obj.insert("caller".into(), json!(caller));
            }
            ("agent.wait", Value::Object(obj))
        }
        "h2_read" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            if let Some(caller) = &me
                && !obj.contains_key("caller")
            {
                obj.insert("caller".into(), json!(caller));
            }
            ("agent.read", Value::Object(obj))
        }
        "h2_handoff" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            if let Some(caller) = &me
                && !obj.contains_key("caller")
            {
                obj.insert("caller".into(), json!(caller));
            }
            ("agent.handoff", Value::Object(obj))
        }
        "h2_ls" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            if !obj.contains_key("labels")
                && let Some(raw) = obj.remove("label").and_then(|v| v.as_str().map(str::to_string))
                && let Some((k, v)) = raw.split_once('=')
                && !k.is_empty()
            {
                obj.insert("labels".into(), json!({ k: v }));
            }
            ("agent.list", Value::Object(obj))
        }
        "h2_approve" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            if let Some(caller) = &me
                && !obj.contains_key("caller")
            {
                obj.insert("caller".into(), json!(caller));
            }
            ("agent.approve", Value::Object(obj))
        }
        "h2_deny" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            if let Some(caller) = &me
                && !obj.contains_key("caller")
            {
                obj.insert("caller".into(), json!(caller));
            }
            ("agent.deny", Value::Object(obj))
        }
        "h2_answer" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            if let Some(caller) = &me
                && !obj.contains_key("caller")
            {
                obj.insert("caller".into(), json!(caller));
            }
            ("agent.answer", Value::Object(obj))
        }
        "h2_im_send" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            for (snake, camel) in [("account_id", "accountId"), ("peer_id", "peerId")] {
                if !obj.contains_key(camel)
                    && let Some(v) = obj.remove(snake)
                {
                    obj.insert(camel.into(), v);
                }
            }
            ("im.send", Value::Object(obj))
        }
        "h2_cron" => {
            let mut obj = args.as_object().cloned().unwrap_or_default();
            let action = obj.remove("action").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            let in_cron = std::env::var_os("H2_CRON_JOB_ID").is_some_and(|v| !v.is_empty());
            if in_cron && matches!(action.as_str(), "create" | "edit" | "run" | "resume") {
                return tool_error(
                    "cron mutation/trigger actions are disabled inside scheduled cron runs to prevent runaway recursion"
                        .into(),
                );
            }
            let method = match action.as_str() {
                "list" | "ls" => "cron.list",
                "get" => "cron.get",
                "create" | "add" => "cron.create",
                "edit" | "update" => "cron.edit",
                "pause" => "cron.pause",
                "resume" => "cron.resume",
                "run" => {
                    if let Some(caller) = &me
                        && !obj.contains_key("caller")
                    {
                        obj.insert("caller".into(), json!(caller));
                    }
                    "cron.run"
                }
                "cancel" => "cron.cancel",
                "remove" | "rm" | "delete" => "cron.rm",
                "runs" | "history" => "cron.runs",
                "run_trash" => "cron.run_trash",
                "run_restore" => "cron.run_restore",
                "run_purge" => "cron.run_purge",
                "runs_empty_trash" => "cron.runs_empty_trash",
                "output" => "cron.output",
                "status" => "cron.status",
                "optimize_schedule" => "cron.optimize_schedule",
                other => {
                    return tool_error(format!(
                        "unknown h2_cron action {other:?} (use list, get, create, edit, pause, resume, run, cancel, remove, runs, run_trash, run_restore, run_purge, runs_empty_trash, output, status, optimize_schedule)"
                    ));
                }
            };
            (method, Value::Object(obj))
        }
        "h2_pair" => return tool_response(crate::pair::mcp_tool::invoke(me.as_deref(), args, call)),
        other => {
            return tool_error(format!("unknown tool {other:?}"));
        }
    };

    tool_response(call(rpc.0, rpc.1))
}

pub(crate) fn tool_response(response: Result<Value, RpcError>) -> Value {
    match response {
        Ok(res) => {
            let text = serde_json::to_string_pretty(&res).unwrap_or_else(|_| res.to_string());
            json!({ "content": [{ "type": "text", "text": text }], "isError": false })
        }
        Err(err) => {
            let msg = if err.hint.is_empty() {
                format!("{}: {}", err.kind, err.message)
            } else {
                format!("{}: {} ({})", err.kind, err.message, err.hint)
            };
            tool_error(msg)
        }
    }
}

pub(crate) fn tool_error(text: String) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

fn tool_definitions() -> Value {
    let mut tools = json!([
        {
            "name": "h2_run",
            "description": "Start a subordinate ACP agent session (preset or custom command). Child sessions stay warm after a turn and auto-exit when their parent closes; check h2_ls and prefer reusing an existing idle child via h2_send for related follow-up tasks instead of spawning a new session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "Preset name (claude, codex, gemini, opencode, etc.) or command string" },
                    "argv": { "type": "array", "items": { "type": "string" }, "description": "Explicit command argv if agent is omitted" },
                    "prompt": { "type": "string", "description": "Initial prompt queued immediately" },
                    "name": { "type": "string", "description": "Unique name for addressing this agent" },
                    "cwd": { "type": "string", "description": "Working directory" },
                    "model": { "type": "string" },
                    "mode": { "type": "string" },
                    "permissions": {
                        "type": "string",
                        "enum": ["approve-all", "approve-reads", "deny-all", "ask", "dangerously-skip-permissions", "bypassPermissions"]
                    },
                    "dangerously_skip_permissions": {
                        "type": "boolean",
                        "description": "Skip all permission checks (sets approve-all policy and bypassPermissions session mode when supported)"
                    },
                    "system_prompt": { "type": "string" },
                    "no_mcp": { "type": "boolean" },
                    "on": { "type": "string" },
                    "wait": { "type": "boolean" },
                    "timeout": { "type": "number" },
                    "keep": { "type": "boolean" },
                    "rm": { "type": "boolean" },
                    "no_notify": { "type": "boolean" }
                }
            }
        },
        {
            "name": "h2_send",
            "description": "Queue a text or multimodal prompt (images, resources, resource links) for a live ACP agent, reusing its warm session context and prompt cache for follow-up tasks (cannot target PTY terminals; terminal agents receive ACP results via h2 wait).",
            "inputSchema": {
                "type": "object",
                "required": ["agent"],
                "properties": {
                    "agent": { "type": "string" },
                    "text": { "type": "string", "description": "Prompt text (may be empty if content blocks are provided)" },
                    "content": {
                        "type": "array",
                        "description": "Optional ACP multimodal content blocks (image, audio, resource, resource_link, text)",
                        "items": { "type": "object" }
                    },
                    "steer": { "type": "boolean" },
                    "wait": { "type": "boolean" },
                    "timeout": { "type": "number" }
                }
            }
        },
        {
            "name": "h2_wait",
            "description": "Wait for an agent or children to finish their turn, block on permission, or exit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string" },
                    "children": { "type": "string", "enum": ["any", "all"] },
                    "output": { "type": "string" },
                    "timeout": { "type": "number" }
                }
            }
        },
        {
            "name": "h2_read",
            "description": "Read an agent's transcript (latest turn, --last assistant text, trailing history lines, or --from-turn/--to-turn slice).",
            "inputSchema": {
                "type": "object",
                "required": ["agent"],
                "properties": {
                    "agent": { "type": "string" },
                    "last": { "type": "boolean" },
                    "lines": { "type": "integer", "minimum": 1 },
                    "from_turn": { "type": "integer", "minimum": 1 },
                    "to_turn": { "type": "integer", "minimum": 1 },
                    "wait": { "type": "boolean" },
                    "timeout": { "type": "number" }
                }
            }
        },
        {
            "name": "h2_handoff",
            "description": "Hand off, fork, open a side chat, or merge back session context across ACP and PTY agents.",
            "inputSchema": {
                "type": "object",
                "required": ["source"],
                "properties": {
                    "source": { "type": "string" },
                    "kind": { "type": "string", "enum": ["handoff", "fork", "side-chat"] },
                    "preset": { "type": "string" },
                    "pty": { "type": "boolean" },
                    "into": { "type": "string" },
                    "from_turn": { "type": "integer", "minimum": 1 },
                    "to_turn": { "type": "integer", "minimum": 1 },
                    "prompt": { "type": "string" },
                    "note": { "type": "string" },
                    "cwd": { "type": "string", "description": "Working dir path on the target device (`on`)" },
                    "name": { "type": "string" },
                    "model": { "type": "string" },
                    "keep": { "type": "boolean" },
                    "wait": { "type": "boolean" },
                    "timeout": { "type": "number" }
                }
            }
        },
        {
            "name": "h2_ls",
            "description": "List active (and optionally finished) agents.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "all": { "type": "boolean" },
                    "labels": { "type": "object", "additionalProperties": { "type": "string" } }
                }
            }
        },
        {
            "name": "h2_approve",
            "description": "Approve a blocked agent's pending ACP permission request.",
            "inputSchema": {
                "type": "object",
                "required": ["agent"],
                "properties": {
                    "agent": { "type": "string" },
                    "option": { "type": "string" }
                }
            }
        },
        {
            "name": "h2_deny",
            "description": "Deny a blocked agent's pending ACP permission request.",
            "inputSchema": {
                "type": "object",
                "required": ["agent"],
                "properties": {
                    "agent": { "type": "string" },
                    "option": { "type": "string" }
                }
            }
        },
        {
            "name": "h2_answer",
            "description": "Answer or cancel a blocked agent's pending ACP question prompt (`elicitation/create`).",
            "inputSchema": {
                "type": "object",
                "required": ["agent"],
                "properties": {
                    "agent": { "type": "string" },
                    "answer": { "type": "string", "description": "1-based option index, option label, or custom reply" },
                    "content": { "type": "object", "description": "Structured map of question IDs to selected/custom values" },
                    "cancel": { "type": "boolean" }
                }
            }
        },
        cron_tool_definition(),
        im_send_tool_definition(),
    ]);
    if !crate::pair::mcp_tool::is_pair_child_env()
        && let Some(arr) = tools.as_array_mut()
    {
        arr.push(crate::pair::mcp_tool::pair_tool_definition());
    }
    tools
}

fn cron_tool_definition() -> Value {
    let props = json!({
        "action": {
            "type": "string",
            "enum": ["list", "get", "create", "edit", "pause", "resume", "run", "cancel", "remove", "runs", "run_trash", "run_restore", "run_purge", "runs_empty_trash", "output", "status", "optimize_schedule"]
        },
        "job": { "type": "string", "description": "Task ref ('#1', '<machine>/#1', ID, prefix, or name)" },
        "schedule": { "type": "string", "description": "Schedule: 'manual'/'手动执行' (manual trigger only), natural language ('每天早上9点', '工作日 9:30', 'every monday 9am', 'every 2h', 'in 15m'), 5-field cron ('0 9 * * *'), or ISO-8601 timestamp" },
        "prompt": { "type": "string", "description": "Task prompt (or optional extra note when action='run')" },
        "name": { "type": "string" },
        "kind": { "type": "string", "enum": ["acp", "cli"], "description": "Execution plane: acp (default) or cli" },
        "agent": { "type": "string", "description": "Preset (claude, codex, agy, hermes, zcode, ...) or template name" },
        "argv": { "type": "array", "items": { "type": "string" } },
        "line": { "type": "string", "description": "Shell command line for kind=cli" },
        "cwd": { "type": "string", "description": "Working dir path on the target device (`on`)" },
        "model": { "type": "string" },
        "effort": { "type": "string" },
        "mode": { "type": "string", "description": "For action='run': 'current' (default, execute inline in the current Agent session) or 'new' (spawn a fresh Agent session for multi-task orchestration). For create/edit: optional ACP session mode override." },
        "target": { "type": "string", "description": "Existing live agent (a*) or terminal (t*) to dispatch into" },
        "keep_session": { "type": "boolean" },
        "reuse_session": { "type": "boolean" },
        "continuity": { "type": "boolean" },
        "context_from": { "type": "array", "items": { "type": "string" } },
        "repeat": { "type": "integer" },
        "timezone": { "type": "string" },
        "grace_minutes": { "type": "integer" },
        "catch_up": { "type": "boolean" },
        "timeout_secs": { "type": "integer" },
        "notify_im_account": { "type": "string", "description": "IM bot account ID ('feishu' or 'auto') to notify after runs" },
        "notify_im_peer": { "type": "string", "description": "IM peer/chat ID ('oc_...'/'ou_...') to notify (defaults to last active peer)" },
        "notify_im_on": { "type": "string", "enum": ["always", "failure", "off"], "description": "IM notify policy: 'always' (default), 'failure', or 'off'" },
        "paused": { "type": "boolean" },
        "run_now": { "type": "boolean" },
        "wait": { "type": "boolean" },
        "all": { "type": "boolean" },
        "here_only": { "type": "boolean", "description": "Only list local tasks/runs without aggregating remote devices" },
        "trash": { "type": "boolean" },
        "force": { "type": "boolean" },
        "run_id": { "type": "string" },
        "limit": { "type": "integer" },
        "reason": { "type": "string" },
        "on": { "type": "string", "description": "Target device (`local` or remote machine from `h2 machine ls`)" }
    });
    json!({
        "name": "h2_cron",
        "description": "Manage manual, recurring, or one-shot ACP/CLI tasks across local and remote devices (`on`: 'local' or machine name; `job` also accepts '<machine>/#1'). `list`/`runs` aggregate all connected devices unless `on` or `here_only` is set. For `run`, `mode` defaults to 'current' (inline) or 'new' (spawn fresh Agent).",
        "inputSchema": {
            "type": "object",
            "required": ["action"],
            "properties": props
        }
    })
}

fn im_send_tool_definition() -> Value {
    json!({
        "name": "h2_im_send",
        "description": "Send a message via Herdr2's own native IM Bot channel (Feishu/Lark, etc.). Automatically splits long Markdown messages. Prefer this over external scripts or credentials.",
        "inputSchema": {
            "type": "object",
            "required": ["text"],
            "properties": {
                "text": { "type": "string", "description": "Message text to send (Markdown supported)" },
                "account_id": { "type": "string", "description": "Optional IM bot account ID (e.g. 'feishu' or 'auto'); defaults to auto-selecting an online bot preferring Feishu" },
                "peer_id": { "type": "string", "description": "Optional target chat/user ID (e.g. Feishu chat_id 'oc_...' or open_id 'ou_...'); defaults to the bot's last active peer" },
                "on": { "type": "string", "description": "Optional target remote machine name (`h2 machine ls`)" }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_ndjson_and_content_length_framing() {
        let reqs = format!(
            "{}\n{}\n",
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        );
        let mut out = Vec::new();
        serve_streams(BufReader::new(reqs.as_bytes()), &mut out, &Profile::Default, &|_, _| Ok(json!({}))).unwrap();
        let reply: Value = serde_json::from_str(std::str::from_utf8(&out).unwrap().trim()).unwrap();
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["result"]["serverInfo"]["name"], "herdr2");

        let body = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}).to_string();
        let framed = format!("Content-Length: {}\r\n\r\n{}", body.len(), body);
        let mut framed_out = Vec::new();
        serve_streams(BufReader::new(framed.as_bytes()), &mut framed_out, &Profile::Default, &|_, _| Ok(json!({})))
            .unwrap();
        let text = std::str::from_utf8(&framed_out).unwrap();
        assert!(text.starts_with("Content-Length: "));
        let (_, json_part) = text.split_once("\r\n\r\n").unwrap();
        let list: Value = serde_json::from_str(json_part).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 12);
        assert!(tools.iter().any(|t| t["name"] == "h2_handoff"));
        assert!(tools.iter().any(|t| t["name"] == "h2_answer"));
        assert!(tools.iter().any(|t| t["name"] == "h2_cron"));
        assert!(tools.iter().any(|t| t["name"] == "h2_im_send"));
        assert!(tools.iter().any(|t| t["name"] == "h2_pair"));
    }

    #[test]
    fn routes_tool_calls_to_agent_rpc_methods() {
        let seen = std::cell::RefCell::new(Vec::new());
        let call = |method: &str, params: Value| {
            seen.borrow_mut().push((method.to_string(), params));
            Ok(json!({ "ok": true }))
        };
        let req = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": { "name": "h2_send", "arguments": { "agent": "a1", "text": "go", "steer": true } }
        });
        let resp = handle_json_rpc(req, &Profile::Default, &call).unwrap();
        assert_eq!(resp["result"]["isError"], false);
        {
            let seen_ref = seen.borrow();
            assert_eq!(seen_ref.len(), 1);
            assert_eq!(seen_ref[0].0, "agent.send");
            assert_eq!(seen_ref[0].1["agent"], "a1");
            assert_eq!(seen_ref[0].1["steer"], true);
        }

        let im_req = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "h2_im_send",
                "arguments": { "account_id": "feishu", "peer_id": "oc_123", "text": "hello" }
            }
        });
        let im_resp = handle_json_rpc(im_req, &Profile::Default, &call).unwrap();
        assert_eq!(im_resp["result"]["isError"], false);
        let seen_ref = seen.borrow();
        assert_eq!(seen_ref[1].0, "im.send");
        assert_eq!(seen_ref[1].1["accountId"], "feishu");
        assert_eq!(seen_ref[1].1["peerId"], "oc_123");
        assert_eq!(seen_ref[1].1["text"], "hello");
    }
}
