//! Multi-device routing and response machine-tagging for `cron.*` RPCs.

use crate::rpc::RpcError;
use crate::runtime::{Core, State};
use serde_json::Value;

use super::{To, named};

/// Returns the reference fields (`job`, `run_id`) that may carry a `<machine>/` prefix
/// for `cron.*` methods when explicit `on` is omitted.
fn cron_ref_fields(method: &str) -> &'static [&'static str] {
    match method {
        "cron.get"
        | "cron.edit"
        | "cron.pause"
        | "cron.resume"
        | "cron.run"
        | "cron.cancel"
        | "cron.rm"
        | "cron.runs"
        | "cron.runs_empty_trash" => &["job"],
        "cron.output" | "cron.run_trash" | "cron.run_restore" => &["run_id", "job"],
        "cron.run_purge" => &["run_id"],
        _ => &[],
    }
}

/// Returns `true` when `name` refers to this core itself (either `"local"` when no configured
/// remote machine uses that name, or this core's own name/id).
pub(crate) fn is_local_alias(core: &Core, st: &State, name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed == core.info.id || trimmed == core.info.name {
        return true;
    }
    trimmed.eq_ignore_ascii_case("local")
        && !st.machines.iter().any(|m| m.name.eq_ignore_ascii_case("local") || m.id.eq_ignore_ascii_case("local"))
}

/// Routes a `cron.*` call when `on` is explicitly provided or when `job`/`run_id`
/// carries a known `<machine>/` prefix (e.g. `ubuntu-wsl/#1` or `ubuntu-wsl/c1a2b3d4`).
///
/// Unknown `<prefix>/...` values are NOT rejected here so job names containing `/`
/// continue to resolve locally.
pub(super) fn route_cron(core: &Core, st: &State, method: &str, params: &mut Value) -> Result<Option<To>, RpcError> {
    if let Some(on) = params["on"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from) {
        if is_local_alias(core, st, &on) {
            return Ok(None);
        }
        params.as_object_mut().map(|p| p.remove("on"));
        let to = match named(core, st, &on)? {
            Some(To::Peer { name, .. }) => return Err(crate::machines::unknown(&st.machines, &name)),
            to => to,
        };
        if let Some(To::Machine(ref m)) = to {
            strip_matching_prefix_fields(params, &m.name, &m.id, cron_ref_fields(method));
            strip_matching_prefix_fields(params, &m.name, &m.id, &["target"]);
        }
        return Ok(to);
    }

    for &field in cron_ref_fields(method) {
        let Some((prefix, rest)) = params[field]
            .as_str()
            .and_then(|s| s.trim().split_once('/'))
            .map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))
        else {
            continue;
        };
        if prefix.is_empty() || rest.is_empty() {
            continue;
        }
        if is_local_alias(core, st, &prefix) {
            return Ok(None);
        }
        if let Some(m) = st.machines.iter().find(|m| m.name == prefix || m.id == prefix) {
            let m = m.clone();
            params[field] = Value::String(rest);
            strip_matching_prefix_fields(params, &m.name, &m.id, &["target"]);
            return Ok(Some(To::Machine(m)));
        }
    }

    Ok(None)
}

fn strip_matching_prefix_fields(params: &mut Value, machine_name: &str, machine_id: &str, fields: &[&str]) {
    let Some(obj) = params.as_object_mut() else { return };
    for &field in fields {
        let Some(raw) = obj.get(field).and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some((prefix, rest)) = raw.split_once('/') else {
            continue;
        };
        if !rest.is_empty() && (prefix == machine_name || prefix == machine_id) {
            obj.insert(field.to_string(), Value::String(rest.to_string()));
        }
    }
}

/// Stamps `"machine": machine_name` onto job, run, and status objects in forwarded `cron.*`
/// replies without touching non-address fields such as `agent` preset names (`"claude"`).
pub(crate) fn annotate_cron_reply(method: &str, machine_name: &str, reply: &mut Value) {
    if !method.starts_with("cron.") || machine_name.is_empty() {
        return;
    }
    let set_machine = |obj: &mut serde_json::Map<String, Value>| {
        obj.insert("machine".into(), Value::String(machine_name.to_string()));
    };
    match method {
        "cron.get" | "cron.create" | "cron.edit" | "cron.pause" | "cron.resume" | "cron.status" => {
            if let Some(obj) = reply.as_object_mut() {
                set_machine(obj);
            }
        }
        "cron.run" => {
            if let Some(job) = reply.get_mut("job").and_then(Value::as_object_mut) {
                set_machine(job);
            }
            if let Some(run) = reply.get_mut("run").and_then(Value::as_object_mut) {
                set_machine(run);
            }
        }
        "cron.list" => {
            if let Some(jobs) = reply.get_mut("jobs").and_then(Value::as_array_mut) {
                for job in jobs {
                    if let Some(obj) = job.as_object_mut() {
                        set_machine(obj);
                    }
                }
            }
        }
        "cron.runs" | "cron.tick" => {
            if let Some(runs) = reply.get_mut("runs").and_then(Value::as_array_mut) {
                for run in runs {
                    if let Some(obj) = run.as_object_mut() {
                        set_machine(obj);
                    }
                }
            }
        }
        _ => {}
    }
}
