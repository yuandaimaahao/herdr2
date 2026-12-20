//! Durable CLI-to-Core communication protocol.
//!
//! The protocol deliberately keeps commands and events separate. A command is
//! accepted once it is persisted. Delivery and execution are represented by
//! later events, so a disconnected view can reconstruct the same history from
//! the Core state file.

use crate::paths::{Paths, read_state, write_atomic};
use crate::rpc::RpcError;
use crate::runtime::now_ms;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

const MAX_BODY_BYTES: usize = 1 << 20;
const MAX_ARTIFACT_BYTES: usize = 8 << 20;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, Default)]
pub struct MessageEnvelope {
    pub message_id: String,
    pub session_id: String,
    pub sender: String,
    pub recipient: String,
    pub kind: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub task_version: Option<u64>,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    pub idempotency_key: String,
    #[serde(default)]
    pub body: Value,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
    pub created_at: u64,
    #[serde(default)]
    pub expires_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct EventRecord {
    pub event_id: String,
    pub session_id: String,
    pub source: String,
    pub kind: String,
    pub seq: u64,
    #[serde(default)]
    pub message_id: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub payload: Value,
    pub created_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TaskRecord {
    pub task_id: String,
    pub task_version: u64,
    pub owner: String,
    pub worker: String,
    pub objective: String,
    #[serde(default)]
    pub acceptance: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub verify: Vec<String>,
    pub status: String,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactRecord {
    pub artifact_id: String,
    pub kind: String,
    pub path_or_ref: String,
    pub sha256: Option<String>,
    pub size: u64,
    pub owner: String,
    pub created_at: u64,
    pub expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct SessionRecord {
    pub session_id: String,
    pub terminal_id: Option<String>,
    pub agent_kind: String,
    pub cwd: Option<String>,
    pub machine: Option<String>,
    pub process_state: String,
    pub last_seen_seq: u64,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct Store {
    #[serde(default)]
    messages: BTreeMap<String, MessageEnvelope>,
    #[serde(default)]
    message_status: BTreeMap<String, String>,
    #[serde(default)]
    events: Vec<EventRecord>,
    #[serde(default)]
    tasks: BTreeMap<String, TaskRecord>,
    #[serde(default)]
    artifacts: BTreeMap<String, ArtifactRecord>,
    #[serde(default)]
    sessions: BTreeMap<String, SessionRecord>,
    #[serde(default)]
    next_seq: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MessageSendParams {
    pub session_id: String,
    pub sender: String,
    pub recipient: String,
    pub kind: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub task_version: Option<u64>,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub body: Value,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
    #[serde(default)]
    pub expires_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MessageResult {
    pub message: MessageEnvelope,
    pub status: String,
    pub duplicate: bool,
    pub events: Vec<EventRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MessageReadParams {
    pub session_id: String,
    #[serde(default)]
    pub after: Option<u64>,
    #[serde(default)]
    pub message_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MessageReadResult {
    pub session_id: String,
    pub events: Vec<EventRecord>,
    pub next_seq: u64,
    pub has_gap: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MessageWaitParams {
    pub session_id: String,
    #[serde(default)]
    pub message_id: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub after: Option<u64>,
    #[serde(default)]
    pub timeout: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TaskDispatchParams {
    pub session_id: String,
    pub owner: String,
    pub worker: String,
    pub objective: String,
    #[serde(default)]
    pub acceptance: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub verify: Vec<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TaskUpdateParams {
    pub session_id: String,
    pub task_id: String,
    pub task_version: u64,
    pub actor: String,
    pub status: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TaskSteerParams {
    pub session_id: String,
    pub task_id: String,
    pub task_version: u64,
    pub actor: String,
    pub objective: Option<String>,
    #[serde(default)]
    pub acceptance: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub verify: Vec<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactReadParams {
    pub artifact_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactCreateParams {
    #[serde(default)]
    pub artifact_id: Option<String>,
    pub owner: String,
    pub kind: String,
    pub path_or_ref: String,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub expires_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CommunicationSnapshot {
    pub messages: Vec<MessageEnvelope>,
    pub events: Vec<EventRecord>,
    pub tasks: Vec<TaskRecord>,
    pub artifacts: Vec<ArtifactRecord>,
    pub sessions: Vec<SessionRecord>,
}

pub struct CommunicationRuntime {
    path: std::path::PathBuf,
    store: Mutex<Store>,
    changed: Notify,
    ids: std::sync::atomic::AtomicU64,
}

impl CommunicationRuntime {
    pub fn open(paths: &Paths) -> io::Result<Arc<Self>> {
        let path = paths.state.join("communication.json");
        let store = read_state(&path)?;
        Ok(Arc::new(Self {
            path,
            store: Mutex::new(store),
            changed: Notify::new(),
            ids: std::sync::atomic::AtomicU64::new(now_ms()),
        }))
    }

    fn id(&self, prefix: &str) -> String {
        let n = self.ids.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("{prefix}_{n:x}")
    }

    fn save(&self, store: &Store) -> Result<(), RpcError> {
        let bytes =
            serde_json::to_vec(store).map_err(|e| RpcError::internal(format!("serialize communication state: {e}")))?;
        write_atomic(&self.path, &bytes).map_err(|e| RpcError::internal(format!("persist communication state: {e}")))
    }

    fn append_event(
        &self,
        store: &mut Store,
        session_id: &str,
        source: &str,
        kind: &str,
        message_id: Option<&str>,
        task_id: Option<&str>,
        turn_id: Option<&str>,
        payload: Value,
    ) -> EventRecord {
        let seq = store.next_seq.entry(session_id.to_string()).or_insert(0);
        *seq += 1;
        let event = EventRecord {
            event_id: self.id("evt"),
            session_id: session_id.to_string(),
            source: source.to_string(),
            kind: kind.to_string(),
            seq: *seq,
            message_id: message_id.map(str::to_string),
            task_id: task_id.map(str::to_string),
            turn_id: turn_id.map(str::to_string),
            payload,
            created_at: now_ms(),
        };
        store.events.push(event.clone());
        event
    }

    fn validate_body(body: &Value) -> Result<(), RpcError> {
        let size = serde_json::to_vec(body).map_err(|e| RpcError::invalid_params(e.to_string()))?.len();
        if size > MAX_BODY_BYTES {
            return Err(RpcError::invalid_params(format!(
                "message body exceeds {MAX_BODY_BYTES} bytes, use an artifact reference"
            )));
        }
        Ok(())
    }

    pub fn send(&self, p: MessageSendParams) -> Result<MessageResult, RpcError> {
        if p.session_id.trim().is_empty()
            || p.sender.trim().is_empty()
            || p.recipient.trim().is_empty()
            || p.kind.trim().is_empty()
        {
            return Err(RpcError::invalid_params("session_id, sender, recipient and kind are required"));
        }
        Self::validate_body(&p.body)?;
        let key = p
            .idempotency_key
            .clone()
            .unwrap_or_else(|| format!("{}:{}:{}", p.kind, p.task_id.as_deref().unwrap_or("-"), p.recipient));
        let mut store = self.store.lock().unwrap_or_else(|p| p.into_inner());
        let now = now_ms();
        store
            .sessions
            .entry(p.session_id.clone())
            .and_modify(|session| {
                session.updated_at = now;
                session.process_state = "active".into();
            })
            .or_insert_with(|| SessionRecord {
                session_id: p.session_id.clone(),
                terminal_id: Some(p.session_id.clone()),
                agent_kind: "cli".into(),
                cwd: None,
                machine: None,
                process_state: "active".into(),
                last_seen_seq: 0,
                created_at: now,
                updated_at: now,
            });
        if let Some(existing) = store.messages.values().find(|m| m.idempotency_key == key) {
            let events = store
                .events
                .iter()
                .filter(|e| e.message_id.as_deref() == Some(&existing.message_id))
                .cloned()
                .collect();
            return Ok(MessageResult {
                message: existing.clone(),
                status: store.message_status.get(&existing.message_id).cloned().unwrap_or_else(|| "accepted".into()),
                duplicate: true,
                events,
            });
        }
        let message = MessageEnvelope {
            message_id: self.id("msg"),
            session_id: p.session_id,
            sender: p.sender,
            recipient: p.recipient,
            kind: p.kind,
            task_id: p.task_id,
            task_version: p.task_version,
            turn_id: p.turn_id,
            reply_to: p.reply_to,
            idempotency_key: key,
            body: p.body,
            artifact_refs: p.artifact_refs,
            created_at: now_ms(),
            expires_at: p.expires_at,
        };
        let accepted = self.append_event(
            &mut store,
            &message.session_id,
            &message.sender,
            "message.accepted",
            Some(&message.message_id),
            message.task_id.as_deref(),
            message.turn_id.as_deref(),
            json!({"status":"accepted"}),
        );
        let queued = self.append_event(
            &mut store,
            &message.session_id,
            &message.sender,
            "message.queued",
            Some(&message.message_id),
            message.task_id.as_deref(),
            message.turn_id.as_deref(),
            json!({"recipient":message.recipient}),
        );
        store.message_status.insert(message.message_id.clone(), "queued".into());
        store.messages.insert(message.message_id.clone(), message.clone());
        if let Some(session) = store.sessions.get_mut(&message.session_id) {
            session.last_seen_seq = queued.seq;
            session.updated_at = now_ms();
        }
        self.save(&store)?;
        self.changed.notify_waiters();
        Ok(MessageResult { message, status: "queued".into(), duplicate: false, events: vec![accepted, queued] })
    }

    pub fn acknowledge(
        &self,
        session_id: &str,
        message_id: &str,
        status: &str,
        source: &str,
    ) -> Result<MessageResult, RpcError> {
        let mut store = self.store.lock().unwrap_or_else(|p| p.into_inner());
        let message = store.messages.get(message_id).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("message {message_id:?} not found"), "use `h2 message read --id`")
        })?;
        if message.session_id != session_id {
            return Err(RpcError::new(
                "permission_denied",
                "message belongs to another session",
                "use the message session_id",
            ));
        }
        if store.message_status.get(message_id).is_some_and(|current| current == status) {
            let events = store
                .events
                .iter()
                .filter(|e| e.message_id.as_deref() == Some(message_id) && e.payload["status"] == status)
                .cloned()
                .collect();
            return Ok(MessageResult { message, status: status.into(), duplicate: true, events });
        }
        let event_kind = match status {
            "delivered" => "message.delivered",
            "started" => "turn.started",
            "completed" => "message.completed",
            "failed" => "message.failed",
            "cancelled" => "message.cancelled",
            "unknown" => "message.unknown",
            _ => {
                return Err(RpcError::invalid_params(
                    "status must be delivered, started, completed, failed, cancelled or unknown",
                ));
            }
        };
        let event = self.append_event(
            &mut store,
            session_id,
            source,
            event_kind,
            Some(message_id),
            message.task_id.as_deref(),
            message.turn_id.as_deref(),
            json!({"status":status}),
        );
        store.message_status.insert(message_id.to_string(), status.to_string());
        self.save(&store)?;
        self.changed.notify_waiters();
        Ok(MessageResult { message, status: status.into(), duplicate: false, events: vec![event] })
    }

    pub fn read(&self, p: MessageReadParams) -> Result<MessageReadResult, RpcError> {
        let store = self.store.lock().unwrap_or_else(|p| p.into_inner());
        let limit = p.limit.unwrap_or(200).clamp(1, 1000);
        let mut events: Vec<EventRecord> = store
            .events
            .iter()
            .filter(|e| e.session_id == p.session_id)
            .filter(|e| p.after.is_none_or(|s| e.seq > s))
            .filter(|e| p.message_id.as_deref().is_none_or(|id| e.message_id.as_deref() == Some(id)))
            .take(limit)
            .cloned()
            .collect();
        events.sort_by_key(|e| e.seq);
        let after = p.after.unwrap_or(0);
        let has_gap = events.first().is_some_and(|e| e.seq > after.saturating_add(1));
        let next_seq = events.last().map_or(after, |e| e.seq);
        Ok(MessageReadResult { session_id: p.session_id, events, next_seq, has_gap })
    }

    pub async fn wait(&self, p: MessageWaitParams) -> Result<MessageReadResult, RpcError> {
        let timeout = p.timeout.unwrap_or(30.0).clamp(0.0, 300.0);
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        loop {
            let result = self.read(MessageReadParams {
                session_id: p.session_id.clone(),
                after: p.after,
                message_id: p.message_id.clone(),
                limit: Some(1000),
            })?;
            let done = result.events.iter().any(|e| {
                p.task_id.as_deref().is_none_or(|id| e.task_id.as_deref() == Some(id))
                    && (e.kind.ends_with("completed")
                        || e.kind.ends_with("failed")
                        || e.kind.ends_with("cancelled")
                        || e.kind.ends_with("unknown"))
            });
            if !result.events.is_empty() && (p.message_id.is_some() || p.task_id.is_some() || done) {
                return Ok(result);
            }
            if Instant::now() >= deadline {
                return Ok(result);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let _ = tokio::time::timeout(remaining, self.changed.notified()).await;
        }
    }

    pub fn dispatch(&self, p: TaskDispatchParams) -> Result<(TaskRecord, MessageResult), RpcError> {
        if p.objective.trim().is_empty() {
            return Err(RpcError::invalid_params("objective is required"));
        }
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
        let mut store = self.store.lock().unwrap_or_else(|p| p.into_inner());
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
                idempotency_key: p
                    .idempotency_key
                    .or_else(|| Some(format!("dispatch:{}:v{}", existing.task_id, existing.task_version))),
                body: serde_json::to_value(&existing).unwrap_or_default(),
                artifact_refs: Vec::new(),
                expires_at: None,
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
            idempotency_key: p.idempotency_key,
            body: serde_json::to_value(&task).unwrap_or_default(),
            artifact_refs: Vec::new(),
            expires_at: None,
        })?;
        let store = self.store.lock().unwrap_or_else(|p| p.into_inner());
        self.save(&store)?;
        self.changed.notify_waiters();
        Ok((task, msg))
    }

    pub fn update_task(&self, p: TaskUpdateParams) -> Result<TaskRecord, RpcError> {
        let mut store = self.store.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(key) = p.idempotency_key.as_deref()
            && store.events.iter().any(|e| e.payload["idempotency_key"].as_str() == Some(key))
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
        ) {
            return Err(RpcError::invalid_params("unsupported task status"));
        }
        task.status = p.status.clone();
        task.updated_at = now_ms();
        let task_copy = task.clone();
        let mut payload = p.payload;
        if let Some(key) = p.idempotency_key.as_deref() {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("idempotency_key".into(), Value::String(key.into()));
            }
        }
        self.append_event(
            &mut store,
            &p.session_id,
            &p.actor,
            &format!("task.{}", p.status),
            None,
            Some(&p.task_id),
            None,
            payload,
        );
        self.save(&store)?;
        self.changed.notify_waiters();
        Ok(task_copy)
    }

    pub fn steer_task(&self, p: TaskSteerParams) -> Result<TaskRecord, RpcError> {
        let mut store = self.store.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(key) = p.idempotency_key.as_deref()
            && store.events.iter().any(|e| e.payload["idempotency_key"].as_str() == Some(key))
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
        if let Some(key) = p.idempotency_key {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("idempotency_key".into(), Value::String(key));
            }
        }
        self.append_event(&mut store, &p.session_id, &p.actor, "task.steered", None, Some(&p.task_id), None, payload);
        self.save(&store)?;
        self.changed.notify_waiters();
        Ok(copy)
    }

    pub fn snapshot(&self) -> CommunicationSnapshot {
        let store = self.store.lock().unwrap_or_else(|p| p.into_inner());
        CommunicationSnapshot {
            messages: store.messages.values().cloned().collect(),
            events: store.events.clone(),
            tasks: store.tasks.values().cloned().collect(),
            artifacts: store.artifacts.values().cloned().collect(),
            sessions: store.sessions.values().cloned().collect(),
        }
    }

    pub fn artifact_read(&self, p: ArtifactReadParams) -> Result<ArtifactRecord, RpcError> {
        let store = self.store.lock().unwrap_or_else(|p| p.into_inner());
        let artifact = store.artifacts.get(&p.artifact_id).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("artifact {:?} not found", p.artifact_id), "check the artifact ID")
        })?;
        if artifact.expires_at.is_some_and(|expires| expires <= now_ms()) {
            return Err(RpcError::new("not_found", "artifact has expired", "create a new artifact"));
        }
        if artifact.size as usize > MAX_ARTIFACT_BYTES {
            return Err(RpcError::new(
                "invalid_params",
                "artifact exceeds the read limit",
                "read it from its path in pages",
            ));
        }
        Ok(artifact)
    }

    pub fn artifact_create(&self, p: ArtifactCreateParams) -> Result<ArtifactRecord, RpcError> {
        if p.owner.trim().is_empty() || p.kind.trim().is_empty() || p.path_or_ref.trim().is_empty() {
            return Err(RpcError::invalid_params("owner, kind and path_or_ref are required"));
        }
        let size = p.content.as_deref().map_or(0, str::len);
        if size > MAX_ARTIFACT_BYTES {
            return Err(RpcError::invalid_params(format!("artifact exceeds {MAX_ARTIFACT_BYTES} bytes")));
        }
        let artifact = ArtifactRecord {
            artifact_id: p.artifact_id.unwrap_or_else(|| self.id("artifact")),
            kind: p.kind,
            path_or_ref: p.path_or_ref,
            sha256: p.sha256,
            size: size as u64,
            owner: p.owner,
            created_at: now_ms(),
            expires_at: p.expires_at,
            content: p.content,
        };
        let mut store = self.store.lock().unwrap_or_else(|p| p.into_inner());
        store.artifacts.insert(artifact.artifact_id.clone(), artifact.clone());
        self.append_event(
            &mut store,
            &artifact.owner,
            &artifact.owner,
            "artifact.created",
            None,
            None,
            None,
            json!({"artifact_id": artifact.artifact_id, "kind": artifact.kind, "size": artifact.size}),
        );
        self.save(&store)?;
        self.changed.notify_waiters();
        Ok(artifact)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> (Arc<CommunicationRuntime>, std::path::PathBuf) {
        let dir = crate::test_tmp().join(format!("h2-communication-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths {
            socket: dir.join("core.sock"),
            holder_socket: dir.join("holder.sock"),
            state: dir.clone(),
            config: dir.join("config.toml"),
        };
        (CommunicationRuntime::open(&paths).unwrap(), dir)
    }

    #[test]
    fn send_is_durable_and_idempotent() {
        let (runtime, dir) = runtime();
        let params = MessageSendParams {
            session_id: "t1".into(),
            sender: "t1".into(),
            recipient: "t2".into(),
            kind: "message.send".into(),
            task_id: None,
            task_version: None,
            turn_id: Some("turn-1".into()),
            reply_to: None,
            idempotency_key: Some("same".into()),
            body: json!({"text":"hello"}),
            artifact_refs: Vec::new(),
            expires_at: None,
        };
        let first = runtime.send(params.clone()).unwrap();
        let second = runtime.send(params).unwrap();
        assert!(!first.duplicate);
        assert!(second.duplicate);
        assert_eq!(first.message.message_id, second.message.message_id);
        let read = runtime
            .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
            .unwrap();
        assert_eq!(read.events.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2]);
        let reopened = {
            let paths = Paths {
                socket: dir.join("core.sock"),
                holder_socket: dir.join("holder.sock"),
                state: dir.clone(),
                config: dir.join("config.toml"),
            };
            CommunicationRuntime::open(&paths).unwrap()
        };
        assert_eq!(
            reopened
                .read(MessageReadParams { session_id: "t1".into(), after: Some(1), message_id: None, limit: None })
                .unwrap()
                .events
                .len(),
            1
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn task_updates_require_the_current_version() {
        let (runtime, dir) = runtime();
        let (task, _) = runtime
            .dispatch(TaskDispatchParams {
                session_id: "t1".into(),
                owner: "t1".into(),
                worker: "t2".into(),
                objective: "run tests".into(),
                acceptance: vec!["green".into()],
                constraints: Vec::new(),
                files: Vec::new(),
                verify: vec!["cargo test".into()],
                task_id: None,
                idempotency_key: None,
            })
            .unwrap();
        let updated = runtime
            .update_task(TaskUpdateParams {
                session_id: "t1".into(),
                task_id: task.task_id.clone(),
                task_version: 0,
                actor: "t2".into(),
                status: "progress".into(),
                payload: json!({"done":1}),
                idempotency_key: None,
            })
            .unwrap();
        assert_eq!(updated.status, "progress");
        let error = runtime
            .update_task(TaskUpdateParams {
                session_id: "t1".into(),
                task_id: task.task_id,
                task_version: 1,
                actor: "t2".into(),
                status: "completed".into(),
                payload: Value::Null,
                idempotency_key: None,
            })
            .unwrap_err();
        assert_eq!(error.kind, "stale_version");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn receipts_steering_and_artifacts_are_idempotent_and_bounded() {
        let (runtime, dir) = runtime();
        let sent = runtime
            .send(MessageSendParams {
                session_id: "t1".into(),
                sender: "t1".into(),
                recipient: "t2".into(),
                kind: "question".into(),
                task_id: None,
                task_version: None,
                turn_id: None,
                reply_to: None,
                idempotency_key: Some("question-1".into()),
                body: json!({"text":"need a decision"}),
                artifact_refs: Vec::new(),
                expires_at: None,
            })
            .unwrap();
        let receipt = runtime.acknowledge("t1", &sent.message.message_id, "delivered", "t2").unwrap();
        assert!(!receipt.duplicate);
        assert!(runtime.acknowledge("t1", &sent.message.message_id, "delivered", "t2").unwrap().duplicate);

        let (task, _) = runtime
            .dispatch(TaskDispatchParams {
                session_id: "t1".into(),
                owner: "t1".into(),
                worker: "t2".into(),
                objective: "initial objective".into(),
                acceptance: Vec::new(),
                constraints: Vec::new(),
                files: Vec::new(),
                verify: Vec::new(),
                task_id: Some("task-1".into()),
                idempotency_key: None,
            })
            .unwrap();
        let steered = runtime
            .steer_task(TaskSteerParams {
                session_id: "t1".into(),
                task_id: task.task_id.clone(),
                task_version: 0,
                actor: "t1".into(),
                objective: Some("corrected objective".into()),
                acceptance: Vec::new(),
                constraints: Vec::new(),
                files: Vec::new(),
                verify: Vec::new(),
                idempotency_key: Some("steer-1".into()),
            })
            .unwrap();
        assert_eq!(steered.task_version, 1);
        assert_eq!(
            runtime
                .steer_task(TaskSteerParams {
                    session_id: "t1".into(),
                    task_id: task.task_id,
                    task_version: 0,
                    actor: "t1".into(),
                    objective: Some("different".into()),
                    acceptance: Vec::new(),
                    constraints: Vec::new(),
                    files: Vec::new(),
                    verify: Vec::new(),
                    idempotency_key: Some("steer-1".into()),
                })
                .unwrap()
                .task_version,
            1
        );

        let artifact = runtime
            .artifact_create(ArtifactCreateParams {
                artifact_id: Some("artifact-1".into()),
                owner: "t1".into(),
                kind: "diff".into(),
                path_or_ref: "patch.diff".into(),
                content: Some("+ok\n".into()),
                sha256: None,
                expires_at: None,
            })
            .unwrap();
        assert_eq!(runtime.artifact_read(ArtifactReadParams { artifact_id: artifact.artifact_id }).unwrap().size, 4);
        assert!(runtime.snapshot().sessions.iter().any(|session| session.session_id == "t1"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
