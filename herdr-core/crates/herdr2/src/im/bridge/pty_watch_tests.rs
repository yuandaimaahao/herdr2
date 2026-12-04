use super::*;
use crate::api::CoreInfo;
use crate::im::config::{ImAccountConfig, ImPaths, ImPlatformKind};
use crate::im::platform::{BoxFuture, PlatformCapabilities};
use crate::paths::Paths;
use crate::status::Status;

fn make_status(state: &str, msg: &str) -> Status {
    Status {
        state: state.into(),
        kind: None,
        progress: None,
        app: String::new(),
        title: String::new(),
        msg: msg.into(),
    }
}

fn start_core_with_inproc_holder(paths: Paths) -> Arc<Core> {
    let holder_sock = paths.holder_socket.clone();
    std::thread::spawn(move || {
        let _ = crate::holder::run(holder_sock);
    });
    let _ = crate::client::wait_for_socket(&paths.holder_socket, "holder").unwrap();
    Core::start(paths, CoreInfo { id: "c1".into(), name: "box".into() }).unwrap()
}

#[derive(Default)]
struct RecordedStream {
    updates: Mutex<Vec<String>>,
    finished: Mutex<Option<String>>,
}

struct SharedStreamHandle(Arc<RecordedStream>);

impl StreamSession for SharedStreamHandle {
    fn update<'a>(&'a self, full_text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.0.updates.lock().unwrap().push(full_text.to_string());
            Ok(())
        })
    }

    fn finish<'a>(&'a self, final_text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            *self.0.finished.lock().unwrap() = Some(final_text.to_string());
            Ok(())
        })
    }

    fn abort<'a>(&'a self, reason: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            *self.0.finished.lock().unwrap() = Some(reason.to_string());
        })
    }
}

struct MockFeishuGateway {
    supports_streaming: bool,
    supports_typing: bool,
    texts: Mutex<Vec<(String, SendOpts)>>,
    streams: Mutex<Vec<(SendOpts, Arc<RecordedStream>)>>,
}

impl MockFeishuGateway {
    fn new(supports_streaming: bool, supports_typing: bool) -> Arc<Self> {
        Arc::new(Self {
            supports_streaming,
            supports_typing,
            texts: Mutex::new(Vec::new()),
            streams: Mutex::new(Vec::new()),
        })
    }
}

impl PlatformGateway for MockFeishuGateway {
    fn kind(&self) -> ImPlatformKind {
        ImPlatformKind::Feishu
    }

    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            supports_group: true,
            supports_media: false,
            supports_typing: self.supports_typing,
            supports_streaming: self.supports_streaming,
            supports_buttons: true,
            supports_qr_login: false,
            max_message_chars: 3500,
        }
    }

    fn send_text<'a>(
        &'a self,
        _peer_id: &'a str,
        text: &'a str,
        opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            self.texts.lock().unwrap().push((text.to_string(), opts));
            Ok(Some("om_sent".into()))
        })
    }

    fn send_typing<'a>(&'a self, _peer_id: &'a str, _active: bool) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn send_media<'a>(
        &'a self,
        _peer_id: &'a str,
        _path: &'a Path,
        _caption: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn start_stream<'a>(
        &'a self,
        _peer_id: &'a str,
        opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<Box<dyn StreamSession>>, String>> {
        Box::pin(async move {
            if !self.supports_streaming {
                return Ok(None);
            }
            let rec = Arc::new(RecordedStream::default());
            self.streams.lock().unwrap().push((opts, Arc::clone(&rec)));
            Ok(Some(Box::new(SharedStreamHandle(rec)) as Box<dyn StreamSession>))
        })
    }

    fn stop(&self) {}
}

struct MockBridgeHost {
    paths: ImPaths,
    cfg: ImAccountConfig,
    gw: Arc<dyn PlatformGateway>,
    active: Mutex<Option<String>>,
}

impl BridgeHost for MockBridgeHost {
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
        Some("oc_chat".into())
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
        vec![(self.cfg.id.clone(), "oc_chat".into())]
    }
    fn paths(&self) -> &ImPaths {
        &self.paths
    }
}

#[test]
fn build_pty_stream_preview_covers_thought_tool_screen_timer_and_post_tool_states() {
    let mut cfg = ImAccountConfig::new("feishu".into(), ImPlatformKind::Feishu, None);
    cfg.show_activity = false; // Default config!

    // 1. Thought entry before any assistant text -> shows thinking snippet even when show_activity == false.
    let entries_thought = vec![
        Entry::User { turn: 1, from: None, text: "分析性能瓶颈".into(), attachments: vec![], ts_ms: 1 },
        Entry::Thought { turn: 1, text: "先检查火焰图与锁竞争热点\n再看异步队列".into(), ts_ms: 2 },
    ];
    let delta_thought = extract_transcript_delta(&entries_thought, &TranscriptCursor::default());
    assert_eq!(delta_thought.last_activity.as_deref(), Some("💭 正在思考：先检查火焰图与锁竞争热点"));
    let p_thought =
        build_pty_stream_preview(&cfg, "t1", &delta_thought, None, "", Duration::from_secs(3), true, false).unwrap();
    assert!(p_thought.contains("CLI `t1` 正在处理中（3s）"), "{p_thought}");
    assert!(p_thought.contains("💭 正在思考：先检查火焰图与锁竞争热点"), "{p_thought}");

    // 2. Pre-tool assistant chatter + completed tool waiting for post-tool synthesis -> shows tool progress!
    let entries_mid_tool = vec![
        entries_thought[0].clone(),
        Entry::Assistant { turn: 1, text: "我先跑一下基准测试。".into(), attachments: vec![], ts_ms: 3 },
        Entry::ToolCall {
            turn: 1,
            id: "tc1".into(),
            title: "cargo bench".into(),
            tool_kind: None,
            status: "completed".into(),
            detail: None,
            attachments: vec![],
            ts_ms: 4,
        },
    ];
    let delta_mid = extract_transcript_delta(&entries_mid_tool, &TranscriptCursor::default());
    assert!(delta_mid.awaiting_post_tool);
    assert_eq!(delta_mid.last_activity.as_deref(), Some("✓ 已完成：cargo bench，正在继续分析…"));
    let p_mid =
        build_pty_stream_preview(&cfg, "t1", &delta_mid, None, "", Duration::from_secs(8), true, false).unwrap();
    assert!(p_mid.contains("✓ 已完成：cargo bench，正在继续分析…"), "{p_mid}");
    assert!(p_mid.contains("我先跑一下基准测试。"), "{p_mid}");

    // 3. Post-tool answer arrived with show_activity == false -> renders clean final text without activity header.
    let mut entries_done = entries_mid_tool.clone();
    entries_done.push(Entry::Assistant {
        turn: 1,
        text: "## 结论\n锁竞争位于连接池初始化。".into(),
        attachments: vec![],
        ts_ms: 5,
    });
    let delta_done = extract_transcript_delta(&entries_done, &TranscriptCursor::default());
    assert!(!delta_done.awaiting_post_tool);
    let p_done =
        build_pty_stream_preview(&cfg, "t1", &delta_done, None, "", Duration::from_secs(10), true, false).unwrap();
    assert_eq!(p_done, "## 结论\n锁竞争位于连接池初始化。");

    // 4. Non-JSONL CLI live terminal output preview.
    let empty_delta = PtyTranscriptDelta::default();
    let p_scr = build_pty_stream_preview(
        &cfg,
        "t2",
        &empty_delta,
        None,
        "Compiling herdr2 v2.0.38\nRunning tests...",
        Duration::from_secs(4),
        true,
        false,
    )
    .unwrap();
    assert!(p_scr.contains("CLI `t2` 正在输出（4s）"), "{p_scr}");
    assert!(p_scr.contains("Running tests..."), "{p_scr}");

    // 5. Silent TTFT waiting status refresh when timer_due == true.
    assert!(
        build_pty_stream_preview(&cfg, "t2", &empty_delta, None, "", Duration::from_secs(6), true, false).is_none()
    );
    let p_timer =
        build_pty_stream_preview(&cfg, "t2", &empty_delta, None, "", Duration::from_secs(6), true, true).unwrap();
    assert!(p_timer.contains("CLI `t2` 正在思考执行中…（已耗时 6s）"), "{p_timer}");
}

#[tokio::test]
async fn feishu_cli_message_immediately_opens_stream_pushes_progress_and_finalizes_reply() {
    let root = crate::test_tmp().join(format!("h2s-{}", &crate::platform::random_hex()[..8]));
    let cfg_dir = root.join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let paths = Paths {
        socket: root.join("c.sock"),
        holder_socket: root.join("h.sock"),
        state: root.join("state"),
        config: cfg_dir.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let im_paths = ImPaths::from_paths(&paths);
    im_paths.ensure_dirs().unwrap();

    let core = start_core_with_inproc_holder(paths);

    let gw = MockFeishuGateway::new(true, false);
    let mut cfg = ImAccountConfig::new("feishu".into(), ImPlatformKind::Feishu, Some("Bot".into()));
    cfg.allow_from = vec!["ou_user".into()];
    cfg.changes_digest = false;
    let gw_dyn: Arc<dyn PlatformGateway> = gw.clone();
    let host = Arc::new(MockBridgeHost {
        paths: im_paths,
        cfg: cfg.clone(),
        gw: gw_dyn,
        active: Mutex::new(Some("t1".into())),
    });
    let bridge = ConversationBridge::new(core.clone(), host);

    // Spawn a real PTY CLI script that waits for input, emits live progress, then outputs final Markdown.
    let script = "IFS= read -r _line; sleep 0.3; printf 'Step 1: scanning logs...\\n'; sleep 1.4; printf '## 检查结论\\n- 日志检查完毕：未发现异常。\\n'; cat >/dev/null";
    let run_res = bridge
        .call_rpc(
            "terminal.run",
            json!({
                "argv": ["/bin/sh", "-c", script],
                "cwd": root.display().to_string(),
                "keep": true
            }),
        )
        .await
        .unwrap();
    let addr = run_res["address"].as_str().unwrap_or_else(|| run_res["terminal"]["address"].as_str().unwrap());
    assert_eq!(addr, "t1");

    {
        let mut st = core.lock();
        let t = st.pty_reg.terminals.get_mut(&1).unwrap();
        t.reported = true;
        t.turn = 1;
        t.status = Some(make_status("idle", ""));
    }

    // Send user message via Feishu IM to CLI agent `t1`.
    bridge
        .handle_message(InboundMessage {
            account_id: "feishu".into(),
            peer_id: "oc_chat".into(),
            sender_id: "ou_user".into(),
            sender_name: None,
            is_group: false,
            message_id: "om_msg_1".into(),
            thread_id: Some("omt_thread_1".into()),
            text: "请检查日志".into(),
            attachments: vec![],
        })
        .await;

    // 1) IMMEDIATELY when `handle_message` returns (long before CLI finishes!), the Feishu
    // streaming card MUST already be created quoting `om_msg_1` with an immediate status line!
    let stream_rec = {
        let streams = gw.streams.lock().unwrap();
        assert_eq!(streams.len(), 1, "streaming card must open immediately on CLI message receipt");
        assert_eq!(streams[0].0.reply_to.as_deref(), Some("om_msg_1"));
        assert_eq!(streams[0].0.thread_id.as_deref(), Some("omt_thread_1"));
        let initial_updates = streams[0].1.updates.lock().unwrap().clone();
        assert!(
            initial_updates.first().is_some_and(|u| u.contains("已收到消息") && u.contains("`t1`")),
            "expected immediate dispatching feedback, got: {initial_updates:?}"
        );
        assert!(streams[0].1.finished.lock().unwrap().is_none(), "stream must still be live while CLI works");
        Arc::clone(&streams[0].1)
    };

    // Mark CLI as `working` while the script runs its multi-second turn.
    tokio::time::sleep(Duration::from_millis(250)).await;
    {
        let mut st = core.lock();
        let t = st.pty_reg.terminals.get_mut(&1).unwrap();
        t.status = Some(make_status("working", "running"));
    }

    // Wait for watcher to push live intermediate updates ("scanning logs" / "正在输出") to the card.
    let progress_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let updates = stream_rec.updates.lock().unwrap().clone();
        let saw_progress = updates.iter().any(|u| u.contains("scanning logs") || u.contains("正在输出"));
        if saw_progress && updates.len() >= 2 {
            break;
        }
        assert!(Instant::now() < progress_deadline, "timed out waiting for live progress updates: {updates:?}");
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // Wait for final Markdown output to appear in PTY, then mark CLI turn completed (`turn = 2, idle`).
    tokio::time::sleep(Duration::from_millis(1500)).await;
    {
        let mut st = core.lock();
        let t = st.pty_reg.terminals.get_mut(&1).unwrap();
        t.turn = 2;
        t.status = Some(make_status("idle", ""));
    }

    // Wait for settlement and verify `finish` received the final answer with zero extra text spam.
    let finish_deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Some(final_body) = stream_rec.finished.lock().unwrap().clone() {
            assert!(final_body.contains("日志检查完毕：未发现异常。"), "unexpected final stream body: {final_body}");
            break;
        }
        assert!(Instant::now() < finish_deadline, "timed out waiting for stream finish");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(gw.texts.lock().unwrap().is_empty(), "streaming path must not send extra text bubbles");

    let _ = bridge.call_rpc("terminal.kill", json!({ "terminal": "t1" })).await;
    drop(bridge);
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn feishu_cli_non_streaming_and_followup_cancel_behave_cleanly() {
    let root = crate::test_tmp().join(format!("h2f-{}", &crate::platform::random_hex()[..8]));
    let cfg_dir = root.join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let paths = Paths {
        socket: root.join("c.sock"),
        holder_socket: root.join("h.sock"),
        state: root.join("state"),
        config: cfg_dir.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let im_paths = ImPaths::from_paths(&paths);
    im_paths.ensure_dirs().unwrap();

    let core = start_core_with_inproc_holder(paths);

    // Part A: Streaming gateway — sending a 2nd message cancels the 1st watcher and closes Stream 1 cleanly.
    let gw_stream = MockFeishuGateway::new(true, false);
    let mut cfg_stream = ImAccountConfig::new("feishu".into(), ImPlatformKind::Feishu, None);
    cfg_stream.allow_from = vec!["ou_user".into()];
    let gw_dyn: Arc<dyn PlatformGateway> = gw_stream.clone();
    let host_stream = Arc::new(MockBridgeHost {
        paths: im_paths.clone(),
        cfg: cfg_stream,
        gw: gw_dyn,
        active: Mutex::new(Some("t1".into())),
    });
    let bridge_stream = ConversationBridge::new(core.clone(), host_stream);

    let _ = bridge_stream
        .call_rpc(
            "terminal.run",
            json!({
                "argv": ["/bin/sh", "-c", "cat >/dev/null"],
                "cwd": root.display().to_string(),
                "keep": true
            }),
        )
        .await
        .unwrap();
    {
        let mut st = core.lock();
        let t = st.pty_reg.terminals.get_mut(&1).unwrap();
        t.reported = true;
        t.turn = 1;
        t.status = Some(make_status("working", "busy"));
    }

    for (mid, txt) in [("om_1", "first task"), ("om_2", "second task")] {
        bridge_stream
            .handle_message(InboundMessage {
                account_id: "feishu".into(),
                peer_id: "oc_chat".into(),
                sender_id: "ou_user".into(),
                sender_name: None,
                is_group: false,
                message_id: mid.into(),
                thread_id: None,
                text: txt.into(),
                attachments: vec![],
            })
            .await;
    }

    let cancel_deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let first_finished = gw_stream.streams.lock().unwrap()[0].1.finished.lock().unwrap().clone();
        if let Some(done_msg) = first_finished {
            assert!(done_msg.contains("已收到后续新消息"), "unexpected cancel finish text: {done_msg}");
            break;
        }
        assert!(Instant::now() < cancel_deadline, "first stream was not finalized on cancel");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Part B: Non-streaming & non-typing fallback (e.g. Feishu with `stream_reply = false`).
    let gw_nostream = MockFeishuGateway::new(false, false);
    let mut cfg_nostream = ImAccountConfig::new("feishu_plain".into(), ImPlatformKind::Feishu, None);
    cfg_nostream.allow_from = vec!["ou_user".into()];
    cfg_nostream.stream_reply = false;
    let gw_nostream_dyn: Arc<dyn PlatformGateway> = gw_nostream.clone();
    let host_nostream = Arc::new(MockBridgeHost {
        paths: im_paths,
        cfg: cfg_nostream,
        gw: gw_nostream_dyn,
        active: Mutex::new(Some("t1".into())),
    });
    let bridge_nostream = ConversationBridge::new(core.clone(), host_nostream);

    bridge_nostream
        .handle_message(InboundMessage {
            account_id: "feishu_plain".into(),
            peer_id: "oc_chat".into(),
            sender_id: "ou_user".into(),
            sender_name: None,
            is_group: false,
            message_id: "om_plain_1".into(),
            thread_id: None,
            text: "ping".into(),
            attachments: vec![],
        })
        .await;

    // Immediate receipt text must already be sent upon `handle_message` returning!
    {
        let texts = gw_nostream.texts.lock().unwrap();
        assert_eq!(texts.len(), 1, "non-streaming Feishu must send immediate text receipt");
        assert!(texts[0].0.contains("已收到消息") && texts[0].0.contains("`t1`"), "{:?}", texts[0]);
        assert_eq!(texts[0].1.reply_to.as_deref(), Some("om_plain_1"));
    }

    let _ = bridge_stream.call_rpc("terminal.kill", json!({ "terminal": "t1" })).await;
    drop(bridge_nostream);
    drop(bridge_stream);
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cli_compaction_across_claude_codex_agy_and_tui_chrome_preserves_clean_reply_layout() {
    let tmp = crate::test_tmp().join(format!("h2c-{}", &crate::platform::random_hex()[..8]));
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. Claude Code JSONL with mid-turn `compact_boundary` + `isCompactSummary: true`:
    //    - Internal 15KB compaction summary must NEVER become `Entry::User`.
    //    - Pre-compaction chatter ("我先检查一下代码...") must NOT be concatenated onto post-compaction answer.
    let claude_path = tmp.join("claude.jsonl");
    std::fs::write(
        &claude_path,
        concat!(
            r#"{"type":"user","timestamp":"2026-12-05T00:01:00Z","message":{"role":"user","content":"重构消息投递模块"}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-12-05T00:01:10Z","message":{"role":"assistant","content":[{"type":"text","text":"我先检查一下代码结构，稍后汇报。"}]}}"#,
            "\n",
            r#"{"type":"system","subtype":"compact_boundary","timestamp":"2026-12-05T00:02:00Z","content":"Conversation compacted"}"#,
            "\n",
            r#"{"type":"user","isCompactSummary":true,"isVisibleInTranscriptOnly":true,"timestamp":"2026-12-05T00:02:01Z","message":{"role":"user","content":"This session is being continued from a previous conversation that ran out of context.\n\nSummary:\n1. Primary Request..."}}"#,
            "\n",
            r####"{"type":"assistant","timestamp":"2026-12-05T00:03:00Z","message":{"role":"assistant","content":[{"type":"text","text":"### 重构完成\n- 已拆分 `pty_progress.rs` 并通过全部单测。"}]}}"####,
            "\n"
        ),
    )
    .unwrap();
    let (claude_entries, _) = crate::pty_transcript::parse_claude_jsonl(&claude_path);
    assert_eq!(
        claude_entries.iter().filter(|e| matches!(e, Entry::User { .. })).count(),
        1,
        "isCompactSummary must not leak as Entry::User: {claude_entries:?}"
    );
    let claude_delta = extract_transcript_delta(&claude_entries, &TranscriptCursor::default());
    assert_eq!(claude_delta.assistant_text, "### 重构完成\n- 已拆分 `pty_progress.rs` 并通过全部单测。");

    // 2. Codex (`compacted` + `context_compacted`) & Agy (`CHECKPOINT` + `<CONTEXT_SUMMARY>`) compaction records.
    let codex_path = tmp.join("codex.jsonl");
    std::fs::write(
        &codex_path,
        concat!(
            r#"{"timestamp":"2026-12-05T00:01:00Z","type":"event_msg","payload":{"type":"user_message","message":"检查日志"}}"#,
            "\n",
            r#"{"timestamp":"2026-12-05T00:02:00Z","type":"compacted","payload":{"message":"summary"}}"#,
            "\n",
            r#"{"timestamp":"2026-12-05T00:02:01Z","type":"event_msg","payload":{"type":"context_compacted"}}"#,
            "\n"
        ),
    )
    .unwrap();
    let (codex_entries, _) = crate::pty_transcript::parse_codex_jsonl(&codex_path);
    let codex_delta = extract_transcript_delta(&codex_entries, &TranscriptCursor::default());
    assert_eq!(codex_delta.last_activity.as_deref(), Some("🗜️ 上下文已自动压缩，继续执行中…"));

    let agy_path = tmp.join("transcript.jsonl");
    std::fs::write(
        &agy_path,
        concat!(
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","created_at":"2026-12-05T00:01:00Z","content":"<CONTEXT_SUMMARY>\nold summary\n</CONTEXT_SUMMARY>"}"#,
            "\n",
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","created_at":"2026-12-05T00:01:05Z","content":"<USER_REQUEST>\n修复排版\n</USER_REQUEST>"}"#,
            "\n",
            r####"{"type":"CHECKPOINT","source":"SYSTEM","created_at":"2026-12-05T00:02:00Z","content":"# Resuming from a compaction\n..."}"####,
            "\n",
            r####"{"type":"PLANNER_RESPONSE","source":"MODEL","created_at":"2026-12-05T00:03:00Z","content":"## 修复结果\n排版已恢复正常。"}"####,
            "\n"
        ),
    )
    .unwrap();
    let (agy_entries, _) = crate::pty_transcript::parse_agy_jsonl(&agy_path);
    assert_eq!(agy_entries.iter().filter(|e| matches!(e, Entry::User { .. })).count(), 1);
    let agy_delta = extract_transcript_delta(&agy_entries, &TranscriptCursor::default());
    assert_eq!(agy_delta.assistant_text, "## 修复结果\n排版已恢复正常。");

    // 3. Cursor timestamp fallback when compaction/truncation shrinks both `non_user_len` and `turn`.
    let pre_compact: Vec<Entry> = (1..=6)
        .flat_map(|t| {
            vec![
                Entry::User { turn: t, from: None, text: format!("q{t}"), attachments: vec![], ts_ms: t * 100 },
                Entry::Assistant { turn: t, text: format!("a{t}"), attachments: vec![], ts_ms: t * 100 + 50 },
            ]
        })
        .collect();
    let cursor = TranscriptCursor::from_entries(&pre_compact);
    assert_eq!(cursor.non_user_len, 6);
    assert_eq!(cursor.disk_turn, 6);
    assert_eq!(cursor.last_ts_ms, 650);

    // Post-compaction rewritten transcript only has 1 user + 1 assistant entry (`non_user_len == 1 < 6, turn == 1 < 6`),
    // with fresh timestamps (`ts_ms: 800`). Must still extract Layer 1 Markdown cleanly!
    let post_compact = vec![
        Entry::User { turn: 1, from: None, text: "压缩后问题".into(), attachments: vec![], ts_ms: 700 },
        Entry::Assistant {
            turn: 1,
            text: "### 压缩后回答\n1. 标题与列表保持完好。".into(),
            attachments: vec![],
            ts_ms: 800,
        },
    ];
    let recovered = extract_transcript_delta(&post_compact, &cursor);
    assert_eq!(recovered.assistant_text, "### 压缩后回答\n1. 标题与列表保持完好。");

    // 4. TUI status bars (including Claude NBSP `\u{00a0}` and Agy token meters) are stripped in Layer 2.
    let noisy_screen = concat!(
        "Conversation compacted\n",
        "### 终端回答\n",
        "- 第一项\n",
        "  Model:\u{00a0}GLM-5.3-Flash\u{00a0}|\u{00a0}Thinking:\u{00a0}high\u{00a0}|\u{00a0}Out:\u{00a0}60 t/s\n",
        "  Context:\u{00a0}░░░░░░\u{00a0}38k/1.0M\u{00a0}(4%)\u{00a0}|\u{00a0}cwd:\u{00a0}/work\n",
        "  ⎇\u{00a0}main\u{00a0}|\u{00a0}(+10,-2)\n",
        "🟣 Agent: working | 🤖 Gemini 4 Carbon (Medium) | 📦 Project: herdr2\n",
        "███████░░░░░░░ 280.4K/1.0M (26.7%) >200k | 280.4K↑ 223.7K↓ | 99% | auto\n",
        "████░░░░░░░░░░ 82.5% rem | 29m | ████████░░ 24.5% rem | 3d 13h\n"
    );
    let cleaned = clean_terminal_output(noisy_screen);
    assert_eq!(cleaned, "### 终端回答\n- 第一项");

    let _ = std::fs::remove_dir_all(tmp);
}
