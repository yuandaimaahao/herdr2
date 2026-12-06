//! End-to-end mock multi-daemon tests: three in-memory `h2` servers speaking
//! the exact line-hello + 9-byte framed protocol (`local`, `ubuntu-wsl`,
//! `devbox`), one always-down SSH endpoint, and one that flaps for the
//! disconnect/reconnect test — driven through a real [`CoreMux`].

use super::*;
use crate::endpoints::EndpointsConfig;
use crate::wire::{DATA, HEADER, RESIZE, decode_header};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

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
    fn push(&self, bytes: &[u8]) {
        {
            let mut q = self.buf.lock().unwrap_or_else(|p| p.into_inner());
            q.extend(bytes.iter().copied());
        }
        self.cv.notify_all();
    }
    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.cv.notify_all();
    }
}

struct PipeReader(Arc<PipeShared>);

impl PipeReader {}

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
            let (guard, _) = self
                .0
                .cv
                .wait_timeout(q, Duration::from_millis(50))
                .unwrap_or_else(|p| p.into_inner());
            q = guard;
        }
    }
}

struct PipeWriter(Arc<PipeShared>);

impl PipeWriter {}

impl Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.0.closed.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "pipe closed",
            ));
        }
        self.0.push(buf);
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

// ---- mock h2 servers ----

struct MockServer {
    name: &'static str,
    seen: Mutex<Vec<(String, Value)>>,
    reverse_replies: Mutex<Vec<Value>>,
    frames_in: Mutex<Vec<(u32, u8, Vec<u8>)>>,
    /// Event lines drained right after `events.subscribe` answers.
    events: Mutex<VecDeque<Value>>,
    /// The pipe the server reads, so a test can cut the line.
    conn_pipe: Mutex<Option<Arc<PipeShared>>>,
    /// The pipe the server writes frames into, so a test can push reverse calls.
    out_pipe: Mutex<Option<Arc<PipeShared>>>,
}

impl MockServer {
    fn new(name: &'static str) -> Arc<MockServer> {
        Arc::new(MockServer {
            name,
            seen: Mutex::new(Vec::new()),
            reverse_replies: Mutex::new(Vec::new()),
            frames_in: Mutex::new(Vec::new()),
            events: Mutex::new(VecDeque::new()),
            conn_pipe: Mutex::new(None),
            out_pipe: Mutex::new(None),
        })
    }

    fn send_reverse(&self, req: &Value) {
        if let Some(out) = self
            .out_pipe
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            let bytes = serde_json::to_vec(req).unwrap();
            out.push(&crate::wire::encode(0, DATA, &bytes));
        }
    }

    fn seen_reverse_replies(&self) -> Vec<Value> {
        self.reverse_replies
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn queue_event(&self, ev: Value) {
        self.events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(ev);
    }

    /// Simulates the machine's network falling away.
    fn shutdown(&self) {
        if let Some(pipe) = self
            .conn_pipe
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            pipe.close();
        }
    }

    fn seen_requests(&self) -> Vec<(String, Value)> {
        self.seen.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn saw(&self, method: &str) -> Option<Value> {
        self.seen_requests()
            .into_iter()
            .find(|(m, _)| m == method)
            .map(|(_, p)| p)
    }

    fn connect_pipe(self: &Arc<Self>) -> FramedIo {
        let (client_write, server_read) = pipe();
        let (server_write, client_read) = pipe();
        let kill_server_read = server_read.0.clone();
        let kill_client_read = client_read.0.clone();
        *self.conn_pipe.lock().unwrap_or_else(|p| p.into_inner()) = Some(kill_server_read.clone());
        *self.out_pipe.lock().unwrap_or_else(|p| p.into_inner()) = Some(kill_client_read.clone());
        let srv = self.clone();
        std::thread::Builder::new()
            .name(format!("mock-{}", self.name))
            .spawn(move || srv.serve(server_read, server_write))
            .unwrap();
        FramedIo {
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
        // Line-delimited hello, exactly as the core speaks it.
        let mut line = Vec::new();
        if r.read_until(b'\n', &mut line).unwrap_or(0) == 0 {
            return;
        }
        let req: Value = serde_json::from_slice(&line).unwrap_or(Value::Null);
        let hello = json!({
            "jsonrpc": "2.0", "id": req["id"].clone(),
            "result": {
                "id": format!("core-{}", self.name), "name": self.name,
                "host": format!("{}-host", self.name), "version": "9.9.9-mock",
                "generation": 1, "framed": true, "features": [], "methods": [],
            }
        });
        if w.write_all(format!("{hello}\n").as_bytes())
            .and_then(|()| w.flush())
            .is_err()
        {
            return;
        }
        let mut events_channel: u32 = 0;
        loop {
            let mut header = [0u8; HEADER];
            if r.read_exact(&mut header).is_err() {
                return;
            }
            let Ok((ch, kind, len)) = decode_header(&header) else {
                return;
            };
            let mut payload = vec![0u8; len];
            if r.read_exact(&mut payload).is_err() {
                return;
            }
            if ch != 0 || kind != DATA {
                self.frames_in
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push((ch, kind, payload));
                continue;
            }
            let req: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
            let Some(method) = req.get("method").and_then(Value::as_str).map(String::from) else {
                if req.get("id").is_some() {
                    self.reverse_replies
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(req);
                }
                continue;
            };
            let params = req.get("params").cloned().unwrap_or(Value::Null);
            self.seen
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push((method.clone(), params.clone()));
            let result = self.reply_for(&method, &params, &mut events_channel);
            let reply = json!({"jsonrpc": "2.0", "id": req.get("id").cloned().unwrap_or(Value::Null), "result": result});
            if w.write_all(&crate::wire::encode(
                0,
                DATA,
                &serde_json::to_vec(&reply).unwrap(),
            ))
            .and_then(|()| w.flush())
            .is_err()
            {
                return;
            }
            if method == "terminal.attach" && self.name == "ubuntu-wsl" {
                // The far terminal's first output, hot on the attach reply.
                let _ = w.write_all(&crate::wire::encode(5, DATA, b"ready"));
                let _ = w.flush();
            }
            if method == "events.subscribe" {
                let pending: Vec<Value> = {
                    let mut q = self.events.lock().unwrap_or_else(|p| p.into_inner());
                    std::mem::take(&mut *q).into_iter().collect()
                };
                for ev in pending {
                    let _ = w.write_all(&crate::wire::encode(
                        events_channel,
                        DATA,
                        format!("{ev}\n").as_bytes(),
                    ));
                }
                let _ = w.flush();
            }
        }
    }

    fn reply_for(&self, method: &str, params: &Value, events_channel: &mut u32) -> Value {
        match (method, self.name) {
            ("agent.list", "local") => {
                json!({"agents": [{"address": "a1", "state": "live", "agent": "claude"}], "terminals": [], "hidden_finished": 0})
            }
            ("agent.list", "ubuntu-wsl") => {
                json!({"agents": [{"address": "t11w", "state": "live", "agent": "codex"}], "terminals": [], "hidden_finished": 1})
            }
            ("agent.list", _) => {
                json!({"agents": [{"address": "a2", "state": "live", "agent": "agy"}], "terminals": [], "hidden_finished": 0})
            }
            ("terminal.list", "local") => {
                json!({"agents": [], "terminals": [{"address": "t1", "state": "live"}], "hidden_finished": 0})
            }
            ("terminal.list", "ubuntu-wsl") => {
                json!({"agents": [], "terminals": [{"address": "t11w", "state": "live"}], "hidden_finished": 0})
            }
            ("terminal.list", _) => json!({"agents": [], "terminals": [], "hidden_finished": 0}),
            ("agent.read", _) => {
                json!({"address": params["agent"], "state": "live", "agent": "codex", "cwd": "/work"})
            }
            ("fs.read_bytes", _) => {
                json!({"path": params["path"], "data": "R0lGODlh", "bytes": 7, "total_size": 7, "truncated": false})
            }
            ("fs.write_bytes", _) => json!({"path": params["path"], "bytes": 42}),
            ("terminal.attach", _) => json!({
                "channel": 5, "terminal": {"address": params["terminal"]},
                "resize_notifications": true, "automatic_input": true,
            }),
            ("events.subscribe", "local") => {
                *events_channel = 7;
                json!({"seq": 40, "agents": [{"address": "a1", "state": "live"}], "terminals": [], "channel": 7})
            }
            ("events.subscribe", "ubuntu-wsl") => {
                *events_channel = 7;
                json!({"seq": 42, "agents": [{"address": "t11w", "state": "live"}], "terminals": [{"address": "t11w", "state": "live"}], "channel": 7})
            }
            ("events.subscribe", _) => {
                *events_channel = 7;
                json!({"seq": 44, "agents": [{"address": "a2", "state": "live"}], "terminals": [], "channel": 7})
            }
            _ => Value::Null,
        }
    }
}

// ---- dialer with per-endpoint plans ----

enum DialOutcome {
    Server(Arc<MockServer>),
    Fail(String),
}

struct MockDialer {
    plans: Mutex<HashMap<String, Vec<DialOutcome>>>,
}

impl MockDialer {
    fn with_plans(plans: HashMap<String, Vec<DialOutcome>>) -> MockDialer {
        MockDialer {
            plans: Mutex::new(plans),
        }
    }
}

impl EndpointDialer for MockDialer {
    fn dial(&self, entry: &crate::endpoints::EndpointEntry) -> Result<FramedIo, String> {
        let mut plans = self.plans.lock().unwrap_or_else(|p| p.into_inner());
        let Some(outcomes) = plans.get_mut(&entry.name) else {
            return Err(format!("no mock for {}", entry.name));
        };
        match (!outcomes.is_empty()).then(|| outcomes.remove(0)) {
            Some(DialOutcome::Server(s)) => Ok(s.connect_pipe()),
            Some(DialOutcome::Fail(e)) => Err(e),
            None => Err("mock dial plan exhausted".into()),
        }
    }
}

fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

fn registry() -> EndpointsConfig {
    let mut cfg = EndpointsConfig::with_local_default();
    cfg.upsert(crate::endpoints::EndpointEntry {
        name: "ubuntu-wsl".into(),
        kind: crate::endpoints::EndpointKind::Wsl,
        distro: Some("Ubuntu-24.04".into()),
        ..crate::endpoints::EndpointEntry::local()
    });
    cfg.upsert(crate::endpoints::EndpointEntry {
        name: "devbox".into(),
        kind: crate::endpoints::EndpointKind::Ssh,
        target: Some("zzh@10.0.0.8".into()),
        ..crate::endpoints::EndpointEntry::local()
    });
    cfg.upsert(crate::endpoints::EndpointEntry {
        name: "downbox".into(),
        kind: crate::endpoints::EndpointKind::Ssh,
        target: Some("zzh@10.9.9.9".into()),
        ..crate::endpoints::EndpointEntry::local()
    });
    cfg
}

fn event_line(agent: &str, state: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "event", "params": {"type": "status", "agent": agent, "data": {"state": state}}})
}

fn collect_data_lines(items: &[MuxStreamItem]) -> Vec<Value> {
    items
        .iter()
        .filter_map(|i| match i {
            MuxStreamItem::Data(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .flat_map(|bytes| {
            String::from_utf8_lossy(&bytes)
                .split_inclusive('\n')
                .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn three_endpoint_mux(
    local: &Arc<MockServer>,
    wsl: &Arc<MockServer>,
    devbox: &Arc<MockServer>,
) -> Arc<CoreMux> {
    let plans = HashMap::from([
        (
            "local".to_string(),
            vec![DialOutcome::Server(local.clone())],
        ),
        (
            "ubuntu-wsl".to_string(),
            vec![DialOutcome::Server(wsl.clone())],
        ),
        (
            "devbox".to_string(),
            vec![DialOutcome::Server(devbox.clone())],
        ),
        (
            "downbox".to_string(),
            vec![DialOutcome::Fail("host unreachable".into())],
        ),
    ]);
    CoreMux::connect(registry(), Arc::new(MockDialer::with_plans(plans)), true).unwrap()
}

/// A one-shot hello-only line: `banner_lines` are written before the hello
/// reply, simulating an SSH MOTD or shell rc output. Returns the client side
/// plus a flag the transport's kill switch sets.
fn banner_line(
    banner_lines: &[&[u8]],
    hello: Value,
) -> (FramedIo, Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::AtomicBool;
    let (client_write, _server_read) = pipe();
    let (mut server_write, client_read) = pipe();
    for line in banner_lines {
        server_write.write_all(line).unwrap();
    }
    server_write
        .write_all(format!("{hello}\n").as_bytes())
        .unwrap();
    let killed = Arc::new(AtomicBool::new(false));
    let flag = killed.clone();
    let io = FramedIo {
        reader: Box::new(client_read),
        writer: Box::new(client_write),
        kill: Box::new(move || flag.store(true, Ordering::Relaxed)),
    };
    (io, killed)
}

#[test]
fn line_connect_skips_ssh_banner_lines_before_hello() {
    let hello = json!({
        "jsonrpc": "2.0", "id": 0,
        "result": {"id": "core-banner", "name": "banner", "host": "b", "version": "9.9.9",
                   "generation": 1, "framed": true, "features": [], "methods": []}
    });
    let (io, killed) = banner_line(
        &[
            b"Welcome to devbox!\r\n",
            b"Last login: never\r\n",
            b"\n",
            b"not json either\r\n",
        ],
        hello,
    );
    let line = Line::connect(io).expect("banner lines are skipped before hello");
    assert_eq!(line.hello()["id"], json!("core-banner"));
    assert!(
        !killed.load(Ordering::Relaxed),
        "a good handshake must not kill the transport"
    );
}

#[test]
fn line_connect_kills_transport_when_hello_fails_or_line_dies() {
    let hello_err =
        json!({"jsonrpc": "2.0", "id": 0, "error": {"code": -3, "message": "no such core"}});
    let (io, killed) = banner_line(&[], hello_err);
    let Err(err) = Line::connect(io) else {
        panic!("a hello error reply must fail the handshake")
    };
    assert!(err.contains("hello failed"), "{err}");
    assert!(
        killed.load(Ordering::Relaxed),
        "a failed hello must kill the dialed child"
    );

    // Nothing ever answers: EOF before hello also kills. (Drop the write end
    // right away, or the pipe never EOFs and the handshake blocks forever.)
    let (client_write, _server_read) = pipe();
    let (server_write, client_read) = pipe();
    drop(server_write);
    let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = killed.clone();
    let io = FramedIo {
        reader: Box::new(client_read),
        writer: Box::new(client_write),
        kill: Box::new(move || flag.store(true, Ordering::Relaxed)),
    };
    let Err(err) = Line::connect(io) else {
        panic!("EOF before hello must fail the handshake")
    };
    assert!(err.contains("closed before hello"), "{err}");
    assert!(killed.load(Ordering::Relaxed));
}

#[test]
fn local_drop_fires_local_lost_and_reconnects_when_auto_reconnect() {
    let local = MockServer::new("local");
    let local2 = MockServer::new("local");
    let plans = HashMap::from([
        (
            "local".to_string(),
            vec![
                DialOutcome::Server(local.clone()),
                DialOutcome::Server(local2.clone()),
            ],
        ),
        (
            "downbox".to_string(),
            vec![DialOutcome::Fail("host unreachable".into())],
        ),
    ]);
    let mux = CoreMux::connect(registry(), Arc::new(MockDialer::with_plans(plans)), true).unwrap();
    assert!(mux.wait_online("local", Duration::from_secs(5)));
    assert_eq!(mux.local_hello()["id"], json!("core-local"));

    // An active sink so the reconnect can be observed re-subscribing.
    let _ = mux.subscribe_events(Box::new(|_| {})).unwrap();

    let lost = Arc::new(AtomicUsize::new(0));
    let lost_cb = lost.clone();
    mux.on_local_lost(Box::new(move || {
        lost_cb.fetch_add(1, Ordering::Relaxed);
    }));

    // While local is up, a registration records as "later".
    let up_cb = Arc::new(AtomicUsize::new(0));
    let up_flag = up_cb.clone();
    mux.on_local_lost(Box::new(move || {
        up_flag.fetch_add(1, Ordering::Relaxed);
    }));

    // The core dies; the watcher fires every queued local_lost callback...
    local.shutdown();
    assert!(
        wait_until(Duration::from_secs(10), || lost.load(Ordering::Relaxed)
            == 1),
        "local_lost must fire once"
    );
    // ...and with auto_reconnect, redials the new core instance.
    assert!(
        wait_until(Duration::from_secs(15), || mux
            .status_of("local")
            .is_some_and(|s| s.state == "connected")),
        "local must reconnect"
    );
    assert_eq!(
        mux.local_hello()["id"],
        json!("core-local"),
        "hello refreshed from the new core"
    );
    // The event feed resubscribed on the fresh line.
    assert!(
        wait_until(Duration::from_secs(5), || local2
            .seen_requests()
            .iter()
            .any(|(m, _)| m == "events.subscribe")),
        "sinks must resubscribe on the reconnected local line"
    );
    assert_eq!(
        up_cb.load(Ordering::Relaxed),
        1,
        "the other queued callback fired on the same loss"
    );
}

#[test]
fn on_local_lost_fires_immediately_when_local_is_already_down() {
    // A registry whose local entry is disabled: the mux comes up with no
    // local line at all, so a registration must fire inline, not queue.
    let mut cfg = EndpointsConfig::with_local_default();
    cfg.endpoints[0].enabled = false;
    let plans = HashMap::from([(
        "local".to_string(),
        vec![DialOutcome::Fail("never dialed".into())],
    )]);
    let mux = CoreMux::connect(cfg, Arc::new(MockDialer::with_plans(plans)), true).unwrap();
    assert!(mux.status_of("local").is_none());

    let fired = Arc::new(AtomicUsize::new(0));
    let flag = fired.clone();
    mux.on_local_lost(Box::new(move || {
        flag.fetch_add(1, Ordering::Relaxed);
    }));
    assert_eq!(
        fired.load(Ordering::Relaxed),
        1,
        "a callback for an already-down local fires inline"
    );
}

#[test]
fn missed_convergence_keeps_created_agents_of_live_endpoints() {
    let local = MockServer::new("local");
    let wsl = MockServer::new("ubuntu-wsl");
    // A brand-new agent appears on `local` right when it subscribes.
    local.queue_event(json!({
        "jsonrpc": "2.0", "method": "event",
        "params": {"type": "created", "agent": "a9", "data": {"address": "a9", "state": "live", "agent": "claude"}}
    }));
    let plans = HashMap::from([
        (
            "local".to_string(),
            vec![DialOutcome::Server(local.clone())],
        ),
        (
            "ubuntu-wsl".to_string(),
            vec![DialOutcome::Server(wsl.clone())],
        ),
        (
            "downbox".to_string(),
            vec![DialOutcome::Fail("host unreachable".into())],
        ),
    ]);
    let mux = CoreMux::connect(registry(), Arc::new(MockDialer::with_plans(plans)), true).unwrap();
    // The WSL line dials in a background supervisor; wait so the initial
    // snapshot covers both endpoints.
    assert!(mux.wait_online("ubuntu-wsl", Duration::from_secs(5)));

    let got: Arc<Mutex<Vec<MuxStreamItem>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = got.clone();
    let (_id, snapshot) = mux
        .subscribe_events(Box::new(move |item| {
            sink.lock().unwrap_or_else(|p| p.into_inner()).push(item)
        }))
        .unwrap();
    let initial: Vec<String> = snapshot["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["address"].as_str().map(String::from))
        .collect();
    let has = |addr: &str| initial.iter().any(|a| a == addr);
    assert!(has("a1") && has("ubuntu-wsl/t11w"), "{initial:?}");

    let lines_of = || {
        let items = got.lock().unwrap_or_else(|p| p.into_inner());
        collect_data_lines(&items)
    };
    // The created event flowed through and was recorded in the accumulator...
    assert!(
        wait_until(Duration::from_secs(5), || lines_of()
            .iter()
            .any(|m| m["method"] == "event" && m["params"]["agent"] == "a9")),
        "created event must arrive"
    );
    // ...now ubuntu-wsl falls away: the combined missed keeps local's a1 AND
    // the freshly created a9, but loses the dropped endpoint's records.
    wsl.shutdown();
    assert!(
        wait_until(Duration::from_secs(10), || lines_of().iter().any(|m| {
            if m["method"] != "missed" {
                return false;
            }
            let agents = m["params"]["agents"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let has = |addr: &str| agents.iter().any(|r| r["address"] == addr);
            has("a1") && has("a9") && !has("ubuntu-wsl/t11w")
        })),
        "missed after the drop must keep created agents of surviving endpoints"
    );
}

#[test]
fn fan_out_lists_merge_all_endpoints_and_report_offline_machines() {
    let local = MockServer::new("local");
    let wsl = MockServer::new("ubuntu-wsl");
    let devbox = MockServer::new("devbox");
    let mux = three_endpoint_mux(&local, &wsl, &devbox);

    assert!(
        mux.wait_online("ubuntu-wsl", Duration::from_secs(5)),
        "wsl line must come up"
    );
    assert!(
        mux.wait_online("devbox", Duration::from_secs(5)),
        "ssh line must come up"
    );

    let agents = mux
        .call_timeout("agent.list", json!({}), Duration::from_secs(5))
        .unwrap();
    let addresses: Vec<String> = agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["address"].as_str().map(String::from))
        .collect();
    assert!(addresses.contains(&"a1".into()), "{addresses:?}");
    assert!(
        addresses.contains(&"ubuntu-wsl/t11w".into()),
        "{addresses:?}"
    );
    assert!(addresses.contains(&"devbox/a2".into()), "{addresses:?}");
    assert_eq!(
        agents["hidden_finished"],
        json!(1),
        "remote hidden_finished sums in"
    );
    let machines: Vec<&str> = agents["machines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert!(
        machines.contains(&"ubuntu-wsl")
            && machines.contains(&"devbox")
            && machines.contains(&"downbox")
    );
    let down_view = agents["machines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "downbox")
        .unwrap();
    assert_eq!(
        down_view["state"],
        json!("offline"),
        "offline endpoint reported, not failed"
    );

    let terms = mux
        .call_timeout("terminal.list", json!({}), Duration::from_secs(5))
        .unwrap();
    let taddresses: Vec<String> = terms["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["address"].as_str().map(String::from))
        .collect();
    assert!(
        taddresses.contains(&"t1".into()) && taddresses.contains(&"ubuntu-wsl/t11w".into()),
        "{taddresses:?}"
    );

    // `here_only` was injected on every server, local and remote alike.
    for server in [&local, &wsl, &devbox] {
        wait_until(Duration::from_secs(5), || {
            server.saw("agent.list").is_some()
        });
        let params = server.saw("agent.list").unwrap();
        assert_eq!(
            params["here_only"],
            json!(true),
            "{} must see here_only",
            server.name
        );
    }
}

#[test]
fn direct_routing_strips_and_requalifies_targets() {
    let local = MockServer::new("local");
    let wsl = MockServer::new("ubuntu-wsl");
    let devbox = MockServer::new("devbox");
    let mux = three_endpoint_mux(&local, &wsl, &devbox);
    assert!(mux.wait_online("ubuntu-wsl", Duration::from_secs(5)));
    assert!(mux.wait_online("devbox", Duration::from_secs(5)));

    // agent.read "ubuntu-wsl/t11w" lands on the WSL core as plain "t11w"...
    let read = mux
        .call_timeout(
            "agent.read",
            json!({"agent": "ubuntu-wsl/t11w"}),
            Duration::from_secs(5),
        )
        .unwrap();
    wait_until(Duration::from_secs(5), || wsl.saw("agent.read").is_some());
    let seen = wsl.saw("agent.read").unwrap();
    assert_eq!(
        seen["agent"],
        json!("t11w"),
        "outgoing address stripped: {seen}"
    );
    // ...and its record comes back qualified.
    assert_eq!(read["address"], json!("ubuntu-wsl/t11w"), "{read}");

    // `on` routes fs.* straight to devbox with the raw Linux path untouched.
    let bytes = "aGVsbG8h";
    let wrote = mux
        .call_timeout(
            "fs.write_bytes",
            json!({"path": "/home/zzh/pic.png", "data": bytes, "on": "devbox"}),
            Duration::from_secs(5),
        )
        .unwrap();
    wait_until(Duration::from_secs(5), || {
        devbox.saw("fs.write_bytes").is_some()
    });
    let seen = devbox.saw("fs.write_bytes").unwrap();
    assert_eq!(
        seen["path"],
        json!("/home/zzh/pic.png"),
        "raw path untouched: {seen}"
    );
    assert!(seen.get("on").is_none(), "on consumed: {seen}");
    assert_eq!(wrote["path"], json!("/home/zzh/pic.png"));

    let read = mux
        .call_timeout(
            "fs.read_bytes",
            json!({"path": "/home/zzh/pic.png", "on": "devbox"}),
            Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(read["data"], json!("R0lGODlh"));
    assert!(
        local.saw("fs.write_bytes").is_none(),
        "fs calls must not touch local"
    );
    assert!(
        wsl.saw("fs.write_bytes").is_none(),
        "fs calls must not leak to wsl"
    );
}

#[test]
fn attach_terminal_streams_over_virtual_channel() {
    let local = MockServer::new("local");
    let wsl = MockServer::new("ubuntu-wsl");
    let devbox = MockServer::new("devbox");
    let mux = three_endpoint_mux(&local, &wsl, &devbox);
    assert!(mux.wait_online("ubuntu-wsl", Duration::from_secs(5)));

    let got: Arc<Mutex<Vec<MuxStreamItem>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = got.clone();
    let (mux_channel, result, auto) = mux
        .attach_terminal(
            "ubuntu-wsl/t11w",
            120,
            40,
            0,
            json!({"colors": 256}),
            Box::new(move |item| sink.lock().unwrap_or_else(|p| p.into_inner()).push(item)),
        )
        .unwrap();
    assert!(auto, "mock advertises automatic_input");
    assert!(mux.supports_automatic_input(mux_channel));
    assert_eq!(
        result["terminal"]["address"],
        json!("ubuntu-wsl/t11w"),
        "attach record qualified: {result}"
    );

    // The far core's first output arrives through the virtual channel.
    assert!(
        wait_until(Duration::from_secs(5), || got
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|i| matches!(i, MuxStreamItem::Data(b) if b == b"ready"))),
        "client must see the far terminal's output"
    );

    // Client -> far core: DATA and RESIZE go straight to the WSL server.
    mux.send_stream(mux_channel, DATA, b"ls\n");
    mux.send_stream(
        mux_channel,
        RESIZE,
        &[120u16.to_le_bytes(), 40u16.to_le_bytes()].concat(),
    );
    assert!(
        wait_until(Duration::from_secs(5), || wsl
            .frames_in
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|(ch, k, p)| *ch == 5 && *k == DATA && p == b"ls\n")),
        "server must see the typed line"
    );
    assert!(
        wsl.frames_in
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|(ch, k, p)| *ch == 5 && *k == RESIZE && p.len() == 4),
        "server must see the resize"
    );

    mux.detach_stream(mux_channel);
    assert!(
        !mux.supports_automatic_input(mux_channel),
        "detached channel is gone"
    );
}

#[test]
fn subscribe_events_merges_survives_disconnect_and_resubscribes() {
    let local = MockServer::new("local");
    let wsl = MockServer::new("ubuntu-wsl");
    let wsl2 = MockServer::new("ubuntu-wsl");
    let devbox = MockServer::new("devbox");
    wsl.queue_event(event_line("t11w", "working"));
    wsl2.queue_event(event_line("t11w", "done"));
    let plans = HashMap::from([
        (
            "local".to_string(),
            vec![DialOutcome::Server(local.clone())],
        ),
        (
            "ubuntu-wsl".to_string(),
            vec![
                DialOutcome::Server(wsl.clone()),
                DialOutcome::Fail("planned outage".into()),
                DialOutcome::Server(wsl2.clone()),
            ],
        ),
        (
            "devbox".to_string(),
            vec![DialOutcome::Server(devbox.clone())],
        ),
        (
            "downbox".to_string(),
            vec![DialOutcome::Fail("host unreachable".into())],
        ),
    ]);
    let mux = CoreMux::connect(registry(), Arc::new(MockDialer::with_plans(plans)), true).unwrap();
    assert!(mux.wait_online("ubuntu-wsl", Duration::from_secs(5)));
    assert!(mux.wait_online("devbox", Duration::from_secs(5)));

    let got: Arc<Mutex<Vec<MuxStreamItem>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = got.clone();
    let (_sink_id, snapshot) = mux
        .subscribe_events(Box::new(move |item| {
            sink.lock().unwrap_or_else(|p| p.into_inner()).push(item)
        }))
        .unwrap();
    let initial: Vec<String> = snapshot["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["address"].as_str().map(String::from))
        .collect();
    assert!(initial.contains(&"a1".into()), "{initial:?}");
    assert!(initial.contains(&"ubuntu-wsl/t11w".into()), "{initial:?}");

    let lines_of = || {
        let items = got.lock().unwrap_or_else(|p| p.into_inner());
        collect_data_lines(&items)
    };
    // A combined `missed` whose merged agents keep `local` and match `wsl_there`.
    let missed_with = |wsl_there: bool| {
        lines_of().iter().any(|m| {
            if m["method"] != "missed" {
                return false;
            }
            let agents = m["params"]["agents"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let has_wsl = agents.iter().any(|r| r["address"] == "ubuntu-wsl/t11w");
            let has_local = agents.iter().any(|r| r["address"] == "a1");
            has_local && has_wsl == wsl_there
        })
    };

    // Real-time events from ubuntu-wsl arrive qualified.
    assert!(
        wait_until(Duration::from_secs(5), || lines_of().iter().any(
            |m| m["method"] == "event" && m["params"]["agent"] == "ubuntu-wsl/t11w"
        )),
        "event must arrive qualified"
    );

    // The machine falls off the network...
    wsl.shutdown();
    // ...the sink hears a missed without the lost endpoint's records...
    assert!(
        wait_until(Duration::from_secs(10), || missed_with(false)),
        "missed after drop must keep local and lose wsl"
    );

    // ...the supervisor retries (one planned failure first) and re-subscribes...
    assert!(wait_until(Duration::from_secs(15), || wsl2
        .seen_requests()
        .iter()
        .any(|(m, _)| m == "events.subscribe")));
    // ...and a fresh combined missed snapshot includes ubuntu-wsl again.
    assert!(
        wait_until(Duration::from_secs(10), || missed_with(true)),
        "missed after reconnect must merge local + wsl"
    );
    // The new instance's live event arrives qualified too.
    assert!(
        wait_until(Duration::from_secs(10), || lines_of().iter().any(
            |m| m["method"] == "event"
                && m["params"]["agent"] == "ubuntu-wsl/t11w"
                && m["params"]["data"]["state"] == "done"
        )),
        "reconnected line's events flow"
    );
}

#[test]
fn reverse_handler_announces_on_connect_and_reconnect_and_answers_server_calls() {
    let local = MockServer::new("local");
    let wsl1 = MockServer::new("ubuntu-wsl");
    let wsl2 = MockServer::new("ubuntu-wsl");
    let plans = HashMap::from([
        (
            "local".to_string(),
            vec![DialOutcome::Server(local.clone())],
        ),
        (
            "ubuntu-wsl".to_string(),
            vec![
                DialOutcome::Server(wsl1.clone()),
                DialOutcome::Server(wsl2.clone()),
            ],
        ),
        (
            "downbox".to_string(),
            vec![DialOutcome::Fail("down".into())],
        ),
    ]);
    let mux = CoreMux::connect(registry(), Arc::new(MockDialer::with_plans(plans)), true).unwrap();
    assert!(mux.wait_online("ubuntu-wsl", Duration::from_secs(5)));

    let calls = Arc::new(Mutex::new(Vec::<(String, String, Value)>::new()));
    let calls_cb = Arc::clone(&calls);
    mux.set_reverse_handler(
        Some(("$/im_uplink", json!({"role": "im"}))),
        Arc::new(move |ep, method, params, responder| {
            calls_cb
                .lock()
                .unwrap()
                .push((ep.to_string(), method.to_string(), params.clone()));
            if method == "im.send" {
                responder(Ok(
                    json!({"ok": true, "echo": params["text"].clone(), "fromEp": ep}),
                ));
            } else {
                responder(Err(json!({"code": "unknown_method", "message": "nope"})));
            }
        }),
    );

    assert!(wait_until(Duration::from_secs(5), || {
        local.saw("$/im_uplink").is_some() && wsl1.saw("$/im_uplink").is_some()
    }));

    // Server-initiated `im.send` from ubuntu-wsl travels directly up the mux pipe and gets its reply.
    wsl1.send_reverse(&json!({
        "jsonrpc": "2.0",
        "id": 1_000_001,
        "method": "im.send",
        "params": {"peerId": "oc_chat", "text": "hello from wsl"},
    }));
    assert!(wait_until(Duration::from_secs(5), || {
        wsl1.seen_reverse_replies().iter().any(|r| {
            r["id"] == json!(1_000_001)
                && r["result"]["ok"] == json!(true)
                && r["result"]["echo"] == json!("hello from wsl")
                && r["result"]["fromEp"] == json!("ubuntu-wsl")
        })
    }));

    // Drop wsl1 -> supervisor reconnects to wsl2 -> announce fires automatically on wsl2 and reverse RPC works!
    wsl1.shutdown();
    assert!(wait_until(Duration::from_secs(10), || wsl2
        .saw("$/im_uplink")
        .is_some()));
    wsl2.send_reverse(&json!({
        "jsonrpc": "2.0",
        "id": 1_000_002,
        "method": "im.send",
        "params": {"peerId": "oc_chat", "text": "after reconnect"},
    }));
    assert!(wait_until(Duration::from_secs(5), || {
        wsl2.seen_reverse_replies()
            .iter()
            .any(|r| r["id"] == json!(1_000_002) && r["result"]["echo"] == json!("after reconnect"))
    }));
}
