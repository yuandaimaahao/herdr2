//! Task dispatch, versioned updates and steering over the durable store.

use super::*;
use serde_json::Value;

impl CommunicationRuntime {
    pub fn dispatch(&self, p: TaskDispatchParams) -> Result<(TaskRecord, MessageResult), RpcError> {
        if p.objective.trim().is_empty() {
            return Err(RpcError::invalid_params("objective is required"));
        }
        let caller_key = p.idempotency_key.as_deref().map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned);
        let id = p.task_id.unwrap_or_else(|| self.id("task"));
        let now = now_ms();
        let task = TaskRecord {
            task_id: id.clone(),
            task_version: 0,
            owner: p.owner.clone(),
            worker: p.worker.clone(),
            objective: p.objective,
            acceptance: p.acceptance,
            constraints: p.constraints,
            files: p.files,
            verify: p.verify,
            status: "dispatched".into(),
            created_at: now,
            updated_at: now,
        };
        let mut store = self.lock();
        if let Some(existing) = store.tasks.get(&id).cloned() {
            drop(store);
            let msg = self.send(MessageSendParams {
                session_id: p.session_id,
                sender: p.owner,
                recipient: p.worker,
                kind: "task.dispatch".into(),
                task_id: Some(existing.task_id.clone()),
                task_version: Some(existing.task_version),
                turn_id: None,
                reply_to: None,
                idempotency_key: caller_key
                    .or_else(|| Some(format!("dispatch:{}:v{}", existing.task_id, existing.task_version))),
                body: serde_json::to_value(&existing).unwrap_or_default(),
                artifact_refs: Vec::new(),
                expires_at: None,
                allow_queue: p.allow_queue,
            })?;
            return Ok((existing, msg));
        }
        store.tasks.insert(id.clone(), task.clone());
        drop(store);
        let msg = self.send(MessageSendParams {
            session_id: p.session_id,
            sender: p.owner,
            recipient: p.worker,
            kind: "task.dispatch".into(),
            task_id: Some(id),
            task_version: Some(0),
            turn_id: None,
            reply_to: None,
            idempotency_key: caller_key,
            body: serde_json::to_value(&task).unwrap_or_default(),
            artifact_refs: Vec::new(),
            expires_at: None,
            allow_queue: p.allow_queue,
        })?;
        let mut store = self.lock();
        self.save(&mut store)?;
        self.notify();
        Ok((task, msg))
    }

    pub fn update_task(&self, p: TaskUpdateParams) -> Result<TaskRecord, RpcError> {
        let mut store = self.lock();
        if let Some(key) = p.idempotency_key.as_deref()
            && store.task_by_idempotency.contains_key(key)
        {
            return store.tasks.get(&p.task_id).cloned().ok_or_else(|| {
                RpcError::new("not_found", format!("task {:?} not found", p.task_id), "use `h2 task list`")
            });
        }
        let task = store.tasks.get_mut(&p.task_id).ok_or_else(|| {
            RpcError::new("not_found", format!("task {:?} not found", p.task_id), "use `h2 task list`")
        })?;
        if task.task_version != p.task_version {
            return Err(RpcError::new(
                "stale_version",
                format!("task is at version {}, request used {}", task.task_version, p.task_version),
                "read the task and retry with its current version",
            ));
        }
        if !matches!(
            p.status.as_str(),
            "acknowledged"
                | "progress"
                | "blocked"
                | "waiting_reply"
                | "ready_review"
                | "completed"
                | "failed"
                | "cancelled"
                | "unknown"
                | "recovery_required"
        ) {
            return Err(RpcError::invalid_params("unsupported task status"));
        }
        task.status = p.status.clone();
        task.updated_at = now_ms();
        let task_copy = task.clone();
        let mut payload = p.payload;
        if let Some(key) = p.idempotency_key.as_deref()
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("idempotency_key".into(), Value::String(key.into()));
        }
        self.append_task_event(&mut store, &p.session_id, &p.actor, &format!("task.{}", p.status), &task_copy, payload);
        self.save(&mut store)?;
        self.notify();
        Ok(task_copy)
    }

    pub fn steer_task(&self, p: TaskSteerParams) -> Result<TaskRecord, RpcError> {
        let mut store = self.lock();
        if let Some(key) = p.idempotency_key.as_deref()
            && store.task_by_idempotency.contains_key(key)
        {
            return store.tasks.get(&p.task_id).cloned().ok_or_else(|| {
                RpcError::new("not_found", format!("task {:?} not found", p.task_id), "use `h2 task read`")
            });
        }
        let task = store.tasks.get_mut(&p.task_id).ok_or_else(|| {
            RpcError::new("not_found", format!("task {:?} not found", p.task_id), "use `h2 task read`")
        })?;
        if task.task_version != p.task_version {
            return Err(RpcError::new(
                "stale_version",
                format!("task is at version {}, request used {}", task.task_version, p.task_version),
                "read the task and retry with its current version",
            ));
        }
        task.task_version = task.task_version.saturating_add(1);
        if let Some(objective) = p.objective.filter(|v| !v.trim().is_empty()) {
            task.objective = objective;
        }
        if !p.acceptance.is_empty() {
            task.acceptance = p.acceptance;
        }
        if !p.constraints.is_empty() {
            task.constraints = p.constraints;
        }
        if !p.files.is_empty() {
            task.files = p.files;
        }
        if !p.verify.is_empty() {
            task.verify = p.verify;
        }
        task.updated_at = now_ms();
        let copy = task.clone();
        let mut payload = serde_json::to_value(&copy).unwrap_or_default();
        if let Some(key) = p.idempotency_key
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("idempotency_key".into(), Value::String(key));
        }
        self.append_task_event(&mut store, &p.session_id, &p.actor, "task.steered", &copy, payload);
        self.save(&mut store)?;
        self.notify();
        Ok(copy)
    }
}
