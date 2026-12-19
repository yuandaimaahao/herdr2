use super::*;

#[test]
fn command_flags_keep_shell_roots_from_clearing_live_status() {
    for shell in ["sh", "bash", "zsh", "fish", "nu", "dash", "ksh", "tcsh"] {
        let mut root = Foreground { pid: 1, name: shell.into(), argv: vec![shell.into()], cwd: "/".into() };
        assert!(is_shell_root(&root), "{shell}");
        for arg in ["-i", "-li", "--login", "--no-config"] {
            root.argv = vec![shell.into(), arg.into()];
            assert!(is_shell_root(&root), "{shell} {arg}");
        }
        for arg in ["-c", "-cecho", "-ic echo", "--command", "--command=echo", "--commands", "--commands=echo"] {
            root.argv = vec![shell.into(), arg.into()];
            assert!(!is_shell_root(&root), "{shell} {arg}");
        }
    }
}

#[test]
fn exiting_or_switching_cli_agent_clears_stale_checkpoints_but_preserves_plain_shell_snaps() {
    use crate::checkpoint::{CheckpointMeta, TargetCheckpoints};
    use crate::paths::Paths;
    use crate::terminals::NewTerminal;

    let root = crate::test_tmp().join(format!("h2-fg-ckpt-{}-{}", std::process::id(), crate::platform::random_hex()));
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
                    argv: vec!["zsh".into()],
                    cwd: root.to_string_lossy().to_string(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.pty_reg.terminals.get_mut(&id).unwrap().pid = Some(100);
        id
    };
    let addr = crate::terminals::address(id);
    let cwd = root.to_string_lossy().to_string();
    let zsh = Foreground { pid: 100, name: "zsh".into(), argv: vec!["zsh".into()], cwd: cwd.clone() };
    let claude = Foreground { pid: 200, name: "claude".into(), argv: vec!["claude".into()], cwd: cwd.clone() };
    let codex = Foreground { pid: 300, name: "codex".into(), argv: vec!["codex".into()], cwd: cwd.clone() };
    let ls = Foreground { pid: 400, name: "ls".into(), argv: vec!["ls".into()], cwd };

    // 1. Agent A (claude) runs and leaves checkpoints + sent prompts; exiting back to zsh clears them and resets turn.
    {
        let mut st = core.lock();
        {
            let t = st.pty_reg.terminals.get_mut(&id).unwrap();
            t.foreground = Some(claude.clone());
            t.turn = 4;
        }
        st.pty_prompts.insert(id, vec![(1, 10, "prompt A".into())]);
        core.save_target_checkpoints(
            &mut st,
            TargetCheckpoints {
                addr: addr.clone(),
                cli_kind: Some("claude".into()),
                cli_session_id: Some("sess-a".into()),
                cli_fg_pid: Some(200),
                checkpoints: vec![CheckpointMeta {
                    turn: 1,
                    session_turn: Some(1),
                    ref_name: "refs/herdr2/checkpoints/test/t1/turn-1".into(),
                    commit_oid: "deadbeef".into(),
                    head_oid: None,
                    prompt: Some("prompt A".into()),
                    label: None,
                    label_source: None,
                    files: vec![],
                    multi_repo: None,
                    ts_ms: 10,
                }],
                ..Default::default()
            },
        );
        core.apply_foreground_update(&mut st, id, Some(zsh.clone()));
        let after = core.target_checkpoints(&mut st, &addr);
        assert!(after.checkpoints.is_empty(), "exiting CLI back to shell must clear Agent A checkpoints");
        assert!(after.cli_kind.is_none());
        assert!(after.cli_session_id.is_none());
        assert!(!st.pty_prompts.contains_key(&id));
        assert_eq!(st.pty_reg.terminals[&id].turn, 0, "exiting CLI to shell must reset turn to 0");
    }

    // 2. Rapid switch directly from Agent A (claude) to clean Agent B (codex) also clears stale checkpoints.
    {
        let mut st = core.lock();
        st.pty_reg.terminals.get_mut(&id).unwrap().foreground = Some(claude.clone());
        core.save_target_checkpoints(
            &mut st,
            TargetCheckpoints {
                addr: addr.clone(),
                cli_kind: Some("claude".into()),
                cli_session_id: Some("sess-a".into()),
                cli_fg_pid: Some(200),
                checkpoints: vec![CheckpointMeta {
                    turn: 1,
                    session_turn: Some(1),
                    ref_name: "refs/herdr2/checkpoints/test/t1/turn-1".into(),
                    commit_oid: "deadbeef".into(),
                    head_oid: None,
                    prompt: Some("prompt A".into()),
                    label: None,
                    label_source: None,
                    files: vec![],
                    multi_repo: None,
                    ts_ms: 10,
                }],
                ..Default::default()
            },
        );
        core.apply_foreground_update(&mut st, id, Some(codex));
        let after = core.target_checkpoints(&mut st, &addr);
        assert!(after.checkpoints.is_empty(), "starting fresh clean CLI agent must clear previous CLI checkpoints");
    }

    // 3. Manual checkpoint taken in a plain shell survives running and exiting `ls`.
    {
        let mut st = core.lock();
        st.pty_reg.terminals.get_mut(&id).unwrap().foreground = Some(zsh.clone());
        core.save_target_checkpoints(
            &mut st,
            TargetCheckpoints {
                addr: addr.clone(),
                checkpoints: vec![CheckpointMeta {
                    turn: 0,
                    session_turn: None,
                    ref_name: "refs/herdr2/checkpoints/test/t1/turn-0".into(),
                    commit_oid: "cafebabe".into(),
                    head_oid: None,
                    prompt: None,
                    label: Some("manual".into()),
                    label_source: Some("manual".into()),
                    files: vec![],
                    multi_repo: None,
                    ts_ms: 20,
                }],
                ..Default::default()
            },
        );
        core.apply_foreground_update(&mut st, id, Some(ls));
        core.apply_foreground_update(&mut st, id, Some(zsh.clone()));
        let after = core.target_checkpoints(&mut st, &addr);
        assert_eq!(after.checkpoints.len(), 1, "plain shell manual snapshot must be preserved");
    }

    // 4. Exiting Claude archives its session checkpoints so later `claude -c` re-attaches them
    // even if a placeholder T0 baseline was already captured on the same fg_pid.
    {
        let mut st = core.lock();
        st.pty_reg.terminals.get_mut(&id).unwrap().foreground = Some(claude);
        core.save_target_checkpoints(
            &mut st,
            TargetCheckpoints {
                addr: addr.clone(),
                repo_root: Some(root.to_string_lossy().to_string()),
                cli_kind: Some("claude".into()),
                cli_session_id: Some("sess-resume-1".into()),
                cli_fg_pid: Some(200),
                checkpoints: vec![
                    CheckpointMeta {
                        turn: 0,
                        session_turn: None,
                        ref_name: "refs/herdr2/checkpoints/test/t1/0".into(),
                        commit_oid: "11111111".into(),
                        head_oid: None,
                        prompt: None,
                        label: None,
                        label_source: None,
                        files: vec![],
                        multi_repo: None,
                        ts_ms: 100,
                    },
                    CheckpointMeta {
                        turn: 1,
                        session_turn: Some(1),
                        ref_name: "refs/herdr2/checkpoints/test/t1/1".into(),
                        commit_oid: "22222222".into(),
                        head_oid: None,
                        prompt: Some("add calc".into()),
                        label: None,
                        label_source: None,
                        files: vec![],
                        multi_repo: None,
                        ts_ms: 200,
                    },
                ],
                ..Default::default()
            },
        );
        // Exit to zsh: active view becomes clean...
        core.apply_foreground_update(&mut st, id, Some(zsh));
        assert!(core.target_checkpoints(&mut st, &addr).checkpoints.is_empty());
        // ...but archived session checkpoints are preserved and loadable on `-c` / `--resume`!
        let archived = core
            .load_archived_cli_session("claude", Some("sess-resume-1"), Some(&root.to_string_lossy()))
            .expect("archived claude session must survive exit to shell");
        assert_eq!(archived.checkpoints.len(), 2);

        // Simulate user running `claude --dangerously-skip-permissions -c` where a blank T0
        // raced ahead with the same cli_fg_pid before reattach ran.
        let claude_continue = Foreground {
            pid: 400,
            name: "claude".into(),
            argv: vec!["claude".into(), "--dangerously-skip-permissions".into(), "-c".into()],
            cwd: root.to_string_lossy().to_string(),
        };
        core.apply_foreground_update(&mut st, id, Some(claude_continue));
        core.save_target_checkpoints(
            &mut st,
            TargetCheckpoints {
                addr: addr.clone(),
                repo_root: Some(root.to_string_lossy().to_string()),
                cli_fg_pid: Some(400),
                checkpoints: vec![CheckpointMeta {
                    turn: 0,
                    session_turn: None,
                    ref_name: "refs/herdr2/checkpoints/test/t1/0".into(),
                    commit_oid: "99999999".into(),
                    head_oid: None,
                    prompt: None,
                    label: None,
                    label_source: None,
                    files: vec![],
                    multi_repo: None,
                    ts_ms: 300,
                }],
                ..Default::default()
            },
        );
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let core_arc = Arc::new(core);
    let reattached = rt.block_on(crate::pty_adapters::reattach_resumed_cli_checkpoints(&core_arc, id));
    assert!(
        reattached,
        "claude -c must automatically re-attach archived session checkpoints even after placeholder T0"
    );
    {
        let mut st = core_arc.lock();
        let restored = core_arc.target_checkpoints(&mut st, &addr);
        assert_eq!(restored.checkpoints.len(), 2);
        assert_eq!(restored.cli_session_id.as_deref(), Some("sess-resume-1"));
        assert_eq!(restored.cli_fg_pid, Some(400));
        assert_eq!(st.pty_reg.terminals[&id].turn, 1);
    }

    // 5. Post-rollback wrapper `t.argv` containing `--resume <sid>` must NOT re-attach checkpoints
    // after exiting back to `zsh -li` OR when starting a fresh clean `claude --dangerously-skip-permissions`.
    {
        let mut st = core_arc.lock();
        {
            let t = st.pty_reg.terminals.get_mut(&id).unwrap();
            t.argv = vec![
                "/usr/bin/zsh".into(),
                "-lic".into(),
                "\"$@\"; exec \"$0\" -li".into(),
                "/usr/bin/zsh".into(),
                "claude".into(),
                "--dangerously-skip-permissions".into(),
                "--resume".into(),
                "sess-resume-1".into(),
            ];
        }
        let zsh_li = Foreground {
            pid: 100,
            name: "zsh".into(),
            argv: vec!["/usr/bin/zsh".into(), "-li".into()],
            cwd: root.to_string_lossy().to_string(),
        };
        core_arc.apply_foreground_update(&mut st, id, Some(zsh_li));
        assert!(core_arc.target_checkpoints(&mut st, &addr).checkpoints.is_empty());
        assert_eq!(st.pty_reg.terminals[&id].argv, vec!["/usr/bin/zsh", "-li"]);
    }
    assert!(
        !rt.block_on(crate::pty_adapters::reattach_resumed_cli_checkpoints(&core_arc, id)),
        "exited shell root must not re-attach checkpoints from stale wrapper argv"
    );
    {
        let mut st = core_arc.lock();
        let clean_claude = Foreground {
            pid: 500,
            name: "claude".into(),
            argv: vec!["claude".into(), "--dangerously-skip-permissions".into()],
            cwd: root.to_string_lossy().to_string(),
        };
        core_arc.apply_foreground_update(&mut st, id, Some(clean_claude));
    }
    assert!(
        !rt.block_on(crate::pty_adapters::reattach_resumed_cli_checkpoints(&core_arc, id)),
        "fresh clean `claude --dangerously-skip-permissions` must not re-attach old checkpoints"
    );
    {
        let mut st = core_arc.lock();
        assert!(core_arc.target_checkpoints(&mut st, &addr).checkpoints.is_empty());
    }

    drop(core_arc);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn foreground_poll_same_pid_preserves_runtime_saved_cli_session() {
    use crate::paths::Paths;
    use crate::terminals::{NewTerminal, SavedCliResume};

    let root =
        crate::test_tmp().join(format!("h2-fg-savedcli-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();

    let old = "11111111-2222-3333-4444-555555555555";
    let new = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let agy_fg = |pid: i32| Foreground {
        pid,
        name: "agy".into(),
        argv: vec!["agy".into(), "--conversation".into(), old.into()],
        cwd: root.to_string_lossy().to_string(),
    };
    let id = {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec!["zsh".into()],
                    cwd: root.to_string_lossy().to_string(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        let t = st.pty_reg.terminals.get_mut(&id).unwrap();
        t.foreground = Some(agy_fg(700));
        t.saved_cli = Some(SavedCliResume {
            kind: "agy".into(),
            session_id: Some(old.into()),
            transcript_path: Some("/tmp/old-agy-transcript.jsonl".into()),
            cli_argv: vec!["agy".into()],
            wrapper_shell: None,
        });
        id
    };

    // Same PID: a hook updated `saved_cli.session_id` to `<new>` (in-process `/clear`), so a
    // periodic foreground poll carrying the stale `--conversation <old>` argv must keep `<new>`.
    {
        let mut st = core.lock();
        st.pty_reg.terminals.get_mut(&id).unwrap().saved_cli.as_mut().unwrap().session_id = Some(new.into());
        core.apply_foreground_update(&mut st, id, Some(agy_fg(700)));
        let saved = st.pty_reg.terminals[&id].saved_cli.clone().unwrap();
        assert_eq!(saved.session_id.as_deref(), Some(new), "same-PID poll must not clobber the runtime session ID");
        assert_eq!(
            saved.transcript_path.as_deref(),
            Some("/tmp/old-agy-transcript.jsonl"),
            "same-PID poll must preserve the runtime transcript path"
        );
    }

    // Same PID with `saved_cli.session_id` cleared: stays cleared, never resurrects `<old>`.
    {
        let mut st = core.lock();
        st.pty_reg.terminals.get_mut(&id).unwrap().saved_cli.as_mut().unwrap().session_id = None;
        core.apply_foreground_update(&mut st, id, Some(agy_fg(700)));
        let saved = st.pty_reg.terminals[&id].saved_cli.clone().unwrap();
        assert_eq!(saved.session_id, None, "same-PID poll must not resurrect a cleared session ID");
    }

    // A different PID (the CLI was restarted) falls back to the argv-derived session ID.
    {
        let mut st = core.lock();
        core.apply_foreground_update(&mut st, id, Some(agy_fg(800)));
        let saved = st.pty_reg.terminals[&id].saved_cli.clone().unwrap();
        assert_eq!(saved.session_id.as_deref(), Some(old), "a new PID re-reads the session from argv");
    }

    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn exiting_cli_agent_to_shell_clears_digest_timing_status_and_stale_title() {
    use crate::paths::Paths;
    use crate::terminals::NewTerminal;

    let root =
        crate::test_tmp().join(format!("h2-fg-exit-task-{}-{}", std::process::id(), crate::platform::random_hex()));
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
                    argv: vec!["zsh".into()],
                    cwd: root.to_string_lossy().to_string(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.pty_reg.terminals.get_mut(&id).unwrap().pid = Some(100);
        id
    };
    let cwd = root.to_string_lossy().to_string();
    let zsh = Foreground { pid: 100, name: "zsh".into(), argv: vec!["zsh".into()], cwd: cwd.clone() };
    let claude = Foreground { pid: 200, name: "claude".into(), argv: vec!["claude".into()], cwd };

    // 1. First foreground poll of a freshly started CLI that already reported status must NOT wipe its state.
    {
        let mut st = core.lock();
        {
            let t = st.pty_reg.terminals.get_mut(&id).unwrap();
            t.reported = true;
            t.status = Some(crate::status::Status {
                state: "working".into(),
                kind: None,
                progress: None,
                app: "claude-code".into(),
                title: String::new(),
                msg: String::new(),
            });
            t.semantic_title = Some("Fix login flow".into());
            t.micro_summary = Some("Updating auth handler".into());
            t.turn = 3;
            t.working_since = Some(1000);
            t.work_ms = Some(5000);
            t.total_work_ms = 12_000;
            t.status_ms = Some(2000);
            t.title = "✳ Fix login flow".into();
            t.labels.insert("herdr.status".into(), "blocked@3".into());
            t.labels.insert("herdr.view".into(), "peek".into());
        }
        st.pty_digest_last_ai.insert(id, std::time::Instant::now());

        core.apply_foreground_update(&mut st, id, Some(claude.clone()));
        let t = &st.pty_reg.terminals[&id];
        assert_eq!(t.semantic_title.as_deref(), Some("Fix login flow"));
        assert_eq!(t.micro_summary.as_deref(), Some("Updating auth handler"));
        assert!(t.reported);
        assert_eq!(t.turn, 3);
        assert_eq!(t.status.as_ref().map(|s| s.state.as_str()), Some("working"));
    }

    // 2. Exiting the CLI back to shell clears all task info even without checkpoints.
    {
        let mut st = core.lock();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        core.subscribe(&mut st, crate::events::Filter::default(), crate::events::Sink::Waiter(tx));
        core.apply_foreground_update(&mut st, id, Some(zsh.clone()));

        let t = &st.pty_reg.terminals[&id];
        assert_eq!(t.semantic_title, None, "semantic_title must be cleared on CLI exit");
        assert_eq!(t.micro_summary, None, "micro_summary must be cleared on CLI exit");
        assert_eq!(t.status, None, "status must be cleared on CLI exit");
        assert!(!t.reported, "reported must be reset to false on CLI exit");
        assert_eq!(t.turn, 0, "turn must be reset to 0 on CLI exit");
        assert_eq!(t.working_since, None);
        assert_eq!(t.work_ms, None);
        assert_eq!(t.total_work_ms, 0);
        assert_eq!(t.status_ms, None);
        assert!(!t.labels.contains_key("herdr.status"), "manual status label must be cleared");
        assert!(!t.labels.contains_key("herdr.view"), "structured peek view must return to raw terminal on CLI exit");
        assert!(t.title.is_empty(), "unchanged CLI title must be cleared when shell did not overwrite it");
        assert!(!st.pty_digest_last_ai.contains_key(&id));

        let mut kinds = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let Some(kind) = ev["type"].as_str() {
                kinds.push(kind.to_owned());
            }
        }
        assert!(kinds.iter().any(|k| k == "digest"), "must emit digest clear event: {kinds:?}");
        assert!(kinds.iter().any(|k| k == "status"), "must emit status clear event: {kinds:?}");
        assert!(kinds.iter().any(|k| k == "turn"), "must emit turn reset event: {kinds:?}");
        assert!(kinds.iter().any(|k| k == "title"), "must emit title clear event: {kinds:?}");
        assert!(kinds.iter().any(|k| k == "labels"), "must emit labels update event: {kinds:?}");
    }

    // 3. If the shell already updated OSC title before the foreground poll, preserve the shell's title.
    {
        let mut st = core.lock();
        {
            let t = st.pty_reg.terminals.get_mut(&id).unwrap();
            t.title = "✳ Second CLI task".into();
            t.semantic_title = Some("Second CLI task".into());
        }
        core.apply_foreground_update(&mut st, id, Some(claude));
        let t = st.pty_reg.terminals.get_mut(&id).unwrap();
        t.title = "~/Project/herdr2".into();
        t.labels.insert("herdr.view".into(), "split".into());
        core.apply_foreground_update(&mut st, id, Some(zsh));
        let t = &st.pty_reg.terminals[&id];
        assert_eq!(t.semantic_title, None);
        assert!(!t.labels.contains_key("herdr.view"), "split view must return to raw terminal on CLI exit");
        assert_eq!(t.title, "~/Project/herdr2", "shell's fresh title must be preserved");
    }

    // 4. Starting a fresh non-resumed CLI inside an older shell advances `program_started_ms`
    // so transcript discovery does not inherit sessions created while the shell was idle earlier.
    {
        let mut st = core.lock();
        st.pty_reg.terminals.get_mut(&id).unwrap().program_started_ms = Some(1_000);
        let fresh_agy = Foreground {
            pid: 456,
            name: "agy.real".into(),
            argv: vec!["/home/u/.local/bin/agy.real".into(), "--dangerously-skip-permissions".into()],
            cwd: root.to_string_lossy().to_string(),
        };
        core.apply_foreground_update(&mut st, id, Some(fresh_agy));
        let started = st.pty_reg.terminals[&id].program_started_ms.unwrap_or(0);
        assert!(started > 1_000, "fresh CLI start must advance program_started_ms, got {started}");
    }

    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recognizes_windows_bundled_cursor_agent_as_cli_foreground() {
    let hit = |a: &str| {
        is_cli_foreground(&Foreground {
            pid: 64740,
            name: "node.exe".into(),
            argv: vec![a.into()],
            cwd: "D:\\l".into(),
        })
    };
    assert!(hit(r"D:\l\cursor-agent\versions\1\node.exe"));
    assert!(hit(r"C:\x\cursor-agent\cursor-agent.CMD"));
    assert!(hit("/x/cursor-agent.sh"));
    assert!(hit("/x/cursor-agent/versions/1/index.js"));
}

#[test]
fn recognizes_grok_as_cli_foreground() {
    let fg = Foreground {
        pid: 64740,
        name: "grok".into(),
        argv: vec!["grok".into(), "--always-approve".into()],
        cwd: "/tmp/repo".into(),
    };
    assert!(is_cli_foreground(&fg));
    let win_grok = Foreground {
        pid: 60001,
        name: "grok.exe".into(),
        argv: vec![r"D:\Users\u\.grok\bin\grok.exe".into()],
        cwd: r"D:\Users\u".into(),
    };
    assert!(is_cli_foreground(&win_grok));
}

#[test]
fn osc7_cwd_parsing_and_windows_git_bash_sync() {
    use crate::paths::Paths;
    use crate::terminals::NewTerminal;

    // Windows drive paths (`pwd -W`, MSYS `/d/...`, and CMD OSC 9;9), percent-encoding, UTF-8, and host filtering.
    assert_eq!(parse_osc7_cwd("file:///D:/Work/herdr2", "my-pc", true).as_deref(), Some(r"D:\Work\herdr2"));
    assert_eq!(parse_osc7_cwd(r"D:\Work\herdr2\", "my-pc", true).as_deref(), Some(r"D:\Work\herdr2"));
    assert_eq!(parse_osc7_cwd(r"C:\", "my-pc", true).as_deref(), Some(r"C:\"));
    assert_eq!(
        parse_osc7_cwd("file://MY-PC/d:/Work/my%20repo/%E9%A1%B9%E7%9B%AE/", "my-pc", true).as_deref(),
        Some(r"D:\Work\my repo\项目")
    );
    assert_eq!(parse_osc7_cwd("file:///d/Work/herdr2/", "my-pc", true).as_deref(), Some(r"D:\Work\herdr2"));
    assert_eq!(parse_osc7_cwd("file:///c:/", "my-pc", true).as_deref(), Some(r"C:\"));
    assert_eq!(parse_osc7_cwd("file://remote-box/D:/Work/herdr2", "my-pc", true), None);
    assert_eq!(
        parse_osc7_cwd("file://localhost/home/me/my%20app/", "my-pc", false).as_deref(),
        Some("/home/me/my app")
    );

    // `bash --rcfile <path> -i` stays recognized as an interactive shell root.
    let rc_bash = Foreground {
        pid: 10,
        name: "bash.exe".into(),
        argv: vec![
            r"C:\Program Files\Git\bin\bash.exe".into(),
            "--rcfile".into(),
            "C:/Users/me/AppData/Roaming/herdr2/shell/git-bash-init.sh".into(),
            "-i".into(),
        ],
        cwd: r"C:\Users\me".into(),
    };
    assert!(is_shell_root(&rc_bash));
    assert!(is_windows_posix_shell(&rc_bash.name));

    // On Windows, OSC 7 overrides Git Bash's frozen PEB cwd immediately and across subsequent polls,
    // without overriding native Win32 child processes (e.g. PowerShell or Claude).
    let root = crate::test_tmp().join(format!("h2-fg-osc7-{}-{}", std::process::id(), crate::platform::random_hex()));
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
                    argv: rc_bash.argv.clone(),
                    cwd: r"C:\Users\me".into(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.pty_reg.terminals.get_mut(&id).unwrap().pid = Some(10);
        id
    };
    {
        let mut st = core.lock();
        core.apply_foreground_update_for_platform(&mut st, id, Some(rc_bash.clone()), true);
        assert_eq!(st.pty_reg.terminals[&id].foreground.as_ref().unwrap().cwd, r"C:\Users\me");

        // User runs `cd /d/Work/herdr2` in Git Bash -> OSC 7 updates live foreground cwd immediately.
        core.apply_osc7_cwd(&mut st, id, r"D:\Work\herdr2".into(), true);
        assert_eq!(st.pty_reg.terminals[&id].foreground.as_ref().unwrap().cwd, r"D:\Work\herdr2");
        assert_eq!(st.pty_reg.terminals[&id].last_cwd.as_deref(), Some(r"D:\Work\herdr2"));

        // Next 500ms PEB poll still reads frozen `C:\Users\me` from bash.exe, but OSC 7 keeps `D:\Work\herdr2`.
        core.apply_foreground_update_for_platform(&mut st, id, Some(rc_bash), true);
        assert_eq!(st.pty_reg.terminals[&id].foreground.as_ref().unwrap().cwd, r"D:\Work\herdr2");

        // Native Win32 child (e.g. PowerShell) keeps its own live PEB cwd.
        let ps = Foreground {
            pid: 20,
            name: "powershell.exe".into(),
            argv: vec!["powershell.exe".into()],
            cwd: r"E:\Other".into(),
        };
        core.apply_foreground_update_for_platform(&mut st, id, Some(ps), true);
        assert_eq!(st.pty_reg.terminals[&id].foreground.as_ref().unwrap().cwd, r"E:\Other");

        // Windows CMD terminal synthesizes and retains OSC 9;9 cwd even if PEB read returns None.
        let cmd_id = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec![r"C:\Windows\System32\cmd.exe".into()],
                    cwd: r"C:\Users\me".into(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                2,
            )
            .unwrap();
        st.pty_reg.terminals.get_mut(&cmd_id).unwrap().pid = Some(30);
        core.apply_osc7_cwd(&mut st, cmd_id, r"D:\Projects\demo".into(), true);
        assert_eq!(st.pty_reg.terminals[&cmd_id].foreground.as_ref().unwrap().cwd, r"D:\Projects\demo");
        core.apply_foreground_update_for_platform(&mut st, cmd_id, None, true);
        assert_eq!(st.pty_reg.terminals[&cmd_id].foreground.as_ref().unwrap().cwd, r"D:\Projects\demo");
    }
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn windows_git_bash_exec_zsh_subshell_clears_grok_and_cursor_status_on_exit() {
    use crate::paths::Paths;
    use crate::terminals::NewTerminal;

    let root =
        crate::test_tmp().join(format!("h2-fg-win-zsh-{}-{}", std::process::id(), crate::platform::random_hex()));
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
                    argv: vec![r"D:\Program Files\Git\bin\bash.exe".into(), "--login".into(), "-i".into()],
                    cwd: r"D:\Users\me".into(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.pty_reg.terminals.get_mut(&id).unwrap().pid = Some(49424);
        id
    };

    let zsh = Foreground {
        pid: 34952,
        name: "zsh.exe".into(),
        argv: vec!["/usr/bin/zsh".into()],
        cwd: r"D:\Users\me".into(),
    };
    let grok = Foreground {
        pid: 55204,
        name: "grok.exe".into(),
        argv: vec![r"D:\Users\me\.grok\bin\grok.exe".into()],
        cwd: r"D:\Users\me".into(),
    };

    {
        let mut st = core.lock();
        // Start in `exec zsh` inside Git Bash, then launch `grok` manually.
        core.apply_foreground_update_for_platform(&mut st, id, Some(zsh.clone()), true);
        core.apply_foreground_update_for_platform(&mut st, id, Some(grok), true);
        {
            let t = st.pty_reg.terminals.get_mut(&id).unwrap();
            t.reported = true;
            t.status = Some(crate::status::Status {
                state: "working".into(),
                kind: None,
                progress: None,
                app: "grok".into(),
                title: String::new(),
                msg: String::new(),
            });
            t.working_since = Some(1000);
            t.work_ms = Some(4000);
            t.total_work_ms = 9000;
            t.turn = 2;
        }
        // Exiting `grok` back to the interactive `zsh.exe` child (PID != root bash PID) must clear status & timing.
        core.apply_foreground_update_for_platform(&mut st, id, Some(zsh), true);
        let t = &st.pty_reg.terminals[&id];
        assert_eq!(t.status, None);
        assert!(!t.reported);
        assert_eq!(t.working_since, None);
        assert_eq!(t.work_ms, None);
        assert_eq!(t.total_work_ms, 0);
        assert_eq!(t.turn, 0);
    }

    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn apply_foreground_preserves_cwd_and_extracts_codex_resume_sid_when_fg_cwd_is_empty() {
    let root =
        crate::test_tmp().join(format!("h2-fg-codex-nodump-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core =
        crate::runtime::Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let mut st = core.lock();
    let id = st
        .pty_reg
        .create(
            crate::terminals::NewTerminal {
                argv: vec!["/usr/bin/zsh".into()],
                cwd: "/repo/herdr2".into(),
                cols: 120,
                rows: 40,
                ..Default::default()
            },
            100,
        )
        .unwrap();
    if let Some(t) = st.pty_reg.terminals.get_mut(&id) {
        t.pid = Some(7324);
    }

    // Simulate Linux `PR_SET_DUMPABLE=0` Codex process where cwd fell back to empty.
    core.apply_foreground_update(
        &mut st,
        id,
        Some(Foreground {
            pid: 7634,
            name: "codex".into(),
            argv: vec![
                "codex".into(),
                "resume".into(),
                "--dangerously-bypass-approvals-and-sandbox".into(),
                "01a26f14-9798-7ac3-8ed4-50bce0a2c4b3".into(),
            ],
            cwd: String::new(),
        }),
    );

    let t = st.pty_reg.terminals.get(&id).unwrap();
    assert_eq!(t.foreground.as_ref().map(|f| f.cwd.as_str()), Some("/repo/herdr2"));
    let saved = t.saved_cli.as_ref().expect("saved_cli should be populated");
    assert_eq!(saved.kind, "codex");
    assert_eq!(saved.session_id.as_deref(), Some("01a26f14-9798-7ac3-8ed4-50bce0a2c4b3"));
    drop(st);
    let _ = std::fs::remove_dir_all(root);
}
