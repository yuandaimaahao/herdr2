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
    let root =
        crate::test_tmp().join(format!("h2-park-cli-{}-{}", std::process::id(), crate::platform::random_hex()));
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
