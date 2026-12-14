use super::*;
use std::path::Path;

fn setup(subdir: &str) -> (Session, String) {
    let s = Session::new();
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
    let a = dispatch(&s, &main, &["--verify", "false", "SH:echo partial >> hello.txt"]);
    let b = dispatch(&s, &main, &["--new-task", "--verify", "false", "SH:echo next > b.txt"]);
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
fn failed_verify_cannot_promote_generated_files_via_auto_fix() {
    let (s, main) = setup("");
    let r = dispatch(
        &s,
        &main,
        &[
            "--verify",
            "if test -f generated.txt; then exit 0; fi; echo generated > generated.txt; echo failure; exit 1",
            "SH:echo worker >> hello.txt",
        ],
    );
    assert_eq!(r["status"], "workspace_changed", "{r}");
    assert_eq!(r["verify"]["ok"], false);
    assert_eq!(r["verify"]["verifiedCommit"], r["candidate"]["commit"]);
    assert_eq!(r["verify"]["changedFiles"], serde_json::json!(["generated.txt"]));
    assert!(!Path::new(r["worktree"].as_str().unwrap()).join("generated.txt").exists());
    assert_ne!(r["verify"]["autoRetried"], true);
    assert_eq!(r["files"].as_array().unwrap().len(), 1);
    assert_eq!(r["files"][0]["path"], "hello.txt");
    assert!(!s.h2(&["pair", "merge", "--main", &main]).status.success());
    assert!(!s.root.join("repo/generated.txt").exists());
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
    let failed = dispatch(&s, &main, &["--verify", "false", "SH:echo partial >> hello.txt"]);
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
fn verify_uses_a_fresh_subdirectory_checkout_and_removes_it() {
    let (s, main) = setup("pkg");
    for task in ["no local changes", "SH:echo code > source"] {
        let r = dispatch(
            &s,
            &main,
            &[
                "--verify",
                "pwd; git rev-parse HEAD; test ! -e stale && mkdir -p __pycache__ && touch __pycache__/cache.pyc",
                task,
            ],
        );
        assert_eq!(r["verify"]["ok"], true, "{r}");
        let mut lines = r["verify"]["output"].as_str().unwrap().lines();
        let cwd = Path::new(lines.next().unwrap());
        assert!(cwd.ends_with("pkg") && !cwd.parent().unwrap().exists(), "{r}");
        assert_eq!(lines.next().unwrap(), r["verify"]["verifiedCommit"]);
        if r["status"] == "pending" {
            assert_eq!(r["candidate"]["commit"], r["verify"]["verifiedCommit"]);
        } else {
            assert_eq!(r["status"], "done", "{r}");
        }
    }
}

#[test]
fn main_takes_over_retries_and_merges_only_the_reverified_candidate() {
    let (s, main) = setup("");
    let failed = dispatch(&s, &main, &["--verify", "grep -q fixed hello.txt", "SH:echo broken >> hello.txt"]);
    let id = failed["dispatchId"].as_str().unwrap();
    let task = failed["taskId"].as_str().unwrap();
    let owner = s.root.join("repo/hello.txt");
    let take = s.json(&["pair", "takeover", "--main", &main, "--id", id]);
    assert_eq!(take["taskId"], task);
    assert_eq!(take["worktree"], failed["worktree"]);
    assert!(take["recoveryRef"].is_string());
    assert!(!s.h2(&["pair", "dispatch", "--main", &main, "--new-task", "SH:touch bad"]).status.success());
    assert!(!s.h2(&["pair", "verify", "--main", &main, "--task-id", "stale"]).status.success());
    let verify = || s.json(&["pair", "verify", "--main", &main, "--task-id", task]);
    let view = s.json(&["pair", "status", "--main", &main]);
    let active = &view["binding"]["activeTask"];
    assert_eq!(active["phase"], "taken_over", "{active}");
    assert!(active["nextActions"].as_array().unwrap().contains(&Value::from("verify")));
    let retry = verify();
    assert!(!s.h2(&["pair", "verify", "--main", &main, "--task-id", task, "--id", id]).status.success());
    assert_eq!(retry["status"], "verify_failed", "{retry}");
    let wt = Path::new(take["worktree"].as_str().unwrap());
    std::fs::write(wt.join("hello.txt"), "fixed\n").unwrap();
    let result = verify();
    assert_eq!(result["status"], "pending", "{result}");
    assert_ne!(result["dispatchId"], id);
    assert_eq!(result["taskId"], task);
    assert!(result["review"].is_null());
    assert_eq!(std::fs::read_to_string(&owner).unwrap(), "initial\n");
    let sha = result["candidate"]["commit"].as_str().unwrap();
    assert_eq!(result["verify"]["verifiedCommit"], sha);
    assert!(!s.h2(&["pair", "merge", "--main", &main, "--id", id, "--candidate", sha]).status.success());
    assert!(!s.h2(&["pair", "merge", "--main", &main]).status.success());
    let merged =
        s.json(&["pair", "merge", "--main", &main, "--id", result["dispatchId"].as_str().unwrap(), "--candidate", sha]);
    assert_eq!(merged["merged"], true, "{merged}");
    assert_eq!(std::fs::read_to_string(&owner).unwrap(), "fixed\n");
    assert_eq!(dispatch(&s, &main, &["new"])["status"], "done");
}

#[test]
fn takeover_requires_a_command_and_a_fresh_rollback_preview() {
    let (s, main) = setup("");
    let r = dispatch(&s, &main, &["SH:echo sub >> hello.txt"]);
    let id = r["dispatchId"].as_str().unwrap();
    assert!(!s.h2(&["pair", "takeover", "--main", &main, "--id", id]).status.success());
    s.json(&["pair", "reject", "--main", &main]);
    s.json(&["pair", "takeover", "--main", &main, "--id", id]);
    s.json(&["pair", "reset", "--main", &main]);
    assert!(!s.h2(&["pair", "verify", "--main", &main, "--task-id", id]).status.success());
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
fn verify_timeout_reaps_the_group_and_does_not_retry() {
    let (s, main) = setup("");
    let marker = s.root.join("late");
    let cmd = format!("(sleep 6; touch {}) & wait", marker.display());
    let r = dispatch(&s, &main, &["--verify", &cmd, "--verify-timeout", "5", "SH:touch kept"]);
    assert_eq!(r["status"], "verify_failed", "{r}");
    assert_eq!(r["verify"]["reason"], "timeout", "{r}");
    assert_ne!(r["verify"]["autoRetried"], true);
    std::thread::sleep(std::time::Duration::from_millis(1300));
    assert!(!marker.exists());
}

#[test]
fn verify_environment_failure_retains_worker_and_never_falls_back() {
    let (s, main) = setup("");
    let r = dispatch(&s, &main, &["SH:echo sub >> hello.txt"]);
    s.json(&["pair", "reject", "--main", &main]);
    let wt = Path::new(r["worktree"].as_str().unwrap());
    let verify_dir = wt.ancestors().nth(3).unwrap().join("verify");
    std::fs::write(&verify_dir, "blocked").unwrap();
    let failed = dispatch(&s, &main, &["--verify", "touch forbidden", "retry"]);
    assert_eq!(failed["verify"]["reason"], "environment_error", "{failed}");
    assert!(!wt.join("forbidden").exists());
    assert_eq!(std::fs::read_to_string(wt.join("hello.txt")).unwrap(), "initial\nsub\n");
    std::fs::remove_file(verify_dir).unwrap();
    let retry = dispatch(&s, &main, &["--verify", "grep sub hello.txt", "retry"]);
    assert_eq!(retry["status"], "pending", "{retry}");
}

#[test]
fn remote_takeover_and_verify_use_the_target_machine() {
    let (remote, main) = setup("");
    let mut local = Session::new();
    local.env.push(fake_ssh(&local, &[("rohan", &remote)]));
    local.json(&["machine", "add", "rohan"]);
    let r = dispatch(&remote, &main, &["--verify", "false", "SH:echo work >> hello.txt"]);
    let take =
        local.json(&["pair", "takeover", "--on", "rohan", "--main", &main, "--id", r["dispatchId"].as_str().unwrap()]);
    assert_eq!(take["worktree"], r["worktree"]);
    let result = local.json(&[
        "pair",
        "verify",
        "--on",
        "rohan",
        "--main",
        &main,
        "--task-id",
        take["taskId"].as_str().unwrap(),
        "--id",
        r["dispatchId"].as_str().unwrap(),
        "--verify",
        "grep work hello.txt",
    ]);
    assert_eq!(result["status"], "pending", "{result}");
    assert_eq!(result["verify"]["verifiedCommit"], result["candidate"]["commit"]);
    assert_eq!(std::fs::read_to_string(remote.root.join("repo/hello.txt")).unwrap(), "initial\n");
}

#[test]
fn verification_detects_live_drift_and_preserves_worker_cache() {
    let (s, main) = setup("");
    let repo = s.root.join("repo");
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["config", "herdr2.workerCache", "true"])
            .status()
            .unwrap()
            .success()
    );
    let first = dispatch(
        &s,
        &main,
        &[
            "--verify",
            "echo $GOCACHE; pwd; test -n \"$GOCACHE\" && mkdir -p \"$GOCACHE\" && touch \"$GOCACHE/retained\"",
            "SH:echo worker >> hello.txt",
        ],
    );
    assert_eq!(first["status"], "pending", "{first}");
    let wt = Path::new(first["worktree"].as_str().unwrap());
    s.json(&["pair", "reject", "--main", &main]);
    let cmd = format!("echo $GOCACHE; pwd; test -f \"$GOCACHE/retained\" && echo changed > '{}/late'", wt.display());
    let second = dispatch(&s, &main, &["--verify", &cmd, "recheck"]);
    assert_eq!(second["verify"]["ok"], true, "{second}");
    assert_eq!(second["status"], "workspace_changed", "{second}");
    let lines =
        |value: &Value| value["verify"]["output"].as_str().unwrap().lines().map(str::to_owned).collect::<Vec<_>>();
    let (a, b) = (lines(&first), lines(&second));
    assert_eq!(a[0], b[0]);
    assert_ne!(a[1], b[1]);
    assert!(!Path::new(&a[1]).exists() && !Path::new(&b[1]).exists());
    assert!(!s.h2(&["pair", "merge", "--main", &main]).status.success());
}

#[test]
fn zero_tests_and_post_verify_edits_cannot_authorize_main_merge() {
    let (s, main) = setup("");
    let r = dispatch(&s, &main, &["--verify", "false", "SH:echo worker >> hello.txt"]);
    let id = r["dispatchId"].as_str().unwrap();
    s.json(&["pair", "takeover", "--main", &main, "--id", id]);
    let check = |cmd: &str| s.json(&["pair", "verify", "--main", &main, "--task-id", id, "--verify", cmd]);
    let empty = check("echo 'running 0 tests'; echo 'test result: ok. 0 passed; 7 filtered out'");
    assert_eq!(empty["verify"]["reason"], "zero_tests", "{empty}");
    let dirty = check("echo unexpected >> hello.txt");
    assert_eq!(dirty["status"], "workspace_changed", "{dirty}");
    assert_eq!(dirty["verify"]["exitCode"], 0);
    let good = check("grep worker hello.txt");
    let wt = Path::new(good["worktree"].as_str().unwrap());
    assert!(!std::fs::read_to_string(wt.join("hello.txt")).unwrap().contains("unexpected"));
    std::fs::write(wt.join("after.txt"), "late").unwrap();
    let stale = s.json(&[
        "pair",
        "merge",
        "--main",
        &main,
        "--id",
        good["dispatchId"].as_str().unwrap(),
        "--candidate",
        good["candidate"]["commit"].as_str().unwrap(),
    ]);
    assert_eq!(stale["status"], "rejected_stale", "{stale}");
    let updated = check("grep late after.txt");
    assert_ne!(updated["candidate"]["commit"], good["candidate"]["commit"]);
    assert_eq!(updated["status"], "pending", "{updated}");
    assert!(!s.root.join("repo/after.txt").exists());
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
    assert_eq!(rec["verify"]["ok"], true, "{rec}");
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
    assert!(!owner.join(".git").exists());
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
fn workspace_provider_without_git_is_explicit_and_versioned() {
    let s = Session::new();
    configure_fake_preset(&s);
    let owner = workspace::fixture(&s);
    let main = spawn_mock_claude_terminal(&s, owner.to_str().unwrap());
    let bind = ["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"];
    s.json(&bind);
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
    std::fs::remove_file(owner.join("mode")).unwrap();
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
