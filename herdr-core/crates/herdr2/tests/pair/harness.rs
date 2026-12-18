use super::*;
use std::path::{Path, PathBuf};
fn dispatch(s: &Session, main: &str, args: &[&str]) -> Value {
    s.json(&[&["pair", "dispatch", "--main", main, "--sync-context", "false"][..], args].concat())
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

fn fixture() -> (Session, PathBuf, PathBuf) {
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

    for (key, value) in [("user.name", "Test"), ("user.email", "test@example.invalid")] {
        assert!(s.program("git").args(["config", "--global", key, value]).status().unwrap().success());
    }
    (s, owner, tree)
}

fn bind(s: &Session, owner: &Path) -> String {
    let main = spawn_mock_claude_terminal(s, owner.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    main
}

fn git(s: &Session, dir: &Path, args: &[&str]) {
    let output = s.program("git").current_dir(dir).args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

#[test]
#[ignore = "set HARNESS_TEMPLATE_DIR to the sibling aosp-harness/harness template"]
fn aosp_harness_commit_delivery() {
    let (s, owner, tree) = fixture();
    let main = bind(&s, &owner);
    let first = dispatch(
        &s,
        &main,
        &[
            "--verify",
            "provider:check",
            "SH:echo first >> aosp/frameworks/base/hello.txt; echo policy > aosp/system/sepolicy/new; git -C aosp/frameworks/base commit -am first; git -C aosp/system/sepolicy add new; git -C aosp/system/sepolicy commit -m policy",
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
    let second = dispatch(
        &s,
        &main,
        &[
            "SH:echo again >> aosp/frameworks/base/hello.txt; git -C aosp/frameworks/base commit -am again; git -C aosp/system/sepolicy commit -am revised",
        ],
    );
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
    let next = dispatch(
        &s,
        &main,
        &[
            "SH:echo fresh > aosp/frameworks/base/next; git -C aosp/frameworks/base add next; git -C aosp/frameworks/base commit -m fresh",
        ],
    );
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
#[ignore = "set HARNESS_TEMPLATE_DIR to the sibling aosp-harness/harness template"]
fn aosp_harness_paired_session_worktree() {
    let (s, owner, tree) = fixture();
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

    // Only the owner hook is authorized. Session code must never be run as the provider.
    let hook = wt_path.join(".herdr2/workspace-provider");
    let original = std::fs::read(&hook).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nexit 77\n").unwrap();
    let main = bind(&s, &wt_path);
    let inner = dispatch(
        &s,
        &main,
        &["SH:echo nested >> aosp/frameworks/base/hello.txt; git -C aosp/frameworks/base commit -am nested"],
    );
    assert_eq!(inner["status"], "pending", "{inner}");
    let digest = inner["candidate"]["commit"].as_str().unwrap();
    let r = s.json(&["pair", "merge", "--main", &main, "--candidate", digest]);
    assert_eq!(r["merged"], true, "{r}");
    assert_eq!(std::fs::read_to_string(tree.join("frameworks/base/hello.txt")).unwrap(), "initial\n");
    assert_eq!(std::fs::read_to_string(wt_path.join("aosp/frameworks/base/hello.txt")).unwrap(), "initial\nnested\n");
    s.json(&["pair", "unbind", "--main", &main]);
    wait_until("release inner worktree", || !Path::new(inner["worktree"].as_str().unwrap()).exists());
    std::fs::write(hook, original).unwrap();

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

    assert_eq!(std::fs::read_to_string(tree.join("frameworks/base/hello.txt")).unwrap(), "initial\nnested\n");
    // Killing and removing the session cleans up both Harness and AOSP worktrees.
    let _ = s.json(&["kill", &addr]);
    let _ = s.json(&["rm", &addr]);
    wait_until("clean up paired worktree", || !wt_path.exists());
}

fn interrupted(s: &Session, main: &str) -> PathBuf {
    let (_, err) = s.err(&[
        "--json",
        "pair",
        "dispatch",
        "--main",
        main,
        "--sync-context",
        "false",
        "SH:echo draft >> aosp/frameworks/base/hello.txt",
    ]);
    assert!(err.to_string().contains("未提交"), "{err}");
    let status = s.json(&["pair", "status", "--main", main]);
    PathBuf::from(status["binding"]["activeWorktree"].as_str().unwrap())
}

#[test]
#[ignore = "set HARNESS_TEMPLATE_DIR to the sibling aosp-harness/harness template"]
fn aosp_harness_dirty_recovery() {
    let (s, owner, tree) = fixture();
    let main = bind(&s, &owner);
    let wt = interrupted(&s, &main);
    let result = dispatch(
        &s,
        &main,
        &["SH:echo fixed >> aosp/frameworks/base/hello.txt; git -C aosp/frameworks/base commit -am recovered"],
    );
    assert_eq!(result["status"], "pending", "{result}");
    let delta = s.json(&["pair", "diff", "--main", &main, "--attempt"]);
    let patch = delta["patch"].as_str().unwrap();
    assert!(patch.contains("+fixed") && !patch.contains("+draft"), "{patch}");
    s.json(&["pair", "reject", "--main", &main]);
    let repo = wt.join("aosp/frameworks/base");
    std::fs::write(repo.join("new"), "untracked").unwrap();
    let preview = s.json(&["pair", "rollback", "--main", &main, "--dry-run"]);
    assert!(preview["affectedFiles"].to_string().contains("frameworks/base/new"), "{preview}");
    let expected = preview["expectedTree"].as_str().unwrap();
    git(&s, &repo, &["add", "new"]);
    assert!(!s.h2(&["pair", "rollback", "--main", &main, "--expected-tree", expected]).status.success());
    let takeover = s.json(&["pair", "takeover", "--main", &main]);
    assert!(takeover["recoveryRef"].is_string(), "{takeover}");
    assert_eq!(std::fs::read_to_string(repo.join("new")).unwrap(), "untracked");
    git(&s, &repo, &["commit", "-m", "recovered"]);
    let landed = s.json(&["pair", "finish", "--main", &main]);
    assert_eq!(landed["merged"], true, "{landed}");
    assert!(tree.join("frameworks/base/new").exists());
}

#[test]
#[ignore = "set HARNESS_TEMPLATE_DIR to the sibling aosp-harness/harness template"]
fn aosp_harness_confirm_dirty_discard() {
    let (s, owner, tree) = fixture();
    let main = bind(&s, &owner);
    let wt = interrupted(&s, &main);
    let repo = wt.join("aosp/frameworks/base");
    git(&s, &repo, &["add", "hello.txt"]);
    std::fs::write(repo.join("hello.txt"), "later").unwrap();
    let preview = s.json(&["pair", "rollback", "--main", &main, "--dry-run"]);
    let stale = preview["expectedTree"].as_str().unwrap();
    // Changing only the index must invalidate a discard even with identical file content.
    git(&s, &repo, &["add", "hello.txt"]);
    assert!(
        !s.h2(&[
            "pair",
            "rollback",
            "--main",
            &main,
            "--id",
            preview["dispatchId"].as_str().unwrap(),
            "--expected-tree",
            stale
        ])
        .status
        .success()
    );
    assert!(wt.exists());
    std::fs::write(repo.join("hello.txt"), "final").unwrap();
    let preview = s.json(&["pair", "rollback", "--main", &main, "--dry-run"]);
    let token = preview["expectedTree"].as_str().unwrap();
    s.json(&[
        "pair",
        "rollback",
        "--main",
        &main,
        "--id",
        preview["dispatchId"].as_str().unwrap(),
        "--expected-tree",
        token,
    ]);
    s.json(&["pair", "unbind", "--main", &main]);
    wait_until("release after recovery", || !wt.exists());
    let source = tree.join("frameworks/base");
    let refs = s
        .program("git")
        .current_dir(&source)
        .args(["for-each-ref", "--format=%(refname)", "refs/herdr2/recovery/"])
        .output()
        .unwrap();
    let references = String::from_utf8(refs.stdout).unwrap();
    assert!(refs.status.success() && !references.is_empty());
    // Confirmation and retirement can save separate commits across a timestamp boundary.
    for reference in references.lines() {
        for (suffix, expected) in [("", b"final"), ("^", b"later")] {
            let content = s
                .program("git")
                .current_dir(&source)
                .args(["show", &format!("{reference}{suffix}:hello.txt")])
                .output()
                .unwrap();
            assert!(content.status.success(), "{content:?}");
            assert_eq!(content.stdout, expected, "{reference}{suffix}");
        }
    }
}

#[test]
#[ignore = "set HARNESS_TEMPLATE_DIR to the sibling aosp-harness/harness template"]
fn aosp_harness_rebase() {
    let (s, owner, tree) = fixture();
    let main = bind(&s, &owner);
    let first = dispatch(
        &s,
        &main,
        &["SH:echo worker >> aosp/frameworks/base/hello.txt; git -C aosp/frameworks/base commit -am worker"],
    );
    let old = first["candidate"]["commit"].as_str().unwrap();
    let repo = tree.join("frameworks/base");
    std::fs::write(repo.join("upstream"), "new").unwrap();
    git(&s, &repo, &["add", "upstream"]);
    git(&s, &repo, &["commit", "-m", "upstream"]);
    let r = s.json(&["pair", "rebase", "--main", &main]);
    assert_eq!(r["status"], "rebased", "{r}");
    let new = r["newCandidate"].as_str().unwrap();
    assert_ne!(new, old);
    assert!(!s.h2(&["pair", "merge", "--main", &main, "--candidate", old]).status.success());
    let diff = s.json(&["pair", "diff", "--main", &main]);
    assert!(!diff["patch"].as_str().unwrap().contains("upstream"), "{diff}");
    let landed = s.json(&["pair", "merge", "--main", &main, "--candidate", new]);
    assert_eq!(landed["merged"], true, "{landed}");
    s.json(&["pair", "rollback", "--main", &main]);
    s.json(&["pair", "unbind", "--main", &main]);
    wait_until("release rebased checkout", || !Path::new(first["worktree"].as_str().unwrap()).exists());
    assert!(repo.join("upstream").exists());
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
}
