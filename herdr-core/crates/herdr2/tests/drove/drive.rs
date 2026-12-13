use super::*;
use std::fs;
fn launch(s: &Session, goal: Value, tasks: Value) -> String {
    wait_web_port(s);
    let dir = s.root.join("autonomy");
    init_git_repo_with_file(&dir, "file", "ok");
    let file = s.root.join("drive.json");
    fs::write(&file, json!({"maxConcurrency":4,"goal":goal,"tasks":tasks}).to_string()).unwrap();
    let resp = s.json(&["drove", "plan", "--file", file.to_str().unwrap(), "--cwd", dir.to_str().unwrap()]);
    resp["run"]["id"].as_str().unwrap().to_string()
}

#[test]
fn one_authorized_recovery_reopens_skips_and_accounts_for_both_attempts() {
    let s = drove_session();
    let mark = s.root.join("sentinel");
    let id = launch(
        &s,
        json!({"recovery":{"flaky":{"idempotent":true,"retryOnce":true}}}),
        json!([
            {"key":"flaky","kind":"exec","exec":{"cmd":format!("test -e {} || (touch {} && exit 1)",mark.display(),mark.display())}},
            {"key":"child","deps":["flaky"],"kind":"exec","exec":{"cmd":"echo ok"}}
        ]),
    );
    wait_until("downstream success", || s.json(&["drove", "recap", &id])["taskCounts"]["succeeded"] == 2);
    let r = s.json(&["drove", "recap", &id]);
    assert_eq!(r["metrics"]["attempts"], 3, "{r}");
    assert_eq!(r["metrics"]["retries"], 1);
    assert!(r["history"].as_array().unwrap().iter().any(|v| v["action"] == "retry"));
    assert!(r["messages"].as_array().unwrap().is_empty());
    let delta = s.json(&["drove", "recap", &id, "--since-ms", &(r["cursorMs"].as_u64().unwrap() + 1).to_string()]);
    assert_eq!(delta["tasks"], json!([]));
    assert_eq!(delta["history"], json!([]));
    assert_eq!(delta["nextActions"][0]["kind"], "complete");
}

#[test]
fn repeated_failure_stops_and_ack_survives_daemon_reconnect() {
    let s = drove_session();
    let id = launch(
        &s,
        json!({"reminders":true,"recovery":{"broken":{"idempotent":true,"retryOnce":true}}}),
        json!([
        {"key":"broken","kind":"exec","exec":{"cmd":"exit 7"}}]),
    );
    wait_until("second failure with durable notice", || {
        let r = s.json(&["drove", "recap", &id]);
        r["metrics"]["attempts"] == 2 && r["notice"]["id"].is_string() && r["taskCounts"]["failed"] == 1
    });
    let r = s.json(&["drove", "recap", &id]);
    let notice = r["notice"]["id"].as_str().unwrap();
    assert!(!s.h2(&["drove", "ack-notice", &id, "old"]).status.success());
    let ack = s.json(&["drove", "ack-notice", &id, notice]);
    assert_eq!(ack["ok"], true);
    assert!(s.h2(&["server", "stop"]).status.success());
    let again = s.json(&["drove", "recap", &id]);
    assert_eq!(again["notice"]["acknowledgedAt"], ack["acknowledgedAt"], "{again}");
    assert_eq!(again["messages"].as_array().unwrap().len(), 1);
    assert_eq!(again["metrics"]["attempts"], 2);
}

#[test]
fn wide_dag_respects_compact_budget_and_keeps_decisions() {
    let s = drove_session();
    let mut tasks = vec![json!({"key":"root","kind":"exec","exec":{"cmd":"exit 1"}})];
    for i in 0..256 {
        tasks.push(json!({"key":format!("node{i}"),"deps":["root"],"title":"界".repeat(220),"kind":"exec","exec":{"cmd":"false"}}));
    }
    let id = launch(&s, json!({}), json!(tasks));
    wait_until_for("wide fanout settled", Duration::from_secs(45), || {
        s.json(&["drove", "recap", &id])["taskCounts"]["skipped"] == 256
    });
    let r = s.json(&["drove", "recap", &id, "--limit", "50", "--budget-bytes", "4096"]);
    assert!(r.to_string().len() <= 4096);
    assert_eq!(r["truncated"], true);
    assert_eq!(r["metrics"]["attempts"], 1);
    assert_eq!(r["nextActions"][0]["kind"], "inspect_task");
    assert_eq!(r["omitted"]["tasks"].as_u64().unwrap() as usize + r["tasks"].as_array().unwrap().len(), 257);
}

#[test]
fn multi_worker_soak_over_many_dependency_waves() {
    run_waves(None);
}

#[test]
#[ignore = "L4 requires an explicitly configured ACP adapter with isolated credentials"]
fn live_read_only_acp_waves() {
    let path = std::env::var("H2_TEST_DRIVE_ACP").expect("Provide an absolute ACP adapter executable path");
    assert!(Path::new(&path).is_absolute() && Path::new(&path).is_file());
    run_waves(Some(path));
}

fn run_waves(adapter: Option<String>) {
    let s = drove_session();
    wait_web_port(&s);
    let live = adapter.is_some();
    if let Some(exe) = adapter {
        let file = s.root.join("live.json");
        fs::write(&file,json!({"roles":{"researcher":{"label":"Researcher","access":"readonly","primary":{"agent":exe},"fallbacks":[]}}}).to_string()).unwrap();
        s.json(&["drove", "settings-set", "--file", file.to_str().unwrap(), "--consume"]);
    } else {
        configure_drove_roles(&s, &s.root.join("no-reviews"));
    }
    let waves =
        std::env::var("H2_TEST_DRIVE_WAVES").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(3).clamp(2, 100);
    let mut tasks = Vec::new();
    for i in 0..waves {
        for j in 0..4 {
            let deps = if i == 0 { vec![] } else { (0..4).map(|k| format!("wave{}-{k}", i - 1)).collect() };
            let (role, change) = if live {
                (
                    "researcher",
                    format!(
                        "Read only the file named file in this synthetic test repository. Check it contains ok. Do not modify anything. Finish via herdr2 drove worker done --outcome done --no-changes --summary 'done {i}-{j}'"
                    ),
                )
            } else {
                (
                    "coder",
                    format!(
                        "SH:sleep .1 && herdr2 drove worker done --outcome done --no-changes --summary \"done {i}-{j}\""
                    ),
                )
            };
            tasks.push(json!({"key":format!("wave{i}-{j}"),"role":role,"deps":deps,"change":change}));
        }
    }
    let id = launch(&s, json!({"reminders":true}), json!(tasks));
    wait_until_for("parallel agent waves", Duration::from_secs((if live { 180 } else { 30 }) * waves as u64), || {
        if live {
            std::thread::sleep(Duration::from_secs(1));
        }
        let r = s.json(&["drove", "recap", &id]);
        assert_eq!(r["taskCounts"]["failed"], 0, "{r}");
        assert!(r["metrics"]["running"].as_u64().unwrap() <= 4);
        r["taskCounts"]["succeeded"] == 4 * waves
    });
    let full = s.json(&["drove", "show", &id, "--full"]);
    let attempts = full["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 4 * waves);
    let workers = attempts.iter().filter_map(|a| a["workerId"].as_str()).collect::<std::collections::BTreeSet<_>>();
    assert!(workers.len() >= 2);
}

#[test]
fn takeover_requires_closed_owner_and_preserves_outstanding_decisions() {
    let s = drove_session();
    wait_web_port(&s);
    let first = run_fake(&s, &[]);
    let second = run_fake(&s, &[]);
    let dir = s.root.join("transfer");
    init_git_repo_with_file(&dir, "file", "ok");
    let file = s.root.join("transfer-plan.json");
    fs::write(
        &file,
        json!({"goal":{"reminders":true},"tasks":[{"key":"blocked","kind":"exec","exec":{"cmd":"exit 1"}}]})
            .to_string(),
    )
    .unwrap();
    let created = s
        .cmd()
        .env("H2_AGENT_ID", &first)
        .args(["--json", "drove", "plan", "--file", file.to_str().unwrap(), "--cwd", dir.to_str().unwrap()])
        .output()
        .unwrap();
    let plan: Value = serde_json::from_slice(&created.stdout).unwrap();
    let id = plan["run"]["id"].as_str().unwrap();
    let take =
        || s.cmd().env("H2_AGENT_ID", &second).args(["--json", "drove", "resume", id, "--takeover"]).output().unwrap();
    wait_until("failure notice for first coordinator", || s.json(&["drove", "recap", id])["notice"]["id"].is_string());
    let before = s.json(&["drove", "recap", id]);
    assert!(!take().status.success());
    s.json(&["kill", &first]);
    wait_until("coordinator gone", || s.json(&["drove", "recap", id])["run"]["pauseReason"] == "coordinator_closed");
    let claimed = take();
    assert!(claimed.status.success(), "{claimed:?}");
    let result: Value = serde_json::from_slice(&claimed.stdout).unwrap();
    assert_eq!(result["coordinator"]["generation"], 2);
    assert_eq!(result["coordinator"]["hostSession"], second);
    wait_until("new owner notice", || s.json(&["drove", "recap", id])["notice"]["id"].is_string());
    let after = s.json(&["drove", "recap", id]);
    assert_ne!(before["notice"]["id"], after["notice"]["id"]);
    assert_eq!(before["messages"], after["messages"]);
    assert!(!take().status.success());
}

#[test]
fn invalid_recovery_edges_or_permissions_are_rejected_before_publication() {
    let s = drove_session();
    wait_web_port(&s);
    let dir = s.root.join("preview");
    init_git_repo_with_file(&dir, "empty", "empty");
    let file = s.root.join("bad-plan.json");
    for rule in [
        json!({"idempotent":false,"retryOnce":true}),
        json!({"idempotent":true,"after":["child"]}),
        json!({"idempotent":true,"after":["absent"]}),
        json!({"idempotent":true,"split":["no exec scripts"]}),
    ] {
        fs::write(
            &file,
            json!({"goal":{"recovery":{"root":rule}},"tasks":[{"key":"root","kind":"exec","exec":{"cmd":"true"}},
            {"key":"child","deps":["root"],"kind":"exec","exec":{"cmd":"true"}}]})
            .to_string(),
        )
        .unwrap();
        let outcome =
            s.h2(&["drove", "plan", "--file", file.to_str().unwrap(), "--cwd", dir.to_str().unwrap(), "--dry-run"]);
        assert!(!outcome.status.success(), "{outcome:?}");
    }
}

#[test]
fn explicit_no_retry_conclusion_cannot_be_overridden_by_the_run_policy() {
    let s = drove_session();
    wait_web_port(&s);
    configure_drove_roles(&s, &s.root.join("none"));
    let id = launch(
        &s,
        json!({"recovery":{"reviewed":{"idempotent":true,"repairHint":"try again","split":["split"]}}}),
        json!([{"key":"reviewed","role":"coder","retryOnWorkerReported":true,
            "change":"SH:herdr2 drove worker done --outcome failed --no-retry --reason \"requires independent decision\""}]),
    );
    let result = s.json(&["drove", "wait", &id, "--timeout", "20"]);
    assert_eq!(result["taskCounts"]["failed"], 1, "{result}");
    let r = s.json(&["drove", "recap", &id]);
    assert_eq!(r["metrics"]["attempts"], 1);
    assert_eq!(r["nextActions"][0]["kind"], "inspect_task");
    assert_eq!(r["history"], json!([]));
}
