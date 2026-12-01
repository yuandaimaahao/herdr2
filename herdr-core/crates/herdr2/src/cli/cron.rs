//! `h2 cron`: manage scheduled ACP and CLI agent tasks.

use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::api::Label;
use crate::cron::types::CronAgentKind;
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
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Show one scheduled job's full definition and live status.
    Get {
        /// Job ID, unique ID prefix, or exact name.
        job: String,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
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
        /// Create paused without scheduling `next_run_at`.
        #[arg(long)]
        paused: bool,
        /// Audit reason recorded when creating with `--paused`.
        #[arg(long)]
        paused_reason: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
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
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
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
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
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
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Trigger a scheduled job immediately.
    Run {
        /// Job ID, unique ID prefix, or exact name.
        job: String,
        /// Optional one-off extra prompt appended for this run.
        #[arg(long)]
        prompt: Option<String>,
        /// Wait synchronously for this run to complete and print its output.
        #[arg(long)]
        wait: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Cancel a job's live in-flight run without modifying its schedule.
    Cancel {
        /// Job ID, unique ID prefix, or exact name.
        job: String,
        /// Optional cancellation note.
        #[arg(long)]
        reason: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Remove a scheduled job and its archived outputs.
    #[command(visible_aliases = ["remove", "delete"])]
    Rm {
        /// Job ID, unique ID prefix, or exact name.
        job: String,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Show durable execution history across all jobs or for one job.
    #[command(visible_alias = "history")]
    Runs {
        /// Optional job ID, prefix, or name filter.
        job: Option<String>,
        /// Maximum rows to display (1..=500, default 20).
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Print the full archived Markdown output of a run (or a job's latest run).
    Output {
        /// Run ID (`r...`) or job ID/name (when `--job` is set or target doesn't start with `r`).
        id: String,
        /// Treat `id` explicitly as a job reference and read its latest output.
        #[arg(long)]
        job: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Check scheduler status, active runs, and next due job.
    Status {
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Evaluate due jobs once right now (optionally waiting for dispatched runs to finish).
    Tick {
        /// Wait for all jobs dispatched by this tick to finish.
        #[arg(long)]
        wait: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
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
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
}

fn pairs_to_map(pairs: Vec<Label>) -> BTreeMap<String, String> {
    pairs.into_iter().map(|Label(k, v)| (k, v)).collect()
}

pub fn execute(paths: &Paths, cli: CronCli) -> Result<Out, RpcError> {
    match cli.sub {
        CronSub::Ls { all, on } => {
            let mut params = json!({ "all": all });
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
            } else if on.is_none()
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
        CronSub::Run { job, prompt, wait, on } => {
            let mut params = json!({ "job": job, "wait": wait });
            if let Some(v) = prompt {
                params["prompt"] = json!(v);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.run", params)?;
            let run = &r["run"];
            let status = run["status"].as_str().unwrap_or("?");
            let run_id = run["run_id"].as_str().unwrap_or("?");
            let mut human = format!("{} ({}) -> {status}", run["job_name"].as_str().unwrap_or("?"), run_id,);
            if let Some(target) = run["target"].as_str() {
                human.push_str(&format!(" [{target}]"));
            }
            if let Some(err) = run["error"].as_str() {
                human.push_str(&format!(" — {err}"));
            }
            if let Some(out) = r["output"].as_str().filter(|s| !s.trim().is_empty()) {
                human.push_str("\n\n");
                human.push_str(out.trim_end());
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
        CronSub::Runs { job, limit, on } => {
            let mut params = json!({ "limit": limit });
            if let Some(j) = job {
                params["job"] = json!(j);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = super::call(paths, "cron.runs", params)?;
            let human = render_runs(&r);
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
    let id = j["id"].as_str().unwrap_or("?");
    let name = j["name"].as_str().unwrap_or("?");
    let kind = j["kind"].as_str().unwrap_or("acp");
    let agent = j["agent"].as_str().or_else(|| j["argv"][0].as_str()).or_else(|| j["target"].as_str()).unwrap_or("-");
    let sched = j["schedule"]["display"].as_str().unwrap_or("?");
    let next = j["next_run_at"].as_str().unwrap_or("-");
    format!("{id} ({name}) [{kind}:{agent}] {sched}  next={next}")
}

fn render_list(r: &Value) -> String {
    let Some(jobs) = r["jobs"].as_array() else {
        return "no scheduled jobs".into();
    };
    if jobs.is_empty() {
        return "no scheduled jobs (use `h2 cron create` or `--all`)".into();
    }
    let mut lines = Vec::with_capacity(jobs.len() + 1);
    lines.push(format!(
        "{:<10} {:<10} {:<14} {:<18} {:<24} {}",
        "ID", "STATE", "PLANE/AGENT", "SCHEDULE", "NEXT RUN", "NAME"
    ));
    for j in jobs {
        let id = j["id"].as_str().unwrap_or("?");
        let state = if j["running"] == true { "running" } else { j["state"].as_str().unwrap_or("?") };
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
        lines.push(format!("{id:<10} {state:<10} {plane:<14} {sched:<18} {next:<24} {name}"));
    }
    lines.join("\n")
}

fn render_job_detail(j: &Value) -> String {
    let mut lines = vec![
        format!("Job:      {} ({})", j["name"].as_str().unwrap_or("?"), j["id"].as_str().unwrap_or("?")),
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

fn render_runs(r: &Value) -> String {
    let Some(runs) = r["runs"].as_array() else {
        return "no run history".into();
    };
    if runs.is_empty() {
        return "no run history".into();
    }
    let mut lines = Vec::with_capacity(runs.len() + 1);
    lines.push(format!(
        "{:<10} {:<10} {:<10} {:<10} {:<8} {:<24} {}",
        "RUN", "JOB", "STATUS", "TRIGGER", "TARGET", "STARTED", "DETAIL"
    ));
    for run in runs {
        let rid = run["run_id"].as_str().unwrap_or("?");
        let jid = run["job_id"].as_str().unwrap_or("?");
        let status = run["status"].as_str().unwrap_or("?");
        let trigger = run["trigger"].as_str().unwrap_or("?");
        let target = run["target"].as_str().unwrap_or("-");
        let started = run["started_at"].as_str().unwrap_or("-");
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
        lines.push(format!("{rid:<10} {jid:<10} {status:<10} {trigger:<10} {target:<8} {started:<24} {detail}"));
    }
    lines.join("\n")
}

fn render_status(r: &Value) -> String {
    let running = r["scheduler_running"].as_bool() == Some(true);
    let mut lines = vec![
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
    ];
    if let Some(next) = r["next_due_at"].as_str() {
        lines.push(format!("Next due:  {next} ({})", r["next_due_job"].as_str().unwrap_or("?")));
    }
    lines.join("\n")
}
