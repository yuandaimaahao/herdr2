//! Account status assembly and config patching, split out of `im/mod.rs` to
//! keep that file under its size ratchet. Pure deciding code over `ImInner`.

use super::{ImAccountPatch, ImInner};
use crate::im::config::{ImAccountConfig, ImAccountSecret, ImPlatformKind, is_configured};
use crate::im::platform::{ConnectionStatus, ImAccountStatus, LoginState, PlatformCapabilities};

pub(super) fn default_capabilities(platform: ImPlatformKind, max_chars: usize) -> PlatformCapabilities {
    match platform {
        ImPlatformKind::Feishu => PlatformCapabilities {
            supports_group: true,
            supports_media: true,
            supports_typing: false,
            supports_streaming: true,
            supports_buttons: true,
            supports_qr_login: true,
            max_message_chars: max_chars,
        },
        ImPlatformKind::Wechat => PlatformCapabilities {
            supports_group: false,
            supports_media: true,
            supports_typing: true,
            supports_streaming: false,
            supports_buttons: false,
            supports_qr_login: true,
            max_message_chars: max_chars,
        },
        ImPlatformKind::Qq => PlatformCapabilities {
            supports_group: true,
            supports_media: true,
            supports_typing: true,
            supports_streaming: true,
            supports_buttons: true,
            supports_qr_login: false,
            max_message_chars: max_chars,
        },
        ImPlatformKind::Telegram => PlatformCapabilities {
            supports_group: true,
            supports_media: true,
            supports_typing: true,
            supports_streaming: true,
            supports_buttons: true,
            supports_qr_login: false,
            max_message_chars: max_chars,
        },
    }
}

pub(super) fn build_account_status(cfg: &ImAccountConfig, inner: &ImInner) -> ImAccountStatus {
    let sec = inner.secrets.accounts.get(&cfg.id).cloned().unwrap_or_default();
    let rt = inner.rt_state.accounts.get(&cfg.id).cloned().unwrap_or_default();
    let live = inner.live.get(&cfg.id);
    let configured = is_configured(cfg, &sec);
    let caps = live
        .and_then(|l| l.gateway.as_ref().map(|g| g.capabilities()))
        .unwrap_or_else(|| default_capabilities(cfg.platform, cfg.effective_max_chars()));
    ImAccountStatus {
        id: cfg.id.clone(),
        platform: cfg.platform,
        name: cfg.name.clone(),
        enabled: cfg.enabled,
        configured,
        status: live.map_or(ConnectionStatus::Idle, |l| l.status),
        error: live.and_then(|l| l.error.clone()),
        bot: live.and_then(|l| l.bot.clone()),
        login: live.map_or_else(LoginState::idle, |l| l.login.clone()),
        capabilities: caps,
        active_target: rt.active_target,
        last_peer_id: rt.last_peer_id,
        has_secret: sec.has_secret_for(cfg.platform),
        secret_preview: sec.masked_preview(cfg.platform),
        config: cfg.clone(),
    }
}

pub(super) fn apply_patch(cfg: &mut ImAccountConfig, sec: &mut ImAccountSecret, patch: &ImAccountPatch) {
    if let Some(v) = &patch.name
        && !v.trim().is_empty()
    {
        cfg.name = v.trim().to_string();
    }
    if let Some(v) = patch.enabled {
        cfg.enabled = v;
    }
    if let Some(v) = &patch.allow_from {
        cfg.allow_from = v.clone();
    }
    if let Some(v) = patch.group_auto_approve {
        cfg.group_auto_approve = v;
    }
    if let Some(v) = &patch.default_executor {
        let clean = v.trim().to_ascii_lowercase();
        if matches!(clean.as_str(), "acp" | "cli") {
            cfg.default_executor = clean;
        }
    }
    if let Some(v) = &patch.cli_output_mode {
        let clean = v.trim().to_ascii_lowercase();
        if matches!(clean.as_str(), "auto" | "transcript" | "clean" | "raw") {
            cfg.cli_output_mode = clean;
        }
    }
    if let Some(v) = &patch.default_preset {
        cfg.default_preset = (!v.trim().is_empty()).then(|| v.trim().to_string());
    }
    if let Some(v) = &patch.default_machine {
        let clean = v.trim();
        cfg.default_machine = (!clean.is_empty() && !clean.eq_ignore_ascii_case("local")).then(|| clean.to_string());
    }
    if let Some(v) = &patch.default_cwd {
        cfg.default_cwd = (!v.trim().is_empty()).then(|| v.trim().to_string());
    }
    if let Some(v) = &patch.default_model {
        cfg.default_model = (!v.trim().is_empty()).then(|| v.trim().to_string());
    }
    if let Some(v) = &patch.default_effort {
        cfg.default_effort = (!v.trim().is_empty()).then(|| v.trim().to_string());
    }
    if cfg.default_model.as_deref().is_some_and(crate::acp::model_has_embedded_effort) {
        cfg.default_effort = None;
    }
    if let Some(v) = patch.stream_reply {
        cfg.stream_reply = v;
    }
    if let Some(v) = patch.show_activity {
        cfg.show_activity = v;
    }
    if let Some(v) = patch.changes_digest {
        cfg.changes_digest = v;
    }
    if let Some(v) = patch.steer_mode {
        cfg.steer_mode = v;
    }
    if let Some(v) = patch.always_notify_ask {
        cfg.always_notify_ask = v;
    }
    if let Some(v) = patch.max_message_chars {
        cfg.max_message_chars = (v >= 200).then_some(v);
    }
    if let Some(v) = patch.digest_interval_sec {
        cfg.digest_interval_sec = v;
    }
    if let Some(v) = patch.approval_timeout_sec {
        cfg.approval_timeout_sec = v.max(30);
    }
    if let Some(v) = &patch.app_id {
        cfg.app_id = v.trim().to_string();
    }
    if let Some(v) = &patch.app_secret
        && !v.trim().is_empty()
    {
        sec.app_secret = v.trim().to_string();
    }
    if let Some(v) = &patch.bot_token
        && !v.trim().is_empty()
    {
        sec.bot_token = v.trim().to_string();
    }
    if let Some(v) = &patch.domain
        && !v.trim().is_empty()
    {
        cfg.domain = v.trim().to_ascii_lowercase();
    }
    if let Some(v) = patch.sync_slash_commands {
        cfg.sync_slash_commands = v;
    }
    if let Some(v) = &patch.base_url
        && !v.trim().is_empty()
    {
        cfg.base_url = v.trim().trim_end_matches('/').to_string();
    }
    if let Some(v) = patch.markdown_support {
        cfg.markdown_support = v;
    }
    if let Some(v) = patch.require_mention_in_group {
        cfg.require_mention_in_group = v;
    }
    if let Some(v) = &patch.proxy {
        cfg.proxy = v.trim().to_string();
    }
    if let Some(v) = &patch.api_base
        && !v.trim().is_empty()
    {
        cfg.api_base = v.trim().trim_end_matches('/').to_string();
    }
}
