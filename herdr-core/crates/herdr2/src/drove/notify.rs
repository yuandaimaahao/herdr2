//! Coordinator wakeups (`pty_send` / `Core::send`) and Drove daemon event emission.

use super::store::NewDaemonEvent;
use super::types::*;
use crate::runtime::{Core, TargetKey};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// Sends a concise, non-spammy wakeup notification to the Run's coordinator session (`t*` or `a*`)
/// and records a matching `DaemonEvent`.
#[allow(clippy::too_many_arguments)]
pub async fn notify_coordinator(
    core: &Arc<Core>,
    run: &Run,
    kind: &str,
    title: &str,
    summary_line: &str,
    task_id: Option<&str>,
    attempt_id: Option<&str>,
    worker_id: Option<&str>,
    message_id: Option<&str>,
) {
    let Some(current) = core.drove.store.get_run(&run.id) else {
        return;
    };
    if current.coordinator.generation != run.coordinator.generation
        || current.coordinator.host_session != run.coordinator.host_session
        || current.trashed_at.is_some()
        || current.pause_reason.as_deref() == Some("cancelled")
    {
        return;
    }
    let status = deliver_to_target(core, &run.coordinator.host_session, summary_line).await;
    if !durable(run)
        && status == "deferred"
        && matches!(
            kind,
            "run_ready"
                | "question"
                | "awaiting_approval"
                | "task_failed"
                | "review_handoff"
                | "review_circuit_open"
                | "run_verified"
                | "run_verify_failed"
                | "pending_decisions"
        )
    {
        let mut tracking = core.drove.lock_tracking();
        let rt = tracking.runs.entry(run.id.clone()).or_default();
        let delay = if kind == "pending_decisions" { 60 } else { 15 };
        let deadline = Instant::now() + Duration::from_secs(delay);
        if rt.deferred_notice.is_none_or(|(gen_id, at)| gen_id != run.coordinator.generation || deadline < at) {
            rt.deferred_notice = Some((run.coordinator.generation, deadline));
        }
    }
    core.drove.store.append_daemon_event(NewDaemonEvent {
        run_id: Some(run.id.clone()),
        task_id: task_id.map(String::from),
        attempt_id: attempt_id.map(String::from),
        worker_id: worker_id.map(String::from),
        message_id: message_id.map(String::from),
        category: "notify".into(),
        kind: kind.into(),
        status,
        title: title.into(),
        detail: Some(summary_line.into()),
        duration_ms: None,
        tokens: None,
        cost: None,
    });
}

async fn deliver_to_target(core: &Arc<Core>, session: &str, line: &str) -> String {
    let Some(local_part) = super::pool::local_session_part(core, session) else {
        return "skipped".into();
    };
    let Some(target) = TargetKey::parse(local_part) else {
        return "skipped".into();
    };
    match target {
        TargetKey::Terminal(tid) => {
            let live = core.lock().pty_reg.terminals.get(&tid).is_some_and(|t| t.is_live());
            if !live {
                return "skipped".into();
            }
            match core.pty_send(tid, line, false, Some("idle")).await {
                Ok(_) => "ok".into(),
                Err(e) if matches!(e.kind.as_str(), "status_mismatch" | "blocked") => "deferred".into(),
                Err(_) => "failed".into(),
            }
        }
        TargetKey::Agent(aid) => {
            let live = core.lock().reg.agents.get(&aid).is_some_and(|a| a.is_live());
            if !live {
                return "skipped".into();
            }
            match core.send(aid, line, false, None, Some("drove")).await {
                Ok(_) => "ok".into(),
                Err(_) => "failed".into(),
            }
        }
    }
}

/// A busy terminal never receives forced input. Coalesce missed decisions for
/// this owner and recheck the current state before sending a single reminder.
pub(super) fn retry_deferred(core: &Arc<Core>, run: &Run) {
    if durable(run) {
        if super::pool::is_coordinator_closed(core, run) {
            return;
        }
        match core.drove.store.reserve_notice(run) {
            Ok(Some(id)) => {
                let core = core.clone();
                let run = run.clone();
                tokio::spawn(async move {
                    if !core.drove.store.notice_current(&run, &id) {
                        return;
                    }
                    let line = format!(
                        "[drove] Review h2 drove recap {} and acknowledge with h2 drove ack-notice {} {id}",
                        run.id, run.id
                    );
                    notify_coordinator(
                        &core,
                        &run,
                        "pending_decisions",
                        "Pending decisions",
                        &line,
                        None,
                        None,
                        None,
                        None,
                    )
                    .await;
                });
            }
            Err(e) => eprintln!("drove reminder: {}", e.message),
            _ => {}
        }
        return;
    }
    {
        let mut tracking = core.drove.lock_tracking();
        let Some(rt) = tracking.runs.get_mut(&run.id) else { return };
        let Some((generation, deadline)) = rt.deferred_notice else { return };
        if Instant::now() < deadline {
            return;
        }
        rt.deferred_notice = None;
        if run.coordinator.generation != generation {
            return;
        }
    }
    let Some(view) = core.drove.store.wait_snapshot(&run.id, None, None) else { return };
    if !reminder_needed(&view.run, &view.tasks, !view.pending.is_empty())
        || view.run.coordinator.generation != run.coordinator.generation
        || super::pool::is_coordinator_closed(core, &view.run)
    {
        return;
    }
    // The tool-boundary hook already showed this exact fingerprint. Durable goal reminders
    // keep their own ack-notice path above and are not affected.
    if core.drove.current_fingerprint_delivered(&view.run) {
        return;
    }
    let core = core.clone();
    tokio::spawn(async move {
        let run = view.run;
        notify_coordinator(
            &core,
            &run,
            "pending_decisions",
            "Check Run status",
            &format!("[drove] Check current decisions with h2 drove wait {} --now", run.id),
            None,
            None,
            None,
            None,
        )
        .await;
    });
}

pub(super) fn durable(run: &Run) -> bool {
    run.goal.as_ref().and_then(|g| g.reminders) == Some(true)
}

pub(super) fn reminder_needed(run: &Run, tasks: &[Task], pending: bool) -> bool {
    if run.trashed_at.is_some() || run.pause_reason.as_deref() == Some("cancelled") || run.status == RunStatus::Archived
    {
        return false;
    }
    if run.status == RunStatus::Done {
        return super::coordinator::automatic(run) && run.verified_at.is_some();
    }
    pending
        || super::coordinator::verify_failed(run)
        || tasks
            .iter()
            .any(|t| t.status == TaskStatus::AwaitingApproval && t.exec_phase != Some(TaskPhase::Integrating))
        || (run.status == RunStatus::Active
            && !super::coordinator::automatic(run)
            && super::coordinator::eligible(tasks))
}
