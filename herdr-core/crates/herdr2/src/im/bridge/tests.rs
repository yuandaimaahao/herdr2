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
fn render_agents_markdown_shows_type_model_effort_fallbacks_and_filters_removed_and_trashed() {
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
        // 1) All three fields populated (claude + model + effort)
        SessionEntry {
            address: "a1".into(),
            name: Some("backend".into()),
            is_pty: false,
            cwd: "/home/dev/herdr2".into(),
            status: "working".into(),
            status_detail: Some("running cargo test".into()),
            preset_or_prog: "claude".into(),
            agent_type: Some("claude".into()),
            model: Some("claude-opus-4-6".into()),
            effort: Some("high".into()),
            completed_turns: 2,
            completed_tasks: tasks,
            summary: None,
            is_live: true,
            is_trashed: false,
        },
        // 2) Missing / unrecognized type, model, and effort -> must render `-` without error
        SessionEntry {
            address: "t2".into(),
            name: None,
            is_pty: true,
            cwd: "/home/dev/dsh-app".into(),
            status: "idle".into(),
            status_detail: None,
            preset_or_prog: "custom-runner".into(),
            agent_type: None,
            model: None,
            effort: None,
            completed_turns: 0,
            completed_tasks: vec![],
            summary: Some("等待新任务".into()),
            is_live: true,
            is_trashed: false,
        },
        // 3) Recycle bin live agent -> must NOT appear
        SessionEntry {
            address: "a3".into(),
            name: Some("trashed-live".into()),
            is_pty: false,
            cwd: "/home/dev/auth".into(),
            status: "idle".into(),
            status_detail: None,
            preset_or_prog: "codex".into(),
            agent_type: Some("codex".into()),
            model: Some("gpt-5.4".into()),
            effort: Some("xhigh".into()),
            completed_turns: 1,
            completed_tasks: vec!["重构登录模块".into()],
            summary: None,
            is_live: true,
            is_trashed: true,
        },
        // 4) Removed / finished agent -> must NOT appear
        SessionEntry {
            address: "a4".into(),
            name: Some("removed-agent".into()),
            is_pty: false,
            cwd: "/home/dev/web".into(),
            status: "removed".into(),
            status_detail: Some("killed".into()),
            preset_or_prog: "agy".into(),
            agent_type: Some("agy".into()),
            model: Some("gemini-4-carbon-high".into()),
            effort: Some("high".into()),
            completed_turns: 1,
            completed_tasks: vec![],
            summary: None,
            is_live: false,
            is_trashed: false,
        },
    ];

    let md = render_agents_markdown(&sessions, Some("a1"));
    assert!(md.contains("## 🤖 当前在线 Agent（共 2 个）"), "header should count only visible agents:\n{md}");
    assert!(md.contains("### #1 🤖 `a1` (backend) · ACP/`claude` · ✅ 当前对话"), "markdown:\n{md}");
    assert!(md.contains("- **类型**：`claude`"), "markdown:\n{md}");
    assert!(md.contains("- **模型**：`claude-opus-4-6`"), "markdown:\n{md}");
    assert!(md.contains("- **思考强度**：`high`"), "markdown:\n{md}");
    assert!(md.contains("🔄 执行中（running cargo test）"), "markdown:\n{md}");
    assert!(md.contains("共 2 轮 · 「初始化项目骨架」、「修复登录鉴权超时」"), "markdown:\n{md}");
    assert!(md.contains("/home/dev/herdr2"), "markdown:\n{md}");

    assert!(md.contains("### #2 🖥️ `t2` · CLI/`-`"), "missing type header fallback:\n{md}");
    assert!(md.contains("- **类型**：`-`"), "missing type field fallback:\n{md}");
    assert!(md.contains("- **模型**：`-`"), "missing model field fallback:\n{md}");
    assert!(md.contains("- **思考强度**：`-`"), "missing effort field fallback:\n{md}");

    assert!(!md.contains("`a3`") && !md.contains("回收站"), "trashed agent must not appear:\n{md}");
    assert!(!md.contains("`a4`") && !md.contains("removed-agent"), "removed agent must not appear:\n{md}");
}

#[tokio::test]
async fn feishu_agents_resolves_session_and_provider_metadata_handles_missing_fields_and_filters_removed_and_trashed() {
    use crate::acp::proto::AcpConfigOption;
    use crate::agents::NewAgent;
    use crate::api::CoreInfo;
    use crate::im::config::{ImAccountConfig, ImPaths, ImPlatformKind};
    use crate::im::platform::{BoxFuture, PlatformCapabilities};
    use crate::paths::Paths;
    use crate::runtime::Exit;
    use crate::terminals::NewTerminal;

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
                max_message_chars: 8000,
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

    let root = crate::test_tmp().join(format!("h2-im-agents-{}", crate::platform::random_hex()));
    let cfg_dir = root.join("config").join("herdr2");
    let app_dir = root.join("config").join("herdr2-app");
    let dsh_cfg_dir = root.join(".config").join("dsh");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::create_dir_all(&dsh_cfg_dir).unwrap();

    // Provider config file for `dsh` inside the isolated home (`root/.config/dsh/config.toml`)
    std::fs::write(dsh_cfg_dir.join("config.toml"), "model = \"deepseek-reasoner\"\nreasoning_effort = \"high\"\n")
        .unwrap();

    // Persist `agents.trash` in sibling `herdr2-app/shared.json`:
    // - `a1` is restored/live (`keep = true`, no `herdr.trashed`) -> must stay visible
    // - `a6` is trashed in `shared.json` without `keep` -> must be hidden
    // - `wsl/a9` was pruned/removed from Core -> must NOT be resurrected from `shared.json`
    std::fs::write(
        app_dir.join("shared.json"),
        serde_json::to_vec(&json!({
            "agents.trash": [
                { "address": "a1", "acp": true, "agent": "claude", "cwd": "/work/claude", "live": true, "trashed_at": 100 },
                { "address": "a7", "acp": true, "agent": "codex", "cwd": "/work/app-trashed", "live": true, "trashed_at": 300 },
                { "address": "wsl/a9", "acp": true, "agent": "codex", "cwd": "/work/pruned", "live": false, "trashed_at": 200 }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: cfg_dir.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let im_paths = ImPaths::from_paths(&paths);
    let core = Core::start(paths, CoreInfo { id: "c1".into(), name: "box".into() }).unwrap();

    {
        let mut st = core.lock();

        // a1: live `claude` ACP agent with live `config_options` (`model` + `effort`)
        let id1 = st
            .reg
            .create(
                NewAgent {
                    name: Some("api-dev".into()),
                    argv: vec!["claude-agent-acp".into()],
                    agent: Some("claude".into()),
                    cwd: "/work/claude".into(),
                    keep: true,
                    ..Default::default()
                },
                10,
            )
            .unwrap();
        st.reg.agents.get_mut(&id1).unwrap().config_options = vec![
            AcpConfigOption {
                id: "model".into(),
                name: "Model".into(),
                description: None,
                category: Some("model".into()),
                kind: "select".into(),
                current_value: json!("claude-sonnet-4-6"),
                options: vec![],
                source: "config".into(),
            },
            AcpConfigOption {
                id: "effort".into(),
                name: "Effort".into(),
                description: None,
                category: Some("thought_level".into()),
                kind: "select".into(),
                current_value: json!("medium"),
                options: vec![],
                source: "config".into(),
            },
        ];

        // a2: live `agy` (alias `antigravity`) ACP agent with embedded-effort model (`gemini-4-carbon-high`)
        let id2 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["/usr/local/bin/agy.real".into(), "acp".into()],
                    agent: Some("antigravity".into()),
                    model: Some("gemini-4-carbon-high".into()),
                    cwd: "/work/agy".into(),
                    keep: true,
                    ..Default::default()
                },
                20,
            )
            .unwrap();

        // a3: live `dsh` ACP agent without session model/effort -> falls back to provider config (`deepseek-reasoner` + `high`)
        let id3 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["dsh".into(), "--profile".into(), "acp".into()],
                    agent: Some("dsh".into()),
                    cwd: "/work/dsh".into(),
                    keep: true,
                    ..Default::default()
                },
                30,
            )
            .unwrap();

        // a4: live unrecognized custom ACP binary with `"default"` placeholder model and no effort -> all 3 fields fallback to `-`
        let id4 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["/opt/custom/mystery-runner".into()],
                    agent: None,
                    model: Some("default".into()),
                    cwd: "/work/mystery".into(),
                    keep: true,
                    ..Default::default()
                },
                40,
            )
            .unwrap();

        // a4b (id 10): recognized `claude` ACP agent with NO session model/effort and NO `.claude/settings.json` -> type `claude`, model `-`, effort `-`
        let id10 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["claude-agent-acp".into()],
                    agent: Some("claude".into()),
                    cwd: "/work/claude-bare".into(),
                    keep: true,
                    ..Default::default()
                },
                35,
            )
            .unwrap();

        // a5: live Recycle Bin agent (`herdr.trashed` label) -> must NOT appear
        let id5 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["codex-acp".into()],
                    agent: Some("codex".into()),
                    cwd: "/work/trashed-live".into(),
                    labels: BTreeMap::from([
                        ("herdr.trashed".into(), "500".into()),
                        ("herdr.parked".into(), "1".into()),
                    ]),
                    ..Default::default()
                },
                50,
            )
            .unwrap();

        // a6: live agent trashed via `shared.json` (`keep = false`, unmounted) -> must NOT appear
        let id6 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["codex-acp".into()],
                    agent: Some("codex".into()),
                    cwd: "/work/app-trashed".into(),
                    keep: false,
                    ..Default::default()
                },
                60,
            )
            .unwrap();

        // a7: finished/killed agent -> must NOT appear
        let id7 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["claude-agent-acp".into()],
                    agent: Some("claude".into()),
                    cwd: "/work/killed".into(),
                    ..Default::default()
                },
                70,
            )
            .unwrap();
        core.record_finish(&mut st, id7, Exit { code: None, signal: Some(9) }, "killed");

        // a8: permanently removed agent (`Core::remove` / `agent.rm`) -> must NOT appear
        let id8 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["agy".into(), "acp".into()],
                    agent: Some("agy".into()),
                    cwd: "/work/removed".into(),
                    ..Default::default()
                },
                80,
            )
            .unwrap();
        core.record_finish(&mut st, id8, Exit { code: Some(0), signal: None }, "exited");
        core.remove(&mut st, id8);

        // a9: in-flight `killing` agent (`st.killing`) -> must NOT appear
        let id9 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["codex-acp".into()],
                    agent: Some("codex".into()),
                    cwd: "/work/killing".into(),
                    ..Default::default()
                },
                90,
            )
            .unwrap();
        st.killing.insert(id9);

        // t1: live `codex` CLI terminal with `--model` and `-c model_reasoning_effort=xhigh`
        let tid1 = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec![
                        "codex".into(),
                        "--model".into(),
                        "gpt-5.4".into(),
                        "-c".into(),
                        "model_reasoning_effort=xhigh".into(),
                    ],
                    cwd: "/work/codex-cli".into(),
                    cols: 120,
                    rows: 40,
                    keep: true,
                    ..Default::default()
                },
                100,
            )
            .unwrap();

        // t2: plain interactive shell (`/bin/zsh -l`, no CLI agent) -> must NOT appear as an agent
        let tid2 = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec!["/bin/zsh".into(), "-l".into()],
                    cwd: "/work/shell".into(),
                    cols: 120,
                    rows: 40,
                    keep: true,
                    ..Default::default()
                },
                110,
            )
            .unwrap();

        // Remote mirrors: one active `codex`, one trashed, one removed
        let mut remote_map = BTreeMap::new();
        remote_map.insert(
            "devbox/a1".into(),
            json!({
                "address": "devbox/a1",
                "state": "live",
                "agent": "codex-acp",
                "cwd": "/remote/codex",
                "config_options": [
                    { "id": "model", "name": "Model", "kind": "select", "current_value": "o3" },
                    { "id": "reasoning_effort", "name": "Reasoning", "kind": "select", "current_value": "low" }
                ]
            }),
        );
        remote_map.insert(
            "devbox/a2".into(),
            json!({
                "address": "devbox/a2",
                "state": "live",
                "agent": "claude",
                "cwd": "/remote/trashed",
                "labels": { "herdr.trashed": "999" }
            }),
        );
        remote_map.insert(
            "devbox/a3".into(),
            json!({
                "address": "devbox/a3",
                "state": "live",
                "removed": true,
                "agent": "agy",
                "cwd": "/remote/removed"
            }),
        );
        st.mirrors.insert("m_devbox".into(), remote_map);

        assert_eq!((id1, id2, id3, id4, id10, id5, id6, id7, id8, id9), (1, 2, 3, 4, 5, 6, 7, 8, 9, 10));
        assert_eq!((tid1, tid2), (1, 2));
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

    for cmd in ["/agents", "/agents all"] {
        bridge
            .handle_message(InboundMessage {
                account_id: "feishu".into(),
                peer_id: "oc_chat".into(),
                sender_id: "ou_user".into(),
                sender_name: None,
                is_group: false,
                message_id: format!("om_{cmd}"),
                thread_id: None,
                text: cmd.into(),
                attachments: vec![],
            })
            .await;
    }

    {
        let lists = gw.lists.lock().unwrap();
        assert_eq!(lists.len(), 2);
        for (items, md) in lists.iter() {
            let addrs: Vec<&str> = items.iter().map(|i| i.address.as_str()).collect();
            // Sorted by created_ms desc for local ACP (`a4`, `a5`(id10), `a3`, `a2`, `a1`), then local PTY (`t1`), then remote (`devbox/a1`).
            assert_eq!(addrs, vec!["a4", "a5", "a3", "a2", "a1", "t1", "devbox/a1"]);

            let by_addr: HashMap<&str, &AgentListItem> = items.iter().map(|i| (i.address.as_str(), i)).collect();

            // Populated from live ACP config_options
            assert_eq!(by_addr["a1"].agent_type.as_deref(), Some("claude"));
            assert_eq!(by_addr["a1"].model.as_deref(), Some("claude-sonnet-4-6"));
            assert_eq!(by_addr["a1"].effort.as_deref(), Some("medium"));

            // Populated from provider alias + embedded-effort model
            assert_eq!(by_addr["a2"].agent_type.as_deref(), Some("agy"));
            assert_eq!(by_addr["a2"].model.as_deref(), Some("gemini-4-carbon-high"));
            assert_eq!(by_addr["a2"].effort.as_deref(), Some("high"));

            // Populated from provider config file (`.config/dsh/config.toml`)
            assert_eq!(by_addr["a3"].agent_type.as_deref(), Some("dsh"));
            assert_eq!(by_addr["a3"].model.as_deref(), Some("deepseek-reasoner"));
            assert_eq!(by_addr["a3"].effort.as_deref(), Some("high"));

            // Missing / unrecognized fallback
            assert_eq!(by_addr["a4"].agent_type, None);
            assert_eq!(by_addr["a4"].model, None);
            assert_eq!(by_addr["a4"].effort, None);

            // Recognized provider (`claude`) with missing model & missing effort -> never hardcoded!
            assert_eq!(by_addr["a5"].agent_type.as_deref(), Some("claude"));
            assert_eq!(by_addr["a5"].model, None);
            assert_eq!(by_addr["a5"].effort, None);

            // Populated from CLI PTY flags
            assert_eq!(by_addr["t1"].agent_type.as_deref(), Some("codex"));
            assert_eq!(by_addr["t1"].model.as_deref(), Some("gpt-5.4"));
            assert_eq!(by_addr["t1"].effort.as_deref(), Some("xhigh"));

            // Populated from remote mirror config_options
            assert_eq!(by_addr["devbox/a1"].agent_type.as_deref(), Some("codex"));
            assert_eq!(by_addr["devbox/a1"].model.as_deref(), Some("o3"));
            assert_eq!(by_addr["devbox/a1"].effort.as_deref(), Some("low"));

            // Verify Markdown contains the 3 fields (both populated & `-` fallbacks) and excludes all trashed/removed/shell items
            assert!(
                md.contains("- **类型**：`claude`\n- **模型**：`claude-sonnet-4-6`\n- **思考强度**：`medium`"),
                "{md}"
            );
            assert!(
                md.contains("- **类型**：`agy`\n- **模型**：`gemini-4-carbon-high`\n- **思考强度**：`high`"),
                "{md}"
            );
            assert!(md.contains("- **类型**：`dsh`\n- **模型**：`deepseek-reasoner`\n- **思考强度**：`high`"), "{md}");
            assert!(md.contains("- **类型**：`-`\n- **模型**：`-`\n- **思考强度**：`-`"), "{md}");
            assert!(md.contains("- **类型**：`claude`\n- **模型**：`-`\n- **思考强度**：`-`"), "{md}");
            assert!(md.contains("- **类型**：`codex`\n- **模型**：`gpt-5.4`\n- **思考强度**：`xhigh`"), "{md}");
            assert!(md.contains("- **类型**：`codex`\n- **模型**：`o3`\n- **思考强度**：`low`"), "{md}");

            for hidden in
                ["`a6`", "`a7`", "`a8`", "`a9`", "`a10`", "`t2`", "wsl/a9", "devbox/a2", "devbox/a3", "回收站"]
            {
                assert!(!md.contains(hidden), "hidden/removed/trashed item {hidden} leaked into markdown:\n{md}");
            }
        }
    }

    // Attempting `/use a6` on a Recycle Bin agent must reject cleanly instead of binding/restoring.
    bridge
        .handle_message(InboundMessage {
            account_id: "feishu".into(),
            peer_id: "oc_chat".into(),
            sender_id: "ou_user".into(),
            sender_name: None,
            is_group: false,
            message_id: "om_use_trashed".into(),
            thread_id: None,
            text: "/use a6".into(),
            attachments: vec![],
        })
        .await;
    {
        let texts = gw.texts.lock().unwrap();
        assert!(texts.last().is_some_and(|t| t.contains("未找到在线 Agent")), "{texts:?}");
        assert_eq!(host.active_target("feishu", "oc_chat").as_deref(), Some("a1"));
    }

    drop(bridge);
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn session_meta_extracts_transcript_overrides_provider_configs_and_tolerates_malformed_inputs() {
    use crate::agents::NewAgent;
    use crate::api::CoreInfo;
    use crate::paths::Paths;
    use crate::terminals::{NewTerminal, SavedCliResume};

    // 1. CLI argv & embedded effort helpers
    assert_eq!(
        extract_cli_model_and_effort(&["claude".into(), "--model=claude-opus-4-6".into(), "--effort=high".into()]),
        (Some("claude-opus-4-6".into()), Some("high".into()))
    );
    assert_eq!(
        extract_cli_model_and_effort(&[
            "codex".into(),
            "-m".into(),
            "gpt-5.4".into(),
            "-c".into(),
            "model_reasoning_effort=\"extra-high\"".into()
        ]),
        (Some("gpt-5.4".into()), Some("xhigh".into()))
    );
    assert_eq!(extract_cli_model_and_effort(&["dsh".into(), "--model".into(), "default".into()]), (None, None));
    assert_eq!(extract_embedded_effort_from_model_str("gemini-4-hydrogen-xhigh"), Some("xhigh".into()));
    assert_eq!(
        extract_embedded_effort_from_model_str("claude-opus-5-5[context=300k,effort=medium]"),
        Some("medium".into())
    );
    assert_eq!(extract_embedded_effort_from_model_str("deepseek-chat"), None);

    // 2. Provider config files (`claude`, `codex`, `agy`) + malformed config resilience + PTY bound transcript
    let root = crate::test_tmp().join(format!("h2-im-meta-{}", crate::platform::random_hex()));
    let cfg_dir = root.join("config").join("herdr2");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::create_dir_all(root.join(".claude")).unwrap();
    std::fs::create_dir_all(root.join(".codex")).unwrap();
    std::fs::create_dir_all(root.join(".gemini/antigravity-cli")).unwrap();
    std::fs::create_dir_all(root.join(".qwen")).unwrap();

    std::fs::write(root.join(".claude/settings.json"), r#"{"model":"claude-opus-4-7","effortLevel":"high"}"#).unwrap();
    std::fs::write(root.join(".codex/config.toml"), "model = \"gpt-5.4-pro\"\nmodel_reasoning_effort = \"medium\"\n")
        .unwrap();
    std::fs::write(root.join(".gemini/antigravity-cli/settings.json"), r#"{"model":"Gemini 4 Carbon (Low)"}"#).unwrap();
    // Corrupt JSON must never cause an error or panic -> falls back to `None` (`-`).
    std::fs::write(root.join(".qwen/settings.json"), "{ invalid json").unwrap();

    let codex_rollout = root.join("rollout.jsonl");
    std::fs::write(
        &codex_rollout,
        concat!(
            r#"{"timestamp":"2026-12-04T00:00:01Z","type":"session_meta","payload":{"id":"sid-1","model":"gpt-5.3-codex"}}"#,
            "\n",
            r#"{"timestamp":"2026-12-04T00:00:02Z","type":"turn_context","payload":{"model":"gpt-5.4","effort":"high"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: cfg_dir.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, CoreInfo { id: "c1".into(), name: "box".into() }).unwrap();
    let empty_custom = BTreeMap::new();

    {
        let mut st = core.lock();
        let id_claude = st
            .reg
            .create(NewAgent { argv: vec!["claude-agent-acp".into()], cwd: "/w".into(), ..Default::default() }, 1)
            .unwrap();
        let id_agy = st
            .reg
            .create(NewAgent { argv: vec!["agy".into(), "acp".into()], cwd: "/w".into(), ..Default::default() }, 2)
            .unwrap();
        let id_qwen = st
            .reg
            .create(NewAgent { argv: vec!["qwen".into(), "--acp".into()], cwd: "/w".into(), ..Default::default() }, 3)
            .unwrap();
        let id_override = st
            .reg
            .create(NewAgent { argv: vec!["dsh-tui".into()], cwd: "/w".into(), ..Default::default() }, 4)
            .unwrap();
        st.reg.agents.get_mut(&id_override).unwrap().config_overrides.insert("thinking".into(), json!(true));

        let tid_codex = st
            .pty_reg
            .create(
                NewTerminal {
                    argv: vec!["/bin/zsh".into(), "-li".into()],
                    cwd: "/w".into(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                5,
            )
            .unwrap();
        st.pty_reg.terminals.get_mut(&tid_codex).unwrap().saved_cli = Some(SavedCliResume {
            kind: "codex".into(),
            session_id: Some("sid-1".into()),
            transcript_path: Some(codex_rollout.display().to_string()),
            cli_argv: vec!["codex".into()],
            wrapper_shell: Some("/bin/zsh".into()),
        });

        let m_claude = resolve_acp_session_meta(&core, &st, &st.reg.agents[&id_claude], &empty_custom);
        assert_eq!(m_claude.agent_type.as_deref(), Some("claude"));
        assert_eq!(m_claude.model.as_deref(), Some("claude-opus-4-7"));
        assert_eq!(m_claude.effort.as_deref(), Some("high"));

        let m_agy = resolve_acp_session_meta(&core, &st, &st.reg.agents[&id_agy], &empty_custom);
        assert_eq!(m_agy.agent_type.as_deref(), Some("agy"));
        assert_eq!(m_agy.model.as_deref(), Some("gemini-4-carbon-low"));
        assert_eq!(m_agy.effort.as_deref(), Some("low"));

        let m_qwen = resolve_acp_session_meta(&core, &st, &st.reg.agents[&id_qwen], &empty_custom);
        assert_eq!(m_qwen.agent_type.as_deref(), Some("qwen"));
        assert_eq!(m_qwen.model, None);
        assert_eq!(m_qwen.effort, None);

        let m_override = resolve_acp_session_meta(&core, &st, &st.reg.agents[&id_override], &empty_custom);
        assert_eq!(m_override.agent_type.as_deref(), Some("dsh"));
        assert_eq!(m_override.model, None);
        assert_eq!(m_override.effort.as_deref(), Some("on"));

        let m_pty = resolve_pty_session_meta(&core, &st, &st.pty_reg.terminals[&tid_codex], &empty_custom);
        assert_eq!(m_pty.agent_type.as_deref(), Some("codex"));
        assert_eq!(m_pty.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(m_pty.effort.as_deref(), Some("high"));
    }

    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn merge_existing_pty_cursor_advances_stale_or_empty_cursor_to_fresh_baseline() {
    // Stale/empty cursors never rewind the baseline: the stored cursor is overwritten with the
    // fresh snapshot so the next delta starts right before this user message.
    let mut st = BridgeState {
        turns: HashMap::new(),
        pty_watchers: HashMap::new(),
        pty_cursors: HashMap::new(),
        approvals: HashMap::new(),
        asks: HashMap::new(),
        notified_requests: HashMap::new(),
    };

    let fresh = vec![
        Entry::User { turn: 1, from: None, text: "t1".into(), attachments: vec![], ts_ms: 1 },
        Entry::Assistant { turn: 1, text: "r1".into(), attachments: vec![], ts_ms: 2 },
        Entry::User { turn: 2, from: None, text: "t2".into(), attachments: vec![], ts_ms: 3 },
        Entry::Assistant { turn: 2, text: "r2".into(), attachments: vec![], ts_ms: 4 },
    ];
    let baseline = PtyReplyBaseline {
        before_screen: "fresh screen".into(),
        before_cursor: TranscriptCursor::from_entries(&fresh),
        before_terminal_turn: 7,
        sent_started: None,
        sent_prompt: String::new(),
        cwd: None,
    };
    assert_eq!(baseline.before_cursor.non_user_len, 2);

    let key = ("acc".into(), "t1".into());
    // Empty cursor (fresh session) advances to the fresh baseline.
    st.pty_cursors.insert(key.clone(), PtyDeliveryCursor::default());
    upsert_pty_cursor_from_baseline(&mut st, key.clone(), &baseline);
    let cur = st.pty_cursors.get(&key).unwrap();
    assert_eq!(cur.transcript.non_user_len, 2);
    assert_eq!(cur.last_screen, "fresh screen");
    assert_eq!(cur.last_terminal_turn, 7);
    assert!(cur.last_blocked_sig.is_none());

    // A stale cursor pointing further back also advances; the baseline itself is never rewound
    // (pre-fix behavior rewound `before_cursor` to non_user_len 1 here).
    st.pty_cursors.insert(
        key.clone(),
        PtyDeliveryCursor { transcript: TranscriptCursor::from_entries(&fresh[..2]), ..Default::default() },
    );
    upsert_pty_cursor_from_baseline(&mut st, key.clone(), &baseline);
    assert_eq!(st.pty_cursors.get(&key).unwrap().transcript.non_user_len, 2);
    assert_eq!(baseline.before_cursor.non_user_len, 2);
}

#[test]
fn extract_transcript_delta_empty_cursor_returns_only_current_turn_post_tool_reply() {
    // Empty cursor on a multi-turn transcript: ONLY the current turn's post-tool answer survives.
    let entries = vec![
        Entry::User { turn: 1, from: None, text: "turn one".into(), attachments: vec![], ts_ms: 1 },
        Entry::Assistant { turn: 1, text: "old turn 1 reply".into(), attachments: vec![], ts_ms: 2 },
        Entry::User { turn: 2, from: None, text: "turn two".into(), attachments: vec![], ts_ms: 3 },
        Entry::Assistant { turn: 2, text: "Let me check the test.".into(), attachments: vec![], ts_ms: 4 },
        Entry::ToolCall {
            turn: 2,
            id: "tc1".into(),
            title: "read main.rs".into(),
            tool_kind: None,
            status: "completed".into(),
            detail: None,
            attachments: vec![],
            ts_ms: 5,
        },
        Entry::Assistant { turn: 2, text: "Fixed the inverted flag.".into(), attachments: vec![], ts_ms: 6 },
    ];
    let delta = extract_transcript_delta(&entries, &TranscriptCursor::default());
    assert_eq!(delta.assistant_text, "Fixed the inverted flag.");

    // In-flight (a tool call ran most recently): only the latest single pre-tool status block.
    let in_flight = vec![
        entries[0].clone(),
        entries[1].clone(),
        entries[2].clone(),
        Entry::Assistant { turn: 2, text: "Checking now.".into(), attachments: vec![], ts_ms: 4 },
        Entry::ToolCall {
            turn: 2,
            id: "tc2".into(),
            title: "run tests".into(),
            tool_kind: None,
            status: "running".into(),
            detail: None,
            attachments: vec![],
            ts_ms: 5,
        },
    ];
    let delta2 = extract_transcript_delta(&in_flight, &TranscriptCursor::default());
    assert_eq!(delta2.assistant_text, "Checking now.");

    // The latest-assistant helper follows the same post-tool rule after the latest User entry.
    assert_eq!(extract_latest_assistant_from_entries(&entries).as_deref(), Some("Fixed the inverted flag."));
}

#[test]
fn extract_pty_delta_strips_earlier_turns_above_sent_prompt_near_bottom() {
    // Full-screen redraws defeat lcp + anchors: 30+ lines of earlier turns must be drained above
    // the current `❯ <sent_prompt>` echo near the bottom.
    let history: Vec<String> = (1..=30).map(|i| format!("old turn line {i}")).collect();
    let mut after_lines = history.clone();
    after_lines.push("❯ explain main.rs".into());
    after_lines.push("The fix is live.".into());
    after_lines.push("❯ ".into());
    // Chrome-only before-screen defeats lcp + anchors (full redraw): the bottom-up scan drains
    let chrome_before = "╭─ box ─╮\n● spinner thinking...\n╰───────╯"; // all 30 history lines + echo
    let after = after_lines.join("\n");
    let d1 = extract_pty_delta(chrome_before, &after, Some("explain main.rs"));
    assert!(!d1.contains("old turn line"), "history leaked: {d1}");
    assert!(d1.contains("The fix is live."), "current reply lost: {d1}");

    // No echoed prompt at all: drain everything above the last prompt-looking line.
    let mut stale = history.clone();
    stale.push("❯ earlier question".into());
    stale.push("The fix is live.".into());
    stale.push("❯ ".into());
    let d2 = extract_pty_delta(chrome_before, &stale.join("\n"), Some("explain main.rs"));
    assert!(!d2.contains("old turn line"), "history leaked via prompt fallback: {d2}");
    assert!(d2.contains("The fix is live."), "current reply lost via prompt fallback: {d2}");
}
