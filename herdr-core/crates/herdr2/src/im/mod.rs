//! Native pure-Rust IM Bot matrix for Herdr2 (Feishu/Lark, WeChat ClawBot/iLink, QQ Bot, Telegram).
//!
//! Runs inside the `h2` core daemon with zero external runtime dependencies, bridging IM chats
//! directly to Herdr2's dual-plane ACP agents (`a*`) and PTY terminals (`t*`).

pub mod bridge;
pub mod config;
pub mod crypto;
pub mod feishu;
mod feishu_cards;
pub mod feishu_pb;
pub mod formatting;
pub mod platform;
pub mod qq;
pub mod telegram;
pub mod wechat;
pub mod ws;

use crate::events::{Filter, Sink};
use crate::im::bridge::{BridgeHost, ConversationBridge};
use crate::im::config::{
    ImAccountConfig, ImAccountSecret, ImConfig, ImPaths, ImPlatformKind, ImRuntimeStateStore, ImSecretsStore,
    allocate_account_id, append_diagnostic, is_configured, load_config, load_runtime_state, load_secrets,
    read_diagnostics, save_config, save_runtime_state, save_secrets,
};
use crate::im::platform::{
    BotIdentity, ConnectionStatus, ImAccountStatus, InboundEvent, LoginState, PlatformCapabilities, PlatformGateway,
    SendOpts,
};
use crate::paths::Paths;
use crate::rpc::RpcError;
use crate::runtime::Core;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImStatusResult {
    pub config_path: String,
    pub diagnostics_path: String,
    pub accounts: Vec<ImAccountStatus>,
    pub workspaces: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImSendResult {
    pub ok: bool,
    pub account_id: String,
    pub platform: ImPlatformKind,
    pub peer_id: String,
    pub chunks_sent: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImAccountPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_from: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_auto_approve: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_executor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_output_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_reply: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_activity: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes_digest: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer_mode: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always_notify_ask: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_message_chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest_interval_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_timeout_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_slash_commands: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown_support: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_mention_in_group: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_base: Option<String>,
}

struct LiveAccount {
    status: ConnectionStatus,
    error: Option<String>,
    bot: Option<BotIdentity>,
    login: LoginState,
    login_cancel: Option<Arc<AtomicBool>>,
    login_cancel_notify: Option<Arc<Notify>>,
    login_gen: u64,
    gateway: Option<Arc<dyn PlatformGateway>>,
    gateway_gen: u64,
}

impl Default for LiveAccount {
    fn default() -> Self {
        Self {
            status: ConnectionStatus::Idle,
            error: None,
            bot: None,
            login: LoginState::idle(),
            login_cancel: None,
            login_cancel_notify: None,
            login_gen: 0,
            gateway: None,
            gateway_gen: 0,
        }
    }
}

struct ImInner {
    config: ImConfig,
    secrets: ImSecretsStore,
    rt_state: ImRuntimeStateStore,
    live: HashMap<String, LiveAccount>,
}

pub struct ImRuntime {
    pub paths: ImPaths,
    inner: Mutex<ImInner>,
    inbound_tx: mpsc::UnboundedSender<InboundEvent>,
    inbound_rx: Mutex<Option<mpsc::UnboundedReceiver<InboundEvent>>>,
    stop: Notify,
    stopped: AtomicBool,
    bridge: OnceLock<Arc<ConversationBridge>>,
}

impl ImRuntime {
    pub fn start(paths: &Paths) -> Arc<Self> {
        let im_paths = ImPaths::from_paths(paths);
        let config = load_config(&im_paths).unwrap_or_default();
        let secrets = load_secrets(&im_paths);
        let rt_state = load_runtime_state(&im_paths);
        let (tx, rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            paths: im_paths,
            inner: Mutex::new(ImInner { config, secrets, rt_state, live: HashMap::new() }),
            inbound_tx: tx,
            inbound_rx: Mutex::new(Some(rx)),
            stop: Notify::new(),
            stopped: AtomicBool::new(false),
            bridge: OnceLock::new(),
        })
    }

    pub fn shutdown(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.stop.notify_waiters();
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        for live in inner.live.values_mut() {
            live.login_gen = live.login_gen.wrapping_add(1);
            live.gateway_gen = live.gateway_gen.wrapping_add(1);
            if let Some(c) = live.login_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            if let Some(n) = live.login_cancel_notify.take() {
                n.notify_waiters();
            }
            if let Some(gw) = live.gateway.take() {
                gw.stop();
            }
            live.status = ConnectionStatus::Offline;
        }
        save_runtime_state(&self.paths, &inner.rt_state);
    }

    pub fn status(&self) -> ImStatusResult {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let accounts = inner.config.accounts.iter().map(|cfg| build_account_status(cfg, &inner)).collect();
        ImStatusResult {
            config_path: self.paths.config_file.display().to_string(),
            diagnostics_path: self.paths.diagnostics_file.display().to_string(),
            accounts,
            workspaces: inner.config.workspaces.clone(),
        }
    }

    pub fn account_status(&self, id: &str) -> Result<ImAccountStatus, RpcError> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let cfg = inner
            .config
            .accounts
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| RpcError::new("not_found", format!("no IM account {id:?}"), ""))?;
        Ok(build_account_status(cfg, &inner))
    }

    pub fn add_account(
        self: &Arc<Self>,
        platform: ImPlatformKind,
        patch: ImAccountPatch,
        auto_start: bool,
    ) -> Result<ImAccountStatus, RpcError> {
        let id = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let id = allocate_account_id(&inner.config.accounts, platform)?;
            let mut cfg = ImAccountConfig::new(id.clone(), platform, patch.name.clone());
            let mut sec = ImAccountSecret::default();
            apply_patch(&mut cfg, &mut sec, &patch);
            inner.config.accounts.push(cfg);
            inner.secrets.accounts.insert(id.clone(), sec);
            save_config(&self.paths, &inner.config)?;
            save_secrets(&self.paths, &inner.secrets)?;
            id
        };
        if auto_start {
            let _ = self.start_account(&id);
        }
        self.account_status(&id)
    }

    pub fn update_account(
        self: &Arc<Self>,
        id: &str,
        patch: ImAccountPatch,
        reconnect: bool,
    ) -> Result<ImAccountStatus, RpcError> {
        let (was_online, should_stop, should_start) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let idx = inner
                .config
                .accounts
                .iter()
                .position(|a| a.id == id)
                .ok_or_else(|| RpcError::new("not_found", format!("no IM account {id:?}"), ""))?;
            let prev_cfg = inner.config.accounts[idx].clone();
            let prev_sec = inner.secrets.accounts.get(id).cloned().unwrap_or_default();
            let mut cfg = prev_cfg.clone();
            let mut sec = prev_sec.clone();
            apply_patch(&mut cfg, &mut sec, &patch);
            let configured = is_configured(&cfg, &sec);
            let enabled = cfg.enabled;
            let binding_changed = prev_cfg.default_preset != cfg.default_preset
                || prev_cfg.default_executor != cfg.default_executor
                || prev_cfg.default_machine != cfg.default_machine;
            let gateway_changed = prev_cfg.app_id != cfg.app_id
                || prev_cfg.domain != cfg.domain
                || prev_cfg.proxy != cfg.proxy
                || prev_cfg.sync_slash_commands != cfg.sync_slash_commands
                || prev_cfg.base_url != cfg.base_url
                || prev_cfg.markdown_support != cfg.markdown_support
                || prev_cfg.require_mention_in_group != cfg.require_mention_in_group
                || prev_cfg.api_base != cfg.api_base
                || prev_cfg.max_message_chars != cfg.max_message_chars
                || prev_sec != sec;
            inner.config.accounts[idx] = cfg;
            inner.secrets.accounts.insert(id.to_string(), sec);
            save_config(&self.paths, &inner.config)?;
            save_secrets(&self.paths, &inner.secrets)?;
            if binding_changed
                && let Some(st) = inner.rt_state.accounts.get_mut(id)
                && (st.active_target.is_some() || !st.peer_targets.is_empty() || !st.pinned_peers.is_empty())
            {
                st.active_target = None;
                st.peer_targets.clear();
                st.pinned_peers.clear();
                save_runtime_state(&self.paths, &inner.rt_state);
            }
            let online = inner.live.get(id).is_some_and(|l| l.gateway.is_some());
            let want_running = configured && enabled && (reconnect || online);
            let need_restart = online && (reconnect || gateway_changed || !want_running);
            let need_start = want_running && (!online || need_restart);
            (online, need_restart, need_start)
        };
        if was_online && should_stop {
            let _ = self.stop_account(id);
        }
        if should_start {
            self.start_account(id)?;
        }
        self.account_status(id)
    }

    pub fn remove_account(&self, id: &str) -> Result<bool, RpcError> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let before = inner.config.accounts.len();
        inner.config.accounts.retain(|a| a.id != id);
        if inner.config.accounts.len() == before {
            return Err(RpcError::new("not_found", format!("no IM account {id:?}"), ""));
        }
        inner.secrets.accounts.remove(id);
        inner.rt_state.accounts.remove(id);
        if let Some(mut live) = inner.live.remove(id) {
            if let Some(c) = live.login_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            if let Some(n) = live.login_cancel_notify.take() {
                n.notify_waiters();
            }
            if let Some(gw) = live.gateway.take() {
                gw.stop();
            }
        }
        save_config(&self.paths, &inner.config)?;
        save_secrets(&self.paths, &inner.secrets)?;
        save_runtime_state(&self.paths, &inner.rt_state);
        Ok(true)
    }

    pub fn start_account(self: &Arc<Self>, id: &str) -> Result<ImAccountStatus, RpcError> {
        let (cfg, secret, rt_state, my_gen) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let cfg = inner
                .config
                .accounts
                .iter()
                .find(|a| a.id == id)
                .cloned()
                .ok_or_else(|| RpcError::new("not_found", format!("no IM account {id:?}"), ""))?;
            let secret = inner.secrets.accounts.get(id).cloned().unwrap_or_default();
            if !is_configured(&cfg, &secret) {
                return Err(RpcError::new(
                    "config",
                    format!("IM account {id:?} is not configured yet"),
                    "fill credentials or run QR login first",
                ));
            }
            // Stop existing gateway if any and advance generation so its async exit cannot clobber us.
            let live = inner.live.entry(id.to_string()).or_default();
            live.gateway_gen = live.gateway_gen.wrapping_add(1);
            let my_gen = live.gateway_gen;
            if let Some(gw) = live.gateway.take() {
                gw.stop();
            }
            live.status = ConnectionStatus::Starting;
            live.error = None;
            let rt = inner.rt_state.accounts.get(id).cloned().unwrap_or_default();
            (cfg, secret, rt, my_gen)
        };

        let this_status = Arc::clone(self);
        let id_status = id.to_string();
        let on_status: crate::im::platform::StatusCallback = Arc::new(move |status, err, bot| {
            let mut inner = this_status.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(entry) = inner.live.get_mut(&id_status) else {
                return;
            };
            if entry.gateway_gen != my_gen {
                return;
            }
            entry.status = status;
            entry.error = err;
            if bot.is_some() {
                entry.bot = bot;
            }
        });

        let gw_res: Result<Arc<dyn PlatformGateway>, String> = match cfg.platform {
            ImPlatformKind::Telegram => {
                let this_off = Arc::clone(self);
                let id_off = id.to_string();
                let on_offset = Arc::new(move |offset: i64| {
                    let mut inner = this_off.inner.lock().unwrap_or_else(|p| p.into_inner());
                    inner.rt_state.accounts.entry(id_off.clone()).or_default().telegram_offset = offset;
                    save_runtime_state(&this_off.paths, &inner.rt_state);
                });
                telegram::TelegramGateway::spawn(
                    &cfg,
                    &secret,
                    rt_state.telegram_offset,
                    self.paths.clone(),
                    self.inbound_tx.clone(),
                    on_status,
                    on_offset,
                )
                .map(|g| g as Arc<dyn PlatformGateway>)
            }
            ImPlatformKind::Wechat => {
                let this_sync = Arc::clone(self);
                let id_sync = id.to_string();
                let on_sync = Arc::new(move |buf: String, tokens: BTreeMap<String, String>| {
                    let mut inner = this_sync.inner.lock().unwrap_or_else(|p| p.into_inner());
                    let st = inner.rt_state.accounts.entry(id_sync.clone()).or_default();
                    st.wechat_sync_buf = buf;
                    st.wechat_context_tokens = tokens;
                    save_runtime_state(&this_sync.paths, &inner.rt_state);
                });
                wechat::WechatGateway::spawn(
                    &cfg,
                    &secret,
                    rt_state.wechat_sync_buf,
                    rt_state.wechat_context_tokens,
                    self.paths.clone(),
                    self.inbound_tx.clone(),
                    on_status,
                    on_sync,
                )
                .map(|g| g as Arc<dyn PlatformGateway>)
            }
            ImPlatformKind::Feishu => {
                feishu::FeishuGateway::spawn(&cfg, &secret, self.paths.clone(), self.inbound_tx.clone(), on_status)
                    .map(|g| g as Arc<dyn PlatformGateway>)
            }
            ImPlatformKind::Qq => {
                let this_ses = Arc::clone(self);
                let id_ses = id.to_string();
                let on_session = Arc::new(move |sid: String, seq: Option<u64>| {
                    let mut inner = this_ses.inner.lock().unwrap_or_else(|p| p.into_inner());
                    let st = inner.rt_state.accounts.entry(id_ses.clone()).or_default();
                    st.qq_session_id = sid;
                    st.qq_seq = seq;
                    save_runtime_state(&this_ses.paths, &inner.rt_state);
                });
                qq::QqGateway::spawn(
                    &cfg,
                    &secret,
                    rt_state.qq_session_id,
                    rt_state.qq_seq,
                    self.paths.clone(),
                    self.inbound_tx.clone(),
                    on_status,
                    on_session,
                )
                .map(|g| g as Arc<dyn PlatformGateway>)
            }
        };

        match gw_res {
            Ok(gw) => {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let entry = inner.live.entry(id.to_string()).or_default();
                if entry.gateway_gen == my_gen {
                    entry.gateway = Some(gw);
                    entry.error = None;
                } else {
                    gw.stop();
                }
                Ok(build_account_status(inner.config.accounts.iter().find(|a| a.id == id).unwrap(), &inner))
            }
            Err(err) => {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let entry = inner.live.entry(id.to_string()).or_default();
                if entry.gateway_gen == my_gen {
                    entry.status = ConnectionStatus::Error;
                    entry.error = Some(err.clone());
                }
                Err(RpcError::new("config", err, ""))
            }
        }
    }

    pub fn stop_account(&self, id: &str) -> Result<ImAccountStatus, RpcError> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !inner.config.accounts.iter().any(|a| a.id == id) {
            return Err(RpcError::new("not_found", format!("no IM account {id:?}"), ""));
        }
        if let Some(live) = inner.live.get_mut(id) {
            live.gateway_gen = live.gateway_gen.wrapping_add(1);
            if let Some(gw) = live.gateway.take() {
                gw.stop();
            }
            live.status = ConnectionStatus::Offline;
        }
        let cfg = inner.config.accounts.iter().find(|a| a.id == id).unwrap().clone();
        Ok(build_account_status(&cfg, &inner))
    }

    /// Starts background QR login (WeChat iLink QR or Feishu One-Click QR App Creation).
    pub fn start_qr_login(self: &Arc<Self>, id: &str) -> Result<LoginState, RpcError> {
        let (platform, base_url, domain, proxy, cancel, cancel_notify, my_login_gen) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let cfg = inner
                .config
                .accounts
                .iter()
                .find(|a| a.id == id)
                .cloned()
                .ok_or_else(|| RpcError::new("not_found", format!("no IM account {id:?}"), ""))?;
            if !matches!(cfg.platform, ImPlatformKind::Wechat | ImPlatformKind::Feishu) {
                return Err(RpcError::invalid_params("only WeChat and Feishu support QR login/registration"));
            }
            let live = inner.live.entry(id.to_string()).or_default();
            live.login_gen = live.login_gen.wrapping_add(1);
            let my_login_gen = live.login_gen;
            if let Some(prev) = live.login_cancel.take() {
                prev.store(true, Ordering::Relaxed);
            }
            if let Some(prev_notify) = live.login_cancel_notify.take() {
                prev_notify.notify_waiters();
            }
            let cancel = Arc::new(AtomicBool::new(false));
            let cancel_notify = Arc::new(Notify::new());
            live.login_cancel = Some(Arc::clone(&cancel));
            live.login_cancel_notify = Some(Arc::clone(&cancel_notify));
            live.login =
                LoginState {
                    phase: "starting".into(), message: Some("正在生成二维码…".into()), ..Default::default()
                };
            (cfg.platform, cfg.base_url, cfg.domain, cfg.proxy, cancel, cancel_notify, my_login_gen)
        };

        let this = Arc::clone(self);
        let acc_id = id.to_string();
        let this_cb = Arc::clone(self);
        let acc_id_cb = id.to_string();
        let cancel_cb = Arc::clone(&cancel);
        let on_login: Arc<dyn Fn(LoginState) + Send + Sync> = Arc::new(move |state| {
            if cancel_cb.load(Ordering::Relaxed) {
                return;
            }
            let mut inner = this_cb.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(live) = inner.live.get_mut(&acc_id_cb) else {
                return;
            };
            if live.login_gen != my_login_gen {
                return;
            }
            // Keep QR payload visible during "scanned" phase if new state omitted it
            let prev_qr = live.login.qr_svg_data_url.clone();
            let prev_url = live.login.qr_url.clone();
            let prev_term = live.login.qr_terminal.clone();
            live.login = state;
            if live.login.phase == "scanned" && live.login.qr_svg_data_url.is_none() {
                live.login.qr_svg_data_url = prev_qr;
                live.login.qr_url = prev_url;
                live.login.qr_terminal = prev_term;
            }
        });

        let cancel_task = Arc::clone(&cancel);
        tokio::spawn(async move {
            match platform {
                ImPlatformKind::Wechat => {
                    match wechat::run_wechat_qr_login(&base_url, Arc::clone(&cancel_task), cancel_notify, on_login)
                        .await
                    {
                        Ok(creds) => {
                            let still_current = {
                                let mut inner = this.inner.lock().unwrap_or_else(|p| p.into_inner());
                                let current = inner.live.get(&acc_id).is_some_and(|l| l.login_gen == my_login_gen);
                                if current {
                                    if let Some(cfg) = inner.config.accounts.iter_mut().find(|a| a.id == acc_id) {
                                        cfg.base_url = creds.base_url;
                                        cfg.wechat_account_id = creds.account_id;
                                        cfg.wechat_user_id = creds.user_id.clone();
                                        if !creds.user_id.is_empty() && !cfg.allow_from.contains(&creds.user_id) {
                                            cfg.allow_from.push(creds.user_id);
                                        }
                                    }
                                    let sec = inner.secrets.accounts.entry(acc_id.clone()).or_default();
                                    sec.bot_token = creds.bot_token;
                                    let _ = save_config(&this.paths, &inner.config);
                                    let _ = save_secrets(&this.paths, &inner.secrets);
                                }
                                current
                            };
                            if still_current {
                                let _ = this.start_account(&acc_id);
                            }
                        }
                        Err(err) => {
                            if cancel_task.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut inner = this.inner.lock().unwrap_or_else(|p| p.into_inner());
                            if let Some(live) = inner.live.get_mut(&acc_id)
                                && live.login_gen == my_login_gen
                            {
                                live.login = LoginState {
                                    phase: "error".into(),
                                    error: Some(err.clone()),
                                    ..Default::default()
                                };
                                append_diagnostic(&this.paths, &acc_id, "warn", &err);
                            }
                        }
                    }
                }
                ImPlatformKind::Feishu => match feishu::run_feishu_qr_register(
                    &domain,
                    &proxy,
                    Arc::clone(&cancel_task),
                    cancel_notify,
                    on_login,
                )
                .await
                {
                    Ok(reg) => {
                        let still_current = {
                            let mut inner = this.inner.lock().unwrap_or_else(|p| p.into_inner());
                            let current = inner.live.get(&acc_id).is_some_and(|l| l.login_gen == my_login_gen);
                            if current {
                                if let Some(cfg) = inner.config.accounts.iter_mut().find(|a| a.id == acc_id) {
                                    cfg.app_id = reg.app_id;
                                    cfg.domain = reg.domain;
                                    if let Some(owner) = reg.owner_open_id
                                        && !cfg.allow_from.contains(&owner)
                                    {
                                        cfg.allow_from.push(owner);
                                    }
                                }
                                let sec = inner.secrets.accounts.entry(acc_id.clone()).or_default();
                                sec.app_secret = reg.app_secret;
                                let _ = save_config(&this.paths, &inner.config);
                                let _ = save_secrets(&this.paths, &inner.secrets);
                            }
                            current
                        };
                        if still_current {
                            let _ = this.start_account(&acc_id);
                        }
                    }
                    Err(err) => {
                        if cancel_task.load(Ordering::Relaxed) {
                            return;
                        }
                        let mut inner = this.inner.lock().unwrap_or_else(|p| p.into_inner());
                        if let Some(live) = inner.live.get_mut(&acc_id)
                            && live.login_gen == my_login_gen
                        {
                            live.login =
                                LoginState { phase: "error".into(), error: Some(err.clone()), ..Default::default() };
                            append_diagnostic(&this.paths, &acc_id, "warn", &err);
                        }
                    }
                },
                _ => {}
            }
        });

        self.login_status(id)
    }

    pub fn login_status(&self, id: &str) -> Result<LoginState, RpcError> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !inner.config.accounts.iter().any(|a| a.id == id) {
            return Err(RpcError::new("not_found", format!("no IM account {id:?}"), ""));
        }
        Ok(inner.live.get(id).map_or_else(LoginState::idle, |l| l.login.clone()))
    }

    pub fn cancel_login(&self, id: &str) -> Result<LoginState, RpcError> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !inner.config.accounts.iter().any(|a| a.id == id) {
            return Err(RpcError::new("not_found", format!("no IM account {id:?}"), ""));
        }
        if let Some(live) = inner.live.get_mut(id) {
            live.login_gen = live.login_gen.wrapping_add(1);
            if let Some(c) = live.login_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            if let Some(n) = live.login_cancel_notify.take() {
                n.notify_waiters();
            }
            live.login = LoginState::idle();
        }
        Ok(LoginState::idle())
    }

    pub fn mutate_allowlist(
        &self,
        id: &str,
        action: &str,
        sender_id: Option<&str>,
    ) -> Result<ImAccountStatus, RpcError> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let idx = inner
            .config
            .accounts
            .iter()
            .position(|a| a.id == id)
            .ok_or_else(|| RpcError::new("not_found", format!("no IM account {id:?}"), ""))?;
        match action {
            "add" => {
                let s = sender_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| RpcError::invalid_params("missing sender_id"))?;
                if !inner.config.accounts[idx].allow_from.iter().any(|x| x == s) {
                    inner.config.accounts[idx].allow_from.push(s.to_string());
                }
            }
            "rm" | "remove" => {
                let s = sender_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| RpcError::invalid_params("missing sender_id"))?;
                inner.config.accounts[idx].allow_from.retain(|x| x != s);
            }
            "clear" => {
                inner.config.accounts[idx].allow_from.clear();
            }
            other => {
                return Err(RpcError::invalid_params(format!(
                    "unknown allowlist action {other:?}; use add, rm, or clear"
                )));
            }
        }
        save_config(&self.paths, &inner.config)?;
        let cfg = inner.config.accounts[idx].clone();
        Ok(build_account_status(&cfg, &inner))
    }

    pub async fn send_test_message(&self, id: &str, text: Option<&str>) -> Result<String, RpcError> {
        let body = text.unwrap_or("🤖 **Herdr2 IM 机器人测试消息**：连接正常！发送 `/help` 查看全部指令。");
        let res = self.send_message(Some(id), None, body).await?;
        Ok(res.peer_id)
    }

    /// Sends a proactive message through a configured, online Herdr2 IM bot gateway.
    ///
    /// - `account_id`: explicit IM account ID, or `None` / `"auto"` to pick an online bot
    ///   (preferring Feishu when multiple accounts are online).
    /// - `peer_id`: explicit chat/user ID (e.g. Feishu `oc_...` / `ou_...`), or `None` to fall
    ///   back to the account's `last_peer_id`.
    /// - Automatically splits long messages using the account's `effective_max_chars()`.
    pub async fn send_message(
        &self,
        account_id: Option<&str>,
        peer_id: Option<&str>,
        text: &str,
    ) -> Result<ImSendResult, RpcError> {
        if text.trim().is_empty() {
            return Err(RpcError::invalid_params("message text cannot be empty"));
        }
        let explicit_account = account_id.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
        let explicit_peer = peer_id.map(str::trim).filter(|s| !s.is_empty());

        let (resolved_id, platform, max_chars, gw, peer) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let cfg = if let Some(id) = explicit_account {
                inner
                    .config
                    .accounts
                    .iter()
                    .find(|a| a.id == id)
                    .ok_or_else(|| RpcError::new("not_found", format!("no IM account {id:?}"), ""))?
                    .clone()
            } else {
                let online: Vec<&ImAccountConfig> = inner
                    .config
                    .accounts
                    .iter()
                    .filter(|a| inner.live.get(&a.id).is_some_and(|l| l.gateway.is_some()))
                    .collect();
                if online.is_empty() {
                    return Err(RpcError::new(
                        "unavailable",
                        "no online IM bot account available",
                        "configure and start a bot via `h2 im add feishu` or Settings -> IM Bots",
                    ));
                }
                let picked = online.iter().copied().find(|a| a.platform == ImPlatformKind::Feishu).unwrap_or(online[0]);
                picked.clone()
            };

            let gw = inner.live.get(&cfg.id).and_then(|l| l.gateway.clone()).ok_or_else(|| {
                RpcError::new(
                    "unavailable",
                    format!("IM account {:?} is not online", cfg.id),
                    "start the account first via `h2 im start <id>`",
                )
            })?;

            let peer = if let Some(p) = explicit_peer {
                p.to_string()
            } else {
                inner.rt_state.accounts.get(&cfg.id).and_then(|s| s.last_peer_id.clone()).ok_or_else(|| {
                    RpcError::new(
                        "invalid_state",
                        format!("no peer has messaged IM account {:?} yet", cfg.id),
                        "pass --to <peer_id> (e.g. Feishu chat_id oc_...) or message the bot first",
                    )
                })?
            };

            (cfg.id.clone(), cfg.platform, cfg.effective_max_chars(), gw, peer)
        };

        let chunks = crate::im::formatting::split_for_im(text, max_chars);
        let chunks = if chunks.is_empty() { vec![text.to_string()] } else { chunks };
        let mut last_msg_id: Option<String> = None;
        let mut sent = 0usize;
        for chunk in &chunks {
            let mid = gw.send_text(&peer, chunk, SendOpts::default()).await.map_err(|e| {
                append_diagnostic(&self.paths, &resolved_id, "warn", &format!("proactive send to {peer} failed: {e}"));
                RpcError::new("unavailable", e, "")
            })?;
            if mid.is_some() {
                last_msg_id = mid;
            }
            sent += 1;
        }
        append_diagnostic(
            &self.paths,
            &resolved_id,
            "info",
            &format!("sent proactive message to {peer} ({sent} chunk(s))"),
        );
        Ok(ImSendResult {
            ok: true,
            account_id: resolved_id,
            platform,
            peer_id: peer,
            chunks_sent: sent,
            message_id: last_msg_id,
        })
    }

    pub fn diagnostics(&self, lines: usize) -> Vec<String> {
        read_diagnostics(&self.paths, lines)
    }
}

impl BridgeHost for ImRuntime {
    fn account_config(&self, account_id: &str) -> Option<ImAccountConfig> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.config.accounts.iter().find(|a| a.id == account_id).cloned()
    }

    fn authorize_sender(&self, account_id: &str, sender_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cfg) = inner.config.accounts.iter_mut().find(|a| a.id == account_id)
            && !cfg.allow_from.iter().any(|s| s == sender_id)
        {
            cfg.allow_from.push(sender_id.to_string());
            let _ = save_config(&self.paths, &inner.config);
        }
    }

    fn set_active_target(&self, account_id: &str, peer_id: &str, target: Option<String>, pinned: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let st = inner.rt_state.accounts.entry(account_id.to_string()).or_default();
        st.active_target = target.clone();
        match target {
            Some(t) => {
                st.peer_targets.insert(peer_id.to_string(), t);
                if pinned {
                    st.pinned_peers.insert(peer_id.to_string());
                } else {
                    st.pinned_peers.remove(peer_id);
                }
            }
            None => {
                st.peer_targets.remove(peer_id);
                st.pinned_peers.remove(peer_id);
            }
        }
        save_runtime_state(&self.paths, &inner.rt_state);
    }

    fn active_target(&self, account_id: &str, peer_id: &str) -> Option<String> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let st = inner.rt_state.accounts.get(account_id)?;
        st.peer_targets.get(peer_id).cloned().or_else(|| st.active_target.clone())
    }

    fn is_peer_target_pinned(&self, account_id: &str, peer_id: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.rt_state.accounts.get(account_id).is_some_and(|st| st.pinned_peers.contains(peer_id))
    }

    fn last_peer_id(&self, account_id: &str) -> Option<String> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.rt_state.accounts.get(account_id).and_then(|s| s.last_peer_id.clone())
    }

    fn remember_peer(&self, account_id: &str, peer_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let st = inner.rt_state.accounts.entry(account_id.to_string()).or_default();
        if st.last_peer_id.as_deref() != Some(peer_id) {
            st.last_peer_id = Some(peer_id.to_string());
            save_runtime_state(&self.paths, &inner.rt_state);
        }
    }

    fn workspaces(&self) -> Vec<String> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).config.workspaces.clone()
    }

    fn add_workspace(&self, path: String) -> Result<Vec<String>, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !inner.config.workspaces.contains(&path) {
            inner.config.workspaces.push(path);
            save_config(&self.paths, &inner.config).map_err(|e| e.message)?;
        }
        Ok(inner.config.workspaces.clone())
    }

    fn update_account_defaults(&self, account_id: &str, preset: Option<Option<String>>, model: Option<Option<String>>) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut preset_changed = false;
        if let Some(cfg) = inner.config.accounts.iter_mut().find(|a| a.id == account_id) {
            if let Some(p) = preset {
                if cfg.default_preset != p {
                    preset_changed = true;
                }
                cfg.default_preset = p;
            }
            if let Some(m) = model {
                cfg.default_model = m;
                if cfg.default_model.as_deref().is_some_and(crate::acp::model_has_embedded_effort) {
                    cfg.default_effort = None;
                }
            }
            let _ = save_config(&self.paths, &inner.config);
        }
        if preset_changed
            && let Some(st) = inner.rt_state.accounts.get_mut(account_id)
            && (st.active_target.is_some() || !st.peer_targets.is_empty() || !st.pinned_peers.is_empty())
        {
            st.active_target = None;
            st.peer_targets.clear();
            st.pinned_peers.clear();
            save_runtime_state(&self.paths, &inner.rt_state);
        }
    }

    fn gateway(&self, account_id: &str) -> Option<Arc<dyn PlatformGateway>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).live.get(account_id).and_then(|l| l.gateway.clone())
    }

    fn always_notify_account_ids(&self) -> Vec<String> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner
            .config
            .accounts
            .iter()
            .filter(|a| a.always_notify_ask && inner.live.get(&a.id).is_some_and(|l| l.gateway.is_some()))
            .map(|a| a.id.clone())
            .collect()
    }

    fn peers_bound_to_target(&self, target_addr: &str) -> Vec<(String, String)> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut out: Vec<(String, String)> = Vec::new();
        for acc in &inner.config.accounts {
            if inner.live.get(&acc.id).is_none_or(|l| l.gateway.is_none()) {
                continue;
            }
            let Some(rt) = inner.rt_state.accounts.get(&acc.id) else {
                continue;
            };
            let mut matched_any = false;
            for (peer, target) in &rt.peer_targets {
                if target == target_addr {
                    out.push((acc.id.clone(), peer.clone()));
                    matched_any = true;
                }
            }
            if !matched_any
                && rt.active_target.as_deref() == Some(target_addr)
                && let Some(peer) = &rt.last_peer_id
            {
                out.push((acc.id.clone(), peer.clone()));
            }
        }
        out
    }

    fn paths(&self) -> &ImPaths {
        &self.paths
    }
}

/// Spawns the IM bridge event loop, Core event watcher, and auto-connects enabled accounts.
pub fn start_background(core: &Arc<Core>) {
    let im = Arc::clone(&core.im);
    let Some(mut inbound_rx) = im.inbound_rx.lock().unwrap_or_else(|p| p.into_inner()).take() else {
        return;
    };

    let bridge = ConversationBridge::new(Arc::clone(core), Arc::clone(&im) as Arc<dyn BridgeHost>);
    let _ = im.bridge.set(Arc::clone(&bridge));

    // Subscribe to Core events in-process via Sink::Waiter
    let (core_ev_tx, mut core_ev_rx) = mpsc::unbounded_channel();
    {
        let mut st = core.lock();
        core.subscribe(&mut st, Filter::default(), Sink::Waiter(core_ev_tx));
    }

    // Auto-start all enabled & configured accounts
    let to_start: Vec<String> = {
        let inner = im.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner
            .config
            .accounts
            .iter()
            .filter(|a| {
                let sec = inner.secrets.accounts.get(&a.id).cloned().unwrap_or_default();
                a.enabled && is_configured(a, &sec)
            })
            .map(|a| a.id.clone())
            .collect()
    };
    for id in to_start {
        if let Err(err) = im.start_account(&id) {
            append_diagnostic(&im.paths, &id, "warn", &format!("auto-start failed: {}", err.message));
        }
    }

    // Main async event loop: inbound IM messages/actions + Core events + 5s maintenance tick
    let im_loop = Arc::clone(&im);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = im_loop.stop.notified() => break,
                Some(ev) = inbound_rx.recv() => {
                    let b = Arc::clone(&bridge);
                    tokio::spawn(async move {
                        match ev {
                            InboundEvent::Message(m) => b.handle_message(m).await,
                            InboundEvent::Action(a) => b.handle_action(a).await,
                        }
                    });
                }
                Some(core_ev) = core_ev_rx.recv() => {
                    bridge.handle_core_event(core_ev).await;
                }
                _ = ticker.tick() => {
                    bridge.tick().await;
                }
            }
        }
    });
}

fn default_capabilities(platform: ImPlatformKind, max_chars: usize) -> PlatformCapabilities {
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

fn build_account_status(cfg: &ImAccountConfig, inner: &ImInner) -> ImAccountStatus {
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

fn apply_patch(cfg: &mut ImAccountConfig, sec: &mut ImAccountSecret, patch: &ImAccountPatch) {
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

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_paths(label: &str) -> (TempDirGuard, Paths) {
        let uniq = format!(
            "herdr2-im-test-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
        );
        let root = std::env::temp_dir().join(uniq);
        std::fs::create_dir_all(&root).expect("create temp test dir");
        let paths = Paths {
            socket: root.join("h2.sock"),
            holder_socket: root.join("h2.holder.sock"),
            state: root.join("state"),
            config: root.join("config.toml"),
        };
        (TempDirGuard(root), paths)
    }

    #[tokio::test]
    async fn start_account_sets_starting_synchronously_and_bumps_generation() {
        let (_dir, paths) = test_paths("start-gen");
        let rt = ImRuntime::start(&paths);
        let acc = rt
            .add_account(
                ImPlatformKind::Feishu,
                ImAccountPatch {
                    app_id: Some("cli_test_sync".into()),
                    app_secret: Some("sec_test_sync".into()),
                    ..Default::default()
                },
                false,
            )
            .expect("add account");
        assert_eq!(acc.status, ConnectionStatus::Idle);

        let started = rt.start_account(&acc.id).expect("start account");
        assert_eq!(started.status, ConnectionStatus::Starting);

        let gen1 = rt.inner.lock().unwrap().live.get(&acc.id).unwrap().gateway_gen;
        assert!(gen1 >= 1);

        let stopped = rt.stop_account(&acc.id).expect("stop account");
        assert_eq!(stopped.status, ConnectionStatus::Offline);
        let gen2 = rt.inner.lock().unwrap().live.get(&acc.id).unwrap().gateway_gen;
        assert!(gen2 > gen1);
    }

    #[tokio::test]
    async fn cancel_login_stays_idle_and_does_not_clobber_with_error() {
        let (_dir, paths) = test_paths("cancel-qr");
        let rt = ImRuntime::start(&paths);
        let acc = rt.add_account(ImPlatformKind::Feishu, ImAccountPatch::default(), false).expect("add feishu");

        // Point proxy at an unreachable local port so any network attempt cannot succeed,
        // or cancel immediately right after spawning.
        let st = rt.start_qr_login(&acc.id).expect("start qr");
        assert_eq!(st.phase, "starting");

        let cancelled = rt.cancel_login(&acc.id).expect("cancel qr");
        assert_eq!(cancelled.phase, "idle");
        assert!(cancelled.error.is_none());

        // Give the background task time to exit after notify_waiters()
        tokio::time::sleep(Duration::from_millis(80)).await;

        let after = rt.login_status(&acc.id).expect("login status");
        assert_eq!(after.phase, "idle", "cancelled QR task must not overwrite login state to error");
        assert!(after.error.is_none());
        assert!(
            rt.diagnostics(20).is_empty(),
            "user-initiated QR cancel should not write a warning to diagnostics.log"
        );
    }

    #[tokio::test]
    async fn update_account_clears_bound_targets_when_agent_type_mode_or_machine_changes() {
        let (_dir, paths) = test_paths("preset-switch");
        let rt = ImRuntime::start(&paths);
        let acc = rt
            .add_account(
                ImPlatformKind::Feishu,
                ImAccountPatch {
                    app_id: Some("cli_switch".into()),
                    app_secret: Some("sec_switch".into()),
                    default_preset: Some("claude".into()),
                    ..Default::default()
                },
                false,
            )
            .expect("add account");

        // Bind a peer to an existing claude agent (`a1`), including explicit pin
        rt.set_active_target(&acc.id, "ou_user1", Some("a1".into()), true);
        assert_eq!(rt.active_target(&acc.id, "ou_user1").as_deref(), Some("a1"));
        assert!(rt.is_peer_target_pinned(&acc.id, "ou_user1"));

        // Unrelated setting change (e.g. streamReply) must keep existing session binding
        let unchanged = rt
            .update_account(&acc.id, ImAccountPatch { stream_reply: Some(false), ..Default::default() }, false)
            .expect("update stream_reply");
        assert_eq!(unchanged.active_target.as_deref(), Some("a1"));
        assert_eq!(rt.active_target(&acc.id, "ou_user1").as_deref(), Some("a1"));

        // Changing Agent Type (`default_preset`) must clear active_target, peer_targets, and pinned_peers
        let switched = rt
            .update_account(
                &acc.id,
                ImAccountPatch { default_preset: Some("codex".into()), ..Default::default() },
                false,
            )
            .expect("update preset");
        assert!(switched.active_target.is_none());
        assert!(rt.active_target(&acc.id, "ou_user1").is_none());
        assert!(!rt.is_peer_target_pinned(&acc.id, "ou_user1"));

        // Re-bind to a2, then change executor mode (`cli`) -> must also clear binding
        rt.set_active_target(&acc.id, "ou_user1", Some("a2".into()), false);
        let switched_mode = rt
            .update_account(
                &acc.id,
                ImAccountPatch { default_executor: Some("cli".into()), ..Default::default() },
                false,
            )
            .expect("update executor");
        assert!(switched_mode.active_target.is_none());
        assert!(rt.active_target(&acc.id, "ou_user1").is_none());

        // Re-bind to t1, then change machine -> must also clear binding
        rt.set_active_target(&acc.id, "ou_user1", Some("t1".into()), false);
        let switched_machine = rt
            .update_account(
                &acc.id,
                ImAccountPatch { default_machine: Some("devbox".into()), ..Default::default() },
                false,
            )
            .expect("update machine");
        assert!(switched_machine.active_target.is_none());
        assert!(rt.active_target(&acc.id, "ou_user1").is_none());

        // Selecting a model with embedded effort clears default_effort
        let embedded = rt
            .update_account(
                &acc.id,
                ImAccountPatch {
                    default_model: Some("gemini-4-carbon-high".into()),
                    default_effort: Some("medium".into()),
                    ..Default::default()
                },
                false,
            )
            .expect("update embedded model");
        assert_eq!(embedded.config.default_model.as_deref(), Some("gemini-4-carbon-high"));
        assert!(embedded.config.default_effort.is_none());
    }

    struct StubGateway {
        kind: ImPlatformKind,
        sent: Mutex<Vec<(String, String)>>,
    }

    impl PlatformGateway for StubGateway {
        fn kind(&self) -> ImPlatformKind {
            self.kind
        }
        fn capabilities(&self) -> PlatformCapabilities {
            default_capabilities(self.kind, 3800)
        }
        fn send_text<'a>(
            &'a self,
            peer_id: &'a str,
            text: &'a str,
            _opts: SendOpts,
        ) -> crate::im::platform::BoxFuture<'a, Result<Option<String>, String>> {
            let p = peer_id.to_string();
            let t = text.to_string();
            Box::pin(async move {
                let mut g = self.sent.lock().unwrap();
                g.push((p, t));
                Ok(Some(format!("om_{}", g.len())))
            })
        }
        fn send_typing<'a>(&'a self, _peer_id: &'a str, _active: bool) -> crate::im::platform::BoxFuture<'a, ()> {
            Box::pin(async {})
        }
        fn send_media<'a>(
            &'a self,
            _peer_id: &'a str,
            _path: &'a std::path::Path,
            _caption: Option<&'a str>,
        ) -> crate::im::platform::BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn stop(&self) {}
    }

    #[tokio::test]
    async fn send_message_auto_selects_feishu_and_splits_long_text() {
        let (_dir, paths) = test_paths("send-message");
        let rt = ImRuntime::start(&paths);

        // Empty text rejected before account lookup.
        assert_eq!(rt.send_message(None, None, "   ").await.unwrap_err().kind, "invalid_params");
        // No online accounts rejected.
        assert_eq!(rt.send_message(None, Some("oc_1"), "hi").await.unwrap_err().kind, "unavailable");

        let acc = rt
            .add_account(
                ImPlatformKind::Feishu,
                ImAccountPatch { max_message_chars: Some(250), ..Default::default() },
                false,
            )
            .expect("add feishu");

        let stub = Arc::new(StubGateway { kind: ImPlatformKind::Feishu, sent: Mutex::new(Vec::new()) });
        {
            let mut inner = rt.inner.lock().unwrap();
            inner.live.insert(
                acc.id.clone(),
                LiveAccount { status: ConnectionStatus::Online, gateway: Some(stub.clone()), ..Default::default() },
            );
        }

        // No last_peer_id and no explicit peer -> invalid_state.
        assert_eq!(rt.send_message(None, None, "hello").await.unwrap_err().kind, "invalid_state");

        // Explicit peer + auto account selection + chunk splitting.
        let long = "a".repeat(600);
        let res = rt.send_message(Some("auto"), Some("oc_target"), &long).await.expect("send");
        assert!(res.ok);
        assert_eq!(res.account_id, acc.id);
        assert_eq!(res.platform, ImPlatformKind::Feishu);
        assert_eq!(res.peer_id, "oc_target");
        assert!(res.chunks_sent >= 2);
        assert!(res.message_id.is_some());

        // Falls back to last_peer_id when peer omitted.
        rt.remember_peer(&acc.id, "oc_last");
        let res2 = rt.send_message(None, None, "ping").await.expect("send to last peer");
        assert_eq!(res2.peer_id, "oc_last");
        assert_eq!(res2.chunks_sent, 1);

        let sent = stub.sent.lock().unwrap();
        assert_eq!(sent.last().unwrap(), &("oc_last".to_string(), "ping".to_string()));
    }
}
