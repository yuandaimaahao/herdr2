mod common;

use common::*;

#[test]
fn closing_paired_sub_agent_terminates_sub_and_clears_main_binding() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-close-sub");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // 1. ACP main agent + active paired sub-agent (with `keep=true` as if opened in a tab and `turn > 0`):
    //    killing the sub-agent via `agent.kill` must terminate it permanently, remove the main agent's
    //    pair binding, clear all `pair.*` labels on main, and queue a one-shot unbound notice.
    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));

    let bound = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);
    let sub_a = bound["subAddr"].as_str().expect("eager pair sub").to_owned();
    // Simulate UI tab open (`keep = true`) and inject full Pair spec on main.
    rpc_ok(&s, "agent.keep", serde_json::json!({ "agent": sub_a, "keep": true }));
    s.json(&["send", "--wait", &main_a, "turn with bound sub"]);
    let d1 = s.json(&["pair", "dispatch", "--main", &main_a, "--sync-context", "false", "ping"]);
    assert_eq!(d1["status"], "done", "{d1}");

    rpc_ok(&s, "agent.kill", serde_json::json!({ "agent": sub_a }));
    wait_until("paired sub finished after agent.kill", || get(&s, &sub_a)["state"] == "finished");
    assert_eq!(get(&s, &sub_a)["reason"], "killed");

    let st_a = s.json(&["pair", "status", "--main", &main_a]);
    assert_eq!(st_a["bound"], false, "main binding must be removed after sub closed: {st_a}");
    assert!(s.json(&["pair", "ls"])["bindings"].as_array().is_some_and(Vec::is_empty));
    let main_info = get(&s, &main_a);
    assert!(main_info["labels"].get("pair.agent").is_none(), "pair.agent cleared: {main_info}");
    assert!(main_info["labels"].get("pair.sub").is_none(), "pair.sub cleared: {main_info}");
    assert!(main_info["labels"].get("pair.status").is_none(), "pair.status cleared: {main_info}");

    s.json(&["send", "--wait", &main_a, "turn after sub closed"]);
    let reply_after = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(reply_after.contains("<h2-pair event=\"unbound\">"), "expected unbound notice: {reply_after}");

    // 2. CLI terminal main + active paired sub-agent (`keep=true`, `turn > 0`):
    //    trashing the sub-agent via `agent.label(herdr.trashed)` must still terminate it (not park/keep alive)
    //    and synchronously unbind the main terminal.
    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    let bound_t =
        s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
    let sub_t = bound_t["subAddr"].as_str().expect("eager pair sub for terminal").to_owned();
    rpc_ok(&s, "agent.keep", serde_json::json!({ "agent": sub_t, "keep": true }));
    let d2 = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "ping-cli"]);
    assert_eq!(d2["status"], "done", "{d2}");

    rpc_ok(
        &s,
        "agent.label",
        serde_json::json!({
            "agent": sub_t,
            "labels": { "herdr.trashed": "1700000000123" },
        }),
    );
    wait_until("trashed paired sub must be killed", || get(&s, &sub_t)["state"] == "finished");
    assert_eq!(get(&s, &sub_t)["reason"], "killed");
    let st_t = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(st_t["bound"], false, "terminal binding must be removed after sub trashed: {st_t}");
    assert!(s.json(&["pair", "ls"])["bindings"].as_array().is_some_and(Vec::is_empty));
    let term_info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": main_t }));
    assert!(term_info["labels"].get("pair.agent").is_none(), "pair.agent cleared: {term_info}");
    assert!(term_info["labels"].get("pair.sub").is_none(), "pair.sub cleared: {term_info}");

    // 3. `pair.reset` and `pair.unbind` must permanently kill a `keep=true` (tab-opened) sub-agent
    //    instead of triggering `keep` auto-restart ("signaled"), leaving no duplicate sub-agents.
    let bound_k =
        s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
    let sub_k1 = bound_k["subAddr"].as_str().unwrap().to_owned();
    rpc_ok(&s, "agent.keep", serde_json::json!({ "agent": sub_k1, "keep": true }));

    let reset = s.json(&["pair", "reset", "--main", &main_t]);
    assert_eq!(reset["killedSub"], sub_k1, "{reset}");
    wait_until("keep=true sub must finish on pair.reset", || get(&s, &sub_k1)["state"] == "finished");
    assert_eq!(get(&s, &sub_k1)["reason"], "killed", "must be killed, not signaled/restarted");
    assert_eq!(s.json(&["pair", "status", "--main", &main_t])["bound"], true, "pair.reset must preserve binding");

    // Re-spawn and verify `pair.unbind` permanently kills a `keep=true` sub-agent too.
    let d3 = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "ping-after-reset"]);
    let sub_k2 = d3["subAddr"].as_str().unwrap().to_owned();
    assert_ne!(sub_k2, sub_k1);
    rpc_ok(&s, "agent.keep", serde_json::json!({ "agent": sub_k2, "keep": true }));
    let unbound = s.json(&["pair", "unbind", "--main", &main_t]);
    assert_eq!(unbound["unbound"], true, "{unbound}");
    assert_eq!(unbound["killedSub"], sub_k2, "{unbound}");
    wait_until("keep=true sub must finish on pair.unbind", || get(&s, &sub_k2)["state"] == "finished");
    assert_eq!(get(&s, &sub_k2)["reason"], "killed");
    assert_eq!(s.json(&["pair", "status", "--main", &main_t])["bound"], false);
}

#[test]
fn rebind_after_closing_sub_agent_matches_first_bind_flow() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-rebind");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // 1. ACP main: first bind -> dispatch -> close via `agent.kill` -> status is cleanly unbound ->
    //    re-bind uses the exact same flow as first bind (fresh bindingEpoch=1, empty history, fresh sub_addr,
    //    full onboarding context on next turn, dispatch succeeds).
    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));

    let bound1 = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);
    let sub1 = bound1["subAddr"].as_str().expect("first sub").to_owned();
    assert_eq!(bound1["subLive"], true, "{bound1}");
    let d1 = s.json(&["pair", "dispatch", "--main", &main_a, "--sync-context", "false", "first-turn"]);
    assert_eq!(d1["status"], "done", "{d1}");

    // Close sub-agent explicitly via `agent.kill` (must unbind atomically before `Job::Orphaned` can race).
    rpc_ok(&s, "agent.kill", serde_json::json!({ "agent": sub1 }));
    wait_until("sub1 finished", || get(&s, &sub1)["state"] == "finished");
    let st_unbound = s.json(&["pair", "status", "--main", &main_a]);
    assert_eq!(st_unbound["bound"], false, "agent.kill must unbind main cleanly: {st_unbound}");
    assert!(st_unbound["binding"].is_null(), "{st_unbound}");
    let main_labels_after_close = &get(&s, &main_a)["labels"];
    assert!(main_labels_after_close.get("pair.agent").is_none(), "pair.agent cleared: {main_labels_after_close}");
    assert!(main_labels_after_close.get("pair.sub").is_none(), "pair.sub cleared: {main_labels_after_close}");

    // Re-bind via the exact same first-bind flow (no leftover history / epoch / pending unbind notice).
    let bound2 = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);
    let sub2 = bound2["subAddr"].as_str().expect("second sub").to_owned();
    assert_ne!(sub2, sub1, "re-bind must spawn a fresh sub-agent");
    assert_eq!(bound2["subLive"], true, "{bound2}");
    assert_eq!(bound2["bindingEpoch"], 1, "fresh bindingEpoch like first bind: {bound2}");
    assert!(
        bound2.get("history").and_then(|v| v.as_array()).is_none_or(Vec::is_empty),
        "fresh empty history like first bind: {bound2}"
    );
    let main_labels_after_rebind = &get(&s, &main_a)["labels"];
    assert_eq!(main_labels_after_rebind["pair.agent"], "fake");
    assert_eq!(main_labels_after_rebind["pair.sub"], sub2);

    // Next turn on main receives fresh full onboarding context (never a stale unbound notice).
    s.json(&["send", "--wait", &main_a, "turn after rebind"]);
    let reply_after_rebind = s.json(&["read", "--last", &main_a])["text"].as_str().unwrap().to_owned();
    assert!(
        reply_after_rebind.contains("<h2-pair") && !reply_after_rebind.contains("event=\"unbound\""),
        "rebound main must get onboarding context, not stale unbound notice: {reply_after_rebind}"
    );
    let d2 = s.json(&["pair", "dispatch", "--main", &main_a, "--sync-context", "false", "second-turn"]);
    assert_eq!(d2["status"], "done", "{d2}");
    assert_eq!(d2["subAddr"], sub2);

    // 2. Crash then explicit `agent.rm` (when `sub_addr` is already `None`): must still unbind cleanly
    //    so re-adding works identically to first bind.
    let d_crash = s.json(&["pair", "dispatch", "--main", &main_a, "--sync-context", "false", "EXIT:1"]);
    assert_eq!(d_crash["status"], "error", "{d_crash}");
    wait_until("sub2 crashed", || get(&s, &sub2)["state"] == "finished");
    assert_eq!(s.json(&["pair", "status", "--main", &main_a])["bound"], true, "crash preserves binding");

    rpc_ok(&s, "agent.rm", serde_json::json!({ "agent": sub2 }));
    let st_after_rm = s.json(&["pair", "status", "--main", &main_a]);
    assert_eq!(st_after_rm["bound"], false, "explicit rm of crashed sub must unbind: {st_after_rm}");
    assert!(get(&s, &main_a)["labels"].get("pair.agent").is_none());

    let bound3 = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);
    let sub3 = bound3["subAddr"].as_str().expect("third sub").to_owned();
    assert_ne!(sub3, sub2);
    assert_eq!(bound3["subLive"], true, "{bound3}");
    let d3 = s.json(&["pair", "dispatch", "--main", &main_a, "--sync-context", "false", "third-turn"]);
    assert_eq!(d3["status"], "done", "{d3}");

    // 3. `pair.unbind` followed by immediate re-bind on a CLI main terminal.
    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    let cli_b1 = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
    let cli_sub1 = cli_b1["subAddr"].as_str().unwrap().to_owned();
    let unbind = s.json(&["pair", "unbind", "--main", &main_t]);
    assert_eq!(unbind["unbound"], true, "{unbind}");
    assert_eq!(s.json(&["pair", "status", "--main", &main_t])["bound"], false);
    assert!(
        rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": main_t }))["labels"].get("pair.agent").is_none()
    );

    let cli_b2 = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
    let cli_sub2 = cli_b2["subAddr"].as_str().unwrap().to_owned();
    assert_ne!(cli_sub2, cli_sub1);
    assert_eq!(cli_b2["subLive"], true, "{cli_b2}");
    let d_cli = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "cli-rebound"]);
    assert_eq!(d_cli["status"], "done", "{d_cli}");
}
