//! Startup and readiness checks for CLI workers and reviewers.
use super::*;

pub(super) enum CliReadyOutcome {
    Ready,
    StartupDialog(String),
    Failed(String),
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
    let started = Instant::now();
    let deadline = started + crate::templates::ready_timeout();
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
            return CliReadyOutcome::Failed(detail);
        }

        if crate::templates::is_pty_startup_dialog(&tail) {
            stable_frame = None;
            let first = *dialog_first_seen.get_or_insert_with(Instant::now);
            if first.elapsed() >= Duration::from_millis(350) {
                return CliReadyOutcome::StartupDialog(tail);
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
            return CliReadyOutcome::Ready;
        }

        if Instant::now() >= deadline {
            return CliReadyOutcome::Failed(format!(
                "CLI sub-agent {} did not become ready for initial dispatch; check `h2 read {}`",
                crate::terminals::address(sub_tid),
                crate::terminals::address(sub_tid)
            ));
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
            }
            return Err("CLI startup confirmation denied, expired or disconnected".into());
        }
        match wait_for_cli_dispatch_ready(core, tid, use_quiet).await {
            CliReadyOutcome::Ready => Ok(()),
            CliReadyOutcome::Failed(reason) => Err(reason),
            CliReadyOutcome::StartupDialog(_) => Err("CLI still requires confirmation; inspect the terminal".into()),
        }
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
}
