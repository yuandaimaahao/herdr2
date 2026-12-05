//! Direct reverse-RPC uplink between an attached `h2 im daemon` (`CoreMux`
//! client) and any `h2` core (`local`, WSL2, or remote SSH).
//!
//! When `im-daemon` dials an endpoint via [`herdr_proto::mux::CoreMux`], it
//! registers a reverse JSON-RPC handler on the framed `h2 connect` line and
//! announces `$/im_uplink`. Whenever an agent, CLI user, MCP tool, or Cron job
//! on that endpoint calls `im.*` (such as `h2 im send` or `notify_im`) and the
//! endpoint has no local IM bot accounts configured, the core sends the `im.*`
//! JSON-RPC call directly back up the already-open `CoreMux` pipe to
//! `im-daemon` — no Windows `h2.exe` relay, no `WSLInterop` dependency, and
//! identical behavior across WSL2 and remote SSH servers.

use crate::im::ImRuntime;
use crate::rpc::RpcError;
use crate::runtime::Core;
use crate::wire::{self, Conn};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

fn conn_key(conn: &Arc<Conn>) -> usize {
    Arc::as_ptr(conn) as usize
}

struct UplinkLine {
    key: usize,
    conn: Arc<Conn>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    closed: AtomicBool,
}

impl UplinkLine {
    fn new(conn: Arc<Conn>) -> Arc<Self> {
        Arc::new(Self {
            key: conn_key(&conn),
            conn,
            // Distinct high range for readability in wire traces.
            next_id: AtomicU64::new(1_000_000),
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        })
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    fn take_reply(&self, reply: &Value) -> bool {
        let Some(id) = reply.get("id").and_then(Value::as_u64) else {
            return false;
        };
        let tx = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
        if let Some(tx) = tx {
            let _ = tx.send(reply.clone());
            true
        } else {
            false
        }
    }

    async fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let bytes = serde_json::to_vec(&req)
            .map_err(|e| RpcError::internal(format!("encode {method} uplink request: {e}")))?;
        if bytes.len() > wire::MAX_PAYLOAD {
            return Err(RpcError::invalid_params(format!(
                "{method} payload exceeds framed limit ({} MB)",
                wire::MAX_PAYLOAD >> 20
            )));
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
            if self.closed.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    "unavailable",
                    "the attached im daemon uplink disconnected",
                    "ensure `h2 im daemon` is running on the host",
                ));
            }
            pending.insert(id, tx);
        }
        let _guard = PendingGuard { line: self, id };
        self.conn
            .with(|out| out.control(wire::encode(0, wire::DATA, &bytes)));
        let reply = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => {
                return Err(RpcError::new(
                    "unavailable",
                    format!("im daemon uplink closed during {method}"),
                    "retry once `h2 im daemon` reconnects",
                ));
            }
            Err(_) => {
                return Err(RpcError::new(
                    "unavailable",
                    format!("im daemon uplink timed out after {}s on {method}", timeout.as_secs()),
                    "",
                ));
            }
        };
        if let Some(err) = reply.get("error").filter(|e| !e.is_null()) {
            return Err(RpcError::new(
                err.get("code").and_then(Value::as_str).unwrap_or("internal"),
                err.get("message").and_then(Value::as_str).unwrap_or("uplink call failed"),
                err.get("hint").and_then(Value::as_str).unwrap_or_default(),
            ));
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }
}

struct PendingGuard<'a> {
    line: &'a UplinkLine,
    id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.line
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.id);
    }
}

/// Tracks framed `h2 im daemon` connections currently attached to this core.
#[derive(Default)]
pub struct ImUplinkHub {
    lines: Mutex<Vec<Arc<UplinkLine>>>,
}

impl ImUplinkHub {
    pub fn attach_conn(&self, conn: &Arc<Conn>) {
        let key = conn_key(conn);
        let mut lines = self.lines.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(pos) = lines.iter().position(|l| l.key == key) {
            let existing = lines.remove(pos);
            lines.push(existing);
            return;
        }
        lines.push(UplinkLine::new(Arc::clone(conn)));
    }

    pub fn detach_conn(&self, conn: &Arc<Conn>) {
        let key = conn_key(conn);
        let removed: Vec<Arc<UplinkLine>> = {
            let mut lines = self.lines.lock().unwrap_or_else(|p| p.into_inner());
            let mut out = Vec::new();
            lines.retain(|l| {
                if l.key == key {
                    out.push(Arc::clone(l));
                    false
                } else {
                    true
                }
            });
            out
        };
        for l in removed {
            l.close();
        }
    }

    pub fn reply_in(&self, conn: &Arc<Conn>, reply: &Value) -> bool {
        let key = conn_key(conn);
        let line = self
            .lines
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|l| l.key == key)
            .cloned();
        line.is_some_and(|l| l.take_reply(reply))
    }

    pub fn has_uplink(&self) -> bool {
        !self
            .lines
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty()
    }

    pub async fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, RpcError> {
        let line = self
            .lines
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last()
            .cloned()
            .ok_or_else(|| {
                RpcError::new(
                    "unavailable",
                    "no im daemon uplink is attached to this core",
                    "ensure `h2 im daemon` is running and connected to this endpoint",
                )
            })?;
        line.call(method, params, timeout).await
    }
}

/// Internal wire handler for `$/im_uplink` on a framed `h2 connect` session.
pub fn attach(core: &Core, conn: Option<&Arc<Conn>>) -> Result<Value, RpcError> {
    let Some(conn) = conn else {
        return Err(RpcError::new(
            "needs_framed",
            "$/im_uplink requires a framed connection",
            "send hello with framed: true first",
        ));
    };
    core.im.uplink.attach_conn(conn);
    Ok(json!({"attached": true}))
}

/// Wires `im-daemon`'s `CoreMux` so every connected (and future reconnected)
/// endpoint line announces `$/im_uplink` and serves reverse `im.*` RPCs directly
/// against `im`. Must be called from within a Tokio runtime context.
pub fn install_mux_handler(im: &Arc<ImRuntime>, mux: &Arc<herdr_proto::mux::CoreMux>) {
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let im_ref = Arc::clone(im);
    mux.set_reverse_handler(
        Some(("$/im_uplink", json!({}))),
        Arc::new(move |_endpoint, method, params, responder| {
            let im = Arc::clone(&im_ref);
            let method = method.to_string();
            rt.spawn(async move {
                let res = crate::im::daemon::dispatch_rpc(&im, &method, params).await;
                responder(res.map_err(|err| {
                    json!({
                        "code": err.kind,
                        "message": err.message,
                        "hint": err.hint,
                    })
                }));
            });
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::im::config::ImPlatformKind;
    use crate::im::platform::{
        BotIdentity, BoxFuture, ConnectionStatus, PlatformCapabilities, PlatformGateway, SendOpts,
    };
    use crate::im::{ImAccountPatch, LiveAccount, default_capabilities};
    use crate::paths::Paths;

    struct CaptureGateway {
        sent: Mutex<Vec<(String, String)>>,
    }

    impl PlatformGateway for CaptureGateway {
        fn kind(&self) -> ImPlatformKind {
            ImPlatformKind::Feishu
        }
        fn capabilities(&self) -> PlatformCapabilities {
            default_capabilities(ImPlatformKind::Feishu, 3800)
        }
        fn send_text<'a>(
            &'a self,
            peer_id: &'a str,
            text: &'a str,
            _opts: SendOpts,
        ) -> BoxFuture<'a, Result<Option<String>, String>> {
            let peer = peer_id.to_string();
            let body = text.to_string();
            Box::pin(async move {
                let mut guard = self.sent.lock().unwrap();
                guard.push((peer, body));
                Ok(Some(format!("om_uplink_{}", guard.len())))
            })
        }
        fn send_typing<'a>(&'a self, _peer_id: &'a str, _active: bool) -> BoxFuture<'a, ()> {
            Box::pin(async {})
        }
        fn send_media<'a>(
            &'a self,
            _peer_id: &'a str,
            _path: &'a std::path::Path,
            _caption: Option<&'a str>,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn stop(&self) {}
    }

    #[derive(Clone)]
    struct SharedStream(Arc<crate::platform::Stream>);

    impl std::io::Read for SharedStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            (&*self.0).read(buf)
        }
    }

    impl std::io::Write for SharedStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            (&*self.0).write(buf)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            (&*self.0).flush()
        }
    }

    struct SocketDialer {
        local_sock: std::path::PathBuf,
        wsl_sock: std::path::PathBuf,
    }

    impl herdr_proto::mux::EndpointDialer for SocketDialer {
        fn dial(
            &self,
            entry: &herdr_proto::endpoints::EndpointEntry,
        ) -> Result<herdr_proto::mux::FramedIo, String> {
            let sock = if entry.name == "local" {
                &self.local_sock
            } else {
                &self.wsl_sock
            };
            let raw = Arc::new(
                crate::platform::connect(sock).map_err(|e| format!("dial {}: {e}", entry.name))?,
            );
            Ok(herdr_proto::mux::FramedIo {
                reader: Box::new(SharedStream(Arc::clone(&raw))),
                writer: Box::new(SharedStream(raw)),
                kill: Box::new(|| {}),
            })
        }
    }

    fn temp_paths(tag: &str) -> (std::path::PathBuf, Paths) {
        let root = crate::test_tmp().join(format!("h2uplink-{}-{tag}", crate::platform::random_hex()));
        let paths = Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.join("state"),
            config: root.join("cfg").join("config.toml"),
        };
        paths.create_dirs().unwrap();
        crate::im::config::ImPaths::from_paths(&paths).ensure_dirs().unwrap();
        (root, paths)
    }

    fn spawn_test_server(
        core: Arc<Core>,
        bound: crate::platform::Listener,
    ) -> tokio::task::JoinHandle<()> {
        let mut listener = crate::platform::AsyncListener::serve(bound).unwrap();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((read, write)) = accepted else { break };
                        tokio::spawn(crate::server::connection(Arc::clone(&core), read, write));
                    }
                    _ = core.stop.notified() => break,
                }
            }
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn unconfigured_wsl_core_routes_im_send_and_status_directly_over_mux_uplink() {
        let (host_root, host_paths) = temp_paths("host");
        let (wsl_root, wsl_paths) = temp_paths("wsl");

        // Spin up both cores as real socket servers (`use_im_daemon = true`),
        // with `wsl_core` having zero local IM accounts and no local im.sock.
        let host_bound = crate::platform::AsyncListener::bind(&host_paths.socket).unwrap();
        let wsl_bound = crate::platform::AsyncListener::bind(&wsl_paths.socket).unwrap();
        let host_core = Core::start(
            host_paths.clone(),
            crate::api::CoreInfo { id: "host-id".into(), name: "win-host".into() },
        )
        .unwrap();
        let wsl_core = Core::start(
            wsl_paths.clone(),
            crate::api::CoreInfo { id: "wsl-id".into(), name: "ubuntu-wsl".into() },
        )
        .unwrap();
        host_core.use_im_daemon.store(true, Ordering::SeqCst);
        wsl_core.use_im_daemon.store(true, Ordering::SeqCst);

        let host_srv = spawn_test_server(Arc::clone(&host_core), host_bound);
        let wsl_srv = spawn_test_server(Arc::clone(&wsl_core), wsl_bound);

        // Configure `im-daemon` runtime on the host with an online Feishu gateway.
        let host_im = ImRuntime::start(&host_paths);
        let acc = host_im
            .add_account(
                ImPlatformKind::Feishu,
                ImAccountPatch { name: Some("Herdr2 AI 助手".into()), ..Default::default() },
                false,
            )
            .unwrap();
        let gw = Arc::new(CaptureGateway { sent: Mutex::new(Vec::new()) });
        {
            let mut inner = host_im.inner.lock().unwrap();
            inner.live.insert(
                acc.id.clone(),
                LiveAccount {
                    status: ConnectionStatus::Online,
                    bot: Some(BotIdentity {
                        account_id: "cli_test".into(),
                        display_name: "Herdr2 AI 助手".into(),
                        username: None,
                    }),
                    gateway: Some(Arc::clone(&gw) as Arc<dyn PlatformGateway>),
                    ..Default::default()
                },
            );
        }

        // Dial both `local` and `ubuntu-wsl` from `im-daemon`'s CoreMux directly.
        let mut cfg = herdr_proto::endpoints::EndpointsConfig::with_local_default();
        cfg.endpoints.push(herdr_proto::endpoints::EndpointEntry {
            name: "ubuntu-wsl".into(),
            kind: herdr_proto::endpoints::EndpointKind::Wsl,
            enabled: true,
            distro: Some("Ubuntu".into()),
            target: None,
            via: false,
            session: None,
            core_id: None,
            host: None,
        });
        let dialer = Arc::new(SocketDialer {
            local_sock: host_paths.socket.clone(),
            wsl_sock: wsl_paths.socket.clone(),
        });
        let mux = herdr_proto::mux::CoreMux::connect(cfg, dialer, true).unwrap();
        crate::im::start_mux(&host_im, &host_paths, Arc::clone(&mux));

        // Wait for `ubuntu-wsl` to connect and attach its `$/im_uplink`.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !wsl_core.im.uplink.has_uplink() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(wsl_core.im.uplink.has_uplink(), "wsl_core must receive $/im_uplink");

        // 1. `im.status` against `wsl_core` returns the host im-daemon's Feishu bot directly!
        let call = crate::api::Call { core: &wsl_core, conn: None, plain: None };
        let status_val = crate::api::dispatch(&call, "im.status", json!({})).await.unwrap();
        assert_eq!(status_val["accounts"][0]["id"], json!("feishu"));
        assert_eq!(status_val["accounts"][0]["status"], json!("online"));

        // 2. `dispatch_im_send` on `wsl_core` (used by `h2 im send`, MCP `h2_im_send`, and Cron `notify_im`)
        //    travels directly up the CoreMux pipe to `host_im` with zero local im.sock!
        let res = crate::api::im::dispatch_im_send(
            &wsl_core,
            Some("feishu"),
            Some("oc_b24fcfc1ee395e3a729abfe1bcd7dd79"),
            "cron report via direct mux uplink",
        )
        .await
        .unwrap();
        assert!(res.ok);
        assert_eq!(res.account_id, "feishu");
        assert_eq!(res.peer_id, "oc_b24fcfc1ee395e3a729abfe1bcd7dd79");
        assert_eq!(res.message_id.as_deref(), Some("om_uplink_1"));
        assert!(
            crate::platform::connect(&wsl_paths.im_socket()).is_err(),
            "wsl_core must NOT spawn a local empty im-daemon"
        );

        let sent = gw.sent.lock().unwrap().clone();
        assert_eq!(
            sent,
            vec![(
                "oc_b24fcfc1ee395e3a729abfe1bcd7dd79".to_string(),
                "cron report via direct mux uplink".to_string()
            )]
        );

        host_im.shutdown();
        drop(mux);
        host_core.stop.notify_one();
        wsl_core.stop.notify_one();
        let _ = tokio::time::timeout(Duration::from_secs(2), host_srv).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), wsl_srv).await;
        let _ = std::fs::remove_dir_all(host_root);
        let _ = std::fs::remove_dir_all(wsl_root);
    }
}
