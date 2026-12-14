//! Mux-backend tests: a real [`CoreMux`] over in-memory mock `h2` servers
//! (`local` + `ubuntu-wsl` + `devbox`), a mock Feishu gateway, and a scratch
//! [`BridgeHost`] — covering `/agents` across lines, channel-FS inbound and
//! outbound attachments, and persisted in-flight turn recovery.

#[allow(unused_imports)]
use super::*;
use crate::im::config::{ImAccountConfig, ImPlatformKind};
use crate::im::platform::{InboundAttachment, PlatformCapabilities};
use crate::paths::Paths;
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Read, Write};
use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Condvar, Mutex};

// ---- in-memory duplex pipe ----

struct PipeShared {
    buf: Mutex<VecDeque<u8>>,
    cv: Condvar,
    closed: std::sync::atomic::AtomicBool,
    writers: AtomicUsize,
}

impl PipeShared {
    fn new() -> Arc<PipeShared> {
        Arc::new(PipeShared {
            buf: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            closed: std::sync::atomic::AtomicBool::new(false),
            writers: AtomicUsize::new(0),
        })
    }
    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.cv.notify_all();
    }
}

struct PipeReader(Arc<PipeShared>);

impl Read for PipeReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut q = self.0.buf.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            let n = out.len().min(q.len());
            if n > 0 {
                for b in out[..n].iter_mut() {
                    *b = q.pop_front().unwrap();
                }
                return Ok(n);
            }
            if self.0.closed.load(Ordering::Relaxed) {
                return Ok(0);
            }
            let (guard, _) = self.0.cv.wait_timeout(q, Duration::from_millis(50)).unwrap_or_else(|p| p.into_inner());
            q = guard;
        }
    }
}

struct PipeWriter(Arc<PipeShared>);

impl Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.0.closed.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe closed"));
        }
        {
            let mut q = self.0.buf.lock().unwrap_or_else(|p| p.into_inner());
            q.extend(buf.iter().copied());
        }
        self.0.cv.notify_all();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        if self.0.writers.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.0.close();
        }
    }
}

fn pipe() -> (PipeWriter, PipeReader) {
    let shared = PipeShared::new();
    shared.writers.store(1, Ordering::Relaxed);
    (PipeWriter(shared.clone()), PipeReader(shared))
}

// ---- mock h2 server (line-hello + framed protocol) ----

struct MockServer {
    name: &'static str,
    seen: Mutex<Vec<(String, Value)>>,
    conn_pipe: Mutex<Option<Arc<PipeShared>>>,
}

impl MockServer {
    fn new(name: &'static str) -> Arc<MockServer> {
        Arc::new(MockServer { name, seen: Mutex::new(Vec::new()), conn_pipe: Mutex::new(None) })
    }

    fn saw(&self, method: &str) -> Option<Value> {
        self.seen.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(m, _)| m == method).map(|(_, p)| p.clone())
    }

    fn connect(self: &Arc<Self>) -> herdr_proto::mux::FramedIo {
        let (client_write, server_read) = pipe();
        let (server_write, client_read) = pipe();
        let kill_server_read = server_read.0.clone();
        let kill_client_read = client_read.0.clone();
        *self.conn_pipe.lock().unwrap_or_else(|p| p.into_inner()) = Some(kill_server_read.clone());
        let srv = self.clone();
        std::thread::Builder::new()
            .name(format!("muxb-{}", self.name))
            .spawn(move || srv.serve(server_read, server_write))
            .unwrap();
        herdr_proto::mux::FramedIo {
            reader: Box::new(client_read),
            writer: Box::new(client_write),
            kill: Box::new(move || {
                kill_server_read.close();
                kill_client_read.close();
            }),
        }
    }

    fn serve(self: Arc<Self>, reader: PipeReader, writer: PipeWriter) {
        let mut r = std::io::BufReader::new(reader);
        let mut w = writer;
        let mut line = Vec::new();
        if r.read_until(b'\n', &mut line).unwrap_or(0) == 0 {
            return;
        }
        let req: Value = serde_json::from_slice(&line).unwrap_or(Value::Null);
        let hello = json!({
            "jsonrpc": "2.0", "id": req["id"].clone(),
            "result": {"id": format!("core-{}", self.name), "name": self.name, "host": self.name,
                       "version": "9.9.9-muxb", "generation": 1, "framed": true, "features": [], "methods": []}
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
            self.seen.lock().unwrap_or_else(|p| p.into_inner()).push((method.clone(), req["params"].clone()));
            let reply = json!({
                "jsonrpc": "2.0", "id": req.get("id").cloned().unwrap_or(Value::Null),
                "result": self.reply_for(&method, req.get("params").cloned().unwrap_or(Value::Null)),
            });
            if w.write_all(&herdr_proto::wire::encode(0, herdr_proto::wire::DATA, &serde_json::to_vec(&reply).unwrap()))
                .and_then(|()| w.flush())
                .is_err()
            {
                return;
            }
        }
    }

    fn reply_for(&self, method: &str, params: Value) -> Value {
        let provider = if self.name == "ubuntu-wsl" { "agy" } else { "claude" };
        let session_meta =
            json!({"provider": provider, "model": format!("model-{provider}"), "reasoning_effort": "high"});
        match (method, self.name) {
            ("agent.list", "local") => {
                json!({"agents": [{"address": "a1", "state": "live", "agent": "claude", "agent_type": "claude", "model": "claude-opus-4-6", "effort": "high", "cwd": "/work/claude", "turn": 3, "status": {"state": "idle"}}], "terminals": [], "hidden_finished": 0, "machines": []})
            }
            ("agent.list", "ubuntu-wsl") => {
                json!({"agents": [{"address": "t11w", "state": "live", "agent": "agy", "agent_type": "agy", "model": "gemini-4-carbon", "effort": "xhigh", "cwd": "/home/dev/proj", "turn": 7, "status": {"state": "working"}}], "terminals": [], "hidden_finished": 0, "machines": []})
            }
            ("agent.list", _) => {
                json!({"agents": [{"address": "a2", "state": "live", "agent": "claude", "agent_type": "claude", "model": "claude-sonnet-5-5", "effort": "low", "cwd": "/repo", "turn": 2, "status": {"state": "idle"}}], "terminals": [], "hidden_finished": 0, "machines": []})
            }
            ("terminal.list", "ubuntu-wsl") => {
                json!({"agents": [], "terminals": [{"address": "t11w", "state": "live", "agent_type": "codex", "model": "gpt-5.4", "effort": "high", "cwd": "/home/zzh/app", "turn": 6, "argv": ["codex", "--model", "gpt-5.4"], "status": {"state": "idle"}}], "hidden_finished": 0, "machines": []})
            }
            ("terminal.list", _) => json!({"agents": [], "terminals": [], "hidden_finished": 0, "machines": []}),
            ("agent.get", _) => {
                json!({"address": params["agent"], "state": "live", "turn": 4, "status": {"state": "idle"}})
            }
            ("agent.read", _) => json!({
                "address": params["agent"], "state": "live", "turn": 4,
                "text": "最终回复：图表已生成完毕。",
                "session_meta": session_meta,
            }),
            ("terminal.get", _) => {
                json!({"address": params["terminal"], "state": "live", "turn": 6, "status": {"state": "idle"}})
            }
            ("terminal.read", _) => json!({"terminal": params["terminal"], "text": "", "lines": 0}),
            ("agent.put", _) => {
                json!({"path": format!("/home/zzh/inbox/{}", params["name"].as_str().unwrap_or_default()), "bytes": 128})
            }
            ("terminal.put", _) => {
                json!({"path": format!("/home/zzh/inbox/{}", params["name"].as_str().unwrap_or_default()), "bytes": 128})
            }
            ("agent.send", _) => json!({"turn": 8, "sent": true}),
            ("terminal.run", _) => json!({"address": "t99", "cwd": params["cwd"].clone()}),
            ("terminal.wait", _) => json!({"state": "idle"}),
            ("terminal.send", _) => json!({"turn": 7, "started": true}),
            ("events.subscribe", _) => json!({"seq": 9, "agents": [], "terminals": [], "channel": 7}),
            ("fs.read_bytes", "ubuntu-wsl") => {
                let bytes = b"\x89PNG chart-bytes";
                let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                json!({"path": params["path"], "data": data, "bytes": bytes.len(), "total_size": bytes.len(), "truncated": false})
            }
            ("fs.read_bytes", _) => {
                json!({"path": params["path"], "data": "", "bytes": 0, "total_size": 0, "truncated": false})
            }
            _ => Value::Null,
        }
    }
}

struct MockDialer {
    plans: Mutex<HashMap<String, Arc<MockServer>>>,
}

use herdr_proto::mux::CoreMux;

impl herdr_proto::mux::EndpointDialer for MockDialer {
    fn dial(&self, entry: &herdr_proto::endpoints::EndpointEntry) -> Result<herdr_proto::mux::FramedIo, String> {
        match self.plans.lock().unwrap_or_else(|p| p.into_inner()).get(&entry.name) {
            Some(server) => Ok(server.connect()),
            None => Err(format!("no mock for {}", entry.name)),
        }
    }
}

// ---- mock Feishu gateway + bridge host ----

#[derive(Default)]
struct MockGateway {
    texts: Mutex<Vec<String>>,
    media: Mutex<Vec<(PathBuf, Vec<u8>)>>,
}

impl PlatformGateway for MockGateway {
    fn stop(&self) {}
    fn kind(&self) -> ImPlatformKind {
        ImPlatformKind::Feishu
    }
    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            supports_group: true,
            supports_media: true,
            supports_typing: true,
            supports_streaming: false,
            supports_buttons: false,
            supports_qr_login: false,
            max_message_chars: 4000,
        }
    }
    fn send_text<'a>(
        &'a self,
        _peer_id: &'a str,
        text: &'a str,
        _opts: SendOpts,
    ) -> crate::im::platform::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            self.texts.lock().unwrap_or_else(|p| p.into_inner()).push(text.to_string());
            Ok(Some(format!("msg-{}", self.texts.lock().unwrap_or_else(|p| p.into_inner()).len())))
        })
    }
    fn send_typing<'a>(&'a self, _peer_id: &'a str, _active: bool) -> crate::im::platform::BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn send_media<'a>(
        &'a self,
        _peer_id: &'a str,
        path: &'a Path,
        _caption: Option<&'a str>,
    ) -> crate::im::platform::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let bytes = std::fs::read(path).unwrap_or_default();
            self.media.lock().unwrap_or_else(|p| p.into_inner()).push((path.to_path_buf(), bytes));
            Ok(())
        })
    }
}

struct MockHost {
    cfg: ImAccountConfig,
    gw: Arc<MockGateway>,
    target: Mutex<Option<String>>,
    im_paths: ImPaths,
}

impl BridgeHost for MockHost {
    fn account_config(&self, _account_id: &str) -> Option<ImAccountConfig> {
        Some(self.cfg.clone())
    }
    fn authorize_sender(&self, _account_id: &str, _sender_id: &str) {}
    fn set_active_target(&self, _account_id: &str, _peer_id: &str, target: Option<String>, _pinned: bool) {
        *self.target.lock().unwrap_or_else(|p| p.into_inner()) = target;
    }
    fn active_target(&self, _account_id: &str, _peer_id: &str) -> Option<String> {
        self.target.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    fn is_peer_target_pinned(&self, _account_id: &str, _peer_id: &str) -> bool {
        true
    }
    fn last_peer_id(&self, _account_id: &str) -> Option<String> {
        Some("peer1".into())
    }
    fn remember_peer(&self, _account_id: &str, _peer_id: &str) {}
    fn workspaces(&self) -> Vec<String> {
        Vec::new()
    }
    fn add_workspace(&self, _path: String) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn update_account_defaults(
        &self,
        _account_id: &str,
        _preset: Option<Option<String>>,
        _model: Option<Option<String>>,
    ) {
    }
    fn gateway(&self, _account_id: &str) -> Option<Arc<dyn PlatformGateway>> {
        Some(self.gw.clone())
    }
    fn always_notify_account_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn peers_bound_to_target(&self, _target_addr: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn paths(&self) -> &ImPaths {
        &self.im_paths
    }
}

// ---- fixtures ----

fn scratch(tag: &str) -> (PathBuf, Paths) {
    let root = crate::test_tmp().join(format!("h2muxb-{}-{tag}", crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("cfg").join("config.toml"),
    };
    paths.create_dirs().unwrap();
    (root, paths)
}

fn build_mux() -> (Arc<CoreMux>, Arc<MockServer>, Arc<MockServer>, Arc<MockServer>) {
    let local = MockServer::new("local");
    let wsl = MockServer::new("ubuntu-wsl");
    let devbox = MockServer::new("devbox");
    let mut cfg = herdr_proto::endpoints::EndpointsConfig::with_local_default();
    cfg.upsert(herdr_proto::endpoints::EndpointEntry {
        name: "ubuntu-wsl".into(),
        kind: herdr_proto::endpoints::EndpointKind::Wsl,
        distro: Some("Ubuntu-24.04".into()),
        ..herdr_proto::endpoints::EndpointEntry::local()
    });
    cfg.upsert(herdr_proto::endpoints::EndpointEntry {
        name: "devbox".into(),
        kind: herdr_proto::endpoints::EndpointKind::Ssh,
        target: Some("zzh@10.0.0.8".into()),
        ..herdr_proto::endpoints::EndpointEntry::local()
    });
    let dialer = MockDialer {
        plans: Mutex::new(HashMap::from([
            ("local".to_string(), local.clone()),
            ("ubuntu-wsl".to_string(), wsl.clone()),
            ("devbox".to_string(), devbox.clone()),
        ])),
    };
    let mux = CoreMux::connect(cfg, Arc::new(dialer), true).unwrap();
    assert!(mux.wait_online("ubuntu-wsl", Duration::from_secs(5)), "WSL line must come up");
    assert!(mux.wait_online("devbox", Duration::from_secs(5)), "SSH line must come up");
    (mux, local, wsl, devbox)
}

fn feishu_cfg() -> ImAccountConfig {
    let mut cfg = ImAccountConfig::new("feishu".into(), ImPlatformKind::Feishu, Some("Bot".into()));
    cfg.allow_from = vec!["ou_user".into()];
    cfg.default_executor = "cli".into();
    cfg
}

type BridgeFixture = (Arc<ConversationBridge>, Arc<MockGateway>, Arc<MockServer>, PathBuf, ImPaths, PathBuf);

fn bridge_fixture(tag: &str, live: &Value) -> BridgeFixture {
    let (mux, _local, wsl, _devbox) = build_mux();
    let (root, paths) = scratch(tag);
    let im_paths = ImPaths::from_paths(&paths);
    im_paths.ensure_dirs().unwrap();
    let gw = Arc::new(MockGateway::default());
    let live_cache = Arc::new(Mutex::new(herdr_proto::events::EventLines::new(live)));
    let host: Arc<dyn BridgeHost> =
        Arc::new(MockHost { cfg: feishu_cfg(), gw: gw.clone(), target: Mutex::new(None), im_paths: im_paths.clone() });
    let bridge =
        ConversationBridge::new_mux(mux, root.join("cfg").join("config.toml"), paths.state.clone(), live_cache, host);
    (bridge, gw, wsl, paths.state.clone(), im_paths, root)
}

fn wait_for(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

fn live_snapshot() -> Value {
    json!({
        "seq": 1,
        "agents": [
            {"address": "a1", "state": "live", "agent": "claude", "agent_type": "claude", "model": "claude-opus-4-6", "effort": "high", "cwd": "/work/claude", "turn": 3, "status": {"state": "idle"}, "labels": {}},
            {"address": "ubuntu-wsl/t11w", "state": "live", "agent": "agy", "agent_type": "agy", "model": "gemini-4-carbon", "effort": "xhigh", "cwd": "/home/dev/proj", "turn": 7, "status": {"state": "working"}, "labels": {}},
            {"address": "devbox/a2", "state": "live", "agent": "claude", "agent_type": "claude", "model": "claude-sonnet-5-5", "effort": "low", "cwd": "/repo", "turn": 2, "status": {"state": "idle"}, "labels": {}},
        ],
        "terminals": [
            {"address": "ubuntu-wsl/t11w", "state": "live", "agent_type": "codex", "model": "gpt-5.4", "effort": "high", "cwd": "/home/zzh/app", "turn": 6, "argv": ["codex", "--model", "gpt-5.4"], "status": {"state": "idle"}, "labels": {}},
        ],
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn mux_agents_lists_sessions_with_full_metadata() {
    let (bridge, _gw, _wsl, _state, _im, _root) = bridge_fixture("agents", &live_snapshot());
    let sessions = futures_block_on(bridge.collect_sessions_mux());
    let find = |addr: &str| sessions.iter().find(|s| s.address == addr).unwrap();
    let a1 = find("a1");
    assert_eq!(a1.agent_type.as_deref(), Some("claude"));
    assert_eq!(a1.model.as_deref(), Some("claude-opus-4-6"));
    assert_eq!(a1.effort.as_deref(), Some("high"));
    let wsl = find("ubuntu-wsl/t11w");
    assert_eq!(wsl.agent_type.as_deref(), Some("agy"));
    assert_eq!(wsl.model.as_deref(), Some("gemini-4-carbon"));
    assert_eq!(wsl.effort.as_deref(), Some("xhigh"));
    let dev = find("devbox/a2");
    assert_eq!(dev.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(dev.effort.as_deref(), Some("low"));
    // The fixed Feishu reply header carries the resolved working directory too.
    assert!(
        bridge.decorate_feishu_reply(&feishu_cfg(), "a1", "ok").contains("｜ **工作路径** `/work/claude`"),
        "Feishu header must include 工作路径: {:?}",
        bridge.decorate_feishu_reply(&feishu_cfg(), "a1", "ok")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn mux_attachments_stage_inbound_and_fetch_outbound_over_lines() {
    let (bridge, gw, wsl, _state, im_paths, _root) = bridge_fixture("attach", &live_snapshot());
    bridge.host.set_active_target("feishu", "peer1", Some("ubuntu-wsl/t11w".into()), true);

    // Inbound: an image attachment rides the WSL line via terminal.put and
    // the terminal.send text gains the remote staging path.
    let img = im_paths.media_dir.join("inbound.png");
    std::fs::write(&img, b"\x89PNG fake image bytes").unwrap();
    let msg = InboundMessage {
        account_id: "feishu".into(),
        peer_id: "peer1".into(),
        sender_id: "ou_user".into(),
        sender_name: Some("user".into()),
        is_group: false,
        message_id: "m1".into(),
        thread_id: None,
        text: "看这张图".into(),
        attachments: vec![InboundAttachment {
            kind: "image".into(),
            name: "shot.png".into(),
            mime_type: Some("image/png".into()),
            local_path: img.clone(),
            bytes: 20,
        }],
    };
    bridge.handle_message(msg).await;
    assert!(
        wait_for(Duration::from_secs(5), || wsl.saw("terminal.put").is_some()),
        "terminal.put must run on the WSL line"
    );
    let put = wsl.saw("terminal.put").unwrap();
    assert_eq!(put["terminal"], json!("t11w"), "router strips the line prefix");
    assert_eq!(put["name"], json!("shot.png"));
    assert!(
        wait_for(Duration::from_secs(5), || wsl.saw("terminal.send").is_some()),
        "terminal.send must follow the staged attachment"
    );
    let send = wsl.saw("terminal.send").unwrap();
    let sent_text = send["text"].as_str().unwrap_or_default();
    assert!(sent_text.contains("[附件: /home/zzh/inbox/shot.png]"), "{sent_text}");

    // Outbound: a [SEND_FILE] directive on a remote target is fetched over
    // fs.read_bytes on the same line and delivered as IM media.
    let gw_dyn: Arc<dyn PlatformGateway> = gw.clone();
    let delivered = bridge
        .deliver_send_file_directive(&gw_dyn, "peer1", "ubuntu-wsl/t11w", "/home/zzh/chart.png", Some("/home/zzh/app"))
        .await;
    assert!(delivered.is_ok(), "{delivered:?}");
    assert!(
        wait_for(Duration::from_secs(5), || wsl.saw("fs.read_bytes").is_some()),
        "fs.read_bytes must run on the WSL line"
    );
    let fetch = wsl.saw("fs.read_bytes").unwrap();
    assert_eq!(fetch["path"], json!("/home/zzh/chart.png"), "raw path untouched");
    assert!(fetch.get("on").is_none(), "on consumed by the router: {fetch}");
    let media = gw.media.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert!(!media.is_empty(), "media delivered");
    assert!(
        media.iter().any(|(_, bytes)| bytes == &b"\x89PNG chart-bytes".to_vec()),
        "fetched bytes round-trip: {media:?}"
    );
    assert!(
        media.iter().all(|(p, _)| p.to_string_lossy() != img.to_string_lossy()),
        "delivered from a fresh temp file, not the inbound one"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn inflight_turns_persist_and_recover_with_feishu_header() {
    let live = live_snapshot();
    let (mux, _l, _w, _d) = build_mux();
    let (root, paths) = scratch("inflight");
    let im_paths = ImPaths::from_paths(&paths);
    im_paths.ensure_dirs().unwrap();
    let gw = Arc::new(MockGateway::default());
    let live_cache = Arc::new(Mutex::new(herdr_proto::events::EventLines::new(&live)));
    let host: Arc<dyn BridgeHost> =
        Arc::new(MockHost { cfg: feishu_cfg(), gw: gw.clone(), target: Mutex::new(None), im_paths: im_paths.clone() });
    let bridge = ConversationBridge::new_mux(
        mux,
        root.join("cfg").join("config.toml"),
        paths.state.clone(),
        live_cache,
        Arc::clone(&host),
    );

    // An ACP turn on a remote agent starts; the store records it.
    let cfg = feishu_cfg();
    let gw_dyn: Arc<dyn PlatformGateway> = gw.clone();
    bridge.register_active_turn(&cfg, &gw_dyn, "peer1", "ubuntu-wsl/a9", 3).await;
    let inflight = paths.state.with_file_name("im.inflight.json");
    let raw = std::fs::read_to_string(&inflight).unwrap();
    assert!(raw.contains("ubuntu-wsl/a9") && raw.contains("\"is_pty\": false"), "{raw}");

    // A fresh bridge (restart) recovers the completed turn and delivers the
    // reply decorated with the 5-field Feishu header. Same state dir, new mux.
    let (mux2, _l2, _w2, _d2) = build_mux();
    assert!(mux2.wait_online("ubuntu-wsl", Duration::from_secs(5)), "recovered mux WSL line must be online");
    let live_cache2 = Arc::new(Mutex::new(herdr_proto::events::EventLines::new(&live)));
    let recovered =
        ConversationBridge::new_mux(mux2, root.join("cfg").join("config.toml"), paths.state.clone(), live_cache2, host);
    recovered.recover_inflight_turns().await;
    let texts = gw.texts.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert!(
        texts.iter().any(|t| t.contains("最终回复")
            && t.contains("`agy`")
            && t.contains("`model-agy`")
            && t.contains("`high`")
            && t.contains("**工作路径**")),
        "recovered reply with the 5-field header: {texts:?}"
    );
    let after = std::fs::read_to_string(&inflight).unwrap_or_default();
    assert!(!after.contains("ubuntu-wsl/a9"), "completed turn cleared: {after}");
}

#[tokio::test(flavor = "multi_thread")]
async fn mux_cmd_new_cli_local_dispatches_prompt_over_rpc_and_sets_herdr_name() {
    let live = live_snapshot();
    let (mux, local, _wsl, _dev) = build_mux();
    let (root, paths) = scratch("cmd-new-cli-local");
    let im_paths = ImPaths::from_paths(&paths);
    im_paths.ensure_dirs().unwrap();
    let gw = Arc::new(MockGateway::default());
    let live_cache = Arc::new(Mutex::new(herdr_proto::events::EventLines::new(&live)));
    let mut cfg = feishu_cfg();
    cfg.default_executor = "cli".into();
    cfg.default_preset = Some("agy".into());
    cfg.default_cwd = Some(root.display().to_string());
    let host: Arc<dyn BridgeHost> =
        Arc::new(MockHost { cfg, gw: gw.clone(), target: Mutex::new(None), im_paths: im_paths.clone() });
    let bridge = ConversationBridge::new_mux(
        mux,
        root.join("cfg").join("config.toml"),
        paths.state.clone(),
        live_cache,
        Arc::clone(&host),
    );

    let msg = InboundMessage {
        account_id: "feishu".into(),
        peer_id: "peer1".into(),
        sender_id: "ou_user".into(),
        sender_name: Some("user".into()),
        is_group: false,
        message_id: "m-new".into(),
        thread_id: None,
        text: "/new --name feishu-bot 修复登录问题".into(),
        attachments: Vec::new(),
    };
    bridge.handle_message(msg).await;

    assert!(
        wait_for(Duration::from_secs(5), || local.saw("terminal.run").is_some()),
        "terminal.run must run on the local line"
    );
    let run_params = local.saw("terminal.run").unwrap();
    assert_eq!(run_params["keep"], json!(true));
    assert_eq!(run_params["no_parent"], json!(true));
    assert_eq!(run_params["name"], json!("feishu-bot"));
    assert_eq!(run_params["labels"]["herdr.name"], json!("feishu-bot"));

    assert!(
        wait_for(Duration::from_secs(5), || local.saw("terminal.send").is_some()),
        "terminal.send must deliver initial prompt over RPC in Mux mode without panicking"
    );
    let send_params = local.saw("terminal.send").unwrap();
    assert_eq!(send_params["terminal"], json!("t99"));
    assert_eq!(send_params["text"], json!("修复登录问题"));
}
