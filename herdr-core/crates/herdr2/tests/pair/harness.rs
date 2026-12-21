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
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    main
}

fn git(s: &Session, dir: &Path, args: &[&str]) {
    let output = s.program("git").current_dir(dir).args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

#[test]
fn workspace_provider_generic_paired_session() {
    for mode in ["paired", "paired-no-route"] {
        let s = Session::new();
        configure_fake_preset(&s);
        let owner = workspace::fixture(&s);
        workspace::trust(&s, &owner);
        std::fs::write(owner.join("mode"), mode).unwrap();
        init_git_repo(&owner);
        let spawned = s.json(&[
            "run",
            "--agent",
            "fake",
            "--cwd",
            owner.to_str().unwrap(),
            "--worktree",
            "always",
            "--worktree-name",
            "generic",
            "--prompt",
            "SH:echo ready",
        ]);
        let info = s.json(&["get", spawned["address"].as_str().unwrap()]);
        let wt = Path::new(info["lineage"]["worktree_path"].as_str().unwrap());
        assert!(!wt.join(".herdr2/workspace-provider").exists());
        assert!(!wt.join(".harness-worktree.json").exists());
        if mode == "paired-no-route" {
            // A file from an untrusted child cannot grant routing to a generic owner.
            std::fs::write(wt.join(".harness-worktree.json"), "{}").unwrap();
            let main = spawn_mock_claude_terminal(&s, wt.to_str().unwrap());
            s.err(&["--json", "pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
            assert!(!std::fs::read_to_string(owner.join("calls")).unwrap().contains("paired.route"));
            continue;
        }
        let main = bind(&s, wt);
        let candidate = dispatch(&s, &main, &["SH:echo generic > note"]);
        let merge = [
            "--json",
            "pair",
            "merge",
            "--main",
            &main,
            "--candidate",
            candidate["candidate"]["commit"].as_str().unwrap(),
        ];
        let hook = owner.join(".herdr2/workspace-provider");
        std::fs::rename(&hook, owner.join("offline")).unwrap();
        s.err(&merge);
        assert!(!owner.join("published").exists());
        std::fs::rename(owner.join("offline"), hook).unwrap();
        assert_eq!(s.json(&merge[1..])["merged"], true);
        assert_eq!(std::fs::read_to_string(owner.join("published")).unwrap(), "generic\n");
        assert!(std::fs::read_to_string(owner.join("calls")).unwrap().contains("paired.route"));
        s.json(&["pair", "unbind", "--main", &main]);
    }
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

#[test]
#[ignore = "use scripts/check-mixed-harness.py with the Buildlink checkout"]
fn mixed_buildlink_loopback() {
    let template = std::env::var("HARNESS_TEMPLATE_DIR").unwrap();
    let mut s = Session::new();
    for key in ["BUILDLINK_CONFIG_HOME", "BUILDLINK_RUNTIME_HOME", "TMUX_TMPDIR", "LD_LIBRARY_PATH"] {
        if let Ok(value) = std::env::var(key) {
            s.env.push((key.into(), value));
        }
    }
    let root = PathBuf::from(std::env::var("PAIR_TEST_REMOTE").unwrap());
    let external = PathBuf::from(std::env::var("PAIR_TEST_EXTERNAL").unwrap());
    let base = root.join("frameworks/base");
    let local = s.root.join("sdk");
    let second = std::env::var_os("PAIR_TEST_SECOND").map(PathBuf::from);
    let mut repos = vec![&base, &external, &local];
    let mut names = vec![("@sdk", "local"), ("@core", "buildlink"), ("frameworks/base", "buildlink")];
    let mut extra = String::new();
    if let Some(dir) = &second {
        repos.push(dir);
        names.push(("@aux", "other"));
        extra = format!("@aux\tAux\t{}\tbuildlink:other\n", dir.display());
    }
    for &repo in &repos {
        assert!(!repo.join(".git").exists() && !repo.join("hello.txt").exists());
        init_git_repo(repo);
        git(&s, repo, &["config", "user.name", "Pair Test"]);
        git(&s, repo, &["config", "user.email", "test@example.invalid"]);
    }
    configure_fake_preset(&s);
    let owner = s.root.join("owner");
    assert!(s.program("cp").arg("-a").arg(template).arg(&owner).status().unwrap().success());
    workspace::trust(&s, &owner);
    std::fs::write(
        owner.join("features/dev-sidebar/repos.tsv"),
        format!("frameworks/base\tbase\n@sdk\tSDK\t-\tlocal\n@core\tCore\t{}\tbuildlink\n{extra}", external.display()),
    )
    .unwrap();
    init_harness_git_repo(&owner);
    let setup = s
        .program(owner.join("bin/harness"))
        .current_dir(&owner)
        .args([
            "setup",
            "--buildlink",
            "--profile",
            "buildlink",
            "--remote-root",
            root.to_str().unwrap(),
            "--repo",
            &format!("sdk={}", local.display()),
            "--create-branches",
        ])
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");
    let main = bind(&s, &owner);
    let cmd = r#"SH:set -e; echo sdk >> ext/sdk/hello.txt; git -C ext/sdk commit -am sdk; root=$(python3 -c 'import json;print(json.load(open(".harness-worktree.json"))["remote_worktree"])'); buildlink --profile buildlink --root "$root" exec --lock write -- 'set -e; for repo in frameworks/base _ext/core; do echo remote >> "$repo/hello.txt"; git -C "$repo" commit -am remote; done'"#;
    let mut command = cmd.to_owned();
    if second.is_some() {
        command.push_str(
            r#"; ./bin/harness build-repo @aux -- bash -c 'set -e; echo remote >> hello.txt; git commit -am remote'"#,
        );
    }
    let delivered = dispatch(&s, &main, &["--verify", "provider:check", &command]);
    assert_eq!(delivered["status"], "pending", "{delivered}");
    let candidate = &delivered["candidate"];
    let modern = candidate["providerRepos"]["@core"]["backend"].is_string();
    assert!(second.is_none() || modern, "{candidate}");
    for &(name, profile) in &names {
        let repo = &candidate["providerRepos"][name];
        if modern {
            let local = profile == "local";
            assert_eq!(repo["location"], if local { "local" } else { "remote" }, "{repo}");
            assert_eq!(repo["backend"], if local { "local" } else { "buildlink" }, "{repo}");
            assert_eq!(repo["profile"].as_str(), (!local).then_some(profile), "{repo}");
        } else {
            assert_eq!(repo["location"], profile, "{repo}");
        }
    }
    let diff = s.json(&["pair", "diff", "--main", &main]);
    for (name, _) in names {
        assert!(diff["patch"].as_str().unwrap().contains(&format!("{name}/hello.txt")), "{diff}");
    }
    let result = s.json(&["pair", "merge", "--main", &main, "--candidate", candidate["commit"].as_str().unwrap()]);
    assert_eq!(result["merged"], true, "{result}");
    for &repo in &repos {
        let edit = if repo == &local { "sdk" } else { "remote" };
        assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), format!("initial\n{edit}\n"));
    }
    s.json(&["pair", "rollback", "--main", &main, "--dry-run"]);
    s.json(&["pair", "rollback", "--main", &main]);
    for &repo in &repos {
        assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
    }
    s.json(&["pair", "unbind", "--main", &main]);
    wait_until_for("release mixed checkout", std::time::Duration::from_secs(60), || {
        !Path::new(delivered["worktree"].as_str().unwrap()).exists()
    });
}

#[test]
#[ignore = "set HARNESS_TEMPLATE_DIR to the sibling aosp-harness/harness template"]
fn aosp_harness_provider_verification_gate() {
    use serde_json::json;
    let (s, owner, tree) = fixture();
    // targets.json must exist before preparing the isolated provider checkout.
    let targets_path = owner.join("features/dev-sidebar/targets.json");
    let targets_json = r#"{"targets":{"services":{"build":"true"}}}"#;
    std::fs::write(&targets_path, targets_json).unwrap();
    git(&s, &owner, &["add", "features/dev-sidebar/targets.json"]);
    git(&s, &owner, &["commit", "-m", "add services target"]);

    let main = bind(&s, &owner);
    // 1. Dispatch with verification requirement but NO build evidence -> blocked (verify_failed).
    let first = rpc_ok(
        &s,
        "pair.dispatch",
        json!({
            "main": main,
            "syncContext": false,
            "task": "SH:echo verified >> aosp/frameworks/base/hello.txt; git -C aosp/frameworks/base commit -am verified",
            "verification": { "target": "services", "required": ["build"] }
        }),
    );
    assert_eq!(first["status"], "verify_failed", "{first}");
    let cand1 = first["candidate"]["commit"].as_str().unwrap();
    let wt = PathBuf::from(first["worktree"].as_str().unwrap());

    // Direct merge must be refused when evidence is missing.
    let blocked_merge =
        rpc_raw(&s, "pair.merge", json!({ "main": main, "dispatchId": first["dispatchId"], "candidate": cand1 }));
    assert!(blocked_merge.get("error").is_some(), "{blocked_merge}");
    assert_eq!(std::fs::read_to_string(tree.join("frameworks/base/hello.txt")).unwrap(), "initial\n");

    // 2. Run real `./bin/harness worktree build --target services` inside the retained checkout.
    let build = s
        .program(wt.join("bin/harness"))
        .current_dir(&wt)
        .args(["worktree", "build", "--target", "services"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");

    // Re-dispatch without passing `verification` again to verify rework inheritance.
    s.json(&["pair", "reject", "--main", &main]);
    let second = rpc_ok(
        &s,
        "pair.dispatch",
        json!({
            "main": main,
            "syncContext": false,
            "task": "SH:true"
        }),
    );
    assert_eq!(second["status"], "pending", "{second}");
    let cand2 = second["candidate"]["commit"].as_str().unwrap();
    let status = s.json(&["pair", "status", "--main", &main]);
    let rec = status["binding"]["history"].as_array().unwrap().last().unwrap();
    assert_eq!(rec["verification"]["target"], "services", "{rec}");
    assert_eq!(rec["verificationResult"]["ok"], true, "{rec}");
    assert_eq!(rec["verificationResult"]["kind"], "provider_verified", "{rec}");
    assert_eq!(rec["verificationResult"]["evidence"]["fresh"], true, "{rec}");
    assert_eq!(rec["verificationResult"]["evidence"]["sourceRestored"], true, "{rec}");
    assert_eq!(rec["verificationResult"]["evidence"]["checks"]["build"], "PASS", "{rec}");

    // 3. Stale evidence right before merge (targets.json configHash changed) must block merge.
    std::fs::write(&targets_path, r#"{"targets":{"services":{"build":"true && true"}}}"#).unwrap();
    let stale_merge =
        rpc_raw(&s, "pair.merge", json!({ "main": main, "dispatchId": second["dispatchId"], "candidate": cand2 }));
    assert_eq!(stale_merge["error"]["data"]["kind"], "verification_required", "{stale_merge}");
    assert_eq!(std::fs::read_to_string(tree.join("frameworks/base/hello.txt")).unwrap(), "initial\n");

    // 4. Restore targets.json, rework to clear verify_failed, re-verify at merge and land cleanly.
    std::fs::write(&targets_path, targets_json).unwrap();
    s.json(&["pair", "reject", "--main", &main]);
    let third = rpc_ok(
        &s,
        "pair.dispatch",
        json!({
            "main": main,
            "syncContext": false,
            "task": "SH:true"
        }),
    );
    assert_eq!(third["status"], "pending", "{third}");
    let cand3 = third["candidate"]["commit"].as_str().unwrap();
    let landed =
        rpc_ok(&s, "pair.merge", json!({ "main": main, "dispatchId": third["dispatchId"], "candidate": cand3 }));
    assert_eq!(landed["merged"], true, "{landed}");
    assert_eq!(std::fs::read_to_string(tree.join("frameworks/base/hello.txt")).unwrap(), "initial\nverified\n");

    s.json(&["pair", "unbind", "--main", &main]);
    wait_until_for("release verified checkout", std::time::Duration::from_secs(60), || !wt.exists());
}

#[test]
#[ignore = "set HARNESS_TEMPLATE_DIR to the sibling aosp-harness/harness template"]
fn aosp_harness_takeover_verification_gate() {
    use serde_json::json;
    let (s, owner, tree) = fixture();
    let targets_path = owner.join("features/dev-sidebar/targets.json");
    std::fs::write(&targets_path, r#"{"targets":{"services":{"build":"true"}}}"#).unwrap();
    git(&s, &owner, &["add", "features/dev-sidebar/targets.json"]);
    git(&s, &owner, &["commit", "-m", "add services target"]);

    let main = bind(&s, &owner);
    // 1. Worker commits without running build -> verify_failed.
    let first = rpc_ok(
        &s,
        "pair.dispatch",
        json!({
            "main": main,
            "syncContext": false,
            "task": "SH:echo worker >> aosp/frameworks/base/hello.txt; git -C aosp/frameworks/base commit -am worker",
            "verification": { "target": "services", "required": ["build"] }
        }),
    );
    assert_eq!(first["status"], "verify_failed", "{first}");
    let wt = PathBuf::from(first["worktree"].as_str().unwrap());

    // 2. Main takes over, adds a commit, and calls finish WITHOUT verification evidence -> blocked.
    let taken = rpc_ok(&s, "pair.takeover", json!({ "main": main, "dispatchId": first["dispatchId"] }));
    let task_id = taken["taskId"].as_str().expect("taskId in takeover result");
    let repo = wt.join("aosp/frameworks/base");
    std::fs::write(repo.join("hello.txt"), "initial\nworker\nmain\n").unwrap();
    git(&s, &repo, &["commit", "-am", "main fix"]);

    let blocked = rpc_raw(&s, "pair.finish", json!({ "main": main, "taskId": task_id }));
    assert_eq!(blocked["error"]["data"]["kind"], "verification_required", "{blocked}");
    assert_eq!(std::fs::read_to_string(tree.join("frameworks/base/hello.txt")).unwrap(), "initial\n");

    let status = s.json(&["pair", "status", "--main", &main]);
    assert_eq!(status["binding"]["status"], "ready", "{status}");
    assert!(status["binding"]["takeover"].is_object(), "{status}");
    let last = status["binding"]["history"].as_array().unwrap().last().unwrap();
    assert_eq!(last["status"], "verify_failed", "{last}");
    assert_eq!(last["verification"]["target"], "services", "{last}");
    assert_eq!(last["verificationResult"]["ok"], false, "{last}");

    // 3. Main runs real `./bin/harness worktree build --target services` and retries finish -> lands.
    let build = s
        .program(wt.join("bin/harness"))
        .current_dir(&wt)
        .args(["worktree", "build", "--target", "services"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");

    let landed = rpc_ok(&s, "pair.finish", json!({ "main": main, "taskId": task_id }));
    assert_eq!(landed["merged"], true, "{landed}");
    assert_eq!(std::fs::read_to_string(tree.join("frameworks/base/hello.txt")).unwrap(), "initial\nworker\nmain\n");

    s.json(&["pair", "unbind", "--main", &main]);
    wait_until_for("release takeover checkout", std::time::Duration::from_secs(60), || !wt.exists());
}
