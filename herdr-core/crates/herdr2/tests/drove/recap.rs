use super::*;

fn submit(s: &Session, tasks: Value) -> String {
    wait_web_port(s);
    let repo = s.root.join("recap");
    init_git_repo_with_file(&repo, "input", "unchanged");
    let file = s.root.join("recap-plan.json");
    std::fs::write(&file, json!({"tasks":tasks}).to_string()).unwrap();
    let result = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    result["run"]["id"].as_str().unwrap().to_owned()
}

#[test]
fn recap_prioritizes_blockers_and_reports_omitted_items_after_reconnect() {
    let s = drove_session();
    let id = submit(
        &s,
        json!([
            {"key":"prepare","kind":"exec","exec":{"cmd":format!("echo prepared{}TAIL", "测".repeat(300))}},
            {"key":"one","deps":["prepare"],"kind":"exec","exec":{"cmd":"exit 1"}},
            {"key":"two","deps":["prepare"],"kind":"exec","exec":{"cmd":"exit 2"}},
            {"key":"downstream","deps":["one","two"],"kind":"exec","exec":{"cmd":"true"}}
        ]),
    );
    wait_until("both failures and dependency skip recorded", || {
        let state = s.json(&["drove", "wait", &id, "--now"]);
        state["taskCounts"]["skipped"] == 1 && state["messages"].as_array().unwrap().len() == 2
    });
    assert!(s.cmd().args(["server", "stop"]).output().unwrap().status.success());
    let recap = s.json(&["drove", "recap", &id, "--limit", "1"]);
    assert_eq!(recap["recap"], true);
    assert_eq!(recap["run"]["id"], id);
    assert_eq!(recap["needsAttention"], true);
    assert_eq!(recap["taskCounts"]["failed"], 2);
    assert_eq!(recap["taskCounts"]["succeeded"], 1);
    for field in ["tasks", "nextActions", "messages"] {
        assert_eq!(recap[field].as_array().unwrap().len(), 1, "{recap}");
    }
    assert_eq!(recap["tasks"][0]["status"], "failed", "{recap}");
    assert_eq!(recap["nextActions"][0]["kind"], "inspect_task", "{recap}");
    assert_eq!(recap["tasks"][0]["id"], recap["nextActions"][0]["taskId"], "{recap}");
    assert_eq!(recap["omitted"]["tasks"], 3);
    assert_eq!(recap["omitted"]["messages"], 1);
    let full = s.json(&["drove", "recap", &id]);
    assert_eq!(recap["omitted"]["actions"], full["nextActions"].as_array().unwrap().len() - 1);
    let prepared = full["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "prepare").unwrap();
    let summary = prepared["summary"].as_str().unwrap();
    assert!(summary.starts_with("prepared测") && summary.ends_with('…') && summary.chars().count() <= 241);
    assert!(!full.to_string().contains("TAIL"));
    assert!(prepared.get("exec").is_none() && prepared.get("spec").is_none() && prepared.get("result").is_none());
}

#[test]
fn retry_only_targets_the_observed_attempt_and_repeated_failures_suggest_replanning() {
    let s = drove_session();
    let id = submit(&s, json!([{"key":"run","kind":"exec","exec":{"cmd":"echo failed >&2; exit 7"}}]));
    let failed = || {
        let mut snapshot = Value::Null;
        wait_until("failed attempt and coordinator notice", || {
            snapshot = s.json(&["drove", "recap", &id]);
            snapshot["taskCounts"]["failed"] == 1 && !snapshot["messages"].as_array().unwrap().is_empty()
        });
        snapshot["nextActions"].as_array().unwrap().iter().find(|a| a["kind"] == "inspect_task").unwrap().clone()
    };
    let first = failed();
    assert_eq!(first["failureKind"], "agent_error", "{first}");
    assert_eq!(first["repeated"], false);
    assert_eq!(first["recommendation"], "repair");
    let task = first["taskId"].as_str().unwrap();
    let attempt = first["attemptId"].as_str().unwrap();
    let stale = |wrong: &str| {
        let err = s.h2(&["--json", "drove", "retry", task, "--from-attempt", wrong]);
        assert!(!err.status.success() && String::from_utf8_lossy(&err.stderr).contains("stale_attempt"), "{err:?}");
    };
    stale("att_missing");
    assert_eq!(failed()["attemptId"], attempt);
    s.json(&["drove", "retry", task, "--from-attempt", attempt]);
    let second = failed();
    assert_ne!(second["attemptId"], attempt);
    assert_eq!(second["failureKind"], "agent_error");
    assert_eq!(second["repeated"], true);
    assert_eq!(second["recommendation"], "replan", "{second}");
    stale(attempt);
    let state = s.json(&["drove", "wait", &id, "--now"]);
    assert_eq!(state["nextActions"][0], second);
    assert_eq!(s.json(&["drove", "show", &id])["attempts"].as_array().unwrap().len(), 2);
}

#[test]
fn recap_flags_output_contract_failure_for_repair() {
    let s = drove_session();
    let id = submit(
        &s,
        json!([{"key":"emit","kind":"exec","exec":{"cmd":"echo missing_json"},
        "outputSchema":{"type":"object","required":["proof"]}}]),
    );
    let state = s.json(&["drove", "wait", &id, "--timeout", "15"]);
    let action = &state["nextActions"][0];
    assert_eq!(action["kind"], "inspect_task", "{state}");
    assert_eq!(action["failureKind"], "schema");
    assert_eq!(action["recommendation"], "repair");
    assert_eq!(s.json(&["drove", "recap", &id])["nextActions"][0], *action);
}

#[test]
fn stats_separates_pending_approvals_checks_retries_and_skips() {
    let s = drove_session();
    let id = submit(
        &s,
        json!([
           {"key":"edit","kind":"exec","exec":{"cmd":"echo edited > input"},"verify":"test -s input"},
           {"key":"failure","deps":["edit"],"kind":"exec","exec":{"cmd":"exit 2"}},
           {"key":"skip","deps":["failure"],"kind":"exec","exec":{"cmd":"true"}}
        ]),
    );
    wait_until("pending delivery", || s.json(&["drove", "wait", &id, "--now"])["taskCounts"]["awaiting_approval"] == 1);
    let pending = s.json(&["drove", "stats", &id]);
    assert_eq!(pending["decided"], 0, "{pending}");
    assert!(pending["firstPassRate"].is_null());
    assert!(pending["usage"]["approvalWaitMs"].is_null());
    let _ = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &id, "--timeout", "12"]);
    let first = s.json(&["drove", "stats", "--run", &id]);
    assert_eq!(first["decided"], 2, "{first}");
    assert_eq!(first["accepted"], 1);
    assert_eq!(first["firstPassWithChecks"], 1, "{first}");
    assert_eq!(first["firstPassRate"], 0.5);
    assert!(first["usage"]["approvalWaitMs"].is_number());
    assert!(first["usage"]["verifyMs"].is_number());
    assert_eq!(first["byRole"]["exec"]["attempts"], 2);
    assert!(first["usage"]["tokens"].is_null());
    assert!(!first.to_string().contains("echo edited"));
    s.json(&["drove", "retry", "failure", "--run", &id]);
    wait_until("retry visible", || s.json(&["drove", "stats", &id])["retries"] == 1);
}
