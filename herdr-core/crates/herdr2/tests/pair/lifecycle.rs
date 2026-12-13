use super::*;

fn setup(s: &Session) -> (std::path::PathBuf, String) {
    configure_fake_preset(s);
    let repo = s.root.join("repo");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(s, repo.to_str().unwrap());
    (repo, main)
}

#[test]
fn discard_checks_live_files_and_rejects_stale_confirmation() {
    let s = Session::new();
    let (_, main) = setup(&s);
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let d = s.json(&["pair", "dispatch", "--main", &main, "SH:echo one >> hello.txt"]);
    let dir = std::path::Path::new(d["worktree"].as_str().unwrap());
    let extra = dir.join("extra.txt");
    std::fs::write(&extra, "two").unwrap();
    std::fs::write(dir.join(".gitignore"), "ignored.log\n").unwrap();
    std::fs::write(dir.join("ignored.log"), "ignored").unwrap();
    let staged = dir.join("staged.txt");
    std::fs::write(&staged, "index only").unwrap();
    assert!(Command::new("git").current_dir(dir).args(["add", "staged.txt"]).status().unwrap().success());
    std::fs::remove_file(&staged).unwrap();
    let preview = || s.json(&["pair", "rollback", "--main", &main, "--dry-run"]);
    let pv = preview();
    for path in ["extra.txt", "ignored.log", "staged.txt"] {
        assert!(pv["affectedFiles"].as_array().unwrap().contains(&Value::from(path)), "{pv}");
    }
    let execute = |p: &Value| {
        s.h2(&[
            "pair",
            "rollback",
            "--main",
            &main,
            "--id",
            d["dispatchId"].as_str().unwrap(),
            "--expected-tree",
            p["expectedTree"].as_str().unwrap(),
        ])
    };
    std::fs::write(&extra, "three").unwrap();
    assert!(!execute(&pv).status.success());
    assert_eq!(std::fs::read_to_string(&extra).unwrap(), "three");
    let next = preview();
    std::fs::write(dir.join("ignored.log"), "updated").unwrap();
    assert!(!execute(&next).status.success());
    assert!(execute(&preview()).status.success());
    assert!(!dir.join("ignored.log").exists());
    assert!(!extra.exists());
    assert_eq!(preview()["mode"], "already_rolled_back");
}

#[test]
fn landed_preview_reports_conflicts_without_refreshing_index() {
    let s = Session::new();
    let (repo, main) = setup(&s);
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    s.json(&["pair", "dispatch", "--main", &main, "SH:echo one >> hello.txt"]);
    let landed = s.json(&["pair", "merge", "--main", &main]);
    assert!(landed["landedCommit"].is_string(), "{landed}");
    let preview = || s.json(&["pair", "rollback", "--main", &main, "--dry-run"]);
    let file = repo.join("hello.txt");
    let index = repo.join(".git/index");
    let before = std::fs::read(&index).unwrap();
    let data = std::fs::read(&file).unwrap();
    std::fs::write(&file, &data).unwrap();
    assert_eq!(preview()["conflicts"].as_array().map(Vec::len).unwrap_or_default(), 0);
    assert_eq!(std::fs::read(&index).unwrap(), before);
    let git = |args: &[&str]| {
        let out = Command::new("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success());
    };
    let lock = repo.join(".git/index.lock");
    std::fs::write(&lock, "owner lock").unwrap();
    assert!(preview()["conflicts"].to_string().contains("index.lock"));
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), "owner lock");
    std::fs::remove_file(lock).unwrap();
    git(&["switch", "-c", "other"]);
    assert!(!s.h2(&["pair", "rollback", "--main", &main]).status.success());
    assert!(preview()["conflicts"].to_string().contains("other"));
    git(&["switch", "-"]);
    std::fs::write(&file, "owner").unwrap();
    let conflict = preview();
    assert!(conflict["conflicts"].to_string().contains("hello.txt"), "{conflict}");
    assert!(!s.h2(&["pair", "rollback", "--main", &main]).status.success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "owner");
    std::fs::write(&file, data).unwrap();
    assert_eq!(s.json(&["pair", "rollback", "--main", &main])["mode"], "v2-revert");
    assert_eq!(preview()["mode"], "already_rolled_back");
}

#[test]
fn kept_worker_outlives_main_then_checkout_is_released() {
    let s = Session::new();
    let (repo, main) = setup(&s);
    let b = s.json(&[
        "pair",
        "bind",
        "--main",
        &main,
        "--agent",
        "fake",
        "--reviewer",
        "fake",
        "--spawn-reviewer",
        "--sandbox",
        "false",
    ]);
    let sub = b["subAddr"].as_str().unwrap();
    let rev = b["reviewerAddr"].as_str().unwrap();
    let wt = std::path::Path::new(b["activeWorktree"].as_str().unwrap());
    let out = s.json(&["pair", "unbind", "--main", &main, "--keep-sub"]);
    assert!(wt.is_dir(), "{out}");
    assert_eq!(out["keptSub"], sub);
    assert_eq!(out["retainedWorktree"], b["activeWorktree"]);
    wait_until("reviewer stopped", || get(&s, rev)["state"] == "finished");
    rpc_ok(&s, "terminal.kill", serde_json::json!({"terminal":main}));
    let info = get(&s, sub);
    assert_eq!(info["state"], "live", "{info}");
    assert!(info["parent"].is_null(), "{info}");
    assert!(info["labels"]["pair.main"].is_null());
    assert!(wt.join("hello.txt").is_file());
    std::fs::write(wt.join("kept.txt"), "retained").unwrap();
    rpc_ok(&s, "agent.kill", serde_json::json!({"agent":sub}));
    wait_until("released retained checkout", || !wt.exists());
    let refs = Command::new("git")
        .current_dir(&repo)
        .args(["for-each-ref", "--format=%(refname)", "refs/herdr2/recovery/"])
        .output()
        .unwrap();
    let name = String::from_utf8(refs.stdout).unwrap();
    assert!(name.starts_with("refs/herdr2/recovery/kept_"));
    assert_eq!(
        Command::new("git")
            .current_dir(&repo)
            .args(["show", &format!("{}:kept.txt", name.trim())])
            .output()
            .unwrap()
            .stdout,
        b"retained"
    );
}

#[test]
fn kept_cli_survives_restart_and_rebinding() {
    let s = Session::new();
    let (repo, main) = setup(&s);
    let bin = s.root.join("mock-cli-bin/claude");
    let bind = || {
        s.json(&[
            "pair",
            "bind",
            "--main",
            &main,
            "--kind",
            "cli",
            "--agent",
            "claude",
            "--arg",
            bin.to_str().unwrap(),
            "--sandbox",
            "false",
        ])
    };
    let b = bind();
    let sub = b["subAddr"].as_str().unwrap();
    let dir = std::path::Path::new(b["activeWorktree"].as_str().unwrap());
    let out = s.json(&["pair", "unbind", "--main", &main, "--keep-sub"]);
    assert_eq!(out["keptSub"], sub);
    s.json(&["server", "restart"]);
    let info = rpc_ok(&s, "terminal.get", serde_json::json!({"terminal":sub}));
    assert!(info["labels"]["pair.role"].is_null(), "{info}");
    assert_eq!(info["state"], "live", "{info}");
    let other = bind();
    let other_dir = std::path::Path::new(other["activeWorktree"].as_str().unwrap());
    assert_ne!(dir, other_dir);
    s.json(&["pair", "unbind", "--main", &main]);
    wait_until("ordinary CLI checkout released", || !other_dir.exists());
    assert!(dir.join("hello.txt").is_file());
    rpc_ok(&s, "terminal.kill", serde_json::json!({"terminal":sub}));
    wait_until("CLI checkout released", || !dir.exists());
    assert!(repo.join("hello.txt").is_file());
}

#[test]
fn failed_keep_does_not_detach_or_delete() {
    let s = Session::new();
    let (_, main) = setup(&s);
    let b = s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let dir = std::path::Path::new(b["activeWorktree"].as_str().unwrap());
    let state = dir.parent().unwrap().parent().unwrap().parent().unwrap().join("state.json");
    let backup = state.with_extension("backup");
    std::fs::rename(&state, &backup).unwrap();
    std::fs::create_dir(&state).unwrap();
    let result = s.h2(&["pair", "unbind", "--main", &main, "--keep-sub"]);
    std::fs::remove_dir(&state).unwrap();
    std::fs::rename(&backup, &state).unwrap();
    assert!(!result.status.success());
    assert_eq!(s.json(&["pair", "status", "--main", &main])["binding"]["subAddr"], b["subAddr"]);
    assert_eq!(get(&s, b["subAddr"].as_str().unwrap())["labels"]["pair.role"], "sub");
    assert!(dir.join("hello.txt").is_file());
    rpc_ok(&s, "terminal.kill", serde_json::json!({"terminal":main}));
    wait_until("main closure releases checkout", || !dir.exists());
}

#[test]
fn swapped_marker_preserves_detached_checkout() {
    let s = Session::new();
    let (_, main) = setup(&s);
    let b = s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let dir = std::path::Path::new(b["activeWorktree"].as_str().unwrap());
    let pointer = std::fs::read_to_string(dir.join(".git")).unwrap();
    let marker = dir.join(pointer.trim().strip_prefix("gitdir: ").unwrap()).join("herdr2-owned");
    s.json(&["pair", "unbind", "--main", &main, "--keep-sub"]);
    let original = std::fs::read_to_string(&marker).unwrap();
    std::fs::write(&marker, format!("{original}changed")).unwrap();
    rpc_ok(&s, "agent.kill", serde_json::json!({"agent":b["subAddr"]}));
    // Wait for another retirement to finish, then check the first one's identity guard.
    let other = s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let new_dir = std::path::Path::new(other["activeWorktree"].as_str().unwrap());
    s.json(&["pair", "unbind", "--main", &main]);
    wait_until("second checkout released", || !new_dir.exists());
    assert!(dir.join("hello.txt").exists());
    std::fs::write(&marker, original).unwrap();
    s.json(&["server", "restart"]);
    wait_until("release after restoring identity", || !dir.exists());
}

#[test]
fn remote_confirmed_discard_and_keep_run_on_the_worker_machine() {
    let remote = Session::new();
    let (_, main) = setup(&remote);
    let mut local = Session::new();
    local.env.push(fake_ssh(&local, &[("rohan", &remote)]));
    local.json(&["machine", "add", "rohan"]);
    let b = remote.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    remote.json(&["pair", "dispatch", "--main", &main, "SH:echo new > new.txt"]);
    let pv = local.json(&["pair", "rollback", "--on", "rohan", "--main", &main, "--dry-run"]);
    let result = local.json(&[
        "pair",
        "rollback",
        "--on",
        "rohan",
        "--main",
        &main,
        "--id",
        pv["dispatchId"].as_str().unwrap(),
        "--expected-tree",
        pv["expectedTree"].as_str().unwrap(),
    ]);
    assert_eq!(result["mode"], "v2-discard");
    let out = local.json(&["pair", "unbind", "--on", "rohan", "--main", &main, "--keep-sub"]);
    assert_eq!(out["retainedWorktree"], b["activeWorktree"]);
    assert_eq!(out["keptSub"], b["subAddr"]);
    let path = std::path::Path::new(out["retainedWorktree"].as_str().unwrap());
    assert!(path.is_dir() && !path.join("new.txt").exists());
    rpc_ok(&remote, "agent.kill", serde_json::json!({"agent":out["keptSub"]}));
    wait_until("remote checkout released", || !path.exists());
}
