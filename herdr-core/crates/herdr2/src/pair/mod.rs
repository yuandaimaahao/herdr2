//! Pair Mode runtime: 1-to-1 Master (`t*` or `a*`) <-> Sub-Agent (headless ACP `a*`) collaboration.
//!
//! Provides lazy-spawned, warm-reused ACP sub-agents with automatic Git Ref checkpoints,
//! optional first-turn distilled context sync, independent verify execution, incremental diff
//! extraction, one-click rollback, and reactive label mirroring onto the parent session.

pub mod store;
pub mod types;

use crate::api::run::{PairSpawnSpec, spawn_pair_agent};
use crate::checkpoint::{self, CheckpointFileStat};
use crate::paths::Paths;
use crate::rpc::RpcError;
use crate::runtime::{Core, TargetKey, now_ms};
use crate::wait::WaitSpec;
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
const PAIR_LABEL_KEYS: &[&str] = &[
    "pair.agent",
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

/// Core-owned Pair Mode runtime.
pub struct PairRuntime {
    config_path: PathBuf,
    state_path: PathBuf,
    session_slug: String,
    inner: Mutex<PairInner>,
    dispatch_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    event_seq: AtomicU64,
}

impl PairRuntime {
    pub fn open(paths: &Paths) -> io::Result<Arc<Self>> {
        let config_path = config_path_from_core_config(&paths.config);
        let state_path = state_path_from_state_dir(&paths.state);
        let config = load_config(&config_path);
        let state = load_state(&state_path);
        let session_raw = paths
            .state
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("default");
        let session_slug = checkpoint::slug_segment(session_raw);
        Ok(Arc::new(Self {
            config_path,
            state_path,
            session_slug,
            inner: Mutex::new(PairInner { config, state }),
            dispatch_locks: Mutex::new(HashMap::new()),
            event_seq: AtomicU64::new(0),
        }))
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
        let mut orphan_subs: Vec<u32> = Vec::new();
        let to_sync: Vec<(String, Option<PairBinding>)> = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let mut st = core.lock();
            let keys: Vec<String> = inner.state.bindings.keys().cloned().collect();
            let mut sync_list = Vec::new();
            for main_addr in keys {
                let main_exists = match TargetKey::parse(&main_addr) {
                    Some(TargetKey::Agent(id)) => st
                        .reg
                        .agents
                        .get(&id)
                        .is_some_and(|a| (a.is_live() || a.keep) && !is_trashed(&a.labels)),
                    Some(TargetKey::Terminal(id)) => st
                        .pty_reg
                        .terminals
                        .get(&id)
                        .is_some_and(|t| (t.is_live() || t.keep) && !is_trashed(&t.labels)),
                    None => false,
                };
                if !main_exists {
                    inner.state.pending_unbind_notices.remove(&main_addr);
                    if let Some(removed) = inner.state.bindings.remove(&main_addr) {
                        for sid in collect_live_pair_sub_ids(&st, &main_addr, removed.sub_addr.as_deref()) {
                            if !orphan_subs.contains(&sid) {
                                orphan_subs.push(sid);
                            }
                        }
                    }
                    changed = true;
                    continue;
                }
                if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                    let sub_alive = b
                        .sub_addr
                        .as_deref()
                        .and_then(crate::agents::parse_id)
                        .is_some_and(|sid| st.reg.agents.get(&sid).is_some_and(|a| a.is_live()));
                    if !sub_alive && b.sub_addr.is_some() {
                        b.sub_addr = None;
                        b.context_synced = false;
                        b.last_synced_main_turn = 0;
                        changed = true;
                    }
                    if b.status == PairStatus::Dispatching {
                        b.status = PairStatus::Ready;
                        b.active_dispatch_id = None;
                        changed = true;
                    }
                    sync_list.push((main_addr, Some(b.clone())));
                }
            }
            // Sweep any live paired sub-agents whose main session is already gone or trashed.
            for a in st.reg.agents.values() {
                if !a.is_live() || !a.labels.get("pair.role").is_some_and(|v| v == "sub") {
                    continue;
                }
                let Some(main_raw) = a.labels.get("pair.main") else {
                    continue;
                };
                let main_local = main_raw.rsplit_once('/').map_or(main_raw.as_str(), |(_, tail)| tail);
                let main_open = match TargetKey::parse(main_local) {
                    Some(TargetKey::Agent(id)) => st
                        .reg
                        .agents
                        .get(&id)
                        .is_some_and(|m| (m.is_live() || m.keep) && !is_trashed(&m.labels)),
                    Some(TargetKey::Terminal(id)) => st
                        .pty_reg
                        .terminals
                        .get(&id)
                        .is_some_and(|m| (m.is_live() || m.keep) && !is_trashed(&m.labels)),
                    None => false,
                };
                if !main_open && !orphan_subs.contains(&a.id()) {
                    orphan_subs.push(a.id());
                }
            }
            st.killing.extend(&orphan_subs);
            drop(st);
            if changed {
                self.persist_state_locked(&inner.state);
            }
            sync_list
        };
        for (main_addr, binding) in to_sync {
            sync_main_labels(core, &main_addr, binding.as_ref());
        }
        if !orphan_subs.is_empty()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let core = core.clone();
            handle.spawn(async move {
                core.kill(&orphan_subs).await;
            });
        }
    }

    /// Keeps pair bindings consistent when a main session or paired sub-agent closes/trashes,
    /// returning all live paired sub-agent IDs that should be terminated (already marked in `st.killing`).
    pub fn on_session_closed_collect(&self, core: &Core, address: &str) -> Vec<u32> {
        let local = address.rsplit_once('/').map_or(address, |(_, tail)| tail);
        let mut bound_sub_addr: Option<String> = None;
        let mut clear_main_labels: Option<String> = None;
        let mut update_main_labels: Option<(String, PairBinding)> = None;

        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let removed_notice = inner.state.pending_unbind_notices.remove(local);
            if let Some(removed) = inner.state.bindings.remove(local) {
                bound_sub_addr = removed.sub_addr;
                clear_main_labels = Some(local.to_string());
                self.persist_state_locked(&inner.state);
            } else {
                // Check if the closed address is any binding's sub-agent.
                for (main_addr, b) in inner.state.bindings.iter_mut() {
                    if b.sub_addr.as_deref() == Some(local) {
                        b.sub_addr = None;
                        b.context_synced = false;
                        b.last_synced_main_turn = 0;
                        if b.status == PairStatus::Blocked {
                            b.status = PairStatus::Ready;
                        }
                        b.updated_ms = now_ms();
                        update_main_labels = Some((main_addr.clone(), b.clone()));
                        break;
                    }
                }
                if update_main_labels.is_some() || removed_notice {
                    self.persist_state_locked(&inner.state);
                }
            }
        }

        // Collect all live paired sub-agents belonging to `local` (both the recorded `sub_addr`
        // and any extra live agents labeled `pair.role=sub` + `pair.main=<local>`).
        let kill_sub_ids: Vec<u32> = {
            let mut st = core.lock();
            let ids = collect_live_pair_sub_ids(&st, local, bound_sub_addr.as_deref());
            st.killing.extend(&ids);
            ids
        };

        if let Some(main_addr) = clear_main_labels {
            sync_main_labels(core, &main_addr, None);
            self.notify_change(core);
        }
        if let Some((main_addr, binding)) = update_main_labels {
            sync_main_labels(core, &main_addr, Some(&binding));
            self.notify_change(core);
        }
        kill_sub_ids
    }

    /// Keeps pair bindings consistent when a main session or paired sub-agent closes/trashes,
    /// terminating any live paired sub-agents asynchronously.
    pub fn on_session_closed(&self, core: &Arc<Core>, address: &str) {
        let kill_sub_ids = self.on_session_closed_collect(core, address);
        if !kill_sub_ids.is_empty()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let core = core.clone();
            handle.spawn(async move {
                core.kill(&kill_sub_ids).await;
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
            self.persist_config_locked(&inner.config)?;
            inner.config.clone()
        };
        self.notify_change(core);
        Ok(cfg)
    }

    pub async fn bind(&self, core: &Arc<Core>, p: PairBindParams) -> Result<PairBindingView, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, main_cwd) = resolve_main_target_checked(core, p.main.as_deref(), p.caller.as_deref(), true, true)?;
        let effective_cwd = p
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(main_cwd);

        let (binding, kill_old_sub) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.pending_unbind_notices.remove(&main_addr);
            let existing = inner.state.bindings.get(&main_addr).cloned();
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
                spec.dispatch_timeout_sec = to.clamp(10, 3600);
            }
            if let Some(sp) = p.system_prompt {
                let t = sp.trim().to_string();
                spec.system_prompt = (!t.is_empty()).then_some(t);
            }
            validate_sub_spec(&spec)?;

            // If core launch parameters changed and an old sub-agent exists, recycle it cleanly.
            let mut kill_old = None;
            let now = now_ms();
            let updated = if let Some(mut prev) = existing {
                let launch_changed = prev.spec.agent != spec.agent
                    || prev.spec.model != spec.model
                    || prev.spec.effort != spec.effort
                    || prev.spec.fast != spec.fast
                    || prev.spec.permissions != spec.permissions
                    || prev.spec.sandbox != spec.sandbox
                    || prev.spec.system_prompt != spec.system_prompt
                    || prev.cwd != effective_cwd;
                let spec_changed = prev.spec != spec || prev.cwd != effective_cwd;
                if launch_changed {
                    kill_old = prev.sub_addr.take().and_then(|s| crate::agents::parse_id(&s));
                    prev.context_synced = false;
                    prev.last_synced_main_turn = 0;
                }
                if spec_changed {
                    prev.binding_epoch = prev.binding_epoch.saturating_add(1).max(1);
                }
                prev.cwd = effective_cwd;
                prev.spec = spec;
                prev.status = PairStatus::Ready;
                prev.last_error = None;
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
                    bound_ms: now,
                    updated_ms: now,
                    history: Vec::new(),
                }
            };
            inner.state.bindings.insert(main_addr.clone(), updated.clone());
            self.persist_state_locked(&inner.state);
            (updated, kill_old)
        };

        if let Some(old_id) = kill_old_sub {
            let alive = core.lock().reg.agents.get(&old_id).is_some_and(|a| a.is_live());
            if alive {
                core.kill(&[old_id]).await;
            }
        }

        // Eagerly spawn the paired headless ACP sub-agent on bind (unless `lazy: true`)
        // so it immediately receives a dedicated `a*` agent ID and appears nested under its main agent.
        let final_binding = if !p.lazy {
            match self.ensure_sub_agent(core, &binding).await {
                Ok((sub_id, sub_addr, _)) => {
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
                            core.lock().killing.insert(sub_id);
                            core.kill(&[sub_id]).await;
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
        if let Some(b) = &removed
            && p.kill_sub
            && let Some(sub_addr) = &b.sub_addr
            && let Some(sub_id) = crate::agents::parse_id(sub_addr)
        {
            let alive = core.lock().reg.agents.get(&sub_id).is_some_and(|a| a.is_live());
            if alive {
                core.kill(&[sub_id]).await;
                killed_sub = Some(sub_addr.clone());
            }
        }
        sync_main_labels(core, &main_addr, None);
        if removed.is_some() {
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
        Ok(PairGetResult {
            main_addr,
            bound,
            binding: binding.map(|b| enrich_binding(core, b)),
            suggested_default,
        })
    }

    pub fn list(&self, core: &Core) -> PairListResult {
        let (bindings, config) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let list: Vec<PairBinding> = inner.state.bindings.values().cloned().collect();
            (list, inner.config.clone())
        };
        PairListResult {
            bindings: bindings.into_iter().map(|b| enrich_binding(core, b)).collect(),
            config,
        }
    }

    pub async fn reset(&self, core: &Arc<Core>, p: PairResetParams) -> Result<PairResetResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let (old_sub, updated) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get_mut(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            let old = b.sub_addr.take();
            b.context_synced = false;
            b.last_synced_main_turn = 0;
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
            && let Some(sub_id) = crate::agents::parse_id(&sub_addr)
        {
            let alive = core.lock().reg.agents.get(&sub_id).is_some_and(|a| a.is_live());
            if alive {
                core.kill(&[sub_id]).await;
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
        let sub_id = crate::agents::parse_id(&sub_addr)
            .ok_or_else(|| RpcError::internal(format!("invalid sub-agent address {sub_addr}")))?;
        let sent = core.send(sub_id, &p.text, p.interrupt, None, Some(&main_addr)).await?;
        Ok(PairSteerResult {
            main_addr,
            sub_addr,
            delivered: true,
            status: sent.status.unwrap_or_else(|| "working".into()),
        })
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
            let rec = found.ok_or_else(|| {
                RpcError::new("not_found", "no dispatch checkpoint diff found for this pair", "")
            })?;
            (b.cwd.clone(), rec)
        };
        let (Some(pre_ref), Some(post_ref)) = (rec.pre_ref.clone(), rec.post_ref.clone()) else {
            return Err(RpcError::new(
                "unavailable",
                format!("dispatch {} does not have checkpoint refs (non-git workspace or checkpoints disabled)", rec.id),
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

        let (files, patch, truncated) = if let Some(filter) = path_filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let filtered_files: Vec<CheckpointFileStat> =
                diff.files.into_iter().filter(|f| f.path == filter).collect();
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

        let (cwd, dispatch_id, pre_ref) = {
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
            (b.cwd.clone(), rec.id.clone(), pre_ref)
        };

        let cwd_bg = cwd.clone();
        let pre_bg = pre_ref.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let repo = checkpoint::probe_repo(Path::new(&cwd_bg))
                .ok_or_else(|| format!("workspace {cwd_bg} is not a Git repository"))?;
            if !checkpoint::ref_exists(&repo, &pre_bg) {
                return Err(format!("checkpoint ref {pre_bg} no longer exists"));
            }
            checkpoint::restore_checkpoint(&repo, &pre_bg, Some(Path::new(&cwd_bg)))
        })
        .await
        .map_err(|e| RpcError::internal(format!("rollback task failed: {e}")))?
        .map_err(|e| RpcError::internal(format!("rollback failed: {e}")))?;

        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                if let Some(rec) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                    rec.status = "rolled_back".into();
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
        let _guard = lock.try_lock_owned().map_err(|_| {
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

        // 1. Ensure live headless ACP sub-agent (lazy spawn / warm reuse).
        let (sub_id, sub_addr, freshly_spawned) = self.ensure_sub_agent(core, &binding).await?;

        // Guard against race: if main session closed or unbound while sub-agent was starting, kill it immediately.
        let still_bound = is_main_open(core, &main_addr)
            && self
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .state
                .bindings
                .contains_key(&main_addr);
        if !still_bound {
            core.lock().killing.insert(sub_id);
            core.kill(&[sub_id]).await;
            return Err(RpcError::new(
                "unavailable",
                format!("main session {main_addr} closed while dispatching to paired sub-agent"),
                "",
            ));
        }

        // Mark dispatching state immediately so UI pills turn active.
        self.update_binding_state(core, &main_addr, |b| {
            b.sub_addr = Some(sub_addr.clone());
            b.status = PairStatus::Dispatching;
            b.active_dispatch_id = Some(dispatch_id.clone());
            b.last_error = None;
            b.updated_ms = now_ms();
        });

        // 2. Turn-aware distilled context sync from main -> sub:
        //    - First dispatch (or freshly spawned sub-agent): up to 8 KiB context bootstrap.
        //    - Subsequent dispatches after new main conversation turns: up to 4 KiB refresh.
        //    - Immediate rework dispatches within the same main turn: 0 bytes (preserve sub KV cache).
        let want_sync = p.sync_context.unwrap_or(binding.spec.auto_sync_context);
        let current_main_turn = current_target_turn(core, &main_addr);
        let needs_bootstrap = !binding.context_synced || freshly_spawned;
        let main_turn_advanced = current_main_turn > binding.last_synced_main_turn;
        let mut context_prefix = String::new();
        let mut synced_now = false;
        if want_sync && (needs_bootstrap || main_turn_advanced) {
            if let Some(fork_ctx) = crate::api::handoff::build_drove_fork_context(
                core,
                &main_addr,
                &binding.spec.agent,
                &binding.cwd,
                &binding.cwd,
                None,
            )
            .await
            {
                let max_bytes = if needs_bootstrap { 8 * 1024 } else { 4 * 1024 };
                let capped = truncate_utf8(&fork_ctx.wrapped_envelope, max_bytes);
                context_prefix = capped.0;
                synced_now = true;
            }
        }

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

        // 4. Send structured task prompt to sub-agent ACP inbox.
        let prompt = build_dispatch_prompt(&dispatch_id, &context_prefix, &p);
        let sent = match core.send(sub_id, &prompt, false, None, Some(&main_addr)).await {
            Ok(s) => s,
            Err(err) => {
                let msg = err.message.clone();
                self.update_binding_state(core, &main_addr, |b| {
                    b.status = PairStatus::Error;
                    b.active_dispatch_id = None;
                    b.last_error = Some(msg.clone());
                    b.updated_ms = now_ms();
                });
                return Err(err);
            }
        };

        if synced_now {
            self.update_binding_state(core, &main_addr, |b| {
                b.context_synced = true;
                b.last_synced_main_turn = current_main_turn;
            });
        }

        if !p.wait {
            let rec = PairDispatchRecord {
                id: dispatch_id.clone(),
                task_title,
                task: p.task.clone(),
                sub_addr: Some(sub_addr.clone()),
                pre_ref: pre_ref.clone(),
                post_ref: None,
                files: Vec::new(),
                verify: None,
                status: "dispatching".into(),
                summary: "dispatched asynchronously".into(),
                created_ms,
                elapsed_ms: started_at.elapsed().as_millis() as u64,
            };
            self.push_history(core, &main_addr, rec);
            return Ok(PairDispatchResult {
                dispatch_id,
                main_addr,
                sub_addr,
                status: "dispatching".into(),
                summary: "dispatched asynchronously".into(),
                sub_reply: String::new(),
                files: Vec::new(),
                diff_excerpt: String::new(),
                diff_truncated: false,
                verify: None,
                pre_ref,
                post_ref: None,
                checkpoint_skipped,
                pending_permission: None,
                pending_question: None,
                elapsed_ms: started_at.elapsed().as_millis() as u64,
            });
        }

        // 5. Wait for the sub-agent turn to settle (or block / timeout).
        let timeout_secs = p
            .timeout
            .filter(|s| s.is_finite() && *s > 0.0)
            .unwrap_or(binding.spec.dispatch_timeout_sec as f64);
        let wait_res = core
            .wait(
                TargetKey::Agent(sub_id),
                WaitSpec {
                    output: None,
                    timeout: Some(Duration::from_secs_f64(timeout_secs)),
                    after_turn: Some(sent.after_turn),
                },
                TargetKey::parse(&main_addr),
            )
            .await;

        let (sub_reply_raw, pending_permission, pending_question, sub_live) = {
            let st = core.lock();
            let reply = st.transcripts.get(&sub_id).map(|t| t.render(None, true).0).unwrap_or_default();
            let a = st.reg.agents.get(&sub_id);
            (
                reply,
                a.and_then(|a| a.pending_permission.clone()),
                a.and_then(|a| a.pending_question.clone()),
                a.is_some_and(|a| a.is_live()),
            )
        };
        let (sub_reply, _) = truncate_utf8(sub_reply_raw.trim(), MAX_SUB_REPLY_BYTES);

        let is_blocked = wait_res.status.as_deref() == Some("blocked")
            || pending_permission.is_some()
            || pending_question.is_some();
        let is_timeout = !wait_res.ended && wait_res.reason == "timeout";
        let is_error = wait_res.status.as_deref() == Some("error") || (!sub_live && wait_res.exit_code != Some(0));

        // 6. Capture post-dispatch checkpoint & diff (even on timeout/error if pre_ref exists, so main can inspect/rollback).
        let mut post_ref: Option<String> = None;
        let mut files: Vec<CheckpointFileStat> = Vec::new();
        let mut diff_excerpt = String::new();
        let mut diff_truncated = false;
        if let Some(ref pre) = pre_ref {
            let cwd_bg = binding.cwd.clone();
            let pre_bg = pre.clone();
            let post_name = pair_checkpoint_ref(&self.session_slug, &main_addr, &dispatch_id, "post");
            if let Ok(Some((post, diff))) = tokio::task::spawn_blocking(move || -> Option<(String, checkpoint::CheckpointDiff)> {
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

        // 7. Run optional independent verification command when the turn completed cleanly.
        let verify = if !is_blocked && !is_timeout && !is_error {
            if let Some(cmd) = p.verify_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(run_verify_command(&binding.cwd, cmd).await)
            } else {
                None
            }
        } else {
            None
        };

        let status_str = if is_blocked {
            "blocked"
        } else if is_timeout {
            "timeout"
        } else if is_error {
            "error"
        } else {
            "done"
        };
        let next_pair_status = match status_str {
            "blocked" => PairStatus::Blocked,
            "error" => PairStatus::Error,
            _ => PairStatus::Ready,
        };
        let summary = build_dispatch_summary(status_str, &files, verify.as_ref(), &sub_reply);
        let elapsed_ms = started_at.elapsed().as_millis() as u64;

        let rec = PairDispatchRecord {
            id: dispatch_id.clone(),
            task_title,
            task: p.task.clone(),
            sub_addr: Some(sub_addr.clone()),
            pre_ref: pre_ref.clone(),
            post_ref: post_ref.clone(),
            files: files.clone(),
            verify: verify.clone(),
            status: status_str.into(),
            summary: summary.clone(),
            created_ms,
            elapsed_ms,
        };

        self.update_binding_state(core, &main_addr, |b| {
            b.status = next_pair_status;
            b.active_dispatch_id = None;
            if !sub_live {
                b.sub_addr = None;
                b.context_synced = false;
                b.last_synced_main_turn = 0;
            }
            if status_str == "error" {
                b.last_error = Some(summary.clone());
            } else {
                b.last_error = None;
            }
            b.history.push(rec);
            if b.history.len() > MAX_DISPATCH_HISTORY {
                let excess = b.history.len() - MAX_DISPATCH_HISTORY;
                b.history.drain(..excess);
            }
            b.updated_ms = now_ms();
        });

        Ok(PairDispatchResult {
            dispatch_id,
            main_addr,
            sub_addr,
            status: status_str.into(),
            summary,
            sub_reply,
            files,
            diff_excerpt,
            diff_truncated,
            verify,
            pre_ref,
            post_ref,
            checkpoint_skipped,
            pending_permission,
            pending_question,
            elapsed_ms,
        })
    }

    async fn ensure_sub_agent(&self, core: &Arc<Core>, binding: &PairBinding) -> Result<(u32, String, bool), RpcError> {
        if let Some(sub_addr) = &binding.sub_addr
            && let Some(sub_id) = crate::agents::parse_id(sub_addr)
            && core.lock().reg.agents.get(&sub_id).is_some_and(|a| a.is_live())
        {
            return Ok((sub_id, sub_addr.clone(), false));
        }

        let display_label = match binding.spec.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(m) => {
                let short_m = m.rsplit('/').next().unwrap_or(m);
                format!("{} · {short_m}", binding.spec.agent)
            }
            None => binding.spec.agent.clone(),
        };
        let mut labels = BTreeMap::new();
        labels.insert("pair.role".into(), "sub".into());
        labels.insert("pair.main".into(), binding.main_addr.clone());
        labels.insert("pair.display".into(), display_label.clone());

        let mut env = BTreeMap::new();
        env.insert("H2_PAIR_ROLE".into(), "sub".into());
        env.insert("H2_PAIR_MAIN".into(), binding.main_addr.clone());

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

        Ok((spawned.agent_id, spawned.address, true))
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
        self.update_binding_state(core, main_addr, |b| {
            b.history.push(rec);
            if b.history.len() > MAX_DISPATCH_HISTORY {
                let excess = b.history.len() - MAX_DISPATCH_HISTORY;
                b.history.drain(..excess);
            }
        });
    }

    /// Blocks a paired sub-agent from invoking pair mutations/dispatches (prevents recursion).
    fn assert_not_sub_caller(&self, core: &Core, caller: Option<&str>) -> Result<(), RpcError> {
        let Some(raw) = caller.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let local = raw.rsplit_once('/').map_or(raw, |(_, tail)| tail);
        if let Some(TargetKey::Agent(aid)) = TargetKey::parse(local) {
            let is_sub_label = core
                .lock()
                .reg
                .agents
                .get(&aid)
                .is_some_and(|a| a.labels.get("pair.role").is_some_and(|v| v == "sub"));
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
            let mut kill_sub_id: Option<u32> = None;
            let mut updated_snap: Option<PairBinding> = None;
            {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(b) = inner.state.bindings.get_mut(local) {
                    b.full_spec_injected_epoch = 0;
                    if cmd_kind == SessionSlashKind::Reset {
                        b.injected_session_id = None;
                        b.context_synced = false;
                        b.last_synced_main_turn = 0;
                        kill_sub_id = b.sub_addr.take().and_then(|s| crate::agents::parse_id(&s));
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
            if let Some(sub_id) = kill_sub_id {
                spawn_kill_agent(core, sub_id);
            }
            return None;
        }

        let mut kill_stale_sub: Option<u32> = None;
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
                kill_stale_sub = b.sub_addr.take().and_then(|s| crate::agents::parse_id(&s));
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
        if let Some(sub_id) = kill_stale_sub {
            spawn_kill_agent(core, sub_id);
        }
        out
    }
}

fn spawn_kill_agent(core: &Arc<Core>, sub_id: u32) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let core = core.clone();
        handle.spawn(async move {
            let alive = {
                let mut st = core.lock();
                let live = st.reg.agents.get(&sub_id).is_some_and(|a| a.is_live());
                if live {
                    st.killing.insert(sub_id);
                }
                live
            };
            if alive {
                core.kill(&[sub_id]).await;
            }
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
    match spec.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => format!("{} ({m})", spec.agent),
        None => spec.agent.clone(),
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
        "Call MCP tool `h2_pair` with `action: \"dispatch\"`, passing `task`, `files_hint`, `acceptance`, `constraints`, and `verify_cmd` (use `action: \"diff\"` or `\"rollback\"` as needed)."
    } else {
        "Run `h2 pair dispatch --stdin --files <a,b> --acceptance \"...\" --verify \"<cmd>\" <<'EOF'\\n<task spec>\\nEOF` via shell (use `h2 pair diff` / `h2 pair rollback` as needed)."
    };
    let last_note = b
        .history
        .last()
        .map(|r| format!("\nLast dispatch: {} ({}) — {}", r.id, r.status, r.task_title))
        .unwrap_or_default();
    format!(
        "<h2-pair event=\"bound\" main=\"{main}\" sub=\"{sub_label}\" spec=\"{spec_brief}\" status=\"{status}\">\n\
         A dedicated headless ACP sub-agent (`{sub_label}`, {spec_brief}) is bound to your workspace for 1-to-1 Pair Mode. Keep all user conversation in YOUR session.\n\
         1. EXPLORE LOCALLY FIRST: Use your own read/search tools first to locate target files, types, and interfaces. Never blind-dispatch vague research.\n\
         2. DELEGATION GATE (before editing files):\n\
            - KEEP LOCAL: Q&A, planning, debugging investigation, or small localized edits (1 file AND <15 lines changed, no build-fix loop).\n\
            - DELEGATE TO SUB-AGENT: multi-file edits (>=2 files), non-trivial implementations/refactors (>=20 lines), unit/integration test authoring, or compile/test/fix loops.\n\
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
    let call_hint = if is_acp {
        "MCP `h2_pair` (`action: \"dispatch\"`)"
    } else {
        "`h2 pair dispatch --stdin`"
    };
    let blocked_note = if b.status == PairStatus::Blocked {
        " [Sub-agent currently blocked awaiting approval/answer]"
    } else {
        ""
    };
    format!(
        "<h2-pair sub=\"{sub_label}\" spec=\"{spec_brief}\" status=\"{status}\">\n\
         Pair sub-agent active{blocked_note}: explore locally first; keep Q&A and small (<15-line, 1-file) edits local; delegate >=2-file edits, >=20-line implementations/refactors, test writing, and compile/test/fix loops via {call_hint}, then review `diffExcerpt` & `verify`.\n\
         </h2-pair>",
        status = b.status.as_str(),
    )
}

fn validate_sub_spec(spec: &PairSubSpec) -> Result<(), RpcError> {
    if spec.agent.trim().is_empty() {
        return Err(RpcError::invalid_params("pair sub-agent `agent` cannot be empty"));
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
            RpcError::invalid_params(
                "give --main <t*|a*|name>, or run inside a herdr2 agent/terminal session",
            )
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
    let sub_agent = binding
        .sub_addr
        .as_deref()
        .and_then(crate::agents::parse_id)
        .and_then(|id| st.reg.agents.get(&id));
    let sub_live = sub_agent.is_some_and(|a| a.is_live());
    let sub_state = sub_agent.and_then(|a| a.status.as_ref().map(|s| s.state.clone()));
    let pending_permission = sub_agent.and_then(|a| a.pending_permission.clone());
    let pending_question = sub_agent.and_then(|a| a.pending_question.clone());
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
        body.push_str(&format!("\n\nAcceptance criteria:\n{acc}"));
    }
    if let Some(cons) = p.constraints.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        body.push_str(&format!("\n\nConstraints:\n{cons}"));
    }
    body.push_str(
        "\n\nExecute cleanly in the current workspace. When finished, reply concisely with: (1) what you changed, (2) files touched, and (3) any caveats or tests run.",
    );
    sections.push(body);
    sections.join("\n\n")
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

async fn run_verify_command(cwd: &str, cmd: &str) -> PairVerifyResult {
    let started = Instant::now();
    let mut command = if cfg!(windows) {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/C", cmd]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", cmd]);
        c
    };
    command.current_dir(cwd).stdin(std::process::Stdio::null());
    match tokio::time::timeout(Duration::from_secs(VERIFY_TIMEOUT_SECS), command.output()).await {
        Ok(Ok(out)) => {
            let mut combined = String::from_utf8_lossy(&out.stdout).to_string();
            let err_str = String::from_utf8_lossy(&out.stderr);
            if !err_str.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&err_str);
            }
            let (output, truncated) = tail_truncate_utf8(combined.trim(), MAX_VERIFY_OUTPUT_BYTES);
            PairVerifyResult {
                cmd: cmd.to_string(),
                exit_code: out.status.code(),
                ok: out.status.success(),
                output,
                truncated,
                duration_ms: started.elapsed().as_millis() as u64,
            }
        }
        Ok(Err(e)) => PairVerifyResult {
            cmd: cmd.to_string(),
            exit_code: None,
            ok: false,
            output: format!("failed to spawn verify command: {e}"),
            truncated: false,
            duration_ms: started.elapsed().as_millis() as u64,
        },
        Err(_) => PairVerifyResult {
            cmd: cmd.to_string(),
            exit_code: None,
            ok: false,
            output: format!("verify command timed out after {VERIFY_TIMEOUT_SECS}s"),
            truncated: false,
            duration_ms: started.elapsed().as_millis() as u64,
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

fn build_dispatch_summary(
    status: &str,
    files: &[CheckpointFileStat],
    verify: Option<&PairVerifyResult>,
    sub_reply: &str,
) -> String {
    let mut parts = Vec::new();
    match status {
        "done" => parts.push(format!("{} file(s) changed", files.len())),
        "blocked" => parts.push("sub-agent blocked awaiting approval/answer".into()),
        "timeout" => parts.push("dispatch timed out".into()),
        _ => parts.push("sub-agent encountered an error".into()),
    }
    if let Some(v) = verify {
        parts.push(if v.ok {
            "verify passed".into()
        } else {
            format!("verify failed (exit {:?})", v.exit_code)
        });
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
        Some(TargetKey::Agent(id)) => {
            st.reg.agents.get(&id).is_some_and(|a| a.is_live() && !is_trashed(&a.labels))
        }
        Some(TargetKey::Terminal(id)) => {
            st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live() && !is_trashed(&t.labels))
        }
        None => false,
    }
}

fn collect_live_pair_sub_ids(st: &crate::runtime::State, main_local: &str, bound_sub: Option<&str>) -> Vec<u32> {
    let mut ids = Vec::new();
    if let Some(sub_id) = bound_sub.and_then(crate::agents::parse_id)
        && st.reg.agents.get(&sub_id).is_some_and(|a| a.is_live())
    {
        ids.push(sub_id);
    }
    for a in st.reg.agents.values() {
        if !a.is_live() {
            continue;
        }
        let is_pair_sub = a.labels.get("pair.role").is_some_and(|v| v == "sub");
        let main_matches = a
            .labels
            .get("pair.main")
            .map(|m| m.rsplit_once('/').map_or(m.as_str(), |(_, tail)| tail))
            == Some(main_local);
        if is_pair_sub && main_matches && !ids.contains(&a.id()) {
            ids.push(a.id());
        }
    }
    ids
}
