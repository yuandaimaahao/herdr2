mod common;

use common::*;
use serde_json::Value;
use std::time::Duration;

fn state_json(s: &Session, a: &str) -> Value {
    s.json(&["send", "--wait", a, "STATE"]);
    let last = s.json(&["read", "--last", a])["text"].as_str().unwrap().to_owned();
    let line = last.lines().find(|l| l.starts_with('{')).unwrap_or_else(|| panic!("no STATE json in {last:?}"));
    serde_json::from_str(line).unwrap()
}

#[test]
fn kill_and_clean_exit_stop_a_kept_agent_without_restarting() {
    let s = Session::new();
    let a = run_fake(&s, &["--keep"]);
    assert_eq!(get(&s, &a)["keep"], true);
    let a_pid = get(&s, &a)["pid"].as_i64().unwrap();

    s.json(&["send", a.as_str(), "EXIT:0"]);
    wait_until("clean exit finished", || {
        let g = get(&s, &a);
        g["state"] == "finished" && g["exit_code"] == 0 && g["reason"] == "exited"
    });
    assert!(!pid_alive(a_pid));

    let b = run_fake(&s, &["--keep"]);
    let b_pid = get(&s, &b)["pid"].as_i64().unwrap();
    s.json(&["kill", &b]);
    wait_until("explicit kill finished", || get(&s, &b)["state"] == "finished");
    assert!(!pid_alive(b_pid));
}

#[test]
fn sigkill_of_kept_agent_restarts_and_resumes_via_session_load() {
    let s = Session::new();
    let a = run_fake(&s, &["--keep"]);
    let before = state_json(&s, &a);
    let orig_sid = before["session_id"].as_str().unwrap().to_owned();
    assert_eq!(before["loaded"], false);

    let old_pid = get(&s, &a)["pid"].as_i64().unwrap();
    unsafe { libc::kill(old_pid as i32, libc::SIGKILL) };

    wait_until("kept agent restarted", || {
        let g = get(&s, &a);
        g["state"] == "live" && g["pid"].as_i64().is_some_and(|p| p != old_pid)
    });

    let after = state_json(&s, &a);
    assert_eq!(after["session_id"], orig_sid, "acp session id must persist across session/load: {after}");
    assert_eq!(after["loaded"], true, "expected session/load after crash: {after}");
}

#[test]
fn core_restart_recovers_kept_agents_via_session_load_and_stops_unkept_ones() {
    let s = Session::new();
    let kept = run_fake(&s, &["--keep", "--name", "kept"]);
    let plain = run_fake(&s, &["--name", "plain"]);
    let before = state_json(&s, &kept);
    let sid = before["session_id"].as_str().unwrap().to_owned();
    let old_kept_pid = get(&s, &kept)["pid"].as_i64().unwrap();

    s.json(&["server", "restart"]);

    wait_until("kept agent recovered after server restart", || {
        let g = get(&s, &kept);
        g["state"] == "live" && g["pid"].as_i64().is_some_and(|p| p != old_kept_pid)
    });
    wait_until("unkept agent finished on restart", || get(&s, &plain)["state"] == "finished");

    let after = state_json(&s, &kept);
    assert_eq!(after["session_id"], sid);
    assert_eq!(after["loaded"], true);
}

#[test]
fn crashed_core_recovers_kept_agents_on_next_start() {
    let s = Session::new();
    let kept = run_fake(&s, &["--keep"]);
    let before = state_json(&s, &kept);
    let sid = before["session_id"].as_str().unwrap().to_owned();
    let old_pid = get(&s, &kept)["pid"].as_i64().unwrap();

    let status = s.json(&["server", "status"]);
    let core_pid = status["pid"].as_i64().unwrap();
    unsafe { libc::kill(core_pid as i32, libc::SIGKILL) };
    wait_until("old core gone", || !pid_alive(core_pid));

    // Next CLI command autostart recovers the kept agent from agents.json.
    wait_until("kept agent recovered after core SIGKILL", || {
        let g = get(&s, &kept);
        g["state"] == "live" && g["pid"].as_i64().is_some_and(|p| p != old_pid)
    });
    let after = state_json(&s, &kept);
    assert_eq!(after["session_id"], sid);
    assert_eq!(after["loaded"], true);
}

#[test]
fn load_failure_or_missing_load_cap_falls_back_to_fresh_session() {
    let s = Session::new();
    let reject = run(&s, &["--keep", "--agent", &format!("{} --reject-load", fake_acp_spec())]);
    let nocap = run(&s, &["--keep", "--agent", &format!("{} --no-load-cap", fake_acp_spec())]);

    let r0 = state_json(&s, &reject);
    let n0 = state_json(&s, &nocap);
    let r_pid = get(&s, &reject)["pid"].as_i64().unwrap();
    let n_pid = get(&s, &nocap)["pid"].as_i64().unwrap();

    s.json(&["server", "restart"]);

    wait_until("both fallback agents restarted", || {
        let gr = get(&s, &reject);
        let gn = get(&s, &nocap);
        gr["state"] == "live"
            && gr["pid"].as_i64().is_some_and(|p| p != r_pid)
            && gn["state"] == "live"
            && gn["pid"].as_i64().is_some_and(|p| p != n_pid)
    });

    let r1 = state_json(&s, &reject);
    let n1 = state_json(&s, &nocap);
    assert_eq!(r1["loaded"], false, "rejected load must fall back to session/new: {r1}");
    assert_ne!(r1["session_id"], r0["session_id"]);
    assert!(
        r1["system_prompt"].as_str().is_some_and(|sp| sp.contains("STATE")),
        "fallback session/new should inject portable handoff context from prior transcript: {r1}"
    );
    assert_eq!(n1["loaded"], false, "no-load-cap must fall back to session/new: {n1}");
    assert_ne!(n1["session_id"], n0["session_id"]);
    assert!(
        n1["system_prompt"].as_str().is_some_and(|sp| sp.contains("STATE")),
        "no-load-cap fallback should inject portable handoff context from prior transcript: {n1}"
    );
}

#[test]
fn kept_acp_agent_preserves_paused_inbox_across_restart_and_resumes_on_command() {
    let s = Session::new();
    let a = run_fake(&s, &["--keep"]);
    let orig_pid = get(&s, &a)["pid"].as_i64().unwrap();

    // Start a long turn and enqueue a follow-up prompt into the serial inbox.
    s.json(&["send", a.as_str(), "SLEEP:5000"]);
    wait_until("agent working", || get(&s, &a)["status"]["state"] == "working");
    s.json(&["send", a.as_str(), "follow-up-after-reboot"]);
    wait_until("prompt queued in inbox", || get(&s, &a)["inbox_len"] == 1);

    // Restart the core (simulating reboot/restart): queued prompt must move into paused_inbox,
    // NOT be dropped and NOT auto-execute before user confirmation.
    s.json(&["server", "restart"]);
    wait_until("kept agent recovered with paused_inbox", || {
        let g = get(&s, &a);
        g["state"] == "live"
            && g["pid"].as_i64().is_some_and(|p| p != orig_pid)
            && g["paused_inbox"].as_array().is_some_and(|arr| arr.len() == 1)
    });
    let after_restart = get(&s, &a);
    assert_eq!(after_restart["inbox_len"].as_u64().unwrap_or(0), 0);
    assert_eq!(after_restart["paused_inbox"][0]["text"], "follow-up-after-reboot");

    // Explicitly resume paused_inbox via CLI -> prompt is delivered and answered.
    let resumed = s.json(&["inbox", "resume", &a]);
    assert_eq!(resumed["paused_inbox"].as_array().map_or(0, Vec::len), 0);
    wait_until("resumed prompt answered", || {
        let read = s.json(&["read", "--last", &a]);
        read["text"].as_str().is_some_and(|t| t.contains("follow-up-after-reboot"))
    });
}

#[cfg(unix)]
#[test]
fn kept_pty_cli_agent_resumes_session_after_simulated_reboot_and_plain_terminal_does_not_restore_screen() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    let s = Session::new();
    let work = s.root.join("proj");
    let fake_bin = s.root.join("fake-bin");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&fake_bin).unwrap();
    let log_file = s.root.join("claude-invocations.log");
    let claude_projects = s.root.join(".claude").join("projects").join("test-proj");
    std::fs::create_dir_all(&claude_projects).unwrap();

    // Fake `claude` executable: records its argv, creates a non-empty Claude session JSONL when
    // launched with `--session-id <sid>`, and stays alive waiting for EOF/signals.
    let fake_claude = fake_bin.join("claude");
    let script = format!(
        "#!/bin/sh\n\
printf '%s\\n' \"$*\" >> '{}'\n\
prev=''\n\
for arg in \"$@\"; do\n\
  if [ \"$prev\" = '--session-id' ]; then\n\
    printf '{{\"type\":\"user\",\"message\":{{\"content\":\"hello\"}}}}\\n' > '{}/'$arg'.jsonl'\n\
  fi\n\
  prev=\"$arg\"\n\
done\n\
while :; do sleep 1; done\n",
        log_file.display(),
        claude_projects.display(),
    );
    std::fs::write(&fake_claude, script).unwrap();
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Start core with HOME pointing to s.root and fake_bin on PATH so both `claude` and
    // `find_claude_session_file` resolve cleanly inside this isolated test sandbox.
    let mut start_cmd = s.cmd();
    start_cmd
        .args(["--json", "server", "start"])
        .env("HOME", &s.root)
        .env("PATH", format!("{}:{}", fake_bin.display(), std::env::var("PATH").unwrap_or_default()));
    let out = start_cmd.output().unwrap();
    assert!(out.status.success(), "server start failed: {}", String::from_utf8_lossy(&out.stderr));

    let mut c = s.connect();
    let claude_res = c.call(
        1,
        "terminal.run",
        json!({
            "argv": ["/bin/sh", "-lic", "\"$@\"; exec \"$0\" -li", "/bin/sh", fake_claude.to_string_lossy(), "--dangerously-skip-permissions"],
            "cwd": work.to_string_lossy(),
            "keep": true
        }),
    );
    assert!(claude_res.get("error").is_none(), "claude terminal.run failed: {claude_res}");
    let t_claude = claude_res["result"]["address"].as_str().unwrap().to_owned();
    let orig_claude_pid = claude_res["result"]["pid"].as_i64().unwrap();

    let plain_res = c.call(
        2,
        "terminal.run",
        json!({
            "argv": ["/bin/sh", "-c", "printf 'PLAIN_BEFORE_REBOOT\\n'; while :; do sleep 1; done"],
            "cwd": work.to_string_lossy(),
            "keep": true
        }),
    );
    assert!(plain_res.get("error").is_none(), "plain terminal.run failed: {plain_res}");
    let t_plain = plain_res["result"]["address"].as_str().unwrap().to_owned();
    let orig_plain_pid = plain_res["result"]["pid"].as_i64().unwrap();

    // Wait for initial fake `claude` launch to record its injected `--session-id` and create the JSONL file.
    wait_until("initial claude session recorded", || {
        std::fs::read_to_string(&log_file).ok().is_some_and(|txt| txt.contains("--session-id"))
    });
    let first_line = std::fs::read_to_string(&log_file).unwrap().lines().next().unwrap().to_owned();
    let tokens: Vec<&str> = first_line.split_whitespace().collect();
    let sid_pos = tokens.iter().position(|t| *t == "--session-id").expect("injected --session-id");
    let orig_sid = tokens[sid_pos + 1].to_owned();
    assert!(claude_projects.join(format!("{orig_sid}.jsonl")).is_file());

    // Wait for plain terminal output to reach the core screen.
    wait_until("plain terminal printed output", || {
        let r = c.call(3, "terminal.read", json!({"terminal": &t_plain, "lines": 20}));
        r["result"]["text"].as_str().is_some_and(|txt| txt.contains("PLAIN_BEFORE_REBOOT"))
    });
    drop(c);

    // Simulate a reboot: SIGKILL both the core and the holder (and children).
    let core_pid = s.json(&["server", "status"])["pid"].as_i64().unwrap();
    unsafe {
        libc::kill(core_pid as i32, libc::SIGKILL);
        libc::kill(orig_claude_pid as i32, libc::SIGKILL);
        libc::kill(orig_plain_pid as i32, libc::SIGKILL);
    }
    // Also SIGKILL any holder belonging to this isolated session so attach_all sees no live holder.
    for entry in std::fs::read_dir(&s.root).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.contains(".holder.") && name.ends_with(".sock") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    wait_until("old core gone", || !pid_alive(core_pid));

    // Start core again (as after reboot) with the same HOME and PATH.
    let mut restart_cmd = s.cmd();
    restart_cmd
        .args(["--json", "server", "start"])
        .env("HOME", &s.root)
        .env("PATH", format!("{}:{}", fake_bin.display(), std::env::var("PATH").unwrap_or_default()));
    let out = restart_cmd.output().unwrap();
    assert!(out.status.success(), "post-reboot server start failed: {}", String::from_utf8_lossy(&out.stderr));

    // Wait until fake `claude` is automatically re-invoked with `--resume <orig_sid>`!
    wait_until("claude terminal resumed with --resume", || {
        std::fs::read_to_string(&log_file)
            .ok()
            .is_some_and(|txt| txt.lines().skip(1).any(|l| l.contains(&format!("--resume {orig_sid}"))))
    });
    let log_all = std::fs::read_to_string(&log_file).unwrap();
    let resumed_line = log_all.lines().skip(1).find(|l| l.contains("--resume")).unwrap();
    assert!(
        resumed_line.contains("--dangerously-skip-permissions"),
        "resumed claude must preserve launch flags: {resumed_line}"
    );

    // Verify plain terminal recovered as a clean shell WITHOUT restoring the old screen.
    let mut c2 = s.connect();
    wait_until("plain terminal restarted with new pid", || {
        let g = c2.call(10, "terminal.get", json!({"terminal": &t_plain}));
        g["result"]["state"] == "live" && g["result"]["pid"].as_i64().is_some_and(|p| p != orig_plain_pid)
    });
    let plain_after = c2.call(11, "terminal.read", json!({"terminal": &t_plain, "lines": 50}));
    let plain_text = plain_after["result"]["text"].as_str().unwrap_or_default();
    assert!(
        !plain_text.contains("PLAIN_BEFORE_REBOOT") && !plain_text.contains("the program above ended"),
        "plain terminal screen must NOT be restored: {plain_text:?}"
    );
    let claude_after = c2.call(12, "terminal.get", json!({"terminal": &t_claude}));
    assert_eq!(claude_after["result"]["state"], "live");
}

#[test]
fn keep_toggle_and_missing_agent_command_work_cleanly() {
    let s = Session::new();
    let a = run_fake(&s, &[]);
    assert_eq!(get(&s, &a)["keep"], false);
    s.json(&["keep", &a]);
    assert_eq!(get(&s, &a)["keep"], true);

    s.json(&["keep", "--off", &a]);
    assert_eq!(get(&s, &a)["keep"], false);

    let pid = get(&s, &a)["pid"].as_i64().unwrap();
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    std::thread::sleep(Duration::from_millis(200));
    wait_until("agent with keep=off does not restart", || get(&s, &a)["state"] == "finished");

    let (_, err) = s.err(&["--json", "run", "--bg", "--agent", "definitely-missing-acp-binary-xyz"]);
    assert_eq!(err["error"]["kind"], "spawn_failed", "{err}");
}

#[cfg(unix)]
#[test]
fn mass_cli_recovery_parks_excess_sessions_and_recycle_bin_parks_used_sessions() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    let s = Session::new();
    let work = s.root.join("proj-park");
    let fake_bin = s.root.join("fake-bin-park");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&fake_bin).unwrap();
    let log_file = s.root.join("claude-park.log");
    let claude_projects = s.root.join(".claude").join("projects").join("test-proj");
    std::fs::create_dir_all(&claude_projects).unwrap();

    let fake_claude = fake_bin.join("claude");
    let script = format!(
        "#!/bin/sh\n\
printf '%s\\n' \"$*\" >> '{}'\n\
prev=''\n\
for arg in \"$@\"; do\n\
  if [ \"$prev\" = '--session-id' ]; then\n\
    printf '{{\"type\":\"user\",\"message\":{{\"content\":\"hello\"}}}}\\n' > '{}/'$arg'.jsonl'\n\
  fi\n\
  prev=\"$arg\"\n\
done\n\
while :; do sleep 1; done\n",
        log_file.display(),
        claude_projects.display(),
    );
    std::fs::write(&fake_claude, script).unwrap();
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut start_cmd = s.cmd();
    start_cmd
        .args(["--json", "server", "start"])
        .env("HOME", &s.root)
        .env("PATH", format!("{}:{}", fake_bin.display(), std::env::var("PATH").unwrap_or_default()));
    assert!(start_cmd.output().unwrap().status.success());

    let mut c = s.connect();
    let mut addrs = Vec::new();
    let mut pids = Vec::new();
    for i in 1..=3 {
        let res = c.call(
            i,
            "terminal.run",
            json!({
                "argv": ["/bin/sh", "-lic", "\"$@\"; exec \"$0\" -li", "/bin/sh", fake_claude.to_string_lossy(), "--dangerously-skip-permissions"],
                "cwd": work.to_string_lossy(),
                "keep": true
            }),
        );
        assert!(res.get("error").is_none(), "terminal.run {i} failed: {res}");
        addrs.push(res["result"]["address"].as_str().unwrap().to_owned());
        pids.push(res["result"]["pid"].as_i64().unwrap());
    }
    wait_until("all 3 initial claude sessions recorded", || {
        std::fs::read_to_string(&log_file).ok().is_some_and(|txt| txt.lines().count() >= 3)
    });

    // A CLI may be bound before its first real prompt. A read never acknowledges
    // the notice, and a fallback confirmation never stands in for hook delivery.
    let status = |addr: &str| s.json(&["pair", "status", "--main", addr, "--compact"])["binding"].clone();
    let mut old = Vec::new();
    for addr in &addrs[1..] {
        s.json(&["pair", "bind", "--main", addr, "--agent", "claude", "--lazy", "--sandbox", "false"]);
        let before = status(addr);
        let id = before["awareness"]["noticeId"].as_str().unwrap();
        assert_eq!(before["awareness"]["launchSource"], "managed");
        let r = c.call(60, "pair.acknowledge", json!({"caller":addr,"noticeId":id}));
        assert!(r["result"]["acknowledgedMs"].is_u64(), "{r}");
        assert_eq!(status(addr)["fullSpecInjectedEpoch"], 0);
        old.push(id.to_owned());
    }

    // 1) Trash the first terminal `t1`: must immediately park its OS process!
    let tr_lbl = c.call(
        10,
        "terminal.label",
        json!({
            "terminal": &addrs[0],
            "labels": { "herdr.trashed": "1700000000000", "herdr.parked": "1" }
        }),
    );
    assert!(tr_lbl.get("error").is_none(), "{tr_lbl}");
    let tr_keep = c.call(11, "terminal.keep", json!({ "terminal": &addrs[0], "keep": false }));
    assert!(tr_keep.get("error").is_none(), "{tr_keep}");
    wait_until("trashed terminal t1 parked with no pid", || {
        let g = c.call(12, "terminal.get", json!({ "terminal": &addrs[0] }))["result"].clone();
        g["state"] == "live" && g["pid"].is_null() && g["reason"] == "parked" && !pid_alive(pids[0])
    });

    // 2) Also verify an ACP agent with `turn >= 1` parks its OS process when trashed!
    let a1 = run_fake(&s, &["--keep"]);
    s.json(&["send", "--wait", &a1, "PING"]);
    assert_eq!(get(&s, &a1)["turn"], 1);
    let a1_pid = get(&s, &a1)["pid"].as_i64().unwrap();
    let a_lbl = c.call(
        13,
        "agent.label",
        json!({ "agent": &a1, "labels": { "herdr.trashed": "1700000000000", "herdr.parked": "1" } }),
    );
    assert!(a_lbl.get("error").is_none(), "{a_lbl}");
    wait_until("used ACP agent parks when trashed", || {
        let g = get(&s, &a1);
        g["state"] == "live" && g["pid"].is_null() && g["reason"] == "parked" && !pid_alive(a1_pid)
    });
    drop(c);

    // 3) Simulate reboot under constrained memory: kill core + remaining holder/children, restart core.
    //    Out of `t2` and `t3` (2 non-trashed kept CLI terminals), default tight-memory `max_eager_cli_recoveries = 1`
    //    must eagerly spawn ONLY 1 and park the other (`reason == "parked"`), and keep trashed `t1` parked!
    let core_pid = s.json(&["server", "status"])["pid"].as_i64().unwrap();
    unsafe {
        libc::kill(core_pid as i32, libc::SIGKILL);
        for &p in &pids[1..] {
            libc::kill(p as i32, libc::SIGKILL);
        }
    }
    for entry in std::fs::read_dir(&s.root).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.contains(".holder.") && name.ends_with(".sock") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    wait_until("old core gone", || !pid_alive(core_pid));

    let mut restart_cmd = s.cmd();
    restart_cmd
        .args(["--json", "server", "start"])
        .env("HOME", &s.root)
        .env("HERDR2_AVAILABLE_MEMORY_MB", "512")
        .env("HERDR2_TOTAL_MEMORY_MB", "16384")
        .env("PATH", format!("{}:{}", fake_bin.display(), std::env::var("PATH").unwrap_or_default()));
    assert!(restart_cmd.output().unwrap().status.success());

    let mut c2 = s.connect();
    wait_until("one CLI session resumed and one parked", || {
        let g2 = c2.call(20, "terminal.get", json!({ "terminal": &addrs[1] }))["result"].clone();
        let g3 = c2.call(21, "terminal.get", json!({ "terminal": &addrs[2] }))["result"].clone();
        let live_pids = [g2["pid"].as_i64(), g3["pid"].as_i64()].into_iter().flatten().count();
        let parked_cnt = [&g2, &g3].into_iter().filter(|g| g["reason"] == "parked" && g["pid"].is_null()).count();
        live_pids == 1 && parked_cnt == 1
    });

    for (addr, prior) in addrs[1..].iter().zip(old) {
        let wake = c2.call(50, "terminal.keep", json!({"terminal":addr,"keep":true}));
        assert!(wake.get("error").is_none(), "{wake}");
        wait_until("managed pair main resumed", || status(addr)["awareness"]["launchSource"] == "managed_resume");
        let restored = status(addr);
        assert_ne!(restored["awareness"]["noticeId"], prior);
        assert!(restored["awareness"]["acknowledgedMs"].is_null());
        assert_eq!(restored["totalDispatches"], 0);
        let stale = c2.call(51, "pair.acknowledge", json!({"caller":addr,"noticeId":prior}));
        assert!(stale.get("error").is_some(), "{stale}");
        let delayed = c2.call(
            52,
            "checkpoint.hook",
            json!({"terminal":addr,"source":"claude","phase":"pre",
            "launch_id":"old-instance","payload":{"prompt":"late"}}),
        );
        assert!(delayed["result"]["injectSteps"].is_null(), "{delayed}");
        assert_eq!(status(addr)["fullSpecInjectedEpoch"], 0);
        for expected in ["event=\"bound\"", "<h2-pair sub="] {
            let r = c2.call(
                53,
                "checkpoint.hook",
                json!({"terminal":addr,"source":"claude","phase":"pre",
                "payload":{"prompt":"continue"}}),
            );
            assert!(
                r["result"]["injectSteps"][0]["hookSpecificOutput"]["additionalContext"]
                    .as_str()
                    .unwrap_or("")
                    .contains(expected),
                "{r}"
            );
        }
        assert_eq!(status(addr)["fullSpecInjectedEpoch"], 1);
        assert!(status(addr)["subAddr"].is_null());
    }

    // Trashed `t1` must still be parked and NOT respawned on reboot!
    let g1 = c2.call(22, "terminal.get", json!({ "terminal": &addrs[0] }))["result"].clone();
    assert_eq!(g1["state"], "live");
    assert!(g1["pid"].is_null());
    assert_eq!(g1["reason"], "parked");

    // 4) Restoring `t1` from Recycle Bin (`herdr.trashed = ""` + `keep = true`) wakes it in place!
    let restore_lbl = c2.call(
        23,
        "terminal.label",
        json!({ "terminal": &addrs[0], "labels": { "herdr.trashed": "", "herdr.parked": "" } }),
    );
    assert!(restore_lbl.get("error").is_none(), "{restore_lbl}");
    let restore_keep = c2.call(24, "terminal.keep", json!({ "terminal": &addrs[0], "keep": true }));
    assert!(restore_keep.get("error").is_none(), "{restore_keep}");
    wait_until("restored t1 wakes with new pid", || {
        let g = c2.call(25, "terminal.get", json!({ "terminal": &addrs[0] }))["result"].clone();
        g["state"] == "live" && g["pid"].as_i64().is_some()
    });
}

#[cfg(unix)]
#[test]
fn reboot_recovered_agent_post_exit_shell_matches_manual_shell_env() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    let mut s = Session::new();
    let work = s.root.join("work");
    let fake_bin = s.root.join("fake-bin");
    let rc_tools = s.root.join("rc-tools");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&fake_bin).unwrap();
    std::fs::create_dir_all(&rc_tools).unwrap();

    // Write `.bash_profile` (intentionally NOT sourcing `.bashrc`) and `.bashrc` with a distinct
    // env var + PATH entry so any `-li` vs `-i` or `/bin/sh` fallback immediately diverges on Linux.
    std::fs::write(s.root.join(".bash_profile"), "export H2_LOGIN_PROFILE_VAR=from_bash_profile\n").unwrap();
    std::fs::write(
        s.root.join(".bashrc"),
        format!("export H2_RC_VAR=from_bashrc\nexport PATH=\"{}:$PATH\"\n", rc_tools.display()),
    )
    .unwrap();

    // Allow both kept CLI agents to eagerly recover on reboot.
    std::fs::create_dir_all(s.root.join("config/herdr2")).unwrap();
    std::fs::write(s.root.join("config/herdr2/config.toml"), "max_eager_cli_recoveries = 4\n").unwrap();

    let encoded_cwd = work.to_string_lossy().replace('/', "-");
    let claude_projects = s.root.join(".claude/projects").join(&encoded_cwd);
    std::fs::create_dir_all(&claude_projects).unwrap();
    let log_file = s.root.join("claude-invocations.log");

    // Fake `claude`: on initial `--session-id` run, writes a non-empty transcript and sleeps;
    // on reboot-recovered `--resume` run, exits cleanly so the wrapper drops into its interactive shell.
    let fake_claude = fake_bin.join("claude");
    let script = format!(
        "#!/bin/sh\n\
printf '%s\\n' \"$*\" >> '{}'\n\
resumed=0\n\
prev=''\n\
for arg in \"$@\"; do\n\
  if [ \"$prev\" = '--session-id' ]; then\n\
    printf '{{\"type\":\"user\",\"message\":{{\"content\":\"hello\"}}}}\\n' > '{}/'$arg'.jsonl'\n\
  fi\n\
  if [ \"$arg\" = '--resume' ]; then\n\
    resumed=1\n\
  fi\n\
  prev=\"$arg\"\n\
done\n\
if [ \"$resumed\" = 1 ]; then\n\
  printf 'H2_FAKE_CLAUDE_RESUMED_EXIT\\n'\n\
  exit 0\n\
fi\n\
while :; do sleep 1; done\n",
        log_file.display(),
        claude_projects.display(),
    );
    std::fs::write(&fake_claude, script).unwrap();
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    let base_path = format!("{}:{}", fake_bin.display(), std::env::var("PATH").unwrap_or_default());
    s.env.extend([("SHELL".into(), "/bin/bash".into()), ("PATH".into(), base_path)]);

    assert!(s.h2(&["--json", "server", "start"]).status.success());

    let mut c = s.connect();
    let (flag, body) =
        if cfg!(target_os = "macos") { ("-lic", "\"$@\"; exec \"$0\" -li") } else { ("-ic", "\"$@\"; exec \"$0\" -i") };
    let local_res = c.call(
        1,
        "terminal.run",
        json!({
            "argv": ["/bin/bash", flag, body, "/bin/bash", fake_claude.to_string_lossy(), "--dangerously-skip-permissions"],
            "cwd": work.to_string_lossy(),
            "keep": true
        }),
    );
    assert!(local_res.get("error").is_none(), "local terminal.run failed: {local_res}");
    let local_addr = local_res["result"]["address"].as_str().unwrap().to_owned();
    let local_pid = local_res["result"]["pid"].as_i64().unwrap();

    let remote_dispatch_script = "shell=${SHELL:-/bin/sh}\ncase \"${shell##*/}\" in\n  fish) exec \"$shell\" -lic 'command $argv[2..]; exec $argv[1] -li' \"$shell\" \"$@\" ;;\n  sh|bash|zsh|dash|ksh) exec \"$shell\" -lic '\"$@\"; exec \"$0\" -li' \"$shell\" \"$@\" ;;\n  *) exec sh -c '\"$@\"; exec \"${SHELL:-sh}\" -i' sh \"$@\" ;;\nesac";
    let remote_res = c.call(
        2,
        "terminal.run",
        json!({
            "argv": ["sh", "-c", remote_dispatch_script, "sh", fake_claude.to_string_lossy(), "--dangerously-skip-permissions"],
            "cwd": work.to_string_lossy(),
            "keep": true
        }),
    );
    assert!(remote_res.get("error").is_none(), "remote_shell terminal.run failed: {remote_res}");
    let remote_addr = remote_res["result"]["address"].as_str().unwrap().to_owned();
    let remote_pid = remote_res["result"]["pid"].as_i64().unwrap();

    wait_until("both initial claude sessions recorded", || {
        std::fs::read_to_string(&log_file).ok().is_some_and(|txt| txt.lines().count() >= 2)
    });
    drop(c);

    // Simulate computer reboot: SIGKILL core + children, remove holder sockets, restart core.
    let core_pid = s.json(&["server", "status"])["pid"].as_i64().unwrap();
    unsafe {
        libc::kill(core_pid as i32, libc::SIGKILL);
        libc::kill(local_pid as i32, libc::SIGKILL);
        libc::kill(remote_pid as i32, libc::SIGKILL);
    }
    for entry in std::fs::read_dir(&s.root).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.contains(".holder.") && name.ends_with(".sock") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    wait_until("old core gone", || !pid_alive(core_pid));

    assert!(s.h2(&["--json", "server", "start"]).status.success());

    let mut c2 = s.connect();
    wait_until("both kept agents recovered and exited into post-exit shell", || {
        let g1 = c2.call(10, "terminal.get", json!({ "terminal": &local_addr }))["result"].clone();
        let g2 = c2.call(11, "terminal.get", json!({ "terminal": &remote_addr }))["result"].clone();
        let r1 = c2.call(12, "terminal.read", json!({ "terminal": &local_addr }))["result"]["text"]
            .as_str()
            .unwrap_or("")
            .contains("H2_FAKE_CLAUDE_RESUMED_EXIT");
        let r2 = c2.call(13, "terminal.read", json!({ "terminal": &remote_addr }))["result"]["text"]
            .as_str()
            .unwrap_or("")
            .contains("H2_FAKE_CLAUDE_RESUMED_EXIT");
        g1["state"] == "live" && g1["pid"].is_i64() && g2["state"] == "live" && g2["pid"].is_i64() && r1 && r2
    });

    // Open a manual shell in the same rebooted session for direct comparison.
    let manual_res = c2.call(14, "terminal.run", json!({ "argv": [], "cwd": work.to_string_lossy() }));
    assert!(manual_res.get("error").is_none(), "manual shell terminal.run failed: {manual_res}");
    let manual_addr = manual_res["result"]["address"].as_str().unwrap().to_owned();

    let probe_shell = |c: &mut Conn, id_base: u64, addr: &str, tag: &str| -> String {
        let cmd = format!(
            "printf '{tag}|BASH=%s|RC=%s|LOGIN=%s|HAS_RC_TOOLS=%s\\n' \"${{BASH_VERSION:+yes}}\" \"${{H2_RC_VAR:-missing}}\" \"${{H2_LOGIN_PROFILE_VAR:-missing}}\" \"$(case \":$PATH:\" in *\":{}:\"* ) printf yes ;; * ) printf no ;; esac)\"",
            rc_tools.display()
        );
        // Wait briefly for shell prompt initialization, then send probe.
        std::thread::sleep(Duration::from_millis(250));
        let send_res = c.call(id_base, "terminal.send", json!({ "terminal": addr, "text": cmd }));
        assert!(send_res.get("error").is_none(), "terminal.send to {addr} failed: {send_res}");
        let mut found = String::new();
        let needle = format!("{tag}|BASH=");
        wait_until(&format!("probe output on {addr}"), || {
            let txt = c.call(id_base + 1, "terminal.read", json!({ "terminal": addr }))["result"]["text"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            if let Some(line) = txt.lines().rev().find(|l| l.contains(&needle) && !l.contains("printf")) {
                found = line[line.find(&needle).unwrap()..].trim().to_owned();
                return true;
            }
            false
        });
        found
    };

    let manual_probe = probe_shell(&mut c2, 20, &manual_addr, "MANUAL");
    let local_probe = probe_shell(&mut c2, 30, &local_addr, "LOCAL");
    let remote_probe = probe_shell(&mut c2, 40, &remote_addr, "REMOTE");

    fn norm(s: &str) -> &str {
        s.split_once('|').map(|(_, rest)| rest).unwrap_or(s)
    }
    assert!(norm(&manual_probe).starts_with("BASH=yes|"), "expected manual shell to be bash: {manual_probe}");
    assert_eq!(
        norm(&local_probe),
        norm(&manual_probe),
        "recovered local agent post-exit shell env diverged from manual shell: local={local_probe:?}, manual={manual_probe:?}"
    );
    assert_eq!(
        norm(&remote_probe),
        norm(&manual_probe),
        "recovered remote_shell agent post-exit shell env diverged from manual shell: remote={remote_probe:?}, manual={manual_probe:?}"
    );
    if cfg!(target_os = "linux") {
        assert!(
            norm(&local_probe).contains("RC=from_bashrc|") && norm(&local_probe).contains("HAS_RC_TOOLS=yes"),
            "Linux post-exit shell must load .bashrc like manual shell: {local_probe}"
        );
    }
}

#[cfg(unix)]
#[test]
fn combined_keep_with_labels_atomically_parks_and_restores_acp_and_pty() {
    use serde_json::json;

    let s = Session::new();

    // 1. ACP agent: trash + park in ONE atomic `agent.keep` RPC, then restore + wake in ONE atomic `agent.keep` RPC.
    let a1 = run_fake(&s, &["--keep"]);
    let mut c = s.connect();
    let a1_pid = get(&s, &a1)["pid"].as_i64().unwrap();
    let trash_acp = c.call(
        1,
        "agent.keep",
        json!({
            "agent": &a1,
            "keep": false,
            "labels": { "herdr.trashed": "1700000000000", "herdr.parked": "1", "herdr.space": "" }
        }),
    );
    assert!(trash_acp.get("error").is_none(), "{trash_acp}");
    wait_until("a1 parked via single agent.keep", || {
        let g = get(&s, &a1);
        g["state"] == "live" && g["pid"].is_null() && g["reason"] == "parked" && !pid_alive(a1_pid)
    });

    let restore_acp = c.call(
        2,
        "agent.keep",
        json!({
            "agent": &a1,
            "keep": true,
            "labels": { "herdr.trashed": "", "herdr.parked": "", "herdr.space": "sp-main", "herdr.tab": "tb-1" }
        }),
    );
    assert!(restore_acp.get("error").is_none(), "{restore_acp}");
    assert_eq!(restore_acp["result"]["labels"]["herdr.space"], "sp-main");
    wait_until("a1 restored and awake via single agent.keep", || {
        let g = get(&s, &a1);
        g["state"] == "live" && g["status"]["state"] == "idle" && g["pid"].as_i64().is_some()
    });

    // 2. PTY terminal: trash + park in ONE atomic `terminal.keep` RPC, then restore + fast-wake in ONE RPC.
    let trun = c.call(3, "terminal.run", json!({ "argv": ["/bin/sh"], "keep": true }));
    let t1 = trun["result"]["address"].as_str().unwrap().to_owned();
    let t1_pid = trun["result"]["pid"].as_i64().unwrap();

    let trash_pty = c.call(
        4,
        "terminal.keep",
        json!({
            "terminal": &t1,
            "keep": false,
            "labels": { "herdr.trashed": "1700000000000", "herdr.parked": "1" }
        }),
    );
    assert!(trash_pty.get("error").is_none(), "{trash_pty}");
    wait_until("t1 parked via single terminal.keep", || {
        let g = c.call(5, "terminal.get", json!({ "terminal": &t1 }))["result"].clone();
        g["state"] == "live" && g["pid"].is_null() && g["reason"] == "parked" && !pid_alive(t1_pid)
    });

    let restore_pty = c.call(
        6,
        "terminal.keep",
        json!({
            "terminal": &t1,
            "keep": true,
            "labels": { "herdr.trashed": "", "herdr.parked": "", "herdr.space": "sp-main" }
        }),
    );
    assert!(restore_pty.get("error").is_none(), "{restore_pty}");
    assert_eq!(restore_pty["result"]["labels"]["herdr.space"], "sp-main");
    wait_until("t1 restored with new pid via single terminal.keep", || {
        let g = c.call(7, "terminal.get", json!({ "terminal": &t1 }))["result"].clone();
        g["state"] == "live" && g["pid"].as_i64().is_some()
    });
}

#[test]
fn parked_acp_agent_accepts_config_and_wakes_directly_on_send() {
    let s = Session::new();
    let a1 = run_fake(&s, &["--keep"]);
    s.json(&["send", "--wait", a1.as_str(), "PING"]);
    assert_eq!(get(&s, &a1)["turn"], 1);

    // Reboot with no eager ACP recoveries: the kept agent boots straight into the parked state
    // (`state == "live"`, `pid == null`, `reason == "parked"`), exactly like sweep_idle_sessions.
    let conf_dir = s.root.join("config/herdr2");
    std::fs::create_dir_all(&conf_dir).unwrap();
    std::fs::write(conf_dir.join("config.toml"), "max_eager_acp_recoveries = 0\n").unwrap();
    s.json(&["server", "restart"]);
    wait_until("a1 parked after reboot", || {
        let g = get(&s, &a1);
        g["state"] == "live" && g["pid"].is_null() && g["reason"] == "parked"
    });

    // While parked (pid == null): `agent.config` must succeed without any "is lost" failure,
    // persist the mode/model locally, and NOT wake the agent.
    let after_perm = s.json(&["config", a1.as_str(), "--id", "permissions", "--value", "approve-all"]);
    assert_eq!(after_perm["permission_mode"], "approve-all", "{after_perm}");
    let after_model = s.json(&["config", a1.as_str(), "--id", "model", "--value", "gpt-parked"]);
    assert_eq!(after_model["model"], "gpt-parked", "{after_model}");
    let g = get(&s, &a1);
    assert_eq!(g["reason"], "parked", "config must not wake a parked agent: {g}");
    assert!(g["pid"].is_null(), "{g}");

    // Direct send (no `agent.keep` first): wakes the parked session and completes the next turn.
    s.json(&["send", "--wait", a1.as_str(), "FOLLOWUP_AFTER_PARK"]);
    wait_until("parked a1 woke and completed turn 2", || {
        let g = get(&s, &a1);
        g["turn"] == 2 && g["pid"].as_i64().is_some()
    });
    let after_wake = get(&s, &a1);
    assert_eq!(after_wake["permission_mode"], "approve-all", "mode must survive the wake: {after_wake}");
    assert_eq!(after_wake["model"], "gpt-parked", "model override must survive the wake: {after_wake}");
}
