//! Scheduled tasks (cron) runtime for Herdr2: schedules and dispatches headless
//! ACP agents (`a*`) and interactive PTY CLI agents (`t*`) on cron, interval,
//! natural daily/weekly, or one-shot schedules.

pub mod runner;
pub mod schedule;
pub mod store;
pub mod types;

use crate::cron::runner::{RunDispatchOptions, assemble_prompt, execute_job};
use crate::cron::schedule::{
    MAX_GRACE_MINUTES, TimeZone, compute_grace_secs, compute_next_run_ms, format_iso_ms, normalize_timezone,
    parse_iso_timestamp_ms, parse_schedule,
};
use crate::cron::store::{CronStore, generate_id, make_preview};
use crate::cron::types::*;
use crate::rpc::RpcError;
use crate::runtime::{Core, now_ms};
use serde_json::json;
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, Semaphore, watch};

const DEFAULT_MAX_PARALLEL_JOBS: usize = 4;
const HEARTBEAT_POLL_SECS: u64 = 15;

struct ActiveRun {
    run_id: String,
    target: Option<String>,
    cancel_tx: watch::Sender<Option<String>>,
}

struct CronInner {
    store: CronStore,
    active: HashMap<String, ActiveRun>,
    last_tick_at_ms: Option<u64>,
}

/// Core-owned cron scheduler and persistent job/run store.
pub struct CronRuntime {
    inner: Mutex<CronInner>,
    wake: Notify,
    stop: Notify,
    running: AtomicBool,
    event_seq: AtomicU64,
    max_parallel: usize,
    semaphore: Arc<Semaphore>,
}

impl CronRuntime {
    pub fn open(state_dir: &Path, config_path: &Path) -> io::Result<Arc<Self>> {
        let now = now_ms();
        let store = CronStore::open(state_dir, now)?;
        let max_parallel = crate::config::load(config_path)
            .ok()
            .and_then(|c| c.cron_max_parallel)
            .filter(|&n| n > 0)
            .unwrap_or(DEFAULT_MAX_PARALLEL_JOBS);
        Ok(Arc::new(Self {
            inner: Mutex::new(CronInner { store, active: HashMap::new(), last_tick_at_ms: None }),
            wake: Notify::new(),
            stop: Notify::new(),
            running: AtomicBool::new(false),
            event_seq: AtomicU64::new(0),
            max_parallel,
            semaphore: Arc::new(Semaphore::new(max_parallel)),
        }))
    }

    pub fn shutdown(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.stop.notify_waiters();
        // Signal any active runs to cancel cleanly on daemon stop.
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        for act in inner.active.values() {
            let _ = act.cancel_tx.send(Some("daemon stopping".into()));
        }
    }

    fn notify_change(&self, core: &Core) {
        self.wake.notify_one();
        let ver = self.event_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut st = core.lock();
        core.doc_event(&mut st, "herdr.cron", json!({"name": "herdr.cron", "version": ver}), None);
    }

    fn decorate(job: &CronJob, active: &HashMap<String, ActiveRun>) -> CronJob {
        let mut out = job.clone();
        if let Some(act) = active.get(&job.id) {
            out.running = true;
            out.active_run_id = Some(act.run_id.clone());
            out.active_target = act.target.clone();
        } else {
            out.running = false;
            out.active_run_id = None;
            out.active_target = None;
        }
        out
    }

    pub fn list(&self, all: bool) -> CronListResult {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let jobs = inner
            .store
            .jobs
            .iter()
            .filter(|j| all || j.is_runnable() || inner.active.contains_key(&j.id))
            .map(|j| Self::decorate(j, &inner.active))
            .collect();
        CronListResult {
            jobs,
            running_count: inner.active.len(),
            scheduler_running: self.running.load(Ordering::Relaxed),
            machines: Vec::new(),
        }
    }

    pub fn get(&self, job_ref: &str) -> Result<CronJob, RpcError> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let idx = inner.store.resolve_index(job_ref)?;
        Ok(Self::decorate(&inner.store.jobs[idx], &inner.active))
    }

    pub fn status(&self) -> CronStatusResult {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let total_jobs = inner.store.jobs.len();
        let enabled_jobs = inner.store.jobs.iter().filter(|j| j.is_runnable()).count();
        let paused_jobs = inner.store.jobs.iter().filter(|j| j.state == CronJobState::Paused).count();
        let next = inner
            .store
            .jobs
            .iter()
            .filter(|j| j.is_runnable())
            .filter_map(|j| j.next_run_at_ms.map(|ms| (ms, j)))
            .min_by_key(|(ms, _)| *ms);
        let (next_due_at_ms, next_due_at, next_due_job) = match next {
            Some((ms, j)) => (Some(ms), j.next_run_at.clone(), Some(j.name.clone())),
            None => (None, None, None),
        };
        CronStatusResult {
            scheduler_running: self.running.load(Ordering::Relaxed),
            total_jobs,
            enabled_jobs,
            paused_jobs,
            running_jobs: inner.active.len(),
            max_parallel_jobs: self.max_parallel,
            last_tick_at_ms: inner.last_tick_at_ms,
            last_tick_at: inner.last_tick_at_ms.map(|ms| format_iso_ms(ms, &TimeZone::Local)),
            next_due_at_ms,
            next_due_at,
            next_due_job,
            machine: None,
        }
    }

    async fn resolve_schedule_with_ai(
        core: &Core,
        raw: &str,
        tz_name: Option<&str>,
        now: u64,
        tz: &TimeZone,
    ) -> Result<CronSchedule, RpcError> {
        match parse_schedule(raw, now, tz) {
            Ok(sched) => Ok(sched),
            Err(det_err) => {
                if core.ai.is_configured()
                    && !core.ai.is_circuit_open()
                    && let Ok(opt) = crate::ai::optimize_cron_schedule(&core.ai, raw, tz_name, None, now).await
                    && opt.used_ai
                    && let Some(mut parsed) = opt.parsed
                {
                    let orig = raw.trim();
                    if !orig.is_empty() {
                        parsed.display = orig.to_string();
                    }
                    return Ok(parsed);
                }
                Err(det_err)
            }
        }
    }

    pub async fn create(&self, core: &Core, p: CronCreateParams) -> Result<CronJob, RpcError> {
        let now = now_ms();
        let tz_name = normalize_timezone(p.timezone.as_deref())?;
        let tz = TimeZone::parse(tz_name.as_deref())?;
        let schedule = Self::resolve_schedule_with_ai(core, &p.schedule, tz_name.as_deref(), now, &tz).await?;

        if let Some(g) = p.grace_minutes
            && g > MAX_GRACE_MINUTES
        {
            return Err(RpcError::invalid_params(format!("grace_minutes must be 0..={MAX_GRACE_MINUTES}")));
        }
        if p.paused_reason.is_some() && !p.paused {
            return Err(RpcError::invalid_params("paused_reason requires paused=true"));
        }

        let cwd = validate_cwd(clean_opt(p.cwd))?;
        let agent = clean_opt(p.agent).map(|a| runner::normalize_agent_preset_in_cwd(&a, cwd.as_deref()).to_string());
        let line = clean_opt(p.line);
        let target = clean_opt(p.target).map(|t| runner::strip_machine_prefix(&t).to_string());

        validate_execution_target(p.kind, agent.as_deref(), &p.argv, line.as_deref(), target.as_deref())?;

        let repeat_times = match schedule.kind {
            CronScheduleKind::Once => Some(1),
            CronScheduleKind::Manual => None,
            _ => p.repeat.filter(|&r| r > 0),
        };
        let catch_up = p.catch_up.unwrap_or_else(|| schedule.is_recurring());
        let id = generate_id("c");
        let name =
            clean_opt(p.name).unwrap_or_else(|| derive_job_name(&p.prompt, agent.as_deref(), line.as_deref(), &id));

        let (enabled, state, paused_at_ms, paused_reason, next_run_at_ms) = if p.paused {
            (false, CronJobState::Paused, Some(now), clean_opt(p.paused_reason), None)
        } else if schedule.is_manual() {
            (true, CronJobState::Scheduled, None, None, None)
        } else {
            let next_ms = compute_next_run_ms(&schedule, now, &tz).ok_or_else(|| {
                RpcError::invalid_params("schedule has no upcoming run time (one-shot timestamp is in the past)")
            })?;
            (true, CronJobState::Scheduled, None, None, Some(next_ms))
        };

        let notify_im_on = normalize_notify_im_on(p.notify_im_on)?;

        let mut job = CronJob {
            id,
            seq: 0,
            name,
            schedule,
            timezone: tz_name,
            repeat_times,
            repeat_completed: 0,
            grace_minutes: p.grace_minutes,
            catch_up,
            kind: p.kind,
            agent,
            argv: p.argv,
            line,
            prompt: p.prompt,
            cwd,
            model: clean_opt(p.model),
            effort: clean_opt(p.effort),
            mode: clean_opt(p.mode),
            permissions: p.permissions,
            system_prompt: clean_opt(p.system_prompt),
            no_mcp: p.no_mcp,
            env: p.env,
            labels: p.labels,
            target,
            keep_session: p.keep_session,
            reuse_session: p.reuse_session,
            continuity: p.continuity,
            context_from: p.context_from.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            timeout_secs: p.timeout_secs,
            notify_im_account: clean_opt(p.notify_im_account),
            notify_im_peer: clean_opt(p.notify_im_peer),
            notify_im_on,
            enabled,
            state,
            paused_at_ms,
            paused_reason,
            created_at_ms: now,
            updated_at_ms: now,
            next_run_at_ms,
            next_run_at: next_run_at_ms.map(|ms| format_iso_ms(ms, &tz)),
            last_run_at_ms: None,
            last_run_at: None,
            last_status: None,
            last_run_id: None,
            last_error: None,
            last_output_path: None,
            last_output_preview: None,
            warm_target: None,
            running: false,
            active_run_id: None,
            active_target: None,
            machine: None,
        };

        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            job.seq = inner.store.allocate_seq();
            inner.store.jobs.push(job.clone());
            inner.store.save_jobs(now).map_err(|e| RpcError::internal(format!("failed to save cron jobs: {e}")))?;
        }
        self.notify_change(core);
        Ok(job)
    }

    pub async fn edit(&self, core: &Core, p: CronEditParams) -> Result<CronJob, RpcError> {
        let now = now_ms();
        if let Some(g) = p.grace_minutes
            && g > MAX_GRACE_MINUTES
        {
            return Err(RpcError::invalid_params(format!("grace_minutes must be 0..={MAX_GRACE_MINUTES}")));
        }

        // Resolve timezone and optional schedule outside the store mutex (since AI fallback is async).
        let (existing_tz, parsed_tz_override) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let idx = inner.store.resolve_index(&p.job)?;
            let existing = inner.store.jobs[idx].timezone.clone();
            let next_tz = match p.timezone.as_deref() {
                Some(tz_raw) => Some(normalize_timezone(Some(tz_raw))?),
                None => None,
            };
            (existing, next_tz)
        };
        let effective_tz_name = match &parsed_tz_override {
            Some(v) => v.clone(),
            None => existing_tz,
        };
        let tz = TimeZone::parse(effective_tz_name.as_deref())?;
        let resolved_schedule = match p.schedule.as_deref() {
            Some(sched_raw) => {
                Some(Self::resolve_schedule_with_ai(core, sched_raw, effective_tz_name.as_deref(), now, &tz).await?)
            }
            None => None,
        };

        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let idx = inner.store.resolve_index(&p.job)?;
            let mut job = inner.store.jobs[idx].clone();
            let mut schedule_changed = false;
            let mut session_config_changed = false;

            if let Some(next_tz) = parsed_tz_override
                && next_tz != job.timezone
            {
                job.timezone = next_tz;
                schedule_changed = true;
            }

            if let Some(sched) = resolved_schedule
                && sched != job.schedule
            {
                job.schedule = sched;
                match job.schedule.kind {
                    CronScheduleKind::Once => job.repeat_times = Some(1),
                    CronScheduleKind::Manual => job.repeat_times = None,
                    _ => {}
                }
                schedule_changed = true;
            }
            if let Some(prompt) = p.prompt {
                job.prompt = prompt;
            }
            if let Some(name) = p.name {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    job.name = trimmed.to_string();
                }
            }
            if let Some(kind) = p.kind {
                if job.kind != kind {
                    session_config_changed = true;
                }
                job.kind = kind;
            }
            if let Some(cwd) = p.cwd {
                let next_cwd = validate_cwd(clean_opt(Some(cwd)))?;
                if job.cwd != next_cwd {
                    session_config_changed = true;
                }
                job.cwd = next_cwd;
            }
            if let Some(agent) = p.agent {
                let next_agent = clean_opt(Some(agent))
                    .map(|a| runner::normalize_agent_preset_in_cwd(&a, job.cwd.as_deref()).to_string());
                if job.agent != next_agent {
                    session_config_changed = true;
                }
                job.agent = next_agent;
            }
            if let Some(argv) = p.argv {
                if job.argv != argv {
                    session_config_changed = true;
                }
                job.argv = argv;
            }
            if let Some(line) = p.line {
                job.line = clean_opt(Some(line));
            }
            if let Some(model) = p.model {
                let next_model = clean_opt(Some(model));
                if job.model != next_model {
                    session_config_changed = true;
                }
                job.model = next_model;
            }
            if let Some(effort) = p.effort {
                let next_effort = clean_opt(Some(effort));
                if job.effort != next_effort {
                    session_config_changed = true;
                }
                job.effort = next_effort;
            }
            if let Some(mode) = p.mode {
                let next_mode = clean_opt(Some(mode));
                if job.mode != next_mode {
                    session_config_changed = true;
                }
                job.mode = next_mode;
            }
            if let Some(perms) = p.permissions {
                job.permissions = Some(perms);
            }
            if let Some(sp) = p.system_prompt {
                job.system_prompt = clean_opt(Some(sp));
            }
            if let Some(no_mcp) = p.no_mcp {
                job.no_mcp = no_mcp;
            }
            if let Some(env) = p.env {
                job.env = env;
            }
            if let Some(labels) = p.labels {
                job.labels = labels;
            }
            if let Some(target) = p.target {
                job.target = clean_opt(Some(target)).map(|t| runner::strip_machine_prefix(&t).to_string());
            }
            if let Some(keep) = p.keep_session {
                job.keep_session = keep;
            }
            if let Some(reuse) = p.reuse_session {
                job.reuse_session = reuse;
                if !reuse {
                    job.warm_target = None;
                }
            }
            if session_config_changed {
                job.warm_target = None;
            }
            if let Some(cont) = p.continuity {
                job.continuity = cont;
            }
            if let Some(ctx) = p.context_from {
                job.context_from = ctx.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
            if let Some(rep) = p.repeat {
                job.repeat_times = (rep > 0).then_some(rep);
            }
            if let Some(g) = p.grace_minutes {
                job.grace_minutes = Some(g);
            }
            if let Some(cu) = p.catch_up {
                job.catch_up = cu;
            }
            if let Some(to) = p.timeout_secs {
                job.timeout_secs = Some(to);
            }
            if let Some(acc) = p.notify_im_account {
                job.notify_im_account = clean_opt(Some(acc));
            }
            if let Some(peer) = p.notify_im_peer {
                job.notify_im_peer = clean_opt(Some(peer));
            }
            if let Some(policy) = p.notify_im_on {
                job.notify_im_on = normalize_notify_im_on(Some(policy))?;
            }

            validate_execution_target(
                job.kind,
                job.agent.as_deref(),
                &job.argv,
                job.line.as_deref(),
                job.target.as_deref(),
            )?;

            if schedule_changed {
                if job.schedule.is_manual() {
                    job.next_run_at_ms = None;
                    job.next_run_at = None;
                    if matches!(job.state, CronJobState::Completed | CronJobState::Error) && job.paused_at_ms.is_none()
                    {
                        job.enabled = true;
                        job.state = CronJobState::Scheduled;
                        job.repeat_completed = 0;
                    }
                } else if job.is_runnable() {
                    let next_ms = compute_next_run_ms(&job.schedule, now, &tz)
                        .ok_or_else(|| RpcError::invalid_params("updated schedule has no upcoming run time"))?;
                    job.next_run_at_ms = Some(next_ms);
                    job.next_run_at = Some(format_iso_ms(next_ms, &tz));
                } else if matches!(job.state, CronJobState::Completed | CronJobState::Error)
                    && job.paused_at_ms.is_none()
                    && let Some(next_ms) = compute_next_run_ms(&job.schedule, now, &tz)
                {
                    job.enabled = true;
                    job.state = CronJobState::Scheduled;
                    job.repeat_completed = 0;
                    job.next_run_at_ms = Some(next_ms);
                    job.next_run_at = Some(format_iso_ms(next_ms, &tz));
                }
            }
            job.updated_at_ms = now;
            let decorated = Self::decorate(&job, &inner.active);
            inner.store.jobs[idx] = job;
            inner.store.save_jobs(now).map_err(|e| RpcError::internal(format!("failed to save cron jobs: {e}")))?;
            decorated
        };

        self.notify_change(core);
        Ok(updated)
    }

    pub fn pause(&self, core: &Core, p: CronPauseParams) -> Result<CronJob, RpcError> {
        let now = now_ms();
        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let idx = inner.store.resolve_index(&p.job)?;
            let job = &mut inner.store.jobs[idx];
            job.enabled = false;
            job.state = CronJobState::Paused;
            job.paused_at_ms = Some(now);
            job.paused_reason = clean_opt(p.reason);
            job.next_run_at_ms = None;
            job.next_run_at = None;
            job.updated_at_ms = now;
            let job_snap = job.clone();
            let decorated = Self::decorate(&job_snap, &inner.active);
            inner.store.save_jobs(now).map_err(|e| RpcError::internal(format!("failed to save cron jobs: {e}")))?;
            decorated
        };
        self.notify_change(core);
        Ok(updated)
    }

    pub fn resume(&self, core: &Core, p: CronResumeParams) -> Result<CronJob, RpcError> {
        let now = now_ms();
        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let idx = inner.store.resolve_index(&p.job)?;
            let job = &mut inner.store.jobs[idx];
            let tz = TimeZone::parse(job.timezone.as_deref())?;

            let next_ms = if p.run_now {
                Some(now)
            } else if let Some(at) = p.at.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(parse_iso_timestamp_ms(at, &tz)?)
            } else if job.schedule.is_manual() {
                None
            } else {
                Some(compute_next_run_ms(&job.schedule, now, &tz).ok_or_else(|| {
                    RpcError::invalid_params("cannot compute next run for this job; pass --at <ISO> or --run-now")
                })?)
            };

            job.enabled = true;
            job.state = CronJobState::Scheduled;
            job.paused_at_ms = None;
            job.paused_reason = None;
            job.next_run_at_ms = next_ms;
            job.next_run_at = next_ms.map(|ms| format_iso_ms(ms, &tz));
            job.updated_at_ms = now;
            let job_snap = job.clone();
            let decorated = Self::decorate(&job_snap, &inner.active);
            inner.store.save_jobs(now).map_err(|e| RpcError::internal(format!("failed to save cron jobs: {e}")))?;
            decorated
        };
        self.notify_change(core);
        Ok(updated)
    }

    pub fn cancel(&self, core: &Core, p: CronCancelParams) -> Result<CronCancelResult, RpcError> {
        let res = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let idx = inner.store.resolve_index(&p.job)?;
            let job_id = inner.store.jobs[idx].id.clone();
            if let Some(act) = inner.active.get(&job_id) {
                let reason = clean_opt(p.reason).unwrap_or_else(|| "cancelled by operator".into());
                let _ = act.cancel_tx.send(Some(reason));
                CronCancelResult {
                    cancelled: true,
                    job_id,
                    run_id: Some(act.run_id.clone()),
                    target: act.target.clone(),
                }
            } else {
                CronCancelResult { cancelled: false, job_id, run_id: None, target: None }
            }
        };
        if res.cancelled {
            self.notify_change(core);
        }
        Ok(res)
    }

    pub fn remove(&self, core: &Core, p: CronRemoveParams) -> Result<CronRemoveResult, RpcError> {
        let now = now_ms();
        let (removed, name) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let idx = inner.store.resolve_index(&p.job)?;
            let job = inner.store.jobs.remove(idx);
            if let Some(act) = inner.active.get(&job.id) {
                let _ = act.cancel_tx.send(Some("job removed while running".into()));
            }
            inner.store.remove_job_outputs(&job.id);
            inner.store.save_jobs(now).map_err(|e| RpcError::internal(format!("failed to save cron jobs: {e}")))?;
            (job.id, job.name)
        };
        self.notify_change(core);
        Ok(CronRemoveResult { removed, name })
    }

    pub fn runs(&self, p: CronRunsParams) -> Result<CronRunsResult, RpcError> {
        let limit = p.limit.unwrap_or(20).clamp(1, 500);
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let filter_id = match p.job.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(r) => Some(inner.store.resolve_job_filter(r)?),
            None => None,
        };
        let trashed_count = inner.store.trashed_count_for(filter_id.as_deref());
        let mut runs: Vec<CronRunRecord> = inner
            .store
            .runs
            .iter()
            .rev()
            .filter(|r| r.is_trashed() == p.trash && filter_id.as_deref().is_none_or(|id| r.job_id == id))
            .cloned()
            .collect();
        if p.trash {
            runs.sort_by(|a, b| {
                b.trashed_at_ms
                    .unwrap_or(0)
                    .cmp(&a.trashed_at_ms.unwrap_or(0))
                    .then_with(|| b.started_at_ms.cmp(&a.started_at_ms))
            });
        }
        runs.truncate(limit);
        Ok(CronRunsResult { runs, trashed_count })
    }

    pub async fn trash_runs(&self, core: &Arc<Core>, p: CronRunTrashParams) -> Result<CronRunMutationResult, RpcError> {
        let now = now_ms();
        let trashed_iso = format_iso_ms(now, &TimeZone::Local);
        let (mut res, candidate_targets) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let mut affected_ids: Vec<String> = Vec::new();
            let mut affected_targets: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            let mut touched_jobs: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            let scope_job_id: Option<String>;

            if let Some(run_ref) = p.run_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let idx = inner.store.resolve_run_index(run_ref)?;
                let run = &mut inner.store.runs[idx];
                if !run.status.is_terminal() {
                    return Err(RpcError::new(
                        "busy",
                        format!("cannot move running cron execution {} to recycle bin", run.run_id),
                        "cancel it first with `h2 cron cancel`",
                    ));
                }
                if run.is_trashed() {
                    return Err(RpcError::new(
                        "invalid_state",
                        format!("cron run {} is already in the recycle bin", run.run_id),
                        "use `h2 cron run-purge` to delete permanently or `h2 cron run-restore` to restore",
                    ));
                }
                run.trashed_at_ms = Some(now);
                run.trashed_at = Some(trashed_iso);
                if let Some(t) = run.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    affected_targets.insert(t.to_string());
                }
                affected_ids.push(run.run_id.clone());
                scope_job_id = Some(run.job_id.clone());
                touched_jobs.insert(run.job_id.clone());
            } else if let Some(job_ref) = p.job.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let job_id = inner.store.resolve_job_filter(job_ref)?;
                for run in inner.store.runs.iter_mut() {
                    if run.job_id == job_id && !run.is_trashed() && run.status.is_terminal() {
                        run.trashed_at_ms = Some(now);
                        run.trashed_at = Some(trashed_iso.clone());
                        if let Some(t) = run.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            affected_targets.insert(t.to_string());
                        }
                        affected_ids.push(run.run_id.clone());
                    }
                }
                if !affected_ids.is_empty() {
                    touched_jobs.insert(job_id.clone());
                }
                scope_job_id = Some(job_id);
            } else if p.all {
                for run in inner.store.runs.iter_mut() {
                    if !run.is_trashed() && run.status.is_terminal() {
                        run.trashed_at_ms = Some(now);
                        run.trashed_at = Some(trashed_iso.clone());
                        if let Some(t) = run.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            affected_targets.insert(t.to_string());
                        }
                        affected_ids.push(run.run_id.clone());
                        touched_jobs.insert(run.job_id.clone());
                    }
                }
                scope_job_id = None;
            } else {
                return Err(RpcError::invalid_params("give `run_id`, `job`, or `all: true`"));
            }

            let active_targets: std::collections::BTreeSet<String> = inner
                .active
                .values()
                .filter_map(|a| a.target.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
                .collect();
            let closable_targets: Vec<String> =
                affected_targets.into_iter().filter(|t| !active_targets.contains(t)).collect();

            let mut jobs_dirty = false;
            if !closable_targets.is_empty() {
                for job in inner.store.jobs.iter_mut() {
                    if job.warm_target.as_deref().is_some_and(|w| closable_targets.iter().any(|t| t == w)) {
                        job.warm_target = None;
                        jobs_dirty = true;
                    }
                }
            }
            for jid in &touched_jobs {
                if inner.store.sync_job_last_run(jid) {
                    jobs_dirty = true;
                }
            }
            if !affected_ids.is_empty() {
                inner.store.save_runs().map_err(|e| RpcError::internal(format!("failed to save cron runs: {e}")))?;
                if jobs_dirty {
                    inner
                        .store
                        .save_jobs(now)
                        .map_err(|e| RpcError::internal(format!("failed to save cron jobs: {e}")))?;
                }
            }
            let trashed_count = inner.store.trashed_count_for(scope_job_id.as_deref());
            (
                CronRunMutationResult {
                    count: affected_ids.len(),
                    run_ids: affected_ids,
                    deleted_files: 0,
                    trashed_count,
                    closed_targets: Vec::new(),
                },
                closable_targets,
            )
        };
        res.closed_targets = close_run_targets(core, candidate_targets).await;
        if res.count > 0 || !res.closed_targets.is_empty() {
            self.notify_change(core);
        }
        Ok(res)
    }

    pub fn restore_runs(&self, core: &Core, p: CronRunRestoreParams) -> Result<CronRunMutationResult, RpcError> {
        let now = now_ms();
        let res = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let mut affected_ids: Vec<String> = Vec::new();
            let mut touched_jobs: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            let scope_job_id: Option<String>;

            if let Some(run_ref) = p.run_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let idx = inner.store.resolve_run_index(run_ref)?;
                let run = &mut inner.store.runs[idx];
                if !run.is_trashed() {
                    return Err(RpcError::new(
                        "invalid_state",
                        format!("cron run {} is not in the recycle bin", run.run_id),
                        "",
                    ));
                }
                run.trashed_at_ms = None;
                run.trashed_at = None;
                affected_ids.push(run.run_id.clone());
                scope_job_id = Some(run.job_id.clone());
                touched_jobs.insert(run.job_id.clone());
            } else if let Some(job_ref) = p.job.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let job_id = inner.store.resolve_job_filter(job_ref)?;
                for run in inner.store.runs.iter_mut() {
                    if run.job_id == job_id && run.is_trashed() {
                        run.trashed_at_ms = None;
                        run.trashed_at = None;
                        affected_ids.push(run.run_id.clone());
                    }
                }
                if !affected_ids.is_empty() {
                    touched_jobs.insert(job_id.clone());
                }
                scope_job_id = Some(job_id);
            } else if p.all {
                for run in inner.store.runs.iter_mut() {
                    if run.is_trashed() {
                        run.trashed_at_ms = None;
                        run.trashed_at = None;
                        affected_ids.push(run.run_id.clone());
                        touched_jobs.insert(run.job_id.clone());
                    }
                }
                scope_job_id = None;
            } else {
                return Err(RpcError::invalid_params("give `run_id`, `job`, or `all: true`"));
            }

            let mut jobs_dirty = false;
            for jid in &touched_jobs {
                if inner.store.sync_job_last_run(jid) {
                    jobs_dirty = true;
                }
            }
            if !affected_ids.is_empty() {
                inner.store.save_runs().map_err(|e| RpcError::internal(format!("failed to save cron runs: {e}")))?;
                if jobs_dirty {
                    inner
                        .store
                        .save_jobs(now)
                        .map_err(|e| RpcError::internal(format!("failed to save cron jobs: {e}")))?;
                }
            }
            let trashed_count = inner.store.trashed_count_for(scope_job_id.as_deref());
            CronRunMutationResult {
                count: affected_ids.len(),
                run_ids: affected_ids,
                deleted_files: 0,
                trashed_count,
                closed_targets: Vec::new(),
            }
        };
        if res.count > 0 {
            self.notify_change(core);
        }
        Ok(res)
    }

    pub async fn purge_run(&self, core: &Arc<Core>, p: CronRunPurgeParams) -> Result<CronRunMutationResult, RpcError> {
        let now = now_ms();
        let (mut res, candidate_targets) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let idx = inner.store.resolve_run_index(&p.run_id)?;
            let run = &inner.store.runs[idx];
            if !run.status.is_terminal() {
                return Err(RpcError::new(
                    "busy",
                    format!("cannot delete running cron execution {}", run.run_id),
                    "cancel it first with `h2 cron cancel`",
                ));
            }
            if !run.is_trashed() && !p.force {
                return Err(RpcError::new(
                    "invalid_state",
                    format!("cron run {} is not in the recycle bin", run.run_id),
                    "move it to the recycle bin with `h2 cron run-trash` first, or pass `--force`",
                ));
            }
            let removed = inner.store.runs.remove(idx);
            let active_targets: std::collections::BTreeSet<String> = inner
                .active
                .values()
                .filter_map(|a| a.target.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
                .collect();
            let closable_targets: Vec<String> = removed
                .target
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !active_targets.contains(*s))
                .map(str::to_string)
                .into_iter()
                .collect();
            let deleted_files = usize::from(inner.store.remove_run_output_file(removed.output_path.as_deref()));
            let mut jobs_dirty = inner.store.sync_job_last_run(&removed.job_id);
            if !closable_targets.is_empty() {
                for job in inner.store.jobs.iter_mut() {
                    if job.warm_target.as_deref().is_some_and(|w| closable_targets.iter().any(|t| t == w)) {
                        job.warm_target = None;
                        jobs_dirty = true;
                    }
                }
            }
            inner.store.save_runs().map_err(|e| RpcError::internal(format!("failed to save cron runs: {e}")))?;
            if jobs_dirty {
                inner.store.save_jobs(now).map_err(|e| RpcError::internal(format!("failed to save cron jobs: {e}")))?;
            }
            let trashed_count = inner.store.trashed_count_for(Some(&removed.job_id));
            (
                CronRunMutationResult {
                    run_ids: vec![removed.run_id],
                    count: 1,
                    deleted_files,
                    trashed_count,
                    closed_targets: Vec::new(),
                },
                closable_targets,
            )
        };
        res.closed_targets = close_run_targets(core, candidate_targets).await;
        self.notify_change(core);
        Ok(res)
    }

    pub async fn empty_runs_trash(
        &self,
        core: &Arc<Core>,
        p: CronRunsEmptyTrashParams,
    ) -> Result<CronRunMutationResult, RpcError> {
        let now = now_ms();
        let (mut res, candidate_targets) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let scope_job_id = match p.job.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(r) => Some(inner.store.resolve_job_filter(r)?),
                None => None,
            };
            let mut kept: Vec<CronRunRecord> = Vec::with_capacity(inner.store.runs.len());
            let mut removed_ids: Vec<String> = Vec::new();
            let mut removed_paths: Vec<Option<String>> = Vec::new();
            let mut affected_targets: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            let mut touched_jobs: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            for run in inner.store.runs.drain(..) {
                if run.is_trashed() && scope_job_id.as_deref().is_none_or(|id| run.job_id == id) {
                    if let Some(t) = run.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        affected_targets.insert(t.to_string());
                    }
                    removed_ids.push(run.run_id);
                    removed_paths.push(run.output_path);
                    touched_jobs.insert(run.job_id);
                } else {
                    kept.push(run);
                }
            }
            inner.store.runs = kept;
            let active_targets: std::collections::BTreeSet<String> = inner
                .active
                .values()
                .filter_map(|a| a.target.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
                .collect();
            let closable_targets: Vec<String> =
                affected_targets.into_iter().filter(|t| !active_targets.contains(t)).collect();
            let mut deleted_files = 0usize;
            for path in removed_paths {
                if inner.store.remove_run_output_file(path.as_deref()) {
                    deleted_files += 1;
                }
            }
            let mut jobs_dirty = false;
            if !closable_targets.is_empty() {
                for job in inner.store.jobs.iter_mut() {
                    if job.warm_target.as_deref().is_some_and(|w| closable_targets.iter().any(|t| t == w)) {
                        job.warm_target = None;
                        jobs_dirty = true;
                    }
                }
            }
            for jid in &touched_jobs {
                if inner.store.sync_job_last_run(jid) {
                    jobs_dirty = true;
                }
            }
            if !removed_ids.is_empty() {
                inner.store.save_runs().map_err(|e| RpcError::internal(format!("failed to save cron runs: {e}")))?;
                if jobs_dirty {
                    inner
                        .store
                        .save_jobs(now)
                        .map_err(|e| RpcError::internal(format!("failed to save cron jobs: {e}")))?;
                }
            }
            let trashed_count = inner.store.trashed_count_for(scope_job_id.as_deref());
            (
                CronRunMutationResult {
                    count: removed_ids.len(),
                    run_ids: removed_ids,
                    deleted_files,
                    trashed_count,
                    closed_targets: Vec::new(),
                },
                closable_targets,
            )
        };
        res.closed_targets = close_run_targets(core, candidate_targets).await;
        if res.count > 0 || !res.closed_targets.is_empty() {
            self.notify_change(core);
        }
        Ok(res)
    }

    pub fn read_output(&self, p: CronOutputParams) -> Result<CronOutputResult, RpcError> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let run = if let Some(run_id) = p.run_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let idx = inner.store.resolve_run_index(run_id)?;
            inner.store.runs[idx].clone()
        } else if let Some(job_ref) = p.job.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let idx = inner.store.resolve_index(job_ref)?;
            let job_id = inner.store.jobs[idx].id.clone();
            inner
                .store
                .runs
                .iter()
                .rev()
                .find(|r| r.job_id == job_id && !r.is_trashed() && r.output_path.is_some())
                .cloned()
                .ok_or_else(|| {
                    RpcError::new(
                        "not_found",
                        format!("no archived output yet for job {job_ref:?}"),
                        "run the job first",
                    )
                })?
        } else {
            return Err(RpcError::invalid_params("give either `run_id` or `job`"));
        };

        let path = run
            .output_path
            .clone()
            .ok_or_else(|| RpcError::new("not_found", format!("run {} has no archived output file", run.run_id), ""))?;
        let content = std::fs::read_to_string(&path)
            .map_err(|e| RpcError::new("not_found", format!("cannot read output {}: {e}", path), ""))?;
        Ok(CronOutputResult {
            run_id: run.run_id,
            job_id: run.job_id,
            job_name: run.job_name,
            status: run.status,
            path,
            content,
        })
    }

    /// Manually trigger a task now (supports `mode: current` for in-agent / target execution
    /// or `mode: new` for spawning a fresh Agent, plus synchronous `wait: true`).
    pub async fn run_manual(self: &Arc<Self>, core: &Arc<Core>, p: CronRunParams) -> Result<CronRunResult, RpcError> {
        let extra = clean_opt(p.prompt);
        let target_override = clean_opt(p.target).map(|t| runner::strip_machine_prefix(&t).to_string());
        let caller = clean_opt(p.caller).map(|c| runner::strip_machine_prefix(&c).to_string());

        enum ResolvedExec {
            Inline { caller_addr: String },
            Dispatch { mode: CronExecutionMode, opts: RunDispatchOptions },
        }

        let exec_plan = match p.mode {
            Some(CronExecutionMode::New) => ResolvedExec::Dispatch {
                mode: CronExecutionMode::New,
                opts: RunDispatchOptions { force_new: true, override_target: None },
            },
            Some(CronExecutionMode::Current) => {
                if let Some(t) = target_override {
                    if caller.as_deref() == Some(t.as_str()) {
                        ResolvedExec::Inline { caller_addr: t }
                    } else {
                        ResolvedExec::Dispatch {
                            mode: CronExecutionMode::Current,
                            opts: RunDispatchOptions { force_new: false, override_target: Some(t) },
                        }
                    }
                } else if let Some(c) = caller {
                    ResolvedExec::Inline { caller_addr: c }
                } else {
                    return Err(RpcError::invalid_params(
                        "execution mode 'current' requires an active Agent context (pass `--target <a*|t*>` or run from inside an Agent)",
                    ));
                }
            }
            None => {
                if let Some(t) = target_override {
                    if caller.as_deref() == Some(t.as_str()) {
                        ResolvedExec::Inline { caller_addr: t }
                    } else {
                        ResolvedExec::Dispatch {
                            mode: CronExecutionMode::Current,
                            opts: RunDispatchOptions { force_new: false, override_target: Some(t) },
                        }
                    }
                } else if let Some(c) = caller {
                    // Default when invoked from inside an Agent: execute inline in the current Agent.
                    ResolvedExec::Inline { caller_addr: c }
                } else {
                    ResolvedExec::Dispatch { mode: CronExecutionMode::New, opts: RunDispatchOptions::default() }
                }
            }
        };

        if let ResolvedExec::Inline { caller_addr } = exec_plan {
            let (job_snapshot, run_record, assembled_prompt, task_cwd, instruction) = {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let idx = inner.store.resolve_index(&p.job)?;
                let job = inner.store.jobs[idx].clone();
                let now = now_ms();
                let tz = TimeZone::parse(job.timezone.as_deref()).unwrap_or(TimeZone::Local);
                let run_id = generate_id("r");
                let continuity_body = if job.continuity {
                    inner.store.read_latest_output_body(&job.id).map(|(_, body)| body)
                } else {
                    None
                };
                let upstream_contexts: Vec<(String, String)> = job
                    .context_from
                    .iter()
                    .filter(|r| r.as_str() != job.id.as_str())
                    .filter_map(|r| inner.store.read_latest_output_body(r))
                    .collect();
                let mut assembled =
                    assemble_prompt(&job, now, &tz, continuity_body.as_deref(), &upstream_contexts, extra.as_deref());
                if assembled.is_empty()
                    && let Some(line) = job.line.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    let seq_tag = if job.seq > 0 { format!(" #{}", job.seq) } else { String::new() };
                    assembled = format!(
                        "[Task{seq_tag}: {} ({})]\n[Run Time: {}]\n\nRun shell command:\n```\n{line}\n```",
                        job.name,
                        job.id,
                        format_iso_ms(now, &tz),
                    );
                }
                let iso = format_iso_ms(now, &tz);
                let preview = format!("Dispatched inline to current agent {caller_addr}");
                let rec = CronRunRecord {
                    run_id: run_id.clone(),
                    job_id: job.id.clone(),
                    job_seq: (job.seq > 0).then_some(job.seq),
                    job_name: job.name.clone(),
                    trigger: CronTrigger::Manual,
                    status: CronRunStatus::Completed,
                    kind: job.kind,
                    agent: job.agent.clone().or_else(|| job.argv.first().cloned()),
                    target: Some(caller_addr),
                    scheduled_at_ms: None,
                    started_at_ms: now,
                    started_at: iso.clone(),
                    finished_at_ms: Some(now),
                    finished_at: Some(iso.clone()),
                    duration_ms: Some(0),
                    exit_reason: Some("inline_current".into()),
                    error: None,
                    output_path: None,
                    output_preview: Some(preview),
                    trashed_at_ms: None,
                    trashed_at: None,
                    im_notified: None,
                    im_notify_error: None,
                    machine: None,
                };
                inner.store.runs.push(rec.clone());
                if let Some(j) = inner.store.jobs.get_mut(idx) {
                    j.last_run_at_ms = Some(now);
                    j.last_run_at = Some(iso);
                    j.last_status = Some(CronRunStatus::Completed);
                    j.last_run_id = Some(run_id);
                    j.last_error = None;
                    j.updated_at_ms = now;
                }
                let _ = inner.store.save_jobs(now);
                let _ = inner.store.save_runs();
                let decorated = Self::decorate(&inner.store.jobs[idx], &inner.active);
                let code = if job.seq > 0 { format!("#{}", job.seq) } else { job.id.clone() };
                let cwd_note = job.cwd.as_deref().map(|d| format!(" (working directory: `{d}`)")).unwrap_or_default();
                let instruction = format!(
                    "Execute task {code} ({}) directly in your current Agent session{cwd_note} following the `prompt` field. \
                     Use `mode: \"new\"` only when you want to spawn a separate Agent session.",
                    job.name
                );
                (decorated, rec, assembled, job.cwd, instruction)
            };
            self.notify_change(core);
            return Ok(CronRunResult {
                job: job_snapshot,
                run: run_record,
                output: None,
                execution_mode: Some(CronExecutionMode::Current),
                inline: true,
                prompt: Some(assembled_prompt),
                cwd: task_cwd,
                instruction: Some(instruction),
            });
        }

        let ResolvedExec::Dispatch { mode: exec_mode, opts: dispatch_opts } = exec_plan else { unreachable!() };

        let (job_snapshot, run_record, handle) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let idx = inner.store.resolve_index(&p.job)?;
            let job = inner.store.jobs[idx].clone();
            if inner.active.contains_key(&job.id) {
                return Err(RpcError::new(
                    "busy",
                    format!("task {} ({}) is already running", job.name, job.id),
                    "wait for it or cancel with `h2 cron cancel`",
                ));
            }
            let now = now_ms();
            let (run_rec, handle) = self.spawn_execution_locked(
                &mut inner,
                core,
                job,
                CronTrigger::Manual,
                None,
                now,
                extra,
                dispatch_opts,
            )?;
            let decorated = Self::decorate(&inner.store.jobs[idx], &inner.active);
            (decorated, run_rec, handle)
        };
        self.notify_change(core);

        if p.wait {
            let (final_run, output) =
                handle.await.map_err(|e| RpcError::internal(format!("cron task panicked: {e}")))?;
            let final_job = self.get(&job_snapshot.id).unwrap_or(job_snapshot);
            Ok(CronRunResult {
                job: final_job,
                run: final_run,
                output: Some(output),
                execution_mode: Some(exec_mode),
                inline: false,
                prompt: None,
                cwd: None,
                instruction: None,
            })
        } else {
            Ok(CronRunResult {
                job: job_snapshot,
                run: run_record,
                output: None,
                execution_mode: Some(exec_mode),
                inline: false,
                prompt: None,
                cwd: None,
                instruction: None,
            })
        }
    }

    /// Evaluate all due jobs once (called by the background ticker or explicitly via `cron.tick`).
    pub async fn tick(self: &Arc<Self>, core: &Arc<Core>, wait: bool) -> Result<CronTickResult, RpcError> {
        let now = now_ms();
        let mut dispatched = Vec::new();
        let mut missed = Vec::new();
        let mut runs = Vec::new();
        let mut handles = Vec::new();
        let mut changed = false;

        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.last_tick_at_ms = Some(now);
            let job_ids: Vec<String> = inner.store.jobs.iter().map(|j| j.id.clone()).collect();

            for job_id in job_ids {
                let Some(idx) = inner.store.jobs.iter().position(|j| j.id == job_id) else {
                    continue;
                };
                if !inner.store.jobs[idx].is_runnable() || inner.store.jobs[idx].schedule.is_manual() {
                    continue;
                }
                let Some(due_ms) = inner.store.jobs[idx].next_run_at_ms else {
                    continue;
                };
                if due_ms > now {
                    continue;
                }
                if inner.active.contains_key(&job_id) {
                    continue;
                }

                let job = inner.store.jobs[idx].clone();
                let tz = TimeZone::parse(job.timezone.as_deref()).unwrap_or(TimeZone::Local);
                let lateness_secs = now.saturating_sub(due_ms) / 1000;
                let grace_secs = compute_grace_secs(&job.schedule, job.grace_minutes, now, &tz);

                // Determine whether this due occurrence fires on-time, catches up, or is skipped as missed.
                let decision = if lateness_secs <= grace_secs {
                    TickDecision::Fire(CronTrigger::Scheduled)
                } else if !job.schedule.is_recurring() {
                    TickDecision::MissedOneShot
                } else if job.catch_up && job.grace_minutes != Some(0) {
                    TickDecision::Fire(CronTrigger::CatchUp)
                } else {
                    TickDecision::SkipMissedRecurring
                };

                // At-most-once: advance `next_run_at` BEFORE dispatching so a mid-run crash never re-fires.
                match decision {
                    TickDecision::MissedOneShot => {
                        let rec = make_missed_record(&job, due_ms, now, &tz, "one-shot missed beyond grace window");
                        inner.store.runs.push(rec.clone());
                        let j = &mut inner.store.jobs[idx];
                        j.enabled = false;
                        j.state = CronJobState::Completed;
                        j.next_run_at_ms = None;
                        j.next_run_at = None;
                        j.last_status = Some(CronRunStatus::Missed);
                        j.last_run_id = Some(rec.run_id.clone());
                        j.updated_at_ms = now;
                        missed.push(job_id.clone());
                        runs.push(rec);
                        changed = true;
                    }
                    TickDecision::SkipMissedRecurring => {
                        let rec = make_missed_record(&job, due_ms, now, &tz, "skipped overdue run past grace window");
                        inner.store.runs.push(rec.clone());
                        let next_ms = compute_next_run_ms(&job.schedule, now, &tz);
                        let j = &mut inner.store.jobs[idx];
                        j.next_run_at_ms = next_ms;
                        j.next_run_at = next_ms.map(|ms| format_iso_ms(ms, &tz));
                        j.last_status = Some(CronRunStatus::Missed);
                        j.last_run_id = Some(rec.run_id.clone());
                        j.updated_at_ms = now;
                        if next_ms.is_none() {
                            j.state = CronJobState::Error;
                        }
                        missed.push(job_id.clone());
                        runs.push(rec);
                        changed = true;
                    }
                    TickDecision::Fire(trigger) => {
                        // Advance schedule before spawning!
                        {
                            let j = &mut inner.store.jobs[idx];
                            if j.schedule.is_recurring() {
                                let next_ms = compute_next_run_ms(&j.schedule, now, &tz);
                                j.next_run_at_ms = next_ms;
                                j.next_run_at = next_ms.map(|ms| format_iso_ms(ms, &tz));
                            } else {
                                j.enabled = false;
                                j.state = CronJobState::Completed;
                                j.next_run_at_ms = None;
                                j.next_run_at = None;
                            }
                            j.updated_at_ms = now;
                        }
                        let (rec, handle) = self.spawn_execution_locked(
                            &mut inner,
                            core,
                            job,
                            trigger,
                            Some(due_ms),
                            now,
                            None,
                            RunDispatchOptions::default(),
                        )?;
                        dispatched.push(job_id.clone());
                        runs.push(rec);
                        handles.push(handle);
                        changed = true;
                    }
                }
            }

            if changed {
                let _ = inner.store.save_jobs(now);
                let _ = inner.store.save_runs();
            }
        }

        if changed {
            self.notify_change(core);
        }

        if wait && !handles.is_empty() {
            let mut completed_runs = Vec::new();
            for h in handles {
                if let Ok((rec, _)) = h.await {
                    completed_runs.push(rec);
                }
            }
            // Replace initial running records with final records for dispatched runs.
            let mut final_runs: Vec<CronRunRecord> =
                runs.into_iter().filter(|r| r.status == CronRunStatus::Missed).collect();
            final_runs.extend(completed_runs);
            return Ok(CronTickResult { dispatched, missed, runs: final_runs });
        }

        Ok(CronTickResult { dispatched, missed, runs })
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_execution_locked(
        self: &Arc<Self>,
        inner: &mut CronInner,
        core: &Arc<Core>,
        job: CronJob,
        trigger: CronTrigger,
        scheduled_at_ms: Option<u64>,
        started_ms: u64,
        extra_prompt: Option<String>,
        dispatch_opts: RunDispatchOptions,
    ) -> Result<(CronRunRecord, tokio::task::JoinHandle<(CronRunRecord, String)>), RpcError> {
        let tz = TimeZone::parse(job.timezone.as_deref()).unwrap_or(TimeZone::Local);
        let run_id = generate_id("r");

        // Gather optional continuity / context_from inputs while holding store lock.
        let continuity_body =
            if job.continuity { inner.store.read_latest_output_body(&job.id).map(|(_, body)| body) } else { None };
        let upstream_contexts: Vec<(String, String)> = job
            .context_from
            .iter()
            .filter(|r| r.as_str() != job.id.as_str())
            .filter_map(|r| inner.store.read_latest_output_body(r))
            .collect();

        let prompt = assemble_prompt(
            &job,
            started_ms,
            &tz,
            continuity_body.as_deref(),
            &upstream_contexts,
            extra_prompt.as_deref(),
        );

        let initial_target = dispatch_opts
            .override_target
            .clone()
            .or_else(|| (!dispatch_opts.force_new).then(|| job.target.clone()).flatten());

        let initial_record = CronRunRecord {
            run_id: run_id.clone(),
            job_id: job.id.clone(),
            job_seq: (job.seq > 0).then_some(job.seq),
            job_name: job.name.clone(),
            trigger,
            status: CronRunStatus::Running,
            kind: job.kind,
            agent: job.agent.clone().or_else(|| job.argv.first().cloned()),
            target: initial_target.clone(),
            scheduled_at_ms,
            started_at_ms: started_ms,
            started_at: format_iso_ms(started_ms, &tz),
            finished_at_ms: None,
            finished_at: None,
            duration_ms: None,
            exit_reason: None,
            error: None,
            output_path: None,
            output_preview: None,
            trashed_at_ms: None,
            trashed_at: None,
            im_notified: None,
            im_notify_error: None,
            machine: None,
        };

        let (cancel_tx, cancel_rx) = watch::channel(None);
        inner.active.insert(job.id.clone(), ActiveRun { run_id: run_id.clone(), target: initial_target, cancel_tx });
        inner.store.runs.push(initial_record.clone());
        let _ = inner.store.save_runs();

        let this = Arc::clone(self);
        let core_bg = Arc::clone(core);
        let sem = Arc::clone(&self.semaphore);
        let job_id_bg = job.id.clone();
        let run_id_bg = run_id;
        let mut record_bg = initial_record.clone();

        let handle = tokio::spawn(async move {
            let _permit = sem.acquire_owned().await.ok();
            let this_target = Arc::clone(&this);
            let core_target = Arc::clone(&core_bg);
            let job_id_target = job_id_bg.clone();
            let run_id_target = run_id_bg.clone();
            let on_target: runner::TargetHook = Box::new(move |addr: String| {
                {
                    let mut guard = this_target.inner.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(act) = guard.active.get_mut(&job_id_target) {
                        act.target = Some(addr.clone());
                    }
                    if let Some(r) = guard.store.runs.iter_mut().rev().find(|r| r.run_id == run_id_target) {
                        r.target = Some(addr);
                    }
                }
                this_target.notify_change(&core_target);
            });

            let outcome = execute_job(&core_bg, &job, &run_id_bg, &prompt, dispatch_opts, cancel_rx, on_target).await;
            let fin_ms = now_ms();
            let tz = TimeZone::parse(job.timezone.as_deref()).unwrap_or(TimeZone::Local);

            record_bg.status = outcome.status;
            record_bg.target = outcome.target.or(record_bg.target);
            record_bg.finished_at_ms = Some(fin_ms);
            record_bg.finished_at = Some(format_iso_ms(fin_ms, &tz));
            record_bg.duration_ms = Some(fin_ms.saturating_sub(record_bg.started_at_ms));
            record_bg.exit_reason = outcome.exit_reason;
            record_bg.error = outcome.error;
            record_bg.output_preview = make_preview(&outcome.output);

            {
                let mut guard = this.inner.lock().unwrap_or_else(|p| p.into_inner());
                guard.active.remove(&job_id_bg);

                if let Ok(path) = guard.store.write_run_output(&job, &record_bg, &outcome.output) {
                    record_bg.output_path = Some(path.display().to_string());
                }

                if let Some(existing) = guard.store.runs.iter_mut().rev().find(|r| r.run_id == run_id_bg) {
                    *existing = record_bg.clone();
                } else {
                    guard.store.runs.push(record_bg.clone());
                }

                if let Some(j) = guard.store.jobs.iter_mut().find(|j| j.id == job_id_bg) {
                    j.last_run_at_ms = Some(fin_ms);
                    j.last_run_at = record_bg.finished_at.clone();
                    j.last_status = Some(record_bg.status);
                    j.last_run_id = Some(record_bg.run_id.clone());
                    j.last_error = record_bg.error.clone();
                    if record_bg.output_path.is_some() {
                        j.last_output_path = record_bg.output_path.clone();
                    }
                    if record_bg.output_preview.is_some() {
                        j.last_output_preview = record_bg.output_preview.clone();
                    }
                    if j.reuse_session {
                        j.warm_target = outcome.warm_target;
                    }
                    if trigger != CronTrigger::Manual && record_bg.status == CronRunStatus::Completed {
                        j.repeat_completed = j.repeat_completed.saturating_add(1);
                        if let Some(limit) = j.repeat_times
                            && j.repeat_completed >= limit
                        {
                            j.enabled = false;
                            j.state = CronJobState::Completed;
                            j.next_run_at_ms = None;
                            j.next_run_at = None;
                        }
                    }
                    j.updated_at_ms = fin_ms;
                }

                let _ = guard.store.save_jobs(fin_ms);
                let _ = guard.store.save_runs();
            }

            if should_notify_im(&job, record_bg.status) {
                let message = format_cron_im_notification(&job, &record_bg, &outcome.output);
                match crate::api::im::dispatch_im_send(
                    &core_bg,
                    job.notify_im_account.as_deref(),
                    job.notify_im_peer.as_deref(),
                    &message,
                )
                .await
                {
                    Ok(_) => {
                        record_bg.im_notified = Some(true);
                        record_bg.im_notify_error = None;
                    }
                    Err(err) => {
                        record_bg.im_notified = Some(false);
                        record_bg.im_notify_error = Some(if err.hint.is_empty() {
                            err.message
                        } else {
                            format!("{} ({})", err.message, err.hint)
                        });
                    }
                }
                let mut guard = this.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(existing) = guard.store.runs.iter_mut().rev().find(|r| r.run_id == run_id_bg) {
                    existing.im_notified = record_bg.im_notified;
                    existing.im_notify_error = record_bg.im_notify_error.clone();
                }
                let _ = guard.store.save_runs();
            }

            this.notify_change(&core_bg);
            (record_bg, outcome.output)
        });

        Ok((initial_record, handle))
    }

    fn next_sleep_duration(&self) -> Duration {
        let now = now_ms();
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let earliest = inner
            .store
            .jobs
            .iter()
            .filter(|j| j.is_runnable() && !inner.active.contains_key(&j.id))
            .filter_map(|j| j.next_run_at_ms)
            .min();
        match earliest {
            Some(due) if due <= now => Duration::from_millis(25),
            Some(due) => Duration::from_millis((due - now).min(HEARTBEAT_POLL_SECS * 1000)),
            None => Duration::from_secs(HEARTBEAT_POLL_SECS),
        }
    }
}

enum TickDecision {
    Fire(CronTrigger),
    SkipMissedRecurring,
    MissedOneShot,
}

fn make_missed_record(job: &CronJob, scheduled_ms: u64, now: u64, tz: &TimeZone, reason: &str) -> CronRunRecord {
    let iso = format_iso_ms(now, tz);
    CronRunRecord {
        run_id: generate_id("r"),
        job_id: job.id.clone(),
        job_seq: (job.seq > 0).then_some(job.seq),
        job_name: job.name.clone(),
        trigger: CronTrigger::Scheduled,
        status: CronRunStatus::Missed,
        kind: job.kind,
        agent: job.agent.clone().or_else(|| job.argv.first().cloned()),
        target: job.target.clone(),
        scheduled_at_ms: Some(scheduled_ms),
        started_at_ms: now,
        started_at: iso.clone(),
        finished_at_ms: Some(now),
        finished_at: Some(iso),
        duration_ms: Some(0),
        exit_reason: Some("missed".into()),
        error: Some(reason.to_string()),
        output_path: None,
        output_preview: None,
        trashed_at_ms: None,
        trashed_at: None,
        im_notified: None,
        im_notify_error: None,
        machine: None,
    }
}

fn normalize_notify_im_on(v: Option<String>) -> Result<Option<String>, RpcError> {
    let Some(raw) = clean_opt(v) else { return Ok(None) };
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "always" | "failure" | "off" => Ok(Some(lower)),
        "never" => Ok(Some("off".into())),
        "error" => Ok(Some("failure".into())),
        _ => Err(RpcError::invalid_params(format!(
            "invalid notify_im_on {raw:?}; expected \"always\", \"failure\", or \"off\""
        ))),
    }
}

pub(crate) fn should_notify_im(job: &CronJob, status: CronRunStatus) -> bool {
    if job.notify_im_account.is_none() && job.notify_im_peer.is_none() {
        return false;
    }
    match job.notify_im_on.as_deref().unwrap_or("always") {
        "off" | "never" => false,
        "failure" | "error" => matches!(status, CronRunStatus::Failed | CronRunStatus::Timeout),
        _ => true,
    }
}

pub(crate) fn format_cron_im_notification(job: &CronJob, record: &CronRunRecord, raw_output: &str) -> String {
    let (icon, status_label) = match record.status {
        CronRunStatus::Completed => ("✅", "已完成"),
        CronRunStatus::Failed => ("❌", "失败"),
        CronRunStatus::Timeout => ("⏱️", "超时"),
        CronRunStatus::Cancelled => ("🚫", "已取消"),
        CronRunStatus::Missed => ("⚠️", "错过触发"),
        CronRunStatus::Running => ("🔄", "运行中"),
    };
    let seq_tag = if job.seq > 0 { format!("#{} ", job.seq) } else { String::new() };
    let dur = record.duration_ms.map(|ms| {
        let secs = ms / 1000;
        if secs >= 60 { format!("{}m{}s", secs / 60, secs % 60) } else { format!("{secs}s") }
    });
    let mut lines = vec![format!("{icon} **任务 {seq_tag}{}** — {status_label}", job.name)];
    let mut meta = vec![format!("Run `{}`", record.run_id)];
    if let Some(d) = dur {
        meta.push(format!("耗时 {d}"));
    }
    if let Some(fin) = &record.finished_at {
        meta.push(fin.clone());
    }
    lines.push(meta.join(" · "));
    if let Some(err) = &record.error
        && !err.trim().is_empty()
    {
        lines.push(format!("**错误**：{}", err.trim()));
    }

    let cleaned = crate::im::formatting::clean_terminal_output(raw_output);
    let body_src =
        if !cleaned.trim().is_empty() { cleaned } else { crate::im::formatting::sanitize_terminal_text(raw_output) };
    let body_trimmed = body_src.trim();
    if !body_trimmed.is_empty() {
        const MAX_NOTIFY_CHARS: usize = 3200;
        let char_count = body_trimmed.chars().count();
        let excerpt = if char_count > MAX_NOTIFY_CHARS {
            let head: String = body_trimmed.chars().take(MAX_NOTIFY_CHARS).collect();
            format!("{head}\n…（输出较长已截断，完整记录见日志）")
        } else {
            body_trimmed.to_string()
        };
        lines.push(String::new());
        lines.push(excerpt);
    }
    if let Some(path) = &record.output_path {
        lines.push(String::new());
        lines.push(format!("日志：`{path}`"));
    }
    lines.join("\n")
}

fn clean_opt(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn validate_cwd(cwd: Option<String>) -> Result<Option<String>, RpcError> {
    let Some(raw) = cwd else { return Ok(None) };
    let path = Path::new(&raw);
    if !path.is_dir() {
        return Err(RpcError::invalid_params(format!("cron cwd does not exist or is not a directory: {raw:?}")));
    }
    Ok(Some(raw))
}

fn validate_execution_target(
    kind: CronAgentKind,
    agent: Option<&str>,
    argv: &[String],
    line: Option<&str>,
    target: Option<&str>,
) -> Result<(), RpcError> {
    match kind {
        CronAgentKind::Acp => {
            if line.is_some() {
                return Err(RpcError::invalid_params("--line is only valid for --kind cli"));
            }
            if agent.is_none() && argv.is_empty() && target.is_none() {
                return Err(RpcError::invalid_params(
                    "ACP scheduled job requires --agent <preset>, --argv, or --target <a*>",
                ));
            }
        }
        CronAgentKind::Cli => {
            if agent.is_none() && argv.is_empty() && line.is_none() && target.is_none() {
                return Err(RpcError::invalid_params(
                    "CLI scheduled job requires --agent <preset>, --argv, --line, or --target <t*>",
                ));
            }
        }
    }
    Ok(())
}

/// Close live/registered ACP agents (`a*`) or CLI terminals (`t*`) associated with deleted cron runs.
async fn close_run_targets(core: &Arc<Core>, targets: Vec<String>) -> Vec<String> {
    let mut closed = Vec::new();
    for addr in targets {
        let trimmed = runner::strip_machine_prefix(&addr);
        if trimmed.is_empty() {
            continue;
        }
        if crate::agents::parse_id(trimmed).is_some() {
            let killed = runner::call_api(core, "agent.kill", json!({ "agent": trimmed })).await.is_ok();
            let removed = runner::call_api(core, "agent.rm", json!({ "agent": trimmed })).await.is_ok();
            if killed || removed {
                closed.push(trimmed.to_string());
            }
        } else if crate::terminals::parse_id(trimmed).is_some() {
            let killed = runner::call_api(core, "terminal.kill", json!({ "terminal": trimmed })).await.is_ok();
            let removed = runner::call_api(core, "terminal.rm", json!({ "terminal": trimmed })).await.is_ok();
            if killed || removed {
                closed.push(trimmed.to_string());
            }
        }
    }
    closed
}

fn derive_job_name(prompt: &str, agent: Option<&str>, line: Option<&str>, id: &str) -> String {
    let src = prompt.lines().map(str::trim).find(|l| !l.is_empty()).or(line).or(agent).unwrap_or(id);
    let trimmed: String = src.chars().take(48).collect();
    if trimmed.is_empty() { id.to_string() } else { trimmed }
}

/// Start the daemon's background event-driven cron scheduler loop.
pub fn start_background(core: &Arc<Core>) {
    let core = Arc::clone(core);
    let cron = Arc::clone(&core.cron);
    if cron.running.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        // Brief grace delay so kept sessions/adapters finish initial boot before firing due jobs.
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            _ = cron.wake.notified() => {}
            _ = cron.stop.notified() => {
                cron.running.store(false, Ordering::SeqCst);
                return;
            }
        }
        loop {
            if core.lock().stopping {
                break;
            }
            let _ = cron.tick(&core, false).await;
            let wait_for = cron.next_sleep_duration();
            tokio::select! {
                _ = tokio::time::sleep(wait_for) => {}
                _ = cron.wake.notified() => {}
                _ = cron.stop.notified() => break,
            }
        }
        cron.running.store(false, Ordering::SeqCst);
    });
}

#[cfg(test)]
mod notify_tests {
    use super::*;
    use crate::cron::types::{CronAgentKind, CronSchedule, CronScheduleKind};
    use std::collections::BTreeMap;

    fn sample_job(account: Option<&str>, peer: Option<&str>, on: Option<&str>) -> CronJob {
        CronJob {
            id: "ctest1".into(),
            seq: 4,
            name: "Daily Sync".into(),
            schedule: CronSchedule {
                kind: CronScheduleKind::Cron,
                display: "0 2 * * *".into(),
                expr: Some("0 2 * * *".into()),
                every_secs: None,
                run_at_ms: None,
                run_at: None,
            },
            timezone: None,
            repeat_times: None,
            repeat_completed: 0,
            grace_minutes: None,
            catch_up: true,
            kind: CronAgentKind::Cli,
            agent: Some("claude".into()),
            argv: Vec::new(),
            line: None,
            prompt: String::new(),
            cwd: None,
            model: None,
            effort: None,
            mode: None,
            permissions: None,
            system_prompt: None,
            no_mcp: false,
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
            target: None,
            keep_session: false,
            reuse_session: false,
            continuity: false,
            context_from: Vec::new(),
            timeout_secs: None,
            notify_im_account: account.map(str::to_string),
            notify_im_peer: peer.map(str::to_string),
            notify_im_on: on.map(str::to_string),
            enabled: true,
            state: CronJobState::Scheduled,
            paused_at_ms: None,
            paused_reason: None,
            created_at_ms: 0,
            updated_at_ms: 0,
            next_run_at_ms: None,
            next_run_at: None,
            last_run_at_ms: None,
            last_run_at: None,
            last_status: None,
            last_run_id: None,
            last_error: None,
            last_output_path: None,
            last_output_preview: None,
            warm_target: None,
            running: false,
            active_run_id: None,
            active_target: None,
            machine: None,
        }
    }

    #[test]
    fn should_notify_im_respects_target_and_policy() {
        let none_job = sample_job(None, None, None);
        assert!(!should_notify_im(&none_job, CronRunStatus::Completed));
        assert!(!should_notify_im(&none_job, CronRunStatus::Failed));

        let always_job = sample_job(None, Some("oc_123"), None);
        assert!(should_notify_im(&always_job, CronRunStatus::Completed));
        assert!(should_notify_im(&always_job, CronRunStatus::Failed));

        let fail_job = sample_job(Some("feishu"), Some("oc_123"), Some("failure"));
        assert!(!should_notify_im(&fail_job, CronRunStatus::Completed));
        assert!(should_notify_im(&fail_job, CronRunStatus::Failed));
        assert!(should_notify_im(&fail_job, CronRunStatus::Timeout));

        let off_job = sample_job(Some("feishu"), Some("oc_123"), Some("off"));
        assert!(!should_notify_im(&off_job, CronRunStatus::Failed));
    }

    #[test]
    fn normalize_notify_im_on_validates_values() {
        assert_eq!(normalize_notify_im_on(None).unwrap(), None);
        assert_eq!(normalize_notify_im_on(Some("  ".into())).unwrap(), None);
        assert_eq!(normalize_notify_im_on(Some("ALWAYS".into())).unwrap().as_deref(), Some("always"));
        assert_eq!(normalize_notify_im_on(Some("error".into())).unwrap().as_deref(), Some("failure"));
        assert_eq!(normalize_notify_im_on(Some("never".into())).unwrap().as_deref(), Some("off"));
        assert!(normalize_notify_im_on(Some("bogus".into())).is_err());
    }

    #[test]
    fn format_cron_im_notification_includes_header_and_body() {
        let job = sample_job(Some("feishu"), Some("oc_123"), Some("always"));
        let rec = CronRunRecord {
            run_id: "r123".into(),
            job_id: job.id.clone(),
            job_seq: Some(4),
            job_name: job.name.clone(),
            trigger: CronTrigger::Scheduled,
            status: CronRunStatus::Completed,
            kind: CronAgentKind::Cli,
            agent: Some("claude".into()),
            target: Some("t1".into()),
            scheduled_at_ms: None,
            started_at_ms: 0,
            started_at: "2026-12-04T02:00:00+08:00".into(),
            finished_at_ms: Some(12_000),
            finished_at: Some("2026-12-04T02:00:12+08:00".into()),
            duration_ms: Some(12_000),
            exit_reason: None,
            error: None,
            output_path: Some("/tmp/run.md".into()),
            output_preview: None,
            trashed_at_ms: None,
            trashed_at: None,
            im_notified: None,
            im_notify_error: None,
            machine: None,
        };
        let msg = format_cron_im_notification(&job, &rec, "Sync finished: 3 repos updated.");
        assert!(msg.contains("任务 #4 Daily Sync"));
        assert!(msg.contains("已完成"));
        assert!(msg.contains("耗时 12s"));
        assert!(msg.contains("Sync finished: 3 repos updated."));
        assert!(msg.contains("/tmp/run.md"));
    }
}
