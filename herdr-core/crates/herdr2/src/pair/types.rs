//! Data models and RPC schemas for Pair Mode (1-to-1 Master/Sub-Agent collaboration).
//!
//! Main agents can be either interactive PTY CLI terminals (`t*`) or headless ACP
//! agents (`a*`). Paired sub-agents are exclusively headless ACP agents (`a*`).

use crate::checkpoint::CheckpointFileStat;
use crate::permissions::{PermissionMode, PublicPermission, PublicQuestion};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_DISPATCH_TIMEOUT_SEC: u64 = 300;
pub const MAX_DISPATCH_HISTORY: usize = 20;
pub const MAX_DIFF_EXCERPT_BYTES: usize = 16 * 1024;
pub const MAX_VERIFY_OUTPUT_BYTES: usize = 4 * 1024;
pub const MAX_SUB_REPLY_BYTES: usize = 12 * 1024;

fn default_true() -> bool {
    true
}

fn default_one() -> u64 {
    1
}

fn default_timeout_sec() -> u64 {
    DEFAULT_DISPATCH_TIMEOUT_SEC
}

fn default_sub_permissions() -> PermissionMode {
    PermissionMode::ApproveAll
}

/// Configuration for a paired headless ACP sub-agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairSubSpec {
    /// ACP agent preset (`codex`, `claude`, `agy`, `qwen`, `opencode`, ...) or command spec.
    pub agent: String,
    /// Optional model override (e.g. `gpt-5.3-codex`, `claude-sonnet-4-6`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning effort override (`low`, `medium`, `high`, `xhigh`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Optional fast-mode toggle for adapters/models supporting independent fast execution (e.g. Codex).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
    /// ACP permission policy for the paired sub-agent (defaults to `approve-all`).
    #[serde(default = "default_sub_permissions")]
    pub permissions: PermissionMode,
    /// Run the sub-agent under Herdr2's OS process sandbox when available (default true).
    #[serde(default = "default_true")]
    pub sandbox: bool,
    /// Automatically capture hidden Git Ref checkpoints before/after each dispatch (default true).
    #[serde(default = "default_true")]
    pub auto_checkpoint: bool,
    /// Automatically distill recent main-session context into the sub-agent on first dispatch (default true).
    #[serde(default = "default_true")]
    pub auto_sync_context: bool,
    /// Default wait timeout in seconds per dispatch (default 300).
    #[serde(default = "default_timeout_sec")]
    pub dispatch_timeout_sec: u64,
    /// Optional system prompt appended to the sub-agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
}

impl PairSubSpec {
    pub fn with_agent(agent: impl Into<String>) -> Self {
        Self {
            agent: agent.into(),
            model: None,
            effort: None,
            fast: None,
            permissions: default_sub_permissions(),
            sandbox: true,
            auto_checkpoint: true,
            auto_sync_context: true,
            dispatch_timeout_sec: DEFAULT_DISPATCH_TIMEOUT_SEC,
            system_prompt: None,
        }
    }
}

/// Persistent user configuration stored in `~/.config/herdr2/pair.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairConfig {
    /// Global default paired ACP sub-agent configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_sub: Option<PairSubSpec>,
    /// Whether newly launched main agents auto-bind the resolved default sub-agent.
    #[serde(default)]
    pub auto_bind_new_sessions: bool,
    /// Per-workspace (`cwd`) default sub-agent overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workspaces: BTreeMap<String, PairSubSpec>,
}

/// Lifecycle state of a 1-to-1 pair binding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PairStatus {
    #[default]
    Ready,
    Dispatching,
    Blocked,
    Error,
}

impl PairStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Dispatching => "dispatching",
            Self::Blocked => "blocked",
            Self::Error => "error",
        }
    }
}

/// Result of an optional independent verification command executed after a dispatch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairVerifyResult {
    pub cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub ok: bool,
    pub output: String,
    #[serde(default)]
    pub truncated: bool,
    pub duration_ms: u64,
}

/// Historical record of one delegated task execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairDispatchRecord {
    pub id: String,
    pub task_title: String,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<CheckpointFileStat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<PairVerifyResult>,
    /// `"dispatching" | "done" | "blocked" | "error" | "timeout" | "rolled_back"`.
    pub status: String,
    pub summary: String,
    pub created_ms: u64,
    pub elapsed_ms: u64,
}

/// Persisted 1-to-1 binding between a main agent (`t*` or `a*`) and its ACP sub-agent (`a*`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairBinding {
    pub main_addr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_addr: Option<String>,
    pub cwd: String,
    pub spec: PairSubSpec,
    #[serde(default)]
    pub status: PairStatus,
    #[serde(default)]
    pub context_synced: bool,
    /// Latest main-session turn number whose context was distilled into the paired sub-agent.
    #[serde(default)]
    pub last_synced_main_turn: u64,
    /// Monotonic configuration revision incremented on initial bind and whenever `spec` changes.
    #[serde(default = "default_one")]
    pub binding_epoch: u64,
    /// Latest `binding_epoch` for which the full onboarding Pair protocol was injected into the main agent.
    /// Subsequent turns receive a compact per-turn micro-anchor so long conversations never forget the sub-agent.
    #[serde(default)]
    pub full_spec_injected_epoch: u64,
    /// Active `acp_session_id` or `cli_session_id` of the main session when full spec was last injected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub injected_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub bound_ms: u64,
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<PairDispatchRecord>,
}

/// Persisted state file `<state>/pair/state.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairStateFile {
    #[serde(default)]
    pub bindings: BTreeMap<String, PairBinding>,
    /// Main addresses that previously received Pair context and were unbound, awaiting a one-shot unbind notice.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub pending_unbind_notices: BTreeSet<String>,
}

/// Live enriched view returned by `pair.get` / `pair.list` / `pair.bind`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairBindingView {
    #[serde(flatten)]
    pub binding: PairBinding,
    pub main_live: bool,
    pub sub_live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_permission: Option<PublicPermission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_question: Option<PublicQuestion>,
}

// ---------------------------------------------------------------------------
// RPC Params & Results
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairConfigGetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairConfigSetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_sub: Option<PairSubSpec>,
    #[serde(default)]
    pub clear_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_bind_new_sessions: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspaces: Option<BTreeMap<String, PairSubSpec>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairBindParams {
    /// Target main agent (`t*`, `a*`, or name). Defaults to caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// ACP sub-agent preset or command spec. Omit to use configured default for this workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_checkpoint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_sync_context: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_timeout_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Optional workspace directory override (defaults to main session's cwd).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Defer spawning the ACP sub-agent until first dispatch (default false: eagerly spawn and allocate an `a*` ID on bind).
    #[serde(default)]
    pub lazy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairUnbindParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Also terminate any live paired sub-agent process (default true).
    #[serde(default = "default_true")]
    pub kill_sub: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairUnbindResult {
    pub main_addr: String,
    pub unbound: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killed_sub: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairGetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairGetResult {
    pub main_addr: String,
    pub bound: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<PairBindingView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_default: Option<PairSubSpec>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairListResult {
    pub bindings: Vec<PairBindingView>,
    pub config: PairConfig,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairDispatchParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Concrete task specification to delegate to the paired ACP sub-agent.
    pub task: String,
    /// Optional concise title for history/UI display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Target file paths or globs the sub-agent should focus on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_hint: Vec<String>,
    /// Acceptance criteria the sub-agent must satisfy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance: Option<String>,
    /// Explicit guardrails or out-of-scope constraints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraints: Option<String>,
    /// Optional shell command run independently by Core after the sub-agent finishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_cmd: Option<String>,
    /// Override whether to sync main-session context before this dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_context: Option<bool>,
    /// Wait for the sub-agent turn to settle (default true).
    #[serde(default = "default_true")]
    pub wait: bool,
    /// Optional timeout override in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairDispatchResult {
    pub dispatch_id: String,
    pub main_addr: String,
    pub sub_addr: String,
    /// `"done" | "dispatching" | "blocked" | "error" | "timeout"`.
    pub status: String,
    pub summary: String,
    #[serde(default)]
    pub sub_reply: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<CheckpointFileStat>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub diff_excerpt: String,
    #[serde(default)]
    pub diff_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<PairVerifyResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_ref: Option<String>,
    #[serde(default)]
    pub checkpoint_skipped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_permission: Option<PublicPermission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_question: Option<PublicQuestion>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairSteerParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    pub text: String,
    /// Interrupt current sub-agent turn immediately and steer (default true).
    #[serde(default = "default_true")]
    pub interrupt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairSteerResult {
    pub main_addr: String,
    pub sub_addr: String,
    pub delivered: bool,
    pub status: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairDiffParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Dispatch ID to inspect (defaults to latest dispatch with checkpoints).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    /// Optional relative file path filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairDiffResult {
    pub dispatch_id: String,
    pub main_addr: String,
    pub pre_ref: String,
    pub post_ref: String,
    pub files: Vec<CheckpointFileStat>,
    pub patch: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRollbackParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Dispatch ID to roll back (defaults to latest dispatch with a `pre_ref`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRollbackResult {
    pub dispatch_id: String,
    pub main_addr: String,
    pub restored_ref: String,
    pub restored_files: bool,
    pub status: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairResetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairResetResult {
    pub main_addr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killed_sub: Option<String>,
    pub status: String,
}
