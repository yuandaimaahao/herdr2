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

    let sessions = vec![
        SessionEntry {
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
            is_trashed: false,
            trashed_at: None,
        },
        SessionEntry {
            address: "a2".into(),
            name: Some("old-refactor".into()),
            is_pty: false,
            cwd: "/home/dev/auth".into(),
            status: "idle".into(),
            status_detail: None,
            preset_or_prog: "codex".into(),
            completed_turns: 1,
            completed_tasks: vec!["重构登录模块".into()],
            summary: None,
            is_live: true,
            is_trashed: true,
            trashed_at: Some(1_700_000_000_000),
        },
        SessionEntry {
            address: "t3".into(),
            name: None,
            is_pty: true,
            cwd: "/home/dev/web".into(),
            status: "finished".into(),
            status_detail: Some("exited".into()),
            preset_or_prog: "claude".into(),
            completed_turns: 0,
            completed_tasks: vec![],
            summary: Some("修复样式错位".into()),
            is_live: false,
            is_trashed: true,
            trashed_at: Some(1_699_999_000_000),
        },
    ];
    let md = render_agents_markdown(&sessions, Some("a1"), false);
    assert!(md.contains("共 1 个 · 回收站 2 个"), "header should show online and recycle bin counts:\n{md}");
    assert!(md.contains("`a1` (backend)"));
    assert!(md.contains("✅ 当前对话"));
    assert!(md.contains("🔄 执行中（running cargo test）"));
    assert!(md.contains("共 2 轮 · 「初始化项目骨架」、「修复登录鉴权超时」"));
    assert!(md.contains("/home/dev/herdr2"));
    assert!(md.contains("## 🗑️ 回收站（共 2 个）"), "must render recycle bin section:\n{md}");
    assert!(md.contains("### #2 🗑️ `a2` (old-refactor) · ACP/`codex`"));
    assert!(md.contains("🗑️ 回收站（会话存活 · 可恢复）"));
    assert!(md.contains("### #3 🗑️ `t3` · CLI/`claude`"));
    assert!(md.contains("🗑️ 回收站（已退出 · exited）"));
}

#[tokio::test]
async fn collect_sessions_includes_live_exited_and_app_shared_trashed_agents_and_restores_on_use() {
    use crate::agents::NewAgent;
    use crate::api::CoreInfo;
    use crate::im::config::{ImAccountConfig, ImPaths, ImPlatformKind};
    use crate::im::platform::{BoxFuture, PlatformCapabilities};
    use crate::paths::Paths;
    use crate::runtime::Exit;

    struct DummyHost {
        paths: ImPaths,
        cfg: ImAccountConfig,
        gw: Arc<dyn PlatformGateway>,
        active: Mutex<Option<String>>,
    }
    impl BridgeHost for DummyHost {
        fn account_config(&self, id: &str) -> Option<ImAccountConfig> {
            (id == self.cfg.id).then(|| self.cfg.clone())
        }
        fn authorize_sender(&self, _: &str, _: &str) {}
        fn set_active_target(&self, _: &str, _: &str, target: Option<String>, _: bool) {
            *self.active.lock().unwrap() = target;
        }
        fn active_target(&self, _: &str, _: &str) -> Option<String> {
            self.active.lock().unwrap().clone()
        }
        fn is_peer_target_pinned(&self, _: &str, _: &str) -> bool {
            true
        }
        fn last_peer_id(&self, _: &str) -> Option<String> {
            None
        }
        fn remember_peer(&self, _: &str, _: &str) {}
        fn workspaces(&self) -> Vec<String> {
            vec![]
        }
        fn add_workspace(&self, _: String) -> Result<Vec<String>, String> {
            Ok(vec![])
        }
        fn update_account_defaults(&self, _: &str, _: Option<Option<String>>, _: Option<Option<String>>) {}
        fn gateway(&self, id: &str) -> Option<Arc<dyn PlatformGateway>> {
            (id == self.cfg.id).then(|| Arc::clone(&self.gw))
        }
        fn always_notify_account_ids(&self) -> Vec<String> {
            vec![]
        }
        fn peers_bound_to_target(&self, _: &str) -> Vec<(String, String)> {
            vec![]
        }
        fn paths(&self) -> &ImPaths {
            &self.paths
        }
    }

    struct CaptureGateway {
        texts: Mutex<Vec<String>>,
        lists: Mutex<Vec<(Vec<AgentListItem>, String)>>,
    }
    impl PlatformGateway for CaptureGateway {
        fn kind(&self) -> ImPlatformKind {
            ImPlatformKind::Feishu
        }
        fn capabilities(&self) -> PlatformCapabilities {
            PlatformCapabilities {
                supports_group: true,
                supports_media: true,
                supports_typing: false,
                supports_streaming: true,
                supports_buttons: true,
                supports_qr_login: true,
                max_message_chars: 4000,
            }
        }
        fn send_text<'a>(
            &'a self,
            _: &'a str,
            text: &'a str,
            _: SendOpts,
        ) -> BoxFuture<'a, Result<Option<String>, String>> {
            self.texts.lock().unwrap().push(text.to_string());
            Box::pin(async { Ok(Some("m1".into())) })
        }
        fn send_typing<'a>(&'a self, _: &'a str, _: bool) -> BoxFuture<'a, ()> {
            Box::pin(async {})
        }
        fn send_media<'a>(&'a self, _: &'a str, _: &'a Path, _: Option<&'a str>) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn send_agent_list<'a>(
            &'a self,
            _: &'a str,
            items: &'a [AgentListItem],
            fallback_markdown: &'a str,
            _: SendOpts,
        ) -> BoxFuture<'a, Result<(), String>> {
            self.lists.lock().unwrap().push((items.to_vec(), fallback_markdown.to_string()));
            Box::pin(async { Ok(()) })
        }
        fn stop(&self) {}
    }

    let root = crate::test_tmp().join(format!("h2-im-trash-{}", crate::platform::random_hex()));
    let cfg_dir = root.join("config").join("herdr2");
    let app_dir = root.join("config").join("herdr2-app");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::create_dir_all(&app_dir).unwrap();
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: cfg_dir.join("config.toml"),
    };
    paths.create_dirs().unwrap();

    // Persist `agents.trash` in sibling `herdr2-app/shared.json`:
    // - `a1` is restored/live without `herdr.trashed` -> must NOT be treated as trashed
    // - `a4` is finished in Core without `herdr.trashed` label (legacy ended_acp trash) -> must appear as trashed
    // - `wsl/a9` is offline/pruned from Core -> must appear from shared.json fallback
    std::fs::write(
        app_dir.join("shared.json"),
        serde_json::to_vec(&json!({
            "agents.trash": [
                { "address": "a1", "acp": true, "agent": "claude", "cwd": "/work/live", "live": true, "trashed_at": 100 },
                { "address": "a4", "acp": true, "agent": "agy", "custom_name": "legacy-ended", "micro_summary": "已完成归档", "cwd": "/work/ended", "live": false, "trashed_at": 300 },
                { "address": "wsl/a9", "acp": true, "agent": "codex", "custom_name": "pruned-remote", "cwd": "/work/remote", "live": false, "trashed_at": 200 }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let im_paths = ImPaths::from_paths(&paths);
    let core = Core::start(paths, CoreInfo { id: "c1".into(), name: "box".into() }).unwrap();
    {
        let mut st = core.lock();
        // a1: active left-sidebar agent
        let id1 = st
            .reg
            .create(
                NewAgent {
                    name: Some("main-dev".into()),
                    argv: vec!["claude".into()],
                    agent: Some("claude".into()),
                    cwd: "/work/live".into(),
                    keep: true,
                    ..Default::default()
                },
                10,
            )
            .unwrap();
        // a2: live parked Recycle Bin agent
        let id2 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["codex".into()],
                    agent: Some("codex".into()),
                    cwd: "/work/trashed-live".into(),
                    labels: BTreeMap::from([
                        ("herdr.trashed".into(), "500".into()),
                        ("herdr.parked".into(), "1".into()),
                        ("herdr.trash_space".into(), "sp-backend".into()),
                        ("herdr.trash_name".into(), "auth-fix".into()),
                    ]),
                    ..Default::default()
                },
                20,
            )
            .unwrap();
        st.reg.agents.get_mut(&id2).unwrap().reason = Some("parked".into());

        // a3: finished Recycle Bin agent (labeled on Core)
        let id3 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["claude".into()],
                    agent: Some("claude".into()),
                    cwd: "/work/trashed-dead".into(),
                    labels: BTreeMap::from([("herdr.trashed".into(), "400".into())]),
                    ..Default::default()
                },
                30,
            )
            .unwrap();
        core.record_finish(&mut st, id3, Exit { code: Some(0), signal: None }, "exited");

        // a4: finished agent without Core label, present in `herdr2-app/shared.json` `agents.trash`
        let id4 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["agy".into()],
                    agent: Some("agy".into()),
                    cwd: "/work/ended".into(),
                    ..Default::default()
                },
                40,
            )
            .unwrap();
        core.record_finish(&mut st, id4, Exit { code: Some(0), signal: None }, "exited");

        // a5: normal non-trashed finished agent -> must NOT appear in `/agents` without `all`
        let id5 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["claude".into()],
                    agent: Some("claude".into()),
                    cwd: "/work/normal-finished".into(),
                    ..Default::default()
                },
                50,
            )
            .unwrap();
        core.record_finish(&mut st, id5, Exit { code: Some(0), signal: None }, "exited");
        assert_eq!((id1, id2, id3, id4, id5), (1, 2, 3, 4, 5));
        core.save(&st);
    }

    let gw = Arc::new(CaptureGateway { texts: Mutex::new(vec![]), lists: Mutex::new(vec![]) });
    let mut cfg = ImAccountConfig::new("feishu".into(), ImPlatformKind::Feishu, Some("Bot".into()));
    cfg.allow_from = vec!["ou_user".into()];
    let host = Arc::new(DummyHost {
        paths: im_paths,
        cfg: cfg.clone(),
        gw: gw.clone(),
        active: Mutex::new(Some("a1".into())),
    });
    let bridge = ConversationBridge::new(core.clone(), host.clone());

    // 1. Send `/agents` on Feishu -> shows `a1` in active list + `a2`, `a3`, `a4`, `wsl/a9` in Recycle Bin, excluding `a5`.
    bridge
        .handle_message(InboundMessage {
            account_id: "feishu".into(),
            peer_id: "oc_chat".into(),
            sender_id: "ou_user".into(),
            sender_name: None,
            is_group: false,
            message_id: "om_1".into(),
            thread_id: None,
            text: "/agents".into(),
            attachments: vec![],
        })
        .await;

    {
        let lists = gw.lists.lock().unwrap();
        assert_eq!(lists.len(), 1);
        let (items, md) = &lists[0];
        let addrs: Vec<&str> = items.iter().map(|i| i.address.as_str()).collect();
        assert_eq!(addrs, vec!["a1", "a2", "a3", "a4", "wsl/a9"]);
        assert!(!items[0].is_trashed && items[0].is_live);
        assert!(items[1].is_trashed && items[1].is_live);
        assert_eq!(items[1].name.as_deref(), Some("auth-fix"));
        assert!(items[2].is_trashed && !items[2].is_live);
        assert!(items[3].is_trashed && !items[3].is_live);
        assert_eq!(items[3].name.as_deref(), Some("legacy-ended"));
        assert!(items[4].is_trashed && !items[4].is_live);
        assert!(md.contains("## 🗑️ 回收站（共 4 个）"), "markdown:\n{md}");
        assert!(!md.contains("`a5`"), "non-trashed finished agent must stay hidden without `all`:\n{md}");
    }

    // 2. `/use a3` on exited Recycle Bin agent warns cleanly instead of hanging.
    bridge
        .handle_message(InboundMessage {
            account_id: "feishu".into(),
            peer_id: "oc_chat".into(),
            sender_id: "ou_user".into(),
            sender_name: None,
            is_group: false,
            message_id: "om_2".into(),
            thread_id: None,
            text: "/use a3".into(),
            attachments: vec![],
        })
        .await;
    {
        let texts = gw.texts.lock().unwrap();
        assert!(texts.last().is_some_and(|t| t.contains("位于回收站且进程已退出")), "{texts:?}");
        assert_eq!(host.active_target("feishu", "oc_chat").as_deref(), Some("a1"));
    }

    // 3. `/use a2` on live parked Recycle Bin agent automatically restores it (`herdr.trashed` cleared, `keep` = true) and binds!
    bridge
        .handle_message(InboundMessage {
            account_id: "feishu".into(),
            peer_id: "oc_chat".into(),
            sender_id: "ou_user".into(),
            sender_name: None,
            is_group: false,
            message_id: "om_3".into(),
            thread_id: None,
            text: "/use a2".into(),
            attachments: vec![],
        })
        .await;
    {
        let st = core.lock();
        let a2 = &st.reg.agents[&2];
        assert!(!a2.labels.contains_key("herdr.trashed"), "a2 trash label must be cleared: {:?}", a2.labels);
        assert_eq!(a2.labels.get("herdr.space").map(String::as_str), Some("sp-backend"));
        assert!(a2.keep, "restored agent must re-enable keep");
    }
    assert_eq!(host.active_target("feishu", "oc_chat").as_deref(), Some("a2"));

    drop(bridge);
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}
