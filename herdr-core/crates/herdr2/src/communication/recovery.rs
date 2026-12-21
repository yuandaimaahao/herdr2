//! Startup recovery scan over unfinished messages and tasks.

use super::*;
use serde_json::json;

impl CommunicationRuntime {
    /// Scans persisted state on Core startup. Queued messages are re-enqueued; any
    /// message already handed to a CLI is marked `recovery_required` so a destructive
    /// command is never silently repeated. Unfinished tasks are marked the same way.
    pub fn recovery_scan(&self) -> Result<RecoveryReport, RpcError> {
        let mut store = self.lock();
        let now = now_ms();
        let mut report = RecoveryReport { scanned_at: now, ..Default::default() };
        let message_ids: Vec<String> = store.messages.keys().cloned().collect();
        for message_id in message_ids {
            let Some(message) = store.messages.get(&message_id).cloned() else {
                continue;
            };
            let status = store.message_status.get(&message_id).cloned().unwrap_or_else(|| "accepted".into());
            match status.as_str() {
                "queued" | "accepted" => {
                    store.message_status.insert(message_id.clone(), "queued".into());
                    store.enqueue(&message.recipient, &message_id);
                    self.append_event(
                        &mut store,
                        &message.session_id,
                        "core",
                        "message.queued",
                        Some(&message_id),
                        message.task_id.as_deref(),
                        message.turn_id.as_deref(),
                        json!({"status":"queued","requeued":true,"recovery":"requeued","recipient":message.recipient}),
                    );
                    report.requeued.push(message_id);
                }
                "delivered" | "started" | "unknown" => {
                    store.message_status.insert(message_id.clone(), "recovery_required".into());
                    store.dequeue(&message.recipient, &message_id);
                    self.append_event(
                        &mut store,
                        &message.session_id,
                        "core",
                        "message.recovery_required",
                        Some(&message_id),
                        message.task_id.as_deref(),
                        message.turn_id.as_deref(),
                        json!({
                            "status":"recovery_required",
                            "previous_status":status,
                            "reason":"core restarted before the message reached a confirmed terminal receipt",
                            "hint":"inspect evidence with `h2 message read --id`, then `h2 message recover --id <id> --action confirm|requeue|discard`",
                        }),
                    );
                    report.recovery_required.push(message_id);
                }
                _ => {}
            }
        }
        let task_ids: Vec<String> = store.tasks.keys().cloned().collect();
        for task_id in task_ids {
            let Some(task) = store.tasks.get(&task_id).cloned() else {
                continue;
            };
            if matches!(task.status.as_str(), "completed" | "failed" | "cancelled" | "recovery_required") {
                continue;
            }
            let previous = task.status.clone();
            if let Some(stored) = store.tasks.get_mut(&task_id) {
                stored.status = "recovery_required".into();
                stored.updated_at = now;
            }
            Self::ensure_session(&mut store, &task.owner, now);
            self.append_event(
                &mut store,
                &task.owner,
                "core",
                "task.recovery_required",
                None,
                Some(&task_id),
                None,
                json!({
                    "status":"recovery_required",
                    "previous_status":previous,
                    "reason":"core restarted before the task reached a terminal state",
                    "hint":"inspect the task and worker evidence before dispatching again",
                }),
            );
            report.tasks.push(task_id);
        }
        store.last_recovery = Some(report.clone());
        self.save(&store)?;
        if !report.requeued.is_empty() || !report.recovery_required.is_empty() || !report.tasks.is_empty() {
            self.notify();
        }
        Ok(report)
    }

    pub fn recovery_report(&self) -> Option<RecoveryReport> {
        self.lock().last_recovery.clone()
    }

    /// Called when a PTY session is registered or re-registered after Core startup.
    pub fn session_registered(&self, session_id: &str, cwd: Option<&str>) -> Result<EventRecord, RpcError> {
        let mut store = self.lock();
        let now = now_ms();
        Self::ensure_session(&mut store, session_id, now);
        if let Some(session) = store.sessions.get_mut(session_id) {
            session.process_state = "active".into();
            session.updated_at = now;
            if let Some(cwd) = cwd {
                session.cwd = Some(cwd.to_string());
            }
        }
        let event = self.append_event(
            &mut store,
            session_id,
            "core",
            "session.registered",
            None,
            None,
            None,
            json!({"session_id":session_id,"cwd":cwd}),
        );
        self.save(&store)?;
        self.notify();
        Ok(event)
    }
}
