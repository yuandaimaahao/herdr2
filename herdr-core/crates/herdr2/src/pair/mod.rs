//! Pair Mode runtime: 1-to-1 Master (`t*` or `a*`) <-> Sub-Agent (headless ACP `a*` by default,
//! or background PTY CLI `t*` when `spec.kind` is `cli`) collaboration.
//!
//! Provides lazy-spawned, warm-reused sub-agents with automatic Git Ref checkpoints,
//! optional first-turn distilled context sync, independent verify execution, incremental diff
//! extraction, one-click rollback, and reactive label mirroring onto the parent session.
//! An optional independent read-only Reviewer agent (`spec.reviewer`) audits completed
//! dispatches with an N-round circuit breaker before fixes hand off to the main agent.

pub(crate) mod diff_parse;
pub(crate) mod live_status;
pub(crate) mod mcp_tool;
pub(crate) mod patch_file;
pub(crate) mod prompts;
pub(crate) mod reviewer;
pub(crate) mod rollback;
pub mod store;
pub(crate) mod telemetry;
pub mod types;
pub(crate) mod verify;

pub use types::{is_pair_child_label, is_pair_child_role};

use crate::api::run::{PairCliSpawnSpec, PairSpawnSpec, spawn_pair_agent, spawn_pair_cli_terminal};
use crate::checkpoint::{self, CheckpointFileStat};
use crate::paths::Paths;
use crate::permissions::{PublicPermission, PublicPermissionOption};
use crate::rpc::RpcError;
use crate::runtime::{Core, TargetKey, now_ms};
use prompts::*;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use store::{
    config_path_from_core_config, load_config, load_state, resolve_default_sub, save_config, save_state,
    state_path_from_state_dir,
};
pub(crate) mod integration;
pub(crate) mod isolation;
use telemetry::{extract_cli_sub_post_turn, wait_while_sub_working};
use types::*;
use verify::*;

const VERIFY_TIMEOUT_SECS: u64 = types::DEFAULT_VERIFY_TIMEOUT_SEC;
const LIVENESS_HEARTBEAT_SECS: u64 = 30;
const DEAD_STALL_WATCHDOG_SECS: u64 = 900;
const MAX_SPEC_FIELD_BYTES: usize = 8 * 1024;
const PAIR_LABEL_KEYS: &[&str] = &[
    "pair.agent",
    "pair.kind",
    "pair.model",
    "pair.effort",
    "pair.fast",
    "pair.sub",
    "pair.status",
    "pair.last_dispatch",
    "pair.last_files",
    "pair.reviewer.agent",
    "pair.reviewer.kind",
    "pair.reviewer.model",
    "pair.reviewer.max_rounds",
    "pair.reviewer",
];

struct PairInner {
    config: PairConfig,
    state: PairStateFile,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SubTurnOutcome {
    usage: PairTokenUsage,
    cancelled: bool,
    /// Preferred concise reply excerpt (e.g. final assistant block) for `summary`,
    /// avoiding intermediate tool-preface narration from earlier in the turn.
    summary_reply: Option<String>,
}

/// Last `<h2-pair>` context injected via a `PreInvocation` hook, keyed by main session:
/// such hooks fire on every tool step / background wakeup inside one user turn (Antigravity),
/// so the per-turn context must be deduplicated down to one injection per real turn advance.
#[derive(Clone, Debug, Default)]
struct PreInvDedup {
    session_id: Option<String>,
    session_turn: Option<u64>,
    prompt: Option<String>,
    binding_epoch: u64,
    urgent_flags: (bool, bool),
}

#[derive(Clone, Debug, Default)]
struct SteerSync {
    in_flight: usize,
    generation: u64,
    latest_turn: Option<u64>,
    last_interrupt_ms: Option<u64>,
}

struct SteerInFlightGuard<'a> {
    runtime: &'a PairRuntime,
    main_addr: String,
    finished: bool,
}

impl<'a> SteerInFlightGuard<'a> {
    fn complete(mut self, latest_turn: u64, interrupt_ms: Option<u64>) {
        let mut map = self.runtime.steer_sync.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(self.main_addr.clone()).or_default();
        entry.in_flight = entry.in_flight.saturating_sub(1);
        entry.generation = entry.generation.saturating_add(1);
        entry.latest_turn = Some(entry.latest_turn.map_or(latest_turn, |prev| prev.max(latest_turn)));
        if let Some(ms) = interrupt_ms {
            entry.last_interrupt_ms = Some(entry.last_interrupt_ms.map_or(ms, |prev| prev.max(ms)));
        }
        self.finished = true;
    }
}

impl Drop for SteerInFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut map = self.runtime.steer_sync.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(entry) = map.get_mut(&self.main_addr) {
                entry.in_flight = entry.in_flight.saturating_sub(1);
            }
        }
    }
}

/// Core-owned Pair Mode runtime.
pub struct PairRuntime {
    config_path: PathBuf,
    state_path: PathBuf,
    session_slug: String,
    inner: Mutex<PairInner>,
    dispatch_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    sub_usage_turns: Mutex<HashMap<(u32, u64), SubTurnOutcome>>,
    steer_sync: Mutex<HashMap<String, SteerSync>>,
    pre_inv_dedup: Mutex<HashMap<String, PreInvDedup>>,
    event_seq: AtomicU64,
}

impl PairRuntime {
    pub fn open(paths: &Paths) -> io::Result<Arc<Self>> {
        let config_path = config_path_from_core_config(&paths.config);
        let state_path = state_path_from_state_dir(&paths.state);
        let config = load_config(&config_path);
        let state = load_state(&state_path);
        let session_raw =
            paths.state.file_name().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("default");
        let session_slug = checkpoint::slug_segment(session_raw);
        Ok(Arc::new(Self {
            config_path,
            state_path,
            session_slug,
            inner: Mutex::new(PairInner { config, state }),
            dispatch_locks: Mutex::new(HashMap::new()),
            sub_usage_turns: Mutex::new(HashMap::new()),
            steer_sync: Mutex::new(HashMap::new()),
            pre_inv_dedup: Mutex::new(HashMap::new()),
            event_seq: AtomicU64::new(0),
        }))
    }

    fn begin_steer<'a>(&'a self, main_addr: &str) -> SteerInFlightGuard<'a> {
        let mut map = self.steer_sync.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(main_addr.to_string()).or_default();
        entry.in_flight = entry.in_flight.saturating_add(1);
        SteerInFlightGuard { runtime: self, main_addr: main_addr.to_string(), finished: false }
    }

    fn steer_state(&self, main_addr: &str) -> (usize, u64, Option<u64>) {
        let map = self.steer_sync.lock().unwrap_or_else(|p| p.into_inner());
        map.get(main_addr).map_or((0, 0, None), |s| (s.in_flight, s.generation, s.latest_turn))
    }

    fn last_steer_interrupt_ms(&self, main_addr: &str) -> Option<u64> {
        let map = self.steer_sync.lock().unwrap_or_else(|p| p.into_inner());
        map.get(main_addr).and_then(|s| s.last_interrupt_ms)
    }

    /// Starts the periodic idle-TTL reaper that hibernates unused paired sub-agent processes
    /// while preserving their `PairBinding` so the next dispatch transparently re-spawns/claims.
    pub fn start_reaper(core: &Arc<Core>) {
        let weak = Arc::downgrade(core);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let Some(core) = weak.upgrade() else {
                    break;
                };
                if core.lock().stopping {
                    break;
                }
                core.pair.sweep_idle_sub_agents(&core).await;
            }
        });
    }

    /// Hibernates live paired sub-agents (`a*` or `t*`) that have remained idle past `spec.idle_ttl_sec` (`> 0`).
    /// When using the default TTL (`DEFAULT_IDLE_TTL_SEC`), sub-agents stay warm while host RAM is abundant.
    pub async fn sweep_idle_sub_agents(&self, core: &Arc<Core>) -> Vec<String> {
        let now = now_ms();
        let mem_abundant = crate::platform::is_memory_abundant(core.settings().idle_park_below_available_mb);
        // `(main, target, custom_argv, is_reviewer)`: idle paired sub-agents AND reviewers hibernate.
        let candidates: Vec<(String, TargetKey, bool, bool)> = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner
                .state
                .bindings
                .iter()
                .flat_map(|(main_addr, b)| {
                    let mut out: Vec<(String, TargetKey, bool, bool)> = Vec::new();
                    if b.spec.idle_ttl_sec == 0 || b.status != PairStatus::Ready || b.active_dispatch_id.is_some() {
                        return out;
                    }
                    if mem_abundant && b.spec.idle_ttl_sec == types::DEFAULT_IDLE_TTL_SEC {
                        return out;
                    }
                    let last = b.last_active_ms.max(b.updated_ms).max(b.bound_ms);
                    if now.saturating_sub(last) < b.spec.idle_ttl_sec.saturating_mul(1000) {
                        return out;
                    }
                    if let Some(tk) = b.sub_addr.as_deref().and_then(parse_sub_target) {
                        out.push((main_addr.clone(), tk, !b.spec.argv.is_empty(), false));
                    }
                    if let Some(tk) = b.reviewer_addr.as_deref().and_then(parse_sub_target) {
                        out.push((
                            main_addr.clone(),
                            tk,
                            b.spec.reviewer.as_ref().is_some_and(|r| !r.argv.is_empty()),
                            true,
                        ));
                    }
                    out
                })
                .collect::<Vec<_>>()
        };
        if candidates.is_empty() {
            return Vec::new();
        }

        let eligible: Vec<(String, TargetKey, bool)> = {
            let st = core.lock();
            candidates
                .into_iter()
                .filter_map(|(main_addr, target, custom_argv, _is_reviewer)| {
                    let idle_ok = match target {
                        TargetKey::Agent(sid) => st.reg.agents.get(&sid).is_some_and(|a| {
                            is_acp_sub_healthy(a)
                                && !a.keep
                                && a.status.as_ref().is_none_or(|s| s.state == "idle")
                                && st.inboxes.get(&sid).is_none_or(|q| q.is_empty())
                        }),
                        TargetKey::Terminal(tid) => st.pty_reg.terminals.get(&tid).is_some_and(|t| {
                            is_pty_sub_healthy(t, custom_argv)
                                && !t.keep
                                && t.status.as_ref().is_none_or(|s| matches!(s.state.as_str(), "idle" | "done"))
                        }),
                    };
                    idle_ok.then_some((main_addr, target, _is_reviewer))
                })
                .collect()
        };
        if eligible.is_empty() {
            return Vec::new();
        }

        let mut hibernated = Vec::new();
        let mut kill_targets = Vec::new();
        for (main_addr, target, is_reviewer) in eligible {
            let lock = self.dispatch_lock_for(&main_addr);
            let Ok(_guard) = lock.try_lock() else {
                continue;
            };
            let updated = {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let Some(b) = inner.state.bindings.get_mut(&main_addr) else {
                    continue;
                };
                if b.status != PairStatus::Ready || b.active_dispatch_id.is_some() {
                    continue;
                }
                if is_reviewer {
                    if b.reviewer_addr.as_deref().and_then(parse_sub_target) != Some(target) {
                        continue;
                    }
                    let rev_addr = b.reviewer_addr.take().unwrap_or_default();
                    b.reviewer_last_active_ms = 0;
                    b.updated_ms = now_ms();
                    let snap = b.clone();
                    self.persist_state_locked(&inner.state);
                    hibernated.push(rev_addr);
                    Some(snap)
                } else {
                    if b.sub_addr.as_deref().and_then(parse_sub_target) != Some(target) {
                        continue;
                    }
                    let sub_addr = b.sub_addr.take().unwrap_or_default();
                    b.context_synced = false;
                    b.last_synced_main_turn = 0;
                    b.pending_rollback_notices.clear();
                    b.updated_ms = now_ms();
                    let snap = b.clone();
                    self.persist_state_locked(&inner.state);
                    hibernated.push(sub_addr);
                    Some(snap)
                }
            };
            if let Some(snap) = updated {
                kill_targets.push(target);
                sync_main_labels(core, &main_addr, Some(&snap));
            }
        }
        if !kill_targets.is_empty() {
            self.notify_change(core);
            terminate_sub_targets(core, &kill_targets, true).await;
        }
        hibernated
    }

    /// Accumulates ACP token/cost usage updates observed on a paired sub-agent turn.
    pub fn record_sub_turn_usage(
        &self,
        sub_id: u32,
        turn_num: u64,
        context: Option<crate::acp::proto::AcpContextUsage>,
        detail: Option<crate::acp::proto::AcpUsageDetail>,
    ) {
        self.record_sub_turn_outcome(sub_id, turn_num, context, detail, false);
    }

    /// Accumulates ACP token/cost usage and cancellation flag observed on a paired sub-agent turn.
    pub fn record_sub_turn_outcome(
        &self,
        sub_id: u32,
        turn_num: u64,
        context: Option<crate::acp::proto::AcpContextUsage>,
        detail: Option<crate::acp::proto::AcpUsageDetail>,
        cancelled: bool,
    ) {
        if turn_num == 0 {
            return;
        }
        let mut map = self.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
        let outcome = map.entry((sub_id, turn_num)).or_default();
        outcome.cancelled |= cancelled;
        let entry = &mut outcome.usage;
        if let Some(ctx) = context {
            entry.context_used = ctx.used;
            entry.context_size = ctx.size;
        }
        if let Some(d) = detail {
            entry.input_tokens = entry.input_tokens.max(d.input);
            entry.output_tokens = entry.output_tokens.max(d.output);
            entry.cached_read_tokens = entry.cached_read_tokens.max(d.cache_read);
            if let Some(c) = d.cost
                && c.is_finite()
                && c > 0.0
            {
                entry.cost_usd = Some(entry.cost_usd.map_or(c, |prev| prev.max(c)));
            }
            if let Some(ctx) = d.context {
                entry.context_used = ctx.used;
                entry.context_size = ctx.size;
            }
        }
        // Bound map size defensively against abandoned turns.
        if map.len() > 256 {
            map.retain(|&(sid, _), _| sid == sub_id);
        }
    }

    fn persist_state_locked(&self, state: &PairStateFile) {
        if let Err(e) = save_state(&self.state_path, state) {
            eprintln!("core: pair save_state failed: {e}");
        }
    }

    fn persist_config_locked(&self, cfg: &PairConfig) -> Result<(), RpcError> {
        save_config(&self.config_path, cfg).map_err(|e| RpcError::internal(format!("cannot save pair.json: {e}")))
    }

    fn notify_change(&self, core: &Core) {
        let ver = self.event_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut st = core.lock();
        core.doc_event(&mut st, "herdr.pair", json!({ "name": "herdr.pair", "version": ver }), None);
    }

    /// Daemon state dir owning Pair persistence and isolated worktrees.
    fn state_dir(&self) -> PathBuf {
        self.state_path.parent().map(Path::to_path_buf).unwrap_or_else(|| Path::new(".").to_path_buf())
    }

    fn dispatch_lock_for(&self, main_addr: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.dispatch_locks.lock().unwrap_or_else(|p| p.into_inner());
        locks.entry(main_addr.to_string()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }

    /// Reconciles persisted pair bindings on daemon startup/restart.
    pub fn reconcile_startup(&self, core: &Arc<Core>) {
        let mut changed = false;
        let mut orphan_targets: Vec<TargetKey> = Vec::new();
        let mut gc_targets: Vec<(String, String)> = Vec::new();
        let to_sync: Vec<(String, Option<PairBinding>)> = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let mut st = core.lock();
            let keys: Vec<String> = inner.state.bindings.keys().cloned().collect();
            let mut sync_list = Vec::new();
            for main_addr in keys {
                let main_exists = match TargetKey::parse(&main_addr) {
                    Some(TargetKey::Agent(id)) => {
                        st.reg.agents.get(&id).is_some_and(|a| (a.is_live() || a.keep) && !is_trashed(&a.labels))
                    }
                    Some(TargetKey::Terminal(id)) => {
                        st.pty_reg.terminals.get(&id).is_some_and(|t| (t.is_live() || t.keep) && !is_trashed(&t.labels))
                    }
                    None => false,
                };
                if !main_exists {
                    inner.state.pending_unbind_notices.remove(&main_addr);
                    if let Some(removed) = inner.state.bindings.remove(&main_addr) {
                        isolation::release(&removed);
                        for tk in collect_live_pair_sub_targets(&st, &main_addr, removed.sub_addr.as_deref()) {
                            if !orphan_targets.contains(&tk) {
                                orphan_targets.push(tk);
                            }
                        }
                        gc_targets.push((removed.cwd, main_addr));
                    }
                    changed = true;
                    continue;
                }
                if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                    let custom_argv = !b.spec.argv.is_empty();
                    let sub_alive = b
                        .sub_addr
                        .as_deref()
                        .and_then(parse_sub_target)
                        .is_some_and(|tk| is_sub_target_live(&st, tk, custom_argv));
                    if !sub_alive && b.sub_addr.is_some() {
                        if let Some(stale_tk) = b.sub_addr.as_deref().and_then(parse_sub_target)
                            && !orphan_targets.contains(&stale_tk)
                        {
                            orphan_targets.push(stale_tk);
                        }
                        b.sub_addr = None;
                        b.context_synced = false;
                        b.last_synced_main_turn = 0;
                        changed = true;
                    }
                    // Stale reviewer after a core restart: respawn transparently on next review.
                    let reviewer_custom_argv = b.spec.reviewer.as_ref().is_some_and(|r| !r.argv.is_empty());
                    let reviewer_alive = b
                        .reviewer_addr
                        .as_deref()
                        .and_then(parse_sub_target)
                        .is_some_and(|tk| is_sub_target_live(&st, tk, reviewer_custom_argv));
                    if !reviewer_alive && b.reviewer_addr.is_some() {
                        if let Some(stale_tk) = b.reviewer_addr.as_deref().and_then(parse_sub_target)
                            && !orphan_targets.contains(&stale_tk)
                        {
                            orphan_targets.push(stale_tk);
                        }
                        b.reviewer_addr = None;
                        changed = true;
                    }
                    if matches!(b.status, PairStatus::Dispatching | PairStatus::Reviewing) {
                        if let Some(interrupted_id) = b.active_dispatch_id.take() {
                            let orphan_pre =
                                pair_checkpoint_ref(&self.session_slug, &main_addr, &interrupted_id, "pre");
                            spawn_delete_pair_refs(b.cwd.clone(), vec![orphan_pre]);
                        }
                        b.status = PairStatus::Ready;
                        b.last_error = Some("dispatch interrupted by core restart".into());
                        changed = true;
                    }
                    sync_list.push((main_addr, Some(b.clone())));
                }
            }
            // Sweep any live paired sub-agents (`a*` or `t*`) whose main session is already gone/trashed,
            // or that were left orphaned (`pid.is_none()` / `program_lost`) and detached after a core restart.
            for a in st.reg.agents.values() {
                if !a.is_live() || !is_pair_child_label(&a.labels) {
                    continue;
                }
                let Some(main_raw) = a.labels.get("pair.main") else {
                    continue;
                };
                let main_local = main_raw.rsplit_once('/').map_or(main_raw.as_str(), |(_, tail)| tail);
                let main_open = match TargetKey::parse(main_local) {
                    Some(TargetKey::Agent(id)) => {
                        st.reg.agents.get(&id).is_some_and(|m| (m.is_live() || m.keep) && !is_trashed(&m.labels))
                    }
                    Some(TargetKey::Terminal(id)) => {
                        st.pty_reg.terminals.get(&id).is_some_and(|m| (m.is_live() || m.keep) && !is_trashed(&m.labels))
                    }
                    None => false,
                };
                let detached_dead = !is_acp_sub_healthy(a)
                    && inner
                        .state
                        .bindings
                        .get(main_local)
                        .is_none_or(|b| b.sub_addr.as_deref() != Some(a.address.as_str()));
                let tk = TargetKey::Agent(a.id());
                if (!main_open || detached_dead) && !orphan_targets.contains(&tk) {
                    orphan_targets.push(tk);
                }
            }
            for t in st.pty_reg.terminals.values() {
                if !t.is_live() || !is_pair_child_label(&t.labels) {
                    continue;
                }
                let Some(main_raw) = t.labels.get("pair.main") else {
                    continue;
                };
                let main_local = main_raw.rsplit_once('/').map_or(main_raw.as_str(), |(_, tail)| tail);
                let main_open = match TargetKey::parse(main_local) {
                    Some(TargetKey::Agent(id)) => {
                        st.reg.agents.get(&id).is_some_and(|m| (m.is_live() || m.keep) && !is_trashed(&m.labels))
                    }
                    Some(TargetKey::Terminal(id)) => {
                        st.pty_reg.terminals.get(&id).is_some_and(|m| (m.is_live() || m.keep) && !is_trashed(&m.labels))
                    }
                    None => false,
                };
                let detached_dead = (t.pid.is_none() || t.program_lost())
                    && inner
                        .state
                        .bindings
                        .get(main_local)
                        .is_none_or(|b| b.sub_addr.as_deref() != Some(t.address.as_str()));
                let tk = TargetKey::Terminal(t.id());
                if (!main_open || detached_dead) && !orphan_targets.contains(&tk) {
                    orphan_targets.push(tk);
                }
            }
            // Synchronously remove already-dead/stopped orphan sub-agents (`pid.is_none()`) so they never
            // linger in `state=live, reason=stopped_by_restart` even if `reconcile_startup` runs before Tokio.
            let mut live_orphans = Vec::new();
            for tk in orphan_targets.drain(..) {
                match tk {
                    TargetKey::Agent(id) => {
                        if st.reg.agents.get(&id).is_some_and(|a| a.is_live() && a.pid.is_some()) {
                            st.killing.insert(id);
                            live_orphans.push(tk);
                        } else if st.reg.agents.contains_key(&id) {
                            core.remove(&mut st, id);
                        }
                    }
                    TargetKey::Terminal(id) => {
                        if st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live() && t.pid.is_some()) {
                            st.pty_killing.insert(id);
                            live_orphans.push(tk);
                        } else if st.pty_reg.terminals.contains_key(&id) {
                            st.screens.remove(&id);
                            core.pty_remove(&mut st, id);
                        }
                    }
                }
            }
            orphan_targets = live_orphans;
            drop(st);
            if changed {
                self.persist_state_locked(&inner.state);
            }
            sync_list
        };
        for (main_addr, binding) in to_sync {
            sync_main_labels(core, &main_addr, binding.as_ref());
        }
        for (cwd, main_addr) in gc_targets {
            spawn_delete_all_pair_refs(cwd, self.session_slug.clone(), main_addr);
        }
        if !orphan_targets.is_empty()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let core = core.clone();
            handle.spawn(async move {
                terminate_sub_targets(&core, &orphan_targets, true).await;
            });
        }
    }

    /// Keeps pair bindings consistent when a main session, paired sub-agent, or reviewer closes/trashes,
    /// returning `(acp_sub_ids, pty_sub_ids)` that should be terminated.
    ///
    /// When `explicit_user_close == false` (called from `notes.rs` on process exit/crash), an unexpected
    /// sub-agent exit preserves the `PairBinding` (clearing `sub_addr` so the next dispatch respawns cleanly)
    /// unless the sub-agent carries `herdr.trashed`. When `explicit_user_close == true` (called from
    /// `agent.kill/rm/trash` or `terminal.kill/rm/trash`), closing the bound sub-agent unbinds it cleanly.
    /// Closing the reviewer keeps the sub-agent binding alive: explicit/trashed closes disable the reviewer
    /// permanently, unexpected crashes just clear `reviewer_addr` so the next review respawns it.
    pub fn on_session_closed_collect(
        &self,
        core: &Core,
        address: &str,
        explicit_user_close: bool,
    ) -> (Vec<u32>, Vec<u32>) {
        let local = address.rsplit_once('/').map_or(address, |(_, tail)| tail);
        let mut bound_sub_addr: Option<String> = None;
        let mut sync_main_update: Option<(String, Option<PairBinding>)> = None;
        let mut unbound_from_sub = false;
        let mut unbind_scan_main: Option<String> = None;

        // Inspect agent/terminal metadata before taking `inner` lock (never lock `inner` while holding `core.lock()`).
        let (closed_target, is_pair_child, closed_role, labeled_main, closed_is_trashed, closed_created_ms) = {
            let st = core.lock();
            match TargetKey::parse(local) {
                Some(TargetKey::Agent(sub_id)) => {
                    if let Some(a) = st.reg.agents.get(&sub_id) {
                        let is_child = is_pair_child_label(&a.labels);
                        let role = a.labels.get("pair.role").cloned();
                        let labeled_main = a
                            .labels
                            .get("pair.main")
                            .map(|m| m.rsplit_once('/').map_or(m.as_str(), |(_, tail)| tail).to_string());
                        (
                            Some(TargetKey::Agent(sub_id)),
                            is_child,
                            role,
                            labeled_main,
                            is_trashed(&a.labels),
                            a.created_ms,
                        )
                    } else {
                        (None, false, None, None, false, 0)
                    }
                }
                Some(TargetKey::Terminal(sub_tid)) => {
                    if let Some(t) = st.pty_reg.terminals.get(&sub_tid) {
                        let is_child = is_pair_child_label(&t.labels);
                        let role = t.labels.get("pair.role").cloned();
                        let labeled_main = t
                            .labels
                            .get("pair.main")
                            .map(|m| m.rsplit_once('/').map_or(m.as_str(), |(_, tail)| tail).to_string());
                        (
                            Some(TargetKey::Terminal(sub_tid)),
                            is_child,
                            role,
                            labeled_main,
                            is_trashed(&t.labels),
                            t.created_ms,
                        )
                    } else {
                        (None, false, None, None, false, 0)
                    }
                }
                None => (None, false, None, None, false, 0),
            }
        };

        self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).remove(local);
        let mut gc_target: Option<(String, String)> = None;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let removed_notice = inner.state.pending_unbind_notices.remove(local);
            if let Some(removed) = inner.state.bindings.remove(local) {
                // The closed session was a Pair main: tear down its whole binding and children.
                delete_binding_patch_files(&removed);
                bound_sub_addr = removed.sub_addr;
                sync_main_update = Some((local.to_string(), None));
                gc_target = Some((removed.cwd, local.to_string()));
                self.persist_state_locked(&inner.state);
            } else {
                let mut matched_by_sub = inner
                    .state
                    .bindings
                    .iter()
                    .find(|(_, b)| b.sub_addr.as_deref() == Some(local))
                    .map(|(main_addr, _)| main_addr.clone());
                let mut matched_by_reviewer = inner
                    .state
                    .bindings
                    .iter()
                    .find(|(_, b)| b.reviewer_addr.as_deref() == Some(local))
                    .map(|(main_addr, _)| main_addr.clone());
                // Fallback when an explicit close/trash/rm arrives after an unexpected exit already
                // cleared `sub_addr`/`reviewer_addr` to `None`: only match if the binding has not
                // already been replaced with a newer session (`closed_created_ms >= b.bound_ms`).
                if matched_by_sub.is_none()
                    && (explicit_user_close || closed_is_trashed)
                    && closed_role.as_deref() == Some("sub")
                    && let Some(ref main_local) = labeled_main
                    && inner
                        .state
                        .bindings
                        .get(main_local)
                        .is_some_and(|b| b.sub_addr.is_none() && closed_created_ms >= b.bound_ms)
                {
                    matched_by_sub = Some(main_local.clone());
                }
                if matched_by_reviewer.is_none()
                    && (explicit_user_close || closed_is_trashed)
                    && closed_role.as_deref() == Some("reviewer")
                    && let Some(ref main_local) = labeled_main
                    && inner.state.bindings.get(main_local).is_some_and(|b| {
                        b.reviewer_addr.is_none() && b.spec.reviewer.is_some() && closed_created_ms >= b.bound_ms
                    })
                {
                    matched_by_reviewer = Some(main_local.clone());
                }
                if let Some(main_addr) = matched_by_sub {
                    if explicit_user_close || closed_is_trashed {
                        if let Some(removed) = inner.state.bindings.remove(&main_addr) {
                            isolation::release(&removed);
                            delete_binding_patch_files(&removed);
                            if removed.full_spec_injected_epoch > 0 {
                                inner.state.pending_unbind_notices.insert(main_addr.clone());
                            }
                            gc_target = Some((removed.cwd, main_addr.clone()));
                        }
                        self.persist_state_locked(&inner.state);
                        sync_main_update = Some((main_addr.clone(), None));
                        unbound_from_sub = true;
                        unbind_scan_main = Some(main_addr);
                    } else if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                        // Unexpected sub-agent exit/crash: keep the PairBinding intact so the next dispatch
                        // transparently spawns a fresh sub-agent without losing history or checkpoints.
                        b.sub_addr = None;
                        b.context_synced = false;
                        b.last_synced_main_turn = 0;
                        b.updated_ms = now_ms();
                        let snap = b.clone();
                        self.persist_state_locked(&inner.state);
                        sync_main_update = Some((main_addr, Some(snap)));
                    }
                } else if let Some(main_addr) = matched_by_reviewer {
                    // Closing the reviewer never unbinds the paired sub-agent.
                    if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                        if explicit_user_close || closed_is_trashed {
                            b.spec.reviewer = None;
                            b.reviewer_addr = None;
                            b.review_round = 0;
                            b.review_base_ref = None;
                            b.review_handoff_turn = None;
                            b.binding_epoch = b.binding_epoch.saturating_add(1).max(1);
                        } else {
                            // Unexpected reviewer crash: keep the spec, respawn on next review.
                            b.reviewer_addr = None;
                        }
                        b.updated_ms = now_ms();
                        let snap = b.clone();
                        self.persist_state_locked(&inner.state);
                        sync_main_update = Some((main_addr, Some(snap)));
                    }
                } else {
                    if removed_notice {
                        self.persist_state_locked(&inner.state);
                    }
                    if is_pair_child
                        && let Some(ref main_local) = labeled_main
                        && !inner.state.bindings.contains_key(main_local)
                    {
                        sync_main_update = Some((main_local.clone(), None));
                    }
                }
            }
        }

        let (kill_acp_ids, kill_pty_ids) = {
            let mut st = core.lock();
            let mut targets =
                match unbind_scan_main.as_deref().or(if bound_sub_addr.is_some() { Some(local) } else { None }) {
                    Some(scan_main) => collect_live_pair_sub_targets(&st, scan_main, bound_sub_addr.as_deref()),
                    None => Vec::new(),
                };
            if let Some(tk) = closed_target
                && (unbound_from_sub || (is_pair_child && closed_is_trashed))
                && !targets.contains(&tk)
            {
                let still_live = match tk {
                    TargetKey::Agent(id) => st.reg.agents.get(&id).is_some_and(|a| a.is_live()),
                    TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()),
                };
                if still_live {
                    targets.push(tk);
                }
            }
            let mut acp_ids = Vec::new();
            let mut pty_ids = Vec::new();
            for tk in targets {
                match tk {
                    TargetKey::Agent(id) => {
                        st.killing.insert(id);
                        acp_ids.push(id);
                    }
                    TargetKey::Terminal(id) => {
                        st.pty_killing.insert(id);
                        pty_ids.push(id);
                    }
                }
            }
            (acp_ids, pty_ids)
        };

        if let Some((main_addr, snap_opt)) = sync_main_update {
            sync_main_labels(core, &main_addr, snap_opt.as_ref());
            self.notify_change(core);
        }
        if let Some((cwd, main_addr)) = gc_target {
            spawn_delete_all_pair_refs(cwd, self.session_slug.clone(), main_addr);
        }
        (kill_acp_ids, kill_pty_ids)
    }

    /// Keeps pair bindings consistent when a main session or paired sub-agent is explicitly closed/killed/trashed,
    /// terminating any live paired sub-agents asynchronously.
    pub fn on_session_closed(&self, core: &Arc<Core>, address: &str) {
        let (kill_acp_ids, kill_pty_ids) = self.on_session_closed_collect(core, address, true);
        if (!kill_acp_ids.is_empty() || !kill_pty_ids.is_empty())
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let core = core.clone();
            handle.spawn(async move {
                if !kill_acp_ids.is_empty() {
                    core.kill(&kill_acp_ids).await;
                }
                if !kill_pty_ids.is_empty() {
                    core.pty_kill(&kill_pty_ids).await;
                }
            });
        }
    }

    pub fn config_get(&self) -> PairConfig {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).config.clone()
    }

    pub fn config_set(&self, core: &Core, p: PairConfigSetParams) -> Result<PairConfig, RpcError> {
        let cfg = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if p.clear_default {
                inner.config.default_sub = None;
            }
            if let Some(mut sub) = p.default_sub {
                normalize_sub_spec(&mut sub);
                validate_sub_spec(&sub)?;
                inner.config.default_sub = Some(sub);
            }
            if let Some(auto) = p.auto_bind_new_sessions {
                inner.config.auto_bind_new_sessions = auto;
            }
            if let Some(mut workspaces) = p.workspaces {
                for spec in workspaces.values_mut() {
                    normalize_sub_spec(spec);
                    validate_sub_spec(spec)?;
                }
                inner.config.workspaces = workspaces;
            }
            if let Some(clear_ws) =
                p.clear_workspace.as_deref().map(store::normalize_workspace_key).filter(|k| !k.is_empty())
            {
                inner.config.workspaces.retain(|k, _| store::normalize_workspace_key(k) != clear_ws);
            }
            if let (Some(ws_raw), Some(mut ws_sub)) = (p.workspace.as_deref(), p.workspace_sub) {
                let norm = store::normalize_workspace_key(ws_raw);
                if !norm.is_empty() {
                    normalize_sub_spec(&mut ws_sub);
                    validate_sub_spec(&ws_sub)?;
                    inner.config.workspaces.retain(|k, _| store::normalize_workspace_key(k) != norm);
                    inner.config.workspaces.insert(norm, ws_sub);
                }
            }
            self.persist_config_locked(&inner.config)?;
            inner.config.clone()
        };
        self.notify_change(core);
        Ok(cfg)
    }

    /// Interrupts any active in-flight dispatch on `main_addr` and acquires its per-main dispatch lock
    /// so lifecycle mutations (`bind`, `unbind`, `reset`) never race with `finalize_dispatch`.
    async fn interrupt_and_lock_main(&self, core: &Arc<Core>, main_addr: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let active_sub = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner
                .state
                .bindings
                .get(main_addr)
                .filter(|b| b.active_dispatch_id.is_some())
                .and_then(|b| b.sub_addr.as_deref())
                .and_then(parse_sub_target)
        };
        if let Some(tk) = active_sub {
            match tk {
                TargetKey::Agent(id) => {
                    let _ = core.interrupt(id, Duration::from_millis(1000)).await;
                }
                TargetKey::Terminal(id) => {
                    let _ = core.pty_interrupt(id, Duration::from_millis(1000)).await;
                }
            }
        }
        self.dispatch_lock_for(main_addr).lock_owned().await
    }

    pub async fn bind(&self, core: &Arc<Core>, p: PairBindParams) -> Result<PairBindingView, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, main_cwd) =
            resolve_main_target_checked(core, p.main.as_deref(), p.caller.as_deref(), true, true)?;
        let _lifecycle_guard = self.interrupt_and_lock_main(core, &main_addr).await;
        let explicit_cwd = p.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);

        let (binding, kill_old_sub, kill_old_reviewer, old_cwd_refs) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.pending_unbind_notices.remove(&main_addr);
            let existing = inner.state.bindings.get(&main_addr).cloned();
            let effective_cwd = explicit_cwd
                .or_else(|| existing.as_ref().map(|b| b.cwd.clone()).filter(|s| !s.is_empty()))
                .unwrap_or(main_cwd);
            let base = if let Some(agent) = p.agent.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let mut spec = existing
                    .as_ref()
                    .map(|b| b.spec.clone())
                    .or_else(|| resolve_default_sub(&inner.config, &effective_cwd))
                    .unwrap_or_else(|| PairSubSpec::with_agent(agent));
                if spec.agent != agent {
                    spec.agent = agent.to_string();
                    // Avoid carrying an incompatible model/effort from a different agent preset unless specified.
                    if p.model.is_none() {
                        spec.model = None;
                    }
                    if p.effort.is_none() {
                        spec.effort = None;
                    }
                    if p.fast.is_none() {
                        spec.fast = None;
                    }
                }
                spec
            } else if let Some(prev) = &existing {
                prev.spec.clone()
            } else if let Some(def) = resolve_default_sub(&inner.config, &effective_cwd) {
                def
            } else if p.kind == Some(PairSubKind::Cli) && p.argv.as_ref().is_some_and(|a| !a.is_empty()) {
                PairSubSpec::with_agent("")
            } else {
                return Err(RpcError::invalid_params(
                    "no sub-agent specified and no default configured in pair.json (pass --agent <preset> or configure default_sub)",
                ));
            };

            let mut spec = base;
            // Reviewer policy follows the configured default on binds that never had one:
            // a bare rebind adopts `pair.json`'s reviewer unless this call passes reviewer fields.
            if existing.as_ref().is_none_or(|b| b.spec.reviewer.is_none())
                && p.reviewer.is_none()
                && p.reviewer_enabled.is_none()
                && p.reviewer_agent.is_none()
                && let Some(def) = resolve_default_sub(&inner.config, &effective_cwd)
                && let Some(def_rev) = def.reviewer
            {
                spec.reviewer = Some(def_rev);
            }
            if let Some(m) = p.model.as_deref() {
                let t = m.trim().to_string();
                spec.model = (!t.is_empty()).then_some(t);
            }
            if let Some(e) = p.effort.as_deref() {
                let t = e.trim().to_string();
                spec.effort = (!t.is_empty()).then_some(t);
            }
            if let Some(f) = p.fast {
                spec.fast = Some(f);
            }
            if let Some(perm) = p.permissions {
                spec.permissions = perm;
            }
            if let Some(sb) = p.sandbox {
                spec.sandbox = sb;
            }
            if let Some(cp) = p.auto_checkpoint {
                spec.auto_checkpoint = cp;
            }
            if let Some(sync) = p.auto_sync_context {
                spec.auto_sync_context = sync;
            }
            if let Some(to) = p.dispatch_timeout_sec {
                spec.dispatch_timeout_sec = if to == 0 { 0 } else { to.clamp(10, 86_400) };
            }
            if let Some(vto) = p.verify_timeout_sec {
                spec.verify_timeout_sec = if vto == 0 { 0 } else { vto.clamp(5, 86_400) };
            }
            if let Some(ttl) = p.idle_ttl_sec {
                spec.idle_ttl_sec = ttl;
            }
            if let Some(sp) = p.system_prompt.as_deref() {
                let t = sp.trim().to_string();
                spec.system_prompt = (!t.is_empty()).then_some(t);
            }
            apply_bind_reviewer_params(&p, &mut spec);
            if let Some(k) = p.kind {
                // Switching back to `acp` without an explicit `argv` clears a stale CLI command line.
                if spec.kind != k && p.argv.is_none() && k == PairSubKind::Acp {
                    spec.argv.clear();
                }
                spec.kind = k;
            }
            if let Some(argv) = p.argv.clone() {
                spec.argv = argv.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
            validate_sub_spec(&spec)?;

            // If core launch parameters changed and an old sub-agent exists, recycle it cleanly.
            let mut kill_old = None;
            let mut kill_old_reviewer = None;
            let mut old_cwd_refs: Option<(String, Vec<String>)> = None;
            let now = now_ms();
            let updated = if let Some(mut prev) = existing {
                let cwd_changed = prev.cwd != effective_cwd;
                let launch_changed = prev.spec.agent != spec.agent
                    || prev.spec.kind != spec.kind
                    || prev.spec.argv != spec.argv
                    || prev.spec.model != spec.model
                    || prev.spec.effort != spec.effort
                    || prev.spec.fast != spec.fast
                    || prev.spec.permissions != spec.permissions
                    || prev.spec.sandbox != spec.sandbox
                    || prev.spec.system_prompt != spec.system_prompt
                    || cwd_changed;
                let spec_changed = prev.spec != spec || cwd_changed;
                if cwd_changed {
                    if let Some(dir) = &prev.active_worktree {
                        if isolation::needs_resolution(&prev, dir) {
                            return Err(RpcError::invalid_params("resolve the current worktree before changing cwd"));
                        }
                        isolation::discard_worktree(Path::new(&prev.cwd), dir);
                        prev.active_worktree = None;
                        prev.active_worktree_base = None;
                        prev.active_worktree_branch = None;
                        prev.active_worktree_subdir = None;
                    }
                    let mut refs = Vec::new();
                    for rec in &prev.history {
                        collect_record_refs(rec, &mut refs);
                    }
                    if !refs.is_empty() {
                        old_cwd_refs = Some((prev.cwd.clone(), refs));
                    }
                    prev.history.clear();
                }
                if launch_changed {
                    kill_old = prev.sub_addr.take().and_then(|s| parse_sub_target(&s));
                    prev.context_synced = false;
                    prev.last_synced_main_turn = 0;
                    prev.total_usage.context_used = 0;
                    prev.pending_rollback_notices.clear();
                }
                // Reviewer launch params (or cwd/sandbox) changed, or reviewer disabled: recycle it.
                let reviewer_changed =
                    prev.spec.reviewer != spec.reviewer || cwd_changed || prev.spec.sandbox != spec.sandbox;
                if reviewer_changed {
                    kill_old_reviewer = prev.reviewer_addr.take().and_then(|s| parse_sub_target(&s));
                    prev.review_round = 0;
                    prev.review_base_ref = None;
                    prev.review_handoff_turn = None;
                }
                if spec_changed {
                    prev.binding_epoch = prev.binding_epoch.saturating_add(1).max(1);
                    prev.consecutive_failures = 0;
                }
                prev.cwd = effective_cwd;
                prev.spec = spec;
                prev.status = PairStatus::Ready;
                prev.last_error = None;
                prev.last_active_ms = now;
                prev.updated_ms = now;
                prev
            } else {
                PairBinding {
                    main_addr: main_addr.clone(),
                    sub_addr: None,
                    cwd: effective_cwd,
                    active_worktree: None,
                    active_worktree_base: None,
                    active_worktree_branch: None,
                    active_worktree_subdir: None,
                    sub_cwd: None,
                    spec,
                    status: PairStatus::Ready,
                    context_synced: false,
                    last_synced_main_turn: 0,
                    binding_epoch: 1,
                    full_spec_injected_epoch: 0,
                    injected_session_id: None,
                    active_dispatch_id: None,
                    last_error: None,
                    consecutive_failures: 0,
                    total_dispatches: 0,
                    reviewer_addr: None,
                    review_round: 0,
                    review_base_ref: None,
                    last_review_main_turn: None,
                    review_handoff_turn: None,
                    reviewer_total_usage: PairTokenUsage::default(),
                    reviewer_last_active_ms: 0,
                    total_usage: PairTokenUsage::default(),
                    last_active_ms: now,
                    pending_rollback_notices: Vec::new(),
                    bound_ms: now,
                    updated_ms: now,
                    history: Vec::new(),
                }
            };
            inner.state.bindings.insert(main_addr.clone(), updated.clone());
            self.persist_state_locked(&inner.state);
            (updated, kill_old, kill_old_reviewer, old_cwd_refs)
        };
        self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).remove(&main_addr);

        if let Some((old_cwd, refs)) = old_cwd_refs {
            spawn_delete_pair_refs(old_cwd, refs);
        }

        if let Some(old_tk) = kill_old_sub {
            terminate_sub_targets(core, &[old_tk], true).await;
        }

        if let Some(old_rev_tk) = kill_old_reviewer {
            terminate_sub_targets(core, &[old_rev_tk], true).await;
        }

        // Non-Git bindings remain idle. Dispatch reports the isolation error.
        let binding = if binding.active_worktree.is_none()
            && let Ok((updated, _)) = self.prepare_checkout(binding.clone(), false).await
        {
            updated
        } else {
            binding
        };

        // Eagerly spawn the paired sub-agent (`a*` or `t*`) on bind (unless `lazy: true`)
        // so it immediately receives a dedicated ID and appears nested under its main agent.
        let final_binding = if !p.lazy && binding.active_worktree.is_some() {
            match self.ensure_sub_agent(core, &binding).await {
                Ok((sub_target, sub_addr, _, _)) => {
                    let main_still_open = is_main_open(core, &main_addr);
                    let committed = if main_still_open {
                        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                        if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                            b.sub_addr = Some(sub_addr.clone());
                            b.status = PairStatus::Ready;
                            b.last_error = None;
                            b.updated_ms = now_ms();
                            let snap = b.clone();
                            self.persist_state_locked(&inner.state);
                            Some(snap)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    match committed {
                        Some(updated) => updated,
                        None => {
                            // Main session closed or unbound while the sub-agent was starting: kill it immediately.
                            terminate_sub_targets(core, &[sub_target], true).await;
                            return Err(RpcError::new(
                                "unavailable",
                                format!("main session {main_addr} closed while starting paired sub-agent"),
                                "",
                            ));
                        }
                    }
                }
                Err(err) => {
                    let msg = err.message.clone();
                    let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                        b.status = PairStatus::Error;
                        b.last_error = Some(msg);
                        b.updated_ms = now_ms();
                        let snap = b.clone();
                        self.persist_state_locked(&inner.state);
                        drop(inner);
                        sync_main_labels(core, &main_addr, Some(&snap));
                        self.notify_change(core);
                    }
                    return Err(err);
                }
            }
        } else {
            binding
        };

        let final_binding = if p.spawn_reviewer && final_binding.active_worktree.is_some() {
            if final_binding.spec.active_reviewer().is_none() {
                sync_main_labels(core, &main_addr, Some(&final_binding));
                self.notify_change(core);
                return Err(RpcError::invalid_params("reviewer is not enabled on this binding"));
            }
            match self.ensure_reviewer_agent(core, &final_binding).await {
                Ok((rev_target, rev_addr, _, _)) => {
                    let main_still_open = is_main_open(core, &main_addr);
                    let committed = if main_still_open {
                        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                        if let Some(b) = inner.state.bindings.get_mut(&main_addr)
                            && b.spec.active_reviewer().is_some()
                        {
                            b.reviewer_addr = Some(rev_addr);
                            b.reviewer_last_active_ms = now_ms();
                            b.updated_ms = now_ms();
                            let snap = b.clone();
                            self.persist_state_locked(&inner.state);
                            Some(snap)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    match committed {
                        Some(updated) => updated,
                        None => {
                            terminate_sub_targets(core, &[rev_target], true).await;
                            return Err(RpcError::new(
                                "unavailable",
                                format!(
                                    "main session {main_addr} closed or disabled reviewer while starting reviewer agent"
                                ),
                                "",
                            ));
                        }
                    }
                }
                Err(err) => {
                    sync_main_labels(core, &main_addr, Some(&final_binding));
                    self.notify_change(core);
                    return Err(err);
                }
            }
        } else {
            final_binding
        };

        sync_main_labels(core, &main_addr, Some(&final_binding));
        self.notify_change(core);
        Ok(enrich_binding(core, final_binding))
    }

    pub async fn unbind(&self, core: &Arc<Core>, p: PairUnbindParams) -> Result<PairUnbindResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let _lifecycle_guard =
            if p.kill_sub { Some(self.interrupt_and_lock_main(core, &main_addr).await) } else { None };
        let removed = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let r = inner.state.bindings.remove(&main_addr);
            if let Some(ref old) = r {
                if old.full_spec_injected_epoch > 0 {
                    inner.state.pending_unbind_notices.insert(main_addr.clone());
                }
                self.persist_state_locked(&inner.state);
            }
            r
        };
        self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).remove(&main_addr);

        // Clear main's `pair.*` labels immediately BEFORE terminating sub-agent processes so
        // UI subscribers never see a dead sub-agent with lingering `pair.agent` (`pair-pending` flash).
        sync_main_labels(core, &main_addr, None);
        let mut killed_sub = None;
        if p.kill_sub {
            let bound_sub = removed.as_ref().and_then(|b| b.sub_addr.as_deref());
            let kill_targets: Vec<TargetKey> = {
                let st = core.lock();
                collect_live_pair_sub_targets(&st, &main_addr, bound_sub)
            };
            if !kill_targets.is_empty() {
                terminate_sub_targets(core, &kill_targets, true).await;
                killed_sub = removed
                    .as_ref()
                    .and_then(|b| b.sub_addr.clone())
                    .filter(|s| parse_sub_target(s).is_some_and(|tk| kill_targets.contains(&tk)))
                    .or_else(|| Some(kill_targets[0].address()));
            }
        }
        if let Some(ref old) = removed {
            delete_binding_patch_files(old);
            spawn_delete_all_pair_refs(old.cwd.clone(), self.session_slug.clone(), main_addr.clone());
            // v2 lifecycle: the binding's isolated worktree (and any pinned candidate ref) is
            // owned by the binding and discarded with it.
            if let Some(dir) = old.active_worktree.as_deref() {
                isolation::discard_worktree(Path::new(&old.cwd), dir);
                if let Some(rec) = old.history.iter().rev().find(|r| r.worktree.as_deref() == Some(dir))
                    && let Some(cand) = &rec.candidate
                {
                    let _ = crate::worktree::drop_candidate_ref(Path::new(&old.cwd), cand);
                }
            }
        }
        if removed.is_some() || killed_sub.is_some() {
            self.notify_change(core);
        }
        Ok(PairUnbindResult { main_addr, unbound: removed.is_some(), killed_sub })
    }

    pub fn get(&self, core: &Core, p: PairGetParams) -> Result<PairGetResult, RpcError> {
        let (main_addr, main_cwd) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let (binding, suggested_default) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            (inner.state.bindings.get(&main_addr).cloned(), resolve_default_sub(&inner.config, &main_cwd))
        };
        let bound = binding.is_some();
        Ok(PairGetResult { main_addr, bound, binding: binding.map(|b| enrich_binding(core, b)), suggested_default })
    }

    pub fn list(&self, core: &Core) -> PairListResult {
        let (bindings, config) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let list: Vec<PairBinding> = inner.state.bindings.values().cloned().collect();
            (list, inner.config.clone())
        };
        PairListResult { bindings: bindings.into_iter().map(|b| enrich_binding(core, b)).collect(), config }
    }

    pub async fn reset(&self, core: &Arc<Core>, p: PairResetParams) -> Result<PairResetResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let _lifecycle_guard = self.interrupt_and_lock_main(core, &main_addr).await;
        let (old_sub, old_reviewer, updated) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get_mut(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            let old = b.sub_addr.take();
            let old_rev = b.reviewer_addr.take();
            b.context_synced = false;
            b.last_synced_main_turn = 0;
            b.consecutive_failures = 0;
            b.total_usage.context_used = 0;
            b.pending_rollback_notices.clear();
            b.review_round = 0;
            b.review_base_ref = None;
            b.review_handoff_turn = None;
            b.status = PairStatus::Ready;
            b.active_dispatch_id = None;
            b.last_error = None;
            b.updated_ms = now_ms();
            let snapshot = b.clone();
            self.persist_state_locked(&inner.state);
            (old, old_rev, snapshot)
        };
        self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).remove(&main_addr);

        let mut killed_sub = None;
        if let Some(sub_addr) = old_sub
            && let Some(tk) = parse_sub_target(&sub_addr)
        {
            let was_alive = {
                let st = core.lock();
                match tk {
                    TargetKey::Agent(id) => st.reg.agents.get(&id).is_some_and(|a| a.is_live()),
                    TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()),
                }
            };
            terminate_sub_targets(core, &[tk], true).await;
            if was_alive {
                killed_sub = Some(sub_addr);
            }
        }
        let mut killed_reviewer = None;
        if let Some(rev_addr) = old_reviewer
            && let Some(tk) = parse_sub_target(&rev_addr)
        {
            let was_alive = {
                let st = core.lock();
                match tk {
                    TargetKey::Agent(id) => st.reg.agents.get(&id).is_some_and(|a| a.is_live()),
                    TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()),
                }
            };
            terminate_sub_targets(core, &[tk], true).await;
            if was_alive {
                killed_reviewer = Some(rev_addr);
            }
        }
        sync_main_labels(core, &main_addr, Some(&updated));
        self.notify_change(core);
        Ok(PairResetResult { main_addr, killed_sub, killed_reviewer, status: "ready".into() })
    }

    pub async fn steer(&self, core: &Arc<Core>, p: PairSteerParams) -> Result<PairSteerResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        if p.text.trim().is_empty() {
            return Err(RpcError::invalid_params("steer text cannot be empty"));
        }
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let sub_addr = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            b.sub_addr.clone().ok_or_else(|| {
                RpcError::new(
                    "not_found",
                    format!("paired sub-agent for {main_addr} is not running yet"),
                    "dispatch a task first with `h2 pair dispatch`",
                )
            })?
        };
        let sub_target = parse_sub_target(&sub_addr)
            .ok_or_else(|| RpcError::internal(format!("invalid sub-agent address {sub_addr}")))?;
        let steer_guard = self.begin_steer(&main_addr);
        let (status, delivered_turn, interrupt_ms) = match sub_target {
            TargetKey::Agent(sub_id) => {
                let sent = core.send(sub_id, &p.text, p.interrupt, None, Some(&main_addr)).await?;
                (sent.status.unwrap_or_else(|| "working".into()), sent.after_turn, None)
            }
            TargetKey::Terminal(sub_id) => {
                let mut int_ms = None;
                if p.interrupt {
                    let _ = core.pty_interrupt(sub_id, Duration::from_millis(1200)).await;
                    int_ms = Some(now_ms());
                }
                let sent = core.pty_send(sub_id, &p.text, true, None).await?;
                (sent.status.unwrap_or_else(|| "working".into()), sent.turn, int_ms)
            }
        };
        steer_guard.complete(delivered_turn, interrupt_ms);
        self.update_binding_state(core, &main_addr, |b| {
            b.last_active_ms = now_ms();
        });
        Ok(PairSteerResult { main_addr, sub_addr, delivered: true, status })
    }

    pub async fn diff(&self, core: &Arc<Core>, p: PairDiffParams) -> Result<PairDiffResult, RpcError> {
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        if p.live {
            return self.diff_live(main_addr, p).await;
        }
        let (cwd, rec) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            let found = if let Some(id) = p.dispatch_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                b.history.iter().rev().find(|r| r.id == id).cloned()
            } else {
                b.history
                    .iter()
                    .rev()
                    .find(|r| {
                        r.candidate.is_some() || (r.pre_ref.is_some() && r.post_ref.is_some()) || r.patch_file.is_some()
                    })
                    .cloned()
            };
            let rec = found
                .ok_or_else(|| RpcError::new("not_found", "no dispatch checkpoint diff found for this pair", ""))?;
            (b.cwd.clone(), rec)
        };
        let path_filter = p.path.clone();
        // Approval must show the exact object Git will land, even if the display patch
        // was truncated, removed or edited after verification.
        if let Some(candidate) = &rec.candidate {
            let raw = crate::worktree::diff_patch(Path::new(&cwd), candidate, &[]).map_err(RpcError::internal)?;
            let (files, filtered) = if let Some(filter) =
                path_filter.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                let files = rec.files.into_iter().filter(|f| verify::path_matches_filter(&f.path, filter)).collect();
                (files, filter_patch_for_path(&raw, filter))
            } else {
                (rec.files, raw)
            };
            let (patch, truncated) =
                patch_file::truncate_patch_bytes_safely(filtered.as_bytes(), patch_file::MAX_SAVED_PATCH_BYTES);
            return Ok(PairDiffResult {
                dispatch_id: rec.id,
                main_addr,
                pre_ref: candidate.base_commit.clone(),
                post_ref: candidate.commit.clone(),
                files,
                patch,
                truncated,
                live: false,
                worktree: None,
            });
        }
        if let Some(ref pf) = rec.patch_file
            && let Some((saved_patch, patch_truncated)) = patch_file::read_patch_file_bounded_with_status(Path::new(pf))
        {
            let all_files = patch_file::parse_unified_diff_stats(&saved_patch);
            let (files, patch) = if let Some(filter) = path_filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let filtered_files: Vec<CheckpointFileStat> =
                    all_files.into_iter().filter(|f| verify::path_matches_filter(&f.path, filter)).collect();
                let filtered_patch = filter_patch_for_path(&saved_patch, filter);
                (filtered_files, filtered_patch)
            } else {
                (all_files, saved_patch)
            };
            return Ok(PairDiffResult {
                dispatch_id: rec.id,
                main_addr,
                pre_ref: rec.pre_ref.unwrap_or_else(|| "patch-file:pre".into()),
                post_ref: rec.post_ref.unwrap_or_else(|| pf.clone()),
                files,
                patch,
                truncated: patch_truncated || rec.patch_truncated,
                live: false,
                worktree: None,
            });
        }
        let (Some(pre_ref), Some(post_ref)) = (rec.pre_ref.clone(), rec.post_ref.clone()) else {
            return Err(RpcError::new(
                "unavailable",
                format!(
                    "dispatch {} does not have checkpoint refs (non-git workspace or checkpoints disabled)",
                    rec.id
                ),
                "",
            ));
        };
        let diff = tokio::task::spawn_blocking(move || -> Result<checkpoint::CheckpointDiff, String> {
            let repo = checkpoint::probe_repo(Path::new(&cwd))
                .ok_or_else(|| format!("workspace {cwd} is not a Git repository"))?;
            checkpoint::diff_checkpoints(&repo, 0, 1, &pre_ref, &post_ref)
        })
        .await
        .map_err(|e| RpcError::internal(format!("diff task failed: {e}")))?
        .map_err(|e| RpcError::internal(format!("diff failed: {e}")))?;

        let (files, patch, truncated) =
            if let Some(filter) = path_filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let filtered_files: Vec<CheckpointFileStat> =
                    diff.files.into_iter().filter(|f| verify::path_matches_filter(&f.path, filter)).collect();
                let filtered_patch = filter_patch_for_path(&diff.patch, filter);
                (filtered_files, filtered_patch, diff.truncated)
            } else {
                (diff.files, diff.patch, diff.truncated)
            };

        Ok(PairDiffResult {
            dispatch_id: rec.id,
            main_addr,
            pre_ref: diff.from_ref,
            post_ref: diff.to_ref,
            files,
            patch,
            truncated,
            live: false,
            worktree: None,
        })
    }

    fn live_view(&self, main: &str) -> Option<crate::worktree::visibility::View> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.state.bindings.get(main).and_then(isolation::pair_view)
    }

    async fn diff_live(&self, main_addr: String, p: PairDiffParams) -> Result<PairDiffResult, RpcError> {
        let view = self.live_view(&main_addr).ok_or_else(|| {
            RpcError::new("not_found", "no active isolated worktree for this pair", "dispatch a task first")
        })?;
        if p.dispatch_id.as_deref().map(str::trim).is_some_and(|id| !id.is_empty() && id != view.id) {
            return Err(RpcError::new("not_found", "not the active dispatch", "drop --live to inspect a pinned diff"));
        }
        let dir = view.worktree.clone();
        let base = view.base.clone();
        let live = tokio::task::spawn_blocking(move || {
            crate::worktree::live_diff(Path::new(&view.owner), Path::new(&dir), &base, p.path.as_deref())
        })
        .await
        .map_err(|e| RpcError::internal(format!("live diff task failed: {e}")))?
        .map_err(RpcError::internal)?;
        if !self.live_view(&main_addr).is_some_and(|v| v.id == view.id && v.worktree == view.worktree) {
            return Err(RpcError::new("unavailable", "dispatch changed during inspection", "retry the live diff"));
        }
        Ok(PairDiffResult {
            dispatch_id: view.id,
            main_addr,
            pre_ref: view.base,
            post_ref: "live".into(),
            files: isolation::changed_file_stats(&live.files),
            patch: live.patch,
            truncated: live.truncated,
            live: true,
            worktree: Some(view.worktree),
        })
    }

    pub async fn rollback(&self, core: &Arc<Core>, p: PairRollbackParams) -> Result<PairRollbackResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let lock = self.dispatch_lock_for(&main_addr);
        let _guard = lock.try_lock_owned().map_err(|_| {
            RpcError::new(
                "busy",
                format!("pair sub-agent for {main_addr} is currently dispatching"),
                "wait for it to finish or reset before rolling back",
            )
        })?;

        // v2 isolated dispatches roll back through the shared worktree API (discard unmerged /
        // revert landed); the legacy owner-checkpoint path below never runs for them.
        let v2_case: Option<(String, PairDispatchRecord)> = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(b) = inner.state.bindings.get(&main_addr) else {
                return Err(RpcError::new(
                    "not_found",
                    format!("{main_addr} has no paired sub-agent"),
                    "run `h2 pair bind` first",
                ));
            };
            let rec_v2 = if let Some(id) = p.dispatch_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                b.history.iter().rev().find(|r| r.id == id)
            } else {
                b.history.last()
            };
            if let Some(r) = rec_v2.filter(|r| r.worktree.is_some()) {
                if r.status == "rolled_back" {
                    return Ok(PairRollbackResult {
                        dispatch_id: r.id.clone(),
                        main_addr: main_addr.clone(),
                        restored_ref: String::new(),
                        restored_files: false,
                        surgical: true,
                        status: "rolled_back".into(),
                        mode: "already_rolled_back".into(),
                        affected_files: vec![],
                        conflicts: vec![],
                        warnings: vec![],
                    });
                }
                if r.landed.is_none()
                    && (b.active_worktree != r.worktree || b.history.last().is_none_or(|last| last.id != r.id))
                {
                    return Err(RpcError::invalid_params("no active worktree for this dispatch"));
                }
                Some((b.cwd.clone(), r.clone()))
            } else {
                None
            }
        };
        if let Some((cwd, rec)) = v2_case {
            return self.rollback_v2(core, &main_addr, p, cwd, rec).await;
        }

        let (
            cwd,
            dispatch_id,
            task_title,
            touched_paths,
            pre_ref,
            post_ref,
            patch_file,
            patch_truncated,
            patch_hash,
            external_files,
            external_repos,
        ) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            let rec = if let Some(id) = p.dispatch_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                b.history.iter().rev().find(|r| r.id == id)
            } else {
                b.history.iter().rev().find(|r| {
                    r.pre_ref.is_some()
                        || r.candidate.is_some()
                        || !r.external_files.is_empty()
                        || !r.external_repos.is_empty()
                })
            }
            .ok_or_else(|| RpcError::new("not_found", "no rollback checkpoint available for this pair", ""))?;
            // External-only dispatches (nothing in the main workspace repo) can never be rolled
            // back, not even with --force: there is no main-repo snapshot to restore.
            let has_external = !rec.external_files.is_empty() || !rec.external_repos.is_empty();
            if has_external && rec.files.is_empty() {
                let patch_hint = rec
                    .patch_file
                    .as_deref()
                    .map(|pf| format!("revert directly in the touched repos (patch: `{pf}`)"))
                    .unwrap_or_else(|| "revert changes directly in the touched repositories".into());
                return Err(RpcError::new(
                    "unavailable",
                    format!(
                        "dispatch {} modified external/remote repositories outside the main workspace Git repo; `h2 pair rollback` only rolls back the main workspace repository",
                        rec.id
                    ),
                    patch_hint,
                ));
            }
            let pre_ref = rec.pre_ref.clone().ok_or_else(|| {
                RpcError::new("unavailable", format!("dispatch {} has no pre-dispatch checkpoint", rec.id), "")
            })?;
            let paths: Vec<String> = rec.files.iter().map(|f| f.path.clone()).collect();
            (
                b.cwd.clone(),
                rec.id.clone(),
                rec.task_title.clone(),
                paths,
                pre_ref,
                rec.post_ref.clone(),
                rec.patch_file.clone(),
                rec.patch_truncated,
                rec.patch_hash.clone(),
                rec.external_files.clone(),
                rec.external_repos.clone(),
            )
        };

        let outcome = {
            let req = rollback::RollbackRequest {
                cwd,
                dispatch_id: dispatch_id.clone(),
                pre_ref: pre_ref.clone(),
                post_ref,
                patch_file,
                patch_truncated,
                patch_hash,
                external_files,
                external_repos,
                force: p.force,
                dry_run: p.dry_run,
            };
            tokio::task::spawn_blocking(move || rollback::execute(&req))
                .await
                .map_err(|e| RpcError::internal(format!("rollback task failed: {e}")))?
                .map_err(|r| RpcError::new(r.kind, r.message, r.hint))?
        };

        // Dry runs preview only: no workspace mutation, no record/binding state change.
        if p.dry_run {
            return Ok(PairRollbackResult {
                dispatch_id,
                main_addr,
                restored_ref: pre_ref,
                restored_files: false,
                surgical: outcome.surgical,
                status: "dry_run".into(),
                mode: outcome.mode.into(),
                affected_files: outcome.affected_files,
                conflicts: outcome.conflicts,
                warnings: outcome.warnings,
            });
        }

        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                if let Some(rec) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                    rec.status = "rolled_back".into();
                }
                b.consecutive_failures = 0;
                // A rollback voids the active review cycle: handoff blocks lift, and a rollback
                // all the way to the review base ref discards the whole cycle's rework.
                b.review_handoff_turn = None;
                if b.review_base_ref.as_deref() == Some(pre_ref.as_str()) {
                    b.review_round = 0;
                    b.review_base_ref = None;
                }
                if b.sub_addr.is_some() {
                    let files_desc = if touched_paths.is_empty() {
                        "workspace files".to_string()
                    } else {
                        touched_paths.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
                    };
                    b.pending_rollback_notices.push(format!(
                        "- Dispatch `{dispatch_id}` (\"{task_title}\") was ROLLED BACK by the main session (reverted: {files_desc}). Re-read target files from disk before making new edits; do not assume your previous edits from `{dispatch_id}` are still present."
                    ));
                    if b.pending_rollback_notices.len() > 5 {
                        let excess = b.pending_rollback_notices.len() - 5;
                        b.pending_rollback_notices.drain(..excess);
                    }
                }
                b.status = PairStatus::Ready;
                b.updated_ms = now_ms();
                let snap = b.clone();
                self.persist_state_locked(&inner.state);
                Some(snap)
            } else {
                None
            }
        };
        if let Some(b) = updated {
            sync_main_labels(core, &main_addr, Some(&b));
            self.notify_change(core);
        }
        Ok(PairRollbackResult {
            dispatch_id,
            main_addr,
            restored_ref: pre_ref,
            restored_files: true,
            surgical: outcome.surgical,
            status: "rolled_back".into(),
            mode: outcome.mode.into(),
            affected_files: outcome.affected_files,
            conflicts: outcome.conflicts,
            warnings: outcome.warnings,
        })
    }

    /// v2 rollback for isolated dispatches: discard the unmerged edits and candidate, or
    /// safely revert an auto-merged landed commit. Mixed/manual landings are refused (no
    /// automatic revert), and `--force` restoration does not exist for v2 records.
    async fn rollback_v2(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        p: PairRollbackParams,
        cwd: String,
        rec: PairDispatchRecord,
    ) -> Result<PairRollbackResult, RpcError> {
        let candidate = rec.candidate.clone();
        let dispatch_id = rec.id.clone();
        let touched: Vec<String> = candidate.iter().flat_map(|c| &c.changed_files).map(|f| f.path.clone()).collect();
        if p.force {
            return Err(RpcError::new(
                "invalid_params",
                format!(
                    "dispatch {dispatch_id} is an isolated v2 dispatch; `--force` snapshot restoration does not apply"
                ),
                "use plain `h2 pair rollback` to discard the unmerged edits or revert the landed commit",
            ));
        }
        let landed = rec.landed.clone();
        if let Some(landed) = &landed {
            // Snapshot-baseline landing: the delta lives in the working tree (no branch commit);
            // restore only paths still exactly in the applied state — newer owner work is never
            // reversed, HEAD and the index stay untouched.
            if landed.worktree_applied {
                let record = landed.clone();
                let owner = cwd.clone();
                let dry_run = p.dry_run;
                let reverted = tokio::task::spawn_blocking(move || {
                    crate::worktree::snapshot::undo(Path::new(&owner), &record, dry_run)
                })
                .await
                .map_err(|e| RpcError::internal(format!("revert task failed: {e}")))?
                .map_err(|e| RpcError::new("conflict", e, "resolve the reported state, then retry"))?;
                if !p.dry_run {
                    self.update_binding_state(core, main_addr, |b| {
                        if let Some(r) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                            r.status = "rolled_back".into();
                        }
                        b.status = PairStatus::Ready;
                        b.updated_ms = now_ms();
                    });
                }
                let mode = if p.dry_run { "v2-worktree-revert-preview" } else { "v2-worktree-revert" };
                return Ok(PairRollbackResult {
                    dispatch_id,
                    main_addr: main_addr.to_string(),
                    restored_ref: landed.landed_commit.clone(),
                    restored_files: !p.dry_run,
                    surgical: true,
                    status: if p.dry_run { "dry_run".into() } else { "rolled_back".into() },
                    mode: mode.into(),
                    affected_files: reverted,
                    conflicts: Vec::new(),
                    warnings: Vec::new(),
                });
            }
            // Landed: safe revert of the known isolated commit only; mixed/manual landings
            // must be reverted manually.
            if !landed.auto_revert_safe {
                return Err(RpcError::new(
                    "invalid_state",
                    format!(
                        "dispatch {dispatch_id} was merged manually (mixed content/parent); automatic revert is disabled"
                    ),
                    "revert the landed work manually in the owner workspace",
                ));
            }
            let record = landed.clone();
            let owner = cwd.clone();
            let dry_run = p.dry_run;
            let reverted = tokio::task::spawn_blocking(move || -> Result<Option<String>, String> {
                if dry_run {
                    return Ok(None);
                }
                crate::worktree::revert_landed(std::path::Path::new(&owner), &record).map(Some)
            })
            .await
            .map_err(|e| RpcError::internal(format!("revert task failed: {e}")))?
            .map_err(|e| RpcError::new("conflict", e, "resolve the reported state, then retry"))?;
            if !p.dry_run {
                self.update_binding_state(core, main_addr, |b| {
                    if let Some(r) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                        r.status = "rolled_back".into();
                    }
                    b.status = PairStatus::Ready;
                    b.updated_ms = now_ms();
                });
            }
            let mode = if p.dry_run { "v2-revert-preview" } else { "v2-revert" };
            return Ok(PairRollbackResult {
                dispatch_id,
                main_addr: main_addr.to_string(),
                restored_ref: reverted.unwrap_or_else(|| landed.landed_commit.clone()),
                restored_files: !p.dry_run,
                surgical: true,
                status: if p.dry_run { "dry_run".into() } else { "rolled_back".into() },
                mode: mode.into(),
                affected_files: touched,
                conflicts: Vec::new(),
                warnings: Vec::new(),
            });
        }
        // Discard unmerged edits immediately, preserving the agents' cwd.
        if !p.dry_run {
            if let Some(dir) = rec.worktree.as_deref() {
                let root = crate::worktree::normalize_owner(Path::new(&cwd)).map_err(RpcError::internal)?.repo_root;
                let base = candidate
                    .as_ref()
                    .map(|c| c.base_commit.clone())
                    .or_else(|| crate::worktree::git_head_of(Path::new(dir)).ok())
                    .ok_or_else(|| RpcError::internal("missing isolated worktree base"))?;
                crate::worktree::refresh_owned_worktree(&root, Path::new(dir), &base).map_err(RpcError::internal)?;
            }
            if let Some(c) = candidate.as_ref() {
                let _ = crate::worktree::drop_candidate_ref(Path::new(&cwd), c);
            }
            let did = dispatch_id.clone();
            let title = rec.task_title.clone();
            let files_desc = if touched.is_empty() {
                "workspace files".to_string()
            } else {
                touched.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
            };
            self.update_binding_state(core, main_addr, |b| {
                if b.sub_addr.is_some() {
                    b.pending_rollback_notices.push(format!(
                        "- Dispatch `{did}` (title: {title}) was ROLLED BACK by the main session (discarded candidate: {files_desc}). Your isolated edits were discarded; the next dispatch starts from a fresh snapshot. Do not assume edits from `{did}` are still present."
                    ));
                    if b.pending_rollback_notices.len() > 5 {
                        let excess = b.pending_rollback_notices.len() - 5;
                        b.pending_rollback_notices.drain(..excess);
                    }
                }
                if let Some(r) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                    r.status = "rolled_back".into();
                }
                b.review_round = 0;
                b.review_base_ref = None;
                b.review_handoff_turn = None;
                b.status = PairStatus::Ready;
                b.updated_ms = now_ms();
            });
        }
        Ok(PairRollbackResult {
            dispatch_id,
            main_addr: main_addr.to_string(),
            restored_ref: candidate.map(|c| c.base_commit).unwrap_or_default(),
            restored_files: !p.dry_run,
            surgical: true,
            status: if p.dry_run { "dry_run".into() } else { "rolled_back".into() },
            mode: if p.dry_run { "v2-discard-preview" } else { "v2-discard" }.into(),
            affected_files: touched,
            conflicts: Vec::new(),
            warnings: Vec::new(),
        })
    }

    pub async fn dispatch(&self, core: &Arc<Core>, p: PairDispatchParams) -> Result<PairDispatchResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        if p.task.trim().is_empty() {
            return Err(RpcError::invalid_params("dispatch task cannot be empty"));
        }
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), true)?;
        let lock = self.dispatch_lock_for(&main_addr);
        let guard = lock.try_lock_owned().map_err(|_| {
            RpcError::new(
                "busy",
                format!("paired sub-agent for {main_addr} is already executing a dispatch"),
                "use `h2 pair steer` to guide it or wait for the current dispatch to finish",
            )
        })?;

        let binding = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.bindings.get(&main_addr).cloned().ok_or_else(|| {
                RpcError::new(
                    "not_found",
                    format!("{main_addr} has no paired sub-agent"),
                    "bind one first with `h2 pair bind --agent <preset>`",
                )
            })?
        };

        // Review cycle lifecycle (only when a reviewer is bound):
        // - `--new-task` or a new main-session user turn starts a fresh review cycle;
        // - a `review_handoff` reached in THIS exact main turn blocks re-dispatching the same
        //   subtask (main must fix directly), unless `files_hint` is a completely new slice.
        let current_main_turn = current_target_turn(core, &main_addr);
        if binding.spec.active_reviewer().is_some() {
            let rev = binding.spec.active_reviewer().expect("checked");
            let fresh_cycle = p.new_task || binding.last_review_main_turn.is_some_and(|t| current_main_turn > t);
            let handoff_this_turn = binding.review_handoff_turn == Some(current_main_turn);
            if !fresh_cycle
                && handoff_this_turn
                && !reviewer::hints_disjoint_from_previous(
                    &p.files_hint,
                    binding.history.last().map_or(&[][..], |r| r.files.as_slice()),
                    binding.history.last().map_or(&[][..], |r| r.external_files.as_slice()),
                )
            {
                return Err(RpcError::new(
                    "review_handoff",
                    format!(
                        "independent review reached max rounds ({}/{}) for this subtask; fix remaining valid issues directly in the main session (1 pass, no further review), or pass --new-task for an unrelated subtask",
                        rev.max_rounds, rev.max_rounds
                    ),
                    "apply final fixes directly in main without delegating again",
                ));
            }
            if fresh_cycle || handoff_this_turn {
                self.update_binding_state(core, &main_addr, |b| {
                    b.review_round = 0;
                    b.review_base_ref = None;
                    b.review_handoff_turn = None;
                });
            }
        }

        // Only a directory replacement invalidates a warm reviewer's cwd.
        let (binding, iso) = self.prepare_checkout(binding, p.new_task).await?;
        if iso.freshly_created
            && let Some(tk) = binding.reviewer_addr.as_deref().and_then(parse_sub_target)
        {
            self.update_binding_state(core, &main_addr, |b| b.reviewer_addr = None);
            terminate_sub_targets(core, &[tk], true).await;
        }
        let iso_dir = iso.ctx.worktree_dir.to_string_lossy().into_owned();
        if let Some(previous) = binding.history.last()
            && previous.worktree.as_deref() == Some(iso_dir.as_str())
            && let Some(old) = &previous.candidate
        {
            let _ = crate::worktree::drop_candidate_ref(&iso.ctx.repo_root, old);
        }
        let dispatch_id = crate::drove::crypto::rand_id("dp");
        let started_at = Instant::now();
        let created_ms = now_ms();
        let task_title = p
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| summarize_title(&p.task));

        // 1. Ensure live sub-agent (`a*` ACP or `t*` CLI; lazy spawn / warm reuse / lost-zombie auto-recycle).
        let (sub_target, sub_addr, freshly_spawned, use_quiet) = self.ensure_sub_agent(core, &binding).await?;

        // Guard against race: if main session closed or unbound while sub-agent was starting, kill it immediately.
        let still_bound = is_main_open(core, &main_addr)
            && self.inner.lock().unwrap_or_else(|p| p.into_inner()).state.bindings.contains_key(&main_addr);
        if !still_bound {
            terminate_sub_targets(core, &[sub_target], true).await;
            return Err(RpcError::new(
                "unavailable",
                format!("main session {main_addr} closed while dispatching to paired sub-agent"),
                "",
            ));
        }

        // Mark dispatching state immediately so UI pills turn active, and drain any pending rollback notices.
        let mut rollback_notices: Vec<String> = Vec::new();
        self.update_binding_state(core, &main_addr, |b| {
            b.sub_addr = Some(sub_addr.clone());
            b.status = PairStatus::Dispatching;
            b.active_dispatch_id = Some(dispatch_id.clone());
            b.last_error = None;
            let now = now_ms();
            b.last_active_ms = now;
            b.updated_ms = now;
            if freshly_spawned {
                b.pending_rollback_notices.clear();
            } else {
                rollback_notices = std::mem::take(&mut b.pending_rollback_notices);
            }
        });

        // 2. Turn-aware distilled context sync from main -> sub:
        //    - Scoped dispatches with explicit `--files` hints use compact budgets (3 KiB bootstrap / 2 KiB refresh)
        //      unless `--sync-context true` is explicitly requested; unscoped dispatches use 6 KiB / 3 KiB.
        //    - Immediate rework dispatches within the same main turn: 0 bytes (preserve sub KV cache).
        let want_sync = p.sync_context.unwrap_or(binding.spec.auto_sync_context);
        let needs_bootstrap = !binding.context_synced || freshly_spawned;
        let main_turn_advanced = current_main_turn > binding.last_synced_main_turn;
        let mut context_sections = vec![format!("[Workspace] {}", iso.ctx.notice)];
        let mut synced_now = false;
        if want_sync && (needs_bootstrap || main_turn_advanced) {
            let scoped = !p.files_hint.is_empty() && p.sync_context != Some(true);
            let max_bytes = match (needs_bootstrap, scoped) {
                (true, true) => 3 * 1024,
                (false, true) => 2 * 1024,
                (true, false) => 6 * 1024,
                (false, false) => 3 * 1024,
            };
            // Task-focused context distillation: a concise task+files hint steers the Core AI
            // summary toward conventions/decisions relevant to this dispatch (never the full task).
            let task_head: String = p.task.trim().chars().take(240).collect();
            let mut focus_hint = String::new();
            if !task_head.is_empty() {
                focus_hint.push_str(&task_head);
            }
            if !p.files_hint.is_empty() {
                if !focus_hint.is_empty() {
                    focus_hint.push_str(" — ");
                }
                focus_hint.push_str(&format!("Files: {}", p.files_hint.join(", ")));
            }
            let focus_hint = (!focus_hint.is_empty()).then_some(focus_hint);
            if let Some(envelope) = crate::api::handoff::build_pair_sync_context(
                core,
                &main_addr,
                &binding.cwd,
                max_bytes,
                focus_hint.as_deref(),
            )
            .await
            {
                context_sections.push(envelope);
                synced_now = true;
            }
        }
        if !rollback_notices.is_empty() {
            context_sections.push(format!("[Workspace Rollback Notice]\n{}", rollback_notices.join("\n")));
        }
        let context_prefix = context_sections.join("\n\n");

        // 3. v2: no owner-side pre-dispatch checkpoint. The sub-agent executes in an isolated
        // detached worktree pinned against its immutable base commit, so the owner checkout is
        // never modified (regardless of `auto_checkpoint`) and needs no snapshot to protect it.
        let pre_ref: Option<String> = None;
        let checkpoint_skipped = true;

        let pre_context_used = match sub_target {
            TargetKey::Agent(sub_id) => {
                core.lock().reg.agents.get(&sub_id).and_then(|a| a.context_usage.map(|u| u.used)).unwrap_or(0)
            }
            TargetKey::Terminal(_) => {
                if freshly_spawned {
                    0
                } else {
                    binding.total_usage.context_used
                }
            }
        };

        // 4. Prepare temporary `.patch` slot and send structured task prompt to sub-agent (`a*` ACP or `t*` PTY).
        let _ = patch_file::prepare_dispatch_patch_slot(&dispatch_id);
        let workspace_notice = detect_workspace_conflicts(core, &main_addr, Some(&sub_addr), &binding.cwd);
        let (inferred_files, inferred_acceptance) = enrich_sparse_dispatch(&core.ai, &binding.cwd, &p).await;
        let mut prompt = build_dispatch_prompt(
            &dispatch_id,
            &context_prefix,
            &p,
            workspace_notice.as_deref(),
            &inferred_files,
            inferred_acceptance.as_deref(),
            true,
        );
        let after_turn = match sub_target {
            TargetKey::Agent(sub_id) => match core.send(sub_id, &prompt, false, None, Some(&main_addr)).await {
                Ok(s) => s.after_turn,
                Err(err) => {
                    if let Some(ref pre) = pre_ref {
                        spawn_delete_pair_refs(binding.cwd.clone(), vec![pre.clone()]);
                    }
                    let msg = err.message.clone();
                    self.update_binding_state(core, &main_addr, |b| {
                        b.status = PairStatus::Error;
                        b.active_dispatch_id = None;
                        b.last_error = Some(msg.clone());
                        b.updated_ms = now_ms();
                    });
                    return Err(err);
                }
            },
            TargetKey::Terminal(sub_tid) => {
                let (term_turn, term_reported, visible_tail) = {
                    let mut st = core.lock();
                    if let Some(t) = st.pty_reg.terminals.get_mut(&sub_tid) {
                        t.pending_permission = None;
                        t.pending_question = None;
                        t.pending_perm_keys = None;
                    }
                    let tail = visible_cli_screen_tail(&st, sub_tid, 24);
                    let t = st.pty_reg.terminals.get(&sub_tid);
                    (t.map_or(0, |t| t.turn), t.is_some_and(|t| t.reported), tail)
                };
                let in_startup_dialog = crate::templates::is_pty_startup_dialog(&visible_tail);
                let needs_initial_gate = freshly_spawned
                    || in_startup_dialog
                    || (term_turn == 0 && !term_reported && !crate::templates::is_cli_prompt_ready(&visible_tail));

                if needs_initial_gate {
                    match wait_for_cli_dispatch_ready(core, sub_tid, use_quiet).await {
                        CliReadyOutcome::Ready => {}
                        CliReadyOutcome::StartupDialog(dialog_tail) => {
                            if let Some(ref pre) = pre_ref {
                                spawn_delete_pair_refs(binding.cwd.clone(), vec![pre.clone()]);
                            }
                            let inferred_keys = infer_startup_dialog_keys(&dialog_tail);
                            let mut options = Vec::new();
                            if let Some(ref ok_k) = inferred_keys.0 {
                                options.push(PublicPermissionOption {
                                    option_id: ok_k.clone(),
                                    name: format!("Approve ({ok_k})"),
                                    kind: "allow_once".into(),
                                });
                            }
                            if let Some(ref no_k) = inferred_keys.1 {
                                options.push(PublicPermissionOption {
                                    option_id: no_k.clone(),
                                    name: format!("Cancel ({no_k})"),
                                    kind: "reject_once".into(),
                                });
                            }
                            let prompt_desc = format!(
                                "CLI sub-agent {sub_addr} is waiting on a startup confirmation dialog (e.g. folder trust check). Approve via `h2 approve {sub_addr}` or accept in terminal, then re-dispatch."
                            );
                            let pp = PublicPermission {
                                request_id: format!("pty-startup-{dispatch_id}"),
                                session_id: sub_addr.clone(),
                                title: prompt_desc.clone(),
                                kind: Some("startup_dialog".into()),
                                options,
                            };
                            if let Some(t) = core.lock().pty_reg.terminals.get_mut(&sub_tid) {
                                t.pending_permission = Some(pp.clone());
                                t.pending_perm_keys = Some(inferred_keys);
                            }
                            let elapsed_ms = dispatch_elapsed_ms(created_ms, started_at, now_ms());
                            let summary =
                                format!("sub-agent blocked awaiting startup confirmation dialog · {prompt_desc}");
                            let (sub_reply, _) = truncate_utf8(dialog_tail.trim(), MAX_SUB_REPLY_BYTES);
                            self.update_binding_state(core, &main_addr, |b| {
                                b.status = PairStatus::Blocked;
                                b.active_dispatch_id = None;
                                b.last_error = None;
                                b.last_active_ms = now_ms();
                                b.updated_ms = now_ms();
                            });
                            return Ok(PairDispatchResult {
                                dispatch_id,
                                main_addr,
                                sub_addr,
                                status: "blocked".into(),
                                worktree: Some(iso_dir.clone()),
                                candidate: None,
                                summary,
                                sub_reply,
                                files: Vec::new(),
                                patch_file: None,
                                patch_truncated: false,
                                external_repos: Vec::new(),
                                external_files: Vec::new(),
                                unhinted_files: Vec::new(),
                                reverted_unhinted_files: Vec::new(),
                                diff_excerpt: String::new(),
                                diff_truncated: false,
                                verify: None,
                                review: None,
                                review_skipped_reason: None,
                                usage: None,
                                consecutive_failures: binding.consecutive_failures,
                                circuit_breaker_tripped: binding.consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT,
                                pre_ref: None,
                                post_ref: None,
                                checkpoint_skipped,
                                pending_permission: Some(pp),
                                pending_question: None,
                                elapsed_ms,
                            });
                        }
                        CliReadyOutcome::Failed(msg) => {
                            if let Some(ref pre) = pre_ref {
                                spawn_delete_pair_refs(binding.cwd.clone(), vec![pre.clone()]);
                            }
                            self.update_binding_state(core, &main_addr, |b| {
                                b.status = PairStatus::Error;
                                b.active_dispatch_id = None;
                                b.last_error = Some(msg.clone());
                                b.updated_ms = now_ms();
                            });
                            return Err(RpcError::new("send_failed", msg, ""));
                        }
                    }
                    // Wait briefly for interactive TUIs to enable bracketed paste (`DEC 2004`) if `use_quiet` is set;
                    // for simple line-oriented CLIs without bracketed paste, collapse internal newlines so the
                    // multi-section prompt submits as one cohesive turn instead of splitting early.
                    if use_quiet {
                        let deadline = Instant::now() + Duration::from_millis(600);
                        while Instant::now() < deadline {
                            if core.lock().screens.get(&sub_tid).is_some_and(|s| s.dec_mode(2004)) {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
                let bracketed = core.lock().screens.get(&sub_tid).is_some_and(|s| s.dec_mode(2004));
                if !bracketed && prompt.contains('\n') {
                    prompt = flatten_prompt_for_line_cli(&prompt);
                }
                match core.pty_send(sub_tid, &prompt, false, None).await {
                    Ok(s) => s.turn,
                    Err(err) => {
                        if let Some(ref pre) = pre_ref {
                            spawn_delete_pair_refs(binding.cwd.clone(), vec![pre.clone()]);
                        }
                        let msg = err.message.clone();
                        self.update_binding_state(core, &main_addr, |b| {
                            b.status = PairStatus::Error;
                            b.active_dispatch_id = None;
                            b.last_error = Some(msg.clone());
                            b.updated_ms = now_ms();
                        });
                        return Err(err);
                    }
                }
            }
        };

        if synced_now {
            self.update_binding_state(core, &main_addr, |b| {
                b.context_synced = true;
                b.last_synced_main_turn = current_main_turn;
            });
        }

        // `0.0` (the universal default) means NO execution time cap while the sub-agent is alive & working;
        // a positive `--timeout` acts as an inactivity/stall threshold (never killing an actively progressing agent).
        let stall_timeout_secs =
            p.timeout.filter(|s| s.is_finite() && *s >= 0.0).unwrap_or(binding.spec.dispatch_timeout_sec as f64);
        let verify_timeout_secs = p
            .verify_timeout_sec
            .map(|v| if v == 0 { 0 } else { v.clamp(5, 86_400) })
            .unwrap_or(binding.spec.verify_timeout_sec);
        let (reviewer_spec, prior_review, prev_review_round, prev_review_base_ref) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(&main_addr);
            (
                b.and_then(|b| b.spec.active_reviewer().cloned()),
                b.filter(|b| b.review_round > 0)
                    .and_then(|b| b.history.iter().rev().find(|r| r.review.is_some()).and_then(|r| r.review.clone())),
                b.map_or(0, |b| b.review_round),
                b.and_then(|b| b.review_base_ref.clone()),
            )
        };
        let fin_ctx = DispatchFinalizeCtx {
            core: core.clone(),
            main_addr: main_addr.clone(),
            sub_target,
            sub_addr: sub_addr.clone(),
            sub_agent_name: binding.spec.agent.clone(),
            custom_argv: !binding.spec.argv.is_empty(),
            cwd: iso.ctx.exec_cwd_string(),
            session_slug: self.session_slug.clone(),
            dispatch_id: dispatch_id.clone(),
            task_title: task_title.clone(),
            task: p.task.clone(),
            files_hint: p.files_hint.clone(),
            verify_cmd: p.verify_cmd.clone(),
            strict_files: p.strict_files,
            auto_fix: p.auto_fix,
            acceptance: p.acceptance.clone(),
            constraints: p.constraints.clone(),
            pre_ref: pre_ref.clone(),
            checkpoint_skipped,
            pre_context_used,
            after_turn,
            stall_timeout_secs,
            verify_timeout_secs,
            created_ms,
            started_at,
            reviewer: reviewer_spec,
            prior_review,
            prev_review_round,
            prev_review_base_ref,
            main_turn: current_main_turn,
            review_mode: p.review_mode,
            isolation: Some(iso.ctx.clone()),
        };

        if !p.wait {
            let async_elapsed_ms = dispatch_elapsed_ms(created_ms, started_at, now_ms());
            let rec = PairDispatchRecord {
                id: dispatch_id.clone(),
                task_title,
                task: p.task.clone(),
                sub_addr: Some(sub_addr.clone()),
                pre_ref: pre_ref.clone(),
                post_ref: None,
                files: Vec::new(),
                patch_file: None,
                patch_truncated: false,
                patch_hash: None,
                external_repos: Vec::new(),
                external_files: Vec::new(),
                unhinted_files: Vec::new(),
                reverted_unhinted_files: Vec::new(),
                verify: None,
                review: None,
                review_skipped_reason: None,
                usage: None,
                worktree: Some(iso_dir.clone()),
                candidate: None,
                landed: None,
                status: "dispatching".into(),
                summary: "dispatched asynchronously".into(),
                created_ms,
                elapsed_ms: async_elapsed_ms,
            };
            self.push_history(core, &main_addr, rec);
            tokio::spawn(async move {
                let _ = finalize_dispatch(fin_ctx, guard).await;
            });
            return Ok(PairDispatchResult {
                dispatch_id,
                main_addr,
                sub_addr,
                status: "dispatching".into(),
                worktree: Some(iso_dir.clone()),
                candidate: None,
                summary: "dispatched asynchronously".into(),
                sub_reply: String::new(),
                files: Vec::new(),
                patch_file: None,
                patch_truncated: false,
                external_repos: Vec::new(),
                external_files: Vec::new(),
                unhinted_files: Vec::new(),
                reverted_unhinted_files: Vec::new(),
                diff_excerpt: String::new(),
                diff_truncated: false,
                verify: None,
                review: None,
                review_skipped_reason: None,
                usage: None,
                consecutive_failures: binding.consecutive_failures,
                circuit_breaker_tripped: binding.consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT,
                pre_ref,
                post_ref: None,
                checkpoint_skipped,
                pending_permission: None,
                pending_question: None,
                elapsed_ms: async_elapsed_ms,
            });
        }

        finalize_dispatch(fin_ctx, guard).await
    }

    async fn ensure_sub_agent(
        &self,
        core: &Arc<Core>,
        binding: &PairBinding,
    ) -> Result<(TargetKey, String, bool, bool), RpcError> {
        let custom_argv = !binding.spec.argv.is_empty();
        // v2 isolation: the sub-agent process always executes inside the daemon-owned detached
        // worktree (with the owner subdirectory mirrored into it) — never in the owner
        // checkout, even with auto_checkpoint disabled.
        if binding.active_worktree.is_none() {
            return Err(RpcError::invalid_params("isolated worktree required"));
        }
        let exec_cwd = isolation::binding_exec_cwd(binding);
        let mut stale_to_clean: Option<TargetKey> = None;
        if let Some(sub_addr) = &binding.sub_addr
            && let Some(tk) = parse_sub_target(sub_addr)
        {
            let kind_matches = matches!(
                (binding.spec.kind, tk),
                (PairSubKind::Acp, TargetKey::Agent(_)) | (PairSubKind::Cli, TargetKey::Terminal(_))
            );
            // A warm sub-agent is reusable only when it was spawned in the CURRENT execution
            // cwd (a new worktree invalidates a warm sub from the previous one).
            let cwd_matches = binding.sub_cwd.as_deref() == Some(exec_cwd.as_str());
            let healthy = kind_matches && cwd_matches && {
                let st = core.lock();
                is_sub_target_live(&st, tk, custom_argv) && !live_status::context_full(&st, tk)
            };
            if healthy {
                let use_quiet = match tk {
                    TargetKey::Terminal(tid) => infer_cli_use_quiet(core, tid, custom_argv),
                    TargetKey::Agent(_) => false,
                };
                return Ok((tk, sub_addr.clone(), false, use_quiet));
            }
            stale_to_clean = Some(tk);
        }

        if let Some(stale_tk) = stale_to_clean {
            {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(b) = inner.state.bindings.get_mut(&binding.main_addr)
                    && b.sub_addr.as_deref().and_then(parse_sub_target) == Some(stale_tk)
                {
                    b.sub_addr = None;
                    b.context_synced = false;
                    b.last_synced_main_turn = 0;
                    self.persist_state_locked(&inner.state);
                }
            }
            terminate_sub_targets(core, &[stale_tk], true).await;
        }

        let base_name = if binding.spec.agent.trim().is_empty() {
            binding.spec.argv.first().map(String::as_str).unwrap_or("cli").to_string()
        } else {
            binding.spec.agent.clone()
        };
        let display_label = match binding.spec.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(m) => {
                let short_m = m.rsplit('/').next().unwrap_or(m);
                format!("{base_name} · {short_m}")
            }
            None => base_name,
        };
        let mut labels = BTreeMap::new();
        labels.insert("pair.role".into(), "sub".into());
        labels.insert("pair.main".into(), binding.main_addr.clone());
        labels.insert("pair.kind".into(), binding.spec.kind.as_str().into());
        labels.insert("pair.display".into(), display_label.clone());

        let mut env = crate::worktree::reuse::cache_env(&exec_cwd);
        env.insert("H2_PAIR_ROLE".into(), "sub".into());
        env.insert("H2_PAIR_MAIN".into(), binding.main_addr.clone());
        if let Some(exe) = crate::client::exe_path().or_else(|| std::env::current_exe().ok()) {
            env.insert("H2_BIN".into(), exe.display().to_string());
        }

        match binding.spec.kind {
            PairSubKind::Acp => {
                let spawned = spawn_pair_agent(
                    core,
                    PairSpawnSpec {
                        agent: binding.spec.agent.clone(),
                        cwd: exec_cwd.clone(),
                        parent: binding.main_addr.clone(),
                        title: display_label,
                        labels,
                        env,
                        model: binding.spec.model.clone(),
                        effort: binding.spec.effort.clone(),
                        fast: binding.spec.fast,
                        permissions: binding.spec.permissions,
                        sandbox: binding.spec.sandbox,
                        system_prompt: binding.spec.system_prompt.clone(),
                        access: crate::drove::types::RoleAccessMode::Writable,
                    },
                )
                .await?;
                self.update_binding_state(core, &binding.main_addr, |b| b.sub_cwd = Some(exec_cwd.clone()));
                Ok((TargetKey::Agent(spawned.agent_id), spawned.address, true, false))
            }
            PairSubKind::Cli => {
                let spawned = spawn_pair_cli_terminal(
                    core,
                    PairCliSpawnSpec {
                        agent: binding.spec.agent.clone(),
                        argv: binding.spec.argv.clone(),
                        cwd: exec_cwd.clone(),
                        parent: binding.main_addr.clone(),
                        title: display_label,
                        labels,
                        env,
                        model: binding.spec.model.clone(),
                        effort: binding.spec.effort.clone(),
                        permissions: binding.spec.permissions,
                        sandbox: binding.spec.sandbox,
                        access: crate::drove::types::RoleAccessMode::Writable,
                    },
                )
                .await?;
                self.update_binding_state(core, &binding.main_addr, |b| b.sub_cwd = Some(exec_cwd.clone()));
                Ok((TargetKey::Terminal(spawned.agent_id), spawned.address, true, spawned.use_quiet))
            }
        }
    }

    fn update_binding_state<F: FnOnce(&mut PairBinding)>(&self, core: &Core, main_addr: &str, f: F) {
        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(b) = inner.state.bindings.get_mut(main_addr) {
                f(b);
                let snap = b.clone();
                self.persist_state_locked(&inner.state);
                Some(snap)
            } else {
                None
            }
        };
        if let Some(b) = updated {
            sync_main_labels(core, main_addr, Some(&b));
            self.notify_change(core);
        }
    }

    fn push_history(&self, core: &Core, main_addr: &str, rec: PairDispatchRecord) {
        let mut evicted_refs = Vec::new();
        let mut cwd_opt = None;
        self.update_binding_state(core, main_addr, |b| {
            cwd_opt = Some(b.cwd.clone());
            b.history.push(rec);
            if b.history.len() > MAX_DISPATCH_HISTORY {
                let excess = b.history.len() - MAX_DISPATCH_HISTORY;
                for old in b.history.drain(..excess) {
                    collect_record_refs(&old, &mut evicted_refs);
                }
            }
            if let Some(base) = b.review_base_ref.clone() {
                evicted_refs.retain(|r| r != &base);
            }
        });
        if !evicted_refs.is_empty()
            && let Some(cwd) = cwd_opt
        {
            spawn_delete_pair_refs(cwd, evicted_refs);
        }
    }

    /// Blocks a paired sub-agent (`a*` or `t*`) from invoking pair mutations/dispatches (prevents recursion).
    fn assert_not_sub_caller(&self, core: &Core, caller: Option<&str>) -> Result<(), RpcError> {
        let Some(raw) = caller.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let local = raw.rsplit_once('/').map_or(raw, |(_, tail)| tail);
        {
            let st = core.lock();
            let is_child_label = match TargetKey::parse(local) {
                Some(TargetKey::Agent(aid)) => st.reg.agents.get(&aid).is_some_and(|a| is_pair_child_label(&a.labels)),
                Some(TargetKey::Terminal(tid)) => {
                    st.pty_reg.terminals.get(&tid).is_some_and(|t| is_pair_child_label(&t.labels))
                }
                None => false,
            };
            if is_child_label {
                return Err(RpcError::invalid_params(
                    "pair sub-agent cannot invoke pair orchestration (recursive delegation is disabled)",
                ));
            }
        }
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner
            .state
            .bindings
            .values()
            .any(|b| b.sub_addr.as_deref() == Some(local) || b.reviewer_addr.as_deref() == Some(local))
        {
            return Err(RpcError::invalid_params(
                "pair sub-agent cannot invoke pair orchestration (recursive delegation is disabled)",
            ));
        }
        Ok(())
    }

    /// Lazily auto-binds a newly spawned top-level main session (`a*` or Pair-capable `t*`)
    /// when `auto_bind_new_sessions` is enabled in `pair.json`.
    pub fn maybe_auto_bind_new_session(&self, core: &Core, main_addr: &str, cwd: &str) {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let spec = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if !inner.config.auto_bind_new_sessions || inner.state.bindings.contains_key(local) {
                return;
            }
            let Some(spec) = resolve_default_sub(&inner.config, cwd) else {
                return;
            };
            spec
        };

        {
            let st = core.lock();
            match TargetKey::parse(local) {
                Some(TargetKey::Agent(id)) => {
                    let Some(a) = st.reg.agents.get(&id) else { return };
                    if !a.is_live()
                        || a.parent.is_some()
                        || is_pair_child_label(&a.labels)
                        || a.labels.contains_key("drove.worker")
                        || a.lineage.as_ref().is_some_and(|l| l.kind == crate::handoff::LineageKind::SideChat)
                    {
                        return;
                    }
                }
                Some(TargetKey::Terminal(id)) => {
                    let Some(t) = st.pty_reg.terminals.get(&id) else { return };
                    if !t.is_live()
                        || t.parent.is_some()
                        || is_pair_child_label(&t.labels)
                        || t.lineage.as_ref().is_some_and(|l| l.kind == crate::handoff::LineageKind::SideChat)
                        || !crate::pty_adapters::detect_terminal_pair_cli_kind(&st, id).supports_pair()
                    {
                        return;
                    }
                }
                None => return,
            }
        }

        let now = now_ms();
        let binding = PairBinding {
            main_addr: local.to_string(),
            sub_addr: None,
            cwd: cwd.to_string(),
            active_worktree: None,
            active_worktree_base: None,
            active_worktree_branch: None,
            active_worktree_subdir: None,
            sub_cwd: None,
            spec,
            status: PairStatus::Ready,
            context_synced: false,
            last_synced_main_turn: 0,
            binding_epoch: 1,
            full_spec_injected_epoch: 0,
            injected_session_id: None,
            active_dispatch_id: None,
            last_error: None,
            consecutive_failures: 0,
            total_dispatches: 0,
            reviewer_addr: None,
            review_round: 0,
            review_base_ref: None,
            last_review_main_turn: None,
            review_handoff_turn: None,
            reviewer_total_usage: PairTokenUsage::default(),
            reviewer_last_active_ms: 0,
            total_usage: PairTokenUsage::default(),
            last_active_ms: now,
            pending_rollback_notices: Vec::new(),
            bound_ms: now,
            updated_ms: now,
            history: Vec::new(),
        };
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner.state.bindings.contains_key(local) {
                return;
            }
            inner.state.pending_unbind_notices.remove(local);
            inner.state.bindings.insert(local.to_string(), binding.clone());
            self.persist_state_locked(&inner.state);
        }
        sync_main_labels(core, local, Some(&binding));
        self.notify_change(core);
    }

    /// Compose the Pair protocol and the per-owner worktree view independently. A Drove
    /// coordinator need not have a Pair binding. Never hold runtime locks across Git I/O.
    pub async fn take_turn_context(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        session_id: Option<&str>,
        is_acp: bool,
        raw_user_prompt: Option<&str>,
    ) -> Option<String> {
        use crate::worktree::visibility;
        let protocol = self.pair_turn_context(core, main_addr, session_id, is_acp, raw_user_prompt);
        if raw_user_prompt.and_then(classify_session_slash_cmd).is_some() {
            return protocol;
        }
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let views = || {
            let mut rows = core.drove.store.coordinator_views(local);
            if let Some(row) = self.live_view(local) {
                rows.insert(0, row);
            }
            rows
        };
        let rows = views();
        if rows.is_empty() {
            return protocol;
        }
        let context = visibility::context(rows.clone()).await;
        // A warm checkout can be reassigned while Git is running. Drop stale observations.
        if views() != rows {
            return protocol;
        }
        Some(match protocol {
            Some(text) => format!("{text}\n{context}"),
            None => context,
        })
    }

    /// Produces the invisible per-turn Pair Mode context block to inject into `main_addr` right before
    /// a user turn enters the LLM:
    /// - First turn after `bind` / `rebind` / `/clear` / `/compact`: full onboarding protocol (~210 tokens).
    /// - Every subsequent turn while bound: compact per-turn micro-anchor (~45 tokens) so long conversations
    ///   and background compactions never lose awareness of the paired sub-agent.
    /// - First turn after `unbind`: one-shot unbind notice so the main agent stops calling `pair.dispatch`.
    fn pair_turn_context(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        session_id: Option<&str>,
        is_acp: bool,
        raw_user_prompt: Option<&str>,
    ) -> Option<String> {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let clean_sid = session_id.map(str::trim).filter(|s| !s.is_empty());
        let slash_cmd = raw_user_prompt.and_then(classify_session_slash_cmd);

        if let Some(cmd_kind) = slash_cmd {
            let mut kill_sub_target: Option<TargetKey> = None;
            let mut updated_snap: Option<PairBinding> = None;
            {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(b) = inner.state.bindings.get_mut(local) {
                    b.full_spec_injected_epoch = 0;
                    if cmd_kind == SessionSlashKind::Reset {
                        b.injected_session_id = None;
                        b.context_synced = false;
                        b.last_synced_main_turn = 0;
                        b.consecutive_failures = 0;
                        b.total_usage.context_used = 0;
                        b.pending_rollback_notices.clear();
                        b.review_round = 0;
                        b.review_base_ref = None;
                        b.review_handoff_turn = None;
                        kill_sub_target = b.sub_addr.take().and_then(|s| parse_sub_target(&s));
                        b.status = PairStatus::Ready;
                        b.active_dispatch_id = None;
                        b.updated_ms = now_ms();
                        updated_snap = Some(b.clone());
                    }
                    self.persist_state_locked(&inner.state);
                }
            }
            if let Some(snap) = updated_snap {
                sync_main_labels(core, local, Some(&snap));
                self.notify_change(core);
            }
            if let Some(tk) = kill_sub_target {
                spawn_kill_sub_target(core, tk);
            }
            return None;
        }

        // Probe sibling-session workspace contention BEFORE taking `inner`
        // (never lock `inner` while holding `core.lock()`).
        let workspace_notice = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.bindings.get(local).map(|b| (b.sub_addr.clone(), b.cwd.clone()))
        }
        .and_then(|(sub, cwd)| detect_workspace_conflicts(core, main_addr, sub.as_deref(), &cwd));
        let mut kill_stale_sub: Option<TargetKey> = None;
        let mut updated_labels: Option<PairBinding> = None;
        let out = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner.state.pending_unbind_notices.remove(local) {
                self.persist_state_locked(&inner.state);
                return Some(build_unbound_pair_notice());
            }
            let b = inner.state.bindings.get_mut(local)?;
            let sid_changed =
                matches!((b.injected_session_id.as_deref(), clean_sid), (Some(prev), Some(cur)) if prev != cur);
            if sid_changed {
                // Main CLI/ACP started a brand-new conversation (`/clear` or fresh session):
                // reset stale sub-agent context so old task state does not bleed across topics.
                b.full_spec_injected_epoch = 0;
                b.context_synced = false;
                b.last_synced_main_turn = 0;
                b.consecutive_failures = 0;
                b.pending_rollback_notices.clear();
                b.review_round = 0;
                b.review_base_ref = None;
                b.review_handoff_turn = None;
                kill_stale_sub = b.sub_addr.take().and_then(|s| parse_sub_target(&s));
                if kill_stale_sub.is_some() {
                    b.status = PairStatus::Ready;
                    b.active_dispatch_id = None;
                    b.updated_ms = now_ms();
                    updated_labels = Some(b.clone());
                }
            }

            let text = if b.full_spec_injected_epoch < b.binding_epoch {
                b.full_spec_injected_epoch = b.binding_epoch;
                if let Some(sid) = clean_sid {
                    b.injected_session_id = Some(sid.to_string());
                }
                let snap = b.clone();
                self.persist_state_locked(&inner.state);
                build_full_pair_context(&snap, is_acp, workspace_notice.as_deref())
            } else {
                let mut need_persist = sid_changed;
                if b.injected_session_id.is_none()
                    && let Some(sid) = clean_sid
                {
                    b.injected_session_id = Some(sid.to_string());
                    need_persist = true;
                }
                let anchor = build_micro_pair_anchor(b, is_acp, workspace_notice.as_deref());
                if need_persist {
                    self.persist_state_locked(&inner.state);
                }
                anchor
            };
            Some(text)
        };

        if let Some(snap) = updated_labels {
            sync_main_labels(core, local, Some(&snap));
            self.notify_change(core);
        }
        if let Some(tk) = kill_stale_sub {
            spawn_kill_sub_target(core, tk);
        }
        out
    }

    /// Pair context for `PreInvocation` hooks that fire on every tool step / background wakeup inside
    /// one user turn (Antigravity `agy`): deduplicates per session/turn/prompt so `<h2-pair>` is
    /// injected once per real turn advance, while slash commands, pending unbinds, binding changes
    /// or urgent state (blocked / circuit breaker) still re-inject immediately.
    pub async fn take_pre_invocation_context(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        session_id: Option<&str>,
        session_turn: Option<u64>,
        user_prompt: Option<&str>,
    ) -> Option<String> {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let clean_sid = session_id.map(str::trim).filter(|s| !s.is_empty());
        let clean_prompt = user_prompt.map(str::trim).filter(|s| !s.is_empty());
        let slash_or_unbind = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            clean_prompt.and_then(classify_session_slash_cmd).is_some()
                || inner.state.pending_unbind_notices.contains(local)
        };
        if slash_or_unbind {
            self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).remove(local);
            return self.take_turn_context(core, main_addr, session_id, false, user_prompt).await;
        }
        let (cur_epoch, urgent, needs_full) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.bindings.get(local).map_or((0, (false, false), false), |b| {
                (
                    b.binding_epoch,
                    (b.status == PairStatus::Blocked, b.consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT),
                    b.full_spec_injected_epoch < b.binding_epoch,
                )
            })
        };
        let prev = self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).get(local).cloned();
        if let Some(ref prev) = prev
            && !needs_full
            && prev.session_id.as_deref() == clean_sid
            && prev.binding_epoch == cur_epoch
            && prev.urgent_flags == urgent
        {
            let turn_advanced = match (prev.session_turn, session_turn) {
                (Some(ps), Some(cs)) => cs > ps,
                _ => false,
            };
            if !turn_advanced && (clean_prompt.is_none() || prev.prompt.as_deref() == clean_prompt) {
                return None;
            }
        }
        let prev_prompt = prev.clone().and_then(|p| p.prompt);
        let out = self.take_turn_context(core, main_addr, session_id, false, user_prompt).await;
        if out.is_some() {
            let mut map = self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner());
            map.insert(
                local.to_string(),
                PreInvDedup {
                    session_id: clean_sid.map(str::to_string),
                    session_turn,
                    prompt: clean_prompt.map(str::to_string).or(prev_prompt),
                    binding_epoch: cur_epoch,
                    urgent_flags: urgent,
                },
            );
        }
        out
    }
}

fn spawn_kill_sub_target(core: &Arc<Core>, target: TargetKey) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let core = core.clone();
        handle.spawn(async move {
            terminate_sub_targets(&core, &[target], true).await;
        });
    }
}

fn current_target_turn(core: &Core, main_addr: &str) -> u64 {
    let st = core.lock();
    match TargetKey::parse(main_addr) {
        Some(TargetKey::Agent(id)) => st.reg.agents.get(&id).map_or(0, |a| a.turn),
        Some(TargetKey::Terminal(id)) => st.pty_reg.terminals.get(&id).map_or(0, |t| t.turn),
        None => 0,
    }
}

/// Normalizes a persisted sub-agent spec: clamps reviewer `max_rounds` into `1..=5`.
fn normalize_sub_spec(spec: &mut PairSubSpec) {
    if let Some(rev) = spec.reviewer.as_mut() {
        rev.clamp_rounds();
    }
}

fn validate_sub_spec(spec: &PairSubSpec) -> Result<(), RpcError> {
    if spec.agent.trim().is_empty() && (spec.kind != PairSubKind::Cli || spec.argv.is_empty()) {
        return Err(RpcError::invalid_params(
            "pair sub-agent requires `agent` (ACP preset), or `argv` when kind is `cli`",
        ));
    }
    if let Some(rev) = spec.active_reviewer()
        && rev.agent.trim().is_empty()
        && (rev.kind != PairSubKind::Cli || rev.argv.is_empty())
    {
        return Err(RpcError::invalid_params(
            "pair reviewer requires `agent` (ACP preset), or `argv` when reviewer kind is `cli`",
        ));
    }
    Ok(())
}

/// Merges `PairBindParams`' reviewer fields into `spec.reviewer` (full `reviewer` object wins,
/// then `--reviewer <AGENT>` shorthand enables with that agent, then individual `reviewer_*`
/// fields mutate the existing reviewer; `reviewer_enabled == Some(false)` removes it entirely).
pub(crate) fn apply_bind_reviewer_params(p: &PairBindParams, spec: &mut PairSubSpec) {
    if let Some(mut rev) = p.reviewer.clone() {
        rev.clamp_rounds();
        spec.reviewer = rev.enabled.then_some(rev);
        return;
    }
    if p.reviewer_enabled == Some(false) {
        spec.reviewer = None;
        return;
    }
    let has_fields = p.reviewer_agent.is_some()
        || p.reviewer_kind.is_some()
        || p.reviewer_argv.is_some()
        || p.reviewer_model.is_some()
        || p.reviewer_effort.is_some()
        || p.reviewer_fast.is_some()
        || p.reviewer_max_rounds.is_some();
    if !has_fields {
        return; // `--reviewer-enabled true` alone mutates nothing.
    }
    let mut rev = spec.reviewer.clone().unwrap_or_else(|| PairReviewerSpec::with_agent(String::new()));
    rev.enabled = true;
    if let Some(a) = p.reviewer_agent.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && rev.agent != a
    {
        rev.agent = a.to_string();
        if p.reviewer_model.is_none() {
            rev.model = None;
        }
        if p.reviewer_effort.is_none() {
            rev.effort = None;
        }
        if p.reviewer_fast.is_none() {
            rev.fast = None;
        }
    }
    if let Some(k) = p.reviewer_kind {
        rev.kind = k;
    }
    if let Some(argv) = p.reviewer_argv.clone() {
        rev.argv = argv.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    }
    if let Some(m) = p.reviewer_model.as_deref() {
        let t = m.trim().to_string();
        rev.model = (!t.is_empty()).then_some(t);
    }
    if let Some(e) = p.reviewer_effort.as_deref() {
        let t = e.trim().to_string();
        rev.effort = (!t.is_empty()).then_some(t);
    }
    if let Some(f) = p.reviewer_fast {
        rev.fast = Some(f);
    }
    if let Some(r) = p.reviewer_max_rounds {
        rev.max_rounds = r;
    }
    rev.clamp_rounds();
    spec.reviewer = Some(rev);
}

fn resolve_main_target(
    core: &Core,
    explicit_main: Option<&str>,
    caller: Option<&str>,
    require_live: bool,
) -> Result<(String, String), RpcError> {
    resolve_main_target_checked(core, explicit_main, caller, require_live, false)
}

fn resolve_main_target_checked(
    core: &Core,
    explicit_main: Option<&str>,
    caller: Option<&str>,
    require_live: bool,
    require_pair_capable: bool,
) -> Result<(String, String), RpcError> {
    let raw = explicit_main
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| caller.map(str::trim).filter(|s| !s.is_empty()))
        .ok_or_else(|| {
            RpcError::invalid_params("give --main <t*|a*|name>, or run inside a herdr2 agent/terminal session")
        })?;
    let local = crate::addr::local(raw, &core.info.id, &core.info.name)?;
    let st = core.lock();
    if let Ok(id) = st.reg.resolve(local) {
        let a = &st.reg.agents[&id];
        if is_pair_child_label(&a.labels) {
            return Err(RpcError::invalid_params(format!(
                "{} is already a paired sub-agent and cannot act as a main agent",
                a.address
            )));
        }
        if require_pair_capable {
            if a.labels.contains_key("drove.worker") {
                return Err(RpcError::invalid_params(format!(
                    "{} is a Drove worker and cannot bind a paired sub-agent",
                    a.address
                )));
            }
            if a.lineage.as_ref().is_some_and(|l| l.kind == crate::handoff::LineageKind::SideChat) {
                return Err(RpcError::invalid_params(format!(
                    "{} is a read-only Side Chat session and cannot bind a paired sub-agent",
                    a.address
                )));
            }
        }
        if require_live && !a.is_live() {
            return Err(RpcError::new(
                "finished",
                format!("main agent {} is not live", a.address),
                "bind a live agent or terminal",
            ));
        }
        return Ok((a.address.clone(), a.cwd.clone()));
    }
    if let Ok(id) = st.pty_reg.resolve(local) {
        let t = &st.pty_reg.terminals[&id];
        if is_pair_child_label(&t.labels) {
            return Err(RpcError::invalid_params(format!(
                "{} is already a paired sub-agent and cannot act as a main agent",
                t.address
            )));
        }
        if require_live && !t.is_live() {
            return Err(RpcError::new(
                "finished",
                format!("main terminal {} is not live", t.address),
                "bind a live agent or terminal",
            ));
        }
        if require_pair_capable {
            if t.lineage.as_ref().is_some_and(|l| l.kind == crate::handoff::LineageKind::SideChat) {
                return Err(RpcError::invalid_params(format!(
                    "{} is a read-only Side Chat session and cannot bind a paired sub-agent",
                    t.address
                )));
            }
            let cli_kind = crate::pty_adapters::detect_terminal_pair_cli_kind(&st, id);
            if !cli_kind.supports_pair() {
                return Err(RpcError::new(
                    "unsupported",
                    format!(
                        "terminal {} runs an unsupported CLI for Pair Mode (supported CLIs: claude, codex, agy, zcode, dsh-tui; or use an ACP session)",
                        t.address
                    ),
                    "start Claude Code, Codex, Antigravity (agy), ZCode, or DeepSeek Harness (dsh-tui) in the terminal, or use an ACP agent",
                ));
            }
        }
        let cwd = t
            .foreground
            .as_ref()
            .map(|f| f.cwd.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| t.last_cwd.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or(t.cwd.as_str())
            .to_string();
        return Ok((t.address.clone(), cwd));
    }
    Err(RpcError::new("not_found", format!("unknown main agent or terminal {raw:?}"), "see `h2 ls`"))
}

fn enrich_binding(core: &Core, binding: PairBinding) -> PairBindingView {
    live_status::enrich_binding(core, binding)
}

/// Mirrors concise pair metadata onto the main agent/terminal's `labels` so `herdr-app`
/// updates pane headers and sidebar badges reactively over existing `events.subscribe`.
fn sync_main_labels(core: &Core, main_addr: &str, binding: Option<&PairBinding>) {
    let Some(target) = TargetKey::parse(main_addr) else {
        return;
    };
    let mut updates: Vec<(String, Option<String>)> = Vec::new();
    match binding {
        Some(b) => {
            updates.push(("pair.agent".into(), Some(b.spec.agent.clone())));
            updates.push(("pair.kind".into(), Some(b.spec.kind.as_str().to_string())));
            updates.push(("pair.model".into(), b.spec.model.clone()));
            updates.push(("pair.effort".into(), b.spec.effort.clone()));
            updates.push(("pair.fast".into(), b.spec.fast.filter(|&f| f).map(|_| "true".into())));
            updates.push(("pair.sub".into(), b.sub_addr.clone()));
            updates.push(("pair.status".into(), Some(b.status.as_str().to_string())));
            match b.spec.active_reviewer() {
                Some(rev) => {
                    updates.push(("pair.reviewer.agent".into(), Some(rev.agent.clone())));
                    updates.push(("pair.reviewer.kind".into(), Some(rev.kind.as_str().to_string())));
                    updates.push(("pair.reviewer.model".into(), rev.model.clone()));
                    updates.push(("pair.reviewer.max_rounds".into(), Some(rev.max_rounds.to_string())));
                }
                None => {
                    updates.push(("pair.reviewer.agent".into(), None));
                    updates.push(("pair.reviewer.kind".into(), None));
                    updates.push(("pair.reviewer.model".into(), None));
                    updates.push(("pair.reviewer.max_rounds".into(), None));
                }
            }
            updates.push(("pair.reviewer".into(), b.reviewer_addr.clone()));
            if let Some(last) = b.history.last() {
                updates.push(("pair.last_dispatch".into(), Some(last.id.clone())));
                updates.push(("pair.last_files".into(), Some(last.files.len().to_string())));
            } else {
                updates.push(("pair.last_dispatch".into(), None));
                updates.push(("pair.last_files".into(), None));
            }
        }
        None => {
            for &k in PAIR_LABEL_KEYS {
                updates.push((k.into(), None));
            }
        }
    }

    let mut st = core.lock();
    match target {
        TargetKey::Agent(id) => {
            let Some(was) = st.reg.agents.get(&id).cloned() else {
                return;
            };
            if let Some(a) = st.reg.agents.get_mut(&id) {
                for (k, v) in updates {
                    match v {
                        Some(val) if !val.is_empty() => {
                            a.labels.insert(k, val);
                        }
                        _ => {
                            a.labels.remove(&k);
                        }
                    }
                }
                let labels = serde_json::to_value(&a.labels).unwrap_or_default();
                core.save(&st);
                core.emit_from(&mut st, "labels", id, json!({ "labels": labels }), Some(&was));
            }
        }
        TargetKey::Terminal(id) => {
            let Some(was) = st.pty_reg.terminals.get(&id).cloned() else {
                return;
            };
            if let Some(t) = st.pty_reg.terminals.get_mut(&id) {
                for (k, v) in updates {
                    match v {
                        Some(val) if !val.is_empty() => {
                            t.labels.insert(k, val);
                        }
                        _ => {
                            t.labels.remove(&k);
                        }
                    }
                }
                let labels = serde_json::to_value(&t.labels).unwrap_or_default();
                core.save_pty(&st);
                core.emit_pty_from(&mut st, "labels", id, json!({ "labels": labels }), Some(&was));
            }
        }
    }
}

fn pair_checkpoint_ref(session_slug: &str, main_addr: &str, dispatch_id: &str, phase: &str) -> String {
    format!(
        "refs/herdr2/pair/{}/{}/{}-{}",
        checkpoint::slug_segment(session_slug),
        checkpoint::slug_segment(main_addr),
        checkpoint::slug_segment(dispatch_id),
        phase
    )
}

enum CliReadyOutcome {
    Ready,
    StartupDialog(String),
    Failed(String),
}

fn infer_cli_use_quiet(core: &Core, sub_tid: u32, custom_argv: bool) -> bool {
    let st = core.lock();
    let Some(t) = st.pty_reg.terminals.get(&sub_tid) else {
        return custom_argv;
    };
    let cli_kind = crate::pty_adapters::PtyCliKind::detect(&t.argv);
    !matches!(
        cli_kind,
        crate::pty_adapters::PtyCliKind::Claude
            | crate::pty_adapters::PtyCliKind::Codex
            | crate::pty_adapters::PtyCliKind::Agy
    ) || custom_argv
}

fn visible_cli_screen_tail(st: &crate::runtime::State, sub_tid: u32, max_lines: usize) -> String {
    let Some(screen) = st.screens.get(&sub_tid) else {
        return String::new();
    };
    let text = crate::stitch::text(&screen.screen_rows());
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// Infers approve/cancel key tokens for interactive CLI startup dialogs (e.g. Claude Code's
/// folder trust check where `❯ No, exit` is focused above `Yes, I trust this folder`).
fn infer_startup_dialog_keys(visible_tail: &str) -> (Option<String>, Option<String>) {
    let mut selected_no = false;
    let mut selected_yes = false;
    let mut has_yes_option = false;
    for line in visible_tail.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        let is_selected = trimmed.starts_with('❯') || trimmed.starts_with('>');
        let is_no = lower.contains("no, exit");
        let is_yes = lower.contains("yes, i trust this folder")
            || lower.contains("yes, i accept")
            || lower.contains("yes, proceed");
        if is_yes {
            has_yes_option = true;
        }
        if is_selected && is_no {
            selected_no = true;
        } else if is_selected && is_yes {
            selected_yes = true;
        }
    }
    if selected_no && has_yes_option {
        (Some("down,enter".into()), Some("esc".into()))
    } else if selected_yes {
        (Some("enter".into()), Some("esc".into()))
    } else {
        (None, Some("esc".into()))
    }
}

/// Waits until a CLI sub-agent PTY is genuinely ready to accept a dispatch prompt.
/// If an interactive startup confirmation dialog (such as Claude Code's folder trust check)
/// settles on screen, immediately surfaces [`CliReadyOutcome::StartupDialog`] instead of
/// sending Enter into `No, exit` or hanging silently for minutes.
async fn wait_for_cli_dispatch_ready(core: &Arc<Core>, sub_tid: u32, use_quiet: bool) -> CliReadyOutcome {
    let started = Instant::now();
    let deadline = started + crate::templates::ready_timeout();
    let mut dialog_first_seen: Option<Instant> = None;

    loop {
        let (is_live, is_reported, last_out, tail, exit_code) = {
            let st = core.lock();
            let t = st.pty_reg.terminals.get(&sub_tid);
            let live = t.is_some_and(|t| t.is_live());
            let tail = if live {
                visible_cli_screen_tail(&st, sub_tid, 24)
            } else {
                core.screen_text(&st, sub_tid).unwrap_or_default()
            };
            (
                live,
                t.is_some_and(|t| t.reported),
                st.last_output.get(&sub_tid).copied(),
                tail,
                t.and_then(|t| t.exit_code),
            )
        };

        if !is_live {
            let excerpt = crate::ai::strip_tui_chrome_fallback(&tail, 6);
            let detail = if excerpt.trim().is_empty() {
                format!(
                    "CLI sub-agent {} exited before becoming ready (exit_code={:?})",
                    crate::terminals::address(sub_tid),
                    exit_code
                )
            } else {
                format!(
                    "CLI sub-agent {} exited before becoming ready (exit_code={:?}): {}",
                    crate::terminals::address(sub_tid),
                    exit_code,
                    excerpt.trim()
                )
            };
            return CliReadyOutcome::Failed(detail);
        }

        if crate::templates::is_pty_startup_dialog(&tail) {
            let first = *dialog_first_seen.get_or_insert_with(Instant::now);
            if first.elapsed() >= Duration::from_millis(350) {
                return CliReadyOutcome::StartupDialog(tail);
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
            continue;
        } else {
            dialog_first_seen = None;
        }

        let output_quiet = last_out.is_some_and(|t| t.elapsed() >= crate::pty_input::OUTPUT_SETTLE);
        let ready = if is_reported {
            last_out.is_none() || output_quiet
        } else if use_quiet {
            output_quiet
        } else {
            output_quiet && crate::templates::is_cli_prompt_ready(&tail)
        };
        if ready {
            return CliReadyOutcome::Ready;
        }

        if Instant::now() >= deadline {
            return CliReadyOutcome::Failed(format!(
                "CLI sub-agent {} did not become ready for initial dispatch; check `h2 read {}`",
                crate::terminals::address(sub_tid),
                crate::terminals::address(sub_tid)
            ));
        }

        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

fn dispatch_elapsed_ms(created_ms: u64, started_at: Instant, finished_ms: u64) -> u64 {
    if finished_ms >= created_ms { finished_ms - created_ms } else { started_at.elapsed().as_millis() as u64 }
}

pub(crate) struct DispatchFinalizeCtx {
    core: Arc<Core>,
    main_addr: String,
    sub_target: TargetKey,
    sub_addr: String,
    sub_agent_name: String,
    custom_argv: bool,
    cwd: String,
    session_slug: String,
    dispatch_id: String,
    task_title: String,
    task: String,
    files_hint: Vec<String>,
    verify_cmd: Option<String>,
    strict_files: bool,
    auto_fix: bool,
    acceptance: Option<String>,
    constraints: Option<String>,
    pre_ref: Option<String>,
    checkpoint_skipped: bool,
    pre_context_used: u64,
    after_turn: u64,
    stall_timeout_secs: f64,
    pub(crate) verify_timeout_secs: u64,
    created_ms: u64,
    started_at: Instant,
    /// Active reviewer spec snapshot (None = no review for this dispatch).
    reviewer: Option<PairReviewerSpec>,
    /// Latest prior review result on the binding (used for rework-round prompt context).
    prior_review: Option<PairReviewResult>,
    /// Review round state captured at dispatch start (0 = clean subtask).
    prev_review_round: u32,
    prev_review_base_ref: Option<String>,
    /// Main-session turn this dispatch belongs to (drives the review cycle reset/handoff logic).
    main_turn: u64,
    /// Per-dispatch review policy (`--review auto|force|skip`).
    review_mode: PairReviewMode,
    /// v2 Git isolation context: the sub-agent executed in this detached worktree and all
    /// verification/pinning happens there (None only for legacy in-flight dispatches).
    isolation: Option<isolation::IsolationCtx>,
}

async fn finalize_dispatch(
    mut ctx: DispatchFinalizeCtx,
    _guard: tokio::sync::OwnedMutexGuard<()>,
) -> Result<PairDispatchResult, RpcError> {
    let wait_res = wait_while_sub_working(&ctx).await;

    let is_timeout = !wait_res.ended && wait_res.reason == "timeout";
    if is_timeout {
        // Stage 1: graceful interrupt (`session/cancel` or Esc/Ctrl-C) so cooperative sub-agents stay warm.
        // Stage 2: if hung in an uncooperative subprocess (`StillWorking`), clear `b.sub_addr` FIRST
        //          (preventing `on_session_closed_collect` from mistaking timeout recycle for user unbind!)
        //          and then kill & sweep its process group so no runaway child mutates files post-checkpoint.
        let still_working = match ctx.sub_target {
            TargetKey::Agent(sub_id) => matches!(
                ctx.core.interrupt(sub_id, Duration::from_millis(1500)).await,
                Ok((crate::input::Interrupted::StillWorking, _)) | Err(_)
            ),
            TargetKey::Terminal(sub_tid) => matches!(
                ctx.core.pty_interrupt(sub_tid, Duration::from_millis(1500)).await,
                Ok((crate::pty_input::Interrupted::StillWorking, _)) | Err(_)
            ),
        };
        if still_working {
            {
                let mut inner = ctx.core.pair.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(b) = inner.state.bindings.get_mut(&ctx.main_addr)
                    && b.sub_addr.as_deref() == Some(ctx.sub_addr.as_str())
                {
                    b.sub_addr = None;
                    b.context_synced = false;
                    b.last_synced_main_turn = 0;
                    ctx.core.pair.persist_state_locked(&inner.state);
                }
            }
            terminate_sub_targets(&ctx.core, &[ctx.sub_target], true).await;
        }
    }

    let (
        sub_reply_raw,
        mut pending_permission,
        mut pending_question,
        mut sub_live,
        mut post_ctx_usage,
        mut turn_outcome,
        mut turn_entries,
    ) = match ctx.sub_target {
        TargetKey::Agent(sub_id) => {
            let outcome = {
                let mut map = ctx.core.pair.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
                map.remove(&(sub_id, ctx.after_turn.saturating_add(1)))
                    .or_else(|| map.remove(&(sub_id, ctx.after_turn)))
                    .unwrap_or_default()
            };
            let st = ctx.core.lock();
            let tr = st.transcripts.get(&sub_id);
            let reply = tr.map(|t| t.render(None, true).0).unwrap_or_default();
            let turn_entries = tr.map(|t| t.entries().to_vec()).unwrap_or_default();
            let a = st.reg.agents.get(&sub_id);
            (
                reply,
                a.and_then(|a| a.pending_permission.clone()),
                a.and_then(|a| a.pending_question.clone()),
                a.is_some_and(is_acp_sub_healthy),
                a.and_then(|a| a.context_usage),
                outcome,
                turn_entries,
            )
        }
        TargetKey::Terminal(sub_tid) => extract_cli_sub_post_turn(&ctx, sub_tid, &wait_res, is_timeout).await,
    };
    let (mut sub_reply, _) = truncate_utf8(sub_reply_raw.trim(), MAX_SUB_REPLY_BYTES);

    let mut fix_usage = PairTokenUsage::default();
    let is_cancelled = !is_timeout && turn_outcome.cancelled;
    let mut is_blocked = !is_timeout
        && !is_cancelled
        && (wait_res.status.as_deref() == Some("blocked")
            || pending_permission.is_some()
            || pending_question.is_some());
    let is_error = !is_timeout
        && !is_cancelled
        && (wait_res.status.as_deref() == Some("error") || (!sub_live && wait_res.exit_code != Some(0)));

    // 1-round unambiguous-question auto-reply: when the sub blocks on a question the task spec can
    // answer confidently, clear it, reply once, keep waiting, and refresh the post-turn state once.
    if is_blocked
        && !is_timeout
        && !is_cancelled
        && !is_error
        && sub_live
        && pending_permission.is_none()
        && let Some(q) = pending_question.clone()
        && let Some(ans) = draft_unambiguous_question_answer(
            &ctx.core.ai,
            &ctx.task,
            ctx.acceptance.as_deref(),
            ctx.constraints.as_deref(),
            &q,
        )
        .await
    {
        match ctx.sub_target {
            TargetKey::Agent(id) => {
                if let Some(a) = ctx.core.lock().reg.agents.get_mut(&id) {
                    a.pending_question = None;
                }
            }
            TargetKey::Terminal(tid) => {
                if let Some(t) = ctx.core.lock().pty_reg.terminals.get_mut(&tid) {
                    t.pending_question = None;
                }
            }
        }
        let answer_text = format!("[Pair answer] {ans}");
        let sent = match ctx.sub_target {
            TargetKey::Agent(id) => {
                ctx.core.send(id, &answer_text, false, None, Some(&ctx.main_addr)).await.ok().map(|s| s.after_turn)
            }
            TargetKey::Terminal(tid) => ctx.core.pty_send(tid, &answer_text, false, None).await.ok().map(|s| s.turn),
        };
        if let Some(new_after_turn) = sent {
            ctx.after_turn = new_after_turn;
            let _ = wait_while_sub_working(&ctx).await;
            let fresh_wait = ctx.core.wait_result(ctx.sub_target, true, "status", None);
            match ctx.sub_target {
                TargetKey::Agent(sub_id) => {
                    let outcome = {
                        let mut map = ctx.core.pair.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
                        map.remove(&(sub_id, ctx.after_turn.saturating_add(1)))
                            .or_else(|| map.remove(&(sub_id, ctx.after_turn)))
                            .unwrap_or_default()
                    };
                    fix_usage.accumulate(&outcome.usage);
                    if let Some(sr) = outcome.summary_reply.clone() {
                        let sr = sr.trim();
                        if !sr.is_empty() {
                            sub_reply =
                                truncate_utf8(format!("{}\n\n{}", sub_reply.trim(), sr).trim(), MAX_SUB_REPLY_BYTES).0;
                        }
                    }
                    turn_outcome = outcome;
                    let st = ctx.core.lock();
                    if let Some(tr) = st.transcripts.get(&sub_id) {
                        turn_entries.extend(tr.entries().iter().cloned());
                    }
                    let a = st.reg.agents.get(&sub_id);
                    pending_permission = a.and_then(|a| a.pending_permission.clone());
                    pending_question = a.and_then(|a| a.pending_question.clone());
                    sub_live = a.is_some_and(is_acp_sub_healthy);
                    post_ctx_usage = a.and_then(|a| a.context_usage);
                }
                TargetKey::Terminal(sub_tid) => {
                    let (r2, p2, q2, live2, u2, o2, e2) =
                        extract_cli_sub_post_turn(&ctx, sub_tid, &fresh_wait, is_timeout).await;
                    if !r2.trim().is_empty() {
                        sub_reply =
                            truncate_utf8(format!("{}\n\n{}", sub_reply.trim(), r2.trim()).trim(), MAX_SUB_REPLY_BYTES)
                                .0;
                    }
                    pending_permission = p2;
                    pending_question = q2;
                    sub_live = live2;
                    post_ctx_usage = u2;
                    fix_usage.accumulate(&o2.usage);
                    turn_outcome = o2;
                    turn_entries.extend(e2);
                }
            }
            is_blocked = pending_permission.is_some() || pending_question.is_some();
        }
    }

    // Capture post-dispatch checkpoint & diff (even on timeout/cancelled/error if pre_ref exists, so main can inspect/rollback).
    let mut post_ref: Option<String> = None;
    let mut files: Vec<CheckpointFileStat> = Vec::new();
    let mut raw_local_patch = String::new();
    let mut diff_excerpt = String::new();
    let mut diff_truncated = false;
    if let Some(ref pre) = ctx.pre_ref
        && let Some((post, fl, raw_patch, excerpt, trunc)) = capture_post_checkpoint(&ctx, pre).await
    {
        post_ref = Some(post);
        files = fl;
        raw_local_patch = raw_patch;
        diff_excerpt = excerpt;
        diff_truncated = trunc;
    }

    let mut unhinted_files = compute_unhinted_files(&files, &ctx.files_hint);
    let mut reverted_unhinted_files: Vec<String> = Vec::new();

    // v2: pin the single candidate from the full isolated tree BEFORE independent verification,
    // so the reviewed and merged artifact is exactly what the sub-agent produced. `None` means
    // the worktree matches its base (no local change this round).
    let mut pinned: Option<crate::worktree::Candidate> = None;
    if let Some(ref iso) = ctx.isolation {
        pinned = crate::worktree::pin_candidate(&iso.worktree_dir, &iso.base_commit, &iso.target_branch)
            .map_err(|e| RpcError::internal(format!("failed pinning isolated worktree: {e}")))?;
        isolation::filter_scope(&ctx, iso, &mut pinned, &mut reverted_unhinted_files)?;
        files = pinned.as_ref().map(isolation::candidate_file_stats).unwrap_or_default();
        unhinted_files = compute_unhinted_files(&files, &ctx.files_hint);
    }
    // Run optional independent verification when the turn completed without block/timeout/cancelled/error:
    // revert collateral files (legacy shared-owner mode only), then allow ONE auto-fix retry round.
    // Core always executes the verify command itself — a sub-agent transcript run is never trusted
    // as a substitute. v2 runs the verify command INSIDE the isolated worker worktree.
    let exec_cwd = ctx.isolation.as_ref().map(|i| i.exec_cwd_string()).unwrap_or_else(|| ctx.cwd.clone());
    let verify = if !is_blocked && !is_timeout && !is_error && !is_cancelled {
        if let Some(cmd) = ctx.verify_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if ctx.isolation.is_none() {
                revert_collateral(
                    &ctx,
                    &mut post_ref,
                    &mut files,
                    &mut raw_local_patch,
                    &mut diff_excerpt,
                    &mut diff_truncated,
                    &mut unhinted_files,
                    &mut reverted_unhinted_files,
                )
                .await;
            }
            let mut v = run_verify_command_with_timeout(&exec_cwd, cmd, ctx.verify_timeout_secs).await;
            if !v.ok {
                v.digest = distill_verify_failure(&ctx.core.ai, cmd, &v.output).await;
                if ctx.auto_fix
                    && sub_live
                    && should_auto_retry_verify(&v)
                    && let Some(new_after_turn) = send_self_fix_prompt(&ctx, cmd, &v).await
                {
                    ctx.after_turn = new_after_turn;
                    let _ = wait_while_sub_working(&ctx).await;
                    merge_fix_reply_and_usage(&ctx, &mut sub_reply, &mut fix_usage, &mut sub_live, &mut turn_entries)
                        .await;
                    // v2 repairs land in the SAME pending worktree: repin the candidate after
                    // the fix so review/merge see the repaired tree.
                    if let Some(ref iso) = ctx.isolation {
                        if let Some(old) = pinned.take() {
                            let _ = crate::worktree::drop_candidate_ref(&iso.repo_root, &old);
                        }
                        pinned =
                            crate::worktree::pin_candidate(&iso.worktree_dir, &iso.base_commit, &iso.target_branch)
                                .map_err(|e| RpcError::internal(format!("failed repinning isolated worktree: {e}")))?;
                        isolation::filter_scope(&ctx, iso, &mut pinned, &mut reverted_unhinted_files)?;
                        files = pinned.as_ref().map(isolation::candidate_file_stats).unwrap_or_default();
                        unhinted_files = compute_unhinted_files(&files, &ctx.files_hint);
                    } else if let Some(ref pre) = ctx.pre_ref
                        && let Some((post, fl, raw_patch, excerpt, trunc)) = capture_post_checkpoint(&ctx, pre).await
                    {
                        post_ref = Some(post);
                        files = fl;
                        raw_local_patch = raw_patch;
                        diff_excerpt = excerpt;
                        diff_truncated = trunc;
                        unhinted_files = compute_unhinted_files(&files, &ctx.files_hint);
                    }
                    if ctx.isolation.is_none() {
                        revert_collateral(
                            &ctx,
                            &mut post_ref,
                            &mut files,
                            &mut raw_local_patch,
                            &mut diff_excerpt,
                            &mut diff_truncated,
                            &mut unhinted_files,
                            &mut reverted_unhinted_files,
                        )
                        .await;
                    }
                    let mut v2 = run_verify_command_with_timeout(&exec_cwd, cmd, ctx.verify_timeout_secs).await;
                    v2.auto_retried = true;
                    if !v2.ok {
                        v2.digest = distill_verify_failure(&ctx.core.ai, cmd, &v2.output).await;
                    }
                    v = v2;
                }
            }
            Some(v)
        } else {
            None
        }
    } else {
        None
    };

    // Strip `<pair-result>` completion receipt (if emitted) and reconcile unified per-round `.patch` file.
    let (cleaned_reply, mut sub_receipt) = patch_file::extract_and_strip_sub_receipt(&sub_reply);
    sub_reply = cleaned_reply;
    // In case an auto-fix turn appended a second `<pair-result>`, strip and merge it too.
    if sub_reply.contains("<pair-result>") {
        let (cleaned2, rec2) = patch_file::extract_and_strip_sub_receipt(&sub_reply);
        sub_reply = cleaned2;
        if let Some(r2) = rec2 {
            let mut merged = sub_receipt.unwrap_or_default();
            merged.changed |= r2.changed;
            for rp in r2.repos {
                if !merged.repos.contains(&rp) {
                    merged.repos.push(rp);
                }
            }
            for tg in r2.targets {
                if !merged.targets.contains(&tg) {
                    merged.targets.push(tg);
                }
            }
            sub_receipt = Some(merged);
        }
    }

    let patch_slot = patch_file::dispatch_patch_path(&ctx.dispatch_id);
    // v2 local Git: Core derives the unified patch from the pinned candidate's real Git diff —
    // a sub-authored `.patch` export is no longer required (no auto re-prompt/nudge).
    if let (Some(iso), Some(cand)) = (&ctx.isolation, &pinned) {
        let patch_text = crate::worktree::diff_patch(&iso.worktree_dir, cand, &[])
            .map_err(|e| RpcError::internal(format!("failed diffing pinned candidate: {e}")))?;
        let stats = diff_parse::parse_unified_diff_stats(&patch_text);
        for file in &mut files {
            if let Some(stat) = stats.iter().find(|s| s.path == file.path) {
                file.added = stat.added;
                file.deleted = stat.deleted;
                file.binary = stat.binary;
            }
        }
        std::fs::write(&patch_slot, patch_text)
            .map_err(|e| RpcError::internal(format!("failed writing candidate patch: {e}")))?;
    }
    let (mut sub_patch_raw, mut patch_truncated) = patch_file::read_patch_file_bounded_with_status(&patch_slot)
        .map(|(s, tr)| (Some(s), tr))
        .unwrap_or((None, false));
    let mut external_repos: Vec<String> = sub_receipt.as_ref().map(|r| r.repos.clone()).unwrap_or_default();
    let mut ai_targets: Vec<String> = Vec::new();
    let edit_tools = patch_file::detect_completed_edit_tool_calls(&turn_entries);
    let mut mutation_detected = sub_patch_raw.is_some()
        || pinned.is_some()
        || !files.is_empty()
        || sub_receipt.as_ref().is_some_and(|r| r.changed)
        || !edit_tools.is_empty();

    let verify_failed = verify.as_ref().is_some_and(|v| !v.ok);
    let mut drift = ctx.isolation.as_ref().and_then(|i| isolation::drift(i, pinned.as_ref()));
    let review_applicable = drift.is_none()
        && ctx.reviewer.is_some()
        && !is_blocked
        && !is_timeout
        && !is_cancelled
        && !is_error
        && !verify_failed;
    let review_skipped_reason: Option<String> = if !review_applicable {
        None
    } else {
        match ctx.review_mode {
            PairReviewMode::Skip => Some("skipped by --review skip".into()),
            PairReviewMode::Force => None,
            PairReviewMode::Auto => {
                if sub_patch_raw.is_some() || !files.is_empty() || !edit_tools.is_empty() {
                    None
                } else if let Some(ref rec) = sub_receipt {
                    if rec.changed { None } else { Some("sub-agent reported no code changes".into()) }
                } else if let Some((ai_rec, conf)) =
                    patch_file::detect_unreported_mutation_ai(&ctx.core.ai, &ctx.task, &sub_reply).await
                {
                    if ai_rec.changed && conf >= 0.70 {
                        mutation_detected = true;
                        for rp in ai_rec.repos {
                            if !external_repos.contains(&rp) {
                                external_repos.push(rp);
                            }
                        }
                        ai_targets = ai_rec.targets;
                        None
                    } else {
                        Some("no local or remote code changes detected".into())
                    }
                } else {
                    Some("no local file changes (pass --review force for remote edits)".into())
                }
            }
        }
    };

    // Sub-agent owns `.patch` generation (Core never fabricates `.patch`). If mutations occurred
    // and a review is active, nudge the sub-agent once in-session to export its `.patch`.
    if ctx.isolation.is_none()
        && review_applicable
        && review_skipped_reason.is_none()
        && mutation_detected
        && sub_patch_raw.is_none()
        && sub_live
    {
        let nudge = patch_file::build_missing_patch_nudge_prompt(&ctx.dispatch_id, &patch_slot);
        if let Some(new_turn) = verify::send_sub_followup_prompt(&ctx, &nudge).await {
            ctx.after_turn = new_turn;
            let _ = wait_while_sub_working(&ctx).await;
            let orig_reply = sub_reply.clone();
            merge_fix_reply_and_usage(&ctx, &mut sub_reply, &mut fix_usage, &mut sub_live, &mut turn_entries).await;
            if let (_, Some(nr)) = patch_file::extract_and_strip_sub_receipt(&sub_reply) {
                for rp in nr.repos {
                    if !external_repos.contains(&rp) {
                        external_repos.push(rp);
                    }
                }
                for tg in nr.targets {
                    if !ai_targets.contains(&tg) {
                        ai_targets.push(tg);
                    }
                }
            }
            sub_reply = orig_reply;
            (sub_patch_raw, patch_truncated) = patch_file::read_patch_file_bounded_with_status(&patch_slot)
                .map(|(s, tr)| (Some(s), tr))
                .unwrap_or((None, false));
        }
    }

    let supervisor_local_files = files.clone();
    let mut external_files: Vec<String> = Vec::new();
    let mut unreported_workspace_files: Vec<String> = Vec::new();
    let patch_file: Option<String> = if let Some(ref sub_patch) = sub_patch_raw {
        let (exc, tr) = build_review_diff_excerpt(sub_patch, MAX_DIFF_EXCERPT_BYTES);
        diff_excerpt = exc;
        diff_truncated = tr;
        if pinned.is_some() {
            // v2: the patch is the pinned candidate's Git diff; its paths are repo-relative and
            // local by definition (the worktree is the whole repository), so owner-FS
            // reconciliation is skipped and the candidate's file stats stay authoritative.
        } else {
            let stats = patch_file::parse_unified_diff_stats(sub_patch);
            let (loc, ext, unrep) =
                patch_file::reconcile_sub_patch_with_supervisor(&ctx.cwd, stats, &supervisor_local_files);
            files = loc;
            external_files = ext;
            unreported_workspace_files = unrep;
            unhinted_files = compute_unhinted_files(&files, &ctx.files_hint);
        }
        Some(patch_slot.display().to_string())
    } else {
        if mutation_detected {
            unreported_workspace_files = supervisor_local_files.iter().map(|f| f.path.clone()).collect();
        }
        None
    };
    if let Some(ref rec) = sub_receipt {
        for t in &rec.targets {
            if !files.iter().any(|f| &f.path == t) && !external_files.contains(t) {
                external_files.push(t.clone());
            }
        }
    }
    for t in ai_targets {
        if !files.iter().any(|f| &f.path == &t) && !external_files.contains(&t) {
            external_files.push(t);
        }
    }
    // Bind the sub-authored patch content hash now (after any auto-fix/nudge re-export) so
    // rollback can refuse a `.patch` that was replaced or truncated after this dispatch.
    let sub_patch_hash = sub_patch_raw.as_deref().map(|p| crate::drove::crypto::sha256_hex(p.as_bytes()));

    let review_eligible = review_applicable && review_skipped_reason.is_none();
    let mut review: Option<PairReviewResult> = None;
    let mut review_base_ref: Option<String> = None;
    if review_eligible && let Some(rev) = ctx.reviewer.clone() {
        ctx.core.pair.update_binding_state(&ctx.core, &ctx.main_addr, |b| {
            b.status = PairStatus::Reviewing;
            b.updated_ms = now_ms();
        });
        let round = ctx.prev_review_round.saturating_add(1).clamp(1, rev.max_rounds);
        review_base_ref = ctx
            .prev_review_base_ref
            .clone()
            .or_else(|| ctx.isolation.as_ref().map(|i| i.base_commit.clone()))
            .or_else(|| ctx.pre_ref.clone());
        let review_diff_excerpt = if patch_file.is_some() { diff_excerpt.as_str() } else { "" };
        review = Some(
            reviewer::run_dispatch_review(
                &ctx,
                &rev,
                round,
                post_ref.as_deref(),
                &files,
                &external_repos,
                &external_files,
                &unreported_workspace_files,
                patch_file.as_deref(),
                patch_truncated,
                mutation_detected,
                review_diff_excerpt,
                verify.as_ref(),
                &sub_reply,
            )
            .await,
        );
    }
    if review.is_some() {
        drift = ctx.isolation.as_ref().and_then(|i| isolation::drift(i, pinned.as_ref()));
    }
    let status_str = if is_blocked {
        "blocked"
    } else if is_timeout {
        "timeout"
    } else if is_cancelled {
        "cancelled"
    } else if is_error {
        "error"
    } else if verify_failed {
        "verify_failed"
    } else if drift.is_some() {
        "workspace_changed"
    } else if review.as_ref().is_some_and(|r| r.verdict != "approved") {
        "changes_requested"
    } else if pinned.is_some() {
        // v2: an approved (or unreviewed) pinned candidate awaits explicit owner integration —
        // Core never merges automatically.
        "pending"
    } else {
        "done"
    };
    let recovery = if matches!(status_str, "timeout" | "error" | "verify_failed" | "cancelled")
        && let Some(iso) = &ctx.isolation
    {
        match crate::worktree::reuse::save(&iso.repo_root, &iso.worktree_dir, &iso.base_commit, &ctx.dispatch_id) {
            Ok(Some(name)) => format!(" Recovery: {name}"),
            Ok(None) => String::new(),
            Err(e) => format!(" Recovery snapshot failed: {e}"),
        }
    } else {
        String::new()
    };
    let next_pair_status = match status_str {
        "blocked" => PairStatus::Blocked,
        "error" => PairStatus::Error,
        _ => PairStatus::Ready,
    };

    // Assemble per-turn token usage telemetry (including any verify auto-fix round).
    let mut turn_usage = turn_outcome.usage;
    turn_usage.accumulate(&fix_usage);
    if let Some(post_ctx) = post_ctx_usage {
        turn_usage.context_used = post_ctx.used;
        turn_usage.context_size = post_ctx.size;
        turn_usage.delta_context_tokens = post_ctx.used.saturating_sub(ctx.pre_context_used);
    } else if turn_usage.context_used > 0 {
        turn_usage.delta_context_tokens = turn_usage.context_used.saturating_sub(ctx.pre_context_used);
    }
    let usage_opt = (!turn_usage.is_empty()).then_some(turn_usage.clone());

    let finished_ms = now_ms();
    let elapsed_ms = dispatch_elapsed_ms(ctx.created_ms, ctx.started_at, finished_ms);
    let mut consecutive_failures = 0u32;
    let mut evicted_refs = Vec::new();
    let mut final_summary = String::new();

    let summary_source = turn_outcome.summary_reply.clone().unwrap_or_else(|| sub_reply.clone());
    let summary_line = match compact_sub_summary(&ctx.core.ai, &summary_source, &files).await {
        Some(compact) => Some(compact),
        None => pick_meaningful_reply_line(&summary_source),
    };

    ctx.core.pair.update_binding_state(&ctx.core, &ctx.main_addr, |b| {
        b.status = next_pair_status;
        b.active_dispatch_id = None;
        b.total_dispatches = b.total_dispatches.saturating_add(1);
        if !turn_usage.is_empty() {
            b.total_usage.accumulate(&turn_usage);
        }
        match status_str {
            "done" | "pending" => b.consecutive_failures = 0,
            "verify_failed" | "timeout" | "error" => {
                b.consecutive_failures = b.consecutive_failures.saturating_add(1);
            }
            _ => {}
        }
        consecutive_failures = b.consecutive_failures;
        let breaker_tripped = consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT;
        final_summary = build_dispatch_summary(
            status_str,
            &files,
            &external_files,
            &unhinted_files,
            verify.as_ref(),
            breaker_tripped,
            summary_line.as_deref(),
            &reverted_unhinted_files,
        );
        final_summary.push_str(&recovery);
        if let Some(r) = review.as_ref() {
            b.last_review_main_turn = Some(ctx.main_turn);
            if let Some(u) = &r.usage {
                b.reviewer_total_usage.accumulate(u);
            }
            b.reviewer_last_active_ms = finished_ms;
            match r.verdict.as_str() {
                "approved" => {
                    b.review_round = 0;
                    b.review_base_ref = None;
                    b.review_handoff_turn = None;
                }
                "changes_requested" if r.round >= r.max_rounds => {
                    b.review_round = 0;
                    b.review_base_ref = None;
                    b.review_handoff_turn = Some(ctx.main_turn);
                }
                "changes_requested" => {
                    b.review_round = r.round;
                    b.review_base_ref = review_base_ref.clone();
                }
                _ => {
                    // Reviewer process failed: keep the sub-agent's valid work, respawn next review.
                    b.reviewer_addr = None;
                }
            }
            final_summary = format!("{}\n{}", final_summary, r.summary);
        }

        if !sub_live {
            b.sub_addr = None;
            b.context_synced = false;
            b.last_synced_main_turn = 0;
            b.pending_rollback_notices.clear();
        }
        if status_str == "error" {
            b.last_error = Some(final_summary.clone());
        } else {
            b.last_error = None;
        }
        if status_str=="pending" && let Some(c)=&pinned {
            final_summary.push_str(&format!("\nPending candidate {} for {}. Inspect with h2 pair diff, then choose merge, merged --commit <sha>, or reject.",c.commit,c.target_branch));
        }
        if let Some(reason) = &drift {
            final_summary = format!("workspace_changed: {reason}. Clean up or re-dispatch and verify again.");
        }
        let rec = PairDispatchRecord {
            id: ctx.dispatch_id.clone(),
            task_title: ctx.task_title.clone(),
            task: ctx.task.clone(),
            sub_addr: Some(ctx.sub_addr.clone()),
            pre_ref: ctx.pre_ref.clone(),
            post_ref: post_ref.clone(),
            files: files.clone(),
            patch_file: patch_file.clone(),
            patch_truncated,
            patch_hash: sub_patch_hash.clone(),
            external_repos: external_repos.clone(),
            external_files: external_files.clone(),
            unhinted_files: unhinted_files.clone(),
            reverted_unhinted_files: reverted_unhinted_files.clone(),
            verify: verify.clone(),
            review: review.clone(),
            review_skipped_reason: review_skipped_reason.clone(),
            usage: usage_opt.clone(),
            worktree: ctx.isolation.as_ref().map(|i| i.worktree_dir.to_string_lossy().into_owned()),
            candidate: pinned.clone(),
            landed: None,
            status: status_str.into(),
            summary: final_summary.clone(),
            created_ms: ctx.created_ms,
            elapsed_ms,
        };
        if let Some(existing) = b.history.iter_mut().rev().find(|r| r.id == ctx.dispatch_id) {
            *existing = rec;
        } else {
            b.history.push(rec);
            if b.history.len() > MAX_DISPATCH_HISTORY {
                let excess = b.history.len() - MAX_DISPATCH_HISTORY;
                for old in b.history.drain(..excess) {
                    collect_record_refs(&old, &mut evicted_refs);
                }
            }
        }
        // The active review cycle's base ref must outlive history eviction.
        if let Some(base) = b.review_base_ref.clone() {
            evicted_refs.retain(|r| r != &base);
        }
        b.last_active_ms = finished_ms;
        b.updated_ms = finished_ms;
    });

    let _ = std::fs::remove_file(patch_file::dispatch_ledger_path(&ctx.dispatch_id));
    if !evicted_refs.is_empty() {
        spawn_delete_pair_refs(ctx.cwd.clone(), evicted_refs);
    }

    // Keep the cwd even on cancellation. The next new task refreshes the checkout.
    let iso_dir_for_result: Option<String> =
        ctx.isolation.as_ref().map(|i| i.worktree_dir.to_string_lossy().into_owned());
    if let Some(ref iso) = ctx.isolation {
        let keep = matches!(
            status_str,
            "done" | "workspace_changed" | "pending" | "verify_failed" | "changes_requested" | "blocked"
        );
        if !keep && let Some(c) = &pinned {
            let _ = crate::worktree::drop_candidate_ref(&iso.repo_root, c);
        }
    }

    Ok(PairDispatchResult {
        dispatch_id: ctx.dispatch_id,
        main_addr: ctx.main_addr,
        sub_addr: ctx.sub_addr,
        status: status_str.into(),
        worktree: iso_dir_for_result,
        candidate: pinned,
        summary: final_summary,
        sub_reply,
        files,
        patch_file,
        patch_truncated,
        external_repos,
        external_files,
        unhinted_files,
        reverted_unhinted_files,
        diff_excerpt,
        diff_truncated,
        verify,
        review,
        usage: usage_opt,
        consecutive_failures,
        circuit_breaker_tripped: consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT,
        pre_ref: ctx.pre_ref,
        post_ref,
        checkpoint_skipped: ctx.checkpoint_skipped,
        pending_permission,
        pending_question,
        elapsed_ms,
        review_skipped_reason,
    })
}

fn collect_record_refs(rec: &PairDispatchRecord, out: &mut Vec<String>) {
    if let Some(r) = rec.landed.as_ref().and_then(crate::worktree::snapshot::receipt_ref) {
        out.push(r);
    }
    if let Some(ref r) = rec.pre_ref {
        out.push(r.clone());
    }
    if let Some(ref r) = rec.post_ref {
        out.push(r.clone());
    }
    patch_file::delete_dispatch_patch_files(std::slice::from_ref(&rec.id));
}

fn delete_binding_patch_files(b: &PairBinding) {
    let receipts =
        b.history.iter().filter_map(|r| r.landed.as_ref().and_then(crate::worktree::snapshot::receipt_ref)).collect();
    spawn_delete_pair_refs(b.cwd.clone(), receipts);
    let mut ids: Vec<String> = b.history.iter().map(|r| r.id.clone()).collect();
    if let Some(ref active) = b.active_dispatch_id {
        ids.push(active.clone());
    }
    patch_file::delete_dispatch_patch_files(&ids);
}

fn spawn_delete_pair_refs(cwd: String, refs: Vec<String>) {
    if refs.is_empty() {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(move || {
            if let Some(repo) = checkpoint::probe_repo(Path::new(&cwd)) {
                for name in &refs {
                    crate::worktree::snapshot::forget_receipt(&repo.toplevel, name);
                }
                let _ = checkpoint::delete_pair_ref_names(&repo, &refs);
            }
        });
    }
}

fn spawn_delete_all_pair_refs(cwd: String, session_slug: String, main_addr: String) {
    if cwd.trim().is_empty() {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(move || {
            if let Some(repo) = checkpoint::probe_repo(Path::new(&cwd)) {
                let _ = checkpoint::delete_all_pair_refs(&repo, &session_slug, &main_addr);
            }
        });
    }
}

fn is_trashed(labels: &BTreeMap<String, String>) -> bool {
    labels.get("herdr.trashed").is_some_and(|v| !v.trim().is_empty())
}

fn is_main_open(core: &Core, main_addr: &str) -> bool {
    let st = core.lock();
    match TargetKey::parse(main_addr) {
        Some(TargetKey::Agent(id)) => st.reg.agents.get(&id).is_some_and(|a| a.is_live() && !is_trashed(&a.labels)),
        Some(TargetKey::Terminal(id)) => {
            st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live() && !is_trashed(&t.labels))
        }
        None => false,
    }
}

fn parse_sub_target(raw: &str) -> Option<TargetKey> {
    let local = raw.trim().rsplit_once('/').map_or(raw.trim(), |(_, tail)| tail);
    TargetKey::parse(local)
}

fn is_acp_sub_healthy(a: &crate::agents::Agent) -> bool {
    a.is_live() && !a.program_lost() && a.check_program().is_ok()
}

fn is_pty_sub_healthy(t: &crate::terminals::Terminal, custom_argv: bool) -> bool {
    t.is_live()
        && !t.program_lost()
        && t.check_program().is_ok()
        && (custom_argv || !t.foreground.as_ref().is_some_and(crate::foreground::is_shell_root))
}

fn is_sub_target_live(st: &crate::runtime::State, target: TargetKey, custom_argv: bool) -> bool {
    match target {
        TargetKey::Agent(id) => st.reg.agents.get(&id).is_some_and(is_acp_sub_healthy),
        TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).is_some_and(|t| is_pty_sub_healthy(t, custom_argv)),
    }
}

async fn terminate_sub_targets(core: &Arc<Core>, targets: &[TargetKey], remove_unviewed_pty: bool) {
    let mut acp_ids = Vec::new();
    let mut pty_ids = Vec::new();
    let mut stale_dead_acp = Vec::new();
    let mut stale_dead_pty = Vec::new();
    {
        let mut st = core.lock();
        for &tk in targets {
            match tk {
                TargetKey::Agent(id) => {
                    if st.reg.agents.get(&id).is_some_and(|a| a.is_live() && a.pid.is_some()) {
                        st.killing.insert(id);
                        acp_ids.push(id);
                    } else if st.reg.agents.contains_key(&id) {
                        stale_dead_acp.push(id);
                    }
                }
                TargetKey::Terminal(id) => {
                    if st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live() && t.pid.is_some()) {
                        st.pty_killing.insert(id);
                        pty_ids.push(id);
                    } else if st.pty_reg.terminals.contains_key(&id) {
                        stale_dead_pty.push(id);
                    }
                }
            }
        }
        for id in stale_dead_acp {
            core.remove(&mut st, id);
        }
        if remove_unviewed_pty {
            for id in stale_dead_pty {
                if st.pty_reg.terminals.get(&id).is_some_and(|t| !t.keep) {
                    st.screens.remove(&id);
                    core.pty_remove(&mut st, id);
                }
            }
        }
    }
    if !acp_ids.is_empty() {
        core.kill(&acp_ids).await;
    }
    if !pty_ids.is_empty() {
        core.pty_kill(&pty_ids).await;
        if remove_unviewed_pty {
            let mut st = core.lock();
            for id in pty_ids {
                if st.pty_reg.terminals.get(&id).is_some_and(|t| !t.is_live() && !t.keep) {
                    st.screens.remove(&id);
                    core.pty_remove(&mut st, id);
                }
            }
        }
    }
}

fn collect_live_pair_sub_targets(
    st: &crate::runtime::State,
    main_local: &str,
    bound_sub: Option<&str>,
) -> Vec<TargetKey> {
    let mut out = Vec::new();
    if let Some(tk) = bound_sub.and_then(parse_sub_target) {
        let present = match tk {
            TargetKey::Agent(id) => st.reg.agents.get(&id).is_some_and(|a| a.is_live()),
            TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()),
        };
        if present {
            out.push(tk);
        }
    }
    for a in st.reg.agents.values() {
        if !a.is_live() {
            continue;
        }
        let is_pair_sub = is_pair_child_label(&a.labels);
        let main_matches = a.labels.get("pair.main").map(|m| m.rsplit_once('/').map_or(m.as_str(), |(_, tail)| tail))
            == Some(main_local);
        let tk = TargetKey::Agent(a.id());
        if is_pair_sub && main_matches && !out.contains(&tk) {
            out.push(tk);
        }
    }
    for t in st.pty_reg.terminals.values() {
        if !t.is_live() {
            continue;
        }
        let is_pair_sub = is_pair_child_label(&t.labels);
        let main_matches = t.labels.get("pair.main").map(|m| m.rsplit_once('/').map_or(m.as_str(), |(_, tail)| tail))
            == Some(main_local);
        let tk = TargetKey::Terminal(t.id());
        if is_pair_sub && main_matches && !out.contains(&tk) {
            out.push(tk);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infer_startup_dialog_keys_handles_claude_no_exit_and_yes_defaults() {
        let claude_no_first = "\
Quick safety check: Is this a project you created or one you trust?
❯ No, exit
  Yes, I trust this folder
Enter to confirm · Esc to cancel";
        assert_eq!(infer_startup_dialog_keys(claude_no_first), (Some("down,enter".into()), Some("esc".into())));

        let yes_first = "\
Quick safety check: Is this a project you created or one you trust?
❯ Yes, I trust this folder
  No, exit";
        assert_eq!(infer_startup_dialog_keys(yes_first), (Some("enter".into()), Some("esc".into())));

        let generic = "Some unknown startup prompt\nPress a key";
        assert_eq!(infer_startup_dialog_keys(generic), (None, Some("esc".into())));
    }

    #[test]
    fn build_dispatch_summary_formats_verify_exit_code_cleanly() {
        let failed = PairVerifyResult {
            cmd: "pytest".into(),
            exit_code: Some(1),
            ok: false,
            output: "AssertionError".into(),
            truncated: false,
            duration_ms: 42,
            auto_retried: false,
            skipped_duplicate: false,
            digest: None,
        };
        let summary = build_dispatch_summary(
            "verify_failed",
            &[],
            &[],
            &[],
            Some(&failed),
            false,
            Some("Final summary line\nDetails"),
            &[],
        );
        assert!(summary.contains("verify failed (exit 1)"), "summary: {summary}");
        assert!(!summary.contains("Some("), "must not leak Option Debug format: {summary}");
        assert!(summary.contains("Final summary line"), "summary: {summary}");

        let failed_none = PairVerifyResult { exit_code: None, ..failed };
        let summary_none =
            build_dispatch_summary("verify_failed", &[], &[], &[], Some(&failed_none), false, Some(""), &[]);
        assert!(summary_none.contains("verify failed"), "summary: {summary_none}");
        assert!(!summary_none.contains("None"), "summary: {summary_none}");
    }

    #[test]
    fn build_dispatch_summary_reports_autofix_and_reverts() {
        let passed = PairVerifyResult {
            cmd: "cargo test".into(),
            exit_code: Some(0),
            ok: true,
            output: String::new(),
            truncated: false,
            duration_ms: 0,
            auto_retried: false,
            skipped_duplicate: false,
            digest: None,
        };
        let summary = build_dispatch_summary("done", &[], &[], &[], Some(&passed), false, None, &[]);
        assert!(summary.contains("verify passed"), "summary: {summary}");
        assert!(!summary.contains("deduped"), "summary: {summary}");

        let fixed = PairVerifyResult { auto_retried: true, ..passed };
        let summary = build_dispatch_summary("done", &[], &[], &[], Some(&fixed), false, None, &[]);
        assert!(summary.contains("verify passed (after 1 auto-fix)"), "summary: {summary}");

        let reverted = vec!["vendor/x.js".to_string(), "node_modules/y.js".to_string()];
        let summary = build_dispatch_summary("done", &[], &[], &[], None, false, None, &reverted);
        assert!(summary.contains("reverted 2 collateral file(s)"), "summary: {summary}");
    }
}
