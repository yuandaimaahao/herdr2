use super::*;

pub(super) fn is_pair_sub_or_reviewer_record(rec: &Value) -> bool {
    is_pair_sub_record(rec) || is_pair_reviewer_record(rec)
}

/// Pair sub-agents and independent reviewers only expose `idle`, `working`, or `done`
/// to the user — never `blocked` ("待确认") or `starting`.
pub(super) fn normalize_pair_worker_status(raw: Option<&str>, turn: u64, had_done: bool) -> &'static str {
    match raw {
        Some("working") => "working",
        Some("done") => "done",
        Some("blocked" | "error") => {
            if turn > 0 || had_done {
                "done"
            } else {
                "idle"
            }
        }
        _ => "idle",
    }
}

pub(super) fn should_release_manual_status(
    entry: &ManualStatus,
    now: Instant,
    cur_action_at: Option<Instant>,
    cur_turn: u64,
    cur_raw_state: Option<&str>,
    is_reported: bool,
) -> bool {
    if entry.status.is_none() {
        return false;
    }
    if cur_action_at > entry.latched_action_at && cur_action_at.is_some_and(|t| t > entry.set_at) {
        return true;
    }
    if is_reported && entry.label_synced && now.saturating_duration_since(entry.set_at) > Duration::from_millis(800) {
        if cur_turn > entry.latched_turn {
            return true;
        }
        if entry.latched_raw_state.as_deref() != Some("working") && cur_raw_state == Some("working") {
            return true;
        }
    }
    false
}

pub(super) fn should_release_blocked_hold(
    hold: &BlockedHold,
    has_manual_status: bool,
    cur_action_at: Option<Instant>,
    cur_turn: u64,
    cur_has_pending_permission: bool,
    cur_raw_state: Option<&str>,
    cur_inbox_len: u64,
    cur_is_reported: bool,
) -> bool {
    if has_manual_status {
        return true;
    }
    if cur_action_at > hold.latched_action_at {
        return true;
    }
    if hold.had_pending_permission && !cur_has_pending_permission {
        return true;
    }
    if hold.is_acp {
        if cur_turn > hold.latched_turn || cur_inbox_len > 0 {
            return true;
        }
        if cur_raw_state == Some("working") && !cur_has_pending_permission {
            return true;
        }
    } else if cur_is_reported {
        if cur_raw_state == Some("working") && !cur_has_pending_permission {
            return true;
        }
        if matches!(hold.latched_raw_state.as_deref(), Some("blocked") | None)
            && matches!(cur_raw_state, Some("idle" | "done"))
        {
            return true;
        }
        if cur_turn > hold.latched_turn && !matches!(cur_raw_state, Some("blocked" | "error")) {
            return true;
        }
    }
    false
}

pub(super) fn parse_manual_status_label(raw: &str) -> Option<(String, Option<u64>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (word, turn) = match trimmed.split_once('@') {
        Some((w, t)) => (w.trim(), t.trim().parse::<u64>().ok()),
        None => (trimmed, None),
    };
    let canonical = match word {
        "idle" | "working" | "blocked" | "done" => word,
        _ => return None,
    };
    Some((canonical.to_owned(), turn))
}

pub(super) fn normalize_manual_status(raw: &str) -> Option<Option<&'static str>> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "idle" => Some(Some("idle")),
        "working" => Some(Some("working")),
        "blocked" | "needs_you" | "needs-you" => Some(Some("blocked")),
        "done" => Some(Some("done")),
        "auto" | "clear" | "reset" => Some(None),
        _ => None,
    }
}

impl AppWindow {
    pub(super) fn resolve_terminal_tend_status(
        &mut self,
        addr: &str,
        republished: &mut bool,
    ) -> Option<(bool, bool, bool, Option<String>, Option<String>)> {
        let rec = self.live.get(addr)?;
        let is_acp = is_acp_addr(addr) || rec.get("acp").and_then(Value::as_bool) == Some(true);
        let is_agent_prog = rec.pointer("/program/agent").and_then(Value::as_bool) == Some(true);
        let is_pair_worker = is_pair_sub_or_reviewer_record(rec);
        let turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
        let manual = rec
            .get("manual_status")
            .and_then(Value::as_str)
            .filter(|s| !(is_pair_worker && matches!(*s, "blocked" | "error")))
            .map(str::to_owned);
        let raw_word = rec.get("status").and_then(Value::as_str).map(str::to_owned);
        let word = if is_pair_worker {
            let had_done = self.model.status(addr) == Some("done");
            Some(normalize_pair_worker_status(raw_word.as_deref(), turn, had_done).to_owned())
        } else {
            raw_word.clone()
        };
        if is_pair_worker && raw_word.as_deref() != word.as_deref() {
            if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut) {
                obj.insert("status".into(), word.as_deref().map_or(Value::Null, |s| json!(s)));
                obj.insert("ai_status_summary".into(), Value::Null);
                obj.insert("ai_status_kind".into(), Value::Null);
            }
            self.blocked_holds.remove(addr);
            *republished = true;
        }
        Some((is_acp, is_agent_prog, is_pair_worker, manual, word))
    }

    pub(super) fn handle_agent_status_cmd(&mut self, a: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let raw = Self::arg(a, "status").unwrap_or_default();
        let Some(next) = normalize_manual_status(raw) else {
            return self.fail("agent.status requires --status idle|working|blocked|done|auto");
        };
        let t = Self::owned(a, "terminal")
            .or_else(|| self.peeked_agent.clone())
            .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
            .or_else(|| self.shown_agent())
            .unwrap_or_default();
        let Some(rec) = self.live.get(&t) else {
            return self.fail(format!("no running terminal {t:?}"));
        };
        if next == Some("blocked") && is_pair_sub_or_reviewer_record(rec) {
            return self.fail("pair sub-agent and reviewer statuses only support idle, working, done, or auto");
        }
        let app = rec
            .pointer("/report/app")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| rec.get("agent").and_then(Value::as_str).filter(|s| !s.is_empty()))
            .or_else(|| rec.pointer("/program/key").and_then(Value::as_str))
            .map(str::to_owned);
        let next_owned = next.map(str::to_owned);
        let cur_turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
        let cur_raw_state = rec
            .get("raw_state")
            .and_then(Value::as_str)
            .or_else(|| rec.pointer("/report/state").and_then(Value::as_str))
            .or_else(|| rec.get("status").and_then(Value::as_str))
            .map(str::to_owned);
        let latched_action_at = self.latest_user_action_at(&t, cx);
        self.release_blocked_hold(&t);
        self.manual_statuses.insert(t.clone(), ManualStatus {
            status: next_owned.clone(),
            set_at: Instant::now(),
            label_synced: next.is_none(),
            latched_action_at,
            latched_turn: cur_turn,
            latched_raw_state: cur_raw_state,
        });
        if next.is_some() {
            self.ai_terminal_states.remove(&t);
            self.pending_ai_alerts.retain(|(a, _)| a != &t);
        }
        if let Some(obj) = self.live.get_mut(&t).and_then(Value::as_object_mut) {
            obj.insert("manual_status".into(), next.map_or(Value::Null, |s| json!(s)));
            if next.is_some() {
                obj.insert("ai_status_summary".into(), Value::Null);
                obj.insert("ai_status_kind".into(), Value::Null);
            }
        }
        self.model.set_manual_status(&t, next_owned, app.clone());
        if next.is_none() {
            self.refresh_inferred_statuses(cx);
            let word = self.live.get(&t).and_then(|r| r.get("status")).and_then(Value::as_str).map(str::to_owned);
            let looking = self.visible_addresses().iter().any(|v| v == &t) && self.window_active;
            self.model.set_word(&t, word, app, looking);
        }
        if let Some(a) = self.model.agents.get(&t)
            && let Some(obj) = self.live.get_mut(&t).and_then(Value::as_object_mut)
        {
            obj.insert("working_since".into(), a.working_since.map_or(Value::Null, |v| json!(v)));
            obj.insert("work_ms".into(), a.work_ms.map_or(Value::Null, |v| json!(v)));
            obj.insert("total_work_ms".into(), json!(a.total_work_ms));
        }
        mods::publish_terminals(self.ordered_live_values());
        self.sync(window, cx);
        self.refresh_snapshot_mods(cx);
        Self::write_core_label(
            self.core.clone(),
            t,
            "herdr.status",
            next.map_or_else(String::new, str::to_owned),
            cx,
        );
    }
    pub(super) fn effective_away_status(&self, addr: &str, rec: &Value) -> Option<String> {
        if is_trashed_record(rec)
            || self.closing_terminals.contains_key(addr)
            || rec.get("state").and_then(Value::as_str) != Some("live")
        {
            return None;
        }
        let is_acp = rec.get("acp").and_then(Value::as_bool) == Some(true) || is_acp_addr(addr);
        let is_agent_prog = rec.pointer("/program/agent").and_then(Value::as_bool) == Some(true);
        let is_shell_prog = !is_acp
            && !is_agent_prog
            && rec.pointer("/program/shell").and_then(Value::as_bool) == Some(true);
        if is_shell_prog {
            return None;
        }
        let manual = self
            .model
            .agents
            .get(addr)
            .and_then(|a| a.manual_status.as_deref())
            .or_else(|| rec.get("manual_status").and_then(Value::as_str))
            .filter(|s| !s.is_empty());
        let mut status = self
            .model
            .status(addr)
            .or(manual)
            .or_else(|| rec.get("status").and_then(Value::as_str))
            .unwrap_or_default();
        if status.is_empty() {
            return None;
        }
        let is_standalone_lineage = rec
            .pointer("/lineage/kind")
            .and_then(Value::as_str)
            .is_some_and(|k| matches!(k.to_ascii_lowercase().replace('_', "-").as_str(), "handoff" | "fork"));
        let is_pinned = rec
            .pointer("/labels/herdr.pinned")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty());
        let has_live_parent = rec
            .get("parent")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .is_some_and(|p| {
                self.live.get(p).is_some_and(|pr| {
                    pr.get("state").and_then(Value::as_str) == Some("live")
                        && !is_trashed_record(pr)
                        && !self.closing_terminals.contains_key(p)
                })
            });
        let is_pair_worker = is_pair_sub_or_reviewer_record(rec);
        if is_pair_worker {
            let turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
            let norm = normalize_pair_worker_status(Some(status), turn, status == "done");
            return Some(norm.to_owned());
        }
        if manual.is_none() && has_live_parent && !is_standalone_lineage && !is_pinned && status == "done" {
            status = "idle";
        }
        Some(status.to_owned())
    }

    pub(super) fn reconcile_briefing_away(&self, agents: &[Value]) -> bool {
        let Some(away) = mods::shared("briefing.away") else {
            return false;
        };
        let Some(obj) = away.as_object() else {
            return false;
        };
        let mut urgent_addrs: HashSet<String> = HashSet::new();
        for a in agents {
            if let (Some(addr), Some(st)) = (
                a.get("address").and_then(Value::as_str),
                a.get("status").and_then(Value::as_str),
            ) && matches!(st, "blocked" | "done" | "error")
            {
                urgent_addrs.insert(addr.to_owned());
            }
        }
        for (addr, rec) in &self.live {
            if let Some(st) = self.effective_away_status(addr, rec)
                && matches!(st.as_str(), "blocked" | "done" | "error")
            {
                urgent_addrs.insert(addr.clone());
            }
        }
        if let Some(arr) = obj.get("changed_addresses").and_then(Value::as_array) {
            let mut remaining: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .filter(|addr| urgent_addrs.contains(*addr))
                .map(str::to_owned)
                .collect();
            remaining.sort();
            remaining.dedup();
            if remaining.is_empty() {
                mods::set_shared_ephemeral("briefing.away".into(), Value::Null);
                return true;
            }
            let prev: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
            let cur_count = obj.get("changed_count").and_then(Value::as_u64).unwrap_or(0) as usize;
            if remaining.len() != prev.len()
                || cur_count != remaining.len()
                || remaining.iter().map(String::as_str).ne(prev.into_iter())
            {
                let mut next = obj.clone();
                next.insert("changed_count".into(), json!(remaining.len()));
                next.insert("changed_addresses".into(), json!(remaining));
                mods::set_shared_ephemeral("briefing.away".into(), Value::Object(next));
                return true;
            }
            return false;
        }
        let prev_count = obj.get("changed_count").and_then(Value::as_u64).unwrap_or(0) as usize;
        let next_count = prev_count.min(urgent_addrs.len());
        if next_count == 0 {
            mods::set_shared_ephemeral("briefing.away".into(), Value::Null);
            return true;
        }
        if next_count != prev_count {
            let mut next = obj.clone();
            next.insert("changed_count".into(), json!(next_count));
            mods::set_shared_ephemeral("briefing.away".into(), Value::Object(next));
            return true;
        }
        false
    }


    /// Resolves canonical `(status_source, status_kind, status_reason)` for an agent/terminal
    /// so sidebar rows, pane headers, peek, tabs, and briefing share one coherent explanation.
    pub(super) fn status_presentation_meta(
        &self,
        addr: &str,
        effective_status: Option<&str>,
    ) -> (Option<&'static str>, Option<String>, Option<String>) {
        let Some(eff) = effective_status else {
            return (None, None, None);
        };
        if eff == "ended" {
            return (Some("protocol"), None, None);
        }
        let manual = self
            .model
            .agents
            .get(addr)
            .and_then(|a| a.manual_status.as_deref())
            .or_else(|| self.live.get(addr).and_then(|r| r.get("manual_status")).and_then(Value::as_str))
            .filter(|s| !s.is_empty());
        if manual.is_some() {
            return (Some("manual"), None, None);
        }
        let Some(rec) = self.live.get(addr) else {
            return (Some("protocol"), None, None);
        };
        if is_pair_sub_or_reviewer_record(rec) && eff != "working" {
            let is_acp = is_acp_addr(addr) || rec.get("acp").and_then(Value::as_bool) == Some(true);
            let is_reported = is_acp || rec.get("reported").and_then(Value::as_bool) == Some(true);
            return (Some(if is_reported { "protocol" } else { "inferred" }), None, None);
        }
        let is_acp = is_acp_addr(addr) || rec.get("acp").and_then(Value::as_bool) == Some(true);
        let is_reported = is_acp || rec.get("reported").and_then(Value::as_bool) == Some(true);

        if eff == "blocked"
            && let Some(perm) = rec.get("pending_permission").filter(|v| v.is_object())
        {
            let title = perm.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            return (Some("permission"), Some("permission".into()), title);
        }
        if eff == "blocked"
            && let Some(q) = rec.get("pending_question").filter(|v| v.is_object())
        {
            let title = q.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            return (Some("protocol"), Some("question".into()), title);
        }
        if eff == "blocked"
            && let Some(hold) = self.blocked_holds.get(addr)
        {
            let kind = hold
                .ai_kind
                .clone()
                .or_else(|| rec.pointer("/report/kind").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned));
            let reason = hold.ai_summary.clone().or_else(|| {
                rec.pointer("/report/msg")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.starts_with("approval needed"))
                    .map(str::to_owned)
            });
            return (Some(hold.source), kind, reason);
        }
        let ai_kind = rec.get("ai_status_kind").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let ai_summary = rec.get("ai_status_summary").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        if ai_summary.is_some() || ai_kind.is_some() {
            return (Some("ai"), ai_kind, ai_summary);
        }
        let rep_kind = rec.pointer("/report/kind").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let rep_msg = rec
            .pointer("/report/msg")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("approval needed"))
            .map(str::to_owned);
        if rep_msg.is_some() || rep_kind.is_some() {
            let src = if is_acp && matches!(rep_kind.as_deref(), Some("question" | "auth")) {
                "ai"
            } else {
                "protocol"
            };
            return (Some(src), rep_kind, rep_msg);
        }
        let src = if is_reported { "protocol" } else { "inferred" };
        (Some(src), None, None)
    }

    /// Lazily backfills and continuously refreshes `semantic_title` / `micro_summary` via Core's
    /// `ai.summarize_agent` for live ACP and PTY CLI agent sessions as conversation content progresses.
    pub(super) fn refresh_missing_semantic_digests(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if !self.core.supports_ai() {
            return;
        }
        let include_ai = self.ai_unavailable_until.is_none_or(|until| now >= until);
        let mut jobs: Vec<(String, DigestWatermark, Option<String>)> = Vec::new();
        for addr in &self.live_order {
            if self.ai_digest_inflight.len() + jobs.len() >= 3 {
                break;
            }
            if self.closing_terminals.contains_key(addr) || self.ai_digest_inflight.contains(addr) {
                continue;
            }
            let Some(rec) = self.live.get(addr) else {
                continue;
            };
            if rec.pointer("/labels/herdr.trashed").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
                continue;
            }
            let is_acp = is_acp_addr(addr) || rec.get("acp").and_then(Value::as_bool) == Some(true);
            let is_shell = !is_acp
                && rec.pointer("/program/shell").and_then(Value::as_bool) == Some(true)
                && rec.pointer("/program/agent").and_then(Value::as_bool) != Some(true);
            let is_agent = !is_shell
                && (is_acp
                    || rec.pointer("/program/agent").and_then(Value::as_bool) == Some(true)
                    || rec.get("reported").and_then(Value::as_bool) == Some(true));
            if !is_agent {
                continue;
            }
            let has_title = rec
                .get("semantic_title")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            let has_summary = rec
                .get("micro_summary")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            let missing = !has_title || !has_summary;
            let turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
            let transcript_seq = rec.get("transcript_seq").and_then(Value::as_u64).unwrap_or(0);
            let status = rec.get("status").and_then(Value::as_str).map(str::to_owned);
            let (output_at, typed_at, view_title) = if is_acp {
                (None, None, None)
            } else if let Some(view) = self.best_terminal_view(addr, cx) {
                let v = view.read(cx);
                let vt = (!v.title.is_empty() && v.title != *addr).then(|| v.title.clone());
                (v.last_output_at(), v.last_typed_at(), vt)
            } else {
                (None, None, None)
            };
            let raw_title = view_title.unwrap_or_else(|| {
                rec.get("title").and_then(Value::as_str).unwrap_or_default().to_owned()
            });
            // Strip spinner/status prefix glyphs so OSC spinner animations never look like title changes.
            let title = crate::terminal::shown_title(&raw_title).into_owned();
            let status_title = digest_status_title(rec);

            let should_refresh = match self.ai_digest_attempted.get(addr) {
                None => missing
                    || (!is_acp
                        && (output_at.is_some()
                            || typed_at.is_some()
                            || turn > 0
                            || !title.is_empty()
                            || !status_title.is_empty())),
                Some(prev) => {
                    let since_last = now.saturating_duration_since(prev.attempted_at);
                    let turn_changed = prev.turn != turn;
                    let seq_changed = prev.transcript_seq != transcript_seq;
                    let status_changed = prev.status != status;
                    let title_changed = digest_title_changed(prev, &title, &status_title);
                    let activity_changed = prev.output_at != output_at || prev.typed_at != typed_at;
                    let output_quiet = output_at.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(1200));

                    if missing {
                        if turn_changed || seq_changed || status_changed || title_changed || activity_changed {
                            since_last >= Duration::from_secs(2)
                                && (is_acp || output_quiet || since_last >= Duration::from_secs(5))
                        } else {
                            since_last >= Duration::from_secs(20)
                        }
                    } else if is_acp {
                        // Core pushes deterministic + AI digest events on ACP turns; app only refreshes
                        // as a quiet safety net when a new turn starts.
                        turn_changed && since_last >= Duration::from_secs(15)
                    } else if title_changed {
                        since_last >= Duration::from_secs(6)
                    } else if status_changed || turn_changed {
                        since_last >= Duration::from_secs(6)
                    } else if activity_changed {
                        (output_quiet && since_last >= Duration::from_secs(12))
                            || since_last >= Duration::from_secs(25)
                    } else if matches!(status.as_deref(), Some("working" | "done" | "blocked")) && output_at.is_none() {
                        // Background/structured-view PTY CLI with no local TerminalView timestamps.
                        since_last >= Duration::from_secs(25)
                    } else {
                        false
                    }
                }
            };
            if !should_refresh {
                continue;
            }
            let wm = DigestWatermark {
                turn,
                transcript_seq,
                status: status.clone(),
                title,
                status_title,
                output_at,
                typed_at,
                attempted_at: now,
            };
            jobs.push((addr.clone(), wm, status));
        }

        for (addr, wm, status) in jobs {
            self.ai_digest_inflight.insert(addr.clone());
            self.ai_digest_attempted.insert(addr.clone(), wm);
            let core = self.core.clone();
            let language = self.person.language.clone();
            let mut params = json!({
                "target": addr,
                "language": language,
                "includeAi": include_ai,
            });
            if let Some(st) = status {
                params["status"] = Value::String(st);
            }
            cx.spawn(async move |this, cx| {
                let res = cx.background_executor().spawn(async move { core.summarize_agent(params) }).await;
                let _ = this.update(cx, |this, cx| {
                    this.ai_digest_inflight.remove(&addr);
                    let Ok(val) = res else {
                        return;
                    };
                    let semantic_title = val
                        .get("semanticTitle")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let micro_summary = val
                        .get("microSummary")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    if semantic_title.is_none() && micro_summary.is_none() {
                        return;
                    }
                    let mut updated = false;
                    if let Some(obj) = this.live.get_mut(&addr).and_then(Value::as_object_mut) {
                        let is_shell = obj.get("program").and_then(|p| p.get("shell")).and_then(Value::as_bool) == Some(true)
                            && obj.get("program").and_then(|p| p.get("agent")).and_then(Value::as_bool) != Some(true);
                        let still_agent = !is_shell
                            && (obj.get("acp").and_then(Value::as_bool) == Some(true)
                                || obj.get("program").and_then(|p| p.get("agent")).and_then(Value::as_bool) == Some(true)
                                || obj.get("reported").and_then(Value::as_bool) == Some(true));
                        if !still_agent {
                            return;
                        }
                        updated = apply_digest_result(obj, semantic_title, micro_summary);
                    }
                    if updated {
                        mods::publish_terminals(this.ordered_live_values());
                        this.publish(cx);
                        this.refresh_snapshot_mods(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub(super) fn is_parked_terminal_record(r: &Value) -> bool {
        r.get("reason").and_then(Value::as_str) == Some("parked")
            && r.get("pid").is_none_or(Value::is_null)
    }

    /// Normalizes one listed PTY terminal record (`status`, `program`, `report`, `raw_title`, `title`),
    /// tracking PID-scoped child shells (`shell_child_seen`) and preserving agent identity & metadata
    /// across idle `"parked"` transitions even when a remote/legacy core omits CLI argv or status.
    pub(super) fn normalize_listed_terminal(&mut self, obj: &mut serde_json::Map<String, Value>) -> Option<String> {
        let addr = obj.get("address").and_then(Value::as_str).map(str::to_owned);
        let term_pid = obj.get("pid").and_then(Value::as_u64);
        let fg_pid = obj.get("foreground").and_then(|f| f.get("pid")).and_then(Value::as_u64);
        if let Some(a) = &addr {
            match term_pid {
                Some(tp) => {
                    if self.shell_child_seen.get(a).is_some_and(|&prev_tp| prev_tp != tp) {
                        self.shell_child_seen.remove(a);
                    }
                    if let Some(fp) = fg_pid
                        && tp != fp
                    {
                        self.shell_child_seen.insert(a.clone(), tp);
                    }
                }
                None => {
                    self.shell_child_seen.remove(a);
                }
            }
        }
        let child_seen = addr
            .as_deref()
            .zip(term_pid)
            .is_some_and(|(a, tp)| self.shell_child_seen.get(a) == Some(&tp));
        let is_parked = obj.get("reason").and_then(Value::as_str) == Some("parked") && term_pid.is_none();
        let is_trashed_obj = obj
            .get("labels")
            .and_then(|l| l.get("herdr.trashed"))
            .is_some_and(|v| v.as_bool() == Some(true) || v.as_str().is_some_and(|s| !s.trim().is_empty()));
        if term_pid.is_none()
            && obj.get("foreground").is_none_or(Value::is_null)
            && obj.get("state").and_then(Value::as_str) == Some("live")
            && let Some(a) = addr.as_deref()
            && let Some(prev) = self.live.get(a)
        {
            let prev_spawn_cwd = prev.get("cwd").and_then(Value::as_str).map(str::trim);
            let prev_live_cwd = self
                .cwds
                .get(a)
                .map(String::as_str)
                .or_else(|| prev.pointer("/foreground/cwd").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let cur_cwd = obj.get("cwd").and_then(Value::as_str).map(str::trim).unwrap_or_default();
            if let Some(live_cwd) = prev_live_cwd
                && (cur_cwd.is_empty() || Some(cur_cwd) == prev_spawn_cwd)
            {
                obj.insert("cwd".into(), json!(live_cwd));
            }
        }
        let mut report = obj.remove("status").unwrap_or(Value::Null);
        let mut word = report
            .get("state")
            .cloned()
            .unwrap_or_else(|| if report.is_string() { report.clone() } else { Value::Null });
        let argv = effective_running_argv(obj, child_seen);
        let mut prog = program_of(&report, argv.as_ref());
        if is_parked
            && !is_trashed_obj
            && let Some(prev) = addr.as_deref().and_then(|a| self.live.get(a))
            && prev.pointer("/program/agent").and_then(Value::as_bool) == Some(true)
        {
            if prog.get("agent").and_then(Value::as_bool) != Some(true) {
                prog = prev["program"].clone();
            }
            if report.is_null() {
                if let Some(mut prev_rep) = prev.get("report").filter(|r| !r.is_null()).cloned() {
                    if prev_rep
                        .get("state")
                        .and_then(Value::as_str)
                        .is_some_and(|s| matches!(s, "working" | "blocked" | "starting" | "error"))
                        && let Some(ro) = prev_rep.as_object_mut()
                    {
                        ro.insert("state".into(), json!("idle"));
                        ro.remove("kind");
                        ro.remove("progress");
                    }
                    word = prev_rep.get("state").cloned().unwrap_or_else(|| json!("idle"));
                    report = prev_rep;
                } else if word.is_null() {
                    word = json!("idle");
                }
            }
            for key in ["semantic_title", "micro_summary", "work_ms", "total_work_ms"] {
                if obj.get(key).is_none_or(Value::is_null)
                    && let Some(pv) = prev.get(key).filter(|v| !v.is_null())
                {
                    obj.insert(key.into(), pv.clone());
                }
            }
            if obj.get("title").and_then(Value::as_str).is_none_or(str::is_empty)
                && let Some(pt) = prev
                    .get("raw_title")
                    .or_else(|| prev.get("title"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            {
                obj.insert("title".into(), json!(pt));
            }
        }
        obj.insert("status".into(), word);
        obj.insert("program".into(), prog);
        obj.insert("report".into(), report);
        if let Some(raw_title) = obj.get("title").and_then(Value::as_str).map(str::to_owned) {
            let shown = crate::terminal::shown_title(&raw_title).into_owned();
            obj.insert("raw_title".into(), raw_title.into());
            obj.insert("title".into(), shown.into());
        }
        addr
    }
}

/// OSC 7501 root status title (e.g. Antigravity's dynamic naming) normalized like OSC titles.
pub(super) fn digest_status_title(rec: &Value) -> String {
    let raw = rec.pointer("/report/title").and_then(Value::as_str).unwrap_or_default();
    crate::terminal::shown_title(raw).into_owned()
}

/// New digest refresh trigger when either the terminal OSC title or OSC 7501 report title changes.
pub(super) fn digest_title_changed(prev: &DigestWatermark, title: &str, status_title: &str) -> bool {
    prev.title != title || prev.status_title != status_title
}

/// Applies a Core `ai.summarize_agent` result to a live terminal record. Core already enforces
/// lock/preserve semantics, so any non-empty semanticTitle returned by Core may replace the old one.
pub(super) fn apply_digest_result(
    obj: &mut serde_json::Map<String, Value>,
    semantic_title: Option<String>,
    micro_summary: Option<String>,
) -> bool {
    let mut updated = false;
    if let Some(st) = semantic_title
        && obj.get("semantic_title").and_then(Value::as_str) != Some(st.as_str())
    {
        obj.insert("semantic_title".into(), Value::String(st));
        updated = true;
    }
    if let Some(ms) = micro_summary
        && obj.get("micro_summary").and_then(Value::as_str) != Some(ms.as_str())
    {
        obj.insert("micro_summary".into(), Value::String(ms));
        updated = true;
    }
    updated
}

fn auto_tab_label_matches(
    candidate: &str,
    rec: Option<&Value>,
    addr_lower: &str,
    short_addr: &str,
) -> bool {
    if candidate == addr_lower || candidate == short_addr {
        return true;
    }
    if let Some(r) = rec {
        for ptr in ["/program/name", "/program/key", "/agent"] {
            if let Some(v) = r.pointer(ptr).and_then(Value::as_str)
                && candidate == v.trim().to_ascii_lowercase()
            {
                return true;
            }
        }
    }
    matches!(
        candidate,
        "terminal"
            | "终端"
            | "shell"
            | "zsh"
            | "bash"
            | "sh"
            | "fish"
            | "nu"
            | "nushell"
            | "dash"
            | "pwsh"
            | "powershell"
            | "powershell 7"
            | "windows powershell"
            | "cmd"
            | "command prompt"
            | "git bash"
            | "wsl"
            | "dos prompt"
            | "headless"
            | "claude"
            | "claude code"
            | "claude-code"
            | "claude-agent-acp"
            | "claude-code-acp"
            | "codex"
            | "codex-acp"
            | "codex-cli"
            | "antigravity"
            | "antigravity cli"
            | "antigravity-cli"
            | "agy"
            | "agy.real"
            | "agy-cli"
            | "opencode"
            | "opencode-ai"
            | "cursor"
            | "cursor-agent"
            | "cursor agent"
            | "pi"
            | "pi-acp"
            | "pig"
            | "omp"
            | "oh-my-pi"
            | "qwen"
            | "qwen code"
            | "qwen-code"
            | "gemini"
            | "gemini cli"
            | "gemini-cli"
            | "kimi"
            | "kimi code"
            | "kimi-code"
            | "kimi-cli"
            | "kimicodecli"
            | "kiro"
            | "kiro-cli"
            | "qoder"
            | "qodercli"
            | "qoder-cli"
            | "qodercn"
            | "qoder-cn"
            | "qoderclicn"
            | "qoder-cli-cn"
            | "qoder cn"
            | "copilot"
            | "github copilot"
            | "github-copilot"
            | "amp"
            | "grok"
            | "grok-cli"
            | "grok-build"
            | "hermes"
            | "hermes-acp"
            | "hermes-agent"
            | "goose"
            | "crush"
            | "dsh"
            | "dsh-tui"
            | "dst"
            | "deepseek"
            | "deepseek harness"
            | "zcode"
            | "zcode-cli"
            | "zcode-acp-server"
            | "trae"
            | "trae cli"
            | "traecli"
            | "traex"
            | "trae-cli"
            | "mastra code"
            | "mastracode"
            | "command code"
            | "command-code"
            | "prime"
            | "prime-agent"
            | "empryo"
            | "muse"
            | "ollama"
            | "codebuddy"
            | "codebuddy-code"
            | "cbc"
            | "codebuddy-cli"
            | "glm"
            | "glm-acp-agent"
            | "agent"
    )
}

pub(super) fn is_auto_tab_name_for_addr(tab_name: &str, rec: Option<&Value>, addr: &str) -> bool {
    let trimmed = tab_name.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    let addr_lower = addr.trim().to_ascii_lowercase();
    let short_addr = addr_lower.rsplit_once('/').map_or(addr_lower.as_str(), |(_, s)| s);
    if auto_tab_label_matches(&lower, rec, &addr_lower, short_addr) {
        return true;
    }
    let Some((machine, _)) = lower.split_once('/') else {
        return false;
    };
    let machine = machine.trim();
    if machine.is_empty() || machine == "." || machine == ".." || machine.chars().any(char::is_whitespace) {
        return false;
    }
    lower.rsplit_once('/').is_some_and(|(_, suffix)| {
        !suffix.is_empty() && auto_tab_label_matches(suffix, rec, &addr_lower, short_addr)
    })
}
