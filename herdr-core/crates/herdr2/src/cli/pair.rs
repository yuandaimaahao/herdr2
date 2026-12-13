//! `h2 pair`: 1-to-1 Master (`t*` / `a*`) <-> Sub-Agent (headless ACP `a*` by default, or
//! background PTY CLI `t*` via `--kind cli`) collaboration CLI.

use super::Out;
use super::pair_fmt::{format_config, format_dispatch, format_list, format_status, spec_display};
use crate::client;
use crate::pair::types::{PairReviewMode, PairSubKind, PairSubSpec};
use crate::paths::Paths;
use crate::permissions::PermissionMode;
use crate::rpc::RpcError;
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Args)]
pub struct PairCli {
    #[command(subcommand)]
    pub sub: PairSub,
}

#[derive(Subcommand)]
pub enum PairSub {
    /// Read global and per-workspace default Pair Mode configuration.
    Config {
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Update global Pair Mode default sub-agent configuration (`pair.json`).
    ConfigSet {
        /// Default ACP sub-agent preset (`codex`, `claude`, `agy`, `qwen`, ...).
        #[arg(long)]
        agent: Option<String>,
        /// Sub-agent execution plane: `acp` (default, headless ACP `a*`) or `cli` (background PTY CLI `t*`).
        #[arg(long, value_enum)]
        kind: Option<PairSubKind>,
        /// Shorthand for `--kind cli` (background PTY CLI sub-agent).
        #[arg(long)]
        cli: bool,
        /// Custom CLI command/argument (repeatable) used when `kind` is `cli`.
        #[arg(long = "arg")]
        argv: Vec<String>,
        /// Clear the configured custom CLI command/arguments.
        #[arg(long)]
        clear_args: bool,
        /// Default model override.
        #[arg(long)]
        model: Option<String>,
        /// Default reasoning effort (`low`, `medium`, `high`, `xhigh`).
        #[arg(long)]
        effort: Option<String>,
        /// Enable or disable fast execution mode for adapters supporting it (e.g. Codex).
        #[arg(long)]
        fast: Option<bool>,
        /// Default ACP permission policy (`approve-all`, `approve-reads`, `ask`, `deny-all`).
        #[arg(long, value_enum)]
        permissions: Option<PermissionMode>,
        /// Enable or disable OS process sandboxing for paired sub-agents.
        #[arg(long)]
        sandbox: Option<bool>,
        /// Legacy checkpoint preference. Worktree isolation is always enabled.
        #[arg(long)]
        auto_checkpoint: Option<bool>,
        /// Enable or disable first-turn distilled context sync from main -> sub.
        #[arg(long)]
        auto_sync_context: Option<bool>,
        /// Default wait timeout in seconds per dispatch.
        #[arg(long)]
        timeout: Option<u64>,
        /// Default timeout in seconds for independent `--verify` execution (default 200; `0` disables hard cap).
        #[arg(long)]
        verify_timeout: Option<u64>,
        /// Idle TTL in seconds before an unused paired sub-agent process hibernates (`0` disables hibernation).
        #[arg(long)]
        idle_ttl: Option<u64>,
        /// Auto-bind newly opened main sessions with the default sub-agent.
        #[arg(long)]
        auto_bind: Option<bool>,
        /// Enable an independent read-only reviewer agent (`<AGENT>` ACP preset).
        #[arg(long, value_name = "AGENT")]
        reviewer: Option<String>,
        /// Enable/disable the reviewer (`--no-reviewer` removes it entirely).
        #[arg(long)]
        reviewer_enabled: Option<bool>,
        /// Shorthand for `--reviewer-no-reviewer`: disable and remove the bound reviewer.
        #[arg(long)]
        no_reviewer: bool,
        /// Reviewer execution plane: `acp` (default) or `cli`.
        #[arg(long, value_enum)]
        reviewer_kind: Option<PairSubKind>,
        /// Shorthand for `--reviewer-kind cli`.
        #[arg(long)]
        reviewer_cli: bool,
        /// Reviewer custom CLI command/argument (repeatable).
        #[arg(long = "reviewer-arg", value_name = "ARG")]
        reviewer_argv: Vec<String>,
        /// Clear the reviewer's custom CLI command/arguments.
        #[arg(long)]
        clear_reviewer_args: bool,
        /// Reviewer model override.
        #[arg(long)]
        reviewer_model: Option<String>,
        /// Reviewer reasoning effort (`low`, `medium`, `high`, `xhigh`).
        #[arg(long)]
        reviewer_effort: Option<String>,
        /// Reviewer fast execution mode.
        #[arg(long)]
        reviewer_fast: Option<bool>,
        /// Review rounds per subtask (`1..=5`, default 2).
        #[arg(long, visible_alias = "reviewer-max-rounds", value_name = "N")]
        review_rounds: Option<u32>,
        /// Save the sub-agent spec as a per-workspace override for `<DIR>` instead of global default.
        #[arg(long, value_name = "DIR")]
        workspace: Option<String>,
        /// Remove the per-workspace default override for `<DIR>`.
        #[arg(long, value_name = "DIR")]
        clear_workspace: Option<String>,
        /// Clear the configured default sub-agent.
        #[arg(long)]
        clear_default: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Bind a sub-agent (headless ACP by default, or background PTY CLI via `--kind cli`) to a main CLI (`t*`) or ACP (`a*`) session (spawns and allocates an ID immediately unless `--lazy`).
    Bind {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current `$H2_AGENT_ID` / `$H2_TERMINAL_ID`.
        #[arg(long)]
        main: Option<String>,
        /// ACP sub-agent preset (`codex`, `claude`, `agy`, `qwen`, ...) or custom command spec. Omit to use default.
        #[arg(long)]
        agent: Option<String>,
        /// Sub-agent execution plane: `acp` (default, headless ACP `a*`) or `cli` (background PTY CLI `t*`).
        #[arg(long, value_enum)]
        kind: Option<PairSubKind>,
        /// Shorthand for `--kind cli` (background PTY CLI sub-agent).
        #[arg(long)]
        cli: bool,
        /// Custom CLI command/argument (repeatable) used when `kind` is `cli`.
        #[arg(long = "arg")]
        argv: Vec<String>,
        /// Clear the bound custom CLI command/arguments.
        #[arg(long)]
        clear_args: bool,
        /// Optional model override.
        #[arg(long)]
        model: Option<String>,
        /// Optional reasoning effort (`low`, `medium`, `high`, `xhigh`).
        #[arg(long)]
        effort: Option<String>,
        /// Enable or disable fast execution mode for adapters supporting it (e.g. Codex).
        #[arg(long)]
        fast: Option<bool>,
        /// ACP permission policy (`approve-all` by default).
        #[arg(long, value_enum)]
        permissions: Option<PermissionMode>,
        /// Run the sub-agent under Herdr2's OS sandbox (default true).
        #[arg(long)]
        sandbox: Option<bool>,
        /// Legacy checkpoint preference. Worktree isolation is always enabled.
        #[arg(long)]
        auto_checkpoint: Option<bool>,
        /// Sync recent main-session context to the sub-agent on first dispatch (default true).
        #[arg(long)]
        auto_sync_context: Option<bool>,
        /// Default wait timeout in seconds per dispatch.
        #[arg(long)]
        timeout: Option<u64>,
        /// Default timeout in seconds for independent `--verify` execution (default 200; `0` disables hard cap).
        #[arg(long)]
        verify_timeout: Option<u64>,
        /// Idle TTL in seconds before an unused paired sub-agent process hibernates (`0` disables hibernation).
        #[arg(long)]
        idle_ttl: Option<u64>,
        /// Optional system prompt appended to the sub-agent.
        #[arg(long)]
        system_prompt: Option<String>,
        /// Enable an independent read-only reviewer agent (`<AGENT>` ACP preset).
        #[arg(long, value_name = "AGENT")]
        reviewer: Option<String>,
        /// Enable/disable the reviewer (`--no-reviewer` removes it entirely).
        #[arg(long)]
        reviewer_enabled: Option<bool>,
        /// Disable and remove the bound reviewer.
        #[arg(long)]
        no_reviewer: bool,
        /// Reviewer execution plane: `acp` (default) or `cli`.
        #[arg(long, value_enum)]
        reviewer_kind: Option<PairSubKind>,
        /// Shorthand for `--reviewer-kind cli`.
        #[arg(long)]
        reviewer_cli: bool,
        /// Reviewer custom CLI command/argument (repeatable).
        #[arg(long = "reviewer-arg", value_name = "ARG")]
        reviewer_argv: Vec<String>,
        /// Clear the reviewer's custom CLI command/arguments.
        #[arg(long)]
        clear_reviewer_args: bool,
        /// Reviewer model override.
        #[arg(long)]
        reviewer_model: Option<String>,
        /// Reviewer reasoning effort (`low`, `medium`, `high`, `xhigh`).
        #[arg(long)]
        reviewer_effort: Option<String>,
        /// Reviewer fast execution mode.
        #[arg(long)]
        reviewer_fast: Option<bool>,
        /// Review rounds per subtask (`1..=5`, default 2).
        #[arg(long, visible_alias = "reviewer-max-rounds", value_name = "N")]
        review_rounds: Option<u32>,
        /// Optional working directory override.
        #[arg(long)]
        cwd: Option<String>,
        /// Defer spawning the sub-agent until first dispatch instead of allocating its session immediately.
        #[arg(long)]
        lazy: bool,
        /// Also spawn the configured reviewer session immediately instead of waiting for the first review turn.
        #[arg(long)]
        spawn_reviewer: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Unbind the paired sub-agent from a main session (optionally keeping its process alive).
    Unbind {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Keep any live sub-agent process running instead of terminating it.
        #[arg(long)]
        keep_sub: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Show the paired sub-agent status, config, and recent dispatch history for a main session.
    #[command(visible_alias = "get")]
    Status {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Target remote machine (`h2 machine ls`).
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
    /// Delegate a concrete task to the paired sub-agent and return its reply, diff stat, and verify result.
    Dispatch {
        /// Concrete task specification for the sub-agent (omit or pass `-` with `--stdin` to read from stdin).
        task: Option<String>,
        /// Read the task specification from standard input (ideal for multi-line heredocs `<<'EOF'`).
        #[arg(long)]
        stdin: bool,
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Optional concise title for history/UI display.
        #[arg(long)]
        title: Option<String>,
        /// Focus file paths (comma-separated or repeatable).
        #[arg(long = "files", value_delimiter = ',')]
        files: Vec<String>,
        /// Acceptance criteria for the delegated task.
        #[arg(long)]
        acceptance: Option<String>,
        /// Guardrails or out-of-scope constraints.
        #[arg(long)]
        constraints: Option<String>,
        /// Optional lightweight syntax/type-check command the sub-agent may run before final `--verify`.
        #[arg(long)]
        check: Option<String>,
        /// Optional shell verification command run independently after the sub-agent completes.
        #[arg(long)]
        verify: Option<String>,
        /// Force or skip first-turn main->sub context sync.
        #[arg(long)]
        sync_context: Option<bool>,
        /// Revert files modified outside `--files` back to the pre-dispatch checkpoint before verification.
        #[arg(long)]
        strict_files: bool,
        /// Enable/disable the 1-round auto-fix retry when `--verify` fails (default: enabled).
        #[arg(long)]
        auto_fix: Option<bool>,
        /// Return immediately without waiting for the sub-agent turn to settle.
        #[arg(long)]
        no_wait: bool,
        /// Start a fresh review cycle for an unrelated subtask (resets reviewer rounds).
        #[arg(long)]
        new_task: bool,
        /// Independent review policy for this dispatch: `auto` (default), `force` (even without local file changes), or `skip`.
        #[arg(long, value_enum, value_name = "auto|force|skip")]
        review: Option<PairReviewMode>,
        /// Timeout in seconds for waiting on this dispatch.
        #[arg(long)]
        timeout: Option<f64>,
        /// Timeout in seconds for independent `--verify` execution on this dispatch (default 200; `0` disables hard cap).
        #[arg(long)]
        verify_timeout: Option<u64>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Send mid-turn steering guidance to the paired sub-agent.
    Steer {
        /// Steering guidance text.
        text: String,
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Queue behind the current turn instead of interrupting immediately.
        #[arg(long)]
        no_interrupt: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Inspect the pinned diff for the latest or specified dispatch, or its live worktree with `--live`.
    Diff {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to the latest dispatch.
        #[arg(long, alias = "id")]
        dispatch_id: Option<String>,
        /// Read staged, unstaged and untracked edits in the active isolated worktree.
        #[arg(long)]
        live: bool,
        /// Filter unified diff to a specific relative file path.
        #[arg(long)]
        path: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Accept a pending candidate by fast-forward or apply its snapshot delta to the working tree.
    Merge {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to the latest pending candidate.
        #[arg(long, alias = "id")]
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
        #[arg(long, alias = "id")]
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
        #[arg(long, alias = "id")]
        dispatch_id: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Discard unmerged edits, undo an applied delta or revert an isolated commit. Legacy records use saved patches.
    Rollback {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to latest dispatch.
        #[arg(long, alias = "id")]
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

fn current_caller() -> Option<String> {
    client::agent_id().or_else(client::terminal_id)
}

/// Resolves `--cli` shorthand against `--kind`: the two conflict when `--cli` is combined with `--kind acp`.
fn effective_sub_kind(cli: bool, kind: Option<PairSubKind>) -> Result<Option<PairSubKind>, RpcError> {
    if cli && kind == Some(PairSubKind::Acp) {
        return Err(RpcError::invalid_params(
            "`--cli` conflicts with `--kind acp`; pass only one of `--cli` / `--kind <acp|cli>`",
        ));
    }
    Ok(if cli { Some(PairSubKind::Cli) } else { kind })
}

/// Reviewer CLI flags shared by `pair bind` and `pair config-set`.
struct ReviewerFlags {
    agent: Option<String>,
    enabled: Option<bool>,
    kind: Option<PairSubKind>,
    argv: Vec<String>,
    clear_args: bool,
    model: Option<String>,
    effort: Option<String>,
    fast: Option<bool>,
    max_rounds: Option<u32>,
}

impl ReviewerFlags {
    fn is_empty(&self) -> bool {
        self.agent.is_none()
            && self.enabled.is_none()
            && self.kind.is_none()
            && self.argv.is_empty()
            && !self.clear_args
            && self.model.is_none()
            && self.effort.is_none()
            && self.fast.is_none()
            && self.max_rounds.is_none()
    }

    /// Applies the flags onto a local `PairSubSpec` (`config-set` path: spec is then serialized).
    fn apply_to_spec(&self, spec: &mut PairSubSpec) {
        if self.is_empty() {
            return;
        }
        let mut bp = crate::pair::types::PairBindParams {
            reviewer_agent: self.agent.clone(),
            reviewer_enabled: self.enabled,
            reviewer_kind: self.kind,
            reviewer_argv: (!self.argv.is_empty() || self.clear_args).then(|| self.argv.clone()),
            reviewer_model: self.model.clone(),
            reviewer_effort: self.effort.clone(),
            reviewer_fast: self.fast,
            reviewer_max_rounds: self.max_rounds,
            ..Default::default()
        };
        if self.clear_args && self.argv.is_empty() {
            bp.reviewer_argv = Some(Vec::new());
        }
        crate::pair::apply_bind_reviewer_params(&bp, spec);
    }

    /// Pushes the flags as camelCase RPC params (`pair.bind` path: server merges them).
    fn push_rpc(&self, params: &mut Value) {
        if let Some(a) = &self.agent {
            params["reviewerAgent"] = json!(a);
        }
        if let Some(e) = self.enabled {
            params["reviewerEnabled"] = json!(e);
        }
        if let Some(k) = self.kind {
            params["reviewerKind"] = json!(k);
        }
        if self.clear_args {
            params["reviewerArgv"] = json!([]);
        } else if !self.argv.is_empty() {
            params["reviewerArgv"] = json!(self.argv);
        }
        if let Some(m) = &self.model {
            params["reviewerModel"] = json!(m);
        }
        if let Some(e) = &self.effort {
            params["reviewerEffort"] = json!(e);
        }
        if let Some(f) = self.fast {
            params["reviewerFast"] = json!(f);
        }
        if let Some(r) = self.max_rounds {
            params["reviewerMaxRounds"] = json!(r);
        }
    }
}

fn rpc_call(paths: &Paths, method: &str, params: Value) -> Result<Value, RpcError> {
    let stream = client::connect_or_start(paths)?;
    client::call(&stream, method, params).map_err(|e| client::explain_closed(paths, e))
}

pub fn execute(paths: &Paths, cli: PairCli) -> Result<Out, RpcError> {
    let caller = current_caller();
    match cli.sub {
        PairSub::Config { on } => {
            let mut params = json!({});
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.config.get", params)?;
            let human = format_config(&r);
            Ok(Out { json: r, human })
        }
        PairSub::ConfigSet {
            agent,
            kind,
            cli,
            argv,
            clear_args,
            model,
            effort,
            fast,
            permissions,
            sandbox,
            auto_checkpoint,
            auto_sync_context,
            timeout,
            verify_timeout,
            idle_ttl,
            auto_bind,
            reviewer,
            reviewer_enabled,
            no_reviewer,
            reviewer_kind,
            reviewer_cli,
            reviewer_argv,
            clear_reviewer_args,
            reviewer_model,
            reviewer_effort,
            reviewer_fast,
            review_rounds,
            workspace,
            clear_workspace,
            clear_default,
            on,
        } => {
            let effective_kind = effective_sub_kind(cli, kind)?;
            let rev_flags = ReviewerFlags {
                agent: reviewer,
                enabled: if no_reviewer { Some(false) } else { reviewer_enabled },
                kind: effective_sub_kind(reviewer_cli, reviewer_kind)?,
                argv: reviewer_argv,
                clear_args: clear_reviewer_args,
                model: reviewer_model,
                effort: reviewer_effort,
                fast: reviewer_fast,
                max_rounds: review_rounds,
            };
            let mut params = json!({ "clearDefault": clear_default });
            if let Some(m) = on.clone() {
                params["on"] = json!(m);
            }
            if let Some(ab) = auto_bind {
                params["autoBindNewSessions"] = json!(ab);
            }
            if let Some(cw) = clear_workspace {
                params["clearWorkspace"] = json!(cw);
            }
            let has_sub_fields = agent.is_some()
                || effective_kind.is_some()
                || !argv.is_empty()
                || clear_args
                || model.is_some()
                || effort.is_some()
                || fast.is_some()
                || permissions.is_some()
                || sandbox.is_some()
                || auto_checkpoint.is_some()
                || auto_sync_context.is_some()
                || timeout.is_some()
                || verify_timeout.is_some()
                || idle_ttl.is_some()
                || !rev_flags.is_empty();
            if has_sub_fields {
                let mut cur_params = json!({});
                if let Some(m) = on {
                    cur_params["on"] = json!(m);
                }
                let cur = rpc_call(paths, "pair.config.get", cur_params).unwrap_or_else(|_| json!({}));
                let norm_ws = workspace.as_deref().map(crate::pair::store::normalize_workspace_key);
                let base_val = if let Some(ref wk) = norm_ws {
                    cur.get("workspaces").and_then(|w| w.get(wk)).or_else(|| cur.get("defaultSub"))
                } else {
                    cur.get("defaultSub")
                };
                let mut spec: PairSubSpec = base_val
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_else(|| PairSubSpec::with_agent(agent.clone().unwrap_or_default()));
                if let Some(a) = agent
                    && spec.agent != a
                {
                    spec.agent = a;
                    if model.is_none() {
                        spec.model = None;
                    }
                    if effort.is_none() {
                        spec.effort = None;
                    }
                    if fast.is_none() {
                        spec.fast = None;
                    }
                }
                if let Some(k) = effective_kind {
                    spec.kind = k;
                }
                if clear_args {
                    spec.argv.clear();
                }
                if !argv.is_empty() {
                    spec.argv = argv;
                }
                if let Some(m) = model {
                    spec.model = (!m.trim().is_empty()).then_some(m);
                }
                if let Some(e) = effort {
                    spec.effort = (!e.trim().is_empty()).then_some(e);
                }
                if let Some(f) = fast {
                    spec.fast = Some(f);
                }
                if let Some(p) = permissions {
                    spec.permissions = p;
                }
                if let Some(sb) = sandbox {
                    spec.sandbox = sb;
                }
                if let Some(cp) = auto_checkpoint {
                    spec.auto_checkpoint = cp;
                }
                if let Some(sc) = auto_sync_context {
                    spec.auto_sync_context = sc;
                }
                if let Some(t) = timeout {
                    spec.dispatch_timeout_sec = t;
                }
                if let Some(vt) = verify_timeout {
                    spec.verify_timeout_sec = vt;
                }
                if let Some(ttl) = idle_ttl {
                    spec.idle_ttl_sec = ttl;
                }
                rev_flags.apply_to_spec(&mut spec);
                let spec_val = serde_json::to_value(spec).map_err(|e| RpcError::internal(e.to_string()))?;
                if let Some(ws) = workspace {
                    params["workspace"] = json!(ws);
                    params["workspaceSub"] = spec_val;
                } else {
                    params["defaultSub"] = spec_val;
                }
            }
            let r = rpc_call(paths, "pair.config.set", params)?;
            let human = format_config(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Bind {
            main,
            agent,
            kind,
            cli,
            argv,
            clear_args,
            model,
            effort,
            fast,
            permissions,
            sandbox,
            auto_checkpoint,
            auto_sync_context,
            timeout,
            verify_timeout,
            idle_ttl,
            system_prompt,
            reviewer,
            reviewer_enabled,
            no_reviewer,
            reviewer_kind,
            reviewer_cli,
            reviewer_argv,
            clear_reviewer_args,
            reviewer_model,
            reviewer_effort,
            reviewer_fast,
            review_rounds,
            cwd,
            lazy,
            spawn_reviewer,
            on,
        } => {
            let effective_kind = effective_sub_kind(cli, kind)?;
            let rev_flags = ReviewerFlags {
                agent: reviewer,
                enabled: if no_reviewer { Some(false) } else { reviewer_enabled },
                kind: effective_sub_kind(reviewer_cli, reviewer_kind)?,
                argv: reviewer_argv,
                clear_args: clear_reviewer_args,
                model: reviewer_model,
                effort: reviewer_effort,
                fast: reviewer_fast,
                max_rounds: review_rounds,
            };
            let mut params = json!({ "lazy": lazy });
            if spawn_reviewer {
                params["spawnReviewer"] = json!(true);
            }
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(a) = agent {
                params["agent"] = json!(a);
            }
            if let Some(k) = effective_kind {
                params["kind"] = json!(k);
            }
            if clear_args {
                params["argv"] = json!([]);
            } else if !argv.is_empty() {
                params["argv"] = json!(argv);
            }
            if let Some(m) = model {
                params["model"] = json!(m);
            }
            if let Some(e) = effort {
                params["effort"] = json!(e);
            }
            if let Some(f) = fast {
                params["fast"] = json!(f);
            }
            if let Some(p) = permissions {
                params["permissions"] = json!(p);
            }
            if let Some(sb) = sandbox {
                params["sandbox"] = json!(sb);
            }
            if let Some(cp) = auto_checkpoint {
                params["autoCheckpoint"] = json!(cp);
            }
            if let Some(sc) = auto_sync_context {
                params["autoSyncContext"] = json!(sc);
            }
            if let Some(t) = timeout {
                params["dispatchTimeoutSec"] = json!(t);
            }
            if let Some(vt) = verify_timeout {
                params["verifyTimeoutSec"] = json!(vt);
            }
            if let Some(ttl) = idle_ttl {
                params["idleTtlSec"] = json!(ttl);
            }
            if let Some(sp) = system_prompt {
                params["systemPrompt"] = json!(sp);
            }
            rev_flags.push_rpc(&mut params);
            if let Some(d) = cwd {
                params["cwd"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.bind", params)?;
            let main_a = r["mainAddr"].as_str().unwrap_or("?");
            let sub_agent = spec_display(&r["spec"]);
            let kind_upper = match r["spec"]["kind"].as_str() {
                Some("cli") => "CLI",
                _ => "ACP",
            };
            let model_str = r["spec"]["model"].as_str().map(|m| format!(" ({m})")).unwrap_or_default();
            let sub_tag = match r["subAddr"].as_str() {
                Some(sub) => format!(" [{sub}]"),
                None => " (lazy)".into(),
            };
            let mut human = format!("Bound {main_a} -> {kind_upper} sub-agent {sub_agent}{model_str}{sub_tag}");
            if let Some(rev) = r["spec"].get("reviewer").filter(|v| v.is_object()) {
                let rev_kind = rev["kind"].as_str().unwrap_or("acp");
                human.push_str(&format!(
                    " + reviewer {} [read-only {rev_kind}, max {} rounds]",
                    spec_display(rev),
                    rev["maxRounds"]
                ));
            }
            Ok(Out { json: r, human })
        }
        PairSub::Unbind { main, keep_sub, on } => {
            let mut params = json!({ "killSub": !keep_sub });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.unbind", params)?;
            let main_a = r["mainAddr"].as_str().unwrap_or("?");
            let human = if r["unbound"].as_bool() == Some(true) {
                match r["killedSub"].as_str() {
                    Some(sub) => format!("Unbound {main_a} and stopped sub-agent {sub}"),
                    None => format!("Unbound {main_a}"),
                }
            } else {
                format!("{main_a} had no paired sub-agent")
            };
            Ok(Out { json: r, human })
        }
        PairSub::Status { main, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.get", params)?;
            let human = format_status(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Ls { on } => {
            let mut params = json!({});
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.list", params)?;
            let human = format_list(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Dispatch {
            task,
            stdin,
            main,
            title,
            files,
            acceptance,
            constraints,
            check,
            verify,
            sync_context,
            strict_files,
            auto_fix,
            no_wait,
            new_task,
            review,
            timeout,
            verify_timeout,
            on,
        } => {
            let resolved_task = if stdin || task.as_deref() == Some("-") {
                use std::io::Read as _;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| RpcError::invalid_params(format!("failed reading dispatch task from stdin: {e}")))?;
                buf
            } else if let Some(t) = task {
                t
            } else if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                use std::io::Read as _;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| RpcError::invalid_params(format!("failed reading dispatch task from stdin: {e}")))?;
                buf
            } else {
                return Err(RpcError::invalid_params(
                    "give `<TASK>` or pass `--stdin` (`<<'EOF' ... EOF`) to provide a task specification",
                ));
            };
            if resolved_task.trim().is_empty() {
                return Err(RpcError::invalid_params("dispatch task cannot be empty"));
            }
            let mut params = json!({
                "task": resolved_task,
                "wait": !no_wait,
            });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(t) = title {
                params["title"] = json!(t);
            }
            if !files.is_empty() {
                params["filesHint"] = json!(files);
            }
            if let Some(a) = acceptance {
                params["acceptance"] = json!(a);
            }
            if let Some(c) = constraints {
                params["constraints"] = json!(c);
            }
            if let Some(c) = check {
                params["checkCmd"] = json!(c);
            }
            if let Some(v) = verify {
                params["verifyCmd"] = json!(v);
            }
            if let Some(sc) = sync_context {
                params["syncContext"] = json!(sc);
            }
            if strict_files {
                params["strictFiles"] = json!(true);
            }
            if let Some(af) = auto_fix {
                params["autoFix"] = json!(af);
            }
            if new_task {
                params["newTask"] = json!(true);
            }
            if let Some(rm) = review {
                params["reviewMode"] = json!(rm);
            }
            if let Some(t) = timeout {
                params["timeout"] = json!(t);
            }
            if let Some(vt) = verify_timeout {
                params["verifyTimeoutSec"] = json!(vt);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            // Progress ticker: while the dispatch RPC is in flight, a lightweight thread pings
            // `pair.get` every 30s and prints wait status to stderr (stdout carries only the result).
            let done = Arc::new((Mutex::new(false), Condvar::new()));
            let ticker = (!no_wait).then(|| {
                let done = Arc::clone(&done);
                let paths2 = Paths {
                    socket: paths.socket.clone(),
                    holder_socket: paths.holder_socket.clone(),
                    state: paths.state.clone(),
                    config: paths.config.clone(),
                };
                let mut get_params = json!({});
                for k in ["main", "caller", "on"] {
                    if let Some(v) = params.get(k) {
                        get_params[k] = v.clone();
                    }
                }
                std::thread::spawn(move || {
                    let started = std::time::Instant::now();
                    let (lock, cvar) = &*done;
                    let mut finished = lock.lock().unwrap_or_else(|p| p.into_inner());
                    loop {
                        let (guard, _timed_out) = cvar
                            .wait_timeout_while(finished, Duration::from_secs(30), |f| !*f)
                            .unwrap_or_else(|p| p.into_inner());
                        finished = guard;
                        if *finished {
                            break;
                        }
                        if let Ok(get_r) = rpc_call(&paths2, "pair.get", get_params.clone())
                            && get_r["bound"].as_bool() == Some(true)
                            && get_r["binding"]["activeDispatchId"].is_string()
                        {
                            eprintln!(
                                "{}",
                                format_dispatch_progress_line(&get_r["binding"], started.elapsed().as_secs())
                            );
                        }
                    }
                })
            });
            let result = rpc_call(paths, "pair.dispatch", params);
            {
                let (lock, cvar) = &*done;
                *lock.lock().unwrap_or_else(|p| p.into_inner()) = true;
                cvar.notify_all();
            }
            if let Some(t) = ticker {
                let _ = t.join();
            }
            let r = result?;
            let human = format_dispatch(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Steer { text, main, no_interrupt, on } => {
            let mut params = json!({ "text": text, "interrupt": !no_interrupt });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.steer", params)?;
            let sub = r["subAddr"].as_str().unwrap_or("?");
            let human = format!("Steered paired sub-agent {sub} ({})", r["status"].as_str().unwrap_or("working"));
            Ok(Out { json: r, human })
        }
        PairSub::Diff { main, dispatch_id, live, path, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if live {
                params["live"] = json!(true);
            }
            if let Some(p) = path {
                params["path"] = json!(p);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.diff", params)?;
            let patch = r["patch"].as_str().unwrap_or("");
            if live && r["live"] != true {
                return Err(RpcError::new(
                    "unavailable",
                    "The daemon did not return a live diff",
                    "upgrade the target daemon",
                ));
            }
            let mut human = if patch.is_empty() {
                format!("No diff changes for dispatch {}", r["dispatchId"].as_str().unwrap_or("?"))
            } else {
                patch.to_string()
            };
            if live {
                human = format!("LIVE (unverified)  {}\n{human}", r["worktree"].as_str().unwrap_or(""));
                if r["truncated"] == true {
                    human.push_str("\n[patch truncated — use --path to narrow the diff]");
                }
            }
            Ok(Out { json: r, human })
        }
        PairSub::Merge { main, dispatch_id, candidate, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(c) = candidate {
                params["candidate"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.merge", params)?;
            let human = if r["status"] == "applied" {
                format!(
                    "Applied dispatch {} to the working tree. HEAD and index unchanged.",
                    r["dispatchId"].as_str().unwrap_or("?")
                )
            } else if r["merged"].as_bool() == Some(true) {
                format!(
                    "Merged dispatch {} into {} (landed {})",
                    r["dispatchId"].as_str().unwrap_or("?"),
                    r["targetBranch"].as_str().unwrap_or("?"),
                    r["landedCommit"].as_str().unwrap_or("?"),
                )
            } else {
                let mut out = format!(
                    "Manual integration required for dispatch {} ({}): {}",
                    r["dispatchId"].as_str().unwrap_or("?"),
                    r["status"].as_str().unwrap_or("?"),
                    r["reason"].as_str().unwrap_or("owner branch diverged"),
                );
                if let Some(h) = r["hint"].as_str() {
                    out.push_str(&format!("\n  hint: {h}"));
                }
                out
            };
            Ok(Out { json: r, human })
        }
        PairSub::Merged { main, dispatch_id, commit, on } => {
            let mut params = json!({ "commit": commit });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.merged", params)?;
            let exact_tag = if r["exact"].as_bool() == Some(true) { "exact" } else { "manual/mixed" };
            let human = format!(
                "Recorded manual merge for dispatch {} on {} ({}; landed {})",
                r["dispatchId"].as_str().unwrap_or("?"),
                r["targetBranch"].as_str().unwrap_or("?"),
                exact_tag,
                r["landedCommit"].as_str().unwrap_or("?"),
            );
            Ok(Out { json: r, human })
        }
        PairSub::Reject { main, dispatch_id, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.reject", params)?;
            let human = format!(
                "Returned dispatch {} to the worker for edits (worktree kept; re-dispatch to rework)",
                r["dispatchId"].as_str().unwrap_or("?"),
            );
            Ok(Out { json: r, human })
        }
        PairSub::Rollback { main, dispatch_id, force, dry_run, on } => {
            let mut params = json!({ "force": force, "dryRun": dry_run });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            // Previews go through the dedicated RPC method so a legacy remote core can never
            // misread `--dry-run` as a real rollback.
            let r = rpc_call(paths, if dry_run { "pair.rollback.preview" } else { "pair.rollback" }, params)?;
            let human = if r["status"].as_str() == Some("dry_run") {
                let affected: Vec<&str> = r["affectedFiles"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let conflicts: Vec<&str> =
                    r["conflicts"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                let warnings: Vec<&str> =
                    r["warnings"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                let mut out = format!(
                    "Dry-run rollback ({}) for dispatch {} — would touch {} file(s)",
                    r["mode"].as_str().unwrap_or("?"),
                    r["dispatchId"].as_str().unwrap_or("?"),
                    affected.len(),
                );
                if !affected.is_empty() {
                    out.push_str(&format!(": {}", affected.join(", ")));
                }
                for c in conflicts {
                    out.push_str(&format!("\n  CONFLICT: {c}"));
                }
                for w in warnings {
                    out.push_str(&format!("\n  warning: {w}"));
                }
                out
            } else {
                let mode_tag = match r["mode"].as_str() {
                    Some("v2-revert") => "git revert",
                    Some("v2-discard") => "discard isolated edits",
                    Some("v2-worktree-revert") => "undo unstaged changes",
                    Some("already_rolled_back") => "already rolled back",
                    _ if r["surgical"].as_bool() == Some(true) => "sub-authored patch reverse",
                    _ => "full snapshot",
                };
                let mut out = format!(
                    "Rolled back {} ({mode_tag}) for dispatch {} ({})",
                    r["mainAddr"].as_str().unwrap_or("?"),
                    r["dispatchId"].as_str().unwrap_or("?"),
                    r["restoredRef"].as_str().unwrap_or("?"),
                );
                for w in r["warnings"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                    .unwrap_or_default()
                {
                    out.push_str(&format!("\n  warning: {w}"));
                }
                out
            };
            Ok(Out { json: r, human })
        }
        PairSub::Reset { main, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.reset", params)?;
            let main_a = r["mainAddr"].as_str().unwrap_or("?");
            let human = match r["killedSub"].as_str() {
                Some(sub) => format!("Reset paired sub-agent for {main_a} (stopped {sub}; next dispatch spawns fresh)"),
                None => format!("Reset paired sub-agent state for {main_a}"),
            };
            Ok(Out { json: r, human })
        }
        PairSub::Patch { action } => execute_patch_sub(action),
    }
}

fn resolve_patch_dispatch_id(id: Option<String>) -> Result<String, RpcError> {
    id.or_else(|| std::env::var("H2_PAIR_DISPATCH_ID").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("missing `--id <dispatch_id>` (or `$H2_PAIR_DISPATCH_ID`)"))
}

fn execute_patch_sub(action: PairPatchSub) -> Result<Out, RpcError> {
    match action {
        PairPatchSub::Record { id, repos } => {
            let did = resolve_patch_dispatch_id(id)?;
            let r = crate::pair::patch_file::cli_patch_record(&did, &repos).map_err(RpcError::invalid_params)?;
            let rec_n = r["recorded"].as_array().map_or(0, Vec::len);
            let skip_n = r["skippedExisting"].as_array().map_or(0, Vec::len);
            let human = format!("Recorded {rec_n} repo baseline(s) ({skip_n} already recorded) for {did}");
            Ok(Out { json: r, human })
        }
        PairPatchSub::Export { id, repos, files, append, stdin, from_file, keep_ledger } => {
            let did = resolve_patch_dispatch_id(id)?;
            let r = if stdin {
                crate::pair::patch_file::cli_patch_export_stdin(&did, append).map_err(RpcError::invalid_params)?
            } else if let Some(path) = from_file.as_deref() {
                crate::pair::patch_file::cli_patch_export_from_file(&did, path, append)
                    .map_err(RpcError::invalid_params)?
            } else {
                crate::pair::patch_file::cli_patch_export(&did, &repos, &files, append, keep_ledger)
                    .map_err(RpcError::invalid_params)?
            };
            let trunc_note = if r["truncated"].as_bool() == Some(true) { " (TRUNCATED at 2 MiB)" } else { "" };
            let human = match r["patchFile"].as_str() {
                Some(pf) => format!(
                    "Exported {} byte(s) across {} file(s) -> {pf}{trunc_note}",
                    r["bytes"].as_u64().unwrap_or(0),
                    r["files"].as_array().map_or(0, Vec::len),
                ),
                None => match r["warning"].as_str() {
                    Some(w) => format!("No diff changes exported for {did} ({w})"),
                    None => format!("No diff changes exported for {did}"),
                },
            };
            Ok(Out { json: r, human })
        }
    }
}

fn format_compact_ctx(used: u64, size: u64) -> String {
    fn compact(n: u64) -> String {
        if n >= 1_000_000 && n.is_multiple_of(100_000) {
            if n.is_multiple_of(1_000_000) {
                format!("{}m", n / 1_000_000)
            } else {
                format!("{:.1}m", n as f64 / 1_000_000.0)
            }
        } else if n >= 1_000 {
            if n.is_multiple_of(1_000) { format!("{}k", n / 1_000) } else { format!("{:.1}k", n as f64 / 1_000.0) }
        } else {
            n.to_string()
        }
    }
    if size > 0 { format!(", ctx={}/{}", compact(used), compact(size)) } else { format!(", ctx={used}") }
}

fn format_dispatch_progress_line(binding: &Value, elapsed_secs: u64) -> String {
    let is_rev = binding["status"].as_str() == Some("reviewing");
    let (verb, addr, state, ctx_used, ctx_size, activity) = if is_rev {
        let used = binding["reviewerContextUsed"]
            .as_u64()
            .filter(|&v| v > 0)
            .unwrap_or_else(|| binding["reviewerTotalUsage"]["contextUsed"].as_u64().unwrap_or(0));
        let size = binding["reviewerContextSize"]
            .as_u64()
            .filter(|&v| v > 0)
            .unwrap_or_else(|| binding["reviewerTotalUsage"]["contextSize"].as_u64().unwrap_or(0));
        (
            "reviewing on",
            binding["reviewerAddr"].as_str().unwrap_or("?"),
            binding["reviewerState"].as_str().unwrap_or("working"),
            used,
            size,
            binding["reviewerActivity"].as_str().map(str::trim).filter(|s| !s.is_empty()),
        )
    } else {
        let used = binding["subContextUsed"]
            .as_u64()
            .filter(|&v| v > 0)
            .unwrap_or_else(|| binding["totalUsage"]["contextUsed"].as_u64().unwrap_or(0));
        let size = binding["subContextSize"]
            .as_u64()
            .filter(|&v| v > 0)
            .unwrap_or_else(|| binding["totalUsage"]["contextSize"].as_u64().unwrap_or(0));
        (
            "waiting on",
            binding["subAddr"].as_str().unwrap_or("?"),
            binding["subState"].as_str().unwrap_or("working"),
            used,
            size,
            binding["subActivity"].as_str().map(str::trim).filter(|s| !s.is_empty()),
        )
    };
    let ctx_part = if ctx_used > 0 { format_compact_ctx(ctx_used, ctx_size) } else { String::new() };
    match activity {
        Some(act) => format!("[h2 pair] {verb} {addr} ({elapsed_secs}s, state={state}{ctx_part})... — {act}"),
        None => format!("[h2 pair] {verb} {addr} ({elapsed_secs}s, state={state}{ctx_part})..."),
    }
}

#[cfg(test)]
#[path = "pair_tests.rs"]
mod tests;
