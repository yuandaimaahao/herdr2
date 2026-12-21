use super::*;

#[test]
fn pair_codex_post_compact_reinjects_full_context_once_and_preserves_worker() {
    use std::io::Write as _;
    use std::process::Stdio;

    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo-postcompact");
    init_git_repo(&repo);
    let main_t = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let bound = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
    let sub_1 = bound["subAddr"].as_str().unwrap().to_owned();

    let run_hook = |terminal: &str, args: &[&str], payload: Value| -> Value {
        let mut cmd = s.cmd();
        cmd.env("H2_TERMINAL_ID", terminal)
            .args(["checkpoint", "hook", "--source", "codex"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "hook failed: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let pre = |terminal: &str, sid: &str, prompt: &str| {
        run_hook(
            terminal,
            &["--phase", "pre"],
            serde_json::json!({"hook_event_name":"UserPromptSubmit","session_id":sid,"prompt":prompt}),
        )
    };
    let post_compact = |terminal: &str, args: &[&str], sid: &str, trigger: &str| {
        run_hook(
            terminal,
            args,
            serde_json::json!({"hook_event_name":"PostCompact","session_id":sid,"trigger":trigger}),
        )
    };

    // First prompt injects full spec; following prompts use the compact anchor.
    let h1 = pre(&main_t, "sid-1", "first turn");
    assert!(
        h1["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("<h2-pair event=\"bound\""),
        "{h1}"
    );
    let h2 = pre(&main_t, "sid-1", "second turn");
    let ctx2 = h2["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(ctx2.contains(&format!("<h2-pair sub=\"{sub_1}\"")), "{ctx2}");
    assert!(!ctx2.contains("event=\"bound\""), "{ctx2}");
    assert_eq!(get(&s, &sub_1)["state"], "live");

    // Manual PostCompact: next real prompt gets full rules once; a helper prompt does not consume it.
    assert_eq!(post_compact(&main_t, &["--phase", "postcompact"], "sid-1", "manual"), serde_json::json!({}));
    let after_pc = s.json(&["pair", "status", "--main", &main_t])["binding"].clone();
    assert_eq!(after_pc["fullSpecInjectedEpoch"], 0, "{after_pc}");
    assert_eq!(after_pc["subAddr"], sub_1, "PostCompact must keep the worker");
    let helper = pre(&main_t, "sid-1", "Generate a concise, single-line task title for this plan");
    assert!(helper.get("hookSpecificOutput").is_none(), "{helper}");
    for payload in [
        serde_json::json!({"session_id":"sid-1","prompt":"  "}),
        serde_json::json!({"session_id":"other","hook_event_name":"PostCompact","prompt":"unrelated"}),
        serde_json::json!({"session_id":"other","hook_event_name":"UserPromptSubmit"}),
    ] {
        let skipped = run_hook(&main_t, &["--phase", "pre"], payload);
        assert!(skipped.get("hookSpecificOutput").is_none(), "{skipped}");
    }
    assert_eq!(s.json(&["pair", "status", "--main", &main_t])["binding"]["subAddr"], sub_1);
    assert_eq!(s.json(&["pair", "status", "--main", &main_t])["binding"]["fullSpecInjectedEpoch"], 0);
    let reinjected = pre(&main_t, "sid-1", "continue after manual compact");
    assert!(
        reinjected["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("<h2-pair event=\"bound\""),
        "{reinjected}"
    );
    let h3 = pre(&main_t, "sid-1", "after manual compact");
    let ctx3 = h3["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(ctx3.contains(&format!("<h2-pair sub=\"{sub_1}\"")), "{ctx3}");
    assert!(!ctx3.contains("event=\"bound\""), "{ctx3}");

    // Automatic PostCompact (also accepted via --event) behaves the same way.
    assert_eq!(post_compact(&main_t, &["--event", "PostCompact"], "sid-1", "auto"), serde_json::json!({}));
    let auto_ctx = pre(&main_t, "sid-1", "continue after auto compact");
    assert!(
        auto_ctx["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("<h2-pair event=\"bound\""),
        "{auto_ctx}"
    );
    let auto_micro = pre(&main_t, "sid-1", "after auto compact");
    assert!(
        !auto_micro["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("event=\"bound\""),
        "{auto_micro}"
    );
    assert_eq!(get(&s, &sub_1)["state"], "live");

    // Stale session PostCompact is ignored; non-Pair terminals have no side effects.
    assert_eq!(post_compact(&main_t, &["--phase", "postcompact"], "sid-old", "manual"), serde_json::json!({}));
    let stale_micro = pre(&main_t, "sid-1", "after stale session compact");
    let stale_ctx = stale_micro["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(stale_ctx.contains(&format!("<h2-pair sub=\"{sub_1}\"")), "{stale_ctx}");
    assert!(!stale_ctx.contains("event=\"bound\""), "{stale_ctx}");
    let other = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    assert_eq!(s.json(&["pair", "status", "--main", &other])["bound"], false);
    assert_eq!(post_compact(&other, &["--phase", "postcompact"], "sid-1", "auto"), serde_json::json!({}));
    assert_eq!(s.json(&["pair", "status", "--main", &other])["bound"], false);
    assert_eq!(s.json(&["pair", "status", "--main", &main_t])["binding"]["subAddr"], sub_1);

    // Existing /clear slash semantics still reset the stale worker and re-inject full rules.
    let clear = pre(&main_t, "sid-1", "/clear");
    assert!(clear.get("hookSpecificOutput").is_none(), "must not inject into /clear: {clear}");
    wait_until("stale sub-agent killed on CLI /clear", || get(&s, &sub_1)["state"] == "finished");
    let after_clear = pre(&main_t, "sid-1", "fresh topic after clear");
    assert!(
        after_clear["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("<h2-pair event=\"bound\""),
        "{after_clear}"
    );
    let after_clear_micro = pre(&main_t, "sid-1", "second after clear");
    assert!(
        !after_clear_micro["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("event=\"bound\""),
        "{after_clear_micro}"
    );

    // A pending delivery and its warm worker survive PostCompact unchanged; the next prompt
    // still gets the full rules once before returning to the short anchor.
    let pending =
        s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "SH:echo pending >> hello.txt"]);
    assert_eq!(pending["status"], "pending", "{pending}");
    let sub_2 = pending["subAddr"].as_str().unwrap().to_owned();
    let pid_2 = get(&s, &sub_2)["pid"].as_u64().unwrap();
    let before_pc = s.json(&["pair", "status", "--main", &main_t])["binding"].clone();
    assert_eq!(post_compact(&main_t, &["--phase", "postcompact"], "sid-1", "manual"), serde_json::json!({}));
    let after_pending_pc = s.json(&["pair", "status", "--main", &main_t])["binding"].clone();
    for k in ["history", "activeTask", "subAddr", "status", "totalDispatches", "activeWorktree"] {
        assert_eq!(before_pc[k], after_pending_pc[k], "PostCompact changed binding field {k}");
    }
    assert_eq!(after_pending_pc["fullSpecInjectedEpoch"], 0);
    assert_eq!(get(&s, &sub_2)["pid"].as_u64(), Some(pid_2), "PostCompact must not restart the worker");
    assert_eq!(get(&s, &sub_2)["state"], "live");
    let pending_reinject = pre(&main_t, "sid-1", "continue with pending task");
    assert!(
        pending_reinject["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("<h2-pair event=\"bound\""),
        "{pending_reinject}"
    );
    let pending_micro = pre(&main_t, "sid-1", "next");
    assert!(
        !pending_micro["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("event=\"bound\""),
        "{pending_micro}"
    );
    assert_eq!(get(&s, &sub_2)["pid"].as_u64(), Some(pid_2));
    assert_eq!(s.json(&["pair", "status", "--main", &main_t])["binding"]["activeTask"]["phase"], "pending");

    // A real session switch still recycles the old worker and starts with full rules; an old
    // session's PostCompact arriving afterwards cannot trigger a duplicate full injection.
    let switched = pre(&main_t, "sid-2", "new session");
    assert!(
        switched["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("<h2-pair event=\"bound\""),
        "{switched}"
    );
    wait_until("worker recycled on Codex session change", || get(&s, &sub_2)["state"] == "finished");
    let switched_micro = pre(&main_t, "sid-2", "next in new session");
    let switched_ctx = switched_micro["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(switched_ctx.contains("<h2-pair sub="), "{switched_ctx}");
    assert!(!switched_ctx.contains("event=\"bound\""), "{switched_ctx}");
    assert_eq!(post_compact(&main_t, &["--phase", "postcompact"], "sid-1", "auto"), serde_json::json!({}));
    let after_stale = pre(&main_t, "sid-2", "after stale postcompact");
    let after_stale_ctx = after_stale["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(after_stale_ctx.contains("<h2-pair sub="), "{after_stale_ctx}");
    assert!(!after_stale_ctx.contains("event=\"bound\""), "{after_stale_ctx}");

    // The first investigation in the fresh session starts a new worker in the retained
    // checkout. Neither the session switch nor the investigation replaces the delivery.
    let report = s.json(&["pair", "explore", "--main", &main_t, "inspect pending work"]);
    assert_eq!(report["worktree"], pending["worktree"]);
    assert_eq!(report["findings"]["summary"], "initial\npending");
    let resumed = s.json(&["pair", "status", "--main", &main_t])["binding"].clone();
    assert_ne!(resumed["subAddr"].as_str().unwrap(), sub_2);
    assert_eq!(resumed["history"], before_pc["history"]);
    assert_eq!(resumed["totalDispatches"], before_pc["totalDispatches"]);
    assert_eq!(resumed["activeTask"]["phase"], "pending");
}

#[test]
fn pair_codex_post_tool_use_mid_turn_bind_and_postcompact_regression() {
    use std::io::Write as _;
    use std::process::Stdio;

    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo-posttool");
    init_git_repo(&repo);
    let bin_dir = s.root.join("mock-codex-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let codex_bin = bin_dir.join("codex");
    std::fs::write(&codex_bin, "#!/bin/sh\nsleep 60\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let term = rpc_ok(
        &s,
        "terminal.run",
        serde_json::json!({ "cwd": repo.to_str().unwrap(), "argv": [codex_bin.display().to_string()] }),
    );
    let main_t = term["address"]
        .as_str()
        .or_else(|| term["terminal"]["address"].as_str())
        .unwrap_or_else(|| panic!("no address in {term}"))
        .to_owned();
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--lazy", "--sandbox", "false"]);

    let run_hook = |args: &[&str], payload: Value| -> Value {
        let mut cmd = s.cmd();
        cmd.env("H2_TERMINAL_ID", &main_t)
            .args(["checkpoint", "hook", "--source", "codex"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "hook failed: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let pre = |sid: &str, prompt: &str| {
        run_hook(
            &["--phase", "pre"],
            serde_json::json!({"hook_event_name":"UserPromptSubmit","session_id":sid,"prompt":prompt}),
        )
    };
    let post_tool = |sid: &str| {
        run_hook(
            &["--phase", "posttool"],
            serde_json::json!({"hook_event_name":"PostToolUse","session_id":sid,"tool_name":"shell"}),
        )
    };

    // Initial real prompt gets full onboarding.
    let first = pre("sid-1", "first turn");
    assert!(
        first["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").contains("<h2-pair event=\"bound\""),
        "{first}"
    );

    let status = || s.json(&["pair", "status", "--main", &main_t, "--compact"])["binding"].clone();
    let current = status();
    let id = current["awareness"]["noticeId"].as_str().unwrap();
    assert!(first["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains(id));
    assert_eq!(current["cwd"], repo.to_str().unwrap());
    assert_eq!(current["awareness"]["lastHook"], "UserPromptSubmit");
    assert!(current["awareness"]["acknowledgedMs"].is_null());
    let confirm = |who: &str, id: &str| {
        let out = s
            .cmd()
            .env("H2_TERMINAL_ID", who)
            .args(["--json", "pair", "acknowledge", "--notice-id", id])
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(if out.status.success() { &out.stdout } else { &out.stderr }).unwrap()
    };
    let other = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    assert!(confirm(&other, id)["error"].is_object());
    assert!(status()["awareness"]["acknowledgedMs"].is_null());
    let ack = confirm(&main_t, id);
    assert!(ack["acknowledgedMs"].is_u64(), "{ack}");
    assert_eq!(ack, confirm(&main_t, id));
    let checked = status();
    assert_eq!(checked["awareness"]["acknowledgedMs"], ack["acknowledgedMs"]);
    assert_eq!(checked["totalDispatches"], 0);
    assert!(checked["subAddr"].is_null());
    assert!(checked["activeDispatchId"].is_null());

    // PostCompact -> PostToolUse -> UserPromptSubmit: tool hook must not consume the full protocol.
    let post_compact = run_hook(
        &["--phase", "postcompact"],
        serde_json::json!({"hook_event_name":"PostCompact","session_id":"sid-1","trigger":"manual"}),
    );
    assert_eq!(post_compact, serde_json::json!({}));
    assert_eq!(s.json(&["pair", "status", "--main", &main_t])["binding"]["fullSpecInjectedEpoch"], 0);
    assert_ne!(status()["awareness"]["noticeId"], id);
    assert_eq!(confirm(&main_t, id)["error"]["kind"], "stale_notice");
    assert!(status()["awareness"]["acknowledgedMs"].is_null());
    assert_eq!(post_tool("sid-1"), serde_json::json!({}), "PostToolUse after PostCompact must stay silent");
    assert_eq!(
        s.json(&["pair", "status", "--main", &main_t])["binding"]["fullSpecInjectedEpoch"],
        0,
        "PostToolUse must not consume the full protocol reserved after PostCompact"
    );
    let after_pc = pre("sid-1", "continue after compact");
    assert!(
        after_pc["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").contains("<h2-pair event=\"bound\""),
        "{after_pc}"
    );

    // Rebind while the turn is active: stale sid cannot claim, active sid gets one mid-turn notice.
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main_t,
        "--agent",
        "fake",
        "--model",
        "next-model",
        "--lazy",
        "--sandbox",
        "false",
    ]);
    let before = s.json(&["pair", "status", "--main", &main_t])["binding"].clone();
    assert_eq!(before["fullSpecInjectedEpoch"], 1, "{before}");
    assert_eq!(before["bindingEpoch"], 2, "{before}");
    assert_eq!(post_tool("sid-old"), serde_json::json!({}), "stale session must not claim mid-turn notice");
    assert_eq!(
        s.json(&["pair", "status", "--main", &main_t])["binding"]["fullSpecInjectedEpoch"],
        1,
        "stale session must not consume mid-turn eligibility"
    );
    assert_eq!(status()["awareness"]["noticeId"], before["awareness"]["noticeId"]);
    let mid = post_tool("sid-1");
    assert_eq!(mid["hookSpecificOutput"]["hookEventName"], "PostToolUse", "{mid}");
    let mid_ctx = mid["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(mid_ctx.contains("<h2-pair event=\"bound-midturn\""), "{mid}");
    assert!(mid_ctx.contains("NOT a new user message or authorization"), "{mid}");
    assert_eq!(post_tool("sid-1"), serde_json::json!({}), "mid-turn bind notice must not repeat");
    let next = pre("sid-1", "continue");
    let next_ctx = next["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(next_ctx.contains("<h2-pair sub="), "{next}");
    assert!(!next_ctx.contains("event=\"bound\""), "{next}");

    // A terminal must never be woken by typing. Only a matching tool hook may claim a result.
    assert!(!s.h2(&["pair", "dispatch", "--main", &main_t, "--no-wait", "--wake-main", "invalid"]).status.success());
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--no-wait",
        "--sync-context",
        "false",
        "SH:echo untrusted-worker-detail",
    ]);
    let id = d["dispatchId"].as_str().unwrap();
    wait_until("async result ready", || {
        s.json(&["pair", "status", "--main", &main_t, "--compact"])["binding"]["latest"]["status"] == "done"
    });
    assert_eq!(post_tool("sid-old"), serde_json::json!({}));
    let hook = post_tool("sid-1");
    let note = hook["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or_default();
    assert!(note.contains("async-result") && note.contains(id) && !note.contains("untrusted-worker-detail"), "{hook}");
    assert_eq!(post_tool("sid-1"), serde_json::json!({}));

    // /clear resets the epoch; PostToolUse must not consume it and the next real prompt is full again.
    assert_eq!(pre("sid-1", "/clear"), serde_json::json!({}));
    assert_eq!(post_tool("sid-1"), serde_json::json!({}), "PostToolUse after /clear must stay silent");
    let after_clear = pre("sid-1", "fresh after clear");
    assert!(
        after_clear["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap_or("")
            .contains("<h2-pair event=\"bound\""),
        "{after_clear}"
    );
}

#[test]
fn pair_rebinding_the_same_worker_after_unbind_rejects_previous_confirmation() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo-rebind-notice");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let bind = || {
        s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false", "--lazy"]);
        s.json(&["pair", "status", "--main", &main, "--compact"])["binding"].clone()
    };
    let confirm = |id: &str, role: &str| {
        s.cmd()
            .env("H2_TERMINAL_ID", &main)
            .env("H2_PAIR_ROLE", role)
            .args(["--json", "pair", "acknowledge", "--notice-id", id])
            .output()
            .unwrap()
    };
    let first = bind();
    let prior = first["awareness"]["noticeId"].as_str().unwrap();
    assert!(!confirm(prior, "reviewer").status.success());
    let original = confirm(prior, "main");
    assert!(original.status.success());
    // Core restarts while the holder keeps the same process and conversation.
    s.json(&["server", "restart"]);
    let retried = confirm(prior, "main");
    assert!(retried.status.success(), "{}", String::from_utf8_lossy(&retried.stderr));
    assert_eq!(original.stdout, retried.stdout);
    let stats = s.json(&["pair", "stats", "--main", &main]);
    let observed = &stats["metrics"]["awarenessAcrossBinding"];
    assert_eq!(observed["confirmedBeforeDelivery"], 1);
    assert_eq!(observed["observedNotices"], 1);
    assert_eq!(observed["confirmed"], 1);
    assert_eq!(observed["delivered"], 0);
    assert_eq!(observed["withDispatch"], 0);
    s.json(&["pair", "unbind", "--main", &main]);
    assert!(!confirm(prior, "main").status.success());
    let second = bind();
    assert_eq!(first["bindingEpoch"], second["bindingEpoch"]);
    assert_ne!(second["awareness"]["noticeId"], prior);
    let stale = confirm(prior, "main");
    assert!(!stale.status.success());
    assert_eq!(serde_json::from_slice::<Value>(&stale.stderr).unwrap()["error"]["kind"], "stale_notice");
    let current = s.json(&["pair", "status", "--main", &main, "--compact"]);
    assert_eq!(current["binding"], second);
    assert_eq!(second["totalDispatches"], 0);
    assert!(second["subAddr"].is_null());
    assert!(second["awareness"]["acknowledgedMs"].is_null());
    assert_eq!(second["fullSpecInjectedEpoch"], 0);

    // Claude also reports automatic compaction via SessionStart without
    // submitting a slash command. Reserve one new full notice for the next turn.
    let hook = |phase: &str, payload: Value| {
        rpc_ok(
            &s,
            "checkpoint.hook",
            serde_json::json!({"terminal":main,"source":"claude","phase":phase,"payload":payload}),
        )
    };
    let submit = || {
        let result = hook("pre", serde_json::json!({"session_id":"same","prompt":"continue"}));
        result["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_owned()
    };
    assert!(submit().contains("event=\"bound\""));
    let b = s.json(&["pair", "status", "--main", &main, "--compact"]);
    let id = b["binding"]["awareness"]["noticeId"].as_str().unwrap();
    assert!(confirm(id, "main").status.success());
    hook("session-start", serde_json::json!({"session_id":"same","source":"compact"}));
    assert!(!confirm(id, "main").status.success());
    assert!(submit().contains("event=\"bound\""));
    assert!(submit().contains("<h2-pair sub="));
}

#[test]
fn claude_guard_checks_worktree_before_delivering_a_mid_turn_notice() {
    use std::io::Write;
    use std::process::Stdio;
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo-guard");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let guard = |source: &str, file: &str| {
        let mut child = s
            .cmd()
            .env("H2_TERMINAL_ID", &main)
            .env("H2_WORKTREE_ORIGIN", s.root.join("owner"))
            .env("H2_WORKTREE_PATH", &repo)
            .args(["checkpoint", "hook", "--source", source, "--phase", "guard"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let payload = serde_json::json!({"session_id":"guard-id","hook_event_name":"PreToolUse","tool_name":"Read",
            "tool_input":{"file_path":s.root.join(file)}});
        child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        child.wait_with_output().unwrap()
    };
    for source in ["claude", "codebuddy"] {
        rpc_ok(
            &s,
            "checkpoint.hook",
            serde_json::json!({"terminal":main,"source":source,"phase":"session-start",
            "payload":{"session_id":"guard-id","source":"startup"}}),
        );
        s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false", "--lazy"]);
        assert_eq!(guard(source, "owner/file").status.code(), Some(2));
        if source == "claude" {
            // The original holder and its pinned session survive, while the
            // in-memory mid-turn map is gone. A real tool hook can recover it.
            s.json(&["server", "restart"]);
        }
        let out = guard(source, "repo-guard/file");
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            reply["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or_default().contains("bound-midturn"),
            "{source}: {reply} {:?}",
            s.json(&["pair", "status", "--main", &main, "--compact"])
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&guard(source, "repo-guard/file").stdout).unwrap(),
            serde_json::json!({})
        );
        s.json(&["pair", "unbind", "--main", &main]);
    }
}

#[test]
fn resumed_claude_and_codex_sessions_receive_pair_hooks_and_bind_workers() {
    use std::io::Write as _;
    use std::process::Stdio;

    let mut s = Session::new();
    let bin_dir = s.root.join("mock-resume-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    for name in ["claude", "codex"] {
        let path = bin_dir.join(name);
        std::fs::write(&path, "#!/bin/sh\nsleep 60\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let base_path = std::env::var("PATH").unwrap_or_default();
    s.env.push(("PATH".into(), format!("{}:{base_path}", bin_dir.display())));
    configure_fake_preset(&s);

    for (agent, sid) in [("claude", "claude-resume-sid-1"), ("codex", "codex-resume-sid-2")] {
        let repo = s.root.join(format!("repo-resume-{agent}"));
        init_git_repo(&repo);
        let resume = herdr2::cli_sessions::build_full_access_resume_command(agent, sid);
        let cli: Vec<String> = resume.split_whitespace().map(str::to_owned).collect();
        let mut argv =
            vec!["/bin/sh".to_string(), "-c".to_string(), "\"$@\"; exec \"$0\" -i".to_string(), "/bin/sh".to_string()];
        argv.extend(cli);
        let term = rpc_ok(&s, "terminal.run", serde_json::json!({ "cwd": repo.to_str().unwrap(), "argv": argv }));
        let main_t = term["address"]
            .as_str()
            .or_else(|| term["terminal"]["address"].as_str())
            .unwrap_or_else(|| panic!("no address in {term}"))
            .to_owned();
        let info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": &main_t }));
        let actual: Vec<String> =
            info["argv"].as_array().unwrap().iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
        let joined = actual.join(" ");
        if agent == "claude" {
            assert!(actual.iter().any(|a| a == "--settings"), "{info}");
            assert!(joined.contains("claude-hooks.json"), "{info}");
        } else {
            assert_eq!(actual.iter().filter(|a| *a == "--no-daemon").count(), 1, "{info}");
            assert!(joined.contains("hooks.UserPromptSubmit"), "{info}");
            assert!(joined.contains("hooks.PostCompact"), "{info}");
            assert!(joined.contains("hooks.PostToolUse"), "{info}");
        }

        let status = s.json(&["pair", "status", "--main", &main_t, "--compact"]);
        assert!(status.get("manualCliMain").is_none(), "resumed {agent} must be managed: {status}");
        let bound =
            s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);
        assert!(bound["subAddr"].is_string(), "{agent}: {bound}");

        let mut cmd = s.cmd();
        cmd.env("H2_TERMINAL_ID", &main_t)
            .args(["checkpoint", "hook", "--source", agent, "--phase", "pre"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let payload = serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": sid,
            "prompt": "continue the resumed session"
        });
        child.stdin.as_mut().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{agent} hook failed: {}", String::from_utf8_lossy(&out.stderr));
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        let context = reply["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or_default();
        assert!(context.contains("<h2-pair event=\"bound\""), "{agent}: {reply}");
        let after = s.json(&["pair", "status", "--main", &main_t, "--compact"]);
        assert_eq!(after["binding"]["awareness"]["lastHook"], "UserPromptSubmit", "{agent}: {after}");
        s.json(&["pair", "unbind", "--main", &main_t]);
    }
}
