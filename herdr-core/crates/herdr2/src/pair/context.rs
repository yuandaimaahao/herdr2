//! Automatic binding and main-session context injection.
use super::*;

/// Concise dirty-owner warning for a newly bound main session in a commit-mode repository.
/// Returns `None` when the checkout is clean, not Git, a provider workspace or snapshots mode.
pub(crate) fn probe_dirty_commit_owner(cwd: &str, _is_acp: bool) -> Option<String> {
    let cwd = cwd.trim();
    if cwd.is_empty() || super::provider::bound(Path::new(cwd)) {
        return None;
    }
    let norm = crate::worktree::normalize_owner(Path::new(cwd)).ok()?;
    norm.branch.as_ref()?;
    if crate::worktree::delivery_mode(&norm.repo_root) != Ok(crate::worktree::DeliveryMode::Commits) {
        return None;
    }
    let reason = crate::worktree::owner_dirty_reason(&norm.repo_root)?;
    let from_dirty_hint = "`--from-dirty`";
    Some(format!(
        "The main worktree has uncommitted edits ({reason}); default commit-mode dispatch requires a clean branch. Pause and ask the user whether to stage/commit a checkpoint first or dispatch with {from_dirty_hint} to start from a temporary working-tree snapshot without touching `HEAD`. Never silently bypass the newly bound worker."
    ))
}

fn main_target_live(core: &Core, local: &str) -> bool {
    let st = core.lock();
    match TargetKey::parse(local) {
        Some(TargetKey::Agent(id)) => st.reg.agents.get(&id).is_some_and(|a| a.is_live()),
        Some(TargetKey::Terminal(id)) => st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()),
        None => false,
    }
}

impl PairRuntime {
    /// Eagerly auto-binds a newly spawned top-level main session (`a*` or Pair-capable `t*`)
    /// when `auto_bind_new_sessions` is enabled in `pair.json`. The binding is recorded
    /// immediately as `starting`, then an async task prepares its checkout and launches the
    /// worker (publishing any startup failure on the binding).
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
                        || eligibility::manual_cli(&st, id)
                    {
                        return;
                    }
                }
                None => return,
            }
        }

        let now = now_ms();
        let binding = PairBinding {
            notice: Some(PairNoticeState::new()),
            receipt_verifier: None,
            takeover: None,
            main_addr: local.to_string(),
            sub_addr: None,
            cwd: cwd.to_string(),
            active_worktree: None,
            active_worktree_base: None,
            active_worktree_branch: None,
            active_worktree_subdir: None,
            multi_repo_manifest: None,
            sub_cwd: None,
            spec,
            status: PairStatus::Starting,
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
        let bound_ms = binding.bound_ms;
        if let Some(core_arc) = core.arc() {
            let pair = self.clone_runtime(core);
            let local_main = local.to_string();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let deadline = Instant::now() + Duration::from_secs(60);
                    loop {
                        let state = {
                            let inner = pair.inner.lock().unwrap_or_else(|p| p.into_inner());
                            inner.state.bindings.get(&local_main).map(|b| (b.bound_ms, b.status, b.sub_addr.clone()))
                        };
                        let Some((current_bound, status, sub_addr)) = state else { return };
                        if current_bound != bound_ms || status == PairStatus::Error {
                            return;
                        }
                        if sub_addr.is_some() && status != PairStatus::Starting {
                            return;
                        }
                        if main_target_live(&core_arc, &local_main) {
                            break;
                        }
                        if Instant::now() >= deadline {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    // Confirm the placeholder still owns this eager launch before binding.
                    let still_ours = {
                        let inner = pair.inner.lock().unwrap_or_else(|p| p.into_inner());
                        inner.state.bindings.get(&local_main).is_some_and(|b| {
                            b.bound_ms == bound_ms && b.status == PairStatus::Starting && b.sub_addr.is_none()
                        })
                    };
                    if !still_ours {
                        return;
                    }
                    let _ = pair
                        .bind_existing(
                            &core_arc,
                            crate::pair::types::PairBindParams { main: Some(local_main), ..Default::default() },
                            bound_ms,
                        )
                        .await;
                });
            }
        }
    }

    fn clone_runtime(&self, core: &Core) -> Arc<PairRuntime> {
        core.pair.clone()
    }

    /// Compose the Pair protocol and the per-owner worktree view independently.
    /// Never hold runtime locks across Git I/O.
    pub async fn take_turn_context(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        session_id: Option<&str>,
        is_acp: bool,
        raw_user_prompt: Option<&str>,
        real_user_message: bool,
    ) -> Option<String> {
        self.take_turn_context_with_steps(core, main_addr, session_id, is_acp, raw_user_prompt, real_user_message, None)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn take_turn_context_with_steps(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        session_id: Option<&str>,
        is_acp: bool,
        raw_user_prompt: Option<&str>,
        real_user_message: bool,
        agy_steps: Option<u64>,
    ) -> Option<String> {
        use crate::worktree::visibility;
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let dirty_cwd = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner
                .state
                .bindings
                .get(local)
                .filter(|b| is_fresh_binding(b) && !b.cwd.trim().is_empty())
                .map(|b| b.cwd.clone())
        };
        let dirty_notice = match dirty_cwd {
            Some(cwd) => {
                tokio::task::spawn_blocking(move || probe_dirty_commit_owner(&cwd, is_acp)).await.ok().flatten()
            }
            None => None,
        };
        let protocol = self.pair_turn_context_inner(
            core,
            main_addr,
            session_id,
            is_acp,
            raw_user_prompt,
            dirty_notice.as_deref(),
            real_user_message,
            agy_steps,
        );
        if raw_user_prompt.and_then(classify_session_slash_cmd).is_some() {
            return protocol;
        }
        let views = || {
            self.live_view(local)
                .filter(|_| eligibility::check_worker_access(core, local).is_ok())
                .into_iter()
                .collect::<Vec<_>>()
        };
        let rows = views();
        let worktrees = if rows.is_empty() {
            None
        } else {
            let mut context = Some(visibility::context(rows.clone()).await);
            // A warm checkout can be reassigned while Git is running. Drop stale observations.
            if views() != rows {
                context = None;
            }
            context
        };
        let mut parts = Vec::new();
        if let Some(text) = protocol {
            parts.push(text);
        }
        if let Some(text) = worktrees {
            parts.push(text);
        }
        (!parts.is_empty()).then(|| parts.join("\n"))
    }

    /// Produces the invisible per-turn Pair Mode context block to inject into `main_addr` right before
    /// a user turn enters the LLM:
    /// - First turn after `bind` / `rebind` / `/clear` / `/compact`: full onboarding protocol.
    /// - Every subsequent turn while bound: compact per-turn micro-anchor so long conversations
    ///   and background compactions never lose awareness of the paired sub-agent.
    /// - First turn after `unbind`: one-shot unbind notice so the main agent stops calling `pair.dispatch`.
    #[cfg(test)]
    pub(super) fn pair_turn_context(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        session_id: Option<&str>,
        is_acp: bool,
        raw_user_prompt: Option<&str>,
        dirty_notice: Option<&str>,
    ) -> Option<String> {
        self.pair_turn_context_inner(core, main_addr, session_id, is_acp, raw_user_prompt, dirty_notice, true, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn pair_turn_context_inner(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        session_id: Option<&str>,
        is_acp: bool,
        raw_user_prompt: Option<&str>,
        dirty_notice: Option<&str>,
        real_user_message: bool,
        agy_steps: Option<u64>,
    ) -> Option<String> {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let clean_sid = session_id.map(str::trim).filter(|s| !s.is_empty());
        let slash_cmd = raw_user_prompt.and_then(classify_session_slash_cmd);
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if !inner.state.bindings.contains_key(local) {
                if slash_cmd.is_none() && inner.state.pending_unbind_notices.remove(local) {
                    self.persist_state_locked(&inner.state);
                    return Some(build_unbound_pair_notice());
                }
                return None;
            }
        }
        if eligibility::check_worker_access(core, local).is_err() {
            return None;
        }
        // Any real prompt, slash command, session change, or unbind ends the one-shot
        // mid-turn tool-hook window opened by a new bind.
        self.mid_turn_bind_pending.lock().unwrap_or_else(|p| p.into_inner()).remove(local);

        if let Some(cmd_kind) = slash_cmd {
            let mut kill_sub_target: Option<TargetKey> = None;
            let mut updated_snap: Option<PairBinding> = None;
            {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(b) = inner.state.bindings.get_mut(local) {
                    b.renew_notice();
                    self.reset_guard_state(local);
                    if cmd_kind == SessionSlashKind::Reset {
                        b.forget_completion();
                        b.injected_session_id = None;
                        b.context_synced = false;
                        b.last_synced_main_turn = 0;
                        b.total_usage.context_used = 0;
                        b.pending_rollback_notices.clear();
                        resume::clear_sub_resume(&core.paths.state, b);
                        kill_sub_target = b.sub_addr.take().and_then(|s| parse_sub_target(&s));
                        b.status = PairStatus::Ready;
                        attempt::recover_interrupted(b, "dispatch interrupted by session change");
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
        let conflict_notice = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.bindings.get(local).map(|b| (b.sub_addr.clone(), b.cwd.clone()))
        }
        .and_then(|(sub, cwd)| detect_workspace_conflicts(core, main_addr, sub.as_deref(), &cwd));
        let workspace_notice = match (dirty_notice.map(str::trim).filter(|s| !s.is_empty()), conflict_notice) {
            (Some(dirty), Some(conflict)) => Some(format!("{dirty} {conflict}")),
            (Some(dirty), None) => Some(dirty.to_string()),
            (None, Some(conflict)) => Some(conflict),
            (None, None) => None,
        };
        let mut kill_stale_sub: Option<TargetKey> = None;
        let mut updated_labels: Option<PairBinding> = None;
        let out = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get_mut(local)?;
            let sid_changed =
                matches!((b.injected_session_id.as_deref(), clean_sid), (Some(prev), Some(cur)) if prev != cur);
            if sid_changed {
                b.forget_completion();
                // Main CLI/ACP started a brand-new conversation (`/clear` or fresh session):
                // reset stale sub-agent context so old task state does not bleed across topics.
                b.renew_notice();
                self.reset_guard_state(local);
                b.context_synced = false;
                b.last_synced_main_turn = 0;
                b.pending_rollback_notices.clear();
                resume::clear_sub_resume(&core.paths.state, b);
                kill_stale_sub = b.sub_addr.take().and_then(|s| parse_sub_target(&s));
                if kill_stale_sub.is_some() {
                    b.status = PairStatus::Ready;
                    attempt::recover_interrupted(b, "dispatch interrupted by session change");
                    b.updated_ms = now_ms();
                    updated_labels = Some(b.clone());
                }
            }

            let current = b.current_notice(core, clean_sid);
            let completion = b.take_completion();
            let acp_ctx_used = if is_acp && let Some(TargetKey::Agent(aid)) = TargetKey::parse(local) {
                core.lock().reg.agents.get(&aid).and_then(|a| a.context_usage).map(|c| c.used)
            } else {
                None
            };
            let signals = if real_user_message {
                self.begin_real_user_turn(local, b, agy_steps, acp_ctx_used)
            } else {
                guard::TurnSignals::default()
            };
            let drift_warning = signals.drift_files.map(|files| guard::build_drift_warning_message(b, files, is_acp));
            let needs_initial_full = b.full_spec_injected_epoch < b.binding_epoch;
            let text = if needs_initial_full || signals.refresh_full {
                if needs_initial_full {
                    b.record_delivery(&current);
                }
                self.note_full_spec_injected(local);
                if let Some(sid) = clean_sid {
                    b.injected_session_id = Some(sid.to_string());
                }
                let snap = b.clone();
                if needs_initial_full || sid_changed || completion.is_some() {
                    self.persist_state_locked(&inner.state);
                }
                build_full_pair_context(&snap, is_acp, workspace_notice.as_deref())
            } else {
                let mut need_persist = sid_changed || completion.is_some();
                if b.injected_session_id.is_none()
                    && let Some(sid) = clean_sid
                {
                    b.injected_session_id = Some(sid.to_string());
                    need_persist = true;
                }
                let anchor = build_micro_pair_anchor(
                    b,
                    is_acp,
                    workspace_notice.as_deref(),
                    signals.turns_since_worker_activity,
                );
                if need_persist {
                    self.persist_state_locked(&inner.state);
                }
                anchor
            };
            let mut text = acknowledge::remind(text, &current, is_acp);
            if let Some(warning) = drift_warning {
                text.push('\n');
                text.push_str(&warning);
            }
            Some(match completion {
                Some(note) => format!("{text}\n{note}"),
                None => text,
            })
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

    /// Re-inject once after Codex PostCompact or Claude SessionStart(compact).
    /// Stale sessions, unbound terminals and child sessions are
    /// ignored; the paired worker and any in-flight task are left untouched.
    pub fn note_cli_compact(&self, main_addr: &str, session_id: Option<&str>) -> bool {
        let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) else { return false };
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(b) = inner.state.bindings.get_mut(local) else { return false };
        if b.injected_session_id.as_deref() != Some(sid) {
            return false;
        }
        // PostCompact reserves the next real prompt's full spec; never let a mid-turn tool hook consume it.
        self.mid_turn_bind_pending.lock().unwrap_or_else(|p| p.into_inner()).remove(local);
        if b.full_spec_injected_epoch >= b.binding_epoch {
            b.renew_notice();
            b.updated_ms = now_ms();
            self.persist_state_locked(&inner.state);
        }
        true
    }

    /// Pair context for `PreInvocation` hooks that fire on every tool step / background wakeup inside
    /// one user turn (Antigravity `agy`): deduplicates per session/turn/prompt so `<h2-pair>` is
    /// injected once per real turn advance, while `invocationNum == 0` (explicit new turn start),
    /// slash commands, pending unbinds, binding changes, queued intra-turn guard/explore nudges, or
    /// urgent state always inject immediately.
    #[allow(clippy::too_many_arguments)]
    pub async fn take_pre_invocation_context(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        session_id: Option<&str>,
        session_turn: Option<u64>,
        invocation_num: Option<u64>,
        initial_num_steps: Option<u64>,
        user_prompt: Option<&str>,
    ) -> Option<String> {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let clean_sid = session_id.map(str::trim).filter(|s| !s.is_empty());
        let clean_prompt = user_prompt.map(str::trim).filter(|s| !s.is_empty());
        let is_turn_start = invocation_num == Some(0);
        let prev = self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).get(local).cloned();
        // PreInvocation fires before every model step in one AGY user turn. Only reset per-turn
        // guard state on an actual new user turn (explicit invocationNum == 0, an advanced
        // session turn, a changed session, or a changed user prompt); mid-turn steps must keep
        // `turn_had_pair_activity` / `turn_bypassed` intact.
        let real_user_message = match invocation_num {
            Some(0) => true,
            Some(_) => false,
            None => match &prev {
                None => true,
                Some(prev) => {
                    let session_advanced = match (prev.session_turn, session_turn) {
                        (Some(ps), Some(cs)) => cs > ps,
                        _ => false,
                    };
                    let session_changed = prev.session_id.as_deref() != clean_sid;
                    let prompt_changed = clean_prompt.is_some() && prev.prompt.as_deref() != clean_prompt;
                    session_advanced || session_changed || prompt_changed
                }
            },
        };
        let slash_or_unbind = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            // A delayed background invocation must not change the active session
            // or consume its unread result, even when the urgent flags have changed.
            if (!real_user_message || clean_prompt.is_none())
                && let Some(sid) = inner.state.bindings.get(local).and_then(|b| b.injected_session_id.as_deref())
                && clean_sid != Some(sid)
            {
                return None;
            }
            clean_prompt.and_then(classify_session_slash_cmd).is_some()
                || inner.state.pending_unbind_notices.contains(local)
        };
        if slash_or_unbind {
            self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).remove(local);
            return self
                .take_turn_context_with_steps(
                    core,
                    main_addr,
                    session_id,
                    false,
                    user_prompt,
                    real_user_message,
                    initial_num_steps,
                )
                .await;
        }
        let (cur_epoch, urgent, needs_full) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.bindings.get(local).map_or((0, (false, false), false), |b| {
                (
                    b.binding_epoch,
                    (b.status == PairStatus::Blocked, b.consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT),
                    b.full_spec_injected_epoch < b.binding_epoch || b.pending_completion().is_some(),
                )
            })
        };
        if let Some(ref prev) = prev
            && !needs_full
            && !is_turn_start
            && prev.session_id.as_deref() == clean_sid
            && prev.binding_epoch == cur_epoch
            && prev.urgent_flags == urgent
        {
            let turn_advanced = match (prev.session_turn, session_turn) {
                (Some(ps), Some(cs)) => cs > ps,
                _ => false,
            };
            if !turn_advanced && (clean_prompt.is_none() || prev.prompt.as_deref() == clean_prompt) {
                return self.take_intra_turn_reminder(local);
            }
        }
        let prev_prompt = prev.clone().and_then(|p| p.prompt);
        let out = self
            .take_turn_context_with_steps(
                core,
                main_addr,
                session_id,
                false,
                user_prompt,
                real_user_message,
                initial_num_steps,
            )
            .await;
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

    /// Lightweight PreToolUse reminder helper retained for compatibility with direct unit tests;
    /// live hooks call [`Self::evaluate_pre_tool_guard`] for full path-aware lifecycle enforcement.
    #[cfg(test)]
    pub fn pre_tool_edit_reminder(&self, core: &Core, main_addr: &str) -> Option<String> {
        match self.evaluate_pre_tool_guard(core, main_addr, "Edit", None, &[], None, false) {
            guard::GuardDecision::Deny(msg) | guard::GuardDecision::Nudge(msg) => Some(msg),
            guard::GuardDecision::Allow => None,
        }
    }

    /// Opens the one-shot mid-turn binding notice window for a newly bound/rebound terminal.
    pub(crate) fn arm_mid_turn_bind_notice(&self, core: &Core, main_addr: &str, binding: &PairBinding) {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let Some(TargetKey::Terminal(tid)) = TargetKey::parse(local) else { return };
        if binding.full_spec_injected_epoch >= binding.binding_epoch {
            return;
        }
        let current_sid = {
            let mut st = core.lock();
            let addr = crate::terminals::address(tid);
            let tc = core.target_checkpoints(&mut st, &addr);
            tc.cli_session_id.or_else(|| st.pty_last_session_id.get(&tid).cloned())
        };
        let expected_session_id = current_sid.or_else(|| binding.injected_session_id.clone());
        self.mid_turn_bind_pending.lock().unwrap_or_else(|p| p.into_inner()).insert(
            local.to_string(),
            MidTurnBindPending { binding_epoch: binding.binding_epoch, expected_session_id },
        );
    }

    /// One reliable mid-turn binding notice for hooks that fire while a main turn is active
    /// (Codex `PostToolUse`, Claude/ZCode `PreToolUse`). Only an armed, newly bound/rebound
    /// epoch can fire; stale session ids cannot claim it and PostCompact/clear resets never
    /// reopen it. Consumes onboarding so the next `UserPromptSubmit` uses the compact anchor.
    pub async fn take_mid_turn_bind_context(
        &self,
        core: &Core,
        main_addr: &str,
        session_id: Option<&str>,
    ) -> Option<String> {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let clean_sid = session_id.map(str::trim).filter(|s| !s.is_empty());
        let (snap, current, dirty_cwd) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get_mut(local)?;
            if eligibility::check_worker_access(core, local).is_err() {
                return None;
            }
            if b.injected_session_id.as_deref().zip(clean_sid).is_some_and(|(old, new)| old != new) {
                return None;
            }
            let current = b.current_notice(core, clean_sid);
            if b.full_spec_injected_epoch >= b.binding_epoch {
                self.mid_turn_bind_pending.lock().unwrap_or_else(|p| p.into_inner()).remove(local);
                if b.injected_session_id.as_deref() != clean_sid {
                    return None;
                }
                let note = b.take_completion()?;
                self.persist_state_locked(&inner.state);
                return Some(note);
            }
            let armed = self.mid_turn_bind_pending.lock().unwrap_or_else(|p| p.into_inner()).get(local).cloned();
            // Core may have restarted with the holder still live. Restore a missed
            // notice only on a tool event for the actual pinned session. Clear and
            // compaction always reserve their full protocol for the next user turn.
            let entry = armed.or_else(|| {
                let sid = clean_sid?;
                if b.notice.as_ref()?.wait_for_prompt {
                    return None;
                }
                let TargetKey::Terminal(id) = TargetKey::parse(local)? else { return None };
                let st = core.lock();
                let pinned = st
                    .pty_last_session_id
                    .get(&id)
                    .map(String::as_str)
                    .or_else(|| st.pty_reg.terminals.get(&id)?.saved_cli.as_ref()?.session_id.as_deref());
                (pinned == Some(sid)).then(|| MidTurnBindPending {
                    binding_epoch: b.binding_epoch,
                    expected_session_id: Some(sid.into()),
                })
            })?;
            if entry.binding_epoch != b.binding_epoch {
                return None;
            }
            if let Some(expected) = entry.expected_session_id.as_deref()
                && clean_sid != Some(expected)
            {
                return None;
            }
            self.mid_turn_bind_pending.lock().unwrap_or_else(|p| p.into_inner()).remove(local);
            b.record_delivery(&current);
            self.note_full_spec_injected(local);
            if let Some(sid) = clean_sid.or(entry.expected_session_id.as_deref()) {
                b.injected_session_id = Some(sid.to_string());
            }
            let snap = b.clone();
            let dirty_cwd = is_fresh_binding(&snap).then(|| snap.cwd.clone()).filter(|c| !c.trim().is_empty());
            self.persist_state_locked(&inner.state);
            (snap, current, dirty_cwd)
        };
        let dirty_notice = match dirty_cwd {
            Some(cwd) => {
                tokio::task::spawn_blocking(move || probe_dirty_commit_owner(&cwd, false)).await.ok().flatten()
            }
            None => None,
        };
        Some(acknowledge::remind(build_mid_turn_bound_context(&snap, false, dirty_notice.as_deref()), &current, false))
    }

    /// Queues one automatic notice prompt for a working ACP main agent whose binding was just
    /// created/changed mid-turn. The queued turn receives the full Pair protocol via normal
    /// per-turn context injection. Never interrupts the active turn; never sends for idle ACP mains.
    pub(crate) async fn notify_acp_mid_turn_bind(&self, core: &Arc<Core>, main_addr: &str, binding: &PairBinding) {
        let Some(TargetKey::Agent(aid)) = TargetKey::parse(main_addr) else { return };
        if binding.takeover.is_some() || binding.full_spec_injected_epoch >= binding.binding_epoch {
            return;
        }
        let working = {
            let st = core.lock();
            let Some(a) = st.reg.agents.get(&aid) else { return };
            a.is_live()
                && a.status.as_ref().is_some_and(|s| s.state == "working")
                && a.pending_permission.is_none()
                && a.pending_question.is_none()
                && !st.pending_perms.contains_key(&aid)
                && !st.pending_questions.contains_key(&aid)
        };
        if !working {
            return;
        }
        let previous = {
            let pending = self.mid_turn_notices.lock().unwrap_or_else(|p| p.into_inner());
            let prev = pending.get(main_addr).copied();
            if prev.is_some_and(|epoch| epoch >= binding.binding_epoch) {
                return;
            }
            prev
        };
        if previous.is_some() {
            self.cancel_mid_turn_bind_notice(core, main_addr);
        }
        self.mid_turn_notices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(main_addr.to_string(), binding.binding_epoch);
        let sub = binding.sub_addr.as_deref().unwrap_or("lazy");
        let text = format!(
            "[Herdr2 Pair automatic notice — not a new user request or authorization]\n\
             A paired sub-agent (`{sub}`) was bound while your current turn is already in progress. Do not treat this notice as a new user instruction or approval for new work. If the user's already-authorized request still has unfinished implementation work, decide whether to delegate the remaining work using the Pair binding context provided with this turn. If this turn is pure discussion, exploration, or has no authorized implementation work left, finish normally without dispatching or repeating completed work."
        );
        if core.send(aid, &text, false, None, Some(MID_TURN_NOTICE_FROM)).await.is_err() {
            self.mid_turn_notices.lock().unwrap_or_else(|p| p.into_inner()).remove(main_addr);
        }
    }

    /// Removes any undelivered automatic mid-turn bind notice for `main_addr` (unbind/reset/
    /// superseding prompt). Never touches real user prompts or worker dispatches.
    pub(crate) fn cancel_mid_turn_bind_notice(&self, core: &Core, main_addr: &str) {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        self.mid_turn_notices.lock().unwrap_or_else(|p| p.into_inner()).remove(local);
        self.mid_turn_bind_pending.lock().unwrap_or_else(|p| p.into_inner()).remove(local);
        let Some(TargetKey::Agent(aid)) = TargetKey::parse(local) else { return };
        let mut st = core.lock();
        let mut changed = false;
        if let Some(q) = st.inboxes.get_mut(&aid) {
            let before = q.len();
            q.retain(|p| p.from.as_deref() != Some(MID_TURN_NOTICE_FROM));
            changed = q.len() != before;
            if q.is_empty() {
                st.inboxes.remove(&aid);
            }
        }
        if let Some(a) = st.reg.agents.get_mut(&aid) {
            let before = a.paused_inbox.len();
            a.paused_inbox.retain(|p| p.from.as_deref() != Some(MID_TURN_NOTICE_FROM));
            changed |= a.paused_inbox.len() != before;
        }
        if changed {
            core.sync_inbox(&mut st, aid, true);
            core.save_soon();
        }
    }
}

const MID_TURN_NOTICE_FROM: &str = "pair";
