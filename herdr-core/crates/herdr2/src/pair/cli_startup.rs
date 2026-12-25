//! Startup and readiness checks for CLI workers and reviewers.
use super::*;

pub(super) enum CliReadyOutcome {
    Ready,
    StartupDialog(String),
    Failed(String),
}

/// Bounded outcome of the eager-bind CLI startup probe. Unlike a dispatch wait, a slow CLI
/// reports `Starting` so bind can return a live worker immediately and keep monitoring it.
pub(super) enum CliBindOutcome {
    Ready,
    StartupDialog,
    Failed(String),
    Starting(String),
}

enum CliProbeOutcome {
    Ready,
    StartupDialog(String),
    Failed(String),
    Pending,
}

pub(super) const CLI_STARTUP_DIALOG_MESSAGE: &str = "CLI worker is waiting for interactive startup confirmation (folder trust, login, permission, or onboarding). Open the worker terminal and resolve the prompt so the worker becomes ready.";

pub(super) fn cli_bind_ready_timeout() -> Duration {
    let ms = std::env::var("H2_PAIR_BIND_READY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    Duration::from_millis(ms.max(400))
}

pub(super) fn infer_cli_use_quiet(core: &Core, sub_tid: u32, custom_argv: bool) -> bool {
    let st = core.lock();
    let Some(t) = st.pty_reg.terminals.get(&sub_tid) else {
        return custom_argv;
    };
    let cli_kind = crate::pty_adapters::PtyCliKind::detect(&t.argv);
    !matches!(
        cli_kind,
        crate::pty_adapters::PtyCliKind::Claude
            | crate::pty_adapters::PtyCliKind::Codebuddy
            | crate::pty_adapters::PtyCliKind::Codex
            | crate::pty_adapters::PtyCliKind::Agy
    ) || custom_argv
}

pub(super) fn visible_cli_screen_tail(st: &crate::runtime::State, sub_tid: u32, max_lines: usize) -> String {
    let Some(screen) = st.screens.get(&sub_tid) else {
        return String::new();
    };
    let text = crate::stitch::text(&screen.screen_rows());
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// Infers approve/cancel key tokens for interactive CLI startup dialogs (e.g. Claude Code's
/// folder trust check where `❯ No, exit` is focused above `Yes, I trust this folder`).
pub(super) fn infer_startup_dialog_keys(visible_tail: &str) -> (Option<String>, Option<String>) {
    // Qoder presents a numbered prompt. Only advertise Enter for the complete
    // dialog with the affirmative row focused. The caller still waits for approval.
    if visible_tail.lines().any(|l| l.trim() == "Do you trust the files in this folder?") {
        let mut rows = visible_tail.lines().map(str::trim).filter(|l| !l.is_empty());
        if rows.any(|l| l == "❯ 1. Trust folder") && rows.next() == Some("2. Don't trust and exit") {
            return (Some("enter".into()), Some("esc".into()));
        }
    }
    let mut selected_no = false;
    let mut selected_yes = false;
    let mut has_yes_option = false;
    for line in visible_tail.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        let is_selected = trimmed.starts_with('❯') || trimmed.starts_with('>');
        let is_no = lower.contains("no, exit");
        let is_yes = lower.contains("yes, i trust this folder")
            || lower.contains("yes, i accept")
            || lower.contains("yes, proceed");
        if is_yes {
            has_yes_option = true;
        }
        if is_selected && is_no {
            selected_no = true;
        } else if is_selected && is_yes {
            selected_yes = true;
        }
    }
    if selected_no && has_yes_option {
        (Some("down,enter".into()), Some("esc".into()))
    } else if selected_yes {
        (Some("enter".into()), Some("esc".into()))
    } else {
        (None, Some("esc".into()))
    }
}

/// Waits until a CLI sub-agent PTY is genuinely ready to accept a dispatch prompt.
/// If an interactive startup confirmation dialog (such as Claude Code's folder trust check)
/// settles on screen, immediately surfaces [`CliReadyOutcome::StartupDialog`] instead of
/// sending Enter into `No, exit` or hanging silently for minutes.
pub(super) async fn wait_for_cli_dispatch_ready(core: &Arc<Core>, sub_tid: u32, use_quiet: bool) -> CliReadyOutcome {
    match probe_cli_ready_until(core, sub_tid, use_quiet, crate::templates::ready_timeout()).await {
        CliProbeOutcome::Ready => CliReadyOutcome::Ready,
        CliProbeOutcome::StartupDialog(tail) => CliReadyOutcome::StartupDialog(tail),
        CliProbeOutcome::Failed(reason) => CliReadyOutcome::Failed(reason),
        CliProbeOutcome::Pending => CliReadyOutcome::Failed(format!(
            "CLI sub-agent {} did not become ready for initial dispatch; check `h2 read {}`",
            crate::terminals::address(sub_tid),
            crate::terminals::address(sub_tid)
        )),
    }
}

/// Bounded probe used by eager bind: settles ready/dialog/exited quickly or reports that the
/// CLI is still starting so the worker stays visible as `starting`.
pub(super) async fn probe_cli_bind_ready(core: &Arc<Core>, sub_tid: u32, use_quiet: bool) -> CliBindOutcome {
    match probe_cli_ready_until(core, sub_tid, use_quiet, cli_bind_ready_timeout()).await {
        CliProbeOutcome::Ready => CliBindOutcome::Ready,
        CliProbeOutcome::StartupDialog(_) => CliBindOutcome::StartupDialog,
        CliProbeOutcome::Failed(reason) => CliBindOutcome::Failed(reason),
        CliProbeOutcome::Pending => CliBindOutcome::Starting(format!(
            "CLI worker {} is still starting; check the worker terminal if it does not become ready.",
            crate::terminals::address(sub_tid)
        )),
    }
}

async fn probe_cli_ready_until(core: &Arc<Core>, sub_tid: u32, use_quiet: bool, timeout: Duration) -> CliProbeOutcome {
    let started = Instant::now();
    let deadline = started + timeout;
    let mut stable_frame: Option<(String, Instant)> = None;
    let mut dialog_first_seen: Option<Instant> = None;

    loop {
        let (is_live, is_reported, last_out, tail, exit_code) = {
            let st = core.lock();
            let t = st.pty_reg.terminals.get(&sub_tid);
            let live = t.is_some_and(|t| t.is_live());
            let tail = if live {
                visible_cli_screen_tail(&st, sub_tid, 24)
            } else {
                core.screen_text(&st, sub_tid).unwrap_or_default()
            };
            (
                live,
                t.is_some_and(|t| t.reported),
                st.last_output.get(&sub_tid).copied(),
                tail,
                t.and_then(|t| t.exit_code),
            )
        };

        if !is_live {
            let excerpt = crate::ai::strip_tui_chrome_fallback(&tail, 6);
            let detail = if excerpt.trim().is_empty() {
                format!(
                    "CLI sub-agent {} exited before becoming ready (exit_code={:?})",
                    crate::terminals::address(sub_tid),
                    exit_code
                )
            } else {
                format!(
                    "CLI sub-agent {} exited before becoming ready (exit_code={:?}): {}",
                    crate::terminals::address(sub_tid),
                    exit_code,
                    excerpt.trim()
                )
            };
            return CliProbeOutcome::Failed(detail);
        }

        if crate::templates::is_pty_startup_dialog(&tail) {
            stable_frame = None;
            let first = *dialog_first_seen.get_or_insert_with(Instant::now);
            if first.elapsed() >= Duration::from_millis(350) {
                return CliProbeOutcome::StartupDialog(tail);
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
            continue;
        } else {
            dialog_first_seen = None;
        }

        let output_quiet = last_out.is_some_and(|t| t.elapsed() >= crate::pty_input::OUTPUT_SETTLE);
        let stable_input =
            crate::pty_input::qoder_input_stable(&tail, &mut stable_frame, crate::pty_input::OUTPUT_SETTLE);
        let ready = if is_reported {
            last_out.is_none() || output_quiet
        } else if use_quiet {
            output_quiet
        } else {
            output_quiet && crate::templates::is_cli_prompt_ready(&tail)
        };
        if ready || stable_input {
            return CliProbeOutcome::Ready;
        }

        if Instant::now() >= deadline {
            return CliProbeOutcome::Pending;
        }

        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

impl PairRuntime {
    pub(crate) fn resolve_startup(&self, request: &str, approved: bool) {
        if let Some(sender) = self.startup_prompts.lock().unwrap_or_else(|p| p.into_inner()).remove(request) {
            let _ = sender.send(approved);
        }
    }

    pub(super) async fn await_startup(
        &self,
        core: &Arc<Core>,
        tid: u32,
        request: &str,
        mut decision: tokio::sync::oneshot::Receiver<bool>,
        use_quiet: bool,
    ) -> Result<(), String> {
        let deadline = Instant::now() + crate::templates::startup_dialog_timeout();
        let approved = loop {
            tokio::select! {
                result = &mut decision => break result.unwrap_or(false),
                _ = tokio::time::sleep(Duration::from_millis(250)) => {
                    if Instant::now() >= deadline || !core.lock().pty_reg.terminals.get(&tid).is_some_and(|t| t.is_live()) {
                        break false;
                    }
                }
            }
        };
        self.resolve_startup(request, false);
        if !approved {
            if let Some(t) = core.lock().pty_reg.terminals.get_mut(&tid)
                && t.pending_permission.as_ref().is_some_and(|p| p.request_id == request)
            {
                t.pending_permission = None;
                t.pending_perm_keys = None;
                t.pending_perm_fingerprint = None;
            }
            return Err("CLI startup confirmation denied, expired or disconnected".into());
        }
        match wait_for_cli_dispatch_ready(core, tid, use_quiet).await {
            CliReadyOutcome::Ready => Ok(()),
            CliReadyOutcome::Failed(reason) => Err(reason),
            CliReadyOutcome::StartupDialog(_) => Err("CLI still requires confirmation; inspect the terminal".into()),
        }
    }

    /// Persists the bounded eager-bind startup probe result. Returns the committed binding
    /// snapshot when `Ready`/`AwaitingUser`/`Starting`; `Failed` records an actionable error.
    pub(super) fn record_cli_bind_probe(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        sub_addr: &str,
        bound_ms: u64,
        outcome: &CliBindOutcome,
    ) -> Result<PairBinding, RpcError> {
        let status = match outcome {
            CliBindOutcome::Ready => PairStatus::Ready,
            CliBindOutcome::StartupDialog => PairStatus::AwaitingUser,
            CliBindOutcome::Starting(_) => PairStatus::Starting,
            CliBindOutcome::Failed(reason) => {
                let err = RpcError::new(
                    "spawn_failed",
                    reason.clone(),
                    "resolve the CLI startup error shown in the worker terminal, then retry `h2 pair bind`",
                );
                self.record_bind_failure(core, main_addr, &err, true, false);
                return Err(err);
            }
        };
        let startup_message = match outcome {
            CliBindOutcome::StartupDialog => Some(CLI_STARTUP_DIALOG_MESSAGE.to_string()),
            CliBindOutcome::Starting(msg) => Some(msg.clone()),
            _ => None,
        };
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(b) = inner.state.bindings.get_mut(main_addr).filter(|b| b.bound_ms == bound_ms) else {
            return Err(RpcError::invalid_params("binding closed while starting its worker"));
        };
        b.sub_addr = Some(sub_addr.to_string());
        b.status = status;
        b.startup_message = startup_message;
        b.last_error = None;
        b.updated_ms = crate::runtime::now_ms();
        let snap = b.clone();
        self.persist_state_locked(&inner.state);
        drop(inner);
        sync_main_labels(core, main_addr, Some(&snap));
        self.notify_change(core);
        Ok(snap)
    }

    /// Watches a CLI worker that was still `starting` at bind time and updates the binding to
    /// ready / awaiting-user / error. Never changes a newer binding or replaced worker.
    pub(super) fn spawn_cli_startup_monitor(
        &self,
        core: &Arc<Core>,
        main_addr: String,
        sub_addr: String,
        use_quiet: bool,
        binding_epoch: u64,
        bound_ms: u64,
    ) {
        let Some(TargetKey::Terminal(sub_tid)) = parse_sub_target(&sub_addr) else { return };
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let core_bg = core.clone();
        handle.spawn(async move {
            let outcome = wait_for_cli_dispatch_ready(&core_bg, sub_tid, use_quiet).await;
            let pair = core_bg.pair.clone();
            let custom_argv = {
                let inner = pair.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner
                    .state
                    .bindings
                    .get(&main_addr)
                    .filter(|b| b.bound_ms == bound_ms && b.binding_epoch == binding_epoch)
                    .map(|b| !b.spec.argv.is_empty())
                    .unwrap_or(false)
            };
            let target = parse_sub_target(&sub_addr);
            let live = target.is_some_and(|tk| is_sub_target_live(&core_bg.lock(), tk, custom_argv));
            let (status, startup_message, last_error) = match outcome {
                CliReadyOutcome::Ready => (PairStatus::Ready, None, None),
                CliReadyOutcome::StartupDialog(_) => {
                    (PairStatus::AwaitingUser, Some(CLI_STARTUP_DIALOG_MESSAGE.to_string()), None)
                }
                CliReadyOutcome::Failed(reason) => (PairStatus::Error, None, Some(reason)),
            };
            let mut inner = pair.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(b) = inner.state.bindings.get_mut(&main_addr).filter(|b| {
                b.bound_ms == bound_ms
                    && b.binding_epoch == binding_epoch
                    && b.sub_addr.as_deref() == Some(sub_addr.as_str())
                    && b.status == PairStatus::Starting
            }) else {
                return;
            };
            b.status = status;
            b.startup_message = startup_message;
            b.last_error = last_error;
            if status == PairStatus::Error && !live {
                b.sub_addr = None;
            }
            b.updated_ms = crate::runtime::now_ms();
            let snap = b.clone();
            pair.persist_state_locked(&inner.state);
            drop(inner);
            sync_main_labels(&core_bg, &main_addr, Some(&snap));
            pair.notify_change(&core_bg);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qoder_startup_requires_the_focused_trust_choice_and_both_rows() {
        let prompt =
            "Do you trust the files in this folder?\n /tmp/project\n  ❯ 1. Trust folder\n    2. Don't trust and exit";
        assert_eq!(infer_startup_dialog_keys(prompt), (Some("enter".into()), Some("esc".into())));
        for other in [
            prompt.replace("❯ 1.", "1.").replace("2.", "❯ 2."),
            prompt.replace("Don't trust and exit", "Other"),
            prompt.replace("❯ ", ""),
            prompt.replace("Do you trust the files in this folder?", "Example"),
            prompt.replace("Trust folder", "Trust folder and run code"),
        ] {
            assert_eq!(infer_startup_dialog_keys(&other).0, None, "{other}");
        }
    }

    fn cli_core(label: &str) -> (std::path::PathBuf, Arc<Core>, u32, u32) {
        let root = crate::test_tmp().join(format!("h2-pair-cli-{label}-{}", crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.clone(),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
        let (main_id, sub_id) = {
            let mut st = core.lock();
            let main_id = st
                .pty_reg
                .create(
                    crate::terminals::NewTerminal {
                        argv: vec!["claude".into()],
                        cwd: root.to_string_lossy().into(),
                        cols: 80,
                        rows: 24,
                        ..Default::default()
                    },
                    1,
                )
                .unwrap();
            let sub_id = st
                .pty_reg
                .create(
                    crate::terminals::NewTerminal {
                        argv: vec!["claude".into()],
                        cwd: root.to_string_lossy().into(),
                        cols: 80,
                        rows: 24,
                        parent: Some(crate::terminals::address(main_id)),
                        labels: BTreeMap::from([
                            ("pair.role".into(), "sub".into()),
                            ("pair.main".into(), crate::terminals::address(main_id)),
                        ]),
                        ..Default::default()
                    },
                    2,
                )
                .unwrap();
            st.screens.insert(sub_id, ghostty_vt::Terminal::new(80, 24, 1 << 20));
            (main_id, sub_id)
        };
        (root, core, main_id, sub_id)
    }

    fn insert_starting_binding(core: &Arc<Core>, main: &str, cwd: &str) -> PairBinding {
        let binding: PairBinding = serde_json::from_value(serde_json::json!({
            "mainAddr": main,
            "cwd": cwd,
            "spec": { "agent": "claude", "kind": "cli" },
            "status": "starting",
            "boundMs": 10,
            "updatedMs": 10
        }))
        .unwrap();
        let mut inner = core.pair.inner.lock().unwrap();
        inner.state.bindings.insert(main.to_string(), binding.clone());
        binding
    }

    #[tokio::test]
    async fn cli_startup_probe_reports_trust_dialog_ready_and_early_exit() {
        let (root, core, _main_id, sub_id) = cli_core("probe");
        {
            let mut st = core.lock();
            st.screens.get_mut(&sub_id).unwrap().write(
                b"Do you trust the files in this folder?\n /tmp/project\n  \xe2\x9d\xaf 1. Trust folder\n    2. Don't trust and exit",
            );
        }
        let outcome = probe_cli_bind_ready(&core, sub_id, true).await;
        assert!(matches!(outcome, CliBindOutcome::StartupDialog), "expected startup dialog state");

        {
            let mut st = core.lock();
            let mut screen = ghostty_vt::Terminal::new(80, 24, 1 << 20);
            screen.write(b"? for shortcuts\n");
            st.screens.insert(sub_id, screen);
            if let Some(t) = st.pty_reg.terminals.get_mut(&sub_id) {
                t.reported = true;
            }
            st.last_output.insert(sub_id, Instant::now() - Duration::from_secs(2));
        }
        let outcome = probe_cli_bind_ready(&core, sub_id, true).await;
        assert!(matches!(outcome, CliBindOutcome::Ready), "ready prompt must report Ready");

        {
            let mut st = core.lock();
            let mut screen = ghostty_vt::Terminal::new(80, 24, 1 << 20);
            screen.write(b"fatal: invalid API key\n");
            st.screens.insert(sub_id, screen);
            let t = st.pty_reg.terminals.get_mut(&sub_id).unwrap();
            t.state = "dead".into();
            t.exit_code = Some(2);
        }
        let outcome = probe_cli_bind_ready(&core, sub_id, true).await;
        match outcome {
            CliBindOutcome::Failed(reason) => {
                assert!(reason.contains("exited before becoming ready"), "{reason}");
                assert!(reason.contains("invalid API key"), "{reason}");
            }
            _ => panic!("dead CLI must report a startup failure"),
        }
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn cli_bind_probe_records_starting_awaiting_user_ready_and_error_states() {
        let (root, core, main_id, sub_id) = cli_core("states");
        let main_addr = crate::terminals::address(main_id);
        let sub_addr = crate::terminals::address(sub_id);
        let binding = insert_starting_binding(&core, &main_addr, &root.to_string_lossy());

        let starting = core
            .pair
            .record_cli_bind_probe(
                &core,
                &main_addr,
                &sub_addr,
                binding.bound_ms,
                &CliBindOutcome::Starting("worker starting".into()),
            )
            .unwrap();
        assert_eq!(starting.status, PairStatus::Starting);
        assert_eq!(starting.startup_message.as_deref(), Some("worker starting"));
        {
            let st = core.lock();
            let main = &st.pty_reg.terminals[&main_id];
            assert_eq!(main.labels.get("pair.status").map(String::as_str), Some("starting"));
            assert_eq!(main.labels.get("pair.sub").map(String::as_str), Some(sub_addr.as_str()));
        }

        let awaiting = core
            .pair
            .record_cli_bind_probe(&core, &main_addr, &sub_addr, binding.bound_ms, &CliBindOutcome::StartupDialog)
            .unwrap();
        assert_eq!(awaiting.status, PairStatus::AwaitingUser);
        assert!(awaiting.startup_message.as_deref().is_some_and(|m| m.contains("startup confirmation")));
        {
            let st = core.lock();
            let main = &st.pty_reg.terminals[&main_id];
            assert_eq!(main.labels.get("pair.status").map(String::as_str), Some("awaiting_user"));
        }

        let ready = core
            .pair
            .record_cli_bind_probe(&core, &main_addr, &sub_addr, binding.bound_ms, &CliBindOutcome::Ready)
            .unwrap();
        assert_eq!(ready.status, PairStatus::Ready);
        assert!(ready.startup_message.is_none());
        assert!(ready.last_error.is_none());
        {
            let st = core.lock();
            assert_eq!(st.pty_reg.terminals[&main_id].labels.get("pair.status").map(String::as_str), Some("ready"));
        }

        let err = core
            .pair
            .record_cli_bind_probe(
                &core,
                &main_addr,
                &sub_addr,
                binding.bound_ms,
                &CliBindOutcome::Failed("cli auth failed".into()),
            )
            .unwrap_err();
        assert_eq!(err.kind, "spawn_failed");
        {
            let inner = core.pair.inner.lock().unwrap();
            let b = &inner.state.bindings[&main_addr];
            assert_eq!(b.status, PairStatus::Error);
            assert!(b.last_error.as_deref().is_some_and(|e| e.contains("cli auth failed")));
            assert!(b.startup_message.is_none());
        }
        {
            let st = core.lock();
            let main = &st.pty_reg.terminals[&main_id];
            assert_eq!(main.labels.get("pair.status").map(String::as_str), Some("error"));
            assert!(main.labels.contains_key("pair.error"));
        }
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn cli_startup_monitor_transitions_starting_to_awaiting_user() {
        let (root, core, main_id, sub_id) = cli_core("monitor");
        let main_addr = crate::terminals::address(main_id);
        let sub_addr = crate::terminals::address(sub_id);
        let mut binding = insert_starting_binding(&core, &main_addr, &root.to_string_lossy());
        binding.sub_addr = Some(sub_addr.clone());
        binding.binding_epoch = 3;
        {
            let mut inner = core.pair.inner.lock().unwrap();
            inner.state.bindings.insert(main_addr.clone(), binding.clone());
        }
        {
            let mut st = core.lock();
            st.screens.get_mut(&sub_id).unwrap().write(
                b"Quick safety check: Is this a project you created or one you trust?\n \xe2\x9d\xaf No, exit\n   Yes, I trust this folder\n Enter to confirm \xc2\xb7 Esc to cancel",
            );
        }
        core.pair.spawn_cli_startup_monitor(
            &core,
            main_addr.clone(),
            sub_addr.clone(),
            true,
            binding.binding_epoch,
            binding.bound_ms,
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let status = {
                let inner = core.pair.inner.lock().unwrap();
                inner.state.bindings[&main_addr].status
            };
            if status == PairStatus::AwaitingUser {
                break;
            }
            if Instant::now() >= deadline {
                panic!("CLI startup monitor did not reach awaiting_user (status={status:?})");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let inner = core.pair.inner.lock().unwrap();
        let b = &inner.state.bindings[&main_addr];
        assert!(b.startup_message.is_some());
        assert_eq!(b.sub_addr.as_deref(), Some(sub_addr.as_str()));
        drop(inner);
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }
}
