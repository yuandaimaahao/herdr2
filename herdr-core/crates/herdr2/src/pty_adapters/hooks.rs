#[allow(unused_imports)]
use super::*;

pub(super) fn terminal_cli_fg_pid(st: &crate::runtime::State, id: u32) -> Option<u32> {
    let t = st.pty_reg.terminals.get(&id)?;
    let fg = t.foreground.as_ref()?;
    let pid = u32::try_from(fg.pid).ok()?;
    (Some(pid) != t.pid).then_some(pid)
}

/// Clears previous CLI session checkpoints when a hook arrives for a different CLI kind or session ID
/// (e.g. exiting Agent A and starting Agent B, or running `/clear` / `/new` inside the same CLI).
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
    if let Some(ns) = clean_new_sid {
        if let Some(reset) = st.pty_session_resets.get_mut(&id) {
            reset.excluded_sids.remove(ns);
        }
        st.pty_last_session_id.insert(id, ns.to_string());
    }
    let old_sid = tc.cli_session_id.clone();
    let kind_changed = tc.cli_kind.as_deref().is_some_and(|old| !old.is_empty() && old != "generic" && old != new_kind);
    let sid_changed = matches!(
        (tc.cli_session_id.as_deref(), new_sid),
        (Some(old), Some(new)) if !old.is_empty() && !new.is_empty() && old != new
    );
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
    if let Some(old) = old_sid.as_deref().map(str::trim).filter(|s| !s.is_empty() && clean_new_sid != Some(*s)) {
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

/// Extracts `(1-based user turn number, prompt text)` of the latest user turn in a CLI transcript.
pub(super) fn latest_transcript_user_turn(kind: &str, path: &Path) -> (Option<u64>, Option<String>) {
    let entries = parse_cli_transcript(kind, path);
    entries
        .iter()
        .rev()
        .find_map(|e| match e {
            Entry::User { turn, text, .. } => {
                let clean = strip_h2_envelope(text);
                let prompt = (!clean.is_empty()).then_some(clean);
                Some(((*turn > 0).then_some(*turn), prompt))
            }
            _ => None,
        })
        .unwrap_or((None, None))
}

/// Resolves the 1-based user-turn index in the CLI's JSONL transcript corresponding to `to_turn`.
pub(super) fn resolve_rollback_transcript_turn(checkpoints: &[crate::checkpoint::CheckpointMeta], to_turn: u64) -> u64 {
    if to_turn == 0 {
        return 0;
    }
    if let Some(st) = checkpoints.iter().find(|c| c.turn == to_turn).and_then(|c| c.session_turn) {
        return st;
    }
    let ordinal =
        checkpoints.iter().filter(|c| c.turn > 0 && c.turn <= to_turn && !c.is_manual_bookmark()).count() as u64;
    if ordinal > 0 { ordinal } else { to_turn }
}

/// Returns true for Codex CLI's internal background helper LLM calls (such as automatic
/// single-line thread-title generation) that also trigger `codex-notify` hooks.
pub(super) fn is_codex_internal_helper_prompt(prompt: &str) -> bool {
    let lower = prompt.trim_start().to_ascii_lowercase();
    lower.starts_with("generate a concise, single-line task title")
        || (lower.starts_with("generate a ") && lower.contains("title") && lower.contains("do not answer the request"))
        || (lower.contains("do not answer the request.") && lower.contains("\nuser prompt:\n"))
}

/// Returns true when `checkpoints` already contains an automatic turn snapshot for `session_turn`,
/// preventing duplicate snapshots when both a CLI hook (`codex-notify`) and OSC `turn_ended` fire
/// for the same turn, or when `codex resume` / `claude -c` pulses `working -> idle` on load.
pub(super) fn has_captured_session_turn(
    checkpoints: &[crate::checkpoint::CheckpointMeta],
    session_turn: Option<u64>,
    prompt: Option<&str>,
) -> bool {
    let Some(sturn) = session_turn.filter(|&n| n > 0) else {
        return false;
    };
    checkpoints.iter().any(|c| {
        if c.turn == 0 || c.is_manual_bookmark() {
            return false;
        }
        if c.session_turn == Some(sturn) {
            return true;
        }
        c.session_turn.is_none() && prompt.is_some_and(|p| !p.is_empty() && c.prompt.as_deref() == Some(p))
    })
}

/// Processes a synchronous CLI hook invocation (`claude`, `codex-notify`, `agy`, `zcode`) and returns JSON output for stdout.
pub async fn handle_checkpoint_hook(
    core: &Arc<Core>,
    id: u32,
    source: &str,
    phase: Option<&str>,
    event: Option<&str>,
    payload: &Value,
) -> Value {
    let (addr, cwd, is_pair_sub) = {
        let st = core.lock();
        let Some(t) = st.pty_reg.terminals.get(&id) else {
            return json!({});
        };
        let is_sub = crate::pair::is_pair_child_label(&t.labels);
        let cwd = t
            .foreground
            .as_ref()
            .map(|f| f.cwd.as_str())
            .filter(|s| !s.is_empty())
            .or(t.last_cwd.as_deref())
            .unwrap_or(&t.cwd)
            .to_string();
        (t.address.clone(), cwd, is_sub)
    };

    if is_pair_sub {
        // Paired CLI sub-agents (`pair.role == "sub"`) never receive `<h2-pair>` main prompts
        // and rely on `PairRuntime`'s `refs/herdr2/pair/...` checkpoints instead of per-turn target refs,
        // while still pinning `cli_kind` / `cli_session_id` / `cli_transcript_path` for clean reply extraction.
        let mut st = core.lock();
        let fg_pid = terminal_cli_fg_pid(&st, id);
        let mut tc = core.target_checkpoints(&mut st, &addr);
        let norm_kind = match source {
            "codex-notify" => "codex",
            other => other,
        };
        tc.cli_kind = Some(norm_kind.into());
        if let Some(pid) = fg_pid {
            tc.cli_fg_pid = Some(pid);
        }
        let sid = payload
            .get("session_id")
            .or_else(|| payload.get("session-id"))
            .or_else(|| payload.get("thread-id"))
            .or_else(|| payload.get("conversationId"))
            .or_else(|| payload.get("conversation-id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(s) = sid {
            tc.cli_session_id = Some(s);
        }
        if source != "zcode"
            && let Some(tp) = payload
                .get("transcript_path")
                .or_else(|| payload.get("transcriptPath"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            tc.cli_transcript_path = Some(tp.to_string());
        }
        core.save_target_checkpoints(&mut st, tc);
        return json!({});
    }

    match source {
        // ZCode and CodeBuddy speak Claude Code's hook protocol; where ZCode differs, `zcode` says.
        "claude" | "zcode" | "codebuddy" => {
            let zcode = source == "zcode";
            let sid = payload.get("session_id").and_then(Value::as_str).map(str::to_string);
            // ZCode's `transcript_path` is a temporary file holding this one message, removed
            // once the hook returns: never the session's transcript to keep reading.
            let tpath =
                if zcode { None } else { payload.get("transcript_path").and_then(Value::as_str).map(str::to_string) };
            let prompt = payload.get("prompt").and_then(Value::as_str).map(strip_h2_envelope).filter(|s| !s.is_empty());

            if phase == Some("session-start") || event == Some("SessionStart") {
                let hook_source = payload.get("source").and_then(Value::as_str);
                let mut st = core.lock();
                if hook_source == Some("clear") {
                    core.reset_pty_session_for_clear(&mut st, id, crate::runtime::now_ms(), sid.as_deref());
                } else if hook_source != Some("compact") {
                    if hook_source == Some("resume") {
                        st.pty_session_resets.remove(&id);
                    }
                    reset_if_new_cli_session(core, &mut st, id, &addr, &cwd, source, sid.as_deref());
                }
                let fg_pid = terminal_cli_fg_pid(&st, id);
                let mut tc = core.target_checkpoints(&mut st, &addr);
                tc.cli_kind = Some(source.into());
                if let Some(pid) = fg_pid {
                    tc.cli_fg_pid = Some(pid);
                }
                if let Some(ref s) = sid {
                    tc.cli_session_id = Some(s.clone());
                    st.pty_last_session_id.insert(id, s.clone());
                }
                if let Some(ref p) = tpath {
                    tc.cli_transcript_path = Some(p.clone());
                }
                core.save_target_checkpoints(&mut st, tc);
                return json!({});
            }
            if phase == Some("guard") {
                if let Some(bound) = core.pair.take_mid_turn_bind_context(&addr, sid.as_deref()) {
                    return json!({
                        "injectSteps": [{
                            "hookSpecificOutput": {
                                "hookEventName": "PreToolUse",
                                "additionalContext": bound
                            }
                        }]
                    });
                }
                let tool = payload.get("tool_name").and_then(Value::as_str).unwrap_or("");
                if matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit")
                    && let Some(reminder) = core.pair.pre_tool_edit_reminder(&addr)
                {
                    return json!({
                        "injectSteps": [{
                            "hookSpecificOutput": {
                                "hookEventName": "PreToolUse",
                                "additionalContext": reminder
                            }
                        }]
                    });
                }
                return json!({});
            }
            if phase == Some("pre") {
                let pre_tpath = {
                    let mut st = core.lock();
                    if zcode {
                        // What a rollback left for this session goes in with its next prompt. A note
                        // still here when another session speaks has waited too long.
                        let mut tc = core.target_checkpoints(&mut st, &addr);
                        if tc.pending_handoff.is_some()
                            && sid.as_deref().is_some_and(|s| tc.cli_session_id.as_deref().is_some_and(|cur| cur != s))
                        {
                            tc.pending_handoff = None;
                            tc.pending_rollback_turn = None;
                            core.save_target_checkpoints(&mut st, tc);
                        }
                    }
                    reset_if_new_cli_session(core, &mut st, id, &addr, &cwd, source, sid.as_deref());
                    let tc = core.target_checkpoints(&mut st, &addr);
                    if zcode {
                        None
                    } else {
                        tpath.clone().or(tc.cli_transcript_path).or_else(|| {
                            sid.as_deref()
                                .or(tc.cli_session_id.as_deref())
                                .and_then(|s| find_claude_session_file(&cwd, s))
                                .map(|p| p.to_string_lossy().to_string())
                        })
                    }
                };
                let (cur_sturn, _) = match pre_tpath.as_deref().map(PathBuf::from).filter(|p| p.is_file()) {
                    Some(p) => tokio::task::spawn_blocking(move || latest_transcript_user_turn("claude", &p))
                        .await
                        .unwrap_or((None, None)),
                    None => (None, None),
                };

                let flush_prev = {
                    let mut st = core.lock();
                    let mut tc = core.target_checkpoints(&mut st, &addr);
                    let unclosed = tc.active_turn_num.and_then(|prev_turn| {
                        let sturn_advanced = match (tc.active_session_turn, cur_sturn) {
                            (Some(prev_s), Some(cur_s)) => cur_s > prev_s,
                            _ => false,
                        };
                        let prompt_changed = tc.active_turn_prompt.is_some();
                        (sturn_advanced || prompt_changed).then(|| {
                            let prev_s = tc.active_session_turn.take();
                            let prev_p = tc.active_turn_prompt.take();
                            tc.active_turn_num = None;
                            let needs_base = !tc.checkpoints.iter().any(|c| c.turn == 0);
                            (prev_turn, prev_s, prev_p, needs_base)
                        })
                    });
                    if unclosed.is_some() {
                        core.save_target_checkpoints(&mut st, tc);
                    }
                    unclosed
                };
                if let Some((prev_turn, prev_s, prev_p, needs_base)) = flush_prev {
                    if needs_base {
                        let _ =
                            capture_target_checkpoint(core, TargetKey::Terminal(id), Some(0), None, None, true, false)
                                .await;
                    }
                    let _ = capture_target_checkpoint_with_session_turn(
                        core,
                        TargetKey::Terminal(id),
                        Some(prev_turn),
                        prev_s,
                        prev_p,
                        None,
                        false,
                        false,
                    )
                    .await;
                }

                let (needs_baseline, handoff, active_sid) = {
                    let mut st = core.lock();
                    let fg_pid = terminal_cli_fg_pid(&st, id);
                    let mut tc = core.target_checkpoints(&mut st, &addr);
                    tc.cli_kind = Some(source.into());
                    if let Some(pid) = fg_pid {
                        tc.cli_fg_pid = Some(pid);
                    }
                    if let Some(s) = sid {
                        tc.cli_session_id = Some(s);
                    }
                    if let Some(p) = tpath.or(pre_tpath) {
                        tc.cli_transcript_path = Some(p);
                    }
                    if let Some(ref pr) = prompt {
                        tc.active_turn_prompt = Some(pr.clone());
                    }
                    if let Some(s) = cur_sturn {
                        tc.active_session_turn = Some(s);
                    }
                    if tc.active_turn_num.is_none() {
                        let max_turn = tc.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0);
                        tc.active_turn_num = Some(max_turn + 1);
                    }
                    let handoff = zcode.then(|| tc.pending_handoff.take()).flatten();
                    if handoff.is_some() {
                        tc.pending_rollback_turn = None;
                    }
                    let active_sid = tc.cli_session_id.clone();
                    let needs = !tc.checkpoints.iter().any(|c| c.turn == 0);
                    core.save_target_checkpoints(&mut st, tc);
                    (needs, handoff, active_sid)
                };
                if needs_baseline {
                    let _ = capture_target_checkpoint(core, TargetKey::Terminal(id), Some(0), None, None, true, false)
                        .await;
                }
                let pair_ctx = core
                    .pair
                    .take_turn_context(core, &addr, active_sid.as_deref(), false, prompt.as_deref(), prompt.is_some())
                    .await;
                let combined_ctx = match (handoff, pair_ctx) {
                    (Some(h), Some(p)) => Some(format!("{h}\n\n{p}")),
                    (Some(h), None) => Some(h),
                    (None, Some(p)) => Some(p),
                    (None, None) => None,
                };
                if let Some(context) = combined_ctx {
                    return json!({
                        "injectSteps": [{
                            "hookSpecificOutput": {
                                "hookEventName": "UserPromptSubmit",
                                "additionalContext": context
                            }
                        }]
                    });
                }
            } else if phase == Some("post") {
                let (turn_num, prev_active_sturn, prompt_val, resolved_tpath) = {
                    let mut st = core.lock();
                    reset_if_new_cli_session(core, &mut st, id, &addr, &cwd, source, sid.as_deref());
                    let fg_pid = terminal_cli_fg_pid(&st, id);
                    let mut tc = core.target_checkpoints(&mut st, &addr);
                    tc.cli_kind = Some(source.into());
                    if let Some(pid) = fg_pid {
                        tc.cli_fg_pid = Some(pid);
                    }
                    if let Some(s) = sid.clone() {
                        tc.cli_session_id = Some(s);
                    }
                    if let Some(p) = tpath.clone() {
                        tc.cli_transcript_path = Some(p);
                    }
                    let turn_num = tc
                        .active_turn_num
                        .take()
                        .unwrap_or_else(|| tc.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0) + 1);
                    let prev_sturn = tc.active_session_turn.take();
                    let pr = tc.active_turn_prompt.take();
                    if !zcode
                        && tc.cli_transcript_path.is_none()
                        && let Some(ref s) = tc.cli_session_id
                        && let Some(found) = find_claude_session_file(&cwd, s)
                    {
                        tc.cli_transcript_path = Some(found.to_string_lossy().to_string());
                    }
                    let resolved_tpath = tc.cli_transcript_path.clone();
                    core.save_target_checkpoints(&mut st, tc);
                    (turn_num, prev_sturn, pr, resolved_tpath)
                };
                let (session_turn, parsed_prompt) =
                    match resolved_tpath.as_deref().map(PathBuf::from).filter(|p| p.is_file()) {
                        Some(p) => tokio::task::spawn_blocking(move || latest_transcript_user_turn("claude", &p))
                            .await
                            .unwrap_or((None, None)),
                        None => (None, None),
                    };
                let final_prompt =
                    if prev_active_sturn.is_some() && session_turn.is_some() && prev_active_sturn != session_turn {
                        prompt.or(parsed_prompt).or(prompt_val)
                    } else {
                        prompt.or(prompt_val).or(parsed_prompt)
                    };
                let _ = capture_target_checkpoint_with_session_turn(
                    core,
                    TargetKey::Terminal(id),
                    Some(turn_num),
                    session_turn,
                    final_prompt,
                    None,
                    false,
                    false,
                )
                .await;
            }
            json!({})
        }
        "codex" | "dsh" => {
            let hook_event =
                payload.get("hook_event_name").or_else(|| payload.get("hookEventName")).and_then(Value::as_str);
            let helper_prompt =
                payload.get("prompt").and_then(Value::as_str).is_some_and(is_codex_internal_helper_prompt)
                    || payload
                        .get("input-messages")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| arr.iter().filter_map(Value::as_str).any(is_codex_internal_helper_prompt));
            if phase == Some("posttool") {
                if source != "codex"
                    || hook_event.is_some_and(|e| !e.eq_ignore_ascii_case("PostToolUse"))
                    || helper_prompt
                {
                    return json!({});
                }
                let sid = payload
                    .get("session_id")
                    .or_else(|| payload.get("session-id"))
                    .or_else(|| payload.get("thread-id"))
                    .or_else(|| payload.get("conversation-id"))
                    .and_then(Value::as_str);
                if let Some(bound) = core.pair.take_mid_turn_bind_context(&addr, sid) {
                    return json!({
                        "injectSteps": [{
                            "hookSpecificOutput": {
                                "hookEventName": "PostToolUse",
                                "additionalContext": bound
                            }
                        }]
                    });
                }
                return json!({});
            }
            let is_post_compact = source == "codex"
                && (event == Some("PostCompact")
                    || phase == Some("postcompact")
                    || (phase != Some("pre") && hook_event == Some("PostCompact")));
            if is_post_compact {
                if hook_event.is_some_and(|e| e != "PostCompact") {
                    return json!({});
                }
                if helper_prompt {
                    return json!({});
                }
                let sid = payload
                    .get("session_id")
                    .or_else(|| payload.get("session-id"))
                    .or_else(|| payload.get("thread-id"))
                    .and_then(Value::as_str);
                core.pair.note_codex_post_compact(&addr, sid);
                core.drove.note_coordinator_post_compact(&addr, sid);
                return json!({});
            }
            if phase == Some("guard") {
                if let Some(bound) = core.pair.take_mid_turn_bind_context(&addr, None) {
                    return json!({
                        "injectSteps": [{
                            "hookSpecificOutput": {
                                "hookEventName": "PreToolUse",
                                "additionalContext": bound
                            }
                        }]
                    });
                }
                let tool = payload.get("tool_name").and_then(Value::as_str).unwrap_or("");
                if matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit")
                    && let Some(reminder) = core.pair.pre_tool_edit_reminder(&addr)
                {
                    return json!({
                        "injectSteps": [{
                            "hookSpecificOutput": {
                                "hookEventName": "PreToolUse",
                                "additionalContext": reminder
                            }
                        }]
                    });
                }
                return json!({});
            }
            if phase == Some("pre") {
                let sid = payload
                    .get("session_id")
                    .or_else(|| payload.get("session-id"))
                    .or_else(|| payload.get("thread-id"))
                    .and_then(Value::as_str);
                let prompt =
                    payload.get("prompt").and_then(Value::as_str).map(strip_h2_envelope).filter(|s| !s.is_empty());
                // Only a user submission may consume onboarding or switch the bound session.
                // Older clients omit the event name and send just the prompt and session ID.
                if source == "codex"
                    && (hook_event.is_some_and(|e| e != "UserPromptSubmit")
                        || prompt.as_deref().is_none_or(is_codex_internal_helper_prompt))
                {
                    return json!({});
                }
                let real_user_message = source == "dsh" || prompt.is_some();
                if let Some(pair_ctx) =
                    core.pair.take_turn_context(core, &addr, sid, false, prompt.as_deref(), real_user_message).await
                {
                    return json!({
                        "injectSteps": [{
                            "hookSpecificOutput": {
                                "hookEventName": "UserPromptSubmit",
                                "additionalContext": pair_ctx
                            }
                        }]
                    });
                }
            }
            json!({})
        }
        "codex-notify" => {
            let input_msgs = payload.get("input-messages").and_then(Value::as_array);
            if input_msgs.is_some_and(|arr| arr.iter().filter_map(Value::as_str).any(is_codex_internal_helper_prompt)) {
                return json!({});
            }
            let sid = payload
                .get("thread-id")
                .or_else(|| payload.get("session-id"))
                .or_else(|| payload.get("session_id"))
                .or_else(|| payload.get("conversation-id"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let turn_prompt = input_msgs
                .and_then(|arr| arr.last())
                .and_then(Value::as_str)
                .map(strip_h2_envelope)
                .filter(|s| !s.is_empty());

            let (needs_baseline, turn_num, effective_prompt, resolved_tpath) = {
                let mut st = core.lock();
                reset_if_new_cli_session(core, &mut st, id, &addr, &cwd, "codex", sid.as_deref());
                let fg_pid = terminal_cli_fg_pid(&st, id);
                let (started_ms, resumed) = st
                    .pty_reg
                    .terminals
                    .get(&id)
                    .map(|t| (t.program_started_ms.unwrap_or(0), terminal_active_resume_argv(t).is_some()))
                    .unwrap_or((0, false));
                let mut tc = core.target_checkpoints(&mut st, &addr);
                tc.cli_kind = Some("codex".into());
                if let Some(pid) = fg_pid {
                    tc.cli_fg_pid = Some(pid);
                }
                if let Some(ref s) = sid {
                    tc.cli_session_id = Some(s.clone());
                    if tc.cli_transcript_path.is_none()
                        && let Some(found) = find_codex_rollout_by_sid(&cwd, s)
                    {
                        tc.cli_transcript_path = Some(found.to_string_lossy().to_string());
                    }
                }
                if tc.cli_transcript_path.is_none()
                    && let Some(found) = discover_cli_transcript(
                        "codex",
                        &cwd,
                        if resumed { 0 } else { started_ms },
                        if resumed { None } else { fg_pid },
                        resumed,
                    )
                {
                    tc.cli_transcript_path = Some(found.to_string_lossy().to_string());
                }
                let needs_baseline = !tc.checkpoints.iter().any(|c| c.turn == 0);
                let turn_num = tc
                    .active_turn_num
                    .take()
                    .unwrap_or_else(|| tc.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0) + 1);
                tc.active_session_turn = None;
                let effective_prompt = turn_prompt.or_else(|| tc.active_turn_prompt.take());
                let resolved_tpath = tc.cli_transcript_path.clone();
                core.save_target_checkpoints(&mut st, tc);
                (needs_baseline, turn_num, effective_prompt, resolved_tpath)
            };
            if needs_baseline {
                let _ =
                    capture_target_checkpoint(core, TargetKey::Terminal(id), Some(0), None, None, true, false).await;
            }
            let (session_turn, parsed_prompt) =
                match resolved_tpath.as_deref().map(PathBuf::from).filter(|p| p.is_file()) {
                    Some(p) => tokio::task::spawn_blocking(move || latest_transcript_user_turn("codex", &p))
                        .await
                        .unwrap_or((None, None)),
                    None => (None, None),
                };
            let final_prompt = effective_prompt.or(parsed_prompt);
            let already_captured = {
                let mut st = core.lock();
                let tc = core.target_checkpoints(&mut st, &addr);
                has_captured_session_turn(&tc.checkpoints, session_turn, final_prompt.as_deref())
            };
            if !already_captured {
                let _ = capture_target_checkpoint_with_session_turn(
                    core,
                    TargetKey::Terminal(id),
                    Some(turn_num),
                    session_turn,
                    final_prompt,
                    None,
                    true,
                    false,
                )
                .await;
            }
            json!({})
        }
        "agy" => {
            let cid = payload.get("conversationId").and_then(Value::as_str).map(str::to_string);
            let tpath = payload.get("transcriptPath").and_then(Value::as_str).map(str::to_string);
            let user_input =
                payload.get("lastUserInput").and_then(Value::as_str).map(strip_h2_envelope).filter(|s| !s.is_empty());
            let evt = event.or_else(|| payload.get("hookEventName").and_then(Value::as_str)).unwrap_or("");

            match evt {
                "SessionStart" => {
                    let (handoff, rollback_turn) = {
                        let mut st = core.lock();
                        reset_if_new_cli_session(core, &mut st, id, &addr, &cwd, "agy", cid.as_deref());
                        let fg_pid = terminal_cli_fg_pid(&st, id);
                        let mut tc = core.target_checkpoints(&mut st, &addr);
                        tc.cli_kind = Some("agy".into());
                        if let Some(pid) = fg_pid {
                            tc.cli_fg_pid = Some(pid);
                        }
                        if let Some(ref c) = cid {
                            tc.cli_session_id = Some(c.clone());
                        }
                        if let Some(ref p) = tpath {
                            tc.cli_transcript_path = Some(p.clone());
                        } else if let Some(ref c) = tc.cli_session_id
                            && let Some(found) = find_agy_transcript_by_cid(c)
                        {
                            tc.cli_transcript_path = Some(found.to_string_lossy().to_string());
                        }
                        let handoff = tc.pending_handoff.take();
                        let rb_turn = tc.pending_rollback_turn.take();
                        core.save_target_checkpoints(&mut st, tc);
                        (handoff, rb_turn)
                    };
                    if let Some(h) = handoff {
                        let k = rollback_turn.unwrap_or(0);
                        return json!({
                            "injectSteps": [{
                                "systemMessage": {
                                    "systemMessage": h,
                                    "metadata": {
                                        "user_markdown": format!("⏪ **Rolled back to turn {k}** (workspace files and turns 1..{k} context restored)")
                                    }
                                }
                            }]
                        });
                    }
                    json!({})
                }
                "PreInvocation" => {
                    let pre_tpath = {
                        let mut st = core.lock();
                        reset_if_new_cli_session(core, &mut st, id, &addr, &cwd, "agy", cid.as_deref());
                        let tc = core.target_checkpoints(&mut st, &addr);
                        tpath.clone().or(tc.cli_transcript_path).or_else(|| {
                            cid.as_deref()
                                .or(tc.cli_session_id.as_deref())
                                .and_then(find_agy_transcript_by_cid)
                                .map(|p| p.to_string_lossy().to_string())
                        })
                    };
                    let (cur_sturn, cur_tprompt) = match pre_tpath.as_deref().map(PathBuf::from).filter(|p| p.is_file())
                    {
                        Some(p) => tokio::task::spawn_blocking(move || latest_transcript_user_turn("agy", &p))
                            .await
                            .unwrap_or((None, None)),
                        None => (None, None),
                    };
                    let incoming_prompt = user_input.clone().or(cur_tprompt);

                    // If an earlier user turn remained unclosed (e.g. a background command kept `fullyIdle == false`
                    // or a follow-up message was queued mid-turn) and a new user turn has now started, snapshot the
                    // previous turn before the model executes the new turn's tools.
                    let flush_prev = {
                        let mut st = core.lock();
                        let mut tc = core.target_checkpoints(&mut st, &addr);
                        let unclosed = tc.active_turn_num.and_then(|prev_turn| {
                            let sturn_advanced = match (tc.active_session_turn, cur_sturn) {
                                (Some(prev_s), Some(cur_s)) => cur_s > prev_s,
                                _ => false,
                            };
                            let prompt_advanced = (tc.active_session_turn.is_none() || cur_sturn.is_none())
                                && match (tc.active_turn_prompt.as_deref(), incoming_prompt.as_deref()) {
                                    (Some(prev_p), Some(new_p)) => prev_p != new_p,
                                    _ => false,
                                };
                            (sturn_advanced || prompt_advanced).then(|| {
                                let prev_s = tc.active_session_turn.take();
                                let prev_p = tc.active_turn_prompt.take();
                                tc.active_turn_num = None;
                                let needs_base = !tc.checkpoints.iter().any(|c| c.turn == 0);
                                (prev_turn, prev_s, prev_p, needs_base)
                            })
                        });
                        if unclosed.is_some() {
                            core.save_target_checkpoints(&mut st, tc);
                        }
                        unclosed
                    };
                    if let Some((prev_turn, prev_s, prev_p, needs_base)) = flush_prev {
                        if needs_base {
                            let _ = capture_target_checkpoint(
                                core,
                                TargetKey::Terminal(id),
                                Some(0),
                                None,
                                None,
                                true,
                                false,
                            )
                            .await;
                        }
                        let _ = capture_target_checkpoint_with_session_turn(
                            core,
                            TargetKey::Terminal(id),
                            Some(prev_turn),
                            prev_s,
                            prev_p,
                            None,
                            false,
                            false,
                        )
                        .await;
                    }

                    let needs_baseline = {
                        let mut st = core.lock();
                        let fg_pid = terminal_cli_fg_pid(&st, id);
                        let mut tc = core.target_checkpoints(&mut st, &addr);
                        tc.cli_kind = Some("agy".into());
                        if let Some(pid) = fg_pid {
                            tc.cli_fg_pid = Some(pid);
                        }
                        if let Some(ref c) = cid {
                            tc.cli_session_id = Some(c.clone());
                        }
                        if let Some(p) = tpath.or(pre_tpath) {
                            tc.cli_transcript_path = Some(p);
                        }
                        let existing_same_sturn = cur_sturn.filter(|&s| s > 0).and_then(|s| {
                            tc.checkpoints
                                .iter()
                                .rev()
                                .find(|c| c.turn > 0 && !c.is_manual_bookmark())
                                .filter(|c| c.session_turn == Some(s))
                                .map(|c| c.turn)
                        });
                        if tc.active_turn_num.is_none()
                            || (tc.active_turn_prompt.is_none()
                                && tc.active_session_turn.is_none()
                                && existing_same_sturn.is_some())
                        {
                            let next_turn = existing_same_sturn
                                .unwrap_or_else(|| tc.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0) + 1);
                            tc.active_turn_num = Some(next_turn);
                            tc.active_session_turn = cur_sturn;
                            if incoming_prompt.is_some() {
                                tc.active_turn_prompt = incoming_prompt.clone();
                            }
                        } else {
                            if tc.active_session_turn.is_none() && cur_sturn.is_some() {
                                tc.active_session_turn = cur_sturn;
                            }
                            if tc.active_turn_prompt.is_none() && incoming_prompt.is_some() {
                                tc.active_turn_prompt = incoming_prompt.clone();
                            }
                        }
                        let needs = !tc.checkpoints.iter().any(|c| c.turn == 0);
                        core.save_target_checkpoints(&mut st, tc);
                        needs
                    };
                    if needs_baseline {
                        let _ =
                            capture_target_checkpoint(core, TargetKey::Terminal(id), Some(0), None, None, true, false)
                                .await;
                    }
                    let active_cid = cid.or_else(|| {
                        let mut st = core.lock();
                        core.target_checkpoints(&mut st, &addr).cli_session_id
                    });
                    // PreInvocation fires on every tool step / background wakeup inside one user turn
                    // (Antigravity): honor `invocationNum == 0` as a guaranteed new user turn start,
                    // while deduping mid-turn follow-ups (`invocationNum > 0`) unless newly bound or urgent.
                    let invocation_num = payload.get("invocationNum").and_then(Value::as_u64);
                    if let Some(pair_ctx) = core
                        .pair
                        .take_pre_invocation_context(
                            core,
                            &addr,
                            active_cid.as_deref(),
                            cur_sturn,
                            invocation_num,
                            incoming_prompt.as_deref(),
                        )
                        .await
                    {
                        return json!({
                            "injectSteps": [{
                                "systemMessage": {
                                    "systemMessage": pair_ctx
                                }
                            }]
                        });
                    }
                    json!({})
                }
                "Stop" => {
                    let fully_idle = payload.get("fullyIdle").and_then(Value::as_bool);
                    if fully_idle == Some(false) {
                        return json!({});
                    }
                    let pre_stop_tpath = {
                        let mut st = core.lock();
                        reset_if_new_cli_session(core, &mut st, id, &addr, &cwd, "agy", cid.as_deref());
                        let tc = core.target_checkpoints(&mut st, &addr);
                        tpath.clone().or(tc.cli_transcript_path).or_else(|| {
                            cid.as_deref()
                                .or(tc.cli_session_id.as_deref())
                                .and_then(find_agy_transcript_by_cid)
                                .map(|p| p.to_string_lossy().to_string())
                        })
                    };
                    let (session_turn, parsed_prompt) =
                        match pre_stop_tpath.as_deref().map(PathBuf::from).filter(|p| p.is_file()) {
                            Some(p) => tokio::task::spawn_blocking(move || latest_transcript_user_turn("agy", &p))
                                .await
                                .unwrap_or((None, None)),
                            None => (None, None),
                        };
                    let (turn_num, prev_active_sturn, saved_prompt, needs_baseline) = {
                        let mut st = core.lock();
                        let fg_pid = terminal_cli_fg_pid(&st, id);
                        let mut tc = core.target_checkpoints(&mut st, &addr);
                        tc.cli_kind = Some("agy".into());
                        if let Some(pid) = fg_pid {
                            tc.cli_fg_pid = Some(pid);
                        }
                        if let Some(ref c) = cid {
                            tc.cli_session_id = Some(c.clone());
                        }
                        if let Some(p) = tpath.or(pre_stop_tpath) {
                            tc.cli_transcript_path = Some(p);
                        }
                        let existing_same_sturn = session_turn.filter(|&s| s > 0).and_then(|s| {
                            tc.checkpoints
                                .iter()
                                .rev()
                                .find(|c| c.turn > 0 && !c.is_manual_bookmark())
                                .filter(|c| c.session_turn == Some(s))
                                .map(|c| c.turn)
                        });
                        let turn_num = tc
                            .active_turn_num
                            .take()
                            .or(existing_same_sturn)
                            .unwrap_or_else(|| tc.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0) + 1);
                        let prev_sturn = tc.active_session_turn.take();
                        let pr = tc.active_turn_prompt.take();
                        let needs_base = !tc.checkpoints.iter().any(|c| c.turn == 0);
                        core.save_target_checkpoints(&mut st, tc);
                        (turn_num, prev_sturn, pr, needs_base)
                    };
                    if needs_baseline {
                        let _ =
                            capture_target_checkpoint(core, TargetKey::Terminal(id), Some(0), None, None, true, false)
                                .await;
                    }
                    let final_prompt =
                        if prev_active_sturn.is_some() && session_turn.is_some() && prev_active_sturn != session_turn {
                            user_input.or(parsed_prompt).or(saved_prompt)
                        } else {
                            user_input.or(saved_prompt).or(parsed_prompt)
                        };
                    let _ = capture_target_checkpoint_with_session_turn(
                        core,
                        TargetKey::Terminal(id),
                        Some(turn_num),
                        session_turn,
                        final_prompt,
                        None,
                        false,
                        false,
                    )
                    .await;
                    json!({})
                }
                _ => json!({}),
            }
        }
        _ => json!({}),
    }
}
