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
    let human = format!(
        "Cleared worker context for {} ({})",
        json["mainAddr"].as_str().unwrap_or("?"),
        json["mode"].as_str().unwrap_or("?")
    );
    Ok(Out { json, human })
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
    let mode = json["mode"].as_str().unwrap_or("?");
    let human = if json["compacted"].as_bool() == Some(true) {
        format!("Compacted worker context for {} ({mode})", json["mainAddr"].as_str().unwrap_or("?"))
    } else {
        format!("Did not compact worker context for {} ({mode})", json["mainAddr"].as_str().unwrap_or("?"))
    };
    Ok(Out { json, human })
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
