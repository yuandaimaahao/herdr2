//! Guarded task, attempt and run transitions.
use super::*;

impl Store {
    // --- Cancellation-guarded atomic transitions (see drove::cancel) ------------------------

    /// Atomically cancels `task_id` under the store lock: settles every open attempt of the
    /// task as `Outcome::Failed`/`FailureKind::Cancelled`, flips the task to
    /// `TaskStatus::Cancelled`, clears `exec_phase`, and bumps `execution_version`. The
    /// snapshot is persisted first, then change events are emitted.
    ///
    /// `token` optionally carries the confirmed rollback fingerprint (`(mode, git_fp,
    /// expected)`); it is rebuilt from the live graph inside this same lock and must match
    /// before any mutation, so a child inserted after a preview can never be discarded
    /// through a stale confirmation.
    pub fn cancel_task_atomic(&self, expected: &Task, token: Option<(&str, &str, &str)>) -> Option<CancelTaskResult> {
        let task_id = expected.id.as_str();
        let ended = now_iso();
        let (res, snapshot, attempt_ids) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let current = g.data.tasks.get(task_id)?;
            if current.execution_version != expected.execution_version
                || current.delivery != expected.delivery
                || current.takeover.is_some()
            {
                return None;
            }
            // Decide under an immutable borrow first, then mutate attempts + task together.
            let refusal = match current.status {
                TaskStatus::Succeeded => Some(CancelStatus::RejectedSucceeded),
                TaskStatus::Cancelled => Some(CancelStatus::AlreadyCancelled),
                _ if current.exec_phase == Some(TaskPhase::Integrating) => Some(CancelStatus::RejectedMerging),
                _ => None,
            };
            if let Some(status) = refusal {
                return Some(CancelTaskResult { status, task: None, workers_to_stop: Vec::new() });
            }
            if let Some((mode, git_fp, want)) = token
                && !g.data.runs.get(&current.run_id).is_some_and(|run| {
                    let downstream = g.data.downstream(current);
                    // A pending discard preview reports no landed-descendant blockers;
                    // rebuild exactly that blocker list so the tokens are comparable.
                    let blockers = if mode == "discard" { Vec::new() } else { g.data.rollback_blockers(&downstream) };
                    let state = g.data.rollback_downstream_state(&downstream);
                    super::rollback::rollback_token(mode, current, run, &state, &blockers, git_fp) == want
                })
            {
                return None;
            }
            let mut workers_to_stop = Vec::new();
            let mut attempt_ids = Vec::new();
            for att in g.data.attempts.values_mut() {
                if att.task_id == task_id && att.outcome.is_none() && att.ended_at.is_none() {
                    att.outcome = Some(Outcome::Failed);
                    att.ended_at = Some(ended.clone());
                    att.failure = Some(AttemptFailure {
                        kind: FailureKind::Cancelled,
                        message: "Cancelled by coordinator".into(),
                    });
                    if att.worker_id != "exec" && !workers_to_stop.contains(&att.worker_id) {
                        workers_to_stop.push(att.worker_id.clone());
                    }
                    attempt_ids.push(att.id.clone());
                }
            }
            let cloned = {
                let task = g.data.tasks.get_mut(task_id).expect("checked above");
                task.status = TaskStatus::Cancelled;
                task.exec_phase = None;
                task.execution_version = Some(task.execution_version.unwrap_or(0) + 1);
                task.updated_at = now_iso();
                task.clone()
            };
            g.dirty = true;
            (
                CancelTaskResult { status: CancelStatus::Done, task: Some(cloned), workers_to_stop },
                g.take_flush_snapshot(),
                attempt_ids,
            )
        };
        let _ = self.write_snapshot(snapshot);
        if let Some(task) = res.task.as_ref() {
            self.emit_change("tasks", Value::String(task.id.clone()), Some(task.run_id.clone()));
        }
        for att_id in attempt_ids {
            self.emit_change("attempts", Value::String(att_id), None);
        }
        Some(res)
    }

    /// Applies `f` to the task only while it is still `Running` at `execution_version ==
    /// version` and (when given) `attempt_id` is still that task's open attempt — the guard
    /// that keeps stale `worker done` / exec callbacks (success OR failure) from overwriting
    /// a cancellation or a newer generation. Snapshot first, then emit.
    pub fn transition_task_if_live(
        &self,
        task_id: &str,
        attempt_id: Option<&str>,
        version: u64,
        f: impl FnOnce(&mut Task),
    ) -> Option<Task> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let attempt_live = attempt_id.is_none_or(|aid| {
                g.data
                    .attempts
                    .get(aid)
                    .is_some_and(|a| a.task_id == task_id && a.outcome.is_none() && a.ended_at.is_none())
            });
            let task = g.data.tasks.get_mut(task_id)?;
            if !attempt_live || task.execution_version.unwrap_or(0) != version || task.status != TaskStatus::Running {
                return None;
            }
            f(task);
            task.updated_at = now_iso();
            let cloned = task.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("tasks", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    /// Applies `f` to an attempt only while it is still open (`outcome`/`ended_at` unset).
    pub fn settle_attempt_if_open(&self, attempt_id: &str, f: impl FnOnce(&mut Attempt)) -> Option<Attempt> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let att = g.data.attempts.get_mut(attempt_id)?;
            if att.outcome.is_some() || att.ended_at.is_some() {
                return None;
            }
            f(att);
            let cloned = att.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("attempts", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    /// Only start the exact Ready generation the scheduler reserved.
    /// A task cancelled between the scheduler's snapshot and the attempt start never
    /// resurrects. Returns the updated task or `None` when refused.
    pub fn mark_task_running_if_ready(&self, scheduled: &Task, assign: impl FnOnce(&mut Task)) -> Option<Task> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if g.data.rolling_back(&scheduled.run_id) {
                return None;
            }
            let task = g.data.tasks.get_mut(&scheduled.id)?;
            if task.status != TaskStatus::Ready
                || task.execution_version != scheduled.execution_version
                || task.takeover.is_some()
            {
                return None;
            }
            task.status = TaskStatus::Running;
            task.exec_phase = Some(TaskPhase::Author);
            assign(task);
            task.updated_at = now_iso();
            let cloned = task.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("tasks", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }

    /// Flips a live `Running` task to `Integrating` at `version`: called right AFTER the run
    /// merge lock is acquired, so the irreversible merge window is entered atomically with
    /// respect to cancellation (which refuses once it sees `Integrating`).
    pub fn mark_task_integrating_guarded(&self, task_id: &str, version: u64) -> Option<Task> {
        self.transition_task_if_live(task_id, None, version, |t| t.exec_phase = Some(TaskPhase::Integrating))
    }

    /// Settles the attempt AND the task together in ONE critical section, guarded by the
    /// observed `execution_version`, the task still being `Running`, and the attempt still
    /// being open — the success path of `worker done` and `exec` finalization must never
    /// split (attempt Succeeded while the task stays Cancelled, or vice versa).
    pub fn finish_task_and_attempt_atomic(
        &self,
        task_id: &str,
        attempt_id: &str,
        version: u64,
        attempt_f: impl FnOnce(&mut Attempt),
        task_f: impl FnOnce(&mut Task),
    ) -> Option<(Task, Attempt)> {
        let (task_updated, att_updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let data = &mut g.data;
            let task = data.tasks.get_mut(task_id)?;
            if task.execution_version.unwrap_or(0) != version || task.status != TaskStatus::Running {
                return None;
            }
            let att = data.attempts.get_mut(attempt_id)?;
            if att.task_id != task_id || att.outcome.is_some() || att.ended_at.is_some() {
                return None;
            }
            attempt_f(att);
            task_f(task);
            task.updated_at = now_iso();
            (task.clone(), att.clone(), g.dirty_then_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("tasks", Value::String(task_updated.id.clone()), Some(task_updated.run_id.clone()));
        self.emit_change("attempts", Value::String(att_updated.id.clone()), Some(att_updated.run_id.clone()));
        Some((task_updated, att_updated))
    }

    /// Settles the attempt only while its task is still live at `version` (one lock) — the
    /// stale-failure guard for `worker done --outcome failed` and exec failure finalization.
    pub fn settle_attempt_if_task_live(
        &self,
        task_id: &str,
        attempt_id: &str,
        version: u64,
        attempt_f: impl FnOnce(&mut Attempt),
    ) -> Option<Attempt> {
        let (att_updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            // Cancellation wins: a task already Cancelled (or on a newer generation) must not
            // collect an attempt settle from a stale failure callback.
            {
                let task = g.data.tasks.get(task_id)?;
                if task.execution_version.unwrap_or(0) != version || task.status == TaskStatus::Cancelled {
                    return None;
                }
            }
            let att = g.data.attempts.get_mut(attempt_id)?;
            if att.task_id != task_id || att.outcome.is_some() || att.ended_at.is_some() {
                return None;
            }
            attempt_f(att);
            let cloned = att.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("attempts", Value::String(att_updated.id.clone()), Some(att_updated.run_id.clone()));
        Some(att_updated)
    }

    /// All-or-none run cancellation in ONE critical section (the same store lock that flips
    /// tasks to `Integrating`, so a task entering its merge window and a run cancellation can
    /// never interleave): refuses with the blocking task keys when any non-terminal task is
    /// already integrating, otherwise cancels every non-terminal task of the run together.
    pub fn cancel_run_atomic(&self, run_id: &str) -> Result<(Vec<Task>, Vec<String>), Vec<String>> {
        self.cancel_open_tasks(run_id, true)
    }
    pub fn cancel_open_tasks(&self, run_id: &str, cancel_run: bool) -> Result<(Vec<Task>, Vec<String>), Vec<String>> {
        let ended = now_iso();
        let (res, snapshot, touched) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let blockers: Vec<String> = g
                .data
                .tasks
                .values()
                .filter(|t| {
                    t.run_id == run_id
                        && (t.exec_phase == Some(TaskPhase::Integrating)
                            || t.takeover.is_some()
                            || (!cancel_run && t.status == TaskStatus::AwaitingApproval))
                })
                .map(|t| t.key.clone())
                .collect();
            if !blockers.is_empty() {
                return Err(blockers);
            }
            if cancel_run && let Some(run) = g.data.runs.get_mut(run_id) {
                run.status = RunStatus::Done;
                run.pause_reason = Some("cancelled".into());
            }
            let mut updated_tasks = Vec::new();
            let mut workers_to_stop = Vec::new();
            let mut touched_ids: Vec<(String, String)> = Vec::new();
            let target_ids: Vec<String> = g
                .data
                .tasks
                .values()
                .filter(|t| {
                    t.run_id == run_id
                        && !matches!(
                            t.status,
                            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Cancelled | TaskStatus::Skipped
                        )
                })
                .map(|t| t.id.clone())
                .collect();
            for att in g.data.attempts.values_mut() {
                if target_ids.contains(&att.task_id) && att.outcome.is_none() && att.ended_at.is_none() {
                    att.outcome = Some(Outcome::Failed);
                    att.ended_at = Some(ended.clone());
                    att.failure = Some(AttemptFailure {
                        kind: FailureKind::Cancelled,
                        message: "Cancelled by coordinator".into(),
                    });
                    if att.worker_id != "exec" && !workers_to_stop.contains(&att.worker_id) {
                        workers_to_stop.push(att.worker_id.clone());
                    }
                    touched_ids.push((att.id.clone(), att.run_id.clone()));
                }
            }
            for tid in &target_ids {
                if let Some(task) = g.data.tasks.get_mut(tid) {
                    task.status = TaskStatus::Cancelled;
                    task.exec_phase = None;
                    task.execution_version = Some(task.execution_version.unwrap_or(0) + 1);
                    task.updated_at = now_iso();
                    updated_tasks.push(task.clone());
                }
            }
            g.dirty = true;
            ((updated_tasks, workers_to_stop), g.take_flush_snapshot(), touched_ids)
        };
        let _ = self.write_snapshot(snapshot);
        for t in &res.0 {
            self.emit_change("tasks", Value::String(t.id.clone()), Some(t.run_id.clone()));
        }
        for (att_id, run) in touched {
            self.emit_change("attempts", Value::String(att_id), Some(run));
        }
        Ok(res)
    }

    /// Explicit reactivation (the `retry` endpoint): bumps a fresh `execution_version`
    /// generation so in-flight callbacks from the previous generation become stale.
    pub fn reactivate_task_new_generation(
        &self,
        expected: &Task,
        from_attempt: Option<&str>,
        f: impl FnOnce(&mut Task),
    ) -> Option<Task> {
        let (updated, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if g.data.rolling_back(&expected.run_id) {
                return None;
            }
            if let Some(id) = from_attempt
                && (expected.status != TaskStatus::Failed
                    || !g.data.latest_author(&expected.id).is_some_and(|a| a.id == id && a.failure.is_some())
                    || g.data.runs.get(&expected.run_id)?.status != RunStatus::Active)
            {
                return None;
            }
            let task = g.data.tasks.get_mut(&expected.id)?;
            if task.execution_version != expected.execution_version
                || task.status != expected.status
                || task.exec_phase == Some(TaskPhase::Integrating)
                || task.takeover.is_some()
            {
                return None;
            }
            if task.delivery.as_ref().is_some_and(|d| d.reverted.is_some()) {
                task.delivery = None;
            }
            f(task);
            task.execution_version = Some(task.execution_version.unwrap_or(0) + 1);
            task.exec_phase = None;
            task.updated_at = now_iso();
            let cloned = task.clone();
            g.dirty = true;
            (cloned, g.take_flush_snapshot())
        };
        let _ = self.write_snapshot(snapshot);
        self.emit_change("tasks", Value::String(updated.id.clone()), Some(updated.run_id.clone()));
        Some(updated)
    }
}
