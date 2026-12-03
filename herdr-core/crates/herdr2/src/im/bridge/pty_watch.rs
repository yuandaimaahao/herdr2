#[allow(unused_imports)]
use super::*;

impl ConversationBridge {
    pub(super) async fn capture_local_pty_baseline(&self, tid: u32, sent_prompt: &str, use_transcript: bool) -> PtyReplyBaseline {
        let (before_screen, before_terminal_turn, cwd, snap) = {
            let mut st = self.core.lock();
            let before_screen = self.core.screen_text(&st, tid).unwrap_or_default();
            let before_terminal_turn = st.pty_reg.terminals.get(&tid).map_or(0, |t| t.turn);
            let cwd = st
                .pty_reg
                .terminals
                .get(&tid)
                .map(|t| t.reported_cwd.clone().or_else(|| t.last_cwd.clone()).unwrap_or_else(|| t.cwd.clone()));
            let snap = if use_transcript {
                let mut s = st
                    .pty_reg
                    .terminals
                    .get(&tid)
                    .map(|t| crate::pty_transcript::snapshot_from_terminal(t, st.pty_prompts.get(&tid)));
                if let Some(ref mut snap_ref) = s {
                    let addr = crate::terminals::address(tid);
                    crate::pty_transcript::populate_session_affinity(snap_ref, &addr, &self.core, &mut st);
                }
                s
            } else {
                None
            };
            (before_screen, before_terminal_turn, cwd, snap)
        };
        let before_cursor = if let Some(s) = snap {
            tokio::task::spawn_blocking(move || crate::pty_transcript::extract_transcript(&s).0)
                .await
                .ok()
                .map(|entries| TranscriptCursor::from_entries(&entries))
                .unwrap_or_default()
        } else {
            TranscriptCursor::default()
        };
        PtyReplyBaseline {
            before_screen,
            before_cursor,
            before_terminal_turn,
            sent_started: None,
            sent_prompt: sent_prompt.to_string(),
            cwd,
        }
    }

    pub(super) async fn poll_local_pty_transcript(&self, tid: u32) -> Vec<Entry> {
        let snap = {
            let mut st = self.core.lock();
            let mut s = st
                .pty_reg
                .terminals
                .get(&tid)
                .map(|t| crate::pty_transcript::snapshot_from_terminal(t, st.pty_prompts.get(&tid)));
            if let Some(ref mut snap_ref) = s {
                let addr = crate::terminals::address(tid);
                crate::pty_transcript::populate_session_affinity(snap_ref, &addr, &self.core, &mut st);
            }
            s
        };
        let Some(s) = snap else {
            return Vec::new();
        };
        tokio::task::spawn_blocking(move || crate::pty_transcript::extract_transcript(&s).0).await.unwrap_or_default()
    }

    pub(super) async fn capture_remote_pty_baseline(
        &self,
        addr: &str,
        sent_prompt: &str,
        use_transcript: bool,
    ) -> PtyReplyBaseline {
        let mirror = self.lookup_mirror_terminal(addr);
        let mut baseline = PtyReplyBaseline {
            sent_prompt: sent_prompt.to_string(),
            before_terminal_turn: mirror.as_ref().and_then(|v| v["turn"].as_u64()).unwrap_or(0),
            cwd: mirror.and_then(|v| {
                v["reported_cwd"]
                    .as_str()
                    .or_else(|| v["last_cwd"].as_str())
                    .or_else(|| v["cwd"].as_str())
                    .map(String::from)
            }),
            ..Default::default()
        };
        if use_transcript && let Ok(v) = self.call_rpc("agent.read", json!({ "agent": addr })).await {
            let entries = parse_entries_from_rpc(&v);
            baseline.before_cursor = TranscriptCursor::from_entries(&entries);
            if let Some(text) = v["text"].as_str() {
                baseline.before_screen = text.to_string();
            }
        }
        if baseline.before_screen.is_empty()
            && let Ok(v) = self.call_rpc("terminal.read", json!({ "terminal": addr, "lines": 80 })).await
            && let Some(text) = v["text"].as_str()
        {
            baseline.before_screen = text.to_string();
        }
        baseline
    }

    /// Initializes the delivery cursor for `(account_id, addr)` if not already present so
    /// asynchronous Core terminal events never replay pre-existing historical messages.
    pub(super) async fn seed_pty_cursor_if_missing(&self, account_id: &str, addr: &str, use_transcript: bool) {
        let key = (account_id.to_string(), addr.to_string());
        if self.state.lock().unwrap_or_else(|p| p.into_inner()).pty_cursors.contains_key(&key) {
            return;
        }
        let baseline = match parse_target_kind(addr) {
            Some((None, TargetKey::Terminal(tid))) => self.capture_local_pty_baseline(tid, "", use_transcript).await,
            Some((Some(_), TargetKey::Terminal(_))) => self.capture_remote_pty_baseline(addr, "", use_transcript).await,
            _ => return,
        };
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.pty_cursors.entry(key).or_insert_with(|| PtyDeliveryCursor {
            transcript: baseline.before_cursor,
            last_screen: baseline.before_screen,
            last_terminal_turn: baseline.before_terminal_turn,
            last_blocked_sig: None,
        });
    }

    /// When a previous watcher was still running (or undelivered output already exists since the
    /// last delivered cursor), preserve the earlier undelivered cursor so rapid back-to-back
    /// messages never drop replies produced in between.
    pub(super) fn merge_existing_pty_cursor(&self, account_id: &str, addr: &str, baseline: &mut PtyReplyBaseline) {
        let key = (account_id.to_string(), addr.to_string());
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cur) = st.pty_cursors.get(&key) {
            if st.pty_watchers.contains_key(&key)
                || cur.transcript.non_user_len < baseline.before_cursor.non_user_len
                || cur.transcript.disk_turn < baseline.before_cursor.disk_turn
            {
                baseline.before_cursor = cur.transcript.clone();
            }
        } else {
            st.pty_cursors.insert(
                key,
                PtyDeliveryCursor {
                    transcript: baseline.before_cursor.clone(),
                    last_screen: baseline.before_screen.clone(),
                    last_terminal_turn: baseline.before_terminal_turn,
                    last_blocked_sig: None,
                },
            );
        }
    }

    pub(super) fn register_pty_watcher(&self, account_id: &str, addr: &str) -> (u64, Arc<AtomicBool>) {
        let watch_id = NEXT_PTY_WATCH_ID.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let key = (account_id.to_string(), addr.to_string());
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(prev) = st.pty_watchers.insert(key, PtyWatchEntry { watch_id, cancel: Arc::clone(&cancel) }) {
            prev.cancel.store(true, Ordering::Relaxed);
        }
        (watch_id, cancel)
    }

    pub(super) fn unregister_pty_watcher(&self, account_id: &str, addr: &str, watch_id: u64) {
        let key = (account_id.to_string(), addr.to_string());
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.pty_watchers.get(&key).is_some_and(|w| w.watch_id == watch_id) {
            st.pty_watchers.remove(&key);
        }
    }

    pub(super) fn has_active_pty_watcher(&self, account_id: &str, addr: &str) -> bool {
        let key = (account_id.to_string(), addr.to_string());
        self.state.lock().unwrap_or_else(|p| p.into_inner()).pty_watchers.contains_key(&key)
    }

    pub(super) fn commit_pty_cursor(
        &self,
        account_id: &str,
        addr: &str,
        transcript: Option<TranscriptCursor>,
        screen: Option<String>,
        terminal_turn: Option<u64>,
        blocked_sig: Option<Option<String>>,
    ) {
        let key = (account_id.to_string(), addr.to_string());
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let entry = st.pty_cursors.entry(key).or_default();
        if let Some(tc) = transcript {
            entry.transcript = tc;
        }
        if let Some(scr) = screen {
            entry.last_screen = scr;
        }
        if let Some(turn) = terminal_turn {
            entry.last_terminal_turn = entry.last_terminal_turn.max(turn);
        }
        if let Some(sig) = blocked_sig {
            entry.last_blocked_sig = sig;
        }
    }

    pub(super) async fn send_pty_log_attachment(&self, gw: &Arc<dyn PlatformGateway>, peer_id: &str, addr: &str, full_log: &str) {
        if !gw.capabilities().supports_media || full_log.trim().is_empty() {
            return;
        }
        let _ = self.host.paths().ensure_dirs();
        let safe_addr: String =
            addr.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let path = self.host.paths().media_dir.join(format!("terminal-{safe_addr}-{}.log", crate::runtime::now_ms()));
        if std::fs::write(&path, full_log.as_bytes()).is_ok() {
            let _ = gw.send_media(peer_id, &path, Some(&format!("{addr} 完整终端输出"))).await;
        }
    }

    pub(super) async fn deliver_pty_structured_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        cwd: Option<&str>,
        delta: PtyTranscriptDelta,
        blocked_notice: Option<&str>,
        stream: Option<Box<dyn StreamSession>>,
    ) -> bool {
        let primary_text = if !delta.assistant_text.trim().is_empty() {
            delta.assistant_text.as_str()
        } else if let Some(plan) = delta.plan_text.as_deref().filter(|s| !s.trim().is_empty()) {
            plan
        } else {
            ""
        };
        let (mut body, send_files) = extract_send_file_directives(primary_text);
        if let Some(notice) = blocked_notice.filter(|s| !s.trim().is_empty()) {
            body = if body.is_empty() { notice.to_string() } else { format!("{notice}\n\n{body}") };
        }
        if let Some(err_msg) = delta.error_message.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str(&format!("> ⚠️ **错误**：{err_msg}"));
        }
        if cfg.changes_digest
            && let Some(dir) = cwd.filter(|d| !d.trim().is_empty())
            && !addr.contains('/')
            && let Some(digest) = self.turn_changes_summary_for_target(addr, dir).await
        {
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str(&digest);
        }
        if body.trim().is_empty() {
            return false;
        }

        let delivered = if let Some(s) = stream {
            if let Err(err) = s.finish(&body).await {
                append_diagnostic(
                    self.host.paths(),
                    &cfg.id,
                    "warn",
                    &format!("stream finish failed for {addr}, falling back to chunked send: {err}"),
                );
                self.send_chunked(cfg, gw, peer_id, &body, SendOpts::default()).await.is_ok()
            } else {
                true
            }
        } else {
            self.send_chunked(cfg, gw, peer_id, &body, SendOpts::default()).await.is_ok()
        };

        if gw.capabilities().supports_media {
            for raw_path in send_files {
                if let Some(safe_path) = resolve_allowed_send_file(&raw_path, cwd) {
                    if let Err(err) = gw.send_media(peer_id, &safe_path, None).await {
                        append_diagnostic(
                            self.host.paths(),
                            &cfg.id,
                            "warn",
                            &format!("SEND_FILE delivery failed for {raw_path}: {err}"),
                        );
                    }
                } else {
                    append_diagnostic(
                        self.host.paths(),
                        &cfg.id,
                        "warn",
                        &format!("blocked SEND_FILE outside allowed dirs: {raw_path}"),
                    );
                }
            }
        }
        delivered
    }

    pub(super) async fn watch_pty_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        tid: u32,
        addr: &str,
        baseline: PtyReplyBaseline,
    ) {
        let (watch_id, cancel) = self.register_pty_watcher(&cfg.id, addr);
        let mode = cfg.effective_cli_output_mode();
        let try_transcript = matches!(mode, "auto" | "transcript");
        let raw_mode = mode == "raw";

        let start = Instant::now();
        let mut last_seen = baseline.before_screen.clone();
        let mut last_change = Instant::now();
        let mut last_heartbeat = Instant::now();
        let mut last_transcript_poll = Instant::now().checked_sub(Duration::from_secs(2)).unwrap_or_else(Instant::now);
        let mut last_stream_at = Instant::now().checked_sub(STREAM_THROTTLE).unwrap_or_else(Instant::now);
        let mut stream: Option<Box<dyn StreamSession>> = None;
        let mut latest_delta = PtyTranscriptDelta::default();
        let mut latest_entries: Vec<Entry> = Vec::new();
        let mut blocked_info: Option<(Option<String>, String)> = None;
        let mut saw_working = baseline.sent_started == Some(true);
        let mut non_working_since: Option<Instant> = None;
        let mut last_turn = baseline.before_terminal_turn;
        let mut last_reported = false;

        loop {
            tokio::time::sleep(Duration::from_millis(800)).await;
            if cancel.load(Ordering::Relaxed) {
                let _ = gw.send_typing(peer_id, false).await;
                if let Some(s) = stream {
                    let preview = if latest_delta.has_deliverable() {
                        latest_delta
                            .assistant_text
                            .as_str()
                            .trim()
                            .to_string()
                    } else {
                        "ℹ️ 已收到后续新消息，已切换到最新回复。".to_string()
                    };
                    if !preview.is_empty() {
                        let _ = s.finish(&preview).await;
                    }
                }
                self.unregister_pty_watcher(&cfg.id, addr, watch_id);
                return;
            }

            let (live, reported, cur_turn, state_str, status_kind, status_msg, cur_text) = {
                let st = self.core.lock();
                let Some(t) = st.pty_reg.terminals.get(&tid) else {
                    break;
                };
                let state = t.status.as_ref().map_or("idle", |s| s.state.as_str()).to_string();
                let kind = t.status.as_ref().and_then(|s| s.kind.clone());
                let msg = t.status.as_ref().map(|s| s.msg.clone()).unwrap_or_default();
                let txt = self.core.screen_text(&st, tid).unwrap_or_default();
                (t.is_live(), t.reported, t.turn, state, kind, msg, txt)
            };
            last_turn = cur_turn;
            last_reported = reported;

            if state_str == "working" || cur_turn > baseline.before_terminal_turn {
                saw_working = true;
            }
            if state_str == "working" {
                non_working_since = None;
            } else if non_working_since.is_none() {
                non_working_since = Some(Instant::now());
            }

            if cur_text != last_seen {
                last_seen = cur_text;
                last_change = Instant::now();
            }
            if state_str == "blocked" {
                blocked_info = Some((status_kind, status_msg));
            } else {
                blocked_info = None;
            }

            if try_transcript && last_transcript_poll.elapsed() >= Duration::from_millis(1200) {
                last_transcript_poll = Instant::now();
                let entries = self.poll_local_pty_transcript(tid).await;
                let new_delta = extract_transcript_delta(&entries, &baseline.before_cursor);
                if new_delta != latest_delta {
                    latest_delta = new_delta;
                    latest_entries = entries;
                    last_change = Instant::now();
                    if cfg.stream_reply
                        && gw.capabilities().supports_streaming
                        && last_stream_at.elapsed() >= STREAM_THROTTLE
                    {
                        let mut render = String::new();
                        if cfg.show_activity
                            && let Some(act) = &latest_delta.last_activity
                        {
                            render.push_str(&format!("> _{act}_\n\n"));
                        }
                        if !latest_delta.assistant_text.trim().is_empty() {
                            render.push_str(&latest_delta.assistant_text);
                        } else if let Some(plan) = &latest_delta.plan_text {
                            render.push_str(plan);
                        }
                        if !render.trim().is_empty() {
                            last_stream_at = Instant::now();
                            if stream.is_none()
                                && let Ok(Some(s)) = gw.start_stream(peer_id, SendOpts::default()).await
                            {
                                stream = Some(s);
                            }
                            if let Some(s) = &stream
                                && let Err(err) = s.update(&render).await
                            {
                                append_diagnostic(
                                    self.host.paths(),
                                    &cfg.id,
                                    "warn",
                                    &format!("pty stream update failed for {addr}: {err}"),
                                );
                            }
                        }
                    }
                } else {
                    latest_entries = entries;
                }
            }

            // Heartbeat progress digest for long-running CLI tasks (matches ACP mode).
            if cfg.digest_interval_sec > 0
                && last_heartbeat.elapsed() >= Duration::from_secs(cfg.digest_interval_sec)
            {
                last_heartbeat = Instant::now();
                let elapsed = start.elapsed().as_secs();
                let activity = latest_delta
                    .last_activity
                    .clone()
                    .unwrap_or_else(|| if state_str == "working" { "执行中".into() } else { "等待输出".into() });
                let line = format!("⏳ `[{addr}]` 仍在执行中（已耗时 {elapsed}s）— {activity}");
                let _ = gw.send_text(peer_id, &line, SendOpts::default()).await;
            }

            let progress = PtyWatchProgress {
                reported,
                state_str: state_str.clone(),
                cur_turn,
                before_turn: baseline.before_terminal_turn,
                saw_working,
                has_transcript_output: latest_delta.has_deliverable(),
                screen_changed: last_seen != baseline.before_screen,
                elapsed: start.elapsed(),
                since_last_change: last_change.elapsed(),
                since_non_working: non_working_since.map(|t| t.elapsed()),
            };
            if !live || pty_watch_should_settle(&progress) {
                break;
            }
        }

        // Final transcript read(s) after settlement so we never miss a slightly delayed JSONL flush.
        if try_transcript {
            let max_flush_attempts =
                if !latest_delta.has_deliverable() && (saw_working || last_turn > baseline.before_terminal_turn) {
                    3
                } else {
                    1
                };
            for attempt in 0..max_flush_attempts {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(450)).await;
                }
                let entries = self.poll_local_pty_transcript(tid).await;
                let final_delta = extract_transcript_delta(&entries, &baseline.before_cursor);
                if final_delta.has_deliverable() {
                    latest_delta = final_delta;
                    latest_entries = entries;
                    break;
                }
                latest_entries = entries;
            }
        }

        if cancel.load(Ordering::Relaxed) {
            let _ = gw.send_typing(peer_id, false).await;
            self.unregister_pty_watcher(&cfg.id, addr, watch_id);
            return;
        }

        let _ = gw.send_typing(peer_id, false).await;
        let blocked_sig = blocked_info
            .as_ref()
            .map(|(kind, msg)| format!("{}:{}:{}", kind.as_deref().unwrap_or(""), msg.trim(), last_turn));
        let blocked_notice = blocked_info.as_ref().map(|(kind, msg)| format_blocked_notice(addr, kind.as_deref(), msg));

        // Layer 1: Structured coding-CLI transcript (clean Markdown, streaming, SEND_FILE, git digest).
        if try_transcript && latest_delta.has_deliverable() {
            let delivered = self
                .deliver_pty_structured_reply(
                    cfg,
                    gw,
                    peer_id,
                    addr,
                    baseline.cwd.as_deref(),
                    latest_delta,
                    blocked_notice.as_deref(),
                    stream,
                )
                .await;
            if delivered {
                self.commit_pty_cursor(
                    &cfg.id,
                    addr,
                    Some(TranscriptCursor::from_entries(&latest_entries)),
                    Some(last_seen),
                    Some(last_turn),
                    Some(blocked_sig),
                );
            }
            self.unregister_pty_watcher(&cfg.id, addr, watch_id);
            return;
        }

        // Layer 2: Incremental PTY delta + ANSI/TUI cleaning + smart formatting (+ log attachment if long).
        let screen_changed = last_seen != baseline.before_screen;
        let content = if raw_mode {
            if screen_changed { last_seen.clone() } else { String::new() }
        } else if !screen_changed {
            String::new()
        } else {
            let delta = extract_pty_delta(&baseline.before_screen, &last_seen, Some(&baseline.sent_prompt));
            let cleaned = clean_terminal_output(&delta);
            if cleaned.trim().is_empty() { clean_terminal_output(&last_seen) } else { cleaned }
        };

        let formatted =
            format_pty_for_im(&content, addr, cfg.effective_max_chars(), raw_mode, blocked_notice.as_deref());
        let delivered = if let Some(s) = stream {
            if s.finish(&formatted.body).await.is_err() {
                self.send_chunked(cfg, gw, peer_id, &formatted.body, SendOpts::default()).await.is_ok()
            } else {
                true
            }
        } else {
            self.send_chunked(cfg, gw, peer_id, &formatted.body, SendOpts::default()).await.is_ok()
        };
        if let Some(full_log) = formatted.attachment_text {
            self.send_pty_log_attachment(gw, peer_id, addr, &full_log).await;
        }
        if delivered {
            let next_tc = if try_transcript && !latest_entries.is_empty() {
                Some(TranscriptCursor::from_entries(&latest_entries))
            } else {
                None
            };
            self.commit_pty_cursor(
                &cfg.id,
                addr,
                next_tc,
                Some(last_seen),
                Some(last_turn),
                Some(blocked_sig),
            );
        }
        let _ = last_reported;
        self.unregister_pty_watcher(&cfg.id, addr, watch_id);
    }

    pub(super) async fn watch_remote_pty_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        baseline: PtyReplyBaseline,
    ) {
        let (watch_id, cancel) = self.register_pty_watcher(&cfg.id, addr);
        let mode = cfg.effective_cli_output_mode();
        let try_transcript = matches!(mode, "auto" | "transcript");
        let raw_mode = mode == "raw";

        let start = Instant::now();
        let mut last_seen = baseline.before_screen.clone();
        let mut last_change = Instant::now();
        let mut last_heartbeat = Instant::now();
        let mut last_remote_poll = Instant::now().checked_sub(Duration::from_secs(2)).unwrap_or_else(Instant::now);
        let mut last_stream_at = Instant::now().checked_sub(STREAM_THROTTLE).unwrap_or_else(Instant::now);
        let mut stream: Option<Box<dyn StreamSession>> = None;
        let mut latest_delta = PtyTranscriptDelta::default();
        let mut latest_entries: Vec<Entry> = Vec::new();
        let mut blocked_info: Option<(Option<String>, String)>;
        let mut saw_working = baseline.sent_started == Some(true);
        let mut non_working_since: Option<Instant> = None;
        let mut last_turn = baseline.before_terminal_turn;

        loop {
            tokio::time::sleep(Duration::from_millis(900)).await;
            if cancel.load(Ordering::Relaxed) {
                let _ = gw.send_typing(peer_id, false).await;
                if let Some(s) = stream {
                    let preview = if latest_delta.has_deliverable() {
                        latest_delta.assistant_text.trim().to_string()
                    } else {
                        "ℹ️ 已收到后续新消息，已切换到最新回复。".to_string()
                    };
                    if !preview.is_empty() {
                        let _ = s.finish(&preview).await;
                    }
                }
                self.unregister_pty_watcher(&cfg.id, addr, watch_id);
                return;
            }

            let mirror = self.lookup_mirror_terminal(addr);
            let live = mirror.as_ref().is_none_or(|rec| rec["state"].as_str() == Some("live"));
            let reported = mirror.as_ref().and_then(|rec| rec["reported"].as_bool()).unwrap_or(false);
            let cur_turn = mirror.as_ref().and_then(|rec| rec["turn"].as_u64()).unwrap_or(last_turn);
            let state_str = mirror
                .as_ref()
                .and_then(|rec| rec["status"]["state"].as_str())
                .unwrap_or("idle")
                .to_string();
            let status_kind = mirror.as_ref().and_then(|rec| rec["status"]["kind"].as_str()).map(String::from);
            let status_msg = mirror
                .as_ref()
                .and_then(|rec| rec["status"]["msg"].as_str())
                .unwrap_or("")
                .to_string();
            last_turn = cur_turn;

            if state_str == "working" || cur_turn > baseline.before_terminal_turn {
                saw_working = true;
            }
            if state_str == "working" {
                non_working_since = None;
            } else if non_working_since.is_none() {
                non_working_since = Some(Instant::now());
            }

            if state_str == "blocked" {
                blocked_info = Some((status_kind, status_msg));
            } else {
                blocked_info = None;
            }

            if last_remote_poll.elapsed() >= Duration::from_millis(1600) {
                last_remote_poll = Instant::now();
                if try_transcript && let Ok(v) = self.call_rpc("agent.read", json!({ "agent": addr })).await {
                    let entries = parse_entries_from_rpc(&v);
                    if let Some(txt) = v["text"].as_str()
                        && !txt.is_empty()
                        && txt != last_seen
                    {
                        last_seen = txt.to_string();
                        last_change = Instant::now();
                    }
                    let new_delta = extract_transcript_delta(&entries, &baseline.before_cursor);
                    if new_delta != latest_delta {
                        latest_delta = new_delta;
                        latest_entries = entries;
                        last_change = Instant::now();
                        if cfg.stream_reply
                            && gw.capabilities().supports_streaming
                            && last_stream_at.elapsed() >= STREAM_THROTTLE
                        {
                            let mut render = String::new();
                            if cfg.show_activity
                                && let Some(act) = &latest_delta.last_activity
                            {
                                render.push_str(&format!("> _{act}_\n\n"));
                            }
                            if !latest_delta.assistant_text.trim().is_empty() {
                                render.push_str(&latest_delta.assistant_text);
                            } else if let Some(plan) = &latest_delta.plan_text {
                                render.push_str(plan);
                            }
                            if !render.trim().is_empty() {
                                last_stream_at = Instant::now();
                                if stream.is_none()
                                    && let Ok(Some(s)) = gw.start_stream(peer_id, SendOpts::default()).await
                                {
                                    stream = Some(s);
                                }
                                if let Some(s) = &stream {
                                    let _ = s.update(&render).await;
                                }
                            }
                        }
                    } else {
                        latest_entries = entries;
                    }
                } else if let Ok(v) = self.call_rpc("terminal.read", json!({ "terminal": addr, "lines": 80 })).await
                    && let Some(txt) = v["text"].as_str()
                    && txt != last_seen
                {
                    last_seen = txt.to_string();
                    last_change = Instant::now();
                }
            }

            if cfg.digest_interval_sec > 0
                && last_heartbeat.elapsed() >= Duration::from_secs(cfg.digest_interval_sec)
            {
                last_heartbeat = Instant::now();
                let elapsed = start.elapsed().as_secs();
                let activity = latest_delta
                    .last_activity
                    .clone()
                    .unwrap_or_else(|| if state_str == "working" { "执行中".into() } else { "等待输出".into() });
                let line = format!("⏳ `[{addr}]` 仍在执行中（已耗时 {elapsed}s）— {activity}");
                let _ = gw.send_text(peer_id, &line, SendOpts::default()).await;
            }

            let progress = PtyWatchProgress {
                reported,
                state_str,
                cur_turn,
                before_turn: baseline.before_terminal_turn,
                saw_working,
                has_transcript_output: latest_delta.has_deliverable(),
                screen_changed: last_seen.trim_end() != baseline.before_screen.trim_end(),
                elapsed: start.elapsed(),
                since_last_change: last_change.elapsed(),
                since_non_working: non_working_since.map(|t| t.elapsed()),
            };
            if !live || pty_watch_should_settle(&progress) {
                break;
            }
        }

        // Final remote transcript check after settlement.
        if try_transcript {
            let max_flush_attempts =
                if !latest_delta.has_deliverable() && (saw_working || last_turn > baseline.before_terminal_turn) {
                    2
                } else {
                    1
                };
            for attempt in 0..max_flush_attempts {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                if let Ok(v) = self.call_rpc("agent.read", json!({ "agent": addr })).await {
                    let entries = parse_entries_from_rpc(&v);
                    let final_delta = extract_transcript_delta(&entries, &baseline.before_cursor);
                    if final_delta.has_deliverable() {
                        latest_delta = final_delta;
                        latest_entries = entries;
                        break;
                    }
                    latest_entries = entries;
                }
            }
        }

        if cancel.load(Ordering::Relaxed) {
            let _ = gw.send_typing(peer_id, false).await;
            self.unregister_pty_watcher(&cfg.id, addr, watch_id);
            return;
        }

        let _ = gw.send_typing(peer_id, false).await;
        let blocked_sig = blocked_info
            .as_ref()
            .map(|(kind, msg)| format!("{}:{}:{}", kind.as_deref().unwrap_or(""), msg.trim(), last_turn));
        let blocked_notice = blocked_info.as_ref().map(|(kind, msg)| format_blocked_notice(addr, kind.as_deref(), msg));

        // Layer 1: Structured transcript via remote `agent.read`.
        if try_transcript && latest_delta.has_deliverable() {
            let delivered = self
                .deliver_pty_structured_reply(
                    cfg,
                    gw,
                    peer_id,
                    addr,
                    baseline.cwd.as_deref(),
                    latest_delta,
                    blocked_notice.as_deref(),
                    stream,
                )
                .await;
            if delivered {
                self.commit_pty_cursor(
                    &cfg.id,
                    addr,
                    Some(TranscriptCursor::from_entries(&latest_entries)),
                    Some(last_seen),
                    Some(last_turn),
                    Some(blocked_sig),
                );
            }
            self.unregister_pty_watcher(&cfg.id, addr, watch_id);
            return;
        }

        // Layer 2: Fallback to remote `terminal.read` + incremental delta + TUI cleaning + smart formatting.
        let text = self
            .call_rpc("terminal.read", json!({ "terminal": addr, "lines": 80 }))
            .await
            .ok()
            .and_then(|v| v["text"].as_str().map(String::from))
            .unwrap_or(last_seen);
        let screen_changed = text.trim_end() != baseline.before_screen.trim_end();
        let content = if raw_mode {
            if screen_changed { text.clone() } else { String::new() }
        } else if !screen_changed {
            String::new()
        } else {
            let delta = extract_pty_delta(&baseline.before_screen, &text, Some(&baseline.sent_prompt));
            let cleaned = clean_terminal_output(&delta);
            if cleaned.trim().is_empty() { clean_terminal_output(&text) } else { cleaned }
        };

        let formatted =
            format_pty_for_im(&content, addr, cfg.effective_max_chars(), raw_mode, blocked_notice.as_deref());
        let delivered = if let Some(s) = stream {
            if s.finish(&formatted.body).await.is_err() {
                self.send_chunked(cfg, gw, peer_id, &formatted.body, SendOpts::default()).await.is_ok()
            } else {
                true
            }
        } else {
            self.send_chunked(cfg, gw, peer_id, &formatted.body, SendOpts::default()).await.is_ok()
        };
        if let Some(full_log) = formatted.attachment_text {
            self.send_pty_log_attachment(gw, peer_id, addr, &full_log).await;
        }
        if delivered {
            let next_tc = if try_transcript && !latest_entries.is_empty() {
                Some(TranscriptCursor::from_entries(&latest_entries))
            } else {
                None
            };
            self.commit_pty_cursor(&cfg.id, addr, next_tc, Some(text), Some(last_turn), Some(blocked_sig));
        }
        self.unregister_pty_watcher(&cfg.id, addr, watch_id);
    }

}

pub(super) fn parse_entries_from_rpc(v: &Value) -> Vec<Entry> {
    v.get("entries").cloned().and_then(|arr| serde_json::from_value::<Vec<Entry>>(arr).ok()).unwrap_or_default()
}

pub(super) fn extract_transcript_delta(entries: &[Entry], cursor: &TranscriptCursor) -> PtyTranscriptDelta {
    let non_user: Vec<(&Entry, u64)> =
        entries.iter().filter_map(|e| entry_fingerprint(e).map(|fp| (e, fp))).collect();

    let slice: Vec<&Entry> = if cursor.non_user_len == 0 && cursor.disk_turn == 0 && cursor.tail_anchors.is_empty() {
        non_user.iter().map(|(e, _)| *e).collect()
    } else {
        let mut anchored_start: Option<usize> = None;
        let anchor_total = cursor.tail_anchors.len();
        for k in (1..=anchor_total).rev() {
            let suffix = &cursor.tail_anchors[anchor_total - k..];
            if non_user.len() < k {
                continue;
            }
            for idx in (0..=non_user.len() - k).rev() {
                if (0..k).all(|off| non_user[idx + off].1 == suffix[off]) {
                    anchored_start = Some(idx + k);
                    break;
                }
            }
            if anchored_start.is_some() {
                break;
            }
        }

        if let Some(start) = anchored_start {
            non_user[start..].iter().map(|(e, _)| *e).collect()
        } else if non_user.len() > cursor.non_user_len {
            non_user[cursor.non_user_len..].iter().map(|(e, _)| *e).collect()
        } else if cursor.disk_turn > 0 {
            non_user.iter().filter_map(|(e, _)| e.turn().is_some_and(|t| t > cursor.disk_turn).then_some(*e)).collect()
        } else {
            Vec::new()
        }
    };

    let mut assistant_parts: Vec<String> = Vec::new();
    let mut latest_plan: Option<String> = None;
    let mut last_activity: Option<String> = None;
    let mut error_message: Option<String> = None;
    for entry in slice {
        match entry {
            Entry::Assistant { text, .. } => {
                let t = text.trim();
                if !t.is_empty() {
                    assistant_parts.push(t.to_string());
                }
            }
            Entry::Plan { items, .. } => {
                let lines: Vec<String> =
                    items.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| format!("- {s}")).collect();
                if !lines.is_empty() {
                    latest_plan = Some(format!("### 📋 执行计划\n{}", lines.join("\n")));
                }
            }
            Entry::ToolCall { title, status, .. } => {
                if status == "completed" || status == "done" {
                    last_activity = None;
                } else if !title.trim().is_empty() {
                    last_activity = Some(format!("⚙️ 正在处理：{}", title.trim()));
                }
            }
            Entry::Error { message, .. } => {
                if !message.trim().is_empty() {
                    error_message = Some(message.trim().to_string());
                }
            }
            _ => {}
        }
    }
    PtyTranscriptDelta {
        assistant_text: assistant_parts.join("\n\n"),
        plan_text: latest_plan,
        last_activity,
        error_message,
    }
}

/// Decides whether a PTY reply watcher has settled and should flush its reply to IM.
///
/// Crucially:
/// - Never settles while the CLI actively reports `working` (no 90s hard cutoff).
/// - Gives slow-TTFT / starting CLIs a generous grace period before assuming no output.
/// - Settles promptly on `blocked` / `error` or after a confirmed turn increment.
pub(super) fn pty_watch_should_settle(p: &PtyWatchProgress) -> bool {
    if p.state_str == "working" {
        return false;
    }
    if p.state_str == "blocked" {
        return p.since_last_change >= Duration::from_millis(1200);
    }
    if p.state_str == "error" {
        return p.since_last_change >= Duration::from_millis(1500);
    }
    if p.reported {
        if p.cur_turn > p.before_turn {
            return p.since_last_change >= Duration::from_millis(1500)
                && p.since_non_working.is_some_and(|d| d >= Duration::from_millis(1200));
        }
        if p.saw_working {
            return p.since_last_change >= Duration::from_millis(2500)
                && p.since_non_working.is_some_and(|d| d >= Duration::from_millis(2000));
        }
        if p.has_transcript_output {
            return p.since_last_change >= Duration::from_secs(3);
        }
        return p.elapsed >= Duration::from_secs(20) && p.since_last_change >= Duration::from_secs(3);
    }
    if p.has_transcript_output || p.screen_changed {
        p.since_last_change >= Duration::from_secs(4)
    } else {
        p.elapsed >= Duration::from_secs(15)
    }
}

pub(super) fn extract_latest_assistant_from_entries(entries: &[Entry]) -> Option<String> {
    let target_turn = entries.iter().rev().find_map(|e| match e {
        Entry::Assistant { turn, text, .. } if !text.trim().is_empty() => Some(*turn),
        _ => None,
    })?;
    let mut parts: Vec<&str> = Vec::new();
    for e in entries {
        if let Entry::Assistant { turn, text, .. } = e
            && *turn == target_turn
        {
            let t = text.trim();
            if !t.is_empty() {
                parts.push(t);
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

pub(super) fn format_blocked_notice(addr: &str, kind: Option<&str>, msg: &str) -> String {
    let kind_label = match kind.map(str::trim) {
        Some("permission") => "权限确认",
        Some("question") => "交互提问",
        Some("auth") => "登录/鉴权",
        _ => "输入确认",
    };
    let detail = msg.trim();
    if detail.is_empty() {
        format!(
            "> ⚠️ **`{addr}` 正在等待{kind_label}** — 可直接回复内容继续（如 `y` / `n` / 选项编号），或发 `/raw` 查看原屏。"
        )
    } else {
        format!("> ⚠️ **`{addr}` 正在等待{kind_label}**：{detail}（可直接回复继续，或发 `/raw` 查看原屏）")
    }
}

