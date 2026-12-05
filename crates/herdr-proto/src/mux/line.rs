//! One framed `h2 connect` line: line-delimited `hello` handshake, then
//! 9-byte frames — JSON-RPC on channel 0, stream bytes on channel > 0.
//!
//! Plain std threads only: a writer thread drains an mpsc of encoded frames,
//! a reader thread decodes frames, routes replies by id to parked callbacks,
//! and feeds stream channels (early frames buffer until their `attach` /
//! `subscribe` reply registers the receiver). Works the same under GPUI or
//! Tokio; callers park a callback and never block a runtime thread.

use crate::endpoints::EndpointKind;
use crate::mux::dial::FramedIo;
use crate::wire::{self, DATA, HEADER};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Non-JSON lines tolerated before the `hello` reply (SSH MOTDs, shell rc output).
const BANNER_LIMIT: usize = 32;

/// One endpoint's registry-facing status, in the JSON shape clients know
/// from a `MachineView`: `state` is `connected`, `connecting`, or `offline`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EndpointStatusView {
    pub name: String,
    pub kind: EndpointKind,
    pub state: String,
    pub version: Option<String>,
    pub host: Option<String>,
    pub core_id: Option<String>,
    pub error: Option<String>,
}

/// One item of a stream channel: output bytes, the channel's close reason,
/// or the line itself going away.
#[derive(Clone, Debug)]
pub enum MuxStreamItem {
    Data(Vec<u8>),
    Closed(Value),
    Lost,
}

/// How a stream channel's items reach their owner.
pub enum StreamSink {
    Callback(Box<dyn FnMut(MuxStreamItem) + Send>),
    Channel(std::sync::mpsc::Sender<MuxStreamItem>),
}

impl StreamSink {
    fn deliver(&mut self, item: MuxStreamItem) {
        match self {
            StreamSink::Callback(cb) => cb(item),
            StreamSink::Channel(tx) => {
                let _ = tx.send(item);
            }
        }
    }
}

/// Callback invoked by a [`LineReverseHandler`] to reply to a server-initiated
/// JSON-RPC request on channel 0 (`Ok(result)` or `Err(error_object)`).
pub type ReverseResponder = Box<dyn FnOnce(Result<Value, Value>) + Send>;

/// Handles server-initiated JSON-RPC requests/notifications on channel 0.
pub type LineReverseHandler = Arc<dyn Fn(&str, Value, ReverseResponder) + Send + Sync>;

/// One live line to a core. Cheap to clone; dropping the last handle of a
/// healthy line tears it down (pending calls fail, streams go `Lost`, and
/// the transport's kill switch runs).
#[derive(Clone)]
pub struct Line {
    shared: Arc<LineShared>,
}

struct LineShared {
    next_id: AtomicU64,
    closed: AtomicBool,
    hello: Mutex<Value>,
    frames: Mutex<Option<std::sync::mpsc::Sender<Vec<u8>>>>,
    pending: Mutex<HashMap<u64, Box<dyn FnOnce(Result<Value, Value>) + Send>>>,
    reverse: Mutex<Option<LineReverseHandler>>,
    streams: Mutex<HashMap<u32, StreamSink>>,
    /// Frames that arrived before their channel's RPC reply registered a sink.
    early: Mutex<HashMap<u32, Vec<MuxStreamItem>>>,
    kill: Mutex<Box<dyn FnMut() + Send>>,
}

impl Line {
    /// Wraps an already-connected [`FramedIo`], performs the `hello`
    /// handshake (`framed: true`), and starts the reader/writer threads.
    /// The result object the core reported is kept as [`Line::hello`]. Up to
    /// [`BANNER_LIMIT`] non-JSON lines (an SSH MOTD) are skipped before the
    /// reply; every handshake failure runs the transport's kill switch, so a
    /// dialed child process never leaks.
    pub fn connect(io: FramedIo) -> Result<Line, String> {
        let FramedIo {
            reader,
            mut writer,
            kill,
        } = io;
        let mut kill = kill;
        // Line-delimited handshake before the connection switches to frames.
        let hello_req =
            json!({"jsonrpc": "2.0", "id": 0, "method": "hello", "params": {"framed": true}});
        if let Err(e) = writer
            .write_all(format!("{hello_req}\n").as_bytes())
            .and_then(|()| writer.flush())
        {
            (kill)();
            return Err(format!("cannot send hello: {e}"));
        }
        let mut buffered = BufReader::new(reader);
        let mut reply = Vec::new();
        let mut banners = 0usize;
        let msg: Value = loop {
            reply.clear();
            match buffered.read_until(b'\n', &mut reply) {
                Ok(0) => {
                    (kill)();
                    return Err("the line closed before hello".into());
                }
                Ok(_) => {}
                Err(e) => {
                    (kill)();
                    return Err(format!("cannot read hello: {e}"));
                }
            }
            let parsed = serde_json::from_slice::<Value>(&reply)
                .ok()
                .filter(|m| m.is_object() && m.get("jsonrpc").is_some());
            match parsed {
                Some(msg) => break msg,
                None => {
                    banners += 1;
                    if banners > BANNER_LIMIT {
                        (kill)();
                        return Err(format!("hello buried under {BANNER_LIMIT}+ banner lines"));
                    }
                }
            }
        };
        if msg.get("error").is_some_and(|e| !e.is_null()) {
            (kill)();
            return Err(format!("hello failed: {msg}"));
        }
        let hello = msg.get("result").cloned().unwrap_or(Value::Null);

        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let shared = Arc::new(LineShared {
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            hello: Mutex::new(hello),
            frames: Mutex::new(Some(tx)),
            pending: Mutex::new(HashMap::new()),
            reverse: Mutex::new(None),
            streams: Mutex::new(HashMap::new()),
            early: Mutex::new(HashMap::new()),
            kill: Mutex::new(kill),
        });

        // Writer: drain encoded frames until the last sender drops.
        std::thread::Builder::new()
            .name("mux-line-writer".into())
            .spawn(move || {
                let mut writer = writer;
                for frame in rx.iter() {
                    if writer
                        .write_all(&frame)
                        .and_then(|()| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| format!("cannot start line writer: {e}"))?;

        // Reader: decode frames until the line dies, then fail everyone.
        let read_shared = shared.clone();
        std::thread::Builder::new()
            .name("mux-line-reader".into())
            .spawn(move || {
                loop {
                    let mut header = [0u8; HEADER];
                    if buffered.read_exact(&mut header).is_err() {
                        break;
                    }
                    let Ok((channel, kind, len)) = wire::decode_header(&header) else {
                        break;
                    };
                    let mut payload = vec![0u8; len];
                    if buffered.read_exact(&mut payload).is_err() {
                        break;
                    }
                    if !read_shared.frame(channel, kind, payload) {
                        break;
                    }
                }
                read_shared.mark_closed();
            })
            .map_err(|e| format!("cannot start line reader: {e}"))?;
        Ok(Line { shared })
    }

    /// What the core reported about itself in `hello`.
    pub fn hello(&self) -> Value {
        self.shared
            .hello
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::Relaxed)
    }

    /// Sends one frame on any channel. Silently dropped on a dead line.
    pub fn send_frame(&self, remote_channel: u32, kind: u8, payload: &[u8]) {
        let frame = wire::encode(remote_channel, kind, payload);
        let Ok(mut slot) = self.shared.frames.lock() else {
            return;
        };
        match slot.as_ref() {
            Some(tx) => {
                if tx.send(frame).is_err() {
                    *slot = None;
                }
            }
            None => self.shared.closed.store(true, Ordering::Relaxed),
        }
    }

    /// Registers a stream receiver for a remote channel its RPC reply named,
    /// flushing any frames that arrived before this call.
    pub fn register_stream(&self, remote_channel: u32, mut sink: StreamSink) {
        let buffered = {
            let mut early = self.shared.early.lock().unwrap_or_else(|p| p.into_inner());
            early.remove(&remote_channel).unwrap_or_default()
        };
        for item in buffered {
            sink.deliver(item);
        }
        self.shared
            .streams
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(remote_channel, sink);
    }

    pub fn unregister_stream(&self, remote_channel: u32) {
        self.shared
            .streams
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&remote_channel);
    }

    /// Installs (or clears) the handler for server-initiated JSON-RPC requests
    /// on channel 0. Runs on the reader thread; async consumers should spawn
    /// onto their runtime and invoke the [`ReverseResponder`] when done.
    pub fn set_reverse_handler(&self, handler: Option<LineReverseHandler>) {
        *self
            .shared
            .reverse
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = handler;
    }

    /// Parks one call's callback and never waits: it fires with the reply
    /// from the reader thread (keep it quick, e.g. waking a future).
    pub fn call_async(
        &self,
        method: &str,
        params: Value,
        cb: Box<dyn FnOnce(Result<Value, Value>) + Send>,
    ) {
        self.call_register(method, params, cb);
    }

    /// One call, bounded by `timeout`. `Err` is the JSON error object, or a
    /// synthetic `{"code": "timeout"}`.
    pub fn call_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, Value> {
        let (tx, rx) = std::sync::mpsc::channel();
        let id = self.call_register(
            method,
            params,
            Box::new(move |result| {
                let _ = tx.send(result);
            }),
        );
        match rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(_) => {
                // A late reply must not hold the callback forever.
                self.shared
                    .pending
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&id);
                Err(
                    json!({"code": "timeout", "message": format!("{method} timed out after {timeout:?}")}),
                )
            }
        }
    }

    /// Tears the line down now: pending calls fail, streams go `Lost`, and
    /// the transport's kill switch runs.
    pub fn shutdown(&self) {
        self.shared.mark_closed();
    }

    fn call_register(
        &self,
        method: &str,
        params: Value,
        cb: Box<dyn FnOnce(Result<Value, Value>) + Send>,
    ) -> u64 {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        self.shared
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, cb);
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let bytes = serde_json::to_vec(&request).unwrap_or_default();
        self.send_frame(0, DATA, &bytes);
        id
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        // Only the reader thread still holds the shared state: tear down.
        if Arc::strong_count(&self.shared) <= 2 {
            self.shared.mark_closed();
        }
    }
}

impl LineShared {
    /// One decoded frame. Returns `false` when the line must end.
    fn frame(&self, channel: u32, kind: u8, payload: Vec<u8>) -> bool {
        match (channel, kind) {
            (0, DATA) => self.control(payload),
            (0, wire::CLOSE) => false,
            (ch, DATA) => {
                self.deliver(ch, MuxStreamItem::Data(payload));
                true
            }
            (ch, wire::CLOSE) => {
                let reason = serde_json::from_slice(&payload).unwrap_or(Value::Null);
                self.deliver(ch, MuxStreamItem::Closed(reason));
                self.streams
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&ch);
                true
            }
            _ => true, // CREDIT (ours echoed) and viewer-only kinds: nothing to do
        }
    }

    fn control(&self, payload: Vec<u8>) -> bool {
        let Ok(msg) = serde_json::from_slice::<Value>(&payload) else {
            return true;
        };
        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            let req_id = msg.get("id").filter(|v| !v.is_null()).cloned();
            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
            let handler = self
                .reverse
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            let frames = self
                .frames
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            match handler {
                Some(h) => {
                    let responder: ReverseResponder = Box::new(move |res| {
                        let Some(id) = req_id else { return };
                        let Some(tx) = frames else { return };
                        let reply = match res {
                            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
                        };
                        if let Ok(bytes) = serde_json::to_vec(&reply) {
                            let _ = tx.send(wire::encode(0, DATA, &bytes));
                        }
                    });
                    h(method, params, responder);
                }
                None => {
                    if let (Some(id), Some(tx)) = (req_id, frames) {
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": "unknown_method",
                                "message": format!("reverse method {method:?} not supported"),
                            },
                        });
                        if let Ok(bytes) = serde_json::to_vec(&reply) {
                            let _ = tx.send(wire::encode(0, DATA, &bytes));
                        }
                    }
                }
            }
            return true;
        }
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            return true;
        };
        let cb = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
        if let Some(cb) = cb {
            let reply = match msg.get("error").filter(|e| !e.is_null()) {
                Some(err) => Err(err.clone()),
                None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
            };
            cb(reply);
        }
        true
    }

    fn deliver(&self, channel: u32, item: MuxStreamItem) {
        let mut streams = self.streams.lock().unwrap_or_else(|p| p.into_inner());
        match streams.get_mut(&channel) {
            Some(sink) => sink.deliver(item),
            None => {
                // Early frames: the attach/subscribe reply has not been
                // processed yet; buffer them in arrival order.
                let mut early = self.early.lock().unwrap_or_else(|p| p.into_inner());
                let q = early.entry(channel).or_default();
                if q.len() < 4096 {
                    q.push(item);
                }
            }
        }
    }

    fn mark_closed(&self) {
        if self.closed.swap(true, Ordering::Relaxed) {
            return;
        }
        *self.frames.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let pending: Vec<_> = {
            let mut m = self.pending.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *m).into_iter().collect()
        };
        for (_, cb) in pending {
            cb(Err(json!({"code": "disconnected"})));
        }
        let mut streams = self.streams.lock().unwrap_or_else(|p| p.into_inner());
        for (_, mut sink) in streams.drain() {
            sink.deliver(MuxStreamItem::Lost);
        }
        let mut early = self.early.lock().unwrap_or_else(|p| p.into_inner());
        for (_, mut q) in early.drain() {
            q.push(MuxStreamItem::Lost);
        }
        if let Ok(mut kill) = self.kill.lock() {
            (kill)();
        }
    }
}

impl Drop for LineShared {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Ok(mut kill) = self.kill.lock() {
            (kill)();
        }
    }
}

/// Turns a hello result into the registry-facing status for `name`.
pub fn status_from_hello(name: &str, kind: EndpointKind, hello: &Value) -> EndpointStatusView {
    EndpointStatusView {
        name: name.to_string(),
        kind,
        state: "connected".into(),
        version: hello
            .get("version")
            .and_then(Value::as_str)
            .map(String::from),
        host: hello
            .pointer("/core/name")
            .and_then(Value::as_str)
            .or_else(|| hello.get("host").and_then(Value::as_str))
            .or_else(|| hello.get("name").and_then(Value::as_str))
            .map(String::from),
        core_id: hello
            .pointer("/core/id")
            .and_then(Value::as_str)
            .or_else(|| hello.get("id").and_then(Value::as_str))
            .map(String::from),
        error: None,
    }
}

/// The status for a name whose line is gone or never came up.
pub fn status_offline(name: &str, kind: EndpointKind, error: Option<String>) -> EndpointStatusView {
    EndpointStatusView {
        name: name.to_string(),
        kind,
        state: "offline".into(),
        version: None,
        host: None,
        core_id: None,
        error,
    }
}
