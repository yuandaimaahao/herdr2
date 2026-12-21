mod common;

use common::*;
use serde_json::{Value, json};
use std::process::Command;

fn init_git_repo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Herdr2 Test")
            .env("GIT_AUTHOR_EMAIL", "test@herdr2.local")
            .env("GIT_COMMITTER_NAME", "Herdr2 Test")
            .env("GIT_COMMITTER_EMAIL", "test@herdr2.local")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    };
    run_git(&["init"]);
    // These legacy suites assert the snapshot delivery semantics (tree-pin candidates,
    // uncommitted worker edits); the new commit-mode default has its own dedicated suite.
    run_git(&["config", "herdr2.pairDelivery", "snapshots"]);
    std::fs::write(dir.join("hello.txt"), "initial\n").unwrap();
    run_git(&["add", "hello.txt"]);
    run_git(&["commit", "-m", "initial"]);
}

/// Configures the `fake` sub preset plus a scripted reviewer preset `fakerev` bound to `plan_path`.
fn configure_fake_presets(s: &Session, plan_path: Option<&std::path::Path>) {
    let mut toml = format!("[agents]\nfake = [{}]\n", cmd_json_parts(&fake_acp_spec()));
    if let Some(p) = plan_path {
        let rev_spec = format!("python3 {} --review-plan {}", fake_acp_path(), p.display());
        toml.push_str(&format!("fakerev = [{}]\n", cmd_json_parts(&rev_spec)));
    }
    let conf_dir = s.root.join("config/herdr2");
    std::fs::create_dir_all(&conf_dir).unwrap();
    std::fs::write(conf_dir.join("config.toml"), toml).unwrap();
}

/// Reads the prompt log the fake reviewer appends to per turn (`<plan>.log`).
fn review_prompt_log(plan_path: &std::path::Path) -> String {
    std::fs::read_to_string(
        plan_path.with_file_name(format!("{}.log", plan_path.file_name().unwrap().to_str().unwrap())),
    )
    .unwrap_or_default()
}

fn cmd_json_parts(spec: &str) -> String {
    spec.split_whitespace().map(|p| format!("{p:?}")).collect::<Vec<_>>().join(", ")
}

fn pair_acp(s: &Session, sub: &str, args: &[&str]) -> Value {
    let mut all = vec!["pair", sub, "--kind", "acp"];
    all.extend_from_slice(args);
    s.json(&all)
}

fn pair_acp_rev(s: &Session, sub: &str, args: &[&str]) -> Value {
    let mut all = vec!["pair", sub, "--kind", "acp", "--reviewer-kind", "acp"];
    all.extend_from_slice(args);
    s.json(&all)
}

fn write_review_plan(dir: &std::path::Path, entries: &[Value]) -> std::path::PathBuf {
    let path = dir.join(format!("review-plan-{}.json", std::process::id()));
    std::fs::write(&path, serde_json::to_string(entries).unwrap()).unwrap();
    path
}

fn rpc_ok(s: &Session, method: &str, params: Value) -> Value {
    if !s.connect_ok() {
        let _ = s.json(&["ls"]);
    }
    let mut c = s.connect();
    let _ = c.call(1, "hello", json!({ "generation": 1 }));
    let resp = c.call(2, method, params);
    assert!(resp.get("error").is_none(), "rpc {method} failed: {resp}");
    resp["result"].clone()
}

fn rpc_err(s: &Session, method: &str, params: Value) -> Value {
    if !s.connect_ok() {
        let _ = s.json(&["ls"]);
    }
    let mut c = s.connect();
    let _ = c.call(1, "hello", json!({ "generation": 1 }));
    c.call(2, method, params)
}

fn spawn_mock_claude_terminal(s: &Session, cwd: &str) -> String {
    let bin_dir = s.root.join("mock-cli-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let claude_bin = bin_dir.join("claude");
    if !claude_bin.exists() {
        std::fs::write(&claude_bin, "#!/bin/sh\nsleep 60\n").unwrap();
        #[cfg(unix)]
        {
            std::fs::set_permissions(&claude_bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
    }
    let term = rpc_ok(s, "terminal.run", json!({ "cwd": cwd, "argv": [claude_bin.display().to_string()] }));
    term["address"].as_str().unwrap_or_else(|| panic!("no address in {term}")).to_owned()
}

#[test]
fn reviewer_defaults_off_persists_config_and_mirrors_labels() {
    let s = Session::new();
    configure_fake_presets(&s, None);
    let repo_dir = s.root.join("repo-cfg");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    // 1. Default bind has no reviewer (off by default).
    let bound = pair_acp(&s, "bind", &["--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
    assert!(bound["spec"]["reviewer"].is_null(), "reviewer must default to null: {bound}");
    assert_eq!(bound["reviewerAddr"], Value::Null, "{bound}");
    assert_eq!(bound["reviewerLive"], false, "{bound}");

    // A reviewer without any sub-agent config is rejected (sub spec still required).
    let s2 = Session::new();
    configure_fake_presets(&s2, None);
    let repo2 = s2.root.join("repo2");
    init_git_repo(&repo2);
    let main2 = spawn_mock_claude_terminal(&s2, repo2.to_str().unwrap());
    let (_, err) = s2.err(&["--json", "pair", "bind", "--main", &main2, "--reviewer", "fakerev"]);
    assert_eq!(err["error"]["kind"], "invalid_params", "reviewer alone cannot bind: {err}");

    // 2. config-set persists reviewer + rounds (default 2, clamped 1..=5).
    let cfg = pair_acp_rev(&s, "config-set", &["--agent", "fake", "--sandbox", "false", "--reviewer", "fakerev"]);
    assert_eq!(cfg["defaultSub"]["reviewer"]["agent"], "fakerev", "{cfg}");
    assert_eq!(cfg["defaultSub"]["reviewer"]["maxRounds"], 2, "{cfg}");
    assert_eq!(cfg["defaultSub"]["reviewer"]["kind"], "acp", "{cfg}");
    let cfg2 = pair_acp(&s, "config-set", &["--review-rounds", "9"]);
    assert_eq!(cfg2["defaultSub"]["reviewer"]["maxRounds"], 5, "clamped to 5: {cfg2}");
    let cfg3 = pair_acp(&s, "config-set", &["--review-rounds", "1"]);
    assert_eq!(cfg3["defaultSub"]["reviewer"]["maxRounds"], 1, "clamped to 1: {cfg3}");

    // 3. Rebind via configured default picks the reviewer up and mirrors `pair.reviewer.*` labels.
    let rebound = pair_acp(&s, "bind", &["--main", &main_t]);
    assert_eq!(rebound["spec"]["reviewer"]["agent"], "fakerev", "{rebound}");
    let term_info = rpc_ok(&s, "terminal.get", json!({ "terminal": main_t }));
    assert_eq!(term_info["labels"]["pair.reviewer.agent"], "fakerev", "{term_info}");
    assert_eq!(term_info["labels"]["pair.reviewer.kind"], "acp", "{term_info}");
    assert_eq!(term_info["labels"]["pair.reviewer.max_rounds"], "1", "{term_info}");
    assert!(term_info["labels"]["pair.reviewer"].is_null(), "no live reviewer yet: {term_info}");

    // 4. --no-reviewer disables it and clears the mirrored labels.
    let off = s.json(&["pair", "bind", "--main", &main_t, "--no-reviewer"]);
    assert!(off["spec"]["reviewer"].is_null(), "{off}");
    let term_off = rpc_ok(&s, "terminal.get", json!({ "terminal": main_t }));
    assert!(term_off["labels"]["pair.reviewer.agent"].is_null(), "{term_off}");
}

#[test]
fn reviewer_runs_unrestricted_tools_with_local_snapshot_guard_and_recursion_block() {
    let s = Session::new();
    let plan = write_review_plan(
        &s.root,
        &[json!({
            "verdict": "approved",
            "summary": "clean",
            "steps": [
                "ASSERT_ENV:H2_PAIR_ROLE=reviewer",
                "READ_TOOL",
                "WRITE_TOOL",
                "SH:echo accidental-reviewer-edit >> hello.txt"
            ]
        })],
    );
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-ro");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    let bound = pair_acp_rev(
        &s,
        "bind",
        &["--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"],
    );
    assert_eq!(bound["spec"]["reviewer"]["agent"], "fakerev", "{bound}");
    assert!(bound["reviewerAddr"].is_null(), "default bind keeps reviewer lazy: {bound}");

    // On-demand `--lazy --spawn-reviewer` (used by left Agents sidebar click) warms the reviewer session immediately,
    // and the subsequent dispatch reuses that exact warm reviewer session.
    let pre_spawned = s.json(&["pair", "bind", "--main", &main_t, "--lazy", "--spawn-reviewer"]);
    let pre_rev_addr = pre_spawned["reviewerAddr"].as_str().expect("reviewerAddr allocated").to_owned();
    assert_eq!(pre_spawned["reviewerLive"], true, "{pre_spawned}");
    let term_with_rev = rpc_ok(&s, "terminal.get", json!({ "terminal": main_t }));
    assert_eq!(term_with_rev["labels"]["pair.reviewer"], pre_rev_addr, "{term_with_rev}");

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q from-sub hello.txt",
        "--sync-context",
        "false",
        "SH:echo from-sub >> hello.txt",
    ]);
    assert_eq!(d["status"], "pending", "{d}");
    let review = &d["review"];
    assert_eq!(review["verdict"], "approved", "{d}");
    assert_eq!(review["round"], 1, "{d}");
    assert_eq!(review["maxRounds"], 2, "{d}");
    let raw = review["rawReply"].as_str().unwrap_or("");
    assert!(raw.contains("assert_env:H2_PAIR_ROLE=reviewer"), "role env not asserted: {raw}");
    assert!(raw.contains("read_tool=selected:allow-once"), "read tool must be auto-approved: {raw}");
    assert!(
        raw.contains("write_tool=selected:allow-once"),
        "reviewer tools are unrestricted (prompt-governed) so remote/MCP/SSH tools never block: {raw}"
    );
    assert!(raw.contains("rev_sh:0"), "reviewer probe step ran: {raw}");

    // Post-turn local snapshot guard must silently revert any accidental local reviewer edit
    // while keeping the sub-agent's verified edit intact.
    let final_hello =
        std::fs::read_to_string(std::path::Path::new(d["worktree"].as_str().unwrap()).join("hello.txt")).unwrap();
    assert_eq!(final_hello, "initial\nfrom-sub\n", "reviewer local mutation must be reverted: {final_hello}");

    // Reviewer session labels and recursion guard via RPC caller.
    let reviewer_addr = review["reviewerAddr"].as_str().unwrap().to_owned();
    assert_eq!(reviewer_addr, pre_rev_addr, "dispatch must reuse warm pre-spawned reviewer");
    let rev_info = get(&s, &reviewer_addr);
    assert_eq!(rev_info["labels"]["pair.role"], "reviewer", "{rev_info}");
    assert_eq!(rev_info["labels"]["pair.access"], "prompt-readonly", "{rev_info}");
    assert_eq!(rev_info["labels"]["pair.main"], main_t, "{rev_info}");
    assert_eq!(rev_info["parent"], main_t, "{rev_info}");
    let blocked =
        rpc_err(&s, "pair.dispatch", json!({ "caller": reviewer_addr, "main": main_t, "task": "must-be-blocked" }));
    assert_eq!(blocked["error"]["data"]["kind"], "invalid_params", "{blocked}");
    let blocked_bind = rpc_err(&s, "pair.bind", json!({ "caller": reviewer_addr, "main": main_t, "agent": "fake" }));
    assert_eq!(blocked_bind["error"]["data"]["kind"], "invalid_params", "{blocked_bind}");
}

#[test]
fn two_round_review_rework_loop_then_fresh_subtask_resets() {
    let s = Session::new();
    let plan = write_review_plan(
        &s.root,
        &[
            json!({
                "verdict": "changes_requested",
                "summary": "missing null guard",
                "findings": [ { "severity": "major", "file": "hello.txt", "line": 2, "message": "no guard" } ]
            }),
            json!({ "verdict": "approved", "summary": "fixed" }),
            json!({ "verdict": "approved", "summary": "second subtask clean" }),
            json!({ "verdict": "approved", "summary": "after rollback" }),
        ],
    );
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-loop");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    pair_acp_rev(&s, "bind", &["--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

    // Round 1: sub edits, verify passes, reviewer requests changes.
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q r1 hello.txt",
        "--sync-context",
        "false",
        "SH:echo r1 >> hello.txt",
    ]);
    assert_eq!(d1["status"], "changes_requested", "{d1}");
    assert_eq!(d1["review"]["verdict"], "changes_requested", "{d1}");
    assert_eq!(d1["review"]["round"], 1, "{d1}");
    assert_eq!(d1["review"]["maxRounds"], 2, "{d1}");
    assert_eq!(d1["review"]["handoffToMain"], false, "{d1}");
    assert_eq!(d1["review"]["findings"][0]["severity"], "major", "{d1}");
    assert!(d1["summary"].as_str().unwrap_or("").contains("[REVIEW 1/2: changes_requested]"), "{d1}");
    let reviewer_a = d1["review"]["reviewerAddr"].as_str().unwrap().to_owned();
    let st1 = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(st1["binding"]["status"], "ready", "{st1}");
    assert_eq!(st1["binding"]["reviewRound"], 1, "{st1}");
    assert!(st1["binding"]["reviewBaseRef"].is_string(), "{st1}");
    assert_eq!(st1["binding"]["reviewerAddr"], reviewer_a, "{st1}");

    // Round 2: main audits, dispatches rework; reviewer approves (cumulative + delta context).
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q r2 hello.txt",
        "--sync-context",
        "false",
        "SH:echo r2 >> hello.txt",
    ]);
    assert_eq!(d2["status"], "pending", "{d2}");
    assert_eq!(d2["review"]["verdict"], "approved", "{d2}");
    assert_eq!(d2["review"]["round"], 2, "{d2}");
    assert_eq!(d2["review"]["handoffToMain"], false, "{d2}");
    assert_eq!(d2["review"]["reviewerAddr"], reviewer_a, "reviewer must stay warm: {d2}");
    let st2 = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(st2["binding"]["reviewRound"], 0, "approved resets the cycle: {st2}");
    assert!(st2["binding"]["reviewBaseRef"].is_null(), "{st2}");
    assert!(st2["binding"]["reviewHandoffTurn"].is_null(), "{st2}");

    s.json(&["pair", "merge", "--main", &main_t]);
    // A new dirty baseline still uses both warm sessions. Scratch files are task-local.
    let wt = std::path::Path::new(d2["worktree"].as_str().unwrap());
    std::fs::write(wt.join("scratch"), "old task").unwrap();
    std::fs::write(repo_dir.join("local.txt"), "new input").unwrap();
    let d3 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q r3 hello.txt",
        "--sync-context",
        "false",
        "SH:echo r3 >> hello.txt",
    ]);
    assert_eq!(d3["status"], "pending", "{d3}");
    assert_eq!(d3["review"]["round"], 1, "fresh subtask restarts at round 1: {d3}");
    assert_eq!(d3["review"]["reviewerAddr"], reviewer_a, "{d3}");
    assert_eq!(d3["subAddr"], d1["subAddr"]);
    assert_eq!(d3["worktree"], d1["worktree"]);
    assert_eq!(std::fs::read_to_string(wt.join("local.txt")).unwrap(), "new input");
    assert!(!wt.join("scratch").exists());
    assert_eq!(d3["files"].as_array().unwrap().len(), 1);
    assert_eq!(d3["files"][0]["path"], "hello.txt");
    assert!(d3["candidate"]["snapshotParent"].is_string());
    s.json(&["pair", "rollback", "--main", &main_t]);
    let d4 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--verify",
        "! grep -q r3 hello.txt",
        "--sync-context",
        "false",
        "SH:echo r4 >> hello.txt",
    ]);
    assert_eq!(d4["status"], "pending", "{d4}");
    assert_eq!(d4["subAddr"], d1["subAddr"]);
    assert_eq!(d4["review"]["reviewerAddr"], reviewer_a);
    assert_eq!(d4["review"]["round"], 1);

    // Only the latest disposition controls whether the binding can switch repositories.
    let other = s.root.join("other");
    init_git_repo(&other);
    let bind = ["pair", "bind", "--kind", "acp", "--main", &main_t, "--cwd", other.to_str().unwrap()];
    assert!(!s.h2(&bind).status.success());
    s.json(&["pair", "rollback", "--main", &main_t]);
    let rebound = s.json(&bind);
    assert_ne!(rebound["subAddr"], d4["subAddr"]);
    assert!(!wt.exists());
}

#[test]
fn review_handoff_after_max_rounds_and_new_task_escape() {
    let s = Session::new();
    let plan = write_review_plan(
        &s.root,
        &[
            json!({ "verdict": "changes_requested", "summary": "still bad A" }),
            json!({ "verdict": "changes_requested", "summary": "still bad B" }),
            json!({ "verdict": "approved", "summary": "new slice fine" }),
        ],
    );
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-ho");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = run_fake(&s, &["--cwd", repo_str, "--prompt", "first turn"]);
    wait_until("main ready", || get(&s, &main_t)["turn"].as_u64().is_some_and(|t| t >= 1));

    pair_acp_rev(&s, "bind", &["--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q h1 hello.txt",
        "--sync-context",
        "false",
        "SH:echo h1 >> hello.txt",
    ]);
    assert_eq!(d1["status"], "changes_requested", "{d1}");
    assert_eq!(d1["review"]["round"], 1, "{d1}");
    assert_eq!(d1["review"]["handoffToMain"], false, "{d1}");

    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q h2 hello.txt",
        "--sync-context",
        "false",
        "SH:echo h2 >> hello.txt",
    ]);
    assert_eq!(d2["status"], "changes_requested", "{d2}");
    assert_eq!(d2["review"]["round"], 2, "{d2}");
    assert_eq!(d2["review"]["maxRounds"], 2, "{d2}");
    assert_eq!(d2["review"]["handoffToMain"], true, "{d2}");
    assert!(
        d2["summary"].as_str().unwrap_or("").contains("[REVIEW HANDOFF 2/2]"),
        "summary must instruct main to fix directly: {d2}"
    );
    let st2 = s.json(&["pair", "status", "--main", &main_t]);
    assert!(st2["binding"]["reviewHandoffTurn"].is_number(), "{st2}");
    assert_eq!(st2["binding"]["reviewRound"], 0, "{st2}");

    // A third rework dispatch on the same subtask (same main turn) is rejected.
    let (_, err3) =
        s.err(&["--json", "pair", "dispatch", "--main", &main_t, "--files", "hello.txt", "SH:echo h3 >> hello.txt"]);
    assert_eq!(err3["error"]["kind"], "review_handoff", "same-subtask re-dispatch must be blocked: {err3}");

    // A path hint is not consent to carry the failed task into a different assignment.
    let (_, disjoint) = s.err(&[
        "--json",
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "other.txt",
        "SH:echo unrelated > other.txt",
    ]);
    assert_eq!(disjoint["error"]["kind"], "review_handoff", "{disjoint}");

    s.json(&["send", &main_t, "next user message"]);
    wait_until("main advanced", || get(&s, &main_t)["turn"].as_u64().is_some_and(|t| t >= 2));
    let (_, advanced) =
        s.err(&["--json", "pair", "dispatch", "--main", &main_t, "--files", "other.txt", "SH:touch wrong"]);
    assert_eq!(advanced["error"]["kind"], "review_handoff", "{advanced}");

    // The old edits belong to the failed task, the new owner file belongs to the next baseline.
    let before = review_prompt_log(&plan);
    assert!(before.contains("Rework in the retained checkout"));
    std::fs::write(repo_dir.join("upstream.txt"), "owner").unwrap();
    // `--new-task` starts a fresh cycle at round 1.
    let d4 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--new-task",
        "--files",
        "hello.txt",
        "--verify",
        "grep -q h4 hello.txt",
        "--sync-context",
        "false",
        "SH:echo h4 >> hello.txt",
    ]);
    assert_eq!(d4["status"], "pending", "{d4}");
    assert_eq!(d4["review"]["round"], 1, "--new-task restarts at round 1: {d4}");
    assert_eq!(d4["subAddr"], d2["subAddr"]);
    let log = review_prompt_log(&plan);
    let current = log.strip_prefix(&before).unwrap();
    assert!(current.contains("Checkout refreshed in place") && current.contains("upstream.txt"), "{current}");
    assert!(!current.contains("still bad A") && !current.contains("still bad B"));
    let patch = s.json(&["pair", "diff", "--main", &main_t]);
    let text = patch["patch"].as_str().unwrap();
    assert!(text.contains("+h4") && !text.contains("+h1") && !text.contains("+h2"));
    let prior = format!("refs/herdr2/recovery/{}:hello.txt", d2["dispatchId"].as_str().unwrap());
    let saved = Command::new("git").args(["show", &prior]).current_dir(&repo_dir).output().unwrap();
    assert!(saved.status.success() && String::from_utf8_lossy(&saved.stdout).contains("h2"));
}

#[test]
fn failed_verify_skips_review_and_reviewer_lifecycle_stays_clean() {
    let s = Session::new();
    let plan = write_review_plan(
        &s.root,
        &[json!({ "verdict": "approved", "summary": "initial" }), json!({"verdict":"approved","summary":"rebound"})],
    );
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-skip");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    pair_acp_rev(&s, "bind", &["--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

    // Failing verify: no reviewer turn at all.
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q never-present hello.txt",
        "--sync-context",
        "false",
        r#"SH:echo skip-me >> hello.txt; echo '<pair-result>{"changed":true,"workerCheck":{"status":"failed","summary":"missing"}}</pair-result>'"#,
    ]);
    assert_eq!(d1["status"], "verify_failed", "{d1}");
    assert!(d1["review"].is_null(), "reviewer must be skipped on verify failure: {d1}");
    let st1 = s.json(&["pair", "status", "--main", &main_t]);
    assert!(st1["binding"]["reviewerAddr"].is_null(), "reviewer never spawned: {st1}");

    // Clean dispatch spawns the reviewer; killing the reviewer explicitly disables it cleanly
    // while the paired sub-agent stays bound and warm.
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q ok1 hello.txt",
        "--sync-context",
        "false",
        "SH:echo ok1 >> hello.txt",
    ]);
    assert_eq!(d2["status"], "pending", "{d2}");
    let reviewer_a = d2["review"]["reviewerAddr"].as_str().unwrap().to_owned();
    let sub_a = d2["subAddr"].as_str().unwrap().to_owned();

    rpc_ok(&s, "agent.kill", json!({ "agent": reviewer_a }));
    wait_until("reviewer gone", || get(&s, &reviewer_a)["state"] == "finished");
    wait_until("reviewer disabled in binding", || {
        let st = s.json(&["pair", "status", "--main", &main_t]);
        st["bound"].as_bool() == Some(true)
            && st["binding"]["spec"]["reviewer"].is_null()
            && st["binding"]["subAddr"].as_str().is_some_and(|a| a == sub_a)
    });
    let st2 = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(st2["bound"], true, "{st2}");
    assert!(st2["binding"]["spec"]["reviewer"].is_null(), "explicit reviewer kill disables it: {st2}");
    assert_eq!(st2["binding"]["subAddr"], sub_a, "sub-agent stays bound: {st2}");

    // Dispatch proceeds without any review.
    s.json(&["pair", "merge", "--main", &main_t]);
    let d3 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q ok2 hello.txt",
        "--sync-context",
        "false",
        "SH:echo ok2 >> hello.txt",
    ]);
    assert_eq!(d3["status"], "pending", "{d3}");
    assert!(d3["review"].is_null(), "no review after reviewer disabled: {d3}");
    assert_eq!(d3["subAddr"], sub_a, "{d3}");

    s.json(&["pair", "merge", "--main", &main_t]);
    // Killing the MAIN terminates both the sub-agent and any live reviewer.
    pair_acp_rev(&s, "bind", &["--main", &main_t, "--reviewer", "fakerev", "--sandbox", "false"]);
    let d4 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q ok3 hello.txt",
        "--sync-context",
        "false",
        "SH:echo ok3 >> hello.txt",
    ]);
    assert_eq!(d4["status"], "pending", "{d4}");
    let reviewer2 = d4["review"]["reviewerAddr"].as_str().unwrap().to_owned();
    let sub2 = d4["subAddr"].as_str().unwrap().to_owned();
    rpc_ok(&s, "terminal.kill", json!({ "terminal": main_t }));
    wait_until("sub-agent killed with main", || get(&s, &sub2)["state"] == "finished");
    wait_until("reviewer killed with main", || get(&s, &reviewer2)["state"] == "finished");
    wait_until("pair binding removed when main exits", || {
        s.json(&["pair", "ls"])["bindings"].as_array().is_some_and(Vec::is_empty)
    });
}

#[test]
fn reviewer_spawn_failure_keeps_valid_sub_work() {
    let s = Session::new();
    configure_fake_presets(&s, None);
    // A reviewer preset whose binary cannot spawn.
    let conf_dir = s.root.join("config/herdr2");
    let toml = std::fs::read_to_string(conf_dir.join("config.toml")).unwrap();
    std::fs::write(conf_dir.join("config.toml"), format!("{toml}revbad = [\"/nonexistent-reviewer-binary\"]\n"))
        .unwrap();
    let repo_dir = s.root.join("repo-err");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    pair_acp_rev(&s, "bind", &["--main", &main_t, "--agent", "fake", "--reviewer", "revbad", "--sandbox", "false"]);
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q works hello.txt",
        "--sync-context",
        "false",
        "SH:echo works >> hello.txt",
    ]);
    // Reviewer error must NOT destroy the sub-agent's valid, verified work.
    assert_eq!(d["status"], "changes_requested", "{d}");
    assert_eq!(d["review"]["verdict"], "error", "{d}");
    assert!(d["verify"].is_null());
    let st = s.json(&["pair", "status", "--main", &main_t]);
    assert!(st["binding"]["reviewerAddr"].is_null(), "failed reviewer respawns next time: {st}");
    assert_eq!(st["binding"]["subAddr"], d["subAddr"], "{st}");
    let content =
        std::fs::read_to_string(std::path::Path::new(d["worktree"].as_str().unwrap()).join("hello.txt")).unwrap();
    assert!(content.contains("works"), "sub-agent work must survive reviewer failure: {content:?}");
}

#[test]
fn review_mode_skip_skips_reviewer_and_reports_reason() {
    let s = Session::new();
    // If the reviewer were (wrongly) consulted, this verdict would flip the status.
    let plan = write_review_plan(&s.root, &[json!({ "verdict": "changes_requested", "summary": "must not run" })]);
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-rmskip");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    pair_acp_rev(&s, "bind", &["--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--review",
        "skip",
        "--files",
        "hello.txt",
        "--verify",
        "grep -q rmskip hello.txt",
        "--sync-context",
        "false",
        "SH:echo rmskip >> hello.txt",
    ]);
    assert_eq!(d["status"], "pending", "{d}");
    assert!(d["review"].is_null(), "reviewer must not run with --review skip: {d}");
    assert_eq!(d["reviewSkippedReason"], "skipped by --review skip", "{d}");
    let st = s.json(&["pair", "status", "--main", &main_t]);
    assert!(st["binding"]["reviewerAddr"].is_null(), "reviewer never spawned: {st}");
    assert!(review_prompt_log(&plan).is_empty(), "reviewer must not receive an audit prompt");
}

#[test]
fn review_mode_force_audits_zero_file_change_dispatch() {
    let s = Session::new();
    let plan = write_review_plan(&s.root, &[json!({ "verdict": "approved", "summary": "clean remote slice" })]);
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-rmforce");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    pair_acp_rev(&s, "bind", &["--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

    // `SH:true` changes no local file: `auto` would skip review, `force` must audit anyway.
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--review",
        "force",
        "--verify",
        "echo check-ok",
        "--sync-context",
        "false",
        r#"SH:echo '<pair-result>{"changed":false,"workerCheck":{"status":"passed","summary":"check-ok"}}</pair-result>'"#,
    ]);
    assert_eq!(d["status"], "done", "{d}");
    assert!(d["files"].as_array().map_or(true, Vec::is_empty), "no local file changes expected: {d}");
    assert_eq!(d["review"]["verdict"], "approved", "{d}");
    assert_eq!(d["review"]["round"], 1, "{d}");
    assert!(d["reviewSkippedReason"].is_null(), "force must not report a skip reason: {d}");

    let prompt_log = review_prompt_log(&plan);
    assert!(prompt_log.contains("no local git diff was captured"), "prompt log: {prompt_log}");
    assert!(prompt_log.contains("Worker-reported checks (Passed): check-ok"), "{prompt_log}");
    assert!(
        prompt_log.contains("targeted read-only inspection of the affected implementation files"),
        "no-diff guidance must allow targeted inspection: {prompt_log}"
    );

    // Default `auto` mode on the same zero-change shape skips with an explicit reason.
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--verify",
        "echo check-ok",
        "--sync-context",
        "false",
        "SH:true",
    ]);
    assert_eq!(d2["status"], "done", "{d2}");
    assert!(d2["review"].is_null(), "auto must skip review without local file changes: {d2}");
    assert_eq!(d2["reviewSkippedReason"], "no local file changes (pass --review force for remote edits)", "{d2}");
}

#[test]
fn multi_repo_remote_patch_ledger_triggers_auto_review_and_pair_diff_fallback() {
    let s = Session::new();
    let plan =
        write_review_plan(&s.root, &[json!({ "verdict": "approved", "summary": "multi-repo remote diff clean" })]);
    configure_fake_presets(&s, Some(&plan));

    // Local workspace (`cwd`) is a plain non-Git directory (like a real `<HARNESS_DIR>` workspace)
    // so `git -C "$r" rev-parse --git-path index` cannot accidentally borrow a `./.git/index`.
    let local_dir = s.root.join("local-harness-cwd");
    init_git_repo(&local_dir);
    // Two independent external/remote Git repos outside `local_dir`.
    let ext_a = s.root.join("remote/frameworks_base");
    let ext_b = s.root.join("remote/vendor_trangame");
    init_git_repo(&ext_a);
    init_git_repo(&ext_b);
    // Simulate uncommitted dirty edits left over from an earlier round in ext_a:
    // Scheme B's pre-turn `git write-tree` ledger must exclude this prior dirty line from round 1's patch!
    std::fs::write(ext_a.join("hello.txt"), "initial\ndirty-from-prior-round\n").unwrap();

    let helper = s.root.join("multi_repo_edit.sh");
    std::fs::write(
        &helper,
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^]]*\\)\\].*/\\1/p' | head -n1)\n\
             LEDGER=\"{root}/h2-pre-test.tsv\"\n\
             rm -f \"$LEDGER\"\n\
             for r in \"{a}\" \"{b}\"; do\n\
               idx=$(git -C \"$r\" rev-parse --git-path index)\n\
               case \"$idx\" in /*) ;; *) idx=\"$r/$idx\";; esac\n\
               tmp=$(mktemp) && rm -f \"$tmp\"\n\
               [ -f \"$idx\" ] && cp \"$idx\" \"$tmp\" || true\n\
               t=$(GIT_INDEX_FILE=\"$tmp\" git -C \"$r\" add -A && GIT_INDEX_FILE=\"$tmp\" git -C \"$r\" write-tree)\n\
               rm -f \"$tmp\"\n\
               printf '%s\\t%s\\n' \"$r\" \"$t\" >> \"$LEDGER\"\n\
             done\n\
             echo 'round1-a-edit' >> \"{a}/hello.txt\"\n\
             echo 'round1-b-edit' >> \"{b}/hello.txt\"\n\
             echo 'brand-new-helper' > \"{b}/NewHelper.java\"\n\
             for r in \"{a}\" \"{b}\"; do\n\
               pre=$(awk -F'\\t' -v k=\"$r\" '$1==k{{print $2; exit}}' \"$LEDGER\")\n\
               name=$(basename \"$r\")\n\
               idx=$(git -C \"$r\" rev-parse --git-path index)\n\
               case \"$idx\" in /*) ;; *) idx=\"$r/$idx\";; esac\n\
               tmp=$(mktemp) && rm -f \"$tmp\"\n\
               [ -f \"$idx\" ] && cp \"$idx\" \"$tmp\" || true\n\
               post=$(GIT_INDEX_FILE=\"$tmp\" git -C \"$r\" add -A && GIT_INDEX_FILE=\"$tmp\" git -C \"$r\" write-tree)\n\
               rm -f \"$tmp\"\n\
               [ -n \"$post\" ] && [ \"$pre\" != \"$post\" ] && git -C \"$r\" diff --src-prefix=\"a/$name/\" --dst-prefix=\"b/$name/\" \"$pre\" \"$post\"\n\
             done | \"$H2_BIN\" pair patch export --id \"$DID\" --stdin\n\
             rm -f \"$LEDGER\"\n\
             printf '<pair-result>{{\"changed\":true,\"repos\":[\"remote/frameworks_base\",\"remote/vendor_trangame\"],\"targets\":[\"frameworks_base/hello.txt\",\"vendor_trangame/hello.txt\",\"vendor_trangame/NewHelper.java\"]}}</pair-result>\\n'\n",
            root = s.root.display(),
            a = ext_a.display(),
            b = ext_b.display(),
        ),
    )
    .unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&helper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    let main_t = spawn_mock_claude_terminal(&s, local_dir.to_str().unwrap());
    pair_acp_rev(&s, "bind", &["--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

    // Default `--review auto` (no `--review force` needed!) must automatically trigger the reviewer.
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--verify",
        &format!("grep -q round1-b-edit {}/hello.txt", ext_b.display()),
        "--sync-context",
        "false",
        &format!("SH:{}", helper.display()),
    ]);
    assert_eq!(d["status"], "done", "{d}");
    assert!(d["files"].as_array().map_or(true, Vec::is_empty), "local cwd remained clean: {d}");
    assert_eq!(d["review"]["verdict"], "approved", "default auto mode must review multi-repo patch: {d}");
    assert!(
        !d["subReply"].as_str().unwrap_or("").contains("\"remote/frameworks_base\""),
        "standalone <pair-result> receipt must be stripped from subReply: {d}"
    );

    let patch_file = d["patchFile"].as_str().expect("patchFile populated").to_string();
    assert!(std::path::Path::new(&patch_file).is_file(), "patch file exists on disk: {patch_file}");
    assert_eq!(d["externalRepos"], json!(["remote/frameworks_base", "remote/vendor_trangame"]), "{d}");
    let ext_files: Vec<&str> = d["externalFiles"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(ext_files.contains(&"frameworks_base/hello.txt"), "{ext_files:?}");
    assert!(ext_files.contains(&"vendor_trangame/NewHelper.java"), "{ext_files:?}");

    // Prior uncommitted dirty line in ext_a must NOT appear as an added `+dirty-from-prior-round` line!
    let excerpt = d["diffExcerpt"].as_str().unwrap_or("");
    assert!(excerpt.contains("+round1-a-edit") && excerpt.contains("+round1-b-edit"), "{excerpt}");
    assert!(!excerpt.contains("+dirty-from-prior-round"), "prior dirty edit leaked as addition: {excerpt}");

    // Reviewer prompt received external repos, authoritative patch file path, and multi-repo diff.
    let prompt_log = review_prompt_log(&plan);
    assert!(
        prompt_log.contains("External/remote repositories: remote/frameworks_base, remote/vendor_trangame"),
        "{prompt_log}"
    );
    assert!(
        prompt_log.contains("Patch for this dispatch (local candidate when present, otherwise exported diff):"),
        "{prompt_log}"
    );

    // `h2 pair diff --path vendor_trangame` falls back to `patch_file` and supports repo/dir prefix filtering.
    let filtered = s.json(&["pair", "diff", "--main", &main_t, "--path", "vendor_trangame"]);
    let diff_body = filtered["patch"].as_str().unwrap_or("");
    assert_eq!(filtered["files"].as_array().map(Vec::len), Some(2), "{filtered}");
    assert!(diff_body.contains("+round1-b-edit") && diff_body.contains("+brand-new-helper"), "{filtered}");
    assert!(!diff_body.contains("+round1-a-edit"), "path filter must isolate vendor_trangame: {filtered}");

    // Unbind garbage-collects temporary `.patch` files.
    s.json(&["pair", "unbind", "--main", &main_t]);
    assert!(!std::path::Path::new(&patch_file).exists(), "unbind must GC patch file: {patch_file}");
}

#[test]
fn isolated_candidates_exclude_owner_edits_and_generate_review_diff() {
    let s = Session::new();
    let plan = write_review_plan(
        &s.root,
        &[
            json!({ "verdict": "approved", "summary": "round 1 ok" }),
            json!({ "verdict": "approved", "summary": "round 2 scoped ok" }),
            json!({ "verdict": "approved", "summary": "round 3 audited directly without patch" }),
        ],
    );
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-multi-uncommitted");
    init_git_repo(&repo_dir);
    let main_t = spawn_mock_claude_terminal(&s, repo_dir.to_str().unwrap());
    pair_acp_rev(&s, "bind", &["--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

    let r1_script = s.root.join("r1_sub.sh");
    std::fs::write(
        &r1_script,
        "#!/bin/sh\nset -eu\n\
         DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^]]*\\)\\].*/\\1/p' | head -n1)\n\
         \"$H2_BIN\" pair patch record --id \"$DID\" .\n\
         echo uncommitted-round-1 >> hello.txt\n\
         \"$H2_BIN\" pair patch export --id \"$DID\" --files hello.txt\n",
    )
    .unwrap();
    let r2_script = s.root.join("r2_sub.sh");
    std::fs::write(
        &r2_script,
        "#!/bin/sh\nset -eu\n\
         DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^]]*\\)\\].*/\\1/p' | head -n1)\n\
         \"$H2_BIN\" pair patch record --id \"$DID\" .\n\
         echo uncommitted-round-2 >> hello.txt\n\
         \"$H2_BIN\" pair patch export --id \"$DID\" --files hello.txt\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&r1_script, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&r2_script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Round 1: sub-agent records baseline, edits hello.txt (leaving it uncommitted), exports scoped patch.
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q uncommitted-round-1 hello.txt",
        "--sync-context",
        "false",
        &format!("SH:{}", r1_script.display()),
    ]);
    assert_eq!(d1["status"], "pending", "{d1}");
    assert!(d1["patchFile"].is_null());
    let p1_body = s.json(&["pair", "diff", "--main", &main_t])["patch"].as_str().unwrap().to_owned();
    assert!(p1_body.contains("+uncommitted-round-1"), "{p1_body}");

    std::fs::write(repo_dir.join("human_wip.txt"), "human-concurrent-ide-edit").unwrap();
    // Round 2 (still uncommitted + concurrent human edit in human_wip.txt):
    // Sub-agent exports `--files hello.txt`, so neither round 1's dirty edit nor `human_wip.txt` enters `.patch`!
    s.json(&["pair", "merge", "--main", &main_t]);
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--new-task",
        "--files",
        "hello.txt",
        "--verify",
        "grep -q uncommitted-round-2 hello.txt",
        "--sync-context",
        "false",
        &format!("SH:{}", r2_script.display()),
    ]);
    assert_eq!(d2["status"], "pending", "{d2}");
    assert!(d2["patchFile"].is_null());
    let p2_body = s.json(&["pair", "diff", "--main", &main_t])["patch"].as_str().unwrap().to_owned();
    assert!(p2_body.contains("+uncommitted-round-2"), "{p2_body}");
    assert!(
        !p2_body.contains("+uncommitted-round-1"),
        "round 1 uncommitted edit must NOT be re-reported as round 2 addition: {p2_body}"
    );
    assert!(
        !p2_body.contains("human_wip") && !p2_body.contains("human-concurrent-ide-edit"),
        "concurrent human edit must NOT leak into sub-agent patch: {p2_body}"
    );
    assert_eq!(d2["files"].as_array().map(Vec::len), Some(1), "only sub-agent's file attributed: {d2}");
    assert_eq!(d2["files"][0]["path"], "hello.txt", "{d2}");
    let diff2 = s.json(&["pair", "diff", "--main", &main_t]);
    assert!(!diff2["patch"].as_str().unwrap_or("").contains("human_wip"), "pair diff must serve sub patch: {diff2}");

    s.json(&["pair", "merge", "--main", &main_t]);
    // Round 3: sub-agent forgets to write `.patch` and ignores the 1-shot reminder too.
    // Core must NEVER fabricate `.patch` (`patchFile == null`), yet still run the reviewer with a warning!
    let d3 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--new-task",
        "--files",
        "hello.txt",
        "--verify",
        "grep -q forgotten-patch hello.txt",
        "--sync-context",
        "false",
        "SH:echo forgotten-patch >> hello.txt",
    ]);
    assert_eq!(d3["status"], "pending", "{d3}");
    assert!(d3["patchFile"].is_null());
    assert_eq!(d3["review"]["verdict"], "approved");
    assert!(!review_prompt_log(&plan).contains("human-concurrent-ide-edit"));
}

#[test]
fn local_candidate_does_not_require_manual_patch_export() {
    let s = Session::new();
    let plan = write_review_plan(&s.root, &[json!({ "verdict": "approved", "summary": "recovered patch clean" })]);
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-nudge-recover");
    init_git_repo(&repo_dir);

    // When Core sends `[Pair Dispatch <id> · Patch Missing]`, this hook runs `h2 pair patch export`
    // (also exercising `export`'s automatic `HEAD^{tree}` fallback when `record` wasn't called upfront!).
    let nudge_hook = repo_dir.join(".test_on_nudge.sh");
    std::fs::write(
        &nudge_hook,
        "#!/bin/sh\nset -eu\n\
         DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^ ]*\\) · Patch Missing\\].*/\\1/p' | head -n1)\n\
         \"$H2_BIN\" pair patch export --id \"$DID\" --files hello.txt,new_on_turn1.txt\n",
    )
    .unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&nudge_hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    let main_t = spawn_mock_claude_terminal(&s, repo_dir.to_str().unwrap());
    pair_acp_rev(&s, "bind", &["--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

    // Turn 1 edits files without exporting `.patch`; Core's 1-shot nudge triggers `.test_on_nudge.sh`.
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt,new_on_turn1.txt",
        "--verify",
        "grep -q nudged-edit hello.txt",
        "--sync-context",
        "false",
        "SH:echo nudged-edit >> hello.txt && echo brand-new > new_on_turn1.txt",
    ]);
    assert_eq!(d["status"], "pending", "{d}");
    assert!(d["patchFile"].is_null());
    let patch_body = s.json(&["pair", "diff", "--main", &main_t])["patch"].as_str().unwrap().to_owned();
    assert!(patch_body.contains("+nudged-edit") && patch_body.contains("+brand-new"), "{patch_body}");
    assert!(!patch_body.contains(".test_on_nudge.sh"), "scoped --files export excluded untracked hook: {patch_body}");
    assert_eq!(d["review"]["verdict"], "approved", "{d}");
    assert!(
        !d["subReply"].as_str().unwrap_or("").contains("exported missing patch"),
        "original task reply preserved without appending nudge ack: {d}"
    );
    let prompt_log = review_prompt_log(&plan);
    assert!(prompt_log.contains("Pinned candidate:"), "{prompt_log}");
}

#[cfg(unix)]
#[test]
fn isolated_pair_does_not_follow_uncommitted_owner_symlinks() {
    let s = Session::new();
    let plan = write_review_plan(&s.root, &[json!({ "verdict": "approved", "summary": "symlinked subrepos clean" })]);
    configure_fake_presets(&s, Some(&plan));

    // Simulate `<harness_dir>` (even when `git init`'d) pointing to `<aosp_root>` via `aosp` symlink.
    let aosp_root = s.root.join("aosp-tree");
    let fw_repo = aosp_root.join("frameworks/base");
    let sep_repo = aosp_root.join("system/sepolicy");
    init_git_repo(&fw_repo);
    init_git_repo(&sep_repo);
    // Prior dirty edit + concurrent file in `frameworks/base` that MUST be excluded.
    std::fs::write(fw_repo.join("hello.txt"), "initial\nprior-dirty\n").unwrap();
    std::fs::write(fw_repo.join("concurrent.txt"), "human-concurrent\n").unwrap();

    let harness_dir = s.root.join("aosp-harness-ws");
    init_git_repo(&harness_dir);
    std::os::unix::fs::symlink(&aosp_root, harness_dir.join("aosp")).unwrap();

    let script = s.root.join("symlink_subrepo_edit.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         set -eu\n\
         DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^]]*\\)\\].*/\\1/p' | head -n1)\n\
         \"$H2_BIN\" pair patch record --id \"$DID\" aosp/frameworks/base aosp/system/sepolicy\n\
         echo 'fw-sub-edit' >> aosp/frameworks/base/hello.txt\n\
         echo 'sep-sub-edit' >> aosp/system/sepolicy/hello.txt\n\
         echo 'human-touched' >> aosp/frameworks/base/concurrent.txt\n\
         # First try a typo `--files` path: must export 0 bytes WITHOUT deleting the pre-edit ledger!\n\
         \"$H2_BIN\" pair patch export --id \"$DID\" --files aosp/frameworks/base/no_such_file.txt\n\
         # Now export the real symlinked `--files` paths: must exclude both `prior-dirty` and `concurrent.txt`.\n\
         \"$H2_BIN\" pair patch export --id \"$DID\" --files aosp/frameworks/base/hello.txt,aosp/system/sepolicy/hello.txt\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    let main_t = spawn_mock_claude_terminal(&s, harness_dir.to_str().unwrap());
    pair_acp_rev(&s, "bind", &["--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "aosp/frameworks/base/hello.txt,aosp/system/sepolicy/hello.txt",
        "--verify",
        "grep -q fw-sub-edit aosp/frameworks/base/hello.txt",
        "--sync-context",
        "false",
        &format!(r#"SH:{} || echo '<pair-result>{{"changed":false,"workerCheck":{{"status":"failed","summary":"isolated script failed"}}}}</pair-result>'"#,script.display()),
    ]);
    assert_eq!(d["status"], "verify_failed", "{d}");
    assert_eq!(std::fs::read_to_string(fw_repo.join("hello.txt")).unwrap(), "initial\nprior-dirty\n");
    assert_eq!(std::fs::read_to_string(sep_repo.join("hello.txt")).unwrap(), "initial\n");
}

#[path = "pair/reviewer_timeout.rs"]
mod reviewer_timeout;

#[path = "pair/takeover.rs"]
mod takeover;

#[path = "pair/evidence.rs"]
mod evidence;
