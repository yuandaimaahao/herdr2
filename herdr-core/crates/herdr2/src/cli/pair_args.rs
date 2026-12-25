use super::*;

#[derive(Args)]
pub struct PairCli {
    #[command(subcommand)]
    pub sub: PairSub,
}

#[derive(Subcommand)]
pub enum PairSub {
    /// Confirm the current main's binding notice without authorizing or starting work.
    Acknowledge {
        /// Current binding.awareness.noticeId from pair status --compact.
        #[arg(long)]
        notice_id: String,
    },
    /// Allow the bound main session to edit the paired repository directly for the current turn only.
    Bypass {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Short reason why direct local editing is needed for this turn (e.g. user explicitly waived delegation).
        #[arg(long)]
        reason: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Read global and per-workspace default Pair Mode configuration.
    Config {
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Update global Pair Mode default sub-agent configuration (`pair.json`).
    ConfigSet(Box<PairConfigSetArgs>),
    /// Bind a sub-agent (background PTY CLI by default, or legacy headless ACP via `--kind acp`) to a main CLI (`t*`) or ACP (`a*`) session. Prepares the isolated checkout and starts the worker immediately; failures and interactive startup prompts are reported on the binding.
    Bind(Box<PairBindArgs>),
    /// Unbind the paired sub-agent from a main session (optionally keeping its process alive).
    Unbind {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Detach the live worker and keep its checkout until exit. Stops the reviewer.
        #[arg(long)]
        keep_sub: bool,
        /// Force destructive unbind even if a pending candidate or Main takeover is unresolved.
        #[arg(long)]
        force: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Show the paired sub-agent status, config, and recent dispatch history for a main session.
    #[command(visible_alias = "get")]
    Status {
        /// Show the active task and latest summary without history or logs.
        #[arg(long)]
        compact: bool,
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Compatibility alias for status --compact. Legacy planning options are ignored.
    Plan {
        #[arg(long, hide = true, value_parser = ["low", "normal", "high", "unknown"])]
        risk: Option<String>,
        #[arg(long, hide = true, value_delimiter = ',')]
        files: Vec<String>,
        #[arg(long, hide = true)]
        verify: Option<String>,
        #[arg(long, hide = true)]
        new_task: bool,
        /// Main agent or terminal. Defaults to the current session.
        #[arg(long)]
        main: Option<String>,
        /// Target remote machine.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Report retained task attempts, usage coverage, cost and verification outcomes.
    Stats {
        /// Limit the report to one retained task, including all its attempts.
        #[arg(long)]
        task_id: Option<String>,
        /// Main agent or terminal. Defaults to the current session.
        #[arg(long)]
        main: Option<String>,
        /// Target remote machine.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Read one section of a retained dispatch without rerunning the task.
    Result {
        /// Exact dispatch ID in this binding.
        #[arg(long = "id")]
        dispatch_id: String,
        /// Select the summary, verification log, review, file list or external evidence.
        #[arg(long, value_enum, default_value = "summary")]
        section: crate::pair::report::Section,
        /// Main agent or terminal. Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Target remote machine.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// List all active 1-to-1 pair bindings and default Pair Mode configuration.
    #[command(visible_alias = "list")]
    Ls {
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Inspect all active, hibernated, retired, quarantined, and on-disk orphan Pair worktrees (read-only).
    Worktrees {
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Preview or safely clean up retired Pair worktrees (defaults to read-only dry-run).
    Gc {
        /// Execute safe release of eligible retired checkouts (never removes active bindings or unverified data).
        #[arg(long)]
        apply: bool,
        /// Limit GC to one checkout ID or path.
        #[arg(long, value_name = "CHECKOUT")]
        checkout: Option<String>,
        /// Re-attempt quarantined, needs_attention, or backed-off retired checkouts.
        #[arg(long)]
        retry: bool,
        /// With `--apply`, also remove on-disk orphans proven 100% clean against their recorded baseline.
        #[arg(long)]
        include_clean_orphans: bool,
        /// With `--apply --checkout ID`, explicitly discard a quarantined checkout only if its live fingerprint still matches.
        #[arg(long, value_name = "SHA")]
        discard_digest: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Inspect, restore, or explicitly delete immutable Pair recovery snapshot refs (`refs/herdr2/recovery/*`).
    Recovery {
        #[command(subcommand)]
        action: PairRecoverySub,
    },
    /// Read-only cross-session aware inventory of hidden `refs/herdr2/*` refs in a repository.
    Refs {
        /// Git repository path (defaults to current bound workspace or CWD).
        #[arg(long, value_name = "DIR")]
        repo: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Investigate code read-only: default reuses the bound worker and its isolated checkout;
    /// restricted starts a fresh read-only ACP process (Linux bwrap and sandbox required).
    Explore {
        /// Question for the investigator. Returns source citations and open questions.
        task: String,
        /// Explore mode: `worker` reuses the bound CLI/ACP worker and its checkout; `restricted`
        /// starts a fresh read-only ACP process (Linux bwrap + sandbox required).
        #[arg(long, value_enum, value_name = "worker|restricted")]
        mode: Option<PairExploreMode>,
        /// Main agent or terminal. Defaults to the current session.
        #[arg(long)]
        main: Option<String>,
        /// Target remote machine.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Submit a version 1 completion report as JSON on stdin. Only for the assigned local Pair worker.
    Receipt,
    /// Run task, progress, ask, propose, blocked, ack or inbox as the assigned worker. Pipe a JSON object on stdin.
    Worker,
    /// Read dispatch messages for this main after a sequence number.
    Inbox(PairInboxArgs),
    /// Wait for messages or settlement for up to 600 seconds.
    Wait(PairWaitArgs),
    /// Answer an open question for this main without modifying requirements.
    Reply(PairReplyArgs),
    /// Explicitly continue the latest paused task asynchronously after all answers.
    Resume(PairResumeArgs),
    /// Request a one-shot authenticated completion receipt from a settled worker that omitted `h2 pair receipt`.
    Nudge(PairNudgeArgs),
    /// Delegate a concrete task to the paired sub-agent and return its reply, diff stat, and reported checks.
    Dispatch(Box<PairDispatchArgs>),
    /// Send mid-turn steering guidance to the paired sub-agent.
    Steer {
        /// Only act on this dispatch ID.
        #[arg(long = "id", visible_alias = "dispatch-id")]
        dispatch_id: Option<String>,
        /// Steering guidance text.
        text: String,
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Queue behind the current turn instead of interrupting immediately.
        #[arg(long)]
        no_interrupt: bool,
        /// Task-record revision kind: append (default), correct or replace.
        #[arg(long, value_name = "KIND")]
        rev_kind: Option<String>,
        /// Revision version this correct/replace rewrites (0 = original goal).
        #[arg(long, value_name = "N")]
        target_version: Option<u64>,
        /// Task identity guard: refuse when the active task differs.
        #[arg(long, value_name = "ID")]
        rev_task_id: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Show changes since the last recorded read. Does not approve or merge.
    Inspect {
        /// Latest dispatch ID.
        #[arg(long = "id")]
        dispatch_id: String,
        /// Record that you have examined this exact candidate commit.
        #[arg(long)]
        candidate: Option<String>,
        /// Required with --candidate when there are external patches.
        #[arg(long)]
        evidence_digest: Option<String>,
        /// Main agent or terminal. Defaults to the current session.
        #[arg(long)]
        main: Option<String>,
        /// Target remote machine.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Inspect the pinned diff for the latest or specified dispatch, or its live worktree with `--live`.
    Diff {
        /// Show this worker round only, relative to its recorded starting tree.
        #[arg(long,conflicts_with_all=["live","external_repo"])]
        attempt: bool,
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to the latest dispatch.
        #[arg(long = "id", visible_alias = "dispatch-id")]
        dispatch_id: Option<String>,
        /// Read staged, unstaged and untracked edits in the active isolated worktree.
        #[arg(long)]
        live: bool,
        /// Read only the named external repository's saved review patches.
        #[arg(long, conflicts_with = "live")]
        external_repo: Option<String>,
        /// Filter unified diff to matching relative file path(s), directory prefixes, or globs (repeatable).
        #[arg(long = "path")]
        path: Vec<String>,
        /// Exclude files matching path, directory prefix, or glob (repeatable).
        #[arg(long = "exclude", value_name = "GLOB")]
        exclude: Vec<String>,
        /// Show per-file +added/-deleted summary without unified diff hunks.
        #[arg(long, conflicts_with_all = ["offset", "max_bytes"])]
        stat: bool,
        /// Start reading the unified diff at this byte offset.
        #[arg(long, value_name = "BYTES")]
        offset: Option<usize>,
        /// Maximum unified diff bytes to return in one page.
        #[arg(long, value_name = "BYTES")]
        max_bytes: Option<usize>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Take over a failed or rejected dispatch in its original isolated checkout.
    Takeover {
        /// Bound main agent or terminal. Defaults to the calling session.
        #[arg(long)]
        main: Option<String>,
        /// Require this specific latest worker dispatch.
        #[arg(long = "id", visible_alias = "dispatch-id")]
        dispatch_id: Option<String>,
        /// Target remote machine.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Finish the active Main takeover and integrate the checkout directly.
    Finish {
        /// Require this specific latest dispatch.
        #[arg(long = "id", visible_alias = "dispatch-id")]
        dispatch_id: Option<String>,
        /// Bound main agent or terminal.
        #[arg(long)]
        main: Option<String>,
        /// Require this specific takeover task.
        #[arg(long)]
        task_id: Option<String>,
        /// Target remote machine.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Accept a pending candidate by fast-forward or apply its snapshot delta to the working tree.
    Merge {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to the latest pending candidate.
        #[arg(long = "id", visible_alias = "dispatch-id")]
        dispatch_id: Option<String>,
        /// Explicit candidate commit SHA; must match the dispatch's pinned candidate.
        #[arg(long)]
        candidate: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Owner-only: record the real commit produced by a manual integration of a pending candidate.
    Merged {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to the latest pending candidate.
        #[arg(long = "id", visible_alias = "dispatch-id")]
        dispatch_id: Option<String>,
        /// Real commit now on the target branch representing the integrated work.
        #[arg(long)]
        commit: String,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Owner-only: return a pending candidate to the worker for edits (rework, nothing discarded).
    Reject {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to the latest pending candidate.
        #[arg(long = "id", visible_alias = "dispatch-id")]
        dispatch_id: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Rebase a pinned task-branch candidate onto the current target branch tip (owner only,
    /// inside the isolated worktree).
    Rebase {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to the latest pending candidate.
        #[arg(long = "id", visible_alias = "dispatch-id")]
        dispatch_id: Option<String>,
        /// On conflicts, keep the rebase paused and let the bound worker resolve it in the isolated worktree.
        #[arg(long)]
        delegate: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Discard unmerged edits, undo an applied delta or revert an isolated commit. Legacy records use saved patches.
    Rollback {
        /// Confirm the live checkout fingerprint from --dry-run (required for Main edits).
        #[arg(long)]
        expected_tree: Option<String>,
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to latest dispatch.
        #[arg(long = "id", visible_alias = "dispatch-id")]
        dispatch_id: Option<String>,
        /// Legacy only. Overwrite post-dispatch workspace changes with the full pre-dispatch snapshot.
        #[arg(long)]
        force: bool,
        /// Preview mode/affectedFiles/conflicts/warnings without touching the workspace.
        #[arg(long)]
        dry_run: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Clear the paired worker's context. Restarts only that worker when in-place clear is unsupported.
    Clear {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Seconds to wait for an in-place CLI clear to settle (1-600).
        #[arg(long)]
        timeout: Option<f64>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Ask the paired worker to compact its context in place.
    Compact {
        /// What the summary should keep. One line.
        #[arg(long)]
        focus: Option<String>,
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Seconds to wait for compact to settle (1-600).
        #[arg(long)]
        timeout: Option<f64>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Terminate the live paired sub-agent and clear its context while keeping the binding.
    Reset {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Sub-agent-authored per-dispatch `.patch` recorder & scoped exporter (zero-RPC local Git helper).
    Patch {
        #[command(subcommand)]
        action: PairPatchSub,
    },
}

#[derive(Subcommand)]
pub enum PairPatchSub {
    /// Idempotently snapshot pre-edit Git working tree(s) into `<dispatch_id>.ledger.tsv` without touching `HEAD` or `.git/index`.
    Record {
        /// Dispatch ID (`dp_...`). Defaults to `$H2_PAIR_DISPATCH_ID`.
        #[arg(long)]
        id: Option<String>,
        /// Git repository directory/directories to record (defaults to `.`).
        repos: Vec<String>,
    },
    /// Export the incremental unified diff (scoped to `--files` when given) into `<temp>/herdr2-pair-diffs/<id>.patch`.
    Export {
        /// Dispatch ID (`dp_...`). Defaults to `$H2_PAIR_DISPATCH_ID`.
        #[arg(long)]
        id: Option<String>,
        /// Additional Git repository directory/directories (repeatable; uses recorded ledger repos by default).
        #[arg(long = "repo", value_name = "DIR")]
        repos: Vec<String>,
        /// Comma-separated or repeatable list of files modified by this sub-agent (excludes unrelated concurrent edits).
        #[arg(long, value_delimiter = ',')]
        files: Vec<String>,
        /// External repository label for --stdin or --from-file. Use one label per repository.
        #[arg(long)]
        source: Option<String>,
        /// Append to an existing `<id>.patch` (e.g. combining local + remote multi-repo patches).
        #[arg(long)]
        append: bool,
        /// Read raw unified diff text from stdin (e.g. piped from `buildlink exec` / `ssh`) instead of local Git repos.
        #[arg(long, conflicts_with = "from_file")]
        stdin: bool,
        /// Import raw unified diff text from a local file (e.g. transferred from a remote host) instead of local Git repos.
        #[arg(long = "from-file", value_name = "PATH", conflicts_with = "stdin")]
        from_file: Option<String>,
        /// Keep `<id>.ledger.tsv` on disk after export (now default; retained for CLI compatibility).
        #[arg(long)]
        keep_ledger: bool,
    },
}

#[derive(Subcommand)]
pub enum PairRecoverySub {
    /// List immutable Pair recovery snapshot refs (`refs/herdr2/recovery/*`) in a repository (read-only).
    List {
        /// Git repository path (defaults to current bound workspace or CWD).
        #[arg(long, value_name = "DIR")]
        repo: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Inspect metadata, diff stat, and bounded patch of a recovery snapshot ref (read-only).
    Inspect {
        /// Recovery ID or full ref name (`refs/herdr2/recovery/<id>`).
        target: String,
        /// Git repository path (defaults to current bound workspace or CWD).
        #[arg(long, value_name = "DIR")]
        repo: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Materialize a recovery snapshot into a new or empty directory outside the owner repository.
    Restore {
        /// Recovery ID or full ref name (`refs/herdr2/recovery/<id>`).
        target: String,
        /// Destination directory (absolute path; must be new or empty and outside the owner repository).
        #[arg(long, value_name = "DIR")]
        to: String,
        /// Git repository path (defaults to current bound workspace or CWD).
        #[arg(long, value_name = "DIR")]
        repo: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Atomically delete a recovery ref only if its current OID matches `--expected-oid`.
    Delete {
        /// Recovery ID or full ref name (`refs/herdr2/recovery/<id>`).
        target: String,
        /// Exact full commit OID from `h2 pair recovery list`.
        #[arg(long, value_name = "SHA")]
        expected_oid: String,
        /// Git repository path (defaults to current bound workspace or CWD).
        #[arg(long, value_name = "DIR")]
        repo: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
}

#[derive(Args)]
pub struct PairReplyArgs {
    /// Local main address for a desktop reply outside an agent session.
    #[arg(long)]
    pub main: Option<String>,
    /// Exact option text (required for proposals).
    #[arg(long, allow_hyphen_values = true)]
    pub selected: Option<String>,
    /// Dispatch ID from this main.
    #[arg(long)]
    pub id: String,
    /// Current task revision of the question.
    #[arg(long)]
    pub task_rev: u64,
    /// Question message ID.
    #[arg(long, allow_hyphen_values = true)]
    pub reply_to: String,
    /// Clarification for the worker.
    pub text: String,
}

#[derive(Args)]
pub struct PairResumeArgs {
    /// Paused dispatch ID from this main.
    #[arg(long)]
    pub id: String,
    /// Current task revision.
    #[arg(long)]
    pub task_rev: u64,
}

#[derive(Args)]
pub struct PairNudgeArgs {
    /// Settled dispatch ID missing a valid completion receipt.
    #[arg(long, visible_alias = "dispatch-id")]
    pub id: String,
    /// Optional expected task revision check.
    #[arg(long)]
    pub task_rev: Option<u64>,
    /// Return immediately without waiting for the receipt turn to settle.
    #[arg(long)]
    pub no_wait: bool,
}

#[derive(Args)]
pub struct PairWaitArgs {
    /// Dispatch ID from this main.
    #[arg(long)]
    pub id: String,
    /// Last read sequence number.
    #[arg(long, default_value_t = 0)]
    pub after: u64,
    /// Seconds to wait (0-600; defaults to 600 with --until-settled, else 15).
    #[arg(long)]
    pub timeout: Option<u64>,
    /// Wait until the dispatch settles or an open decision needs Main attention.
    #[arg(long)]
    pub until_settled: bool,
    /// With --until-settled, also wake on routine progress/ack messages.
    #[arg(long)]
    pub wake_on_progress: bool,
}

#[derive(Args)]
pub struct PairInboxArgs {
    /// Dispatch ID from this main.
    #[arg(long)]
    pub id: String,
    /// Last read sequence number.
    #[arg(long, default_value_t = 0)]
    pub after: u64,
}

#[derive(clap::Args, Debug)]
pub struct PairConfigSetArgs {
    /// Default CLI sub-agent preset (`codex`, `claude`, `agy`, `qwen`, ...).
    #[arg(long)]
    pub agent: Option<String>,
    /// Sub-agent execution plane: `cli` (default, background PTY CLI `t*`) or legacy `acp` (headless ACP `a*`).
    #[arg(long, value_enum)]
    pub kind: Option<PairSubKind>,
    /// Shorthand for `--kind cli` (background PTY CLI sub-agent).
    #[arg(long)]
    pub cli: bool,
    /// Custom CLI command/argument (repeatable) used when `kind` is `cli`.
    #[arg(long = "arg")]
    pub argv: Vec<String>,
    /// Clear the configured custom CLI command/arguments.
    #[arg(long)]
    pub clear_args: bool,
    /// Default model override.
    #[arg(long)]
    pub model: Option<String>,
    /// Default reasoning effort (`low`, `medium`, `high`, `xhigh`).
    #[arg(long)]
    pub effort: Option<String>,
    /// Enable or disable fast execution mode for adapters supporting it (e.g. Codex).
    #[arg(long)]
    pub fast: Option<bool>,
    /// Default ACP permission policy (`approve-all`, `approve-reads`, `ask`, `deny-all`).
    #[arg(long, value_enum)]
    pub permissions: Option<PermissionMode>,
    /// Enable or disable OS process sandboxing for paired sub-agents.
    #[arg(long)]
    pub sandbox: Option<bool>,
    /// Legacy checkpoint preference. Worktree isolation is always enabled.
    #[arg(long)]
    pub auto_checkpoint: Option<bool>,
    /// Enable or disable first-turn distilled context sync from main -> sub.
    #[arg(long)]
    pub auto_sync_context: Option<bool>,
    /// Default wait timeout in seconds per dispatch.
    #[arg(long)]
    pub timeout: Option<u64>,
    /// Idle TTL in seconds before an unused paired sub-agent process hibernates (`0` disables hibernation).
    #[arg(long)]
    pub idle_ttl: Option<u64>,
    /// Auto-bind newly opened main sessions with the default sub-agent.
    #[arg(long)]
    pub auto_bind: Option<bool>,
    /// Delegation guardrail for direct local edits inside the bound repo (`confirm-once`, `strict`, `nudge`).
    #[arg(long, value_enum)]
    pub guard_mode: Option<crate::pair::types::PairGuardMode>,
    /// Pre-dispatch split guard for oversized dispatches (`off`, `warn`, `confirm-once`).
    #[arg(long, value_enum)]
    pub split_guard: Option<crate::pair::types::PairSplitGuardMode>,
    /// Reviewer access. Restricted requires ACP and Linux bwrap on the target.
    #[arg(long, value_enum)]
    pub reviewer_access: Option<crate::pair::types::PairReviewerAccess>,
    /// Enable an independent reviewer agent (`<AGENT>` ACP preset).
    #[arg(long, value_name = "AGENT")]
    pub reviewer: Option<String>,
    /// Enable/disable the reviewer (`--no-reviewer` removes it entirely).
    #[arg(long)]
    pub reviewer_enabled: Option<bool>,
    /// Shorthand for `--reviewer-no-reviewer`: disable and remove the bound reviewer.
    #[arg(long)]
    pub no_reviewer: bool,
    /// Reviewer execution plane: `acp` (default) or `cli`.
    #[arg(long, value_enum)]
    pub reviewer_kind: Option<PairSubKind>,
    /// Shorthand for `--reviewer-kind cli`.
    #[arg(long)]
    pub reviewer_cli: bool,
    /// Reviewer custom CLI command/argument (repeatable).
    #[arg(long = "reviewer-arg", value_name = "ARG")]
    pub reviewer_argv: Vec<String>,
    /// Clear the reviewer's custom CLI command/arguments.
    #[arg(long)]
    pub clear_reviewer_args: bool,
    /// Reviewer model override.
    #[arg(long)]
    pub reviewer_model: Option<String>,
    /// Reviewer reasoning effort (`low`, `medium`, `high`, `xhigh`, `max`).
    #[arg(long)]
    pub reviewer_effort: Option<String>,
    /// Reviewer fast execution mode.
    #[arg(long)]
    pub reviewer_fast: Option<bool>,
    /// Review rounds per subtask (`1..=5`, default 2).
    #[arg(long, visible_alias = "reviewer-max-rounds", value_name = "N")]
    pub review_rounds: Option<u32>,
    /// Save the sub-agent spec as a per-workspace override for `<DIR>` instead of global default.
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<String>,
    /// Remove the per-workspace default override for `<DIR>`.
    #[arg(long, value_name = "DIR")]
    pub clear_workspace: Option<String>,
    /// Clear the configured default sub-agent.
    #[arg(long)]
    pub clear_default: bool,
    /// Target remote machine (`h2 machine ls`).
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
}

#[derive(clap::Args, Debug)]
pub struct PairBindArgs {
    /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current `$H2_AGENT_ID` / `$H2_TERMINAL_ID`.
    #[arg(long)]
    pub main: Option<String>,
    /// CLI sub-agent preset (`codex`, `claude`, `agy`, `qwen`, ...) or custom command spec. Omit to use default.
    #[arg(long)]
    pub agent: Option<String>,
    /// Sub-agent execution plane: `cli` (default, background PTY CLI `t*`) or legacy `acp` (headless ACP `a*`).
    #[arg(long, value_enum)]
    pub kind: Option<PairSubKind>,
    /// Shorthand for `--kind cli` (background PTY CLI sub-agent).
    #[arg(long)]
    pub cli: bool,
    /// Custom CLI command/argument (repeatable) used when `kind` is `cli`.
    #[arg(long = "arg")]
    pub argv: Vec<String>,
    /// Clear the bound custom CLI command/arguments.
    #[arg(long)]
    pub clear_args: bool,
    /// Optional model override.
    #[arg(long)]
    pub model: Option<String>,
    /// Optional reasoning effort (`low`, `medium`, `high`, `xhigh`).
    #[arg(long)]
    pub effort: Option<String>,
    /// Enable or disable fast execution mode for adapters supporting it (e.g. Codex).
    #[arg(long)]
    pub fast: Option<bool>,
    /// ACP permission policy (`approve-all` by default).
    #[arg(long, value_enum)]
    pub permissions: Option<PermissionMode>,
    /// Run the sub-agent under Herdr2's OS sandbox (default true).
    #[arg(long)]
    pub sandbox: Option<bool>,
    /// Legacy checkpoint preference. Worktree isolation is always enabled.
    #[arg(long)]
    pub auto_checkpoint: Option<bool>,
    /// Sync recent main-session context to the sub-agent on first dispatch (default true).
    #[arg(long)]
    pub auto_sync_context: Option<bool>,
    /// Default wait timeout in seconds per dispatch.
    #[arg(long)]
    pub timeout: Option<u64>,
    /// Idle TTL in seconds before an unused paired sub-agent process hibernates (`0` disables hibernation).
    #[arg(long)]
    pub idle_ttl: Option<u64>,
    /// Optional system prompt appended to the sub-agent.
    #[arg(long)]
    pub system_prompt: Option<String>,
    /// Reviewer access. Restricted requires ACP and Linux bwrap on the target.
    #[arg(long, value_enum)]
    pub reviewer_access: Option<crate::pair::types::PairReviewerAccess>,
    /// Enable an independent reviewer agent (`<AGENT>` ACP preset).
    #[arg(long, value_name = "AGENT")]
    pub reviewer: Option<String>,
    /// Enable/disable the reviewer (`--no-reviewer` removes it entirely).
    #[arg(long)]
    pub reviewer_enabled: Option<bool>,
    /// Disable and remove the bound reviewer.
    #[arg(long)]
    pub no_reviewer: bool,
    /// Reviewer execution plane: `acp` (default) or `cli`.
    #[arg(long, value_enum)]
    pub reviewer_kind: Option<PairSubKind>,
    /// Shorthand for `--reviewer-kind cli`.
    #[arg(long)]
    pub reviewer_cli: bool,
    /// Reviewer custom CLI command/argument (repeatable).
    #[arg(long = "reviewer-arg", value_name = "ARG")]
    pub reviewer_argv: Vec<String>,
    /// Clear the reviewer's custom CLI command/arguments.
    #[arg(long)]
    pub clear_reviewer_args: bool,
    /// Reviewer model override.
    #[arg(long)]
    pub reviewer_model: Option<String>,
    /// Reviewer reasoning effort (`low`, `medium`, `high`, `xhigh`, `max`).
    #[arg(long)]
    pub reviewer_effort: Option<String>,
    /// Reviewer fast execution mode.
    #[arg(long)]
    pub reviewer_fast: Option<bool>,
    /// Review rounds per subtask (`1..=5`, default 2).
    #[arg(long, visible_alias = "reviewer-max-rounds", value_name = "N")]
    pub review_rounds: Option<u32>,
    /// Optional working directory override.
    #[arg(long)]
    pub cwd: Option<String>,
    /// Deprecated/advanced: defer worker startup until the first dispatch or worker-mode explore instead of starting it eagerly at bind.
    #[arg(long)]
    pub lazy: bool,
    /// Explicit opt-in: create an empty root commit in a freshly `git init` repository (no commits yet) so the isolated checkout can be prepared. Never runs `git init` and never commits existing files.
    #[arg(long)]
    pub init_empty_commit: bool,
    /// Also spawn the configured reviewer session immediately instead of waiting for the first review turn.
    #[arg(long)]
    pub spawn_reviewer: bool,
    /// Target remote machine (`h2 machine ls`).
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
}

#[derive(clap::Args, Debug)]
pub struct PairDispatchArgs {
    /// Return a summary without worker reply, patch or logs. Inspect pair diff and pair result by ID.
    #[arg(long)]
    pub compact: bool,
    /// Concrete task specification for the sub-agent (omit or pass `-` with `--stdin` to read from stdin).
    pub task: Option<String>,
    /// Read the task specification from standard input (ideal for multi-line heredocs `<<'EOF'`).
    #[arg(long)]
    pub stdin: bool,
    /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
    #[arg(long)]
    pub main: Option<String>,
    /// Optional concise title for history/UI display.
    #[arg(long)]
    pub title: Option<String>,
    /// Focus file paths (comma-separated or repeatable).
    #[arg(long = "files", value_delimiter = ',')]
    pub files: Vec<String>,
    /// Acceptance criteria for the delegated task.
    #[arg(long)]
    pub acceptance: Option<String>,
    /// Guardrails or out-of-scope constraints.
    #[arg(long)]
    pub constraints: Option<String>,
    /// Explicit out-of-scope boundaries (what NOT to touch in this slice).
    #[arg(long)]
    pub out_of_scope: Option<String>,
    /// Slice metadata for multi-slice plans: `<K/N|K>` (e.g. `1/3` or `2`).
    #[arg(long)]
    pub slice: Option<String>,
    /// Short label for this slice (requires `--slice`).
    #[arg(long)]
    pub slice_label: Option<String>,
    /// Overall plan summary for this slice (requires `--slice`).
    #[arg(long)]
    pub plan_summary: Option<String>,
    /// Allow an intentionally large dispatch without size advisories.
    #[arg(long)]
    pub allow_large: bool,
    /// Optional lightweight syntax/type-check command the sub-agent may run before final `--verify`.
    #[arg(long)]
    pub check: Option<String>,
    /// Optional verification expectations or check hints passed to the worker prompt (never executed by Core; worker chooses verification dynamically, Main acts as final backstop).
    #[arg(long)]
    pub verify: Option<String>,
    /// Workspace provider verification target (`op=verification`, requires `--verify-required`).
    #[arg(long, value_name = "TARGET", requires = "verify_required")]
    pub verify_target: Option<String>,
    /// Required workspace provider verification checks (`build`, `deploy`, `device-check`, `feature-check`).
    #[arg(long, value_enum, value_delimiter = ',', value_name = "CHECK", requires = "verify_target")]
    pub verify_required: Vec<crate::pair::verification::PairVerificationCheck>,
    /// Force or skip first-turn main->sub context sync.
    #[arg(long)]
    pub sync_context: Option<bool>,
    /// Require relative `--files` paths. Restore only this round’s out-of-scope edits before publication.
    #[arg(long)]
    pub strict_files: bool,
    /// Return immediately without waiting for the sub-agent turn to settle.
    #[arg(long)]
    pub no_wait: bool,
    /// Allow one automatic ACP Main turn on completion. Never types into a terminal.
    #[arg(long, requires = "no_wait")]
    pub wake_main: bool,
    /// Save unfinished edits and refresh the checkout for an unrelated task. Resolve pending candidates first.
    #[arg(long)]
    pub new_task: bool,
    /// Dispatch from a temporary working-tree snapshot when the main worktree has uncommitted edits, without touching HEAD.
    #[arg(long)]
    pub from_dirty: bool,
    /// Independent review policy for this dispatch: `auto` (default), `force` (even without local file changes), or `skip`.
    #[arg(long, value_enum, value_name = "auto|force|skip")]
    pub review: Option<PairReviewMode>,
    /// Timeout in seconds for waiting on this dispatch.
    #[arg(long)]
    pub timeout: Option<f64>,
    /// Target remote machine (`h2 machine ls`).
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
}
