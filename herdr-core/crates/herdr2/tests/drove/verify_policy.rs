//! Opt-in verification convergence: local self-checks plus one final Run full verify.
use super::*;

fn plan_submit(s: &Session, repo: &std::path::Path, name: &str, plan: Value) -> String {
    let file = s.root.join(name);
    std::fs::write(&file, plan.to_string()).unwrap();
    let out = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    out["run"]["id"].as_str().unwrap().to_owned()
}

fn log_lines(path: &std::path::Path) -> usize {
    std::fs::read_to_string(path).map(|s| s.lines().filter(|l| !l.trim().is_empty()).count()).unwrap_or(0)
}

fn coord_json(s: &Session, coord: &str, args: &[&str]) -> Value {
    let out = s.cmd().env("H2_AGENT_ID", coord).args([&["--json"], args].concat()).output().unwrap();
    assert!(out.status.success(), "h2 {args:?} failed: {}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("h2 {args:?}: bad json ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

#[test]
fn verify_policy_converges_duplicate_full_command_to_final_completion_once() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    configure_fake_coder(&s);
    let repo = s.root.join("policy-two-tasks-repo");
    delivery::init(&repo);
    let full_log = s.root.join("policy-full.log");
    let local_b_log = s.root.join("policy-local-b.log");
    let full = format!("printf 'full\\n' >> '{}' && test -f a.txt && test -f b.txt", full_log.display());
    let local_b = format!("printf 'local-b\\n' >> '{}' && test -f b.txt", local_b_log.display());
    let plan = json!({
        "objective": "converge duplicate full verification",
        "verifyPolicy": {
            "tasks": ["a", "b"],
            "localVerify": { "b": local_b }
        },
        "tasks": [
            {
                "key": "a",
                "title": "A",
                "role": "coder",
                "isolation": "worktree",
                "spec": {
                    "target": "a.txt",
                    "change": "SH:echo a > a.txt && herdr2 drove worker patch-export && herdr2 drove worker done --outcome done --check-status passed --check-summary 'local a verified' --summary 'a ready'",
                    "acceptance": "a exists",
                    "verify": full,
                    "verifyMode": "both"
                }
            },
            {
                "key": "b",
                "title": "B",
                "role": "coder",
                "isolation": "worktree",
                "spec": {
                    "target": "b.txt",
                    "change": "SH:echo b > b.txt && herdr2 drove worker patch-export && herdr2 drove worker done --outcome done --summary 'b ready'",
                    "acceptance": "b exists",
                    "verify": full
                }
            }
        ]
    });
    let file = s.root.join("policy-plan.json");
    std::fs::write(&file, plan.to_string()).unwrap();
    let dry =
        s.json(&["drove", "plan", "--dry-run", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    assert_eq!(dry["dryRun"], true, "{dry}");
    assert_eq!(dry["verifyPolicy"]["tasks"], json!(["a", "b"]), "{dry}");
    assert_eq!(dry["verifyPolicy"]["localVerify"], json!({"b": local_b}), "{dry}");
    assert_eq!(dry["verifyPolicy"]["workerCheckTasks"], json!(["a"]), "{dry}");
    assert_eq!(dry["verifyPolicy"]["command"], full, "{dry}");
    assert_eq!(dry["verifyPolicy"]["runVerifySource"], "derived", "{dry}");
    assert!(dry["verifyPolicy"]["timing"].as_str().unwrap().contains("final"), "{dry}");
    assert!(dry["verifyPolicy"]["risk"].as_str().unwrap().contains("blocks completion"), "{dry}");
    assert!(dry["warnings"].as_array().unwrap().iter().all(|w| w["kind"] != "duplicate_verify_command"), "{dry}");
    assert_eq!(s.json(&["drove", "ls"])["runs"], json!([]), "dry-run must not create a Run");

    let run = plan_submit(&s, &repo, "policy-plan-submit.json", plan);
    wait_until_for("both policy candidates ready", Duration::from_secs(15), || {
        s.json(&["drove", "wait", "--run", &run, "--now"])["taskCounts"]["awaiting_approval"] == 2
    });
    std::fs::write(repo.join("base_advance.txt"), "advanced\n").unwrap();
    delivery::git(&repo, &["add", "base_advance.txt"]);
    delivery::git(&repo, &["commit", "-m", "advance base for replay"]);
    let merged = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run, "--timeout", "25"]);
    assert_eq!(merged["settled"], true, "{merged}");
    let shown = s.json(&["drove", "show", &run]);
    let tasks = shown["tasks"].as_array().unwrap();
    assert!(tasks.iter().all(|t| t["status"] == "succeeded"), "{shown}");
    assert_eq!(shown["run"]["verifyPolicy"]["tasks"], json!(["a", "b"]), "{shown}");
    assert_eq!(
        shown["run"]["verify"].as_str().or_else(|| shown["run"]["verify"]["cmd"].as_str()),
        Some(full.as_str()),
        "derived Run verify command: {shown}"
    );
    assert_eq!(log_lines(&full_log), 0, "replay and merge verification must not run the deferred full command");
    assert!(
        log_lines(&local_b_log) >= 2,
        "selected task must run its local lightweight check during task verification and merge replay"
    );

    let completed = s.json(&["drove", "complete", "--run", &run]);
    assert_eq!(completed["run"]["status"], "done", "{completed}");
    assert!(completed["run"]["verifiedAt"].is_string(), "{completed}");
    assert_eq!(log_lines(&full_log), 1, "full command must run exactly once on the final integrated result");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "a\n");
    assert_eq!(std::fs::read_to_string(repo.join("b.txt")).unwrap(), "b\n");
}

#[test]
fn verify_policy_failure_blocks_completion_and_reverify_after_fix() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let repo = s.root.join("policy-failure-repo");
    delivery::init(&repo);
    let full_log = s.root.join("policy-failure-full.log");
    let fail_flag = s.root.join("policy-failure.flag");
    let full = format!(
        "printf 'full\\n' >> '{}' && test ! -f '{}' && test -f a.txt && test -f b.txt",
        full_log.display(),
        fail_flag.display()
    );
    let local_a = "test -f a.txt".to_string();
    let local_b = "test -f b.txt".to_string();
    let plan = json!({
        "objective": "failure blocks policy completion",
        "verifyPolicy": {
            "tasks": ["a", "b"],
            "localVerify": { "a": local_a, "b": local_b }
        },
        "tasks": [
            {
                "key": "a", "title": "A", "kind": "exec", "isolation": "worktree",
                "exec": { "cmd": "echo a > a.txt" },
                "spec": { "target": "a.txt", "change": "write a", "acceptance": "a", "verify": full }
            },
            {
                "key": "b", "title": "B", "kind": "exec", "isolation": "worktree",
                "exec": { "cmd": "echo b > b.txt" },
                "spec": { "target": "b.txt", "change": "write b", "acceptance": "b", "verify": full }
            }
        ]
    });
    let run = plan_submit(&s, &repo, "policy-failure-plan.json", plan);
    let merged = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run, "--timeout", "25"]);
    assert_eq!(merged["settled"], true, "{merged}");
    assert_eq!(log_lines(&full_log), 0);

    std::fs::write(&fail_flag, "block\n").unwrap();
    let (_, err) = s.err(&["--json", "drove", "complete", "--run", &run]);
    assert_eq!(err["error"]["kind"], "run_verify_failed", "{err}");
    let after_fail = s.json(&["drove", "show", &run]);
    assert_eq!(after_fail["run"]["status"], "active", "failed full verify must not complete: {after_fail}");
    assert!(after_fail["run"]["verifiedAt"].is_null());
    assert_eq!(after_fail["run"]["finalization"]["state"], "verify_failed", "{after_fail}");
    assert_eq!(log_lines(&full_log), 1, "failed final verify ran once and blocked completion");
    let failed_force = s.err(&["--json", "drove", "complete", "--run", &run, "--force"]);
    assert_eq!(failed_force.1["error"]["kind"], "verify_policy_requires_run_verify", "{failed_force:?}");
    assert!(after_fail["run"]["verifiedAt"].is_null());

    std::fs::remove_file(&fail_flag).unwrap();
    let completed = s.json(&["drove", "complete", "--run", &run]);
    assert_eq!(completed["run"]["status"], "done", "{completed}");
    assert!(completed["run"]["verifiedAt"].is_string());
    assert_eq!(log_lines(&full_log), 2, "re-verification runs the full command again after failure");
}

#[test]
fn default_per_task_verification_is_never_skipped_for_duplicate_commands() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let repo = s.root.join("policy-default-repo");
    delivery::init(&repo);
    let full_log = s.root.join("policy-default-full.log");
    let full = format!("printf 'full\\n' >> '{}' && true", full_log.display());
    let plan = json!({
        "objective": "default per-task verify unchanged",
        "tasks": [
            {
                "key": "a", "title": "A", "kind": "exec", "isolation": "worktree",
                "exec": { "cmd": "echo a > a.txt" },
                "spec": { "target": "a.txt", "change": "write a", "acceptance": "a", "verify": full }
            },
            {
                "key": "b", "title": "B", "kind": "exec", "isolation": "worktree",
                "exec": { "cmd": "echo b > b.txt" },
                "spec": { "target": "b.txt", "change": "write b", "acceptance": "b", "verify": full }
            }
        ]
    });
    let run = plan_submit(&s, &repo, "policy-default-plan.json", plan);
    let merged = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run, "--timeout", "25"]);
    assert_eq!(merged["settled"], true, "{merged}");
    assert!(
        log_lines(&full_log) >= 2,
        "default mode must run each task's duplicate verify command independently, got {}",
        log_lines(&full_log)
    );
    assert!(s.json(&["drove", "show", &run])["run"].get("verifyPolicy").is_none_or(Value::is_null));
}

#[test]
fn verify_policy_validation_rejects_conflicts_unsafe_targets_and_late_attachment() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let repo = s.root.join("policy-invalid-repo");
    delivery::init(&repo);
    let full = "cargo test --all".to_string();
    let base_tasks = || {
        json!([
            {"key":"a","kind":"exec","isolation":"worktree","exec":{"cmd":"true"},
             "spec":{"target":"a","change":"a","acceptance":"a","verify":full}},
            {"key":"b","kind":"exec","isolation":"worktree","exec":{"cmd":"true"},
             "spec":{"target":"b","change":"b","acceptance":"b","verify":full}}
        ])
    };
    let plan_file = |name: &str, plan: &Value| {
        let file = s.root.join(name);
        std::fs::write(&file, plan.to_string()).unwrap();
        file
    };
    let dry_err = |name: &str, plan: Value| -> Value {
        let file = plan_file(name, &plan);
        let (_, err) = s.err(&[
            "--json",
            "drove",
            "plan",
            "--dry-run",
            "--cwd",
            repo.to_str().unwrap(),
            "--file",
            file.to_str().unwrap(),
        ]);
        err
    };
    let err = dry_err("policy-missing-local.json", json!({"verifyPolicy":{"tasks":["a","b"]},"tasks":base_tasks()}));
    assert_eq!(err["error"]["kind"], "verify_policy_local_required", "{err}");
    let mismatch = json!([
        {"key":"a","kind":"exec","isolation":"worktree","exec":{"cmd":"true"},
         "spec":{"target":"a","change":"a","acceptance":"a","verify":"cmd-one"}},
        {"key":"b","kind":"exec","isolation":"worktree","exec":{"cmd":"true"},
         "spec":{"target":"b","change":"b","acceptance":"b","verify":"cmd-two"}}
    ]);
    let err = dry_err(
        "policy-mismatch.json",
        json!({"verifyPolicy":{"tasks":["a","b"],"localVerify":{"a":"true","b":"true"}},"tasks":mismatch}),
    );
    assert_eq!(err["error"]["kind"], "verify_policy_command_mismatch", "{err}");
    let err = dry_err(
        "policy-override.json",
        json!({"verify":"different full command","verifyPolicy":{"tasks":["a","b"],"localVerify":{"a":"true","b":"true"}},"tasks":base_tasks()}),
    );
    assert_eq!(err["error"]["kind"], "verify_policy_conflict", "{err}");
    let err = dry_err(
        "policy-local-equals-full.json",
        json!({"verifyPolicy":{"tasks":["a","b"],"localVerify":{"a":full,"b":"true"}},"tasks":base_tasks()}),
    );
    assert_eq!(err["error"]["kind"], "verify_policy_local_required", "{err}");
    let err = dry_err(
        "policy-single.json",
        json!({"verifyPolicy":{"tasks":["a"],"localVerify":{"a":"true"}},"tasks":base_tasks()}),
    );
    assert_eq!(err["error"]["kind"], "invalid_verify_policy", "{err}");

    let same_verify = json!({"verify":full,"verifyPolicy":{"tasks":["a","b"],"localVerify":{"a":"true","b":"true"}},"tasks":base_tasks()});
    let same_file = plan_file("policy-same-verify.json", &same_verify);
    let same_preview =
        s.json(&["drove", "plan", "--dry-run", "--cwd", repo.to_str().unwrap(), "--file", same_file.to_str().unwrap()]);
    assert_eq!(same_preview["verifyPolicy"]["runVerifySource"], "existing", "{same_preview}");
    assert_eq!(same_preview["verifyPolicy"]["command"], full, "{same_preview}");

    let valid = json!({"verifyPolicy":{"tasks":["a","b"],"localVerify":{"a":"true","b":"true"}},"tasks":base_tasks()});
    let file = plan_file("policy-valid.json", &valid);
    let preview =
        s.json(&["drove", "plan", "--dry-run", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    assert_eq!(preview["verifyPolicy"]["tasks"], json!(["a", "b"]), "{preview}");
    assert_eq!(preview["verifyPolicy"]["runVerifySource"], "derived", "{preview}");
    assert_eq!(s.json(&["drove", "ls"])["runs"], json!([]));
    let run = plan_submit(&s, &repo, "policy-valid-submit.json", valid);
    let add_file = s.root.join("policy-add.json");
    std::fs::write(
        &add_file,
        json!({"verifyPolicy":{"tasks":["a","b"],"localVerify":{"a":"true","b":"true"}},"tasks":[{
            "key":"c","kind":"exec","isolation":"worktree","exec":{"cmd":"true"},
            "spec":{"target":"c","change":"c","acceptance":"c","verify":full}
        }]})
        .to_string(),
    )
    .unwrap();
    let (_, err) = s.err(&["--json", "drove", "add", "--run", &run, "--file", add_file.to_str().unwrap()]);
    assert_eq!(err["error"]["kind"], "invalid_verify_policy", "{err}");
}

#[test]
fn verify_policy_auto_complete_runs_deferred_full_verify_once() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let repo = s.root.join("policy-autocomplete-repo");
    delivery::init(&repo);
    let full_log = s.root.join("policy-autocomplete-full.log");
    let full = format!("printf 'full\n' >> '{}' && test -f a.txt && test -f b.txt", full_log.display());
    let plan = json!({
        "objective": "auto complete with convergence policy",
        "goal": { "autoComplete": true },
        "verifyPolicy": {
            "tasks": ["a", "b"],
            "localVerify": { "a": "test -f a.txt", "b": "test -f b.txt" }
        },
        "tasks": [
            {
                "key": "a", "title": "A", "kind": "exec", "isolation": "worktree",
                "exec": { "cmd": "echo a > a.txt" },
                "spec": { "target": "a.txt", "change": "a", "acceptance": "a", "verify": full }
            },
            {
                "key": "b", "title": "B", "kind": "exec", "isolation": "worktree",
                "exec": { "cmd": "echo b > b.txt" },
                "spec": { "target": "b.txt", "change": "b", "acceptance": "b", "verify": full }
            }
        ]
    });
    let run = plan_submit(&s, &repo, "policy-autocomplete-plan.json", plan);
    let merged = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run, "--timeout", "25"]);
    assert_eq!(merged["settled"] == true || merged["run"]["status"] == "done", true, "{merged}");
    wait_until_for("automatic final verification completes", Duration::from_secs(15), || {
        let snap = s.json(&["drove", "show", &run]);
        snap["run"]["status"] == "done" && snap["run"]["verifiedAt"].is_string()
    });
    assert_eq!(log_lines(&full_log), 1, "auto completion runs deferred full verify once on final integrated tree");
}

#[test]
fn verify_policy_takeover_runs_local_check_and_defers_full_to_completion() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t-policy";
    let repo = s.root.join("policy-takeover-repo");
    delivery::init(&repo);
    let full_log = s.root.join("policy-takeover-full.log");
    let local_a_log = s.root.join("policy-takeover-local-a.log");
    let full = format!("printf 'full\n' >> '{}' && test -f a.txt && test -f b.txt", full_log.display());
    let local_a = format!("printf 'local-a\n' >> '{}' && test -f a.txt", local_a_log.display());
    let plan = json!({
        "objective": "takeover under verify convergence",
        "verifyPolicy": {
            "tasks": ["a", "b"],
            "localVerify": { "a": local_a, "b": "test -f b.txt" }
        },
        "tasks": [
            {
                "key": "a", "title": "A", "kind": "exec", "isolation": "worktree",
                "exec": { "cmd": "echo a > a.txt" },
                "spec": { "target": "a.txt", "change": "write a", "acceptance": "a", "verify": full }
            },
            {
                "key": "b", "title": "B", "kind": "exec", "isolation": "worktree",
                "exec": { "cmd": "echo b > b.txt" },
                "spec": { "target": "b.txt", "change": "write b", "acceptance": "b", "verify": full }
            }
        ]
    });
    let file = s.root.join("policy-takeover-plan.json");
    std::fs::write(&file, plan.to_string()).unwrap();
    let planned =
        coord_json(&s, coord, &["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    let run = planned["run"]["id"].as_str().unwrap().to_string();
    let mut waiting = Value::Null;
    wait_until_for("policy takeover task a awaiting approval", Duration::from_secs(30), || {
        let snap = s.json(&["drove", "show", &run]);
        if let Some(t) = snap["tasks"].as_array().and_then(|ts| ts.iter().find(|t| t["key"] == "a"))
            && t["status"] == "awaiting_approval"
        {
            waiting = snap;
            return true;
        }
        false
    });
    let task_a = waiting["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "a").unwrap();
    assert_eq!(task_a["status"], "awaiting_approval", "{waiting}");
    let pinned = delivery::candidate(task_a).to_string();
    let worktree = task_a["delivery"]["worktree"].as_str().unwrap().to_string();
    assert!(log_lines(&local_a_log) >= 1);
    assert_eq!(log_lines(&full_log), 0);

    let took = coord_json(&s, coord, &["drove", "takeover", "a", "--run", &run, "--candidate", &pinned]);
    let token = took["takeover"]["token"].as_str().unwrap().to_string();
    std::fs::write(std::path::Path::new(&worktree).join("a.txt"), "coord a\n").unwrap();
    let before = log_lines(&local_a_log);
    let verified =
        coord_json(&s, coord, &["drove", "verify", "a", "--run", &run, "--token", &token, "--summary", "coord fix"]);
    assert_eq!(verified["awaitingApproval"], true, "{verified}");
    assert!(log_lines(&local_a_log) > before, "takeover verification must run the selected local check");
    assert_eq!(log_lines(&full_log), 0, "takeover verification must not run the deferred full command");
    let candidate_a = verified["candidate"].as_str().unwrap().to_string();
    let merged_a = coord_json(&s, coord, &["drove", "merge", "a", "--run", &run, "--candidate", &candidate_a]);
    assert_eq!(merged_a["task"]["status"], "succeeded", "{merged_a}");
    let remaining = s.json(&["drove", "wait", "--run", &run, "--timeout", "15", "--full"]);
    let task_b = remaining["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "b").unwrap();
    let candidate_b = delivery::candidate(task_b).to_string();
    let merged_b = coord_json(&s, coord, &["drove", "merge", "b", "--run", &run, "--candidate", &candidate_b]);
    assert_eq!(merged_b["task"]["status"], "succeeded", "{merged_b}");
    assert_eq!(log_lines(&full_log), 0);
    let completed = coord_json(&s, coord, &["drove", "complete", "--run", &run, "--summary", "done"]);
    assert_eq!(completed["run"]["status"], "done", "{completed}");
    assert!(completed["run"]["verifiedAt"].is_string(), "{completed}");
    assert_eq!(log_lines(&full_log), 1, "full verification runs once after all tasks settle");
}
