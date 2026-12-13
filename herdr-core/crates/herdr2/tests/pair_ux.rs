//! Pair Mode UX integration tests: PreInvocation intra-turn dedup, strict-files & vendor collateral
//! reverts, one-round verify auto-fix, independent verify always-executes regressions, and
//! sibling-session workspace conflict warnings.

mod common;

use common::*;
use serde_json::Value;
use std::io::Write as _;
use std::process::{Command, Stdio};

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
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "initial"]);
}

fn configure_fake_preset(s: &Session) {
    let parts: Vec<String> = fake_acp_spec().split_whitespace().map(|p| format!("{p:?}")).collect();
    let conf_dir = s.root.join("config/herdr2");
    std::fs::create_dir_all(&conf_dir).unwrap();
    std::fs::write(conf_dir.join("config.toml"), format!("[agents]\nfake = [{}]\n", parts.join(", "))).unwrap();
}

fn rpc_ok(s: &Session, method: &str, params: Value) -> Value {
    if !s.connect_ok() {
        let _ = s.json(&["ls"]);
    }
    let mut c = s.connect();
    let _ = c.call(1, "hello", serde_json::json!({ "generation": 1 }));
    let resp = c.call(2, method, params);
    assert!(resp.get("error").is_none(), "rpc {method} failed: {resp}");
    resp["result"].clone()
}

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
    let term = rpc_ok(s, "terminal.run", serde_json::json!({ "cwd": cwd, "argv": [claude_bin.display().to_string()] }));
    term["address"]
        .as_str()
        .or_else(|| term["terminal"]["address"].as_str())
        .unwrap_or_else(|| panic!("no address in {term}"))
        .to_owned()
}

/// Runs a `checkpoint hook` for `main_t` with a JSON stdin payload and returns the stdout JSON.
fn run_hook(s: &Session, main_t: &str, source: &str, extra: &[&str], payload: Value) -> Value {
    let mut cmd = s.cmd();
    cmd.env("H2_TERMINAL_ID", main_t)
        .args(["checkpoint", "hook", "--source", source])
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    child.stdin.as_mut().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "hook failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

fn read_file(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn pre_invocation_hook_deduplicates_intra_turn_steps_and_refreshes_on_new_turn() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-preinv");
    init_git_repo(&repo_dir);
    let main_t = spawn_mock_claude_terminal(&s, repo_dir.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    let hook = |payload: Value| -> Value { run_hook(&s, &main_t, "agy", &["--event", "PreInvocation"], payload) };
    let sys_msg = |h: &Value| -> String {
        h["injectSteps"][0]["systemMessage"]["systemMessage"].as_str().expect("systemMessage").to_owned()
    };

    // Turn 1: first PreInvocation injects the full onboarding spec.
    let h1 = hook(serde_json::json!({ "conversationId": "cid-1", "lastUserInput": "first user turn" }));
    assert!(sys_msg(&h1).contains("<h2-pair event=\"bound\""), "{}", sys_msg(&h1));

    // Same-turn tool steps: identical prompt, then no prompt at all — zero intra-turn spam.
    let h2 = hook(serde_json::json!({ "conversationId": "cid-1", "lastUserInput": "first user turn" }));
    assert!(h2.get("injectSteps").is_none(), "same-turn repeat must be deduplicated: {h2}");
    let h3 = hook(serde_json::json!({ "conversationId": "cid-1" }));
    assert!(h3.get("injectSteps").is_none(), "no-prompt repeat must be deduplicated: {h3}");

    // Turn 2: a new user prompt refreshes the (now compact) micro-anchor exactly once.
    let h4 = hook(serde_json::json!({ "conversationId": "cid-1", "lastUserInput": "second user turn" }));
    assert!(sys_msg(&h4).contains("<h2-pair sub="), "{}", sys_msg(&h4));
    let h5 = hook(serde_json::json!({ "conversationId": "cid-1", "lastUserInput": "second user turn" }));
    assert!(h5.get("injectSteps").is_none(), "turn-2 repeat must be deduplicated: {h5}");

    // Unbind: the next PreInvocation immediately injects the one-shot unbound notice.
    s.json(&["pair", "unbind", "--main", &main_t]);
    let h6 = hook(serde_json::json!({ "conversationId": "cid-1", "lastUserInput": "third user turn" }));
    assert!(sys_msg(&h6).contains("<h2-pair event=\"unbound\">"), "{}", sys_msg(&h6));
}

#[test]
fn strict_files_and_vendor_collateral_protection_revert_unhinted_edits() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-strict");
    init_git_repo(&repo_dir);
    std::fs::create_dir_all(repo_dir.join("vendor")).unwrap();
    std::fs::write(repo_dir.join("vendor/dep.rs"), "orig\n").unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
    };
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "vendor"]);

    let main_t = spawn_mock_claude_terminal(&s, repo_dir.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    // Dispatch 1 (default): vendor tree edits are auto-reverted before verification, while other
    // out-of-hint files stay audited in `unhintedFiles`.
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        "test -f hello.txt",
        "--sync-context",
        "false",
        "SH:printf 'ok\\n' > hello.txt && printf 'bad\\n' > vendor/dep.rs && printf 'extra\\n' > note.txt",
    ]);
    assert_eq!(d1["status"], "pending", "{d1}");
    s.json(&["pair", "merge", "--main", &main_t]);
    assert_eq!(read_file(&repo_dir.join("hello.txt")), "ok\n", "{d1}");
    assert_eq!(read_file(&repo_dir.join("vendor/dep.rs")), "orig\n", "vendor must be auto-reverted: {d1}");
    let reverted: Vec<&str> =
        d1["revertedUnhintedFiles"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(reverted.contains(&"vendor/dep.rs"), "{d1}");
    let unhinted: Vec<&str> = d1["unhintedFiles"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(unhinted.contains(&"note.txt"), "note.txt must stay audited: {d1}");
    assert_eq!(d1["verify"]["ok"], true, "{d1}");

    // Dispatch 2 (--strict-files): every out-of-hint edit is reverted, nothing left to audit.
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--strict-files",
        "--verify",
        "test -f hello.txt",
        "--sync-context",
        "false",
        "SH:printf 'ok2\\n' > hello.txt && printf 'rogue\\n' > rogue.txt",
    ]);
    assert_eq!(d2["status"], "pending", "{d2}");
    s.json(&["pair", "merge", "--main", &main_t]);
    assert!(!repo_dir.join("rogue.txt").exists(), "rogue.txt must be reverted: {d2}");
    assert_eq!(read_file(&repo_dir.join("hello.txt")), "ok2\n", "{d2}");
    let reverted2: Vec<&str> =
        d2["revertedUnhintedFiles"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(reverted2.contains(&"rogue.txt"), "{d2}");
    let unhinted2: Vec<&str> =
        d2["unhintedFiles"].as_array().map(Vec::as_slice).unwrap_or(&[]).iter().filter_map(Value::as_str).collect();
    assert!(unhinted2.is_empty(), "strict revert must empty the unhinted audit: {d2}");
}

#[test]
fn verify_one_round_auto_fix_recovers_actionable_failure_and_respects_no_auto_fix() {
    let s = Session::new();
    let repo_dir = s.root.join("repo-autofix");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // Mock interactive CLI sub-agent: first dispatch writes "broken"; the verify auto-fix prompt
    // (single flattened line containing `verify auto-fix`) writes "fixed" and reports via JSONL.
    let bin_dir = s.root.join("mock-cli-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let mock = bin_dir.join("mock-autofix-sub.sh");
    let transcript = s.root.join("autofix-transcript.jsonl");
    let h2_bin = s.bin.display().to_string();
    let tr = transcript.display().to_string();
    let script = format!(
        r#"#!/bin/sh
stty -echo 2>/dev/null || true
H2_BIN={h2_bin}
printf '\033]7501;state=idle:app=claude\033\\'
while IFS= read -r raw_line; do
  line=$(printf '%s' "$raw_line" | tr -d '\r')
  case "$line" in
    *"verify auto-fix"*)
      printf '\033]7501;state=working:app=claude\033\\'
      printf 'fixed\n' > hello.txt
      printf '{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"Auto-fixed hello.txt"}}]}}}}\n' >> "{tr}"
      "$H2_BIN" checkpoint hook --source claude --phase post <<EOF >/dev/null 2>&1 || true
{{"session_id":"autofix-sid","transcript_path":"{tr}"}}
EOF
      printf 'Auto-fixed hello.txt\n'
      printf '\033]7501;state=idle:app=claude\033\\'
      ;;
    *"[Pair Dispatch"*)
      printf '\033]7501;state=working:app=claude\033\\'
      printf 'broken\n' > hello.txt
      printf '{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"Wrote broken token"}}]}}}}\n' >> "{tr}"
      "$H2_BIN" checkpoint hook --source claude --phase post <<EOF >/dev/null 2>&1 || true
{{"session_id":"autofix-sid","transcript_path":"{tr}"}}
EOF
      printf 'Wrote broken token\n'
      printf '\033]7501;state=idle:app=claude\033\\'
      ;;
  esac
done
"#,
        h2_bin = h2_bin,
        tr = tr,
    );

    std::fs::write(&mock, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    s.json(&[
        "pair",
        "bind",
        "--main",
        &main_t,
        "--kind",
        "cli",
        "--agent",
        "claude",
        "--arg",
        mock.display().to_string().as_str(),
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    let verify_cmd = "grep -q fixed hello.txt || { echo 'missing fixed token' >&2; exit 1; }";

    // Round 1: verify fails on "broken", the harness sends ONE auto-fix prompt, re-verify passes.
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        verify_cmd,
        "write the token",
    ]);
    assert_eq!(d1["status"], "pending", "{d1}");
    s.json(&["pair", "merge", "--main", &main_t]);
    assert_eq!(d1["verify"]["ok"], true, "{d1}");
    assert_eq!(d1["verify"]["autoRetried"], true, "{d1}");
    assert_eq!(d1["verify"]["verifiedCommit"], d1["candidate"]["commit"]);
    assert!(d1["summary"].as_str().unwrap_or("").contains("after 1 auto-fix"), "{d1}");
    assert_eq!(read_file(&repo_dir.join("hello.txt")), "fixed\n", "{d1}");

    // Round 2 (--auto-fix false): the same actionable failure stays failed with no retry round.
    std::fs::write(repo_dir.join("hello.txt"), "init\n").unwrap();
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        verify_cmd,
        "--auto-fix",
        "false",
        "write the token again",
    ]);
    assert_eq!(d2["status"], "verify_failed", "{d2}");
    assert!(d2["verify"]["autoRetried"].is_null() || d2["verify"]["autoRetried"] == false, "{d2}");
}

/// `skippedDuplicate` is `#[serde(skip_serializing_if = "is_false")]`: absent or literal false.
fn not_deduped(v: &Value) -> bool {
    v["skippedDuplicate"].is_null() || v["skippedDuplicate"].as_bool() == Some(false)
}

#[test]
fn verify_executes_even_when_sub_echoes_the_failing_command() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-echo-fail");
    init_git_repo(&repo_dir);
    let main_t = spawn_mock_claude_terminal(&s, repo_dir.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    // The sub-agent merely echoes the verify command text (its tool-call title contains the exact
    // command, completed cleanly). That transcript echo must never substitute for verification:
    // Core executes the failing command itself and reports the real failure.
    let verify_cmd = "grep -q sentinel hello.txt";
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--verify",
        verify_cmd,
        "--auto-fix",
        "false",
        "--sync-context",
        "false",
        "SH:echo grep -q sentinel hello.txt",
    ]);
    assert_eq!(d["status"], "verify_failed", "{d}");
    assert_eq!(d["verify"]["ok"], false, "{d}");
    assert_eq!(d["verify"]["exitCode"], 1, "{d}");
    assert!(not_deduped(&d["verify"]), "verify must be Core-executed, not deduped: {d}");
}

#[test]
fn verify_runs_exactly_once_despite_sub_executing_same_command_twice() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-twice");
    init_git_repo(&repo_dir);
    let main_t = spawn_mock_claude_terminal(&s, repo_dir.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    // The verify command appends to a counter file. The sub-agent executes the exact command
    // twice (2 appends), then Core must execute it once in a fresh checkout (3rd append) instead of
    // trusting the sub's clean runs.
    let verify_cmd = "printf 'run\\n' >> verify-runs.txt && wc -l < verify-runs.txt";
    let task = format!("SH:{verify_cmd}\nSH:{verify_cmd}");
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "verify-runs.txt",
        "--verify",
        verify_cmd,
        "--sync-context",
        "false",
        task.as_str(),
    ]);
    assert_eq!(d["status"], "workspace_changed", "{d}");
    assert_eq!(d["verify"]["ok"], false, "{d}");
    assert_eq!(d["verify"]["exitCode"], 0, "{d}");
    assert_eq!(d["verify"]["changedFiles"], serde_json::json!(["verify-runs.txt"]));
    assert!(d["verify"]["output"].as_str().unwrap().starts_with('3'), "{d}");
    assert!(not_deduped(&d["verify"]), "verify must be Core-executed, not deduped: {d}");
    let runs = read_file(&std::path::Path::new(d["worktree"].as_str().unwrap()).join("verify-runs.txt"));
    assert_eq!(runs.lines().count(), 2, "Core must leave both worker runs untouched: {runs}{d}");
}

#[test]
fn strict_files_cleanup_invalidates_sub_verify_run() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-strict-verify");
    init_git_repo(&repo_dir);
    let main_t = spawn_mock_claude_terminal(&s, repo_dir.to_str().unwrap());
    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    // The sub writes an out-of-hint rogue file and then runs the exact verify command cleanly
    // (it passes while rogue.txt exists). Core's strict-files revert deletes rogue.txt BEFORE
    // verifying, so Core's own run must fail — the sub's clean transcript run must not be
    // trusted over Core's post-cleanup workspace state.
    let task = "SH:printf 'rogue\\n' > rogue.txt\nSH:test -f rogue.txt";
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--strict-files",
        "--verify",
        "test -f rogue.txt",
        "--auto-fix",
        "false",
        "--sync-context",
        "false",
        task,
    ]);
    assert_eq!(d["status"], "verify_failed", "{d}");
    assert_eq!(d["verify"]["ok"], false, "{d}");
    assert_eq!(d["verify"]["exitCode"], 1, "{d}");
    assert!(!repo_dir.join("rogue.txt").exists(), "strict revert must remove rogue.txt: {d}");
    assert!(not_deduped(&d["verify"]), "verify must be Core-executed, not deduped: {d}");
}

#[test]
fn workspace_conflict_detector_warns_when_sibling_terminal_runs_cargo_clean() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-conflict");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    s.json(&["pair", "bind", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    // Sibling session in the same workspace running a heavy build-target operation.
    let sibling = rpc_ok(
        &s,
        "terminal.run",
        serde_json::json!({ "cwd": repo_str, "argv": ["sh", "-c", "cargo clean; sleep 30"] }),
    );
    let sibling_t = sibling["address"].as_str().or_else(|| sibling["terminal"]["address"].as_str()).unwrap().to_owned();

    // Wait until the OS-sampled foreground (cwd + argv) of the sibling is visible to Core.
    wait_until("sibling foreground sampled", || {
        let info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": sibling_t }));
        info["foreground"]["cwd"].as_str().is_some_and(|c| c == repo_str)
            && info["foreground"]["argv"]
                .as_array()
                .is_some_and(|a| a.iter().filter_map(Value::as_str).any(|v| v.contains("cargo clean")))
    });

    let h = run_hook(
        &s,
        &main_t,
        "claude",
        &["--phase", "pre"],
        serde_json::json!({ "session_id": "ws-sid-1", "prompt": "refactor the build" }),
    );
    let ctx = h["hookSpecificOutput"]["additionalContext"].as_str().expect("additionalContext");
    assert!(ctx.contains("Sibling session"), "{ctx}");
    assert!(ctx.contains("avoid concurrent build/target contention"), "{ctx}");
}
