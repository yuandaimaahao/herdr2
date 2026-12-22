//! `terminal.*` API handlers: real interactive PTY terminals + Ghostty VT screens + holder IPC.

use super::*;
use crate::holder_proto as proto;
use crate::runtime::TargetKey;
use crate::templates;
use crate::terminals::{NewTerminal, Public as TerminalPublic, Terminal};

pub(crate) fn is_acp_caller(caller: Option<&str>) -> bool {
    let Some(caller) = caller.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let local = caller.rsplit_once('/').map_or(caller, |(_, tail)| tail);
    matches!(TargetKey::parse(local), Some(TargetKey::Agent(_)))
}

pub(super) fn resolve_pty(core: &Core, address: &str) -> Result<u32, RpcError> {
    let local = crate::addr::local(address, &core.info.id, &core.info.name)?;
    core.lock().pty_reg.resolve(local)
}

pub(super) fn record_pty(core: &Core, id: u32) -> Result<Terminal, RpcError> {
    core.lock().pty_reg.terminals.get(&id).cloned().ok_or_else(|| {
        RpcError::new("not_found", format!("{} was removed", crate::terminals::address(id)), "see `h2 ls --all`")
    })
}

pub(super) async fn terminal_run(core: Ctx<'_>, mut p: TerminalRunParams) -> Result<TerminalRunResult, RpcError> {
    let template = match p.argv.first() {
        Some(name) => templates::load(&core.paths, name)?,
        None => None,
    };
    let first = template.as_ref().map(|t| templates::first_message(t, &p.argv[1..].join(" ")));
    match (&template, p.line.take(), p.argv.is_empty()) {
        (Some(t), None, _) => {
            if t.command.trim().is_empty() {
                return Err(RpcError::invalid_params("template has no terminal command"));
            }
            p.argv = vec!["sh".into(), "-c".into(), t.command.clone()];
        }
        (None, Some(line), true) => p.argv = crate::platform::shell_line(&line),
        (None, None, true) => p.argv = crate::config::load(&core.paths.config)?.shell()?,
        (None, None, false) => {}
        _ => return Err(RpcError::invalid_params("give argv or line, not both")),
    }
    let quiet_ready = template.as_ref().is_some_and(|t| t.ready_when_quiet);
    let caller = p.caller.clone();
    let timeout = if p.wait { Some(wait_timeout(core, p.timeout)?) } else { None };
    if p.wait {
        for pager in ["PAGER", "GIT_PAGER", "GH_PAGER"] {
            p.env.insert(pager.into(), "cat".into());
        }
    }
    let afar = from_afar(core);
    let started = start_pty(core, p, template, afar).await?;
    let id = started.id();
    let _ = core.communication.session_registered(&crate::terminals::address(id), Some(&started.cwd));
    let first_message = match first.filter(|text| !text.is_empty()) {
        Some(text) => Some(core.pty_first_message(id, quiet_ready, &text, caller.as_deref()).await),
        None => None,
    };
    if let Some(failed) = first_message.as_ref().filter(|f| !f.sent) {
        let mut st = core.lock();
        if let Some(t) = st.pty_reg.terminals.get_mut(&id) {
            t.first_message = Some(failed.clone());
            core.save_pty(&st);
        }
    }
    let (wait, output) = match timeout {
        None => (None, None),
        Some(timeout) => {
            let after_turn = first_message.as_ref().and_then(|f| f.turn);
            let r = watch(
                core,
                caller.clone(),
                TargetKey::Terminal(id),
                WaitSpec { output: None, timeout: Some(timeout), after_turn },
            )
            .await;
            let full_screen = core.lock().screens.get(&id).is_some_and(|s| s.alt_screen());
            let read = TerminalReadParams {
                terminal: crate::terminals::address(id),
                caller: None,
                lines: if full_screen { 0 } else { FINISHED_LINES },
            };
            let text = tail_address(
                terminal_read(core, read).await.map(|r| r.text).unwrap_or_default(),
                &crate::terminals::address(id),
            );
            has_seen(core, caller.as_deref(), TargetKey::Terminal(id));
            (Some(r), Some(text))
        }
    };
    core.flush_saved().await?;
    Ok(TerminalRunResult { terminal: TerminalPublic(started), first_message, wait, output })
}

pub(super) async fn terminal_list(core: Ctx<'_>, p: ListParams) -> Result<TerminalListResult, RpcError> {
    let afar = from_afar(core);
    let custom_agents = core.settings().agents;
    let (mut terminals, mut hidden_finished, machines) = {
        let mut st = core.lock();
        core.prune(&mut st);
        let matching: Vec<&Terminal> = st
            .pty_reg
            .terminals
            .values()
            .filter(|t| p.labels.iter().all(|Label(k, v)| t.labels.get(k) == Some(v)))
            .collect();
        let hidden = if p.all { 0 } else { matching.iter().filter(|t| !t.is_live()).count() };
        let terminals: Vec<serde_json::Value> = matching
            .into_iter()
            .filter(|t| p.all || t.is_live())
            .map(|t| {
                let mut v = json!(TerminalPublic(t.clone()));
                crate::im::bridge::enrich_terminal_public_json(core, &st, t, &custom_agents, &mut v);
                v
            })
            .collect();
        let machines = if afar || p.here_only { Vec::new() } else { st.machines.clone() };
        (terminals, hidden, machines)
    };
    let asks: Vec<_> = machines
        .iter()
        .map(|m| {
            let (core, m, params) = (core.core.clone(), m.clone(), serde_json::to_value(&p).unwrap_or_default());
            tokio::spawn(async move {
                let ask = crate::remote::forward(&core, &m, "terminal.list", params);
                tokio::time::timeout(Duration::from_secs(3), ask).await.ok().and_then(Result::ok)
            })
        })
        .collect();
    for ask in asks {
        if let Ok(Some(r)) = ask.await {
            terminals.extend(r["terminals"].as_array().cloned().unwrap_or_default());
            hidden_finished += r["hidden_finished"].as_u64().unwrap_or(0) as usize;
        }
    }
    let machines = {
        let st = core.lock();
        machines.iter().map(|m| crate::remote::view(&st, m)).collect()
    };
    core.flush_saved().await?;
    Ok(TerminalListResult { terminals, hidden_finished, machines })
}

pub(super) async fn terminal_get(core: Ctx<'_>, p: TerminalParams) -> Result<TerminalPublic, RpcError> {
    let id = resolve_pty(core, &p.terminal)?;
    core.pty_saw(p.caller.as_deref(), id);
    let result = record_pty(core, id).map(TerminalPublic);
    core.flush_saved().await?;
    result
}

pub(super) async fn terminal_kill(core: Ctx<'_>, p: TerminalParams) -> Result<TerminalPublic, RpcError> {
    let id = resolve_pty(core, &p.terminal)?;
    let addr = crate::terminals::address(id);
    // Unbind/clean up Pair state BEFORE killing so `Job::Orphaned` (`explicit_user_close = false`)
    // cannot race ahead and preserve the binding with `sub_addr = None` (flashing `pair-pending`).
    let (kill_acp, mut kill_pty) = core.pair.on_session_closed_collect(core.core, &addr, true);
    if core.lock().pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()) {
        core.lock().pty_killing.insert(id);
        if !kill_pty.contains(&id) {
            kill_pty.push(id);
        }
    }
    if !kill_pty.is_empty() {
        core.pty_kill(&kill_pty).await;
    }
    if !kill_acp.is_empty() {
        core.kill(&kill_acp).await;
    }
    core.pty_saw(p.caller.as_deref(), id);
    let result = record_pty(core, id).map(TerminalPublic);
    core.flush_saved().await?;
    result
}

pub(super) async fn terminal_rm(core: Ctx<'_>, p: TerminalParams) -> Result<RemoveResult, RpcError> {
    let id = resolve_pty(core, &p.terminal)?;
    {
        let st = core.lock();
        if st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()) {
            return Err(RpcError::new(
                "live",
                format!("{} is still running", crate::terminals::address(id)),
                format!("kill it first: h2 kill {}", crate::terminals::address(id)),
            ));
        }
    }
    let addr = crate::terminals::address(id);
    // Notify Pair runtime BEFORE removing the record so `pair.role` / `pair.main` / `created_ms`
    // are still readable when unbinding an already-finished CLI sub-agent or reviewer.
    core.pair.on_session_closed(core.core, &addr);
    let cleanup_wt: Option<(String, String, Option<String>, bool, bool)> = {
        let mut st = core.lock();
        let wt = st.pty_reg.terminals.get(&id).and_then(|t| {
            let lin = t.lineage.as_ref()?;
            Some((
                lin.worktree_origin.clone()?,
                lin.worktree_path.clone()?,
                lin.worktree_branch.clone(),
                lin.kind == crate::handoff::LineageKind::Session,
                lin.worktree_merged,
            ))
        });
        core.pty_remove(&mut st, id);
        wt
    };
    if let Some((origin, wt_path, wt_branch, is_session, merged)) = cleanup_wt {
        let _ = tokio::task::spawn_blocking(move || {
            if is_session {
                crate::worktree::session::cleanup_session_worktree_safe(
                    &origin,
                    std::path::Path::new(&wt_path),
                    wt_branch.as_deref(),
                    merged,
                );
            } else {
                crate::drove::integrate::cleanup_fork_worktree(
                    &origin,
                    std::path::Path::new(&wt_path),
                    wt_branch.as_deref(),
                );
            }
        })
        .await;
    }
    core.flush_saved().await?;
    Ok(RemoveResult { removed: addr })
}

pub(super) async fn terminal_keep(core: Ctx<'_>, p: TerminalKeepParams) -> Result<TerminalPublic, RpcError> {
    let id = resolve_pty(core, &p.terminal)?;
    let (mut wake_parked, trashed_transition) = {
        let mut st = core.lock();
        let is_respawning = st.pty_respawning.contains(&id);
        if !st.pty_reg.terminals.get(&id).is_some_and(Terminal::is_live) {
            return Err(RpcError::invalid_params("only live terminals can be kept"));
        }
        let was = (!p.labels.is_empty()).then(|| st.pty_reg.terminals.get(&id).cloned()).flatten();
        let was_trashed = st.pty_reg.terminals[&id].labels.get("herdr.trashed").is_some_and(|s| !s.is_empty());
        if !p.labels.is_empty() {
            st.pty_reg.label(id, &labels(&p.labels))?;
            let lbl_val = serde_json::to_value(&st.pty_reg.terminals[&id].labels).unwrap_or_default();
            core.emit_pty_from(&mut st, "labels", id, json!({"labels": lbl_val}), was.as_ref());
        }
        let t = st.pty_reg.terminals.get_mut(&id).expect("resolved");
        t.keep = p.keep;
        let is_trashed = t.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty());
        let is_parked = t.reason.as_deref() == Some("parked");
        let lost = (!p.keep && t.holder.is_none() && !is_trashed && !is_parked && !is_respawning)
            .then(|| t.reason.clone().unwrap_or_else(|| "holder_lost".into()));
        let mut wake = p.keep && !is_trashed && t.holder.is_none() && !is_respawning && is_parked;
        if was_trashed && !is_trashed && (t.keep || is_parked) && t.holder.is_none() && !is_respawning {
            wake = true;
        }
        core.emit_pty(&mut st, "keep", id, json!({"keep": p.keep}));
        if let Some(reason) = lost {
            core.pty_record_finish(&mut st, id, Exit { code: None, signal: None }, &reason);
            core.changed.notify_waiters();
        }
        core.save_pty(&st);
        (wake, !was_trashed && is_trashed)
    };
    if trashed_transition {
        wake_parked = false;
        core.park_pty(id);
        let addr = crate::terminals::address(id);
        core.pair.on_session_closed(core.core, &addr);
        let target = TargetKey::Terminal(id);
        let _ = core.jobs.send(crate::notes::Job::Orphaned(target));
        {
            let mut st = core.lock();
            crate::remote::orphaned_afar(core, &mut st, target);
        }
        let _ = core.drove.pool_tx.send(crate::drove::pool::PoolSignal::SessionClosed { address: addr });
    }
    if wake_parked {
        core.core.clone().spawn_parked_pty(id);
    }
    let result = record_pty(core, id).map(TerminalPublic);
    core.flush_saved().await?;
    result
}

pub(super) async fn terminal_label(core: Ctx<'_>, p: TerminalLabelParams) -> Result<TerminalPublic, RpcError> {
    let id = resolve_pty(core, &p.terminal)?;
    let (trashed, wake_restored) = {
        let mut st = core.lock();
        let was = st.pty_reg.terminals.get(&id).cloned();
        let was_trashed = was.as_ref().is_some_and(|w| w.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty()));
        st.pty_reg.label(id, &labels(&p.labels))?;
        core.save_pty(&st);
        let labels = serde_json::to_value(&st.pty_reg.terminals[&id].labels).unwrap_or_default();
        core.emit_pty_from(&mut st, "labels", id, json!({"labels": labels}), was.as_ref());
        let is_respawning = st.pty_respawning.contains(&id);
        let t = &st.pty_reg.terminals[&id];
        let now_trashed = t.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty());
        let wake_restored = was_trashed
            && !now_trashed
            && t.is_live()
            && (t.keep || t.reason.as_deref() == Some("parked"))
            && t.holder.is_none()
            && !is_respawning;
        (now_trashed, wake_restored)
    };
    if trashed {
        core.park_pty(id);
        let addr = crate::terminals::address(id);
        core.pair.on_session_closed(core.core, &addr);
        let target = TargetKey::Terminal(id);
        let _ = core.jobs.send(crate::notes::Job::Orphaned(target));
        {
            let mut st = core.lock();
            crate::remote::orphaned_afar(core, &mut st, target);
        }
        let _ = core.drove.pool_tx.send(crate::drove::pool::PoolSignal::SessionClosed { address: addr });
    } else if wake_restored {
        core.core.clone().spawn_parked_pty(id);
    }
    let result = record_pty(core, id).map(TerminalPublic);
    core.flush_saved().await?;
    result
}

pub(super) async fn terminal_read(core: Ctx<'_>, p: TerminalReadParams) -> Result<TerminalReadResult, RpcError> {
    let id = resolve_pty(core, &p.terminal)?;
    core.pty_saw(p.caller.as_deref(), id);
    let full_screen = core.lock().screens.get(&id).is_some_and(|s| s.alt_screen());
    if full_screen && p.lines > 0 {
        let lines = p.lines.min(FINISHED_LINES);
        let result = match core.stitch(id, lines).await {
            Some((text, complete)) => TerminalReadResult { text, complete, how: "stitched".into(), why: None },
            None => {
                let st = core.lock();
                let text = st.screens.get(&id).map(|s| crate::stitch::text(&s.screen_rows())).unwrap_or_default();
                let why = st
                    .pty_reg
                    .terminals
                    .get(&id)
                    .and_then(|t| t.status.as_ref())
                    .filter(|s| matches!(s.state.as_str(), "working" | "blocked" | "error"))
                    .map(|s| s.state.clone());
                TerminalReadResult { text, complete: false, how: "screen".into(), why }
            }
        };
        core.flush_saved().await?;
        return Ok(result);
    }
    let result = {
        let st = core.lock();
        let t = st.pty_reg.terminals.get(&id).expect("resolved");
        let lines = if t.is_live() { p.lines } else { p.lines.min(FINISHED_LINES) };
        let rows = t.rows as usize;
        let exact = t.screen == "exact";
        let text = core.screen_text(&st, id);
        let mut complete = exact && text.is_some();
        let text = text.unwrap_or_default();
        let all: Vec<&str> = text.trim_end_matches('\n').lines().collect();
        let start = all.len().saturating_sub(rows + lines);
        let kept = all.len().saturating_sub(rows).min(lines);
        if p.lines > kept && t.printed > (kept + rows) as u64 {
            complete = false;
        }
        if p.lines > 0 && !t.is_live() && t.full_screen {
            complete = false;
        }
        TerminalReadResult {
            text: all[start..].join("\n"),
            complete,
            how: if p.lines == 0 { "screen" } else { "history" }.into(),
            why: None,
        }
    };
    core.flush_saved().await?;
    Ok(result)
}

pub(super) async fn terminal_attach(core: Ctx<'_>, p: AttachParams) -> Result<AttachResult, RpcError> {
    let Some(conn) = core.conn else {
        return Err(RpcError::new(
            "needs_framed",
            "attach needs a framed connection",
            "send hello with framed: true first, or use `h2 attach`",
        ));
    };
    let id = resolve_pty(core, &p.terminal)?;
    if p.caller.as_deref().and_then(crate::terminals::parse_id) == Some(id) {
        return Err(RpcError::new(
            "refused",
            format!(
                "{} is the terminal you are in: attached to itself, it would show its own output forever",
                crate::terminals::address(id)
            ),
            "attach from another terminal",
        ));
    }
    if !p.observe && core.needs_pty_wake(id) {
        core.core.clone().wake_parked_pty(id).await?;
    }
    let req = crate::viewers::AttachRequest {
        observe: p.observe,
        resize_notifications: p.resize_notifications,
        history: p.history,
        size: (p.cols, p.rows),
        display: p.display,
        resumed: p.resumed,
    };
    let channel = core.attach(conn, id, req)?;
    Ok(AttachResult {
        channel,
        terminal: TerminalPublic(record_pty(core, id)?),
        resize_notifications: p.observe && p.resize_notifications,
        automatic_input: true,
    })
}

pub(super) async fn terminal_send(core: Ctx<'_>, p: TerminalSendParams) -> Result<TerminalSendResult, RpcError> {
    let timeout = wait_timeout(core, p.timeout)?;
    let id = resolve_pty(core, &p.terminal)?;
    if is_acp_caller(p.caller.as_deref()) {
        return Err(RpcError::invalid_params(format!(
            "ACP agent cannot send terminal input to {}; terminal agents only receive messages via `h2 wait` / `h2 read`",
            crate::terminals::address(id)
        )));
    }
    let text = core.pty_tagged(p.caller.as_deref(), id, &p.text, false);
    let sent = core.pty_send(id, &text, p.force, p.only_if.map(|w| word(&w)).as_deref()).await?;
    let target_addr = crate::terminals::address(id);
    if let Some(caller_key) = p.caller.as_deref().and_then(TargetKey::parse) {
        let mut st = core.lock();
        match caller_key {
            TargetKey::Agent(child) => {
                if let Some(c) =
                    st.reg.agents.get_mut(&child).filter(|c| c.parent.as_deref() == Some(target_addr.as_str()))
                {
                    c.told_parent = true;
                }
            }
            TargetKey::Terminal(child) => {
                if let Some(c) =
                    st.pty_reg.terminals.get_mut(&child).filter(|c| c.parent.as_deref() == Some(target_addr.as_str()))
                {
                    c.told_parent = true;
                }
            }
        }
    }
    if sent.status.as_deref() == Some("working") {
        let mut st = core.lock();
        let from = p
            .caller
            .as_deref()
            .and_then(TargetKey::parse)
            .and_then(|k| match k {
                TargetKey::Agent(c) => st.reg.agents.get(&c).map(|a| a.address.clone()),
                TargetKey::Terminal(c) => st.pty_reg.terminals.get(&c).map(|t| t.address.clone()),
            })
            .or_else(|| p.caller.clone().filter(|c| c.contains('/')));
        st.messages.insert(TargetKey::Terminal(id), from);
        drop(st);
        core.changed.notify_waiters();
    }
    core.pty_saw(p.caller.as_deref(), id);
    if let Some(caller) = &p.caller {
        core.lock().last_send.insert((caller.clone(), TargetKey::Terminal(id)), sent.turn);
    }
    let target = TargetKey::Terminal(id);
    let wait = if p.wait && sent.started == Some(false) {
        Some(core.wait_result(target, false, "not_started", None))
    } else if p.wait {
        let spec = WaitSpec { output: None, timeout: Some(timeout), after_turn: Some(sent.turn) };
        Some(watched(core, p.caller.clone(), target, spec).await)
    } else {
        None
    };
    core.flush_saved().await?;
    Ok(TerminalSendResult { status: sent.status, turn: sent.turn, started: sent.started, wait })
}

pub(super) async fn terminal_wait(core: Ctx<'_>, p: TerminalWaitParams) -> Result<WaitResult, RpcError> {
    wait_impl(core, p.terminal, p.children, p.output, p.timeout, false, p.caller, true).await
}

pub(super) async fn terminal_put(core: Ctx<'_>, p: TerminalPutParams) -> Result<PutResult, RpcError> {
    let too_big = || RpcError::invalid_params(format!("at most {} MB per put", crate::put::MAX_BYTES >> 20));
    if p.data.len() / 4 * 3 > crate::put::MAX_BYTES + 3 {
        return Err(too_big());
    }
    let bytes = crate::put::decode(&p.data).ok_or_else(|| RpcError::invalid_params("data is not base64"))?;
    if bytes.len() > crate::put::MAX_BYTES {
        return Err(too_big());
    }
    let id = resolve_pty(core, &p.terminal)?;
    if !record_pty(core, id)?.is_live() {
        return Err(RpcError::new(
            "finished",
            format!("{} has finished", crate::terminals::address(id)),
            "nothing there to read it",
        ));
    }
    let path = crate::put::stage_terminal(&core.paths.state, id, &p.name, &bytes)
        .map_err(|e| RpcError::internal(format!("cannot write the file: {e}")))?;
    Ok(PutResult { path: path.display().to_string(), bytes: bytes.len() })
}

pub(super) async fn terminal_keys(core: Ctx<'_>, p: KeysParams) -> Result<KeysResult, RpcError> {
    let id = resolve_pty(core, &p.terminal)?;
    if is_acp_caller(p.caller.as_deref()) {
        return Err(RpcError::invalid_params(format!(
            "ACP agent cannot send keys to {}; terminal agents only receive messages via `h2 wait` / `h2 read`",
            crate::terminals::address(id)
        )));
    }
    let (status, turn) = core.keys(id, &p.keys).await?;
    core.pty_saw(p.caller.as_deref(), id);
    core.flush_saved().await?;
    Ok(KeysResult { status, turn })
}

pub(super) async fn terminal_interrupt(
    core: Ctx<'_>,
    p: TerminalInterruptParams,
) -> Result<TerminalInterruptResult, RpcError> {
    use crate::pty_input::Interrupted;
    let timeout = seconds(p.timeout)?.unwrap_or(Duration::from_secs(10));
    let id = resolve_pty(core, &p.terminal)?;
    let (outcome, key) = core.pty_interrupt(id, timeout).await?;
    let outcome = match outcome {
        Interrupted::Stopped => "stopped",
        Interrupted::Exited => "exited",
        Interrupted::StillWorking => "still_working",
        Interrupted::Unknown => "unknown",
    };
    core.flush_saved().await?;
    Ok(TerminalInterruptResult { outcome: outcome.into(), key })
}

/// Only the DEC mouse tracking (9/1000/1001/1002/1003) and mouse format
/// (1005/1006/1015/1016) modes. Nothing else: bracketed paste, focus reports,
/// the alternate screen and keyboard modes belong to the program, and the
/// bytes never reach the child PTY (no stdin).
pub(crate) const RESET_MOUSE: &[u8] =
    b"\x1b[?9l\x1b[?1000l\x1b[?1001l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1016l";

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct TerminalResetMouseParams {
    /// The terminal: `t7`, a name, or `machine/t7`.
    pub terminal: String,
    #[serde(default)]
    pub caller: Option<String>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct TerminalResetMouseResult {
    /// Whether any mouse tracking mode was active before the reset.
    pub was_tracking: bool,
}

pub(super) async fn terminal_reset_mouse(
    core: Ctx<'_>,
    p: TerminalResetMouseParams,
) -> Result<TerminalResetMouseResult, RpcError> {
    let id = resolve_pty(core, &p.terminal)?;
    if !record_pty(core, id)?.is_live() {
        return Err(RpcError::new(
            "not_found",
            format!("{} is not live", crate::terminals::address(id)),
            "reset_mouse clears mouse modes on a live terminal only",
        ));
    }
    core.pty_saw(p.caller.as_deref(), id);
    let was_tracking = {
        let mut st = core.lock();
        let screen = st.screens.get_mut(&id).ok_or_else(|| {
            RpcError::new(
                "not_found",
                format!("{} has no screen", crate::terminals::address(id)),
                "reset_mouse needs a live terminal",
            )
        })?;
        let was_tracking = screen.mouse_tracking();
        screen.write(RESET_MOUSE);
        // Every attached viewer sees the reset bytes so its own VT releases
        // mouse capture at once, without waiting for the next paint.
        for v in st.viewers.get_mut(&id).into_iter().flatten() {
            v.conn.with(|out| {
                out.data(v.channel, RESET_MOUSE);
            });
        }
        was_tracking
    };
    core.flush_saved().await?;
    Ok(TerminalResetMouseResult { was_tracking })
}

async fn start_pty(
    core: &Arc<Core>,
    p: TerminalRunParams,
    template: Option<crate::templates::Template>,
    afar: bool,
) -> Result<Terminal, RpcError> {
    not_stopping(&core.lock())?;
    core.ensure_holder().await.map_err(|e| {
        RpcError::new(
            "unavailable",
            format!("no holder: {e}"),
            "run h2 server restart on this machine, then retry; see holder.log and core.log in the state directory",
        )
    })?;
    let settings = crate::config::load(&core.paths.config)?;
    let (cols, rows) = match p.size {
        Some(size) if size.cols > 0 && size.rows > 0 => (size.cols, size.rows),
        Some(_) => return Err(RpcError::invalid_params("size.cols and size.rows must be at least 1")),
        None => settings.headless()?,
    };
    let from_afar = afar || p.caller.as_deref().is_some_and(|c| c.contains('/'));
    let cwd = crate::exec::folder(p.cwd.as_deref(), from_afar);
    let mut env = pty_child_env(crate::platform::program_env().await, p.env.clone());
    codex_wayland_display_quirk(&p.argv, &p.env, &mut env);
    let identity = format!(
        "{} {}",
        env.get("TERM_PROGRAM").map_or("", String::as_str),
        env.get("TERM_PROGRAM_VERSION").map_or("", String::as_str)
    )
    .trim()
    .to_string();
    let parent = match (&p.parent, &p.caller) {
        (Some(parent), _) => Some(resolve_any(core, parent)?.address()),
        (None, Some(caller)) if !p.no_parent && from_afar => {
            caller.split_once('/').and_then(|(_, addr)| TargetKey::parse(addr)).map(|_| caller.clone())
        }
        (None, Some(caller)) if !p.no_parent => match TargetKey::parse(caller) {
            Some(TargetKey::Terminal(id)) if core.lock().pty_reg.terminals.contains_key(&id) => {
                Some(crate::terminals::address(id))
            }
            Some(TargetKey::Agent(id)) if core.lock().reg.agents.contains_key(&id) => Some(crate::agents::address(id)),
            _ => None,
        },
        _ => None,
    };
    let (id, rx) = {
        let mut st = core.lock();
        not_stopping(&st)?;
        if let Some(name) = p.name.as_deref()
            && st.reg.agents.values().any(|a| a.is_live() && a.name.as_deref() == Some(name))
        {
            return Err(RpcError::new(
                "name_taken",
                format!("name {name:?} is already taken by a live agent"),
                "pick another with --name",
            ));
        }
        let instance = st
            .current()
            .ok_or_else(|| {
                RpcError::new(
                    "unavailable",
                    "no holder: the holder disconnected before the terminal could start",
                    "retry; if it keeps failing, run h2 server restart on this machine and check holder.log",
                )
            })?
            .instance
            .clone();
        let new = NewTerminal {
            template,
            die_with_parent: parent.is_some() && !p.outlive_parent,
            parent,
            notify: !p.no_notify,
            rm: p.rm,
            keep: p.keep,
            name: p.name,
            labels: labels(&p.labels),
            argv: p.argv.clone(),
            cwd: cwd.clone(),
            cols,
            rows,
            identity: identity.clone(),
            lineage: p.lineage,
        };
        let id = st.pty_reg.create(new, now_ms())?;
        let mut screen = ghostty_vt::Terminal::new(cols, rows, settings.history_bytes());
        screen.set_xtversion(&identity);
        if let Some(display) = &p.display {
            display.apply(&mut screen);
        }
        st.screens.insert(id, screen);
        let (mut env, scope, osc7577_token) = terminal_env(core, id, &cwd, env);
        if let Some(dark) = p.display.as_ref().and_then(|d| d.is_dark()) {
            env.entry("COLORFGBG".into()).or_insert_with(|| if dark { "15;0".into() } else { "0;15".into() });
        }
        let mut argv = p.argv;
        if cfg!(windows) {
            prepare_windows_pty_env(&argv, &mut env);
        }
        let prep = crate::pty_adapters::prepare_pty_launch(core, id, &mut argv, &mut env);
        let initial_saved_cli =
            crate::pty_adapters::extract_saved_cli_from_argv(&argv, None, prep.session_id.clone(), None);
        let addr = st.pty_reg.terminals[&id].address.clone();
        let mut tc = core.target_checkpoints(&mut st, &addr);
        tc.cli_kind = Some(prep.kind.as_str().into());
        if let Some(sid) = prep.session_id {
            tc.cli_session_id = Some(sid);
        }
        core.save_target_checkpoints(&mut st, tc);
        {
            let term = st.pty_reg.terminals.get_mut(&id).expect("just created");
            term.scope = Some(scope);
            term.osc7577_token = Some(osc7577_token);
            term.argv = argv.clone();
            term.remember_origin();
            term.restart_env = p.env;
            term.holder = Some(instance);
            term.saved_cli = initial_saved_cli;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        st.pending.insert(id, tx);
        let spawn = proto::Spawn { argv, env, cwd, cols, rows };
        core.save_pty(&st);
        st.link(id).expect("assigned holder").send(&proto::json_frame(proto::SPAWN, id, &spawn));
        (id, rx)
    };
    let spawn_ms = std::env::var("H2_SPAWN_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(10_000);
    let spawned = tokio::time::timeout(Duration::from_millis(spawn_ms), rx).await;
    let mut st = core.lock();
    match spawned {
        Ok(Ok(Ok(mut started))) => {
            drop(st);
            let term_addr = crate::terminals::address(id);
            core.pair.maybe_auto_bind_new_session(core, &term_addr, &started.cwd);
            if let Some(refreshed) = core.lock().pty_reg.terminals.get(&id).cloned() {
                started = refreshed;
            }
            let core_bg = Arc::clone(core);
            tokio::spawn(async move {
                let _ = crate::checkpoint::capture_target_checkpoint(
                    &core_bg,
                    crate::runtime::TargetKey::Terminal(id),
                    Some(0),
                    None,
                    None,
                    true,
                    false,
                )
                .await;
            });
            Ok(started)
        }
        other => {
            st.pending.remove(&id);
            let keep = st.pty_reg.terminals.get(&id).is_some_and(|t| {
                t.keep && t.is_live() && (t.reason.is_some() || t.pid.is_some() || !matches!(&other, Ok(Ok(Err(_)))))
            });
            if keep {
                let t = st.pty_reg.terminals.get_mut(&id).expect("kept live record");
                if t.pid.is_none() && t.reason.is_none() {
                    t.reason = Some("spawn_pending".into());
                    core.save_pty(&st);
                }
            } else {
                st.screens.remove(&id);
                core.pty_remove(&mut st, id);
            }
            let error = match other {
                Ok(Ok(Err(e))) => e,
                _ => "the holder did not answer".into(),
            };
            Err(RpcError::new("spawn_failed", error, "check the program name and cwd"))
        }
    }
}

/// Applies Windows-specific PTY shell environment defaults shared by initial runs,
/// kept-session recovery, and rollbacks:
/// - `cmd.exe`: injects OSC 9;9 (`$E]9;9;$P$E\`) into `PROMPT` for live CWD tracking.
/// - Git Bash / MSYS2 POSIX shells: sets `CHERE_INVOKING=1` so `/etc/profile` preserves
///   the terminal's working directory instead of `cd "$HOME"`.
pub(crate) fn prepare_windows_pty_env(argv: &[String], env: &mut BTreeMap<String, String>) {
    inject_windows_cmd_prompt_osc(argv, env);
    if let Some(program) = argv.first()
        && crate::foreground::is_windows_posix_shell(program)
        && !env.keys().any(|k| k.eq_ignore_ascii_case("CHERE_INVOKING"))
    {
        env.insert("CHERE_INVOKING".into(), "1".into());
    }
}

/// Ensures interactive Windows `cmd.exe` terminals emit OSC 9;9 (`$E]9;9;$P$E\`)
/// before every prompt so Herdr tracks `cd` changes immediately even if PEB reads lag or fail.
fn inject_windows_cmd_prompt_osc(argv: &[String], env: &mut BTreeMap<String, String>) {
    let Some(program) = argv.first() else { return };
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program).to_ascii_lowercase();
    if base != "cmd" && base != "cmd.exe" {
        return;
    }
    if argv.iter().skip(1).any(|a| a.eq_ignore_ascii_case("/c")) {
        return;
    }
    let existing_key = env.keys().find(|k| k.eq_ignore_ascii_case("PROMPT")).cloned();
    let existing_val = existing_key.as_ref().and_then(|k| env.get(k)).cloned();
    if existing_val.as_deref().is_some_and(|v| v.contains("]9;9;") || v.contains("]7;")) {
        return;
    }
    let base_prompt = existing_val.filter(|v| !v.is_empty()).unwrap_or_else(|| "$P$G".into());
    let key = existing_key.unwrap_or_else(|| "PROMPT".into());
    env.insert(key, format!("$E]9;9;$P$E\\{base_prompt}"));
}

/// Per-program runtime fields, shared by initial PTY runs and replacement shells.
pub(crate) fn terminal_env(
    core: &Core,
    id: u32,
    cwd: &str,
    mut env: BTreeMap<String, String>,
) -> (BTreeMap<String, String>, String, String) {
    env.insert("H2_TERMINAL_ID".into(), crate::terminals::address(id));
    env.insert("H2_TERMINAL_SOCKET".into(), core.paths.socket.display().to_string());
    let scope = crate::sweep::token();
    env.insert(crate::sweep::VAR.into(), scope.clone());
    let osc7577_token = crate::resume::generate_token();
    env.insert(crate::resume::TOKEN_ENV.into(), osc7577_token.clone());
    env.insert("PWD".into(), cwd.into());
    (env, scope, osc7577_token)
}

/// Core environment prepared for PTY terminal programs (`TERM`, `COLORTERM`, `TERM_PROGRAM`).
pub(crate) fn pty_child_env(
    base: BTreeMap<String, String>,
    extra: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = base
        .into_iter()
        .filter(|(k, _)| {
            !IDENTITY_VARS.contains(&k.as_str())
                && ![crate::sweep::VAR, crate::sweep::RUNTIME, crate::resume::TOKEN_ENV].contains(&k.as_str())
        })
        .collect();
    env.insert("TERM".into(), "xterm-256color".into());
    env.insert("COLORTERM".into(), "truecolor".into());
    env.insert("TERM_PROGRAM".into(), "ghostty".into());
    crate::platform::merge_env(&mut env, extra);
    if let Ok(session) = std::env::var("H2_SESSION") {
        env.insert("H2_SESSION".into(), session);
    }
    if let Some(lang) = crate::locale::for_programs(&env) {
        env.insert("LANG".into(), lang);
    }
    if env.get("TERM_PROGRAM").is_some_and(|p| p == "herdr2" || p == "herdr") {
        env.insert("TERM_PROGRAM".into(), "ghostty".into());
        env.remove("TERM_PROGRAM_VERSION");
    }
    env
}

/// Whether Codex CLI's XWayland display quirk could apply at all: only Codex
/// launches holding both `WAYLAND_DISPLAY` and `DISPLAY`, where the caller's
/// env does not pin its own `DISPLAY`. Cheap, so callers can gate the probe.
pub(crate) fn codex_wayland_display_quirk_applies(
    argv: &[String],
    extra_env: &BTreeMap<String, String>,
    env: &BTreeMap<String, String>,
) -> bool {
    crate::pty_adapters::PtyCliKind::detect(argv) == crate::pty_adapters::PtyCliKind::Codex
        && !extra_env.keys().any(|k| k.eq_ignore_ascii_case("DISPLAY"))
        && env.get("WAYLAND_DISPLAY").is_some_and(|v| !v.trim().is_empty())
        && env.get("DISPLAY").is_some_and(|v| !v.trim().is_empty())
}

/// Pure: removes `DISPLAY` from Codex's env when the compositor exposes no
/// Wayland clipboard data-control protocol. With both displays set, codex
/// copies through XWayland into a selection a native Wayland client never
/// receives and skips its OSC 52 fallback; without `DISPLAY` it goes straight
/// to OSC 52, which the terminal reports upstream. Returns whether it stripped.
pub(crate) fn strip_codex_wayland_display(
    env: &mut BTreeMap<String, String>,
    wayland_has_data_control: Option<bool>,
) -> bool {
    if wayland_has_data_control != Some(false) {
        return false;
    }
    let strip = env.get("WAYLAND_DISPLAY").is_some_and(|v| !v.trim().is_empty())
        && env.get("DISPLAY").is_some_and(|v| !v.trim().is_empty());
    if strip {
        env.remove("DISPLAY");
    }
    strip
}

/// Applies the quirk when it could apply, probing the compositor once
/// (bounded, cached per Wayland socket). Everything else, including shells,
/// other CLIs, X11-only sessions, and explicit `DISPLAY` overrides, is untouched.
pub(crate) fn codex_wayland_display_quirk(
    argv: &[String],
    extra_env: &BTreeMap<String, String>,
    env: &mut BTreeMap<String, String>,
) -> bool {
    if !codex_wayland_display_quirk_applies(argv, extra_env, env) {
        return false;
    }
    // The child's session may differ from the daemon's own environment, so the
    // compositor is probed through the display the program will actually see.
    let wayland_display = env.get("WAYLAND_DISPLAY").map(String::as_str).unwrap_or_default();
    let runtime_dir = env.get("XDG_RUNTIME_DIR").map(String::as_str).unwrap_or_default();
    let probe = crate::platform::wayland::wayland_has_data_control(wayland_display, runtime_dir);
    strip_codex_wayland_display(env, probe)
}

/// Spawns a headless background PTY terminal (`t*`) bound 1-to-1 to a Pair Mode main session.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn spawn_pair_cli_pty(
    core: &Arc<Core>,
    mut argv: Vec<String>,
    template: Option<crate::templates::Template>,
    cwd: String,
    parent: String,
    title: String,
    mut labels_map: BTreeMap<String, String>,
    extra_env: BTreeMap<String, String>,
    sandbox_access: Option<crate::drove::types::RoleAccessMode>,
    resume: Option<&crate::pair::resume::CliSpawnResume>,
) -> Result<(u32, String), RpcError> {
    not_stopping(&core.lock())?;
    core.ensure_holder().await.map_err(|e| {
        RpcError::new(
            "unavailable",
            format!("no holder: {e}"),
            "run h2 server restart on this machine, then retry; see holder.log and core.log in the state directory",
        )
    })?;
    let settings = crate::config::load(&core.paths.config)?;
    let (cols, rows) = settings.headless()?;
    let mut env = pty_child_env(crate::platform::program_env().await, extra_env.clone());
    codex_wayland_display_quirk(&argv, &extra_env, &mut env);
    // Strip workspace adoption markers so `herdr-app` keeps the CLI sub-agent collapsed under `parent`.
    env.remove("HERDR_SPACE");
    env.remove("HERDR_TAB");
    labels_map.remove("herdr.space");
    labels_map.remove("herdr.tab");

    let identity = format!(
        "{} {}",
        env.get("TERM_PROGRAM").map_or("", String::as_str),
        env.get("TERM_PROGRAM_VERSION").map_or("", String::as_str)
    )
    .trim()
    .to_string();

    let (id, rx) = {
        let mut st = core.lock();
        not_stopping(&st)?;
        let instance = st
            .current()
            .ok_or_else(|| {
                RpcError::new(
                    "unavailable",
                    "no holder: the holder disconnected before the terminal could start",
                    "retry; if it keeps failing, run h2 server restart on this machine and check holder.log",
                )
            })?
            .instance
            .clone();
        let new = NewTerminal {
            template,
            die_with_parent: true,
            parent: Some(parent),
            notify: false,
            rm: false,
            keep: false,
            name: None,
            labels: labels_map,
            argv: argv.clone(),
            cwd: cwd.clone(),
            cols,
            rows,
            identity: identity.clone(),
            lineage: None,
        };
        let id = st.pty_reg.create(new, now_ms())?;
        let mut screen = ghostty_vt::Terminal::new(cols, rows, settings.history_bytes());
        screen.set_xtversion(&identity);
        st.screens.insert(id, screen);
        let (mut env, scope, osc7577_token) = terminal_env(core, id, &cwd, env);
        if cfg!(windows) {
            prepare_windows_pty_env(&argv, &mut env);
        }
        let prep = crate::pty_adapters::prepare_pty_launch(core, id, &mut argv, &mut env);
        let seeded_sid = resume.map(|r| r.session_id.clone()).or(prep.session_id.clone());
        let seeded_path = resume.and_then(|r| r.transcript_path.clone());
        let initial_saved_cli =
            crate::pty_adapters::extract_saved_cli_from_argv(&argv, None, seeded_sid.clone(), seeded_path.clone());
        let addr = st.pty_reg.terminals[&id].address.clone();
        let mut tc = core.target_checkpoints(&mut st, &addr);
        tc.cli_kind = Some(prep.kind.as_str().into());
        if let Some(sid) = seeded_sid {
            tc.cli_session_id = Some(sid);
        }
        if let Some(path) = seeded_path {
            tc.cli_transcript_path = Some(path);
        }
        core.save_target_checkpoints(&mut st, tc);

        let spawn_argv = match sandbox_access {
            Some(access) => crate::drove::sandbox::wrap_worker_argv(&argv, &core.drove.paths, &cwd, access, true).0,
            None => argv.clone(),
        };
        {
            let term = st.pty_reg.terminals.get_mut(&id).expect("just created");
            term.scope = Some(scope);
            term.osc7577_token = Some(osc7577_token);
            term.argv = argv;
            term.title = title;
            term.remember_origin();
            term.restart_env = extra_env;
            term.restart_env.remove("H2_PAIR_RECEIPT_KEY");
            term.holder = Some(instance);
            term.saved_cli = initial_saved_cli;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        st.pending.insert(id, tx);
        let spawn = proto::Spawn { argv: spawn_argv, env, cwd, cols, rows };
        core.save_pty(&st);
        st.link(id).expect("assigned holder").send(&proto::json_frame(proto::SPAWN, id, &spawn));
        (id, rx)
    };

    let spawn_ms = std::env::var("H2_SPAWN_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(10_000);
    let spawned = tokio::time::timeout(Duration::from_millis(spawn_ms), rx).await;
    match spawned {
        Ok(Ok(Ok(started))) => {
            core.flush_saved().await?;
            Ok((id, started.address))
        }
        other => {
            let mut st = core.lock();
            st.pending.remove(&id);
            st.screens.remove(&id);
            core.pty_remove(&mut st, id);
            let error = match other {
                Ok(Ok(Err(e))) => e,
                _ => "the holder did not answer".into(),
            };
            Err(RpcError::new("spawn_failed", error, "check the CLI program name and cwd"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_windows_pty_env_sets_cmd_prompt_and_git_bash_chere_without_clobbering() {
        let mut cmd_env = BTreeMap::new();
        prepare_windows_pty_env(&[r"C:\Windows\System32\cmd.exe".into()], &mut cmd_env);
        assert!(cmd_env.get("PROMPT").is_some_and(|p| p.contains("9;9;")));
        assert!(!cmd_env.contains_key("CHERE_INVOKING"));

        let mut bash_env = BTreeMap::new();
        prepare_windows_pty_env(&[r"C:\Program Files\Git\bin\bash.exe".into(), "-lic".into()], &mut bash_env);
        assert_eq!(bash_env.get("CHERE_INVOKING").map(String::as_str), Some("1"));
        assert!(!bash_env.contains_key("PROMPT"));

        let mut custom_bash_env = BTreeMap::from([("CHERE_INVOKING".into(), "0".into())]);
        prepare_windows_pty_env(&[r"C:\Program Files\Git\bin\bash.exe".into()], &mut custom_bash_env);
        assert_eq!(custom_bash_env.get("CHERE_INVOKING").map(String::as_str), Some("0"));
    }

    fn codex_env() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("WAYLAND_DISPLAY".into(), "wayland-0".into()),
            ("DISPLAY".into(), ":0".into()),
            ("TERM".into(), "xterm-256color".into()),
        ])
    }

    #[test]
    fn codex_display_quirk_strips_only_without_wayland_data_control() {
        let argv = vec!["codex".into(), "--no-daemon".into()];
        let extra = BTreeMap::new();
        assert!(codex_wayland_display_quirk_applies(&argv, &extra, &codex_env()));
        for (probe, expect_display) in [(Some(false), None), (Some(true), Some(":0".into())), (None, Some(":0".into()))]
        {
            let mut env = codex_env();
            assert_eq!(strip_codex_wayland_display(&mut env, probe), expect_display.is_none());
            assert_eq!(env.get("DISPLAY"), expect_display.as_ref());
            assert_eq!(env.get("WAYLAND_DISPLAY").map(String::as_str), Some("wayland-0"), "Wayland is kept");
        }
    }

    #[test]
    fn codex_display_quirk_needs_codex_with_both_displays_and_no_explicit_display() {
        let codex = vec!["codex".into()];
        let extra = BTreeMap::new();
        // Shells and other CLIs never qualify, so they never pay for a probe.
        for argv in [vec!["bash".into()], vec!["claude".into(), "--dangerously-skip-permissions".into()]] {
            assert!(!codex_wayland_display_quirk_applies(&argv, &extra, &codex_env()));
        }
        // An X11-only session (no Wayland display) is untouched.
        let mut x11 = codex_env();
        x11.remove("WAYLAND_DISPLAY");
        assert!(!codex_wayland_display_quirk_applies(&codex, &extra, &x11));
        // No XWayland display to strip.
        let mut wayland_only = codex_env();
        wayland_only.remove("DISPLAY");
        assert!(!codex_wayland_display_quirk_applies(&codex, &extra, &wayland_only));
        // Empty values count as missing.
        let mut blanks = codex_env();
        blanks.insert("DISPLAY".into(), "  ".into());
        assert!(!codex_wayland_display_quirk_applies(&codex, &extra, &blanks));
        // The caller pinning its own DISPLAY wins over any quirk, in any casing.
        for key in ["DISPLAY", "Display", "display"] {
            let extra = BTreeMap::from([(key.to_string(), ":1".into())]);
            assert!(!codex_wayland_display_quirk_applies(&codex, &extra, &codex_env()), "{key}");
        }
    }

    #[test]
    fn strip_requires_a_wayland_display_and_keeps_a_blank_x11_one() {
        let mut env = BTreeMap::from([("WAYLAND_DISPLAY".into(), "wayland-0".into()), ("DISPLAY".into(), "".into())]);
        assert!(!strip_codex_wayland_display(&mut env, Some(false)));
        assert_eq!(env.get("DISPLAY").map(String::as_str), Some(""));
        let mut no_wayland = BTreeMap::from([("DISPLAY".into(), ":0".into())]);
        assert!(!strip_codex_wayland_display(&mut no_wayland, Some(false)));
        assert_eq!(no_wayland.get("DISPLAY").map(String::as_str), Some(":0"));
    }
}
