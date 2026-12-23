// Focused unit tests for adaptive semantic naming (`agent_digest`).

use super::*;

#[test]
fn entries_prefer_zh_does_not_flip_on_many_english_tool_calls() {
    let mut entries = vec![Entry::User {
        turn: 1,
        from: None,
        text: "帮我修复智能体清单名字总是变的问题".into(),
        attachments: vec![],
        ts_ms: 10,
    }];
    for i in 0..20 {
        entries.push(Entry::ToolCall {
            turn: 1,
            id: format!("tc-{i}"),
            title: format!("read_file src/module_{i}.rs"),
            tool_kind: Some("read".into()),
            status: "completed".into(),
            detail: None,
            attachments: vec![],
            ts_ms: 20 + i as u64,
        });
    }
    assert!(entries_prefer_zh(&entries), "20 English tool calls must not flip Chinese session to English");
}

#[test]
fn slash_commands_and_short_followups_are_treated_as_meta_prompts() {
    for meta in [
        "/compact",
        "/clear",
        "/status",
        "/model sonnet",
        "1",
        "2",
        "方案一",
        "选A",
        "好的，继续",
        "还是报错",
        "再跑一下单测",
        "提交并推送",
        "fix it",
        "still failing",
        "option 2",
    ] {
        assert!(is_followup_meta_prompt(meta), "expected meta prompt: {meta}");
    }
    assert!(!is_followup_meta_prompt("修复智能体清单命名频繁变动"));
    assert!(!is_followup_meta_prompt("/plan 修复侧边栏命名抖动"));
    assert_eq!(first_meaningful_line("/plan 修复侧边栏命名抖动").as_deref(), Some("修复侧边栏命名抖动"));
}

#[test]
fn title_intent_fp_stays_stable_across_tool_calls_status_and_meta_followups() {
    let base = vec![Entry::User {
        turn: 1,
        from: None,
        text: "修复登录接口超时重试逻辑".into(),
        attachments: vec![],
        ts_ms: 10,
    }];
    let d1 = build_deterministic_acp_digest("working", 1, None, &base, None, true);
    assert!(d1.from_transcript);
    assert!(!d1.title_intent_fp.is_empty());

    let mut with_tools_and_meta = base;
    with_tools_and_meta.push(Entry::ToolCall {
        turn: 1,
        id: "tc1".into(),
        title: "cargo test --locked".into(),
        tool_kind: Some("execute".into()),
        status: "completed".into(),
        detail: None,
        attachments: vec![],
        ts_ms: 20,
    });
    with_tools_and_meta.push(Entry::Assistant {
        turn: 1,
        text: "已修改重试超时并跑过测试".into(),
        attachments: vec![],
        ts_ms: 30,
    });
    with_tools_and_meta.push(Entry::User {
        turn: 2,
        from: None,
        text: "编译安装最新版".into(),
        attachments: vec![],
        ts_ms: 40,
    });
    with_tools_and_meta.push(Entry::User {
        turn: 3,
        from: None,
        text: "/compact".into(),
        attachments: vec![],
        ts_ms: 50,
    });
    let d2 = build_deterministic_acp_digest("idle", 3, None, &with_tools_and_meta, Some("修复登录超时"), true);
    assert_eq!(d1.title_intent_fp, d2.title_intent_fp, "tools/status/meta followups must not change intent fp");

    let mut new_topic = with_tools_and_meta;
    new_topic.push(Entry::User {
        turn: 4,
        from: None,
        text: "重构右侧文件树搜索高亮".into(),
        attachments: vec![],
        ts_ms: 60,
    });
    let d3 = build_deterministic_acp_digest("working", 4, None, &new_topic, Some("修复登录超时"), true);
    assert_ne!(d1.title_intent_fp, d3.title_intent_fp, "new substantive user turn must advance intent fp");
}

#[test]
fn sanitize_and_osc_title_filter_transient_status_and_tool_names() {
    for bad in ["Thinking...", "Working", "空闲中", "等待输入", "Claude Code", "/compact", "cargo", "node"] {
        assert_eq!(sanitize_semantic_title(Some(bad), Some("claude")), None, "must reject noisy title: {bad}");
        assert_eq!(clean_telling_osc_title(Some(bad), Some("claude")), None, "must reject noisy osc: {bad}");
    }
    assert_eq!(sanitize_semantic_title(Some("修复侧边栏命名"), Some("claude")).as_deref(), Some("修复侧边栏命名"));
    assert_eq!(
        clean_telling_osc_title(Some("✳ 修复左侧名称同步"), Some("claude")).as_deref(),
        Some("修复左侧名称同步")
    );
}

#[test]
fn strips_handoff_envelope_from_user_prompt_before_extracting_title() {
    let entries = vec![Entry::User {
        turn: 1,
        from: None,
        text:
            "<herdr2-handoff kind=\"handoff\" from=\"a1\">\nmeta block\n</herdr2-handoff>\n\n排查智能体名字不准的问题"
                .into(),
        attachments: vec![],
        ts_ms: 10,
    }];
    let d = build_deterministic_acp_digest("working", 1, None, &entries, None, true);
    assert_eq!(d.semantic_title.as_deref(), Some("排查智能体名字不准的问题"));
}

#[test]
fn rejects_startup_boilerplate_missing_auto_names_and_strips_program_prefix() {
    for bad in [
        "会话启动",
        "启动会话",
        "session start",
        "session started",
        "starting session",
        "Claude Code 会话启动",
        "Antigravity CLI session start",
        "gemini",
        "Gemini CLI",
        "Qwen Code",
        "GitHub Copilot",
        "Antigravity CLI",
        "TRAE CLI",
    ] {
        assert_eq!(sanitize_semantic_title(Some(bad), None), None, "must reject boilerplate/auto title: {bad}");
        assert_eq!(clean_telling_osc_title(Some(bad), None), None, "must reject boilerplate/auto osc: {bad}");
    }
    assert_eq!(sanitize_semantic_title(Some("修复登录超时"), Some("claude")).as_deref(), Some("修复登录超时"));
    assert_eq!(
        clean_telling_osc_title(Some("Antigravity CLI · Android 图形渲染专题完善与规划"), Some("agy")).as_deref(),
        Some("Android 图形渲染专题完善与规划")
    );
    assert_eq!(clean_telling_osc_title(Some("Antigravity CLI - 修复登录"), Some("agy")).as_deref(), Some("修复登录"));
}

#[test]
fn screen_digest_prefers_status_title_and_unlocks_by_turn() {
    let d_status = build_deterministic_screen_digest_with_signals(
        "screen content",
        None,
        None,
        Some("Antigravity CLI · 修复登录"),
        Some("agy"),
        2,
    );
    assert_eq!(d_status.semantic_title.as_deref(), Some("修复登录"));
    assert!(d_status.title_intent_fp.starts_with("status:"));

    // Telling live OSC title still outranks status title.
    let d_live = build_deterministic_screen_digest_with_signals(
        "screen content",
        None,
        Some("✳ 修复左侧名称同步"),
        Some("其他任务"),
        Some("claude"),
        1,
    );
    assert_eq!(d_live.semantic_title.as_deref(), Some("修复左侧名称同步"));
    assert!(d_live.title_intent_fp.starts_with("osc:"));

    // Without a telling OSC/status title, turn>0 anchors per turn and turn==0 stays screen:init.
    let d_t1 = build_deterministic_screen_digest_with_signals("logs", None, None, None, Some("opencode"), 1);
    let d_t2 = build_deterministic_screen_digest_with_signals("logs", None, None, None, Some("opencode"), 2);
    assert_eq!(d_t1.title_intent_fp, "screen:turn:1");
    assert_eq!(d_t2.title_intent_fp, "screen:turn:2");
    assert_ne!(d_t1.title_intent_fp, d_t2.title_intent_fp);
    let d_t0a = build_deterministic_screen_digest_with_signals("logs a", None, None, None, Some("opencode"), 0);
    let d_t0b = build_deterministic_screen_digest_with_signals("logs b", None, None, None, Some("opencode"), 0);
    assert_eq!(d_t0a.title_intent_fp, "screen:init");
    assert_eq!(d_t0b.title_intent_fp, "screen:init");

    // Stale boilerplate existing_title is dropped instead of being carried forward.
    let d_boiler = build_deterministic_screen_digest_with_signals(
        "logs",
        Some("Claude Code 会话启动"),
        None,
        None,
        Some("claude"),
        0,
    );
    assert_eq!(d_boiler.semantic_title, None);
}
