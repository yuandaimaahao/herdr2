//! Consolidated lifecycle-scoped in-memory tracking for `DroveRuntime`.
//!
//! Replaces fragmented per-field mutexes with a single `Mutex<DroveTracking>` partitioned by
//! attempt, worker, task, and run lifecycles so terminal transitions (`cleanup_attempt`,
//! `cleanup_worker`, `cleanup_run`) deterministically reclaim all transient state.

use super::{DroveRuntime, config, roles};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct AttemptTracking {
    pub baseline: Option<roles::DirtyBaseline>,
    pub external_patches: Vec<String>,
    pub last_salvaged_patch: Option<String>,
    pub unreported_local_files: Vec<String>,
    pub patch_tool_watermark: u64,
    pub no_changes_challenged_round: Option<u32>,
    pub incomplete_challenged_round: Option<u32>,
    pub verify_fail_gate: Option<(std::time::SystemTime, u64, Vec<String>)>,
    pub active_ask: bool,
    pub active_done: bool,
    pub reminded: bool,
    pub stall_warned: bool,
    pub loop_audit_watermark: u64,
    pub loop_audit_last_at: Option<Instant>,
    pub loop_audit_count: u32,
    pub min_turn: u64,
    pub estimated_output: u64,
}

impl AttemptTracking {
    pub fn is_empty(&self) -> bool {
        self.baseline.is_none()
            && self.external_patches.is_empty()
            && self.last_salvaged_patch.is_none()
            && self.unreported_local_files.is_empty()
            && self.patch_tool_watermark == 0
            && self.no_changes_challenged_round.is_none()
            && self.incomplete_challenged_round.is_none()
            && self.verify_fail_gate.is_none()
            && !self.active_ask
            && !self.active_done
            && !self.reminded
            && !self.stall_warned
            && self.loop_audit_watermark == 0
            && self.loop_audit_last_at.is_none()
            && self.loop_audit_count == 0
            && self.min_turn == 0
            && self.estimated_output == 0
    }
}

#[derive(Default)]
pub(crate) struct WorkerTracking {
    pub last_attempt: Option<String>,
    pub prev_attempt: Option<String>,
    pub usage_watermark: u64,
    pub explicit_usage_watermark: (u64, u64, u64),
}

#[derive(Default)]
pub(crate) struct NarratorTracking {
    pub last_at: Option<Instant>,
    pub inflight: bool,
    pub dirty: bool,
}

impl NarratorTracking {
    pub fn is_empty(&self) -> bool {
        self.last_at.is_none() && !self.inflight && !self.dirty
    }
}

#[derive(Default)]
pub(crate) struct RunTracking {
    pub ready_notice: Option<String>,
    pub deferred_notice: Option<(u32, Instant)>,
    pub budget_warned: bool,
    pub budget_ack_watermark: Option<(u64, u64)>,
    pub reviewer_semaphore: Option<Arc<tokio::sync::Semaphore>>,
    pub completion_lock: Option<Arc<tokio::sync::Mutex<()>>>,
    pub merge_lock: Option<Arc<tokio::sync::Mutex<()>>>,
    pub narrator: NarratorTracking,
}

impl RunTracking {
    pub fn is_empty(&self) -> bool {
        self.ready_notice.is_none()
            && self.deferred_notice.is_none()
            && !self.budget_warned
            && self.budget_ack_watermark.is_none()
            && self.reviewer_semaphore.is_none()
            && self.completion_lock.is_none()
            && self.merge_lock.is_none()
            && self.narrator.is_empty()
    }
}

#[derive(Default)]
pub(crate) struct DroveTracking {
    pub worker_tokens: HashMap<String, String>,
    pub reserved_tasks: HashSet<String>,
    pub releasing: HashSet<String>,
    pub task_hints: HashMap<String, String>,
    pub attempts: HashMap<String, AttemptTracking>,
    pub workers: HashMap<String, WorkerTracking>,
    pub runs: HashMap<String, RunTracking>,
}

impl DroveTracking {
    pub fn with_worker_tokens(worker_tokens: HashMap<String, String>) -> Self {
        Self { worker_tokens, ..Default::default() }
    }
}

impl DroveRuntime {
    pub(crate) fn lock_tracking(&self) -> std::sync::MutexGuard<'_, DroveTracking> {
        self.tracking.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Records one round's external/remote patch on `attempt_id` and returns the cumulative external patch.
    pub fn record_attempt_external_patch(&self, attempt_id: &str, patch: Option<String>) -> Option<String> {
        let mut t = self.lock_tracking();
        let entry = t.attempts.entry(attempt_id.to_string()).or_default();
        if let Some(p) = patch
            && !p.trim().is_empty()
        {
            let trimmed = p.trim_end().to_string();
            if entry.external_patches.last().map(String::as_str) != Some(trimmed.as_str()) {
                entry.external_patches.push(trimmed);
            }
        }
        (!entry.external_patches.is_empty()).then(|| format!("{}\n", entry.external_patches.join("\n")))
    }

    /// Salvages any programmer-authored `.patch` (from disk or in-memory tracking) into Run
    /// artifacts (`attempt-<id>.patch`) before `/tmp` cleanup so failed/timed-out/conflicted
    /// attempts never lose an already-exported diff.
    fn salvage_attempt_patch_before_cleanup(&self, attempt_id: &str, removed: Option<&AttemptTracking>) {
        let Some(att) = self.store.get_attempt(attempt_id) else {
            return;
        };
        if att.kind.as_deref() == Some("review") {
            return;
        }
        let art_name = format!("attempt-{attempt_id}.patch");
        if self.paths.artifacts_dir.join(&att.run_id).join(&art_name).is_file() {
            return;
        }
        let patch_opt = super::review_patch::read_patch_file_bounded(&super::review_patch::attempt_patch_path(
            attempt_id,
        ))
        .or_else(|| {
            removed.and_then(|tr| {
                if !tr.external_patches.is_empty() {
                    Some(format!("{}\n", tr.external_patches.join("\n")))
                } else {
                    tr.last_salvaged_patch.clone()
                }
            })
        });
        if let Some(patch) = patch_opt
            && !super::review_patch::is_no_workspace_changes(&patch)
        {
            let _ = self.store.write_artifact(&att.run_id, &art_name, patch.as_bytes());
        }
    }

    /// Purges all transient in-memory tracking entries associated with a finished or cancelled `attempt_id`.
    pub fn cleanup_attempt(&self, attempt_id: &str) {
        let removed = self.lock_tracking().attempts.remove(attempt_id);
        self.salvage_attempt_patch_before_cleanup(attempt_id, removed.as_ref());
        super::review_patch::delete_attempt_patch_files(&[attempt_id.to_string()]);
    }

    /// Purges all transient tracking state and persisted auth token for a closed/dead `worker_id`,
    /// along with any settled attempts owned by that worker.
    pub fn cleanup_worker(&self, worker_id: &str) {
        let settled_attempts: Vec<String> = self
            .store
            .list_attempts(None, None, Some(worker_id))
            .into_iter()
            .filter(|a| a.outcome.is_some() || a.ended_at.is_some())
            .map(|a| a.id)
            .collect();
        let mut to_gc = settled_attempts.clone();
        let mut removed_map: HashMap<String, AttemptTracking> = HashMap::new();
        let maybe_tokens = {
            let mut t = self.lock_tracking();
            if let Some(wt) = t.workers.remove(worker_id)
                && let Some(prev) = wt.prev_attempt
            {
                if let Some(rem) = t.attempts.remove(&prev) {
                    removed_map.insert(prev.clone(), rem);
                }
                to_gc.push(prev);
            }
            for aid in settled_attempts {
                if let Some(rem) = t.attempts.remove(&aid) {
                    removed_map.insert(aid, rem);
                }
            }
            t.worker_tokens.remove(worker_id).map(|_| t.worker_tokens.clone())
        };
        for aid in &to_gc {
            self.salvage_attempt_patch_before_cleanup(aid, removed_map.get(aid));
        }
        super::review_patch::delete_attempt_patch_files(&to_gc);
        if let Some(snap) = maybe_tokens {
            config::save_worker_tokens(&self.paths, &snap);
        }
    }

    /// Purges all transient tracking state across `run_id` and every task, worker, and attempt in that run.
    pub fn cleanup_run(&self, run_id: &str) {
        let task_ids: Vec<String> = self.store.list_tasks(run_id).into_iter().map(|t| t.id).collect();
        let worker_ids: Vec<String> = self.store.list_workers(Some(run_id)).into_iter().map(|w| w.id).collect();
        let attempt_ids: Vec<String> =
            self.store.list_attempts(Some(run_id), None, None).into_iter().map(|a| a.id).collect();
        let gc_ids = attempt_ids.clone();
        let maybe_tokens = {
            let mut t = self.lock_tracking();
            t.runs.remove(run_id);
            for tid in task_ids {
                t.reserved_tasks.remove(&tid);
                t.task_hints.remove(&tid);
            }
            for aid in attempt_ids {
                t.attempts.remove(&aid);
            }
            let mut token_removed = false;
            for wid in worker_ids {
                if let Some(wt) = t.workers.remove(&wid) {
                    if let Some(last) = wt.last_attempt {
                        t.attempts.remove(&last);
                    }
                    if let Some(prev) = wt.prev_attempt {
                        t.attempts.remove(&prev);
                    }
                }
                if t.worker_tokens.remove(&wid).is_some() {
                    token_removed = true;
                }
            }
            token_removed.then(|| t.worker_tokens.clone())
        };
        super::review_patch::delete_attempt_patch_files(&gc_ids);
        if let Some(snap) = maybe_tokens {
            config::save_worker_tokens(&self.paths, &snap);
        }
    }

    /// Acquires single-flight Run narrator slot; returns remaining debounce sleep before snapshotting.
    /// If a narrator pass is already in flight for `run_id`, marks it dirty so one trailing pass runs on exit.
    pub fn enter_narrator(&self, run_id: &str, min_interval: Duration) -> Option<Duration> {
        let mut t = self.lock_tracking();
        let rt = t.runs.entry(run_id.to_string()).or_default();
        if rt.narrator.inflight {
            rt.narrator.dirty = true;
            return None;
        }
        rt.narrator.inflight = true;
        rt.narrator.dirty = false;
        let delay = match rt.narrator.last_at {
            Some(ts) => min_interval.saturating_sub(ts.elapsed()),
            None => Duration::ZERO,
        };
        Some(delay)
    }

    /// Clears any pending dirty mark right before snapshotting state so only changes arriving
    /// *during* the LLM call trigger a trailing pass.
    pub fn clear_narrator_dirty(&self, run_id: &str) {
        let mut t = self.lock_tracking();
        if let Some(rt) = t.runs.get_mut(run_id) {
            rt.narrator.dirty = false;
            if rt.is_empty() {
                t.runs.remove(run_id);
            }
        }
    }

    /// Releases the single-flight narrator slot and returns `true` if a trailing refresh was requested while inflight.
    pub fn leave_narrator(&self, run_id: &str) -> bool {
        let mut t = self.lock_tracking();
        let rt = t.runs.entry(run_id.to_string()).or_default();
        rt.narrator.last_at = Some(Instant::now());
        rt.narrator.inflight = false;
        let dirty = rt.narrator.dirty;
        rt.narrator.dirty = false;
        dirty
    }

    pub fn get_loop_watermark(&self, attempt_id: &str) -> u64 {
        self.lock_tracking().attempts.get(attempt_id).map_or(0, |a| a.loop_audit_watermark)
    }

    pub fn set_loop_watermark(&self, attempt_id: &str, item_id: u64) {
        self.lock_tracking().attempts.entry(attempt_id.to_string()).or_default().loop_audit_watermark = item_id;
    }

    pub fn clear_loop_watermark(&self, attempt_id: &str) {
        let mut t = self.lock_tracking();
        if let Some(a) = t.attempts.get_mut(attempt_id) {
            a.loop_audit_watermark = 0;
            a.loop_audit_last_at = None;
            a.loop_audit_count = 0;
            a.estimated_output = 0;
            if a.is_empty() {
                t.attempts.remove(attempt_id);
            }
        }
    }

    pub fn can_run_loop_audit(&self, attempt_id: &str, cooldown: Duration, max_checks: u32) -> bool {
        let t = self.lock_tracking();
        let Some(a) = t.attempts.get(attempt_id) else {
            return max_checks > 0;
        };
        if a.loop_audit_count >= max_checks {
            return false;
        }
        a.loop_audit_last_at.is_none_or(|ts| ts.elapsed() >= cooldown)
    }

    pub fn record_loop_audit_run(&self, attempt_id: &str) {
        let mut t = self.lock_tracking();
        let a = t.attempts.entry(attempt_id.to_string()).or_default();
        a.loop_audit_last_at = Some(Instant::now());
        a.loop_audit_count += 1;
    }

    pub fn set_attempt_min_turn(&self, attempt_id: &str, min_turn: u64) {
        self.lock_tracking().attempts.entry(attempt_id.to_string()).or_default().min_turn = min_turn;
    }

    pub fn get_attempt_min_turn(&self, attempt_id: &str) -> u64 {
        self.lock_tracking().attempts.get(attempt_id).map_or(0, |a| a.min_turn)
    }

    pub fn set_worker_last_attempt(&self, worker_id: &str, attempt_id: &str) {
        let mut t = self.lock_tracking();
        let w = t.workers.entry(worker_id.to_string()).or_default();
        if let Some(prev) = w.last_attempt.as_ref()
            && prev != attempt_id
        {
            w.prev_attempt = Some(prev.clone());
        }
        w.last_attempt = Some(attempt_id.to_string());
    }

    pub fn get_worker_last_attempt(&self, worker_id: &str) -> Option<String> {
        self.lock_tracking().workers.get(worker_id).and_then(|w| w.last_attempt.clone())
    }

    pub fn get_worker_prev_attempt(&self, worker_id: &str) -> Option<String> {
        self.lock_tracking().workers.get(worker_id).and_then(|w| w.prev_attempt.clone())
    }

    /// Advances the per-worker cumulative context-usage watermark and returns the positive delta.
    pub fn advance_worker_usage_watermark(&self, worker_id: &str, new_used: u64) -> u64 {
        if new_used == 0 {
            return 0;
        }
        let mut t = self.lock_tracking();
        let w = t.workers.entry(worker_id.to_string()).or_default();
        let prev = w.usage_watermark;
        let delta = if new_used >= prev { new_used - prev } else { new_used };
        w.usage_watermark = new_used;
        delta
    }

    /// Advances per-worker cumulative explicit `(input, output, cache_read)` watermark and returns
    /// only the incremental delta since the last update (so reused workers never attribute prior-task
    /// cumulative session totals to a new attempt).
    pub fn advance_worker_explicit_usage_watermark(
        &self,
        worker_id: &str,
        new_in: u64,
        new_out: u64,
        new_cache: u64,
    ) -> (u64, u64, u64) {
        let mut t = self.lock_tracking();
        let w = t.workers.entry(worker_id.to_string()).or_default();
        let (prev_in, prev_out, prev_cache) = w.explicit_usage_watermark;
        let d_in = if new_in >= prev_in { new_in - prev_in } else { new_in };
        let d_out = if new_out >= prev_out { new_out - prev_out } else { new_out };
        let d_cache = if new_cache >= prev_cache { new_cache - prev_cache } else { new_cache };
        w.explicit_usage_watermark = (new_in, new_out, new_cache);
        (d_in, d_out, d_cache)
    }

    /// Accumulates estimated streamed output tokens (`bytes / 4`) for an attempt while an adapter
    /// (such as `agy`) only emits coarse context-window totals without split `output` tokens.
    pub fn add_attempt_estimated_output(&self, attempt_id: &str, delta_tokens: u64) -> u64 {
        let mut t = self.lock_tracking();
        if delta_tokens == 0 {
            return t.attempts.get(attempt_id).map_or(0, |a| a.estimated_output);
        }
        let a = t.attempts.entry(attempt_id.to_string()).or_default();
        a.estimated_output = a.estimated_output.saturating_add(delta_tokens);
        a.estimated_output
    }

    pub fn clear_attempt_estimated_output(&self, attempt_id: &str) {
        let mut t = self.lock_tracking();
        if let Some(a) = t.attempts.get_mut(attempt_id) {
            a.estimated_output = 0;
            if a.is_empty() {
                t.attempts.remove(attempt_id);
            }
        }
    }

    pub fn clear_worker_runtime_state(&self, worker_id: &str) {
        self.lock_tracking().workers.remove(worker_id);
    }

    pub(super) fn try_complete_run(&self, run_id: &str) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let mut t = self.lock_tracking();
        let rt = t.runs.entry(run_id.to_string()).or_default();
        rt.completion_lock.get_or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone().try_lock_owned().ok()
    }

    pub fn run_merge_lock(&self, run_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut t = self.lock_tracking();
        let rt = t.runs.entry(run_id.to_string()).or_default();
        rt.merge_lock.get_or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }

    pub fn register_worker_token(&self, worker_id: &str) -> String {
        let tok = super::crypto::rand_secret();
        let snap = {
            let mut t = self.lock_tracking();
            t.worker_tokens.insert(worker_id.to_string(), tok.clone());
            t.worker_tokens.clone()
        };
        config::save_worker_tokens(&self.paths, &snap);
        tok
    }

    pub fn verify_worker_token(&self, worker_id: &str, token: &str) -> bool {
        let t = self.lock_tracking();
        t.worker_tokens.get(worker_id).is_some_and(|expected| super::crypto::secure_eq(expected, token))
    }

    pub fn has_worker_token(&self, worker_id: &str) -> bool {
        self.lock_tracking().worker_tokens.contains_key(worker_id)
    }

    pub fn remove_worker_token(&self, worker_id: &str) {
        let maybe_snap = {
            let mut t = self.lock_tracking();
            t.worker_tokens.remove(worker_id).map(|_| t.worker_tokens.clone())
        };
        if let Some(snap) = maybe_snap {
            config::save_worker_tokens(&self.paths, &snap);
        }
    }

    pub fn try_reserve_task(&self, task_id: &str) -> bool {
        self.lock_tracking().reserved_tasks.insert(task_id.to_string())
    }

    pub fn release_task_reservation(&self, task_id: &str) {
        self.lock_tracking().reserved_tasks.remove(task_id);
    }

    pub fn set_task_hint(&self, task_id: &str, hint: String) {
        self.lock_tracking().task_hints.insert(task_id.to_string(), hint);
    }

    pub fn take_task_hint(&self, task_id: &str) -> Option<String> {
        self.lock_tracking().task_hints.remove(task_id)
    }

    pub fn record_attempt_baseline(&self, attempt_id: &str, baseline: roles::DirtyBaseline) {
        self.lock_tracking().attempts.entry(attempt_id.to_string()).or_default().baseline = Some(baseline);
    }

    pub fn get_attempt_baseline(&self, attempt_id: &str) -> Option<roles::DirtyBaseline> {
        self.lock_tracking().attempts.get(attempt_id).and_then(|a| a.baseline.clone())
    }

    pub fn enter_ask(&self, attempt_id: &str) {
        self.lock_tracking().attempts.entry(attempt_id.to_string()).or_default().active_ask = true;
    }

    pub fn leave_ask(&self, attempt_id: &str) {
        let mut t = self.lock_tracking();
        if let Some(a) = t.attempts.get_mut(attempt_id) {
            a.active_ask = false;
            if a.is_empty() {
                t.attempts.remove(attempt_id);
            }
        }
    }

    pub fn has_active_ask(&self, attempt_id: &str) -> bool {
        self.lock_tracking().attempts.get(attempt_id).is_some_and(|a| a.active_ask)
    }

    /// Marks `attempt_id` as actively executing `worker done` gates (`verify` / `review` / `merge`).
    /// Returns `false` when another `worker done` call for the same attempt is already in flight.
    pub fn enter_done(&self, attempt_id: &str) -> bool {
        let mut t = self.lock_tracking();
        let a = t.attempts.entry(attempt_id.to_string()).or_default();
        if a.active_done {
            false
        } else {
            a.active_done = true;
            true
        }
    }

    pub fn leave_done(&self, attempt_id: &str) {
        let mut t = self.lock_tracking();
        if let Some(a) = t.attempts.get_mut(attempt_id) {
            a.active_done = false;
            if a.is_empty() {
                t.attempts.remove(attempt_id);
            }
        }
    }

    pub fn has_active_done(&self, attempt_id: &str) -> bool {
        self.lock_tracking().attempts.get(attempt_id).is_some_and(|a| a.active_done)
    }

    /// Returns `true` the first time this Run crosses its soft (80%) budget warning threshold.
    pub fn mark_budget_warned(&self, run_id: &str) -> bool {
        let mut t = self.lock_tracking();
        let rt = t.runs.entry(run_id.to_string()).or_default();
        if rt.budget_warned {
            false
        } else {
            rt.budget_warned = true;
            true
        }
    }

    pub fn clear_budget_state(&self, run_id: &str) {
        let mut t = self.lock_tracking();
        if let Some(rt) = t.runs.get_mut(run_id) {
            rt.budget_warned = false;
            rt.budget_ack_watermark = None;
            if rt.is_empty() {
                t.runs.remove(run_id);
            }
        }
    }

    /// Records the current `(tokens, cost)` watermark when a user explicitly resumes a `budget_exceeded` Run
    /// without raising the cap, preventing an immediate re-pause until additional tokens/cost are spent.
    pub fn ack_budget_pause(&self, run_id: &str, used_tokens: u64, used_cost: f64) {
        let micros = (used_cost.max(0.0) * 1_000_000.0).round() as u64;
        self.lock_tracking().runs.entry(run_id.to_string()).or_default().budget_ack_watermark =
            Some((used_tokens, micros));
    }

    pub fn is_budget_already_acked(&self, run_id: &str, used_tokens: u64, used_cost: f64) -> bool {
        let micros = (used_cost.max(0.0) * 1_000_000.0).round() as u64;
        self.lock_tracking()
            .runs
            .get(run_id)
            .and_then(|rt| rt.budget_ack_watermark)
            .is_some_and(|(ack_tok, ack_cost)| used_tokens <= ack_tok && micros <= ack_cost)
    }

    /// Returns a per-Run semaphore capping concurrent adversarial reviewer spawns to `limit.clamp(1, 4)`.
    pub fn reviewer_semaphore(&self, run_id: &str, limit: usize) -> Arc<tokio::sync::Semaphore> {
        let permits = limit.clamp(1, 4);
        let mut t = self.lock_tracking();
        let rt = t.runs.entry(run_id.to_string()).or_default();
        rt.reviewer_semaphore.get_or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(permits))).clone()
    }

    /// Returns `true` if already reminded before, else records reminder and returns `false`.
    pub fn mark_attempt_reminded(&self, attempt_id: &str) -> bool {
        let mut t = self.lock_tracking();
        let a = t.attempts.entry(attempt_id.to_string()).or_default();
        if a.reminded {
            true
        } else {
            a.reminded = true;
            false
        }
    }

    /// Returns `true` the first time this attempt crosses its silence warning threshold.
    pub fn mark_stall_warned(&self, attempt_id: &str) -> bool {
        let mut t = self.lock_tracking();
        let a = t.attempts.entry(attempt_id.to_string()).or_default();
        if a.stall_warned {
            false
        } else {
            a.stall_warned = true;
            true
        }
    }

    pub fn snapshot_attempt_patch_on_verify_fail(
        &self,
        attempt_id: &str,
        max_item_id: u64,
        local_touched: Vec<String>,
    ) {
        let cur_patch =
            super::review_patch::read_patch_file_bounded(&super::review_patch::attempt_patch_path(attempt_id));
        let mut t = self.lock_tracking();
        let a = t.attempts.entry(attempt_id.to_string()).or_default();
        if let Some(p) = cur_patch {
            a.last_salvaged_patch = Some(p);
        }
        a.verify_fail_gate = Some((std::time::SystemTime::now(), max_item_id, local_touched));
    }

    pub fn get_attempt_verify_fail_gate(&self, attempt_id: &str) -> Option<(std::time::SystemTime, u64, Vec<String>)> {
        self.lock_tracking().attempts.get(attempt_id).and_then(|a| a.verify_fail_gate.clone())
    }

    pub fn clear_attempt_verify_fail_gate(&self, attempt_id: &str) {
        if let Some(a) = self.lock_tracking().attempts.get_mut(attempt_id) {
            a.verify_fail_gate = None;
        }
    }

    pub fn get_attempt_patch_tool_watermark(&self, attempt_id: &str) -> u64 {
        self.lock_tracking().attempts.get(attempt_id).map_or(0, |a| a.patch_tool_watermark)
    }

    pub fn advance_attempt_patch_round(&self, attempt_id: &str, max_item_id: u64) {
        let mut t = self.lock_tracking();
        let a = t.attempts.entry(attempt_id.to_string()).or_default();
        a.patch_tool_watermark = max_item_id;
        a.verify_fail_gate = None;
    }

    /// Returns `true` if `no_changes: true` was already challenged in `round`, else records `round` and returns `false`.
    pub fn mark_no_changes_challenged(&self, attempt_id: &str, round: u32) -> bool {
        let mut t = self.lock_tracking();
        let a = t.attempts.entry(attempt_id.to_string()).or_default();
        if a.no_changes_challenged_round == Some(round) {
            true
        } else {
            a.no_changes_challenged_round = Some(round);
            false
        }
    }

    /// Returns `true` if incomplete `.patch` was already challenged in `round`, else records `round` and returns `false`.
    pub fn mark_incomplete_patch_challenged(&self, attempt_id: &str, round: u32) -> bool {
        let mut t = self.lock_tracking();
        let a = t.attempts.entry(attempt_id.to_string()).or_default();
        if a.incomplete_challenged_round == Some(round) {
            true
        } else {
            a.incomplete_challenged_round = Some(round);
            false
        }
    }

    pub fn set_attempt_unreported_local_files(&self, attempt_id: &str, files: Vec<String>) {
        let mut t = self.lock_tracking();
        let a = t.attempts.entry(attempt_id.to_string()).or_default();
        a.unreported_local_files = files;
    }

    pub fn get_attempt_unreported_local_files(&self, attempt_id: &str) -> Vec<String> {
        self.lock_tracking().attempts.get(attempt_id).map(|a| a.unreported_local_files.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::super::store::{CreateRunInput, CreateTaskInput};
    use super::super::types::*;
    use super::super::*;
    use crate::paths::Paths;

    fn test_runtime() -> (std::path::PathBuf, Arc<DroveRuntime>) {
        let tmp = crate::test_tmp().join(format!("drove-tracking-{}", crate::platform::random_hex()));
        let paths = Paths {
            socket: tmp.join("core.sock"),
            holder_socket: tmp.join("holder.sock"),
            state: tmp.join("state"),
            config: tmp.join("config/config.toml"),
        };
        paths.create_dirs().unwrap();
        let ai = crate::ai::AiRuntime::open(&paths).unwrap();
        let rt = DroveRuntime::open(&paths, ai).unwrap();
        (tmp, rt)
    }

    #[test]
    fn cleanup_attempt_worker_and_run_leave_zero_stale_tracking_entries() {
        let (tmp, rt) = test_runtime();
        let run = rt.store.create_run(CreateRunInput {
            objective: "verify cleanup".into(),
            cwd: "/tmp".into(),
            host: "local".into(),
            host_session: "a1".into(),
            agent: Some("codex".into()),
            model: None,
            host_pid: None,
            session_bound: None,
            max_concurrency: 2,
            budget: None,
            verify: None,
            verify_policy: None,
            goal: None,
        });
        let task = rt.store.create_task(CreateTaskInput {
            run_id: run.id.clone(),
            key: "t1".into(),
            title: "Task 1".into(),
            phase: None,
            spec: Spec {
                target: "src".into(),
                change: "do work".into(),
                constraints: None,
                ownership: None,
                acceptance: "passes".into(),
                verify: None,
                verify_mode: None,
            },
            tags: vec![],
            files: vec![],
            strict_files: None,
            deps: vec![],
            output_schema: None,
            isolation: Isolation::None,
            timeout_sec: None,
            stall_warn_sec: None,
            stall_kill_sec: None,
            when: None,
            assign: None,
            status: TaskStatus::Running,
            result: None,
            kind: None,
            trigger_rule: None,
            context: None,
            exec: None,
            foreach_from: None,
            template: None,
            expanded_from: None,
            review: None,
            cache: None,
            cached_from: None,
            retry_on_worker_reported: None,
            fork_from: None,
            fork_mode: None,
            channels: vec![],
            research_refs: vec![],
        });
        let worker = rt.store.insert_worker(Worker {
            id: "wrk_clean_1".into(),
            run_id: run.id.clone(),
            agent: "codex".into(),
            model: None,
            context_window: None,
            effort: None,
            fast: None,
            session_key: format!("{}:wrk_clean_1", run.id),
            h2_agent: Some("a2".into()),
            cwd: "/tmp".into(),
            worktree: None,
            state: WorkerState::Busy,
            current_attempt_id: Some("att_clean_2".into()),
            pid: None,
            fingerprint: Fingerprint::default(),
            context: WorkerContext::default(),
            totals: WorkerTotals::default(),
            created_at: now_iso(),
            last_active_at: now_iso(),
            role: Some("coder".into()),
            forked_from: None,
            protocol_gen: Some(1),
            read_only_dir: None,
        });
        for (aid, outcome, ended) in
            [("att_clean_1", Some(Outcome::Failed), Some(now_iso())), ("att_clean_2", None, None)]
        {
            rt.store.insert_attempt(Attempt {
                id: aid.into(),
                task_id: task.id.clone(),
                run_id: run.id.clone(),
                worker_id: worker.id.clone(),
                agent: "codex".into(),
                model: None,
                effort: None,
                fast: None,
                kind: None,
                reused: false,
                route_reason: "test".into(),
                started_at: now_iso(),
                ended_at: ended,
                awaiting_late_done: None,
                outcome,
                result: None,
                failure: None,
                tokens: TokenCounts::default(),
                cost: None,
                estimated: None,
                retry_of: None,
                hint: None,
                ai_diagnosis: None,
                verifying: None,
                verify_rejections: None,
                stagnant_rejections: None,
                last_verify_hash: None,
                last_tree_sha: None,
                round_base_tree: None,
                round_base_commit: None,
                verify_log_artifact_id: None,
                verify_ms: None,
                approval_wait_ms: None,
                verify_ai_digest: None,
                worker_check: None,
                spinning_detected_at: None,
                acknowledged_spec_version: None,
                unconfirmed_revisions: Vec::new(),
                review_round: None,
            });
        }

        // Populate every tracking dimension for attempt, worker, task, and run.
        rt.record_attempt_baseline("att_clean_1", roles::DirtyBaseline::default());
        rt.enter_ask("att_clean_1");
        assert!(rt.enter_done("att_clean_1"));
        assert!(!rt.mark_attempt_reminded("att_clean_1"));
        assert!(rt.mark_stall_warned("att_clean_1"));
        rt.set_loop_watermark("att_clean_1", 42);
        rt.record_loop_audit_run("att_clean_1");
        rt.set_attempt_min_turn("att_clean_1", 3);
        rt.add_attempt_estimated_output("att_clean_1", 250);

        rt.cleanup_attempt("att_clean_1");
        assert!(!rt.lock_tracking().attempts.contains_key("att_clean_1"));

        // Populate worker + second attempt + run + task tracking.
        let tok = rt.register_worker_token(&worker.id);
        assert!(rt.verify_worker_token(&worker.id, &tok));
        rt.set_worker_last_attempt(&worker.id, "att_clean_1");
        rt.set_worker_last_attempt(&worker.id, "att_clean_2");
        rt.advance_worker_usage_watermark(&worker.id, 12_000);
        rt.advance_worker_explicit_usage_watermark(&worker.id, 500, 100, 200);
        rt.set_attempt_min_turn("att_clean_2", 5);

        // Settle att_clean_2 and clean up worker.
        rt.store.update_attempt("att_clean_2", |a| {
            a.outcome = Some(Outcome::Succeeded);
            a.ended_at = Some(now_iso());
        });
        rt.cleanup_worker(&worker.id);
        {
            let g = rt.lock_tracking();
            assert!(!g.workers.contains_key(&worker.id));
            assert!(!g.worker_tokens.contains_key(&worker.id));
            assert!(!g.attempts.contains_key("att_clean_2"));
        }

        // Re-populate run, task, worker, attempt, and conflict cache entries, then call cleanup_run.
        rt.register_worker_token(&worker.id);
        rt.set_worker_last_attempt(&worker.id, "att_clean_2");
        rt.record_attempt_baseline("att_clean_2", roles::DirtyBaseline::default());
        assert!(rt.try_reserve_task(&task.id));
        rt.set_task_hint(&task.id, "focus on edge case".into());
        assert!(rt.mark_budget_warned(&run.id));
        rt.ack_budget_pause(&run.id, 1000, 0.05);
        let _ = rt.reviewer_semaphore(&run.id, 2);
        let _ = rt.run_merge_lock(&run.id);
        let _ = rt.enter_narrator(&run.id, Duration::from_secs(1));

        rt.cleanup_run(&run.id);
        {
            let g = rt.lock_tracking();
            assert!(g.attempts.is_empty(), "expected zero attempt tracking entries");
            assert!(g.workers.is_empty(), "expected zero worker tracking entries");
            assert!(g.worker_tokens.is_empty(), "expected zero worker tokens");
            assert!(g.reserved_tasks.is_empty(), "expected zero reserved tasks");
            assert!(g.task_hints.is_empty(), "expected zero task hints");
            assert!(g.runs.is_empty(), "expected zero run tracking entries");
        }

        let _ = std::fs::remove_dir_all(tmp);
    }
}
