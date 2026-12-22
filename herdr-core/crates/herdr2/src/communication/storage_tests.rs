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

fn temp_dir() -> std::path::PathBuf {
    let dir = crate::test_tmp().join(format!("h2-comm-storage-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn runtime_in(dir: &std::path::Path) -> Arc<CommunicationRuntime> {
    CommunicationRuntime::open(&paths(dir)).unwrap()
}

fn send_params(session: &str, recipient: &str, key: &str, body: Value, expires_at: Option<u64>) -> MessageSendParams {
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
        expires_at,
        allow_queue: true,
    }
}

#[test]
fn artifact_content_lives_in_external_blob_and_reloads() {
    let dir = temp_dir();
    let runtime = runtime_in(&dir);
    let created = runtime
        .artifact_create(ArtifactCreateParams {
            artifact_id: Some("artifact-blob".into()),
            owner: "t1".into(),
            kind: "diff".into(),
            path_or_ref: "patch.diff".into(),
            content: Some("diff body".into()),
            sha256: None,
            expires_at: None,
        })
        .unwrap();
    assert_eq!(created.content.as_deref(), Some("diff body"));
    let blob = dir.join("communication/artifacts/artifact-blob.blob");
    assert_eq!(std::fs::read_to_string(&blob).unwrap(), "diff body");
    let state = std::fs::read_to_string(dir.join("communication.json")).unwrap();
    assert!(!state.contains("diff body"), "artifact content must not be inlined: {state}");
    assert!(!state.contains("\"content\""), "artifact content key must be omitted: {state}");
    assert!(!state.contains("\"events\""), "events must not be stored in state json: {state}");

    drop(runtime);
    let reopened = runtime_in(&dir);
    let read = reopened.artifact_read(ArtifactReadParams { artifact_id: "artifact-blob".into() }).unwrap();
    assert_eq!(read.content.as_deref(), Some("diff body"));
    assert_eq!(read.size, 9);
    assert!(reopened.snapshot().artifacts.iter().all(|artifact| artifact.content.is_none()));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn legacy_inline_artifacts_and_events_migrate_out_of_state_json() {
    let dir = temp_dir();
    let legacy = json!({
        "artifacts": {
            "legacy-art": {
                "artifact_id": "legacy-art",
                "kind": "diff",
                "path_or_ref": "old.diff",
                "sha256": null,
                "size": 11,
                "owner": "t1",
                "created_at": 10,
                "expires_at": null,
                "content": "legacy body"
            }
        },
        "events": [
            {
                "event_id": "evt_legacy1",
                "session_id": "t1",
                "source": "t1",
                "kind": "message.accepted",
                "seq": 1,
                "payload": {"status": "accepted"},
                "created_at": 10
            },
            {
                "event_id": "evt_legacy2",
                "session_id": "t1",
                "source": "t1",
                "kind": "message.queued",
                "seq": 2,
                "payload": {"status": "queued"},
                "created_at": 11
            }
        ],
        "next_seq": {"t1": 2}
    });
    std::fs::write(dir.join("communication.json"), serde_json::to_vec(&legacy).unwrap()).unwrap();

    let runtime = runtime_in(&dir);
    let blob = dir.join("communication/artifacts/legacy-art.blob");
    assert_eq!(std::fs::read_to_string(&blob).unwrap(), "legacy body");
    let events_path = dir.join("communication/events.jsonl");
    let log = std::fs::read_to_string(&events_path).unwrap();
    let lines: Vec<&str> = log.lines().filter(|line| !line.trim().is_empty()).collect();
    assert_eq!(lines.len(), 2);
    for line in &lines {
        serde_json::from_str::<EventRecord>(line).unwrap();
    }
    let state_raw = std::fs::read_to_string(dir.join("communication.json")).unwrap();
    assert!(!state_raw.contains("legacy body"));
    let state: Value = serde_json::from_str(&state_raw).unwrap();
    assert!(state.get("events").is_none());
    assert!(state["artifacts"]["legacy-art"].get("content").is_none());

    let read = runtime.artifact_read(ArtifactReadParams { artifact_id: "legacy-art".into() }).unwrap();
    assert_eq!(read.content.as_deref(), Some("legacy body"));
    let events = runtime
        .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert_eq!(events.events.iter().map(|event| event.seq).collect::<Vec<_>>(), vec![1, 2]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn events_log_appends_and_recovers_from_a_trailing_partial_line() {
    let dir = temp_dir();
    let runtime = runtime_in(&dir);
    let first = runtime.send(send_params("t1", "t2", "event-key-1", json!({"text": "one"}), None)).unwrap();
    let events_path = dir.join("communication/events.jsonl");
    let before = std::fs::read_to_string(&events_path).unwrap();
    let lines: Vec<&str> = before.lines().filter(|line| !line.trim().is_empty()).collect();
    assert_eq!(lines.len(), 3, "accepted, queued and mirrored queued events: {before}");
    for line in &lines {
        serde_json::from_str::<EventRecord>(line).unwrap();
    }
    let state = std::fs::read_to_string(dir.join("communication.json")).unwrap();
    assert!(!state.contains("message.accepted"), "events must not be serialized into state json: {state}");

    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&events_path)
        .unwrap()
        .write_all(b"{\"event_id\":\"evt_partial")
        .unwrap();
    drop(runtime);
    let reopened = runtime_in(&dir);
    let read = reopened
        .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert_eq!(read.events.len(), 2);
    assert!(read.events.iter().any(|event| event.message_id.as_deref() == Some(first.message.message_id.as_str())));
    let second = reopened.send(send_params("t1", "t2", "event-key-2", json!({"text": "two"}), None)).unwrap();
    let raw = std::fs::read_to_string(&events_path).unwrap();
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert_eq!(lines.len(), 6);
    for line in &lines {
        serde_json::from_str::<EventRecord>(line).unwrap();
    }
    assert!(lines.iter().all(|line| !line.contains("evt_partial")));
    assert!(raw.ends_with('\n'));
    drop(reopened);
    let last = runtime_in(&dir);
    let read =
        last.read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None }).unwrap();
    assert_eq!(read.events.last().unwrap().seq, 4);
    assert!(read.events.iter().any(|event| event.message_id.as_deref() == Some(second.message.message_id.as_str())));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn idempotency_and_session_indexes_survive_restart() {
    let dir = temp_dir();
    let runtime = runtime_in(&dir);
    let first = runtime.send(send_params("t1", "t2", "msg-key", json!({"text": "one"}), None)).unwrap();
    let duplicate = runtime.send(send_params("t1", "t2", "msg-key", json!({"text": "ignored"}), None)).unwrap();
    assert!(duplicate.duplicate);
    assert_eq!(duplicate.message.message_id, first.message.message_id);
    let (task, _) = runtime
        .dispatch(TaskDispatchParams {
            session_id: "t1".into(),
            owner: "t1".into(),
            worker: "t2".into(),
            objective: "indexed task".into(),
            acceptance: Vec::new(),
            constraints: Vec::new(),
            files: Vec::new(),
            verify: Vec::new(),
            task_id: Some("task-indexed".into()),
            idempotency_key: None,
            allow_queue: true,
        })
        .unwrap();
    let updated = runtime
        .update_task(TaskUpdateParams {
            session_id: "t1".into(),
            task_id: task.task_id.clone(),
            task_version: 0,
            actor: "t2".into(),
            status: "progress".into(),
            payload: json!({"step": 1}),
            idempotency_key: Some("update-key".into()),
        })
        .unwrap();
    assert_eq!(updated.status, "progress");
    let steered = runtime
        .steer_task(TaskSteerParams {
            session_id: "t1".into(),
            task_id: task.task_id.clone(),
            task_version: 0,
            actor: "t1".into(),
            objective: Some("revised".into()),
            acceptance: Vec::new(),
            constraints: Vec::new(),
            files: Vec::new(),
            verify: Vec::new(),
            idempotency_key: Some("steer-key".into()),
        })
        .unwrap();
    assert_eq!(steered.task_version, 1);
    runtime.send(send_params("t9", "t8", "other-key", json!({"text": "other"}), None)).unwrap();
    drop(runtime);

    let reopened = runtime_in(&dir);
    let duplicate_after = reopened.send(send_params("t1", "t2", "msg-key", json!({"text": "again"}), None)).unwrap();
    assert!(duplicate_after.duplicate);
    assert_eq!(duplicate_after.message.message_id, first.message.message_id);
    let updated_again = reopened
        .update_task(TaskUpdateParams {
            session_id: "t1".into(),
            task_id: task.task_id.clone(),
            task_version: 0,
            actor: "t2".into(),
            status: "completed".into(),
            payload: json!({"step": 2}),
            idempotency_key: Some("update-key".into()),
        })
        .unwrap();
    assert_eq!(updated_again.status, "progress");
    let steered_again = reopened
        .steer_task(TaskSteerParams {
            session_id: "t1".into(),
            task_id: task.task_id,
            task_version: 0,
            actor: "t1".into(),
            objective: Some("ignored".into()),
            acceptance: Vec::new(),
            constraints: Vec::new(),
            files: Vec::new(),
            verify: Vec::new(),
            idempotency_key: Some("steer-key".into()),
        })
        .unwrap();
    assert_eq!(steered_again.task_version, 1);
    let t1 = reopened
        .read(MessageReadParams { session_id: "t1".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert!(t1.events.iter().all(|event| event.session_id == "t1"));
    assert!(t1.events.iter().any(|event| event.kind == "task.steered"));
    assert!(!t1.events.iter().any(|event| event.session_id == "t9"));
    let t9 = reopened
        .read(MessageReadParams { session_id: "t9".into(), after: None, message_id: None, limit: None })
        .unwrap();
    assert!(t9.events.iter().all(|event| event.session_id == "t9"));
    assert!(!t9.events.is_empty());
    let after = reopened
        .read(MessageReadParams { session_id: "t1".into(), after: Some(2), message_id: None, limit: Some(2) })
        .unwrap();
    assert!(after.events.iter().all(|event| event.seq > 2));
    assert_eq!(after.events.len(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn expired_artifacts_and_queued_messages_are_garbage_collected() {
    let dir = temp_dir();
    let runtime = runtime_in(&dir);
    let now = crate::runtime::now_ms();
    let expired_at = now.saturating_sub(1).max(1);
    runtime
        .artifact_create(ArtifactCreateParams {
            artifact_id: Some("expiring-art".into()),
            owner: "t1".into(),
            kind: "diff".into(),
            path_or_ref: "expired.diff".into(),
            content: Some("buy now".into()),
            sha256: None,
            expires_at: Some(expired_at),
        })
        .unwrap();
    let blob = dir.join("communication/artifacts/expiring-art.blob");
    assert!(blob.exists());
    let expired =
        runtime.send(send_params("t1", "t2", "expired-msg", json!({"text": "stale"}), Some(expired_at))).unwrap();
    let live = runtime
        .send(send_params("t1", "t2", "live-msg", json!({"text": "fresh"}), Some(now.saturating_add(60_000))))
        .unwrap();
    drop(runtime);

    let reopened = runtime_in(&dir);
    assert!(!blob.exists(), "expired artifact blob must be deleted");
    assert!(reopened.snapshot().artifacts.iter().all(|artifact| artifact.artifact_id != "expiring-art"));
    let err = reopened.artifact_read(ArtifactReadParams { artifact_id: "expiring-art".into() }).unwrap_err();
    assert_eq!(err.kind, "not_found");
    let queued = reopened.inbox_messages("t2");
    assert_eq!(
        queued.iter().map(|message| message.message_id.clone()).collect::<Vec<_>>(),
        vec![live.message.message_id.clone()]
    );
    let expired_result = reopened.message_result(&expired.message.message_id).unwrap();
    assert_eq!(expired_result.status, "cancelled");
    assert!(
        expired_result
            .events
            .iter()
            .any(|event| event.kind == "message.cancelled" && event.payload["reason"] == "expired")
    );
    let read = reopened
        .read(MessageReadParams {
            session_id: "t2".into(),
            after: None,
            message_id: Some(expired.message.message_id.clone()),
            limit: None,
        })
        .unwrap();
    assert!(read.events.iter().any(|event| event.kind == "message.cancelled" && event.payload["expired"] == true));
    drop(reopened);

    let last = runtime_in(&dir);
    assert_eq!(last.message_result(&expired.message.message_id).unwrap().status, "cancelled");
    assert!(last.inbox_messages("t2").iter().all(|message| message.message_id != expired.message.message_id));
    assert!(last.inbox_messages("t2").iter().any(|message| message.message_id == live.message.message_id));

    let past = crate::runtime::now_ms().saturating_sub(1);
    last.artifact_create(ArtifactCreateParams {
        artifact_id: Some("expiring-now".into()),
        owner: "t1".into(),
        kind: "diff".into(),
        path_or_ref: "now.diff".into(),
        content: Some("gone".into()),
        sha256: None,
        expires_at: Some(past),
    })
    .unwrap();
    let blob_now = dir.join("communication/artifacts/expiring-now.blob");
    assert!(blob_now.exists());
    let err = last.artifact_read(ArtifactReadParams { artifact_id: "expiring-now".into() }).unwrap_err();
    assert_eq!(err.kind, "not_found");
    assert!(!blob_now.exists());
    std::fs::remove_dir_all(dir).unwrap();
}
