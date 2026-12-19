//! Pair ACP and CLI launch configuration.
use super::*;

pub(crate) struct PairSpawnSpec {
    pub agent: String,
    pub cwd: String,
    pub parent: String,
    pub title: String,
    pub labels: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fast: Option<bool>,
    pub permissions: crate::permissions::PermissionMode,
    pub sandbox: bool,
    pub system_prompt: Option<String>,
    /// Owner checkout to protect alongside the restricted reviewer's checkout.
    pub review_owner: Option<String>,
    pub resume: Option<crate::pair::resume::AcpSpawnResume>,
}

pub(crate) struct PairSpawnResult {
    pub agent_id: u32,
    pub address: String,
    pub use_quiet: bool,
    pub resumed_session: bool,
}

/// Spawns a native `herdr2` headless ACP `a*` sub-agent bound 1-to-1 to a Pair Mode main session.
pub(crate) async fn spawn_pair_agent(core: &Arc<Core>, req: PairSpawnSpec) -> Result<PairSpawnResult, RpcError> {
    not_stopping(&core.lock())?;
    if !std::path::Path::new(&req.cwd).is_dir() {
        return Err(RpcError::new("spawn_failed", format!("missing working directory {}", req.cwd), ""));
    }
    let settings = crate::config::load(&core.paths.config)?;
    let inject_worker = settings.inject_mcp() && req.labels.get("pair.role").is_some_and(|v| v == "sub");
    let mut resolved = presets::resolve(Some(&req.agent), &[], None, &settings.agents)?;

    let base_env = crate::platform::program_env().await;
    let env = child_env(base_env, req.env);
    core.adapters.ensure_for_launch(core, resolved.preset.as_deref(), &resolved.argv, &env).await;
    if let Some((_, effective_argv)) =
        presets::resolve_acp_command_in_env(resolved.preset.as_deref(), &resolved.argv, &env)
    {
        resolved.argv = effective_argv;
    }

    let mut wrapped_argv = crate::pair::reviewer_access::wrap(
        core,
        &resolved.argv,
        &req.cwd,
        req.sandbox,
        req.review_owner.as_deref(),
        req.labels.get("pair.role").is_some_and(|r| r == "explorer"),
    )?;

    let skip_permissions = req.permissions == crate::permissions::PermissionMode::ApproveAll;
    if skip_permissions {
        presets::ensure_agy_skip_permissions(&mut wrapped_argv);
    }

    let mut overrides = BTreeMap::new();
    let is_agy = matches!(req.agent.as_str(), "agy" | "antigravity");
    let has_embedded_effort = req.model.as_deref().is_some_and(crate::acp::model_has_embedded_effort);
    if !is_agy
        && !has_embedded_effort
        && let Some(eff) = &req.effort
        && !eff.trim().is_empty()
    {
        overrides.insert("reasoning_effort".into(), serde_json::Value::String(eff.clone()));
    }
    let has_embedded_fast = req.model.as_deref().is_some_and(|m| m.trim().to_ascii_lowercase().ends_with("-fast"));
    if !has_embedded_fast
        && let Some(fast) = req.fast
        && (fast || req.agent == "codex")
    {
        overrides.insert("fast-mode".into(), serde_json::Value::Bool(fast));
    }

    let is_claude = presets::is_claude_agent(resolved.preset.as_deref(), &wrapped_argv);
    let mode = (is_claude && skip_permissions).then(|| "bypassPermissions".to_string());

    let (id, address, env) = {
        let mut st = core.lock();
        not_stopping(&st)?;
        let new = NewAgent {
            template: None,
            die_with_parent: true,
            parent: Some(req.parent.clone()),
            notify: false,
            rm: false,
            keep: false,
            name: None,
            labels: req.labels,
            argv: wrapped_argv.clone(),
            cwd: req.cwd.clone(),
            agent: resolved.preset.clone(),
            system_prompt: req.system_prompt.clone(),
            model: req.model.clone(),
            mode: mode.clone(),
            inject_mcp: false,
            permission_mode: req.permissions,
            lineage: None,
        };
        let id = st.reg.create(new, now_ms())?;
        st.recovering.insert(id);
        let (env, scope) = agent_env(core, id, &req.cwd, env);
        let a = st.reg.agents.get_mut(&id).expect("just created");
        a.scope = Some(scope);
        a.title = req.title.clone();
        a.config_overrides = overrides.clone();
        let addr = a.address.clone();
        core.save(&st);
        (id, addr, env)
    };

    let mcp_exe = crate::client::exe_path().map(|exe| exe.display().to_string()).unwrap_or_else(|| "herdr2".into());
    let spec = SpawnSpec {
        address: address.clone(),
        argv: wrapped_argv,
        env,
        cwd: req.cwd,
        resume_session_id: req.resume.as_ref().map(|r| r.session_id.clone()),
        can_load_session: req.resume.as_ref().is_some_and(|r| r.can_load_session),
        system_prompt: req.system_prompt,
        fallback_handoff_context: req.resume.as_ref().and_then(|r| r.fallback_handoff.clone()),
        model: req.model,
        mode,
        dangerously_skip_permissions: skip_permissions,
        config_overrides: overrides,
        inject_mcp: false,
        mcp_profile: inject_worker.then(|| "pair-worker".into()),
        mcp_exe,
        socket: core.paths.socket.display().to_string(),
        handshake_timeout: None,
    };

    // A pool entry cannot inherit this binding's per-process identity and receipt key.
    let (started, warm_scope, resumed_session) =
        crate::pair::resume::claim(core, resolved.preset.as_deref(), spec, true, id).await?;

    {
        let mut st = core.lock();
        st.recovering.remove(&id);
        if st.stopping || st.killing.contains(&id) || !st.reg.agents.get(&id).is_some_and(Agent::is_live) {
            started.transport.kill();
            core.remove(&mut st, id);
            return Err(RpcError::new("unavailable", "the core is stopping", "run it again once restarted"));
        }
        let agent_info = started.agent_info.clone();
        let acp_sid = started.session_id.clone();
        let can_load = started.can_load_session;
        let prompt_caps = started.prompt_capabilities;
        let config_options = started.config_options.clone();
        let available_commands = started.available_commands.clone();
        let context_usage = started.context_usage;
        let handle = acp::spawn_actor(core.clone(), id, started);
        let pid = handle.transport.pid();
        st.sessions.insert(id, handle);
        {
            let a = st.reg.agents.get_mut(&id).expect("just created");
            if let Some(ws) = warm_scope {
                a.scope = Some(ws);
            }
            a.pid = pid;
            a.acp_session_id = Some(acp_sid);
            a.can_load_session = can_load;
            a.prompt_capabilities = Some(prompt_caps);
            a.config_options = config_options;
            if let Some(usage) = context_usage {
                a.context_usage = Some(if resumed_session {
                    crate::acp::proto::AcpContextUsage::merge(a.context_usage, usage)
                } else {
                    usage
                });
            }
            if !available_commands.is_empty() {
                a.available_commands = available_commands;
            }
            acp::sync_config_to_agent(a);
            if agent_info.is_some() {
                a.agent_info = agent_info;
            }
            a.program_started_ms = Some(now_ms());
            a.reported = true;
            let _ = crate::status::apply(a, &StatusReport::root("idle"));
        }
        crate::pair::resume::hydrate_if_resumed(
            &core.paths.state,
            &mut st,
            id,
            &address,
            req.resume.as_ref(),
            resumed_session,
        );
        let created = st.reg.agents.get(&id).expect("just created").clone();
        let public = serde_json::to_value(Public(created)).unwrap_or_default();
        core.emit(&mut st, "created", id, public);
        core.save(&st);
        core.changed.notify_waiters();
    }
    core.flush_saved().await?;
    Ok(PairSpawnResult { agent_id: id, address, use_quiet: false, resumed_session })
}

pub(crate) struct PairCliSpawnSpec {
    pub agent: String,
    pub argv: Vec<String>,
    pub cwd: String,
    pub parent: String,
    pub title: String,
    pub labels: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permissions: crate::permissions::PermissionMode,
    pub sandbox: bool,
    /// Workspace access mode (`Writable` for sub-agents, `Readonly` for reviewers).
    pub access: crate::drove::types::RoleAccessMode,
    pub resume: Option<crate::pair::resume::CliSpawnResume>,
}

/// Spawns a background PTY CLI session (`t*`) bound 1-to-1 to a Pair Mode main session.
pub(crate) async fn spawn_pair_cli_terminal(
    core: &Arc<Core>,
    req: PairCliSpawnSpec,
) -> Result<PairSpawnResult, RpcError> {
    not_stopping(&core.lock())?;
    if !std::path::Path::new(&req.cwd).is_dir() {
        return Err(RpcError::new("spawn_failed", format!("missing working directory {}", req.cwd), ""));
    }
    let clean_agent = req.agent.trim();
    let mut template_opt = None;
    let mut argv = if !req.argv.is_empty() {
        req.argv.clone()
    } else if !clean_agent.is_empty() {
        if let Some(t) = crate::templates::load(&core.paths, clean_agent)? {
            if t.command.trim().is_empty() {
                return Err(RpcError::invalid_params(format!("template {clean_agent:?} has no terminal command")));
            }
            let cmd = vec!["sh".into(), "-c".into(), t.command.clone()];
            template_opt = Some(t);
            cmd
        } else {
            crate::cron::runner::resolve_cli_preset_argv_with_permissions(clean_agent, req.permissions)
        }
    } else {
        Vec::new()
    };
    if argv.is_empty() {
        return Err(RpcError::invalid_params("CLI sub-agent resolved to an empty command line"));
    }
    let resume_sid = template_opt.is_none().then(|| req.resume.as_ref().map(|r| r.session_id.as_str())).flatten();
    let resumed_session = crate::pair::resume::finish_cli_argv(
        &mut argv,
        clean_agent,
        req.model.as_deref(),
        req.effort.as_deref(),
        req.access == crate::drove::types::RoleAccessMode::Readonly,
        resume_sid,
    );
    let cli_kind = crate::pty_adapters::PtyCliKind::detect(&argv);
    let quiet_from_tpl = template_opt.as_ref().map(|t| t.ready_when_quiet);
    let use_quiet = quiet_from_tpl.unwrap_or({
        !matches!(
            cli_kind,
            crate::pty_adapters::PtyCliKind::Claude
                | crate::pty_adapters::PtyCliKind::Codebuddy
                | crate::pty_adapters::PtyCliKind::Codex
                | crate::pty_adapters::PtyCliKind::Agy
        ) || !req.argv.is_empty()
    });

    let (id, address) = crate::api::pty::spawn_pair_cli_pty(
        core,
        argv,
        template_opt,
        req.cwd,
        req.parent,
        req.title,
        req.labels,
        req.env,
        (req.sandbox).then_some(req.access),
        req.resume.as_ref(),
    )
    .await?;
    Ok(PairSpawnResult { agent_id: id, address, use_quiet, resumed_session })
}
