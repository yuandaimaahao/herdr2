//! Dispatch setup and delivery for both ACP and CLI workers.
use super::task_record::{DispatchTaskFields, PairTaskRecord};
use super::*;

enum ContinuationReq {
    Resume(dialogue::PairResumeParams),
    Nudge(nudge::PairNudgeParams),
}

impl PairRuntime {
    pub async fn dispatch(&self, core: &Arc<Core>, p: PairDispatchParams) -> Result<PairDispatchResult, RpcError> {
        self.start_dispatch(core, p, None).await
    }

    pub(crate) async fn resume_dialogue(
        &self,
        core: &Arc<Core>,
        r: dialogue::PairResumeParams,
    ) -> Result<PairDispatchResult, RpcError> {
        let p = PairDispatchParams { caller: Some(r.caller.clone()), ..Default::default() };
        self.start_dispatch(core, p, Some(ContinuationReq::Resume(r))).await
    }

    pub(crate) async fn nudge_receipt(
        &self,
        core: &Arc<Core>,
        n: nudge::PairNudgeParams,
    ) -> Result<PairDispatchResult, RpcError> {
        let p = PairDispatchParams { caller: Some(n.caller.clone()), wait: n.wait, ..Default::default() };
        self.start_dispatch(core, p, Some(ContinuationReq::Nudge(n))).await
    }

    async fn start_dispatch(
        &self,
        core: &Arc<Core>,
        mut p: PairDispatchParams,
        continuation_req: Option<ContinuationReq>,
    ) -> Result<PairDispatchResult, RpcError> {
        p.slice =
            p.slice.as_ref().map(PairSliceSpec::validate_and_sanitize).transpose().map_err(RpcError::invalid_params)?;
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        if continuation_req.is_none() && p.task.trim().is_empty() {
            return Err(RpcError::invalid_params("dispatch task cannot be empty"));
        }
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), true)?;
        eligibility::check_worker_access(core, &main_addr)?;
        if p.wake_main && (p.wait || !matches!(TargetKey::parse(&main_addr), Some(TargetKey::Agent(_)))) {
            return Err(RpcError::invalid_params("wakeMain requires wait=false and an ACP main"));
        }
        if p.wake_main {
            takeover::check_caller(core, &main_addr, p.caller.as_deref())?;
        }
        // Return the startup question to the caller while Core retains this attempt and its lock.
        let core = core.clone();
        let (blocked, question) = tokio::sync::oneshot::channel();
        let mut delivery = tokio::spawn(async move {
            meter::scope(
                &core,
                &main_addr,
                core.pair.dispatch_inner(&core, p, main_addr.clone(), blocked, continuation_req),
            )
            .await
        });
        let completed = tokio::select! {
            result = &mut delivery => result,
            message = question => match message {
                Ok(result) => return Ok(result),
                Err(_) => delivery.await,
            },
        };
        completed.map_err(|e| RpcError::internal(format!("dispatch interrupted: {e}")))?
    }

    async fn dispatch_inner(
        &self,
        core: &Arc<Core>,
        p: PairDispatchParams,
        main_addr: String,
        blocked: tokio::sync::oneshot::Sender<PairDispatchResult>,
        continuation_req: Option<ContinuationReq>,
    ) -> Result<PairDispatchResult, RpcError> {
        let lock = self.dispatch_lock_for(&main_addr);
        let guard = lock.try_lock_owned().map_err(|_| {
            RpcError::new(
                "busy",
                format!("paired sub-agent for {main_addr} is already executing a dispatch"),
                "use `h2 pair steer` to guide it or wait for the current dispatch to finish",
            )
        })?;
        let active_op = core.pair.begin_cancellable_op(&main_addr, "dispatch", "preparing");

        let binding = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.bindings.get(&main_addr).cloned().ok_or_else(|| {
                RpcError::new(
                    "not_found",
                    format!("{main_addr} has no paired sub-agent"),
                    "bind one first with `h2 pair bind --agent <preset>`",
                )
            })?
        };

        if binding.takeover.is_some() {
            return Err(RpcError::new("invalid_state", "main owns this checkout", "use pair finish or rollback"));
        }
        let (p, decisions, resumed_from_id, nudged_rev) = match &continuation_req {
            Some(ContinuationReq::Resume(request)) => {
                let (params, context) = dialogue::continuation(&binding, request)?;
                (params, Some(context), Some(request.dispatch_id.clone()), None)
            }
            Some(ContinuationReq::Nudge(request)) => {
                let (params, context, rev) = nudge::continuation(&binding, request)?;
                (params, Some(context), Some(request.dispatch_id.clone()), Some(rev))
            }
            None => {
                if !p.new_task
                    && binding.history.last().is_some_and(|r| {
                        r.status == "changes_requested"
                            && r.paused.as_ref().is_some_and(|pause| pause.epoch == binding.binding_epoch)
                    })
                {
                    return Err(RpcError::new(
                        "invalid_state",
                        "paused task requires a decision",
                        "check pair inbox, reply and resume or take over",
                    ));
                }
                (p, None, None, None)
            }
        };
        let is_rework = continuation_req.is_some()
            || (!p.new_task && binding.history.last().is_some_and(|r| isolation::repairable_status(&r.status)));
        let split_advisory = sizing::evaluate_dispatch(self.config_get().split_guard_mode, &p, &binding, is_rework)?;
        // A persisted reviewer policy must still be enforceable after a restart.
        reviewer_access::validate(&binding.spec)?;
        scope::validate_hints(&p.files_hint, p.strict_files)?;
        // A surviving worker may still be processing the interrupted turn.
        if matches!(binding.status, PairStatus::Error | PairStatus::Blocked) {
            let view = enrich_binding(core, binding.clone());
            if (view.sub_live
                && (view.sub_state.as_deref() == Some("working")
                    || view.pending_permission.is_some()
                    || view.pending_question.is_some()))
                || (view.reviewer_live && view.reviewer_state.as_deref() == Some("working"))
            {
                return Err(RpcError::new(
                    "busy",
                    "the previous pair turn is still active",
                    "resolve outstanding prompts or reset the worker before continuing",
                ));
            }
        }
        let current_main_turn = current_target_turn(core, &main_addr);
        // Only a directory replacement invalidates a warm reviewer's cwd.
        let is_provider = provider::bound(Path::new(&binding.cwd));
        if is_provider && p.from_dirty {
            return Err(RpcError::invalid_params(
                "--from-dirty is only supported for Git workspaces; workspace providers use their own isolation workflow",
            ));
        }
        let requested_verification = p.verification.clone().map(|v| v.normalize()).transpose()?;
        if requested_verification.is_some() && !is_provider {
            return Err(RpcError::invalid_params("verification requires a workspace provider checkout"));
        }
        let auto_ctx_action = if !is_rework && continuation_req.is_none() {
            self.auto_govern_context_before_dispatch(core, &main_addr, &p).await
        } else {
            None
        };
        let binding = if auto_ctx_action.is_some() {
            self.inner
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .state
                .bindings
                .get(&main_addr)
                .cloned()
                .unwrap_or(binding)
        } else {
            binding
        };
        let preparing = Instant::now();
        // Generated before checkout preparation: the isolated task branch (commit-mode
        // delivery) is named from this dispatch's task id, which the preparation must agree on.
        let dispatch_id = crate::crypto::rand_id("dp");
        let (binding, iso) = self.prepare_checkout(binding, p.new_task, &dispatch_id, true, p.from_dirty).await?;
        if decisions.is_some() && !iso.continuing {
            return Err(RpcError::new(
                "invalid_state",
                "original checkout unavailable",
                "inspect the retained worktree",
            ));
        }
        self.note_turn_pair_activity(core, &main_addr);
        if iso.freshly_created
            && let Some(tk) = binding.reviewer_addr.as_deref().and_then(parse_sub_target)
        {
            self.update_binding_state(core, &main_addr, |b| b.reviewer_addr = None);
            terminate_sub_targets(core, &[tk], true).await;
        }
        let iso_dir = iso.ctx.worktree_dir.to_string_lossy().into_owned();
        let started_at = Instant::now();
        let created_ms = now_ms();
        let task_title = p
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| summarize_title(&p.task));

        // A new task uses its first dispatch ID. Old records without taskId can
        // anchor a repair by their last known dispatch without guessing earlier history.
        let task_id = isolation::effective_task_id(&binding, &iso_dir, iso.continuing, &dispatch_id);
        let effective_verification = if iso.continuing {
            requested_verification.clone().or_else(|| {
                binding.tasks.get(&task_id).and_then(|t| t.verification.clone()).or_else(|| {
                    binding
                        .history
                        .last()
                        .filter(|r| r.task_id.as_deref() == Some(&task_id))
                        .and_then(|r| r.verification.clone())
                })
            })
        } else {
            requested_verification.clone()
        };
        let record = PairDispatchRecord {
            resumed_from: resumed_from_id,
            nudged_rev,
            delivery: if is_provider {
                None
            } else if iso.ctx.task_branch.is_some() {
                Some("commits".into())
            } else {
                Some("snapshots".into())
            },
            verify_cmd: p.verify_cmd.clone(),
            verification: effective_verification.clone(),
            verification_result: None,
            id: dispatch_id.clone(),
            task_id: Some(task_id.clone()),
            task_title: task_title.clone(),
            task: p.task.clone(),
            out_of_scope: p.out_of_scope.clone(),
            slice: p.slice.clone(),
            split_advisory: split_advisory.clone(),
            sub_addr: None,
            worktree: Some(iso_dir.clone()),
            status: "dispatching".into(),
            summary: "dispatch in progress".into(),
            created_ms,
            ..Default::default()
        };
        let mut task = binding.tasks.get(&task_id).cloned().unwrap_or_else(|| {
            PairTaskRecord::refresh_from_dispatch(
                &task_id,
                &p.task,
                DispatchTaskFields { title: Some(&task_title), ..Default::default() },
                created_ms,
            )
        });
        task.update_from_dispatch(
            DispatchTaskFields {
                title: Some(&task_title),
                acceptance: p.acceptance.as_deref(),
                constraints: p.constraints.as_deref(),
                out_of_scope: p.out_of_scope.as_deref(),
                slice: p.slice.as_ref(),
                scope_files: &p.files_hint,
            },
            created_ms,
        );
        if effective_verification.is_some() {
            task.verification = effective_verification.clone();
        }
        task.push_progress("dispatched", Some(dispatch_id.clone()), created_ms);
        let task_anchor = (iso.continuing
            && (task.version > 0 || task.constraints.is_some() || task.acceptance.is_some()))
        .then(|| task.worker_anchor());
        let task_rev = task.version;
        let mut attempt = attempt::Attempt::begin(
            core,
            &binding,
            guard,
            record,
            Some((task, started_at.duration_since(preparing).as_millis() as u64)),
        )?;
        // Record startup failures against the newly selected task, even if the
        // previous task happened to occupy the same directory.
        let (sub_target, sub_addr, freshly_spawned, use_quiet) = match self.ensure_sub_agent(core, &binding).await {
            Ok(worker) => worker,
            Err(e) => {
                attempt.fail_before_submission(&e.message);
                return Err(e);
            }
        };
        if is_provider && iso.freshly_created {
            self.schedule_retirement(core);
        }
        let attached = if is_main_open(core, &main_addr) {
            attempt.attach_worker(&sub_addr, freshly_spawned)
        } else {
            Err(RpcError::new("unavailable", format!("main session {main_addr} closed while starting worker"), ""))
        };
        let rollback_notices = match attached {
            Ok(notices) => notices,
            Err(e) => {
                terminate_sub_targets(core, &[sub_target], true).await;
                attempt.fail_before_submission(&e.message);
                return Err(e);
            }
        };
        if let Some(previous) = binding.history.last()
            && previous.worktree.as_deref() == Some(iso_dir.as_str())
            && let Some(old) = &previous.candidate
        {
            let _ = crate::worktree::drop_candidate_ref(&iso.ctx.repo_root, old);
        }
        let start_ref =
            iso.continuing.then(|| pair_checkpoint_ref(&self.session_slug, &main_addr, &dispatch_id, "pre"));
        let start = match scope::Start::capture(&iso.ctx, start_ref).await {
            Ok(start) => start,
            Err(e) => {
                attempt.fail_before_submission(&e.message);
                return Err(e);
            }
        };

        // 2. Turn-aware distilled context sync from main -> sub:
        //    - Scoped dispatches with explicit `--files` hints use compact budgets (3 KiB bootstrap / 2 KiB refresh)
        //      unless `--sync-context true` is explicitly requested; unscoped dispatches use 6 KiB / 3 KiB.
        //    - Immediate rework dispatches within the same main turn: 0 bytes (preserve sub KV cache).
        let want_sync = p.sync_context.unwrap_or(binding.spec.auto_sync_context);
        let needs_bootstrap = !binding.context_synced || freshly_spawned;
        let main_turn_advanced = current_main_turn > binding.last_synced_main_turn;
        let mut context_sections = vec![format!("[Workspace] {}", iso.ctx.notice)];
        let mut synced_now = false;
        if want_sync && (needs_bootstrap || main_turn_advanced) {
            let scoped = !p.files_hint.is_empty() && p.sync_context != Some(true);
            let max_bytes = match (needs_bootstrap, scoped) {
                (true, true) => 3 * 1024,
                (false, true) => 2 * 1024,
                (true, false) => 6 * 1024,
                (false, false) => 3 * 1024,
            };
            // Task-focused context distillation: a concise task+files hint steers the Core AI
            // summary toward conventions/decisions relevant to this dispatch (never the full task).
            let task_head: String = p.task.trim().chars().take(240).collect();
            let mut focus_hint = String::new();
            if !task_head.is_empty() {
                focus_hint.push_str(&task_head);
            }
            if !p.files_hint.is_empty() {
                if !focus_hint.is_empty() {
                    focus_hint.push_str(" — ");
                }
                focus_hint.push_str(&format!("Files: {}", p.files_hint.join(", ")));
            }
            let focus_hint = (!focus_hint.is_empty()).then_some(focus_hint);
            if let Some(envelope) = crate::api::handoff::build_pair_sync_context(
                core,
                &main_addr,
                &binding.cwd,
                max_bytes,
                focus_hint.as_deref(),
            )
            .await
            {
                context_sections.push(envelope);
                synced_now = true;
            }
        }
        if !rollback_notices.is_empty() {
            context_sections.push(format!("[Workspace Rollback Notice]\n{}", rollback_notices.join("\n")));
        }
        let continuation = decisions.map(|task| PairDispatchParams { task, ..p.clone() });
        let (inferred_files, inferred_acceptance) = if continuation.is_some() {
            (Vec::new(), None)
        } else {
            enrich_sparse_dispatch(&core.ai, &binding.cwd, &p).await
        };
        if continuation.is_none()
            && let Some(ref snap) = binding.last_slice_snapshot
            && interface_snap::should_inject_snapshot(
                snap,
                &p,
                &inferred_files,
                freshly_spawned || !binding.context_synced || auto_ctx_action.is_some(),
            )
            && let Some(block) = interface_snap::format_prompt_block(snap)
        {
            context_sections.push(block);
        }
        context_sections.extend(task_anchor);
        let context_prefix = context_sections.join("\n\n");

        // 3. v2: no owner-side pre-dispatch checkpoint. The sub-agent executes in an isolated
        // detached worktree pinned against its immutable base commit, so the owner checkout is
        // never modified (regardless of `auto_checkpoint`) and needs no snapshot to protect it.
        let pre_ref: Option<String> = None;
        let checkpoint_skipped = true;

        let pre_context_used = match sub_target {
            TargetKey::Agent(sub_id) => {
                core.lock().reg.agents.get(&sub_id).and_then(|a| a.context_usage.map(|u| u.used)).unwrap_or(0)
            }
            TargetKey::Terminal(_) => {
                if freshly_spawned {
                    0
                } else {
                    binding.total_usage.context_used
                }
            }
        };

        // 4. Prepare temporary `.patch` slot and send structured task prompt to sub-agent (`a*` ACP or `t*` PTY).
        let _ = patch_file::prepare_dispatch_patch_slot(&dispatch_id);
        let workspace_notice = detect_workspace_conflicts(core, &main_addr, Some(&sub_addr), &binding.cwd);
        let rpc_receipt = freshly_spawned || binding.receipt_verifier.is_some();
        let mut prompt = if rpc_receipt {
            build_dispatch_prompt_rpc_receipt(
                &dispatch_id,
                &context_prefix,
                continuation.as_ref().unwrap_or(&p),
                workspace_notice.as_deref(),
                InferredHints { files: &inferred_files, acceptance: inferred_acceptance.as_deref() },
                if is_provider { WorkspaceMode::Provider } else { WorkspaceMode::Git },
                iso.ctx.task_branch.as_deref(),
            )
        } else {
            build_dispatch_prompt(
                &dispatch_id,
                &context_prefix,
                continuation.as_ref().unwrap_or(&p),
                workspace_notice.as_deref(),
                InferredHints { files: &inferred_files, acceptance: inferred_acceptance.as_deref() },
                if is_provider { WorkspaceMode::Provider } else { WorkspaceMode::Git },
                iso.ctx.task_branch.as_deref(),
            )
        };
        if let Some(ref spec) = effective_verification {
            prompt.push_str(&verification::prompt_section(spec));
        }
        if rpc_receipt {
            let identity = json!({"version":1,"dispatchId":dispatch_id,"taskId":task_id,"bindingEpoch":binding.binding_epoch,"taskRev":task_rev,"complete":true});
            prompt.push_str(&cli_worker_protocol_section(&identity, iso.ctx.task_branch.is_some(), p.wait));
        }
        // ACP reply/extraction floor: only transcript entries appended from here on belong to
        // this dispatch (prior-task assistant blocks and edit tool calls stay out, N9). The
        // cursor is monotonic across `evict_old`, so a full warm transcript never loses the
        // new turn's entries (finding 4).
        let start_transcript_cursor = match sub_target {
            TargetKey::Agent(sub_id) => acp_transcript_cursor(core, sub_id),
            TargetKey::Terminal(_) => 0,
        };
        let mut cli_boundary = cli_telemetry::CliTurnBoundary { sent_ms: created_ms, ..Default::default() };
        let after_turn = match sub_target {
            TargetKey::Agent(sub_id) => match core.send(sub_id, &prompt, false, None, Some(&main_addr)).await {
                Ok(s) => s.after_turn,
                Err(err) => {
                    if let Some(ref pre) = pre_ref {
                        spawn_delete_pair_refs(binding.cwd.clone(), vec![pre.clone()]);
                    }
                    attempt.finish(PairStatus::Error, &err.message);
                    return Err(err);
                }
            },
            TargetKey::Terminal(sub_tid) => {
                let (term_turn, term_reported, visible_tail) = {
                    let mut st = core.lock();
                    if let Some(t) = st.pty_reg.terminals.get_mut(&sub_tid) {
                        t.pending_permission = None;
                        t.pending_question = None;
                        t.pending_perm_keys = None;
                        t.pending_perm_fingerprint = None;
                    }
                    let tail = visible_cli_screen_tail(&st, sub_tid, 24);
                    let t = st.pty_reg.terminals.get(&sub_tid);
                    (t.map_or(0, |t| t.turn), t.is_some_and(|t| t.reported), tail)
                };
                let in_startup_dialog = crate::templates::is_pty_startup_dialog(&visible_tail);
                let needs_initial_gate = freshly_spawned
                    || in_startup_dialog
                    || (term_turn == 0 && !term_reported && !crate::templates::is_cli_prompt_ready(&visible_tail));

                if needs_initial_gate {
                    match wait_for_cli_dispatch_ready(core, sub_tid, use_quiet).await {
                        CliReadyOutcome::Ready => {}
                        CliReadyOutcome::StartupDialog(dialog_tail) => {
                            let inferred_keys = infer_startup_dialog_keys(&dialog_tail);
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
                                    name: format!("Cancel ({no_k})"),
                                    kind: "reject_once".into(),
                                });
                            }
                            let prompt_desc = if inferred_keys.0.is_some() {
                                format!(
                                    "CLI sub-agent {sub_addr} is waiting on a startup confirmation dialog. Inspect `h2 read {sub_addr}` first. Approve via `h2 approve {sub_addr}` to resume this dispatch or use `h2 deny {sub_addr}` to cancel."
                                )
                            } else {
                                format!(
                                    "CLI sub-agent {sub_addr} is waiting on an unrecognized startup choice. Inspect `h2 read {sub_addr}` and cancel with `h2 deny {sub_addr}`. Resolve the prompt in the terminal before retrying."
                                )
                            };
                            let pp = PublicPermission {
                                request_id: format!("pty-startup-{dispatch_id}"),
                                session_id: sub_addr.clone(),
                                title: prompt_desc.clone(),
                                kind: Some("startup_dialog".into()),
                                options,
                            };
                            let (answer, decision) = tokio::sync::oneshot::channel();
                            self.startup_prompts
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .insert(pp.request_id.clone(), answer);
                            if let Some(t) = core.lock().pty_reg.terminals.get_mut(&sub_tid) {
                                t.pending_permission = Some(pp.clone());
                                t.pending_perm_keys = Some(inferred_keys);
                                t.pending_perm_fingerprint = crate::ai::compute_pty_prompt_fingerprint(&dialog_tail);
                            }
                            let elapsed_ms = dispatch_elapsed_ms(created_ms, started_at, now_ms());
                            let summary =
                                format!("sub-agent blocked awaiting startup confirmation dialog · {prompt_desc}");
                            let (sub_reply, _) = truncate_utf8(dialog_tail.trim(), MAX_SUB_REPLY_BYTES);
                            let _ = blocked.send(PairDispatchResult {
                                task_id: Some(task_id.clone()),
                                slice: p.slice.clone(),
                                split_advisory: split_advisory.clone(),
                                size_metrics: None,
                                dispatch_id: dispatch_id.clone(),
                                main_addr: main_addr.clone(),
                                sub_addr: sub_addr.clone(),
                                status: "blocked".into(),
                                worktree: Some(iso_dir.clone()),
                                candidate: None,
                                summary,
                                sub_reply,
                                files: Vec::new(),
                                patch_file: None,
                                patch_truncated: false,
                                external_repos: Vec::new(),
                                external_files: Vec::new(),
                                external_patches: Vec::new(),
                                evidence_issues: Vec::new(),
                                unhinted_files: Vec::new(),
                                reverted_unhinted_files: Vec::new(),
                                diff_excerpt: String::new(),
                                diff_truncated: false,
                                verify: None,
                                worker_check: None,
                                receipt_state: Some("missing".into()),
                                review: None,
                                review_skipped_reason: None,
                                usage: None,
                                consecutive_failures: binding.consecutive_failures,
                                circuit_breaker_tripped: binding.consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT,
                                pre_ref: None,
                                post_ref: None,
                                checkpoint_skipped,
                                pending_permission: Some(pp.clone()),
                                pending_question: None,
                                elapsed_ms,
                            });
                            // Observable async phase: the dispatch is blocked on a startup
                            // dialog. Rides the existing binding-change notification.
                            let _ = self.try_update_binding_state(core, &main_addr, |b| {
                                if let Some(tr) = b.tasks.get_mut(&task_id) {
                                    tr.push_progress("blocked", Some(prompt_desc.clone()), now_ms());
                                }
                            });
                            if let Err(reason) =
                                self.await_startup(core, sub_tid, &pp.request_id, decision, use_quiet).await
                            {
                                attempt.fail_before_submission(&reason);
                                return Err(RpcError::new("send_failed", reason, ""));
                            }
                        }
                        CliReadyOutcome::Failed(msg) => {
                            if let Some(ref pre) = pre_ref {
                                spawn_delete_pair_refs(binding.cwd.clone(), vec![pre.clone()]);
                            }
                            attempt.fail_before_submission(&msg);
                            return Err(RpcError::new("send_failed", msg, ""));
                        }
                    }
                    // Wait briefly for interactive TUIs to enable bracketed paste (`DEC 2004`) if `use_quiet` is set;
                    // for simple line-oriented CLIs without bracketed paste, collapse internal newlines so the
                    // multi-section prompt submits as one cohesive turn instead of splitting early.
                    if use_quiet {
                        let deadline = Instant::now() + Duration::from_millis(600);
                        while Instant::now() < deadline {
                            if core.lock().screens.get(&sub_tid).is_some_and(|s| s.dec_mode(2004)) {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
                let bracketed = core.lock().screens.get(&sub_tid).is_some_and(|s| s.dec_mode(2004));
                if !bracketed && prompt.contains('\n') {
                    prompt = flatten_prompt_for_line_cli(&prompt);
                }
                cli_boundary = cli_telemetry::capture_cli_turn_boundary(core, sub_tid, &binding.spec.agent).await;
                let sent = if needs_initial_gate || term_turn == 0 {
                    core.send_first_task(sub_tid, &prompt).await
                } else {
                    core.pty_send(sub_tid, &prompt, false, None).await
                };
                match sent {
                    Ok(s) => s.turn,
                    Err(err) => {
                        if let Some(ref pre) = pre_ref {
                            spawn_delete_pair_refs(binding.cwd.clone(), vec![pre.clone()]);
                        }
                        attempt.finish(PairStatus::Error, &err.message);
                        return Err(err);
                    }
                }
            }
        };

        self.update_binding_state(core, &main_addr, |b| {
            if b.active_dispatch_id.as_deref() != Some(&dispatch_id) {
                return;
            }
            if synced_now {
                b.context_synced = true;
                b.last_synced_main_turn = current_main_turn;
            }
            if !p.wait
                && let Some(record) = b.history.last_mut().filter(|r| r.id == dispatch_id)
            {
                record.async_notice_epoch = Some(b.binding_epoch);
            }
            if let Some(task) = b.tasks.get_mut(&task_id) {
                task.push_progress("submitted", Some(dispatch_id.clone()), now_ms());
            }
        });

        // `0.0` (the universal default) means NO execution time cap while the sub-agent is alive & working;
        // a positive `--timeout` acts as an inactivity/stall threshold (never killing an actively progressing agent).
        let stall_timeout_secs =
            p.timeout.filter(|s| s.is_finite() && *s >= 0.0).unwrap_or(binding.spec.dispatch_timeout_sec as f64);
        let (reviewer_spec, prior_review, prev_review_round, prev_review_base_ref) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(&main_addr);
            (
                b.and_then(|b| b.spec.active_reviewer().cloned()),
                b.filter(|b| b.review_round > 0).and_then(|b| {
                    b.history
                        .iter()
                        .rev()
                        .find(|r| r.review.is_some() && r.task_id.as_ref().unwrap_or(&r.id) == &task_id)
                        .and_then(|r| r.review.clone())
                }),
                b.map_or(0, |b| b.review_round),
                b.and_then(|b| b.review_base_ref.clone()),
            )
        };
        let fin_ctx = DispatchFinalizeCtx {
            core: core.clone(),
            main_addr: main_addr.clone(),
            sub_target,
            sub_addr: sub_addr.clone(),
            sub_agent_name: binding.spec.agent.clone(),
            custom_argv: !binding.spec.argv.is_empty(),
            cwd: iso.ctx.exec_cwd_string(),
            session_slug: self.session_slug.clone(),
            dispatch_id: dispatch_id.clone(),
            task_id: task_id.clone(),
            task_title: task_title.clone(),
            task: p.task.clone(),
            files_hint: p.files_hint.clone(),
            verify_cmd: p.verify_cmd.clone(),
            verification: effective_verification,
            strict_files: p.strict_files,
            acceptance: p.acceptance.clone(),
            constraints: p.constraints.clone(),
            out_of_scope: p.out_of_scope.clone(),
            slice: p.slice.clone(),
            split_advisory: split_advisory.clone(),
            pre_ref: pre_ref.clone(),
            checkpoint_skipped,
            pre_context_used,
            after_turn,
            start_transcript_cursor,
            cli_boundary,
            stall_timeout_secs,
            created_ms,
            started_at,
            reviewer: reviewer_spec,
            prior_review,
            prev_review_round,
            prev_review_base_ref,
            main_turn: current_main_turn,
            review_mode: p.review_mode,
            isolation: Some(iso.ctx.clone()),
            explore_send_base: None,
        };

        // Core owns completion even when the waiting client disconnects.
        active_op.set_phase("running_worker");
        let completion = tokio::spawn(meter::inherit(async move {
            let _op = active_op;
            attempt.run(fin_ctx, start, p.wake_main).await
        }));
        if !p.wait {
            let async_elapsed_ms = dispatch_elapsed_ms(created_ms, started_at, now_ms());
            return Ok(PairDispatchResult {
                task_id: Some(task_id),
                slice: p.slice.clone(),
                split_advisory: split_advisory.clone(),
                size_metrics: None,
                dispatch_id,
                main_addr,
                sub_addr,
                status: "dispatching".into(),
                worktree: Some(iso_dir.clone()),
                candidate: None,
                summary: "dispatched asynchronously".into(),
                sub_reply: String::new(),
                files: Vec::new(),
                patch_file: None,
                patch_truncated: false,
                external_repos: Vec::new(),
                external_files: Vec::new(),
                external_patches: Vec::new(),
                evidence_issues: Vec::new(),
                unhinted_files: Vec::new(),
                reverted_unhinted_files: Vec::new(),
                diff_excerpt: String::new(),
                diff_truncated: false,
                verify: None,
                worker_check: None,
                receipt_state: Some("missing".into()),
                review: None,
                review_skipped_reason: None,
                usage: None,
                consecutive_failures: binding.consecutive_failures,
                circuit_breaker_tripped: binding.consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT,
                pre_ref,
                post_ref: None,
                checkpoint_skipped,
                pending_permission: None,
                pending_question: None,
                elapsed_ms: async_elapsed_ms,
            });
        }

        completion.await.map_err(|e| RpcError::internal(format!("dispatch interrupted: {e}")))?
    }
}
