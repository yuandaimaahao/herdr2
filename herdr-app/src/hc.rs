//! One framed connection to herdr2-core through `h2 connect`: JSON-RPC on
//! channel 0, terminal byte streams on their own channels.

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub use herdr_proto::events::EventLines;
pub use herdr_proto::wire::{AUTOMATIC_INPUT, CLOSE, CREDIT, DATA, FACTS, FOCUS, RESIZE};

pub enum Stream {
    Data(Vec<u8>),
    /// The core ended the stream; the payload says why (e.g. the program exited).
    Closed(Value),
    /// The connection to the core dropped. The program is most likely still
    /// running (cores restart and their programs survive), so reattach later.
    Lost,
}

#[derive(Default)]
pub(crate) struct Routes {
    pub(crate) closed: bool,
    pub(crate) untrashing: HashSet<String>,
    pub(crate) automatic_input: HashSet<u32>,
    pub(crate) replies: HashMap<u64, mpsc::Sender<Result<Value, Value>>>,
    pub(crate) streams: HashMap<u32, async_channel::Sender<Stream>>,
    /// Frames for a channel whose attach reply hasn't been handled yet.
    pub(crate) early: HashMap<u32, Vec<Stream>>,
}

pub(crate) static UNTRASH_CVAR: Condvar = Condvar::new();

/// The supported core API generation; a generation change requires a matching app update.
pub const GENERATION: u64 = 1;
/// What the app calls on the core: a core without one of them can't run it.
pub const USES: &[&str] = &["terminal.run", "terminal.list", "terminal.kill", "terminal.label", "terminal.attach", "terminal.keep", "doc.get", "doc.set", "events.subscribe"];

#[derive(Debug)]
pub struct RpcError(pub Value);

impl RpcError {
    pub fn kind(&self) -> Option<&str> { self.0.pointer("/data/kind").and_then(Value::as_str) }
}
impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.get("message").and_then(Value::as_str).unwrap_or("core call failed"))?;
        if let Some(hint) = self.0.pointer("/data/hint").and_then(Value::as_str) { write!(f, " ({hint})")?; }
        Ok(())
    }
}
impl std::error::Error for RpcError {}

pub fn error_kind(error: &anyhow::Error) -> Option<&str> {
    error.downcast_ref::<RpcError>().and_then(RpcError::kind)
}

/// Why a running core can't serve this app.
#[derive(Debug, Clone, PartialEq)]
pub enum Mismatch {
    /// Older than the oldest core this app works with: update the core.
    TooOld { have: String, need: String },
    /// A newer generation than this app speaks: update the app.
    Newer { generation: u64 },
    /// It lacks methods the app calls (an unusual build): update the core.
    Missing(Vec<String>),
}

/// The oldest core this app works with (distribution/core-version).
pub fn core_min() -> &'static str {
    include_str!("../distribution/core-version").trim()
}

fn semver(v: &str) -> (u64, u64, u64) {
    let mut p = v.trim().trim_start_matches("h2 ").trim_start_matches("hc ").split(['.', '-']).map(|n| n.parse::<u64>().unwrap_or(0));
    (p.next().unwrap_or(0), p.next().unwrap_or(0), p.next().unwrap_or(0))
}

/// Whether `have` is at least `need` by major.minor.patch.
pub fn semver_at_least(have: &str, need: &str) -> bool {
    semver(have) >= semver(need)
}

/// Whether `v` satisfies this app's `distribution/core-version`.
pub fn meets_core_min(v: &str) -> bool {
    semver_at_least(v, core_min())
}

/// Whether a core's hello says it can serve this app.
pub fn check(hello: &Value) -> Result<(), Mismatch> {
    let generation = hello.get("generation").and_then(Value::as_u64).unwrap_or(0);
    if generation > GENERATION {
        return Err(Mismatch::Newer { generation });
    }
    let have = hello.get("version").and_then(Value::as_str).unwrap_or("0.0.0").to_owned();
    if generation < GENERATION || !semver_at_least(&have, core_min()) {
        return Err(Mismatch::TooOld { have, need: core_min().to_owned() });
    }
    let methods: Vec<&str> = hello.get("methods").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let missing: Vec<String> = USES.iter().filter(|m| !methods.contains(m)).map(|m| m.to_string()).collect();
    if missing.is_empty() { Ok(()) } else { Err(Mismatch::Missing(missing)) }
}

pub struct Core {
    /// What the core said when we connected (generation, version, methods).
    pub hello: Value,
    /// Frames for the writer thread: a core that stops reading never blocks the caller (the UI).
    pub(crate) writer: mpsc::Sender<Vec<u8>>,
    pub(crate) routes: Arc<Mutex<Routes>>,
    pub(crate) next_id: AtomicU64,
    pub(crate) child: Mutex<Option<Child>>,
    /// Closes when the connection to the core drops.
    pub(crate) lost: async_channel::Receiver<()>,
    /// The direct multi-endpoint backend (`hc_mux`); `None` on the framed
    /// backend (mocks and tests connect the framed way).
    pub(crate) mux: Option<Arc<crate::hc_mux::MuxCore>>,
}

pub struct UntrashGuard {
    routes: Arc<Mutex<Routes>>,
    address: String,
}

impl Drop for UntrashGuard {
    fn drop(&mut self) {
        if let Ok(mut r) = self.routes.lock() {
            r.untrashing.remove(&self.address);
            UNTRASH_CVAR.notify_all();
        }
    }
}

pub struct Attached {
    pub channel: u32,
    pub stream: async_channel::Receiver<Stream>,
    pub terminal: Value,
}

#[derive(Debug)]
pub struct ConnectError(pub String);

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ConnectError {}

impl Core {
    /// Connects to the user's core (starting it if needed), restarting an older
    /// local daemon that lacks AI or checkpoint rollback support, and switches to framed mode.
    pub fn connect() -> Result<Arc<Core>> {
        let core = Self::connect_once()?;
        let has_ai = core.hello["features"].as_array().is_some_and(|f| f.iter().any(|x| x == "ai"));
        let has_ckpt = core.hello["methods"].as_array().is_some_and(|m| m.iter().any(|x| x == "checkpoint.rollback"));
        if core.hello["methods"].is_array() && (!has_ckpt || !has_ai) {
            drop(core);
            let _ = crate::spawn::command(crate::core_bin::path())
                .args(["server", "restart"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            return Self::connect_once();
        }
        Ok(core)
    }

    /// Connects directly to Local + WSL + SSH endpoints through one
    /// [`crate::hc_mux::MuxCore`]; a framed single line stays as the fallback
    /// (its `h2 connect` failure carries the curated startup message).
    fn connect_once() -> Result<Arc<Core>> {
        match crate::hc_mux::MuxCore::connect() {
            Ok(core) => Ok(core),
            Err(mux_error) => {
                eprintln!("hc: direct mux connect failed ({mux_error}); trying a single framed line");
                crate::hc_mux::framed_connect()
            }
        }
    }
    /// Resolves once the connection to the core is gone.
    pub async fn closed(&self) {
        if let Some(m) = &self.mux {
            let _ = m.lost.recv().await;
            return;
        }
        let _ = self.lost.recv().await;
    }

    pub fn send(&self, channel: u32, kind: u8, payload: &[u8]) {
        if let Some(m) = &self.mux {
            m.send_stream(channel, kind, payload);
            return;
        }
        let _ = self.writer.send(crate::hc_mux::encode(channel, kind, payload));
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.call_timeout(method, params, Duration::from_secs(10))
    }

    pub fn supports_ai(&self) -> bool {
        self.hello["features"].as_array().is_some_and(|f| f.iter().any(|x| x == "ai"))
            || self.hello["methods"].as_array().is_some_and(|m| m.iter().any(|x| x == "ai.classify_terminal_state"))
    }

    /// Calls local Core's semantic PTY terminal-state classifier with a bounded timeout.
    pub fn classify_terminal_state(&self, params: Value) -> Result<Value> {
        self.call_timeout("ai.classify_terminal_state", params, Duration::from_secs(6))
    }

    /// Calls Core's priority Catch-up Briefing aggregator (`ai.briefing`).
    pub fn briefing(&self, params: Value) -> Result<Value> {
        self.call_timeout("ai.briefing", params, Duration::from_secs(10))
    }

    /// Requests an adaptive semantic title + micro-summary refresh (`ai.summarize_agent`).
    pub fn summarize_agent(&self, params: Value) -> Result<Value> {
        self.call_timeout("ai.summarize_agent", params, Duration::from_secs(15))
    }

    /// Rewrites a rough user prompt into a clearer, more structured prompt (`ai.polish_prompt`).
    pub fn polish_prompt(&self, params: Value) -> Result<Value> {
        self.call_timeout("ai.polish_prompt", params, Duration::from_secs(25))
    }

    /// Predicts contextual follow-up prompts or inline draft completions (`ai.predict_prompt`).
    pub fn predict_prompt(&self, params: Value) -> Result<Value> {
        self.call_timeout("ai.predict_prompt", params, Duration::from_secs(16))
    }

    pub fn call_timeout(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        if let Some(m) = &self.mux {
            return m.call_timeout(method, params, timeout);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut routes = self.routes.lock().unwrap();
            if routes.closed { bail!("{method}: lost the core"); }
            routes.replies.insert(id, tx);
        }
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send(0, DATA, req.to_string().as_bytes());
        match rx.recv_timeout(timeout) {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(anyhow::Error::new(RpcError(e)).context(method.to_owned())),
            Err(_) => {
                self.routes.lock().unwrap().replies.remove(&id);
                Err(anyhow!("{method}: no reply from core"))
            },
        }
    }

    /// Timeout for a terminal launch: isolated worktrees may run a slow provider
    /// checkout (including remote `paired.create`), while plain launches stay fast.
    pub fn run_timeout(worktree: Option<&str>) -> Duration {
        match worktree.map(str::trim) {
            Some(mode) if !mode.is_empty() && !mode.eq_ignore_ascii_case("off") => Duration::from_secs(300),
            _ => Duration::from_secs(10),
        }
    }

    /// Starts a program in a new core terminal and returns its address (`tN`).
    /// Starts a terminal, here or on another machine (`on`: its name in `h2 machine ls`).
    pub fn run(&self, argv: Vec<String>, cwd: Option<String>, labels: Value, on: Option<&str>, size: Option<(u16, u16)>, display: Value) -> Result<String> {
        self.run_ext(argv, cwd, labels, on, size, display, None, None).map(|(address, _)| address)
    }

    /// Like [`Self::run`], optionally requesting session-worktree isolation (`worktree`:
    /// `auto` | `always` | `off`, plus optional custom `worktree_name`) and returning the
    /// terminal's actual launch/working folder (`r["cwd"]`, which Core sets to the isolated
    /// worktree directory when one was created).
    #[allow(clippy::too_many_arguments)]
    pub fn run_ext(&self, argv: Vec<String>, cwd: Option<String>, labels: Value, on: Option<&str>, size: Option<(u16, u16)>, display: Value, worktree: Option<&str>, worktree_name: Option<&str>) -> Result<(String, Option<String>)> {
        let mut env = json!({"TERM": "xterm-256color", "COLORTERM": "truecolor", "TERM_PROGRAM": "herdr"});
        // A split's launch token, for its wrapper (`remote_shell::cannot_start`).
        if let Some(token) = labels.get("herdr.launch") {
            env["HERDR_LAUNCH"] = token.clone();
        }
        let mut params = json!({"argv": argv, "cwd": cwd, "env": env, "labels": labels, "on": on, "keep": true, "display": display});
        // Released cores ignore unknown parameters, including when forwarding to another machine.
        if let Some((cols, rows)) = size {
            params["size"] = json!({"cols": cols, "rows": rows});
        }
        if let Some(mode) = worktree {
            params["worktree"] = json!(mode);
        }
        if let Some(name) = worktree_name.map(str::trim).filter(|s| !s.is_empty()) {
            params["worktree_name"] = json!(name);
        }
        let r = self.call_timeout("terminal.run", params, Self::run_timeout(worktree))?;
        let address = r
            .get("address")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("terminal.run returned no address: {r}"))?;
        let actual_cwd = r.get("cwd").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        Ok((address, actual_cwd))
    }

    /// Lists `workspace-providers.json` owners and hook status (optionally on `on`).
    pub fn worktree_providers_list(&self, on: Option<&str>) -> Result<Value> {
        let mut params = json!({});
        if let Some(on) = on.map(str::trim).filter(|s| !s.is_empty()) {
            params["on"] = json!(on);
        }
        self.call("worktree.providers.list", params)
    }

    /// Adds an existing workspace provider owner path to the allowlist.
    pub fn worktree_providers_add(&self, path: &str, on: Option<&str>) -> Result<Value> {
        let mut params = json!({"path": path});
        if let Some(on) = on.map(str::trim).filter(|s| !s.is_empty()) {
            params["on"] = json!(on);
        }
        self.call("worktree.providers.add", params)
    }

    /// Removes a workspace provider owner path from the allowlist.
    pub fn worktree_providers_remove(&self, path: &str, on: Option<&str>) -> Result<Value> {
        let mut params = json!({"path": path});
        if let Some(on) = on.map(str::trim).filter(|s| !s.is_empty()) {
            params["on"] = json!(on);
        }
        self.call("worktree.providers.remove", params)
    }

    /// One subscription includes local and forwarded remote events.
    /// The event stream, and its snapshot (`seq`, `terminals`) to apply it to.
    pub fn subscribe(&self) -> Result<(u32, async_channel::Receiver<Stream>, Value)> {
        if let Some(m) = &self.mux {
            return m.subscribe();
        }
        let result = self.call("events.subscribe", json!({}))?;
        let channel = result["channel"].as_u64().ok_or_else(|| anyhow!("subscription returned no channel"))? as u32;
        let (tx, rx) = async_channel::unbounded();
        let mut r = self.routes.lock().unwrap();
        for item in r.early.remove(&channel).unwrap_or_default() { let _ = tx.try_send(item); }
        r.streams.insert(channel, tx);
        drop(r);
        self.credit(channel, 1024 * 1024);
        Ok((channel, rx, result))
    }

    /// Registers an in-flight Recycle-Bin restore so concurrent `attach()` calls wait
    /// until `herdr.trashed` is cleared on Core instead of racing into `"finished"`.
    pub fn begin_untrash(&self, address: &str) -> UntrashGuard {
        if let Ok(mut r) = self.routes.lock() {
            r.untrashing.insert(address.to_owned());
        }
        UntrashGuard { routes: Arc::clone(&self.routes), address: address.to_owned() }
    }

    pub fn attach(&self, terminal: &str, cols: u16, rows: u16, display: Value) -> Result<Attached> {
        if let Ok(mut r) = self.routes.lock() {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !r.closed && r.untrashing.contains(terminal) {
                let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else { break };
                let Ok((next, timeout)) = UNTRASH_CVAR.wait_timeout(r, rem) else { break };
                r = next;
                if timeout.timed_out() {
                    break;
                }
            }
        }
        let result = if let Some(m) = &self.mux {
            return m.attach(terminal, cols, rows, display);
        } else {
            self.call(
                "terminal.attach",
                json!({"terminal": terminal, "cols": cols, "rows": rows, "history": 2000, "display": display}),
            )?
        };
        let channel = result["channel"].as_u64().ok_or_else(|| anyhow!("attach returned no channel"))? as u32;
        let (tx, rx) = async_channel::unbounded();
        let mut r = self.routes.lock().unwrap();
        for item in r.early.remove(&channel).unwrap_or_default() {
            let _ = tx.try_send(item);
        }
        r.streams.insert(channel, tx);
        if self.hello["features"].as_array().is_some_and(|features| features.iter().any(|f| f == "automatic_input")) && result["automatic_input"] == true {
            r.automatic_input.insert(channel);
        }
        Ok(Attached { channel, stream: rx, terminal: result["terminal"].clone() })
    }

    pub fn input(&self, channel: u32, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.send(channel, DATA, bytes);
        }
    }

    /// Terminal-engine replies are not typing. Older paths require legacy DATA.
    pub fn automatic_input(&self, channel: u32, bytes: &[u8]) {
        if !bytes.is_empty() {
            let supported = match &self.mux {
                Some(m) => m.automatic_input(channel),
                None => self.routes.lock().unwrap().automatic_input.contains(&channel),
            };
            let kind = if supported { AUTOMATIC_INPUT } else { DATA };
            self.send(channel, kind, bytes);
        }
    }

    pub fn credit(&self, channel: u32, n: usize) {
        self.send(channel, CREDIT, &(n as u32).to_le_bytes());
    }

    pub fn resize(&self, channel: u32, cols: u16, rows: u16) {
        let mut p = cols.to_le_bytes().to_vec();
        p.extend(rows.to_le_bytes());
        self.send(channel, RESIZE, &p);
    }

    /// This viewer's display facts changed (colors, cell size): the core
    /// answers the program's queries with them.
    pub fn facts(&self, channel: u32, display: &Value) {
        self.send(channel, FACTS, display.to_string().as_bytes());
    }

    pub fn focus(&self, channel: u32, focused: bool) {
        self.send(channel, FOCUS, &[focused as u8]);
    }

    pub fn detach(&self, channel: u32) {
        if let Some(m) = &self.mux {
            m.detach(channel);
            return;
        }
        let mut routes = self.routes.lock().unwrap();
        routes.streams.remove(&channel);
        routes.automatic_input.remove(&channel);
        drop(routes);
        self.send(channel, CLOSE, &[]);
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock()
            && let Some(child) = child.as_mut()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A core that is never there, for tests that open the window: every call
/// fails at once, and it never reports the loss (so nothing reconnects).
#[cfg(test)]
pub fn offline() -> Arc<Core> {
    let (writer, frames) = mpsc::channel();
    std::mem::forget(frames);
    let (lost_tx, lost) = async_channel::bounded(1);
    std::mem::forget(lost_tx);
    let child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    Arc::new(Core {
        hello: Value::Null,
        writer,
        routes: Arc::new(Mutex::new(Routes { closed: true, ..Default::default() })),
        next_id: AtomicU64::new(1),
        child: Mutex::new(Some(child)),
        lost,
        mux: None,
    })
}

/// A core that answers every call at once: `terminal.run` with a new address,
/// whose argv it passes on to `runs`; anything else with `{}`.
#[cfg(test)]
pub fn answering() -> (Arc<Core>, mpsc::Receiver<Value>) {
    let (writer, frames) = mpsc::channel::<Vec<u8>>();
    let (runs_tx, runs) = mpsc::channel();
    let (lost_tx, lost) = async_channel::bounded(1);
    std::mem::forget(lost_tx);
    let routes = Arc::new(Mutex::new(Routes::default()));
    let replies = routes.clone();
    std::thread::spawn(move || {
        for (n, frame) in frames.into_iter().enumerate() {
            let Some(Ok(req)) = frame.get(herdr_proto::wire::HEADER..).map(serde_json::from_slice::<Value>) else { continue };
            let result = if req["method"] == "terminal.run" {
                let _ = runs_tx.send(req["params"]["argv"].clone());
                json!({ "address": format!("t{}", 100 + n) })
            } else {
                json!({})
            };
            let id = req["id"].as_u64().unwrap_or_default();
            if let Some(tx) = replies.lock().unwrap().replies.remove(&id) {
                let _ = tx.send(Ok(result));
            }
        }
    });
    let child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let core =
        Arc::new(Core { hello: Value::Null, writer, routes, next_id: AtomicU64::new(1), child: Mutex::new(Some(child)), lost, mux: None });
    (core, runs)
}

#[cfg(test)]
mod tests;
