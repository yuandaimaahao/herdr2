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
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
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

fn rpc_raw(s: &Session, method: &str, params: Value) -> Value {
    let mut c = s.connect();
    let _ = c.call(1, "hello", serde_json::json!({ "generation": 1 }));
    c.call(2, method, params)
}

fn rpc_ok(s: &Session, method: &str, params: Value) -> Value {
    let resp = rpc_raw(s, method, params);
    assert!(resp.get("error").is_none(), "rpc {method} failed: {resp}");
    resp["result"].clone()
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

    // 2. Start a real interactive PTY terminal (`t*`) as the CLI Main Agent.
    let term = rpc_ok(
        &s,
        "terminal.run",
        serde_json::json!({
            "cwd": repo_str,
            "line": "sleep 60",
        }),
    );
    let main_t = term["address"]
        .as_str()
        .or_else(|| term["terminal"]["address"].as_str())
        .unwrap_or_else(|| panic!("no address in {term}"))
        .to_owned();
    assert!(main_t.starts_with('t'), "{term}");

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
    assert_eq!(d1["status"], "done", "{d1}");
    let sub_a = d1["subAddr"].as_str().unwrap().to_owned();
    assert_eq!(sub_a, bound_sub, "first dispatch must reuse eagerly bound sub-agent: {d1}");
    assert!(d1["subReply"].as_str().unwrap_or("").contains("ENV:H2_PAIR_ROLE=sub"), "{d1}");
    assert_eq!(d1["verify"]["ok"], true, "{d1}");
    assert!(
        d1["files"].as_array().unwrap().iter().any(|f| f["path"] == "hello.txt"),
        "expected hello.txt in diff files: {d1}"
    );
    assert!(d1["diffExcerpt"].as_str().unwrap_or("").contains("+from-sub"), "{d1}");

    // Verify sub-agent parent, role label, and zero-MCP isolation.
    let sub_info = get(&s, &sub_a);
    assert_eq!(sub_info["parent"], main_t, "{sub_info}");
    assert_eq!(sub_info["labels"]["pair.role"], "sub", "{sub_info}");
    assert_eq!(sub_info["inject_mcp"], false, "{sub_info}");

    // 5. Second dispatch reuses the SAME warm sub-agent session.
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        "SH:echo second-pass >> hello.txt",
    ]);
    assert_eq!(d2["status"], "done", "{d2}");
    assert_eq!(d2["subAddr"], sub_a, "second dispatch must reuse warm sub-agent: {d2}");
    assert!(d2["diffExcerpt"].as_str().unwrap_or("").contains("+second-pass"), "{d2}");

    // 6. Inspect filtered diff & rollback the second dispatch.
    let diff = s.json(&["pair", "diff", "--main", &main_t, "--path", "hello.txt"]);
    assert!(diff["patch"].as_str().unwrap_or("").contains("+second-pass"), "{diff}");

    let rb = s.json(&["pair", "rollback", "--main", &main_t]);
    assert_eq!(rb["restoredFiles"], true, "{rb}");
    let content = std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap();
    assert!(content.contains("from-sub") && !content.contains("second-pass"), "unexpected content after rollback: {content:?}");

    // 7. Reset stops the live sub-agent while preserving the binding.
    let reset = s.json(&["pair", "reset", "--main", &main_t]);
    assert_eq!(reset["killedSub"], sub_a, "{reset}");
    let st = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(st["bound"], true, "{st}");
    assert!(st["binding"]["subAddr"].is_null(), "{st}");

    // 8. Next dispatch spawns a fresh sub-agent, then killing main cleans up both binding and sub-agent.
    let d3 = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "ping-after-reset"]);
    let sub_a2 = d3["subAddr"].as_str().unwrap().to_owned();
    assert_ne!(sub_a2, sub_a, "reset should spawn a fresh sub-agent");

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
