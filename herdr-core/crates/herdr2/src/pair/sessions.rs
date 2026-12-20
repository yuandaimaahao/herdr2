//! Startup reconciliation and session closure.
use super::*;

impl PairRuntime {
    /// Reconciles persisted pair bindings on daemon startup/restart.
    pub fn reconcile_startup(&self, core: &Arc<Core>) {
        let mut changed = false;
        let mut orphan_targets: Vec<TargetKey> = Vec::new();
        let mut gc_targets: Vec<(String, String)> = Vec::new();
        let to_sync: Vec<(String, Option<PairBinding>)> = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let mut st = core.lock();
            Self::repair_detached(core, &mut st, &mut inner.state);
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
                    if let Some(mut removed) = inner.state.bindings.remove(&main_addr) {
                        resume::clear_sub_resume(&core.paths.state, &mut removed);
                        self.retire_checkout(&mut inner.state, &removed);
                        delete_binding_patch_files(&removed);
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
                        if let Some(harvested) = resume::harvest_from_binding(&core.paths.state, &st, b) {
                            b.sub_resume = Some(harvested);
                        }
                        b.sub_addr = None;
                        b.context_synced = false;
                        b.last_synced_main_turn = 0;
                        if matches!(b.status, PairStatus::Starting | PairStatus::AwaitingUser) {
                            b.status = PairStatus::Ready;
                            b.startup_message = None;
                        }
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
                    if let Some(interrupted_id) = b.active_dispatch_id.as_deref() {
                        let orphan_pre = pair_checkpoint_ref(&self.session_slug, &main_addr, interrupted_id, "pre");
                        spawn_delete_pair_refs(b.cwd.clone(), vec![orphan_pre]);
                    }
                    changed |= attempt::recover_interrupted(b, "dispatch interrupted by core restart");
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
                    && inner.state.bindings.get(main_local).is_none_or(|b| {
                        b.sub_addr.as_deref() != Some(a.address.as_str())
                            && b.reviewer_addr.as_deref() != Some(a.address.as_str())
                    });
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
                    && inner.state.bindings.get(main_local).is_none_or(|b| {
                        b.sub_addr.as_deref() != Some(t.address.as_str())
                            && b.reviewer_addr.as_deref() != Some(t.address.as_str())
                    });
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
            spawn_delete_all_pair_refs(core.pair.clone(), cwd, main_addr);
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
        self.on_session_closed_collect_inner(core, address, explicit_user_close, false)
    }

    fn on_session_closed_collect_inner(
        &self,
        core: &Core,
        address: &str,
        explicit_user_close: bool,
        holds_dispatch_lock: bool,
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
        let mut defer_locked_main: Option<String> = None;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let removed_notice = inner.state.pending_unbind_notices.remove(local);
            if inner.state.bindings.contains_key(local) {
                // If an integration/rollback/finalize holds this binding's lifecycle lock (N4),
                // defer binding removal until that operation finishes persisting its outcome.
                let lock = self.dispatch_lock_for(local);
                if !holds_dispatch_lock && lock.try_lock().is_err() {
                    defer_locked_main = Some(local.to_string());
                    unbind_scan_main = Some(local.to_string());
                    bound_sub_addr = inner.state.bindings.get(local).and_then(|b| b.sub_addr.clone());
                } else if let Some(mut removed) = inner.state.bindings.remove(local) {
                    // The closed session was a Pair main: tear down its whole binding and children.
                    resume::clear_sub_resume(&core.paths.state, &mut removed);
                    delete_binding_patch_files(&removed);
                    self.retire_checkout(&mut inner.state, &removed);
                    self.stage_clear(local);
                    unbind_scan_main = Some(local.to_string());
                    bound_sub_addr = removed.sub_addr;
                    sync_main_update = Some((local.to_string(), None));
                    gc_target = Some((removed.cwd, local.to_string()));
                    self.persist_state_locked(&inner.state);
                }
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
                    let in_takeover = inner.state.bindings.get(&main_addr).is_some_and(|b| b.takeover.is_some());
                    if (explicit_user_close || closed_is_trashed) && !in_takeover {
                        let lock = self.dispatch_lock_for(&main_addr);
                        if !holds_dispatch_lock && lock.try_lock().is_err() {
                            defer_locked_main = Some(main_addr);
                        } else if let Some(mut removed) = inner.state.bindings.remove(&main_addr) {
                            resume::clear_sub_resume(&core.paths.state, &mut removed);
                            self.retire_checkout(&mut inner.state, &removed);
                            delete_binding_patch_files(&removed);
                            self.stage_clear(&main_addr);
                            if removed.full_spec_injected_epoch > 0 {
                                inner.state.pending_unbind_notices.insert(main_addr.clone());
                            }
                            gc_target = Some((removed.cwd, main_addr.clone()));
                            self.persist_state_locked(&inner.state);
                            sync_main_update = Some((main_addr.clone(), None));
                            unbound_from_sub = true;
                            unbind_scan_main = Some(main_addr);
                        }
                    } else if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                        // Unexpected sub-agent exit/crash: keep the PairBinding intact so the next dispatch
                        // can resume the same session instead of opening an empty one.
                        if let Some(harvested) = {
                            let st = core.lock();
                            resume::harvest_from_binding(&core.paths.state, &st, b)
                        } {
                            b.sub_resume = Some(harvested);
                        }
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
                            // The task retains its review history and any handoff until resolved.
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
            if snap_opt.is_none() {
                self.cancel_mid_turn_bind_notice(core, &main_addr);
            }
        }
        if let Some((cwd, main_addr)) = gc_target {
            spawn_delete_all_pair_refs(core.pair.clone(), cwd, main_addr);
        }
        if let Some(locked_main) = defer_locked_main
            && let Some(core_arc) = core.arc()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let addr_owned = address.to_string();
            handle.spawn(async move {
                let lock = core_arc.pair.dispatch_lock_for(&locked_main);
                let _guard = lock.lock_owned().await;
                let (acp_ids, pty_ids) =
                    core_arc.pair.on_session_closed_collect_inner(&core_arc, &addr_owned, explicit_user_close, true);
                drop(_guard);
                if !acp_ids.is_empty() {
                    core_arc.kill(&acp_ids).await;
                }
                if !pty_ids.is_empty() {
                    core_arc.pty_kill(&pty_ids).await;
                }
            });
        }
        self.schedule_retirement(core);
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
}
