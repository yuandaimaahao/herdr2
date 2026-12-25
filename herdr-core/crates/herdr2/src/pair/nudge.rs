//! Weak-model compliance helpers for Pair CLI workers:
//! 1. Oral blocking-question promotion (`source: "ai_extracted"`) into the durable Pair mailbox
//!    when a CLI worker asks a question in terminal prose without calling `h2 pair worker ask`.
//! 2. Explicit at-most-once missing-receipt nudge (`pair.nudge` / `h2 pair nudge --id <id>`) that
//!    prompts a settled worker in place to submit its authenticated `h2 pair receipt` without
//!    ever fabricating a receipt or risking infinite loops.

use super::mailbox::{MessageKind, PairMessage, append, pending};
use super::*;
use crate::permissions::PublicQuestion;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairNudgeParams {
    pub caller: String,
    pub dispatch_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_rev: Option<u64>,
    #[serde(default = "default_true")]
    pub wait: bool,
}

fn default_true() -> bool {
    true
}

fn sanitize_question_text(raw: &str) -> Option<String> {
    let redacted = crate::ai::compact::redact_secrets(raw);
    let collapsed: String = redacted
        .chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string();
    if collapsed.is_empty() {
        return None;
    }
    let mut end = collapsed.len().min(1800);
    while end > 0 && !collapsed.is_char_boundary(end) {
        end -= 1;
    }
    let bounded = collapsed[..end].trim().to_string();
    (!bounded.is_empty()).then_some(bounded)
}

/// Promotes an AI-arbitrated oral terminal question from a settled CLI worker into the durable
/// Pair mailbox (`source = "ai_extracted"`) when the worker forgot to invoke `h2 pair worker ask`,
/// converting a dead-end PTY block into a standard resumable Pair decision pause.
pub(super) fn promote_oral_cli_question(
    ctx: &DispatchFinalizeCtx,
    pending_question: &mut Option<PublicQuestion>,
    is_blocked: &mut bool,
) {
    let TargetKey::Terminal(sub_tid) = ctx.sub_target else {
        return;
    };
    if !*is_blocked || !ctx.core.ai.status_arbitration_enabled() {
        return;
    }
    let Some(pq) = pending_question.as_ref() else {
        return;
    };
    let raw_text =
        pq.questions.first().map(|q| q.question.as_str()).filter(|s| !s.trim().is_empty()).unwrap_or(&pq.title);
    let Some(clean_text) = sanitize_question_text(raw_text) else {
        return;
    };

    let raw_opts: Vec<String> = pq
        .questions
        .first()
        .map(|q| {
            q.options
                .iter()
                .filter_map(|o| {
                    let s = crate::ai::compact::redact_secrets(o.label.trim());
                    let s = s.trim().to_string();
                    (!s.is_empty() && s.len() <= 240 && !s.chars().any(char::is_control)).then_some(s)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut dedup_opts: Vec<String> = Vec::new();
    for opt in raw_opts {
        if !dedup_opts.contains(&opt) && dedup_opts.len() < 6 {
            dedup_opts.push(opt);
        }
    }
    let is_proposal = (2..=6).contains(&dedup_opts.len());

    let committed = {
        let mut inner = ctx.core.pair.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(b) = inner.state.bindings.get(&ctx.main_addr) else {
            return;
        };
        let Some(r) = b.history.last() else {
            return;
        };
        if r.id != ctx.dispatch_id {
            return;
        }
        let Some(rev) = b.tasks.get(&ctx.task_id).map(|t| t.version) else {
            return;
        };
        // Never duplicate if the worker already posted a structured question/proposal/blocker.
        if r.messages.iter().any(|m| m.task_rev == rev && m.kind.needs_reply()) {
            return;
        }
        let msg_id = format!("ai_q_v{rev}");
        let entry = PairMessage {
            sequence: 0,
            task_rev: rev,
            at_ms: 0,
            kind: if is_proposal { MessageKind::Proposal } else { MessageKind::Question },
            message_id: msg_id,
            reply_to: None,
            text: clean_text,
            stage: None,
            options: if is_proposal { dedup_opts } else { Vec::new() },
            recommended: None,
            selected: None,
            source: Some("ai_extracted".into()),
        };
        let mut next = inner.state.clone();
        let bound = next.bindings.get_mut(&ctx.main_addr).expect("binding checked");
        let rec = bound.history.last_mut().expect("record checked");
        let Ok(appended) = append(&mut rec.messages, entry) else {
            return;
        };
        if let Some(tr) = bound.tasks.get_mut(&ctx.task_id) {
            tr.push_progress("question_extracted", Some(ctx.dispatch_id.clone()), now_ms());
        }
        bound.updated_ms = now_ms();
        if save_state(&ctx.core.pair.state_path, &next).is_err() {
            return;
        }
        inner.state = next;
        Some(appended)
    };

    let Some(msg) = committed else {
        return;
    };
    if let Some(t) = ctx.core.lock().pty_reg.terminals.get_mut(&sub_tid) {
        t.pending_question = None;
    }
    *pending_question = None;
    *is_blocked = false;

    let kind_str = if msg.kind == MessageKind::Proposal { "proposal" } else { "question" };
    let _ = ctx.core.communication.bridge_pair_mailbox(
        kind_str,
        &ctx.main_addr,
        &ctx.sub_addr,
        &ctx.dispatch_id,
        &ctx.task_id,
        json!({
            "task_rev": msg.task_rev,
            "message_id": msg.message_id,
            "reply_to": null,
            "stage": null,
            "options": msg.options,
            "recommended": null,
            "selected": null,
            "text": msg.text,
            "source": "ai_extracted",
        }),
    );
    ctx.core.pair.mail_changed.notify_waiters();
    ctx.core.pair.notify_change(&ctx.core);
}

fn nudge_refused(msg: &str, hint: &str) -> RpcError {
    RpcError::new("invalid_state", msg, hint)
}

/// Validates and builds a single-shot receipt-collection continuation for a settled dispatch
/// whose worker forgot to submit `h2 pair receipt`.
///
/// Safety invariants:
/// - Core NEVER fabricates or signs a receipt on the worker's behalf.
/// - Enforces at-most-once nudge per `(task_id, task_version)` across the binding history.
pub(super) fn continuation(
    b: &PairBinding,
    req: &PairNudgeParams,
) -> Result<(PairDispatchParams, String, u64), RpcError> {
    if b.active_dispatch_id.is_some() {
        return Err(RpcError::new(
            "busy",
            "worker is still executing an active dispatch",
            "wait for the active turn to settle before nudging for a receipt",
        ));
    }
    if b.takeover.is_some() {
        return Err(nudge_refused(
            "main owns this checkout under takeover",
            "use `h2 pair finish` or `h2 pair rollback`",
        ));
    }
    let r = b.history.last().ok_or_else(|| nudge_refused("no dispatch to nudge", "run `h2 pair dispatch` first"))?;
    if r.id != req.dispatch_id {
        return Err(nudge_refused(
            "only the latest dispatch on this binding can be nudged for a receipt",
            "check `h2 pair status` for the latest dispatch ID",
        ));
    }
    if r.taken_over || r.status == "merged" {
        return Err(nudge_refused("dispatch is already finalized", "no receipt nudge is needed"));
    }
    if r.worktree.is_none() || r.worktree != b.active_worktree {
        return Err(nudge_refused(
            "original worker checkout is no longer active",
            "inspect retained worktrees or start a new dispatch",
        ));
    }
    let task_id = r.task_id.as_ref().ok_or_else(|| nudge_refused("dispatch has no task record", ""))?;
    let task = b.tasks.get(task_id).ok_or_else(|| nudge_refused("task record missing", ""))?;
    if let Some(expected_rev) = req.task_rev
        && expected_rev != task.version
    {
        return Err(RpcError::new(
            "stale_version",
            format!("task revision moved to {} (requested {expected_rev})", task.version),
            "refresh `h2 pair status` before nudging",
        ));
    }
    if !pending(&r.messages, task.version).is_empty() {
        return Err(nudge_refused(
            "dispatch has unanswered worker questions",
            "answer open questions with `h2 pair reply` and `h2 pair resume` instead",
        ));
    }
    let already_received = r.receipt_state.as_deref() == Some("received")
        || r.submitted_receipt.as_ref().is_some_and(|sr| sr.report.task_rev == task.version);
    if already_received {
        return Err(nudge_refused(
            "a valid completion receipt is already recorded for this task revision",
            "inspect `h2 pair result` or `h2 pair diff`",
        ));
    }
    let already_nudged =
        b.history.iter().filter(|h| h.task_id.as_ref() == Some(task_id)).any(|h| h.nudged_rev == Some(task.version));
    if already_nudged {
        return Err(nudge_refused(
            "receipt nudge was already sent once for this task revision",
            "inspect `h2 pair diff` directly, use `h2 pair takeover`, or steer a new revision",
        ));
    }

    let context = format!(
        "Receipt collection reminder for dispatch {} (task {} rev {}). Your previous turn settled without recording a valid `h2 pair receipt`. Do NOT edit files, do NOT create extra commits unless uncommitted task changes remain, and do NOT repeat completed work. Verify `git status --short` and `git rev-parse HEAD` in this checkout, then immediately submit ONLY the authenticated completion receipt via `\"$H2_BIN\" --json pair receipt` on stdin.",
        r.id, task_id, task.version
    );
    let params = PairDispatchParams {
        caller: Some(req.caller.clone()),
        title: Some(r.task_title.clone()),
        task: r.task.clone(),
        acceptance: task.acceptance.clone(),
        constraints: task.constraints.clone(),
        out_of_scope: r.out_of_scope.clone(),
        slice: r.slice.clone(),
        verify_cmd: r.verify_cmd.clone(),
        verification: r.verification.clone(),
        wait: req.wait,
        sync_context: Some(false),
        ..Default::default()
    };
    Ok((params, context, task.version))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair::task_record::{DispatchTaskFields, PairTaskRecord};

    fn sample_binding(receipt_state: Option<&str>, nudged_rev: Option<u64>) -> PairBinding {
        let mut b: PairBinding = serde_json::from_value(json!({
            "mainAddr": "t1",
            "subAddr": "t2",
            "bindingEpoch": 1,
            "cwd": "/tmp/repo",
            "activeWorktree": "/tmp/wt",
            "status": "ready",
            "spec": {"agent": "claude", "kind": "cli"},
            "boundMs": 1,
            "updatedMs": 1
        }))
        .unwrap();
        b.tasks.insert(
            "dp_1".into(),
            PairTaskRecord::refresh_from_dispatch("dp_1", "fix parser", DispatchTaskFields::default(), 100),
        );
        b.history.push(PairDispatchRecord {
            id: "dp_1".into(),
            task_id: Some("dp_1".into()),
            task_title: "fix parser".into(),
            task: "fix parser".into(),
            worktree: Some("/tmp/wt".into()),
            status: "pending".into(),
            receipt_state: receipt_state.map(str::to_string),
            nudged_rev,
            ..Default::default()
        });
        b
    }

    #[test]
    fn nudge_continuation_allows_once_per_revision_and_refuses_received_or_repeated() {
        let req = PairNudgeParams { caller: "t1".into(), dispatch_id: "dp_1".into(), task_rev: Some(0), wait: true };
        let b = sample_binding(Some("missing"), None);
        let (params, prompt, rev) = continuation(&b, &req).expect("first nudge allowed");
        assert_eq!(rev, 0);
        assert!(params.wait);
        assert!(prompt.contains("pair receipt"));

        // Second nudge on same revision -> strictly refused!
        let b_repeated = sample_binding(Some("missing"), Some(0));
        let err = continuation(&b_repeated, &req).unwrap_err();
        assert_eq!(err.kind, "invalid_state");
        assert!(err.message.contains("already sent once"));

        // Already received receipt -> refused!
        let b_received = sample_binding(Some("received"), None);
        let err2 = continuation(&b_received, &req).unwrap_err();
        assert_eq!(err2.kind, "invalid_state");
    }

    #[tokio::test]
    async fn promote_oral_cli_question_records_ai_extracted_mailbox_entry_and_bridges_events() {
        let dir = crate::test_tmp().join(format!("h2-oral-q-{}", crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: dir.join("core.sock"),
            holder_socket: dir.join("holder.sock"),
            state: dir.clone(),
            config: dir.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core = crate::runtime::Core::start(paths, crate::api::CoreInfo { id: "test".into(), name: "test".into() })
            .unwrap();
        core.ai
            .update_settings(crate::ai::AiSettingsSetParams {
                enabled: Some(true),
                base_url: Some("http://127.0.0.1:9/v1".into()),
                model: Some("mock-nano".into()),
                pty_status_arbitration: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();

        let sub_tid = {
            let mut st = core.lock();
            st.pty_reg
                .create(
                    crate::terminals::NewTerminal {
                        argv: vec!["claude".into()],
                        cwd: dir.to_string_lossy().into(),
                        cols: 80,
                        rows: 24,
                        ..Default::default()
                    },
                    1,
                )
                .unwrap()
        };
        let sub_addr = crate::terminals::address(sub_tid);
        {
            let mut inner = core.pair.inner.lock().unwrap();
            let mut b = sample_binding(Some("missing"), None);
            b.sub_addr = Some(sub_addr.clone());
            inner.state.bindings.insert("t1".into(), b);
        }

        let ctx = DispatchFinalizeCtx {
            core: core.clone(),
            main_addr: "t1".into(),
            sub_target: TargetKey::Terminal(sub_tid),
            sub_addr: sub_addr.clone(),
            sub_agent_name: "claude".into(),
            custom_argv: false,
            cwd: dir.to_string_lossy().into(),
            session_slug: "test".into(),
            dispatch_id: "dp_1".into(),
            task_id: "dp_1".into(),
            task_title: "fix parser".into(),
            task: "fix parser".into(),
            files_hint: Vec::new(),
            verify_cmd: None,
            verification: None,
            strict_files: false,
            acceptance: None,
            constraints: None,
            out_of_scope: None,
            slice: None,
            split_advisory: None,
            pre_ref: None,
            checkpoint_skipped: true,
            pre_context_used: 0,
            after_turn: 0,
            start_transcript_cursor: 0,
            cli_boundary: cli_telemetry::CliTurnBoundary::default(),
            stall_timeout_secs: 0.0,
            created_ms: 1,
            started_at: std::time::Instant::now(),
            reviewer: None,
            prior_review: None,
            prev_review_round: 0,
            prev_review_base_ref: None,
            main_turn: 0,
            review_mode: PairReviewMode::Skip,
            isolation: None,
            explore_send_base: None,
        };

        let mut pq = Some(PublicQuestion {
            request_id: "pty-dp_1".into(),
            session_id: sub_addr,
            tool_call_id: None,
            title: "Should we preserve legacy v1 flag aliases?".into(),
            questions: vec![crate::permissions::PublicQuestionItem {
                id: "answer".into(),
                header: None,
                question: "Should we preserve legacy v1 flag aliases?".into(),
                multi_select: false,
                required: true,
                allow_custom: true,
                custom_field_id: None,
                other_sentinel: None,
                field_type: "text".into(),
                default_value: None,
                options: Vec::new(),
            }],
        });
        let mut is_blocked = true;
        promote_oral_cli_question(&ctx, &mut pq, &mut is_blocked);
        assert!(!is_blocked);
        assert!(pq.is_none());

        {
            let inner = core.pair.inner.lock().unwrap();
            let rec = inner.state.bindings["t1"].history.last().unwrap();
            assert_eq!(rec.messages.len(), 1);
            assert_eq!(rec.messages[0].message_id, "ai_q_v0");
            assert_eq!(rec.messages[0].source.as_deref(), Some("ai_extracted"));
            assert_eq!(rec.messages[0].kind, MessageKind::Question);
        }

        let events = core
            .communication
            .read(crate::communication::MessageReadParams {
                session_id: "t1".into(),
                after: None,
                message_id: None,
                limit: None,
            })
            .unwrap()
            .events;
        let q_evt = events.iter().find(|e| e.kind == "pair.question").expect("bridged pair.question");
        assert_eq!(q_evt.payload["source"], json!("ai_extracted"));
        assert_eq!(q_evt.payload["message_id"], json!("ai_q_v0"));

        drop(core);
        let _ = std::fs::remove_dir_all(dir);
    }
}
