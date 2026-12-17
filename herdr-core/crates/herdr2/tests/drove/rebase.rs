use super::*;

fn coord_cmd(s: &Session, coord: &str, args: &[&str]) -> std::process::Command {
    let mut c = s.cmd();
    c.env("H2_TERMINAL_ID", coord);
    c.args([&["--json"], args].concat());
    c
}

fn coord_json(s: &Session, coord: &str, args: &[&str]) -> Value {
    let out = coord_cmd(s, coord, args).output().unwrap();
    assert!(out.status.success(), "h2 {args:?} failed: {}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("h2 {args:?}: bad json ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn coord_err(s: &Session, coord: &str, args: &[&str]) -> (i32, Value) {
    let out = coord_cmd(s, coord, args).output().unwrap();
    assert!(!out.status.success(), "h2 {args:?} unexpectedly succeeded: {}", String::from_utf8_lossy(&out.stdout));
    let err = serde_json::from_slice(&out.stderr)
        .unwrap_or_else(|e| panic!("h2 {args:?}: bad json error ({e}): {}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap_or(-1), err)
}

fn await_task(s: &Session, run: &str) -> Value {
    let mut last = Value::Null;
    wait_until("awaiting approval", || {
        last = s.json(&["drove", "wait", "--run", run, "--timeout", "15", "--full"]);
        last["tasks"][0]["status"] == "awaiting_approval"
    });
    last["tasks"][0].clone()
}

fn assert_recovery_ref(repo: &std::path::Path, reference: &str) {
    let id = reference.strip_prefix("refs/herdr2/recovery/").unwrap_or_else(|| panic!("{reference}"));
    assert!(id.starts_with("drove_rebase_"), "{reference}");
    assert!(id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'), "{reference}");
    let listed = delivery::git(repo, &["for-each-ref", "--format=%(refname)", "refs/herdr2/recovery/"]);
    assert!(listed.lines().any(|line| line == reference), "{listed}");
}

fn start(s: &Session, coord: &str, repo: &std::path::Path, cmd: &str) -> String {
    let plan = s.root.join(format!("{coord}-plan.json"));
    std::fs::write(
        &plan,
        json!({"tasks":[{"key":"edit","kind":"exec","isolation":"worktree","exec":{"cmd":cmd},
            "spec":{"target":"f.txt","change":"edit","acceptance":"ok"}}]})
        .to_string(),
    )
    .unwrap();
    let started =
        coord_json(s, coord, &["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", plan.to_str().unwrap()]);
    started["run"]["id"].as_str().unwrap().to_string()
}

#[test]
fn stale_merge_reports_preflight_and_rebase_fast_forwards() {
    let s = drove_session();
    wait_web_port(&s);
    configure_fake_coder(&s);
    let coord = "t91";
    let repo = s.root.join("rebase-clean");
    delivery::init(&repo);
    std::fs::write(repo.join("f.txt"), "a\nb\nc\n").unwrap();
    delivery::git(&repo, &["add", "f.txt"]);
    delivery::git(&repo, &["commit", "-m", "base"]);
    let run = start(&s, coord, &repo, "printf 'a\\nB\\nc\\n' > f.txt");
    let task = await_task(&s, &run);
    let old = delivery::candidate(&task).to_string();

    std::fs::write(repo.join("f.txt"), "a\nC\nc\n").unwrap();
    delivery::git(&repo, &["add", "f.txt"]);
    delivery::git(&repo, &["commit", "-m", "main conflicts"]);
    let (_, err) = coord_err(&s, coord, &["drove", "merge", "edit", "--run", &run, "--candidate", &old]);
    assert_eq!(err["error"]["kind"], "manual_required", "{err}");
    let extra: Value = serde_json::from_str(err["error"]["hint"].as_str().unwrap_or("{}")).unwrap();
    let preflight = &extra["preflight"];
    assert!(preflight["aheadCommits"].as_array().is_some_and(|a| !a.is_empty()), "{err}");
    assert!(preflight["overlappingFiles"].is_array(), "{err}");
    assert!(preflight["cleanMergeable"].is_boolean(), "{err}");
    assert!(preflight["conflictFiles"].is_array(), "{err}");

    delivery::git(&repo, &["reset", "--hard", "HEAD~1"]);
    std::fs::write(repo.join("h.txt"), "main\n").unwrap();
    delivery::git(&repo, &["add", "h.txt"]);
    delivery::git(&repo, &["commit", "-m", "main adds h"]);
    let rebased = coord_json(&s, coord, &["drove", "rebase", "edit", "--run", &run, "--candidate", &old]);
    assert_eq!(rebased["status"], "rebased", "{rebased}");
    assert_eq!(rebased["priorEvidence"].as_array().map(|a| a.len()), Some(1), "{rebased}");
    assert_eq!(rebased["priorEvidence"][0]["superseded"], true, "{rebased}");
    assert_eq!(rebased["priorEvidence"][0]["oldCandidate"], old);
    assert_recovery_ref(&repo, rebased["recoveryRef"].as_str().unwrap());
    let new_sha = rebased["newCandidate"].as_str().unwrap().to_string();

    std::fs::write(repo.join("i.txt"), "more\n").unwrap();
    delivery::git(&repo, &["add", "i.txt"]);
    delivery::git(&repo, &["commit", "-m", "main adds i"]);
    let again = coord_json(&s, coord, &["drove", "rebase", "edit", "--run", &run, "--candidate", &new_sha]);
    assert_eq!(again["status"], "rebased", "{again}");
    assert_eq!(again["priorEvidence"].as_array().map(|a| a.len()), Some(2), "{again}");
    assert_eq!(again["priorEvidence"][0]["oldCandidate"], old);
    assert_eq!(again["priorEvidence"][1]["oldCandidate"], new_sha);
    assert_recovery_ref(&repo, again["recoveryRef"].as_str().unwrap());
    let newest = again["newCandidate"].as_str().unwrap().to_string();

    let (_, stale) = coord_err(&s, coord, &["drove", "merge", "edit", "--run", &run, "--candidate", &old]);
    assert_eq!(stale["error"]["kind"], "stale_attempt", "{stale}");
    coord_json(&s, coord, &["drove", "merge", "edit", "--run", &run, "--candidate", &newest]);
    assert_eq!(std::fs::read_to_string(repo.join("f.txt")).unwrap(), "a\nB\nc\n");
    assert_eq!(std::fs::read_to_string(repo.join("h.txt")).unwrap(), "main\n");
    assert_eq!(std::fs::read_to_string(repo.join("i.txt")).unwrap(), "more\n");
}

#[test]
fn rebase_conflict_aborts_or_delegates_to_rework() {
    let s = drove_session();
    wait_web_port(&s);
    configure_fake_coder(&s);
    let coord = "t92";
    let repo = s.root.join("rebase-conflict");
    delivery::init(&repo);
    std::fs::write(repo.join("f.txt"), "a\nb\nc\n").unwrap();
    delivery::git(&repo, &["add", "f.txt"]);
    delivery::git(&repo, &["commit", "-m", "base"]);
    let run = start(&s, coord, &repo, "printf 'a\\nB\\nc\\n' > f.txt");
    let task = await_task(&s, &run);
    let old = delivery::candidate(&task).to_string();
    let wt = task["delivery"]["worktree"].as_str().unwrap().to_string();
    std::fs::write(repo.join("f.txt"), "a\nC\nc\n").unwrap();
    delivery::git(&repo, &["add", "f.txt"]);
    delivery::git(&repo, &["commit", "-m", "main edits b"]);

    let kept = coord_json(&s, coord, &["drove", "rebase", "edit", "--run", &run, "--candidate", &old]);
    assert_eq!(kept["status"], "conflict", "{kept}");
    assert_eq!(kept["delegated"], false, "{kept}");
    assert_eq!(kept["ok"], false, "{kept}");
    assert!(kept["conflictFiles"].as_array().unwrap().iter().any(|f| f == "f.txt"), "{kept}");
    assert_recovery_ref(&repo, kept["recoveryRef"].as_str().unwrap());
    let after = s.json(&["drove", "show", &run, "--full"]);
    let shown = after["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "edit").unwrap();
    assert_eq!(shown["status"], "awaiting_approval", "{shown}");
    assert_eq!(delivery::candidate(shown), old);
    let git_dir = delivery::git(std::path::Path::new(&wt), &["rev-parse", "--absolute-git-dir"]);
    assert!(!std::path::Path::new(&git_dir).join("rebase-merge").exists());

    let delegated =
        coord_json(&s, coord, &["drove", "rebase", "edit", "--run", &run, "--candidate", &old, "--delegate"]);
    assert_eq!(delegated["status"], "conflict", "{delegated}");
    assert_eq!(delegated["delegated"], true, "{delegated}");
    assert_eq!(delegated["ok"], true, "{delegated}");
    assert_recovery_ref(&repo, delegated["recoveryRef"].as_str().unwrap());
    let hint = delegated["hint"].as_str().unwrap();
    assert!(hint.contains("f.txt") && hint.contains("refs/herdr2/recovery/"), "{hint}");
    let git_dir = delivery::git(std::path::Path::new(&wt), &["rev-parse", "--absolute-git-dir"]);
    assert!(
        std::path::Path::new(&git_dir).join("rebase-merge").exists()
            || std::path::Path::new(&git_dir).join("rebase-apply").exists(),
        "{git_dir}"
    );
    let shown = s.json(&["drove", "show", &run, "--full"]);
    let task = shown["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "edit").unwrap();
    assert!(task["delivery"]["candidate"].is_null(), "{task}");
    assert_eq!(task["delivery"]["priorEvidence"][0]["superseded"], true, "{task}");
    assert!(matches!(task["status"].as_str(), Some("ready" | "running" | "pending")), "{task}");
}
