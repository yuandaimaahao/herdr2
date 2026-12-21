use super::*;

fn setup(s: &Session) -> (std::path::PathBuf, String) {
    configure_fake_preset(s);
    let repo = s.root.join("repo");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(s, repo.to_str().unwrap());
    (repo, main)
}

#[test]
fn lazy_explore_starts_worker_in_checkout_and_dispatch_reuses_both() {
    let s = Session::new();
    let (repo, main) = setup(&s);
    let b =
        s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false", "--lazy"]);
    assert!(b["subAddr"].is_null() && b["activeWorktree"].is_null(), "{b}");
    std::fs::write(repo.join("hello.txt"), "edited after bind\n").unwrap();
    let report = s.json(&["pair", "explore", "--main", &main, "inspect hello"]);
    assert_eq!(report["findings"]["summary"], "edited after bind");
    let state = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    let worker = state["subAddr"].as_str().unwrap();
    let checkout = state["activeWorktree"].as_str().unwrap();
    assert_ne!(std::path::Path::new(checkout), repo);
    assert_eq!(report["worktree"], checkout);
    assert_eq!(state["totalDispatches"], 0);
    assert_eq!(state["history"].as_array().map_or(0, Vec::len), 0);
    let delivery =
        s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo done >> hello.txt"]);
    assert_eq!(delivery["status"], "pending", "{delivery}");
    assert_eq!(delivery["subAddr"], worker);
    assert_eq!(delivery["worktree"], checkout);
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "edited after bind\n");
}

#[test]
fn discard_checks_live_files_and_rejects_stale_confirmation() {
    let s = Session::new();
    let (_, main) = setup(&s);
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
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
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    s.json(&["pair", "dispatch", "--main", &main, "SH:echo one >> hello.txt"]);
    let landed = s.json(&["pair", "merge", "--main", &main]);
    assert!(landed["landedCommit"].is_string(), "{landed}");
    let preview = || s.json(&["pair", "rollback", "--main", &main, "--dry-run"]);
    let file = repo.join("hello.txt");
    let index = repo.join(".git/index");
    let before = std::fs::read(&index).unwrap();
    let data = std::fs::read(&file).unwrap();
    std::fs::write(&file, &data).unwrap();
    // Force a different mtime second, even on fast runs. Git can refresh
    // the real index on a clean diff despite GIT_OPTIONAL_LOCKS=0.
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(60))
        .unwrap();
    assert_eq!(preview()["conflicts"].as_array().map(Vec::len).unwrap_or_default(), 0);
    assert_eq!(std::fs::read(&index).unwrap(), before);
    let git = |args: &[&str]| {
        let out = Command::new("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success());
    };
    // An unrelated untracked file is harmless, but staging it must block the revert.
    let unrelated = repo.join("unrelated.txt");
    std::fs::write(&unrelated, "owner change").unwrap();
    assert_eq!(preview()["conflicts"].as_array().map(Vec::len).unwrap_or_default(), 0);
    git(&["add", "unrelated.txt"]);
    let staged = std::fs::read(&index).unwrap();
    assert!(preview()["conflicts"].to_string().contains("unrelated.txt"));
    assert_eq!(std::fs::read(&index).unwrap(), staged);
    git(&["restore", "--staged", "unrelated.txt"]);
    assert_eq!(std::fs::read_to_string(unrelated).unwrap(), "owner change");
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
        "--kind",
        "acp",
        "--reviewer-kind",
        "acp",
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
    let b = s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let dir = std::path::Path::new(b["activeWorktree"].as_str().unwrap());
    let state = dir.parent().unwrap().parent().unwrap().join("state.json");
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
    let b = s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let dir = std::path::Path::new(b["activeWorktree"].as_str().unwrap());
    let pointer = std::fs::read_to_string(dir.join(".git")).unwrap();
    let marker = dir.join(pointer.trim().strip_prefix("gitdir: ").unwrap()).join("herdr2-owned");
    s.json(&["pair", "unbind", "--main", &main, "--keep-sub"]);
    let original = std::fs::read_to_string(&marker).unwrap();
    std::fs::write(&marker, format!("{original}changed")).unwrap();
    rpc_ok(&s, "agent.kill", serde_json::json!({"agent":b["subAddr"]}));
    // Wait for another retirement to finish, then check the first one's identity guard.
    let other = s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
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
    let b = remote.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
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
    // N7 (R12): Remote pair.get must NOT rewrite preset `spec.agent` to `"rohan/fake"`.
    let remote_status = local.json(&["pair", "status", "--on", "rohan", "--main", &main]);
    assert_eq!(remote_status["binding"]["spec"]["agent"], "fake", "remote preset agent corrupted: {remote_status}");
    let out = local.json(&["pair", "unbind", "--on", "rohan", "--main", &main, "--keep-sub"]);
    assert_eq!(out["retainedWorktree"], b["activeWorktree"]);
    assert_eq!(out["keptSub"], b["subAddr"]);
    let path = std::path::Path::new(out["retainedWorktree"].as_str().unwrap());
    assert!(path.is_dir() && !path.join("new.txt").exists());
    rpc_ok(&remote, "agent.kill", serde_json::json!({"agent":out["keptSub"]}));
    wait_until("remote checkout released", || !path.exists());
}

fn rpc_err(s: &Session, method: &str, params: serde_json::Value) -> serde_json::Value {
    let mut c = s.connect();
    let _ = c.call(1, "hello", serde_json::json!({ "generation": 1 }));
    c.call(2, method, params)
}

#[test]
fn rollback_rejects_unrelated_caller_and_unbind_guards_pending_and_takeover() {
    let s = Session::new();
    let (repo, main) = setup(&s);
    let other_main = run_fake(&s, &["--cwd", repo.to_str().unwrap(), "--prompt", "bystander"]);
    wait_until("bystander ready", || get(&s, &other_main)["turn"].as_u64().is_some_and(|t| t >= 1));

    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo work >> hello.txt"]);
    assert_eq!(d["status"], "pending", "{d}");

    // #8 (R11): An unrelated caller session cannot roll back another main's pending candidate.
    let err_rb = rpc_err(&s, "pair.rollback", serde_json::json!({ "caller": other_main, "main": main }));
    assert_eq!(err_rb["error"]["data"]["kind"], "invalid_params", "unrelated caller must be rejected: {err_rb}");

    // #3: Destructive unbind refuses while a pending unmerged candidate exists (unless --force).
    let (_, err_unbind) = s.err(&["--json", "pair", "unbind", "--main", &main]);
    assert_eq!(err_unbind["error"]["kind"], "invalid_state", "pending candidate must block unbind: {err_unbind}");

    // Takeover also blocks destructive unbind without --force, and survives sub-agent closure.
    let dp_id = d["dispatchId"].as_str().unwrap();
    s.json(&["pair", "reject", "--main", &main, "--id", dp_id]);
    let tk = s.json(&["pair", "takeover", "--main", &main, "--id", dp_id]);
    assert!(tk["active"].as_bool() == Some(true) || tk["worktree"].is_string(), "{tk}");
    let (_, err_tk_unbind) = s.err(&["--json", "pair", "unbind", "--main", &main]);
    assert_eq!(err_tk_unbind["error"]["kind"], "invalid_state", "takeover must block unbind: {err_tk_unbind}");

    // Explicit --force succeeds and cleans up.
    let forced = s.json(&["pair", "unbind", "--main", &main, "--force"]);
    assert_eq!(forced["unbound"], true, "{forced}");
}

#[test]
fn reviewer_only_bind_never_interrupts_active_worker_or_wakes_lazy_worker() {
    let s = Session::new();
    let (_, main) = setup(&s);

    // 1. Lazy bind with reviewer: disabling reviewer without --lazy must NOT spawn the lazy worker (#4).
    let lazy_b = s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--reviewer-kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--reviewer",
        "fake",
        "--sandbox",
        "false",
        "--lazy",
    ]);
    assert!(lazy_b["subAddr"].is_null(), "lazy bind starts without sub: {lazy_b}");
    let off = s.json(&["pair", "bind", "--main", &main, "--no-reviewer"]);
    assert!(off["spec"]["reviewer"].is_null(), "{off}");
    assert!(off["subAddr"].is_null(), "disabling reviewer must NOT wake lazy worker: {off}");

    // 2. While worker is actively dispatching, enabling/disabling reviewer must NOT interrupt the worker.
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--no-wait",
        "--sync-context",
        "false",
        "--verify",
        "grep -q finished-ok hello.txt",
        "SLEEP:900\nSH:echo finished-ok >> hello.txt",
    ]);
    let dp_id = d["dispatchId"].as_str().unwrap().to_owned();
    let sub_a = d["subAddr"].as_str().unwrap().to_owned();
    wait_until("worker mid-turn", || get(&s, &sub_a)["status"]["state"] == "working");

    let rev_on = s.json(&["pair", "bind", "--reviewer-kind", "acp", "--main", &main, "--reviewer", "fake"]);
    assert_eq!(rev_on["status"], "dispatching", "active worker status must be preserved: {rev_on}");
    let rev_off = s.json(&["pair", "bind", "--main", &main, "--no-reviewer"]);
    assert_eq!(rev_off["status"], "dispatching", "disabling reviewer must not reset active dispatch: {rev_off}");

    wait_until("dispatch completes uninterrupted", || {
        s.json(&["pair", "status", "--main", &main])["binding"]["status"] == "ready"
    });
    let st = s.json(&["pair", "status", "--main", &main]);
    let rec = st["binding"]["history"].as_array().unwrap().iter().find(|r| r["id"] == dp_id).unwrap();
    assert_eq!(rec["status"], "pending", "worker must complete uninterrupted: {rec}");
    assert!(rec["verify"].is_null());
}

#[test]
fn cancelled_dispatch_with_uncovered_edits_retains_worktree_and_merge_preserves_ref_on_state_error() {
    let s = Session::new();
    let (_, main) = setup(&s);
    let b = s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let wt = std::path::PathBuf::from(b["activeWorktree"].as_str().unwrap());

    // N1 (R08): Worker creates a sensitive `.env` file (excluded from reuse::save) then gets cancelled.
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--no-wait",
        "--sync-context",
        "false",
        "SH:echo SECRET=1 > .env\nSLEEP:8000",
    ]);
    let dp_id = d["dispatchId"].as_str().unwrap().to_owned();
    let sub_a = d["subAddr"].as_str().unwrap().to_owned();
    wait_until("sensitive edit created", || wt.join(".env").is_file());
    s.json(&["interrupt", &sub_a]);
    wait_until("cancelled dispatch settled", || {
        s.json(&["pair", "status", "--main", &main])["binding"]["status"] == "ready"
    });
    let st = s.json(&["pair", "status", "--main", &main]);
    let rec = st["binding"]["history"].as_array().unwrap().iter().find(|r| r["id"] == dp_id).unwrap();
    assert_eq!(rec["status"], "recovery_failed", "uncovered cancelled edits must enter recovery_failed: {rec}");
    // Next normal dispatch continues in the retained worktree instead of silently wiping `.env`!
    let d2 = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo ok >> hello.txt"]);
    assert_eq!(d2["status"], "pending", "{d2}");
    assert!(wt.join(".env").is_file(), "uncovered .env must NOT have been wiped by refresh");

    // N5: If state.json cannot be persisted during merge, merge returns an error and preserves candidate ref.
    let state_file = wt.parent().unwrap().parent().unwrap().join("state.json");
    let backup = state_file.with_extension("bak");
    std::fs::rename(&state_file, &backup).unwrap();
    std::fs::create_dir(&state_file).unwrap();
    let merge_out = s.h2(&["--json", "pair", "merge", "--main", &main]);
    std::fs::remove_dir(&state_file).unwrap();
    std::fs::rename(&backup, &state_file).unwrap();
    assert!(!merge_out.status.success(), "merge must fail when state.json cannot persist");
    let cand_sha = d2["candidate"]["commit"].as_str().unwrap();
    let ref_check = Command::new("git")
        .current_dir(&wt)
        .args(["rev-parse", "--verify", &format!("refs/herdr2/candidates/{cand_sha}")])
        .output()
        .unwrap();
    assert!(ref_check.status.success(), "candidate ref must be preserved when state persistence fails");
}

#[test]
fn lazy_bind_defers_worktree_unbind_guards_dirty_and_gc_quarantines_uncovered() {
    let s = Session::new();
    let (_, main) = setup(&s);

    // 1. Explicit `--lazy` defers BOTH sub-agent and worktree creation until first dispatch.
    let b =
        s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false", "--lazy"]);
    assert!(b["subAddr"].is_null(), "lazy bind must not spawn sub-agent: {b}");
    assert!(b["activeWorktree"].is_null(), "lazy bind must defer worktree creation: {b}");

    // 2. First dispatch allocates the worktree under `<state>/pair/worktrees/herdr2-wt-*` (not double-nested).
    let d1 = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo one >> hello.txt"]);
    assert_eq!(d1["status"], "pending", "{d1}");
    let wt_str = d1["worktree"].as_str().expect("dispatch worktree").to_owned();
    assert!(wt_str.contains("/pair/worktrees/herdr2-wt-") && !wt_str.contains("/pair/pair/worktrees/"), "{wt_str}");
    let wt = std::path::PathBuf::from(&wt_str);

    // 3. Rejected candidate still blocks non-force `pair unbind`.
    s.json(&["pair", "reject", "--main", &main]);
    let (_, err_rej) = s.err(&["--json", "pair", "unbind", "--main", &main]);
    assert_eq!(err_rej["error"]["kind"], "invalid_state", "rejected worktree must block non-force unbind: {err_rej}");

    // 4. After merging cleanly, dropping an uncovered `.env` file into the active worktree
    //    blocks non-force `pair unbind` via live worktree inspection.
    let d2 = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo two >> hello.txt"]);
    assert_eq!(d2["status"], "pending", "{d2}");
    s.json(&["pair", "merge", "--main", &main]);
    std::fs::write(wt.join(".env"), "API_KEY=do-not-lose\n").unwrap();
    let (_, err_dirty) = s.err(&["--json", "pair", "unbind", "--main", &main]);
    assert_eq!(err_dirty["error"]["kind"], "invalid_state", "dirty .env must block non-force unbind: {err_dirty}");

    // 5. Closing main while `.env` exists quarantines the retired checkout instead of deleting it.
    s.json(&["kill", &main]);
    wait_until("retired checkout quarantined", || {
        let wts = s.json(&["pair", "worktrees"]);
        wts["entries"].as_array().is_some_and(|arr| {
            arr.iter().any(|e| e["path"] == wt_str && e["kind"] == "retired" && e["state"] == "quarantined")
        })
    });
    assert!(wt.join(".env").is_file(), "quarantined worktree must preserve uncovered .env on disk");

    // 6. Drop an untracked on-disk orphan directory alongside managed worktrees.
    let orphan_dir = wt.parent().unwrap().join("herdr2-wt-orphan-readonly");
    std::fs::create_dir_all(&orphan_dir).unwrap();
    std::fs::write(orphan_dir.join("note.txt"), "keep\n").unwrap();

    // `pair worktrees` reports both the quarantined entry (with uncovered `.env`) and the orphan read-only.
    let inv = s.json(&["pair", "worktrees"]);
    assert_eq!(inv["protectionMode"], false, "{inv}");
    let entries = inv["entries"].as_array().unwrap();
    let q = entries.iter().find(|e| e["path"] == wt_str).expect("quarantined entry");
    assert_eq!(q["state"], "quarantined", "{q}");
    assert!(
        q["uncovered"].as_array().unwrap().iter().any(|u| u["path"] == ".env" && u["reason"] == "sensitive"),
        "{q}"
    );
    assert!(
        entries
            .iter()
            .any(|e| e["path"].as_str().is_some_and(|p| p.ends_with("herdr2-wt-orphan-readonly"))
                && e["kind"] == "orphan"),
        "{inv}"
    );

    // 7. `pair gc` dry-run and `--apply` NEVER delete quarantined checkouts or on-disk orphans.
    let dry = s.json(&["pair", "gc"]);
    assert_eq!(dry["applied"], false, "{dry}");
    assert_eq!(dry["released"], 0, "{dry}");
    let applied = s.json(&["pair", "gc", "--apply"]);
    assert_eq!(applied["applied"], true, "{applied}");
    assert_eq!(applied["released"], 0, "{applied}");
    assert!(wt.join(".env").is_file(), "gc --apply must never delete quarantined worktree");
    assert!(orphan_dir.join("note.txt").is_file(), "gc --apply must never delete on-disk orphan");
}

#[test]
fn p2_recovery_lifecycle_refs_inventory_digest_discard_and_clean_orphan_gc() {
    let s = Session::new();
    let (repo, main) = setup(&s);
    let repo_str = repo.to_string_lossy().into_owned();
    let b = s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let wt_str = b["activeWorktree"].as_str().unwrap().to_owned();
    let wt = std::path::PathBuf::from(&wt_str);

    // 1. Trigger a cancelled dispatch with both coverable (`saved.txt`) and uncovered (`.env`) files
    //    so an immutable recovery ref is created while the checkout is retained.
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--no-wait",
        "--sync-context",
        "false",
        "SH:echo recovered-body > saved.txt && echo SECRET=1 > .env\nSLEEP:8000",
    ]);
    let sub_a = d["subAddr"].as_str().unwrap().to_owned();
    wait_until("files created in worktree", || wt.join("saved.txt").is_file() && wt.join(".env").is_file());
    s.json(&["interrupt", &sub_a]);
    wait_until("cancelled dispatch settled", || {
        s.json(&["pair", "status", "--main", &main])["binding"]["status"] == "ready"
    });

    // 2. Recovery point list / inspect / restore / CAS delete.
    let list = s.json(&["pair", "recovery", "list", "--repo", &repo_str]);
    let rec_entry = list["entries"].as_array().unwrap().first().expect("expected recovery point");
    let rec_id = rec_entry["id"].as_str().unwrap().to_owned();
    let rec_oid = rec_entry["oid"].as_str().unwrap().to_owned();
    assert!(rec_entry["changedFiles"].as_u64().unwrap() >= 1, "{rec_entry}");

    let insp = s.json(&["pair", "recovery", "inspect", &rec_id, "--repo", &repo_str]);
    assert_eq!(insp["oid"], rec_oid, "{insp}");
    assert!(insp["patch"].as_str().unwrap().contains("recovered-body"), "{insp}");

    // Refuses restoring inside owner repo or non-empty directory.
    let (_, err_inside) = s.err(&[
        "--json",
        "pair",
        "recovery",
        "restore",
        &rec_id,
        "--repo",
        &repo_str,
        "--to",
        &repo.join("nested-restore").to_string_lossy(),
    ]);
    assert_eq!(err_inside["error"]["kind"], "invalid_params", "{err_inside}");

    let non_empty = s.root.join("non-empty-restore");
    std::fs::create_dir_all(&non_empty).unwrap();
    std::fs::write(non_empty.join("existing.txt"), "stay").unwrap();
    let (_, err_non_empty) = s.err(&[
        "--json",
        "pair",
        "recovery",
        "restore",
        &rec_id,
        "--repo",
        &repo_str,
        "--to",
        &non_empty.to_string_lossy(),
    ]);
    assert_eq!(err_non_empty["error"]["kind"], "invalid_params", "{err_non_empty}");

    let restore_dest = s.root.join("restored-recovery");
    let restored =
        s.json(&["pair", "recovery", "restore", &rec_id, "--repo", &repo_str, "--to", &restore_dest.to_string_lossy()]);
    assert_eq!(restored["oid"], rec_oid, "{restored}");
    assert_eq!(std::fs::read_to_string(restore_dest.join("saved.txt")).unwrap(), "recovered-body\n");

    // 3. Cross-session hidden ref inventory (`h2 pair refs`) marks foreign refs as unknown_or_other_session.
    let head_sha = String::from_utf8_lossy(
        &Command::new("git").current_dir(&repo).args(["rev-parse", "HEAD"]).output().unwrap().stdout,
    )
    .trim()
    .to_owned();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["update-ref", "refs/herdr2/candidates/deadbeef0000", &head_sha])
            .status()
            .unwrap()
            .success()
    );
    let refs = s.json(&["pair", "refs", "--repo", &repo_str]);
    let ref_entries = refs["entries"].as_array().unwrap();
    assert!(ref_entries.iter().any(|e| e["category"] == "recovery" && e["ownership"] == "recovery_point"), "{refs}");
    assert!(
        ref_entries.iter().any(|e| {
            e["reference"] == "refs/herdr2/candidates/deadbeef0000"
                && e["ownership"] == "unknown_or_other_session"
                && e["safeToPrune"] == false
        }),
        "{refs}"
    );

    // Atomic CAS delete rejects wrong OID and succeeds with exact OID.
    let (_, err_oid) =
        s.err(&["--json", "pair", "recovery", "delete", &rec_id, "--repo", &repo_str, "--expected-oid", &head_sha]);
    assert_eq!(err_oid["error"]["kind"], "stale_oid", "{err_oid}");
    let del = s.json(&["pair", "recovery", "delete", &rec_id, "--repo", &repo_str, "--expected-oid", &rec_oid]);
    assert_eq!(del["deletedOid"], rec_oid, "{del}");

    // 4. Kill main while `.env` exists -> quarantined with fingerprint; digest-verified discard enforces TOCTOU.
    s.json(&["kill", &main]);
    wait_until("quarantined with fingerprint", || {
        let inv = s.json(&["pair", "worktrees"]);
        inv["entries"].as_array().is_some_and(|arr| {
            arr.iter().any(|e| e["path"] == wt_str && e["state"] == "quarantined" && e["fingerprint"].is_string())
        })
    });
    let inv = s.json(&["pair", "worktrees"]);
    let q = inv["entries"].as_array().unwrap().iter().find(|e| e["path"] == wt_str).unwrap();
    let cid = q["checkoutId"].as_str().unwrap().to_owned();
    let fp1 = q["fingerprint"].as_str().unwrap().to_owned();

    // Mutate `.env` after inspecting fingerprint -> old digest must fail with `stale_digest`!
    std::fs::write(wt.join(".env"), "SECRET=2\n").unwrap();
    let (_, err_stale) = s.err(&["--json", "pair", "gc", "--apply", "--checkout", &cid, "--discard-digest", &fp1]);
    assert_eq!(err_stale["error"]["kind"], "stale_digest", "{err_stale}");
    assert!(wt.join(".env").is_file(), "stale digest must preserve quarantined directory");

    // Re-read updated fingerprint -> matching digest discards cleanly!
    let inv2 = s.json(&["pair", "worktrees"]);
    let fp2 = inv2["entries"].as_array().unwrap().iter().find(|e| e["checkoutId"] == cid).unwrap()["fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(fp2, fp1);
    let disc = s.json(&["pair", "gc", "--apply", "--checkout", &cid, "--discard-digest", &fp2]);
    assert_eq!(disc["released"], 1, "{disc}");
    assert!(!wt.exists(), "confirmed digest discard must remove quarantined directory");

    // 5. Verified clean on-disk orphan vs dirty/unmarked orphan with `--include-clean-orphans`.
    let wt_root = wt.parent().unwrap();
    let clean_orphan = wt_root.join("herdr2-wt-clean-orphan");
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["worktree", "add", "--detach", &clean_orphan.to_string_lossy(), &head_sha])
            .status()
            .unwrap()
            .success()
    );
    let dot_git = std::fs::read_to_string(clean_orphan.join(".git")).unwrap();
    let admin = clean_orphan.join(dot_git.trim_end().strip_prefix("gitdir: ").unwrap());
    let repo_canon = repo.canonicalize().unwrap();
    std::fs::write(admin.join("herdr2-owned"), format!("repo={}\nbase={head_sha}\n", repo_canon.display())).unwrap();
    std::fs::write(admin.join("herdr2-base"), format!("{head_sha}\n")).unwrap();

    let dirty_orphan = wt_root.join("herdr2-wt-dirty-orphan");
    std::fs::create_dir_all(&dirty_orphan).unwrap();
    std::fs::write(dirty_orphan.join("keep.txt"), "unmarked").unwrap();

    // Default `gc --apply` leaves both orphans untouched.
    let gc_def = s.json(&["pair", "gc", "--apply"]);
    assert_eq!(gc_def["orphansReleased"], 0, "{gc_def}");
    assert!(clean_orphan.is_dir() && dirty_orphan.is_dir());

    // `--include-clean-orphans` removes ONLY the verified clean orphan and preserves the unmarked one.
    let gc_orph = s.json(&["pair", "gc", "--apply", "--include-clean-orphans"]);
    assert_eq!(gc_orph["orphansReleased"], 1, "{gc_orph}");
    assert!(!clean_orphan.exists(), "verified clean orphan should be released");
    assert!(dirty_orphan.join("keep.txt").is_file(), "unmarked/dirty orphan must be preserved");

    // 6. Corrupt `state.json` puts daemon into read-only protectionMode on restart.
    let state_file = wt_root.parent().unwrap().join("state.json");
    s.json(&["server", "stop"]);
    std::fs::write(&state_file, "{corrupt json").unwrap();
    let prot_inv = s.json(&["pair", "worktrees"]);
    assert_eq!(prot_inv["protectionMode"], true, "{prot_inv}");
    assert_eq!(prot_inv["stateLoadStatus"], "corrupt", "{prot_inv}");
    let prot_gc = s.json(&["pair", "gc", "--apply", "--include-clean-orphans"]);
    assert_eq!(prot_gc["applied"], false, "{prot_gc}");
    assert_eq!(prot_gc["protectionMode"], true, "{prot_gc}");
    assert!(dirty_orphan.join("keep.txt").is_file());
}
