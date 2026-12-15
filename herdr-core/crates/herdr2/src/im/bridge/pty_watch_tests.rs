use super::*;
use crate::api::CoreInfo;
use crate::im::config::{ImAccountConfig, ImPaths, ImPlatformKind};
use crate::im::platform::{BoxFuture, PlatformCapabilities};
use crate::paths::Paths;
use crate::status::Status;

pub(super) fn make_status(state: &str, msg: &str) -> Status {
    Status {
        state: state.into(),
        kind: None,
        progress: None,
        app: String::new(),
        title: String::new(),
        msg: msg.into(),
    }
}

pub(super) fn start_core_with_inproc_holder(paths: Paths) -> Arc<Core> {
    let holder_sock = paths.holder_socket.clone();
    std::thread::spawn(move || {
        let _ = crate::holder::run(holder_sock);
    });
    let _ = crate::client::wait_for_socket(&paths.holder_socket, "holder").unwrap();
    Core::start(paths, CoreInfo { id: "c1".into(), name: "box".into() }).unwrap()
}

#[derive(Default)]
pub(super) struct RecordedStream {
    pub(super) updates: Mutex<Vec<String>>,
    pub(super) finished: Mutex<Option<String>>,
}

pub(super) struct SharedStreamHandle(pub(super) Arc<RecordedStream>);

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

pub(super) struct MockFeishuGateway {
    supports_streaming: bool,
    supports_typing: bool,
    pub(super) texts: Mutex<Vec<(String, SendOpts)>>,
    pub(super) streams: Mutex<Vec<(SendOpts, Arc<RecordedStream>)>>,
}

impl MockFeishuGateway {
    pub(super) fn new(supports_streaming: bool, supports_typing: bool) -> Arc<Self> {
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

pub(super) struct MockBridgeHost {
    pub(super) paths: ImPaths,
    pub(super) cfg: ImAccountConfig,
    gw: Arc<dyn PlatformGateway>,
    active: Mutex<Option<String>>,
}

impl MockBridgeHost {
    pub(super) fn new(
        paths: ImPaths,
        cfg: ImAccountConfig,
        gw: Arc<dyn PlatformGateway>,
        active: Option<String>,
    ) -> Arc<Self> {
        Arc::new(Self { paths, cfg, gw, active: Mutex::new(active) })
    }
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
    cfg.show_activity = false; // Default config: suppresses noisy 3rd-line per-tool/thought churn!

    // 1. With `show_activity == false`, thought-only state waits quietly until timer_due, while
    //    `show_activity == true` renders prefix-stable activity first (`> _{act}_` before status).
    let entries_thought = vec![
        Entry::User { turn: 1, from: None, text: "分析性能瓶颈".into(), attachments: vec![], ts_ms: 1 },
        Entry::Thought { turn: 1, text: "先检查火焰图与锁竞争热点\n再看异步队列".into(), ts_ms: 2 },
    ];
    let delta_thought = extract_transcript_delta(&entries_thought, &TranscriptCursor::default());
    assert_eq!(delta_thought.last_activity.as_deref(), Some("💭 正在思考：先检查火焰图与锁竞争热点"));
    assert!(
        build_pty_stream_preview(&cfg, "t1", &delta_thought, None, "", Duration::from_secs(3), true, false).is_none()
    );
    let p_quiet_timer =
        build_pty_stream_preview(&cfg, "t1", &delta_thought, None, "", Duration::from_secs(15), true, true).unwrap();
    assert!(p_quiet_timer.contains("CLI `t1` 正在思考执行中…（已耗时 15s）"), "{p_quiet_timer}");
    assert!(!p_quiet_timer.contains("💭 正在思考"), "{p_quiet_timer}");

    let mut cfg_verbose = cfg.clone();
    cfg_verbose.show_activity = true;
    let p_thought =
        build_pty_stream_preview(&cfg_verbose, "t1", &delta_thought, None, "", Duration::from_secs(3), true, false)
            .unwrap();
    assert!(p_thought.starts_with("> _💭 正在思考：先检查火焰图与锁竞争热点_"), "{p_thought}");
    assert!(p_thought.contains("CLI `t1` 正在处理中…"), "{p_thought}");

    // 2. Deep workspace path inside tool title compacts to `…/parent/file.rs` instead of identical 48-char prefix,
    //    and `assistant_text` always precedes `> _{act}_` for CardKit typewriter prefix stability.
    let entries_mid_tool = vec![
        entries_thought[0].clone(),
        Entry::Assistant { turn: 1, text: "我先跑一下基准测试。".into(), attachments: vec![], ts_ms: 3 },
        Entry::ToolCall {
            turn: 1,
            id: "tc1".into(),
            title: "read_file /home/zzh0838/Work/KnowBase/AI2D/herdr2/herdr-core/crates/herdr2/src/im/feishu.rs".into(),
            tool_kind: None,
            status: "completed".into(),
            detail: None,
            attachments: vec![],
            ts_ms: 4,
        },
    ];
    let delta_mid = extract_transcript_delta(&entries_mid_tool, &TranscriptCursor::default());
    assert!(delta_mid.awaiting_post_tool);
    assert_eq!(delta_mid.last_activity.as_deref(), Some("✓ 已完成：read_file …/im/feishu.rs，正在继续分析…"));
    let p_mid = build_pty_stream_preview(&cfg_verbose, "t1", &delta_mid, None, "", Duration::from_secs(8), true, false)
        .unwrap();
    assert!(p_mid.starts_with("我先跑一下基准测试。\n\n> _✓ 已完成：read_file …/im/feishu.rs"), "{p_mid}");

    // 3. Post-tool answer arrived with show_activity == false -> renders clean final text without activity line,
    //    even if an out-of-order optimistic `Entry::User` sits at the tail with an older timestamp.
    let mut entries_done = vec![
        Entry::User { turn: 1, from: None, text: "分析性能瓶颈".into(), attachments: vec![], ts_ms: 1_000 },
        Entry::Assistant {
            turn: 1,
            text: "## 结论\n锁竞争位于连接池初始化。".into(),
            attachments: vec![],
            ts_ms: 5_000,
        },
        Entry::User { turn: 1, from: None, text: "排队中的下一问".into(), attachments: vec![], ts_ms: 2_000 },
    ];
    let delta_done = extract_transcript_delta(&entries_done, &TranscriptCursor::default());
    assert!(!delta_done.awaiting_post_tool);
    let p_done =
        build_pty_stream_preview(&cfg, "t1", &delta_done, None, "", Duration::from_secs(10), true, false).unwrap();
    assert_eq!(p_done, "## 结论\n锁竞争位于连接池初始化。");

    // Queued turn gate stays closed until a genuine new user turn appears after baseline.
    let mut gate = true;
    let baseline = PtyReplyBaseline {
        before_user_count: 1,
        before_terminal_turn: 3,
        was_working_at_send: true,
        ..Default::default()
    };
    let mut non_working = None;
    let mut active_before = 3;
    let mut saw_working = false;
    assert!(update_queued_turn_gate(
        &mut gate,
        &baseline,
        &entries_done,
        4,
        "idle",
        &mut non_working,
        &mut active_before,
        &mut saw_working
    ));
    entries_done.pop();
    entries_done.push(Entry::User {
        turn: 2,
        from: None,
        text: "排队中的下一问".into(),
        attachments: vec![],
        ts_ms: 6_000,
    });
    assert!(!update_queued_turn_gate(
        &mut gate,
        &baseline,
        &entries_done,
        4,
        "working",
        &mut non_working,
        &mut active_before,
        &mut saw_working
    ));
    assert_eq!(active_before, 4);
    assert!(saw_working);

    // 4. Non-JSONL plain shell live terminal output preview: code fence FIRST, static status LAST
    //    so elapsed seconds never mutate line 1 and trigger CardKit full-block clear & re-type.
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
    assert!(p_scr.starts_with("```terminal\nCompiling herdr2 v2.0.38\nRunning tests...\n```"), "{p_scr}");
    assert!(p_scr.ends_with("> ⏳ _CLI `t2` 正在输出…_"), "{p_scr}");

    // 5. Silent TTFT waiting status refresh when timer_due == true (shares exact prefix with 0s working status).
    let p_zero = format_pty_waiting_status("t2", 0, true);
    assert_eq!(p_zero, "> ⏳ **CLI `t2` 正在思考执行中…**");
    assert!(
        build_pty_stream_preview(&cfg, "t2", &empty_delta, None, "", Duration::from_secs(6), true, false).is_none()
    );
    let p_timer =
        build_pty_stream_preview(&cfg, "t2", &empty_delta, None, "", Duration::from_secs(6), true, true).unwrap();
    assert!(p_timer.contains("CLI `t2` 正在思考执行中…（已耗时 6s）"), "{p_timer}");
    assert!(p_timer.starts_with(p_zero.trim_end_matches("**")));

    // 6. Structured coding-agent sessions suppress live TUI screen scrapes during thinking and
    //    block non-monotonic mid-turn card wipes ("output -> clear -> output -> clear").
    assert!(has_structured_cli_transcript("auto", &PtyReplyBaseline::default(), &[], Some("agy")));
    assert!(has_structured_cli_transcript("auto", &PtyReplyBaseline::default(), &entries_done, None));
    assert!(!has_structured_cli_transcript("auto", &PtyReplyBaseline::default(), &[], None));

    // Brief pre-tool narration with `show_activity == false` is held back while `working && awaiting_post_tool`.
    assert!(build_pty_stream_preview(&cfg, "t1", &delta_mid, None, "", Duration::from_secs(8), true, false).is_none());

    // Monotonic stream update guard: status -> body allowed, prefix append allowed, unrelated body swap blocked!
    let hdr =
        "> 🤖 **Agent** `t1` ｜ **类型** `agy` ｜ **模型** `m` ｜ **思考强度** `high` ｜ **工作路径** `/work`\n\n";
    let st0 = format!("{hdr}> ⏳ **CLI `t1` 正在思考执行中…**");
    let body1 = format!("{hdr}第一段分析内容。");
    let body1_ext = format!("{hdr}第一段分析内容。\n\n第二段补充结论。");
    let body2_unrelated = format!("{hdr}另一段完全不同的过渡说明。");
    let blocked_alert = format!("{hdr}> ⚠️ **`t1` 正在等待权限确认**");
    assert!(should_push_pty_stream_update(&st0, &body1));
    assert!(should_push_pty_stream_update(&body1, &body1_ext));
    assert!(!should_push_pty_stream_update(&body1, &body2_unrelated));
    assert!(!should_push_pty_stream_update(&body1, &st0));
    assert!(should_push_pty_stream_update(&body1, &blocked_alert));

    // Wrapped >40-char CJK prompt on an 80-col TUI screen with live footer bars never leaks prior paragraphs.
    let before_tui = concat!(
        "  上一轮第一段历史结论，绝对不能在下一轮思考时重复刷出来。\n\n",
        "  上一轮第二段历史说明，包含若干配置细节。\n",
        "────────────────────────────────────────\n",
        ">\n",
        "────────────────────────────────────────\n",
        "🟣 Agent: idle | 🤖 Gemini 4 Carbon (High) | 📦 Project: herdr2\n",
        "█████░░░░░ 218.1K/1.0M (21.8%) | 218.1K↑ 550.0K↓ | auto\n",
        "█░░░░░░░░░ 95.8% rem | 3hr 35m | ████░░ 16.7% rem | 2d 16h\n"
    );
    let long_prompt = "飞书中，回复框，agent思考时，一直重复输出几段重复的内容，先清掉，再重复输出一次，来来回回好几次才正式回复内容。用户体感不好";
    let after_tui_thinking = concat!(
        "  上一轮第一段历史结论，绝对不能在下一轮思考时重复刷出来。\n\n",
        "  上一轮第二段历史说明，包含若干配置细节。\n",
        "────────────────────────────────────────\n",
        "> 飞书中，回复框，agent思考时，一直重复输出几段重复的内容，先清掉，\n",
        "  再重复输出一次，来来回回好几次才正式回复内容。用户体感不好\n\n",
        "○ Thought for 4.2s (Inspecting streaming card delta behavior...)\n",
        "⡿  Reading file...\n",
        "────────────────────────────────────────\n",
        ">\n",
        "────────────────────────────────────────\n",
        "🟣 Agent: working | 🤖 Gemini 4 Carbon (High) | 📦 Project: herdr2\n",
        "█████░░░░░ 224.7K/1.0M (22.4%) | 224.7K↑ 583.0K↓ | auto\n",
        "█░░░░░░░░░ 95.6% rem | 3hr 30m | ████░░ 16.7% rem | 2d 16h\n"
    );
    let raw_delta = crate::im::formatting::extract_pty_delta(before_tui, after_tui_thinking, Some(long_prompt));
    let cleaned_delta = crate::im::formatting::clean_terminal_output(&raw_delta);
    assert!(
        cleaned_delta.is_empty(),
        "expected empty cleaned delta during TUI thinking, got leaked content:\n{cleaned_delta}"
    );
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

#[tokio::test]
async fn feishu_replies_always_include_agent_id_type_model_and_effort_and_handle_missing_fields() {
    use crate::acp::proto::AcpConfigOption;
    use crate::agents::NewAgent;
    use crate::terminals::NewTerminal;

    let root = crate::test_tmp().join(format!("h2h-{}", &crate::platform::random_hex()[..8]));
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
    let core = Core::start(paths, CoreInfo { id: "c1".into(), name: "box".into() }).unwrap();

    {
        let mut st = core.lock();
        // a1: ACP `claude` with live model + effort
        let aid1 = st
            .reg
            .create(
                NewAgent {
                    argv: vec!["claude-agent-acp".into()],
                    agent: Some("claude".into()),
                    cwd: root.display().to_string(),
                    keep: true,
                    ..Default::default()
                },
                10,
            )
            .unwrap();
        let a1 = st.reg.agents.get_mut(&aid1).unwrap();
        a1.model = Some("claude-sonnet-4-6".into());
        a1.config_options = vec![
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
                id: "reasoning_effort".into(),
                name: "Effort".into(),
                description: None,
                category: Some("thought_level".into()),
                kind: "select".into(),
                current_value: json!("high"),
                options: vec![],
                source: "config".into(),
            },
        ];

        // a2: Unrecognized agent with missing type, model, effort, and cwd -> must render `-`
        let _aid2 = st
            .reg
            .create(
                NewAgent { argv: vec!["mystery-runner".into()], cwd: String::new(), keep: true, ..Default::default() },
                20,
            )
            .unwrap();

        // t1: CLI `codex` with `--model gpt-5.4 -c model_reasoning_effort=xhigh`
        let _tid1 = st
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
                    cwd: root.display().to_string(),
                    cols: 120,
                    rows: 40,
                    keep: true,
                    ..Default::default()
                },
                30,
            )
            .unwrap();

        // Remote mirror terminal `ubuntu-wsl/t11w` (no CLI flags; model & embedded effort come from `agent.read` `session_meta`)
        let mut t_mirror = BTreeMap::new();
        t_mirror.insert(
            "ubuntu-wsl/t11w".into(),
            json!({
                "address": "ubuntu-wsl/t11w",
                "state": "live",
                "argv": ["/bin/zsh", "-li"],
                "foreground": { "pid": 99, "name": "antigravity", "argv": ["agy"], "cwd": "/work" }
            }),
        );
        st.terminal_mirrors.insert("m_wsl".into(), t_mirror);
    }

    let gw = MockFeishuGateway::new(true, false);
    let mut cfg = ImAccountConfig::new("feishu".into(), ImPlatformKind::Feishu, None);
    cfg.allow_from = vec!["ou_user".into()];
    cfg.changes_digest = false;
    cfg.max_message_chars = Some(300); // Small cap to verify multi-chunk replies attach header to EVERY chunk!
    let gw_dyn: Arc<dyn PlatformGateway> = gw.clone();
    let host = Arc::new(MockBridgeHost {
        paths: im_paths,
        cfg: cfg.clone(),
        gw: gw_dyn.clone(),
        active: Mutex::new(Some("a1".into())),
    });
    let bridge = ConversationBridge::new(core.clone(), host);

    // 1. ACP streaming (`on_agent_transcript`) + finalization (`finalize_turns_for_agent`)
    bridge.register_active_turn(&cfg, &gw_dyn, "oc_chat", "a1", 1).await;
    bridge.on_agent_transcript("a1", &json!({ "kind": "assistant", "text": "已完成接口重构。" })).await;
    bridge.finalize_turns_for_agent("a1", None).await;
    {
        let streams = gw.streams.lock().unwrap();
        assert_eq!(streams.len(), 1);
        let expected_a1_hdr = format!(
            "> 🤖 **Agent** `a1` ｜ **类型** `claude` ｜ **模型** `claude-sonnet-4-6` ｜ **思考强度** `high` ｜ **工作路径** `{}`",
            root.display()
        );
        let upd = streams[0].1.updates.lock().unwrap().clone();
        assert!(upd.first().is_some_and(|u| u.starts_with(expected_a1_hdr.as_str())), "{upd:?}");
        let fin = streams[0].1.finished.lock().unwrap().clone().unwrap();
        assert!(fin.starts_with(expected_a1_hdr.as_str()) && fin.contains("已完成接口重构。"), "{fin}");
    }

    // 2. CLI multi-chunk reply (`t1`) -> EVERY chunk carries the 5-field header!
    let long_body = (1..=18).map(|i| format!("- 第 {i} 项检查已完成，一切正常。")).collect::<Vec<_>>().join("\n");
    bridge
        .send_chunked_for_target(&cfg, &gw_dyn, "oc_chat", Some("t1"), &long_body, SendOpts::default())
        .await
        .unwrap();
    {
        let texts = gw.texts.lock().unwrap();
        assert!(texts.len() >= 2, "expected multi-chunk split, got {} chunk(s)", texts.len());
        let expected_t1_hdr = format!(
            "> 🤖 **Agent** `t1` ｜ **类型** `codex` ｜ **模型** `gpt-5.4` ｜ **思考强度** `xhigh` ｜ **工作路径** `{}`",
            root.display()
        );
        for (idx, (chunk_txt, _)) in texts.iter().enumerate() {
            assert!(chunk_txt.starts_with(expected_t1_hdr.as_str()), "chunk #{idx} missing header:\n{chunk_txt}");
        }
    }

    // 3. Remote WSL CLI (`ubuntu-wsl/t11w`) with `session_meta` from `agent.read` + missing-field fallback (`a2`)
    bridge.record_rpc_session_meta(
        "ubuntu-wsl/t11w",
        &json!({
            "session_meta": {
                "provider": "agy",
                "model": "gemini-4-carbon-medium"
            }
        }),
    );
    let remote_decorated = bridge.decorate_feishu_reply(&cfg, "ubuntu-wsl/t11w", "远程回复正文");
    assert_eq!(
        remote_decorated,
        "> 🤖 **Agent** `ubuntu-wsl/t11w` ｜ **类型** `agy` ｜ **模型** `gemini-4-carbon-medium` ｜ **思考强度** `medium` ｜ **工作路径** `/work`\n\n远程回复正文"
    );
    let sessions = bridge.collect_sessions();
    let remote_entry = sessions.iter().find(|s| s.address == "ubuntu-wsl/t11w").expect("remote agy entry");
    assert_eq!(remote_entry.agent_type.as_deref(), Some("agy"));
    assert_eq!(remote_entry.model.as_deref(), Some("gemini-4-carbon-medium"));
    assert_eq!(remote_entry.effort.as_deref(), Some("medium"));

    // Provider settings fallback (`~/.gemini/antigravity-cli/settings.json`) for brand-new `agy` sessions
    std::fs::create_dir_all(root.join(".gemini/antigravity-cli")).unwrap();
    std::fs::write(root.join(".gemini/antigravity-cli/settings.json"), r#"{"model":"Gemini 4 Carbon (Medium)"}"#)
        .unwrap();
    assert_eq!(
        super::discover_home_model_and_effort("agy", &root),
        (Some("gemini-4-carbon-medium".into()), Some("medium".into()))
    );

    let missing_decorated = bridge.decorate_feishu_reply(&cfg, "a2", "缺省元数据回复");
    assert_eq!(
        missing_decorated,
        "> 🤖 **Agent** `a2` ｜ **类型** `-` ｜ **模型** `-` ｜ **思考强度** `-` ｜ **工作路径** `-`\n\n缺省元数据回复"
    );

    // Updating an existing decorated body refreshes the header in-place without duplicating it!
    let refreshed = bridge.decorate_feishu_reply(&cfg, "ubuntu-wsl/t11w", &remote_decorated);
    assert_eq!(refreshed.matches("> 🤖 **Agent**").count(), 1, "{refreshed}");

    // Non-Feishu platforms remain untouched.
    let tg_cfg = ImAccountConfig::new("tg".into(), ImPlatformKind::Telegram, None);
    assert_eq!(bridge.decorate_feishu_reply(&tg_cfg, "a1", "hello telegram"), "hello telegram");

    drop(bridge);
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn feishu_never_drops_substantive_replies_on_system_wakeup_or_post_tool_status() {
    let sys_wakeup = "The following is a <SYSTEM_MESSAGE> not actually sent by the user. It is provided by the system as important information to pay attention to.\n\n<SYSTEM_MESSAGE>\nTask id \"t-1\" finished\n</SYSTEM_MESSAGE>";
    assert_eq!(crate::pty_transcript::strip_user_request_wrapper(sys_wakeup), "");

    let safety_retry = "Error: A response attempt was blocked by content safety filters: retry.\nRetries remaining: 3";
    assert_eq!(crate::pty_transcript::strip_user_request_wrapper(safety_retry), "");

    let entries = vec![
        Entry::User {
            turn: 1, from: None, text: "这样配合能省成本吗？".into(), attachments: vec![], ts_ms: 100
        },
        Entry::Assistant { turn: 1, text: "让我先看下文件：".into(), attachments: vec![], ts_ms: 110 },
        Entry::ToolCall {
            turn: 1,
            id: "tc1".into(),
            title: "Read status".into(),
            tool_kind: Some("read".into()),
            status: "completed".into(),
            detail: None,
            attachments: vec![],
            ts_ms: 120,
        },
        Entry::Assistant {
            turn: 1,
            text: "### 核心结论\n\n- 省掉主力模型的试错循环开销\n- 异构交叉审查反而提升交付质量".into(),
            attachments: vec![],
            ts_ms: 130,
        },
        // Background wakeup arrives in same turn, runs a tool call + 1-line status update:
        Entry::ToolCall {
            turn: 1,
            id: "tc2".into(),
            title: "h2 pair steer".into(),
            tool_kind: Some("execute".into()),
            status: "completed".into(),
            detail: None,
            attachments: vec![],
            ts_ms: 200,
        },
        Entry::Assistant {
            turn: 1,
            text: "副手已完成初版代码编写，正在跑单测。".into(),
            attachments: vec![],
            ts_ms: 210,
        },
    ];
    let delta = extract_transcript_delta(&entries, &TranscriptCursor::default());
    assert!(
        delta.assistant_text.contains("### 核心结论"),
        "substantive reply must never be wiped: {}",
        delta.assistant_text
    );
    assert!(
        delta.assistant_text.contains("副手已完成初版代码编写"),
        "followup note preserved too: {}",
        delta.assistant_text
    );
    assert!(
        !delta.assistant_text.contains("让我先看下文件"),
        "brief pre-tool chatter still stripped: {}",
        delta.assistant_text
    );
}

#[test]
fn cli_ask_question_tool_call_flows_into_structured_im_delta_and_blocked_preview() {
    let tmp = crate::test_tmp().join(format!("herdr-im-agy-q-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&tmp).unwrap();
    let path = tmp.join("transcript.jsonl");
    let pending_jsonl = format!(
        "{}\n{}\n",
        json!({"type":"USER_INPUT","created_at":"2026-12-11T02:00:00Z","content":"<USER_REQUEST>\n实现无绑定模式\n</USER_REQUEST>"}),
        json!({
            "type":"PLANNER_RESPONSE",
            "created_at":"2026-12-11T02:00:05Z",
            "tool_calls":[{
                "name":"ask_question",
                "args":{
                    "questions": r#"[{"is_multi_select":false,"options":["(Recommended) 默认支持无绑定","通过开关开启"],"question":"无绑定模式是否默认开启？"}]"#
                }
            }]
        }),
    );
    std::fs::write(&path, &pending_jsonl).unwrap();

    let (entries, _) = crate::pty_transcript::parse_agy_jsonl(&path);
    let delta = extract_transcript_delta(&entries, &TranscriptCursor::default());
    assert!(delta.has_deliverable(), "pending ask_question must be deliverable even with no assistant text");
    let q = delta.question_text.as_deref().expect("expected formatted question_text");
    assert!(q.contains("无绑定模式是否默认开启？"), "{q}");
    assert!(q.contains("1. (Recommended) 默认支持无绑定"), "{q}");
    assert_eq!(extract_latest_pending_question(&entries).as_deref(), Some(q));

    let cfg = ImAccountConfig::new("test".into(), crate::im::config::ImPlatformKind::Feishu, None);
    let blocked = (Some("question".to_string()), String::new());
    let preview =
        build_pty_stream_preview(&cfg, "t1", &delta, Some(&blocked), "", Duration::from_secs(3), false, false)
            .expect("blocked preview");
    assert!(preview.contains("正在等待交互提问"), "{preview}");
    assert!(preview.contains("无绑定模式是否默认开启？"), "{preview}");
    assert!(preview.contains("1. (Recommended) 默认支持无绑定"), "{preview}");

    // Once the user answers (`GENERIC` response arrives in agy transcript), the question is no longer pending.
    let answered_jsonl = format!(
        "{pending_jsonl}{}\n{}\n",
        json!({"type":"GENERIC","created_at":"2026-12-11T02:01:00Z","content":"A1: (Recommended) 默认支持无绑定"}),
        json!({"type":"PLANNER_RESPONSE","created_at":"2026-12-11T02:01:05Z","content":"好的，已按默认支持无绑定实现。"}),
    );
    std::fs::write(&path, &answered_jsonl).unwrap();
    let (entries2, _) = crate::pty_transcript::parse_agy_jsonl(&path);
    assert!(extract_latest_pending_question(&entries2).is_none());
    let delta2 = extract_transcript_delta(&entries2, &TranscriptCursor::default());
    assert!(delta2.question_text.is_none());
    assert!(delta2.assistant_text.contains("已按默认支持无绑定实现"));

    let _ = std::fs::remove_dir_all(&tmp);
}
