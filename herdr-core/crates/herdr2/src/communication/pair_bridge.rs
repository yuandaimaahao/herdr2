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
    /// Keeps the mirrored communication task version aligned with a Pair steering revision so
    /// a worker `h2 task update --version <N>` matches the effective Pair task version.
    pub fn sync_pair_task_version(&self, task_id: &str, version: u64) {
        let mut store = self.lock();
        let Some(task) = store.tasks.get_mut(task_id) else { return };
        if task.task_version == version {
            return;
        }
        task.task_version = version;
        task.updated_at = now_ms();
        if self.save(&mut store).is_ok() {
            self.notify();
        }
    }

    /// Appends a Pair event to the main session and mirrors it to the worker session
    /// whenever the two are distinct, keeping an independent sequence per session.
    fn append_pair_mirrored(
        &self,
        store: &mut Store,
        main_addr: &str,
        sub_addr: Option<&str>,
        kind: &str,
        task_ref: Option<&str>,
        payload: &Value,
    ) -> EventRecord {
        let now = now_ms();
        Self::ensure_session(store, main_addr, now);
        let sub = sub_addr.map(str::trim).filter(|sub| !sub.is_empty() && *sub != main_addr);
        if let Some(sub) = sub {
            Self::ensure_session(store, sub, now);
        }
        let event_kind = format!("pair.{kind}");
        let primary = self.append_event(store, main_addr, "pair", &event_kind, None, task_ref, None, payload.clone());
        if let Some(sub) = sub {
            self.append_event(store, sub, "pair", &event_kind, None, task_ref, None, payload.clone());
        }
        primary
    }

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
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("dispatch_id".into(), json!(dispatch_id));
            if let Some(sub) = sub_addr {
                obj.insert("sub_addr".into(), json!(sub));
            }
            obj.insert("main_addr".into(), json!(main_addr));
        }
        let task_ref = task_id.or(dispatch_id);
        let event = self.append_pair_mirrored(&mut store, main_addr, sub_addr, kind, task_ref, &payload);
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
        let payload = json!({
            "dispatch_id": dispatch_id,
            "task_id": task_key,
            "main_addr": main_addr,
            "sub_addr": sub_addr,
            "status": status,
            "task_status": mapped,
            "summary": summary,
        });
        let event =
            self.append_pair_mirrored(&mut store, main_addr, Some(sub_addr), "dispatched", Some(&task_key), &payload);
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
        let sub_addr = store
            .tasks
            .get(task_id)
            .map(|task| task.worker.clone())
            .filter(|worker| !worker.trim().is_empty() && worker != main_addr);
        if let Some(task) = store.tasks.get_mut(task_id) {
            task.status = mapped.to_string();
            task.updated_at = now;
        }
        let event_payload = json!({"status":status,"task_status":mapped,"detail":payload});
        let event = self.append_pair_mirrored(
            &mut store,
            main_addr,
            sub_addr.as_deref(),
            "task_status",
            Some(task_id),
            &event_payload,
        );
        self.save(&mut store)?;
        self.notify();
        Ok(Some(event))
    }

    /// Projects a committed mailbox entry (progress/question/proposal/blocked/ack/decision)
    /// onto both the main and worker event streams and updates the mirrored task status.
    pub fn bridge_pair_mailbox(
        &self,
        kind: &str,
        main_addr: &str,
        sub_addr: &str,
        dispatch_id: &str,
        task_id: &str,
        mut payload: Value,
    ) -> Result<EventRecord, RpcError> {
        let mut store = self.lock();
        let now = now_ms();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("dispatch_id".into(), json!(dispatch_id));
            obj.insert("task_id".into(), json!(task_id));
            obj.insert("main_addr".into(), json!(main_addr));
            obj.insert("sub_addr".into(), json!(sub_addr));
        }
        let task_status = match kind {
            "progress" => Some("progress"),
            "question" | "proposal" => Some("waiting_reply"),
            "blocked" => Some("blocked"),
            _ => None,
        };
        match store.tasks.get_mut(task_id) {
            Some(task) => {
                if let Some(status) = task_status {
                    task.status = status.to_string();
                }
                task.updated_at = now;
            }
            None => {
                store.tasks.insert(
                    task_id.to_string(),
                    TaskRecord {
                        task_id: task_id.to_string(),
                        task_version: 0,
                        owner: main_addr.to_string(),
                        worker: sub_addr.to_string(),
                        objective: String::new(),
                        acceptance: Vec::new(),
                        constraints: Vec::new(),
                        files: Vec::new(),
                        verify: Vec::new(),
                        status: task_status.unwrap_or("dispatched").to_string(),
                        created_at: now,
                        updated_at: now,
                    },
                );
            }
        }
        let event = self.append_pair_mirrored(&mut store, main_addr, Some(sub_addr), kind, Some(task_id), &payload);
        self.save(&mut store)?;
        self.notify();
        Ok(event)
    }

    /// Projects a newly recorded worker v1 receipt onto both the main and worker event streams.
    #[allow(clippy::too_many_arguments)]
    pub fn bridge_pair_receipt(
        &self,
        main_addr: &str,
        sub_addr: &str,
        dispatch_id: &str,
        task_id: Option<&str>,
        task_rev: u64,
        digest: &str,
        changed: bool,
        worker_check: Value,
    ) -> Result<EventRecord, RpcError> {
        let mut store = self.lock();
        let payload = json!({
            "dispatch_id": dispatch_id,
            "task_id": task_id,
            "main_addr": main_addr,
            "sub_addr": sub_addr,
            "task_rev": task_rev,
            "digest": digest,
            "changed": changed,
            "worker_check": worker_check,
        });
        let task_ref = task_id.filter(|id| !id.trim().is_empty()).or(Some(dispatch_id));
        let event = self.append_pair_mirrored(&mut store, main_addr, Some(sub_addr), "receipt", task_ref, &payload);
        self.save(&mut store)?;
        self.notify();
        Ok(event)
    }
}
