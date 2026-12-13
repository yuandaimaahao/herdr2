//! Settle an in-flight worker, verify its candidate and record the result.
use super::*;

async fn settle_turn(ctx: &DispatchFinalizeCtx) -> (crate::wait::WaitResult, bool) {
    let wait_res = wait_while_sub_working(ctx).await;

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
    let (wait_res, mut is_timeout) = settle_turn(&ctx).await;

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
            let outcome = {
                let mut map = ctx.core.pair.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
                map.remove(&(sub_id, ctx.after_turn.saturating_add(1)))
                    .or_else(|| map.remove(&(sub_id, ctx.after_turn)))
                    .unwrap_or_default()
            };
            let st = ctx.core.lock();
            let tr = st.transcripts.get(&sub_id);
            let reply = tr.map(|t| t.render(None, true).0).unwrap_or_default();
            let turn_entries = tr.map(|t| t.entries().to_vec()).unwrap_or_default();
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
        TargetKey::Terminal(sub_tid) => extract_cli_sub_post_turn(&ctx, sub_tid, &wait_res, is_timeout).await,
    };
    let (mut sub_reply, _) = truncate_utf8(sub_reply_raw.trim(), MAX_SUB_REPLY_BYTES);

    // A follow-up replaces the visible outcome. Count the original turn first,
    // then add each answer or repair exactly once in execution order.
    let mut turn_usage = turn_outcome.usage.clone();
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
        let sent = match ctx.sub_target {
            TargetKey::Agent(id) => {
                ctx.core.send(id, &answer_text, false, None, Some(&ctx.main_addr)).await.ok().map(|s| s.after_turn)
            }
            TargetKey::Terminal(tid) => ctx.core.pty_send(tid, &answer_text, false, None).await.ok().map(|s| s.turn),
        };
        if let Some(new_after_turn) = sent {
            ctx.after_turn = new_after_turn;
            let (fresh_wait, timeout) = settle_turn(&ctx).await;
            is_timeout = timeout;
            match ctx.sub_target {
                TargetKey::Agent(sub_id) => {
                    let outcome = {
                        let mut map = ctx.core.pair.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
                        map.remove(&(sub_id, ctx.after_turn.saturating_add(1)))
                            .or_else(|| map.remove(&(sub_id, ctx.after_turn)))
                            .unwrap_or_default()
                    };
                    turn_usage.accumulate(&outcome.usage);
                    if let Some(sr) = outcome.summary_reply.clone() {
                        let sr = sr.trim();
                        if !sr.is_empty() {
                            sub_reply =
                                truncate_utf8(format!("{}\n\n{}", sub_reply.trim(), sr).trim(), MAX_SUB_REPLY_BYTES).0;
                        }
                    }
                    turn_outcome = outcome;
                    let st = ctx.core.lock();
                    if let Some(tr) = st.transcripts.get(&sub_id) {
                        turn_entries.extend(tr.entries().iter().cloned());
                    }
                    let a = st.reg.agents.get(&sub_id);
                    pending_permission = a.and_then(|a| a.pending_permission.clone());
                    pending_question = a.and_then(|a| a.pending_question.clone());
                    sub_live = a.is_some_and(is_acp_sub_healthy);
                    post_ctx_usage = a.and_then(|a| a.context_usage);
                }
                TargetKey::Terminal(sub_tid) => {
                    let (r2, p2, q2, live2, u2, o2, e2) =
                        extract_cli_sub_post_turn(&ctx, sub_tid, &fresh_wait, is_timeout).await;
                    if !r2.trim().is_empty() {
                        sub_reply =
                            truncate_utf8(format!("{}\n\n{}", sub_reply.trim(), r2.trim()).trim(), MAX_SUB_REPLY_BYTES)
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

    // v2: pin the single candidate from the full isolated tree BEFORE independent verification,
    // so the reviewed and merged artifact is exactly what the sub-agent produced. `None` means
    // the worktree matches its base (no local change this round).
    let mut scoped = scope::Scoped::default();
    if let Some(ref iso) = ctx.isolation {
        scoped = scope::pin(iso, &start, &ctx.files_hint, ctx.strict_files).await?;
        files = scoped.candidate.as_ref().map(isolation::candidate_file_stats).unwrap_or_default();
        unhinted_files = std::mem::take(&mut scoped.unhinted);
        reverted_unhinted_files = std::mem::take(&mut scoped.reverted);
    }
    // Run optional independent verification when the turn completed without block/timeout/cancelled/error:
    // revert collateral files (legacy shared-owner mode only), then allow ONE auto-fix retry round.
    // Core always executes the verify command itself — a sub-agent transcript run is never trusted
    // as a substitute. Use a disposable checkout per check.

    let verify = if !is_blocked && !is_timeout && !is_error && !is_cancelled {
        if let Some(cmd) = ctx.verify_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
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
            let iso =
                ctx.isolation.as_ref().ok_or_else(|| RpcError::internal("verify requires an isolated checkout"))?;
            let parent = ctx.core.pair.state_dir().join("verify");
            let mut v =
                verify_env::run(iso, parent.clone(), scoped.candidate.as_ref(), cmd, ctx.verify_timeout_secs).await;
            if !v.ok {
                v.digest = distill_verify_failure(&ctx.core.ai, cmd, &v.output).await;
                if ctx.auto_fix
                    && sub_live
                    && should_auto_retry_verify(&v)
                    // Never fold changes left by Verify into the repair candidate.
                    && ctx.isolation.as_ref().is_none_or(|iso| isolation::drift(iso, scoped.candidate.as_ref()).is_none())
                    && let Some(new_after_turn) = send_self_fix_prompt(&ctx, cmd, &v).await
                {
                    ctx.after_turn = new_after_turn;
                    let (fix_wait, timeout) = settle_turn(&ctx).await;
                    is_timeout = timeout;
                    is_cancelled = merge_fix_reply_and_usage(
                        &ctx,
                        &mut sub_reply,
                        &mut turn_usage,
                        &mut sub_live,
                        &mut turn_entries,
                    )
                    .await;
                    let binding = ctx
                        .core
                        .pair
                        .inner
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .state
                        .bindings
                        .get(&ctx.main_addr)
                        .cloned();
                    if let Some(binding) = binding {
                        let view = enrich_binding(&ctx.core, binding);
                        pending_permission = view.pending_permission;
                        pending_question = view.pending_question;
                    }
                    is_blocked = !is_timeout
                        && !is_cancelled
                        && (fix_wait.status.as_deref() == Some("blocked")
                            || pending_permission.is_some()
                            || pending_question.is_some());
                    is_error =
                        fix_wait.status.as_deref() == Some("error") || (!sub_live && fix_wait.exit_code != Some(0));
                    // v2 repairs land in the SAME pending worktree: repin the candidate after
                    // the fix so review/merge see the repaired tree.
                    if let Some(ref iso) = ctx.isolation {
                        scoped = scope::pin(iso, &start, &ctx.files_hint, ctx.strict_files).await?;
                        files = scoped.candidate.as_ref().map(isolation::candidate_file_stats).unwrap_or_default();
                        unhinted_files = std::mem::take(&mut scoped.unhinted);
                        reverted_unhinted_files.append(&mut scoped.reverted);
                    } else if let Some(ref pre) = ctx.pre_ref
                        && let Some((post, fl, raw_patch, excerpt, trunc)) = capture_post_checkpoint(&ctx, pre).await
                    {
                        post_ref = Some(post);
                        files = fl;
                        raw_local_patch = raw_patch;
                        diff_excerpt = excerpt;
                        diff_truncated = trunc;
                        unhinted_files = compute_unhinted_files(&files, &ctx.files_hint);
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
                    if !is_blocked && !is_cancelled && !is_error && !is_timeout {
                        let mut v2 =
                            verify_env::run(iso, parent, scoped.candidate.as_ref(), cmd, ctx.verify_timeout_secs).await;
                        v2.auto_retried = true;
                        if !v2.ok {
                            v2.digest = distill_verify_failure(&ctx.core.ai, cmd, &v2.output).await;
                        }
                        v = v2;
                    }
                }
            }
            Some(v)
        } else {
            None
        }
    } else {
        None
    };

    // Strip `<pair-result>` completion receipt (if emitted) and reconcile unified per-round `.patch` file.
    let (cleaned_reply, mut sub_receipt) = patch_file::extract_and_strip_sub_receipt(&sub_reply);
    sub_reply = cleaned_reply;
    // In case an auto-fix turn appended a second `<pair-result>`, strip and merge it too.
    if sub_reply.contains("<pair-result>") {
        let (cleaned2, rec2) = patch_file::extract_and_strip_sub_receipt(&sub_reply);
        sub_reply = cleaned2;
        if let Some(r2) = rec2 {
            let mut merged = sub_receipt.unwrap_or_default();
            merged.changed |= r2.changed;
            for rp in r2.repos {
                if !merged.repos.contains(&rp) {
                    merged.repos.push(rp);
                }
            }
            for tg in r2.targets {
                if !merged.targets.contains(&tg) {
                    merged.targets.push(tg);
                }
            }
            sub_receipt = Some(merged);
        }
    }

    let pinned = &scoped.candidate;
    let patch_slot = if pinned.is_some() {
        patch_file::dispatch_patch_dir().join(format!("{}.local.patch", ctx.dispatch_id))
    } else {
        patch_file::dispatch_patch_path(&ctx.dispatch_id)
    };
    // v2 local Git: Core derives the unified patch from the pinned candidate's real Git diff —
    // a sub-authored `.patch` export is no longer required (no auto re-prompt/nudge).
    if let (Some(iso), Some(cand)) = (&ctx.isolation, pinned) {
        let patch_text = crate::worktree::diff_patch(&iso.worktree_dir, cand, &[])
            .map_err(|e| RpcError::internal(format!("failed diffing pinned candidate: {e}")))?;
        let stats = diff_parse::parse_unified_diff_stats(&patch_text);
        for file in &mut files {
            if let Some(stat) = stats.iter().find(|s| s.path == file.path) {
                file.added = stat.added;
                file.deleted = stat.deleted;
                file.binary = stat.binary;
            }
        }
        std::fs::File::create_new(&patch_slot)
            .and_then(|mut f| std::io::Write::write_all(&mut f, patch_text.as_bytes()))
            .map_err(|e| RpcError::internal(format!("failed writing candidate patch: {e}")))?;
    }
    let (mut sub_patch_raw, mut patch_truncated) = patch_file::read_patch_file_bounded_with_status(&patch_slot)
        .map(|(s, tr)| (Some(s), tr))
        .unwrap_or((None, false));
    let mut external_repos: Vec<String> = sub_receipt.as_ref().map(|r| r.repos.clone()).unwrap_or_default();
    let mut ai_targets: Vec<String> = Vec::new();
    let edit_tools = patch_file::detect_completed_edit_tool_calls(&turn_entries);
    let mut mutation_detected = sub_patch_raw.is_some()
        || pinned.is_some()
        || !files.is_empty()
        || sub_receipt.as_ref().is_some_and(|r| r.changed)
        || !edit_tools.is_empty();

    let verify_failed = verify.as_ref().is_some_and(|v| !v.ok);
    let mut drift = ctx.isolation.as_ref().and_then(|i| isolation::drift(i, pinned.as_ref()));
    if let Some(v) = verify.as_ref().filter(|v| !v.changed_files.is_empty()) {
        drift = Some(format!(
            "Verify modified {} in its temporary checkout. The edits were discarded",
            v.changed_files.join(", ")
        ));
    }
    if ctx.strict_files
        && !scoped.has_attempt_changes
        && !reverted_unhinted_files.is_empty()
        && !verify_failed
        && !is_blocked
        && !is_timeout
        && !is_cancelled
        && !is_error
        && drift.is_none()
    {
        drift = Some("all changes from this attempt were reverted by --strict-files. Check --files".into());
    }
    let review_applicable = drift.is_none()
        && ctx.reviewer.is_some()
        && !is_blocked
        && !is_timeout
        && !is_cancelled
        && !is_error
        && !verify_failed;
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
                    patch_file::detect_unreported_mutation_ai(&ctx.core.ai, &ctx.task, &sub_reply).await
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
        if let Some(new_turn) = verify::send_sub_followup_prompt(&ctx, &nudge).await {
            ctx.after_turn = new_turn;
            let _ = wait_while_sub_working(&ctx).await;
            let orig_reply = sub_reply.clone();
            merge_fix_reply_and_usage(&ctx, &mut sub_reply, &mut turn_usage, &mut sub_live, &mut turn_entries).await;
            if let (_, Some(nr)) = patch_file::extract_and_strip_sub_receipt(&sub_reply) {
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
            sub_reply = orig_reply;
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
        Some(patch_slot.display().to_string())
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
    // Bind the sub-authored patch content hash now (after any auto-fix/nudge re-export) so
    // rollback can refuse a `.patch` that was replaced or truncated after this dispatch.
    let sub_patch_hash = sub_patch_raw.as_deref().map(|p| crate::drove::crypto::sha256_hex(p.as_bytes()));

    let id = ctx.dispatch_id.clone();
    let checkout = ctx.isolation.as_ref().map(|i| i.worktree_dir.clone());
    let (mut evidence, external_repos, external_files) = tokio::task::spawn_blocking(move || {
        let evidence = evidence::collect(&id, checkout.as_deref(), &mut external_repos, &mut external_files);
        (evidence, external_repos, external_files)
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?;
    if let Some(receipt) = &sub_receipt
        && receipt.changed
    {
        if files.is_empty() && evidence.patches.is_empty() && evidence.issues.is_empty() {
            evidence.issues.push("receipt reports changes but no local candidate or external diff was saved".into());
        }
        for target in &receipt.targets {
            if !files.iter().any(|f| &f.path == target)
                && !evidence.patches.iter().any(|p| {
                    p.files.contains(target) || p.files.iter().any(|name| target == &format!("{}/{name}", p.repo))
                })
            {
                evidence.issues.push(format!("missing external target {target}"));
            }
        }
    }
    let review_skipped_reason =
        if !evidence.issues.is_empty() { Some("incomplete external evidence".into()) } else { review_skipped_reason };
    let review_eligible = review_applicable && review_skipped_reason.is_none();
    let mut review: Option<PairReviewResult> = None;
    let mut review_base_ref: Option<String> = None;
    if review_eligible && let Some(rev) = ctx.reviewer.clone() {
        ctx.core.pair.update_binding_state(&ctx.core, &ctx.main_addr, |b| {
            b.status = PairStatus::Reviewing;
            b.updated_ms = now_ms();
        });
        let round = ctx.prev_review_round.saturating_add(1).clamp(1, rev.max_rounds);
        review_base_ref = ctx
            .prev_review_base_ref
            .clone()
            .or_else(|| ctx.isolation.as_ref().map(|i| i.base_commit.clone()))
            .or_else(|| ctx.pre_ref.clone());
        let review_diff_excerpt = if patch_file.is_some() { diff_excerpt.as_str() } else { "" };
        review = Some(
            reviewer::run_dispatch_review(
                &ctx,
                &rev,
                round,
                post_ref.as_deref(),
                &files,
                &external_repos,
                &external_files,
                &evidence.patches,
                &unreported_workspace_files,
                patch_file.as_deref(),
                patch_truncated,
                mutation_detected,
                review_diff_excerpt,
                verify.as_ref(),
                &sub_reply,
            )
            .await,
        );
    }
    if review.is_some() {
        drift = ctx.isolation.as_ref().and_then(|i| isolation::drift(i, pinned.as_ref()));
    }
    if let Err(error) = evidence::check(&evidence.patches) {
        evidence.issues.push(error);
        if let Some(r) = review.as_mut() {
            r.verdict = "changes_requested".into();
            r.summary = "External review material changed. Export again.".into();
        }
    }
    let status_str = if is_blocked {
        "blocked"
    } else if is_timeout {
        "timeout"
    } else if is_cancelled {
        "cancelled"
    } else if is_error {
        "error"
    } else if drift.is_some() {
        "workspace_changed"
    } else if verify_failed {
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
        match crate::worktree::reuse::save(&iso.repo_root, &iso.worktree_dir, &iso.base_commit, &ctx.dispatch_id) {
            Ok(Some(name)) => format!(" Recovery: {name}"),
            Ok(None) => String::new(),
            Err(e) => format!(" Recovery snapshot failed: {e}"),
        }
    } else {
        String::new()
    };
    let next_pair_status = match status_str {
        "blocked" => PairStatus::Blocked,
        "error" => PairStatus::Error,
        _ => PairStatus::Ready,
    };

    // Assemble per-turn token usage telemetry (including any verify auto-fix round).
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
            &files,
            &external_files,
            &unhinted_files,
            verify.as_ref(),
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
                    // Reviewer process failed: keep the sub-agent's valid work, respawn next review.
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
        }
        if status_str == "error" {
            b.last_error = Some(final_summary.clone());
        } else {
            b.last_error = None;
        }
        if status_str == "pending" && let Some(c) = pinned {
            final_summary.push_str(&format!("\nPending candidate {} for {}. Inspect with h2 pair diff, then choose merge, merged --commit <sha>, or reject.",c.commit,c.target_branch));
        }
        if let Some(reason) = &drift {
            final_summary = format!("workspace_changed: {reason}. Clean up or re-dispatch and verify again.");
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
        let rec = PairDispatchRecord {
            by_main: false,
            verify_cmd: ctx.verify_cmd.clone(),
            id: ctx.dispatch_id.clone(),
            task_id: Some(ctx.task_id.clone()),
            task_title: ctx.task_title.clone(),
            task: ctx.task.clone(),
            sub_addr: Some(ctx.sub_addr.clone()),
            attempt_base: pinned.as_ref().and(start.retained()).map(|(sha,_)|sha.to_owned()),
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
            verify: verify.clone(),
            review: review.clone(),
            review_skipped_reason: review_skipped_reason.clone(),
            usage: usage_opt.clone(),
            worktree: ctx.isolation.as_ref().map(|i| i.worktree_dir.to_string_lossy().into_owned()),
            candidate: pinned.clone(),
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
    let keep = matches!(
        status_str,
        "done" | "workspace_changed" | "pending" | "verify_failed" | "changes_requested" | "blocked"
    );
    let candidate = if keep { scoped.candidate.take() } else { scoped.candidate.clone() };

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
        verify,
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
