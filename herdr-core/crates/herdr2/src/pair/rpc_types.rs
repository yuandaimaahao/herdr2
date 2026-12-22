use super::*;

/// How a dispatch's `verify_cmd` is checked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PairVerifyMode {
    /// Worker runs the command and reports `workerCheck`; Core never executes it (default).
    #[default]
    Worker,
    /// Core executes `verify_cmd` in the isolated checkout before review.
    Independent,
    /// Worker must report `workerCheck: passed`, then Core also executes `verify_cmd`.
    Both,
}

impl PairVerifyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Independent => "independent",
            Self::Both => "both",
        }
    }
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
    pub guard_mode: Option<PairGuardMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_guard_mode: Option<PairSplitGuardMode>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_access: Option<PairReviewerAccess>,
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
    pub idle_ttl_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Optional workspace directory override (defaults to main session's cwd).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Deprecated/advanced: defer the CLI or ACP worker until the first dispatch or worker-mode
    /// explore. Default eager bind prepares the checkout and starts the worker immediately; an
    /// immediate reviewer can still require a checkout at bind time.
    #[serde(default)]
    pub lazy: bool,
    /// Also spawn the configured reviewer session immediately on bind (default false: reviewer spawns lazily on first review or when opened from UI).
    #[serde(default)]
    pub spawn_reviewer: bool,
    /// Enable an independent reviewer agent alongside the sub-agent (`--reviewer <AGENT>` shorthand).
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
    /// Allow destructive unbind even when a Main takeover or pending unmerged candidate is active.
    #[serde(default)]
    pub force: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairUnbindResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_sub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_worktree: Option<String>,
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
    /// A supported CLI was started inside a plain interactive shell. Pair worker launches are unavailable.
    #[serde(default, skip_serializing_if = "is_false")]
    pub manual_cli_main: bool,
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
    /// Explicit boundaries this slice must NOT touch (capped and persisted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_of_scope: Option<String>,
    /// Optional slice metadata for multi-slice plans (`1/3`, label, overall plan summary).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice: Option<PairSliceSpec>,
    /// Opt out of size advisories for an intentionally large dispatch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_large: bool,
    /// Optional lightweight syntax/type-check command the sub-agent may run before final `verify_cmd`.
    #[serde(default, alias = "check_cmd", skip_serializing_if = "Option::is_none")]
    pub check_cmd: Option<String>,
    /// Optional check command. Worker runs and reports it by default; Core executes it in `independent`/`both` mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_cmd: Option<String>,
    /// Verification policy: `worker` (default), `independent` (Core-executed) or `both` (worker passed + Core-executed).
    #[serde(default)]
    pub verify_mode: PairVerifyMode,
    /// Optional provider verification requirement (`{target, required}`). Does not grant device permissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<crate::pair::verification::PairVerificationSpec>,
    /// Override whether to sync main-session context before this dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_context: Option<bool>,
    /// Wait for the sub-agent turn to settle (default true).
    #[serde(default = "default_true")]
    pub wait: bool,
    /// Request one automatic ACP Main turn on asynchronous completion (wait=false only).
    #[serde(default)]
    pub wake_main: bool,
    /// Require relative file hints and restore out-of-scope edits to their state at the start of this attempt before publication (default false).
    #[serde(default)]
    pub strict_files: bool,
    /// Optional timeout override in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
    /// Save unfinished edits and refresh the checkout for an unrelated task. Resolve pending candidates first.
    #[serde(default)]
    pub new_task: bool,
    /// Dispatch from a temporary immutable working-tree snapshot when the main worktree has
    /// uncommitted edits, without touching HEAD, the branch or the index. Merging applies the
    /// worker delta back to the working tree and stays reversible via `pair rollback`.
    #[serde(default)]
    pub from_dirty: bool,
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
    /// First dispatch of the current task. Stable across rework, absent on older cores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Slice metadata when this dispatch was part of a multi-slice plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice: Option<PairSliceSpec>,
    /// Pre-dispatch split advisory when the task scored large/oversized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_advisory: Option<crate::pair::sizing::PairSplitAdvisory>,
    /// Post-dispatch delivery size metrics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_metrics: Option<crate::pair::sizing::PairDeliverySizeMetrics>,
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
    /// Local temporary unified patch. For an isolated Git candidate this covers all retained changes against the task base.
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
    /// Separate, hash-bound review material. Never integrated into the local candidate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_patches: Vec<PairExternalPatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_issues: Vec<String>,
    /// Files modified outside the caller's `files_hint` scope, when `files_hint` was provided.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unhinted_files: Vec<String>,
    /// Collateral files (outside `files_hint`) reverted by Core before candidate publication.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reverted_unhinted_files: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub diff_excerpt: String,
    #[serde(default)]
    pub diff_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<PairVerifyResult>,
    /// Worker-reported checks. Missing means the worker supplied no structured report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_check: Option<PairWorkerCheck>,
    /// Structured receipt state, same values and semantics as the retained history record:
    /// `received`, `missing`, `stale`, `echo` or `invalid`. Async/blocked early returns carry the
    /// `missing` initial value until finalize settles the real state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_state: Option<String>,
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
    /// `true` when `consecutive_failures >= 2` (reassess rework or Main takeover). Reviewer handoff limits still apply.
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
    /// Match the dispatch observed by the caller before acting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    pub text: String,
    /// Interrupt current sub-agent turn immediately and steer (default true).
    #[serde(default = "default_true")]
    pub interrupt: bool,
    /// Optional structured task-record revision for this steer. Omitted = plain append steer
    /// (legacy clients behave exactly as before).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<PairSteerRevision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

/// Structured steer revision against the persistent task record. `append` is the default and
/// compatible with plain steers; `correct`/`replace` must name the target revision version
/// (`0` = the original goal) and are refused on mismatch so a stale client never silently
/// overwrites a newer requirement.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PairSteerRevision {
    /// `append` (default), `correct` or `replace`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Revision version this `correct`/`replace` rewrites (`0` = original goal). Required for
    /// correct/replace; validated against the effective version before applying. Accepts the
    /// snake_case spelling too: the MCP tool forwards its nested object verbatim, and only
    /// top-level keys get renamed on that path.
    #[serde(default, alias = "target_version", skip_serializing_if = "Option::is_none")]
    pub target_version: Option<u64>,
    /// Task identity the caller believes it is steering; mismatch refuses (refresh first).
    #[serde(default, alias = "task_id", skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairSteerResult {
    pub main_addr: String,
    pub sub_addr: String,
    pub delivered: bool,
    pub status: String,
    /// Effective task-record revision version after this steer (absent on legacy bindings
    /// without a task record).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_version: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairDiffParams {
    /// Only edits made during this worker's rework round.
    #[serde(default, skip_serializing_if = "is_false")]
    pub attempt: bool,
    /// Select a single external repository, in export order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Dispatch ID to inspect (defaults to latest dispatch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    /// Optional relative file path filter (legacy single-path wire field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Repeatable path/prefix/glob include filters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Repeatable path/prefix/glob exclude filters (exclude wins over include).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    /// Return per-file stats without unified diff hunks.
    #[serde(default, skip_serializing_if = "is_false")]
    pub stat: bool,
    /// UTF-8-safe byte offset into the filtered unified patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    /// Maximum patch bytes to return in this page (capped at `MAX_SAVED_PATCH_BYTES`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<usize>,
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
    /// Only edits made during this worker's rework round.
    #[serde(default, skip_serializing_if = "is_false")]
    pub attempt: bool,
    pub dispatch_id: String,
    pub main_addr: String,
    pub pre_ref: String,
    pub post_ref: String,
    pub files: Vec<CheckpointFileStat>,
    pub patch: String,
    pub truncated: bool,
    /// `true` when `--stat` requested per-file stats without unified diff hunks.
    #[serde(default, skip_serializing_if = "is_false")]
    pub stat: bool,
    /// Total byte length of the filtered unified patch before `--stat`/page slicing.
    #[serde(default)]
    pub total_bytes: usize,
    /// Byte offset to continue reading when the patch page ends before `total_bytes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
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
    /// Checkout fingerprint returned by --dry-run, required for Main takeovers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tree: Option<String>,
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
    /// Live checkout fingerprint to pass back when confirming discard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tree: Option<String>,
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
    /// External repositories to check separately. This operation covers the managed local checkout only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_repos: Vec<String>,
    pub dispatch_id: String,
    pub main_addr: String,
    /// True after successful integration, including a working-tree application.
    pub merged: bool,
    /// `"merged" | "applied" | "partial_merged" | "manual_required" | "rejected_stale" | "done" (finish without changes)`.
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
    /// Stale-base merge diagnostics: commits the target gained since the base, overlapping
    /// paths, and textual conflicts of an in-memory trial merge. Present only for
    /// `manual_required` outcomes caused by a moved target branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight: Option<crate::worktree::rebase::MergePreflight>,
    /// True when a multi-repository merge landed some repositories but left others for manual
    /// integration. Earlier repositories remain landed; integration is not atomic.
    #[serde(default, skip_serializing_if = "is_false")]
    pub partial: bool,
    /// Per-repository outcomes for a multi-repository candidate, in logical-name order.
    /// Empty for single-repository and provider merges.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<crate::worktree::multi_repo::merge::MultiRepoMergeOutcome>,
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
    /// External repositories to check separately. This operation covers the managed local checkout only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_repos: Vec<String>,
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

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairTakeoverParams {
    pub main: Option<String>,
    pub caller: Option<String>,
    /// Defaults to the latest failed or rejected dispatch.
    pub dispatch_id: Option<String>,
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairTakeoverResult {
    #[serde(flatten)]
    pub takeover: PairTakeover,
    pub main_addr: String,
    pub worktree: String,
    pub exec_cwd: String,
    pub base_commit: String,
    pub files: Vec<CheckpointFileStat>,
    pub patch: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairFinishParams {
    /// Optional guards for a previously observed takeover.
    pub dispatch_id: Option<String>,
    pub main: Option<String>,
    pub caller: Option<String>,
    pub task_id: Option<String>,
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairExploreParams {
    pub main: Option<String>,
    pub caller: Option<String>,
    pub task: String,
    /// `worker` (default) reuses the bound worker and its isolated checkout; `restricted` starts
    /// a fresh read-only ACP process (Linux bwrap and sandbox required).
    #[serde(default)]
    pub mode: PairExploreMode,
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairCitation {
    pub path: String,
    pub line: usize,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairFindings {
    pub summary: String,
    pub call_chain: Vec<String>,
    pub evidence: Vec<PairCitation>,
    pub open_questions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairExploreResult {
    pub main_addr: String,
    pub mode: PairExploreMode,
    /// Isolated checkout investigated in `worker` mode (absent for `restricted`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    pub base_commit: String,
    pub findings: PairFindings,
    pub usage: Option<PairTokenUsage>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairInspectParams {
    pub main: Option<String>,
    pub caller: Option<String>,
    pub dispatch_id: String,
    /// Optional acknowledgement of reading this exact candidate, never approval.
    pub candidate: Option<String>,
    pub evidence_digest: Option<String>,
    pub on: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairReadReceipt {
    pub task_id: String,
    pub dispatch_id: String,
    pub base_commit: String,
    pub commit: String,
    pub tree: String,
    pub evidence_digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairReviewPath {
    pub path: String,
    pub category: String,
    pub signals: Vec<String>,
    /// Lines cited by the reviewer on this path, including prior rounds.
    pub finding_lines: Vec<u32>,
    pub changed_since_read: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairInspectResult {
    /// Bounded, advisory navigation for this read. Does not authorize a merge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub navigation: Vec<PairReviewPath>,
    #[serde(default)]
    pub navigation_truncated: bool,
    /// A complete local cumulative patch was returned in this response.
    #[serde(default)]
    pub complete_local_patch: bool,
    pub identity: PairReadReceipt,
    pub recorded: bool,
    /// full, incremental or unchanged. Never permits integration on its own.
    pub scope: String,
    pub reason: String,
    pub previous_dispatch_id: Option<String>,
    pub files: Vec<String>,
    pub external_repos: Vec<String>,
    pub cumulative_files: usize,
    pub patch: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairWorktreesParams {
    #[serde(default)]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairWorktreeEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_id: Option<String>,
    pub path: String,
    pub kind: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_retry_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uncovered: Vec<crate::worktree::UncoveredPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub legacy_path: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairWorktreesResult {
    pub state_load_status: crate::pair::store::StateLoadStatus,
    pub protection_mode: bool,
    pub entries: Vec<PairWorktreeEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairGcParams {
    #[serde(default)]
    pub apply: bool,
    #[serde(default)]
    pub checkout: Option<String>,
    #[serde(default)]
    pub retry: bool,
    #[serde(default)]
    pub include_clean_orphans: bool,
    #[serde(default)]
    pub discard_digest: Option<String>,
    #[serde(default)]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairGcResult {
    pub applied: bool,
    pub protection_mode: bool,
    pub state_load_status: crate::pair::store::StateLoadStatus,
    pub eligible: usize,
    pub released: usize,
    #[serde(default)]
    pub orphans_released: usize,
    pub remaining: Vec<PairWorktreeEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRecoveryListParams {
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRecoveryEntry {
    pub reference: String,
    pub id: String,
    pub oid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_iso: Option<String>,
    pub subject: String,
    pub changed_files: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_checkout: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRecoveryListResult {
    pub repo_root: String,
    pub entries: Vec<PairRecoveryEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRecoveryInspectParams {
    pub target: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRecoveryInspectResult {
    pub repo_root: String,
    pub reference: String,
    pub oid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_iso: Option<String>,
    pub subject: String,
    pub stat: String,
    pub patch: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRecoveryRestoreParams {
    pub target: String,
    pub to: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRecoveryRestoreResult {
    pub repo_root: String,
    pub reference: String,
    pub oid: String,
    pub restored_to: String,
    pub files: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRecoveryDeleteParams {
    pub target: String,
    pub expected_oid: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRecoveryDeleteResult {
    pub repo_root: String,
    pub reference: String,
    pub deleted_oid: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRefsParams {
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRefEntry {
    pub reference: String,
    pub category: String,
    pub oid: String,
    pub ownership: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub safe_to_prune: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRefsResult {
    pub repo_root: String,
    pub entries: Vec<PairRefEntry>,
}

/// A single completed worker report. dispatchId identifies the attempt, taskId spans repairs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairReceiptBody {
    pub version: u8,
    pub task_id: String,
    pub dispatch_id: String,
    pub binding_epoch: u64,
    pub task_rev: u64,
    pub complete: bool,
    pub changed: bool,
    /// Task-branch delivery: the full commit SHA of the task-branch HEAD after the final
    /// commit. Required for commit-mode code deliveries; Core verifies the real HEAD itself.
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub repos: Vec<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    pub worker_check: PairWorkerCheck,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairReceiptParams {
    pub main: String,
    pub caller: String,
    /// Opaque proof from the local worker environment, never included in a report.
    pub key: String,
    pub report: PairReceiptBody,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairReceiptAck {
    pub dispatch_id: String,
    pub task_rev: u64,
    pub received_ms: u64,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairSubmittedReceipt {
    pub ack: PairReceiptAck,
    pub report: PairReceiptBody,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairBypassParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Short explanation of why direct local editing is needed for this turn (e.g. user explicitly requested it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairBypassResult {
    pub main_addr: String,
    pub bypassed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// `"next_turn"` — automatically cleared on the next real user turn or Pair activity.
    pub expires: String,
}

#[cfg(test)]
mod steer_revision_tests {
    use super::*;

    #[test]
    fn steer_revision_accepts_camel_and_snake_nested_keys() {
        // CLI path sends camelCase; the MCP tool forwards its nested object verbatim, so
        // snake_case keys must deserialize identically — a correct/replace must never
        // silently degrade to an untargeted append because the target field was dropped.
        let camel: PairSteerParams =
            serde_json::from_str(r#"{"text":"t","revision":{"kind":"replace","targetVersion":3,"taskId":"dp_1"}}"#)
                .unwrap();
        let snake: PairSteerParams =
            serde_json::from_str(r#"{"text":"t","revision":{"kind":"replace","target_version":3,"task_id":"dp_1"}}"#)
                .unwrap();
        assert_eq!(camel.revision, snake.revision, "nested keys must be spelling-agnostic");
        assert_eq!(camel.revision.as_ref().unwrap().target_version, Some(3));
        assert_eq!(camel.revision.as_ref().unwrap().task_id.as_deref(), Some("dp_1"));
        // Omitted revision keeps legacy plain-steer behavior.
        let legacy: PairSteerParams = serde_json::from_str(r#"{"text":"t"}"#).unwrap();
        assert!(legacy.revision.is_none());
        assert!(legacy.interrupt);
    }
}
