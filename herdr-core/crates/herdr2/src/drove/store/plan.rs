//! Plan mutations are visible to the scheduler only after the entire graph is durable.
use super::super::{
    http::ApiErr,
    plan::{Submission, resolve_graph},
};
use super::*;

impl PersistedState {
    pub(super) fn has_pending_action(&self, id: &str) -> bool {
        self.messages.iter().any(|m| m.run_id == id && m.needs_action && m.handled_at.is_none())
    }
}

impl Store {
    pub(in crate::drove) fn has_pending_action(&self, id: &str) -> bool {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).data.has_pending_action(id)
    }

    /// Persist the claim before touching the owner checkout. Recovery must be
    /// able to signal an uncertain landing even after an abrupt Core exit.
    pub(in crate::drove) fn claim_integration(&self, task: &Task, batch: Option<&Run>) -> Result<(), ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if g.data.tasks.get(&task.id) != Some(task)
            || task.status != TaskStatus::AwaitingApproval
            || task.exec_phase == Some(TaskPhase::Integrating)
            || batch.is_some_and(|r| !g.data.can_approve(r))
        {
            return Err(ApiErr::new(409, "stale_attempt", "Task or approval changed during integration"));
        }
        let mut claimed = task.clone();
        claimed.updated_at = now_iso();
        claimed.exec_phase = Some(TaskPhase::Integrating);
        g.data.tasks.insert(task.id.clone(), claimed);
        if let Err(error) = g.commit_graph(&mut flushed) {
            g.data.tasks.insert(task.id.clone(), task.clone());
            return Err(error);
        }
        drop(g);
        drop(flushed);
        self.emit_change("tasks", json!(task.id), Some(task.run_id.clone()));
        Ok(())
    }

    pub(in crate::drove) fn prepare_run(input: CreateRunInput) -> Run {
        let now = now_iso();
        Run {
            exploration: None,
            reuse_researcher: None,
            id: crypto::rand_id("run"),
            objective: input.objective,
            cwd: input.cwd,
            coordinator: CoordinatorInfo {
                host: input.host,
                host_session: input.host_session,
                generation: 1,
                agent: input.agent,
                model: input.model,
                host_pid: input.host_pid,
                session_bound: input.session_bound,
                notification: None,
            },
            max_concurrency: input.max_concurrency,
            budget: input.budget,
            status: RunStatus::Active,
            pause_reason: None,
            verify: input.verify,
            verify_policy: input.verify_policy,
            goal: input.goal,
            finalization: None,
            verified_at: None,
            name: None,
            order: None,
            trashed_at: None,
            status_before_trash: None,
            ai_usage: None,
            briefing: None,
            machine: None,
            created_at: now.clone(),
            updated_at: now,
        }
    }
    pub(in crate::drove) fn prepare_task(input: CreateTaskInput) -> Task {
        let now = now_iso();
        Task {
            id: crypto::rand_id("tsk"),
            run_id: input.run_id,
            key: input.key,
            title: input.title,
            phase: input.phase,
            spec: input.spec,
            tags: input.tags,
            files: input.files,
            strict_files: input.strict_files,
            deps: input.deps,
            output_schema: input.output_schema,
            isolation: input.isolation,
            effective_isolation: None,
            isolation_reason: None,
            timeout_sec: input.timeout_sec,
            stall_warn_sec: input.stall_warn_sec,
            stall_kill_sec: input.stall_kill_sec,
            when: input.when,
            assign: input.assign,
            status: input.status,
            result: input.result,
            failures: 0,
            created_at: now.clone(),
            updated_at: now,
            kind: input.kind,
            exec_phase: None,
            delivery: None,
            execution_version: Some(1),
            trigger_rule: input.trigger_rule,
            context: input.context,
            exec: input.exec,
            foreach_from: input.foreach_from,
            template: input.template,
            implicit_deps: vec![],
            plan_order: None,
            expansion_state: input.template.filter(|t| *t).map(|_| "pending".to_string()),
            expanded_from: input.expanded_from,
            review: input.review,
            review_state: None,
            review_circuit: None,
            candidate_result: None,
            cache: input.cache,
            cached_from: input.cached_from,
            retry_on_worker_reported: input.retry_on_worker_reported,
            fork_from: input.fork_from,
            fork_mode: input.fork_mode,
            channels: input.channels,
            research_refs: input.research_refs,
            takeover: None,
            spec_version: 0,
            effective_change: None,
            spec_revisions: Vec::new(),
        }
    }
    /// Use the same lock order as write_snapshot's error path. A queued snapshot
    /// with an older sequence cannot overwrite this commit after we release it.
    pub(in crate::drove) fn publish_plan(
        &self,
        run: &Run,
        tasks: &mut [Task],
        mode: Submission<'_>,
    ) -> Result<(), ApiErr> {
        // New graphs are independent of live state. Preview never takes the
        // persistence lock, even while another Run is flushing a snapshot.
        let create = matches!(mode, Submission::New | Submission::Preview);
        if create {
            resolve_graph(&[], tasks)?;
            super::drive::validate_graph(run.goal.as_ref(), tasks)?;
            if matches!(mode, Submission::Preview) {
                return Ok(());
            }
        }
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let current = g.data.runs.get(&run.id);
        let unchanged = match current {
            None => create,
            Some(r) => {
                !create
                    && r.trashed_at.is_none()
                    && r.coordinator.generation == run.coordinator.generation
                    && r.status == run.status
                    && r.pause_reason == run.pause_reason
            }
        };
        if !unchanged || g.data.rolling_back(&run.id) {
            return Err(ApiErr::new(409, "run_changed", "Run changed while preparing tasks"));
        }
        let mut existing = Vec::new();
        if !create {
            existing.extend(g.data.tasks.values().filter(|t| t.run_id == run.id));
            resolve_graph(&existing, tasks)?;
        }
        let offset = existing.iter().filter_map(|t| t.plan_order).max().map_or(0, |n| n + 1);
        for (i, task) in tasks.iter_mut().enumerate() {
            task.plan_order = Some(offset + i as u64);
        }
        if matches!(mode, Submission::Append) && !existing.is_empty() {
            let snapshot: Vec<_> = existing.into_iter().cloned().chain(tasks.iter().cloned()).collect();
            for task in tasks.iter_mut().filter(|t| t.template != Some(true)) {
                task.status = crate::drove::scheduler::readiness(task, &snapshot);
            }
        }
        if tasks.iter().any(|t| g.data.tasks.contains_key(&t.id)) {
            return Err(ApiErr::new(409, "duplicate_id", "Task ID collision"));
        }
        if let Submission::Expansion(template) = mode {
            let Some(t) = g.data.tasks.get_mut(&template.id).filter(|t| **t == *template) else {
                return Err(ApiErr::new(409, "task_changed", "Template changed during expansion"));
            };
            t.expansion_state = Some("done".into());
            t.status = TaskStatus::Succeeded;
            t.updated_at = now_iso();
        }
        if create {
            g.data.runs.insert(run.id.clone(), run.clone());
        }
        for t in tasks.iter() {
            g.data.tasks.insert(t.id.clone(), t.clone());
        }
        if let Err(e) = g.commit_graph(&mut flushed) {
            for t in tasks.iter() {
                g.data.tasks.remove(&t.id);
            }
            if let Submission::Expansion(template) = mode {
                g.data.tasks.insert(template.id.clone(), template.clone());
            }
            if create {
                g.data.runs.remove(&run.id);
            }
            return Err(e);
        }
        drop(g);
        drop(flushed);
        if let Submission::Expansion(template) = mode {
            self.emit_change("tasks", json!(template.id), Some(run.id.clone()));
        }
        if create {
            self.emit_change("runs", json!(run.id), Some(run.id.clone()));
        }
        for t in tasks.iter() {
            self.emit_change("tasks", json!(t.id), Some(run.id.clone()));
        }
        Ok(())
    }

    /// Publish a completion or a failed gate and its repair together. In particular,
    /// an old failed check must never reactivate a cancelled Run or a newer graph.
    pub(in crate::drove) fn finish_verification(
        &self,
        expected: &Run,
        before: Option<&[Task]>,
        mut repair: Option<&mut Task>,
        change: impl FnOnce(&mut Run),
    ) -> Result<Run, ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let changed = || ApiErr::new(409, "run_changed", "Run or tasks changed during completion. Refresh and retry.");
        let original = g.data.runs.get(&expected.id).ok_or_else(changed)?.clone();
        if original.status != RunStatus::Active
            || original.pause_reason.as_deref() == Some("cancelled")
            || original.trashed_at.is_some()
            || original.verify != expected.verify
            || original.verify_policy != expected.verify_policy
            || original.goal != expected.goal
            || original.coordinator.generation != expected.coordinator.generation
            || original.finalization != expected.finalization
        {
            return Err(changed());
        }
        if before.is_some() && crate::drove::coordinator::automatic(expected) && g.data.has_pending_action(&expected.id)
        {
            return Err(ApiErr::new(409, "pending_action", "Resolve pending coordinator messages before completion"));
        }
        let existing: Vec<_> = g.data.tasks.values().filter(|t| t.run_id == expected.id).collect();
        if existing.iter().any(|t| {
            !crate::drove::scheduler::is_terminal_status(t.status) || t.exec_phase == Some(TaskPhase::Integrating)
        }) {
            return Err(changed());
        }
        if let Some(tasks) = before
            && (tasks.len() != existing.len()
                || tasks.iter().any(|t| {
                    g.data.tasks.get(&t.id).is_none_or(|cur| {
                        cur.status != t.status
                            || cur.execution_version != t.execution_version
                            || cur.delivery != t.delivery
                            || cur.review_circuit != t.review_circuit
                            || cur.result != t.result
                    })
                }))
        {
            return Err(changed());
        }
        if let Some(t) = repair.as_deref_mut() {
            if t.run_id != expected.id || g.data.tasks.contains_key(&t.id) {
                return Err(changed());
            }
            resolve_graph(&existing, std::slice::from_mut(t))?;
            t.plan_order = Some(existing.iter().filter_map(|old| old.plan_order).max().map_or(0, |n| n + 1));
            g.data.tasks.insert(t.id.clone(), t.clone());
        }
        let mut updated = original.clone();
        change(&mut updated);
        updated.updated_at = now_iso();
        g.data.runs.insert(updated.id.clone(), updated.clone());
        if let Err(e) = g.commit_graph(&mut flushed) {
            if let Some(t) = repair {
                g.data.tasks.remove(&t.id);
            }
            g.data.runs.insert(original.id.clone(), original);
            return Err(e);
        }
        drop(g);
        drop(flushed);
        self.emit_change("runs", json!(updated.id), Some(updated.id.clone()));
        if let Some(t) = repair {
            self.emit_change("tasks", json!(t.id), Some(updated.id.clone()));
        }
        Ok(updated)
    }

    pub(in crate::drove) fn edit_plan_task(&self, original: &Task, mut next: Task) -> Result<Task, ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if g.data.rolling_back(&original.run_id) || g.data.tasks.get(&original.id) != Some(original) {
            return Err(ApiErr::new(409, "task_changed", "Task changed while editing. Refresh and retry."));
        }
        let existing: Vec<_> = g.data.tasks.values().filter(|t| t.run_id == next.run_id && t.id != next.id).collect();
        resolve_graph(&existing, std::slice::from_mut(&mut next))?;
        next.updated_at = now_iso();
        next.execution_version = Some(original.execution_version.unwrap_or_default() + 1);
        g.data.tasks.insert(next.id.clone(), next.clone());
        if let Err(e) = g.commit_graph(&mut flushed) {
            g.data.tasks.insert(original.id.clone(), original.clone());
            return Err(e);
        }
        drop(g);
        drop(flushed);
        self.emit_change("tasks", json!(next.id), Some(next.run_id.clone()));
        Ok(next)
    }
}

impl StoreInner {
    pub(super) fn commit_graph(&mut self, flushed: &mut u64) -> Result<(), ApiErr> {
        let persist = || -> io::Result<()> {
            let bytes = serde_json::to_vec(&self.data).map_err(io::Error::other)?;
            write_atomic(&self.state_file, &bytes)
        };
        persist().map_err(|e| ApiErr::new(500, "plan_write_failed", e.to_string()))?;
        self.mutation_seq += 1;
        *flushed = self.mutation_seq;
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_rolls_back_on_io_error_and_fences_stale_dispatch_after_edit() {
        let dir = std::env::temp_dir().join(crypto::rand_id("drove-plan-test"));
        let paths = DrovePaths::from_paths(&crate::paths::Paths {
            state: dir.clone(),
            config: dir.join("config.toml"),
            socket: dir.join("core.sock"),
            holder_socket: dir.join("core.holder.sock"),
        });
        let store = Store::open(&paths).unwrap();
        let mut events = store.subscribe();
        let run = Store::prepare_run(CreateRunInput {
            objective: "plan".into(),
            cwd: dir.display().to_string(),
            host: "local".into(),
            host_session: "a1".into(),
            agent: None,
            model: None,
            host_pid: None,
            session_bound: None,
            max_concurrency: 2,
            budget: None,
            verify: None,
            verify_policy: None,
            goal: None,
        });
        let mut tasks: [Task; 1] = [serde_json::from_value(json!({
            "id": "t1", "runId": run.id, "key": "a", "title": "a", "status": "ready",
            "spec":{"target": "x", "change": "y", "acceptance": "z"}, "failures":0,
            "createdAt":now_iso(),"updatedAt":now_iso(),"executionVersion":1
        }))
        .unwrap()];
        let blocker = paths.state_file.with_extension("tmp");
        std::fs::create_dir(&blocker).unwrap();
        let err = store.publish_plan(&run, &mut tasks, Submission::New).unwrap_err();
        assert_eq!(err.code, "plan_write_failed");
        assert!(store.list_runs().is_empty() && store.list_tasks(&run.id).is_empty());
        assert!(events.try_recv().is_err());
        std::fs::remove_dir(&blocker).unwrap();
        store.publish_plan(&run, &mut tasks, Submission::New).unwrap();
        let original = &tasks[0];
        let mut next = original.clone();
        next.title = "edited".into();
        let edited = store.edit_plan_task(original, next).unwrap();
        assert!(store.mark_task_running_if_ready(original, |_| panic!("stale")).is_none());
        let reopened = Store::open(&paths).unwrap();
        assert_eq!(reopened.get_run(&run.id).unwrap(), run);
        assert_eq!(reopened.list_tasks(&run.id), vec![edited]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
