#![cfg(unix)]

mod common;

use common::*;
use serde_json::{Value, json};
use std::time::Duration;

fn run_terminal(s: &Session, script: &str) -> String {
    let term = rpc_ok(s, "terminal.run", json!({"cwd": s.root.display().to_string(), "argv": ["sh", "-c", script]}));
    term["address"]
        .as_str()
        .or_else(|| term["terminal"]["address"].as_str())
        .unwrap_or_else(|| panic!("no address in {term}"))
        .to_owned()
}

#[test]
fn unavailable_session_queue_drain_and_compact_read() {
    let s = Session::new();
    // Missing terminal session is rejected with a stable structured error and exit code.
    let out = s.h2(&[
        "--json",
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t99",
        "--body",
        "hello",
    ]);
    assert_eq!(out.status.code(), Some(13), "{}", String::from_utf8_lossy(&out.stderr));
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(err["error"]["kind"], "session_unavailable");
    assert!(err["error"]["hint"].as_str().unwrap().contains("allow-queue"), "{err}");

    // Explicit queue keeps messages ordered while the session does not exist yet.
    let first = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t1",
        "--idempotency-key",
        "q1",
        "--allow-queue",
        "--body",
        "first",
    ]);
    assert_eq!(first["status"], "queued");
    let second = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t1",
        "--idempotency-key",
        "q2",
        "--allow-queue",
        "--body",
        "second",
    ]);
    assert_eq!(second["status"], "queued");

    let terminal = rpc_ok(&s, "terminal.run", json!({"cwd": s.root.display().to_string(), "argv": ["cat"]}));
    let addr = terminal["address"].as_str().unwrap().to_string();
    assert_eq!(addr, "t1");

    // Reading the session drains its inbox in order and records delivery events.
    let read = s.json(&["message", "read", "--session", &addr, "--json"]);
    let delivered: Vec<&Value> =
        read["events"].as_array().unwrap().iter().filter(|event| event["kind"] == "message.delivered").collect();
    assert_eq!(delivered.len(), 2, "{read}");
    assert_eq!(delivered[0]["message_id"], first["message"]["message_id"]);
    assert_eq!(delivered[1]["message_id"], second["message"]["message_id"]);

    // --compact is accepted alongside the default readable and --json modes.
    let compact = s.h2(&["message", "read", "--session", &addr, "--compact"]);
    assert!(compact.status.success(), "{}", String::from_utf8_lossy(&compact.stderr));
    let value: Value = serde_json::from_slice(&compact.stdout).unwrap();
    assert!(value["events"].as_array().unwrap().len() >= 4);

    // Idempotent resend returns the original message.
    let dup = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t1",
        "--idempotency-key",
        "q1",
        "--body",
        "first",
    ]);
    assert_eq!(dup["duplicate"], true);
    assert_eq!(dup["message"]["message_id"], first["message"]["message_id"]);
}

#[test]
fn busy_target_stays_queued_and_drains_when_idle() {
    let s = Session::new();
    let script = "printf '\\033]7501;state=working:app=test\\033\\\\'\nsleep 1.2\nprintf '\\033]7501;state=idle:app=test\\033\\\\'\nread line\nprintf '\\033]7501;state=working:app=test\\033\\\\'\nprintf 'DRAINED:%s\\n' \"$line\"\nsleep 0.05\nprintf '\\033]7501;state=idle:app=test\\033\\\\'\nexec cat\n";
    let addr = run_terminal(&s, script);
    wait_until_for("terminal working", Duration::from_secs(5), || get(&s, &addr)["status"]["state"] == "working");

    let sent = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        &addr,
        "--idempotency-key",
        "busy-1",
        "--body",
        "wait for idle",
    ]);
    assert_eq!(sent["status"], "queued", "{sent}");
    assert!(sent["events"].as_array().unwrap().iter().all(|event| event["kind"] != "message.delivered"));

    wait_until_for("terminal idle", Duration::from_secs(5), || get(&s, &addr)["status"]["state"] == "idle");
    wait_until_for("queued message auto-drains on idle", Duration::from_secs(5), || {
        text(&s, &addr).contains("DRAINED:wait for idle")
    });
    let read = s.json(&["message", "read", "--session", &addr, "--json"]);
    assert!(
        read["events"].as_array().unwrap().iter().any(|event| event["kind"] == "message.delivered"),
        "queued message must drain once the target is idle: {read}"
    );
}

#[test]
fn queued_message_drains_when_target_session_registers() {
    let s = Session::new();
    let sent = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t1",
        "--idempotency-key",
        "register-1",
        "--allow-queue",
        "--body",
        "hello on register",
    ]);
    assert_eq!(sent["status"], "queued", "{sent}");
    let script = "read line\nprintf 'REGISTERED:%s\\n' \"$line\"\nexec cat\n";
    let addr = run_terminal(&s, script);
    assert_eq!(addr, "t1");
    wait_until_for("queued message auto-drains on session registration", Duration::from_secs(5), || {
        text(&s, &addr).contains("REGISTERED:hello on register")
    });
    let read = s.json(&["message", "read", "--session", &addr, "--json"]);
    assert!(
        read["events"].as_array().unwrap().iter().any(|event| event["kind"] == "message.delivered"),
        "queued message must drain when the session registers: {read}"
    );
}

#[test]
fn message_wait_returns_when_busy_target_becomes_idle() {
    let s = Session::new();
    let script = "printf '\\033]7501;state=working:app=test\\033\\\\'\nsleep 0.8\nprintf '\\033]7501;state=idle:app=test\\033\\\\'\nread line\nprintf '\\033]7501;state=working:app=test\\033\\\\'\nprintf 'WAITED:%s\\n' \"$line\"\nsleep 0.05\nprintf '\\033]7501;state=idle:app=test\\033\\\\'\nexec cat\n";
    let addr = run_terminal(&s, script);
    wait_until_for("terminal working", Duration::from_secs(5), || get(&s, &addr)["status"]["state"] == "working");
    let sent = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        &addr,
        "--idempotency-key",
        "wait-1",
        "--body",
        "wake from wait",
    ]);
    assert_eq!(sent["status"], "queued", "{sent}");
    let id = sent["message"]["message_id"].as_str().unwrap();
    let current = s.json(&["message", "read", "--session", &addr, "--json"]);
    let after = current["next_seq"].as_u64().unwrap().to_string();
    let wait =
        s.json(&["message", "wait", "--session", &addr, "--id", id, "--after", &after, "--timeout", "5", "--json"]);
    assert!(
        wait["events"].as_array().unwrap().iter().any(|event| event["kind"] == "message.delivered"),
        "message.wait must wake and observe delivery once the target is idle: {wait}"
    );
    wait_until_for("wait delivery reaches terminal", Duration::from_secs(5), || {
        text(&s, &addr).contains("WAITED:wake from wait")
    });
}

#[test]
fn counterparty_session_read_observes_inbound_message_and_task_events() {
    let s = Session::new();
    let sent = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t2",
        "--idempotency-key",
        "inbound-1",
        "--allow-queue",
        "--body",
        "inbound activity",
    ]);
    let msg_id = sent["message"]["message_id"].as_str().unwrap();
    let t2 = s.json(&["message", "read", "--session", "t2", "--json"]);
    assert!(
        t2["events"].as_array().unwrap().iter().any(|event| {
            event["session_id"] == "t2" && event["kind"] == "message.queued" && event["message_id"] == msg_id
        }),
        "recipient event stream must see inbound message events: {t2}"
    );
    let dispatch = s.json(&[
        "task",
        "dispatch",
        "--session",
        "t1",
        "--owner",
        "t1",
        "--worker",
        "t2",
        "--objective",
        "mirror task",
        "--id",
        "task-mirror",
        "--idempotency-key",
        "dispatch-mirror",
        "--allow-queue",
    ]);
    assert_eq!(dispatch["task"]["task_id"], "task-mirror", "{dispatch}");
    s.json(&[
        "task",
        "update",
        "--session",
        "t1",
        "--id",
        "task-mirror",
        "--version",
        "0",
        "--status",
        "progress",
        "--body",
        "{\"done\":1}",
    ]);
    let t2 = s.json(&["message", "read", "--session", "t2", "--json"]);
    assert!(
        t2["events"].as_array().unwrap().iter().any(|event| {
            event["session_id"] == "t2" && event["kind"] == "task.progress" && event["task_id"] == "task-mirror"
        }),
        "worker session event stream must see task updates: {t2}"
    );
    let t1 = s.json(&["message", "read", "--session", "t1", "--json"]);
    assert!(
        t1["events"].as_array().unwrap().iter().any(|event| {
            event["session_id"] == "t1" && event["kind"] == "task.progress" && event["task_id"] == "task-mirror"
        }),
        "primary session event stream must keep task updates: {t1}"
    );
}

#[test]
fn cancel_is_idempotent_and_interrupt_without_receipt_is_unknown() {
    let s = Session::new();
    // Phase 1: cancel an undelivered queued message; repeats return the same command.
    let queued = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t99",
        "--idempotency-key",
        "cancel-queued",
        "--allow-queue",
        "--body",
        "never delivered",
    ]);
    let msg_id = queued["message"]["message_id"].as_str().unwrap();
    let cancelled = s.json(&["message", "cancel", "--session", "t1", "--id", msg_id, "--json"]);
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["phase"], "not_delivered");
    assert_eq!(cancelled["outcome"], "cancelled");
    let command_id = cancelled["command_id"].as_str().unwrap().to_string();
    let again = s.json(&["message", "cancel", "--session", "t1", "--id", msg_id, "--json"]);
    assert_eq!(again["duplicate"], true);
    assert_eq!(again["command_id"], command_id.as_str());

    // Phase 3: an interrupt on a started turn without a reliable stop receipt must be unknown.
    let script = "printf '\\033]7501;state=idle:app=test\\033\\\\'\nread line\nprintf '\\033]7501;state=working:app=test\\033\\\\'\nsleep 10\n";
    let addr = run_terminal(&s, script);
    wait_until_for("terminal idle", Duration::from_secs(5), || get(&s, &addr)["status"]["state"] == "idle");
    let started = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        &addr,
        "--idempotency-key",
        "interrupt-1",
        "--body",
        "run long task",
    ]);
    assert!(matches!(started["status"].as_str(), Some("started" | "delivered")), "unexpected send status: {started}");
    let started_id = started["message"]["message_id"].as_str().unwrap();
    let interrupted = s.json(&["message", "interrupt", "--session", "t1", "--id", started_id, "--json"]);
    assert_eq!(interrupted["status"], "unknown", "{interrupted}");
    assert_eq!(interrupted["outcome"], "unknown");
    let events = interrupted["events"].as_array().unwrap();
    let unknown = events.iter().find(|event| event["kind"] == "message.unknown").expect("message.unknown event");
    assert_eq!(unknown["payload"]["confirmed"], false);
    assert!(unknown["payload"]["next_turn_id"].as_str().is_some());
}

#[test]
fn restart_scan_marks_delivered_messages_recovery_required_and_supports_explicit_recovery() {
    let s = Session::new();
    let sent = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t99",
        "--idempotency-key",
        "recover-1",
        "--allow-queue",
        "--body",
        "maybe ran",
    ]);
    let msg_id = sent["message"]["message_id"].as_str().unwrap().to_string();
    s.json(&["message", "ack", "--session", "t1", "--id", &msg_id, "--status", "delivered"]);

    s.json(&["server", "stop"]);
    s.json(&["server", "status"]);
    let read = s.json(&["message", "read", "--session", "t1", "--id", &msg_id, "--json"]);
    assert!(
        read["events"].as_array().unwrap().iter().any(|event| event["kind"] == "message.recovery_required"),
        "restart must mark uncertain deliveries recovery_required: {read}"
    );
    let recovered =
        s.json(&["message", "recover", "--session", "t1", "--id", &msg_id, "--action", "confirm", "--json"]);
    assert_eq!(recovered["status"], "completed");
    assert_eq!(recovered["events"].as_array().unwrap().last().unwrap()["kind"], "message.recovered");
}

#[test]
fn pair_lifecycle_bridges_into_the_communication_event_stream() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-bridge");
    init_git_repo(&repo_dir);
    let main_t = spawn_mock_claude_terminal(&s, repo_dir.to_str().unwrap());
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
    let dispatch = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "SH:echo reply"]);
    let dispatch_id = dispatch["dispatchId"].as_str().expect("dispatchId");

    let read = s.json(&["message", "read", "--session", &main_t, "--json"]);
    let events = read["events"].as_array().unwrap();
    let bridged = events
        .iter()
        .find(|event| event["kind"] == "pair.dispatched")
        .unwrap_or_else(|| panic!("pair.dispatched event missing: {read}"));
    assert_eq!(bridged["payload"]["dispatch_id"], dispatch_id);
    let snapshot = rpc_ok(&s, "communication.snapshot", json!({}));
    assert!(
        snapshot["tasks"].as_array().unwrap().iter().any(|task| task["task_id"] == dispatch_id),
        "pair dispatch must create a communication task record: {snapshot}"
    );
}

#[test]
fn remote_terminal_delivery_forwards_and_offline_queue_drains_on_reconnect() {
    let remote = Session::new();
    let mut hub = Session::new();
    let (key, path) = fake_ssh(&hub, &[("rohan", &remote)]);
    hub.env.push((key, path));
    let added = hub.json(&["machine", "add", "rohan"]);
    let remote_id = added["id"].as_str().unwrap().to_string();
    wait_until_for("rohan connected", Duration::from_secs(10), || {
        hub.json(&["machine", "ls"])["machines"]
            .as_array()
            .is_some_and(|machines| machines.iter().any(|m| m["name"] == "rohan" && m["state"] == "connected"))
    });
    let hub_id = hub.json(&["server", "status"])["core"]["id"].as_str().unwrap().to_string();

    let script = "read line\nprintf 'REMOTE:%s\\n' \"$line\"\nexec cat\n";
    let addr = run_terminal(&remote, script);
    assert_eq!(addr, "t1");
    let sent = hub.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "rohan/t1",
        "--idempotency-key",
        "remote-1",
        "--body",
        "hello remote",
    ]);
    assert!(matches!(sent["status"].as_str(), Some("delivered" | "started")), "{sent}");
    wait_until_for("remote terminal receives message", Duration::from_secs(5), || {
        text(&remote, &addr).contains("REMOTE:hello remote")
    });
    let remote_read = remote.json(&["message", "read", "--session", "t1", "--json"]);
    assert!(
        remote_read["events"].as_array().unwrap().iter().any(|event| event["kind"] == "message.delivered"),
        "remote session must record local inbound delivery: {remote_read}"
    );
    let snapshot = rpc_ok(&remote, "communication.snapshot", json!({}));
    let message = snapshot["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["body"]["text"] == "hello remote")
        .expect("forwarded remote message");
    assert_eq!(message["session_id"], "t1");
    assert_eq!(message["recipient"], "t1");
    assert_eq!(message["sender"], format!("{hub_id}/t1"));
    assert_eq!(message["kind"], "message.send");
    assert_eq!(message["idempotency_key"], "remote-1");
    assert_eq!(snapshot["messages"].as_array().unwrap().len(), 1);

    touch(&hub, "down");
    let _ = remote.h2(&["server", "stop"]);
    wait_until_for("rohan line goes offline", Duration::from_secs(10), || {
        hub.json(&["machine", "ls"])["machines"]
            .as_array()
            .is_some_and(|machines| machines.iter().all(|m| m["name"] != "rohan" || m["state"] != "connected"))
    });
    let failed = hub.h2(&[
        "--json",
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "rohan/t1",
        "--idempotency-key",
        "offline-1",
        "--body",
        "offline without queue",
    ]);
    assert!(!failed.status.success());
    let failed: Value = serde_json::from_slice(&failed.stderr).unwrap();
    assert_eq!(failed["error"]["kind"], "session_unavailable", "{failed}");
    let queued = hub.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "rohan/t1",
        "--idempotency-key",
        "offline-2",
        "--allow-queue",
        "--body",
        "queue until reconnect",
    ]);
    assert_eq!(queued["status"], "queued", "{queued}");

    let _ = std::fs::remove_file(hub.root.join("down"));
    let _ = remote.json(&["ls"]);
    let connected = rpc_ok(&hub, "machine.connect", json!({"machine": "rohan"}));
    assert_eq!(connected["state"], "connected", "{connected}");
    wait_until_for("queued remote message forwards after reconnect", Duration::from_secs(10), || {
        let snapshot = rpc_ok(&remote, "communication.snapshot", json!({}));
        snapshot["messages"].as_array().unwrap().iter().any(|message| {
            message["body"]["text"] == "queue until reconnect"
                && message["session_id"] == "t1"
                && message["recipient"] == "t1"
                && message["sender"] == format!("{hub_id}/t1")
        })
    });
    let local = hub.json(&["message", "read", "--session", "t1", "--json"]);
    let queued_id = queued["message"]["message_id"].as_str().unwrap();
    assert!(
        local["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| { event["message_id"] == queued_id && event["kind"] == "message.delivered" }),
        "local delivery must be recorded after remote reconnect: {local}"
    );
    let snapshot = rpc_ok(&remote, "communication.snapshot", json!({}));
    assert_eq!(
        snapshot["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["body"]["text"] == "offline without queue")
            .count(),
        0,
        "offline send without --allow-queue must not be forwarded later: {snapshot}"
    );
    assert_eq!(remote_id, added["id"].as_str().unwrap());
}

#[test]
fn body_file_and_stdin_accept_unescaped_quotes_and_newlines() {
    let s = Session::new();
    let body_file = s.root.join("message-body.json");
    let payload = json!({"text": "line1 \"quoted\"\nline2", "nested": {"note": "a\"b"}});
    std::fs::write(&body_file, serde_json::to_vec(&payload).unwrap()).unwrap();
    let sent = s.json(&[
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t2",
        "--idempotency-key",
        "body-file-1",
        "--allow-queue",
        "--body-file",
        body_file.to_str().unwrap(),
    ]);
    assert_eq!(sent["message"]["body"], payload);
    let snapshot = rpc_ok(&s, "communication.snapshot", json!({}));
    let stored = snapshot["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["idempotency_key"] == "body-file-1")
        .expect("body-file message");
    assert_eq!(stored["body"], payload);

    let raw_text = "hello \"world\"\nsecond line";
    let out = s.h2_input(
        &[
            "--json",
            "message",
            "send",
            "--session",
            "t1",
            "--sender",
            "t1",
            "--recipient",
            "t2",
            "--idempotency-key",
            "stdin-1",
            "--allow-queue",
            "--stdin",
        ],
        raw_text.as_bytes(),
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let sent: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(sent["message"]["body"]["text"], raw_text);

    s.json(&[
        "task",
        "dispatch",
        "--session",
        "t1",
        "--owner",
        "t1",
        "--worker",
        "t2",
        "--objective",
        "cli payload test",
        "--id",
        "task-cli",
        "--allow-queue",
    ]);
    let update_file = s.root.join("task-update.json");
    let update_payload = json!({"note": "row1\nrow2 \"quoted\"", "done": 1});
    std::fs::write(&update_file, serde_json::to_vec(&update_payload).unwrap()).unwrap();
    let updated = s.json(&[
        "task",
        "update",
        "--session",
        "t1",
        "--id",
        "task-cli",
        "--version",
        "0",
        "--status",
        "progress",
        "--body-file",
        update_file.to_str().unwrap(),
    ]);
    assert_eq!(updated["status"], "progress");
    let stdin_payload = serde_json::to_vec(&json!({"note": "from stdin\n\"quoted\""})).unwrap();
    let out = s.h2_input(
        &[
            "--json",
            "task",
            "update",
            "--session",
            "t1",
            "--id",
            "task-cli",
            "--version",
            "0",
            "--status",
            "acknowledged",
            "--stdin",
        ],
        &stdin_payload,
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let read = s.json(&["message", "read", "--session", "t1", "--json"]);
    let events = read["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["kind"] == "task.progress" && event["payload"]["note"] == update_payload["note"]),
        "{read}"
    );
    assert!(
        events.iter().any(|event| {
            event["kind"] == "task.acknowledged" && event["payload"]["note"] == "from stdin\n\"quoted\""
        }),
        "{read}"
    );

    let content_file = s.root.join("artifact-content.txt");
    let artifact_content = "diff \"quoted\"\n+line";
    std::fs::write(&content_file, artifact_content).unwrap();
    let created = s.json(&[
        "artifact",
        "create",
        "--owner",
        "t1",
        "--kind",
        "diff",
        "--path-or-ref",
        "patch.diff",
        "--content-file",
        content_file.to_str().unwrap(),
    ]);
    let artifact_id = created["artifact_id"].as_str().unwrap();
    let read_artifact = s.json(&["artifact", "read", artifact_id]);
    assert_eq!(read_artifact["content"], artifact_content);
    let out = s.h2_input(
        &["--json", "artifact", "create", "--owner", "t1", "--kind", "log", "--path-or-ref", "log.txt", "--stdin"],
        raw_text.as_bytes(),
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let created: Value = serde_json::from_slice(&out.stdout).unwrap();
    let read_artifact = s.json(&["artifact", "read", created["artifact_id"].as_str().unwrap()]);
    assert_eq!(read_artifact["content"], raw_text);

    let (_, err) = s.err(&[
        "--json",
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t2",
        "--body",
        "{}",
        "--body-file",
        body_file.to_str().unwrap(),
    ]);
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    let (_, err) = s.err(&[
        "--json",
        "message",
        "send",
        "--session",
        "t1",
        "--sender",
        "t1",
        "--recipient",
        "t2",
        "--body-file",
        body_file.to_str().unwrap(),
        "--stdin",
    ]);
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    let (_, err) = s.err(&[
        "--json",
        "task",
        "update",
        "--session",
        "t1",
        "--id",
        "task-cli",
        "--version",
        "0",
        "--status",
        "progress",
        "--body",
        "{}",
        "--body-file",
        update_file.to_str().unwrap(),
    ]);
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    let (_, err) = s.err(&[
        "--json",
        "artifact",
        "create",
        "--owner",
        "t1",
        "--kind",
        "diff",
        "--path-or-ref",
        "patch.diff",
        "--content",
        "a",
        "--content-file",
        content_file.to_str().unwrap(),
    ]);
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    let (_, err) = s.err(&[
        "--json",
        "artifact",
        "create",
        "--owner",
        "t1",
        "--kind",
        "diff",
        "--path-or-ref",
        "patch.diff",
        "--content",
        "a",
        "--stdin",
    ]);
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
}
