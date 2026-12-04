//! Platform-agnostic ConversationBridge: allowlist security, slash command router,
//! dual-plane (ACP `a*` + PTY `t*`) session control, real-time Core event bridging,
//! streaming delivery, interactive approval & `ask_user_question` handling, and turn diffs.

mod commands;
mod events;
mod pty_progress;
mod pty_watch;
#[cfg(test)]
mod pty_watch_tests;
mod session_meta;
mod sessions;
#[cfg(test)]
mod tests;
mod types;

pub use types::{BridgeHost, ConversationBridge, help_text};

#[allow(unused_imports)]
use self::{commands::*, events::*, pty_progress::*, pty_watch::*, session_meta::*, sessions::*, types::*};
#[allow(unused_imports)]
use crate::api::Call;
use crate::im::config::{ImAccountConfig, ImPaths, append_diagnostic};
use crate::im::formatting::{
    clean_terminal_output, extract_pty_delta, extract_send_file_directives, format_pty_for_im,
    resolve_allowed_send_file, split_for_im, validate_safe_workspace_path,
};
use crate::im::platform::{
    AgentListItem, ApprovalPrompt, AskPrompt, AskPromptOption, InboundAction, InboundActionKind, InboundMessage,
    PlatformGateway, SendOpts, SentCardHandle, StreamSession,
};
use crate::rpc::RpcError;
use crate::runtime::{Core, TargetKey};
use crate::transcript::{Attachment, Entry};
use serde_json::{Value, json};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

impl ConversationBridge {
    pub fn new(core: Arc<Core>, host: Arc<dyn BridgeHost>) -> Arc<Self> {
        Arc::new(Self {
            core,
            host,
            state: Mutex::new(BridgeState {
                turns: HashMap::new(),
                pty_watchers: HashMap::new(),
                pty_cursors: HashMap::new(),
                approvals: HashMap::new(),
                asks: HashMap::new(),
                notified_requests: HashMap::new(),
            }),
        })
    }

    /// Handles an inbound user message from any IM platform.
    pub async fn handle_message(self: &Arc<Self>, msg: InboundMessage) {
        let Some(cfg) = self.host.account_config(&msg.account_id) else {
            return;
        };
        let Some(gw) = self.host.gateway(&msg.account_id) else {
            return;
        };

        // 1. Strict allowlist gate (matches dsh-bridge security boundary)
        if !self.check_allowlist(&cfg, &msg, &gw).await {
            return;
        }
        self.host.remember_peer(&msg.account_id, &msg.peer_id);

        let text = msg.text.trim().to_string();
        if text.is_empty() && msg.attachments.is_empty() {
            return;
        }

        // 2. Intercept slash commands, approval replies (/yes, /no, 1, 2), and ask replies (/ask, 1)
        if self.try_route_command(&cfg, &gw, &msg, &text).await {
            return;
        }

        // 3. Forward plain message / attachments to active target (ACP or PTY)
        self.forward_user_message(&cfg, &gw, &msg, &text).await;
    }

    /// Handles an interactive button click (Feishu Card 2.0, Telegram Inline Keyboard, QQ Button).
    pub async fn handle_action(self: &Arc<Self>, action: InboundAction) {
        let Some(cfg) = self.host.account_config(&action.account_id) else {
            return;
        };
        let Some(gw) = self.host.gateway(&action.account_id) else {
            return;
        };

        if !cfg.allow_from.is_empty() && !cfg.allow_from.iter().any(|s| s == &action.sender_id) {
            append_diagnostic(
                self.host.paths(),
                &action.account_id,
                "warn",
                &format!("blocked card action from unauthorized sender {}", action.sender_id),
            );
            return;
        }

        let actor = action.sender_name.as_deref().unwrap_or(&action.sender_id);
        match action.kind {
            InboundActionKind::Approve { approval_id, approve } => {
                let _ = self.resolve_approval_by_id(&gw, approval_id, approve, actor).await;
            }
            InboundActionKind::AskAnswer { ask_id, option_index } => {
                let _ = self.resolve_ask_by_option(&gw, ask_id, option_index, actor).await;
            }
            InboundActionKind::Command { text } => {
                let synthetic = InboundMessage {
                    account_id: action.account_id,
                    peer_id: action.peer_id,
                    sender_id: action.sender_id,
                    sender_name: action.sender_name,
                    is_group: false,
                    message_id: action.message_id.unwrap_or_default(),
                    thread_id: None,
                    text,
                    attachments: Vec::new(),
                };
                self.handle_message(synthetic).await;
            }
        }
    }

    /// Routes an internal RPC call locally or across a connected remote machine.
    /// Boxed to keep `api::dispatch`'s large multi-arm future off `handle_message`'s stack in debug builds.
    pub(super) fn call_rpc<'a>(
        &'a self,
        method: &'a str,
        params: Value,
    ) -> crate::im::platform::BoxFuture<'a, Result<Value, RpcError>> {
        Box::pin(async move {
            let call = Call { core: &self.core, conn: None, plain: None };
            match crate::remote::route(&self.core, method, &params)? {
                Some((to, routed_params)) => crate::remote::forward_to(&self.core, &to, method, routed_params).await,
                None => crate::api::dispatch(&call, method, params).await,
            }
        })
    }

    /// Processes a single event emitted by `Core.events` (`Sink::Waiter`), covering both local
    /// (`a1` / `t1`) and mirrored remote (`machine/a1` / `machine/t1`) agents and terminals.
    pub async fn handle_core_event(self: &Arc<Self>, event: Value) {
        let Some(ev_type) = event.get("type").and_then(Value::as_str) else {
            return;
        };
        if let Some(agent_addr) = event.get("agent").and_then(Value::as_str) {
            if !matches!(parse_target_kind(agent_addr), Some((_, TargetKey::Agent(_)))) {
                return;
            }
            match ev_type {
                "transcript" => {
                    self.on_agent_transcript(agent_addr, &event["data"]).await;
                }
                "status" => {
                    self.on_agent_status(agent_addr).await;
                }
                "turn" => {
                    let state = event["data"]["state"].as_str().unwrap_or("");
                    if matches!(state, "idle" | "done" | "error") {
                        self.finalize_turns_for_agent(agent_addr, None).await;
                    }
                }
                "finished" | "lost" => {
                    self.finalize_turns_for_agent(agent_addr, Some("ℹ️ 会话已退出。")).await;
                }
                _ => {}
            }
            return;
        }
        if let Some(term_addr) = event.get("terminal").and_then(Value::as_str)
            && matches!(parse_target_kind(term_addr), Some((_, TargetKey::Terminal(_))))
        {
            self.on_terminal_event(ev_type, term_addr, &event["data"]);
        }
    }

    /// Periodic maintenance tick (every ~5s): heartbeat progress digests & stale entry pruning.
    pub async fn tick(self: &Arc<Self>) {
        let now = Instant::now();
        let mut heartbeats: Vec<(String, String, String)> = Vec::new();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.notified_requests.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(3600));
            for turn in st.turns.values_mut() {
                if turn.finalized {
                    continue;
                }
                let Some(cfg) = self.host.account_config(&turn.account_id) else { continue };
                if cfg.digest_interval_sec == 0 {
                    continue;
                }
                if now.duration_since(turn.last_heartbeat_at) >= Duration::from_secs(cfg.digest_interval_sec) {
                    turn.last_heartbeat_at = now;
                    let elapsed = now.duration_since(turn.started_at).as_secs();
                    let activity = turn.last_activity.clone().unwrap_or_else(|| "思考中".into());
                    heartbeats.push((
                        turn.account_id.clone(),
                        turn.peer_id.clone(),
                        format!("⏳ `[{}]` 仍在执行中（已耗时 {}s）— {}", turn.target_addr, elapsed, activity),
                    ));
                }
            }
            // Expire timed-out approvals
            let expired_approvals: Vec<u64> = st
                .approvals
                .iter()
                .filter_map(|(&aid, entry)| {
                    let timeout =
                        self.host.account_config(&entry.account_id).map_or(600, |c| c.approval_timeout_sec.max(30));
                    (now.duration_since(entry.created_at) >= Duration::from_secs(timeout)).then_some(aid)
                })
                .collect();
            for aid in expired_approvals {
                st.approvals.remove(&aid);
            }
            st.asks.retain(|_, entry| now.duration_since(entry.created_at) < Duration::from_secs(1800));
        }
        for (account_id, peer_id, line) in heartbeats {
            if let Some(gw) = self.host.gateway(&account_id) {
                let _ = gw.send_text(&peer_id, &line, SendOpts::default()).await;
            }
        }
    }

    pub(super) async fn check_allowlist(
        &self,
        cfg: &ImAccountConfig,
        msg: &InboundMessage,
        gw: &Arc<dyn PlatformGateway>,
    ) -> bool {
        if cfg.allow_from.iter().any(|s| s == &msg.sender_id) {
            return true;
        }
        if cfg.allow_from.is_empty() && (!msg.is_group || cfg.group_auto_approve) {
            self.host.authorize_sender(&cfg.id, &msg.sender_id);
            append_diagnostic(
                self.host.paths(),
                &cfg.id,
                "info",
                &format!("auto-authorized first sender {}", msg.sender_id),
            );
            let _ = gw
                .send_text(
                    &msg.peer_id,
                    &format!(
                        "✓ **已完成首次白名单授权**\n- 授权发件人：`{}`\n- 发送 `/help` 查看全部指令，发送 `/sessions` 查看在线会话，或直接发消息开始对话。",
                        msg.sender_id
                    ),
                    SendOpts { reply_to: Some(msg.message_id.clone()), thread_id: msg.thread_id.clone() },
                )
                .await;
            return true;
        }
        append_diagnostic(
            self.host.paths(),
            &cfg.id,
            "warn",
            &format!("dropped unauthorized message from sender={} group={}", msg.sender_id, msg.is_group),
        );
        false
    }

    pub(super) async fn forward_user_message(
        self: &Arc<Self>,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        msg: &InboundMessage,
        text: &str,
    ) {
        let reply_opts = SendOpts { reply_to: Some(msg.message_id.clone()), thread_id: msg.thread_id.clone() };

        // Resolve or auto-select active target
        let mut target = self.host.active_target(&cfg.id, &msg.peer_id);
        if let Some(addr) = &target {
            let stale_mismatch =
                !self.host.is_peer_target_pinned(&cfg.id, &msg.peer_id) && !self.target_matches_defaults(cfg, addr);
            if !self.is_target_live(addr) || stale_mismatch {
                target = None;
                self.host.set_active_target(&cfg.id, &msg.peer_id, None, false);
            }
        }
        if target.is_none() {
            // Auto-attach if there is a live session matching configured mode (ACP/CLI), machine, and preset;
            // otherwise auto-spawn a fresh ACP or CLI session with the configured defaults.
            let sessions = self.collect_sessions();
            let want_pty = cfg.is_cli_mode();
            let preferred_machine = cfg
                .default_machine
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("local"));
            let desired_preset = cfg.default_preset.as_deref().map(str::trim).filter(|p| !p.is_empty());
            if let Some(first_match) = sessions.iter().find(|s| {
                s.is_live
                    && !s.is_trashed
                    && s.is_pty == want_pty
                    && address_matches_machine(&s.address, preferred_machine)
                    && session_matches_preset(&s.preset_or_prog, desired_preset)
            }) {
                target = Some(first_match.address.clone());
                self.host.set_active_target(&cfg.id, &msg.peer_id, target.clone(), false);
            } else {
                self.cmd_new(cfg, gw, msg, text, reply_opts, false).await;
                return;
            }
        }
        let target_addr = target.unwrap();
        self.deliver_message_to_target(cfg, gw, msg, &target_addr, text).await;
    }

    pub(super) async fn deliver_message_to_target(
        self: &Arc<Self>,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        msg: &InboundMessage,
        target_addr: &str,
        text: &str,
    ) {
        let reply_opts = SendOpts { reply_to: Some(msg.message_id.clone()), thread_id: msg.thread_id.clone() };
        let target_addr = target_addr.to_string();

        match parse_target_kind(&target_addr) {
            Some((None, TargetKey::Agent(aid))) => {
                // Stage inbound IM attachments as Herdr2 multimodal attachments
                let mut attachments: Vec<Attachment> = Vec::new();
                for att in &msg.attachments {
                    if let Ok(bytes) = std::fs::read(&att.local_path)
                        && let Ok(staged) = crate::put::stage(&self.core.paths.state, aid, &att.name, &bytes)
                    {
                        attachments.push(Attachment {
                            kind: if att.kind == "image" { "image".into() } else { "resource".into() },
                            mime_type: att.mime_type.clone(),
                            name: Some(att.name.clone()),
                            path: Some(staged.display().to_string()),
                            uri: None,
                            text: None,
                            bytes: Some(bytes.len() as u64),
                        });
                    }
                }
                let prompt_text = if text.is_empty() && !attachments.is_empty() {
                    "请查看随消息发送的附件。".to_string()
                } else {
                    text.to_string()
                };
                let from_tag = format!("im:{}", cfg.id);
                let prev_turn = self.core.lock().reg.agents.get(&aid).map_or(0, |a| a.turn);
                match self
                    .core
                    .send_with_attachments(aid, &prompt_text, attachments, cfg.steer_mode, None, Some(&from_tag))
                    .await
                {
                    Ok(sent) => {
                        self.register_active_turn(cfg, gw, &msg.peer_id, &target_addr, prev_turn.max(sent.turn)).await;
                    }
                    Err(err) => {
                        let _ = gw
                            .send_text(
                                &msg.peer_id,
                                &format!(
                                    "❌ 发送给 `{target_addr}` 失败：{}{}",
                                    err.message,
                                    if err.hint.is_empty() { String::new() } else { format!("\n> {}", err.hint) }
                                ),
                                reply_opts,
                            )
                            .await;
                    }
                }
            }
            Some((Some(_), TargetKey::Agent(_))) => {
                let prompt_text = if text.is_empty() && !msg.attachments.is_empty() {
                    "请查看随消息发送的附件。".to_string()
                } else {
                    text.to_string()
                };
                let from_tag = format!("im:{}", cfg.id);
                match self
                    .call_rpc(
                        "agent.send",
                        json!({
                            "agent": target_addr,
                            "text": prompt_text,
                            "steer": cfg.steer_mode,
                            "from": from_tag,
                        }),
                    )
                    .await
                {
                    Ok(sent) => {
                        let turn = sent["turn"].as_u64().unwrap_or(0);
                        self.register_active_turn(cfg, gw, &msg.peer_id, &target_addr, turn).await;
                    }
                    Err(err) => {
                        let _ = gw
                            .send_text(
                                &msg.peer_id,
                                &format!(
                                    "❌ 发送给 `{target_addr}` 失败：{}{}",
                                    err.message,
                                    if err.hint.is_empty() { String::new() } else { format!("\n> {}", err.hint) }
                                ),
                                reply_opts,
                            )
                            .await;
                    }
                }
            }
            Some((None, TargetKey::Terminal(tid))) => {
                let use_transcript = matches!(cfg.effective_cli_output_mode(), "auto" | "transcript");
                let mut payload_text = text.to_string();
                if !msg.attachments.is_empty() {
                    let mut staged_notes: Vec<String> = Vec::new();
                    for att in &msg.attachments {
                        if let Ok(bytes) = std::fs::read(&att.local_path)
                            && let Ok(staged) =
                                crate::put::stage_terminal(&self.core.paths.state, tid, &att.name, &bytes)
                        {
                            staged_notes.push(format!("[附件: {}]", staged.display()));
                        }
                    }
                    if !staged_notes.is_empty() {
                        if !payload_text.is_empty() {
                            payload_text.push('\n');
                        }
                        payload_text.push_str(&staged_notes.join("\n"));
                    }
                }
                let is_waking = self.core.needs_pty_wake(tid);
                let precheck_err = {
                    let st = self.core.lock();
                    match st.pty_reg.terminals.get(&tid) {
                        None => Some(format!("终端 `{target_addr}` 不存在")),
                        Some(t) if !is_waking => t.check_program().err().map(|e| e.message),
                        Some(_) => None,
                    }
                };
                if let Some(err_msg) = precheck_err {
                    let _ = gw
                        .send_text(&msg.peer_id, &format!("❌ 发送给终端 `{target_addr}` 失败：{err_msg}"), reply_opts)
                        .await;
                    return;
                }
                let init_status = format_pty_dispatching_status(&target_addr, is_waking);
                let mut feedback =
                    self.begin_pty_turn_feedback(cfg, gw, &msg.peer_id, &target_addr, reply_opts, &init_status).await;
                let bridge = Arc::clone(self);
                let cfg_clone = cfg.clone();
                let gw_clone = Arc::clone(gw);
                let peer = msg.peer_id.clone();
                let addr = target_addr.clone();
                tokio::spawn(async move {
                    let mut baseline = bridge.capture_local_pty_baseline(tid, &payload_text, use_transcript).await;
                    bridge.merge_existing_pty_cursor(&cfg_clone.id, &addr, &mut baseline);
                    let is_blocked = bridge
                        .core
                        .lock()
                        .pty_reg
                        .terminals
                        .get(&tid)
                        .and_then(|t| t.status.as_ref())
                        .is_some_and(|s| s.state == "blocked");
                    match bridge.core.pty_send(tid, &payload_text, is_blocked, None).await {
                        Ok(sent) => {
                            baseline.before_terminal_turn = sent.turn;
                            baseline.sent_started = sent.started;
                            let waiting = format_pty_waiting_status(&addr, 0, sent.started == Some(true));
                            bridge.push_pty_feedback_status(&cfg_clone, &addr, &mut feedback, &waiting).await;
                            bridge
                                .watch_pty_reply_with_feedback(
                                    &cfg_clone, &gw_clone, &peer, tid, &addr, baseline, feedback,
                                )
                                .await;
                        }
                        Err(err) => {
                            bridge
                                .fail_pty_turn_feedback(
                                    &cfg_clone,
                                    &gw_clone,
                                    &peer,
                                    &addr,
                                    feedback,
                                    &format!("❌ 发送给终端 `{addr}` 失败：{}", err.message),
                                )
                                .await;
                        }
                    }
                });
            }
            Some((Some(_), TargetKey::Terminal(_))) => {
                let use_transcript = matches!(cfg.effective_cli_output_mode(), "auto" | "transcript");
                let init_status = format_pty_dispatching_status(&target_addr, false);
                let mut feedback =
                    self.begin_pty_turn_feedback(cfg, gw, &msg.peer_id, &target_addr, reply_opts, &init_status).await;
                let bridge = Arc::clone(self);
                let cfg_clone = cfg.clone();
                let gw_clone = Arc::clone(gw);
                let peer = msg.peer_id.clone();
                let addr = target_addr.clone();
                let sent_text = text.to_string();
                tokio::spawn(async move {
                    let mut baseline = bridge.capture_remote_pty_baseline(&addr, &sent_text, use_transcript).await;
                    bridge.merge_existing_pty_cursor(&cfg_clone.id, &addr, &mut baseline);
                    let is_blocked = bridge
                        .lookup_mirror_terminal(&addr)
                        .and_then(|rec| rec["status"]["state"].as_str().map(|s| s == "blocked"))
                        .unwrap_or(false);
                    let mut send_params = json!({ "terminal": addr, "text": sent_text });
                    if is_blocked {
                        send_params["force"] = json!(true);
                    }
                    match bridge.call_rpc("terminal.send", send_params).await {
                        Ok(sent) => {
                            if let Some(t) = sent["turn"].as_u64() {
                                baseline.before_terminal_turn = t;
                            }
                            baseline.sent_started = sent["started"].as_bool();
                            let waiting = format_pty_waiting_status(&addr, 0, baseline.sent_started == Some(true));
                            bridge.push_pty_feedback_status(&cfg_clone, &addr, &mut feedback, &waiting).await;
                            bridge
                                .watch_remote_pty_reply_with_feedback(
                                    &cfg_clone, &gw_clone, &peer, &addr, baseline, feedback,
                                )
                                .await;
                        }
                        Err(err) => {
                            bridge
                                .fail_pty_turn_feedback(
                                    &cfg_clone,
                                    &gw_clone,
                                    &peer,
                                    &addr,
                                    feedback,
                                    &format!("❌ 发送给终端 `{addr}` 失败：{}", err.message),
                                )
                                .await;
                        }
                    }
                });
            }
            None => {
                let _ =
                    gw.send_text(&msg.peer_id, "❌ 当前会话地址无效，请用 `/sessions` 重新选择。", reply_opts).await;
            }
        }
    }
}
