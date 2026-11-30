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

        let mut store = Self { root, jobs_path, runs_path, output_dir, jobs: jobs_file.jobs, runs: runs_file.runs };

        // Reconcile any runs that were left `running` when a previous daemon stopped/crashed.
        let mut dirty_runs = false;
        let mut dirty_jobs = false;
        let finished_iso = format_iso_ms(now_ms, &TimeZone::Local);
        for run in &mut store.runs {
            if run.status == CronRunStatus::Running {
                run.status = CronRunStatus::Failed;
                run.finished_at_ms = Some(now_ms);
                run.finished_at = Some(finished_iso.clone());
                run.duration_ms = Some(now_ms.saturating_sub(run.started_at_ms));
                run.exit_reason = Some("core_restarted".into());
                run.error = Some("daemon stopped or restarted while run was in flight".into());
                dirty_runs = true;
            }
        }
        for job in &mut store.jobs {
            if job.running || job.active_run_id.is_some() || job.active_target.is_some() {
                job.running = false;
                job.active_run_id = None;
                job.active_target = None;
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
                j
            })
            .collect();
        let payload = JobsFile { jobs: persisted, updated_at: Some(format_iso_ms(now_ms, &TimeZone::Local)) };
        let bytes = serde_json::to_vec_pretty(&payload).map_err(io::Error::other)?;
        write_atomic(&self.jobs_path, &bytes)
    }

    pub fn save_runs(&mut self) -> io::Result<()> {
        if self.runs.len() > MAX_RUN_HISTORY {
            // Keep all active runs + newest terminal runs up to MAX_RUN_HISTORY.
            let mut active: Vec<CronRunRecord> = Vec::new();
            let mut terminal: Vec<CronRunRecord> = Vec::new();
            for r in self.runs.drain(..) {
                if r.status.is_terminal() {
                    terminal.push(r);
                } else {
                    active.push(r);
                }
            }
            if terminal.len() > MAX_RUN_HISTORY {
                let drop_count = terminal.len() - MAX_RUN_HISTORY;
                for dropped in terminal.drain(..drop_count) {
                    if let Some(p) = dropped.output_path {
                        let _ = std::fs::remove_file(p);
                    }
                }
            }
            self.runs = terminal;
            self.runs.extend(active);
        }
        let payload = RunsFile { runs: self.runs.clone() };
        let bytes = serde_json::to_vec_pretty(&payload).map_err(io::Error::other)?;
        write_atomic(&self.runs_path, &bytes)
    }

    /// Resolve a job reference by exact ID, unique ID prefix, or exact name.
    pub fn resolve_index(&self, reference: &str) -> Result<usize, RpcError> {
        let r = reference.trim();
        if r.is_empty() {
            return Err(RpcError::invalid_params("job reference cannot be empty"));
        }
        if let Some(idx) = self.jobs.iter().position(|j| j.id == r) {
            return Ok(idx);
        }
        let prefix_matches: Vec<usize> =
            self.jobs.iter().enumerate().filter_map(|(i, j)| j.id.starts_with(r).then_some(i)).collect();
        if prefix_matches.len() == 1 {
            return Ok(prefix_matches[0]);
        }
        if prefix_matches.len() > 1 {
            let ids: Vec<&str> = prefix_matches.iter().map(|&i| self.jobs[i].id.as_str()).collect();
            return Err(RpcError::invalid_params(format!("ambiguous job prefix {r:?}, matches: {}", ids.join(", "))));
        }
        let exact_name: Vec<usize> =
            self.jobs.iter().enumerate().filter_map(|(i, j)| j.name.eq_ignore_ascii_case(r).then_some(i)).collect();
        if exact_name.len() == 1 {
            return Ok(exact_name[0]);
        }
        if exact_name.len() > 1 {
            let ids: Vec<&str> = exact_name.iter().map(|&i| self.jobs[i].id.as_str()).collect();
            return Err(RpcError::invalid_params(format!("ambiguous job name {r:?}, matches: {}", ids.join(", "))));
        }
        Err(RpcError::new("not_found", format!("no scheduled job {r:?}"), "see `h2 cron ls --all`"))
    }

    /// Write full archived Markdown output for a run and return its file path.
    pub fn write_run_output(&self, job: &CronJob, run: &CronRunRecord, body: &str) -> io::Result<PathBuf> {
        let dir = self.output_dir.join(&job.id);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.md", run.run_id));
        let mut doc = String::new();
        doc.push_str(&format!("# Scheduled Run: {} ({})\n\n", job.name, run.run_id));
        doc.push_str(&format!("- **Job ID**: `{}`\n", job.id));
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
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if count >= OUTPUT_PREVIEW_CHARS {
            out.push_str("...");
            break;
        }
        out.push(ch);
        count += 1;
    }
    Some(out)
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
