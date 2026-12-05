//! The shared multi-endpoint direct-connection engine: one [`CoreMux`] holds
//! one [`Line`] per configured endpoint, routes every call to the endpoint
//! that owns its target address, fans list calls out across all online
//! lines, maps per-line stream channels onto mux-local virtual channels, and
//! merges every endpoint's event stream into one qualified feed that
//! converges by synthesized `missed` snapshots whenever a line comes or
//! goes. Plain std threads; consumers on GPUI or Tokio just call in.

pub mod dial;
pub mod line;
pub mod router;
#[cfg(test)]
mod tests;

pub use dial::{EndpointDialer, FramedIo, ProcessDialer};
pub use line::{
    EndpointStatusView, Line, LineReverseHandler, MuxStreamItem, ReverseResponder, StreamSink,
};

/// Endpoint-aware reverse JSON-RPC handler: `(endpoint_name, method, params, responder)`.
pub type MuxReverseHandler = Arc<dyn Fn(&str, &str, Value, ReverseResponder) + Send + Sync>;

#[derive(Clone)]
struct ReverseSpec {
    announce_method: Option<String>,
    announce_params: Value,
    handler: MuxReverseHandler,
}

use crate::endpoints::{EndpointEntry, EndpointKind, EndpointsConfig, qualify_record_addresses};
use crate::wire::{CREDIT, WINDOW};
use line::status_from_hello;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const REMOTE_LIST_TIMEOUT: Duration = Duration::from_millis(2500);
const SUBSCRIBE_TIMEOUT: Duration = Duration::from_millis(3000);
const ATTACH_TIMEOUT: Duration = Duration::from_millis(10000);
const CONNECT_BACKOFF_MS: u64 = 250;
const MAX_BACKOFF_MS: u64 = 5000;

/// One attach's virtual channel: which endpoint and remote channel it lives
/// on, and whether the far core understands automatic input.
#[derive(Clone)]
struct StreamHandle {
    endpoint: String,
    remote_channel: u32,
    automatic_input: bool,
}

/// One merged event feed: every online endpoint is subscribed with
/// `here_only: true`, its lines are qualified, its records accumulate in a
/// per-endpoint [`crate::events::EventLines`] (so a `created` event on one
/// endpoint survives another endpoint's disconnect), and a line coming or
/// going re-emits a combined `missed` snapshot that converges by construction.
struct EventSink {
    callback: Mutex<Box<dyn FnMut(MuxStreamItem) + Send>>,
    /// endpoint -> subscribed remote channel
    subs: Mutex<HashMap<String, u32>>,
    /// endpoint -> its own qualified event accumulator (live records + seq)
    per_ep: Mutex<BTreeMap<String, crate::events::EventLines>>,
    seqs: Mutex<HashMap<String, u64>>,
    mux_seq: AtomicU64,
}

impl EventSink {
    fn next_seq(&self) -> u64 {
        self.mux_seq.fetch_add(1, Ordering::Relaxed)
    }

    fn deliver(&self, item: MuxStreamItem) {
        self.callback.lock().unwrap_or_else(|p| p.into_inner())(item);
    }

    /// Every endpoint accumulator's live records, merged.
    fn merged_live(&self) -> (Vec<Value>, Vec<Value>) {
        let per_ep = self.per_ep.lock().unwrap_or_else(|p| p.into_inner());
        let mut agents = Vec::new();
        let mut terminals = Vec::new();
        for ep in per_ep.values() {
            let live = ep.live();
            agents.extend(live["agents"].as_array().cloned().unwrap_or_default());
            terminals.extend(live["terminals"].as_array().cloned().unwrap_or_default());
        }
        (agents, terminals)
    }

    /// The combined `missed` line: every endpoint's live records, merged.
    fn missed_line(&self) -> MuxStreamItem {
        let (agents, terminals) = self.merged_live();
        let seq = self.next_seq();
        let msg = json!({"jsonrpc": "2.0", "method": "missed", "params": {"seq": seq, "agents": agents, "terminals": terminals}});
        MuxStreamItem::Data(format!("{msg}\n").into_bytes())
    }
}

/// The multi-endpoint client. Returned by [`CoreMux::connect`] behind an
/// `Arc`; supervisors and callbacks keep weak views of it, so dropping the
/// `Arc` stops every background thread.
pub struct CoreMux {
    endpoints: Mutex<Vec<EndpointEntry>>,
    lines: Mutex<HashMap<String, Line>>,
    states: Mutex<HashMap<String, EndpointStatusView>>,
    supervised: Mutex<HashSet<String>>,
    dialer: Arc<dyn EndpointDialer>,
    auto_reconnect: AtomicBool,
    next_mux_channel: AtomicU32,
    next_sink_id: AtomicU64,
    streams: Mutex<HashMap<u32, StreamHandle>>,
    sinks: Mutex<HashMap<u64, Arc<EventSink>>>,
    reverse: Mutex<Option<ReverseSpec>>,
    /// Fired when the `local` line drops (or already sat dead at call time).
    local_lost: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

impl CoreMux {
    /// Connects the registry. `local` dials synchronously (fail fast when it
    /// is enabled and cannot be reached); every enabled non-local endpoint
    /// dials in its own background thread, so a slow SSH host never blocks
    /// startup. With `auto_reconnect`, a supervisor per endpoint retries
    /// dropped lines with 250 ms..5 s exponential backoff.
    pub fn connect(
        cfg: EndpointsConfig,
        dialer: Arc<dyn EndpointDialer>,
        auto_reconnect: bool,
    ) -> Result<Arc<CoreMux>, String> {
        let mut cfg = cfg;
        cfg.ensure_local();
        let mux = Arc::new(CoreMux {
            endpoints: Mutex::new(cfg.endpoints),
            lines: Mutex::new(HashMap::new()),
            states: Mutex::new(HashMap::new()),
            supervised: Mutex::new(HashSet::new()),
            dialer,
            auto_reconnect: AtomicBool::new(auto_reconnect),
            next_mux_channel: AtomicU32::new(1),
            next_sink_id: AtomicU64::new(1),
            streams: Mutex::new(HashMap::new()),
            sinks: Mutex::new(HashMap::new()),
            reverse: Mutex::new(None),
            local_lost: Mutex::new(Vec::new()),
        });
        let local = mux.endpoint("local");
        if let Some(entry) = local {
            if entry.enabled {
                mux.set_state(&entry, "connecting", None);
                match mux.dialer.dial(&entry) {
                    Ok(io) => match Line::connect(io) {
                        Ok(l) => {
                            mux.insert_line(&entry.name, l);
                            mux.mark_connected(&entry);
                            // The local line is watched too: with
                            // `auto_reconnect` it redials after an `h2`
                            // restart, so daemons riding the mux survive.
                            mux.spawn_local_watcher();
                        }
                        Err(e) => {
                            mux.set_state(&entry, "offline", Some(e));
                            return Err("local endpoint cannot be reached".into());
                        }
                    },
                    Err(e) => {
                        mux.set_state(&entry, "offline", Some(e.clone()));
                        return Err(format!("local endpoint cannot be reached: {e}"));
                    }
                }
            }
        }
        for entry in mux
            .endpoints_snapshot()
            .iter()
            .filter(|e| e.enabled && e.kind != EndpointKind::Local)
            .cloned()
            .collect::<Vec<_>>()
        {
            mux.spawn_supervisor(entry.name);
        }
        Ok(mux)
    }

    /// Re-points the mux at a new registry: new enabled endpoints start
    /// dialing, removed ones are torn down (their sinks get a fresh `missed`).
    pub fn reload_endpoints(self: &Arc<Self>, cfg: EndpointsConfig) {
        let mut cfg = cfg;
        cfg.ensure_local();
        let old: HashSet<String> = self
            .endpoints_snapshot()
            .into_iter()
            .map(|e| e.name)
            .collect();
        let fresh = cfg.endpoints;
        let fresh_names: HashSet<String> = fresh.iter().map(|e| e.name.clone()).collect();
        for name in old.difference(&fresh_names) {
            if let Some(line) = self
                .lines
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(name)
            {
                line.shutdown();
            }
            self.on_line_offline(name);
            self.states
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(name);
            self.supervised
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(name);
        }
        *self.endpoints.lock().unwrap_or_else(|p| p.into_inner()) = fresh;
        for entry in self
            .endpoints_snapshot()
            .iter()
            .filter(|e| e.enabled && e.kind != EndpointKind::Local)
            .cloned()
            .collect::<Vec<_>>()
        {
            if self
                .supervised
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(entry.name.clone())
            {
                self.spawn_supervisor(entry.name);
            }
        }
    }

    /// The configured endpoints (always with `local` at index 0).
    pub fn endpoints(&self) -> Vec<EndpointEntry> {
        self.endpoints_snapshot()
    }

    /// One endpoint's current status, or `None` when it is not configured.
    pub fn status_of(&self, name: &str) -> Option<EndpointStatusView> {
        self.states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(name)
            .cloned()
    }

    /// Statuses of every configured non-local endpoint.
    pub fn status(&self) -> Vec<EndpointStatusView> {
        let states = self.states.lock().unwrap_or_else(|p| p.into_inner());
        let mut views: Vec<EndpointStatusView> = self
            .endpoints_snapshot()
            .iter()
            .filter(|e| e.kind != EndpointKind::Local)
            .filter_map(|e| states.get(&e.name).cloned())
            .collect();
        views.sort_by(|a, b| a.name.cmp(&b.name));
        views
    }

    /// Registers a handler for server-initiated JSON-RPC calls on every endpoint
    /// line (both currently connected lines and lines dialed or redialed later).
    /// When `announce` is `Some((method, params))`, each line also fires that
    /// RPC once its handler is installed so the far core knows this client
    /// serves reverse calls.
    pub fn set_reverse_handler(
        &self,
        announce: Option<(&str, Value)>,
        handler: MuxReverseHandler,
    ) {
        let (announce_method, announce_params) = match announce {
            Some((m, p)) => (Some(m.to_string()), p),
            None => (None, json!({})),
        };
        let spec = ReverseSpec {
            announce_method,
            announce_params,
            handler,
        };
        // Lock `reverse` before `lines` (matching `insert_line`) so no concurrent
        // connect/reconnect misses or double-applies registration.
        let mut rev_guard = self.reverse.lock().unwrap_or_else(|p| p.into_inner());
        *rev_guard = Some(spec.clone());
        let existing: Vec<(String, Line)> = self
            .lines
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        drop(rev_guard);
        for (ep_name, line) in existing {
            Self::apply_reverse(&spec, &ep_name, &line);
        }
    }

    /// Waits until `name` reports connected (or the timeout passes).
    pub fn wait_online(&self, name: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.status_of(name).is_some_and(|s| s.state == "connected") {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.status_of(name).is_some_and(|s| s.state == "connected")
    }

    /// One routed call, bounded by `timeout`. Fan-out list methods query
    /// every online line concurrently and merge the results.
    pub fn call_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, Value> {
        let plan = router::route(method, &params, &self.endpoints_snapshot());
        if plan.fan_out {
            return self.fan_out_list(method, &plan.params, timeout);
        }
        let line = self
            .online_line(&plan.endpoint)
            .ok_or_else(|| offline_err(&plan.endpoint))?;
        let mut v = line.call_timeout(method, plan.params, timeout)?;
        if plan.qualify {
            router::qualify_response(&plan.endpoint, &mut v);
        }
        Ok(v)
    }

    /// One routed call that never blocks the caller: the callback fires with
    /// the (qualified) reply from whichever thread got it. Safe for Tokio
    /// callers to bridge through a oneshot.
    pub fn call_async(
        self: &Arc<Self>,
        method: &str,
        params: Value,
        timeout: Duration,
        cb: Box<dyn FnOnce(Result<Value, Value>) + Send>,
    ) {
        let plan = router::route(method, &params, &self.endpoints_snapshot());
        if plan.fan_out {
            let mux = Arc::downgrade(self);
            let method = method.to_string();
            std::thread::spawn(move || {
                let result = match mux.upgrade() {
                    Some(mux) => mux.fan_out_list(&method, &plan.params, timeout),
                    None => Err(json!({"code": "disconnected"})),
                };
                cb(result);
            });
            return;
        }
        let Some(line) = self.online_line(&plan.endpoint) else {
            cb(Err(offline_err(&plan.endpoint)));
            return;
        };
        let endpoint = plan.endpoint.clone();
        let qualify = plan.qualify;
        line.call_async(
            method,
            plan.params,
            Box::new(move |result| {
                cb(result.map(|mut v| {
                    if qualify {
                        router::qualify_response(&endpoint, &mut v);
                    }
                    v
                }));
            }),
        );
    }

    /// Attaches a terminal wherever it lives: routes `terminal.attach`, maps
    /// the far core's channel onto a mux-local virtual channel, and forwards
    /// stream frames to `on_item`. Returns `(mux_channel, attach result,
    /// automatic_input support)`.
    pub fn attach_terminal(
        &self,
        terminal: &str,
        cols: u16,
        rows: u16,
        history: u32,
        display: Value,
        on_item: Box<dyn FnMut(MuxStreamItem) + Send>,
    ) -> Result<(u32, Value, bool), Value> {
        let plan = router::route(
            "terminal.attach",
            &json!({"terminal": terminal}),
            &self.endpoints_snapshot(),
        );
        let line = self
            .online_line(&plan.endpoint)
            .ok_or_else(|| offline_err(&plan.endpoint))?;
        let mut p = plan.params;
        if let Some(obj) = p.as_object_mut() {
            obj.insert("cols".into(), json!(cols));
            obj.insert("rows".into(), json!(rows));
            obj.insert("history".into(), json!(history));
            obj.insert("display".into(), display);
            obj.insert("resize_notifications".into(), json!(true));
        }
        let mut result = line.call_timeout("terminal.attach", p, ATTACH_TIMEOUT)?;
        if plan.qualify {
            router::qualify_response(&plan.endpoint, &mut result);
        }
        let remote_channel = result.get("channel").and_then(Value::as_u64).ok_or_else(
            || json!({"code": "internal", "message": "terminal.attach reply has no channel"}),
        )? as u32;
        let automatic_input = result
            .get("automatic_input")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mux_channel = self.next_mux_channel.fetch_add(1, Ordering::Relaxed);
        line.register_stream(remote_channel, StreamSink::Callback(on_item));
        self.streams
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                mux_channel,
                StreamHandle {
                    endpoint: plan.endpoint,
                    remote_channel,
                    automatic_input,
                },
            );
        Ok((mux_channel, result, automatic_input))
    }

    /// Sends one frame on a virtual stream channel (DATA, CREDIT, RESIZE...).
    pub fn send_stream(&self, mux_channel: u32, kind: u8, payload: &[u8]) {
        let handle = self
            .streams
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&mux_channel)
            .cloned();
        let Some(handle) = handle else { return };
        let line = self.online_line(&handle.endpoint);
        if let Some(line) = line {
            line.send_frame(handle.remote_channel, kind, payload);
        }
    }

    pub fn supports_automatic_input(&self, mux_channel: u32) -> bool {
        self.streams
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&mux_channel)
            .is_some_and(|h| h.automatic_input)
    }

    /// Closes one virtual stream channel: CLOSE on the far end, sink gone.
    pub fn detach_stream(&self, mux_channel: u32) {
        let handle = self
            .streams
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&mux_channel);
        let Some(handle) = handle else { return };
        if let Some(line) = self.online_line(&handle.endpoint) {
            line.send_frame(handle.remote_channel, crate::wire::CLOSE, b"");
            line.unregister_stream(handle.remote_channel);
        }
    }

    /// Merges every endpoint's events into one feed: each online line is
    /// subscribed with `here_only: true`, its lines qualified, credits auto-
    /// replenished, and lines that come or go re-emit a combined `missed`
    /// snapshot so the subscriber always converges. Returns the sink id and
    /// the merged initial snapshot.
    pub fn subscribe_events(
        &self,
        on_item: Box<dyn FnMut(MuxStreamItem) + Send>,
    ) -> Result<(u64, Value), Value> {
        let sink = Arc::new(EventSink {
            callback: Mutex::new(on_item),
            subs: Mutex::new(HashMap::new()),
            per_ep: Mutex::new(BTreeMap::new()),
            seqs: Mutex::new(HashMap::new()),
            mux_seq: AtomicU64::new(1),
        });
        let id = self.next_sink_id.fetch_add(1, Ordering::Relaxed);
        self.sinks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, sink.clone());
        let mut subscribed = Vec::new();
        if let Some(line) = self.online_line("local") {
            self.subscribe_sink_on(&line, "local", &sink);
            subscribed.push("local".to_string());
        }
        for (name, line) in self.online_lines() {
            if name != "local" && !subscribed.contains(&name) {
                self.subscribe_sink_on(&line, &name, &sink);
            }
        }
        Ok((id, self.sink_snapshot(&sink)))
    }

    /// Stops one sink (its per-line watchers observe sink removal themselves).
    pub fn unsubscribe_events(&self, sink_id: u64) {
        self.sinks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&sink_id);
    }

    /// What the `local` line's core reported in `hello`, or `Null` while down.
    pub fn local_hello(&self) -> Value {
        self.line("local").map(|l| l.hello()).unwrap_or(Value::Null)
    }

    /// Registers a callback for the `local` line dropping — fired immediately
    /// when `local` is already down, else when its watcher observes the drop
    /// (a core restart, a reboot). A supervisor tears its process down with
    /// the core it serves this way.
    pub fn on_local_lost(&self, cb: Box<dyn FnOnce() + Send>) {
        if !self
            .status_of("local")
            .is_some_and(|s| s.state == "connected")
        {
            cb();
            return;
        }
        self.local_lost
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(cb);
    }

    fn fire_local_lost(&self) {
        let cbs: Vec<_> = self
            .local_lost
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
            .collect();
        for cb in cbs {
            cb();
        }
    }

    /// Watches the synchronously dialed `local` line: fires [`Self::on_local_lost`]
    /// callbacks when it drops, then — with `auto_reconnect` — keeps redialing
    /// so the mux rides out `h2` restarts. Without `auto_reconnect` (a client
    /// that manages the whole connection itself) the watcher exits after firing.
    fn spawn_local_watcher(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let dialer = self.dialer.clone();
        let mut backoff = CONNECT_BACKOFF_MS;
        let spawn = std::thread::Builder::new()
            .name("mux-supervisor-local".into())
            .spawn(move || {
                loop {
                    let Some(mux) = weak.upgrade() else { return };
                    let Some(entry) = mux.endpoint("local") else {
                        return;
                    };
                    if !entry.enabled {
                        return;
                    }
                    if let Some(l) = mux.line("local") {
                        // Hold the line until it drops or the endpoint leaves.
                        loop {
                            if l.is_closed() {
                                break;
                            }
                            if mux.endpoint("local").is_none() {
                                l.shutdown();
                                return;
                            }
                            if weak.upgrade().is_none() {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        mux.on_line_offline("local");
                        mux.set_offline("local", Some("line dropped".into()));
                        mux.fire_local_lost();
                        if !mux.auto_reconnect.load(Ordering::Relaxed) {
                            return;
                        }
                    }
                    // Redial: the core came back (or an earlier dial failed).
                    mux.set_state(&entry, "connecting", None);
                    match dialer.dial(&entry).and_then(|io| Line::connect(io)) {
                        Ok(l) => {
                            mux.insert_line("local", l);
                            mux.mark_connected(&entry);
                            mux.on_line_online("local");
                            backoff = CONNECT_BACKOFF_MS;
                        }
                        Err(e) => {
                            mux.set_offline("local", Some(e));
                        }
                    }
                    if !mux.auto_reconnect.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(backoff));
                    backoff = (backoff * 2).min(MAX_BACKOFF_MS);
                }
            });
        if spawn.is_err() {
            self.set_offline("local", Some("cannot start the local watcher".into()));
        }
    }

    // ---- internals ----

    fn endpoints_snapshot(&self) -> Vec<EndpointEntry> {
        self.endpoints
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn endpoint(&self, name: &str) -> Option<EndpointEntry> {
        self.endpoints_snapshot()
            .into_iter()
            .find(|e| e.name == name)
    }

    fn line(&self, name: &str) -> Option<Line> {
        self.lines
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(name)
            .cloned()
    }

    /// The line only when its endpoint currently reads `connected`.
    fn online_line(&self, name: &str) -> Option<Line> {
        if self.status_of(name).is_some_and(|s| s.state == "connected") {
            return self.line(name);
        }
        None
    }

    fn online_lines(&self) -> Vec<(String, Line)> {
        let lines = self.lines.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let mut out: Vec<(String, Line)> = lines
            .into_iter()
            .filter(|(name, _)| self.status_of(name).is_some_and(|s| s.state == "connected"))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn insert_line(&self, name: &str, line: Line) {
        let spec = {
            let rev_guard = self.reverse.lock().unwrap_or_else(|p| p.into_inner());
            let spec = rev_guard.clone();
            self.lines
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(name.to_string(), line.clone());
            spec
        };
        if let Some(spec) = spec {
            Self::apply_reverse(&spec, name, &line);
        }
    }

    fn apply_reverse(spec: &ReverseSpec, ep_name: &str, line: &Line) {
        let ep = ep_name.to_string();
        let handler = Arc::clone(&spec.handler);
        line.set_reverse_handler(Some(Arc::new(move |method, params, responder| {
            handler(&ep, method, params, responder);
        })));
        if let Some(ref announce_method) = spec.announce_method {
            line.call_async(
                announce_method,
                spec.announce_params.clone(),
                Box::new(|_| {}),
            );
        }
    }

    fn set_state(&self, entry: &EndpointEntry, state: &str, error: Option<String>) {
        let mut view = line::status_offline(&entry.name, entry.kind.clone(), error.clone());
        view.state = state.to_string();
        view.error = error;
        self.states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(entry.name.clone(), view);
    }

    fn mark_connected(&self, entry: &EndpointEntry) {
        let view = self
            .line(&entry.name)
            .map(|l| status_from_hello(&entry.name, entry.kind.clone(), &l.hello()))
            .unwrap_or_else(|| line::status_offline(&entry.name, entry.kind.clone(), None));
        self.states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(entry.name.clone(), view);
    }

    fn set_offline(&self, name: &str, error: Option<String>) {
        let Some(entry) = self.endpoint(name) else {
            return;
        };
        let mut view = line::status_offline(name, entry.kind.clone(), error);
        // Keep the last-seen identity facts; only the line state reverts.
        if let Some(previous) = self
            .states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(name)
            .cloned()
        {
            view.version = previous.version;
            view.host = previous.host;
            view.core_id = previous.core_id;
        }
        self.states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(name.to_string(), view);
    }

    fn spawn_supervisor(self: &Arc<Self>, name: String) {
        self.supervised
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(name.clone());
        let weak = Arc::downgrade(self);
        let dialer = self.dialer.clone();
        let spawn_name = name.clone();
        let spawn = std::thread::Builder::new()
            .name(format!("mux-supervisor-{name}"))
            .spawn(move || {
                let name = spawn_name;
                let mut backoff = CONNECT_BACKOFF_MS;
                loop {
                    let Some(mux) = weak.upgrade() else { return };
                    let Some(entry) = mux.endpoint(&name) else {
                        return;
                    };
                    if !entry.enabled {
                        return;
                    }
                    mux.set_state(&entry, "connecting", None);
                    match dialer
                        .dial(&entry)
                        .and_then(|io| Line::connect(io).map_err(|e| e))
                    {
                        Ok(l) => {
                            mux.insert_line(&name, l.clone());
                            mux.mark_connected(&entry);
                            mux.on_line_online(&name);
                            // Hold the line until it drops or the endpoint leaves.
                            loop {
                                if l.is_closed() {
                                    break;
                                }
                                if mux.endpoint(&name).is_none() {
                                    l.shutdown();
                                    return;
                                }
                                if weak.upgrade().is_none() {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(100));
                            }
                            mux.on_line_offline(&name);
                            mux.set_offline(&name, Some("line dropped".into()));
                            backoff = CONNECT_BACKOFF_MS;
                        }
                        Err(e) => {
                            mux.set_offline(&name, Some(e));
                        }
                    }
                    if !mux.auto_reconnect.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(backoff));
                    backoff = (backoff * 2).min(MAX_BACKOFF_MS);
                }
            });
        if spawn.is_err() {
            self.set_offline(&name, Some("cannot start supervisor".into()));
            self.supervised
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&name);
        }
    }

    /// A line just connected (first dial or reconnect): subscribe every
    /// sink on it and re-converge them with a combined `missed`.
    fn on_line_online(&self, name: &str) {
        let Some(line) = self.line(name) else { return };
        let sinks: Vec<Arc<EventSink>> = self
            .sinks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        for sink in sinks {
            self.subscribe_sink_on(&line, name, &sink);
            sink.deliver(sink.missed_line());
        }
    }

    /// A line just dropped: forget its sub and accumulator, re-converge.
    fn on_line_offline(&self, name: &str) {
        let sinks: Vec<Arc<EventSink>> = self
            .sinks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        for sink in sinks {
            let mut changed = false;
            {
                let mut subs = sink.subs.lock().unwrap_or_else(|p| p.into_inner());
                if subs.remove(name).is_some() {
                    changed = true;
                }
            }
            {
                let mut per_ep = sink.per_ep.lock().unwrap_or_else(|p| p.into_inner());
                if per_ep.remove(name).is_some() {
                    changed = true;
                }
            }
            sink.seqs
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(name);
            if changed {
                sink.deliver(sink.missed_line());
            }
        }
    }

    /// Subscribes one sink on one line (`here_only: true`), caches the
    /// qualified snapshot, and forwards qualified lines with credits kept up.
    fn subscribe_sink_on(&self, line: &Line, name: &str, sink: &Arc<EventSink>) {
        let (tx, rx) = std::sync::mpsc::channel::<Result<Value, Value>>();
        line.call_async(
            "events.subscribe",
            json!({"here_only": true}),
            Box::new(move |result| {
                let _ = tx.send(result);
            }),
        );
        let Ok(Ok(v)) = rx.recv_timeout(SUBSCRIBE_TIMEOUT) else {
            return;
        };
        let Some(remote_channel) = v.get("channel").and_then(Value::as_u64).map(|c| c as u32)
        else {
            return;
        };
        let agents: Vec<Value> = v
            .get("agents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let terminals: Vec<Value> = v
            .get("terminals")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let seq = v.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let qualified_agents = qualify_all(name, agents);
        let qualified_terminals = qualify_all(name, terminals);
        sink.per_ep
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                name.to_string(),
                crate::events::EventLines::new(&json!({
                    "seq": 0,
                    "agents": qualified_agents,
                    "terminals": qualified_terminals,
                })),
            );
        sink.seqs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(name.to_string(), seq);

        let sink_w = Arc::downgrade(sink);
        let ep = name.to_string();
        let line_for_credit = line.clone();
        let channel = remote_channel;
        let mut partial: Vec<u8> = Vec::new();
        let mut uncredited: usize = 0;
        let sink_cb = Box::new(move |item: MuxStreamItem| {
            let Some(sink) = sink_w.upgrade() else { return };
            match item {
                MuxStreamItem::Data(bytes) => {
                    uncredited = uncredited.saturating_add(bytes.len());
                    partial.extend_from_slice(&bytes);
                    let Some(last_nl) = partial.iter().rposition(|&b| b == b'\n') else {
                        if uncredited >= WINDOW / 2 {
                            line_for_credit.send_frame(
                                channel,
                                CREDIT,
                                &(uncredited as u32).to_le_bytes(),
                            );
                            uncredited = 0;
                        }
                        return;
                    };
                    let complete: Vec<u8> = partial.drain(..=last_nl).collect();
                    let mut out = String::with_capacity(complete.len() + 32);
                    for raw_line in complete.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
                        if let Ok(mut msg) = serde_json::from_slice::<Value>(raw_line) {
                            let method = msg
                                .get("method")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            if method == "event" {
                                let ep_seq = msg["params"]["seq"].as_u64();
                                if let Some(s) = ep_seq {
                                    let mut seqs =
                                        sink.seqs.lock().unwrap_or_else(|p| p.into_inner());
                                    if seqs.get(&ep).is_some_and(|&prev| s <= prev) {
                                        continue;
                                    }
                                    seqs.insert(ep.clone(), s);
                                }
                                router::qualify_event_json(&ep, &mut msg);
                                if let Some(p) =
                                    msg.get_mut("params").and_then(Value::as_object_mut)
                                {
                                    p.insert("seq".into(), json!(sink.next_seq()));
                                }
                            } else if method == "missed" {
                                if let Some(s) = msg["params"]["seq"].as_u64() {
                                    sink.seqs
                                        .lock()
                                        .unwrap_or_else(|p| p.into_inner())
                                        .insert(ep.clone(), s);
                                }
                                router::qualify_event_json(&ep, &mut msg);
                                if let Some(p) =
                                    msg.get_mut("params").and_then(Value::as_object_mut)
                                {
                                    p.insert("seq".into(), json!(sink.next_seq()));
                                }
                                // The endpoint's own accumulator takes the full
                                // line before the merged snapshot is emitted.
                                feed_ep_line(&sink, &ep, &msg);
                                if let MuxStreamItem::Data(m_bytes) = sink.missed_line()
                                    && let Ok(s) = std::str::from_utf8(&m_bytes)
                                {
                                    out.push_str(s);
                                }
                                continue;
                            } else if method == "heartbeat" {
                                if let Some(p) =
                                    msg.get_mut("params").and_then(Value::as_object_mut)
                                {
                                    p.insert(
                                        "seq".into(),
                                        json!(sink.mux_seq.load(Ordering::Relaxed)),
                                    );
                                }
                            }
                            if method == "event" {
                                // The rewritten line (mux seq strictly
                                // increasing) keeps the endpoint's records
                                // fresh: `created`/`lost` events move its
                                // live set even without a fresh snapshot.
                                feed_ep_line(&sink, &ep, &msg);
                            }
                            out.push_str(&msg.to_string());
                            out.push('\n');
                        }
                    }
                    if !out.is_empty() {
                        sink.deliver(MuxStreamItem::Data(out.into_bytes()));
                    }
                    if uncredited >= WINDOW / 2 {
                        line_for_credit.send_frame(
                            channel,
                            CREDIT,
                            &(uncredited as u32).to_le_bytes(),
                        );
                        uncredited = 0;
                    }
                }
                other => sink.deliver(other),
            }
        });
        line.register_stream(remote_channel, StreamSink::Callback(sink_cb));
        sink.subs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(name.to_string(), remote_channel);
    }

    fn sink_snapshot(&self, sink: &EventSink) -> Value {
        let (agents, terminals) = sink.merged_live();
        let seq = sink.next_seq();
        json!({"seq": seq, "agents": agents, "terminals": terminals})
    }

    /// `agent.list` / `terminal.list` across all online lines: local answers
    /// synchronously, each remote gets `here_only: true` and its own bounded
    /// timeout, records come back qualified, `machines` carries every
    /// configured non-local endpoint's status.
    fn fan_out_list(
        &self,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Value, Value> {
        let mut p = params.clone();
        if let Some(obj) = p.as_object_mut() {
            obj.insert("here_only".into(), json!(true));
        }
        let mut agents = Vec::new();
        let mut terminals = Vec::new();
        let mut hidden_finished = 0u64;
        if let Some(line) = self.online_line("local") {
            if let Ok(v) = line.call_timeout(method, p.clone(), timeout) {
                agents.extend(
                    v.get("agents")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                );
                terminals.extend(
                    v.get("terminals")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                );
                hidden_finished += v
                    .get("hidden_finished")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
            }
        }
        let online = self
            .online_lines()
            .into_iter()
            .filter(|(name, _)| name != "local");
        let (tx, rx) = std::sync::mpsc::channel::<(String, Result<Value, Value>)>();
        let method = method.to_string();
        let mut spawned = 0usize;
        for (name, line) in online {
            let tx = tx.clone();
            let p = p.clone();
            let method = method.clone();
            spawned += 1;
            std::thread::spawn(move || {
                let r = line.call_timeout(&method, p, REMOTE_LIST_TIMEOUT);
                let _ = tx.send((name, r));
            });
        }
        drop(tx);
        for _ in 0..spawned {
            let Ok((name, r)) = rx.recv_timeout(REMOTE_LIST_TIMEOUT + Duration::from_millis(500))
            else {
                break;
            };
            if let Ok(v) = r {
                let mut recs = v
                    .get("agents")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for rec in recs.iter_mut() {
                    qualify_record_addresses(&name, rec);
                }
                agents.extend(recs);
                let mut recs = v
                    .get("terminals")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for rec in recs.iter_mut() {
                    qualify_record_addresses(&name, rec);
                }
                terminals.extend(recs);
                hidden_finished += v
                    .get("hidden_finished")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
            }
        }
        Ok(json!({
            "agents": agents,
            "terminals": terminals,
            "hidden_finished": hidden_finished,
            "machines": self.status().iter().map(|s| serde_json::to_value(s).unwrap_or(Value::Null)).collect::<Vec<_>>(),
        }))
    }
}

fn offline_err(endpoint: &str) -> Value {
    json!({"code": "offline", "message": format!("{endpoint} is not connected")})
}

/// Feeds one qualified NDJSON line (`event` or `missed`, mux seq rewritten)
/// into its endpoint's accumulator, so the sink's live view tracks reality
/// between snapshots.
fn feed_ep_line(sink: &EventSink, ep: &str, msg: &Value) {
    let mut per_ep = sink.per_ep.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(ep_line) = per_ep.get_mut(ep) {
        let mut bytes = serde_json::to_vec(msg).unwrap_or_default();
        bytes.push(b'\n');
        ep_line.push(&bytes);
    }
}

/// Qualifies one endpoint's snapshot records and tags them by source.
fn qualify_all(endpoint: &str, records: Vec<Value>) -> Vec<Value> {
    records
        .into_iter()
        .map(|mut rec| {
            qualify_record_addresses(endpoint, &mut rec);
            rec
        })
        .collect()
}
