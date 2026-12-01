//! Platform-agnostic ConversationBridge: allowlist security, slash command router,
//! dual-plane (ACP `a*` + PTY `t*`) session control, real-time Core event bridging,
//! streaming delivery, interactive approval & `ask_user_question` handling, and turn diffs.

use crate::api::Call;
use crate::im::config::{ImAccountConfig, ImPaths, append_diagnostic};
use crate::im::formatting::{
    extract_send_file_directives, resolve_allowed_send_file, split_for_im, validate_safe_workspace_path,
};
use crate::im::platform::{
    ApprovalPrompt, AskPrompt, AskPromptOption, InboundAction, InboundActionKind, InboundMessage, PlatformGateway,
    SendOpts, SentCardHandle, StreamSession,
};
use crate::rpc::RpcError;
use crate::runtime::{Core, TargetKey};
use crate::transcript::{Attachment, Entry};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static NEXT_APPROVAL_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_ASK_ID: AtomicU64 = AtomicU64::new(1);

const STREAM_THROTTLE: Duration = Duration::from_millis(650);

/// Callback hooks allowing `ConversationBridge` to persist config/state mutations back to `ImRuntime`.
pub trait BridgeHost: Send + Sync {
    fn account_config(&self, account_id: &str) -> Option<ImAccountConfig>;
    fn authorize_sender(&self, account_id: &str, sender_id: &str);
    fn set_active_target(&self, account_id: &str, peer_id: &str, target: Option<String>, pinned: bool);
    fn active_target(&self, account_id: &str, peer_id: &str) -> Option<String>;
    fn is_peer_target_pinned(&self, account_id: &str, peer_id: &str) -> bool;
    fn last_peer_id(&self, account_id: &str) -> Option<String>;
    fn remember_peer(&self, account_id: &str, peer_id: &str);
    fn workspaces(&self) -> Vec<String>;
    fn add_workspace(&self, path: String) -> Result<Vec<String>, String>;
    fn update_account_defaults(
        &self,
        account_id: &str,
        preset: Option<Option<String>>,
        model: Option<Option<String>>,
    );
    fn gateway(&self, account_id: &str) -> Option<Arc<dyn PlatformGateway>>;
    fn always_notify_account_ids(&self) -> Vec<String>;
    fn paths(&self) -> &ImPaths;
}

struct ActiveTurn {
    account_id: String,
    peer_id: String,
    target_addr: String,
    #[allow(dead_code)]
    started_turn: u64,
    started_at: Instant,
    last_stream_at: Instant,
    last_heartbeat_at: Instant,
    accumulated_text: String,
    last_activity: Option<String>,
    stream: Option<Arc<tokio::sync::Mutex<Box<dyn StreamSession>>>>,
    stream_started: bool,
    finalized: bool,
}

struct PendingApprovalEntry {
    approval_id: u64,
    account_id: String,
    peer_id: String,
    target_addr: String,
    #[allow(dead_code)]
    request_id: String,
    prompt: ApprovalPrompt,
    card: Option<SentCardHandle>,
    created_at: Instant,
}

struct PendingAskEntry {
    ask_id: u64,
    account_id: String,
    peer_id: String,
    target_addr: String,
    #[allow(dead_code)]
    request_id: String,
    prompt: AskPrompt,
    card: Option<SentCardHandle>,
    created_at: Instant,
}

struct BridgeState {
    /// Active IM-initiated turns keyed by `(account_id, target_addr)`.
    turns: HashMap<(String, String), ActiveTurn>,
    /// Pending approval cards keyed by `approval_id`.
    approvals: HashMap<u64, PendingApprovalEntry>,
    /// Pending ask cards keyed by `ask_id`.
    asks: HashMap<u64, PendingAskEntry>,
    /// Deduplicate already-notified `(account_id, request_id)` pairs.
    notified_requests: HashMap<(String, String), Instant>,
}

pub struct ConversationBridge {
    core: Arc<Core>,
    host: Arc<dyn BridgeHost>,
    state: Mutex<BridgeState>,
}

#[derive(Clone)]
struct SessionEntry {
    address: String,
    is_pty: bool,
    cwd: String,
    label: String,
    status: String,
    preset_or_prog: String,
}

impl ConversationBridge {
    pub fn new(core: Arc<Core>, host: Arc<dyn BridgeHost>) -> Arc<Self> {
        Arc::new(Self {
            core,
            host,
            state: Mutex::new(BridgeState {
                turns: HashMap::new(),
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
    async fn call_rpc(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let call = Call { core: &self.core, conn: None, plain: None };
        match crate::remote::route(&self.core, method, &params)? {
            Some((to, routed_params)) => crate::remote::forward_to(&self.core, &to, method, routed_params).await,
            None => crate::api::dispatch(&call, method, params).await,
        }
    }

    /// Processes a single event emitted by `Core.events` (`Sink::Waiter`), covering both local
    /// (`a1`) and mirrored remote (`machine/a1`) agents.
    pub async fn handle_core_event(self: &Arc<Self>, event: Value) {
        let Some(ev_type) = event.get("type").and_then(Value::as_str) else {
            return;
        };
        let Some(agent_addr) = event.get("agent").and_then(Value::as_str) else {
            return;
        };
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
                    let timeout = self
                        .host
                        .account_config(&entry.account_id)
                        .map_or(600, |c| c.approval_timeout_sec.max(30));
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

    async fn check_allowlist(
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

    async fn try_route_command(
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

        if !trimmed.starts_with('/') {
            return false;
        }

        // Strip optional @bot_username suffix on Telegram commands like `/help@mybot`
        let mut parts = trimmed[1..].split_whitespace();
        let raw_cmd = parts.next().unwrap_or("");
        let cmd = raw_cmd.split('@').next().unwrap_or(raw_cmd).to_ascii_lowercase();
        let rest: Vec<&str> = parts.collect();
        let rest_joined = rest.join(" ");

        match cmd.as_str() {
            "help" | "start" => {
                let _ = self.send_chunked(cfg, gw, &msg.peer_id, &help_text(), reply_opts).await;
                true
            }
            "sessions" | "list" => {
                let body = self.render_sessions(cfg, &msg.peer_id);
                let _ = self.send_chunked(cfg, gw, &msg.peer_id, &body, reply_opts).await;
                true
            }
            "use" | "resume" => {
                self.cmd_use(cfg, gw, &msg.peer_id, &rest_joined, reply_opts).await;
                true
            }
            "new" => {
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
                self.cmd_read(cfg, gw, &msg.peer_id, lines, reply_opts).await;
                true
            }
            _ => false,
        }
    }

    async fn cmd_use(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        arg: &str,
        opts: SendOpts,
    ) {
        let arg = arg.trim();
        let sessions = self.collect_sessions();
        if arg.is_empty() {
            let _ = gw
                .send_text(peer_id, "❌ 缺少会话编号或地址。\n\n> 用法：`/use 1` 或 `/use a1` / `/use t1`（先发 `/sessions` 查看）", opts)
                .await;
            return;
        }

        let found = if let Ok(idx) = arg.parse::<usize>() {
            idx.checked_sub(1).and_then(|i| sessions.get(i).cloned())
        } else {
            sessions.into_iter().find(|s| s.address.eq_ignore_ascii_case(arg))
        };

        let Some(chosen) = found else {
            let _ = gw
                .send_text(peer_id, &format!("❌ 未找到会话 `{arg}`。\n\n> 请发送 `/sessions` 查看可用会话列表。"), opts)
                .await;
            return;
        };

        self.host.set_active_target(&cfg.id, peer_id, Some(chosen.address.clone()), true);
        let kind_label = if chosen.is_pty { "PTY 终端" } else { "ACP 智能体" };
        let reply = format!(
            "✓ **已切换到 `{}`**（{kind_label} · {}）\n- **标题**：{}\n- **目录**：`{}`\n- **状态**：{}",
            chosen.address, chosen.preset_or_prog, chosen.label, chosen.cwd, chosen.status
        );
        let _ = gw.send_text(peer_id, &reply, opts).await;
    }

    async fn cmd_new(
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
        let mut explicit_override = false;
        let target_machine: Option<String> = cfg
            .default_machine
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("local"))
            .map(String::from);

        // Parse trailing `@N` / `@path` and `#preset` / `#cli` / `#acp` flags when invoked via `/new`
        let prompt = if allow_overrides {
            let mut tokens: Vec<&str> = raw_args.split_whitespace().collect();
            let mut kept: Vec<&str> = Vec::new();
            for tok in tokens.drain(..) {
                if let Some(sel) = tok.strip_prefix('@') {
                    if let Ok(idx) = sel.parse::<usize>() {
                        let ws = self.all_workspaces();
                        if let Some(dir) = idx.checked_sub(1).and_then(|i| ws.get(i)) {
                            cwd = Some(dir.clone());
                        } else {
                            let _ = gw
                                .send_text(&msg.peer_id, &format!("❌ 无效工作区编号 `@{sel}`，请发 `/workspaces` 查看。"), opts)
                                .await;
                            return;
                        }
                    } else if target_machine.is_some() {
                        let clean = sel.trim();
                        if clean.is_empty() {
                            let _ = gw.send_text(&msg.peer_id, "❌ 工作区路径不能为空", opts).await;
                            return;
                        }
                        cwd = Some(clean.to_string());
                    } else {
                        match validate_safe_workspace_path(sel) {
                            Ok(p) => cwd = Some(p.display().to_string()),
                            Err(e) => {
                                let _ = gw.send_text(&msg.peer_id, &format!("❌ 工作区路径无效：{e}"), opts).await;
                                return;
                            }
                        }
                    }
                } else if let Some(p) = tok.strip_prefix('#') {
                    if p.eq_ignore_ascii_case("cli") {
                        is_cli = true;
                        explicit_override = true;
                    } else if p.eq_ignore_ascii_case("acp") {
                        is_cli = false;
                        explicit_override = true;
                    } else if !p.is_empty() {
                        preset = Some(p.to_string());
                        explicit_override = true;
                    }
                } else {
                    kept.push(tok);
                }
            }
            kept.join(" ").trim().to_string()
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
        let machine_suffix = target_machine
            .as_deref()
            .map(|m| format!(" · 主机 `{m}`"))
            .unwrap_or_default();

        if is_cli {
            let spawn_argv = resolve_im_cli_argv(
                &self.core,
                &preset_name,
                cfg.default_model.as_deref(),
                effective_effort,
                target_machine.is_some(),
            );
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
                    let actual_cwd = res["cwd"]
                        .as_str()
                        .or_else(|| res["terminal"]["cwd"].as_str())
                        .unwrap_or(cwd_label);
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
                                Some((None, TargetKey::Terminal(tid))) => {
                                    let cli_kind = crate::pty_adapters::PtyCliKind::detect(&argv_clone);
                                    let use_quiet = !matches!(
                                        cli_kind,
                                        crate::pty_adapters::PtyCliKind::Claude
                                            | crate::pty_adapters::PtyCliKind::Codex
                                            | crate::pty_adapters::PtyCliKind::Agy
                                    );
                                    let before_lines = {
                                        let st = bridge.core.lock();
                                        bridge.core.screen_text(&st, tid).unwrap_or_default()
                                    };
                                    let fm = bridge.core.pty_first_message(tid, use_quiet, &prompt_clone, None).await;
                                    if !fm.sent {
                                        let _ = gw_clone.send_typing(&peer, false).await;
                                        let reason = fm.reason.unwrap_or_else(|| "CLI 未就绪".into());
                                        let _ = gw_clone
                                            .send_text(&peer, &format!("❌ 向 CLI 会话 `{addr}` 投递首条指令失败：{reason}"), SendOpts::default())
                                            .await;
                                        return;
                                    }
                                    bridge.watch_pty_reply(&cfg_clone, &gw_clone, &peer, tid, &addr, before_lines).await;
                                }
                                Some((Some(_), TargetKey::Terminal(_))) => {
                                    // Wait briefly for remote CLI prompt readiness before submitting first message
                                    let _ = bridge
                                        .call_rpc("terminal.wait", json!({ "terminal": addr, "timeout": 12.0 }))
                                        .await;
                                    match bridge
                                        .call_rpc("terminal.send", json!({ "terminal": addr, "text": prompt_clone }))
                                        .await
                                    {
                                        Ok(_) => {
                                            bridge.watch_remote_pty_reply(&cfg_clone, &gw_clone, &peer, &addr).await;
                                        }
                                        Err(e) => {
                                            let _ = gw_clone.send_typing(&peer, false).await;
                                            let _ = gw_clone
                                                .send_text(&peer, &format!("❌ 向远程 CLI `{addr}` 发送失败：{}", e.message), SendOpts::default())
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
                    }
                }
                Err(err) => {
                    let _ = gw
                        .send_text(
                            &msg.peer_id,
                            &format!("❌ 创建 CLI 会话失败：{}{}", err.message, if err.hint.is_empty() { String::new() } else { format!("\n> 提示：{}", err.hint) }),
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
                    let mut info_lines = vec![
                        format!("✓ **已创建并切换到会话 `{addr}`**"),
                        format!("- **Agent**：`{preset_name}`"),
                    ];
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
                        &format!("❌ 创建会话失败：{}{}", err.message, if err.hint.is_empty() { String::new() } else { format!("\n> 提示：{}", err.hint) }),
                        opts,
                    )
                    .await;
            }
        }
    }

    async fn cmd_add_workspace(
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

    async fn cmd_stop(&self, cfg: &ImAccountConfig, gw: &Arc<dyn PlatformGateway>, peer_id: &str, opts: SendOpts) {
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
                let _ = gw
                    .send_text(peer_id, &format!("⏹ **已请求停止 `{target}`**（{outcome}）"), opts)
                    .await;
            }
            Err(err) => {
                let _ = gw.send_text(peer_id, &format!("❌ 停止 `{target}` 失败：{}", err.message), opts).await;
            }
        }
    }

    async fn cmd_model(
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
            let st = self.core.lock();
            st.reg
                .agents
                .get(&aid)
                .map(|a| {
                    a.config_options
                        .iter()
                        .find(|o| o.id == "model" || o.category.as_deref() == Some("model"))
                        .map(|o| {
                            o.options
                                .iter()
                                .map(|c| (c.value.clone(), c.name.clone()))
                                .collect()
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
                    .core
                    .lock()
                    .reg
                    .agents
                    .get(&aid)
                    .and_then(|a| a.model.clone())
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
            idx.checked_sub(1).and_then(|i| model_choices.get(i)).map(|(v, _)| v.clone()).unwrap_or_else(|| arg.to_string())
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
                        .send_text(peer_id, &format!("✓ 已将 `{addr}` 热切换为模型 `{chosen}`（并保存为账号默认）。"), opts)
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
            let _ = gw.send_text(peer_id, &format!("✓ 已设置该账号默认模型为 `{chosen}`（对新建会话生效）。"), opts).await;
        }
    }

    async fn cmd_preset(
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
            .send_text(peer_id, &format!("✓ 已切换默认 Agent 预设为 `{arg}`（已解绑旧会话，下条消息将自动切换至 `{arg}`）。"), opts)
            .await;
    }

    async fn cmd_diff(&self, cfg: &ImAccountConfig, gw: &Arc<dyn PlatformGateway>, peer_id: &str, opts: SendOpts) {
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

    async fn cmd_read(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        lines: usize,
        opts: SendOpts,
    ) {
        let Some(target) = self.host.active_target(&cfg.id, peer_id) else {
            let _ = gw.send_text(peer_id, "ℹ️ 当前没有活动会话。", opts).await;
            return;
        };
        match parse_target_kind(&target) {
            Some((None, TargetKey::Agent(aid))) => match self.core.read_transcript(aid, Some(lines), true) {
                Ok((text, _, _)) if !text.trim().is_empty() => {
                    let _ = self.send_chunked(cfg, gw, peer_id, &text, opts).await;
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
                        let text = v["text"].as_str().unwrap_or("");
                        if text.trim().is_empty() {
                            let _ = gw.send_text(peer_id, &format!("ℹ️ `{target}` 暂无回复内容。"), opts).await;
                        } else {
                            let _ = self.send_chunked(cfg, gw, peer_id, text, opts).await;
                        }
                    }
                    Err(e) => {
                        let _ = gw.send_text(peer_id, &format!("❌ 读取 `{target}` 失败：{}", e.message), opts).await;
                    }
                }
            }
            Some((None, TargetKey::Terminal(tid))) => {
                let text = {
                    let st = self.core.lock();
                    self.core.screen_text(&st, tid).unwrap_or_default()
                };
                let tail: Vec<&str> = text.trim_end().lines().rev().take(lines).collect::<Vec<_>>().into_iter().rev().collect();
                let out = if tail.is_empty() {
                    format!("ℹ️ 终端 `{target}` 屏幕暂无内容。")
                } else {
                    format!("## 🖥️ `{target}` 终端输出\n```text\n{}\n```", tail.join("\n"))
                };
                let _ = self.send_chunked(cfg, gw, peer_id, &out, opts).await;
            }
            Some((Some(_), TargetKey::Terminal(_))) => {
                match self.call_rpc("terminal.read", json!({ "terminal": target, "lines": lines })).await {
                    Ok(v) => {
                        let text = v["text"].as_str().unwrap_or("").trim_end();
                        let out = if text.is_empty() {
                            format!("ℹ️ 终端 `{target}` 屏幕暂无内容。")
                        } else {
                            format!("## 🖥️ `{target}` 终端输出\n```text\n{text}\n```")
                        };
                        let _ = self.send_chunked(cfg, gw, peer_id, &out, opts).await;
                    }
                    Err(e) => {
                        let _ = gw.send_text(peer_id, &format!("❌ 读取终端 `{target}` 失败：{}", e.message), opts).await;
                    }
                }
            }
            None => {
                let _ = gw.send_text(peer_id, &format!("❌ 无效目标 `{target}`。"), opts).await;
            }
        }
    }

    async fn forward_user_message(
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
            let stale_mismatch = !self.host.is_peer_target_pinned(&cfg.id, &msg.peer_id)
                && !self.target_matches_defaults(cfg, addr);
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
            let desired_preset = cfg
                .default_preset
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty());
            if let Some(first_match) = sessions.iter().find(|s| {
                s.is_pty == want_pty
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
                        self.register_active_turn(cfg, gw, &msg.peer_id, &target_addr, prev_turn.max(sent.turn))
                            .await;
                    }
                    Err(err) => {
                        let _ = gw
                            .send_text(
                                &msg.peer_id,
                                &format!("❌ 发送给 `{target_addr}` 失败：{}{}", err.message, if err.hint.is_empty() { String::new() } else { format!("\n> {}", err.hint) }),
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
                                &format!("❌ 发送给 `{target_addr}` 失败：{}{}", err.message, if err.hint.is_empty() { String::new() } else { format!("\n> {}", err.hint) }),
                                reply_opts,
                            )
                            .await;
                    }
                }
            }
            Some((None, TargetKey::Terminal(tid))) => {
                let before_lines = {
                    let st = self.core.lock();
                    self.core.screen_text(&st, tid).unwrap_or_default()
                };
                match self.core.pty_send(tid, text, false, None).await {
                    Ok(_) => {
                        let _ = gw.send_typing(&msg.peer_id, true).await;
                        let bridge = Arc::clone(self);
                        let cfg_clone = cfg.clone();
                        let gw_clone = Arc::clone(gw);
                        let peer = msg.peer_id.clone();
                        let addr = target_addr.clone();
                        tokio::spawn(async move {
                            bridge.watch_pty_reply(&cfg_clone, &gw_clone, &peer, tid, &addr, before_lines).await;
                        });
                    }
                    Err(err) => {
                        let _ = gw
                            .send_text(&msg.peer_id, &format!("❌ 发送给终端 `{target_addr}` 失败：{}", err.message), reply_opts)
                            .await;
                    }
                }
            }
            Some((Some(_), TargetKey::Terminal(_))) => {
                match self.call_rpc("terminal.send", json!({ "terminal": target_addr, "text": text })).await {
                    Ok(_) => {
                        let _ = gw.send_typing(&msg.peer_id, true).await;
                        let bridge = Arc::clone(self);
                        let cfg_clone = cfg.clone();
                        let gw_clone = Arc::clone(gw);
                        let peer = msg.peer_id.clone();
                        let addr = target_addr.clone();
                        tokio::spawn(async move {
                            bridge.watch_remote_pty_reply(&cfg_clone, &gw_clone, &peer, &addr).await;
                        });
                    }
                    Err(err) => {
                        let _ = gw
                            .send_text(&msg.peer_id, &format!("❌ 发送给终端 `{target_addr}` 失败：{}", err.message), reply_opts)
                            .await;
                    }
                }
            }
            None => {
                let _ = gw.send_text(&msg.peer_id, "❌ 当前会话地址无效，请用 `/sessions` 重新选择。", reply_opts).await;
            }
        }
    }

    async fn watch_pty_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        tid: u32,
        addr: &str,
        before: String,
    ) {
        let start = Instant::now();
        let mut last_seen = before.clone();
        let mut last_change = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(800)).await;
            let (live, state_str, cur_text) = {
                let st = self.core.lock();
                let Some(t) = st.pty_reg.terminals.get(&tid) else {
                    break;
                };
                let state = t.status.as_ref().map_or("idle", |s| s.state.as_str()).to_string();
                let txt = self.core.screen_text(&st, tid).unwrap_or_default();
                (t.is_live(), state, txt)
            };
            if cur_text != last_seen {
                last_seen = cur_text;
                last_change = Instant::now();
            }
            let settled = state_str != "working" && last_change.elapsed() >= Duration::from_secs(2);
            if !live || settled || start.elapsed() >= Duration::from_secs(90) {
                break;
            }
        }
        let _ = gw.send_typing(peer_id, false).await;
        let tail: Vec<&str> = last_seen
            .trim_end()
            .lines()
            .rev()
            .take(45)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let body = if tail.is_empty() {
            format!("✓ 已投递给 `{addr}`（无新增输出）。")
        } else {
            format!("🖥️ **`{addr}` 终端响应**\n```text\n{}\n```", tail.join("\n"))
        };
        let _ = self.send_chunked(cfg, gw, peer_id, &body, SendOpts::default()).await;
    }

    async fn watch_remote_pty_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
    ) {
        let _ = self
            .call_rpc("terminal.wait", json!({ "terminal": addr, "timeout": 90.0 }))
            .await;
        let _ = gw.send_typing(peer_id, false).await;
        let text = self
            .call_rpc("terminal.read", json!({ "terminal": addr, "lines": 45 }))
            .await
            .ok()
            .and_then(|v| v["text"].as_str().map(String::from))
            .unwrap_or_default();
        let trimmed = text.trim_end();
        let body = if trimmed.is_empty() {
            format!("✓ 已投递给远程终端 `{addr}`（暂无新增输出）。")
        } else {
            format!("🖥️ **`{addr}` 终端响应**\n```text\n{trimmed}\n```")
        };
        let _ = self.send_chunked(cfg, gw, peer_id, &body, SendOpts::default()).await;
    }

    async fn register_active_turn(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        target_addr: &str,
        started_turn: u64,
    ) {
        let _ = gw.send_typing(peer_id, true).await;
        let now = Instant::now();
        let turn = ActiveTurn {
            account_id: cfg.id.clone(),
            peer_id: peer_id.to_string(),
            target_addr: target_addr.to_string(),
            started_turn,
            started_at: now,
            last_stream_at: now.checked_sub(STREAM_THROTTLE).unwrap_or(now),
            last_heartbeat_at: now,
            accumulated_text: String::new(),
            last_activity: None,
            stream: None,
            stream_started: false,
            finalized: false,
        };
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.turns.insert((cfg.id.clone(), target_addr.to_string()), turn);
    }

    async fn on_agent_transcript(&self, agent_addr: &str, data: &Value) {
        let kind = data["kind"].as_str().unwrap_or("");
        let (delta_text, activity_line) = match kind {
            "assistant" => (data["text"].as_str().map(String::from), None),
            "tool_call" => {
                let title = data["title"].as_str().unwrap_or("执行工具");
                let status = data["status"].as_str().unwrap_or("");
                let act = if status == "completed" {
                    None
                } else {
                    Some(format!("⚙️ 正在处理：{title}"))
                };
                (None, act)
            }
            _ => (None, None),
        };
        if delta_text.is_none() && activity_line.is_none() {
            return;
        }

        // Collect matching turns that need a stream update
        struct UpdateJob {
            account_id: String,
            peer_id: String,
            need_start_stream: bool,
            stream: Option<Arc<tokio::sync::Mutex<Box<dyn StreamSession>>>>,
            render_text: String,
        }

        let mut jobs: Vec<UpdateJob> = Vec::new();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let now = Instant::now();
            for turn in st.turns.values_mut().filter(|t| t.target_addr == agent_addr && !t.finalized) {
                if let Some(d) = &delta_text {
                    turn.accumulated_text.push_str(d);
                }
                if let Some(act) = &activity_line {
                    turn.last_activity = Some(act.clone());
                }
                let Some(cfg) = self.host.account_config(&turn.account_id) else { continue };
                if !cfg.stream_reply {
                    continue;
                }
                let due = now.duration_since(turn.last_stream_at) >= STREAM_THROTTLE;
                if !due {
                    continue;
                }
                let mut render = String::new();
                if cfg.show_activity
                    && let Some(act) = &turn.last_activity
                {
                    render.push_str(&format!("> _{act}_\n\n"));
                }
                render.push_str(&turn.accumulated_text);
                if render.trim().is_empty() {
                    continue;
                }
                turn.last_stream_at = now;
                let need_start = !turn.stream_started;
                if need_start {
                    turn.stream_started = true;
                }
                jobs.push(UpdateJob {
                    account_id: turn.account_id.clone(),
                    peer_id: turn.peer_id.clone(),
                    need_start_stream: need_start,
                    stream: turn.stream.clone(),
                    render_text: render,
                });
            }
        }

        for job in jobs {
            let Some(gw) = self.host.gateway(&job.account_id) else { continue };
            if !gw.capabilities().supports_streaming {
                continue;
            }
            let stream = if let Some(s) = job.stream {
                Some(s)
            } else if job.need_start_stream {
                match gw.start_stream(&job.peer_id, SendOpts::default()).await {
                    Ok(Some(boxed)) => {
                        let arc = Arc::new(tokio::sync::Mutex::new(boxed));
                        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                        if let Some(turn) = st.turns.get_mut(&(job.account_id.clone(), agent_addr.to_string())) {
                            turn.stream = Some(Arc::clone(&arc));
                        }
                        Some(arc)
                    }
                    _ => None,
                }
            } else {
                None
            };
            if let Some(stream) = stream {
                let guard = stream.lock().await;
                let _ = guard.update(&job.render_text).await;
            }
        }
    }

    async fn on_agent_status(&self, agent_addr: &str) {
        let Some((addr, label, pending_perm, pending_q)) = self.lookup_agent_pending(agent_addr) else {
            return;
        };

        if pending_perm.is_none() && pending_q.is_none() {
            return;
        }

        // Determine target accounts: any account currently tracking this agent's turn,
        // PLUS any account with `always_notify_ask` enabled that has a known authorized `last_peer_id`.
        let mut recipients: Vec<(String, String)> = Vec::new();
        {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            for turn in st.turns.values().filter(|t| t.target_addr == agent_addr && !t.finalized) {
                recipients.push((turn.account_id.clone(), turn.peer_id.clone()));
            }
        }

        // Also check always_notify_ask accounts that are bound to this target or any peer
        for acc_id in self.collect_always_notify_accounts(&addr) {
            if !recipients.iter().any(|(a, _)| a == &acc_id)
                && let Some(peer) = self.host.last_peer_id(&acc_id)
            {
                recipients.push((acc_id, peer));
            }
        }

        for (account_id, peer_id) in recipients {
            let Some(gw) = self.host.gateway(&account_id) else { continue };

            if let Some(perm) = &pending_perm {
                let dedup_key = (account_id.clone(), format!("perm:{}", perm.request_id));
                let already = {
                    let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    match st.notified_requests.entry(dedup_key) {
                        std::collections::hash_map::Entry::Vacant(e) => {
                            e.insert(Instant::now());
                            false
                        }
                        std::collections::hash_map::Entry::Occupied(_) => true,
                    }
                };
                if !already {
                    let approval_id = NEXT_APPROVAL_ID.fetch_add(1, Ordering::Relaxed);
                    let prompt = ApprovalPrompt {
                        approval_id,
                        target_label: label.clone(),
                        title: perm.title.clone(),
                        detail: perm.kind.clone(),
                    };
                    let card = gw.send_approval(&peer_id, &prompt).await.ok().flatten();
                    let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    st.approvals.insert(
                        approval_id,
                        PendingApprovalEntry {
                            approval_id,
                            account_id: account_id.clone(),
                            peer_id: peer_id.clone(),
                            target_addr: addr.clone(),
                            request_id: perm.request_id.clone(),
                            prompt,
                            card,
                            created_at: Instant::now(),
                        },
                    );
                }
            }

            if let Some(q) = &pending_q {
                let dedup_key = (account_id.clone(), format!("ask:{}", q.request_id));
                let already = {
                    let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    match st.notified_requests.entry(dedup_key) {
                        std::collections::hash_map::Entry::Vacant(e) => {
                            e.insert(Instant::now());
                            false
                        }
                        std::collections::hash_map::Entry::Occupied(_) => true,
                    }
                };
                if !already {
                    let ask_id = NEXT_ASK_ID.fetch_add(1, Ordering::Relaxed);
                    let first_q = q.questions.first();
                    let question_text = first_q
                        .map(|item| item.question.clone())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| q.title.clone());
                    let options = first_q
                        .map(|item| {
                            item.options
                                .iter()
                                .enumerate()
                                .map(|(idx, o)| AskPromptOption {
                                    index: idx,
                                    label: o.label.clone(),
                                    description: o.description.clone(),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let prompt = AskPrompt { ask_id, target_label: label.clone(), question: question_text, options };
                    let card = gw.send_ask(&peer_id, &prompt).await.ok().flatten();
                    let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    st.asks.insert(
                        ask_id,
                        PendingAskEntry {
                            ask_id,
                            account_id: account_id.clone(),
                            peer_id: peer_id.clone(),
                            target_addr: addr.clone(),
                            request_id: q.request_id.clone(),
                            prompt,
                            card,
                            created_at: Instant::now(),
                        },
                    );
                }
            }
        }
    }

    async fn finalize_turns_for_agent(&self, agent_addr: &str, extra_notice: Option<&str>) {
        let finished: Vec<ActiveTurn> = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let keys: Vec<(String, String)> = st
                .turns
                .keys()
                .filter(|(_, addr)| addr == agent_addr)
                .cloned()
                .collect();
            keys.into_iter().filter_map(|k| st.turns.remove(&k)).collect()
        };

        if finished.is_empty() {
            return;
        }

        // Fallback to transcript last assistant reply if incremental text was empty
        let local_aid = match parse_target_kind(agent_addr) {
            Some((None, TargetKey::Agent(aid))) => Some(aid),
            _ => None,
        };
        let fallback_reply = if let Some(aid) = local_aid {
            self.read_last_assistant_reply(aid)
        } else {
            self.call_rpc("agent.read", json!({ "agent": agent_addr, "last": true }))
                .await
                .ok()
                .and_then(|v| v["text"].as_str().map(String::from))
                .filter(|s| !s.trim().is_empty())
        };
        let agent_cwd = if let Some(aid) = local_aid {
            self.core.lock().reg.agents.get(&aid).map(|a| a.cwd.clone())
        } else {
            self.lookup_mirror_agent(agent_addr)
                .and_then(|v| v["cwd"].as_str().map(String::from))
        };

        for turn in finished {
            let Some(cfg) = self.host.account_config(&turn.account_id) else { continue };
            let Some(gw) = self.host.gateway(&turn.account_id) else { continue };
            let _ = gw.send_typing(&turn.peer_id, false).await;

            let raw_text = if !turn.accumulated_text.trim().is_empty() {
                turn.accumulated_text
            } else {
                fallback_reply.clone().unwrap_or_default()
            };
            let (mut body, send_files) = extract_send_file_directives(&raw_text);
            if let Some(note) = extra_notice {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str(note);
            }

            // Append optional git changes digest (local agents only)
            if cfg.changes_digest
                && let Some(aid) = local_aid
                && let Some(cwd) = &agent_cwd
                && let Some(digest) = self.turn_changes_summary(aid, cwd).await
            {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str(&digest);
            }

            if body.trim().is_empty() {
                if let Some(stream) = turn.stream {
                    let guard = stream.lock().await;
                    guard.abort("本轮执行已完成（无文本输出）。").await;
                }
            } else if let Some(stream) = turn.stream {
                let guard = stream.lock().await;
                if guard.finish(&body).await.is_err() {
                    let _ = self.send_chunked(&cfg, &gw, &turn.peer_id, &body, SendOpts::default()).await;
                }
            } else {
                let _ = self.send_chunked(&cfg, &gw, &turn.peer_id, &body, SendOpts::default()).await;
            }

            // Process [SEND_FILE: ...] directives safely
            if gw.capabilities().supports_media {
                for raw_path in send_files {
                    if let Some(safe_path) = resolve_allowed_send_file(&raw_path, agent_cwd.as_deref()) {
                        let _ = gw.send_media(&turn.peer_id, &safe_path, None).await;
                    } else {
                        append_diagnostic(
                            self.host.paths(),
                            &cfg.id,
                            "warn",
                            &format!("blocked SEND_FILE outside allowed dirs: {raw_path}"),
                        );
                    }
                }
            }
        }
    }

    async fn resolve_approval_by_id(
        &self,
        gw: &Arc<dyn PlatformGateway>,
        approval_id: u64,
        approve: bool,
        actor: &str,
    ) -> bool {
        let entry = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.approvals.remove(&approval_id)
        };
        let Some(entry) = entry else {
            return false;
        };

        let method = if approve { "agent.approve" } else { "agent.deny" };
        match self.call_rpc(method, json!({ "agent": entry.target_addr })).await {
            Ok(_) => {
                if let Some(card) = &entry.card {
                    gw.resolve_approval_card(&entry.peer_id, card, &entry.prompt, approve, actor).await;
                } else {
                    let status = if approve { "✓ 已批准执行" } else { "✕ 已拒绝执行" };
                    let _ = gw
                        .send_text(
                            &entry.peer_id,
                            &format!("{status}（#{} · 操作人：{actor}）", entry.approval_id),
                            SendOpts::default(),
                        )
                        .await;
                }
                true
            }
            Err(err) => {
                let _ = gw
                    .send_text(&entry.peer_id, &format!("ℹ️ 审批已过期或已被处理：{}", err.message), SendOpts::default())
                    .await;
                false
            }
        }
    }

    async fn resolve_ask_by_option(
        &self,
        gw: &Arc<dyn PlatformGateway>,
        ask_id: u64,
        option_index: usize,
        actor: &str,
    ) -> bool {
        let entry = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.asks.remove(&ask_id)
        };
        let Some(entry) = entry else {
            return false;
        };
        let answer_text = entry
            .prompt
            .options
            .get(option_index)
            .map(|o| o.label.clone())
            .unwrap_or_else(|| (option_index + 1).to_string());
        self.apply_ask_answer(gw, entry, &answer_text, actor).await
    }

    async fn try_resolve_ask_text(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        raw_answer: &str,
        actor: &str,
    ) -> bool {
        let entry = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let aid = st
                .asks
                .values()
                .filter(|a| a.account_id == cfg.id && a.peer_id == peer_id)
                .max_by_key(|a| a.ask_id)
                .map(|a| a.ask_id);
            aid.and_then(|id| st.asks.remove(&id))
        };
        let Some(entry) = entry else {
            return false;
        };
        let cleaned = raw_answer.trim().strip_prefix('=').unwrap_or(raw_answer.trim()).trim();
        let resolved_text = if let Ok(idx) = cleaned.parse::<usize>()
            && let Some(opt) = idx.checked_sub(1).and_then(|i| entry.prompt.options.get(i))
        {
            opt.label.clone()
        } else {
            cleaned.to_string()
        };
        self.apply_ask_answer(gw, entry, &resolved_text, actor).await
    }

    async fn apply_ask_answer(
        &self,
        gw: &Arc<dyn PlatformGateway>,
        entry: PendingAskEntry,
        answer_text: &str,
        actor: &str,
    ) -> bool {
        match self
            .call_rpc("agent.answer", json!({ "agent": entry.target_addr, "answer": answer_text }))
            .await
        {
            Ok(_) => {
                if let Some(card) = &entry.card {
                    gw.resolve_ask_card(&entry.peer_id, card, &entry.prompt, answer_text).await;
                } else {
                    let _ = gw
                        .send_text(
                            &entry.peer_id,
                            &format!("✓ **已提交回答**（#{} · {actor}）：{answer_text}", entry.ask_id),
                            SendOpts::default(),
                        )
                        .await;
                }
                true
            }
            Err(err) => {
                let _ = gw
                    .send_text(&entry.peer_id, &format!("ℹ️ 问题已失效或已被处理：{}", err.message), SendOpts::default())
                    .await;
                false
            }
        }
    }

    async fn send_chunked(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        text: &str,
        opts: SendOpts,
    ) -> Result<(), String> {
        let chunks = split_for_im(text, cfg.effective_max_chars());
        for (i, chunk) in chunks.iter().enumerate() {
            let chunk_opts = if i == 0 { opts.clone() } else { SendOpts { reply_to: None, thread_id: opts.thread_id.clone() } };
            gw.send_text(peer_id, chunk, chunk_opts).await?;
            if i + 1 < chunks.len() {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
        Ok(())
    }

    fn collect_sessions(&self) -> Vec<SessionEntry> {
        let st = self.core.lock();
        let mut out = Vec::new();
        let mut agents: Vec<_> = st.reg.agents.values().filter(|a| a.is_live()).collect();
        agents.sort_by_key(|a| std::cmp::Reverse(a.created_ms));
        for a in agents {
            let label = a
                .semantic_title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or(a.name.as_deref())
                .or((!a.title.trim().is_empty()).then_some(a.title.as_str()))
                .unwrap_or(&a.address)
                .to_string();
            let status = a.status.as_ref().map_or("idle", |s| s.state.as_str()).to_string();
            let preset = a
                .agent
                .clone()
                .or_else(|| a.argv.first().cloned())
                .unwrap_or_else(|| "acp".into());
            out.push(SessionEntry {
                address: a.address.clone(),
                is_pty: false,
                cwd: a.cwd.clone(),
                label,
                status,
                preset_or_prog: preset,
            });
        }
        let mut terms: Vec<_> = st.pty_reg.terminals.values().filter(|t| t.is_live()).collect();
        terms.sort_by_key(|t| std::cmp::Reverse(t.created_ms));
        for t in terms {
            let label = t
                .name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| t.argv.first().map(String::as_str))
                .unwrap_or(&t.address)
                .to_string();
            let status = t.status.as_ref().map_or("idle", |s| s.state.as_str()).to_string();
            let prog = t.argv.first().cloned().unwrap_or_else(|| "shell".into());
            let cwd = t.reported_cwd.clone().or_else(|| t.last_cwd.clone()).unwrap_or_else(|| t.cwd.clone());
            out.push(SessionEntry {
                address: t.address.clone(),
                is_pty: true,
                cwd,
                label,
                status,
                preset_or_prog: prog,
            });
        }
        // Include mirrored remote ACP agents & terminals so `/sessions`, `/use`, and `default_machine` work seamlessly.
        for mirror in st.mirrors.values() {
            for rec in mirror.values() {
                if rec["state"].as_str() != Some("live") {
                    continue;
                }
                let Some(address) = rec["address"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let label = rec["semantic_title"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| rec["name"].as_str())
                    .or_else(|| rec["title"].as_str().filter(|s| !s.trim().is_empty()))
                    .unwrap_or(address)
                    .to_string();
                let status = rec["status"]["state"].as_str().unwrap_or("idle").to_string();
                let preset = rec["agent"]
                    .as_str()
                    .or_else(|| rec["argv"].as_array().and_then(|a| a.first()).and_then(Value::as_str))
                    .unwrap_or("acp")
                    .to_string();
                let cwd = rec["cwd"].as_str().unwrap_or("").to_string();
                out.push(SessionEntry {
                    address: address.to_string(),
                    is_pty: false,
                    cwd,
                    label,
                    status,
                    preset_or_prog: preset,
                });
            }
        }
        for mirror in st.terminal_mirrors.values() {
            for rec in mirror.values() {
                if rec["state"].as_str() != Some("live") {
                    continue;
                }
                let Some(address) = rec["address"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let label = rec["name"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| rec["argv"].as_array().and_then(|a| a.first()).and_then(Value::as_str))
                    .unwrap_or(address)
                    .to_string();
                let status = rec["status"]["state"].as_str().unwrap_or("idle").to_string();
                let prog = rec["argv"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
                    .unwrap_or("shell")
                    .to_string();
                let cwd = rec["reported_cwd"]
                    .as_str()
                    .or_else(|| rec["last_cwd"].as_str())
                    .or_else(|| rec["cwd"].as_str())
                    .unwrap_or("")
                    .to_string();
                out.push(SessionEntry {
                    address: address.to_string(),
                    is_pty: true,
                    cwd,
                    label,
                    status,
                    preset_or_prog: prog,
                });
            }
        }
        out
    }

    fn render_sessions(&self, cfg: &ImAccountConfig, peer_id: &str) -> String {
        let sessions = self.collect_sessions();
        if sessions.is_empty() {
            return "## 💬 在线会话\n\n> 当前没有运行中的 ACP 智能体或终端。\n> 发送 `/new <提示词>` 创建新会话！".into();
        }
        let active = self.host.active_target(&cfg.id, peer_id);
        let mut grouped: BTreeMap<String, Vec<(usize, &SessionEntry)>> = BTreeMap::new();
        for (i, s) in sessions.iter().enumerate() {
            grouped.entry(s.cwd.clone()).or_default().push((i + 1, s));
        }
        let mut lines = vec![format!("## 💬 在线会话（共 {} 个）", sessions.len())];
        lines.push("> 发送 `/use <编号>` 或 `/use a1` / `/use t1` 切换目标。".into());
        for (cwd, items) in grouped {
            let base = Path::new(&cwd).file_name().and_then(|s| s.to_str()).unwrap_or(&cwd);
            lines.push(String::new());
            lines.push(format!("### 📁 {base} (`{cwd}`)"));
            for (idx, s) in items {
                let mark = if active.as_deref() == Some(s.address.as_str()) { " ✅" } else { "" };
                let icon = if s.is_pty { "🖥️" } else { "🤖" };
                lines.push(format!(
                    "- **#{idx}** {icon} `{}` · {} · `{}` — {}{mark}",
                    s.address, s.preset_or_prog, s.status, s.label
                ));
            }
        }
        lines.join("\n")
    }

    fn all_workspaces(&self) -> Vec<String> {
        let mut set = Vec::new();
        for w in self.host.workspaces() {
            if !set.contains(&w) {
                set.push(w);
            }
        }
        let st = self.core.lock();
        for a in st.reg.agents.values() {
            if !a.cwd.is_empty() && !set.contains(&a.cwd) {
                set.push(a.cwd.clone());
            }
        }
        for t in st.pty_reg.terminals.values() {
            if !t.cwd.is_empty() && !set.contains(&t.cwd) {
                set.push(t.cwd.clone());
            }
        }
        set
    }

    fn render_workspaces(&self) -> String {
        let ws = self.all_workspaces();
        if ws.is_empty() {
            return "## 🗂️ 工作区列表\n\n> 暂无工作区，发送 `/addworkspace <绝对路径>` 注册项目目录。".into();
        }
        let mut lines = vec![
            format!("## 🗂️ 可用工作区（共 {} 个）", ws.len()),
            "> 使用 `/new <提示词> @序号` 在指定工作区启动会话。".into(),
            String::new(),
        ];
        for (i, w) in ws.iter().enumerate() {
            let name = Path::new(w).file_name().and_then(|s| s.to_str()).unwrap_or(w);
            lines.push(format!("- **@{}** · **{name}** · `{w}`", i + 1));
        }
        lines.join("\n")
    }

    fn render_status(&self, cfg: &ImAccountConfig, peer_id: &str) -> String {
        let uptime_s = self.core.started.elapsed().as_secs();
        let (live_agents, live_terms) = {
            let st = self.core.lock();
            (
                st.reg.agents.values().filter(|a| a.is_live()).count(),
                st.pty_reg.terminals.values().filter(|t| t.is_live()).count(),
            )
        };
        let mut lines = vec![
            "## 📊 Herdr2 状态看板".to_string(),
            format!("- **主机**：`{}`（运行时长 {}m {}s）", self.core.info.name, uptime_s / 60, uptime_s % 60),
            format!("- **在线会话**：{live_agents} 个 ACP 智能体 · {live_terms} 个 PTY 终端"),
            format!("- **IM 机器人**：{}（`{}`）", cfg.name, cfg.platform.as_str()),
            format!(
                "- **默认执行**：模式 `{}` · 主机 `{}` · Agent `{}` · 模型 `{}` · 思考强度 `{}`",
                if cfg.is_cli_mode() { "CLI (PTY)" } else { "ACP" },
                cfg.default_machine.as_deref().unwrap_or("本机"),
                cfg.default_preset.as_deref().unwrap_or("自动"),
                cfg.default_model.as_deref().unwrap_or("默认"),
                if cfg.default_model.as_deref().is_some_and(crate::acp::model_has_embedded_effort) {
                    "随模型"
                } else {
                    cfg.default_effort.as_deref().unwrap_or("默认")
                },
            ),
        ];
        if let Some(cwd) = &cfg.default_cwd {
            lines.push(format!("- **默认工作区**：`{cwd}`"));
        }
        if let Some(target) = self.host.active_target(&cfg.id, peer_id) {
            let st = self.core.lock();
            match parse_target_kind(&target) {
                Some((None, TargetKey::Agent(aid))) => {
                    if let Some(a) = st.reg.agents.get(&aid) {
                        lines.push(String::new());
                        lines.push(format!("### 🤖 当前绑定：`{target}`"));
                        lines.push(format!("- **状态**：`{}` · 第 {} 轮", a.status.as_ref().map_or("idle", |s| s.state.as_str()), a.turn));
                        if let Some(p) = &a.agent {
                            lines.push(format!("- **Preset**：`{p}`"));
                        }
                        if let Some(m) = &a.model {
                            lines.push(format!("- **模型**：`{m}`"));
                        }
                        lines.push(format!("- **工作区**：`{}`", a.cwd));
                    }
                }
                Some((Some(_), TargetKey::Agent(_))) => {
                    drop(st);
                    if let Some(rec) = self.lookup_mirror_agent(&target) {
                        lines.push(String::new());
                        lines.push(format!("### 🤖 当前绑定：`{target}`"));
                        lines.push(format!(
                            "- **状态**：`{}` · 第 {} 轮",
                            rec["status"]["state"].as_str().unwrap_or("idle"),
                            rec["turn"].as_u64().unwrap_or(0)
                        ));
                        if let Some(p) = rec["agent"].as_str() {
                            lines.push(format!("- **Preset**：`{p}`"));
                        }
                        if let Some(m) = rec["model"].as_str() {
                            lines.push(format!("- **模型**：`{m}`"));
                        }
                        if let Some(cwd) = rec["cwd"].as_str() {
                            lines.push(format!("- **工作区**：`{cwd}`"));
                        }
                    }
                }
                Some((None, TargetKey::Terminal(tid))) => {
                    if let Some(t) = st.pty_reg.terminals.get(&tid) {
                        lines.push(String::new());
                        lines.push(format!("### 🖥️ 当前绑定：`{target}`"));
                        lines.push(format!("- **状态**：`{}`", t.status.as_ref().map_or("idle", |s| s.state.as_str())));
                        lines.push(format!("- **工作区**：`{}`", t.cwd));
                    }
                }
                Some((Some(_), TargetKey::Terminal(_))) => {
                    drop(st);
                    if let Some(rec) = self.lookup_mirror_terminal(&target) {
                        lines.push(String::new());
                        lines.push(format!("### 🖥️ 当前绑定：`{target}`"));
                        lines.push(format!("- **状态**：`{}`", rec["status"]["state"].as_str().unwrap_or("idle")));
                        if let Some(cwd) = rec["cwd"].as_str() {
                            lines.push(format!("- **工作区**：`{cwd}`"));
                        }
                    }
                }
                None => {}
            }
        } else {
            lines.push("- **当前绑定**：无（发送 `/sessions` 选择或 `/new <提示词>` 新建）".into());
        }
        lines.join("\n")
    }

    fn lookup_mirror_agent(&self, addr: &str) -> Option<Value> {
        let st = self.core.lock();
        for mirror in st.mirrors.values() {
            if let Some(v) = mirror.get(addr) {
                return Some(v.clone());
            }
            if let Some(v) = mirror.values().find(|v| v["address"].as_str() == Some(addr)) {
                return Some(v.clone());
            }
        }
        None
    }

    fn lookup_mirror_terminal(&self, addr: &str) -> Option<Value> {
        let st = self.core.lock();
        for mirror in st.terminal_mirrors.values() {
            if let Some(v) = mirror.get(addr) {
                return Some(v.clone());
            }
            if let Some(v) = mirror.values().find(|v| v["address"].as_str() == Some(addr)) {
                return Some(v.clone());
            }
        }
        None
    }

    fn lookup_agent_pending(
        &self,
        agent_addr: &str,
    ) -> Option<(
        String,
        String,
        Option<crate::permissions::PublicPermission>,
        Option<crate::permissions::PublicQuestion>,
    )> {
        if let Some((None, TargetKey::Agent(aid))) = parse_target_kind(agent_addr) {
            let st = self.core.lock();
            let a = st.reg.agents.get(&aid)?;
            let label = format!(
                "{} · {}",
                Path::new(&a.cwd).file_name().and_then(|s| s.to_str()).unwrap_or(&a.cwd),
                a.address
            );
            return Some((a.address.clone(), label, a.pending_permission.clone(), a.pending_question.clone()));
        }
        let rec = self.lookup_mirror_agent(agent_addr)?;
        let addr = rec["address"].as_str().unwrap_or(agent_addr).to_string();
        let cwd = rec["cwd"].as_str().unwrap_or("");
        let label = format!(
            "{} · {}",
            Path::new(cwd).file_name().and_then(|s| s.to_str()).unwrap_or(cwd),
            addr
        );
        let perm: Option<crate::permissions::PublicPermission> = rec
            .get("pending_permission")
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        let q: Option<crate::permissions::PublicQuestion> = rec
            .get("pending_question")
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        Some((addr, label, perm, q))
    }

    fn is_target_live(&self, addr: &str) -> bool {
        match parse_target_kind(addr) {
            Some((None, TargetKey::Agent(aid))) => self.core.lock().reg.agents.get(&aid).is_some_and(|a| a.is_live()),
            Some((None, TargetKey::Terminal(tid))) => self.core.lock().pty_reg.terminals.get(&tid).is_some_and(|t| t.is_live()),
            Some((Some(_), TargetKey::Agent(_))) => {
                self.lookup_mirror_agent(addr).is_some_and(|v| v["state"].as_str() == Some("live"))
            }
            Some((Some(_), TargetKey::Terminal(_))) => {
                self.lookup_mirror_terminal(addr).is_some_and(|v| v["state"].as_str() == Some("live"))
            }
            None => false,
        }
    }

    fn target_preset_or_prog(&self, addr: &str) -> Option<String> {
        match parse_target_kind(addr) {
            Some((None, TargetKey::Agent(aid))) => self.core.lock().reg.agents.get(&aid).map(|a| {
                a.agent
                    .clone()
                    .or_else(|| a.argv.first().cloned())
                    .unwrap_or_else(|| "acp".into())
            }),
            Some((None, TargetKey::Terminal(tid))) => self
                .core
                .lock()
                .pty_reg
                .terminals
                .get(&tid)
                .map(|t| t.argv.first().cloned().unwrap_or_else(|| "shell".into())),
            Some((Some(_), TargetKey::Agent(_))) => self.lookup_mirror_agent(addr).map(|rec| {
                rec["agent"]
                    .as_str()
                    .or_else(|| rec["argv"].as_array().and_then(|a| a.first()).and_then(Value::as_str))
                    .unwrap_or("acp")
                    .to_string()
            }),
            Some((Some(_), TargetKey::Terminal(_))) => self.lookup_mirror_terminal(addr).map(|rec| {
                rec["argv"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
                    .unwrap_or("shell")
                    .to_string()
            }),
            None => None,
        }
    }

    fn target_matches_defaults(&self, cfg: &ImAccountConfig, addr: &str) -> bool {
        let want_pty = cfg.is_cli_mode();
        let preferred_machine = cfg
            .default_machine
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("local"));
        let desired_preset = cfg
            .default_preset
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());

        let is_pty = match parse_target_kind(addr) {
            Some((_, TargetKey::Terminal(_))) => true,
            Some((_, TargetKey::Agent(_))) => false,
            None => return false,
        };
        if is_pty != want_pty || !address_matches_machine(addr, preferred_machine) {
            return false;
        }
        let Some(preset_or_prog) = self.target_preset_or_prog(addr) else {
            return false;
        };
        session_matches_preset(&preset_or_prog, desired_preset)
    }

    fn active_target_cwd(&self, cfg: &ImAccountConfig, peer_id: &str) -> Option<String> {
        let target = self.host.active_target(&cfg.id, peer_id)?;
        match parse_target_kind(&target) {
            Some((None, TargetKey::Agent(aid))) => self.core.lock().reg.agents.get(&aid).map(|a| a.cwd.clone()),
            Some((None, TargetKey::Terminal(tid))) => self
                .core
                .lock()
                .pty_reg
                .terminals
                .get(&tid)
                .map(|t| t.reported_cwd.clone().or_else(|| t.last_cwd.clone()).unwrap_or_else(|| t.cwd.clone())),
            Some((Some(_), TargetKey::Agent(_))) => self
                .lookup_mirror_agent(&target)
                .and_then(|v| v["cwd"].as_str().map(String::from)),
            Some((Some(_), TargetKey::Terminal(_))) => self
                .lookup_mirror_terminal(&target)
                .and_then(|v| {
                    v["reported_cwd"]
                        .as_str()
                        .or_else(|| v["last_cwd"].as_str())
                        .or_else(|| v["cwd"].as_str())
                        .map(String::from)
                }),
            None => None,
        }
    }

    fn read_last_assistant_reply(&self, agent_id: u32) -> Option<String> {
        let entries = self.core.read_transcript_entries(agent_id).ok()?;
        let mut last_turn: Option<u64> = None;
        for e in entries.iter().rev() {
            if let Entry::Assistant { turn, .. } = e {
                last_turn = Some(*turn);
                break;
            }
        }
        let target_turn = last_turn?;
        let mut acc = String::new();
        for e in entries {
            if let Entry::Assistant { turn, text, .. } = e
                && turn == target_turn
            {
                acc.push_str(&text);
            }
        }
        (!acc.trim().is_empty()).then_some(acc)
    }

    async fn turn_changes_summary(&self, agent_id: u32, cwd: &str) -> Option<String> {
        // First check if Herdr2 captured a checkpoint for this turn
        let addr = crate::agents::address(agent_id);
        let ckpt_files: Vec<String> = {
            let mut st = self.core.lock();
            let tc = self.core.target_checkpoints(&mut st, &addr);
            tc.checkpoints
                .last()
                .map(|c| c.files.iter().map(|f| format!("`{}` (+{}/-{})", f.path, f.added, f.deleted)).collect())
                .unwrap_or_default()
        };
        if !ckpt_files.is_empty() {
            let preview: Vec<&str> = ckpt_files.iter().take(8).map(String::as_str).collect();
            let more = if ckpt_files.len() > 8 { format!(" 等共 {} 个文件", ckpt_files.len()) } else { String::new() };
            return Some(format!("> 📝 **本轮改动**：{}{more}（发 `/diff` 导出补丁）", preview.join(" · ")));
        }
        let cwd_owned = cwd.to_string();
        let (stat_out, _) = tokio::task::spawn_blocking(move || run_git_diff(&cwd_owned)).await.unwrap_or_default();
        let summary_line = stat_out.lines().last().map(str::trim).unwrap_or("");
        if summary_line.contains("changed") {
            Some(format!("> 📝 **工作区变动**：{summary_line}（发 `/diff` 查看详情）"))
        } else {
            None
        }
    }

    fn pick_default_preset(&self) -> String {
        for candidate in ["claude", "codex", "agy", "dsh", "gemini", "opencode"] {
            if crate::acp::presets::resolve(Some(candidate), &[], None, &BTreeMap::new()).is_ok() {
                return candidate.to_string();
            }
        }
        "claude".into()
    }

    fn collect_always_notify_accounts(&self, _addr: &str) -> Vec<String> {
        self.host.always_notify_account_ids()
    }
}

fn resolve_im_cli_argv(
    core: &Core,
    preset: &str,
    model: Option<&str>,
    effort: Option<&str>,
    is_remote: bool,
) -> Vec<String> {
    let mut argv = if !is_remote && crate::templates::load(&core.paths, preset).ok().flatten().is_some() {
        vec![preset.to_string()]
    } else {
        crate::cron::runner::resolve_cli_preset_argv(preset)
    };
    append_im_cli_model_effort(&mut argv, model, effort);
    argv
}

fn append_im_cli_model_effort(argv: &mut Vec<String>, model: Option<&str>, effort: Option<&str>) {
    let cli_kind = crate::pty_adapters::PtyCliKind::detect(argv);
    if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default")) {
        let has_model = argv.iter().any(|a| a == "--model" || a.starts_with("--model=") || a == "-m");
        if !has_model {
            argv.push("--model".into());
            argv.push(m.to_string());
        }
    }
    let model_embeds_effort = model.is_some_and(crate::acp::model_has_embedded_effort);
    if !model_embeds_effort
        && let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        match cli_kind {
            crate::pty_adapters::PtyCliKind::Claude | crate::pty_adapters::PtyCliKind::Agy => {
                if !argv.iter().any(|a| a == "--effort" || a.starts_with("--effort=")) {
                    argv.push("--effort".into());
                    argv.push(eff.to_string());
                }
            }
            crate::pty_adapters::PtyCliKind::Codex => {
                if !argv.iter().any(|a| a.contains("model_reasoning_effort")) {
                    argv.push("-c".into());
                    argv.push(format!("model_reasoning_effort={eff}"));
                }
            }
            _ => {}
        }
    }
}

fn canonical_im_preset(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    let stem = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".cmd"))
        .or_else(|| base.strip_suffix(".bat"))
        .or_else(|| base.strip_suffix(".ps1"))
        .or_else(|| base.strip_suffix(".real"))
        .unwrap_or(&base);
    match stem {
        "agy" | "antigravity" | "agy-cli" => "agy".into(),
        "claude" | "claude-code" | "claude-agent-acp" | "claude-code-acp" => "claude".into(),
        "codex" | "codex-acp" | "codex-cli" => "codex".into(),
        "cursor" | "cursor-agent" | "agent" => "cursor".into(),
        "dsh" | "dsh-tui" => "dsh".into(),
        "hermes" | "hermes-acp" | "hermes-agent" => "hermes".into(),
        "kimi" | "kimi-code" | "kimicodecli" => "kimi".into(),
        "copilot" | "github-copilot" => "copilot".into(),
        "pi" | "pi-acp" => "pi".into(),
        "glm" | "glm-acp-agent" => "glm".into(),
        "zcode" | "zcode-acp-server" => "zcode".into(),
        "trae" | "traecli" => "trae".into(),
        "kiro" | "kiro-cli" => "kiro".into(),
        "qoder" | "qodercli" => "qoder".into(),
        other => other.to_string(),
    }
}

fn session_matches_preset(session_preset_or_prog: &str, desired_preset: Option<&str>) -> bool {
    let Some(want) = desired_preset.map(canonical_im_preset).filter(|s| !s.is_empty()) else {
        return true;
    };
    canonical_im_preset(session_preset_or_prog) == want
}

fn parse_target_kind(addr: &str) -> Option<(Option<&str>, TargetKey)> {
    match addr.rsplit_once('/') {
        Some((machine, local)) if !machine.is_empty() => {
            TargetKey::parse(local).map(|k| (Some(machine), k))
        }
        _ => TargetKey::parse(addr).map(|k| (None, k)),
    }
}

fn address_matches_machine(addr: &str, machine: Option<&str>) -> bool {
    match machine.map(str::trim).filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("local")) {
        Some(m) => addr.split_once('/').is_some_and(|(prefix, _)| prefix == m),
        None => !addr.contains('/'),
    }
}

fn run_git_diff(cwd: &str) -> (String, String) {
    let stat = std::process::Command::new("git")
        .args(["diff", "--stat"])
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let patch = std::process::Command::new("git")
        .args(["diff"])
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    (stat, patch)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("\n…（已截断）");
    }
    out
}

pub fn help_text() -> String {
    [
        "## 🤖 Herdr2 IM 机器人指令速查",
        "",
        "| 指令 | 说明 |",
        "| :--- | :--- |",
        "| *(直接发消息)* | 向当前绑定的 ACP 智能体或 PTY 终端发送指令（支持图片/文件） |",
        "| `/sessions`（`/list`） | 列出所有在线 ACP 智能体（`a*`）与 PTY 终端（`t*`） |",
        "| `/use <编号或地址>` | 切换活动会话（如 `/use 1`、`/use a1`、`/use t2`） |",
        "| `/new <提示词> [@N] [#preset]` | 创建并切换到新 ACP 会话（可选指定工作区与预设） |",
        "| `/workspaces` | 查看可用工作区目录及 `@编号` |",
        "| `/addworkspace <路径>` | 注册新的本地项目工作区 |",
        "| `/read [行数]` | 读取当前会话最近回复或终端屏幕输出 |",
        "| `/diff`（`/patch`） | 查看工作区代码改动摘要并导出 `.patch` 补丁 |",
        "| `/model [编号或名称]` | 查看或热切换当前 ACP 会话模型 |",
        "| `/preset [名称]` | 查看或切换 `/new` 默认 ACP 预设（`claude`/`codex`/`agy`/`dsh` 等） |",
        "| `/stop` | 立即中断当前运行中的任务 |",
        "| `/end` | 解除当前会话绑定 |",
        "| `/yes` / `/no`（或 `1`/`2`） | 响应权限审批（也支持直接点击卡片/按钮） |",
        "| `/ask [编号或文本]` | 响应 Agent 决策提问（无参数重显当前问题） |",
        "| `/status` | 查看 Herdr2 主机与当前会话状态看板 |",
        "| `/help` | 显示本帮助 |",
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_target_kind_handles_local_and_remote_addresses() {
        assert_eq!(parse_target_kind("a12"), Some((None, TargetKey::Agent(12))));
        assert_eq!(parse_target_kind("t3"), Some((None, TargetKey::Terminal(3))));
        assert_eq!(parse_target_kind("ubuntu-wsl/a7"), Some((Some("ubuntu-wsl"), TargetKey::Agent(7))));
        assert_eq!(parse_target_kind("devbox/t2"), Some((Some("devbox"), TargetKey::Terminal(2))));
        assert_eq!(parse_target_kind("invalid"), None);
        assert_eq!(parse_target_kind("/a1"), None);
    }

    #[test]
    fn address_matches_machine_filters_local_vs_remote_cleanly() {
        assert!(address_matches_machine("a1", None));
        assert!(address_matches_machine("a1", Some("")));
        assert!(address_matches_machine("a1", Some("local")));
        assert!(!address_matches_machine("ubuntu-wsl/a1", None));
        assert!(address_matches_machine("ubuntu-wsl/a1", Some("ubuntu-wsl")));
        assert!(!address_matches_machine("a1", Some("ubuntu-wsl")));
        assert!(!address_matches_machine("other-box/a1", Some("ubuntu-wsl")));
    }

    #[test]
    fn append_im_cli_model_effort_supports_claude_codex_and_agy() {
        let mut claude = vec!["claude".to_string()];
        append_im_cli_model_effort(&mut claude, Some("claude-opus-4-6"), Some("high"));
        assert_eq!(claude, vec!["claude", "--model", "claude-opus-4-6", "--effort", "high"]);

        let mut codex = vec!["codex".to_string()];
        append_im_cli_model_effort(&mut codex, Some("gpt-5.4"), Some("xhigh"));
        assert_eq!(codex, vec!["codex", "--model", "gpt-5.4", "-c", "model_reasoning_effort=xhigh"]);

        let mut agy_embedded = vec!["agy".to_string()];
        append_im_cli_model_effort(&mut agy_embedded, Some("gemini-4-carbon-high"), Some("medium"));
        assert_eq!(agy_embedded, vec!["agy", "--model", "gemini-4-carbon-high"]);

        let mut claude_embedded = vec!["claude".to_string()];
        append_im_cli_model_effort(&mut claude_embedded, Some("claude-opus-5-5[effort=medium]"), Some("high"));
        assert_eq!(claude_embedded, vec!["claude", "--model", "claude-opus-5-5[effort=medium]"]);
    }

    #[test]
    fn session_matches_preset_handles_aliases_and_binary_paths() {
        assert!(session_matches_preset("claude", None));
        assert!(session_matches_preset("claude", Some("")));
        assert!(session_matches_preset("claude", Some("claude")));
        assert!(session_matches_preset("/usr/local/bin/claude-agent-acp", Some("claude")));
        assert!(session_matches_preset("codex-acp", Some("codex")));
        assert!(session_matches_preset("antigravity", Some("agy")));
        assert!(session_matches_preset("agy.real", Some("antigravity")));
        assert!(session_matches_preset("cursor-agent", Some("cursor")));
        assert!(session_matches_preset("/opt/bin/dsh-tui", Some("dsh")));

        assert!(!session_matches_preset("claude", Some("codex")));
        assert!(!session_matches_preset("agy", Some("claude")));
        assert!(!session_matches_preset("zsh", Some("claude")));
    }
}
