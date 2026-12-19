use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

fn tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = crate::test_tmp().join(format!("herdr2-pty-transcript-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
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
        ..Default::default()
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

#[test]
fn clear_filters_preclear_entries_from_a_reused_pinned_session() {
    let root = tmp_dir("claude-clear-reuse");
    let project = "/tmp/my/clear-reuse-repo";
    let proj_dir = root.join("projects").join(claude_slug(project));
    fs::create_dir_all(&proj_dir).unwrap();

    // A CLI that keeps appending to the SAME session file across `/clear` (or a file still
    // pinned by the pre-clear checkpoint): pre-clear entries must never resurface, and the
    // surviving post-clear conversation renumbers from turn 1.
    let sid = "cccccccc-dddd-eeee-ffff-000000000001";
    let path = proj_dir.join(format!("{sid}.jsonl"));
    let pre_ms = parse_ts_ms("2026-11-17T10:00:00.000Z");
    let post_user_ms = parse_ts_ms("2026-11-17T10:05:02.000Z");
    let post_reply_ms = parse_ts_ms("2026-11-17T10:05:04.000Z");
    let lines = [
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "sessionId": sid,
            "timestamp": pre_ms.to_string(),
            "message": { "role": "user", "content": "Pre-clear prompt" }
        }),
        serde_json::json!({
            "type": "assistant",
            "cwd": project,
            "sessionId": sid,
            "timestamp": (pre_ms + 1000).to_string(),
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "Pre-clear reply" }] }
        }),
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "sessionId": sid,
            "timestamp": post_user_ms.to_string(),
            "message": { "role": "user", "content": "Post-clear prompt" }
        }),
        serde_json::json!({
            "type": "assistant",
            "cwd": project,
            "sessionId": sid,
            "timestamp": post_reply_ms.to_string(),
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "Post-clear reply" }] }
        }),
    ];
    fs::write(&path, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let snap = PtySnapshot {
        cwd: project.into(),
        started_ms: pre_ms,
        agent_hint: Some("claude".into()),
        turn: 1,
        resumed: false,
        fg_pid: None,
        pinned_session_id: Some(sid.to_string()),
        session_cleared_ms: Some(post_user_ms),
        ..Default::default()
    };
    let entries = extract_entries_with_home(&snap, &root, Some(&root), None);
    assert_eq!(entries.len(), 2, "pre-clear entries must be dropped: {entries:?}");
    assert!(matches!(&entries[0], Entry::User { turn: 1, text, .. } if text == "Post-clear prompt"));
    assert!(matches!(&entries[1], Entry::Assistant { turn: 1, text, .. } if text == "Post-clear reply"));

    // A pinned file with ONLY pre-clear entries yields nothing at all.
    let pre_only = proj_dir.join("dddddddd-dddd-eeee-ffff-000000000002.jsonl");
    fs::write(
        &pre_only,
        serde_json::json!({
            "type": "user",
            "cwd": project,
            "sessionId": "dddddddd-dddd-eeee-ffff-000000000002",
            "timestamp": pre_ms.to_string(),
            "message": { "role": "user", "content": "Only the past" }
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    let pre_snap = PtySnapshot { pinned_session_id: Some("dddddddd-dddd-eeee-ffff-000000000002".into()), ..snap };
    assert!(
        extract_entries_with_home(&pre_snap, &root, Some(&root), None).is_empty(),
        "all-pre-clear pinned transcript must read empty"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn affinity_rejects_stale_checkpoint_pid_on_fresh_non_resumed_cli() {
    let root = tmp_dir("affinity-stale-pid");
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core =
        crate::runtime::Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let id = {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                crate::terminals::NewTerminal {
                    argv: vec!["/usr/bin/zsh".into()],
                    cwd: "/repo/stale-pid".into(),
                    cols: 120,
                    rows: 40,
                    ..Default::default()
                },
                300,
            )
            .unwrap();
        st.checkpoints.insert(
            crate::terminals::address(id),
            crate::checkpoint::TargetCheckpoints {
                addr: crate::terminals::address(id),
                cli_kind: Some("codex".into()),
                cli_session_id: Some("stale-session-id".into()),
                cli_fg_pid: Some(700),
                ..Default::default()
            },
        );
        id
    };
    let addr = crate::terminals::address(id);

    // A fresh codex process (pid 900, no resume flag): the checkpoint session pinned by the
    // previous pid 700 process must NOT be pinned onto it. A resumed process still keeps the
    // resumed session pinned over the stale checkpoint.
    let snapshot = |resume: bool| {
        let mut argv = vec!["codex".into(), "--no-daemon".into()];
        if resume {
            argv = vec!["codex".into(), "resume".into(), "resumed-session-id".into()];
        }
        let mut st = core.lock();
        if let Some(t) = st.pty_reg.terminals.get_mut(&id) {
            t.foreground = Some(crate::foreground::Foreground {
                pid: 900,
                name: "codex".into(),
                argv,
                cwd: "/repo/stale-pid".into(),
            });
        }
        let t = st.pty_reg.terminals.get(&id).unwrap().clone();
        snapshot_from_terminal(&t, None)
    };

    let mut snap = snapshot(false);
    {
        let mut st = core.lock();
        populate_session_affinity(&mut snap, &addr, &core, &mut st);
    }
    assert!(
        snap.pinned_session_id.is_none(),
        "stale checkpoint session must not pin a fresh non-resumed CLI: {:?}",
        snap.pinned_session_id
    );

    let mut snap = snapshot(true);
    {
        let mut st = core.lock();
        populate_session_affinity(&mut snap, &addr, &core, &mut st);
    }
    assert_eq!(snap.pinned_session_id.as_deref(), Some("resumed-session-id"));
    drop(core);
    fs::remove_dir_all(root).ok();
}

#[test]
fn stale_pinned_codex_rollout_self_heals_from_sent_prompts_and_screen() {
    let root = tmp_dir("codex-pin-heal");
    let project = "/tmp/my/herdr2-t62";
    let old_dir = root.join("sessions/2026/12/13");
    let new_dir = root.join("sessions/2026/12/16");
    fs::create_dir_all(&old_dir).unwrap();
    fs::create_dir_all(&new_dir).unwrap();

    let old_sid = "01a26f14-9798-7ac3-8ed4-50bce0a2c4b3";
    let new_sid = "01a27d64-24e6-7fb3-9214-c099f8fa4e7b";
    let old_path = old_dir.join(format!("rollout-2026-12-13T19-05-50-{old_sid}.jsonl"));
    let new_path = new_dir.join(format!("rollout-2026-12-16T13-47-24-{new_sid}.jsonl"));

    let old_lines = [
        serde_json::json!({
            "timestamp": "2026-12-13T19:05:50.000Z",
            "type": "session_meta",
            "payload": { "id": old_sid, "cwd": project }
        }),
        serde_json::json!({
            "timestamp": "2026-12-14T10:00:00.000Z",
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": "Old Dec 14 conversation" }]
            }
        }),
        serde_json::json!({
            "timestamp": "2026-12-14T10:00:05.000Z",
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "Old Dec 14 answer" }]
            }
        }),
    ];
    fs::write(&old_path, old_lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();
    // Backdate the old rollout's mtime by 2 days so it clearly predates today's flash-note prompt.
    let old_mtime = SystemTime::now().checked_sub(std::time::Duration::from_secs(172_800)).unwrap();
    fs::File::options().write(true).open(&old_path).unwrap().set_modified(old_mtime).unwrap();

    let new_lines = [
        serde_json::json!({
            "timestamp": "2026-12-16T12:08:27.000Z",
            "type": "session_meta",
            "payload": { "id": new_sid, "cwd": project }
        }),
        serde_json::json!({
            "timestamp": "2026-12-16T13:22:50.000Z",
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": "plan 辅助判断，是固定代码判断吗？" }]
            }
        }),
        serde_json::json!({
            "timestamp": "2026-12-16T13:23:10.000Z",
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "当前代码已经实现了这个设计，无需修改。" }]
            }
        }),
    ];
    fs::write(&new_path, new_lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;

    // 1. Signal A: Flash Note / `h2 send` prompt newer than pinned file's mtime heals to new_sid.
    let snap_prompt = PtySnapshot {
        cwd: project.into(),
        started_ms: now_ms.saturating_sub(200_000),
        agent_hint: Some("codex".into()),
        sent_prompts: vec![(1, now_ms.saturating_sub(500), "plan 辅助判断，是固定代码判断吗？".into())],
        turn: 1,
        resumed: true,
        pinned_session_id: Some(old_sid.into()),
        ..Default::default()
    };
    let (entries, meta) = extract_transcript_with_home(&snap_prompt, &root, None, Some(&root));
    assert_eq!(meta.as_ref().and_then(|m| m.session_id.as_deref()), Some(new_sid));
    assert!(
        entries.iter().any(|e| matches!(e, Entry::Assistant { text, .. } if text.contains("无需修改"))),
        "healed transcript must include the agent's reply from the new rollout: {entries:?}"
    );
    assert!(
        !entries.iter().any(|e| matches!(e, Entry::User { text, .. } if text.contains("Old Dec 14"))),
        "healed transcript must not retain old conversation: {entries:?}"
    );

    // 2. Signal B: No sent_prompts, but live screen matches new_sid while pinned is stale.
    let snap_screen = PtySnapshot {
        cwd: project.into(),
        started_ms: now_ms.saturating_sub(200_000),
        agent_hint: Some("codex".into()),
        turn: 1,
        resumed: true,
        pinned_session_id: Some(old_sid.into()),
        last_activity_ms: Some(now_ms),
        screen_lines: vec!["当前代码已经实现了这个设计，无需修改。".into()],
        ..Default::default()
    };
    let (entries_s, meta_s) = extract_transcript_with_home(&snap_screen, &root, None, Some(&root));
    assert_eq!(meta_s.as_ref().and_then(|m| m.session_id.as_deref()), Some(new_sid));
    assert!(entries_s.iter().any(|e| matches!(e, Entry::Assistant { text, .. } if text.contains("无需修改"))));

    // 3. If new_sid is excluded (owned by another live terminal), never hijack it.
    let snap_owned = PtySnapshot { excluded_session_ids: HashSet::from([new_sid.to_string()]), ..snap_prompt };
    let (_, meta_o) = extract_transcript_with_home(&snap_owned, &root, None, Some(&root));
    assert_eq!(meta_o.as_ref().and_then(|m| m.session_id.as_deref()), Some(old_sid));

    fs::remove_dir_all(root).ok();
}

#[test]
fn missing_pinned_session_heals_via_transcript_path_or_live_signals_without_hijacking() {
    let root = tmp_dir("missing-pinned-heal");
    let project = "/tmp/herdr-missing-pinned";
    let day = root.join("sessions/2026/12/19");
    fs::create_dir_all(&day).unwrap();

    let real_sid = "01a28c46-159e-7f22-8eb8-794a91593e3e";
    let poisoned_sid = "01a28d26-1e98-7971-a9ed-1ff580dd8ae0";
    let other_sid = "01a28b00-0000-7000-8000-000000000001";
    let real_path = day.join(format!("rollout-2026-12-19T10-00-00-{real_sid}.jsonl"));
    let other_path = day.join(format!("rollout-2026-12-19T09-00-00-{other_sid}.jsonl"));

    let write_codex = |path: &Path, sid: &str, user_msg: &str, reply_msg: &str| {
        let lines = [
            serde_json::json!({
                "timestamp": "2026-12-19T10:00:00.000Z",
                "type": "session_meta",
                "payload": { "id": sid, "cwd": project }
            }),
            serde_json::json!({
                "timestamp": "2026-12-19T10:00:05.000Z",
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": user_msg }]
                }
            }),
            serde_json::json!({
                "timestamp": "2026-12-19T10:00:10.000Z",
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": reply_msg }]
                }
            }),
        ];
        fs::write(path, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();
    };
    write_codex(
        &real_path,
        real_sid,
        "修复终端视图和对话视图不同步",
        "已经定位到 catch-up helper hook 污染了 session id。",
    );
    write_codex(&other_path, other_sid, "Unrelated earlier task", "Completed the earlier unrelated task.");

    // 1. Missing pinned_session_id heals directly via pinned_transcript_path (matching candidate).
    let snap_tp = PtySnapshot {
        cwd: project.into(),
        agent_hint: Some("codex".into()),
        pinned_session_id: Some(poisoned_sid.into()),
        pinned_transcript_path: Some(real_path.clone()),
        ..Default::default()
    };
    let (entries, meta) = extract_transcript_with_home(&snap_tp, &root, None, Some(&root));
    assert_eq!(meta.as_ref().and_then(|m| m.session_id.as_deref()), Some(real_sid));
    assert!(entries.iter().any(|e| matches!(e, Entry::Assistant { text, .. } if text.contains("catch-up helper"))));

    // 2. Also heals via pinned_transcript_path when the file is outside discovery cwd,
    //    while rejecting excluded sessions and wrong-provider files.
    let outside_path = root.join(format!("outside-{real_sid}.jsonl"));
    write_codex(&outside_path, real_sid, "Outside rollout prompt", "Outside rollout answer.");
    let snap_outside = PtySnapshot { pinned_transcript_path: Some(outside_path), ..snap_tp.clone() };
    let (_, meta_out) = extract_transcript_with_home(&snap_outside, &root, None, Some(&root));
    assert_eq!(meta_out.as_ref().and_then(|m| m.session_id.as_deref()), Some(real_sid));

    let wrong_provider = root.join("claude-style.jsonl");
    fs::write(&wrong_provider, "{\"type\":\"user\",\"message\":{\"content\":\"not codex\"}}\n").unwrap();
    let snap_wrong = PtySnapshot { pinned_transcript_path: Some(wrong_provider), ..snap_tp.clone() };
    let (entries_w, meta_w) = extract_transcript_with_home(&snap_wrong, &root, None, Some(&root));
    assert!(entries_w.is_empty());
    assert!(meta_w.and_then(|m| m.session_id).is_none());

    let snap_excluded_tp = PtySnapshot { excluded_session_ids: HashSet::from([real_sid.to_string()]), ..snap_tp };
    let (entries_ex, meta_ex) = extract_transcript_with_home(&snap_excluded_tp, &root, None, Some(&root));
    assert!(entries_ex.is_empty());
    assert!(meta_ex.and_then(|m| m.session_id).is_none());

    // 3. Without pinned_transcript_path, heals via live screen_lines overlap.
    let snap_screen = PtySnapshot {
        cwd: project.into(),
        agent_hint: Some("codex".into()),
        pinned_session_id: Some(poisoned_sid.into()),
        screen_lines: vec!["已经定位到 catch-up helper hook 污染了 session id。".into()],
        ..Default::default()
    };
    let (entries_s, meta_s) = extract_transcript_with_home(&snap_screen, &root, None, Some(&root));
    assert_eq!(meta_s.as_ref().and_then(|m| m.session_id.as_deref()), Some(real_sid));
    assert!(entries_s.iter().any(|e| matches!(e, Entry::User { text, .. } if text.contains("不同步"))));

    // 4. Without pinned_transcript_path, heals via sent_prompts overlap.
    let snap_prompt = PtySnapshot {
        cwd: project.into(),
        agent_hint: Some("codex".into()),
        pinned_session_id: Some(poisoned_sid.into()),
        sent_prompts: vec![(1, 1_700_000_000_000, "修复终端视图和对话视图不同步".into())],
        ..Default::default()
    };
    let (_, meta_p) = extract_transcript_with_home(&snap_prompt, &root, None, Some(&root));
    assert_eq!(meta_p.as_ref().and_then(|m| m.session_id.as_deref()), Some(real_sid));

    // 5. No overlap with live screen/prompts MUST NOT hijack an unrelated older session.
    let snap_no_match = PtySnapshot {
        cwd: project.into(),
        agent_hint: Some("codex".into()),
        pinned_session_id: Some(poisoned_sid.into()),
        screen_lines: vec!["Completely different live terminal text here".into()],
        sent_prompts: vec![(1, 1_700_000_000_000, "Brand new unrelated user question".into())],
        ..Default::default()
    };
    let (entries_nm, meta_nm) = extract_transcript_with_home(&snap_no_match, &root, None, Some(&root));
    assert!(entries_nm.is_empty(), "non-matching live signals must not hijack older session: {entries_nm:?}");
    assert!(meta_nm.and_then(|m| m.session_id).is_none());

    // 6. record_healed_session keeps cli_transcript_path when it matches new_sid and clears stale ones.
    let state_root = tmp_dir("record-healed-tp");
    let paths = crate::paths::Paths {
        socket: state_root.join("core.sock"),
        holder_socket: state_root.join("holder.sock"),
        state: state_root.clone(),
        config: state_root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core =
        crate::runtime::Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let id = {
        let mut st = core.lock();
        st.pty_reg
            .create(
                crate::terminals::NewTerminal {
                    argv: vec!["codex".into()],
                    cwd: project.into(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap()
    };
    let addr = crate::terminals::address(id);
    {
        let mut st = core.lock();
        let mut tc = core.target_checkpoints(&mut st, &addr);
        tc.cli_kind = Some("codex".into());
        tc.cli_session_id = Some(poisoned_sid.into());
        tc.cli_transcript_path = Some(real_path.to_string_lossy().to_string());
        core.save_target_checkpoints(&mut st, tc);
        record_healed_session(&core, &mut st, id, &addr, Some(poisoned_sid), real_sid);
        let healed = core.target_checkpoints(&mut st, &addr);
        assert_eq!(healed.cli_session_id.as_deref(), Some(real_sid));
        assert_eq!(healed.cli_transcript_path.as_deref(), Some(real_path.to_string_lossy().as_ref()));
        assert!(st.pty_session_resets[&id].excluded_sids.contains(poisoned_sid));

        // Healing to a different session whose transcript differs clears the stale path.
        record_healed_session(&core, &mut st, id, &addr, Some(real_sid), other_sid);
        let healed2 = core.target_checkpoints(&mut st, &addr);
        assert_eq!(healed2.cli_session_id.as_deref(), Some(other_sid));
        assert!(healed2.cli_transcript_path.is_none());
    }

    drop(core);
    fs::remove_dir_all(state_root).ok();
    fs::remove_dir_all(root).ok();
}
