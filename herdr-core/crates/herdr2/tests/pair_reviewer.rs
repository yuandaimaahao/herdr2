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
    let bound = s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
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
    let cfg = s.json(&["pair", "config-set", "--agent", "fake", "--sandbox", "false", "--reviewer", "fakerev"]);
    assert_eq!(cfg["defaultSub"]["reviewer"]["agent"], "fakerev", "{cfg}");
    assert_eq!(cfg["defaultSub"]["reviewer"]["maxRounds"], 2, "{cfg}");
    assert_eq!(cfg["defaultSub"]["reviewer"]["kind"], "acp", "{cfg}");
    let cfg2 = s.json(&["pair", "config-set", "--review-rounds", "9"]);
    assert_eq!(cfg2["defaultSub"]["reviewer"]["maxRounds"], 5, "clamped to 5: {cfg2}");
    let cfg3 = s.json(&["pair", "config-set", "--review-rounds", "1"]);
    assert_eq!(cfg3["defaultSub"]["reviewer"]["maxRounds"], 1, "clamped to 1: {cfg3}");

    // 3. Rebind via configured default picks the reviewer up and mirrors `pair.reviewer.*` labels.
    let rebound = s.json(&["pair", "bind", "--main", &main_t]);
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
fn reviewer_is_strictly_read_only_and_recursion_blocked() {
    let s = Session::new();
    let plan = write_review_plan(
        &s.root,
        &[json!({
            "verdict": "approved",
            "summary": "clean",
            "steps": ["ASSERT_ENV:H2_PAIR_ROLE=reviewer", "READ_TOOL", "WRITE_TOOL"]
        })],
    );
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-ro");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    let bound =
        s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);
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
    assert_eq!(d["status"], "done", "{d}");
    let review = &d["review"];
    assert_eq!(review["verdict"], "approved", "{d}");
    assert_eq!(review["round"], 1, "{d}");
    assert_eq!(review["maxRounds"], 2, "{d}");
    let raw = review["rawReply"].as_str().unwrap_or("");
    assert!(raw.contains("assert_env:H2_PAIR_ROLE=reviewer"), "role env not asserted: {raw}");
    assert!(raw.contains("read_tool=selected:allow-once"), "read tool must be auto-approved: {raw}");
    assert!(
        raw.contains("write_tool=selected:reject-once") || raw.contains("write_tool=cancelled"),
        "write tool must be auto-denied without blocking: {raw}"
    );

    // Reviewer session labels and recursion guard via RPC caller.
    let reviewer_addr = review["reviewerAddr"].as_str().unwrap().to_owned();
    assert_eq!(reviewer_addr, pre_rev_addr, "dispatch must reuse warm pre-spawned reviewer");
    let rev_info = get(&s, &reviewer_addr);
    assert_eq!(rev_info["labels"]["pair.role"], "reviewer", "{rev_info}");
    assert_eq!(rev_info["labels"]["pair.access"], "readonly", "{rev_info}");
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
        ],
    );
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-loop");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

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
    assert_eq!(d2["status"], "done", "{d2}");
    assert_eq!(d2["review"]["verdict"], "approved", "{d2}");
    assert_eq!(d2["review"]["round"], 2, "{d2}");
    assert_eq!(d2["review"]["handoffToMain"], false, "{d2}");
    assert_eq!(d2["review"]["reviewerAddr"], reviewer_a, "reviewer must stay warm: {d2}");
    let st2 = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(st2["binding"]["reviewRound"], 0, "approved resets the cycle: {st2}");
    assert!(st2["binding"]["reviewBaseRef"].is_null(), "{st2}");
    assert!(st2["binding"]["reviewHandoffTurn"].is_null(), "{st2}");

    // Next subtask starts back at round 1 with the same warm reviewer.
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
    assert_eq!(d3["status"], "done", "{d3}");
    assert_eq!(d3["review"]["round"], 1, "fresh subtask restarts at round 1: {d3}");
    assert_eq!(d3["review"]["reviewerAddr"], reviewer_a, "{d3}");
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
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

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
    assert_eq!(d4["status"], "done", "{d4}");
    assert_eq!(d4["review"]["round"], 1, "--new-task restarts at round 1: {d4}");
}

#[test]
fn failed_verify_skips_review_and_reviewer_lifecycle_stays_clean() {
    let s = Session::new();
    let plan = write_review_plan(&s.root, &[json!({ "verdict": "approved", "summary": "never used" })]);
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-skip");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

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
        "--auto-fix",
        "false",
        "--sync-context",
        "false",
        "SH:echo skip-me >> hello.txt",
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
    assert_eq!(d2["status"], "done", "{d2}");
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
    assert_eq!(d3["status"], "done", "{d3}");
    assert!(d3["review"].is_null(), "no review after reviewer disabled: {d3}");
    assert_eq!(d3["subAddr"], sub_a, "{d3}");

    // Killing the MAIN terminates both the sub-agent and any live reviewer.
    s.json(&["pair", "bind", "--main", &main_t, "--reviewer", "fakerev", "--sandbox", "false"]);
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
    assert_eq!(d4["status"], "done", "{d4}");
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

    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--reviewer", "revbad", "--sandbox", "false"]);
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
    assert_eq!(d["status"], "done", "{d}");
    assert_eq!(d["review"]["verdict"], "error", "{d}");
    assert!(d["verify"]["ok"].as_bool().unwrap_or(false), "{d}");
    let st = s.json(&["pair", "status", "--main", &main_t]);
    assert!(st["binding"]["reviewerAddr"].is_null(), "failed reviewer respawns next time: {st}");
    assert_eq!(st["binding"]["subAddr"], d["subAddr"], "{st}");
    let content = std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap();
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

    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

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
    assert_eq!(d["status"], "done", "{d}");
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

    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--reviewer", "fakerev", "--sandbox", "false"]);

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
        "SH:true",
    ]);
    assert_eq!(d["status"], "done", "{d}");
    assert!(d["files"].as_array().map_or(true, Vec::is_empty), "no local file changes expected: {d}");
    assert_eq!(d["review"]["verdict"], "approved", "{d}");
    assert_eq!(d["review"]["round"], 1, "{d}");
    assert!(d["reviewSkippedReason"].is_null(), "force must not report a skip reason: {d}");

    // The reviewer prompt must explain the missing diff and carry the verify output tail.
    let prompt_log = review_prompt_log(&plan);
    assert!(prompt_log.contains("no local git diff was captured"), "prompt log: {prompt_log}");
    assert!(prompt_log.contains("Verify output tail: check-ok"), "prompt log: {prompt_log}");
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
fn unsandboxed_custom_cli_reviewer_refused_outside_git_repo() {
    let s = Session::new();
    configure_fake_presets(&s, None);
    // A non-git workspace: no checkpoint can back read-only isolation for a custom CLI reviewer.
    let plain_dir = s.root.join("plain-dir");
    std::fs::create_dir_all(&plain_dir).unwrap();
    let plain_str = plain_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, plain_str);

    s.json(&[
        "pair",
        "bind",
        "--main",
        &main_t,
        "--agent",
        "fake",
        "--sandbox",
        "false",
        "--reviewer-kind",
        "cli",
        "--reviewer-arg",
        "sleep",
        "--reviewer-arg",
        "60",
    ]);

    // Zero local file changes + non-git cwd: only `--review force` reaches the reviewer gate,
    // which must refuse to launch the unsandboxed custom CLI reviewer.
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--review",
        "force",
        "--verify",
        "echo ok",
        "--sync-context",
        "false",
        "SH:true",
    ]);
    assert_eq!(d["status"], "done", "refusal must keep the verified sub-agent work: {d}");
    assert_eq!(d["review"]["verdict"], "error", "{d}");
    assert!(
        d["review"]["summary"]
            .as_str()
            .is_some_and(|s| s.contains("unsandboxed custom CLI reviewer requires sandbox=true or a git checkpoint")),
        "{d}"
    );
    let st = s.json(&["pair", "status", "--main", &main_t]);
    assert!(st["binding"]["reviewerAddr"].is_null(), "refused reviewer must never spawn: {st}");
}
