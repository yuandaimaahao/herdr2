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
fn retired_workspace_never_runs_legacy_tools_or_falls_back_to_git() {
    use std::os::unix::fs::PermissionsExt;

    let base = std::env::temp_dir().join(format!("herdr2-retired-{}", super::super::crypto::rand_id("t")));
    let wt = base.join("herdr2-wt-harness-retained");
    std::fs::create_dir_all(base.join("bin")).unwrap();
    std::fs::create_dir_all(&wt).unwrap();
    let bin = base.join("bin/harness");
    std::fs::write(&bin, "#!/bin/sh\ntouch called\nexit 1\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cwd = base.to_str().unwrap();
    let work = wt.to_str().unwrap();
    assert!(!is_external(cwd), "an unrelated executable cannot select a provider");
    std::fs::write(base.join("harness.json"), "{}").unwrap();
    std::fs::write(base.join(".harness-target.json"), "{}").unwrap();
    std::fs::write(wt.join("keep"), "pending edits").unwrap();
    let err = check_drove_worktree_ready(cwd).unwrap_err();
    assert_eq!(err.code, "provider_not_ready");
    assert!(err.message.contains(".herdr2/workspace-provider"));
    assert!(provider_status(cwd, work, false).is_none());
    assert!(provider::prepare(&base, &base.join("new"), &[]).is_err());
    assert!(provider::create(&base, &wt, None).is_err());
    assert!(provider::live(&base, &wt, "id", None).is_err());
    assert!(provider::action(&base, "merge", "id", Some(&wt)).is_err());
    assert!(provider::rollback(&base, "id").is_err());
    assert!(merge_worktree_blocking(cwd, work, false).is_err());
    cleanup_worktree_dir(cwd, &wt);
    assert_eq!(std::fs::read_to_string(wt.join("keep")).unwrap(), "pending edits");
    assert!(!base.join("called").exists());
    std::fs::remove_dir_all(base).unwrap();
}

fn git_ok(cwd: &std::path::Path, args: &[&str]) -> String {
    let out = super::super::bg_std_command("git")
        .args(["-C"])
        .arg(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@local")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@local")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_ignored_caches(dir: &std::path::Path) {
    for (rel, body) in [
        ("node_modules/pkg/index.js", "dep-v1"),
        ("target/debug/lib.rlib", "rust-artifact"),
        ("dist/app.js", "bundle-v1"),
        (".env", "SECRET=keep"),
    ] {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
}

fn cache_hashes(dir: &std::path::Path) -> Vec<(String, String)> {
    ["node_modules/pkg/index.js", "target/debug/lib.rlib", "dist/app.js", ".env"]
        .into_iter()
        .map(|rel| {
            let bytes = std::fs::read(dir.join(rel)).unwrap();
            (rel.to_string(), super::super::crypto::sha256_hex(&bytes))
        })
        .collect()
}

fn warm_repo(name: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf, String) {
    let base = std::env::temp_dir().join(format!("herdr2-warm-{name}-{}", super::super::crypto::rand_id("t")));
    let repo = base.join("repo");
    let parent = base.join("wts");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&parent).unwrap();
    git_ok(&repo, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join(".gitignore"), "node_modules/\ntarget/\ndist/\n.env\n").unwrap();
    std::fs::write(repo.join("src/lib.rs"), "pub fn value() -> i32 { 1 }\n").unwrap();
    git_ok(&repo, &["add", ".gitignore", "src/lib.rs"]);
    git_ok(&repo, &["commit", "-q", "-m", "base"]);
    let head = git_ok(&repo, &["rev-parse", "HEAD"]);
    (base, repo, parent, head)
}

#[test]
fn warm_reuse_keeps_ignored_caches_and_updates_tracked_sources() {
    let (base, repo, parent, prev) = warm_repo("keep");
    let existing = crate::worktree::create_at(&repo, &parent, &prev).unwrap();
    write_ignored_caches(&existing.dir);
    let before = cache_hashes(&existing.dir);
    std::fs::write(repo.join("src/lib.rs"), "pub fn value() -> i32 { 2 }\n").unwrap();
    git_ok(&repo, &["add", "src/lib.rs"]);
    git_ok(&repo, &["commit", "-q", "-m", "advance"]);
    let next = git_ok(&repo, &["rev-parse", "HEAD"]);

    let (dir, notice) =
        super::super::warm_reuse::switch_warm_checkout(&repo, &existing.dir, &prev, &next, "warm-keep", None, &parent)
            .unwrap();
    assert_eq!(dir.canonicalize().unwrap(), existing.dir.canonicalize().unwrap(), "{notice}");
    assert_eq!(git_ok(&dir, &["rev-parse", "HEAD"]), next);
    assert_eq!(std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(), "pub fn value() -> i32 { 2 }\n");
    assert_eq!(cache_hashes(&dir), before, "ignored caches must survive with identical hashes");
    assert!(!notice.contains("git clean"), "{notice}");
    let _ = crate::worktree::discard_owned_worktree(&repo, &dir);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn warm_reuse_refuses_when_target_tracks_an_ignored_path_and_allocates_fresh() {
    let (base, repo, parent, prev) = warm_repo("collide");
    let existing = crate::worktree::create_at(&repo, &parent, &prev).unwrap();
    write_ignored_caches(&existing.dir);
    let before = cache_hashes(&existing.dir);
    std::fs::create_dir_all(repo.join("dist")).unwrap();
    std::fs::write(repo.join("dist/app.js"), "tracked-bundle").unwrap();
    git_ok(&repo, &["add", "-f", "dist/app.js"]);
    git_ok(&repo, &["commit", "-q", "-m", "track dist"]);
    let next = git_ok(&repo, &["rev-parse", "HEAD"]);

    let (dir, _) = super::super::warm_reuse::switch_warm_checkout(
        &repo,
        &existing.dir,
        &prev,
        &next,
        "warm-collide",
        None,
        &parent,
    )
    .unwrap();
    assert_ne!(dir.canonicalize().unwrap(), existing.dir.canonicalize().unwrap());
    assert_eq!(git_ok(&existing.dir, &["rev-parse", "HEAD"]), prev);
    assert_eq!(cache_hashes(&existing.dir), before);
    assert_eq!(git_ok(&dir, &["rev-parse", "HEAD"]), next);
    assert_eq!(std::fs::read_to_string(dir.join("dist/app.js")).unwrap(), "tracked-bundle");
    let _ = crate::worktree::discard_owned_worktree(&repo, &existing.dir);
    let _ = crate::worktree::discard_owned_worktree(&repo, &dir);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn warm_reuse_refuses_when_gitignore_drops_a_rule_and_allocates_fresh() {
    let (base, repo, parent, prev) = warm_repo("expose");
    let existing = crate::worktree::create_at(&repo, &parent, &prev).unwrap();
    write_ignored_caches(&existing.dir);
    let before = cache_hashes(&existing.dir);
    std::fs::write(repo.join(".gitignore"), "node_modules/\ntarget/\n.env\n").unwrap();
    git_ok(&repo, &["add", ".gitignore"]);
    git_ok(&repo, &["commit", "-q", "-m", "drop dist ignore"]);
    let next = git_ok(&repo, &["rev-parse", "HEAD"]);

    let (dir, _) = super::super::warm_reuse::switch_warm_checkout(
        &repo,
        &existing.dir,
        &prev,
        &next,
        "warm-expose",
        None,
        &parent,
    )
    .unwrap();
    assert_ne!(dir.canonicalize().unwrap(), existing.dir.canonicalize().unwrap());
    assert_eq!(git_ok(&existing.dir, &["rev-parse", "HEAD"]), prev);
    assert_eq!(cache_hashes(&existing.dir), before);
    assert_eq!(std::fs::read_to_string(existing.dir.join("dist/app.js")).unwrap(), "bundle-v1");
    assert_eq!(git_ok(&dir, &["rev-parse", "HEAD"]), next);
    assert!(!dir.join("dist/app.js").exists(), "fresh checkout must not inherit the ignored bundle");
    let _ = crate::worktree::discard_owned_worktree(&repo, &existing.dir);
    let _ = crate::worktree::discard_owned_worktree(&repo, &dir);
    let _ = std::fs::remove_dir_all(&base);
}
