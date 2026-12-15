//! `spec.verifyMode` worker self-check reports: plan admission, completion gating,
//! stale-failure stickiness, and evidence persistence on attempts.

use super::*;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

fn api_err(s: &Session, args: &[&str]) -> Value {
    let mut full = vec!["--json"];
    full.extend(args);
    s.err(&full).1
}

fn dry_run_plan(s: &Session, repo: &Path, plan: Value) -> Value {
    let file = s.root.join(format!(
        "wc-admit-{}-{}.json",
        std::process::id(),
        plan["tasks"][0]["key"].as_str().unwrap_or("x")
    ));
    std::fs::write(&file, plan.to_string()).unwrap();
    api_err(s, &["drove", "plan", "--dry-run", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()])
}

fn submit(s: &Session, repo: &Path, plan_name: &str, yaml: String) -> String {
    let file = s.root.join(plan_name);
    std::fs::write(&file, yaml).unwrap();
    let started = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    started["run"]["id"].as_str().unwrap().to_owned()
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

fn attempt_for(snap: &Value, task_id: &str) -> Value {
    snap["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["taskId"] == task_id && a["kind"] == "author")
        .cloned()
        .expect("author attempt")
}

#[test]
fn verify_mode_admission_rejects_unsafe_configs_and_unsafe_edits() {
    let s = drove_session();
    wait_web_port(&s);
    let empty_reviews = s.root.join("wc-empty-reviews.json");
    std::fs::write(&empty_reviews, "[]").unwrap();
    configure_drove_roles(&s, &empty_reviews);
    let repo = s.root.join("wc-admit");
    init_git_repo_with_file(&repo, "input", "original\n");

    // exec tasks have no agent to self-report: only independent is legal.
    let err = dry_run_plan(
        &s,
        &repo,
        json!({"tasks":[{"key":"x","kind":"exec","exec":{"cmd":"true"},"verifyMode":"worker"}]}),
    );
    assert_eq!(err["error"]["kind"], "unsupported_exec_verify_mode", "{err}");

    // worker mode conflicts with an independent command.
    let err = dry_run_plan(&s, &repo, json!({"tasks":[{"key":"x","verify":"true","verifyMode":"worker"}]}));
    assert_eq!(err["error"]["kind"], "conflicting_verify_mode", "{err}");

    // both mode requires the independent command to exist.
    let err = dry_run_plan(&s, &repo, json!({"tasks":[{"key":"x","verifyMode":"both"}]}));
    assert_eq!(err["error"]["kind"], "conflicting_verify_mode", "{err}");

    // unknown mode strings are rejected at parse time.
    let err = dry_run_plan(&s, &repo, json!({"tasks":[{"key":"x","verifyMode":"sometimes"}]}));
    assert_eq!(err["error"]["kind"], "invalid_field", "{err}");

    // top-level shorthand must agree with spec.verifyMode.
    let err = dry_run_plan(
        &s,
        &repo,
        json!({"tasks":[{"key":"x","verifyMode":"worker","spec":{"target":"t","change":"c","acceptance":"a","verifyMode":"both","verify":"true"}}]}),
    );
    assert_eq!(err["error"]["kind"], "invalid_field", "{err}");

    // Legal combinations validate: worker without a command (top-level shorthand) and both with one.
    for plan in [
        json!({"tasks":[{"key":"w","verifyMode":"worker"}]}),
        json!({"tasks":[{"key":"b","verify":"true","verifyMode":"both"}]}),
    ] {
        let file = s.root.join(format!("wc-ok-{}.json", plan["tasks"][0]["key"].as_str().unwrap()));
        std::fs::write(&file, plan.to_string()).unwrap();
        let ok =
            s.json(&["drove", "plan", "--dry-run", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
        assert!(ok["dryRun"].as_bool().unwrap_or(false), "{ok}");
    }

    // Task edits revalidate the same contract (unsafe edit rejected, safe edit accepted).
    let run_id = submit(
        &s,
        &repo,
        "wc-edit-plan.json",
        json!({
            "tasks":[
                {"key":"gate","kind":"exec","exec":{"cmd":"sleep 60"}},
                {"key":"editme","deps":["gate"],"verify":"true","verifyMode":"both"}
            ]
        })
        .to_string(),
    );
    let snap = s.json(&["drove", "show", &run_id]);
    let tid = snap["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "editme").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let patch = s.root.join("wc-edit-worker.json");
    std::fs::write(&patch, json!({"verifyMode":"worker"}).to_string()).unwrap();
    let bad = api_err(&s, &["drove", "edit", &tid, "--file", patch.to_str().unwrap()]);
    assert_eq!(bad["error"]["kind"], "conflicting_verify_mode", "{bad}");
    let patch2 = s.root.join("wc-edit-clear.json");
    std::fs::write(&patch2, json!({"verify": null, "verifyMode": "worker"}).to_string()).unwrap();
    let good = s.json(&["drove", "edit", &tid, "--file", patch2.to_str().unwrap()]);
    assert_eq!(good["spec"]["verifyMode"], "worker", "{good}");
    assert!(good["spec"]["verify"].is_null(), "{good}");
}

#[test]
fn worker_check_reports_gate_completion_and_stick_to_their_attempt() {
    let s = drove_session();
    let port = wait_web_port(&s);
    let empty_reviews = s.root.join("wc-gate-reviews.json");
    std::fs::write(&empty_reviews, "[]").unwrap();
    configure_drove_roles(&s, &empty_reviews);
    let work_dir = s.root.join("wc-gate");
    delivery::init(&work_dir);

    let plan_yaml = concat!(
        "objective: worker check gating\n",
        "tasks:\n",
        "  - key: wc_worker\n",
        "    title: worker mode self-check\n",
        "    role: coder\n",
        "    spec:\n",
        "      target: marker1.ok\n",
        "      change: |\n",
        "        SH:herdr2 drove worker patch-init && echo ok > marker1.ok && herdr2 drove worker patch-export\n",
        "        SH:! herdr2 drove worker done --outcome done --summary \"missing report\"\n",
        "        SH:! herdr2 drove worker done --outcome done --summary \"blank summary\" --check-status passed\n",
        "        SH:herdr2 drove worker done --outcome done --summary \"worker mode ok\" --check-status passed --check-summary \"test -f marker1.ok\"\n",
        "      acceptance: marker1.ok exists\n",
        "      verifyMode: worker\n",
        "  - key: wc_stale\n",
        "    title: independent mode stale failure sticks\n",
        "    role: coder\n",
        "    spec:\n",
        "      target: marker2.ok\n",
        "      change: |\n",
        "        SH:herdr2 drove worker patch-init && echo ok > marker2.ok && herdr2 drove worker patch-export\n",
        "        SH:! herdr2 drove worker done --outcome done --summary \"self failed\" --check-status failed --check-summary \"build broke\"\n",
        "        SH:! herdr2 drove worker done --outcome done --summary \"omit report now\"\n",
        "        SH:herdr2 drove worker done --outcome done --summary \"recovered\" --check-status passed --check-summary \"re-ran suite green\"\n",
        "      acceptance: marker2.ok exists\n",
        "      verify: \"test -f marker2.ok\"\n",
        "  - key: wc_both\n",
        "    title: both mode needs report and command\n",
        "    role: coder\n",
        "    spec:\n",
        "      target: marker3.ok\n",
        "      change: |\n",
        "        SH:herdr2 drove worker patch-init && echo ok > marker3.ok && herdr2 drove worker patch-export\n",
        "        SH:! herdr2 drove worker done --outcome done --summary \"no check report\"\n",
        "        SH:herdr2 drove worker done --outcome done --summary \"both mode ok\" --check-status passed --check-summary \"suite green\"\n",
        "      acceptance: marker3.ok exists\n",
        "      verify: \"test -f marker3.ok\"\n",
        "      verifyMode: both\n",
    );
    let run_id = submit(&s, &work_dir, "wc-gate-plan.yaml", plan_yaml.to_string());

    let settled = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "40"]);
    assert_eq!(settled["settled"], true, "worker check run should settle: {settled}");

    let snap = s.json(&["drove", "show", &run_id]);
    let by_key = |k: &str| {
        snap["tasks"].as_array().unwrap().iter().find(|t| t["key"] == k).cloned().unwrap_or_else(|| panic!("task {k}"))
    };
    for key in ["wc_worker", "wc_stale", "wc_both"] {
        let t = by_key(key);
        assert_eq!(t["status"], "succeeded", "{key}: {t}");
    }
    assert_eq!(by_key("wc_worker")["result"]["summary"], "worker mode ok");
    assert_eq!(by_key("wc_stale")["result"]["summary"], "recovered");
    assert_eq!(by_key("wc_both")["result"]["summary"], "both mode ok");

    // Evidence is bound to each attempt: worker mode leaves no independent verify log,
    // both mode keeps one, and every settled attempt carries the final passed report.
    let att_worker = attempt_for(&snap, by_key("wc_worker")["id"].as_str().unwrap());
    assert_eq!(att_worker["workerCheck"]["status"], "passed", "{att_worker}");
    assert_eq!(att_worker["workerCheck"]["summary"], "test -f marker1.ok");
    assert!(
        att_worker["verifyLogArtifactId"].is_null(),
        "worker mode must not run an independent command: {att_worker}"
    );

    let att_stale = attempt_for(&snap, by_key("wc_stale")["id"].as_str().unwrap());
    assert_eq!(att_stale["workerCheck"]["status"], "passed", "{att_stale}");
    assert_eq!(att_stale["workerCheck"]["summary"], "re-ran suite green");
    assert!(att_stale["verifyLogArtifactId"].is_string(), "independent command must still run: {att_stale}");

    let att_both = attempt_for(&snap, by_key("wc_both")["id"].as_str().unwrap());
    assert_eq!(att_both["workerCheck"]["status"], "passed", "{att_both}");
    assert!(att_both["verifyLogArtifactId"].is_string(), "both mode must also run the command: {att_both}");

    // Every rejection was recorded as a daemon event; nothing settled silently.
    let events = daemon_events(port, &run_id);
    assert!(events.contains("\"kind\":\"worker_check\""), "{events}");
    assert!(events.contains("requires a passed workerCheck report"), "{events}");
    assert!(events.contains("worker reported its own checks failed"), "{events}");
    assert_eq!(events.matches("\"kind\":\"worker_check\"").count(), 5, "{events}");
}
