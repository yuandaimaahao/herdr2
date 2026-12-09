//! Pair Mode sub-agent liveness & post-turn telemetry: stall watchdog, CLI extraction, token accounting.

use super::types::PairTokenUsage;
use super::{
    DEAD_STALL_WATCHDOG_SECS, DispatchFinalizeCtx, LIVENESS_HEARTBEAT_SECS, SubTurnOutcome, is_pty_sub_healthy,
    is_sub_target_live,
};
use crate::permissions::{PublicPermission, PublicPermissionOption, PublicQuestion, PublicQuestionItem};
use crate::runtime::{Core, TargetKey};
use crate::transcript::Entry;
use crate::wait::{WaitResult, WaitSpec};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
struct SubActivityWatermark {
    transcript_entries: usize,
    last_entry_bytes: usize,
    last_entry_ts: u64,
    usage_tokens: u64,
    status_ms: Option<u64>,
    pty_printed: u64,
    pty_output_elapsed_ms: Option<u64>,
}

fn sample_sub_activity(core: &Core, target: TargetKey, after_turn: u64) -> (SubActivityWatermark, Option<u32>) {
    let usage_tok = match target {
        TargetKey::Agent(id) => {
            let map = core.pair.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
            map.get(&(id, after_turn.saturating_add(1)))
                .or_else(|| map.get(&(id, after_turn)))
                .map_or(0, |o| o.usage.input_tokens + o.usage.output_tokens + o.usage.context_used)
        }
        TargetKey::Terminal(_) => 0,
    };
    let st = core.lock();
    match target {
        TargetKey::Agent(id) => {
            let (entries_len, last_bytes, last_ts) = st
                .transcripts
                .get(&id)
                .map(|tr| {
                    let entries = tr.entries();
                    let last = entries.last();
                    let bytes = last.map_or(0, |e| match e {
                        Entry::Assistant { text, .. }
                        | Entry::Thought { text, .. }
                        | Entry::User { text, .. }
                        | Entry::Stderr { text, .. } => text.len(),
                        Entry::ToolCall { title, detail, status, .. } => {
                            title.len() + detail.as_ref().map_or(0, String::len) + status.len()
                        }
                        Entry::Plan { items, .. } => items.len(),
                        Entry::Error { message, .. } => message.len(),
                        _ => 0,
                    });
                    let ts = last.map_or(0, Entry::ts_ms);
                    (entries.len(), bytes, ts)
                })
                .unwrap_or((0, 0, 0));
            let a = st.reg.agents.get(&id);
            let pid = a.and_then(|a| a.pid);
            let status_ms = a.and_then(|a| a.status_ms);
            (
                SubActivityWatermark {
                    transcript_entries: entries_len,
                    last_entry_bytes: last_bytes,
                    last_entry_ts: last_ts,
                    usage_tokens: usage_tok,
                    status_ms,
                    pty_printed: 0,
                    pty_output_elapsed_ms: None,
                },
                pid,
            )
        }
        TargetKey::Terminal(id) => {
            let t = st.pty_reg.terminals.get(&id);
            let pid = t.and_then(|t| t.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok()).or(t.pid));
            let out_seq = st.output_seq.get(&id).copied().unwrap_or(0);
            let status_ms = t.and_then(|t| t.status_ms);
            let out_age = st.last_output.get(&id).map(|inst| inst.elapsed().as_millis() as u64);
            (
                SubActivityWatermark {
                    transcript_entries: 0,
                    last_entry_bytes: 0,
                    last_entry_ts: 0,
                    usage_tokens: 0,
                    status_ms,
                    pty_printed: out_seq,
                    pty_output_elapsed_ms: out_age,
                },
                pid,
            )
        }
    }
}

fn pid_has_active_children(pid: Option<u32>) -> bool {
    let Some(root_pid) = pid.filter(|&p| p > 0) else {
        return false;
    };
    #[cfg(target_os = "linux")]
    {
        let tasks_dir = format!("/proc/{root_pid}/task");
        if let Ok(entries) = std::fs::read_dir(tasks_dir) {
            for ent in entries.flatten() {
                if let Ok(children) = std::fs::read_to_string(ent.path().join("children"))
                    && children.split_whitespace().next().is_some()
                {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root_pid;
        false
    }
}

/// Pair liveness waiter: no total cap while actively working (stall clock resets on any activity;
/// `--timeout` is an inactivity window; default mode waits `DEAD_STALL_WATCHDOG_SECS` of dead silence).
pub(crate) async fn wait_while_sub_working(ctx: &DispatchFinalizeCtx) -> WaitResult {
    let explicit_stall = (ctx.stall_timeout_secs > 0.0).then(|| Duration::from_secs_f64(ctx.stall_timeout_secs));
    let stall_limit = explicit_stall.unwrap_or(Duration::from_secs(DEAD_STALL_WATCHDOG_SECS));
    let base_slice = match explicit_stall {
        Some(d) => d.min(Duration::from_secs(LIVENESS_HEARTBEAT_SECS)),
        None => Duration::from_secs(LIVENESS_HEARTBEAT_SECS),
    };
    let waiter = TargetKey::parse(&ctx.main_addr);
    let (mut prev_mark, _) = sample_sub_activity(&ctx.core, ctx.sub_target, ctx.after_turn);
    let mut initial_pty_seq = prev_mark.pty_printed;
    let mut last_progress_at = Instant::now();
    let mut current_after_turn = ctx.after_turn;
    let mut ai_working_continuations = 0u32;
    let (_, mut seen_steer_gen, _) = ctx.core.pair.steer_state(&ctx.main_addr);

    loop {
        let unreported_pty = match ctx.sub_target {
            TargetKey::Terminal(tid) => ctx.core.lock().pty_reg.terminals.get(&tid).is_some_and(|t| !t.reported),
            TargetKey::Agent(_) => false,
        };
        let slice_dur = if unreported_pty { base_slice.min(Duration::from_millis(1200)) } else { base_slice };
        let wait_res = ctx
            .core
            .wait(
                ctx.sub_target,
                WaitSpec { output: None, timeout: Some(slice_dur), after_turn: Some(current_after_turn) },
                waiter,
            )
            .await;

        if wait_res.ended || wait_res.reason != "timeout" {
            // Wait out any in-flight interrupt-mode steer instead of finalizing prematurely.
            let (mut steer_in_flight, mut steer_gen, mut steer_turn) = ctx.core.pair.steer_state(&ctx.main_addr);
            if steer_in_flight > 0 {
                let steer_deadline = Instant::now() + Duration::from_secs(5);
                while steer_in_flight > 0 && Instant::now() < steer_deadline {
                    if !is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    (steer_in_flight, steer_gen, steer_turn) = ctx.core.pair.steer_state(&ctx.main_addr);
                }
            }
            if steer_gen != seen_steer_gen && is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv) {
                seen_steer_gen = steer_gen;
                if let Some(t) = steer_turn {
                    current_after_turn = current_after_turn.max(t);
                }
                // Wider resume window (hooked CLIs take ~2s to surface the steered turn).
                let resume_deadline = Instant::now() + Duration::from_millis(3000);
                while Instant::now() < resume_deadline {
                    let (working_now, turn_now) = {
                        let st = ctx.core.lock();
                        match ctx.sub_target {
                            TargetKey::Terminal(tid) => {
                                let t = st.pty_reg.terminals.get(&tid);
                                (
                                    t.and_then(|t| t.status.as_ref()).is_some_and(|s| s.state == "working"),
                                    t.map_or(current_after_turn, |t| t.turn),
                                )
                            }
                            TargetKey::Agent(aid) => {
                                let x = st.reg.agents.get(&aid);
                                (
                                    x.and_then(|x| x.status.as_ref()).is_some_and(|s| s.state == "working"),
                                    x.map_or(current_after_turn, |x| x.turn),
                                )
                            }
                        }
                    };
                    if working_now || turn_now > current_after_turn {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let (cur_mark, _) = sample_sub_activity(&ctx.core, ctx.sub_target, current_after_turn);
                prev_mark = cur_mark;
                initial_pty_seq = prev_mark.pty_printed;
                last_progress_at = Instant::now();
                continue;
            }

            // False-idle arbitration: Nano AI verdict for a briefly-silent unhooked CLI.
            if let TargetKey::Terminal(tid) = ctx.sub_target
                && wait_res.status.as_deref() == Some("idle")
                && ai_working_continuations < 6
                && ctx.core.ai.status_arbitration_enabled()
            {
                let (unhooked, raw_title, tail_lines, cur_turn) = {
                    let st = ctx.core.lock();
                    let kind = st
                        .pty_reg
                        .terminals
                        .get(&tid)
                        .map(|t| crate::pty_adapters::PtyCliKind::detect(&t.argv))
                        .unwrap_or(crate::pty_adapters::PtyCliKind::Generic);
                    let is_unhooked = !matches!(
                        kind,
                        crate::pty_adapters::PtyCliKind::Claude
                            | crate::pty_adapters::PtyCliKind::Codex
                            | crate::pty_adapters::PtyCliKind::Agy
                            | crate::pty_adapters::PtyCliKind::Dsh
                    );
                    let title = st.pty_reg.terminals.get(&tid).map(|t| t.title.clone()).unwrap_or_default();
                    let turn = st.pty_reg.terminals.get(&tid).map_or(current_after_turn, |t| t.turn);
                    let lines: Vec<String> = st
                        .screens
                        .get(&tid)
                        .map(|s| {
                            let txt = crate::stitch::text(&s.screen_rows());
                            let all: Vec<String> = txt.lines().map(str::to_string).collect();
                            all[all.len().saturating_sub(20)..].to_vec()
                        })
                        .unwrap_or_default();
                    (is_unhooked, title, lines, turn)
                };
                if unhooked && !tail_lines.is_empty() {
                    let verdict = crate::ai::classify_terminal_state(
                        &ctx.core.ai,
                        crate::ai::ClassifyTerminalStateParams {
                            on: None,
                            program: Some(ctx.sub_agent_name.clone()),
                            raw_title,
                            tail_lines,
                            last_user_prompt: Some(ctx.task_title.clone()),
                            language: None,
                        },
                    )
                    .await;
                    if verdict.accepted && verdict.state.as_deref() == Some("working") {
                        ai_working_continuations += 1;
                        current_after_turn = cur_turn;
                        last_progress_at = Instant::now();
                        tokio::time::sleep(Duration::from_millis(800)).await;
                        continue;
                    }
                }
            }
            return wait_res;
        }

        let live = is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv);
        if !live {
            return wait_res;
        }

        let (cur_mark, sub_pid) = sample_sub_activity(&ctx.core, ctx.sub_target, ctx.after_turn);

        // Unhooked CLI PTY sub-agents never emit OSC 7501: settle after output + 2.2s quiet + no children.
        if let TargetKey::Terminal(tid) = ctx.sub_target
            && unreported_pty
            && cur_mark.pty_printed > initial_pty_seq
            && cur_mark.pty_output_elapsed_ms.is_some_and(|ms| ms >= 2200)
            && !pid_has_active_children(sub_pid)
            && !is_hooked_cli(ctx, tid)
        {
            if ai_working_continuations < 6 && ctx.core.ai.status_arbitration_enabled() {
                let (raw_title, tail_lines) = {
                    let st = ctx.core.lock();
                    let title = st.pty_reg.terminals.get(&tid).map(|t| t.title.clone()).unwrap_or_default();
                    let lines: Vec<String> = st
                        .screens
                        .get(&tid)
                        .map(|s| {
                            let txt = crate::stitch::text(&s.screen_rows());
                            let all: Vec<String> = txt.lines().map(str::to_string).collect();
                            all[all.len().saturating_sub(20)..].to_vec()
                        })
                        .unwrap_or_default();
                    (title, lines)
                };
                if !tail_lines.is_empty() {
                    let verdict = crate::ai::classify_terminal_state(
                        &ctx.core.ai,
                        crate::ai::ClassifyTerminalStateParams {
                            on: None,
                            program: Some(ctx.sub_agent_name.clone()),
                            raw_title,
                            tail_lines,
                            last_user_prompt: Some(ctx.task_title.clone()),
                            language: None,
                        },
                    )
                    .await;
                    if verdict.accepted && verdict.state.as_deref() == Some("working") {
                        ai_working_continuations += 1;
                        initial_pty_seq = cur_mark.pty_printed;
                        prev_mark = cur_mark;
                        last_progress_at = Instant::now();
                        continue;
                    }
                }
            }
            return ctx.core.wait_result(ctx.sub_target, true, "status", Some(Some("idle".into())));
        }

        let pty_recently_printed =
            cur_mark.pty_output_elapsed_ms.is_some_and(|ms| Duration::from_millis(ms) < slice_dur);
        let mark_advanced = cur_mark.transcript_entries != prev_mark.transcript_entries
            || cur_mark.last_entry_bytes != prev_mark.last_entry_bytes
            || cur_mark.last_entry_ts != prev_mark.last_entry_ts
            || cur_mark.usage_tokens != prev_mark.usage_tokens
            || cur_mark.status_ms != prev_mark.status_ms
            || cur_mark.pty_printed != prev_mark.pty_printed
            || pty_recently_printed;

        if mark_advanced {
            prev_mark = cur_mark;
            last_progress_at = Instant::now();
            continue;
        }

        // Default mode: a live child subprocess (quiet `cargo test`) counts as active work.
        if explicit_stall.is_none() && pid_has_active_children(sub_pid) {
            last_progress_at = Instant::now();
            continue;
        }

        if last_progress_at.elapsed() >= stall_limit {
            return wait_res;
        }
    }
}

/// Live hooked CLI (claude/codex/agy/dsh, no custom argv); never quiet-settle before hooks fire.
fn is_hooked_cli(ctx: &DispatchFinalizeCtx, tid: u32) -> bool {
    use crate::pty_adapters::PtyCliKind::{self, Agy, Claude, Codex, Dsh};
    !ctx.custom_argv
        && ctx
            .core
            .lock()
            .pty_reg
            .terminals
            .get(&tid)
            .is_some_and(|t| matches!(PtyCliKind::detect(&t.argv), Claude | Codex | Agy | Dsh))
}

/// Post-turn reply / permission-question synthesis / liveness / tokens for a PTY CLI sub-agent (`t*`).
pub(crate) async fn extract_cli_sub_post_turn(
    ctx: &DispatchFinalizeCtx,
    sub_tid: u32,
    wait_res: &WaitResult,
    is_timeout: bool,
) -> (
    String,
    Option<PublicPermission>,
    Option<PublicQuestion>,
    bool,
    Option<crate::acp::proto::AcpContextUsage>,
    SubTurnOutcome,
    Vec<crate::transcript::Entry>,
) {
    // Brief flush window if the PTY just exited.
    let just_exited = ctx.core.lock().pty_reg.terminals.get(&sub_tid).is_some_and(|t| !t.is_live());
    if just_exited {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let (
        snap_opt,
        pinned_tr_path,
        pinned_kind,
        raw_screen,
        raw_title,
        sub_live,
        existing_status,
        status_msg,
        exit_code,
        exit_signal,
        last_interrupt_ms,
    ) = {
        let mut st = ctx.core.lock();
        let screen_txt = st
            .screens
            .get(&sub_tid)
            .map(|s| crate::stitch::text(&s.screen_rows()))
            .filter(|s| !s.trim().is_empty())
            .or_else(|| ctx.core.screen_text(&st, sub_tid))
            .unwrap_or_default();
        let (snap, tr_path, tr_kind) = if let Some(t) = st.pty_reg.terminals.get(&sub_tid).cloned() {
            let mut s = crate::pty_transcript::snapshot_from_terminal(&t, None);
            crate::pty_transcript::populate_session_affinity(&mut s, &t.address, &ctx.core, &mut st);
            let tc = ctx.core.target_checkpoints(&mut st, &t.address);
            if s.agent_hint.is_none() {
                s.agent_hint = tc.cli_kind.clone();
            }
            (Some(s), tc.cli_transcript_path, tc.cli_kind)
        } else {
            (None, None, None)
        };
        let t = st.pty_reg.terminals.get(&sub_tid);
        let live = t.is_some_and(|t| is_pty_sub_healthy(t, ctx.custom_argv));
        let title = t.map(|t| t.title.clone()).unwrap_or_default();
        let st_state = t.and_then(|t| t.status.as_ref().map(|s| s.state.clone()));
        let st_msg = t.and_then(|t| t.status.as_ref().map(|s| s.msg.clone())).unwrap_or_default();
        let e_code = t.and_then(|t| t.exit_code);
        let e_sig = t.and_then(|t| t.signal);
        let int_ms = st.pty_interrupted_ms.get(&sub_tid).copied();
        (snap, tr_path, tr_kind, screen_txt, title, live, st_state, st_msg, e_code, e_sig, int_ms)
    };

    // 1. Prefer deterministic structured JSONL transcript extraction (claude/codex/agy/qwen/grok/pi/cursor/zcode).
    let mut transcript_reply: Option<String> = None;
    let mut summary_reply_hint: Option<String> = None;
    let mut post_ctx_usage: Option<crate::acp::proto::AcpContextUsage> = None;
    let mut turn_entries: Vec<crate::transcript::Entry> = Vec::new();
    let tok_tr_path = pinned_tr_path.clone();
    let tok_kind = pinned_kind.clone();
    let tok_snap = snap_opt.clone();
    if snap_opt.is_some() || pinned_tr_path.is_some() {
        let created_floor = ctx.created_ms.saturating_sub(2_000);
        let agent_name_fallback = ctx.sub_agent_name.clone();
        // Claude's `Stop` hook (and Codex's `notify` hook) can wake `wait_while_sub_working` a few
        // milliseconds before the CLI flushes its final assistant message + turn-end marker to the
        // session JSONL. Wait briefly for the turn-end marker so `sub_reply` never misses the tail.
        if !is_timeout && sub_live {
            let flush_kind = pinned_kind
                .clone()
                .or_else(|| snap_opt.as_ref().and_then(|s| s.agent_hint.clone()))
                .unwrap_or_else(|| agent_name_fallback.clone());
            if cli_supports_turn_end_marker(&flush_kind) {
                let flush_path = pinned_tr_path.clone().map(PathBuf::from).or_else(|| {
                    let snap = snap_opt.as_ref()?;
                    let k = flush_kind.trim().to_ascii_lowercase();
                    crate::pty_transcript::discover_cli_transcript(
                        &k,
                        &snap.cwd,
                        snap.started_ms,
                        snap.fg_pid,
                        snap.resumed,
                    )
                });
                if let Some(fp) = flush_path {
                    wait_for_cli_transcript_flush(&fp, &flush_kind, created_floor).await;
                }
            }
        }
        if let Ok((entries, meta)) = tokio::task::spawn_blocking(move || {
            if let Some(ref tp) = pinned_tr_path {
                let p = Path::new(tp);
                if p.is_file() {
                    let hint = pinned_kind.as_deref().or(Some(agent_name_fallback.as_str()));
                    let res = crate::pty_transcript::extract_transcript_from_path(p, hint);
                    if !res.0.is_empty() || res.1.is_some() {
                        return res;
                    }
                }
            }
            match snap_opt {
                Some(snap) => crate::pty_transcript::extract_transcript(&snap),
                None => (Vec::new(), None),
            }
        })
        .await
        {
            if let Some(m) = meta {
                post_ctx_usage = m.context_usage;
            }
            let recent_assistant: Vec<&str> = entries
                .iter()
                .rev()
                .take_while(|e| !matches!(e, Entry::User { .. }))
                .filter_map(|e| match e {
                    Entry::Assistant { text, ts_ms, .. }
                        if !text.trim().is_empty() && (*ts_ms == 0 || *ts_ms >= created_floor) =>
                    {
                        Some(text.trim())
                    }
                    _ => None,
                })
                .collect();
            if !recent_assistant.is_empty() {
                // Reverse-chronological: index 0 is the final assistant block (concise summary source).
                summary_reply_hint = Some(recent_assistant[0].to_string());
                let mut chronological = recent_assistant;
                chronological.reverse();
                transcript_reply = Some(chronological.join("\n\n"));
            }
            turn_entries = entries;
        }
    }

    // 2. Arbitrate interactive `blocked` prompts on live CLI sub-agents (`[y/n]` or questions).
    let mut pending_perm: Option<PublicPermission> = None;
    let mut pending_q: Option<PublicQuestion> = None;
    let mut effective_blocked =
        wait_res.status.as_deref() == Some("blocked") || existing_status.as_deref() == Some("blocked");
    let mut blocked_kind: Option<String> = None;
    let mut blocked_summary: Option<String> = (!status_msg.trim().is_empty()).then(|| status_msg.clone());
    let mut inferred_keys: (Option<String>, Option<String>) = (None, None);

    if !is_timeout && sub_live {
        let lines: Vec<String> = raw_screen.lines().map(str::to_string).collect();
        let tail_lines = lines[lines.len().saturating_sub(20)..].to_vec();
        if !tail_lines.is_empty() && ctx.core.ai.status_arbitration_enabled() {
            let verdict = crate::ai::classify_terminal_state(
                &ctx.core.ai,
                crate::ai::ClassifyTerminalStateParams {
                    on: None,
                    program: Some(ctx.sub_agent_name.clone()),
                    raw_title,
                    tail_lines,
                    last_user_prompt: Some(ctx.task_title.clone()),
                    language: None,
                },
            )
            .await;
            if verdict.accepted && verdict.state.as_deref() == Some("blocked") {
                effective_blocked = true;
                blocked_kind = verdict.kind;
                if verdict.summary.is_some() {
                    blocked_summary = verdict.summary;
                }
                inferred_keys = (verdict.approve_key, verdict.deny_key);
            }
        }
        // Heuristic `[y/n]` fallback when Core AI is disabled/unconfigured.
        if inferred_keys.0.is_none() {
            let bottom = crate::ai::strip_tui_chrome_fallback(&raw_screen, 6);
            let last_lower =
                bottom.lines().last().unwrap_or("").trim_end_matches([':', '>', '?', ' ']).to_ascii_lowercase();
            let bottom_lower = bottom.to_ascii_lowercase();
            let trailing_yn = last_lower.ends_with("[y/n]") || last_lower.ends_with("(y/n)");
            if trailing_yn || (effective_blocked && (bottom_lower.contains("[y/n]") || bottom_lower.contains("(y/n)")))
            {
                effective_blocked = true;
                blocked_kind.get_or_insert_with(|| "permission".into());
                inferred_keys = (Some("y".into()), Some("n".into()));
            }
        }
    }

    if !is_timeout && sub_live && effective_blocked {
        let prompt_desc = blocked_summary.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
            let tail = crate::ai::strip_tui_chrome_fallback(&raw_screen, 4);
            if tail.is_empty() {
                format!("CLI sub-agent {} is awaiting interactive input", ctx.sub_addr)
            } else {
                tail.lines().last().unwrap_or("Awaiting confirmation").chars().take(120).collect()
            }
        });
        let req_id = format!("pty-{}", ctx.dispatch_id);
        if blocked_kind.as_deref() == Some("question") {
            let pq = PublicQuestion {
                request_id: req_id,
                session_id: ctx.sub_addr.clone(),
                tool_call_id: None,
                title: prompt_desc.clone(),
                questions: vec![PublicQuestionItem {
                    id: "answer".into(),
                    header: None,
                    question: prompt_desc,
                    multi_select: false,
                    required: true,
                    allow_custom: true,
                    custom_field_id: None,
                    other_sentinel: None,
                    field_type: "text".into(),
                    default_value: None,
                    options: Vec::new(),
                }],
            };
            if let Some(t) = ctx.core.lock().pty_reg.terminals.get_mut(&sub_tid) {
                t.pending_question = Some(pq.clone());
            }
            pending_q = Some(pq);
        } else {
            let mut options = Vec::new();
            if let Some(ref ok_k) = inferred_keys.0 {
                options.push(PublicPermissionOption {
                    option_id: ok_k.clone(),
                    name: format!("Approve ({ok_k})"),
                    kind: "allow_once".into(),
                });
            }
            if let Some(ref no_k) = inferred_keys.1 {
                options.push(PublicPermissionOption {
                    option_id: no_k.clone(),
                    name: format!("Deny ({no_k})"),
                    kind: "reject_once".into(),
                });
            }
            let pp = PublicPermission {
                request_id: req_id,
                session_id: ctx.sub_addr.clone(),
                title: prompt_desc,
                kind: blocked_kind.or_else(|| Some("permission".into())),
                options,
            };
            if let Some(t) = ctx.core.lock().pty_reg.terminals.get_mut(&sub_tid) {
                t.pending_permission = Some(pp.clone());
                t.pending_perm_keys = Some(inferred_keys);
            }
            pending_perm = Some(pp);
        }
    }

    // 3. Fallback to Core AI `pair_cli_digest` / TUI-chrome stripper without a JSONL transcript.
    let mut outcome = SubTurnOutcome { summary_reply: summary_reply_hint, ..SubTurnOutcome::default() };

    // 3b. Deterministic CLI JSONL token telemetry (Claude chunk dedupe / Codex token_count), merged in.
    let token_path: Option<PathBuf> = tok_tr_path.map(PathBuf::from).or_else(|| {
        let snap = tok_snap.as_ref()?;
        let kind = tok_kind.or_else(|| snap.agent_hint.clone())?;
        let kind = kind.trim().to_ascii_lowercase();
        crate::pty_transcript::discover_cli_transcript(&kind, &snap.cwd, snap.started_ms, snap.fg_pid, snap.resumed)
    });
    if let Some(tp) = token_path {
        let floor = ctx.created_ms.saturating_sub(2_000);
        if let Ok(cli_usage) = tokio::task::spawn_blocking(move || parse_cli_turn_token_usage(&tp, floor)).await {
            outcome.usage.accumulate(&cli_usage);
        }
    }
    // 3c. Unified `agent-host` (`cursor-agent` / `grok` v2) `usage.json` + live TUI screen context fallback.
    if outcome.usage.is_empty()
        && let Some(ref snap) = tok_snap
        && let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
    {
        let cwd_for_ah = snap.cwd.clone();
        let term_started = snap.started_ms;
        let floor = ctx.created_ms.saturating_sub(2_000);
        if let Ok(Some((ah_usage, ah_ctx))) = tokio::task::spawn_blocking(move || {
            super::live_status::collect_agent_host_turn_usage(&home, &cwd_for_ah, term_started, floor)
        })
        .await
        {
            outcome.usage.accumulate(&ah_usage);
            if post_ctx_usage.is_none() {
                post_ctx_usage = ah_ctx;
            }
        }
    }
    if post_ctx_usage.is_none() {
        post_ctx_usage = super::live_status::parse_tui_screen_context_usage(&raw_screen);
    }
    // Detect external interrupt cancellation (excluding internal `pair steer` interrupts).
    if !is_timeout
        && sub_live
        && pending_perm.is_none()
        && pending_q.is_none()
        && let Some(int_ms) = last_interrupt_ms
        && int_ms >= ctx.created_ms
        && ctx.core.pair.last_steer_interrupt_ms(&ctx.main_addr).is_none_or(|s| int_ms > s.saturating_add(200))
    {
        outcome.cancelled = true;
    }

    let mut final_reply = if let Some(clean) = transcript_reply {
        clean
    } else if !sub_live {
        // Extract deterministic tail diagnostics so exit errors are never hidden behind an empty reply.
        let tail = crate::ai::strip_tui_chrome_fallback(&raw_screen, 10);
        let exit_tag = match (exit_code, exit_signal) {
            (Some(c), _) => format!("exit_code={c}"),
            (None, Some(sig)) => format!("signal={sig}"),
            _ => "exited".into(),
        };
        if tail.trim().is_empty() {
            format!("CLI sub-agent {} terminated ({exit_tag})", ctx.sub_addr)
        } else {
            format!("CLI sub-agent {} terminated ({exit_tag}):\n{}", ctx.sub_addr, tail.trim())
        }
    } else {
        let distilled =
            crate::ai::distill_cli_pair_reply(&ctx.core.ai, Some(&ctx.sub_agent_name), &ctx.task, &raw_screen, None)
                .await;
        if let Some(toks) = distilled.tokens_used {
            outcome.usage.context_used = toks;
        }
        if let Some(cost) = distilled.cost_usd {
            outcome.usage.cost_usd = Some(cost);
        }
        distilled.reply
    };

    if !sub_live && final_reply.trim().is_empty() {
        final_reply = format!("CLI sub-agent {} exited unexpectedly (exit_code={:?})", ctx.sub_addr, exit_code);
    }

    (final_reply, pending_perm, pending_q, sub_live, post_ctx_usage, outcome, turn_entries)
}

/// CLI JSONL token telemetry: Claude chunks deduped per `message.id`; Codex `token_count` summed.
pub(crate) fn parse_cli_turn_token_usage(path: &Path, created_floor_ms: u64) -> PairTokenUsage {
    let tok_triple = |u: &Value| {
        (
            u["input_tokens"].as_u64().unwrap_or(0),
            u["cache_read_input_tokens"].as_u64().unwrap_or(0) + u["cache_creation_input_tokens"].as_u64().unwrap_or(0),
            u["output_tokens"].as_u64().unwrap_or(0),
        )
    };
    let Ok(file) = std::fs::File::open(path) else {
        return PairTokenUsage::default();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut reader = std::io::BufReader::new(file);
    if len > 8 * 1024 * 1024 {
        use std::io::{Seek, SeekFrom};
        if reader.seek(SeekFrom::Start(len - 8 * 1024 * 1024)).is_ok() {
            let mut sink = String::new();
            let _ = reader.read_line(&mut sink);
        }
    }
    let mut per_msg: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    let mut anon = (0u64, 0u64, 0u64);
    let mut codex_total: Option<u64> = None;
    let mut codex_sum = (0u64, 0u64, 0u64);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let ts = v.get("timestamp").and_then(Value::as_str).map(crate::pty_transcript::parse_ts_ms).unwrap_or(0);
        if ts != 0 && ts < created_floor_ms {
            continue;
        }
        match v.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                let Some(msg) = v.get("message") else { continue };
                let (input, cache, output) = tok_triple(&msg["usage"]);
                match msg.get("id").and_then(Value::as_str) {
                    Some(id) => {
                        let e = per_msg.entry(id.to_string()).or_default();
                        e.0 = e.0.max(input);
                        e.1 = e.1.max(cache);
                        e.2 = e.2.max(output);
                    }
                    None => anon = (anon.0 + input, anon.1 + cache, anon.2 + output),
                }
            }
            Some("event_msg") if v["payload"]["type"] == "token_count" => {
                let total = v["payload"]["info"]["total_token_usage"]["total_tokens"]
                    .as_u64()
                    .or_else(|| v["payload"]["total_token_usage"]["total_tokens"].as_u64());
                if total.is_some() && total == codex_total {
                    continue;
                }
                codex_total = total;
                codex_sum.0 += v["payload"]["info"]["last_token_usage"]["input_tokens"].as_u64().unwrap_or(0);
                codex_sum.1 += v["payload"]["info"]["last_token_usage"]["cached_input_tokens"].as_u64().unwrap_or(0);
                codex_sum.2 += v["payload"]["info"]["last_token_usage"]["output_tokens"].as_u64().unwrap_or(0);
            }
            _ => {}
        }
    }
    let mut sum = anon;
    for e in per_msg.values() {
        sum.0 += e.0;
        sum.1 += e.1;
        sum.2 += e.2;
    }
    if sum == (0, 0, 0) {
        sum = codex_sum;
    }
    PairTokenUsage { input_tokens: sum.0, cached_read_tokens: sum.1, output_tokens: sum.2, ..Default::default() }
}

fn cli_supports_turn_end_marker(kind: &str) -> bool {
    matches!(kind.trim().to_ascii_lowercase().as_str(), "claude" | "claude-code" | "codex")
}

/// Checks whether a Claude (`stop_hook_summary`/`turn_duration`) or Codex (`task_complete`)
/// turn-end marker with `timestamp >= created_floor_ms` has been flushed to the JSONL tail.
pub(crate) fn cli_transcript_turn_flushed(path: &Path, kind: &str, created_floor_ms: u64) -> bool {
    let is_claude = matches!(kind.trim().to_ascii_lowercase().as_str(), "claude" | "claude-code");
    let is_codex = kind.trim().eq_ignore_ascii_case("codex");
    if !is_claude && !is_codex {
        return true;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut reader = std::io::BufReader::new(file);
    if len > 32 * 1024 {
        use std::io::{Seek, SeekFrom};
        if reader.seek(SeekFrom::Start(len - 32 * 1024)).is_ok() {
            let mut sink = String::new();
            let _ = reader.read_line(&mut sink);
        }
    }
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let ts = v.get("timestamp").and_then(Value::as_str).map(crate::pty_transcript::parse_ts_ms).unwrap_or(0);
        if ts != 0 && ts < created_floor_ms {
            continue;
        }
        if is_claude
            && v.get("type").and_then(Value::as_str) == Some("system")
            && matches!(v.get("subtype").and_then(Value::as_str), Some("stop_hook_summary" | "turn_duration"))
        {
            return true;
        }
        if is_codex
            && v.get("type").and_then(Value::as_str) == Some("event_msg")
            && v["payload"]["type"] == "task_complete"
        {
            return true;
        }
    }
    false
}

/// Polls briefly (up to 600ms) for a CLI turn-end marker to flush to disk after a Stop/notify hook.
async fn wait_for_cli_transcript_flush(path: &Path, kind: &str, created_floor_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(600);
    loop {
        let p = path.to_path_buf();
        let k = kind.to_string();
        let flushed = tokio::task::spawn_blocking(move || cli_transcript_turn_flushed(&p, &k, created_floor_ms))
            .await
            .unwrap_or(true);
        if flushed || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_turn_token_usage_claude_dedupe_and_codex_sum() {
        let dir = std::env::temp_dir().join(format!("h2-pair-tok-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.jsonl");
        let floor: u64 = 1_700_000_000_000; // numeric-string timestamps outside this window are filtered
        let claude = concat!(
            r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":100,"cache_read_input_tokens":10,"cache_creation_input_tokens":5,"output_tokens":40}}}"#,
            "\n",
            r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":120,"cache_read_input_tokens":20,"cache_creation_input_tokens":8,"output_tokens":90}}}"#,
            "\n",
            r#"{"type":"assistant","message":{"usage":{"input_tokens":7,"output_tokens":3}}}"#,
            "\n",
        );
        std::fs::write(&p, claude).unwrap();
        // `m1` keeps the per-field max across chunks (120, 20+8, 90); the id-less line sums per line.
        let u = parse_cli_turn_token_usage(&p, floor);
        assert_eq!((u.input_tokens, u.cached_read_tokens, u.output_tokens), (127, 28, 93));
        let past = r#"{"type":"assistant","timestamp":"1699999999999","message":{"id":"m9","usage":{"input_tokens":999,"output_tokens":999}}}"#;
        std::fs::write(&p, format!("{claude}{past}\n")).unwrap();
        assert_eq!(parse_cli_turn_token_usage(&p, floor).input_tokens, 127);

        let codex = concat!(
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":50,"cached_input_tokens":4,"output_tokens":11}},"total_token_usage":{"total_tokens":65}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":60,"cached_input_tokens":5,"output_tokens":12}},"total_token_usage":{"total_tokens":65}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":70,"cached_input_tokens":6,"output_tokens":13}},"total_token_usage":{"total_tokens":89}}}"#,
            "\n",
        );
        std::fs::write(&p, codex).unwrap();
        // The middle event repeats cumulative total 65 and is deduplicated away.
        let u3 = parse_cli_turn_token_usage(&p, floor);
        assert_eq!((u3.input_tokens, u3.cached_read_tokens, u3.output_tokens), (120, 10, 24));

        // Real Codex CLI JSONL nests `total_token_usage` inside `payload.info`.
        let codex_nested = concat!(
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":50,"cached_input_tokens":4,"output_tokens":11},"total_token_usage":{"total_tokens":65}}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":50,"cached_input_tokens":4,"output_tokens":11},"total_token_usage":{"total_tokens":65}}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":70,"cached_input_tokens":6,"output_tokens":13},"total_token_usage":{"total_tokens":148}}}}"#,
            "\n",
        );
        std::fs::write(&p, codex_nested).unwrap();
        let u4 = parse_cli_turn_token_usage(&p, floor);
        assert_eq!((u4.input_tokens, u4.cached_read_tokens, u4.output_tokens), (120, 10, 24));

        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn cli_transcript_turn_flushed_detects_claude_and_codex_turn_end_markers() {
        let dir = std::env::temp_dir().join(format!("h2-pair-flush-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("claude.jsonl");
        let floor: u64 = 1_700_000_000_000;
        std::fs::write(
            &p,
            concat!(
                r#"{"type":"system","subtype":"turn_duration","timestamp":"1699999999000"}"#,
                "\n",
                r#"{"type":"assistant","timestamp":"1700000001000","message":{"content":[{"type":"thinking","thinking":"..."}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        assert!(!cli_transcript_turn_flushed(&p, "claude-code", floor));
        std::fs::write(
            &p,
            concat!(
                r#"{"type":"assistant","timestamp":"1700000002000","message":{"content":[{"type":"text","text":"done"}]}}"#,
                "\n",
                r#"{"type":"system","subtype":"stop_hook_summary","timestamp":"1700000002010"}"#,
                "\n",
            ),
        )
        .unwrap();
        assert!(cli_transcript_turn_flushed(&p, "claude", floor));

        let cp = dir.join("codex.jsonl");
        std::fs::write(&cp, r#"{"type":"response_item","timestamp":"1700000001000","payload":{"type":"message"}}"#)
            .unwrap();
        assert!(!cli_transcript_turn_flushed(&cp, "codex", floor));
        std::fs::write(&cp, r#"{"type":"event_msg","timestamp":"1700000002000","payload":{"type":"task_complete"}}"#)
            .unwrap();
        assert!(cli_transcript_turn_flushed(&cp, "codex", floor));

        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(&cp);
        let _ = std::fs::remove_dir(&dir);
    }
}
