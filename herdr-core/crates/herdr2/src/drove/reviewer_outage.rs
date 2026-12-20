//! Reviewer infrastructure failed. The author delivery stays pinned and the
//! review circuit is not charged for a missing reviewer.

use super::http::ApiErr;
use super::notify::notify_coordinator;
use super::pool::mark_worker_idle;
use super::types::*;
use crate::runtime::Core;
use std::sync::Arc;

/// Phase kept across `h2 drove retry` so the blocked checkout stays reserved
/// until the next attempt starts. Other retries keep the existing rework rule.
pub(super) fn exec_phase_after_retry(task: &Task) -> Option<TaskPhase> {
    if task.status == TaskStatus::Blocked && task.exec_phase == Some(TaskPhase::Review) {
        return Some(TaskPhase::Review);
    }
    if task.exec_phase == Some(TaskPhase::Rework) {
        return Some(TaskPhase::Rework);
    }
    None
}

/// Put the author task into a review hold without counting an implementation failure
/// or moving `review_circuit`.
pub(super) fn apply_reviewer_outage(task: &mut Task, delivery: Option<&Delivery>) {
    task.status = TaskStatus::Blocked;
    task.exec_phase = Some(TaskPhase::Review);
    if let Some(pinned) = delivery {
        task.delivery = Some(pinned.clone());
    }
}

pub(super) fn stamp_reviewer_outage(attempt: &mut Attempt, message: &str) {
    attempt.outcome = Some(Outcome::Failed);
    attempt.ended_at = Some(now_iso());
    attempt.failure = Some(AttemptFailure { kind: FailureKind::ReviewerUnavailable, message: message.to_string() });
}

/// The post-handoff slot was consumed only because the reviewer could not run.
pub(super) fn restore_unburned_post_handoff(circuit: &mut ReviewCircuit) {
    circuit.stage = ReviewCircuitStage::HandoffToCoordinator;
    circuit.post_handoff_review_used = false;
}

/// `TemporaryRef` drops the hidden candidate ref unless the slot is cleared first.
pub(super) fn preserve_pinned_ref(slot: &mut Option<(String, crate::worktree::Candidate)>) {
    *slot = None;
}

pub(super) fn block_task_for_reviewer_outage(
    core: &Core,
    task: &Task,
    attempt_id: &str,
    delivery: Option<&Delivery>,
    message: &str,
) -> Result<(), ApiErr> {
    let version = task.execution_version;
    if core
        .drove
        .store
        .change_task(
            &task.id,
            |current| current.status == TaskStatus::Running && current.execution_version == version,
            |current| apply_reviewer_outage(current, delivery),
        )
        .is_none()
    {
        return Err(ApiErr::new(409, "task_cancelled", "Task changed during review"));
    }
    let _ = core.drove.store.update_attempt(attempt_id, |attempt| stamp_reviewer_outage(attempt, message));
    core.drove.cleanup_attempt(attempt_id);
    core.ai.evict_session(&format!("drove:loop:{attempt_id}"));
    Ok(())
}

/// Wake the coordinator and the scheduler after a reviewer outage parks a task.
pub(super) async fn announce_reviewer_outage(
    core: &Arc<Core>,
    run: &Run,
    task: &Task,
    attempt_id: &str,
    worker_id: Option<&str>,
    message: &str,
) {
    notify_coordinator(
        core,
        run,
        "reviewer_failed",
        &format!("Reviewer unavailable for `{}`", task.key),
        &format!("[drove] Reviewer unavailable for `{}`: {message}", task.key),
        Some(&task.id),
        Some(attempt_id),
        worker_id,
        None,
    )
    .await;
    core.drove.wake_scheduler();
}

pub(super) async fn block_author_reviewer_outage(
    core: &Arc<Core>,
    run: &Run,
    task: &Task,
    attempt: &Attempt,
    delivery: Option<&Delivery>,
    worker_id: &str,
    message: &str,
) -> Result<(), ApiErr> {
    block_task_for_reviewer_outage(core, task, &attempt.id, delivery, message)?;
    mark_worker_idle(core, worker_id);
    announce_reviewer_outage(core, run, task, &attempt.id, Some(worker_id), message).await;
    Err(ApiErr::new(502, "reviewer_unavailable", message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task() -> Task {
        serde_json::from_value(serde_json::json!({
            "id": "tsk",
            "runId": "run",
            "key": "ship",
            "title": "Ship",
            "spec": {"target": "src", "change": "edit", "acceptance": "ok"},
            "status": "running",
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
            "failures": 0,
            "executionVersion": 3
        }))
        .unwrap()
    }

    fn attempt() -> Attempt {
        serde_json::from_value(serde_json::json!({
            "id": "att",
            "taskId": "tsk",
            "runId": "run",
            "workerId": "wrk",
            "agent": "codex",
            "routeReason": "primary",
            "reused": false,
            "startedAt": "2026-01-01T00:00:00Z",
            "tokens": {"input": 0, "output": 0, "cacheRead": 0}
        }))
        .unwrap()
    }

    fn circuit(stage: ReviewCircuitStage, used: bool) -> ReviewCircuit {
        ReviewCircuit {
            stage,
            review_rounds: 2,
            max_normal_rounds: 2,
            handoff_to_coordinator: true,
            handoff_at: None,
            post_handoff_review_used: used,
            awaiting_user_decision: false,
            tripped_at: None,
            user_overrides: 0,
            history: Vec::new(),
        }
    }

    fn pinned(commit: &str) -> Delivery {
        let candidate = crate::worktree::Candidate {
            provider_repos: Default::default(),
            multi_repo: None,
            base_commit: "b".repeat(40),
            snapshot_parent: None,
            commit: commit.into(),
            tree: "c".repeat(40),
            target_branch: "main".into(),
            branch: None,
            changed_files: Vec::new(),
        };
        Delivery {
            worktree: "/tmp/wt".into(),
            base: "b".repeat(40),
            branch: "main".into(),
            attempt_id: "att".into(),
            worker_id: "wrk".into(),
            candidate: Some(candidate),
            provider_hash: None,
            provider_base: None,
            refresh_required: false,
            integration_interrupted: None,
            landed: None,
            reverted: None,
            prior_evidence: Vec::new(),
        }
    }

    #[test]
    fn author_outage_blocks_review_without_charging_failures_or_the_circuit() {
        let mut task = task();
        let original = circuit(ReviewCircuitStage::Normal, false);
        task.review_circuit = Some(original.clone());
        task.failures = 0;
        let delivery = pinned("d".repeat(40).as_str());
        apply_reviewer_outage(&mut task, Some(&delivery));
        let mut attempt = attempt();
        stamp_reviewer_outage(&mut attempt, "All reviewer candidates failed: model_not_found");

        assert_eq!(task.failures, 0);
        assert_eq!(task.review_circuit, Some(original));
        assert_eq!(task.status, TaskStatus::Blocked);
        assert_eq!(task.exec_phase, Some(TaskPhase::Review));
        assert_eq!(
            task.delivery.as_ref().and_then(|d| d.candidate.as_ref()).map(|c| c.commit.as_str()),
            Some("d".repeat(40).as_str())
        );
        assert_eq!(task.delivery.as_ref().map(|d| d.worktree.as_str()), Some("/tmp/wt"));
        assert_eq!(attempt.failure.as_ref().map(|f| f.kind), Some(FailureKind::ReviewerUnavailable));
        assert!(attempt.failure.as_ref().unwrap().message.contains("model_not_found"));
        assert!(crate::drove::delivery::reserved(&task));

        let mut guard = Some(("/repo".into(), delivery.candidate.clone().unwrap()));
        preserve_pinned_ref(&mut guard);
        assert!(guard.is_none(), "disarmed guard must not drop the pinned candidate ref");
    }

    #[test]
    fn takeover_outage_restores_the_post_handoff_slot() {
        let mut circuit = circuit(ReviewCircuitStage::PostHandoffReview, true);
        restore_unburned_post_handoff(&mut circuit);
        assert_eq!(circuit.stage, ReviewCircuitStage::HandoffToCoordinator);
        assert!(!circuit.post_handoff_review_used);
        assert_eq!(circuit.review_rounds, 2);
    }

    #[test]
    fn retry_of_blocked_review_keeps_the_checkout_reserved_and_the_circuit() {
        let mut blocked = task();
        blocked.status = TaskStatus::Blocked;
        blocked.exec_phase = Some(TaskPhase::Review);
        blocked.review_circuit = Some(circuit(ReviewCircuitStage::Normal, false));
        let circuit_before = blocked.review_circuit.clone();
        assert_eq!(exec_phase_after_retry(&blocked), Some(TaskPhase::Review));
        blocked.status = TaskStatus::Ready;
        blocked.exec_phase = Some(TaskPhase::Review);
        assert_eq!(blocked.review_circuit, circuit_before);
        assert!(crate::drove::delivery::reserved(&blocked));

        let mut rework = task();
        rework.exec_phase = Some(TaskPhase::Rework);
        assert_eq!(exec_phase_after_retry(&rework), Some(TaskPhase::Rework));
        let mut ordinary = task();
        ordinary.status = TaskStatus::Failed;
        assert_eq!(exec_phase_after_retry(&ordinary), None);
    }
}
