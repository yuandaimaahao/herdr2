use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

fn tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = crate::test_tmp().join(format!("herdr2-pty-transcript-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn parses_iso_timestamps() {
    assert_eq!(parse_ts_ms("2026-11-17T10:00:00.250Z"), 1_794_909_600_250);
    assert_eq!(parse_ts_ms("2026-11-17T18:00:00+08:00"), 1_794_909_600_000);
    assert_eq!(parse_ts_ms("1700000000123"), 1_700_000_000_123);
}

#[test]
fn known_session_id_prefers_live_probe_and_saved_cli_over_stale_argv() {
    use crate::terminals::SavedCliResume;

    let old = "11111111-2222-3333-4444-555555555555";
    let new = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let saved = |kind: &str, sid: Option<&str>| {
        Some(SavedCliResume {
            kind: kind.into(),
            session_id: sid.map(str::to_string),
            transcript_path: None,
            cli_argv: vec![kind.into()],
            wrapper_shell: None,
        })
    };
    let terminal = |pid: i32, fg_argv: Vec<String>, saved_cli: Option<SavedCliResume>| {
        serde_json::from_value::<Terminal>(serde_json::json!({
            "address": "t1",
            "labels": {},
            "argv": ["zsh"],
            "cwd": "/repo",
            "state": "live",
            "created_ms": 0,
            "screen": "",
            "cols": 80,
            "rows": 24,
            "foreground": { "pid": pid, "name": "agy", "argv": fg_argv, "cwd": "/repo" },
            "saved_cli": saved_cli,
        }))
        .unwrap()
    };

    // Runtime-updated `saved_cli` wins over the stale `--conversation <old>` startup flag
    // (probe on a nonexistent pid is `Unavailable` and falls through to `saved_cli`).
    let t = terminal(2147483000, vec!["agy".into(), "--conversation".into(), old.into()], saved("agy", Some(new)));
    assert_eq!(terminal_known_session_id(&t, Some("agy")).as_deref(), Some(new));

    // Non-agy CLIs: a hook-updated `saved_cli.session_id` also beats `--resume <old>` argv.
    let t = terminal(2147483000, vec!["claude".into(), "--resume".into(), old.into()], saved("claude", Some(new)));
    assert_eq!(terminal_known_session_id(&t, Some("claude")).as_deref(), Some(new));

    // Probe `Unavailable` falls through to the argv fallback when `saved_cli` was cleared.
    let t = terminal(2147483000, vec!["agy".into(), "--conversation".into(), old.into()], saved("agy", None));
    assert_eq!(terminal_known_session_id(&t, Some("agy")).as_deref(), Some(old));

    // A live agy process holding no conversation lock (in-process `/clear`) must NOT fall
    // back to the stale startup `--conversation` flag.
    #[cfg(target_os = "linux")]
    {
        let Ok(mut child) = std::process::Command::new("/bin/bash").arg("-c").arg("exec -a agy sleep 30").spawn()
        else {
            return; // no bash on this box: the portable cases above already ran
        };
        std::thread::sleep(std::time::Duration::from_millis(150));
        let pid = i32::try_from(child.id()).unwrap();
        let t = terminal(pid, vec!["agy".into(), "--conversation".into(), old.into()], saved("agy", None));
        assert_eq!(
            terminal_known_session_id(&t, Some("agy")),
            None,
            "IdleNoLock must not fall back to the stale argv session ID"
        );
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[test]
fn resolve_pinned_session_id_prefers_live_agy_probe_over_stale_checkpoint_sid() {
    let old = "11111111-2222-3333-4444-555555555555";
    let new = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let acp = "99999999-8888-7777-6666-555555555555";
    let acp_sids = HashSet::from([acp.to_string()]);

    // Live agy lock wins over stale checkpoint `cli_session_id` after in-process `/clear` or `/new`.
    let got = resolve_pinned_session_id(
        true,
        Some(ProcAgyProbe::Locked(new.to_string())),
        Some(old),
        || panic!("fallback should not run when agy probe is Locked"),
        &acp_sids,
    );
    assert_eq!(got.as_deref(), Some(new));

    // Live agy process holding no lock (`IdleNoLock`) must not resurrect stale checkpoint or fallback IDs.
    let got = resolve_pinned_session_id(
        true,
        Some(ProcAgyProbe::IdleNoLock),
        Some(old),
        || panic!("fallback should not run when agy probe is IdleNoLock"),
        &acp_sids,
    );
    assert_eq!(got, None);

    // When agy probe is `Unavailable`, fall back to valid checkpoint sid, then terminal known sid.
    let got = resolve_pinned_session_id(
        true,
        Some(ProcAgyProbe::Unavailable),
        Some(old),
        || Some(new.to_string()),
        &acp_sids,
    );
    assert_eq!(got.as_deref(), Some(old));

    let got =
        resolve_pinned_session_id(true, Some(ProcAgyProbe::Unavailable), None, || Some(new.to_string()), &acp_sids);
    assert_eq!(got.as_deref(), Some(new));

    // ACP-owned session IDs are excluded even when probed.
    let got = resolve_pinned_session_id(
        true,
        Some(ProcAgyProbe::Locked(acp.to_string())),
        Some(old),
        || Some(old.to_string()),
        &acp_sids,
    );
    assert_eq!(got, None);

    // Non-agy CLIs keep checkpoint sid priority over fallback.
    let got = resolve_pinned_session_id(false, None, Some("claude-cp"), || Some("claude-argv".into()), &acp_sids);
    assert_eq!(got.as_deref(), Some("claude-cp"));
}

#[test]
fn extracts_claude_code_jsonl_session() {
    let root = tmp_dir("claude");
    let project = "/tmp/my/repo";
    let proj_dir = root.join("projects").join(claude_slug(project));
    fs::create_dir_all(&proj_dir).unwrap();
    let session = proj_dir.join("11111111-2222-3333-4444-555555555555.jsonl");
    let lines = [
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "permissionMode": "bypassPermissions",
            "timestamp": "2026-11-17T10:00:00.000Z",
            "message": { "role": "user", "content": "<local-command-caveat>ignore</local-command-caveat>" }
        }),
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "timestamp": "2026-11-17T10:00:01.000Z",
            "message": { "role": "user", "content": "<system-reminder>ctx</system-reminder>Inspect main.rs" }
        }),
        serde_json::json!({
            "type": "assistant",
            "cwd": project,
            "timestamp": "2026-11-17T10:00:02.000Z",
            "message": {
                "role": "assistant",
                "model": "claude-sonnet-4-5",
                "usage": { "input_tokens": 1200, "cache_read_input_tokens": 26800 },
                "content": [
                    { "type": "thinking", "thinking": "Let me read the file." },
                    { "type": "tool_use", "id": "tu-1", "name": "Read", "input": { "file_path": "src/main.rs" } },
                    { "type": "tool_use", "id": "tu-2", "name": "TodoWrite", "input": { "todos": [{"content": "Check code", "status": "completed"}] } }
                ]
            }
        }),
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "timestamp": "2026-11-17T10:00:03.000Z",
            "message": {
                "role": "user",
                "content": [
                    { "type": "tool_result", "tool_use_id": "tu-1", "is_error": false, "content": "fn main() {}" }
                ]
            }
        }),
        serde_json::json!({
            "type": "assistant",
            "cwd": project,
            "timestamp": "2026-11-17T10:00:04.000Z",
            "message": {
                "role": "assistant",
                "model": "claude-sonnet-4-5",
                "content": [{ "type": "text", "text": "All good." }]
            }
        }),
    ];
    fs::write(&session, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let snap = PtySnapshot {
        cwd: project.to_string(),
        started_ms: parse_ts_ms("2026-11-17T10:00:00.000Z"),
        agent_hint: Some("claude".into()),
        sent_prompts: Vec::new(),
        turn: 1,
        resumed: false,
        fg_pid: None,
        ..Default::default()
    };
    let (entries, meta) = extract_transcript_with_home(&snap, &root, Some(&root), None);
    assert_eq!(entries.len(), 5);
    assert!(matches!(&entries[0], Entry::User { text, turn: 1, .. } if text == "Inspect main.rs"));
    assert!(matches!(&entries[1], Entry::Thought { text, .. } if text == "Let me read the file."));
    assert!(
        matches!(&entries[2], Entry::ToolCall { title, tool_kind, status, detail, .. } if title == "Read src/main.rs" && tool_kind.as_deref() == Some("read") && status == "completed" && detail.as_deref() == Some("fn main() {}"))
    );
    assert!(matches!(&entries[3], Entry::Plan { items, .. } if items == &vec!["[x] Check code".to_string()]));
    assert!(matches!(&entries[4], Entry::Assistant { text, .. } if text == "All good."));
    let meta = meta.expect("expected Claude session metadata");
    assert_eq!(meta.model.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(meta.mode.as_deref(), Some("dangerously-skip-permissions"));
    assert_eq!(meta.context_usage, Some(AcpContextUsage { used: 28000, size: 200_000 }));
    fs::remove_dir_all(root).ok();
}

#[test]
fn claude_jsonl_detects_1m_and_500k_context_window_from_betas_and_cost_state() {
    assert_eq!(parse_context_window_from_model_name("group/deepseek-v4.1-flash[1m]"), Some(1_000_000));
    assert_eq!(parse_context_window_from_model_name("cursor/grok-4.7@500k"), Some(500_000));
    assert_eq!(parse_context_window_from_model_name("claude-sonnet-4-5"), None);

    let root = tmp_dir("claude-1m");
    let file = root.join("sess.jsonl");
    let lines = [
        serde_json::json!({
            "type": "api-request",
            "params": { "model": "group/deepseek-v4.1-flash", "betas": ["claude-code-20250219", "context-1m-2025-08-07"] }
        }),
        serde_json::json!({
            "type": "assistant",
            "message": {
                "model": "group/deepseek-v4.1-flash",
                "usage": { "input_tokens": 109527, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0 },
                "content": [{ "type": "text", "text": "ok" }]
            }
        }),
    ];
    fs::write(&file, lines.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    let (_, meta) = parse_claude_jsonl(&file);
    assert_eq!(meta.context_usage, Some(AcpContextUsage { used: 109_527, size: 1_000_000 }));

    // Also verify `cost-state` modelUsage `@500k` suffix overrides default 200k.
    let file2 = root.join("sess500k.jsonl");
    let lines2 = [
        serde_json::json!({
            "type": "assistant",
            "message": {
                "model": "cursor/grok-4.7",
                "usage": { "input_tokens": 50000 },
                "content": [{ "type": "text", "text": "hi" }]
            }
        }),
        serde_json::json!({
            "type": "cost-state",
            "modelUsage": { "cursor/grok-4.7@500k": { "inputTokens": 50000 } }
        }),
    ];
    fs::write(&file2, lines2.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    let (_, meta2) = parse_claude_jsonl(&file2);
    assert_eq!(meta2.context_usage, Some(AcpContextUsage { used: 50_000, size: 500_000 }));

    fs::remove_dir_all(root).ok();
}

#[test]
fn claude_jsonl_updates_model_and_context_window_after_slash_model_switch() {
    let settings = serde_json::json!({
        "modelPicker": {
            "options": [
                { "model": "group/deepseek-v4.1-flash[1m]", "label": "deepseek-v4.1-flash · routing group" },
                { "model": "codex/gpt-6.1-sol", "label": "GPT-6.1-Sol · Codex" },
                { "model": "cursor/grok-4.7@500k", "label": "Grok 4.7 @ 500k · Cursor" }
            ]
        }
    });

    let root = tmp_dir("claude-model-switch");
    let file = root.join("sess.jsonl");

    // Turn 1 used a 1M model, then user switched via `/model` to Grok 4.7 @ 500k.
    let lines_500k = [
        serde_json::json!({
            "type": "api-request",
            "params": { "model": "group/deepseek-v4.1-flash", "betas": ["context-1m-2025-08-07"] }
        }),
        serde_json::json!({
            "type": "assistant",
            "message": {
                "model": "group/deepseek-v4.1-flash",
                "usage": { "input_tokens": 33307 },
                "content": [{ "type": "text", "text": "hello" }]
            }
        }),
        serde_json::json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": "<local-command-stdout>Set model to `Grok 4.7 @ 500k · Cursor` and saved as your default for new sessions</local-command-stdout>"
            }
        }),
    ];
    fs::write(&file, lines_500k.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    let (entries, meta) = parse_claude_jsonl_with_settings(&file, Some(&settings));
    assert_eq!(entries.len(), 1, "local-command-stdout must not appear as a user chat bubble");
    assert_eq!(meta.model.as_deref(), Some("cursor/grok-4.7@500k"));
    assert_eq!(meta.context_usage, Some(AcpContextUsage { used: 33_307, size: 500_000 }));

    // Switching next to a 200k default model must drop the stale 1M/500k window.
    let mut lines_200k = lines_500k.to_vec();
    lines_200k.push(serde_json::json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": "<local-command-stdout>Set model to `GPT-6.1-Sol · Codex` and saved as your default for new sessions</local-command-stdout>"
            }
        }));
    fs::write(&file, lines_200k.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    let (_, meta2) = parse_claude_jsonl_with_settings(&file, Some(&settings));
    assert_eq!(meta2.model.as_deref(), Some("codex/gpt-6.1-sol"));
    assert_eq!(meta2.context_usage, Some(AcpContextUsage { used: 33_307, size: 200_000 }));

    // Official Claude Code format without backticks works too.
    assert_eq!(
        parse_claude_model_switch_stdout(
            "<local-command-stdout>Set model to Opus (claude-opus-4-6[1m]) for this session</local-command-stdout>"
        ),
        Some("Opus (claude-opus-4-6[1m])".to_string())
    );
    assert_eq!(
        resolve_claude_model_spec("Opus (claude-opus-4-6[1m])", None),
        ("claude-opus-4-6[1m]".to_string(), Some(1_000_000))
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn extracts_codex_rollout_jsonl_session() {
    let root = tmp_dir("codex");
    let project = "/tmp/codex/repo";
    let day_dir = root.join("sessions/2026/11/17");
    fs::create_dir_all(&day_dir).unwrap();
    let session = day_dir.join("rollout-2026-11-17T10-00-00-abc.jsonl");
    let lines = [
        serde_json::json!({
            "timestamp": "2026-11-17T10:00:00.000Z",
            "type": "session_meta",
            "payload": { "cwd": project, "timestamp": "2026-11-17T10:00:00.000Z" }
        }),
        serde_json::json!({
            "timestamp": "2026-11-17T10:00:00.500Z",
            "type": "turn_context",
            "payload": { "model": "gpt-5.4", "effort": "high", "approval_policy": "never" }
        }),
        serde_json::json!({
            "timestamp": "2026-11-17T10:00:01.000Z",
            "type": "event_msg",
            "payload": { "type": "user_message", "message": "Run tests" }
        }),
        serde_json::json!({
            "timestamp": "2026-11-17T10:00:02.000Z",
            "type": "response_item",
            "payload": { "type": "reasoning", "summary": [{ "text": "Checking cargo test" }] }
        }),
        serde_json::json!({
            "timestamp": "2026-11-17T10:00:03.000Z",
            "type": "response_item",
            "payload": {
                "type": "function_call",
                "call_id": "call-1",
                "name": "exec_command",
                "arguments": "{\"cmd\":\"cargo test\"}"
            }
        }),
        serde_json::json!({
            "timestamp": "2026-11-17T10:00:04.000Z",
            "type": "response_item",
            "payload": {
                "type": "function_call_output",
                "call_id": "call-1",
                "output": "Exit code: 1\nfailed"
            }
        }),
        serde_json::json!({
            "timestamp": "2026-11-17T10:00:04.500Z",
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "last_token_usage": { "total_tokens": 34000 },
                    "model_context_window": 272000
                }
            }
        }),
        serde_json::json!({
            "timestamp": "2026-11-17T10:00:05.000Z",
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "Tests failed." }]
            }
        }),
    ];
    fs::write(&session, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let snap = PtySnapshot {
        cwd: project.to_string(),
        started_ms: parse_ts_ms("2026-11-17T10:00:00.000Z"),
        agent_hint: Some("codex".into()),
        sent_prompts: Vec::new(),
        turn: 1,
        resumed: false,
        fg_pid: None,
        ..Default::default()
    };
    let (entries, meta) = extract_transcript_with_home(&snap, &root, None, Some(&root));
    assert_eq!(entries.len(), 4);
    assert!(matches!(&entries[0], Entry::User { text, .. } if text == "Run tests"));
    assert!(matches!(&entries[1], Entry::Thought { text, .. } if text == "Checking cargo test"));
    assert!(
        matches!(&entries[2], Entry::ToolCall { title, tool_kind, status, detail, .. } if title == "cargo test" && tool_kind.as_deref() == Some("execute") && status == "failed" && detail.as_deref() == Some("Exit code: 1\nfailed"))
    );
    assert!(matches!(&entries[3], Entry::Assistant { text, .. } if text == "Tests failed."));
    let meta = meta.expect("expected Codex session metadata");
    assert_eq!(meta.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(meta.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(meta.mode.as_deref(), Some("never"));
    assert_eq!(meta.context_usage, Some(AcpContextUsage { used: 34000, size: 272000 }));
    fs::remove_dir_all(root).ok();
}

#[test]
fn extracts_qwen_legacy_session_json() {
    let root = tmp_dir("qwen-legacy");
    let project = "/tmp/qwen-legacy/proj";
    let chats = root.join(".qwen/tmp/hash123/chats");
    fs::create_dir_all(&chats).unwrap();
    fs::write(root.join(".qwen/tmp/hash123/.project_root"), project).unwrap();
    let session = chats.join("session-2026-11-17T10-00-00.json");
    let payload = serde_json::json!({
        "startTime": "2026-11-17T10:00:00.000Z",
        "messages": [
            { "type": "user", "timestamp": "2026-11-17T10:00:01.000Z", "content": "Explain lib.rs" },
            {
                "type": "assistant",
                "timestamp": "2026-11-17T10:00:02.000Z",
                "thoughts": [{ "subject": "Reading", "description": "Check exports" }],
                "toolCalls": [{ "id": "g1", "name": "read_file", "args": { "path": "src/lib.rs" }, "status": "success" }],
                "content": "It exports modules."
            }
        ]
    });
    fs::write(&session, payload.to_string()).unwrap();

    let snap = PtySnapshot {
        cwd: project.to_string(),
        started_ms: parse_ts_ms("2026-11-17T10:00:00.000Z"),
        agent_hint: Some("qwen".into()),
        sent_prompts: Vec::new(),
        turn: 1,
        resumed: false,
        fg_pid: None,
        ..Default::default()
    };
    let entries = extract_entries_with_home(&snap, &root, None, None);
    assert_eq!(entries.len(), 4);
    assert!(matches!(&entries[0], Entry::User { text, .. } if text == "Explain lib.rs"));
    assert!(
        matches!(&entries[1], Entry::Thought { text, .. } if text.contains("Reading") && text.contains("Check exports"))
    );
    assert!(
        matches!(&entries[2], Entry::ToolCall { status, tool_kind, .. } if status == "completed" && tool_kind.as_deref() == Some("read"))
    );
    assert!(matches!(&entries[3], Entry::Assistant { text, .. } if text == "It exports modules."));
    fs::remove_dir_all(root).ok();
}

#[test]
fn extracts_pi_jsonl_session() {
    let root = tmp_dir("pi");
    let project = "/tmp/pi/proj";
    let sess_dir = root.join(".pi/agent/sessions/--tmp-pi-proj--");
    fs::create_dir_all(&sess_dir).unwrap();
    let session = sess_dir.join("2026-11-17.jsonl");
    let lines = [
        serde_json::json!({ "type": "session", "cwd": project, "timestamp": "2026-11-17T10:00:00.000Z" }),
        serde_json::json!({ "type": "message", "timestamp": "2026-11-17T10:00:01.000Z", "message": { "role": "user", "content": [{ "type": "text", "text": "Hello Pi" }] } }),
        serde_json::json!({
            "type": "message",
            "timestamp": "2026-11-17T10:00:02.000Z",
            "message": {
                "role": "assistant",
                "content": [
                    { "type": "thinking", "thinking": "Thinking..." },
                    { "type": "toolCall", "id": "p1", "name": "bash", "arguments": { "command": "ls" } },
                    { "type": "text", "text": "Done!" }
                ]
            }
        }),
        serde_json::json!({
            "type": "message",
            "timestamp": "2026-11-17T10:00:03.000Z",
            "message": { "role": "toolResult", "toolCallId": "p1", "isError": false }
        }),
    ];
    fs::write(&session, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let snap = PtySnapshot {
        cwd: project.to_string(),
        started_ms: parse_ts_ms("2026-11-17T10:00:00.000Z"),
        agent_hint: Some("pi".into()),
        sent_prompts: Vec::new(),
        turn: 1,
        resumed: false,
        fg_pid: None,
        ..Default::default()
    };
    let entries = extract_entries_with_home(&snap, &root, None, None);
    assert_eq!(entries.len(), 4);
    assert!(matches!(&entries[0], Entry::User { text, .. } if text == "Hello Pi"));
    assert!(matches!(&entries[1], Entry::Thought { text, .. } if text == "Thinking..."));
    assert!(
        matches!(&entries[2], Entry::ToolCall { status, tool_kind, .. } if status == "completed" && tool_kind.as_deref() == Some("execute"))
    );
    assert!(matches!(&entries[3], Entry::Assistant { text, .. } if text == "Done!"));
    fs::remove_dir_all(root).ok();
}

#[test]
fn plain_shell_does_not_hijack_provider_sessions() {
    let root = tmp_dir("plain-shell");
    let project = "/tmp/shared/repo";
    let proj_dir = root.join("projects").join(claude_slug(project));
    fs::create_dir_all(&proj_dir).unwrap();
    let session = proj_dir.join("sess-1.jsonl");
    let lines = [
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "timestamp": "2026-11-17T10:00:01.000Z",
            "message": { "role": "user", "content": "Secret prompt" }
        }),
        serde_json::json!({
            "type": "assistant",
            "cwd": project,
            "timestamp": "2026-11-17T10:00:02.000Z",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "Reply" }] }
        }),
    ];
    fs::write(&session, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let snap = PtySnapshot {
        cwd: project.to_string(),
        started_ms: parse_ts_ms("2026-11-17T10:00:00.000Z"),
        agent_hint: None,
        sent_prompts: Vec::new(),
        turn: 1,
        resumed: false,
        fg_pid: None,
        ..Default::default()
    };
    let entries = extract_entries_with_home(&snap, &root, Some(&root), None);
    assert!(entries.is_empty(), "plain shell must not hijack .claude sessions");
    fs::remove_dir_all(root).ok();
}

#[test]
fn fresh_claude_ignores_older_session_unless_resumed() {
    let root = tmp_dir("fresh-claude");
    let project = "/tmp/fresh/repo";
    let proj_dir = root.join("projects").join(claude_slug(project));
    fs::create_dir_all(&proj_dir).unwrap();
    let session = proj_dir.join("older-sess.jsonl");
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let old_first_ms = now_ms.saturating_sub(120_000);
    let lines = [
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "timestamp": old_first_ms.to_string(),
            "message": { "role": "user", "content": "Old task" }
        }),
        serde_json::json!({
            "type": "assistant",
            "cwd": project,
            "timestamp": (old_first_ms + 1000).to_string(),
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "Old reply" }] }
        }),
    ];
    fs::write(&session, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let fresh = PtySnapshot {
        cwd: project.to_string(),
        started_ms: now_ms.saturating_sub(500),
        agent_hint: Some("claude".into()),
        sent_prompts: Vec::new(),
        turn: 0,
        resumed: false,
        fg_pid: None,
        ..Default::default()
    };
    assert!(extract_entries_with_home(&fresh, &root, Some(&root), None).is_empty());

    let resumed = PtySnapshot { resumed: true, ..fresh };
    let entries = extract_entries_with_home(&resumed, &root, Some(&root), None);
    assert_eq!(entries.len(), 2);
    assert!(matches!(&entries[0], Entry::User { text, .. } if text == "Old task"));
    fs::remove_dir_all(root).ok();
}

#[test]
fn fresh_cli_ignores_timestampless_old_session_and_missing_pinned_session() {
    let root = tmp_dir("fresh-cli-no-hijack");
    let project = "/tmp/fresh-no-hijack/repo";
    let proj_dir = root.join("projects").join(claude_slug(project));
    fs::create_dir_all(&proj_dir).unwrap();
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;

    // A session JSONL with NO timestamp field in its header (`first_ts_ms == 0`) must never
    // be stolen by a brand-new 0-turn CLI agent.
    let no_ts_session = proj_dir.join("old-no-ts.jsonl");
    fs::write(
        &no_ts_session,
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "message": { "role": "user", "content": "Previous agent task" }
        })
        .to_string()
            + "\n",
    )
    .unwrap();

    let fresh = PtySnapshot {
        cwd: project.to_string(),
        started_ms: now_ms,
        agent_hint: Some("claude".into()),
        turn: 0,
        resumed: false,
        fg_pid: None,
        ..Default::default()
    };
    assert!(
        extract_entries_with_home(&fresh, &root, Some(&root), None).is_empty(),
        "fresh 0-turn CLI must not hijack timestamp-less session"
    );

    // A session with an explicit pinned_session_id whose file hasn't been written yet must not
    // fall back to a different session file.
    let other_recent = proj_dir.join("other-recent.jsonl");
    fs::write(
        &other_recent,
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "timestamp": (now_ms + 500).to_string(),
            "message": { "role": "user", "content": "Concurrent other agent" }
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    let pinned_unwritten = PtySnapshot { pinned_session_id: Some("brand-new-pinned-uuid".into()), ..fresh };
    assert!(
        extract_entries_with_home(&pinned_unwritten, &root, Some(&root), None).is_empty(),
        "missing pinned session must not fall back to another session"
    );

    assert!(is_valid_agy_cid("a6ebbc27-5c43-4353-bb78-651a0223bf01"));
    assert!(!is_valid_agy_cid("transcript_full"));
    assert!(!is_valid_agy_cid("transcript"));
    assert!(!is_valid_agy_cid("logs"));
    fs::remove_dir_all(root).ok();
}

#[test]
fn claude_discovery_excludes_acp_side_chat_sessions_and_honors_pinned_sid() {
    let root = tmp_dir("claude-exclude-acp");
    let project = "/tmp/shared/repo";
    let slug_dir = root.join("projects").join(claude_slug(project));
    fs::create_dir_all(&slug_dir).unwrap();

    let now_ms = std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;

    let main_file = slug_dir.join("main-sess-111.jsonl");
    let acp_file = slug_dir.join("acp-side-222.jsonl");
    fs::write(
        &main_file,
        serde_json::json!({
            "type": "user", "cwd": project, "sessionId": "main-sess-111",
            "message": { "role": "user", "content": "Real main task" }
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(
        &acp_file,
        serde_json::json!({
            "type": "user", "cwd": project, "sessionId": "acp-side-222",
            "message": { "role": "user", "content": "Side chat message" }
        })
        .to_string()
            + "\n",
    )
    .unwrap();

    let mut excluded = HashSet::new();
    excluded.insert("acp-side-222".to_string());
    let snap = PtySnapshot {
        cwd: project.to_string(),
        started_ms: now_ms.saturating_sub(5_000),
        agent_hint: Some("claude".into()),
        turn: 1,
        excluded_session_ids: excluded,
        ..Default::default()
    };
    let (entries, meta) = extract_transcript_with_home(&snap, &root, Some(&root), None);
    assert_eq!(meta.and_then(|m| m.session_id).as_deref(), Some("main-sess-111"));
    assert!(matches!(&entries[0], Entry::User { text, .. } if text == "Real main task"));
    fs::remove_dir_all(root).ok();
}

#[test]
fn agy_prefers_transcript_full_and_strips_metadata_and_plan_review() {
    let root = tmp_dir("agy-full");
    let logs = root.join(".gemini/antigravity-cli/brain/brain-1/.system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let ts = now_ms + 1000;

    let truncated_lines = [
        serde_json::json!({
            "type": "USER_INPUT",
            "created_at": ts.to_string(),
            "content": "<USER_REQUEST>\nCheck\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nclock\n</ADDITIONAL_METADATA>"
        }),
        serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "created_at": (ts + 1000).to_string(),
            "content": "truncated..."
        }),
    ];
    fs::write(
        logs.join("transcript.jsonl"),
        truncated_lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n"),
    )
    .unwrap();

    let full_lines = [
        serde_json::json!({
            "type": "USER_INPUT",
            "created_at": ts.to_string(),
            "content": "<USER_REQUEST>\nSummarize rankings\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nlocal time\n</ADDITIONAL_METADATA>"
        }),
        serde_json::json!({
            "type": "USER_INPUT",
            "created_at": (ts + 500).to_string(),
            "content": "[plan review] ignore me"
        }),
        serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "created_at": (ts + 1000).to_string(),
            "tool_calls": [{ "name": "run_command", "args": { "CommandLine": "h2 ls" } }],
            "content": "Full untruncated reply\n\n| A | B |\n|---|---|\n| 1 | 2 |"
        }),
    ];
    fs::write(
        logs.join("transcript_full.jsonl"),
        full_lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n"),
    )
    .unwrap();

    let snap = PtySnapshot {
        cwd: "/tmp/repo".to_string(),
        started_ms: now_ms,
        agent_hint: Some("agy".into()),
        sent_prompts: Vec::new(),
        turn: 1,
        resumed: false,
        fg_pid: None,
        ..Default::default()
    };
    let entries = extract_entries_with_home(&snap, &root, None, None);
    assert_eq!(entries.len(), 3);
    assert!(matches!(&entries[0], Entry::User { text, .. } if text == "Summarize rankings"));
    assert!(
        matches!(&entries[1], Entry::ToolCall { title, tool_kind, .. } if title == "h2 ls" && tool_kind.as_deref() == Some("execute"))
    );
    assert!(matches!(&entries[2], Entry::Assistant { text, .. } if text.contains("| A | B |")));
    fs::remove_dir_all(root).ok();
}

#[test]
fn optimistic_prompt_dedup_works() {
    let mut entries =
        vec![Entry::User { turn: 1, from: None, text: "first prompt".into(), attachments: vec![], ts_ms: 1000 }];
    let prompts = vec![
        (1, 1050, "first prompt".into()),
        (1, 900, "older prompt".into()),
        (2, 2000, "second prompt".into()),
        (2, 2010, "  second prompt  ".into()),
    ];
    merge_sent_prompts(&mut entries, &prompts);
    assert_eq!(entries.len(), 2);
    assert!(matches!(&entries[1], Entry::User { text, ts_ms: 2000, .. } if text == "second prompt"));

    // Whole-second `created_at` truncation (`agy`: `10_000` vs `10_650`), multi-message merged
    // user prompt (`"part A\npart B"`), and mid-turn queued prompts before newer disk entries
    // (`Assistant` at `15_000`) must NEVER append a phantom trailing `Entry::User`.
    let mut agy_entries = vec![
        Entry::User { turn: 1, from: None, text: "part A\npart B".into(), attachments: vec![], ts_ms: 10_000 },
        Entry::Assistant { turn: 1, text: "完整回复正文".into(), attachments: vec![], ts_ms: 15_000 },
    ];
    let agy_prompts = vec![(1, 10_650, "part B".into()), (1, 12_000, "queued next question".into())];
    merge_sent_prompts(&mut agy_entries, &agy_prompts);
    assert_eq!(agy_entries.len(), 2, "must not append phantom trailing Entry::User: {agy_entries:?}");
}

#[test]
fn pi_and_agy_populate_diff_details_and_plan_entries() {
    let root = tmp_dir("pi-agy-diff");
    let pi_path = root.join("pi.jsonl");
    let pi_lines = [
        serde_json::json!({
            "type": "message",
            "thinkingLevel": "high",
            "timestamp": "2026-11-17T10:00:01.000Z",
            "message": { "role": "user", "content": [{ "type": "text", "text": "Fix foo" }] }
        }),
        serde_json::json!({
            "type": "message",
            "timestamp": "2026-11-17T10:00:02.000Z",
            "message": {
                "role": "assistant",
                "model": "gpt-5.4",
                "content": [
                    {
                        "type": "toolCall",
                        "id": "p-edit",
                        "name": "Edit",
                        "arguments": { "path": "src/foo.rs", "oldText": "fn a() {}", "newText": "fn b() {}" }
                    }
                ]
            }
        }),
        serde_json::json!({
            "type": "message",
            "timestamp": "2026-11-17T10:00:03.000Z",
            "message": { "role": "toolResult", "toolCallId": "p-edit", "isError": false, "content": "Applied" }
        }),
    ];
    fs::write(&pi_path, pi_lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();
    let (pi_entries, pi_meta) = parse_pi_jsonl(&pi_path);
    assert_eq!(pi_meta.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(pi_meta.reasoning_effort.as_deref(), Some("high"));
    assert!(matches!(
        &pi_entries[1],
        Entry::ToolCall { tool_kind, detail: Some(d), .. }
        if tool_kind.as_deref() == Some("edit") && d.contains("--- src/foo.rs") && d.contains("- fn a() {}") && d.contains("+ fn b() {}")
    ));

    let agy_path = root.join("agy.jsonl");
    let agy_lines = [
        serde_json::json!({
            "type": "USER_INPUT",
            "created_at": "1700000000000",
            "content": "<USER_REQUEST>\nUpdate bar\n</USER_REQUEST>"
        }),
        serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "created_at": "1700000001000",
            "model": "claude-opus-4",
            "tool_calls": [
                {
                    "id": "a-edit",
                    "name": "edit_file",
                    "args": { "Path": "src/bar.rs", "Target": "old", "Replacement": "new" }
                },
                {
                    "id": "a-plan",
                    "name": "exit_plan_mode",
                    "args": { "plan": "- Step one\n- Step two" }
                }
            ],
            "content": "Updated bar."
        }),
    ];
    fs::write(&agy_path, agy_lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();
    let (agy_entries, agy_meta) = parse_agy_jsonl(&agy_path);
    assert_eq!(agy_meta.model.as_deref(), Some("claude-opus-4"));
    assert!(matches!(
        &agy_entries[1],
        Entry::ToolCall { tool_kind, detail: Some(d), .. }
        if tool_kind.as_deref() == Some("edit") && d.contains("--- src/bar.rs") && d.contains("- old") && d.contains("+ new")
    ));
    assert!(
        matches!(&agy_entries[2], Entry::Plan { items, .. } if items == &vec!["Step one".to_string(), "Step two".to_string()])
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn cursor_hint_and_structured_transcript_discovery_and_parsing_work() {
    assert_eq!(
        hint_from_words(
            [
                "node.exe",
                r"D:\Users\zhihao.zou\AppData\Local\cursor-agent\versions\2026.10.22-27dcf5f\node.exe",
                r"D:\Users\zhihao.zou\AppData\Local\cursor-agent\versions\2026.10.22-27dcf5f\index.js",
                "--yolo",
                "--trust",
            ]
            .into_iter()
        ),
        Some("cursor")
    );
    assert_eq!(
        hint_from_words(
            [
                "powershell.exe",
                "-ExecutionPolicy",
                "Bypass",
                "-NoExit",
                "-Command",
                "& 'cursor-agent' '--yolo' '--trust'",
            ]
            .into_iter()
        ),
        Some("cursor")
    );
    assert_eq!(cursor_project_slug(r"D:\Users\zhihao.zou"), "D-Users-zhihao-zou");
    assert_eq!(cursor_project_slug("/home/u/Work/co_agent"), "home-u-Work-co-agent");
    assert!(parse_cursor_human_ts("Thursday, Nov 26, 2026, 11:19 AM (UTC+8)").is_some());

    let root = tmp_dir("cursor-transcript");
    let sid = "c28c6c39-c785-4904-b150-e5b421191e0a";
    let tx_dir = root.join(".cursor/projects/D-Users-zhihao-zou/agent-transcripts").join(sid);
    fs::create_dir_all(&tx_dir).unwrap();
    let tx_path = tx_dir.join(format!("{sid}.jsonl"));
    let lines = [
        serde_json::json!({
            "role": "user",
            "message": {
                "content": [{
                    "type": "text",
                    "text": "<timestamp>Thursday, Nov 26, 2026, 11:19 AM (UTC+8)</timestamp>\n<user_query>\n检查构建脚本并修改端口\n</user_query>"
                }]
            }
        }),
        serde_json::json!({
            "role": "assistant",
            "message": {
                "content": [
                    { "type": "tool_use", "name": "Read", "input": { "path": "src/main.rs" } },
                    { "type": "tool_use", "name": "StrReplace", "input": { "path": "src/main.rs", "old_string": "8080", "new_string": "9090" } },
                    { "type": "tool_use", "name": "Shell", "input": { "command": "cargo test", "description": "Run tests" } }
                ]
            }
        }),
        serde_json::json!({
            "role": "assistant",
            "message": {
                "content": [{ "type": "text", "text": "已将端口更新为 9090 并通过测试。" }]
            }
        }),
        serde_json::json!({ "type": "turn_ended", "status": "success" }),
    ];
    fs::write(&tx_path, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let now_ms = mtime_ms(&tx_path);
    let snap = PtySnapshot {
        cwd: r"d:\Users\zhihao.zou".into(),
        started_ms: now_ms.saturating_sub(1_000),
        agent_hint: Some("cursor".into()),
        sent_prompts: Vec::new(),
        turn: 0,
        resumed: false,
        fg_pid: None,
        ..Default::default()
    };
    let (entries, meta) = extract_transcript_with_home(&snap, &root, None, None);
    let meta = meta.expect("cursor session meta");
    assert_eq!(meta.provider.as_deref(), Some("cursor"));
    assert_eq!(meta.session_id.as_deref(), Some(sid));
    assert_eq!(entries.len(), 5);
    assert!(matches!(&entries[0], Entry::User { turn: 1, text, .. } if text == "检查构建脚本并修改端口"));
    assert!(matches!(
        &entries[1],
        Entry::ToolCall { title, tool_kind, status, .. }
        if title == "Read src/main.rs" && tool_kind.as_deref() == Some("read") && status == "completed"
    ));
    assert!(matches!(
        &entries[2],
        Entry::ToolCall { title, tool_kind, status, detail: Some(d), .. }
        if title == "StrReplace src/main.rs" && tool_kind.as_deref() == Some("edit") && status == "completed" && d.contains("- 8080") && d.contains("+ 9090")
    ));
    assert!(matches!(
        &entries[3],
        Entry::ToolCall { title, tool_kind, status, .. }
        if title == "cargo test" && tool_kind.as_deref() == Some("execute") && status == "completed"
    ));
    assert!(
        matches!(&entries[4], Entry::Assistant { turn: 1, text, .. } if text == "已将端口更新为 9090 并通过测试。")
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn grok_hint_and_structured_transcript_discovery_and_parsing_work() {
    assert_eq!(hint_from_words(["grok", "--always-approve", "--model", "grok-4.6"].into_iter()), Some("grok"));
    assert_eq!(grok_project_slug("/home/u/Work/co_agent"), "%2Fhome%2Fu%2FWork%2Fco_agent");

    let root = tmp_dir("grok-transcript");
    let sid = "01a1e95c-ee08-7361-bea8-c849df922a31";
    let tx_dir = root.join(".grok/sessions").join(grok_project_slug("/home/u/Work/co_agent")).join(sid);
    fs::create_dir_all(&tx_dir).unwrap();
    fs::write(
        tx_dir.join("summary.json"),
        serde_json::json!({
            "info": { "id": sid, "cwd": "/home/u/Work/co_agent" },
            "current_model_id": "ergou-grok-4.6",
            "created_at": "2026-11-17T11:55:44Z"
        })
        .to_string(),
    )
    .unwrap();
    let tx_path = tx_dir.join("chat_history.jsonl");
    let lines = [
        serde_json::json!({ "type": "system", "content": "You are Grok." }),
        serde_json::json!({
            "type": "user",
            "content": [{ "type": "text", "text": "<user_info>\nOS Version: linux\n</user_info>" }]
        }),
        serde_json::json!({
            "type": "user",
            "content": [{ "type": "text", "text": "<user_query>\n检查构建脚本并修改端口\n</user_query>" }],
            "prompt_index": 0
        }),
        serde_json::json!({
            "type": "assistant",
            "content": "已将端口更新为 9090 并通过测试。",
            "model_id": "ergou-grok-4.6"
        }),
    ];
    fs::write(&tx_path, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let created_at_ms = parse_ts_ms("2026-11-17T11:55:44Z");
    let snap = PtySnapshot {
        cwd: "/home/u/Work/co_agent".into(),
        started_ms: created_at_ms.saturating_sub(1_000),
        agent_hint: Some("grok".into()),
        sent_prompts: Vec::new(),
        turn: 0,
        resumed: false,
        fg_pid: None,
        ..Default::default()
    };
    let (entries, meta) = extract_transcript_with_home(&snap, &root, None, None);
    let meta = meta.expect("grok session meta");
    assert_eq!(meta.provider.as_deref(), Some("grok"));
    assert_eq!(meta.session_id.as_deref(), Some(sid));
    assert_eq!(meta.model.as_deref(), Some("ergou-grok-4.6"));
    assert_eq!(entries.len(), 2);
    assert!(matches!(&entries[0], Entry::User { turn: 1, text, .. } if text == "检查构建脚本并修改端口"));
    assert!(
        matches!(&entries[1], Entry::Assistant { turn: 1, text, .. } if text == "已将端口更新为 9090 并通过测试。")
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn codex_resume_session_id_parses_across_leading_flags_and_ignores_last() {
    let bypass: Vec<String> = vec![
        "/usr/local/bin/codex".into(),
        "resume".into(),
        "--dangerously-bypass-approvals-and-sandbox".into(),
        "01a26f14-9798-7ac3-8ed4-50bce0a2c4b3".into(),
    ];
    assert_eq!(
        explicit_cli_session_id_from_argv(&bypass, Some("codex")).as_deref(),
        Some("01a26f14-9798-7ac3-8ed4-50bce0a2c4b3")
    );

    let with_value_flags: Vec<String> = vec![
        "codex".into(),
        "resume".into(),
        "-m".into(),
        "gpt-5.4".into(),
        "-c".into(),
        "notify=['h2']".into(),
        "--no-daemon".into(),
        "01a26f14-9798-7ac3-8ed4-50bce0a2c4b3".into(),
        "continue fixing tests".into(),
    ];
    assert_eq!(
        explicit_cli_session_id_from_argv(&with_value_flags, Some("codex")).as_deref(),
        Some("01a26f14-9798-7ac3-8ed4-50bce0a2c4b3")
    );

    let last_only: Vec<String> = vec!["codex".into(), "resume".into(), "--last".into(), "continue".into()];
    assert_eq!(explicit_cli_session_id_from_argv(&last_only, Some("codex")), None);
}

#[test]
fn populate_session_affinity_overrides_poisoned_checkpoint_with_live_explicit_resume_sid() {
    let root = tmp_dir("codex-affinity-selfheal");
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

    let id62 = st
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
    let addr62 = crate::terminals::address(id62);
    if let Some(t) = st.pty_reg.terminals.get_mut(&id62) {
        t.foreground = Some(crate::foreground::Foreground {
            pid: 7634,
            name: "codex".into(),
            argv: vec![
                "codex".into(),
                "resume".into(),
                "--dangerously-bypass-approvals-and-sandbox".into(),
                "01a26f14-9798-7ac3-8ed4-50bce0a2c4b3".into(),
            ],
            cwd: "/repo/herdr2".into(),
        });
    }

    let id64 = st
        .pty_reg
        .create(
            crate::terminals::NewTerminal {
                argv: vec!["/usr/bin/zsh".into()],
                cwd: "/repo/herdr2".into(),
                cols: 120,
                rows: 40,
                ..Default::default()
            },
            200,
        )
        .unwrap();
    if let Some(t) = st.pty_reg.terminals.get_mut(&id64) {
        t.saved_cli = Some(crate::terminals::SavedCliResume {
            kind: "codex".into(),
            session_id: Some("01a2703b-c7e8-75c1-b920-b8b5f3311023".into()),
            transcript_path: None,
            cli_argv: vec!["codex".into()],
            wrapper_shell: None,
        });
    }

    // Poison t62's checkpoints with t64's session ID and no matching cli_fg_pid.
    st.checkpoints.insert(
        addr62.clone(),
        crate::checkpoint::TargetCheckpoints {
            addr: addr62.clone(),
            cli_kind: Some("codex".into()),
            cli_session_id: Some("01a2703b-c7e8-75c1-b920-b8b5f3311023".into()),
            cli_fg_pid: None,
            ..Default::default()
        },
    );

    let t62 = st.pty_reg.terminals.get(&id62).unwrap().clone();
    let mut snap = snapshot_from_terminal(&t62, None);
    populate_session_affinity(&mut snap, &addr62, &core, &mut st);
    assert_eq!(snap.pinned_session_id.as_deref(), Some("01a26f14-9798-7ac3-8ed4-50bce0a2c4b3"));
    assert!(snap.excluded_session_ids.contains("01a2703b-c7e8-75c1-b920-b8b5f3311023"));
    drop(st);
    fs::remove_dir_all(root).ok();
}

#[test]
fn cleared_pty_session_excludes_old_transcript_and_picks_only_post_clear_session() {
    let root = tmp_dir("claude-clear");
    let project = "/tmp/my/clear-repo";
    let proj_dir = root.join("projects").join(claude_slug(project));
    fs::create_dir_all(&proj_dir).unwrap();

    let old_sid = "11111111-2222-3333-4444-555555555555";
    let old_path = proj_dir.join(format!("{old_sid}.jsonl"));
    let old_lines = [
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "sessionId": old_sid,
            "timestamp": "2026-11-17T10:00:00.000Z",
            "message": { "role": "user", "content": "Old conversation prompt" }
        }),
        serde_json::json!({
            "type": "assistant",
            "cwd": project,
            "sessionId": old_sid,
            "timestamp": "2026-11-17T10:00:05.000Z",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "Old reply" }] }
        }),
    ];
    fs::write(&old_path, old_lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let clear_ms = parse_ts_ms("2026-11-17T10:05:00.000Z");
    let cleared_snap = PtySnapshot {
        cwd: project.into(),
        started_ms: clear_ms,
        agent_hint: Some("claude".into()),
        sent_prompts: Vec::new(),
        turn: 0,
        resumed: false,
        fg_pid: None,
        pinned_session_id: None,
        excluded_session_ids: HashSet::from([old_sid.to_string()]),
        session_cleared_ms: Some(clear_ms),
    };
    let (entries_after_clear, meta_after_clear) = extract_transcript_with_home(&cleared_snap, &root, Some(&root), None);
    assert!(
        entries_after_clear.is_empty(),
        "cleared session must not resurrect old transcript: {entries_after_clear:?}"
    );
    assert_eq!(meta_after_clear.as_ref().and_then(|m| m.provider.as_deref()), Some("claude"));

    // Even if `old_sid` was NOT known beforehand, `session_cleared_ms` blocks older sessions
    // without falling back.
    let cleared_no_sid_snap = PtySnapshot { excluded_session_ids: HashSet::new(), ..cleared_snap.clone() };
    let (entries_no_sid, _) = extract_transcript_with_home(&cleared_no_sid_snap, &root, Some(&root), None);
    assert!(entries_no_sid.is_empty(), "older session must not bypass session_cleared_ms: {entries_no_sid:?}");

    // Once the user starts a new conversation after `/clear`, discovery selects the new session.
    let new_sid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let new_path = proj_dir.join(format!("{new_sid}.jsonl"));
    let new_lines = [
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "sessionId": new_sid,
            "timestamp": "2026-11-17T10:05:02.000Z",
            "message": { "role": "user", "content": "Fresh prompt after clear" }
        }),
        serde_json::json!({
            "type": "assistant",
            "cwd": project,
            "sessionId": new_sid,
            "timestamp": "2026-11-17T10:05:04.000Z",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "Fresh reply" }] }
        }),
    ];
    fs::write(&new_path, new_lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let (entries_new, meta_new) = extract_transcript_with_home(&cleared_snap, &root, Some(&root), None);
    assert_eq!(meta_new.as_ref().and_then(|m| m.session_id.as_deref()), Some(new_sid));
    assert_eq!(entries_new.len(), 2);
    assert!(matches!(&entries_new[0], Entry::User { turn: 1, text, .. } if text == "Fresh prompt after clear"));
    assert!(matches!(&entries_new[1], Entry::Assistant { turn: 1, text, .. } if text == "Fresh reply"));
    fs::remove_dir_all(root).ok();
}
