use super::*;

pub(super) fn has_bwrap() -> bool {
    cfg!(target_os = "linux")
        && Command::new("bwrap").args(["--dev-bind", "/", "/", "--", "true"]).status().is_ok_and(|s| s.success())
}

#[test]
fn restricted_admission_refuses_missing_backend_and_writable_reviews() {
    let mut s = drove_session();
    s.env.push(("H2_DROVE_SANDBOX".into(), "off".into()));
    let repo = s.root.join("repo");
    init_git_repo_with_file(&repo, "data", "seed");
    let file = s.root.join("review.json");
    let args = ["drove", "plan", "--file", file.to_str().unwrap(), "--cwd", repo.to_str().unwrap(), "--dry-run"];
    let mut plan = json!({"objective":"read", "goal":{"reviewerAccess":"restricted"},"tasks":[
        {"key":"audit","title":"Audit","role":"reviewer","spec":{"target":"data","change":"Audit","acceptance":"ok"}}]});
    std::fs::write(&file, plan.to_string()).unwrap();
    let (_, e) = s.err(&args);
    assert!(e.to_string().contains("bwrap"), "{e}");
    plan["goal"]["reviewerAccess"] = json!("prompt");
    std::fs::write(&file, plan.to_string()).unwrap();
    assert_eq!(s.json(&args)["dryRun"], true);
    if !has_bwrap() {
        return;
    }
    let auto = drove_session();
    plan["goal"]["reviewerAccess"] = json!("restricted");
    plan["tasks"][0]["role"] = json!("coder");
    for mode in ["breaker", "hybrid"] {
        plan["tasks"][0]["review"] = json!({"mode":mode});
        std::fs::write(&file, plan.to_string()).unwrap();
        let (_, e) = auto.err(&args);
        assert!(e.to_string().contains("restricted"), "{e}");
    }
}

#[test]
fn restricted_acp_inline_and_standalone_reviewers_deny_real_writes() {
    if !has_bwrap() {
        return;
    }
    let s = drove_session();
    let repo = s.root.join("repo");
    init_git_repo_with_file(&repo, "data", "seed");
    let checkout = s.root.join("checkout");
    let rev = s.root.join("review.json");
    let marker = s.root.join("blocked");
    let attempt = format!(
        "SH:dir=$(cat '{}') && test -f \"$dir/data\" && test -f '{}/data' && ! touch \"$dir/illegal\" && ! touch '{}/illegal' && echo denied > '{}'",
        checkout.display(),
        repo.display(),
        repo.display(),
        marker.display()
    );
    let script = json!([
        {"verdict":"approved","summary":"inline","findings":[],"steps":["ASSERT_ENV:H2_DROVE_ACCESS=readonly",attempt]},
        {"verdict":"approved","summary":"standalone","steps":["ASSERT_ENV:H2_DROVE_ACCESS=readonly",
          "PERM:none:mcp__buildlink__server_edit",
          "SH:! touch illegal && herdr2 drove worker done --outcome done --summary ok --data '{\"verdict\":\"approved\"}'"]}
    ]);
    std::fs::write(&rev, script.to_string()).unwrap();
    configure_drove_roles(&s, &rev);
    let file = s.root.join("plan.json");
    let plan = json!({"objective":"audit","goal":{"reviewerAccess":"restricted"},"maxConcurrency":1,"tasks":[
        {"key":"author","title":"Edit","role":"coder","review":{"maxRounds":1},"spec":{"target":"data",
        "change":format!("SH:pwd > '{}' && herdr2 drove worker patch-init && echo updated > data && herdr2 drove worker patch-export && herdr2 drove worker done --outcome done --summary updated",checkout.display()),"acceptance":"updated"}},
        {"key":"audit","title":"Audit","role":"reviewer","deps":["author"],"spec":{"target":"data","change":"Audit","acceptance":"ok"}}]});
    std::fs::write(&file, plan.to_string()).unwrap();
    let p = s.json(&["drove", "plan", "--file", file.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    let id = p["run"]["id"].as_str().unwrap();
    let waited = delivery::approve_and_wait(&s, &["drove", "wait", "--run", id, "--timeout", "20"]);
    for t in waited["tasks"].as_array().unwrap() {
        assert_eq!(t["status"], "succeeded", "{t}");
    }
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "denied\n");
    assert!(!repo.join("illegal").exists());
    let snap = s.json(&["drove", "show", id]);
    let reviewers: Vec<_> = snap["workers"].as_array().unwrap().iter().filter(|w| w["role"] == "reviewer").collect();
    assert_eq!(reviewers.len(), 2, "{reviewers:?}");
    assert!(reviewers.iter().any(|w| {
        let o = s.cmd().args(["read", "--wait", w["h2Agent"].as_str().unwrap()]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).contains("perm:mcp__buildlink__server_edit=selected:reject")
    }));
}

#[test]
fn explore_parallel_researchers_return_structured_evidence_and_deny_writes() {
    if !has_bwrap() {
        return;
    }
    let s = drove_session();
    let repo = s.root.join("repo");
    init_git_repo_with_file(&repo, "data", "seed");
    let response = json!({"conclusions":["seed"],"evidence":[{"source":"data","line":1,"detail":"seed","callChain":["read"]}],"risks":[],"openQuestions":[]});
    let entry = json!({"verdict":"approved","summary":"done","steps":[
      "ASSERT_ENV:H2_DROVE_ACCESS=readonly","ASSERT_ENV:H2_DROVE_ROLE=researcher",
      format!("SH:test -f data && ! touch illegal && herdr2 drove worker done --outcome done --summary found --data '{response}'")
    ]});
    let rev = s.root.join("research.json");
    std::fs::write(&rev, json!([entry, entry]).to_string()).unwrap();
    configure_drove_roles(&s, &rev);
    let out = s.json(&[
        "drove",
        "explore",
        "Locate data",
        "Find callers",
        "--cwd",
        repo.to_str().unwrap(),
        "--max-concurrency",
        "2",
        "--wait",
        "--timeout",
        "20",
    ]);
    assert_eq!(out["settled"], true, "{out}");
    let tasks = out["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2, "{out}");
    for t in tasks {
        assert_eq!(t["status"], "succeeded", "{out}");
        assert_eq!(t["data"], response);
    }
    let id = out["runId"].as_str().unwrap();
    let snapshot = s.json(&["drove", "show", id, "--full"]);
    assert_eq!(snapshot["run"]["exploration"], true);
    assert_eq!(snapshot["run"]["maxConcurrency"], 2);
    assert_eq!(snapshot["workers"].as_array().unwrap().len(), 2);
    assert!(!repo.join("illegal").exists());
    let (code, err) = s.err(&[
        "drove",
        "add",
        "--run",
        id,
        "--key",
        "bad",
        "--title",
        "Bad",
        "--role",
        "coder",
        "--change",
        "modify data",
    ]);
    assert_ne!(code, 0);
    assert!(err.to_string().contains("exploration_locked"), "{err}");
}

#[test]
fn explore_rejects_writable_researcher_without_creating_run() {
    if !has_bwrap() {
        return;
    }
    let s = drove_session();
    let repo = s.root.join("repo");
    init_git_repo_with_file(&repo, "data", "seed");
    let cfg = s.root.join("settings.json");
    std::fs::write(&cfg,json!({"roles":{"researcher":{"access":"writable","primary":{"agent":fake_acp_spec(),"effort":"medium"},"fallbacks":[]}}}).to_string()).unwrap();
    s.json(&["drove", "settings-set", "--file", cfg.to_str().unwrap(), "--consume"]);
    let (_, err) = s.err(&["drove", "explore", "Audit", "--cwd", repo.to_str().unwrap()]);
    assert!(err.to_string().contains("invalid_exploration"), "{err}");
    let runs = s.json(&["drove", "ls"]);
    assert!(!runs.to_string().contains("Audit"), "{runs}");
}
