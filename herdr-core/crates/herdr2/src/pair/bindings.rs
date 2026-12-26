//! Binding, unbinding and resetting paired workers.
use super::*;

pub(super) struct ActivePairOp {
    pub(super) op: String,
    pub(super) phase: String,
    pub(super) started_ms: u64,
    pub(super) cancel: Arc<std::sync::atomic::AtomicBool>,
}

pub(super) struct OpCancelGuard {
    runtime: Arc<PairRuntime>,
    main_addr: String,
    flag: Arc<std::sync::atomic::AtomicBool>,
}

impl OpCancelGuard {
    pub(super) fn flag(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.flag.clone()
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.flag.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(super) fn set_phase(&self, phase: &str) {
        let mut map = self.runtime.active_ops.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = map.get_mut(&self.main_addr)
            && Arc::ptr_eq(&entry.cancel, &self.flag)
        {
            entry.phase = phase.to_string();
        }
    }
}

impl Drop for OpCancelGuard {
    fn drop(&mut self) {
        let mut map = self.runtime.active_ops.lock().unwrap_or_else(|p| p.into_inner());
        if map.get(&self.main_addr).is_some_and(|cur| Arc::ptr_eq(&cur.cancel, &self.flag)) {
            map.remove(&self.main_addr);
        }
    }
}

fn is_reviewer_only_bind(p: &PairBindParams) -> bool {
    let touches_worker = p.agent.is_some()
        || p.kind.is_some()
        || p.argv.is_some()
        || p.model.is_some()
        || p.effort.is_some()
        || p.fast.is_some()
        || p.permissions.is_some()
        || p.sandbox.is_some()
        || p.auto_checkpoint.is_some()
        || p.auto_sync_context.is_some()
        || p.dispatch_timeout_sec.is_some()
        || p.idle_ttl_sec.is_some()
        || p.system_prompt.is_some()
        || p.cwd.is_some();
    let touches_reviewer = p.reviewer.is_some()
        || p.reviewer_enabled.is_some()
        || p.reviewer_agent.is_some()
        || p.reviewer_kind.is_some()
        || p.reviewer_argv.is_some()
        || p.reviewer_model.is_some()
        || p.reviewer_effort.is_some()
        || p.reviewer_fast.is_some()
        || p.reviewer_max_rounds.is_some()
        || p.reviewer_access.is_some()
        || p.spawn_reviewer;
    !touches_worker && touches_reviewer
}

fn rpc_error_text(err: &RpcError) -> String {
    let hint = err.hint.trim();
    if hint.is_empty() || err.message.contains(hint) {
        err.message.clone()
    } else if err.message.is_empty() {
        hint.to_string()
    } else {
        format!("{}: {hint}", err.message)
    }
}

impl PairRuntime {
    pub(super) fn record_bind_failure(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        err: &RpcError,
        mark_error: bool,
        preserve_active: bool,
    ) {
        let msg = rpc_error_text(err);
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(b) = inner.state.bindings.get_mut(main_addr) else {
            return;
        };
        b.last_error = Some(msg);
        b.updated_ms = now_ms();
        if mark_error && !(preserve_active && matches!(b.status, PairStatus::Dispatching | PairStatus::Reviewing)) {
            b.status = PairStatus::Error;
            b.startup_message = None;
        }
        let snap = b.clone();
        self.persist_state_locked(&inner.state);
        drop(inner);
        sync_main_labels(core, main_addr, Some(&snap));
        self.notify_change(core);
    }

    pub(super) fn begin_cancellable_op(self: &Arc<Self>, main_addr: &str, op: &str, phase: &str) -> OpCancelGuard {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut map = self.active_ops.lock().unwrap_or_else(|p| p.into_inner());
        map.insert(
            main_addr.to_string(),
            ActivePairOp { op: op.to_string(), phase: phase.to_string(), started_ms: now_ms(), cancel: flag.clone() },
        );
        OpCancelGuard { runtime: self.clone(), main_addr: main_addr.to_string(), flag }
    }

    pub(super) fn cancel_active_op(&self, main_addr: &str) {
        if let Some(entry) = self.active_ops.lock().unwrap_or_else(|p| p.into_inner()).get(main_addr) {
            entry.cancel.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    pub(crate) fn is_op_cancelled(&self, main_addr: &str) -> bool {
        self.active_ops
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(main_addr)
            .is_some_and(|e| e.cancel.load(std::sync::atomic::Ordering::Acquire))
    }

    pub(crate) fn active_op_snapshot(&self, main_addr: &str) -> Option<(String, String, u64)> {
        let map = self.active_ops.lock().unwrap_or_else(|p| p.into_inner());
        let e = map.get(main_addr)?;
        Some((e.op.clone(), e.phase.clone(), now_ms().saturating_sub(e.started_ms)))
    }

    /// Interrupts any active in-flight dispatch or exploration (worker AND reviewer) on `main_addr`
    /// and acquires its per-main dispatch lock so lifecycle mutations (`bind`, `unbind`, `reset`)
    /// never race with `finalize_dispatch` or hang behind a stuck `explore` snapshot/wait (#6).
    pub(super) async fn interrupt_and_lock_main(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self.dispatch_lock_for(main_addr);
        loop {
            if let Ok(guard) = lock.clone().try_lock_owned() {
                return guard;
            }
            self.cancel_active_op(main_addr);
            let active_targets: Vec<TargetKey> = {
                let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner
                    .state
                    .bindings
                    .get(main_addr)
                    .map(|b| {
                        [b.sub_addr.as_deref(), b.reviewer_addr.as_deref()]
                            .into_iter()
                            .flatten()
                            .filter_map(parse_sub_target)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            for tk in active_targets {
                let working =
                    {
                        let st = core.lock();
                        match tk {
                            TargetKey::Agent(id) => st.reg.agents.get(&id).is_some_and(|a| {
                                a.is_live() && a.status.as_ref().is_some_and(|s| s.state == "working")
                            }),
                            TargetKey::Terminal(id) => {
                                st.pty_reg.terminals.get(&id).is_some_and(|t| {
                                    t.is_live() && t.status.as_ref().is_some_and(|s| s.state != "idle")
                                })
                            }
                        }
                    };
                if working {
                    match tk {
                        TargetKey::Agent(id) => {
                            let _ = core.interrupt(id, Duration::from_millis(500)).await;
                        }
                        TargetKey::Terminal(id) => {
                            let _ = core.pty_interrupt(id, Duration::from_millis(500)).await;
                        }
                    }
                }
            }
            tokio::select! {
                guard = lock.clone().lock_owned() => return guard,
                _ = tokio::time::sleep(Duration::from_millis(150)) => {}
            }
        }
    }

    pub async fn bind(&self, core: &Arc<Core>, p: PairBindParams) -> Result<PairBindingView, RpcError> {
        self.bind_impl(core, p, None).await
    }

    /// Starts the worker for the placeholder binding created by an eager automatic bind.
    /// Fails closed instead of recreating a binding that was concurrently removed/unbound.
    pub(super) async fn bind_existing(
        &self,
        core: &Arc<Core>,
        p: PairBindParams,
        expected_bound_ms: u64,
    ) -> Result<PairBindingView, RpcError> {
        self.bind_impl(core, p, Some(expected_bound_ms)).await
    }

    async fn bind_impl(
        &self,
        core: &Arc<Core>,
        p: PairBindParams,
        expected_bound_ms: Option<u64>,
    ) -> Result<PairBindingView, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, main_cwd) =
            resolve_main_target_checked(core, p.main.as_deref(), p.caller.as_deref(), true, true)?;
        if let Some(TargetKey::Terminal(id)) = TargetKey::parse(&main_addr) {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.state.bindings.contains_key(&main_addr) {
                eligibility::check_worker_access(core, &main_addr)?;
            } else if let Some(t) = core.lock().pty_reg.terminals.get_mut(&id)
                && t.origin() == crate::terminals::LaunchSource::FreshFallback
            {
                t.launch_source = Some(crate::terminals::LaunchSource::Managed);
                core.save_pty_soon();
            }
        }
        let reviewer_only = is_reviewer_only_bind(&p);
        // A reviewer-only update on an existing binding must NEVER interrupt an active worker
        // turn or wake up a lazy worker (#4). Only acquire the main lifecycle lock when the
        // worker itself is being configured/changed or a review is currently in flight.
        let reviewer_only_state = if reviewer_only {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.bindings.get(&main_addr).map(|b| (b.takeover.is_some(), b.status == PairStatus::Reviewing))
        } else {
            None
        };
        if let Some((true, _)) = reviewer_only_state {
            return Err(RpcError::invalid_params("resolve the main takeover before rebinding"));
        }
        let skip_worker_lock = matches!(reviewer_only_state, Some((false, false)));
        let _lifecycle_guard =
            if skip_worker_lock { None } else { Some(self.interrupt_and_lock_main(core, &main_addr).await) };
        let explicit_cwd = p.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);

        let (binding, kill_old_sub, kill_old_reviewer, old_cwd_refs) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.pending_unbind_notices.remove(&main_addr);
            let existing = inner.state.bindings.get(&main_addr).cloned();
            if let Some(expected) = expected_bound_ms
                && existing.as_ref().is_none_or(|b| b.bound_ms != expected)
            {
                return Err(RpcError::new(
                    "not_found",
                    format!("binding for {main_addr} was removed before its eager worker could start"),
                    "run `h2 pair bind` to create or restore the binding",
                ));
            }
            if existing.as_ref().is_some_and(|b| b.takeover.is_some()) {
                return Err(RpcError::invalid_params("resolve the main takeover before rebinding"));
            }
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
            } else if p.argv.as_ref().is_some_and(|a| !a.is_empty()) {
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
                        self.retire_checkout(&mut inner.state, &prev);
                        isolation::release_candidates(&prev);
                        prev.active_worktree = None;
                        prev.active_worktree_base = None;
                        prev.active_worktree_branch = None;
                        prev.active_worktree_subdir = None;
                        prev.multi_repo_manifest = None;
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
                    prev.last_slice_snapshot = None;
                }
                if resume::core_identity_changed(&prev, &spec, &effective_cwd) {
                    resume::clear_sub_resume(&core.paths.state, &mut prev);
                }
                // Reviewer launch params (or cwd/sandbox) changed, or reviewer disabled: recycle it.
                let reviewer_changed =
                    prev.spec.reviewer != spec.reviewer || cwd_changed || prev.spec.sandbox != spec.sandbox;
                if reviewer_changed {
                    kill_old_reviewer = prev.reviewer_addr.take().and_then(|s| parse_sub_target(&s));
                }
                if spec_changed {
                    prev.binding_epoch = prev.binding_epoch.saturating_add(1).max(1);
                    if let Some(n) = prev.notice.as_mut() {
                        n.wait_for_prompt = false;
                    }
                }
                prev.cwd = effective_cwd;
                prev.spec = spec;
                if !skip_worker_lock {
                    prev.status = if p.lazy { PairStatus::Ready } else { PairStatus::Starting };
                    prev.last_error = None;
                    prev.startup_message = None;
                }
                prev.last_active_ms = now;
                prev.updated_ms = now;
                prev
            } else {
                PairBinding {
                    notice: Some(PairNoticeState::new()),
                    receipt_verifier: None,
                    takeover: None,
                    main_addr: main_addr.clone(),
                    sub_addr: None,
                    cwd: effective_cwd,
                    active_worktree: None,
                    active_worktree_base: None,
                    active_worktree_branch: None,
                    active_worktree_subdir: None,
                    multi_repo_manifest: None,
                    sub_cwd: None,
                    spec,
                    status: if p.lazy { PairStatus::Ready } else { PairStatus::Starting },
                    context_synced: false,
                    last_synced_main_turn: 0,
                    binding_epoch: 1,
                    full_spec_injected_epoch: 0,
                    injected_session_id: None,
                    active_dispatch_id: None,
                    last_error: None,
                    startup_message: None,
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
                    last_slice_snapshot: None,
                    bound_ms: now,
                    updated_ms: now,
                    history: Vec::new(),
                    tasks: std::collections::BTreeMap::new(),
                    explorations: Vec::new(),
                    explorations_trimmed: false,
                    sub_resume: None,
                }
            };
            inner.state.bindings.insert(main_addr.clone(), updated.clone());
            self.persist_state_locked(&inner.state);
            (updated, kill_old, kill_old_reviewer, old_cwd_refs)
        };
        self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).remove(&main_addr);
        self.reset_guard_state(&main_addr);
        if !skip_worker_lock {
            self.stage_clear(&main_addr);
        }

        if let Some((old_cwd, refs)) = old_cwd_refs {
            spawn_delete_pair_refs(old_cwd, refs);
        }

        if let Some(old_tk) = kill_old_sub {
            terminate_sub_targets(core, &[old_tk], true).await;
        }

        if let Some(old_rev_tk) = kill_old_reviewer {
            terminate_sub_targets(core, &[old_rev_tk], true).await;
        }

        if !skip_worker_lock {
            self.finish_retirement(core, &main_addr).await;
        }
        if p.spawn_reviewer && binding.spec.active_reviewer().is_none() {
            let snapshot = if !skip_worker_lock {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner.state.bindings.get_mut(&main_addr).filter(|b| b.bound_ms == binding.bound_ms).map(|b| {
                    if b.status == PairStatus::Starting {
                        b.status = PairStatus::Ready;
                        b.startup_message = None;
                        b.updated_ms = now_ms();
                    }
                    b.clone()
                })
            } else {
                None
            };
            sync_main_labels(core, &main_addr, snapshot.as_ref().or(Some(&binding)));
            self.notify_change(core);
            return Err(RpcError::invalid_params("reviewer is not enabled on this binding"));
        }
        // Explicit `--lazy` delays checkout creation until dispatch or worker exploration unless a reviewer
        // is being spawned immediately (which requires an isolated checkout and never owner cwd).
        let needs_checkout_now =
            binding.active_worktree.is_none() && ((!skip_worker_lock && !p.lazy && !reviewer_only) || p.spawn_reviewer);
        let binding = if needs_checkout_now {
            match self
                .prepare_bind_checkout(binding.clone(), &crate::crypto::rand_id("bind"), p.init_empty_commit)
                .await
            {
                Ok((updated, _)) => updated,
                Err(err) => {
                    self.record_bind_failure(core, &main_addr, &err, true, skip_worker_lock);
                    return Err(err);
                }
            }
        } else {
            binding
        };

        // Eagerly spawn the paired sub-agent (`a*` or `t*`) on bind (unless `lazy: true` or a
        // reviewer-only toggle on an existing binding, #4) so it immediately receives a dedicated
        // ID and appears nested under its main agent.
        let final_binding = if !p.lazy && !reviewer_only && binding.active_worktree.is_some() {
            match self.ensure_sub_agent(core, &binding).await {
                Ok((sub_target, sub_addr, _, use_quiet)) => {
                    if !is_main_open(core, &main_addr) {
                        // Main session closed or unbound while the sub-agent was starting: kill it immediately.
                        terminate_sub_targets(core, &[sub_target], true).await;
                        return Err(RpcError::new(
                            "unavailable",
                            format!("main session {main_addr} closed while starting paired sub-agent"),
                            "",
                        ));
                    }
                    if binding.spec.kind == PairSubKind::Cli {
                        let probe = match sub_target {
                            TargetKey::Terminal(tid) => probe_cli_bind_ready(core, tid, use_quiet).await,
                            TargetKey::Agent(_) => CliBindOutcome::Ready,
                        };
                        if matches!(probe, CliBindOutcome::Failed(_)) {
                            terminate_sub_targets(core, &[sub_target], true).await;
                        }
                        match self.record_cli_bind_probe(core, &main_addr, &sub_addr, binding.bound_ms, &probe) {
                            Ok(updated) => {
                                if let (CliBindOutcome::Starting(_), TargetKey::Terminal(_)) = (&probe, sub_target) {
                                    self.spawn_cli_startup_monitor(
                                        core,
                                        main_addr.clone(),
                                        sub_addr.clone(),
                                        use_quiet,
                                        updated.binding_epoch,
                                        updated.bound_ms,
                                    );
                                }
                                updated
                            }
                            Err(err) => return Err(err),
                        }
                    } else {
                        let committed = {
                            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                            let snap = inner.state.bindings.get_mut(&main_addr).map(|b| {
                                b.sub_addr = Some(sub_addr.clone());
                                b.status = PairStatus::Ready;
                                b.startup_message = None;
                                b.last_error = None;
                                b.updated_ms = now_ms();
                                b.clone()
                            });
                            if snap.is_some() {
                                self.persist_state_locked(&inner.state);
                            }
                            snap
                        };
                        match committed {
                            Some(updated) => updated,
                            None => {
                                terminate_sub_targets(core, &[sub_target], true).await;
                                return Err(RpcError::new(
                                    "unavailable",
                                    format!("main session {main_addr} closed while starting paired sub-agent"),
                                    "",
                                ));
                            }
                        }
                    }
                }
                Err(err) => {
                    self.record_bind_failure(core, &main_addr, &err, true, false);
                    return Err(err);
                }
            }
        } else {
            binding
        };

        let final_binding = if p.spawn_reviewer {
            if final_binding.active_worktree.is_none() {
                let err = RpcError::new(
                    "cannot_isolate",
                    "reviewer spawn requires an isolated workspace, but no checkout was prepared",
                    "check workspace provider configuration and availability, then retry `h2 pair bind --spawn-reviewer`",
                );
                self.record_bind_failure(core, &main_addr, &err, true, skip_worker_lock);
                return Err(err);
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
                            if b.status == PairStatus::Error {
                                b.status = PairStatus::Ready;
                            }
                            b.last_error = None;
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
                    let healthy =
                        final_binding.sub_addr.as_deref().and_then(parse_sub_target).is_some_and(|tk| {
                            is_sub_target_live(&core.lock(), tk, !final_binding.spec.argv.is_empty())
                        });
                    self.record_bind_failure(core, &main_addr, &err, !healthy, skip_worker_lock);
                    return Err(err);
                }
            }
        } else {
            final_binding
        };

        sync_main_labels(core, &main_addr, Some(&final_binding));
        // If binding mid-conversation to a live Antigravity (`agy`) terminal, ensure its global
        // hooks plugin is present and points to the live `h2` binary so PreInvocation fires cleanly.
        if let Some(TargetKey::Terminal(tid)) = TargetKey::parse(&main_addr) {
            let is_agy = core.lock().pty_reg.terminals.get(&tid).is_some_and(|t| {
                t.status.as_ref().is_some_and(|s| s.app == "antigravity")
                    || t.foreground.as_ref().is_some_and(|f| f.name.starts_with("agy"))
            });
            if is_agy {
                let h2_exe = crate::pty_adapters::h2_exe_string();
                let _ = crate::pty_adapters::ensure_agy_plugin_installed(&h2_exe);
            }
        }
        self.notify_change(core);
        if !reviewer_only && !skip_worker_lock {
            match TargetKey::parse(&main_addr) {
                Some(TargetKey::Terminal(_)) => self.arm_mid_turn_bind_notice(core, &main_addr, &final_binding),
                Some(TargetKey::Agent(_)) => {
                    self.notify_acp_mid_turn_bind(core, &main_addr, &final_binding).await;
                }
                None => {}
            }
        }
        Ok(enrich_binding(core, final_binding))
    }

    pub(super) async fn ensure_sub_agent(
        &self,
        core: &Arc<Core>,
        binding: &PairBinding,
    ) -> Result<(TargetKey, String, bool, bool), RpcError> {
        eligibility::check_worker_access(core, &binding.main_addr)?;
        let custom_argv = !binding.spec.argv.is_empty();
        // v2 isolation: the sub-agent process always executes inside the daemon-owned detached
        // worktree (with the owner subdirectory mirrored into it) — never in the owner
        // checkout, even with auto_checkpoint disabled.
        if binding.active_worktree.is_none() {
            return Err(RpcError::invalid_params("isolated worktree required"));
        }
        let exec_cwd = isolation::binding_exec_cwd(binding);
        let mut stale_to_clean: Option<TargetKey> = None;
        let mut context_full = false;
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
                context_full = live_status::context_full(&st, tk);
                is_sub_target_live(&st, tk, custom_argv) && !context_full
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
                    if context_full {
                        resume::clear_sub_resume(&core.paths.state, b);
                    }
                    self.persist_state_locked(&inner.state);
                }
            }
            terminate_sub_targets(core, &[stale_tk], true).await;
        }

        let plan = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner
                .state
                .bindings
                .get(&binding.main_addr)
                .map(|b| resume::prepare(&core.paths.state, b, &exec_cwd))
                .unwrap_or(resume::SpawnPlan::None)
        };
        if matches!(plan, resume::SpawnPlan::Stale) {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(b) = inner.state.bindings.get_mut(&binding.main_addr) {
                resume::clear_sub_resume(&core.paths.state, b);
                self.persist_state_locked(&inner.state);
            }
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
        let key = crate::crypto::rand_secret();
        let verifier = crate::crypto::sha256_hex(key.as_bytes());
        env.insert("H2_PAIR_RECEIPT_KEY".into(), key);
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
                        review_owner: None,
                        resume: plan.acp().cloned(),
                    },
                )
                .await?;
                let did_resume = spawned.resumed_session;
                self.update_binding_state(core, &binding.main_addr, |b| {
                    b.sub_cwd = Some(exec_cwd.clone());
                    b.receipt_verifier = Some(verifier);
                    if let Some(plan) = plan.acp() {
                        if did_resume {
                            resume::commit_resumed(
                                &core.paths.state,
                                b,
                                plan.context_synced,
                                plan.last_synced_main_turn,
                            );
                        } else {
                            resume::clear_sub_resume(&core.paths.state, b);
                        }
                    }
                });
                Ok((TargetKey::Agent(spawned.agent_id), spawned.address, !did_resume, false))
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
                        access: crate::sandbox::RoleAccessMode::Writable,
                        resume: plan.cli().cloned(),
                    },
                )
                .await?;
                self.update_binding_state(core, &binding.main_addr, |b| {
                    b.sub_cwd = Some(exec_cwd.clone());
                    b.receipt_verifier = Some(verifier);
                    if let Some(cli) = plan.cli() {
                        if spawned.resumed_session {
                            resume::commit_resumed(&core.paths.state, b, cli.context_synced, cli.last_synced_main_turn);
                        } else {
                            resume::clear_sub_resume(&core.paths.state, b);
                        }
                    }
                });
                Ok((
                    TargetKey::Terminal(spawned.agent_id),
                    spawned.address,
                    !spawned.resumed_session,
                    spawned.use_quiet,
                ))
            }
        }
    }
}

#[cfg(test)]
mod lock_cancel_tests {
    use super::*;

    #[tokio::test]
    async fn interrupt_and_lock_main_preempts_cancellable_op_without_active_dispatch() {
        let root = crate::test_tmp().join(format!("h2-pair-cancel-{}", crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.clone(),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();

        let main_addr = "t99";
        let lock = core.pair.dispatch_lock_for(main_addr);
        let guard = lock.lock_owned().await;
        let cancel = core.pair.begin_cancellable_op(main_addr, "explore", "snapshot_before");
        let flag = cancel.flag();

        assert_eq!(
            core.pair.active_op_snapshot(main_addr).map(|(op, phase, _)| (op, phase)),
            Some(("explore".to_string(), "snapshot_before".to_string()))
        );
        cancel.set_phase("running_worker");
        assert_eq!(
            core.pair.active_op_snapshot(main_addr).map(|(op, phase, _)| (op, phase)),
            Some(("explore".to_string(), "running_worker".to_string()))
        );

        // Simulate a background `explore` holding the per-main lock with `active_dispatch_id = None`.
        let holder = tokio::spawn(async move {
            let _guard = guard;
            let _cancel = cancel;
            while !flag.load(std::sync::atomic::Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        let acquired =
            tokio::time::timeout(Duration::from_secs(2), core.pair.interrupt_and_lock_main(&core, main_addr)).await;
        assert!(acquired.is_ok(), "interrupt_and_lock_main must preempt cancellable lock holder");
        drop(acquired);
        holder.await.unwrap();
        assert!(!core.pair.is_op_cancelled(main_addr));
        assert!(core.pair.active_op_snapshot(main_addr).is_none());
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }
}
