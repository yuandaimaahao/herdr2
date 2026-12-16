#[allow(unused_imports)]
use super::*;

pub(super) static NEXT_APPROVAL_ID: AtomicU64 = AtomicU64::new(1);
pub(super) static NEXT_ASK_ID: AtomicU64 = AtomicU64::new(1);
pub(super) static NEXT_PTY_WATCH_ID: AtomicU64 = AtomicU64::new(1);
/// Monotonic sequence for ACP `ActiveTurn`s so in-flight stream work (`start_stream` awaits,
/// transcript jobs) can detect that its turn was displaced by a newer message and seal the
/// orphaned card instead of attaching it to the wrong turn.
pub(super) static NEXT_ACP_TURN_SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) const STREAM_THROTTLE: Duration = Duration::from_millis(650);
pub(super) const PTY_MAX_ANCHORS: usize = 6;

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

pub(super) struct ActiveTurn {
    pub(super) account_id: String,
    pub(super) peer_id: String,
    pub(super) target_addr: String,
    #[allow(dead_code)]
    pub(super) started_turn: u64,
    /// Monotonic id (from [`NEXT_ACP_TURN_SEQ`]) identifying this turn across replacements.
    pub(super) turn_seq: u64,
    pub(super) started_at: Instant,
    pub(super) last_stream_at: Instant,
    pub(super) last_heartbeat_at: Instant,
    pub(super) accumulated_text: String,
    pub(super) last_activity: Option<String>,
    /// The last decorated body successfully pushed to `stream`, so a displaced/finalizing turn
    /// can seal its card with everything already shown instead of wiping rendered reply text.
    pub(super) last_rendered: String,
    pub(super) stream: Option<Arc<tokio::sync::Mutex<Box<dyn StreamSession>>>>,
    pub(super) stream_started: bool,
    pub(super) finalized: bool,
}

pub(super) struct PendingApprovalEntry {
    pub(super) approval_id: u64,
    pub(super) account_id: String,
    pub(super) peer_id: String,
    pub(super) target_addr: String,
    #[allow(dead_code)]
    pub(super) request_id: String,
    pub(super) prompt: ApprovalPrompt,
    pub(super) card: Option<SentCardHandle>,
    pub(super) created_at: Instant,
}

pub(super) struct PendingAskEntry {
    pub(super) ask_id: u64,
    pub(super) account_id: String,
    pub(super) peer_id: String,
    pub(super) target_addr: String,
    #[allow(dead_code)]
    pub(super) request_id: String,
    pub(super) prompt: AskPrompt,
    pub(super) card: Option<SentCardHandle>,
    pub(super) created_at: Instant,
}

pub(super) struct PtyWatchEntry {
    pub(super) watch_id: u64,
    pub(super) cancel: Arc<AtomicBool>,
}

/// Anchor cursor over non-User transcript entries so incremental extraction survives
/// `cap_entries` truncation, `merge_sent_prompts` optimistic User insertions, `Terminal.turn`
/// mismatches, and in-place `ToolCall` status updates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TranscriptCursor {
    pub(super) non_user_len: usize,
    pub(super) disk_turn: u64,
    pub(super) last_ts_ms: u64,
    pub(super) tail_anchors: Vec<u64>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct PtyDeliveryCursor {
    pub(super) transcript: TranscriptCursor,
    pub(super) last_screen: String,
    pub(super) last_terminal_turn: u64,
    pub(super) last_blocked_sig: Option<String>,
}

pub(super) struct BridgeState {
    /// Active IM-initiated ACP turns keyed by `(account_id, target_addr)`.
    pub(super) turns: HashMap<(String, String), ActiveTurn>,
    /// Active IM-initiated PTY reply watchers keyed by `(account_id, target_addr)`.
    pub(super) pty_watchers: HashMap<(String, String), PtyWatchEntry>,
    /// Last successfully delivered PTY transcript/screen cursor keyed by `(account_id, target_addr)`.
    pub(super) pty_cursors: HashMap<(String, String), PtyDeliveryCursor>,
    /// Pending approval cards keyed by `approval_id`.
    pub(super) approvals: HashMap<u64, PendingApprovalEntry>,
    /// Pending ask cards keyed by `ask_id`.
    pub(super) asks: HashMap<u64, PendingAskEntry>,
    /// Deduplicate already-notified `(account_id, request_id)` pairs.
    pub(super) notified_requests: HashMap<(String, String), Instant>,
    /// Cached `(agent_type, model, effort)` per target address (populated from remote `agent.read`
    /// `session_meta` so mirrored remote sessions like `ubuntu-wsl/t*` retain live model/effort).
    pub(super) meta_cache: HashMap<String, ResolvedSessionMeta>,
}

/// Where a `ConversationBridge` gets its sessions and speaks its RPCs: the
/// in-process core (every unit test, and `h2` running its own IM account),
/// or the shared [`herdr_proto::mux::CoreMux`] multi-endpoint engine
/// (`h2 im-daemon`: local + WSL + SSH lines through one client).
pub enum BridgeBackend {
    InProc(Arc<Core>),
    Mux {
        mux: Arc<herdr_proto::mux::CoreMux>,
        config_path: std::path::PathBuf,
        state_path: std::path::PathBuf,
        live_cache: Arc<std::sync::Mutex<herdr_proto::events::EventLines>>,
    },
}

pub struct ConversationBridge {
    pub(super) backend: BridgeBackend,
    pub(super) host: Arc<dyn BridgeHost>,
    pub(super) state: Mutex<BridgeState>,
}

impl ConversationBridge {
    /// The in-process core, when this bridge runs attached to one. Mux-mode
    /// bridges speak RPCs and read the live event cache instead.
    pub(super) fn inproc_core(&self) -> Option<&Arc<Core>> {
        match &self.backend {
            BridgeBackend::InProc(core) => Some(core),
            BridgeBackend::Mux { .. } => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct SessionEntry {
    pub(super) address: String,
    pub(super) name: Option<String>,
    pub(super) is_pty: bool,
    pub(super) cwd: String,
    pub(super) status: String,
    pub(super) status_detail: Option<String>,
    pub(super) preset_or_prog: String,
    pub(super) agent_type: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) completed_turns: u64,
    pub(super) completed_tasks: Vec<String>,
    pub(super) summary: Option<String>,
    pub(super) is_live: bool,
    pub(super) is_trashed: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct PtyReplyBaseline {
    pub(super) before_screen: String,
    pub(super) before_cursor: TranscriptCursor,
    pub(super) before_user_count: usize,
    pub(super) before_terminal_turn: u64,
    pub(super) was_working_at_send: bool,
    pub(super) sent_started: Option<bool>,
    pub(super) sent_prompt: String,
    pub(super) cwd: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PtyTranscriptDelta {
    pub(super) assistant_text: String,
    pub(super) plan_text: Option<String>,
    pub(super) question_text: Option<String>,
    pub(super) last_activity: Option<String>,
    pub(super) error_message: Option<String>,
    pub(super) awaiting_post_tool: bool,
}

impl PtyTranscriptDelta {
    pub(super) fn has_deliverable(&self) -> bool {
        !self.assistant_text.trim().is_empty()
            || self.plan_text.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self.question_text.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self.error_message.as_deref().is_some_and(|s| !s.trim().is_empty())
    }
}

#[derive(Clone, Debug)]
pub(super) struct PtyWatchProgress {
    pub(super) reported: bool,
    pub(super) state_str: String,
    pub(super) cur_turn: u64,
    pub(super) before_turn: u64,
    pub(super) saw_working: bool,
    pub(super) has_transcript_output: bool,
    pub(super) screen_changed: bool,
    pub(super) elapsed: Duration,
    pub(super) since_last_change: Duration,
    pub(super) since_non_working: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum NewAgentPath {
    WorkspaceIndex(usize),
    RawPath(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ParsedNewAgentArgs {
    pub(super) path: Option<NewAgentPath>,
    pub(super) preset: Option<String>,
    pub(super) is_cli: Option<bool>,
    pub(super) name: Option<String>,
    pub(super) prompt: String,
}

pub(super) fn split_first_token(raw: &str) -> (&str, &str) {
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
pub(super) fn split_shell_tokens(raw: &str) -> Vec<String> {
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

pub(super) fn looks_like_explicit_path(tok: &str) -> bool {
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

pub(super) fn parse_new_agent_args(raw: &str) -> ParsedNewAgentArgs {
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

pub(super) fn entry_fingerprint(entry: &Entry) -> Option<u64> {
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
    pub(super) fn from_entries(entries: &[Entry]) -> Self {
        let mut fps: Vec<u64> = Vec::new();
        let mut disk_turn = 0u64;
        let mut last_ts_ms = 0u64;
        for e in entries {
            if let Some(fp) = entry_fingerprint(e) {
                fps.push(fp);
                if let Some(t) = e.turn() {
                    disk_turn = disk_turn.max(t);
                }
                last_ts_ms = last_ts_ms.max(e.ts_ms());
            }
        }
        let non_user_len = fps.len();
        let tail_start = non_user_len.saturating_sub(PTY_MAX_ANCHORS);
        Self { non_user_len, disk_turn, last_ts_ms, tail_anchors: fps[tail_start..].to_vec() }
    }
}

pub(super) fn resolve_im_cli_argv(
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

pub(super) fn append_im_cli_model_effort(argv: &mut Vec<String>, model: Option<&str>, effort: Option<&str>) {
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
            crate::pty_adapters::PtyCliKind::Claude
            | crate::pty_adapters::PtyCliKind::Codebuddy
            | crate::pty_adapters::PtyCliKind::Agy
                if !argv.iter().any(|a| a == "--effort" || a.starts_with("--effort=")) =>
            {
                argv.push("--effort".into());
                argv.push(eff.to_string());
            }
            crate::pty_adapters::PtyCliKind::Codex if !argv.iter().any(|a| a.contains("model_reasoning_effort")) => {
                argv.push("-c".into());
                argv.push(format!("model_reasoning_effort={eff}"));
            }
            _ => {}
        }
    }
}

pub(super) fn canonical_im_preset(raw: &str) -> String {
    crate::providers::canonical_im_preset_key(raw)
}

pub(super) fn session_matches_preset(session_preset_or_prog: &str, desired_preset: Option<&str>) -> bool {
    let Some(want) = desired_preset.map(canonical_im_preset).filter(|s| !s.is_empty()) else {
        return true;
    };
    canonical_im_preset(session_preset_or_prog) == want
}

pub(super) fn parse_target_kind(addr: &str) -> Option<(Option<&str>, TargetKey)> {
    match addr.rsplit_once('/') {
        Some((machine, local)) if !machine.is_empty() => TargetKey::parse(local).map(|k| (Some(machine), k)),
        _ => TargetKey::parse(addr).map(|k| (None, k)),
    }
}

pub(super) fn address_matches_machine(addr: &str, machine: Option<&str>) -> bool {
    match machine.map(str::trim).filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("local")) {
        Some(m) => addr.split_once('/').is_some_and(|(prefix, _)| prefix == m),
        None => !addr.contains('/'),
    }
}

pub(super) fn run_git_diff(cwd: &str) -> (String, String) {
    let stat = crate::platform::bg_command("git")
        .args(["diff", "--stat"])
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let patch = crate::platform::bg_command("git")
        .args(["diff"])
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    (stat, patch)
}

pub(super) fn truncate_chars(s: &str, max_chars: usize) -> String {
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
        "| `/agents`（`/sessions`、`/ls`） | 查看当前在线 Agent 的 ID、类型、模型、思考强度、状态与路径 |",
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
