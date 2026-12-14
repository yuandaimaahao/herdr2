use super::*;

#[derive(Clone, Debug)]
pub(super) struct ManualStatus {
    /// `Some("idle" | "working" | "blocked" | "done")`, or `None` while clearing (`"auto"`).
    pub(super) status: Option<String>,
    pub(super) set_at: Instant,
    /// True once `herdr.status` has been observed back from core (or originally hydrated from core).
    pub(super) label_synced: bool,
    /// User concrete action watermark captured when the manual status was set.
    pub(super) latched_action_at: Option<Instant>,
    /// Core turn watermark captured when the manual status was set.
    pub(super) latched_turn: u64,
    /// Raw execution state (`working` / `blocked` / `idle` / `done`) captured when set.
    pub(super) latched_raw_state: Option<String>,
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
    // If an external agent/CLI triggered a brand-new turn or working run after the override settled,
    // resume live tracking automatically while ignoring passive polls on the existing turn.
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

#[derive(Clone, Debug)]
pub(super) struct BlockedHold {
    /// Preserved blocker kind (`permission`, `question`, `auth`, `error`) while held.
    pub(super) ai_kind: Option<String>,
    /// Preserved human-readable blocker summary while held.
    pub(super) ai_summary: Option<String>,
    /// Source of the blocked judgment (`permission`, `ai`, `protocol`, `inferred`).
    pub(super) source: &'static str,
    /// Concrete user action watermark captured when entering `"blocked"`.
    pub(super) latched_action_at: Option<Instant>,
    /// Core turn watermark captured when entering `"blocked"`.
    pub(super) latched_turn: u64,
    /// Core raw/reported execution state captured when entering `"blocked"`.
    pub(super) latched_raw_state: Option<String>,
    /// Whether `pending_permission` was present when entering `"blocked"`.
    pub(super) had_pending_permission: bool,
    /// Whether this address is a headless ACP agent.
    pub(super) is_acp: bool,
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
        // Protocol-reported PTY agents (OSC 7501 / hooks such as Claude Code, Codex, Antigravity):
        // passive UI events (focus/resize/redraw/draft typing/bare Enter) never mutate Core's
        // reported state or turn. Release automatically whenever Core reports the agent genuinely
        // resumed working, advanced to a newer non-blocked turn (e.g. driven externally via
        // `h2 pair` / `h2 send` / `h2 keys`), or cleared a protocol-reported/unreported startup
        // `"blocked"` gate such as `"trust this folder"`.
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum RenameFocus {
    #[default]
    Tab,
    Space,
    Agent(Option<String>),
    Files,
}

#[derive(Clone, Debug)]
pub(super) struct AiTerminalVerdict {
    pub(super) screen_hash: u64,
    pub(super) output_at: Option<Instant>,
    pub(super) typed_at: Option<Instant>,
    pub(super) state: &'static str,
    pub(super) kind: String,
    pub(super) summary: String,
    pub(super) semantic_title: String,
    pub(super) micro_summary: String,
    pub(super) decided_at: Instant,
    pub(super) working_rechecks: u8,
}

#[derive(Clone, Debug)]
pub(super) struct DigestWatermark {
    pub(super) turn: u64,
    pub(super) transcript_seq: u64,
    pub(super) status: Option<String>,
    pub(super) title: String,
    pub(super) output_at: Option<Instant>,
    pub(super) typed_at: Option<Instant>,
    pub(super) attempted_at: Instant,
}

impl AppWindow {
    pub(super) fn latest_user_action_at(&self, addr: &str, cx: &App) -> Option<Instant> {
        let term_action = self
            .terms
            .values()
            .filter(|t| t.address == addr)
            .filter_map(|t| t.view.read(cx).last_action_at())
            .max();
        match (self.user_action_at.get(addr).copied(), term_action) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Records a concrete user operation targeting `addr` (app command or JS `h2` action),
    /// releasing any `"blocked"` hold and clearing any manual override so live tracking resumes.
    pub(super) fn record_user_action(&mut self, addr: &str, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.user_action_at.insert(addr.to_owned(), now);
        self.release_blocked_hold(addr);
        let had_manual_entry = self.manual_statuses.remove(addr).is_some_and(|e| e.status.is_some());
        let had_manual_label = self
            .live
            .get(addr)
            .and_then(|r| r.pointer("/labels/herdr.status"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if had_manual_entry || had_manual_label {
            if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut) {
                obj.insert("manual_status".into(), Value::Null);
                if let Some(labels) = obj.get_mut("labels").and_then(Value::as_object_mut) {
                    labels.remove("herdr.status");
                }
            }
            let app = self
                .live
                .get(addr)
                .and_then(|r| {
                    r.pointer("/report/app")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| r.get("agent").and_then(Value::as_str).filter(|s| !s.is_empty()))
                        .or_else(|| r.pointer("/program/key").and_then(Value::as_str))
                })
                .map(str::to_owned);
            self.model.set_manual_status(addr, None, app);
            Self::write_core_label(self.core.clone(), addr.to_owned(), "herdr.status", String::new(), cx);
        }
    }

    pub(super) fn drain_mod_interactions(&mut self, cx: &mut Context<Self>) -> HashSet<String> {
        let mut touched = HashSet::new();
        for target in mods::take_interacted_agents() {
            let resolved = if self.live.contains_key(&target) {
                Some(target)
            } else {
                self.live
                    .keys()
                    .find(|k| k.rsplit_once('/').is_some_and(|(_, local)| local == target))
                    .cloned()
            };
            if let Some(addr) = resolved {
                self.record_user_action(&addr, cx);
                touched.insert(addr);
            }
        }
        touched
    }

    /// Resolves any explicit manual status override (`herdr.status`) for `addr`.
    /// Manual status overrides the current snapshot, and automatically releases back to live
    /// tracking once a concrete new operation occurs on `addr` (or when reset to `"auto"`).
    pub(super) fn resolve_manual_status(&mut self, addr: &str, cx: &mut Context<Self>) -> Option<String> {
        let rec = self.live.get(addr)?;
        let label_raw = rec.pointer("/labels/herdr.status").and_then(Value::as_str).unwrap_or_default().to_owned();
        let cur_turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
        let cur_raw_state = rec
            .get("raw_state")
            .and_then(Value::as_str)
            .or_else(|| rec.pointer("/report/state").and_then(Value::as_str))
            .or_else(|| rec.get("status").and_then(Value::as_str))
            .map(str::to_owned);
        let is_reported = is_acp_addr(addr)
            || rec.get("acp").and_then(Value::as_bool) == Some(true)
            || rec.get("reported").and_then(Value::as_bool) == Some(true);
        let cur_action_at = self.latest_user_action_at(addr, cx);
        let now = Instant::now();

        if !self.manual_statuses.contains_key(addr)
            && !label_raw.is_empty()
            && let Some((word, _)) = parse_manual_status_label(&label_raw)
        {
            self.manual_statuses.insert(addr.to_owned(), ManualStatus {
                status: Some(word),
                set_at: now,
                label_synced: true,
                latched_action_at: cur_action_at,
                latched_turn: cur_turn,
                latched_raw_state: cur_raw_state.clone(),
            });
        } else if let Some(entry) = self.manual_statuses.get_mut(addr) {
            if !label_raw.is_empty() {
                if let Some((word, _)) = parse_manual_status_label(&label_raw) {
                    if entry.status.as_deref() == Some(word.as_str()) {
                        entry.label_synced = true;
                    } else if now.saturating_duration_since(entry.set_at) > Duration::from_millis(800) {
                        entry.status = Some(word);
                        entry.set_at = now;
                        entry.label_synced = true;
                        entry.latched_action_at = cur_action_at;
                        entry.latched_turn = cur_turn;
                        entry.latched_raw_state = cur_raw_state.clone();
                    }
                }
            } else if entry.status.is_some()
                && (entry.label_synced || now.saturating_duration_since(entry.set_at) > Duration::from_millis(800))
            {
                // Cleared on core (by a concrete operation or explicit reset).
                self.manual_statuses.remove(addr);
                return None;
            }
        }

        let auto_release = self.manual_statuses.get(addr).is_some_and(|entry| {
            should_release_manual_status(entry, now, cur_action_at, cur_turn, cur_raw_state.as_deref(), is_reported)
        });
        if auto_release {
            self.manual_statuses.remove(addr);
            if !label_raw.is_empty() {
                if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut)
                    && let Some(labels) = obj.get_mut("labels").and_then(Value::as_object_mut)
                {
                    labels.remove("herdr.status");
                }
                Self::write_core_label(self.core.clone(), addr.to_owned(), "herdr.status", String::new(), cx);
            }
            return None;
        }

        let st_opt = self.manual_statuses.get(addr).and_then(|e| e.status.clone());
        if st_opt.is_none() && label_raw.is_empty() {
            self.manual_statuses.remove(addr);
        }
        st_opt
    }

    pub(super) fn latch_blocked_hold(
        &mut self,
        addr: &str,
        ai_kind: Option<String>,
        ai_summary: Option<String>,
        source: &'static str,
        cx: &App,
    ) {
        if self.manual_statuses.get(addr).is_some_and(|e| e.status.is_some()) {
            return;
        }
        let Some(rec) = self.live.get(addr) else {
            return;
        };
        if rec.get("manual_status").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
            return;
        }
        let is_acp = is_acp_addr(addr) || rec.get("acp").and_then(Value::as_bool) == Some(true);
        let is_agent_prog = rec.pointer("/program/agent").and_then(Value::as_bool) == Some(true);
        if !is_acp && !is_agent_prog {
            return;
        }
        let has_pending_perm = rec.get("pending_permission").is_some_and(Value::is_object)
            || rec.get("pending_question").is_some_and(Value::is_object);
        let eff_source = if has_pending_perm { "permission" } else { source };
        if let Some(existing) = self.blocked_holds.get_mut(addr) {
            if ai_kind.is_some() {
                existing.ai_kind = ai_kind;
            }
            if ai_summary.is_some() {
                existing.ai_summary = ai_summary;
            }
            existing.had_pending_permission |= has_pending_perm;
            if has_pending_perm {
                existing.source = "permission";
            }
            return;
        }
        let latched_action_at = self.latest_user_action_at(addr, cx);
        let latched_turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
        let latched_raw_state = rec
            .get("raw_state")
            .and_then(Value::as_str)
            .or_else(|| rec.pointer("/report/state").and_then(Value::as_str))
            .or_else(|| rec.get("report").and_then(Value::as_str))
            .map(str::to_owned);
        self.blocked_holds.insert(addr.to_owned(), BlockedHold {
            ai_kind,
            ai_summary,
            source: eff_source,
            latched_action_at,
            latched_turn,
            latched_raw_state,
            had_pending_permission: has_pending_perm,
            is_acp,
        });
    }

    pub(super) fn release_blocked_hold(&mut self, addr: &str) -> bool {
        if self.blocked_holds.remove(addr).is_some() {
            self.ai_terminal_states.remove(addr);
            if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut) {
                let is_acp = is_acp_addr(addr) || obj.get("acp").and_then(Value::as_bool) == Some(true);
                let has_perm = obj.get("pending_permission").is_some_and(Value::is_object)
                    || obj.get("pending_question").is_some_and(Value::is_object);
                if !has_perm {
                    obj.insert("ai_status_summary".into(), Value::Null);
                    obj.insert("ai_status_kind".into(), Value::Null);
                    obj.insert("status_source".into(), Value::Null);
                    if obj.get("status").and_then(Value::as_str) == Some("blocked") {
                        let restored = if is_acp {
                            let raw_state = obj.get("raw_state").and_then(Value::as_str);
                            let inbox_len = obj.get("inbox_len").and_then(Value::as_u64).unwrap_or(0);
                            match raw_state {
                                Some("working") => json!("working"),
                                Some("starting") if inbox_len > 0 => json!("working"),
                                Some("starting") => json!("starting"),
                                Some("blocked" | "error") => json!("blocked"),
                                _ => json!("idle"),
                            }
                        } else {
                            let rep = obj
                                .get("report")
                                .and_then(|r| r.get("state").and_then(Value::as_str).or_else(|| r.as_str()));
                            match rep {
                                Some("blocked" | "error") | None => Value::Null,
                                Some(s) => json!(s),
                            }
                        };
                        obj.insert("status".into(), restored);
                    }
                }
            }
            true
        } else {
            false
        }
    }

    /// Reconciles active `"blocked"` holds against concrete user operations / manual status changes,
    /// and re-applies still-held `"blocked"` state onto `self.live` so passive events (focus, resize,
    /// redraw, typing unsent drafts, arrow keys, bare Enter on idle, list refreshes) never clear `"blocked"`.
    /// Returns `(released_addrs, live_updated)`.
    pub(super) fn reconcile_blocked_holds(&mut self, pre_released: HashSet<String>, cx: &App) -> (HashSet<String>, bool) {
        let mut released: HashSet<String> = pre_released;
        let held_addrs: Vec<String> = self.blocked_holds.keys().cloned().collect();
        for addr in held_addrs {
            let Some(rec) = self.live.get(&addr) else {
                self.blocked_holds.remove(&addr);
                continue;
            };
            let Some(hold) = self.blocked_holds.get(&addr) else {
                continue;
            };
            let has_manual = self.manual_statuses.get(&addr).is_some_and(|e| e.status.is_some())
                || rec.get("manual_status").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
            let cur_action_at = self.latest_user_action_at(&addr, cx);
            let cur_turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
            let cur_has_perm = rec.get("pending_permission").is_some_and(Value::is_object)
                || rec.get("pending_question").is_some_and(Value::is_object);
            let cur_raw_state = rec
                .get("raw_state")
                .and_then(Value::as_str)
                .or_else(|| rec.pointer("/report/state").and_then(Value::as_str))
                .or_else(|| rec.get("report").and_then(Value::as_str));
            let cur_inbox_len = rec.get("inbox_len").and_then(Value::as_u64).unwrap_or(0);
            let cur_is_reported = hold.is_acp || rec.get("reported").and_then(Value::as_bool) == Some(true);
            if should_release_blocked_hold(
                hold,
                has_manual,
                cur_action_at,
                cur_turn,
                cur_has_perm,
                cur_raw_state,
                cur_inbox_len,
                cur_is_reported,
            ) {
                self.release_blocked_hold(&addr);
                released.insert(addr);
            }
        }
        let mut live_updated = !released.is_empty();
        let still_held: Vec<(String, Option<String>, Option<String>, &'static str)> = self
            .blocked_holds
            .iter()
            .map(|(a, h)| (a.clone(), h.ai_kind.clone(), h.ai_summary.clone(), h.source))
            .collect();
        for (addr, ai_kind, ai_summary, source) in still_held {
            if let Some(obj) = self.live.get_mut(&addr).and_then(Value::as_object_mut) {
                let want_status = json!("blocked");
                let want_source = json!(source);
                let want_kind = ai_kind.as_deref().map_or(Value::Null, |s| json!(s));
                let want_summary = ai_summary.as_deref().map_or(Value::Null, |s| json!(s));
                if obj.get("status") != Some(&want_status) {
                    obj.insert("status".into(), want_status);
                    live_updated = true;
                }
                if obj.get("status_source") != Some(&want_source) {
                    obj.insert("status_source".into(), want_source);
                    live_updated = true;
                }
                if ai_kind.is_some() && obj.get("ai_status_kind") != Some(&want_kind) {
                    obj.insert("ai_status_kind".into(), want_kind);
                    live_updated = true;
                }
                if ai_summary.is_some() && obj.get("ai_status_summary") != Some(&want_summary) {
                    obj.insert("ai_status_summary".into(), want_summary);
                    live_updated = true;
                }
            }
        }
        (released, live_updated)
    }

    /// Infer execution state on live non-7501 PTY terminals running an interactive coding CLI agent.
    /// Deterministic rules always run synchronously at 0ms; when quiet + ambiguous (`idle`), dispatches
    /// a debounced async fallback to Core's `ai.classify_terminal_state` RPC.
    pub(super) fn refresh_inferred_statuses(&mut self, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        struct ArbitrationJob {
            addr: String,
            program: Option<String>,
            raw_title: String,
            screen_hash: u64,
            output_at: Option<Instant>,
            typed_at: Option<Instant>,
            tail_lines: Vec<String>,
            last_user_prompt: Option<String>,
            next_rechecks: u8,
            fallback_state: &'static str,
            is_reported: bool,
        }
        let mut updates: Vec<(String, Value, Value, Value, Option<String>, Option<String>)> = Vec::new();
        let mut clear_verdicts: Vec<String> = Vec::new();
        let mut clear_ai_fields: Vec<String> = Vec::new();
        let mut newly_blocked: Vec<(String, Option<String>, Option<String>, &'static str)> = Vec::new();
        let mut jobs: Vec<ArbitrationJob> = Vec::new();
        let can_ai = self.core.supports_ai() && self.ai_unavailable_until.is_none_or(|until| now >= until);

        for (addr, rec) in &self.live {
            let manually_held = match self.manual_statuses.get(addr) {
                Some(entry) => entry.status.is_some(),
                None => rec.pointer("/labels/herdr.status").and_then(Value::as_str).is_some_and(|s| !s.is_empty()),
            };
            if rec.get("acp").and_then(Value::as_bool) == Some(true) || manually_held {
                if self.ai_terminal_states.contains_key(addr) {
                    clear_verdicts.push(addr.clone());
                }
                if manually_held
                    && (rec.get("ai_status_summary").is_some_and(|v| !v.is_null())
                        || rec.get("ai_status_kind").is_some_and(|v| !v.is_null()))
                {
                    clear_ai_fields.push(addr.clone());
                }
                continue;
            }
            if self.blocked_holds.contains_key(addr) {
                // Already latched as "blocked" until the user converses or manually changes status:
                // never re-run deterministic VT detection or AI classification.
                continue;
            }
            let is_agent = rec.pointer("/program/agent").and_then(Value::as_bool) == Some(true);
            let is_reported = rec.get("reported").and_then(Value::as_bool) == Some(true);
            let is_parked = rec.get("reason").and_then(Value::as_str) == Some("parked")
                && rec.get("pid").is_none_or(Value::is_null);
            if is_reported {
                let core_state = rec
                    .pointer("/report/state")
                    .and_then(Value::as_str)
                    .or_else(|| (is_agent && is_parked).then_some("idle"));
                let core_kind = rec.pointer("/report/kind").and_then(Value::as_str);
                let arbitrate_reported_blocked = core_state == Some("blocked")
                    && !matches!(core_kind, Some("permission" | "auth"))
                    && can_ai;
                if !is_agent || (!matches!(core_state, Some("idle" | "done")) && !arbitrate_reported_blocked) {
                    if self.ai_terminal_states.contains_key(addr) {
                        clear_verdicts.push(addr.clone());
                    }
                    continue;
                }
                let base_state: &'static str = match core_state {
                    Some("done") => "done",
                    Some("blocked") => "blocked",
                    _ => "idle",
                };
                let non_blocked_base: &'static str = if core_state == Some("done") { "done" } else { "idle" };
                let raw_title = rec.get("raw_title").and_then(Value::as_str).unwrap_or_default();
                let view = self.best_terminal_view(addr, cx);
                let recent_submit = view.as_ref().is_some_and(|v| v.read(cx).has_recent_submit(now));
                let conf = view.as_ref().map_or(crate::terminal::QuietBlockConfidence::None, |v| v.read(cx).quiet_blocked_confidence(now));
                let (want, want_summary, want_kind, cached_sem_title, cached_micro) = if recent_submit {
                    if self.ai_terminal_states.contains_key(addr) {
                        clear_verdicts.push(addr.clone());
                    }
                    (Value::String("working".into()), Value::Null, Value::Null, None, None)
                } else if conf == crate::terminal::QuietBlockConfidence::ExplicitPrompt {
                    if self.ai_terminal_states.contains_key(addr) {
                        clear_verdicts.push(addr.clone());
                    }
                    (Value::String("blocked".into()), Value::Null, Value::Null, None, None)
                } else if let Some(view) = view {
                    let det_default: &'static str = if conf == crate::terminal::QuietBlockConfidence::AmbiguousText {
                        "blocked"
                    } else {
                        base_state
                    };
                    // When AI is available, avoid prematurely flashing "blocked" on ambiguous text before AI confirms.
                    let pending_state: &'static str = if can_ai && conf == crate::terminal::QuietBlockConfidence::AmbiguousText && base_state != "blocked" {
                        non_blocked_base
                    } else {
                        det_default
                    };
                    let v = view.read(cx);
                    let output_at = v.last_output_at();
                    let typed_at = v.last_typed_at();
                    let cached = self.ai_terminal_states.get(addr).filter(|c| c.output_at == output_at && c.typed_at == typed_at);
                    if cached.is_none() && self.ai_terminal_states.contains_key(addr) {
                        clear_verdicts.push(addr.clone());
                    }
                    let (eff_state, eff_summary, eff_kind, eff_sem_title, eff_micro, need_ai) = match cached {
                        Some(c) => {
                            let st = if c.state == "blocked" { "blocked" } else { non_blocked_base };
                            let sum = if c.summary.is_empty() { Value::Null } else { Value::String(c.summary.clone()) };
                            let kind = if c.kind.is_empty() { Value::Null } else { Value::String(c.kind.clone()) };
                            let sem = (!c.semantic_title.is_empty()).then(|| c.semantic_title.clone());
                            let ms = (!c.micro_summary.is_empty()).then(|| c.micro_summary.clone());
                            (st, sum, kind, sem, ms, false)
                        }
                        None => (pending_state, Value::Null, Value::Null, None, None, true),
                    };
                    if need_ai
                        && can_ai
                        && !self.ai_inflight.contains(addr)
                        && self.ai_inflight.len() + jobs.len() < 3
                        && self.ai_last_attempt.get(addr).is_none_or(|t| now.saturating_duration_since(*t) >= Duration::from_millis(1500))
                        && output_at.is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(1000))
                        && typed_at.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(1200))
                    {
                        let (screen_hash, tail_lines) = v.tail_snapshot_for_arbitration(20);
                        if !tail_lines.is_empty() {
                            jobs.push(ArbitrationJob {
                                addr: addr.clone(),
                                program: rec.pointer("/program/key").and_then(Value::as_str).map(str::to_owned),
                                raw_title: raw_title.to_owned(),
                                screen_hash,
                                output_at,
                                typed_at,
                                tail_lines,
                                last_user_prompt: v.last_submitted_prompt(),
                                next_rechecks: 0,
                                fallback_state: det_default,
                                is_reported: true,
                            });
                        }
                    }
                    (Value::String(eff_state.to_owned()), eff_summary, eff_kind, eff_sem_title, eff_micro)
                } else {
                    // Detached: keep the cached AI verdict.
                    term_retention::detached_reported_status(base_state, non_blocked_base, self.ai_terminal_states.get(addr))
                };
                let cur_status = rec.get("status").unwrap_or(&Value::Null);
                let cur_summary = rec.get("ai_status_summary").unwrap_or(&Value::Null);
                let cur_kind = rec.get("ai_status_kind").unwrap_or(&Value::Null);
                let has_core_sem = rec.get("semantic_title").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
                let has_core_micro = rec.get("micro_summary").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
                let fill_sem = (!has_core_sem).then_some(cached_sem_title).flatten();
                let fill_micro = (!has_core_micro).then_some(cached_micro).flatten();
                if cur_status != &want || cur_summary != &want_summary || cur_kind != &want_kind || fill_sem.is_some() || fill_micro.is_some() {
                    updates.push((addr.clone(), want, want_summary, want_kind, fill_sem, fill_micro));
                }
                continue;
            }
            let (want, want_summary, want_kind, cached_sem_title, cached_micro) = if is_agent {
                let raw_title = rec.get("raw_title").and_then(Value::as_str).unwrap_or_default();
                let view = self.best_terminal_view(addr, cx);
                let (det, needs_ai) = view
                    .as_ref()
                    .map(|v| v.read(cx).inferred_agent_state_with_confidence(raw_title, now))
                    .unwrap_or(("idle", false));
                if view.is_none() {
                    // Detached: never blind "idle"; keep verdict/prev status.
                    term_retention::detached_unreported_status(raw_title, rec, self.ai_terminal_states.get(addr))
                } else if !needs_ai {
                    if self.ai_terminal_states.contains_key(addr) {
                        clear_verdicts.push(addr.clone());
                    }
                    (Value::String(det.to_owned()), Value::Null, Value::Null, None, None)
                } else if let Some(view) = view {
                    // When AI is available, keep ambiguous conversational tails in finished ("idle" => "done" in UI)
                    // until AI confirms the agent genuinely asked the user a blocking question.
                    let pending_det: &'static str = if can_ai && det == "blocked" { "idle" } else { det };
                    let v = view.read(cx);
                    let output_at = v.last_output_at();
                    let typed_at = v.last_typed_at();
                    let cached = self.ai_terminal_states.get(addr).filter(|c| c.output_at == output_at && c.typed_at == typed_at);
                    if cached.is_none() && self.ai_terminal_states.contains_key(addr) {
                        clear_verdicts.push(addr.clone());
                    }
                    let (eff_state, eff_summary, eff_kind, eff_sem_title, eff_micro, need_recheck, next_rechecks) = match cached {
                        Some(c) => {
                            let recheck = c.state == "working"
                                && c.working_rechecks < 2
                                && now.saturating_duration_since(c.decided_at) >= Duration::from_secs(15);
                            let sum = if c.summary.is_empty() { Value::Null } else { Value::String(c.summary.clone()) };
                            let kind = if c.kind.is_empty() { Value::Null } else { Value::String(c.kind.clone()) };
                            let st = (!c.semantic_title.is_empty()).then(|| c.semantic_title.clone());
                            let ms = (!c.micro_summary.is_empty()).then(|| c.micro_summary.clone());
                            (c.state, sum, kind, st, ms, recheck, c.working_rechecks.saturating_add(1))
                        }
                        None => (pending_det, Value::Null, Value::Null, None, None, true, 0),
                    };
                    if need_recheck
                        && can_ai
                        && !self.ai_inflight.contains(addr)
                        && self.ai_inflight.len() + jobs.len() < 3
                        && self.ai_last_attempt.get(addr).is_none_or(|t| now.saturating_duration_since(*t) >= Duration::from_millis(1500))
                        && output_at.is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(1000))
                        && typed_at.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(1200))
                    {
                        let (screen_hash, tail_lines) = v.tail_snapshot_for_arbitration(20);
                        if !tail_lines.is_empty()
                            && cached.is_none_or(|c| c.screen_hash != screen_hash || c.state == "working")
                        {
                            jobs.push(ArbitrationJob {
                                addr: addr.clone(),
                                program: rec.pointer("/program/key").and_then(Value::as_str).map(str::to_owned),
                                raw_title: raw_title.to_owned(),
                                screen_hash,
                                output_at,
                                typed_at,
                                tail_lines,
                                last_user_prompt: v.last_submitted_prompt(),
                                next_rechecks,
                                fallback_state: det,
                                is_reported: false,
                            });
                        }
                    }
                    (Value::String(eff_state.to_owned()), eff_summary, eff_kind, eff_sem_title, eff_micro)
                } else { unreachable!("view Some above") }
            } else {
                if self.ai_terminal_states.contains_key(addr) {
                    clear_verdicts.push(addr.clone());
                }
                (Value::Null, Value::Null, Value::Null, None, None)
            };
            let cur_status = rec.get("status").unwrap_or(&Value::Null);
            let cur_summary = rec.get("ai_status_summary").unwrap_or(&Value::Null);
            let cur_kind = rec.get("ai_status_kind").unwrap_or(&Value::Null);
            let has_core_sem = rec.get("semantic_title").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
            let has_core_micro = rec.get("micro_summary").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
            let fill_sem = (!has_core_sem).then_some(cached_sem_title).flatten();
            let fill_micro = (!has_core_micro).then_some(cached_micro).flatten();
            if cur_status != &want || cur_summary != &want_summary || cur_kind != &want_kind || fill_sem.is_some() || fill_micro.is_some() {
                updates.push((addr.clone(), want, want_summary, want_kind, fill_sem, fill_micro));
            }
        }
        for addr in clear_verdicts {
            self.ai_terminal_states.remove(&addr);
        }
        let mut changed = !updates.is_empty();
        for addr in clear_ai_fields {
            if let Some(obj) = self.live.get_mut(&addr).and_then(Value::as_object_mut) {
                obj.insert("ai_status_summary".into(), Value::Null);
                obj.insert("ai_status_kind".into(), Value::Null);
                changed = true;
            }
        }
        for (addr, want, want_summary, want_kind, fill_sem, fill_micro) in updates {
            if want.as_str() == Some("blocked") {
                let kind_opt = want_kind.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                let summary_opt = want_summary.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                let src = if summary_opt.is_some() || kind_opt.is_some() { "ai" } else { "inferred" };
                newly_blocked.push((addr.clone(), kind_opt, summary_opt, src));
            }
            if let Some(obj) = self.live.get_mut(&addr).and_then(Value::as_object_mut) {
                obj.insert("status".into(), want);
                obj.insert("ai_status_summary".into(), want_summary);
                obj.insert("ai_status_kind".into(), want_kind);
                if let Some(st) = fill_sem {
                    obj.insert("semantic_title".into(), Value::String(st));
                }
                if let Some(ms) = fill_micro {
                    obj.insert("micro_summary".into(), Value::String(ms));
                }
            }
        }
        for (addr, ai_kind, ai_summary, src) in newly_blocked {
            self.latch_blocked_hold(&addr, ai_kind, ai_summary, src, cx);
        }
        for job in jobs {
            self.ai_inflight.insert(job.addr.clone());
            self.ai_last_attempt.insert(job.addr.clone(), now);
            let core = self.core.clone();
            let language = self.person.language.clone();
            let params = json!({
                "program": job.program,
                "rawTitle": job.raw_title,
                "tailLines": job.tail_lines,
                "lastUserPrompt": job.last_user_prompt,
                "language": language,
            });
            let addr = job.addr;
            let screen_hash = job.screen_hash;
            let output_at = job.output_at;
            let typed_at = job.typed_at;
            let next_rechecks = job.next_rechecks;
            let fallback_state = job.fallback_state;
            let job_reported = job.is_reported;
            cx.spawn(async move |this, cx| {
                let res = cx.background_executor().spawn(async move { core.classify_terminal_state(params) }).await;
                let _ = this.update(cx, |this, cx| {
                    this.ai_inflight.remove(&addr);
                    let Ok(val) = res else {
                        return;
                    };
                    if val.get("usedAi").and_then(Value::as_bool) != Some(true) {
                        this.ai_unavailable_until = Some(Instant::now() + Duration::from_secs(30));
                        return;
                    }
                    // Guard against stale results: discard if terminal received new output or user input.
                    let Some(view) = this.best_terminal_view(&addr, cx) else {
                        return;
                    };
                    let v = view.read(cx);
                    if v.last_output_at() != output_at || v.last_typed_at() != typed_at {
                        return;
                    }
                    let Some(rec) = this.live.get(&addr) else {
                        return;
                    };
                    let rec_reported = rec.get("reported").and_then(Value::as_bool) == Some(true);
                    let core_state = rec.pointer("/report/state").and_then(Value::as_str);
                    let core_kind = rec.pointer("/report/kind").and_then(Value::as_str);
                    let allowed_reported = matches!(core_state, Some("idle" | "done"))
                        || (core_state == Some("blocked") && !matches!(core_kind, Some("permission" | "auth")));
                    if rec.get("acp").and_then(Value::as_bool) == Some(true)
                        || this.blocked_holds.contains_key(&addr)
                        || this.manual_statuses.get(&addr).is_some_and(|e| e.status.is_some())
                        || rec.get("manual_status").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
                        || rec.pointer("/labels/herdr.status").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
                        || rec.pointer("/program/agent").and_then(Value::as_bool) != Some(true)
                        || (rec_reported && !allowed_reported)
                    {
                        return;
                    }
                    let accepted = val.get("accepted").and_then(Value::as_bool) == Some(true);
                    let turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
                    let raw_state = val.get("state").and_then(Value::as_str).unwrap_or("idle");
                    let _ = fallback_state;
                    let (mapped_state, kind, summary) = if accepted {
                        let mapped = if rec_reported || job_reported {
                            match raw_state {
                                "blocked" | "error" => "blocked",
                                _ if core_state == Some("done") => "done",
                                _ => "idle",
                            }
                        } else {
                            match raw_state {
                                "working" => "working",
                                "blocked" | "error" => "blocked",
                                _ => "idle",
                            }
                        };
                        let k = val.get("kind").and_then(Value::as_str).unwrap_or(raw_state).to_owned();
                        let s = val.get("summary").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                        (mapped, k, s)
                    } else {
                        // AI evaluated the screen (`usedAi == true`) and did NOT confirm a blocking question/error:
                        // keep it in the completed/idle path rather than falling back to a false "blocked" state.
                        let non_blocked = if (rec_reported || job_reported) && core_state == Some("done") {
                            "done"
                        } else {
                            "idle"
                        };
                        (non_blocked, String::new(), String::new())
                    };
                    let allow_digest = accepted && !(raw_state == "idle" && turn == 0 && typed_at.is_none());
                    let semantic_title = if allow_digest {
                        val.get("semanticTitle").and_then(Value::as_str).unwrap_or("").trim().to_owned()
                    } else {
                        String::new()
                    };
                    let micro_summary = if allow_digest {
                        val.get("microSummary").and_then(Value::as_str).unwrap_or("").trim().to_owned()
                    } else {
                        String::new()
                    };
                    let verdict = AiTerminalVerdict {
                        screen_hash,
                        output_at,
                        typed_at,
                        state: mapped_state,
                        kind: kind.clone(),
                        summary: summary.clone(),
                        semantic_title: semantic_title.clone(),
                        micro_summary: micro_summary.clone(),
                        decided_at: Instant::now(),
                        working_rechecks: next_rechecks,
                    };
                    this.ai_terminal_states.insert(addr.clone(), verdict);
                    let child = rec.get("parent").and_then(Value::as_str).is_some_and(|p| !p.is_empty());
                    let hold_kind = (!kind.is_empty()).then(|| kind.clone());
                    let hold_summary = (!summary.is_empty()).then(|| summary.clone());
                    if let Some(obj) = this.live.get_mut(&addr).and_then(Value::as_object_mut) {
                        obj.insert("status".into(), Value::String(mapped_state.to_owned()));
                        obj.insert(
                            "ai_status_kind".into(),
                            if kind.is_empty() { Value::Null } else { Value::String(kind) },
                        );
                        obj.insert(
                            "ai_status_summary".into(),
                            if summary.is_empty() { Value::Null } else { Value::String(summary) },
                        );
                        let has_sem = obj.get("semantic_title").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
                        if !has_sem && !semantic_title.is_empty() {
                            obj.insert("semantic_title".into(), Value::String(semantic_title));
                        }
                        if !micro_summary.is_empty() {
                            obj.insert("micro_summary".into(), Value::String(micro_summary));
                        }
                    }
                    if mapped_state == "blocked" {
                        this.latch_blocked_hold(&addr, hold_kind, hold_summary, "ai", cx);
                    }
                    let app = this
                        .live
                        .get(&addr)
                        .and_then(|r| r.pointer("/program/key").and_then(Value::as_str))
                        .map(str::to_owned);
                    let looking = this.visible_addresses().iter().any(|x| x == &addr) && this.window_active;
                    let prev_word = this.model.agents.get(&addr).and_then(|a| a.word.clone());
                    let prev_status = this.model.status(&addr);
                    let already_acknowledged =
                        output_at.is_some_and(|out| this.acknowledged_output_at.get(&addr) == Some(&out));
                    if let Some(alert) =
                        this.model.alert_for(&addr, child, prev_word.as_deref(), Some(mapped_state), looking)
                    {
                        this.pending_ai_alerts.push((addr.clone(), alert));
                    }
                    let word_changed = this.model.set_word(&addr, Some(mapped_state.to_owned()), app, false);
                    if let Some(a) = this.model.agents.get(&addr)
                        && let Some(obj) = this.live.get_mut(&addr).and_then(Value::as_object_mut)
                    {
                        obj.insert("working_since".into(), a.working_since.map_or(Value::Null, |v| json!(v)));
                        obj.insert("work_ms".into(), a.work_ms.map_or(Value::Null, |v| json!(v)));
                        obj.insert("total_work_ms".into(), json!(a.total_work_ms));
                    }
                    if !word_changed
                        && !rec_reported
                        && accepted
                        && raw_state == "done"
                        && allow_digest
                        && !already_acknowledged
                        && this.model.mark_unseen(&addr)
                        && prev_status != Some("done")
                        && let Some(alert) = this.model.alert_for(&addr, child, Some("working"), Some("idle"), looking)
                    {
                        this.pending_ai_alerts.push((addr.clone(), alert));
                    }
                    mods::publish_terminals(this.ordered_live_values());
                    this.publish(cx);
                    this.refresh_snapshot_mods(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        changed
    }
}
