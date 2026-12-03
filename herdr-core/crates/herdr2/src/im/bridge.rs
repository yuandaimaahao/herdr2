//! Platform-agnostic ConversationBridge: allowlist security, slash command router,
//! dual-plane (ACP `a*` + PTY `t*`) session control, real-time Core event bridging,
//! streaming delivery, interactive approval & `ask_user_question` handling, and turn diffs.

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

static NEXT_APPROVAL_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_ASK_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_PTY_WATCH_ID: AtomicU64 = AtomicU64::new(1);

const STREAM_THROTTLE: Duration = Duration::from_millis(650);
const PTY_MAX_ANCHORS: usize = 6;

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
    fn update_account_defaults(&self, account_id: &str, preset: Option<Option<String>>, model: Option<Option<String>>);
    fn gateway(&self, account_id: &str) -> Option<Arc<dyn PlatformGateway>>;
    fn always_notify_account_ids(&self) -> Vec<String>;
    fn peers_bound_to_target(&self, target_addr: &str) -> Vec<(String, String)>;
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

struct PtyWatchEntry {
    watch_id: u64,
    cancel: Arc<AtomicBool>,
}

/// Anchor cursor over non-User transcript entries so incremental extraction survives
/// `cap_entries` truncation, `merge_sent_prompts` optimistic User insertions, `Terminal.turn`
/// mismatches, and in-place `ToolCall` status updates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TranscriptCursor {
    non_user_len: usize,
    disk_turn: u64,
    tail_anchors: Vec<u64>,
}

#[derive(Clone, Debug, Default)]
struct PtyDeliveryCursor {
    transcript: TranscriptCursor,
    last_screen: String,
    last_terminal_turn: u64,
    last_blocked_sig: Option<String>,
}

struct BridgeState {
    /// Active IM-initiated ACP turns keyed by `(account_id, target_addr)`.
    turns: HashMap<(String, String), ActiveTurn>,
    /// Active IM-initiated PTY reply watchers keyed by `(account_id, target_addr)`.
    pty_watchers: HashMap<(String, String), PtyWatchEntry>,
    /// Last successfully delivered PTY transcript/screen cursor keyed by `(account_id, target_addr)`.
    pty_cursors: HashMap<(String, String), PtyDeliveryCursor>,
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
    name: Option<String>,
    is_pty: bool,
    cwd: String,
    status: String,
    status_detail: Option<String>,
    preset_or_prog: String,
    completed_turns: u64,
    completed_tasks: Vec<String>,
    summary: Option<String>,
    is_live: bool,
}

#[derive(Clone, Debug, Default)]
struct PtyReplyBaseline {
    before_screen: String,
    before_cursor: TranscriptCursor,
    before_terminal_turn: u64,
    sent_started: Option<bool>,
    sent_prompt: String,
    cwd: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PtyTranscriptDelta {
    assistant_text: String,
    plan_text: Option<String>,
    last_activity: Option<String>,
    error_message: Option<String>,
}

impl PtyTranscriptDelta {
    fn has_deliverable(&self) -> bool {
        !self.assistant_text.trim().is_empty()
            || self.plan_text.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self.error_message.as_deref().is_some_and(|s| !s.trim().is_empty())
    }
}

#[derive(Clone, Debug)]
struct PtyWatchProgress {
    reported: bool,
    state_str: String,
    cur_turn: u64,
    before_turn: u64,
    saw_working: bool,
    has_transcript_output: bool,
    screen_changed: bool,
    elapsed: Duration,
    since_last_change: Duration,
    since_non_working: Option<Duration>,
}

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
    async fn call_rpc(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let call = Call { core: &self.core, conn: None, plain: None };
        match crate::remote::route(&self.core, method, &params)? {
            Some((to, routed_params)) => crate::remote::forward_to(&self.core, &to, method, routed_params).await,
            None => crate::api::dispatch(&call, method, params).await,
        }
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

    async fn cmd_agents(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        arg: &str,
        opts: SendOpts,
    ) {
        let include_finished = matches!(arg.trim().to_ascii_lowercase().as_str(), "all" | "--all" | "-a");
        let sessions = self.collect_sessions_with_options(include_finished);
        let active = self.host.active_target(&cfg.id, peer_id);
        let body = render_agents_markdown(&sessions, active.as_deref(), include_finished);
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
                cwd: s.cwd.clone(),
                status_state: s.status.clone(),
                status_detail: s.status_detail.clone(),
                completed_turns: s.completed_turns,
                completed_tasks: s.completed_tasks.clone(),
                summary: s.summary.clone(),
                is_active: active.as_deref() == Some(s.address.as_str()),
                is_live: s.is_live,
            })
            .collect();
        if gw.send_agent_list(peer_id, &items, &body, opts.clone()).await.is_err() {
            let _ = self.send_chunked(cfg, gw, peer_id, &body, opts).await;
        }
    }

    fn resolve_session_selector(&self, selector: &str) -> Option<SessionEntry> {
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

    fn resolve_live_agent_mention(&self, selector: &str) -> Option<SessionEntry> {
        let sel = selector.trim();
        if sel.is_empty() {
            return None;
        }
        let sessions = self.collect_sessions();
        sessions
            .iter()
            .find(|s| s.address.eq_ignore_ascii_case(sel))
            .or_else(|| sessions.iter().find(|s| s.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(sel))))
            .cloned()
    }

    async fn bind_and_announce_target(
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
        let lines = vec![
            format!("✓ **已选中 `{}`**（{kind_label} · `{}`{name_part}）", chosen.address, chosen.preset_or_prog),
            format!("- **当前状态**：{status_badge}"),
            format!("- **工作目录**：`{}`", chosen.cwd),
            format!("- **已完成任务**：{}", format_completed_tasks_inline(chosen)),
            String::new(),
            "> 现在直接发送消息即可与该 Agent 持续对话；也可发 `/send <id> <消息>` 或 `@<id> <消息>` 向其他 Agent 发消息。".into(),
        ];
        let _ = gw.send_text(peer_id, &lines.join("\n"), opts).await;
    }

    async fn cmd_use(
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

    async fn cmd_send(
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
            if let Some(name) = &agent_name {
                term_payload["name"] = json!(name);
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
                                Some((None, TargetKey::Terminal(tid))) => {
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
                                    let fm = bridge.core.pty_first_message(tid, use_quiet, &prompt_clone, None).await;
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
                                Some((Some(_), TargetKey::Terminal(_))) => {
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
                let _ = gw.send_text(peer_id, &format!("⏹ **已请求停止 `{target}`**（{outcome}）"), opts).await;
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
                        .map(|o| o.options.iter().map(|c| (c.value.clone(), c.name.clone())).collect())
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
            .send_text(
                peer_id,
                &format!("✓ 已切换默认 Agent 预设为 `{arg}`（已解绑旧会话，下条消息将自动切换至 `{arg}`）。"),
                opts,
            )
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
        force_raw: bool,
        opts: SendOpts,
    ) {
        let Some(target) = self.host.active_target(&cfg.id, peer_id) else {
            let _ = gw.send_text(peer_id, "ℹ️ 当前没有活动会话。", opts).await;
            return;
        };
        let mode = if force_raw { "raw" } else { cfg.effective_cli_output_mode() };
        let try_transcript = matches!(mode, "auto" | "transcript");
        let raw_mode = mode == "raw";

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
                if try_transcript {
                    let entries = self.poll_local_pty_transcript(tid).await;
                    if let Some(reply) = extract_latest_assistant_from_entries(&entries) {
                        let _ = self.send_chunked(cfg, gw, peer_id, &reply, opts).await;
                        return;
                    }
                }
                let text = {
                    let st = self.core.lock();
                    self.core.screen_text(&st, tid).unwrap_or_default()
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
                let _ = self.send_chunked(cfg, gw, peer_id, &formatted.body, opts).await;
                if let Some(full) = formatted.attachment_text {
                    self.send_pty_log_attachment(gw, peer_id, &target, &full).await;
                }
            }
            Some((Some(_), TargetKey::Terminal(_))) => {
                if try_transcript && let Ok(v) = self.call_rpc("agent.read", json!({ "agent": target })).await {
                    let entries = parse_entries_from_rpc(&v);
                    if let Some(reply) = extract_latest_assistant_from_entries(&entries) {
                        let _ = self.send_chunked(cfg, gw, peer_id, &reply, opts).await;
                        return;
                    }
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
                        let _ = self.send_chunked(cfg, gw, peer_id, &formatted.body, opts).await;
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
        self.deliver_message_to_target(cfg, gw, msg, &target_addr, text).await;
    }

    async fn deliver_message_to_target(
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
                            && let Ok(staged) = crate::put::stage_terminal(&self.core.paths.state, tid, &att.name, &bytes)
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
                let mut baseline = self.capture_local_pty_baseline(tid, &payload_text, use_transcript).await;
                self.merge_existing_pty_cursor(&cfg.id, &target_addr, &mut baseline);
                let is_blocked = self
                    .core
                    .lock()
                    .pty_reg
                    .terminals
                    .get(&tid)
                    .and_then(|t| t.status.as_ref())
                    .is_some_and(|s| s.state == "blocked");
                match self.core.pty_send(tid, &payload_text, is_blocked, None).await {
                    Ok(sent) => {
                        baseline.before_terminal_turn = sent.turn;
                        baseline.sent_started = sent.started;
                        let _ = gw.send_typing(&msg.peer_id, true).await;
                        let bridge = Arc::clone(self);
                        let cfg_clone = cfg.clone();
                        let gw_clone = Arc::clone(gw);
                        let peer = msg.peer_id.clone();
                        let addr = target_addr.clone();
                        tokio::spawn(async move {
                            bridge.watch_pty_reply(&cfg_clone, &gw_clone, &peer, tid, &addr, baseline).await;
                        });
                    }
                    Err(err) => {
                        let _ = gw
                            .send_text(
                                &msg.peer_id,
                                &format!("❌ 发送给终端 `{target_addr}` 失败：{}", err.message),
                                reply_opts,
                            )
                            .await;
                    }
                }
            }
            Some((Some(_), TargetKey::Terminal(_))) => {
                let use_transcript = matches!(cfg.effective_cli_output_mode(), "auto" | "transcript");
                let mut baseline = self.capture_remote_pty_baseline(&target_addr, text, use_transcript).await;
                self.merge_existing_pty_cursor(&cfg.id, &target_addr, &mut baseline);
                let is_blocked = self
                    .lookup_mirror_terminal(&target_addr)
                    .and_then(|rec| rec["status"]["state"].as_str().map(|s| s == "blocked"))
                    .unwrap_or(false);
                let mut send_params = json!({ "terminal": target_addr, "text": text });
                if is_blocked {
                    send_params["force"] = json!(true);
                }
                match self.call_rpc("terminal.send", send_params).await {
                    Ok(sent) => {
                        if let Some(t) = sent["turn"].as_u64() {
                            baseline.before_terminal_turn = t;
                        }
                        baseline.sent_started = sent["started"].as_bool();
                        let _ = gw.send_typing(&msg.peer_id, true).await;
                        let bridge = Arc::clone(self);
                        let cfg_clone = cfg.clone();
                        let gw_clone = Arc::clone(gw);
                        let peer = msg.peer_id.clone();
                        let addr = target_addr.clone();
                        tokio::spawn(async move {
                            bridge.watch_remote_pty_reply(&cfg_clone, &gw_clone, &peer, &addr, baseline).await;
                        });
                    }
                    Err(err) => {
                        let _ = gw
                            .send_text(
                                &msg.peer_id,
                                &format!("❌ 发送给终端 `{target_addr}` 失败：{}", err.message),
                                reply_opts,
                            )
                            .await;
                    }
                }
            }
            None => {
                let _ =
                    gw.send_text(&msg.peer_id, "❌ 当前会话地址无效，请用 `/sessions` 重新选择。", reply_opts).await;
            }
        }
    }

    async fn capture_local_pty_baseline(&self, tid: u32, sent_prompt: &str, use_transcript: bool) -> PtyReplyBaseline {
        let (before_screen, before_terminal_turn, cwd, snap) = {
            let mut st = self.core.lock();
            let before_screen = self.core.screen_text(&st, tid).unwrap_or_default();
            let before_terminal_turn = st.pty_reg.terminals.get(&tid).map_or(0, |t| t.turn);
            let cwd = st
                .pty_reg
                .terminals
                .get(&tid)
                .map(|t| t.reported_cwd.clone().or_else(|| t.last_cwd.clone()).unwrap_or_else(|| t.cwd.clone()));
            let snap = if use_transcript {
                let mut s = st
                    .pty_reg
                    .terminals
                    .get(&tid)
                    .map(|t| crate::pty_transcript::snapshot_from_terminal(t, st.pty_prompts.get(&tid)));
                if let Some(ref mut snap_ref) = s {
                    let addr = crate::terminals::address(tid);
                    crate::pty_transcript::populate_session_affinity(snap_ref, &addr, &self.core, &mut st);
                }
                s
            } else {
                None
            };
            (before_screen, before_terminal_turn, cwd, snap)
        };
        let before_cursor = if let Some(s) = snap {
            tokio::task::spawn_blocking(move || crate::pty_transcript::extract_transcript(&s).0)
                .await
                .ok()
                .map(|entries| TranscriptCursor::from_entries(&entries))
                .unwrap_or_default()
        } else {
            TranscriptCursor::default()
        };
        PtyReplyBaseline {
            before_screen,
            before_cursor,
            before_terminal_turn,
            sent_started: None,
            sent_prompt: sent_prompt.to_string(),
            cwd,
        }
    }

    async fn poll_local_pty_transcript(&self, tid: u32) -> Vec<Entry> {
        let snap = {
            let mut st = self.core.lock();
            let mut s = st
                .pty_reg
                .terminals
                .get(&tid)
                .map(|t| crate::pty_transcript::snapshot_from_terminal(t, st.pty_prompts.get(&tid)));
            if let Some(ref mut snap_ref) = s {
                let addr = crate::terminals::address(tid);
                crate::pty_transcript::populate_session_affinity(snap_ref, &addr, &self.core, &mut st);
            }
            s
        };
        let Some(s) = snap else {
            return Vec::new();
        };
        tokio::task::spawn_blocking(move || crate::pty_transcript::extract_transcript(&s).0).await.unwrap_or_default()
    }

    async fn capture_remote_pty_baseline(
        &self,
        addr: &str,
        sent_prompt: &str,
        use_transcript: bool,
    ) -> PtyReplyBaseline {
        let mirror = self.lookup_mirror_terminal(addr);
        let mut baseline = PtyReplyBaseline {
            sent_prompt: sent_prompt.to_string(),
            before_terminal_turn: mirror.as_ref().and_then(|v| v["turn"].as_u64()).unwrap_or(0),
            cwd: mirror.and_then(|v| {
                v["reported_cwd"]
                    .as_str()
                    .or_else(|| v["last_cwd"].as_str())
                    .or_else(|| v["cwd"].as_str())
                    .map(String::from)
            }),
            ..Default::default()
        };
        if use_transcript && let Ok(v) = self.call_rpc("agent.read", json!({ "agent": addr })).await {
            let entries = parse_entries_from_rpc(&v);
            baseline.before_cursor = TranscriptCursor::from_entries(&entries);
            if let Some(text) = v["text"].as_str() {
                baseline.before_screen = text.to_string();
            }
        }
        if baseline.before_screen.is_empty()
            && let Ok(v) = self.call_rpc("terminal.read", json!({ "terminal": addr, "lines": 80 })).await
            && let Some(text) = v["text"].as_str()
        {
            baseline.before_screen = text.to_string();
        }
        baseline
    }

    /// Initializes the delivery cursor for `(account_id, addr)` if not already present so
    /// asynchronous Core terminal events never replay pre-existing historical messages.
    async fn seed_pty_cursor_if_missing(&self, account_id: &str, addr: &str, use_transcript: bool) {
        let key = (account_id.to_string(), addr.to_string());
        if self.state.lock().unwrap_or_else(|p| p.into_inner()).pty_cursors.contains_key(&key) {
            return;
        }
        let baseline = match parse_target_kind(addr) {
            Some((None, TargetKey::Terminal(tid))) => self.capture_local_pty_baseline(tid, "", use_transcript).await,
            Some((Some(_), TargetKey::Terminal(_))) => self.capture_remote_pty_baseline(addr, "", use_transcript).await,
            _ => return,
        };
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.pty_cursors.entry(key).or_insert_with(|| PtyDeliveryCursor {
            transcript: baseline.before_cursor,
            last_screen: baseline.before_screen,
            last_terminal_turn: baseline.before_terminal_turn,
            last_blocked_sig: None,
        });
    }

    /// When a previous watcher was still running (or undelivered output already exists since the
    /// last delivered cursor), preserve the earlier undelivered cursor so rapid back-to-back
    /// messages never drop replies produced in between.
    fn merge_existing_pty_cursor(&self, account_id: &str, addr: &str, baseline: &mut PtyReplyBaseline) {
        let key = (account_id.to_string(), addr.to_string());
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cur) = st.pty_cursors.get(&key) {
            if st.pty_watchers.contains_key(&key)
                || cur.transcript.non_user_len < baseline.before_cursor.non_user_len
                || cur.transcript.disk_turn < baseline.before_cursor.disk_turn
            {
                baseline.before_cursor = cur.transcript.clone();
            }
        } else {
            st.pty_cursors.insert(
                key,
                PtyDeliveryCursor {
                    transcript: baseline.before_cursor.clone(),
                    last_screen: baseline.before_screen.clone(),
                    last_terminal_turn: baseline.before_terminal_turn,
                    last_blocked_sig: None,
                },
            );
        }
    }

    fn register_pty_watcher(&self, account_id: &str, addr: &str) -> (u64, Arc<AtomicBool>) {
        let watch_id = NEXT_PTY_WATCH_ID.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let key = (account_id.to_string(), addr.to_string());
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(prev) = st.pty_watchers.insert(key, PtyWatchEntry { watch_id, cancel: Arc::clone(&cancel) }) {
            prev.cancel.store(true, Ordering::Relaxed);
        }
        (watch_id, cancel)
    }

    fn unregister_pty_watcher(&self, account_id: &str, addr: &str, watch_id: u64) {
        let key = (account_id.to_string(), addr.to_string());
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.pty_watchers.get(&key).is_some_and(|w| w.watch_id == watch_id) {
            st.pty_watchers.remove(&key);
        }
    }

    fn has_active_pty_watcher(&self, account_id: &str, addr: &str) -> bool {
        let key = (account_id.to_string(), addr.to_string());
        self.state.lock().unwrap_or_else(|p| p.into_inner()).pty_watchers.contains_key(&key)
    }

    fn commit_pty_cursor(
        &self,
        account_id: &str,
        addr: &str,
        transcript: Option<TranscriptCursor>,
        screen: Option<String>,
        terminal_turn: Option<u64>,
        blocked_sig: Option<Option<String>>,
    ) {
        let key = (account_id.to_string(), addr.to_string());
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let entry = st.pty_cursors.entry(key).or_default();
        if let Some(tc) = transcript {
            entry.transcript = tc;
        }
        if let Some(scr) = screen {
            entry.last_screen = scr;
        }
        if let Some(turn) = terminal_turn {
            entry.last_terminal_turn = entry.last_terminal_turn.max(turn);
        }
        if let Some(sig) = blocked_sig {
            entry.last_blocked_sig = sig;
        }
    }

    async fn send_pty_log_attachment(&self, gw: &Arc<dyn PlatformGateway>, peer_id: &str, addr: &str, full_log: &str) {
        if !gw.capabilities().supports_media || full_log.trim().is_empty() {
            return;
        }
        let _ = self.host.paths().ensure_dirs();
        let safe_addr: String =
            addr.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let path = self.host.paths().media_dir.join(format!("terminal-{safe_addr}-{}.log", crate::runtime::now_ms()));
        if std::fs::write(&path, full_log.as_bytes()).is_ok() {
            let _ = gw.send_media(peer_id, &path, Some(&format!("{addr} 完整终端输出"))).await;
        }
    }

    async fn deliver_pty_structured_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        cwd: Option<&str>,
        delta: PtyTranscriptDelta,
        blocked_notice: Option<&str>,
        stream: Option<Box<dyn StreamSession>>,
    ) -> bool {
        let primary_text = if !delta.assistant_text.trim().is_empty() {
            delta.assistant_text.as_str()
        } else if let Some(plan) = delta.plan_text.as_deref().filter(|s| !s.trim().is_empty()) {
            plan
        } else {
            ""
        };
        let (mut body, send_files) = extract_send_file_directives(primary_text);
        if let Some(notice) = blocked_notice.filter(|s| !s.trim().is_empty()) {
            body = if body.is_empty() { notice.to_string() } else { format!("{notice}\n\n{body}") };
        }
        if let Some(err_msg) = delta.error_message.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str(&format!("> ⚠️ **错误**：{err_msg}"));
        }
        if cfg.changes_digest
            && let Some(dir) = cwd.filter(|d| !d.trim().is_empty())
            && !addr.contains('/')
            && let Some(digest) = self.turn_changes_summary_for_target(addr, dir).await
        {
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str(&digest);
        }
        if body.trim().is_empty() {
            return false;
        }

        let delivered = if let Some(s) = stream {
            if let Err(err) = s.finish(&body).await {
                append_diagnostic(
                    self.host.paths(),
                    &cfg.id,
                    "warn",
                    &format!("stream finish failed for {addr}, falling back to chunked send: {err}"),
                );
                self.send_chunked(cfg, gw, peer_id, &body, SendOpts::default()).await.is_ok()
            } else {
                true
            }
        } else {
            self.send_chunked(cfg, gw, peer_id, &body, SendOpts::default()).await.is_ok()
        };

        if gw.capabilities().supports_media {
            for raw_path in send_files {
                if let Some(safe_path) = resolve_allowed_send_file(&raw_path, cwd) {
                    if let Err(err) = gw.send_media(peer_id, &safe_path, None).await {
                        append_diagnostic(
                            self.host.paths(),
                            &cfg.id,
                            "warn",
                            &format!("SEND_FILE delivery failed for {raw_path}: {err}"),
                        );
                    }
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
        delivered
    }

    async fn watch_pty_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        tid: u32,
        addr: &str,
        baseline: PtyReplyBaseline,
    ) {
        let (watch_id, cancel) = self.register_pty_watcher(&cfg.id, addr);
        let mode = cfg.effective_cli_output_mode();
        let try_transcript = matches!(mode, "auto" | "transcript");
        let raw_mode = mode == "raw";

        let start = Instant::now();
        let mut last_seen = baseline.before_screen.clone();
        let mut last_change = Instant::now();
        let mut last_heartbeat = Instant::now();
        let mut last_transcript_poll = Instant::now().checked_sub(Duration::from_secs(2)).unwrap_or_else(Instant::now);
        let mut last_stream_at = Instant::now().checked_sub(STREAM_THROTTLE).unwrap_or_else(Instant::now);
        let mut stream: Option<Box<dyn StreamSession>> = None;
        let mut latest_delta = PtyTranscriptDelta::default();
        let mut latest_entries: Vec<Entry> = Vec::new();
        let mut blocked_info: Option<(Option<String>, String)> = None;
        let mut saw_working = baseline.sent_started == Some(true);
        let mut non_working_since: Option<Instant> = None;
        let mut last_turn = baseline.before_terminal_turn;
        let mut last_reported = false;

        loop {
            tokio::time::sleep(Duration::from_millis(800)).await;
            if cancel.load(Ordering::Relaxed) {
                let _ = gw.send_typing(peer_id, false).await;
                if let Some(s) = stream {
                    let preview = if latest_delta.has_deliverable() {
                        latest_delta
                            .assistant_text
                            .as_str()
                            .trim()
                            .to_string()
                    } else {
                        "ℹ️ 已收到后续新消息，已切换到最新回复。".to_string()
                    };
                    if !preview.is_empty() {
                        let _ = s.finish(&preview).await;
                    }
                }
                self.unregister_pty_watcher(&cfg.id, addr, watch_id);
                return;
            }

            let (live, reported, cur_turn, state_str, status_kind, status_msg, cur_text) = {
                let st = self.core.lock();
                let Some(t) = st.pty_reg.terminals.get(&tid) else {
                    break;
                };
                let state = t.status.as_ref().map_or("idle", |s| s.state.as_str()).to_string();
                let kind = t.status.as_ref().and_then(|s| s.kind.clone());
                let msg = t.status.as_ref().map(|s| s.msg.clone()).unwrap_or_default();
                let txt = self.core.screen_text(&st, tid).unwrap_or_default();
                (t.is_live(), t.reported, t.turn, state, kind, msg, txt)
            };
            last_turn = cur_turn;
            last_reported = reported;

            if state_str == "working" || cur_turn > baseline.before_terminal_turn {
                saw_working = true;
            }
            if state_str == "working" {
                non_working_since = None;
            } else if non_working_since.is_none() {
                non_working_since = Some(Instant::now());
            }

            if cur_text != last_seen {
                last_seen = cur_text;
                last_change = Instant::now();
            }
            if state_str == "blocked" {
                blocked_info = Some((status_kind, status_msg));
            } else {
                blocked_info = None;
            }

            if try_transcript && last_transcript_poll.elapsed() >= Duration::from_millis(1200) {
                last_transcript_poll = Instant::now();
                let entries = self.poll_local_pty_transcript(tid).await;
                let new_delta = extract_transcript_delta(&entries, &baseline.before_cursor);
                if new_delta != latest_delta {
                    latest_delta = new_delta;
                    latest_entries = entries;
                    last_change = Instant::now();
                    if cfg.stream_reply
                        && gw.capabilities().supports_streaming
                        && last_stream_at.elapsed() >= STREAM_THROTTLE
                    {
                        let mut render = String::new();
                        if cfg.show_activity
                            && let Some(act) = &latest_delta.last_activity
                        {
                            render.push_str(&format!("> _{act}_\n\n"));
                        }
                        if !latest_delta.assistant_text.trim().is_empty() {
                            render.push_str(&latest_delta.assistant_text);
                        } else if let Some(plan) = &latest_delta.plan_text {
                            render.push_str(plan);
                        }
                        if !render.trim().is_empty() {
                            last_stream_at = Instant::now();
                            if stream.is_none()
                                && let Ok(Some(s)) = gw.start_stream(peer_id, SendOpts::default()).await
                            {
                                stream = Some(s);
                            }
                            if let Some(s) = &stream
                                && let Err(err) = s.update(&render).await
                            {
                                append_diagnostic(
                                    self.host.paths(),
                                    &cfg.id,
                                    "warn",
                                    &format!("pty stream update failed for {addr}: {err}"),
                                );
                            }
                        }
                    }
                } else {
                    latest_entries = entries;
                }
            }

            // Heartbeat progress digest for long-running CLI tasks (matches ACP mode).
            if cfg.digest_interval_sec > 0
                && last_heartbeat.elapsed() >= Duration::from_secs(cfg.digest_interval_sec)
            {
                last_heartbeat = Instant::now();
                let elapsed = start.elapsed().as_secs();
                let activity = latest_delta
                    .last_activity
                    .clone()
                    .unwrap_or_else(|| if state_str == "working" { "执行中".into() } else { "等待输出".into() });
                let line = format!("⏳ `[{addr}]` 仍在执行中（已耗时 {elapsed}s）— {activity}");
                let _ = gw.send_text(peer_id, &line, SendOpts::default()).await;
            }

            let progress = PtyWatchProgress {
                reported,
                state_str: state_str.clone(),
                cur_turn,
                before_turn: baseline.before_terminal_turn,
                saw_working,
                has_transcript_output: latest_delta.has_deliverable(),
                screen_changed: last_seen != baseline.before_screen,
                elapsed: start.elapsed(),
                since_last_change: last_change.elapsed(),
                since_non_working: non_working_since.map(|t| t.elapsed()),
            };
            if !live || pty_watch_should_settle(&progress) {
                break;
            }
        }

        // Final transcript read(s) after settlement so we never miss a slightly delayed JSONL flush.
        if try_transcript {
            let max_flush_attempts =
                if !latest_delta.has_deliverable() && (saw_working || last_turn > baseline.before_terminal_turn) {
                    3
                } else {
                    1
                };
            for attempt in 0..max_flush_attempts {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(450)).await;
                }
                let entries = self.poll_local_pty_transcript(tid).await;
                let final_delta = extract_transcript_delta(&entries, &baseline.before_cursor);
                if final_delta.has_deliverable() {
                    latest_delta = final_delta;
                    latest_entries = entries;
                    break;
                }
                latest_entries = entries;
            }
        }

        if cancel.load(Ordering::Relaxed) {
            let _ = gw.send_typing(peer_id, false).await;
            self.unregister_pty_watcher(&cfg.id, addr, watch_id);
            return;
        }

        let _ = gw.send_typing(peer_id, false).await;
        let blocked_sig = blocked_info
            .as_ref()
            .map(|(kind, msg)| format!("{}:{}:{}", kind.as_deref().unwrap_or(""), msg.trim(), last_turn));
        let blocked_notice = blocked_info.as_ref().map(|(kind, msg)| format_blocked_notice(addr, kind.as_deref(), msg));

        // Layer 1: Structured coding-CLI transcript (clean Markdown, streaming, SEND_FILE, git digest).
        if try_transcript && latest_delta.has_deliverable() {
            let delivered = self
                .deliver_pty_structured_reply(
                    cfg,
                    gw,
                    peer_id,
                    addr,
                    baseline.cwd.as_deref(),
                    latest_delta,
                    blocked_notice.as_deref(),
                    stream,
                )
                .await;
            if delivered {
                self.commit_pty_cursor(
                    &cfg.id,
                    addr,
                    Some(TranscriptCursor::from_entries(&latest_entries)),
                    Some(last_seen),
                    Some(last_turn),
                    Some(blocked_sig),
                );
            }
            self.unregister_pty_watcher(&cfg.id, addr, watch_id);
            return;
        }

        // Layer 2: Incremental PTY delta + ANSI/TUI cleaning + smart formatting (+ log attachment if long).
        let screen_changed = last_seen != baseline.before_screen;
        let content = if raw_mode {
            if screen_changed { last_seen.clone() } else { String::new() }
        } else if !screen_changed {
            String::new()
        } else {
            let delta = extract_pty_delta(&baseline.before_screen, &last_seen, Some(&baseline.sent_prompt));
            let cleaned = clean_terminal_output(&delta);
            if cleaned.trim().is_empty() { clean_terminal_output(&last_seen) } else { cleaned }
        };

        let formatted =
            format_pty_for_im(&content, addr, cfg.effective_max_chars(), raw_mode, blocked_notice.as_deref());
        let delivered = if let Some(s) = stream {
            if s.finish(&formatted.body).await.is_err() {
                self.send_chunked(cfg, gw, peer_id, &formatted.body, SendOpts::default()).await.is_ok()
            } else {
                true
            }
        } else {
            self.send_chunked(cfg, gw, peer_id, &formatted.body, SendOpts::default()).await.is_ok()
        };
        if let Some(full_log) = formatted.attachment_text {
            self.send_pty_log_attachment(gw, peer_id, addr, &full_log).await;
        }
        if delivered {
            let next_tc = if try_transcript && !latest_entries.is_empty() {
                Some(TranscriptCursor::from_entries(&latest_entries))
            } else {
                None
            };
            self.commit_pty_cursor(
                &cfg.id,
                addr,
                next_tc,
                Some(last_seen),
                Some(last_turn),
                Some(blocked_sig),
            );
        }
        let _ = last_reported;
        self.unregister_pty_watcher(&cfg.id, addr, watch_id);
    }

    async fn watch_remote_pty_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        baseline: PtyReplyBaseline,
    ) {
        let (watch_id, cancel) = self.register_pty_watcher(&cfg.id, addr);
        let mode = cfg.effective_cli_output_mode();
        let try_transcript = matches!(mode, "auto" | "transcript");
        let raw_mode = mode == "raw";

        let start = Instant::now();
        let mut last_seen = baseline.before_screen.clone();
        let mut last_change = Instant::now();
        let mut last_heartbeat = Instant::now();
        let mut last_remote_poll = Instant::now().checked_sub(Duration::from_secs(2)).unwrap_or_else(Instant::now);
        let mut last_stream_at = Instant::now().checked_sub(STREAM_THROTTLE).unwrap_or_else(Instant::now);
        let mut stream: Option<Box<dyn StreamSession>> = None;
        let mut latest_delta = PtyTranscriptDelta::default();
        let mut latest_entries: Vec<Entry> = Vec::new();
        let mut blocked_info: Option<(Option<String>, String)>;
        let mut saw_working = baseline.sent_started == Some(true);
        let mut non_working_since: Option<Instant> = None;
        let mut last_turn = baseline.before_terminal_turn;

        loop {
            tokio::time::sleep(Duration::from_millis(900)).await;
            if cancel.load(Ordering::Relaxed) {
                let _ = gw.send_typing(peer_id, false).await;
                if let Some(s) = stream {
                    let preview = if latest_delta.has_deliverable() {
                        latest_delta.assistant_text.trim().to_string()
                    } else {
                        "ℹ️ 已收到后续新消息，已切换到最新回复。".to_string()
                    };
                    if !preview.is_empty() {
                        let _ = s.finish(&preview).await;
                    }
                }
                self.unregister_pty_watcher(&cfg.id, addr, watch_id);
                return;
            }

            let mirror = self.lookup_mirror_terminal(addr);
            let live = mirror.as_ref().is_none_or(|rec| rec["state"].as_str() == Some("live"));
            let reported = mirror.as_ref().and_then(|rec| rec["reported"].as_bool()).unwrap_or(false);
            let cur_turn = mirror.as_ref().and_then(|rec| rec["turn"].as_u64()).unwrap_or(last_turn);
            let state_str = mirror
                .as_ref()
                .and_then(|rec| rec["status"]["state"].as_str())
                .unwrap_or("idle")
                .to_string();
            let status_kind = mirror.as_ref().and_then(|rec| rec["status"]["kind"].as_str()).map(String::from);
            let status_msg = mirror
                .as_ref()
                .and_then(|rec| rec["status"]["msg"].as_str())
                .unwrap_or("")
                .to_string();
            last_turn = cur_turn;

            if state_str == "working" || cur_turn > baseline.before_terminal_turn {
                saw_working = true;
            }
            if state_str == "working" {
                non_working_since = None;
            } else if non_working_since.is_none() {
                non_working_since = Some(Instant::now());
            }

            if state_str == "blocked" {
                blocked_info = Some((status_kind, status_msg));
            } else {
                blocked_info = None;
            }

            if last_remote_poll.elapsed() >= Duration::from_millis(1600) {
                last_remote_poll = Instant::now();
                if try_transcript && let Ok(v) = self.call_rpc("agent.read", json!({ "agent": addr })).await {
                    let entries = parse_entries_from_rpc(&v);
                    if let Some(txt) = v["text"].as_str()
                        && !txt.is_empty()
                        && txt != last_seen
                    {
                        last_seen = txt.to_string();
                        last_change = Instant::now();
                    }
                    let new_delta = extract_transcript_delta(&entries, &baseline.before_cursor);
                    if new_delta != latest_delta {
                        latest_delta = new_delta;
                        latest_entries = entries;
                        last_change = Instant::now();
                        if cfg.stream_reply
                            && gw.capabilities().supports_streaming
                            && last_stream_at.elapsed() >= STREAM_THROTTLE
                        {
                            let mut render = String::new();
                            if cfg.show_activity
                                && let Some(act) = &latest_delta.last_activity
                            {
                                render.push_str(&format!("> _{act}_\n\n"));
                            }
                            if !latest_delta.assistant_text.trim().is_empty() {
                                render.push_str(&latest_delta.assistant_text);
                            } else if let Some(plan) = &latest_delta.plan_text {
                                render.push_str(plan);
                            }
                            if !render.trim().is_empty() {
                                last_stream_at = Instant::now();
                                if stream.is_none()
                                    && let Ok(Some(s)) = gw.start_stream(peer_id, SendOpts::default()).await
                                {
                                    stream = Some(s);
                                }
                                if let Some(s) = &stream {
                                    let _ = s.update(&render).await;
                                }
                            }
                        }
                    } else {
                        latest_entries = entries;
                    }
                } else if let Ok(v) = self.call_rpc("terminal.read", json!({ "terminal": addr, "lines": 80 })).await
                    && let Some(txt) = v["text"].as_str()
                    && txt != last_seen
                {
                    last_seen = txt.to_string();
                    last_change = Instant::now();
                }
            }

            if cfg.digest_interval_sec > 0
                && last_heartbeat.elapsed() >= Duration::from_secs(cfg.digest_interval_sec)
            {
                last_heartbeat = Instant::now();
                let elapsed = start.elapsed().as_secs();
                let activity = latest_delta
                    .last_activity
                    .clone()
                    .unwrap_or_else(|| if state_str == "working" { "执行中".into() } else { "等待输出".into() });
                let line = format!("⏳ `[{addr}]` 仍在执行中（已耗时 {elapsed}s）— {activity}");
                let _ = gw.send_text(peer_id, &line, SendOpts::default()).await;
            }

            let progress = PtyWatchProgress {
                reported,
                state_str,
                cur_turn,
                before_turn: baseline.before_terminal_turn,
                saw_working,
                has_transcript_output: latest_delta.has_deliverable(),
                screen_changed: last_seen.trim_end() != baseline.before_screen.trim_end(),
                elapsed: start.elapsed(),
                since_last_change: last_change.elapsed(),
                since_non_working: non_working_since.map(|t| t.elapsed()),
            };
            if !live || pty_watch_should_settle(&progress) {
                break;
            }
        }

        // Final remote transcript check after settlement.
        if try_transcript {
            let max_flush_attempts =
                if !latest_delta.has_deliverable() && (saw_working || last_turn > baseline.before_terminal_turn) {
                    2
                } else {
                    1
                };
            for attempt in 0..max_flush_attempts {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                if let Ok(v) = self.call_rpc("agent.read", json!({ "agent": addr })).await {
                    let entries = parse_entries_from_rpc(&v);
                    let final_delta = extract_transcript_delta(&entries, &baseline.before_cursor);
                    if final_delta.has_deliverable() {
                        latest_delta = final_delta;
                        latest_entries = entries;
                        break;
                    }
                    latest_entries = entries;
                }
            }
        }

        if cancel.load(Ordering::Relaxed) {
            let _ = gw.send_typing(peer_id, false).await;
            self.unregister_pty_watcher(&cfg.id, addr, watch_id);
            return;
        }

        let _ = gw.send_typing(peer_id, false).await;
        let blocked_sig = blocked_info
            .as_ref()
            .map(|(kind, msg)| format!("{}:{}:{}", kind.as_deref().unwrap_or(""), msg.trim(), last_turn));
        let blocked_notice = blocked_info.as_ref().map(|(kind, msg)| format_blocked_notice(addr, kind.as_deref(), msg));

        // Layer 1: Structured transcript via remote `agent.read`.
        if try_transcript && latest_delta.has_deliverable() {
            let delivered = self
                .deliver_pty_structured_reply(
                    cfg,
                    gw,
                    peer_id,
                    addr,
                    baseline.cwd.as_deref(),
                    latest_delta,
                    blocked_notice.as_deref(),
                    stream,
                )
                .await;
            if delivered {
                self.commit_pty_cursor(
                    &cfg.id,
                    addr,
                    Some(TranscriptCursor::from_entries(&latest_entries)),
                    Some(last_seen),
                    Some(last_turn),
                    Some(blocked_sig),
                );
            }
            self.unregister_pty_watcher(&cfg.id, addr, watch_id);
            return;
        }

        // Layer 2: Fallback to remote `terminal.read` + incremental delta + TUI cleaning + smart formatting.
        let text = self
            .call_rpc("terminal.read", json!({ "terminal": addr, "lines": 80 }))
            .await
            .ok()
            .and_then(|v| v["text"].as_str().map(String::from))
            .unwrap_or(last_seen);
        let screen_changed = text.trim_end() != baseline.before_screen.trim_end();
        let content = if raw_mode {
            if screen_changed { text.clone() } else { String::new() }
        } else if !screen_changed {
            String::new()
        } else {
            let delta = extract_pty_delta(&baseline.before_screen, &text, Some(&baseline.sent_prompt));
            let cleaned = clean_terminal_output(&delta);
            if cleaned.trim().is_empty() { clean_terminal_output(&text) } else { cleaned }
        };

        let formatted =
            format_pty_for_im(&content, addr, cfg.effective_max_chars(), raw_mode, blocked_notice.as_deref());
        let delivered = if let Some(s) = stream {
            if s.finish(&formatted.body).await.is_err() {
                self.send_chunked(cfg, gw, peer_id, &formatted.body, SendOpts::default()).await.is_ok()
            } else {
                true
            }
        } else {
            self.send_chunked(cfg, gw, peer_id, &formatted.body, SendOpts::default()).await.is_ok()
        };
        if let Some(full_log) = formatted.attachment_text {
            self.send_pty_log_attachment(gw, peer_id, addr, &full_log).await;
        }
        if delivered {
            let next_tc = if try_transcript && !latest_entries.is_empty() {
                Some(TranscriptCursor::from_entries(&latest_entries))
            } else {
                None
            };
            self.commit_pty_cursor(&cfg.id, addr, next_tc, Some(text), Some(last_turn), Some(blocked_sig));
        }
        self.unregister_pty_watcher(&cfg.id, addr, watch_id);
    }

    /// Handles Core terminal events (`status`, `finished`, `lost`) so asynchronous CLI replies,
    /// desktop-initiated turns on a bound terminal, and permission/question (`blocked`) prompts
    /// are proactively pushed to IM when no active `watch_pty_reply` already owns the turn.
    fn on_terminal_event(self: &Arc<Self>, ev_type: &str, term_addr: &str, data: &Value) {
        if !matches!(ev_type, "status" | "finished" | "lost") {
            return;
        }
        let status_state = data["status"]["state"].as_str().unwrap_or("").to_string();
        let status_kind = data["status"]["kind"].as_str().map(String::from);
        let status_msg = data["status"]["msg"].as_str().unwrap_or("").to_string();

        if ev_type == "status" && status_state == "working" {
            // Clear blocked dedup signature so a subsequent blocked prompt notifies again.
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            for ((_, addr), cur) in st.pty_cursors.iter_mut() {
                if addr == term_addr {
                    cur.last_blocked_sig = None;
                }
            }
            return;
        }

        let bound_peers = self.host.peers_bound_to_target(term_addr);
        let mut recipients: Vec<(String, String, bool)> = Vec::new();
        for (acc_id, peer_id) in bound_peers {
            if !self.has_active_pty_watcher(&acc_id, term_addr) {
                recipients.push((acc_id, peer_id, true));
            }
        }
        if ev_type == "status" && status_state == "blocked" {
            for acc_id in self.collect_always_notify_accounts(term_addr) {
                if !recipients.iter().any(|(a, _, _)| a == &acc_id)
                    && !self.has_active_pty_watcher(&acc_id, term_addr)
                    && let Some(peer) = self.host.last_peer_id(&acc_id)
                {
                    recipients.push((acc_id, peer, false));
                }
            }
        }
        if recipients.is_empty() {
            return;
        }

        let bridge = Arc::clone(self);
        let ev_owned = ev_type.to_string();
        let addr_owned = term_addr.to_string();
        tokio::spawn(async move {
            bridge
                .process_terminal_event_async(
                    &ev_owned,
                    &addr_owned,
                    &status_state,
                    status_kind.as_deref(),
                    &status_msg,
                    recipients,
                )
                .await;
        });
    }

    async fn process_terminal_event_async(
        &self,
        ev_type: &str,
        term_addr: &str,
        status_state: &str,
        status_kind: Option<&str>,
        status_msg: &str,
        recipients: Vec<(String, String, bool)>,
    ) {
        let (local_tid, cur_turn, cwd) = match parse_target_kind(term_addr) {
            Some((None, TargetKey::Terminal(tid))) => {
                let st = self.core.lock();
                let turn = st.pty_reg.terminals.get(&tid).map_or(0, |t| t.turn);
                let cwd = st
                    .pty_reg
                    .terminals
                    .get(&tid)
                    .map(|t| t.reported_cwd.clone().or_else(|| t.last_cwd.clone()).unwrap_or_else(|| t.cwd.clone()));
                (Some(tid), turn, cwd)
            }
            Some((Some(_), TargetKey::Terminal(_))) => {
                let rec = self.lookup_mirror_terminal(term_addr);
                let turn = rec.as_ref().and_then(|v| v["turn"].as_u64()).unwrap_or(0);
                let cwd = rec.and_then(|v| {
                    v["reported_cwd"]
                        .as_str()
                        .or_else(|| v["last_cwd"].as_str())
                        .or_else(|| v["cwd"].as_str())
                        .map(String::from)
                });
                (None, turn, cwd)
            }
            _ => return,
        };

        // Wait briefly so the CLI's final JSONL line flushes to disk before reading.
        if matches!(ev_type, "finished" | "lost") || matches!(status_state, "done" | "idle" | "error") {
            tokio::time::sleep(Duration::from_millis(350)).await;
        }

        for (account_id, peer_id, is_bound) in recipients {
            if self.has_active_pty_watcher(&account_id, term_addr) {
                continue;
            }
            let Some(cfg) = self.host.account_config(&account_id) else { continue };
            let Some(gw) = self.host.gateway(&account_id) else { continue };
            let mode = cfg.effective_cli_output_mode();
            let try_transcript = matches!(mode, "auto" | "transcript");
            let raw_mode = mode == "raw";

            let existing_cursor = {
                let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.pty_cursors.get(&(account_id.clone(), term_addr.to_string())).cloned()
            };

            if ev_type == "status" && status_state == "blocked" {
                let sig = format!("{}:{}:{}", status_kind.unwrap_or(""), status_msg.trim(), cur_turn);
                if existing_cursor.as_ref().and_then(|c| c.last_blocked_sig.as_deref()) == Some(sig.as_str()) {
                    continue;
                }
                let notice = format_blocked_notice(term_addr, status_kind, status_msg);
                let mut sent_structured = false;
                if is_bound
                    && try_transcript
                    && let Some(cur) = &existing_cursor
                {
                    let entries = if let Some(tid) = local_tid {
                        self.poll_local_pty_transcript(tid).await
                    } else {
                        self.call_rpc("agent.read", json!({ "agent": term_addr }))
                            .await
                            .map(|v| parse_entries_from_rpc(&v))
                            .unwrap_or_default()
                    };
                    let delta = extract_transcript_delta(&entries, &cur.transcript);
                    if delta.has_deliverable() {
                        if self
                            .deliver_pty_structured_reply(
                                &cfg,
                                &gw,
                                &peer_id,
                                term_addr,
                                cwd.as_deref(),
                                delta,
                                Some(&notice),
                                None,
                            )
                            .await
                        {
                            self.commit_pty_cursor(
                                &account_id,
                                term_addr,
                                Some(TranscriptCursor::from_entries(&entries)),
                                None,
                                Some(cur_turn),
                                Some(Some(sig.clone())),
                            );
                            sent_structured = true;
                        }
                    }
                }
                if !sent_structured {
                    if self.send_chunked(&cfg, &gw, &peer_id, &notice, SendOpts::default()).await.is_ok() {
                        self.commit_pty_cursor(&account_id, term_addr, None, None, Some(cur_turn), Some(Some(sig)));
                    }
                }
                continue;
            }

            if !is_bound {
                continue;
            }

            // Only push unsolicited turn completions when we already seeded a baseline cursor for
            // this `(account_id, term_addr)` so pre-existing history is never replayed.
            let Some(cur) = existing_cursor else {
                continue;
            };

            let exit_notice = matches!(ev_type, "finished" | "lost").then(|| format!("ℹ️ 终端会话 `{term_addr}` 已退出。"));

            if try_transcript {
                let entries = if let Some(tid) = local_tid {
                    self.poll_local_pty_transcript(tid).await
                } else {
                    self.call_rpc("agent.read", json!({ "agent": term_addr }))
                        .await
                        .map(|v| parse_entries_from_rpc(&v))
                        .unwrap_or_default()
                };
                let delta = extract_transcript_delta(&entries, &cur.transcript);
                if delta.has_deliverable() {
                    if self
                        .deliver_pty_structured_reply(
                            &cfg,
                            &gw,
                            &peer_id,
                            term_addr,
                            cwd.as_deref(),
                            delta,
                            exit_notice.as_deref(),
                            None,
                        )
                        .await
                    {
                        self.commit_pty_cursor(
                            &account_id,
                            term_addr,
                            Some(TranscriptCursor::from_entries(&entries)),
                            None,
                            Some(cur_turn),
                            Some(None),
                        );
                    }
                    continue;
                }
            }

            // Fallback for clean/raw mode or CLIs without structured transcripts when turn advanced.
            if cur_turn > cur.last_terminal_turn {
                let cur_screen = if let Some(tid) = local_tid {
                    let st = self.core.lock();
                    self.core.screen_text(&st, tid).unwrap_or_default()
                } else {
                    self.call_rpc("terminal.read", json!({ "terminal": term_addr, "lines": 80 }))
                        .await
                        .ok()
                        .and_then(|v| v["text"].as_str().map(String::from))
                        .unwrap_or_default()
                };
                if !cur_screen.is_empty() && cur_screen.trim_end() != cur.last_screen.trim_end() {
                    let content = if raw_mode {
                        cur_screen.clone()
                    } else {
                        let d = extract_pty_delta(&cur.last_screen, &cur_screen, None);
                        clean_terminal_output(&d)
                    };
                    if !content.trim().is_empty() {
                        let formatted = format_pty_for_im(
                            &content,
                            term_addr,
                            cfg.effective_max_chars(),
                            raw_mode,
                            exit_notice.as_deref(),
                        );
                        if self.send_chunked(&cfg, &gw, &peer_id, &formatted.body, SendOpts::default()).await.is_ok() {
                            self.commit_pty_cursor(
                                &account_id,
                                term_addr,
                                None,
                                Some(cur_screen),
                                Some(cur_turn),
                                Some(None),
                            );
                        }
                        if let Some(full_log) = formatted.attachment_text {
                            self.send_pty_log_attachment(&gw, &peer_id, term_addr, &full_log).await;
                        }
                        continue;
                    }
                }
            }

            if let Some(note) = exit_notice {
                let _ = self.send_chunked(&cfg, &gw, &peer_id, &note, SendOpts::default()).await;
            }
        }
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
                let act = if status == "completed" { None } else { Some(format!("⚙️ 正在处理：{title}")) };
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
            let keys: Vec<(String, String)> = st.turns.keys().filter(|(_, addr)| addr == agent_addr).cloned().collect();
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
            self.lookup_mirror_agent(agent_addr).and_then(|v| v["cwd"].as_str().map(String::from))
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
                    .send_text(
                        &entry.peer_id,
                        &format!("ℹ️ 审批已过期或已被处理：{}", err.message),
                        SendOpts::default(),
                    )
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
        match self.call_rpc("agent.answer", json!({ "agent": entry.target_addr, "answer": answer_text })).await {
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
                    .send_text(
                        &entry.peer_id,
                        &format!("ℹ️ 问题已失效或已被处理：{}", err.message),
                        SendOpts::default(),
                    )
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
            let chunk_opts =
                if i == 0 { opts.clone() } else { SendOpts { reply_to: None, thread_id: opts.thread_id.clone() } };
            if let Err(err) = gw.send_text(peer_id, chunk, chunk_opts).await {
                append_diagnostic(
                    self.host.paths(),
                    &cfg.id,
                    "warn",
                    &format!("send_chunked failed (chunk {}/{}): {err}", i + 1, chunks.len()),
                );
                return Err(err);
            }
            if i + 1 < chunks.len() {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
        Ok(())
    }

    fn collect_sessions(&self) -> Vec<SessionEntry> {
        self.collect_sessions_with_options(false)
    }

    fn collect_sessions_with_options(&self, include_finished: bool) -> Vec<SessionEntry> {
        let st = self.core.lock();
        let mut out = Vec::new();
        let mut agents: Vec<_> = st.reg.agents.values().filter(|a| a.is_live() || include_finished).collect();
        agents.sort_by(|a, b| b.is_live().cmp(&a.is_live()).then_with(|| b.created_ms.cmp(&a.created_ms)));
        let max_finished_per_kind = 10usize;
        let mut finished_agents = 0usize;
        for a in agents {
            let live = a.is_live();
            if !live {
                if finished_agents >= max_finished_per_kind {
                    continue;
                }
                finished_agents += 1;
            }
            let status = if live {
                a.status.as_ref().map_or("idle", |s| s.state.as_str()).to_string()
            } else {
                "finished".to_string()
            };
            let status_detail = if live {
                a.status.as_ref().and_then(|s| {
                    if !s.msg.trim().is_empty() { Some(s.msg.trim().to_string()) } else { s.kind.clone() }
                })
            } else {
                a.reason.clone()
            };
            let preset = a.agent.clone().or_else(|| a.argv.first().cloned()).unwrap_or_else(|| "acp".into());
            let aid = a.id();
            let entries = st.transcripts.get(&aid).map(|t| t.entries().to_vec()).unwrap_or_else(|| {
                crate::transcript::load(&self.core.paths.state, &a.address)
                    .map(|t| t.entries().to_vec())
                    .unwrap_or_default()
            });
            let completed_tasks = extract_completed_tasks_from_entries(&entries, a.turn, &status);
            let summary = a
                .micro_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| a.semantic_title.as_deref().filter(|s| !s.trim().is_empty()))
                .map(String::from);
            out.push(SessionEntry {
                address: a.address.clone(),
                name: a.name.clone().filter(|s| !s.trim().is_empty()),
                is_pty: false,
                cwd: a.cwd.clone(),
                status,
                status_detail,
                preset_or_prog: preset,
                completed_turns: a.turn,
                completed_tasks,
                summary,
                is_live: live,
            });
        }
        let mut terms: Vec<_> = st.pty_reg.terminals.values().filter(|t| t.is_live() || include_finished).collect();
        terms.sort_by(|a, b| b.is_live().cmp(&a.is_live()).then_with(|| b.created_ms.cmp(&a.created_ms)));
        let mut finished_terms = 0usize;
        for t in terms {
            let live = t.is_live();
            if !live {
                if finished_terms >= max_finished_per_kind {
                    continue;
                }
                finished_terms += 1;
            }
            let status = if live {
                t.status.as_ref().map_or("idle", |s| s.state.as_str()).to_string()
            } else {
                "finished".to_string()
            };
            let status_detail = if live {
                t.status.as_ref().and_then(|s| {
                    if !s.msg.trim().is_empty() { Some(s.msg.trim().to_string()) } else { s.kind.clone() }
                })
            } else {
                t.reason.clone()
            };
            let prog = t.argv.first().cloned().unwrap_or_else(|| "shell".into());
            let cwd = t.reported_cwd.clone().or_else(|| t.last_cwd.clone()).unwrap_or_else(|| t.cwd.clone());
            let tid = t.id();
            let completed_tasks = st
                .pty_prompts
                .get(&tid)
                .map(|prompts| extract_completed_tasks_from_pty_prompts(prompts, t.turn, &status))
                .unwrap_or_default();
            let summary = t
                .micro_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| t.semantic_title.as_deref().filter(|s| !s.trim().is_empty()))
                .map(String::from);
            out.push(SessionEntry {
                address: t.address.clone(),
                name: t.name.clone().filter(|s| !s.trim().is_empty()),
                is_pty: true,
                cwd,
                status,
                status_detail,
                preset_or_prog: prog,
                completed_turns: t.turn,
                completed_tasks,
                summary,
                is_live: live,
            });
        }
        // Include mirrored remote ACP agents & terminals so `/agents`, `/use`, `/send`, and `default_machine` work seamlessly.
        for mirror in st.mirrors.values() {
            for rec in mirror.values() {
                let live = rec["state"].as_str() == Some("live");
                if !live && !include_finished {
                    continue;
                }
                let Some(address) = rec["address"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let status = if live {
                    rec["status"]["state"].as_str().unwrap_or("idle").to_string()
                } else {
                    "finished".to_string()
                };
                let status_detail = if live {
                    rec["status"]["msg"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| rec["status"]["kind"].as_str())
                        .map(String::from)
                } else {
                    rec["reason"].as_str().map(String::from)
                };
                let preset = rec["agent"]
                    .as_str()
                    .or_else(|| rec["argv"].as_array().and_then(|a| a.first()).and_then(Value::as_str))
                    .unwrap_or("acp")
                    .to_string();
                let cwd = rec["cwd"].as_str().unwrap_or("").to_string();
                let summary = rec["micro_summary"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| rec["semantic_title"].as_str().filter(|s| !s.trim().is_empty()))
                    .map(String::from);
                out.push(SessionEntry {
                    address: address.to_string(),
                    name: rec["name"].as_str().filter(|s| !s.trim().is_empty()).map(String::from),
                    is_pty: false,
                    cwd,
                    status,
                    status_detail,
                    preset_or_prog: preset,
                    completed_turns: rec["turn"].as_u64().unwrap_or(0),
                    completed_tasks: Vec::new(),
                    summary,
                    is_live: live,
                });
            }
        }
        for mirror in st.terminal_mirrors.values() {
            for rec in mirror.values() {
                let live = rec["state"].as_str() == Some("live");
                if !live && !include_finished {
                    continue;
                }
                let Some(address) = rec["address"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let status = if live {
                    rec["status"]["state"].as_str().unwrap_or("idle").to_string()
                } else {
                    "finished".to_string()
                };
                let status_detail = if live {
                    rec["status"]["msg"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| rec["status"]["kind"].as_str())
                        .map(String::from)
                } else {
                    rec["reason"].as_str().map(String::from)
                };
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
                let summary = rec["micro_summary"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| rec["semantic_title"].as_str().filter(|s| !s.trim().is_empty()))
                    .map(String::from);
                out.push(SessionEntry {
                    address: address.to_string(),
                    name: rec["name"].as_str().filter(|s| !s.trim().is_empty()).map(String::from),
                    is_pty: true,
                    cwd,
                    status,
                    status_detail,
                    preset_or_prog: prog,
                    completed_turns: rec["turn"].as_u64().unwrap_or(0),
                    completed_tasks: Vec::new(),
                    summary,
                    is_live: live,
                });
            }
        }
        out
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
                "- **默认执行**：模式 `{}`{} · 主机 `{}` · Agent `{}` · 模型 `{}` · 思考强度 `{}`",
                if cfg.is_cli_mode() { "CLI (PTY)" } else { "ACP" },
                if cfg.is_cli_mode() {
                    format!("（输出 `{}`）", cfg.effective_cli_output_mode())
                } else {
                    String::new()
                },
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
                        lines.push(format!(
                            "- **状态**：`{}` · 第 {} 轮",
                            a.status.as_ref().map_or("idle", |s| s.state.as_str()),
                            a.turn
                        ));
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
            let label =
                format!("{} · {}", Path::new(&a.cwd).file_name().and_then(|s| s.to_str()).unwrap_or(&a.cwd), a.address);
            return Some((a.address.clone(), label, a.pending_permission.clone(), a.pending_question.clone()));
        }
        let rec = self.lookup_mirror_agent(agent_addr)?;
        let addr = rec["address"].as_str().unwrap_or(agent_addr).to_string();
        let cwd = rec["cwd"].as_str().unwrap_or("");
        let label = format!("{} · {}", Path::new(cwd).file_name().and_then(|s| s.to_str()).unwrap_or(cwd), addr);
        let perm: Option<crate::permissions::PublicPermission> =
            rec.get("pending_permission").and_then(|v| serde_json::from_value(v.clone()).ok());
        let q: Option<crate::permissions::PublicQuestion> =
            rec.get("pending_question").and_then(|v| serde_json::from_value(v.clone()).ok());
        Some((addr, label, perm, q))
    }

    fn is_target_live(&self, addr: &str) -> bool {
        match parse_target_kind(addr) {
            Some((None, TargetKey::Agent(aid))) => self.core.lock().reg.agents.get(&aid).is_some_and(|a| a.is_live()),
            Some((None, TargetKey::Terminal(tid))) => {
                self.core.lock().pty_reg.terminals.get(&tid).is_some_and(|t| t.is_live())
            }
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
            Some((None, TargetKey::Agent(aid))) => self
                .core
                .lock()
                .reg
                .agents
                .get(&aid)
                .map(|a| a.agent.clone().or_else(|| a.argv.first().cloned()).unwrap_or_else(|| "acp".into())),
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
                rec["argv"].as_array().and_then(|a| a.first()).and_then(Value::as_str).unwrap_or("shell").to_string()
            }),
            None => None,
        }
    }

    fn target_matches_defaults(&self, cfg: &ImAccountConfig, addr: &str) -> bool {
        let want_pty = cfg.is_cli_mode();
        let preferred_machine =
            cfg.default_machine.as_deref().map(str::trim).filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("local"));
        let desired_preset = cfg.default_preset.as_deref().map(str::trim).filter(|p| !p.is_empty());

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
            Some((Some(_), TargetKey::Agent(_))) => {
                self.lookup_mirror_agent(&target).and_then(|v| v["cwd"].as_str().map(String::from))
            }
            Some((Some(_), TargetKey::Terminal(_))) => self.lookup_mirror_terminal(&target).and_then(|v| {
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
        let addr = crate::agents::address(agent_id);
        self.turn_changes_summary_for_target(&addr, cwd).await
    }

    async fn turn_changes_summary_for_target(&self, addr: &str, cwd: &str) -> Option<String> {
        // First check if Herdr2 captured a checkpoint for this turn
        let ckpt_files: Vec<String> = {
            let mut st = self.core.lock();
            let tc = self.core.target_checkpoints(&mut st, addr);
            tc.checkpoints
                .last()
                .map(|c| c.files.iter().map(|f| format!("`{}` (+{}/-{})", f.path, f.added, f.deleted)).collect())
                .unwrap_or_default()
        };
        if !ckpt_files.is_empty() {
            let preview: Vec<&str> = ckpt_files.iter().take(8).map(String::as_str).collect();
            let more =
                if ckpt_files.len() > 8 { format!(" 等共 {} 个文件", ckpt_files.len()) } else { String::new() };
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum NewAgentPath {
    WorkspaceIndex(usize),
    RawPath(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ParsedNewAgentArgs {
    path: Option<NewAgentPath>,
    preset: Option<String>,
    is_cli: Option<bool>,
    name: Option<String>,
    prompt: String,
}

fn split_first_token(raw: &str) -> (&str, &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ("", "");
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => (&trimmed[..idx], trimmed[idx..].trim_start()),
        None => (trimmed, ""),
    }
}

/// Splits a command argument string into tokens while preserving `"..."` and `'...'` quoted spans
/// (so workspace paths containing spaces work naturally).
fn split_shell_tokens(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quote: Option<char> = None;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match in_quote {
            Some(q) => {
                if ch == q {
                    in_quote = None;
                } else if ch == '\\'
                    && q == '"'
                    && let Some(&next) = chars.peek()
                {
                    if matches!(next, '"' | '\\') {
                        chars.next();
                        cur.push(next);
                    } else {
                        cur.push(ch);
                    }
                } else {
                    cur.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    in_quote = Some(ch);
                } else if ch.is_whitespace() {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                } else {
                    cur.push(ch);
                }
            }
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn looks_like_explicit_path(tok: &str) -> bool {
    let t = tok.trim();
    if t.is_empty() {
        return false;
    }
    if t == "~" || t.starts_with("~/") || t.starts_with("~\\") {
        return true;
    }
    if t.starts_with('/') && t.len() > 1 && !t.starts_with("//") {
        return true;
    }
    let b = t.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn parse_new_agent_args(raw: &str) -> ParsedNewAgentArgs {
    let tokens = split_shell_tokens(raw);
    let mut out = ParsedNewAgentArgs::default();
    let mut prompt_tokens: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if let Some(sel) = tok.strip_prefix('@') {
            if let Ok(idx) = sel.parse::<usize>() {
                out.path = Some(NewAgentPath::WorkspaceIndex(idx));
            } else if !sel.trim().is_empty() {
                out.path = Some(NewAgentPath::RawPath(sel.trim().to_string()));
            }
            i += 1;
            continue;
        }
        if matches!(tok, "--cwd" | "-C" | "--dir" | "--path") && i + 1 < tokens.len() {
            out.path = Some(NewAgentPath::RawPath(tokens[i + 1].trim().to_string()));
            i += 2;
            continue;
        }
        if let Some(val) = tok
            .strip_prefix("--cwd=")
            .or_else(|| tok.strip_prefix("--dir="))
            .or_else(|| tok.strip_prefix("--path="))
            .or_else(|| tok.strip_prefix("cwd="))
            .or_else(|| tok.strip_prefix("dir="))
            .or_else(|| tok.strip_prefix("path="))
        {
            out.path = Some(NewAgentPath::RawPath(val.trim().to_string()));
            i += 1;
            continue;
        }
        if matches!(tok, "--name" | "-n") && i + 1 < tokens.len() {
            let n = tokens[i + 1].trim();
            if !n.is_empty() {
                out.name = Some(n.to_string());
            }
            i += 2;
            continue;
        }
        if let Some(val) = tok.strip_prefix("--name=").or_else(|| tok.strip_prefix("name=")) {
            let n = val.trim();
            if !n.is_empty() {
                out.name = Some(n.to_string());
            }
            i += 1;
            continue;
        }
        if let Some(p) = tok.strip_prefix('#') {
            if p.eq_ignore_ascii_case("cli") {
                out.is_cli = Some(true);
            } else if p.eq_ignore_ascii_case("acp") {
                out.is_cli = Some(false);
            } else if !p.is_empty() {
                out.preset = Some(p.to_string());
            }
            i += 1;
            continue;
        }
        // Accept a bare filesystem path when it appears before prompt text (e.g. `/new /path/to/repo 修 bug`).
        if out.path.is_none() && prompt_tokens.is_empty() && looks_like_explicit_path(tok) {
            out.path = Some(NewAgentPath::RawPath(tok.to_string()));
            i += 1;
            continue;
        }
        prompt_tokens.push(tokens[i].clone());
        i += 1;
    }
    out.prompt = prompt_tokens.join(" ").trim().to_string();
    out
}

fn compact_task_line(raw: &str, max_chars: usize) -> Option<String> {
    let stripped = crate::ai::digest::strip_h2_envelope(raw);
    let one_line: String = stripped
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if one_line.is_empty() {
        return None;
    }
    let count = one_line.chars().count();
    if count <= max_chars {
        Some(one_line)
    } else {
        let mut s: String = one_line.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        Some(s)
    }
}

fn extract_completed_tasks_from_entries(entries: &[Entry], completed_turns: u64, status: &str) -> Vec<String> {
    let mut tasks: Vec<String> = Vec::new();
    let active_working = status == "working";
    let max_turn = entries.iter().filter_map(Entry::turn).max().unwrap_or(0);
    for entry in entries {
        if let Entry::User { turn, text, .. } = entry {
            if active_working && *turn >= max_turn && *turn > completed_turns {
                continue;
            }
            if completed_turns > 0 && *turn > completed_turns {
                continue;
            }
            if let Some(line) = compact_task_line(text, 44) {
                if tasks.last().is_none_or(|prev| prev != &line) {
                    tasks.push(line);
                }
            }
        }
    }
    const MAX_SHOW: usize = 3;
    if tasks.len() > MAX_SHOW { tasks.split_off(tasks.len() - MAX_SHOW) } else { tasks }
}

fn extract_completed_tasks_from_pty_prompts(
    prompts: &[(u64, u64, String)],
    completed_turns: u64,
    status: &str,
) -> Vec<String> {
    let active_working = status == "working";
    let last_idx = prompts.len().saturating_sub(1);
    let mut tasks: Vec<String> = Vec::new();
    for (idx, (turn, _, text)) in prompts.iter().enumerate() {
        if active_working && idx == last_idx && *turn >= completed_turns {
            continue;
        }
        if let Some(line) = compact_task_line(text, 44) {
            if tasks.last().is_none_or(|prev| prev != &line) {
                tasks.push(line);
            }
        }
    }
    const MAX_SHOW: usize = 3;
    if tasks.len() > MAX_SHOW { tasks.split_off(tasks.len() - MAX_SHOW) } else { tasks }
}

fn format_status_badge(status: &str, detail: Option<&str>, is_live: bool) -> String {
    let base = if !is_live || status == "finished" {
        "⏹ 已结束"
    } else {
        match status {
            "working" => "🔄 执行中",
            "blocked" => "⏸️ 等待确认",
            "done" => "✅ 已完成",
            "error" => "❌ 出错",
            _ => "🟢 空闲",
        }
    };
    match detail.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => format!("{base}（{}）", truncate_chars(d, 40)),
        None => base.to_string(),
    }
}

fn format_completed_tasks_inline(s: &SessionEntry) -> String {
    if !s.completed_tasks.is_empty() {
        let count_prefix =
            if s.completed_turns > 0 { format!("共 {} 轮 · ", s.completed_turns) } else { String::new() };
        let joined = s.completed_tasks.iter().map(|t| format!("「{t}」")).collect::<Vec<_>>().join("、");
        format!("{count_prefix}{joined}")
    } else if s.completed_turns > 0 {
        match s.summary.as_deref().filter(|t| !t.trim().is_empty()) {
            Some(sum) => format!("共 {} 轮 · {}", s.completed_turns, truncate_chars(sum, 60)),
            None => format!("已完成 {} 轮任务", s.completed_turns),
        }
    } else if let Some(sum) = s.summary.as_deref().filter(|t| !t.trim().is_empty()) {
        format!("0 轮（{}）", truncate_chars(sum, 60))
    } else {
        "暂无已完成任务".into()
    }
}

fn render_agents_markdown(sessions: &[SessionEntry], active: Option<&str>, include_finished: bool) -> String {
    if sessions.is_empty() {
        return "## 🤖 Agent 列表\n\n> 当前没有运行中的 Agent。\n> 发送 `/new /你的/项目路径 [提示词]` 新建一个 Agent！".into();
    }
    let live_count = sessions.iter().filter(|s| s.is_live).count();
    let title = if include_finished {
        format!("## 🤖 全部 Agent（在线 {live_count} / 共 {}）", sessions.len())
    } else {
        format!("## 🤖 当前在线 Agent（共 {live_count} 个）")
    };
    let mut lines = vec![
        title,
        "> 发 `/use <id>` 选中并持续对话 · `/send <id> <消息>` 或 `@<id> <消息>` 直接对话 · `/new <路径> [提示词]` 新建。".into(),
    ];
    for (idx, s) in sessions.iter().enumerate() {
        let num = idx + 1;
        let is_active = active == Some(s.address.as_str());
        let mark = if is_active { " · ✅ 当前对话" } else { "" };
        let icon = if s.is_pty { "🖥️" } else { "🤖" };
        let plane = if s.is_pty { "CLI" } else { "ACP" };
        let name_part =
            s.name.as_deref().filter(|n| !n.trim().is_empty()).map(|n| format!(" ({n})")).unwrap_or_default();
        let status_badge = format_status_badge(&s.status, s.status_detail.as_deref(), s.is_live);
        let tasks_text = format_completed_tasks_inline(s);
        let dir_short =
            Path::new(&s.cwd).file_name().and_then(|n| n.to_str()).filter(|n| !n.is_empty()).unwrap_or(&s.cwd);
        lines.push(String::new());
        lines.push(format!("### #{num} {icon} `{}`{name_part} · {plane}/`{}`{mark}", s.address, s.preset_or_prog));
        lines.push(format!("- **当前状态**：{status_badge}"));
        lines.push(format!("- **已完成任务**：{tasks_text}"));
        lines.push(format!("- **工作路径**：{dir_short} (`{}`)", s.cwd));
    }
    if !include_finished {
        lines.push(String::new());
        lines.push("> 发送 `/agents all` 可同时查看近期已结束的 Agent。".into());
    }
    lines.join("\n")
}

fn entry_fingerprint(entry: &Entry) -> Option<u64> {
    let mut h = DefaultHasher::new();
    match entry {
        // Skip User entries: `merge_sent_prompts` inserts/removes optimistic User entries at the
        // tail using `Terminal.turn`, which must never shift our disk-transcript cursor.
        Entry::User { .. } => return None,
        Entry::Assistant { text, ts_ms, .. } => {
            "assistant".hash(&mut h);
            text.trim().hash(&mut h);
            ts_ms.hash(&mut h);
        }
        Entry::Thought { text, ts_ms, .. } => {
            "thought".hash(&mut h);
            text.trim().hash(&mut h);
            ts_ms.hash(&mut h);
        }
        Entry::ToolCall { id, title, ts_ms, .. } => {
            // Hash immutable fields only: `status` and `detail` are updated in-place on completion.
            "tool_call".hash(&mut h);
            id.hash(&mut h);
            title.trim().hash(&mut h);
            ts_ms.hash(&mut h);
        }
        Entry::Plan { items, ts_ms, .. } => {
            "plan".hash(&mut h);
            items.hash(&mut h);
            ts_ms.hash(&mut h);
        }
        Entry::Permission { title, outcome, ts_ms, .. } => {
            "permission".hash(&mut h);
            title.hash(&mut h);
            outcome.hash(&mut h);
            ts_ms.hash(&mut h);
        }
        Entry::Error { message, ts_ms, .. } => {
            "error".hash(&mut h);
            message.trim().hash(&mut h);
            ts_ms.hash(&mut h);
        }
        Entry::Stderr { text, ts_ms } => {
            "stderr".hash(&mut h);
            text.hash(&mut h);
            ts_ms.hash(&mut h);
        }
        Entry::Checkpoint { ref_name, commit_oid, ts_ms, .. } => {
            "checkpoint".hash(&mut h);
            ref_name.hash(&mut h);
            commit_oid.hash(&mut h);
            ts_ms.hash(&mut h);
        }
        Entry::Rewind { to_turn, restore_files, ts_ms } => {
            "rewind".hash(&mut h);
            to_turn.hash(&mut h);
            restore_files.hash(&mut h);
            ts_ms.hash(&mut h);
        }
        Entry::Handoff { handoff_kind, from_address, ts_ms, .. } => {
            "handoff".hash(&mut h);
            handoff_kind.hash(&mut h);
            from_address.hash(&mut h);
            ts_ms.hash(&mut h);
        }
    }
    Some(h.finish())
}

impl TranscriptCursor {
    fn from_entries(entries: &[Entry]) -> Self {
        let mut fps: Vec<u64> = Vec::new();
        let mut disk_turn = 0u64;
        for e in entries {
            if let Some(fp) = entry_fingerprint(e) {
                fps.push(fp);
                if let Some(t) = e.turn() {
                    disk_turn = disk_turn.max(t);
                }
            }
        }
        let non_user_len = fps.len();
        let tail_start = non_user_len.saturating_sub(PTY_MAX_ANCHORS);
        Self { non_user_len, disk_turn, tail_anchors: fps[tail_start..].to_vec() }
    }
}

fn parse_entries_from_rpc(v: &Value) -> Vec<Entry> {
    v.get("entries").cloned().and_then(|arr| serde_json::from_value::<Vec<Entry>>(arr).ok()).unwrap_or_default()
}

fn extract_transcript_delta(entries: &[Entry], cursor: &TranscriptCursor) -> PtyTranscriptDelta {
    let non_user: Vec<(&Entry, u64)> =
        entries.iter().filter_map(|e| entry_fingerprint(e).map(|fp| (e, fp))).collect();

    let slice: Vec<&Entry> = if cursor.non_user_len == 0 && cursor.disk_turn == 0 && cursor.tail_anchors.is_empty() {
        non_user.iter().map(|(e, _)| *e).collect()
    } else {
        let mut anchored_start: Option<usize> = None;
        let anchor_total = cursor.tail_anchors.len();
        for k in (1..=anchor_total).rev() {
            let suffix = &cursor.tail_anchors[anchor_total - k..];
            if non_user.len() < k {
                continue;
            }
            for idx in (0..=non_user.len() - k).rev() {
                if (0..k).all(|off| non_user[idx + off].1 == suffix[off]) {
                    anchored_start = Some(idx + k);
                    break;
                }
            }
            if anchored_start.is_some() {
                break;
            }
        }

        if let Some(start) = anchored_start {
            non_user[start..].iter().map(|(e, _)| *e).collect()
        } else if non_user.len() > cursor.non_user_len {
            non_user[cursor.non_user_len..].iter().map(|(e, _)| *e).collect()
        } else if cursor.disk_turn > 0 {
            non_user.iter().filter_map(|(e, _)| e.turn().is_some_and(|t| t > cursor.disk_turn).then_some(*e)).collect()
        } else {
            Vec::new()
        }
    };

    let mut assistant_parts: Vec<String> = Vec::new();
    let mut latest_plan: Option<String> = None;
    let mut last_activity: Option<String> = None;
    let mut error_message: Option<String> = None;
    for entry in slice {
        match entry {
            Entry::Assistant { text, .. } => {
                let t = text.trim();
                if !t.is_empty() {
                    assistant_parts.push(t.to_string());
                }
            }
            Entry::Plan { items, .. } => {
                let lines: Vec<String> =
                    items.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| format!("- {s}")).collect();
                if !lines.is_empty() {
                    latest_plan = Some(format!("### 📋 执行计划\n{}", lines.join("\n")));
                }
            }
            Entry::ToolCall { title, status, .. } => {
                if status == "completed" || status == "done" {
                    last_activity = None;
                } else if !title.trim().is_empty() {
                    last_activity = Some(format!("⚙️ 正在处理：{}", title.trim()));
                }
            }
            Entry::Error { message, .. } => {
                if !message.trim().is_empty() {
                    error_message = Some(message.trim().to_string());
                }
            }
            _ => {}
        }
    }
    PtyTranscriptDelta {
        assistant_text: assistant_parts.join("\n\n"),
        plan_text: latest_plan,
        last_activity,
        error_message,
    }
}

/// Decides whether a PTY reply watcher has settled and should flush its reply to IM.
///
/// Crucially:
/// - Never settles while the CLI actively reports `working` (no 90s hard cutoff).
/// - Gives slow-TTFT / starting CLIs a generous grace period before assuming no output.
/// - Settles promptly on `blocked` / `error` or after a confirmed turn increment.
fn pty_watch_should_settle(p: &PtyWatchProgress) -> bool {
    if p.state_str == "working" {
        return false;
    }
    if p.state_str == "blocked" {
        return p.since_last_change >= Duration::from_millis(1200);
    }
    if p.state_str == "error" {
        return p.since_last_change >= Duration::from_millis(1500);
    }
    if p.reported {
        if p.cur_turn > p.before_turn {
            return p.since_last_change >= Duration::from_millis(1500)
                && p.since_non_working.is_some_and(|d| d >= Duration::from_millis(1200));
        }
        if p.saw_working {
            return p.since_last_change >= Duration::from_millis(2500)
                && p.since_non_working.is_some_and(|d| d >= Duration::from_millis(2000));
        }
        if p.has_transcript_output {
            return p.since_last_change >= Duration::from_secs(3);
        }
        return p.elapsed >= Duration::from_secs(20) && p.since_last_change >= Duration::from_secs(3);
    }
    if p.has_transcript_output || p.screen_changed {
        p.since_last_change >= Duration::from_secs(4)
    } else {
        p.elapsed >= Duration::from_secs(15)
    }
}

fn extract_latest_assistant_from_entries(entries: &[Entry]) -> Option<String> {
    let target_turn = entries.iter().rev().find_map(|e| match e {
        Entry::Assistant { turn, text, .. } if !text.trim().is_empty() => Some(*turn),
        _ => None,
    })?;
    let mut parts: Vec<&str> = Vec::new();
    for e in entries {
        if let Entry::Assistant { turn, text, .. } = e
            && *turn == target_turn
        {
            let t = text.trim();
            if !t.is_empty() {
                parts.push(t);
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

fn format_blocked_notice(addr: &str, kind: Option<&str>, msg: &str) -> String {
    let kind_label = match kind.map(str::trim) {
        Some("permission") => "权限确认",
        Some("question") => "交互提问",
        Some("auth") => "登录/鉴权",
        _ => "输入确认",
    };
    let detail = msg.trim();
    if detail.is_empty() {
        format!(
            "> ⚠️ **`{addr}` 正在等待{kind_label}** — 可直接回复内容继续（如 `y` / `n` / 选项编号），或发 `/raw` 查看原屏。"
        )
    } else {
        format!("> ⚠️ **`{addr}` 正在等待{kind_label}**：{detail}（可直接回复继续，或发 `/raw` 查看原屏）")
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
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).to_ascii_lowercase();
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
        "grok" | "grok-build" => "grok".into(),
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
        Some((machine, local)) if !machine.is_empty() => TargetKey::parse(local).map(|k| (Some(machine), k)),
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
        "| *(直接发消息)* | 向当前选中的 Agent（ACP / CLI）发送消息（支持图片/文件） |",
        "| `/agents [all]`（`/sessions`、`/ls`） | 查看所有 Agent 的 ID、已完成任务、当前状态与路径 |",
        r"| `/use <id\|序号\|名称> [消息]` | 选中指定 Agent 持续对话，可附带首条消息一步发送 |",
        r"| `/send <id\|序号\|名称> <消息>` | 直接向指定 Agent 发消息（也支持 `@a1 <消息>` 快捷语法） |",
        "| `/new [路径] [提示词] [#preset] [#cli]` | 新建 Agent，支持 `/new /abs/path`、`~/proj`、`--cwd <路径>`、`@序号`、`--name <名称>` |",
        "| `/workspaces` | 查看可用工作区目录及 `@编号` |",
        "| `/addworkspace <路径>` | 注册新的本地项目工作区 |",
        "| `/read [行数]` | 读取当前会话最近回复（CLI 模式优先提取结构化回复或清洗后输出） |",
        "| `/raw [行数]` | 读取当前终端原始屏显（跳过清洗与排版） |",
        "| `/diff`（`/patch`） | 查看工作区代码改动摘要并导出 `.patch` 补丁 |",
        "| `/model [编号或名称]` | 查看或热切换当前 ACP 会话模型 |",
        "| `/preset [名称]` | 查看或切换 `/new` 默认预设（`claude`/`codex`/`agy`/`dsh` 等） |",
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
        assert!(session_matches_preset("grok-build", Some("grok")));
        assert!(session_matches_preset("/opt/bin/dsh-tui", Some("dsh")));

        assert!(!session_matches_preset("claude", Some("codex")));
        assert!(!session_matches_preset("agy", Some("claude")));
        assert!(!session_matches_preset("zsh", Some("claude")));
    }

    #[test]
    fn extract_transcript_delta_and_latest_assistant_work() {
        let before = vec![
            Entry::User { turn: 1, from: None, text: "first".into(), attachments: vec![], ts_ms: 1 },
            Entry::Assistant { turn: 1, text: "old reply".into(), attachments: vec![], ts_ms: 2 },
        ];
        let cursor = TranscriptCursor::from_entries(&before);
        let entries = vec![
            Entry::User { turn: 1, from: None, text: "first".into(), attachments: vec![], ts_ms: 1 },
            Entry::Assistant { turn: 1, text: "old reply".into(), attachments: vec![], ts_ms: 2 },
            Entry::User { turn: 2, from: None, text: "second".into(), attachments: vec![], ts_ms: 3 },
            Entry::ToolCall {
                turn: 2,
                id: "tc1".into(),
                title: "cargo test".into(),
                tool_kind: None,
                status: "running".into(),
                detail: None,
                attachments: vec![],
                ts_ms: 4,
            },
            Entry::Assistant { turn: 2, text: "## Done\nAll tests pass.".into(), attachments: vec![], ts_ms: 5 },
        ];
        let delta = extract_transcript_delta(&entries, &cursor);
        assert_eq!(delta.assistant_text, "## Done\nAll tests pass.");
        assert_eq!(delta.last_activity.as_deref(), Some("⚙️ 正在处理：cargo test"));
        assert_eq!(extract_latest_assistant_from_entries(&entries).as_deref(), Some("## Done\nAll tests pass."));
    }

    #[test]
    fn transcript_cursor_survives_cap_truncation_optimistic_prompts_and_tool_mutation() {
        // Baseline includes an optimistic User entry with a mismatched higher Terminal.turn (9)
        // and an in-progress ToolCall whose status will mutate to "completed".
        let before = vec![
            Entry::User { turn: 1, from: None, text: "turn 1".into(), attachments: vec![], ts_ms: 10 },
            Entry::Assistant { turn: 1, text: "reply 1".into(), attachments: vec![], ts_ms: 20 },
            Entry::ToolCall {
                turn: 1,
                id: "t1".into(),
                title: "read file".into(),
                tool_kind: None,
                status: "in_progress".into(),
                detail: None,
                attachments: vec![],
                ts_ms: 25,
            },
            Entry::User { turn: 9, from: None, text: "optimistic prompt".into(), attachments: vec![], ts_ms: 30 },
        ];
        let cursor = TranscriptCursor::from_entries(&before);

        // Simulate cap_entries dropping the earliest entries AND optimistic User being replaced by
        // disk User turn 2 AND ToolCall mutating in-place to "completed".
        let after = vec![
            Entry::ToolCall {
                turn: 1,
                id: "t1".into(),
                title: "read file".into(),
                tool_kind: None,
                status: "completed".into(),
                detail: Some("ok".into()),
                attachments: vec![],
                ts_ms: 25,
            },
            Entry::User { turn: 2, from: None, text: "optimistic prompt".into(), attachments: vec![], ts_ms: 31 },
            Entry::Assistant { turn: 2, text: "final answer after cap".into(), attachments: vec![], ts_ms: 40 },
        ];
        let delta = extract_transcript_delta(&after, &cursor);
        assert_eq!(delta.assistant_text, "final answer after cap");
        assert!(delta.has_deliverable());

        // Plan-only and Error-only deltas are also deliverable.
        let plan_only = vec![
            after[0].clone(),
            after[1].clone(),
            after[2].clone(),
            Entry::Plan { turn: 3, items: vec!["Step 1".into(), "Step 2".into()], ts_ms: 50 },
        ];
        let after_cursor = TranscriptCursor::from_entries(&after);
        let plan_delta = extract_transcript_delta(&plan_only, &after_cursor);
        assert!(plan_delta.assistant_text.is_empty());
        assert!(plan_delta.plan_text.as_deref().is_some_and(|p| p.contains("- Step 1")));
        assert!(plan_delta.has_deliverable());

        let err_only = vec![
            after[0].clone(),
            after[1].clone(),
            after[2].clone(),
            Entry::Error { turn: 3, message: "rate limited".into(), ts_ms: 60 },
        ];
        let err_delta = extract_transcript_delta(&err_only, &after_cursor);
        assert_eq!(err_delta.error_message.as_deref(), Some("rate limited"));
        assert!(err_delta.has_deliverable());
    }

    #[test]
    fn pty_watch_should_settle_avoids_premature_exit_and_90s_cutoff() {
        // 1. Actively working past 90s must NEVER settle.
        let long_working = PtyWatchProgress {
            reported: true,
            state_str: "working".into(),
            cur_turn: 1,
            before_turn: 1,
            saw_working: true,
            has_transcript_output: false,
            screen_changed: true,
            elapsed: Duration::from_secs(300),
            since_last_change: Duration::from_secs(30),
            since_non_working: None,
        };
        assert!(!pty_watch_should_settle(&long_working));

        // 2. Slow TTFT (reported CLI still idle at 3s after send) must NOT settle at 2s.
        let slow_ttft = PtyWatchProgress {
            reported: true,
            state_str: "idle".into(),
            cur_turn: 1,
            before_turn: 1,
            saw_working: false,
            has_transcript_output: false,
            screen_changed: false,
            elapsed: Duration::from_secs(3),
            since_last_change: Duration::from_secs(3),
            since_non_working: Some(Duration::from_secs(3)),
        };
        assert!(!pty_watch_should_settle(&slow_ttft));

        // 3. Turn incremented and settled for 1.6s -> settles cleanly.
        let turn_done = PtyWatchProgress {
            reported: true,
            state_str: "done".into(),
            cur_turn: 2,
            before_turn: 1,
            saw_working: true,
            has_transcript_output: true,
            screen_changed: true,
            elapsed: Duration::from_secs(12),
            since_last_change: Duration::from_millis(1600),
            since_non_working: Some(Duration::from_millis(1300)),
        };
        assert!(pty_watch_should_settle(&turn_done));

        // 4. Blocked state settles promptly once screen is quiet for 1.2s.
        let blocked = PtyWatchProgress {
            reported: true,
            state_str: "blocked".into(),
            cur_turn: 1,
            before_turn: 1,
            saw_working: true,
            has_transcript_output: false,
            screen_changed: true,
            elapsed: Duration::from_secs(5),
            since_last_change: Duration::from_millis(1300),
            since_non_working: Some(Duration::from_millis(1300)),
        };
        assert!(pty_watch_should_settle(&blocked));

        // 5. Unreported CLI waits 4s after screen output (not 2s).
        let plain_still_streaming = PtyWatchProgress {
            reported: false,
            state_str: "idle".into(),
            cur_turn: 0,
            before_turn: 0,
            saw_working: false,
            has_transcript_output: false,
            screen_changed: true,
            elapsed: Duration::from_secs(6),
            since_last_change: Duration::from_secs(2),
            since_non_working: Some(Duration::from_secs(6)),
        };
        assert!(!pty_watch_should_settle(&plain_still_streaming));
        let mut plain_done = plain_still_streaming;
        plain_done.since_last_change = Duration::from_secs(4);
        assert!(pty_watch_should_settle(&plain_done));
    }

    #[test]
    fn parse_new_agent_args_supports_paths_flags_quotes_and_prompts() {
        // 1. Bare leading absolute path + prompt
        let p1 = parse_new_agent_args("/home/dev/myrepo 帮我排查构建失败");
        assert_eq!(p1.path, Some(NewAgentPath::RawPath("/home/dev/myrepo".into())));
        assert_eq!(p1.prompt, "帮我排查构建失败");

        // 2. Quoted path with spaces + #cli + --name
        let p2 = parse_new_agent_args("#cli \"/home/dev/my app\" --name worker1 #codex 检查单测");
        assert_eq!(p2.is_cli, Some(true));
        assert_eq!(p2.preset.as_deref(), Some("codex"));
        assert_eq!(p2.name.as_deref(), Some("worker1"));
        assert_eq!(p2.path, Some(NewAgentPath::RawPath("/home/dev/my app".into())));
        assert_eq!(p2.prompt, "检查单测");

        // 3. Explicit --cwd / path= flag anywhere (even after prompt)
        let p3 = parse_new_agent_args("重构登录模块 --cwd ~/work/auth");
        assert_eq!(p3.path, Some(NewAgentPath::RawPath("~/work/auth".into())));
        assert_eq!(p3.prompt, "重构登录模块");

        // 4. Bare path inside prompt text is NOT stolen as cwd
        let p4 = parse_new_agent_args("帮我查看 /etc/hosts 配置");
        assert_eq!(p4.path, None);
        assert_eq!(p4.prompt, "帮我查看 /etc/hosts 配置");

        // 5. Workspace index @2 + Windows drive path
        let p5 = parse_new_agent_args("@2 运行测试");
        assert_eq!(p5.path, Some(NewAgentPath::WorkspaceIndex(2)));
        assert_eq!(p5.prompt, "运行测试");

        let p6 = parse_new_agent_args(r"C:\Work\proj");
        assert_eq!(p6.path, Some(NewAgentPath::RawPath(r"C:\Work\proj".into())));
        assert_eq!(p6.prompt, "");
    }

    #[test]
    fn render_agents_markdown_shows_id_completed_tasks_and_status() {
        let entries = vec![
            Entry::User { turn: 1, from: None, text: "初始化项目骨架".into(), attachments: vec![], ts_ms: 1 },
            Entry::Assistant { turn: 1, text: "done".into(), attachments: vec![], ts_ms: 2 },
            Entry::User { turn: 2, from: None, text: "修复登录鉴权超时".into(), attachments: vec![], ts_ms: 3 },
            Entry::Assistant { turn: 2, text: "done".into(), attachments: vec![], ts_ms: 4 },
            Entry::User {
                turn: 3, from: None, text: "正在运行全量回归测试".into(), attachments: vec![], ts_ms: 5
            },
        ];
        let tasks = extract_completed_tasks_from_entries(&entries, 2, "working");
        assert_eq!(tasks, vec!["初始化项目骨架", "修复登录鉴权超时"]);

        let sessions = vec![SessionEntry {
            address: "a1".into(),
            name: Some("backend".into()),
            is_pty: false,
            cwd: "/home/dev/herdr2".into(),
            status: "working".into(),
            status_detail: Some("running cargo test".into()),
            preset_or_prog: "claude".into(),
            completed_turns: 2,
            completed_tasks: tasks,
            summary: None,
            is_live: true,
        }];
        let md = render_agents_markdown(&sessions, Some("a1"), false);
        assert!(md.contains("`a1` (backend)"));
        assert!(md.contains("✅ 当前对话"));
        assert!(md.contains("🔄 执行中（running cargo test）"));
        assert!(md.contains("共 2 轮 · 「初始化项目骨架」、「修复登录鉴权超时」"));
        assert!(md.contains("/home/dev/herdr2"));
    }
}
