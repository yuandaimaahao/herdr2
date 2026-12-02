//! Persistent IM Bot configuration (`~/.config/herdr2/im.json`), 0600 secret storage
//! (`<state>/secrets/im.json`), runtime state (`<state>/im/state.json`), and diagnostics log.

use crate::paths::{Paths, write_atomic};
use crate::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

pub const MAX_ACCOUNTS_PER_PLATFORM: usize = 10;
const MAX_DIAGNOSTICS_BYTES: u64 = 512 * 1024;

#[derive(Clone, Debug)]
pub struct ImPaths {
    pub config_file: PathBuf,
    pub secrets_dir: PathBuf,
    pub secrets_file: PathBuf,
    pub state_dir: PathBuf,
    pub state_file: PathBuf,
    pub diagnostics_file: PathBuf,
    pub media_dir: PathBuf,
}

impl ImPaths {
    pub fn from_paths(paths: &Paths) -> Self {
        let config_dir = paths.config.parent().unwrap_or_else(|| Path::new("."));
        let config_file = std::env::var_os("H2_IM_CONFIG")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| config_dir.join("im.json"));
        let secrets_dir = paths.state.join("secrets");
        let state_dir = paths.state.join("im");
        Self {
            config_file,
            secrets_file: secrets_dir.join("im.json"),
            secrets_dir,
            state_file: state_dir.join("state.json"),
            diagnostics_file: state_dir.join("diagnostics.log"),
            media_dir: state_dir.join("media"),
            state_dir,
        }
    }

    pub fn ensure_dirs(&self) -> io::Result<()> {
        if let Some(parent) = self.config_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::platform::private_dir(&self.secrets_dir)?;
        std::fs::create_dir_all(&self.state_dir)?;
        std::fs::create_dir_all(&self.media_dir)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ImPlatformKind {
    Feishu,
    Wechat,
    Qq,
    Telegram,
}

impl ImPlatformKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Feishu => "feishu",
            Self::Wechat => "wechat",
            Self::Qq => "qq",
            Self::Telegram => "telegram",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Feishu => "飞书 / Lark",
            Self::Wechat => "微信 (ClawBot)",
            Self::Qq => "QQ Bot",
            Self::Telegram => "Telegram",
        }
    }

    pub fn default_max_chars(self) -> usize {
        match self {
            Self::Feishu => 3500,
            Self::Wechat => 2000,
            Self::Qq => 2000,
            Self::Telegram => 4000,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "feishu" | "lark" => Some(Self::Feishu),
            "wechat" | "weixin" | "wx" => Some(Self::Wechat),
            "qq" | "qqbot" => Some(Self::Qq),
            "telegram" | "tg" => Some(Self::Telegram),
            _ => None,
        }
    }
}

fn default_version() -> u32 {
    1
}
fn default_true() -> bool {
    true
}
fn default_digest_interval() -> u64 {
    300
}
fn default_approval_timeout() -> u64 {
    600
}
fn default_feishu_domain() -> String {
    "feishu".into()
}
fn default_executor() -> String {
    "acp".into()
}
fn default_cli_output_mode() -> String {
    "auto".into()
}
fn default_wechat_base_url() -> String {
    "https://ilinkai.weixin.qq.com".into()
}
fn default_telegram_api_base() -> String {
    "https://api.telegram.org".into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImAccountConfig {
    pub id: String,
    pub platform: ImPlatformKind,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Authorized sender IDs. Empty list = first private-chat sender auto-binds.
    #[serde(default)]
    pub allow_from: Vec<String>,
    /// Default false: prevent arbitrary unknown group chats from taking control.
    #[serde(default)]
    pub group_auto_approve: bool,
    /// Default execution plane for `/new` and auto-spawn: `"acp"` (headless structured ACP)
    /// or `"cli"` (interactive PTY CLI agent).
    #[serde(default = "default_executor")]
    pub default_executor: String,
    /// Output formatting mode for CLI (PTY) sessions:
    /// `"auto"` (structured transcript first, fallback to cleaned diff & smart format),
    /// `"transcript"` (prefer structured CLI transcript),
    /// `"clean"` (skip transcript, use cleaned incremental terminal output),
    /// or `"raw"` (raw terminal tail inside a code fence).
    #[serde(default = "default_cli_output_mode")]
    pub cli_output_mode: String,
    /// Default ACP/CLI preset for `/new` (e.g. "claude", "codex", "agy", "dsh").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_preset: Option<String>,
    /// Optional target machine name/id where `/new` spawns ACP agents (`None` = local core).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_machine: Option<String>,
    /// Default workspace directory for `/new`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_cwd: Option<String>,
    /// Optional default model override for newly created ACP sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Optional default reasoning effort override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    /// Stream replies incrementally when supported by platform.
    #[serde(default = "default_true")]
    pub stream_reply: bool,
    /// Show live tool/thinking activity line inside streaming bubbles/cards (default false).
    #[serde(default)]
    pub show_activity: bool,
    /// Append workspace git file-change summary at turn end (default true).
    #[serde(default = "default_true")]
    pub changes_digest: bool,
    /// Inject new messages via `--steer` when the agent is busy instead of queueing in inbox.
    #[serde(default)]
    pub steer_mode: bool,
    /// Push permission & ask_user prompts to IM even when the turn started on desktop.
    #[serde(default)]
    pub always_notify_ask: bool,
    /// Override max characters per outbound IM message chunk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_message_chars: Option<usize>,
    /// Heartbeat digest interval in seconds during long-running turns (0 = disabled).
    #[serde(default = "default_digest_interval")]
    pub digest_interval_sec: u64,
    /// Pending approval timeout in seconds.
    #[serde(default = "default_approval_timeout")]
    pub approval_timeout_sec: u64,

    // --- Platform-specific non-secret settings ---
    /// Feishu / QQ App ID.
    #[serde(default)]
    pub app_id: String,
    /// Feishu domain: `"feishu"` or `"lark"`.
    #[serde(default = "default_feishu_domain")]
    pub domain: String,
    /// Feishu: sync slash commands menu on connect.
    #[serde(default = "default_true")]
    pub sync_slash_commands: bool,
    /// WeChat iLink base URL.
    #[serde(default = "default_wechat_base_url")]
    pub base_url: String,
    /// WeChat iLink bot account ID (`ilink_bot_id`).
    #[serde(default)]
    pub wechat_account_id: String,
    /// WeChat iLink bound user ID (`ilink_user_id`).
    #[serde(default)]
    pub wechat_user_id: String,
    /// QQ Bot: enable Markdown messages (`msg_type = 2`), auto-falls back to plain on 50056.
    #[serde(default = "default_true")]
    pub markdown_support: bool,
    /// QQ Bot: require `@bot` mention in group chats.
    #[serde(default = "default_true")]
    pub require_mention_in_group: bool,
    /// Telegram HTTP/HTTPS/SOCKS proxy URL (e.g. `http://127.0.0.1:7890`).
    #[serde(default)]
    pub proxy: String,
    /// Telegram Bot API base URL.
    #[serde(default = "default_telegram_api_base")]
    pub api_base: String,
}

impl ImAccountConfig {
    pub fn new(id: String, platform: ImPlatformKind, name: Option<String>) -> Self {
        let display = name.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| platform.display_name().to_string());
        Self {
            id,
            platform,
            name: display,
            enabled: true,
            allow_from: Vec::new(),
            group_auto_approve: false,
            default_executor: default_executor(),
            cli_output_mode: default_cli_output_mode(),
            default_preset: None,
            default_machine: None,
            default_cwd: None,
            default_model: None,
            default_effort: None,
            stream_reply: true,
            show_activity: false,
            changes_digest: true,
            steer_mode: false,
            always_notify_ask: false,
            max_message_chars: None,
            digest_interval_sec: default_digest_interval(),
            approval_timeout_sec: default_approval_timeout(),
            app_id: String::new(),
            domain: default_feishu_domain(),
            sync_slash_commands: true,
            base_url: default_wechat_base_url(),
            wechat_account_id: String::new(),
            wechat_user_id: String::new(),
            markdown_support: true,
            require_mention_in_group: true,
            proxy: String::new(),
            api_base: default_telegram_api_base(),
        }
    }

    pub fn effective_max_chars(&self) -> usize {
        self.max_message_chars.filter(|&n| n >= 200).unwrap_or_else(|| self.platform.default_max_chars())
    }

    pub fn is_cli_mode(&self) -> bool {
        self.default_executor.trim().eq_ignore_ascii_case("cli")
    }

    pub fn effective_cli_output_mode(&self) -> &'static str {
        match self.cli_output_mode.trim().to_ascii_lowercase().as_str() {
            "transcript" => "transcript",
            "clean" => "clean",
            "raw" => "raw",
            _ => "auto",
        }
    }
}

/// Persisted config file (`~/.config/herdr2/im.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub accounts: Vec<ImAccountConfig>,
    /// Extra workspace paths registered via `/addworkspace` or UI.
    #[serde(default)]
    pub workspaces: Vec<String>,
}

impl Default for ImConfig {
    fn default() -> Self {
        Self { version: 1, accounts: Vec::new(), workspaces: Vec::new() }
    }
}

/// Sensitive credentials stored in `0600` `<state>/secrets/im.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImAccountSecret {
    /// Feishu / QQ App Secret.
    #[serde(default)]
    pub app_secret: String,
    /// Telegram Bot Token or WeChat iLink `bot_token`.
    #[serde(default)]
    pub bot_token: String,
}

impl ImAccountSecret {
    pub fn has_secret_for(&self, platform: ImPlatformKind) -> bool {
        match platform {
            ImPlatformKind::Feishu | ImPlatformKind::Qq => !self.app_secret.trim().is_empty(),
            ImPlatformKind::Telegram | ImPlatformKind::Wechat => !self.bot_token.trim().is_empty(),
        }
    }

    pub fn masked_preview(&self, platform: ImPlatformKind) -> String {
        let raw = match platform {
            ImPlatformKind::Feishu | ImPlatformKind::Qq => self.app_secret.trim(),
            ImPlatformKind::Telegram | ImPlatformKind::Wechat => self.bot_token.trim(),
        };
        mask_secret(raw)
    }
}

pub fn mask_secret(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 8 {
        return "••••".into();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••{tail}")
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImSecretsStore {
    #[serde(default)]
    pub accounts: BTreeMap<String, ImAccountSecret>,
}

/// Persisted volatile runtime state (`<state>/im/state.json`), surviving daemon restarts.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountRuntimeState {
    /// Active Herdr2 target address (`a1`, `t2`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_target: Option<String>,
    /// Last authorized peer ID (chat_id / user_openid / from_user_id) for proactive notifications.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_peer_id: Option<String>,
    /// Per-peer active target binding (allows multiple chats/groups to talk to different sessions).
    #[serde(default)]
    pub peer_targets: BTreeMap<String, String>,
    /// Peers whose active target was explicitly pinned via `/use` or `/new #<preset>` override.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub pinned_peers: BTreeSet<String>,
    /// WeChat iLink sync buffer cursor.
    #[serde(default)]
    pub wechat_sync_buf: String,
    /// WeChat iLink peer -> latest `context_token`.
    #[serde(default)]
    pub wechat_context_tokens: BTreeMap<String, String>,
    /// Telegram `getUpdates` offset.
    #[serde(default)]
    pub telegram_offset: i64,
    /// QQ Bot WS session ID for RESUME.
    #[serde(default)]
    pub qq_session_id: String,
    /// QQ Bot WS last sequence number for RESUME.
    #[serde(default)]
    pub qq_seq: Option<u64>,
    /// Feishu registered slash command IDs (`command -> command_id`).
    #[serde(default)]
    pub feishu_slash_command_ids: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImRuntimeStateStore {
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountRuntimeState>,
}

pub fn load_config(paths: &ImPaths) -> Result<ImConfig, RpcError> {
    if !paths.config_file.exists() {
        return Ok(ImConfig::default());
    }
    let raw = std::fs::read_to_string(&paths.config_file)
        .map_err(|e| RpcError::internal(format!("cannot read {}: {e}", paths.config_file.display())))?;
    if raw.trim().is_empty() {
        return Ok(ImConfig::default());
    }
    serde_json::from_str(&raw)
        .map_err(|e| RpcError::new("config", format!("invalid {}: {e}", paths.config_file.display()), ""))
}

pub fn save_config(paths: &ImPaths, cfg: &ImConfig) -> Result<(), RpcError> {
    paths.ensure_dirs().map_err(|e| RpcError::internal(format!("cannot prepare im dirs: {e}")))?;
    let bytes = serde_json::to_vec_pretty(cfg).map_err(|e| RpcError::internal(e.to_string()))?;
    write_atomic(&paths.config_file, &bytes)
        .map_err(|e| RpcError::internal(format!("cannot write {}: {e}", paths.config_file.display())))
}

pub fn load_secrets(paths: &ImPaths) -> ImSecretsStore {
    let Ok(raw) = std::fs::read_to_string(&paths.secrets_file) else {
        return ImSecretsStore::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_secrets(paths: &ImPaths, store: &ImSecretsStore) -> Result<(), RpcError> {
    paths.ensure_dirs().map_err(|e| RpcError::internal(format!("cannot prepare im secrets dir: {e}")))?;
    let bytes = serde_json::to_vec_pretty(store).map_err(|e| RpcError::internal(e.to_string()))?;
    write_atomic(&paths.secrets_file, &bytes)
        .map_err(|e| RpcError::internal(format!("cannot write {}: {e}", paths.secrets_file.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&paths.secrets_file, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn load_runtime_state(paths: &ImPaths) -> ImRuntimeStateStore {
    let Ok(raw) = std::fs::read_to_string(&paths.state_file) else {
        return ImRuntimeStateStore::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_runtime_state(paths: &ImPaths, store: &ImRuntimeStateStore) {
    if paths.ensure_dirs().is_err() {
        return;
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(store) {
        let _ = write_atomic(&paths.state_file, &bytes);
    }
}

/// Appends one timestamped diagnostic line to `<state>/im/diagnostics.log` with automatic truncation.
pub fn append_diagnostic(paths: &ImPaths, account_id: &str, level: &str, message: &str) {
    let _ = paths.ensure_dirs();
    if let Ok(meta) = std::fs::metadata(&paths.diagnostics_file)
        && meta.len() > MAX_DIAGNOSTICS_BYTES
        && let Ok(existing) = std::fs::read_to_string(&paths.diagnostics_file)
    {
        let keep_from = existing.len() / 2;
        let slice = existing[keep_from..].find('\n').map_or("", |i| &existing[keep_from + i + 1..]);
        let _ = std::fs::write(&paths.diagnostics_file, slice);
    }
    let ts = crate::runtime::now_ms();
    let sanitized = message.replace(['\r', '\n'], " ");
    let line = format!("[{ts}] [{level}] [{account_id}] {sanitized}\n");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&paths.diagnostics_file) {
        let _ = f.write_all(line.as_bytes());
    }
}

pub fn read_diagnostics(paths: &ImPaths, max_lines: usize) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(&paths.diagnostics_file) else {
        return Vec::new();
    };
    let lines: Vec<String> = raw.lines().map(String::from).collect();
    let limit = max_lines.clamp(1, 500);
    if lines.len() <= limit {
        lines
    } else {
        lines[lines.len() - limit..].to_vec()
    }
}

/// Generates a unique instance ID for a newly added account (e.g. `feishu`, `feishu_2`, `feishu_3`).
pub fn allocate_account_id(existing: &[ImAccountConfig], platform: ImPlatformKind) -> Result<String, RpcError> {
    let count = existing.iter().filter(|a| a.platform == platform).count();
    if count >= MAX_ACCOUNTS_PER_PLATFORM {
        return Err(RpcError::invalid_params(format!(
            "platform {} already has the maximum of {MAX_ACCOUNTS_PER_PLATFORM} accounts",
            platform.as_str()
        )));
    }
    let base = platform.as_str();
    if !existing.iter().any(|a| a.id == base) {
        return Ok(base.to_string());
    }
    for n in 2..=99 {
        let candidate = format!("{base}_{n}");
        if !existing.iter().any(|a| a.id == candidate) {
            return Ok(candidate);
        }
    }
    Err(RpcError::internal("failed to allocate IM account id"))
}

pub fn is_configured(cfg: &ImAccountConfig, secret: &ImAccountSecret) -> bool {
    match cfg.platform {
        ImPlatformKind::Feishu | ImPlatformKind::Qq => {
            !cfg.app_id.trim().is_empty() && !secret.app_secret.trim().is_empty()
        }
        ImPlatformKind::Telegram => secret.bot_token.trim().contains(':'),
        ImPlatformKind::Wechat => !secret.bot_token.trim().is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_account_id_increments_cleanly() {
        let mut list = Vec::new();
        let id1 = allocate_account_id(&list, ImPlatformKind::Feishu).unwrap();
        assert_eq!(id1, "feishu");
        list.push(ImAccountConfig::new(id1, ImPlatformKind::Feishu, None));
        let id2 = allocate_account_id(&list, ImPlatformKind::Feishu).unwrap();
        assert_eq!(id2, "feishu_2");
    }

    #[test]
    fn mask_secret_hides_middle() {
        assert_eq!(mask_secret(""), "");
        assert_eq!(mask_secret("short"), "••••");
        assert_eq!(mask_secret("123456:ABCDEFGH9876"), "1234••••9876");
    }
}
