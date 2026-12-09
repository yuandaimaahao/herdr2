use super::*;

#[test]
fn fork_worktree_preflight_blocks_unready_repos_and_succeeds_when_clean() {
    let base = std::env::temp_dir().join(format!("herdr2-preflight-wt-{}", super::super::crypto::rand_id("t")));
    let repo = base.join("repo");
    let state = base.join("state");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&state).unwrap();

    // 1. Not a git repo -> not_git_repo
    let err1 = create_fork_worktree(&state, repo.to_str().unwrap(), "fk0").unwrap_err();
    assert!(err1.contains("\"code\":\"not_git_repo\""), "err1={err1}");

    // 2. Initialized with git init, no commits yet -> no_commits
    let run_git = |args: &[&str]| {
        let out = super::super::bg_std_command("git")
            .args(["-C", repo.to_str().unwrap()])
            .args(args)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@local")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@local")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    };
    run_git(&["init", "-q"]);
    std::fs::write(repo.join("calc.py"), "print(1)\n").unwrap();
    let err2 = create_fork_worktree(&state, repo.to_str().unwrap(), "fk0").unwrap_err();
    assert!(err2.contains("\"code\":\"no_commits\""), "err2={err2}");

    // 3. Committed, then dirty working tree -> dirty_worktree
    run_git(&["add", "calc.py"]);
    run_git(&["commit", "-q", "-m", "init"]);
    std::fs::write(repo.join("calc.py"), "print(1)\nprint(2)\n").unwrap();
    let err3 = create_fork_worktree(&state, repo.to_str().unwrap(), "fk0").unwrap_err();
    assert!(err3.contains("\"code\":\"dirty_worktree\""), "err3={err3}");
    assert!(err3.contains("calc.py"), "err3={err3}");

    // 4. Clean working tree (ephemeral __pycache__ ignored) + simulated MERGE_HEAD -> in_progress_op
    run_git(&["checkout", "--", "calc.py"]);
    std::fs::create_dir_all(repo.join("__pycache__")).unwrap();
    std::fs::write(repo.join("__pycache__/calc.cpython-312.pyc"), "bin").unwrap();
    std::fs::write(repo.join(".git/MERGE_HEAD"), "0000000000000000000000000000000000000000\n").unwrap();
    let err4 = create_fork_worktree(&state, repo.to_str().unwrap(), "fk0").unwrap_err();
    assert!(err4.contains("\"code\":\"in_progress_op\""), "err4={err4}");
    assert!(err4.contains("\"op\":\"merge\""), "err4={err4}");
    std::fs::remove_file(repo.join(".git/MERGE_HEAD")).unwrap();

    // 5. Clean working tree -> succeeds directly off HEAD and merges back cleanly!
    let (wt, branch) = create_fork_worktree(&state, repo.to_str().unwrap(), "fk1").unwrap();
    assert_eq!(branch, "herdr/fork-fk1");
    assert_eq!(std::fs::read_to_string(Path::new(&wt).join("calc.py")).unwrap(), "print(1)\n");

    std::fs::write(Path::new(&wt).join("calc.py"), "print(1)\nprint(2)\n").unwrap();
    std::fs::write(Path::new(&wt).join("helper.py"), "ok = True\n").unwrap();
    let merged = merge_fork_worktree(repo.to_str().unwrap(), &wt, true).unwrap();
    assert!(merged.iter().any(|f| f == "calc.py"), "merged={merged:?}");
    assert!(merged.iter().any(|f| f == "helper.py"), "merged={merged:?}");
    assert_eq!(std::fs::read_to_string(repo.join("calc.py")).unwrap(), "print(1)\nprint(2)\n");
    assert!(!Path::new(&wt).exists(), "worktree dir should be cleaned up");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn drove_worktree_preflight_catches_unready_states_and_warns_on_dirty() {
    let base = std::env::temp_dir().join(format!("herdr2-drove-preflight-{}", super::super::crypto::rand_id("t")));
    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let cwd = repo.to_str().unwrap();

    // 1. Non-git dir -> not_git_repo
    let b1 = check_drove_worktree_ready(cwd).unwrap_err();
    assert_eq!(b1.code, "not_git_repo");
    assert!(b1.fix_hint.contains("git init"));

    // 2. git init without commits -> no_commits
    let run_git = |args: &[&str]| {
        let out = super::super::bg_std_command("git")
            .args(["-C", cwd])
            .args(args)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@local")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@local")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    run_git(&["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "hi\n").unwrap();
    let b2 = check_drove_worktree_ready(cwd).unwrap_err();
    assert_eq!(b2.code, "no_commits");

    // 3. After first commit -> clean OK
    run_git(&["add", "a.txt"]);
    run_git(&["commit", "-q", "-m", "init"]);
    let ok_clean = check_drove_worktree_ready(cwd).unwrap();
    assert_eq!(ok_clean.total_dirty, 0);
    assert!(ok_clean.dirty_warning.is_none());

    // 4. index.lock present -> git_locked
    std::fs::write(repo.join(".git/index.lock"), "").unwrap();
    let b3 = check_drove_worktree_ready(cwd).unwrap_err();
    assert_eq!(b3.code, "git_locked");
    std::fs::remove_file(repo.join(".git/index.lock")).unwrap();

    // 5. Nested unborn .git directory -> nested_unborn_git
    std::fs::create_dir_all(repo.join("sub/.git")).unwrap();
    let b4 = check_drove_worktree_ready(cwd).unwrap_err();
    assert_eq!(b4.code, "nested_unborn_git");
    std::fs::remove_dir_all(repo.join("sub")).unwrap();

    // 6. Dirty working tree -> OK with non-blocking dirty_warning
    std::fs::write(repo.join("a.txt"), "modified\n").unwrap();
    let ok_dirty = check_drove_worktree_ready(cwd).unwrap();
    assert_eq!(ok_dirty.total_dirty, 1);
    assert!(ok_dirty.dirty_warning.is_some());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn merge_worktree_handles_unstaged_dirty_base_and_preserves_index() {
    let base = std::env::temp_dir().join(format!("herdr2-wt-dirty-merge-{}", super::super::crypto::rand_id("t")));
    let repo = base.join("repo");
    let wt_parent = base.join("wts");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&wt_parent).unwrap();
    let cwd = repo.to_str().unwrap();

    let run_git = |args: &[&str]| -> String {
        let out = super::super::bg_std_command("git")
            .args(["-C", cwd])
            .args(args)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@local")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@local")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).to_string()
    };

    run_git(&["init", "-q"]);
    std::fs::write(repo.join("test_unified.py"), "line1\nline2\nline3\n").unwrap();
    std::fs::write(repo.join("other.py"), "a = 1\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "init"]);

    // Simulate prior task editing `test_unified.py` in main workspace WITHOUT staging it
    // (index stays at old blob while working tree has new content).
    std::fs::write(repo.join("test_unified.py"), "line1\nline2_mlbb\nline3\n").unwrap();

    // Fork worktree from working-tree snapshot (same as prepare_task_worktree).
    let snap_commit = snapshot_working_tree_commit(cwd, &wt_parent).unwrap();
    let wt_dir = wt_parent.join("wt1");
    let wt_str = wt_dir.to_str().unwrap();
    run_git(&["worktree", "add", "--detach", wt_str, &snap_commit]);

    // Worker edits the already-dirty file and adds a new file.
    std::fs::write(wt_dir.join("test_unified.py"), "line1\nline2_mlbb\nline3\nline4_unit_test\n").unwrap();
    std::fs::write(wt_dir.join("new_test.py"), "def test_ok(): pass\n").unwrap();

    // Merge back MUST succeed (no `does not match index` deadlock) AND keep `.git/index` untouched!
    let merged = merge_worktree_blocking(cwd, wt_str, false).unwrap();
    assert!(merged.iter().any(|f| f == "test_unified.py"));
    assert!(merged.iter().any(|f| f == "new_test.py"));
    assert_eq!(
        std::fs::read_to_string(repo.join("test_unified.py")).unwrap(),
        "line1\nline2_mlbb\nline3\nline4_unit_test\n"
    );
    let status = run_git(&["status", "--porcelain"]);
    assert!(status.contains(" M test_unified.py"), "index must remain unstaged: {status:?}");
    assert!(
        !status.contains("M  test_unified.py") && !status.contains("MM test_unified.py"),
        "index polluted: {status:?}"
    );
    assert!(status.contains("?? new_test.py"), "new file should stay untracked, not staged: {status:?}");

    // Now test non-overlapping concurrent edits in BOTH main working tree and a second worktree.
    let snap2 = snapshot_working_tree_commit(cwd, &wt_parent).unwrap();
    let wt2_dir = wt_parent.join("wt2");
    let wt2_str = wt2_dir.to_str().unwrap();
    run_git(&["worktree", "add", "--detach", wt2_str, &snap2]);

    // Concurrent edit to top of file in main workspace, bottom of file in worktree.
    std::fs::write(repo.join("test_unified.py"), "line1_main_concurrent\nline2_mlbb\nline3\nline4_unit_test\n")
        .unwrap();
    std::fs::write(wt2_dir.join("test_unified.py"), "line1\nline2_mlbb\nline3\nline4_unit_test\nline5_wt2\n").unwrap();
    let merged2 = merge_worktree_blocking(cwd, wt2_str, false).unwrap();
    assert_eq!(merged2, vec!["test_unified.py".to_string()]);
    assert_eq!(
        std::fs::read_to_string(repo.join("test_unified.py")).unwrap(),
        "line1_main_concurrent\nline2_mlbb\nline3\nline4_unit_test\nline5_wt2\n"
    );
    let status2 = run_git(&["status", "--porcelain"]);
    assert!(
        status2.contains(" M test_unified.py") && !status2.contains("MM "),
        "3-way merge must not touch index: {status2:?}"
    );

    // True overlapping conflict must fail cleanly with 422 without leaving conflict markers in main.
    let snap3 = snapshot_working_tree_commit(cwd, &wt_parent).unwrap();
    let wt3_dir = wt_parent.join("wt3");
    let wt3_str = wt3_dir.to_str().unwrap();
    run_git(&["worktree", "add", "--detach", wt3_str, &snap3]);
    std::fs::write(repo.join("other.py"), "a = 200\n").unwrap();
    std::fs::write(wt3_dir.join("other.py"), "a = 300\n").unwrap();
    let err = merge_worktree_blocking(cwd, wt3_str, false).unwrap_err();
    assert_eq!(err.status, 422);
    assert_eq!(err.code, "merge_conflict");
    assert_eq!(std::fs::read_to_string(repo.join("other.py")).unwrap(), "a = 200\n");

    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn aosp_harness_preflight_diff_merge_and_force_cleanup_contract() {
    use std::os::unix::fs::PermissionsExt;

    let base = std::env::temp_dir().join(format!("herdr2-aosp-contract-{}", super::super::crypto::rand_id("t")));
    let bin_dir = base.join("bin");
    let wt_dir = base.join("wt-1");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&wt_dir).unwrap();

    let log_file = base.join("calls.log");
    let mode_file = base.join("mode.txt");
    std::fs::write(&mode_file, "dirty").unwrap();
    let script = format!(
        "#!/usr/bin/env bash\n\
             set -euo pipefail\n\
             printf '%s\\n' \"$*\" >> {:?}\n\
             mode=\"$(cat {:?})\"\n\
             if [[ \"$1\" == \"worktree\" && \"$2\" == \"preflight\" ]]; then\n\
               if [[ \"$mode\" == \"dirty\" ]]; then\n\
                 printf '{{\"ok\":false,\"is_aosp\":true,\"code\":\"dirty_main\",\"message\":\"dirty main\",\"fix_hint\":\"commit first\",\"files\":[\"frameworks/base/Foo.java\"]}}\\n'\n\
                 exit 1\n\
               elif [[ \"$mode\" == \"legacy\" ]]; then\n\
                 printf 'harness: error: argument op: invalid choice: preflight\\n' >&2\n\
                 exit 2\n\
               else\n\
                 printf '{{\"ok\":true,\"is_aosp\":true,\"mode\":\"local\",\"feature\":\"dev-sidebar\"}}\\n'\n\
                 exit 0\n\
               fi\n\
             elif [[ \"$1\" == \"diff\" ]]; then\n\
               cat <<'JSON'\n\
{{\"ok\":true,\"tree_sha\":\"abc123\",\"changed_files\":[\"frameworks/base/Foo.java\"],\"file_hashes\":{{\"frameworks/base/Foo.java\":\"h1\"}},\"patch\":\"diff --git a/frameworks/base/Foo.java b/frameworks/base/Foo.java\\n+ok\\n\",\"truncated\":false}}\n\
JSON\n\
               exit 0\n\
             elif [[ \"$1\" == \"worktree\" && \"$2\" == \"merge\" ]]; then\n\
               printf '{{\"ok\":true,\"status\":\"merged\",\"changed_files\":[\"frameworks/base/Foo.java\"],\"base_diverged\":true}}\\n'\n\
               exit 0\n\
             elif [[ \"$1\" == \"worktree\" && \"$2\" == \"remove\" ]]; then\n\
               printf '{{\"ok\":true,\"status\":\"removed\"}}\\n'\n\
               exit 0\n\
             fi\n",
        log_file.display().to_string(),
        mode_file.display().to_string(),
    );
    let bin_path = bin_dir.join("harness");
    std::fs::write(&bin_path, script).unwrap();
    let mut perm = std::fs::metadata(&bin_path).unwrap().permissions();
    perm.set_mode(0o755);
    std::fs::set_permissions(&bin_path, perm).unwrap();

    let cwd = base.to_str().unwrap();
    // 1. Preflight dirty_main blocks with actionable hint
    let blocker = check_drove_worktree_ready(cwd).unwrap_err();
    assert_eq!(blocker.code, "dirty_main");
    assert_eq!(blocker.files, vec!["frameworks/base/Foo.java"]);

    // 2. Legacy harness without `preflight` gracefully falls back to Ok(is_aosp=true)
    std::fs::write(&mode_file, "legacy").unwrap();
    let legacy_ok = check_drove_worktree_ready(cwd).unwrap();
    assert!(legacy_ok.is_aosp);

    // 3. Clean preflight passes
    std::fs::write(&mode_file, "ok").unwrap();
    let clean_ok = check_drove_worktree_ready(cwd).unwrap();
    assert!(clean_ok.is_aosp);

    // 4. `run_aosp_harness_diff` parses tree_sha, changed_files, hashes, and unified diff
    let diff = run_aosp_harness_diff(cwd, wt_dir.to_str().unwrap(), false).unwrap();
    assert_eq!(diff.tree_sha.as_deref(), Some("abc123"));
    assert_eq!(diff.changed_files, vec!["frameworks/base/Foo.java"]);
    assert_eq!(diff.file_hashes.get("frameworks/base/Foo.java").map(String::as_str), Some("h1"));
    assert!(diff.patch.contains("+ok"));

    // 5. `merge_worktree_stage_one` parses changed_files & base_diverged from harness JSON
    let (outcome, _, _) = merge_worktree_stage_one(cwd, wt_dir.to_str().unwrap()).unwrap();
    assert_eq!(outcome.changed_files, vec!["frameworks/base/Foo.java"]);
    assert!(outcome.base_diverged);

    // 6. `cleanup_worktree_dir` invokes `./bin/harness worktree remove --force <wt>`
    std::fs::create_dir_all(&wt_dir).unwrap();
    cleanup_worktree_dir(cwd, &wt_dir);
    let calls = std::fs::read_to_string(&log_file).unwrap();
    assert!(
        calls.contains(&format!("worktree remove --force {}", wt_dir.display())),
        "expected force remove call in log:\n{calls}"
    );
    assert!(!wt_dir.exists());

    let _ = std::fs::remove_dir_all(&base);
}
