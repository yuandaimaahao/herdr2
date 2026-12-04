//! Kept ACP agent recovery after crashes or planned core restarts (`session/load` when supported).

use crate::acp::{self, SpawnSpec};
use crate::agents::{Agent, KEEP_RETRY_MS};
use crate::holder_proto as proto;
use crate::permissions::PermissionMode;
use crate::runtime::{Core, Exit, now_ms};
use crate::status::StatusReport;
use crate::terminals::{KEEP_RETRY_MS as PTY_KEEP_RETRY_MS, SavedCliResume, Terminal};
use std::io::{self, Write};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

/// Limits simultaneous ACP session handshakes during mass recovery after reboot.
/// Fast and slow adapters use separate buckets so multi-second handshakes (`agy`, `cursor-agent`)
/// never head-of-line block fast adapters (`claude`, `codex`, etc.).
const MAX_CONCURRENT_FAST_ACP_RECOVERIES: usize = 6;
const MAX_CONCURRENT_SLOW_ACP_RECOVERIES: usize = 3;

fn acp_recovery_semaphore(argv: &[String]) -> Arc<tokio::sync::Semaphore> {
    if crate::acp::warm_pool::is_known_slow_adapter(None, argv) {
        static SLOW: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
        Arc::clone(SLOW.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SLOW_ACP_RECOVERIES))))
    } else {
        static FAST: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
        Arc::clone(FAST.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_FAST_ACP_RECOVERIES))))
    }
}

fn next_retry_delay(prev: u64, base: u64, started: Option<u64>, now: u64) -> u64 {
    let stable = started.is_some_and(|at| now.saturating_sub(at) >= 10_000);
    if stable {
        base
    } else {
        match prev {
            0 => base,
            x if x == base => 3000,
            3000 => 6000,
            6000 => 12_000,
            12_000 => 30_000,
            _ => 60_000,
        }
    }
}

impl Agent {
    pub(crate) fn schedule_restart(&mut self, now: u64) {
        self.restart_delay_ms = next_retry_delay(self.restart_delay_ms, KEEP_RETRY_MS, self.program_started_ms, now);
        self.restart_after_ms = now + self.restart_delay_ms;
        self.program_started_ms = None;
    }
}

impl Terminal {
    pub(crate) fn schedule_restart(&mut self, now: u64) {
        self.restart_delay_ms =
            next_retry_delay(self.restart_delay_ms, PTY_KEEP_RETRY_MS, self.program_started_ms, now);
        self.restart_after_ms = now + self.restart_delay_ms;
        self.program_started_ms = None;
    }
}

/// Under what a lost PTY program left on screen, so it isn't taken for something still running.
const RESTORED: &[u8] = b"\x1b[0m\r\n\x1b[2m-- the program above ended; this is a new shell --\x1b[0m\r\n";

fn is_drove_worktree_path(path: &str) -> bool {
    let norm = path.replace('\\', "/");
    norm.contains("/drove/worktrees/")
}

/// Detects when a kept agent cannot be restarted because its deleted Drove worktree or a
/// `bwrap` bind source path no longer exists on disk.
fn missing_unrecoverable_workspace_path(a: &Agent) -> Option<String> {
    if !a.cwd.is_empty()
        && !std::path::Path::new(&a.cwd).is_dir()
        && (a.labels.contains_key("drove.worker") || is_drove_worktree_path(&a.cwd))
    {
        return Some(a.cwd.clone());
    }
    let uses_bwrap =
        a.argv.first().is_some_and(|bin| bin == "bwrap" || bin.ends_with("/bwrap") || bin.ends_with("\\bwrap"));
    if uses_bwrap {
        let mut i = 1;
        while i < a.argv.len() {
            match a.argv[i].as_str() {
                "--bind" | "--ro-bind" | "--dev-bind" => {
                    if let Some(src) = a.argv.get(i + 1)
                        && !src.is_empty()
                        && !std::path::Path::new(src).exists()
                    {
                        return Some(src.clone());
                    }
                    i += 3;
                }
                "--chdir" => {
                    if let Some(dir) = a.argv.get(i + 1)
                        && !dir.is_empty()
                        && is_drove_worktree_path(dir)
                        && !std::path::Path::new(dir).is_dir()
                    {
                        return Some(dir.clone());
                    }
                    i += 2;
                }
                "--" => break,
                _ => i += 1,
            }
        }
    }
    None
}

fn is_permanent_missing_path_error(msg: &str) -> bool {
    let low = msg.to_ascii_lowercase();
    low.contains("bwrap: can't find source path")
        || (low.contains("bwrap") && low.contains("no such file or directory"))
}

impl Core {
    /// Parks a live ACP agent when moved to the Recycle Bin (`herdr.trashed`),
    /// terminating its OS process and child MCP servers immediately while preserving its live record,
    /// transcript, and address so `agent.restore` can wake it seamlessly in place.
    pub(crate) fn park_trashed_if_unused(&self, id: u32) {
        let (old_session, scope) = {
            let mut st = self.lock();
            let (already_parked, addr, scope) = {
                let Some(a) = st.reg.agents.get(&id) else {
                    return;
                };
                if !a.is_live() || a.labels.get("herdr.trashed").is_none_or(|s| s.is_empty()) {
                    return;
                }
                (a.pid.is_none() && a.reason.as_deref() == Some("parked"), a.address.clone(), a.scope.clone())
            };
            let cancelled_starting = st.cancel_startup(id, crate::runtime::StartupCancelReason::Parked);
            let was_recovering = st.recovering.remove(&id);
            let old_session = st.sessions.remove(&id);
            if !cancelled_starting && !was_recovering && old_session.is_none() && already_parked {
                return;
            }
            if let Some(queued) = st.inboxes.remove(&id)
                && let Some(a_mut) = st.reg.agents.get_mut(&id)
            {
                for p in queued {
                    let qi = crate::agents::QueuedInput {
                        id: p.id,
                        text: p.text,
                        from: p.from,
                        attachments: p.attachments,
                        queued_ms: p.queued_ms,
                    };
                    if !a_mut.paused_inbox.iter().any(|e| e.id == qi.id) {
                        a_mut.paused_inbox.push(qi);
                    }
                }
            }
            if let Some(a) = st.reg.agents.get_mut(&id) {
                for item in a.inbox.drain(..) {
                    if !a.paused_inbox.iter().any(|e| e.id == item.id) {
                        a.paused_inbox.push(item);
                    }
                }
                a.inbox_len = 0;
                a.pending_permission = None;
                a.pending_question = None;
                a.pid = None;
                a.program_started_ms = None;
                a.restart_after_ms = 0;
                a.reason = Some("parked".into());
            }
            if st.transcripts.get(&id).is_some_and(|tr| tr.entries().len() > 64) {
                st.transcripts.remove(&id);
            }
            st.checkpoints.remove(&addr);
            self.apply_status(&mut st, id, &StatusReport::root("idle"));
            self.emit(
                &mut st,
                "lost",
                id,
                serde_json::json!({"reason": "parked", "exit_code": null, "signal": null, "finished_ms": null}),
            );
            self.save(&st);
            self.changed.notify_waiters();
            (old_session, scope)
        };
        if let Some(h) = old_session {
            h.transport.kill();
        }
        if let Some(s) = scope {
            self.sweep_in_background(vec![s]);
        }
    }

    /// Parks an idle live ACP session (`id`) to reclaim its OS process and MCP child tree while
    /// preserving its `acp_session_id` and address so subsequent prompts wake it transparently.
    pub(crate) fn park_acp_session(&self, id: u32) -> bool {
        let (old_session, scope) = {
            let mut st = self.lock();
            if st.stopping || self.restart.load(Ordering::SeqCst) || st.recovering.contains(&id) {
                return false;
            }
            let (addr, scope) = {
                let Some(a) = st.reg.agents.get(&id) else {
                    return false;
                };
                if !a.is_live()
                    || a.pending_permission.is_some()
                    || a.pending_question.is_some()
                    || a.inbox_len > 0
                    || st.inboxes.get(&id).is_some_and(|q| !q.is_empty())
                    || a.status.as_ref().is_some_and(|s| matches!(s.state.as_str(), "working" | "blocked" | "starting"))
                {
                    return false;
                }
                (a.address.clone(), a.scope.clone())
            };
            let Some(old_session) = st.sessions.remove(&id) else {
                return false;
            };
            if let Some(a) = st.reg.agents.get_mut(&id) {
                a.pid = None;
                a.program_started_ms = None;
                a.restart_after_ms = 0;
                a.reason = Some("parked".into());
            }
            if st.transcripts.get(&id).is_some_and(|tr| tr.entries().len() > 64) {
                st.transcripts.remove(&id);
            }
            st.checkpoints.remove(&addr);
            self.apply_status(&mut st, id, &StatusReport::root("idle"));
            self.emit(
                &mut st,
                "lost",
                id,
                serde_json::json!({"reason": "parked", "exit_code": null, "signal": null, "finished_ms": null}),
            );
            self.save(&st);
            self.changed.notify_waiters();
            (old_session, scope)
        };
        old_session.transport.kill();
        if let Some(s) = scope {
            self.sweep_in_background(vec![s]);
        }
        true
    }

    /// Parks a live PTY terminal (`id`), saving its screen snapshot and `saved_cli` metadata while
    /// terminating its holder PTY process and descendant MCP servers.
    pub(crate) fn park_pty(&self, id: u32) -> bool {
        let (old_holder_frames, scope) = {
            let mut st = self.lock();
            st.pty_respawning.remove(&id);
            let Some(t) = st.pty_reg.terminals.get(&id) else {
                return false;
            };
            if !t.is_live() {
                return false;
            }
            if t.holder.is_none() && t.pid.is_none() && t.reason.as_deref() == Some("parked") {
                return false;
            }
            let addr = t.address.clone();
            let needs_cli_backfill = t.saved_cli.is_none();
            let argv_snapshot = t.argv.clone();
            let fg_snapshot = t.foreground.clone();
            let (cli_sid, cli_tp) = if needs_cli_backfill {
                if let Some(tc) = st.checkpoints.get(&addr) {
                    (tc.cli_session_id.clone(), tc.cli_transcript_path.clone())
                } else {
                    let loaded: crate::checkpoint::TargetCheckpoints =
                        self.checkpoint_writer.read_state(&self.checkpoint_path(&addr)).unwrap_or_default();
                    (loaded.cli_session_id, loaded.cli_transcript_path)
                }
            } else {
                (None, None)
            };
            let extracted_cli = if needs_cli_backfill {
                let candidate_argv = fg_snapshot
                    .as_ref()
                    .filter(|f| crate::foreground::is_cli_foreground(f))
                    .map(|f| f.argv.as_slice())
                    .unwrap_or(&argv_snapshot);
                let root_shell = crate::pty_adapters::terminal_shell_executable(&argv_snapshot);
                crate::pty_adapters::extract_saved_cli_from_argv(candidate_argv, root_shell.as_deref(), cli_sid, cli_tp)
            } else {
                None
            };
            if let Some(mut relay) = st.relays.remove(&id)
                && let Some(screen) = st.screens.get_mut(&id)
            {
                relay.flush(screen);
            }
            if let Some(snapshot) = st.screens.remove(&id).and_then(|s| s.snapshot()) {
                let _ = crate::paths::write_atomic(&self.snapshot_path(id), &snapshot);
            }
            for v in st.viewers.remove(&id).unwrap_or_default() {
                v.conn.with(|out| out.finish(v.channel, br#"{"reason":"parked"}"#));
            }
            let (old_instance, scope, change, parked_argv, parked_cwd) = {
                let t = st.pty_reg.terminals.get_mut(&id).expect("checked live terminal");
                if let Some(f) = &t.foreground
                    && !f.cwd.is_empty()
                {
                    t.last_cwd = Some(f.cwd.clone());
                    t.cwd = f.cwd.clone();
                } else if let Some(last_cwd) = t
                    .last_cwd
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .or_else(|| t.reported_cwd.as_deref().filter(|p| !p.is_empty()))
                {
                    t.cwd = last_cwd.to_owned();
                }
                if t.saved_cli.is_none() && extracted_cli.is_some() {
                    t.saved_cli = extracted_cli;
                }
                if let Some(ref sc) = t.saved_cli
                    && let Some(wrapped) = crate::pty_adapters::parked_cli_argv(&t.argv, sc)
                {
                    t.argv = wrapped;
                }
                let old_inst = t.holder.take();
                let scope = t.scope.clone();
                t.pid = None;
                t.program_started_ms = None;
                t.foreground = None;
                t.exit_code = None;
                t.signal = None;
                t.restart_after_ms = 0;
                t.reason = Some("parked".into());
                t.pending_permission = None;
                t.pending_question = None;
                t.pending_perm_keys = None;
                let change = crate::status::park_terminal(t);
                (old_inst, scope, change, t.argv.clone(), t.cwd.clone())
            };
            self.pty_status_changed(&mut st, id, change);
            self.emit_pty(
                &mut st,
                "lost",
                id,
                serde_json::json!({
                    "reason": "parked",
                    "exit_code": null,
                    "signal": null,
                    "finished_ms": null,
                    "argv": parked_argv,
                    "cwd": parked_cwd,
                }),
            );
            st.checkpoints.remove(&addr);
            self.save_pty(&st);
            self.changed.notify_waiters();

            let sent = if let Some(inst) = old_instance
                && let Some(link) = st.holders.iter().find(|l| l.instance == inst)
            {
                link.send(&proto::json_frame(
                    proto::SIGNAL,
                    id,
                    &proto::Signal { signal: crate::platform::signal::HUP },
                ));
                link.send(&proto::json_frame(
                    proto::SIGNAL,
                    id,
                    &proto::Signal { signal: crate::platform::signal::KILL },
                ));
                link.send(&proto::frame(proto::RELEASE, id, &[]));
                true
            } else {
                false
            };
            (sent, scope)
        };
        let _ = old_holder_frames;
        if let Some(s) = scope {
            self.sweep_in_background(vec![s]);
        }
        true
    }

    /// Returns true if terminal `id` is live and parked/unattached so an interactive caller should wake it.
    pub(crate) fn needs_pty_wake(&self, id: u32) -> bool {
        let st = self.lock();
        let Some(t) = st.pty_reg.terminals.get(&id) else {
            return false;
        };
        t.is_live()
            && t.labels.get("herdr.trashed").is_none_or(|s| s.is_empty())
            && (t.holder.is_none() || (t.pid.is_none() && t.reason.is_some()) || st.pty_respawning.contains(&id))
            && (t.reason.as_deref() == Some("parked") || t.keep)
    }

    /// Synchronously prepares an attachable VT screen (if absent) and spawns `wake_parked_pty`
    /// in the background so `terminal.keep` / `terminal.label` return immediately without
    /// blocking UI pane mounting on shell/holder startup.
    pub(crate) fn spawn_parked_pty(self: Arc<Self>, id: u32) {
        {
            let mut st = self.lock();
            if st.stopping || self.restart.load(Ordering::SeqCst) {
                return;
            }
            let Some(t) = st.pty_reg.terminals.get(&id) else {
                return;
            };
            if !t.is_live()
                || t.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty())
                || (t.holder.is_some() && t.pid.is_some() && st.screens.contains_key(&id))
                || st.pty_respawning.contains(&id)
            {
                return;
            }
            let (cols, rows, identity) = (t.cols, t.rows, t.identity.clone());
            let hist = self.history_bytes();
            st.screens.entry(id).or_insert_with(|| {
                let mut screen = ghostty_vt::Terminal::new(cols, rows, hist);
                screen.set_xtversion(&identity);
                screen
            });
        }
        tokio::spawn(async move {
            let _ = self.wake_parked_pty(id).await;
        });
    }

    /// Wakes a parked/unspawned live PTY terminal `id` on demand and waits until its holder PTY is ready.
    pub(crate) async fn wake_parked_pty(self: Arc<Self>, id: u32) -> Result<(), crate::rpc::RpcError> {
        use crate::rpc::RpcError;
        self.ensure_holder().await.map_err(|e| {
            RpcError::new("unavailable", format!("no holder: {e}"), "run h2 server restart on this machine, then retry")
        })?;
        let settings = self.settings();
        let shell = settings.shell()?;
        let restore_screen = settings.restore_screen.unwrap_or(false);
        let restore_cli_sessions = settings.restore_cli_sessions();
        let resume_cfg = settings.resume.clone();
        let base_env = crate::platform::program_env_fast().await;

        let pending_item = {
            let mut st = self.lock();
            if st.stopping || self.restart.load(Ordering::SeqCst) {
                return Err(RpcError::new("unavailable", "core is stopping", "retry shortly"));
            }
            let Some(t) = st.pty_reg.terminals.get(&id) else {
                return Err(RpcError::new("not_found", "terminal removed", ""));
            };
            if !t.is_live() {
                return Err(RpcError::new("finished", format!("{} has finished", t.address), ""));
            }
            if t.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty()) {
                return Err(RpcError::new(
                    "unavailable",
                    format!("{} is in the recycle bin", t.address),
                    "restore it first",
                ));
            }
            if t.holder.is_some() && t.pid.is_some() && st.screens.contains_key(&id) {
                return Ok(());
            }
            if st.pty_respawning.contains(&id) || t.holder.is_some() {
                None
            } else {
                st.pty_respawning.insert(id);
                let t = st.pty_reg.terminals.get(&id).cloned().expect("checked");
                let cwd = t
                    .last_cwd
                    .as_ref()
                    .filter(|p| std::path::Path::new(p).is_dir())
                    .or_else(|| std::path::Path::new(&t.cwd).is_dir().then_some(&t.cwd))
                    .cloned()
                    .unwrap_or_else(|| {
                        base_env
                            .get("HOME")
                            .or_else(|| base_env.get("USERPROFILE"))
                            .cloned()
                            .unwrap_or_else(|| "/".into())
                    });
                let mut saved_cli = if restore_cli_sessions { t.saved_cli.clone() } else { None };
                if restore_cli_sessions && saved_cli.is_none() {
                    let tc = self.target_checkpoints(&mut st, &t.address);
                    if let Some(extracted) = crate::pty_adapters::extract_saved_cli_from_argv(
                        &t.argv,
                        None,
                        tc.cli_session_id,
                        tc.cli_transcript_path,
                    ) {
                        saved_cli = Some(extracted);
                    }
                } else if let Some(ref mut sc) = saved_cli
                    && (sc.session_id.is_none() || sc.transcript_path.is_none())
                {
                    let tc = self.target_checkpoints(&mut st, &t.address);
                    if sc.session_id.is_none() {
                        sc.session_id = tc.cli_session_id;
                    }
                    if sc.transcript_path.is_none() {
                        sc.transcript_path = tc.cli_transcript_path;
                    }
                }
                if let Some(ref sc) = saved_cli
                    && !crate::resume::is_cli_kind_allowed(&resume_cfg, &sc.kind, &cwd)
                {
                    saved_cli = None;
                }
                Some((cwd, saved_cli))
            }
        };

        let Some((cwd, saved_cli)) = pending_item else {
            let wait_ms = std::env::var("H2_SPAWN_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(10_000);
            self.wait_for(std::time::Duration::from_millis(wait_ms), |st| {
                !st.pty_respawning.contains(&id)
                    && st.pty_reg.terminals.get(&id).is_none_or(|t| !t.is_live() || t.pid.is_some())
            })
            .await;
            return Ok(());
        };

        let hooks_dir = self.hooks_dir();
        let h2_exe = crate::pty_adapters::h2_exe_string();
        let can_plan_inline = saved_cli
            .as_ref()
            .is_none_or(|sc| sc.transcript_path.as_deref().is_some_and(|p| !p.trim().is_empty()) || sc.kind == "zcode");
        let cli_plan = if can_plan_inline {
            saved_cli
                .as_ref()
                .and_then(|sc| crate::pty_adapters::build_recovery_argv(sc, &cwd, &shell, &hooks_dir, &h2_exe))
        } else {
            let shell_for_plan = shell.clone();
            let cwd_for_plan = cwd.clone();
            tokio::task::spawn_blocking(move || {
                saved_cli.as_ref().and_then(|sc| {
                    crate::pty_adapters::build_recovery_argv(sc, &cwd_for_plan, &shell_for_plan, &hooks_dir, &h2_exe)
                })
            })
            .await
            .ok()
            .flatten()
        };

        let rx = {
            let mut st = self.lock();
            st.pty_respawning.remove(&id);
            let Some(holder) = st.current() else {
                return Err(RpcError::new("unavailable", "no holder connected", "retry shortly"));
            };
            let instance = holder.instance.clone();
            let Some(t) = st.pty_reg.terminals.get_mut(&id).filter(|t| t.is_live() && t.holder.is_none()) else {
                return Ok(());
            };
            let env = crate::api::pty_child_env(base_env, t.restart_env.clone());
            let (mut env, scope, osc7577_token) = crate::api::terminal_env(&self, id, &cwd, env);
            let addr = t.address.clone();
            t.scope = Some(scope);
            t.osc7577_token = Some(osc7577_token);
            t.holder = Some(instance);
            t.cwd = cwd.clone();
            t.template = None;
            t.status = None;
            t.records.clear();
            t.reported = false;
            t.working_since = None;
            t.status_ms = None;
            t.full_screen = false;
            t.win32_input = false;
            t.printed = 0;
            t.screen = "exact".into();
            t.submit = None;
            t.stop = None;
            t.paste_gap_ms = None;
            if t.reason.is_none() {
                t.reason = Some("parked".into());
            }

            let is_cli_recovery = cli_plan.is_some();
            let spawn = if let Some(plan) = cli_plan {
                t.argv = plan.argv;
                let kind_str =
                    t.saved_cli.as_ref().map(|s| s.kind.clone()).unwrap_or_else(|| {
                        crate::pty_adapters::PtyCliKind::detect(&plan.cli_argv).as_str().to_string()
                    });
                let prev_tp = t.saved_cli.as_ref().and_then(|s| s.transcript_path.clone());
                t.saved_cli = Some(SavedCliResume {
                    kind: kind_str.clone(),
                    session_id: plan.session_id.clone(),
                    transcript_path: if plan.resumed_existing { prev_tp } else { None },
                    cli_argv: plan.cli_argv,
                    wrapper_shell: Some(plan.wrapper_shell),
                });
                if !plan.resumed_existing {
                    t.turn = 0;
                    t.work_ms = None;
                    t.total_work_ms = 0;
                    t.semantic_title = None;
                    t.micro_summary = None;
                    t.title.clear();
                }
                if cfg!(windows) {
                    crate::api::prepare_windows_pty_env(&t.argv, &mut env);
                }
                let spawn = proto::Spawn { argv: t.argv.clone(), env, cwd, cols: t.cols, rows: t.rows };
                let identity = t.identity.clone();
                let _ = std::fs::remove_file(self.snapshot_path(id));
                let mut screen = ghostty_vt::Terminal::new(spawn.cols, spawn.rows, self.history_bytes());
                screen.set_xtversion(&identity);
                st.screens.insert(id, screen);
                let mut tc = self.target_checkpoints(&mut st, &addr);
                tc.cli_kind = Some(kind_str);
                tc.cli_fg_pid = None;
                if let Some(sid) = plan.session_id {
                    tc.cli_session_id = Some(sid);
                } else if !plan.resumed_existing {
                    tc.cli_session_id = None;
                }
                if !plan.resumed_existing {
                    tc.cli_transcript_path = None;
                }
                self.save_target_checkpoints(&mut st, tc);
                spawn
            } else {
                let (spawn_cwd, has_prog) =
                    crate::resume::prepare_fallback_spawn(t, &resume_cfg, cwd, &shell, &mut env);
                t.turn = 0;
                t.work_ms = None;
                t.total_work_ms = 0;
                t.semantic_title = None;
                t.micro_summary = None;
                t.title.clear();
                if cfg!(windows) {
                    crate::api::prepare_windows_pty_env(&t.argv, &mut env);
                }
                let spawn = proto::Spawn { argv: t.argv.clone(), env, cwd: spawn_cwd, cols: t.cols, rows: t.rows };
                let identity = t.identity.clone();
                let replay_screen = restore_screen && !is_cli_recovery && !has_prog;
                if !replay_screen {
                    let _ = std::fs::remove_file(self.snapshot_path(id));
                }
                let mut screen = st.screens.remove(&id).filter(|_| replay_screen).unwrap_or_else(|| {
                    let mut screen = ghostty_vt::Terminal::new(spawn.cols, spawn.rows, self.history_bytes());
                    if replay_screen && let Some(old) = self.take_saved_screen(id) {
                        screen.write(&old.replay());
                        screen.write(RESTORED);
                        if cfg!(windows) {
                            screen.write(&b"\n".repeat(spawn.rows as usize));
                            screen.write(b"\x1b[H");
                        }
                    }
                    screen
                });
                screen.set_xtversion(&identity);
                st.screens.insert(id, screen);
                spawn
            };
            let (tx, rx) = tokio::sync::oneshot::channel();
            st.pending.insert(id, tx);
            self.save_pty(&st);
            if let Some(link) = st.link(id) {
                link.send(&proto::json_frame(proto::SPAWN, id, &spawn));
            }
            rx
        };

        let spawn_ms = std::env::var("H2_SPAWN_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(10_000);
        match tokio::time::timeout(std::time::Duration::from_millis(spawn_ms), rx).await {
            Ok(Ok(Ok(_))) => Ok(()),
            Ok(Ok(Err(e))) => Err(RpcError::new("spawn_failed", e, "check the program name and cwd")),
            _ => {
                self.lock().pending.remove(&id);
                Err(RpcError::new("unavailable", "the holder did not answer", "retry shortly"))
            }
        }
    }

    /// Wakes a parked/startup-cancelled live ACP agent `id` by spawning its ACP session in the background.
    pub(crate) fn spawn_parked_session(self: Arc<Self>, id: u32) {
        let candidate = {
            let mut st = self.lock();
            if st.stopping
                || self.restart.load(Ordering::SeqCst)
                || st.sessions.contains_key(&id)
                || st.recovering.contains(&id)
            {
                return;
            }
            let Some(a) = st.reg.agents.get(&id) else {
                return;
            };
            if !a.is_live() || a.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty()) {
                return;
            }
            let skip_perms = a.permission_mode == PermissionMode::ApproveAll
                || a.mode.as_deref().is_some_and(crate::permissions::is_bypass_mode_id);
            let turn = a.turn;
            let resume_session_id = (turn > 0).then(|| a.acp_session_id.clone()).flatten();
            let can_load_session = turn > 0 && a.can_load_session;
            let mem_handoff_context = if resume_session_id.is_some() && !can_load_session {
                st.transcripts
                    .get(&id)
                    .and_then(|tr| crate::transcript::build_portable_handoff(tr.entries(), turn, 16 * 1024))
            } else {
                None
            };
            let preset = a.agent.clone();
            let tup = (
                a.address.clone(),
                a.argv.clone(),
                a.cwd.clone(),
                turn,
                resume_session_id,
                can_load_session,
                a.system_prompt.clone(),
                mem_handoff_context,
                a.model.clone(),
                a.mode.clone(),
                skip_perms,
                a.config_overrides.clone(),
                a.inject_mcp,
                a.restart_env.clone(),
                preset,
            );
            st.recovering.insert(id);
            let cancel = st.register_startup_cancel(id);
            if let Some(a) = st.reg.agents.get_mut(&id) {
                a.pid = None;
                a.reason = None;
                a.restart_after_ms = 0;
            }
            self.apply_status(&mut st, id, &StatusReport::root("starting"));
            self.save(&st);
            self.changed.notify_waiters();
            (tup, cancel)
        };

        let (
            (
                address,
                argv,
                orig_cwd,
                turn,
                resume_session_id,
                can_load_session,
                system_prompt,
                fallback_handoff_context,
                model,
                mode,
                dangerously_skip_permissions,
                config_overrides,
                inject_mcp,
                restart_env,
                preset_hint,
            ),
            (startup_token, mut cancel_rx),
        ) = candidate;

        tokio::spawn(async move {
            let has_custom_env = !restart_env.is_empty();
            let base_env = crate::platform::program_env_fast().await;
            let mcp_exe = crate::client::exe_path().map(|p| p.display().to_string()).unwrap_or_else(|| "herdr2".into());
            let env = crate::api::child_env(base_env, restart_env);
            let cwd = if std::path::Path::new(&orig_cwd).is_dir() {
                orig_cwd
            } else {
                env.get("HOME").or_else(|| env.get("USERPROFILE")).cloned().unwrap_or_else(|| "/".into())
            };
            let (env, scope) = crate::api::agent_env(&self, id, &cwd, env);
            let inherit_user_mcp = self.settings().subagent_inherit_user_mcp();
            let mcp_profile = {
                let mut st = self.lock();
                let prof = st.reg.agents.get(&id).and_then(|a| {
                    if a.labels.contains_key("drove.worker") {
                        Some("drove-worker".to_string())
                    } else if !inherit_user_mcp
                        && (a.parent.is_some() || a.labels.get("pair.role").map(String::as_str) == Some("sub"))
                    {
                        Some("subagent".to_string())
                    } else {
                        None
                    }
                });
                if let Some(a) = st.reg.agents.get_mut(&id) {
                    a.scope = Some(scope);
                    a.cwd = cwd.clone();
                }
                self.save(&st);
                prof
            };
            let socket_str = self.paths.socket.display().to_string();
            let has_prior_session = resume_session_id.is_some();
            let mut spec = SpawnSpec {
                address: address.clone(),
                argv,
                env,
                cwd,
                resume_session_id,
                can_load_session,
                system_prompt,
                fallback_handoff_context,
                model,
                mode,
                dangerously_skip_permissions,
                config_overrides,
                inject_mcp,
                mcp_profile,
                mcp_exe: mcp_exe.clone(),
                socket: socket_str.clone(),
                handshake_timeout: None,
            };
            let outcome = tokio::select! {
                biased;
                _ = cancel_rx.changed() => Err((Some(*cancel_rx.borrow()), None)),
                res = async {
                    let already_resolved_file = spec.argv.first().is_some_and(|bin| {
                        let base = bin.rsplit(['/', '\\']).next().unwrap_or(bin);
                        !base.eq_ignore_ascii_case("npx")
                            && !base.eq_ignore_ascii_case("npx.cmd")
                            && (bin.contains('/') || bin.contains('\\'))
                            && std::path::Path::new(bin).is_file()
                    });
                    if !already_resolved_file {
                        self.adapters.ensure_for_launch(&self, preset_hint.as_deref(), &spec.argv, &spec.env).await;
                        if let Some((_, effective_argv)) =
                            crate::acp::presets::resolve_acp_command_in_env(preset_hint.as_deref(), &spec.argv, &spec.env)
                        {
                            spec.argv = effective_argv;
                            let mut st = self.lock();
                            if let Some(a) = st.reg.agents.get_mut(&id) {
                                a.argv = spec.argv.clone();
                            }
                        }
                    }
                    let warm_key = crate::acp::warm_pool::WarmKey::from_spec(&spec, has_custom_env);
                    if let Some(ref key) = warm_key
                        && let Some((started, warm_scope)) = self.warm_pool.claim(key, &spec).await
                    {
                        self.warm_pool.schedule_warm(&self, preset_hint.clone(), key.clone(), socket_str, mcp_exe);
                        return Ok::<_, crate::rpc::RpcError>((started, Some(warm_scope)));
                    }
                    let lazy_fb: Option<Box<dyn FnOnce() -> Option<String> + Send>> =
                        if has_prior_session && turn > 0 && spec.fallback_handoff_context.is_none() {
                            let state_dir = self.paths.state.clone();
                            let addr_fb = address.clone();
                            Some(Box::new(move || {
                                let tr = crate::transcript::load(&state_dir, &addr_fb).ok()?;
                                crate::transcript::build_portable_handoff(tr.entries(), turn, 16 * 1024)
                            }))
                        } else {
                            None
                        };
                    let argv_for_stats = spec.argv.clone();
                    let t0 = std::time::Instant::now();
                    let started = acp::spawn_session_with_fallback_loader(spec, lazy_fb).await?;
                    self.warm_pool.record_cold_spawn(&argv_for_stats, t0.elapsed());
                    if let Some(key) = warm_key {
                        self.warm_pool.schedule_warm(&self, preset_hint.clone(), key, socket_str, mcp_exe);
                    }
                    Ok((started, None))
                } => match res {
                    Ok(started) => Ok(started),
                    Err(err) => Err((None, Some(err))),
                }
            };
            match outcome {
                Ok((started, claimed_scope)) => {
                    let cleared_preset = {
                        let mut st = self.lock();
                        st.clear_startup_cancel(id, startup_token);
                        st.recovering.remove(&id);
                        if !st.reg.agents.get(&id).is_some_and(Agent::is_live)
                            || st.stopping
                            || st.killing.contains(&id)
                        {
                            started.transport.kill();
                            return;
                        }
                        if st
                            .reg
                            .agents
                            .get(&id)
                            .is_some_and(|a| a.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty()))
                        {
                            started.transport.kill();
                            if let Some(a) = st.reg.agents.get_mut(&id) {
                                if let Some(scope) = claimed_scope {
                                    a.scope = Some(scope);
                                }
                                a.pid = None;
                                a.program_started_ms = None;
                                a.reason = Some("parked".into());
                            }
                            self.apply_status(&mut st, id, &StatusReport::root("idle"));
                            self.save(&st);
                            self.changed.notify_waiters();
                            return;
                        }
                        let agent_info = started.agent_info.clone();
                        let acp_sid = started.session_id.clone();
                        let can_load = started.can_load_session;
                        let resumed_session = started.resumed_session;
                        let prompt_caps = started.prompt_capabilities;
                        let config_options = started.config_options.clone();
                        let available_commands = started.available_commands.clone();
                        let context_usage = started.context_usage;
                        let handle = acp::spawn_actor(self.clone(), id, started);
                        let pid = handle.transport.pid();
                        st.sessions.insert(id, handle);
                        self.sync_inbox(&mut st, id, false);
                        let preset = st.reg.agents.get(&id).and_then(|a| a.agent.clone());
                        if let Some(a) = st.reg.agents.get_mut(&id) {
                            if let Some(scope) = claimed_scope {
                                a.scope = Some(scope);
                            }
                            a.pid = pid;
                            a.acp_session_id = Some(acp_sid);
                            a.can_load_session = can_load;
                            a.prompt_capabilities = Some(prompt_caps);
                            a.config_options = config_options;
                            if !available_commands.is_empty() {
                                a.available_commands = available_commands;
                            }
                            if let Some(usage) = context_usage {
                                a.context_usage = Some(if resumed_session {
                                    crate::acp::proto::AcpContextUsage::merge(a.context_usage, usage)
                                } else {
                                    usage
                                });
                            }
                            acp::sync_config_to_agent(a);
                            if agent_info.is_some() {
                                a.agent_info = agent_info;
                            }
                            a.reason = None;
                            a.pending_permission = None;
                            a.program_started_ms = Some(now_ms());
                            a.reported = true;
                        }
                        self.apply_status(&mut st, id, &StatusReport::root("idle"));
                        let public =
                            serde_json::to_value(crate::agents::Public(st.reg.agents[&id].clone())).unwrap_or_default();
                        self.emit(&mut st, "restarted", id, public);
                        self.save(&st);
                        self.changed.notify_waiters();
                        preset
                    };
                    if let Some(ref preset) = cleared_preset {
                        self.drove.clear_probe_error_for_agent(preset);
                    }
                }
                Err((Some(_), _)) => {
                    let scope = {
                        let mut st = self.lock();
                        st.clear_startup_cancel(id, startup_token);
                        st.reg.agents.get(&id).and_then(|a| a.scope.clone())
                    };
                    if let Some(s) = scope {
                        self.sweep_in_background(vec![s]);
                    }
                }
                Err((None, maybe_err)) => {
                    let err_msg = maybe_err.map(|e| e.message).unwrap_or_else(|| "ACP startup failed".into());
                    let mut st = self.lock();
                    st.clear_startup_cancel(id, startup_token);
                    st.recovering.remove(&id);
                    if st.reg.agents.get(&id).is_some_and(|a| a.is_live()) {
                        let turn = st.reg.agents[&id].turn;
                        if let Some(a) = st.reg.agents.get_mut(&id) {
                            a.keep = false;
                        }
                        self.record_transcript(
                            &mut st,
                            id,
                            crate::transcript::Entry::Error { turn, message: err_msg, ts_ms: now_ms() },
                        );
                        self.record_finish(&mut st, id, Exit { code: None, signal: None }, "spawn_failed");
                        self.save(&st);
                        self.changed.notify_waiters();
                    }
                }
            }
        });
    }

    pub(crate) fn spawn_failed(&self, st: &mut crate::runtime::State, id: u32) {
        let Some(a) = st.reg.agents.get_mut(&id) else { return };
        a.pid = None;
        if st.killing.contains(&id) || !a.keep || a.reason.as_deref().is_none_or(|r| r == "spawn_pending") {
            let reason = a.reason.clone().filter(|r| r != "spawn_pending").unwrap_or_else(|| "crashed".into());
            self.record_finish(st, id, Exit { code: None, signal: None }, &reason);
        } else {
            a.schedule_restart(now_ms());
        }
        self.save(st);
        self.changed.notify_waiters();
    }

    pub(crate) fn pty_spawn_failed(&self, st: &mut crate::runtime::State, id: u32) {
        let t = st.pty_reg.terminals.get_mut(&id).expect("failed spawn");
        t.holder = None;
        t.pid = None;
        if st.pty_killing.contains(&id) || !t.keep || t.reason.as_deref().is_none_or(|r| r == "spawn_pending") {
            let reason = t.reason.clone().filter(|r| r != "spawn_pending").unwrap_or_else(|| "holder_lost".into());
            self.pty_record_finish(st, id, Exit { code: None, signal: None }, &reason);
        } else {
            t.schedule_restart(now_ms());
        }
        self.save_pty(st);
        self.changed.notify_waiters();
    }

    pub(crate) async fn recover_kept(self: Arc<Self>, startup: bool) {
        if crate::platform::host_shutdown_in_progress()
            || self.sweeps.load(Ordering::SeqCst) != 0
            || self.lock().stopping
            || self.restart.load(Ordering::SeqCst)
        {
            return;
        }

        if startup {
            let (trashed_acps, trashed_ptys) = {
                let st = self.lock();
                let acps: Vec<u32> = st
                    .reg
                    .agents
                    .iter()
                    .filter(|(_, a)| a.is_live() && a.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty()))
                    .map(|(&id, _)| id)
                    .collect();
                let ptys: Vec<u32> = st
                    .pty_reg
                    .terminals
                    .iter()
                    .filter(|(_, t)| t.is_live() && t.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty()))
                    .map(|(&id, _)| id)
                    .collect();
                (acps, ptys)
            };
            for id in trashed_acps {
                self.park_trashed_if_unused(id);
            }
            for id in trashed_ptys {
                self.park_pty(id);
            }
        }

        let max_eager_acp = self.settings().max_eager_acp_recoveries();
        let candidates: Vec<_> = {
            let mut st = self.lock();
            if st.stopping || self.restart.load(Ordering::SeqCst) {
                return;
            }
            let mut ids: Vec<(u64, u32)> = st
                .reg
                .agents
                .values()
                .filter(|a| {
                    a.is_live()
                        && a.keep
                        && a.reason.as_deref() != Some("parked")
                        && a.labels.get("herdr.trashed").is_none_or(|s| s.is_empty())
                        && !st.sessions.contains_key(&a.id())
                        && !st.recovering.contains(&a.id())
                        && (startup || a.restart_after_ms <= now_ms())
                })
                .map(|a| {
                    let act = a.status_ms.or(a.seen_ms).unwrap_or(a.created_ms);
                    (act, a.id())
                })
                .collect();
            ids.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            let mut eager_ids = Vec::new();
            let mut parked_any = false;
            for (idx, (_, id)) in ids.into_iter().enumerate() {
                if startup && idx >= max_eager_acp {
                    if let Some(a) = st.reg.agents.get_mut(&id) {
                        a.pid = None;
                        a.program_started_ms = None;
                        a.restart_after_ms = 0;
                        a.reason = Some("parked".into());
                    }
                    self.apply_status(&mut st, id, &StatusReport::root("idle"));
                    self.emit(
                        &mut st,
                        "lost",
                        id,
                        serde_json::json!({"reason": "parked", "exit_code": null, "signal": null, "finished_ms": null}),
                    );
                    parked_any = true;
                } else {
                    eager_ids.push(id);
                }
            }
            if parked_any {
                self.save(&st);
                self.changed.notify_waiters();
            }
            for &id in &eager_ids {
                st.recovering.insert(id);
                if let Some(a) = st.reg.agents.get_mut(&id) {
                    a.pid = None;
                }
            }
            let mut retired_missing_ws: Vec<(u32, String, String)> = Vec::new();
            let mut active_candidates = Vec::new();
            for id in eager_ids {
                let Some(a) = st.reg.agents.get(&id) else { continue };
                if let Some(missing_path) = missing_unrecoverable_workspace_path(a) {
                    retired_missing_ws.push((id, a.address.clone(), missing_path));
                    continue;
                }
                let skip_perms = a.permission_mode == PermissionMode::ApproveAll
                    || a.mode.as_deref().is_some_and(crate::permissions::is_bypass_mode_id);
                let fallback_handoff_context = if a.acp_session_id.is_some() && a.turn > 0 {
                    let loaded;
                    let entries = if let Some(tr) = st.transcripts.get(&id) {
                        Some(tr.entries())
                    } else {
                        loaded = crate::transcript::load(&self.paths.state, &a.address).ok();
                        loaded.as_ref().map(|tr| tr.entries())
                    };
                    entries.and_then(|es| crate::transcript::build_portable_handoff(es, a.turn, 16 * 1024))
                } else {
                    None
                };
                active_candidates.push((
                    id,
                    a.address.clone(),
                    a.argv.clone(),
                    a.cwd.clone(),
                    a.acp_session_id.clone(),
                    a.can_load_session,
                    a.system_prompt.clone(),
                    fallback_handoff_context,
                    a.model.clone(),
                    a.mode.clone(),
                    skip_perms,
                    a.config_overrides.clone(),
                    a.inject_mcp,
                    a.restart_env.clone(),
                ));
            }
            for (id, address, missing_path) in retired_missing_ws {
                let _ = writeln!(
                    io::stderr(),
                    "core: kept agent {} retired (missing workspace/sandbox path: {})",
                    address,
                    missing_path
                );
                st.recovering.remove(&id);
                if let Some(a) = st.reg.agents.get_mut(&id) {
                    a.keep = false;
                }
                self.record_finish(&mut st, id, Exit { code: None, signal: None }, "workspace_removed");
                self.save(&st);
                self.changed.notify_waiters();
            }
            active_candidates
        };

        if !candidates.is_empty() {
            let base_env = crate::platform::program_env().await;
            let mcp_exe = crate::client::exe_path().map(|p| p.display().to_string()).unwrap_or_else(|| "herdr2".into());

            for (
                id,
                address,
                argv,
                orig_cwd,
                resume_session_id,
                can_load_session,
                system_prompt,
                fallback_handoff_context,
                model,
                mode,
                dangerously_skip_permissions,
                config_overrides,
                inject_mcp,
                restart_env,
            ) in candidates
            {
                let core = Arc::clone(&self);
                let base_env = base_env.clone();
                let mcp_exe = mcp_exe.clone();
                let sem = acp_recovery_semaphore(&argv);
                tokio::spawn(async move {
                    let Ok(_permit) = sem.acquire_owned().await else {
                        core.lock().recovering.remove(&id);
                        return;
                    };
                    if core.lock().stopping || core.restart.load(Ordering::SeqCst) {
                        core.lock().recovering.remove(&id);
                        return;
                    }

                    let env = crate::api::child_env(base_env, restart_env);
                    let cwd = if std::path::Path::new(&orig_cwd).is_dir() {
                        orig_cwd
                    } else {
                        env.get("HOME").or_else(|| env.get("USERPROFILE")).cloned().unwrap_or_else(|| "/".into())
                    };
                    let (env, scope) = crate::api::agent_env(&core, id, &cwd, env);
                    let inherit_user_mcp = core.settings().subagent_inherit_user_mcp();
                    let mcp_profile = {
                        let mut st = core.lock();
                        let prof = st.reg.agents.get(&id).and_then(|a| {
                            if a.labels.contains_key("drove.worker") {
                                Some("drove-worker".to_string())
                            } else if !inherit_user_mcp
                                && (a.parent.is_some() || a.labels.get("pair.role").map(String::as_str) == Some("sub"))
                            {
                                Some("subagent".to_string())
                            } else {
                                None
                            }
                        });
                        if let Some(a) = st.reg.agents.get_mut(&id) {
                            a.scope = Some(scope);
                            a.cwd = cwd.clone();
                        }
                        core.save(&st);
                        prof
                    };

                    let spec = SpawnSpec {
                        address: address.clone(),
                        argv,
                        env,
                        cwd,
                        resume_session_id,
                        can_load_session,
                        system_prompt,
                        fallback_handoff_context,
                        model,
                        mode,
                        dangerously_skip_permissions,
                        config_overrides,
                        inject_mcp,
                        mcp_profile,
                        mcp_exe,
                        socket: core.paths.socket.display().to_string(),
                        handshake_timeout: None,
                    };

                    match acp::spawn_session(spec).await {
                        Ok(started) => {
                            let cleared_preset = {
                                let mut st = core.lock();
                                st.recovering.remove(&id);
                                if !st.reg.agents.get(&id).is_some_and(Agent::is_live)
                                    || st.stopping
                                    || st.killing.contains(&id)
                                {
                                    started.transport.kill();
                                    return;
                                }
                                let agent_info = started.agent_info.clone();
                                let acp_sid = started.session_id.clone();
                                let can_load = started.can_load_session;
                                let resumed_session = started.resumed_session;
                                let prompt_caps = started.prompt_capabilities;
                                let config_options = started.config_options.clone();
                                let available_commands = started.available_commands.clone();
                                let context_usage = started.context_usage;
                                let handle = acp::spawn_actor(core.clone(), id, started);
                                let pid = handle.transport.pid();
                                st.sessions.insert(id, handle);
                                let preset = st.reg.agents.get(&id).and_then(|a| a.agent.clone());
                                if let Some(a) = st.reg.agents.get_mut(&id) {
                                    a.pid = pid;
                                    a.acp_session_id = Some(acp_sid);
                                    a.can_load_session = can_load;
                                    a.prompt_capabilities = Some(prompt_caps);
                                    a.config_options = config_options;
                                    if !available_commands.is_empty() {
                                        a.available_commands = available_commands;
                                    }
                                    if let Some(usage) = context_usage {
                                        a.context_usage = Some(if resumed_session {
                                            crate::acp::proto::AcpContextUsage::merge(a.context_usage, usage)
                                        } else {
                                            usage
                                        });
                                    }
                                    acp::sync_config_to_agent(a);
                                    if agent_info.is_some() {
                                        a.agent_info = agent_info;
                                    }
                                    a.reason = None;
                                    a.pending_permission = None;
                                    a.program_started_ms = Some(now_ms());
                                    a.reported = true;
                                }
                                core.apply_status(&mut st, id, &StatusReport::root("idle"));
                                let public = serde_json::to_value(crate::agents::Public(st.reg.agents[&id].clone()))
                                    .unwrap_or_default();
                                core.emit(&mut st, "restarted", id, public);
                                core.save(&st);
                                core.changed.notify_waiters();
                                preset
                            };
                            if let Some(ref preset) = cleared_preset {
                                core.drove.clear_probe_error_for_agent(preset);
                            }
                        }
                        Err(err) => {
                            let _ =
                                writeln!(io::stderr(), "core: kept agent {} restart failed: {}", address, err.message);
                            let mut st = core.lock();
                            st.recovering.remove(&id);
                            if is_permanent_missing_path_error(&err.message)
                                && let Some(a) = st.reg.agents.get_mut(&id)
                            {
                                a.keep = false;
                                a.reason = Some("workspace_removed".into());
                            }
                            core.spawn_failed(&mut st, id);
                        }
                    }
                });
            }
        }
        self.recover_kept_pty(startup).await;
    }

    pub(crate) async fn recover_kept_pty(self: Arc<Self>, startup: bool) {
        let pending = self.lock().pty_reg.terminals.values().any(|t| {
            t.is_live()
                && t.keep
                && t.holder.is_none()
                && t.reason.as_deref() != Some("parked")
                && t.labels.get("herdr.trashed").is_none_or(|s| s.is_empty())
        });
        if !pending || crate::platform::host_shutdown_in_progress() {
            return;
        }
        if self.sweeps.load(Ordering::SeqCst) != 0 || self.lock().stopping || self.restart.load(Ordering::SeqCst) {
            return;
        }
        if let Err(e) = self.ensure_holder().await {
            let _ = writeln!(io::stderr(), "core: kept terminals waiting for a holder: {e}");
            return;
        }
        let (shell, restore_screen, restore_cli_sessions, max_eager_cli, resume_cfg) =
            match crate::config::load(&self.paths.config).and_then(|settings| {
                settings.shell().map(|shell| {
                    (
                        shell,
                        settings.restore_screen.unwrap_or(false),
                        settings.restore_cli_sessions(),
                        settings.max_eager_cli_recoveries(),
                        settings.resume,
                    )
                })
            }) {
                Ok(settings) => settings,
                Err(e) => {
                    let _ = writeln!(io::stderr(), "core: kept terminals waiting for a shell: {}", e.message);
                    return;
                }
            };
        let base_env = crate::platform::program_env().await;

        struct PendingPty {
            id: u32,
            cwd: String,
            saved_cli: Option<SavedCliResume>,
        }

        let work: Vec<PendingPty> = {
            let mut st = self.lock();
            if st.stopping
                || self.restart.load(Ordering::SeqCst)
                || self.sweeps.load(Ordering::SeqCst) != 0
                || crate::platform::host_shutdown_in_progress()
            {
                return;
            }
            let ids: Vec<u32> = st
                .pty_reg
                .terminals
                .values()
                .filter(|t| {
                    t.is_live()
                        && t.keep
                        && t.holder.is_none()
                        && t.reason.as_deref() != Some("parked")
                        && t.labels.get("herdr.trashed").is_none_or(|s| s.is_empty())
                        && !st.pty_respawning.contains(&t.id())
                        && (startup || t.restart_after_ms <= now_ms())
                })
                .map(Terminal::id)
                .collect();
            let mut candidates: Vec<(u64, PendingPty)> = Vec::with_capacity(ids.len());
            for id in ids {
                let Some(t) = st.pty_reg.terminals.get(&id).cloned() else { continue };
                let activity_ms = t.status_ms.or(t.seen_ms).unwrap_or(t.created_ms);
                let cwd = t
                    .last_cwd
                    .as_ref()
                    .filter(|p| std::path::Path::new(p).is_dir())
                    .or_else(|| std::path::Path::new(&t.cwd).is_dir().then_some(&t.cwd))
                    .cloned()
                    .unwrap_or_else(|| {
                        base_env
                            .get("HOME")
                            .or_else(|| base_env.get("USERPROFILE"))
                            .cloned()
                            .unwrap_or_else(|| "/".into())
                    });
                let mut saved_cli = if restore_cli_sessions { t.saved_cli.clone() } else { None };
                if restore_cli_sessions && saved_cli.is_none() {
                    // Backfill from checkpoints/argv if `saved_cli` was absent in an older state file.
                    let tc = self.target_checkpoints(&mut st, &t.address);
                    if let Some(extracted) = crate::pty_adapters::extract_saved_cli_from_argv(
                        &t.argv,
                        None,
                        tc.cli_session_id,
                        tc.cli_transcript_path,
                    ) {
                        saved_cli = Some(extracted);
                    }
                } else if let Some(ref mut sc) = saved_cli
                    && (sc.session_id.is_none() || sc.transcript_path.is_none())
                {
                    let tc = self.target_checkpoints(&mut st, &t.address);
                    if sc.session_id.is_none() {
                        sc.session_id = tc.cli_session_id;
                    }
                    if sc.transcript_path.is_none() {
                        sc.transcript_path = tc.cli_transcript_path;
                    }
                }
                if let Some(ref sc) = saved_cli
                    && !crate::resume::is_cli_kind_allowed(&resume_cfg, &sc.kind, &cwd)
                {
                    saved_cli = None;
                }
                candidates.push((activity_ms, PendingPty { id, cwd, saved_cli }));
            }
            candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.id.cmp(&a.1.id)));
            let mut items = Vec::with_capacity(candidates.len());
            let mut eager_cli_count = 0usize;
            let mut parked_any = false;
            for (_, item) in candidates {
                if startup && item.saved_cli.is_some() {
                    if eager_cli_count >= max_eager_cli {
                        let id = item.id;
                        let mut parked_argv = serde_json::Value::Null;
                        let parked_cwd = item.cwd.clone();
                        if let Some(t) = st.pty_reg.terminals.get_mut(&id) {
                            t.saved_cli = item.saved_cli;
                            if let Some(ref sc) = t.saved_cli
                                && let Some(wrapped) = crate::pty_adapters::parked_cli_argv(&t.argv, sc)
                            {
                                t.argv = wrapped;
                            }
                            t.cwd = item.cwd;
                            t.pid = None;
                            t.holder = None;
                            t.program_started_ms = None;
                            t.restart_after_ms = 0;
                            t.reason = Some("parked".into());
                            parked_argv = serde_json::json!(t.argv);
                        }
                        self.emit_pty(
                            &mut st,
                            "lost",
                            id,
                            serde_json::json!({
                                "reason": "parked",
                                "exit_code": null,
                                "signal": null,
                                "finished_ms": null,
                                "argv": parked_argv,
                                "cwd": parked_cwd,
                            }),
                        );
                        parked_any = true;
                        continue;
                    }
                    eager_cli_count += 1;
                }
                st.pty_respawning.insert(item.id);
                items.push(item);
            }
            if parked_any {
                self.save_pty(&st);
                self.changed.notify_waiters();
            }
            items
        };

        if work.is_empty() {
            return;
        }

        let hooks_dir = self.hooks_dir();
        let h2_exe = crate::pty_adapters::h2_exe_string();
        let shell_for_plan = shell.clone();
        let planned: Vec<(u32, String, Option<crate::pty_adapters::RecoveredCliPlan>)> =
            tokio::task::spawn_blocking(move || {
                work.into_iter()
                    .map(|item| {
                        let plan = item.saved_cli.as_ref().and_then(|sc| {
                            crate::pty_adapters::build_recovery_argv(
                                sc,
                                &item.cwd,
                                &shell_for_plan,
                                &hooks_dir,
                                &h2_exe,
                            )
                        });
                        (item.id, item.cwd, plan)
                    })
                    .collect()
            })
            .await
            .unwrap_or_default();

        let mut st = self.lock();
        if st.stopping
            || self.restart.load(Ordering::SeqCst)
            || self.sweeps.load(Ordering::SeqCst) != 0
            || crate::platform::host_shutdown_in_progress()
        {
            for (id, _, _) in &planned {
                st.pty_respawning.remove(id);
            }
            return;
        }

        for (id, cwd, cli_plan) in planned {
            st.pty_respawning.remove(&id);
            let Some(holder) = st.current() else { break };
            let instance = holder.instance.clone();
            let Some(t) = st.pty_reg.terminals.get_mut(&id).filter(|t| t.is_live() && t.holder.is_none()) else {
                continue;
            };
            let env = crate::api::pty_child_env(base_env.clone(), t.restart_env.clone());
            let (mut env, scope, osc7577_token) = crate::api::terminal_env(&self, id, &cwd, env);
            let addr = t.address.clone();
            t.scope = Some(scope);
            t.osc7577_token = Some(osc7577_token);
            t.holder = Some(instance);
            t.cwd = cwd.clone();
            t.template = None;
            t.reported = false;
            t.working_since = None;
            t.work_ms = None;
            t.status_ms = None;
            t.full_screen = false;
            t.win32_input = false;
            t.printed = 0;
            t.screen = "exact".into();
            t.submit = None;
            t.stop = None;
            t.paste_gap_ms = None;

            let is_cli_recovery = cli_plan.is_some();
            if let Some(plan) = cli_plan {
                t.argv = plan.argv;
                let kind_str =
                    t.saved_cli.as_ref().map(|s| s.kind.clone()).unwrap_or_else(|| {
                        crate::pty_adapters::PtyCliKind::detect(&plan.cli_argv).as_str().to_string()
                    });
                let prev_tp = t.saved_cli.as_ref().and_then(|s| s.transcript_path.clone());
                t.saved_cli = Some(SavedCliResume {
                    kind: kind_str.clone(),
                    session_id: plan.session_id.clone(),
                    transcript_path: if plan.resumed_existing { prev_tp } else { None },
                    cli_argv: plan.cli_argv,
                    wrapper_shell: Some(plan.wrapper_shell),
                });
                if !plan.resumed_existing {
                    t.turn = 0;
                    t.total_work_ms = 0;
                    t.semantic_title = None;
                    t.micro_summary = None;
                    t.title.clear();
                }
                if cfg!(windows) {
                    crate::api::prepare_windows_pty_env(&t.argv, &mut env);
                }
                let spawn = proto::Spawn { argv: t.argv.clone(), env, cwd, cols: t.cols, rows: t.rows };
                let identity = t.identity.clone();
                let _ = std::fs::remove_file(self.snapshot_path(id));
                let mut screen = ghostty_vt::Terminal::new(spawn.cols, spawn.rows, self.history_bytes());
                screen.set_xtversion(&identity);
                st.screens.insert(id, screen);
                let mut tc = self.target_checkpoints(&mut st, &addr);
                tc.cli_kind = Some(kind_str);
                tc.cli_fg_pid = None;
                if let Some(sid) = plan.session_id {
                    tc.cli_session_id = Some(sid);
                } else if !plan.resumed_existing {
                    tc.cli_session_id = None;
                }
                if !plan.resumed_existing {
                    tc.cli_transcript_path = None;
                }
                self.save_target_checkpoints(&mut st, tc);
                self.save_pty(&st);
                if let Some(link) = st.link(id) {
                    link.send(&proto::json_frame(proto::SPAWN, id, &spawn));
                }
            } else {
                let (spawn_cwd, has_prog) =
                    crate::resume::prepare_fallback_spawn(t, &resume_cfg, cwd, &shell, &mut env);
                t.turn = 0;
                t.total_work_ms = 0;
                t.semantic_title = None;
                t.micro_summary = None;
                t.title.clear();
                if cfg!(windows) {
                    crate::api::prepare_windows_pty_env(&t.argv, &mut env);
                }
                let spawn = proto::Spawn { argv: t.argv.clone(), env, cwd: spawn_cwd, cols: t.cols, rows: t.rows };
                let identity = t.identity.clone();
                let replay_screen = restore_screen && !is_cli_recovery && !has_prog;
                if !replay_screen {
                    let _ = std::fs::remove_file(self.snapshot_path(id));
                }
                let mut screen = st.screens.remove(&id).filter(|_| replay_screen).unwrap_or_else(|| {
                    let mut screen = ghostty_vt::Terminal::new(spawn.cols, spawn.rows, self.history_bytes());
                    if replay_screen && let Some(old) = self.take_saved_screen(id) {
                        screen.write(&old.replay());
                        screen.write(RESTORED);
                        if cfg!(windows) {
                            screen.write(&b"\n".repeat(spawn.rows as usize));
                            screen.write(b"\x1b[H");
                        }
                    }
                    screen
                });
                screen.set_xtversion(&identity);
                st.screens.insert(id, screen);
                self.save_pty(&st);
                if let Some(link) = st.link(id) {
                    link.send(&proto::json_frame(proto::SPAWN, id, &spawn));
                }
            }
        }
    }
}

mod idle;

#[cfg(test)]
mod tests;
