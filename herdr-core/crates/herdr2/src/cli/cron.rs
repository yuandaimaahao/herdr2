//! `h2 cron`: manage scheduled ACP and CLI agent tasks.

use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::api::Label;
use crate::client;
use crate::cron::types::{CronAgentKind, CronExecutionMode};
use crate::paths::Paths;
use crate::permissions::PermissionMode;
use crate::rpc::RpcError;

use super::Out;

#[derive(Args)]
pub struct CronCli {
    #[command(subcommand)]
    pub sub: CronSub,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum CatchUpArg {
    On,
    Off,
}

impl CatchUpArg {
    fn as_bool(self) -> bool {
        matches!(self, Self::On)
    }
}

#[derive(Subcommand)]
pub enum CronSub {
    /// List scheduled jobs (use `--all` to include paused and completed jobs).
    #[command(visible_alias = "list")]
    Ls {
        /// Include paused, completed, and errored jobs.
        #[arg(long)]
        all: bool,
        /// Only list tasks on this machine without aggregating remote devices.
        #[arg(long)]
        here: bool,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Show one scheduled job's full definition and live status.
    Get {
        /// Job ID, unique ID prefix, task number (`#1`, `<machine>/#1`), or exact name.
        job: String,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Create a scheduled job targeting an ACP agent (`--kind acp`) or CLI agent (`--kind cli`).
    #[command(visible_alias = "add")]
    Create {
        /// Schedule: natural language (`'每天早上9点'`, `'工作日 9:30'`, `'每30分钟'`, `'10分钟后'`, `'every monday 9am'`), 5-field cron (`'0 9 * * *'`), or ISO-8601 timestamp.
        schedule: String,
        /// Optional prompt or task instruction delivered to the agent on each run.
        prompt: Option<String>,
        /// Optional human-friendly job name.
        #[arg(long)]
        name: Option<String>,
        /// Target execution plane: `acp` (headless ACP agent, default) or `cli` (PTY CLI agent).
        #[arg(long, value_enum, default_value_t = CronAgentKind::Acp)]
        kind: CronAgentKind,
        /// Built-in agent preset (`claude`, `codex`, `agy`, `hermes`, `zcode`, ...) or template name.
        #[arg(long)]
        agent: Option<String>,
        /// Shell command line for `--kind cli` jobs (e.g. `claude -p "check build"` or a script).
        #[arg(long)]
        line: Option<String>,
        /// Working directory for the scheduled run.
        #[arg(long)]
        cwd: Option<String>,
        /// Optional model override.
        #[arg(long)]
        model: Option<String>,
        /// Optional reasoning effort override (`low`, `medium`, `high`, ...).
        #[arg(long)]
        effort: Option<String>,
        /// Optional ACP session mode override.
        #[arg(long)]
        mode: Option<String>,
        /// ACP permission policy (`approve-all` by default for unattended cron runs).
        #[arg(long, value_enum)]
        permissions: Option<PermissionMode>,
        /// Optional ACP system prompt override.
        #[arg(long)]
        system_prompt: Option<String>,
        /// Disable built-in `herdr2` MCP injection on ACP runs.
        #[arg(long)]
        no_mcp: bool,
        /// Extra environment variables (`KEY=VAL`, repeatable).
        #[arg(long = "env", value_name = "KEY=VAL")]
        env: Vec<Label>,
        /// Extra labels on spawned agents/terminals (`key=value`, repeatable).
        #[arg(long = "label", value_name = "KEY=VALUE")]
        labels: Vec<Label>,
        /// Dispatch prompt into an existing live agent (`a*`) or terminal (`t*`) / name instead of spawning.
        #[arg(long)]
        target: Option<String>,
        /// Keep freshly spawned session alive after the run finishes for inspection.
        #[arg(long)]
        keep_session: bool,
        /// Reuse a dedicated warm session across runs (auto-respawns if exited).
        #[arg(long)]
        reuse_session: bool,
        /// Inject this job's previous run output into the next prompt.
        #[arg(long)]
        continuity: bool,
        /// Inject the latest output from another job ID/name into this job's prompt (repeatable).
        #[arg(long = "context-from", value_name = "JOB")]
        context_from: Vec<String>,
        /// Optional repeat limit (omit for unlimited recurring runs).
        #[arg(long)]
        repeat: Option<u32>,
        /// Timezone (`local`, `UTC`, `+08:00`, or IANA name like `Asia/Shanghai`).
        #[arg(long)]
        timezone: Option<String>,
        /// Catch-up grace window override in minutes (`0` = never catch up, max 1440).
        #[arg(long)]
        grace_minutes: Option<u32>,
        /// Whether overdue recurring runs past grace catch up once (`on`) or skip (`off`).
        #[arg(long, value_enum)]
        catch_up: Option<CatchUpArg>,
        /// Per-run execution timeout in seconds (`0` = unlimited, default 600).
        #[arg(long)]
        timeout: Option<u64>,
        /// Herdr2 IM bot account ID (e.g. `feishu` or `auto`) to auto-notify after runs.
        #[arg(long = "notify-im", value_name = "ACCOUNT")]
        notify_im: Option<String>,
        /// IM peer/chat ID (e.g. Feishu `oc_...` or `ou_...`) for post-run notifications (defaults to last active peer).
        #[arg(long = "notify-im-peer", value_name = "PEER_ID")]
        notify_im_peer: Option<String>,
        /// When to auto-notify via IM: `always` (default when IM target set), `failure`, or `off`.
        #[arg(long = "notify-im-on", value_name = "always|failure|off")]
        notify_im_on: Option<String>,
        /// Create paused without scheduling `next_run_at`.
        #[arg(long)]
        paused: bool,
        /// Audit reason recorded when creating with `--paused`.
        #[arg(long)]
        paused_reason: Option<String>,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
        /// Explicit command argv after `--` overriding preset defaults.
        #[arg(last = true)]
        argv: Vec<String>,
    },
    /// Edit an existing scheduled job.
    Edit {
        /// Job ID, unique ID prefix, or exact name.
        job: String,
        #[arg(long)]
        schedule: Option<String>,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, value_enum)]
        kind: Option<CronAgentKind>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        line: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long)]
        mode: Option<String>,
        #[arg(long, value_enum)]
        permissions: Option<PermissionMode>,
        #[arg(long)]
        system_prompt: Option<String>,
        #[arg(long)]
        no_mcp: Option<bool>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        keep_session: Option<bool>,
        #[arg(long)]
        reuse_session: Option<bool>,
        #[arg(long)]
        continuity: Option<bool>,
        #[arg(long = "context-from", value_name = "JOB")]
        context_from: Option<Vec<String>>,
        /// Repeat count (`0` clears limit back to unlimited).
        #[arg(long)]
        repeat: Option<u32>,
        #[arg(long)]
        timezone: Option<String>,
        #[arg(long)]
        grace_minutes: Option<u32>,
        #[arg(long, value_enum)]
        catch_up: Option<CatchUpArg>,
        #[arg(long)]
        timeout: Option<u64>,
        /// Set Herdr2 IM bot account ID for post-run notifications (pass `""` to clear).
        #[arg(long = "notify-im", value_name = "ACCOUNT")]
        notify_im: Option<String>,
        /// Set IM peer/chat ID for post-run notifications (pass `""` to clear).
        #[arg(long = "notify-im-peer", value_name = "PEER_ID")]
        notify_im_peer: Option<String>,
        /// Set IM notification policy: `always`, `failure`, or `off` (pass `""` to clear).
        #[arg(long = "notify-im-on", value_name = "always|failure|off")]
        notify_im_on: Option<String>,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
        /// Replace command argv after `--`.
        #[arg(last = true)]
        argv: Vec<String>,
    },
    /// Pause a scheduled job without deleting it.
    Pause {
        /// Job ID, unique ID prefix, or exact name.
        job: String,
        /// Optional audit reason.
        #[arg(long)]
        reason: Option<String>,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Resume a paused or completed job.
    Resume {
        /// Job ID, unique ID prefix, or exact name.
        job: String,
        /// Re-arm next run at an explicit ISO-8601 timestamp.
        #[arg(long)]
        at: Option<String>,
        /// Re-arm to fire immediately on the next tick.
        #[arg(long)]
        run_now: bool,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Trigger a task immediately (by task number `#1`/`1`, job ID, prefix, or exact name).
    Run {
        /// Task number (e.g. `#1` or `1`), job ID, unique ID prefix, or exact name.
        job: String,
        /// Optional one-off extra prompt appended for this run.
        #[arg(long)]
        prompt: Option<String>,
        /// Execution mode: `current` (run in current Agent, default inside an Agent) or `new` (spawn a fresh Agent).
        #[arg(long, value_enum)]
        mode: Option<CronExecutionMode>,
        /// Shorthand for `--mode new`: spawn a brand-new Agent session for this task.
        #[arg(long = "new")]
        new_agent: bool,
        /// Explicit live Agent (`a*`) or Terminal (`t*`) target when executing in `current` mode.
        #[arg(long)]
        target: Option<String>,
        /// Wait synchronously for this run to complete and print its output.
        #[arg(long)]
        wait: bool,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Cancel a job's live in-flight run without modifying its schedule.
    Cancel {
        /// Job ID, unique ID prefix, or exact name.
        job: String,
        /// Optional cancellation note.
        #[arg(long)]
        reason: Option<String>,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Remove a scheduled job and its archived outputs.
    #[command(visible_aliases = ["remove", "delete"])]
    Rm {
        /// Job ID, unique ID prefix, or exact name.
        job: String,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Show durable execution history across all jobs or for one job (use `--trash` for recycle bin).
    #[command(visible_alias = "history")]
    Runs {
        /// Optional job ID, prefix, task number (`#1`, `<machine>/#1`), or name filter.
        job: Option<String>,
        /// Maximum rows to display (1..=500, default 20).
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Show trashed runs in the recycle bin instead of active history.
        #[arg(long)]
        trash: bool,
        /// Only list runs on this machine without aggregating remote devices.
        #[arg(long)]
        here: bool,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Move one finished run, all finished runs of a job, or all finished runs into the recycle bin.
    RunTrash {
        /// Run ID (or unique prefix) to move to the recycle bin.
        run_id: Option<String>,
        /// Move all finished runs of this job ID, prefix, or name to the recycle bin.
        #[arg(long)]
        job: Option<String>,
        /// Move all finished runs across all jobs to the recycle bin.
        #[arg(long)]
        all: bool,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Restore one trashed run, all trashed runs of a job, or all trashed runs from the recycle bin.
    RunRestore {
        /// Trashed run ID (or unique prefix) to restore.
        run_id: Option<String>,
        /// Restore all trashed runs belonging to this job ID, prefix, or name.
        #[arg(long)]
        job: Option<String>,
        /// Restore all trashed runs across all jobs.
        #[arg(long)]
        all: bool,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Permanently delete a trashed run record and its archived Markdown output file.
    RunPurge {
        /// Run ID (or unique prefix) to delete permanently.
        run_id: String,
        /// Allow deleting an active (non-trashed) finished run directly without moving it to the recycle bin first.
        #[arg(long)]
        force: bool,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Permanently delete all trashed runs (or one job's trashed runs) and their archived output files.
    RunsEmptyTrash {
        /// Optional job ID, prefix, or name filter (omit to empty the entire recycle bin).
        #[arg(long)]
        job: Option<String>,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Print the full archived Markdown output of a run (or a job's latest run).
    Output {
        /// Run ID (`r...`) or job ID/name (when `--job` is set or target doesn't start with `r`).
        id: String,
        /// Treat `id` explicitly as a job reference and read its latest output.
        #[arg(long)]
        job: bool,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Check scheduler status, active runs, and next due job.
    Status {
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Evaluate due jobs once right now (optionally waiting for dispatched runs to finish).
    Tick {
        /// Wait for all jobs dispatched by this tick to finish.
        #[arg(long)]
        wait: bool,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Parse and optimize a natural-language or cron schedule description via Core AI.
    OptimizeSchedule {
        /// Schedule description (natural language or cron expression) to parse and optimize.
        schedule: String,
        /// Optional timezone (`local`, `UTC`, `+08:00`, or IANA name like `Asia/Shanghai`).
        #[arg(long)]
        timezone: Option<String>,
        /// Preferred language (`zh-CN` / `en`).
        #[arg(long)]
        lang: Option<String>,
        /// Target execution device (`h2 machine ls`, or `local`).
        #[arg(long, visible_alias = "device", value_name = "MACHINE")]
        on: Option<String>,
    },
}

fn pairs_to_map(pairs: Vec<Label>) -> BTreeMap<String, String> {
    pairs.into_iter().map(|Label(k, v)| (k, v)).collect()
}

pub fn execute(paths: &Paths, cli: CronCli) -> Result<Out, RpcError> {
    let in_cron = std::env::var_os("H2_CRON_JOB_ID").is_some_and(|v| !v.is_empty());
    if in_cron
        && matches!(
            &cli.sub,
            CronSub::Create { .. } | CronSub::Edit { .. } | CronSub::Resume { .. } | CronSub::Run { .. }
        )
    {
        return Err(RpcError::new(
            "invalid_params",
            "cron mutation/trigger actions are disabled inside scheduled cron runs to prevent runaway recursion",
            "scheduled runs may list, inspect, pause, cancel or remove jobs; create or trigger from outside the cron run",
        ));
    }
    match cli.sub {
        CronSub::Ls { all, here, on } => {
            let mut params = json!({ "all": all, "here_only": here });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.list", params)?;
            let human = render_list(&r);
            Ok(Out { json: r, human })
        }
        CronSub::Get { job, on } => {
            let mut params = json!({ "job": job });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.get", params)?;
            let human = render_job_detail(&r);
            Ok(Out { json: r, human })
        }
        CronSub::Create {
            schedule,
            prompt,
            name,
            kind,
            agent,
            line,
            cwd,
            model,
            effort,
            mode,
            permissions,
            system_prompt,
            no_mcp,
            env,
            labels,
            target,
            keep_session,
            reuse_session,
            continuity,
            context_from,
            repeat,
            timezone,
            grace_minutes,
            catch_up,
            timeout,
            notify_im,
            notify_im_peer,
            notify_im_on,
            paused,
            paused_reason,
            on,
            argv,
        } => {
            let mut params = json!({
                "schedule": schedule,
                "prompt": prompt.unwrap_or_default(),
                "kind": kind,
                "argv": argv,
                "no_mcp": no_mcp,
                "env": pairs_to_map(env),
                "labels": pairs_to_map(labels),
                "keep_session": keep_session,
                "reuse_session": reuse_session,
                "continuity": continuity,
                "context_from": context_from,
                "paused": paused,
            });
            if let Some(v) = name {
                params["name"] = json!(v);
            }
            if let Some(v) = agent {
                params["agent"] = json!(v);
            }
            if let Some(v) = line {
                params["line"] = json!(v);
            }
            if let Some(v) = cwd {
                params["cwd"] = json!(v);
            } else if on.as_deref().is_none_or(|m| m.trim().eq_ignore_ascii_case("local"))
                && let Ok(cur) = std::env::current_dir()
            {
                params["cwd"] = json!(cur.to_string_lossy());
            }
            if let Some(v) = model {
                params["model"] = json!(v);
            }
            if let Some(v) = effort {
                params["effort"] = json!(v);
            }
            if let Some(v) = mode {
                params["mode"] = json!(v);
            }
            if let Some(v) = permissions {
                params["permissions"] = json!(v);
            }
            if let Some(v) = system_prompt {
                params["system_prompt"] = json!(v);
            }
            if let Some(v) = target {
                params["target"] = json!(v);
            }
            if let Some(v) = repeat {
                params["repeat"] = json!(v);
            }
            if let Some(v) = timezone {
                params["timezone"] = json!(v);
            }
            if let Some(v) = grace_minutes {
                params["grace_minutes"] = json!(v);
            }
            if let Some(v) = catch_up {
                params["catch_up"] = json!(v.as_bool());
            }
            if let Some(v) = timeout {
                params["timeout_secs"] = json!(v);
            }
            if let Some(v) = notify_im {
                params["notify_im_account"] = json!(v);
            }
            if let Some(v) = notify_im_peer {
                params["notify_im_peer"] = json!(v);
            }
            if let Some(v) = notify_im_on {
                params["notify_im_on"] = json!(v);
            }
            if let Some(v) = paused_reason {
                params["paused_reason"] = json!(v);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }

            let r = super::call(paths, "cron.create", params)?;
            let human = format!("created {}", render_job_one_line(&r));
            Ok(Out { json: r, human })
        }
        CronSub::Edit {
            job,
            schedule,
            prompt,
            name,
            kind,
            agent,
            line,
            cwd,
            model,
            effort,
            mode,
            permissions,
            system_prompt,
            no_mcp,
            target,
            keep_session,
            reuse_session,
            continuity,
            context_from,
            repeat,
            timezone,
            grace_minutes,
            catch_up,
            timeout,
            notify_im,
            notify_im_peer,
            notify_im_on,
            on,
            argv,
        } => {
            let mut params = json!({ "job": job });
            if let Some(v) = schedule {
                params["schedule"] = json!(v);
            }
            if let Some(v) = prompt {
                params["prompt"] = json!(v);
            }
            if let Some(v) = name {
                params["name"] = json!(v);
            }
            if let Some(v) = kind {
                params["kind"] = json!(v);
            }
            if let Some(v) = agent {
                params["agent"] = json!(v);
            }
            if !argv.is_empty() {
                params["argv"] = json!(argv);
            }
            if let Some(v) = line {
                params["line"] = json!(v);
            }
            if let Some(v) = cwd {
                params["cwd"] = json!(v);
            }
            if let Some(v) = model {
                params["model"] = json!(v);
            }
            if let Some(v) = effort {
                params["effort"] = json!(v);
            }
            if let Some(v) = mode {
                params["mode"] = json!(v);
            }
            if let Some(v) = permissions {
                params["permissions"] = json!(v);
            }
            if let Some(v) = system_prompt {
                params["system_prompt"] = json!(v);
            }
            if let Some(v) = no_mcp {
                params["no_mcp"] = json!(v);
            }
            if let Some(v) = target {
                params["target"] = json!(v);
            }
            if let Some(v) = keep_session {
                params["keep_session"] = json!(v);
            }
            if let Some(v) = reuse_session {
                params["reuse_session"] = json!(v);
            }
            if let Some(v) = continuity {
                params["continuity"] = json!(v);
            }
            if let Some(v) = context_from {
                params["context_from"] = json!(v);
            }
            if let Some(v) = repeat {
                params["repeat"] = json!(v);
            }
            if let Some(v) = timezone {
                params["timezone"] = json!(v);
            }
            if let Some(v) = grace_minutes {
                params["grace_minutes"] = json!(v);
            }
            if let Some(v) = catch_up {
                params["catch_up"] = json!(v.as_bool());
            }
            if let Some(v) = timeout {
                params["timeout_secs"] = json!(v);
            }
            if let Some(v) = notify_im {
                params["notify_im_account"] = json!(v);
            }
            if let Some(v) = notify_im_peer {
                params["notify_im_peer"] = json!(v);
            }
            if let Some(v) = notify_im_on {
                params["notify_im_on"] = json!(v);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }

            let r = super::call(paths, "cron.edit", params)?;
            let human = format!("updated {}", render_job_one_line(&r));
            Ok(Out { json: r, human })
        }
        CronSub::Pause { job, reason, on } => {
            let mut params = json!({ "job": job });
            if let Some(v) = reason {
                params["reason"] = json!(v);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.pause", params)?;
            let human = format!("paused {}", render_job_one_line(&r));
            Ok(Out { json: r, human })
        }
        CronSub::Resume { job, at, run_now, on } => {
            let mut params = json!({ "job": job, "run_now": run_now });
            if let Some(v) = at {
                params["at"] = json!(v);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.resume", params)?;
            let human = format!("resumed {}", render_job_one_line(&r));
            Ok(Out { json: r, human })
        }
        CronSub::Run { job, prompt, mode, new_agent, target, wait, on } => {
            let effective_mode = if new_agent { Some(CronExecutionMode::New) } else { mode };
            let mut params = json!({ "job": job, "wait": wait });
            if let Some(v) = prompt {
                params["prompt"] = json!(v);
            }
            if let Some(m) = effective_mode {
                params["mode"] = json!(m);
            }
            if let Some(t) = target {
                params["target"] = json!(t);
            }
            // Auto-populate caller when invoked from inside an ACP Agent (or explicitly requesting `--mode current`).
            let caller = client::agent_id()
                .or_else(|| (effective_mode == Some(CronExecutionMode::Current)).then(client::terminal_id).flatten());
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.run", params)?;
            let run = &r["run"];
            let status = run["status"].as_str().unwrap_or("?");
            let run_id = run["run_id"].as_str().unwrap_or("?");
            let seq_tag = r["job"]["seq"].as_u64().filter(|&n| n > 0).map(|n| format!("#{n} ")).unwrap_or_default();
            let mut human = format!("{seq_tag}{} ({}) -> {status}", run["job_name"].as_str().unwrap_or("?"), run_id);
            if let Some(target) = run["target"].as_str() {
                human.push_str(&format!(" [{target}]"));
            }
            if r["inline"] == true {
                human.push_str(" (current agent)");
                if let Some(cwd) = r["cwd"].as_str().filter(|s| !s.is_empty()) {
                    human.push_str(&format!("\nCWD: {cwd}"));
                }
                if let Some(p) = r["prompt"].as_str().filter(|s| !s.trim().is_empty()) {
                    human.push_str("\n\n");
                    human.push_str(p.trim_end());
                }
            } else {
                if let Some(err) = run["error"].as_str() {
                    human.push_str(&format!(" — {err}"));
                }
                if let Some(out) = r["output"].as_str().filter(|s| !s.trim().is_empty()) {
                    human.push_str("\n\n");
                    human.push_str(out.trim_end());
                }
            }
            Ok(Out { json: r, human })
        }
        CronSub::Cancel { job, reason, on } => {
            let mut params = json!({ "job": job });
            if let Some(v) = reason {
                params["reason"] = json!(v);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.cancel", params)?;
            let human = if r["cancelled"] == true {
                format!(
                    "cancelled active run {} for job {}",
                    r["run_id"].as_str().unwrap_or("?"),
                    r["job_id"].as_str().unwrap_or("?")
                )
            } else {
                format!("job {} has no active run", r["job_id"].as_str().unwrap_or("?"))
            };
            Ok(Out { json: r, human })
        }
        CronSub::Rm { job, on } => {
            let mut params = json!({ "job": job });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.rm", params)?;
            let human =
                format!("removed {} ({})", r["removed"].as_str().unwrap_or("?"), r["name"].as_str().unwrap_or("?"));
            Ok(Out { json: r, human })
        }
        CronSub::Runs { job, limit, trash, here, on } => {
            let mut params = json!({ "limit": limit, "trash": trash, "here_only": here });
            if let Some(j) = job {
                params["job"] = json!(j);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.runs", params)?;
            let human = render_runs(&r, trash);
            Ok(Out { json: r, human })
        }
        CronSub::RunTrash { run_id, job, all, on } => {
            let mut params = json!({ "all": all });
            if let Some(rid) = run_id {
                params["run_id"] = json!(rid);
            }
            if let Some(j) = job {
                params["job"] = json!(j);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.run_trash", params)?;
            let count = r["count"].as_u64().unwrap_or(0);
            let remaining = r["trashed_count"].as_u64().unwrap_or(0);
            let human = format!("moved {count} run(s) to recycle bin ({remaining} in bin)");
            Ok(Out { json: r, human })
        }
        CronSub::RunRestore { run_id, job, all, on } => {
            let mut params = json!({ "all": all });
            if let Some(rid) = run_id {
                params["run_id"] = json!(rid);
            }
            if let Some(j) = job {
                params["job"] = json!(j);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.run_restore", params)?;
            let count = r["count"].as_u64().unwrap_or(0);
            let remaining = r["trashed_count"].as_u64().unwrap_or(0);
            let human = format!("restored {count} run(s) from recycle bin ({remaining} remaining)");
            Ok(Out { json: r, human })
        }
        CronSub::RunPurge { run_id, force, on } => {
            let mut params = json!({ "run_id": run_id, "force": force });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.run_purge", params)?;
            let count = r["count"].as_u64().unwrap_or(0);
            let files = r["deleted_files"].as_u64().unwrap_or(0);
            let human = format!("permanently deleted {count} run(s) ({files} output file(s) removed)");
            Ok(Out { json: r, human })
        }
        CronSub::RunsEmptyTrash { job, on } => {
            let mut params = json!({});
            if let Some(j) = job {
                params["job"] = json!(j);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.runs_empty_trash", params)?;
            let count = r["count"].as_u64().unwrap_or(0);
            let files = r["deleted_files"].as_u64().unwrap_or(0);
            let human =
                format!("emptied recycle bin: {count} run(s) permanently deleted ({files} output file(s) removed)");
            Ok(Out { json: r, human })
        }
        CronSub::Output { id, job, on } => {
            let mut params = if job || !id.starts_with('r') { json!({ "job": id }) } else { json!({ "run_id": id }) };
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.output", params)?;
            let human = r["content"].as_str().unwrap_or_default().trim_end().to_string();
            Ok(Out { json: r, human })
        }
        CronSub::Status { on } => {
            let mut params = json!({});
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.status", params)?;
            let human = render_status(&r);
            Ok(Out { json: r, human })
        }
        CronSub::Tick { wait, on } => {
            let mut params = json!({ "wait": wait });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.tick", params)?;
            let d = r["dispatched"].as_array().map_or(0, Vec::len);
            let m = r["missed"].as_array().map_or(0, Vec::len);
            let human = format!("tick complete: dispatched={d}, missed={m}");
            Ok(Out { json: r, human })
        }
        CronSub::OptimizeSchedule { schedule, timezone, lang, on } => {
            let mut params = json!({ "schedule": schedule });
            if let Some(tz) = timezone {
                params["timezone"] = json!(tz);
            }
            if let Some(l) = lang {
                params["language"] = json!(l);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.optimize_schedule", params)?;
            let desc = r["optimizedDescription"].as_str().unwrap_or("");
            let canon = r["schedule"].as_str().unwrap_or("");
            let next = r["nextRunAt"].as_str().unwrap_or("-");
            let human = format!("{desc} ({canon})  next={next}");
            Ok(Out { json: r, human })
        }
    }
}

fn render_job_one_line(j: &Value) -> String {
    let seq = j["seq"].as_u64().filter(|&n| n > 0).map(|n| format!("#{n} ")).unwrap_or_default();
    let id = j["id"].as_str().unwrap_or("?");
    let name = j["name"].as_str().unwrap_or("?");
    let kind = j["kind"].as_str().unwrap_or("acp");
    let agent = j["agent"].as_str().or_else(|| j["argv"][0].as_str()).or_else(|| j["target"].as_str()).unwrap_or("-");
    let sched = j["schedule"]["display"].as_str().unwrap_or("?");
    let next = j["next_run_at"].as_str().unwrap_or("-");
    let dev = j["machine"].as_str().filter(|s| !s.is_empty()).map(|m| format!("@{m} ")).unwrap_or_default();
    format!("{dev}{seq}{id} ({name}) [{kind}:{agent}] {sched}  next={next}")
}

fn render_list(r: &Value) -> String {
    let Some(jobs) = r["jobs"].as_array() else {
        return "no tasks".into();
    };
    let machines = r["machines"].as_array();
    let offline: Vec<String> = machines
        .map(|ms| {
            ms.iter()
                .filter(|m| m["online"] == false)
                .filter_map(|m| {
                    let name = m["name"].as_str()?;
                    let err = m["error"].as_str().filter(|s| !s.is_empty());
                    Some(match err {
                        Some(e) => format!("{name} ({e})"),
                        None => name.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if jobs.is_empty() {
        let mut msg = "no tasks (use `h2 cron create` or `--all`)".to_string();
        if !offline.is_empty() {
            msg.push_str(&format!("\noffline devices: {}", offline.join(", ")));
        }
        return msg;
    }
    let show_device = jobs.iter().any(|j| j["machine"].as_str().is_some_and(|s| !s.is_empty()))
        || machines.is_some_and(|ms| ms.len() > 1);
    let mut lines = Vec::with_capacity(jobs.len() + 2);
    if show_device {
        lines.push(format!(
            "{:<14} {:<6} {:<10} {:<10} {:<14} {:<18} {:<24} {}",
            "DEVICE", "NO", "ID", "STATE", "PLANE/AGENT", "SCHEDULE", "NEXT RUN", "NAME"
        ));
    } else {
        lines.push(format!(
            "{:<6} {:<10} {:<10} {:<14} {:<18} {:<24} {}",
            "NO", "ID", "STATE", "PLANE/AGENT", "SCHEDULE", "NEXT RUN", "NAME"
        ));
    }
    for j in jobs {
        let no = j["seq"].as_u64().filter(|&n| n > 0).map(|n| format!("#{n}")).unwrap_or_else(|| "-".into());
        let id = j["id"].as_str().unwrap_or("?");
        let is_manual = j["schedule"]["kind"].as_str() == Some("manual");
        let state = if j["running"] == true {
            "running"
        } else if is_manual && j["state"].as_str() == Some("scheduled") {
            "manual"
        } else {
            j["state"].as_str().unwrap_or("?")
        };
        let kind = j["kind"].as_str().unwrap_or("acp");
        let agent = j["agent"]
            .as_str()
            .or_else(|| j["argv"][0].as_str())
            .or_else(|| j["target"].as_str())
            .or_else(|| j["line"].as_str().map(|_| "shell"))
            .unwrap_or("-");
        let plane = format!("{kind}:{agent}");
        let sched = j["schedule"]["display"].as_str().unwrap_or("?");
        let next = j["next_run_at"].as_str().unwrap_or("-");
        let name = j["name"].as_str().unwrap_or("?");
        if show_device {
            let dev = j["machine"].as_str().filter(|s| !s.is_empty()).unwrap_or("local");
            lines.push(format!("{dev:<14} {no:<6} {id:<10} {state:<10} {plane:<14} {sched:<18} {next:<24} {name}"));
        } else {
            lines.push(format!("{no:<6} {id:<10} {state:<10} {plane:<14} {sched:<18} {next:<24} {name}"));
        }
    }
    if !offline.is_empty() {
        lines.push(format!("offline devices: {}", offline.join(", ")));
    }
    lines.join("\n")
}

fn render_job_detail(j: &Value) -> String {
    let seq = j["seq"].as_u64().filter(|&n| n > 0).map(|n| format!("#{n} ")).unwrap_or_default();
    let device = j["machine"].as_str().filter(|s| !s.is_empty()).unwrap_or("local");
    let mut lines = vec![
        format!("Task:     {seq}{} ({})", j["name"].as_str().unwrap_or("?"), j["id"].as_str().unwrap_or("?")),
        format!("Device:   {device}"),
        format!(
            "State:    {}{}",
            j["state"].as_str().unwrap_or("?"),
            if j["running"] == true { " (running now)" } else { "" }
        ),
        format!(
            "Plane:    {}  agent={}",
            j["kind"].as_str().unwrap_or("acp"),
            j["agent"].as_str().or_else(|| j["target"].as_str()).unwrap_or("-")
        ),
        format!(
            "Schedule: {} ({})",
            j["schedule"]["display"].as_str().unwrap_or("?"),
            j["timezone"].as_str().unwrap_or("local")
        ),
        format!("Next run: {}", j["next_run_at"].as_str().unwrap_or("-")),
        format!(
            "Last run: {} ({})",
            j["last_run_at"].as_str().unwrap_or("-"),
            j["last_status"].as_str().unwrap_or("-")
        ),
    ];
    if let Some(model) = j["model"].as_str().filter(|s| !s.is_empty()) {
        let effort = j["effort"].as_str().filter(|s| !s.is_empty());
        match effort {
            Some(eff) => lines.push(format!("Model:    {model} (effort={eff})")),
            None => lines.push(format!("Model:    {model}")),
        }
    } else if let Some(eff) = j["effort"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("Effort:   {eff}"));
    }
    if let Some(cwd) = j["cwd"].as_str() {
        lines.push(format!("CWD:      {cwd}"));
    }
    let notify_acc = j["notify_im_account"].as_str().filter(|s| !s.is_empty());
    let notify_peer = j["notify_im_peer"].as_str().filter(|s| !s.is_empty());
    if notify_acc.is_some() || notify_peer.is_some() {
        let on_policy = j["notify_im_on"].as_str().unwrap_or("always");
        lines.push(format!(
            "IM Notify: account={} peer={} on={on_policy}",
            notify_acc.unwrap_or("auto"),
            notify_peer.unwrap_or("<last-peer>")
        ));
    }
    if let Some(prompt) = j["prompt"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("Prompt:   {prompt}"));
    }
    if let Some(err) = j["last_error"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("Error:    {err}"));
    }
    if let Some(path) = j["last_output_path"].as_str() {
        lines.push(format!("Output:   {path}"));
    }
    lines.join("\n")
}

fn render_runs(r: &Value, trash: bool) -> String {
    let Some(runs) = r["runs"].as_array() else {
        return if trash { "recycle bin is empty".into() } else { "no run history".into() };
    };
    if runs.is_empty() {
        return if trash { "recycle bin is empty".into() } else { "no run history".into() };
    }
    let show_device = runs.iter().any(|run| run["machine"].as_str().is_some_and(|s| !s.is_empty()));
    let mut lines = Vec::with_capacity(runs.len() + 1);
    if show_device {
        lines.push(format!(
            "{:<14} {:<10} {:<10} {:<10} {:<10} {:<8} {:<24} {}",
            "DEVICE",
            "RUN",
            "JOB",
            "STATUS",
            "TRIGGER",
            "TARGET",
            if trash { "TRASHED" } else { "STARTED" },
            "DETAIL"
        ));
    } else {
        lines.push(format!(
            "{:<10} {:<10} {:<10} {:<10} {:<8} {:<24} {}",
            "RUN",
            "JOB",
            "STATUS",
            "TRIGGER",
            "TARGET",
            if trash { "TRASHED" } else { "STARTED" },
            "DETAIL"
        ));
    }
    for run in runs {
        let rid = run["run_id"].as_str().unwrap_or("?");
        let jid = run["job_id"].as_str().unwrap_or("?");
        let status = run["status"].as_str().unwrap_or("?");
        let trigger = run["trigger"].as_str().unwrap_or("?");
        let target = run["target"].as_str().unwrap_or("-");
        let ts = if trash {
            run["trashed_at"].as_str().or_else(|| run["started_at"].as_str()).unwrap_or("-")
        } else {
            run["started_at"].as_str().unwrap_or("-")
        };
        let detail = run["error"]
            .as_str()
            .or_else(|| run["output_preview"].as_str())
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(56)
            .collect::<String>();
        if show_device {
            let dev = run["machine"].as_str().filter(|s| !s.is_empty()).unwrap_or("local");
            lines.push(format!(
                "{dev:<14} {rid:<10} {jid:<10} {status:<10} {trigger:<10} {target:<8} {ts:<24} {detail}"
            ));
        } else {
            lines.push(format!("{rid:<10} {jid:<10} {status:<10} {trigger:<10} {target:<8} {ts:<24} {detail}"));
        }
    }
    lines.join("\n")
}

fn render_status(r: &Value) -> String {
    let running = r["scheduler_running"].as_bool() == Some(true);
    let mut lines = Vec::with_capacity(5);
    if let Some(dev) = r["machine"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("Device:    {dev}"));
    }
    lines.extend([
        format!("Scheduler: {}", if running { "running" } else { "stopped" }),
        format!(
            "Jobs:      {} total ({} scheduled, {} paused, {} running now; max parallel {})",
            r["total_jobs"].as_u64().unwrap_or(0),
            r["enabled_jobs"].as_u64().unwrap_or(0),
            r["paused_jobs"].as_u64().unwrap_or(0),
            r["running_jobs"].as_u64().unwrap_or(0),
            r["max_parallel_jobs"].as_u64().unwrap_or(0),
        ),
        format!("Last tick: {}", r["last_tick_at"].as_str().unwrap_or("-")),
    ]);
    if let Some(next) = r["next_due_at"].as_str() {
        lines.push(format!("Next due:  {next} ({})", r["next_due_job"].as_str().unwrap_or("?")));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_list_and_detail_include_device_column_and_offline_note() {
        let multi = json!({
            "jobs": [
                { "id": "c1", "seq": 1, "name": "local-job", "kind": "acp", "agent": "claude", "state": "scheduled", "schedule": { "kind": "manual", "display": "manual" } },
                { "id": "c2", "seq": 1, "name": "remote-job", "machine": "rohan", "kind": "cli", "agent": "codex", "state": "scheduled", "schedule": { "kind": "cron", "display": "0 9 * * *" } }
            ],
            "machines": [
                { "online": true, "scheduler_running": true, "job_count": 1, "running_count": 0 },
                { "name": "rohan", "online": true, "scheduler_running": true, "job_count": 1, "running_count": 0 },
                { "name": "devbox", "online": false, "scheduler_running": false, "job_count": 0, "running_count": 0, "error": "unreachable" }
            ]
        });
        let table = render_list(&multi);
        assert!(table.contains("DEVICE"), "{table}");
        assert!(table.contains("local"), "{table}");
        assert!(table.contains("rohan"), "{table}");
        assert!(table.contains("offline devices: devbox (unreachable)"), "{table}");

        let detail_local = render_job_detail(&multi["jobs"][0]);
        assert!(detail_local.contains("Device:   local"), "{detail_local}");
        let detail_remote = render_job_detail(&multi["jobs"][1]);
        assert!(detail_remote.contains("Device:   rohan"), "{detail_remote}");
        assert!(render_job_one_line(&multi["jobs"][1]).starts_with("@rohan #1 c2"));
    }
}
