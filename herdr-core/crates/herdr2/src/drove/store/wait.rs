//! Read one consistent view of the run instead of cloning its message and
//! worker history on every wakeup.
use super::*;

pub(in crate::drove) struct WaitSnapshot {
    pub extras: Value,
    pub recovering: bool,
    pub run: Run,
    pub tasks: Vec<Task>,
    pub pending: Vec<Message>,
    pub failures: BTreeMap<String, FailureContext>,
    pub has_unreported_failure: bool,
    pub settling_attempt: bool,
}

pub(in crate::drove) struct FailureContext {
    pub attempt_id: String,
    pub failure: AttemptFailure,
    pub log: Option<String>,
    pub repeated: bool,
}

impl PersistedState {
    pub(super) fn latest_author(&self, task: &str) -> Option<&Attempt> {
        self.attempts
            .values()
            .filter(|a| a.task_id == task && a.kind.as_deref() != Some("review"))
            .max_by_key(|a| (&a.started_at, &a.id))
    }
    fn failure_contexts(&self, id: &str, tasks: &[Task]) -> BTreeMap<String, FailureContext> {
        let failed: std::collections::HashSet<_> =
            tasks.iter().filter(|t| t.status == TaskStatus::Failed).map(|t| t.id.as_str()).collect();
        if failed.is_empty() {
            return BTreeMap::new();
        }
        let mut grouped: BTreeMap<&str, Vec<&Attempt>> = BTreeMap::new();
        for a in self
            .attempts
            .values()
            .filter(|a| a.run_id == id && failed.contains(a.task_id.as_str()) && a.kind.as_deref() != Some("review"))
        {
            grouped.entry(&a.task_id).or_default().push(a);
        }
        grouped
            .into_iter()
            .filter_map(|(tid, mut history)| {
                history.sort_by_key(|a| (&a.started_at, &a.id));
                let last = history.pop()?;
                let failure = last.failure.as_ref()?;
                let repeated = history.last().and_then(|a| a.failure.as_ref()).is_some_and(|f| f.kind == failure.kind);
                Some((
                    tid.to_owned(),
                    FailureContext {
                        attempt_id: last.id.clone(),
                        failure: failure.clone(),
                        log: last.verify_log_artifact_id.clone(),
                        repeated,
                    },
                ))
            })
            .collect()
    }

    pub(super) fn sorted_tasks(&self, run_id: &str) -> Vec<Task> {
        let mut list: Vec<Task> = self.tasks.values().filter(|t| t.run_id == run_id).cloned().collect();
        list.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.plan_order.cmp(&b.plan_order))
                .then_with(|| a.key.cmp(&b.key))
        });
        list
    }
}

impl Store {
    pub(in crate::drove) fn wait_snapshot(
        &self,
        id: &str,
        recap: Option<(u64, usize)>,
        cfg: Option<&DroveConfig>,
    ) -> Option<WaitSnapshot> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let data = &g.data;
        let run = data.runs.get(id)?.clone();
        let tasks = data.sorted_tasks(id);
        let mut pending = Vec::new();
        let mut reported = std::collections::HashSet::new();
        for m in data.messages.iter().filter(|m| m.run_id == id) {
            if m.needs_action && m.handled_at.is_none() {
                pending.push(m.clone());
            }
            if matches!(m.kind, MessageType::Failed | MessageType::Escalation)
                && let Some(task_id) = &m.task_id
            {
                reported.insert(task_id);
            }
        }
        let has_unreported_failure = tasks.iter().any(|t| t.status == TaskStatus::Failed && !reported.contains(&t.id));
        let settling_attempt = data.workers.values().any(|w| {
            w.run_id == id
                && w.state == WorkerState::Busy
                && w.current_attempt_id
                    .as_ref()
                    .and_then(|aid| data.attempts.get(aid))
                    .is_some_and(|a| a.ended_at.is_some())
        });
        Some(WaitSnapshot {
            recovering: cfg.is_some_and(|c| data.recovery_pending(&run, c)),
            extras: recap.map(|(since, limit)| data.insights(&run, &tasks, since, limit)).unwrap_or_default(),
            failures: data.failure_contexts(id, &tasks),
            run,
            tasks,
            pending,
            has_unreported_failure,
            settling_attempt,
        })
    }
}
