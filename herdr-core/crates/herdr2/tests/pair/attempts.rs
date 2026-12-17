use super::*;
use std::path::Path;

fn setup(subdir: &str) -> (Session, String) {
    setup_session(Session::new(), subdir)
}

fn setup_session(s: Session, subdir: &str) -> (Session, String) {
    configure_fake_preset(&s);
    let repo = s.root.join("repo");
    init_git_repo(&repo);
    let cwd = repo.join(subdir);
    std::fs::create_dir_all(&cwd).unwrap();
    let main = spawn_mock_claude_terminal(&s, cwd.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    (s, main)
}

fn dispatch(s: &Session, main: &str, args: &[&str]) -> Value {
    s.json(&[&["pair", "dispatch", "--main", main, "--sync-context", "false"][..], args].concat())
}

#[test]
fn strict_rework_preserves_prior_edits_even_when_worker_undoes_them() {
    let (s, main) = setup("");
    let first = dispatch(&s, &main, &["SH:echo first >> hello.txt; echo first > b.txt; printf '\\000x' > binary"]);
    assert_eq!(first["status"], "pending", "{first}");
    s.json(&["pair", "reject", "--main", &main]);
    let second = dispatch(
        &s,
        &main,
        &[
            "--files",
            "b.txt",
            "--strict-files",
            "--verify",
            "grep -q first hello.txt && test -f binary",
            "SH:echo initial > hello.txt; echo second >> b.txt; mv binary moved; echo extra > rogue",
        ],
    );
    assert_eq!(first["taskId"], first["dispatchId"]);
    assert_eq!(second["taskId"], first["taskId"]);
    assert_ne!(second["dispatchId"], first["dispatchId"]);
    assert_eq!(second["status"], "pending", "{second}");
    let dir = Path::new(second["worktree"].as_str().unwrap());
    assert_eq!(std::fs::read(dir.join("binary")).unwrap(), b"\0x");
    assert!(!dir.join("moved").exists() && !dir.join("rogue").exists());
    assert_eq!(std::fs::read_to_string(dir.join("hello.txt")).unwrap(), "initial\nfirst\n");
    assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "first\nsecond\n");
    assert_eq!(second["files"].as_array().unwrap().len(), 3);
    assert!(second["unhintedFiles"].is_null(), "{second}");
    assert_eq!(std::fs::read_to_string(s.root.join("repo/hello.txt")).unwrap(), "initial\n");
}

#[test]
fn strict_subdirectory_hints_do_not_match_sibling_files() {
    let (s, main) = setup("pkg");
    for hint in ["src/foo.txt", "pkg/src/foo.txt", "src/*.txt", "./src/./foo.txt", "src\\foo.txt"] {
        let result = dispatch(
            &s,
            &main,
            &[
                "--files",
                hint,
                "--strict-files",
                "SH:mkdir -p src ../sibling/src; echo good > src/foo.txt; echo wrong > ../sibling/src/foo.txt",
            ],
        );
        assert_eq!(result["status"], "pending", "{result}");
        assert_eq!(result["files"][0]["path"], "pkg/src/foo.txt", "{result}");
        assert_eq!(result["revertedUnhintedFiles"], serde_json::json!(["sibling/src/foo.txt"]));
        s.json(&["pair", "rollback", "--main", &main]);
    }
    for hint in ["../foo", "/tmp/foo", "C:\\foo", "."] {
        let (_, err) =
            s.err(&["--json", "pair", "dispatch", "--main", &main, "--strict-files", "--files", hint, "SH:touch bad"]);
        assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    }
}

#[test]
fn failed_pin_finishes_both_sync_and_background_attempts() {
    for background in [false, true] {
        let (s, main) = setup("");
        let mut args = vec!["--json", "pair", "dispatch", "--main", &main, "--sync-context", "false"];
        if background {
            args.push("--no-wait");
        }
        args.push("SH:echo retained >> hello.txt; git init -q empty-repo");
        if background {
            assert_eq!(s.json(&args[1..])["status"], "dispatching");
        } else {
            let (_, err) = s.err(&args);
            assert!(err["error"]["message"].as_str().unwrap().contains("pinning"), "{err}");
        }
        let status = || s.json(&["pair", "status", "--main", &main])["binding"].clone();
        if background {
            wait_until("pin failure settles", || status()["status"] == "error");
        }
        let binding = status();
        assert_eq!(binding["status"], "error", "{binding}");
        assert!(binding["activeDispatchId"].is_null());
        assert!(binding["lastError"].as_str().unwrap().contains("pinning"));
        assert_eq!(binding["history"][0]["status"], "error");
        let dir = Path::new(binding["activeWorktree"].as_str().unwrap());
        std::fs::remove_dir_all(dir.join("empty-repo")).unwrap();
        s.json(&["pair", "reset", "--main", &main]);
        let retry = dispatch(&s, &main, &["--verify", "grep -q retained hello.txt", "retry"]);
        assert_eq!(retry["status"], "pending", "{retry}");
        assert_eq!(status()["history"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn explicit_switch_resets_failures_and_preserves_recovery() {
    let (s, main) = setup("");
    let a = dispatch(&s, &main, &["--verify", "false", &reported("SH:echo partial >> hello.txt", "failed")]);
    let b = dispatch(&s, &main, &["--new-task", "--verify", "false", &reported("SH:echo next > b.txt", "failed")]);
    assert_ne!(a["taskId"], b["taskId"]);
    assert_eq!(b["taskId"], b["dispatchId"]);
    assert_eq!(b["consecutiveFailures"], 1, "{b}");
    assert_eq!(b["files"].as_array().unwrap().len(), 1, "{b}");
    let recovered = Command::new("git")
        .current_dir(s.root.join("repo"))
        .args(["show", &format!("refs/herdr2/recovery/{}:hello.txt", a["dispatchId"].as_str().unwrap())])
        .output()
        .unwrap();
    assert_eq!(recovered.stdout, b"initial\npartial\n");
}

#[test]
fn worker_failure_is_retained_without_core_execution_or_retry() {
    let (s, main) = setup("");
    let marker = s.root.join("core-executed");
    let r = dispatch(
        &s,
        &main,
        &["--verify", &format!("touch {}", marker.display()), &reported("SH:echo worker >> hello.txt", "failed")],
    );
    assert_eq!(r["status"], "verify_failed", "{r}");
    assert_eq!(r["workerCheck"]["status"], "failed");
    assert!(r["verify"].is_null() && !marker.exists());
    assert_eq!(s.json(&["pair", "status", "--main", &main])["binding"]["history"].as_array().unwrap().len(), 1);
    assert!(!s.h2(&["pair", "merge", "--main", &main]).status.success());
}

#[test]
fn strict_scope_reports_fully_reverted_attempts_and_keeps_the_previous_tree() {
    let (s, main) = setup("");
    let first = dispatch(&s, &main, &["--strict-files", "--files", "other", "SH:echo rogue > rogue"]);
    assert_eq!(first["status"], "workspace_changed", "{first}");
    assert!(first["summary"].as_str().unwrap().contains("--strict-files"));
    assert_eq!(first["revertedUnhintedFiles"], serde_json::json!(["rogue"]));
    let kept = dispatch(&s, &main, &["SH:echo keep >> hello.txt"]);
    assert_eq!(kept["status"], "pending", "{kept}");
    s.json(&["pair", "reject", "--main", &main]);
    let undo = dispatch(&s, &main, &["--strict-files", "--files", "other", "SH:echo initial > hello.txt"]);
    assert_eq!(undo["status"], "workspace_changed", "{undo}");
    assert_eq!(undo["taskId"], kept["taskId"]);
    assert_eq!(undo["revertedUnhintedFiles"], serde_json::json!(["hello.txt"]));
    let wt = Path::new(undo["worktree"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(wt.join("hello.txt")).unwrap(), "initial\nkeep\n");
    assert!(!s.h2(&["pair", "merge", "--main", &main]).status.success());
}

#[test]
fn recovery_ref_failure_stops_a_task_switch_before_cleaning_the_checkout() {
    let (s, main) = setup("");
    let failed = dispatch(&s, &main, &["--verify", "false", &reported("SH:echo partial >> hello.txt", "failed")]);
    let repo = s.root.join("repo");
    let lock = repo.join(".git/refs/herdr2/recovery").join(format!("{}.lock", failed["dispatchId"].as_str().unwrap()));
    std::fs::write(&lock, "").unwrap();
    let (_, err) = s.err(&["--json", "pair", "dispatch", "--main", &main, "--new-task", "SH:touch wrong"]);
    std::fs::remove_file(lock).unwrap();
    assert!(err["error"]["message"].as_str().unwrap().contains("ref"), "{err}");
    let status = s.json(&["pair", "status", "--main", &main]);
    let b = &status["binding"];
    assert_eq!(b["history"].as_array().unwrap().len(), 1, "{status}");
    assert_eq!(b["history"][0]["taskId"], failed["taskId"]);
    assert_eq!(b["consecutiveFailures"], 1);
    let wt = Path::new(failed["worktree"].as_str().unwrap());
    assert!(!wt.join("wrong").exists());
    assert_eq!(std::fs::read_to_string(wt.join("hello.txt")).unwrap(), "initial\npartial\n");
    let retry = dispatch(&s, &main, &["--new-task", "SH:touch right"]);
    assert_ne!(retry["taskId"], failed["taskId"]);
    assert_eq!(retry["files"].as_array().unwrap().len(), 1);
    assert_eq!(retry["files"][0]["path"], "right");
}

#[test]
fn commit_delivery_works_without_a_patch_directory() {
    let mut s = Session::new();
    let temp = s.root.join("tmp");
    std::fs::create_dir(&temp).unwrap();
    s.env.push(("TMPDIR".into(), temp.to_string_lossy().into_owned()));
    configure_fake_preset(&s);
    let repo = s.root.join("repo");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let blocked = temp.join("herdr2-pair-diffs");
    std::fs::write(&blocked, "not a directory").unwrap();
    let first = dispatch(&s, &main, &["SH:echo retained >> hello.txt"]);
    assert_eq!(first["status"], "pending", "{first}");
    assert!(first["patchFile"].is_null());
    let id = first["dispatchId"].as_str().unwrap();
    s.json(&["pair", "reject", "--main", &main]);
    let retry = dispatch(&s, &main, &["SH:echo revised >> hello.txt"]);
    assert_eq!(retry["status"], "pending", "{retry}");
    let old = s.json(&["pair", "diff", "--main", &main, "--id", id]);
    let patch = old["patch"].as_str().unwrap();
    assert!(patch.contains("+retained") && !patch.contains("+revised"), "{old}");
    let retained = Command::new("git")
        .current_dir(&repo)
        .args(["rev-parse", first["postRef"].as_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&retained.stdout).trim(), first["candidate"]["commit"]);
    assert_eq!(std::fs::read_to_string(blocked).unwrap(), "not a directory");
}

#[test]
fn isolated_daemon_restart_retires_a_running_attempt_exactly_once() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("restart");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--keep", "--cwd", repo.to_str().unwrap(), "--prompt", "ready"]);
    wait_until("main ready", || get(&s, &main)["turn"].as_u64().is_some_and(|n| n >= 1));
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let started = dispatch(&s, &main, &["--no-wait", "SH:echo kept >> hello.txt; sleep 15"]);
    let wt = Path::new(started["worktree"].as_str().unwrap());
    wait_until("worker write", || std::fs::read_to_string(wt.join("hello.txt")).unwrap_or_default().contains("kept"));
    let (_, busy) = s.err(&["--json", "pair", "unbind", "--main", &main, "--keep-sub"]);
    assert_eq!(busy["error"]["kind"], "busy", "{busy}");
    for _ in 0..2 {
        s.json(&["server", "restart"]);
        let status = s.json(&["pair", "status", "--main", &main]);
        let b = &status["binding"];
        assert!(b["activeDispatchId"].is_null(), "{status}");
        assert_eq!(b["history"].as_array().unwrap().len(), 1, "{status}");
        assert_eq!(b["history"][0]["id"], started["dispatchId"]);
        assert_eq!(b["history"][0]["status"], "error", "{status}");
        assert_eq!(b["totalDispatches"], 1);
        assert_eq!(b["consecutiveFailures"], 1);
    }
    s.json(&["pair", "reset", "--main", &main]);
    let retry = dispatch(&s, &main, &["--verify", "grep -q kept hello.txt", "retry"]);
    assert_eq!(retry["taskId"], started["taskId"]);
    assert_eq!(retry["status"], "pending", "{retry}");
    assert_eq!(std::fs::read_to_string(wt.join("hello.txt")).unwrap(), "initial\nkept\n");
}

#[test]
fn check_hints_reach_the_worker_without_core_execution() {
    let (s, main) = setup("pkg");
    let marker = s.root.join("core-executed");
    let task = reported(
        r#"SH:echo "$H2_TEST_PROMPT" | grep -q 'check-only-marker' && echo "$H2_TEST_PROMPT" | grep -q 'verify-only-marker' && touch source"#,
        "passed",
    );
    let r = dispatch(
        &s,
        &main,
        &[
            "--verify",
            &format!("touch {} verify-only-marker", marker.display()),
            "--check",
            &format!("touch {} check-only-marker", marker.display()),
            &task,
        ],
    );
    assert!(!marker.exists() && r["verify"].is_null());
    assert_eq!(r["status"], "pending", "{r}");
    assert_eq!(r["workerCheck"]["status"], "passed");
    assert!(Path::new(r["worktree"].as_str().unwrap()).join("pkg/source").exists());
}

#[test]
fn main_takes_over_and_finishes_in_one_step() {
    let (s, main) = setup("");
    let failed = dispatch(
        &s,
        &main,
        &["--verify", "grep -q fixed hello.txt", &reported("SH:echo broken >> hello.txt", "failed")],
    );
    let id = failed["dispatchId"].as_str().unwrap();
    let task = failed["taskId"].as_str().unwrap();
    let owner = s.root.join("repo/hello.txt");
    let take = s.json(&["pair", "takeover", "--main", &main, "--id", id]);
    assert_eq!(take["taskId"], task);
    assert_eq!(take["worktree"], failed["worktree"]);
    assert!(take["recoveryRef"].is_string());
    assert!(!s.h2(&["pair", "dispatch", "--main", &main, "--new-task", "SH:touch bad"]).status.success());
    assert!(!s.h2(&["pair", "finish", "--main", &main, "--task-id", "stale"]).status.success());
    assert!(!s.h2(&["pair", "finish", "--main", &main, "--id", "stale"]).status.success());
    let view = s.json(&["pair", "status", "--main", &main]);
    let active = &view["binding"]["activeTask"];
    assert_eq!(active["phase"], "taken_over", "{active}");
    assert!(active["nextActions"].as_array().unwrap().contains(&Value::from("finish")));
    let wt = Path::new(take["worktree"].as_str().unwrap());
    std::fs::write(wt.join("hello.txt"), "fixed\n").unwrap();
    let result = s.json(&["pair", "finish", "--main", &main]);
    assert_eq!(result["status"], "merged", "{result}");
    assert_ne!(result["dispatchId"], id);
    let view = s.json(&["pair", "status", "--main", &main]);
    assert!(view["binding"]["takeover"].is_null());
    let last = &view["binding"]["history"][1];
    assert_eq!(last["taskId"], task);
    assert_eq!(last["status"], "merged");
    assert!(last["review"].is_null() && last["verify"].is_null() && last["workerCheck"].is_null());
    assert!(!s.h2(&["pair", "finish", "--main", &main]).status.success());
    assert_eq!(std::fs::read_to_string(&owner).unwrap(), "fixed\n");
    assert_eq!(dispatch(&s, &main, &["new"])["status"], "done");
}

#[test]
fn takeover_requires_a_fresh_rollback_preview() {
    let (s, main) = setup("");
    let r = dispatch(&s, &main, &["SH:echo sub >> hello.txt"]);
    let id = r["dispatchId"].as_str().unwrap();
    assert!(!s.h2(&["pair", "takeover", "--main", &main, "--id", id]).status.success());
    s.json(&["pair", "reject", "--main", &main]);
    s.json(&["pair", "takeover", "--main", &main, "--id", id]);
    s.json(&["pair", "reset", "--main", &main]);
    let wt = Path::new(r["worktree"].as_str().unwrap());
    std::fs::write(wt.join("added.txt"), "first").unwrap();
    let preview = || s.json(&["pair", "rollback", "--main", &main, "--dry-run"]);
    let before = preview();
    assert!(before["affectedFiles"].as_array().unwrap().iter().any(|p| p == "added.txt"), "{before}");
    std::fs::write(wt.join("added.txt"), "second").unwrap();
    let discard = |tree: &str| s.h2(&["pair", "rollback", "--main", &main, "--id", id, "--expected-tree", tree]);
    assert!(!discard(before["expectedTree"].as_str().unwrap()).status.success());
    assert_eq!(std::fs::read_to_string(wt.join("added.txt")).unwrap(), "second");
    assert!(discard(preview()["expectedTree"].as_str().unwrap()).status.success());
    assert!(!wt.join("added.txt").exists());
    assert_eq!(dispatch(&s, &main, &["next"])["status"], "done");
}

#[test]
fn skipped_and_malformed_checks_are_never_passes() {
    for status in ["skipped", "invalid"] {
        let (s, main) = setup("");
        let r = dispatch(&s, &main, &[&reported("SH:touch worker", status)]);
        assert_eq!(r["status"], "pending", "{r}");
        if status == "skipped" {
            assert_eq!(r["workerCheck"]["status"], status);
        } else {
            assert!(r["workerCheck"].is_null());
        }
        assert!(r["verify"].is_null());
    }
}

#[test]
fn finish_without_remaining_changes_closes_takeover() {
    let (s, main) = setup("");
    let r = dispatch(&s, &main, &[&reported("SH:touch worker", "failed")]);
    s.json(&["pair", "takeover", "--main", &main]);
    std::fs::remove_file(Path::new(r["worktree"].as_str().unwrap()).join("worker")).unwrap();
    let done = s.json(&["pair", "finish", "--main", &main]);
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["merged"], false);
    assert!(s.json(&["pair", "status", "--main", &main])["binding"]["takeover"].is_null());
}

#[test]
fn remote_takeover_and_finish_use_the_target_machine() {
    let (remote, main) = setup("");
    let mut local = Session::new();
    local.env.push(fake_ssh(&local, &[("rohan", &remote)]));
    local.json(&["machine", "add", "rohan"]);
    let r = dispatch(&remote, &main, &["--verify", "false", &reported("SH:echo work >> hello.txt", "failed")]);
    let take =
        local.json(&["pair", "takeover", "--on", "rohan", "--main", &main, "--id", r["dispatchId"].as_str().unwrap()]);
    assert_eq!(take["worktree"], r["worktree"]);
    let result = local.json(&[
        "pair",
        "finish",
        "--on",
        "rohan",
        "--main",
        &main,
        "--task-id",
        take["taskId"].as_str().unwrap(),
        "--id",
        r["dispatchId"].as_str().unwrap(),
    ]);
    assert_eq!(result["status"], "merged", "{result}");
    assert_eq!(std::fs::read_to_string(remote.root.join("repo/hello.txt")).unwrap(), "initial\nwork\n");
}

#[test]
fn finish_conflict_keeps_ownership_and_retry_can_be_rolled_back() {
    let (s, main) = setup("");
    let r = dispatch(&s, &main, &[&reported("SH:echo change >> hello.txt", "failed")]);
    s.json(&["pair", "takeover", "--main", &main]);
    let owner = s.root.join("repo/hello.txt");
    std::fs::write(&owner, "unrelated\n").unwrap();
    let conflict = s.json(&["pair", "finish", "--main", &main]);
    assert_eq!(conflict["status"], "manual_required", "{conflict}");
    assert_eq!(std::fs::read_to_string(&owner).unwrap(), "unrelated\n");
    let state = s.json(&["pair", "status", "--main", &main]);
    assert_eq!(state["binding"]["takeover"]["taskId"], r["taskId"]);
    assert!(!s.h2(&["pair", "finish", "--main", &main, "--id", r["dispatchId"].as_str().unwrap()]).status.success());
    std::fs::write(&owner, "initial\n").unwrap();
    let landed = s.json(&["pair", "finish", "--main", &main, "--id", conflict["dispatchId"].as_str().unwrap()]);
    assert_eq!(landed["merged"], true, "{landed}");
    assert_eq!(std::fs::read_to_string(&owner).unwrap(), "initial\nchange\n");
    s.json(&["pair", "rollback", "--main", &main, "--id", landed["dispatchId"].as_str().unwrap()]);
    assert_eq!(std::fs::read_to_string(owner).unwrap(), "initial\n");
}

#[test]
fn finish_conflict_accepts_a_manual_landing_for_the_current_dispatch() {
    let (s, main) = setup("");
    dispatch(&s, &main, &[&reported("SH:echo worker >> hello.txt", "failed")]);
    s.json(&["pair", "takeover", "--main", &main]);
    let repo = s.root.join("repo");
    let owner = repo.join("hello.txt");
    std::fs::write(&owner, "owner\n").unwrap();
    let conflict = s.json(&["pair", "finish", "--main", &main]);
    assert_eq!(conflict["status"], "manual_required", "{conflict}");
    let id = conflict["dispatchId"].as_str().unwrap();
    let before = s.json(&["pair", "status", "--main", &main]);
    let actions = before["binding"]["activeTask"]["nextActions"].as_array().unwrap();
    assert!(actions.contains(&Value::from("merged")) && actions.contains(&Value::from("finish")));
    assert!(!actions.contains(&Value::from("reject")) && !actions.contains(&Value::from("merge")));
    std::fs::write(&owner, "owner\nworker\n").unwrap();
    let commit = Command::new("git")
        .current_dir(&repo)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-am", "resolve conflict"])
        .output()
        .unwrap();
    assert!(commit.status.success());
    let head = Command::new("git").current_dir(&repo).args(["rev-parse", "HEAD"]).output().unwrap();
    let sha = std::str::from_utf8(&head.stdout).unwrap().trim();
    let landed = s.json(&["pair", "merged", "--main", &main, "--id", id, "--commit", sha]);
    assert_eq!(landed["landedCommit"], sha, "{landed}");
    assert!(s.json(&["pair", "status", "--main", &main])["binding"]["takeover"].is_null());
}

#[test]
fn finish_applies_snapshot_delta_without_overwriting_dirty_owner() {
    let (s, main) = setup("");
    let owner = s.root.join("repo/hello.txt");
    std::fs::write(&owner, "local\n").unwrap();
    dispatch(&s, &main, &[&reported("SH:echo change >> hello.txt", "failed")]);
    s.json(&["pair", "takeover", "--main", &main]);
    let result = s.json(&["pair", "finish", "--main", &main]);
    assert_eq!(result["status"], "applied", "{result}");
    assert_eq!(std::fs::read_to_string(&owner).unwrap(), "local\nchange\n");
    s.json(&["pair", "rollback", "--main", &main, "--id", result["dispatchId"].as_str().unwrap()]);
    assert_eq!(std::fs::read_to_string(owner).unwrap(), "local\n");
}

#[test]
fn task_view_distinguishes_process_phase_round_and_attempt_diff() {
    let (s, main) = setup("pkg");
    let first = dispatch(&s, &main, &["SH:echo first > a.txt"]);
    let status = || s.json(&["pair", "status", "--main", &main])["binding"].clone();
    let b = status();
    assert_eq!(b["status"], "ready");
    assert_eq!(b["activeTask"]["phase"], "pending");
    assert_eq!(b["activeTask"]["round"], 1);
    assert!(b["activeTask"]["execCwd"].as_str().unwrap().ends_with("/pkg"));
    assert!(!s.h2(&["pair", "diff", "--main", &main, "--attempt"]).status.success());
    assert!(
        !s.h2(&["pair", "steer", "--main", &main, "--id", first["dispatchId"].as_str().unwrap(), "no"])
            .status
            .success()
    );
    s.json(&["pair", "reject", "--main", &main]);
    let wt = Path::new(first["worktree"].as_str().unwrap());
    std::fs::write(wt.join("between.txt"), "extra").unwrap();
    let second = dispatch(&s, &main, &["SH:echo second > b.txt"]);
    let task = &status()["activeTask"];
    assert_eq!(task["dispatchId"], second["dispatchId"]);
    assert_eq!(task["taskId"], first["taskId"]);
    assert_eq!(task["round"], 2);
    let actions = task["nextActions"].as_array().unwrap();
    for action in ["attempt", "diff", "merge", "reject", "rollback"] {
        assert!(actions.contains(&Value::from(action)), "{task}")
    }
    let id = second["dispatchId"].as_str().unwrap();
    let round = s.json(&["pair", "diff", "--main", &main, "--id", id, "--attempt"]);
    assert_eq!(round["attempt"], true);
    assert_eq!(round["files"].as_array().unwrap().len(), 1, "{round}");
    assert!(round["patch"].as_str().unwrap().contains("+second"));
    assert_eq!(s.json(&["pair", "diff", "--main", &main, "--id", id])["files"].as_array().unwrap().len(), 3);
    assert!(!s.h2(&["pair", "diff", "--main", &main, "--attempt", "--live"]).status.success());
    let result = s.json(&[
        "pair",
        "merge",
        "--main",
        &main,
        "--id",
        id,
        "--candidate",
        second["candidate"]["commit"].as_str().unwrap(),
    ]);
    assert_eq!(status()["activeTask"]["phase"], result["status"]);
}

/// N3: reset/rebind clears the prior worker's steer stage (turn floor, generation) so the next
/// dispatch on a fresh worker starts clean and remains steerable end-to-end.
#[test]
fn reset_clears_steer_stage_so_the_next_dispatch_starts_clean() {
    let (s, main) = setup("");
    let binding = || s.json(&["pair", "status", "--main", &main])["binding"].clone();

    // Dispatch 1 raises the worker stage's turn floor via a mid-turn interrupt-steer.
    let d1 = dispatch(&s, &main, &["--no-wait", "SLEEP:6000"]);
    let dp1 = d1["dispatchId"].as_str().unwrap().to_owned();
    let sub1 = d1["subAddr"].as_str().unwrap().to_owned();
    wait_until("worker mid-turn", || get(&s, &sub1)["status"]["state"] == "working");
    let steer = s.json(&["pair", "steer", "--main", &main, "--id", &dp1, "SH:echo steered >> hello.txt"]);
    assert_eq!(steer["delivered"], true, "{steer}");
    wait_until("steered dispatch settles", || binding()["status"] == "ready");
    s.json(&["pair", "reject", "--main", &main]);

    // Reset tears the worker stage down: steer is rejected outright with no active stage.
    s.json(&["pair", "reset", "--main", &main]);
    assert!(!s.h2(&["pair", "steer", "--main", &main, "stale"]).status.success());
    assert!(!s.h2(&["pair", "steer", "--main", &main, "--id", &dp1, "stale"]).status.success());

    // A fresh dispatch spawns a fresh worker whose stage never inherited the old floor: a
    // mid-turn steer is accepted again and the dispatch still converges cleanly.
    let d2 = dispatch(&s, &main, &["--no-wait", "--verify", "grep -q fresh hello.txt", "SLEEP:6000"]);
    let dp2 = d2["dispatchId"].as_str().unwrap().to_owned();
    let sub2 = d2["subAddr"].as_str().unwrap().to_owned();
    assert_ne!(sub2, sub1, "reset must spawn a fresh worker");
    wait_until("fresh worker mid-turn", || get(&s, &sub2)["status"]["state"] == "working");
    let steer2 = s.json(&["pair", "steer", "--main", &main, "--id", &dp2, "SH:echo fresh >> hello.txt"]);
    assert_eq!(steer2["delivered"], true, "{steer2}");
    wait_until("second steered dispatch settles", || {
        binding()["history"]
            .as_array()
            .is_some_and(|h| h.iter().any(|r| r["id"] == dp2 && r["status"] != "dispatching"))
    });
    let rec = binding()["history"].as_array().unwrap().iter().find(|r| r["id"] == dp2).cloned().unwrap();
    assert_eq!(rec["status"], "pending", "stale steer state must not leak into the new dispatch: {rec}");
    assert!(rec["verify"].is_null());
}

fn init_harness_git_repo(dir: &Path) {
    for args in [&["init", "-b", "main"][..], &["add", "-A"][..], &["commit", "-m", "init harness"][..]] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Herdr2 Test")
            .env("GIT_AUTHOR_EMAIL", "test@herdr2.local")
            .env("GIT_COMMITTER_NAME", "Herdr2 Test")
            .env("GIT_COMMITTER_EMAIL", "test@herdr2.local")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    }
}

/// Supply a clean Harness template to exercise the real Python protocol without a server.
#[test]
#[ignore = "set HARNESS_TEMPLATE_DIR to the sibling aosp-harness/harness template"]
fn aosp_harness_commit_delivery() {
    let template = std::env::var("HARNESS_TEMPLATE_DIR").unwrap();
    let s = Session::new();
    configure_fake_preset(&s);
    let owner = s.root.join("owner");
    let tree = s.root.join("source");
    assert!(s.program("cp").arg("-a").arg(template).arg(&owner).status().unwrap().success());
    workspace::trust(&s, &owner);
    std::fs::write(owner.join("features/dev-sidebar/repos.tsv"), "frameworks/base\tbase\nsystem/sepolicy\tpolicy\n")
        .unwrap();
    init_harness_git_repo(&owner);
    for name in ["frameworks/base", "system/sepolicy"] {
        init_git_repo(&tree.join(name));
    }
    let setup = s
        .program(owner.join("bin/harness"))
        .current_dir(&owner)
        .args(["setup", "--aosp-root", tree.to_str().unwrap(), "--create-branches"])
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");
    assert!(owner.join(".git").is_dir());
    let main = spawn_mock_claude_terminal(&s, owner.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let first = dispatch(
        &s,
        &main,
        &[
            "--verify",
            "provider:check",
            "SH:echo first >> aosp/frameworks/base/hello.txt; echo policy > aosp/system/sepolicy/new",
        ],
    );
    assert_eq!(first["status"], "pending", "{first}");
    assert!(first["patchFile"].is_null());
    assert_eq!(first["candidate"]["providerRepos"].as_object().unwrap().len(), 2);
    assert!(!tree.join("system/sepolicy/new").exists());
    let work = Path::new(first["worktree"].as_str().unwrap());
    std::fs::write(work.join("aosp/system/sepolicy/new"), "revised\n").unwrap();
    let live = s.json(&["pair", "diff", "--main", &main, "--live"]);
    assert!(live["patch"].as_str().unwrap().contains("+revised"), "{live}");
    let diff = s.json(&["pair", "diff", "--main", &main]);
    assert!(diff["patch"].as_str().unwrap().contains("+policy"), "{diff}");
    for result in [&live, &diff] {
        let files = result["files"].as_array().unwrap();
        assert_eq!(files.len(), 2, "{result}");
        assert!(files.iter().all(|file| file["added"] == 1), "{result}");
    }
    let (_, err) = s.err(&[
        "--json",
        "pair",
        "merge",
        "--main",
        &main,
        "--candidate",
        first["candidate"]["commit"].as_str().unwrap(),
    ]);
    assert!(err.to_string().contains("变化"), "{err}");
    s.json(&["pair", "reject", "--main", &main]);
    let second = dispatch(&s, &main, &["SH:echo again >> aosp/frameworks/base/hello.txt"]);
    assert_eq!(second["status"], "pending", "{second}");
    assert_eq!(first["worktree"], second["worktree"]);
    let delta = s.json(&["pair", "diff", "--main", &main, "--attempt"]);
    assert!(delta["patch"].as_str().unwrap().contains("+again"), "{delta}");
    let id = second["candidate"]["commit"].as_str().unwrap();
    let result = s.json(&["pair", "merge", "--main", &main, "--candidate", id]);
    assert_eq!(result["merged"], true, "{result}");
    assert_eq!(std::fs::read_to_string(tree.join("system/sepolicy/new")).unwrap(), "revised\n");
    let preview = s.json(&["pair", "rollback", "--dry-run", "--main", &main]);
    assert!(preview["warnings"][0].as_str().unwrap().contains("provider"), "{preview}");
    assert!(preview["conflicts"].as_array().is_none_or(Vec::is_empty), "{preview}");
    let undo = s.json(&["pair", "rollback", "--main", &main]);
    assert_eq!(undo["restoredFiles"], true, "{undo}");
    assert!(!tree.join("system/sepolicy/new").exists());
    let next = dispatch(&s, &main, &["SH:echo fresh > aosp/frameworks/base/next"]);
    assert_eq!(next["status"], "pending", "{next}");
    assert_ne!(next["worktree"], second["worktree"]);
    wait_until("retire Harness worktree", || !work.exists());
    let frozen = s.json(&["pair", "diff", "--main", &main, "--id", first["dispatchId"].as_str().unwrap()]);
    assert_eq!(frozen["patch"], diff["patch"]);
    let id = next["dispatchId"].as_str().unwrap();
    let preview = s.json(&["pair", "rollback", "--main", &main, "--id", id, "--dry-run"]);
    let expected = preview["expectedTree"].as_str().unwrap();
    s.json(&["pair", "rollback", "--main", &main, "--id", id, "--expected-tree", expected]);
    s.json(&["pair", "unbind", "--main", &main]);
    wait_until("retire discarded checkout", || !Path::new(next["worktree"].as_str().unwrap()).exists());
    assert_eq!(std::fs::read_to_string(tree.join("frameworks/base/hello.txt")).unwrap(), "initial\n");
}

#[test]
fn workspace_provider_refuses_retired_owner_and_missing_route() {
    use std::os::unix::fs::PermissionsExt;

    let s = Session::new();
    configure_fake_preset(&s);
    let owner = workspace::fixture(&s);
    let hook = owner.join(".herdr2/workspace-provider");
    let saved = s.root.join("saved-provider");
    std::fs::rename(&hook, &saved).unwrap();
    init_git_repo(&owner);
    std::fs::create_dir_all(owner.join("bin")).unwrap();
    let old = owner.join("bin/harness");
    std::fs::write(&old, "#!/bin/sh\ntouch legacy-called\nexit 1\n").unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(owner.join("harness.json"), "{}").unwrap();
    std::fs::write(owner.join(".harness-target.json"), "{}").unwrap();
    let main = spawn_mock_claude_terminal(&s, owner.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false", "--lazy"]);
    let blocked = s.h2(&["pair", "dispatch", "--main", &main, "SH:echo wrong > note"]);
    assert!(!blocked.status.success(), "{blocked:?}");
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("workspace-provider"), "{blocked:?}");

    std::fs::rename(&saved, &hook).unwrap();
    workspace::trust(&s, &owner);
    let (_, from_dirty) = s.err(&["--json", "pair", "dispatch", "--main", &main, "--from-dirty", "SH:true"]);
    assert_eq!(from_dirty["error"]["kind"], "invalid_params", "{from_dirty}");
    assert!(
        from_dirty["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("--from-dirty is only supported for Git workspaces")),
        "{from_dirty}"
    );
    let result = dispatch(&s, &main, &["SH:echo pending > note"]);
    let work = Path::new(result["worktree"].as_str().unwrap());
    let id = result["candidate"]["commit"].as_str().unwrap();
    let record = work.with_file_name(format!(".{}.workspace.json", work.file_name().unwrap().to_string_lossy()));
    std::fs::remove_file(record).unwrap();
    let merge = s.h2(&["pair", "merge", "--main", &main, "--candidate", id]);
    assert!(!merge.status.success(), "{merge:?}");
    assert!(!owner.join("published").exists());
    assert!(!owner.join("legacy-called").exists());
    assert_eq!(std::fs::read_to_string(work.join("note")).unwrap(), "pending\n");
}

#[test]
fn workspace_provider_without_git_is_explicit_and_versioned() {
    let s = Session::new();
    configure_fake_preset(&s);
    let owner = workspace::fixture(&s);
    let main = spawn_mock_claude_terminal(&s, owner.to_str().unwrap());
    let bind = ["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"];
    let (_, err) = s.err(&[&["--json"], &bind[..]].concat());
    assert_eq!(err["error"]["kind"], "cannot_isolate", "{err}");
    assert!(err["error"]["message"].as_str().unwrap().contains("untrusted workspace provider"), "{err}");
    assert!(err["error"]["hint"].as_str().unwrap().contains("workspace-providers.json"), "{err}");
    assert!(!owner.join("calls").exists(), "untrusted provider executed");
    let b = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    assert_eq!(b["status"], "error", "{b}");
    assert!(b["lastError"].as_str().unwrap().contains("untrusted workspace provider"), "{b}");
    let labels = get(&s, &main)["labels"].clone();
    assert_eq!(labels["pair.status"], "error", "{labels}");
    assert!(labels["pair.error"].as_str().unwrap().contains("untrusted workspace provider"), "{labels}");

    let lazy_args = ["pair", "bind", "--main", &main, "--agent", "fake", "--reviewer", "fake", "--sandbox", "false"];
    let lazy = s.json(&[&lazy_args[..], &["--lazy"]].concat());
    assert!(lazy["subAddr"].is_null() && lazy["activeWorktree"].is_null(), "{lazy}");
    assert!(!owner.join("calls").exists(), "lazy bind executed untrusted provider");
    let attempt = ["pair", "dispatch", "--main", &main, "SH:echo unauthorized > note"];
    let denied = s.h2(&attempt);
    assert!(!denied.status.success());
    assert!(!owner.join("calls").exists(), "untrusted provider executed");

    workspace::trust(&s, &owner);
    for mode in ["incompatible", "incomplete"] {
        std::fs::write(owner.join("mode"), mode).unwrap();
        let error = s.h2(&attempt);
        assert!(!error.status.success(), "{mode}");
        assert!(!std::fs::read_to_string(owner.join("calls")).unwrap().contains("prepare"));
    }

    std::fs::write(owner.join("mode"), "preflight_fail").unwrap();
    for args in [
        vec!["--json", "pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"],
        vec!["--json", "pair", "bind", "--main", &main, "--spawn-reviewer"],
    ] {
        let (_, err) = s.err(&args);
        assert_eq!(err["error"]["kind"], "cannot_isolate", "{err}");
        let msg = err["error"]["message"].as_str().unwrap();
        assert!(msg.contains("in_progress_op") && msg.contains("finish the active operation"), "{err}");
        let b = s.json(&["pair", "status", "--main", &main])["binding"].clone();
        assert_eq!(b["status"], "error", "{b}");
        assert!(b["lastError"].as_str().unwrap().contains("finish the active operation"), "{b}");
    }
    assert!(!std::fs::read_to_string(owner.join("calls")).unwrap().contains("prepare"));

    std::fs::remove_file(owner.join("mode")).unwrap();
    let rev_resumed = s.json(&["pair", "bind", "--main", &main, "--spawn-reviewer"]);
    assert_eq!(rev_resumed["status"], "ready", "{rev_resumed}");
    assert!(rev_resumed["reviewerAddr"].is_string() && rev_resumed["lastError"].is_null(), "{rev_resumed}");
    let labels = get(&s, &main)["labels"].clone();
    assert_eq!(labels["pair.status"], "ready", "{labels}");
    assert!(labels["pair.error"].is_null(), "{labels}");

    let resumed = s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false", "--no-reviewer"]);
    assert_eq!(resumed["status"], "ready", "{resumed}");
    assert!(resumed["subAddr"].is_string(), "{resumed}");
    assert!(resumed["lastError"].is_null(), "{resumed}");
    let labels = get(&s, &main)["labels"].clone();
    assert_eq!(labels["pair.status"], "ready", "{labels}");
    assert!(labels["pair.error"].is_null(), "{labels}");

    let result = dispatch(&s, &main, &["--verify", "provider:check", "SH:echo hello > note"]);
    assert_eq!(result["status"], "pending", "{result}");
    let id = result["candidate"]["commit"].as_str().unwrap();
    assert_eq!(result["candidate"]["providerRepos"]["doc"]["commit"], id);
    assert!(!owner.join("published").exists());
    let diff = s.json(&["pair", "diff", "--main", &main]);
    assert!(diff["patch"].as_str().unwrap().contains("+hello"));
    s.json(&["pair", "merge", "--main", &main, "--candidate", id]);
    assert_eq!(std::fs::read_to_string(owner.join("published")).unwrap(), "hello\n");
    s.json(&["pair", "rollback", "--main", &main]);
    assert!(!owner.join("published").exists());
    s.json(&["pair", "unbind", "--main", &main]);
    wait_until("provider released checkout", || !Path::new(result["worktree"].as_str().unwrap()).exists());
}

#[test]
fn plain_non_git_without_workspace_provider_requires_lazy_or_explicit_isolation_errors() {
    let s = Session::new();
    configure_fake_preset(&s);
    let dir = s.root.join("plain");
    std::fs::create_dir_all(&dir).unwrap();
    let main = spawn_mock_claude_terminal(&s, dir.to_str().unwrap());
    let lazy = s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false", "--lazy"]);
    assert_eq!(lazy["status"], "ready", "{lazy}");
    assert!(lazy["subAddr"].is_null() && lazy["activeWorktree"].is_null(), "{lazy}");
    assert!(lazy["lastError"].is_null(), "{lazy}");

    let (_, err) = s.err(&["--json", "pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    assert_eq!(err["error"]["kind"], "cannot_isolate", "{err}");
    let b = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    assert_eq!(b["status"], "error", "{b}");
    assert!(b["lastError"].as_str().unwrap().contains("cannot be isolated"), "{b}");

    let lazy_args = ["pair", "bind", "--main", &main, "--agent", "fake", "--reviewer", "fake", "--sandbox", "false"];
    let lazy = s.json(&[&lazy_args[..], &["--lazy"]].concat());
    assert_eq!(lazy["status"], "ready", "{lazy}");
    let (_, err) = s.err(&["--json", "pair", "bind", "--main", &main, "--spawn-reviewer"]);
    assert_eq!(err["error"]["kind"], "cannot_isolate", "{err}");
    let b = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    assert_eq!(b["status"], "error", "{b}");
    assert!(b["lastError"].as_str().unwrap().contains("cannot be isolated"), "{b}");
    let labels = get(&s, &main)["labels"].clone();
    assert_eq!(labels["pair.status"], "error", "{labels}");
    assert!(labels["pair.error"].as_str().unwrap().contains("cannot be isolated"), "{labels}");
}

#[test]
fn workspace_provider_preserves_changed_overlay_until_restored() {
    let s = Session::new();
    configure_fake_preset(&s);
    let owner = workspace::fixture(&s);
    workspace::trust(&s, &owner);
    std::fs::write(owner.join("mode"), "mapped").unwrap();
    let main = spawn_mock_claude_terminal(&s, owner.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let result = dispatch(&s, &main, &["SH:echo published > note"]);
    let work = Path::new(result["worktree"].as_str().unwrap());
    let id = result["candidate"]["commit"].as_str().unwrap();
    s.json(&["pair", "merge", "--main", &main, "--candidate", id]);
    // A remote provider's local overlay is independent of its pinned source.
    std::fs::write(work.join("config"), "user edit").unwrap();
    s.json(&["pair", "unbind", "--main", &main]);
    let mut checkout = None;
    wait_until("quarantine changed overlay", || {
        let inv = s.json(&["pair", "worktrees"]);
        checkout = inv["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["state"] == "quarantined" && e["path"] == result["worktree"])
            .map(|e| e["checkoutId"].as_str().unwrap().to_owned());
        checkout.is_some()
    });
    assert_eq!(std::fs::read_to_string(work.join("config")).unwrap(), "user edit");
    std::fs::write(work.join("config"), "prepared").unwrap();
    let retry = s.json(&["pair", "gc", "--apply", "--checkout", &checkout.unwrap(), "--retry"]);
    assert_eq!(retry["released"], 1, "{retry}");
    assert!(!work.exists());
}

#[test]
fn provider_v2_safe_release_quarantines_extra_files_and_retries_partial_release() {
    let s = Session::new();
    configure_fake_preset(&s);
    let owner = workspace::fixture(&s);
    workspace::trust(&s, &owner);
    std::fs::write(owner.join("mode"), "v2-partial").unwrap();

    let main = spawn_mock_claude_terminal(&s, owner.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let result = dispatch(&s, &main, &["--verify", "provider:check", "SH:echo hello > note"]);
    assert_eq!(result["status"], "pending", "{result}");
    let id = result["candidate"]["commit"].as_str().unwrap();
    let wt_str = result["worktree"].as_str().unwrap().to_owned();
    let wt = Path::new(&wt_str);
    s.json(&["pair", "merge", "--main", &main, "--candidate", id]);

    // Drop an extra uncovered file into the Provider worktree before unbinding.
    std::fs::write(wt.join("secret.txt"), "do-not-rmtree").unwrap();
    s.json(&["pair", "unbind", "--main", &main]);
    wait_until("provider checkout quarantined on extra file", || {
        let inv = s.json(&["pair", "worktrees"]);
        inv["entries"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|e| e["path"] == wt_str && e["state"] == "quarantined"))
    });
    assert!(wt.join("secret.txt").is_file(), "uncovered extra file must NOT be rmtree'd");

    let inv = s.json(&["pair", "worktrees"]);
    let cid = inv["entries"].as_array().unwrap().iter().find(|e| e["path"] == wt_str).unwrap()["checkoutId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Remove the extra file and retry: v2-partial fails once with `doc-b` -> retryable_error,
    // then succeeds idempotently on the next retry via `release-if-unchanged`.
    std::fs::remove_file(wt.join("secret.txt")).unwrap();
    let retry1 = s.json(&["pair", "gc", "--apply", "--checkout", &cid, "--retry"]);
    assert_eq!(retry1["released"], 0, "{retry1}");
    let entry_after_1 = retry1["remaining"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["checkoutId"] == cid)
        .expect("should stay retryable after partial repo failure");
    assert_eq!(entry_after_1["state"], "retryable_error", "{entry_after_1}");
    assert!(entry_after_1["lastError"].as_str().unwrap_or("").contains("doc-b"), "{entry_after_1}");
    assert!(wt.is_dir(), "directory must remain intact during partial failure");

    let retry2 = s.json(&["pair", "gc", "--apply", "--checkout", &cid, "--retry"]);
    assert_eq!(retry2["released"], 1, "{retry2}");
    assert!(!wt.exists(), "idempotent second retry should complete release-if-unchanged");
    let calls = std::fs::read_to_string(owner.join("calls")).unwrap();
    assert!(calls.contains("inspect-release") && calls.contains("release-if-unchanged"), "{calls}");
}

#[test]
fn new_task_switch_preserves_ignored_artifacts_and_recovers_worker_edits() {
    let mut s = Session::new();
    let trace = s.root.canonicalize().unwrap().join("git-trace.jsonl");
    s.env.push(("GIT_TRACE2_EVENT".into(), trace.to_string_lossy().into_owned()));
    let (s, main) = setup_session(s, "");
    // File survival alone would miss a regression to dry-run clean, which can still
    // walk every ignored directory. Require a real checkout in each trace window.
    let check_switch = |args: &[&str]| {
        std::fs::write(&trace, "").unwrap();
        let result = dispatch(&s, &main, args);
        let mut checkout = false;
        for line in std::fs::read_to_string(&trace).unwrap().lines() {
            let event: Value = serde_json::from_str(line).unwrap();
            if event["event"] == "cmd_name" {
                assert_ne!(event["name"], "clean", "task switches must never invoke git clean");
                checkout |= event["name"] == "checkout";
            }
        }
        assert!(checkout, "missing git checkout trace for {result}");
        result
    };
    let repo = s.root.join("repo");
    // Untracked owner .gitignore folds into the auto baseline, so /cache/ is ignored in the
    // worker checkout and must survive the task switch without any git clean.
    std::fs::write(repo.join(".gitignore"), b"/cache/\n").unwrap();
    let a = dispatch(
        &s,
        &main,
        &[
            "--verify",
            "false",
            &reported("SH:echo partial >> hello.txt; mkdir -p cache; echo artifact > cache/a.bin", "failed"),
        ],
    );
    assert_eq!(a["status"], "verify_failed", "{a}");
    let b = check_switch(&["--new-task", "SH:echo next > b.txt"]);
    assert_eq!(b["status"], "pending", "{b}");
    assert_ne!(a["taskId"], b["taskId"], "a: {a} b: {b}");
    let wt = Path::new(b["worktree"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(wt.join("cache/a.bin")).unwrap(), "artifact\n", "ignored artifact survives");
    assert_eq!(
        std::fs::read_to_string(wt.join("hello.txt")).unwrap(),
        "initial\n",
        "previous task's tracked edit is cleared from the next task's baseline"
    );
    assert_eq!(std::fs::read_to_string(wt.join("b.txt")).unwrap(), "next\n");
    let recovered = Command::new("git")
        .current_dir(&repo)
        .args(["show", &format!("refs/herdr2/recovery/{}:hello.txt", a["dispatchId"].as_str().unwrap())])
        .output()
        .unwrap();
    assert_eq!(recovered.stdout, b"initial\npartial\n", "cleared worker edit stays recoverable");
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n", "owner untouched");
    s.json(&["pair", "merge", "--main", &main]);
    let c = check_switch(&["SH:echo third > c.txt"]);
    assert_eq!(c["status"], "pending", "{c}");
    assert_ne!(b["taskId"], c["taskId"]);
    assert_eq!(b["worktree"], c["worktree"]);
    assert_eq!(std::fs::read_to_string(wt.join("cache/a.bin")).unwrap(), "artifact\n");
    assert_eq!(std::fs::read_to_string(wt.join("b.txt")).unwrap(), "next\n");
}
