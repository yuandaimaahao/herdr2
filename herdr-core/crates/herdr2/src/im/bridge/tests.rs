    use super::*;

    #[test]
    fn parse_target_kind_handles_local_and_remote_addresses() {
        assert_eq!(parse_target_kind("a12"), Some((None, TargetKey::Agent(12))));
        assert_eq!(parse_target_kind("t3"), Some((None, TargetKey::Terminal(3))));
        assert_eq!(parse_target_kind("ubuntu-wsl/a7"), Some((Some("ubuntu-wsl"), TargetKey::Agent(7))));
        assert_eq!(parse_target_kind("devbox/t2"), Some((Some("devbox"), TargetKey::Terminal(2))));
        assert_eq!(parse_target_kind("invalid"), None);
        assert_eq!(parse_target_kind("/a1"), None);
    }

    #[test]
    fn address_matches_machine_filters_local_vs_remote_cleanly() {
        assert!(address_matches_machine("a1", None));
        assert!(address_matches_machine("a1", Some("")));
        assert!(address_matches_machine("a1", Some("local")));
        assert!(!address_matches_machine("ubuntu-wsl/a1", None));
        assert!(address_matches_machine("ubuntu-wsl/a1", Some("ubuntu-wsl")));
        assert!(!address_matches_machine("a1", Some("ubuntu-wsl")));
        assert!(!address_matches_machine("other-box/a1", Some("ubuntu-wsl")));
    }

    #[test]
    fn append_im_cli_model_effort_supports_claude_codex_and_agy() {
        let mut claude = vec!["claude".to_string()];
        append_im_cli_model_effort(&mut claude, Some("claude-opus-4-6"), Some("high"));
        assert_eq!(claude, vec!["claude", "--model", "claude-opus-4-6", "--effort", "high"]);

        let mut codex = vec!["codex".to_string()];
        append_im_cli_model_effort(&mut codex, Some("gpt-5.4"), Some("xhigh"));
        assert_eq!(codex, vec!["codex", "--model", "gpt-5.4", "-c", "model_reasoning_effort=xhigh"]);

        let mut agy_embedded = vec!["agy".to_string()];
        append_im_cli_model_effort(&mut agy_embedded, Some("gemini-4-carbon-high"), Some("medium"));
        assert_eq!(agy_embedded, vec!["agy", "--model", "gemini-4-carbon-high"]);

        let mut claude_embedded = vec!["claude".to_string()];
        append_im_cli_model_effort(&mut claude_embedded, Some("claude-opus-5-5[effort=medium]"), Some("high"));
        assert_eq!(claude_embedded, vec!["claude", "--model", "claude-opus-5-5[effort=medium]"]);
    }

    #[test]
    fn session_matches_preset_handles_aliases_and_binary_paths() {
        assert!(session_matches_preset("claude", None));
        assert!(session_matches_preset("claude", Some("")));
        assert!(session_matches_preset("claude", Some("claude")));
        assert!(session_matches_preset("/usr/local/bin/claude-agent-acp", Some("claude")));
        assert!(session_matches_preset("codex-acp", Some("codex")));
        assert!(session_matches_preset("antigravity", Some("agy")));
        assert!(session_matches_preset("agy.real", Some("antigravity")));
        assert!(session_matches_preset("cursor-agent", Some("cursor")));
        assert!(session_matches_preset("grok-build", Some("grok")));
        assert!(session_matches_preset("/opt/bin/dsh-tui", Some("dsh")));

        assert!(!session_matches_preset("claude", Some("codex")));
        assert!(!session_matches_preset("agy", Some("claude")));
        assert!(!session_matches_preset("zsh", Some("claude")));
    }

    #[test]
    fn extract_transcript_delta_and_latest_assistant_work() {
        let before = vec![
            Entry::User { turn: 1, from: None, text: "first".into(), attachments: vec![], ts_ms: 1 },
            Entry::Assistant { turn: 1, text: "old reply".into(), attachments: vec![], ts_ms: 2 },
        ];
        let cursor = TranscriptCursor::from_entries(&before);
        let entries = vec![
            Entry::User { turn: 1, from: None, text: "first".into(), attachments: vec![], ts_ms: 1 },
            Entry::Assistant { turn: 1, text: "old reply".into(), attachments: vec![], ts_ms: 2 },
            Entry::User { turn: 2, from: None, text: "second".into(), attachments: vec![], ts_ms: 3 },
            Entry::ToolCall {
                turn: 2,
                id: "tc1".into(),
                title: "cargo test".into(),
                tool_kind: None,
                status: "running".into(),
                detail: None,
                attachments: vec![],
                ts_ms: 4,
            },
            Entry::Assistant { turn: 2, text: "## Done\nAll tests pass.".into(), attachments: vec![], ts_ms: 5 },
        ];
        let delta = extract_transcript_delta(&entries, &cursor);
        assert_eq!(delta.assistant_text, "## Done\nAll tests pass.");
        assert_eq!(delta.last_activity.as_deref(), Some("⚙️ 正在处理：cargo test"));
        assert_eq!(extract_latest_assistant_from_entries(&entries).as_deref(), Some("## Done\nAll tests pass."));
    }

    #[test]
    fn transcript_cursor_survives_cap_truncation_optimistic_prompts_and_tool_mutation() {
        // Baseline includes an optimistic User entry with a mismatched higher Terminal.turn (9)
        // and an in-progress ToolCall whose status will mutate to "completed".
        let before = vec![
            Entry::User { turn: 1, from: None, text: "turn 1".into(), attachments: vec![], ts_ms: 10 },
            Entry::Assistant { turn: 1, text: "reply 1".into(), attachments: vec![], ts_ms: 20 },
            Entry::ToolCall {
                turn: 1,
                id: "t1".into(),
                title: "read file".into(),
                tool_kind: None,
                status: "in_progress".into(),
                detail: None,
                attachments: vec![],
                ts_ms: 25,
            },
            Entry::User { turn: 9, from: None, text: "optimistic prompt".into(), attachments: vec![], ts_ms: 30 },
        ];
        let cursor = TranscriptCursor::from_entries(&before);

        // Simulate cap_entries dropping the earliest entries AND optimistic User being replaced by
        // disk User turn 2 AND ToolCall mutating in-place to "completed".
        let after = vec![
            Entry::ToolCall {
                turn: 1,
                id: "t1".into(),
                title: "read file".into(),
                tool_kind: None,
                status: "completed".into(),
                detail: Some("ok".into()),
                attachments: vec![],
                ts_ms: 25,
            },
            Entry::User { turn: 2, from: None, text: "optimistic prompt".into(), attachments: vec![], ts_ms: 31 },
            Entry::Assistant { turn: 2, text: "final answer after cap".into(), attachments: vec![], ts_ms: 40 },
        ];
        let delta = extract_transcript_delta(&after, &cursor);
        assert_eq!(delta.assistant_text, "final answer after cap");
        assert!(delta.has_deliverable());

        // Plan-only and Error-only deltas are also deliverable.
        let plan_only = vec![
            after[0].clone(),
            after[1].clone(),
            after[2].clone(),
            Entry::Plan { turn: 3, items: vec!["Step 1".into(), "Step 2".into()], ts_ms: 50 },
        ];
        let after_cursor = TranscriptCursor::from_entries(&after);
        let plan_delta = extract_transcript_delta(&plan_only, &after_cursor);
        assert!(plan_delta.assistant_text.is_empty());
        assert!(plan_delta.plan_text.as_deref().is_some_and(|p| p.contains("- Step 1")));
        assert!(plan_delta.has_deliverable());

        let err_only = vec![
            after[0].clone(),
            after[1].clone(),
            after[2].clone(),
            Entry::Error { turn: 3, message: "rate limited".into(), ts_ms: 60 },
        ];
        let err_delta = extract_transcript_delta(&err_only, &after_cursor);
        assert_eq!(err_delta.error_message.as_deref(), Some("rate limited"));
        assert!(err_delta.has_deliverable());
    }

    #[test]
    fn pty_watch_should_settle_avoids_premature_exit_and_90s_cutoff() {
        // 1. Actively working past 90s must NEVER settle.
        let long_working = PtyWatchProgress {
            reported: true,
            state_str: "working".into(),
            cur_turn: 1,
            before_turn: 1,
            saw_working: true,
            has_transcript_output: false,
            screen_changed: true,
            elapsed: Duration::from_secs(300),
            since_last_change: Duration::from_secs(30),
            since_non_working: None,
        };
        assert!(!pty_watch_should_settle(&long_working));

        // 2. Slow TTFT (reported CLI still idle at 3s after send) must NOT settle at 2s.
        let slow_ttft = PtyWatchProgress {
            reported: true,
            state_str: "idle".into(),
            cur_turn: 1,
            before_turn: 1,
            saw_working: false,
            has_transcript_output: false,
            screen_changed: false,
            elapsed: Duration::from_secs(3),
            since_last_change: Duration::from_secs(3),
            since_non_working: Some(Duration::from_secs(3)),
        };
        assert!(!pty_watch_should_settle(&slow_ttft));

        // 3. Turn incremented and settled for 1.6s -> settles cleanly.
        let turn_done = PtyWatchProgress {
            reported: true,
            state_str: "done".into(),
            cur_turn: 2,
            before_turn: 1,
            saw_working: true,
            has_transcript_output: true,
            screen_changed: true,
            elapsed: Duration::from_secs(12),
            since_last_change: Duration::from_millis(1600),
            since_non_working: Some(Duration::from_millis(1300)),
        };
        assert!(pty_watch_should_settle(&turn_done));

        // 4. Blocked state settles promptly once screen is quiet for 1.2s.
        let blocked = PtyWatchProgress {
            reported: true,
            state_str: "blocked".into(),
            cur_turn: 1,
            before_turn: 1,
            saw_working: true,
            has_transcript_output: false,
            screen_changed: true,
            elapsed: Duration::from_secs(5),
            since_last_change: Duration::from_millis(1300),
            since_non_working: Some(Duration::from_millis(1300)),
        };
        assert!(pty_watch_should_settle(&blocked));

        // 5. Unreported CLI waits 4s after screen output (not 2s).
        let plain_still_streaming = PtyWatchProgress {
            reported: false,
            state_str: "idle".into(),
            cur_turn: 0,
            before_turn: 0,
            saw_working: false,
            has_transcript_output: false,
            screen_changed: true,
            elapsed: Duration::from_secs(6),
            since_last_change: Duration::from_secs(2),
            since_non_working: Some(Duration::from_secs(6)),
        };
        assert!(!pty_watch_should_settle(&plain_still_streaming));
        let mut plain_done = plain_still_streaming;
        plain_done.since_last_change = Duration::from_secs(4);
        assert!(pty_watch_should_settle(&plain_done));
    }

    #[test]
    fn parse_new_agent_args_supports_paths_flags_quotes_and_prompts() {
        // 1. Bare leading absolute path + prompt
        let p1 = parse_new_agent_args("/home/dev/myrepo 帮我排查构建失败");
        assert_eq!(p1.path, Some(NewAgentPath::RawPath("/home/dev/myrepo".into())));
        assert_eq!(p1.prompt, "帮我排查构建失败");

        // 2. Quoted path with spaces + #cli + --name
        let p2 = parse_new_agent_args("#cli \"/home/dev/my app\" --name worker1 #codex 检查单测");
        assert_eq!(p2.is_cli, Some(true));
        assert_eq!(p2.preset.as_deref(), Some("codex"));
        assert_eq!(p2.name.as_deref(), Some("worker1"));
        assert_eq!(p2.path, Some(NewAgentPath::RawPath("/home/dev/my app".into())));
        assert_eq!(p2.prompt, "检查单测");

        // 3. Explicit --cwd / path= flag anywhere (even after prompt)
        let p3 = parse_new_agent_args("重构登录模块 --cwd ~/work/auth");
        assert_eq!(p3.path, Some(NewAgentPath::RawPath("~/work/auth".into())));
        assert_eq!(p3.prompt, "重构登录模块");

        // 4. Bare path inside prompt text is NOT stolen as cwd
        let p4 = parse_new_agent_args("帮我查看 /etc/hosts 配置");
        assert_eq!(p4.path, None);
        assert_eq!(p4.prompt, "帮我查看 /etc/hosts 配置");

        // 5. Workspace index @2 + Windows drive path
        let p5 = parse_new_agent_args("@2 运行测试");
        assert_eq!(p5.path, Some(NewAgentPath::WorkspaceIndex(2)));
        assert_eq!(p5.prompt, "运行测试");

        let p6 = parse_new_agent_args(r"C:\Work\proj");
        assert_eq!(p6.path, Some(NewAgentPath::RawPath(r"C:\Work\proj".into())));
        assert_eq!(p6.prompt, "");
    }

    #[test]
    fn render_agents_markdown_shows_id_completed_tasks_and_status() {
        let entries = vec![
            Entry::User { turn: 1, from: None, text: "初始化项目骨架".into(), attachments: vec![], ts_ms: 1 },
            Entry::Assistant { turn: 1, text: "done".into(), attachments: vec![], ts_ms: 2 },
            Entry::User { turn: 2, from: None, text: "修复登录鉴权超时".into(), attachments: vec![], ts_ms: 3 },
            Entry::Assistant { turn: 2, text: "done".into(), attachments: vec![], ts_ms: 4 },
            Entry::User {
                turn: 3, from: None, text: "正在运行全量回归测试".into(), attachments: vec![], ts_ms: 5
            },
        ];
        let tasks = extract_completed_tasks_from_entries(&entries, 2, "working");
        assert_eq!(tasks, vec!["初始化项目骨架", "修复登录鉴权超时"]);

        let sessions = vec![SessionEntry {
            address: "a1".into(),
            name: Some("backend".into()),
            is_pty: false,
            cwd: "/home/dev/herdr2".into(),
            status: "working".into(),
            status_detail: Some("running cargo test".into()),
            preset_or_prog: "claude".into(),
            completed_turns: 2,
            completed_tasks: tasks,
            summary: None,
            is_live: true,
        }];
        let md = render_agents_markdown(&sessions, Some("a1"), false);
        assert!(md.contains("`a1` (backend)"));
        assert!(md.contains("✅ 当前对话"));
        assert!(md.contains("🔄 执行中（running cargo test）"));
        assert!(md.contains("共 2 轮 · 「初始化项目骨架」、「修复登录鉴权超时」"));
        assert!(md.contains("/home/dev/herdr2"));
    }
