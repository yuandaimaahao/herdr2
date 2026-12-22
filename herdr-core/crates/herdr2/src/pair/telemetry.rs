//! Pair Mode sub-agent liveness & post-turn telemetry: stall watchdog, CLI extraction, token accounting.

use super::cli_telemetry::{
    cli_supports_turn_end_marker, parse_cli_turn_token_usage_since, resolve_cli_jsonl_path, slice_cli_turn_entries,
    wait_for_cli_transcript_flush,
};
use super::{
    DEAD_STALL_WATCHDOG_SECS, DispatchFinalizeCtx, LIVENESS_HEARTBEAT_SECS, SubTurnOutcome, is_pty_sub_healthy,
    is_sub_target_live,
};
use crate::permissions::{PublicPermission, PublicPermissionOption, PublicQuestion, PublicQuestionItem};
use crate::platform::descendants::{pid_has_active_children, sample_descendant_activity};
use crate::runtime::{Core, TargetKey};
use crate::transcript::Entry;
use crate::wait::{WaitResult, WaitSpec};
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

fn is_sub_blocked(core: &Core, target: TargetKey, wait_res: &WaitResult) -> bool {
    if wait_res.status.as_deref() == Some("blocked") {
        return true;
    }
    let st = core.lock();
    match target {
        TargetKey::Agent(id) => {
            st.reg.agents.get(&id).is_some_and(|a| a.pending_permission.is_some() || a.pending_question.is_some())
                || st.pending_perms.contains_key(&id)
                || st.pending_questions.contains_key(&id)
        }
        TargetKey::Terminal(id) => st
            .pty_reg
            .terminals
            .get(&id)
            .is_some_and(|t| t.pending_permission.is_some() || t.pending_question.is_some()),
    }
}

enum CloseAttempt {
    Closed,
    SteerAdopted,
    InboxPending,
}

/// Drains any in-flight steer (no wall-clock cap), adopts unseen steer generations, and
/// atomically closes the steerable stage so every live-worker exit path (normal finish,
/// unreported-PTY quiet-settle, or stall timeout) cannot race with a delayed steer.
async fn drain_and_try_close(
    ctx: &DispatchFinalizeCtx,
    seen_steer_gen: &mut u64,
    current_after_turn: &mut u64,
    prev_mark: &mut SubActivityWatermark,
    initial_pty_seq: &mut u64,
    last_progress_at: &mut Instant,
    check_inbox: bool,
) -> CloseAttempt {
    loop {
        // Wait out any in-flight steer with NO time cap: the RAII guard always lands (complete or
        // drop), and a slow `pty_send` must never deliver after pin/verify starts.
        loop {
            let (in_flight, _, _) = ctx.core.pair.steer_state(&ctx.main_addr, &ctx.dispatch_id, &ctx.sub_target);
            if in_flight == 0 || !is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (_, steer_gen, steer_turn) = ctx.core.pair.steer_state(&ctx.main_addr, &ctx.dispatch_id, &ctx.sub_target);
        if steer_gen != *seen_steer_gen && is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv) {
            *seen_steer_gen = steer_gen;
            if let Some(t) = steer_turn {
                *current_after_turn = (*current_after_turn).max(t);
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
                                t.map_or(*current_after_turn, |t| t.turn),
                            )
                        }
                        TargetKey::Agent(aid) => {
                            let x = st.reg.agents.get(&aid);
                            (
                                x.and_then(|x| x.status.as_ref()).is_some_and(|s| s.state == "working"),
                                x.map_or(*current_after_turn, |x| x.turn),
                            )
                        }
                    }
                };
                if working_now || turn_now > *current_after_turn {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let (cur_mark, _) = sample_sub_activity(&ctx.core, ctx.sub_target, *current_after_turn);
            *prev_mark = cur_mark;
            *initial_pty_seq = prev_mark.pty_printed;
            *last_progress_at = Instant::now();
            return CloseAttempt::SteerAdopted;
        }
        if !is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv) {
            ctx.core.pair.stage_set_steerable(&ctx.main_addr, &ctx.dispatch_id, &ctx.sub_target, false);
            return CloseAttempt::Closed;
        }
        let inbox_busy = if check_inbox {
            match ctx.sub_target {
                TargetKey::Agent(aid) => ctx.core.lock().inboxes.get(&aid).is_some_and(|q| !q.is_empty()),
                TargetKey::Terminal(_) => false,
            }
        } else {
            false
        };
        if ctx.core.pair.try_close_steerable(
            &ctx.main_addr,
            &ctx.dispatch_id,
            &ctx.sub_target,
            *seen_steer_gen,
            inbox_busy,
        ) {
            return CloseAttempt::Closed;
        }
        // Failed to close: either a new steer arrived concurrently (loop back to drain/adopt it),
        // or an ACP inbox item is still waiting to be popped by the actor.
        let (in_flight, gen_now, turn_now) =
            ctx.core.pair.steer_state(&ctx.main_addr, &ctx.dispatch_id, &ctx.sub_target);
        if in_flight > 0 || gen_now != *seen_steer_gen {
            continue;
        }
        if let Some(t) = turn_now {
            *current_after_turn = (*current_after_turn).max(t);
        }
        return CloseAttempt::InboxPending;
    }
}

/// Pair liveness waiter: no total cap while actively working (stall clock resets on any activity;
/// `--timeout` is an inactivity window; default mode waits `DEAD_STALL_WATCHDOG_SECS` of dead silence).
///
/// Never registers a `waiter`, so messages sent to `main_addr` are neither consumed here nor able
/// to end the wait with `reason == "message"` (#1). Every live-worker exit (normal completion,
/// unreported-PTY quiet settlement, or stall timeout) routes through `drain_and_try_close` so no
/// admitted steer can deliver after pin/verify begins. The updated turn watermark is written back
/// into `ctx.after_turn` (#2).
pub(crate) async fn wait_while_sub_working(ctx: &mut DispatchFinalizeCtx) -> WaitResult {
    let explicit_stall = (ctx.stall_timeout_secs > 0.0).then(|| Duration::from_secs_f64(ctx.stall_timeout_secs));
    let stall_limit = explicit_stall.unwrap_or(Duration::from_secs(DEAD_STALL_WATCHDOG_SECS));
    let base_slice = match explicit_stall {
        Some(d) => d.min(Duration::from_secs(LIVENESS_HEARTBEAT_SECS)),
        None => Duration::from_secs(LIVENESS_HEARTBEAT_SECS),
    };
    let mut current_after_turn = ctx.after_turn;
    let mut ai_working_continuations = 0u32;
    let (mut seen_steer_gen, prior_turn) =
        ctx.core.pair.stage_open_wait(&ctx.main_addr, &ctx.dispatch_id, &ctx.sub_target).unwrap_or((0, None));
    if let Some(t) = prior_turn {
        current_after_turn = current_after_turn.max(t);
    }
    let (mut prev_mark, initial_pid) = sample_sub_activity(&ctx.core, ctx.sub_target, current_after_turn);
    let mut prev_desc = sample_descendant_activity(initial_pid);
    // Tracks when the descendant set or its CPU last changed. An unhooked CLI that keeps
    // persistent children alive (language/MCP servers, e.g. Qoder) would otherwise never pass
    // the `!pid_has_active_children` gate and the wait would hang until the 900s dead-stall
    // watchdog — even though the CLI itself finished, printed its final message and went quiet.
    // Children that keep consuming CPU or spawning keep refreshing this timestamp, so a real
    // build is never cut short.
    let mut last_desc_change = Instant::now();
    let mut initial_pty_seq = prev_mark.pty_printed;
    let mut last_progress_at = Instant::now();

    loop {
        if ctx.core.pair.is_op_cancelled(&ctx.main_addr) {
            ctx.core.pair.stage_set_steerable(&ctx.main_addr, &ctx.dispatch_id, &ctx.sub_target, false);
            ctx.after_turn = current_after_turn;
            return ctx.core.wait_result(ctx.sub_target, false, "cancelled", None);
        }
        let (unreported_pty, explore_settle_poll) = match ctx.sub_target {
            TargetKey::Terminal(tid) => {
                let st = ctx.core.lock();
                let t = st.pty_reg.terminals.get(&tid);
                (
                    t.is_some_and(|t| !t.reported),
                    // CLI explore only (`explore_send_base` is None on dispatch,
                    // reviewer and ACP waits): poll fast while a reported CLI sits on a
                    // settle word (not `working`) — a turn can complete without ever pulsing
                    // `working`, and only short slices make that settle prompt instead of
                    // waiting out a whole heartbeat slice.
                    ctx.explore_send_base.is_some()
                        && t.is_some_and(|t| t.reported && t.status.as_ref().is_none_or(|s| s.state != "working")),
                )
            }
            TargetKey::Agent(_) => (false, false),
        };
        let slice_dur = if unreported_pty || explore_settle_poll {
            base_slice.min(Duration::from_millis(1200))
        } else {
            base_slice
        };
        let wait_res = ctx
            .core
            .wait(
                ctx.sub_target,
                WaitSpec { output: None, timeout: Some(slice_dur), after_turn: Some(current_after_turn) },
                None,
            )
            .await;

        // Defensive: a `message` wake (impossible without a waiter) must never finalize the wait.
        if wait_res.ended || (wait_res.reason != "timeout" && wait_res.reason != "message") {
            // Perform false-idle arbitration BEFORE closing the steerable stage so a continuation
            // keeps steering open for the remainder of the active worker turn.
            if let TargetKey::Terminal(tid) = ctx.sub_target
                && wait_res.status.as_deref() == Some("idle")
                && ai_working_continuations < 6
                && ctx.core.ai.status_arbitration_enabled()
                && is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv)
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
                            | crate::pty_adapters::PtyCliKind::Codebuddy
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
                        current_after_turn = current_after_turn.max(cur_turn);
                        last_progress_at = Instant::now();
                        tokio::time::sleep(Duration::from_millis(800)).await;
                        continue;
                    }
                }
            }

            // Blocked turns (pending permission/question) cannot start a queued non-interrupt
            // prompt until the block is resolved; exit cleanly for finalize_dispatch / auto-answer
            // instead of spinning on `inbox_busy`.
            let blocked = is_sub_blocked(&ctx.core, ctx.sub_target, &wait_res);
            match drain_and_try_close(
                ctx,
                &mut seen_steer_gen,
                &mut current_after_turn,
                &mut prev_mark,
                &mut initial_pty_seq,
                &mut last_progress_at,
                !blocked,
            )
            .await
            {
                CloseAttempt::Closed => {
                    ctx.after_turn = current_after_turn;
                    return wait_res;
                }
                CloseAttempt::SteerAdopted => continue,
                CloseAttempt::InboxPending => {
                    // Advance watermark past the completed turn and yield briefly while the ACP
                    // actor pops the queued prompt; preserve `last_progress_at` so stall_limit
                    // still bounds a wedged actor.
                    current_after_turn = current_after_turn.max(wait_res.turn);
                    if last_progress_at.elapsed() >= stall_limit {
                        ctx.core.pair.stage_set_steerable(&ctx.main_addr, &ctx.dispatch_id, &ctx.sub_target, false);
                        ctx.after_turn = current_after_turn;
                        return ctx.core.wait_result(ctx.sub_target, false, "timeout", None);
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            }
        }

        let live = is_sub_target_live(&ctx.core.lock(), ctx.sub_target, ctx.custom_argv);
        if !live {
            ctx.core.pair.stage_set_steerable(&ctx.main_addr, &ctx.dispatch_id, &ctx.sub_target, false);
            ctx.after_turn = current_after_turn;
            return wait_res;
        }

        let (cur_mark, sub_pid) = sample_sub_activity(&ctx.core, ctx.sub_target, current_after_turn);

        // Unhooked CLI PTY sub-agents never emit OSC 7501: settle after output + 2.2s quiet and
        // no children. Persistent children alone NEVER settle the wait on a timer — sleep,
        // network IO, lock waits and sampling failures can all look CPU-static while a build is
        // genuinely active. The single evidence-based exception: the screen carries THIS turn's
        // trustworthy completion receipt (strict current-dispatch id, not the prompt template)
        // AND output has been quiet AND the children have been provably idle for 10s.
        if let TargetKey::Terminal(tid) = ctx.sub_target
            && unreported_pty
            && cur_mark.pty_printed > initial_pty_seq
            && cur_mark.pty_output_elapsed_ms.is_some_and(|ms| ms >= 2200)
            && (!pid_has_active_children(sub_pid)
                || (last_desc_change.elapsed() >= Duration::from_secs(10)
                    && (ctx.core.pair.worker_receipt(ctx).is_some() || completion_evidence_on_screen(ctx, tid).await)))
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
            // Route quiet-settlement through atomic close so a delayed steer cannot land post-pin.
            match drain_and_try_close(
                ctx,
                &mut seen_steer_gen,
                &mut current_after_turn,
                &mut prev_mark,
                &mut initial_pty_seq,
                &mut last_progress_at,
                false,
            )
            .await
            {
                CloseAttempt::Closed => {
                    ctx.after_turn = current_after_turn;
                    return ctx.core.wait_result(ctx.sub_target, true, "status", Some(Some("idle".into())));
                }
                CloseAttempt::SteerAdopted | CloseAttempt::InboxPending => continue,
            }
        }

        // CLI explore only. A reporting CLI can finish a whole turn without ever pulsing
        // `working` (fast CLIs, adapters that only speak at turn boundaries): `turn` only
        // advances when the root status LEAVES `working`, so the after_turn-scoped wait above
        // never observes `cur_turn > after_turn` and would hang until the stall watchdog even
        // though the CLI already reported its completion word and went quiet. Settle on the
        // CLI's own FRESH root `done` report for THIS turn — the root-report counter above the
        // pre-send snapshot, so a `done` left over from an earlier turn (which also leaves
        // `status_ms` untouched on the repeated word) can never pass — plus output past the
        // PRE-SEND baseline (a fast CLI's answer can precede the wait's own sampling), then
        // quiet. Mid-turn progress text printed under a stale `done` does not satisfy it, and
        // it never weakens reply trust: extraction still isolates THIS turn's reply, so a
        // stale screen report, half JSON or an echoed prompt template cannot become a false
        // success. Routing through the atomic close keeps any admitted steer ahead of it.
        let explore_settle_base = match (ctx.sub_target, ctx.explore_send_base) {
            (TargetKey::Terminal(tid), Some(base)) => {
                let st = ctx.core.lock();
                st.pty_reg
                    .terminals
                    .get(&tid)
                    .is_some_and(|t| {
                        t.reported
                            && t.root_reports > base.root_reports
                            && t.status.as_ref().is_some_and(|s| s.state == "done")
                    })
                    .then_some(base.pty_seq)
            }
            _ => None,
        };
        if let Some(pty_base) = explore_settle_base
            && cur_mark.pty_printed > pty_base
            && cur_mark.pty_output_elapsed_ms.is_some_and(|ms| ms >= 2200)
        {
            match drain_and_try_close(
                ctx,
                &mut seen_steer_gen,
                &mut current_after_turn,
                &mut prev_mark,
                &mut initial_pty_seq,
                &mut last_progress_at,
                false,
            )
            .await
            {
                CloseAttempt::Closed => {
                    ctx.after_turn = current_after_turn;
                    return ctx.core.wait_result(ctx.sub_target, true, "status", Some(Some("done".into())));
                }
                CloseAttempt::SteerAdopted | CloseAttempt::InboxPending => continue,
            }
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

        let cur_desc = sample_descendant_activity(sub_pid);
        if mark_advanced {
            prev_mark = cur_mark;
            prev_desc = cur_desc;
            last_progress_at = Instant::now();
            continue;
        }

        // Default mode: a live child subprocess counts as progress ONLY when descendants
        // actually consume CPU or spawn/exit (so quiet `cargo test` stays alive, while a
        // deadlocked `bwrap` wrapper or idle persistent MCP child cannot defeat the watchdog, #6).
        let desc_advanced = match (&prev_desc, &cur_desc) {
            (Some(prev), Some(cur)) => cur != prev,
            (None, Some(_)) => true,
            _ => false,
        };
        if desc_advanced {
            last_desc_change = Instant::now();
        }
        prev_desc = cur_desc;
        if explicit_stall.is_none() && desc_advanced {
            last_progress_at = Instant::now();
            continue;
        }

        if last_progress_at.elapsed() >= stall_limit {
            // Drain any already-admitted steer before timing out; if a steer just landed, continue
            // waiting instead of timing out over a live steer.
            match drain_and_try_close(
                ctx,
                &mut seen_steer_gen,
                &mut current_after_turn,
                &mut prev_mark,
                &mut initial_pty_seq,
                &mut last_progress_at,
                false,
            )
            .await
            {
                CloseAttempt::Closed => {
                    ctx.after_turn = current_after_turn;
                    return wait_res;
                }
                CloseAttempt::SteerAdopted | CloseAttempt::InboxPending => continue,
            }
        }
    }
}

/// Strict this-turn completion evidence from a live CLI screen: the chrome-stripped screen's
/// NEWEST `<pair-result>` carries exactly the current dispatch id and is not the prompt's own
/// template example. Anything else (no receipt, legacy id-less, foreign id, template echo,
/// invalid newest) is NOT evidence — there is never a fallback to an older screen receipt.
async fn completion_evidence_on_screen(ctx: &DispatchFinalizeCtx, tid: u32) -> bool {
    let screen = {
        let st = ctx.core.lock();
        st.screens
            .get(&tid)
            .map(|s| crate::stitch::text(&s.screen_rows()))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_default()
    };
    if screen.is_empty() {
        return false;
    }
    let cleaned = crate::ai::strip_tui_chrome_fallback(&screen, usize::MAX);
    super::receipt::recover_screen_receipt_line(&cleaned, &ctx.dispatch_id).is_some()
}

/// Live hooked CLI (claude/codex/agy/dsh, no custom argv); never quiet-settle before hooks fire.
fn is_hooked_cli(ctx: &DispatchFinalizeCtx, tid: u32) -> bool {
    use crate::pty_adapters::PtyCliKind::{self, Agy, Claude, Codebuddy, Codex, Dsh};
    !ctx.custom_argv
        && ctx
            .core
            .lock()
            .pty_reg
            .terminals
            .get(&tid)
            .is_some_and(|t| matches!(PtyCliKind::detect(&t.argv), Claude | Codebuddy | Codex | Agy | Dsh))
}

/// Post-turn reply / permission-question synthesis / liveness / tokens for a PTY CLI sub-agent (`t*`).
pub(crate) async fn extract_cli_sub_post_turn(
    ctx: &DispatchFinalizeCtx,
    sub_tid: u32,
    wait_res: &WaitResult,
    is_timeout: bool,
    allow_ai_distill: bool,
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
        let boundary = ctx.cli_boundary.clone();
        let agent_name_fallback = ctx.sub_agent_name.clone();
        // Claude's `Stop` hook (and Codex's `notify` hook) can wake `wait_while_sub_working` a few
        // milliseconds before the CLI flushes its final assistant message + turn-end marker to the
        // session JSONL. Wait briefly for a marker appended AFTER `boundary` so prior stop markers
        // (even timeless or within the same second) can never satisfy the wait.
        if !is_timeout && sub_live {
            let flush_kind = pinned_kind
                .clone()
                .or_else(|| snap_opt.as_ref().and_then(|s| s.agent_hint.clone()))
                .unwrap_or_else(|| agent_name_fallback.clone());
            if cli_supports_turn_end_marker(&flush_kind)
                && let Some(fp) = resolve_cli_jsonl_path(
                    pinned_tr_path.as_deref(),
                    Some(flush_kind.as_str()),
                    snap_opt.as_ref(),
                    &agent_name_fallback,
                )
            {
                wait_for_cli_transcript_flush(&fp, &flush_kind, &boundary).await;
            }
        }
        let resolved_for_slice = resolve_cli_jsonl_path(
            pinned_tr_path.as_deref(),
            pinned_kind.as_deref(),
            snap_opt.as_ref(),
            &agent_name_fallback,
        );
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
            // Slice strictly to records appended after `boundary` so neither rapid follow-ups nor
            // timeless prior-task edit entries can bleed into this turn.
            let sliced = slice_cli_turn_entries(entries, resolved_for_slice.as_deref(), &boundary);
            let recent_assistant: Vec<&str> = sliced
                .iter()
                .rev()
                .take_while(|e| !matches!(e, Entry::User { .. }))
                .filter_map(|e| match e {
                    Entry::Assistant { text, .. } if !text.trim().is_empty() => Some(text.trim()),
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
            turn_entries = sliced;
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
    let token_path: Option<PathBuf> =
        resolve_cli_jsonl_path(tok_tr_path.as_deref(), tok_kind.as_deref(), tok_snap.as_ref(), &ctx.sub_agent_name);
    if let Some(tp) = token_path {
        let boundary = ctx.cli_boundary.clone();
        if let Ok(cli_usage) =
            tokio::task::spawn_blocking(move || parse_cli_turn_token_usage_since(&tp, &boundary)).await
        {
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
        let boundary = ctx.cli_boundary.clone();
        if let Ok(Some((ah_usage, ah_ctx))) = tokio::task::spawn_blocking(move || {
            super::live_status::collect_agent_host_turn_usage_since(&home, &cwd_for_ah, term_started, &boundary)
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
    // Detect external interrupt cancellation (excluding internal `pair steer` interrupts),
    // matched against the exact (main, dispatch, target) stage's interrupt marker.
    if !is_timeout
        && sub_live
        && pending_perm.is_none()
        && pending_q.is_none()
        && let Some(int_ms) = last_interrupt_ms
        && int_ms >= ctx.created_ms
        && ctx
            .core
            .pair
            .last_steer_interrupt_ms(&ctx.main_addr, &ctx.dispatch_id, &ctx.sub_target)
            .is_none_or(|s| int_ms > s.saturating_add(200))
    {
        outcome.cancelled = true;
    }

    let mut final_reply = if let Some(clean) = transcript_reply {
        clean
    } else if !sub_live {
        // Extract deterministic tail diagnostics so exit errors are never hidden behind an empty reply.
        // Screen-derived text is NEVER trusted for receipts (it cannot be scoped to this turn):
        // every receipt occurrence is stripped; only the strict id-validated scan below may
        // restore one verbatim.
        let tail =
            super::receipt::strip_all_standalone_receipts(&crate::ai::strip_tui_chrome_fallback(&raw_screen, 10));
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
    } else if allow_ai_distill {
        let distilled =
            crate::ai::distill_cli_pair_reply(&ctx.core.ai, Some(&ctx.sub_agent_name), &ctx.task, &raw_screen, None)
                .await;
        if let Some(toks) = distilled.tokens_used {
            outcome.usage.context_used = toks;
        }
        if let Some(cost) = distilled.cost_usd {
            outcome.usage.cost_usd = Some(cost);
        }
        // AI-distilled text is a paraphrase, not evidence: EVERY receipt occurrence it echoes is
        // stripped and never trusted as a completion report. Deterministic receipts come from
        // the turn's real final message or the strict id-validated screen scan below.
        super::receipt::strip_all_standalone_receipts(&distilled.reply)
    } else {
        // Same rule for the raw screen tail: body text only, receipts stripped unconditionally.
        super::receipt::strip_all_standalone_receipts(&crate::ai::strip_tui_chrome_fallback(&raw_screen, 32))
    };

    if !sub_live && final_reply.trim().is_empty() {
        final_reply = format!("CLI sub-agent {} exited unexpectedly (exit_code={:?})", ctx.sub_addr, exit_code);
    }

    // Receipt recovery for transcript-less CLIs (Qoder class): the human-facing reply window may
    // have lost the verbatim `<pair-result>` JSON — it can sit above the 32-line tail window, or
    // AI distillation paraphrased the turn. The receipt is deterministic data: rescan the FULL
    // chrome-stripped screen and restore the verbatim line, but ONLY under strict provenance
    // (exact current dispatch id, not the prompt's echoed template, no fallback past an invalid
    // newest receipt) — a screen cannot be scoped to one turn, so id-less legacy receipts from
    // the screen are never trusted. A short bounded re-check covers final-message render delay
    // right after the idle transition.
    if !final_reply.contains("<pair-result>") && sub_live && !is_timeout {
        let scan = |screen: &str| {
            let cleaned = crate::ai::strip_tui_chrome_fallback(screen, usize::MAX);
            super::receipt::recover_screen_receipt_line(&cleaned, &ctx.dispatch_id)
        };
        let mut recovered = (!raw_screen.is_empty()).then(|| scan(&raw_screen)).flatten();
        if recovered.is_none() {
            tokio::time::sleep(Duration::from_millis(600)).await;
            let fresh = {
                let st = ctx.core.lock();
                st.screens
                    .get(&sub_tid)
                    .map(|s| crate::stitch::text(&s.screen_rows()))
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_default()
            };
            if !fresh.is_empty() {
                recovered = scan(&fresh);
            }
        }
        if let Some(line) = recovered {
            final_reply = format!("{final_reply}\n{line}");
        }
    }

    (final_reply, pending_perm, pending_q, sub_live, post_ctx_usage, outcome, turn_entries)
}
