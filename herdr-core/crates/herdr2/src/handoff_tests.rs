use super::*;

#[test]
fn pack_keeps_turn_1_newest_turns_and_omitted_lookup_hint() {
    let mut entries = Vec::new();
    for t in 1..=12u64 {
        let padding = "x".repeat(1200);
        entries.push(Entry::User {
            turn: t,
            from: None,
            text: format!("user turn {t}: {padding}"),
            attachments: vec![],
            ts_ms: t,
        });
        entries.push(Entry::Assistant {
            turn: t,
            text: format!("assistant turn {t}: {padding}"),
            attachments: vec![],
            ts_ms: t + 100,
        });
    }
    entries.push(Entry::Plan { turn: 11, items: vec!["Step A".into(), "Step B".into()], ts_ms: 999 });

    let pkg = build_handoff_package(&HandoffBuildInput {
        kind: LineageKind::Handoff,
        source_address: "a1",
        source_provider: Some("claude"),
        source_session_id: Some("sess-123"),
        source_model: Some("claude-sonnet-4"),
        cwd: None,
        entries: &entries,
        from_turn: None,
        to_turn: None,
        max_bytes: 8 * 1024,
        note: Some("Continue implementation"),
        is_zh: false,
        worktree_origin: None,
        omitted_summary: None,
    });

    assert!(pkg.bytes <= 8 * 1024, "package exceeded budget: {}", pkg.bytes);
    assert!(pkg.included_turns.contains(&1), "Turn 1 must be preserved");
    assert!(pkg.included_turns.contains(&12), "Latest turn must be preserved");
    assert!(!pkg.omitted_turns.is_empty(), "Middle turns should be omitted under 8 KiB budget");
    assert!(pkg.markdown.contains("Original Objective (Turn 1)"));
    assert!(pkg.markdown.contains("Step A"));
    assert!(pkg.markdown.contains("h2 read a1 --from-turn"));

    // When omitted_summary is provided, it is embedded ahead of the lookup hint within budget.
    let pkg_distilled = build_handoff_package(&HandoffBuildInput {
        kind: LineageKind::Handoff,
        source_address: "a1",
        source_provider: Some("claude"),
        source_session_id: Some("sess-123"),
        source_model: Some("claude-sonnet-4"),
        cwd: None,
        entries: &entries,
        from_turn: None,
        to_turn: None,
        max_bytes: 8 * 1024,
        note: Some("Continue implementation"),
        is_zh: true,
        worktree_origin: None,
        omitted_summary: Some("- **已排除的错误方案：** 不要使用全局锁"),
    });
    assert!(pkg_distilled.bytes <= 8 * 1024);
    assert!(pkg_distilled.markdown.contains("省略轮次语义记忆蒸馏"));
    assert!(pkg_distilled.markdown.contains("不要使用全局锁"));
    assert!(pkg_distilled.markdown.contains("h2 read a1 --from-turn"));
}

#[test]
fn turn_range_formatting_and_pty_defaults() {
    assert_eq!(format_turn_ranges(&[2, 3, 4, 7, 9, 10]), "2-4, 7, 9-10");
    assert_eq!(default_pty_argv("claude"), vec!["claude", "--dangerously-skip-permissions"]);
    assert_eq!(default_pty_argv("codex")[0], "codex");
    assert_eq!(default_pty_argv("zcode"), vec!["zcode", "--mode", "yolo"]);
    assert_eq!(default_pty_argv("zcode-cli"), vec!["zcode", "--mode", "yolo"]);
    assert_eq!(default_pty_argv("cursor"), vec!["cursor-agent", "--yolo", "--trust"]);
    assert_eq!(default_pty_argv("cursor-agent"), vec!["cursor-agent", "--yolo", "--trust"]);
    assert_eq!(default_pty_argv("grok"), vec!["grok", "--always-approve"]);
    let wrapped = wrap_handoff_envelope(LineageKind::Fork, "t2", "# Body\nhi");
    assert_eq!(strip_h2_envelope(&format!("{wrapped}\n\nnext prompt")), "next prompt");
}

#[test]
fn side_chat_package_includes_read_only_constraint_and_fork_worktree_roundtrips() {
    let pkg = build_handoff_package(&HandoffBuildInput {
        kind: LineageKind::SideChat,
        source_address: "t1",
        source_provider: Some("claude"),
        source_session_id: None,
        source_model: None,
        cwd: None,
        entries: &[Entry::User {
            turn: 1,
            from: None,
            text: "Check caching strategy".into(),
            attachments: vec![],
            ts_ms: 1,
        }],
        from_turn: None,
        to_turn: None,
        max_bytes: 8 * 1024,
        note: None,
        is_zh: false,
        worktree_origin: None,
        omitted_summary: None,
    });
    assert!(pkg.markdown.contains("Read-Only Side Chat"));
    assert!(pkg.markdown.contains("Do NOT modify workspace files"));

    let zh_pkg = build_handoff_package(&HandoffBuildInput {
        kind: LineageKind::Handoff,
        source_address: "t1",
        source_provider: Some("claude"),
        source_session_id: None,
        source_model: None,
        cwd: None,
        entries: &[Entry::User {
            turn: 1, from: None, text: "检查缓存策略".into(), attachments: vec![], ts_ms: 1
        }],
        from_turn: None,
        to_turn: None,
        max_bytes: 8 * 1024,
        note: None,
        is_zh: true,
        worktree_origin: None,
        omitted_summary: None,
    });
    assert!(zh_pkg.markdown.contains("会话模式：上下文接力"));
    assert!(zh_pkg.markdown.contains("本轮不要修改任何文件"));

    // Verify fork worktree creation carries uncommitted edits and merges back cleanly.
    let root = crate::test_tmp().join(format!("h2-fork-wt-{}", crate::platform::random_hex()));
    let repo = root.join("repo");
    let state = root.join("state");
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |cwd: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-C", &cwd.to_string_lossy()])
            .args(args)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@local")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@local")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    };
    run_git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("app.txt"), "base\n").unwrap();
    run_git(&repo, &["add", "app.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "init"]);
    // Uncommitted edit in origin repo must be rejected by preflight check.
    std::fs::write(repo.join("app.txt"), "base\norigin-dirty\n").unwrap();
    let blocked = crate::drove::integrate::create_fork_worktree(&state, &repo.to_string_lossy(), "t1").unwrap_err();
    assert!(blocked.contains("\"code\":\"dirty_worktree\""), "expected dirty_worktree blocker: {blocked}");

    // Commit the edit so origin repo is clean, then fork worktree succeeds directly off HEAD.
    run_git(&repo, &["add", "app.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "origin clean"]);

    let (wt, branch) = crate::drove::integrate::create_fork_worktree(&state, &repo.to_string_lossy(), "t1").unwrap();
    let wt_path = Path::new(&wt);
    assert!(wt_path.is_dir());
    assert_eq!(branch, "herdr/fork-t1");
    assert_eq!(std::fs::read_to_string(wt_path.join("app.txt")).unwrap(), "base\norigin-dirty\n");

    // Fork worktree must be on a real branch (not detached HEAD) so the agent can commit freely.
    let head_branch = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .args(["-C", &wt, "rev-parse", "--abbrev-ref", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();
    assert_eq!(head_branch, branch, "fork worktree must not be detached HEAD");

    // Commit a file on the fork branch + leave one uncommitted edit, then inspect (read-only).
    std::fs::write(wt_path.join("fork_committed.txt"), "committed on fork\n").unwrap();
    run_git(wt_path, &["add", "fork_committed.txt"]);
    run_git(wt_path, &["commit", "-q", "-m", "fork feature"]);
    std::fs::write(wt_path.join("fork_wip.txt"), "wip\n").unwrap();

    let summary = crate::drove::integrate::inspect_fork_worktree(&repo.to_string_lossy(), &wt, Some(&branch));
    assert_eq!(summary.branch, branch);
    assert!(summary.ahead_commits.iter().any(|c| c.contains("fork feature")), "summary={summary:?}");
    assert!(summary.dirty_files.iter().any(|f| f.contains("fork_wip.txt")), "summary={summary:?}");
    assert!(wt_path.is_dir(), "inspect must never delete the worktree");

    // Cleanup preserves dirty fork worktrees and unmerged fork branches so edits/commits are never lost.
    crate::drove::integrate::cleanup_fork_worktree(&repo.to_string_lossy(), wt_path, Some(&branch));
    assert!(wt_path.exists(), "dirty fork worktree must be preserved on cleanup");
    let branch_exists = std::process::Command::new("git")
        .args(["-C", &repo.to_string_lossy(), "rev-parse", "--verify", &format!("refs/heads/{branch}")])
        .output()
        .unwrap()
        .status
        .success();
    assert!(branch_exists, "fork branch must be preserved while worktree is dirty");

    // Once uncommitted edits are cleaned, unmerged fork branch stays while clean worktree dir is removed.
    std::fs::remove_file(wt_path.join("fork_wip.txt")).unwrap();
    crate::drove::integrate::cleanup_fork_worktree(&repo.to_string_lossy(), wt_path, Some(&branch));
    assert!(!wt_path.exists(), "clean worktree dir should be removed on cleanup");
    let branch_exists = std::process::Command::new("git")
        .args(["-C", &repo.to_string_lossy(), "rev-parse", "--verify", &format!("refs/heads/{branch}")])
        .output()
        .unwrap()
        .status
        .success();
    assert!(branch_exists, "unmerged fork branch must be preserved on cleanup");

    // Once the fork branch has genuinely been merged into HEAD, cleanup removes the branch too.
    run_git(&repo, &["merge", "--ff-only", &branch]);
    crate::drove::integrate::cleanup_fork_worktree(&repo.to_string_lossy(), wt_path, Some(&branch));
    let branch_exists = std::process::Command::new("git")
        .args(["-C", &repo.to_string_lossy(), "rev-parse", "--verify", &format!("refs/heads/{branch}")])
        .output()
        .unwrap()
        .status
        .success();
    assert!(!branch_exists, "merged fork branch must be deleted on cleanup");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn worktree_fork_rewrites_origin_paths_and_injects_isolation_rules() {
    let origin = "/home/user/proj";
    let wt = "/home/user/.local/state/herdr2/worktrees/forks/proj-fk1";
    assert_eq!(
        rewrite_origin_paths(
            "Edit /home/user/proj/calc.py and keep /home/user/proj-other/calc.py and /home/user/proj，完成",
            origin,
            wt
        ),
        format!("Edit {wt}/calc.py and keep /home/user/proj-other/calc.py and {wt}，完成")
    );

    let entries = vec![
        Entry::User {
            turn: 1,
            from: None,
            text: "请修改 /home/user/proj/calc.py 添加乘法".into(),
            attachments: vec![],
            ts_ms: 1,
        },
        Entry::ToolCall {
            turn: 1,
            id: "tc1".into(),
            title: "Write /home/user/proj/calc.py".into(),
            tool_kind: None,
            status: "completed".into(),
            detail: None,
            attachments: vec![],
            ts_ms: 2,
        },
        Entry::Assistant {
            turn: 1,
            text: "已更新 `/home/user/proj/calc.py`，未动 `/home/user/proj2/x.py`。".into(),
            attachments: vec![],
            ts_ms: 3,
        },
    ];

    let pkg_zh = build_handoff_package(&HandoffBuildInput {
        kind: LineageKind::Fork,
        source_address: "t1",
        source_provider: Some("claude"),
        source_session_id: None,
        source_model: None,
        cwd: Some(wt),
        entries: &entries,
        from_turn: None,
        to_turn: None,
        max_bytes: 16 * 1024,
        note: None,
        is_zh: true,
        worktree_origin: Some(origin),
        omitted_summary: None,
    });
    assert!(pkg_zh.markdown.contains("Worktree 隔离约束"));
    assert!(pkg_zh.markdown.contains(&format!("Write {wt}/calc.py")));
    assert!(!pkg_zh.markdown.contains(&format!("Write {origin}/calc.py")));
    assert!(pkg_zh.markdown.contains("/home/user/proj2/x.py"));

    let pkg_en = build_handoff_package(&HandoffBuildInput {
        kind: LineageKind::Fork,
        source_address: "t1",
        source_provider: Some("claude"),
        source_session_id: None,
        source_model: None,
        cwd: Some(wt),
        entries: &entries,
        from_turn: None,
        to_turn: None,
        max_bytes: 16 * 1024,
        note: None,
        is_zh: false,
        worktree_origin: Some(origin),
        omitted_summary: None,
    });
    assert!(pkg_en.markdown.contains("Worktree Isolation Rules (STRICT)"));
    assert!(pkg_en.markdown.contains(&format!("Write {wt}/calc.py")));
}

#[test]
fn send_context_package_uses_collaborative_framing_and_user_note() {
    let entries = vec![
        Entry::User { turn: 1, from: None, text: "Check auth timeout".into(), attachments: vec![], ts_ms: 1 },
        Entry::Assistant { turn: 1, text: "Found 5s timeout in auth.rs".into(), attachments: vec![], ts_ms: 2 },
    ];
    let pkg_zh = build_pair_or_send_pkg(
        &entries,
        LineageKind::SendContext,
        "t1",
        "claude",
        Some("请帮我顺手看看是否需要加单元测试"),
        true,
    );
    assert!(pkg_zh.markdown.contains("发送上下文"));
    assert!(pkg_zh.markdown.contains("## 用户备注"));
    assert!(pkg_zh.markdown.contains("请帮我顺手看看是否需要加单元测试"));
    assert!(!pkg_zh.markdown.contains("本轮不要修改任何文件"));
    assert!(pkg_zh.markdown.contains("Found 5s timeout in auth.rs"));

    let pkg_en = build_pair_or_send_pkg(
        &entries,
        LineageKind::SendContext,
        "a2",
        "codex",
        Some("Please review and suggest a fix"),
        false,
    );
    assert!(pkg_en.markdown.contains("Shared Context"));
    assert!(pkg_en.markdown.contains("## User Note"));
    assert!(pkg_en.markdown.contains("Please review and suggest a fix"));
    assert!(!pkg_en.markdown.contains("do NOT modify any files"));
}

#[test]
fn pair_context_package_uses_pair_sync_mode_without_fork_constraints() {
    let entries = vec![
        Entry::User { turn: 1, from: None, text: "Check auth timeout".into(), attachments: vec![], ts_ms: 1 },
        Entry::Assistant { turn: 1, text: "Found 5s timeout in auth.rs".into(), attachments: vec![], ts_ms: 2 },
    ];
    let pkg_zh = build_pair_context_package(&HandoffBuildInput {
        kind: LineageKind::SendContext,
        source_address: "t1",
        source_provider: Some("agy"),
        source_session_id: None,
        source_model: None,
        cwd: None,
        entries: &entries,
        from_turn: None,
        to_turn: None,
        max_bytes: 8 * 1024,
        note: Some("先跑测试再修"),
        is_zh: true,
        worktree_origin: None,
        omitted_summary: None,
    });
    assert!(pkg_zh.markdown.contains("## 会话模式：副手协同"));
    assert!(pkg_zh.markdown.contains("- **类型：** `pair`"));
    assert!(pkg_zh.markdown.contains("## 主会话备注"));
    assert!(pkg_zh.markdown.contains("先跑测试再修"));
    assert!(pkg_zh.markdown.contains("[Pair Dispatch ...]"));
    assert!(!pkg_zh.markdown.contains("会话分叉"));
    assert!(!pkg_zh.markdown.contains("不要修改任何文件"));

    let pkg_en = build_pair_context_package(&HandoffBuildInput {
        kind: LineageKind::SendContext,
        source_address: "t1",
        source_provider: Some("agy"),
        source_session_id: None,
        source_model: None,
        cwd: None,
        entries: &entries,
        from_turn: None,
        to_turn: None,
        max_bytes: 8 * 1024,
        note: Some("run tests first"),
        is_zh: false,
        worktree_origin: None,
        omitted_summary: None,
    });
    assert!(pkg_en.markdown.contains("# Pair Sync Context Package (from `t1`)"));
    assert!(pkg_en.markdown.contains("## Session Mode: Paired Sub-Agent"));
    assert!(pkg_en.markdown.contains("- **Kind:** `pair`"));
    assert!(pkg_en.markdown.contains("## Main Session Note"));
    assert!(pkg_en.markdown.contains("run tests first"));
    assert!(pkg_en.markdown.contains("[Pair Dispatch ...]"));
    assert!(!pkg_en.markdown.contains("Forked Exploration"));
    assert!(!pkg_en.markdown.contains("do NOT modify any files"));

    let wrapped = wrap_context_envelope("pair", "t1", &pkg_en.markdown);
    assert!(wrapped.starts_with("<herdr2-handoff kind=\"pair\" from=\"t1\">"));
    assert!(wrapped.ends_with("</herdr2-handoff>"));
    assert_eq!(strip_h2_envelope(&format!("{wrapped}\n\nnext prompt")), "next prompt");
    assert!(wrap_context_envelope("pair", "t1", "   ").is_empty());
}

fn build_pair_or_send_pkg(
    entries: &[Entry],
    kind: LineageKind,
    source_address: &str,
    source_provider: &str,
    note: Option<&str>,
    is_zh: bool,
) -> HandoffPackage {
    build_handoff_package(&HandoffBuildInput {
        kind,
        source_address,
        source_provider: Some(source_provider),
        source_session_id: None,
        source_model: None,
        cwd: None,
        entries,
        from_turn: None,
        to_turn: None,
        max_bytes: 16 * 1024,
        note,
        is_zh,
        worktree_origin: None,
        omitted_summary: None,
    })
}
