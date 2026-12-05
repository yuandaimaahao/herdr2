//! The direct multi-endpoint backend of [`crate::hc::Core`]: one
//! `herdr_proto::mux::CoreMux` holding the Local, WSL, and SSH lines, so the
//! app talks to every machine over one connection set. File access on remote
//! machines rides the core's pure channel-FS (`fs.read_bytes` and friends):
//! bytes travel, paths are never translated between operating systems.
//! The framed single-line connect stays as the fallback backend (and the
//! tests' mock shape); it moved here verbatim from `hc.rs`.

use crate::hc::{Attached, ConnectError, Core, Routes, RpcError, Stream};
use anyhow::{Context as _, Result, anyhow};
use herdr_proto::endpoints::{EndpointKind, EndpointsConfig};
use herdr_proto::mux::{CoreMux, MuxStreamItem, ProcessDialer};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

pub(crate) fn connect_error(stderr: &str) -> Option<ConnectError> {
    let reply: Value = serde_json::from_str(stderr.trim()).ok()?;
    let error = reply.get("error")?;
    let message = error.get("message")?.as_str()?;
    Some(ConnectError(match error.get("hint").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        Some(hint) => format!("{message}\n\n{hint}"),
        None => message.to_owned(),
    }))
}

pub(crate) fn encode(channel: u32, kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(herdr_proto::wire::HEADER + payload.len());
    out.extend_from_slice(&channel.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn read_frame(r: &mut impl Read) -> Option<(u32, u8, Vec<u8>)> {
    let mut h = [0u8; herdr_proto::wire::HEADER];
    r.read_exact(&mut h).ok()?;
    let channel = u32::from_le_bytes(h[0..4].try_into().unwrap());
    let len = u32::from_le_bytes(h[5..9].try_into().unwrap()) as usize;
    let mut payload = vec![0; len];
    r.read_exact(&mut payload).ok()?;
    Some((channel, h[4], payload))
}

/// The fallback backend: one framed `h2 connect` child, exactly as `hc.rs`
/// spoke before the mux cutover (kept verbatim, plus the mux slot).
pub(crate) fn framed_connect() -> Result<Arc<Core>> {
    let mut child = crate::spawn::command(crate::core_bin::path())
        .arg("connect")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("cannot run `h2 connect`: is herdr2-core (h2) installed?")?;
    let mut stderr = child.stderr.take().unwrap();
    let (error_tx, errors) = mpsc::channel();
    std::thread::Builder::new().name("h2-stderr".into()).spawn(move || {
        let mut captured = Vec::new();
        let mut buffer = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut buffer) {
            if n == 0 { break; }
            let _ = std::io::stderr().write_all(&buffer[..n]);
            captured.extend_from_slice(&buffer[..n.min(65536 - captured.len())]);
        }
        let _ = error_tx.send(String::from_utf8_lossy(&captured).into_owned());
    })?;
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let hello = (|| -> Result<Value> {
        stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"hello\",\"params\":{\"framed\":true}}\n")?;
        let mut line = String::new();
        reader.read_line(&mut line)?;
        serde_json::from_str(&line).context("bad hello reply from core")
    })();
    let hello = match hello {
        Ok(hello) => hello,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(error) = connect_error(&errors.recv_timeout(Duration::from_secs(1)).unwrap_or_default()) {
                return Err(error.into());
            }
            return Err(error);
        }
    };
    if let Some(err) = hello.get("error") {
        anyhow::bail!("core refused hello: {err}");
    }

    let (writer, frames) = mpsc::channel::<Vec<u8>>();
    std::thread::Builder::new().name("h2-writer".into()).spawn(move || {
        while let Ok(frame) = frames.recv() {
            if stdin.write_all(&frame).is_err() {
                break;
            }
        }
    })?;

    let routes = Arc::new(Mutex::new(Routes::default()));
    let (lost_tx, lost) = async_channel::bounded::<()>(1);
    let core = Arc::new(Core {
        hello: hello.get("result").cloned().unwrap_or(Value::Null),
        writer,
        routes: routes.clone(),
        next_id: AtomicU64::new(1),
        child: Mutex::new(Some(child)),
        lost,
        mux: None,
    });
    std::thread::Builder::new().name("h2-reader".into()).spawn(move || {
        let _lost_tx = lost_tx;
        while let Some((channel, kind, payload)) = read_frame(&mut reader) {
            let mut r = routes.lock().unwrap();
            if channel == 0 {
                let Ok(msg) = serde_json::from_slice::<Value>(&payload) else { continue };
                let Some(id) = msg.get("id").and_then(Value::as_u64) else { continue };
                if let Some(tx) = r.replies.remove(&id) {
                    let _ = tx.send(match msg.get("error") {
                        Some(e) => Err(e.clone()),
                        None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                    });
                }
                continue;
            }
            let item = match kind {
                herdr_proto::wire::DATA => Stream::Data(payload),
                herdr_proto::wire::CLOSE => Stream::Closed(serde_json::from_slice(&payload).unwrap_or(Value::Null)),
                _ => continue,
            };
            let closing = matches!(item, Stream::Closed(_));
            match r.streams.get(&channel) {
                Some(tx) => {
                    let _ = tx.try_send(item);
                }
                None => r.early.entry(channel).or_default().push(item),
            }
            if closing {
                r.automatic_input.remove(&channel);
                r.streams.remove(&channel);
            }
        }
        // The core went away: tell every pane, and fail calls still waiting.
        let mut r = routes.lock().unwrap();
        r.closed = true;
        r.untrashing.clear();
        crate::hc::UNTRASH_CVAR.notify_all();
        r.automatic_input.clear();
        for (_, tx) in r.streams.drain() {
            let _ = tx.try_send(Stream::Lost);
        }
        for (_, tx) in r.replies.drain() {
            let _ = tx.send(Err(json!({"message": "lost the core"})));
        }
    })?;
    Ok(core)
}

/// One multiplexed connection set behind an [`Arc<Core>`].
pub(crate) struct MuxCore {
    mux: Arc<CoreMux>,
    /// Closed by the mux's `on_local_lost` hook: `Core::closed()` resolves.
    pub(crate) lost: async_channel::Receiver<()>,
    endpoints_path: Option<PathBuf>,
    legacy_path: Option<PathBuf>,
    /// Disk mtimes already reflected in the mux's registry.
    mtimes: Mutex<(Option<SystemTime>, Option<SystemTime>)>,
}

/// Maps a mux/line error object onto the app's `RpcError` shape: string
/// codes (`offline`, `unknown_method`, `not_found`...) become `data.kind`
/// and a top-level `hint` moves under `data`, exactly as cores report them.
pub(crate) fn rpc_error(mut err: Value) -> RpcError {
    let patch = match err.get("code").and_then(Value::as_str) {
        Some(code) => Some((code.to_owned(), err.get("hint").and_then(Value::as_str).map(str::to_owned))),
        None => None,
    };
    if let Some((code, hint)) = patch
        && let Some(obj) = err.as_object_mut()
    {
        let data = obj.entry("data").or_insert_with(|| json!({}));
        if data.get("kind").and_then(Value::as_str).is_none() {
            data["kind"] = json!(code);
        }
        if let Some(hint) = hint {
            data["hint"] = json!(hint);
        }
    }
    RpcError(err)
}

fn mtime(path: &Option<PathBuf>) -> Option<SystemTime> {
    path.as_ref().and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
}

impl MuxCore {
    /// Connects through the user's shared `endpoints.json` (migrating the
    /// session's legacy `machines.json` on first run): local + WSL + SSH,
    /// with reconnecting supervisors per line.
    pub(crate) fn connect() -> Result<Arc<Core>> {
        let endpoints_path = herdr_proto::endpoints::default_endpoints_path();
        let legacy_path = herdr_proto::endpoints::default_legacy_machines_path();
        let cfg = if endpoints_path.as_ref().is_some_and(|p| p.exists())
            || legacy_path.as_ref().is_some_and(|p| p.exists())
        {
            match endpoints_path.as_ref().zip(legacy_path.as_ref()).map(|(ep, lg)| herdr_proto::endpoints::load_or_migrate(ep, Some(lg))) {
                Some(Ok(cfg)) => cfg,
                _ => EndpointsConfig::with_local_default(),
            }
        } else {
            EndpointsConfig::with_local_default()
        };
        let dialer = ProcessDialer { local_h2_bin: crate::core_bin::path(), ssh_bin: PathBuf::from("ssh") };
        let mux = CoreMux::connect(cfg, Arc::new(dialer), true).map_err(ConnectError)?;
        let (lost_tx, lost) = async_channel::bounded::<()>(1);
        mux.on_local_lost(Box::new(move || {
            lost_tx.close();
        }));
        let mtimes = Mutex::new((mtime(&legacy_path), mtime(&endpoints_path)));
        let hello = mux.local_hello();
        Ok(Self::into_core(Arc::new(MuxCore { mux, lost, endpoints_path, legacy_path, mtimes }), hello))
    }

    fn into_core(mux: Arc<MuxCore>, hello: Value) -> Arc<Core> {
        let (writer, _) = mpsc::channel::<Vec<u8>>();
        Arc::new(Core {
            hello,
            writer,
            routes: Arc::new(Mutex::new(Routes::default())),
            next_id: AtomicU64::new(1),
            child: Mutex::new(None),
            lost: mux.lost.clone(),
            mux: Some(mux),
        })
    }

    pub(crate) fn call_timeout(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        if method == "machine.list" && params.get("on").is_none() {
            return Ok(self.machine_list());
        }
        self.mux
            .call_timeout(method, params, timeout)
            .map_err(|e| anyhow::Error::new(rpc_error(e)).context(method.to_owned()))
    }

    /// The machine list, answered from the mux's own registry instead of a
    /// round-trip: every configured non-local endpoint paired with its live
    /// line state. First, though, the registry is re-synced if a
    /// `machines.json`/`endpoints.json` changed on disk (a machine added or
    /// removed through `h2` or another app window).
    fn machine_list(&self) -> Value {
        self.reload_endpoints_if_changed();
        let machines: Vec<Value> = self
            .mux
            .endpoints()
            .iter()
            .filter(|e| e.kind != EndpointKind::Local && e.enabled)
            .map(|e| {
                let status = self.mux.status_of(&e.name);
                let (core_id, host, version, state, why) = match &status {
                    Some(s) => (s.core_id.clone(), s.host.clone(), s.version.clone(), Some(s.state.clone()), s.error.clone()),
                    None => (None, None, None, None, None),
                };
                let target = match e.kind {
                    EndpointKind::Wsl => e.distro.as_ref().map_or_else(|| "wsl".to_string(), |d| format!("wsl:{d}")),
                    _ => e.target.clone().unwrap_or_default(),
                };
                json!({
                    "name": e.name,
                    "id": core_id.or_else(|| e.core_id.clone()).unwrap_or_default(),
                    "host": host.or_else(|| e.host.clone()).unwrap_or_default(),
                    "version": version.unwrap_or_default(),
                    "state": state.unwrap_or_else(|| "offline".into()),
                    "why": why,
                    "target": target,
                    "via": e.via,
                    "session": e.session,
                    "temporary": false,
                })
            })
            .collect();
        json!({ "machines": machines })
    }

    fn reload_endpoints_if_changed(&self) {
        let now = (mtime(&self.legacy_path), mtime(&self.endpoints_path));
        {
            let mut cached = self.mtimes.lock().unwrap_or_else(|p| p.into_inner());
            if *cached == now {
                return;
            }
            *cached = now;
        }
        // The session's legacy machines registry changed: merge it into the
        // shared `endpoints.json` first, so both stay one registry.
        if let (Some(ep), Some(lg)) = (self.endpoints_path.as_deref(), self.legacy_path.as_deref())
            && lg.exists()
            && let Ok(raw) = std::fs::read_to_string(lg)
            && let Ok(cfg) = herdr_proto::endpoints::sync_from_legacy_machines(ep, &raw)
        {
            self.mux.reload_endpoints(cfg);
            return;
        }
        if let Some(ep) = self.endpoints_path.as_deref()
            && let Ok(cfg) = herdr_proto::endpoints::load_or_migrate(ep, self.legacy_path.as_deref())
        {
            self.mux.reload_endpoints(cfg);
        }
    }

    /// One subscription: every endpoint's merged event feed (auto-credited
    /// by the mux), as `(channel 0, stream, initial snapshot)`.
    pub(crate) fn subscribe(&self) -> Result<(u32, async_channel::Receiver<Stream>, Value)> {
        let (tx, rx) = async_channel::unbounded();
        let mux = Arc::clone(&self.mux);
        let sink_id = Arc::new(AtomicU64::new(0));
        let cb_sink = Arc::clone(&sink_id);
        let on_item = Box::new(move |item: MuxStreamItem| {
            let stream = match item {
                MuxStreamItem::Data(bytes) => Stream::Data(bytes),
                MuxStreamItem::Closed(reason) => Stream::Closed(reason),
                MuxStreamItem::Lost => Stream::Lost,
            };
            if tx.try_send(stream).is_err() {
                // Nobody listens anymore: drop this sink from the mux.
                let id = cb_sink.load(Ordering::Relaxed);
                if id != 0 {
                    mux.unsubscribe_events(id);
                }
            }
        });
        let (id, snapshot) =
            self.mux.subscribe_events(on_item).map_err(|e| anyhow!("events.subscribe failed: {e}"))?;
        sink_id.store(id, Ordering::Relaxed);
        Ok((0, rx, snapshot))
    }

    /// Attaches a terminal wherever it lives (`ubuntu-wsl/t1` reaches the WSL
    /// core as plain `t1`), forwarding its stream onto the mux-local channel.
    pub(crate) fn attach(&self, terminal: &str, cols: u16, rows: u16, display: Value) -> Result<Attached> {
        let (tx, rx) = async_channel::unbounded();
        let on_item = Box::new(move |item: MuxStreamItem| {
            let stream = match item {
                MuxStreamItem::Data(bytes) => Stream::Data(bytes),
                MuxStreamItem::Closed(reason) => Stream::Closed(reason),
                MuxStreamItem::Lost => Stream::Lost,
            };
            let _ = tx.try_send(stream);
        });
        let (channel, result, _auto) = self
            .mux
            .attach_terminal(terminal, cols, rows, 2000, display, on_item)
            .map_err(|e| anyhow::Error::new(rpc_error(e)).context("terminal.attach"))?;
        Ok(Attached { channel, stream: rx, terminal: result["terminal"].clone() })
    }

    pub(crate) fn send_stream(&self, channel: u32, kind: u8, payload: &[u8]) {
        self.mux.send_stream(channel, kind, payload);
    }

    pub(crate) fn detach(&self, channel: u32) {
        self.mux.detach_stream(channel);
    }

    pub(crate) fn automatic_input(&self, channel: u32) -> bool {
        self.mux.supports_automatic_input(channel)
    }
}

/// In-memory mock endpoint cores shared with sibling tests (remote_files).
#[cfg(test)]
pub(crate) mod testkit {
    use super::*;
    use serde_json::json;
    use std::collections::{HashMap, VecDeque};
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use std::sync::{Condvar, Mutex as StdMutex};

    // ---- in-memory duplex pipe + mock h2 cores (line hello + framed) ----

    struct PipeShared {
        buf: StdMutex<VecDeque<u8>>,
        cv: Condvar,
        closed: AtomicBool,
    }

    impl PipeShared {
        fn close(&self) {
            self.closed.store(true, AtomicOrdering::Relaxed);
            self.cv.notify_all();
        }
    }

    fn pipe() -> (PipeWriter, PipeReader) {
        let shared = Arc::new(PipeShared {
            buf: StdMutex::new(VecDeque::new()),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
        });
        (PipeWriter(shared.clone()), PipeReader(shared))
    }

    struct PipeReader(Arc<PipeShared>);
    struct PipeWriter(Arc<PipeShared>);

    impl Drop for PipeWriter {
        fn drop(&mut self) {
            self.0.closed.store(true, AtomicOrdering::Relaxed);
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
                if self.0.closed.load(AtomicOrdering::Relaxed) {
                    return Ok(0);
                }
                let (guard, _) = self.0.cv.wait_timeout(q, Duration::from_millis(20)).unwrap_or_else(|p| p.into_inner());
                q = guard;
            }
        }
    }

    impl Write for PipeWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.0.closed.load(AtomicOrdering::Relaxed) {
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

    enum Reply {
        Result(Value),
        Error(Value),
    }

    /// One mock endpoint core: `fs.read_bytes` answers on every name, but the
    /// per-name `seen` log proves which core actually took each call.
    pub(crate) struct MockCore {
        name: &'static str,
        seen: StdMutex<Vec<(String, Value)>>,
        events: StdMutex<VecDeque<Value>>,
        conn_pipe: StdMutex<Option<Arc<PipeShared>>>,
        /// The endpoint's channel-FS: path -> bytes, for `fs.*` round-trips.
        pub(crate) files: StdMutex<HashMap<String, Vec<u8>>>,
    }

    impl MockCore {
        fn new(name: &'static str) -> Arc<MockCore> {
            Arc::new(MockCore {
                name,
                seen: StdMutex::new(Vec::new()),
                events: StdMutex::new(VecDeque::new()),
                conn_pipe: StdMutex::new(None),
                files: StdMutex::new(HashMap::new()),
            })
        }

        pub(crate) fn saw(&self, method: &str) -> Option<Value> {
            self.seen.lock().unwrap().iter().find(|(m, _)| m == method).map(|(_, p)| p.clone())
        }

        fn connect(self: &Arc<Self>) -> FramedIo {
            let (client_write, server_read) = pipe();
            let (server_write, client_read) = pipe();
            let kill_server_read = server_read.0.clone();
            let kill_client_read = client_read.0.clone();
            *self.conn_pipe.lock().unwrap() = Some(kill_server_read);
            let srv = self.clone();
            std::thread::Builder::new().name(format!("mock-{}", self.name)).spawn(move || srv.serve(server_read, server_write)).unwrap();
            FramedIo {
                reader: Box::new(client_read),
                writer: Box::new(client_write),
                kill: Box::new(move || {
                    kill_client_read.close();
                }),
            }
        }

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
                "result": {"id": format!("core-{}", self.name), "name": self.name, "host": self.name,
                           "version": "9.9.9-mock", "generation": 1, "framed": true,
                           "features": ["automatic_input"], "methods": ["fs.read_bytes", "fs.write_bytes", "fs.watch_next"]}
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
                let Some(method) = req.get("method").and_then(Value::as_str).map(String::from) else { continue };
                let params = req.get("params").cloned().unwrap_or(Value::Null);
                self.seen.lock().unwrap().push((method.clone(), params.clone()));
                let reply = match self.reply_for(&method, &params) {
                    Reply::Result(result) => json!({"jsonrpc": "2.0", "id": req["id"].clone(), "result": result}),
                    Reply::Error(error) => json!({"jsonrpc": "2.0", "id": req["id"].clone(), "error": error}),
                };
                if w.write_all(&herdr_proto::wire::encode(0, herdr_proto::wire::DATA, &serde_json::to_vec(&reply).unwrap())).and_then(|()| w.flush()).is_err() {
                    return;
                }
                if method == "terminal.attach" {
                    // The far terminal's first output, hot on the attach reply.
                    let _ = w.write_all(&herdr_proto::wire::encode(5, herdr_proto::wire::DATA, b"ready"));
                    let _ = w.flush();
                }
                if method == "events.subscribe" {
                    let pending: Vec<Value> = std::mem::take(&mut *self.events.lock().unwrap()).into_iter().collect();
                    for ev in pending {
                        let _ = w.write_all(&herdr_proto::wire::encode(7, herdr_proto::wire::DATA, format!("{ev}\n").as_bytes()));
                    }
                    let _ = w.flush();
                }
            }
        }

        fn reply_for(&self, method: &str, params: &Value) -> Reply {
            use base64::Engine as _;
            match method {
                "fs.read_bytes" => {
                    let store = self.files.lock().unwrap();
                    match store.get(params["path"].as_str().unwrap_or_default()) {
                        Some(bytes) => Reply::Result(json!({
                            "path": params["path"], "truncated": false,
                            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                            "bytes": bytes.len(), "total_size": bytes.len(),
                        })),
                        None => Reply::Error(json!({"code": "not_found", "message": "no such file"})),
                    }
                }
                "fs.write_bytes" => {
                    let data = params["data"].as_str().unwrap_or_default();
                    match base64::engine::general_purpose::STANDARD.decode(data) {
                        Ok(bytes) => {
                            let n = bytes.len();
                            self.files.lock().unwrap().insert(params["path"].as_str().unwrap_or_default().to_string(), bytes);
                            Reply::Result(json!({"path": params["path"], "bytes": n}))
                        }
                        Err(_) => Reply::Error(json!({"code": "invalid_params", "message": "bad base64"})),
                    }
                }
                "events.subscribe" => Reply::Result(json!({
                    "seq": 41, "agents": [{"address": "a1", "state": "live"}], "terminals": [], "channel": 7,
                })),
                "terminal.attach" => Reply::Result(json!({
                    "channel": 5, "terminal": {"address": params["terminal"]}, "automatic_input": true,
                })),
                _ => Reply::Error(json!({"code": "unknown_method", "message": format!("unknown method {method:?}")})),
            }
        }
    }

    enum Dial {
        Server(Arc<MockCore>),
        #[allow(dead_code)]
        Fail(&'static str),
    }

    struct MockDialer(StdMutex<HashMap<String, Vec<Dial>>>);

    impl herdr_proto::mux::EndpointDialer for MockDialer {
        fn dial(&self, entry: &herdr_proto::endpoints::EndpointEntry) -> Result<FramedIo, String> {
            let mut plans = self.0.lock().unwrap();
            let outcomes = plans.get_mut(&entry.name).ok_or_else(|| format!("no mock for {}", entry.name))?;
            match (!outcomes.is_empty()).then(|| outcomes.remove(0)) {
                Some(Dial::Server(s)) => Ok(s.connect()),
                Some(Dial::Fail(e)) => Err(e.to_string()),
                None => Err("mock dial plan exhausted".into()),
            }
        }
    }

    use herdr_proto::mux::FramedIo;

    fn wait_until(limit: Duration, mut ok: impl FnMut() -> bool) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed() < limit {
            if ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        ok()
    }

    /// A `Core` on the mux backend over in-memory mock cores, plus the mocks.
    pub(crate) fn mock_mux_core() -> (Arc<Core>, Arc<MockCore>, Arc<MockCore>) {
        let local = MockCore::new("local");
        let wsl = MockCore::new("ubuntu-wsl");
        let mut cfg = EndpointsConfig::with_local_default();
        cfg.upsert(herdr_proto::endpoints::EndpointEntry {
            name: "ubuntu-wsl".into(),
            kind: EndpointKind::Wsl,
            distro: Some("Ubuntu-24.04".into()),
            ..herdr_proto::endpoints::EndpointEntry::local()
        });
        cfg.upsert(herdr_proto::endpoints::EndpointEntry {
            name: "devbox".into(),
            kind: EndpointKind::Ssh,
            target: Some("zzh@10.0.0.8".into()),
            enabled: false,
            ..herdr_proto::endpoints::EndpointEntry::local()
        });
        let dialer = MockDialer(StdMutex::new(HashMap::from([
            ("local".to_string(), vec![Dial::Server(local.clone())]),
            ("ubuntu-wsl".to_string(), vec![Dial::Server(wsl.clone())]),
        ])));
        let mux = CoreMux::connect(cfg, Arc::new(dialer), true).unwrap();
        assert!(mux.wait_online("ubuntu-wsl", Duration::from_secs(5)), "wsl line must come up");
        let (lost_tx, lost) = async_channel::bounded::<()>(1);
        std::mem::forget(lost_tx);
        let mc = Arc::new(MuxCore { mux, lost, endpoints_path: None, legacy_path: None, mtimes: Mutex::new((None, None)) });
        let (writer, _) = mpsc::channel::<Vec<u8>>();
        let core = Arc::new(Core {
            hello: Value::Null,
            writer,
            routes: Arc::new(Mutex::new(Routes::default())),
            next_id: AtomicU64::new(1),
            child: Mutex::new(None),
            lost: mc.lost.clone(),
            mux: Some(mc),
        });
        (core, local, wsl)
    }

    #[test]
    fn machine_list_synthesizes_direct_endpoint_views() {
        let (core, _local, _wsl) = mock_mux_core();
        let machines = core.call("machine.list", json!({})).unwrap()["machines"]
            .as_array()
            .cloned()
            .unwrap();
        let by_name = |n: &str| machines.iter().find(|m| m["name"] == json!(n)).cloned();
        let wsl = by_name("ubuntu-wsl").expect("wsl listed");
        assert_eq!(wsl["target"], json!("wsl:Ubuntu-24.04"));
        assert_eq!(wsl["state"], json!("connected"));
        assert_eq!(wsl["temporary"], json!(false));
        assert_eq!(wsl["id"], json!("core-ubuntu-wsl"), "core id from the line hello");
        assert!(by_name("devbox").is_none(), "disabled endpoints are not offered as machines");
        assert!(by_name("local").is_none(), "the local endpoint is not a machine");
    }

    #[test]
    fn fs_read_routes_straight_to_the_named_endpoint() {
        let (core, local, wsl) = mock_mux_core();
        wsl.files.lock().unwrap().insert("/home/u/a.txt".into(), b"hello fs".to_vec());
        let v = core
            .call("fs.read_bytes", json!({"path": "/home/u/a.txt", "on": "ubuntu-wsl", "max_bytes": 4096}))
            .expect("fs.read_bytes over the wsl line");
        assert_eq!(v["path"], json!("/home/u/a.txt"), "raw path untouched");
        assert_eq!(v["truncated"], json!(false));
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD.decode(v["data"].as_str().unwrap()).unwrap();
        assert_eq!(bytes, b"hello fs", "binary bytes arrive intact");
        assert!(
            wait_until(Duration::from_secs(5), || wsl.saw("fs.read_bytes").is_some()),
            "the wsl core took the call"
        );
        assert!(local.saw("fs.read_bytes").is_none(), "local must not proxy endpoint calls");
    }

    #[test]
    fn rpc_errors_preserve_their_kind_for_the_app() {
        let (core, _local, _wsl) = mock_mux_core();
        let err = core.call("no.such.method", json!({})).unwrap_err();
        assert_eq!(crate::hc::error_kind(&err), Some("unknown_method"), "{err}");
        // A mux-synthesized error (endpoint unreachable) carries `offline`.
        let err = core.call("fs.read_bytes", json!({"path": "/x", "on": "ghost"})).unwrap_err();
        assert_eq!(crate::hc::error_kind(&err), Some("offline"), "{err}");
    }

    #[test]
    fn attach_and_subscribe_stream_with_qualified_addresses() {
        let (core, _local, wsl) = mock_mux_core();
        // Subscribe first; the merged snapshot qualifies remote records.
        let (channel, _stream, snapshot) = core.subscribe().expect("subscribe");
        assert_eq!(channel, 0);
        let agents: Vec<String> =
            snapshot["agents"].as_array().unwrap().iter().filter_map(|a| a["address"].as_str().map(String::from)).collect();
        assert!(agents.contains(&"ubuntu-wsl/a1".into()), "{agents:?}");

        // Attach a remote terminal: the far core sees the bare address...
        let attached = core.attach("ubuntu-wsl/t1", 120, 40, json!({})).expect("attach");
        assert_eq!(attached.terminal["address"], json!("ubuntu-wsl/t1"), "attach record qualified");
        assert!(
            wait_until(Duration::from_secs(5), || wsl
                .saw("terminal.attach")
                .is_some_and(|p| p["terminal"] == json!("t1"))),
            "the far core must receive the bare address"
        );
        // ...and its first output arrives on the attach's own channel.
        let item = wait_for_stream(&attached.stream);
        assert!(matches!(item, Some(Stream::Data(b)) if b == b"ready"), "attach stream must carry the far output");
        let _ = core;
    }

    /// `async_channel` has no `recv_timeout`: poll `try_recv` under a deadline.
    fn wait_for_stream(stream: &async_channel::Receiver<Stream>) -> Option<Stream> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Ok(item) = stream.try_recv() {
                return Some(item);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}
