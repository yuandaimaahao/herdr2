//! Remote HTTP/WebSocket gateway runtime for mobile & tablet clients (frp / LAN).

pub mod auth;
pub mod types;
pub mod ws;

pub use types::*;

use crate::config::Config;
use crate::rpc::RpcError;
use crate::runtime::{Core, now_ms};
use auth::{AuthStore, AuthenticatedDevice, PairExchangeError, PairedToken, build_pair_qr_payload, render_qr_terminal};
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::Notify;

struct ActiveListener {
    stop: Arc<Notify>,
    handle: tokio::task::AbortHandle,
}

struct GatewayInner {
    auth: AuthStore,
    config_defaults: GatewayConfig,
    bound_addr: Option<String>,
    last_error: Option<String>,
    listener: Option<ActiveListener>,
    active_by_device: HashMap<String, Vec<(u64, Arc<Notify>)>>,
}

pub struct GatewayRuntime {
    inner: Mutex<GatewayInner>,
    running: AtomicBool,
    active_connections: AtomicUsize,
    next_conn_id: AtomicU64,
}

impl GatewayRuntime {
    pub fn open(state_dir: &Path, config_path: &Path) -> io::Result<Arc<Self>> {
        let auth = AuthStore::open(state_dir)?;
        let config_defaults = crate::config::load(config_path).unwrap_or_else(|_| Config::default()).gateway;
        Ok(Arc::new(Self {
            inner: Mutex::new(GatewayInner {
                auth,
                config_defaults,
                bound_addr: None,
                last_error: None,
                listener: None,
                active_by_device: HashMap::new(),
            }),
            running: AtomicBool::new(false),
            active_connections: AtomicUsize::new(0),
            next_conn_id: AtomicU64::new(1),
        }))
    }

    fn effective_settings(inner: &GatewayInner) -> (bool, String, Option<String>) {
        if let Ok(env_bind) = std::env::var("H2_GATEWAY_BIND") {
            let trimmed = env_bind.trim();
            if !trimmed.is_empty() {
                let public_url = inner
                    .auth
                    .persisted
                    .public_url
                    .clone()
                    .or_else(|| inner.config_defaults.public_url.clone())
                    .filter(|s| !s.trim().is_empty());
                return (true, trimmed.to_string(), public_url);
            }
        }
        let enabled = inner.auth.persisted.enabled.unwrap_or(inner.config_defaults.enabled);
        let bind = inner
            .auth
            .persisted
            .bind
            .clone()
            .or_else(|| inner.config_defaults.bind.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_BIND.to_string());
        let public_url = inner
            .auth
            .persisted
            .public_url
            .clone()
            .or_else(|| inner.config_defaults.public_url.clone())
            .filter(|s| !s.trim().is_empty());
        (enabled, bind, public_url)
    }

    pub fn start_if_enabled(&self, core: &Arc<Core>) {
        let (enabled, bind) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let (enabled, bind, _) = Self::effective_settings(&inner);
            (enabled, bind)
        };
        if !enabled {
            return;
        }
        let core = core.clone();
        tokio::spawn(async move {
            if let Err(e) = core.gateway.start_listener(core.clone(), &bind).await {
                eprintln!("gateway: failed to bind {bind}: {}", e.message);
            }
        });
    }

    pub async fn start_listener(&self, core: Arc<Core>, bind: &str) -> Result<String, RpcError> {
        let addr: SocketAddr = bind.trim().parse().map_err(|e| {
            RpcError::invalid_params(format!("invalid gateway bind address {bind:?}: {e}"))
                .with_hint("use HOST:PORT such as 127.0.0.1:7798 or 0.0.0.0:7798")
        })?;
        self.stop_listener();
        let listener = match TcpListener::bind(addr).await {
            Ok(l) => l,
            Err(e) => {
                let msg = format!("failed to bind {addr}: {e}");
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner.last_error = Some(msg.clone());
                return Err(RpcError::new("unavailable", msg, "pick another bind port with --bind"));
            }
        };
        let bound = listener.local_addr().map(|a| a.to_string()).unwrap_or_else(|_| addr.to_string());
        let stop = Arc::new(Notify::new());
        let stop_loop = stop.clone();
        let core_loop = core.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let _ = stream.set_nodelay(true);
                        let c = core_loop.clone();
                        let s = stop_loop.clone();
                        tokio::spawn(async move {
                            ws::handle_tcp(c, stream, s).await;
                        });
                    }
                    _ = stop_loop.notified() => break,
                }
            }
            core_loop.gateway.running.store(false, Ordering::SeqCst);
            let mut inner = core_loop.gateway.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.bound_addr = None;
            inner.listener = None;
        });

        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.bound_addr = Some(bound.clone());
        inner.last_error = None;
        inner.listener = Some(ActiveListener { stop, handle: task.abort_handle() });
        self.running.store(true, Ordering::SeqCst);
        Ok(bound)
    }

    pub fn stop_listener(&self) {
        let prev = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.bound_addr = None;
            inner.listener.take()
        };
        self.running.store(false, Ordering::SeqCst);
        if let Some(active) = prev {
            active.stop.notify_waiters();
            active.handle.abort();
        }
    }

    pub fn shutdown(&self) {
        self.stop_listener();
    }

    pub async fn configure(&self, core: &Arc<Core>, p: GatewayConfigParams) -> Result<GatewayStatus, RpcError> {
        let (target_enabled, target_bind, restart_needed) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let (prev_enabled, prev_bind, _) = Self::effective_settings(&inner);
            if let Some(bind) = p.bind {
                let trimmed = bind.trim();
                if trimmed.is_empty() {
                    return Err(RpcError::invalid_params("bind address cannot be empty"));
                }
                let _: SocketAddr = trimmed
                    .parse()
                    .map_err(|e| RpcError::invalid_params(format!("invalid bind address {trimmed:?}: {e}")))?;
                inner.auth.persisted.bind = Some(trimmed.to_string());
            }
            if let Some(url) = p.public_url {
                let trimmed = url.trim();
                if trimmed.is_empty() {
                    inner.auth.persisted.public_url = None;
                } else {
                    if !trimmed.starts_with("http://")
                        && !trimmed.starts_with("https://")
                        && !trimmed.starts_with("ws://")
                        && !trimmed.starts_with("wss://")
                    {
                        return Err(RpcError::invalid_params(
                            "public_url must start with https://, http://, wss://, or ws://",
                        ));
                    }
                    inner.auth.persisted.public_url = Some(trimmed.trim_end_matches('/').to_string());
                }
            }
            if let Some(enabled) = p.enabled {
                inner.auth.persisted.enabled = Some(enabled);
            }
            inner.auth.save()?;
            let (next_enabled, next_bind, _) = Self::effective_settings(&inner);
            let changed_bind = next_bind != prev_bind;
            let was_running = self.running.load(Ordering::SeqCst);
            let need_restart = next_enabled && (!was_running || changed_bind || !prev_enabled);
            (next_enabled, next_bind, need_restart)
        };

        if !target_enabled {
            self.stop_listener();
        } else if restart_needed {
            self.start_listener(core.clone(), &target_bind).await?;
        }
        Ok(self.status())
    }

    pub fn status(&self) -> GatewayStatus {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let (enabled, bind, public_url) = Self::effective_settings(&inner);
        GatewayStatus {
            protocol: GATEWAY_PROTOCOL_VERSION,
            enabled,
            running: self.running.load(Ordering::SeqCst),
            bind,
            bound_addr: inner.bound_addr.clone(),
            public_url,
            device_count: inner.auth.persisted.devices.len(),
            active_connections: self.active_connections.load(Ordering::SeqCst),
            last_error: inner.last_error.clone(),
        }
    }

    pub fn create_pair(&self, core: &Core, p: GatewayPairParams) -> Result<GatewayPairResult, RpcError> {
        let now = now_ms();
        let (pair, url, bound_addr) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let (_, _, configured_url) = Self::effective_settings(&inner);
            let url = p
                .url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.trim_end_matches('/').to_string())
                .or(configured_url);
            if let Some(ref u) = url
                && !u.starts_with("http://")
                && !u.starts_with("https://")
                && !u.starts_with("ws://")
                && !u.starts_with("wss://")
            {
                return Err(RpcError::invalid_params("url must start with https://, http://, wss://, or ws://"));
            }
            let pair = inner.auth.create_pair(now, p.ttl_secs);
            (pair, url, inner.bound_addr.clone())
        };

        let qr_payload = build_pair_qr_payload(url.as_deref(), &pair.code, &core.info.id, &core.info.name);
        let qr_terminal = render_qr_terminal(&qr_payload);
        let ttl_secs = pair.expires_ms.saturating_sub(pair.created_ms) / 1000;
        Ok(GatewayPairResult {
            code: pair.code,
            expires_ms: pair.expires_ms,
            ttl_secs,
            url,
            qr_payload,
            qr_terminal,
            running: self.running.load(Ordering::SeqCst),
            bound_addr,
        })
    }

    pub fn list_devices(&self) -> GatewayDevicesResult {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let devices = inner
            .auth
            .persisted
            .devices
            .iter()
            .map(|d| GatewayDevice {
                id: d.id.clone(),
                name: d.name.clone(),
                platform: d.platform.clone(),
                created_ms: d.created_ms,
                last_seen_ms: d.last_seen_ms,
                connected: inner.active_by_device.get(&d.id).is_some_and(|v| !v.is_empty()),
            })
            .collect();
        GatewayDevicesResult { devices }
    }

    pub fn revoke_device(&self, device_id: &str) -> Result<GatewayRevokeResult, RpcError> {
        let trimmed = device_id.trim();
        if trimmed.is_empty() {
            return Err(RpcError::invalid_params("device_id cannot be empty"));
        }
        let (revoked, notifies) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let revoked = inner.auth.revoke(trimmed)?;
            let notifies = inner.active_by_device.remove(trimmed).unwrap_or_default();
            (revoked, notifies)
        };
        let disconnected = notifies.len();
        for (_, notify) in notifies {
            notify.notify_waiters();
        }
        Ok(GatewayRevokeResult { revoked, device_id: trimmed.to_string(), disconnected })
    }

    pub(crate) fn exchange_pair(
        &self,
        code: &str,
        name: &str,
        platform: &str,
        now_ms: u64,
    ) -> Result<PairedToken, PairExchangeError> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.auth.exchange_pair(code, name, platform, now_ms)
    }

    pub(crate) fn authenticate_bearer(&self, token: &str, now_ms: u64) -> Option<AuthenticatedDevice> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.auth.authenticate_bearer(token, now_ms)
    }

    pub(crate) fn register_connection(&self, device_id: &str) -> (u64, Arc<Notify>) {
        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let revoke = Arc::new(Notify::new());
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.active_by_device.entry(device_id.to_string()).or_default().push((conn_id, revoke.clone()));
        }
        self.active_connections.fetch_add(1, Ordering::SeqCst);
        (conn_id, revoke)
    }

    pub(crate) fn unregister_connection(&self, device_id: &str, conn_id: u64) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(list) = inner.active_by_device.get_mut(device_id) {
                list.retain(|(id, _)| *id != conn_id);
                if list.is_empty() {
                    inner.active_by_device.remove(device_id);
                }
            }
        }
        self.active_connections.fetch_sub(1, Ordering::SeqCst);
    }
}
