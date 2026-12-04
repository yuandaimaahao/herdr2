//! `agent.config` handling: permission modes plus live and parked ACP config options.
//!
//! Parked ACP agents (`reason == "parked"` with no live session) accept config updates without
//! a transport: values persist on the agent record so the next `spawn_parked_session` re-applies
//! them via `session/load`.

use super::types::ConfigParams;
use super::{Ctx, resolve};
use crate::agents::Public;
use crate::rpc::RpcError;

pub(crate) async fn agent_config(core: Ctx<'_>, p: ConfigParams) -> Result<Public, RpcError> {
    if p.config_id.trim().is_empty() {
        return Err(RpcError::invalid_params("--id cannot be empty"));
    }
    let val = match (&p.value, p.bool_value) {
        (Some(v), None) => serde_json::Value::String(v.clone()),
        (None, Some(b)) => serde_json::Value::Bool(b),
        (Some(_), Some(_)) => return Err(RpcError::invalid_params("pass either value or bool_value, not both")),
        (None, None) => return Err(RpcError::invalid_params("pass --value <VALUE> or --bool <true|false>")),
    };
    let id = resolve(core, &p.agent)?;

    let need_auto_approve = if p.config_id == "permissions" {
        apply_permissions_config(core, id, &val).await?
    } else {
        apply_acp_config(core, id, &p.config_id, val).await?
    };

    if need_auto_approve {
        let _ = core.resolve_permission(id, true, None);
    }
    let updated = {
        let mut st = core.lock();
        let (data, snapshot) = {
            let a = st.reg.agents.get(&id).ok_or_else(|| {
                RpcError::new("not_found", format!("{} was removed", crate::agents::address(id)), "see `h2 ls --all`")
            })?;
            (crate::acp::config_event_data(a), Public(a.clone()))
        };
        core.emit(&mut st, "config", id, data);
        core.save(&st);
        core.changed.notify_waiters();
        snapshot
    };
    core.flush_saved().await?;
    Ok(updated)
}

async fn apply_permissions_config(core: Ctx<'_>, id: u32, val: &serde_json::Value) -> Result<bool, RpcError> {
    let raw_str = val.as_str().map(str::trim);
    let next_perm = match val {
        serde_json::Value::String(s) => {
            s.parse::<crate::permissions::PermissionMode>().map_err(RpcError::invalid_params)?
        }
        serde_json::Value::Bool(true) => crate::permissions::PermissionMode::ApproveAll,
        serde_json::Value::Bool(false) => crate::permissions::PermissionMode::ApproveReads,
        _ => unreachable!(),
    };
    let wants_bypass = next_perm == crate::permissions::PermissionMode::ApproveAll
        && (val.as_bool() == Some(true) || raw_str.is_some_and(crate::permissions::is_bypass_mode_id));
    let (live_bypass, parked_bypass, parked) = {
        let st = core.lock();
        let a = st.reg.agents.get(&id).ok_or_else(|| {
            RpcError::new("not_found", format!("{} was removed", crate::agents::address(id)), "see `h2 ls --all`")
        })?;
        if !a.is_live() {
            return Err(RpcError::new("finished", format!("{} has finished", a.address), ""));
        }
        // A parked ACP agent has no live transport: keep it wakeable instead of failing on a lost program.
        let parked = a.reason.as_deref() == Some("parked") && !st.sessions.contains_key(&id);
        if !parked {
            a.check_program()?;
        }
        let bypass = wants_bypass.then(|| crate::acp::bypass_mode_for_options(&a.config_options)).flatten();
        let live_bypass = if let Some((wire_mode, src)) = &bypass
            && !parked
            && let Some(sid) = a.acp_session_id.clone()
            && let Some(tr) = st.sessions.get(&id).map(|h| h.transport.clone())
        {
            Some((sid, wire_mode.clone(), src.clone(), tr))
        } else {
            None
        };
        (live_bypass, if parked { bypass.map(|(m, _)| m) } else { None }, parked)
    };
    let fresh_mode = if let Some((sid, wire_mode, src, tr)) = live_bypass {
        let v = serde_json::Value::String(wire_mode);
        let opts = crate::acp::apply_config_option(&tr, &sid, "mode", &v, src.as_deref()).await?;
        Some((v, opts))
    } else {
        None
    };

    let mut st = core.lock();
    let a = st.reg.agents.get_mut(&id).ok_or_else(|| {
        RpcError::new("not_found", format!("{} was removed", crate::agents::address(id)), "see `h2 ls --all`")
    })?;
    if !a.is_live() {
        return Err(RpcError::new("finished", format!("{} has finished", a.address), ""));
    }
    a.permission_mode = next_perm;
    if parked {
        // Stage the bypass locally; `spawn_parked_session` applies it when the session wakes.
        if let Some(wire_mode) = parked_bypass {
            let v = serde_json::Value::String(wire_mode);
            a.config_overrides.insert("mode".into(), v.clone());
            crate::acp::patch_config_value(&mut a.config_options, "mode", &v);
            crate::acp::sync_config_to_agent(a);
        }
        return Ok(false);
    }
    if let Some((v, opts)) = fresh_mode {
        a.config_overrides.insert("mode".into(), v.clone());
        if let Some(fresh_opts) = opts {
            a.config_options = fresh_opts;
        } else {
            crate::acp::patch_config_value(&mut a.config_options, "mode", &v);
        }
        crate::acp::sync_config_to_agent(a);
    }
    Ok(next_perm == crate::permissions::PermissionMode::ApproveAll && st.pending_perms.contains_key(&id))
}

async fn apply_acp_config(core: Ctx<'_>, id: u32, config_id: &str, val: serde_json::Value) -> Result<bool, RpcError> {
    let config_dir = core.paths.config.clone();
    let default_permissions = tokio::task::spawn_blocking(move || {
        crate::config::load(&config_dir).ok().and_then(|c| c.default_permissions).unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    let (session_id, effective_id, source, transport, is_claude, mode_choices, opts_snapshot, parked) = {
        let st = core.lock();
        let a = st.reg.agents.get(&id).ok_or_else(|| {
            RpcError::new("not_found", format!("{} was removed", crate::agents::address(id)), "see `h2 ls --all`")
        })?;
        if !a.is_live() {
            return Err(RpcError::new("finished", format!("{} has finished", a.address), ""));
        }
        // A parked ACP agent has no live transport: keep it wakeable and persist the value locally.
        let parked = a.reason.as_deref() == Some("parked") && !st.sessions.contains_key(&id);
        if !parked {
            a.check_program()?;
        }
        let session_id = if parked {
            String::new()
        } else {
            a.acp_session_id.clone().ok_or_else(|| {
                RpcError::new("unavailable", format!("{} ACP session is still starting", a.address), "retry shortly")
            })?
        };
        let effective_id = crate::acp::resolve_config_option_id(config_id, &a.config_options);
        let source = a.config_options.iter().find(|o| o.id == effective_id).map(|o| o.source.clone());
        let is_claude = crate::acp::presets::is_claude_agent(a.agent.as_deref(), &a.argv);
        let mode_choices = a
            .config_options
            .iter()
            .find(|o| o.id == "mode" || o.category.as_deref() == Some("mode"))
            .map(|o| o.options.clone())
            .unwrap_or_default();
        let transport = match st.sessions.get(&id).map(|h| h.transport.clone()) {
            Some(tr) => Some(tr),
            None if parked => None,
            None => {
                return Err(RpcError::new("unavailable", format!("{} has no active ACP transport", a.address), ""));
            }
        };
        (session_id, effective_id, source, transport, is_claude, mode_choices, a.config_options.clone(), parked)
    };

    let (val, split_effort) = if effective_id == "mode"
        && let Some(raw) = val.as_str()
    {
        (serde_json::Value::String(crate::acp::normalize_mode_value(raw, is_claude, &mode_choices)), None)
    } else if effective_id == "model"
        && let Some(raw) = val.as_str()
    {
        let (wire_model, effort) = crate::acp::split_model_effort_for_options(raw, &opts_snapshot);
        (serde_json::Value::String(wire_model), effort)
    } else {
        (val, None)
    };
    let wants_bypass = effective_id == "mode" && val.as_str().is_some_and(crate::permissions::is_bypass_mode_id);

    let mut fresh = None;
    let mut applied_effort: Option<(String, serde_json::Value)> = None;
    if let Some(transport) = transport {
        fresh = match crate::acp::apply_config_option(&transport, &session_id, &effective_id, &val, source.as_deref())
            .await
        {
            Ok(opts) => opts,
            Err(_) if wants_bypass => None,
            Err(e) => return Err(e),
        };

        if let Some(eff) = split_effort {
            let base_opts = fresh.as_deref().unwrap_or(&opts_snapshot);
            let eff_id = crate::acp::resolve_config_option_id("reasoning_effort", base_opts);
            let eff_src = base_opts.iter().find(|o| o.id == eff_id).map(|o| o.source.clone());
            let eff_val = serde_json::json!(eff);
            if let Ok(eff_fresh) =
                crate::acp::apply_config_option(&transport, &session_id, &eff_id, &eff_val, eff_src.as_deref()).await
            {
                if let Some(opts) = eff_fresh {
                    fresh = Some(opts);
                }
                applied_effort = Some((eff_id, eff_val));
            }
        }
    } else {
        // Parked: no live RPC. Persist overrides locally; `spawn_parked_session` re-applies them on wake.
        if let Some(eff) = split_effort {
            let eff_id = crate::acp::resolve_config_option_id("reasoning_effort", &opts_snapshot);
            let eff_val = serde_json::json!(eff);
            applied_effort = Some((eff_id, eff_val));
        }
    }

    let mut st = core.lock();
    let a = st.reg.agents.get_mut(&id).ok_or_else(|| {
        RpcError::new("not_found", format!("{} was removed", crate::agents::address(id)), "see `h2 ls --all`")
    })?;
    if !a.is_live() {
        return Err(RpcError::new("finished", format!("{} has finished", a.address), ""));
    }
    a.config_overrides.insert(effective_id.clone(), val.clone());
    if let Some((ref eff_id, ref eff_val)) = applied_effort {
        a.config_overrides.insert(eff_id.clone(), eff_val.clone());
    }
    if let Some(opts) = fresh {
        a.config_options = opts;
    } else {
        crate::acp::patch_config_value(&mut a.config_options, &effective_id, &val);
        if let Some((ref eff_id, ref eff_val)) = applied_effort {
            crate::acp::patch_config_value(&mut a.config_options, eff_id, eff_val);
        }
    }
    crate::acp::sync_config_to_agent(a);
    if effective_id == "mode"
        && let Some(m) = val.as_str()
    {
        if crate::permissions::is_bypass_mode_id(m) {
            a.permission_mode = crate::permissions::PermissionMode::ApproveAll;
        } else if is_claude && a.permission_mode == crate::permissions::PermissionMode::ApproveAll {
            a.permission_mode = default_permissions;
        }
    }
    if parked {
        return Ok(false);
    }
    Ok(a.permission_mode == crate::permissions::PermissionMode::ApproveAll && st.pending_perms.contains_key(&id))
}
