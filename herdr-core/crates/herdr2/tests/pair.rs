mod common;

use common::*;
use serde_json::Value;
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
    let bound = s.json(&["pair", "bind", "--main", &main_t]);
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
    assert!(d1["worktree"].as_str().is_some_and(|w| w.contains("pair/worktrees/")), "{d1}");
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
    assert_eq!(d1["verify"]["ok"], true, "{d1}");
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
    assert!(d2["patchFile"].as_str().unwrap_or("").ends_with(".patch"), "{d2}");
    // Fresh HEAD at the new task boundary: dispatch #2 pinned against the merged dispatch #1.
    assert_eq!(d2["candidate"]["baseCommit"], m1["landedCommit"], "{d2}");

    // 6. Inspect filtered diff, integrate, then roll the second dispatch back (v2 revert of
    //    the landed candidate commit: reverses only `second-pass`, keeping dispatch #1's
    //    `from-sub` edit intact).
    std::fs::write(d2["patchFile"].as_str().unwrap(), "tampered preview").unwrap();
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

    // Launch an ACP Main Agent (`a*`) with built-in `h2 mcp` enabled.
    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));

    // Main ACP agent binds its sub-agent through MCP `h2_pair`.
    let bind_call = format!(
        "MCP_CALL:h2_pair:{}",
        serde_json::json!({
            "action": "bind",
            "agent": "fake",
            "sandbox": false,
            "auto_sync_context": false,
        })
    );
    s.json(&["send", "--wait", &main_a, &bind_call]);
    let st = s.json(&["pair", "status", "--main", &main_a]);
    assert_eq!(st["bound"], true, "{st}");
    assert_eq!(st["binding"]["spec"]["agent"], "fake", "{st}");

    // Main ACP agent delegates coding work through MCP `h2_pair(action="dispatch")`.
    let dispatch_call = format!(
        "MCP_CALL:h2_pair:{}",
        serde_json::json!({
            "action": "dispatch",
            "task": "SH:echo via-mcp >> hello.txt",
            "files_hint": ["hello.txt"],
            "verify_cmd": "grep -q via-mcp hello.txt",
        })
    );
    s.json(&["send", "--wait", &main_a, &dispatch_call]);
    let reply = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(reply.contains("via-mcp") && reply.contains("\"ok\": true"), "unexpected MCP dispatch output: {reply}");

    let st_after = s.json(&["pair", "status", "--main", &main_a]);
    let sub_a = st_after["binding"]["subAddr"].as_str().unwrap().to_owned();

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

    let bound = s.json(&["pair", "bind", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);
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
    let bound2 = s.json(&["pair", "bind", "--main", &main_a2, "--agent", "fake", "--sandbox", "false"]);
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
    let bound3 = s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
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
    s.json(&["pair", "config-set", "--agent", "fake", "--sandbox", "false", "--auto-bind", "true"]);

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
fn pair_live_worktree_context_follows_pending_candidate() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("live-context");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--cwd", repo.to_str().unwrap(), "--prompt", "hello"]);
    wait_until("main agent ready", || get(&s, &main)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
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

    let bound =
        s.json(&["pair", "bind", "--main", &main_a, "--agent", "fake", "--model", "gpt-test-1", "--sandbox", "false"]);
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
    let bound = s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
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

    // 1. Claude Code `UserPromptSubmit` hook (`phase=pre`): Turn 1 gets full spec in `hookSpecificOutput.additionalContext`.
    let h1 = run_hook(
        "claude",
        &["--phase", "pre"],
        serde_json::json!({ "session_id": "sid-1", "prompt": "implement feature X" }),
    );
    let ctx1 = h1["hookSpecificOutput"]["additionalContext"].as_str().expect("claude additionalContext");
    assert_eq!(h1["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
    assert!(ctx1.contains("<h2-pair event=\"bound\""), "{ctx1}");
    assert!(ctx1.contains("h2 pair dispatch --stdin"), "{ctx1}");

    // 2. Codex CLI `UserPromptSubmit` hook (`phase=pre`, same `sid-1`): Turn 2 gets compact per-turn micro-anchor!
    let h2 = run_hook(
        "codex",
        &["--phase", "pre"],
        serde_json::json!({ "session_id": "sid-1", "prompt": "add unit tests" }),
    );
    let ctx2 = h2["hookSpecificOutput"]["additionalContext"].as_str().expect("codex additionalContext");
    assert!(ctx2.contains(&format!("<h2-pair sub=\"{sub_a}\"")), "{ctx2}");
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
    assert_eq!(dj["verify"]["ok"], true, "{dj}");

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

    let dsh_bound = s.json(&["pair", "bind", "--main", &dsh_t, "--agent", "fake", "--sandbox", "false"]);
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
    let lazy_bound = s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false", "--lazy"]);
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
    assert_eq!(async_rec["verify"]["ok"], true, "async dispatch must run verify_cmd: {async_rec}");

    s.json(&["pair", "rollback", "--main", &main_t]);
    // 2. Failing `verify_cmd` reports `status == "verify_failed"` (NOT `"done"`), audits `unhintedFiles`,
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
        "USAGE:4096/200000\nSH:printf 'rogue\\n' > unhinted.txt",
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
        "ping-fail-2",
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

#[test]
fn pair_surgical_rollback_preserves_staged_and_unrelated_edits_conflict_guard_and_ref_gc() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-surgical-rb");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // Workspace-scoped default override in `pair.json`.
    let cfg_ws = s.json(&[
        "pair",
        "config-set",
        "--workspace",
        repo_str,
        "--agent",
        "fake",
        "--model",
        "ws-model-v1",
        "--sandbox",
        "false",
    ]);
    assert!(!cfg_ws["workspaces"].as_object().unwrap().is_empty(), "{cfg_ws}");

    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    let bound = s.json(&["pair", "bind", "--main", &main_t]);
    assert_eq!(bound["spec"]["model"], "ws-model-v1", "workspace default must win: {bound}");

    // Stage `staged.txt` in `.git/index` BEFORE dispatch.
    std::fs::write(repo_dir.join("staged.txt"), "keep-staged\n").unwrap();
    let git_add = Command::new("git").args(["add", "staged.txt"]).current_dir(&repo_dir).output().unwrap();
    assert!(git_add.status.success());

    // Sub-agent mutates `hello.txt` and creates `sub_only.txt`, exporting a real scoped patch.
    let sub_patch_1 = write_sub_patch_script(
        &s,
        "sub-surgical-1.sh",
        "printf 'sub-line\\n' >> hello.txt && printf 'temp\\n' > sub_only.txt",
        "hello.txt,sub_only.txt",
    );
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        &format!("SH:{}", sub_patch_1.display()),
    ]);
    assert_eq!(d1["status"], "pending");
    let wt = std::path::Path::new(d1["worktree"].as_str().unwrap());
    assert!(wt.join("sub_only.txt").exists());
    assert!(!repo_dir.join("sub_only.txt").exists());
    let pv = s.json(&["pair", "rollback", "--main", &main_t, "--dry-run"]);
    assert_eq!(pv["status"], "dry_run");
    assert_eq!(pv["affectedFiles"].as_array().unwrap().len(), 2);
    assert!(wt.exists());
    assert!(!s.h2(&["pair", "merge", "--main", &main_t, "--candidate", "abc"]).status.success());
    let conflict = repo_dir.join("hello.txt");
    std::fs::write(&conflict, "manual changes\n").unwrap();
    let refusal = s.json(&["pair", "merge", "--main", &main_t]);
    assert_eq!(refusal["status"], "manual_required", "{refusal}");
    assert_eq!(std::fs::read_to_string(&conflict).unwrap(), "manual changes\n");
    assert!(wt.exists());
    std::fs::write(&conflict, "initial\n").unwrap();
    let merged = s.json(&["pair", "merge", "--main", &main_t]);
    assert!(merged["landedCommit"].is_null());
    assert!(wt.is_dir());
    assert_eq!(merged["status"], "applied", "{merged}");
    assert_eq!(std::fs::read_to_string(wt.join("staged.txt")).unwrap(), "keep-staged\n");
    assert_eq!(std::fs::read_to_string(conflict).unwrap(), "initial\nsub-line\n");
    let staged = Command::new("git").args(["diff", "--cached", "--name-only"]).current_dir(&repo_dir).output().unwrap();
    assert_eq!(staged.stdout, b"staged.txt\n");
    let preview = s.json(&["pair", "rollback", "--main", &main_t, "--dry-run"]);
    assert_eq!(preview["mode"], "v2-worktree-revert-preview");
    assert!(repo_dir.join("sub_only.txt").exists());
    let rb = s.json(&["pair", "rollback", "--main", &main_t]);
    assert_eq!(rb["mode"], "v2-worktree-revert");
    assert!(!repo_dir.join("sub_only.txt").exists());
    assert_eq!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(), "initial\n");
    assert_eq!(std::fs::read_to_string(repo_dir.join("staged.txt")).unwrap(), "keep-staged\n");
}

#[test]
fn pair_reject_preserves_edits_and_manual_mixed_commit_cannot_be_reverted() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let d = s.json(&["pair", "dispatch", "--main", &main, "SH:echo foo > new.txt"]);
    assert_eq!(d["status"], "pending");
    assert!(!s.h2(&["pair", "dispatch", "--main", &main, "--new-task", "unrelated"]).status.success());
    s.json(&["pair", "reject", "--main", &main]);
    let d2 = s.json(&["pair", "dispatch", "--main", &main, "--verify", "grep foo new.txt", "SH:echo bar >> new.txt"]);
    assert_eq!(d2["status"], "pending", "{d2}");
    assert_eq!(d["worktree"], d2["worktree"]);
    assert!(!s.h2(&["pair", "rollback", "--main", &main, "--id", d["dispatchId"].as_str().unwrap()]).status.success());
    assert!(
        !s.h2(&["pair", "merged", "--main", &main, "--commit", d2["candidate"]["commit"].as_str().unwrap()])
            .status
            .success()
    );
    std::fs::write(repo.join("new.txt"), "foo\nbar\nowner\n").unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=Owner", "-c", "user.email=owner@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["add", "new.txt"]);
    git(&["commit", "-m", "manual"]);
    let head = git(&["rev-parse", "HEAD"]);
    let landed = s.json(&["pair", "merged", "--main", &main, "--commit", &head]);
    assert_eq!(landed["manual"], true, "{landed}");
    assert!(!s.h2(&["pair", "rollback", "--main", &main]).status.success());
    assert_eq!(git(&["rev-parse", "HEAD"]), head);
}

#[test]
fn pair_discard_does_not_depend_on_truncated_display_patch() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-truncated-rb");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    // The sub creates a >2 MiB file and exports it: the saved `.patch` is capped at the 2 MiB
    // safety limit. Discard uses the isolated workspace and does not depend on preview bytes.
    let sub_big =
        write_sub_patch_script(&s, "sub-big.sh", "head -c 3145728 /dev/zero | tr '\\0' 'x' > big.txt", "big.txt");
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        &format!("SH:{}", sub_big.display()),
    ]);
    assert_eq!(d["status"], "pending");
    assert_eq!(d["patchTruncated"], true);
    let wt = std::path::Path::new(d["worktree"].as_str().unwrap());
    assert_eq!(std::fs::metadata(wt.join("big.txt")).unwrap().len(), 3_145_728);
    s.json(&["pair", "rollback", "--main", &main_t]);
    assert!(wt.is_dir());
    assert!(!wt.join("big.txt").exists());
    assert!(!repo_dir.join("big.txt").exists());
}

#[test]
fn pair_uses_whole_isolated_tree_including_edits_after_patch_export() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-ambiguous-rb");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    // The sub exports its scoped patch, THEN another edit lands on the SAME file before Core
    // captures the post snapshot (simulating a user edit inside the dispatch window). The patch
    // no longer reproduces the post state of a touched file: ambiguous -> refuse, no edits.
    let script = s.root.join("sub-ambiguous.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             DID=$(printf '%s\\n' \"$H2_TEST_PROMPT\" | sed -n 's/.*\\[Pair Dispatch \\(dp_[^]]*\\)\\].*/\\1/p' | head -n1)\n\
             \"$H2_BIN\" pair patch record --id \"$DID\" .\n\
             echo sub-edit >> hello.txt\n\
             \"$H2_BIN\" pair patch export --id \"$DID\" --files hello.txt\n\
             echo user-extra >> hello.txt\n",
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        &format!("SH:{}", script.display()),
    ]);
    assert_eq!(d["status"], "pending");
    assert!(d["diffExcerpt"].as_str().unwrap().contains("user-extra"));
    assert_eq!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(), "initial\n");
    std::fs::write(d["patchFile"].as_str().unwrap(), "tampered").unwrap();
    s.json(&["pair", "rollback", "--main", &main_t]);
    assert_eq!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(), "initial\n");
}

#[test]
fn pair_cli_kind_pty_sub_agent_lifecycle_dispatch_diff_rollback_and_approve_bridge() {
    let s = Session::new();
    let repo_dir = s.root.join("repo-cli-sub");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // Write a mock interactive CLI sub-agent script that runs inside a background PTY (`t*`),
    // reads multi-line `<pair-dispatch>` blocks, supports structured JSONL transcript hooks,
    // uncommitted file edits, rollback notice ack, and `[y/n]` confirmation prompts.
    let bin_dir = s.root.join("mock-cli-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let mock_cli_sub = bin_dir.join("mock-cli-sub.sh");
    let transcript_file = s.root.join("cli-sub-transcript.jsonl");
    let script = format!(
        r#"#!/bin/sh
stty -echo 2>/dev/null || true
H2_BIN={h2_bin:?}
TR_FILE={tr_file:?}
printf '\033]7501;state=idle:app=claude\033\\'
while IFS= read -r raw_line; do
  line=$(printf '%s' "$raw_line" | tr -d '\r')
  case "$line" in
    *"[Pair Dispatch"*)
      printf '\033]7501;state=working:app=claude\033\\'
      case "$line" in
        *"CLI_CMD:ask-perm"*)
          rm -f "$TR_FILE"
          printf 'Allow bash write to perm_approved.txt? [y/n]\n'
          printf '\033]7501;state=idle:app=claude\033\\'
          if IFS= read -r raw_ans; then
            ans=$(printf '%s' "$raw_ans" | tr -d '\r')
            printf '\033]7501;state=working:app=claude\033\\'
            if [ "$ans" = "y" ]; then
              printf 'approved-ok\n' > perm_approved.txt
              printf 'Approved and wrote perm_approved.txt\n'
            fi
            printf '\033]7501;state=idle:app=claude\033\\'
          fi
          ;;
        *"CLI_CMD:append-2"*)
          printf 'cli-sub-line-2\n' >> hello.txt
          printf '{{"type":"user","message":{{"role":"user","content":"CLI_CMD:append-2"}}}}\n' >> "$TR_FILE"
          case "$line" in
            *"[Workspace Rollback Notice]"*)
              printf '{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"Ack [Workspace Rollback Notice] and wrote cli-sub-line-2"}}]}}}}\n' >> "$TR_FILE"
              ;;
            *)
              printf '{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"Wrote cli-sub-line-2"}}]}}}}\n' >> "$TR_FILE"
              ;;
          esac
          "$H2_BIN" checkpoint hook --source claude --phase post <<EOF >/dev/null 2>&1 || true
{{"session_id":"cli-sub-sid-1","transcript_path":"$TR_FILE"}}
EOF
          printf '\033]7501;state=idle:app=claude\033\\'
          ;;
        *"CLI_CMD:append-1"*)
          DID=$(printf '%s\n' "$line" | sed -n 's/.*\[Pair Dispatch \(dp_[^]]*\)\].*/\1/p' | head -n1)
          "$H2_BIN" pair patch record --id "$DID" .
          printf 'cli-sub-line-1\n' >> hello.txt
          "$H2_BIN" pair patch export --id "$DID" --files hello.txt
          printf '{{"type":"user","message":{{"role":"user","content":"CLI_CMD:append-1"}}}}\n' >> "$TR_FILE"
          printf '{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"Structured JSONL reply: wrote cli-sub-line-1 (role=%s)"}}],"usage":{{"input_tokens":1400,"output_tokens":95}}}}}}\n' "$H2_PAIR_ROLE" >> "$TR_FILE"
          "$H2_BIN" checkpoint hook --source claude --phase post <<EOF >/dev/null 2>&1 || true
{{"session_id":"cli-sub-sid-1","transcript_path":"$TR_FILE"}}
EOF
          printf 'Terminal tail fallback line 1\n'
          printf '\033]7501;state=idle:app=claude\033\\'
          ;;
      esac
      ;;
  esac
done
"#,
        h2_bin = s.bin.display().to_string(),
        tr_file = transcript_file.display().to_string(),
    );
    std::fs::write(&mock_cli_sub, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock_cli_sub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Dirty uncommitted edit on an unrelated file BEFORE binding/dispatching: must stay intact!
    std::fs::write(repo_dir.join("dirty_local.txt"), "uncommitted-main-work\n").unwrap();

    let main_t = spawn_mock_claude_terminal(&s, repo_str);

    // 1. Bind a background CLI sub-agent (`--kind cli` + `--arg` custom launcher).
    let bound = s.json(&[
        "pair",
        "bind",
        "--main",
        &main_t,
        "--kind",
        "cli",
        "--agent",
        "claude",
        "--arg",
        &mock_cli_sub.display().to_string(),
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    assert_eq!(bound["spec"]["kind"], "cli", "{bound}");
    let sub_t = bound["subAddr"].as_str().expect("CLI bind should eagerly allocate t*").to_owned();
    assert!(sub_t.starts_with('t'), "CLI sub-agent must allocate a t* PTY address: {bound}");
    assert_eq!(bound["subLive"], true, "{bound}");

    // Verify anti-focus-steal & labels on both main and background CLI sub-agent PTY.
    let main_info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": main_t }));
    assert_eq!(main_info["labels"]["pair.kind"], "cli", "{main_info}");
    assert_eq!(main_info["labels"]["pair.sub"], sub_t, "{main_info}");

    let sub_info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": sub_t }));
    assert_eq!(sub_info["parent"], main_t, "{sub_info}");
    assert_eq!(sub_info["labels"]["pair.role"], "sub", "{sub_info}");
    assert_eq!(sub_info["labels"]["pair.kind"], "cli", "{sub_info}");
    assert!(
        sub_info["labels"].get("herdr.space").is_none(),
        "background CLI sub-agent must never carry herdr.space (prevents UI auto-adoption): {sub_info}"
    );

    // Anti-recursion: CLI `t*` sub-agent cannot bind its own sub-agent or dispatch as caller.
    let (_, err_bind_sub) = s.err(&["--json", "pair", "bind", "--main", &sub_t, "--agent", "claude", "--cli"]);
    assert_eq!(err_bind_sub["error"]["kind"], "invalid_params", "{err_bind_sub}");
    let rpc_err = rpc_raw(
        &s,
        "pair.dispatch",
        serde_json::json!({
            "caller": sub_t,
            "main": main_t,
            "task": "recursive-attempt",
        }),
    );
    assert_eq!(rpc_err["error"]["data"]["kind"], "invalid_params", "{rpc_err}");

    // 2. Dispatch #1: modifies `hello.txt`, extracts structured JSONL reply via `pty_transcript`,
    //    verifies `H2_PAIR_ROLE=sub`, and leaves `dirty_local.txt` untouched.
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "grep -q 'cli-sub-line-1' hello.txt",
        "--sync-context",
        "false",
        "CLI_CMD:append-1",
    ]);
    assert_eq!(d1["status"], "pending", "{d1}");
    assert_eq!(d1["subAddr"], sub_t, "must reuse warm CLI PTY sub-agent: {d1}");
    assert_eq!(d1["verify"]["ok"], true, "{d1}");
    assert!(
        d1["subReply"].as_str().unwrap_or("").contains("Structured JSONL reply: wrote cli-sub-line-1 (role=sub)"),
        "expected structured JSONL reply extraction with role=sub: {d1}"
    );
    assert!(d1["diffExcerpt"].as_str().unwrap_or("").contains("+cli-sub-line-1"), "{d1}");
    // The CLI receives an isolated copy of the owner’s local input.
    let wt1 = std::path::PathBuf::from(d1["worktree"].as_str().unwrap());
    assert!(std::fs::read_to_string(wt1.join("hello.txt")).unwrap().contains("cli-sub-line-1"));
    assert_eq!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(), "initial\n");
    assert_eq!(std::fs::read_to_string(repo_dir.join("dirty_local.txt")).unwrap(), "uncommitted-main-work\n");

    // Discard the edits and queue a rollback notice for the warm CLI.
    let rb = s.json(&["pair", "rollback", "--main", &main_t]);
    assert_eq!(rb["surgical"], true, "{rb}");
    assert_eq!(rb["mode"], "v2-discard", "{rb}");
    assert_eq!(std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(), "initial\n");
    assert_eq!(std::fs::read_to_string(repo_dir.join("dirty_local.txt")).unwrap(), "uncommitted-main-work\n");
    let st_rb = s.json(&["pair", "status", "--main", &main_t]);
    assert!(
        st_rb["binding"]["pendingRollbackNotices"]
            .as_array()
            .is_some_and(|n| n.iter().any(|n| n.as_str().is_some_and(|n| n.contains("ROLLED BACK")))),
        "{st_rb}"
    );

    let d2 = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "CLI_CMD:append-2"]);
    assert_eq!(d2["status"], "pending", "{d2}");
    let sub_t2 = d2["subAddr"].as_str().unwrap().to_owned();
    assert_eq!(sub_t2, sub_t, "{d2}");
    let wt2 = std::path::PathBuf::from(d2["worktree"].as_str().unwrap());
    assert_eq!(wt2, wt1, "{d2}");
    let hello = std::fs::read_to_string(wt2.join("hello.txt")).unwrap();
    assert!(hello.contains("cli-sub-line-2") && !hello.contains("cli-sub-line-1"), "{hello}");
    assert_eq!(std::fs::read_to_string(wt2.join("dirty_local.txt")).unwrap(), "uncommitted-main-work\n");

    // 4. Interactive `[y/n]` confirmation prompt in CLI PTY surfaces `status == "blocked"` + `pendingPermission`,
    //    and `h2 approve <sub_t2>` bridges `y` + Enter into the PTY! (Files land in the worktree.)
    s.json(&["pair", "reject", "--main", &main_t]);
    let d_perm = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "CLI_CMD:ask-perm"]);
    assert_eq!(d_perm["status"], "blocked", "{d_perm}");
    assert!(d_perm["pendingPermission"].is_object(), "expected synthesized pendingPermission: {d_perm}");
    let wt_perm = std::path::PathBuf::from(d_perm["worktree"].as_str().unwrap_or(&wt2.to_string_lossy()));

    let app_res = s.json(&["approve", &sub_t2]);
    assert_eq!(app_res["outcome"], "approved", "{app_res}");
    wait_until("CLI sub-agent writes perm_approved.txt after h2 approve", || {
        wt_perm.join("perm_approved.txt").is_file()
    });

    // 5. Closing main terminal cascades and kills the paired `t*` CLI sub-agent PTY.
    rpc_ok(&s, "terminal.kill", serde_json::json!({ "terminal": main_t }));
    wait_until("CLI PTY sub-agent killed when main terminal exits", || {
        rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": sub_t2 }))["state"] == "finished"
    });
    wait_until("pair binding removed when main exits", || {
        s.json(&["pair", "ls"])["bindings"].as_array().is_some_and(Vec::is_empty)
    });
}

#[test]
fn pair_unlimited_working_liveness_and_p1_p2_p4_p5_foundation_fixes() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-p1-p6");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // 1. Universal requirement: default `dispatchTimeoutSec` is `0` (unlimited while actively working),
    //    and legacy `dispatchTimeoutSec: 300` in `pair.json` automatically migrates to `0` on load.
    let cfg_dir = s.root.join("config/herdr2");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("pair.json"),
        serde_json::json!({
            "version": 1,
            "defaultSub": {
                "agent": "fake",
                "sandbox": false,
                "dispatchTimeoutSec": 300
            }
        })
        .to_string(),
    )
    .unwrap();
    let migrated_cfg = s.json(&["pair", "config"]);
    assert_eq!(
        migrated_cfg["defaultSub"]["dispatchTimeoutSec"], 0,
        "legacy 300s hard cap must migrate to 0 (no execution cap while working): {migrated_cfg}"
    );

    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    let bound = s.json(&["pair", "bind", "--main", &main_t]);
    assert_eq!(bound["spec"]["dispatchTimeoutSec"], 0, "{bound}");
    let sub_1 = bound["subAddr"].as_str().unwrap().to_owned();

    // 2. P5 fix: Turn 1 (`after_turn == 0` -> `turn == 1`) captures exact `inputTokens`/`outputTokens` race-free!
    //    AND active streaming (`STREAM:6:220` = ~1.32s total) continues past `--timeout 0.5` without timing out!
    let d_stream = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--timeout",
        "0.5",
        "--sync-context",
        "false",
        "TOKENS:1500:320\nSTREAM:6:220",
    ]);
    assert_eq!(
        d_stream["status"], "done",
        "actively streaming sub-agent must keep running past single stall window: {d_stream}"
    );
    assert_eq!(d_stream["usage"]["inputTokens"], 1500, "Turn 1 inputTokens must not be lost (P5): {d_stream}");
    assert_eq!(d_stream["usage"]["outputTokens"], 320, "Turn 1 outputTokens must not be lost (P5): {d_stream}");

    // 3. P4 fix: External `h2 interrupt <sub_addr>` settles dispatch as `"cancelled"` (NOT `"done"`)
    //    and skips `--verify`!
    let d_hold = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--no-wait",
        "--sync-context",
        "false",
        "--verify",
        "printf 'ran' > verify_should_not_run.txt",
        "HOLD",
    ]);
    assert_eq!(d_hold["status"], "dispatching", "{d_hold}");
    let hold_id = d_hold["dispatchId"].as_str().unwrap().to_owned();
    wait_until("sub_1 enters working state on HOLD", || get(&s, &sub_1)["status"]["state"] == "working");

    s.json(&["interrupt", &sub_1]);
    wait_until("interrupted dispatch settles to cancelled", || {
        let st = s.json(&["pair", "status", "--main", &main_t]);
        st["binding"]["history"]
            .as_array()
            .is_some_and(|h| h.iter().any(|r| r["id"] == hold_id && r["status"] == "cancelled"))
    });
    assert!(!repo_dir.join("verify_should_not_run.txt").exists(), "cancelled dispatch must never run --verify");

    // 4. P2 & P1 fix: Unexpected sub-agent crash (`EXIT:1`) and timeout force-kill (`a94` bug)
    //    MUST preserve `PairBinding` (`bound == true`), and the next dispatch auto-spawns a healthy sub-agent!
    let d_crash = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "EXIT:1"]);
    assert_eq!(d_crash["status"], "error", "{d_crash}");
    wait_until("crashed sub_1 reaches finished/lost state", || {
        let info = get(&s, &sub_1);
        info["state"] == "finished" || info["program_lost"] == true
    });
    let st_after_crash = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(
        st_after_crash["bound"], true,
        "unexpected sub-agent process exit must NOT unbind main session (P2): {st_after_crash}"
    );

    // Next dispatch automatically recycles the dead/lost sub_1 and spawns a healthy `sub_2` (P1)!
    let d_recover = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "recovered-turn"]);
    assert_eq!(d_recover["status"], "done", "{d_recover}");
    let sub_2 = d_recover["subAddr"].as_str().unwrap().to_owned();
    assert_ne!(sub_2, sub_1, "crashed/lost sub-agent must be replaced cleanly");

    // Simulate a completely hung sub-agent that ignores SIGINT on `--timeout 0.4` so `finalize_dispatch`
    // escalates to `terminate_sub_targets` (`SIGKILL`), reproducing the exact `a94` bug path:
    // `PairBinding` MUST remain `bound == true`!
    let d_hung = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--timeout",
        "0.4",
        "--sync-context",
        "false",
        "SH:python3 -c 'import signal,time; signal.signal(signal.SIGINT, signal.SIG_IGN); signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(10)'",
    ]);
    assert_eq!(d_hung["status"], "timeout", "{d_hung}");
    let st_after_kill = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(
        st_after_kill["bound"], true,
        "timeout force-kill of hung sub-agent must preserve PairBinding (a94 P2 fix): {st_after_kill}"
    );

    // Follow-up dispatch right after timeout force-kill spawns `sub_3` seamlessly without re-binding!
    let d_after_kill =
        s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "after-timeout-kill"]);
    assert_eq!(d_after_kill["status"], "done", "{d_after_kill}");
    let sub_3 = d_after_kill["subAddr"].as_str().unwrap().to_owned();
    assert_ne!(sub_3, sub_2);

    // `pair reset` clears active `totalUsage.contextUsed` to 0 while retaining cumulative in/out tokens.
    let _ = s.json(&["pair", "reset", "--main", &main_t]);
    let st_after_reset = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(st_after_reset["binding"]["totalUsage"]["contextUsed"], 0, "{st_after_reset}");
    assert_eq!(st_after_reset["binding"]["totalUsage"]["inputTokens"], 1500, "{st_after_reset}");
    assert_eq!(st_after_reset["binding"]["totalUsage"]["outputTokens"], 320, "{st_after_reset}");

    // `h2 get` on a missing ACP ID reports `no agent` (not `no terminal`), `--compact` strips catalogs,
    // and `--verify` merges stderr & stdout in chronological order.
    let (_, missing_acp_err) = s.err(&["--json", "get", "a9999"]);
    assert!(
        missing_acp_err["error"]["message"].as_str().unwrap_or("").contains("no agent"),
        "expected 'no agent' for missing ACP ID, got: {missing_acp_err}"
    );
    let d_verify_order = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        "--verify",
        "printf 'STEP1_ERR\\n' >&2 && printf 'STEP2_OUT\\n'",
        "ping-verify-order",
    ]);
    assert_eq!(d_verify_order["verify"]["ok"], true, "{d_verify_order}");
    let vout = d_verify_order["verify"]["output"].as_str().unwrap_or("");
    let pos1 = vout.find("STEP1_ERR").expect("STEP1_ERR in verify output");
    let pos2 = vout.find("STEP2_OUT").expect("STEP2_OUT in verify output");
    assert!(pos1 < pos2, "verify output should preserve chronological stderr->stdout order: {vout:?}");

    let sub_4 = d_verify_order["subAddr"].as_str().unwrap();
    let compact_get = s.json(&["get", "--compact", sub_4]);
    assert_eq!(compact_get["address"], sub_4, "{compact_get}");
    assert!(compact_get.get("available_commands").is_none(), "compact get omits available_commands: {compact_get}");
    assert!(compact_get.get("config_options").is_none(), "compact get omits config_options: {compact_get}");
}

#[test]
#[cfg(unix)]
fn pair_cli_startup_dialog_steer_cancel_crash_and_cwd_regressions() {
    let s = Session::new();
    let main_dir = s.root.join("main-workspace");
    let custom_repo = s.root.join("custom-cli-repo");
    std::fs::create_dir_all(&main_dir).unwrap();
    init_git_repo(&custom_repo);
    let main_dir_str = main_dir.to_str().unwrap();
    let custom_repo_str = custom_repo.to_str().unwrap();

    // Mock CLI sub-agent that:
    //  - Starts parked on Claude Code's folder trust dialog (`❯ No, exit` above `Yes, I trust this folder`)
    //    until it receives Down arrow (`\x1b[B`) + Enter (`\r` / `\n`). If it receives Enter WITHOUT Down
    //    first, it immediately prints the untrusted-folder error and exits with code 1 (reproducing the P0 bug!).
    //  - Supports `CLI_CMD:slow-steer`: waits while working until interrupted by Esc (`\x1b`) and steered with
    //    a follow-up line, then writes `steered.txt` and emits `idle`.
    //  - Supports `CLI_CMD:hang-cancel`: stays working until Esc (`\x1b`), then emits `idle`.
    //  - Supports `CLI_CMD:crash-now`: prints a fatal error message and exits with code 1.
    //  - Supports `CLI_CMD:multi-msg`: appends two assistant messages (opening narration + final summary)
    //    plus `context_usage` to JSONL so we verify `summary` picks the final block & `deltaContextTokens`.
    let bin_dir = s.root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let mock_cli = bin_dir.join("mock-claude-cli-regressions.py");
    let script = r#"#!/usr/bin/env python3
import json, os, select, sys, termios, time, tty

fd = sys.stdin.fileno()
old_attrs = termios.tcgetattr(fd)

def write_out(s):
    os.write(1, s.encode("utf-8"))

def read_chunk(timeout=0.05):
    r, _, _ = select.select([fd], [], [], timeout)
    if not r:
        return b""
    return os.read(fd, 4096)

try:
    tty.setraw(fd)
    # 1. Startup trust dialog (Claude Code 2.1.335 layout: `❯ No, exit` selected by default!).
    write_out(
        "\r\nQuick safety check: Is this a project you created or one you trust?\r\n"
        "❯ No, exit\r\n"
        "  Yes, I trust this folder\r\n"
        "Enter to confirm · Esc to cancel\r\n"
    )
    selected_yes = False
    buf = b""
    while True:
        chunk = read_chunk(0.05)
        if not chunk:
            continue
        buf += chunk
        if b"\x1b[B" in buf or b"\x1bOB" in buf:
            selected_yes = True
            buf = buf.replace(b"\x1b[B", b"").replace(b"\x1bOB", b"")
        if b"\r" in buf or b"\n" in buf:
            if not selected_yes:
                write_out("\r\nClaude Code didn't start because this folder isn't trusted.\r\n")
                sys.exit(1)
            break

    # Clear screen and advertise ready prompt + OSC 7501 idle.
    write_out("\x1b[2J\x1b[H\x1b]7501;state=idle:app=claude\x1b\\❯ Ready\r\n")

    line_buf = b""
    while True:
        chunk = read_chunk(0.05)
        if not chunk:
            continue
        line_buf += chunk
        while b"\r" in line_buf or b"\n" in line_buf:
            idx_r = line_buf.find(b"\r")
            idx_n = line_buf.find(b"\n")
            cands = [i for i in (idx_r, idx_n) if i >= 0]
            cut = min(cands)
            raw_line = line_buf[:cut].decode("utf-8", errors="replace").strip()
            line_buf = line_buf[cut + 1:]
            if not raw_line:
                continue

            if "CLI_CMD:normal" in raw_line:
                write_out("\x1b]7501;state=working:app=claude\x1b\\")
                with open("normal.txt", "w") as f:
                    f.write("normal-ok\n")
                write_out("\r\nWrote normal.txt\r\n\x1b]7501;state=idle:app=claude\x1b\\")

            elif "CLI_CMD:slow-steer" in raw_line:
                write_out("\x1b]7501;state=working:app=claude\x1b\\")
                # Wait for Esc interrupt from `h2 pair steer`, drop briefly to `idle`, then read steered prompt!
                got_esc = False
                deadline = time.time() + 10.0
                while time.time() < deadline:
                    c = read_chunk(0.05)
                    if b"\x1b" in c:
                        got_esc = True
                        break
                write_out("\x1b]7501;state=idle:app=claude\x1b\\")
                if got_esc:
                    steer_buf = b""
                    s_deadline = time.time() + 10.0
                    while time.time() < s_deadline:
                        c = read_chunk(0.05)
                        if not c:
                            continue
                        steer_buf += c
                        if b"\r" in steer_buf or b"\n" in steer_buf:
                            break
                    write_out("\x1b]7501;state=working:app=claude\x1b\\")
                    time.sleep(0.35)
                    with open("steered.txt", "w") as f:
                        f.write("steered-edit-applied\n")
                    write_out("\r\nApplied steered edit to steered.txt\r\n\x1b]7501;state=idle:app=claude\x1b\\")

            elif "CLI_CMD:hang-cancel" in raw_line:
                write_out("\x1b]7501;state=working:app=claude\x1b\\")
                deadline = time.time() + 10.0
                while time.time() < deadline:
                    c = read_chunk(0.05)
                    if b"\x1b" in c:
                        break
                write_out("\r\nInterrupted by user\r\n\x1b]7501;state=idle:app=claude\x1b\\")

            elif "CLI_CMD:crash-now" in raw_line:
                write_out("\x1b]7501;state=working:app=claude\x1b\\")
                write_out("\r\nFATAL_CLI_DIAG: simulated non-zero crash\r\n")
                sys.exit(2)
finally:
    termios.tcsetattr(fd, termios.TCSADRAIN, old_attrs)
"#;
    std::fs::write(&mock_cli, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock_cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let main_t = spawn_mock_claude_terminal(&s, main_dir_str);

    // 1. Eager bind with custom `--cwd` (different from `main_t`'s cwd).
    let bound = s.json(&[
        "pair",
        "bind",
        "--main",
        &main_t,
        "--kind",
        "cli",
        "--agent",
        "claude",
        "--arg",
        &mock_cli.display().to_string(),
        "--cwd",
        custom_repo_str,
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    let sub_t = bound["subAddr"].as_str().expect("subAddr").to_owned();
    assert_eq!(bound["cwd"], custom_repo_str, "{bound}");

    // Wait for the mock CLI to paint the trust dialog on screen.
    wait_until("mock CLI paints trust dialog", || {
        let out = s.h2(&["read", &sub_t]);
        String::from_utf8_lossy(&out.stdout).contains("Yes, I trust this folder")
    });

    // 2. P0-1 regression: Dispatch while eager-bound CLI sits on `❯ No, exit / Yes, I trust this folder`.
    //    Must NOT send Enter into `No, exit` (must stay alive and return `status == "blocked"` with `down,enter`).
    let d_blocked = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "CLI_CMD:normal"]);
    assert_eq!(d_blocked["status"], "blocked", "startup dialog must surface as blocked, not kill CLI: {d_blocked}");
    assert!(
        d_blocked["pendingPermission"]["options"]
            .as_array()
            .is_some_and(|opts| opts.iter().any(|o| o["option_id"] == "down,enter")),
        "expected down,enter approve option on startup dialog: {d_blocked}"
    );
    let sub_still_live = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": sub_t }));
    assert_eq!(sub_still_live["state"], "live", "CLI sub-agent must stay alive on startup dialog: {sub_still_live}");

    // Approve via `h2 approve <sub_t>` -> sends `down,enter` -> unlocks CLI!
    let app = s.json(&["approve", &sub_t]);
    assert_eq!(app["outcome"], "approved", "{app}");
    wait_until("CLI reaches ready prompt after h2 approve down,enter", || {
        let info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": sub_t }));
        info["reported"] == true
    });

    // Retry dispatch -> succeeds cleanly!
    let d_ok = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        "--verify",
        "grep -q 'normal-ok' normal.txt",
        "CLI_CMD:normal",
    ]);
    assert_eq!(d_ok["status"], "pending", "{d_ok}");
    assert_eq!(d_ok["verify"]["ok"], true, "{d_ok}");

    // 3. P1-6 regression: Rebinding without `--cwd` must preserve `custom_repo_str` (not overwrite with `main_dir_str`).
    let rebound = s.json(&[
        "pair",
        "bind",
        "--main",
        &main_t,
        "--kind",
        "cli",
        "--agent",
        "claude",
        "--arg",
        &mock_cli.display().to_string(),
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    assert_eq!(rebound["cwd"], custom_repo_str, "rebind without --cwd must preserve existing custom cwd: {rebound}");
    assert_eq!(rebound["subAddr"], sub_t, "unchanged spec must keep warm sub_t: {rebound}");

    // 4. P0-2 regression: `--no-wait` CLI dispatch + mid-turn interrupt-mode `h2 pair steer` must NOT
    //    finalize prematurely on the `Esc`-induced `idle` with an empty postRef!
    s.json(&["pair", "reject", "--main", &main_t]);
    let d_async = s.json(&[
        "pair",
        "dispatch",
        "--no-wait",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        "--verify",
        "grep -q 'steered-edit-applied' steered.txt",
        "CLI_CMD:slow-steer",
    ]);
    assert_eq!(d_async["status"], "dispatching", "{d_async}");
    let steer_dp_id = d_async["dispatchId"].as_str().unwrap().to_owned();

    wait_until("CLI sub-agent enters working on slow-steer", || {
        let info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": sub_t }));
        info["status"]["state"] == "working"
    });

    let steer_res = s.json(&["pair", "steer", "--main", &main_t, "Please write steered.txt"]);
    assert_eq!(steer_res["delivered"], true, "{steer_res}");

    wait_until("steered CLI dispatch converges to done with steered.txt in files", || {
        let st = s.json(&["pair", "status", "--main", &main_t]);
        st["binding"]["status"] == "ready"
            && st["binding"]["history"]
                .as_array()
                .is_some_and(|h| h.iter().any(|r| r["id"] == steer_dp_id && r["status"] != "dispatching"))
    });

    let st_after_steer = s.json(&["pair", "status", "--main", &main_t]);
    let steer_rec = st_after_steer["binding"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == steer_dp_id)
        .expect("steer dispatch record");
    assert_eq!(steer_rec["status"], "pending", "steered dispatch must succeed after steered turn: {steer_rec}");
    assert_eq!(steer_rec["verify"]["ok"], true, "{steer_rec}");
    assert!(
        steer_rec["files"].as_array().is_some_and(|fs| fs.iter().any(|f| f["path"] == "steered.txt")),
        "postRef must capture steered.txt edit rather than empty diff: {steer_rec}"
    );

    // 5. P1-5 regression: External `h2 interrupt <sub_t>` during a CLI dispatch must classify as `cancelled`
    //    and skip `--verify` (not falsely report `verify_failed` or `done`).
    s.json(&["pair", "reject", "--main", &main_t]);
    let d_cancel = s.json(&[
        "pair",
        "dispatch",
        "--no-wait",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        "--verify",
        "echo ran > cancel_verify_marker.txt",
        "CLI_CMD:hang-cancel",
    ]);
    let cancel_dp_id = d_cancel["dispatchId"].as_str().unwrap().to_owned();
    wait_until("CLI sub-agent enters working on hang-cancel", || {
        let info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": sub_t }));
        info["status"]["state"] == "working"
    });
    let int_out = s.h2(&["interrupt", &sub_t]);
    assert!(int_out.status.success(), "interrupt failed: {:?}", String::from_utf8_lossy(&int_out.stderr));
    wait_until("externally interrupted CLI dispatch finishes as cancelled", || {
        let st = s.json(&["pair", "status", "--main", &main_t]);
        st["binding"]["history"]
            .as_array()
            .is_some_and(|h| h.iter().any(|r| r["id"] == cancel_dp_id && r["status"] == "cancelled"))
    });
    assert!(
        !custom_repo.join("cancel_verify_marker.txt").exists(),
        "externally cancelled CLI dispatch must not execute --verify"
    );

    // 6. P1-3 regression: Non-zero CLI crash must surface persisted screen diagnostics in `subReply` (never empty).
    let next = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--title",
        "after cancel",
        "--sync-context",
        "false",
        "CLI_CMD:normal",
    ]);
    assert_eq!(next["subAddr"], sub_t, "{next}");
    assert_eq!(next["status"], "pending", "{next}");
    assert_eq!(next["files"].as_array().unwrap().len(), 1, "{next}");
    s.json(&["pair", "rollback", "--main", &main_t]);
    let d_crash = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "CLI_CMD:crash-now"]);
    assert_eq!(d_crash["status"], "error", "{d_crash}");
    let crash_reply = d_crash["subReply"].as_str().unwrap_or("");
    assert!(
        crash_reply.contains("FATAL_CLI_DIAG") && crash_reply.contains("exit_code=2"),
        "crashed CLI dispatch must preserve screen error diagnostic & exit_code in subReply: {d_crash}"
    );
}
