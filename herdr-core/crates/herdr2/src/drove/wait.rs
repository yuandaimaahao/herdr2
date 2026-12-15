//! Long-poll and immediate snapshots for the Coordinator.
mod recap;
use super::review_patch::{extract_review_circuits, extract_review_verdicts};
use super::{coordinator, http::ApiErr, store::empty_task_counts, types::*};
use crate::runtime::Core;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};
pub(crate) fn compact_task_summary(t: &Task) -> Value {
    let mut obj = json!({
        "id": t.id,
        "key": t.key,
        "title": t.title,
        "status": t.status,
        "deps": t.deps,
        "isolation": t.isolation,
        "failures": t.failures,
        "updatedAt": t.updated_at,
    });
    if let Some(p) = &t.phase {
        obj["phase"] = Value::String(p.clone());
    }
    if let Some(d) = &t.delivery {
        obj["delivery"] = json!(d);
    }
    if let Some(ei) = t.effective_isolation {
        obj["effectiveIsolation"] = json!(ei);
    }
    if let Some(ir) = &t.isolation_reason {
        obj["isolationReason"] = Value::String(ir.clone());
    }
    if let Some(a) = &t.assign {
        obj["assign"] = json!(a);
    }
    if let Some(ep) = t.exec_phase {
        obj["execPhase"] = json!(ep);
    }
    if let Some(rc) = &t.review_circuit {
        obj["reviewCircuit"] = json!(rc);
    }
    if let Some(res) = &t.result {
        obj["result"] = json!(res);
    }
    obj
}

pub(super) async fn wait_run_http(
    core: &Arc<Core>,
    run_id: &str,
    query: &BTreeMap<String, String>,
) -> Result<Value, ApiErr> {
    let limit = query.get("recap").and_then(|l| l.parse::<usize>().ok()).map(|l| l.clamp(1, 50));
    let since = query.get("sinceMs").and_then(|s| s.parse::<u64>().ok()).unwrap_or_default();
    let budget = query.get("budgetBytes").and_then(|s| s.parse::<usize>().ok()).unwrap_or(32768).clamp(4096, 131072);
    let immediate = limit.is_some() || query.get("now").is_some_and(|s| s == "1" || s == "true");
    let timeout_sec = query.get("timeoutSec").and_then(|s| s.parse::<u64>().ok()).unwrap_or(20).clamp(1, 25);
    let since_seq = query.get("sinceSeq").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let compact = query.get("compact").is_some_and(|v| v == "1" || v == "true");
    let on_task_done = query.get("onTaskDone").is_some_and(|v| v == "1" || v == "true");
    // An explicit empty baseline means the caller observed no completed tasks.
    // Taking a fresh baseline here would lose the first completion between polls.
    let baseline_done: BTreeSet<String> = if let Some(raw) = query.get("knownDone") {
        raw.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
    } else if on_task_done {
        core.drove
            .store
            .list_tasks(run_id)
            .into_iter()
            .filter(|t| t.template != Some(true) && super::scheduler::is_terminal_status(t.status))
            .map(|t| t.id)
            .collect()
    } else {
        BTreeSet::new()
    };

    let deadline = Instant::now() + Duration::from_secs(timeout_sec);
    let cfg = core.drove.config_snapshot();
    loop {
        let notified = core.drove.store.changed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let super::store::wait::WaitSnapshot {
            extras,
            recovering,
            run: cur_run,
            tasks,
            pending,
            failures,
            has_unreported_failure,
            settling_attempt,
        } = core
            .drove
            .store
            .wait_snapshot(run_id, limit.map(|l| (since, l)), Some(&cfg))
            .ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
        let all_terminal = !tasks.is_empty() && tasks.iter().all(|t| super::scheduler::is_terminal_status(t.status));
        let newly_completed: Vec<String> = if on_task_done {
            tasks
                .iter()
                .filter(|t| {
                    t.template != Some(true)
                        && super::scheduler::is_terminal_status(t.status)
                        && !baseline_done.contains(&t.id)
                })
                .map(|t| t.key.clone())
                .collect()
        } else {
            Vec::new()
        };

        let integrating = tasks.iter().any(|t| t.exec_phase == Some(TaskPhase::Integrating));
        let auto = coordinator::automatic(&cur_run) && cur_run.status == RunStatus::Active;
        let verifying = coordinator::verifying(&cur_run);
        let auto_pending = auto
            && !coordinator::verify_failed(&cur_run)
            && (verifying || (all_terminal && pending.is_empty() && coordinator::eligible(&tasks)));
        let terminal = all_terminal && !auto_pending && !integrating && !recovering;
        let has_pending = pending.iter().any(|m| m.seq > since_seq);
        let awaiting = tasks
            .iter()
            .any(|t| t.status == TaskStatus::AwaitingApproval && t.exec_phase != Some(TaskPhase::Integrating));
        let should_return = immediate
            || awaiting
            || !recovering
                && !settling_attempt
                && (has_pending
                    || cur_run.status != RunStatus::Active
                    || terminal
                    || has_unreported_failure
                    || !newly_completed.is_empty());
        let timed_out = !should_return && Instant::now() >= deadline;

        if should_return || timed_out {
            let mut counts = empty_task_counts();
            for t in &tasks {
                *counts.entry(super::store::task_status_str(t.status).into()).or_default() += 1;
            }
            let settled = !timed_out && settled_snapshot(&cur_run, &tasks, &pending, recovering);
            if let Some(limit) = limit {
                return Ok(recap_snapshot(
                    &cur_run, &tasks, &pending, &failures, recovering, &extras, settled, since, limit, budget,
                ));
            }
            let review_verdicts = extract_review_verdicts(&tasks);
            let review_circuits = extract_review_circuits(&tasks);
            let (actions, needs_attention) = recap_actions(&cur_run, &tasks, &pending, &failures, recovering, settled);
            let messages: Vec<_> = pending.iter().filter(|m| m.seq > since_seq).collect();
            let tasks_json: Value =
                if compact { Value::Array(tasks.iter().map(compact_task_summary).collect()) } else { json!(tasks) };

            let mut out = json!({
                "settled": settled,
                "timedOut": timed_out,
                "needsAttention": needs_attention,
                "taskCounts": counts,
                "messages": messages,
                "nextActions":actions,
                "run": cur_run,
                "tasks": tasks_json,
            });
            if !review_verdicts.is_empty() {
                out["reviewVerdicts"] = Value::Array(review_verdicts);
            }
            if !review_circuits.is_empty() {
                out["reviewCircuits"] = Value::Array(review_circuits);
            }
            if !newly_completed.is_empty() {
                out["newlyCompleted"] = json!(newly_completed);
            }
            let advisories = super::plan_diag::runtime_advisories(&tasks, &cfg);
            if !advisories.is_empty() {
                out["advisories"] = Value::Array(advisories);
            }
            return Ok(out);
        }
        let _ = tokio::time::timeout(deadline.saturating_duration_since(Instant::now()), notified).await;
    }
}

/// Return identifiers and decisions, never a shell command assembled from
/// Worker-provided keys, messages, or review text.
fn next_actions(run: &Run, tasks: &[Task], pending: &[Message], settled: bool, verdicts: &[Value]) -> Vec<Value> {
    if run.status == RunStatus::Archived || run.trashed_at.is_some() || run.pause_reason.as_deref() == Some("cancelled")
    {
        return vec![json!({"kind":"inactive"})];
    }
    if run.status == RunStatus::Done {
        return vec![json!({"kind":"done"})];
    }
    let mut actions = Vec::new();
    if run.status == RunStatus::Paused {
        actions.push(json!({"kind":"paused","reason":run.pause_reason}));
    }
    for t in tasks {
        if t.exec_phase == Some(TaskPhase::Integrating) {
            continue;
        }
        let kind = match t.status {
            TaskStatus::Skipped => continue,
            TaskStatus::Cancelled if t.delivery.as_ref().is_some_and(|d| d.reverted.is_some()) => "retry_reverted",
            TaskStatus::Cancelled => continue,
            _ if t.review_circuit.as_ref().is_some_and(|c| c.stage == ReviewCircuitStage::AwaitingUserDecision) => {
                "user_decision"
            }
            _ if t.takeover.is_some() => "takeover_held",
            _ if t.review_circuit.as_ref().is_some_and(|c| c.stage == ReviewCircuitStage::HandoffToCoordinator) => {
                "takeover"
            }
            TaskStatus::AwaitingApproval => {
                if let Some(d) = &t.delivery {
                    let candidate = d.candidate.as_ref().map(|c| c.commit.as_str()).or(d.provider_hash.as_deref());
                    let kind = if d.integration_interrupted == Some(true) {
                        "inspect_integration"
                    } else {
                        "inspect_candidate"
                    };
                    actions.push(json!({"kind":kind,"taskId":t.id,"candidate":candidate}));
                    continue;
                }
                "inspect_task"
            }
            TaskStatus::Failed | TaskStatus::Blocked => "inspect_task",
            _ if verdicts.iter().any(|v| v["taskId"] == t.id) => "resolve_review",
            _ => continue,
        };
        actions.push(json!({"kind":kind,"taskId":t.id}));
    }
    for m in pending {
        let kind = if m.kind == MessageType::Question { "reply" } else { "inspect_message" };
        actions.push(json!({"kind":kind,"messageId":m.id,"seq":m.seq}));
    }
    if coordinator::verify_failed(run) {
        actions.push(json!({"kind":"inspect_verification","logArtifactId":run.finalization.as_ref().and_then(|f|f.log_artifact_id.as_ref())}));
    }
    if actions.is_empty() {
        let kind = if coordinator::verifying(run) {
            "verifying"
        } else if !settled {
            "wait"
        } else if coordinator::eligible(tasks) {
            "complete"
        } else {
            "inspect_run"
        };
        actions.push(json!({"kind":kind}));
    }
    actions
}

/// Shared settled predicate for wait snapshots and coordinator context recovery.
pub(crate) fn settled_snapshot(run: &Run, tasks: &[Task], pending: &[Message], recovering: bool) -> bool {
    let all_terminal = !tasks.is_empty() && tasks.iter().all(|t| super::scheduler::is_terminal_status(t.status));
    let integrating = tasks.iter().any(|t| t.exec_phase == Some(TaskPhase::Integrating));
    let auto = coordinator::automatic(run) && run.status == RunStatus::Active;
    let verifying = coordinator::verifying(run);
    let auto_pending = auto
        && !coordinator::verify_failed(run)
        && (verifying || (all_terminal && pending.is_empty() && coordinator::eligible(tasks)));
    let terminal = all_terminal && !auto_pending && !integrating && !recovering;
    let awaiting =
        tasks.iter().any(|t| t.status == TaskStatus::AwaitingApproval && t.exec_phase != Some(TaskPhase::Integrating));
    !awaiting && (terminal || run.status != RunStatus::Active)
}

pub(crate) fn recap_actions(
    run: &Run,
    tasks: &[Task],
    pending: &[Message],
    failures: &BTreeMap<String, super::store::wait::FailureContext>,
    recovering: bool,
    settled: bool,
) -> (Vec<Value>, bool) {
    let review_verdicts = extract_review_verdicts(tasks);
    let mut actions = next_actions(run, tasks, pending, settled, &review_verdicts);
    if recovering {
        actions = vec![json!({"kind":"recovering"})];
    }
    recap::explain(tasks, failures, &mut actions);
    let needs_attention = actions.iter().any(|a| {
        !matches!(a["kind"].as_str(), Some("wait" | "done" | "inactive" | "verifying" | "complete" | "recovering"))
    });
    (actions, needs_attention)
}

/// Builds the same bounded recap snapshot used by `drove wait --recap` for
/// automatic coordinator context recovery.
#[allow(clippy::too_many_arguments)]
pub(crate) fn recap_snapshot(
    run: &Run,
    tasks: &[Task],
    pending: &[Message],
    failures: &BTreeMap<String, super::store::wait::FailureContext>,
    recovering: bool,
    extras: &Value,
    settled: bool,
    since: u64,
    limit: usize,
    budget: usize,
) -> Value {
    let mut counts = empty_task_counts();
    for t in tasks {
        *counts.entry(super::store::task_status_str(t.status).into()).or_default() += 1;
    }
    let (actions, needs_attention) = recap_actions(run, tasks, pending, failures, recovering, settled);
    let mut state = json!({"recap":true,"settled":settled,"needsAttention":needs_attention,"taskCounts":counts});
    if let Some(extra) = extras.as_object() {
        state.as_object_mut().unwrap().extend(extra.clone());
    }
    let mut recent = tasks.to_vec();
    recent.retain(|t| parse_iso_ms(&t.updated_at).unwrap_or_default() >= since);
    let out = recap::snapshot(state, run, &recent, pending, actions, limit);
    recap::bounded(out, budget)
}
