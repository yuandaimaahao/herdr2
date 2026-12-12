//! Durable persistence for scheduled jobs (`jobs.json`), execution ledger (`runs.json`),
//! and archived run outputs (`output/<job_id>/<run_id>.md`).

use crate::cron::schedule::{TimeZone, format_iso_ms};
use crate::cron::types::{
    CronJob, CronRunRecord, CronRunStatus, MAX_CONTEXT_INJECT_BYTES, MAX_RUN_HISTORY, OUTPUT_PREVIEW_CHARS,
};
use crate::paths::{read_state, write_atomic};
use crate::rpc::RpcError;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
struct JobsFile {
    #[serde(default)]
    next_seq: u32,
    #[serde(default)]
    jobs: Vec<CronJob>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_at: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct RunsFile {
    #[serde(default)]
    runs: Vec<CronRunRecord>,
}

/// On-disk store rooted at `<state_dir>/cron/`.
pub struct CronStore {
    pub root: PathBuf,
    pub jobs_path: PathBuf,
    pub runs_path: PathBuf,
    pub output_dir: PathBuf,
    pub next_seq: u32,
    pub jobs: Vec<CronJob>,
    pub runs: Vec<CronRunRecord>,
}

impl CronStore {
    pub fn open(state_dir: &Path, now_ms: u64) -> io::Result<Self> {
        let root = state_dir.join("cron");
        let output_dir = root.join("output");
        crate::platform::private_dir(&root)?;
        crate::platform::private_dir(&output_dir)?;

        let jobs_path = root.join("jobs.json");
        let runs_path = root.join("runs.json");

        let jobs_file: JobsFile = read_state(&jobs_path).unwrap_or_else(|e| {
            eprintln!("core: cron: cannot load {}: {e}; starting empty", jobs_path.display());
            let _ = std::fs::rename(&jobs_path, root.join("jobs.json.bad"));
            JobsFile::default()
        });
        let runs_file: RunsFile = read_state(&runs_path).unwrap_or_else(|e| {
            eprintln!("core: cron: cannot load {}: {e}; starting empty", runs_path.display());
            let _ = std::fs::rename(&runs_path, root.join("runs.json.bad"));
            RunsFile::default()
        });

        let mut store = Self {
            root,
            jobs_path,
            runs_path,
            output_dir,
            next_seq: jobs_file.next_seq,
            jobs: jobs_file.jobs,
            runs: runs_file.runs,
        };

        // Reconcile any runs that were left `running` when a previous daemon stopped/crashed.
        let mut dirty_runs = false;
        let mut dirty_jobs = false;
        let mut reconciled_jobs: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let finished_iso = format_iso_ms(now_ms, &TimeZone::Local);
        for run in &mut store.runs {
            if run.status == CronRunStatus::Running {
                run.status = CronRunStatus::Failed;
                run.finished_at_ms = Some(now_ms);
                run.finished_at = Some(finished_iso.clone());
                run.duration_ms = Some(now_ms.saturating_sub(run.started_at_ms));
                run.exit_reason = Some("core_restarted".into());
                run.error = Some("daemon stopped or restarted while run was in flight".into());
                reconciled_jobs.insert(run.job_id.clone());
                dirty_runs = true;
            }
        }
        // Assign monotonic unique numeric task numbers (`seq`) to any legacy or duplicate entries.
        let max_existing_seq = store.jobs.iter().map(|j| j.seq).max().unwrap_or(0);
        let mut next_seq = store.next_seq.max(max_existing_seq.saturating_add(1)).max(1);
        let mut seen_seqs = std::collections::HashSet::new();
        for job in &mut store.jobs {
            if job.seq == 0 || !seen_seqs.insert(job.seq) {
                while seen_seqs.contains(&next_seq) {
                    next_seq = next_seq.saturating_add(1);
                }
                job.seq = next_seq;
                seen_seqs.insert(job.seq);
                next_seq = next_seq.saturating_add(1);
                dirty_jobs = true;
            }
            if job.running || job.active_run_id.is_some() || job.active_target.is_some() {
                job.running = false;
                job.active_run_id = None;
                job.active_target = None;
                dirty_jobs = true;
            }
        }
        if store.next_seq != next_seq {
            store.next_seq = next_seq;
            if !store.jobs.is_empty() {
                dirty_jobs = true;
            }
        }
        for jid in &reconciled_jobs {
            if store.sync_job_last_run(jid) {
                dirty_jobs = true;
            }
        }
        if dirty_runs {
            let _ = store.save_runs();
        }
        if dirty_jobs {
            let _ = store.save_jobs(now_ms);
        }

        Ok(store)
    }

    /// Allocate the next unique monotonic task number (`1`, `2`, `3`, ...).
    pub fn allocate_seq(&mut self) -> u32 {
        let mut seq = self.next_seq.max(1);
        while self.jobs.iter().any(|j| j.seq == seq) {
            seq = seq.saturating_add(1);
        }
        self.next_seq = seq.saturating_add(1);
        seq
    }

    pub fn save_jobs(&self, now_ms: u64) -> io::Result<()> {
        // Persist cleanly with transient live fields zeroed on disk.
        let persisted: Vec<CronJob> = self
            .jobs
            .iter()
            .cloned()
            .map(|mut j| {
                j.running = false;
                j.active_run_id = None;
                j.active_target = None;
                j.machine = None;
                j
            })
            .collect();
        let payload = JobsFile {
            next_seq: self.next_seq,
            jobs: persisted,
            updated_at: Some(format_iso_ms(now_ms, &TimeZone::Local)),
        };
        let bytes = serde_json::to_vec_pretty(&payload).map_err(io::Error::other)?;
        write_atomic(&self.jobs_path, &bytes)
    }

    pub fn save_runs(&mut self) -> io::Result<()> {
        let terminal_count = self.runs.iter().filter(|r| r.status.is_terminal() && !r.is_trashed()).count();
        let trashed_count = self.runs.iter().filter(|r| r.status.is_terminal() && r.is_trashed()).count();
        if terminal_count > MAX_RUN_HISTORY || trashed_count > MAX_RUN_HISTORY {
            // Keep all active (in-flight) runs, newest MAX_RUN_HISTORY non-trashed terminal runs,
            // and newest MAX_RUN_HISTORY trashed runs (evicting oldest-trashed first).
            let mut drop_terminal = terminal_count.saturating_sub(MAX_RUN_HISTORY);
            let mut trash_drop_ids = std::collections::HashSet::new();
            if trashed_count > MAX_RUN_HISTORY {
                let mut trashed_order: Vec<(u64, usize, String)> = self
                    .runs
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.status.is_terminal() && r.is_trashed())
                    .map(|(i, r)| (r.trashed_at_ms.unwrap_or(0), i, r.run_id.clone()))
                    .collect();
                trashed_order.sort_by_key(|(ts, i, _)| (*ts, *i));
                for (_, _, rid) in trashed_order.into_iter().take(trashed_count - MAX_RUN_HISTORY) {
                    trash_drop_ids.insert(rid);
                }
            }

            let mut kept: Vec<CronRunRecord> = Vec::with_capacity(self.runs.len());
            let mut dropped_paths: Vec<String> = Vec::new();
            for r in self.runs.drain(..) {
                if !r.status.is_terminal() {
                    kept.push(r);
                } else if r.is_trashed() {
                    if trash_drop_ids.contains(&r.run_id) {
                        if let Some(p) = r.output_path {
                            dropped_paths.push(p);
                        }
                    } else {
                        kept.push(r);
                    }
                } else if drop_terminal > 0 {
                    drop_terminal -= 1;
                    if let Some(p) = r.output_path {
                        dropped_paths.push(p);
                    }
                } else {
                    kept.push(r);
                }
            }
            self.runs = kept;
            for p in dropped_paths {
                self.remove_run_output_file(Some(&p));
            }
        }
        let payload = RunsFile {
            runs: self
                .runs
                .iter()
                .cloned()
                .map(|mut r| {
                    r.machine = None;
                    r
                })
                .collect(),
        };
        let bytes = serde_json::to_vec_pretty(&payload).map_err(io::Error::other)?;
        write_atomic(&self.runs_path, &bytes)
    }

    /// Resolve a task reference by exact ID, unique task number (`#1`, `1`, `task-1`, `任务1`),
    /// unique ID prefix, or exact name.
    pub fn resolve_index(&self, reference: &str) -> Result<usize, RpcError> {
        let r = reference.trim();
        if r.is_empty() {
            return Err(RpcError::invalid_params("task reference cannot be empty"));
        }
        if let Some(idx) = self.jobs.iter().position(|j| j.id == r) {
            return Ok(idx);
        }
        if let Some(seq) = parse_task_number(r)
            && let Some(idx) = self.jobs.iter().position(|j| j.seq == seq)
        {
            return Ok(idx);
        }
        let prefix_matches: Vec<usize> =
            self.jobs.iter().enumerate().filter_map(|(i, j)| j.id.starts_with(r).then_some(i)).collect();
        if prefix_matches.len() == 1 {
            return Ok(prefix_matches[0]);
        }
        if prefix_matches.len() > 1 {
            let ids: Vec<&str> = prefix_matches.iter().map(|&i| self.jobs[i].id.as_str()).collect();
            return Err(RpcError::invalid_params(format!("ambiguous task prefix {r:?}, matches: {}", ids.join(", "))));
        }
        let exact_name: Vec<usize> =
            self.jobs.iter().enumerate().filter_map(|(i, j)| j.name.eq_ignore_ascii_case(r).then_some(i)).collect();
        if exact_name.len() == 1 {
            return Ok(exact_name[0]);
        }
        if exact_name.len() > 1 {
            let ids: Vec<&str> = exact_name.iter().map(|&i| self.jobs[i].id.as_str()).collect();
            return Err(RpcError::invalid_params(format!("ambiguous task name {r:?}, matches: {}", ids.join(", "))));
        }
        Err(RpcError::new("not_found", format!("no task {r:?}"), "see `h2 cron ls --all`"))
    }

    /// Resolve a job filter for run history queries/mutations (also accepting job IDs of
    /// previously removed jobs if matching run records still exist).
    pub fn resolve_job_filter(&self, reference: &str) -> Result<String, RpcError> {
        let r = reference.trim();
        if r.is_empty() {
            return Err(RpcError::invalid_params("job reference cannot be empty"));
        }
        match self.resolve_index(r) {
            Ok(idx) => Ok(self.jobs[idx].id.clone()),
            Err(err) => {
                if self.runs.iter().any(|run| run.job_id == r) {
                    Ok(r.to_string())
                } else {
                    Err(err)
                }
            }
        }
    }

    /// Resolve a run record index by exact `run_id` or unique `run_id` prefix.
    pub fn resolve_run_index(&self, reference: &str) -> Result<usize, RpcError> {
        let r = reference.trim();
        if r.is_empty() {
            return Err(RpcError::invalid_params("run_id cannot be empty"));
        }
        if let Some(idx) = self.runs.iter().rposition(|run| run.run_id == r) {
            return Ok(idx);
        }
        let prefix_matches: Vec<usize> =
            self.runs.iter().enumerate().filter_map(|(i, run)| run.run_id.starts_with(r).then_some(i)).collect();
        if prefix_matches.len() == 1 {
            return Ok(prefix_matches[0]);
        }
        if prefix_matches.len() > 1 {
            let ids: Vec<&str> = prefix_matches.iter().map(|&i| self.runs[i].run_id.as_str()).collect();
            return Err(RpcError::invalid_params(format!(
                "ambiguous run_id prefix {r:?}, matches: {}",
                ids.join(", ")
            )));
        }
        Err(RpcError::new("not_found", format!("no cron run {r:?}"), "see `h2 cron runs` or `h2 cron runs --trash`"))
    }

    /// Count trashed runs in the recycle bin (scoped to `job_id` when provided).
    pub fn trashed_count_for(&self, job_id: Option<&str>) -> usize {
        self.runs.iter().filter(|r| r.is_trashed() && job_id.is_none_or(|id| r.job_id == id)).count()
    }

    /// Recompute a job's cached `last_*` summary fields from its newest non-trashed terminal run.
    /// Returns `true` if the job exists in `self.jobs`.
    pub fn sync_job_last_run(&mut self, job_id: &str) -> bool {
        let Some(j) = self.jobs.iter_mut().find(|j| j.id == job_id) else {
            return false;
        };
        let latest_terminal =
            self.runs.iter().rev().find(|r| r.job_id == job_id && !r.is_trashed() && r.status.is_terminal());
        let latest_with_output = self
            .runs
            .iter()
            .rev()
            .find(|r| r.job_id == job_id && !r.is_trashed() && r.status.is_terminal() && r.output_path.is_some());
        let latest_with_preview =
            self.runs.iter().rev().find(|r| {
                r.job_id == job_id && !r.is_trashed() && r.status.is_terminal() && r.output_preview.is_some()
            });

        if let Some(r) = latest_terminal {
            j.last_run_at_ms = r.finished_at_ms.or(Some(r.started_at_ms));
            j.last_run_at = r.finished_at.clone().or_else(|| Some(r.started_at.clone()));
            j.last_status = Some(r.status);
            j.last_run_id = Some(r.run_id.clone());
            j.last_error = r.error.clone();
            j.last_output_path = latest_with_output.and_then(|x| x.output_path.clone());
            j.last_output_preview = latest_with_preview.and_then(|x| x.output_preview.clone());
        } else {
            j.last_run_at_ms = None;
            j.last_run_at = None;
            j.last_status = None;
            j.last_run_id = None;
            j.last_error = None;
            j.last_output_path = None;
            j.last_output_preview = None;
        }
        true
    }

    /// Safely remove an archived run Markdown output file if it exists on disk.
    /// Returns `true` if a file was actually deleted.
    pub fn remove_run_output_file(&self, output_path: Option<&str>) -> bool {
        let Some(raw) = output_path.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let path = Path::new(raw);
        let removed = std::fs::remove_file(path).is_ok();
        if let Some(parent) = path.parent()
            && parent != self.output_dir
            && parent.starts_with(&self.output_dir)
        {
            let _ = std::fs::remove_dir(parent);
        }
        removed
    }

    /// Write full archived Markdown output for a run and return its file path.
    pub fn write_run_output(&self, job: &CronJob, run: &CronRunRecord, body: &str) -> io::Result<PathBuf> {
        let dir = self.output_dir.join(&job.id);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.md", run.run_id));
        let mut doc = String::new();
        let seq_tag = if job.seq > 0 { format!("#{} ", job.seq) } else { String::new() };
        doc.push_str(&format!("# Task Run: {seq_tag}{} ({})\n\n", job.name, run.run_id));
        if job.seq > 0 {
            doc.push_str(&format!("- **Task No**: `#{}`\n", job.seq));
        }
        doc.push_str(&format!("- **Task ID**: `{}`\n", job.id));
        doc.push_str(&format!("- **Plane**: `{}`", job.kind.as_str()));
        if let Some(agent) = &run.agent {
            doc.push_str(&format!(" (`{agent}`)"));
        }
        doc.push('\n');
        if let Some(target) = &run.target {
            doc.push_str(&format!("- **Target**: `{target}`\n"));
        }
        doc.push_str(&format!("- **Trigger**: `{}`\n", run.trigger.as_str()));
        doc.push_str(&format!("- **Status**: `{}`\n", run.status.as_str()));
        doc.push_str(&format!("- **Started**: `{}`\n", run.started_at));
        if let Some(fin) = &run.finished_at {
            doc.push_str(&format!("- **Finished**: `{fin}`\n"));
        }
        if let Some(dur) = run.duration_ms {
            doc.push_str(&format!("- **Duration**: `{dur}ms`\n"));
        }
        if let Some(err) = &run.error {
            doc.push_str(&format!("- **Error**: {err}\n"));
        }
        doc.push_str("\n---\n\n");
        doc.push_str(body.trim_end());
        doc.push('\n');
        write_atomic(&path, doc.as_bytes())?;
        Ok(path)
    }

    /// Read the raw body section (after the metadata `---` divider) from a job's latest output,
    /// truncated cleanly to `MAX_CONTEXT_INJECT_BYTES` for `continuity` / `context_from`.
    pub fn read_latest_output_body(&self, job_ref: &str) -> Option<(String, String)> {
        let idx = self.resolve_index(job_ref).ok()?;
        let job = &self.jobs[idx];
        let path = job.last_output_path.as_deref()?;
        let raw = std::fs::read_to_string(path).ok()?;
        let body = raw.split_once("\n---\n").map_or(raw.as_str(), |(_, rest)| rest).trim();
        if body.is_empty() {
            return None;
        }
        Some((job.name.clone(), truncate_utf8_bytes(body, MAX_CONTEXT_INJECT_BYTES)))
    }

    pub fn remove_job_outputs(&self, job_id: &str) {
        let _ = std::fs::remove_dir_all(self.output_dir.join(job_id));
    }
}

pub fn make_preview(text: &str) -> Option<String> {
    let cleaned = crate::im::formatting::clean_terminal_output(text);
    let source = if !cleaned.trim().is_empty() { cleaned } else { crate::im::formatting::sanitize_terminal_text(text) };
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut count = 0usize;
    let mut prev_ws = false;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            if prev_ws || out.is_empty() {
                continue;
            }
            prev_ws = true;
            if count >= OUTPUT_PREVIEW_CHARS {
                out.push_str("...");
                break;
            }
            out.push(' ');
            count += 1;
            continue;
        }
        prev_ws = false;
        if count >= OUTPUT_PREVIEW_CHARS {
            out.push_str("...");
            break;
        }
        out.push(ch);
        count += 1;
    }
    let final_trimmed = out.trim();
    (!final_trimmed.is_empty()).then(|| final_trimmed.to_string())
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...\n[truncated]", &s[..end])
}

pub fn generate_id(prefix: &str) -> String {
    let hex = crate::platform::random_hex();
    format!("{prefix}{}", &hex[..hex.len().min(8)])
}

/// Parse a user-facing task number reference such as `1`, `#1`, `task-1`, `task:1`, `task#1`, `任务1`, `任务#1`.
pub fn parse_task_number(raw: &str) -> Option<u32> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let body = if let Some(rest) = s.strip_prefix('#') {
        rest.trim()
    } else if let Some(rest) = s.strip_prefix("任务") {
        rest.trim().trim_start_matches('#').trim()
    } else {
        let lower = s.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("task#")
            .or_else(|| lower.strip_prefix("task-"))
            .or_else(|| lower.strip_prefix("task:"))
            .or_else(|| lower.strip_prefix("task "))
        {
            let offset = s.len() - rest.len();
            s[offset..].trim().trim_start_matches('#').trim()
        } else {
            s
        }
    };
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    body.parse::<u32>().ok().filter(|&n| n > 0)
}
