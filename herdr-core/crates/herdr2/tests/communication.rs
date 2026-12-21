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
    let script = "printf '\\033]7501;state=working:app=test\\033\\\\'\nsleep 1.5\nprintf '\\033]7501;state=idle:app=test\\033\\\\'\nexec cat\n";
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
    let read = s.json(&["message", "read", "--session", &addr, "--json"]);
    assert!(
        read["events"].as_array().unwrap().iter().any(|event| event["kind"] == "message.delivered"),
        "queued message must drain once the target is idle: {read}"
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
