//! `h2 drove` and multicall `drove` CLI commands (settings, coordinator DAG, and worker protocol).

use super::types::RoleTarget;
use super::yaml::parse_yaml_or_json;
use crate::client;
use crate::paths::Paths;
use crate::rpc::RpcError;
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use std::io::{IsTerminal, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(name = "drove", version, about = "Drove multi-agent orchestration for herdr2")]
struct StandaloneCli {
    /// JSON output even in a terminal.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Option<DroveAction>,
}

#[derive(Args)]
pub struct DroveCli {
    #[command(subcommand)]
    pub action: Option<DroveAction>,
}

#[derive(Args)]
pub struct CandidateArgs {
    /// Task key or ID.
    task: String,
    /// Run ID when using a task key.
    #[arg(long)]
    run: Option<String>,
    /// Target remote machine.
    #[arg(long)]
    on: Option<String>,
    /// Exact candidate commit or provider digest from h2 drove diff TASK.
    #[arg(long)]
    candidate: String,
}

#[derive(Subcommand)]
pub enum DroveAction {
    /// List worker, reserved, retired and unclaimed worktrees.
    Worktrees(worktrees::Scope),
    /// Inspect or safely retry pending worktree releases.
    Gc(worktrees::Gc),
    /// Manage Git recovery snapshots without changing the owner checkout.
    Recovery(worktrees::Recovery),
    /// Review a page of pinned patches, risk reasons and batch eligibility.
    Candidates {
        /// Run ID, optionally prefixed with machine/.
        run: String,
        /// Start at nextOffset from the previous page.
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Target remote machine.
        #[arg(long)]
        on: Option<String>,
    },
    /// Merge 1–8 explicitly reviewed candidates from a JSON array of taskId, candidate and reviewId.
    Approve {
        /// Run ID, optionally prefixed with machine/.
        run: String,
        /// JSON file containing only the selected entries.
        #[arg(long)]
        file: PathBuf,
        /// Continue a batch with a fresh review file for its exact remaining items.
        #[arg(long)]
        resume: Option<String>,
        /// Target remote machine.
        #[arg(long)]
        on: Option<String>,
    },
    /// Acknowledge the current decision reminder without approving or answering anything.
    AckNotice {
        /// Run ID.
        run: String,
        /// Notice ID from recap.
        notice: String,
        /// Target remote machine.
        #[arg(long)]
        on: Option<String>,
    },
    /// Summarize task outcomes, cost coverage and measured parallelism.
    Stats(stats::StatsArgs),
    /// Resume coordination from a bounded snapshot of blockers, outcomes and recovery options.
    Recap {
        /// Run ID, optionally prefixed with machine/.
        run: String,
        /// Maximum tasks, actions and messages per section (1–50).
        #[arg(long,default_value_t=12,value_parser=clap::value_parser!(u32).range(1..=50))]
        limit: u32,
        /// Include tasks and decision history updated at or after this cursor.
        #[arg(long, default_value_t = 0)]
        since_ms: u64,
        /// Maximum compact JSON bytes (4096–131072).
        #[arg(long,default_value_t=32768,value_parser=clap::value_parser!(u32).range(4096..=131072))]
        budget_bytes: u32,
        /// Target remote machine.
        #[arg(long)]
        on: Option<String>,
    },
    /// Inspect a frozen candidate, a live worktree, or a run-wide file summary.
    Diff {
        /// Task key or ID.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        task: Option<String>,
        /// Read current worktree contents relative to the attempt base.
        #[arg(long)]
        live: bool,
        /// Show only the selected attempt's round diff versus its actual round start (default: current delivery attempt).
        #[arg(long, value_name = "ATTEMPT", num_args = 0..=1, default_missing_value = "", conflicts_with_all = ["live", "all"])]
        attempt: Option<String>,
        /// Summarize live files and path overlaps across isolated tasks in this run.
        #[arg(long)]
        all: bool,
        /// Run ID for a task key or --all.
        #[arg(long)]
        run: Option<String>,
        /// Target remote machine.
        #[arg(long)]
        on: Option<String>,
    },
    /// Integrate the verified candidate on the coordinator branch.
    Merge(CandidateArgs),
    /// Register a manually integrated commit.
    Merged {
        #[command(flatten)]
        target: CandidateArgs,
        /// Full SHA of the actual commit on the target branch.
        #[arg(long)]
        commit: String,
    },
    /// Send the isolated checkout back for rework.
    Reject {
        #[command(flatten)]
        target: CandidateArgs,
        /// Changes the worker should make in the retained checkout.
        #[arg(long)]
        reason: Option<String>,
    },
    /// Discard an unmerged task or revert its isolated landing (preview with --dry-run).
    Rollback(rollback::RollbackArgs),
    /// Replay a pinned candidate onto the current target branch inside its worktree.
    Rebase(rebase::RebaseArgs),

    /// Show Drove web server, configured roles, AI status, and active runs.
    Status {
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Print or open the Drove Web UI URL in the browser.
    Web {
        /// Pre-select a run ID (`run_...` or `machine/run_...`).
        #[arg(long)]
        run: Option<String>,
        /// Target remote machine.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
        /// Print URL only without launching a browser.
        #[arg(long)]
        no_open: bool,
    },
    /// List Drove runs (read-only).
    #[command(visible_alias = "ls")]
    Runs {
        /// List trashed runs instead of active/completed runs.
        #[arg(long)]
        trash: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Show configured Drove roles, models, and routing policy (read-only).
    Roles {
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Read Drove configuration, resolved roles, and AI connection status.
    Settings {
        /// Return only a specific section (`roles`, `agents`, `ai`, `magpie`, `config`).
        #[arg(long, value_name = "SECTION")]
        section: Option<String>,
        /// Return a compact summary without full probed model lists.
        #[arg(long)]
        compact: bool,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Update Drove configuration from a JSON file (removes temp file if requested).
    SettingsSet {
        #[arg(long, value_name = "FILE")]
        file: PathBuf,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
        /// Delete the input JSON file right after reading it (safe for API keys).
        #[arg(long)]
        consume: bool,
    },
    /// Probe installed ACP agents and discover their live model & effort options.
    Probe {
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
        /// Run live ACP initialize+session/new probing instead of quick cache/PATH scan.
        #[arg(long)]
        refresh: bool,
    },
    /// Test the lightweight AI assistant URL and API key.
    AiTest {
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        #[arg(long, value_name = "URL")]
        url: Option<String>,
        #[arg(long, value_name = "MODEL")]
        model: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
        /// Delete `--file` right after reading it.
        #[arg(long)]
        consume: bool,
    },
    /// Use the configured AI assistant model to auto-configure Drove roles, models, candidate strengths, and routing notes.
    RolesAiConfig {
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        /// Configuration scope: `models`, `strengths`, `notes`, or `all`.
        #[arg(long)]
        mode: Option<String>,
        /// Optional preference instruction for how roles should be assigned.
        #[arg(long)]
        instruction: Option<String>,
        /// Explicitly confirm applying the AI-generated role configuration to drove.json.
        #[arg(long)]
        apply: bool,
        /// Preview without saving to drove.json.
        #[arg(long)]
        dry_run: bool,
        /// Preferred language for strength tags and rationale (e.g. zh-CN or en).
        #[arg(long)]
        language: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
        /// Delete `--file` right after reading it.
        #[arg(long)]
        consume: bool,
    },
    /// Test the optional Magpie quota gateway.
    MagpieTest {
        #[arg(long, value_name = "URL")]
        url: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Set the active default Run ID for subsequent CLI commands.
    Use { run_id: String },
    /// Create a Drove Run from a YAML/JSON plan file or stdin and launch its DAG.
    Plan {
        /// Validate the complete graph and preview dependencies without starting a run.
        #[arg(long, visible_alias = "validate-only")]
        dry_run: bool,
        /// Plan YAML or JSON file (`{ objective?, maxConcurrency?, verify?, verifyPolicy?, tasks: [...] }` or task list).
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        /// Read plan YAML/JSON from stdin.
        #[arg(long)]
        stdin: bool,
        /// Run objective (defaults to plan `objective` or directory name).
        #[arg(long)]
        objective: Option<String>,
        /// Workspace root (defaults to plan cwd, then current working directory).
        #[arg(long)]
        cwd: Option<String>,
        /// Maximum parallel workers (1..16).
        #[arg(long)]
        max_concurrency: Option<u32>,
        /// Run-level verification command executed on `complete`.
        #[arg(long)]
        verify: Option<String>,
        /// Override coordinator session address (defaults to `$H2_AGENT_ID` or `$H2_TERMINAL_ID`).
        #[arg(long)]
        session: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Append one or more tasks to an existing Run.
    Add {
        /// Run ID (defaults to `drove use` or latest active run).
        #[arg(long)]
        run: Option<String>,
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        change: Option<String>,
        #[arg(long)]
        role: Option<String>,
        #[arg(long, value_delimiter = ',')]
        deps: Vec<String>,
        #[arg(long)]
        verify: Option<String>,
        #[arg(long)]
        worktree: bool,
        /// Warm-fork initial context from `coordinator` or an upstream `<task_key>`.
        #[arg(long, value_name = "SOURCE")]
        fork_from: Option<String>,
        /// Subscribe this task to shared contract channels (comma-separated).
        #[arg(long, value_delimiter = ',', value_name = "CHANNELS")]
        channels: Vec<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Quickly launch a single-task Run from the command line.
    Quick(launch::QuickArgs),
    /// Start one to eight read-only researcher tasks with structured findings.
    Explore(launch::ExploreArgs),
    /// Wait for pending coordinator messages, task failures, or Run completion.
    Wait {
        /// Run ID (positional or via `--run`).
        #[arg(value_name = "RUN")]
        run_pos: Option<String>,
        /// Run ID (equivalent to positional `<RUN>`).
        #[arg(long = "run", value_name = "RUN", conflicts_with = "run_pos")]
        run: Option<String>,
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// Read the current decisions and progress immediately, including after reconnect.
        #[arg(long, conflicts_with = "on_task_done")]
        now: bool,
        #[arg(long, default_value_t = 0)]
        since_seq: u64,
        /// Return as soon as any additional task reaches a terminal state (not only full Run settlement).
        #[arg(long, visible_alias = "on-change")]
        on_task_done: bool,
        /// Return full task specs instead of compact task summaries.
        #[arg(long)]
        full: bool,
        #[arg(long, hide = true, conflicts_with = "full")]
        compact: bool,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// List unread coordinator inbox messages for a Run.
    Inbox {
        /// Run ID (positional or via `--run`).
        #[arg(value_name = "RUN")]
        run_pos: Option<String>,
        /// Run ID (equivalent to positional `<RUN>`).
        #[arg(long = "run", value_name = "RUN", conflicts_with = "run_pos")]
        run: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Inspect a Run, Task, or Message snapshot by ID.
    Show {
        /// Run ID, Task ID (`tsk_...`), or Message ID (`msg_...`).
        id: Option<String>,
        /// Run ID (equivalent to positional `<RUN_ID>`).
        #[arg(long = "run", value_name = "RUN", conflicts_with = "id")]
        run: Option<String>,
        /// Include full task spec (`change`, `acceptance`, `constraints`) instead of compact summaries.
        #[arg(long)]
        full: bool,
        #[arg(long, hide = true, conflicts_with = "full")]
        compact: bool,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Acknowledge a coordinator inbox message.
    Ack {
        message_id: String,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Reply to a worker question or escalation message.
    Reply {
        message_id: String,
        body: String,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Send guidance to a running task worker (or interrupt current turn).
    Send {
        task: String,
        text: String,
        #[arg(long)]
        interrupt: bool,
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        #[arg(long)]
        target_version: Option<u64>,
        #[arg(long)]
        run: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Inspect structured diagnostics and recent items for a task or attempt.
    Inspect(inspect::InspectArgs),
    /// Hold a retained task checkout for direct coordinator edits (or release the hold).
    Takeover(takeover::TakeoverArgs),
    /// Verify coordinator edits on a held task as a new attributable attempt.
    Verify(takeover::VerifyArgs),
    /// Explicitly restore exact files to the selected attempt's own round start (preview, then apply).
    RevertRound(revert_round::RevertRoundArgs),
    /// Retry a task with optional hint or new role/agent/model.
    Retry {
        task: String,
        /// Retry only the failed attempt identified by recap. Reject stale decisions.
        #[arg(long, conflicts_with_all=["user_override","no_review"])]
        from_attempt: Option<String>,
        /// Supply repair guidance for the next worker.
        #[arg(long)]
        hint: Option<String>,
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long)]
        review_agent: Option<String>,
        #[arg(long)]
        review_model: Option<String>,
        #[arg(long)]
        no_review: bool,
        #[arg(long)]
        fresh: bool,
        /// Explicit user-approved override to bypass a tripped review hard circuit breaker (`awaiting_user_decision`).
        #[arg(long)]
        user_override: bool,
        /// Optional audit note explaining the user's decision when passing `--user-override`.
        #[arg(long)]
        override_reason: Option<String>,
        #[arg(long)]
        run: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Override role/agent/model/effort assignment on a pending/ready task (or switch a running worker's model in place with `--in-place`).
    Route {
        task: String,
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long)]
        worker: Option<String>,
        /// Switch the live worker's model/effort in place without restarting a running attempt.
        #[arg(long)]
        in_place: bool,
        #[arg(long)]
        run: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Edit an unstarted (`pending`/`ready`/`skipped`/`failed`) task's spec, dependencies, isolation, or timeouts in place.
    Edit {
        task: String,
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        change: Option<String>,
        #[arg(long)]
        acceptance: Option<String>,
        #[arg(long)]
        constraints: Option<String>,
        #[arg(long)]
        ownership: Option<String>,
        #[arg(long)]
        verify: Option<String>,
        #[arg(long, value_delimiter = ',')]
        deps: Option<Vec<String>>,
        #[arg(long, conflicts_with = "deps")]
        clear_deps: bool,
        #[arg(long)]
        role: Option<String>,
        #[arg(long, conflicts_with = "no_worktree")]
        worktree: bool,
        #[arg(long, conflicts_with = "worktree")]
        no_worktree: bool,
        #[arg(long)]
        timeout: Option<u64>,
        #[arg(long)]
        no_review: bool,
        #[arg(long)]
        run: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Cancel a specific task (by ID/key) or an entire Run.
    Cancel {
        target: Option<String>,
        /// Detach this cancelled task from downstream pending tasks so downstream tasks are not cascade-skipped.
        #[arg(long)]
        skip_ok: bool,
        #[arg(long)]
        run: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Finalize a Run (runs Run-level verify gate if configured).
    Complete {
        /// Run ID (positional or via `--run`).
        #[arg(value_name = "RUN")]
        run_pos: Option<String>,
        /// Run ID (equivalent to positional `<RUN>`).
        #[arg(long = "run", value_name = "RUN", conflicts_with = "run_pos")]
        run: Option<String>,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        force: bool,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Pause scheduling new tasks in a Run.
    Pause {
        /// Run ID (positional or via `--run`).
        #[arg(value_name = "RUN")]
        run_pos: Option<String>,
        /// Run ID (equivalent to positional `<RUN>`).
        #[arg(long = "run", value_name = "RUN", conflicts_with = "run_pos")]
        run: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Resume a paused Run.
    Resume {
        /// Bind this live local session to a Run paused when its coordinator closed.
        #[arg(long)]
        takeover: bool,
        /// Run ID (positional or via `--run`).
        #[arg(value_name = "RUN")]
        run_pos: Option<String>,
        /// Run ID (equivalent to positional `<RUN>`).
        #[arg(long = "run", value_name = "RUN", conflicts_with = "run_pos")]
        run: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Worker protocol subcommands invoked by spawned worker ACP sessions.
    Worker {
        #[command(subcommand)]
        action: WorkerAction,
    },
    /// Install Drove agent skills (`drove`, `drove-add`, `drove-setup`).
    Install {
        #[arg(long, value_name = "DIR")]
        target: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub enum WorkerAction {
    /// Print current worker & active attempt context from the daemon.
    Context,
    /// Drain unread notes sent to this worker attempt.
    Inbox {
        /// Optional explicit attempt ID (defaults to worker's live active attempt).
        #[arg(long)]
        attempt: Option<String>,
    },
    /// Ask the coordinator a blocking question and print the reply.
    Ask {
        question: String,
        #[arg(long, value_delimiter = ',')]
        options: Vec<String>,
        #[arg(long)]
        recommend: Option<String>,
        #[arg(long)]
        why: Option<String>,
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// Optional explicit attempt ID (defaults to worker's live active attempt).
        #[arg(long)]
        attempt: Option<String>,
    },
    /// Post a non-blocking progress note to the coordinator.
    Note {
        text: String,
        #[arg(long)]
        subject: Option<String>,
        /// Optional explicit attempt ID (defaults to worker's live active attempt).
        #[arg(long)]
        attempt: Option<String>,
    },
    /// Read a dependency task result, `#contract:<seq>`, verify log, or review patch slice.
    Read {
        target: String,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = 65536)]
        limit: usize,
        #[arg(long)]
        grep: Option<String>,
        /// Optional JSON dot-path selector (e.g. `items.0.path`) when reading structured task/contract data.
        #[arg(long, value_name = "JSON_PATH")]
        path: Option<String>,
        /// Optional explicit attempt ID (defaults to worker's live active attempt).
        #[arg(long)]
        attempt: Option<String>,
    },
    /// Publish or list shared interface contracts on a Run channel.
    Contract {
        /// Publish a contract entry (omit to list contracts).
        #[arg(long)]
        publish: bool,
        #[arg(long, default_value = "main")]
        channel: String,
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        data: Option<String>,
        #[arg(long)]
        attempt: Option<String>,
    },
    /// Fast zero-RPC check whether target file paths satisfy the worker role's `allowedPaths`.
    CheckPath {
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Fast zero-RPC PreToolUse hook reading tool JSON from stdin and exiting 2 on out-of-scope edits.
    GuardHook,
    /// Record idempotent pre-edit `git write-tree` / directory baseline(s) before modifying 1..N repos.
    PatchInit {
        /// Target Git repository or directory roots (defaults to worker workspace cwd).
        paths: Vec<String>,
        #[arg(long)]
        attempt: Option<String>,
    },
    /// Export unified diff across initialized/specified repos (or `--stdin`) into this attempt's `.patch` slot.
    PatchExport {
        /// Optional repository or directory roots when `patch-init` was not called beforehand.
        paths: Vec<String>,
        /// Optional comma-separated file filter restricting exported diff paths.
        #[arg(long, value_delimiter = ',')]
        files: Vec<String>,
        /// Append to existing `<attempt_id>.patch` instead of overwriting (for combining local + remote/multi-repo diffs).
        #[arg(long)]
        append: bool,
        /// Read unified diff text from stdin (e.g. `buildlink exec '...' | h2 drove worker patch-export --stdin`).
        #[arg(long, conflicts_with = "from_file")]
        stdin: bool,
        /// Import unified diff text from a local file (e.g. transferred from a remote host).
        #[arg(long = "from-file", value_name = "PATH", conflicts_with = "stdin")]
        from_file: Option<String>,
        #[arg(long)]
        attempt: Option<String>,
    },
    /// Submit task attempt completion or explicit failure to the Drove daemon gates.
    Done {
        #[arg(long, default_value = "done")]
        outcome: String,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        data: Option<String>,
        #[arg(long, value_delimiter = ',')]
        files: Vec<String>,
        #[arg(long)]
        no_retry: bool,
        /// Declare explicitly that this task required zero code/file modifications (skips `.patch` requirement).
        #[arg(long)]
        no_changes: bool,
        /// Self-reported check verdict (`passed`/`failed`/`skipped`); required by verifyMode `worker`/`both`.
        #[arg(long)]
        check_status: Option<String>,
        /// Commands run and their outcomes for the self-reported check (required when status is passed).
        #[arg(long)]
        check_summary: Option<String>,
        /// Optional explicit attempt ID (defaults to worker's live active attempt).
        #[arg(long)]
        attempt: Option<String>,
        #[arg(long)]
        spec_revision: Option<u64>,
    },
}

/// Entrypoint when invoked via `drove` binary symlink/argv[0].
pub fn main_standalone() -> i32 {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let piped = !std::io::stdout().is_terminal();
    let cli = match StandaloneCli::try_parse_from(std::env::args_os().take(1).chain(args.iter().cloned())) {
        Ok(c) => c,
        Err(e) if !e.use_stderr() || !(piped || args.iter().any(|a| a == "--json")) => e.exit(),
        Err(e) => {
            let msg = e.to_string();
            let err = RpcError::new("usage", msg.trim(), "see `drove --help`");
            eprintln!("{}", json!({"error": {"kind": err.kind, "message": err.message, "hint": err.hint}}));
            return 2;
        }
    };
    let json_mode = cli.json || piped;
    let paths = match Paths::from_env() {
        Ok(p) => p,
        Err(e) => return print_err(&e, json_mode),
    };
    let approving = matches!(&cli.cmd, Some(DroveAction::Approve { .. }));
    match execute(&paths, DroveCli { action: cli.cmd }) {
        Ok((val, human)) => {
            if json_mode {
                let _ = crate::cli::write_stdout_line(&val.to_string());
            } else {
                let _ = crate::cli::write_stdout_line(&human);
            }
            i32::from(approving && val["ok"] != true)
        }
        Err(e) => print_err(&e, json_mode),
    }
}

fn print_err(err: &RpcError, json_mode: bool) -> i32 {
    if json_mode {
        eprintln!("{}", rebase::error_json(err));
    } else {
        eprintln!("error: {}", err.message);
        let hint = rebase::human_hint(&err.hint);
        if !hint.is_empty() {
            eprintln!("hint: {hint}");
        }
    }
    err.exit_code()
}

fn call_core(paths: &Paths, method: &str, params: Value) -> Result<Value, RpcError> {
    let stream = client::connect_or_start(paths)?;
    match client::call(&stream, method, params.clone()) {
        Ok(val) => Ok(val),
        Err(err) if err.kind == "unknown_method" && crate::api::METHOD_NAMES.contains(&method) => {
            // If an older local background daemon is running without newer RPC methods, restart it once and retry.
            let _ = client::call(&stream, "server.restart", json!({}));
            std::thread::sleep(std::time::Duration::from_millis(150));
            let stream = client::connect_or_start(paths)?;
            client::call(&stream, method, params).map_err(|e| client::explain_closed(paths, e))
        }
        Err(err) => Err(client::explain_closed(paths, err)),
    }
}

fn proxy_call(
    paths: &Paths,
    on: Option<&str>,
    method: &str,
    path: &str,
    query: &str,
    body: Option<Value>,
) -> Result<Value, RpcError> {
    let mut params = json!({
        "method": method,
        "path": path,
        "query": query,
        "headers": {},
    });
    if let Some(session) = current_session_id() {
        params["headers"]["x-drove-coordinator"] = json!(session);
    }
    if let Some(m) = on {
        params["on"] = Value::String(m.to_string());
    }
    if let Some(b) = body {
        params["body"] = b;
    }
    let resp = call_core(paths, "drove.http_proxy", params)?;
    let status = resp["status"].as_u64().unwrap_or(500);
    let resp_body = resp["body"].clone();
    if status >= 400 {
        let code = resp_body["error"].as_str().unwrap_or("drove_error");
        let msg = resp_body["message"].as_str().unwrap_or("request failed");
        return Err(RpcError::new(code, msg, rebase::extra_hint(&resp_body)));
    }
    Ok(resp_body)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResolveMode {
    Read,
    Write,
}

fn current_session_id() -> Option<String> {
    std::env::var("H2_AGENT_ID")
        .ok()
        .or_else(|| std::env::var("H2_TERMINAL_ID").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn sanitize_session_filename(session: &str) -> String {
    session.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

fn current_run_file(paths: &Paths) -> PathBuf {
    paths.state.join("drove").join("current_run")
}

fn session_run_file(paths: &Paths, session: &str) -> PathBuf {
    paths.state.join("drove").join("sessions").join(format!("{}.run", sanitize_session_filename(session)))
}

fn save_current_run(paths: &Paths, run_id: &str) -> Option<String> {
    if let Some(session) = current_session_id() {
        let p = session_run_file(paths, &session);
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, run_id);
        return Some(session);
    }
    let p = current_run_file(paths);
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, run_id);
    None
}

fn normalize_dir_str(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches(['/', '\\']);
    std::fs::canonicalize(trimmed).map(|p| p.display().to_string()).unwrap_or_else(|_| trimmed.to_string())
}

fn run_matches_cwd(run: &Value, cwd_norm: &str) -> bool {
    run["cwd"].as_str().map(str::trim).filter(|s| !s.is_empty()).is_some_and(|rcwd| normalize_dir_str(rcwd) == cwd_norm)
}

fn run_matches_session(run: &Value, session_id: &str) -> bool {
    run["coordinator"]["hostSession"].as_str().map(str::trim) == Some(session_id)
}

fn format_ambiguous_runs(runs: &[&Value]) -> String {
    runs.iter()
        .take(6)
        .map(|r| {
            let id = r["id"].as_str().unwrap_or("?");
            let cwd = r["cwd"].as_str().unwrap_or("");
            let folder = cwd.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(cwd);
            if folder.is_empty() { id.to_string() } else { format!("{id} ({folder})") }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn select_run_from_list(
    runs: &[Value],
    session_id: Option<&str>,
    cwd: Option<&str>,
    saved_session_run: Option<&str>,
    saved_global_run: Option<&str>,
    mode: ResolveMode,
) -> Result<String, RpcError> {
    let run_exists = |id: &str| runs.iter().any(|r| r["id"].as_str() == Some(id));
    let active: Vec<&Value> = runs.iter().filter(|r| r["status"] == "active").collect();

    // 1. Session-scoped `drove use` / `drove plan` binding (isolated per $H2_AGENT_ID / $H2_TERMINAL_ID).
    if let Some(sid_run) = saved_session_run.map(str::trim).filter(|s| !s.is_empty())
        && (runs.is_empty() || run_exists(sid_run))
    {
        return Ok(sid_run.to_string());
    }

    // 2. Active runs owned by this coordinator session (`run.coordinator.hostSession`).
    let cwd_norm = cwd.map(str::trim).filter(|s| !s.is_empty()).map(normalize_dir_str);
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        let owned: Vec<&Value> = active.iter().copied().filter(|r| run_matches_session(r, sid)).collect();
        if owned.len() == 1 {
            if let Some(id) = owned[0]["id"].as_str() {
                return Ok(id.to_string());
            }
        } else if owned.len() > 1 {
            if let Some(ref cn) = cwd_norm {
                let by_cwd: Vec<&Value> = owned.iter().copied().filter(|r| run_matches_cwd(r, cn)).collect();
                if by_cwd.len() == 1
                    && let Some(id) = by_cwd[0]["id"].as_str()
                {
                    return Ok(id.to_string());
                }
            }
            if mode == ResolveMode::Write {
                return Err(RpcError::new(
                    "ambiguous_run",
                    format!("multiple active runs belong to session {sid}: {}", format_ambiguous_runs(&owned)),
                    "pass --run <RUN_ID> or bind one with `h2 drove use <RUN_ID>`",
                ));
            }
            if let Some(id) = owned[0]["id"].as_str() {
                return Ok(id.to_string());
            }
        }
    }

    // 3. Active runs matching current working directory.
    if let Some(ref cn) = cwd_norm {
        let by_cwd: Vec<&Value> = active.iter().copied().filter(|r| run_matches_cwd(r, cn)).collect();
        if by_cwd.len() == 1 {
            if let Some(id) = by_cwd[0]["id"].as_str() {
                return Ok(id.to_string());
            }
        } else if by_cwd.len() > 1 {
            if mode == ResolveMode::Write {
                return Err(RpcError::new(
                    "ambiguous_run",
                    format!("multiple active runs exist in this directory: {}", format_ambiguous_runs(&by_cwd)),
                    "pass --run <RUN_ID> or bind one with `h2 drove use <RUN_ID>`",
                ));
            }
            if let Some(id) = by_cwd[0]["id"].as_str() {
                return Ok(id.to_string());
            }
        }
    }

    // 4. Global active runs: allow unambiguous single active run; refuse ambiguous writes.
    if active.len() == 1
        && let Some(id) = active[0]["id"].as_str()
    {
        return Ok(id.to_string());
    }
    if active.len() > 1 {
        if mode == ResolveMode::Write {
            return Err(RpcError::new(
                "ambiguous_run",
                format!("multiple active runs exist: {}", format_ambiguous_runs(&active)),
                "pass --run <RUN_ID> or bind one with `h2 drove use <RUN_ID>`",
            ));
        }
        if let Some(gid) = saved_global_run.map(str::trim).filter(|s| !s.is_empty())
            && active.iter().any(|r| r["id"].as_str() == Some(gid))
        {
            return Ok(gid.to_string());
        }
        if let Some(id) = active[0]["id"].as_str() {
            return Ok(id.to_string());
        }
    }

    // 5. Fallback when no run is currently active.
    if let Some(gid) = saved_global_run.map(str::trim).filter(|s| !s.is_empty())
        && (runs.is_empty() || run_exists(gid))
    {
        return Ok(gid.to_string());
    }
    if let Some(ref cn) = cwd_norm
        && let Some(matched) = runs.iter().find(|r| run_matches_cwd(r, cn))
        && let Some(id) = matched["id"].as_str()
    {
        return Ok(id.to_string());
    }
    if let Some(first) = runs.first()
        && let Some(id) = first["id"].as_str()
    {
        return Ok(id.to_string());
    }
    Err(RpcError::invalid_params("no run found; pass --run <RUN_ID> or create one with `drove plan`"))
}

fn resolve_run_id(
    paths: &Paths,
    on: Option<&str>,
    explicit: Option<String>,
    mode: ResolveMode,
) -> Result<String, RpcError> {
    if let Some(r) = explicit.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        return Ok(r);
    }
    let session_id = current_session_id();
    let saved_session_run = if on.is_none() {
        session_id.as_deref().and_then(|sid| std::fs::read_to_string(session_run_file(paths, sid)).ok())
    } else {
        None
    };
    let saved_global_run =
        if on.is_none() && session_id.is_none() { std::fs::read_to_string(current_run_file(paths)).ok() } else { None };
    let cwd = if on.is_none() { std::env::current_dir().ok().map(|p| p.display().to_string()) } else { None };
    let list = proxy_call(paths, on, "GET", "/api/runs", "local=1", None)?;
    let runs = list["runs"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    select_run_from_list(
        runs,
        session_id.as_deref(),
        cwd.as_deref(),
        saved_session_run.as_deref(),
        saved_global_run.as_deref(),
        mode,
    )
}

fn resolve_task_id(
    paths: &Paths,
    on: Option<&str>,
    run_opt: Option<String>,
    task_id_or_key: &str,
    mode: ResolveMode,
) -> Result<String, RpcError> {
    if task_id_or_key.starts_with("tsk_") || task_id_or_key.starts_with("att_") || task_id_or_key.contains('/') {
        return Ok(task_id_or_key.to_string());
    }
    let run_id = resolve_run_id(paths, on, run_opt, mode)?;
    let snap = proxy_call(paths, on, "GET", &format!("/api/runs/{run_id}"), "", None)?;
    if let Some(arr) = snap["tasks"].as_array()
        && let Some(t) =
            arr.iter().find(|t| t["key"].as_str() == Some(task_id_or_key) || t["id"].as_str() == Some(task_id_or_key))
        && let Some(id) = t["id"].as_str()
    {
        return Ok(id.to_string());
    }
    Err(RpcError::invalid_params(format!("task {task_id_or_key:?} not found in run {run_id}")))
}

fn read_plan_input(file: Option<PathBuf>, use_stdin: bool) -> Result<Value, RpcError> {
    let raw = if let Some(p) = file {
        std::fs::read_to_string(&p)
            .map_err(|e| RpcError::invalid_params(format!("cannot read {}: {e}", p.display())))?
    } else if use_stdin || !std::io::stdin().is_terminal() {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| RpcError::invalid_params(format!("cannot read stdin: {e}")))?;
        s
    } else {
        return Err(RpcError::invalid_params("provide --file <PATH> or --stdin"));
    };
    parse_yaml_or_json(&raw).map_err(|e| RpcError::invalid_params(format!("invalid YAML/JSON plan: {e}")))
}

fn default_host_session(explicit: Option<String>) -> String {
    explicit
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("H2_AGENT_ID").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| std::env::var("H2_TERMINAL_ID").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "coordinator".into())
}

fn read_json_file(path: &PathBuf, consume: bool) -> Result<Value, RpcError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| RpcError::invalid_params(format!("cannot read {}: {e}", path.display())))?;
    if consume {
        let _ = std::fs::remove_file(path);
    }
    serde_json::from_str(&text)
        .map_err(|e| RpcError::invalid_params(format!("invalid JSON in {}: {e}", path.display())))
}

/// Executes `h2 drove ...` or `drove ...` and returns `(json, human_summary)`.
pub fn execute(paths: &Paths, cli: DroveCli) -> Result<(Value, String), RpcError> {
    let action = cli.action.unwrap_or(DroveAction::Status { on: None });
    match action {
        DroveAction::Candidates { run, offset, on } => coord::batch(paths, on.as_deref(), run, offset, None, None),
        DroveAction::Approve { run, file, resume, on } => {
            coord::batch(paths, on.as_deref(), run, 0, Some(file), resume)
        }
        DroveAction::AckNotice { run, notice, on } => {
            if std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
                return Err(RpcError::invalid_params("Only the coordinator may acknowledge reminders"));
            }
            let (machine, run) = coord::target(&run, on.as_deref())?;
            let res = proxy_call(
                paths,
                machine,
                "POST",
                &format!("/api/runs/{run}/ack"),
                "",
                Some(json!({"noticeId":notice})),
            )?;
            Ok((res, format!("Acknowledged {notice}")))
        }
        DroveAction::Worktrees(args) => worktrees::report(paths, args, false),
        DroveAction::Gc(args) => worktrees::gc(paths, args),
        DroveAction::Recovery(args) => worktrees::recovery(paths, args),
        DroveAction::Stats(args) => stats::report(paths, args),
        DroveAction::Recap { run, limit, since_ms, budget_bytes, on } => {
            let (machine, run) = coord::target(&run, on.as_deref())?;
            let res = proxy_call(
                paths,
                machine,
                "GET",
                &format!("/api/runs/{run}/wait"),
                &format!("now=1&recap={limit}&sinceMs={since_ms}&budgetBytes={budget_bytes}"),
                None,
            )?;
            if res["recap"] != true {
                return Err(RpcError::invalid_params("Target daemon does not support recap"));
            }
            let human = serde_json::to_string_pretty(&res).unwrap_or_default();
            Ok((res, human))
        }
        DroveAction::Status { on } => {
            let mut p = json!({});
            if let Some(m) = &on {
                p["on"] = Value::String(m.clone());
            }
            let val = call_core(paths, "drove.settings.get", p)?;
            let runs = proxy_call(paths, on.as_deref(), "GET", "/api/runs", "local=1", None)
                .ok()
                .and_then(|v| v["runs"].as_array().map(|a| a.len()))
                .unwrap_or(0);
            let port = val["webPort"].as_u64().unwrap_or(0);
            let machine = val["machine"].as_str().unwrap_or("local");
            let ai_ok = val["aiStatus"]["configured"].as_bool().unwrap_or(false);
            let magpie_on = val["config"]["magpie"]["enabled"].as_bool().unwrap_or(false);
            let roles = val["config"]["roles"]
                .as_object()
                .map(|m| m.keys().cloned().collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            let note_line = val["config"]["note"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| format!("\nnote: {}", s.chars().take(120).collect::<String>()))
                .unwrap_or_default();
            let human = format!(
                "drove on {machine}\nweb: http://127.0.0.1:{port}/\nroles: {roles}{note_line}\nruns: {runs} | ai configured: {ai_ok} | magpie quota: {}",
                if magpie_on { "on" } else { "off" }
            );
            Ok((val, human))
        }
        DroveAction::Web { run, on, no_open } => {
            let mut p = json!({ "no_open": no_open });
            if let Some(r) = run {
                p["run_id"] = Value::String(r);
            }
            if let Some(m) = on {
                p["on"] = Value::String(m);
            }
            let res = call_core(paths, "drove.web.open", p)?;
            let url = res["url"].as_str().unwrap_or("http://127.0.0.1:7799/").to_string();
            Ok((res, url))
        }
        DroveAction::Runs { trash, on } => {
            let query = if trash { "local=1&trash=1" } else { "local=1" };
            let val = proxy_call(paths, on.as_deref(), "GET", "/api/runs", query, None)?;
            let mut lines = Vec::new();
            if let Some(arr) = val["runs"].as_array() {
                for r in arr {
                    let id = r["id"].as_str().unwrap_or("?");
                    let status = r["status"].as_str().unwrap_or("?");
                    let obj = r["name"]
                        .as_str()
                        .or_else(|| r["objective"].as_str())
                        .unwrap_or("")
                        .chars()
                        .take(80)
                        .collect::<String>();
                    let tc = &r["taskCounts"];
                    let done = tc["succeeded"].as_u64().unwrap_or(0);
                    let failed = tc["failed"].as_u64().unwrap_or(0);
                    let running = tc["running"].as_u64().unwrap_or(0);
                    let total: u64 = tc.as_object().map(|m| m.values().filter_map(Value::as_u64).sum()).unwrap_or(0);
                    lines
                        .push(format!("{id:<18} {status:<9} {done}/{total} done (run={running} fail={failed})  {obj}"));
                }
            }
            let human = if lines.is_empty() {
                if trash { "no trashed runs".into() } else { "no runs".into() }
            } else {
                lines.join("\n")
            };
            Ok((val, human))
        }
        DroveAction::Roles { on } => {
            let mut p = json!({});
            if let Some(m) = on {
                p["on"] = Value::String(m);
            }
            let val = call_core(paths, "drove.settings.get", p)?;
            let roles_obj = val["config"]["roles"].clone();
            let note = val["config"]["note"].clone();
            let mut lines = Vec::new();
            if let Some(map) = roles_obj.as_object() {
                for (name, cfg) in map {
                    let primary = &cfg["primary"];
                    let p_agent = primary["agent"].as_str().unwrap_or("?");
                    let p_model = primary["model"].as_str().unwrap_or("default");
                    let access = cfg["access"].as_str().unwrap_or("writable");
                    let fb_count = cfg["fallbacks"].as_array().map(|a| a.len()).unwrap_or(0);
                    lines.push(format!("{name:<14} {access:<9} primary={p_agent}/{p_model} fallbacks={fb_count}"));
                }
            }
            if let Some(n) = note.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                lines.push(format!("note: {n}"));
            }
            let out = json!({ "roles": roles_obj, "note": note });
            Ok((out, lines.join("\n")))
        }
        DroveAction::Settings { section, compact, on } => {
            let mut p = json!({});
            if let Some(m) = on {
                p["on"] = Value::String(m);
            }
            let val = call_core(paths, "drove.settings.get", p)?;
            format_settings_output(val, section.as_deref(), compact)
        }
        DroveAction::SettingsSet { file, on, consume } => {
            let mut p = read_json_file(&file, consume)?;
            if let Some(m) = on
                && let Some(obj) = p.as_object_mut()
            {
                obj.insert("on".into(), Value::String(m));
            }
            let val = call_core(paths, "drove.settings.set", p)?;
            Ok((val, "drove settings updated".into()))
        }
        DroveAction::Probe { on, refresh } => {
            let mut p = json!({ "refresh": refresh });
            if let Some(m) = on {
                p["on"] = Value::String(m);
            }
            let val = call_core(paths, "drove.probe", p)?;
            let mut lines = Vec::new();
            if let Some(arr) = val["agents"].as_array() {
                for a in arr {
                    let id = a["id"].as_str().unwrap_or("?");
                    let inst = a["installed"].as_bool().unwrap_or(false);
                    let models = a["models"].as_array().map(|m| m.len()).unwrap_or(0);
                    let err = a["error"].as_str().map(str::trim).filter(|s| !s.is_empty());
                    if let Some(e) = err {
                        let summary = e.lines().next().unwrap_or(e);
                        lines.push(format!("{id:<14} installed={inst:<5} models={models:<3} error={summary}"));
                    } else {
                        lines.push(format!("{id:<14} installed={inst:<5} models={models}"));
                    }
                }
            }
            Ok((val, lines.join("\n")))
        }
        DroveAction::AiTest { file, url, model, on, consume } => {
            let mut p = match file {
                Some(f) => read_json_file(&f, consume)?,
                None => json!({}),
            };
            if let Some(u) = url {
                p["baseUrl"] = Value::String(u);
            }
            if let Some(m) = model {
                p["model"] = Value::String(m);
            }
            if let Some(m) = on {
                p["on"] = Value::String(m);
            }
            let val = call_core(paths, "drove.ai.test", p)?;
            let ok = val["ok"].as_bool().unwrap_or(false);
            let human = if ok {
                format!(
                    "AI OK ({} ms) model={}",
                    val["latencyMs"].as_u64().unwrap_or(0),
                    val["discoveredModel"].as_str().unwrap_or("?")
                )
            } else {
                format!("AI FAILED: {}", val["error"].as_str().unwrap_or("unknown"))
            };
            Ok((val, human))
        }
        DroveAction::RolesAiConfig { file, mode, instruction, apply, dry_run, language, on, consume } => {
            if file.is_none() && !apply && !dry_run {
                return Err(RpcError::new(
                    "invalid_params",
                    "roles-ai-config invokes the AI model to reconfigure drove roles; pass --dry-run to preview or --apply to write changes",
                    "to inspect current roles read-only, run `h2 drove roles` (or `h2 drove settings`)",
                ));
            }
            let mut p = match file {
                Some(f) => read_json_file(&f, consume)?,
                None => json!({}),
            };
            if let Some(md) = mode {
                p["mode"] = Value::String(md);
            }
            if let Some(inst) = instruction {
                p["instruction"] = Value::String(inst);
            }
            if dry_run {
                p["apply"] = Value::Bool(false);
            } else if apply {
                p["apply"] = Value::Bool(true);
            }
            if let Some(lang) = language {
                p["language"] = Value::String(lang);
            }
            if let Some(m) = on {
                p["on"] = Value::String(m);
            }
            let val = call_core(paths, "drove.roles.ai_configure", p)?;
            let ok = val["ok"].as_bool().unwrap_or(false);
            let human = if ok {
                format!(
                    "AI roles configured ({} ms, model={}): {}",
                    val["latencyMs"].as_u64().unwrap_or(0),
                    val["modelUsed"].as_str().unwrap_or("?"),
                    val["rationale"].as_str().unwrap_or("done")
                )
            } else {
                format!("AI roles config failed: {}", val["error"].as_str().unwrap_or("unknown"))
            };
            Ok((val, human))
        }
        DroveAction::MagpieTest { url, on } => {
            let mut p = json!({});
            if let Some(u) = url {
                p["gatewayUrl"] = Value::String(u);
            }
            if let Some(m) = on {
                p["on"] = Value::String(m);
            }
            let val = call_core(paths, "drove.magpie.test", p)?;
            let ok = val["ok"].as_bool().unwrap_or(false);
            let human = if ok {
                format!(
                    "Magpie OK at {} ({} cards)",
                    val["gatewayUrl"].as_str().unwrap_or("?"),
                    val["cardsCount"].as_u64().unwrap_or(0)
                )
            } else {
                format!(
                    "Magpie FAILED at {}: {}",
                    val["gatewayUrl"].as_str().unwrap_or("?"),
                    val["error"].as_str().unwrap_or("unknown")
                )
            };
            Ok((val, human))
        }
        DroveAction::Use { run_id } => {
            let bound_session = save_current_run(paths, &run_id);
            let scope = bound_session.as_deref().unwrap_or("global");
            let human = match &bound_session {
                Some(s) => format!("using run {run_id} (session {s})"),
                None => format!("using run {run_id}"),
            };
            Ok((json!({ "ok": true, "runId": run_id, "scope": scope }), human))
        }
        DroveAction::Plan { dry_run, file, stdin, objective, cwd, max_concurrency, verify, session, on } => {
            let parsed = read_plan_input(file, stdin)?;
            let cwd_resolved =
                cwd.or_else(|| parsed.get("cwd").and_then(Value::as_str).map(String::from)).unwrap_or_else(|| {
                    std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| ".".into())
                });
            let obj = objective
                .or_else(|| parsed.get("objective").and_then(Value::as_str).map(String::from))
                .unwrap_or_else(|| format!("Drove run in {cwd_resolved}"));
            let mc =
                max_concurrency.map(|v| json!(v)).or_else(|| parsed.get("maxConcurrency").cloned()).unwrap_or(json!(4));
            let tasks_val = if parsed.is_array() {
                json!({ "tasks": parsed })
            } else if let Some(t) = parsed.get("tasks") {
                json!({ "tasks": t })
            } else {
                return Err(RpcError::invalid_params("plan YAML/JSON must contain a `tasks` array"));
            };

            let mut run_body = json!({
                "hostSession": default_host_session(session),
                "objective": obj,
                "cwd": cwd_resolved,
                "maxConcurrency": mc,
            });
            if let Some(v) = verify.map(Value::String).or_else(|| parsed.get("verify").cloned()) {
                run_body["verify"] = v;
            }
            if let Some(g) = parsed.get("goal") {
                run_body["goal"] = g.clone();
            }
            for key in ["verifyPolicy", "verifyConvergence"] {
                if let Some(v) = parsed.get(key) {
                    run_body[key] = v.clone();
                }
            }
            if let Some(b) = parsed.get("budget") {
                run_body["budget"] = b.clone();
            }

            run_body["tasks"] = tasks_val["tasks"].clone();
            run_body["dryRun"] = json!(dry_run);
            // Older daemons ignore unknown goal fields. Never let them start an unrestricted review.
            let endpoint =
                if run_body["goal"]["reviewerAccess"] == "restricted" { "/api/restricted-plans" } else { "/api/plans" };
            let out = proxy_call(paths, on.as_deref(), "POST", endpoint, "", Some(run_body))?;
            let tasks = out["tasks"].as_array().ok_or_else(|| RpcError::internal("invalid plan response"))?;
            let mut human = if dry_run {
                let mut text = format!("validated {} task(s), no run created", tasks.len());
                for t in tasks {
                    let deps = t["deps"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ");
                    text.push_str(&format!("\n  {}", t["key"].as_str().unwrap_or("?")));
                    if !deps.is_empty() {
                        text.push_str(&format!(" <- {deps}"));
                    }
                }
                for w in out["warnings"].as_array().into_iter().flatten() {
                    let keys = w["taskKeys"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ");
                    text.push_str(&format!(
                        "\n  warning [{}]: {} (task{}: {keys})",
                        w["kind"].as_str().unwrap_or("?"),
                        w["detail"].as_str().unwrap_or(""),
                        if keys.contains(',') { "s" } else { "" }
                    ));
                }
                text
            } else {
                let id = out["run"]["id"].as_str().ok_or_else(|| RpcError::internal("missing plan run ID"))?;
                if on.is_none() {
                    save_current_run(paths, id);
                }
                format!("started run {id} with {} task(s)", tasks.len())
            };
            if let Some(w) = out["worktreeWarning"].as_str() {
                human.push_str(&format!("\n{w}"));
            }
            Ok((out, human))
        }
        DroveAction::Add {
            run,
            file,
            stdin,
            key,
            title,
            change,
            role,
            deps,
            verify,
            worktree,
            fork_from,
            channels,
            on,
        } => {
            let run_id = resolve_run_id(paths, on.as_deref(), run, ResolveMode::Write)?;
            let mut body = if file.is_some() || stdin {
                let parsed = read_plan_input(file, stdin)?;
                if parsed.is_array() {
                    json!({ "tasks": parsed })
                } else if parsed.get("tasks").is_some() {
                    parsed
                } else {
                    json!({ "tasks": [parsed] })
                }
            } else {
                let k = key.ok_or_else(|| RpcError::invalid_params("provide --file/--stdin or --key + --change"))?;
                let ch = change.unwrap_or_else(|| title.clone().unwrap_or_else(|| k.clone()));
                let mut t = json!({
                    "key": k,
                    "title": title.unwrap_or_else(|| k.clone()),
                    "spec": {
                        "target": "workspace",
                        "change": ch,
                        "acceptance": "Complete task cleanly",
                        "verify": verify,
                    },
                    "deps": deps,
                    "isolation": if worktree { "worktree" } else { "none" },
                });
                if let Some(r) = role {
                    t["assign"] = json!({ "role": r });
                }
                if let Some(fk) = fork_from {
                    t["forkFrom"] = Value::String(fk);
                }
                if !channels.is_empty() {
                    t["channels"] = json!(channels);
                }
                json!({ "tasks": [t] })
            };
            if let Some(obj) = body.as_object_mut()
                && !obj.contains_key("hostSession")
            {
                obj.insert("hostSession".into(), Value::String(default_host_session(None)));
            }
            let res = proxy_call(paths, on.as_deref(), "POST", &format!("/api/runs/{run_id}/tasks"), "", Some(body))?;
            let n = res["tasks"].as_array().map(|a| a.len()).unwrap_or(0);
            let mut human = format!("added {n} task(s) to {run_id}");
            if let Some(w) = res["worktreeWarning"].as_str() {
                human.push_str(&format!("\n{w}"));
            }
            Ok((res, human))
        }
        DroveAction::Quick(args) => launch::quick(paths, args),
        DroveAction::Explore(args) => launch::explore(paths, args),
        DroveAction::Wait { run_pos, run, timeout, now, since_seq, on_task_done, full, compact: _, on } => {
            let run_id = resolve_run_id(paths, on.as_deref(), run.or(run_pos), ResolveMode::Read)?;
            let res = if now {
                let query = format!("now=1&compact={}&sinceSeq={since_seq}", !full);
                proxy_call(paths, on.as_deref(), "GET", &format!("/api/runs/{run_id}/wait"), &query, None)?
            } else {
                wait_loop(paths, on.as_deref(), &run_id, timeout, since_seq, !full, on_task_done)?
            };
            let human = format_wait_human(&run_id, &res);
            Ok((res, human))
        }
        DroveAction::Inbox { run_pos, run, on } => {
            let run_id = resolve_run_id(paths, on.as_deref(), run.or(run_pos), ResolveMode::Read)?;
            let res = proxy_call(paths, on.as_deref(), "GET", &format!("/api/runs/{run_id}/inbox"), "", None)?;
            let human = format_inbox_human(&run_id, &res);
            Ok((res, human))
        }
        DroveAction::Show { id, run, full, compact: _, on } => {
            let target = match run.or(id) {
                Some(x) => x,
                None => resolve_run_id(paths, on.as_deref(), None, ResolveMode::Read)?,
            };
            let res = if target.starts_with("msg_") {
                proxy_call(paths, on.as_deref(), "GET", &format!("/api/messages/{target}"), "", None)?
            } else if target.starts_with("tsk_") {
                proxy_call(paths, on.as_deref(), "GET", &format!("/api/tasks/{target}/inspect"), "", None)?
            } else {
                let raw = proxy_call(paths, on.as_deref(), "GET", &format!("/api/runs/{target}"), "", None)?;
                if full { raw } else { compact_show_snapshot(raw) }
            };
            let human = serde_json::to_string_pretty(&res).unwrap_or_else(|_| res.to_string());
            Ok((res, human))
        }
        DroveAction::Ack { message_id, on } => {
            let res = proxy_call(
                paths,
                on.as_deref(),
                "POST",
                &format!("/api/messages/{message_id}/ack"),
                "",
                Some(json!({})),
            )?;
            Ok((res, format!("acknowledged {message_id}")))
        }
        DroveAction::Reply { message_id, body, on } => {
            let res = proxy_call(
                paths,
                on.as_deref(),
                "POST",
                &format!("/api/messages/{message_id}/reply"),
                "",
                Some(json!({ "body": body })),
            )?;
            Ok((res, format!("replied to {message_id}")))
        }
        DroveAction::Send { task, text, interrupt, kind, target_version, run, on } => {
            let tid = resolve_task_id(paths, on.as_deref(), run, &task, ResolveMode::Write)?;
            let mut body = json!({ "text": text, "interrupt": interrupt });
            if let Some(k) = kind {
                body["kind"] = json!(k);
            }
            if let Some(v) = target_version {
                body["targetVersion"] = json!(v);
            }
            let res = proxy_call(paths, on.as_deref(), "POST", &format!("/api/tasks/{tid}/send"), "", Some(body))?;
            Ok((res, format!("sent message to {tid}")))
        }
        DroveAction::Diff { task, run, live, all, attempt, on } => {
            if std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
                return Err(RpcError::invalid_params("Only the coordinator can inspect task deliveries"));
            }
            let on = on.as_deref();
            if all {
                let id = resolve_run_id(paths, on, run, ResolveMode::Read)?;
                let res = proxy_call(paths, on, "GET", &format!("/api/runs/{id}/diff"), "", None)?;
                let mut human = format!("{id}  LIVE worktrees (path overlap is a warning only)");
                for row in res["tasks"].as_array().into_iter().flatten() {
                    human.push_str(&format!(
                        "\n{}  {}  {}  {}  {}",
                        row["key"].as_str().unwrap_or(""),
                        row["workerId"].as_str().unwrap_or(""),
                        row["status"].as_str().unwrap_or(""),
                        row["worktree"].as_str().unwrap_or(""),
                        row["candidate"].as_str().unwrap_or("")
                    ));
                    if row["truncated"] == true {
                        human.push_str(" [file list truncated]");
                    }
                    for field in ["files", "ownerOverlap", "workerOverlap", "error"] {
                        if !row[field].is_null() && !row[field].as_array().is_some_and(Vec::is_empty) {
                            human.push_str(&format!("\n  {field}: {}", row[field]));
                        }
                    }
                }
                return Ok((res, human));
            }
            let task = task.ok_or_else(|| RpcError::invalid_params("provide TASK or --all"))?;
            let tid = resolve_task_id(paths, on, run, &task, ResolveMode::Read)?;
            let query = if let Some(a) = attempt.as_deref() {
                let trimmed = a.trim();
                if !trimmed.is_empty()
                    && !trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                {
                    return Err(RpcError::invalid_params("--attempt must be an attempt ID (letters, digits, _ - .)"));
                }
                if trimmed.is_empty() { "attempt=".to_string() } else { format!("attempt={trimmed}") }
            } else if live {
                "live=1".to_string()
            } else {
                String::new()
            };
            let res = proxy_call(paths, on, "GET", &format!("/api/tasks/{tid}/diff"), &query, None)?;
            if live && res["live"] != true {
                return Err(RpcError::new(
                    "unavailable",
                    "The daemon did not return a live diff",
                    "upgrade the target daemon",
                ));
            }
            let d = &res["delivery"];
            let label = if live {
                "LIVE (unverified)".to_string()
            } else if res["mode"] == "round" {
                format!(
                    "ROUND attempt={} start={}",
                    res["attemptId"].as_str().unwrap_or(""),
                    res["roundBaseTree"].as_str().or_else(|| res["roundBaseCommit"].as_str()).unwrap_or("")
                )
            } else if res["mode"] == "cumulative" {
                format!(
                    "CUMULATIVE ONLY attempt={} ({})",
                    res["attemptId"].as_str().unwrap_or(""),
                    res["reason"].as_str().unwrap_or("round diff unavailable")
                )
            } else {
                d["candidate"]["commit"].as_str().or_else(|| d["providerHash"].as_str()).unwrap_or("").to_string()
            };
            let mut human = format!(
                "{tid}  {label}  {}\n{}",
                d["worktree"].as_str().unwrap_or(""),
                res["patch"].as_str().unwrap_or("")
            );
            if res["truncated"] == true {
                human.push_str("\n[patch truncated]");
            }
            Ok((res, human))
        }
        op @ (DroveAction::Merge(_) | DroveAction::Merged { .. } | DroveAction::Reject { .. }) => {
            if std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
                return Err(RpcError::invalid_params("Only the coordinator can manage task deliveries"));
            }
            let (action, target, mut body) = match op {
                DroveAction::Merge(target) => ("merge", target, json!({})),
                DroveAction::Merged { target, commit } => ("merged", target, json!({"commit":commit})),
                DroveAction::Reject { target, reason } => ("reject", target, json!({"reason":reason})),
                _ => unreachable!(),
            };
            let CandidateArgs { task, run, on, candidate } = target;
            body["candidate"] = json!(candidate);
            let tid = resolve_task_id(paths, on.as_deref(), run, &task, ResolveMode::Write)?;
            let res = proxy_call(paths, on.as_deref(), "POST", &format!("/api/tasks/{tid}/{action}"), "", Some(body))?;
            let outcome = if res["delivery"]["landed"]["worktreeApplied"] == true {
                "applied as unstaged changes, HEAD and index unchanged"
            } else if res["worktreeReverted"] == true {
                "undid working-tree changes, HEAD and index unchanged"
            } else {
                res["delivery"]["landed"]["landedCommit"]
                    .as_str()
                    .or_else(|| res["revertCommit"].as_str())
                    .unwrap_or("")
            };
            let mut human = format!("{action} {tid} {outcome}");
            if let Some(keys) = res["invalidated"].as_array().filter(|keys| !keys.is_empty()) {
                human.push_str(&format!(
                    "  invalidated={}",
                    keys.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")
                ));
            }
            Ok((res, human))
        }
        DroveAction::Inspect(a) => inspect::run_inspect(paths, &a),
        DroveAction::Rollback(a) => {
            rollback::run_rollback(paths, a.task, a.run, a.on, a.candidate, a.dry_run, a.expected_tree)
        }
        DroveAction::Rebase(a) => rebase::run_rebase(paths, a),
        DroveAction::Takeover(a) => {
            takeover::run_takeover(paths, &a.task, a.release, a.token, a.candidate, a.run, a.on)
        }
        DroveAction::Verify(a) => takeover::run_verify(paths, &a),
        DroveAction::RevertRound(a) => revert_round::run_revert_round(paths, &a),
        DroveAction::Retry {
            task,
            from_attempt,
            hint,
            role,
            agent,
            model,
            effort,
            review_agent,
            review_model,
            no_review,
            fresh,
            user_override,
            override_reason,
            run,
            on,
        } => {
            let (machine, task) = coord::target(&task, on.as_deref())?;
            let (machine, run) = if let Some(run) = &run {
                let (machine, id) = coord::target(run, machine)?;
                (machine, Some(id.to_string()))
            } else {
                (machine, None)
            };
            let from_attempt = from_attempt.as_deref().map(|id| coord::local_id(id, machine)).transpose()?;
            let route = if from_attempt.is_some() { "retry-attempt" } else { "retry" };
            let tid = resolve_task_id(paths, machine, run, task, ResolveMode::Write)?;
            let tid = coord::local_id(&tid, machine)?;
            let res = proxy_call(
                paths,
                machine,
                "POST",
                &format!("/api/tasks/{tid}/{route}"),
                "",
                Some(json!({
                    "hint": hint,
                    "fromAttempt":from_attempt,
                    "role": role,
                    "agent": agent,
                    "model": model,
                    "effort": effort,
                    "reviewAgent": review_agent,
                    "reviewModel": review_model,
                    "noReview": no_review,
                    "fresh": fresh,
                    "userOverride": user_override,
                    "overrideReason": override_reason,
                })),
            )?;
            let stage_note = match res["reviewCircuit"]["stage"].as_str() {
                Some("post_handoff_review") if user_override => {
                    let n = res["reviewCircuit"]["userOverrides"].as_u64().unwrap_or(1);
                    format!(" [user-override #{n} · single review pass]")
                }
                Some("post_handoff_review") => " [post-handoff final review 1/1]".into(),
                _ => String::new(),
            };
            Ok((res, format!("retried {tid}{stage_note}")))
        }
        DroveAction::Route { task, role, agent, model, effort, worker, in_place, run, on } => {
            let tid = resolve_task_id(paths, on.as_deref(), run, &task, ResolveMode::Write)?;
            let res = proxy_call(
                paths,
                on.as_deref(),
                "PUT",
                &format!("/api/tasks/{tid}/assign"),
                "",
                Some(json!({
                    "role": role,
                    "agent": agent,
                    "model": model,
                    "effort": effort,
                    "worker": worker,
                    "inPlace": in_place,
                })),
            )?;
            let label = if in_place { "switched live worker model in place on" } else { "updated assignment on" };
            Ok((res, format!("{label} {tid}")))
        }
        DroveAction::Edit {
            task,
            file,
            stdin,
            title,
            target,
            change,
            acceptance,
            constraints,
            ownership,
            verify,
            deps,
            clear_deps,
            role,
            worktree,
            no_worktree,
            timeout,
            no_review,
            run,
            on,
        } => {
            let tid = resolve_task_id(paths, on.as_deref(), run, &task, ResolveMode::Write)?;
            let mut patch = if file.is_some() || stdin { read_plan_input(file, stdin)? } else { json!({}) };
            let obj = patch
                .as_object_mut()
                .ok_or_else(|| RpcError::invalid_params("edit patch must be a JSON/YAML object"))?;
            if let Some(t) = title {
                obj.insert("title".into(), Value::String(t));
            }
            if let Some(t) = target {
                obj.insert("target".into(), Value::String(t));
            }
            if let Some(c) = change {
                obj.insert("change".into(), Value::String(c));
            }
            if let Some(a) = acceptance {
                obj.insert("acceptance".into(), Value::String(a));
            }
            if let Some(c) = constraints {
                obj.insert("constraints".into(), Value::String(c));
            }
            if let Some(o) = ownership {
                obj.insert("ownership".into(), Value::String(o));
            }
            if let Some(v) = verify {
                obj.insert("verify".into(), if v.trim().is_empty() { Value::Null } else { Value::String(v) });
            }
            if clear_deps {
                obj.insert("deps".into(), json!([]));
            } else if let Some(d) = deps {
                obj.insert("deps".into(), json!(d));
            }
            if let Some(r) = role {
                obj.insert("role".into(), Value::String(r));
            }
            if worktree {
                obj.insert("isolation".into(), Value::String("worktree".into()));
            } else if no_worktree {
                obj.insert("isolation".into(), Value::String("none".into()));
            }
            if let Some(sec) = timeout {
                obj.insert("timeoutSec".into(), json!(sec));
            }
            if no_review {
                obj.insert("noReview".into(), Value::Bool(true));
            }
            let res = proxy_call(paths, on.as_deref(), "PATCH", &format!("/api/tasks/{tid}"), "", Some(patch))?;
            Ok((res, format!("edited task {tid}")))
        }
        DroveAction::Cancel { target, skip_ok, run, on } => {
            if let Some(tgt) = target {
                if tgt.starts_with("run_") {
                    let res = proxy_call(
                        paths,
                        on.as_deref(),
                        "POST",
                        &format!("/api/runs/{tgt}/cancel"),
                        "",
                        Some(json!({})),
                    )?;
                    return Ok((res, format!("cancelled run {tgt}")));
                }
                let tid = resolve_task_id(paths, on.as_deref(), run, &tgt, ResolveMode::Write)?;
                let res = proxy_call(
                    paths,
                    on.as_deref(),
                    "POST",
                    &format!("/api/tasks/{tid}/cancel"),
                    "",
                    Some(json!({ "skipOk": skip_ok })),
                )?;
                return Ok((res, format!("cancelled task {tid}")));
            }
            let run_id = resolve_run_id(paths, on.as_deref(), run, ResolveMode::Write)?;
            let res =
                proxy_call(paths, on.as_deref(), "POST", &format!("/api/runs/{run_id}/cancel"), "", Some(json!({})))?;
            Ok((res, format!("cancelled run {run_id}")))
        }
        DroveAction::Complete { run_pos, run, summary, force, on } => {
            let run_id = resolve_run_id(paths, on.as_deref(), run.or(run_pos), ResolveMode::Write)?;
            let res = proxy_call(
                paths,
                on.as_deref(),
                "POST",
                &format!("/api/runs/{run_id}/complete"),
                "",
                Some(json!({ "summary": summary, "force": force })),
            )?;
            let summary = if res["repairing"] == true {
                let key = res["repairTask"]["key"].as_str().unwrap_or("auto-repair");
                format!("run {run_id} verification failed, started repair task {key}")
            } else {
                format!("completed run {run_id}")
            };
            Ok((res, summary))
        }
        DroveAction::Pause { run_pos, run, on } => {
            let run_id = resolve_run_id(paths, on.as_deref(), run.or(run_pos), ResolveMode::Write)?;
            let res =
                proxy_call(paths, on.as_deref(), "POST", &format!("/api/runs/{run_id}/pause"), "", Some(json!({})))?;
            Ok((res, format!("paused {run_id}")))
        }
        DroveAction::Resume { run_pos, run, on, takeover } => {
            let run_id = resolve_run_id(paths, on.as_deref(), run.or(run_pos), ResolveMode::Write)?;
            let op = if takeover {
                if std::env::var_os("H2_DROVE_WORKER_ID").is_some()
                    || on.is_some()
                    || run_id.contains('/')
                    || current_session_id().is_none()
                {
                    return Err(RpcError::invalid_params("Takeover requires a live local coordinator session"));
                }
                "takeover"
            } else {
                "resume"
            };
            let res =
                proxy_call(paths, on.as_deref(), "POST", &format!("/api/runs/{run_id}/{op}"), "", Some(json!({})))?;
            Ok((res, format!("resumed {run_id}")))
        }
        DroveAction::Worker { action } => execute_worker_action(action),
        DroveAction::Install { target } => install_skills(paths, target),
    }
}

const WAIT_RECONNECT_BUDGET: Duration = Duration::from_secs(15);

fn format_settings_output(val: Value, section: Option<&str>, compact: bool) -> Result<(Value, String), RpcError> {
    let summarize_agent = |a: &Value| {
        json!({
            "id": a["id"],
            "installed": a["installed"],
            "defaultModel": a["defaultModel"],
            "modelCount": a["models"].as_array().map(|m| m.len()).unwrap_or(0),
            "effortCount": a["efforts"].as_array().map(|e| e.len()).unwrap_or(0),
        })
    };
    let probed_root = if val["agents"].is_object() { &val["agents"] } else { &val["probed"] };
    let out = if let Some(sec) = section.map(str::trim).filter(|s| !s.is_empty()) {
        match sec.to_ascii_lowercase().as_str() {
            "roles" => json!({
                "roles": val["config"]["roles"],
                "note": val["config"]["note"],
            }),
            "agents" => {
                let agents = if compact {
                    Value::Array(
                        probed_root["agents"]
                            .as_array()
                            .map(|arr| arr.iter().map(summarize_agent).collect())
                            .unwrap_or_default(),
                    )
                } else {
                    probed_root["agents"].clone()
                };
                json!({
                    "probedAt": probed_root["probedAt"],
                    "fullProbe": probed_root["fullProbe"],
                    "agents": agents,
                })
            }
            "ai" => json!({
                "ai": val["config"]["ai"],
                "aiStatus": val["aiStatus"],
            }),
            "magpie" => json!({
                "magpie": val["config"]["magpie"],
            }),
            "config" => val["config"].clone(),
            other => {
                return Err(RpcError::invalid_params(format!(
                    "unknown --section {other:?}; expected one of: roles, agents, ai, magpie, config"
                )));
            }
        }
    } else if compact {
        let mut roles_compact = serde_json::Map::new();
        if let Some(map) = val["config"]["roles"].as_object() {
            for (k, v) in map {
                roles_compact.insert(
                    k.clone(),
                    json!({
                        "access": v["access"],
                        "primary": v["primary"],
                        "fallbackCount": v["fallbacks"].as_array().map(|a| a.len()).unwrap_or(0),
                    }),
                );
            }
        }
        let installed_agents: Vec<Value> = probed_root["agents"]
            .as_array()
            .map(|arr| arr.iter().filter(|a| a["installed"] == true).map(summarize_agent).collect())
            .unwrap_or_default();
        json!({
            "machine": val["machine"],
            "webPort": val["webPort"],
            "maxConcurrencyDefault": val["config"]["maxConcurrencyDefault"],
            "note": val["config"]["note"],
            "roles": Value::Object(roles_compact),
            "installedAgents": installed_agents,
            "aiStatus": {
                "configured": val["aiStatus"]["configured"],
                "model": val["aiStatus"]["model"],
            },
            "magpieEnabled": val["config"]["magpie"]["enabled"],
        })
    } else {
        val
    };
    let human = serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string());
    Ok((out, human))
}

fn compact_show_snapshot(mut snap: Value) -> Value {
    let mut review_verdicts = Vec::new();
    let mut review_circuits = Vec::new();
    let mut any_failed = false;
    let mut any_circuit_attention = false;
    if let Some(tasks) = snap.get_mut("tasks").and_then(Value::as_array_mut) {
        for task in tasks.iter_mut() {
            if task["status"] == "failed" {
                any_failed = true;
            }
            if let Some(rc) = task.get("reviewCircuit").and_then(Value::as_object) {
                let stage = rc.get("stage").and_then(Value::as_str).unwrap_or("");
                let status = task["status"].as_str().unwrap_or("");
                let stale_post_handoff = stage == "post_handoff_review" && status == "succeeded";
                if status != "cancelled"
                    && !stale_post_handoff
                    && matches!(stage, "handoff_to_coordinator" | "post_handoff_review" | "awaiting_user_decision")
                {
                    if matches!(stage, "handoff_to_coordinator" | "awaiting_user_decision") {
                        any_circuit_attention = true;
                    }
                    review_circuits.push(json!({
                        "taskId": task["id"],
                        "taskKey": task["key"],
                        "stage": stage,
                        "reviewRounds": rc.get("reviewRounds").cloned().unwrap_or(json!(0)),
                        "maxNormalRounds": rc.get("maxNormalRounds").cloned().unwrap_or(json!(2)),
                        "handoffToCoordinator": rc.get("handoffToCoordinator").cloned().unwrap_or(json!(false)),
                        "postHandoffReviewUsed": rc.get("postHandoffReviewUsed").cloned().unwrap_or(json!(false)),
                        "awaitingUserDecision": rc.get("awaitingUserDecision").cloned().unwrap_or(json!(false)),
                    }));
                }
            }
            if let Some(data) = task.get("result").and_then(|r| r.get("data")).and_then(Value::as_object) {
                let raw_verdict = data
                    .get("review_status")
                    .or_else(|| data.get("reviewStatus"))
                    .or_else(|| data.get("verdict"))
                    .and_then(Value::as_str);
                if let Some(v) = raw_verdict {
                    let norm = v.trim().to_ascii_lowercase();
                    if matches!(norm.as_str(), "changes_requested" | "request_changes" | "rejected" | "needs_changes") {
                        review_verdicts.push(json!({
                            "taskId": task["id"],
                            "taskKey": task["key"],
                            "verdict": v,
                        }));
                    }
                }
            }
            if let Some(obj) = task.as_object_mut() {
                // Keep essential run/task status, assign, result, isolation, reviewCircuit fields while stripping bulky spec text.
                obj.remove("spec");
            }
        }
    }
    let pending_msgs = snap["messages"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|m| m["needsAction"] == true && m["handledAt"].is_null()));
    let needs_attention = pending_msgs || any_failed || !review_verdicts.is_empty() || any_circuit_attention;
    let briefing_headline = snap["run"]["briefing"]["headline"].as_str().map(String::from);
    if let Some(obj) = snap.as_object_mut() {
        obj.insert("needsAttention".into(), Value::Bool(needs_attention));
        if let Some(hl) = briefing_headline {
            obj.insert("briefingHeadline".into(), Value::String(hl));
        }
        if !review_verdicts.is_empty() {
            obj.insert("reviewVerdicts".into(), Value::Array(review_verdicts));
        }
        if !review_circuits.is_empty() {
            obj.insert("reviewCircuits".into(), Value::Array(review_circuits));
        }
    }
    snap
}

mod coord;
mod inspect;
mod launch;
mod rebase;
mod revert_round;
mod rollback;
mod stats;
mod takeover;
mod worktrees;
use coord::format_inbox_human;
use coord::{format_wait_human, wait_loop};

fn execute_worker_action(action: WorkerAction) -> Result<(Value, String), RpcError> {
    match &action {
        WorkerAction::CheckPath { paths } => return super::worker_patch::execute_worker_check_path(paths),
        WorkerAction::GuardHook => return super::worker_patch::execute_worker_guard_hook(),
        WorkerAction::PatchInit { paths, attempt: Some(att) } if !att.trim().is_empty() => {
            return super::worker_patch::execute_patch_init(att, paths);
        }
        WorkerAction::PatchExport { paths, files, append, stdin, from_file, attempt: Some(att) }
            if !att.trim().is_empty() =>
        {
            return super::worker_patch::execute_patch_export_full(
                att,
                paths,
                files,
                &[],
                *append,
                *stdin,
                from_file.as_deref(),
            );
        }
        _ => {}
    }
    let url = std::env::var("H2_DROVE_URL")
        .map_err(|_| RpcError::invalid_params("H2_DROVE_URL is not set (must be run inside a Drove worker)"))?;
    let tok = std::env::var("H2_DROVE_WORKER_TOKEN")
        .or_else(|_| std::env::var("H2_DROVE_WORKER_TICKET"))
        .map_err(|_| RpcError::invalid_params("H2_DROVE_WORKER_TOKEN is not set"))?;
    let wid = std::env::var("H2_DROVE_WORKER_ID").unwrap_or_default();
    let env_att = std::env::var("H2_DROVE_ATTEMPT_ID").unwrap_or_default();

    // Returns `(attempt_id, is_explicit)`. When `--attempt` is omitted, dynamically resolve the
    // worker's active attempt via `/api/worker/context` (falling back to env attempt + workerId
    // which the daemon also resolves dynamically to the worker's active attempt).
    let resolve_attempt = |explicit: Option<String>| -> Result<(String, bool), RpcError> {
        if let Some(a) = explicit.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            return Ok((a, true));
        }
        if !wid.is_empty()
            && let Ok(ctx) = worker_http_post(&url, &tok, "/api/worker/context", &json!({ "workerId": wid }))
            && let Some(a) = ctx["currentAttempt"].as_str()
            && !a.is_empty()
        {
            return Ok((a.to_string(), false));
        }
        Ok((env_att.clone(), false))
    };

    let attach_worker_meta = |body: &mut Value, att_id: String, explicit: bool| {
        if !wid.is_empty() {
            body["workerId"] = Value::String(wid.clone());
        }
        if !att_id.is_empty() {
            body["attemptId"] = Value::String(att_id);
        }
        if explicit {
            body["explicitAttempt"] = Value::Bool(true);
        }
    };

    match action {
        WorkerAction::Context => {
            let mut body = json!({});
            if !wid.is_empty() {
                body["workerId"] = Value::String(wid.clone());
            }
            if !env_att.is_empty() {
                body["attemptId"] = Value::String(env_att.clone());
            }
            let val = worker_http_post(&url, &tok, "/api/worker/context", &body)?;
            Ok((val.clone(), serde_json::to_string_pretty(&val).unwrap_or_default()))
        }
        WorkerAction::Inbox { attempt } => {
            let (att_id, explicit) = resolve_attempt(attempt)?;
            let mut body = json!({});
            attach_worker_meta(&mut body, att_id, explicit);
            let val = worker_http_post(&url, &tok, "/api/worker/inbox", &body)?;
            Ok((val.clone(), serde_json::to_string_pretty(&val).unwrap_or_default()))
        }
        WorkerAction::Ask { question, options, recommend, why, timeout, attempt } => {
            let (att_id, explicit) = resolve_attempt(attempt)?;
            let mut body = json!({
                "question": question,
                "timeoutSec": timeout,
            });
            attach_worker_meta(&mut body, att_id, explicit);
            if !options.is_empty() {
                body["options"] = json!(options);
            }
            if let Some(r) = recommend {
                body["recommend"] = Value::String(r);
            }
            if let Some(w) = why {
                body["why"] = Value::String(w);
            }
            let val = worker_http_post(&url, &tok, "/api/worker/ask", &body)?;
            let reply_txt = val["reply"]["body"].as_str().unwrap_or("").to_string();
            Ok((val, reply_txt))
        }
        WorkerAction::Note { text, subject, attempt } => {
            let (att_id, explicit) = resolve_attempt(attempt)?;
            let mut body = json!({ "body": text, "subject": subject });
            attach_worker_meta(&mut body, att_id, explicit);
            let val = worker_http_post(&url, &tok, "/api/worker/note", &body)?;
            Ok((val, "note recorded".into()))
        }
        WorkerAction::Read { target, offset, limit, grep, path, attempt } => {
            let (att_id, explicit) = resolve_attempt(attempt)?;
            let mut body = json!({
                "target": target,
                "offset": offset,
                "limit": limit,
                "grep": grep,
            });
            if let Some(jp) = path {
                body["jsonPath"] = Value::String(jp);
            }
            attach_worker_meta(&mut body, att_id, explicit);
            let val = worker_http_post(&url, &tok, "/api/worker/read", &body)?;
            Ok((val.clone(), serde_json::to_string_pretty(&val).unwrap_or_default()))
        }
        WorkerAction::Contract { publish, channel, key, summary, data, attempt } => {
            let (att_id, explicit) = resolve_attempt(attempt)?;
            let mut body = if publish {
                let parsed_payload = match data {
                    Some(raw) if !raw.trim().is_empty() => Some(
                        serde_json::from_str::<Value>(&raw)
                            .map_err(|e| RpcError::invalid_params(format!("--data is not valid JSON: {e}")))?,
                    ),
                    _ => None,
                };
                json!({
                    "action": "publish",
                    "channel": channel,
                    "key": key,
                    "summary": summary,
                    "payload": parsed_payload,
                })
            } else {
                json!({
                    "action": "list",
                    "channel": (!channel.trim().is_empty() && channel != "main").then_some(channel),
                })
            };
            attach_worker_meta(&mut body, att_id, explicit);
            let val = worker_http_post(&url, &tok, "/api/worker/contract", &body)?;
            Ok((val.clone(), serde_json::to_string_pretty(&val).unwrap_or_default()))
        }
        WorkerAction::CheckPath { .. } | WorkerAction::GuardHook => unreachable!(),
        WorkerAction::PatchInit { paths, attempt } => {
            let (att_id, _) = resolve_attempt(attempt)?;
            super::worker_patch::execute_patch_init(&att_id, &paths)
        }
        WorkerAction::PatchExport { paths, files, append, stdin, from_file, attempt } => {
            let mut sibling_files: Vec<String> = Vec::new();
            let att_id = if let Some(a) = attempt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                a
            } else if !wid.is_empty()
                && let Ok(ctx) = worker_http_post(&url, &tok, "/api/worker/context", &json!({ "workerId": wid }))
            {
                if let Some(arr) = ctx["siblingFiles"].as_array() {
                    sibling_files = arr.iter().filter_map(|v| v.as_str().map(String::from)).collect();
                }
                ctx["currentAttempt"].as_str().filter(|s| !s.is_empty()).unwrap_or(&env_att).to_string()
            } else {
                env_att.clone()
            };
            super::worker_patch::execute_patch_export_full(
                &att_id,
                &paths,
                &files,
                &sibling_files,
                append,
                stdin,
                from_file.as_deref(),
            )
        }
        WorkerAction::Done {
            outcome,
            summary,
            reason,
            data,
            files,
            no_retry,
            no_changes,
            check_status,
            check_summary,
            attempt,
            spec_revision,
        } => {
            let (att_id, explicit) = resolve_attempt(attempt)?;
            let parsed_data = match data {
                Some(raw) if !raw.trim().is_empty() => Some(
                    serde_json::from_str::<Value>(&raw)
                        .map_err(|e| RpcError::invalid_params(format!("--data is not valid JSON: {e}")))?,
                ),
                _ => None,
            };
            let mut body = json!({
                "outcome": outcome,
                "noRetry": no_retry,
                "noChanges": no_changes,
            });
            attach_worker_meta(&mut body, att_id, explicit);
            if let Some(s) = summary {
                body["summary"] = Value::String(s);
            }
            if let Some(r) = reason {
                body["reason"] = Value::String(r);
            }
            if let Some(d) = parsed_data {
                body["data"] = d;
            }
            if !files.is_empty() {
                body["filesModified"] = json!(files);
            }
            if let Some(v) = spec_revision {
                body["specRevision"] = json!(v);
            }
            if check_status.is_some() || check_summary.is_some() {
                let status = check_status.unwrap_or_default();
                if !matches!(status.as_str(), "passed" | "failed" | "skipped") {
                    return Err(RpcError::invalid_params(format!(
                        "--check-status must be passed, failed or skipped (got {status:?})"
                    )));
                }
                body["workerCheck"] = json!({
                    "status": status,
                    "summary": check_summary.unwrap_or_default(),
                });
            }
            let val = worker_http_post(&url, &tok, "/api/worker/done", &body)?;
            Ok((val, "reported worker result".into()))
        }
    }
}

fn worker_http_post(base_url: &str, token: &str, path: &str, body: &Value) -> Result<Value, RpcError> {
    let host_port = base_url
        .trim()
        .trim_end_matches('/')
        .strip_prefix("http://")
        .ok_or_else(|| RpcError::invalid_params(format!("invalid H2_DROVE_URL {base_url:?}")))?;
    let mut stream = TcpStream::connect(host_port)
        .map_err(|e| RpcError::new("unavailable", format!("cannot connect to Drove at {host_port}: {e}"), ""))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(600)));
    let payload = serde_json::to_vec(body).map_err(|e| RpcError::internal(e.to_string()))?;
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\
         x-drove-worker-token: {token}\r\n\r\n",
        payload.len()
    );
    stream.write_all(req.as_bytes()).map_err(|e| RpcError::internal(e.to_string()))?;
    stream.write_all(&payload).map_err(|e| RpcError::internal(e.to_string()))?;
    stream.flush().map_err(|e| RpcError::internal(e.to_string()))?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| RpcError::internal(e.to_string()))?;
    let text = String::from_utf8_lossy(&raw);
    let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(500);
    let parsed: Value = serde_json::from_str(rest).unwrap_or_else(|_| json!({ "raw": rest }));
    if status >= 400 {
        let code = parsed["error"].as_str().unwrap_or("worker_error");
        let msg = parsed["message"].as_str().unwrap_or(rest.trim());
        return Err(RpcError::new(code, msg, ""));
    }
    Ok(parsed)
}

const SKILL_DROVE: &str = include_str!("../../../../../skills/drove/SKILL.md");
const SKILL_DROVE_ADD: &str = include_str!("../../../../../skills/drove-add/SKILL.md");
const SKILL_DROVE_SETUP: &str = include_str!("../../../../../skills/drove-setup/SKILL.md");

fn install_skills(paths: &Paths, target: Option<PathBuf>) -> Result<(Value, String), RpcError> {
    let base = match target {
        Some(dir) => dir,
        None => {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .ok_or_else(|| RpcError::invalid_params("HOME/USERPROFILE is unset; pass --target <DIR>"))?;
            home.join(".gemini").join("skills")
        }
    };
    let mut written = Vec::new();
    for (name, content) in [("drove", SKILL_DROVE), ("drove-add", SKILL_DROVE_ADD), ("drove-setup", SKILL_DROVE_SETUP)]
    {
        let dir = base.join(name);
        std::fs::create_dir_all(&dir).map_err(|e| RpcError::internal(format!("mkdir {}: {e}", dir.display())))?;
        let path = dir.join("SKILL.md");
        std::fs::write(&path, content).map_err(|e| RpcError::internal(format!("write {}: {e}", path.display())))?;
        written.push(path.display().to_string());
    }
    crate::cli::skill::record_installed_target(paths, &base);
    let out = json!({ "ok": true, "target": base.display().to_string(), "files": written });
    Ok((out, format!("installed Drove skills into {}", base.display())))
}

pub(crate) fn _silence_role_target(_t: Option<RoleTarget>) {}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
