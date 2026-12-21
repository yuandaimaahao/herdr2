use super::*;

type TerminalSessionContext = (Option<String>, Option<String>, Option<String>, Option<String>);

fn resolve_terminal_session_context(core: &Core, target: Option<&str>) -> Result<TerminalSessionContext, RpcError> {
    let Some(raw) = target.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((None, None, None, None));
    };
    let tk = resolve_any(core, raw)?;
    let mut st = core.lock();
    match tk {
        TargetKey::Terminal(id) => {
            let t = st
                .pty_reg
                .terminals
                .get(&id)
                .cloned()
                .ok_or_else(|| RpcError::new("not_found", "terminal not found", ""))?;
            let cwd = t
                .foreground
                .as_ref()
                .map(|f| f.cwd.as_str())
                .filter(|s| !s.is_empty())
                .or(t.last_cwd.as_deref())
                .unwrap_or(&t.cwd)
                .to_string();
            let tc = core.target_checkpoints(&mut st, &t.address);
            let (agent, active_sid) = crate::cli_sessions::detect_terminal_cli_agent(&t, Some(&tc));
            Ok((Some(cwd), agent, active_sid, tc.cli_transcript_path))
        }
        TargetKey::Agent(id) => {
            let a = st.reg.agents.get(&id).ok_or_else(|| RpcError::new("not_found", "agent not found", ""))?;
            Ok((
                Some(a.cwd.clone()),
                a.agent.as_deref().and_then(crate::cli_sessions::canonical_cli_agent).map(str::to_string),
                a.acp_session_id.clone(),
                None,
            ))
        }
    }
}

pub(super) async fn session_list(
    core: Ctx<'_>,
    p: SessionListParams,
) -> Result<crate::cli_sessions::CliSessionListResult, RpcError> {
    let (target_cwd, target_agent, active_sid, active_tpath) =
        resolve_terminal_session_context(core, p.target.as_deref())?;
    let cwd = p
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(target_cwd)
        .unwrap_or_default();
    let agent = p
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| target_agent.clone())
        .unwrap_or_else(|| "all".to_string());
    if cwd.is_empty() {
        return Err(RpcError::invalid_params("session.list requires `cwd` or a valid `target`"));
    }
    let state_dir = core.paths.state.clone();
    let limit = p.limit;
    tokio::task::spawn_blocking(move || {
        crate::cli_sessions::list_cli_sessions(
            &state_dir,
            &cwd,
            &agent,
            target_agent.as_deref(),
            active_sid.as_deref(),
            active_tpath.as_deref(),
            limit,
        )
    })
    .await
    .map_err(|e| RpcError::internal(format!("session.list task panicked: {e}")))
}

pub(super) async fn session_read(
    core: Ctx<'_>,
    p: SessionReadParams,
) -> Result<crate::cli_sessions::CliSessionReadResult, RpcError> {
    let (target_cwd, target_agent, _, _) = resolve_terminal_session_context(core, p.target.as_deref())?;
    let cwd = p.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).or(target_cwd);
    let agent = p
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(target_agent)
        .unwrap_or_default();
    if agent.is_empty() {
        return Err(RpcError::invalid_params("session.read requires `agent` or a CLI agent `target`"));
    }
    let sid = p.session_id;
    let state_dir = core.paths.state.clone();
    let limit = p.limit;
    tokio::task::spawn_blocking(move || {
        crate::cli_sessions::read_cli_session(&state_dir, cwd.as_deref(), &agent, &sid, limit)
    })
    .await
    .map_err(|e| RpcError::internal(format!("session.read task panicked: {e}")))?
    .map_err(|msg| RpcError::new("not_found", msg, ""))
}
