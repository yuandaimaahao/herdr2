use super::*;
use serde_json::json;

#[test]
fn full_access_resume_commands_carry_permission_bypass_flags_for_all_cli_agents() {
    assert_eq!(
        build_full_access_resume_command("claude", "550e8400-e29b-41d4-a716-446655440000"),
        "claude --dangerously-skip-permissions --resume 550e8400-e29b-41d4-a716-446655440000"
    );
    assert_eq!(
        build_full_access_resume_command("codex", "01a190c3-06dc-71f3-a3bb-09e1e6faafe8"),
        "codex resume --no-daemon --dangerously-bypass-approvals-and-sandbox 01a190c3-06dc-71f3-a3bb-09e1e6faafe8"
    );
    assert_eq!(build_full_access_resume_command("dsh", "dsh-sid-1"), "dsh-tui --resume dsh-sid-1");
    assert_eq!(
        build_full_access_resume_command("antigravity", "72a963a2-5709-4cfe-b7a8-4b6fa74396ed"),
        "agy --dangerously-skip-permissions --conversation 72a963a2-5709-4cfe-b7a8-4b6fa74396ed"
    );
    assert_eq!(
        build_full_access_resume_command("cursor-agent", "chat-123"),
        "cursor-agent --yolo --trust --resume chat-123"
    );
    assert_eq!(build_full_access_resume_command("grok", "chat-123"), "grok --always-approve --resume chat-123");
    assert_eq!(build_full_access_resume_command("zcode", "sess_abc123"), "zcode --mode yolo --resume sess_abc123");
    assert_eq!(build_full_access_resume_command("opencode", "ses_xyz"), "opencode --auto --session ses_xyz");
    assert_eq!(build_full_access_resume_command("qwen", "qwen-sid-1"), "qwen --yolo --resume qwen-sid-1");
    assert_eq!(build_full_access_resume_command("gemini", "gem-sid-1"), "gemini --yolo --resume gem-sid-1");
    assert_eq!(
        build_full_access_resume_command("hermes", "hermes-sid-1"),
        "hermes --yolo --accept-hooks --resume hermes-sid-1"
    );
}

#[test]
fn discovers_and_reads_workspace_scoped_claude_codex_and_grok_sessions() {
    let root = crate::test_tmp().join(format!("h2-cli-sess-{}", crate::platform::random_hex()));
    let home = root.join("home");
    let state = root.join("state");
    let ws_a = root.join("ws-alpha");
    let ws_b = root.join("ws-beta");
    fs::create_dir_all(&ws_a).unwrap();
    fs::create_dir_all(&ws_b).unwrap();
    let cwd_a = normalize_cwd(&ws_a.to_string_lossy());
    let cwd_b = normalize_cwd(&ws_b.to_string_lossy());

    // 1. Claude sessions: ws_a has 2 real sessions + 1 sidechain + 1 subagent; ws_b has 1 session.
    let claude_a = home.join(".claude/projects").join(claude_slug(&cwd_a));
    let claude_b = home.join(".claude/projects").join(claude_slug(&cwd_b));
    fs::create_dir_all(&claude_a).unwrap();
    fs::create_dir_all(&claude_b).unwrap();

    fs::write(
        claude_a.join("sid-alpha-1.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"type":"user","sessionId":"sid-alpha-1","cwd":cwd_a,"timestamp":"2026-11-28T06:00:00Z","message":{"role":"user","content":"Implement auth middleware"}}),
            json!({"type":"assistant","sessionId":"sid-alpha-1","timestamp":"2026-11-28T06:00:05Z","message":{"model":"claude-opus-4-6","content":[{"type":"text","text":"Added auth middleware and tests."}]}}),
        ),
    )
    .unwrap();
    fs::write(
        claude_a.join("sid-alpha-2.jsonl"),
        format!(
            "{}\n{}\n{}\n",
            json!({"type":"user","sessionId":"sid-alpha-2","cwd":cwd_a,"gitBranch":"feat/sessions","timestamp":"2026-11-28T07:00:00Z","message":{"role":"user","content":"Fix token refresh race"}}),
            json!({"type":"assistant","sessionId":"sid-alpha-2","timestamp":"2026-11-28T07:00:10Z","message":{"model":"claude-sonnet-4-6","content":[{"type":"text","text":"Fixed mutex lock ordering."}]}}),
            json!({"type":"custom-title","customTitle":"Token refresh race fix"}),
        ),
    )
    .unwrap();
    fs::write(
        claude_a.join("agent-sub123.jsonl"),
        format!(
            "{}\n",
            json!({"type":"user","sessionId":"agent-sub123","cwd":cwd_a,"message":{"role":"user","content":"subagent noise"}})
        ),
    )
    .unwrap();
    fs::write(
        claude_b.join("sid-beta-1.jsonl"),
        format!(
            "{}\n",
            json!({"type":"user","sessionId":"sid-beta-1","cwd":cwd_b,"message":{"role":"user","content":"Unrelated beta repo task"}})
        ),
    )
    .unwrap();

    let listed_claude =
        list_cli_sessions_in(&home, &state, &cwd_a, "claude", Some("claude"), Some("sid-alpha-1"), None, None);
    assert_eq!(listed_claude.agent, "claude");
    assert_eq!(listed_claude.agent_name, "Claude Code");
    assert_eq!(listed_claude.sessions.len(), 2);
    // Active session bubbles first and is marked current.
    assert_eq!(listed_claude.sessions[0].session_id, "sid-alpha-1");
    assert!(listed_claude.sessions[0].current);
    assert_eq!(listed_claude.sessions[0].resume_command, "claude --dangerously-skip-permissions --resume sid-alpha-1");
    assert_eq!(listed_claude.sessions[1].session_id, "sid-alpha-2");
    assert_eq!(listed_claude.sessions[1].title, "Token refresh race fix");
    assert_eq!(listed_claude.sessions[1].git_branch.as_deref(), Some("feat/sessions"));

    let read_claude = read_cli_session_in(&home, &state, Some(&cwd_a), "claude", "sid-alpha-2", None).unwrap();
    assert_eq!(read_claude.title, "Token refresh race fix");
    assert_eq!(read_claude.turns, 1);
    assert_eq!(read_claude.entries.len(), 2);
    assert_eq!(read_claude.resume_command, "claude --dangerously-skip-permissions --resume sid-alpha-2");

    // 2. Codex sessions with session_index.jsonl title & workspace filtering.
    let codex_day = home.join(".codex/sessions/2026/11/28");
    fs::create_dir_all(&codex_day).unwrap();
    fs::write(
        home.join(".codex/session_index.jsonl"),
        format!("{}\n", json!({"id":"codex-sid-a","thread_name":"Refactor DAG scheduler"})),
    )
    .unwrap();
    fs::write(
        codex_day.join("rollout-2026-11-28T10-00-00-codex-sid-a.jsonl"),
        format!(
            "{}\n{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":"codex-sid-a","cwd":cwd_a,"model":"gpt-5.4","git":{"branch":"main"}}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"Refactor the DAG scheduler queue"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Scheduler refactored cleanly."}]}}),
        ),
    )
    .unwrap();
    fs::write(
        codex_day.join("rollout-2026-11-28T10-05-00-codex-sid-b.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":"codex-sid-b","cwd":cwd_b}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"Other workspace"}}),
        ),
    )
    .unwrap();

    let listed_codex = list_cli_sessions_in(&home, &state, &cwd_a, "codex", None, None, None, None);
    assert_eq!(listed_codex.sessions.len(), 1);
    assert_eq!(listed_codex.sessions[0].session_id, "codex-sid-a");
    assert_eq!(listed_codex.sessions[0].title, "Refactor DAG scheduler");
    assert_eq!(
        listed_codex.sessions[0].resume_command,
        "codex resume --no-daemon --dangerously-bypass-approvals-and-sandbox codex-sid-a"
    );
    let read_codex = read_cli_session_in(&home, &state, Some(&cwd_a), "codex", "codex-sid-a", None).unwrap();
    assert_eq!(read_codex.entries.len(), 2);

    // 3. Cursor sessions.
    let cursor_dir =
        home.join(".cursor/projects").join(cursor_project_slug(&cwd_a)).join("agent-transcripts/cur-sid-9");
    fs::create_dir_all(&cursor_dir).unwrap();
    fs::write(
        cursor_dir.join("cur-sid-9.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"role":"user","message":{"content":"<user_query>Add dark mode toggle</user_query>"}}),
            json!({"role":"assistant","message":{"content":[{"type":"text","text":"Added theme toggle."}]}}),
        ),
    )
    .unwrap();
    let listed_cursor = list_cli_sessions_in(&home, &state, &cwd_a, "cursor", None, None, None, None);
    assert_eq!(listed_cursor.sessions.len(), 1);
    assert_eq!(listed_cursor.sessions[0].title, "Add dark mode toggle");
    assert_eq!(listed_cursor.sessions[0].resume_command, "cursor-agent --yolo --trust --resume cur-sid-9");
    let read_cursor = read_cli_session_in(&home, &state, Some(&cwd_a), "cursor", "cur-sid-9", None).unwrap();
    assert_eq!(read_cursor.entries.len(), 2);

    // 4. Grok sessions.
    let grok_dir = home.join(".grok/sessions").join(grok_project_slug(&cwd_a)).join("grok-sid-9");
    fs::create_dir_all(&grok_dir).unwrap();
    fs::write(
        grok_dir.join("chat_history.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"type":"user","content":[{"type":"text","text":"<user_query>\nAdd dark mode toggle\n</user_query>"}]}),
            json!({"type":"assistant","content":"Added theme toggle.","model_id":"grok-4.6"}),
        ),
    )
    .unwrap();
    let listed_grok = list_cli_sessions_in(&home, &state, &cwd_a, "grok", None, None, None, None);
    assert_eq!(listed_grok.sessions.len(), 1);
    assert_eq!(listed_grok.sessions[0].title, "Add dark mode toggle");
    assert_eq!(listed_grok.sessions[0].resume_command, "grok --always-approve --resume grok-sid-9");

    // 4b. Qoder CN sessions (~/.qoder-cn/projects/<slug>/<sid>.jsonl).
    let qodercn_dir = home.join(".qoder-cn/projects").join(claude_slug(&cwd_a));
    fs::create_dir_all(&qodercn_dir).unwrap();
    fs::write(
        qodercn_dir.join("qcn-sid-1.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"type":"user","sessionId":"qcn-sid-1","cwd":cwd_a,"timestamp":"2026-12-10T07:49:52Z","message":{"role":"user","content":"Implement qodercn CLI support"}}),
            json!({"type":"assistant","sessionId":"qcn-sid-1","cwd":cwd_a,"timestamp":"2026-12-10T07:50:10Z","message":{"role":"assistant","model":"qmodel_latest","content":[{"type":"text","text":"Done!"}]}}),
        ),
    )
    .unwrap();
    let listed_qcn = list_cli_sessions_in(&home, &state, &cwd_a, "qoderclicn", None, None, None, None);
    assert_eq!(listed_qcn.agent, "qodercn");
    assert_eq!(listed_qcn.agent_name, "Qoder CN");
    assert_eq!(listed_qcn.sessions.len(), 1);
    assert_eq!(listed_qcn.sessions[0].title, "Implement qodercn CLI support");
    assert_eq!(listed_qcn.sessions[0].resume_command, "qoderclicn --dangerously-skip-permissions --resume qcn-sid-1");
    let read_qcn = read_cli_session_in(&home, &state, Some(&cwd_a), "qodercn", "qcn-sid-1", None).unwrap();
    assert_eq!(read_qcn.entries.len(), 2);

    // 5. Unified `all` listing aggregates every CLI agent's sessions for `cwd_a` only.
    let listed_all =
        list_cli_sessions_in(&home, &state, &cwd_a, "all", Some("claude"), Some("sid-alpha-1"), None, None);
    assert_eq!(listed_all.agent, "all");
    assert_eq!(listed_all.sessions.len(), 6);
    assert!(listed_all.sessions[0].current);
    assert_eq!(listed_all.sessions[0].agent, "claude");
    assert_eq!(listed_all.sessions[0].session_id, "sid-alpha-1");
    let agents_seen: HashSet<String> = listed_all.sessions.iter().map(|s| s.agent.clone()).collect();
    assert_eq!(
        agents_seen,
        HashSet::from(["claude".into(), "codex".into(), "cursor".into(), "grok".into(), "qodercn".into()])
    );

    let cb_dir = home.join(".codebuddy/projects").join(codebuddy_slug(&cwd_a));
    fs::create_dir_all(&cb_dir).unwrap();
    fs::write(
        cb_dir.join("cb-sid-1.jsonl"),
        concat!(
            r#"{"id":"u1","timestamp":1797395508080,"type":"message","role":"user","content":[{"type":"input_text","text":"Implement codebuddy support"}],"sessionId":"cb-sid-1","cwd":"/tmp/alpha"}"#,
            "\n",
            r#"{"id":"a1","parentId":"u1","timestamp":1797395508900,"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Done."}],"sessionId":"cb-sid-1","cwd":"/tmp/alpha"}"#,
            "\n"
        ),
    )
    .unwrap();
    let listed_cb = list_cli_sessions_in(&home, &state, &cwd_a, "codebuddy", None, None, None, None);
    assert_eq!(listed_cb.sessions.len(), 1);
    assert_eq!(listed_cb.sessions[0].agent, "codebuddy");
    assert_eq!(listed_cb.sessions[0].title, "Implement codebuddy support");
    let read_cb = read_cli_session_in(&home, &state, Some(&cwd_a), "codebuddy", "cb-sid-1", None).unwrap();
    assert_eq!(read_cb.entries.len(), 2);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn worktree_sessions_are_discovered_attributed_and_readable_from_both_sides() {
    if std::process::Command::new("git").arg("--version").output().is_err() {
        return; // no git binary: the porcelain parser tests still cover the logic
    }
    let root = crate::test_tmp().join(format!("h2-wt-sess-{}", crate::platform::random_hex()));
    let home = root.join("home");
    let state = root.join("state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();
    let repo = root.join("repo");
    let wt = root.join("wt-feature");
    fs::create_dir_all(&repo).unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.email=t@example.com", "-c", "user.name=t"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", root.join("gitconfig"))
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-b", "main"]);
    fs::write(repo.join("README.md"), "main\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    git(&["worktree", "add", wt.to_str().unwrap(), "-b", "feature/wt"]);

    let repo_cwd = normalize_cwd(&repo.to_string_lossy());
    let wt_cwd = normalize_cwd(&wt.to_string_lossy());

    // One Claude session per workspace: the main repository and the linked worktree.
    let claude_main = home.join(".claude/projects").join(claude_slug(&repo_cwd));
    let claude_wt = home.join(".claude/projects").join(claude_slug(&wt_cwd));
    fs::create_dir_all(&claude_main).unwrap();
    fs::create_dir_all(&claude_wt).unwrap();
    fs::write(
        claude_main.join("sid-main-1.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"type":"user","sessionId":"sid-main-1","cwd":repo_cwd,"timestamp":"2026-12-01T06:00:00Z","message":{"role":"user","content":"Main repo task"}}),
            json!({"type":"assistant","sessionId":"sid-main-1","timestamp":"2026-12-01T06:00:05Z","message":{"model":"claude-opus-4-6","content":[{"type":"text","text":"Done."}]}}),
        ),
    )
    .unwrap();
    fs::write(
        claude_wt.join("sid-wt-1.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"type":"user","sessionId":"sid-wt-1","cwd":wt_cwd,"gitBranch":"feature/wt","timestamp":"2026-12-01T07:00:00Z","message":{"role":"user","content":"Worktree task"}}),
            json!({"type":"assistant","sessionId":"sid-wt-1","timestamp":"2026-12-01T07:00:05Z","message":{"model":"claude-opus-4-6","content":[{"type":"text","text":"Done in worktree."}]}}),
        ),
    )
    .unwrap();

    // From the main repository: both sessions, correctly attributed.
    let listed = list_cli_sessions_in(&home, &state, &repo_cwd, "all", None, None, None, None);
    let main = listed.sessions.iter().find(|s| s.session_id == "sid-main-1").expect("main session");
    assert!(!main.is_worktree);
    assert!(main.worktree_name.is_none() && main.worktree_branch.is_none());
    assert_eq!(main.cwd.as_deref(), Some(repo_cwd.as_str()));
    let linked = listed
        .sessions
        .iter()
        .find(|s| s.session_id == "sid-wt-1")
        .expect("a linked worktree session is visible from the main repository");
    assert!(linked.is_worktree);
    assert_eq!(linked.cwd.as_deref(), Some(wt_cwd.as_str()));
    assert_eq!(linked.worktree_name.as_deref(), Some("wt-feature"));
    assert_eq!(linked.worktree_branch.as_deref(), Some("feature/wt"));

    // From the linked worktree: the same attribution, both sides visible.
    let listed_wt = list_cli_sessions_in(&home, &state, &wt_cwd, "all", None, None, None, None);
    let main_from_wt = listed_wt
        .sessions
        .iter()
        .find(|s| s.session_id == "sid-main-1")
        .expect("a main-repository session is visible from a linked worktree");
    assert!(!main_from_wt.is_worktree);
    let wt_from_wt = listed_wt.sessions.iter().find(|s| s.session_id == "sid-wt-1").expect("worktree session");
    assert!(wt_from_wt.is_worktree);
    assert_eq!(wt_from_wt.worktree_branch.as_deref(), Some("feature/wt"));

    // session.read works with either the worktree cwd or the main repo cwd.
    let read_wt = read_cli_session_in(&home, &state, Some(&wt_cwd), "claude", "sid-wt-1", None).unwrap();
    assert_eq!(read_wt.entries.len(), 2);
    let read_via_main = read_cli_session_in(&home, &state, Some(&repo_cwd), "claude", "sid-wt-1", None)
        .expect("a worktree session is readable via its repository's other worktree");
    assert_eq!(read_via_main.session_id, "sid-wt-1");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn list_cli_sessions_reconciles_poisoned_active_session_from_transcript_path() {
    let root =
        crate::test_tmp().join(format!("h2-cli-reconcile-{}-{}", std::process::id(), crate::platform::random_hex()));
    let home = root.join("home");
    let state = root.join("state");
    let cwd = root.join("repo");
    fs::create_dir_all(&cwd).unwrap();
    fs::create_dir_all(&state).unwrap();
    let cwd_s = cwd.to_string_lossy().to_string();

    let codex_day = home.join(".codex/sessions/2026/12/19");
    fs::create_dir_all(&codex_day).unwrap();
    let real_sid = "01a28c46-159e-7f22-8eb8-794a91593e3e";
    let real_path = codex_day.join(format!("rollout-2026-12-19T10-00-00-{real_sid}.jsonl"));
    fs::write(
        &real_path,
        format!(
            "{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":real_sid,"cwd":cwd_s}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"Fix view desync"}}),
        ),
    )
    .unwrap();
    let other_sid = "01a28c00-0000-7000-8000-000000000001";
    let other_path = codex_day.join(format!("rollout-2026-12-19T11-00-00-{other_sid}.jsonl"));
    fs::write(
        &other_path,
        format!(
            "{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":other_sid,"cwd":cwd_s}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"Newer unrelated task"}}),
        ),
    )
    .unwrap();
    let real_tp = real_path.to_string_lossy().to_string();

    // Poisoned ephemeral active_session_id (not on disk) reconciles via cli_transcript_path.
    let listed = list_cli_sessions_in(
        &home,
        &state,
        &cwd_s,
        "codex",
        Some("codex"),
        Some("01a28d26-1e98-7971-a9ed-1ff580dd8ae0"),
        Some(&real_tp),
        None,
    );
    assert_eq!(listed.active_session_id.as_deref(), Some(real_sid));
    assert_eq!(listed.sessions[0].session_id, real_sid);
    assert!(listed.sessions[0].current);
    assert!(!listed.sessions[1].current);

    // A valid active_session_id that IS discovered is never overridden by cli_transcript_path.
    let valid =
        list_cli_sessions_in(&home, &state, &cwd_s, "codex", Some("codex"), Some(other_sid), Some(&real_tp), None);
    assert_eq!(valid.active_session_id.as_deref(), Some(other_sid));
    assert_eq!(valid.sessions[0].session_id, other_sid);
    assert!(valid.sessions[0].current);

    // Missing active_session_id also reconciles via cli_transcript_path.
    let missing_sid = list_cli_sessions_in(&home, &state, &cwd_s, "codex", Some("codex"), None, Some(&real_tp), None);
    assert_eq!(missing_sid.active_session_id.as_deref(), Some(real_sid));
    assert!(missing_sid.sessions[0].current);

    // Unrelated/missing transcript path leaves poisoned active_session_id untouched.
    let no_match = list_cli_sessions_in(
        &home,
        &state,
        &cwd_s,
        "codex",
        Some("codex"),
        Some("01a28d26-1e98-7971-a9ed-1ff580dd8ae0"),
        Some(&root.join("missing.jsonl").to_string_lossy()),
        None,
    );
    assert_eq!(no_match.active_session_id.as_deref(), Some("01a28d26-1e98-7971-a9ed-1ff580dd8ae0"));
    assert!(no_match.sessions.iter().all(|s| !s.current));

    let _ = fs::remove_dir_all(&root);
}
