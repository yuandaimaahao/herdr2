use super::{is_permanent_missing_path_error, missing_unrecoverable_workspace_path};
use crate::agents::{NewAgent, Registry};
use crate::paths::Paths;
use crate::runtime::Core;
use crate::terminals::NewTerminal;

#[test]
fn retries_back_off_forever_and_reset_only_after_a_stable_program() {
    let mut reg = Registry::default();
    let id = reg.create(NewAgent { argv: vec!["sh".into()], keep: true, ..Default::default() }, 0).unwrap();
    let a = reg.agents.get_mut(&id).unwrap();
    for delay in [1500, 3000, 6000, 12_000, 30_000, 60_000, 60_000] {
        a.schedule_restart(100_000);
        assert_eq!(a.restart_delay_ms, delay);
        assert_eq!(a.restart_after_ms, 100_000 + delay);
    }
    a.program_started_ms = Some(90_001);
    a.schedule_restart(100_000);
    assert_eq!(a.restart_delay_ms, 60_000, "a short-lived program does not reset retries");
    a.program_started_ms = Some(90_000);
    a.schedule_restart(100_000);
    assert_eq!(a.restart_delay_ms, 1500);
    a.schedule_restart(100_000);
    assert_eq!(a.restart_delay_ms, 3000);
    assert!(a.is_live());
}

#[test]
fn restore_cli_sessions_config_defaults_on_and_can_be_disabled() {
    let default_cfg = crate::config::Config::default();
    assert!(default_cfg.restore_cli_sessions());
    assert!(!default_cfg.restore_screen.unwrap_or(false));

    let off: crate::config::Config = toml::from_str("restore_cli_sessions = false\n").unwrap();
    assert!(!off.restore_cli_sessions());
    assert!(!off.restore_screen.unwrap_or(false));
}

#[test]
fn detects_missing_drove_worktree_and_bwrap_bind_paths() {
    let mut reg = Registry::default();
    let id = reg
        .create(
            NewAgent {
                argv: vec![
                    "bwrap".into(),
                    "--bind".into(),
                    "/nonexistent/drove/worktrees/run_x/w1".into(),
                    "/work".into(),
                ],
                cwd: "/nonexistent/drove/worktrees/run_x/w1".into(),
                keep: true,
                ..Default::default()
            },
            0,
        )
        .unwrap();
    let a = reg.agents.get_mut(&id).unwrap();
    assert!(missing_unrecoverable_workspace_path(a).is_some());

    a.cwd = "/tmp".into();
    // Still catches missing --bind source path in bwrap argv!
    assert_eq!(missing_unrecoverable_workspace_path(a).as_deref(), Some("/nonexistent/drove/worktrees/run_x/w1"));

    let id2 = reg
        .create(NewAgent { argv: vec!["codex".into()], cwd: "/tmp".into(), keep: true, ..Default::default() }, 0)
        .unwrap();
    let normal = reg.agents.get(&id2).unwrap();
    assert!(missing_unrecoverable_workspace_path(normal).is_none());

    assert!(is_permanent_missing_path_error(
        "bwrap: Can't find source path /home/u/.local/state/herdr2/default/drove/worktrees/run_1/w: No such file or directory"
    ));
}

#[test]
fn park_pty_preserves_shell_launched_cli_identity_cwd_and_status() {
    let root = crate::test_tmp().join(format!("h2-park-cli-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();

    let id = {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec!["/bin/zsh".into()],
                    cwd: "/home/u".into(),
                    keep: true,
                    cols: 100,
                    rows: 30,
                    ..Default::default()
                },
                10,
            )
            .unwrap();
        let t = st.pty_reg.terminals.get_mut(&id).unwrap();
        t.pid = Some(100);
        t.holder = Some("holder-1".into());
        t.foreground = Some(crate::foreground::Foreground {
            pid: 205,
            name: "claude".into(),
            argv: vec!["claude".into(), "--dangerously-skip-permissions".into()],
            cwd: "/home/u/Work/ProjB".into(),
        });
        let _ = crate::status::apply_terminal(
            t,
            &ghostty_vt::StatusReport {
                state: "working",
                kind: None,
                progress: None,
                id: String::new(),
                app: "claude-code".into(),
                title: String::new(),
                message: String::new(),
            },
        );
        let _ = crate::status::apply_terminal(
            t,
            &ghostty_vt::StatusReport {
                state: "idle",
                kind: None,
                progress: None,
                id: String::new(),
                app: "claude-code".into(),
                title: String::new(),
                message: String::new(),
            },
        );
        t.work_ms = Some(12_300);
        t.total_work_ms = 24_600;
        t.semantic_title = Some("Fix idle sidebar sync".into());
        id
    };

    assert!(core.park_pty(id), "park_pty must succeed for live shell-launched CLI");

    let st = core.lock();
    let t = st.pty_reg.terminals.get(&id).unwrap();
    assert_eq!(t.reason.as_deref(), Some("parked"));
    assert!(t.pid.is_none());
    assert!(t.foreground.is_none());
    assert_eq!(t.cwd, "/home/u/Work/ProjB", "parked terminal cwd must track foreground cwd");
    assert_eq!(
        crate::pty_adapters::PtyCliKind::detect(&t.argv),
        crate::pty_adapters::PtyCliKind::Claude,
        "parked shell-launched CLI must wrap CLI argv so clients keep recognizing it as an agent: {:?}",
        t.argv
    );
    assert_eq!(t.status.as_ref().map(|s| s.state.as_str()), Some("idle"));
    assert_eq!(t.status.as_ref().map(|s| s.app.as_str()), Some("claude-code"));
    assert_eq!(t.turn, 1);
    assert_eq!(t.work_ms, Some(12_300));
    assert_eq!(t.total_work_ms, 24_600);
    assert_eq!(t.semantic_title.as_deref(), Some("Fix idle sidebar sync"));
    drop(st);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sweep_idle_sessions_skips_reclaim_when_memory_abundant_and_evicts_lru_under_pressure() {
    use crate::platform::{
        SystemMemory,
        memory::{GIB, MIB},
    };
    use crate::terminals::SavedCliResume;
    use std::collections::BTreeMap;

    let root = crate::test_tmp().join(format!("h2-mem-sweep-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    std::fs::write(&paths.config, "pty_idle_park_secs = 60\nacp_idle_park_secs = 60\n").unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();

    let mk_pty = |last_ms: u64, mounted_space: Option<&str>| -> u32 {
        let mut labels = BTreeMap::new();
        if let Some(sp) = mounted_space {
            labels.insert("herdr.space".into(), sp.into());
            labels.insert("herdr.tab".into(), "tb-1".into());
        }
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec!["/bin/zsh".into()],
                    cwd: "/tmp".into(),
                    keep: true,
                    cols: 80,
                    rows: 24,
                    labels,
                    ..Default::default()
                },
                1_000,
            )
            .unwrap();
        let t = st.pty_reg.terminals.get_mut(&id).unwrap();
        t.pid = Some(1000 + id);
        t.holder = Some("holder-1".into());
        t.status_ms = Some(last_ms);
        t.saved_cli = Some(SavedCliResume {
            kind: "claude".into(),
            session_id: Some(format!("sid-{id}")),
            transcript_path: None,
            cli_argv: vec!["claude".into()],
            wrapper_shell: Some("/bin/zsh".into()),
        });
        id
    };

    // Three idle CLI terminals well past the 60s TTL:
    // - `t_mounted`: oldest overall (`status_ms = 2_000`), but mounted in a workspace tab
    // - `t_bg_older`: unmounted background session (`status_ms = 5_000`)
    // - `t_bg_newer`: unmounted background session (`status_ms = 9_000`)
    let t_mounted = mk_pty(2_000, Some("sp-main"));
    let t_bg_older = mk_pty(5_000, None);
    let t_bg_newer = mk_pty(9_000, None);
    let t_pair = {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec!["claude".into()],
                    cwd: "/tmp".into(),
                    keep: false,
                    cols: 80,
                    rows: 24,
                    labels: BTreeMap::from([("pair.role".into(), "sub".into())]),
                    ..Default::default()
                },
                1_000,
            )
            .unwrap();
        let t = st.pty_reg.terminals.get_mut(&id).unwrap();
        t.pid = Some(1000 + id);
        t.holder = Some("holder-1".into());
        t.status_ms = Some(1_000);
        t.saved_cli = Some(SavedCliResume {
            kind: "claude".into(),
            session_id: Some("pair-sid".into()),
            transcript_path: None,
            cli_argv: vec!["claude".into()],
            wrapper_shell: None,
        });
        id
    };

    // 1. Abundant RAM (8 GiB free / 16 GiB total, reserve = 3.2 GiB): ZERO sessions reclaimed!
    let parked_abundant =
        core.sweep_idle_sessions_with_memory(|| Some(SystemMemory { total_bytes: 16 * GIB, available_bytes: 8 * GIB }));
    assert_eq!(parked_abundant, 0, "abundant memory must not reclaim idle agents");
    {
        let st = core.lock();
        for id in [t_mounted, t_bg_older, t_bg_newer] {
            assert!(st.pty_reg.terminals[&id].pid.is_some(), "t{id} must stay warm");
            assert_ne!(st.pty_reg.terminals[&id].reason.as_deref(), Some("parked"));
        }
    }

    // 2. Mild memory pressure (3150 MiB free / 16 GiB total; reserve = 3276.8 MiB):
    //    Reclaiming 1 session (+192 MiB credit -> 3342 MiB >= 3276.8 MiB) recovers above reserve,
    //    and unmounted `t_bg_older` is evicted first while `t_bg_newer` and `t_mounted` stay alive!
    let parked_mild = core
        .sweep_idle_sessions_with_memory(|| Some(SystemMemory { total_bytes: 16 * GIB, available_bytes: 3150 * MIB }));
    assert_eq!(parked_mild, 1, "mild pressure should progressively evict only 1 session");
    {
        let st = core.lock();
        assert_eq!(st.pty_reg.terminals[&t_bg_older].reason.as_deref(), Some("parked"));
        assert!(st.pty_reg.terminals[&t_bg_newer].pid.is_some(), "newer background session stays warm");
        assert!(st.pty_reg.terminals[&t_mounted].pid.is_some(), "mounted session stays warm");
    }

    // 3. Deep memory pressure (1024 MiB free / 16 GiB total): remaining idle sessions are reclaimed.
    let parked_deep = core
        .sweep_idle_sessions_with_memory(|| Some(SystemMemory { total_bytes: 16 * GIB, available_bytes: 1024 * MIB }));
    assert_eq!(parked_deep, 2);
    {
        let st = core.lock();
        for id in [t_mounted, t_bg_older, t_bg_newer] {
            assert_eq!(st.pty_reg.terminals[&id].reason.as_deref(), Some("parked"));
            assert!(st.pty_reg.terminals[&id].pid.is_none());
        }
        assert!(st.pty_reg.terminals[&t_pair].pid.is_some(), "pair children stay out of the idle park sweep");
        assert_ne!(st.pty_reg.terminals[&t_pair].reason.as_deref(), Some("parked"));
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn sweep_idle_acp_park_honors_latest_transcript_entry_activity() {
    use crate::acp::transport::Transport;
    use crate::acp::{SessionCommand, SessionHandle};
    use crate::platform::{
        SystemMemory,
        memory::{GIB, MIB},
    };
    use crate::transcript::Entry;

    let root = crate::test_tmp().join(format!("h2-acp-sweep-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    std::fs::write(&paths.config, "pty_idle_park_secs = 60\nacp_idle_park_secs = 60\n").unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let mem = || Some(SystemMemory { total_bytes: 16 * GIB, available_bytes: 1024 * MIB });

    let now = crate::runtime::now_ms();
    let stale_ms = now.saturating_sub(120_000); // 2x past the 60s ACP park TTL
    let fresh_ms = now.saturating_sub(5_000); // recent background `session/update` activity

    let (streaming, silent, waiters) = {
        let mut st = core.lock();
        let mk = |st: &mut crate::runtime::State| -> (u32, crate::acp::transport::ChildWaiter) {
            let id = st
                .reg
                .create(NewAgent { argv: vec!["acp-agent".into()], keep: true, ..Default::default() }, 1)
                .unwrap();
            let a = st.reg.agents.get_mut(&id).unwrap();
            a.pid = Some(2000 + id);
            a.status_ms = Some(stale_ms);
            let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel::<SessionCommand>();
            let (transport, waiter, _inbound) = Transport::spawn(&["cat".into()], &Default::default(), "/").unwrap();
            st.sessions.insert(id, SessionHandle { cmd_tx, transport, token: 1 });
            (id, waiter)
        };
        let (streaming, w1) = mk(&mut st);
        let (silent, w2) = mk(&mut st);
        let waiters = vec![w1, w2];
        // `streaming` is spontaneously emitting background follow-ups: its latest transcript
        // entry is fresh even though `status` stayed "idle" and `status_ms` is past the TTL.
        st.transcripts.entry(streaming).or_default().push(Entry::ToolCall {
            turn: 1,
            id: "tc-1".into(),
            title: "background follow-up".into(),
            tool_kind: None,
            status: "in_progress".into(),
            detail: None,
            attachments: vec![],
            ts_ms: fresh_ms,
        });
        (streaming, silent, waiters)
    };

    let parked = core.sweep_idle_sessions_with_memory(mem);
    assert_eq!(parked, 1, "only the silent agent (no fresh transcript entry) is parked");
    {
        let st = core.lock();
        assert!(st.sessions.contains_key(&streaming), "fresh transcript activity must keep the ACP session warm");
        assert_ne!(st.reg.agents[&streaming].reason.as_deref(), Some("parked"));
        assert!(st.reg.agents[&streaming].pid.is_some());
        assert_eq!(st.reg.agents[&silent].reason.as_deref(), Some("parked"));
        assert!(st.reg.agents[&silent].pid.is_none());
        assert!(!st.sessions.contains_key(&silent));
    }

    // Once the streaming agent's transcript also goes past the TTL, it parks like any idle agent.
    {
        let mut st = core.lock();
        st.transcripts.entry(streaming).or_default().push(Entry::Assistant {
            turn: 1,
            text: "background chunk".into(),
            attachments: vec![],
            ts_ms: stale_ms,
        });
    }
    let parked = core.sweep_idle_sessions_with_memory(mem);
    assert_eq!(parked, 1);
    {
        let st = core.lock();
        assert_eq!(st.reg.agents[&streaming].reason.as_deref(), Some("parked"));
        assert!(st.reg.agents[&streaming].pid.is_none());
        assert!(!st.sessions.contains_key(&streaming));
    }

    for waiter in waiters {
        let _ = waiter.wait().await;
    }
    core.flush_saved().await.unwrap();
    drop(core);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn spawn_parked_pty_preallocates_screen_immediately_before_holder_wake() {
    let root =
        crate::test_tmp().join(format!("h2-fast-pty-screen-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();

    let id = {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec!["/bin/sh".into()],
                    cwd: "/tmp".into(),
                    keep: true,
                    cols: 120,
                    rows: 36,
                    ..Default::default()
                },
                10,
            )
            .unwrap();
        let t = st.pty_reg.terminals.get_mut(&id).unwrap();
        t.reason = Some("parked".into());
        id
    };
    assert!(!core.lock().screens.contains_key(&id));

    // Synchronously pre-populates `st.screens` before returning so concurrent UI attach never sees missing screen.
    core.clone().spawn_parked_pty(id);
    assert!(core.lock().screens.contains_key(&id), "screen must be ready synchronously on spawn_parked_pty");

    core.stop.notify_waiters();
    core.lock().stopping = true;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn osc7577_and_detect_rules_persist_privately_and_plan_shell_wrapped_recovery() {
    use base64::Engine as _;
    let root = crate::test_tmp().join(format!("h2-osc7577-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    std::fs::write(
        &paths.config,
        r#"
[resume]
enabled = true

[resume.rules.ssh]
detect = true
command = ["ssh", "*"]
flags = { "-A" = "keep", "-p" = { action = "keep", values = 1 } }
"#,
    )
    .unwrap();
    let workdir = root.join("proj");
    std::fs::create_dir_all(&workdir).unwrap();
    let core = Core::start(paths.clone(), crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();

    // 1) OSC 7577 streaming report via `core.output`
    let token = crate::resume::generate_token();
    let id_osc = {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec!["/bin/zsh".into()],
                    cwd: workdir.display().to_string(),
                    keep: true,
                    cols: 120,
                    rows: 36,
                    ..Default::default()
                },
                10,
            )
            .unwrap();
        st.screens.insert(id, ghostty_vt::Terminal::new(120, 36, 64 * 1024));
        let t = st.pty_reg.terminals.get_mut(&id).unwrap();
        t.pid = Some(std::process::id());
        t.holder = Some("holder-1".into());
        t.osc7577_token = Some(token.clone());
        id
    };

    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
    let now_secs = crate::runtime::now_ms() / 1000;
    let my_pid = std::process::id();
    let session_vim = workdir.join("session.vim").display().to_string();
    let body_prefix = format!(
        "pid={my_pid}:time={now_secs}:argv={},{},{}:cwd={}",
        b64("nvim"),
        b64("-S"),
        b64(&session_vim),
        b64(&workdir.display().to_string()),
    );
    let mac = crate::resume::compute_osc7577_mac(body_prefix.as_bytes(), &token);
    let seq = format!("\x1b]7577;{body_prefix}:mac={mac}\x1b\\");
    {
        let mut st = core.lock();
        // Feed in two split chunks to exercise streaming boundary reassembly.
        let mid = seq.len() / 2;
        core.output(&mut st, id_osc, &seq.as_bytes()[..mid]);
        core.output(&mut st, id_osc, &seq.as_bytes()[mid..]);
    }

    {
        let mut st = core.lock();
        let pub_val = serde_json::to_value(crate::terminals::Public(st.pty_reg.terminals[&id_osc].clone())).unwrap();
        assert!(pub_val.get("osc7577_token").is_none(), "token must never appear in Public JSON");
        assert!(pub_val.get("saved_resume").is_none(), "saved_resume must stay private");

        // Simulate daemon/holder restart (`holder_lost`) and verify recovery plan wraps `nvim -S ...` in `/bin/zsh`.
        st.pty_reg.finish(id_osc, None, None, "holder_lost", crate::runtime::now_ms());
        let cfg = crate::config::load(&paths.config).unwrap();
        let shell = vec!["/bin/zsh".to_string()];
        let mut env = std::collections::BTreeMap::new();
        let t = st.pty_reg.terminals.get_mut(&id_osc).unwrap();
        let (spawn_cwd, resumed) =
            crate::resume::prepare_fallback_spawn(t, &cfg.resume, workdir.display().to_string(), &shell, &mut env);
        assert!(resumed);
        assert_eq!(spawn_cwd, workdir.display().to_string());
        assert!(t.argv.contains(&"nvim".to_string()) && t.argv.contains(&session_vim), "argv={:?}", t.argv);
    }

    // 2) Declarative `detect = true` rule via `on_foreground_poll` + 2s grace window
    {
        let cfg = crate::config::load(&paths.config).unwrap();
        let mut st = core.lock();
        let id_det = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec!["/bin/zsh".into()],
                    cwd: workdir.display().to_string(),
                    keep: true,
                    cols: 120,
                    rows: 36,
                    ..Default::default()
                },
                20,
            )
            .unwrap();
        let t = st.pty_reg.terminals.get_mut(&id_det).unwrap();
        let fg = crate::foreground::Foreground {
            pid: my_pid as i32,
            name: "ssh".into(),
            argv: vec!["ssh".into(), "-A".into(), "-p".into(), "2222".into(), "devbox".into()],
            cwd: workdir.display().to_string(),
        };
        assert!(crate::resume::on_foreground_poll(t, &cfg.resume, Some(&fg), false, false, 10_000));
        // User drops to root shell briefly right before logout (t=10_500ms < 2000ms grace): record survives!
        let shell_fg = crate::foreground::Foreground {
            pid: 1,
            name: "zsh".into(),
            argv: vec!["/bin/zsh".into()],
            cwd: workdir.display().to_string(),
        };
        let _ = crate::resume::on_foreground_poll(t, &cfg.resume, Some(&shell_fg), true, false, 10_500);
        let plan =
            crate::resume::plan_program_recovery(t, &cfg.resume, &workdir.display().to_string(), &["/bin/zsh".into()])
                .expect("grace window preserves ssh resume for logout/shutdown");
        assert_eq!(plan.program_argv, vec!["ssh", "-A", "-p", "2222", "devbox"]);

        // Staying at shell root past 2000ms grace window clears the detected record cleanly.
        let _ = crate::resume::on_foreground_poll(t, &cfg.resume, Some(&shell_fg), true, false, 13_000);
        assert!(
            crate::resume::plan_program_recovery(t, &cfg.resume, &workdir.display().to_string(), &["/bin/zsh".into()])
                .is_none()
        );
    }

    core.stop.notify_waiters();
    core.lock().stopping = true;
    let _ = std::fs::remove_dir_all(&root);
}
