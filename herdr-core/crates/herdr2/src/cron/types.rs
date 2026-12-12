//! Data model and RPC/CLI types for Herdr2 scheduled jobs (cron).

use crate::permissions::PermissionMode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Default inactivity/wall-clock execution timeout for a scheduled run (10 minutes).
pub const DEFAULT_CRON_TIMEOUT_SECS: u64 = 600;
/// Maximum number of terminal run records retained in `runs.json`.
pub const MAX_RUN_HISTORY: usize = 1000;
/// Maximum bytes of previous output injected via `continuity` or `context_from`.
pub const MAX_CONTEXT_INJECT_BYTES: usize = 16 * 1024;
/// Maximum characters stored inline in `output_preview`.
pub const OUTPUT_PREVIEW_CHARS: usize = 400;

/// Which execution plane a scheduled task drives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CronAgentKind {
    /// Headless structured ACP agent (`a*`).
    #[default]
    Acp,
    /// Interactive PTY CLI agent or shell command (`t*`).
    Cli,
}

impl CronAgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Acp => "acp",
            Self::Cli => "cli",
        }
    }
}

/// Lifecycle state of a scheduled job.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CronJobState {
    #[default]
    Scheduled,
    Paused,
    Completed,
    Error,
}

impl CronJobState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Error => "error",
        }
    }
}

/// Terminal or active status of one scheduled execution attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CronRunStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
    Timeout,
    Missed,
}

impl CronRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::Missed => "missed",
        }
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

/// How an execution attempt was initiated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CronTrigger {
    Scheduled,
    Manual,
    CatchUp,
}

impl CronTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Manual => "manual",
            Self::CatchUp => "catch_up",
        }
    }
}

/// Schedule kind stored inside a `CronSchedule`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CronScheduleKind {
    Once,
    Interval,
    Cron,
    Manual,
}

/// Execution target mode when manually triggering a task from an Agent or UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CronExecutionMode {
    /// Execute inside the current Agent session/context (default when invoked from an Agent).
    #[default]
    Current,
    /// Spawn a fresh Agent session according to the task's own configuration.
    New,
}

impl CronExecutionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::New => "new",
        }
    }
}

/// Parsed schedule specification persisted on a job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CronSchedule {
    /// Schedule category: `once`, `interval`, `cron`, or `manual`.
    pub kind: CronScheduleKind,
    /// Human-readable original or canonical schedule label.
    pub display: String,
    /// Canonical 5-field cron expression (when `kind == "cron"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<String>,
    /// Interval period in seconds (when `kind == "interval"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_secs: Option<u64>,
    /// One-shot fire epoch time in milliseconds (when `kind == "once"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_at_ms: Option<u64>,
    /// Formatted ISO-8601 one-shot timestamp (when `kind == "once"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_at: Option<String>,
}

impl CronSchedule {
    pub fn is_recurring(&self) -> bool {
        matches!(self.kind, CronScheduleKind::Interval | CronScheduleKind::Cron)
    }

    pub fn is_manual(&self) -> bool {
        self.kind == CronScheduleKind::Manual
    }
}

/// Persistent task definition + scheduler state.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronJob {
    /// Stable short job identifier (e.g. `c1a2b3d4`).
    pub id: String,
    /// Unique monotonic numeric task number (e.g. `1`, `2`, `3`, addressed as `#1` or `1`).
    #[serde(default)]
    pub seq: u32,
    /// Human-friendly task name.
    pub name: String,
    /// Parsed schedule definition.
    pub schedule: CronSchedule,
    /// Optional timezone (`local`, `UTC`, `+08:00`, or IANA name like `Asia/Shanghai`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Optional repeat limit (absent = run forever for recurring jobs, 1 for one-shots).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_times: Option<u32>,
    /// Completed scheduled runs counted toward `repeat_times`.
    #[serde(default)]
    pub repeat_completed: u32,
    /// Per-job catch-up grace window override in minutes (`0` = never catch up).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_minutes: Option<u32>,
    /// Whether overdue recurring runs past the grace window catch up once (`true`) or skip (`false`).
    #[serde(default = "default_true")]
    pub catch_up: bool,

    /// Target execution plane: `acp` (headless ACP agent) or `cli` (PTY CLI agent).
    #[serde(default)]
    pub kind: CronAgentKind,
    /// Built-in agent preset (e.g. `claude`, `codex`, `agy`, `hermes`, `zcode`) or template name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Explicit command argv overriding preset defaults.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argv: Vec<String>,
    /// Shell command line for `cli` jobs when neither `agent` nor `argv` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    /// Task prompt sent to the scheduled agent on each run.
    #[serde(default)]
    pub prompt: String,
    /// Working directory for the scheduled agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning effort override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Optional ACP session mode override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Optional ACP permission policy (defaults to `approve-all` for unattended cron runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionMode>,
    /// Optional ACP system prompt override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Disable built-in `herdr2` MCP injection on ACP runs.
    #[serde(default)]
    pub no_mcp: bool,
    /// Extra environment variables passed to the scheduled agent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Extra labels applied to spawned agents/terminals.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,

    /// Existing live agent (`a*`) or terminal (`t*`) / name to dispatch into instead of spawning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Keep freshly spawned session alive after run finishes instead of auto-cleaning it up.
    #[serde(default)]
    pub keep_session: bool,
    /// Maintain and reuse a dedicated warm session across runs (auto-respawns if exited).
    #[serde(default)]
    pub reuse_session: bool,
    /// Inject this job's previous run output into the next run's prompt.
    #[serde(default)]
    pub continuity: bool,
    /// Inject the latest output from other job IDs/names into this job's prompt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_from: Vec<String>,
    /// Per-run execution timeout in seconds (`0` = unlimited; omitted = 600s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Optional Herdr2 IM bot account ID (e.g. `feishu` or `auto`) for automatic post-run notification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_im_account: Option<String>,
    /// Optional IM peer/chat ID (e.g. Feishu `oc_...` or `ou_...`) for automatic post-run notification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_im_peer: Option<String>,
    /// Post-run IM notification trigger policy: `always` (default when IM target is set), `failure`, or `off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_im_on: Option<String>,

    /// Authoritative runnable switch.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Operator-facing job state (`scheduled`, `paused`, `completed`, `error`).
    #[serde(default)]
    pub state: CronJobState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_reason: Option<String>,

    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_status: Option<CronRunStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_output_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_output_preview: Option<String>,
    /// Address of the dedicated warm session when `reuse_session` is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_target: Option<String>,

    /// Live runtime indicator: whether an execution attempt is currently in flight.
    #[serde(default)]
    pub running: bool,
    /// Live runtime indicator: active run ID while in flight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_run_id: Option<String>,
    /// Live runtime indicator: active agent (`a*`) or terminal (`t*`) while in flight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_target: Option<String>,
    /// Execution device/machine that owns and schedules this task (`None` = local machine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

impl CronJob {
    /// True when the scheduler is allowed to dispatch this job.
    pub fn is_runnable(&self) -> bool {
        self.enabled && self.state == CronJobState::Scheduled && self.paused_at_ms.is_none()
    }

    pub fn effective_timeout_secs(&self) -> Option<u64> {
        match self.timeout_secs {
            Some(0) => None,
            Some(s) => Some(s),
            None => Some(DEFAULT_CRON_TIMEOUT_SECS),
        }
    }
}

/// Durable audit record of one scheduled or manual run attempt.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronRunRecord {
    pub run_id: String,
    pub job_id: String,
    /// Numeric task number snapshot at run time (e.g. `1` for `#1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_seq: Option<u32>,
    pub job_name: String,
    pub trigger: CronTrigger,
    pub status: CronRunStatus,
    pub kind: CronAgentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_at_ms: Option<u64>,
    pub started_at_ms: u64,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_preview: Option<String>,
    /// Epoch milliseconds when this run was moved to the recycle bin (absent = active history).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed_at_ms: Option<u64>,
    /// Formatted ISO-8601 timestamp when this run was moved to the recycle bin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed_at: Option<String>,
    /// Whether post-run IM notification succeeded (`Some(true)`), failed (`Some(false)`), or was not configured (`None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub im_notified: Option<bool>,
    /// Error detail if post-run IM notification failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub im_notify_error: Option<String>,
    /// Execution device/machine where this run executed (`None` = local machine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

impl CronRunRecord {
    pub fn is_trashed(&self) -> bool {
        self.trashed_at_ms.is_some()
    }
}

fn default_true() -> bool {
    true
}

// --- RPC Parameters & Results ------------------------------------------------

/// Per-device scheduler summary returned when `cron.list` aggregates across machines.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronMachineStatus {
    /// Machine name (`None` for the local device).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub online: bool,
    pub scheduler_running: bool,
    pub job_count: usize,
    pub running_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronListParams {
    /// Include paused, completed, and errored jobs.
    #[serde(default)]
    pub all: bool,
    /// Only list tasks on this machine without aggregating connected remote machines.
    #[serde(default)]
    pub here_only: bool,
    /// Target remote machine (`h2 machine ls`, or `"local"` for this machine only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronListResult {
    pub jobs: Vec<CronJob>,
    pub running_count: usize,
    pub scheduler_running: bool,
    /// Per-device scheduler status summary when listing across multiple devices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<CronMachineStatus>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronGetParams {
    /// Job ID, unique ID prefix, or exact job name.
    pub job: String,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronCreateParams {
    /// Schedule expression: `'5m'`, `'every 2h'`, `'in 30m'`, `'every monday 9am'`, `'0 9 * * *'`, or ISO-8601 timestamp.
    pub schedule: String,
    /// Prompt or task instruction delivered to the scheduled agent.
    #[serde(default)]
    pub prompt: String,
    /// Optional human-friendly job name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Target execution plane: `acp` (default, headless ACP agent) or `cli` (PTY CLI agent).
    #[serde(default)]
    pub kind: CronAgentKind,
    /// Built-in agent preset (e.g. `claude`, `codex`, `agy`, `hermes`, `zcode`) or template name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Explicit command argv overriding preset defaults.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argv: Vec<String>,
    /// Shell command line for `cli` jobs when neither `agent` nor `argv` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    /// Working directory for the scheduled run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning effort override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Optional ACP session mode override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Optional ACP permission policy (`approve-all` by default for unattended cron runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionMode>,
    /// Optional ACP system prompt override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Disable built-in `herdr2` MCP injection on ACP runs.
    #[serde(default)]
    pub no_mcp: bool,
    /// Extra environment variables (`KEY=VAL`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Extra labels (`key=value`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// Dispatch into an existing live agent (`a*`) or terminal (`t*`) / name instead of spawning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Keep freshly spawned session alive after the run finishes.
    #[serde(default)]
    pub keep_session: bool,
    /// Reuse a dedicated warm session across runs (auto-respawns if exited).
    #[serde(default)]
    pub reuse_session: bool,
    /// Inject this job's previous run output into the next prompt.
    #[serde(default)]
    pub continuity: bool,
    /// Inject the latest output from other job IDs or names into this job's prompt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_from: Vec<String>,
    /// Optional repeat limit (omit for unlimited recurring runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<u32>,
    /// Optional timezone (`local`, `UTC`, `+08:00`, or IANA name like `Asia/Shanghai`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Catch-up grace window override in minutes (`0` = never catch up; max 1440).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_minutes: Option<u32>,
    /// Whether overdue recurring runs past grace catch up once (`true`) or skip (`false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_up: Option<bool>,
    /// Per-run execution timeout in seconds (`0` = unlimited; default 600).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Optional Herdr2 IM bot account ID (e.g. `feishu` or `auto`) for automatic post-run notification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_im_account: Option<String>,
    /// Optional IM peer/chat ID (e.g. Feishu `oc_...` or `ou_...`) for automatic post-run notification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_im_peer: Option<String>,
    /// Post-run IM notification trigger policy: `always`, `failure`, or `off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_im_on: Option<String>,
    /// Create in paused state without arming `next_run_at`.
    #[serde(default)]
    pub paused: bool,
    /// Optional audit reason when creating with `paused: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_reason: Option<String>,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronEditParams {
    /// Job ID, unique ID prefix, or exact job name.
    pub job: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<CronAgentKind>,
    /// Set agent preset (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Replace command argv (pass empty list with `clear_argv` or non-empty list to override).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
    /// Set CLI shell line (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    /// Set working directory (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Set model override (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Set reasoning effort override (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Set ACP session mode (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionMode>,
    /// Set ACP system prompt (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_mcp: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<BTreeMap<String, String>>,
    /// Set persistent target address (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_session: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reuse_session: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuity: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_from: Option<Vec<String>>,
    /// Set repeat count (`0` clears the limit back to unlimited).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<u32>,
    /// Set timezone (pass empty string `""` to clear back to local).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Set grace window override in minutes (pass negative value via JSON or omit; `0` = never catch up).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_minutes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_up: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Set IM notification account ID (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_im_account: Option<String>,
    /// Set IM notification peer/chat ID (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_im_peer: Option<String>,
    /// Set IM notification policy: `always`, `failure`, or `off` (pass empty string `""` to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_im_on: Option<String>,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronPauseParams {
    /// Job ID, unique ID prefix, or exact job name.
    pub job: String,
    /// Optional audit reason recorded on the paused job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronResumeParams {
    /// Job ID, unique ID prefix, or exact job name.
    pub job: String,
    /// Optional ISO-8601 timestamp to re-arm the next run at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Re-arm to fire immediately on the next tick.
    #[serde(default)]
    pub run_now: bool,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronRunParams {
    /// Task number (e.g. `#1` or `1`), job ID, unique ID prefix, or exact name.
    pub job: String,
    /// Optional one-off extra prompt appended for this manual run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Execution mode: `current` (run in current Agent, default when called from an Agent) or `new` (spawn a fresh Agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<CronExecutionMode>,
    /// Optional live Agent (`a*`) or Terminal (`t*`) target to execute in when `mode` is `current`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Calling Agent (`H2_AGENT_ID`) or Terminal (`H2_TERMINAL_ID`), auto-populated by MCP/CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Wait synchronously for this manual run to finish and return the completed run record.
    #[serde(default)]
    pub wait: bool,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronRunResult {
    pub job: CronJob,
    pub run: CronRunRecord,
    /// Full captured output when `wait: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Effective execution mode used for this trigger (`current` or `new`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<CronExecutionMode>,
    /// True when the task should be executed inline by the calling Agent itself using `prompt` and `cwd`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inline: bool,
    /// Assembled task prompt (including continuity/context_from/extra note) returned for inline execution in current Agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Working directory configured on the task (returned for inline execution).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Guidance for the calling Agent when `inline: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronCancelParams {
    /// Job ID, unique ID prefix, or exact job name whose live run to stop.
    pub job: String,
    /// Optional note recorded on the cancelled run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronCancelResult {
    pub cancelled: bool,
    pub job_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronRemoveParams {
    /// Job ID, unique ID prefix, or exact job name to delete.
    pub job: String,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronRemoveResult {
    pub removed: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronRunsParams {
    /// Optional job ID, unique prefix, or name filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// Maximum rows to return (1..=500, default 20).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// List trashed runs in the recycle bin instead of active history.
    #[serde(default)]
    pub trash: bool,
    /// Only list runs on this machine without aggregating connected remote machines.
    #[serde(default)]
    pub here_only: bool,
    /// Target remote machine (`h2 machine ls`, or `"local"` for this machine only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronRunsResult {
    pub runs: Vec<CronRunRecord>,
    /// Number of trashed runs in the recycle bin for the same `job` filter (or total when unfiltered).
    #[serde(default)]
    pub trashed_count: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronRunTrashParams {
    /// Specific run ID (or unique prefix) to move to the recycle bin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Move all finished runs of this job ID, prefix, or name to the recycle bin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// Move all finished runs across all jobs to the recycle bin (when `run_id` and `job` are omitted).
    #[serde(default)]
    pub all: bool,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronRunRestoreParams {
    /// Specific trashed run ID (or unique prefix) to restore to active history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Restore all trashed runs belonging to this job ID, prefix, or name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// Restore all trashed runs across all jobs (when `run_id` and `job` are omitted).
    #[serde(default)]
    pub all: bool,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronRunPurgeParams {
    /// Specific run ID (or unique prefix) to permanently delete along with its archived output file.
    pub run_id: String,
    /// Allow permanently deleting an active (non-trashed) finished run directly without moving it to the recycle bin first.
    #[serde(default)]
    pub force: bool,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronRunsEmptyTrashParams {
    /// Optional job ID, prefix, or name filter (omit to empty the entire run recycle bin).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronRunMutationResult {
    /// Run IDs affected by this operation.
    pub run_ids: Vec<String>,
    /// Number of run records affected.
    pub count: usize,
    /// Number of archived Markdown output files removed from disk.
    #[serde(default)]
    pub deleted_files: usize,
    /// Remaining trashed runs in the recycle bin for the affected job scope (or total when global).
    pub trashed_count: usize,
    /// Agent (`a*`) or terminal (`t*`) targets closed as a result of deleting these runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed_targets: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronOutputParams {
    /// Specific run ID to inspect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Job ID/name to read the latest archived output for (when `run_id` is omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronOutputResult {
    pub run_id: String,
    pub job_id: String,
    pub job_name: String,
    pub status: CronRunStatus,
    pub path: String,
    pub content: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronStatusParams {
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronStatusResult {
    pub scheduler_running: bool,
    pub total_jobs: usize,
    pub enabled_jobs: usize,
    pub paused_jobs: usize,
    pub running_jobs: usize,
    pub max_parallel_jobs: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tick_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tick_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_job: Option<String>,
    /// Execution device/machine for this scheduler status (`None` = local machine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CronTickParams {
    /// Wait for every job dispatched by this tick to finish before returning.
    #[serde(default)]
    pub wait: bool,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CronTickResult {
    pub dispatched: Vec<String>,
    pub missed: Vec<String>,
    pub runs: Vec<CronRunRecord>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CronOptimizeScheduleParams {
    /// Raw natural-language or cron schedule description to parse and optimize.
    pub schedule: String,
    /// Optional timezone (`local`, `UTC`, `+08:00`, or IANA name like `Asia/Shanghai`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Preferred UI language (`zh-CN` / `en`); defaults to matching the input's language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Target remote machine (`h2 machine ls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CronOptimizeScheduleResult {
    /// Canonical machine-parseable schedule expression (`0 9 * * 1-5`, `every 30m`, ISO-8601, ...).
    pub schedule: String,
    /// Concise, unambiguous human-readable schedule description.
    pub optimized_description: String,
    /// Parsed structured schedule when valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parsed: Option<CronSchedule>,
    /// Next upcoming run time (ISO-8601 in job timezone) when computable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    /// Brief note explaining the optimization or parsed cadence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub used_ai: bool,
    #[serde(default)]
    pub from_cache: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}
