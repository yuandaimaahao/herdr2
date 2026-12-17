use super::*;

#[test]
fn pair_surgical_rollback_preserves_staged_and_unrelated_edits_conflict_guard_and_ref_gc() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-surgical-rb");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // Workspace-scoped default override in `pair.json`.
    let cfg_ws = s.json(&[
        "pair",
        "config-set",
        "--workspace",
        repo_str,
        "--agent",
        "fake",
        "--model",
        "ws-model-v1",
        "--sandbox",
        "false",
    ]);
    assert!(!cfg_ws["workspaces"].as_object().unwrap().is_empty(), "{cfg_ws}");

    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    let bound = s.json(&["pair", "bind", "--main", &main_t]);
    assert_eq!(bound["spec"]["model"], "ws-model-v1", "workspace default must win: {bound}");

    // Stage `staged.txt` in `.git/index` BEFORE dispatch.
    std::fs::write(repo_dir.join("staged.txt"), "keep-staged\n").unwrap();
    let git_add = Command::new("git").args(["add", "staged.txt"]).current_dir(&repo_dir).output().unwrap();
    assert!(git_add.status.success());

    // Sub-agent mutates `hello.txt` and creates `sub_only.txt`, exporting a real scoped patch.
    let sub_patch_1 = write_sub_patch_script(
        &s,
        "sub-surgical-1.sh",
        "printf 'sub-line\\n' >> hello.txt && printf 'temp\\n' > sub_only.txt",
        "hello.txt,sub_only.txt",
    );
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        &format!("SH:{}", sub_patch_1.display()),
    ]);
    assert_eq!(d1["status"], "pending");
    let wt = std::path::Path::new(d1["worktree"].as_str().unwrap());
    assert!(wt.join("sub_only.txt").exists());
    assert!(!repo_dir.join("sub_only.txt").exists());
    let pv = s.json(&["pair", "rollback", "--main", &main_t, "--dry-run"]);
    assert_eq!(pv["status"], "dry_run");
    assert_eq!(pv["affectedFiles"].as_array().unwrap().len(), 2);
    assert!(wt.exists());
    assert!(!s.h2(&["pair", "merge", "--main", &main_t, "--candidate", "abc"]).status.success());
    let conflict = repo_dir.join("hello.txt");
    std::fs::write(&conflict, "manual changes\n").unwrap();
    let refusal = s.json(&["pair", "merge", "--main", &main_t]);
    assert_eq!(refusal["status"], "manual_required", "{refusal}");
    assert_eq!(std::fs::read_to_string(&conflict).unwrap(), "manual changes\n");
    assert!(wt.exists());
    std::fs::write(&conflict, "initial\n").unwrap();
    let merged = s.json(&["pair", "merge", "--main", &main_t]);
    assert!(merged["landedCommit"].is_null());
    assert!(wt.is_dir());
    assert_eq!(merged["status"], "applied", "{merged}");
    assert_eq!(s.json(&["pair", "status", "--main", &main_t])["binding"]["activeTask"]["phase"], "applied");
    assert_eq!(std::fs::read_to_string(wt.join("staged.txt")).unwrap(), "keep-staged\n");
    assert_eq!(std::fs::read_to_string(conflict).unwrap(), "initial\nsub-line\n");
    let staged = Command::new("git").args(["diff", "--cached", "--name-only"]).current_dir(&repo_dir).output().unwrap();
    assert_eq!(staged.stdout, b"staged.txt\n");
    let original = std::fs::read(repo_dir.join("hello.txt")).unwrap();
    std::fs::write(repo_dir.join("hello.txt"), "later edit").unwrap();
    let blocked = s.json(&["pair", "rollback", "--main", &main_t, "--dry-run"]);
    assert!(blocked["conflicts"].to_string().contains("hello.txt"), "{blocked}");
    assert!(!s.h2(&["pair", "rollback", "--main", &main_t]).status.success());
    std::fs::write(repo_dir.join("hello.txt"), original).unwrap();
    let preview = s.json(&["pair", "rollback", "--main", &main_t, "--dry-run"]);
    assert_eq!(preview["mode"], "v2-worktree-revert-preview");
    assert!(repo_dir.join("sub_only.txt").exists());
    let rb = s.json(&["pair", "rollback", "--main", &main_t]);
    assert_eq!(rb["mode"], "v2-worktree-revert");
    assert!(!repo_dir.join("sub_only.txt").exists());
    assert_eq!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(), "initial\n");
    assert_eq!(std::fs::read_to_string(repo_dir.join("staged.txt")).unwrap(), "keep-staged\n");
}

#[test]
fn pair_reject_preserves_edits_and_manual_mixed_commit_cannot_be_reverted() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let d = s.json(&["pair", "dispatch", "--main", &main, "SH:echo foo > new.txt"]);
    assert_eq!(d["status"], "pending");
    assert!(!s.h2(&["pair", "dispatch", "--main", &main, "--new-task", "unrelated"]).status.success());
    s.json(&["pair", "reject", "--main", &main]);
    let d2 = s.json(&["pair", "dispatch", "--main", &main, "--verify", "grep foo new.txt", "SH:echo bar >> new.txt"]);
    assert_eq!(d2["status"], "pending", "{d2}");
    assert_eq!(d["worktree"], d2["worktree"]);
    assert!(!s.h2(&["pair", "rollback", "--main", &main, "--id", d["dispatchId"].as_str().unwrap()]).status.success());
    assert!(
        !s.h2(&["pair", "merged", "--main", &main, "--commit", d2["candidate"]["commit"].as_str().unwrap()])
            .status
            .success()
    );
    std::fs::write(repo.join("new.txt"), "foo\nbar\nowner\n").unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=Owner", "-c", "user.email=owner@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["add", "new.txt"]);
    git(&["commit", "-m", "manual"]);
    let head = git(&["rev-parse", "HEAD"]);
    let landed = s.json(&["pair", "merged", "--main", &main, "--commit", &head]);
    assert_eq!(landed["manual"], true, "{landed}");
    let pv = s.json(&["pair", "rollback", "--main", &main, "--dry-run"]);
    assert_eq!(pv["mode"], "v2-manual-preview");
    assert!(pv["conflicts"].to_string().contains("manually"));
    assert!(!s.h2(&["pair", "rollback", "--main", &main]).status.success());
    assert_eq!(git(&["rev-parse", "HEAD"]), head);
}

#[test]
fn pair_discard_does_not_depend_on_truncated_display_patch() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-truncated-rb");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    // The sub creates a >2 MiB file and exports it: the saved `.patch` is capped at the 2 MiB
    // safety limit. Discard uses the isolated workspace and does not depend on preview bytes.
    let sub_big =
        write_sub_patch_script(&s, "sub-big.sh", "head -c 3145728 /dev/zero | tr '\\0' 'x' > big.txt", "big.txt");
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        &format!("SH:{}", sub_big.display()),
    ]);
    assert_eq!(d["status"], "pending");
    assert_eq!(d["patchTruncated"], true);
    let wt = std::path::Path::new(d["worktree"].as_str().unwrap());
    assert_eq!(std::fs::metadata(wt.join("big.txt")).unwrap().len(), 3_145_728);
    s.json(&["pair", "rollback", "--main", &main_t]);
    assert!(wt.is_dir());
    assert!(!wt.join("big.txt").exists());
    assert!(!repo_dir.join("big.txt").exists());
}

#[test]
fn pair_uses_whole_isolated_tree_including_edits_after_patch_export() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-ambiguous-rb");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    // The sub exports its scoped patch, THEN another edit lands on the SAME file before Core
    // captures the post snapshot (simulating a user edit inside the dispatch window). The patch
    // no longer reproduces the post state of a touched file: ambiguous -> refuse, no edits.
    let script = s.root.join("sub-ambiguous.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^]]*\\)\\].*/\\1/p' | head -n1)\n\
             \"$H2_BIN\" pair patch record --id \"$DID\" .\n\
             echo sub-edit >> hello.txt\n\
             \"$H2_BIN\" pair patch export --id \"$DID\" --files hello.txt\n\
             echo user-extra >> hello.txt\n",
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        &format!("SH:{}", script.display()),
    ]);
    assert_eq!(d["status"], "pending");
    assert!(d["diffExcerpt"].as_str().unwrap().contains("user-extra"));
    assert_eq!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(), "initial\n");
    assert!(d["patchFile"].is_null());
    s.json(&["pair", "rollback", "--main", &main_t]);
    assert_eq!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(), "initial\n");
}

#[test]
fn compact_dispatch_retains_details_across_rework_and_explicit_merge() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo-compact");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let dispatch = |task: &str| {
        s.json(&[
            "pair",
            "dispatch",
            "--main",
            &main,
            "--compact",
            "--sync-context",
            "false",
            "--verify",
            "grep first hello.txt && echo verify-marker",
            task,
        ])
    };
    let first = dispatch(&reported("SH:echo first >> hello.txt", "passed"));
    assert_eq!(first["status"], "pending", "{first}");
    let id = first["dispatchId"].as_str().unwrap();
    assert!(first["verify"].is_null());
    assert_eq!(first["workerCheck"]["status"], "passed", "{first}");
    assert_eq!(first["filesChanged"], 1);
    assert!(first.get("subReply").is_none() && first.get("diffExcerpt").is_none());
    assert!(first["verify"].get("output").is_none());
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
    let result = |section: &str| s.json(&["pair", "result", "--main", &main, "--id", id, "--section", section]);
    assert_eq!(result("files")["files"][0]["path"], "hello.txt");
    s.json(&["pair", "reject", "--main", &main, "--id", id]);
    let second = dispatch("SH:echo second >> hello.txt");
    let next = second["dispatchId"].as_str().unwrap();
    assert_ne!(id, next);
    assert_eq!(second["taskId"], id);
    let old = result("verify");
    assert_eq!(old["dispatchId"], id);
    assert_eq!(old["status"], "rejected");
    assert_eq!(old["workerCheck"], first["workerCheck"]);
    assert!(!s.h2(&["pair", "result", "--main", &main, "--id", "expired"]).status.success());
    let state = s.json(&["pair", "status", "--main", &main, "--compact"]);
    assert!(state["binding"].get("history").is_none());
    assert_eq!(state["binding"]["latest"]["dispatchId"], next);
    assert_eq!(state["binding"]["activeTask"]["phase"], "pending");
    let delta = s.json(&["pair", "diff", "--main", &main, "--id", next, "--attempt"]);
    assert!(!delta["patch"].as_str().unwrap().contains("+first"));
    assert!(delta["patch"].as_str().unwrap().contains("+second"));
    let full = s.json(&["pair", "diff", "--main", &main, "--id", next]);
    assert!(full["patch"].as_str().unwrap().contains("+first"));
    let sha = second["candidate"]["commit"].as_str().unwrap();
    assert_eq!(full["postRef"], sha);
    s.json(&["pair", "merge", "--main", &main, "--id", next, "--candidate", sha]);
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\nfirst\nsecond\n");
    let full_state = s.json(&["pair", "status", "--main", &main]);
    assert_eq!(full_state["binding"]["history"].as_array().unwrap().len(), 2);
}

#[test]
fn compact_mcp_background_failure_can_be_inspected_without_redispatch() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo-compact-mcp");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--cwd", repo.to_str().unwrap(), "--prompt", "ready"]);
    wait_until("main ready", || get(&s, &main)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let mcp = |args: Value| {
        let msg = format!("MCP_CALL:h2_pair:{args}");
        s.json(&["send", "--wait", &main, &msg]);
        let last = s.json(&["read", "--last", &main]);
        let text = last["text"].as_str().unwrap();
        let (_, body) = text.split_once("MCP_RESULT:").unwrap_or_else(|| panic!("missing MCP response: {text}"));
        serde_json::Deserializer::from_str(body).into_iter::<Value>().next().unwrap().unwrap()
    };
    let start = mcp(serde_json::json!({
        "action":"dispatch", "compact":true, "wait":false, "sync_context":false,
        "task":reported("SH:echo change >> hello.txt","failed"),"verify_cmd":"echo diagnostic && exit 1"
    }));
    assert_eq!(start["status"], "dispatching");
    assert!(start.get("subReply").is_none());
    let id = start["dispatchId"].as_str().unwrap();
    wait_until("background verify failed", || {
        s.json(&["pair", "status", "--compact", "--main", &main])["binding"]["latest"]["status"] == "verify_failed"
    });
    let state = mcp(serde_json::json!({"action":"status","compact":true}));
    assert!(state["binding"].get("history").is_none());
    let latest = &state["binding"]["latest"];
    assert_eq!(latest["dispatchId"], id);
    assert_eq!(latest["workerCheck"]["status"], "failed");
    assert!(latest["verify"].get("output").is_none());
    let detail = mcp(serde_json::json!({"action":"result","dispatch_id":id,"section":"verify"}));
    assert_eq!(detail["dispatchId"], id);
    assert_eq!(detail["workerCheck"]["summary"], "diagnostic");
    assert_eq!(s.json(&["pair", "status", "--main", &main])["binding"]["totalDispatches"], 1);
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
}

#[test]
#[ignore = "set HARNESS_TEMPLATE_DIR to the sibling aosp-harness/harness template"]
fn aosp_harness_paired_session_worktree() {
    let template = std::env::var("HARNESS_TEMPLATE_DIR").unwrap();
    let s = Session::new();
    configure_fake_preset(&s);
    let owner = s.root.join("owner");
    let tree = s.root.join("source");
    assert!(s.program("cp").arg("-a").arg(template).arg(&owner).status().unwrap().success());
    workspace::trust(&s, &owner);
    std::fs::write(owner.join("features/dev-sidebar/repos.tsv"), "frameworks/base\tbase\nsystem/sepolicy\tpolicy\n")
        .unwrap();
    for args in [&["init", "-b", "main"][..], &["add", "-A"][..], &["commit", "-m", "init harness"][..]] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&owner)
            .env("GIT_AUTHOR_NAME", "Herdr2 Test")
            .env("GIT_AUTHOR_EMAIL", "test@herdr2.local")
            .env("GIT_COMMITTER_NAME", "Herdr2 Test")
            .env("GIT_COMMITTER_EMAIL", "test@herdr2.local")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    }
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

    let spawned = s.json(&[
        "run",
        "--agent",
        "fake",
        "--cwd",
        owner.to_str().unwrap(),
        "--worktree",
        "always",
        "--worktree-name",
        "feat-paired",
        "--prompt",
        "SH:echo paired-ok",
    ]);
    let addr = spawned["address"].as_str().unwrap().to_string();
    let info = s.json(&["get", &addr]);
    let wt_path = std::path::PathBuf::from(info["lineage"]["worktree_path"].as_str().unwrap());
    assert_eq!(info["lineage"]["worktree_branch"].as_str(), Some("feat-paired"), "{info}");
    assert!(wt_path.join(".git").is_file(), "paired Harness worktree must be a real git worktree");
    assert!(wt_path.join(".harness-worktree.json").is_file());
    assert!(wt_path.join("aosp/frameworks/base/.git").is_file());

    // Edit both Harness and AOSP sub-repo in the paired worktree and commit both.
    std::fs::write(wt_path.join("features/dev-sidebar/FEATURE.md"), "# Updated Feature\n").unwrap();
    for args in [&["add", "features/dev-sidebar/FEATURE.md"][..], &["commit", "-m", "update feature"][..]] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&wt_path)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "t@local")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "t@local")
            .output()
            .unwrap();
        assert!(out.status.success(), "harness git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    let aosp_fb = wt_path.join("aosp/frameworks/base");
    std::fs::write(aosp_fb.join("paired.txt"), "from paired worktree\n").unwrap();
    for args in [&["add", "paired.txt"][..], &["commit", "-m", "add paired.txt"][..]] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&aosp_fb)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "t@local")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "t@local")
            .output()
            .unwrap();
        assert!(out.status.success(), "aosp git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    }

    // Merge both Harness and AOSP back via `h2 worktree merge`.
    let merged = s.json(&["worktree", "merge", &addr]);
    assert_eq!(merged["status"], "merged", "{merged}");
    assert_eq!(std::fs::read_to_string(owner.join("features/dev-sidebar/FEATURE.md")).unwrap(), "# Updated Feature\n");
    assert_eq!(std::fs::read_to_string(tree.join("frameworks/base/paired.txt")).unwrap(), "from paired worktree\n");

    // Killing and removing the session cleans up both Harness and AOSP worktrees.
    let _ = s.json(&["kill", &addr]);
    let _ = s.json(&["rm", &addr]);
    wait_until("clean up paired worktree", || !wt_path.exists());
}
