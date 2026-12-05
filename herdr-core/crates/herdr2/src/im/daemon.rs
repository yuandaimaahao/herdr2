//! The standalone IM bot gateway daemon: one persistent `h2 im daemon`
//! process holding the Feishu/IM bot matrix over [`herdr_proto::mux::CoreMux`],
//! so bots survive `h2` core restarts without dropping WebSocket connections
//! or in-flight turns. The core's `api` layer forwards every `im.*` RPC here
//! over one JSON-RPC line on the `im.sock` endpoint.

use crate::im::config::{ImPaths, is_configured, load_config, load_secrets};
use crate::paths::Paths;
use crate::platform;
use crate::rpc::RpcError;
use serde_json::{Value, json};
use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Serves the standalone IM gateway until `im.daemon.stop`, a termination
/// signal, or a fatal bind failure. Returns the process exit code only.
pub fn run(paths: Paths) -> i32 {
    if let Err(err) = paths.create_dirs().and_then(|()| ImPaths::from_paths(&paths).ensure_dirs()) {
        eprintln!("im daemon: cannot create state directories: {err}");
        return 1;
    }
    let lock = match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.state.join("im-daemon.lock"))
    {
        Ok(lock) => lock,
        Err(err) => {
            eprintln!("im daemon: cannot open lock file: {err}");
            return 1;
        }
    };
    if !platform::try_lock(&lock) {
        // Already served: a second `h2 im daemon` is a no-op, never a fight.
        if platform::connect(&paths.im_socket()).is_ok() {
            return 0;
        }
        eprintln!("im daemon: another instance holds the lock but is not reachable");
        return 0;
    }
    // The mux's `local` line dials `h2 connect`; the core must be up first.
    if let Err(err) = crate::client::connect_or_start(&paths) {
        eprintln!("im daemon: cannot reach the h2 core: {}", err.message);
        return 1;
    }
    let cfg = match herdr_proto::endpoints::load_or_migrate(
        &paths.endpoints_file(),
        Some(&paths.state.join("machines.json")),
    ) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("im daemon: cannot load {}: {err}", paths.endpoints_file().display());
            return 1;
        }
    };
    let dialer = herdr_proto::mux::ProcessDialer {
        local_h2_bin: crate::client::exe_path().unwrap_or_else(|| PathBuf::from("h2")),
        ssh_bin: PathBuf::from("ssh"),
    };
    let mux = match herdr_proto::mux::CoreMux::connect(cfg, Arc::new(dialer), true) {
        Ok(mux) => mux,
        Err(err) => {
            eprintln!("im daemon: {err}");
            return 1;
        }
    };
    let im = crate::im::ImRuntime::start(&paths);
    let socket = paths.im_socket();
    let bound = match platform::AsyncListener::bind(&socket) {
        Ok(bound) => bound,
        Err(err) => {
            eprintln!("im daemon: cannot bind {}: {err}", socket.display());
            im.shutdown();
            return 1;
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("im daemon: cannot start the async runtime: {err}");
            im.shutdown();
            return 1;
        }
    };
    runtime.block_on(async move {
        let listener = match platform::AsyncListener::serve(bound) {
            Ok(listener) => listener,
            Err(err) => {
                eprintln!("im daemon: cannot serve {}: {err}", socket.display());
                im.shutdown();
                return;
            }
        };
        // Inside the runtime so the gateway's spawned loops have a home.
        crate::im::start_mux(&im, &paths, Arc::clone(&mux));
        serve_loop(Arc::clone(&im), listener, socket.clone()).await;
    });
    0
}

/// Accepts one one-shot JSON-RPC request per connection until `im.daemon.stop`
/// or a host termination; then shuts the gateway down and cleans the socket.
async fn serve_loop(im: Arc<crate::im::ImRuntime>, mut listener: platform::AsyncListener, socket: PathBuf) {
    // `watch` (not `Notify`): a stop sent between loop iterations is still seen.
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                match accepted {
                    Ok((read, write)) => {
                        tokio::spawn(handle_conn(Arc::clone(&im), stop_tx.clone(), read, write));
                    }
                    Err(err) => eprintln!("im daemon: accept failed: {err}"),
                }
            }
            _ = stop_rx.changed() => break,
            _ = platform::termination() => break,
        }
    }
    im.shutdown();
    platform::remove_endpoint(&socket);
}

/// One connection, one request line, one reply line, closed.
async fn handle_conn(
    im: Arc<crate::im::ImRuntime>,
    stop_tx: tokio::sync::watch::Sender<bool>,
    read: platform::AsyncRead,
    mut write: platform::AsyncWrite,
) {
    let mut read = BufReader::new(read);
    let mut line = String::new();
    let n = read.read_line(&mut line).await.unwrap_or(0);
    if n == 0 || line.trim().is_empty() {
        return;
    }
    let req: Value = match serde_json::from_str(line.trim()) {
        Ok(req) => req,
        Err(err) => {
            let reply = json!({
                "jsonrpc": "2.0", "id": Value::Null,
                "error": {"code": "invalid_params", "message": format!("not a JSON-RPC request: {err}")},
            });
            let _ = write.write_all(format!("{reply}\n").as_bytes()).await;
            let _ = write.flush().await;
            return;
        }
    };
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = if method == "im.daemon.ping" {
        Ok(json!({"ok": true, "pid": std::process::id()}))
    } else if method == "im.daemon.stop" {
        Ok(json!({"stopped": true}))
    } else {
        dispatch(&im, &method, params).await
    };
    let reply = match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(err) => json!({
            "jsonrpc": "2.0", "id": id,
            "error": {"code": err.kind, "message": err.message, "hint": err.hint},
        }),
    };
    // The reply always leaves before the daemon starts tearing down.
    let _ = write.write_all(format!("{reply}\n").as_bytes()).await;
    let _ = write.flush().await;
    if method == "im.daemon.stop" {
        let _ = stop_tx.send(true);
    }
}

/// The `im.*` method table against the daemon's own [`crate::im::ImRuntime`],
/// reusing the shared API param/result types so the wire shape cannot drift.
pub(crate) async fn dispatch_rpc(
    im: &Arc<crate::im::ImRuntime>,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    dispatch(im, method, params).await
}

/// Whether `paths`'s `im.json` contains at least one account entry.
pub(crate) fn has_local_accounts(paths: &Paths) -> bool {
    let im_paths = ImPaths::from_paths(paths);
    load_config(&im_paths).is_ok_and(|cfg| !cfg.accounts.is_empty())
}

async fn dispatch(im: &Arc<crate::im::ImRuntime>, method: &str, params: Value) -> Result<Value, RpcError> {
    use crate::api::im::{
        ImAccountAddParams, ImAccountIdParams, ImAccountUpdateParams, ImAllowlistParams, ImLogsParams, ImSendParams,
        ImTestParams,
    };
    Ok(match method {
        "im.status" => serde_json::to_value(im.status()).map_err(encode)?,
        "im.account.add" => {
            let p: ImAccountAddParams = serde_json::from_value(params).map_err(bad)?;
            serde_json::to_value(im.add_account(p.platform, p.patch, p.auto_start)?).map_err(encode)?
        }
        "im.account.update" => {
            let p: ImAccountUpdateParams = serde_json::from_value(params).map_err(bad)?;
            serde_json::to_value(im.update_account(&p.id, p.patch, p.reconnect)?).map_err(encode)?
        }
        "im.account.remove" => {
            let p: ImAccountIdParams = serde_json::from_value(params).map_err(bad)?;
            let removed = im.remove_account(&p.id)?;
            serde_json::to_value(crate::api::im::ImAccountRemoveResult { removed, id: p.id }).map_err(encode)?
        }
        "im.account.start" => {
            let p: ImAccountIdParams = serde_json::from_value(params).map_err(bad)?;
            serde_json::to_value(im.start_account(&p.id)?).map_err(encode)?
        }
        "im.account.stop" => {
            let p: ImAccountIdParams = serde_json::from_value(params).map_err(bad)?;
            serde_json::to_value(im.stop_account(&p.id)?).map_err(encode)?
        }
        "im.account.login" => {
            let p: ImAccountIdParams = serde_json::from_value(params).map_err(bad)?;
            serde_json::to_value(im.start_qr_login(&p.id)?).map_err(encode)?
        }
        "im.account.login.status" => {
            let p: ImAccountIdParams = serde_json::from_value(params).map_err(bad)?;
            serde_json::to_value(im.login_status(&p.id)?).map_err(encode)?
        }
        "im.account.login.cancel" => {
            let p: ImAccountIdParams = serde_json::from_value(params).map_err(bad)?;
            serde_json::to_value(im.cancel_login(&p.id)?).map_err(encode)?
        }
        "im.account.allowlist" => {
            let p: ImAllowlistParams = serde_json::from_value(params).map_err(bad)?;
            serde_json::to_value(im.mutate_allowlist(&p.id, &p.action, p.sender_id.as_deref())?).map_err(encode)?
        }
        "im.account.test" => {
            let p: ImTestParams = serde_json::from_value(params).map_err(bad)?;
            let peer_id = im.send_test_message(&p.id, p.text.as_deref()).await?;
            serde_json::to_value(json!({"ok": true, "peerId": peer_id})).map_err(encode)?
        }
        "im.send" => {
            let p: ImSendParams = serde_json::from_value(params).map_err(bad)?;
            serde_json::to_value(im.send_message(p.account_id.as_deref(), p.peer_id.as_deref(), &p.text).await?)
                .map_err(encode)?
        }
        "im.logs" => {
            let p: ImLogsParams = serde_json::from_value(params).map_err(bad)?;
            serde_json::to_value(json!({
                "path": im.paths.diagnostics_file.display().to_string(),
                "lines": im.diagnostics(p.lines),
            }))
            .map_err(encode)?
        }
        _ => return Err(RpcError::new("unknown_method", format!("unknown method {method:?}"), "")),
    })
}

fn bad(err: serde_json::Error) -> RpcError {
    RpcError::invalid_params(format!("invalid params: {err}"))
}

fn encode(err: serde_json::Error) -> RpcError {
    RpcError::internal(format!("cannot encode reply: {err}"))
}

/// Spawns `h2 im daemon` detached (null stdio, no console window), keeping the
/// session/socket env but stripping terminal/agent identity variables. The
/// daemon shares `paths`' session; the argument documents that contract.
pub fn spawn_detached(paths: &Paths) -> Result<(), RpcError> {
    let _ = paths;
    let exe = crate::client::exe_path()
        .ok_or_else(|| RpcError::new("internal", "cannot locate the h2 binary", "install h2 on PATH"))?;
    let mut cmd = platform::bg_command(exe);
    cmd.args(["im", "daemon"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    for var in ["H2_TERMINAL_ID", "H2_TERMINAL_SOCKET", "H2_AGENT_ID", "H2_AGENT_SOCKET"] {
        cmd.env_remove(var);
    }
    cmd.spawn().map(|_| ()).map_err(|e| RpcError::new("internal", format!("cannot spawn the im daemon: {e}"), ""))
}

/// One JSON-RPC call to the im daemon on `paths.im_socket()`. With
/// `autostart`, a daemon that is not listening yet is spawned detached and
/// given up to 5s to come online. Blocking IO runs on a dedicated thread.
pub async fn call_daemon(paths: &Paths, method: &str, params: Value, autostart: bool) -> Result<Value, RpcError> {
    let socket = paths.im_socket();
    let owned = paths.clone();
    let request = format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}));
    let method = method.to_string();
    tokio::task::spawn_blocking(move || call_daemon_blocking(&owned, socket, method, request, autostart))
        .await
        .map_err(|e| RpcError::internal(format!("im daemon call task failed: {e}")))?
}

/// Best-effort synchronous one-shot RPC to an already-running `im-daemon` (never autostarts).
pub fn call_daemon_sync_best_effort(paths: &Paths, method: &str) -> Result<Value, RpcError> {
    let socket = paths.im_socket();
    let request = format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {}}));
    call_daemon_blocking(paths, socket, method.to_string(), request, false)
}

fn call_daemon_blocking(
    paths: &Paths,
    socket: PathBuf,
    method: String,
    request: String,
    autostart: bool,
) -> Result<Value, RpcError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut spawned = false;
    let stream = loop {
        match platform::connect(&socket) {
            Ok(stream) => break stream,
            Err(_) if autostart && !spawned => {
                spawned = true;
                spawn_detached(paths)?;
            }
            Err(_) if Instant::now() >= deadline => {
                return Err(RpcError::new(
                    "unavailable",
                    format!("the im daemon is not running ({method} failed)"),
                    "it autostarts with the core when an IM bot is configured; try `h2 im daemon`",
                ));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)), // arch-guard: blocking-thread-ok (dedicated spawn_blocking worker)
        }
    };
    let mut stream = stream;
    stream
        .write_all(request.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|e| RpcError::new("unavailable", format!("cannot send to the im daemon: {e}"), ""))?;
    let mut reader = std::io::BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| RpcError::new("unavailable", format!("im daemon closed the connection: {e}"), ""))?;
    if line.trim().is_empty() {
        return Err(RpcError::new("unavailable", "the im daemon closed the connection", "retry or `h2 im daemon`"));
    }
    let reply: Value = serde_json::from_str(line.trim())
        .map_err(|e| RpcError::new("internal", format!("im daemon reply is not JSON: {e}"), ""))?;
    if let Some(err) = reply.get("error").filter(|e| !e.is_null()) {
        return Err(RpcError::new(
            err.get("code").and_then(Value::as_str).unwrap_or("internal"),
            err.get("message").and_then(Value::as_str).unwrap_or("call failed"),
            err.get("hint").and_then(Value::as_str).unwrap_or_default(),
        ));
    }
    Ok(reply.get("result").cloned().unwrap_or(Value::Null))
}

/// Starts the im daemon detached when some account is enabled and configured
/// and nobody is listening on the socket yet. Called by the core at startup.
pub fn autostart_if_configured(paths: &Paths) {
    let im_paths = ImPaths::from_paths(paths);
    let Ok(cfg) = load_config(&im_paths) else { return };
    let secrets = load_secrets(&im_paths);
    let configured = cfg
        .accounts
        .iter()
        .any(|a| a.enabled && is_configured(a, &secrets.accounts.get(&a.id).cloned().unwrap_or_default()));
    if !configured {
        return;
    }
    if platform::connect(&paths.im_socket()).is_ok() {
        return;
    }
    let owned = paths.clone();
    let _ = std::thread::Builder::new().name("im-daemon-autostart".into()).spawn(move || {
        let _ = spawn_detached(&owned);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::im::ImRuntime;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::io::{BufReader, Read, Write};
    use std::sync::Mutex;

    // ---- in-memory duplex pipe + minimal mock h2 core line ----

    struct PipeShared {
        buf: Mutex<VecDeque<u8>>,
        cv: std::sync::Condvar,
        closed: std::sync::atomic::AtomicBool,
    }

    fn pipe() -> (PipeWriter, PipeReader) {
        let shared = Arc::new(PipeShared {
            buf: Mutex::new(VecDeque::new()),
            cv: std::sync::Condvar::new(),
            closed: std::sync::atomic::AtomicBool::new(false),
        });
        (PipeWriter(shared.clone()), PipeReader(shared))
    }

    struct PipeReader(Arc<PipeShared>);
    struct PipeWriter(Arc<PipeShared>);

    impl Drop for PipeWriter {
        fn drop(&mut self) {
            self.0.closed.store(true, std::sync::atomic::Ordering::Relaxed);
            self.0.cv.notify_all();
        }
    }

    impl Read for PipeReader {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let mut q = self.0.buf.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                let n = out.len().min(q.len());
                if n > 0 {
                    for b in out[..n].iter_mut() {
                        *b = q.pop_front().unwrap();
                    }
                    return Ok(n);
                }
                if self.0.closed.load(std::sync::atomic::Ordering::Relaxed) {
                    return Ok(0);
                }
                let (guard, _) =
                    self.0.cv.wait_timeout(q, Duration::from_millis(50)).unwrap_or_else(|p| p.into_inner());
                q = guard;
            }
        }
    }

    impl Write for PipeWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.0.closed.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe closed"));
            }
            self.0.buf.lock().unwrap_or_else(|p| p.into_inner()).extend(buf.iter().copied());
            self.0.cv.notify_all();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Answers the line hello and `events.subscribe`; enough for a mux to come
    /// up against an in-memory core with an empty event snapshot.
    #[derive(Default)]
    struct StubCore;

    impl StubCore {
        fn serve(self: Arc<Self>, reader: PipeReader, writer: PipeWriter) {
            let mut r = BufReader::new(reader);
            let mut w = writer;
            let mut line = Vec::new();
            if r.read_until(b'\n', &mut line).unwrap_or(0) == 0 {
                return;
            }
            let req: Value = serde_json::from_slice(&line).unwrap_or(Value::Null);
            let hello = json!({
                "jsonrpc": "2.0", "id": req["id"].clone(),
                "result": {"id": "core-stub", "name": "stub", "host": "stub", "version": "9.9.9",
                           "generation": 1, "framed": true, "features": [], "methods": []}
            });
            if w.write_all(format!("{hello}\n").as_bytes()).and_then(|()| w.flush()).is_err() {
                return;
            }
            loop {
                let mut header = [0u8; herdr_proto::wire::HEADER];
                if r.read_exact(&mut header).is_err() {
                    return;
                }
                let Ok((ch, kind, len)) = herdr_proto::wire::decode_header(&header) else { return };
                let mut payload = vec![0u8; len];
                if r.read_exact(&mut payload).is_err() {
                    return;
                }
                if ch != 0 || kind != herdr_proto::wire::DATA {
                    continue;
                }
                let req: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
                let result = match req.get("method").and_then(Value::as_str) {
                    Some("events.subscribe") => json!({"seq": 1, "agents": [], "terminals": [], "channel": 7}),
                    _ => Value::Null,
                };
                let reply =
                    json!({"jsonrpc": "2.0", "id": req.get("id").cloned().unwrap_or(Value::Null), "result": result});
                if w.write_all(&herdr_proto::wire::encode(
                    0,
                    herdr_proto::wire::DATA,
                    &serde_json::to_vec(&reply).unwrap(),
                ))
                .and_then(|()| w.flush())
                .is_err()
                {
                    return;
                }
            }
        }
    }

    struct StubDialer;

    impl herdr_proto::mux::EndpointDialer for StubDialer {
        fn dial(&self, _entry: &herdr_proto::endpoints::EndpointEntry) -> Result<herdr_proto::mux::FramedIo, String> {
            let (client_write, server_read) = pipe();
            let (server_write, client_read) = pipe();
            std::thread::Builder::new()
                .name("im-daemon-stub-core".into())
                .spawn(move || StubCore::serve(Arc::new(StubCore), server_read, server_write))
                .unwrap();
            Ok(herdr_proto::mux::FramedIo {
                reader: Box::new(client_read),
                writer: Box::new(client_write),
                kill: Box::new(|| {}),
            })
        }
    }

    fn scratch(tag: &str) -> (PathBuf, Paths) {
        let root = crate::test_tmp().join(format!("h2imdaemon-{}-{tag}", crate::platform::random_hex()));
        let paths = Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.join("state"),
            config: root.join("cfg").join("config.toml"),
        };
        paths.create_dirs().unwrap();
        ImPaths::from_paths(&paths).ensure_dirs().unwrap();
        (root, paths)
    }

    #[tokio::test]
    async fn daemon_ipc_ping_status_stop_roundtrip() {
        let (root, paths) = scratch("ipc");
        let cfg = herdr_proto::endpoints::EndpointsConfig::with_local_default();
        let mux = herdr_proto::mux::CoreMux::connect(cfg, Arc::new(StubDialer), true).expect("mux connects");

        let im = ImRuntime::start(&paths);
        crate::im::start_mux(&im, &paths, Arc::clone(&mux));

        let socket = paths.im_socket();
        let bound = platform::AsyncListener::bind(&socket).expect("bind im socket");
        let listener = platform::AsyncListener::serve(bound).expect("serve im socket");
        let server = tokio::spawn(serve_loop(Arc::clone(&im), listener, socket.clone()));

        let ping = call_daemon(&paths, "im.daemon.ping", json!({}), false).await.expect("ping");
        assert_eq!(ping["ok"], json!(true));
        assert_eq!(ping["pid"], json!(std::process::id()));

        let status = call_daemon(&paths, "im.status", json!({}), false).await.expect("status");
        assert_eq!(status["accounts"], json!([]));
        assert_eq!(status["workspaces"], json!([]));

        let unknown = call_daemon(&paths, "im.nope", json!({}), false).await.unwrap_err();
        assert_eq!(unknown.kind, "unknown_method");

        let stopped = call_daemon(&paths, "im.daemon.stop", json!({}), false).await.expect("stop");
        assert_eq!(stopped["stopped"], json!(true));

        server.await.expect("serve loop joins after stop");
        assert!(platform::connect(&socket).is_err(), "socket endpoint must be cleaned up after stop");
        let _ = std::fs::remove_dir_all(root);
    }
}
