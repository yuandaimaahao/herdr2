use super::*;

impl AppWindow {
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

            let should_refresh = match self.ai_digest_attempted.get(addr) {
                None => missing || (!is_acp && (output_at.is_some() || typed_at.is_some() || turn > 0 || !title.is_empty())),
                Some(prev) => {
                    let since_last = now.saturating_duration_since(prev.attempted_at);
                    let turn_changed = prev.turn != turn;
                    let seq_changed = prev.transcript_seq != transcript_seq;
                    let status_changed = prev.status != status;
                    let title_changed = prev.title != title;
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
                    let used_ai = val.get("usedAi").and_then(Value::as_bool) == Some(true);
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
                        let has_existing_sem = obj
                            .get("semantic_title")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty());
                        if let Some(st) = semantic_title
                            && (used_ai || !has_existing_sem)
                        {
                            if obj.get("semantic_title").and_then(Value::as_str) != Some(st.as_str()) {
                                obj.insert("semantic_title".into(), Value::String(st));
                                updated = true;
                            }
                        }
                        if let Some(ms) = micro_summary {
                            if obj.get("micro_summary").and_then(Value::as_str) != Some(ms.as_str()) {
                                obj.insert("micro_summary".into(), Value::String(ms));
                                updated = true;
                            }
                        }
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
