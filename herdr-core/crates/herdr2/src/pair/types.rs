//! Data models and RPC schemas for Pair Mode (1-to-1 Master/Sub-Agent collaboration).
//!
//! Main agents can be either interactive PTY CLI terminals (`t*`) or headless ACP
//! agents (`a*`). Paired sub-agents are headless ACP agents (`a*`) by default, or
//! background PTY CLI sessions (`t*`) when configured with `kind: "cli"`.

use crate::checkpoint::CheckpointFileStat;
use crate::permissions::{PermissionMode, PublicPermission, PublicQuestion};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairExternalPatch {
    pub repo: String,
    pub batch: usize,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub sha256: String,
    pub files: Vec<String>,
    pub patch_file: String,
    pub truncated: bool,
}

pub const DEFAULT_DISPATCH_TIMEOUT_SEC: u64 = 0;
pub const DEFAULT_IDLE_TTL_SEC: u64 = 1800;
pub const MAX_DISPATCH_HISTORY: usize = 20;
pub const MAX_DIFF_EXCERPT_BYTES: usize = 16 * 1024;
pub const MAX_SUB_REPLY_BYTES: usize = 12 * 1024;
pub const REWORK_CIRCUIT_BREAKER_LIMIT: u32 = 2;
pub const DEFAULT_REVIEWER_MAX_ROUNDS: u32 = 2;
pub const MIN_REVIEWER_MAX_ROUNDS: u32 = 1;
pub const MAX_REVIEWER_MAX_ROUNDS: u32 = 5;

fn default_true() -> bool {
    true
}

fn default_one() -> u64 {
    1
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn default_reviewer_max_rounds() -> u32 {
    DEFAULT_REVIEWER_MAX_ROUNDS
}

/// `true` when `role` marks a Pair Mode child session (`sub`, `reviewer` or `explorer`) that must never
/// act as a Pair main agent or invoke pair orchestration recursively.
pub fn is_pair_child_role(role: Option<&str>) -> bool {
    role.is_some_and(|v| matches!(v, "sub" | "reviewer" | "explorer"))
}

/// Label-map variant of [`is_pair_child_role`] reading `labels["pair.role"]`.
pub fn is_pair_child_label(labels: &BTreeMap<String, String>) -> bool {
    is_pair_child_role(labels.get("pair.role").map(String::as_str))
}

fn default_timeout_sec() -> u64 {
    DEFAULT_DISPATCH_TIMEOUT_SEC
}

fn default_idle_ttl_sec() -> u64 {
    DEFAULT_IDLE_TTL_SEC
}

fn default_sub_permissions() -> PermissionMode {
    PermissionMode::ApproveAll
}

/// Per-dispatch or cumulative token & context window telemetry for a paired ACP sub-agent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairTokenUsage {
    /// Input/prompt tokens consumed (when reported by the ACP adapter).
    #[serde(default)]
    pub input_tokens: u64,
    /// Output/completion tokens generated (when reported by the ACP adapter).
    #[serde(default)]
    pub output_tokens: u64,
    /// Prompt/KV cache read tokens hit (when reported by the ACP adapter).
    #[serde(default)]
    pub cached_read_tokens: u64,
    /// Context window tokens currently occupied after the turn (`AcpContextUsage.used`).
    #[serde(default)]
    pub context_used: u64,
    /// Context window capacity (`AcpContextUsage.size`).
    #[serde(default)]
    pub context_size: u64,
    /// Positive context window growth (`post.used.saturating_sub(pre.used)`) in this dispatch.
    #[serde(default)]
    pub delta_context_tokens: u64,
    /// Estimated USD cost reported by the ACP adapter, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

impl PairTokenUsage {
    pub fn is_empty(&self) -> bool {
        self.input_tokens == 0
            && self.output_tokens == 0
            && self.cached_read_tokens == 0
            && self.context_used == 0
            && self.context_size == 0
            && self.delta_context_tokens == 0
            && self.cost_usd.is_none()
    }

    pub fn accumulate(&mut self, turn: &Self) {
        self.input_tokens = self.input_tokens.saturating_add(turn.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(turn.output_tokens);
        self.cached_read_tokens = self.cached_read_tokens.saturating_add(turn.cached_read_tokens);
        self.delta_context_tokens = self.delta_context_tokens.saturating_add(turn.delta_context_tokens);
        if turn.context_used > 0 || turn.context_size > 0 {
            self.context_used = turn.context_used;
            self.context_size = turn.context_size;
        }
        if let Some(c) = turn.cost_usd
            && c.is_finite()
            && c > 0.0
        {
            *self.cost_usd.get_or_insert(0.0) += c;
        }
    }
}

/// Execution plane of a paired sub-agent: background PTY CLI (`t*`, default) or legacy headless ACP (`a*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PairSubKind {
    /// Legacy headless ACP agent session (`a*`); `agent` names an ACP preset or command spec.
    Acp,
    /// Background PTY CLI session (`t*`); `agent` may stay empty and `argv` carries the command line.
    #[default]
    Cli,
}

impl PairSubKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Acp => "acp",
            Self::Cli => "cli",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PairReviewerAccess {
    /// Read-only instructions and local post-turn checks.
    #[default]
    Prompt,
    /// ACP read permission requests only, read-only Linux mounts for the checkout and owner.
    Restricted,
}

/// Independent reviewer with an explicit access policy.
/// The reviewer audits each completed dispatch (requirement completeness, logic/concurrency/
/// edge-case bugs, caller contract regressions).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairReviewerSpec {
    #[serde(default)]
    pub access: PairReviewerAccess,
    /// Master switch: `false` disables the reviewer entirely (no spec is persisted then).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// CLI reviewer preset or command spec (may stay empty when `kind` is `cli` and `argv` carries it).
    #[serde(default)]
    pub agent: String,
    /// Reviewer execution plane (`cli` background PTY `t*` default, or legacy `acp` headless `a*`).
    #[serde(default)]
    pub kind: PairSubKind,
    /// Custom CLI command/arguments used when reviewer `kind` is `cli`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
    /// Max review rounds per subtask (`1..=5`, default 2) before handing fixes to the main agent.
    #[serde(default = "default_reviewer_max_rounds")]
    pub max_rounds: u32,
}

impl PairReviewerSpec {
    pub fn with_agent(agent: impl Into<String>) -> Self {
        Self {
            enabled: true,
            access: PairReviewerAccess::Prompt,
            agent: agent.into(),
            kind: PairSubKind::Cli,
            argv: Vec::new(),
            model: None,
            effort: None,
            fast: None,
            max_rounds: DEFAULT_REVIEWER_MAX_ROUNDS,
        }
    }

    /// Clamps `max_rounds` into `MIN_REVIEWER_MAX_ROUNDS..=MAX_REVIEWER_MAX_ROUNDS`.
    pub fn clamp_rounds(&mut self) {
        self.max_rounds = self.max_rounds.clamp(MIN_REVIEWER_MAX_ROUNDS, MAX_REVIEWER_MAX_ROUNDS);
    }
}

/// Configuration for a paired sub-agent (background PTY CLI by default; legacy ACP specs still parse).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairSubSpec {
    /// CLI agent preset (`codex`, `claude`, `agy`, `qwen`, `opencode`, ...) or command spec.
    /// May be empty when `kind` is `cli` and `argv` carries the CLI command line.
    pub agent: String,
    /// Sub-agent execution plane (`cli` = background PTY `t*` by default; legacy `acp` = headless ACP `a*`).
    #[serde(default)]
    pub kind: PairSubKind,
    /// Custom CLI command/arguments used when `kind` is `cli` (empty for ACP sub-agents).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argv: Vec<String>,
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
    /// Legacy checkpoint setting. New dispatches always isolate Git writes.
    #[serde(default = "default_true")]
    pub auto_checkpoint: bool,
    /// Automatically distill recent main-session context into the sub-agent on first dispatch (default true).
    #[serde(default = "default_true")]
    pub auto_sync_context: bool,
    /// Optional hard wall-clock timeout in seconds per dispatch (`0` = no hard time cap, waits as long as sub-agent is alive and working; default 0).
    #[serde(default = "default_timeout_sec")]
    pub dispatch_timeout_sec: u64,
    /// Idle TTL in seconds after which an unused paired sub-agent process hibernates (`0` disables hibernation; default 1800).
    #[serde(default = "default_idle_ttl_sec")]
    pub idle_ttl_sec: u64,
    /// Optional system prompt appended to the sub-agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Optional independent read-only reviewer agent audited after each dispatch (default off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<PairReviewerSpec>,
}

impl PairSubSpec {
    pub fn with_agent(agent: impl Into<String>) -> Self {
        Self {
            agent: agent.into(),
            kind: PairSubKind::Cli,
            argv: Vec::new(),
            model: None,
            effort: None,
            fast: None,
            permissions: default_sub_permissions(),
            sandbox: true,
            auto_checkpoint: true,
            auto_sync_context: true,
            dispatch_timeout_sec: DEFAULT_DISPATCH_TIMEOUT_SEC,
            idle_ttl_sec: DEFAULT_IDLE_TTL_SEC,
            system_prompt: None,
            reviewer: None,
        }
    }

    /// The active reviewer spec, or `None` when no reviewer is configured/enabled.
    pub fn active_reviewer(&self) -> Option<&PairReviewerSpec> {
        self.reviewer.as_ref().filter(|r| r.enabled)
    }
}

/// Per-dispatch independent-review policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PairReviewMode {
    /// Review runs after worker completion when local files changed (default).
    #[default]
    Auto,
    /// Always run review, even with no local file changes (e.g. remote/external workspace edits).
    Force,
    /// Skip review for this dispatch (low-risk mechanical slices).
    Skip,
}

impl PairReviewMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Force => "force",
            Self::Skip => "skip",
        }
    }
}

/// Execution mode for read-only Pair exploration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PairExploreMode {
    /// Reuse the bound CLI or ACP worker, its context and isolated checkout (default).
    #[default]
    Worker,
    /// Start a fresh restricted read-only ACP process (Linux bwrap + sandbox required).
    Restricted,
}

impl PairExploreMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Restricted => "restricted",
        }
    }
}

/// Policy enforced when a bound main agent directly edits files inside the paired repository
/// without an active takeover or explicit turn bypass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum PairGuardMode {
    /// Block the first direct local edit to the bound repo per turn so the main agent delegates
    /// instead; a second attempt or explicit `h2 pair bypass` allows the turn to proceed (default).
    #[default]
    ConfirmOnce,
    /// Always block direct local edits to the bound repo until `h2 pair bypass` or `h2 pair takeover`.
    Strict,
    /// Never block; inject a non-blocking delegation reminder on direct local edits.
    Nudge,
}

impl PairGuardMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ConfirmOnce => "confirm_once",
            Self::Strict => "strict",
            Self::Nudge => "nudge",
        }
    }

    pub fn is_default(&self) -> bool {
        matches!(self, Self::ConfirmOnce)
    }
}

/// Deterministic pre-dispatch split guard policy for oversized dispatches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum PairSplitGuardMode {
    /// Never assess or block oversized dispatches.
    Off,
    /// Attach an advisory to large/oversized dispatches without blocking.
    Warn,
    /// Block oversized fresh dispatches once unless sliced or explicitly allowed (default).
    #[default]
    ConfirmOnce,
}

impl PairSplitGuardMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Warn => "warn",
            Self::ConfirmOnce => "confirm_once",
        }
    }

    pub fn is_default(&self) -> bool {
        matches!(self, Self::ConfirmOnce)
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
    /// Delegation guardrail policy for direct local edits inside the paired repo.
    #[serde(default, skip_serializing_if = "PairGuardMode::is_default")]
    pub guard_mode: PairGuardMode,
    /// Pre-dispatch split guard policy for oversized dispatches.
    #[serde(default, skip_serializing_if = "PairSplitGuardMode::is_default")]
    pub split_guard_mode: PairSplitGuardMode,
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
    /// The binding is eagerly preparing its isolated checkout or starting its worker.
    Starting,
    /// The worker is live but needs the user to resolve an interactive startup prompt
    /// (for example a CLI folder-trust, login, or permission confirmation).
    AwaitingUser,
    Dispatching,
    Reviewing,
    Blocked,
    Error,
}

impl PairStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Starting => "starting",
            Self::AwaitingUser => "awaiting_user",
            Self::Dispatching => "dispatching",
            Self::Reviewing => "reviewing",
            Self::Blocked => "blocked",
            Self::Error => "error",
        }
    }
}

/// One concrete issue reported by the independent reviewer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairReviewFinding {
    /// `"blocker" | "major" | "minor"`.
    pub severity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub message: String,
}

/// Result of one independent reviewer turn auditing a completed dispatch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairReviewResult {
    pub reviewer_addr: String,
    /// `"approved" | "changes_requested" | "error"`.
    pub verdict: String,
    /// Review round on the active subtask (`1..=max_rounds`).
    pub round: u32,
    pub max_rounds: u32,
    /// `true` when `max_rounds` was reached with unresolved findings: main fixes directly, no further dispatch/review.
    #[serde(default)]
    pub handoff_to_main: bool,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<PairReviewFinding>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub raw_reply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<PairTokenUsage>,
    pub duration_ms: u64,
}

/// Self-report supplied by the worker. Core does not run the checks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairWorkerCheck {
    pub status: PairCheckStatus,
    #[serde(default)]
    pub summary: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PairCheckStatus {
    Passed,
    Failed,
    Skipped,
}

/// Read-only compatibility with historical Core verification results.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairVerifyResult {
    /// Candidate commit or unchanged task base selected for this check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_commit: Option<String>,
    /// passed, failed, timeout, zero_tests, workspace_changed or environment_error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Non-cache edits made by the command in the disposable checkout.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<String>,
    pub cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub ok: bool,
    pub output: String,
    #[serde(default)]
    pub truncated: bool,
    pub duration_ms: u64,
    /// `true` when Core sent one automatic self-fix prompt and re-ran verification after it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_retried: bool,
    /// Older Core versions could skip a duplicate worker check.
    #[serde(default, skip_serializing_if = "is_false")]
    pub skipped_duplicate: bool,
    /// Optional AI-distilled 1-2 sentence root cause of a failed verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

/// Coverage is scoped to a dispatch, or to the enclosing ACP main turn.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct PairMeter {
    pub delivery: Option<String>,
    pub main_turn: Option<u64>,
    pub main_started_ms: Option<u64>,
    pub main_turn_ms: Option<u64>,
    /// Time spent preparing the checkout before the dispatch clock starts.
    pub checkout_ms: Option<u64>,
    /// Time between delivery and a Main decision, including any time away.
    pub decision_latency_ms: Option<u64>,
    pub worker_wait_ms: Option<u64>,
    pub main_turn_closed: bool,
    pub main_context_before: Option<u64>,
    pub main_usage: Option<PairTokenUsage>,
    pub core_ai_calls: u64,
    pub core_ai_ms: u64,
    pub core_ai_usage: Option<PairTokenUsage>,
}

/// Evidence archived when the task branch moves to a different candidate.
/// Never use this to approve the current tip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairPriorEvidence {
    pub commit: String,
    pub base_commit: String,
    pub recovery_ref: String,
    pub worker_check: Option<PairWorkerCheck>,
    pub verify: Option<PairVerifyResult>,
    pub review: Option<PairReviewResult>,
    pub review_skipped_reason: Option<String>,
    pub receipt_state: Option<String>,
    pub submitted_receipt: Option<PairSubmittedReceipt>,
    pub inspection: Option<PairReadReceipt>,
}

/// First-class slice metadata for a multi-slice plan (`1/3`, label, overall plan excerpt).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairSliceSpec {
    /// 1-based slice index.
    pub index: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, alias = "plan_summary", skip_serializing_if = "Option::is_none")]
    pub plan_summary: Option<String>,
}

/// Historical record of one delegated task execution.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairDispatchRecord {
    /// Explicit continuation after a decision pause, excluded from duplicate/rework counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<super::dialogue::Pause>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<super::mailbox::PairMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prior_evidence: Vec<PairPriorEvidence>,
    /// Delivery mode this task runs under: `commits` (task-branch) or `snapshots` (legacy).
    /// Persisted per task so rework, takeover and rollback keep the task's semantics even if
    /// the repository config changes mid-task; absent on records from older cores (snapshots).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    /// Separate worker submission. Acknowledgement does not approve or publish a candidate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_receipt: Option<PairSubmittedReceipt>,
    /// Deliver the asynchronous result once, only to this binding generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub async_notice_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter: Option<PairMeter>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub taken_over: bool,
    /// Only a reading bookmark. No approval or change to task state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspection: Option<PairReadReceipt>,
    /// Immutable tree at worker handoff for a rework round, retained by preRef.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_base: Option<String>,
    /// Main verified this round directly after taking ownership.
    #[serde(default, skip_serializing_if = "is_false")]
    pub by_main: bool,
    /// Optional verification expectations or check hints passed to the worker prompt (never executed by Core).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_cmd: Option<String>,
    /// Optional provider verification requirement persisted across rework, rebase, resume and merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<super::verification::PairVerificationSpec>,
    /// Provider-verified evidence evaluated separately from worker self-reports (`workerCheck`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_result: Option<super::verification::PairVerificationOutcome>,
    pub id: String,
    /// First dispatch of the current task. Stable across rework, absent on older cores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub task_title: String,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_of_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice: Option<PairSliceSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_advisory: Option<super::sizing::PairSplitAdvisory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_metrics: Option<super::sizing::PairDeliverySizeMetrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<CheckpointFileStat>,
    /// Local temporary unified patch. For an isolated Git candidate this covers all retained changes against the task base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_file: Option<String>,
    /// `true` when the saved `.patch` file exceeded the 2 MiB safety cap and was truncated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub patch_truncated: bool,
    /// SHA-256 of the sub-authored `.patch` content bound at dispatch finalize; rollback refuses
    /// to reverse a patch whose on-disk content no longer matches this hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_hash: Option<String>,
    /// Remote or external repository roots touched by this dispatch (from `<pair-result>` or Core AI fallback).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_repos: Vec<String>,
    /// Remote or external file paths touched outside the local `<cwd>` Git repository.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_files: Vec<String>,
    /// Separate, hash-bound review material. Never integrated into the local candidate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_patches: Vec<PairExternalPatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_issues: Vec<String>,
    /// Files modified outside the caller's `files_hint` scope, if `files_hint` was non-empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unhinted_files: Vec<String>,
    /// Collateral files (outside `files_hint`) reverted by Core before candidate publication.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reverted_unhinted_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<PairVerifyResult>,
    /// Worker-reported checks. Missing means the worker supplied no structured report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_check: Option<PairWorkerCheck>,
    /// Structured completion-receipt state for this dispatch: `received`, `missing`, `stale`
    /// (named another dispatch), `echo` (the prompt's own template) or `invalid` (malformed or
    /// conflicting). `not_submitted` means setup stopped before the prompt was sent.
    /// Legacy records without it derive from `workerCheck` presence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_state: Option<String>,
    /// Independent reviewer audit attached when a reviewer is bound and the dispatch was eligible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<PairReviewResult>,
    /// Why the independent reviewer did not run (skipped by `review_mode` / no local file changes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_skipped_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<PairTokenUsage>,
    /// Daemon-owned isolated worktree this dispatch executed in (v2 isolation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// Pinned candidate commit snapshot of the full isolated tree (v2 isolation). Present from
    /// first successful pin until the dispatch concludes (`merged` / `rejected` / `rolled_back`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<crate::worktree::Candidate>,
    /// Landing registration once the candidate reached the owner branch (auto ff or manual).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed: Option<crate::worktree::LandedRecord>,
    /// `"dispatching" | "done" | "pending" | "workspace_changed" | "merged" | "rejected" | "verify_failed" | "changes_requested" | "blocked" | "error" | "timeout" | "rolled_back"`.
    pub status: String,
    pub summary: String,
    pub created_ms: u64,
    pub elapsed_ms: u64,
}

/// Exclusive owner of the retained checkout until integration or discard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairTakeover {
    pub task_id: String,
    pub dispatch_id: String,
    pub recovery_ref: Option<String>,
    pub verify_cmd: Option<String>,
    pub findings: Vec<PairReviewFinding>,
}

/// Binding-wide exploration accounting. Never retain questions, findings or diagnostics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairExploreSample {
    pub mode: PairExploreMode,
    pub ok: bool,
    pub elapsed_ms: u64,
    pub usage: Option<PairTokenUsage>,
}

/// Persisted 1-to-1 binding between a main agent (`t*` or `a*`) and its paired sub-agent
/// (headless ACP `a*` by default, or background PTY CLI `t*`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairBinding {
    /// Internal evidence for this launch. Only the derived view goes to clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub(crate) notice: Option<PairNoticeState>,
    /// Digest of the worker-only receipt credential. The raw credential stays in the child environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_verifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover: Option<PairTakeover>,
    pub main_addr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_addr: Option<String>,
    /// Session identity harvested before a reboot or idle hibernation removes the sub-agent.
    /// Internal to `state.json`; public pair views omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub sub_resume: Option<super::resume::PairSubResume>,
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
    /// Actionable startup guidance while `status` is `starting` or `awaiting_user`
    /// (for example a visible CLI trust/login prompt that the user must resolve).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_message: Option<String>,
    /// Consecutive non-passing dispatches (`verify_failed` / `timeout` / `error`) for the 2-round rework circuit-breaker.
    #[serde(default)]
    pub consecutive_failures: u32,
    /// Total completed dispatches executed under this binding.
    #[serde(default)]
    pub total_dispatches: u64,
    /// Live reviewer session address (`a*`/`t*`), spawned lazily on first review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_addr: Option<String>,
    /// Completed non-passing review rounds on the active subtask (`0` when clean).
    #[serde(default)]
    pub review_round: u32,
    /// Cumulative base ref (`pre_ref` of review round 1) for the active subtask's review cycle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_base_ref: Option<String>,
    /// Main-session turn of the most recent reviewer turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_review_main_turn: Option<u64>,
    /// Main-session turn in which review hit `max_rounds` and handed fixes to main (blocks re-dispatch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_handoff_turn: Option<u64>,
    /// Cumulative reviewer token/context telemetry across reviews in this binding.
    #[serde(default, skip_serializing_if = "PairTokenUsage::is_empty")]
    pub reviewer_total_usage: PairTokenUsage,
    /// Epoch milliseconds of the most recent reviewer activity (for idle TTL hibernation).
    #[serde(default)]
    pub reviewer_last_active_ms: u64,
    /// Cumulative token/context telemetry across dispatches in this binding.
    #[serde(default, skip_serializing_if = "PairTokenUsage::is_empty")]
    pub total_usage: PairTokenUsage,
    /// Epoch milliseconds of the most recent sub-agent activity (for idle TTL hibernation).
    #[serde(default)]
    pub last_active_ms: u64,
    /// Pending rollback notices to prepend on the next dispatch so a warm sub-agent refreshes its memory of reverted files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_rollback_notices: Vec<String>,
    /// Daemon-owned isolated worktree the active subtask executes in (v2 isolation). The
    /// sub-agent spawns with this cwd while `cwd` above stays the owner checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_worktree: Option<String>,
    /// Immutable base commit `active_worktree` was detached at (pin base for the subtask).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_worktree_base: Option<String>,
    /// Target branch recorded at worktree creation; repairs keep it even if the owner later
    /// checks out a different branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_worktree_branch: Option<String>,
    /// Owner sub-directory (repo-relative) mirrored into the worktree for the sub-agent cwd.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_worktree_subdir: Option<String>,
    /// Active multi-repository aggregate task checkout manifest for non-Git multi-repo
    /// workspaces. Omitted for single-repository, provider and legacy snapshot bindings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multi_repo_manifest: Option<crate::worktree::multi_repo::task::MultiRepoTaskCheckoutManifest>,
    /// cwd the live sub-agent process was spawned in (warm reuse must match the active worktree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_cwd: Option<String>,
    pub bound_ms: u64,
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<PairDispatchRecord>,
    /// Bounded per-task requirement records (§5.2) keyed by `taskId`: original goal, acceptance,
    /// constraints, steer revisions with delivery/acknowledgement state and observable progress
    /// marks. Survives rework rounds and daemon restarts with `state.json`; absent on legacy
    /// bindings. Text is bounded and filtered for common secret patterns.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tasks: BTreeMap<String, super::task_record::PairTaskRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub explorations: Vec<PairExploreSample>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub explorations_trimmed: bool,
}

/// Persisted state file `<state>/pair/state.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairStateFile {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) retired_worktrees: BTreeMap<String, super::retention::RetiredCheckout>,
    #[serde(default)]
    pub bindings: BTreeMap<String, PairBinding>,
    /// Main addresses that previously received Pair context and were unbound, awaiting a one-shot unbind notice.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub pending_unbind_notices: BTreeSet<String>,
}

/// Current task identity and allowed operations, computed on the target Core.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairTaskView {
    pub task_id: String,
    pub dispatch_id: String,
    pub phase: String,
    pub round: usize,
    pub next_actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_cwd: Option<String>,
}

/// Observed sub-agent model identity with its provenance. The requested override stays in
/// `spec.model`; this is only what the worker itself reliably reports — never guessed from
/// ordinary output, transcript text or billing fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairModelView {
    pub model: String,
    /// `"acp_config"` (protocol-advertised current model) or `"cli_status_bar"` (explicit
    /// `Model: … | …` CLI status bar). ACP sub-agents never read a PTY screen.
    pub source: String,
}

/// Live enriched view returned by `pair.get` / `pair.list` / `pair.bind`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairBindingView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mailbox: Option<super::dialogue::MailboxView>,
    /// Last 32 observed notice lifecycles. Omitted from compact status.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub awareness_samples: Vec<PairNoticeSample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awareness: Option<PairAwareness>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_task: Option<PairTaskView>,
    #[serde(flatten)]
    pub binding: PairBinding,
    pub main_live: bool,
    pub sub_live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_state: Option<String>,
    /// Observed worker model with provenance (`None` = unknown, never guessed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_model: Option<PairModelView>,
    /// Undelivered automatic binding reminder: `"armed"` (mid-turn hook window open) or
    /// `"queued"` (ACP notice prompt waiting). A delivered reminder is `None` — which does
    /// NOT imply a dispatch happened (check `activeDispatchId` / `totalDispatches`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind_notice: Option<String>,
    /// Latest 1-line real-time activity summary extracted from the live sub-agent's TUI screen or ACP transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_activity: Option<String>,
    /// Live context window occupancy (tokens) observed on the active sub-agent session.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub sub_context_used: u64,
    /// Live context window capacity (tokens) observed on the active sub-agent session.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub sub_context_size: u64,
    #[serde(default)]
    pub reviewer_live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_state: Option<String>,
    /// Latest 1-line real-time activity summary extracted from the live reviewer's TUI screen or ACP transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_activity: Option<String>,
    /// Live context window occupancy (tokens) observed on the active reviewer session.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub reviewer_context_used: u64,
    /// Live context window capacity (tokens) observed on the active reviewer session.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub reviewer_context_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_permission: Option<PublicPermission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_question: Option<PublicQuestion>,
    /// Currently active per-main lock holder (e.g. `"explore"`, `"dispatch"`), when busy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_op: Option<String>,
    /// Current phase of `busy_op` (e.g. `"prepare_checkout"`, `"snapshot_before"`, `"running_worker"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_phase: Option<String>,
    /// Elapsed milliseconds since `busy_op` started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_elapsed_ms: Option<u64>,
}

#[path = "rpc_types.rs"]
mod rpc_types;
pub use rpc_types::*;

// Defined in the rebase engine module; re-exported here so the RPC method table (and the
// generated schema) names them under `pair::types`.
pub use super::rebase::{PairRebaseParams, PairRebaseResult};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_sub_spec_defaults_to_cli_and_zero_timeout() {
        let spec: PairSubSpec = serde_json::from_str(r#"{"agent":"codex"}"#).unwrap();
        assert_eq!(spec.kind, PairSubKind::Cli);
        assert_eq!(spec.dispatch_timeout_sec, DEFAULT_DISPATCH_TIMEOUT_SEC);
        assert!(spec.auto_checkpoint);
        assert!(spec.sandbox);
        assert!(spec.reviewer.is_none(), "reviewer must be off by default");
        assert!(spec.active_reviewer().is_none());
    }

    #[test]
    fn reviewer_spec_defaults_clamps_and_child_roles() {
        let spec: PairSubSpec =
            serde_json::from_str(r#"{"agent":"codex","reviewer":{"agent":"claude","maxRounds":9}}"#).unwrap();
        let mut rev = spec.reviewer.unwrap();
        assert!(rev.enabled);
        assert_eq!(rev.max_rounds, 9);
        rev.clamp_rounds();
        assert_eq!(rev.max_rounds, MAX_REVIEWER_MAX_ROUNDS);
        let mut rev1 = rev.clone();
        rev1.max_rounds = 0;
        rev1.clamp_rounds();
        assert_eq!(rev1.max_rounds, MIN_REVIEWER_MAX_ROUNDS);

        let roundtrip: PairSubSpec =
            serde_json::from_str(r#"{"agent":"codex","reviewer":{"agent":"claude"}}"#).unwrap();
        assert_eq!(roundtrip.active_reviewer().unwrap().max_rounds, DEFAULT_REVIEWER_MAX_ROUNDS);
        let disabled: PairSubSpec =
            serde_json::from_str(r#"{"agent":"codex","reviewer":{"agent":"claude","enabled":false}}"#).unwrap();
        assert!(disabled.active_reviewer().is_none());

        assert!(is_pair_child_role(Some("sub")));
        assert!(is_pair_child_role(Some("reviewer")));
        assert!(!is_pair_child_role(Some("main")));
        assert!(!is_pair_child_role(None));
        let mut labels = BTreeMap::new();
        assert!(!is_pair_child_label(&labels));
        labels.insert("pair.role".to_string(), "reviewer".to_string());
        assert!(is_pair_child_label(&labels));
    }

    #[test]
    fn pair_sub_kind_cli_round_trip_and_usage_is_empty() {
        let spec: PairSubSpec =
            serde_json::from_str(r#"{"agent":"claude","kind":"cli","argv":["claude","--model","sonnet"]}"#).unwrap();
        assert_eq!(spec.kind, PairSubKind::Cli);
        assert_eq!(spec.argv.len(), 3);

        assert!(PairTokenUsage::default().is_empty());
        let usage = PairTokenUsage { context_used: 1024, ..PairTokenUsage::default() };
        assert!(!usage.is_empty());
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairNoticeState {
    #[serde(default)]
    pub samples: Vec<PairNoticeSample>,
    #[serde(default)]
    pub wait_for_prompt: bool,
    pub revision: String,
    pub delivered: Option<String>,
    pub ack: Option<PairAcknowledgement>,
}

/// An observed delivery, explicit confirmation or first worker dispatch.
/// No prompt, file path, raw process identity or inferred user intent is retained.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairNoticeSample {
    pub notice_id: String,
    pub delivered_ms: Option<u64>,
    pub acknowledged_ms: Option<u64>,
    pub first_dispatch_ms: Option<u64>,
    #[serde(default)]
    pub confirmed_before_delivery: bool,
}

/// Runtime-only delegation guardrail & anti-amnesia counters (no prompts or paths retained).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairGuardStats {
    #[serde(default)]
    pub guard_blocks: u32,
    #[serde(default)]
    pub guard_conversions: u32,
    #[serde(default)]
    pub explore_nudges: u32,
    #[serde(default)]
    pub local_edit_drift_turns: u32,
    #[serde(default)]
    pub periodic_refreshes: u32,
}

impl PairGuardStats {
    pub fn is_empty(&self) -> bool {
        self.guard_blocks == 0
            && self.guard_conversions == 0
            && self.explore_nudges == 0
            && self.local_edit_drift_turns == 0
            && self.periodic_refreshes == 0
    }
}

/// Current process only. Missing on older daemons. Independent of task status.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairAwareness {
    pub launch_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_issue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook_failure_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_ms: Option<u64>,
    pub notice_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook_ms: Option<u64>,
    /// Files modified directly in the bound repo during the most recent main turn without
    /// delegating to the worker (cleared once the worker is used or a clean turn completes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_edit_drift_files: Option<u32>,
    /// Lightweight guardrail and anti-amnesia counters for this live daemon process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_stats: Option<PairGuardStats>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairAcknowledgement {
    pub notice_id: String,
    pub acknowledged_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairAcknowledgeParams {
    pub caller: String,
    pub notice_id: String,
}
