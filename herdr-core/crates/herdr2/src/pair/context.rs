//! Automatic binding and main-session context injection.
use super::*;

impl PairRuntime {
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
            takeover: None,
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
    /// - First turn after `bind` / `rebind` / `/clear` / `/compact`: full onboarding protocol.
    /// - Every subsequent turn while bound: compact per-turn micro-anchor so long conversations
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
                        b.total_usage.context_used = 0;
                        b.pending_rollback_notices.clear();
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
                b.pending_rollback_notices.clear();
                kill_stale_sub = b.sub_addr.take().and_then(|s| parse_sub_target(&s));
                if kill_stale_sub.is_some() {
                    b.status = PairStatus::Ready;
                    attempt::recover_interrupted(b, "dispatch interrupted by session change");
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

    /// Queues one full Pair-protocol re-injection for the currently bound Codex main session
    /// that just reported `PostCompact`. Stale sessions, unbound terminals and child sessions are
    /// ignored; the paired worker and any in-flight task are left untouched.
    pub fn note_codex_post_compact(&self, main_addr: &str, session_id: Option<&str>) -> bool {
        let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) else { return false };
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(b) = inner.state.bindings.get_mut(local) else { return false };
        if b.injected_session_id.as_deref() != Some(sid) {
            return false;
        }
        if b.full_spec_injected_epoch >= b.binding_epoch {
            b.full_spec_injected_epoch = 0;
            b.updated_ms = now_ms();
            self.persist_state_locked(&inner.state);
        }
        true
    }

    /// Pair context for `PreInvocation` hooks that fire on every tool step / background wakeup inside
    /// one user turn (Antigravity `agy`): deduplicates per session/turn/prompt so `<h2-pair>` is
    /// injected once per real turn advance, while `invocationNum == 0` (explicit new turn start),
    /// slash commands, pending unbinds, binding changes or urgent state always inject immediately.
    pub async fn take_pre_invocation_context(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        session_id: Option<&str>,
        session_turn: Option<u64>,
        invocation_num: Option<u64>,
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
        let is_turn_start = invocation_num == Some(0);
        let prev = self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).get(local).cloned();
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

    /// Lightweight non-blocking PreToolUse reminder when a main CLI agent attempts to directly
    /// edit code files while a healthy paired sub-agent is bound with zero dispatches so far.
    pub fn pre_tool_edit_reminder(&self, main_addr: &str) -> Option<String> {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let b = inner.state.bindings.get(local)?;
        if b.status != PairStatus::Ready
            || b.active_dispatch_id.is_some()
            || !b.history.is_empty()
            || b.takeover.is_some()
        {
            return None;
        }
        let sub = b.sub_addr.as_deref().unwrap_or("lazy");
        let spec = format_sub_spec_brief(&b.spec);
        Some(format!(
            "<h2-pair event=\"delegation-reminder\" sub=\"{sub}\" spec=\"{spec}\">\n\
             A paired sub-agent (`{sub}`, {spec}) is bound and ready (0 dispatches so far). Unless the user explicitly asked for direct local edits or you are only writing a plan/doc file, delegate code changes via `h2 pair dispatch --stdin --compact --acceptance '...' <<'EOF'` instead of editing source files directly.\n\
             </h2-pair>"
        ))
    }
}
