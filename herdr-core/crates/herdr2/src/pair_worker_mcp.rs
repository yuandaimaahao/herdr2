//! Restricted stdio MCP server profile (`h2 mcp --profile pair-worker`).
//!
//! Exposes only the five Pair worker tools (`pair_task`, `pair_progress`, `pair_ask`,
//! `pair_inbox`, `pair_finish`). Worker identity comes solely from the assigned Pair
//! environment (`H2_PAIR_ROLE=sub`, `H2_PAIR_MAIN`, `H2_PAIR_RECEIPT_KEY`, and caller
//! agent/terminal id) and may never be overridden by tool arguments.

use crate::client;
use crate::mcp::{self, Framing};
use crate::pair::types::PairReceiptBody;
use crate::rpc::RpcError;
use serde_json::{Map, Value, json};
use std::fmt;
use std::io::{self, BufRead, Write};

const MAX_RECEIPT_BYTES: usize = 16 * 1024;

/// Verified local environment identity for a Pair worker MCP session.
pub(crate) struct PairWorkerIdentity {
    pub main: String,
    pub caller: String,
    key: String,
}

impl fmt::Debug for PairWorkerIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairWorkerIdentity")
            .field("main", &self.main)
            .field("caller", &self.caller)
            .field("key", &"<redacted>")
            .finish()
    }
}

impl PairWorkerIdentity {
    /// Loads worker identity from the same environment variables as `h2 pair receipt`.
    pub(crate) fn from_env() -> Result<Self, RpcError> {
        let role = std::env::var("H2_PAIR_ROLE").ok();
        let main = std::env::var("H2_PAIR_MAIN").ok();
        let key = std::env::var("H2_PAIR_RECEIPT_KEY").ok();
        let caller = client::agent_id().or_else(client::terminal_id);
        Self::from_parts(role.as_deref(), main.as_deref(), caller.as_deref(), key.as_deref())
    }

    pub(crate) fn from_parts(
        role: Option<&str>,
        main: Option<&str>,
        caller: Option<&str>,
        key: Option<&str>,
    ) -> Result<Self, RpcError> {
        let invalid = || RpcError::invalid_params("pair-worker MCP requires the assigned Pair worker environment");
        if role != Some("sub") {
            return Err(RpcError::invalid_params("pair-worker MCP requires H2_PAIR_ROLE=sub"));
        }
        let main = main.map(str::trim).filter(|s| !s.is_empty()).ok_or_else(invalid)?;
        let caller = caller
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| RpcError::invalid_params("pair-worker MCP requires a Pair worker caller address"))?;
        let key = key.filter(|s| !s.trim().is_empty()).ok_or_else(invalid)?;
        Ok(Self { main: main.to_string(), caller: caller.to_string(), key: key.to_string() })
    }

    fn redact(&self, text: &str) -> String {
        if !self.key.is_empty() && text.contains(&self.key) {
            text.replace(&self.key, "[REDACTED]")
        } else {
            text.to_string()
        }
    }

    fn contains_key(&self, text: &str) -> bool {
        !self.key.is_empty() && text.contains(&self.key)
    }
}

pub(crate) fn serve_streams<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    identity: &PairWorkerIdentity,
    call: &impl Fn(&str, Value) -> Result<Value, RpcError>,
) -> io::Result<()> {
    let mut framing: Option<Framing> = None;
    while let Some((msg, detected)) = mcp::read_message(&mut reader, framing)? {
        if framing.is_none() {
            framing = Some(detected);
        }
        let active_framing = framing.unwrap_or(detected);
        if let Some(reply) = handle_json_rpc(msg, identity, call) {
            mcp::write_message(&mut writer, &reply, active_framing)?;
        }
    }
    Ok(())
}

pub(crate) fn handle_json_rpc(
    msg: Value,
    identity: &PairWorkerIdentity,
    call: &impl Fn(&str, Value) -> Result<Value, RpcError>,
) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(Value::as_str);
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    let result = match method {
        Some("initialize") => {
            let protocol = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2024-11-05");
            json!({
                "protocolVersion": protocol,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "herdr2-pair-worker", "version": env!("CARGO_PKG_VERSION") }
            })
        }
        Some("ping") => json!({}),
        Some("tools/list") => json!({ "tools": tool_definitions() }),
        Some("tools/call") => dispatch_tool(&params, identity, call),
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

fn dispatch_tool(
    params: &Value,
    identity: &PairWorkerIdentity,
    call: &impl Fn(&str, Value) -> Result<Value, RpcError>,
) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

    let mapped = match name {
        "pair_task" => build_worker_request("task", &args, identity, &[], &[]),
        "pair_progress" => build_worker_request("progress", &args, identity, &["messageId", "text"], &[]),
        "pair_ask" => build_worker_request("ask", &args, identity, &["messageId", "text"], &[]),
        "pair_inbox" => build_worker_request("inbox", &args, identity, &[], &["after"]),
        "pair_finish" => build_receipt_request(&args, identity),
        other => return mcp::tool_error(identity.redact(&format!("unknown tool {other:?}"))),
    };

    match mapped {
        Ok((method, body)) => redact_tool_response(mcp::tool_response(call(method, body)), identity),
        Err(msg) => mcp::tool_error(identity.redact(&msg)),
    }
}

fn redact_tool_response(mut resp: Value, identity: &PairWorkerIdentity) -> Value {
    if let Some(items) = resp.get_mut("content").and_then(Value::as_array_mut) {
        for item in items {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                let cleaned = identity.redact(text);
                item["text"] = Value::String(cleaned);
            }
        }
    }
    resp
}

fn build_worker_request(
    action: &str,
    args: &Value,
    identity: &PairWorkerIdentity,
    required_strings: &[&str],
    optional_ints: &[&str],
) -> Result<(&'static str, Value), String> {
    let obj = args.as_object().ok_or_else(|| "tool arguments must be a JSON object".to_string())?;
    let base_fields = ["dispatchId", "taskId", "taskRev", "bindingEpoch"];
    for key in obj.keys() {
        let allowed = base_fields.contains(&key.as_str())
            || required_strings.contains(&key.as_str())
            || optional_ints.contains(&key.as_str());
        if !allowed {
            return Err(format!("unexpected argument {key:?}"));
        }
    }

    let dispatch_id = req_string(obj, "dispatchId", identity)?;
    let task_id = req_string(obj, "taskId", identity)?;
    let task_rev = req_u64(obj, "taskRev")?;
    let binding_epoch = req_u64(obj, "bindingEpoch")?;

    let mut payload = Map::new();
    payload.insert("main".into(), json!(identity.main));
    payload.insert("caller".into(), json!(identity.caller));
    payload.insert("key".into(), json!(identity.key));
    payload.insert("action".into(), json!(action));
    payload.insert("dispatchId".into(), json!(dispatch_id));
    payload.insert("taskId".into(), json!(task_id));
    payload.insert("taskRev".into(), json!(task_rev));
    payload.insert("bindingEpoch".into(), json!(binding_epoch));

    for field in required_strings {
        let val = req_string(obj, field, identity)?;
        payload.insert((*field).into(), json!(val));
    }
    for field in optional_ints {
        if let Some(raw) = obj.get(*field) {
            let n = raw.as_u64().ok_or_else(|| format!("argument {field:?} must be a non-negative integer"))?;
            payload.insert((*field).into(), json!(n));
        }
    }

    Ok(("pair.worker", Value::Object(payload)))
}

fn build_receipt_request(args: &Value, identity: &PairWorkerIdentity) -> Result<(&'static str, Value), String> {
    if !args.is_object() {
        return Err("pair_finish arguments must be a JSON object".into());
    }
    let report: PairReceiptBody =
        serde_json::from_value(args.clone()).map_err(|_| "invalid Pair receipt body".to_string())?;
    let encoded = serde_json::to_string(&report).map_err(|_| "invalid Pair receipt body".to_string())?;
    if encoded.len() > MAX_RECEIPT_BYTES {
        return Err("receipt exceeds 16 KiB".into());
    }
    if identity.contains_key(&encoded) {
        return Err("receipt must not contain environment key".into());
    }
    Ok((
        "pair.receipt",
        json!({
            "main": identity.main,
            "caller": identity.caller,
            "key": identity.key,
            "report": report,
        }),
    ))
}

fn req_string(obj: &Map<String, Value>, field: &str, identity: &PairWorkerIdentity) -> Result<String, String> {
    let val = obj
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("argument {field:?} must be a non-empty string"))?;
    if identity.contains_key(val) {
        return Err(format!("argument {field:?} must not contain environment key"));
    }
    Ok(val.to_string())
}

fn req_u64(obj: &Map<String, Value>, field: &str) -> Result<u64, String> {
    obj.get(field).and_then(Value::as_u64).ok_or_else(|| format!("argument {field:?} must be a non-negative integer"))
}

pub(crate) fn tool_definitions() -> Value {
    json!([
        {
            "name": "pair_task",
            "description": "Read the current assigned Pair task, constraints, and revision from Core.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["dispatchId", "taskId", "taskRev", "bindingEpoch"],
                "properties": {
                    "dispatchId": { "type": "string", "minLength": 1 },
                    "taskId": { "type": "string", "minLength": 1 },
                    "taskRev": { "type": "integer", "minimum": 0 },
                    "bindingEpoch": { "type": "integer", "minimum": 0 }
                }
            }
        },
        {
            "name": "pair_progress",
            "description": "Report a concise milestone or status update for the current Pair task.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["dispatchId", "taskId", "taskRev", "bindingEpoch", "messageId", "text"],
                "properties": {
                    "dispatchId": { "type": "string", "minLength": 1 },
                    "taskId": { "type": "string", "minLength": 1 },
                    "taskRev": { "type": "integer", "minimum": 0 },
                    "bindingEpoch": { "type": "integer", "minimum": 0 },
                    "messageId": { "type": "string", "minLength": 1 },
                    "text": { "type": "string", "minLength": 1 }
                }
            }
        },
        {
            "name": "pair_ask",
            "description": "Send a non-blocking question to the main agent. Returns persistence acknowledgement; check pair_inbox later for the answer.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["dispatchId", "taskId", "taskRev", "bindingEpoch", "messageId", "text"],
                "properties": {
                    "dispatchId": { "type": "string", "minLength": 1 },
                    "taskId": { "type": "string", "minLength": 1 },
                    "taskRev": { "type": "integer", "minimum": 0 },
                    "bindingEpoch": { "type": "integer", "minimum": 0 },
                    "messageId": { "type": "string", "minLength": 1 },
                    "text": { "type": "string", "minLength": 1 }
                }
            }
        },
        {
            "name": "pair_inbox",
            "description": "Read replies and follow-up messages from the main agent for the current Pair task.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["dispatchId", "taskId", "taskRev", "bindingEpoch"],
                "properties": {
                    "dispatchId": { "type": "string", "minLength": 1 },
                    "taskId": { "type": "string", "minLength": 1 },
                    "taskRev": { "type": "integer", "minimum": 0 },
                    "bindingEpoch": { "type": "integer", "minimum": 0 },
                    "after": { "type": "integer", "minimum": 0 }
                }
            }
        },
        {
            "name": "pair_finish",
            "description": "Submit the completed PairReceiptBody report to Core (`pair.receipt`).",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["version", "taskId", "dispatchId", "bindingEpoch", "taskRev", "complete", "changed", "workerCheck"],
                "properties": {
                    "version": { "type": "integer", "enum": [1] },
                    "taskId": { "type": "string", "minLength": 1 },
                    "dispatchId": { "type": "string", "minLength": 1 },
                    "bindingEpoch": { "type": "integer", "minimum": 0 },
                    "taskRev": { "type": "integer", "minimum": 0 },
                    "complete": { "type": "boolean" },
                    "changed": { "type": "boolean" },
                    "head": { "type": ["string", "null"] },
                    "repos": { "type": "array", "items": { "type": "string" } },
                    "targets": { "type": "array", "items": { "type": "string" } },
                    "workerCheck": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["status"],
                        "properties": {
                            "status": { "type": "string", "enum": ["passed", "failed", "skipped"] },
                            "summary": { "type": "string" }
                        }
                    }
                }
            }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::BufReader;

    const TEST_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn test_identity() -> PairWorkerIdentity {
        PairWorkerIdentity::from_parts(Some("sub"), Some("t116"), Some("a7"), Some(TEST_KEY)).unwrap()
    }

    #[test]
    fn identity_requires_sub_role_main_caller_and_key_and_redacts_debug() {
        let id = test_identity();
        let dbg = format!("{id:?}");
        assert!(!dbg.contains(TEST_KEY));
        assert!(dbg.contains("<redacted>"));

        assert!(PairWorkerIdentity::from_parts(None, Some("t1"), Some("a1"), Some(TEST_KEY)).is_err());
        assert!(PairWorkerIdentity::from_parts(Some("main"), Some("t1"), Some("a1"), Some(TEST_KEY)).is_err());
        assert!(PairWorkerIdentity::from_parts(Some("reviewer"), Some("t1"), Some("a1"), Some(TEST_KEY)).is_err());
        assert!(PairWorkerIdentity::from_parts(Some("sub"), Some(""), Some("a1"), Some(TEST_KEY)).is_err());
        assert!(PairWorkerIdentity::from_parts(Some("sub"), Some("t1"), None, Some(TEST_KEY)).is_err());
        assert!(PairWorkerIdentity::from_parts(Some("sub"), Some("t1"), Some(" "), Some(TEST_KEY)).is_err());
        assert!(PairWorkerIdentity::from_parts(Some("sub"), Some("t1"), Some("a1"), Some("")).is_err());
        assert!(PairWorkerIdentity::from_parts(Some("sub"), Some("t1"), Some("a1"), None).is_err());
    }

    #[test]
    fn lists_only_five_pair_worker_tools() {
        let id = test_identity();
        let resp =
            handle_json_rpc(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}), &id, &|_, _| Ok(json!({})))
                .unwrap();
        let tools = resp["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, vec!["pair_task", "pair_progress", "pair_ask", "pair_inbox", "pair_finish"]);
        for forbidden in ["h2_pair", "h2_run", "h2_send", "drove_finish"] {
            assert!(!names.contains(&forbidden));
        }
    }

    #[test]
    fn routes_worker_actions_with_exact_fields() {
        let id = test_identity();
        let seen = RefCell::new(Vec::new());
        let call = |method: &str, params: Value| {
            seen.borrow_mut().push((method.to_string(), params));
            Ok(json!({"ok": true}))
        };

        let cases = [
            (
                "pair_task",
                json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 2, "bindingEpoch": 1}),
                json!({
                    "main": "t116", "caller": "a7", "key": TEST_KEY, "action": "task",
                    "dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 2, "bindingEpoch": 1
                }),
            ),
            (
                "pair_progress",
                json!({
                    "dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 2, "bindingEpoch": 1,
                    "messageId": "m_1", "text": "halfway"
                }),
                json!({
                    "main": "t116", "caller": "a7", "key": TEST_KEY, "action": "progress",
                    "dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 2, "bindingEpoch": 1,
                    "messageId": "m_1", "text": "halfway"
                }),
            ),
            (
                "pair_ask",
                json!({
                    "dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 2, "bindingEpoch": 1,
                    "messageId": "m_2", "text": "should I rename?"
                }),
                json!({
                    "main": "t116", "caller": "a7", "key": TEST_KEY, "action": "ask",
                    "dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 2, "bindingEpoch": 1,
                    "messageId": "m_2", "text": "should I rename?"
                }),
            ),
            (
                "pair_inbox",
                json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 2, "bindingEpoch": 1, "after": 5}),
                json!({
                    "main": "t116", "caller": "a7", "key": TEST_KEY, "action": "inbox",
                    "dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 2, "bindingEpoch": 1, "after": 5
                }),
            ),
            (
                "pair_inbox",
                json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 2, "bindingEpoch": 1}),
                json!({
                    "main": "t116", "caller": "a7", "key": TEST_KEY, "action": "inbox",
                    "dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 2, "bindingEpoch": 1
                }),
            ),
        ];

        for (idx, (name, args, _)) in cases.iter().enumerate() {
            let req = json!({
                "jsonrpc": "2.0",
                "id": idx + 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            });
            let resp = handle_json_rpc(req, &id, &call).unwrap();
            assert_eq!(resp["result"]["isError"], false, "tool {name} failed: {resp}");
        }

        let recorded = seen.borrow();
        assert_eq!(recorded.len(), cases.len());
        for (i, (_, _, expected)) in cases.iter().enumerate() {
            assert_eq!(recorded[i].0, "pair.worker");
            assert_eq!(recorded[i].1, *expected);
        }
    }

    #[test]
    fn routes_pair_finish_to_pair_receipt() {
        let id = test_identity();
        let seen = RefCell::new(Vec::new());
        let call = |method: &str, params: Value| {
            seen.borrow_mut().push((method.to_string(), params));
            Ok(json!({"dispatchId": "dp_1", "taskRev": 2, "digest": "abc"}))
        };

        let report = json!({
            "version": 1,
            "taskId": "tk_1",
            "dispatchId": "dp_1",
            "bindingEpoch": 1,
            "taskRev": 2,
            "complete": true,
            "changed": true,
            "head": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "repos": [],
            "targets": [],
            "workerCheck": { "status": "passed", "summary": "cargo test passed" }
        });
        let req = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": { "name": "pair_finish", "arguments": report }
        });
        let resp = handle_json_rpc(req, &id, &call).unwrap();
        assert_eq!(resp["result"]["isError"], false);

        let recorded = seen.borrow();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "pair.receipt");
        assert_eq!(recorded[0].1["main"], "t116");
        assert_eq!(recorded[0].1["caller"], "a7");
        assert_eq!(recorded[0].1["key"], TEST_KEY);
        assert_eq!(recorded[0].1["report"], report);
    }

    #[test]
    fn rejects_identity_overrides_extra_fields_and_invalid_types() {
        let id = test_identity();
        let called = RefCell::new(0usize);
        let call = |_: &str, _: Value| {
            *called.borrow_mut() += 1;
            Ok(json!({"ok": true}))
        };

        let bad_calls = [
            // Attempted identity overrides
            (
                "pair_task",
                json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0, "bindingEpoch": 1, "main": "evil"}),
            ),
            (
                "pair_task",
                json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0, "bindingEpoch": 1, "caller": "evil"}),
            ),
            (
                "pair_task",
                json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0, "bindingEpoch": 1, "key": "evil"}),
            ),
            (
                "pair_task",
                json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0, "bindingEpoch": 1, "action": "finish"}),
            ),
            // Non-integer / missing version fields
            ("pair_task", json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": "0", "bindingEpoch": 1})),
            ("pair_task", json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0, "bindingEpoch": 1.5})),
            ("pair_task", json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": -1, "bindingEpoch": 1})),
            ("pair_task", json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0})),
            // Missing messageId / text on ask and progress
            ("pair_ask", json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0, "bindingEpoch": 1, "text": "q"})),
            (
                "pair_progress",
                json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0, "bindingEpoch": 1, "messageId": "m"}),
            ),
            // Invalid cursor on inbox
            (
                "pair_inbox",
                json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0, "bindingEpoch": 1, "after": "5"}),
            ),
            // Extra field on pair_finish
            (
                "pair_finish",
                json!({
                    "version": 1, "taskId": "tk_1", "dispatchId": "dp_1", "bindingEpoch": 1, "taskRev": 0,
                    "complete": true, "changed": false, "workerCheck": { "status": "passed", "summary": "ok" },
                    "main": "evil"
                }),
            ),
            // Key embedded in tool arguments
            (
                "pair_ask",
                json!({"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0, "bindingEpoch": 1, "messageId": "m", "text": TEST_KEY}),
            ),
            // Forbidden/unknown tool
            ("h2_pair", json!({"action": "status"})),
            ("h2_run", json!({"agent": "codex"})),
        ];

        for (name, args) in bad_calls {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            });
            let resp = handle_json_rpc(req, &id, &call).unwrap();
            assert_eq!(resp["result"]["isError"], true, "expected error for {name} {args}");
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            assert!(!text.contains(TEST_KEY), "key leaked in error for {name}");
        }
        assert_eq!(*called.borrow(), 0, "invalid calls must not invoke RPC");
    }

    #[test]
    fn redacts_key_if_rpc_echoes_it_and_supports_stdio_framing() {
        let id = test_identity();
        let reqs = format!(
            "{}\n{}\n{}\n",
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                "name": "pair_task",
                "arguments": {"dispatchId": "dp_1", "taskId": "tk_1", "taskRev": 0, "bindingEpoch": 1}
            }}),
        );
        let mut out = Vec::new();
        serve_streams(BufReader::new(reqs.as_bytes()), &mut out, &id, &|_, _| {
            Err(RpcError::new("invalid_state", format!("bad key {TEST_KEY}"), ""))
        })
        .unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(!text.contains(TEST_KEY));
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], "herdr2-pair-worker");
        assert_eq!(lines[1]["result"]["isError"], true);
        assert!(lines[1]["result"]["content"][0]["text"].as_str().unwrap().contains("[REDACTED]"));
    }
}
