//! CLI session affinity shared by hook handlers: fg-pid lookup, the
/// `/clear`-aware session switch reset, and checkpoint field syncing.
use super::*;

pub(super) fn terminal_cli_fg_pid(st: &crate::runtime::State, id: u32) -> Option<u32> {
    let t = st.pty_reg.terminals.get(&id)?;
    let fg = t.foreground.as_ref()?;
    let pid = u32::try_from(fg.pid).ok()?;
    (Some(pid) != t.pid).then_some(pid)
}

/// Clears previous CLI session checkpoints when a hook arrives for a different CLI kind or session ID
/// (e.g. exiting Agent A and starting Agent B, or running `/clear` / `/new` inside the same CLI).
///
/// The previous session ID is taken from the target checkpoints, `pty_last_session_id`, or
/// `saved_cli`, in that order, BEFORE the reported ID overwrites `pty_last_session_id` — so a
/// transition whose checkpoints were already detached (fresh hook after a read-detected session)
/// still excludes the previous conversation instead of silently re-pinning onto it.
pub(super) fn reset_if_new_cli_session(
    core: &Core,
    st: &mut crate::runtime::State,
    id: u32,
    addr: &str,
    cwd: &str,
    new_kind: &str,
    new_sid: Option<&str>,
) {
    let tc = core.target_checkpoints(st, addr);
    if tc.pending_rollback_turn.is_some() || tc.pending_handoff.is_some() {
        return;
    }
    let clean_new_sid = new_sid.map(str::trim).filter(|s| !s.is_empty());
    let prev_sid = tc
        .cli_session_id
        .clone()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| st.pty_last_session_id.get(&id).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
        .or_else(|| {
            st.pty_reg
                .terminals
                .get(&id)
                .and_then(|t| t.saved_cli.as_ref())
                .and_then(|s| s.session_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    if let Some(ns) = clean_new_sid {
        if let Some(reset) = st.pty_session_resets.get_mut(&id) {
            reset.excluded_sids.remove(ns);
        }
        st.pty_last_session_id.insert(id, ns.to_string());
    }
    let kind_changed = tc.cli_kind.as_deref().is_some_and(|old| !old.is_empty() && old != "generic" && old != new_kind);
    let sid_changed = clean_new_sid.is_some_and(|new| prev_sid.as_deref().is_some_and(|old| old != new));
    if !kind_changed && !sid_changed {
        // If current target has no checkpoints yet but the incoming hook belongs to an archived CLI session, restore it.
        if tc.checkpoints.is_empty()
            && let Some(sid) = new_sid.filter(|s| !s.is_empty())
            && let Some(mut archived) = core.load_archived_cli_session(new_kind, Some(sid), Some(cwd))
        {
            archived.addr = addr.to_string();
            archived.cli_kind = Some(new_kind.to_string());
            archived.cli_session_id = Some(sid.to_string());
            archived.cli_fg_pid = terminal_cli_fg_pid(st, id);
            let max_turn = archived.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0);
            core.save_target_checkpoints(st, archived);
            if let Some(t) = st.pty_reg.terminals.get_mut(&id)
                && t.turn != max_turn
            {
                t.turn = max_turn;
                core.emit_pty(st, "turn", id, json!({ "turn": max_turn }));
            }
            core.emit_pty(st, "checkpoint", id, json!({ "restored_session": sid }));
        }
        return;
    }
    if let Some(old) = prev_sid.as_deref().filter(|s| !s.is_empty() && clean_new_sid != Some(*s)) {
        let fg_pid = terminal_cli_fg_pid(st, id);
        let reset = st.pty_session_resets.entry(id).or_default();
        if reset.fg_pid.is_some() && fg_pid.is_some() && reset.fg_pid != fg_pid {
            reset.excluded_sids.clear();
        }
        reset.fg_pid = fg_pid;
        reset.cleared_ms = reset.cleared_ms.max(crate::runtime::now_ms());
        reset.excluded_sids.insert(old.to_string());
    }
    core.detach_target_checkpoints(st, addr, cwd);
    st.pty_prompts.remove(&id);
    st.pty_digest_last_ai.remove(&id);
    let mut digest_cleared = false;
    if let Some(t) = st.pty_reg.terminals.get_mut(&id) {
        t.turn = 0;
        if t.semantic_title.take().is_some() | t.micro_summary.take().is_some() {
            digest_cleared = true;
        }
        // `/clear` / `/new` (or a CLI-kind switch) invalidated the recorded resume target: sync
        // `saved_cli` to the hook-reported session so stale `--conversation`/`--resume` startup
        // argv or an old transcript path can never be reused for discovery or auto-resume.
        if let Some(saved) = t.saved_cli.as_mut() {
            saved.session_id = clean_new_sid.map(str::to_string);
            saved.transcript_path = None;
            if kind_changed {
                saved.kind = new_kind.to_string();
            }
            core.save_pty_soon();
        }
    }
    if digest_cleared {
        core.emit_pty(st, "digest", id, json!({ "semantic_title": Value::Null, "micro_summary": Value::Null }));
    }
    if let Some(sid) = new_sid.filter(|s| !s.is_empty())
        && let Some(mut archived) = core.load_archived_cli_session(new_kind, Some(sid), Some(cwd))
    {
        archived.addr = addr.to_string();
        archived.cli_kind = Some(new_kind.to_string());
        archived.cli_session_id = Some(sid.to_string());
        archived.cli_fg_pid = terminal_cli_fg_pid(st, id);
        let max_turn = archived.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0);
        core.save_target_checkpoints(st, archived);
        if let Some(t) = st.pty_reg.terminals.get_mut(&id) {
            t.turn = max_turn;
        }
        core.emit_pty(st, "turn", id, json!({ "turn": max_turn }));
        core.emit_pty(st, "checkpoint", id, json!({ "restored_session": sid }));
    } else {
        core.emit_pty(st, "turn", id, json!({ "turn": 0 }));
        core.emit_pty(st, "checkpoint", id, json!({ "cleared": true }));
    }
}

/// Pins a hook-reported CLI session onto the target checkpoints: kind, foreground pid, session ID
/// (mirrored into `pty_last_session_id`), and transcript path (resolved via `find_by_sid`).
/// Returns the transcript path now recorded, if any.
pub(super) fn sync_tc_session_affinity(
    st: &mut crate::runtime::State,
    core: &Core,
    id: u32,
    addr: &str,
    kind: &str,
    sid: Option<&str>,
    find_by_sid: impl Fn(&str) -> Option<PathBuf>,
) -> Option<String> {
    let fg_pid = terminal_cli_fg_pid(st, id);
    let mut tc = core.target_checkpoints(st, addr);
    tc.cli_kind = Some(kind.to_string());
    if let Some(pid) = fg_pid {
        tc.cli_fg_pid = Some(pid);
    }
    let clean_sid = sid.map(str::trim).filter(|s| !s.is_empty());
    let sid_changed = clean_sid.is_some_and(|s| tc.cli_session_id.as_deref() != Some(s));
    if let Some(s) = clean_sid {
        tc.cli_session_id = Some(s.to_string());
        st.pty_last_session_id.insert(id, s.to_string());
    }
    if (tc.cli_transcript_path.is_none() || sid_changed)
        && let Some(found) = clean_sid.and_then(&find_by_sid)
    {
        tc.cli_transcript_path = Some(found.to_string_lossy().to_string());
    }
    let resolved = tc.cli_transcript_path.clone();
    core.save_target_checkpoints(st, tc);
    resolved
}

/// Returns `true` when `incoming_sid` names a different Codex session with no rollout file on
/// disk while `addr` already holds an active backed Codex session, preventing ephemeral background
/// helper threads (title, catch-up, recap) from poisoning `cli_session_id` or capturing bogus
/// checkpoints. When `allow_fg_pid_change` is true (used on `UserPromptSubmit`), a changed
/// foreground PID bypasses the guard so a restarted Codex process can report its new session
/// before flushing its rollout file.
pub(super) fn is_unbacked_foreign_codex_sid(
    core: &Core,
    st: &mut crate::runtime::State,
    id: u32,
    addr: &str,
    cwd: &str,
    incoming_sid: Option<&str>,
    allow_fg_pid_change: bool,
) -> bool {
    let Some(new_sid) = incoming_sid.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let tc = core.target_checkpoints(st, addr);
    let Some(active) = tc.cli_session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if active == new_sid {
        return false;
    }
    if st.pty_session_resets.get(&id).is_some_and(|r| r.excluded_sids.contains(active)) {
        return false;
    }
    if allow_fg_pid_change {
        let fg_pid = terminal_cli_fg_pid(st, id);
        if let (Some(old_pid), Some(cur_pid)) = (tc.cli_fg_pid, fg_pid)
            && old_pid != cur_pid
        {
            return false;
        }
    }
    let active_backed = tc.cli_transcript_path.as_deref().map(Path::new).is_some_and(Path::is_file)
        || find_codex_rollout_by_sid(cwd, active).is_some();
    active_backed && find_codex_rollout_by_sid(cwd, new_sid).is_none()
}
