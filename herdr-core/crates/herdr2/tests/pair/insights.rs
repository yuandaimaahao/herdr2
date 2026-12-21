use super::*;

fn write_commit(dir: &std::path::Path, name: &str, content: &str) {
    std::fs::write(dir.join(name), content).unwrap();
    for args in [&["add", name][..], &["commit", "-m", "baseline"][..]] {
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
    }
}

#[test]
fn explore_preserves_pending_worker_and_denies_writes() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let bind = |sandbox: &str| {
        s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", sandbox])
    };
    let cmd = ["pair", "explore", "--mode", "restricted", "--main", &main, repo.to_str().unwrap()];
    bind("false");
    assert!(!s.h2(&cmd).status.success());
    s.json(&["pair", "unbind", "--main", &main]);
    bind("true");
    if !Command::new("bwrap").args(["--dev-bind", "/", "/", "--", "true"]).status().is_ok_and(|s| s.success()) {
        assert!(!s.h2(&cmd).status.success());
        return;
    }
    let task =
        s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo pending >> hello.txt"]);
    assert_eq!(task["status"], "pending", "{task}");
    let state = || s.json(&["pair", "status", "--main", &main])["binding"].clone();
    let before = state();
    let result = s.json(&cmd);
    let f = &result["findings"];
    assert_eq!(result["mode"], "restricted", "{result}");
    assert!(result.get("worktree").is_none(), "{result}");
    assert_eq!(f["summary"], "initial", "{result}");
    assert_eq!(f["evidence"][0]["reason"], "2");
    assert_eq!(f["callChain"], serde_json::json!(["allow-once", "reject-once", "reject-once", "reject-once"]));
    assert!(result.get("candidate").is_none());
    let after = state();
    for k in ["history", "activeTask", "subAddr", "totalDispatches"] {
        assert_eq!(before[k], after[k]);
    }
    assert_eq!(after["subLive"], true);
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
}

#[test]
fn worker_explore_reuses_bound_worker_context_and_owner_baseline() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let bound = s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    let sub = bound["subAddr"].as_str().expect("eager ACP worker").to_owned();
    let wt = bound["activeWorktree"].as_str().expect("isolated checkout").to_owned();
    let pid = get(&s, &sub)["pid"].as_u64().expect("worker pid");
    let before = s.json(&["pair", "status", "--main", &main])["binding"].clone();

    // Idle checkout refreshes to the owner's current baseline before the investigation starts.
    write_commit(&repo, "hello.txt", "baseline-v2\n");
    let question = "where is hello handled?";
    let result = s.json(&["pair", "explore", "--main", &main, question]);
    assert_eq!(result["mode"], "worker", "{result}");
    assert_eq!(result["worktree"], wt, "{result}");
    assert_ne!(result["baseCommit"], before["activeWorktreeBase"], "{result}");
    assert_eq!(result["findings"]["summary"], "baseline-v2", "{result}");
    assert_eq!(result["findings"]["callChain"], serde_json::json!(["fake_worker_explore"]));
    assert_eq!(result["findings"]["evidence"][0]["path"], "hello.txt");
    assert_eq!(result["findings"]["evidence"][0]["line"], 1);
    assert_eq!(result["findings"]["evidence"][0]["reason"], "baseline-v2");
    assert!(result.get("candidate").is_none(), "{result}");

    let after = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    for k in [
        "history",
        "activeDispatchId",
        "subAddr",
        "totalDispatches",
        "reviewRound",
        "consecutiveFailures",
        "activeWorktree",
    ] {
        assert_eq!(before[k], after[k], "exploration changed binding field {k}");
    }
    let stats = s.json(&["pair", "stats", "--main", &main]);
    assert_eq!(stats["metrics"]["exploreAcrossBinding"]["attempts"], 1, "{stats}");
    assert_eq!(stats["metrics"]["exploreAcrossBinding"]["worker"], 1);
    assert_eq!(stats["tasks"], serde_json::json!([]));
    assert!(!stats.to_string().contains(question));
    assert_eq!(after["activeWorktreeBase"], result["baseCommit"]);
    assert_eq!(get(&s, &sub)["pid"].as_u64(), Some(pid), "worker process must be reused");
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "baseline-v2\n");
    assert_eq!(std::fs::read_to_string(std::path::Path::new(&wt).join("hello.txt")).unwrap(), "baseline-v2\n");

    // Investigation context stays warm and continues into the next implementation dispatch.
    let dispatched =
        s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo implemented >> hello.txt"]);
    assert_eq!(dispatched["status"], "pending", "{dispatched}");
    assert_eq!(dispatched["subAddr"], sub);
    assert_eq!(dispatched["worktree"], wt);
    assert_eq!(dispatched["candidate"]["baseCommit"], result["baseCommit"], "{dispatched}");
    assert_eq!(get(&s, &sub)["pid"].as_u64(), Some(pid));
    let transcript = s.json(&["read", "--lines", "200", &sub])["text"].as_str().unwrap_or_default().to_owned();
    assert!(transcript.contains(question), "worker context lost investigation: {transcript}");
    assert!(transcript.contains("echo implemented"), "worker context lost next dispatch: {transcript}");
}

#[test]
fn worker_explore_preserves_pending_and_rework_checkout() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    let dispatched =
        s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo pending >> hello.txt"]);
    assert_eq!(dispatched["status"], "pending", "{dispatched}");
    let wt = dispatched["worktree"].as_str().unwrap().to_owned();
    let base = dispatched["candidate"]["baseCommit"].as_str().unwrap().to_owned();
    let check = |label: &str, expected_status: &str| {
        let before = s.json(&["pair", "status", "--main", &main])["binding"].clone();
        let question = format!("{label} examine candidate");
        let result = s.json(&["pair", "explore", "--main", &main, &question]);
        assert_eq!(result["mode"], "worker", "{result}");
        assert_eq!(result["worktree"], wt, "{result}");
        assert_eq!(result["baseCommit"], base, "{result}");
        assert_eq!(result["findings"]["summary"], "initial\npending", "{result}");
        assert_eq!(result["findings"]["evidence"][1]["line"], 2, "{result}");
        assert_eq!(result["findings"]["evidence"][1]["reason"], "pending", "{result}");
        assert!(result.get("candidate").is_none(), "{result}");
        let after = s.json(&["pair", "status", "--main", &main])["binding"].clone();
        for k in [
            "history",
            "activeDispatchId",
            "activeTask",
            "subAddr",
            "totalDispatches",
            "reviewRound",
            "consecutiveFailures",
            "activeWorktree",
            "activeWorktreeBase",
        ] {
            if before.get(k).is_some() || after.get(k).is_some() {
                assert_eq!(before[k], after[k], "{label}: exploration changed binding field {k}");
            }
        }
        let history = after["history"].as_array().unwrap();
        assert_eq!(history.last().unwrap()["status"], expected_status, "{label}: {after}");
        assert_eq!(std::fs::read_to_string(std::path::Path::new(&wt).join("hello.txt")).unwrap(), "initial\npending\n");
        assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
    };
    check("pending", "pending");
    let rejected = s.json(&["pair", "reject", "--main", &main, "--id", dispatched["dispatchId"].as_str().unwrap()]);
    assert_eq!(rejected["status"], "rejected", "{rejected}");
    check("rework", "rejected");
}

#[test]
fn worker_explore_rejects_drift_failures_busy_and_takeover() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let bound = s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    let wt = std::path::PathBuf::from(bound["activeWorktree"].as_str().unwrap());
    let before_active = s.json(&["pair", "status", "--main", &main])["binding"]["lastActiveMs"].as_u64().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let failed = rpc_raw(&s, "pair.explore", serde_json::json!({"main":main,"task":"EXPLORE_BAD_JSON"}));
    assert_eq!(failed["error"]["data"]["kind"], "invalid_params", "{failed}");
    let after_active = s.json(&["pair", "status", "--main", &main])["binding"]["lastActiveMs"].as_u64().unwrap();
    assert!(
        after_active > before_active,
        "failed investigation must refresh lastActiveMs: {before_active} -> {after_active}"
    );
    assert_eq!(std::fs::read_to_string(wt.join("hello.txt")).unwrap(), "initial\n");

    // Drift is reported even when the report itself fails, with the changed relative path, and
    // existing edits/candidate/dispatch state are never reverted.
    let before_drift = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    let drifted =
        rpc_raw(&s, "pair.explore", serde_json::json!({"main":main,"task":"EXPLORE_BAD_JSON EXPLORE_MODIFY"}));
    assert_eq!(drifted["error"]["data"]["kind"], "invalid_state", "{drifted}");
    let drift_msg = drifted["error"]["message"].as_str().unwrap_or("");
    assert!(drift_msg.contains("modified or drifted"), "{drifted}");
    assert!(drift_msg.contains("hello.txt"), "drift error must list the changed relative path: {drifted}");
    assert!(drift_msg.contains("changed paths:"), "{drifted}");
    assert_eq!(std::fs::read_to_string(wt.join("hello.txt")).unwrap(), "initial\nmodified-by-explorer\n");
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
    let after_drift = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    for k in ["history", "activeDispatchId", "subAddr", "totalDispatches", "activeWorktree", "activeWorktreeBase"] {
        assert_eq!(before_drift[k], after_drift[k], "drift changed binding field {k}");
    }

    // An active dispatch rejects investigation instead of injecting it into the running task.
    let running = s.json(&["pair", "dispatch", "--main", &main, "--no-wait", "--sync-context", "false", "SLEEP:5000"]);
    assert_eq!(running["status"], "dispatching", "{running}");
    let busy = rpc_raw(&s, "pair.explore", serde_json::json!({"main":main,"task":"while busy"}));
    assert_eq!(busy["error"]["data"]["kind"], "busy", "{busy}");
    s.json(&["pair", "reset", "--main", &main]);

    // Main takeover owns the checkout; investigation stays rejected until finish/rollback.
    let pending =
        s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo rework >> hello.txt"]);
    assert_eq!(pending["status"], "pending", "{pending}");
    let id = pending["dispatchId"].as_str().unwrap();
    s.json(&["pair", "reject", "--main", &main, "--id", id]);
    let takeover = s.json(&["pair", "takeover", "--main", &main, "--id", id]);
    assert_eq!(takeover["dispatchId"], id, "{takeover}");
    let owned = rpc_raw(&s, "pair.explore", serde_json::json!({"main":main,"task":"during takeover"}));
    assert_eq!(owned["error"]["data"]["kind"], "invalid_state", "{owned}");
}

#[test]
fn worker_explore_reports_only_new_drift_paths_on_pending_checkout() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let bound = s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    let pending = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        "SH:printf 'pending\\n' > pending.txt",
    ]);
    assert_eq!(pending["status"], "pending", "{pending}");
    let wt = std::path::PathBuf::from(pending["worktree"].as_str().unwrap());
    let candidate = pending["candidate"]["commit"].clone();
    let before = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    let drifted = rpc_raw(&s, "pair.explore", serde_json::json!({"main":main,"task":"EXPLORE_MODIFY pending"}));
    assert_eq!(drifted["error"]["data"]["kind"], "invalid_state", "{drifted}");
    let msg = drifted["error"]["message"].as_str().unwrap_or("");
    assert!(msg.contains("hello.txt"), "new drift path must be listed: {drifted}");
    assert!(!msg.contains("pending.txt"), "pre-existing pending edits must not be listed as new drift: {drifted}");
    assert_eq!(std::fs::read_to_string(wt.join("pending.txt")).unwrap(), "pending\n");
    assert_eq!(std::fs::read_to_string(wt.join("hello.txt")).unwrap(), "initial\nmodified-by-explorer\n");
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
    assert!(!repo.join("pending.txt").exists());
    let after = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    for k in ["history", "activeTask", "subAddr", "totalDispatches", "activeWorktree", "activeWorktreeBase"] {
        assert_eq!(before[k], after[k], "drift changed binding field {k}");
    }
    assert_eq!(after["history"][0]["candidate"]["commit"], candidate);
    assert_eq!(after["history"][0]["status"], "pending");
    assert_eq!(after["subAddr"], bound["subAddr"]);

    // Rewriting an already dirty file must still be attributed to this investigation.
    let again = rpc_raw(&s, "pair.explore", serde_json::json!({"main":main,"task":"EXPLORE_MODIFY again"}));
    let msg = again["error"]["message"].as_str().unwrap();
    assert!(msg.contains("hello.txt") && !msg.contains("pending.txt"), "{again}");
    let stale = s.json(&["pair", "merge", "--main", &main]);
    assert_eq!(stale["status"], "rejected_stale", "{stale}");
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
    assert!(!repo.join("pending.txt").exists());
}

#[test]
fn worker_explore_accepts_only_valid_final_acp_reply() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    let ok = s.json(&["pair", "explore", "--main", &main, "EXPLORE_PROGRESS_OK"]);
    assert_eq!(ok["mode"], "worker", "{ok}");
    assert_eq!(ok["findings"]["summary"], "progress-ok", "{ok}");
    assert_eq!(ok["findings"]["callChain"], serde_json::json!(["progress"]));
    assert_eq!(ok["findings"]["evidence"][0]["reason"], "progress");
    let bad = rpc_raw(&s, "pair.explore", serde_json::json!({"main":main,"task":"EXPLORE_PROGRESS_BAD"}));
    assert_eq!(bad["error"]["data"]["kind"], "invalid_params", "{bad}");
    assert!(bad.get("result").is_none(), "{bad}");
    let normal = s.json(&["pair", "explore", "--main", &main, "normal after invalid final"]);
    assert_eq!(normal["findings"]["summary"], "initial", "{normal}");
    assert_eq!(s.json(&["pair", "status", "--main", &main])["binding"]["totalDispatches"], 0);
}

#[test]
fn worker_explore_extracts_final_raw_json_from_echoed_cli_screen() {
    let s = Session::new();
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let mock = s.root.join("mock-cli-echo-explore.sh");
    // No transcript hook and terminal echo stays enabled: each turn prints progress before its
    // raw JSON report, leaving prior replies plus echoed prompt text on screen.
    let script = r#"#!/bin/sh
printf '\033]7501;state=idle:app=claude\033\\'
while IFS= read -r raw_line; do
  line=$(printf '%s' "$raw_line" | tr -d '\r')
  case "$line" in
    *"[Pair Investigation]"*)
      printf '\033]7501;state=working:app=claude\033\\'
      printf 'progress: reading files\n'
      case "$line" in
        *EXPLORE_STALE_REPORT*)
          printf '{"summary":"stale-progress","callChain":["stale"],"evidence":[{"path":"hello.txt","line":1,"reason":"stale"}],"openQuestions":[]}\n'
          printf 'not json final\n'
          ;;
        *SECOND_REPORT*)
          printf '{"summary":"second-report","callChain":["second"],"evidence":[{"path":"hello.txt","line":1,"reason":"second"}],"openQuestions":[]}\n'
          ;;
        *)
          printf '{"summary":"first-report","callChain":["first"],"evidence":[{"path":"hello.txt","line":1,"reason":"first"}],"openQuestions":[]}\n'
          ;;
      esac
      printf '\033]7501;state=idle:app=claude\033\\'
      ;;
  esac
done
"#;
    std::fs::write(&mock, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&[
        "pair",
        "bind",
        "--main",
        &main,
        "--kind",
        "cli",
        "--agent",
        "claude",
        "--arg",
        mock.to_str().unwrap(),
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    let first = s.json(&["pair", "explore", "--main", &main, "first question"]);
    assert_eq!(first["mode"], "worker", "{first}");
    assert_eq!(first["findings"]["summary"], "first-report", "{first}");
    assert_eq!(first["findings"]["callChain"], serde_json::json!(["first"]));
    let second = s.json(&["pair", "explore", "--main", &main, "SECOND_REPORT question"]);
    assert_eq!(second["mode"], "worker", "{second}");
    assert_eq!(second["findings"]["summary"], "second-report", "{second}");
    assert_eq!(second["findings"]["callChain"], serde_json::json!(["second"]));
    assert_eq!(second["findings"]["evidence"][0]["reason"], "second");
    // A progress report followed by an invalid final reply must fail, not fall back to the old
    // screen report or to a valid-looking report echoed inside the prompt/question.
    let stale_task = r#"EXPLORE_STALE_REPORT {"summary":"echoed","callChain":["echo"],"evidence":[{"path":"hello.txt","line":1,"reason":"echo"}],"openQuestions":[]}"#;
    let stale = rpc_raw(&s, "pair.explore", serde_json::json!({"main":main,"task":stale_task}));
    assert_eq!(stale["error"]["data"]["kind"], "invalid_params", "{stale}");
    assert!(stale.get("result").is_none(), "{stale}");
    let third = s.json(&["pair", "explore", "--main", &main, "SECOND_REPORT after failure"]);
    assert_eq!(third["findings"]["summary"], "second-report", "{third}");
    let binding = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    assert_eq!(binding["totalDispatches"], 0);
    assert_eq!(binding["history"].as_array().map_or(0, Vec::len), 0);
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
}

#[test]
fn worker_explore_settles_fresh_done_report_without_working_pulse() {
    let mut s = Session::new();
    // A CLI that never pulses `working` never advances `turn`, so every send would otherwise
    // eat the full start-detection window; keep it short so the test measures the settle.
    s.env.push(("H2_STARTED_MS".into(), "800".into()));
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let mock = s.root.join("mock-cli-done-explore.sh");
    // Echo stays enabled and there is no transcript hook: the only completion signal is the
    // CLI's own OSC 7501 root `done` report, emitted after the raw JSON without any
    // `working` pulse ever firing (turn stays 0 forever).
    let script = r#"#!/bin/sh
printf '\033]7501;state=idle:app=claude-code\033\\'
while IFS= read -r raw_line; do
  line=$(printf '%s' "$raw_line" | tr -d '\r')
  case "$line" in
    *"[Pair Investigation]"*)
      case "$line" in
        *EXPLORE_DONE_PAUSE*)
          printf '{"summary":"progress-not-final","callChain":["prog"],"evidence":[{"path":"hello.txt","line":1,"reason":"prog"}],"openQuestions":[]}\n'
          sleep 4
          printf '{"summary":"final-after-pause","callChain":["fin"],"evidence":[{"path":"hello.txt","line":1,"reason":"fin"}],"openQuestions":[]}\n'
          printf '\033]7501;state=done:app=claude-code\033\\'
          ;;
        *EXPLORE_DONE_BAD*)
          printf '{"summary":"half'
          printf '\033]7501;state=done:app=claude-code\033\\'
          ;;
        *)
          printf '{"summary":"done-report","callChain":["fn"],"evidence":[{"path":"hello.txt","line":1,"reason":"done"}],"openQuestions":[]}\n'
          printf '\033]7501;state=done:app=claude-code\033\\'
          ;;
      esac
      ;;
  esac
done
"#;
    std::fs::write(&mock, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&[
        "pair",
        "bind",
        "--main",
        &main,
        "--kind",
        "cli",
        "--agent",
        "claude",
        "--arg",
        mock.to_str().unwrap(),
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    // Timeout guard: a regression re-hangs the settle until the 300 s stall watchdog; fail
    // fast instead of burning it (the failing call keeps running server-side, but the test
    // has already failed and Drop stops the session).
    let explore = |task: &str| -> Value {
        let mut cmd = s.cmd();
        cmd.args(["--json", "pair", "explore", "--main", &main, task])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let name = task.to_string();
        let child = cmd.spawn().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let parsed = child.wait_with_output().map_err(|e| e.to_string()).and_then(|out| {
                if !out.status.success() {
                    return Err(format!(
                        "h2 pair explore failed: {} | {}",
                        out.status,
                        String::from_utf8_lossy(&out.stderr)
                    ));
                }
                serde_json::from_slice(&out.stdout).map_err(|e| format!("bad json ({e})"))
            });
            let _ = tx.send(parsed);
        });
        match rx.recv_timeout(std::time::Duration::from_secs(45)) {
            Ok(Ok(value)) => value,
            Ok(Err(e)) => panic!("explore {name:?}: {e}"),
            Err(_) => panic!("pair explore {name:?} still hanging after 45 s"),
        }
    };
    // Fresh round: idle -> answer -> done, no working pulse, no Esc, far under the stall.
    let started = std::time::Instant::now();
    let first = explore("first question");
    assert_eq!(first["mode"], "worker", "{first}");
    assert_eq!(first["findings"]["summary"], "done-report", "{first}");
    assert_eq!(first["findings"]["callChain"], serde_json::json!(["fn"]));
    assert!(started.elapsed() < std::time::Duration::from_secs(40), "settle hung: {:?}", started.elapsed());
    // Trap case: the previous round's `done` is still the word; this round prints a
    // plausible progress JSON, pauses 4 s (quiet past every threshold), then gives the
    // final JSON and a FRESH done. The pause must never be mistaken for completion.
    let paused = explore("EXPLORE_DONE_PAUSE question");
    assert_eq!(paused["findings"]["summary"], "final-after-pause", "{paused}");
    assert_eq!(paused["findings"]["evidence"][0]["reason"], "fin");
    // A half report under a fresh done settles but must fail parsing, never succeed.
    let bad = rpc_raw(&s, "pair.explore", serde_json::json!({"main":main,"task":"EXPLORE_DONE_BAD question"}));
    assert_eq!(bad["error"]["data"]["kind"], "invalid_params", "{bad}");
    assert!(bad.get("result").is_none(), "{bad}");
    // The healthy shape and the binding stay intact afterwards.
    let next = explore("normal after done settle");
    assert_eq!(next["findings"]["summary"], "done-report", "{next}");
    let binding = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    assert_eq!(binding["totalDispatches"], 0);
    assert_eq!(binding["history"].as_array().map_or(0, Vec::len), 0);
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
}

#[test]
fn worker_explore_terminates_blocked_turn_before_unlock() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--permissions",
        "approve-reads",
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    let blocked = rpc_raw(&s, "pair.explore", serde_json::json!({"main":main,"task":"EXPLORE_BLOCK"}));
    assert_eq!(blocked["error"]["data"]["kind"], "unavailable", "{blocked}");
    let status = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    assert_eq!(status["subLive"], false, "blocked investigation worker must be terminated: {status}");
    assert!(status["pendingPermission"].is_null(), "blocked investigation must not leave a pending prompt: {status}");
    let next = s.json(&["pair", "explore", "--main", &main, "normal after blocked"]);
    assert_eq!(next["findings"]["summary"], "initial", "{next}");
    assert_eq!(s.json(&["pair", "status", "--main", &main])["binding"]["totalDispatches"], 0);
}

#[test]
fn worker_explore_reuses_cli_worker_and_checkout() {
    let s = Session::new();
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let mock = s.root.join("mock-cli-explore.sh");
    let script = r#"#!/bin/sh
stty -echo 2>/dev/null || true
printf '\033]7501;state=idle:app=claude\033\\'
while IFS= read -r raw_line; do
  line=$(printf '%s' "$raw_line" | tr -d '\r')
  case "$line" in
    *"[Pair Investigation]"*)
      printf '\033]7501;state=working:app=claude\033\\'
      printf '{"summary":"cli-explore","callChain":["cli_fn"],"evidence":[{"path":"hello.txt","line":1,"reason":"cli"}],"openQuestions":[]}\n'
      printf '\033]7501;state=idle:app=claude\033\\'
      ;;
    *"[Pair Dispatch"*)
      printf '\033]7501;state=working:app=claude\033\\'
      printf 'cli-impl\n' >> hello.txt
      printf '\033]7501;state=idle:app=claude\033\\'
      ;;
  esac
done
"#;
    std::fs::write(&mock, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let bound = s.json(&[
        "pair",
        "bind",
        "--main",
        &main,
        "--kind",
        "cli",
        "--agent",
        "claude",
        "--arg",
        mock.to_str().unwrap(),
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    let sub = bound["subAddr"].as_str().expect("CLI worker").to_owned();
    let wt = bound["activeWorktree"].as_str().expect("isolated checkout").to_owned();
    let result = s.json(&["pair", "explore", "--main", &main, "cli question"]);
    assert_eq!(result["mode"], "worker", "{result}");
    assert_eq!(result["worktree"], wt, "{result}");
    assert_eq!(result["findings"]["summary"], "cli-explore", "{result}");
    assert_eq!(result["findings"]["callChain"], serde_json::json!(["cli_fn"]));
    assert_eq!(result["findings"]["evidence"][0]["reason"], "cli");
    let after = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    assert_eq!(after["subAddr"], sub);
    assert_eq!(after["totalDispatches"], 0);
    assert_eq!(after["history"].as_array().map_or(0, Vec::len), 0);
    let dispatched = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "impl task"]);
    assert_eq!(dispatched["status"], "pending", "{dispatched}");
    assert_eq!(dispatched["subAddr"], sub);
    assert_eq!(dispatched["worktree"], wt);
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
    assert_eq!(std::fs::read_to_string(std::path::Path::new(&wt).join("hello.txt")).unwrap(), "initial\ncli-impl\n");
}

#[test]
fn inspect_tracks_reversions_and_never_approves() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let dispatch = |task: &str| {
        s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "--verify", "test -f hello.txt", task])
    };
    let inspect = |id: &str| s.json(&["pair", "inspect", "--main", &main, "--id", id]);
    let first = dispatch("SH:echo first >> hello.txt");
    let id = first["dispatchId"].as_str().unwrap();
    let sha = first["candidate"]["commit"].as_str().unwrap();
    let view = inspect(id);
    assert_eq!(view["scope"], "full");
    assert_eq!(view["completeLocalPatch"], true);
    assert_eq!(view["navigation"][0]["path"], "hello.txt");
    assert_eq!(view["recorded"], false);
    assert!(!s.h2(&["pair", "inspect", "--main", &main, "--id", id, "--candidate", "bad"]).status.success());
    let read = s.json(&["pair", "inspect", "--main", &main, "--id", id, "--candidate", sha]);
    assert_eq!(read["recorded"], true);
    assert_eq!(inspect(id)["scope"], "unchanged");
    s.json(&["pair", "reject", "--main", &main, "--id", id]);
    assert!(!s.h2(&["pair", "merge", "--main", &main, "--id", id, "--candidate", sha]).status.success());
    let second = dispatch("SH:echo initial > hello.txt && echo new > auth_token.rs");
    let next = second["dispatchId"].as_str().unwrap();
    let review = inspect(next);
    assert_eq!(review["scope"], "incremental", "{review}");
    assert!(review["patch"].as_str().unwrap().contains("-first"));
    assert_eq!(review["recorded"], false);
    assert_eq!(review["cumulativeFiles"], 1);
    assert_eq!(review["completeLocalPatch"], false);
    assert_eq!(review["navigation"][0]["changedSinceRead"], true);
    let auth = review["navigation"].as_array().unwrap().iter().find(|entry| entry["path"] == "auth_token.rs").unwrap();
    assert_eq!(auth["signals"], serde_json::json!([]));
    let stats = s.json(&["pair", "stats", "--main", &main]);
    assert!(stats["tasks"][0]["attempts"][0]["checkoutMs"].is_number());
    assert!(stats["tasks"][0]["attempts"][0]["decisionLatencyMs"].is_number());
    assert_eq!(stats["tasks"][0]["collaboration"]["ownerReturns"], 1);
    assert_eq!(stats["metrics"]["firstRoundAcceptanceRate"], Value::Null);
    assert!(!s.h2(&["pair", "inspect", "--main", &main, "--id", next, "--candidate", sha]).status.success());
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
}

#[test]
fn main_acp_is_metered_once_and_plan_aliases_compact_status() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("owner");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--cwd", repo.to_str().unwrap(), "--prompt", "ready"]);
    wait_until("main ready", || get(&s, &main)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let compact = || s.json(&["pair", "status", "--compact", "--main", &main]);
    let idle = compact();
    assert_eq!(idle["binding"]["reviewerEnabled"], false);
    assert!(idle.get("action").is_none());
    for risk in ["low", "high", "unknown"] {
        let plan =
            s.json(&["pair", "plan", "--main", &main, "--risk", risk, "--files", "auth.rs", "--verify", "exit 9"]);
        assert_eq!(plan, idle);
    }
    let task = "TOKENS:46:13\nSH:echo pending >> hello.txt";
    let task_lines: Vec<String> = task.lines().map(shell_quote).collect();
    let verify = shell_quote("grep pending hello.txt");
    let prompt = format!(
        "TOKENS:107:19\nSH:printf '%s\\n' {} | \"$H2_BIN\" --json pair dispatch --main {main} --compact --sync-context false --verify {verify} --stdin",
        task_lines.join(" ")
    );
    s.json(&["send", "--wait", &main, &prompt]);
    let state = s.json(&["pair", "status", "--main", &main]);
    let record = &state["binding"]["history"][0];
    assert_eq!(record["status"], "pending", "{record}");
    let id = record["id"].as_str().unwrap();
    let result = s.json(&["pair", "stats", "--main", &main, "--task-id", id]);
    let task = &result["tasks"][0];
    assert_eq!(task["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(task["roles"]["main"]["inputTokens"], 107, "{record}");
    assert_eq!(task["roles"]["worker"]["outputTokens"], 13, "{record}");
    assert!(task["reportedCostUsd"].is_null());
    assert_eq!(task["costIncomplete"], true);
    let pending = s.json(&["pair", "plan", "--main", &main, "--new-task"]);
    assert_eq!(pending, compact());
    let active = &pending["binding"]["activeTask"];
    assert_eq!(active["phase"], "pending");
    assert!(active["nextActions"].as_array().unwrap().contains(&Value::from("reject")));
    assert!(!s.h2(&["pair", "stats", "--main", &main, "--task-id", "missing"]).status.success());
}
