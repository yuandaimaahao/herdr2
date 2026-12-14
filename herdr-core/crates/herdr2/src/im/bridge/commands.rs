#[allow(unused_imports)]
use super::*;

impl ConversationBridge {
    pub(super) async fn try_route_command(
        self: &Arc<Self>,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        msg: &InboundMessage,
        trimmed: &str,
    ) -> bool {
        let reply_opts = SendOpts { reply_to: Some(msg.message_id.clone()), thread_id: msg.thread_id.clone() };
        let actor = msg.sender_name.as_deref().unwrap_or(&msg.sender_id);

        // 1. Approval shortcut: /yes, /no, 1, 2
        if matches!(trimmed, "/yes" | "/no" | "1" | "2") {
            let pending_aid = {
                let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.approvals
                    .values()
                    .filter(|a| a.account_id == cfg.id && a.peer_id == msg.peer_id)
                    .max_by_key(|a| a.approval_id)
                    .map(|a| a.approval_id)
            };
            if let Some(aid) = pending_aid {
                let approve = matches!(trimmed, "/yes" | "1");
                let _ = self.resolve_approval_by_id(gw, aid, approve, actor).await;
                return true;
            }
        }

        // 2. Ask shortcut: /ask ... or bare option number when a single ask is pending
        let lower = trimmed.to_ascii_lowercase();
        if lower == "/ask" || lower == "/answer" {
            let pending = {
                let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.asks
                    .values()
                    .filter(|a| a.account_id == cfg.id && a.peer_id == msg.peer_id)
                    .max_by_key(|a| a.ask_id)
                    .map(|a| a.prompt.clone())
            };
            match pending {
                Some(prompt) => {
                    let _ = gw.send_ask(&msg.peer_id, &prompt).await;
                }
                None => {
                    let _ = gw.send_text(&msg.peer_id, "ℹ️ 当前没有待你回答的问题。", reply_opts).await;
                }
            }
            return true;
        }
        if lower.starts_with("/ask ") || lower.starts_with("/answer ") {
            let answer_raw = trimmed.split_once(' ').map_or("", |(_, r)| r).trim();
            if self.try_resolve_ask_text(cfg, gw, &msg.peer_id, answer_raw, actor).await {
                return true;
            }
            let _ = gw.send_text(&msg.peer_id, "ℹ️ 当前没有待你回答的问题。", reply_opts).await;
            return true;
        }
        if !trimmed.starts_with('/') && trimmed.chars().all(|c| c.is_ascii_digit()) && !trimmed.is_empty() {
            let has_single_ask = {
                let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.asks.values().filter(|a| a.account_id == cfg.id && a.peer_id == msg.peer_id).count() == 1
            };
            if has_single_ask && self.try_resolve_ask_text(cfg, gw, &msg.peer_id, trimmed, actor).await {
                return true;
            }
        }

        // 3. Direct agent mention shortcut: `@a1 <消息>`, `@t2 <消息>`, `@devbox/a1 <消息>`, or bare `@a1`
        if let Some(after_at) = trimmed.strip_prefix('@')
            && !after_at.is_empty()
        {
            let (selector, trailing) = split_first_token(after_at);
            if let Some(chosen) = self.resolve_live_agent_mention(selector) {
                if trailing.is_empty() && msg.attachments.is_empty() {
                    self.bind_and_announce_target(cfg, gw, &msg.peer_id, &chosen, reply_opts).await;
                } else {
                    if !self.host.is_peer_target_pinned(&cfg.id, &msg.peer_id) {
                        self.host.set_active_target(&cfg.id, &msg.peer_id, Some(chosen.address.clone()), false);
                    }
                    self.deliver_message_to_target(cfg, gw, msg, &chosen.address, trailing).await;
                }
                return true;
            }
        }

        if !trimmed.starts_with('/') {
            return false;
        }

        // Strip optional @bot_username suffix on Telegram commands like `/help@mybot`
        let (raw_cmd_token, rest_raw) = split_first_token(&trimmed[1..]);
        let cmd = raw_cmd_token.split('@').next().unwrap_or(raw_cmd_token).to_ascii_lowercase();
        let rest: Vec<&str> = rest_raw.split_whitespace().collect();
        let rest_joined = rest_raw.trim().to_string();

        match cmd.as_str() {
            "help" | "start" => {
                let _ = self.send_chunked(cfg, gw, &msg.peer_id, &help_text(), reply_opts).await;
                true
            }
            "agents" | "agent" | "sessions" | "list" | "ls" => {
                self.cmd_agents(cfg, gw, &msg.peer_id, &rest_joined, reply_opts).await;
                true
            }
            "use" | "select" | "chat" | "switch" | "resume" => {
                self.cmd_use(cfg, gw, msg, &rest_joined, reply_opts).await;
                true
            }
            "send" | "tell" | "to" => {
                self.cmd_send(cfg, gw, msg, &rest_joined, reply_opts).await;
                true
            }
            "new" | "create" | "spawn" => {
                self.cmd_new(cfg, gw, msg, &rest_joined, reply_opts, true).await;
                true
            }
            "workspaces" => {
                let body = self.render_workspaces();
                let _ = self.send_chunked(cfg, gw, &msg.peer_id, &body, reply_opts).await;
                true
            }
            "addworkspace" => {
                self.cmd_add_workspace(cfg, gw, &msg.peer_id, &rest_joined, reply_opts).await;
                true
            }
            "stop" => {
                self.cmd_stop(cfg, gw, &msg.peer_id, reply_opts).await;
                true
            }
            "end" => {
                self.host.set_active_target(&cfg.id, &msg.peer_id, None, false);
                let _ = gw
                    .send_text(
                        &msg.peer_id,
                        "✓ **已解绑当前活动会话**\n\n> 发送 `/sessions` 切换已有会话，或 `/new <提示词>` 新建会话。",
                        reply_opts,
                    )
                    .await;
                true
            }
            "status" => {
                let body = self.render_status(cfg, &msg.peer_id);
                let _ = self.send_chunked(cfg, gw, &msg.peer_id, &body, reply_opts).await;
                true
            }
            "model" | "models" => {
                self.cmd_model(cfg, gw, &msg.peer_id, &rest_joined, reply_opts).await;
                true
            }
            "preset" | "presets" => {
                self.cmd_preset(cfg, gw, &msg.peer_id, &rest_joined, reply_opts).await;
                true
            }
            "diff" | "patch" => {
                self.cmd_diff(cfg, gw, &msg.peer_id, reply_opts).await;
                true
            }
            "read" => {
                let lines = rest.first().and_then(|s| s.parse::<usize>().ok()).unwrap_or(60).clamp(10, 300);
                self.cmd_read(cfg, gw, &msg.peer_id, lines, false, reply_opts).await;
                true
            }
            "raw" => {
                let lines = rest.first().and_then(|s| s.parse::<usize>().ok()).unwrap_or(60).clamp(10, 300);
                self.cmd_read(cfg, gw, &msg.peer_id, lines, true, reply_opts).await;
                true
            }
            _ => false,
        }
    }

    pub(super) async fn cmd_agents(
        self: &Arc<Self>,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        _arg: &str,
        opts: SendOpts,
    ) {
        self.warm_all_remote_sessions_meta().await;
        let sessions = self.collect_sessions();
        let active = self.host.active_target(&cfg.id, peer_id);
        let body = render_agents_markdown(&sessions, active.as_deref());
        if sessions.is_empty() || body.chars().count() > cfg.effective_max_chars() {
            let _ = self.send_chunked(cfg, gw, peer_id, &body, opts).await;
            return;
        }
        let items: Vec<AgentListItem> = sessions
            .iter()
            .enumerate()
            .map(|(i, s)| AgentListItem {
                index: i + 1,
                address: s.address.clone(),
                name: s.name.clone(),
                is_pty: s.is_pty,
                preset_or_prog: s.preset_or_prog.clone(),
                agent_type: s.agent_type.clone(),
                model: s.model.clone(),
                effort: s.effort.clone(),
                cwd: s.cwd.clone(),
                status_state: s.status.clone(),
                status_detail: s.status_detail.clone(),
                completed_turns: s.completed_turns,
                completed_tasks: s.completed_tasks.clone(),
                summary: s.summary.clone(),
                is_active: active.as_deref() == Some(s.address.as_str()),
                is_live: s.is_live,
                is_trashed: s.is_trashed,
            })
            .collect();
        if gw.send_agent_list(peer_id, &items, &body, opts.clone()).await.is_err() {
            let _ = self.send_chunked(cfg, gw, peer_id, &body, opts).await;
        }
    }

    pub(super) fn resolve_session_selector(&self, selector: &str) -> Option<SessionEntry> {
        let sel = selector.trim();
        if sel.is_empty() {
            return None;
        }
        let sessions = self.collect_sessions();
        if let Ok(idx) = sel.parse::<usize>() {
            return idx.checked_sub(1).and_then(|i| sessions.get(i).cloned());
        }
        sessions
            .iter()
            .find(|s| s.address.eq_ignore_ascii_case(sel))
            .or_else(|| sessions.iter().find(|s| s.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(sel))))
            .cloned()
    }

    pub(super) fn resolve_live_agent_mention(&self, selector: &str) -> Option<SessionEntry> {
        let sel = selector.trim();
        if sel.is_empty() {
            return None;
        }
        let sessions = self.collect_sessions();
        sessions
            .iter()
            .filter(|s| s.is_live)
            .find(|s| s.address.eq_ignore_ascii_case(sel))
            .or_else(|| {
                sessions
                    .iter()
                    .filter(|s| s.is_live)
                    .find(|s| s.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(sel)))
            })
            .cloned()
    }

    pub(super) async fn bind_and_announce_target(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        chosen: &SessionEntry,
        opts: SendOpts,
    ) {
        self.host.set_active_target(&cfg.id, peer_id, Some(chosen.address.clone()), true);
        if chosen.is_pty {
            let use_transcript = matches!(cfg.effective_cli_output_mode(), "auto" | "transcript");
            self.seed_pty_cursor_if_missing(&cfg.id, &chosen.address, use_transcript).await;
        }
        let kind_label = if chosen.is_pty { "CLI (PTY)" } else { "ACP 智能体" };
        let status_badge = format_status_badge(&chosen.status, chosen.status_detail.as_deref(), chosen.is_live);
        let name_part = chosen
            .name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
            .map(|n| format!(" · 名称 `{n}`"))
            .unwrap_or_default();
        let lines = [format!("✓ **已选中 `{}`**（{kind_label} · `{}`{name_part}）", chosen.address, chosen.preset_or_prog),
            format!("- **当前状态**：{status_badge}"),
            format!("- **工作目录**：`{}`", chosen.cwd),
            format!("- **已完成任务**：{}", format_completed_tasks_inline(chosen)),
            String::new(),
            "> 现在直接发送消息即可与该 Agent 持续对话；也可发 `/send <id> <消息>` 或 `@<id> <消息>` 向其他 Agent 发消息。".into()];
        let _ = gw.send_text(peer_id, &lines.join("\n"), opts).await;
    }

    pub(super) async fn cmd_use(
        self: &Arc<Self>,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        msg: &InboundMessage,
        arg: &str,
        opts: SendOpts,
    ) {
        let arg = arg.trim();
        if arg.is_empty() {
            let _ = gw
                .send_text(
                    &msg.peer_id,
                    "❌ 缺少 Agent ID、编号或名称。\n\n> 用法：`/use a1`、`/use 1` 或 `/use a1 你好`（先发 `/agents` 查看列表）",
                    opts,
                )
                .await;
            return;
        }

        let (selector, trailing_msg) = split_first_token(arg);
        let Some(chosen) = self.resolve_session_selector(selector) else {
            let _ = gw
                .send_text(
                    &msg.peer_id,
                    &format!("❌ 未找到在线 Agent `{selector}`。\n\n> 请发送 `/agents` 查看全部可用 Agent。"),
                    opts,
                )
                .await;
            return;
        };

        if trailing_msg.is_empty() && msg.attachments.is_empty() {
            self.bind_and_announce_target(cfg, gw, &msg.peer_id, &chosen, opts).await;
        } else {
            self.host.set_active_target(&cfg.id, &msg.peer_id, Some(chosen.address.clone()), true);
            self.deliver_message_to_target(cfg, gw, msg, &chosen.address, trailing_msg).await;
        }
    }

    pub(super) async fn cmd_send(
        self: &Arc<Self>,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        msg: &InboundMessage,
        arg: &str,
        opts: SendOpts,
    ) {
        let arg = arg.trim();
        let (selector, body) = split_first_token(arg);
        if selector.is_empty() || (body.is_empty() && msg.attachments.is_empty()) {
            let _ = gw
                .send_text(
                    &msg.peer_id,
                    "❌ 用法：`/send <agent_id|编号|名称> <消息内容>`\n\n> 示例：`/send a1 帮我跑一下单测` 或直接发 `@a1 帮我跑一下单测`",
                    opts,
                )
                .await;
            return;
        }

        let Some(chosen) = self.resolve_session_selector(selector) else {
            let _ = gw
                .send_text(
                    &msg.peer_id,
                    &format!("❌ 未找到在线 Agent `{selector}`。\n\n> 请发送 `/agents` 查看全部可用 Agent。"),
                    opts,
                )
                .await;
            return;
        };

        self.deliver_message_to_target(cfg, gw, msg, &chosen.address, body).await;
    }

    pub(super) async fn cmd_new(
        self: &Arc<Self>,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        msg: &InboundMessage,
        raw_args: &str,
        opts: SendOpts,
        allow_overrides: bool,
    ) {
        let mut cwd: Option<String> = cfg.default_cwd.clone();
        let mut preset: Option<String> = cfg.default_preset.clone();
        let mut is_cli = cfg.is_cli_mode();
        let mut agent_name: Option<String> = None;
        let mut explicit_override = allow_overrides;
        let target_machine: Option<String> = cfg
            .default_machine
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("local"))
            .map(String::from);

        let prompt = if allow_overrides {
            let parsed = parse_new_agent_args(raw_args);
            if let Some(p) = parsed.preset {
                preset = Some(p);
                explicit_override = true;
            }
            if let Some(mode_cli) = parsed.is_cli {
                is_cli = mode_cli;
                explicit_override = true;
            }
            if let Some(name) = parsed.name {
                agent_name = Some(name);
            }
            if let Some(path_spec) = parsed.path {
                match path_spec {
                    NewAgentPath::WorkspaceIndex(idx) => {
                        let ws = self.all_workspaces();
                        if let Some(dir) = idx.checked_sub(1).and_then(|i| ws.get(i)) {
                            cwd = Some(dir.clone());
                        } else {
                            let _ = gw
                                .send_text(
                                    &msg.peer_id,
                                    &format!("❌ 无效工作区编号 `@{idx}`，请发 `/workspaces` 查看。"),
                                    opts,
                                )
                                .await;
                            return;
                        }
                    }
                    NewAgentPath::RawPath(raw_path) => {
                        if target_machine.is_some() {
                            let clean = raw_path.trim();
                            if clean.is_empty() {
                                let _ = gw.send_text(&msg.peer_id, "❌ 工作区路径不能为空", opts).await;
                                return;
                            }
                            cwd = Some(clean.to_string());
                        } else {
                            match validate_safe_workspace_path(&raw_path) {
                                Ok(p) => cwd = Some(p.display().to_string()),
                                Err(e) => {
                                    let _ = gw.send_text(&msg.peer_id, &format!("❌ 指定路径无效：{e}"), opts).await;
                                    return;
                                }
                            }
                        }
                    }
                }
            }
            parsed.prompt
        } else {
            raw_args.trim().to_string()
        };

        let preset_name = preset.unwrap_or_else(|| self.pick_default_preset());
        let effective_effort = cfg
            .default_effort
            .as_deref()
            .filter(|_| !cfg.default_model.as_deref().is_some_and(crate::acp::model_has_embedded_effort));
        let target_cwd: Option<String> = if target_machine.is_some() {
            cwd.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        } else {
            Some(cwd.unwrap_or_else(|| {
                self.all_workspaces()
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| std::env::home_dir().unwrap_or_else(|| PathBuf::from("/")).display().to_string())
            }))
        };
        let cwd_label = target_cwd.as_deref().unwrap_or("默认主目录");
        let machine_suffix = target_machine.as_deref().map(|m| format!(" · 主机 `{m}`")).unwrap_or_default();

        let core = self.inproc_core();
        if is_cli {
            // Mux mode has no local core to read templates from: resolve pure argv.
            let spawn_argv = if let Some(core) = core {
                resolve_im_cli_argv(
                    core,
                    &preset_name,
                    cfg.default_model.as_deref(),
                    effective_effort,
                    target_machine.is_some(),
                )
            } else {
                let mut argv = crate::cron::runner::resolve_cli_preset_argv(&preset_name);
                append_im_cli_model_effort(&mut argv, cfg.default_model.as_deref(), effective_effort);
                argv
            };
            let _ = gw
                .send_text(
                    &msg.peer_id,
                    &format!("🚀 正在启动 CLI 终端会话（`{preset_name}` @ `{cwd_label}`{machine_suffix}）…"),
                    opts.clone(),
                )
                .await;

            let mut term_payload = json!({
                "argv": spawn_argv,
                "keep": true,
                "no_parent": true,
            });
            if let Some(name) = &agent_name {
                term_payload["name"] = json!(name);
                term_payload["labels"] = json!({ "herdr.name": name });
            }
            if let Some(dir) = &target_cwd {
                term_payload["cwd"] = json!(dir);
            }
            if let Some(machine) = &target_machine {
                term_payload["on"] = json!(machine);
            }
            match self.call_rpc("terminal.run", term_payload).await {
                Ok(res) => {
                    let addr = res["address"]
                        .as_str()
                        .or_else(|| res["terminal"]["address"].as_str())
                        .unwrap_or("")
                        .to_string();
                    let actual_cwd =
                        res["cwd"].as_str().or_else(|| res["terminal"]["cwd"].as_str()).unwrap_or(cwd_label);
                    self.host.set_active_target(&cfg.id, &msg.peer_id, Some(addr.clone()), explicit_override);
                    if !prompt.is_empty() && !addr.is_empty() {
                        let bridge = Arc::clone(self);
                        let cfg_clone = cfg.clone();
                        let gw_clone = Arc::clone(gw);
                        let peer = msg.peer_id.clone();
                        let prompt_clone = prompt.clone();
                        let argv_clone = spawn_argv.clone();
                        tokio::spawn(async move {
                            let _ = gw_clone.send_typing(&peer, true).await;
                            match parse_target_kind(&addr) {
                                Some((None, TargetKey::Terminal(tid))) if bridge.inproc_core().is_some() => {
                                    let cli_kind = crate::pty_adapters::PtyCliKind::detect(&argv_clone);
                                    let use_quiet = !matches!(
                                        cli_kind,
                                        crate::pty_adapters::PtyCliKind::Claude
                                            | crate::pty_adapters::PtyCliKind::Codex
                                            | crate::pty_adapters::PtyCliKind::Agy
                                    );
                                    let use_transcript =
                                        matches!(cfg_clone.effective_cli_output_mode(), "auto" | "transcript");
                                    let mut baseline =
                                        bridge.capture_local_pty_baseline(tid, &prompt_clone, use_transcript).await;
                                    let fm = bridge
                                        .inproc_core()
                                        .unwrap()
                                        .pty_first_message(tid, use_quiet, &prompt_clone, None)
                                        .await;
                                    if !fm.sent {
                                        let _ = gw_clone.send_typing(&peer, false).await;
                                        let reason = fm.reason.unwrap_or_else(|| "CLI 未就绪".into());
                                        let _ = gw_clone
                                            .send_text(
                                                &peer,
                                                &format!("❌ 向 CLI 会话 `{addr}` 投递首条指令失败：{reason}"),
                                                SendOpts::default(),
                                            )
                                            .await;
                                        return;
                                    }
                                    if let Some(t) = fm.turn {
                                        baseline.before_terminal_turn = t;
                                    }
                                    baseline.sent_started = fm.started;
                                    bridge.watch_pty_reply(&cfg_clone, &gw_clone, &peer, tid, &addr, baseline).await;
                                }
                                Some((_, TargetKey::Terminal(_))) => {
                                    // Wait briefly for remote CLI prompt readiness before submitting first message
                                    let _ = bridge
                                        .call_rpc("terminal.wait", json!({ "terminal": addr, "timeout": 12.0 }))
                                        .await;
                                    let use_transcript =
                                        matches!(cfg_clone.effective_cli_output_mode(), "auto" | "transcript");
                                    let mut baseline =
                                        bridge.capture_remote_pty_baseline(&addr, &prompt_clone, use_transcript).await;
                                    match bridge
                                        .call_rpc("terminal.send", json!({ "terminal": addr, "text": prompt_clone }))
                                        .await
                                    {
                                        Ok(sent) => {
                                            if let Some(t) = sent["turn"].as_u64() {
                                                baseline.before_terminal_turn = t;
                                            }
                                            baseline.sent_started = sent["started"].as_bool();
                                            bridge
                                                .watch_remote_pty_reply(&cfg_clone, &gw_clone, &peer, &addr, baseline)
                                                .await;
                                        }
                                        Err(e) => {
                                            let _ = gw_clone.send_typing(&peer, false).await;
                                            let _ = gw_clone
                                                .send_text(
                                                    &peer,
                                                    &format!("❌ 向远程 CLI `{addr}` 发送失败：{}", e.message),
                                                    SendOpts::default(),
                                                )
                                                .await;
                                        }
                                    }
                                }
                                _ => {
                                    let _ = gw_clone.send_typing(&peer, false).await;
                                }
                            }
                        });
                    } else {
                        let mut info_lines = vec![
                            format!("✓ **已创建并切换到 CLI 会话 `{addr}`**"),
                            "- **接入方式**：`CLI (PTY)`".to_string(),
                            format!("- **Agent**：`{preset_name}`"),
                        ];
                        if let Some(name) = &agent_name {
                            info_lines.push(format!("- **名称**：`{name}`"));
                        }
                        if let Some(machine) = &target_machine {
                            info_lines.push(format!("- **主机**：`{machine}`"));
                        }
                        if let Some(m) = &cfg.default_model {
                            info_lines.push(format!("- **模型**：`{m}`"));
                        }
                        if let Some(e) = effective_effort {
                            info_lines.push(format!("- **思考强度**：`{e}`"));
                        }
                        info_lines.push(format!("- **工作区**：`{actual_cwd}`"));
                        info_lines.push(String::new());
                        info_lines.push("> 直接发送消息即可在终端中继续对话。".into());
                        let _ = gw.send_text(&msg.peer_id, &info_lines.join("\n"), opts).await;
                        if !addr.is_empty() {
                            let use_transcript = matches!(cfg.effective_cli_output_mode(), "auto" | "transcript");
                            self.seed_pty_cursor_if_missing(&cfg.id, &addr, use_transcript).await;
                        }
                    }
                }
                Err(err) => {
                    let _ = gw
                        .send_text(
                            &msg.peer_id,
                            &format!(
                                "❌ 创建 CLI 会话失败：{}{}",
                                err.message,
                                if err.hint.is_empty() { String::new() } else { format!("\n> 提示：{}", err.hint) }
                            ),
                            opts,
                        )
                        .await;
                }
            }
            return;
        }

        let _ = gw
            .send_text(
                &msg.peer_id,
                &format!("🚀 正在启动 ACP 会话（`{preset_name}` @ `{cwd_label}`{machine_suffix}）…"),
                opts.clone(),
            )
            .await;

        let mut run_payload = json!({
            "agent": preset_name,
            "keep": true,
            "no_parent": true,
        });
        if let Some(name) = &agent_name {
            run_payload["name"] = json!(name);
            run_payload["labels"] = json!({ "herdr.name": name });
        }
        if !prompt.is_empty() {
            run_payload["prompt"] = json!(prompt);
        }
        if let Some(m) = &cfg.default_model {
            run_payload["model"] = json!(m);
        }
        if let Some(e) = effective_effort {
            run_payload["effort"] = json!(e);
        }
        if let Some(dir) = &target_cwd {
            run_payload["cwd"] = json!(dir);
        }
        if let Some(machine) = &target_machine {
            run_payload["on"] = json!(machine);
        }
        match self.call_rpc("agent.run", run_payload).await {
            Ok(res) => {
                let addr = res["address"].as_str().unwrap_or("").to_string();
                let turn = res["turn"].as_u64().unwrap_or(0);
                let actual_cwd = res["cwd"].as_str().unwrap_or(cwd_label);
                self.host.set_active_target(&cfg.id, &msg.peer_id, Some(addr.clone()), explicit_override);
                if !prompt.is_empty() && !addr.is_empty() {
                    self.register_active_turn(cfg, gw, &msg.peer_id, &addr, turn).await;
                } else {
                    let mut info_lines =
                        vec![format!("✓ **已创建并切换到会话 `{addr}`**"), format!("- **Agent**：`{preset_name}`")];
                    if let Some(name) = &agent_name {
                        info_lines.push(format!("- **名称**：`{name}`"));
                    }
                    if let Some(machine) = &target_machine {
                        info_lines.push(format!("- **主机**：`{machine}`"));
                    }
                    if let Some(m) = &cfg.default_model {
                        info_lines.push(format!("- **模型**：`{m}`"));
                    }
                    if let Some(e) = effective_effort {
                        info_lines.push(format!("- **思考强度**：`{e}`"));
                    }
                    info_lines.push(format!("- **工作区**：`{actual_cwd}`"));
                    info_lines.push(String::new());
                    info_lines.push("> 直接发送消息即可开始对话。".into());
                    let _ = gw.send_text(&msg.peer_id, &info_lines.join("\n"), opts).await;
                }
            }
            Err(err) => {
                let _ = gw
                    .send_text(
                        &msg.peer_id,
                        &format!(
                            "❌ 创建会话失败：{}{}",
                            err.message,
                            if err.hint.is_empty() { String::new() } else { format!("\n> 提示：{}", err.hint) }
                        ),
                        opts,
                    )
                    .await;
            }
        }
    }

    pub(super) async fn cmd_add_workspace(
        &self,
        _cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        raw_path: &str,
        opts: SendOpts,
    ) {
        if raw_path.trim().is_empty() {
            let _ = gw.send_text(peer_id, "❌ 用法：`/addworkspace <绝对路径>`", opts).await;
            return;
        }
        let canon = match validate_safe_workspace_path(raw_path) {
            Ok(p) => p.display().to_string(),
            Err(e) => {
                let _ = gw.send_text(peer_id, &format!("⚠️ 路径校验未通过：{e}"), opts).await;
                return;
            }
        };
        match self.host.add_workspace(canon.clone()) {
            Ok(_) => {
                let ws = self.all_workspaces();
                let idx = ws.iter().position(|w| w == &canon).map(|i| format!("@{}", i + 1)).unwrap_or_default();
                let _ = gw
                    .send_text(
                        peer_id,
                        &format!("✓ **工作区添加成功**\n- 路径：`{canon}`\n- 编号：`{idx}`\n\n> 使用 `/new <提示词> {idx}` 即可在该目录创建会话。"),
                        opts,
                    )
                    .await;
            }
            Err(e) => {
                let _ = gw.send_text(peer_id, &format!("❌ 添加工作区失败：{e}"), opts).await;
            }
        }
    }

    pub(super) async fn cmd_stop(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        opts: SendOpts,
    ) {
        let Some(target) = self.host.active_target(&cfg.id, peer_id) else {
            let _ = gw.send_text(peer_id, "ℹ️ 当前没有活动会话。", opts).await;
            return;
        };
        if matches!(parse_target_kind(&target), Some((_, TargetKey::Terminal(_)))) {
            match self.call_rpc("terminal.interrupt", json!({ "terminal": target })).await {
                Ok(_) => {
                    let _ = gw.send_text(peer_id, &format!("⏹ **已向终端 `{target}` 发送中断信号**"), opts).await;
                }
                Err(err) => {
                    let _ = gw.send_text(peer_id, &format!("❌ 停止 `{target}` 失败：{}", err.message), opts).await;
                }
            }
            return;
        }
        if matches!(parse_target_kind(&target), Some((_, TargetKey::Agent(_)))) {
            self.finalize_turns_for_agent(&target, None).await;
        }
        match self.call_rpc("agent.interrupt", json!({ "agent": target, "timeout": 8.0 })).await {
            Ok(res) => {
                let outcome = res["outcome"].as_str().unwrap_or("interrupted");
                let _ = gw.send_text(peer_id, &format!("⏹ **已请求停止 `{target}`**（{outcome}）"), opts).await;
            }
            Err(err) => {
                let _ = gw.send_text(peer_id, &format!("❌ 停止 `{target}` 失败：{}", err.message), opts).await;
            }
        }
    }

    pub(super) async fn cmd_model(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        arg: &str,
        opts: SendOpts,
    ) {
        let arg = arg.trim();
        let active = self.host.active_target(&cfg.id, peer_id);
        let active_aid = active.as_deref().and_then(crate::agents::parse_id);

        if arg.eq_ignore_ascii_case("reset") {
            self.host.update_account_defaults(&cfg.id, None, Some(None));
            let _ = gw.send_text(peer_id, "✓ 已清除该机器人账号的默认模型覆盖。", opts).await;
            return;
        }

        // Collect available model choices from active ACP agent if any.
        let model_choices: Vec<(String, String)> = if let Some(aid) = active_aid {
            self.inproc_core()
                .map(|core| {
                    let st = core.lock();
                    st.reg
                        .agents
                        .get(&aid)
                        .and_then(|a| {
                            a.config_options
                                .iter()
                                .find(|o| o.id == "model" || o.category.as_deref() == Some("model"))
                                .map(|o| {
                                    o.options.iter().map(|c| (c.value.clone(), c.name.clone())).collect::<Vec<_>>()
                                })
                        })
                        .unwrap_or_default()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        if arg.is_empty() {
            let mut lines = vec!["## 🧠 模型配置".to_string()];
            if let Some(m) = &cfg.default_model {
                lines.push(format!("- **账号默认模型**：`{m}`"));
            }
            if let Some(aid) = active_aid {
                let cur = self
                    .inproc_core()
                    .and_then(|core| {
                        let st = core.lock();
                        st.reg.agents.get(&aid).and_then(|a| a.model.clone())
                    })
                    .unwrap_or_else(|| "默认".into());
                lines.push(format!("- **当前会话 (`a{aid}`) 模型**：`{cur}`"));
            }
            if !model_choices.is_empty() {
                lines.push(String::new());
                for (i, (val, label)) in model_choices.iter().enumerate() {
                    lines.push(format!("{}. **{}** (`{}`)", i + 1, label, val));
                }
                lines.push(String::new());
                lines.push("> 发送 `/model <编号或模型ID>` 立即热切换，或 `/model reset` 恢复默认。".into());
            } else {
                lines.push("\n> 发送 `/model <模型ID>` 设置新建会话默认模型，或先 `/use` 到一个在线 ACP 会话查看可选模型列表。".into());
            }
            let _ = self.send_chunked(cfg, gw, peer_id, &lines.join("\n"), opts).await;
            return;
        }

        let chosen = if let Ok(idx) = arg.parse::<usize>() {
            idx.checked_sub(1)
                .and_then(|i| model_choices.get(i))
                .map(|(v, _)| v.clone())
                .unwrap_or_else(|| arg.to_string())
        } else {
            arg.to_string()
        };

        self.host.update_account_defaults(&cfg.id, None, Some(Some(chosen.clone())));
        if let Some(addr) = active.filter(|a| matches!(parse_target_kind(a), Some((_, TargetKey::Agent(_))))) {
            let res = self
                .call_rpc(
                    "agent.config",
                    json!({
                        "agent": addr,
                        "config_id": "model",
                        "value": chosen,
                    }),
                )
                .await;
            match res {
                Ok(_) => {
                    let _ = gw
                        .send_text(
                            peer_id,
                            &format!("✓ 已将 `{addr}` 热切换为模型 `{chosen}`（并保存为账号默认）。"),
                            opts,
                        )
                        .await;
                }
                Err(e) => {
                    let _ = gw
                        .send_text(
                            peer_id,
                            &format!("⚠️ 已保存默认模型 `{chosen}`，但热切换 `{addr}` 失败：{}", e.message),
                            opts,
                        )
                        .await;
                }
            }
        } else {
            let _ =
                gw.send_text(peer_id, &format!("✓ 已设置该账号默认模型为 `{chosen}`（对新建会话生效）。"), opts).await;
        }
    }

    pub(super) async fn cmd_preset(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        arg: &str,
        opts: SendOpts,
    ) {
        let arg = arg.trim();
        let builtins = crate::acp::presets::BUILTIN_PRESETS;
        if arg.is_empty() {
            let cur = cfg.default_preset.as_deref().unwrap_or("自动检测");
            let names: Vec<&str> = builtins.iter().map(|(name, _)| *name).collect();
            let body = format!(
                "## 🤖 ACP 智能体预设\n- **当前默认预设**：`{cur}`\n- **内置支持**：{}\n\n> 发送 `/preset <名称>` 切换默认预设（如 `/preset claude`），或 `/new 任务 #codex` 单次指定。",
                names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(" · ")
            );
            let _ = gw.send_text(peer_id, &body, opts).await;
            return;
        }
        if arg.eq_ignore_ascii_case("reset") {
            self.host.update_account_defaults(&cfg.id, Some(None), None);
            let _ = gw.send_text(peer_id, "✓ 已重置默认 Agent 预设为自动检测（已解绑旧会话）。", opts).await;
            return;
        }
        self.host.update_account_defaults(&cfg.id, Some(Some(arg.to_string())), None);
        let _ = gw
            .send_text(
                peer_id,
                &format!("✓ 已切换默认 Agent 预设为 `{arg}`（已解绑旧会话，下条消息将自动切换至 `{arg}`）。"),
                opts,
            )
            .await;
    }

    pub(super) async fn cmd_diff(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        opts: SendOpts,
    ) {
        let cwd = self.active_target_cwd(cfg, peer_id);
        let Some(cwd) = cwd else {
            let _ = gw.send_text(peer_id, "ℹ️ 当前没有活动会话，无法获取工作区改动。", opts).await;
            return;
        };
        let (stat_out, patch_out) = tokio::task::spawn_blocking(move || run_git_diff(&cwd)).await.unwrap_or_default();
        if stat_out.trim().is_empty() && patch_out.trim().is_empty() {
            let _ = gw.send_text(peer_id, "ℹ️ 当前工作区没有未提交的代码改动。", opts).await;
            return;
        }
        let summary = format!("## 📝 工作区改动摘要\n```text\n{}\n```", truncate_chars(&stat_out, 1400));
        let _ = self.send_chunked(cfg, gw, peer_id, &summary, opts).await;

        if !patch_out.trim().is_empty() && gw.capabilities().supports_media {
            let _ = self.host.paths().ensure_dirs();
            let patch_path = self.host.paths().media_dir.join(format!("changes-{}.patch", crate::runtime::now_ms()));
            if std::fs::write(&patch_path, patch_out.as_bytes()).is_ok() {
                let _ = gw.send_media(peer_id, &patch_path, Some("工作区完整 Diff 补丁")).await;
            }
        }
    }

    pub(super) async fn cmd_read(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        lines: usize,
        force_raw: bool,
        opts: SendOpts,
    ) {
        let Some(target) = self.host.active_target(&cfg.id, peer_id) else {
            let _ = gw.send_text(peer_id, "ℹ️ 当前没有活动会话。", opts).await;
            return;
        };
        if self.inproc_core().is_none() {
            self.cmd_read_mux(cfg, gw, peer_id, &target, lines, force_raw, opts).await;
            return;
        }
        let core = self.inproc_core().unwrap();
        let mode = if force_raw { "raw" } else { cfg.effective_cli_output_mode() };
        let try_transcript = matches!(mode, "auto" | "transcript");
        let raw_mode = mode == "raw";

        match parse_target_kind(&target) {
            Some((None, TargetKey::Agent(aid))) => match core.read_transcript(aid, Some(lines), true) {
                Ok((text, _, _)) if !text.trim().is_empty() => {
                    let _ = self.send_chunked_for_target(cfg, gw, peer_id, Some(&target), &text, opts).await;
                }
                Ok(_) => {
                    let _ = gw.send_text(peer_id, &format!("ℹ️ `{target}` 暂无回复内容。"), opts).await;
                }
                Err(e) => {
                    let _ = gw.send_text(peer_id, &format!("❌ 读取 `{target}` 失败：{}", e.message), opts).await;
                }
            },
            Some((Some(_), TargetKey::Agent(_))) => {
                match self.call_rpc("agent.read", json!({ "agent": target, "lines": lines })).await {
                    Ok(v) => {
                        self.record_rpc_session_meta(&target, &v);
                        let text = v["text"].as_str().unwrap_or("");
                        if text.trim().is_empty() {
                            let _ = gw.send_text(peer_id, &format!("ℹ️ `{target}` 暂无回复内容。"), opts).await;
                        } else {
                            let _ = self.send_chunked_for_target(cfg, gw, peer_id, Some(&target), text, opts).await;
                        }
                    }
                    Err(e) => {
                        let _ = gw.send_text(peer_id, &format!("❌ 读取 `{target}` 失败：{}", e.message), opts).await;
                    }
                }
            }
            Some((None, TargetKey::Terminal(tid))) => {
                if try_transcript {
                    let entries = self.poll_local_pty_transcript(tid).await;
                    if let Some(reply) = extract_latest_assistant_from_entries(&entries) {
                        let _ = self.send_chunked_for_target(cfg, gw, peer_id, Some(&target), &reply, opts).await;
                        return;
                    }
                }
                let text = {
                    let st = core.lock();
                    core.screen_text(&st, tid).unwrap_or_default()
                };
                let tail: Vec<&str> =
                    text.trim_end().lines().rev().take(lines).collect::<Vec<_>>().into_iter().rev().collect();
                let joined = tail.join("\n");
                if joined.trim().is_empty() {
                    let _ = gw.send_text(peer_id, &format!("ℹ️ 终端 `{target}` 屏幕暂无内容。"), opts).await;
                    return;
                }
                let content = if raw_mode { joined } else { clean_terminal_output(&joined) };
                let formatted = format_pty_for_im(&content, &target, cfg.effective_max_chars(), raw_mode, None);
                let _ = self.send_chunked_for_target(cfg, gw, peer_id, Some(&target), &formatted.body, opts).await;
                if let Some(full) = formatted.attachment_text {
                    self.send_pty_log_attachment(gw, peer_id, &target, &full).await;
                }
            }
            Some((Some(_), TargetKey::Terminal(_))) => {
                if try_transcript && let Ok(v) = self.call_rpc("agent.read", json!({ "agent": target })).await {
                    self.record_rpc_session_meta(&target, &v);
                    let entries = parse_entries_from_rpc(&v);
                    if let Some(reply) = extract_latest_assistant_from_entries(&entries) {
                        let _ = self.send_chunked_for_target(cfg, gw, peer_id, Some(&target), &reply, opts).await;
                        return;
                    }
                }
                if cfg.platform == crate::im::config::ImPlatformKind::Feishu {
                    self.warm_remote_target_meta(&target).await;
                }
                match self.call_rpc("terminal.read", json!({ "terminal": target, "lines": lines })).await {
                    Ok(v) => {
                        let text = v["text"].as_str().unwrap_or("").trim_end();
                        if text.is_empty() {
                            let _ = gw.send_text(peer_id, &format!("ℹ️ 终端 `{target}` 屏幕暂无内容。"), opts).await;
                            return;
                        }
                        let content = if raw_mode { text.to_string() } else { clean_terminal_output(text) };
                        let formatted = format_pty_for_im(&content, &target, cfg.effective_max_chars(), raw_mode, None);
                        let _ =
                            self.send_chunked_for_target(cfg, gw, peer_id, Some(&target), &formatted.body, opts).await;
                        if let Some(full) = formatted.attachment_text {
                            self.send_pty_log_attachment(gw, peer_id, &target, &full).await;
                        }
                    }
                    Err(e) => {
                        let _ =
                            gw.send_text(peer_id, &format!("❌ 读取终端 `{target}` 失败：{}", e.message), opts).await;
                    }
                }
            }
            None => {
                let _ = gw.send_text(peer_id, &format!("❌ 无效目标 `{target}`。"), opts).await;
            }
        }
    }
}
