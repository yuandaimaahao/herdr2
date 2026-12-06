use super::pty_watch_tests::{
    MockBridgeHost, MockFeishuGateway, RecordedStream, SharedStreamHandle, start_core_with_inproc_holder,
};
use super::*;
use crate::api::CoreInfo;
use crate::im::config::ImPlatformKind;
use crate::paths::Paths;

const HDR: &str =
    "> 🤖 **Agent** `t1` ｜ **类型** `agy` ｜ **模型** `m` ｜ **思考强度** `high` ｜ **工作路径** `/w`\n\n";

fn streaming_feedback(watch_id: u64, rec: &Arc<RecordedStream>, last_rendered: String) -> InitialPtyFeedback {
    InitialPtyFeedback {
        watch_id,
        cancel: Arc::new(AtomicBool::new(false)),
        stream: Some(Box::new(SharedStreamHandle(Arc::clone(rec)))),
        reply_opts: SendOpts::default(),
        used_reply_to: false,
        last_rendered,
    }
}

fn scratch_core_paths(tag: &str) -> (crate::paths::Paths, std::path::PathBuf) {
    let root = crate::test_tmp().join(format!("{tag}-{}", &crate::platform::random_hex()[..8]));
    let cfg_dir = root.join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let paths = Paths {
        socket: root.join("c.sock"),
        holder_socket: root.join("h.sock"),
        state: root.join("state"),
        config: cfg_dir.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    (paths, root)
}

/// Unit checks: rendered-body extraction/merging and turn-scoped transcript delta extraction —
/// the core primitives behind "already-received Feishu card text is never erased or overwritten".
#[test]
fn rendered_body_preservation_and_turn_scoping_unit_checks() {
    // ---- extract_rendered_core_body: real pre-tool reply survives header + activity suffix.
    let rendered = format!("{HDR}已定位到原因，正在修改配置文件并验证。\n\n> _⚙️ 正在处理：读取配置_");
    assert_eq!(
        extract_rendered_core_body(&rendered).as_deref(),
        Some("已定位到原因，正在修改配置文件并验证。"),
        "{rendered}"
    );
    // Blocked-notice suffix is transient too.
    let blocked = format!("{HDR}回答正文。\n\n> ⚠️ **`t1` 正在等待权限确认**");
    assert_eq!(extract_rendered_core_body(&blocked).as_deref(), Some("回答正文。"), "{blocked}");
    // Placeholders and raw-shell previews never count as real content.
    assert_eq!(extract_rendered_core_body(&format!("{HDR}> ⏳ **CLI `t1` 正在思考执行中…**")), None);
    assert_eq!(extract_rendered_core_body(&format!("{HDR}> _⚙️ 正在处理：x_")), None);
    assert_eq!(extract_rendered_core_body(&format!("{HDR}> ⚠️ **`t1` 正在等待权限确认**")), None);
    assert_eq!(extract_rendered_core_body("```terminal\nStep 1: scanning\n```\n\n> ⏳ _CLI `t1` 正在输出…_"), None);
    assert_eq!(extract_rendered_core_body(""), None);

    // ---- merge_preserving_rendered_body: placeholders, cancellations, and no-output fallbacks
    // keep the rendered core; dropped-core finals append below a separator; growth wins as-is.
    assert_eq!(
        merge_preserving_rendered_body(&rendered, "修改完成。"),
        "已定位到原因，正在修改配置文件并验证。\n\n---\n\n修改完成。"
    );
    assert_eq!(
        merge_preserving_rendered_body(&rendered, "✓ [t1] 执行完成（无新增文本输出）。"),
        "已定位到原因，正在修改配置文件并验证。"
    );
    assert_eq!(
        merge_preserving_rendered_body(&rendered, "本轮执行已完成（无文本输出）。"),
        "已定位到原因，正在修改配置文件并验证。"
    );
    assert_eq!(
        merge_preserving_rendered_body(&rendered, "ℹ️ 已收到后续新消息，已切换到最新回复。"),
        "已定位到原因，正在修改配置文件并验证。"
    );
    assert_eq!(
        merge_preserving_rendered_body(&rendered, "✓ 已投递给 `t1`（暂无新增输出）。"),
        "已定位到原因，正在修改配置文件并验证。"
    );
    assert_eq!(merge_preserving_rendered_body(&rendered, "  "), "已定位到原因，正在修改配置文件并验证。");
    assert_eq!(
        merge_preserving_rendered_body(&rendered, "> ⚠️ **`t1` 正在等待权限确认**"),
        "已定位到原因，正在修改配置文件并验证。\n\n> ⚠️ **`t1` 正在等待权限确认**"
    );
    let grown = format!("{HDR}已定位到原因，正在修改配置文件并验证。\n\n修改完成，配置已生效。");
    assert_eq!(merge_preserving_rendered_body(&rendered, &grown), grown);
    assert_eq!(
        merge_preserving_rendered_body(&format!("{HDR}> ⏳ **CLI `t1` 正在思考执行中…**"), "最终回复"),
        "最终回复"
    );

    // ---- extract_transcript_delta_for_turn: Turn #3 arriving mid-watch can neither wipe
    // Turn #2's answer nor leak its reply into Turn #2's card, and vice versa.
    let entries = vec![
        Entry::User { turn: 1, from: None, text: "历史问题".into(), attachments: vec![], ts_ms: 100 },
        Entry::Assistant { turn: 1, text: "历史回答。".into(), attachments: vec![], ts_ms: 150 },
        Entry::User { turn: 2, from: None, text: "问题一".into(), attachments: vec![], ts_ms: 1_000 },
        Entry::Assistant {
            turn: 2,
            text: "已定位到原因，正在修改配置文件并验证。".into(),
            attachments: vec![],
            ts_ms: 1_100,
        },
        Entry::ToolCall {
            turn: 2,
            id: "tc1".into(),
            title: "写配置".into(),
            tool_kind: None,
            status: "completed".into(),
            detail: None,
            attachments: vec![],
            ts_ms: 1_200,
        },
        Entry::User { turn: 3, from: None, text: "问题二".into(), attachments: vec![], ts_ms: 5_000 },
        Entry::Assistant {
            turn: 3, text: "这是第二个问题的回答。".into(), attachments: vec![], ts_ms: 5_100
        },
    ];
    let cursor = TranscriptCursor::from_entries(&entries);
    // Legacy whole-snapshot extraction with an empty cursor jumps to the newest turn (the
    // wiped/leaked behavior that turn-scoping exists to fix):
    assert_eq!(
        extract_transcript_delta(&entries, &TranscriptCursor::default()).assistant_text,
        "这是第二个问题的回答。"
    );
    // Watcher #2 (`before_user_count == 1`, baseline before its own turn) stays strictly inside it:
    let cursor1 = TranscriptCursor::from_entries(&entries[..2]);
    let d1 = extract_transcript_delta_for_turn(&entries, &cursor1, Some(1));
    assert_eq!(d1.assistant_text, "已定位到原因，正在修改配置文件并验证。");
    assert!(d1.awaiting_post_tool, "tool call from turn 2 stays in scope");
    assert!(!d1.assistant_text.contains("第二个问题"), "no turn 3 contamination");
    // Watcher #3 (`before_user_count == 2`) sees only its own turn:
    let cursor3 = TranscriptCursor::from_entries(&entries[..5]);
    let d2 = extract_transcript_delta_for_turn(&entries, &cursor3, Some(2));
    assert_eq!(d2.assistant_text, "这是第二个问题的回答。");
    assert!(!d2.assistant_text.contains("已定位到原因"), "no earlier-turn contamination");

    // Cursor commit scoping: watcher #2 never advances `pty_cursors` past turn 3's user boundary.
    let (scoped1, floor1) = scope_entries_to_watcher_turn(&entries, 1);
    assert_eq!(floor1, Some(2), "floor is watcher #2's own Entry::User index");
    let c1 = TranscriptCursor::from_entries(scoped1);
    assert_eq!(c1.last_ts_ms, 1_200, "cursor stops before turn 3 begins");
    assert_eq!(c1.disk_turn, 2, "cursor turn never reaches the follow-up turn");
    let (scoped2, floor2) = scope_entries_to_watcher_turn(&entries, 2);
    assert_eq!(floor2, Some(5), "floor is watcher #3's own Entry::User index");
    assert_eq!(TranscriptCursor::from_entries(scoped2), cursor);

    // Own `Entry::User` not yet flushed to JSONL (`len == before_user_count`): whole snapshot
    // floored at the latest genuine user turn, with the baseline cursor skipping old entries.
    let base = vec![
        Entry::User { turn: 1, from: None, text: "排队问题".into(), attachments: vec![], ts_ms: 100 },
        Entry::Assistant { turn: 1, text: "历史回答。".into(), attachments: vec![], ts_ms: 150 },
    ];
    let mut pending = base.clone();
    pending.push(Entry::Assistant { turn: 2, text: "新回复正文。".into(), attachments: vec![], ts_ms: 1_100 });
    let d_pending = extract_transcript_delta_for_turn(&pending, &TranscriptCursor::from_entries(&base), Some(1));
    assert_eq!(d_pending.assistant_text, "新回复正文。");

    // `len < before_user_count` (post-compaction truncation): legacy recovery path still works.
    let pre_compact: Vec<Entry> = (1..=5)
        .flat_map(|t| {
            vec![
                Entry::User { turn: t, from: None, text: format!("q{t}"), attachments: vec![], ts_ms: t * 100 },
                Entry::Assistant { turn: t, text: format!("a{t}"), attachments: vec![], ts_ms: t * 100 + 50 },
            ]
        })
        .collect();
    let compacted_cursor = TranscriptCursor::from_entries(&pre_compact);
    let post_compact = vec![
        Entry::User { turn: 1, from: None, text: "压缩后问题".into(), attachments: vec![], ts_ms: 700 },
        Entry::Assistant { turn: 1, text: "压缩后回答。".into(), attachments: vec![], ts_ms: 800 },
    ];
    let d_compact = extract_transcript_delta_for_turn(&post_compact, &compacted_cursor, Some(5));
    assert_eq!(d_compact.assistant_text, "压缩后回答。", "post-compaction recovery unchanged");
    assert_eq!(d_compact, extract_transcript_delta(&post_compact, &compacted_cursor));
}

/// PTY streaming card scenarios: a `finish` after tool calls keeps the short pre-tool reply,
/// and canceling a watcher (follow-up message in Feishu) seals Card #1 with its full answer.
#[tokio::test]
async fn pty_stream_finish_and_cancel_preserve_already_rendered_reply() {
    let (paths, root) = scratch_core_paths("h2sp");
    let im_paths = ImPaths::from_paths(&paths);
    im_paths.ensure_dirs().unwrap();
    let core = start_core_with_inproc_holder(paths);

    let gw = MockFeishuGateway::new(true, false);
    let mut cfg = ImAccountConfig::new("feishu".into(), ImPlatformKind::Feishu, Some("Bot".into()));
    cfg.changes_digest = false;
    let gw_dyn: Arc<dyn PlatformGateway> = gw.clone();
    let host = MockBridgeHost::new(im_paths, cfg.clone(), gw_dyn.clone(), Some("t1".into()));
    let bridge = ConversationBridge::new(core.clone(), host);

    // ---- Scenario 1: post-tool follow-up text must not remove the short pre-tool reply that
    // Card #1 already rendered (<120 chars, 1 line — below the substantive-preserve threshold).
    let rec1 = Arc::new(RecordedStream::default());
    let mut feedback = streaming_feedback(
        0,
        &rec1,
        bridge.decorate_feishu_reply(&cfg, "t1", "已定位到原因，正在修改配置文件并验证。\n\n> _⚙️ 正在处理：读取配置_"),
    );
    let delta = PtyTranscriptDelta { assistant_text: "修改完成。".into(), ..Default::default() };
    let delivered = bridge
        .deliver_pty_structured_reply(
            &cfg,
            &gw_dyn,
            "oc_chat",
            "t1",
            None,
            delta,
            None,
            Some(&mut feedback),
            SendOpts::default(),
        )
        .await;
    assert!(delivered);
    let fin1 = rec1.finished.lock().unwrap().clone().expect("card finished");
    assert!(
        fin1.contains("已定位到原因，正在修改配置文件并验证。") && fin1.contains("修改完成。"),
        "both the pre-tool reply and the post-tool text must survive: {fin1}"
    );
    assert!(fin1.contains("---"), "dropped-core follow-up is separated: {fin1}");
    assert!(!fin1.contains("正在处理：读取配置"), "transient tool activity must be stripped: {fin1}");
    assert_eq!(fin1.matches("> 🤖 **Agent**").count(), 1, "exactly one header: {fin1}");

    // ---- Scenario 3: Message #2 cancels watcher #1 while Card #1 already displayed Answer #1 —
    // Card #1 seals with the full answer, never the "follow-up received" notice.
    let rec2 = Arc::new(RecordedStream::default());
    let canceled = streaming_feedback(
        1,
        &rec2,
        bridge.decorate_feishu_reply(&cfg, "t1", "### 第一个问题的完整回答\n\n- 结论一\n- 结论二"),
    );
    bridge.cancel_pty_turn_feedback(&cfg, &gw_dyn, "oc_chat", "t1", canceled, &PtyTranscriptDelta::default()).await;
    let fin2 = rec2.finished.lock().unwrap().clone().expect("canceled card sealed");
    assert!(
        fin2.contains("### 第一个问题的完整回答") && fin2.contains("结论二"),
        "full Answer #1 must survive cancellation: {fin2}"
    );
    assert!(!fin2.contains("已收到后续新消息"), "cancel notice must not wipe rendered answer: {fin2}");

    // A card that never rendered real content still gets the follow-up notice on cancel.
    let rec3 = Arc::new(RecordedStream::default());
    let empty =
        streaming_feedback(2, &rec3, bridge.decorate_feishu_reply(&cfg, "t1", "> ⏳ **CLI `t1` 正在思考执行中…**"));
    bridge.cancel_pty_turn_feedback(&cfg, &gw_dyn, "oc_chat", "t1", empty, &PtyTranscriptDelta::default()).await;
    let fin3 = rec3.finished.lock().unwrap().clone().expect("notice card sealed");
    assert!(fin3.contains("已收到后续新消息"), "{fin3}");

    drop(bridge);
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

/// ACP displacement: Message #2 while Turn #1 holds an open streaming card seals Card #1 with
/// its already-streamed text (never dropped), and Turn #2 opens an independent Card #2.
#[tokio::test]
async fn displaced_acp_turn_seals_its_card_and_replacement_streams_fresh() {
    let (paths, root) = scratch_core_paths("h2sa");
    let im_paths = ImPaths::from_paths(&paths);
    im_paths.ensure_dirs().unwrap();
    let core = Core::start(paths, CoreInfo { id: "c1".into(), name: "box".into() }).unwrap();

    let gw = MockFeishuGateway::new(true, false);
    let cfg = ImAccountConfig::new("feishu".into(), ImPlatformKind::Feishu, None);
    let gw_dyn: Arc<dyn PlatformGateway> = gw.clone();
    let host = MockBridgeHost::new(im_paths, cfg.clone(), gw_dyn.clone(), Some("a1".into()));
    let bridge = ConversationBridge::new(core.clone(), host);

    // Turn #1 registers and streams Answer #1 into Card #1.
    bridge.register_active_turn(&cfg, &gw_dyn, "oc_chat", "a1", 1).await;
    bridge.on_agent_transcript("a1", &json!({ "kind": "assistant", "text": "第一个问题的完整回答。" })).await;
    let rec1 = Arc::clone(&gw.streams.lock().unwrap()[0].1);
    assert!(rec1.finished.lock().unwrap().is_none(), "card 1 still live before displacement");
    assert!(
        rec1.updates.lock().unwrap().iter().any(|u| u.contains("第一个问题的完整回答")),
        "answer 1 was streamed: {:?}",
        rec1.updates.lock().unwrap()
    );

    // Message #2 displaces Turn #1: Card #1 is sealed with Answer #1 intact.
    bridge.register_active_turn(&cfg, &gw_dyn, "oc_chat", "a1", 1).await;
    let sealed = rec1.finished.lock().unwrap().clone().expect("displaced card must be sealed");
    assert!(sealed.contains("第一个问题的完整回答"), "{sealed}");
    assert!(!sealed.contains("已收到后续新消息"), "rendered answer survives displacement: {sealed}");

    // Turn #2 opens its own card; its stream work attaches to turn 2, never the sealed card 1.
    bridge.on_agent_transcript("a1", &json!({ "kind": "assistant", "text": "第二个问题的独立回答。" })).await;
    {
        let streams = gw.streams.lock().unwrap();
        assert_eq!(streams.len(), 2, "replacement turn opens its own card");
        assert!(streams[1].1.updates.lock().unwrap().iter().any(|u| u.contains("第二个问题的独立回答")));
    }
    bridge.finalize_turns_for_agent("a1", None).await;
    let fin2 = gw.streams.lock().unwrap()[1].1.finished.lock().unwrap().clone().expect("turn 2 finalized");
    assert!(fin2.contains("第二个问题的独立回答"), "{fin2}");
    assert!(!fin2.contains("第一个问题"), "card 2 must not carry turn 1 text: {fin2}");
    assert_eq!(rec1.finished.lock().unwrap().as_deref().map(|s| s.contains("第一个问题的完整回答")), Some(true));

    drop(bridge);
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}
