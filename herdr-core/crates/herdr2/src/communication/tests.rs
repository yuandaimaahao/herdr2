use super::*;
use serde_json::{Value, json};

fn paths(dir: &std::path::Path) -> Paths {
    Paths {
        socket: dir.join("core.sock"),
        holder_socket: dir.join("holder.sock"),
        state: dir.to_path_buf(),
        config: dir.join("config.toml"),
    }
}

fn runtime() -> (Arc<CommunicationRuntime>, std::path::PathBuf) {
    let dir = crate::test_tmp().join(format!("h2-communication-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&dir).unwrap();
    (CommunicationRuntime::open(&paths(&dir)).unwrap(), dir)
}

fn send_params(session: &str, recipient: &str, key: &str, body: Value) -> MessageSendParams {
    MessageSendParams {
        session_id: session.into(),
        sender: session.into(),
        recipient: recipient.into(),
        kind: "message.send".into(),
        task_id: None,
        task_version: None,
        turn_id: Some("turn-1".into()),
        reply_to: None,
        idempotency_key: Some(key.into()),
        body,
        artifact_refs: Vec::new(),
        expires_at: None,
        allow_queue: false,
    }
}

#[test]
fn send_is_durable_and_idempotent() {
    let (runtime, dir) = runtime();
    let params = send_params("t1", "t2", "same", json!({"text":"hello"}));
    let first = runtime.send(params.clone()).unwrap();
    let second = runtime.send(params).unwrap();
    assert!(!first.duplicate);
    assert!(second.duplicate);
    assert_eq!(first.message.message_id, second.message.message_id);
    let read = runtime
        .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert_eq!(read.events.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2]);
    let reopened = CommunicationRuntime::open(&paths(&dir)).unwrap();
    assert_eq!(
        reopened
            .read(MessageReadParams { session_id: "t1".into(), after: Some(1), message_id: None, limit: None })
            .unwrap()
            .events
            .len(),
        1
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn task_updates_require_the_current_version() {
    let (runtime, dir) = runtime();
    let (task, _) = runtime
        .dispatch(TaskDispatchParams {
            session_id: "t1".into(),
            owner: "t1".into(),
            worker: "t2".into(),
            objective: "run tests".into(),
            acceptance: vec!["green".into()],
            constraints: Vec::new(),
            files: Vec::new(),
            verify: vec!["cargo test".into()],
            task_id: None,
            idempotency_key: None,
            allow_queue: false,
        })
        .unwrap();
    let updated = runtime
        .update_task(TaskUpdateParams {
            session_id: "t1".into(),
            task_id: task.task_id.clone(),
            task_version: 0,
            actor: "t2".into(),
            status: "progress".into(),
            payload: json!({"done":1}),
            idempotency_key: None,
        })
        .unwrap();
    assert_eq!(updated.status, "progress");
    let error = runtime
        .update_task(TaskUpdateParams {
            session_id: "t1".into(),
            task_id: task.task_id,
            task_version: 1,
            actor: "t2".into(),
            status: "completed".into(),
            payload: Value::Null,
            idempotency_key: None,
        })
        .unwrap_err();
    assert_eq!(error.kind, "stale_version");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn receipts_steering_and_artifacts_are_idempotent_and_bounded() {
    let (runtime, dir) = runtime();
    let sent = runtime.send(send_params("t1", "t2", "question-1", json!({"text":"need a decision"}))).unwrap();
    let receipt = runtime.acknowledge("t1", &sent.message.message_id, "delivered", "t2").unwrap();
    assert!(!receipt.duplicate);
    assert!(runtime.acknowledge("t1", &sent.message.message_id, "delivered", "t2").unwrap().duplicate);

    let (task, _) = runtime
        .dispatch(TaskDispatchParams {
            session_id: "t1".into(),
            owner: "t1".into(),
            worker: "t2".into(),
            objective: "initial objective".into(),
            acceptance: Vec::new(),
            constraints: Vec::new(),
            files: Vec::new(),
            verify: Vec::new(),
            task_id: Some("task-1".into()),
            idempotency_key: None,
            allow_queue: false,
        })
        .unwrap();
    let steered = runtime
        .steer_task(TaskSteerParams {
            session_id: "t1".into(),
            task_id: task.task_id.clone(),
            task_version: 0,
            actor: "t1".into(),
            objective: Some("corrected objective".into()),
            acceptance: Vec::new(),
            constraints: Vec::new(),
            files: Vec::new(),
            verify: Vec::new(),
            idempotency_key: Some("steer-1".into()),
        })
        .unwrap();
    assert_eq!(steered.task_version, 1);
    assert_eq!(
        runtime
            .steer_task(TaskSteerParams {
                session_id: "t1".into(),
                task_id: task.task_id,
                task_version: 0,
                actor: "t1".into(),
                objective: Some("different".into()),
                acceptance: Vec::new(),
                constraints: Vec::new(),
                files: Vec::new(),
                verify: Vec::new(),
                idempotency_key: Some("steer-1".into()),
            })
            .unwrap()
            .task_version,
        1
    );

    let artifact = runtime
        .artifact_create(ArtifactCreateParams {
            artifact_id: Some("artifact-1".into()),
            owner: "t1".into(),
            kind: "diff".into(),
            path_or_ref: "patch.diff".into(),
            content: Some("+ok\n".into()),
            sha256: None,
            expires_at: None,
        })
        .unwrap();
    assert_eq!(artifact.size, 4);
    assert!(artifact.sha256.is_some());
    assert_eq!(runtime.artifact_read(ArtifactReadParams { artifact_id: artifact.artifact_id }).unwrap().size, 4);
    assert!(runtime.snapshot().sessions.iter().any(|session| session.session_id == "t1"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn large_body_is_externalized_to_an_artifact_reference() {
    let (runtime, dir) = runtime();
    let large = "x".repeat(MAX_INLINE_BODY_BYTES + 1024);
    let result = runtime.send(send_params("t1", "t2", "big-1", json!({"text": large}))).unwrap();
    let artifact_id = result.message.body["artifact_id"].as_str().expect("artifact reference").to_string();
    assert!(result.message.artifact_refs.contains(&artifact_id));
    assert!(result.message.body["read_hint"].as_str().unwrap().contains(&artifact_id));
    let artifact = runtime.artifact_read(ArtifactReadParams { artifact_id }).unwrap();
    assert_eq!(artifact.kind, "message.body");
    assert_eq!(artifact.size as usize, serde_json::to_vec(&json!({"text": large})).unwrap().len());
    assert!(artifact.sha256.as_deref().is_some_and(|s| s.len() == 64));
    assert_eq!(result.message.body["sha256"], json!(artifact.sha256));
    let events = runtime
        .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert!(events.events.iter().any(|e| e.kind == "artifact.created"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn inbox_preserves_order_and_dequeues_on_delivery() {
    let (runtime, dir) = runtime();
    let first = runtime.send(send_params("t1", "t2", "k1", json!({"text":"first"}))).unwrap();
    let second = runtime.send(send_params("t1", "t2", "k2", json!({"text":"second"}))).unwrap();
    let queued = runtime.inbox_messages("t2");
    assert_eq!(
        queued.iter().map(|m| m.message_id.clone()).collect::<Vec<_>>(),
        vec![first.message.message_id.clone(), second.message.message_id.clone()]
    );
    runtime.mark_delivery(&first.message.message_id, "core", 1, true).unwrap();
    let queued = runtime.inbox_messages("t2");
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].message_id, second.message.message_id);
    assert_eq!(runtime.message_result(&first.message.message_id).unwrap().status, "started");
    let started = runtime
        .read(MessageReadParams {
            session_id: "t1".into(),
            after: Some(2),
            message_id: Some(first.message.message_id),
            limit: None,
        })
        .unwrap();
    let kinds: Vec<_> = started.events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, vec!["message.delivered", "turn.started"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancel_commands_are_idempotent_and_phase_aware() {
    let (runtime, dir) = runtime();
    let sent = runtime.send(send_params("t1", "t2", "cancel-1", json!({"text":"stop"}))).unwrap();
    let id = sent.message.message_id;
    let (command, duplicate) = runtime.prepare_command("cancel", "t1", &id, "cli").unwrap();
    assert!(!duplicate);
    assert_eq!(command.phase, "not_delivered");
    let result =
        runtime.finish_command(&command.command_id, "cancelled", "cancelled", "message.cancelled", json!({})).unwrap();
    assert_eq!(result.command_id.as_deref(), Some(command.command_id.as_str()));
    assert_eq!(result.status, "cancelled");
    let (again, duplicate) = runtime.prepare_command("cancel", "t1", &id, "cli").unwrap();
    assert!(duplicate);
    assert_eq!(again.command_id, command.command_id);
    assert!(runtime.inbox_messages("t2").is_empty());

    let delivered = runtime.send(send_params("t1", "t2", "cancel-2", json!({"text":"later"}))).unwrap();
    runtime.acknowledge("t1", &delivered.message.message_id, "delivered", "t2").unwrap();
    let (command, _) = runtime.prepare_command("cancel", "t1", &delivered.message.message_id, "cli").unwrap();
    assert_eq!(command.phase, "delivered_not_started");

    let started = runtime.send(send_params("t1", "t2", "cancel-3", json!({"text":"running"}))).unwrap();
    runtime.mark_delivery(&started.message.message_id, "core", 3, true).unwrap();
    let (command, _) = runtime.prepare_command("cancel", "t1", &started.message.message_id, "cli").unwrap();
    assert_eq!(command.phase, "started");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unknown_receipt_and_turn_freeze_are_recorded() {
    let (runtime, dir) = runtime();
    let sent = runtime.send(send_params("t1", "t2", "int-1", json!({"text":"work"}))).unwrap();
    runtime.mark_delivery(&sent.message.message_id, "core", 1, true).unwrap();
    let (command, _) = runtime.prepare_command("interrupt", "t1", &sent.message.message_id, "cli").unwrap();
    let next_turn = runtime.allocate_next_turn("t2");
    assert_eq!(next_turn, "turn-2");
    let result = runtime
        .finish_command(
            &command.command_id,
            "unknown",
            "unknown",
            "message.unknown",
            json!({"frozen_turn_id":"turn-1","next_turn_id":next_turn,"confirmed":false}),
        )
        .unwrap();
    assert_eq!(result.status, "unknown");
    assert_eq!(result.outcome.as_deref(), Some("unknown"));
    assert_eq!(result.events.last().unwrap().payload["next_turn_id"], "turn-2");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recovery_scan_requeues_queued_and_marks_delivered_recovery_required() {
    let (runtime, dir) = runtime();
    let queued = runtime.send(send_params("t1", "t2", "rec-queued", json!({"text":"wait"}))).unwrap();
    let delivered = runtime.send(send_params("t1", "t2", "rec-delivered", json!({"text":"maybe"}))).unwrap();
    runtime.acknowledge("t1", &delivered.message.message_id, "delivered", "t2").unwrap();
    let started = runtime.send(send_params("t1", "t2", "rec-started", json!({"text":"doing"}))).unwrap();
    runtime.mark_delivery(&started.message.message_id, "core", 1, true).unwrap();
    let (task, _) = runtime
        .dispatch(TaskDispatchParams {
            session_id: "t1".into(),
            owner: "t1".into(),
            worker: "t2".into(),
            objective: "finish".into(),
            acceptance: Vec::new(),
            constraints: Vec::new(),
            files: Vec::new(),
            verify: Vec::new(),
            task_id: Some("task-rec".into()),
            idempotency_key: None,
            allow_queue: false,
        })
        .unwrap();
    drop(runtime);
    let reopened = CommunicationRuntime::open(&paths(&dir)).unwrap();
    let report = reopened.recovery_scan().unwrap();
    assert!(report.requeued.contains(&queued.message.message_id));
    assert!(report.recovery_required.contains(&delivered.message.message_id));
    assert!(report.recovery_required.contains(&started.message.message_id));
    assert!(report.tasks.contains(&task.task_id));
    assert_eq!(reopened.message_result(&delivered.message.message_id).unwrap().status, "recovery_required");
    assert_eq!(reopened.message_result(&started.message.message_id).unwrap().status, "recovery_required");
    assert_eq!(reopened.inbox_messages("t2").len(), 2);
    let events = reopened
        .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert!(events.events.iter().any(|e| e.kind == "message.recovery_required"));
    assert!(events.events.iter().any(|e| e.kind == "task.recovery_required"));

    // Explicit recovery: requeue one, confirm another, discard a third.
    let requeued = reopened.acknowledge("t1", &delivered.message.message_id, "requeued", "cli").unwrap();
    assert_eq!(requeued.status, "queued");
    assert!(reopened.inbox_messages("t2").iter().any(|m| m.message_id == delivered.message.message_id));
    let confirmed = reopened.acknowledge("t1", &started.message.message_id, "recovered", "cli").unwrap();
    assert_eq!(confirmed.status, "completed");
    assert!(
        reopened
            .read(MessageReadParams {
                session_id: "t1".into(),
                after: None,
                message_id: Some(started.message.message_id),
                limit: None
            })
            .unwrap()
            .events
            .iter()
            .any(|e| e.kind == "message.recovered")
    );
    let t2 = reopened
        .read(MessageReadParams { session_id: "t2".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert!(t2.events.iter().any(|e| e.kind == "message.recovery_required"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn default_idempotency_keys_are_unique_and_explicit_keys_deduplicate() {
    let (runtime, dir) = runtime();
    let mut first_params = send_params("t1", "t2", "", json!({"text":"msg 1"}));
    first_params.idempotency_key = None;
    let mut second_params = send_params("t1", "t2", "", json!({"text":"msg 2"}));
    second_params.idempotency_key = None;
    let first = runtime.send(first_params).unwrap();
    let second = runtime.send(second_params).unwrap();
    assert!(!first.duplicate);
    assert!(!second.duplicate);
    assert_ne!(first.message.message_id, second.message.message_id);
    assert_ne!(first.message.idempotency_key, second.message.idempotency_key);
    assert!(first.message.idempotency_key.starts_with("idem_"), "{}", first.message.idempotency_key);
    assert!(second.message.idempotency_key.starts_with("idem_"), "{}", second.message.idempotency_key);

    let explicit = send_params("t1", "t2", "retry-key", json!({"text":"explicit"}));
    let original = runtime.send(explicit.clone()).unwrap();
    let retry = runtime.send(explicit).unwrap();
    assert!(!original.duplicate);
    assert!(retry.duplicate);
    assert_eq!(original.message.message_id, retry.message.message_id);
    assert_eq!(original.message.idempotency_key, "retry-key");

    let mut blank_params = send_params("t1", "t2", "", json!({"text":"blank one"}));
    blank_params.idempotency_key = Some("   ".into());
    let blank = runtime.send(blank_params).unwrap();
    let mut other_blank = send_params("t1", "t2", "", json!({"text":"blank two"}));
    other_blank.idempotency_key = Some("".into());
    let other = runtime.send(other_blank).unwrap();
    assert!(!blank.duplicate);
    assert!(!other.duplicate);
    assert_ne!(blank.message.idempotency_key, other.message.idempotency_key);
    assert_ne!(blank.message.message_id, other.message.message_id);

    let dispatch = TaskDispatchParams {
        session_id: "t1".into(),
        owner: "t1".into(),
        worker: "t2".into(),
        objective: "dispatch fallback".into(),
        acceptance: Vec::new(),
        constraints: Vec::new(),
        files: Vec::new(),
        verify: Vec::new(),
        task_id: Some("task-fallback".into()),
        idempotency_key: None,
        allow_queue: true,
    };
    let (_, first_dispatch) = runtime.dispatch(dispatch.clone()).unwrap();
    assert!(!first_dispatch.duplicate);
    assert!(first_dispatch.message.idempotency_key.starts_with("idem_"));
    let (_, second_dispatch) = runtime.dispatch(dispatch.clone()).unwrap();
    assert!(!second_dispatch.duplicate);
    assert_eq!(second_dispatch.message.idempotency_key, "dispatch:task-fallback:v0");
    let (_, retried_dispatch) = runtime.dispatch(dispatch).unwrap();
    assert!(retried_dispatch.duplicate);
    assert_eq!(second_dispatch.message.message_id, retried_dispatch.message.message_id);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn message_and_task_events_mirror_to_counterparty_sessions() {
    let (runtime, dir) = runtime();
    let sent = runtime.send(send_params("t1", "t2", "mirror-1", json!({"text":"hello"}))).unwrap();
    let id = sent.message.message_id.clone();
    assert!(sent.events.iter().all(|event| event.session_id == "t1"));
    let t2 = runtime
        .read(MessageReadParams { session_id: "t2".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert_eq!(t2.events.iter().map(|event| event.kind.as_str()).collect::<Vec<_>>(), vec!["message.queued"]);
    assert_eq!(t2.events[0].seq, 1);
    assert_eq!(t2.events[0].message_id.as_deref(), Some(id.as_str()));

    let delivery = runtime.mark_delivery(&id, "core", 1, true).unwrap();
    assert!(delivery.events.iter().all(|event| event.session_id == "t1"));
    let t2 = runtime
        .read(MessageReadParams { session_id: "t2".into(), after: Some(1), message_id: None, limit: None })
        .unwrap();
    assert_eq!(
        t2.events.iter().map(|event| event.kind.as_str()).collect::<Vec<_>>(),
        vec!["message.delivered", "turn.started"]
    );
    assert_eq!(t2.events.iter().map(|event| event.seq).collect::<Vec<_>>(), vec![2, 3]);

    let completed = runtime.acknowledge("t1", &id, "completed", "t2").unwrap();
    assert!(completed.events.iter().all(|event| event.session_id == "t1"));
    let t2 = runtime
        .read(MessageReadParams { session_id: "t2".into(), after: Some(3), message_id: None, limit: None })
        .unwrap();
    assert_eq!(t2.events.last().unwrap().kind, "message.completed");
    assert_eq!(t2.events.last().unwrap().seq, 4);

    let (task, _) = runtime
        .dispatch(TaskDispatchParams {
            session_id: "t1".into(),
            owner: "t1".into(),
            worker: "t2".into(),
            objective: "mirror task".into(),
            acceptance: Vec::new(),
            constraints: Vec::new(),
            files: Vec::new(),
            verify: Vec::new(),
            task_id: Some("task-mirror".into()),
            idempotency_key: Some("dispatch-mirror".into()),
            allow_queue: true,
        })
        .unwrap();
    runtime
        .update_task(TaskUpdateParams {
            session_id: "t1".into(),
            task_id: task.task_id.clone(),
            task_version: 0,
            actor: "t2".into(),
            status: "progress".into(),
            payload: json!({"done": 1}),
            idempotency_key: None,
        })
        .unwrap();
    let t2 = runtime
        .read(MessageReadParams { session_id: "t2".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert!(
        t2.events.iter().any(|event| event.kind == "task.progress" && event.task_id.as_deref() == Some("task-mirror"))
    );

    runtime
        .update_task(TaskUpdateParams {
            session_id: "t2".into(),
            task_id: task.task_id.clone(),
            task_version: 0,
            actor: "t2".into(),
            status: "completed".into(),
            payload: json!({"done": 2}),
            idempotency_key: None,
        })
        .unwrap();
    let t1 = runtime
        .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert!(
        t1.events.iter().any(|event| event.kind == "task.completed" && event.task_id.as_deref() == Some("task-mirror"))
    );

    runtime
        .steer_task(TaskSteerParams {
            session_id: "t1".into(),
            task_id: task.task_id,
            task_version: 0,
            actor: "t1".into(),
            objective: Some("revised".into()),
            acceptance: Vec::new(),
            constraints: Vec::new(),
            files: Vec::new(),
            verify: Vec::new(),
            idempotency_key: Some("steer-mirror".into()),
        })
        .unwrap();
    let t2 = runtime
        .read(MessageReadParams { session_id: "t2".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert!(
        t2.events.iter().any(|event| event.kind == "task.steered" && event.task_id.as_deref() == Some("task-mirror"))
    );

    let t1_seqs: Vec<u64> = t1.events.iter().map(|event| event.seq).collect();
    assert!(t1_seqs.windows(2).all(|pair| pair[0] < pair[1]));
    let t2_seqs: Vec<u64> = t2.events.iter().map(|event| event.seq).collect();
    assert!(t2_seqs.windows(2).all(|pair| pair[0] < pair[1]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pair_bridge_records_dispatch_and_task_lifecycle() {
    let (runtime, dir) = runtime();
    let event = runtime
        .bridge_pair_dispatch("t1", "t2", "dp_1", Some("task-1"), "fix bug", "dispatching", "dispatched")
        .unwrap();
    assert_eq!(event.kind, "pair.dispatched");
    let snapshot = runtime.snapshot();
    assert!(snapshot.tasks.iter().any(|t| t.task_id == "task-1" && t.status == "dispatched"));
    runtime
        .bridge_pair_event("steered", "t1", Some("t2"), Some("dp_1"), Some("task-1"), json!({"task_version":1}))
        .unwrap();
    runtime
        .bridge_pair_event("merged", "t1", Some("t2"), Some("dp_1"), Some("task-1"), json!({"status":"merged"}))
        .unwrap();
    runtime.bridge_pair_task_status("t1", Some("task-1"), "merged", json!({})).unwrap();
    let snapshot = runtime.snapshot();
    assert!(snapshot.tasks.iter().any(|t| t.task_id == "task-1" && t.status == "completed"));
    let read = runtime
        .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
        .unwrap();
    let kinds: Vec<_> = read.events.iter().map(|e| e.kind.as_str()).collect();
    assert!(kinds.contains(&"pair.dispatched"));
    assert!(kinds.contains(&"pair.steered"));
    assert!(kinds.contains(&"pair.merged"));
    assert!(kinds.contains(&"pair.task_status"));
    std::fs::remove_dir_all(dir).unwrap();
}

fn beacon_message(recipient: &str, kind: &str, body: Value) -> MessageEnvelope {
    MessageEnvelope {
        message_id: "msg_beacon".into(),
        session_id: "t1".into(),
        sender: "t1".into(),
        recipient: recipient.into(),
        kind: kind.into(),
        task_id: None,
        task_version: None,
        turn_id: None,
        reply_to: None,
        idempotency_key: "k".into(),
        body,
        artifact_refs: Vec::new(),
        created_at: 0,
        expires_at: None,
    }
}

#[test]
fn delivery_text_beacons_oversized_content_and_keeps_short_verbatim() {
    let short = "short line\nsecond line";
    let message = beacon_message("t2", "message.send", json!({"text": short}));
    assert_eq!(delivery::delivery_text(&message), short);

    let twelve_lines = (0..12).map(|i| format!("line{i}")).collect::<Vec<_>>().join("\n");
    assert!(twelve_lines.len() <= 1024);
    let boundary = beacon_message("t2", "message.send", json!({"text": twelve_lines}));
    assert_eq!(delivery::delivery_text(&boundary), twelve_lines);

    let long_line = "x".repeat(1025);
    let long = beacon_message("t2", "message.send", json!({"text": long_line}));
    let beacon = delivery::delivery_text(&long);
    assert_ne!(beacon, long_line);
    assert!(beacon.contains("from=t1"), "{beacon}");
    assert!(beacon.contains("kind=message.send"), "{beacon}");
    assert!(beacon.contains("id=msg_beacon"), "{beacon}");
    assert!(beacon.contains("h2 message read --session t2 --id msg_beacon"), "{beacon}");
    assert!(beacon.contains(&"x".repeat(50)), "{beacon}");
    assert!(beacon.lines().count() <= 12, "{beacon}");
    assert!(beacon.len() < 1024, "{}", beacon.len());
    assert!(!beacon.contains(&"x".repeat(900)));

    let many_lines = (0..13).map(|i| format!("row-{i}")).collect::<Vec<_>>().join("\n");
    let many = beacon_message("t2", "message.send", json!({"text": many_lines}));
    let beacon = delivery::delivery_text(&many);
    assert!(beacon.contains("lines=13"), "{beacon}");
    assert!(beacon.contains("row-0") && beacon.contains("row-5"), "{beacon}");
    assert!(!beacon.contains("row-6"), "preview must stop at 6 lines: {beacon}");
    assert!(beacon.lines().count() <= 12, "{beacon}");

    let long_objective = "objective ".repeat(200);
    let mut dispatch = beacon_message(
        "t2",
        "task.dispatch",
        json!({
            "task_id": "task-1",
            "task_version": 0,
            "objective": long_objective,
            "acceptance": [],
        }),
    );
    dispatch.task_id = Some("task-1".into());
    let beacon = delivery::delivery_text(&dispatch);
    assert!(beacon.contains("[herdr2 task task-1 v0]"), "{beacon}");
    assert!(beacon.contains("kind=task.dispatch"), "{beacon}");
    assert!(beacon.contains("h2 message read --session t2 --id msg_beacon"), "{beacon}");
    assert!(beacon.contains("h2 task read --id task-1"), "{beacon}");
    assert!(beacon.contains("h2 task list"), "{beacon}");
    assert!(beacon.lines().count() <= 12, "{beacon}");
    assert!(beacon.len() < 1024, "{}", beacon.len());
}

#[test]
fn pair_bridge_mirrors_events_mailbox_and_receipts_to_both_sessions() {
    let (runtime, dir) = runtime();
    runtime.bridge_pair_dispatch("t1", "t2", "dp_1", Some("task-1"), "fix bug", "dispatching", "dispatched").unwrap();
    for session in ["t1", "t2"] {
        let read = runtime
            .read(MessageReadParams { session_id: session.into(), after: None, message_id: None, limit: None })
            .unwrap();
        let event = read
            .events
            .iter()
            .find(|event| event.kind == "pair.dispatched")
            .unwrap_or_else(|| panic!("missing pair.dispatched on {session}"));
        assert_eq!(event.payload["dispatch_id"], json!("dp_1"));
        assert_eq!(event.task_id.as_deref(), Some("task-1"));
    }
    runtime
        .bridge_pair_event("steered", "t1", Some("t2"), Some("dp_1"), Some("task-1"), json!({"task_version": 1}))
        .unwrap();
    runtime.bridge_pair_task_status("t1", Some("task-1"), "merged", json!({})).unwrap();
    for session in ["t1", "t2"] {
        let read = runtime
            .read(MessageReadParams { session_id: session.into(), after: None, message_id: None, limit: None })
            .unwrap();
        assert!(read.events.iter().any(|event| event.kind == "pair.steered"), "{session}");
        assert!(read.events.iter().any(|event| event.kind == "pair.task_status"), "{session}");
    }
    let before = runtime
        .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
        .unwrap()
        .events
        .len();
    runtime.bridge_pair_event("solo", "t1", Some("t1"), Some("dp_1"), Some("task-1"), json!({})).unwrap();
    let after = runtime
        .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
        .unwrap()
        .events
        .len();
    assert_eq!(after, before + 1, "a peer equal to main must not duplicate the event");

    struct MailboxCase<'a> {
        kind: &'a str,
        message_id: &'a str,
        reply_to: Option<&'a str>,
        options: Vec<String>,
        recommended: Option<&'a str>,
        text: &'a str,
        status: Option<&'a str>,
    }
    let cases = [
        MailboxCase {
            kind: "progress",
            message_id: "p1",
            reply_to: None,
            options: Vec::new(),
            recommended: None,
            text: "working",
            status: Some("progress"),
        },
        MailboxCase {
            kind: "question",
            message_id: "q1",
            reply_to: None,
            options: Vec::new(),
            recommended: None,
            text: "which?",
            status: Some("waiting_reply"),
        },
        MailboxCase {
            kind: "proposal",
            message_id: "prop1",
            reply_to: None,
            options: vec!["a".into(), "b".into()],
            recommended: Some("a"),
            text: "choose",
            status: Some("waiting_reply"),
        },
        MailboxCase {
            kind: "blocked",
            message_id: "b1",
            reply_to: None,
            options: Vec::new(),
            recommended: None,
            text: "stuck",
            status: Some("blocked"),
        },
        MailboxCase {
            kind: "ack",
            message_id: "ack1",
            reply_to: None,
            options: Vec::new(),
            recommended: None,
            text: "understood",
            status: None,
        },
        MailboxCase {
            kind: "decision",
            message_id: "reply:q1",
            reply_to: Some("q1"),
            options: Vec::new(),
            recommended: None,
            text: "keep",
            status: None,
        },
    ];
    for case in cases {
        let payload = json!({
            "task_rev": 0,
            "message_id": case.message_id,
            "reply_to": case.reply_to,
            "stage": null,
            "options": case.options,
            "recommended": case.recommended,
            "selected": null,
            "text": case.text,
        });
        runtime.bridge_pair_mailbox(case.kind, "t1", "t2", "dp_1", "task-1", payload).unwrap();
        for session in ["t1", "t2"] {
            let read = runtime
                .read(MessageReadParams { session_id: session.into(), after: None, message_id: None, limit: None })
                .unwrap();
            let event_kind = format!("pair.{}", case.kind);
            let event = read
                .events
                .iter()
                .rev()
                .find(|event| event.kind == event_kind)
                .unwrap_or_else(|| panic!("missing {event_kind} on {session}"));
            assert_eq!(event.payload["dispatch_id"], json!("dp_1"));
            assert_eq!(event.payload["task_id"], json!("task-1"));
            assert_eq!(event.payload["task_rev"], json!(0));
            assert_eq!(event.payload["message_id"], json!(case.message_id));
            assert!(event.payload.get("reply_to").is_some());
            assert!(event.payload.get("stage").is_some());
            assert!(event.payload.get("options").is_some());
            assert!(event.payload.get("recommended").is_some());
            assert!(event.payload.get("selected").is_some());
            assert_eq!(event.payload["text"], json!(case.text));
        }
        if let Some(status) = case.status {
            let snapshot = runtime.snapshot();
            let task = snapshot.tasks.iter().find(|task| task.task_id == "task-1").unwrap();
            assert_eq!(task.status, status, "kind {}", case.kind);
        }
    }

    runtime
        .bridge_pair_receipt(
            "t1",
            "t2",
            "dp_1",
            Some("task-1"),
            0,
            "digest-1",
            true,
            json!({"status": "passed", "summary": "tests ok"}),
        )
        .unwrap();
    for session in ["t1", "t2"] {
        let read = runtime
            .read(MessageReadParams { session_id: session.into(), after: None, message_id: None, limit: None })
            .unwrap();
        let receipt = read
            .events
            .iter()
            .find(|event| event.kind == "pair.receipt")
            .unwrap_or_else(|| panic!("missing pair.receipt on {session}"));
        assert_eq!(receipt.payload["digest"], json!("digest-1"));
        assert_eq!(receipt.payload["task_rev"], json!(0));
        assert_eq!(receipt.payload["changed"], json!(true));
        assert_eq!(receipt.payload["worker_check"]["status"], json!("passed"));
        assert_eq!(receipt.payload["worker_check"]["summary"], json!("tests ok"));
        let seqs: Vec<u64> = read.events.iter().map(|event| event.seq).collect();
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "seq must stay monotonic on {session}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn wakeup_beacon_renders_ai_summary_when_present_and_falls_back_deterministically() {
    let long_text =
        (0..20).map(|i| format!("line {i}: inspect src/communication/delivery.rs")).collect::<Vec<_>>().join("\n");
    let msg = MessageEnvelope {
        message_id: "msg_w1".into(),
        session_id: "t1".into(),
        sender: "t1".into(),
        recipient: "t2".into(),
        kind: "message.send".into(),
        task_id: Some("task_9".into()),
        task_version: Some(0),
        turn_id: None,
        reply_to: None,
        idempotency_key: "k1".into(),
        body: json!({"text": long_text}),
        artifact_refs: Vec::new(),
        created_at: 1,
        expires_at: None,
    };
    let det = delivery::delivery_text(&msg);
    assert!(det.contains("[herdr2 wakeup]"));
    assert!(det.contains("preview:"));
    assert!(det.contains("read: h2 message read --session t2 --id msg_w1"));
    assert!(det.contains("task: h2 task read --id task_9"));
}

#[tokio::test]
async fn pre_delivery_gate_holds_messages_on_startup_dialog_and_bare_shell_and_post_interrupt_verifies_screen() {
    let dir = crate::test_tmp().join(format!("h2-comm-core-{}", crate::platform::random_hex()));
    let p = paths(&dir);
    p.create_dirs().unwrap();
    let core = crate::runtime::Core::start(p, crate::api::CoreInfo { id: "test".into(), name: "test".into() }).unwrap();

    let tid = {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                crate::terminals::NewTerminal {
                    argv: vec!["claude".into()],
                    cwd: dir.to_string_lossy().into(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        let t = st.pty_reg.terminals.get_mut(&id).unwrap();
        t.pid = Some(std::process::id());
        t.holder = Some("holder-test".into());
        let mut screen = ghostty_vt::Terminal::new(80, 24, 8192);
        screen.write(
            b"Quick safety check: Is this a project you created or one you trust?\r\n1. No, exit\r\n2. Yes, I trust this folder\r\n",
        );
        st.screens.insert(id, screen);
        id
    };
    let addr = crate::terminals::address(tid);

    // 1. Pre-delivery gate blocks typing into Claude startup trust dialog (would hit No, exit!)
    let sent = core.communication.send(send_params("t99", &addr, "gate-1", json!({"text":"run build"}))).unwrap();
    let out1 = delivery::deliver_message_now(&core, &sent.message, "test", true).await.unwrap();
    assert_eq!(out1, DeliveryOutcome::Queued { reason: "startup_gate".into() });
    assert_eq!(core.communication.message_result(&sent.message.message_id).unwrap().status, "queued");

    // 2. Managed agent dropped back to bare shell prompt -> also held safely in queue!
    {
        let mut st = core.lock();
        let mut bare = ghostty_vt::Terminal::new(80, 24, 8192);
        bare.write(b"Claude exited.\r\ndev@workstation:~/repo$ ");
        st.screens.insert(tid, bare);
    }
    let out2 = delivery::deliver_message_now(&core, &sent.message, "test", true).await.unwrap();
    assert_eq!(out2, DeliveryOutcome::Queued { reason: "bare_shell".into() });

    // 3. Post-interrupt screen verification resolves settled interrupted screen to `cancelled` instead of `unknown`.
    core.communication.mark_delivery(&sent.message.message_id, "test", 1, true).unwrap();
    {
        let mut st = core.lock();
        let mut intr_screen = ghostty_vt::Terminal::new(80, 24, 8192);
        intr_screen.write(b"Running tests...\r\nInterrupted by user\r\n? for shortcuts\r\n");
        st.screens.insert(tid, intr_screen);
    }
    let cancelled =
        delivery::cancel_or_interrupt(&core, "interrupt", "t99", &sent.message.message_id, "t99").await.unwrap();
    assert_eq!(cancelled.status, "cancelled");
    assert_eq!(cancelled.outcome.as_deref(), Some("interrupted"));

    drop(core);
    let _ = std::fs::remove_dir_all(dir);
}
