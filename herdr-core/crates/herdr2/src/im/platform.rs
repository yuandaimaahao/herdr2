//! Unified IM platform abstractions, inbound events, interactive cards, streaming sessions,
//! and QR login state shared across Feishu, WeChat, QQ, and Telegram gateways.

use crate::im::config::{ImAccountConfig, ImPlatformKind};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type StatusCallback = std::sync::Arc<dyn Fn(ConnectionStatus, Option<String>, Option<BotIdentity>) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionStatus {
    Idle,
    Starting,
    Online,
    Reconnecting,
    Offline,
    Error,
}

impl ConnectionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Starting => "starting",
            Self::Online => "online",
            Self::Reconnecting => "reconnecting",
            Self::Offline => "offline",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCapabilities {
    pub supports_group: bool,
    pub supports_media: bool,
    pub supports_typing: bool,
    pub supports_streaming: bool,
    pub supports_buttons: bool,
    pub supports_qr_login: bool,
    pub max_message_chars: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BotIdentity {
    pub account_id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoginState {
    /// `idle` | `starting` | `qr` | `scanned` | `confirmed` | `done` | `error`
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_url: Option<String>,
    /// `data:image/svg+xml;base64,...` ready for GPUI `image()` rendering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_svg_data_url: Option<String>,
    /// Unicode half-block QR art for terminal `h2 im login`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl LoginState {
    pub fn idle() -> Self {
        Self { phase: "idle".into(), ..Default::default() }
    }
}

#[derive(Clone, Debug)]
pub struct InboundAttachment {
    /// `"image"` or `"file"`
    pub kind: String,
    pub name: String,
    pub mime_type: Option<String>,
    pub local_path: PathBuf,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct InboundMessage {
    pub account_id: String,
    /// Reply destination (chat_id on Feishu/Telegram, user/group openid on QQ, from_user_id on WeChat).
    pub peer_id: String,
    /// Authenticated sender identity for allowlist checks.
    pub sender_id: String,
    pub sender_name: Option<String>,
    pub is_group: bool,
    pub message_id: String,
    pub thread_id: Option<String>,
    pub text: String,
    pub attachments: Vec<InboundAttachment>,
}

#[derive(Clone, Debug)]
pub enum InboundActionKind {
    Approve { approval_id: u64, approve: bool },
    AskAnswer { ask_id: u64, option_index: usize },
    Command { text: String },
}

#[derive(Clone, Debug)]
pub struct InboundAction {
    pub account_id: String,
    pub peer_id: String,
    pub sender_id: String,
    pub sender_name: Option<String>,
    pub message_id: Option<String>,
    pub kind: InboundActionKind,
}

#[derive(Clone, Debug)]
pub enum InboundEvent {
    Message(InboundMessage),
    Action(InboundAction),
}

#[derive(Clone, Debug, Default)]
pub struct SendOpts {
    pub reply_to: Option<String>,
    pub thread_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ApprovalPrompt {
    pub approval_id: u64,
    pub target_label: String,
    pub title: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AskPromptOption {
    pub index: usize,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AskPrompt {
    pub ask_id: u64,
    pub target_label: String,
    pub question: String,
    pub options: Vec<AskPromptOption>,
}

#[derive(Clone, Debug)]
pub struct AgentListItem {
    pub index: usize,
    pub address: String,
    pub name: Option<String>,
    pub is_pty: bool,
    pub preset_or_prog: String,
    pub agent_type: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub cwd: String,
    pub status_state: String,
    pub status_detail: Option<String>,
    pub completed_turns: u64,
    pub completed_tasks: Vec<String>,
    pub summary: Option<String>,
    pub is_active: bool,
    pub is_live: bool,
    pub is_trashed: bool,
}

#[derive(Clone, Debug)]
pub struct SentCardHandle {
    pub message_id: String,
    pub card_id: Option<String>,
}

/// Platform-specific active streaming reply handle (Feishu CardKit, QQ stream_messages, Telegram editMessageText).
pub trait StreamSession: Send + Sync {
    fn update<'a>(&'a self, full_text: &'a str) -> BoxFuture<'a, Result<(), String>>;
    fn finish<'a>(&'a self, final_text: &'a str) -> BoxFuture<'a, Result<(), String>>;
    fn abort<'a>(&'a self, reason: &'a str) -> BoxFuture<'a, ()>;
}

/// Unified async interface implemented by every IM gateway (Feishu, WeChat, QQ, Telegram).
pub trait PlatformGateway: Send + Sync {
    fn kind(&self) -> ImPlatformKind;
    fn capabilities(&self) -> PlatformCapabilities;
    fn send_text<'a>(
        &'a self,
        peer_id: &'a str,
        text: &'a str,
        opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<String>, String>>;
    fn send_typing<'a>(&'a self, peer_id: &'a str, active: bool) -> BoxFuture<'a, ()>;
    fn send_media<'a>(
        &'a self,
        peer_id: &'a str,
        path: &'a Path,
        caption: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>>;

    /// Starts an incremental streaming reply when supported and enabled. Returns `None` to fall back to final `send_text`.
    fn start_stream<'a>(
        &'a self,
        _peer_id: &'a str,
        _opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<Box<dyn StreamSession>>, String>> {
        Box::pin(async { Ok(None) })
    }

    /// Sends an interactive approval card/buttons; default falls back to plain text prompt.
    fn send_approval<'a>(
        &'a self,
        peer_id: &'a str,
        prompt: &'a ApprovalPrompt,
    ) -> BoxFuture<'a, Result<Option<SentCardHandle>, String>> {
        Box::pin(async move {
            let mut text = format!(
                "⚠️ **操作权限确认 (#{})**\n- **会话**：{}\n- **请求**：{}",
                prompt.approval_id, prompt.target_label, prompt.title
            );
            if let Some(detail) = &prompt.detail
                && !detail.trim().is_empty()
            {
                text.push_str(&format!("\n- **详情**：`{}`", detail.trim()));
            }
            text.push_str("\n\n> 回复 `/yes`（或 `1`）批准执行，回复 `/no`（或 `2`）拒绝。");
            let msg_id = self.send_text(peer_id, &text, SendOpts::default()).await?;
            Ok(msg_id.map(|message_id| SentCardHandle { message_id, card_id: None }))
        })
    }

    /// Updates an already-sent approval card in-place after resolution (Feishu Card 2.0 / Telegram edit).
    fn resolve_approval_card<'a>(
        &'a self,
        _peer_id: &'a str,
        _handle: &'a SentCardHandle,
        _prompt: &'a ApprovalPrompt,
        _approved: bool,
        _actor: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    /// Sends an interactive `ask_user_question` prompt; default falls back to numbered text instructions.
    fn send_ask<'a>(
        &'a self,
        peer_id: &'a str,
        prompt: &'a AskPrompt,
    ) -> BoxFuture<'a, Result<Option<SentCardHandle>, String>> {
        Box::pin(async move {
            let mut lines = vec![
                format!("🙋 **Agent 需要你的确认 (#{})**", prompt.ask_id),
                format!("- **会话**：{}", prompt.target_label),
                String::new(),
                prompt.question.clone(),
            ];
            if !prompt.options.is_empty() {
                lines.push(String::new());
                for opt in &prompt.options {
                    let desc = opt
                        .description
                        .as_deref()
                        .filter(|d| !d.trim().is_empty())
                        .map(|d| format!(" — {d}"))
                        .unwrap_or_default();
                    lines.push(format!("{}. **{}**{desc}", opt.index + 1, opt.label));
                }
                lines.push(String::new());
                lines.push("> 直接回复选项编号（如 `1`）或 `/ask 1` / `/ask 自由文本` 作答。".into());
            } else {
                lines.push(String::new());
                lines.push("> 发送 `/ask <你的回复>` 或直接发文本作答。".into());
            }
            let msg_id = self.send_text(peer_id, &lines.join("\n"), SendOpts::default()).await?;
            Ok(msg_id.map(|message_id| SentCardHandle { message_id, card_id: None }))
        })
    }

    /// Updates an already-sent ask card in-place after answering.
    fn resolve_ask_card<'a>(
        &'a self,
        _peer_id: &'a str,
        _handle: &'a SentCardHandle,
        _prompt: &'a AskPrompt,
        _answer_summary: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    /// Sends an interactive agent list card/keyboard when supported; default falls back to `send_text`.
    fn send_agent_list<'a>(
        &'a self,
        peer_id: &'a str,
        _items: &'a [AgentListItem],
        fallback_markdown: &'a str,
        opts: SendOpts,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.send_text(peer_id, fallback_markdown, opts).await?;
            Ok(())
        })
    }

    /// Gracefully stops the gateway's background tasks.
    fn stop(&self);
}

/// Public snapshot of one IM account for `im.status` RPC and Settings UI.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImAccountStatus {
    pub id: String,
    pub platform: ImPlatformKind,
    pub name: String,
    pub enabled: bool,
    pub configured: bool,
    pub status: ConnectionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<BotIdentity>,
    pub login: LoginState,
    pub capabilities: PlatformCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_peer_id: Option<String>,
    pub has_secret: bool,
    pub secret_preview: String,
    pub config: ImAccountConfig,
}
