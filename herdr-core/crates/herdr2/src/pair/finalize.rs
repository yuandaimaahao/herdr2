//! Settle an in-flight worker, pin its candidate and record the result.
use super::*;

/// Waits for the worker's current turn to settle. The steerable window opens AND closes
/// atomically inside `wait_while_sub_working` (initial turn, auto-answer turn, patch reminder)
/// and is always closed before pin/review ever run (N2, findings 1-3). The post-steer
/// turn watermark is written back into `ctx.after_turn` (#2).
async fn settle_turn(ctx: &mut DispatchFinalizeCtx) -> (crate::wait::WaitResult, bool) {
    let wait_res = meter::worker_wait(ctx).await;
    let is_timeout = !wait_res.ended && wait_res.reason == "timeout";
    if is_timeout {
        // Stage 1: graceful interrupt (`session/cancel` or Esc/Ctrl-C) so cooperative sub-agents stay warm.
        // Stage 2: if hung in an uncooperative subprocess (`StillWorking`), clear `b.sub_addr` FIRST
        //          (preventing `on_session_closed_collect` from mistaking timeout recycle for user unbind!)
        //          and then kill & sweep its process group so no runaway child mutates files post-checkpoint.
        let still_working = match ctx.sub_target {
            TargetKey::Agent(sub_id) => matches!(
                ctx.core.interrupt(sub_id, Duration::from_millis(1500)).await,
                Ok((crate::input::Interrupted::StillWorking, _)) | Err(_)
            ),
            TargetKey::Terminal(sub_tid) => matches!(
                ctx.core.pty_interrupt(sub_tid, Duration::from_millis(1500)).await,
                Ok((crate::pty_input::Interrupted::StillWorking, _)) | Err(_)
            ),
        };
        if still_working {
            {
                let mut inner = ctx.core.pair.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(b) = inner.state.bindings.get_mut(&ctx.main_addr)
                    && b.sub_addr.as_deref() == Some(ctx.sub_addr.as_str())
                {
                    b.sub_addr = None;
                    b.context_synced = false;
                    b.last_synced_main_turn = 0;
                    resume::clear_sub_resume(&ctx.core.paths.state, b);
                    ctx.core.pair.persist_state_locked(&inner.state);
                }
            }
            terminate_sub_targets(&ctx.core, &[ctx.sub_target], true).await;
        }
    }

    (wait_res, is_timeout)
}

pub(super) async fn finalize_dispatch(
    mut ctx: DispatchFinalizeCtx,
    start: scope::Start,
) -> Result<PairDispatchResult, RpcError> {
    // Turn floor for the initial worker wait: the span `(floor, ctx.after_turn]` (plus the
    // send-marker turn) covers every ACP outcome this dispatch produced, including turns
    // opened by interrupt-steers (#2).
    let initial_turn_floor = ctx.after_turn;
    // ACP usage flows through the per-turn ledger: repeated reports for the SAME protocol turn
    // (an auto-answer resumes it) merge, distinct turns sum (finding 7). CLI turns accumulate
    // straight into `turn_usage` — each follow-up is floored at its own send time (finding 5).
    let mut acp_turns = AcpTurnLedger::default();
    let (wait_res, mut is_timeout) = settle_turn(&mut ctx).await;

    let (
        sub_reply_raw,
        mut pending_permission,
        mut pending_question,
        mut sub_live,
        mut post_ctx_usage,
        mut turn_outcome,
        mut turn_entries,
    ) = match ctx.sub_target {
        TargetKey::Agent(sub_id) => {
            let span = take_acp_turn_span_outcomes(&ctx.core, sub_id, initial_turn_floor, ctx.after_turn);
            acp_turns.merge_span(span.iter().map(|(t, o)| (*t, o.usage.clone())).collect());
            let outcome = span_outcome_view(&span);
            let (reply, turn_entries) =
                extract_acp_turn_slice(&ctx.core, sub_id, ctx.start_transcript_cursor, initial_turn_floor);
            let st = ctx.core.lock();
            let a = st.reg.agents.get(&sub_id);
            (
                reply,
                a.and_then(|a| a.pending_permission.clone()),
                a.and_then(|a| a.pending_question.clone()),
                a.is_some_and(is_acp_sub_healthy),
                a.and_then(|a| a.context_usage),
                outcome,
                turn_entries,
            )
        }
        TargetKey::Terminal(sub_tid) => extract_cli_sub_post_turn(&ctx, sub_tid, &wait_res, is_timeout, true).await,
    };
    // `<pair-result>` receipts are extracted from the UNTRUNCATED reply BEFORE the 12 KiB head
    // truncation so long replies never lose their trailing receipt (#11).
    let (cleaned_reply, mut sub_receipt) = receipt::extract_and_strip_sub_receipt(sub_reply_raw.trim());
    // Turn-message receipts may be legacy id-less (old CLIs), but a receipt naming another
    // dispatch or echoing the prompt's own template example is rejected at every merge point.
    let ambiguous_trailer = sub_receipt.is_none()
        && (receipt::has_truncated_receipt_open(sub_reply_raw.trim())
            || !receipt::standalone_receipt_payloads(sub_reply_raw.trim()).is_empty());
    let mut receipt_diagnostics: Vec<String> = Vec::new();
    let accept_receipt = |r: &receipt::SubResultReceipt, id: &str, diags: &mut Vec<String>| -> bool {
        if let Some(err) = receipt::receipt_identity_error(r, id) {
            diags.push(err);
            return false;
        }
        if receipt::receipt_is_prompt_template_echo(r, id) {
            diags.push("echoed prompt receipt template ignored (not a worker report)".into());
            return false;
        }
        true
    };
    if let Some(r) = sub_receipt.as_ref()
        && !accept_receipt(r, &ctx.dispatch_id, &mut receipt_diagnostics)
    {
        sub_receipt = None;
    }
    let (mut sub_reply, _) = truncate_utf8(cleaned_reply.trim(), MAX_SUB_REPLY_BYTES);

    // A follow-up replaces the visible outcome. Count the original turn first,
    // then add each answer or repair exactly once in execution order.
    let mut turn_usage = match ctx.sub_target {
        TargetKey::Agent(_) => acp_turns.total(),
        TargetKey::Terminal(_) => turn_outcome.usage.clone(),
    };
    let mut is_cancelled = !is_timeout && turn_outcome.cancelled;
    let mut is_blocked = !is_timeout
        && !is_cancelled
        && (wait_res.status.as_deref() == Some("blocked")
            || pending_permission.is_some()
            || pending_question.is_some());
    let mut is_error = !is_timeout
        && !is_cancelled
        && (wait_res.status.as_deref() == Some("error") || (!sub_live && wait_res.exit_code != Some(0)));

    // 1-round unambiguous-question auto-reply: when the sub blocks on a question the task spec can
    // answer confidently, clear it, reply once, keep waiting, and refresh the post-turn state once.
    if is_blocked
        && !is_timeout
        && !is_cancelled
        && !is_error
        && sub_live
        && pending_permission.is_none()
        && let Some(q) = pending_question.clone()
        && let Some(ans) = draft_unambiguous_question_answer(
            &ctx.core.ai,
            &ctx.task,
            ctx.acceptance.as_deref(),
            ctx.constraints.as_deref(),
            &q,
        )
        .await
    {
        match ctx.sub_target {
            TargetKey::Agent(id) => {
                if let Some(a) = ctx.core.lock().reg.agents.get_mut(&id) {
                    a.pending_question = None;
                }
            }
            TargetKey::Terminal(tid) => {
                if let Some(t) = ctx.core.lock().pty_reg.terminals.get_mut(&tid) {
                    t.pending_question = None;
                }
            }
        }
        let answer_text = format!("[Pair answer] {ans}");
        // Slice only the answer turn's transcript entries and span only its ACP outcomes (N9, #2).
        // For CLI workers, capture the pre-send JSONL/entry/usage cursor so rapid follow-ups never
        // re-count the original turn or leak prior timeless entries.
        match ctx.sub_target {
            TargetKey::Agent(sub_id) => {
                ctx.start_transcript_cursor = acp_transcript_cursor(&ctx.core, sub_id);
            }
            TargetKey::Terminal(sub_tid) => {
                ctx.cli_boundary =
                    cli_telemetry::capture_cli_turn_boundary(&ctx.core, sub_tid, &ctx.sub_agent_name).await;
            }
        }
        let answer_turn_floor = ctx.after_turn;
        let sent = match ctx.sub_target {
            TargetKey::Agent(id) => {
                ctx.core.send(id, &answer_text, false, None, Some(&ctx.main_addr)).await.ok().map(|s| s.after_turn)
            }
            TargetKey::Terminal(tid) => ctx.core.pty_send(tid, &answer_text, false, None).await.ok().map(|s| s.turn),
        };
        if let Some(new_after_turn) = sent {
            ctx.after_turn = new_after_turn;
            let (fresh_wait, timeout) = settle_turn(&mut ctx).await;
            is_timeout = timeout;
            match ctx.sub_target {
                TargetKey::Agent(sub_id) => {
                    // The answer may resume the SAME protocol `turn_num`: the ledger merges the
                    // repeated report instead of double-counting it (finding 7).
                    let span = take_acp_turn_span_outcomes(&ctx.core, sub_id, answer_turn_floor, ctx.after_turn);
                    acp_turns.merge_span(span.iter().map(|(t, o)| (*t, o.usage.clone())).collect());
                    turn_outcome = span_outcome_view(&span);
                    let (reply_slice, entries_slice) =
                        extract_acp_turn_slice(&ctx.core, sub_id, ctx.start_transcript_cursor, answer_turn_floor);
                    // Prefer the answer turn's own assistant text; fall back to the recorded
                    // concise reply when the turn produced no assistant block (N9).
                    let followup_text = if reply_slice.trim().is_empty() {
                        turn_outcome.summary_reply.clone().unwrap_or_default()
                    } else {
                        reply_slice
                    };
                    if !followup_text.trim().is_empty() {
                        let (cleaned_sr, sr_receipt) = receipt::extract_and_strip_sub_receipt(&followup_text);
                        if let Some(r) = sr_receipt
                            && accept_receipt(&r, &ctx.dispatch_id, &mut receipt_diagnostics)
                        {
                            sub_receipt = Some(receipt::merge_sub_receipts(sub_receipt.take(), r));
                        }
                        sub_reply = truncate_utf8(
                            format!("{}\n\n{}", sub_reply.trim(), cleaned_sr.trim()).trim(),
                            MAX_SUB_REPLY_BYTES,
                        )
                        .0;
                    }
                    turn_entries.extend(entries_slice);
                    let st = ctx.core.lock();
                    let a = st.reg.agents.get(&sub_id);
                    pending_permission = a.and_then(|a| a.pending_permission.clone());
                    pending_question = a.and_then(|a| a.pending_question.clone());
                    sub_live = a.is_some_and(is_acp_sub_healthy);
                    post_ctx_usage = a.and_then(|a| a.context_usage);
                }
                TargetKey::Terminal(sub_tid) => {
                    let (r2, p2, q2, live2, u2, o2, e2) =
                        extract_cli_sub_post_turn(&ctx, sub_tid, &fresh_wait, is_timeout, true).await;
                    if !r2.trim().is_empty() {
                        let (cleaned_r2, r2_receipt) = receipt::extract_and_strip_sub_receipt(&r2);
                        if let Some(r) = r2_receipt
                            && accept_receipt(&r, &ctx.dispatch_id, &mut receipt_diagnostics)
                        {
                            sub_receipt = Some(receipt::merge_sub_receipts(sub_receipt.take(), r));
                        }
                        sub_reply = truncate_utf8(
                            format!("{}\n\n{}", sub_reply.trim(), cleaned_r2.trim()).trim(),
                            MAX_SUB_REPLY_BYTES,
                        )
                        .0;
                    }
                    pending_permission = p2;
                    pending_question = q2;
                    sub_live = live2;
                    post_ctx_usage = u2;
                    turn_usage.accumulate(&o2.usage);
                    turn_outcome = o2;
                    turn_entries.extend(e2);
                }
            }
            is_cancelled = !is_timeout && turn_outcome.cancelled;
            is_blocked = !is_timeout
                && !is_cancelled
                && (fresh_wait.status.as_deref() == Some("blocked")
                    || pending_permission.is_some()
                    || pending_question.is_some());
            is_error = !is_timeout
                && !is_cancelled
                && (fresh_wait.status.as_deref() == Some("error") || (!sub_live && fresh_wait.exit_code != Some(0)));
        }
    }

    // Restart stops the worker and wakes its waiter. Let Attempt retain the ack without pinning partial work.
    if ctx.core.restart.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(RpcError::internal("dispatch interrupted by core restart"));
    }
    let posted = ctx.core.pair.worker_receipt(&ctx);
    let pause = dialogue::pause(&ctx, posted.is_some() || sub_receipt.is_some());
    // Completion-receipt convergence (§3.3): a settled turn WITHOUT a valid receipt is diagnosed,
    // never guessed and never auto-requested — an automatic re-prompt would start a new model
    // turn (extra commands, cost, side effects) without the owner's consent. Idle is not success:
    // the record keeps `workerCheck` absent (never passed) and the summary tells Main exactly how
    // to collect the receipt if it matters.
    if pause.is_none()
        && posted.is_none()
        && sub_receipt.is_none()
        && !is_blocked
        && !is_timeout
        && !is_cancelled
        && !is_error
    {
        receipt_diagnostics.push(format!(
            "completion receipt missing for dispatch {id} — idle is not success and Core did not auto-request it (no extra model turn); inspect `h2 pair diff --id {id}` or ask the worker to resend only the <pair-result> line with dispatchId {id} in its next reply",
            id = ctx.dispatch_id
        ));
    }

    // Capture post-dispatch checkpoint & diff (even on timeout/cancelled/error if pre_ref exists, so main can inspect/rollback).
    let mut post_ref: Option<String> = None;
    let mut files: Vec<CheckpointFileStat> = Vec::new();
    let mut raw_local_patch = String::new();
    let mut diff_excerpt = String::new();
    let mut diff_truncated = false;
    if let Some(ref pre) = ctx.pre_ref
        && let Some((post, fl, raw_patch, excerpt, trunc)) = capture_post_checkpoint(&ctx, pre).await
    {
        post_ref = Some(post);
        files = fl;
        raw_local_patch = raw_patch;
        diff_excerpt = excerpt;
        diff_truncated = trunc;
    }

    let mut unhinted_files = compute_unhinted_files(&files, &ctx.files_hint);
    let mut reverted_unhinted_files: Vec<String> = Vec::new();

    // v2: pin the single candidate from the full isolated tree before review,
    // so the reviewed and merged artifact is exactly what the sub-agent produced. `None` means
    // the worktree matches its base (no local change this round).
    let mut scoped = scope::Scoped::default();
    if let Some(ref iso) = ctx.isolation {
        // Interrupted turns (blocked/timeout/cancelled/error) keep partial work reviewable:
        // task-branch pinning then tolerates uncommitted state instead of rejecting it.
        let lenient = pause.is_some() || is_blocked || is_timeout || is_cancelled || is_error;
        scoped = scope::pin(iso, &start, &ctx.files_hint, ctx.strict_files, lenient).await?;
        files = scoped.candidate.as_ref().map(isolation::candidate_file_stats).unwrap_or_default();
        unhinted_files = std::mem::take(&mut scoped.unhinted);
        reverted_unhinted_files = std::mem::take(&mut scoped.reverted);
    }
    if ctx.isolation.is_none() {
        revert_collateral(
            &ctx,
            &mut post_ref,
            &mut files,
            &mut raw_local_patch,
            &mut diff_excerpt,
            &mut diff_truncated,
            &mut unhinted_files,
            &mut reverted_unhinted_files,
        )
        .await;
    }
    // Safety net in case a receipt survived inside the (already appended) reply text.
    if sub_reply.contains("<pair-result>") {
        let (cleaned2, rec2) = receipt::extract_and_strip_sub_receipt(&sub_reply);
        sub_reply = cleaned2;
        if let Some(r2) = rec2
            && accept_receipt(&r2, &ctx.dispatch_id, &mut receipt_diagnostics)
        {
            sub_receipt = Some(receipt::merge_sub_receipts(sub_receipt.take(), r2));
        }
    }

    // Structured receipt state for the acceptance view (persisted with the record). Diagnostics
    // distinguish stale identities and template echoes; a present-but-unusable payload is
    // `invalid`; absence is `missing`. A later successful merge upgrades it to `received`.
    let conflict =
        receipt_channel::combine(&mut sub_receipt, posted.as_ref()) || (posted.is_some() && ambiguous_trailer);
    if conflict && let Some(report) = sub_receipt.as_mut() {
        report.worker_check = None;
        report.task_rev = None;
    }
    let receipt_state = if conflict {
        "conflict"
    } else if sub_receipt.is_some() {
        "received"
    } else if receipt_diagnostics.iter().any(|d| d.starts_with("stale receipt")) {
        "stale"
    } else if receipt_diagnostics.iter().any(|d| d.starts_with("echoed prompt receipt")) {
        "echo"
    } else if ambiguous_trailer {
        "invalid"
    } else {
        "missing"
    }
    .to_string();

    let pinned = &scoped.candidate;
    // Task-branch delivery: a code delivery is acceptable ONLY with a complete, MATCHING
    // reported head SHA from the unified receipts (text trailer + RPC channel, combined above).
    // A missing, degenerate or mismatching report blocks approval — Core never merges on trust.
    let head_receipt_failed: Option<String> = match (&ctx.isolation, pinned) {
        (Some(iso), Some(cand))
            if pause.is_none()
                && iso.task_branch.is_some()
                && !is_blocked
                && !is_timeout
                && !is_cancelled
                && !is_error =>
        {
            match sub_receipt.as_ref().and_then(|r| r.head.as_deref()) {
                Some(reported) if reported == cand.commit => None,
                Some(reported) => Some(format!(
                    "reported head SHA {reported} does not match the verified task-branch HEAD {}",
                    cand.commit
                )),
                None => Some(format!(
                    "completion receipt lacks the task-branch head SHA (expected {}); the worker must resend the <pair-result> line with a matching \"head\"",
                    cand.commit
                )),
            }
        }
        _ => None,
    };
    let patch_slot = patch_file::dispatch_patch_path(&ctx.dispatch_id);
    // A candidate is already retained by Git. Only legacy exports use a file slot.
    let preview = if let (Some(iso), Some(cand)) = (&ctx.isolation, pinned) {
        let (patch_text, capped) = provider::preview(iso, cand, None).await?;
        isolation::fill_diff_stats(&mut files, &patch_text);
        let (preview, truncated) =
            patch_file::truncate_patch_bytes_safely(patch_text.as_bytes(), patch_file::MAX_SAVED_PATCH_BYTES);
        Some((preview, truncated || capped))
    } else {
        patch_file::read_patch_file_bounded_with_status(&patch_slot)
    };
    let (mut sub_patch_raw, mut patch_truncated) = preview.map(|(s, tr)| (Some(s), tr)).unwrap_or((None, false));
    let mut external_repos: Vec<String> = sub_receipt.as_ref().map(|r| r.repos.clone()).unwrap_or_default();
    // Receipt-cited task-record revision: compared against the effective version at record
    // time (a behind/future citation is an explicit diagnostic, never silent acceptance).
    let receipt_task_rev = sub_receipt.as_ref().and_then(|r| r.task_rev);
    let mut ai_targets: Vec<String> = Vec::new();
    let edit_tools = patch_file::detect_completed_edit_tool_calls(&turn_entries);
    let mut mutation_detected = sub_patch_raw.is_some()
        || pinned.is_some()
        || !files.is_empty()
        || sub_receipt.as_ref().is_some_and(|r| r.changed)
        || !edit_tools.is_empty();

    let mut worker_check = sub_receipt.as_mut().and_then(|r| r.worker_check.take());
    // Scope cleanup changed the tested tree. Never present a pass for the remaining candidate.
    if !reverted_unhinted_files.is_empty()
        && let Some(report) = &mut worker_check
        && report.status == PairCheckStatus::Passed
    {
        report.status = PairCheckStatus::Skipped;
        report.summary = "Worker checked a different tree before scope cleanup. Check the retained changes.".into();
    }
    let check_failed = worker_check.as_ref().is_some_and(|r| r.status == PairCheckStatus::Failed);
    let mut drift = dialogue::settlement_drift(ctx.isolation.as_ref(), pinned.as_ref(), pause.is_some()).await;
    if ctx.strict_files
        && !scoped.has_attempt_changes
        && !reverted_unhinted_files.is_empty()
        && !check_failed
        && !is_blocked
        && !is_timeout
        && !is_cancelled
        && !is_error
        && drift.is_none()
    {
        drift = Some("all changes from this attempt were reverted by --strict-files. Check --files".into());
    }
    let (verification_result, verification_failed) = verification::check_settlement(
        &ctx,
        pinned.as_ref(),
        pause.is_some()
            || drift.is_some()
            || is_blocked
            || is_timeout
            || is_cancelled
            || is_error
            || check_failed
            || head_receipt_failed.is_some(),
    )
    .await;
    let review_applicable = pause.is_none()
        && drift.is_none()
        && ctx.reviewer.is_some()
        && !is_blocked
        && !is_timeout
        && !is_cancelled
        && !is_error
        && !check_failed
        && !verification_failed;
    let review_skipped_reason: Option<String> = if !review_applicable {
        None
    } else {
        match ctx.review_mode {
            PairReviewMode::Skip => Some("skipped by --review skip".into()),
            PairReviewMode::Force => None,
            PairReviewMode::Auto => {
                if sub_patch_raw.is_some() || !files.is_empty() || !edit_tools.is_empty() {
                    None
                } else if let Some(ref rec) = sub_receipt {
                    if rec.changed { None } else { Some("sub-agent reported no code changes".into()) }
                } else if let Some((ai_rec, conf)) =
                    receipt::detect_unreported_mutation_ai(&ctx.core.ai, &ctx.task, &sub_reply).await
                {
                    if ai_rec.changed && conf >= 0.70 {
                        mutation_detected = true;
                        for rp in ai_rec.repos {
                            if !external_repos.contains(&rp) {
                                external_repos.push(rp);
                            }
                        }
                        ai_targets = ai_rec.targets;
                        None
                    } else {
                        Some("no local or remote code changes detected".into())
                    }
                } else {
                    Some("no local file changes (pass --review force for remote edits)".into())
                }
            }
        }
    };

    // Sub-agent owns `.patch` generation (Core never fabricates `.patch`). If mutations occurred
    // and a review is active, nudge the sub-agent once in-session to export its `.patch`.
    if ctx.isolation.is_none()
        && review_applicable
        && review_skipped_reason.is_none()
        && mutation_detected
        && sub_patch_raw.is_none()
        && sub_live
    {
        let nudge = patch_file::build_missing_patch_nudge_prompt(&ctx.dispatch_id, &patch_slot);
        // Capture the slice floor BEFORE the nudge is sent (its turn's entries must be included).
        let nudge_start_cursor = match ctx.sub_target {
            TargetKey::Agent(sub_id) => acp_transcript_cursor(&ctx.core, sub_id),
            TargetKey::Terminal(_) => 0,
        };
        let nudge_turn_floor = ctx.after_turn;
        if let TargetKey::Terminal(sub_tid) = ctx.sub_target {
            ctx.cli_boundary = cli_telemetry::capture_cli_turn_boundary(&ctx.core, sub_tid, &ctx.sub_agent_name).await;
        }
        if let Some(new_turn) = verify::send_sub_followup_prompt(&ctx, &nudge).await {
            ctx.after_turn = new_turn;
            ctx.start_transcript_cursor = nudge_start_cursor;
            let nudge_wait = meter::worker_wait(&mut ctx).await;
            let nudge_timeout = !nudge_wait.ended && nudge_wait.reason == "timeout";
            if let Some(nr) = collect_patch_reply(
                &ctx,
                &nudge_wait,
                nudge_timeout,
                nudge_turn_floor,
                &mut turn_usage,
                &mut acp_turns,
                &mut sub_live,
                &mut turn_entries,
                &mut post_ctx_usage,
                &mut pending_permission,
                &mut pending_question,
            )
            .await
            {
                for rp in nr.repos {
                    if !external_repos.contains(&rp) {
                        external_repos.push(rp);
                    }
                }
                for tg in nr.targets {
                    if !ai_targets.contains(&tg) {
                        ai_targets.push(tg);
                    }
                }
            }
            (sub_patch_raw, patch_truncated) = patch_file::read_patch_file_bounded_with_status(&patch_slot)
                .map(|(s, tr)| (Some(s), tr))
                .unwrap_or((None, false));
        }
    }

    let supervisor_local_files = files.clone();
    let mut external_files: Vec<String> = Vec::new();
    let mut unreported_workspace_files: Vec<String> = Vec::new();
    let patch_file: Option<String> = if let Some(ref sub_patch) = sub_patch_raw {
        let (exc, tr) = build_review_diff_excerpt(sub_patch, MAX_DIFF_EXCERPT_BYTES);
        diff_excerpt = exc;
        diff_truncated = tr;
        // In isolation only the pinned tree establishes local changes. An imported
        // patch can name the same path as an unmodified file in the checkout.
        if ctx.isolation.is_none() {
            let stats = patch_file::parse_unified_diff_stats(sub_patch);
            let (loc, ext, unrep) =
                patch_file::reconcile_sub_patch_with_supervisor(&ctx.cwd, stats, &supervisor_local_files);
            files = loc;
            external_files = ext;
            unreported_workspace_files = unrep;
            unhinted_files = compute_unhinted_files(&files, &ctx.files_hint);
        }
        pinned.is_none().then(|| patch_slot.display().to_string())
    } else {
        if mutation_detected {
            unreported_workspace_files = supervisor_local_files.iter().map(|f| f.path.clone()).collect();
        }
        None
    };
    if let Some(ref rec) = sub_receipt {
        for t in &rec.targets {
            if !files.iter().any(|f| &f.path == t) && !external_files.contains(t) {
                external_files.push(t.clone());
            }
        }
    }
    for t in ai_targets {
        if !files.iter().any(|f| f.path == t) && !external_files.contains(&t) {
            external_files.push(t);
        }
    }
    // Bind the sub-authored patch content hash now (after any requested re-export) so
    // rollback can refuse a `.patch` that was replaced or truncated after this dispatch.
    let sub_patch_hash =
        sub_patch_raw.as_deref().filter(|_| pinned.is_none()).map(|p| crate::drove::crypto::sha256_hex(p.as_bytes()));

    let id = ctx.dispatch_id.clone();
    let checkout = ctx.isolation.as_ref().map(|i| i.worktree_dir.clone());
    let (mut evidence, external_repos, external_files) = tokio::task::spawn_blocking(move || {
        let evidence = evidence::collect(&id, checkout.as_deref(), &mut external_repos, &mut external_files);
        (evidence, external_repos, external_files)
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?;
    if conflict {
        evidence.issues.push("worker reports disagree. Reconcile the reports and check all changed paths".into());
    }
    if let Some(receipt) = &sub_receipt
        && receipt.changed
    {
        if files.is_empty() && evidence.patches.is_empty() && evidence.issues.is_empty() {
            evidence.issues.push("receipt reports changes but no local candidate or external diff was saved".into());
        }
        for target in &receipt.targets {
            let norm_target = target.trim().trim_start_matches("./");
            let matched = files.iter().any(|f| f.path == norm_target)
                || evidence.patches.iter().any(|p| {
                    let repo_base = p.repo.trim_end_matches('/').rsplit('/').next().unwrap_or(p.repo.as_str());
                    p.files.iter().any(|name| {
                        let norm_name = name.trim().trim_start_matches("./");
                        norm_name == norm_target
                            || norm_target == format!("{}/{norm_name}", p.repo.trim_end_matches('/'))
                            || (!repo_base.is_empty()
                                && (norm_target == format!("{repo_base}/{norm_name}")
                                    || norm_name == format!("{repo_base}/{norm_target}")))
                    })
                });
            if !matched {
                evidence.issues.push(format!("missing external target {target}"));
            }
        }
    }
    if !evidence.patches.is_empty()
        && let Err(err) = evidence::check(&evidence.patches)
    {
        evidence.issues.push(err);
    }
    let review_skipped_reason =
        if !evidence.issues.is_empty() { Some("incomplete external evidence".into()) } else { review_skipped_reason };
    let review_eligible = review_applicable && review_skipped_reason.is_none();
    let mut review: Option<PairReviewResult> = None;
    let mut review_base_ref: Option<String> = None;
    let mut reviewer_drift: Option<String> = None;
    if review_eligible && let Some(rev) = ctx.reviewer.clone() {
        ctx.core.pair.update_binding_state(&ctx.core, &ctx.main_addr, |b| {
            b.status = PairStatus::Reviewing;
            if let Some(tr) = b.tasks.get_mut(&ctx.task_id) {
                tr.push_progress("reviewing", Some(ctx.dispatch_id.clone()), now_ms());
            }
            b.updated_ms = now_ms();
        });
        let round = ctx.prev_review_round.saturating_add(1).clamp(1, rev.max_rounds);
        review_base_ref = ctx
            .prev_review_base_ref
            .clone()
            .or_else(|| ctx.isolation.as_ref().map(|i| i.base_commit.clone()))
            .or_else(|| ctx.pre_ref.clone());
        // On rework rounds (round > 1), pass the true attempt-only delta (`attempt_base..candidate`)
        // as `diff_excerpt` so the reviewer sees the cumulative candidate patch AND the genuine
        // latest rework delta separately (#11).
        let rework_delta = if round > 1
            && let Some(iso) = &ctx.isolation
            && let Some(cand) = pinned.as_ref()
            && let Some(attempt_base) = start.attempt_base()
            && attempt_base != cand.base_commit
        {
            let (delta, capped) = if cand.multi_repo.is_some() {
                let previous = start
                    .multi_repo_before()
                    .ok_or_else(|| RpcError::internal("missing multi-repository rework baseline"))?;
                provider::preview_multi_attempt(cand, previous).await?
            } else {
                provider::preview(iso, cand, Some(attempt_base)).await?
            };
            patch_truncated |= capped;
            Some(delta)
        } else {
            None
        };
        let review_diff_excerpt = if let Some(ref delta) = rework_delta {
            delta.as_str()
        } else if sub_patch_raw.is_some() {
            diff_excerpt.as_str()
        } else {
            ""
        };
        let (rev_res, rev_drift) = reviewer::run_dispatch_review(
            &ctx,
            &rev,
            round,
            post_ref.as_deref(),
            &files,
            &external_repos,
            &external_files,
            &evidence.patches,
            &unreported_workspace_files,
            pinned.as_ref().map(|c| (c.commit.as_str(), sub_patch_raw.as_deref().unwrap_or_default())),
            patch_file.as_deref(),
            patch_truncated,
            mutation_detected,
            review_diff_excerpt,
            worker_check.as_ref(),
            &sub_reply,
        )
        .await;
        let mut rev_res = rev_res;
        if patch_truncated && pinned.as_ref().is_some_and(|c| !c.provider_repos.is_empty()) {
            rev_res.verdict = "changes_requested".into();
            rev_res.summary = "Provider review diff truncated. Split the task before approval.".into();
        }
        review = Some(rev_res);
        reviewer_drift = rev_drift;
    }
    if review.is_some() {
        drift = reviewer_drift.or(isolation::check_drift(ctx.isolation.as_ref(), pinned.as_ref()).await);
    }
    if let Err(error) = evidence::check(&evidence.patches) {
        evidence.issues.push(error);
        if let Some(r) = review.as_mut() {
            r.verdict = "changes_requested".into();
            r.summary = "External review material changed. Export again.".into();
        }
    }
    let mut status_str = if is_blocked {
        "blocked"
    } else if is_timeout {
        "timeout"
    } else if is_cancelled {
        "cancelled"
    } else if is_error {
        "error"
    } else if drift.is_some() {
        "workspace_changed"
    } else if pause.is_some() {
        "changes_requested"
    } else if check_failed || head_receipt_failed.is_some() || verification_failed {
        "verify_failed"
    } else if !evidence.issues.is_empty() || review.as_ref().is_some_and(|r| r.verdict != "approved") {
        "changes_requested"
    } else if pinned.is_some() {
        // v2: an approved (or unreviewed) pinned candidate awaits explicit owner integration —
        // Core never merges automatically.
        "pending"
    } else {
        "done"
    };
    let recovery = if matches!(status_str, "timeout" | "error" | "verify_failed" | "cancelled")
        && let Some(iso) = &ctx.isolation
    {
        if provider::managed(&iso.worktree_dir) {
            format!(" Provider checkout retained: {}", iso.worktree_dir.display())
        } else {
            match crate::worktree::save_verified(
                &iso.repo_root,
                &iso.worktree_dir,
                &iso.base_commit,
                &ctx.dispatch_id,
                None,
            ) {
                crate::worktree::RecoveryOutcome::Clean { .. } => String::new(),
                crate::worktree::RecoveryOutcome::Complete { reference, .. } => format!(" Recovery: {reference}"),
                outcome @ crate::worktree::RecoveryOutcome::Incomplete { .. } => {
                    if status_str == "cancelled" {
                        status_str = "recovery_failed";
                    }
                    let partial = outcome.reference().map(|r| format!(" (partial: {r})")).unwrap_or_default();
                    format!(
                        " Recovery snapshot did not cover all modified files{partial}; worktree retained until resolved ({}).",
                        outcome.summary_reason()
                    )
                }
                crate::worktree::RecoveryOutcome::Failed { reason } => {
                    if status_str == "cancelled" {
                        status_str = "recovery_failed";
                    }
                    format!(" Recovery snapshot failed: {reason}")
                }
            }
        }
    } else {
        String::new()
    };
    // Retain candidate ref for every status that keeps or inspects the candidate, and clear
    // `history[].candidate` whenever we drop the ref so history never stores a dangling SHA (#12).
    let keep_candidate = matches!(
        status_str,
        "done"
            | "workspace_changed"
            | "pending"
            | "verify_failed"
            | "changes_requested"
            | "blocked"
            | "timeout"
            | "error"
            | "recovery_failed"
    );
    let stored_candidate = if keep_candidate { pinned.clone() } else { None };
    if let (Some(iso), Some(c)) = (&ctx.isolation, &stored_candidate)
        && c.provider_repos.is_empty()
        && c.multi_repo.is_none()
    {
        post_ref = Some(scope::retain_commit(&ctx.core.pair, &ctx.main_addr, &ctx.dispatch_id, iso, c)?);
    }
    let next_pair_status = match status_str {
        "blocked" => PairStatus::Blocked,
        "error" => PairStatus::Error,
        _ => PairStatus::Ready,
    };

    // Assemble per-turn token usage telemetry. ACP turns
    // flow through the ledger, so a resumed (auto-answered) protocol turn never double-counts.
    if let TargetKey::Agent(_) = ctx.sub_target {
        turn_usage = acp_turns.total();
    }
    if let Some(post_ctx) = post_ctx_usage {
        turn_usage.context_used = post_ctx.used;
        turn_usage.context_size = post_ctx.size;
        turn_usage.delta_context_tokens = post_ctx.used.saturating_sub(ctx.pre_context_used);
    } else if turn_usage.context_used > 0 {
        turn_usage.delta_context_tokens = turn_usage.context_used.saturating_sub(ctx.pre_context_used);
    }
    let usage_opt = (!turn_usage.is_empty()).then_some(turn_usage.clone());

    let finished_ms = now_ms();
    let elapsed_ms = dispatch_elapsed_ms(ctx.created_ms, ctx.started_at, finished_ms);
    let mut consecutive_failures = 0u32;
    let mut recorded = false;
    let mut final_summary = String::new();

    let summary_source = turn_outcome.summary_reply.clone().unwrap_or_else(|| sub_reply.clone());
    let summary_line = match compact_sub_summary(&ctx.core.ai, &summary_source, &files).await {
        Some(compact) => Some(compact),
        None => pick_meaningful_reply_line(&summary_source),
    };

    let cli_usage = meter::cli_end(&ctx.core, &ctx.main_addr).await;
    let cli_resume = match ctx.sub_target {
        TargetKey::Terminal(tid) if sub_live => resume::capture_cli_meta(&ctx.core, tid),
        _ => None,
    };
    let mut kill_errored_reviewer: Option<TargetKey> = None;
    ctx.core.pair.update_binding_state(&ctx.core, &ctx.main_addr, |b| {
        if b.active_dispatch_id.as_deref() != Some(&ctx.dispatch_id)
            || b.history.last().is_none_or(|r| r.id != ctx.dispatch_id)
         {
            return;
        }
        recorded = true;
        b.status = next_pair_status;
        b.active_dispatch_id = None;
        b.total_dispatches = b.total_dispatches.saturating_add(1);
        if !turn_usage.is_empty() {
            b.total_usage.accumulate(&turn_usage);
        }
        // Implementation-failure counter: only the worker's own failed/errored dispatches count.
        // A reviewer PROCESS failure (spawn/timeout/crash) is not an implementation failure — it
        // must not consume the rework circuit-breaker budget or push the task toward takeover.
        match status_str {
            "done" | "pending" => b.consecutive_failures = 0,
            "verify_failed" | "timeout" | "error" => {
                b.consecutive_failures = b.consecutive_failures.saturating_add(1);
            }
            _ => {}
        }
        consecutive_failures = b.consecutive_failures;
        let breaker_tripped = consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT;
        final_summary = build_dispatch_summary(
            status_str,
            (files.len(), external_files.len()),
            &unhinted_files,
            worker_check.as_ref(),
            breaker_tripped,
            summary_line.as_deref(),
            &reverted_unhinted_files,
        );
        final_summary.push_str(&recovery);
        if let Some(r) = review.as_ref() {
            b.last_review_main_turn = Some(ctx.main_turn);
            if let Some(u) = &r.usage {
                b.reviewer_total_usage.accumulate(u);
            }
            b.reviewer_last_active_ms = finished_ms;
            match r.verdict.as_str() {
                "approved" => {
                    b.review_round = 0;
                    b.review_base_ref = None;
                    b.review_handoff_turn = None;
                }
                "changes_requested" if r.round >= r.max_rounds => {
                    b.review_round = 0;
                    b.review_base_ref = None;
                    b.review_handoff_turn = Some(ctx.main_turn);
                }
                "changes_requested" => {
                    b.review_round = r.round;
                    b.review_base_ref = review_base_ref.clone();
                }
                _ => {
                    // Reviewer process failed or timed out: terminate any still-live reviewer
                    // target so it never leaks as an orphan, keep the sub-agent's valid work,
                    // and respawn cleanly on the next review (#5).
                    kill_errored_reviewer = b
                        .reviewer_addr
                        .as_deref()
                        .or((!r.reviewer_addr.is_empty()).then_some(r.reviewer_addr.as_str()))
                        .and_then(parse_sub_target);
                    b.reviewer_addr = None;
                }
            }
            final_summary = format!("{}\n{}", final_summary, r.summary);
        }

        if !sub_live {
            b.sub_addr = None;
            b.context_synced = false;
            b.last_synced_main_turn = 0;
            b.pending_rollback_notices.clear();
        } else if let Some(meta) = cli_resume {
            resume::merge_cli_meta(b, meta);
        }
        if status_str == "error" {
            b.last_error = Some(final_summary.clone());
        } else {
            b.last_error = None;
        }
        if let Some(tr) = b.tasks.get_mut(&ctx.task_id) {
            // Only the exact effective revision counts as current; behind/future citations
            // surface as explicit diagnostics. Acknowledgement marks delivered revisions only.
            if let Some(diag) = tr.check_receipt_revision(receipt_task_rev) {
                final_summary.push_str(&format!("\n{diag}"));
            }
            tr.acknowledge_receipt(receipt_task_rev, finished_ms);
            tr.push_progress(&format!("settled:{status_str}"), None, finished_ms);
        }
        if pause.is_some() && status_str == "changes_requested" {
            final_summary = format!("Paused for decisions. Read h2 pair inbox --id {}, reply, then explicitly resume. Work retained.", ctx.dispatch_id);
        }
        if status_str == "pending" && let Some(c) = pinned {
            final_summary.push_str(&format!("\nPending candidate {} for {}. Inspect with h2 pair diff, then choose merge, merged --commit <sha>, or reject.",c.commit,c.target_branch));
        }
        if let Some(reason) = &drift {
            final_summary = format!("workspace_changed: {reason}. Clean up or re-dispatch and verify again.");
        }
        if let Some(reason) = &head_receipt_failed {
            final_summary =
                format!("{}\nverify_failed (head receipt): {reason}. The candidate stays pinned for rework; ask the worker to resend a matching receipt.", final_summary);
        }
        if !external_repos.is_empty() {
            final_summary.push_str(&format!(
                " Local integration and rollback cover only the managed checkout. Inspect externally: {}.",
                external_repos.join(", ")
            ));
        }
        if !evidence.issues.is_empty() {
            final_summary.push_str(&format!(" Incomplete evidence: {}. Export again.", evidence.issues.join(", ")));
        }
        for note in &receipt_diagnostics {
            final_summary.push_str(&format!("\n{note}"));
        }
        let rec = PairDispatchRecord {
            resumed_from: b.history.last().and_then(|r| r.resumed_from.clone()),
            paused: pause.clone().filter(|_| status_str == "changes_requested"),
            messages: std::mem::take(&mut b.history.last_mut().expect("active dispatch").messages),
            prior_evidence: Vec::new(),
            delivery: b.history.last().and_then(|r| r.delivery.clone()),
            submitted_receipt: posted.clone(),
            async_notice_epoch: b.history.last().and_then(|r| r.async_notice_epoch),
            meter: b.history.last_mut().and_then(|r| r.meter.take()).map(|mut m| {
                m.finish(status_str, cli_usage);
                m
            }),
            taken_over: false,
            inspection: None,
            by_main: false,
            verify_cmd: ctx.verify_cmd.clone(),
            verification: ctx.verification.clone(),
            verification_result: verification_result.clone(),
            id: ctx.dispatch_id.clone(),
            task_id: Some(ctx.task_id.clone()),
            task_title: ctx.task_title.clone(),
            task: ctx.task.clone(),
            sub_addr: Some(ctx.sub_addr.clone()),
            attempt_base: pinned.as_ref().and(start.attempt_base()).map(str::to_owned),
            pre_ref: pinned.as_ref().and(start.retained()).map(|(_,name)|name.to_owned()).or_else(||ctx.pre_ref.clone()),
            post_ref: post_ref.clone(),
            files: files.clone(),
            patch_file: patch_file.clone(),
            patch_truncated,
            patch_hash: sub_patch_hash.clone(),
            external_repos: external_repos.clone(),
            external_files: external_files.clone(),
            external_patches: evidence.patches.clone(),
            evidence_issues: evidence.issues.clone(),
            unhinted_files: unhinted_files.clone(),
            reverted_unhinted_files: reverted_unhinted_files.clone(),
            verify: None,
            worker_check: worker_check.clone(),
            receipt_state: Some(receipt_state.clone()),
            review: review.clone(),
            review_skipped_reason: review_skipped_reason.clone(),
            usage: usage_opt.clone(),
            worktree: ctx.isolation.as_ref().map(|i| i.worktree_dir.to_string_lossy().into_owned()),
            candidate: stored_candidate.clone(),
            landed: None,
            status: status_str.into(),
            summary: final_summary.clone(),
            created_ms: ctx.created_ms,
            elapsed_ms,
        };
        *b.history.last_mut().expect("active dispatch checked above") = rec;
        b.last_active_ms = finished_ms;
        b.updated_ms = finished_ms;
    });

    if let Some(rev_tk) = kill_errored_reviewer {
        terminate_sub_targets(&ctx.core, &[rev_tk], true).await;
    }

    let _ = std::fs::remove_file(patch_file::dispatch_ledger_path(&ctx.dispatch_id));
    if !recorded {
        return Err(RpcError::invalid_params("dispatch was superseded during completion"));
    }

    if pinned.is_some() {
        start.retain_for_history();
    }
    // Keep the cwd even on cancellation. The next new task refreshes the checkout.
    let iso_dir_for_result: Option<String> =
        ctx.isolation.as_ref().map(|i| i.worktree_dir.to_string_lossy().into_owned());
    let candidate = if keep_candidate { scoped.candidate.take() } else { None };

    Ok(PairDispatchResult {
        dispatch_id: ctx.dispatch_id,
        task_id: Some(ctx.task_id),
        main_addr: ctx.main_addr,
        sub_addr: ctx.sub_addr,
        status: status_str.into(),
        worktree: iso_dir_for_result,
        candidate,
        summary: final_summary,
        sub_reply,
        files,
        patch_file,
        patch_truncated,
        external_repos,
        external_files,
        external_patches: evidence.patches,
        evidence_issues: evidence.issues,
        unhinted_files,
        reverted_unhinted_files,
        diff_excerpt,
        diff_truncated,
        verify: None,
        worker_check,
        receipt_state: Some(receipt_state),
        review,
        usage: usage_opt,
        consecutive_failures,
        circuit_breaker_tripped: consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT,
        pre_ref: ctx.pre_ref,
        post_ref,
        checkpoint_skipped: ctx.checkpoint_skipped,
        pending_permission,
        pending_question,
        elapsed_ms,
        review_skipped_reason,
    })
}

#[cfg(test)]
mod tests;
