//! Thread-safe Drove store backed by atomic `state.json` and append-only `items/<worker>.jsonl`.

use super::config::DrovePaths;
use super::crypto;
use super::types::*;
use crate::paths::write_atomic;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, broadcast};

const MAX_DAEMON_EVENTS: usize = 5000;
const MAX_CACHED_WORKER_ITEMS: usize = 24;
const WORKER_HEARTBEAT_EMIT_INTERVAL: Duration = Duration::from_secs(10);
const DEBOUNCED_STATE_FLUSH_INTERVAL: Duration = Duration::from_millis(200);

/// Event broadcast on every state or item mutation for SSE and long-poll waiters.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum StoreEvent {
    Change(ChangeEvent),
    Item { run_id: Option<String>, item: Item },
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedState {
    next_msg_seq: u64,
    next_event_id: u64,
    next_item_id: u64,
    #[serde(default)]
    next_contract_seq: u64,
    #[serde(default)]
    runs: BTreeMap<String, Run>,
    #[serde(default)]
    tasks: BTreeMap<String, Task>,
    #[serde(default)]
    workers: BTreeMap<String, Worker>,
    #[serde(default)]
    attempts: BTreeMap<String, Attempt>,
    #[serde(default)]
    messages: Vec<Message>,
    #[serde(default)]
    contracts: Vec<ContractPost>,
    #[serde(default)]
    daemon_events: Vec<DaemonEvent>,
}

struct StoreInner {
    data: PersistedState,
    items: HashMap<String, Vec<Item>>,
    items_lru: VecDeque<String>,
    state_file: PathBuf,
    items_dir: PathBuf,
    artifacts_dir: PathBuf,
    dirty: bool,
    mutation_seq: u64,
    last_worker_touch_emit: HashMap<String, Instant>,
}

impl StoreInner {
    /// Marks state dirty then takes the flush snapshot, without re-borrowing through the guard.
    fn dirty_then_snapshot(&mut self) -> io::Result<Option<(u64, PathBuf, Vec<u8>)>> {
        self.dirty = true;
        self.take_flush_snapshot()
    }

    fn take_flush_snapshot(&mut self) -> io::Result<Option<(u64, PathBuf, Vec<u8>)>> {
        if !self.dirty {
            return Ok(None);
        }
        self.mutation_seq += 1;
        let seq = self.mutation_seq;
        let bytes = serde_json::to_vec(&self.data).map_err(io::Error::other)?;
        self.dirty = false;
        Ok(Some((seq, self.state_file.clone(), bytes)))
    }

    fn touch_items_lru(&mut self, worker_id: &str) {
        self.items_lru.retain(|id| id != worker_id);
        self.items_lru.push_back(worker_id.to_string());
        while self.items.len() > MAX_CACHED_WORKER_ITEMS {
            let Some(pos) = self.items_lru.iter().position(|wid| {
                wid != worker_id
                    && !self
                        .data
                        .workers
                        .get(wid)
                        .is_some_and(|w| matches!(w.state, WorkerState::Busy | WorkerState::Starting))
            }) else {
                break;
            };
            if let Some(evict_id) = self.items_lru.remove(pos) {
                self.items.remove(&evict_id);
            }
        }
    }
}

fn read_worker_items_file(path: &Path) -> Vec<Item> {
    let mut loaded = Vec::new();
    if let Ok(file) = File::open(path) {
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if let Ok(item) = serde_json::from_str::<Item>(&line) {
                loaded.push(item);
            }
        }
    }
    loaded
}

fn append_item_disk(items_dir: &Path, worker_id: &str, item: &Item) -> io::Result<()> {
    crate::platform::private_dir(items_dir)?;
    let path = items_dir.join(format!("{worker_id}.jsonl"));
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    serde_json::to_writer(&mut f, item).map_err(io::Error::other)?;
    f.write_all(b"\n")?;
    Ok(())
}

pub struct CreateRunInput {
    pub objective: String,
    pub cwd: String,
    pub host: String,
    pub host_session: String,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub host_pid: Option<u32>,
    pub session_bound: Option<bool>,
    pub max_concurrency: u32,
    pub budget: Option<Budget>,
    pub verify: Option<VerifySpec>,
    pub goal: Option<GoalPolicy>,
}

pub struct CreateTaskInput {
    pub run_id: String,
    pub key: String,
    pub title: String,
    pub phase: Option<String>,
    pub spec: Spec,
    pub tags: Vec<String>,
    pub files: Vec<String>,
    pub deps: Vec<String>,
    pub output_schema: Option<Value>,
    pub isolation: Isolation,
    pub timeout_sec: Option<u64>,
    pub stall_warn_sec: Option<u64>,
    pub stall_kill_sec: Option<u64>,
    pub when: Option<TaskWhen>,
    pub assign: Option<Assign>,
    pub status: TaskStatus,
    pub result: Option<TaskResult>,
    pub kind: Option<String>,
    pub trigger_rule: Option<TriggerRule>,
    pub context: Option<Value>,
    pub exec: Option<ExecSpec>,
    pub foreach_from: Option<ForeachFrom>,
    pub template: Option<bool>,
    pub expanded_from: Option<String>,
    pub review: Option<ReviewSpec>,
    pub cache: Option<Value>,
    pub cached_from: Option<String>,
    pub retry_on_worker_reported: Option<bool>,
    pub fork_from: Option<String>,
    pub fork_mode: Option<String>,
    pub channels: Vec<String>,
}

pub struct PostMessageInput {
    pub run_id: String,
    pub kind: MessageType,
    pub from: String,
    pub to: String,
    pub thread_id: Option<String>,
    pub task_id: Option<String>,
    pub attempt_id: Option<String>,
    pub subject: String,
    pub body: Option<String>,
    pub options: Option<Vec<String>>,
    pub recommend: Option<String>,
    pub why: Option<String>,
    pub raised_by: Option<String>,
    pub raised_by_worker: Option<String>,
    pub tag: Option<String>,
    pub ai_draft: Option<MessageAiDraft>,
    pub needs_action: bool,
}

pub struct NewDaemonEvent {
    pub run_id: Option<String>,
    pub task_id: Option<String>,
    pub attempt_id: Option<String>,
    pub worker_id: Option<String>,
    pub message_id: Option<String>,
    pub category: String,
    pub kind: String,
    pub status: String,
    pub title: String,
    pub detail: Option<String>,
    pub duration_ms: Option<u64>,
    pub tokens: Option<DaemonEventTokens>,
    pub cost: Option<f64>,
}

/// Persistent in-memory + disk state store for one `DroveRuntime`.
pub struct Store {
    inner: Mutex<StoreInner>,
    /// Guards ordered `state.json` writes outside `Mutex<StoreInner>`; holds the last flushed `mutation_seq`.
    flush_lock: Mutex<u64>,
    /// Serializes per-worker JSONL item reads/appends/deletions outside `Mutex<StoreInner>`.
    items_lock: Mutex<()>,
    events: broadcast::Sender<StoreEvent>,
    flush_notify: Arc<Notify>,
    pub changed: Arc<Notify>,
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.flush_now();
    }
}

/// Coalesces bursty non-structural state updates (streaming token counters, heartbeats, `ok` events)
/// into bounded atomic `state.json` disk writes without serializing on every streaming delta.
pub async fn run_flush_loop(store: Arc<Store>, stop: Arc<Notify>) {
    let flush_blocking = |s: &Arc<Store>| {
        let s = s.clone();
        async move {
            let _ = tokio::task::spawn_blocking(move || s.flush_now()).await;
        }
    };
    loop {
        tokio::select! {
            _ = store.flush_notify.notified() => {}
            _ = stop.notified() => {
                flush_blocking(&store).await;
                break;
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(DEBOUNCED_STATE_FLUSH_INTERVAL) => {
                flush_blocking(&store).await;
            }
            _ = stop.notified() => {
                flush_blocking(&store).await;
                break;
            }
        }
    }
}

impl Store {
    pub fn open(paths: &DrovePaths) -> io::Result<Arc<Self>> {
        paths.ensure_dirs()?;
        let data: PersistedState = crate::paths::read_state(&paths.state_file)?;
        let (events, _) = broadcast::channel(2048);
        Ok(Arc::new(Self {
            inner: Mutex::new(StoreInner {
                data,
                items: HashMap::new(),
                items_lru: VecDeque::new(),
                state_file: paths.state_file.clone(),
                items_dir: paths.items_dir.clone(),
                artifacts_dir: paths.artifacts_dir.clone(),
                dirty: false,
                mutation_seq: 0,
                last_worker_touch_emit: HashMap::new(),
            }),
            flush_lock: Mutex::new(0),
            items_lock: Mutex::new(()),
            events,
            flush_notify: Arc::new(Notify::new()),
            changed: Arc::new(Notify::new()),
        }))
    }

    fn write_snapshot(&self, snapshot: io::Result<Option<(u64, PathBuf, Vec<u8>)>>) -> io::Result<()> {
        let Some((seq, state_file, bytes)) = snapshot? else {
            return Ok(());
        };
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        if seq <= *flushed {
            return Ok(());
        }
        let res = (|| {
            if let Some(parent) = state_file.parent() {
                crate::platform::private_dir(parent)?;
            }
            write_atomic(&state_file, &bytes)
        })();
        match res {
            Ok(()) => {
                *flushed = seq;
                Ok(())
            }
            Err(e) => {
                let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if g.mutation_seq == seq {
                    g.dirty = true;
                }
                Err(e)
            }
        }
    }

    /// Synchronously flushes any pending `dirty` state mutations to `state.json` after releasing `Mutex<StoreInner>`.
    pub fn flush_now(&self) -> io::Result<()> {
        let snapshot = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.take_flush_snapshot()
        };
        self.write_snapshot(snapshot)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StoreEvent> {
        self.events.subscribe()
    }

    fn emit_change(&self, table: &str, id: Value, run_id: Option<String>) {
        let _ = self.events.send(StoreEvent::Change(ChangeEvent { table: table.into(), id, run_id }));
        self.changed.notify_waiters();
    }

    // --- Runs ---------------------------------------------------------------

    /// Only an actual coordinator session gets automatic context. Never infer it from cwd.
    pub(crate) fn coordinator_views(&self, session: &str) -> Vec<crate::worktree::visibility::View> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let runs: BTreeMap<_, _> = g
            .data
            .runs
            .iter()
            .filter(|(_, r)| {
                r.coordinator.host_session == session
                    && session != "coordinator"
                    && !session.is_empty()
                    && r.trashed_at.is_none()
                    && matches!(r.status, RunStatus::Active | RunStatus::Paused)
            })
            .collect();
        if runs.is_empty() {
            return vec![];
        }
        g.data.tasks.values().filter_map(|t| super::live::view(runs.get(&t.run_id)?, t)).collect()
    }

    pub fn list_runs(&self) -> Vec<Run> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data.runs.values().cloned().collect()
    }

    pub fn get_run(&self, id: &str) -> Option<Run> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data.runs.get(id).cloned()
    }

    pub fn create_run(&self, input: CreateRunInput) -> Run {
        let now = now_iso();
        let run = Run {
            id: crypto::rand_id("run"),
            objective: input.objective,
            cwd: input.cwd,
            coordinator: CoordinatorInfo {
                host: input.host,
                host_session: input.host_session,
                generation: 1,
                agent: input.agent,
                model: input.model,
                host_pid: input.host_pid,
                session_bound: input.session_bound,
                notification: None,
            },
            max_concurrency: input.max_concurrency,
            budget: input.budget,
            status: RunStatus::Active,
            pause_reason: None,
            verify: input.verify,
            goal: input.goal,
            finalization: None,
            verified_at: None,
            name: None,
            order: None,
            trashed_at: None,
            status_before_trash: None,
            ai_usage: None,
            briefing: None,
            machine: None,
            created_at: now.clone(),
            updated_at: now,
        };
        let snapshot = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.data.runs.insert(run.id.clone(), run.clone());
            g.dirty = true;
            g.take_flush_snapshot()
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("runs", Value::String(run.id.clone()), Some(run.id.clone()));
        run
    }

    pub fn update_run(&self, id: &str, f: impl FnOnce(&mut Run)) -> Option<Run> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let run = g.data.runs.get_mut(id)?;
            f(run);
            run.updated_at = now_iso();
            let cloned = run.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("runs", Value::String(updated.id.clone()), Some(updated.id.clone()));
        Some(updated)
    }

    pub fn reorder_runs(&self, ids: &[String]) {
        let snapshot = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            for (idx, id) in ids.iter().enumerate() {
                if let Some(run) = g.data.runs.get_mut(id) {
                    run.order = Some(idx as f64);
                    run.updated_at = now_iso();
                }
            }
            g.dirty = true;
            g.take_flush_snapshot()
        };
        let _ = self.write_snapshot(snapshot);
        for id in ids {
            self.emit_change("runs", Value::String(id.clone()), Some(id.clone()));
        }
    }

    pub fn delete_run(&self, id: &str) -> bool {
        let worker_ids: Vec<String>;
        let items_dir: PathBuf;
        let artifacts_path: PathBuf;
        let (owner, receipts);
        let snapshot = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(run) = g.data.runs.remove(id) else { return false };
            owner = run.cwd;
            receipts = g
                .data
                .tasks
                .values()
                .filter(|t| t.run_id == id)
                .filter_map(|t| crate::worktree::snapshot::receipt_ref(t.delivery.as_ref()?.landed.as_ref()?))
                .collect::<Vec<_>>();
            g.data.tasks.retain(|_, t| t.run_id != id);
            g.data.attempts.retain(|_, a| a.run_id != id);
            worker_ids = g.data.workers.values().filter(|w| w.run_id == id).map(|w| w.id.clone()).collect();
            g.data.workers.retain(|_, w| w.run_id != id);
            g.data.messages.retain(|m| m.run_id != id);
            g.data.contracts.retain(|c| c.run_id != id);
            g.data.daemon_events.retain(|e| e.run_id.as_deref() != Some(id));
            for wid in &worker_ids {
                g.items.remove(wid);
                g.items_lru.retain(|id| id != wid);
            }
            items_dir = g.items_dir.clone();
            artifacts_path = g.artifacts_dir.join(id);
            g.dirty = true;
            g.take_flush_snapshot()
        };
        let _ = self.write_snapshot(snapshot);
        for reference in receipts {
            crate::worktree::snapshot::forget_receipt(std::path::Path::new(&owner), &reference);
        }
        if !worker_ids.is_empty() {
            let _ig = self.items_lock.lock().unwrap_or_else(|p| p.into_inner());
            for wid in &worker_ids {
                let _ = std::fs::remove_file(items_dir.join(format!("{wid}.jsonl")));
            }
        }
        if let Some(legacy_art) =
            artifacts_path.parent().and_then(|p| p.parent()).map(|s| s.join("secrets/artifacts").join(id))
        {
            let _ = std::fs::remove_dir_all(legacy_art);
        }
        let _ = std::fs::remove_dir_all(artifacts_path);
        self.emit_change("runs", Value::String(id.to_string()), Some(id.to_string()));
        true
    }

    pub fn count_tasks_by_run(&self) -> HashMap<String, BTreeMap<String, u32>> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut out: HashMap<String, BTreeMap<String, u32>> = HashMap::new();
        for task in g.data.tasks.values() {
            let entry = out.entry(task.run_id.clone()).or_insert_with(empty_task_counts);
            let k = task_status_str(task.status);
            *entry.entry(k.to_string()).or_insert(0) += 1;
        }
        out
    }

    // --- Tasks --------------------------------------------------------------

    pub fn list_tasks(&self, run_id: &str) -> Vec<Task> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut list: Vec<Task> = g.data.tasks.values().filter(|t| t.run_id == run_id).cloned().collect();
        list.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.key.cmp(&b.key)));
        list
    }

    pub fn get_task(&self, id: &str) -> Option<Task> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data.tasks.get(id).cloned()
    }

    pub fn find_task_in_run(&self, run_id: &str, id_or_key: &str) -> Option<Task> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data
            .tasks
            .get(id_or_key)
            .filter(|t| t.run_id == run_id)
            .cloned()
            .or_else(|| g.data.tasks.values().find(|t| t.run_id == run_id && t.key == id_or_key).cloned())
    }

    pub fn create_task(&self, input: CreateTaskInput) -> Task {
        let now = now_iso();
        let task = Task {
            id: crypto::rand_id("tsk"),
            run_id: input.run_id,
            key: input.key,
            title: input.title,
            phase: input.phase,
            spec: input.spec,
            tags: input.tags,
            files: input.files,
            deps: input.deps,
            output_schema: input.output_schema,
            isolation: input.isolation,
            effective_isolation: None,
            isolation_reason: None,
            timeout_sec: input.timeout_sec,
            stall_warn_sec: input.stall_warn_sec,
            stall_kill_sec: input.stall_kill_sec,
            when: input.when,
            assign: input.assign,
            status: input.status,
            result: input.result,
            failures: 0,
            created_at: now.clone(),
            updated_at: now,
            kind: input.kind,
            exec_phase: None,
            delivery: None,
            execution_version: Some(1),
            trigger_rule: input.trigger_rule,
            context: input.context,
            exec: input.exec,
            foreach_from: input.foreach_from,
            template: input.template,
            expansion_state: input.template.filter(|t| *t).map(|_| "pending".to_string()),
            expanded_from: input.expanded_from,
            review: input.review,
            review_state: None,
            review_circuit: None,
            candidate_result: None,
            cache: input.cache,
            cached_from: input.cached_from,
            retry_on_worker_reported: input.retry_on_worker_reported,
            fork_from: input.fork_from,
            fork_mode: input.fork_mode,
            channels: input.channels,
        };
        let snapshot = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.data.tasks.insert(task.id.clone(), task.clone());
            g.dirty = true;
            g.take_flush_snapshot()
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("tasks", Value::String(task.id.clone()), Some(task.run_id.clone()));
        task
    }

    pub fn update_task(&self, id: &str, f: impl FnOnce(&mut Task)) -> Option<Task> {
        self.change_task(id, |_| true, f)
    }

    pub fn change_task(&self, id: &str, check: impl FnOnce(&Task) -> bool, f: impl FnOnce(&mut Task)) -> Option<Task> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let task = g.data.tasks.get_mut(id)?;
            if !check(task) {
                return None;
            }
            f(task);
            task.updated_at = now_iso();
            let cloned = task.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("tasks", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    // --- Workers ------------------------------------------------------------

    pub fn list_workers(&self, run_id: Option<&str>) -> Vec<Worker> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut out: Vec<Worker> =
            g.data.workers.values().filter(|w| run_id.is_none_or(|r| w.run_id == r)).cloned().collect();
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        out
    }

    pub fn get_worker(&self, id: &str) -> Option<Worker> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data.workers.get(id).cloned()
    }

    pub fn find_worker_by_h2_agent(&self, h2_address: &str) -> Option<Worker> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data
            .workers
            .values()
            .find(|w| w.h2_agent.as_deref() == Some(h2_address) || w.session_key == h2_address)
            .cloned()
    }

    pub fn insert_worker(&self, mut worker: Worker) -> Worker {
        sanitize_worker_forked_from(&mut worker, None);
        let snapshot = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.data.workers.insert(worker.id.clone(), worker.clone());
            g.dirty = true;
            g.take_flush_snapshot()
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("workers", Value::String(worker.id.clone()), Some(worker.run_id.clone()));
        worker
    }

    pub fn update_worker(&self, id: &str, f: impl FnOnce(&mut Worker)) -> Option<Worker> {
        let (updated, structural, snap) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let worker = g.data.workers.get_mut(id)?;
            let prev_state = worker.state;
            let prev_att = worker.current_attempt_id.clone();
            let prev_wt = worker.worktree.clone();
            let prev_fork = worker.forked_from.clone();
            f(worker);
            sanitize_worker_forked_from(worker, prev_fork.as_deref());
            worker.last_active_at = now_iso();
            let structural =
                worker.state != prev_state || worker.current_attempt_id != prev_att || worker.worktree != prev_wt;
            let cloned = worker.clone();
            g.dirty = true;
            let snap = if structural { Some(g.take_flush_snapshot()) } else { None };
            (cloned, structural, snap)
        };
        if let Some(snap) = snap {
            let _ = self.write_snapshot(snap);
        } else if !structural {
            self.flush_notify.notify_one();
        }
        self.emit_change("workers", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    /// Lightweight heartbeat update for high-frequency streaming chunks: keeps `last_active_at`
    /// accurate in memory for stall watchdogs while throttling `state.json` disk flushes and
    /// `table: "workers"` SSE broadcasts to avoid snapshot storms.
    pub fn touch_worker_active(&self, id: &str) {
        let emit_run_id = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(worker) = g.data.workers.get_mut(id) else {
                return;
            };
            worker.last_active_at = now_iso();
            let run_id = worker.run_id.clone();
            g.dirty = true;
            let now = Instant::now();
            let should_emit = g
                .last_worker_touch_emit
                .get(id)
                .is_none_or(|prev| now.saturating_duration_since(*prev) >= WORKER_HEARTBEAT_EMIT_INTERVAL);
            if should_emit {
                g.last_worker_touch_emit.insert(id.to_string(), now);
                Some(run_id)
            } else {
                None
            }
        };
        if let Some(run_id) = emit_run_id {
            self.flush_notify.notify_one();
            self.emit_change("workers", Value::String(id.to_string()), Some(run_id));
        }
    }

    // --- Attempts -----------------------------------------------------------

    pub fn list_attempts(&self, run_id: Option<&str>, task_id: Option<&str>, worker_id: Option<&str>) -> Vec<Attempt> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut list: Vec<Attempt> = g
            .data
            .attempts
            .values()
            .filter(|a| {
                run_id.is_none_or(|r| a.run_id == r)
                    && task_id.is_none_or(|t| a.task_id == t)
                    && worker_id.is_none_or(|w| a.worker_id == w)
            })
            .cloned()
            .collect();
        list.sort_by(|a, b| a.started_at.cmp(&b.started_at).then_with(|| a.id.cmp(&b.id)));
        list
    }

    pub fn get_attempt(&self, id: &str) -> Option<Attempt> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data.attempts.get(id).cloned()
    }

    pub fn insert_attempt(&self, attempt: Attempt) -> Attempt {
        let snapshot = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.data.attempts.insert(attempt.id.clone(), attempt.clone());
            g.dirty = true;
            g.take_flush_snapshot()
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("attempts", Value::String(attempt.id.clone()), Some(attempt.run_id.clone()));
        attempt
    }

    pub fn update_attempt(&self, id: &str, f: impl FnOnce(&mut Attempt)) -> Option<Attempt> {
        let (updated, structural, snap) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let attempt = g.data.attempts.get_mut(id)?;
            let prev_outcome = attempt.outcome;
            let prev_ended = attempt.ended_at.clone();
            let prev_verify_rej = attempt.verify_rejections;
            let prev_review = attempt.review_round.as_ref().map(|r| r.round);
            f(attempt);
            let structural = attempt.outcome != prev_outcome
                || attempt.ended_at != prev_ended
                || attempt.verify_rejections != prev_verify_rej
                || attempt.review_round.as_ref().map(|r| r.round) != prev_review
                || attempt.ai_diagnosis.is_some();
            let cloned = attempt.clone();
            g.dirty = true;
            let snap = if structural { Some(g.take_flush_snapshot()) } else { None };
            (cloned, structural, snap)
        };
        if let Some(snap) = snap {
            let _ = self.write_snapshot(snap);
        } else if !structural {
            self.flush_notify.notify_one();
        }
        self.emit_change("attempts", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    // --- Messages -----------------------------------------------------------

    pub fn post_message(&self, input: PostMessageInput) -> Message {
        let (msg, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.data.next_msg_seq += 1;
            let seq = g.data.next_msg_seq;
            let msg = Message {
                id: crypto::rand_id("msg"),
                seq,
                run_id: input.run_id,
                kind: input.kind,
                from: input.from,
                to: input.to,
                thread_id: input.thread_id,
                task_id: input.task_id,
                attempt_id: input.attempt_id,
                subject: input.subject,
                body: input.body,
                options: input.options,
                recommend: input.recommend,
                why: input.why,
                raised_by: input.raised_by,
                raised_by_worker: input.raised_by_worker,
                tag: input.tag,
                ai_draft: input.ai_draft,
                needs_action: input.needs_action,
                handled_at: None,
                created_at: now_iso(),
            };
            g.data.messages.push(msg.clone());
            g.dirty = true;
            (msg, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("messages", Value::String(msg.id.clone()), Some(msg.run_id.clone()));
        msg
    }

    pub fn get_message(&self, id: &str) -> Option<Message> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data.messages.iter().find(|m| m.id == id).cloned()
    }

    pub fn list_messages(
        &self,
        run_id: &str,
        needs_action: Option<bool>,
        unhandled_only: bool,
        limit: Option<usize>,
    ) -> Vec<Message> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let iter = g.data.messages.iter().filter(|m| {
            m.run_id == run_id
                && needs_action.is_none_or(|na| m.needs_action == na)
                && (!unhandled_only || m.handled_at.is_none())
        });
        let mut out: Vec<Message> = iter.cloned().collect();
        if let Some(lim) = limit
            && out.len() > lim
        {
            out = out.split_off(out.len() - lim);
        }
        out
    }

    pub fn latest_reply_for(&self, run_id: &str, thread_id: &str) -> Option<Message> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data
            .messages
            .iter()
            .rev()
            .find(|m| m.run_id == run_id && m.thread_id.as_deref() == Some(thread_id) && m.kind == MessageType::Reply)
            .cloned()
    }

    pub fn drain_worker_inbox(&self, worker_id: &str, attempt_id: &str) -> Vec<Message> {
        let to_addr = format!("worker:{worker_id}");
        let mut drained = Vec::new();
        let snapshot = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let now = now_iso();
            for m in &mut g.data.messages {
                if m.to == to_addr
                    && m.kind != MessageType::Reply
                    && m.handled_at.is_none()
                    && m.attempt_id.as_deref().is_none_or(|aid| aid == attempt_id)
                {
                    m.handled_at = Some(now.clone());
                    drained.push(m.clone());
                }
            }
            if !drained.is_empty() {
                g.dirty = true;
                Some(g.take_flush_snapshot())
            } else {
                None
            }
        };
        if let Some(snap) = snapshot {
            let _ = self.write_snapshot(snap);
        }
        for m in &drained {
            self.emit_change("messages", Value::String(m.id.clone()), Some(m.run_id.clone()));
        }
        drained
    }

    /// Atomically posts a reply message and marks the parent question/escalation handled in a single
    /// lock + state flush, avoiding double serialization/fsync on the coordinator reply path.
    pub fn post_reply_and_mark_handled(&self, parent_id: &str, input: PostMessageInput) -> Message {
        let (reply, parent_updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.data.next_msg_seq += 1;
            let seq = g.data.next_msg_seq;
            let now = now_iso();
            let reply = Message {
                id: crypto::rand_id("msg"),
                seq,
                run_id: input.run_id,
                kind: input.kind,
                from: input.from,
                to: input.to,
                thread_id: input.thread_id,
                task_id: input.task_id,
                attempt_id: input.attempt_id,
                subject: input.subject,
                body: input.body,
                options: input.options,
                recommend: input.recommend,
                why: input.why,
                raised_by: input.raised_by,
                raised_by_worker: input.raised_by_worker,
                tag: input.tag,
                ai_draft: input.ai_draft,
                needs_action: input.needs_action,
                handled_at: None,
                created_at: now.clone(),
            };
            g.data.messages.push(reply.clone());
            let parent_updated = if let Some(m) = g.data.messages.iter_mut().find(|m| m.id == parent_id) {
                if m.handled_at.is_none() {
                    m.handled_at = Some(now);
                }
                Some((m.id.clone(), m.run_id.clone()))
            } else {
                None
            };
            g.dirty = true;
            (reply, parent_updated, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("messages", Value::String(reply.id.clone()), Some(reply.run_id.clone()));
        if let Some((pid, rid)) = parent_updated {
            self.emit_change("messages", Value::String(pid), Some(rid));
        }
        reply
    }

    pub fn mark_handled(&self, id: &str) -> Option<Message> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let m = g.data.messages.iter_mut().find(|m| m.id == id)?;
            if m.handled_at.is_none() {
                m.handled_at = Some(now_iso());
            }
            let cloned = m.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("messages", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    pub fn update_message(&self, id: &str, f: impl FnOnce(&mut Message)) -> Option<Message> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let m = g.data.messages.iter_mut().find(|m| m.id == id)?;
            f(m);
            let cloned = m.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("messages", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    // --- Worker Transcript Items --------------------------------------------

    fn ensure_worker_items_cached(&self, worker_id: &str) {
        let missing_path = {
            let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            (!g.items.contains_key(worker_id)).then(|| g.items_dir.join(format!("{worker_id}.jsonl")))
        };
        if let Some(path) = missing_path {
            let loaded = {
                let _ig = self.items_lock.lock().unwrap_or_else(|p| p.into_inner());
                read_worker_items_file(&path)
            };
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if !g.items.contains_key(worker_id) {
                for it in &loaded {
                    if it.id > g.data.next_item_id {
                        g.data.next_item_id = it.id;
                    }
                }
                g.items.insert(worker_id.to_string(), loaded);
            }
            g.touch_items_lru(worker_id);
        }
    }

    pub fn append_item(
        &self,
        worker_id: &str,
        attempt_id: Option<String>,
        kind: &str,
        text: Option<String>,
        tool: Option<ItemTool>,
        usage: Option<ItemUsage>,
    ) -> Item {
        self.ensure_worker_items_cached(worker_id);
        let (item, run_id, items_dir) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.data.next_item_id += 1;
            let id = g.data.next_item_id;
            let run_id = g.data.workers.get(worker_id).map(|w| w.run_id.clone());
            let item = Item {
                id,
                worker_id: worker_id.into(),
                attempt_id,
                ts: now_iso(),
                kind: kind.into(),
                text,
                tool,
                usage,
            };
            g.items.entry(worker_id.to_string()).or_default().push(item.clone());
            g.touch_items_lru(worker_id);
            g.dirty = true;
            (item, run_id, g.items_dir.clone())
        };
        {
            let _ig = self.items_lock.lock().unwrap_or_else(|p| p.into_inner());
            let _ = append_item_disk(&items_dir, worker_id, &item);
        }
        self.flush_notify.notify_one();
        let _ = self.events.send(StoreEvent::Item { run_id, item: item.clone() });
        item
    }

    pub fn list_items(
        &self,
        worker_id: &str,
        attempt_id: Option<&str>,
        before: Option<u64>,
        limit: usize,
    ) -> Vec<Item> {
        self.ensure_worker_items_cached(worker_id);
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.touch_items_lru(worker_id);
        let all = g.items.get(worker_id).map(Vec::as_slice).unwrap_or(&[]);
        let filtered: Vec<Item> = all
            .iter()
            .filter(|it| attempt_id.is_none_or(|aid| it.attempt_id.as_deref() == Some(aid)))
            .filter(|it| before.is_none_or(|b| it.id < b))
            .cloned()
            .collect();
        if filtered.len() > limit { filtered[filtered.len() - limit..].to_vec() } else { filtered }
    }

    // --- Daemon Events ------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn publish_contract(
        &self,
        run_id: &str,
        channel: &str,
        key: &str,
        author_task: &str,
        worker_id: Option<String>,
        summary: String,
        payload: Option<Value>,
    ) -> ContractPost {
        let norm_channel = {
            let trimmed = channel.trim();
            if trimmed.is_empty() { "main".to_string() } else { trimmed.trim_start_matches('#').to_string() }
        };
        let norm_key = key.trim().to_string();
        let (post, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let seq = g.data.contracts.iter().filter(|c| c.run_id == run_id).map(|c| c.seq).max().unwrap_or(0) + 1;
            if seq > g.data.next_contract_seq {
                g.data.next_contract_seq = seq;
            }
            let post = ContractPost {
                seq,
                run_id: run_id.to_string(),
                channel: norm_channel,
                key: norm_key,
                author_task: author_task.to_string(),
                worker_id,
                summary,
                payload,
                created_at: now_iso(),
            };
            g.data.contracts.push(post.clone());
            g.dirty = true;
            (post, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("contracts", Value::Number(post.seq.into()), Some(run_id.to_string()));
        post
    }

    pub fn list_contracts(&self, run_id: &str, channels: Option<&[String]>) -> Vec<ContractPost> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data
            .contracts
            .iter()
            .filter(|c| c.run_id == run_id)
            .filter(|c| match channels {
                None => true,
                Some(allowed) => {
                    c.channel == "main" || allowed.iter().any(|ch| ch == "*" || ch.trim_start_matches('#') == c.channel)
                }
            })
            .cloned()
            .collect()
    }

    pub fn get_contract(&self, run_id: &str, selector: &str) -> Option<ContractPost> {
        let clean = selector
            .trim()
            .trim_start_matches('#')
            .strip_prefix("contract:")
            .unwrap_or_else(|| selector.trim().trim_start_matches('#'));
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Ok(seq) = clean.parse::<u64>() {
            return g.data.contracts.iter().find(|c| c.run_id == run_id && c.seq == seq).cloned();
        }
        if let Some((ch, k)) = clean.split_once(':') {
            let ch_norm = ch.trim().trim_start_matches('#');
            let k_norm = k.trim();
            return g
                .data
                .contracts
                .iter()
                .rev()
                .find(|c| c.run_id == run_id && c.channel == ch_norm && c.key == k_norm)
                .cloned();
        }
        g.data.contracts.iter().rev().find(|c| c.run_id == run_id && c.key == clean).cloned()
    }

    pub fn append_daemon_event(&self, ev: NewDaemonEvent) -> DaemonEvent {
        let immediate = ev.status != "ok";
        let (event, snap) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.data.next_event_id += 1;
            let id = g.data.next_event_id;
            let event = DaemonEvent {
                id,
                ts: now_iso(),
                run_id: ev.run_id,
                task_id: ev.task_id,
                attempt_id: ev.attempt_id,
                worker_id: ev.worker_id,
                message_id: ev.message_id,
                category: ev.category,
                kind: ev.kind,
                status: ev.status,
                title: ev.title,
                detail: ev.detail,
                duration_ms: ev.duration_ms,
                tokens: ev.tokens,
                cost: ev.cost,
            };
            g.data.daemon_events.push(event.clone());
            if g.data.daemon_events.len() > MAX_DAEMON_EVENTS {
                let excess = g.data.daemon_events.len() - MAX_DAEMON_EVENTS;
                g.data.daemon_events.drain(..excess);
            }
            g.dirty = true;
            let snap = if immediate { Some(g.take_flush_snapshot()) } else { None };
            (event, snap)
        };
        if let Some(snap) = snap {
            let _ = self.write_snapshot(snap);
        } else if !immediate {
            self.flush_notify.notify_one();
        }
        let _ = self.events.send(StoreEvent::Change(ChangeEvent {
            table: "daemon_events".into(),
            id: Value::Number(event.id.into()),
            run_id: event.run_id.clone(),
        }));
        self.changed.notify_waiters();
        event
    }

    pub fn list_daemon_events(
        &self,
        run_id: Option<&str>,
        category: Option<&str>,
        status: Option<&str>,
        before: Option<u64>,
        limit: usize,
    ) -> (Vec<DaemonEvent>, bool) {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut matched: Vec<DaemonEvent> = g
            .data
            .daemon_events
            .iter()
            .rev()
            .filter(|e| {
                run_id.is_none_or(|r| e.run_id.as_deref() == Some(r))
                    && category.is_none_or(|c| e.category == c)
                    && status.is_none_or(|s| e.status == s)
                    && before.is_none_or(|b| e.id < b)
            })
            .take(limit + 1)
            .cloned()
            .collect();
        let has_more = matched.len() > limit;
        if has_more {
            matched.truncate(limit);
        }
        (matched, has_more)
    }

    // --- Artifacts ----------------------------------------------------------

    pub fn write_artifact(&self, run_id: &str, artifact_name: &str, content: &[u8]) -> io::Result<PathBuf> {
        validate_artifact_name(artifact_name)?;
        validate_artifact_name(run_id)?;
        let dir = {
            let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.artifacts_dir.join(run_id)
        };
        crate::platform::private_dir(&dir)?;
        let path = dir.join(artifact_name);
        write_atomic(&path, content)?;
        Ok(path)
    }

    pub fn existing_artifact_path(&self, run_id: &str, artifact_name: &str) -> Option<PathBuf> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let p = g.artifacts_dir.join(run_id).join(artifact_name);
        p.is_file().then_some(p).or_else(|| {
            g.artifacts_dir
                .parent()
                .map(|s| s.join("secrets/artifacts").join(run_id).join(artifact_name))
                .filter(|x| x.is_file())
        })
    }

    pub fn read_artifact_slice(
        &self,
        run_id: &str,
        artifact_name: &str,
        offset: usize,
        limit: usize,
        grep: Option<&str>,
    ) -> io::Result<Value> {
        validate_artifact_name(artifact_name)?;
        validate_artifact_name(run_id)?;
        let path = self
            .existing_artifact_path(run_id, artifact_name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "artifact not found"))?;
        let bytes = std::fs::read(path)?;
        if let Some(needle) = grep.filter(|s| !s.is_empty()) {
            let text = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = text.lines().filter(|l| l.contains(needle)).collect();
            let joined = lines.join("\n");
            let total = joined.len();
            let slice_bytes = joined.as_bytes();
            let start = offset.min(total);
            let end = start.saturating_add(limit).min(total);
            let content = String::from_utf8_lossy(&slice_bytes[start..end]).into_owned();
            return Ok(json!({
                "content": content,
                "totalBytes": total,
                "truncated": end < total,
                "offset": start,
            }));
        }
        let total = bytes.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let content = String::from_utf8_lossy(&bytes[start..end]).into_owned();
        Ok(json!({
            "content": content,
            "totalBytes": total,
            "truncated": end < total,
            "offset": start,
        }))
    }

    // --- Historical Stats ---------------------------------------------------

    pub fn compute_stats(&self) -> BTreeMap<String, StatsEntry> {
        #[derive(Default)]
        struct Acc {
            n: u32,
            success: u32,
            tokens: u64,
            cost: f64,
            duration_ms: u64,
            retried: u32,
            no_done: u32,
        }
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut by_key: BTreeMap<String, Acc> = BTreeMap::new();
        for a in g.data.attempts.values() {
            let Some(outcome) = a.outcome else { continue };
            let mut keys = vec![a.agent.clone()];
            if let Some(m) = &a.model
                && !m.trim().is_empty()
            {
                keys.push(format!("{}/{m}", a.agent));
            }
            let total_tokens = a.tokens.input + a.tokens.output + a.tokens.cache_read;
            let cost = a.cost.unwrap_or(0.0);
            let dur = a
                .ended_at
                .as_deref()
                .and_then(parse_iso_ms)
                .zip(parse_iso_ms(&a.started_at))
                .map(|(e, s)| e.saturating_sub(s))
                .unwrap_or(0);
            let is_no_done = a.failure.as_ref().is_some_and(|f| f.kind == FailureKind::NoDone);
            for k in keys {
                let acc = by_key.entry(k).or_default();
                acc.n += 1;
                if outcome == Outcome::Succeeded {
                    acc.success += 1;
                }
                acc.tokens += total_tokens;
                acc.cost += cost;
                acc.duration_ms += dur;
                if a.retry_of.is_some() {
                    acc.retried += 1;
                }
                if is_no_done {
                    acc.no_done += 1;
                }
            }
        }
        by_key
            .into_iter()
            .filter(|(_, v)| v.n > 0)
            .map(|(k, v)| {
                let n = v.n as f64;
                (
                    k,
                    StatsEntry {
                        n: v.n,
                        success: v.success,
                        avg_tokens: (v.tokens as f64) / n,
                        avg_cost: v.cost / n,
                        avg_duration_ms: (v.duration_ms as f64) / n,
                        retry_rate: (v.retried as f64) / n,
                        no_done_rate: (v.no_done as f64) / n,
                    },
                )
            })
            .collect()
    }

    // --- Cancellation-guarded atomic transitions (see drove::cancel) ------------------------

    /// Atomically cancels `task_id` under the store lock: settles every open attempt of the
    /// task as `Outcome::Failed`/`FailureKind::Cancelled`, flips the task to
    /// `TaskStatus::Cancelled`, clears `exec_phase`, and bumps `execution_version`. The
    /// snapshot is persisted first, then change events are emitted.
    pub fn cancel_task_atomic(&self, task_id: &str) -> CancelTaskResult {
        let ended = now_iso();
        let (res, snapshot, attempt_ids) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            // Decide under an immutable borrow first, then mutate attempts + task together.
            let refusal = match g.data.tasks.get(task_id) {
                None => Some(CancelStatus::AlreadyCancelled),
                Some(t) => match t.status {
                    TaskStatus::Succeeded => Some(CancelStatus::RejectedSucceeded),
                    TaskStatus::Cancelled => Some(CancelStatus::AlreadyCancelled),
                    _ if t.exec_phase == Some(TaskPhase::Integrating) => Some(CancelStatus::RejectedMerging),
                    _ => None,
                },
            };
            if let Some(status) = refusal {
                return CancelTaskResult { status, task: None, workers_to_stop: Vec::new() };
            }
            let mut workers_to_stop = Vec::new();
            let mut attempt_ids = Vec::new();
            for att in g.data.attempts.values_mut() {
                if att.task_id == task_id && att.outcome.is_none() && att.ended_at.is_none() {
                    att.outcome = Some(Outcome::Failed);
                    att.ended_at = Some(ended.clone());
                    att.failure = Some(AttemptFailure {
                        kind: FailureKind::Cancelled,
                        message: "Cancelled by coordinator".into(),
                    });
                    if att.worker_id != "exec" && !workers_to_stop.contains(&att.worker_id) {
                        workers_to_stop.push(att.worker_id.clone());
                    }
                    attempt_ids.push(att.id.clone());
                }
            }
            let cloned = {
                let task = g.data.tasks.get_mut(task_id).expect("checked above");
                task.status = TaskStatus::Cancelled;
                task.exec_phase = None;
                task.execution_version = Some(task.execution_version.unwrap_or(0) + 1);
                task.updated_at = now_iso();
                task.clone()
            };
            g.dirty = true;
            (
                CancelTaskResult { status: CancelStatus::Done, task: Some(cloned), workers_to_stop },
                g.take_flush_snapshot(),
                attempt_ids,
            )
        };
        let _ = self.write_snapshot(snapshot);
        if let Some(task) = res.task.as_ref() {
            self.emit_change("tasks", Value::String(task.id.clone()), Some(task.run_id.clone()));
        }
        for att_id in attempt_ids {
            self.emit_change("attempts", Value::String(att_id), None);
        }
        res
    }

    /// Applies `f` to the task only while it is still `Running` at `execution_version ==
    /// version` and (when given) `attempt_id` is still that task's open attempt — the guard
    /// that keeps stale `worker done` / exec callbacks (success OR failure) from overwriting
    /// a cancellation or a newer generation. Snapshot first, then emit.
    pub fn transition_task_if_live(
        &self,
        task_id: &str,
        attempt_id: Option<&str>,
        version: u64,
        f: impl FnOnce(&mut Task),
    ) -> Option<Task> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let attempt_live = attempt_id.map_or(true, |aid| {
                g.data
                    .attempts
                    .get(aid)
                    .is_some_and(|a| a.task_id == task_id && a.outcome.is_none() && a.ended_at.is_none())
            });
            let task = g.data.tasks.get_mut(task_id)?;
            if !attempt_live || task.execution_version.unwrap_or(0) != version || task.status != TaskStatus::Running {
                return None;
            }
            f(task);
            task.updated_at = now_iso();
            let cloned = task.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("tasks", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    /// Applies `f` to an attempt only while it is still open (`outcome`/`ended_at` unset).
    pub fn settle_attempt_if_open(&self, attempt_id: &str, f: impl FnOnce(&mut Attempt)) -> Option<Attempt> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let att = g.data.attempts.get_mut(attempt_id)?;
            if att.outcome.is_some() || att.ended_at.is_some() {
                return None;
            }
            f(att);
            let cloned = att.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("attempts", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    /// Marks a task `Running`/`Author` only while it is still `Ready` or promoted `Pending` —
    /// a task cancelled between the scheduler's snapshot and the attempt start never
    /// resurrects. Returns the updated task or `None` when refused.
    pub fn mark_task_running_if_ready(&self, task_id: &str, assign: impl FnOnce(&mut Task)) -> Option<Task> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let task = g.data.tasks.get_mut(task_id)?;
            if !matches!(task.status, TaskStatus::Ready | TaskStatus::Pending) {
                return None;
            }
            task.status = TaskStatus::Running;
            task.exec_phase = Some(TaskPhase::Author);
            assign(task);
            task.updated_at = now_iso();
            let cloned = task.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("tasks", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    /// Flips a live `Running` task to `Integrating` at `version`: called right AFTER the run
    /// merge lock is acquired, so the irreversible merge window is entered atomically with
    /// respect to cancellation (which refuses once it sees `Integrating`).
    pub fn mark_task_integrating_guarded(&self, task_id: &str, version: u64) -> Option<Task> {
        self.transition_task_if_live(task_id, None, version, |t| t.exec_phase = Some(TaskPhase::Integrating))
    }

    /// Settles the attempt AND the task together in ONE critical section, guarded by the
    /// observed `execution_version`, the task still being `Running`, and the attempt still
    /// being open — the success path of `worker done` and `exec` finalization must never
    /// split (attempt Succeeded while the task stays Cancelled, or vice versa).
    pub fn finish_task_and_attempt_atomic(
        &self,
        task_id: &str,
        attempt_id: &str,
        version: u64,
        attempt_f: impl FnOnce(&mut Attempt),
        task_f: impl FnOnce(&mut Task),
    ) -> Option<(Task, Attempt)> {
        let (task_updated, att_updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let data = &mut g.data;
            let task = data.tasks.get_mut(task_id)?;
            if task.execution_version.unwrap_or(0) != version || task.status != TaskStatus::Running {
                return None;
            }
            let att = data.attempts.get_mut(attempt_id)?;
            if att.task_id != task_id || att.outcome.is_some() || att.ended_at.is_some() {
                return None;
            }
            attempt_f(att);
            task_f(task);
            task.updated_at = now_iso();
            (task.clone(), att.clone(), g.dirty_then_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("tasks", Value::String(task_updated.id.clone()), Some(task_updated.run_id.clone()));
        self.emit_change("attempts", Value::String(att_updated.id.clone()), Some(att_updated.run_id.clone()));
        Some((task_updated, att_updated))
    }

    /// Settles the attempt only while its task is still live at `version` (one lock) — the
    /// stale-failure guard for `worker done --outcome failed` and exec failure finalization.
    pub fn settle_attempt_if_task_live(
        &self,
        task_id: &str,
        attempt_id: &str,
        version: u64,
        attempt_f: impl FnOnce(&mut Attempt),
    ) -> Option<Attempt> {
        let (att_updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            // Cancellation wins: a task already Cancelled (or on a newer generation) must not
            // collect an attempt settle from a stale failure callback.
            {
                let task = g.data.tasks.get(task_id)?;
                if task.execution_version.unwrap_or(0) != version || task.status == TaskStatus::Cancelled {
                    return None;
                }
            }
            let att = g.data.attempts.get_mut(attempt_id)?;
            if att.task_id != task_id || att.outcome.is_some() || att.ended_at.is_some() {
                return None;
            }
            attempt_f(att);
            let cloned = att.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("attempts", Value::String(att_updated.id.clone()), Some(att_updated.run_id.clone()));
        Some(att_updated)
    }

    /// All-or-none run cancellation in ONE critical section (the same store lock that flips
    /// tasks to `Integrating`, so a task entering its merge window and a run cancellation can
    /// never interleave): refuses with the blocking task keys when any non-terminal task is
    /// already integrating, otherwise cancels every non-terminal task of the run together.
    pub fn cancel_run_atomic(&self, run_id: &str) -> Result<(Vec<Task>, Vec<String>), Vec<String>> {
        self.cancel_open_tasks(run_id, true)
    }
    pub fn cancel_open_tasks(&self, run_id: &str, cancel_run: bool) -> Result<(Vec<Task>, Vec<String>), Vec<String>> {
        let ended = now_iso();
        let (res, snapshot, touched) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let blockers: Vec<String> = g
                .data
                .tasks
                .values()
                .filter(|t| {
                    t.run_id == run_id
                        && (t.exec_phase == Some(TaskPhase::Integrating)
                            || (!cancel_run && t.status == TaskStatus::AwaitingApproval))
                })
                .map(|t| t.key.clone())
                .collect();
            if !blockers.is_empty() {
                return Err(blockers);
            }
            if cancel_run && let Some(run) = g.data.runs.get_mut(run_id) {
                run.status = RunStatus::Done;
                run.pause_reason = Some("cancelled".into());
            }
            let mut updated_tasks = Vec::new();
            let mut workers_to_stop = Vec::new();
            let mut touched_ids: Vec<(String, String)> = Vec::new();
            let target_ids: Vec<String> = g
                .data
                .tasks
                .values()
                .filter(|t| {
                    t.run_id == run_id
                        && !matches!(
                            t.status,
                            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Cancelled | TaskStatus::Skipped
                        )
                })
                .map(|t| t.id.clone())
                .collect();
            for att in g.data.attempts.values_mut() {
                if target_ids.contains(&att.task_id) && att.outcome.is_none() && att.ended_at.is_none() {
                    att.outcome = Some(Outcome::Failed);
                    att.ended_at = Some(ended.clone());
                    att.failure = Some(AttemptFailure {
                        kind: FailureKind::Cancelled,
                        message: "Cancelled by coordinator".into(),
                    });
                    if att.worker_id != "exec" && !workers_to_stop.contains(&att.worker_id) {
                        workers_to_stop.push(att.worker_id.clone());
                    }
                    touched_ids.push((att.id.clone(), att.run_id.clone()));
                }
            }
            for tid in &target_ids {
                if let Some(task) = g.data.tasks.get_mut(tid) {
                    task.status = TaskStatus::Cancelled;
                    task.exec_phase = None;
                    task.execution_version = Some(task.execution_version.unwrap_or(0) + 1);
                    task.updated_at = now_iso();
                    updated_tasks.push(task.clone());
                }
            }
            g.dirty = true;
            ((updated_tasks, workers_to_stop), g.take_flush_snapshot(), touched_ids)
        };
        let _ = self.write_snapshot(snapshot);
        for t in &res.0 {
            self.emit_change("tasks", Value::String(t.id.clone()), Some(t.run_id.clone()));
        }
        for (att_id, run) in touched {
            self.emit_change("attempts", Value::String(att_id), Some(run));
        }
        Ok(res)
    }

    /// Finalizes a run only while it is still `Active` and not already cancelled — the same
    /// store lock shared with `Integrating` flips and `cancel_run_atomic`, so `complete` and
    /// `cancel run` can never both win.
    pub fn finalize_run_if_active(&self, run_id: &str, f: impl FnOnce(&mut Run)) -> Option<Run> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if g.data.tasks.values().any(|t| {
                t.run_id == run_id
                    && t.template != Some(true)
                    && (!super::scheduler::is_terminal_status(t.status) || t.exec_phase == Some(TaskPhase::Integrating))
            }) {
                return None;
            }
            let run = g.data.runs.get_mut(run_id)?;
            if run.status != RunStatus::Active || run.pause_reason.as_deref() == Some("cancelled") {
                return None;
            }
            f(run);
            let cloned = run.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("runs", Value::String(updated.id.clone()), Some(updated.id.clone()));
        Some(updated)
    }

    /// Explicit reactivation (the `retry` endpoint): bumps a fresh `execution_version`
    /// generation so in-flight callbacks from the previous generation become stale.
    pub fn reactivate_task_new_generation(&self, task_id: &str, f: impl FnOnce(&mut Task)) -> Option<Task> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let task = g.data.tasks.get_mut(task_id)?;
            f(task);
            task.execution_version = Some(task.execution_version.unwrap_or(0) + 1);
            task.exec_phase = None;
            task.updated_at = now_iso();
            let cloned = task.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("tasks", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }
}

pub fn empty_task_counts() -> BTreeMap<String, u32> {
    ["pending", "ready", "running", "awaiting_approval", "succeeded", "failed", "blocked", "cancelled", "skipped"]
        .into_iter()
        .map(|k| (k.to_string(), 0))
        .collect()
}

pub fn task_status_str(s: TaskStatus) -> &'static str {
    match s {
        TaskStatus::AwaitingApproval => "awaiting_approval",
        TaskStatus::Pending => "pending",
        TaskStatus::Ready => "ready",
        TaskStatus::Running => "running",
        TaskStatus::Succeeded => "succeeded",
        TaskStatus::Failed => "failed",
        TaskStatus::Blocked => "blocked",
        TaskStatus::Cancelled => "cancelled",
        TaskStatus::Skipped => "skipped",
    }
}

fn validate_artifact_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 200
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid artifact identifier"));
    }
    Ok(())
}

fn sanitize_worker_forked_from(worker: &mut Worker, prev_fork: Option<&str>) {
    let is_self = worker.forked_from.as_deref().is_some_and(|src| {
        let trimmed = src.trim();
        trimmed.is_empty() || trimmed == worker.id || worker.h2_agent.as_deref() == Some(trimmed)
    });
    if is_self {
        worker.forked_from = prev_fork
            .map(str::trim)
            .filter(|p| !p.is_empty() && *p != worker.id && worker.h2_agent.as_deref() != Some(*p))
            .map(String::from);
    }
}

/// Ensures path `p` stays inside directory `root`.
pub fn path_is_inside(root: &Path, candidate: &Path) -> bool {
    let Ok(r) = root.canonicalize() else { return false };
    let Ok(c) = candidate.canonicalize() else { return false };
    c.starts_with(&r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> Arc<Store> {
        let dir = std::env::temp_dir().join(format!("herdr2-store-test-{}", crypto::rand_id("t")));
        let paths = DrovePaths::from_paths(&crate::paths::Paths {
            state: dir.clone(),
            config: dir.join("config.toml"),
            socket: dir.join("core.sock"),
            holder_socket: dir.join("core.holder.sock"),
        });
        Store::open(&paths).expect("open temp store")
    }

    #[test]
    fn touch_worker_active_throttles_workers_change_events() {
        let store = temp_store();
        let mut rx = store.subscribe();
        let w = Worker {
            id: "wrk_1".into(),
            run_id: "run_1".into(),
            agent: "codex".into(),
            model: None,
            context_window: None,
            effort: None,
            fast: None,
            session_key: "run_1:wrk_1".into(),
            h2_agent: Some("a5q".into()),
            cwd: "/tmp".into(),
            worktree: None,
            state: WorkerState::Busy,
            current_attempt_id: Some("att_1".into()),
            pid: None,
            fingerprint: Fingerprint::default(),
            context: WorkerContext::default(),
            totals: WorkerTotals::default(),
            created_at: now_iso(),
            last_active_at: now_iso(),
            role: Some("coder".into()),
            forked_from: Some("a5p".into()),
            protocol_gen: Some(1),
            read_only_dir: None,
        };
        store.insert_worker(w);
        let _ = rx.try_recv(); // drain insert event

        // Calling touch_worker_active 20 times in a burst must emit at most 1 workers ChangeEvent.
        for _ in 0..20 {
            store.touch_worker_active("wrk_1");
        }
        let mut emitted = 0usize;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, StoreEvent::Change(c) if c.table == "workers") {
                emitted += 1;
            }
        }
        assert_eq!(emitted, 1, "heartbeat touches must be throttled to prevent snapshot storms");
    }

    #[test]
    fn worker_forked_from_rejects_self_reference() {
        let store = temp_store();
        let w = Worker {
            id: "wrk_self".into(),
            run_id: "run_1".into(),
            agent: "codex".into(),
            model: None,
            context_window: None,
            effort: None,
            fast: None,
            session_key: "run_1:wrk_self".into(),
            h2_agent: Some("a5q".into()),
            cwd: "/tmp".into(),
            worktree: None,
            state: WorkerState::Busy,
            current_attempt_id: Some("att_1".into()),
            pid: None,
            fingerprint: Fingerprint::default(),
            context: WorkerContext::default(),
            totals: WorkerTotals::default(),
            created_at: now_iso(),
            last_active_at: now_iso(),
            role: Some("coder".into()),
            forked_from: Some("a5p".into()),
            protocol_gen: Some(1),
            read_only_dir: None,
        };
        store.insert_worker(w);
        let updated = store.update_worker("wrk_self", |upd| {
            upd.forked_from = Some("a5q".into());
        });
        assert_eq!(updated.unwrap().forked_from.as_deref(), Some("a5p"));
    }

    #[test]
    fn items_lru_evicts_cold_idle_workers_and_reloads_transparently() {
        let store = temp_store();
        store.insert_worker(Worker {
            id: "wrk_busy".into(),
            run_id: "run_1".into(),
            agent: "codex".into(),
            model: None,
            context_window: None,
            effort: None,
            fast: None,
            session_key: "run_1:wrk_busy".into(),
            h2_agent: Some("a1".into()),
            cwd: "/tmp".into(),
            worktree: None,
            state: WorkerState::Busy,
            current_attempt_id: Some("att_b".into()),
            pid: None,
            fingerprint: Fingerprint::default(),
            context: WorkerContext::default(),
            totals: WorkerTotals::default(),
            created_at: now_iso(),
            last_active_at: now_iso(),
            role: Some("coder".into()),
            forked_from: None,
            protocol_gen: Some(1),
            read_only_dir: None,
        });
        store.append_item("wrk_busy", Some("att_b".into()), "assistant", Some("busy-live".into()), None, None);

        for i in 0..30 {
            let wid = format!("wrk_idle_{i}");
            store.insert_worker(Worker {
                id: wid.clone(),
                run_id: "run_1".into(),
                agent: "codex".into(),
                model: None,
                context_window: None,
                effort: None,
                fast: None,
                session_key: format!("run_1:{wid}"),
                h2_agent: None,
                cwd: "/tmp".into(),
                worktree: None,
                state: WorkerState::Idle,
                current_attempt_id: None,
                pid: None,
                fingerprint: Fingerprint::default(),
                context: WorkerContext::default(),
                totals: WorkerTotals::default(),
                created_at: now_iso(),
                last_active_at: now_iso(),
                role: Some("coder".into()),
                forked_from: None,
                protocol_gen: Some(1),
                read_only_dir: None,
            });
            store.append_item(&wid, None, "assistant", Some(format!("msg-{i}")), None, None);
        }

        {
            let g = store.inner.lock().unwrap();
            assert!(g.items.len() <= MAX_CACHED_WORKER_ITEMS, "in-memory items cache exceeded cap: {}", g.items.len());
            assert!(g.items.contains_key("wrk_busy"), "busy worker must remain pinned in memory cache");
            assert!(!g.items.contains_key("wrk_idle_0"), "oldest idle worker should have been evicted from RAM");
        }

        // Reading evicted worker transparently reloads from JSONL on disk.
        let reloaded = store.list_items("wrk_idle_0", None, None, 10);
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].text.as_deref(), Some("msg-0"));
    }

    #[test]
    fn publish_contract_numbers_sequentially_per_run() {
        let dir = std::env::temp_dir().join(format!("herdr2-contract-seq-{}", super::super::crypto::rand_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = crate::paths::Paths {
            state: dir.clone(),
            config: dir.join("config.toml"),
            socket: dir.join("core.sock"),
            holder_socket: dir.join("core.holder.sock"),
        };
        let dpaths = super::super::config::DrovePaths::from_paths(&paths);
        let store = Store::open(&dpaths).unwrap();

        let c_a1 = store.publish_contract("run_a", "contract", "api", "t1", None, "s1".into(), None);
        let c_a2 = store.publish_contract("run_a", "contract", "schema", "t2", None, "s2".into(), None);
        let c_b1 = store.publish_contract("run_b", "contract", "api", "t1", None, "sb1".into(), None);

        assert_eq!(c_a1.seq, 1);
        assert_eq!(c_a2.seq, 2);
        assert_eq!(c_b1.seq, 1, "new run must start contract numbering at #contract:1");

        let _ = std::fs::remove_dir_all(dir);
    }

    fn cancel_test_fixture(store: &Arc<Store>) -> (Task, Attempt) {
        let run = store.create_run(CreateRunInput {
            objective: "cancel test".into(),
            cwd: "/tmp".into(),
            host: "local".into(),
            host_session: "a1".into(),
            agent: None,
            model: None,
            host_pid: None,
            session_bound: None,
            max_concurrency: 2,
            budget: None,
            verify: None,
            goal: None,
        });
        let task = store.create_task(CreateTaskInput {
            run_id: run.id.clone(),
            key: "t".into(),
            title: "t".into(),
            phase: None,
            spec: Spec {
                target: "t".into(),
                change: "c".into(),
                constraints: None,
                ownership: None,
                acceptance: "a".into(),
                verify: None,
            },
            tags: vec![],
            files: vec![],
            deps: vec![],
            output_schema: None,
            isolation: Isolation::None,
            timeout_sec: None,
            stall_warn_sec: None,
            stall_kill_sec: None,
            when: None,
            assign: None,
            status: TaskStatus::Ready,
            result: None,
            kind: None,
            trigger_rule: None,
            context: None,
            exec: None,
            foreach_from: None,
            template: None,
            expanded_from: None,
            review: None,
            cache: None,
            cached_from: None,
            retry_on_worker_reported: None,
            fork_from: None,
            fork_mode: None,
            channels: vec![],
        });
        let attempt = Attempt {
            id: format!("att_{}", crypto::rand_id("x")),
            task_id: task.id.clone(),
            run_id: run.id.clone(),
            worker_id: "w1".into(),
            agent: "fake".into(),
            model: None,
            effort: None,
            fast: None,
            route_reason: "test".into(),
            reused: false,
            retry_of: None,
            hint: None,
            started_at: now_iso(),
            ended_at: None,
            awaiting_late_done: None,
            tokens: TokenCounts::default(),
            cost: None,
            estimated: None,
            outcome: None,
            failure: None,
            result: None,
            kind: None,
            review_round: None,
            verifying: None,
            verify_rejections: None,
            stagnant_rejections: None,
            last_verify_hash: None,
            last_tree_sha: None,
            verify_log_artifact_id: None,
            verify_ai_digest: None,
            ai_diagnosis: None,
            spinning_detected_at: None,
        };
        store.insert_attempt(attempt.clone());
        store.mark_task_running_if_ready(&task.id, |_| {}).expect("start");
        (task, attempt)
    }

    #[test]
    fn cancel_task_atomic_rejects_succeeded_and_merging_and_is_idempotent() {
        let store = temp_store();
        let (task, attempt) = cancel_test_fixture(&store);
        let v0 = store.get_task(&task.id).unwrap().execution_version.unwrap_or(0);

        let res = store.cancel_task_atomic(&task.id);
        assert_eq!(res.status, CancelStatus::Done);
        assert_eq!(res.workers_to_stop, vec!["w1".to_string()]);
        let t = store.get_task(&task.id).unwrap();
        assert_eq!(t.status, TaskStatus::Cancelled);
        assert_eq!(t.exec_phase, None);
        assert_eq!(t.execution_version, Some(v0 + 1), "cancel must bump the generation");
        let att = store.get_attempt(&attempt.id).unwrap();
        assert_eq!(att.outcome, Some(Outcome::Failed));
        assert_eq!(att.failure.unwrap().kind, FailureKind::Cancelled);

        // Idempotent.
        assert_eq!(store.cancel_task_atomic(&task.id).status, CancelStatus::AlreadyCancelled);
        // Stale finish from the cancelled generation is refused (success and failure alike).
        assert!(
            store
                .transition_task_if_live(&task.id, Some(&attempt.id), v0, |t| t.status = TaskStatus::Succeeded)
                .is_none()
        );

        // Succeeded tasks are final.
        let (ok_task, _) = cancel_test_fixture(&store);
        store.transition_task_if_live(
            &ok_task.id,
            None,
            store.get_task(&ok_task.id).unwrap().execution_version.unwrap_or(0),
            |t| {
                t.status = TaskStatus::Succeeded;
            },
        );
        assert_eq!(store.cancel_task_atomic(&ok_task.id).status, CancelStatus::RejectedSucceeded);

        // Integrating (merge writeback started) refuses cancellation — the merge lock contract.
        let (merging, _) = cancel_test_fixture(&store);
        let mv = store.get_task(&merging.id).unwrap().execution_version.unwrap_or(0);
        store.mark_task_integrating_guarded(&merging.id, mv).expect("integrating");
        assert_eq!(store.cancel_task_atomic(&merging.id).status, CancelStatus::RejectedMerging);
        assert_eq!(store.get_task(&merging.id).unwrap().status, TaskStatus::Running, "merge refusal mutates nothing");
    }

    /// Bounded 100-iteration race at the store layer: a guarded success write racing an atomic
    /// cancel. Invariant: the task ends in exactly ONE terminal state — Cancelled (cancel won,
    /// guarded finish refused) or Succeeded (finish won, cancel then rejected) — never success
    /// after cancellation, and `execution_version` never goes backwards.
    #[test]
    fn cancel_vs_guarded_finish_race_100_iterations() {
        let store = temp_store();
        for i in 0..100 {
            let (task, attempt) = cancel_test_fixture(&store);
            let version = store.get_task(&task.id).unwrap().execution_version.unwrap_or(0);
            let s = store.clone();
            let (tid, aid) = (task.id.clone(), attempt.id.clone());
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let b2 = barrier.clone();
            let finisher = std::thread::spawn(move || {
                b2.wait();
                s.finish_task_and_attempt_atomic(
                    &tid,
                    &aid,
                    version,
                    |a| {
                        a.outcome = Some(Outcome::Succeeded);
                        a.ended_at = Some(now_iso());
                    },
                    |t| t.status = TaskStatus::Succeeded,
                )
                .is_some()
            });
            barrier.wait();
            let cancel_status = store.cancel_task_atomic(&task.id).status;
            let finish_won = finisher.join().unwrap();
            let t = store.get_task(&task.id).unwrap();
            match cancel_status {
                CancelStatus::Done | CancelStatus::AlreadyCancelled => {
                    assert_eq!(t.status, TaskStatus::Cancelled, "iter {i}: cancel won but task is {:?}", t.status);
                    assert!(!finish_won, "iter {i}: guarded finish must be refused once cancelled");
                }
                CancelStatus::RejectedSucceeded => {
                    assert_eq!(t.status, TaskStatus::Succeeded, "iter {i}: finish won but task is {:?}", t.status);
                    assert!(finish_won, "iter {i}: rejection must come from an actual success");
                }
                other => panic!("iter {i}: unexpected cancel status {other:?}"),
            }
            assert!(t.execution_version.unwrap_or(0) >= version, "iter {i}: version must be monotonic");
            let att = store.get_attempt(&attempt.id).unwrap();
            assert!(att.outcome.is_some(), "iter {i}: attempt must be settled exactly once");
        }
    }
}

/// Result of an atomic task cancellation attempt.
#[derive(Clone, Debug)]
pub struct CancelTaskResult {
    pub status: CancelStatus,
    pub task: Option<Task>,
    /// Worker ids whose (now-settled) attempts were tied to the task, including reviewers.
    pub workers_to_stop: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelStatus {
    /// Task transitioned to `Cancelled` (attempts settled, version bumped).
    Done,
    /// Task was already cancelled — idempotent no-op.
    AlreadyCancelled,
    /// Succeeded tasks are final and cannot be cancelled.
    RejectedSucceeded,
    /// Merge writeback started (Integrating, after the run merge lock was taken):
    /// refusing so the irreversible merge is never half-acknowledged.
    RejectedMerging,
}
