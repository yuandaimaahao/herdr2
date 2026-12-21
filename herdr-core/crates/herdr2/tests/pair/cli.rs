use super::*;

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
    assert!(d1["verify"].is_null());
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

    // 3. Take over and discard the second edit without losing the warm terminal.
    s.json(&["pair", "reject", "--main", &main_t]);
    let id = d2["dispatchId"].as_str().unwrap();
    s.json(&["pair", "takeover", "--main", &main_t, "--id", id]);
    let during = s.json(&["pair", "status", "--main", &main_t]);
    assert_eq!(during["binding"]["subAddr"], sub_t);
    assert_eq!(during["binding"]["subLive"], true);
    let preview = s.json(&["pair", "rollback", "--main", &main_t, "--dry-run"]);
    let tree = preview["expectedTree"].as_str().unwrap();
    s.json(&["pair", "rollback", "--main", &main_t, "--id", id, "--expected-tree", tree]);

    // 4. Interactive `[y/n]` confirmation prompt in CLI PTY surfaces `status == "blocked"` + `pendingPermission`,
    //    and `h2 approve <sub_t2>` bridges `y` + Enter into the PTY! (Files land in the worktree.)
    let d_perm = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "CLI_CMD:ask-perm"]);
    assert_eq!(d_perm["subAddr"], sub_t);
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
    let bound = s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t]);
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

    // Missing ACP IDs report `no agent`. Compact output omits catalogs.
    let (_, missing_acp_err) = s.err(&["--json", "get", "a9999"]);
    assert!(
        missing_acp_err["error"]["message"].as_str().unwrap_or("").contains("no agent"),
        "expected 'no agent' for missing ACP ID, got: {missing_acp_err}"
    );
    let fresh = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "after-reset"]);
    let sub_4 = fresh["subAddr"].as_str().unwrap();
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
    let d_blocked = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        "--verify",
        "grep -q normal-ok normal.txt",
        "CLI_CMD:normal",
    ]);
    assert_eq!(d_blocked["status"], "blocked", "startup dialog must surface as blocked, not kill CLI: {d_blocked}");
    assert!(
        d_blocked["pendingPermission"]["options"]
            .as_array()
            .is_some_and(|opts| opts.iter().any(|o| o["option_id"] == "down,enter")),
        "expected down,enter approve option on startup dialog: {d_blocked}"
    );
    let sub_still_live = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": sub_t }));
    assert_eq!(sub_still_live["state"], "live", "CLI sub-agent must stay alive on startup dialog: {sub_still_live}");

    let (_, duplicate) = s.err(&["--json", "pair", "dispatch", "--main", &main_t, "CLI_CMD:normal"]);
    assert!(duplicate.to_string().contains("busy"), "{duplicate}");

    // Approve via `h2 approve <sub_t>` -> sends `down,enter` -> unlocks CLI!
    let app = s.json(&["approve", &sub_t]);
    assert_eq!(app["outcome"], "approved", "{app}");
    wait_until("CLI reaches ready prompt after h2 approve down,enter", || {
        let info = rpc_ok(&s, "terminal.get", serde_json::json!({ "terminal": sub_t }));
        info["reported"] == true
    });

    wait_until("approval resumes the original dispatch", || {
        let st = s.json(&["pair", "status", "--main", &main_t]);
        st["binding"]["history"][0]["status"] == "pending"
    });
    let st = s.json(&["pair", "status", "--main", &main_t]);
    let records = st["binding"]["history"].as_array().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["id"], d_blocked["dispatchId"]);
    assert!(records[0]["verify"].is_null());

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

    let status = s.json(&["pair", "status", "--main", &main_t]);
    let task = &status["binding"]["activeTask"];
    assert_eq!(task["dispatchId"], steer_dp_id);
    assert!(task["nextActions"].as_array().unwrap().contains(&Value::from("steer")), "{task}");
    assert!(!s.h2(&["pair", "steer", "--main", &main_t, "--id", "stale", "wrong"]).status.success());
    let steer_res = s.json(&["pair", "steer", "--main", &main_t, "--id", &steer_dp_id, "Please write steered.txt"]);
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
    assert!(steer_rec["verify"].is_null());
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

#[test]
#[cfg(unix)]
fn warm_cli_usage_counts_only_the_worker_turn() {
    let s = Session::new();
    let repo_dir = s.root.join("repo-fix-usage");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // Mock CLI writing a Claude-style JSONL transcript: distinct usage per turn, real
    // timestamps, and a `checkpoint hook` call so Core discovers the transcript path.
    let bin_dir = s.root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let tr_file = s.root.join("cli-usage-transcript.jsonl");
    let mock_cli = bin_dir.join("mock-cli-usage.sh");
    let script = format!(
        r#"#!/bin/sh
stty -echo 2>/dev/null || true
H2_BIN={h2_bin:?}
TR={tr:?}
ts() {{ date -u +%Y-%m-%dT%H:%M:%S.000Z; }}
emit_user() {{ printf '{{"type":"user","timestamp":"%s","message":{{"content":[{{"type":"text","text":"%s"}}]}}}}\n' "$(ts)" "$1" >> "$TR"; }}
emit_asst() {{ printf '{{"type":"assistant","timestamp":"%s","message":{{"content":[{{"type":"text","text":"%s"}}],"usage":{{"input_tokens":%s,"output_tokens":%s}}}}}}\n' "$(ts)" "$1" "$2" "$3" >> "$TR"; }}
hook() {{ "$H2_BIN" checkpoint hook --source claude --phase post <<EOF >/dev/null 2>&1 || true
{{"session_id":"cli-usage-sid-1","transcript_path":"$TR"}}
EOF
}}
printf '\033]7501;state=idle:app=claude\033\\'
while IFS= read -r raw_line; do
  line=$(printf '%s' "$raw_line" | tr -d '\r')
  case "$line" in
    *"verify auto-fix"*)
      printf '\033]7501;state=working:app=claude\033\\'
      emit_user "fix"
      printf 'good\n' > bad.txt
      emit_asst "fixed bad.txt" 500 50
      hook
      printf '\r\nFixed bad.txt\r\n'
      printf '\033]7501;state=idle:app=claude\033\\'
      ;;
    *"[Pair Dispatch"*"CLI_CMD:bad"*)
      printf '\033]7501;state=working:app=claude\033\\'
      emit_user "bad"
      printf 'wrong\n' > bad.txt
      emit_asst 'wrote bad.txt\n<pair-result>{{\"changed\":true,\"workerCheck\":{{\"status\":\"failed\",\"summary\":\"bad token\"}}}}</pair-result>' 1000 100
      hook
      printf '\r\nWrote bad.txt\r\n'
      printf '\033]7501;state=idle:app=claude\033\\'
      ;;
    *"[Pair Dispatch"*"CLI_CMD:warm"*)
      printf '\033]7501;state=working:app=claude\033\\'
      emit_user "warm"
      emit_asst "warm ok" 700 70
      hook
      printf '\r\nWarm\r\n'
      printf '\033]7501;state=idle:app=claude\033\\'
      ;;
  esac
done
"#,
        h2_bin = s.bin.display().to_string(),
        tr = tr_file.display().to_string(),
    );
    std::fs::write(&mock_cli, script).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock_cli, PermissionsExt::from_mode(0o755)).unwrap();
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
        &mock_cli.display().to_string(),
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);

    // Warm the CLI worker: dispatch 1 records exactly its own JSONL usage.
    let d1 = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "CLI_CMD:warm"]);
    assert_eq!(d1["status"], "done", "{d1}");
    assert_eq!(d1["usage"]["inputTokens"], 700, "{d1}");
    assert_eq!(d1["usage"]["outputTokens"], 70, "{d1}");

    // The new turn alone supplies the worker report and token count.
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        "--verify",
        "echo verify-round; grep -q good bad.txt",
        "CLI_CMD:bad",
    ]);
    assert_eq!(d2["status"], "verify_failed", "{d2}");
    assert_eq!(d2["workerCheck"]["status"], "failed", "{d2}");
    assert_eq!(d2["workerCheck"]["summary"], "bad token", "{d2}");
    assert!(d2["verify"].is_null());
    assert_eq!(d2["usage"]["inputTokens"], 1000, "{d2}");
    assert_eq!(d2["usage"]["outputTokens"], 100, "{d2}");
}

// ---------------------------------------------------------------------------
// Completion-receipt convergence for unhooked CLIs (Qoder class, §3.3)
// ---------------------------------------------------------------------------

/// Mock unhooked CLI: no OSC 7501 (the wait must quiet-settle), optionally keeps a persistent
/// idle child (`sleep 300`) so the original no-children gate alone can never close the turn,
/// and answers each dispatch by writing one file and printing a natural-language summary plus a
/// receipt variant. Receipts embed the CURRENT dispatch id parsed from the prompt line.
fn write_qoder_mock(s: &Session, name: &str, mode: &str, persistent_child: bool) -> std::path::PathBuf {
    let bin_dir = s.root.join("qoder-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let mock = bin_dir.join(name);
    let child_line = if persistent_child { "sleep 300 &\n" } else { "" };
    let receipt_line = match mode {
        "channel" => {
            r#"      printf '{"version":1,"complete":true,"dispatchId":"%s","taskId":"%s","bindingEpoch":1,"taskRev":0,"changed":true,"workerCheck":{"status":"passed","summary":"channel ok"}}\n' "$id" "$id" | "$H2_BIN" --json pair receipt
      printf 'Result transmitted by CLI.\r\n'
"#
        }
        "receipt" => {
            "      printf '<pair-result>{\"dispatchId\":\"%s\",\"changed\":true,\"targets\":[],\"workerCheck\":{\"status\":\"passed\",\"summary\":\"sh ok\"}}</pair-result>\\r\\n' \"$id\"\n"
        }
        "template" => {
            "      printf '<pair-result>{\"dispatchId\":\"%s\",\"changed\":true,\"repos\":[],\"targets\":[],\"workerCheck\":{\"status\":\"skipped\",\"summary\":\"commands and outcomes\"}}</pair-result>\\r\\n' \"$id\"\n"
        }
        "stale" => {
            "      printf '<pair-result>{\"dispatchId\":\"dp_stale_old\",\"changed\":true,\"targets\":[],\"workerCheck\":{\"status\":\"passed\",\"summary\":\"old round\"}}</pair-result>\\r\\n'\n"
        }
        _ => "",
    };
    let script = format!(
        r#"#!/bin/sh
stty -echo 2>/dev/null || true
{child}printf 'mock cli ready\r\n'
while IFS= read -r raw_line; do
  line=$(printf '%s' "$raw_line" | tr -d '\r')
  case "$line" in
    *"[Pair Dispatch"*)
      id=$(printf '%s' "$line" | sed -n 's/.*\[Pair Dispatch \([^]]*\)\].*/\1/p')
      printf 'All requested edits are complete. Files updated and reviewed.\r\n'
      printf 'qoder\n' > qoder.txt
{receipt_line}      ;;
  esac
done
"#,
        child = child_line,
        receipt_line = receipt_line,
    );
    std::fs::write(&mock, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock, PermissionsExt::from_mode(0o755)).unwrap();
    }
    mock
}

fn bind_qoder(s: &Session, mock: &std::path::Path, repo: &str) -> String {
    let main_t = spawn_mock_claude_terminal(s, repo);
    let m = main_t.clone();
    s.json(&[
        "pair",
        "bind",
        "--main",
        &m,
        "--kind",
        "cli",
        "--agent",
        "claude",
        "--arg",
        &mock.display().to_string(),
        "--sandbox",
        "false",
        "--auto-sync-context",
        "false",
    ]);
    m
}

#[test]
#[cfg(unix)]
fn qoder_settles_with_persistent_child_only_on_valid_current_receipt() {
    let s = Session::new();
    let repo_dir = s.root.join("repo-qoder-ok");
    init_git_repo(&repo_dir);
    let mock = write_qoder_mock(&s, "qoder-ok.sh", "receipt", true);
    let main_t = bind_qoder(&s, &mock, repo_dir.to_str().unwrap());
    let started = std::time::Instant::now();
    let d = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "do the thing"]);
    let elapsed = started.elapsed().as_secs();
    assert_eq!(d["status"], "pending", "{d}");
    assert_eq!(d["workerCheck"]["status"], "passed", "{d}");
    assert_eq!(d["workerCheck"]["summary"], "sh ok", "{d}");
    assert!(
        !d["summary"].as_str().unwrap_or("").contains("completion receipt missing"),
        "valid current-id receipt must be collected: {d}"
    );
    // Settles via evidence (quiet 2.2s + idle children 10s + strict receipt), far below the
    // 900s dead-stall watchdog and the persistent `sleep` child alone never closes the turn.
    assert!(elapsed < 120, "settled in {elapsed}s");
    let wt = std::path::Path::new(d["worktree"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(wt.join("qoder.txt")).unwrap(), "qoder\n");
}

#[test]
#[cfg(unix)]
fn cli_receipt_channel_settles_with_persistent_idle_child() {
    let s = Session::new();
    let repo = s.root.join("cli-channel");
    init_git_repo(&repo);
    let mock = write_qoder_mock(&s, "qoder-channel.sh", "channel", true);
    let main = bind_qoder(&s, &mock, repo.to_str().unwrap());
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "--timeout", "22", "edit"]);
    assert_eq!(d["status"], "pending", "{d}");
    assert_eq!(d["workerCheck"]["summary"], "channel ok", "{d}");
    assert_eq!(d["receiptState"], "received", "{d}");
}

#[test]
#[cfg(unix)]
fn qoder_persistent_child_without_receipt_never_falsely_settles() {
    let s = Session::new();
    let repo_dir = s.root.join("repo-qoder-miss");
    init_git_repo(&repo_dir);
    let mock = write_qoder_mock(&s, "qoder-miss.sh", "none", true);
    let main_t = bind_qoder(&s, &mock, repo_dir.to_str().unwrap());
    let d =
        s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "--timeout", "12", "do the thing"]);
    assert_eq!(d["status"], "timeout", "idle CPU-static children must not complete a dispatch: {d}");
    assert!(d["workerCheck"].is_null(), "{d}");
}

#[test]
#[cfg(unix)]
fn qoder_template_echo_and_stale_receipt_are_diagnosed_not_trusted() {
    for (name, mode) in [("qoder-echo.sh", "template"), ("qoder-stale.sh", "stale")] {
        let s = Session::new();
        let repo_dir = s.root.join("repo-qoder-neg");
        init_git_repo(&repo_dir);
        let mock = write_qoder_mock(&s, name, mode, false);
        let main_t = bind_qoder(&s, &mock, repo_dir.to_str().unwrap());
        let d = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "do the thing"]);
        assert_eq!(d["status"], "pending", "{mode}: {d}");
        assert!(d["workerCheck"].is_null(), "{mode}: echoed/stale receipt must not count: {d}");
        assert!(
            d["summary"].as_str().unwrap_or("").contains("completion receipt missing"),
            "{mode}: missing-receipt diagnostic expected: {d}"
        );
    }
}

#[test]
#[cfg(unix)]
fn qoder_update_animation_after_explicit_trust_resumes_the_same_dispatch() {
    let mut s = Session::new();
    s.env.push(("H2_READY_MS".into(), "6500".into()));
    let repo = s.root.join("repo-qoder-startup");
    init_git_repo(&repo);
    let mock = write_qoder_mock(&s, "qoder-startup.sh", "receipt", false);
    let gate = r#"printf 'Do you trust the files in this folder?\r\n  ❯ 1. Trust folder\r\n    2. Don\047t trust and exit\r\n'
IFS= read -r answer || exit 1
test -z "$answer" || exit 2
python3 -c '
import select, sys, time
deadline = time.monotonic() + 12
while time.monotonic() < deadline:
    for icon in "⠹⠏":
        print("\033[2J\033[HQoder CLI CN\n? for shortcuts\nDefault Shift+Tab to Accept Edits   " + icon +
              " Updating from 1.1 to 1.2\n───\n >   Type your message or @path/to/file\n───\n Model · 1M context · ctx 0%", flush=True)
        if select.select([sys.stdin], [], [], 0.09)[0]:
            sys.exit(0)
sys.exit(3)
' || exit 3
"#;
    let text = std::fs::read_to_string(&mock).unwrap().replace("printf 'mock cli ready\\r\\n'", gate);
    std::fs::write(&mock, text).unwrap();
    let main = bind_qoder(&s, &mock, repo.to_str().unwrap());
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "start after approval"]);
    assert_eq!(d["status"], "blocked", "{d}");
    let sub = d["subAddr"].as_str().unwrap();
    assert!(String::from_utf8_lossy(&s.h2(&["read", sub]).stdout).contains("Trust folder"));
    assert_eq!(s.json(&["approve", sub])["option_id"], "enter");
    wait_until_for(
        "Qoder receives one dispatch despite the update animation",
        std::time::Duration::from_secs(18),
        || {
            let st = s.json(&["pair", "status", "--main", &main, "--compact"]);
            let latest = &st["binding"]["latest"];
            assert_eq!(latest["dispatchId"], d["dispatchId"]);
            assert_ne!(latest["status"], "error", "{st}");
            latest["status"] == "pending" && latest["workerCheck"]["summary"] == "sh ok"
        },
    );
}
