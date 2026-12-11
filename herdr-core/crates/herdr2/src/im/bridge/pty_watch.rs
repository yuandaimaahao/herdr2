#[allow(unused_imports)]
use super::*;

impl ConversationBridge {
    pub(super) async fn capture_local_pty_baseline(
        &self,
        tid: u32,
        sent_prompt: &str,
        use_transcript: bool,
    ) -> PtyReplyBaseline {
        let (before_screen, before_terminal_turn, was_working_at_send, cwd, snap) = {
            let mut st = self.inproc_core().expect("local PTY baselines need the in-proc core").lock();
            let before_screen = self.inproc_core().unwrap().screen_text(&st, tid).unwrap_or_default();
            let before_terminal_turn = st.pty_reg.terminals.get(&tid).map_or(0, |t| t.turn);
            let was_working =
                st.pty_reg.terminals.get(&tid).and_then(|t| t.status.as_ref()).is_some_and(|s| s.state == "working");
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
                    crate::pty_transcript::populate_session_affinity(
                        snap_ref,
                        &addr,
                        self.inproc_core().unwrap(),
                        &mut st,
                    );
                }
                s
            } else {
                None
            };
            (before_screen, before_terminal_turn, was_working, cwd, snap)
        };
        let (before_cursor, before_user_count) = if let Some(s) = snap {
            tokio::task::spawn_blocking(move || crate::pty_transcript::extract_transcript(&s).0)
                .await
                .ok()
                .map(|entries| (TranscriptCursor::from_entries(&entries), count_genuine_user_turns(&entries)))
                .unwrap_or_default()
        } else {
            (TranscriptCursor::default(), 0)
        };
        PtyReplyBaseline {
            before_screen,
            before_cursor,
            before_user_count,
            before_terminal_turn,
            was_working_at_send,
            sent_started: None,
            sent_prompt: sent_prompt.to_string(),
            cwd,
        }
    }

    pub(super) async fn poll_local_pty_transcript(&self, tid: u32) -> Vec<Entry> {
        let Some(core) = self.inproc_core() else { return Vec::new() };
        let snap = {
            let mut st = core.lock();
            let mut s = st
                .pty_reg
                .terminals
                .get(&tid)
                .map(|t| crate::pty_transcript::snapshot_from_terminal(t, st.pty_prompts.get(&tid)));
            if let Some(ref mut snap_ref) = s {
                let addr = crate::terminals::address(tid);
                crate::pty_transcript::populate_session_affinity(snap_ref, &addr, core, &mut st);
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
            was_working_at_send: mirror.as_ref().and_then(|v| v["status"]["state"].as_str()) == Some("working"),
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
            self.record_rpc_session_meta(addr, &v);
            let entries = parse_entries_from_rpc(&v);
            baseline.before_cursor = TranscriptCursor::from_entries(&entries);
            baseline.before_user_count = count_genuine_user_turns(&entries);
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

    /// Always advances the stored delivery cursor to the fresh snapshot captured right before this
    /// user message. Rewinding to an older/empty cursor left by a previous watcher or a recycled
    /// session would replay historical turns to IM, so the cursor is overwritten instead and both
    /// `watch_pty_reply` and `on_terminal_event` start strictly from the fresh baseline.
    pub(super) fn merge_existing_pty_cursor(&self, account_id: &str, addr: &str, baseline: &mut PtyReplyBaseline) {
        let key = (account_id.to_string(), addr.to_string());
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        upsert_pty_cursor_from_baseline(&mut st, key, baseline);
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
            self.remove_inflight_turn(account_id, addr);
        }
    }

    pub(super) fn has_active_pty_watcher(&self, account_id: &str, addr: &str) -> bool {
        let key = (account_id.to_string(), addr.to_string());
        self.state.lock().unwrap_or_else(|p| p.into_inner()).pty_watchers.contains_key(&key)
    }

    /// Registers the PTY watcher and immediately sends visible feedback to the IM peer so a CLI
    /// agent (`t*`) never leaves the user staring at silence during wake/paste/TTFT/tool execution:
    /// - On streaming platforms (Feishu CardKit 2.0, Telegram, QQ C2C) when `stream_reply` is
    ///   enabled, immediately opens a streaming session and pushes `initial_status`.
    /// - Otherwise, if the platform lacks native typing indicators (e.g. Feishu with
    ///   `stream_reply = false`, or QQ group chat), immediately posts a lightweight text receipt.
    pub(super) async fn begin_pty_turn_feedback(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        reply_opts: SendOpts,
        initial_status: &str,
    ) -> InitialPtyFeedback {
        let (watch_id, cancel) = self.register_pty_watcher(&cfg.id, addr);
        self.persist_inflight_turn(PersistedInflightTurn {
            account_id: cfg.id.clone(),
            peer_id: peer_id.to_string(),
            target_addr: addr.to_string(),
            is_pty: true,
            baseline_turn: 0,
            started_ms: crate::runtime::now_ms(),
        });
        if cfg.platform == crate::im::config::ImPlatformKind::Feishu {
            self.warm_remote_target_meta(addr).await;
        }
        let caps = gw.capabilities();
        let _ = gw.send_typing(peer_id, true).await;

        let mut stream: Option<Box<dyn StreamSession>> = None;
        let mut used_reply_to = false;
        let mut last_rendered = String::new();

        if cfg.stream_reply && caps.supports_streaming {
            match gw.start_stream(peer_id, reply_opts.clone()).await {
                Ok(Some(s)) => {
                    used_reply_to = true;
                    if !initial_status.trim().is_empty() {
                        let decorated_init = self.decorate_feishu_reply(cfg, addr, initial_status);
                        if let Err(err) = s.update(&decorated_init).await {
                            append_diagnostic(
                                self.host.paths(),
                                &cfg.id,
                                "warn",
                                &format!("initial pty stream update failed for {addr}: {err}"),
                            );
                        } else {
                            last_rendered = decorated_init;
                        }
                    }
                    stream = Some(s);
                }
                Ok(None) => {}
                Err(err) => {
                    append_diagnostic(
                        self.host.paths(),
                        &cfg.id,
                        "warn",
                        &format!("pty start_stream failed for {addr}: {err}"),
                    );
                }
            }
        }

        if stream.is_none() && !caps.supports_typing {
            let ack = initial_status.trim_start_matches('>').trim().replace("**", "");
            let ack_line =
                if ack.is_empty() { format!("⏳ 已发送给 CLI `{addr}`，正在处理中…") } else { ack };
            let decorated_ack = self.decorate_feishu_reply(cfg, addr, &ack_line);
            if gw.send_text(peer_id, &decorated_ack, reply_opts.clone()).await.is_ok() {
                used_reply_to = true;
            }
        }

        InitialPtyFeedback { watch_id, cancel, stream, reply_opts, used_reply_to, last_rendered }
    }

    pub(super) async fn push_pty_feedback_status(
        &self,
        cfg: &ImAccountConfig,
        addr: &str,
        feedback: &mut InitialPtyFeedback,
        status_md: &str,
    ) {
        if status_md.trim().is_empty() {
            return;
        }
        let decorated = self.decorate_feishu_reply(cfg, addr, status_md);
        if feedback.last_rendered == decorated {
            return;
        }
        if let Some(s) = &feedback.stream {
            if let Err(err) = s.update(&decorated).await {
                append_diagnostic(
                    self.host.paths(),
                    &cfg.id,
                    "warn",
                    &format!("pty stream status update failed for {addr}: {err}"),
                );
            } else {
                feedback.last_rendered = decorated;
            }
        }
    }

    pub(super) async fn fail_pty_turn_feedback(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        mut feedback: InitialPtyFeedback,
        err_text: &str,
    ) {
        let _ = gw.send_typing(peer_id, false).await;
        let opts = feedback.followup_send_opts();
        let decorated = self.decorate_feishu_reply(cfg, addr, err_text);
        if let Some(s) = feedback.stream.take() {
            if s.finish(&decorated).await.is_err() {
                let _ = gw.send_text(peer_id, &decorated, opts).await;
            }
        } else {
            let _ = gw.send_text(peer_id, &decorated, opts).await;
        }
        self.unregister_pty_watcher(&cfg.id, addr, feedback.watch_id);
    }

    pub(super) async fn cancel_pty_turn_feedback(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        mut feedback: InitialPtyFeedback,
        latest_delta: &PtyTranscriptDelta,
    ) {
        let _ = gw.send_typing(peer_id, false).await;
        let opts = feedback.followup_send_opts();
        if let Some(s) = feedback.stream.take() {
            let prior_body = strip_feishu_reply_header_if_present(&feedback.last_rendered);
            let prior_is_real = !prior_body.is_empty() && !prior_body.starts_with("> ⏳");
            let (preview, has_real_content) = if !latest_delta.assistant_text.trim().is_empty() {
                (latest_delta.assistant_text.trim().to_string(), true)
            } else if let Some(plan) = latest_delta.plan_text.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
                (plan.to_string(), true)
            } else if prior_is_real {
                (prior_body.to_string(), true)
            } else {
                ("ℹ️ 已收到后续新消息，已切换到最新回复。".to_string(), false)
            };
            // Never overwrite already-rendered reply text with a shorter snippet or the
            // "follow-up received" notice: merge over the card's rendered body first.
            let merged = merge_preserving_rendered_body(&feedback.last_rendered, &preview);
            let decorated = self.decorate_feishu_reply(cfg, addr, &merged);
            if let Err(err) = s.finish(&decorated).await
                && has_real_content
            {
                append_diagnostic(
                    self.host.paths(),
                    &cfg.id,
                    "warn",
                    &format!("canceled stream finish failed for {addr}, falling back to chunked send: {err}"),
                );
                let _ = self.send_chunked_for_target(cfg, gw, peer_id, Some(addr), &merged, opts).await;
            }
        }
        self.unregister_pty_watcher(&cfg.id, addr, feedback.watch_id);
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

    pub(super) async fn send_pty_log_attachment(
        &self,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        full_log: &str,
    ) {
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn deliver_pty_structured_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        cwd: Option<&str>,
        delta: PtyTranscriptDelta,
        blocked_notice: Option<&str>,
        feedback: Option<&mut InitialPtyFeedback>,
        send_opts: SendOpts,
    ) -> bool {
        let primary_text = compose_pty_structured_primary(&delta);
        let (mut body, send_files) = extract_send_file_directives(&primary_text);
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
        if body.trim().is_empty() && !send_files.is_empty() {
            body = format!("✓ `[{addr}]` 已生成并发送文件。");
        }
        if body.trim().is_empty() {
            return false;
        }

        let delivered = if let Some(fb) = feedback {
            if let Some(s) = fb.stream.take() {
                // Preserve whatever the streaming card already rendered (e.g. a short pre-tool
                // reply) instead of wiping it with the post-tool follow-up text.
                let merged = merge_preserving_rendered_body(&fb.last_rendered, &body);
                let decorated = self.decorate_feishu_reply(cfg, addr, &merged);
                if let Err(err) = s.finish(&decorated).await {
                    append_diagnostic(
                        self.host.paths(),
                        &cfg.id,
                        "warn",
                        &format!("stream finish failed for {addr}, falling back to chunked send: {err}"),
                    );
                    self.send_chunked_for_target(cfg, gw, peer_id, Some(addr), &merged, send_opts).await.is_ok()
                } else {
                    true
                }
            } else {
                self.send_chunked_for_target(cfg, gw, peer_id, Some(addr), &body, send_opts).await.is_ok()
            }
        } else {
            self.send_chunked_for_target(cfg, gw, peer_id, Some(addr), &body, send_opts).await.is_ok()
        };

        if delivered {
            self.remove_inflight_turn(&cfg.id, addr);
        }
        if gw.capabilities().supports_media {
            for raw_path in send_files {
                if let Err(err) = self.deliver_send_file_directive(gw, peer_id, addr, &raw_path, cwd).await {
                    append_diagnostic(self.host.paths(), &cfg.id, "warn", &format!("SEND_FILE {raw_path}: {err}"));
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
        let initial = format_pty_waiting_status(addr, 0, baseline.sent_started == Some(true));
        let feedback = self.begin_pty_turn_feedback(cfg, gw, peer_id, addr, SendOpts::default(), &initial).await;
        self.watch_pty_reply_with_feedback(cfg, gw, peer_id, tid, addr, baseline, feedback).await;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn watch_pty_reply_with_feedback(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        tid: u32,
        addr: &str,
        baseline: PtyReplyBaseline,
        mut feedback: InitialPtyFeedback,
    ) {
        let mode = cfg.effective_cli_output_mode();
        let try_transcript = matches!(mode, "auto" | "transcript");
        let raw_mode = mode == "raw";

        let start = Instant::now();
        let mut last_seen = baseline.before_screen.clone();
        let mut last_change = Instant::now();
        let mut last_heartbeat = Instant::now();
        let mut last_status_refresh = Instant::now();
        let mut last_typing_refresh = Instant::now();
        let mut last_transcript_poll = Instant::now().checked_sub(Duration::from_secs(2)).unwrap_or_else(Instant::now);
        let mut last_stream_at = Instant::now().checked_sub(STREAM_THROTTLE).unwrap_or_else(Instant::now);
        let mut retried_stream = feedback.stream.is_some();
        let mut latest_delta = PtyTranscriptDelta::default();
        let mut latest_entries: Vec<Entry> = Vec::new();
        let mut blocked_info: Option<(Option<String>, String)> = None;
        let mut saw_working = baseline.sent_started == Some(true) && !baseline.was_working_at_send;
        let mut non_working_since: Option<Instant> = None;
        let mut last_turn = baseline.before_terminal_turn;
        let mut active_before_turn = baseline.before_terminal_turn;
        let mut queued_gate = try_transcript && baseline.was_working_at_send && baseline.before_user_count > 0;

        loop {
            if feedback.cancel.load(Ordering::Relaxed) {
                self.cancel_pty_turn_feedback(cfg, gw, peer_id, addr, feedback, &latest_delta).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(800)).await;
            if feedback.cancel.load(Ordering::Relaxed) {
                self.cancel_pty_turn_feedback(cfg, gw, peer_id, addr, feedback, &latest_delta).await;
                return;
            }

            let (live, reported, cur_turn, state_str, status_kind, status_msg, cur_text) = {
                let Some(core) = self.inproc_core() else { break };
                let st = core.lock();
                let Some(t) = st.pty_reg.terminals.get(&tid) else {
                    break;
                };
                let state = t.status.as_ref().map_or("idle", |s| s.state.as_str()).to_string();
                let kind = t.status.as_ref().and_then(|s| s.kind.clone());
                let msg = t.status.as_ref().map(|s| s.msg.clone()).unwrap_or_default();
                let txt = core.screen_text(&st, tid).unwrap_or_default();
                (t.is_live(), t.reported, t.turn, state, kind, msg, txt)
            };
            last_turn = cur_turn;

            if state_str == "working" || cur_turn > active_before_turn {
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
                let still_queued = update_queued_turn_gate(
                    &mut queued_gate,
                    &baseline,
                    &entries,
                    cur_turn,
                    &state_str,
                    &mut non_working_since,
                    &mut active_before_turn,
                    &mut saw_working,
                );
                if !still_queued {
                    // Scope to this watcher's own turn so a follow-up message arriving mid-watch
                    // never wipes the in-flight answer with an empty delta or leaks its reply here.
                    let new_delta = extract_transcript_delta_for_turn(
                        &entries,
                        &baseline.before_cursor,
                        Some(baseline.before_user_count),
                    );
                    if fold_pty_transcript_delta(&mut latest_delta, new_delta) {
                        last_change = Instant::now();
                    }
                }
                latest_entries = entries;
            }

            // Retry opening a stream once if initial start_stream failed transiently and output arrived.
            if feedback.stream.is_none()
                && !retried_stream
                && cfg.stream_reply
                && gw.capabilities().supports_streaming
                && latest_delta.has_deliverable()
            {
                retried_stream = true;
                if let Ok(Some(s)) = gw.start_stream(peer_id, feedback.followup_send_opts()).await {
                    feedback.stream = Some(s);
                }
            }

            if feedback.stream.is_some() {
                self.maybe_push_pty_stream_preview(
                    cfg,
                    addr,
                    mode,
                    raw_mode,
                    &baseline,
                    &latest_entries,
                    &latest_delta,
                    blocked_info.as_ref(),
                    &last_seen,
                    start.elapsed(),
                    state_str == "working" || saw_working,
                    &mut feedback,
                    &mut last_stream_at,
                    &mut last_status_refresh,
                )
                .await;
            } else {
                if gw.capabilities().supports_typing && last_typing_refresh.elapsed() >= PTY_TYPING_REFRESH {
                    last_typing_refresh = Instant::now();
                    let _ = gw.send_typing(peer_id, true).await;
                }
                if cfg.digest_interval_sec > 0
                    && last_heartbeat.elapsed() >= Duration::from_secs(cfg.digest_interval_sec)
                {
                    last_heartbeat = Instant::now();
                    let elapsed = start.elapsed().as_secs();
                    let activity = latest_delta.last_activity.clone().unwrap_or_else(|| {
                        if state_str == "working" { "执行中".into() } else { "等待输出".into() }
                    });
                    let line = format!("⏳ `[{addr}]` 仍在执行中（已耗时 {elapsed}s）— {activity}");
                    let decorated = self.decorate_feishu_reply(cfg, addr, &line);
                    let _ = gw.send_text(peer_id, &decorated, feedback.followup_send_opts()).await;
                }
            }

            let progress = PtyWatchProgress {
                reported,
                state_str,
                cur_turn,
                before_turn: active_before_turn,
                saw_working,
                has_transcript_output: latest_delta.has_deliverable(),
                screen_changed: !queued_gate && last_seen != baseline.before_screen,
                elapsed: start.elapsed(),
                since_last_change: last_change.elapsed(),
                since_non_working: non_working_since.map(|t| t.elapsed()),
            };
            if !live || (!queued_gate && pty_watch_should_settle(&progress)) {
                break;
            }
        }

        // Final transcript read(s) after settlement so we never miss a slightly delayed JSONL flush.
        if feedback.cancel.load(Ordering::Relaxed) {
            self.cancel_pty_turn_feedback(cfg, gw, peer_id, addr, feedback, &latest_delta).await;
            return;
        }
        if try_transcript {
            let need_q = blocked_info.is_some() && latest_delta.question_text.is_none();
            let max_flush_attempts = if need_q
                || (!latest_delta.has_deliverable() && (saw_working || last_turn > baseline.before_terminal_turn))
            {
                3
            } else {
                1
            };
            for attempt in 0..max_flush_attempts {
                if feedback.cancel.load(Ordering::Relaxed) {
                    self.cancel_pty_turn_feedback(cfg, gw, peer_id, addr, feedback, &latest_delta).await;
                    return;
                }
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(450)).await;
                }
                let entries = self.poll_local_pty_transcript(tid).await;
                let mut final_delta = extract_transcript_delta_for_turn(
                    &entries,
                    &baseline.before_cursor,
                    Some(baseline.before_user_count),
                );
                if blocked_info.is_some() && final_delta.question_text.is_none() {
                    final_delta.question_text = extract_latest_pending_question(&entries);
                }
                if final_delta.has_deliverable() {
                    latest_delta = final_delta;
                    latest_entries = entries;
                    if !need_q || latest_delta.question_text.is_some() {
                        break;
                    }
                } else {
                    latest_entries = entries;
                }
            }
        }

        if feedback.cancel.load(Ordering::Relaxed) {
            self.cancel_pty_turn_feedback(cfg, gw, peer_id, addr, feedback, &latest_delta).await;
            return;
        }

        let _ = gw.send_typing(peer_id, false).await;
        let blocked_sig = blocked_info
            .as_ref()
            .map(|(kind, msg)| format!("{}:{}:{}", kind.as_deref().unwrap_or(""), msg.trim(), last_turn));
        let blocked_notice = blocked_info.as_ref().map(|(kind, msg)| format_blocked_notice(addr, kind.as_deref(), msg));
        let send_opts = feedback.followup_send_opts();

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
                    Some(&mut feedback),
                    send_opts.clone(),
                )
                .await;
            if delivered {
                // Never advance the cursor past a follow-up turn that arrived mid-watch.
                let scoped_entries = scope_entries_to_watcher_turn(&latest_entries, baseline.before_user_count).0;
                self.commit_pty_cursor(
                    &cfg.id,
                    addr,
                    Some(TranscriptCursor::from_entries(scoped_entries)),
                    Some(last_seen),
                    Some(last_turn),
                    Some(blocked_sig),
                );
                self.unregister_pty_watcher(&cfg.id, addr, feedback.watch_id);
                return;
            }
        }

        // Layer 2: Incremental PTY delta + ANSI/TUI cleaning + smart formatting (+ log attachment if long).
        let screen_changed = last_seen != baseline.before_screen;
        let content = if raw_mode {
            if screen_changed { last_seen.clone() } else { String::new() }
        } else if !screen_changed {
            if blocked_info.is_some() { extract_blocked_screen_prompt(&last_seen) } else { String::new() }
        } else {
            let delta = extract_pty_delta(&baseline.before_screen, &last_seen, Some(&baseline.sent_prompt));
            let cleaned = clean_terminal_output(&delta);
            if cleaned.trim().is_empty() && blocked_info.is_some() {
                extract_blocked_screen_prompt(&last_seen)
            } else {
                cleaned
            }
        };

        let formatted =
            format_pty_for_im(&content, addr, cfg.effective_max_chars(), raw_mode, blocked_notice.as_deref());
        let delivered =
            self.finish_pty_layer2_reply(cfg, gw, peer_id, addr, &mut feedback, &formatted.body, send_opts).await;
        if let Some(full_log) = formatted.attachment_text {
            self.send_pty_log_attachment(gw, peer_id, addr, &full_log).await;
        }
        if delivered {
            let next_tc = if try_transcript && !latest_entries.is_empty() {
                Some(TranscriptCursor::from_entries(
                    scope_entries_to_watcher_turn(&latest_entries, baseline.before_user_count).0,
                ))
            } else {
                None
            };
            self.commit_pty_cursor(&cfg.id, addr, next_tc, Some(last_seen), Some(last_turn), Some(blocked_sig));
        }
        self.unregister_pty_watcher(&cfg.id, addr, feedback.watch_id);
    }

    pub(super) async fn watch_remote_pty_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        baseline: PtyReplyBaseline,
    ) {
        let initial = format_pty_waiting_status(addr, 0, baseline.sent_started == Some(true));
        let feedback = self.begin_pty_turn_feedback(cfg, gw, peer_id, addr, SendOpts::default(), &initial).await;
        self.watch_remote_pty_reply_with_feedback(cfg, gw, peer_id, addr, baseline, feedback).await;
    }

    pub(super) async fn watch_remote_pty_reply_with_feedback(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        baseline: PtyReplyBaseline,
        mut feedback: InitialPtyFeedback,
    ) {
        let mode = cfg.effective_cli_output_mode();
        let try_transcript = matches!(mode, "auto" | "transcript");
        let raw_mode = mode == "raw";

        let start = Instant::now();
        let mut last_seen = baseline.before_screen.clone();
        let mut last_change = Instant::now();
        let mut last_heartbeat = Instant::now();
        let mut last_status_refresh = Instant::now();
        let mut last_typing_refresh = Instant::now();
        let mut last_remote_poll = Instant::now().checked_sub(Duration::from_secs(2)).unwrap_or_else(Instant::now);
        let mut last_stream_at = Instant::now().checked_sub(STREAM_THROTTLE).unwrap_or_else(Instant::now);
        let mut retried_stream = feedback.stream.is_some();
        let mut latest_delta = PtyTranscriptDelta::default();
        let mut latest_entries: Vec<Entry> = Vec::new();
        let mut blocked_info: Option<(Option<String>, String)>;
        let mut saw_working = baseline.sent_started == Some(true) && !baseline.was_working_at_send;
        let mut non_working_since: Option<Instant> = None;
        let mut last_turn = baseline.before_terminal_turn;
        let mut active_before_turn = baseline.before_terminal_turn;
        let mut queued_gate = try_transcript && baseline.was_working_at_send && baseline.before_user_count > 0;

        loop {
            if feedback.cancel.load(Ordering::Relaxed) {
                self.cancel_pty_turn_feedback(cfg, gw, peer_id, addr, feedback, &latest_delta).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(900)).await;
            if feedback.cancel.load(Ordering::Relaxed) {
                self.cancel_pty_turn_feedback(cfg, gw, peer_id, addr, feedback, &latest_delta).await;
                return;
            }

            let mirror = self.lookup_mirror_terminal(addr);
            let live = mirror.as_ref().is_none_or(|rec| rec["state"].as_str() == Some("live"));
            let reported = mirror.as_ref().and_then(|rec| rec["reported"].as_bool()).unwrap_or(false);
            let cur_turn = mirror.as_ref().and_then(|rec| rec["turn"].as_u64()).unwrap_or(last_turn);
            let state_str =
                mirror.as_ref().and_then(|rec| rec["status"]["state"].as_str()).unwrap_or("idle").to_string();
            let status_kind = mirror.as_ref().and_then(|rec| rec["status"]["kind"].as_str()).map(String::from);
            let status_msg = mirror.as_ref().and_then(|rec| rec["status"]["msg"].as_str()).unwrap_or("").to_string();
            last_turn = cur_turn;

            if state_str == "working" || cur_turn > active_before_turn {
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
                    self.record_rpc_session_meta(addr, &v);
                    let entries = parse_entries_from_rpc(&v);
                    if let Some(txt) = v["text"].as_str()
                        && !txt.is_empty()
                        && txt != last_seen
                    {
                        last_seen = txt.to_string();
                        last_change = Instant::now();
                    }
                    let still_queued = update_queued_turn_gate(
                        &mut queued_gate,
                        &baseline,
                        &entries,
                        cur_turn,
                        &state_str,
                        &mut non_working_since,
                        &mut active_before_turn,
                        &mut saw_working,
                    );
                    if !still_queued {
                        // Scope to this watcher's own turn so a follow-up message arriving
                        // mid-watch never wipes the in-flight answer or leaks the newer reply.
                        let new_delta = extract_transcript_delta_for_turn(
                            &entries,
                            &baseline.before_cursor,
                            Some(baseline.before_user_count),
                        );
                        if fold_pty_transcript_delta(&mut latest_delta, new_delta) {
                            last_change = Instant::now();
                        }
                    }
                    latest_entries = entries;
                } else if let Ok(v) = self.call_rpc("terminal.read", json!({ "terminal": addr, "lines": 80 })).await
                    && let Some(txt) = v["text"].as_str()
                    && txt != last_seen
                {
                    last_seen = txt.to_string();
                    last_change = Instant::now();
                }
            }

            if feedback.stream.is_none()
                && !retried_stream
                && cfg.stream_reply
                && gw.capabilities().supports_streaming
                && latest_delta.has_deliverable()
            {
                retried_stream = true;
                if let Ok(Some(s)) = gw.start_stream(peer_id, feedback.followup_send_opts()).await {
                    feedback.stream = Some(s);
                }
            }

            if feedback.stream.is_some() {
                self.maybe_push_pty_stream_preview(
                    cfg,
                    addr,
                    mode,
                    raw_mode,
                    &baseline,
                    &latest_entries,
                    &latest_delta,
                    blocked_info.as_ref(),
                    &last_seen,
                    start.elapsed(),
                    state_str == "working" || saw_working,
                    &mut feedback,
                    &mut last_stream_at,
                    &mut last_status_refresh,
                )
                .await;
            } else {
                if gw.capabilities().supports_typing && last_typing_refresh.elapsed() >= PTY_TYPING_REFRESH {
                    last_typing_refresh = Instant::now();
                    let _ = gw.send_typing(peer_id, true).await;
                }
                if cfg.digest_interval_sec > 0
                    && last_heartbeat.elapsed() >= Duration::from_secs(cfg.digest_interval_sec)
                {
                    last_heartbeat = Instant::now();
                    let elapsed = start.elapsed().as_secs();
                    let activity = latest_delta.last_activity.clone().unwrap_or_else(|| {
                        if state_str == "working" { "执行中".into() } else { "等待输出".into() }
                    });
                    let line = format!("⏳ `[{addr}]` 仍在执行中（已耗时 {elapsed}s）— {activity}");
                    let decorated = self.decorate_feishu_reply(cfg, addr, &line);
                    let _ = gw.send_text(peer_id, &decorated, feedback.followup_send_opts()).await;
                }
            }

            let progress = PtyWatchProgress {
                reported,
                state_str,
                cur_turn,
                before_turn: active_before_turn,
                saw_working,
                has_transcript_output: latest_delta.has_deliverable(),
                screen_changed: !queued_gate && last_seen.trim_end() != baseline.before_screen.trim_end(),
                elapsed: start.elapsed(),
                since_last_change: last_change.elapsed(),
                since_non_working: non_working_since.map(|t| t.elapsed()),
            };
            if !live || (!queued_gate && pty_watch_should_settle(&progress)) {
                break;
            }
        }

        // Final remote transcript check after settlement.
        if feedback.cancel.load(Ordering::Relaxed) {
            self.cancel_pty_turn_feedback(cfg, gw, peer_id, addr, feedback, &latest_delta).await;
            return;
        }
        if try_transcript {
            let need_q = blocked_info.is_some() && latest_delta.question_text.is_none();
            let max_flush_attempts = if need_q
                || (!latest_delta.has_deliverable() && (saw_working || last_turn > baseline.before_terminal_turn))
            {
                2
            } else {
                1
            };
            for attempt in 0..max_flush_attempts {
                if feedback.cancel.load(Ordering::Relaxed) {
                    self.cancel_pty_turn_feedback(cfg, gw, peer_id, addr, feedback, &latest_delta).await;
                    return;
                }
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                if let Ok(v) = self.call_rpc("agent.read", json!({ "agent": addr })).await {
                    self.record_rpc_session_meta(addr, &v);
                    let entries = parse_entries_from_rpc(&v);
                    let mut final_delta = extract_transcript_delta_for_turn(
                        &entries,
                        &baseline.before_cursor,
                        Some(baseline.before_user_count),
                    );
                    if blocked_info.is_some() && final_delta.question_text.is_none() {
                        final_delta.question_text = extract_latest_pending_question(&entries);
                    }
                    if final_delta.has_deliverable() {
                        latest_delta = final_delta;
                        latest_entries = entries;
                        if !need_q || latest_delta.question_text.is_some() {
                            break;
                        }
                    } else {
                        latest_entries = entries;
                    }
                }
            }
        }

        if feedback.cancel.load(Ordering::Relaxed) {
            self.cancel_pty_turn_feedback(cfg, gw, peer_id, addr, feedback, &latest_delta).await;
            return;
        }

        let _ = gw.send_typing(peer_id, false).await;
        let blocked_sig = blocked_info
            .as_ref()
            .map(|(kind, msg)| format!("{}:{}:{}", kind.as_deref().unwrap_or(""), msg.trim(), last_turn));
        let blocked_notice = blocked_info.as_ref().map(|(kind, msg)| format_blocked_notice(addr, kind.as_deref(), msg));
        let send_opts = feedback.followup_send_opts();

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
                    Some(&mut feedback),
                    send_opts.clone(),
                )
                .await;
            if delivered {
                // Never advance the cursor past a follow-up turn that arrived mid-watch.
                let scoped_entries = scope_entries_to_watcher_turn(&latest_entries, baseline.before_user_count).0;
                self.commit_pty_cursor(
                    &cfg.id,
                    addr,
                    Some(TranscriptCursor::from_entries(scoped_entries)),
                    Some(last_seen),
                    Some(last_turn),
                    Some(blocked_sig),
                );
                self.unregister_pty_watcher(&cfg.id, addr, feedback.watch_id);
                return;
            }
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
            if blocked_info.is_some() { extract_blocked_screen_prompt(&text) } else { String::new() }
        } else {
            let delta = extract_pty_delta(&baseline.before_screen, &text, Some(&baseline.sent_prompt));
            let cleaned = clean_terminal_output(&delta);
            if cleaned.trim().is_empty() && blocked_info.is_some() {
                extract_blocked_screen_prompt(&text)
            } else {
                cleaned
            }
        };

        let formatted =
            format_pty_for_im(&content, addr, cfg.effective_max_chars(), raw_mode, blocked_notice.as_deref());
        let delivered =
            self.finish_pty_layer2_reply(cfg, gw, peer_id, addr, &mut feedback, &formatted.body, send_opts).await;
        if let Some(full_log) = formatted.attachment_text {
            self.send_pty_log_attachment(gw, peer_id, addr, &full_log).await;
        }
        if delivered {
            let next_tc = if try_transcript && !latest_entries.is_empty() {
                Some(TranscriptCursor::from_entries(
                    scope_entries_to_watcher_turn(&latest_entries, baseline.before_user_count).0,
                ))
            } else {
                None
            };
            self.commit_pty_cursor(&cfg.id, addr, next_tc, Some(text), Some(last_turn), Some(blocked_sig));
        }
        self.unregister_pty_watcher(&cfg.id, addr, feedback.watch_id);
    }
}
