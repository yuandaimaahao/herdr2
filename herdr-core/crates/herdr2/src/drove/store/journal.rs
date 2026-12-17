//! Run-scoped coordination state. Claims must survive a crash before the side effect.
use super::*;
use crate::drove::{http::ApiErr, notify};

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Journal {
    notice: Option<Notice>,
    #[serde(default)]
    pub(super) decisions: Vec<Value>,
    #[serde(default)]
    batches: Vec<Batch>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Notice {
    id: String,
    fingerprint: String,
    attempts: u32,
    due_ms: u64,
    acknowledged_at: Option<String>,
}

fn stale() -> ApiErr {
    ApiErr::new(409, "stale_notice", "Read the current recap before acknowledging")
}

impl PersistedState {
    fn fingerprint(&self, run: &Run) -> Option<String> {
        if !notify::durable(run) {
            return None;
        }
        let tasks = self.sorted_tasks(&run.id);
        let pending: Vec<_> = self
            .messages
            .iter()
            .filter(|m| m.run_id == run.id && m.needs_action && m.handled_at.is_none())
            .map(|m| m.seq)
            .collect();
        let mut gates = Vec::new();
        for t in &tasks {
            if matches!(t.status, TaskStatus::Blocked | TaskStatus::Failed | TaskStatus::AwaitingApproval)
                && t.exec_phase != Some(TaskPhase::Integrating)
            {
                gates.push((&t.id, t.status, t.execution_version, &t.updated_at));
            }
        }
        if !notify::reminder_needed(run, &tasks, !pending.is_empty() || !gates.is_empty()) {
            return None;
        }
        // Different settled graphs may have no messages or open gates at all.
        // An acknowledgement of the previous completion cannot cover a new one.
        let settled = if pending.is_empty() && gates.is_empty() {
            tasks.iter().map(|t| (&t.id, t.execution_version, t.status, &t.updated_at)).collect()
        } else {
            Vec::new()
        };
        let key = (
            &run.coordinator.host_session,
            run.coordinator.generation,
            run.status,
            &run.pause_reason,
            &run.finalization,
            pending,
            gates,
            settled,
        );
        Some(crypto::sha256_hex(&serde_json::to_vec(&key).ok()?))
    }
}
impl StoreInner {
    fn save_journal(&mut self, flushed: &mut u64, id: &str, journal: Journal) -> Result<(), ApiErr> {
        let old = self.data.journals.insert(id.to_owned(), journal);
        if let Err(e) = self.commit_graph(flushed) {
            if let Some(old) = old {
                self.data.journals.insert(id.to_owned(), old);
            } else {
                self.data.journals.remove(id);
            }
            return Err(e);
        }
        Ok(())
    }
}

impl Store {
    pub(in crate::drove) fn reserve_notice(&self, run: &Run) -> Result<Option<String>, ApiErr> {
        self.reserve_notice_at(run, parse_iso_ms(&now_iso()).unwrap_or_default())
    }

    pub(super) fn reserve_notice_at(&self, run: &Run, now: u64) -> Result<Option<String>, ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if g.data.runs.get(&run.id) != Some(run) {
            return Ok(None);
        }
        let mut journal = g.data.journals.get(&run.id).cloned().unwrap_or_default();
        let mut send = None;
        if let Some(key) = g.data.fingerprint(run) {
            if let Some(n) = journal.notice.as_mut().filter(|n| n.fingerprint == key) {
                if n.acknowledged_at.is_some() || (now < n.due_ms && n.due_ms - now <= 300000) {
                    return Ok(None);
                }
                n.attempts = n.attempts.saturating_add(1);
                n.due_ms = now + (30000u64 << n.attempts.min(4)).min(300000);
                send = Some(n.id.clone());
            } else {
                journal.notice = Some(Notice {
                    id: crypto::rand_id("notice"),
                    fingerprint: key,
                    attempts: 0,
                    due_ms: now + 15000,
                    acknowledged_at: None,
                });
            }
        } else if journal.notice.take().is_none() {
            return Ok(None);
        }
        g.save_journal(&mut flushed, &run.id, journal)?;
        Ok(send)
    }
    pub(in crate::drove) fn notice_current(&self, run: &Run, id: &str) -> bool {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data.runs.get(&run.id) == Some(run)
            && g.data.journals.get(&run.id).and_then(|j| j.notice.as_ref()).is_some_and(|n| {
                n.id == id && n.acknowledged_at.is_none() && g.data.fingerprint(run).as_ref() == Some(&n.fingerprint)
            })
    }
    pub(in crate::drove) fn ack_notice(&self, id: &str, session: Option<&str>, notice: &str) -> Result<Value, ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let run = g.data.runs.get(id).ok_or_else(stale)?;
        if run.coordinator.host_session != "coordinator" && session != Some(run.coordinator.host_session.as_str()) {
            return Err(ApiErr::new(403, "fenced", "Only the current coordinator can acknowledge reminders"));
        }
        let mut journal = g.data.journals.get(id).cloned().ok_or_else(stale)?;
        let n = journal
            .notice
            .as_mut()
            .filter(|n| n.id == notice && Some(&n.fingerprint) == g.data.fingerprint(run).as_ref())
            .ok_or_else(stale)?;
        n.acknowledged_at.get_or_insert_with(now_iso);
        let result = json!({"ok":true,"noticeId":notice,"acknowledgedAt":n.acknowledged_at});
        g.save_journal(&mut flushed, id, journal)?;
        Ok(result)
    }
}

impl PersistedState {
    pub(super) fn insights(&self, run: &Run, tasks: &[Task], since: u64, limit: usize) -> Value {
        let now = parse_iso_ms(&now_iso()).unwrap_or_default();
        let mut history = Vec::new();
        let journal = self.journals.get(&run.id);
        if let Some(j) = journal {
            history.extend(
                j.decisions
                    .iter()
                    .filter(|d| d["at"].as_str().and_then(parse_iso_ms).unwrap_or_default() >= since)
                    .cloned(),
            );
        }
        let mut handled: Vec<_> = self
            .messages
            .iter()
            .filter(|m| {
                m.run_id == run.id && m.handled_at.as_deref().and_then(parse_iso_ms).is_some_and(|at| at >= since)
            })
            .collect();
        let omitted_history = (history.len() + handled.len()).saturating_sub(limit);
        let omitted_batches = journal.map_or(0, |j| j.batches.len().saturating_sub(limit.min(4)));
        handled.sort_unstable_by_key(|m| std::cmp::Reverse((&m.handled_at, m.seq)));
        for m in handled.into_iter().take(limit) {
            history
                .push(json!({"action":"handled","messageId":m.id,"type":m.kind,"taskId":m.task_id,"at":m.handled_at}));
        }
        history.sort_by(|a, b| b["at"].as_str().cmp(&a["at"].as_str()));
        history.truncate(limit);
        let mut attempts = 0;
        let mut retry = 0;
        let mut authors = BTreeMap::new();
        let mut durations = Vec::new();
        let mut failures = BTreeMap::<String, u64>::new();
        let mut tokens = 0u64;
        let mut cost = 0.0;
        let mut priced = 0;
        for a in self.attempts.values().filter(|a| a.run_id == run.id) {
            attempts += 1;
            if a.kind.as_deref() != Some("review") && authors.insert(&a.task_id, ()).is_some() {
                retry += 1;
            }
            if let Some(f) = &a.failure {
                *failures.entry(json!(f.kind).as_str().unwrap_or_default().to_string()).or_default() += 1;
            }
            if let (Some(start), Some(end)) =
                (parse_iso_ms(&a.started_at), a.ended_at.as_deref().and_then(parse_iso_ms))
            {
                durations.push(end.saturating_sub(start));
            }
            tokens = tokens
                .saturating_add(a.tokens.input)
                .saturating_add(a.tokens.output)
                .saturating_add(a.tokens.cache_read);
            if let Some(c) = a.cost.filter(|c| c.is_finite() && *c >= 0.0) {
                cost += c;
                priced += 1;
            }
        }
        let control_cost = run.ai_usage.as_ref().and_then(|ai| {
            tokens = tokens
                .saturating_add(ai.input_tokens)
                .saturating_add(ai.output_tokens)
                .saturating_add(ai.cache_hit_tokens);
            (ai.cost.is_finite() && ai.cost > 0.0).then_some(ai.cost)
        });
        durations.sort_unstable();
        let mut blocked = BTreeMap::<&str, usize>::new();
        let states: BTreeMap<_, _> = tasks.iter().map(|t| (t.id.as_str(), t.status)).collect();
        for t in tasks.iter().filter(|t| t.status == TaskStatus::Pending) {
            for d in &t.deps {
                if states.get(d.as_str()) != Some(&TaskStatus::Succeeded) {
                    *blocked.entry(d).or_default() += 1;
                }
            }
        }
        let bottleneck = blocked.into_iter().max_by_key(|(_, n)| *n).map(|(id, n)| json!({"taskId":id,"waiting":n}));
        let running = tasks.iter().filter(|t| t.status == TaskStatus::Running).count();
        let queue: Vec<_> = tasks.iter().filter(|t| t.status == TaskStatus::Ready).collect();
        let notice =
            journal.and_then(|j| j.notice.as_ref()).filter(|n| self.fingerprint(run).as_ref() == Some(&n.fingerprint));
        let end = if matches!(run.status, RunStatus::Done | RunStatus::Archived) {
            parse_iso_ms(&run.updated_at).unwrap_or(now)
        } else {
            now
        };
        let elapsed = parse_iso_ms(&run.created_at).map(|start| end.saturating_sub(start));
        let p95 = durations.get((durations.len() * 95).div_ceil(100).saturating_sub(1));
        let oldest =
            queue.iter().filter_map(|t| parse_iso_ms(&t.updated_at)).min().map(|start| now.saturating_sub(start));
        let total_cost = (priced > 0 || control_cost.is_some()).then_some(cost + control_cost.unwrap_or_default());
        let batches =
            journal.map(|j| j.batches.iter().rev().take(limit.min(4)).collect::<Vec<_>>()).unwrap_or_default();
        json!({
            "cursorMs":now, "history":history, "notice":notice, "batches":batches,
            "omitted":{"history":omitted_history,"batches":omitted_batches},
            "metrics":{
                "attempts":attempts, "retries":retry, "failures":failures,
                "tokens":tokens, "cost":total_cost, "controlCost":control_cost, "pricedAttempts":priced,
                "elapsedMs":elapsed, "p95AttemptMs":p95, "running":running, "ready":queue.len(),
                "maxConcurrency":run.max_concurrency, "oldestReadyMs":oldest, "bottleneck":bottleneck
            }
        })
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(in crate::drove) struct Batch {
    pub id: String,
    generation: u32,
    owner: String,
    policy: String,
    pub completed: usize,
    pub state: String,
    items: Vec<BatchItem>,
    updated_at: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct BatchItem {
    task_id: String,
    attempt_id: String,
    candidate: String,
}

fn invalid_batch() -> ApiErr {
    ApiErr::new(
        409,
        "batch_blocked",
        "Batch changed. Inspect landed items and review the exact remaining candidates again",
    )
}

/// Persisted batch policy identity. Runs without `verifyPolicy` keep the historical
/// three-field serialization so already-interrupted batches still resume; only policies
/// that actually set `verifyPolicy` include the new field.
pub(super) fn policy_hash(run: &Run) -> Result<String, serde_json::Error> {
    let bytes = match run.verify_policy.as_ref() {
        Some(_) => serde_json::to_vec(&(&run.goal, &run.verify, &run.verify_policy, &run.cwd))?,
        None => serde_json::to_vec(&(&run.goal, &run.verify, &run.cwd))?,
    };
    Ok(crypto::sha256_hex(&bytes))
}

impl Store {
    // Caller holds the per-run completion permit for the entire batch. Never
    // persist a bearer token or a patch. A new review is required on resume.
    pub(in crate::drove) fn start_batch(
        &self,
        run: &Run,
        items: &[(Task, String)],
        resume: Option<&str>,
    ) -> Result<Batch, ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !g.data.can_approve(run) {
            return Err(invalid_batch());
        }
        let mut journal = g.data.journals.get(&run.id).cloned().unwrap_or_default();
        let selected = items
            .iter()
            .map(|(t, sha)| {
                if g.data.tasks.get(&t.id) != Some(t) {
                    return Err(invalid_batch());
                }
                Ok(BatchItem {
                    task_id: t.id.clone(),
                    attempt_id: t.delivery.as_ref().ok_or_else(invalid_batch)?.attempt_id.clone(),
                    candidate: sha.clone(),
                })
            })
            .collect::<Result<Vec<_>, ApiErr>>()?;
        let policy = policy_hash(run).map_err(|_| invalid_batch())?;
        let batch = if let Some(id) = resume {
            let index = journal.batches.iter().position(|b| b.id == id).ok_or_else(invalid_batch)?;
            let mut b = journal.batches.remove(index);
            if b.generation != run.coordinator.generation
                || b.owner != run.coordinator.host_session
                || b.policy != policy
                || b.state == "done"
            {
                return Err(invalid_batch());
            }
            let mut completed = 0;
            for item in &b.items {
                let task = g.data.tasks.get(&item.task_id).ok_or_else(invalid_batch)?;
                let d = task.delivery.as_ref().ok_or_else(invalid_batch)?;
                if task.run_id != run.id
                    || d.attempt_id != item.attempt_id
                    || d.integration_interrupted == Some(true)
                    || d.reverted.is_some()
                {
                    return Err(invalid_batch());
                }
                if task.status == TaskStatus::Succeeded && d.landed.is_some() {
                    completed += 1;
                } else {
                    break;
                }
            }
            if completed < b.completed || completed > b.completed + 1 || b.items[completed..] != selected {
                return Err(invalid_batch());
            }
            b.completed = completed;
            b.state = "applying".into();
            b.updated_at = now_iso();
            b
        } else {
            Batch {
                id: crypto::rand_id("batch"),
                owner: run.coordinator.host_session.clone(),
                generation: run.coordinator.generation,
                policy,
                completed: 0,
                items: selected,
                state: "applying".into(),
                updated_at: now_iso(),
            }
        };
        journal.batches.push(batch.clone());
        if journal.batches.len() > 32 {
            journal.batches.remove(0);
        }
        g.save_journal(&mut flushed, &run.id, journal)?;
        Ok(batch)
    }

    pub(in crate::drove) fn advance_batch(&self, id: &str, batch: &mut Batch, success: bool) -> Result<(), ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut journal = g.data.journals.get(id).cloned().ok_or_else(invalid_batch)?;
        let record = journal.batches.iter_mut().find(|b| *b == batch).ok_or_else(invalid_batch)?;
        if success {
            record.completed += 1;
        }
        record.state = if !success {
            "stopped"
        } else if record.completed == record.items.len() {
            "done"
        } else {
            "applying"
        }
        .into();
        record.updated_at = now_iso();
        *batch = record.clone();
        g.save_journal(&mut flushed, id, journal)
    }
}

impl Store {
    /// On restart account only for confirmed landings. Interrupted writes
    /// remain fenced by delivery.integration_interrupted.
    pub(in crate::drove) fn recover_batches(&self) -> Result<(), ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let ids: Vec<_> = g
            .data
            .journals
            .iter()
            .filter(|(_, j)| j.batches.iter().any(|b| b.state == "applying"))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            let mut journal = g.data.journals[&id].clone();
            for b in journal.batches.iter_mut().filter(|b| b.state == "applying") {
                if let Some(item) = b.items.get(b.completed)
                    && let Some(t) = g.data.tasks.get(&item.task_id)
                    && t.run_id == id
                    && t.status == TaskStatus::Succeeded
                    && t.delivery
                        .as_ref()
                        .is_some_and(|d| d.attempt_id == item.attempt_id && d.landed.is_some() && d.reverted.is_none())
                {
                    b.completed += 1;
                }
                b.state = if b.completed == b.items.len() { "done" } else { "interrupted" }.into();
                b.updated_at = now_iso();
            }
            g.save_journal(&mut flushed, &id, journal)?;
        }
        Ok(())
    }
}

impl Store {
    pub(in crate::drove) fn transfer_owner(&self, run: &Run, next: &Run) -> Result<(), ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if g.data.runs.get(&run.id) != Some(run)
            || g.data.rolling_back(&run.id)
            || g.data.tasks.values().any(|t| t.run_id == run.id && t.exec_phase == Some(TaskPhase::Integrating))
        {
            return Err(ApiErr::new(409, "run_changed", "Run changed during takeover"));
        }
        g.data.runs.insert(run.id.clone(), next.clone());
        if let Err(e) = g.commit_graph(&mut flushed) {
            g.data.runs.insert(run.id.clone(), run.clone());
            return Err(e);
        }
        drop(g);
        drop(flushed);
        self.emit_change("runs", json!(run.id), Some(run.id.clone()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_with_policy(policy: Option<VerifyPolicy>) -> Run {
        serde_json::from_value(json!({
            "id":"run_1","objective":"o","cwd":"/repo",
            "coordinator":{"host":"local","hostSession":"t1","generation":1},
            "maxConcurrency":2,"status":"active",
            "verify": {"cmd":"cargo test"},
            "verifyPolicy": policy,
            "goal": {"batchApproval":"low"},
            "createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn batch_policy_hash_keeps_legacy_three_field_identity_without_verify_policy() {
        let plain = run_with_policy(None);
        assert!(plain.verify_policy.is_none());
        let legacy = crypto::sha256_hex(&serde_json::to_vec(&(&plain.goal, &plain.verify, &plain.cwd)).unwrap());
        assert_eq!(policy_hash(&plain).unwrap(), legacy, "no-policy batch keeps historical hash");
        assert_ne!(
            policy_hash(&plain).unwrap(),
            crypto::sha256_hex(
                &serde_json::to_vec(&(&plain.goal, &plain.verify, &None::<VerifyPolicy>, &plain.cwd)).unwrap()
            ),
            "old paused batches must not acquire a null policy slot"
        );
        let with_policy = run_with_policy(Some(VerifyPolicy {
            mode: Some("defer_to_run".into()),
            tasks: vec!["a".into(), "b".into()],
            local_verify: BTreeMap::from([("a".into(), "true".into()), ("b".into(), "true".into())]),
            command: Some("cargo test".into()),
        }));
        let four = crypto::sha256_hex(
            &serde_json::to_vec(&(
                &with_policy.goal,
                &with_policy.verify,
                &with_policy.verify_policy,
                &with_policy.cwd,
            ))
            .unwrap(),
        );
        assert_eq!(policy_hash(&with_policy).unwrap(), four);
        assert_ne!(policy_hash(&with_policy).unwrap(), policy_hash(&plain).unwrap());
    }

    fn temp_store() -> Arc<Store> {
        let dir = std::env::temp_dir().join(format!("herdr2-journal-test-{}", crypto::rand_id("t")));
        let paths = DrovePaths::from_paths(&crate::paths::Paths {
            state: dir.clone(),
            config: dir.join("config.toml"),
            socket: dir.join("core.sock"),
            holder_socket: dir.join("core.holder.sock"),
        });
        Store::open(&paths).expect("open temp store")
    }

    #[test]
    fn interrupted_legacy_no_policy_batch_still_resumes_after_verify_policy_upgrade() {
        let store = temp_store();
        let run = store.create_run(crate::drove::store::CreateRunInput {
            objective: "resume legacy batch".into(),
            cwd: "/tmp".into(),
            host: "local".into(),
            host_session: "t1".into(),
            agent: None,
            model: None,
            host_pid: None,
            session_bound: None,
            max_concurrency: 2,
            budget: None,
            verify: Some(VerifySpec::Cmd("true".into())),
            verify_policy: None,
            goal: Some(serde_json::from_value(json!({"batchApproval": "low"})).unwrap()),
        });
        let task = store.create_task(crate::drove::store::CreateTaskInput {
            run_id: run.id.clone(),
            key: "fix".into(),
            title: "Fix".into(),
            phase: None,
            spec: Spec {
                target: "a.txt".into(),
                change: "edit".into(),
                constraints: None,
                ownership: None,
                acceptance: "ok".into(),
                verify: Some(VerifySpec::Cmd("true".into())),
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
            status: TaskStatus::AwaitingApproval,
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
        let delivery = Delivery {
            worktree: "/tmp/wt".into(),
            base: String::new(),
            branch: String::new(),
            attempt_id: "att_1".into(),
            worker_id: "w1".into(),
            candidate: None,
            provider_hash: None,
            provider_base: None,
            refresh_required: false,
            integration_interrupted: None,
            landed: None,
            reverted: None,
            prior_evidence: Vec::new(),
        };
        let task = store.update_task(&task.id, |t| t.delivery = Some(delivery)).unwrap();
        let items = vec![(task, "cand_1".to_string())];
        let mut batch = store.start_batch(&run, &items, None).expect("initial batch");
        // Rewrite the durable batch policy to the exact historical three-field hash
        // persisted by pre-verifyPolicy binaries, then resume as after an interruption.
        let legacy_hash = crypto::sha256_hex(&serde_json::to_vec(&(&run.goal, &run.verify, &run.cwd)).unwrap());
        {
            let mut g = store.inner.lock().unwrap_or_else(|p| p.into_inner());
            let journal = g.data.journals.get_mut(&run.id).expect("journal");
            let stored = journal.batches.iter_mut().find(|b| b.id == batch.id).expect("batch");
            stored.policy = legacy_hash.clone();
            stored.state = "interrupted".into();
        }
        batch.policy = legacy_hash.clone();
        assert_eq!(policy_hash(&run).unwrap(), legacy_hash);
        let resumed = store.start_batch(&run, &items, Some(&batch.id)).expect("legacy batch must resume");
        assert_eq!(resumed.id, batch.id);
        assert_eq!(resumed.state, "applying");
        assert_eq!(resumed.completed, 0);
    }
}
