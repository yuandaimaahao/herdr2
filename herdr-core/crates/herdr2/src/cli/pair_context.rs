//! `h2 pair clear` and `h2 pair compact` client commands.

use super::{Out, current_caller, rpc_call};
use crate::paths::Paths;
use crate::rpc::RpcError;
use serde_json::{Value, json};

pub(super) fn clear(
    paths: &Paths,
    caller: Option<String>,
    main: Option<String>,
    on: Option<String>,
    timeout: Option<f64>,
) -> Result<Out, RpcError> {
    let params = params(caller, main, on, timeout, None);
    let json = rpc_call(paths, "pair.clear", params)?;
    let human = format_clear(&json);
    Ok(Out { json, human })
}

fn format_clear(json: &Value) -> String {
    let mut human = format!(
        "Cleared worker context for {} ({})",
        json["mainAddr"].as_str().unwrap_or("?"),
        json["mode"].as_str().unwrap_or("?")
    );
    if let Some(note) = json["fallbackReason"].as_str().filter(|s| !s.trim().is_empty()) {
        human.push_str(&format!("\n  note: {note}"));
    }
    human
}

pub(super) fn compact(
    paths: &Paths,
    caller: Option<String>,
    focus: Option<String>,
    main: Option<String>,
    on: Option<String>,
    timeout: Option<f64>,
) -> Result<Out, RpcError> {
    let params = params(caller, main, on, timeout, focus);
    let json = rpc_call(paths, "pair.compact", params)?;
    let human = format_compact(&json);
    Ok(Out { json, human })
}

fn format_compact(json: &Value) -> String {
    let mode = json["mode"].as_str().unwrap_or("?");
    let mut details = vec![mode.to_string()];
    if let (Some(before), Some(after)) = (json["contextBefore"]["used"].as_u64(), json["contextAfter"]["used"].as_u64())
    {
        details.push(format!("{before} -> {after}"));
    }
    let verb = if json["compacted"].as_bool() == Some(true) { "Compacted" } else { "Did not compact" };
    let mut human =
        format!("{verb} worker context for {} ({})", json["mainAddr"].as_str().unwrap_or("?"), details.join(", "));
    if let Some(reason) = json["reason"].as_str().filter(|s| !s.trim().is_empty()) {
        human.push_str(&format!(": {reason}"));
    }
    if let Some(hint) = json["hint"].as_str().filter(|s| !s.trim().is_empty()) {
        human.push_str(&format!("\n  hint: {hint}"));
    }
    human
}

fn params(
    caller: Option<String>,
    main: Option<String>,
    on: Option<String>,
    timeout: Option<f64>,
    focus: Option<String>,
) -> Value {
    let mut params = json!({});
    if let Some(c) = caller.or_else(current_caller) {
        params["caller"] = json!(c);
    }
    if let Some(m) = main {
        params["main"] = json!(m);
    }
    if let Some(m) = on {
        params["on"] = json!(m);
    }
    if let Some(t) = timeout {
        params["timeout"] = json!(t);
    }
    if let Some(f) = focus {
        params["focus"] = json!(f);
    }
    params
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_human_includes_token_delta_reason_and_hint() {
        let json = json!({
            "mainAddr": "t1", "mode": "in_place", "compacted": true,
            "contextBefore": {"used": 90000, "size": 100000},
            "contextAfter": {"used": 40000, "size": 100000},
            "reason": "no_context_reduction_observed",
            "hint": "use `h2 pair clear`"
        });
        let human = format_compact(&json);
        assert!(human.starts_with("Compacted worker context for t1 (in_place, 90000 -> 40000)"), "{human}");
        assert!(human.contains(": no_context_reduction_observed"), "{human}");
        assert!(human.contains("\n  hint: use `h2 pair clear`"), "{human}");
        let missing = json!({"mainAddr": "t1", "mode": "unsupported", "compacted": false, "reason": "unsupported_worker", "hint": "use `h2 pair clear`"});
        let human = format_compact(&missing);
        assert!(human.contains("Did not compact worker context for t1 (unsupported): unsupported_worker"), "{human}");
        assert!(human.contains("\n  hint: use `h2 pair clear`"), "{human}");
    }

    #[test]
    fn clear_human_includes_fallback_note() {
        let human = format_clear(
            &json!({"mainAddr": "t1", "mode": "restarted_fallback", "fallbackReason": "ACP transcript kept"}),
        );
        assert!(human.contains("Cleared worker context for t1 (restarted_fallback)"), "{human}");
        assert!(human.contains("\n  note: ACP transcript kept"), "{human}");
        assert!(!format_clear(&json!({"mainAddr": "t1", "mode": "already_idle"})).contains("note:"));
    }
}
