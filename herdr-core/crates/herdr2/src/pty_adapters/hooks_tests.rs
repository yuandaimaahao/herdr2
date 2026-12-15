use super::*;

#[test]
fn extract_and_build_recovery_argv_covers_claude_codex_agy_and_powershell() {
    let root = crate::test_tmp().join(format!("h2-cli-rec-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&root).unwrap();
    let hooks_dir = root.join("hooks");
    let cwd = root.to_string_lossy().to_string();

    // 1. POSIX wrapped Claude launch with existing non-empty transcript -> resumes with --resume
    let claude_tpath = root.join("sid-claude-1.jsonl");
    std::fs::write(&claude_tpath, "{\"type\":\"user\"}\n").unwrap();
    let wrapped_claude = vec![
        "/bin/zsh".into(),
        "-lic".into(),
        "\"$@\"; exec \"$0\" -li".into(),
        "/bin/zsh".into(),
        "claude".into(),
        "--dangerously-skip-permissions".into(),
        "--session-id".into(),
        "sid-claude-1".into(),
    ];
    let saved =
        extract_saved_cli_from_argv(&wrapped_claude, None, None, Some(claude_tpath.to_string_lossy().to_string()))
            .expect("should extract claude");
    assert_eq!(saved.kind, "claude");
    assert_eq!(saved.session_id.as_deref(), Some("sid-claude-1"));
    assert_eq!(saved.wrapper_shell.as_deref(), Some("/bin/zsh"));

    let plan = build_recovery_argv(&saved, &cwd, &["/bin/sh".into()], &hooks_dir, "/usr/bin/h2")
        .expect("claude recovery plan");
    assert!(plan.resumed_existing);
    assert_eq!(plan.session_id.as_deref(), Some("sid-claude-1"));
    assert!(plan.cli_argv.windows(2).any(|w| w == ["--resume", "sid-claude-1"]));
    assert!(plan.cli_argv.iter().any(|a| a == "--dangerously-skip-permissions"));
    assert!(plan.cli_argv.iter().any(|a| a == "--settings"));
    assert_eq!(plan.argv.first().map(String::as_str), Some("/bin/zsh"));

    // 2. Claude 0-turn / missing transcript -> clean fresh session with new --session-id (no --resume)
    let missing_claude = crate::terminals::SavedCliResume {
        transcript_path: Some(root.join("missing.jsonl").to_string_lossy().to_string()),
        ..saved
    };
    let fresh_plan = build_recovery_argv(&missing_claude, &cwd, &["/bin/sh".into()], &hooks_dir, "/usr/bin/h2")
        .expect("claude fresh fallback");
    assert!(!fresh_plan.resumed_existing);
    assert!(!fresh_plan.cli_argv.iter().any(|a| a == "--resume"));
    assert!(fresh_plan.cli_argv.iter().any(|a| a == "--session-id"));
    assert_ne!(fresh_plan.session_id.as_deref(), Some("sid-claude-1"));

    // 3. Codex with existing non-empty rollout -> `codex resume <sid> ...`
    let codex_tpath = root.join("rollout-codex.jsonl");
    std::fs::write(&codex_tpath, "{\"type\":\"session_meta\",\"payload\":{\"id\":\"codex-sid-9\"}}\n").unwrap();
    let saved_codex = crate::terminals::SavedCliResume {
        kind: "codex".into(),
        session_id: Some("codex-sid-9".into()),
        transcript_path: Some(codex_tpath.to_string_lossy().to_string()),
        cli_argv: vec!["codex".into(), "--dangerously-bypass-approvals-and-sandbox".into()],
        wrapper_shell: Some("/bin/bash".into()),
    };
    let codex_plan = build_recovery_argv(&saved_codex, &cwd, &["/bin/sh".into()], &hooks_dir, "/usr/bin/h2")
        .expect("codex recovery plan");
    assert!(codex_plan.resumed_existing);
    assert_eq!(&codex_plan.cli_argv[..3], ["codex", "resume", "codex-sid-9"]);
    assert!(codex_plan.cli_argv.iter().any(|a| a == "--no-daemon"));

    // 4. Agy with existing non-empty transcript -> `agy ... --conversation <cid>`
    let agy_tpath = root.join("agy-log.jsonl");
    std::fs::write(&agy_tpath, "{\"turn\":1}\n").unwrap();
    let saved_agy = crate::terminals::SavedCliResume {
        kind: "agy".into(),
        session_id: Some("conv-xyz".into()),
        transcript_path: Some(agy_tpath.to_string_lossy().to_string()),
        cli_argv: vec!["agy".into(), "--dangerously-skip-permissions".into()],
        wrapper_shell: Some("/bin/zsh".into()),
    };
    let agy_plan = build_recovery_argv(&saved_agy, &cwd, &["/bin/sh".into()], &hooks_dir, "/usr/bin/h2")
        .expect("agy recovery plan");
    assert!(agy_plan.resumed_existing);
    assert!(agy_plan.cli_argv.windows(2).any(|w| w == ["--conversation", "conv-xyz"]));
    assert!(agy_plan.cli_argv.iter().any(|a| a == "--dangerously-skip-permissions"));

    // 5. Windows PowerShell wrapper extraction & reconstruction preserves ExecutionPolicy Bypass
    let ps_argv = vec![
        "pwsh.exe".into(),
        "-ExecutionPolicy".into(),
        "Bypass".into(),
        "-NoExit".into(),
        "-Command".into(),
        "& 'claude' '--dangerously-skip-permissions'".into(),
    ];
    assert_eq!(PtyCliKind::detect(&ps_argv), PtyCliKind::Claude);
    let ps_saved = extract_saved_cli_from_argv(
        &ps_argv,
        None,
        Some("sid-claude-1".into()),
        Some(claude_tpath.to_string_lossy().to_string()),
    )
    .expect("extract powershell claude");
    assert_eq!(ps_saved.wrapper_shell.as_deref(), Some("pwsh.exe"));
    let ps_plan = build_recovery_argv(&ps_saved, &cwd, &["pwsh.exe".into()], &hooks_dir, "h2.exe")
        .expect("powershell recovery plan");
    assert!(ps_plan.resumed_existing);
    assert_eq!(ps_plan.argv[0], "pwsh.exe");
    assert!(ps_plan.argv.windows(2).any(|w| w == ["-ExecutionPolicy", "Bypass"]));
    assert!(ps_plan.argv.last().unwrap().contains("'--resume' 'sid-claude-1'"));

    // 6. Windows cmd.exe wrapper & node.exe npm shim extraction + cmd.exe /d /k recovery
    let node_claude = vec![
        "C:\\Program Files\\nodejs\\node.exe".into(),
        "C:\\Users\\dev\\AppData\\Roaming\\npm\\node_modules\\@anthropic-ai\\claude-code\\cli.js".into(),
        "--dangerously-skip-permissions".into(),
        "--session-id".into(),
        "sid-claude-1".into(),
    ];
    assert_eq!(PtyCliKind::detect(&node_claude), PtyCliKind::Claude);
    let node_saved = extract_saved_cli_from_argv(
        &node_claude,
        Some("cmd.exe"),
        None,
        Some(claude_tpath.to_string_lossy().to_string()),
    )
    .expect("extract node-wrapped claude");
    assert_eq!(node_saved.kind, "claude");
    assert_eq!(node_saved.cli_argv[0], "claude");
    assert_eq!(node_saved.session_id.as_deref(), Some("sid-claude-1"));
    assert_eq!(node_saved.wrapper_shell.as_deref(), Some("cmd.exe"));
    let cmd_plan = build_recovery_argv(&node_saved, &cwd, &["cmd.exe".into()], &hooks_dir, "h2.exe")
        .expect("cmd.exe recovery plan");
    assert!(cmd_plan.resumed_existing);
    assert_eq!(&cmd_plan.argv[..3], ["cmd.exe", "/d", "/k"]);
    assert!(cmd_plan.argv[3].contains("--resume sid-claude-1"));
    assert_eq!(PtyCliKind::detect(&cmd_plan.argv), PtyCliKind::Claude);
    assert_eq!(terminal_shell_executable(&cmd_plan.argv).as_deref(), Some("cmd.exe"));

    // 7. Plain shell / non-CLI returns None
    assert!(extract_saved_cli_from_argv(&["/bin/zsh".into(), "-li".into()], None, None, None).is_none());
    assert!(extract_saved_cli_from_argv(&["vim".into(), "foo.rs".into()], None, None, None).is_none());

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn zcode_is_recognized_however_it_is_started_and_relaunched_with_its_own_session() {
    // Linux and macOS see only the title the CLI gives its process.
    assert_eq!(PtyCliKind::detect(&["zcode-cli".into()]), PtyCliKind::Zcode);
    // The command as typed, or as Herdr2 starts it from its menu.
    assert_eq!(PtyCliKind::detect(&["zcode".into(), "--mode".into(), "yolo".into()]), PtyCliKind::Zcode);
    // Through the Node it ships with: what Windows shows of the process.
    let bundled = vec![
        "C:\\Users\\dev\\.zcode\\server\\releases\\3.19.1\\runtime\\node.exe".to_string(),
        "C:\\Users\\dev\\.zcode\\server\\releases\\3.19.1\\runtime\\zcode.cjs".to_string(),
        "--mode".to_string(),
        "yolo".to_string(),
    ];
    assert_eq!(PtyCliKind::detect(&bundled), PtyCliKind::Zcode);
    let saved = extract_saved_cli_from_argv(&bundled, None, None, None).expect("zcode through Node");
    assert_eq!(saved.kind, "zcode");
    assert_eq!(saved.cli_argv[0], "zcode");
    // The desktop app of the same name is not the CLI.
    assert_eq!(PtyCliKind::detect_cmd_token("/opt/ZCode/zcode"), PtyCliKind::Generic);
    assert_eq!(PtyCliKind::from_str_name("zcode"), PtyCliKind::Zcode);

    let root = crate::test_tmp().join(format!("h2-cli-zcode-{}", crate::platform::random_hex()));
    let hooks_dir = root.join("hooks");
    let sid = "sess_0f1e2d3c-aaaa-4bbb-8ccc-000000000001";

    // No transcript to check: a session id is in hand only once ZCode's first prompt came
    // with it. Anything that isn't one of its ids is not resumed.
    assert_eq!(verify_cli_session_exists(PtyCliKind::Zcode, "/nowhere", Some(sid), None).as_deref(), Some(sid));
    assert_eq!(verify_cli_session_exists(PtyCliKind::Zcode, "/nowhere", Some("uuid-1"), None), None);
    assert_eq!(verify_cli_session_exists(PtyCliKind::Zcode, "/nowhere", None, Some("/nowhere/x.jsonl")), None);

    // After a restart: the session again, with the flags it was started with.
    let launched = vec![
        "/bin/zsh".to_string(),
        "-lic".to_string(),
        "\"$@\"; exec \"$0\" -li".to_string(),
        "/bin/zsh".to_string(),
        "zcode".to_string(),
        "--mode".to_string(),
        "yolo".to_string(),
        "--resume".to_string(),
        sid.to_string(),
    ];
    let saved = extract_saved_cli_from_argv(&launched, None, None, None).expect("zcode");
    assert_eq!(saved.kind, "zcode");
    assert_eq!(saved.session_id.as_deref(), Some(sid));
    let plan = build_recovery_argv(&saved, "/", &["/bin/sh".into()], &hooks_dir, "/usr/bin/h2").expect("plan");
    assert!(plan.resumed_existing);
    assert_eq!(plan.cli_argv, ["zcode", "--mode", "yolo", "--resume", sid]);
    assert_eq!(plan.argv.first().map(String::as_str), Some("/bin/zsh"));
    // No session known (the pane closed before its first prompt): a new one, same flags.
    let fresh = crate::terminals::SavedCliResume { session_id: None, ..saved };
    let plan = build_recovery_argv(&fresh, "/", &["/bin/sh".into()], &hooks_dir, "/usr/bin/h2").expect("plan");
    assert!(!plan.resumed_existing);
    assert_eq!(plan.cli_argv, ["zcode", "--mode", "yolo"]);

    // Rolling back: to a turn, the same session; to 0, a new one.
    let back = build_rollback_argv(PtyCliKind::Zcode, &launched, &hooks_dir, "/usr/bin/h2", 1, Some(sid));
    assert!(back.windows(2).any(|w| w == ["--resume", sid]), "{back:?}");
    assert_eq!(back.len(), launched.len(), "{back:?}");
    let start_over = build_rollback_argv(PtyCliKind::Zcode, &launched, &hooks_dir, "/usr/bin/h2", 0, None);
    assert!(!start_over.iter().any(|a| a == "--resume" || a == sid), "{start_over:?}");

    // Typed by hand in a shell: all the foreground process shows is its title.
    let by_hand = build_rollback_argv_for_terminal(
        PtyCliKind::Zcode,
        &["/bin/zsh".to_string()],
        Some(&["zcode-cli".to_string()]),
        &hooks_dir,
        "/usr/bin/h2",
        2,
        Some(sid),
    );
    assert_eq!(by_hand[0], "/bin/zsh");
    assert!(by_hand.windows(3).any(|w| w == ["zcode", "--resume", sid]), "{by_hand:?}");
}

#[test]
fn agy_session_id_extraction_returns_brain_uuid_and_rejects_transcript_full() {
    let cid = "4309fd8c-e5e1-4860-b9cf-ea8fa38f3fa7";
    let full = PathBuf::from(format!(
        "/home/u/.gemini/antigravity-cli/brain/{cid}/.system_generated/logs/transcript_full.jsonl"
    ));
    let compact =
        PathBuf::from(format!("/home/u/.gemini/antigravity-cli/brain/{cid}/.system_generated/logs/transcript.jsonl"));
    assert_eq!(session_id_from_transcript("agy", &full).as_deref(), Some(cid));
    assert_eq!(session_id_from_transcript("agy", &compact).as_deref(), Some(cid));

    let bogus_argv = vec![
        "/home/u/.local/bin/agy.real".to_string(),
        "--dangerously-skip-permissions".to_string(),
        "--conversation".to_string(),
        "transcript_full".to_string(),
    ];
    let saved = extract_saved_cli_from_argv(&bogus_argv, None, None, None).expect("agy saved");
    assert_eq!(saved.kind, "agy");
    assert_eq!(saved.session_id, None, "bogus transcript_full must not be captured as agy session_id");
}

#[test]
fn codex_notify_override_normalizes_windows_paths_for_git_bash_and_powershell() {
    assert_eq!(
        codex_notify_override(r"D:\Users\alice\AppData\Local\Programs\h2\h2.exe"),
        "notify=['D:/Users/alice/AppData/Local/Programs/h2/h2.exe','checkpoint','hook','--source','codex-notify']"
    );
    assert_eq!(
        codex_notify_override(r"\\?\C:\Program Files\Herdr2\h2.exe"),
        "notify=['C:/Program Files/Herdr2/h2.exe','checkpoint','hook','--source','codex-notify']"
    );
    assert_eq!(
        codex_notify_override(r"\\?\UNC\fileserver\share\h2.exe"),
        "notify=['//fileserver/share/h2.exe','checkpoint','hook','--source','codex-notify']"
    );
    // Paths containing single quotes fall back to JSON double-quoted strings with forward slashes (no `\\`).
    let apos = codex_notify_override(r"C:\Users\O'Brien\h2.exe");
    assert_eq!(apos, "notify=[\"C:/Users/O'Brien/h2.exe\",\"checkpoint\",\"hook\",\"--source\",\"codex-notify\"]");
    assert!(!apos.contains('\\'), "Windows codex notify must not emit backslashes: {apos}");

    let dir = crate::test_tmp().join(format!("h2-codex-win-notify-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&dir).unwrap();
    let rebuilt = build_rollback_argv(
        PtyCliKind::Codex,
        &["codex".into(), "--no-daemon".into()],
        &dir,
        r"D:\Users\alice\AppData\Local\Programs\h2\h2.exe",
        0,
        None,
    );
    let notify = rebuilt.iter().find(|a| a.starts_with("notify=")).expect("notify arg");
    assert!(!notify.contains('\\'), "rollback codex notify must not contain backslashes: {notify}");
    assert!(notify.contains("D:/Users/alice/AppData/Local/Programs/h2/h2.exe"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn codex_post_compact_hook_override_injects_once_and_preserves_existing_hooks() {
    assert_eq!(
        codex_user_prompt_hook_override("/usr/bin/h2").unwrap(),
        "hooks.UserPromptSubmit=[{hooks=[{type='command',command='/usr/bin/h2 checkpoint hook --source codex --phase pre'}]}]"
    );
    assert_eq!(
        codex_post_compact_hook_override("/usr/bin/h2").unwrap(),
        "hooks.PostCompact=[{hooks=[{type='command',command='/usr/bin/h2 checkpoint hook --source codex --phase postcompact'}]}]"
    );
    let win = codex_post_compact_hook_override(r"D:\Users\alice\AppData\Local\Programs\h2\h2.exe").unwrap();
    assert!(
        win.contains(
            "D:/Users/alice/AppData/Local/Programs/h2/h2.exe checkpoint hook --source codex --phase postcompact"
        ),
        "{win}"
    );
    assert!(!win.contains('\\'), "Windows override must not emit backslashes: {win}");
    let quoted = codex_post_compact_hook_override(r"\\?\C:\Program Files\Herdr2\h2.exe").unwrap();
    assert!(quoted.contains(r#""C:/Program Files/Herdr2/h2.exe" checkpoint hook"#), "{quoted}");
    let apos = codex_post_compact_hook_override(r"C:\Users\O'Brien\h2.exe").unwrap();
    assert!(apos.contains(r#"hooks.PostCompact=[{hooks=[{type="command",command="#), "{apos}");
    assert!(!apos.contains('\\'), "{apos}");

    let hook_args = |argv: &[String], key: &str| {
        let mut out = Vec::new();
        for arg in argv {
            if let Some(rest) = arg.strip_prefix("-c")
                && rest.starts_with(key)
            {
                out.push(rest.to_string());
            }
        }
        for w in argv.windows(2) {
            if w[0] == "-c" && w[1].starts_with(key) {
                out.push(w[1].clone());
            }
        }
        out
    };

    let root = crate::test_tmp().join(format!("h2-codex-hooks-{}", crate::platform::random_hex()));
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Arc::new(Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap());
    let mut env = BTreeMap::new();
    let mut argv = vec!["codex".to_string(), "--no-daemon".into()];
    let launched = prepare_pty_launch(&core, 1, &mut argv, &mut env);
    assert_eq!(launched.kind, PtyCliKind::Codex);
    let post = hook_args(&argv, "hooks.PostCompact=");
    assert_eq!(post.len(), 1, "{argv:?}");
    assert!(post[0].contains("--source codex --phase postcompact"), "{post:?}");
    assert_eq!(hook_args(&argv, "hooks.UserPromptSubmit=").len(), 1, "{argv:?}");
    assert_eq!(hook_args(&argv, "notify=").len(), 1, "{argv:?}");
    prepare_pty_launch(&core, 1, &mut argv, &mut env);
    assert_eq!(hook_args(&argv, "hooks.PostCompact=").len(), 1, "duplicate hook on relaunch: {argv:?}");
    assert_eq!(hook_args(&argv, "hooks.UserPromptSubmit=").len(), 1, "duplicate prompt hook: {argv:?}");

    let custom_post = "hooks.PostCompact=[{hooks=[{type='command',command='custom-post'}]}]";
    let custom_prompt = "hooks.UserPromptSubmit=[{hooks=[{type='command',command='custom-pre'}]}]";
    let mut custom = vec![
        "codex".to_string(),
        "-c".into(),
        custom_post.into(),
        "-c".into(),
        custom_prompt.into(),
        "-c".into(),
        "hooks.PreToolUse=[{hooks=[{type='command',command='keep'}]}]".into(),
    ];
    prepare_pty_launch(&core, 1, &mut custom, &mut env);
    assert_eq!(hook_args(&custom, "hooks.PostCompact="), vec![custom_post.to_string()]);
    assert_eq!(hook_args(&custom, "hooks.UserPromptSubmit="), vec![custom_prompt.to_string()]);
    assert_eq!(hook_args(&custom, "hooks.PreToolUse=").len(), 1);
    assert!(!custom.iter().any(|a| a.contains("checkpoint hook --source codex --phase postcompact")), "{custom:?}");

    let rebuilt = build_rollback_argv(PtyCliKind::Codex, &argv, &root, "/usr/bin/h2", 0, None);
    let rebuilt_post = hook_args(&rebuilt, "hooks.PostCompact=");
    assert_eq!(rebuilt_post.len(), 1, "recovery must inject one PostCompact hook: {rebuilt:?}");
    assert!(
        rebuilt_post[0].contains("/usr/bin/h2 checkpoint hook --source codex --phase postcompact"),
        "{rebuilt_post:?}"
    );
    assert_eq!(hook_args(&rebuilt, "hooks.UserPromptSubmit=").len(), 1, "{rebuilt:?}");
    assert_eq!(hook_args(&rebuilt, "notify=").len(), 1, "{rebuilt:?}");

    let custom_recovery = vec![
        "codex".to_string(),
        "-c".into(),
        custom_post.into(),
        "-c".into(),
        custom_prompt.into(),
        "-c".into(),
        "hooks.PreToolUse=[{hooks=[{type='command',command='keep'}]}]".into(),
    ];
    let rebuilt_custom = build_rollback_argv(PtyCliKind::Codex, &custom_recovery, &root, "/usr/bin/h2", 0, None);
    assert_eq!(hook_args(&rebuilt_custom, "hooks.PostCompact="), vec![custom_post.to_string()], "{rebuilt_custom:?}");
    assert_eq!(
        hook_args(&rebuilt_custom, "hooks.UserPromptSubmit="),
        vec![custom_prompt.to_string()],
        "{rebuilt_custom:?}"
    );
    assert_eq!(hook_args(&rebuilt_custom, "hooks.PreToolUse=").len(), 1);
    assert!(
        !rebuilt_custom.iter().any(|a| a.contains("--source codex --phase")),
        "custom hook overrides must not be replaced by Herdr2 hooks: {rebuilt_custom:?}"
    );

    // Mixed argv: only Herdr2's old command is replaced; a custom PostCompact override stays.
    let mixed = vec![
        "codex".to_string(),
        "-c".into(),
        "hooks.UserPromptSubmit=[{hooks=[{type='command',command='/old/h2 checkpoint hook --source codex --phase pre'}]}]"
            .into(),
        "-c".into(),
        custom_post.into(),
    ];
    let rebuilt_mixed = build_rollback_argv(PtyCliKind::Codex, &mixed, &root, "/usr/bin/h2", 0, None);
    let prompt_hooks = hook_args(&rebuilt_mixed, "hooks.UserPromptSubmit=");
    assert_eq!(prompt_hooks.len(), 1, "{rebuilt_mixed:?}");
    assert!(
        prompt_hooks[0].contains("/usr/bin/h2 checkpoint hook --source codex --phase pre"),
        "old Herdr2 hook must be replaced: {prompt_hooks:?}"
    );
    assert_eq!(
        hook_args(&rebuilt_mixed, "hooks.PostCompact="),
        vec![custom_post.to_string()],
        "custom PostCompact override must survive recovery: {rebuilt_mixed:?}"
    );
    // Attached `-c<hook>` form follows the same custom-preserve rule.
    let attached = vec!["codex".to_string(), format!("-c{custom_post}")];
    let rebuilt_attached = build_rollback_argv(PtyCliKind::Codex, &attached, &root, "/usr/bin/h2", 0, None);
    assert_eq!(
        hook_args(&rebuilt_attached, "hooks.PostCompact="),
        vec![custom_post.to_string()],
        "{rebuilt_attached:?}"
    );
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn agy_hooks_number_contiguously_after_late_git_init_and_split_followup_when_not_fully_idle() {
    let root = crate::test_tmp().join(format!("h2-agy-split-{}-{}", std::process::id(), crate::platform::random_hex()));
    let repo = root.join("aps");
    std::fs::create_dir_all(&repo).unwrap();
    let tpath = root.join("transcript_full.jsonl");

    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Arc::new(Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap());
    let id = {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                crate::terminals::NewTerminal {
                    argv: vec!["agy".into()],
                    cwd: repo.to_string_lossy().to_string(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        // Simulate 18 prior status transitions (7 non-Git turns + 11 ask_question `blocked` pauses).
        st.pty_reg.terminals.get_mut(&id).unwrap().turn = 18;
        id
    };
    let addr = crate::terminals::address(id);
    let cid = "0e992a84-857f-48df-8ef1-08848c4acb4e";

    let append_user = |text: &str| {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&tpath).unwrap();
        writeln!(
            f,
            "{}",
            json!({
                "type": "USER_INPUT",
                "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>"),
                "created_at": "2026-11-28T15:47:11Z"
            })
        )
        .unwrap();
    };
    for i in 1..=7 {
        append_user(&format!("design turn {i}"));
    }

    // User turn #8 starts, initializes Git mid-turn, edits m1.rs, and pauses Stop with fullyIdle=false.
    append_user("开始执行 Milestone 1");
    let out_init = std::process::Command::new("git").args(["init", "-b", "main"]).current_dir(&repo).output().unwrap();
    assert!(out_init.status.success());

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({
            "conversationId": cid,
            "transcriptPath": tpath.to_string_lossy(),
            "lastUserInput": "开始执行 Milestone 1"
        }),
    ));
    std::fs::write(repo.join("m1.rs"), "pub fn m1() {}\n").unwrap();

    // Background command still running -> Stop reports fullyIdle: false (no premature close).
    rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("Stop"),
        &json!({
            "conversationId": cid,
            "transcriptPath": tpath.to_string_lossy(),
            "lastUserInput": "开始执行 Milestone 1",
            "fullyIdle": false
        }),
    ));

    // User sends follow-up turn #9 while background command was running -> PreInvocation must
    // flush turn #8 as T1 (not T19!) with its own prompt & files, then open T2 for turn #9.
    append_user("完成后，编译安装到本机");
    rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({
            "conversationId": cid,
            "transcriptPath": tpath.to_string_lossy(),
            "lastUserInput": "完成后，编译安装到本机"
        }),
    ));
    std::fs::write(repo.join("install.sh"), "#!/bin/sh\necho ok\n").unwrap();

    // Final Stop (even with continuationActive: true as in /goal) closes T2 cleanly.
    rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("Stop"),
        &json!({
            "conversationId": cid,
            "transcriptPath": tpath.to_string_lossy(),
            "lastUserInput": "完成后，编译安装到本机",
            "fullyIdle": true,
            "continuationActive": true
        }),
    ));

    let tc = {
        let mut st = core.lock();
        core.target_checkpoints(&mut st, &addr)
    };
    let turns: Vec<u64> = tc.checkpoints.iter().map(|c| c.turn).collect();
    assert_eq!(turns, vec![0, 1, 2], "checkpoints must be contiguous 0..2 instead of jumping to T19: {tc:?}");

    let t1 = &tc.checkpoints[1];
    assert_eq!(t1.session_turn, Some(8));
    assert_eq!(t1.prompt.as_deref(), Some("开始执行 Milestone 1"));
    assert_eq!(t1.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["m1.rs"]);

    let t2 = &tc.checkpoints[2];
    assert_eq!(t2.session_turn, Some(9));
    assert_eq!(t2.prompt.as_deref(), Some("完成后，编译安装到本机"));
    assert_eq!(t2.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["install.sh"]);

    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn detects_dsh_and_splices_patch_only_for_interactive_sessions() {
    assert_eq!(PtyCliKind::detect(&["dsh-tui".into()]), PtyCliKind::Dsh);
    assert_eq!(PtyCliKind::detect(&["/usr/local/bin/dst".into(), "/repo".into()]), PtyCliKind::Dsh);
    assert_eq!(PtyCliKind::detect(&["dsh".into(), "default".into()]), PtyCliKind::Dsh);
    assert!(PtyCliKind::Dsh.supports_pair());
    assert!(!PtyCliKind::Generic.supports_pair());

    // Interactive `dsh-tui` / `dst` splices `--patch` right after executable before workspace positional arg.
    assert_eq!(dsh_patch_insert_index(&["dsh-tui".into(), "/work/repo".into()], 0), Some(1));
    assert_eq!(dsh_patch_insert_index(&["dst".into(), "--continue".into()], 0), Some(1));
    // `dsh` splices after optional profile positional / `--profile <name>`.
    assert_eq!(dsh_patch_insert_index(&["dsh".into()], 0), Some(1));
    assert_eq!(dsh_patch_insert_index(&["dsh".into(), "myprofile".into()], 0), Some(2));
    assert_eq!(dsh_patch_insert_index(&["dsh".into(), "--profile".into(), "myprofile".into()], 0), Some(3));
    // Non-interactive management subcommands must not get `--patch` spliced in.
    assert_eq!(dsh_patch_insert_index(&["dsh-tui".into(), "doctor".into()], 0), None);
    assert_eq!(dsh_patch_insert_index(&["dsh-tui".into(), "plugin".into(), "list".into()], 0), None);
    assert_eq!(dsh_patch_insert_index(&["dsh".into(), "plugin".into(), "add".into()], 0), None);

    let dir = crate::test_tmp().join(format!("h2-dsh-hooks-{}", crate::platform::random_hex()));
    let patch_path = ensure_dsh_hooks_files(&dir, "/usr/local/bin/h2").unwrap();
    assert!(patch_path.is_file());
    assert!(dir.join("dsh-herdr2-pair.mjs").is_file());
    let patch_raw = std::fs::read_to_string(&patch_path).unwrap();
    assert!(patch_raw.contains("id: herdr2-pair"));
    assert!(patch_raw.contains("dsh-herdr2-pair.mjs"));

    let rebuilt = build_rollback_argv(
        PtyCliKind::Dsh,
        &["dsh-tui".into(), "--continue".into(), "/work/repo".into()],
        &dir,
        "/usr/local/bin/h2",
        0,
        None,
    );
    assert_eq!(rebuilt[0], "dsh-tui");
    assert_eq!(rebuilt[1], "--patch");
    assert!(rebuilt[2].contains("dsh-herdr2.patch.yml"));
    assert_eq!(rebuilt[3], "/work/repo");
    assert!(!rebuilt.contains(&"--continue".to_string()));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn recovery_shell_parity_for_remote_dispatcher_linux_flags_non_posix_and_git_bash() {
    let root = crate::test_tmp().join(format!("h2-shell-parity-{}", crate::platform::random_hex()));
    let hooks_dir = root.join("hooks");
    std::fs::create_dir_all(&hooks_dir).unwrap();
    let cwd = root.to_string_lossy().to_string();
    let tpath = root.join("sid-1.jsonl");
    std::fs::write(&tpath, "{\"type\":\"user\"}\n").unwrap();

    // 1. `remote_shell::launch` dispatcher must NOT be recorded as `wrapper_shell = Some("sh")`.
    let remote_dispatch = vec![
            "sh".into(),
            "-c".into(),
            "shell=${SHELL:-/bin/sh}\ncase \"${shell##*/}\" in\n  fish) exec \"$shell\" -lic 'command $argv[2..]; exec $argv[1] -li' \"$shell\" \"$@\" ;;\n  sh|bash|zsh|dash|ksh) exec \"$shell\" -lic '\"$@\"; exec \"$0\" -li' \"$shell\" \"$@\" ;;\n  *) exec sh -c '\"$@\"; exec \"${SHELL:-sh}\" -i' sh \"$@\" ;;\nesac".into(),
            "sh".into(),
            "claude".into(),
            "--dangerously-skip-permissions".into(),
            "--session-id".into(),
            "sid-1".into(),
        ];
    let saved = extract_saved_cli_from_argv(&remote_dispatch, None, None, Some(tpath.to_string_lossy().to_string()))
        .expect("extract remote_shell claude");
    assert_eq!(saved.wrapper_shell, None, "remote_shell sh dispatcher must defer to default_shell");

    let plan =
        build_recovery_argv(&saved, &cwd, &["/usr/bin/zsh".into()], &hooks_dir, "/usr/bin/h2").expect("recovery plan");
    assert_eq!(plan.wrapper_shell, "/usr/bin/zsh");
    let (expected_flag, expected_script) = if cfg!(target_os = "macos") || cfg!(windows) {
        ("-lic", "\"$@\"; exec \"$0\" -li")
    } else {
        ("-ic", "\"$@\"; exec \"$0\" -i")
    };
    assert_eq!(&plan.argv[..5], ["/usr/bin/zsh", expected_flag, expected_script, "/usr/bin/zsh", "claude"]);

    // 2. Legacy persisted `wrapper_shell: Some("sh")` also defers to the real `default_shell`,
    //    whereas an explicit path like `Some("/bin/sh")` is preserved.
    let legacy_sh = crate::terminals::SavedCliResume { wrapper_shell: Some("sh".into()), ..saved.clone() };
    let legacy_plan = build_recovery_argv(&legacy_sh, &cwd, &["/bin/bash".into()], &hooks_dir, "/usr/bin/h2")
        .expect("legacy sh recovery");
    assert_eq!(legacy_plan.wrapper_shell, "/bin/bash");
    assert_eq!(legacy_plan.argv[0], "/bin/bash");

    let explicit_bin_sh = crate::terminals::SavedCliResume { wrapper_shell: Some("/bin/sh".into()), ..saved.clone() };
    let explicit_plan = build_recovery_argv(&explicit_bin_sh, &cwd, &["/bin/bash".into()], &hooks_dir, "/usr/bin/h2")
        .expect("explicit /bin/sh recovery");
    assert_eq!(explicit_plan.wrapper_shell, "/bin/sh");
    assert_eq!(explicit_plan.argv[0], "/bin/sh");

    // 3. `default_shell` with `-l` / `--login` opts into login wrapping even on Linux.
    let login_plan = build_recovery_argv(&saved, &cwd, &["/bin/bash".into(), "-l".into()], &hooks_dir, "/usr/bin/h2")
        .expect("explicit login recovery");
    assert_eq!(&login_plan.argv[..5], ["/bin/bash", "-lic", "\"$@\"; exec \"$0\" -li", "/bin/bash", "claude"]);

    let fish_non_login = wrap_cli_in_shell_with_login("/usr/bin/fish", vec!["claude".into()], false);
    let fish_login = wrap_cli_in_shell_with_login("/usr/bin/fish", vec!["claude".into()], true);
    if cfg!(windows) {
        assert_eq!(
            fish_non_login,
            ["/usr/bin/fish", "-lic", "command $argv[2..]; exec $argv[1] -li", "/usr/bin/fish", "claude"]
        );
    } else {
        assert_eq!(
            fish_non_login,
            ["/usr/bin/fish", "-ic", "command $argv[2..]; exec $argv[1] -i", "/usr/bin/fish", "claude"]
        );
    }
    assert_eq!(
        fish_login,
        ["/usr/bin/fish", "-lic", "command $argv[2..]; exec $argv[1] -li", "/usr/bin/fish", "claude"]
    );

    // 4. Non-POSIX interactive shell (`nu`) wraps via `/bin/sh -c` with `$0 = /usr/bin/nu`,
    //    and re-extraction preserves `/usr/bin/nu` instead of `/bin/sh`.
    let nu_wrapped = wrap_cli_in_shell_with_login(
        "/usr/bin/nu",
        vec!["claude".into(), "--session-id".into(), "sid-1".into()],
        false,
    );
    assert_eq!(&nu_wrapped[..5], ["/bin/sh", "-c", "\"$@\"; exec \"$0\" -i", "/usr/bin/nu", "claude"]);
    let nu_saved = extract_saved_cli_from_argv(&nu_wrapped, None, None, None).expect("extract nu claude");
    assert_eq!(nu_saved.wrapper_shell.as_deref(), Some("/usr/bin/nu"));

    // 5. Git Bash interactive shell with `--rcfile <path> -i` is recognized as an interactive shell.
    let git_bash = vec![
        r"C:\Program Files\Git\bin\bash.exe".into(),
        "--rcfile".into(),
        r"C:\Users\dev\.herdr2\git-bash-init.sh".into(),
        "-i".into(),
    ];
    assert_eq!(extract_interactive_shell(&git_bash).as_deref(), Some(r"C:\Program Files\Git\bin\bash.exe"));
    assert_eq!(extract_interactive_shell(&[r"C:\Program Files\Git\bin\bash.exe".into(), "script.sh".into()]), None);

    // 6. `parked_cli_argv` wraps bare shell terminals with the saved CLI command while leaving
    //    already-wrapped CLI terminals untouched.
    let zsh_shell = vec!["/bin/zsh".to_string()];
    let saved_claude = crate::terminals::SavedCliResume {
        kind: "claude".into(),
        session_id: Some("sid-42".into()),
        transcript_path: None,
        cli_argv: vec!["claude".into(), "--dangerously-skip-permissions".into()],
        wrapper_shell: Some("/bin/zsh".into()),
    };
    let wrapped_parked = parked_cli_argv(&zsh_shell, &saved_claude).expect("bare shell gets wrapped CLI argv");
    assert_eq!(PtyCliKind::detect(&wrapped_parked), PtyCliKind::Claude);
    assert!(parked_cli_argv(&wrapped_parked, &saved_claude).is_none(), "already-wrapped CLI argv must stay as-is");

    let pwsh_shell = vec!["pwsh.exe".to_string(), "-NoLogo".to_string()];
    let saved_codex = crate::terminals::SavedCliResume {
        kind: "codex".into(),
        session_id: None,
        transcript_path: None,
        cli_argv: vec!["codex".into()],
        wrapper_shell: Some("pwsh.exe".into()),
    };
    let pwsh_parked = parked_cli_argv(&pwsh_shell, &saved_codex).expect("pwsh bare shell gets wrapped CLI argv");
    assert_eq!(PtyCliKind::detect(&pwsh_parked), PtyCliKind::Codex);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn claude_guard_and_agy_invocation_zero_reinforce_mid_conversation_pair_delegation() {
    let root = std::env::temp_dir().join(format!("herdr2-pair-hook-delegation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .status
            .success()
    );

    // Guard: test invocations must never clobber real $HOME agy plugin hooks.
    assert!(ensure_agy_plugin_installed("/nonexistent/h2/path").is_ok());

    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Arc::new(Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap());
    let id = {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                crate::terminals::NewTerminal {
                    argv: vec!["agy".into()],
                    cwd: repo.to_string_lossy().to_string(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.pty_reg.terminals.get_mut(&id).unwrap().pid = Some(std::process::id());
        id
    };
    let addr = crate::terminals::address(id);

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    // Bind lazily with 0 dispatches (simulating mid-conversation bind right after planning).
    rt.block_on(core.pair.bind(
        &core,
        crate::pair::types::PairBindParams {
            main: Some(addr),
            agent: Some("claude".into()),
            lazy: true,
            ..Default::default()
        },
    ))
    .expect("lazy bind succeeds");

    // 1. Claude PreToolUse `--phase guard` reminds on Edit/Write when history is empty, ignores Read.
    let read_out =
        rt.block_on(handle_checkpoint_hook(&core, id, "claude", Some("guard"), None, &json!({ "tool_name": "Read" })));
    assert_eq!(read_out, json!({}));

    let edit_out =
        rt.block_on(handle_checkpoint_hook(&core, id, "claude", Some("guard"), None, &json!({ "tool_name": "Edit" })));
    let ctx = edit_out["injectSteps"][0]["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("PreToolUse reminder expected before first dispatch");
    assert_eq!(edit_out["injectSteps"][0]["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert!(ctx.contains("h2 pair dispatch"), "{ctx}");

    // 2. AGY PreInvocation with invocationNum == 0 injects even on repeated prompt text, while
    //    invocationNum == 1 (tool continuation inside the same turn) is deduped.
    let inv0_a = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "conv-1", "invocationNum": 0, "lastUserInput": "开始落地实施" }),
    ));
    assert!(
        inv0_a["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .is_some_and(|s| s.contains("<h2-pair event=\"bound\"")),
        "{inv0_a}"
    );

    let inv1_same = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "conv-1", "invocationNum": 1, "lastUserInput": "开始落地实施" }),
    ));
    assert!(inv1_same.get("injectSteps").is_none(), "invocationNum 1 continuation must be deduped: {inv1_same}");

    let inv0_b = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "conv-1", "invocationNum": 0, "lastUserInput": "开始落地实施" }),
    ));
    assert!(
        inv0_b["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .is_some_and(|s| s.contains("<h2-pair") && s.contains("dispatch the agreed plan before local edits")),
        "new turn (invocationNum=0) must re-inject micro-anchor even on identical prompt: {inv0_b}"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn claude_session_start_clear_and_pty_clear_reset_session_affinity() {
    let root = crate::test_tmp().join(format!("h2-claude-clear-hook-{}", crate::platform::random_hex()));
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let hooks_file = ensure_claude_hooks_file(&root.join("hooks"), "/usr/bin/h2").unwrap();
    let hooks_json: Value = serde_json::from_str(&std::fs::read_to_string(&hooks_file).unwrap()).unwrap();
    assert!(
        hooks_json["hooks"]["SessionStart"][0]["hooks"][0]["command"]
            .as_str()
            .is_some_and(|c| c.contains("--source claude --phase session-start")),
        "claude-hooks.json must register SessionStart: {hooks_json}"
    );

    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Arc::new(Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap());
    let old_sid = "11111111-2222-3333-4444-555555555555";
    let new_sid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let id = 17u32;
    let addr = crate::terminals::address(id);
    {
        let mut st = core.lock();
        let mut t: crate::terminals::Terminal = serde_json::from_value(json!({
            "address": addr,
            "labels": {},
            "argv": ["zsh"],
            "cwd": repo.to_string_lossy(),
            "state": "live",
            "created_ms": 1_000,
            "program_started_ms": 1_000,
            "turn": 3,
            "semantic_title": "Old Task",
            "micro_summary": "Old Summary",
            "screen": "",
            "cols": 80,
            "rows": 24,
            "foreground": {
                "pid": 4242,
                "name": "claude",
                "argv": ["claude", "--resume", old_sid],
                "cwd": repo.to_string_lossy()
            },
            "saved_cli": {
                "kind": "claude",
                "session_id": old_sid,
                "transcript_path": "/tmp/old.jsonl",
                "cli_argv": ["claude", "--resume", old_sid]
            }
        }))
        .unwrap();
        t.turn = 3;
        st.pty_reg.terminals.insert(id, t);
        st.pty_prompts.insert(id, vec![(1, 2_000, "old prompt".into())]);
        st.pty_last_session_id.insert(id, old_sid.into());
        let mut tc = core.target_checkpoints(&mut st, &addr);
        tc.cli_kind = Some("claude".into());
        tc.cli_session_id = Some(old_sid.into());
        tc.cli_transcript_path = Some("/tmp/old.jsonl".into());
        core.save_target_checkpoints(&mut st, tc);
    }

    // 1. Direct in-process `/clear` (as triggered by `Core::send_message`) clears prompts,
    //    detaches checkpoints, resets turn & digest, excludes old SID, and ignores `--resume <old>`.
    {
        let mut st = core.lock();
        core.reset_pty_session_for_clear(&mut st, id, 5_000, None);
        assert!(!st.pty_prompts.contains_key(&id));
        let t = st.pty_reg.terminals.get(&id).unwrap().clone();
        assert_eq!(t.turn, 0);
        assert_eq!(t.semantic_title, None);
        assert_eq!(t.micro_summary, None);
        assert_eq!(t.saved_cli.as_ref().and_then(|s| s.session_id.as_deref()), None);

        let mut snap = crate::pty_transcript::snapshot_from_terminal(&t, st.pty_prompts.get(&id));
        crate::pty_transcript::populate_session_affinity(&mut snap, &addr, &core, &mut st);
        assert_eq!(snap.pinned_session_id, None, "must not fall back to stale --resume argv");
        assert!(!snap.resumed, "cleared session must not treat stale --resume argv as resumed");
        assert_eq!(snap.session_cleared_ms, Some(5_000));
        assert!(snap.excluded_session_ids.contains(old_sid));
    }

    // 2. Claude `SessionStart` hook with `source: "clear"` pins the new session ID and clears
    //    exclusion for that new ID while keeping the old session excluded.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("session-start"),
        None,
        &json!({
            "source": "clear",
            "session_id": new_sid,
            "transcript_path": "/tmp/new.jsonl"
        }),
    ));
    {
        let mut st = core.lock();
        let tc = core.target_checkpoints(&mut st, &addr);
        assert_eq!(tc.cli_session_id.as_deref(), Some(new_sid));
        assert_eq!(tc.cli_transcript_path.as_deref(), Some("/tmp/new.jsonl"));
        let t = st.pty_reg.terminals.get(&id).unwrap().clone();
        let mut snap = crate::pty_transcript::snapshot_from_terminal(&t, st.pty_prompts.get(&id));
        crate::pty_transcript::populate_session_affinity(&mut snap, &addr, &core, &mut st);
        assert_eq!(snap.pinned_session_id.as_deref(), Some(new_sid));
        assert!(snap.excluded_session_ids.contains(old_sid));
        assert!(!snap.excluded_session_ids.contains(new_sid));
    }

    let _ = std::fs::remove_dir_all(root);
}
