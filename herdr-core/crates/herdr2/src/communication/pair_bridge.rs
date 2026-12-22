//! Lightweight Pair lifecycle bridge into the durable communication event stream.

use super::*;
use serde_json::{Value, json};

fn pair_task_status(status: &str) -> &'static str {
    match status {
        "dispatching" => "dispatched",
        "done" | "merged" | "completed" => "completed",
        "pending" | "workspace_changed" | "ready_review" => "ready_review",
        "verify_failed" | "error" | "timeout" | "failed" => "failed",
        "changes_requested" => "waiting_reply",
        "blocked" => "blocked",
        "cancelled" | "rejected" => "cancelled",
        _ => "dispatched",
    }
}

impl CommunicationRuntime {
    /// Records a Pair state transition as a durable communication event. Failures are
    /// intentionally non-fatal for the Pair operation; callers use `let _ = ...`.
    pub fn bridge_pair_event(
        &self,
        kind: &str,
        main_addr: &str,
        sub_addr: Option<&str>,
        dispatch_id: Option<&str>,
        task_id: Option<&str>,
        mut payload: Value,
    ) -> Result<EventRecord, RpcError> {
        let mut store = self.lock();
        let now = now_ms();
        Self::ensure_session(&mut store, main_addr, now);
        if let Some(sub) = sub_addr {
            Self::ensure_session(&mut store, sub, now);
        }
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("dispatch_id".into(), json!(dispatch_id));
            if let Some(sub) = sub_addr {
                obj.insert("sub_addr".into(), json!(sub));
            }
            obj.insert("main_addr".into(), json!(main_addr));
        }
        let task_ref = task_id.or(dispatch_id);
        let event =
            self.append_event(&mut store, main_addr, "pair", &format!("pair.{kind}"), None, task_ref, None, payload);
        self.save(&mut store)?;
        self.notify();
        Ok(event)
    }

    /// Records a Pair dispatch as both a durable event and a communication task record.
    #[allow(clippy::too_many_arguments)]
    pub fn bridge_pair_dispatch(
        &self,
        main_addr: &str,
        sub_addr: &str,
        dispatch_id: &str,
        task_id: Option<&str>,
        objective: &str,
        status: &str,
        summary: &str,
    ) -> Result<EventRecord, RpcError> {
        let mut store = self.lock();
        let now = now_ms();
        Self::ensure_session(&mut store, main_addr, now);
        Self::ensure_session(&mut store, sub_addr, now);
        let task_key = task_id.unwrap_or(dispatch_id).to_string();
        let mapped = pair_task_status(status);
        let objective = if objective.trim().is_empty() { summary.to_string() } else { objective.to_string() };
        match store.tasks.get_mut(&task_key) {
            Some(task) => {
                task.status = mapped.to_string();
                task.updated_at = now;
                if task.objective.trim().is_empty() && !objective.is_empty() {
                    task.objective = objective;
                }
            }
            None => {
                store.tasks.insert(
                    task_key.clone(),
                    TaskRecord {
                        task_id: task_key.clone(),
                        task_version: 0,
                        owner: main_addr.to_string(),
                        worker: sub_addr.to_string(),
                        objective,
                        acceptance: Vec::new(),
                        constraints: Vec::new(),
                        files: Vec::new(),
                        verify: Vec::new(),
                        status: mapped.to_string(),
                        created_at: now,
                        updated_at: now,
                    },
                );
            }
        }
        let event = self.append_event(
            &mut store,
            main_addr,
            "pair",
            "pair.dispatched",
            None,
            Some(&task_key),
            None,
            json!({
                "dispatch_id": dispatch_id,
                "task_id": task_key,
                "main_addr": main_addr,
                "sub_addr": sub_addr,
                "status": status,
                "task_status": mapped,
                "summary": summary,
            }),
        );
        self.save(&mut store)?;
        self.notify();
        Ok(event)
    }

    /// Updates the communication task record mirrored from Pair state.
    pub fn bridge_pair_task_status(
        &self,
        main_addr: &str,
        task_id: Option<&str>,
        status: &str,
        payload: Value,
    ) -> Result<Option<EventRecord>, RpcError> {
        let Some(task_id) = task_id.filter(|id| !id.trim().is_empty()) else {
            return Ok(None);
        };
        let mut store = self.lock();
        let now = now_ms();
        let mapped = pair_task_status(status);
        if let Some(task) = store.tasks.get_mut(task_id) {
            task.status = mapped.to_string();
            task.updated_at = now;
        }
        Self::ensure_session(&mut store, main_addr, now);
        let event = self.append_event(
            &mut store,
            main_addr,
            "pair",
            "pair.task_status",
            None,
            Some(task_id),
            None,
            json!({"status":status,"task_status":mapped,"detail":payload}),
        );
        self.save(&mut store)?;
        self.notify();
        Ok(Some(event))
    }
}
