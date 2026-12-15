use super::*;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const FILTERED: &str =
    "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 0.00s";
const EMPTY_SUITE: &str =
    "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
const MIXED: &str = "running 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.00s";
const PASSING: &str =
    "running 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";

fn shell_print(body: &str) -> String {
    format!("printf '%s\n' '{body}'")
}

fn submit(s: &Session, repo: &Path, plan: Value) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let file = s.root.join(format!("zero-tests-{}-{}.json", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&file, plan.to_string()).unwrap();
    let started = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    started["run"]["id"].as_str().unwrap().to_owned()
}

fn wait_run(s: &Session, id: &str) -> Value {
    s.json(&["drove", "wait", "--run", id, "--timeout", "15", "--full"])
}

fn init_repo(dir: &Path, filename: &str, content: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(filename), content).unwrap();
    delivery::git(dir, &["init", "-b", "main"]);
    delivery::git(dir, &["add", filename]);
    delivery::git(dir, &["commit", "-m", "init"]);
}

fn web_port(s: &Session) -> u16 {
    let mut port = 0u16;
    wait_until("drove web port", || {
        port = s.json(&["drove", "settings"])["webPort"].as_u64().unwrap_or(0) as u16;
        port > 0
    });
    port
}

fn log_text(s: &Session, run: &str, artifact: &str) -> String {
    let path = s.root.join("state/herdr2/test/drove/artifacts").join(run).join(artifact);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn api_err(s: &Session, args: &[&str]) -> Value {
    let mut full = vec!["--json"];
    full.extend_from_slice(args);
    s.err(&full).1
}

fn daemon_events(port: u16, run_id: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!(
        "GET /api/daemon/events?runId={run_id} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut body = String::new();
    stream.read_to_string(&mut body).unwrap();
    body
}

#[test]
fn zero_tests_filter_rejects_task_run_and_replay_without_code_repair() {
    let s = drove_session();
    let port = web_port(&s);
    let filtered = shell_print(FILTERED);

    let task_repo = s.root.join("zero-task");
    init_repo(&task_repo, "input", "original\n");
    let task_id = submit(
        &s,
        &task_repo,
        json!({
            "verify": "true",
            "goal": {"autoRepair": true, "maxRounds": 2},
            "tasks": [{
                "key": "probe",
                "kind": "exec",
                "exec": {"cmd": "echo candidate > feature.txt", "parseJson": false},
                "verify": filtered
            }]
        }),
    );
    let failed = wait_run(&s, &task_id);
    assert_eq!(failed["tasks"][0]["status"], "failed", "{failed}");
    assert!(failed["tasks"][0]["delivery"]["candidate"].is_null(), "{failed}");
    let snap = s.json(&["drove", "show", &task_id]);
    let attempt = snap["attempts"].as_array().unwrap().iter().find(|a| a["kind"] == "exec").unwrap();
    assert_eq!(attempt["outcome"], "failed", "{attempt}");
    assert_eq!(attempt["failure"]["kind"], "verification_failed", "{attempt}");
    let message = attempt["failure"]["message"].as_str().unwrap();
    assert!(message.contains("[zero-tests]"), "{message}");
    assert!(message.contains("check test filter syntax"), "{message}");
    assert!(!message.contains("PATCH REFRESH"), "{message}");
    let task_log = log_text(&s, &task_id, attempt["verifyLogArtifactId"].as_str().unwrap());
    assert!(task_log.contains("reason: zero_tests"), "{task_log}");
    assert!(task_log.contains("[zero-tests]"), "{task_log}");
    assert_eq!(snap["tasks"].as_array().unwrap().len(), 1, "{snap}");
    let events = daemon_events(port, &task_id);
    assert!(events.contains("matched no tests"), "{events}");
    assert_eq!(std::fs::read_to_string(task_repo.join("input")).unwrap(), "original\n");
    assert!(!task_repo.join("feature.txt").exists());

    let run_repo = s.root.join("zero-run");
    init_repo(&run_repo, "input", "original\n");
    let run_id = submit(
        &s,
        &run_repo,
        json!({
            "verify": filtered,
            "goal": {"autoRepair": true, "maxRounds": 2},
            "tasks": [{
                "key": "probe",
                "kind": "exec",
                "exec": {"cmd": "true"},
                "verify": "true"
            }]
        }),
    );
    let ready = wait_run(&s, &run_id);
    assert_eq!(ready["tasks"][0]["status"], "succeeded", "{ready}");
    let err = api_err(&s, &["drove", "complete", &run_id]);
    assert_eq!(err["error"]["kind"], "run_verify_zero_tests", "{err}");
    assert!(err["error"]["message"].as_str().unwrap().contains("check test filter syntax"), "{err}");
    let after = s.json(&["drove", "show", &run_id]);
    assert_eq!(after["tasks"].as_array().unwrap().len(), 1, "{after}");
    assert!(after["run"]["verifiedAt"].is_null(), "{after}");
    assert_eq!(after["run"]["finalization"]["state"], "verify_failed", "{after}");
    assert_eq!(after["run"]["finalization"]["repairsUsed"], 0, "{after}");
    assert!(after["run"]["finalization"]["lastFailure"].as_str().unwrap().contains("[zero-tests]"), "{after}");
    let run_log = log_text(&s, &run_id, after["run"]["finalization"]["logArtifactId"].as_str().unwrap());
    assert!(run_log.contains("reason: zero_tests"), "{run_log}");

    let replay_repo = s.root.join("zero-replay");
    init_repo(&replay_repo, "input", "original\n");
    let replay_verify =
        format!("if test -f base_only; then {}; else {}; fi", shell_print(FILTERED), shell_print(PASSING));
    let replay_id = submit(
        &s,
        &replay_repo,
        json!({
            "tasks": [{
                "key": "probe",
                "kind": "exec",
                "exec": {"cmd": "echo candidate > feature.txt", "parseJson": false},
                "verify": replay_verify
            }]
        }),
    );
    let pending = wait_run(&s, &replay_id);
    let task = &pending["tasks"][0];
    assert_eq!(task["status"], "awaiting_approval", "{pending}");
    let tid = task["id"].as_str().unwrap();
    let candidate = task["delivery"]["candidate"]["commit"].as_str().unwrap();
    std::fs::write(replay_repo.join("base_only"), "later\n").unwrap();
    delivery::git(&replay_repo, &["add", "base_only"]);
    delivery::git(&replay_repo, &["commit", "-m", "advance"]);
    let replay_err = api_err(&s, &["drove", "merge", tid, "--candidate", candidate]);
    assert_eq!(replay_err["error"]["kind"], "manual_required", "{replay_err}");
    assert!(replay_err["error"]["message"].as_str().unwrap().contains("[zero-tests]"), "{replay_err}");
    assert_eq!(std::fs::read_to_string(replay_repo.join("input")).unwrap(), "original\n");
    assert!(!replay_repo.join("feature.txt").exists());
}

#[test]
fn zero_tests_preserves_non_test_empty_suite_and_mixed_success() {
    let s = drove_session();
    web_port(&s);
    let repo = s.root.join("kept-success");
    init_repo(&repo, "input", "original\n");
    let cases = [
        ("build", "echo build finished".to_string()),
        ("empty", shell_print(EMPTY_SUITE)),
        ("mixed", shell_print(MIXED)),
    ];
    for (label, cmd) in cases {
        let id = submit(
            &s,
            &repo,
            json!({
                "verify": cmd,
                "goal": {"autoRepair": true, "maxRounds": 2},
                "tasks": [{
                    "key": "probe",
                    "kind": "exec",
                    "exec": {"cmd": "true"},
                    "verify": cmd
                }]
            }),
        );
        let pending = wait_run(&s, &id);
        assert_eq!(pending["tasks"][0]["status"], "succeeded", "{label}: {pending}");
        let done = s.json(&["drove", "complete", &id]);
        assert!(done["run"]["verifiedAt"].is_string(), "{label}: {done}");
        assert!(done["repairTask"].is_null(), "{label}: {done}");
        assert_eq!(done["run"]["finalization"]["repairsUsed"], 0, "{label}: {done}");
        let snap = s.json(&["drove", "show", &id]);
        let attempt = snap["attempts"].as_array().unwrap().iter().find(|a| a["kind"] == "exec").unwrap();
        assert_eq!(attempt["outcome"], "succeeded", "{label}: {attempt}");
        let body = log_text(&s, &id, attempt["verifyLogArtifactId"].as_str().unwrap());
        assert!(body.contains("reason: passed"), "{label}: {body}");
        assert!(!body.contains("[zero-tests]"), "{label}: {body}");
    }
}
