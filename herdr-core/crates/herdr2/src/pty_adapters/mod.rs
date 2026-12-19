//! PTY CLI adapter detection, launch hook/plugin setup, session reattachment, and rollback.

mod argv;
#[cfg(test)]
mod codebuddy_tests;
#[cfg(test)]
mod codex_hooks_tests;
mod hooks;
#[cfg(test)]
mod hooks_tests;
mod launch;
pub(crate) mod pair_mcp;
mod rollback;
mod session_sync;
#[cfg(test)]
mod tests;

pub use argv::{
    RecoveredCliPlan, build_recovery_argv, build_rollback_argv, build_rollback_argv_for_terminal,
    extract_saved_cli_from_argv, pty_command_offset, terminal_shell_executable, verify_cli_session_exists,
};
pub(crate) use argv::{
    extract_interactive_shell, parked_cli_argv, shell_flags_use_login, unwrap_shell_cli_argv, wrap_cli_in_shell,
    wrap_cli_in_shell_with_login,
};
pub use hooks::handle_checkpoint_hook;
pub use launch::{
    PreparedPtyLaunch, discover_and_bind_cli_session, ensure_agy_plugin_at, ensure_agy_plugin_installed,
    ensure_claude_hooks_file, ensure_codebuddy_hooks_file, ensure_dsh_hooks_files, prepare_pty_launch,
    reattach_resumed_cli_checkpoints,
};
pub(crate) use launch::{
    h2_exe_string, needs_resumed_reattach, session_id_from_transcript, terminal_active_resume_argv,
};
pub use rollback::{
    fork_claude_jsonl, fork_codebuddy_jsonl, fork_codex_jsonl, prepare_agy_rollback, rollback_pty_terminal,
};

#[allow(unused_imports)]
use self::{argv::*, hooks::*, launch::*, rollback::*, session_sync::*};
#[allow(unused_imports)]
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::checkpoint::{capture_target_checkpoint, capture_target_checkpoint_with_session_turn, random_uuid_v4};
use crate::pty_transcript::{
    clean_claude_text, discover_cli_transcript, find_agy_transcript_by_cid, is_claude_user_noise, parse_cli_transcript,
    user_home_dir,
};
pub(crate) use crate::pty_transcript::{
    find_claude_session_file, find_codebuddy_session_file, find_codex_rollout_by_sid,
};
use crate::runtime::{Core, TargetKey};
use crate::transcript::{Entry, build_portable_handoff, strip_h2_envelope};

/// First-class interactive CLI backends supported in PTY terminals (`t*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtyCliKind {
    Claude,
    Codex,
    Agy,
    Zcode,
    Dsh,
    Codebuddy,
    Generic,
}

impl PtyCliKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::Zcode => "zcode",
            Self::Dsh => "dsh-tui",
            Self::Codebuddy => "codebuddy",
            Self::Generic => "generic",
        }
    }

    pub fn from_str_name(raw: &str) -> Self {
        match crate::providers::canonical_agent_key(raw) {
            Some("claude") => Self::Claude,
            Some("codex") => Self::Codex,
            Some("agy") => Self::Agy,
            Some("zcode") => Self::Zcode,
            Some("dsh") => Self::Dsh,
            Some("codebuddy") => Self::Codebuddy,
            _ => Self::Generic,
        }
    }

    /// Returns `true` when this CLI backend supports pre-turn Pair Mode context injection hooks.
    pub fn supports_pair(self) -> bool {
        crate::providers::supports_pair(self.as_str())
    }

    pub(super) fn detect_cmd_token(raw: &str) -> Self {
        Self::from_str_name(raw)
    }

    /// Detects the CLI kind from `argv`, skipping `env VAR=val`, interpreter shims (`node`/`bun`),
    /// Herdr's POSIX login-shell wrapper, PowerShell `-Command`, and `cmd.exe /k|/c` wrappers.
    pub fn detect(argv: &[String]) -> Self {
        let Some(cmd_idx) = pty_command_offset(argv) else {
            return Self::Generic;
        };
        if let Some((interp_kind, _)) = unwrap_interpreter_cli_argv(&argv[cmd_idx..]) {
            return interp_kind;
        }
        let kind = Self::detect_cmd_token(&argv[cmd_idx]);
        if kind != Self::Generic {
            return kind;
        }
        // Fallback for PowerShell `-Command "& 'claude' ..."` wrappers (Windows herdr-app launches).
        if let Some((_, ps_cli)) = extract_powershell_cli_argv(argv) {
            if let Some((interp_kind, _)) = unwrap_interpreter_cli_argv(&ps_cli) {
                return interp_kind;
            }
            if let Some(first) = ps_cli.first() {
                let kind = Self::detect_cmd_token(first);
                if kind != Self::Generic {
                    return kind;
                }
            }
        }
        // Fallback for `cmd.exe /k "..."` or `/c "..."` wrappers on Windows.
        if let Some((_, cmd_cli)) = extract_cmd_cli_argv(argv) {
            if let Some((interp_kind, _)) = unwrap_interpreter_cli_argv(&cmd_cli) {
                return interp_kind;
            }
            if let Some(first) = cmd_cli.first() {
                let kind = Self::detect_cmd_token(first);
                if kind != Self::Generic {
                    return kind;
                }
            }
        }
        // Fallback for `sh -c "<inline command...>"` without separate `$@` arguments.
        if argv.len() == cmd_idx + 3
            && is_shell_stem(&exe_stem(&argv[cmd_idx]))
            && matches!(argv[cmd_idx + 1].as_str(), "-c" | "-lc" | "-lic" | "-ic")
        {
            for tok in argv[cmd_idx + 2].split_whitespace() {
                if tok == "exec" || (tok.contains('=') && !tok.starts_with('-')) {
                    continue;
                }
                return Self::detect_cmd_token(tok);
            }
        }
        Self::Generic
    }
}

/// Resolves the currently active Pair-capable CLI backend inside PTY terminal `id`.
/// Returns `PtyCliKind::Generic` for plain shells (`zsh`/`bash`/`pwsh`) and unsupported CLIs
/// (`opencode`, `cursor`, `kimi`, `pi`, `hermes`, etc.).
pub fn detect_terminal_pair_cli_kind(st: &crate::runtime::State, id: u32) -> PtyCliKind {
    let Some(t) = st.pty_reg.terminals.get(&id) else {
        return PtyCliKind::Generic;
    };
    if let Some(ref saved) = t.saved_cli {
        let k = PtyCliKind::from_str_name(&saved.kind);
        if k != PtyCliKind::Generic {
            return k;
        }
    }
    if let Some(ref fg) = t.foreground
        && !fg.argv.is_empty()
    {
        if crate::foreground::is_shell_root(fg) {
            return PtyCliKind::Generic;
        }
        let k = PtyCliKind::detect(&fg.argv);
        if k != PtyCliKind::Generic {
            return k;
        }
    }
    if let Some(ref st_rep) = t.status
        && !st_rep.app.trim().is_empty()
    {
        let k = PtyCliKind::from_str_name(&st_rep.app.trim().to_ascii_lowercase());
        if k != PtyCliKind::Generic {
            return k;
        }
    }
    if t.foreground.is_none() {
        return PtyCliKind::detect(&t.argv);
    }
    PtyCliKind::Generic
}

/// Resolves a live PTY terminal's CLI backend from saved state, `argv` (including wrappers),
/// foreground process metadata, and OSC 7501 `app` identity.
pub fn detect_terminal_cli_kind(t: &crate::terminals::Terminal, saved_kind: Option<&str>) -> PtyCliKind {
    if let Some(saved) = saved_kind {
        let parsed = PtyCliKind::from_str_name(saved);
        if parsed != PtyCliKind::Generic {
            return parsed;
        }
    }
    if let Some(ref fg) = t.foreground {
        let from_fg_argv = PtyCliKind::detect(&fg.argv);
        if from_fg_argv != PtyCliKind::Generic {
            return from_fg_argv;
        }
        let from_fg_name = PtyCliKind::detect_cmd_token(&fg.name);
        if from_fg_name != PtyCliKind::Generic {
            return from_fg_name;
        }
    }
    if let Some(ref s) = t.status {
        let k = PtyCliKind::from_str_name(&s.app);
        if k != PtyCliKind::Generic {
            return k;
        }
    }
    let from_argv = PtyCliKind::detect(&t.argv);
    if from_argv != PtyCliKind::Generic {
        return from_argv;
    }
    PtyCliKind::Generic
}

/// Dispatches PTY checkpoint capture/discovery to `Core::jobs` on Tokio so calls from
/// `read_holder` OS threads work reliably.
pub fn on_pty_status_transition(core: &Core, st: &mut crate::runtime::State, id: u32, change: &crate::status::Change) {
    if st.pty_respawning.contains(&id) {
        return;
    }
    let Some(t) = st.pty_reg.terminals.get(&id) else {
        return;
    };
    if !t.is_live() {
        return;
    }
    let state_now = t.status.as_ref().map(|s| s.state.as_str());
    let entered_working = state_now == Some("working") && change.status;
    // Pausing on `blocked` (e.g. `ask_question` or tool approval) is mid-turn, not a finished turn.
    let turn_completed = change.turn_ended && state_now != Some("blocked");
    if !entered_working && !turn_completed {
        return;
    }
    let _ = core.jobs.send(crate::notes::Job::PtyCheckpoint {
        id,
        entered_working,
        turn_ended: turn_completed,
        turn: t.turn,
    });
}

/// Captures baseline (`T0`) on entering `working`, discovers CLI transcripts, and captures fallback
/// per-turn checkpoints on `turn_ended` (immediately for `Generic`, or after 750ms if unclaimed by hooks).
pub async fn process_pty_checkpoint_job(
    core: &Arc<Core>,
    id: u32,
    entered_working: bool,
    turn_ended: bool,
    reported_turn: u64,
) {
    if core.lock().pty_reg.terminals.get(&id).is_some_and(|t| crate::pair::is_pair_child_label(&t.labels)) {
        return;
    }
    // If this terminal is running a resumed CLI (`claude -c`, `claude --resume`, `codex resume`)
    // and hasn't re-attached its archived checkpoints yet, do so BEFORE capturing a blank T0 baseline!
    let should_reattach_first = {
        let mut st = core.lock();
        if st.pty_respawning.contains(&id) {
            false
        } else if let Some(t) = st.pty_reg.terminals.get(&id).cloned()
            && t.is_live()
        {
            if terminal_active_resume_argv(&t).is_some() {
                let fg_pid = t.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok());
                let tc = core.target_checkpoints(&mut st, &t.address);
                needs_resumed_reattach(&tc, fg_pid)
            } else {
                false
            }
        } else {
            false
        }
    };
    if should_reattach_first {
        let _ = reattach_resumed_cli_checkpoints(core, id).await;
    }

    let (
        addr,
        cwd,
        fg_pid,
        started_ms,
        cli_kind,
        resumed,
        expected_turn,
        needs_baseline,
        needs_discover,
        hook_already_done,
        explicit_sid,
        excluded,
    ) = {
        let mut st = core.lock();
        if st.pty_respawning.contains(&id) {
            return;
        }
        let Some(t) = st.pty_reg.terminals.get(&id).cloned() else {
            return;
        };
        if !t.is_live() {
            return;
        }
        let cwd = t
            .foreground
            .as_ref()
            .map(|f| f.cwd.as_str())
            .filter(|s| !s.is_empty())
            .or(t.last_cwd.as_deref())
            .unwrap_or(&t.cwd)
            .to_string();
        let fg_pid = t.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok());
        let started_ms = t.program_started_ms.unwrap_or(0);
        let resumed = terminal_active_resume_argv(&t).is_some();
        let mut tc = core.target_checkpoints(&mut st, &t.address);
        let cli_kind = detect_terminal_cli_kind(&t, tc.cli_kind.as_deref());
        tc.cli_kind = Some(cli_kind.as_str().into());
        if let Some(pid) = fg_pid.filter(|&p| Some(p) != t.pid) {
            tc.cli_fg_pid = Some(pid);
        }
        let max_ckpt_turn = tc.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0);
        if entered_working && tc.active_turn_num.is_none() {
            tc.active_turn_num = Some(max_ckpt_turn + 1);
        }
        let hook_already_done = turn_ended
            && tc.active_turn_num.is_none()
            && cli_kind != PtyCliKind::Generic
            && ((reported_turn > 0 && tc.checkpoints.iter().any(|c| c.turn == reported_turn))
                || tc
                    .checkpoints
                    .last()
                    .is_some_and(|c| c.turn > 0 && c.ts_ms.saturating_add(5_000) >= crate::runtime::now_ms()));
        let expected_turn = tc.active_turn_num.unwrap_or(max_ckpt_turn + 1).max(1);
        let needs_baseline = !tc.checkpoints.iter().any(|c| c.turn == 0);
        let explicit_sid = crate::pty_transcript::terminal_known_session_id(&t, Some(cli_kind.as_str()));
        let mut excluded = std::collections::HashSet::new();
        for other in st.pty_reg.terminals.values() {
            if other.id() == id || !other.is_live() {
                continue;
            }
            if let Some(s) = other.saved_cli.as_ref().and_then(|sc| sc.session_id.as_deref()) {
                excluded.insert(s.to_string());
            }
            if let Some(s) = st.checkpoints.get(&other.address).and_then(|c| c.cli_session_id.as_deref()) {
                excluded.insert(s.to_string());
            }
        }
        for other_agent in st.reg.agents.values() {
            if other_agent.is_live()
                && let Some(s) = other_agent.acp_session_id.as_deref()
            {
                excluded.insert(s.to_string());
            }
        }
        // For clean (non-resumed) CLI sessions, defer transcript discovery until `turn_ended` so we
        // never race ahead of the new session's JSONL creation and accidentally bind an older session.
        let needs_discover = resumed && tc.cli_transcript_path.is_none() && cli_kind != PtyCliKind::Generic;
        core.save_target_checkpoints(&mut st, tc);
        (
            t.address,
            cwd,
            fg_pid,
            started_ms,
            cli_kind,
            resumed,
            expected_turn,
            needs_baseline,
            needs_discover,
            hook_already_done,
            explicit_sid,
            excluded,
        )
    };

    if entered_working {
        if needs_baseline {
            let _ = capture_target_checkpoint(core, TargetKey::Terminal(id), Some(0), None, None, true, false).await;
        }
        if needs_discover {
            let kind_str = cli_kind.as_str().to_string();
            let cwd_c = cwd.clone();
            let discover_pid = (cli_kind == PtyCliKind::Agy).then_some(fg_pid).flatten();
            let explicit_c = explicit_sid.clone();
            let excluded_c = excluded.clone();
            if let Some(found) = tokio::task::spawn_blocking(move || {
                if let Some(ref sid) = explicit_c {
                    return crate::pty_transcript::resolve_transcript_for_sid(&kind_str, &cwd_c, sid);
                }
                crate::pty_transcript::discover_cli_transcript_excluding(
                    &kind_str,
                    &cwd_c,
                    0,
                    discover_pid,
                    true,
                    &excluded_c,
                )
            })
            .await
            .ok()
            .flatten()
            {
                let mut st = core.lock();
                let mut tc = core.target_checkpoints(&mut st, &addr);
                let mut changed = false;
                if tc.cli_transcript_path.is_none() {
                    tc.cli_transcript_path = Some(found.to_string_lossy().to_string());
                    changed = true;
                }
                if tc.cli_session_id.is_none()
                    && let Some(sid) = session_id_from_transcript(cli_kind.as_str(), &found)
                {
                    tc.cli_session_id = Some(sid);
                    changed = true;
                }
                if changed {
                    core.save_target_checkpoints(&mut st, tc);
                }
            }
        }
        if !turn_ended {
            return;
        }
    }

    if !turn_ended || hook_already_done {
        return;
    }

    if cli_kind != PtyCliKind::Generic {
        tokio::time::sleep(std::time::Duration::from_millis(750)).await;
    }

    let (still_unclaimed, still_needs_baseline, cached_tpath, saved_prompt) = {
        let mut st = core.lock();
        if st.pty_respawning.contains(&id) {
            return;
        }
        let Some((addr_now, is_live)) = st.pty_reg.terminals.get(&id).map(|t| (t.address.clone(), t.is_live())) else {
            return;
        };
        if !is_live {
            return;
        }
        let tc = core.target_checkpoints(&mut st, &addr_now);
        let unclaimed = !tc.checkpoints.iter().any(|c| c.turn == expected_turn);
        let needs_base = !tc.checkpoints.iter().any(|c| c.turn == 0);
        let tpath = tc.cli_transcript_path.clone();
        let prompt = tc.active_turn_prompt;
        (unclaimed, needs_base, tpath, prompt)
    };
    if !still_unclaimed {
        return;
    }

    if still_needs_baseline {
        let _ = capture_target_checkpoint(core, TargetKey::Terminal(id), Some(0), None, None, true, false).await;
    }

    let mut prompt = saved_prompt;
    let mut session_turn: Option<u64> = None;
    if cli_kind != PtyCliKind::Generic {
        let kind_str = cli_kind.as_str().to_string();
        let cwd_c = cwd.clone();
        let tpath_c = cached_tpath.clone();
        let explicit_c = explicit_sid.clone();
        let excluded_c = excluded.clone();
        let res = tokio::task::spawn_blocking(move || -> (Option<PathBuf>, Option<u64>, Option<String>) {
            // For non-resumed sessions, verify against the foreground process start time so an older
            // session's transcript can never hijack this turn's prompt/session_id.
            // For `agy`, always pass `fg_pid` so `/proc/<pid>/fd` presence-lock probing detects
            // in-process `/clear` or `/new` conversation switches even on resumed terminals.
            let is_agy = kind_str == "agy";
            let path = if let Some(ref sid) = explicit_c {
                crate::pty_transcript::resolve_transcript_for_sid(&kind_str, &cwd_c, sid).or_else(|| {
                    tpath_c.as_deref().map(PathBuf::from).filter(|p| {
                        p.is_file() && session_id_from_transcript(&kind_str, p).as_deref() == Some(sid.as_str())
                    })
                })
            } else {
                let probe_pid = if is_agy || !resumed { fg_pid } else { None };
                let discovered = crate::pty_transcript::discover_cli_transcript_excluding(
                    &kind_str,
                    &cwd_c,
                    if resumed { 0 } else { started_ms },
                    probe_pid,
                    resumed,
                    &excluded_c,
                );
                if (!resumed || is_agy) && discovered.is_some() {
                    discovered
                } else {
                    tpath_c.as_deref().map(PathBuf::from).filter(|p| p.is_file()).or(discovered)
                }
            };
            let Some(ref p) = path else {
                return (None, None, None);
            };
            // On `turn_ended`, the turn that just completed is the latest user turn in the transcript.
            let (sturn, turn_prompt) = latest_transcript_user_turn(&kind_str, p);
            (path, sturn, turn_prompt)
        })
        .await
        .ok();
        if let Some((found_path, parsed_sturn, parsed_prompt)) = res {
            let had_transcript = found_path.is_some();
            if let Some(p) = found_path {
                let p_str = p.to_string_lossy().to_string();
                let mut st = core.lock();
                let mut tc = core.target_checkpoints(&mut st, &addr);
                let mut changed = false;
                if tc.cli_transcript_path.as_deref() != Some(p_str.as_str()) {
                    tc.cli_transcript_path = Some(p_str);
                    changed = true;
                }
                if let Some(sid) = session_id_from_transcript(cli_kind.as_str(), &p)
                    && tc.cli_session_id.as_deref() != Some(sid.as_str())
                {
                    tc.cli_session_id = Some(sid);
                    changed = true;
                }
                if changed {
                    core.save_target_checkpoints(&mut st, tc);
                }
            }
            session_turn = parsed_sturn;
            if prompt.is_none() {
                prompt = parsed_prompt;
            }
            // Ignore spurious startup `working -> idle` OSC transitions when the discovered CLI
            // transcript still has zero user turns.
            if had_transcript && session_turn.is_none() && prompt.is_none() {
                return;
            }
        }
        // Skip duplicate fallback capture when a hook (`codex-notify`, `claude` Stop) or prior
        // session turn already recorded this exact `session_turn` (e.g. `codex resume` startup pulse).
        let already_captured = {
            let mut st = core.lock();
            let tc = core.target_checkpoints(&mut st, &addr);
            has_captured_session_turn(&tc.checkpoints, session_turn, prompt.as_deref())
        };
        if already_captured {
            return;
        }
    }

    let _ = capture_target_checkpoint_with_session_turn(
        core,
        TargetKey::Terminal(id),
        Some(expected_turn),
        session_turn,
        prompt,
        None,
        true,
        false,
    )
    .await;
}
