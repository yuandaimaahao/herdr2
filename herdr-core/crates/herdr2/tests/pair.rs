mod common;
#[path = "common/provider.rs"]
mod workspace;

use common::*;
use serde_json::Value;
use std::process::Command;

fn reported(task: &str, status: &str) -> String {
    let receipt = serde_json::json!({"changed":true,"workerCheck":{"status":status,"summary":"diagnostic"}});
    format!("{task}\nSH:echo '<pair-result>{receipt}</pair-result>'")
}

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

fn configure_fake_preset(s: &Session) {
    let parts: Vec<String> = fake_acp_spec().split_whitespace().map(|p| format!("{p:?}")).collect();
    let conf_dir = s.root.join("config/herdr2");
    std::fs::create_dir_all(&conf_dir).unwrap();
    std::fs::write(conf_dir.join("config.toml"), format!("[agents]\nfake = [{}]\n", parts.join(", "))).unwrap();
}

/// Writes a shell script the fake ACP sub-agent runs via `SH:`: snapshots the dispatch pre-edit
/// tree (`h2 pair patch record`), applies `edits`, then exports the scoped `.patch` so
/// `h2 pair rollback` has a real sub-authored patch to reverse.
fn write_sub_patch_script(s: &Session, name: &str, edits: &str, export_files: &str) -> std::path::PathBuf {
    let script = s.root.join(name);
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^]]*\\)\\].*/\\1/p' | head -n1)\n\
             \"$H2_BIN\" pair patch record --id \"$DID\" .\n\
             {edits}\n\
             \"$H2_BIN\" pair patch export --id \"$DID\" --files {export_files}\n",
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    script
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn last_json_value(s: &Session, agent: &str) -> Value {
    let text = s.json(&["read", "--last", agent])["text"].as_str().unwrap_or("").to_owned();
    text.lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .unwrap_or_else(|| panic!("no JSON value in last transcript: {text}"))
}

fn rpc_raw(s: &Session, method: &str, params: Value) -> Value {
    if !s.connect_ok() {
        let _ = s.json(&["ls"]);
    }
    let mut c = s.connect();
    let _ = c.call(1, "hello", serde_json::json!({ "generation": 1 }));
    c.call(2, method, params)
}

fn rpc_ok(s: &Session, method: &str, params: Value) -> Value {
    let resp = rpc_raw(s, method, params);
    assert!(resp.get("error").is_none(), "rpc {method} failed: {resp}");
    resp["result"].clone()
}

/// Spawns a mock Pair-capable CLI (`claude`) inside a PTY terminal (`t*`).
fn spawn_mock_claude_terminal(s: &Session, cwd: &str) -> String {
    let bin_dir = s.root.join("mock-cli-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let claude_bin = bin_dir.join("claude");
    if !claude_bin.exists() {
        std::fs::write(&claude_bin, "#!/bin/sh\nsleep 60\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&claude_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let term = rpc_ok(
        s,
        "terminal.run",
        serde_json::json!({
            "cwd": cwd,
            "argv": [claude_bin.display().to_string()],
        }),
    );
    term["address"]
        .as_str()
        .or_else(|| term["terminal"]["address"].as_str())
        .unwrap_or_else(|| panic!("no address in {term}"))
        .to_owned()
}

#[test]
fn pair_cli_main_to_acp_sub_dispatch_diff_verify_and_rollback() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // 1. Configure default ACP sub-agent in pair.json.
    let cfg = s.json(&[
        "pair",
        "config-set",
        "--kind",
        "acp",
        "--agent",
        "fake",
        "--model",
        "sub-fast-v1",
        "--effort",
        "medium",
        "--sandbox",
        "false",
    ]);
    assert_eq!(cfg["defaultSub"]["agent"], "fake", "{cfg}");
    assert_eq!(cfg["defaultSub"]["model"], "sub-fast-v1", "{cfg}");

    // 2. Start a Pair-capable PTY CLI terminal (`t*` running `claude`) as the CLI Main Agent.
    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    assert!(main_t.starts_with('t'), "{main_t}");

    // 3. Bind using the configured default (eager spawn: allocates a dedicated `a*` ID immediately).
    let bound = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t]);
    assert_eq!(bound["mainAddr"], main_t, "{bound}");
    assert_eq!(bound["spec"]["agent"], "fake", "{bound}");
    let bound_sub = bound["subAddr"].as_str().expect("bind should eagerly allocate subAddr").to_owned();
    assert!(bound_sub.starts_with('a'), "{bound}");
    assert_eq!(bound["subLive"], true, "{bound}");
    assert_eq!(bound["status"], "ready", "{bound}");

    // Verify reactive labels mirrored onto the main terminal for desktop UI pills and sidebar tree.
    let term_info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": main_t }));
    assert_eq!(term_info["labels"]["pair.agent"], "fake", "{term_info}");
    assert_eq!(term_info["labels"]["pair.sub"], bound_sub, "{term_info}");
    assert_eq!(term_info["labels"]["pair.status"], "ready", "{term_info}");

    // 4. First dispatch: reuses the bound sub-agent, modifies hello.txt + runs verify + checks checkpoint diff.
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--title",
        "Append greeting",
        "--files",
        "hello.txt",
        "--verify",
        "grep -q 'from-sub' hello.txt",
        "--sync-context",
        "false",
        "ENV:H2_PAIR_ROLE\nSH:echo from-sub >> hello.txt",
    ]);
    // v2: approved work lands as a PENDING candidate — the owner checkout is never written
    // automatically; the owner integrates explicitly via `h2 pair merge`.
    assert_eq!(d1["status"], "pending", "{d1}");
    assert!(
        d1["worktree"]
            .as_str()
            .is_some_and(|w| w.contains("/pair/worktrees/herdr2-wt-") && !w.contains("/pair/pair/worktrees/")),
        "{d1}"
    );
    assert_eq!(d1["candidate"]["targetBranch"], "main", "{d1}");
    assert!(
        d1["candidate"]["changedFiles"].as_array().is_some_and(|f| f.iter().any(|f| f["path"] == "hello.txt")),
        "{d1}"
    );
    // Isolation: the sub-agent edited only its worktree; the owner file is untouched.
    assert_eq!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(), "initial\n");
    let m1 = s.json(&["pair", "merge", "--main", &main_t]);
    assert_eq!(m1["merged"], true, "{m1}");
    assert_eq!(m1["status"], "merged", "{m1}");
    assert_eq!(m1["landedCommit"], d1["candidate"]["commit"], "{m1}");
    assert!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap().contains("from-sub"));
    let sub_a = d1["subAddr"].as_str().unwrap().to_owned();
    assert_eq!(sub_a, bound_sub, "first dispatch must reuse eagerly bound sub-agent: {d1}");
    assert!(d1["subReply"].as_str().unwrap_or("").contains("ENV:H2_PAIR_ROLE=sub"), "{d1}");
    assert!(d1["verify"].is_null());
    assert!(
        d1["files"].as_array().unwrap().iter().any(|f| f["path"] == "hello.txt"),
        "expected hello.txt in diff files: {d1}"
    );
    assert!(d1["diffExcerpt"].as_str().unwrap_or("").contains("+from-sub"), "{d1}");

    // Verify sub-agent parent, role label, zero-MCP isolation, and no redundant ACP target checkpoints.
    let sub_info = get(&s, &sub_a);
    assert_eq!(sub_info["parent"], main_t, "{sub_info}");
    assert_eq!(sub_info["labels"]["pair.role"], "sub", "{sub_info}");
    assert_eq!(sub_info["inject_mcp"], false, "{sub_info}");
    let sub_tr = rpc_ok(&s, "agent.read", serde_json::json!({ "agent": sub_a, "json_entries": true }));
    if let Some(entries) = sub_tr["entries"].as_array() {
        assert!(
            entries.iter().all(|e| e["kind"] != "checkpoint"),
            "paired ACP sub-agent must skip redundant per-turn target checkpoints: {entries:?}"
        );
    }

    // 5. Second dispatch reuses the SAME warm sub-agent session and exports a real
    //    sub-authored `.patch` (scoped to hello.txt) so rollback can reverse exactly it.
    let sub_patch = write_sub_patch_script(&s, "sub-second-pass.sh", "echo second-pass >> hello.txt", "hello.txt");
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        &format!("SH:{}", sub_patch.display()),
    ]);
    assert_eq!(d2["status"], "pending", "{d2}");
    assert_eq!(d2["subAddr"], sub_a, "{d2}");
    assert_eq!(d2["worktree"], d1["worktree"], "{d2}");
    assert!(d2["diffExcerpt"].as_str().unwrap_or("").contains("+second-pass"), "{d2}");
    assert!(d2["patchFile"].is_null(), "{d2}");
    // Fresh HEAD at the new task boundary: dispatch #2 pinned against the merged dispatch #1.
    assert_eq!(d2["candidate"]["baseCommit"], m1["landedCommit"], "{d2}");

    // 6. Inspect filtered diff, integrate, then roll the second dispatch back (v2 revert of
    //    the landed candidate commit: reverses only `second-pass`, keeping dispatch #1's
    //    `from-sub` edit intact).

    let diff = s.json(&["pair", "diff", "--main", &main_t, "--path", "hello.txt"]);
    assert_eq!(diff["postRef"], d2["candidate"]["commit"]);
    assert!(diff["patch"].as_str().unwrap_or("").contains("+second-pass"), "{diff}");
    let m2 = s.json(&["pair", "merge", "--main", &main_t]);
    assert_eq!(m2["merged"], true, "{m2}");
    assert!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap().contains("second-pass"));

    let rb = s.json(&["pair", "rollback", "--main", &main_t]);
    assert_eq!(rb["restoredFiles"], true, "{rb}");
    assert_eq!(rb["surgical"], true, "{rb}");
    assert_eq!(rb["mode"], "v2-revert", "{rb}");
    let content = std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap();
    assert!(
        content.contains("from-sub") && !content.contains("second-pass"),
        "unexpected content after rollback: {content:?}"
    );

    // 7. Reset stops the live sub-agent while preserving the binding.
    let sub_b = d2["subAddr"].as_str().unwrap().to_owned();
    let reset = s.json(&["pair", "reset", "--main", &main_t]);
    assert_eq!(reset["killedSub"], sub_b, "{reset}");
    let st = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(st["bound"], true, "{st}");
    assert!(st["binding"]["subAddr"].is_null(), "{st}");

    // 8. Next dispatch spawns a fresh sub-agent, then killing main cleans up both binding and sub-agent.
    let d3 = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "ping-after-reset"]);
    let sub_a2 = d3["subAddr"].as_str().unwrap().to_owned();
    assert_ne!(sub_a2, sub_b, "reset should spawn a fresh sub-agent");

    rpc_ok(&s, "terminal.kill", serde_json::json!({ "terminal": main_t }));
    wait_until("sub-agent killed when main terminal exits", || get(&s, &sub_a2)["state"] == "finished");
    wait_until("pair binding removed when main exits", || {
        s.json(&["pair", "ls"])["bindings"].as_array().is_some_and(Vec::is_empty)
    });
}

#[test]
fn pair_acp_main_calls_h2_pair_mcp_and_blocks_recursion() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-acp");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // Launch an ACP Main Agent (`a*`) without any runtime MCP injection.
    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));
    let state = s.json(&["send", "--wait", &main_a, "STATE"]);
    let _ = state;
    let state_text = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(!state_text.contains("herdr2_pair"), "runtime must not inject MCP servers: {state_text}");

    // The conversation is already in progress when the user binds a worker.
    s.json(&["send", "--wait", &main_a, "先讨论 middleware 方案"]);
    // Main ACP agent binds its sub-agent through the CLI Pair protocol.
    let bind_call = format!(
        "SH:\"$H2_BIN\" --json pair bind --main {main_a} --kind acp --agent fake --sandbox false --auto-sync-context false"
    );
    s.json(&["send", "--wait", &main_a, &bind_call]);
    let bound = last_json_value(&s, &main_a);
    assert_eq!(bound["mainAddr"], main_a.as_str(), "{bound}");
    let st = s.json(&["pair", "status", "--main", &main_a]);
    assert_eq!(st["bound"], true, "{st}");
    assert_eq!(st["binding"]["spec"]["agent"], "fake", "{st}");

    // Discussion can consume onboarding. The compact instruction must still
    // route a short approval of the earlier plan to the correct dispatch tool.
    for prompt in ["先比较两个方案，不改代码", "再说下兼容性", "好，就按这个做"] {
        s.json(&["send", "--wait", &main_a, prompt]);
        let response = s.json(&["read", "--last", &main_a]);
        let text = response["text"].as_str().unwrap();
        assert!(
            text.contains("dispatch the first small, independently verifiable slice")
                && text.contains("h2 pair dispatch"),
            "{text}"
        );
        assert!(!s.json(&["pair", "status", "--main", &main_a])["binding"]["activeDispatchId"].is_string());
    }

    let status = || s.json(&["pair", "status", "--main", &main_a, "--compact"])["binding"].clone();
    let b = status();
    let notice = &b["awareness"]["noticeId"];
    assert!(notice.is_string(), "{b}");
    assert_eq!(b["awareness"]["launchSource"], "acp");
    assert!(b["awareness"]["acknowledgedMs"].is_null());
    let confirm = format!("SH:\"$H2_BIN\" --json pair acknowledge --notice-id {}", notice.as_str().unwrap());
    s.json(&["send", "--wait", &main_a, &confirm]);
    let checked = status();
    assert!(checked["awareness"]["acknowledgedMs"].is_u64(), "{checked}");
    assert_eq!(checked["totalDispatches"], 0);
    assert!(checked["activeDispatchId"].is_null());

    // Main ACP agent delegates coding work through the CLI Pair dispatch command.
    let task = reported("SH:echo via-mcp >> hello.txt", "passed");
    let task_lines: Vec<String> = task.lines().map(shell_quote).collect();
    let verify = shell_quote("grep -q via-mcp hello.txt");
    let dispatch_call = format!(
        "SH:printf '%s\\n' {} | \"$H2_BIN\" --json pair dispatch --main {main_a} --files hello.txt --verify {verify} --stdin",
        task_lines.join(" ")
    );
    s.json(&["send", "--wait", &main_a, &dispatch_call]);
    let reply_text = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    let reply = last_json_value(&s, &main_a);
    assert_eq!(reply["workerCheck"]["status"], "passed", "{reply} ({reply_text})");
    assert!(reply_text.contains("via-mcp"), "unexpected CLI dispatch output: {reply_text}");

    let st_after = s.json(&["pair", "status", "--main", &main_a]);
    let sub_a = st_after["binding"]["subAddr"].as_str().unwrap().to_owned();

    s.json(&["send", "--wait", &main_a, "查看交付结果"]);
    let response = s.json(&["read", "--last", &main_a]);
    let text = response["text"].as_str().unwrap();
    assert!(!text.contains("No dispatch yet") && text.contains("merge or reject"), "{text}");

    // Anti-recursion: a paired sub-agent cannot bind a sub-agent or invoke pair mutations.
    let (_, err_main) = s.err(&["--json", "pair", "bind", "--main", &sub_a, "--agent", "fake"]);
    assert_eq!(err_main["error"]["kind"], "invalid_params", "{err_main}");

    let rpc_err = rpc_raw(
        &s,
        "pair.dispatch",
        serde_json::json!({
            "caller": sub_a,
            "main": main_a,
            "task": "should-be-blocked",
        }),
    );
    assert_eq!(rpc_err["error"]["data"]["kind"], "invalid_params", "{rpc_err}");
}

#[test]
fn pair_sub_blocked_permission_propagates_to_main() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-perm");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));

    // Bind with `approve-reads` so WRITE_TOOL pauses for approval.
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main_a,
        "--agent",
        "fake",
        "--permissions",
        "approve-reads",
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);

    let d = s.json(&["pair", "dispatch", "--main", &main_a, "WRITE_TOOL"]);
    assert_eq!(d["status"], "blocked", "{d}");
    assert!(d["pendingPermission"].is_object(), "expected pendingPermission payload: {d}");
    let sub_a = d["subAddr"].as_str().unwrap().to_owned();

    let status = s.json(&["pair", "status", "--main", &main_a]);
    let task = &status["binding"]["activeTask"];
    assert_eq!(task["phase"], "blocked", "{status}");
    assert_eq!(task["dispatchId"], d["dispatchId"]);
    assert_eq!(status["binding"]["subAddr"], sub_a);
    assert!(task["nextActions"].as_array().unwrap().iter().all(|v| v == "diff" || v == "live"));

    // Main label reflects blocked status so desktop UI highlights immediately.
    let main_info = get(&s, &main_a);
    assert_eq!(main_info["labels"]["pair.status"], "blocked", "{main_info}");

    // Approving the sub-agent lets it settle cleanly back to idle.
    s.json(&["approve", &sub_a]);
    wait_until("sub-agent finished after approve", || get(&s, &sub_a)["status"]["state"] == "idle");
    let _: Value = s.json(&["pair", "unbind", "--main", &main_a]);
}

#[test]
fn closing_main_agent_automatically_closes_all_sub_agents() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-cascade");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // 1. ACP main agent killed via `agent.kill`: must close its paired sub-agent,
    // any additional agent labeled `pair.role=sub & pair.main=<main>`, and regular child sub-agents.
    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));

    let bound = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);
    let sub_pair = bound["subAddr"].as_str().expect("eager pair sub").to_owned();

    // Extra paired sub-agent labeled with pair.role=sub & pair.main=<main> (even without parent/die_with_parent).
    let sub_extra = run_fake(
        &s,
        &[
            "--cwd",
            repo_str,
            "--label",
            "pair.role=sub",
            "--label",
            &format!("pair.main={main_a}"),
            "--prompt",
            "ready",
        ],
    );
    wait_until("extra sub ready", || get(&s, &sub_extra)["turn"].as_u64().is_some_and(|t| t >= 1));

    // Regular child sub-agent spawned by main_a.
    let sub_child = rpc_ok(
        &s,
        "agent.run",
        serde_json::json!({
            "agent": "fake",
            "cwd": repo_str,
            "caller": main_a,
            "prompt": "ready",
        }),
    )["address"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_until("child sub ready", || get(&s, &sub_child)["turn"].as_u64().is_some_and(|t| t >= 1));

    rpc_ok(&s, "agent.kill", serde_json::json!({ "agent": main_a }));
    wait_until("paired sub closed when ACP main killed", || get(&s, &sub_pair)["state"] == "finished");
    wait_until("extra paired sub closed when ACP main killed", || get(&s, &sub_extra)["state"] == "finished");
    wait_until("child sub closed when ACP main killed", || get(&s, &sub_child)["state"] == "finished");
    assert_eq!(get(&s, &sub_pair)["reason"], "killed");
    assert_eq!(get(&s, &sub_extra)["reason"], "killed");
    assert_eq!(get(&s, &sub_child)["reason"], "killed");
    wait_until("pair binding removed when ACP main killed", || {
        s.json(&["pair", "ls"])["bindings"].as_array().is_some_and(Vec::is_empty)
    });

    // 2. ACP main agent closed by trashing (`herdr.trashed` label): paired sub-agent must close immediately.
    let main_a2 = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP 2 ready", || get(&s, &main_a2)["turn"].as_u64().is_some_and(|t| t >= 1));
    let bound2 =
        s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a2, "--agent", "fake", "--sandbox", "false"]);
    let sub_pair2 = bound2["subAddr"].as_str().expect("eager pair sub 2").to_owned();

    rpc_ok(
        &s,
        "agent.label",
        serde_json::json!({
            "agent": main_a2,
            "labels": { "herdr.trashed": "1700000000000" },
        }),
    );
    wait_until("paired sub closed when ACP main trashed", || get(&s, &sub_pair2)["state"] == "finished");
    assert_eq!(get(&s, &sub_pair2)["reason"], "killed");
    wait_until("pair labels cleared on trashed ACP main", || get(&s, &main_a2)["labels"].get("pair.sub").is_none());
    wait_until("pair binding removed when ACP main trashed", || {
        s.json(&["pair", "ls"])["bindings"].as_array().is_some_and(Vec::is_empty)
    });

    // 3. CLI terminal main agent closed by trashing (`herdr.trashed` label): paired sub-agent must close immediately.
    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    let bound3 = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
    let sub_t = bound3["subAddr"].as_str().expect("eager pair sub for terminal").to_owned();

    rpc_ok(
        &s,
        "terminal.label",
        serde_json::json!({
            "terminal": main_t,
            "labels": { "herdr.trashed": "1700000000001" },
        }),
    );
    wait_until("paired sub closed when CLI terminal main trashed", || get(&s, &sub_t)["state"] == "finished");
    assert_eq!(get(&s, &sub_t)["reason"], "killed");
    wait_until("pair binding removed when CLI terminal main trashed", || {
        s.json(&["pair", "ls"])["bindings"].as_array().is_some_and(Vec::is_empty)
    });
}

#[test]
fn pair_rejects_unsupported_cli_terminals_and_auto_binds_only_supported_mains() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-gate");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // Unsupported CLI / bare shell terminal (`sleep 60`, `opencode`, etc.) must be rejected on `pair.bind`.
    let unsupported_term = rpc_ok(
        &s,
        "terminal.run",
        serde_json::json!({
            "cwd": repo_str,
            "line": "sleep 60",
        }),
    )["address"]
        .as_str()
        .unwrap()
        .to_owned();

    let (_, bind_err) = s.err(&["--json", "pair", "bind", "--main", &unsupported_term, "--agent", "fake"]);
    assert_eq!(bind_err["error"]["kind"], "unsupported", "{bind_err}");

    // Enable `auto_bind_new_sessions`: supported ACP & Claude CLI sessions auto-bind lazily,
    // whereas unsupported CLI terminals and child sub-agents do NOT auto-bind.
    s.json(&["pair", "config-set", "--kind", "acp", "--agent", "fake", "--sandbox", "false", "--auto-bind", "true"]);

    let unsupported_t2 = rpc_ok(
        &s,
        "terminal.run",
        serde_json::json!({
            "cwd": repo_str,
            "line": "sleep 60",
        }),
    )["address"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(s.json(&["pair", "status", "--main", &unsupported_t2])["bound"], false);

    let claude_t = spawn_mock_claude_terminal(&s, repo_str);
    let claude_st = s.json(&["pair", "status", "--main", &claude_t]);
    assert_eq!(claude_st["bound"], true, "{claude_st}");
    assert_eq!(claude_st["binding"]["spec"]["agent"], "fake", "{claude_st}");

    let acp_main = run_fake(&s, &["--cwd", repo_str, "--prompt", "first turn"]);
    wait_until("auto-bound ACP main ready", || get(&s, &acp_main)["turn"].as_u64().is_some_and(|t| t >= 1));
    let acp_st = s.json(&["pair", "status", "--main", &acp_main]);
    assert_eq!(acp_st["bound"], true, "{acp_st}");

    // First turn of auto-bound ACP main already received the invisible `<h2-pair event="bound"` onboarding block!
    let first_reply = s.json(&["read", "--last", &acp_main])["text"].as_str().unwrap().to_owned();
    assert!(
        first_reply.contains("<h2-pair event=\"bound\""),
        "expected onboarding Pair block on Turn 1: {first_reply}"
    );
}

#[test]
fn pair_bind_mid_turn_notifies_working_acp_main_once_and_preserves_authorization() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-acp-midturn");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // ACP main is actively working when the user binds a lazy sub-agent.
    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "HOLD"]);
    wait_until("ACP main working", || get(&s, &main_a)["status"]["state"] == "working");
    let bound = s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main_a,
        "--agent",
        "fake",
        "--lazy",
        "--sandbox",
        "false",
    ]);
    assert_eq!(bound["mainAddr"], main_a, "{bound}");
    assert_eq!(bound["subAddr"], Value::Null, "lazy binding must not spawn a worker yet: {bound}");
    wait_until("queued automatic mid-turn Pair notice", || {
        get(&s, &main_a)["inbox"].as_array().is_some_and(|items| items.iter().any(|item| item["from"] == "pair"))
    });

    // The active turn is not interrupted; once it ends, the queued notice runs with the full
    // binding rules and an explicit non-authorization boundary.
    s.json(&["interrupt", &main_a]);
    wait_until("mid-turn notice turn ran", || {
        let g = get(&s, &main_a);
        g["status"]["state"] == "idle"
            && g["inbox_len"].as_u64().unwrap_or(0) == 0
            && g["turn"].as_u64().is_some_and(|t| t >= 2)
    });
    let last = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(last.contains("Herdr2 Pair automatic notice"), "{last}");
    assert!(last.contains("not a new user request or authorization"), "{last}");
    assert!(last.contains("<h2-pair event=\"bound\""), "notice turn must receive full binding rules: {last}");

    // Next real user turn gets the compact anchor and never repeats the automatic notice.
    s.json(&["send", "--wait", &main_a, "continue the task"]);
    let next = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(next.contains("<h2-pair sub="), "{next}");
    assert!(!next.contains("event=\"bound\""), "{next}");
    assert!(!next.contains("Herdr2 Pair automatic notice"), "{next}");
    assert!(!s.json(&["pair", "status", "--main", &main_a])["binding"]["activeDispatchId"].is_string());

    // Binding while an ACP main is idle must not auto-start a turn.
    let idle = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("idle ACP main ready", || get(&s, &idle)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&["pair", "bind", "--kind", "acp", "--main", &idle, "--agent", "fake", "--lazy", "--sandbox", "false"]);
    assert_eq!(
        get(&s, &idle)["inbox_len"].as_u64().unwrap_or(0),
        0,
        "idle ACP bind must not queue an automatic notice"
    );
    let idle_last = s.json(&["read", "--last", &idle])["text"].as_str().unwrap().to_owned();
    assert!(!idle_last.contains("Herdr2 Pair automatic notice"), "{idle_last}");

    // Unbinding before the queued notice runs cancels the stale notice.
    let blocked = run_fake(&s, &["--cwd", repo_str, "--prompt", "HOLD"]);
    wait_until("blocked ACP main working", || get(&s, &blocked)["status"]["state"] == "working");
    s.json(&["pair", "bind", "--kind", "acp", "--main", &blocked, "--agent", "fake", "--lazy", "--sandbox", "false"]);
    wait_until("queued notice before unbind", || {
        get(&s, &blocked)["inbox"].as_array().is_some_and(|items| items.iter().any(|item| item["from"] == "pair"))
    });
    s.json(&["pair", "unbind", "--main", &blocked]);
    assert_eq!(
        get(&s, &blocked)["inbox_len"].as_u64().unwrap_or(0),
        0,
        "unbind must remove the undelivered automatic notice"
    );
    s.json(&["interrupt", &blocked]);
    wait_until("blocked ACP main idle after interrupt", || {
        let g = get(&s, &blocked);
        g["status"]["state"] == "idle" && g["inbox_len"].as_u64().unwrap_or(0) == 0
    });
    let blocked_hist = s.json(&["read", "--lines", "100", &blocked])["text"].as_str().unwrap().to_owned();
    assert!(!blocked_hist.contains("Herdr2 Pair automatic notice"), "{blocked_hist}");
}

#[test]
fn pair_live_worktree_context_follows_pending_candidate() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("live-context");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--cwd", repo.to_str().unwrap(), "--prompt", "hello"]);
    wait_until("main agent ready", || get(&s, &main)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let pending = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "--title",
        "Update greeting",
        "SH:echo secret >> hello.txt",
    ]);
    assert_eq!(pending["status"], "pending", "{pending}");
    let prompt = || {
        s.json(&["send", "--wait", &main, "current changes"]);
        s.json(&["read", "--last", &main])["text"].as_str().unwrap().to_owned()
    };
    let response = prompt();
    let text = response.split_once("<h2-worktrees>").expect("worktree summary").1;
    assert!(text.contains("</h2-worktrees>") && text.contains("hello.txt") && text.contains("pending"), "{text}");
    assert!(text.contains(pending["candidate"]["commit"].as_str().unwrap()) && !text.contains("secret"), "{text}");
    let late = std::path::Path::new(pending["worktree"].as_str().unwrap()).join("late.txt");
    std::fs::write(&late, "after verification").unwrap();
    let patch = s.json(&["pair", "diff", "--main", &main, "--live"]);
    assert!(patch["patch"].as_str().unwrap().contains("after verification"), "{patch}");
    let frozen = s.json(&["pair", "diff", "--main", &main]);
    assert!(!frozen["patch"].as_str().unwrap().contains("late.txt"), "{frozen}");
    assert_eq!(frozen["postRef"], pending["candidate"]["commit"]);
    std::fs::remove_file(late).unwrap();
    s.json(&["pair", "merge", "--main", &main]);
    assert!(!s.h2(&["pair", "diff", "--main", &main, "--live"]).status.success());
    assert!(!prompt().contains("<h2-worktrees>"));
}

#[test]
fn pair_acp_per_turn_injection_preserves_clean_ui_and_survives_compact_clear_and_unbind() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-inject-acp");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "hello"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));

    let bound = s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main_a,
        "--agent",
        "fake",
        "--model",
        "gpt-test-1",
        "--sandbox",
        "false",
    ]);
    let sub_1 = bound["subAddr"].as_str().unwrap().to_owned();

    // 1. First turn after bind: receives FULL `<h2-pair event="bound" ...>` onboarding spec on the wire,
    //    while UI transcript `Entry::User` stays 100% clean!
    s.json(&["send", "--wait", &main_a, "implement auth middleware"]);
    let r1 = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(r1.contains("<h2-pair event=\"bound\""), "expected full bound spec on Turn 2: {r1}");
    assert!(r1.contains("DELEGATION GATE"), "expected delegation gate in full spec: {r1}");

    let tr = rpc_ok(&s, "agent.read", serde_json::json!({ "agent": main_a, "json_entries": true }));
    if let Some(entries) = tr["entries"].as_array() {
        for entry in entries {
            if entry["kind"] == "user" {
                let user_txt = entry["text"].as_str().unwrap_or("");
                assert!(
                    !user_txt.contains("<h2-pair"),
                    "UI Entry::User must stay clean of hidden pair tags: {user_txt}"
                );
            }
        }
    }
    // Also verify on-disk transcript JSONL user entries directly.
    let tr_file = s.root.join("state/herdr2/test/transcripts").join(format!("{main_a}.jsonl"));
    if tr_file.is_file() {
        for line in std::fs::read_to_string(&tr_file).unwrap().lines() {
            if let Ok(val) = serde_json::from_str::<Value>(line)
                && (val["kind"] == "user" || val["type"] == "user")
            {
                let user_txt = val["text"].as_str().unwrap_or("");
                assert!(
                    !user_txt.contains("<h2-pair"),
                    "disk Entry::User must stay clean of hidden pair tags: {user_txt}"
                );
            }
        }
    }

    // 2. Subsequent turns: every turn receives the compact per-turn micro-anchor (`<h2-pair sub=...>`),
    //    never forgetting the paired sub-agent in long conversations!
    s.json(&["send", "--wait", &main_a, "check edge cases"]);
    let r2 = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(r2.contains(&format!("<h2-pair sub=\"{sub_1}\"")), "expected micro-anchor on Turn 3: {r2}");
    assert!(!r2.contains("event=\"bound\""), "subsequent turn should send compact micro-anchor, not full spec: {r2}");

    // 3. `/compact` command: does not inject into `/compact` itself, and re-injects full spec on the next turn!
    s.json(&["send", "--wait", &main_a, "/compact"]);
    let r_compact = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(!r_compact.contains("<h2-pair"), "must not inject into /compact slash command itself: {r_compact}");

    s.json(&["send", "--wait", &main_a, "continue after compact"]);
    let r_after_compact = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(
        r_after_compact.contains("<h2-pair event=\"bound\""),
        "expected full Pair re-hydration after /compact: {r_after_compact}"
    );
    // `/compact` keeps the existing warm sub-agent alive!
    assert_eq!(get(&s, &sub_1)["state"], "live");

    // 4. `/clear` command: resets stale sub-agent (`sub_1` terminated) AND re-injects full spec on the next turn!
    s.json(&["send", "--wait", &main_a, "/clear"]);
    wait_until("stale sub-agent killed on /clear", || get(&s, &sub_1)["state"] == "finished");

    s.json(&["send", "--wait", &main_a, "fresh topic after clear"]);
    let r_after_clear = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(
        r_after_clear.contains("<h2-pair event=\"bound\""),
        "expected full Pair spec after /clear: {r_after_clear}"
    );

    // 5. `unbind`: injects one-shot `<h2-pair event="unbound">` on the next turn, then goes completely silent.
    s.json(&["pair", "unbind", "--main", &main_a]);
    s.json(&["send", "--wait", &main_a, "turn right after unbind"]);
    let r_unbound = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(r_unbound.contains("<h2-pair event=\"unbound\">"), "expected one-shot unbound notice: {r_unbound}");

    s.json(&["send", "--wait", &main_a, "second turn after unbind"]);
    let r_silent = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(!r_silent.contains("<h2-pair"), "expected zero pair tags after unbound notice consumed: {r_silent}");
}

#[test]
fn pair_cli_hooks_inject_invisible_context_across_claude_codex_agy_and_support_stdin_dispatch() {
    use std::io::Write as _;
    use std::process::Stdio;

    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-cli-hooks");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    let bound = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
    let sub_a = bound["subAddr"].as_str().unwrap().to_owned();

    let run_hook = |source: &str, extra_args: &[&str], payload: Value| -> Value {
        let mut cmd = s.cmd();
        cmd.env("H2_TERMINAL_ID", &main_t)
            .args(["checkpoint", "hook", "--source", source])
            .args(extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "hook failed: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    };

    let helper = || {
        run_hook(
            "codex",
            &["--phase", "pre"],
            serde_json::json!({"session_id":"title-helper","prompt":"Generate a concise, single-line task title for this plan"}),
        )
    };
    assert!(helper().get("hookSpecificOutput").is_none());

    // 1. Claude Code `UserPromptSubmit` hook (`phase=pre`): Turn 1 gets full spec in `hookSpecificOutput.additionalContext`.
    let h1 =
        run_hook("claude", &["--phase", "pre"], serde_json::json!({ "session_id": "sid-1", "prompt": "继续聊下方案" }));
    let ctx1 = h1["hookSpecificOutput"]["additionalContext"].as_str().expect("claude additionalContext");
    assert_eq!(h1["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
    assert!(ctx1.contains("<h2-pair event=\"bound\""), "{ctx1}");
    assert!(ctx1.contains("h2 pair dispatch --stdin"), "{ctx1}");
    assert!(ctx1.contains("Planning alone authorizes no edits"), "{ctx1}");

    assert!(helper().get("hookSpecificOutput").is_none());

    // 2. Codex CLI `UserPromptSubmit` hook (`phase=pre`, same `sid-1`): Turn 2 gets compact per-turn micro-anchor!
    let h2 = run_hook(
        "codex",
        &["--phase", "pre"],
        serde_json::json!({ "session_id": "sid-1", "prompt": "按这个方案开始实现" }),
    );
    let ctx2 = h2["hookSpecificOutput"]["additionalContext"].as_str().expect("codex additionalContext");
    assert!(ctx2.contains(&format!("<h2-pair sub=\"{sub_a}\"")), "{ctx2}");
    assert!(
        ctx2.contains("dispatch the first small, independently verifiable slice")
            && ctx2.contains("h2 pair dispatch --no-wait --stdin"),
        "{ctx2}"
    );
    assert!(!ctx2.contains("event=\"bound\""), "Turn 2 should emit compact micro-anchor: {ctx2}");

    // 3. Antigravity (`agy`) `PreInvocation` hook with a new conversationId (`sid-2`, simulating `/clear`):
    //    resets stale sub-agent `sub_a` AND emits full spec inside `injectSteps[0].systemMessage.systemMessage`
    //    with NO `user_markdown` (100% invisible on terminal screen).
    let h3 = run_hook(
        "agy",
        &["--event", "PreInvocation"],
        serde_json::json!({ "conversationId": "sid-2", "lastUserInput": "new topic" }),
    );
    let sys_msg = h3["injectSteps"][0]["systemMessage"]["systemMessage"].as_str().expect("agy systemMessage");
    assert!(
        h3["injectSteps"][0]["systemMessage"].get("metadata").is_none(),
        "must omit user_markdown for silent injection"
    );
    assert!(sys_msg.contains("<h2-pair event=\"bound\""), "{sys_msg}");
    wait_until("old sub-agent recycled on CLI session change", || get(&s, &sub_a)["state"] == "finished");

    // 4. Test `h2 pair dispatch --stdin` with multi-line unescaped shell content (`$VAR`, backticks, quotes).
    let mut disp = s.cmd();
    disp.env("H2_TERMINAL_ID", &main_t)
        .args([
            "--json",
            "pair",
            "dispatch",
            "--stdin",
            "--files",
            "hello.txt",
            "--verify",
            "grep -q 'via-stdin' hello.txt",
            "--sync-context",
            "false",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = disp.spawn().unwrap();
    child.stdin.as_mut().unwrap().write_all(b"SH:echo 'via-stdin' >> hello.txt\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "stdin dispatch failed: {}", String::from_utf8_lossy(&out.stderr));
    let dj: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(dj["status"], "pending", "{dj}");
    assert!(dj["verify"].is_null());

    // 5. DeepSeek Harness (`dsh-tui`) PTY launch splices `--patch <hooks_dir>/dsh-herdr2.patch.yml`
    //    and its generated `dsh-herdr2-pair.mjs` plugin resolves per-turn Pair context cleanly
    //    (deduplicating across tool steps within the same turn while refreshing on each new turn).
    let bin_dir = s.root.join("mock-cli-bin");
    let dsh_bin = bin_dir.join("dsh-tui");
    std::fs::write(&dsh_bin, "#!/bin/sh\nsleep 60\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dsh_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let dsh_term = rpc_ok(
        &s,
        "terminal.run",
        serde_json::json!({
            "cwd": repo_str,
            "argv": [dsh_bin.display().to_string(), repo_str],
        }),
    );
    let dsh_t = dsh_term["address"].as_str().or_else(|| dsh_term["terminal"]["address"].as_str()).unwrap().to_owned();
    let dsh_info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": dsh_t }));
    let dsh_argv: Vec<String> =
        dsh_info["argv"].as_array().unwrap().iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    assert_eq!(dsh_argv.get(1).map(String::as_str), Some("--patch"), "expected leading --patch flag: {dsh_argv:?}");
    assert!(
        dsh_argv.get(2).is_some_and(|p| p.ends_with("dsh-herdr2.patch.yml")),
        "expected dsh-herdr2.patch.yml path: {dsh_argv:?}"
    );

    let dsh_bound =
        s.json(&["pair", "bind", "--kind", "acp", "--main", &dsh_t, "--agent", "fake", "--sandbox", "false"]);
    let dsh_sub = dsh_bound["subAddr"].as_str().unwrap().to_owned();

    let h_dsh_1 = {
        let mut cmd = s.cmd();
        cmd.env("H2_TERMINAL_ID", &dsh_t)
            .args(["checkpoint", "hook", "--source", "dsh", "--phase", "pre"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(b"{\"session_id\":\"dsh-sid-1\",\"turn\":1}").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let dsh_ctx_1 = h_dsh_1["hookSpecificOutput"]["additionalContext"].as_str().expect("dsh turn 1 context");
    assert!(dsh_ctx_1.contains("<h2-pair event=\"bound\""), "{dsh_ctx_1}");

    let h_dsh_2 = {
        let mut cmd = s.cmd();
        cmd.env("H2_TERMINAL_ID", &dsh_t)
            .args(["checkpoint", "hook", "--source", "dsh", "--phase", "pre"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(b"{\"session_id\":\"dsh-sid-1\",\"turn\":2}").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let dsh_ctx_2 = h_dsh_2["hookSpecificOutput"]["additionalContext"].as_str().expect("dsh turn 2 context");
    assert!(dsh_ctx_2.contains(&format!("<h2-pair sub=\"{dsh_sub}\"")), "{dsh_ctx_2}");
}

#[test]
fn pair_async_dispatch_timeout_interrupt_verify_failed_breaker_and_scope_audit() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-guardrails");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    // 1. Explicit `--lazy` bind defers spawn (`subAddr: null`), then `--no-wait` async dispatch
    //    settles cleanly in the background (`status == "done"`, `postRef` captured, `pair.status == "ready"`).
    let lazy_bound = s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main_t,
        "--agent",
        "fake",
        "--sandbox",
        "false",
        "--lazy",
    ]);
    assert!(lazy_bound["subAddr"].is_null(), "expected lazy bind subAddr=null: {lazy_bound}");

    let d_async = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--no-wait",
        "--sync-context",
        "false",
        "--verify",
        "grep -q 'async-ok' async.txt",
        &format!("SH:printf 'async-ok\\n' > async.txt && touch {0}/ready; for i in $(seq 1 100); do test -e {0}/finish && break; sleep 0.1; done", s.root.display()),
    ]);
    assert_eq!(d_async["status"], "dispatching", "{d_async}");
    let async_id = d_async["dispatchId"].as_str().unwrap().to_owned();

    wait_until("in-flight worker edit", || s.root.join("ready").exists());
    let live = s.json(&["pair", "diff", "--main", &main_t, "--live", "--id", &async_id, "--path", "async.txt"]);
    assert_eq!(live["live"], true, "{live}");
    assert_eq!(live["dispatchId"], async_id);
    assert!(live["patch"].as_str().unwrap().contains("+async-ok"), "{live}");
    assert!(!repo_dir.join("async.txt").exists());
    assert!(!s.h2(&["pair", "diff", "--main", &main_t, "--live", "--id", "dp_old"]).status.success());
    std::fs::write(s.root.join("finish"), "").unwrap();

    wait_until("async dispatch settles to ready", || {
        let st = s.json(&["pair", "status", "--main", &main_t]);
        st["binding"]["status"] == "ready"
            && st["binding"]["history"]
                .as_array()
                .is_some_and(|h| h.iter().any(|r| r["id"] == async_id && r["status"] == "pending"))
    });
    let st_settled = s.json(&["pair", "status", "--main", &main_t]);
    let async_rec = st_settled["binding"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == async_id)
        .expect("settled async record");
    assert!(async_rec["candidate"]["commit"].is_string(), "async dispatch must capture postRef: {async_rec}");
    assert!(async_rec["verify"].is_null());

    s.json(&["pair", "rollback", "--main", &main_t]);
    // 2. A failed worker check reports `status == "verify_failed"` (NOT `"done"`), audits `unhintedFiles`,
    //    and trips the 2-round rework circuit-breaker (`circuitBreakerTripped == true`) on failure #2.
    let f1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "exit 1",
        "--sync-context",
        "false",
        &reported("USAGE:4096/200000\nSH:printf 'rogue\\n' > unhinted.txt", "failed"),
    ]);
    assert_eq!(f1["status"], "verify_failed", "{f1}");
    assert_eq!(f1["consecutiveFailures"], 1, "{f1}");
    assert_eq!(f1["circuitBreakerTripped"], false, "{f1}");
    assert_eq!(f1["unhintedFiles"], serde_json::json!(["unhinted.txt"]), "{f1}");
    assert_eq!(f1["usage"]["contextUsed"], 4096, "{f1}");
    assert_eq!(f1["usage"]["deltaContextTokens"], 4096, "{f1}");

    let f2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "exit 2",
        "--sync-context",
        "false",
        &reported("ping-fail-2", "failed"),
    ]);
    assert_eq!(f2["status"], "verify_failed", "{f2}");
    assert!(f2["summary"].as_str().unwrap().contains("refs/herdr2/recovery/"), "{f2}");
    assert_eq!(f2["consecutiveFailures"], 2, "{f2}");
    assert_eq!(f2["circuitBreakerTripped"], true, "{f2}");
    assert!(f2["summary"].as_str().unwrap_or("").contains("CIRCUIT BREAKER"), "{f2}");

    // 3. Timed-out dispatch actively interrupts the sub-agent (`session/cancel`) so it settles back to idle
    //    instead of running `sleep 25 && touch late.txt` in the background.
    let sub_addr = f2["subAddr"].as_str().unwrap().to_owned();
    let d_to = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--timeout",
        "0.5",
        "--sync-context",
        "false",
        "SH:sleep 25 && printf 'late\\n' > late.txt",
    ]);
    assert_eq!(d_to["status"], "timeout", "{d_to}");
    wait_until("timed-out sub-agent interrupted back to idle", || {
        let info = get(&s, &sub_addr);
        info["status"]["state"] == "idle" || info["state"] == "finished"
    });
    assert!(!repo_dir.join("late.txt").exists(), "interrupted sub-agent must not execute post-sleep write");
}

fn configure_fake_presets_with_reviewer(s: &Session, plan: &std::path::Path) {
    let parts: Vec<String> = fake_acp_spec().split_whitespace().map(|p| format!("{p:?}")).collect();
    let rev_spec = format!("python3 {} --review-plan {}", fake_acp_path(), plan.display());
    let rev_parts: Vec<String> = rev_spec.split_whitespace().map(|p| format!("{p:?}")).collect();
    let conf_dir = s.root.join("config/herdr2");
    std::fs::create_dir_all(&conf_dir).unwrap();
    std::fs::write(
        conf_dir.join("config.toml"),
        format!("[agents]\nfake = [{}]\nfakerev = [{}]\n", parts.join(", "), rev_parts.join(", ")),
    )
    .unwrap();
}

#[test]
fn independent_verify_mode_pass_env_sections_and_rework_persistence() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo-iv-pass");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);

    let verify = "if env | grep -Eq '^(H2_PAIR_|H2_TERMINAL_|H2_AGENT_ID=|H2_SESSION=|H2_SCOPE=|H2_BIN=)'; then echo LEAKED_ENV; exit 41; else echo verify-clean; fi";
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "--verify",
        verify,
        "--verify-mode",
        "independent",
        "SH:echo independent-ok >> hello.txt",
    ]);
    assert_eq!(d["status"], "pending", "{d}");
    let v = &d["verify"];
    assert_eq!(v["ok"], true, "{d}");
    assert_eq!(v["reason"], "passed", "{d}");
    assert_eq!(v["exitCode"], 0, "{d}");
    assert_eq!(v["verifiedCommit"], d["candidate"]["commit"], "{d}");
    assert_eq!(v["cmd"], verify, "{d}");
    let output = v["output"].as_str().unwrap_or("");
    assert!(output.contains("verify-clean") && !output.contains("LEAKED_ENV"), "{d}");
    assert!(v["durationMs"].is_u64(), "{d}");
    let id = d["dispatchId"].as_str().unwrap();

    let verify_view = s.json(&["pair", "result", "--main", &main, "--id", id, "--section", "verify"]);
    assert_eq!(verify_view["verify"], *v, "{verify_view}");
    assert_eq!(verify_view["verifyMode"], "independent", "{verify_view}");
    let summary_view = s.json(&["pair", "result", "--main", &main, "--id", id, "--section", "summary"]);
    assert_eq!(summary_view["verifyMode"], "independent", "{summary_view}");
    let indep = &summary_view["acceptance"]["checks"]["independentVerify"];
    assert_eq!(indep["kind"], "core_executed", "{summary_view}");
    assert_eq!(indep["ok"], true, "{summary_view}");
    assert_eq!(indep["exitCode"], 0, "{summary_view}");
    assert!(indep["durationMs"].is_u64(), "{summary_view}");
    // Default worker mode still does not execute the command.
    assert_eq!(
        s.json(&["pair", "status", "--compact", "--main", &main])["binding"]["latest"]["verifyMode"],
        "independent"
    );

    // Rework round without --verify-mode inherits the task's independent policy.
    s.json(&["pair", "reject", "--main", &main, "--id", id]);
    let rework = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "--verify",
        "echo rework-verify",
        "SH:echo independent-rework >> hello.txt",
    ]);
    assert_eq!(rework["status"], "pending", "{rework}");
    assert_eq!(rework["verify"]["ok"], true, "{rework}");
    assert_eq!(rework["verify"]["reason"], "passed", "{rework}");
    assert!(rework["verify"]["output"].as_str().unwrap_or("").contains("rework-verify"), "{rework}");
}

#[test]
fn independent_verify_failure_settles_verify_failed_and_skips_reviewer() {
    let s = Session::new();
    let plan = s.root.join("iv-plan.json");
    std::fs::write(&plan, r#"[{"verdict":"approved","summary":"must not run"}]"#).unwrap();
    configure_fake_presets_with_reviewer(&s, &plan);
    let repo = s.root.join("repo-iv-fail");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let bound = s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--reviewer-kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--reviewer",
        "fakerev",
        "--sandbox",
        "false",
    ]);
    assert_eq!(bound["spec"]["reviewer"]["agent"], "fakerev", "{bound}");

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "--verify",
        "echo verify-broke >&2; exit 7",
        "--verify-mode",
        "independent",
        "SH:echo failed-work >> hello.txt",
    ]);
    assert_eq!(d["status"], "verify_failed", "{d}");
    let v = &d["verify"];
    assert_eq!(v["ok"], false, "{d}");
    assert_eq!(v["reason"], "failed", "{d}");
    assert_eq!(v["exitCode"], 7, "{d}");
    assert!(v["output"].as_str().unwrap_or("").contains("verify-broke"), "{d}");
    assert!(d["review"].is_null(), "{d}");
    assert!(d["reviewSkippedReason"].is_null(), "{d}");
    assert!(d["summary"].as_str().unwrap_or("").contains("verify_failed (independent verify: failed, exit 7)"), "{d}");
    let log = std::path::PathBuf::from(format!("{}.log", plan.display()));
    assert!(!std::fs::read_to_string(&log).is_ok_and(|t| !t.trim().is_empty()), "reviewer must not run");
    let id = d["dispatchId"].as_str().unwrap();
    let verify_view = s.json(&["pair", "result", "--main", &main, "--id", id, "--section", "verify"]);
    assert_eq!(verify_view["verify"]["exitCode"], 7, "{verify_view}");
    assert_eq!(verify_view["verify"]["ok"], false, "{verify_view}");
    let summary_view = s.json(&["pair", "result", "--main", &main, "--id", id, "--section", "summary"]);
    assert_eq!(summary_view["acceptance"]["checks"]["independentVerify"]["ok"], false, "{summary_view}");
    assert_eq!(summary_view["acceptance"]["checks"]["independentVerify"]["reason"], "failed", "{summary_view}");
}

#[test]
fn independent_verify_detects_post_verify_workspace_drift() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo-iv-drift");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "--verify",
        "printf 'dirty\\n' >> hello.txt && touch verify-dirty.txt",
        "--verify-mode",
        "independent",
        "SH:echo clean >> hello.txt",
    ]);
    assert_eq!(d["status"], "workspace_changed", "{d}");
    let v = &d["verify"];
    assert_eq!(v["ok"], false, "{d}");
    assert_eq!(v["reason"], "workspace_changed", "{d}");
    let changed = v["changedFiles"].as_array().cloned().unwrap_or_default();
    assert!(changed.contains(&Value::from("hello.txt")), "{d}");
    assert!(changed.contains(&Value::from("verify-dirty.txt")), "{d}");
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
}

#[test]
fn independent_verify_timeout_and_both_mode_gate() {
    let mut s = Session::new();
    s.env.push(("H2_PAIR_VERIFY_TIMEOUT_SECS".into(), "1".into()));
    configure_fake_preset(&s);
    let repo = s.root.join("repo-iv-timeout");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let started = std::time::Instant::now();
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "--verify",
        "echo before-timeout; sleep 30; echo after-timeout",
        "--verify-mode",
        "independent",
        "SH:echo timeout-work >> hello.txt",
    ]);
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "timeout was not enforced");
    assert_eq!(d["status"], "verify_failed", "{d}");
    let v = &d["verify"];
    assert_eq!(v["reason"], "timeout", "{d}");
    assert_eq!(v["ok"], false, "{d}");
    assert!(v["exitCode"].is_null(), "{d}");
    let output = v["output"].as_str().unwrap_or("");
    assert!(output.contains("before-timeout") && output.contains("timed out"), "{d}");

    // Both mode requires a passed workerCheck before running the independent command.
    let missing = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "--verify",
        "touch verify-ran",
        "--verify-mode",
        "both",
        "SH:echo both-missing >> hello.txt",
    ]);
    assert_eq!(missing["status"], "verify_failed", "{missing}");
    assert!(missing["verify"].is_null(), "{missing}");
    let dir = std::path::Path::new(missing["worktree"].as_str().unwrap());
    assert!(!dir.join("verify-ran").exists(), "independent verify must not run without workerCheck passed");

    let failed = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "--verify",
        "touch verify-ran",
        "--verify-mode",
        "both",
        &reported("SH:echo both-failed >> hello.txt", "failed"),
    ]);
    assert_eq!(failed["status"], "verify_failed", "{failed}");
    assert!(failed["verify"].is_null(), "{failed}");
    assert!(!dir.join("verify-ran").exists());

    let passed = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "--verify",
        "echo both-independent-ok",
        "--verify-mode",
        "both",
        &reported("SH:echo both-pass >> hello.txt", "passed"),
    ]);
    assert_eq!(passed["status"], "pending", "{passed}");
    assert_eq!(passed["workerCheck"]["status"], "passed", "{passed}");
    assert_eq!(passed["verify"]["ok"], true, "{passed}");
    assert!(passed["verify"]["output"].as_str().unwrap_or("").contains("both-independent-ok"), "{passed}");
}

#[test]
fn verify_mode_cli_validation_rejects_missing_command() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo-iv-validate");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    for mode in ["independent", "both"] {
        let (_, err) = s.err(&["--json", "pair", "dispatch", "--main", &main, "--verify-mode", mode, "SH:true"]);
        assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
        let (_, err) = s.err(&[
            "--json",
            "pair",
            "dispatch",
            "--main",
            &main,
            "--verify-mode",
            mode,
            "--verify",
            "   ",
            "SH:true",
        ]);
        assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    }
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "--verify-mode",
        "worker",
        "SH:echo ok > worker-mode.txt",
    ]);
    assert_eq!(d["status"], "pending", "{d}");
    assert!(d["verify"].is_null(), "{d}");
}

#[path = "pair/attempts.rs"]
mod attempts;
#[path = "pair/branch_delivery.rs"]
mod branch_delivery;
#[path = "pair/cli.rs"]
mod cli;
#[path = "pair/harness.rs"]
mod harness;
#[path = "pair/integration.rs"]
mod integration;

#[path = "pair/lifecycle.rs"]
mod lifecycle;
#[path = "pair/steer.rs"]
mod steer;

#[path = "pair/insights.rs"]
mod insights;

#[path = "pair/codex_hooks.rs"]
mod codex_hooks;

#[path = "pair/async_notice.rs"]
mod async_notice;

#[path = "pair/receipt_channel.rs"]
mod receipt_channel;

#[path = "pair/mailbox.rs"]
mod mailbox;

#[path = "pair/diff_view.rs"]
mod diff_view;
