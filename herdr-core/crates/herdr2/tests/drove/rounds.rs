//! Incremental round diff, reviewer round baselines, and explicit coordinator takeover
//! round-file revert (preview/apply, safety rejections, evidence invalidation, ref cleanup).
use super::*;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn coord_cmd(s: &Session, coord: &str, args: &[&str]) -> std::process::Command {
    let mut c = s.cmd();
    if coord.starts_with('t') {
        c.env("H2_TERMINAL_ID", coord);
    } else {
        c.env("H2_AGENT_ID", coord);
    }
    c.args([&["--json"], args].concat());
    c
}

fn coord_json(s: &Session, coord: &str, args: &[&str]) -> Value {
    let out = coord_cmd(s, coord, args).output().unwrap();
    assert!(out.status.success(), "h2 {args:?} failed: {}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("h2 {args:?}: bad json ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn coord_err(s: &Session, coord: &str, args: &[&str]) -> (i32, Value, String) {
    let out = coord_cmd(s, coord, args).output().unwrap();
    assert!(!out.status.success(), "h2 {args:?} unexpectedly succeeded: {}", String::from_utf8_lossy(&out.stdout));
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let err = serde_json::from_slice::<Value>(out.stderr.as_slice())
        .unwrap_or_else(|e| panic!("h2 {args:?}: bad json error ({e}): {stderr}"));
    (out.status.code().unwrap_or(-1), err, stderr)
}

fn show_task(s: &Session, run: &str, tid: &str) -> Value {
    let snap = s.json(&["drove", "show", run]);
    snap["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == tid)
        .cloned()
        .unwrap_or_else(|| panic!("task {tid} missing: {snap}"))
}

fn attempt_of(s: &Session, run: &str, tid: &str, id: &str) -> Value {
    let snap = s.json(&["drove", "show", run]);
    snap["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["taskId"] == tid && a["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("attempt {id} missing: {snap}"))
}

fn git_try(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    (
        out.status.success(),
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)).trim().to_string(),
    )
}

fn round_refs(repo: &Path) -> Vec<String> {
    let (ok, out) = git_try(repo, &["for-each-ref", "--format=%(refname)", "refs/herdr2/rounds/"]);
    if !ok || out.is_empty() {
        return Vec::new();
    }
    out.lines().map(str::to_string).collect()
}

fn recovery_refs(repo: &Path) -> Vec<String> {
    let (ok, out) = git_try(repo, &["for-each-ref", "--format=%(refname)", "refs/herdr2/recovery/"]);
    if !ok || out.is_empty() {
        return Vec::new();
    }
    out.lines().map(str::to_string).collect()
}

fn plan_run(s: &Session, coord: &str, repo: &Path, name: &str, plan: Value) -> String {
    let path = s.root.join(name);
    std::fs::write(&path, plan.to_string()).unwrap();
    let planned =
        coord_json(s, coord, &["drove", "plan", "--file", path.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    planned["run"]["id"].as_str().unwrap().to_string()
}

fn wait_awaiting(s: &Session, run: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let snap = s.json(&["drove", "show", run]);
        if let Some(t) = snap["tasks"].as_array().and_then(|a| a.first())
            && t["status"] == "awaiting_approval"
        {
            return t.clone();
        }
        if Instant::now() >= deadline {
            panic!("task never reached awaiting_approval: {snap}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn round_diff_and_revert_use_attempt_start_and_invalidate_old_candidate() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t91";
    let repo = s.root.join("rounds_revert_repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("keep.txt"), "base-keep\n").unwrap();
    std::fs::write(repo.join("mistake.txt"), "base-mistake\n").unwrap();
    std::fs::write(repo.join("prior.txt"), "base-prior\n").unwrap();
    std::fs::write(repo.join("note.txt"), "base-note\n").unwrap();
    delivery::init(&repo);

    let plan = json!({
        "objective": "round revert",
        "tasks": [{
            "key": "fix",
            "title": "Fix",
            "kind": "exec",
            "isolation": "worktree",
            "strictFiles": true,
            "files": ["keep.txt", "mistake.txt", "prior.txt", "note.txt"],
            "exec": {"cmd": "if [ \"$(cat prior.txt)\" = \"base-prior\" ]; then printf 'keep-r1\\n' > keep.txt; printf 'mistake-r1\\n' > mistake.txt; printf 'prior-r1\\n' > prior.txt; else printf 'keep-r2-wrong\\n' > keep.txt; printf 'mistake-r2-wrong\\n' > mistake.txt; fi"},
            "spec": {
                "target": "keep.txt",
                "change": "multi round change",
                "acceptance": "files present",
                "verify": "test -s keep.txt && test -s prior.txt"
            }
        }]
    });
    let run = plan_run(&s, coord, &repo, "rounds-plan.json", plan);
    let task1 = wait_awaiting(&s, &run);
    let tid = task1["id"].as_str().unwrap().to_string();
    let att1 = task1["delivery"]["attemptId"].as_str().unwrap().to_string();
    let c1 = delivery::candidate(&task1).to_string();
    let worktree = task1["delivery"]["worktree"].as_str().unwrap().to_string();
    let wt = Path::new(&worktree);

    let r1 = coord_json(&s, coord, &["drove", "diff", "fix", "--run", &run, "--attempt", &att1]);
    assert_eq!(r1["mode"], "round", "{r1}");
    assert!(r1["patch"].as_str().unwrap().contains("+prior-r1"), "{r1}");

    let _ = coord_json(&s, coord, &["drove", "reject", &tid, "--candidate", &c1]);
    let mut task2 = Value::Null;
    wait_until_for("round2 awaiting", Duration::from_secs(20), || {
        let t = show_task(&s, &run, &tid);
        if t["status"] == "awaiting_approval" && delivery::candidate(&t) != c1 {
            task2 = t.clone();
            return true;
        }
        false
    });
    let att2 = task2["delivery"]["attemptId"].as_str().unwrap().to_string();
    let c2 = delivery::candidate(&task2).to_string();
    assert_ne!(att1, att2);
    assert_ne!(c1, c2);

    let r2 = coord_json(&s, coord, &["drove", "diff", "fix", "--run", &run, "--attempt", &att2]);
    assert_eq!(r2["mode"], "round", "{r2}");
    let r2p = r2["patch"].as_str().unwrap();
    assert!(r2p.contains("-keep-r1") && r2p.contains("+keep-r2-wrong"), "{r2p}");
    assert!(r2p.contains("-mistake-r1") && r2p.contains("+mistake-r2-wrong"), "{r2p}");
    assert!(!r2p.contains("prior.txt"), "round2 diff must start at round2 start: {r2p}");
    // An explicit older attempt still diffs its own round against its actual end/start.
    let old_round = coord_json(&s, coord, &["drove", "diff", "fix", "--run", &run, "--attempt", &att1]);
    assert_eq!(old_round["mode"], "round", "{old_round}");
    let old_patch = old_round["patch"].as_str().unwrap();
    assert!(old_patch.contains("+prior-r1") && old_patch.contains("+keep-r1"), "{old_patch}");
    assert!(!old_patch.contains("keep-r2"), "{old_patch}");
    let cumulative = coord_json(&s, coord, &["drove", "diff", "fix", "--run", &run]);
    let cp = cumulative["patch"].as_str().unwrap();
    assert!(cp.contains("+prior-r1"), "cumulative keeps earlier rounds: {cp}");
    assert!(cp.contains("+keep-r2-wrong"), "{cp}");

    // Not held yet: revert is rejected before takeover.
    let (_, err, _) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            "tko_none",
            "--attempt",
            &att2,
            "--file",
            "keep.txt",
            "--dry-run",
        ],
    );
    assert_eq!(err["error"]["kind"], "invalid_state", "{err}");

    // Take over the pending round-2 candidate without editing the worktree yet.
    let took = coord_json(&s, coord, &["drove", "takeover", "fix", "--run", &run, "--candidate", &c2]);
    let token = took["takeover"]["token"].as_str().unwrap().to_string();
    let hold_commit = took["takeover"]["roundBaseCommit"].as_str().unwrap().to_string();
    let hold_tree = took["takeover"]["roundBaseTree"].as_str().unwrap().to_string();
    assert!(!token.is_empty());
    let msg = delivery::git(&repo, &["show", "-s", "--format=%B", &hold_commit]);
    assert!(!msg.contains(&token), "round snapshot commit leaked token: {msg}");
    let refs = round_refs(&repo);
    assert!(refs.iter().any(|r| r == &format!("refs/herdr2/rounds/{hold_commit}")), "{refs:?}");
    assert!(refs.iter().all(|r| !r.contains(&token)), "{refs:?}");
    assert_eq!(hold_tree, r2["roundEndTree"].as_str().unwrap(), "takeover snapshot must be round2 final tree");

    std::fs::write(wt.join("keep.txt"), "coordinator-new-edit\n").unwrap();
    std::fs::write(wt.join("note.txt"), "coordinator-note\n").unwrap();
    let (_, err, _) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att2,
            "--file",
            "keep.txt",
            "--dry-run",
        ],
    );
    assert_eq!(err["error"]["kind"], "target_changed", "{err}");
    assert_eq!(std::fs::read_to_string(wt.join("keep.txt")).unwrap(), "coordinator-new-edit\n");

    // Restore the target to the author's final state: preview succeeds without mutating anything.
    std::fs::write(wt.join("keep.txt"), "keep-r2-wrong\n").unwrap();
    let preview = coord_json(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att2,
            "--file",
            "keep.txt",
            "--file",
            "mistake.txt",
            "--dry-run",
        ],
    );
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["dryRun"], true);
    assert_eq!(
        preview["roundBaseCommit"].as_str().unwrap(),
        attempt_of(&s, &run, &tid, &att2)["roundBaseCommit"].as_str().unwrap()
    );
    assert_ne!(
        preview["roundBaseTree"].as_str().unwrap(),
        hold_tree,
        "revert baseline must be the attempt start, not takeover start"
    );
    assert_eq!(preview["affectedPaths"], json!(["keep.txt", "mistake.txt"]), "{preview}");
    let expected = preview["expectedTree"].as_str().unwrap().to_string();
    assert_eq!(expected.len(), 64);
    assert!(!preview.to_string().contains(&token), "preview response must not echo takeover token");
    assert!(recovery_refs(&repo).is_empty(), "preview must be read-only");
    let before_task = show_task(&s, &run, &tid);
    assert_eq!(std::fs::read_to_string(wt.join("keep.txt")).unwrap(), "keep-r2-wrong\n");
    assert_eq!(before_task["executionVersion"], task2["executionVersion"]);

    // Wrong attempt (older round) is rejected; wrong/stale token is rejected.
    let (_, err, _) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att1,
            "--file",
            "keep.txt",
            "--dry-run",
        ],
    );
    assert_eq!(err["error"]["kind"], "stale_attempt", "{err}");
    let (_, err, _) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            "tko_stale",
            "--attempt",
            &att2,
            "--file",
            "keep.txt",
            "--dry-run",
        ],
    );
    assert_eq!(err["error"]["kind"], "stale_attempt", "{err}");

    // Stale workspace fingerprint: editing another file after preview invalidates expectedTree.
    std::fs::write(wt.join("prior.txt"), "prior-r1-dirty\n").unwrap();
    let (_, err, _) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att2,
            "--file",
            "keep.txt",
            "--file",
            "mistake.txt",
            "--expected-tree",
            &expected,
        ],
    );
    assert_eq!(err["error"]["kind"], "stale_workspace", "{err}");
    std::fs::write(wt.join("prior.txt"), "prior-r1\n").unwrap();

    // Apply: restores round2 start (round1 final), not takeover start and not initial base.
    let applied = coord_json(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att2,
            "--file",
            "keep.txt",
            "--file",
            "mistake.txt",
            "--expected-tree",
            &expected,
        ],
    );
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["revertedPaths"], json!(["keep.txt", "mistake.txt"]), "{applied}");
    assert_eq!(std::fs::read_to_string(wt.join("keep.txt")).unwrap(), "keep-r1\n");
    assert_eq!(std::fs::read_to_string(wt.join("mistake.txt")).unwrap(), "mistake-r1\n");
    assert_eq!(std::fs::read_to_string(wt.join("prior.txt")).unwrap(), "prior-r1\n");
    assert_eq!(std::fs::read_to_string(wt.join("note.txt")).unwrap(), "coordinator-note\n");
    let recovery_ref = applied["recoveryRef"].as_str().unwrap().to_string();
    assert!(recovery_ref.starts_with("refs/herdr2/recovery/drove_revert_"), "{applied}");
    assert!(!recovery_ref.contains(&token));
    assert!(!applied.to_string().contains(&token), "apply response must not echo takeover token");
    assert_eq!(delivery::git(&repo, &["show", &format!("{recovery_ref}:keep.txt")]), "keep-r2-wrong");
    assert_eq!(delivery::git(&repo, &["show", &format!("{recovery_ref}:mistake.txt")]), "mistake-r2-wrong");
    assert_eq!(delivery::git(&repo, &["show", &format!("{recovery_ref}:note.txt")]), "coordinator-note");
    // Hidden round refs do not contain the fencing token.
    for r in round_refs(&repo) {
        let oid = r.trim_start_matches("refs/herdr2/rounds/");
        let body = delivery::git(&repo, &["show", "-s", "--format=%B", oid]);
        assert!(!body.contains(&token), "round ref {r} leaked token: {body}");
    }
    // Old candidate ref is dropped and old evidence/result cleared.
    let (old_exists, _) =
        git_try(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/herdr2/candidates/{c2}")]);
    assert!(!old_exists, "old candidate ref must be dropped after revert");
    let after = show_task(&s, &run, &tid);
    assert_eq!(after["status"], "ready", "{after}");
    assert_eq!(after["execPhase"], "rework", "{after}");
    assert!(after["delivery"]["candidate"].is_null(), "{after}");
    assert!(after["result"].is_null(), "{after}");
    assert!(after["reviewState"].is_null(), "{after}");
    assert_eq!(after["executionVersion"].as_u64(), task2["executionVersion"].as_u64().map(|v| v + 1));
    assert_eq!(after["takeover"]["token"], Value::from(token.clone()), "hold survives invalidation");
    let (_, err, _) = coord_err(&s, coord, &["drove", "merge", "fix", "--run", &run, "--candidate", &c2]);
    assert_eq!(err["error"]["kind"], "task_held", "{err}");

    // Re-verification generates a fresh candidate and fresh evidence; old candidate stays rejected.
    let verified = coord_json(
        &s,
        coord,
        &["drove", "verify", "fix", "--run", &run, "--token", &token, "--summary", "fresh candidate after revert"],
    );
    assert_eq!(verified["awaitingApproval"], true, "{verified}");
    let c3 = verified["candidate"].as_str().unwrap().to_string();
    assert!(!c3.is_empty() && c3 != c2, "verify must pin a fresh candidate: {verified}");
    let (_, err, _) = coord_err(&s, coord, &["drove", "merge", "fix", "--run", &run, "--candidate", &c2]);
    assert_eq!(err["error"]["kind"], "stale_attempt", "old candidate must not be accepted: {err}");
    let merged = coord_json(&s, coord, &["drove", "merge", "fix", "--run", &run, "--candidate", &c3]);
    assert_eq!(merged["task"]["status"], "succeeded", "{merged}");
    assert_eq!(std::fs::read_to_string(repo.join("keep.txt")).unwrap(), "keep-r1\n");
    assert_eq!(std::fs::read_to_string(repo.join("mistake.txt")).unwrap(), "mistake-r1\n");
    assert_eq!(std::fs::read_to_string(repo.join("prior.txt")).unwrap(), "prior-r1\n");
    assert_eq!(std::fs::read_to_string(repo.join("note.txt")).unwrap(), "coordinator-note\n");
}

#[test]
fn round_revert_rejects_unsafe_targets_and_paths() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t91";
    let repo = s.root.join("rounds_reject_repo");
    std::fs::create_dir_all(repo.join("real")).unwrap();
    std::fs::write(repo.join("a.txt"), "a-base\n").unwrap();
    std::fs::write(repo.join("unchanged.txt"), "same\n").unwrap();
    std::fs::write(repo.join("attr.txt"), "attr-base\n").unwrap();
    std::fs::write(repo.join("link.txt"), "link-base\n").unwrap();
    std::fs::write(repo.join("real/sub.txt"), "sub-base\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(repo.join(".gitattributes"), "attr.txt text eol=crlf\n").unwrap();
    delivery::init(&repo);

    let plan = json!({
        "objective": "reject unsafe round revert",
        "tasks": [{
            "key": "fix",
            "title": "Fix",
            "kind": "exec",
            "isolation": "worktree",
            "exec": {"cmd": "printf 'a-wrong\\n' > a.txt; printf 'attr-wrong\\n' > attr.txt; printf 'link-wrong\\n' > link.txt; printf 'sub-wrong\\n' > real/sub.txt"},
            "spec": {"target": "a.txt", "change": "edit files", "acceptance": "files", "verify": "test -s a.txt"}
        }]
    });
    let run = plan_run(&s, coord, &repo, "reject-plan.json", plan);
    let task = wait_awaiting(&s, &run);
    let att = task["delivery"]["attemptId"].as_str().unwrap().to_string();
    let c = delivery::candidate(&task).to_string();
    let worktree = task["delivery"]["worktree"].as_str().unwrap().to_string();
    let wt = Path::new(&worktree);

    let took = coord_json(&s, coord, &["drove", "takeover", "fix", "--run", &run, "--candidate", &c]);
    let token = took["takeover"]["token"].as_str().unwrap().to_string();
    let preview = |file: &str| {
        coord_err(
            &s,
            coord,
            &[
                "drove",
                "revert-round",
                "fix",
                "--run",
                &run,
                "--token",
                &token,
                "--attempt",
                &att,
                "--file",
                file,
                "--dry-run",
            ],
        )
        .1
    };

    // Escape / malformed paths.
    for bad in ["../outside.txt", "/etc/passwd", "real/../../x", "a\\b.txt", "a.txt/"] {
        let err = preview(bad);
        assert_eq!(err["error"]["kind"], "invalid_params", "{bad}: {err}");
    }
    // Untracked/new, ignored, sensitive, unchanged, unknown attempt.
    std::fs::write(wt.join("new.txt"), "new\n").unwrap();
    std::fs::write(wt.join("ignored.txt"), "ignored\n").unwrap();
    std::fs::write(wt.join(".env"), "secret\n").unwrap();
    assert_eq!(preview("new.txt")["error"]["kind"], "file_not_in_round_baseline");
    assert_eq!(preview("ignored.txt")["error"]["kind"], "ignored_file");
    assert_eq!(preview(".env")["error"]["kind"], "unsupported_file");
    assert_eq!(preview("unchanged.txt")["error"]["kind"], "no_change_in_round");
    let (_, err, _) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            "att_missing",
            "--file",
            "a.txt",
            "--dry-run",
        ],
    );
    assert_eq!(err["error"]["kind"], "invalid_attempt", "{err}");

    // Git attributes conversion rejected.
    assert_eq!(preview("attr.txt")["error"]["kind"], "unsupported_git_attributes");
    // Staged index change blocks any revert.
    delivery::git(wt, &["add", "a.txt"]);
    assert_eq!(preview("a.txt")["error"]["kind"], "staged_changes");
    delivery::git(wt, &["reset", "-q", "--", "a.txt"]);

    // Symlink target rejected, then restored.
    std::fs::remove_file(wt.join("link.txt")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", wt.join("link.txt")).unwrap();
    assert_eq!(preview("link.txt")["error"]["kind"], "unsupported_file");
    std::fs::remove_file(wt.join("link.txt")).unwrap();
    std::fs::write(wt.join("link.txt"), "link-wrong\n").unwrap();

    // Hard-linked target rejected.
    std::fs::hard_link(wt.join("a.txt"), wt.join("alias.txt")).unwrap();
    assert_eq!(preview("a.txt")["error"]["kind"], "unsupported_file");
    std::fs::remove_file(wt.join("alias.txt")).unwrap();

    // Symlinked parent directory rejected (inspected as unsafe workspace or unsupported file).
    let outside = s.root.join("outside_real");
    std::fs::rename(wt.join("real"), &outside).unwrap();
    std::os::unix::fs::symlink(&outside, wt.join("real")).unwrap();
    let err = preview("real/sub.txt");
    assert!(
        matches!(err["error"]["kind"].as_str(), Some("unsafe_workspace" | "unsupported_file")),
        "symlink parent must be rejected: {err}"
    );
    std::fs::remove_file(wt.join("real")).unwrap();
    std::fs::rename(&outside, wt.join("real")).unwrap();

    // Stale fingerprint token from a preview before an unrelated edit.
    let p = coord_json(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att,
            "--file",
            "a.txt",
            "--dry-run",
        ],
    );
    let expected = p["expectedTree"].as_str().unwrap().to_string();
    std::fs::write(wt.join("real/sub.txt"), "coordinator-unrelated\n").unwrap();
    let (_, err, _) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att,
            "--file",
            "a.txt",
            "--expected-tree",
            &expected,
        ],
    );
    assert_eq!(err["error"]["kind"], "stale_workspace", "{err}");
    assert!(recovery_refs(&repo).is_empty());
    std::fs::write(wt.join("real/sub.txt"), "sub-wrong\n").unwrap();
}

#[test]
fn round_revert_midwrite_failure_invalidates_old_evidence_and_returns_recovery_ref() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t91";
    let repo = s.root.join("rounds_writefail_repo");
    std::fs::create_dir_all(repo.join("z")).unwrap();
    std::fs::write(repo.join("a.txt"), "a-base\n").unwrap();
    std::fs::write(repo.join("z/sub.txt"), "sub-base\n").unwrap();
    delivery::init(&repo);

    let plan = json!({
        "objective": "midwrite fail",
        "tasks": [{
            "key": "fix",
            "title": "Fix",
            "kind": "exec",
            "isolation": "worktree",
            "exec": {"cmd": "printf 'a-wrong\\n' > a.txt; printf 'sub-wrong\\n' > z/sub.txt"},
            "spec": {"target": "a.txt", "change": "edit", "acceptance": "ok", "verify": "test -s a.txt && test -s z/sub.txt"}
        }]
    });
    let run = plan_run(&s, coord, &repo, "writefail-plan.json", plan);
    let task = wait_awaiting(&s, &run);
    let tid = task["id"].as_str().unwrap().to_string();
    let att = task["delivery"]["attemptId"].as_str().unwrap().to_string();
    let c = delivery::candidate(&task).to_string();
    let worktree = task["delivery"]["worktree"].as_str().unwrap().to_string();
    let wt = Path::new(&worktree);
    let took = coord_json(&s, coord, &["drove", "takeover", "fix", "--run", &run, "--candidate", &c]);
    let token = took["takeover"]["token"].as_str().unwrap().to_string();
    let expected = coord_json(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att,
            "--file",
            "a.txt",
            "--file",
            "z/sub.txt",
            "--dry-run",
        ],
    )["expectedTree"]
        .as_str()
        .unwrap()
        .to_string();

    // Second target (`z/sub.txt`) parent directory becomes non-writable after validation:
    // a.txt is written first, then creating the temp file under z/ fails.
    std::fs::set_permissions(wt.join("z"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let (_, err, stderr) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att,
            "--file",
            "a.txt",
            "--file",
            "z/sub.txt",
            "--expected-tree",
            &expected,
        ],
    );
    std::fs::set_permissions(wt.join("z"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(err["error"]["kind"], "revert_write_failed", "{err} {stderr}");
    let message = err["error"]["message"].as_str().unwrap_or("");
    assert!(message.contains("Old candidate/evidence were invalidated"), "{message}");
    let marker = "Recovery snapshot: ";
    let recovery_ref = message.split_once(marker).map(|(_, r)| r.trim().to_string()).unwrap_or_default();
    assert!(recovery_ref.starts_with("refs/herdr2/recovery/drove_revert_"), "{message}");
    assert_eq!(delivery::git(&repo, &["show", &format!("{recovery_ref}:a.txt")]), "a-wrong");
    assert_eq!(delivery::git(&repo, &["show", &format!("{recovery_ref}:z/sub.txt")]), "sub-wrong");
    // Old candidate/evidence are already invalidated despite the partial write.
    let (old_exists, _) = git_try(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/herdr2/candidates/{c}")]);
    assert!(!old_exists, "old candidate ref must already be dropped");
    let after = show_task(&s, &run, &tid);
    assert_eq!(after["status"], "ready", "{after}");
    assert_eq!(after["execPhase"], "rework", "{after}");
    assert!(after["delivery"]["candidate"].is_null(), "{after}");
    assert!(after["result"].is_null(), "{after}");
    assert_eq!(after["executionVersion"].as_u64(), task["executionVersion"].as_u64().map(|v| v + 1));
    let (_, err, _) = coord_err(&s, coord, &["drove", "merge", "fix", "--run", &run, "--candidate", &c]);
    assert_eq!(err["error"]["kind"], "task_held", "{err}");

    // Coordinator can finish recovery manually and verify a fresh candidate (old candidate rejected).
    std::fs::write(wt.join("z/sub.txt"), "sub-wrong\n").unwrap();
    std::fs::write(wt.join("a.txt"), "a-wrong\n").unwrap();
    let verified = coord_json(
        &s,
        coord,
        &["drove", "verify", "fix", "--run", &run, "--token", &token, "--summary", "recovered after write failure"],
    );
    assert_eq!(verified["awaitingApproval"], true, "{verified}");
    let fresh = verified["candidate"].as_str().unwrap().to_string();
    assert_ne!(fresh, c);
    let (_, err, _) = coord_err(&s, coord, &["drove", "merge", "fix", "--run", &run, "--candidate", &c]);
    assert_eq!(err["error"]["kind"], "stale_attempt", "{err}");
}

#[test]
fn round_diff_old_data_falls_back_and_round_refs_follow_run_lifecycle() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t91";
    let repo = s.root.join("rounds_lifecycle_repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("keep.txt"), "base\n").unwrap();
    std::fs::write(repo.join("other.txt"), "other\n").unwrap();
    std::fs::write(repo.join("third.txt"), "third\n").unwrap();
    delivery::init(&repo);
    let plan = |key: &str, file: &str, cmd: &str| {
        json!({
            "objective": "lifecycle",
            "tasks": [{
                "key": key,
                "title": key,
                "kind": "exec",
                "isolation": "worktree",
                "exec": {"cmd": cmd},
                "spec": {"target": file, "change": "edit", "acceptance": "ok", "verify": format!("test -s {file}")}
            }]
        })
    };

    // Old data: remove persisted round baselines from run1 before server restart.
    let run1 =
        plan_run(&s, coord, &repo, "lifecycle-plan1.json", plan("old", "keep.txt", "printf 'changed\\n' > keep.txt"));
    let t1 = wait_awaiting(&s, &run1);
    let tid1 = t1["id"].as_str().unwrap().to_string();
    let att1 = t1["delivery"]["attemptId"].as_str().unwrap().to_string();
    let c1 = delivery::candidate(&t1).to_string();
    assert!(s.h2(&["server", "stop"]).status.success());
    let state_path = s.root.join("state/herdr2/test/drove/state.json");
    let mut state: Value = serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
    {
        let att = state["attempts"][&att1].as_object_mut().unwrap();
        att.remove("roundBaseTree");
        att.remove("roundBaseCommit");
    }
    std::fs::write(&state_path, state.to_string()).unwrap();

    let r = coord_json(&s, coord, &["drove", "diff", "old", "--run", &run1, "--attempt", &att1]);
    assert_eq!(r["mode"], "cumulative", "{r}");
    assert_eq!(r["roundDiff"], false, "{r}");
    assert!(r["reason"].as_str().unwrap_or("").contains("round baseline"), "{r}");
    assert!(r["patch"].as_str().unwrap_or("").contains("+changed"), "{r}");

    // Legacy hold without round baseline rejects revert explicitly.
    let took = coord_json(&s, coord, &["drove", "takeover", "old", "--run", &run1, "--candidate", &c1]);
    let token = took["takeover"]["token"].as_str().unwrap().to_string();
    assert!(s.h2(&["server", "stop"]).status.success());
    let mut state: Value = serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
    let hold = state["tasks"][&tid1]["takeover"].as_object_mut().unwrap();
    hold.remove("roundBaseTree");
    hold.remove("roundBaseCommit");
    std::fs::write(&state_path, state.to_string()).unwrap();
    let (_, err, _) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "old",
            "--run",
            &run1,
            "--token",
            &token,
            "--attempt",
            &att1,
            "--file",
            "keep.txt",
            "--dry-run",
        ],
    );
    assert_eq!(err["error"]["kind"], "round_baseline_unavailable", "{err}");
    let _ = coord_json(&s, coord, &["drove", "takeover", "old", "--run", &run1, "--release", "--token", &token]);
    let merged1 = coord_json(&s, coord, &["drove", "merge", "old", "--run", &run1, "--candidate", &c1]);
    assert_eq!(merged1["task"]["status"], "succeeded", "{merged1}");

    // Cleanup: deleting run2 drops only run2's round refs; run3 keeps its own until deleted.
    let existing_refs = round_refs(&repo);
    let run2 = plan_run(
        &s,
        coord,
        &repo,
        "lifecycle-plan2.json",
        plan("second", "other.txt", "printf 'other-changed\\n' > other.txt"),
    );
    let t2 = wait_awaiting(&s, &run2);
    let c2 = delivery::candidate(&t2).to_string();
    let refs_run2: Vec<String> = round_refs(&repo).into_iter().filter(|r| !existing_refs.contains(r)).collect();
    assert_eq!(refs_run2.len(), 1, "{refs_run2:?}");
    let before_run3 = round_refs(&repo);
    let run3 = plan_run(
        &s,
        coord,
        &repo,
        "lifecycle-plan3.json",
        plan("third", "third.txt", "printf 'third-changed\\n' > third.txt"),
    );
    let t3 = wait_awaiting(&s, &run3);
    let c3 = delivery::candidate(&t3).to_string();
    let refs_run3: Vec<String> = round_refs(&repo).into_iter().filter(|r| !before_run3.contains(r)).collect();
    assert_eq!(refs_run3.len(), 1, "{refs_run3:?}");

    let (port, _) = wait_web_port(&s);
    let web_tok = read_web_token(port);
    let _ = coord_json(&s, coord, &["drove", "merge", "second", "--run", &run2, "--candidate", &c2]);
    let trash2 = http_req(port, "POST", &format!("/api/runs/{run2}/trash"), &[("x-drove-token", &web_tok)], None);
    assert_eq!(trash2.status, 200, "{}", trash2.body);
    let del2 = http_req(
        port,
        "DELETE",
        &format!("/api/runs/{run2}"),
        &[("x-drove-token", &web_tok), ("x-drove-confirm", &run2)],
        None,
    );
    assert_eq!(del2.status, 200, "{}", del2.body);
    let remaining = round_refs(&repo);
    for r in &refs_run2 {
        assert!(!remaining.contains(r), "deleted run ref must be dropped: {r} in {remaining:?}");
    }
    for r in &refs_run3 {
        assert!(remaining.contains(r), "other run ref must survive: {r} in {remaining:?}");
    }

    let _ = coord_json(&s, coord, &["drove", "merge", "third", "--run", &run3, "--candidate", &c3]);
    let trash3 = http_req(port, "POST", &format!("/api/runs/{run3}/trash"), &[("x-drove-token", &web_tok)], None);
    assert_eq!(trash3.status, 200, "{}", trash3.body);
    let del3 = http_req(
        port,
        "DELETE",
        &format!("/api/runs/{run3}"),
        &[("x-drove-token", &web_tok), ("x-drove-confirm", &run3)],
        None,
    );
    assert_eq!(del3.status, 200, "{}", del3.body);
    let remaining = round_refs(&repo);
    for r in &refs_run3 {
        assert!(!remaining.contains(r), "deleted run3 ref must be dropped: {r} in {remaining:?}");
    }
}

#[test]
fn provider_round_diff_falls_back_explicitly_when_truncated() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t91";
    let owner = workspace::fixture(&s);
    workspace::trust(&s, &owner);
    let plan = json!({
        "objective": "provider round diff",
        "tasks": [{
            "key": "edit",
            "title": "Edit",
            "kind": "exec",
            "isolation": "worktree",
            "exec": {"cmd": "printf 'v1\\n' > note"},
            "spec": {"target": "doc/note", "change": "write note", "acceptance": "note exists"}
        }]
    });
    let run = plan_run(&s, coord, &owner, "provider-round.json", plan);
    let task = wait_awaiting(&s, &run);
    let att = task["delivery"]["attemptId"].as_str().unwrap().to_string();
    let round = coord_json(&s, coord, &["drove", "diff", "edit", "--run", &run, "--attempt", &att]);
    assert_eq!(round["mode"], "round", "{round}");
    assert_eq!(round["roundDiff"], true, "{round}");
    assert!(round["patch"].as_str().unwrap().contains("+v1"), "{round}");

    // Provider can no longer compare this round reliably: explicit cumulative fallback.
    std::fs::write(owner.join("mode"), "truncate-from-diff").unwrap();
    let fallback = coord_json(&s, coord, &["drove", "diff", "edit", "--run", &run, "--attempt", &att]);
    assert_eq!(fallback["mode"], "cumulative", "{fallback}");
    assert_eq!(fallback["roundDiff"], false, "{fallback}");
    assert_eq!(fallback["roundAvailable"], false, "{fallback}");
    assert!(fallback["reason"].as_str().unwrap_or("").contains("truncated"), "{fallback}");
    assert!(fallback["patch"].as_str().unwrap_or("").contains("+v1"), "{fallback}");
}

fn configure_round_review_roles(s: &Session, review_plan: &Path) {
    let coder_spec = fake_acp_spec();
    let rev_spec = format!("python3 {} --review-plan {}", fake_acp_path(), review_plan.display());
    let req_file = s.root.join("round-review-roles.json");
    std::fs::write(
        &req_file,
        serde_json::to_vec(&json!({
            "roles": {
                "coder": {
                    "label": "Coder",
                    "access": "writable",
                    "primary": { "agent": coder_spec, "effort": "high" },
                    "fallbacks": []
                },
                "reviewer": {
                    "label": "Reviewer",
                    "access": "readonly",
                    "primary": { "agent": rev_spec, "effort": "high" },
                    "fallbacks": []
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    s.json(&["drove", "settings-set", "--file", req_file.to_str().unwrap(), "--consume"]);
}

fn review_prompts(log_path: &Path) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(log_path) else { return Vec::new() };
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|v| v["prompt"].as_str().map(String::from))
        .collect()
}

#[test]
fn reviewer_prioritizes_round_diff_and_keeps_cumulative_context() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t91";
    let repo = s.root.join("round_review_repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("service.txt"), "base\n").unwrap();
    std::fs::write(repo.join("prior.txt"), "base-prior\n").unwrap();
    delivery::init(&repo);

    let review_plan = s.root.join("round_review_plan.json");
    std::fs::write(
        &review_plan,
        serde_json::to_vec(&json!([
            {
                "verdict": "changes_requested",
                "summary": "Round 1 needs the mistake fixed",
                "findings": [{"severity": "high", "file": "service.txt", "message": "Fix prior mistake marker"}]
            },
            {"verdict": "approved", "summary": "Round 2 delta resolved the finding", "findings": []},
            {"verdict": "approved", "summary": "Rework attempt isolated delta approved", "findings": []}
        ]))
        .unwrap(),
    )
    .unwrap();
    configure_round_review_roles(&s, &review_plan);

    let author_script = s.root.join("round_author.py");
    std::fs::write(
        &author_script,
        r#"import os, subprocess, sys
cwd = os.getcwd()
service = os.path.join(cwd, "service.txt")
prior = os.path.join(cwd, "prior.txt")

def call(*args):
    return subprocess.run(["herdr2", *args], cwd=cwd, capture_output=True, text=True)

def init():
    r = call("drove", "worker", "patch-init")
    assert r.returncode == 0, f"patch-init failed: {r.stdout} {r.stderr}"

def done(summary):
    call("drove", "worker", "patch-export")
    return call("drove", "worker", "done", "--outcome", "done", "--summary", summary)

content = open(service, encoding="utf-8").read() if os.path.exists(service) else ""
if "ATTEMPT1_ROUND2_FIX" in content:
    init()
    with open(service, "a", encoding="utf-8") as fh:
        fh.write("ATTEMPT2_REWORK\n")
    r = done("attempt2 rework")
    if r.returncode != 0:
        print(r.stdout, r.stderr, file=sys.stderr)
        sys.exit(1)
    sys.exit(0)

init()
with open(service, "a", encoding="utf-8") as fh:
    fh.write("ATTEMPT1_ROUND1_MISTAKE\n")
with open(prior, "a", encoding="utf-8") as fh:
    fh.write("PRIOR_R1\n")
r1 = done("attempt1 round1")
assert r1.returncode != 0, f"round1 review should request changes: {r1.stdout} {r1.stderr}"
init()
text = open(service, encoding="utf-8").read().replace("ATTEMPT1_ROUND1_MISTAKE", "ATTEMPT1_ROUND2_FIX")
open(service, "w", encoding="utf-8").write(text)
r2 = done("attempt1 round2")
if r2.returncode != 0:
    print(r2.stdout, r2.stderr, file=sys.stderr)
    sys.exit(1)
"#,
    )
    .unwrap();

    let plan = json!({
        "objective": "reviewer round diff",
        "tasks": [{
            "key": "fix",
            "title": "Fix",
            "role": "coder",
            "isolation": "worktree",
            "review": {"maxRounds": 3, "criteria": "SH:true"},
            "spec": {
                "target": "service.txt",
                "change": format!("SH:python3 {}", author_script.display()),
                "acceptance": "review approved",
                "verify": "test -s service.txt"
            }
        }]
    });
    let run = plan_run(&s, coord, &repo, "round-review-plan.json", plan);
    let first = wait_awaiting(&s, &run);
    let tid = first["id"].as_str().unwrap().to_string();
    let att1 = first["delivery"]["attemptId"].as_str().unwrap().to_string();
    let c1 = delivery::candidate(&first).to_string();

    let log = std::path::PathBuf::from(format!("{}.log", review_plan.display()));
    let mut prompts = Vec::new();
    wait_until_for("two review prompts logged", Duration::from_secs(15), || {
        prompts = review_prompts(&log);
        prompts.len() >= 2
    });
    let p1 = &prompts[0];
    assert!(p1.contains("ATTEMPT1_ROUND1_MISTAKE"), "{p1}");
    assert!(p1.contains("PRIOR_R1"), "{p1}");
    let p2 = &prompts[1];
    assert!(p2.contains("-ATTEMPT1_ROUND1_MISTAKE"), "R2 must include the reverted line: {p2}");
    assert!(p2.contains("+ATTEMPT1_ROUND2_FIX"), "{p2}");
    assert!(!p2.contains("PRIOR_R1"), "R2 primary diff must not repeat round1 prior.txt changes: {p2}");
    assert!(p2.contains("Fix prior mistake marker"), "R2 must retain prior finding context: {p2}");
    assert!(p2.contains("Cumulative candidate patch file (since Round 1)"), "{p2}");
    assert!(p2.contains(&format!("review-{att1}-delta-r2.patch")), "{p2}");
    // Cumulative artifact still carries the initial baseline changes; delta artifact is isolated.
    let art_dir = s.root.join("state/herdr2/test/drove/artifacts").join(&run);
    let full_r2 = std::fs::read_to_string(art_dir.join(format!("review-{att1}-r2.patch"))).unwrap();
    let delta_r2 = std::fs::read_to_string(art_dir.join(format!("review-{att1}-delta-r2.patch"))).unwrap();
    assert!(full_r2.contains("PRIOR_R1") && full_r2.contains("ATTEMPT1_ROUND2_FIX"), "{full_r2}");
    assert!(!delta_r2.contains("PRIOR_R1") && delta_r2.contains("ATTEMPT1_ROUND2_FIX"), "{delta_r2}");

    // Reject the approved candidate: the next attempt is a rework round. Its first review
    // must still prioritize the attempt-local round diff and keep cumulative context.
    let _ = coord_json(&s, coord, &["drove", "reject", &tid, "--candidate", &c1]);
    let mut second = Value::Null;
    wait_until_for("rework attempt awaiting approval", Duration::from_secs(25), || {
        let t = show_task(&s, &run, &tid);
        if t["status"] == "awaiting_approval" && delivery::candidate(&t) != c1 {
            second = t.clone();
            return true;
        }
        false
    });
    let att2 = second["delivery"]["attemptId"].as_str().unwrap().to_string();
    let c2 = delivery::candidate(&second).to_string();
    assert_ne!(att1, att2);
    prompts = review_prompts(&log);
    assert_eq!(prompts.len(), 3, "expected attempt2 review prompt: {prompts:?}");
    let p3 = &prompts[2];
    assert!(p3.contains("REWORK ATTEMPT REVIEW"), "{p3}");
    assert!(p3.contains("+ATTEMPT2_REWORK"), "{p3}");
    assert!(!p3.contains("+ATTEMPT1_ROUND2_FIX"), "rework attempt prompt must not inline prior-round additions: {p3}");
    assert!(!p3.contains("PRIOR_R1"), "rework attempt prompt must not inline initial baseline changes: {p3}");
    assert!(p3.contains("Cumulative candidate patch file (since Round 1)"), "{p3}");
    assert!(p3.contains(&format!("review-{att2}-delta-r1.patch")), "{p3}");
    let full_rework = std::fs::read_to_string(art_dir.join(format!("review-{att2}-r1.patch"))).unwrap();
    let delta_rework = std::fs::read_to_string(art_dir.join(format!("review-{att2}-delta-r1.patch"))).unwrap();
    assert!(
        full_rework.contains("+PRIOR_R1")
            && full_rework.contains("+ATTEMPT1_ROUND2_FIX")
            && full_rework.contains("+ATTEMPT2_REWORK"),
        "{full_rework}"
    );
    assert!(
        !delta_rework.contains("PRIOR_R1")
            && !delta_rework.contains("+ATTEMPT1_ROUND2_FIX")
            && delta_rework.contains("+ATTEMPT2_REWORK"),
        "{delta_rework}"
    );

    let merged = coord_json(&s, coord, &["drove", "merge", "fix", "--run", &run, "--candidate", &c2]);
    assert_eq!(merged["task"]["status"], "succeeded", "{merged}");
    let text = std::fs::read_to_string(repo.join("service.txt")).unwrap();
    assert!(text.contains("ATTEMPT1_ROUND2_FIX") && text.contains("ATTEMPT2_REWORK"), "{text}");
}

#[test]
fn round_revert_preserves_existing_permissions_and_rejects_exec_drift() {
    use std::os::unix::fs::PermissionsExt;
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t91";
    let repo = s.root.join("rounds_mode_repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("private.txt"), "private-base\n").unwrap();
    std::fs::write(repo.join("exec.txt"), "exec-base\n").unwrap();
    std::fs::set_permissions(repo.join("exec.txt"), std::fs::Permissions::from_mode(0o755)).unwrap();
    delivery::init(&repo);
    let plan = json!({
        "objective": "mode guards",
        "tasks": [{
            "key": "fix",
            "title": "Fix",
            "kind": "exec",
            "isolation": "worktree",
            "exec": {"cmd": "printf 'private-wrong\\n' > private.txt; printf 'exec-wrong\\n' > exec.txt"},
            "spec": {"target": "private.txt", "change": "edit", "acceptance": "ok", "verify": "test -s private.txt && test -s exec.txt"}
        }]
    });
    let run = plan_run(&s, coord, &repo, "mode-plan.json", plan);
    let task = wait_awaiting(&s, &run);
    let att = task["delivery"]["attemptId"].as_str().unwrap().to_string();
    let c = delivery::candidate(&task).to_string();
    let worktree = task["delivery"]["worktree"].as_str().unwrap().to_string();
    let wt = Path::new(&worktree);
    let took = coord_json(&s, coord, &["drove", "takeover", "fix", "--run", &run, "--candidate", &c]);
    let token = took["takeover"]["token"].as_str().unwrap().to_string();

    // Post-takeover executable-bit drift on a target is rejected (tree mode is 100755).
    std::fs::set_permissions(wt.join("exec.txt"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let (_, err, _) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att,
            "--file",
            "exec.txt",
            "--dry-run",
        ],
    );
    assert_eq!(err["error"]["kind"], "target_changed", "{err}");
    assert!(err["error"]["message"].as_str().unwrap_or("").contains("executable bit"), "{err}");
    std::fs::set_permissions(wt.join("exec.txt"), std::fs::Permissions::from_mode(0o755)).unwrap();

    // Existing 0600 and private-executable 0700 permissions survive without widening.
    std::fs::set_permissions(wt.join("private.txt"), std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::set_permissions(wt.join("exec.txt"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let preview = coord_json(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att,
            "--file",
            "private.txt",
            "--file",
            "exec.txt",
            "--dry-run",
        ],
    );
    let expected = preview["expectedTree"].as_str().unwrap().to_string();
    let applied = coord_json(
        &s,
        coord,
        &[
            "drove",
            "revert-round",
            "fix",
            "--run",
            &run,
            "--token",
            &token,
            "--attempt",
            &att,
            "--file",
            "private.txt",
            "--file",
            "exec.txt",
            "--expected-tree",
            &expected,
        ],
    );
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(std::fs::read_to_string(wt.join("private.txt")).unwrap(), "private-base\n");
    assert_eq!(std::fs::read_to_string(wt.join("exec.txt")).unwrap(), "exec-base\n");
    let mode = std::fs::metadata(wt.join("private.txt")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "existing read/write permissions must not be widened, got {mode:o}");
    let exec_mode = std::fs::metadata(wt.join("exec.txt")).unwrap().permissions().mode() & 0o777;
    assert_eq!(exec_mode, 0o700, "existing 0700 executable mode must stay 0700, got {exec_mode:o}");
}
