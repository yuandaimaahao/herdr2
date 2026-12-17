//! Bounded, opt-in failure transitions. Never interpret a worker's text as a policy.
use super::*;
use crate::drove::{http::ApiErr, plan};
use std::collections::BTreeSet;

pub(in crate::drove) fn validate_rules(rules: &BTreeMap<String, RecoveryRule>) -> Result<(), ApiErr> {
    let bad = |s: &str| s.trim().is_empty() || s.len() > 2048;
    if rules.len() > 64
        || rules.iter().any(|(key, r)| {
            bad(key)
                || !r.idempotent
                || r.repair_hint.as_deref().is_some_and(bad)
                || r.split.len() > 4
                || r.after.len() > 8
                || r.split.iter().chain(&r.after).any(|s| bad(s))
                || (!r.retry_once && r.repair_hint.is_none() && r.split.is_empty() && r.after.is_empty())
        })
    {
        return Err(ApiErr::new(
            400,
            "invalid_policy",
            "Recovery requires idempotent tasks, explicit actions and bounded inputs",
        ));
    }
    Ok(())
}

fn decide(
    rule: &RecoveryRule,
    task: &Task,
    kind: FailureKind,
    message: &str,
    history: &[Value],
) -> Option<&'static str> {
    use FailureKind::*;
    // A bad test filter is not a code defect. Opt-in recovery must not requeue it.
    if !rule.idempotent
        || matches!(kind, Cancelled | MergeConflict | QuotaExhausted | ReviewRejected | ReviewerUnavailable)
        || (kind == WorkerReported && task.retry_on_worker_reported != Some(true))
        || crate::verify_quality::failure_is_bad_filter(message)
    {
        return None;
    }
    let used = |action: &str| history.iter().any(|d| d["taskId"] == task.id && d["action"] == action);
    if used("replan") {
        return None;
    }
    let agent = task.kind.as_deref() != Some("exec");
    if rule.retry_once
        && matches!(kind, Timeout | ProcessExited | NoDone | AgentError)
        && !used("retry")
        && !used("repair")
    {
        return Some("retry");
    }
    if agent && rule.repair_hint.is_some() && !used("repair") {
        return Some("repair");
    }
    if (!rule.after.is_empty() || !rule.split.is_empty()) && (agent || rule.split.is_empty()) {
        return Some("replan");
    }
    None
}

fn revised(
    tasks: &[Task],
    task: &Task,
    action: &str,
    rule: &RecoveryRule,
    cfg: &DroveConfig,
) -> Result<Vec<Task>, ApiErr> {
    let now = now_iso();
    let mut root = task.clone();
    root.failures = 0;
    root.review_state = None;
    root.result = None;
    root.candidate_result = None;
    root.exec_phase = None;
    root.cache = None;
    root.cached_from = None;
    root.status = TaskStatus::Pending;
    root.execution_version = Some(root.execution_version.unwrap_or_default() + 1);
    root.updated_at = now.clone();
    if let Some(a) = &mut root.assign {
        a.worker = None;
    }
    let mut edited = Vec::new();
    if action == "repair" {
        root.spec.change.push_str("\n\nCoordinator repair instructions:\n");
        root.spec.change.push_str(rule.repair_hint.as_deref().unwrap_or_default());
    }
    if action == "replan" {
        root.deps.extend(rule.after.iter().cloned());
        // Sequential steps inherit the parent's scope, verification and reviewers.
        // Only the original task can satisfy its downstream consumers.
        for (i, change) in rule.split.iter().enumerate() {
            let mut child = root.clone();
            child.id = crypto::rand_id("tsk");
            child.key = format!("{}-recovery-{}-{}", root.key, root.id, i + 1);
            child.title = format!("{} · {}/{}", root.title, i + 1, rule.split.len());
            child.spec.change = change.clone();
            child.created_at = now.clone();
            child.delivery = None;
            child.execution_version = Some(1);
            child.plan_order = None;
            child.effective_isolation = None;
            child.isolation_reason = None;
            root.deps = vec![child.id.clone()];
            edited.push(child);
        }
    }
    edited.push(root);
    let existing: Vec<_> = tasks.iter().filter(|t| t.id != task.id).collect();
    for t in &edited {
        plan::validate_task_contract(t, cfg)?;
    }
    plan::resolve_graph(&existing, &mut edited)?;
    let mut reopened = BTreeSet::from([task.id.clone(), task.key.clone()]);
    loop {
        let before = reopened.len();
        for t in tasks {
            if t.status == TaskStatus::Skipped
                && !reopened.contains(&t.id)
                && t.deps.iter().any(|d| reopened.contains(d))
            {
                let mut child = t.clone();
                child.status = TaskStatus::Pending;
                child.result = None;
                child.updated_at = now.clone();
                child.execution_version = Some(child.execution_version.unwrap_or_default() + 1);
                if child.template == Some(true) {
                    child.expansion_state = Some("pending".into());
                }
                reopened.extend([t.id.clone(), t.key.clone()]);
                edited.push(child);
            }
        }
        if before == reopened.len() {
            break;
        }
    }
    Ok(edited)
}

struct Recovery {
    task_id: String,
    message: usize,
    decision: Value,
    edited: Vec<Task>,
}

impl PersistedState {
    pub(super) fn recovery_pending(&self, run: &Run, cfg: &DroveConfig) -> bool {
        self.proposal(run, cfg).is_some()
    }

    fn proposal(&self, run: &Run, cfg: &DroveConfig) -> Option<Recovery> {
        let goal = run.goal.as_ref().filter(|g| !g.recovery.is_empty())?;
        let data = self;
        if data.runs.get(&run.id) != Some(run)
            || run.status != RunStatus::Active
            || run.pause_reason.is_some()
            || run.trashed_at.is_some()
            || data.rolling_back(&run.id)
            || crate::drove::coordinator::verifying(run)
            || data.workers.values().any(|w| w.run_id == run.id && w.state == WorkerState::Busy)
        {
            return None;
        }
        let tasks = data.sorted_tasks(&run.id);
        if tasks.iter().any(|t| {
            matches!(t.status, TaskStatus::Running | TaskStatus::Blocked | TaskStatus::AwaitingApproval)
                || matches!(t.exec_phase, Some(TaskPhase::Rework | TaskPhase::Integrating))
                || t.takeover.is_some()
                || t.review_circuit.as_ref().is_some_and(|c| c.stage != ReviewCircuitStage::Cleared)
        }) {
            return None;
        }
        let mut pending = Vec::new();
        for (i, m) in data
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.run_id == run.id && m.needs_action && m.handled_at.is_none())
        {
            if m.kind != MessageType::Failed || m.from != "drove" || m.raised_by.as_deref() != Some("scheduler") {
                return None;
            }
            pending.push(i);
        }
        let history = data.journals.get(&run.id).map_or(&[][..], |j| j.decisions.as_slice());
        if history.len() >= 192 {
            return None;
        }
        for task in tasks.iter().filter(|t| t.status == TaskStatus::Failed) {
            let Some(rule) = goal.recovery.get(&task.key) else { continue };
            if task.template == Some(true)
                || task.expanded_from.is_some()
                || task.when.is_some()
                || task.trigger_rule == Some(TriggerRule::AnySuccess)
                || task.review_state.is_some()
                || task.delivery.as_ref().is_some_and(|d| {
                    d.landed.is_some() || d.candidate.is_some() || d.integration_interrupted == Some(true)
                })
            {
                continue;
            }
            let Some(a) =
                data.latest_author(&task.id).filter(|a| a.ended_at.is_some() && a.outcome == Some(Outcome::Failed))
            else {
                continue;
            };
            let Some(f) = &a.failure else { continue };
            let Some(&i) = pending.iter().find(|&&i| {
                let m = &data.messages[i];
                m.task_id.as_ref() == Some(&task.id) && m.attempt_id.as_ref() == Some(&a.id)
            }) else {
                continue;
            };
            if f.kind == FailureKind::WorkerReported
                && (data.messages[i].tag.as_deref() != Some("worker_retry_authorized")
                    || crate::drove::review::is_standalone_reviewer_task(task))
            {
                continue;
            }
            if history.iter().any(|d| d["attemptId"] == a.id) {
                continue;
            }
            let Some(action) = decide(rule, task, f.kind, &f.message, history) else { continue };
            let Ok(edited) = revised(&tasks, task, action, rule, cfg) else { continue };
            let decision = json!({"taskId":task.id,"attemptId":a.id,"action":action,"failure":f.kind,"at":now_iso(),
                "created":edited.iter().take_while(|t|t.id!=task.id).map(|t|&t.id).collect::<Vec<_>>()});
            return Some(Recovery { task_id: task.id.clone(), message: i, decision, edited });
        }
        None
    }
}

impl Store {
    pub(in crate::drove) fn drive_failure(&self, run: &Run, cfg: &DroveConfig) -> Result<Option<String>, ApiErr> {
        let Some(goal) = &run.goal else { return Ok(None) };
        validate_rules(&goal.recovery)?;
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let data = &mut g.data;
        let Some(Recovery { task_id, message: i, decision, edited }) = data.proposal(run, cfg) else { return Ok(None) };
        let mut journal = data.journals.get(&run.id).cloned().unwrap_or_default();
        journal.decisions.push(decision);
        let old = data.journals.insert(run.id.clone(), journal);
        data.messages[i].handled_at = Some(now_iso());
        let mut changes = Vec::new();
        for t in edited {
            let id = t.id.clone();
            let prev = data.tasks.insert(id.clone(), t);
            changes.push((id, prev));
        }
        if let Err(e) = g.commit_graph(&mut flushed) {
            let data = &mut g.data;
            data.messages[i].handled_at = None;
            if let Some(j) = old {
                data.journals.insert(run.id.clone(), j);
            } else {
                data.journals.remove(&run.id);
            }
            for (id, prev) in changes {
                if let Some(t) = prev {
                    data.tasks.insert(id, t);
                } else {
                    data.tasks.remove(&id);
                }
            }
            return Err(e);
        }
        let msg = g.data.messages[i].id.clone();
        drop(g);
        drop(flushed);
        self.emit_change("messages", json!(msg), Some(run.id.clone()));
        for (id, _) in changes {
            self.emit_change("tasks", json!(id), Some(run.id.clone()));
        }
        Ok(Some(task_id))
    }
}

/// Check the union of all optional edges up front, including during dry-run.
pub(in crate::drove) fn validate_graph(goal: Option<&GoalPolicy>, tasks: &[Task]) -> Result<(), ApiErr> {
    let Some(g) = goal.filter(|g| !g.recovery.is_empty()) else { return Ok(()) };
    let mut projected = tasks.to_vec();
    for (key, rule) in &g.recovery {
        let Some(t) = projected.iter_mut().find(|t| t.key == *key) else {
            return Err(ApiErr::new(400, "invalid_policy", format!("Unknown recovery task {key:?}")));
        };
        if t.template == Some(true)
            || t.expanded_from.is_some()
            || t.when.is_some()
            || t.trigger_rule == Some(TriggerRule::AnySuccess)
            || t.kind.as_deref() == Some("exec") && (rule.repair_hint.is_some() || !rule.split.is_empty())
        {
            return Err(ApiErr::new(400, "invalid_policy", format!("Unsupported recovery action for task {key:?}")));
        }
        t.deps.extend(rule.after.iter().cloned());
    }
    plan::resolve_graph(&[], &mut projected)
}
