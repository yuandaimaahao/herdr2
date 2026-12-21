//! Durable communication protocol types shared by Core, CLI, and views.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    /// Monotonic delivery turn counter for this session.
    #[serde(default)]
    pub turn_seq: u64,
}

/// Durable receipt for a mutating message command (`cancel`, `interrupt`).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CommandRecord {
    pub command_id: String,
    pub action: String,
    pub message_id: String,
    pub session_id: String,
    /// `not_delivered`, `delivered_not_started`, `started`, `unknown` or `terminal`.
    pub phase: String,
    /// `pending`, `cancelled`, `discarded`, `interrupted`, `unknown` or `already_terminal`.
    pub outcome: String,
    pub status: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    pub created_at: u64,
    #[serde(default)]
    pub payload: Value,
}

/// Result of the startup recovery scan over unfinished messages and tasks.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, Default)]
pub struct RecoveryReport {
    #[serde(default)]
    pub requeued: Vec<String>,
    #[serde(default)]
    pub recovery_required: Vec<String>,
    #[serde(default)]
    pub tasks: Vec<String>,
    #[serde(default)]
    pub scanned_at: u64,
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
    /// Keep the message queued in the recipient inbox even when the session is absent.
    #[serde(default)]
    pub allow_queue: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MessageResult {
    pub message: MessageEnvelope,
    pub status: String,
    pub duplicate: bool,
    pub events: Vec<EventRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

impl MessageResult {
    pub fn new(message: MessageEnvelope, status: String, duplicate: bool, events: Vec<EventRecord>) -> Self {
        Self { message, status, duplicate, events, command_id: None, phase: None, outcome: None, turn_id: None }
    }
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
    /// Keep the dispatch queued in the worker inbox even when the worker is absent.
    #[serde(default)]
    pub allow_queue: bool,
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
