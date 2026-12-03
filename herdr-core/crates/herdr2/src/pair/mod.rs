//! Pair Mode runtime: 1-to-1 Master (`t*` or `a*`) <-> Sub-Agent (headless ACP `a*` by default,
//! or background PTY CLI `t*` when `spec.kind` is `cli`) collaboration.
//!
//! Provides lazy-spawned, warm-reused sub-agents with automatic Git Ref checkpoints,
//! optional first-turn distilled context sync, independent verify execution, incremental diff
//! extraction, one-click rollback, and reactive label mirroring onto the parent session.

pub mod store;
pub mod types;

use crate::api::run::{PairCliSpawnSpec, PairSpawnSpec, spawn_pair_agent, spawn_pair_cli_terminal};
use crate::checkpoint::{self, CheckpointFileStat};
use crate::paths::Paths;
use crate::permissions::{PublicPermission, PublicPermissionOption, PublicQuestion, PublicQuestionItem};
use crate::rpc::RpcError;
use crate::runtime::{Core, TargetKey, now_ms};
use crate::wait::{WaitResult, WaitSpec};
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
use types::*;

const VERIFY_TIMEOUT_SECS: u64 = 120;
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
];

struct PairInner {
    config: PairConfig,
    state: PairStateFile,
}

#[derive(Clone, Debug, Default)]
struct SubTurnOutcome {
    usage: PairTokenUsage,
    cancelled: bool,
    /// Preferred concise reply excerpt (e.g. final assistant block) for `summary`,
    /// avoiding intermediate tool-preface narration from earlier in the turn.
    summary_reply: Option<String>,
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
    pub async fn sweep_idle_sub_agents(&self, core: &Arc<Core>) -> Vec<String> {
        let now = now_ms();
        let candidates: Vec<(String, TargetKey, bool)> = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner
                .state
                .bindings
                .iter()
                .filter_map(|(main_addr, b)| {
                    if b.spec.idle_ttl_sec == 0 || b.status != PairStatus::Ready || b.active_dispatch_id.is_some() {
                        return None;
                    }
                    let last = b.last_active_ms.max(b.updated_ms).max(b.bound_ms);
                    if now.saturating_sub(last) < b.spec.idle_ttl_sec.saturating_mul(1000) {
                        return None;
                    }
                    let target = parse_sub_target(b.sub_addr.as_deref()?)?;
                    Some((main_addr.clone(), target, !b.spec.argv.is_empty()))
                })
                .collect()
        };
        if candidates.is_empty() {
            return Vec::new();
        }

        let eligible: Vec<(String, TargetKey)> = {
            let st = core.lock();
            candidates
                .into_iter()
                .filter_map(|(main_addr, target, custom_argv)| {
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
                    idle_ok.then_some((main_addr, target))
                })
                .collect()
        };
        if eligible.is_empty() {
            return Vec::new();
        }

        let mut hibernated = Vec::new();
        let mut kill_targets = Vec::new();
        for (main_addr, target) in eligible {
            let lock = self.dispatch_lock_for(&main_addr);
            let Ok(_guard) = lock.try_lock() else {
                continue;
            };
            let updated = {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let Some(b) = inner.state.bindings.get_mut(&main_addr) else {
                    continue;
                };
                if b.sub_addr.as_deref().and_then(parse_sub_target) != Some(target)
                    || b.status != PairStatus::Ready
                    || b.active_dispatch_id.is_some()
                {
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
                    if b.status == PairStatus::Dispatching {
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
                if !a.is_live() || !a.labels.get("pair.role").is_some_and(|v| v == "sub") {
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
                if !t.is_live() || !t.labels.get("pair.role").is_some_and(|v| v == "sub") {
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

    /// Keeps pair bindings consistent when a main session or paired sub-agent closes/trashes,
    /// returning `(acp_sub_ids, pty_sub_ids)` that should be terminated.
    ///
    /// When `explicit_user_close == false` (called from `notes.rs` on process exit/crash), an unexpected
    /// sub-agent exit preserves the `PairBinding` (clearing `sub_addr` so the next dispatch respawns cleanly)
    /// unless the sub-agent carries `herdr.trashed`. When `explicit_user_close == true` (called from
    /// `agent.kill/rm/trash` or `terminal.kill/rm/trash`), closing the bound sub-agent unbinds it cleanly.
    pub fn on_session_closed_collect(&self, core: &Core, address: &str, explicit_user_close: bool) -> (Vec<u32>, Vec<u32>) {
        let local = address.rsplit_once('/').map_or(address, |(_, tail)| tail);
        let mut bound_sub_addr: Option<String> = None;
        let mut sync_main_update: Option<(String, Option<PairBinding>)> = None;
        let mut unbound_from_sub = false;

        // Inspect agent/terminal metadata before taking `inner` lock (never lock `inner` while holding `core.lock()`).
        let (closed_target, sub_is_pair_role, sub_labeled_main, sub_is_trashed) = {
            let st = core.lock();
            match TargetKey::parse(local) {
                Some(TargetKey::Agent(sub_id)) => {
                    if let Some(a) = st.reg.agents.get(&sub_id) {
                        let is_role = a.labels.get("pair.role").is_some_and(|v| v == "sub");
                        let labeled_main = a
                            .labels
                            .get("pair.main")
                            .map(|m| m.rsplit_once('/').map_or(m.as_str(), |(_, tail)| tail).to_string());
                        (Some(TargetKey::Agent(sub_id)), is_role, labeled_main, is_trashed(&a.labels))
                    } else {
                        (None, false, None, false)
                    }
                }
                Some(TargetKey::Terminal(sub_tid)) => {
                    if let Some(t) = st.pty_reg.terminals.get(&sub_tid) {
                        let is_role = t.labels.get("pair.role").is_some_and(|v| v == "sub");
                        let labeled_main = t
                            .labels
                            .get("pair.main")
                            .map(|m| m.rsplit_once('/').map_or(m.as_str(), |(_, tail)| tail).to_string());
                        (Some(TargetKey::Terminal(sub_tid)), is_role, labeled_main, is_trashed(&t.labels))
                    } else {
                        (None, false, None, false)
                    }
                }
                None => (None, false, None, false),
            }
        };

        let mut gc_target: Option<(String, String)> = None;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let removed_notice = inner.state.pending_unbind_notices.remove(local);
            if let Some(removed) = inner.state.bindings.remove(local) {
                bound_sub_addr = removed.sub_addr;
                sync_main_update = Some((local.to_string(), None));
                gc_target = Some((removed.cwd, local.to_string()));
                self.persist_state_locked(&inner.state);
            } else {
                let matched_main = inner
                    .state
                    .bindings
                    .iter()
                    .find(|(_, b)| b.sub_addr.as_deref() == Some(local))
                    .map(|(main_addr, _)| main_addr.clone());
                if let Some(main_addr) = matched_main {
                    if explicit_user_close || sub_is_trashed {
                        if let Some(removed) = inner.state.bindings.remove(&main_addr) {
                            if removed.full_spec_injected_epoch > 0 {
                                inner.state.pending_unbind_notices.insert(main_addr.clone());
                            }
                            gc_target = Some((removed.cwd, main_addr.clone()));
                        }
                        self.persist_state_locked(&inner.state);
                        sync_main_update = Some((main_addr, None));
                        unbound_from_sub = true;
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
                } else {
                    if removed_notice {
                        self.persist_state_locked(&inner.state);
                    }
                    if sub_is_pair_role
                        && let Some(ref main_local) = sub_labeled_main
                        && !inner.state.bindings.contains_key(main_local)
                    {
                        sync_main_update = Some((main_local.clone(), None));
                    }
                }
            }
        }

        let (kill_acp_ids, kill_pty_ids) = {
            let mut st = core.lock();
            let mut targets = collect_live_pair_sub_targets(&st, local, bound_sub_addr.as_deref());
            if let Some(tk) = closed_target
                && (unbound_from_sub || (sub_is_pair_role && sub_is_trashed))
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
            if let Some(sub) = p.default_sub {
                validate_sub_spec(&sub)?;
                inner.config.default_sub = Some(sub);
            }
            if let Some(auto) = p.auto_bind_new_sessions {
                inner.config.auto_bind_new_sessions = auto;
            }
            if let Some(workspaces) = p.workspaces {
                for spec in workspaces.values() {
                    validate_sub_spec(spec)?;
                }
                inner.config.workspaces = workspaces;
            }
            if let Some(clear_ws) = p.clear_workspace.as_deref().map(store::normalize_workspace_key).filter(|k| !k.is_empty()) {
                inner.config.workspaces.retain(|k, _| store::normalize_workspace_key(k) != clear_ws);
            }
            if let (Some(ws_raw), Some(ws_sub)) = (p.workspace.as_deref(), p.workspace_sub) {
                let norm = store::normalize_workspace_key(ws_raw);
                if !norm.is_empty() {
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
    async fn interrupt_and_lock_main(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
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

        let (binding, kill_old_sub, old_cwd_refs) = {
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
            if let Some(m) = p.model {
                let t = m.trim().to_string();
                spec.model = (!t.is_empty()).then_some(t);
            }
            if let Some(e) = p.effort {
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
            if let Some(ttl) = p.idle_ttl_sec {
                spec.idle_ttl_sec = ttl;
            }
            if let Some(sp) = p.system_prompt {
                let t = sp.trim().to_string();
                spec.system_prompt = (!t.is_empty()).then_some(t);
            }
            if let Some(k) = p.kind {
                // Switching back to `acp` without an explicit `argv` clears a stale CLI command line.
                if spec.kind != k && p.argv.is_none() && k == PairSubKind::Acp {
                    spec.argv.clear();
                }
                spec.kind = k;
            }
            if let Some(argv) = p.argv {
                spec.argv = argv.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
            validate_sub_spec(&spec)?;

            // If core launch parameters changed and an old sub-agent exists, recycle it cleanly.
            let mut kill_old = None;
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
            (updated, kill_old, old_cwd_refs)
        };

        if let Some((old_cwd, refs)) = old_cwd_refs {
            spawn_delete_pair_refs(old_cwd, refs);
        }

        if let Some(old_tk) = kill_old_sub {
            terminate_sub_targets(core, &[old_tk], true).await;
        }

        // Eagerly spawn the paired sub-agent (`a*` or `t*`) on bind (unless `lazy: true`)
        // so it immediately receives a dedicated ID and appears nested under its main agent.
        let final_binding = if !p.lazy {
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

        sync_main_labels(core, &main_addr, Some(&final_binding));
        self.notify_change(core);
        Ok(enrich_binding(core, final_binding))
    }

    pub async fn unbind(&self, core: &Arc<Core>, p: PairUnbindParams) -> Result<PairUnbindResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let _lifecycle_guard = if p.kill_sub {
            Some(self.interrupt_and_lock_main(core, &main_addr).await)
        } else {
            None
        };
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
        sync_main_labels(core, &main_addr, None);
        if let Some(ref old) = removed {
            spawn_delete_all_pair_refs(old.cwd.clone(), self.session_slug.clone(), main_addr.clone());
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
        let (old_sub, updated) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get_mut(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            let old = b.sub_addr.take();
            b.context_synced = false;
            b.last_synced_main_turn = 0;
            b.consecutive_failures = 0;
            b.total_usage.context_used = 0;
            b.pending_rollback_notices.clear();
            b.status = PairStatus::Ready;
            b.active_dispatch_id = None;
            b.last_error = None;
            b.updated_ms = now_ms();
            let snapshot = b.clone();
            self.persist_state_locked(&inner.state);
            (old, snapshot)
        };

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
        sync_main_labels(core, &main_addr, Some(&updated));
        self.notify_change(core);
        Ok(PairResetResult { main_addr, killed_sub, status: "ready".into() })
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
        let (cwd, rec) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            let found = if let Some(id) = p.dispatch_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                b.history.iter().rev().find(|r| r.id == id).cloned()
            } else {
                b.history.iter().rev().find(|r| r.pre_ref.is_some() && r.post_ref.is_some()).cloned()
            };
            let rec = found
                .ok_or_else(|| RpcError::new("not_found", "no dispatch checkpoint diff found for this pair", ""))?;
            (b.cwd.clone(), rec)
        };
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
        let path_filter = p.path.clone();
        let diff = tokio::task::spawn_blocking(move || -> Result<checkpoint::CheckpointDiff, String> {
            let repo = checkpoint::probe_repo(Path::new(&cwd))
                .ok_or_else(|| format!("workspace {cwd} is not a Git repository"))?;
            checkpoint::diff_checkpoints(&repo, 0, 1, &pre_ref, &post_ref)
        })
        .await
        .map_err(|e| RpcError::internal(format!("diff task failed: {e}")))?
        .map_err(|e| RpcError::internal(format!("diff failed: {e}")))?;

        let (files, patch, truncated) = if let Some(filter) =
            path_filter.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let filtered_files: Vec<CheckpointFileStat> = diff.files.into_iter().filter(|f| f.path == filter).collect();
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

        let (cwd, dispatch_id, task_title, touched_paths, pre_ref, post_ref) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            let rec = if let Some(id) = p.dispatch_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                b.history.iter().rev().find(|r| r.id == id)
            } else {
                b.history.iter().rev().find(|r| r.pre_ref.is_some())
            }
            .ok_or_else(|| RpcError::new("not_found", "no rollback checkpoint available for this pair", ""))?;
            let pre_ref = rec.pre_ref.clone().ok_or_else(|| {
                RpcError::new("unavailable", format!("dispatch {} has no pre-dispatch checkpoint", rec.id), "")
            })?;
            let paths: Vec<String> = rec.files.iter().map(|f| f.path.clone()).collect();
            (b.cwd.clone(), rec.id.clone(), rec.task_title.clone(), paths, pre_ref, rec.post_ref.clone())
        };

        let cwd_bg = cwd.clone();
        let pre_bg = pre_ref.clone();
        let post_bg = post_ref.clone();
        let force = p.force;
        let surgical = tokio::task::spawn_blocking(move || -> Result<bool, String> {
            let repo = checkpoint::probe_repo(Path::new(&cwd_bg))
                .ok_or_else(|| format!("workspace {cwd_bg} is not a Git repository"))?;
            checkpoint::restore_pair_checkpoint(&repo, &pre_bg, post_bg.as_deref(), Some(Path::new(&cwd_bg)), force)
        })
        .await
        .map_err(|e| RpcError::internal(format!("rollback task failed: {e}")))?
        .map_err(|e| {
            if let Some(msg) = e.strip_prefix("CONFLICT:") {
                RpcError::new(
                    "conflict",
                    msg.trim().to_string(),
                    "re-run `h2 pair rollback --force` to overwrite post-dispatch edits",
                )
            } else {
                RpcError::internal(format!("rollback failed: {e}"))
            }
        })?;

        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                if let Some(rec) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                    rec.status = "rolled_back".into();
                }
                b.consecutive_failures = 0;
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
            surgical,
            status: "rolled_back".into(),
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
        let current_main_turn = current_target_turn(core, &main_addr);
        let needs_bootstrap = !binding.context_synced || freshly_spawned;
        let main_turn_advanced = current_main_turn > binding.last_synced_main_turn;
        let mut context_sections = Vec::new();
        let mut synced_now = false;
        if want_sync && (needs_bootstrap || main_turn_advanced) {
            let scoped = !p.files_hint.is_empty() && p.sync_context != Some(true);
            let max_bytes = match (needs_bootstrap, scoped) {
                (true, true) => 3 * 1024,
                (false, true) => 2 * 1024,
                (true, false) => 6 * 1024,
                (false, false) => 3 * 1024,
            };
            if let Some(envelope) =
                crate::api::handoff::build_pair_sync_context(core, &main_addr, &binding.cwd, max_bytes).await
            {
                context_sections.push(envelope);
                synced_now = true;
            }
        }
        if !rollback_notices.is_empty() {
            context_sections.push(format!(
                "[Workspace Rollback Notice]\n{}",
                rollback_notices.join("\n")
            ));
        }
        let context_prefix = context_sections.join("\n\n");

        // 3. Optional pre-dispatch Git Ref checkpoint.
        let mut pre_ref: Option<String> = None;
        let mut checkpoint_skipped = !binding.spec.auto_checkpoint;
        if binding.spec.auto_checkpoint {
            let cwd_bg = binding.cwd.clone();
            let ref_name = pair_checkpoint_ref(&self.session_slug, &main_addr, &dispatch_id, "pre");
            let cap = tokio::task::spawn_blocking(move || -> Option<String> {
                let repo = checkpoint::probe_repo(Path::new(&cwd_bg))?;
                checkpoint::capture_checkpoint(&repo, &ref_name).ok()?;
                Some(ref_name)
            })
            .await
            .ok()
            .flatten();
            if let Some(r) = cap {
                pre_ref = Some(r);
            } else {
                checkpoint_skipped = true;
            }
        }

        let pre_context_used = match sub_target {
            TargetKey::Agent(sub_id) => core
                .lock()
                .reg
                .agents
                .get(&sub_id)
                .and_then(|a| a.context_usage.map(|u| u.used))
                .unwrap_or(0),
            TargetKey::Terminal(_) => {
                if freshly_spawned {
                    0
                } else {
                    binding.total_usage.context_used
                }
            }
        };

        // 4. Send structured task prompt to sub-agent (`a*` ACP inbox or `t*` PTY input).
        let mut prompt = build_dispatch_prompt(&dispatch_id, &context_prefix, &p);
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
                            let summary = format!("sub-agent blocked awaiting startup confirmation dialog · {prompt_desc}");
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
                                summary,
                                sub_reply,
                                files: Vec::new(),
                                unhinted_files: Vec::new(),
                                diff_excerpt: String::new(),
                                diff_truncated: false,
                                verify: None,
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
        let fin_ctx = DispatchFinalizeCtx {
            core: core.clone(),
            main_addr: main_addr.clone(),
            sub_target,
            sub_addr: sub_addr.clone(),
            sub_agent_name: binding.spec.agent.clone(),
            custom_argv: !binding.spec.argv.is_empty(),
            cwd: binding.cwd.clone(),
            session_slug: self.session_slug.clone(),
            dispatch_id: dispatch_id.clone(),
            task_title: task_title.clone(),
            task: p.task.clone(),
            files_hint: p.files_hint.clone(),
            verify_cmd: p.verify_cmd.clone(),
            pre_ref: pre_ref.clone(),
            checkpoint_skipped,
            pre_context_used,
            after_turn,
            stall_timeout_secs,
            created_ms,
            started_at,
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
                unhinted_files: Vec::new(),
                verify: None,
                usage: None,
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
                summary: "dispatched asynchronously".into(),
                sub_reply: String::new(),
                files: Vec::new(),
                unhinted_files: Vec::new(),
                diff_excerpt: String::new(),
                diff_truncated: false,
                verify: None,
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

        Ok(finalize_dispatch(fin_ctx, guard).await)
    }

    async fn ensure_sub_agent(
        &self,
        core: &Arc<Core>,
        binding: &PairBinding,
    ) -> Result<(TargetKey, String, bool, bool), RpcError> {
        let custom_argv = !binding.spec.argv.is_empty();
        let mut stale_to_clean: Option<TargetKey> = None;
        if let Some(sub_addr) = &binding.sub_addr
            && let Some(tk) = parse_sub_target(sub_addr)
        {
            let kind_matches = matches!(
                (binding.spec.kind, tk),
                (PairSubKind::Acp, TargetKey::Agent(_)) | (PairSubKind::Cli, TargetKey::Terminal(_))
            );
            let healthy = kind_matches && is_sub_target_live(&core.lock(), tk, custom_argv);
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

        let mut env = BTreeMap::new();
        env.insert("H2_PAIR_ROLE".into(), "sub".into());
        env.insert("H2_PAIR_MAIN".into(), binding.main_addr.clone());

        match binding.spec.kind {
            PairSubKind::Acp => {
                let spawned = spawn_pair_agent(
                    core,
                    PairSpawnSpec {
                        agent: binding.spec.agent.clone(),
                        cwd: binding.cwd.clone(),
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
                    },
                )
                .await?;
                Ok((TargetKey::Agent(spawned.agent_id), spawned.address, true, false))
            }
            PairSubKind::Cli => {
                let spawned = spawn_pair_cli_terminal(
                    core,
                    PairCliSpawnSpec {
                        agent: binding.spec.agent.clone(),
                        argv: binding.spec.argv.clone(),
                        cwd: binding.cwd.clone(),
                        parent: binding.main_addr.clone(),
                        title: display_label,
                        labels,
                        env,
                        model: binding.spec.model.clone(),
                        effort: binding.spec.effort.clone(),
                        permissions: binding.spec.permissions,
                        sandbox: binding.spec.sandbox,
                    },
                )
                .await?;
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
            let is_sub_label = match TargetKey::parse(local) {
                Some(TargetKey::Agent(aid)) => {
                    st.reg.agents.get(&aid).is_some_and(|a| a.labels.get("pair.role").is_some_and(|v| v == "sub"))
                }
                Some(TargetKey::Terminal(tid)) => {
                    st.pty_reg.terminals.get(&tid).is_some_and(|t| t.labels.get("pair.role").is_some_and(|v| v == "sub"))
                }
                None => false,
            };
            if is_sub_label {
                return Err(RpcError::invalid_params(
                    "pair sub-agent cannot invoke pair orchestration (recursive delegation is disabled)",
                ));
            }
        }
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner.state.bindings.values().any(|b| b.sub_addr.as_deref() == Some(local)) {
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
                        || a.labels.get("pair.role").is_some_and(|v| v == "sub")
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
                        || t.labels.get("pair.role").is_some_and(|v| v == "sub")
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

    /// Produces the invisible per-turn Pair Mode context block to inject into `main_addr` right before
    /// a user turn enters the LLM:
    /// - First turn after `bind` / `rebind` / `/clear` / `/compact`: full onboarding protocol (~210 tokens).
    /// - Every subsequent turn while bound: compact per-turn micro-anchor (~45 tokens) so long conversations
    ///   and background compactions never lose awareness of the paired sub-agent.
    /// - First turn after `unbind`: one-shot unbind notice so the main agent stops calling `pair.dispatch`.
    pub fn take_turn_context(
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

        let mut kill_stale_sub: Option<TargetKey> = None;
        let mut updated_labels: Option<PairBinding> = None;
        let out = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner.state.pending_unbind_notices.remove(local) {
                self.persist_state_locked(&inner.state);
                return Some(build_unbound_pair_notice());
            }
            let b = inner.state.bindings.get_mut(local)?;
            let sid_changed = match (b.injected_session_id.as_deref(), clean_sid) {
                (Some(prev), Some(cur)) if prev != cur => true,
                _ => false,
            };
            if sid_changed {
                // Main CLI/ACP started a brand-new conversation (`/clear` or fresh session):
                // reset stale sub-agent context so old task state does not bleed across topics.
                b.full_spec_injected_epoch = 0;
                b.context_synced = false;
                b.last_synced_main_turn = 0;
                b.consecutive_failures = 0;
                b.pending_rollback_notices.clear();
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
                build_full_pair_context(&snap, is_acp)
            } else {
                let mut need_persist = sid_changed;
                if b.injected_session_id.is_none()
                    && let Some(sid) = clean_sid
                {
                    b.injected_session_id = Some(sid.to_string());
                    need_persist = true;
                }
                let anchor = build_micro_pair_anchor(b, is_acp);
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionSlashKind {
    Reset,
    Compact,
}

fn classify_session_slash_cmd(raw: &str) -> Option<SessionSlashKind> {
    let first_tok = raw.trim().split_whitespace().next()?;
    if first_tok.eq_ignore_ascii_case("/clear")
        || first_tok.eq_ignore_ascii_case("/new")
        || first_tok.eq_ignore_ascii_case("/reset")
    {
        return Some(SessionSlashKind::Reset);
    }
    if first_tok.eq_ignore_ascii_case("/compact") {
        return Some(SessionSlashKind::Compact);
    }
    None
}

fn format_sub_spec_brief(spec: &PairSubSpec) -> String {
    let base = if spec.agent.trim().is_empty() {
        spec.argv.first().map(String::as_str).unwrap_or("custom").to_string()
    } else {
        spec.agent.clone()
    };
    let core = match spec.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => format!("{base} ({m})"),
        None => base,
    };
    match spec.kind {
        PairSubKind::Cli => format!("{core} [cli]"),
        PairSubKind::Acp => core,
    }
}

fn build_unbound_pair_notice() -> String {
    "<h2-pair event=\"unbound\">\n\
     Paired sub-agent is no longer bound to this session. Handle all file edits, tests, and verification directly in this session; do not invoke pair dispatch.\n\
     </h2-pair>"
        .into()
}

fn build_full_pair_context(b: &PairBinding, is_acp: bool) -> String {
    let sub_label = b.sub_addr.as_deref().unwrap_or("lazy");
    let spec_brief = format_sub_spec_brief(&b.spec);
    let how_to_call = if is_acp {
        "Call MCP tool `h2_pair` with `action: \"dispatch\"`, passing `task`, `files_hint` (1-3 cohesive files per dispatch), `acceptance`, `constraints`, and `verify_cmd` (use `action: \"diff\"` or `\"rollback\"` as needed)."
    } else {
        "Run `h2 pair dispatch --stdin --files 'a,b' --acceptance '...' --verify '<cmd>' <<'EOF'\\n<task spec>\\nEOF` via shell (use single quotes on CLI flags and put code/backticks inside `<<'EOF'`; use `h2 pair diff` / `h2 pair rollback` as needed)."
    };
    let last_note = b
        .history
        .last()
        .map(|r| format!("\nLast dispatch: {} ({}) — {}", r.id, r.status, r.task_title))
        .unwrap_or_default();
    let sub_plane = match b.spec.kind {
        PairSubKind::Cli => "A dedicated background CLI sub-agent",
        PairSubKind::Acp => "A dedicated headless ACP sub-agent",
    };
    format!(
        "<h2-pair event=\"bound\" main=\"{main}\" sub=\"{sub_label}\" spec=\"{spec_brief}\" status=\"{status}\">\n\
         {sub_plane} (`{sub_label}`, {spec_brief}) is bound to your workspace for 1-to-1 Pair Mode (no wall-clock time cap while actively working). Keep all user conversation in YOUR session.\n\
         1. EXPLORE LOCALLY FIRST: Use your own read/search tools first to locate target files, types, and interfaces. Never blind-dispatch vague research.\n\
         2. DELEGATION GATE (before editing files):\n\
            - KEEP LOCAL: Q&A, planning, debugging investigation, or small localized edits (1 file AND <15 lines changed, no build-fix loop).\n\
            - DELEGATE TO SUB-AGENT: multi-file edits (>=2 files), non-trivial implementations/refactors (>=20 lines), unit/integration test authoring, or compile/test/fix loops (keep each dispatch scoped to 1-3 cohesive files).\n\
         3. HOW TO DISPATCH: {how_to_call} Do NOT edit workspace files concurrently while a dispatch is running.\n\
         4. REVIEW & 2-ROUND BREAKER: Always inspect returned `diffExcerpt` and independent `verify` output before reporting completion. After 2 failed dispatches on the same subtask, rollback and finish it directly.{last_note}\n\
         </h2-pair>",
        main = b.main_addr,
        status = b.status.as_str(),
    )
}

fn build_micro_pair_anchor(b: &PairBinding, is_acp: bool) -> String {
    let sub_label = b.sub_addr.as_deref().unwrap_or("lazy");
    let spec_brief = format_sub_spec_brief(&b.spec);
    let call_hint = if is_acp { "MCP `h2_pair` (`action: \"dispatch\"`)" } else { "`h2 pair dispatch --stdin` (single-quote CLI flags)" };
    let blocked_note =
        if b.status == PairStatus::Blocked { " [Sub-agent currently blocked awaiting approval/answer]" } else { "" };
    let breaker_note = if b.consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT {
        format!(
            " [CIRCUIT BREAKER: {} consecutive failed dispatches — rollback and complete this subtask directly in main]",
            b.consecutive_failures
        )
    } else {
        String::new()
    };
    format!(
        "<h2-pair sub=\"{sub_label}\" spec=\"{spec_brief}\" status=\"{status}\">\n\
         Pair sub-agent active{blocked_note}{breaker_note}: explore locally first; keep Q&A and small (<15-line, 1-file) edits local; delegate >=2-file edits, >=20-line implementations/refactors, test writing, and compile/test/fix loops (1-3 cohesive files per dispatch) via {call_hint}; always review `diffExcerpt` & `verify`, and stop delegating after 2 failed dispatches on the same subtask.\n\
         </h2-pair>",
        status = b.status.as_str(),
    )
}

fn validate_sub_spec(spec: &PairSubSpec) -> Result<(), RpcError> {
    if spec.agent.trim().is_empty() && (spec.kind != PairSubKind::Cli || spec.argv.is_empty()) {
        return Err(RpcError::invalid_params(
            "pair sub-agent requires `agent` (ACP preset), or `argv` when kind is `cli`",
        ));
    }
    Ok(())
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
        if a.labels.get("pair.role").is_some_and(|v| v == "sub") {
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
        if t.labels.get("pair.role").is_some_and(|v| v == "sub") {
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
    let st = core.lock();
    let main_live = match TargetKey::parse(&binding.main_addr) {
        Some(TargetKey::Agent(id)) => st.reg.agents.get(&id).is_some_and(|a| a.is_live()),
        Some(TargetKey::Terminal(id)) => st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()),
        None => false,
    };
    let custom_argv = !binding.spec.argv.is_empty();
    let (sub_live, sub_state, pending_permission, pending_question) =
        match binding.sub_addr.as_deref().and_then(parse_sub_target) {
            Some(TargetKey::Agent(id)) => {
                let a = st.reg.agents.get(&id);
                (
                    a.is_some_and(is_acp_sub_healthy),
                    a.and_then(|a| a.status.as_ref().map(|s| s.state.clone())),
                    a.and_then(|a| a.pending_permission.clone()),
                    a.and_then(|a| a.pending_question.clone()),
                )
            }
            Some(TargetKey::Terminal(id)) => {
                let t = st.pty_reg.terminals.get(&id);
                (
                    t.is_some_and(|t| is_pty_sub_healthy(t, custom_argv)),
                    t.and_then(|t| t.status.as_ref().map(|s| s.state.clone())),
                    t.and_then(|t| t.pending_permission.clone()),
                    t.and_then(|t| t.pending_question.clone()),
                )
            }
            None => (false, None, None, None),
        };
    PairBindingView { binding, main_live, sub_live, sub_state, pending_permission, pending_question }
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

fn summarize_title(task: &str) -> String {
    let first_line = task.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Pair task");
    let mut out: String = first_line.chars().take(64).collect();
    if first_line.chars().count() > 64 {
        out.push('…');
    }
    out
}

fn build_dispatch_prompt(dispatch_id: &str, context_prefix: &str, p: &PairDispatchParams) -> String {
    let mut sections = Vec::new();
    if !context_prefix.trim().is_empty() {
        sections.push(context_prefix.trim().to_string());
    }
    let mut body = format!("[Pair Dispatch {dispatch_id}]\nTask:\n{}", p.task.trim());
    if !p.files_hint.is_empty() {
        body.push_str("\n\nFocus files:\n");
        for f in &p.files_hint {
            let t = f.trim();
            if !t.is_empty() {
                body.push_str(&format!("- {t}\n"));
            }
        }
    }
    if let Some(acc) = p.acceptance.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let (capped, trunc) = truncate_utf8(acc, MAX_SPEC_FIELD_BYTES);
        body.push_str(&format!(
            "\n\nAcceptance criteria:\n{capped}{}",
            if trunc { "\n…(truncated)" } else { "" }
        ));
    }
    if let Some(cons) = p.constraints.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let (capped, trunc) = truncate_utf8(cons, MAX_SPEC_FIELD_BYTES);
        body.push_str(&format!(
            "\n\nConstraints:\n{capped}{}",
            if trunc { "\n…(truncated)" } else { "" }
        ));
    }
    if p.verify_cmd.as_deref().map(str::trim).is_some_and(|s| !s.is_empty()) {
        body.push_str(
            "\n\nExecution rules: The main session has already explored the codebase. Read ONLY the targeted sections of Focus files and apply edits immediately; avoid broad repo-wide searches unless diagnosing a compiler or test error. The harness will automatically run the configured `--verify` command right after your turn, so avoid redundant repeated test runs once edits look clean. When finished, reply concisely with: (1) what you changed, (2) files touched, and (3) any caveats.",
        );
    } else {
        body.push_str(
            "\n\nExecution rules: The main session has already explored the codebase. Read ONLY the targeted sections of Focus files and apply edits immediately; avoid broad repo-wide searches unless diagnosing a compiler or test error. When finished, reply concisely with: (1) what you changed, (2) files touched, and (3) any caveats or tests run.",
        );
    }
    sections.push(body);
    sections.join("\n\n")
}

fn flatten_prompt_for_line_cli(prompt: &str) -> String {
    prompt
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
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

fn is_lockfile_path(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    matches!(
        base,
        "Cargo.lock"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "bun.lock"
            | "bun.lockb"
            | "poetry.lock"
            | "uv.lock"
            | "go.sum"
            | "Gemfile.lock"
            | "composer.lock"
    )
}

fn build_review_diff_excerpt(raw_patch: &str, max_bytes: usize) -> (String, bool) {
    if raw_patch.is_empty() {
        return (String::new(), false);
    }
    let mut out = String::new();
    let mut truncated = false;
    let mut skipped_lockfiles = Vec::new();

    for section in split_diff_sections(raw_patch) {
        if let Some(path) = diff_section_path(section)
            && is_lockfile_path(&path)
        {
            skipped_lockfiles.push(path);
            continue;
        }
        if out.len() + section.len() > max_bytes {
            let rem = max_bytes.saturating_sub(out.len());
            if rem > 64 {
                let (part, _) = truncate_utf8(section, rem);
                out.push_str(&part);
            }
            truncated = true;
            break;
        }
        out.push_str(section);
    }
    if !skipped_lockfiles.is_empty() {
        out.push_str(&format!(
            "\n# [omitted lockfile diffs: {}; inspect with `h2 pair diff --path <file>`]\n",
            skipped_lockfiles.join(", ")
        ));
    }
    (out, truncated)
}

fn split_diff_sections(patch: &str) -> Vec<&str> {
    let mut starts = Vec::new();
    let mut offset = 0usize;
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    if starts.is_empty() {
        return vec![patch];
    }
    let mut sections = Vec::with_capacity(starts.len());
    for (i, &start) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(patch.len());
        sections.push(&patch[start..end]);
    }
    sections
}

fn diff_section_path(section: &str) -> Option<String> {
    let first = section.lines().next()?;
    let rest = first.strip_prefix("diff --git ")?;
    let b_part = rest.split(" b/").nth(1)?;
    Some(b_part.trim().to_string())
}

fn filter_patch_for_path(patch: &str, target: &str) -> String {
    let norm = target.trim().trim_start_matches("./");
    let mut out = String::new();
    for section in split_diff_sections(patch) {
        if diff_section_path(section).is_some_and(|p| p == norm) {
            out.push_str(section);
        }
    }
    out
}

fn truncate_utf8(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_string(), true)
}

fn dispatch_elapsed_ms(created_ms: u64, started_at: Instant, finished_ms: u64) -> u64 {
    if finished_ms >= created_ms {
        finished_ms - created_ms
    } else {
        started_at.elapsed().as_millis() as u64
    }
}

async fn run_verify_command(cwd: &str, cmd: &str) -> PairVerifyResult {
    let started = Instant::now();
    let started_ms = now_ms();
    let mut command = if cfg!(windows) {
        let mut c = crate::platform::bg_tokio_command("cmd");
        c.args(["/C", cmd]);
        c
    } else {
        let mut c = crate::platform::bg_tokio_command("sh");
        c.args(["-c", cmd]);
        c
    };
    command.current_dir(cwd).stdin(std::process::Stdio::null()).kill_on_drop(true);
    // Merge stdout & stderr into a single chronological OS pipe so compiler diagnostics and test
    // output appear in their natural order (e.g. Cargo's `Compiling ... Finished ...` before `running N tests`).
    let merged_pipe = std::io::pipe().ok().and_then(|(reader, writer)| {
        let writer_err = writer.try_clone().ok()?;
        Some((reader, writer, writer_err))
    });
    if let Some((reader, writer_out, writer_err)) = merged_pipe {
        command
            .stdout(std::process::Stdio::from(writer_out))
            .stderr(std::process::Stdio::from(writer_err));
        let mut child = match command.spawn() {
            Ok(c) => c,
            Err(e) => {
                return PairVerifyResult {
                    cmd: cmd.to_string(),
                    exit_code: None,
                    ok: false,
                    output: format!("failed to spawn verify command: {e}"),
                    truncated: false,
                    duration_ms: dispatch_elapsed_ms(started_ms, started, now_ms()),
                };
            }
        };
        // Drop parent's inherited command writer handles so EOF is observed once child exits.
        drop(command);
        let read_task = tokio::task::spawn_blocking(move || {
            use std::io::Read as _;
            let mut r = reader;
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            buf
        });
        match tokio::time::timeout(Duration::from_secs(VERIFY_TIMEOUT_SECS), child.wait()).await {
            Ok(Ok(status)) => {
                let raw_bytes = tokio::time::timeout(Duration::from_secs(2), read_task)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                let combined = String::from_utf8_lossy(&raw_bytes);
                let (output, truncated) = tail_truncate_utf8(combined.trim(), MAX_VERIFY_OUTPUT_BYTES);
                return PairVerifyResult {
                    cmd: cmd.to_string(),
                    exit_code: status.code(),
                    ok: status.success(),
                    output,
                    truncated,
                    duration_ms: dispatch_elapsed_ms(started_ms, started, now_ms()),
                };
            }
            Ok(Err(e)) => {
                let _ = child.kill().await;
                return PairVerifyResult {
                    cmd: cmd.to_string(),
                    exit_code: None,
                    ok: false,
                    output: format!("verify wait failed: {e}"),
                    truncated: false,
                    duration_ms: dispatch_elapsed_ms(started_ms, started, now_ms()),
                };
            }
            Err(_) => {
                let _ = child.kill().await;
                return PairVerifyResult {
                    cmd: cmd.to_string(),
                    exit_code: None,
                    ok: false,
                    output: format!("verify command timed out after {VERIFY_TIMEOUT_SECS}s"),
                    truncated: false,
                    duration_ms: dispatch_elapsed_ms(started_ms, started, now_ms()),
                };
            }
        }
    }
    match tokio::time::timeout(Duration::from_secs(VERIFY_TIMEOUT_SECS), command.output()).await {
        Ok(Ok(out)) => {
            let mut combined = String::from_utf8_lossy(&out.stderr).to_string();
            let out_str = String::from_utf8_lossy(&out.stdout);
            if !out_str.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&out_str);
            }
            let (output, truncated) = tail_truncate_utf8(combined.trim(), MAX_VERIFY_OUTPUT_BYTES);
            PairVerifyResult {
                cmd: cmd.to_string(),
                exit_code: out.status.code(),
                ok: out.status.success(),
                output,
                truncated,
                duration_ms: dispatch_elapsed_ms(started_ms, started, now_ms()),
            }
        }
        Ok(Err(e)) => PairVerifyResult {
            cmd: cmd.to_string(),
            exit_code: None,
            ok: false,
            output: format!("failed to spawn verify command: {e}"),
            truncated: false,
            duration_ms: dispatch_elapsed_ms(started_ms, started, now_ms()),
        },
        Err(_) => PairVerifyResult {
            cmd: cmd.to_string(),
            exit_code: None,
            ok: false,
            output: format!("verify command timed out after {VERIFY_TIMEOUT_SECS}s"),
            truncated: false,
            duration_ms: dispatch_elapsed_ms(started_ms, started, now_ms()),
        },
    }
}

fn tail_truncate_utf8(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    let mut start = s.len().saturating_sub(max_bytes);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    (format!("…(truncated)\n{}", &s[start..]), true)
}

struct DispatchFinalizeCtx {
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
    pre_ref: Option<String>,
    checkpoint_skipped: bool,
    pre_context_used: u64,
    after_turn: u64,
    stall_timeout_secs: f64,
    created_ms: u64,
    started_at: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SubActivityWatermark {
    transcript_entries: usize,
    last_entry_bytes: usize,
    last_entry_ts: u64,
    usage_tokens: u64,
    status_ms: Option<u64>,
    pty_printed: u64,
    pty_output_elapsed_ms: Option<u64>,
}

fn sample_sub_activity(core: &Core, target: TargetKey, after_turn: u64) -> (SubActivityWatermark, Option<u32>) {
    let usage_tok = match target {
        TargetKey::Agent(id) => {
            let map = core.pair.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
            map.get(&(id, after_turn.saturating_add(1)))
                .or_else(|| map.get(&(id, after_turn)))
                .map_or(0, |o| o.usage.input_tokens + o.usage.output_tokens + o.usage.context_used)
        }
        TargetKey::Terminal(_) => 0,
    };
    let st = core.lock();
    match target {
        TargetKey::Agent(id) => {
            let (entries_len, last_bytes, last_ts) = st
                .transcripts
                .get(&id)
                .map(|tr| {
                    let entries = tr.entries();
                    let last = entries.last();
                    let bytes = last.map_or(0, |e| match e {
                        crate::transcript::Entry::Assistant { text, .. }
                        | crate::transcript::Entry::Thought { text, .. }
                        | crate::transcript::Entry::User { text, .. }
                        | crate::transcript::Entry::Stderr { text, .. } => text.len(),
                        crate::transcript::Entry::ToolCall { title, detail, status, .. } => {
                            title.len() + detail.as_ref().map_or(0, String::len) + status.len()
                        }
                        crate::transcript::Entry::Plan { items, .. } => items.len(),
                        crate::transcript::Entry::Error { message, .. } => message.len(),
                        _ => 0,
                    });
                    let ts = last.map_or(0, crate::transcript::Entry::ts_ms);
                    (entries.len(), bytes, ts)
                })
                .unwrap_or((0, 0, 0));
            let a = st.reg.agents.get(&id);
            let pid = a.and_then(|a| a.pid);
            let status_ms = a.and_then(|a| a.status_ms);
            (
                SubActivityWatermark {
                    transcript_entries: entries_len,
                    last_entry_bytes: last_bytes,
                    last_entry_ts: last_ts,
                    usage_tokens: usage_tok,
                    status_ms,
                    pty_printed: 0,
                    pty_output_elapsed_ms: None,
                },
                pid,
            )
        }
        TargetKey::Terminal(id) => {
            let t = st.pty_reg.terminals.get(&id);
            let pid = t.and_then(|t| t.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok()).or(t.pid));
            let out_seq = st.output_seq.get(&id).copied().unwrap_or(0);
            let status_ms = t.and_then(|t| t.status_ms);
            let out_age = st.last_output.get(&id).map(|inst| inst.elapsed().as_millis() as u64);
            (
                SubActivityWatermark {
                    transcript_entries: 0,
                    last_entry_bytes: 0,
                    last_entry_ts: 0,
                    usage_tokens: 0,
                    status_ms,
                    pty_printed: out_seq,
                    pty_output_elapsed_ms: out_age,
                },
                pid,
            )
        }
    }
}

fn pid_has_active_children(pid: Option<u32>) -> bool {
    let Some(root_pid) = pid.filter(|&p| p > 0) else {
        return false;
    };
    #[cfg(target_os = "linux")]
    {
        let tasks_dir = format!("/proc/{root_pid}/task");
        if let Ok(entries) = std::fs::read_dir(tasks_dir) {
            for ent in entries.flatten() {
                if let Ok(children) = std::fs::read_to_string(ent.path().join("children"))
                    && children.split_whitespace().next().is_some()
                {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root_pid;
        false
    }
}

/// Universal Pair Mode liveness waiter:
/// - NEVER imposes a total wall-clock execution limit while the sub-agent is actively working!
/// - Resets the stall clock whenever streaming thoughts/text, tool calls, usage, PTY output, or status advance.
/// - In default mode (`stall_timeout_secs <= 0.0`), also treats live child subprocesses (e.g. a quiet `cargo build`)
///   as active work and only triggers `"timeout"` after `DEAD_STALL_WATCHDOG_SECS` of complete dead silence.
/// - When an explicit positive `--timeout <secs>` is passed, treats `<secs>` as the inactivity stall window
///   (resetting whenever new output/tool/token activity is observed, and timing out after `<secs>` of zero activity).
async fn wait_while_sub_working(ctx: &DispatchFinalizeCtx) -> WaitResult {
    let explicit_stall = (ctx.stall_timeout_secs > 0.0).then(|| Duration::from_secs_f64(ctx.stall_timeout_secs));
    let stall_limit = explicit_stall.unwrap_or(Duration::from_secs(DEAD_STALL_WATCHDOG_SECS));
    let base_slice = match explicit_stall {
        Some(d) => d.min(Duration::from_secs(LIVENESS_HEARTBEAT_SECS)),
        None => Duration::from_secs(LIVENESS_HEARTBEAT_SECS),
    };
    let waiter = TargetKey::parse(&ctx.main_addr);
    let (mut prev_mark, _) = sample_sub_activity(&ctx.core, ctx.sub_target, ctx.after_turn);
    let mut initial_pty_seq = prev_mark.pty_printed;
    let mut last_progress_at = Instant::now();
    let mut current_after_turn = ctx.after_turn;
    let mut ai_working_continuations = 0u32;
    let (_, mut seen_steer_gen, _) = ctx.core.pair.steer_state(&ctx.main_addr);

    loop {
        let unreported_pty = match ctx.sub_target {
            TargetKey::Terminal(tid) => ctx
                .core
                .lock()
                .pty_reg
                .terminals
                .get(&tid)
                .is_some_and(|t| !t.reported),
            TargetKey::Agent(_) => false,
        };
        let slice_dur = if unreported_pty {
            base_slice.min(Duration::from_millis(1200))
        } else {
            base_slice
        };
        let wait_res = ctx
            .core
            .wait(
                ctx.sub_target,
                WaitSpec {
                    output: None,
                    timeout: Some(slice_dur),
                    after_turn: Some(current_after_turn),
                },
                waiter,
            )
            .await;

        if wait_res.ended || wait_res.reason != "timeout" {
            // Coordinate with concurrent `h2 pair steer` calls: an interrupt-mode steer (`Esc` + new text)
            // momentarily drops a CLI sub-agent to `idle` while delivering the follow-up prompt. Wait for
            // any in-flight steer to finish and continue waiting for the steered turn instead of finalizing
            // prematurely with an empty post-checkpoint!
            let (mut steer_in_flight, mut steer_gen, mut steer_turn) = ctx.core.pair.steer_state(&ctx.main_addr);
            if steer_in_flight > 0 {
                let steer_deadline = Instant::now() + Duration::from_secs(5);
                while steer_in_flight > 0 && Instant::now() < steer_deadline {
                    if !is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    (steer_in_flight, steer_gen, steer_turn) = ctx.core.pair.steer_state(&ctx.main_addr);
                }
            }
            if steer_gen != seen_steer_gen && is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv) {
                seen_steer_gen = steer_gen;
                if let Some(t) = steer_turn {
                    current_after_turn = current_after_turn.max(t);
                }
                // Give the sub-agent a brief window to transition back to `working` on the steered turn.
                let resume_deadline = Instant::now() + Duration::from_millis(500);
                while Instant::now() < resume_deadline {
                    let working_now = match ctx.sub_target {
                        TargetKey::Terminal(tid) => ctx
                            .core
                            .lock()
                            .pty_reg
                            .terminals
                            .get(&tid)
                            .and_then(|t| t.status.as_ref())
                            .is_some_and(|s| s.state == "working"),
                        TargetKey::Agent(aid) => ctx
                            .core
                            .lock()
                            .reg
                            .agents
                            .get(&aid)
                            .and_then(|a| a.status.as_ref())
                            .is_some_and(|s| s.state == "working"),
                    };
                    if working_now {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let (cur_mark, _) = sample_sub_activity(&ctx.core, ctx.sub_target, current_after_turn);
                prev_mark = cur_mark;
                initial_pty_seq = prev_mark.pty_printed;
                last_progress_at = Instant::now();
                continue;
            }

            // False-idle arbitration for unhooked CLI sub-agents (`t*`):
            // if an unhooked CLI went briefly silent (`idle`) while compiling or thinking, ask Nano Core AI
            // before prematurely declaring the dispatch finished.
            if let TargetKey::Terminal(tid) = ctx.sub_target
                && wait_res.status.as_deref() == Some("idle")
                && ai_working_continuations < 6
                && ctx.core.ai.status_arbitration_enabled()
            {
                let (unhooked, raw_title, tail_lines, cur_turn) = {
                    let st = ctx.core.lock();
                    let kind = st
                        .pty_reg
                        .terminals
                        .get(&tid)
                        .map(|t| crate::pty_adapters::PtyCliKind::detect(&t.argv))
                        .unwrap_or(crate::pty_adapters::PtyCliKind::Generic);
                    let is_unhooked = !matches!(
                        kind,
                        crate::pty_adapters::PtyCliKind::Claude
                            | crate::pty_adapters::PtyCliKind::Codex
                            | crate::pty_adapters::PtyCliKind::Agy
                            | crate::pty_adapters::PtyCliKind::Dsh
                    );
                    let title = st.pty_reg.terminals.get(&tid).map(|t| t.title.clone()).unwrap_or_default();
                    let turn = st.pty_reg.terminals.get(&tid).map_or(current_after_turn, |t| t.turn);
                    let lines: Vec<String> = st
                        .screens
                        .get(&tid)
                        .map(|s| {
                            let txt = crate::stitch::text(&s.screen_rows());
                            let all: Vec<String> = txt.lines().map(str::to_string).collect();
                            all[all.len().saturating_sub(20)..].to_vec()
                        })
                        .unwrap_or_default();
                    (is_unhooked, title, lines, turn)
                };
                if unhooked && !tail_lines.is_empty() {
                    let verdict = crate::ai::classify_terminal_state(
                        &ctx.core.ai,
                        crate::ai::ClassifyTerminalStateParams {
                            on: None,
                            program: Some(ctx.sub_agent_name.clone()),
                            raw_title,
                            tail_lines,
                            last_user_prompt: Some(ctx.task_title.clone()),
                            language: None,
                        },
                    )
                    .await;
                    if verdict.accepted && verdict.state.as_deref() == Some("working") {
                        ai_working_continuations += 1;
                        current_after_turn = cur_turn;
                        last_progress_at = Instant::now();
                        tokio::time::sleep(Duration::from_millis(800)).await;
                        continue;
                    }
                }
            }
            return wait_res;
        }

        let live = is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv);
        if !live {
            return wait_res;
        }

        let (cur_mark, sub_pid) = sample_sub_activity(&ctx.core, ctx.sub_target, ctx.after_turn);

        // Unhooked CLI PTY sub-agents (`t.reported == false`, e.g. `kiro`, `qoder`, `crush`, `amp`, `opencode`)
        // never emit OSC 7501 or hook status transitions: once they have produced turn output, settled quiet for
        // >= 2.2s, and have zero active child subprocesses, arbitrate via Nano AI (if enabled) and settle cleanly.
        if let TargetKey::Terminal(tid) = ctx.sub_target
            && unreported_pty
            && cur_mark.pty_printed > initial_pty_seq
            && cur_mark.pty_output_elapsed_ms.is_some_and(|ms| ms >= 2200)
            && !pid_has_active_children(sub_pid)
        {
            if ai_working_continuations < 6 && ctx.core.ai.status_arbitration_enabled() {
                let (raw_title, tail_lines) = {
                    let st = ctx.core.lock();
                    let title = st.pty_reg.terminals.get(&tid).map(|t| t.title.clone()).unwrap_or_default();
                    let lines: Vec<String> = st
                        .screens
                        .get(&tid)
                        .map(|s| {
                            let txt = crate::stitch::text(&s.screen_rows());
                            let all: Vec<String> = txt.lines().map(str::to_string).collect();
                            all[all.len().saturating_sub(20)..].to_vec()
                        })
                        .unwrap_or_default();
                    (title, lines)
                };
                if !tail_lines.is_empty() {
                    let verdict = crate::ai::classify_terminal_state(
                        &ctx.core.ai,
                        crate::ai::ClassifyTerminalStateParams {
                            on: None,
                            program: Some(ctx.sub_agent_name.clone()),
                            raw_title,
                            tail_lines,
                            last_user_prompt: Some(ctx.task_title.clone()),
                            language: None,
                        },
                    )
                    .await;
                    if verdict.accepted && verdict.state.as_deref() == Some("working") {
                        ai_working_continuations += 1;
                        initial_pty_seq = cur_mark.pty_printed;
                        prev_mark = cur_mark;
                        last_progress_at = Instant::now();
                        continue;
                    }
                }
            }
            return ctx
                .core
                .wait_result(ctx.sub_target, true, "status", Some(Some("idle".into())));
        }

        let pty_recently_printed = cur_mark
            .pty_output_elapsed_ms
            .is_some_and(|ms| Duration::from_millis(ms) < slice_dur);
        let mark_advanced = cur_mark.transcript_entries != prev_mark.transcript_entries
            || cur_mark.last_entry_bytes != prev_mark.last_entry_bytes
            || cur_mark.last_entry_ts != prev_mark.last_entry_ts
            || cur_mark.usage_tokens != prev_mark.usage_tokens
            || cur_mark.status_ms != prev_mark.status_ms
            || cur_mark.pty_printed != prev_mark.pty_printed
            || pty_recently_printed;

        if mark_advanced {
            prev_mark = cur_mark;
            last_progress_at = Instant::now();
            continue;
        }

        // In default unlimited mode (`explicit_stall.is_none()`), a live child subprocess under an ACP/PTY
        // sub-agent (e.g. a quiet multi-minute `cargo test` or build) counts as active work.
        if explicit_stall.is_none() && pid_has_active_children(sub_pid) {
            last_progress_at = Instant::now();
            continue;
        }

        if last_progress_at.elapsed() >= stall_limit {
            return wait_res;
        }
    }
}

async fn finalize_dispatch(
    ctx: DispatchFinalizeCtx,
    _guard: tokio::sync::OwnedMutexGuard<()>,
) -> PairDispatchResult {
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
        pending_permission,
        pending_question,
        sub_live,
        post_ctx_usage,
        turn_outcome,
    ) = match ctx.sub_target {
        TargetKey::Agent(sub_id) => {
            let outcome = {
                let mut map = ctx.core.pair.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
                map.remove(&(sub_id, ctx.after_turn.saturating_add(1)))
                    .or_else(|| map.remove(&(sub_id, ctx.after_turn)))
                    .unwrap_or_default()
            };
            let st = ctx.core.lock();
            let reply = st.transcripts.get(&sub_id).map(|t| t.render(None, true).0).unwrap_or_default();
            let a = st.reg.agents.get(&sub_id);
            (
                reply,
                a.and_then(|a| a.pending_permission.clone()),
                a.and_then(|a| a.pending_question.clone()),
                a.is_some_and(is_acp_sub_healthy),
                a.and_then(|a| a.context_usage),
                outcome,
            )
        }
        TargetKey::Terminal(sub_tid) => {
            extract_cli_sub_post_turn(&ctx, sub_tid, &wait_res, is_timeout).await
        }
    };
    let (sub_reply, _) = truncate_utf8(sub_reply_raw.trim(), MAX_SUB_REPLY_BYTES);

    let is_cancelled = !is_timeout && turn_outcome.cancelled;
    let is_blocked = !is_timeout
        && !is_cancelled
        && (wait_res.status.as_deref() == Some("blocked")
            || pending_permission.is_some()
            || pending_question.is_some());
    let is_error = !is_timeout
        && !is_cancelled
        && (wait_res.status.as_deref() == Some("error") || (!sub_live && wait_res.exit_code != Some(0)));

    // Capture post-dispatch checkpoint & diff (even on timeout/cancelled/error if pre_ref exists, so main can inspect/rollback).
    let mut post_ref: Option<String> = None;
    let mut files: Vec<CheckpointFileStat> = Vec::new();
    let mut diff_excerpt = String::new();
    let mut diff_truncated = false;
    if let Some(ref pre) = ctx.pre_ref {
        let cwd_bg = ctx.cwd.clone();
        let pre_bg = pre.clone();
        let post_name = pair_checkpoint_ref(&ctx.session_slug, &ctx.main_addr, &ctx.dispatch_id, "post");
        if let Ok(Some((post, diff))) =
            tokio::task::spawn_blocking(move || -> Option<(String, checkpoint::CheckpointDiff)> {
                let repo = checkpoint::probe_repo(Path::new(&cwd_bg))?;
                checkpoint::capture_checkpoint(&repo, &post_name).ok()?;
                let d = checkpoint::diff_checkpoints(&repo, 0, 1, &pre_bg, &post_name).ok()?;
                Some((post_name, d))
            })
            .await
        {
            post_ref = Some(post);
            files = diff.files;
            let (excerpt, trunc) = build_review_diff_excerpt(&diff.patch, MAX_DIFF_EXCERPT_BYTES);
            diff_excerpt = excerpt;
            diff_truncated = trunc || diff.truncated;
        }
    }

    let unhinted_files = compute_unhinted_files(&files, &ctx.files_hint);

    // Run optional independent verification command when the turn completed without block/timeout/cancelled/error.
    let verify = if !is_blocked && !is_timeout && !is_error && !is_cancelled {
        if let Some(cmd) = ctx.verify_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(run_verify_command(&ctx.cwd, cmd).await)
        } else {
            None
        }
    } else {
        None
    };

    let verify_failed = verify.as_ref().is_some_and(|v| !v.ok);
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
    } else {
        "done"
    };
    let next_pair_status = match status_str {
        "blocked" => PairStatus::Blocked,
        "error" => PairStatus::Error,
        _ => PairStatus::Ready,
    };

    // Assemble per-turn token usage telemetry.
    let mut turn_usage = turn_outcome.usage;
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

    ctx.core.pair.update_binding_state(&ctx.core, &ctx.main_addr, |b| {
        b.status = next_pair_status;
        b.active_dispatch_id = None;
        b.total_dispatches = b.total_dispatches.saturating_add(1);
        if !turn_usage.is_empty() {
            b.total_usage.accumulate(&turn_usage);
        }
        match status_str {
            "done" => b.consecutive_failures = 0,
            "verify_failed" | "timeout" | "error" => {
                b.consecutive_failures = b.consecutive_failures.saturating_add(1);
            }
            _ => {}
        }
        consecutive_failures = b.consecutive_failures;
        let breaker_tripped = consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT;
        let summary_source = turn_outcome.summary_reply.as_deref().unwrap_or(&sub_reply);
        final_summary = build_dispatch_summary(
            status_str,
            &files,
            &unhinted_files,
            verify.as_ref(),
            breaker_tripped,
            summary_source,
        );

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
        let rec = PairDispatchRecord {
            id: ctx.dispatch_id.clone(),
            task_title: ctx.task_title.clone(),
            task: ctx.task.clone(),
            sub_addr: Some(ctx.sub_addr.clone()),
            pre_ref: ctx.pre_ref.clone(),
            post_ref: post_ref.clone(),
            files: files.clone(),
            unhinted_files: unhinted_files.clone(),
            verify: verify.clone(),
            usage: usage_opt.clone(),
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
        b.last_active_ms = finished_ms;
        b.updated_ms = finished_ms;
    });

    if !evicted_refs.is_empty() {
        spawn_delete_pair_refs(ctx.cwd.clone(), evicted_refs);
    }

    PairDispatchResult {
        dispatch_id: ctx.dispatch_id,
        main_addr: ctx.main_addr,
        sub_addr: ctx.sub_addr,
        status: status_str.into(),
        summary: final_summary,
        sub_reply,
        files,
        unhinted_files,
        diff_excerpt,
        diff_truncated,
        verify,
        usage: usage_opt,
        consecutive_failures,
        circuit_breaker_tripped: consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT,
        pre_ref: ctx.pre_ref,
        post_ref,
        checkpoint_skipped: ctx.checkpoint_skipped,
        pending_permission,
        pending_question,
        elapsed_ms,
    }
}

fn compute_unhinted_files(files: &[CheckpointFileStat], hints: &[String]) -> Vec<String> {
    let clean_hints: Vec<String> = hints
        .iter()
        .map(|h| h.trim().replace('\\', "/").trim_start_matches("./").trim_matches('/').to_string())
        .filter(|h| !h.is_empty())
        .collect();
    if clean_hints.is_empty() || files.is_empty() {
        return Vec::new();
    }
    files
        .iter()
        .map(|f| f.path.trim().replace('\\', "/").trim_start_matches("./").to_string())
        .filter(|path| !clean_hints.iter().any(|hint| file_matches_hint(path, hint)))
        .collect()
}

fn file_matches_hint(path: &str, hint: &str) -> bool {
    if path == hint {
        return true;
    }
    if path.strip_prefix(hint).is_some_and(|rest| rest.starts_with('/')) {
        return true;
    }
    if !hint.contains('/') && !hint.contains('*') && !hint.contains('?') {
        return path.rsplit('/').next() == Some(hint);
    }
    if hint.contains('*') || hint.contains('?') {
        return glob_matches(hint.as_bytes(), path.as_bytes());
    }
    false
}

fn glob_matches(pat: &[u8], text: &[u8]) -> bool {
    if pat.is_empty() {
        return text.is_empty();
    }
    if pat.starts_with(b"**") {
        let mut rest = &pat[2..];
        if rest.first() == Some(&b'/') {
            rest = &rest[1..];
        }
        if glob_matches(rest, text) {
            return true;
        }
        return !text.is_empty() && glob_matches(pat, &text[1..]);
    }
    match pat[0] {
        b'*' => {
            if glob_matches(&pat[1..], text) {
                return true;
            }
            !text.is_empty() && text[0] != b'/' && glob_matches(pat, &text[1..])
        }
        b'?' => !text.is_empty() && text[0] != b'/' && glob_matches(&pat[1..], &text[1..]),
        ch => !text.is_empty() && text[0] == ch && glob_matches(&pat[1..], &text[1..]),
    }
}

fn collect_record_refs(rec: &PairDispatchRecord, out: &mut Vec<String>) {
    if let Some(ref r) = rec.pre_ref {
        out.push(r.clone());
    }
    if let Some(ref r) = rec.post_ref {
        out.push(r.clone());
    }
}

fn spawn_delete_pair_refs(cwd: String, refs: Vec<String>) {
    if refs.is_empty() {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(move || {
            if let Some(repo) = checkpoint::probe_repo(Path::new(&cwd)) {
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

fn build_dispatch_summary(
    status: &str,
    files: &[CheckpointFileStat],
    unhinted_files: &[String],
    verify: Option<&PairVerifyResult>,
    breaker_tripped: bool,
    sub_reply: &str,
) -> String {
    let mut parts = Vec::new();
    match status {
        "done" | "verify_failed" => parts.push(format!("{} file(s) changed", files.len())),
        "blocked" => parts.push("sub-agent blocked awaiting approval/answer".into()),
        "timeout" => parts.push("dispatch timed out (sub-agent stalled/interrupted)".into()),
        "cancelled" => parts.push("dispatch cancelled (interrupted)".into()),
        _ => parts.push("sub-agent encountered an error".into()),
    }
    if !unhinted_files.is_empty() {
        parts.push(format!("{} file(s) outside files_hint ({})", unhinted_files.len(), unhinted_files.join(", ")));
    }
    if let Some(v) = verify {
        parts.push(if v.ok {
            "verify passed".into()
        } else if let Some(code) = v.exit_code {
            format!("verify failed (exit {code})")
        } else {
            "verify failed".into()
        });
    }
    if breaker_tripped {
        parts.push("CIRCUIT BREAKER: >=2 consecutive failures — rollback and finish in main session".into());
    }
    if let Some(first) = sub_reply.lines().map(str::trim).find(|l| !l.is_empty()) {
        let brief: String = first.chars().take(120).collect();
        parts.push(brief);
    }
    parts.join(" · ")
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
        let is_pair_sub = a.labels.get("pair.role").is_some_and(|v| v == "sub");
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
        let is_pair_sub = t.labels.get("pair.role").is_some_and(|v| v == "sub");
        let main_matches = t.labels.get("pair.main").map(|m| m.rsplit_once('/').map_or(m.as_str(), |(_, tail)| tail))
            == Some(main_local);
        let tk = TargetKey::Terminal(t.id());
        if is_pair_sub && main_matches && !out.contains(&tk) {
            out.push(tk);
        }
    }
    out
}

/// Extracts post-turn reply, synthesized permission/question prompt (via Core AI when blocked),
/// liveness, and structured/distilled token telemetry for a background PTY CLI sub-agent (`t*`).
async fn extract_cli_sub_post_turn(
    ctx: &DispatchFinalizeCtx,
    sub_tid: u32,
    wait_res: &WaitResult,
    is_timeout: bool,
) -> (
    String,
    Option<PublicPermission>,
    Option<PublicQuestion>,
    bool,
    Option<crate::acp::proto::AcpContextUsage>,
    SubTurnOutcome,
) {
    // Brief flush window if the PTY process just exited.
    let just_exited = ctx.core.lock().pty_reg.terminals.get(&sub_tid).is_some_and(|t| !t.is_live());
    if just_exited {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let (
        snap_opt,
        pinned_tr_path,
        pinned_kind,
        raw_screen,
        raw_title,
        sub_live,
        existing_status,
        status_msg,
        exit_code,
        exit_signal,
        last_interrupt_ms,
    ) = {
        let mut st = ctx.core.lock();
        let screen_txt = st
            .screens
            .get(&sub_tid)
            .map(|s| crate::stitch::text(&s.screen_rows()))
            .filter(|s| !s.trim().is_empty())
            .or_else(|| ctx.core.screen_text(&st, sub_tid))
            .unwrap_or_default();
        let (snap, tr_path, tr_kind) = if let Some(t) = st.pty_reg.terminals.get(&sub_tid).cloned() {
            let mut s = crate::pty_transcript::snapshot_from_terminal(&t, None);
            crate::pty_transcript::populate_session_affinity(&mut s, &t.address, &ctx.core, &mut st);
            let tc = ctx.core.target_checkpoints(&mut st, &t.address);
            if s.agent_hint.is_none() {
                s.agent_hint = tc.cli_kind.clone();
            }
            (Some(s), tc.cli_transcript_path, tc.cli_kind)
        } else {
            (None, None, None)
        };
        let t = st.pty_reg.terminals.get(&sub_tid);
        let live = t.is_some_and(|t| is_pty_sub_healthy(t, ctx.custom_argv));
        let title = t.map(|t| t.title.clone()).unwrap_or_default();
        let st_state = t.and_then(|t| t.status.as_ref().map(|s| s.state.clone()));
        let st_msg = t.and_then(|t| t.status.as_ref().map(|s| s.msg.clone())).unwrap_or_default();
        let e_code = t.and_then(|t| t.exit_code);
        let e_sig = t.and_then(|t| t.signal);
        let int_ms = st.pty_interrupted_ms.get(&sub_tid).copied();
        (snap, tr_path, tr_kind, screen_txt, title, live, st_state, st_msg, e_code, e_sig, int_ms)
    };

    // 1. Prefer deterministic structured JSONL transcript extraction (`claude`, `codex`, `agy`, `qwen`, `grok`, `pi`, `cursor`, `zcode`).
    let mut transcript_reply: Option<String> = None;
    let mut summary_reply_hint: Option<String> = None;
    let mut post_ctx_usage: Option<crate::acp::proto::AcpContextUsage> = None;
    if snap_opt.is_some() || pinned_tr_path.is_some() {
        let created_floor = ctx.created_ms.saturating_sub(2_000);
        let agent_name_fallback = ctx.sub_agent_name.clone();
        if let Ok((entries, meta)) = tokio::task::spawn_blocking(move || {
            if let Some(ref tp) = pinned_tr_path {
                let p = Path::new(tp);
                if p.is_file() {
                    let hint = pinned_kind.as_deref().or(Some(agent_name_fallback.as_str()));
                    let res = crate::pty_transcript::extract_transcript_from_path(p, hint);
                    if !res.0.is_empty() || res.1.is_some() {
                        return res;
                    }
                }
            }
            match snap_opt {
                Some(snap) => crate::pty_transcript::extract_transcript(&snap),
                None => (Vec::new(), None),
            }
        })
        .await
        {
            if let Some(m) = meta {
                post_ctx_usage = m.context_usage;
            }
            let recent_assistant: Vec<&str> = entries
                .iter()
                .rev()
                .take_while(|e| !matches!(e, crate::transcript::Entry::User { .. }))
                .filter_map(|e| match e {
                    crate::transcript::Entry::Assistant { text, ts_ms, .. }
                        if !text.trim().is_empty() && (*ts_ms == 0 || *ts_ms >= created_floor) =>
                    {
                        Some(text.trim())
                    }
                    _ => None,
                })
                .collect();
            if !recent_assistant.is_empty() {
                // `recent_assistant` is in reverse chronological order, so index 0 is the final
                // assistant message block (ideal for concise summary rather than opening narration).
                summary_reply_hint = Some(recent_assistant[0].to_string());
                let mut chronological = recent_assistant;
                chronological.reverse();
                transcript_reply = Some(chronological.join("\n\n"));
            }
        }
    }

    // 2. Check / arbitrate interactive `blocked` prompts on live CLI sub-agents (`[y/n]` permissions or clarifying questions).
    let mut pending_perm: Option<PublicPermission> = None;
    let mut pending_q: Option<PublicQuestion> = None;
    let mut effective_blocked = wait_res.status.as_deref() == Some("blocked") || existing_status.as_deref() == Some("blocked");
    let mut blocked_kind: Option<String> = None;
    let mut blocked_summary: Option<String> = (!status_msg.trim().is_empty()).then(|| status_msg.clone());
    let mut inferred_keys: (Option<String>, Option<String>) = (None, None);

    if !is_timeout && sub_live {
        let lines: Vec<String> = raw_screen.lines().map(str::to_string).collect();
        let tail_lines = lines[lines.len().saturating_sub(20)..].to_vec();
        if !tail_lines.is_empty() && ctx.core.ai.status_arbitration_enabled() {
            let verdict = crate::ai::classify_terminal_state(
                &ctx.core.ai,
                crate::ai::ClassifyTerminalStateParams {
                    on: None,
                    program: Some(ctx.sub_agent_name.clone()),
                    raw_title,
                    tail_lines,
                    last_user_prompt: Some(ctx.task_title.clone()),
                    language: None,
                },
            )
            .await;
            if verdict.accepted && verdict.state.as_deref() == Some("blocked") {
                effective_blocked = true;
                blocked_kind = verdict.kind;
                if verdict.summary.is_some() {
                    blocked_summary = verdict.summary;
                }
                inferred_keys = (verdict.approve_key, verdict.deny_key);
            }
        }
        // Heuristic `[y/n]` fallback when Core AI is disabled/unconfigured:
        // triggers either when the terminal explicitly reported `blocked` or when its last visible line ends with `[y/n]` / `(y/n)`.
        if inferred_keys.0.is_none() {
            let bottom = crate::ai::strip_tui_chrome_fallback(&raw_screen, 6);
            let last_lower = bottom
                .lines()
                .last()
                .unwrap_or("")
                .trim_end_matches([':', '>', '?', ' '])
                .to_ascii_lowercase();
            let bottom_lower = bottom.to_ascii_lowercase();
            let trailing_yn = last_lower.ends_with("[y/n]") || last_lower.ends_with("(y/n)");
            if trailing_yn || (effective_blocked && (bottom_lower.contains("[y/n]") || bottom_lower.contains("(y/n)"))) {
                effective_blocked = true;
                blocked_kind.get_or_insert_with(|| "permission".into());
                inferred_keys = (Some("y".into()), Some("n".into()));
            }
        }
    }

    if !is_timeout && sub_live && effective_blocked {
        let prompt_desc = blocked_summary
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                let tail = crate::ai::strip_tui_chrome_fallback(&raw_screen, 4);
                if tail.is_empty() {
                    format!("CLI sub-agent {} is awaiting interactive input", ctx.sub_addr)
                } else {
                    tail.lines().last().unwrap_or("Awaiting confirmation").chars().take(120).collect()
                }
            });
        let req_id = format!("pty-{}", ctx.dispatch_id);
        if blocked_kind.as_deref() == Some("question") {
            let pq = PublicQuestion {
                request_id: req_id,
                session_id: ctx.sub_addr.clone(),
                tool_call_id: None,
                title: prompt_desc.clone(),
                questions: vec![PublicQuestionItem {
                    id: "answer".into(),
                    header: None,
                    question: prompt_desc,
                    multi_select: false,
                    required: true,
                    allow_custom: true,
                    custom_field_id: None,
                    other_sentinel: None,
                    field_type: "text".into(),
                    default_value: None,
                    options: Vec::new(),
                }],
            };
            if let Some(t) = ctx.core.lock().pty_reg.terminals.get_mut(&sub_tid) {
                t.pending_question = Some(pq.clone());
            }
            pending_q = Some(pq);
        } else {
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
                    name: format!("Deny ({no_k})"),
                    kind: "reject_once".into(),
                });
            }
            let pp = PublicPermission {
                request_id: req_id,
                session_id: ctx.sub_addr.clone(),
                title: prompt_desc,
                kind: blocked_kind.or_else(|| Some("permission".into())),
                options,
            };
            if let Some(t) = ctx.core.lock().pty_reg.terminals.get_mut(&sub_tid) {
                t.pending_permission = Some(pp.clone());
                t.pending_perm_keys = Some(inferred_keys);
            }
            pending_perm = Some(pp);
        }
    }

    // 3. Fallback to Core AI `pair_cli_digest` (or 0ms TUI-chrome stripper) when no structured JSONL transcript exists.
    let mut outcome = SubTurnOutcome { summary_reply: summary_reply_hint, ..SubTurnOutcome::default() };
    // Detect external `h2 interrupt` cancellation (excluding internal `pair steer` interrupts).
    if !is_timeout
        && sub_live
        && pending_perm.is_none()
        && pending_q.is_none()
        && let Some(int_ms) = last_interrupt_ms
        && int_ms >= ctx.created_ms
        && ctx.core.pair.last_steer_interrupt_ms(&ctx.main_addr).is_none_or(|s| int_ms > s.saturating_add(200))
    {
        outcome.cancelled = true;
    }

    let mut final_reply = if let Some(clean) = transcript_reply {
        clean
    } else if !sub_live {
        // When the CLI process exited/crashed (e.g. non-zero exit code), extract deterministic tail
        // diagnostics from the persisted screen snapshot so errors are never hidden behind an empty reply.
        let tail = crate::ai::strip_tui_chrome_fallback(&raw_screen, 10);
        let exit_tag = match (exit_code, exit_signal) {
            (Some(c), _) => format!("exit_code={c}"),
            (None, Some(sig)) => format!("signal={sig}"),
            _ => "exited".into(),
        };
        if tail.trim().is_empty() {
            format!("CLI sub-agent {} terminated ({exit_tag})", ctx.sub_addr)
        } else {
            format!("CLI sub-agent {} terminated ({exit_tag}):\n{}", ctx.sub_addr, tail.trim())
        }
    } else {
        let distilled = crate::ai::distill_cli_pair_reply(
            &ctx.core.ai,
            Some(&ctx.sub_agent_name),
            &ctx.task,
            &raw_screen,
            None,
        )
        .await;
        if let Some(toks) = distilled.tokens_used {
            outcome.usage.context_used = toks;
        }
        if let Some(cost) = distilled.cost_usd {
            outcome.usage.cost_usd = Some(cost);
        }
        distilled.reply
    };

    if !sub_live && final_reply.trim().is_empty() {
        final_reply = format!("CLI sub-agent {} exited unexpectedly (exit_code={:?})", ctx.sub_addr, exit_code);
    }

    (final_reply, pending_perm, pending_q, sub_live, post_ctx_usage, outcome)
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
        };
        let summary = build_dispatch_summary("verify_failed", &[], &[], Some(&failed), false, "Final summary line\nDetails");
        assert!(summary.contains("verify failed (exit 1)"), "summary: {summary}");
        assert!(!summary.contains("Some("), "must not leak Option Debug format: {summary}");
        assert!(summary.contains("Final summary line"), "summary: {summary}");

        let failed_none = PairVerifyResult { exit_code: None, ..failed };
        let summary_none = build_dispatch_summary("verify_failed", &[], &[], Some(&failed_none), false, "");
        assert!(summary_none.contains("verify failed"), "summary: {summary_none}");
        assert!(!summary_none.contains("None"), "summary: {summary_none}");
    }
}
