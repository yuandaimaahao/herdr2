//! A rollback reserves the graph before touching Git. Never hold a store mutex
//! across Git or hooks. The durable claim also fences dispatch after a crash.
use super::*;
use crate::drove::{delivery, http::ApiErr};
use std::collections::HashSet;

impl PersistedState {
    pub(super) fn rolling_back(&self, run: &str) -> bool {
        self.tasks.values().any(|t| {
            t.run_id == run && t.status == TaskStatus::Succeeded && t.exec_phase == Some(TaskPhase::Integrating)
        })
    }

    /// One shared blocker predicate so preview, claim and the guarded discard cancel can
    /// never drift apart: which descendants currently block a rollback of `downstream`.
    pub(super) fn rollback_blockers(&self, downstream: &[String]) -> Vec<String> {
        downstream
            .iter()
            .filter_map(|id| self.tasks.get(id))
            .filter(|t| {
                t.status == TaskStatus::Running
                    || delivery::reserved(t)
                    || t.exec_phase == Some(TaskPhase::Integrating)
                    || (t.status == TaskStatus::Succeeded
                        && t.delivery.as_ref().is_some_and(|d| d.landed.is_some() || d.provider_hash.is_some()))
            })
            .map(|t| t.key.clone())
            .collect()
    }

    pub(super) fn rollback_downstream_state(&self, downstream: &[String]) -> Vec<(String, TaskStatus, u64)> {
        downstream
            .iter()
            .filter_map(|id| self.tasks.get(id))
            .map(|t| (t.id.clone(), t.status, t.execution_version.unwrap_or(0)))
            .collect()
    }

    pub(super) fn downstream(&self, root: &Task) -> Vec<String> {
        // Consumers of a foreach group depend on every expanded child. Rolling
        // one child back must not invalidate its independent siblings.
        let mut edges: HashMap<&str, Vec<&Task>> = HashMap::new();
        for task in self.tasks.values().filter(|t| t.run_id == root.run_id) {
            for dep in task
                .deps
                .iter()
                .chain(task.when.iter().map(|w| &w.task))
                .chain(task.foreach_from.iter().map(|f| &f.task))
                .chain(task.expanded_from.iter())
            {
                edges.entry(dep).or_default().push(task);
            }
        }
        let mut affected = HashSet::from([root.id.as_str()]);
        let mut visited_groups = HashSet::new();
        let mut queue = vec![root];
        while let Some(t) = queue.pop() {
            let group = t.expanded_from.as_ref().and_then(|id| self.tasks.get(id));
            let mut visit = |name: &str, consumers_only: bool| {
                for &next in edges.get(name).into_iter().flatten() {
                    if consumers_only && next.expanded_from == t.expanded_from {
                        continue;
                    }
                    if affected.insert(&next.id) {
                        queue.push(next);
                    }
                }
            };
            visit(&t.id, false);
            visit(&t.key, false);
            if let Some(parent) = group
                && visited_groups.insert(&parent.id)
            {
                visit(&parent.id, true);
                visit(&parent.key, true);
            }
        }
        affected.remove(root.id.as_str());
        let mut ids = affected.into_iter().map(str::to_owned).collect::<Vec<_>>();
        ids.sort();
        ids
    }
}

fn stale() -> ApiErr {
    ApiErr::new(409, "run_changed", "Run or delivery changed before rollback. Refresh and retry.")
}

fn stale_token() -> ApiErr {
    ApiErr::new(
        409,
        "rollback_stale",
        "The rollback fingerprint changed since the dry-run preview (checkout, task, run or downstream state). Re-run h2 drove rollback --dry-run and confirm the new token.",
    )
}

/// Pure fingerprint shared by the preview and the guarded execution: task identity,
/// candidate, execution version, run status and coordinator generation, downstream
/// id/status/version, the blocker plan, and a caller-supplied Git fingerprint. The Git
/// side is gathered outside the store; this helper never runs Git itself.
pub(in crate::drove) fn rollback_token(
    mode: &str,
    task: &Task,
    run: &Run,
    downstream: &[(String, TaskStatus, u64)],
    blockers: &[String],
    git_fp: &str,
) -> String {
    let candidate = task
        .delivery
        .as_ref()
        .and_then(|d| d.candidate.as_ref().map(|c| c.commit.as_str()).or(d.provider_hash.as_deref()));
    crate::drove::crypto::sha256_hex(
        json!({
            "mode": mode,
            "taskId": task.id,
            "taskKey": task.key,
            "candidate": candidate,
            "executionVersion": task.execution_version.unwrap_or(0),
            "runStatus": run.status,
            "generation": run.coordinator.generation,
            "downstream": downstream,
            "blockers": blockers,
            "git": git_fp,
        })
        .to_string()
        .as_bytes(),
    )
}

/// A non-mutating rollback plan: which downstream task keys a rollback would invalidate
/// and which descendants currently block it. Computed under the store lock with the same
/// run-level guard as `claim_rollback`, but without flipping any state.
pub(in crate::drove) struct RollbackPlan {
    pub would_invalidate: Vec<String>,
    pub blockers: Vec<String>,
    pub token: String,
}

impl Store {
    /// Read-only preview of a rollback's downstream effects and confirmation token.
    pub(in crate::drove) fn rollback_plan(
        &self,
        run: &Run,
        task: &Task,
        landed: bool,
        mode: &str,
        git_fp: &str,
    ) -> Result<RollbackPlan, ApiErr> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let current = g.data.runs.get(&run.id).ok_or_else(stale)?;
        if task.run_id != run.id
            || task.exec_phase == Some(TaskPhase::Integrating)
            || current.trashed_at.is_some()
            || current.status == RunStatus::Archived
            || current.coordinator.generation != run.coordinator.generation
            || g.data.tasks.get(&task.id) != Some(task)
            || (landed
                && (task.status != TaskStatus::Succeeded
                    || current.status != run.status
                    || current.finalization != run.finalization
                    || current.verified_at != run.verified_at))
        {
            return Err(stale());
        }
        let downstream = g.data.downstream(task);
        let mut blockers = if landed { g.data.rollback_blockers(&downstream) } else { Vec::new() };
        let downstream_state = g.data.rollback_downstream_state(&downstream);
        // The token excludes the transient "another rollback in progress" note so it stays
        // comparable with the one rebuilt inside `claim_rollback`.
        let token = rollback_token(mode, task, run, &downstream_state, &blockers, git_fp);
        if g.data.rolling_back(&run.id) {
            blockers.push("another rollback is in progress".into());
        }
        // Cancelled descendants are skipped by the actual invalidation, never re-invalidated.
        let would_invalidate = downstream
            .iter()
            .map(|id| &g.data.tasks[id])
            .filter(|t| t.status != TaskStatus::Cancelled && !blockers.iter().any(|b| b == &t.key))
            .map(|t| t.key.clone())
            .collect();
        Ok(RollbackPlan { would_invalidate, blockers, token })
    }

    pub(in crate::drove) fn claim_rollback(
        &self,
        run: &Run,
        task: &Task,
        mode: &str,
        git_fp: &str,
        expected_tree: Option<&str>,
    ) -> Result<Vec<String>, ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let current = g.data.runs.get(&run.id).ok_or_else(stale)?;
        if task.run_id != run.id
            || task.status != TaskStatus::Succeeded
            || task.exec_phase == Some(TaskPhase::Integrating)
            || current.status != run.status
            || current.trashed_at.is_some()
            || current.status == RunStatus::Archived
            || current.coordinator.generation != run.coordinator.generation
            || current.finalization != run.finalization
            || current.verified_at != run.verified_at
            || g.data.rolling_back(&run.id)
            || g.data.tasks.get(&task.id) != Some(task)
        {
            return Err(stale());
        }
        let downstream = g.data.downstream(task);
        let blockers = g.data.rollback_blockers(&downstream);
        // Rebuild the preview fingerprint from live state inside the claim lock: the Git
        // half was gathered by the caller immediately before; this half cannot drift past
        // the mutation below. No Git runs inside the store.
        if let Some(expected) = expected_tree {
            let downstream_state = g.data.rollback_downstream_state(&downstream);
            if rollback_token(mode, task, run, &downstream_state, &blockers, git_fp) != expected {
                return Err(stale_token());
            }
        }
        if !blockers.is_empty() {
            return Err(ApiErr::new(
                409,
                "downstream_busy",
                format!(
                    "Finish or cancel active descendants and roll back downstream deliveries first: {}",
                    blockers.join(", ")
                ),
            ));
        }
        let root = g.data.tasks.get_mut(&task.id).unwrap();
        root.exec_phase = Some(TaskPhase::Integrating);
        if let Err(e) = g.commit_graph(&mut flushed) {
            g.data.tasks.insert(task.id.clone(), task.clone());
            return Err(e);
        }
        drop(g);
        drop(flushed);
        self.emit_change("tasks", json!(task.id), Some(run.id.clone()));
        Ok(downstream)
    }

    /// None = interrupted daemon, not a confirmed rollback. Keep the landing
    /// for inspection and require manual reconciliation instead of replaying Git.
    pub(in crate::drove) fn finish_rollback(
        &self,
        task: &Task,
        downstream: Option<Vec<String>>,
        reverted: Option<String>,
    ) -> Result<Value, ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let interrupted = downstream.is_none();
        let ids = downstream.unwrap_or_else(|| g.data.downstream(task));
        let root = g
            .data
            .tasks
            .get_mut(&task.id)
            .filter(|t| {
                t.status == TaskStatus::Succeeded
                    && t.exec_phase == Some(TaskPhase::Integrating)
                    && t.execution_version == task.execution_version
                    && t.delivery == task.delivery
            })
            .ok_or_else(stale)?;
        root.exec_phase = None;
        let invalidate = reverted.is_some() || interrupted;
        let mut invalidated = vec![];
        if invalidate {
            let now = now_iso();
            root.status = if interrupted { TaskStatus::Failed } else { TaskStatus::Cancelled };
            if let Some(d) = root.delivery.as_mut() {
                d.reverted = reverted;
            }
            for id in std::iter::once(&task.id).chain(&ids) {
                let Some(t) = g.data.tasks.get_mut(id) else { continue };
                if id != &task.id {
                    if t.status == TaskStatus::Cancelled {
                        continue;
                    }
                    t.status = TaskStatus::Skipped;
                    invalidated.push(t.key.clone());
                }
                t.execution_version = Some(t.execution_version.unwrap_or_default().saturating_add(1));
                t.result = None;
                t.candidate_result = None;
                t.review_state = None;
                t.cached_from = None;
                t.updated_at = now.clone();
            }
            let r = g.data.runs.get_mut(&task.run_id).ok_or_else(stale)?;
            r.verified_at = None;
            r.briefing = None;
            if let Some(f) = &mut r.finalization {
                f.generation = f.generation.saturating_add(1);
                f.state = "invalidated".into();
                f.tree_sha = None;
                f.verified_tree_sha = None;
                f.command_id = None;
                f.log_artifact_id = None;
                f.last_failure = None;
            }
            if interrupted {
                r.status = RunStatus::Paused;
                r.pause_reason = Some("rollback_interrupted".into());
            } else if r.status == RunStatus::Done && r.pause_reason.as_deref() != Some("cancelled") {
                r.status = RunStatus::Active;
            }
            r.updated_at = now;
        }
        let updated = g.data.tasks[&task.id].clone();
        // Git may already have changed. Keep the invalidation in memory on
        // persistence failure, retry the flush, and surface the error.
        g.dirty = true;
        let persisted = g.commit_graph(&mut flushed);
        drop(g);
        drop(flushed);
        self.emit_change("tasks", json!(task.id), Some(task.run_id.clone()));
        if invalidate {
            self.emit_change("runs", json!(task.run_id), Some(task.run_id.clone()));
            for id in ids {
                self.emit_change("tasks", json!(id), Some(task.run_id.clone()));
            }
        }
        persisted?;
        invalidated.sort();
        Ok(json!({"ok":true,"task":updated,"invalidated":invalidated}))
    }
}
