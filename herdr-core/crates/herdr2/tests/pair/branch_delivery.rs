//! Commit-mode (task-branch) delivery: the default for normal Git Pair dispatches. The worker
//! commits each round on a Core-owned `refs/heads/herdr2/task/<task id>` branch and reports the
//! real HEAD; Core verifies it directly, reviews the chain, integrates fast-forward only and
//! rolls back cumulatively. These tests opt back in explicitly because `tests/pair.rs` pins the
//! shared fixtures to the legacy snapshot flow.
use super::*;

fn commits_repo(dir: &std::path::Path) {
    init_git_repo(dir);
    // The mock environment has a clean HOME without a global Git identity; the fake worker's
    // raw `git commit` needs a repo-local one (worktrees inherit it).
    for (key, value) in [("user.name", "Herdr2 Worker"), ("user.email", "worker@herdr2.local")] {
        let out = std::process::Command::new("git").args(["config", key, value]).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git config {key} failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    // tests/pair.rs pins the legacy snapshot flow for the old suites; commit-mode is the
    // production default, so opting in means removing that pin.
    let out = std::process::Command::new("git")
        .args(["config", "--unset", "herdr2.pairDelivery"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "unsetting pairDelivery failed: {}", String::from_utf8_lossy(&out.stderr));
}

fn git_at(dir: &std::path::Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn make_exec(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Writes a shell script the fake ACP sub-agent runs via `SH:`: applies `edits`, commits
/// everything on the task branch, then prints a `<pair-result>` receipt carrying the real
/// branch HEAD (parsed back out of the reply by Core).
fn write_commit_script(s: &Session, name: &str, edits: &str, check: &str) -> std::path::PathBuf {
    let script = s.root.join(name);
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^]]*\\)\\].*/\\1/p' | head -n1)\n\
             {edits}\n\
             git add -A\n\
             git commit -qm 'task work'\n\
             HEAD=$(git rev-parse HEAD)\n\
             printf '<pair-result>{{\"dispatchId\":\"%s\",\"head\":\"%s\",\"changed\":true,\"repos\":[],\"targets\":[\"work.txt\"],\"workerCheck\":{{\"status\":\"passed\",\"summary\":\"{check}\"}}}}</pair-result>\\n' \"$DID\" \"$HEAD\"\n",
        ),
    )
    .unwrap();
    make_exec(&script);
    script
}

fn setup_binding(s: &Session, repo_dir: &std::path::Path) -> String {
    configure_fake_preset(s);
    commits_repo(repo_dir);
    s.json(&["pair", "config-set", "--agent", "fake", "--model", "sub-fast-v1", "--sandbox", "false"]);
    let main_t = spawn_mock_claude_terminal(s, repo_dir.to_str().unwrap());
    let bound = s.json(&["pair", "bind", "--main", &main_t]);
    assert_eq!(bound["status"], "ready", "{bound}");
    main_t
}

#[test]
fn commit_delivery_end_to_end_merge_and_cumulative_rollback() {
    let s = Session::new();
    let repo_dir = s.root.join("repo");
    let main_t = setup_binding(&s, &repo_dir);

    let base_tree = git_at(&repo_dir, &["rev-parse", "HEAD^{tree}"]);
    // Round 1: delete hello.txt, add work.txt, commit on the task branch, report the HEAD.
    let script = write_commit_script(
        &s,
        "commit1.sh",
        "rm -f hello.txt\nprintf 'round1\\n' > work.txt",
        "grep -q round1 work.txt",
    );
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--title",
        "Branch delivery",
        &format!("SH:{}", script.display()),
    ]);
    assert_eq!(d1["status"], "pending", "{d1}");
    assert!(d1["patchFile"].is_null(), "commit-mode review never uses a patch file: {d1}");
    assert_eq!(d1["receiptState"], "received", "{d1}");
    let task_id = d1["taskId"].as_str().unwrap().to_owned();
    let branch = format!("herdr2/task/{task_id}");
    assert_eq!(d1["candidate"]["branch"].as_str(), Some(branch.as_str()), "{d1}");
    let wt = d1["worktree"].as_str().unwrap().to_owned();
    let cand_sha = d1["candidate"]["commit"].as_str().unwrap().to_owned();
    assert_eq!(git_at(std::path::Path::new(&wt), &["rev-parse", "HEAD"]), cand_sha);
    assert_eq!(
        git_at(std::path::Path::new(&wt), &["symbolic-ref", "--short", "HEAD"]),
        branch,
        "worker commits on the Core-owned task branch"
    );
    let did = d1["dispatchId"].as_str().unwrap().to_owned();

    // A dirty owner (even an unrelated untracked file) blocks the next commit-mode dispatch.
    std::fs::write(repo_dir.join("unrelated.txt"), "local\n").unwrap();
    let (_, blocked) = s.err(&["--json", "pair", "dispatch", "--main", &main_t, "SH:true"]);
    assert_eq!(blocked["error"]["kind"], "dirty_owner", "{blocked}");
    assert_eq!(std::fs::read_to_string(repo_dir.join("unrelated.txt")).unwrap(), "local\n");
    std::fs::remove_file(repo_dir.join("unrelated.txt")).unwrap();

    // Explicit fast-forward integration lands the chain on the owner branch.
    let merged = s.json(&["pair", "merge", "--main", &main_t, "--id", &did, "--candidate", &cand_sha]);
    assert_eq!(merged["status"], "merged", "{merged}");
    assert_eq!(merged["landedCommit"].as_str(), Some(cand_sha.as_str()), "{merged}");
    assert_eq!(git_at(&repo_dir, &["rev-parse", "HEAD"]), cand_sha);
    assert!(!repo_dir.join("hello.txt").exists(), "chain deleted hello.txt in the owner");

    // Cumulative rollback restores deletions and removes additions across the whole chain.
    let rb = s.json(&["pair", "rollback", "--main", &main_t, "--id", &did]);
    assert_eq!(rb["mode"], "v2-revert", "{rb}");
    assert!(repo_dir.join("hello.txt").exists(), "rollback must restore the deleted file");
    assert!(!repo_dir.join("work.txt").exists(), "rollback must remove the added file");
    assert_eq!(git_at(&repo_dir, &["status", "--porcelain"]), "", "rollback leaves a clean owner");
    assert_eq!(git_at(&repo_dir, &["rev-parse", "HEAD^{tree}"]), base_tree);
}

#[test]
fn commit_delivery_rework_appends_and_rejects_dirty_or_mismatched_receipts() {
    let s = Session::new();
    let repo_dir = s.root.join("repo");
    let main_t = setup_binding(&s, &repo_dir);

    // Round 1 delivered and returned for rework.
    let s1 = write_commit_script(&s, "c1.sh", "printf 'v1\\n' > work.txt", "v1");
    let d1 = s.json(&["pair", "dispatch", "--main", &main_t, &format!("SH:{}", s1.display())]);
    assert_eq!(d1["status"], "pending", "{d1}");
    let wt = d1["worktree"].as_str().unwrap().to_owned();
    let round1 = d1["candidate"]["commit"].as_str().unwrap().to_owned();
    let rejected = s.json(&["pair", "reject", "--main", &main_t, "--id", d1["dispatchId"].as_str().unwrap()]);
    assert_eq!(rejected["status"], "rejected", "{rejected}");

    // The task mode is PERSISTED: flipping the repository config to snapshots mid-rework must
    // not change the task's task-branch semantics.
    std::process::Command::new("git")
        .args(["config", "herdr2.pairDelivery", "snapshots"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();

    // A worker that AMENDS the delivered commit is rejected — and stays rejected on the NEXT
    // round too: the tamper baseline is the task's last DELIVERED tip, across failed rounds.
    let amend = s.root.join("amend.sh");
    std::fs::write(
        &amend,
        "#!/bin/sh\n\
         set -eu\n\
         DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^]]*\\)\\].*/\\1/p' | head -n1)\n\
         git commit --amend -qm 'amended history'\n\
         printf '<pair-result>{{\"dispatchId\":\"%s\",\"head\":\"%s\",\"changed\":true,\"workerCheck\":{{\"status\":\"passed\",\"summary\":\"amend\"}}}}</pair-result>\\n' \"$DID\" \"$(git rev-parse HEAD)\"\n",
    )
    .unwrap();
    make_exec(&amend);
    for _ in 0..2 {
        let (_, err) = s.err(&["--json", "pair", "dispatch", "--main", &main_t, &format!("SH:{}", amend.display())]);
        assert!(err["error"]["message"].as_str().is_some_and(|m| m.contains("history was rewritten")), "{err}");
    }

    // Restore the delivered chain and append properly: the rework now succeeds on the same
    // task branch with a cumulative candidate.
    let restore = s.root.join("restore.sh");
    std::fs::write(
        &restore,
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^]]*\\)\\].*/\\1/p' | head -n1)\n\
             git reset --soft {round1}\n\
             printf 'v2\\n' >> work.txt\n\
             git add -A\n\
             git commit -qm 'task work v2'\n\
             printf '<pair-result>{{\"dispatchId\":\"%s\",\"head\":\"%s\",\"changed\":true,\"workerCheck\":{{\"status\":\"passed\",\"summary\":\"v2\"}}}}</pair-result>\\n' \"$DID\" \"$(git rev-parse HEAD)\"\n",
        ),
    )
    .unwrap();
    make_exec(&restore);
    let d2 = s.json(&["pair", "dispatch", "--main", &main_t, &format!("SH:{}", restore.display())]);
    assert_eq!(d2["status"], "pending", "{d2}");
    assert_eq!(d2["candidate"]["branch"], d1["candidate"]["branch"], "rework keeps the task branch");
    let round2 = d2["candidate"]["commit"].as_str().unwrap().to_owned();
    assert_ne!(round1, round2);
    let is_anc = std::process::Command::new("git")
        .args(["merge-base", "--is-ancestor", &round1, &round2])
        .current_dir(&wt)
        .status()
        .unwrap()
        .success();
    assert!(is_anc, "rework must append, not rewrite");
    let did2 = d2["dispatchId"].as_str().unwrap().to_owned();
    let merged = s.json(&["pair", "merge", "--main", &main_t, "--id", &did2, "--candidate", &round2]);
    assert_eq!(merged["status"], "merged", "{merged}");

    // New task after the merge: the flipped snapshots config now applies (a NEW task reads the
    // config) — flip back to the default so the contract-violation checks below run in
    // commit mode.
    std::process::Command::new("git")
        .args(["config", "--unset", "herdr2.pairDelivery"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();

    // A worker that EDITS WITHOUT COMMITTING is rejected with an actionable dirty-delivery
    // error, never auto-committed by Core.
    let (_, dirty) = s.err(&["--json", "pair", "dispatch", "--main", &main_t, "SH:echo uncommitted > stray.txt"]);
    assert!(dirty["error"]["message"].as_str().is_some_and(|m| m.contains("dirty delivery")), "{dirty}");
    let stray = std::path::Path::new(&wt).join("stray.txt");
    assert_eq!(std::fs::read_to_string(&stray).unwrap(), "uncommitted\n");
    std::fs::remove_file(stray).unwrap();

    // A committed delivery whose receipt reports the WRONG head is rejected too.
    let s4 = write_commit_script(&s, "c4.sh", "printf 'x\\n' > work.txt", "x");
    let mut wrong_head = std::fs::read_to_string(&s4).unwrap();
    wrong_head = wrong_head.replace("HEAD=$(git rev-parse HEAD)", "HEAD=$(git rev-parse HEAD~1)");
    std::fs::write(&s4, wrong_head).unwrap();
    let bad = s.json(&["pair", "dispatch", "--main", &main_t, &format!("SH:{}", s4.display())]);
    assert_eq!(bad["status"], "verify_failed", "{bad}");
    assert!(
        bad["summary"].as_str().is_some_and(|m| m.contains("does not match the verified task-branch HEAD")),
        "{bad}"
    );
}

#[test]
fn bind_prepares_a_detached_checkout_and_explore_survives_a_merged_task_branch() {
    let s = Session::new();
    let repo_dir = s.root.join("repo");
    let main_t = setup_binding(&s, &repo_dir);

    // Bind alone never opens task branches.
    let branches = git_at(&repo_dir, &["for-each-ref", "--format=%(refname)", "refs/heads/herdr2/"]);
    assert!(branches.trim().is_empty(), "bind must not create task branches: {branches}");

    let script = write_commit_script(&s, "cx.sh", "printf 'z\\n' > work.txt", "z");
    let d1 = s.json(&["pair", "dispatch", "--main", &main_t, &format!("SH:{}", script.display())]);
    assert_eq!(d1["status"], "pending", "{d1}");
    let merged = s.json(&[
        "pair",
        "merge",
        "--main",
        &main_t,
        "--id",
        d1["dispatchId"].as_str().unwrap(),
        "--candidate",
        d1["candidate"]["commit"].as_str().unwrap(),
    ]);
    assert_eq!(merged["status"], "merged", "{merged}");

    // A read-only worker exploration after the merge must not trip over the attached task
    // branch left in the (concluded) worktree.
    let exp = s.json(&["pair", "explore", "--main", &main_t, "What does hello.txt contain?"]);
    assert!(exp.get("error").is_none(), "explore after merge must succeed: {exp}");
}

#[test]
fn strict_retries_cannot_import_an_undelivered_commit_and_task_switch_keeps_ignored_files() {
    let s = Session::new();
    let repo = s.root.join("repo");
    let main = setup_binding(&s, &repo);
    let outside = write_commit_script(&s, "outside.sh", "echo outside > other.txt", "outside");
    let inside = write_commit_script(&s, "inside.sh", "echo inside > work.txt", "inside");
    for script in [&outside, &inside] {
        let (_, err) = s.err(&[
            "--json",
            "pair",
            "dispatch",
            "--main",
            &main,
            "--strict-files",
            "--files",
            "work.txt",
            &format!("SH:{}", script.display()),
        ]);
        assert!(err["error"]["message"].as_str().is_some_and(|m| m.contains("other.txt")), "{err}");
    }
    let repair = write_commit_script(&s, "repair.sh", "git rm -q other.txt", "scope repaired");
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--strict-files",
        "--files",
        "work.txt",
        &format!("SH:{}", repair.display()),
    ]);
    assert_eq!(d["status"], "pending", "{d}");
    let wt = std::path::Path::new(d["worktree"].as_str().unwrap());
    let branch = d["candidate"]["branch"].as_str().unwrap();
    let tip = d["candidate"]["commit"].as_str().unwrap();
    std::fs::write(repo.join(".git/info/exclude"), "dist/\n").unwrap();
    std::fs::create_dir(wt.join("dist")).unwrap();
    std::fs::write(wt.join("dist/local"), b"keep").unwrap();
    let id = d["dispatchId"].as_str().unwrap();
    let preview = s.json(&["pair", "rollback", "--main", &main, "--id", id, "--dry-run"]);
    let rolled = s.json(&[
        "pair",
        "rollback",
        "--main",
        &main,
        "--id",
        id,
        "--expected-tree",
        preview["expectedTree"].as_str().unwrap(),
    ]);
    assert_eq!(rolled["status"], "rolled_back", "{rolled}");
    let next = s.json(&["pair", "dispatch", "--main", &main, &format!("SH:{}", inside.display())]);
    assert_eq!(next["status"], "pending", "{next}");
    assert_eq!(next["worktree"], d["worktree"]);
    assert_ne!(next["taskId"], d["taskId"]);
    assert_eq!(git_at(wt, &["rev-parse", "HEAD^"]), git_at(&repo, &["rev-parse", "HEAD"]));
    assert_eq!(git_at(&repo, &["rev-parse", branch]), tip);
    assert_eq!(std::fs::read(wt.join("dist/local")).unwrap(), b"keep");
}
