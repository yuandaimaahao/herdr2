//! One persisted history slot per dispatch, shared by synchronous and background delivery.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    NotSubmitted,
    SubmittedOrUnknown,
}

impl PairBinding {
    // The history limit applies to disposable records. Keep the receipt and its
    // dispatch together while a snapshot is still eligible for guarded undo.
    fn trim_history(&mut self) -> Vec<PairDispatchRecord> {
        let mut excess = self.history.len().saturating_sub(MAX_DISPATCH_HISTORY);
        if excess == 0 {
            return Vec::new();
        }
        let mut evicted = Vec::new();
        self.history = std::mem::take(&mut self.history)
            .into_iter()
            .filter_map(|r| {
                let pending_receipt =
                    r.status != "rolled_back" && r.landed.as_ref().is_some_and(|l| l.worktree_applied);
                if excess > 0 && !pending_receipt && self.active_dispatch_id.as_ref() != Some(&r.id) {
                    excess -= 1;
                    evicted.push(r);
                    None
                } else {
                    Some(r)
                }
            })
            .collect();
        evicted
    }

    fn finish_incomplete(&mut self, id: &str, status: PairStatus, message: &str, delivery: Delivery) -> bool {
        if self.active_dispatch_id.as_deref() != Some(id) {
            return false;
        }
        let now = now_ms();
        if let Some(r) = self.history.last_mut().filter(|r| r.id == id && r.status == "dispatching") {
            r.status = status.as_str().into();
            if delivery == Delivery::NotSubmitted {
                r.receipt_state = Some("not_submitted".into());
            } else if let Some(posted) = &r.submitted_receipt
                && self.tasks.get(&posted.report.task_id).is_some_and(|t| t.version == posted.report.task_rev)
                && posted.report.binding_epoch == self.binding_epoch
            {
                // Delivery was confirmed, but candidate pinning did not finish.
                r.receipt_state = Some("received".into());
            }
            if let Some(m) = &mut r.meter {
                m.finish(&r.status, None);
            }
            if let Some(task) = r.task_id.as_ref().and_then(|id| self.tasks.get_mut(id)) {
                task.push_progress(&format!("settled:{}", r.status), None, now);
            }
            r.summary = message.into();
            r.elapsed_ms = now.saturating_sub(r.created_ms);
            self.total_dispatches = self.total_dispatches.saturating_add(1);
        }
        self.active_dispatch_id = None;
        self.status = status;
        self.last_active_ms = now;
        self.updated_ms = now;
        self.last_error = (status == PairStatus::Error).then(|| message.into());
        if status == PairStatus::Error && delivery != Delivery::NotSubmitted {
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        }
        true
    }
}

/// Only called when no dispatch can still own the lock, or on an explicit session reset.
/// Older synchronous calls persisted just the active ID. Older resets cleared just the ID.
pub(super) fn recover_interrupted(b: &mut PairBinding, message: &str) -> bool {
    let running = b.history.last().filter(|r| r.status == "dispatching").map(|r| r.id.clone());
    let Some(id) = b.active_dispatch_id.clone().or(running) else {
        if matches!(b.status, PairStatus::Dispatching | PairStatus::Reviewing) {
            b.status = PairStatus::Error;
            b.last_error = Some(message.into());
            return true;
        }
        return false;
    };
    if b.history.last().is_none_or(|r| r.id != id) {
        b.history.push(PairDispatchRecord {
            id: id.clone(),
            sub_addr: b.sub_addr.clone(),
            worktree: b.active_worktree.clone(),
            status: "dispatching".into(),
            created_ms: b.updated_ms,
            ..Default::default()
        });
    }
    b.active_dispatch_id = Some(id.clone());
    b.finish_incomplete(&id, PairStatus::Error, message, Delivery::SubmittedOrUnknown)
}

/// The lock stays held until success or error has been published. Cancellation and
/// panics also retire the slot, but cannot change a later dispatch or a new binding.
pub(super) struct Attempt {
    core: Arc<Core>,
    main: String,
    id: String,
    settled: bool,
    _lock: tokio::sync::OwnedMutexGuard<()>,
}

impl Attempt {
    pub(super) fn begin(
        core: &Arc<Core>,
        binding: &PairBinding,
        lock: tokio::sync::OwnedMutexGuard<()>,
        mut record: PairDispatchRecord,
        task: Option<(task_record::PairTaskRecord, u64)>,
    ) -> Result<Self, RpcError> {
        let main = binding.main_addr.clone();
        let mut meter = meter::start(core, &main);
        meter.checkout_ms = task.as_ref().map(|(_, ms)| *ms);
        record.meter = Some(meter);
        let id = record.id.clone();
        let mut inner = core.pair.inner.lock().unwrap_or_else(|p| p.into_inner());
        let b = inner
            .state
            .bindings
            .get_mut(&main)
            .filter(|b| b.bound_ms == binding.bound_ms)
            .ok_or_else(|| RpcError::invalid_params("binding changed while starting dispatch"))?;
        let prior = b.clone();
        b.status = PairStatus::Dispatching;
        b.active_dispatch_id = Some(id.clone());
        b.last_error = None;
        b.updated_ms = now_ms();
        b.last_active_ms = b.updated_ms;
        if let Some((task, _)) = task {
            let tid = task.task_id.clone();
            b.tasks.insert(tid.clone(), task);
            task_record::prune_tasks(&mut b.tasks, &tid);
        }
        if !record.by_main {
            b.observe_dispatch(core, record.created_ms);
        }
        b.history.push(record);
        let evicted = b.trim_history();
        let snapshot = b.clone();
        if let Err(e) = save_state(&core.pair.state_path, &inner.state) {
            inner.state.bindings.insert(main, prior);
            return Err(RpcError::internal(format!("cannot persist dispatch before sending: {e}")));
        }
        drop(inner);
        // A new dispatch never inherits the previous worker's stage (turn floor, generation) (N3).
        core.pair.stage_clear(&main);
        let attempt = Self { core: core.clone(), main, id, settled: false, _lock: lock };
        sync_main_labels(core, &attempt.main, Some(&snapshot));
        core.pair.notify_change(core);
        let mut refs = Vec::new();
        for old in evicted {
            collect_record_refs(&old, &mut refs);
        }
        refs.retain(|r| {
            Some(r) != snapshot.review_base_ref.as_ref()
                && !snapshot.history.iter().any(|h| {
                    h.pre_ref.as_ref() == Some(r)
                        || h.post_ref.as_ref() == Some(r)
                        || h.landed.as_ref().and_then(crate::worktree::snapshot::receipt_ref).as_ref() == Some(r)
                })
        });
        spawn_delete_pair_refs(snapshot.cwd, refs);
        Ok(attempt)
    }

    pub(super) fn attach_worker(&self, addr: &str, fresh: bool) -> Result<Vec<String>, RpcError> {
        let mut notices = None;
        let mut bound_ms = 0u64;
        self.core.pair.update_binding_state(&self.core, &self.main, |b| {
            if b.active_dispatch_id.as_deref() == Some(&self.id)
                && let Some(record) = b.history.last_mut().filter(|r| r.id == self.id)
            {
                b.sub_addr = Some(addr.to_owned());
                record.sub_addr = b.sub_addr.clone();
                bound_ms = b.bound_ms;
                notices = Some(std::mem::take(&mut b.pending_rollback_notices));
            }
        });
        let notices = notices.ok_or_else(|| RpcError::invalid_params("dispatch superseded while starting worker"))?;
        // Fresh worker stage for this dispatch+worker: no inherited steer state (N3).
        if let Some(target) = parse_sub_target(addr) {
            self.core.pair.stage_open(&self.main, bound_ms, &self.id, target);
        }
        Ok(if fresh { Vec::new() } else { notices })
    }

    /// Only for a failure known to precede sending the prompt. A transport
    /// error, dropped future or restart can leave actual delivery unknown.
    pub(super) fn fail_before_submission(&mut self, message: &str) {
        self.finish_with_delivery(PairStatus::Error, message, Delivery::NotSubmitted);
    }

    pub(super) fn finish(&mut self, status: PairStatus, message: &str) {
        self.finish_with_delivery(status, message, Delivery::SubmittedOrUnknown);
    }

    fn finish_with_delivery(&mut self, status: PairStatus, message: &str, delivery: Delivery) {
        self.core.pair.update_binding_state(&self.core, &self.main, |b| {
            b.finish_incomplete(&self.id, status, message, delivery);
        });
        self.core.pair.stage_clear(&self.main);
        self.settled = true;
    }

    pub(super) fn complete(&mut self) {
        self.settled = true;
    }

    pub(super) async fn run(
        mut self,
        ctx: DispatchFinalizeCtx,
        start: scope::Start,
        wake_main: bool,
    ) -> Result<PairDispatchResult, RpcError> {
        let result = finalize::finalize_dispatch(ctx, start).await;
        if let Err(err) = &result {
            self.finish(PairStatus::Error, &err.message);
        }
        self.settled = true;
        if wake_main {
            // Still holding the attempt lock. Never restart a dispatch to deliver a notice.
            self.core.pair.wake_for_completion(&self.core, &self.main, &self.id).await;
        }
        result
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        // The worker stage dies with its attempt: a later dispatch on this binding starts clean (N3).
        self.core.pair.stage_clear(&self.main);
        if !self.settled {
            self.finish(PairStatus::Error, "dispatch interrupted before completion");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eviction_preserves_snapshot_receipt_and_current_attempt() {
        let mut b: PairBinding = serde_json::from_value(json!({
            "mainAddr":"a1","cwd":"/repo","spec":{"agent":"mock"},"boundMs":1,"updatedMs":2,
            "activeDispatchId":"current"
        }))
        .unwrap();
        for n in 0..MAX_DISPATCH_HISTORY {
            b.history.push(PairDispatchRecord {
                id: format!("dp_{n}"),
                landed: Some(crate::worktree::LandedRecord {
                    base_commit: "base".into(),
                    landed_commit: "delta".into(),
                    target_branch: "main".into(),
                    worktree_applied: true,
                    auto_revert_safe: true,
                    manual: false,
                    candidate: None,
                }),
                ..Default::default()
            });
        }
        b.history.push(PairDispatchRecord { id: "current".into(), ..Default::default() });
        assert!(b.trim_history().is_empty());
        b.history[1].status = "rolled_back".into();
        assert_eq!(b.trim_history()[0].id, "dp_1");
        assert_eq!(b.history.last().unwrap().id, "current");
    }

    #[test]
    fn startup_refusal_keeps_existing_worker_failures_and_records_no_delivery() {
        let mut b: PairBinding = serde_json::from_value(json!({
            "mainAddr":"a1","cwd":"/repo","spec":{"agent":"mock"},"boundMs":1,"updatedMs":2,
            "activeDispatchId":"current","consecutiveFailures":1
        }))
        .unwrap();
        b.history.push(PairDispatchRecord { id: "current".into(), status: "dispatching".into(), ..Default::default() });
        assert!(b.finish_incomplete("current", PairStatus::Error, "denied", Delivery::NotSubmitted));
        assert!(!b.finish_incomplete("current", PairStatus::Error, "late", Delivery::SubmittedOrUnknown));
        assert_eq!(b.consecutive_failures, 1);
        assert_eq!(b.total_dispatches, 1);
        assert_eq!(b.history[0].receipt_state.as_deref(), Some("not_submitted"));
        assert_eq!(b.history[0].status, "error");
    }

    #[test]
    fn recover_old_sync_and_reset_records_once() {
        for (active, history) in [(Some("dp_1"), false), (None, true), (Some("dp_1"), true)] {
            let mut b: PairBinding = serde_json::from_value(json!({
                "mainAddr":"a1","cwd":"/repo","spec":{"agent":"mock"},"boundMs":1,"updatedMs":2,
                "activeWorktree":"/worker","activeDispatchId":active
            }))
            .unwrap();
            if history {
                b.history.push(PairDispatchRecord {
                    id: "dp_1".into(),
                    status: "dispatching".into(),
                    worktree: b.active_worktree.clone(),
                    ..Default::default()
                });
            }
            assert!(recover_interrupted(&mut b, "restart"));
            assert!(!recover_interrupted(&mut b, "restart"));
            assert_eq!(b.history.len(), 1);
            assert_eq!(b.history[0].status, "error");
            assert_eq!(b.history[0].worktree, b.active_worktree);
            assert_eq!(b.total_dispatches, 1);
            b.active_dispatch_id = Some("dp_2".into());
            assert!(!b.finish_incomplete("dp_1", PairStatus::Error, "late", Delivery::SubmittedOrUnknown));
            assert_eq!(b.active_dispatch_id.as_deref(), Some("dp_2"));
        }
    }
}
