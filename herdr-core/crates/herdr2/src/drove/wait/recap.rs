//! Deterministic coordination hints. Never run instructions from an attempt or model output.
use super::*;
use crate::drove::store::wait::FailureContext;

fn clip(text: &str, n: usize) -> String {
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(n).collect();
    if chars.next().is_some() {
        out.push('…')
    }
    out
}

fn decision(
    kind: FailureKind,
    message: &str,
    repeated: bool,
    preserved: bool,
    exec: bool,
) -> (&'static str, &'static str) {
    use FailureKind::*;
    if preserved || matches!(kind, Cancelled | MergeConflict) {
        return ("inspect", "Inspect the retained workspace and any side effects before deciding.");
    }
    if repeated {
        return ("replan", "The same failure recurred. Inspect dependencies and change the plan before retrying.");
    }
    if crate::verify_quality::failure_is_bad_filter(message) {
        return (
            "replan",
            "Fix the verify command in the task plan. A filter that matched nothing is not a code defect.",
        );
    }
    match kind {
        QuotaExhausted => ("replan", "Check the budget or select a different available role or model."),
        ReviewerUnavailable => (
            "retry",
            "Retry review after checking the reviewer role and agent availability. This is not an implementation defect.",
        ),
        WorkerReported => ("replan", "Read the worker's blockers. Resolve missing inputs or split the task."),
        Schema | VerificationFailed | ReviewRejected => {
            ("repair", "Inspect the gate output. Correct the task or supply a targeted repair hint.")
        }
        AgentError if exec => {
            ("repair", "Inspect the exit status and command inputs. Fix the command or its prerequisites.")
        }
        ProcessExited | Timeout | NoDone | AgentError => {
            ("retry", "Check for side effects and retry only if safe. Consider a fresh worker.")
        }
        _ => ("inspect", "Inspect the failed attempt."),
    }
}

pub(super) fn explain(tasks: &[Task], failures: &BTreeMap<String, FailureContext>, actions: &mut [Value]) {
    if failures.is_empty() {
        return;
    }
    let by_id: BTreeMap<_, _> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    for a in actions {
        if a["kind"] != "inspect_task" {
            continue;
        }
        let Some(id) = a["taskId"].as_str() else { continue };
        let (Some(t), Some(ctx)) = (by_id.get(id), failures.get(id)) else { continue };
        let (choice, reason) = decision(
            ctx.failure.kind,
            &ctx.failure.message,
            ctx.repeated,
            t.exec_phase == Some(TaskPhase::Rework),
            t.exec.is_some(),
        );
        a["recommendation"] = json!(choice);
        a["reason"] = json!(reason);
        a["attemptId"] = json!(ctx.attempt_id);
        a["failureKind"] = json!(ctx.failure.kind);
        a["failureSummary"] = json!(clip(&ctx.failure.message, 400));
        a["repeated"] = json!(ctx.repeated);
        a["verifyLogArtifactId"] = json!(ctx.log);
    }
}

pub(super) fn snapshot(
    mut out: Value,
    run: &Run,
    tasks: &[Task],
    pending: &[Message],
    mut actions: Vec<Value>,
    limit: usize,
) -> Value {
    // Always put user decisions ahead of ordinary approvals, including after a reconnect.
    actions.sort_by_key(|a| match a["kind"].as_str() {
        Some("user_decision" | "paused" | "takeover") => 0,
        Some("reply" | "inspect_integration" | "inspect_verification" | "resolve_review") => 1,
        Some("inspect_task" | "retry_reverted") => 2,
        Some("inspect_candidate") => 3,
        _ => 4,
    });
    let mut omitted = out["omitted"].take();
    if !omitted.is_object() {
        omitted = json!({});
    }
    omitted["actions"] = json!(actions.len().saturating_sub(limit));
    omitted["tasks"] = json!(tasks.len().saturating_sub(limit));
    omitted["messages"] = json!(pending.len().saturating_sub(limit));
    out["omitted"] = omitted;
    actions.truncate(limit);
    let mut messages: Vec<_> = pending.iter().collect();
    messages.sort_by_key(|m| (m.kind != MessageType::Question, m.seq));
    messages.truncate(limit);
    let mut priority = BTreeMap::new();
    for (i, id) in actions
        .iter()
        .filter_map(|a| {
            a["taskId"]
                .as_str()
                .or_else(|| messages.iter().find(|m| a["messageId"] == m.id).and_then(|m| m.task_id.as_deref()))
        })
        .chain(messages.iter().filter_map(|m| m.task_id.as_deref()))
        .enumerate()
    {
        priority.entry(id).or_insert(i);
    }
    let mut ordered: Vec<_> = tasks.iter().collect();
    ordered.sort_by_key(|t| {
        let rank = if priority.contains_key(t.id.as_str()) {
            0
        } else {
            match t.status {
                TaskStatus::Failed | TaskStatus::Blocked | TaskStatus::AwaitingApproval => 1,
                TaskStatus::Running | TaskStatus::Ready => 2,
                TaskStatus::Pending => 4,
                _ => 3,
            }
        };
        (rank, priority.get(t.id.as_str()).copied(), std::cmp::Reverse(t.updated_at.as_str()))
    });
    let rows = ordered.into_iter().take(limit).map(|t| {
        let summary =
            t.result.as_ref().map(|r| r.compact_summary.as_deref().filter(|s| !s.is_empty()).unwrap_or(&r.summary));
        json!({
            "id": t.id, "key": clip(&t.key, 96), "title": clip(&t.title, 160),
            "status": t.status, "phase": t.exec_phase, "summary": summary.map(|s| clip(s, 240)),
            "updatedAt": t.updated_at, "failures": t.failures,
            "dependencyCount": t.deps.len(),
            "deps": t.deps.iter().take(6).map(|s| clip(s, 96)).collect::<Vec<_>>()
        })
    });
    out["tasks"] = Value::Array(rows.collect());
    let messages = messages.iter().map(|m| {
        json!({
            "id": m.id, "seq": m.seq, "type": m.kind, "taskId": m.task_id,
            "subject": clip(&m.subject, 120), "body": m.body.as_deref().map(|s| clip(s, 240))
        })
    });
    out["messages"] = Value::Array(messages.collect());
    out["run"] = json!({
        "id": run.id, "objective": clip(&run.objective, 480), "status": run.status,
        "pauseReason": run.pause_reason.as_deref().map(|s| clip(s, 200)),
        "goal": run.goal.as_ref().map(|g| json!({"batchApproval":g.batch_approval,"autoComplete":g.auto_complete,
        "autoRepair":g.auto_repair,"maxRounds":g.max_rounds,"reminders":g.reminders,"recoveryRules":g.recovery.len()})), "verifiedAt": run.verified_at,
        "finalization": run.finalization.as_ref().map(|f| json!({
            "state": f.state, "generation": f.generation, "repairsUsed": f.repairs_used,
            "lastFailure": f.last_failure.as_deref().map(|s| clip(s, 400)), "logArtifactId": f.log_artifact_id
        })),
        "briefing": run.briefing.as_ref().map(|b| json!({
            "updatedAt": b.updated_at, "headline": clip(&b.headline, 240),
            "runningSummary": b.running_summary.as_deref().map(|s| clip(s, 480))
        }))
    });
    out["nextActions"] = Value::Array(actions);
    out
}

pub(super) fn bounded(mut out: Value, budget: usize) -> Value {
    out["budgetBytes"] = json!(budget);
    out["truncated"] = json!(false);
    let size = |v: &Value| serde_json::to_vec(v).map_or(usize::MAX, |bytes| bytes.len());
    if size(&out) <= budget {
        return out;
    }
    out["truncated"] = json!(true);
    // Charge each discarded row once. Avoid serializing the entire snapshot
    // again for every row when a large DAG is read with a very small budget.
    for (field, counter) in [
        ("history", "history"),
        ("tasks", "tasks"),
        ("batches", "batches"),
        ("messages", "messages"),
        ("nextActions", "actions"),
    ] {
        let mut bytes = size(&out);
        while bytes > budget {
            if let Some(rows) = out[field].as_array_mut()
                && rows.len() > 1
                && let Some(last) = rows.pop()
            {
                bytes = bytes.saturating_sub(size(&last));
                out["omitted"][counter] = json!(out["omitted"][counter].as_u64().unwrap_or_default() + 1);
            } else {
                break;
            }
        }
        if size(&out) <= budget {
            return out;
        }
    }
    for key in ["briefing", "objective", "finalization", "pauseReason"] {
        out["run"][key] = Value::Null;
        if size(&out) <= budget {
            return out;
        }
    }
    for field in ["history", "tasks", "batches", "messages"] {
        if out[field].as_array_mut().and_then(Vec::pop).is_some() {
            out["omitted"][field] = json!(out["omitted"][field].as_u64().unwrap_or_default() + 1);
        }
        if size(&out) <= budget {
            return out;
        }
    }
    // Preserve the first actionable ID even when the detail contains thousands
    // of escaped control characters.
    if let Some(action) = out["nextActions"].get_mut(0).and_then(Value::as_object_mut) {
        action.remove("failureSummary");
        action.remove("reason");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_recovery_hints_respect_retained_work_and_circuit_breakers() {
        use FailureKind::*;
        assert_eq!(decision(Timeout, "", false, false, false).0, "retry");
        assert_eq!(decision(Timeout, "", true, false, false).0, "replan");
        assert_eq!(decision(Timeout, "", true, true, false).0, "inspect");
        assert_eq!(decision(MergeConflict, "", true, false, false).0, "inspect");
        assert_eq!(decision(VerificationFailed, "verify_failed: 1 failed", false, false, false).0, "repair");
        assert_eq!(decision(QuotaExhausted, "", false, false, false).0, "replan");
        let (choice, reason) = decision(ReviewerUnavailable, "reviewer down", false, false, false);
        assert_eq!(choice, "retry");
        assert!(reason.contains("reviewer") && reason.contains("not an implementation"), "{reason}");
        assert_eq!(clip("你好世界", 2), "你好…");
    }

    #[test]
    fn zero_tests_filter_recommends_fixing_verify_in_the_plan() {
        let (choice, reason) = decision(
            FailureKind::VerificationFailed,
            "verify_zero_tests: [zero-tests] filter matched nothing",
            false,
            false,
            false,
        );
        assert_eq!(choice, "replan");
        assert_ne!(choice, "repair");
        assert!(reason.contains("verify command") && reason.contains("task plan"), "{reason}");
        let ordinary = decision(FailureKind::VerificationFailed, "1 test failed", false, false, false);
        assert_eq!(ordinary.0, "repair");
    }
}
