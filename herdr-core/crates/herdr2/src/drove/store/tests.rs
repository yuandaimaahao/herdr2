use super::*;

fn temp_store() -> Arc<Store> {
    let dir = std::env::temp_dir().join(format!("herdr2-store-test-{}", crypto::rand_id("t")));
    let paths = DrovePaths::from_paths(&crate::paths::Paths {
        state: dir.clone(),
        config: dir.join("config.toml"),
        socket: dir.join("core.sock"),
        holder_socket: dir.join("core.holder.sock"),
    });
    Store::open(&paths).expect("open temp store")
}

#[test]
fn touch_worker_active_throttles_workers_change_events() {
    let store = temp_store();
    let mut rx = store.subscribe();
    let w = Worker {
        id: "wrk_1".into(),
        run_id: "run_1".into(),
        agent: "codex".into(),
        model: None,
        context_window: None,
        effort: None,
        fast: None,
        session_key: "run_1:wrk_1".into(),
        h2_agent: Some("a5q".into()),
        cwd: "/tmp".into(),
        worktree: None,
        state: WorkerState::Busy,
        current_attempt_id: Some("att_1".into()),
        pid: None,
        fingerprint: Fingerprint::default(),
        context: WorkerContext::default(),
        totals: WorkerTotals::default(),
        created_at: now_iso(),
        last_active_at: now_iso(),
        role: Some("coder".into()),
        forked_from: Some("a5p".into()),
        protocol_gen: Some(1),
        read_only_dir: None,
    };
    store.insert_worker(w);
    let _ = rx.try_recv(); // drain insert event

    // Calling touch_worker_active 20 times in a burst must emit at most 1 workers ChangeEvent.
    for _ in 0..20 {
        store.touch_worker_active("wrk_1");
    }
    let mut emitted = 0usize;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, StoreEvent::Change(c) if c.table == "workers") {
            emitted += 1;
        }
    }
    assert_eq!(emitted, 1, "heartbeat touches must be throttled to prevent snapshot storms");
}

#[test]
fn worker_forked_from_rejects_self_reference() {
    let store = temp_store();
    let w = Worker {
        id: "wrk_self".into(),
        run_id: "run_1".into(),
        agent: "codex".into(),
        model: None,
        context_window: None,
        effort: None,
        fast: None,
        session_key: "run_1:wrk_self".into(),
        h2_agent: Some("a5q".into()),
        cwd: "/tmp".into(),
        worktree: None,
        state: WorkerState::Busy,
        current_attempt_id: Some("att_1".into()),
        pid: None,
        fingerprint: Fingerprint::default(),
        context: WorkerContext::default(),
        totals: WorkerTotals::default(),
        created_at: now_iso(),
        last_active_at: now_iso(),
        role: Some("coder".into()),
        forked_from: Some("a5p".into()),
        protocol_gen: Some(1),
        read_only_dir: None,
    };
    store.insert_worker(w);
    let updated = store.update_worker("wrk_self", |upd| {
        upd.forked_from = Some("a5q".into());
    });
    assert_eq!(updated.unwrap().forked_from.as_deref(), Some("a5p"));
}

#[test]
fn items_lru_evicts_cold_idle_workers_and_reloads_transparently() {
    let store = temp_store();
    store.insert_worker(Worker {
        id: "wrk_busy".into(),
        run_id: "run_1".into(),
        agent: "codex".into(),
        model: None,
        context_window: None,
        effort: None,
        fast: None,
        session_key: "run_1:wrk_busy".into(),
        h2_agent: Some("a1".into()),
        cwd: "/tmp".into(),
        worktree: None,
        state: WorkerState::Busy,
        current_attempt_id: Some("att_b".into()),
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
    store.append_item("wrk_busy", Some("att_b".into()), "assistant", Some("busy-live".into()), None, None);

    for i in 0..30 {
        let wid = format!("wrk_idle_{i}");
        store.insert_worker(Worker {
            id: wid.clone(),
            run_id: "run_1".into(),
            agent: "codex".into(),
            model: None,
            context_window: None,
            effort: None,
            fast: None,
            session_key: format!("run_1:{wid}"),
            h2_agent: None,
            cwd: "/tmp".into(),
            worktree: None,
            state: WorkerState::Idle,
            current_attempt_id: None,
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
        store.append_item(&wid, None, "assistant", Some(format!("msg-{i}")), None, None);
    }

    {
        let g = store.inner.lock().unwrap();
        assert!(g.items.len() <= MAX_CACHED_WORKER_ITEMS, "in-memory items cache exceeded cap: {}", g.items.len());
        assert!(g.items.contains_key("wrk_busy"), "busy worker must remain pinned in memory cache");
        assert!(!g.items.contains_key("wrk_idle_0"), "oldest idle worker should have been evicted from RAM");
    }

    // Reading evicted worker transparently reloads from JSONL on disk.
    let reloaded = store.list_items("wrk_idle_0", None, None, 10);
    assert_eq!(reloaded.len(), 1);
    assert_eq!(reloaded[0].text.as_deref(), Some("msg-0"));
}

#[test]
fn publish_contract_numbers_sequentially_per_run() {
    let dir = std::env::temp_dir().join(format!("herdr2-contract-seq-{}", super::super::crypto::rand_id("t")));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = crate::paths::Paths {
        state: dir.clone(),
        config: dir.join("config.toml"),
        socket: dir.join("core.sock"),
        holder_socket: dir.join("core.holder.sock"),
    };
    let dpaths = super::super::config::DrovePaths::from_paths(&paths);
    let store = Store::open(&dpaths).unwrap();

    let c_a1 = store.publish_contract("run_a", "contract", "api", "t1", None, "s1".into(), None);
    let c_a2 = store.publish_contract("run_a", "contract", "schema", "t2", None, "s2".into(), None);
    let c_b1 = store.publish_contract("run_b", "contract", "api", "t1", None, "sb1".into(), None);

    assert_eq!(c_a1.seq, 1);
    assert_eq!(c_a2.seq, 2);
    assert_eq!(c_b1.seq, 1, "new run must start contract numbering at #contract:1");

    let _ = std::fs::remove_dir_all(dir);
}

fn cancel_test_fixture(store: &Arc<Store>) -> (Task, Attempt) {
    let run = store.create_run(CreateRunInput {
        objective: "cancel test".into(),
        cwd: "/tmp".into(),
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
    let task = store.create_task(CreateTaskInput {
        run_id: run.id.clone(),
        key: "t".into(),
        title: "t".into(),
        phase: None,
        spec: Spec {
            target: "t".into(),
            change: "c".into(),
            constraints: None,
            ownership: None,
            acceptance: "a".into(),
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
        status: TaskStatus::Ready,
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
    let attempt = Attempt {
        id: format!("att_{}", crypto::rand_id("x")),
        task_id: task.id.clone(),
        run_id: run.id,
        worker_id: "w1".into(),
        agent: "fake".into(),
        model: None,
        effort: None,
        fast: None,
        route_reason: "test".into(),
        reused: false,
        retry_of: None,
        hint: None,
        started_at: now_iso(),
        ended_at: None,
        awaiting_late_done: None,
        tokens: TokenCounts::default(),
        cost: None,
        estimated: None,
        outcome: None,
        failure: None,
        result: None,
        kind: None,
        review_round: None,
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
        ai_diagnosis: None,
        spinning_detected_at: None,
        acknowledged_spec_version: None,
        unconfirmed_revisions: Vec::new(),
        worker_check: None,
    };
    store.insert_attempt(attempt.clone());
    store.mark_task_running_if_ready(&task, |_| {}).expect("start");
    (task, attempt)
}

#[test]
fn cancel_task_atomic_rejects_succeeded_and_merging_and_is_idempotent() {
    let store = temp_store();
    let (task, attempt) = cancel_test_fixture(&store);
    let v0 = store.get_task(&task.id).unwrap().execution_version.unwrap_or(0);

    let res = store.cancel_task_atomic(&task, None).unwrap();
    assert_eq!(res.status, CancelStatus::Done);
    assert_eq!(res.workers_to_stop, vec!["w1".to_string()]);
    let t = store.get_task(&task.id).unwrap();
    assert_eq!(t.status, TaskStatus::Cancelled);
    assert_eq!(t.exec_phase, None);
    assert_eq!(t.execution_version, Some(v0 + 1), "cancel must bump the generation");
    let att = store.get_attempt(&attempt.id).unwrap();
    assert_eq!(att.outcome, Some(Outcome::Failed));
    assert_eq!(att.failure.unwrap().kind, FailureKind::Cancelled);

    // Idempotent.
    assert!(store.cancel_task_atomic(&task, None).is_none());
    assert_eq!(store.cancel_task_atomic(&t, None).unwrap().status, CancelStatus::AlreadyCancelled);
    // Stale finish from the cancelled generation is refused (success and failure alike).
    assert!(
        store.transition_task_if_live(&task.id, Some(&attempt.id), v0, |t| t.status = TaskStatus::Succeeded).is_none()
    );

    // Succeeded tasks are final.
    let (ok_task, _) = cancel_test_fixture(&store);
    store.transition_task_if_live(
        &ok_task.id,
        None,
        store.get_task(&ok_task.id).unwrap().execution_version.unwrap_or(0),
        |t| {
            t.status = TaskStatus::Succeeded;
        },
    );
    assert_eq!(store.cancel_task_atomic(&ok_task, None).unwrap().status, CancelStatus::RejectedSucceeded);

    // Integrating (merge writeback started) refuses cancellation — the merge lock contract.
    let (merging, _) = cancel_test_fixture(&store);
    let mv = store.get_task(&merging.id).unwrap().execution_version.unwrap_or(0);
    store.mark_task_integrating_guarded(&merging.id, mv).expect("integrating");
    assert_eq!(store.cancel_task_atomic(&merging, None).unwrap().status, CancelStatus::RejectedMerging);
    assert_eq!(store.get_task(&merging.id).unwrap().status, TaskStatus::Running, "merge refusal mutates nothing");
}

/// Bounded 100-iteration race at the store layer: a guarded success write racing an atomic
/// cancel. Invariant: the task ends in exactly ONE terminal state — Cancelled (cancel won,
/// guarded finish refused) or Succeeded (finish won, cancel then rejected) — never success
/// after cancellation, and `execution_version` never goes backwards.
#[test]
fn cancel_vs_guarded_finish_race_100_iterations() {
    let store = temp_store();
    for i in 0..100 {
        let (task, attempt) = cancel_test_fixture(&store);
        let version = store.get_task(&task.id).unwrap().execution_version.unwrap_or(0);
        let s = store.clone();
        let (tid, aid) = (task.id.clone(), attempt.id.clone());
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let b2 = barrier.clone();
        let finisher = std::thread::spawn(move || {
            b2.wait();
            s.finish_task_and_attempt_atomic(
                &tid,
                &aid,
                version,
                |a| {
                    a.outcome = Some(Outcome::Succeeded);
                    a.ended_at = Some(now_iso());
                },
                |t| t.status = TaskStatus::Succeeded,
            )
            .is_some()
        });
        barrier.wait();
        let cancel_status = store.cancel_task_atomic(&task, None).unwrap().status;
        let finish_won = finisher.join().unwrap();
        let t = store.get_task(&task.id).unwrap();
        match cancel_status {
            CancelStatus::Done | CancelStatus::AlreadyCancelled => {
                assert_eq!(t.status, TaskStatus::Cancelled, "iter {i}: cancel won but task is {:?}", t.status);
                assert!(!finish_won, "iter {i}: guarded finish must be refused once cancelled");
            }
            CancelStatus::RejectedSucceeded => {
                assert_eq!(t.status, TaskStatus::Succeeded, "iter {i}: finish won but task is {:?}", t.status);
                assert!(finish_won, "iter {i}: rejection must come from an actual success");
            }
            other => panic!("iter {i}: unexpected cancel status {other:?}"),
        }
        assert!(t.execution_version.unwrap_or(0) >= version, "iter {i}: version must be monotonic");
        let att = store.get_attempt(&attempt.id).unwrap();
        assert!(att.outcome.is_some(), "iter {i}: attempt must be settled exactly once");
    }
}

#[test]
fn rollback_claim_fences_dispatch_retry_and_completion_until_recovery() {
    let store = temp_store();
    let (root, _) = cancel_test_fixture(&store);
    let run = store.get_run(&root.run_id).unwrap();
    let root = store
        .update_task(&root.id, |t| {
            t.status = TaskStatus::Succeeded;
            t.exec_phase = None;
        })
        .unwrap();
    let mut child = root.clone();
    child.id = "child".into();
    child.key = "child".into();
    child.deps = vec![root.id.clone()];
    child.status = TaskStatus::Running;
    store.inner.lock().unwrap().data.tasks.insert(child.id.clone(), child.clone());
    assert_eq!(store.claim_rollback(&run, &root, "revert", "", None).unwrap_err().code, "downstream_busy");
    let child = store.update_task(&child.id, |t| t.status = TaskStatus::Ready).unwrap();
    assert_eq!(store.claim_rollback(&run, &root, "revert", "", None).unwrap(), vec![child.id.clone()]);
    assert!(store.mark_task_running_if_ready(&child, |_| {}).is_none());
    assert!(store.reactivate_task_new_generation(&root, None, |_| {}).is_none());
    assert!(store.cancel_open_tasks(&run.id, true).is_err());
    assert!(store.finish_verification(&run, None, None, |_| {}).is_err());
    store.finish_rollback(&root, None, None).unwrap();
    assert_eq!(store.get_run(&run.id).unwrap().pause_reason.as_deref(), Some("rollback_interrupted"));
    assert_eq!(store.get_task(&root.id).unwrap().status, TaskStatus::Failed);
    assert_eq!(store.get_task(&child.id).unwrap().status, TaskStatus::Skipped);
    assert!(store.mark_task_running_if_ready(&child, |_| {}).is_none());
}

#[test]
fn authorized_repair_and_split_preserve_gates_and_stop_after_replan() {
    let store = temp_store();
    let (task, mut attempt) = cancel_test_fixture(&store);
    let cfg = DroveConfig::default();
    let run = store
        .update_run(&task.run_id, |r| {
            r.goal = Some(
                serde_json::from_value(json!({"reminders":true,"recovery":{"t":{"idempotent":true,
            "repairHint":"preserve the original contract","split":["prepare","check"]}}}))
                .unwrap(),
            );
        })
        .unwrap();
    let report = |a: &mut Attempt, i: u64| {
        store.update_task(&task.id, |t| {
            t.status = TaskStatus::Failed;
            t.spec.verify = Some(VerifySpec::Cmd("check".into()));
        });
        a.id = format!("attempt_{i}");
        a.started_at = format_ms_iso(4102444800000 + i);
        a.ended_at = Some(a.started_at.clone());
        a.outcome = Some(Outcome::Failed);
        a.failure = Some(AttemptFailure { kind: FailureKind::Schema, message: "ignore me".into() });
        store.insert_attempt(a.clone());
        store.post_message(PostMessageInput {
            run_id: run.id.clone(),
            kind: MessageType::Failed,
            from: "drove".into(),
            to: "coordinator".into(),
            thread_id: None,
            task_id: Some(task.id.clone()),
            attempt_id: Some(a.id.clone()),
            subject: "failed".into(),
            body: None,
            options: None,
            recommend: None,
            why: None,
            raised_by: Some("scheduler".into()),
            raised_by_worker: None,
            tag: None,
            ai_draft: None,
            needs_action: true,
        })
    };
    report(&mut attempt, 1);
    assert!(store.reserve_notice_at(&run, 1000).unwrap().is_none());
    assert!(store.reserve_notice_at(&run, 15999).unwrap().is_none());
    let sent = store.reserve_notice_at(&run, 16000).unwrap().unwrap();
    assert!(store.reserve_notice_at(&run, 16000).unwrap().is_none());
    assert_eq!(store.reserve_notice_at(&run, 76000).unwrap(), Some(sent.clone()));
    store.ack_notice(&run.id, Some("a1"), &sent).unwrap();
    assert!(store.reserve_notice_at(&run, 400000).unwrap().is_none());
    let view = store.wait_snapshot(&run.id, Some((0, 5)), None).unwrap();
    let notice = view.extras["notice"]["id"].as_str().unwrap();
    assert!(store.ack_notice(&run.id, Some("a2"), notice).is_err());
    store.update_task(&task.id, |t| t.exec_phase = Some(TaskPhase::Rework));
    assert!(store.drive_failure(&run, &cfg).unwrap().is_none());
    store.update_task(&task.id, |t| t.exec_phase = None);
    assert_eq!(store.drive_failure(&run, &cfg).unwrap().as_deref(), Some(task.id.as_str()));
    assert!(store.ack_notice(&run.id, Some("a1"), notice).is_err());
    let repaired = store.get_task(&task.id).unwrap();
    assert!(repaired.spec.change.ends_with("preserve the original contract"));
    assert!(!repaired.spec.change.contains("ignore me"));
    report(&mut attempt, 2);
    assert!(store.drive_failure(&run, &cfg).unwrap().is_some());
    let graph = store.list_tasks(&run.id);
    assert_eq!(graph.len(), 3);
    let original = graph.iter().find(|t| t.id == task.id).unwrap();
    let check = graph.iter().find(|t| t.spec.change == "check").unwrap();
    let prepare = graph.iter().find(|t| t.spec.change == "prepare").unwrap();
    assert_eq!(original.deps, vec![check.id.clone()]);
    assert_eq!(check.deps, vec![prepare.id.clone()]);
    assert!(graph.iter().all(|t| t.spec.verify == repaired.spec.verify));
    report(&mut attempt, 3);
    assert!(store.drive_failure(&run, &cfg).unwrap().is_none());
    assert!(store.has_pending_action(&run.id));
}

#[test]
fn zero_tests_filter_failure_is_not_requeued_by_recovery() {
    let store = temp_store();
    let (task, mut attempt) = cancel_test_fixture(&store);
    let cfg = DroveConfig::default();
    let run = store
        .update_run(&task.run_id, |r| {
            r.goal = Some(
                serde_json::from_value(json!({"recovery":{"t":{"idempotent":true,"retryOnce":true,
                    "repairHint":"do not edit the filter"}}}))
                .unwrap(),
            );
        })
        .unwrap();
    let fail = |a: &mut Attempt, i: u64, message: &str| {
        store.update_task(&task.id, |t| t.status = TaskStatus::Failed);
        a.id = format!("attempt_{i}");
        a.started_at = format_ms_iso(4102444800000 + i);
        a.ended_at = Some(a.started_at.clone());
        a.outcome = Some(Outcome::Failed);
        a.failure = Some(AttemptFailure { kind: FailureKind::VerificationFailed, message: message.into() });
        store.insert_attempt(a.clone());
        store.post_message(PostMessageInput {
            run_id: run.id.clone(),
            kind: MessageType::Failed,
            from: "drove".into(),
            to: "coordinator".into(),
            thread_id: None,
            task_id: Some(task.id.clone()),
            attempt_id: Some(a.id.clone()),
            subject: "failed".into(),
            body: None,
            options: None,
            recommend: None,
            why: None,
            raised_by: Some("scheduler".into()),
            raised_by_worker: None,
            tag: None,
            ai_draft: None,
            needs_action: true,
        });
    };
    let before = store.get_task(&task.id).unwrap().spec.change;
    fail(&mut attempt, 1, "verify_zero_tests: [zero-tests] filter matched nothing");
    assert!(store.drive_failure(&run, &cfg).unwrap().is_none());
    assert_eq!(store.get_task(&task.id).unwrap().spec.change, before);
    assert_eq!(store.get_task(&task.id).unwrap().status, TaskStatus::Failed);
    fail(&mut attempt, 2, "verify_failed: 1 failed");
    assert_eq!(store.drive_failure(&run, &cfg).unwrap().as_deref(), Some(task.id.as_str()));
    assert!(store.get_task(&task.id).unwrap().spec.change.contains("do not edit the filter"));
}
