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

/// Decides the route for one call. The target lives in `"on"` when given
/// explicitly, else in the method's address field (`agent` for `agent.*`,
/// `terminal` for `terminal.*`, `target` for `checkpoint.*`, `main` for
/// `pair.*`). Unqualified and `local/`-prefixed addresses stay here; an
/// address prefixed with a configured endpoint's name routes there.
pub fn route(method: &str, params: &Value, endpoints: &[EndpointEntry]) -> RoutePlan {
    let mut p = params.clone();

    let on = p
        .get("on")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if let Some(on) = on {
        let qualify = on != "local";
        if let Some(obj) = p.as_object_mut() {
            obj.remove("on");
        }
        return RoutePlan {
            endpoint: on,
            params: p,
            qualify,
            fan_out: false,
        };
    }

    let field = match method.starts_with("agent.") {
        true => Some("agent"),
        false if method.starts_with("terminal.") => Some("terminal"),
        false if method.starts_with("checkpoint.") => Some("target"),
        false if method.starts_with("pair.") => Some("main"),
        _ => None,
    };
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
            let mut caller_local = None;
            if let Some(obj) = p.as_object_mut() {
                obj.insert(field.to_string(), Value::String(local_addr.clone()));
                // A caller qualified with the same endpoint is local over there.
                let caller = obj.get("caller").and_then(Value::as_str).map(String::from);
                if let Some(c) = caller {
                    let (caller_ep, caller_addr) = split_qualified_address(&c, endpoints);
                    if caller_ep == endpoint && c.contains('/') {
                        caller_local = Some(caller_addr.to_string());
                    }
                }
                if let Some(c) = caller_local {
                    obj.insert("caller".to_string(), Value::String(c));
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
