use super::*;

#[test]
fn explore_preserves_pending_worker_and_denies_writes() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let bind = |sandbox: &str| s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", sandbox]);
    let cmd = ["pair", "explore", "--main", &main, repo.to_str().unwrap()];
    bind("false");
    assert!(!s.h2(&cmd).status.success());
    s.json(&["pair", "unbind", "--main", &main]);
    bind("true");
    if !Command::new("bwrap").args(["--dev-bind", "/", "/", "--", "true"]).status().is_ok_and(|s| s.success()) {
        assert!(!s.h2(&cmd).status.success());
        return;
    }
    let task =
        s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo pending >> hello.txt"]);
    assert_eq!(task["status"], "pending", "{task}");
    let state = || s.json(&["pair", "status", "--main", &main])["binding"].clone();
    let before = state();
    let result = s.json(&cmd);
    let f = &result["findings"];
    assert_eq!(f["summary"], "initial", "{result}");
    assert_eq!(f["evidence"][0]["reason"], "2");
    assert_eq!(f["callChain"], serde_json::json!(["allow-once", "reject-once", "reject-once", "reject-once"]));
    assert!(result.get("candidate").is_none());
    let after = state();
    for k in ["history", "activeTask", "subAddr", "totalDispatches"] {
        assert_eq!(before[k], after[k]);
    }
    assert_eq!(after["subLive"], true);
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
}

#[test]
fn inspect_tracks_reversions_and_never_approves() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let dispatch = |task: &str| {
        s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "--verify", "test -f hello.txt", task])
    };
    let inspect = |id: &str| s.json(&["pair", "inspect", "--main", &main, "--id", id]);
    let first = dispatch("SH:echo first >> hello.txt");
    let id = first["dispatchId"].as_str().unwrap();
    let sha = first["candidate"]["commit"].as_str().unwrap();
    let view = inspect(id);
    assert_eq!(view["scope"], "full");
    assert_eq!(view["recorded"], false);
    assert!(!s.h2(&["pair", "inspect", "--main", &main, "--id", id, "--candidate", "bad"]).status.success());
    let read = s.json(&["pair", "inspect", "--main", &main, "--id", id, "--candidate", sha]);
    assert_eq!(read["recorded"], true);
    assert_eq!(inspect(id)["scope"], "unchanged");
    s.json(&["pair", "reject", "--main", &main, "--id", id]);
    assert!(!s.h2(&["pair", "merge", "--main", &main, "--id", id, "--candidate", sha]).status.success());
    let second = dispatch("SH:echo initial > hello.txt && echo new > other.txt");
    let next = second["dispatchId"].as_str().unwrap();
    let review = inspect(next);
    assert_eq!(review["scope"], "incremental", "{review}");
    assert!(review["patch"].as_str().unwrap().contains("-first"));
    assert_eq!(review["recorded"], false);
    assert_eq!(review["cumulativeFiles"], 1);
    assert!(!s.h2(&["pair", "inspect", "--main", &main, "--id", next, "--candidate", sha]).status.success());
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
}

#[test]
fn main_acp_is_metered_once_and_plan_is_advisory() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--cwd", repo.to_str().unwrap(), "--prompt", "ready"]);
    wait_until("main ready", || get(&s, &main)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let advice = s.json(&["pair", "plan", "--main", &main, "--risk", "high", "--verify", "exit 9"]);
    assert_eq!(advice["action"], "implement_review");
    assert_eq!(advice["needsReviewer"], true);
    let dispatch = serde_json::json!({"action":"dispatch","compact":true,"sync_context":false,
        "task":"TOKENS:46:13\nSH:echo pending >> hello.txt","verify_cmd":"grep pending hello.txt"});
    s.json(&["send", "--wait", &main, &format!("MCP_CALL:h2_pair:{dispatch}\nTOKENS:107:19")]);
    let state = s.json(&["pair", "status", "--main", &main]);
    let record = &state["binding"]["history"][0];
    assert_eq!(record["status"], "pending", "{record}");
    let id = record["id"].as_str().unwrap();
    let result = s.json(&["pair", "stats", "--main", &main, "--task-id", id]);
    let task = &result["tasks"][0];
    assert_eq!(task["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(task["roles"]["main"]["inputTokens"], 107, "{record}");
    assert_eq!(task["roles"]["worker"]["outputTokens"], 13, "{record}");
    assert!(task["reportedCostUsd"].is_null());
    assert_eq!(task["costIncomplete"], true);
    assert_eq!(s.json(&["pair", "plan", "--main", &main, "--new-task"])["action"], "inspect");
    assert!(!s.h2(&["pair", "stats", "--main", &main, "--task-id", "missing"]).status.success());
}
