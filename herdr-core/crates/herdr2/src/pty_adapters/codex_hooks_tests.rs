use super::*;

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
    assert_eq!(
        codex_post_tool_use_hook_override("/usr/bin/h2").unwrap(),
        "hooks.PostToolUse=[{hooks=[{type='command',command='/usr/bin/h2 checkpoint hook --source codex --phase posttool'}]}]"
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
    let post_tool = hook_args(&argv, "hooks.PostToolUse=");
    assert_eq!(post_tool.len(), 1, "{argv:?}");
    assert!(post_tool[0].contains("--source codex --phase posttool"), "{post_tool:?}");
    assert_eq!(hook_args(&argv, "hooks.UserPromptSubmit=").len(), 1, "{argv:?}");
    assert_eq!(hook_args(&argv, "notify=").len(), 1, "{argv:?}");
    prepare_pty_launch(&core, 1, &mut argv, &mut env);
    assert_eq!(hook_args(&argv, "hooks.PostCompact=").len(), 1, "duplicate hook on relaunch: {argv:?}");
    assert_eq!(hook_args(&argv, "hooks.PostToolUse=").len(), 1, "duplicate post-tool hook on relaunch: {argv:?}");
    assert_eq!(hook_args(&argv, "hooks.UserPromptSubmit=").len(), 1, "duplicate prompt hook: {argv:?}");

    let custom_post = "hooks.PostCompact=[{hooks=[{type='command',command='custom-post'}]}]";
    let custom_prompt = "hooks.UserPromptSubmit=[{hooks=[{type='command',command='custom-pre'}]}]";
    let custom_post_tool = "hooks.PostToolUse=[{hooks=[{type='command',command='custom-post-tool'}]}]";
    let mut custom = vec![
        "codex".to_string(),
        "-c".into(),
        custom_post.into(),
        "-c".into(),
        custom_prompt.into(),
        "-c".into(),
        custom_post_tool.into(),
        "-c".into(),
        "hooks.PreToolUse=[{hooks=[{type='command',command='keep'}]}]".into(),
    ];
    prepare_pty_launch(&core, 1, &mut custom, &mut env);
    assert_eq!(hook_args(&custom, "hooks.PostCompact="), vec![custom_post.to_string()]);
    assert_eq!(hook_args(&custom, "hooks.UserPromptSubmit="), vec![custom_prompt.to_string()]);
    assert_eq!(hook_args(&custom, "hooks.PostToolUse="), vec![custom_post_tool.to_string()]);
    assert_eq!(hook_args(&custom, "hooks.PreToolUse=").len(), 1);
    assert!(!custom.iter().any(|a| a.contains("checkpoint hook --source codex --phase postcompact")), "{custom:?}");
    assert!(!custom.iter().any(|a| a.contains("checkpoint hook --source codex --phase posttool")), "{custom:?}");

    let rebuilt = build_rollback_argv(PtyCliKind::Codex, &argv, &root, "/usr/bin/h2", 0, None);
    let rebuilt_post = hook_args(&rebuilt, "hooks.PostCompact=");
    assert_eq!(rebuilt_post.len(), 1, "recovery must inject one PostCompact hook: {rebuilt:?}");
    assert!(
        rebuilt_post[0].contains("/usr/bin/h2 checkpoint hook --source codex --phase postcompact"),
        "{rebuilt_post:?}"
    );
    let rebuilt_post_tool = hook_args(&rebuilt, "hooks.PostToolUse=");
    assert_eq!(rebuilt_post_tool.len(), 1, "recovery must inject one PostToolUse hook: {rebuilt:?}");
    assert!(
        rebuilt_post_tool[0].contains("/usr/bin/h2 checkpoint hook --source codex --phase posttool"),
        "{rebuilt_post_tool:?}"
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
        custom_post_tool.into(),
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
    assert_eq!(
        hook_args(&rebuilt_custom, "hooks.PostToolUse="),
        vec![custom_post_tool.to_string()],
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
fn codex_post_tool_use_delivers_one_mid_turn_bind_notice_and_keeps_prompt_fallback() {
    let root = crate::test_tmp().join(format!("h2-codex-posttool-{}", crate::platform::random_hex()));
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
                    argv: vec!["codex".into()],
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
    let bind = |main: &str, model: Option<&str>| {
        rt.block_on(core.pair.bind(
            &core,
            crate::pair::types::PairBindParams {
                main: Some(main.to_string()),
                agent: Some("claude".into()),
                model: model.map(str::to_string),
                lazy: true,
                ..Default::default()
            },
        ))
        .expect("lazy bind succeeds");
    };
    bind(&addr, None);

    let post_tool = || {
        rt.block_on(handle_checkpoint_hook(
            &core,
            id,
            "codex",
            Some("posttool"),
            None,
            &json!({
                "hook_event_name": "PostToolUse",
                "session_id": "sid-1",
                "tool_name": "shell"
            }),
        ))
    };

    // First tool call after the mid-turn bind: one reliable additionalContext notice.
    let first = post_tool();
    assert_eq!(first["injectSteps"][0]["hookSpecificOutput"]["hookEventName"], "PostToolUse", "{first}");
    let ctx = first["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().expect("mid-turn context");
    assert!(ctx.contains("<h2-pair event=\"bound-midturn\""), "{ctx}");
    assert!(ctx.contains("NOT a new user message or authorization"), "{ctx}");
    assert!(ctx.contains("Only delegate work the user already authorized"), "{ctx}");
    assert_eq!(post_tool(), json!({}), "mid-turn bind notice must be delivered once per binding epoch");

    // The next real UserPromptSubmit uses the compact anchor (no duplicate full onboarding).
    let pre = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "codex",
        Some("pre"),
        None,
        &json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "sid-1",
            "prompt": "continue the task"
        }),
    ));
    let pre_ctx = pre["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(pre_ctx.contains("<h2-pair sub="), "{pre}");
    assert!(!pre_ctx.contains("event=\"bound\""), "{pre}");
    assert!(!pre_ctx.contains("event=\"bound-midturn\""), "{pre}");

    // Rebinding bumps the binding epoch; stale-session PostToolUse is ignored and the active
    // session receives one fresh mid-turn notice.
    bind(&addr, Some("next-model"));
    let stale = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "codex",
        Some("posttool"),
        None,
        &json!({"hook_event_name": "PostToolUse", "session_id": "sid-old", "tool_name": "shell"}),
    ));
    assert_eq!(stale, json!({}), "stale session must not receive a binding notice: {stale}");
    let rebound = post_tool();
    let rebound_ctx = rebound["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(rebound_ctx.contains("event=\"bound-midturn\""), "{rebound}");
    assert_eq!(post_tool(), json!({}), "rebound notice must not repeat");

    // PostCompact must reserve the full protocol for the next real user prompt; a tool callback
    // after compaction must not consume it or emit a mid-turn binding notice.
    let post_compact = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "codex",
        Some("postcompact"),
        None,
        &json!({"hook_event_name": "PostCompact", "session_id": "sid-1", "trigger": "manual"}),
    ));
    assert_eq!(post_compact, json!({}));
    assert_eq!(post_tool(), json!({}), "PostToolUse after PostCompact must not claim the full protocol");
    let after_pc = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "codex",
        Some("pre"),
        None,
        &json!({"hook_event_name": "UserPromptSubmit", "session_id": "sid-1", "prompt": "continue after compact"}),
    ));
    let after_pc_ctx = after_pc["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(after_pc_ctx.contains("<h2-pair event=\"bound\""), "next real prompt must get full protocol: {after_pc}");

    // `/clear` resets the full-spec epoch; PostToolUse must not reopen or consume it either.
    let clear = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "codex",
        Some("pre"),
        None,
        &json!({"hook_event_name": "UserPromptSubmit", "session_id": "sid-1", "prompt": "/clear"}),
    ));
    assert!(clear.get("injectSteps").is_none(), "slash command must not inject: {clear}");
    assert_eq!(post_tool(), json!({}), "PostToolUse after /clear must not claim the full protocol");
    let fresh = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "codex",
        Some("pre"),
        None,
        &json!({"hook_event_name": "UserPromptSubmit", "session_id": "sid-1", "prompt": "fresh after clear"}),
    ));
    let fresh_ctx = fresh["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(
        fresh_ctx.contains("<h2-pair event=\"bound\""),
        "next real prompt after /clear must get full protocol: {fresh}"
    );
    let fresh_again = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "codex",
        Some("pre"),
        None,
        &json!({"hook_event_name": "UserPromptSubmit", "session_id": "sid-1", "prompt": "second after clear"}),
    ));
    let fresh_again_ctx =
        fresh_again["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(fresh_again_ctx.contains("<h2-pair sub="), "{fresh_again}");
    assert!(!fresh_again_ctx.contains("event=\"bound\""), "{fresh_again}");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn codex_post_tool_use_returns_drove_notice_only_after_attention_changes() {
    let root = crate::test_tmp().join(format!("h2-codex-drove-notice-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&root).unwrap();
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
                    argv: vec!["codex".into()],
                    cwd: root.to_string_lossy().to_string(),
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
    let post_tool = || {
        rt.block_on(handle_checkpoint_hook(
            &core,
            id,
            "codex",
            Some("posttool"),
            None,
            &json!({"hook_event_name": "PostToolUse", "session_id": "sid-1", "tool_name": "shell"}),
        ))
    };
    assert_eq!(post_tool(), json!({}), "no Drove runs must keep the empty hook response");

    let run = core.drove.store.create_run(crate::drove::store::CreateRunInput {
        objective: "Surface approval at the tool boundary".into(),
        cwd: root.to_string_lossy().to_string(),
        host: "local".into(),
        host_session: addr.clone(),
        agent: None,
        model: None,
        host_pid: None,
        session_bound: None,
        max_concurrency: 1,
        budget: None,
        verify: None,
        verify_policy: None,
        goal: None,
    });
    let task = core.drove.store.create_task(crate::drove::store::CreateTaskInput {
        run_id: run.id.clone(),
        key: "impl".into(),
        title: "Implement".into(),
        phase: None,
        spec: crate::drove::types::Spec {
            target: "src".into(),
            change: "update".into(),
            constraints: None,
            ownership: None,
            acceptance: "works".into(),
            verify: None,
            verify_mode: None,
        },
        tags: vec![],
        files: vec![],
        strict_files: None,
        deps: vec![],
        output_schema: None,
        isolation: crate::drove::types::Isolation::None,
        timeout_sec: None,
        stall_warn_sec: None,
        stall_kill_sec: None,
        when: None,
        assign: None,
        status: crate::drove::types::TaskStatus::Running,
        result: None,
        kind: None,
        trigger_rule: None,
        context: None,
        exec: None,
        foreach_from: None,
        template: None,
        expanded_from: None,
        review: None,
        cache: None,
        cached_from: None,
        retry_on_worker_reported: None,
        fork_from: None,
        fork_mode: None,
        channels: vec![],
        research_refs: vec![],
    });
    assert_eq!(post_tool(), json!({}), "mid-turn must not consume the first recovery");
    let recovery = core.drove.take_coordinator_context(&addr, Some("sid-1"), Some("continue")).unwrap();
    assert!(recovery.contains("event=\"recovery\""), "{recovery}");
    assert_eq!(post_tool(), json!({}), "unchanged fingerprint stays silent");

    core.drove.store.update_task(&task.id, |t| t.status = crate::drove::types::TaskStatus::AwaitingApproval);
    let mid = post_tool();
    let ctx = mid["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert_eq!(mid["injectSteps"][0]["hookSpecificOutput"]["hookEventName"], "PostToolUse", "{mid}");
    assert!(ctx.contains("<h2-drove event=\"changed\">"), "{ctx}");
    assert!(!ctx.contains("event=\"recovery\""), "{ctx}");
    assert_eq!(post_tool(), json!({}), "the same fingerprint must not be injected twice");
    assert!(core.drove.current_fingerprint_delivered(&core.drove.store.get_run(&run.id).unwrap()));
    let _ = std::fs::remove_dir_all(root);
}

fn temp_launch_core(label: &str) -> (Arc<Core>, PathBuf) {
    let root = crate::test_tmp().join(format!("h2-{label}-{}", crate::platform::random_hex()));
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    (core, root)
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

#[test]
fn resumed_cli_launches_instrument_hooks_across_shell_wrappers() {
    let (core, root) = temp_launch_core("resume-wrappers");
    let mut env = BTreeMap::new();
    let cases = [
        (
            "claude",
            PtyCliKind::Claude,
            "sid-claude",
            strings(&["claude", "--dangerously-skip-permissions", "--resume", "sid-claude"]),
        ),
        (
            "codebuddy",
            PtyCliKind::Codebuddy,
            "sid-codebuddy",
            strings(&["codebuddy", "--dangerously-skip-permissions", "--resume", "sid-codebuddy"]),
        ),
        (
            "codex",
            PtyCliKind::Codex,
            "sid-codex",
            strings(&["codex", "resume", "--dangerously-bypass-approvals-and-sandbox", "sid-codex"]),
        ),
        (
            "agy",
            PtyCliKind::Agy,
            "sid-agy",
            strings(&["agy", "--dangerously-skip-permissions", "--conversation", "sid-agy"]),
        ),
        ("dsh-tui", PtyCliKind::Dsh, "sid-dsh", strings(&["dsh-tui", "--resume", "sid-dsh"])),
    ];
    for (name, kind, sid, cli) in &cases {
        let wrappers: Vec<(&str, Vec<String>)> = vec![
            ("unix", {
                let mut v = strings(&["zsh", "-ic", "\"$@\"; exec \"$0\" -i", "zsh"]);
                v.extend(cli.clone());
                v
            }),
            ("remote", {
                let mut v = strings(&[
                    "sh",
                    "-c",
                    "shell=${SHELL:-/bin/sh}\ncase \"${shell##*/}\" in\n  sh|bash|zsh) exec \"$shell\" -lic '\"$@\"; exec \"$0\" -li' \"$shell\" \"$@\" ;;\nesac",
                    "sh",
                ]);
                v.extend(cli.clone());
                v
            }),
            ("powershell", {
                let command = format!("& {}", cli.iter().map(|a| powershell_quote(a)).collect::<Vec<_>>().join(" "));
                vec![
                    "powershell.exe".into(),
                    "-ExecutionPolicy".into(),
                    "Bypass".into(),
                    "-NoExit".into(),
                    "-Command".into(),
                    command,
                ]
            }),
            ("cmd", { vec!["cmd.exe".into(), "/d".into(), "/s".into(), "/k".into(), format_cmd_wrapper_command(cli)] }),
        ];
        for (wrapper_name, wrapped) in wrappers {
            let mut argv = wrapped;
            let prep = prepare_pty_launch(&core, 1, &mut argv, &mut env);
            assert_eq!(prep.kind, *kind, "{name}/{wrapper_name}");
            assert_eq!(prep.session_id.as_deref(), Some(*sid), "{name}/{wrapper_name}: {argv:?}");
            let saved = extract_saved_cli_from_argv(&argv, None, prep.session_id.clone(), None)
                .unwrap_or_else(|| panic!("extract {name}/{wrapper_name}: {argv:?}"));
            assert_eq!(saved.kind, kind.as_str(), "{name}/{wrapper_name}");
            assert_eq!(saved.session_id.as_deref(), Some(*sid), "{name}/{wrapper_name}");
            let joined = saved.cli_argv.join(" ");
            match kind {
                PtyCliKind::Claude | PtyCliKind::Codebuddy => {
                    let hooks_name =
                        if *kind == PtyCliKind::Codebuddy { "codebuddy-hooks.json" } else { "claude-hooks.json" };
                    assert!(saved.cli_argv.iter().any(|a| a == "--settings"), "{name}/{wrapper_name}: {argv:?}");
                    assert!(joined.contains(hooks_name), "{name}/{wrapper_name}: {argv:?}");
                }
                PtyCliKind::Codex => {
                    assert_eq!(
                        saved.cli_argv.iter().filter(|a| *a == "--no-daemon").count(),
                        1,
                        "{name}/{wrapper_name}: {argv:?}"
                    );
                    assert!(joined.contains("hooks.UserPromptSubmit"), "{name}/{wrapper_name}: {argv:?}");
                    assert!(joined.contains("hooks.PostCompact"), "{name}/{wrapper_name}: {argv:?}");
                    assert!(joined.contains("hooks.PostToolUse"), "{name}/{wrapper_name}: {argv:?}");
                    assert!(joined.contains("notify="), "{name}/{wrapper_name}: {argv:?}");
                }
                PtyCliKind::Dsh => {
                    assert!(saved.cli_argv.iter().any(|a| a == "--patch"), "{name}/{wrapper_name}: {argv:?}");
                    assert!(joined.contains("dsh-herdr2.patch.yml"), "{name}/{wrapper_name}: {argv:?}");
                }
                _ => {}
            }
            let snapshot = argv.clone();
            let again = prepare_pty_launch(&core, 1, &mut argv, &mut env);
            assert_eq!(argv, snapshot, "{name}/{wrapper_name} must be idempotent");
            assert_eq!(again.kind, *kind);
            assert_eq!(again.session_id.as_deref(), Some(*sid));
        }
    }

    // Windows paths with spaces/parentheses stay quoted and round-trip through cmd.exe /s.
    let cli = strings(&[
        r"C:\Program Files (x86)\Claude\claude.exe",
        "--dangerously-skip-permissions",
        "--resume",
        "sid-win",
    ]);
    let mut argv = vec!["cmd.exe".into(), "/d".into(), "/s".into(), "/k".into(), format_cmd_wrapper_command(&cli)];
    let prep = prepare_pty_launch(&core, 1, &mut argv, &mut env);
    assert_eq!(prep.kind, PtyCliKind::Claude);
    assert_eq!(prep.session_id.as_deref(), Some("sid-win"));
    assert!(argv[4].starts_with("\"\"C:\\Program Files (x86)\\Claude\\claude.exe\""), "{argv:?}");
    let saved = extract_saved_cli_from_argv(&argv, None, None, None).expect("windows cmd round-trip");
    assert_eq!(saved.cli_argv[0], r"C:\Program Files (x86)\Claude\claude.exe");
    assert!(saved.cli_argv.iter().any(|a| a == "--settings"), "{saved:?}");

    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn codex_no_daemon_hook_injection_skips_non_interactive_subcommands() {
    let (core, root) = temp_launch_core("codex-interactive");
    let mut env = BTreeMap::new();
    for parts in [
        &["codex", "login"][..],
        &["codex", "logout"],
        &["codex", "mcp", "list"],
        &["codex", "plugin", "list"],
        &["codex", "exec", "echo hi"],
        &["codex", "e", "echo hi"],
        &["codex", "review"],
        &["codex", "app-server"],
        &["codex", "remote-control"],
        &["codex", "completion", "bash"],
        &["codex", "update"],
        &["codex", "doctor"],
        &["codex", "sandbox", "list"],
        &["codex", "debug"],
        &["codex", "help"],
        &["codex", "--help"],
        &["codex", "-h"],
        &["codex", "--version"],
        &["codex", "-V"],
    ] {
        let mut argv = strings(parts);
        let expected = argv.clone();
        let prep = prepare_pty_launch(&core, 1, &mut argv, &mut env);
        assert_eq!(prep.kind, PtyCliKind::Codex, "{parts:?}");
        assert_eq!(argv, expected, "non-interactive codex must stay untouched: {parts:?}");
    }
    let mut ps = vec!["powershell.exe".into(), "-NoExit".into(), "-Command".into(), format!("& 'codex' 'login'")];
    let expected_ps = ps.clone();
    let prep = prepare_pty_launch(&core, 1, &mut ps, &mut env);
    assert_eq!(prep.kind, PtyCliKind::Codex);
    assert_eq!(ps, expected_ps, "powershell codex login must stay untouched");

    for parts in [
        &["codex"][..],
        &["codex", "resume", "sid-1"],
        &["codex", "fork", "sid-1"],
        &["codex", "--no-daemon", "resume", "sid-1"],
        &["codex", "resume", "sid-1", "--", "extra"],
    ] {
        let mut argv = strings(parts);
        let had_no_daemon = argv.iter().any(|a| a == "--no-daemon");
        let prep = prepare_pty_launch(&core, 1, &mut argv, &mut env);
        assert_eq!(prep.kind, PtyCliKind::Codex, "{parts:?}");
        assert_eq!(
            argv.iter().filter(|a| *a == "--no-daemon").count(),
            1,
            "interactive codex must have exactly one --no-daemon: {argv:?}"
        );
        assert!(argv.iter().any(|a| a.contains("hooks.UserPromptSubmit")), "{argv:?}");
        if parts.contains(&"--") {
            let marker = argv.iter().position(|a| a == "--").unwrap();
            assert!(argv[..marker].contains(&"--no-daemon".to_string()), "flags insert before --: {argv:?}");
        }
        if had_no_daemon {
            assert_eq!(argv.iter().filter(|a| *a == "--no-daemon").count(), 1);
        }
    }

    drop(core);
    let _ = std::fs::remove_dir_all(root);
}
