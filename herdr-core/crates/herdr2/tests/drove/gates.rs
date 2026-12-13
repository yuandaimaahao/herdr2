use super::*;

fn submit(s: &Session, repo: &Path, plan: Value) -> String {
    let file = s.root.join("verify-plan.json");
    std::fs::write(&file, plan.to_string()).unwrap();
    let r = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    r["run"]["id"].as_str().unwrap().to_owned()
}

fn wait(s: &Session, id: &str) -> Value {
    s.json(&["drove", "wait", "--run", id, "--timeout", "15", "--full"])
}

#[test]
fn exec_review_checks_candidate_and_output_before_publishing() {
    for verdict in ["approved", "changes_requested", "unavailable"] {
        let s = drove_session();
        wait_web_port(&s);
        let repo = s.root.join("exec-review");
        init_git_repo_with_file(&repo, "input", "original");
        let reviews = s.root.join("reviews.json");
        std::fs::write(&reviews, json!([{"verdict":verdict,"summary":"exec check","findings":[]}]).to_string())
            .unwrap();
        configure_drove_roles(&s, &reviews);
        let review = if verdict == "unavailable" {
            json!({"agent":"nonexistent-drove-reviewer-for-test"})
        } else {
            json!({"criteria":"Inspect result"})
        };
        let id = submit(
            &s,
            &repo,
            json!({"tasks":[{"key":"emit","kind":"exec",
            "exec":{"cmd":"echo NEW_CONTENT > input && echo '{\"proof\":\"TEST_PROOF\"}'"},
            "review":review, "verify":"grep NEW_CONTENT input && touch test.tmp",
            "outputSchema":{"type":"object","required":["proof"]}},
            {"key":"consumer","kind":"exec","exec":{"cmd":"true"},"deps":["emit"]}]}),
        );
        let result = wait(&s, &id);
        let t = &result["tasks"][0];
        let approval = verdict == "approved";
        assert_eq!(t["status"], if approval { "awaiting_approval" } else { "failed" }, "{verdict}: {result}");
        assert_eq!(std::fs::read_to_string(repo.join("input")).unwrap(), "original");
        let snapshot = s.json(&["drove", "show", &id]);
        let a = snapshot["attempts"].as_array().unwrap().iter().find(|a| a["kind"] == "exec").unwrap();
        assert!(a["verifyLogArtifactId"].is_string(), "{a}");
        if verdict != "unavailable" {
            let prompts = read_review_prompt_log(&reviews);
            assert_eq!(prompts.len(), 1);
            assert!(prompts[0].contains("NEW_CONTENT") && prompts[0].contains("TEST_PROOF"), "{}", prompts[0]);
        }
        if approval {
            let dir = Path::new(t["delivery"]["worktree"].as_str().unwrap());
            assert!(!dir.join("test.tmp").exists());
            assert_eq!(result["tasks"][1]["status"], "pending");
            s.json(&["drove", "merge", "emit", "--run", &id, "--candidate", delivery::candidate(t)]);
            assert_eq!(wait(&s, &id)["tasks"][1]["status"], "succeeded");
        } else {
            // A failure wakes the coordinator immediately, before propagation can finish.
            assert!(matches!(result["tasks"][1]["status"].as_str(), Some("pending" | "skipped")), "{result}");
            wait_until("dependent skipped after review failure", || {
                s.json(&["drove", "show", &id])["tasks"][1]["status"] == "skipped"
            });
            assert_eq!(a["outcome"], "failed");
            if verdict == "changes_requested" {
                assert_eq!(a["failure"]["kind"], "review_rejected", "{a}");
            }
            assert!(delivery::git(&repo, &["for-each-ref", "refs/herdr2/candidates/"]).is_empty());
        }
        assert!(!repo.join("test.tmp").exists());
    }
}

#[test]
fn verify_uses_disposable_git_snapshots_and_refuses_stale_run() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("run-verify");
    init_git_repo_with_file(&repo, "input", "original");
    let cwd = repo.join("subdir");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("dirty"), "owner").unwrap();
    let marker = s.root.join("started");
    let resume = s.root.join("resume");
    let script = format!(
        "test -f dirty && touch verify.tmp && pwd > {} && while ! test -e {}; do sleep 0.05; done",
        marker.display(),
        resume.display()
    );
    let id = submit(
        &s,
        &cwd,
        json!({"verify":{"cmd":script,"timeoutSec":10},"tasks":[{"key":"probe","kind":"exec",
        "exec":{"cmd":"test -f dirty"},"verify":"test -f dirty && touch task.tmp"}]}),
    );
    let w = wait(&s, &id);
    assert_eq!(w["tasks"][0]["status"], "succeeded", "{w}");
    let mut cmd = s.cmd();
    cmd.args(["--json", "drove", "complete", &id])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = cmd.spawn().unwrap();
    wait_until("run verify in progress", || marker.exists());
    let duplicate = s.h2(&["drove", "complete", &id]);
    assert!(
        !duplicate.status.success() && String::from_utf8_lossy(&duplicate.stderr).contains("completion_in_progress"),
        "{duplicate:?}"
    );
    std::fs::write(cwd.join("dirty"), "updated").unwrap();
    std::fs::write(&resume, "ok").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        !output.status.success() && String::from_utf8_lossy(&output.stderr).contains("workspace_changed"),
        "{output:?}"
    );
    let snapshot = s.json(&["drove", "show", &id]);
    assert_eq!(snapshot["run"]["status"], "active");
    assert!(snapshot["run"]["verifiedAt"].is_null());
    let done = s.json(&["drove", "complete", &id]);
    assert!(done["run"]["finalization"]["verifiedTreeSha"].is_string(), "{done}");
    assert_eq!(done["run"]["finalization"]["verifiedTreeSha"], done["run"]["finalization"]["treeSha"]);
    assert!(!cwd.join("verify.tmp").exists());
    assert!(!cwd.join("task.tmp").exists());
    let scratch = std::fs::read_to_string(marker).unwrap();
    assert!(!Path::new(scratch.trim()).exists());
    assert_eq!(std::fs::read_to_string(cwd.join("dirty")).unwrap(), "updated");
    assert_eq!(
        delivery::git(&repo, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|s| s.starts_with("worktree "))
            .count(),
        1
    );
}

#[test]
fn failing_exec_verify_preserves_logs_and_blocks_review_and_delivery() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("exec-failure");
    init_git_repo_with_file(&repo, "input", "original");
    let reviews = s.root.join("reviews.json");
    std::fs::write(&reviews, r#"[{"verdict":"approved","summary":"must not run","findings":[]}]"#).unwrap();
    configure_drove_roles(&s, &reviews);
    let id = submit(
        &s,
        &repo,
        json!({"tasks":[{"key":"bad","kind":"exec",
      "exec":{"cmd":"echo candidate > input"},"verify":"touch bad.tmp && echo VERIFY_FAILED && exit 7","review":{}}]}),
    );
    let w = wait(&s, &id);
    assert_eq!(w["tasks"][0]["status"], "failed", "{w}");
    let snapshot = s.json(&["drove", "show", &id]);
    let attempts = snapshot["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 1);
    let a = &attempts[0];
    assert!(a["verifyLogArtifactId"].is_string(), "{a}");
    assert_eq!(a["failure"]["kind"], "verification_failed", "{a}");
    assert!(a["failure"]["message"].as_str().unwrap().contains("VERIFY_FAILED"));
    assert!(read_review_prompt_log(&reviews).is_empty());
    assert!(!repo.join("bad.tmp").exists());
    assert_eq!(std::fs::read_to_string(repo.join("input")).unwrap(), "original");
    assert!(delivery::git(&repo, &["for-each-ref", "refs/herdr2/candidates/"]).is_empty());
}

#[test]
fn cancelling_run_verify_removes_the_checkout_without_starting_repair() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("cancel-run");
    init_git_repo_with_file(&repo, "input", "original");
    let marker = s.root.join("started");
    let cmd = format!("pwd > {} && touch temporary && sleep 20", marker.display());
    let id = submit(
        &s,
        &repo,
        json!({"verify":cmd,"goal":{"autoRepair":true},
        "tasks":[{"key":"probe","kind":"exec","exec":{"cmd":"true"}}]}),
    );
    assert_eq!(wait(&s, &id)["tasks"][0]["status"], "succeeded");
    let child =
        s.cmd().args(["--json", "drove", "complete", &id]).stderr(std::process::Stdio::piped()).spawn().unwrap();
    wait_until("verify command started", || std::fs::read_to_string(&marker).is_ok_and(|s| !s.trim().is_empty()));
    s.json(&["drove", "cancel", &id]);
    let result = child.wait_with_output().unwrap();
    assert!(
        !result.status.success() && String::from_utf8_lossy(&result.stderr).contains("run_cancelled"),
        "{result:?}"
    );
    assert!(!repo.join("temporary").exists());
    assert!(!Path::new(std::fs::read_to_string(&marker).unwrap().trim()).exists());
    let snap = s.json(&["drove", "show", &id]);
    assert_eq!(snap["tasks"].as_array().unwrap().len(), 1);
    assert!(snap["run"]["verifiedAt"].is_null());
}

#[test]
fn successful_exit_after_overwriting_tracked_input_cannot_certify_a_run() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("tracked-input");
    init_git_repo_with_file(&repo, "input", "original");
    let id = submit(
        &s,
        &repo,
        json!({"verify":"echo tampered > input","tasks":[{"key":"probe","kind":"exec","exec":{"cmd":"true"}}]}),
    );
    assert_eq!(wait(&s, &id)["tasks"][0]["status"], "succeeded");
    let result = s.h2(&["drove", "complete", &id]);
    assert!(
        !result.status.success() && String::from_utf8_lossy(&result.stderr).contains("workspace_changed"),
        "{result:?}"
    );
    assert_eq!(std::fs::read_to_string(repo.join("input")).unwrap(), "original");
    assert!(s.json(&["drove", "show", &id])["run"]["verifiedAt"].is_null());
}

#[test]
fn auto_repair_is_bound_to_the_verified_graph_and_avoids_key_collisions() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("repair");
    init_git_repo_with_file(&repo, "input", "original");
    let reviews = s.root.join("reviews.json");
    std::fs::write(&reviews, "[]").unwrap();
    configure_drove_roles(&s, &reviews);
    let marker = s.root.join("check_started");
    let resume = s.root.join("finish_check");
    let verify =
        format!("touch {} && while ! test -e {}; do sleep 0.05; done; exit 1", marker.display(), resume.display());
    let id = submit(
        &s,
        &repo,
        json!({"verify":{"cmd":verify,"timeoutSec":10},"goal":{"autoRepair":true,"maxRounds":1},
        "tasks":[{"key":"repair-r1","kind":"exec","exec":{"cmd":"true"}}]}),
    );
    assert_eq!(wait(&s, &id)["tasks"][0]["status"], "succeeded");
    let first =
        s.cmd().args(["--json", "drove", "complete", &id]).stderr(std::process::Stdio::piped()).spawn().unwrap();
    wait_until("verify started", || marker.exists());
    let file = s.root.join("append.json");
    std::fs::write(&file, json!([{"key":"new","kind":"exec","exec":{"cmd":"true"}}]).to_string()).unwrap();
    s.json(&["drove", "add", "--run", &id, "--file", file.to_str().unwrap()]);
    assert_eq!(wait(&s, &id)["tasks"][1]["status"], "succeeded");
    std::fs::write(resume, "ok").unwrap();
    let out = first.wait_with_output().unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("run_changed"), "{out:?}");
    let snap = s.json(&["drove", "show", &id]);
    assert_eq!(snap["tasks"].as_array().unwrap().len(), 2);
    assert!(snap["run"]["finalization"].is_null());
    let next = s.json(&["drove", "complete", &id]);
    assert_eq!(next["repairing"], true, "{next}");
    assert_ne!(next["repairTask"]["key"], "repair-r1");
    assert_eq!(next["run"]["finalization"]["repairsUsed"], 1);
    assert!(next["run"]["finalization"]["treeSha"].is_string());
    assert!(next["run"]["verifiedAt"].is_null());
    s.json(&["drove", "cancel", &id]);
}

#[test]
fn rollback_invalidates_transitive_results_and_verified_run_only_after_git_succeeds() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("rollback");
    init_git_repo_with_file(&repo, "input", "original");
    let id = submit(
        &s,
        &repo,
        json!({"verify":{"cmd":"test -f output"},"tasks":[
            {"key":"write","kind":"exec","exec":{"cmd":"cp input output"}},
            {"key":"check","kind":"exec","deps":["write"],"exec":{"cmd":"cat output"}},
            {"key":"last","kind":"exec","deps":["check"],"exec":{"cmd":"test -f output"}},
            {"key":"other","kind":"exec","exec":{"cmd":"cat input"}}
        ]}),
    );
    let pending = wait(&s, &id);
    let task = &pending["tasks"][0];
    let tid = task["id"].as_str().unwrap();
    let candidate = delivery::candidate(task);
    s.json(&["drove", "merge", tid, "--candidate", candidate]);
    let done = wait(&s, &id);
    assert!(done["tasks"].as_array().unwrap().iter().all(|t| t["status"] == "succeeded"), "{done}");
    let completed = s.json(&["drove", "complete", &id]);
    assert!(completed["run"]["verifiedAt"].is_string());
    let undo = ["drove", "rollback", tid, "--candidate", candidate];
    std::fs::write(repo.join("output"), "edited after landing").unwrap();
    assert!(!s.h2(&undo).status.success());
    let unchanged = s.json(&["drove", "show", &id]);
    assert_eq!(unchanged["run"]["finalization"], completed["run"]["finalization"]);
    assert_eq!(unchanged["tasks"][1]["status"], "succeeded");
    assert!(unchanged["tasks"][0]["execPhase"].is_null());
    std::fs::write(repo.join("output"), "original").unwrap();
    let reverted = s.json(&undo);
    assert_eq!(reverted["invalidated"], json!(["check", "last"]));
    assert!(!repo.join("output").exists());
    let head = delivery::git(&repo, &["rev-parse", "HEAD"]);
    s.json(&undo);
    assert_eq!(delivery::git(&repo, &["rev-parse", "HEAD"]), head);
    assert!(s.cmd().args(["server", "stop"]).output().unwrap().status.success());
    let state = s.json(&["drove", "show", &id]);
    let run = &state["run"];
    assert_eq!(run["status"], "active");
    assert!(run["verifiedAt"].is_null());
    assert_eq!(run["finalization"]["state"], "invalidated");
    for k in ["treeSha", "verifiedTreeSha", "commandId", "logArtifactId"] {
        assert!(run["finalization"][k].is_null(), "{run}");
    }
    for (i, status) in ["cancelled", "skipped", "skipped", "succeeded"].into_iter().enumerate() {
        let t = &state["tasks"][i];
        assert_eq!(t["status"], status, "{t}");
        if i != 3 {
            assert!(t["result"].is_null());
        } else {
            assert_eq!(t["result"], unchanged["tasks"][i]["result"]);
        }
    }
    let refused = s.h2(&["drove", "complete", &id]);
    assert!(String::from_utf8_lossy(&refused.stderr).contains("delivery_reverted"), "{refused:?}");
    s.json(&["drove", "retry", tid]);
    let again = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &id, "--timeout", "15", "--full"]);
    assert!(again["tasks"].as_array().unwrap().iter().all(|t| t["status"] == "succeeded"), "{again}");
    assert!(s.json(&["drove", "complete", &id])["run"]["verifiedAt"].is_string());
}

#[test]
fn rollback_requires_downstream_deliveries_to_be_resolved_in_reverse_order() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("reverse");
    init_git_repo_with_file(&repo, "input", "original");
    let id = submit(
        &s,
        &repo,
        json!({"tasks":[
            {"key":"left","kind":"exec","exec":{"cmd":"cp input left"}},
            {"key":"right","kind":"exec","deps":["left"],"exec":{"cmd":"cp left right"}}
        ]}),
    );
    let first = wait(&s, &id);
    let root = &first["tasks"][0];
    let left = root["id"].as_str().unwrap();
    let token = delivery::candidate(root);
    s.json(&["drove", "merge", left, "--candidate", token]);
    let second = wait(&s, &id);
    let child = &second["tasks"][1];
    let right = child["id"].as_str().unwrap();
    let child_token = delivery::candidate(child);
    let undo = ["drove", "rollback", left, "--candidate", token];
    for pending in [true, false] {
        let out = s.h2(&undo);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains("downstream_busy") && err.contains("right"), "{err}");
        assert!(repo.join("left").exists());
        if pending {
            s.json(&["drove", "merge", right, "--candidate", child_token]);
        }
    }
    s.json(&["drove", "rollback", right, "--candidate", child_token]);
    s.json(&undo);
    assert!(!repo.join("left").exists() && !repo.join("right").exists());
}

#[test]
fn rollback_never_reuses_expanded_commands_for_changed_inputs() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("foreach-rollback");
    init_git_repo_with_file(&repo, "input", "first");
    let id = submit(
        &s,
        &repo,
        json!({"tasks":[
            {"key":"write","kind":"exec","exec":{"cmd":"cp input output && printf '[\"%s\"]' \"$(cat input)\"","parseJson":true}},
            {"key":"fan","kind":"exec","foreachFrom":{"task":"write"},"exec":{"cmd":"test '{{item}}' = first"}},
            {"key":"join","kind":"exec","deps":["fan"],"exec":{"cmd":"test -e output"}}
        ]}),
    );
    let args = ["drove", "wait", "--run", &id, "--timeout", "15", "--full"];
    let first = delivery::approve_and_wait(&s, &args);
    assert!(first["tasks"].as_array().unwrap().iter().all(|t| t["status"] == "succeeded"), "{first}");
    let root = &first["tasks"][0];
    let tid = root["id"].as_str().unwrap();
    let undo = s.json(&["drove", "rollback", tid, "--candidate", delivery::candidate(root)]);
    assert_eq!(undo["invalidated"], json!(["fan", "fan#1", "join"]));
    std::fs::write(repo.join("input"), "second").unwrap();
    s.json(&["drove", "retry", tid]);
    let second = delivery::approve_and_wait(&s, &args);
    assert_eq!(second["tasks"][1]["status"], "failed", "{second}");
    assert!(second["tasks"][1]["result"]["summary"].as_str().unwrap().contains("inputs changed"));
    assert!(second["tasks"].as_array().unwrap().iter().skip(2).all(|t| t["status"] != "succeeded"));
    assert!(!s.h2(&["drove", "complete", &id]).status.success());
}
