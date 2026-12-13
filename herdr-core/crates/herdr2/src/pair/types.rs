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

pub const DEFAULT_DISPATCH_TIMEOUT_SEC: u64 = 0;
pub const DEFAULT_VERIFY_TIMEOUT_SEC: u64 = 200;
pub const DEFAULT_IDLE_TTL_SEC: u64 = 1800;
pub const MAX_DISPATCH_HISTORY: usize = 20;
pub const MAX_DIFF_EXCERPT_BYTES: usize = 16 * 1024;
pub const MAX_VERIFY_OUTPUT_BYTES: usize = 4 * 1024;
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

/// `true` when `role` marks a Pair Mode child session (`sub` or `reviewer`) that must never
/// act as a Pair main agent or invoke pair orchestration recursively.
pub fn is_pair_child_role(role: Option<&str>) -> bool {
    role.is_some_and(|v| matches!(v, "sub" | "reviewer"))
}

/// Label-map variant of [`is_pair_child_role`] reading `labels["pair.role"]`.
pub fn is_pair_child_label(labels: &BTreeMap<String, String>) -> bool {
    is_pair_child_role(labels.get("pair.role").map(String::as_str))
}

fn default_timeout_sec() -> u64 {
    DEFAULT_DISPATCH_TIMEOUT_SEC
}

fn default_verify_timeout_sec() -> u64 {
    DEFAULT_VERIFY_TIMEOUT_SEC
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

/// Execution plane of a paired sub-agent: headless ACP (`a*`, default) or background PTY CLI (`t*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PairSubKind {
    /// Headless ACP agent session (`a*`); `agent` names an ACP preset or command spec.
    #[default]
    Acp,
    /// Background PTY CLI session (`t*`); `agent` may stay empty and `argv` carries the command line.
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

/// Optional independent read-only Reviewer agent bound alongside a paired sub-agent.
/// The reviewer audits each completed dispatch (requirement completeness, logic/concurrency/
/// edge-case bugs, caller contract regressions) and never edits workspace files itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairReviewerSpec {
    /// Master switch: `false` disables the reviewer entirely (no spec is persisted then).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// ACP reviewer preset or command spec (may stay empty when `kind` is `cli` and `argv` carries it).
    #[serde(default)]
    pub agent: String,
    /// Reviewer execution plane (`acp` headless `a*` default, or `cli` background PTY `t*`).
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
            agent: agent.into(),
            kind: PairSubKind::Acp,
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

/// Configuration for a paired sub-agent (headless ACP by default, or a background PTY CLI session).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairSubSpec {
    /// ACP agent preset (`codex`, `claude`, `agy`, `qwen`, `opencode`, ...) or command spec.
    /// May be empty when `kind` is `cli` and `argv` carries the CLI command line.
    pub agent: String,
    /// Sub-agent execution plane (`acp` = headless ACP `a*` by default, `cli` = background PTY `t*`).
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
    /// Timeout in seconds for independent `--verify` shell execution (`0` = no hard cap; default 200).
    #[serde(default = "default_verify_timeout_sec")]
    pub verify_timeout_sec: u64,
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
            kind: PairSubKind::Acp,
            argv: Vec::new(),
            model: None,
            effort: None,
            fast: None,
            permissions: default_sub_permissions(),
            sandbox: true,
            auto_checkpoint: true,
            auto_sync_context: true,
            dispatch_timeout_sec: DEFAULT_DISPATCH_TIMEOUT_SEC,
            verify_timeout_sec: DEFAULT_VERIFY_TIMEOUT_SEC,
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
    /// Review runs after a clean verify when local files changed (default).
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
    Reviewing,
    Blocked,
    Error,
}

impl PairStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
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
    /// `true` when Core sent one automatic self-fix prompt and re-ran verification after it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_retried: bool,
    /// Legacy wire-compat field: `true` only on historical records where verification was skipped
    /// because the sub-agent had already run this exact command cleanly. Core now always executes
    /// the verify command itself, so new results always carry `false`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub skipped_duplicate: bool,
    /// Optional AI-distilled 1-2 sentence root cause of a failed verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

/// Historical record of one delegated task execution.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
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
    /// Local temporary unified `.patch` file capturing ONLY this dispatch's incremental changes (local and/or remote).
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
    /// Files modified outside the caller's `files_hint` scope, if `files_hint` was non-empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unhinted_files: Vec<String>,
    /// Collateral files (outside `files_hint`) reverted by Core before independent verification.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reverted_unhinted_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<PairVerifyResult>,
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

/// Persisted 1-to-1 binding between a main agent (`t*` or `a*`) and its paired sub-agent
/// (headless ACP `a*` by default, or background PTY CLI `t*`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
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
    /// Main-session turn of the most recent reviewer turn (new user turn starts a fresh review cycle).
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
    /// cwd the live sub-agent process was spawned in (warm reuse must match the active worktree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_cwd: Option<String>,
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
    /// Single workspace directory (`cwd`) key to upsert into `workspaces` alongside `workspace_sub`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Sub-agent spec to save for `workspace`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_sub: Option<PairSubSpec>,
    /// Workspace directory (`cwd`) key to remove from `workspaces`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_workspace: Option<String>,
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
    /// Sub-agent execution plane: `acp` (default, headless ACP `a*`) or `cli` (background PTY CLI `t*`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PairSubKind>,
    /// Custom CLI command/arguments when `kind` is `cli`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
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
    pub verify_timeout_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_ttl_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Optional workspace directory override (defaults to main session's cwd).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Defer spawning the ACP sub-agent until first dispatch (default false: eagerly spawn and allocate an `a*` ID on bind).
    #[serde(default)]
    pub lazy: bool,
    /// Also spawn the configured reviewer session immediately on bind (default false: reviewer spawns lazily on first review or when opened from UI).
    #[serde(default)]
    pub spawn_reviewer: bool,
    /// Enable an independent read-only reviewer agent alongside the sub-agent (`--reviewer <AGENT>` shorthand).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_kind: Option<PairSubKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_argv: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_fast: Option<bool>,
    /// Review rounds per subtask (`1..=5`, default 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_max_rounds: Option<u32>,
    /// Full reviewer spec override (takes precedence over the individual `reviewer_*` fields).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<PairReviewerSpec>,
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
    /// Optional lightweight syntax/type-check command the sub-agent may run before final `verify_cmd`.
    #[serde(default, alias = "check_cmd", skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub check_cmd: Option<String>,
    /// Optional shell command run independently by Core after the sub-agent finishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_cmd: Option<String>,
    /// Override whether to sync main-session context before this dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_context: Option<bool>,
    /// Wait for the sub-agent turn to settle (default true).
    #[serde(default = "default_true")]
    pub wait: bool,
    /// Treat `files_hint` as a hard scope: revert every file changed outside it before verification (default false).
    #[serde(default)]
    pub strict_files: bool,
    /// Allow Core one automatic self-fix prompt + re-verify round when independent verification fails (default true).
    #[serde(default = "default_true")]
    pub auto_fix: bool,
    /// Optional timeout override in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
    /// Optional timeout in seconds for independent `--verify` command execution (`0` = no hard cap; defaults to bound `verifyTimeoutSec`, 200s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_timeout_sec: Option<u64>,
    /// Start a fresh review cycle for an unrelated subtask (resets review rounds even in the same main turn).
    #[serde(default)]
    pub new_task: bool,
    /// Per-dispatch review policy: `auto` (default), `force` (review even without local file changes), or `skip`.
    #[serde(default)]
    pub review_mode: PairReviewMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairDispatchResult {
    pub dispatch_id: String,
    pub main_addr: String,
    pub sub_addr: String,
    /// `"done" | "pending" | "workspace_changed" | "verify_failed" | "changes_requested" | "dispatching" | "blocked" | "error" | "timeout"`.
    pub status: String,
    /// Isolated worktree this dispatch executed in (v2 isolation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// Pinned candidate awaiting owner integration when `status == "pending"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<crate::worktree::Candidate>,
    pub summary: String,
    #[serde(default)]
    pub sub_reply: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<CheckpointFileStat>,
    /// Local temporary unified `.patch` file capturing ONLY this dispatch's incremental changes (local and/or remote).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_file: Option<String>,
    /// `true` when the saved `.patch` file exceeded the 2 MiB safety cap and was truncated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub patch_truncated: bool,
    /// Remote or external repository roots touched by this dispatch (from `<pair-result>` or Core AI fallback).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_repos: Vec<String>,
    /// Remote or external file paths touched outside the local `<cwd>` Git repository.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_files: Vec<String>,
    /// Files modified outside the caller's `files_hint` scope, when `files_hint` was provided.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unhinted_files: Vec<String>,
    /// Collateral files (outside `files_hint`) reverted by Core before independent verification.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reverted_unhinted_files: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub diff_excerpt: String,
    #[serde(default)]
    pub diff_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<PairVerifyResult>,
    /// Independent reviewer audit for this dispatch (present when a reviewer is bound and eligible).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<PairReviewResult>,
    /// Why the independent reviewer did not run (set when review was eligible but skipped by `review_mode`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_skipped_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<PairTokenUsage>,
    /// Number of consecutive failed dispatches (`verify_failed` / `timeout` / `error`) on this binding.
    #[serde(default)]
    pub consecutive_failures: u32,
    /// `true` when `consecutive_failures >= 2` (2-round rework circuit-breaker reached: stop delegating and take over in main).
    #[serde(default)]
    pub circuit_breaker_tripped: bool,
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
    /// Dispatch ID to inspect (defaults to latest dispatch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    /// Optional relative file path filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Diff the ACTIVE dispatch's live isolated worktree (pending staged + unstaged +
    /// untracked edits against its base) instead of its pinned candidate. Never falls back to
    /// the owner checkout or an older dispatch.
    #[serde(default)]
    pub live: bool,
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
    /// `true` when this diff was computed live from the active dispatch's isolated worktree
    /// instead of its pinned candidate.
    #[serde(default, skip_serializing_if = "is_false")]
    pub live: bool,
    /// The isolated worktree the live diff was read from (live diffs only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRollbackParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Dispatch ID to roll back (defaults to latest dispatch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    /// Legacy records only. Restore the full pre-dispatch snapshot.
    #[serde(default)]
    pub force: bool,
    /// Preview mode/affectedFiles/conflicts/warnings without touching the workspace, index, or pair state.
    #[serde(default)]
    pub dry_run: bool,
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
    /// `true` when reverted via non-destructive reverse diff (preserving unrelated edits & staged index).
    #[serde(default)]
    pub surgical: bool,
    pub status: String,
    /// Isolated discard or revert, including preview variants. Legacy modes are patch and force.
    #[serde(default)]
    pub mode: String,
    /// Files the rollback touches (patch-touched paths, or the pre→post footprint for force).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_files: Vec<String>,
    /// Preview-only: blockers that would make the real rollback refuse (working-tree conflicts etc.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    /// Non-fatal notes (force overwrite warning, working-tree drift since the post snapshot, …).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// `pair.merge` integrates a pinned candidate by fast-forward or working-tree application. Owner only.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairMergeParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Dispatch ID whose pending candidate should merge (defaults to the latest pending).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    /// Explicit candidate commit SHA; must match the pinned candidate of the resolved dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairMergeResult {
    pub dispatch_id: String,
    pub main_addr: String,
    /// True after successful integration, including a working-tree application.
    pub merged: bool,
    /// `"merged" | "applied" | "manual_required" | "rejected_stale"`.
    pub status: String,
    /// Present only when integration landed a commit on the owner branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_commit: Option<String>,
    pub target_branch: String,
    /// Actionable reason when `manual_required` (overlap/divergence/drift).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Suggested next command for the manual path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// `pair.merged` — record a manually integrated commit for a pending candidate.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairMergedParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    /// Real commit now on the target branch representing the integrated work.
    pub commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairMergedResult {
    pub dispatch_id: String,
    pub main_addr: String,
    pub landed_commit: String,
    pub target_branch: String,
    /// `true` when the recorded landing exactly matches the pinned candidate (auto-revert safe).
    pub exact: bool,
    /// `true` when the landing mixed the candidate with other changes (auto-revert disallowed).
    #[serde(default)]
    pub manual: bool,
}

/// `pair.reject` — return a candidate for further edits and keep the isolated worktree.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRejectParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRejectResult {
    pub dispatch_id: String,
    pub main_addr: String,
    pub status: String,
    /// Sub-authored patch file preserved for reference after rejection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_file: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killed_reviewer: Option<String>,
    pub status: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_sub_spec_defaults_to_acp_and_zero_timeout() {
        let spec: PairSubSpec = serde_json::from_str(r#"{"agent":"codex"}"#).unwrap();
        assert_eq!(spec.kind, PairSubKind::Acp);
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
