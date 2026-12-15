#[allow(unused_imports)]
use super::*;

impl ConversationBridge {
    /// Handles Core terminal events (`status`, `finished`, `lost`) so asynchronous CLI replies,
    /// desktop-initiated turns on a bound terminal, and permission/question (`blocked`) prompts
    /// are proactively pushed to IM when no active `watch_pty_reply` already owns the turn.
    pub(super) fn on_terminal_event(self: &Arc<Self>, ev_type: &str, term_addr: &str, data: &Value) {
        if !matches!(ev_type, "status" | "finished" | "lost") {
            return;
        }
        let status_state = data["status"]["state"].as_str().unwrap_or("").to_string();
        let status_kind = data["status"]["kind"].as_str().map(String::from);
        let status_msg = data["status"]["msg"].as_str().unwrap_or("").to_string();

        if ev_type == "status" && status_state == "working" {
            // Clear blocked dedup signature so a subsequent blocked prompt notifies again.
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            for ((_, addr), cur) in st.pty_cursors.iter_mut() {
                if addr == term_addr {
                    cur.last_blocked_sig = None;
                }
            }
            return;
        }

        let bound_peers = self.host.peers_bound_to_target(term_addr);
        let mut recipients: Vec<(String, String, bool)> = Vec::new();
        for (acc_id, peer_id) in bound_peers {
            if !self.has_active_pty_watcher(&acc_id, term_addr) {
                recipients.push((acc_id, peer_id, true));
            }
        }
        if ev_type == "status" && status_state == "blocked" {
            for acc_id in self.collect_always_notify_accounts(term_addr) {
                if !recipients.iter().any(|(a, _, _)| a == &acc_id)
                    && !self.has_active_pty_watcher(&acc_id, term_addr)
                    && let Some(peer) = self.host.last_peer_id(&acc_id)
                {
                    recipients.push((acc_id, peer, false));
                }
            }
        }
        if recipients.is_empty() {
            return;
        }

        let bridge = Arc::clone(self);
        let ev_owned = ev_type.to_string();
        let addr_owned = term_addr.to_string();
        tokio::spawn(async move {
            bridge
                .process_terminal_event_async(
                    &ev_owned,
                    &addr_owned,
                    &status_state,
                    status_kind.as_deref(),
                    &status_msg,
                    recipients,
                )
                .await;
        });
    }

    pub(super) async fn process_terminal_event_async(
        &self,
        ev_type: &str,
        term_addr: &str,
        status_state: &str,
        status_kind: Option<&str>,
        status_msg: &str,
        recipients: Vec<(String, String, bool)>,
    ) {
        let (local_tid, cur_turn, cwd) = match (self.inproc_core(), parse_target_kind(term_addr)) {
            (Some(core), Some((None, TargetKey::Terminal(tid)))) => {
                let st = core.lock();
                let turn = st.pty_reg.terminals.get(&tid).map_or(0, |t| t.turn);
                let cwd =
                    st.pty_reg.terminals.get(&tid).map(|t| {
                        t.reported_cwd.clone().or_else(|| t.last_cwd.clone()).unwrap_or_else(|| t.cwd.clone())
                    });
                (Some(tid), turn, cwd)
            }
            (_, Some((_, TargetKey::Terminal(_)))) => {
                let rec = self.lookup_mirror_terminal(term_addr);
                let turn = rec.as_ref().and_then(|v| v["turn"].as_u64()).unwrap_or(0);
                let cwd = rec.and_then(|v| {
                    v["reported_cwd"]
                        .as_str()
                        .or_else(|| v["last_cwd"].as_str())
                        .or_else(|| v["cwd"].as_str())
                        .map(String::from)
                });
                (None, turn, cwd)
            }
            _ => return,
        };

        // Wait briefly so the CLI's final/blocked JSONL line flushes to disk before reading.
        if matches!(ev_type, "finished" | "lost") || matches!(status_state, "done" | "idle" | "error" | "blocked") {
            tokio::time::sleep(Duration::from_millis(350)).await;
        }

        for (account_id, peer_id, is_bound) in recipients {
            if self.has_active_pty_watcher(&account_id, term_addr) {
                continue;
            }
            let Some(cfg) = self.host.account_config(&account_id) else { continue };
            let Some(gw) = self.host.gateway(&account_id) else { continue };
            let mode = cfg.effective_cli_output_mode();
            let try_transcript = matches!(mode, "auto" | "transcript");
            let raw_mode = mode == "raw";

            let existing_cursor = {
                let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.pty_cursors.get(&(account_id.clone(), term_addr.to_string())).cloned()
            };

            if ev_type == "status" && status_state == "blocked" {
                let sig = format!("{}:{}:{}", status_kind.unwrap_or(""), status_msg.trim(), cur_turn);
                if existing_cursor.as_ref().and_then(|c| c.last_blocked_sig.as_deref()) == Some(sig.as_str()) {
                    continue;
                }
                let notice = format_blocked_notice(term_addr, status_kind, status_msg);
                let mut sent_structured = false;
                if try_transcript {
                    let entries = if let Some(tid) = local_tid {
                        self.poll_local_pty_transcript(tid).await
                    } else {
                        self.call_rpc("agent.read", json!({ "agent": term_addr }))
                            .await
                            .inspect(|v| self.record_rpc_session_meta(term_addr, v))
                            .map(|v| parse_entries_from_rpc(&v))
                            .unwrap_or_default()
                    };
                    let mut delta = if is_bound && let Some(cur) = &existing_cursor {
                        extract_transcript_delta(&entries, &cur.transcript)
                    } else {
                        PtyTranscriptDelta::default()
                    };
                    if delta.question_text.is_none() {
                        delta.question_text = extract_latest_pending_question(&entries);
                    }
                    if delta.has_deliverable() {
                        if cfg.platform == crate::im::config::ImPlatformKind::Feishu {
                            self.warm_remote_target_meta(term_addr).await;
                        }
                        if self
                            .deliver_pty_structured_reply(
                                &cfg,
                                &gw,
                                &peer_id,
                                term_addr,
                                cwd.as_deref(),
                                delta,
                                Some(&notice),
                                None,
                                SendOpts::default(),
                            )
                            .await
                        {
                            self.commit_pty_cursor(
                                &account_id,
                                term_addr,
                                Some(TranscriptCursor::from_entries(&entries)),
                                None,
                                Some(cur_turn),
                                Some(Some(sig.clone())),
                            );
                            sent_structured = true;
                        }
                    }
                }
                if !sent_structured {
                    if cfg.platform == crate::im::config::ImPlatformKind::Feishu {
                        self.warm_remote_target_meta(term_addr).await;
                    }
                    let screen = if let Some(tid) = local_tid {
                        self.inproc_core()
                            .map(|core| {
                                let st = core.lock();
                                core.screen_text(&st, tid).unwrap_or_default()
                            })
                            .unwrap_or_default()
                    } else {
                        self.call_rpc("terminal.read", json!({ "terminal": term_addr, "lines": 60 }))
                            .await
                            .ok()
                            .and_then(|v| v["text"].as_str().map(String::from))
                            .unwrap_or_default()
                    };
                    let prompt_excerpt = extract_blocked_screen_prompt(&screen);
                    let body = if prompt_excerpt.is_empty() {
                        notice
                    } else {
                        format_pty_for_im(
                            &prompt_excerpt,
                            term_addr,
                            cfg.effective_max_chars(),
                            raw_mode,
                            Some(&notice),
                        )
                        .body
                    };
                    if self
                        .send_chunked_for_target(&cfg, &gw, &peer_id, Some(term_addr), &body, SendOpts::default())
                        .await
                        .is_ok()
                    {
                        self.commit_pty_cursor(
                            &account_id,
                            term_addr,
                            None,
                            (!screen.is_empty()).then_some(screen),
                            Some(cur_turn),
                            Some(Some(sig)),
                        );
                    }
                }
                continue;
            }

            if !is_bound {
                continue;
            }

            // Only push unsolicited turn completions when we already seeded a baseline cursor for
            // this `(account_id, term_addr)` so pre-existing history is never replayed.
            let Some(cur) = existing_cursor else {
                continue;
            };

            let exit_notice =
                matches!(ev_type, "finished" | "lost").then(|| format!("ℹ️ 终端会话 `{term_addr}` 已退出。"));

            if try_transcript {
                let entries = if let Some(tid) = local_tid {
                    self.poll_local_pty_transcript(tid).await
                } else {
                    self.call_rpc("agent.read", json!({ "agent": term_addr }))
                        .await
                        .inspect(|v| self.record_rpc_session_meta(term_addr, v))
                        .map(|v| parse_entries_from_rpc(&v))
                        .unwrap_or_default()
                };
                let delta = extract_transcript_delta(&entries, &cur.transcript);
                if delta.has_deliverable() {
                    if self
                        .deliver_pty_structured_reply(
                            &cfg,
                            &gw,
                            &peer_id,
                            term_addr,
                            cwd.as_deref(),
                            delta,
                            exit_notice.as_deref(),
                            None,
                            SendOpts::default(),
                        )
                        .await
                    {
                        self.commit_pty_cursor(
                            &account_id,
                            term_addr,
                            Some(TranscriptCursor::from_entries(&entries)),
                            None,
                            Some(cur_turn),
                            Some(None),
                        );
                    }
                    continue;
                }
            }

            // Fallback for clean/raw mode or CLIs without structured transcripts when turn advanced.
            if cur_turn > cur.last_terminal_turn {
                let cur_screen = if let Some(tid) = local_tid {
                    self.inproc_core()
                        .map(|core| {
                            let st = core.lock();
                            core.screen_text(&st, tid).unwrap_or_default()
                        })
                        .unwrap_or_default()
                } else {
                    self.call_rpc("terminal.read", json!({ "terminal": term_addr, "lines": 80 }))
                        .await
                        .ok()
                        .and_then(|v| v["text"].as_str().map(String::from))
                        .unwrap_or_default()
                };
                if !cur_screen.is_empty() && cur_screen.trim_end() != cur.last_screen.trim_end() {
                    let content = if raw_mode {
                        cur_screen.clone()
                    } else {
                        let d = extract_pty_delta(&cur.last_screen, &cur_screen, None);
                        clean_terminal_output(&d)
                    };
                    if !content.trim().is_empty() {
                        let formatted = format_pty_for_im(
                            &content,
                            term_addr,
                            cfg.effective_max_chars(),
                            raw_mode,
                            exit_notice.as_deref(),
                        );
                        if cfg.platform == crate::im::config::ImPlatformKind::Feishu {
                            self.warm_remote_target_meta(term_addr).await;
                        }
                        if self
                            .send_chunked_for_target(
                                &cfg,
                                &gw,
                                &peer_id,
                                Some(term_addr),
                                &formatted.body,
                                SendOpts::default(),
                            )
                            .await
                            .is_ok()
                        {
                            self.commit_pty_cursor(
                                &account_id,
                                term_addr,
                                None,
                                Some(cur_screen),
                                Some(cur_turn),
                                Some(None),
                            );
                        }
                        if let Some(full_log) = formatted.attachment_text {
                            self.send_pty_log_attachment(&gw, &peer_id, term_addr, &full_log).await;
                        }
                        continue;
                    }
                }
            }

            if let Some(note) = exit_notice {
                if cfg.platform == crate::im::config::ImPlatformKind::Feishu {
                    self.warm_remote_target_meta(term_addr).await;
                }
                let _ = self
                    .send_chunked_for_target(&cfg, &gw, &peer_id, Some(term_addr), &note, SendOpts::default())
                    .await;
            }
        }
    }

    pub(super) async fn register_active_turn(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        target_addr: &str,
        started_turn: u64,
    ) {
        let _ = gw.send_typing(peer_id, true).await;
        let now = Instant::now();
        let turn = ActiveTurn {
            account_id: cfg.id.clone(),
            peer_id: peer_id.to_string(),
            target_addr: target_addr.to_string(),
            started_turn,
            turn_seq: NEXT_ACP_TURN_SEQ.fetch_add(1, Ordering::Relaxed),
            started_at: now,
            last_stream_at: now.checked_sub(STREAM_THROTTLE).unwrap_or(now),
            last_heartbeat_at: now,
            accumulated_text: String::new(),
            last_activity: None,
            last_rendered: String::new(),
            stream: None,
            stream_started: false,
            finalized: false,
        };
        self.persist_inflight_turn(PersistedInflightTurn {
            account_id: cfg.id.clone(),
            peer_id: peer_id.to_string(),
            target_addr: target_addr.to_string(),
            is_pty: false,
            baseline_turn: started_turn,
            started_ms: crate::runtime::now_ms(),
        });
        let displaced = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.turns.insert((cfg.id.clone(), target_addr.to_string()), turn)
        };
        // A newer message displaces the previous turn: seal its streaming card with everything
        // already rendered (never drop the user's received reply text) instead of leaking the
        // orphaned card into the replacement turn's stream.
        if let Some(prev) = displaced
            && let Some(stream_arc) = prev.stream
        {
            let raw_prev = if !prev.accumulated_text.trim().is_empty() {
                prev.accumulated_text.trim().to_string()
            } else {
                "ℹ️ 已收到后续新消息，已切换到最新回复。".to_string()
            };
            let merged = merge_preserving_rendered_body(&prev.last_rendered, &raw_prev);
            let sealed = self.decorate_feishu_reply(cfg, target_addr, &merged);
            let guard = stream_arc.lock().await;
            let _ = guard.finish(&sealed).await;
        }
    }

    pub(super) async fn on_agent_transcript(&self, agent_addr: &str, data: &Value) {
        let kind = data["kind"].as_str().unwrap_or("");
        let (delta_text, activity_line) = match kind {
            "assistant" => (data["text"].as_str().map(String::from), None),
            "tool_call" => {
                let title = data["title"].as_str().unwrap_or("执行工具");
                let status = data["status"].as_str().unwrap_or("");
                let act = if status == "completed" { None } else { Some(format!("⚙️ 正在处理：{title}")) };
                (None, act)
            }
            _ => (None, None),
        };
        if delta_text.is_none() && activity_line.is_none() {
            return;
        }

        // Collect matching turns that need a stream update
        struct UpdateJob {
            account_id: String,
            peer_id: String,
            need_start_stream: bool,
            stream: Option<Arc<tokio::sync::Mutex<Box<dyn StreamSession>>>>,
            render_text: String,
            turn_seq: u64,
            last_rendered: String,
        }

        let mut jobs: Vec<UpdateJob> = Vec::new();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let now = Instant::now();
            for turn in st.turns.values_mut().filter(|t| t.target_addr == agent_addr && !t.finalized) {
                if let Some(d) = &delta_text {
                    turn.accumulated_text.push_str(d);
                }
                if let Some(act) = &activity_line {
                    turn.last_activity = Some(act.clone());
                }
                let Some(cfg) = self.host.account_config(&turn.account_id) else { continue };
                if !cfg.stream_reply {
                    continue;
                }
                let due = now.duration_since(turn.last_stream_at) >= STREAM_THROTTLE;
                if !due {
                    continue;
                }
                let mut render = turn.accumulated_text.clone();
                if cfg.show_activity
                    && let Some(act) = &turn.last_activity
                {
                    if !render.is_empty() {
                        render.push_str("\n\n");
                    }
                    render.push_str(&format!("> _{act}_"));
                }
                if render.trim().is_empty() {
                    continue;
                }
                turn.last_stream_at = now;
                let need_start = !turn.stream_started;
                if need_start {
                    turn.stream_started = true;
                }
                jobs.push(UpdateJob {
                    account_id: turn.account_id.clone(),
                    peer_id: turn.peer_id.clone(),
                    need_start_stream: need_start,
                    stream: turn.stream.clone(),
                    render_text: render,
                    turn_seq: turn.turn_seq,
                    last_rendered: turn.last_rendered.clone(),
                });
            }
        }

        for job in jobs {
            let Some(gw) = self.host.gateway(&job.account_id) else { continue };
            if !gw.capabilities().supports_streaming {
                continue;
            }
            let render_out = if let Some(cfg) = self.host.account_config(&job.account_id) {
                self.decorate_feishu_reply(&cfg, agent_addr, &job.render_text)
            } else {
                job.render_text.clone()
            };
            let stream = if let Some(s) = job.stream {
                Some(s)
            } else if job.need_start_stream {
                match gw.start_stream(&job.peer_id, SendOpts::default()).await {
                    Ok(Some(boxed)) => {
                        // `start_stream` awaited with the state lock released: the turn may have
                        // finalized or been displaced by a newer message meanwhile. Re-check and
                        // seal the orphaned card instead of attaching it to the wrong turn.
                        let still_current = {
                            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                            st.turns
                                .get(&(job.account_id.clone(), agent_addr.to_string()))
                                .is_some_and(|turn| turn.turn_seq == job.turn_seq && !turn.finalized)
                        };
                        if still_current {
                            let arc = Arc::new(tokio::sync::Mutex::new(boxed));
                            {
                                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                                if let Some(turn) = st.turns.get_mut(&(job.account_id.clone(), agent_addr.to_string()))
                                {
                                    turn.stream = Some(Arc::clone(&arc));
                                    turn.last_rendered = render_out.clone();
                                }
                            }
                            Some(arc)
                        } else {
                            let _ = boxed.finish(&render_out).await;
                            None
                        }
                    }
                    _ => None,
                }
            } else {
                None
            };
            if let Some(stream) = stream
                && should_push_pty_stream_update(&job.last_rendered, &render_out)
            {
                let guard = stream.lock().await;
                if guard.update(&render_out).await.is_ok() {
                    let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(turn) = st.turns.get_mut(&(job.account_id.clone(), agent_addr.to_string()))
                        && turn.turn_seq == job.turn_seq
                    {
                        turn.last_rendered = render_out;
                    }
                }
            }
        }
    }

    pub(super) async fn on_agent_status(&self, agent_addr: &str) {
        let Some((addr, label, pending_perm, pending_q)) = self.lookup_agent_pending(agent_addr) else {
            return;
        };

        if pending_perm.is_none() && pending_q.is_none() {
            return;
        }

        // Determine target accounts: any account currently tracking this agent's turn,
        // PLUS any account with `always_notify_ask` enabled that has a known authorized `last_peer_id`.
        let mut recipients: Vec<(String, String)> = Vec::new();
        {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            for turn in st.turns.values().filter(|t| t.target_addr == agent_addr && !t.finalized) {
                recipients.push((turn.account_id.clone(), turn.peer_id.clone()));
            }
        }

        // Also check always_notify_ask accounts that are bound to this target or any peer
        for acc_id in self.collect_always_notify_accounts(&addr) {
            if !recipients.iter().any(|(a, _)| a == &acc_id)
                && let Some(peer) = self.host.last_peer_id(&acc_id)
            {
                recipients.push((acc_id, peer));
            }
        }

        for (account_id, peer_id) in recipients {
            let Some(gw) = self.host.gateway(&account_id) else { continue };

            if let Some(perm) = &pending_perm {
                let dedup_key = (account_id.clone(), format!("perm:{}", perm.request_id));
                let already = {
                    let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    match st.notified_requests.entry(dedup_key) {
                        std::collections::hash_map::Entry::Vacant(e) => {
                            e.insert(Instant::now());
                            false
                        }
                        std::collections::hash_map::Entry::Occupied(_) => true,
                    }
                };
                if !already {
                    let approval_id = NEXT_APPROVAL_ID.fetch_add(1, Ordering::Relaxed);
                    let prompt = ApprovalPrompt {
                        approval_id,
                        target_label: label.clone(),
                        title: perm.title.clone(),
                        detail: perm.kind.clone(),
                    };
                    let card = gw.send_approval(&peer_id, &prompt).await.ok().flatten();
                    let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    st.approvals.insert(
                        approval_id,
                        PendingApprovalEntry {
                            approval_id,
                            account_id: account_id.clone(),
                            peer_id: peer_id.clone(),
                            target_addr: addr.clone(),
                            request_id: perm.request_id.clone(),
                            prompt,
                            card,
                            created_at: Instant::now(),
                        },
                    );
                }
            }

            if let Some(q) = &pending_q {
                let dedup_key = (account_id.clone(), format!("ask:{}", q.request_id));
                let already = {
                    let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    match st.notified_requests.entry(dedup_key) {
                        std::collections::hash_map::Entry::Vacant(e) => {
                            e.insert(Instant::now());
                            false
                        }
                        std::collections::hash_map::Entry::Occupied(_) => true,
                    }
                };
                if !already {
                    let ask_id = NEXT_ASK_ID.fetch_add(1, Ordering::Relaxed);
                    let first_q = q.questions.first();
                    let question_text = if q.questions.len() > 1 {
                        q.questions
                            .iter()
                            .enumerate()
                            .map(|(qi, item)| {
                                let mut block = format!("**问题 {}**：{}", qi + 1, item.question.trim());
                                for (oi, o) in item.options.iter().enumerate() {
                                    match o.description.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                                        Some(d) => block.push_str(&format!("\n{}. **{}** — {d}", oi + 1, o.label)),
                                        None => block.push_str(&format!("\n{}. {}", oi + 1, o.label)),
                                    }
                                }
                                block
                            })
                            .collect::<Vec<_>>()
                            .join("\n\n")
                    } else {
                        first_q
                            .map(|item| item.question.clone())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| q.title.clone())
                    };
                    let options = if q.questions.len() == 1 {
                        first_q
                            .map(|item| {
                                item.options
                                    .iter()
                                    .enumerate()
                                    .map(|(idx, o)| AskPromptOption {
                                        index: idx,
                                        label: o.label.clone(),
                                        description: o.description.clone(),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let prompt = AskPrompt { ask_id, target_label: label.clone(), question: question_text, options };
                    let card = gw.send_ask(&peer_id, &prompt).await.ok().flatten();
                    let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    st.asks.insert(
                        ask_id,
                        PendingAskEntry {
                            ask_id,
                            account_id: account_id.clone(),
                            peer_id: peer_id.clone(),
                            target_addr: addr.clone(),
                            request_id: q.request_id.clone(),
                            prompt,
                            card,
                            created_at: Instant::now(),
                        },
                    );
                }
            }
        }
    }

    pub(super) async fn finalize_turns_for_agent(&self, agent_addr: &str, extra_notice: Option<&str>) {
        let finished: Vec<ActiveTurn> = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let keys: Vec<(String, String)> = st.turns.keys().filter(|(_, addr)| addr == agent_addr).cloned().collect();
            keys.into_iter().filter_map(|k| st.turns.remove(&k)).collect()
        };

        if finished.is_empty() {
            return;
        }

        // Fallback to transcript last assistant reply if incremental text was empty
        let local_aid = match parse_target_kind(agent_addr) {
            Some((None, TargetKey::Agent(aid))) => Some(aid),
            _ => None,
        };
        let fallback_reply = if let Some(aid) = local_aid {
            self.read_last_assistant_reply(aid)
        } else {
            self.call_rpc("agent.read", json!({ "agent": agent_addr, "last": true }))
                .await
                .ok()
                .inspect(|v| self.record_rpc_session_meta(agent_addr, v))
                .and_then(|v| v["text"].as_str().map(String::from))
                .filter(|s| !s.trim().is_empty())
        };
        if agent_addr.contains('/') {
            self.warm_remote_target_meta(agent_addr).await;
        }
        let agent_cwd = if let Some(aid) = local_aid {
            self.inproc_core().and_then(|core| core.lock().reg.agents.get(&aid).map(|a| a.cwd.clone()))
        } else {
            self.lookup_mirror_agent(agent_addr).and_then(|v| v["cwd"].as_str().map(String::from))
        };

        for turn in finished {
            self.remove_inflight_turn(&turn.account_id, agent_addr);
            let Some(cfg) = self.host.account_config(&turn.account_id) else { continue };
            let Some(gw) = self.host.gateway(&turn.account_id) else { continue };
            let _ = gw.send_typing(&turn.peer_id, false).await;

            let raw_text = if !turn.accumulated_text.trim().is_empty() {
                turn.accumulated_text
            } else {
                fallback_reply.clone().unwrap_or_default()
            };
            let (mut body, send_files) = extract_send_file_directives(&raw_text);
            if let Some(note) = extra_notice {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str(note);
            }

            // Append optional git changes digest (local agents only)
            if cfg.changes_digest
                && let Some(aid) = local_aid
                && let Some(cwd) = &agent_cwd
                && let Some(digest) = self.turn_changes_summary(aid, cwd).await
            {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str(&digest);
            }

            // Preserve whatever the streaming card already rendered: an empty/placeholder final
            // body never overwrites already-received reply text.
            let merged = merge_preserving_rendered_body(
                &turn.last_rendered,
                if body.trim().is_empty() { "本轮执行已完成（无文本输出）。" } else { &body },
            );
            if let Some(stream) = turn.stream {
                let decorated = self.decorate_feishu_reply(&cfg, agent_addr, &merged);
                let guard = stream.lock().await;
                if guard.finish(&decorated).await.is_err() && !merged.contains("无文本输出") {
                    let _ = self
                        .send_chunked_for_target(
                            &cfg,
                            &gw,
                            &turn.peer_id,
                            Some(agent_addr),
                            &merged,
                            SendOpts::default(),
                        )
                        .await;
                }
            } else {
                let _ = self
                    .send_chunked_for_target(&cfg, &gw, &turn.peer_id, Some(agent_addr), &merged, SendOpts::default())
                    .await;
            }

            // Process [SEND_FILE: ...] directives safely: local files straight
            // from disk, `<endpoint>/...` targets fetched over their line.
            if gw.capabilities().supports_media {
                for raw_path in send_files {
                    if let Err(err) = self
                        .deliver_send_file_directive(&gw, &turn.peer_id, agent_addr, &raw_path, agent_cwd.as_deref())
                        .await
                    {
                        append_diagnostic(self.host.paths(), &cfg.id, "warn", &format!("SEND_FILE {raw_path}: {err}"));
                    }
                }
            }
        }
    }

    pub(super) async fn resolve_approval_by_id(
        &self,
        gw: &Arc<dyn PlatformGateway>,
        approval_id: u64,
        approve: bool,
        actor: &str,
    ) -> bool {
        let entry = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.approvals.remove(&approval_id)
        };
        let Some(entry) = entry else {
            return false;
        };

        let method = if approve { "agent.approve" } else { "agent.deny" };
        match self.call_rpc(method, json!({ "agent": entry.target_addr })).await {
            Ok(_) => {
                if let Some(card) = &entry.card {
                    gw.resolve_approval_card(&entry.peer_id, card, &entry.prompt, approve, actor).await;
                } else {
                    let status = if approve { "✓ 已批准执行" } else { "✕ 已拒绝执行" };
                    let _ = gw
                        .send_text(
                            &entry.peer_id,
                            &format!("{status}（#{} · 操作人：{actor}）", entry.approval_id),
                            SendOpts::default(),
                        )
                        .await;
                }
                true
            }
            Err(err) => {
                let _ = gw
                    .send_text(
                        &entry.peer_id,
                        &format!("ℹ️ 审批已过期或已被处理：{}", err.message),
                        SendOpts::default(),
                    )
                    .await;
                false
            }
        }
    }

    pub(super) async fn resolve_ask_by_option(
        &self,
        gw: &Arc<dyn PlatformGateway>,
        ask_id: u64,
        option_index: usize,
        actor: &str,
    ) -> bool {
        let entry = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.asks.remove(&ask_id)
        };
        let Some(entry) = entry else {
            return false;
        };
        let answer_text = entry
            .prompt
            .options
            .get(option_index)
            .map(|o| o.label.clone())
            .unwrap_or_else(|| (option_index + 1).to_string());
        self.apply_ask_answer(gw, entry, &answer_text, actor).await
    }

    pub(super) async fn try_resolve_ask_text(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        raw_answer: &str,
        actor: &str,
    ) -> bool {
        let entry = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let aid = st
                .asks
                .values()
                .filter(|a| a.account_id == cfg.id && a.peer_id == peer_id)
                .max_by_key(|a| a.ask_id)
                .map(|a| a.ask_id);
            aid.and_then(|id| st.asks.remove(&id))
        };
        let Some(entry) = entry else {
            return false;
        };
        let cleaned = raw_answer.trim().strip_prefix('=').unwrap_or(raw_answer.trim()).trim();
        let resolved_text = if let Ok(idx) = cleaned.parse::<usize>()
            && let Some(opt) = idx.checked_sub(1).and_then(|i| entry.prompt.options.get(i))
        {
            opt.label.clone()
        } else {
            cleaned.to_string()
        };
        self.apply_ask_answer(gw, entry, &resolved_text, actor).await
    }

    pub(super) async fn apply_ask_answer(
        &self,
        gw: &Arc<dyn PlatformGateway>,
        entry: PendingAskEntry,
        answer_text: &str,
        actor: &str,
    ) -> bool {
        match self.call_rpc("agent.answer", json!({ "agent": entry.target_addr, "answer": answer_text })).await {
            Ok(_) => {
                if let Some(card) = &entry.card {
                    gw.resolve_ask_card(&entry.peer_id, card, &entry.prompt, answer_text).await;
                } else {
                    let _ = gw
                        .send_text(
                            &entry.peer_id,
                            &format!("✓ **已提交回答**（#{} · {actor}）：{answer_text}", entry.ask_id),
                            SendOpts::default(),
                        )
                        .await;
                }
                true
            }
            Err(err) => {
                let _ = gw
                    .send_text(
                        &entry.peer_id,
                        &format!("ℹ️ 问题已失效或已被处理：{}", err.message),
                        SendOpts::default(),
                    )
                    .await;
                false
            }
        }
    }

    pub(super) async fn send_chunked(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        text: &str,
        opts: SendOpts,
    ) -> Result<(), String> {
        self.send_chunked_for_target(cfg, gw, peer_id, None, text, opts).await
    }

    pub(super) async fn send_chunked_for_target(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        target_addr: Option<&str>,
        text: &str,
        opts: SendOpts,
    ) -> Result<(), String> {
        let feishu_target =
            (cfg.platform == crate::im::config::ImPlatformKind::Feishu).then_some(target_addr).flatten();
        let feishu_meta = feishu_target.map(|addr| self.resolve_target_meta(addr));
        let budget = if let (Some(addr), Some(meta)) = (feishu_target, feishu_meta.as_ref()) {
            let hdr_chars = format_feishu_reply_header(addr, meta).chars().count() + 4;
            cfg.effective_max_chars().saturating_sub(hdr_chars).max(200)
        } else {
            cfg.effective_max_chars()
        };
        let chunks = split_for_im(text, budget);
        for (i, chunk) in chunks.iter().enumerate() {
            let chunk_opts =
                if i == 0 { opts.clone() } else { SendOpts { reply_to: None, thread_id: opts.thread_id.clone() } };
            let payload = match (feishu_target, feishu_meta.as_ref()) {
                (Some(addr), Some(meta)) => with_feishu_reply_header(cfg, addr, meta, chunk),
                _ => chunk.clone(),
            };
            if let Err(err) = gw.send_text(peer_id, &payload, chunk_opts).await {
                append_diagnostic(
                    self.host.paths(),
                    &cfg.id,
                    "warn",
                    &format!("send_chunked failed (chunk {}/{}): {err}", i + 1, chunks.len()),
                );
                return Err(err);
            }
            if i + 1 < chunks.len() {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
        Ok(())
    }
}
