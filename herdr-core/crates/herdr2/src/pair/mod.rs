//! Pair Mode runtime: 1-to-1 Master (`t*` or `a*`) <-> Sub-Agent (headless ACP `a*` by default,
//! or background PTY CLI `t*` when `spec.kind` is `cli`) collaboration.
//!
//! Provides eagerly started (with deprecated lazy compatibility), warm-reused sub-agents with automatic Git Ref checkpoints,
//! optional first-turn distilled context sync, incremental diff
//! extraction, one-click rollback, and reactive label mirroring onto the parent session.
//! An optional independent Reviewer agent (`spec.reviewer`) audits completed
//! dispatches with an N-round circuit breaker before fixes hand off to the main agent.

mod acknowledge;
mod acp_turn;
mod async_notice;
mod attempt;
mod cli_startup;
use cli_startup::*;
mod binding_ops;
mod bindings;
pub(crate) mod cli_telemetry;
mod context;
pub(crate) mod context_ops;
mod gc;
pub(crate) mod guard;
mod history;
mod inspect;
mod provider;
mod recovery;
pub(crate) mod report;
pub(crate) mod resume;
mod retention;
mod sessions;

pub(crate) mod diff_parse;
mod dispatch;
mod eligibility;
pub(crate) use eligibility::MANUAL_CLI_MESSAGE;
pub mod dialogue;
mod evidence;
mod explore;
mod explore_env;
mod finalize;
pub(crate) mod insights;
pub(crate) mod live_status;
pub mod mailbox;
pub(crate) mod mcp_tool;
pub(crate) mod meter;
pub(crate) mod patch_file;
pub(crate) mod prompts;
pub(crate) mod rebase;
pub(crate) mod receipt;
mod receipt_channel;
pub(crate) mod reviewer;
pub(crate) mod reviewer_access;
pub(crate) mod reviewer_parse;
pub(crate) mod rollback;
mod scope;
mod settle;
pub(crate) mod sizing;
pub(crate) mod slice;
mod stage;
mod steer;
pub mod store;
mod takeover;
pub(crate) mod task_record;
pub(crate) mod telemetry;
pub mod types;
pub mod verification;
pub(crate) mod verify;

pub(crate) use acknowledge::{custom_hook_settings, hook_failure_newer};
pub use types::{is_pair_child_label, is_pair_child_role};

use crate::api::run::{PairCliSpawnSpec, PairSpawnSpec, spawn_pair_agent, spawn_pair_cli_terminal};
use crate::checkpoint::{self, CheckpointFileStat};
use crate::paths::Paths;
use crate::permissions::{PublicPermission, PublicPermissionOption};
use crate::rpc::RpcError;
use crate::runtime::{Core, TargetKey, now_ms};
use prompts::*;
use serde_json::json;
use stage::ActiveStage;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use store::{
    StateLoadStatus, config_path_from_core_config, load_config, load_state_with_status, resolve_default_sub,
    save_config, save_state, state_path_from_state_dir,
};
pub(crate) mod integration;
pub(crate) mod isolation;
use acp_turn::{
    AcpTurnLedger, acp_transcript_cursor, extract_acp_turn_slice, span_outcome_view, take_acp_turn_span_outcome,
    take_acp_turn_span_outcomes,
};
use telemetry::{extract_cli_sub_post_turn, wait_while_sub_working};
use types::*;
use verify::*;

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
    "pair.error",
    "pair.phase",
    "pair.takeover",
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

#[derive(Clone, Debug)]
struct MidTurnBindPending {
    binding_epoch: u64,
    expected_session_id: Option<String>,
}

/// Core-owned Pair Mode runtime.
pub struct PairRuntime {
    config_path: PathBuf,
    state_path: PathBuf,
    session_slug: String,
    state_load_status: StateLoadStatus,
    inner: Mutex<PairInner>,
    startup_prompts: Mutex<HashMap<String, tokio::sync::oneshot::Sender<bool>>>,
    dispatch_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    checkout_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    sub_usage_turns: Mutex<HashMap<(u32, u64), SubTurnOutcome>>,
    stages: Mutex<HashMap<String, ActiveStage>>,
    pre_inv_dedup: Mutex<HashMap<String, PreInvDedup>>,
    /// New-binding epochs eligible for one mid-turn tool-hook binding notice, keyed by main.
    mid_turn_bind_pending: Mutex<HashMap<String, MidTurnBindPending>>,
    /// Binding epoch for which an automatic ACP mid-turn bind notice was queued, keyed by main.
    mid_turn_notices: Mutex<HashMap<String, u64>>,
    /// Runtime-only anti-amnesia, PreToolUse guardrail, bypass, and post-turn drift state.
    guard: Mutex<HashMap<String, guard::PairGuardState>>,
    mail_changed: tokio::sync::Notify,
    event_seq: AtomicU64,
}

impl PairRuntime {
    pub fn open(paths: &Paths) -> io::Result<Arc<Self>> {
        let config_path = config_path_from_core_config(&paths.config);
        let state_path = state_path_from_state_dir(&paths.state);
        let config = load_config(&config_path);
        let (state, state_load_status) = load_state_with_status(&state_path);
        explore_env::sweep(&paths.state.join("pair/explore"), &state);
        // Clean abandoned checkouts created by older Core versions.
        explore_env::sweep(&paths.state.join("pair/verify"), &state);
        let session_raw =
            paths.state.file_name().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("default");
        let session_slug = checkpoint::slug_segment(session_raw);
        Ok(Arc::new(Self {
            config_path,
            state_path,
            session_slug,
            state_load_status,
            inner: Mutex::new(PairInner { config, state }),
            startup_prompts: Mutex::new(HashMap::new()),
            dispatch_locks: Mutex::new(HashMap::new()),
            checkout_locks: Mutex::new(HashMap::new()),
            sub_usage_turns: Mutex::new(HashMap::new()),
            stages: Mutex::new(HashMap::new()),
            pre_inv_dedup: Mutex::new(HashMap::new()),
            mid_turn_bind_pending: Mutex::new(HashMap::new()),
            mid_turn_notices: Mutex::new(HashMap::new()),
            guard: Mutex::new(HashMap::new()),
            mail_changed: tokio::sync::Notify::new(),
            event_seq: AtomicU64::new(0),
        }))
    }

    /// Starts the periodic idle-TTL reaper that hibernates unused paired sub-agent processes
    /// while preserving their `PairBinding` so the next dispatch transparently re-spawns/claims.
    pub fn start_reaper(core: &Arc<Core>) {
        // Core startup reconciliation runs before Tokio exists.
        core.pair.schedule_retirement(core);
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
                core.pair.sweep_retired(&core).await;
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
                    let sub_addr = b.sub_addr.clone().unwrap_or_default();
                    let harvested = {
                        let st = core.lock();
                        resume::harvest_from_binding(&core.paths.state, &st, b)
                    };
                    let Some(b) = inner.state.bindings.get_mut(&main_addr) else {
                        continue;
                    };
                    if b.sub_addr.as_deref() != Some(sub_addr.as_str()) {
                        continue;
                    }
                    b.sub_addr = None;
                    if let Some(harvested) = harvested {
                        b.sub_resume = Some(harvested);
                    }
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
        self.mail_changed.notify_waiters();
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

    pub(super) fn checkout_lock_for(&self, path: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.checkout_locks.lock().unwrap_or_else(|p| p.into_inner());
        locks.entry(path.to_string()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }

    pub(super) fn state_load_status(&self) -> StateLoadStatus {
        self.state_load_status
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
            if let Some(mode) = p.guard_mode {
                inner.config.guard_mode = mode;
            }
            if let Some(mode) = p.split_guard_mode {
                inner.config.split_guard_mode = mode;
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

    /// Transactional state update: clones state, applies `f`, persists `state.json`, and commits
    /// to memory ONLY if persistence succeeds (N5). Returns `Ok(true)` if the binding existed and
    /// was saved, `Ok(false)` if the binding was absent, or `Err` without mutating in-memory state.
    fn try_update_binding_state<F: FnOnce(&mut PairBinding)>(
        &self,
        core: &Core,
        main_addr: &str,
        f: F,
    ) -> Result<bool, RpcError> {
        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if !inner.state.bindings.contains_key(main_addr) {
                return Ok(false);
            }
            let mut next = inner.state.clone();
            let snap = {
                let b = next.bindings.get_mut(main_addr).expect("checked contains_key");
                f(b);
                b.clone()
            };
            save_state(&self.state_path, &next)
                .map_err(|e| RpcError::internal(format!("cannot persist pair state.json: {e}")))?;
            inner.state = next;
            snap
        };
        sync_main_labels(core, main_addr, Some(&updated));
        self.notify_change(core);
        Ok(true)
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
    reviewer_access::validate(spec)?;
    if spec.agent.trim().is_empty() && (spec.kind != PairSubKind::Cli || spec.argv.is_empty()) {
        return Err(RpcError::invalid_params(
            "pair sub-agent requires `agent` (CLI preset), or `argv` when kind is `cli`",
        ));
    }
    if let Some(rev) = spec.active_reviewer()
        && rev.agent.trim().is_empty()
        && (rev.kind != PairSubKind::Cli || rev.argv.is_empty())
    {
        return Err(RpcError::invalid_params(
            "pair reviewer requires `agent` (CLI preset), or `argv` when reviewer kind is `cli`",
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
    let has_fields = p.reviewer_access.is_some()
        || p.reviewer_agent.is_some()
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
    if let Some(access) = p.reviewer_access {
        rev.access = access;
    }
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
            if eligibility::manual_cli(&st, id) {
                return Err(eligibility::manual_cli_error());
            }
            let cli_kind = crate::pty_adapters::detect_terminal_pair_cli_kind(&st, id);
            if !cli_kind.supports_pair() {
                return Err(RpcError::new(
                    "unsupported",
                    format!(
                        "terminal {} runs an unsupported CLI for Pair Mode (supported CLIs: claude, codebuddy, codex, agy, zcode, dsh-tui; or use an ACP session)",
                        t.address
                    ),
                    "click + (New agent or terminal) in Herdr2 and select a supported CLI or ACP agent",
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

fn pair_error_label(error: &str) -> String {
    let one_line = error.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= 240 {
        one_line
    } else {
        format!("{}…", one_line.chars().take(239).collect::<String>())
    }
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
            updates.push(("pair.error".into(), b.last_error.as_deref().map(pair_error_label)));
            let phase = if b.takeover.is_some() {
                "taken_over".to_string()
            } else if b.status != PairStatus::Ready {
                b.status.as_str().to_string()
            } else if let Some(wt) = b.active_worktree.as_deref()
                && let Some(rec) = b.history.iter().rev().find(|r| r.worktree.as_deref() == Some(wt))
                && matches!(
                    rec.status.as_str(),
                    "pending"
                        | "changes_requested"
                        | "verify_failed"
                        | "workspace_changed"
                        | "recovery_failed"
                        | "timeout"
                        | "error"
                        | "blocked"
                        | "rejected"
                )
            {
                rec.status.clone()
            } else {
                "ready".to_string()
            };
            updates.push(("pair.phase".into(), Some(phase)));
            updates.push(("pair.takeover".into(), b.takeover.as_ref().map(|_| "1".into())));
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
    task_id: String,
    task_title: String,
    task: String,
    files_hint: Vec<String>,
    verify_cmd: Option<String>,
    verification: Option<verification::PairVerificationSpec>,
    strict_files: bool,
    acceptance: Option<String>,
    constraints: Option<String>,
    out_of_scope: Option<String>,
    slice: Option<PairSliceSpec>,
    split_advisory: Option<sizing::PairSplitAdvisory>,
    pre_ref: Option<String>,
    checkpoint_skipped: bool,
    pre_context_used: u64,
    after_turn: u64,
    /// Monotonic ACP transcript cursor (`Transcript::cursor()`) captured right before this
    /// dispatch's prompt was sent: reply text and `turn_entries` are sliced from
    /// `entries_since(cursor)` so prior-task assistant blocks and edit tool calls never leak
    /// into this dispatch (N9) — and the slice survives `evict_old` history truncation.
    start_transcript_cursor: usize,
    /// Pre-send CLI transcript & `agent-host` usage boundary (byte offset, entry count, turn count,
    /// and exact wall-clock send timestamp). Refreshed before every CLI follow-up send so rapid
    /// (<2s) follow-ups never double-count the previous turn and timeless prior entries never bleed in.
    cli_boundary: cli_telemetry::CliTurnBoundary,
    stall_timeout_secs: f64,
    created_ms: u64,
    started_at: Instant,
    /// Active reviewer spec snapshot (None = no review for this dispatch).
    reviewer: Option<PairReviewerSpec>,
    /// Latest prior review result on the binding (used for rework-round prompt context).
    prior_review: Option<PairReviewResult>,
    /// Review round state captured at dispatch start (0 = clean subtask).
    prev_review_round: u32,
    prev_review_base_ref: Option<String>,
    /// Main turn for diagnostics. Only switching tasks resets a review handoff.
    main_turn: u64,
    /// Per-dispatch review policy (`--review auto|force|skip`).
    review_mode: PairReviewMode,
    /// v2 Git isolation context: the sub-agent executed in this detached worktree and all
    /// pinning happens there (None only for legacy in-flight dispatches).
    isolation: Option<isolation::IsolationCtx>,
    /// CLI-explore-only fast settle: root-report counter and PTY output counter snapshotted
    /// BEFORE this turn's prompt was sent. `None` on dispatch/reviewer/ACP waits, which keep
    /// their exact turn-advance semantics. `Some(base)` lets a reported CLI that finishes a
    /// turn without ever pulsing `working` (so `turn` never advances) settle on its own FRESH
    /// root `done` report — a word left over from an earlier turn never counts — with output
    /// baselined pre-send so an answer that lands before the wait starts still counts.
    explore_send_base: Option<ExploreSendBase>,
}

/// Pre-send baseline for the CLI-explore settle in `wait_while_sub_working`.
#[derive(Clone, Copy)]
pub(crate) struct ExploreSendBase {
    root_reports: u64,
    pty_seq: u64,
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
    isolation::release_candidates(b);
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

fn spawn_delete_all_pair_refs(pair: Arc<PairRuntime>, cwd: String, main_addr: String) {
    if cwd.trim().is_empty() {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            // A new binding may have created fresh refs under this same prefix.
            let guard = pair.dispatch_lock_for(&main_addr).lock_owned().await;
            if pair.inner.lock().unwrap_or_else(|p| p.into_inner()).state.bindings.contains_key(&main_addr) {
                return;
            }
            tokio::task::spawn_blocking(move || {
                let _guard = guard;
                if let Some(repo) = checkpoint::probe_repo(Path::new(&cwd)) {
                    let _ = checkpoint::delete_all_pair_refs(&repo, &pair.session_slug, &main_addr);
                }
            });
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
mod tests;
