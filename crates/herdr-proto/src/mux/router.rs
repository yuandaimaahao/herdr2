//! Transparent routing: which endpoint a `(method, params)` call belongs to,
//! what the outgoing params look like once target addresses are stripped, and
//! how responses and event lines get their `<endpoint>/` prefixes back.
//!
//! Pure deciding code: no IO, no locks, no threads.

use crate::endpoints::{EndpointEntry, qualify_address, split_qualified_address};
use serde_json::{Map, Value};

/// Where a call goes and what it looks like on the wire.
#[derive(Clone, Debug)]
pub struct RoutePlan {
    /// The endpoint (its registry name) that executes the call.
    pub endpoint: String,
    /// Params to send: `on` removed, qualified target addresses stripped.
    pub params: Value,
    /// The response's address fields need `<endpoint>/` prefixes back.
    pub qualify: bool,
    /// `agent.list` / `terminal.list` with no target: query every line.
    pub fan_out: bool,
}

/// Returns the primary address-bearing parameter name for `method`, if any.
fn address_field(method: &str) -> Option<&'static str> {
    match method {
        "agent.handoff" | "ai.handoff_recommend" => Some("source"),
        "agent.review" | "ai.summarize_agent" | "ai.polish_prompt" | "ai.predict_prompt"
        | "session.list" | "session.read" => Some("target"),
        _ if method.starts_with("agent.") => Some("agent"),
        _ if method.starts_with("terminal.") => Some("terminal"),
        _ if method.starts_with("checkpoint.") => Some("target"),
        _ if method.starts_with("pair.") => Some("main"),
        _ => None,
    }
}

/// Strips `<endpoint>/` from `obj[key]` when that field names an address on
/// `endpoint`, so the destination core receives an unqualified local address.
fn strip_same_endpoint_field(
    obj: &mut Map<String, Value>,
    key: &str,
    endpoint: &str,
    endpoints: &[EndpointEntry],
) {
    let Some(raw) = obj.get(key).and_then(Value::as_str).map(String::from) else {
        return;
    };
    if !raw.contains('/') {
        return;
    }
    if let Some(rest) = raw.strip_prefix(endpoint).and_then(|r| r.strip_prefix('/')) {
        obj.insert(key.to_string(), Value::String(rest.to_string()));
        return;
    }
    let (ep, local_addr) = split_qualified_address(&raw, endpoints);
    if ep == endpoint {
        obj.insert(key.to_string(), Value::String(local_addr.to_string()));
    }
}

/// Decides the route for one call. The target lives in `"on"` when given
/// explicitly, else in the method's address field (`agent` for `agent.*`,
/// `terminal` for `terminal.*`, `target` for `checkpoint.*` / `ai.*` /
/// `session.*` / `agent.review`, `source` for `agent.handoff` /
/// `ai.handoff_recommend`, `main` for `pair.*`). Unqualified and
/// `local/`-prefixed addresses stay here; an address prefixed with a
/// configured endpoint's name routes there.
pub fn route(method: &str, params: &Value, endpoints: &[EndpointEntry]) -> RoutePlan {
    let mut p = params.clone();

    let on = p
        .get("on")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if let Some(on) = on {
        let qualify = on != "local" && !method.starts_with("cron.");
        if let Some(obj) = p.as_object_mut() {
            obj.remove("on");
            if let Some(field) = address_field(method) {
                strip_same_endpoint_field(obj, field, &on, endpoints);
            }
            if method.starts_with("cron.") {
                strip_same_endpoint_field(obj, "job", &on, endpoints);
                strip_same_endpoint_field(obj, "run_id", &on, endpoints);
                strip_same_endpoint_field(obj, "target", &on, endpoints);
                if on == "local" {
                    obj.insert("here_only".to_string(), Value::Bool(true));
                }
            }
            strip_same_endpoint_field(obj, "caller", &on, endpoints);
            if method == "agent.handoff" {
                strip_same_endpoint_field(obj, "into", &on, endpoints);
            }
        }
        return RoutePlan {
            endpoint: on,
            params: p,
            qualify,
            fan_out: false,
        };
    }

    if method.starts_with("cron.") {
        for field in ["run_id", "job"] {
            if let Some(raw) = p
                .get(field)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let raw = raw.to_string();
                let (endpoint, local_ref) = {
                    let (ep, lr) = split_qualified_address(&raw, endpoints);
                    (ep.to_string(), lr.to_string())
                };
                if endpoint != "local" || raw.starts_with("local/") {
                    if let Some(obj) = p.as_object_mut() {
                        obj.insert(field.to_string(), Value::String(local_ref));
                        strip_same_endpoint_field(obj, "target", &endpoint, endpoints);
                    }
                    return RoutePlan {
                        endpoint,
                        params: p,
                        qualify: false,
                        fan_out: false,
                    };
                }
            }
        }
    }

    let field = address_field(method);
    if let Some(field) = field
        && let Some(raw) = p
            .get(field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    {
        let (endpoint, local_addr) = {
            let raw = raw.to_string();
            let (ep, la) = split_qualified_address(&raw, endpoints);
            (ep.to_string(), la.to_string())
        };
        let local_prefixed = raw.starts_with("local/");
        if endpoint != "local" || local_prefixed {
            if let Some(obj) = p.as_object_mut() {
                obj.insert(field.to_string(), Value::String(local_addr));
                // A caller or handoff target qualified with the same endpoint is local over there.
                strip_same_endpoint_field(obj, "caller", &endpoint, endpoints);
                if method == "agent.handoff" {
                    strip_same_endpoint_field(obj, "into", &endpoint, endpoints);
                }
            }
            let qualify = endpoint != "local";
            return RoutePlan {
                endpoint,
                params: p,
                qualify,
                fan_out: false,
            };
        }
    }

    let fan_out = method == "agent.list" || method == "terminal.list";
    RoutePlan {
        endpoint: "local".to_string(),
        params: p,
        qualify: false,
        fan_out,
    }
}

/// Puts `<endpoint>/` back onto one response record's address-bearing fields:
/// plain strings (`address`, `parent`, `subAddr`, `mainAddr`) and records
/// nested under `terminal` / `agent`.
pub fn qualify_response(endpoint: &str, v: &mut Value) {
    if endpoint.is_empty() || endpoint == "local" {
        return;
    }
    let Some(obj) = v.as_object_mut() else { return };
    qualify_str(endpoint, obj, "address");
    qualify_str(endpoint, obj, "parent");
    qualify_str(endpoint, obj, "subAddr");
    qualify_str(endpoint, obj, "mainAddr");
    for key in ["terminal", "agent"] {
        match obj.get_mut(key) {
            Some(Value::String(s)) => *s = qualify_address(endpoint, s),
            Some(nested) => {
                if let Some(rec) = nested.as_object_mut() {
                    qualify_str(endpoint, rec, "address");
                }
            }
            None => {}
        }
    }
}

fn qualify_str(endpoint: &str, obj: &mut Map<String, Value>, key: &str) {
    if let Some(Value::String(s)) = obj.get(key) {
        let qualified = qualify_address(endpoint, s);
        obj.insert(key.to_string(), Value::String(qualified));
    }
}

/// Qualifies an `events.subscribe` notification line from a non-local
/// endpoint so subscribers see one address space: `event` lines get their
/// agent/terminal/data/record addresses prefixed (and `doc` events name
/// their machine); `missed` lines qualify every snapshot record.
pub fn qualify_event_json(endpoint: &str, ev_msg: &mut Value) {
    if endpoint.is_empty() || endpoint == "local" {
        return;
    }
    let Some(obj) = ev_msg.as_object_mut() else {
        return;
    };
    let method = obj
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let Some(params) = obj.get_mut("params").and_then(Value::as_object_mut) else {
        return;
    };
    match method.as_str() {
        "event" => {
            qualify_str(endpoint, params, "agent");
            qualify_str(endpoint, params, "terminal");
            if params.get("type").and_then(Value::as_str) == Some("doc") {
                params.insert("machine".to_string(), Value::String(endpoint.to_string()));
            }
            for key in ["data", "record"] {
                if let Some(rec) = params.get_mut(key).and_then(Value::as_object_mut) {
                    qualify_str(endpoint, rec, "address");
                    qualify_str(endpoint, rec, "parent");
                }
            }
        }
        "missed" => {
            for key in ["agents", "terminals"] {
                if let Some(records) = params.get_mut(key).and_then(Value::as_array_mut) {
                    for rec in records.iter_mut() {
                        if let Some(o) = rec.as_object_mut() {
                            qualify_str(endpoint, o, "address");
                            qualify_str(endpoint, o, "parent");
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoints::EndpointKind;
    use serde_json::json;

    fn sample_endpoints() -> Vec<EndpointEntry> {
        vec![
            EndpointEntry::local(),
            EndpointEntry {
                name: "ubuntu-wsl".to_string(),
                kind: EndpointKind::Wsl,
                enabled: true,
                distro: Some("Ubuntu".to_string()),
                target: None,
                via: false,
                session: None,
                core_id: None,
                host: None,
            },
            EndpointEntry {
                name: "devbox".to_string(),
                kind: EndpointKind::Ssh,
                enabled: true,
                distro: None,
                target: Some("dev@devbox".to_string()),
                via: false,
                session: None,
                core_id: None,
                host: None,
            },
        ]
    }

    #[test]
    fn explicit_on_strips_same_endpoint_target_for_polish_and_predict() {
        let eps = sample_endpoints();
        for method in [
            "ai.polish_prompt",
            "ai.predict_prompt",
            "session.read",
            "session.list",
        ] {
            let plan = route(
                method,
                &json!({
                    "on": "ubuntu-wsl",
                    "target": "ubuntu-wsl/t147",
                    "prompt": "fix bug",
                }),
                &eps,
            );
            assert_eq!(plan.endpoint, "ubuntu-wsl");
            assert!(plan.qualify);
            assert!(plan.params.get("on").is_none());
            assert_eq!(plan.params["target"], json!("t147"));
        }
    }

    #[test]
    fn implicit_target_routes_and_strips_for_ai_and_review_methods() {
        let eps = sample_endpoints();
        for method in [
            "ai.polish_prompt",
            "ai.predict_prompt",
            "ai.summarize_agent",
            "agent.review",
            "session.read",
        ] {
            let plan = route(method, &json!({ "target": "ubuntu-wsl/t11w" }), &eps);
            assert_eq!(plan.endpoint, "ubuntu-wsl", "method={method}");
            assert!(plan.qualify);
            assert_eq!(plan.params["target"], json!("t11w"), "method={method}");
        }
    }

    #[test]
    fn explicit_on_preserves_other_endpoint_prefix() {
        let eps = sample_endpoints();
        let plan = route(
            "ai.polish_prompt",
            &json!({
                "on": "ubuntu-wsl",
                "target": "devbox/t9",
            }),
            &eps,
        );
        assert_eq!(plan.endpoint, "ubuntu-wsl");
        assert_eq!(plan.params["target"], json!("devbox/t9"));
    }

    #[test]
    fn handoff_routes_on_source_and_strips_same_endpoint_into() {
        let eps = sample_endpoints();
        let plan = route(
            "agent.handoff",
            &json!({
                "source": "ubuntu-wsl/t1",
                "into": "ubuntu-wsl/t2",
            }),
            &eps,
        );
        assert_eq!(plan.endpoint, "ubuntu-wsl");
        assert_eq!(plan.params["source"], json!("t1"));
        assert_eq!(plan.params["into"], json!("t2"));
    }

    #[test]
    fn cron_routes_explicit_on_and_machine_qualified_refs_without_qualifying_presets() {
        let eps = sample_endpoints();

        let created = route(
            "cron.create",
            &json!({
                "on": "ubuntu-wsl",
                "schedule": "every 1h",
                "agent": "claude",
            }),
            &eps,
        );
        assert_eq!(created.endpoint, "ubuntu-wsl");
        assert!(
            !created.qualify,
            "cron responses must stay opaque so agent presets are not prefixed"
        );
        assert!(created.params.get("on").is_none());
        assert_eq!(created.params["agent"], json!("claude"));

        let local_list = route("cron.list", &json!({ "on": "local", "all": true }), &eps);
        assert_eq!(local_list.endpoint, "local");
        assert!(!local_list.qualify);
        assert_eq!(local_list.params["here_only"], json!(true));

        let run_ref = route(
            "cron.run",
            &json!({ "job": "ubuntu-wsl/#1", "target": "ubuntu-wsl/a4" }),
            &eps,
        );
        assert_eq!(run_ref.endpoint, "ubuntu-wsl");
        assert!(!run_ref.qualify);
        assert_eq!(run_ref.params["job"], json!("#1"));
        assert_eq!(run_ref.params["target"], json!("a4"));

        let out_ref = route("cron.output", &json!({ "run_id": "devbox/r123" }), &eps);
        assert_eq!(out_ref.endpoint, "devbox");
        assert_eq!(out_ref.params["run_id"], json!("r123"));

        // Slash inside a local job name stays local when prefix is not a configured endpoint.
        let slash_name = route("cron.get", &json!({ "job": "team/nightly" }), &eps);
        assert_eq!(slash_name.endpoint, "local");
        assert_eq!(slash_name.params["job"], json!("team/nightly"));
    }
}
