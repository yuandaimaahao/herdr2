use super::*;

#[test]
fn infer_startup_dialog_keys_handles_claude_no_exit_and_yes_defaults() {
    let claude_no_first = "\
Quick safety check: Is this a project you created or one you trust?
❯ No, exit
  Yes, I trust this folder
Enter to confirm · Esc to cancel";
    assert_eq!(infer_startup_dialog_keys(claude_no_first), (Some("down,enter".into()), Some("esc".into())));

    let yes_first = "\
Quick safety check: Is this a project you created or one you trust?
❯ Yes, I trust this folder
  No, exit";
    assert_eq!(infer_startup_dialog_keys(yes_first), (Some("enter".into()), Some("esc".into())));

    let generic = "Some unknown startup prompt\nPress a key";
    assert_eq!(infer_startup_dialog_keys(generic), (None, Some("esc".into())));
}

#[test]
fn build_dispatch_summary_formats_worker_checks_and_reverts() {
    for (status, label) in [
        (PairCheckStatus::Passed, "Passed"),
        (PairCheckStatus::Failed, "Failed"),
        (PairCheckStatus::Skipped, "Skipped"),
    ] {
        let check = PairWorkerCheck { status, summary: "cargo test".into() };
        let summary =
            build_dispatch_summary("done", (0, 0), &[], Some(&check), false, Some("Short reply\nDetails"), &[]);
        assert!(summary.contains(label) && summary.contains("Short reply") && !summary.contains("Details"));
    }

    let reverted = vec!["vendor/x.js".to_string(), "node_modules/y.js".to_string()];
    let summary = build_dispatch_summary("done", (0, 0), &[], None, false, None, &reverted);
    assert!(summary.contains("reverted 2 collateral file(s)"), "summary: {summary}");
}

#[test]
fn reboot_reconcile_clears_dead_kept_cli_sub_and_reviewer_while_preserving_main_labels() {
    use crate::paths::Paths;
    use crate::terminals::{NewTerminal, Registry as PtyRegistry};

    let root =
        crate::test_tmp().join(format!("h2-pair-reboot-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();

    // Persist pre-reboot PTY registry: main `t1` (`keep=true`), plus kept CLI sub `t2` and reviewer `t3`
    // all still carrying their pre-reboot `state=live, pid=Some(...)` because the machine rebooted without
    // a graceful shutdown and no holder process survives.
    let mut pty_reg = PtyRegistry::default();
    let main_id = pty_reg
        .create(
            NewTerminal {
                argv: vec!["/usr/bin/zsh".into()],
                cwd: root.to_string_lossy().to_string(),
                cols: 80,
                rows: 24,
                keep: true,
                labels: BTreeMap::from([
                    ("pair.agent".into(), "claude".into()),
                    ("pair.kind".into(), "cli".into()),
                    ("pair.sub".into(), "t2".into()),
                    ("pair.reviewer.agent".into(), "codex".into()),
                    ("pair.reviewer.kind".into(), "cli".into()),
                    ("pair.reviewer".into(), "t3".into()),
                ]),
                ..Default::default()
            },
            1000,
        )
        .unwrap();
    pty_reg.terminals.get_mut(&main_id).unwrap().pid = Some(11111);
    pty_reg.terminals.get_mut(&main_id).unwrap().holder = Some("dead-holder".into());

    let sub_id = pty_reg
        .create(
            NewTerminal {
                argv: vec!["claude".into()],
                cwd: root.to_string_lossy().to_string(),
                cols: 80,
                rows: 24,
                keep: true,
                parent: Some("t1".into()),
                labels: BTreeMap::from([
                    ("pair.role".into(), "sub".into()),
                    ("pair.main".into(), "t1".into()),
                    ("pair.kind".into(), "cli".into()),
                ]),
                ..Default::default()
            },
            1001,
        )
        .unwrap();
    pty_reg.terminals.get_mut(&sub_id).unwrap().pid = Some(22222);
    pty_reg.terminals.get_mut(&sub_id).unwrap().holder = Some("dead-holder".into());

    let rev_id = pty_reg
        .create(
            NewTerminal {
                argv: vec!["codex".into()],
                cwd: root.to_string_lossy().to_string(),
                cols: 80,
                rows: 24,
                keep: true,
                parent: Some("t1".into()),
                labels: BTreeMap::from([
                    ("pair.role".into(), "reviewer".into()),
                    ("pair.main".into(), "t1".into()),
                    ("pair.kind".into(), "cli".into()),
                ]),
                ..Default::default()
            },
            1002,
        )
        .unwrap();
    pty_reg.terminals.get_mut(&rev_id).unwrap().pid = Some(33333);
    pty_reg.terminals.get_mut(&rev_id).unwrap().holder = Some("dead-holder".into());

    std::fs::write(paths.state.join("terminals.json"), serde_json::to_vec(&pty_reg).unwrap()).unwrap();

    let mut rev_spec = PairReviewerSpec::with_agent("codex");
    rev_spec.kind = PairSubKind::Cli;
    rev_spec.model = Some("gpt-5.4".into());
    let mut spec = PairSubSpec::with_agent("claude");
    spec.kind = PairSubKind::Cli;
    spec.model = Some("sonnet".into());
    spec.reviewer = Some(rev_spec);
    let binding = PairBinding {
        notice: Some(PairNoticeState::new()),
        receipt_verifier: None,
        main_addr: "t1".into(),
        sub_addr: Some("t2".into()),
        cwd: root.to_string_lossy().to_string(),
        spec,
        status: PairStatus::Ready,
        context_synced: true,
        last_synced_main_turn: 2,
        binding_epoch: 1,
        full_spec_injected_epoch: 1,
        injected_session_id: None,
        active_dispatch_id: None,
        last_error: None,
        startup_message: None,
        consecutive_failures: 0,
        total_dispatches: 1,
        reviewer_addr: Some("t3".into()),
        review_round: 0,
        review_base_ref: None,
        last_review_main_turn: None,
        review_handoff_turn: None,
        reviewer_total_usage: PairTokenUsage::default(),
        reviewer_last_active_ms: 0,
        total_usage: PairTokenUsage::default(),
        last_active_ms: 1002,
        active_worktree: None,
        active_worktree_base: None,
        active_worktree_branch: None,
        active_worktree_subdir: None,
        multi_repo_manifest: None,
        sub_cwd: None,
        bound_ms: 1000,
        updated_ms: 1002,
        pending_rollback_notices: Vec::new(),
        last_slice_snapshot: None,
        history: Vec::new(),
        tasks: std::collections::BTreeMap::new(),
        explorations: Vec::new(),
        explorations_trimmed: false,
        takeover: None,
        sub_resume: None,
    };
    let mut pair_state = PairStateFile::default();
    pair_state.bindings.insert("t1".into(), binding);
    let pair_state_path = store::state_path_from_state_dir(&paths.state);
    std::fs::create_dir_all(pair_state_path.parent().unwrap()).unwrap();
    store::save_state(&pair_state_path, &pair_state).unwrap();

    // Cold boot: no holders exist, so `attach_all` marks all pre-reboot PTYs `stopped_by_restart`
    // BEFORE `pair.reconcile_startup` runs.
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    {
        let st = core.lock();
        let main = st.pty_reg.terminals.get(&main_id).expect("kept main terminal must survive reboot");
        assert!(main.is_live() && main.keep);
        assert_eq!(main.reason.as_deref(), Some("stopped_by_restart"));
        assert_eq!(main.labels.get("pair.agent").map(String::as_str), Some("claude"));
        assert_eq!(main.labels.get("pair.model").map(String::as_str), Some("sonnet"));
        assert_eq!(main.labels.get("pair.reviewer.agent").map(String::as_str), Some("codex"));
        assert_eq!(main.labels.get("pair.reviewer.model").map(String::as_str), Some("gpt-5.4"));
        assert!(!main.labels.contains_key("pair.sub"), "stale pair.sub address must be cleared after reboot");
        assert!(!main.labels.contains_key("pair.reviewer"), "stale pair.reviewer address must be cleared after reboot");
        assert!(
            !st.pty_reg.terminals.contains_key(&sub_id),
            "dead kept CLI sub-agent must be removed so recover_kept_pty never resurrects it as a shell"
        );
        assert!(
            !st.pty_reg.terminals.contains_key(&rev_id),
            "dead kept CLI reviewer must be removed so recover_kept_pty never resurrects it as a shell"
        );
    }
    {
        let inner = core.pair.inner.lock().unwrap();
        let b = inner.state.bindings.get("t1").expect("pair binding must survive reboot");
        assert!(
            b.sub_addr.is_none(),
            "sub_addr must be cleared so sidebar renders pair-pending and next dispatch respawns"
        );
        assert!(
            b.reviewer_addr.is_none(),
            "reviewer_addr must be cleared so sidebar renders pair-reviewer-pending and next review respawns"
        );
        assert!(b.spec.active_reviewer().is_some(), "reviewer config must be preserved across reboot");
    }

    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

fn pair_paths(tag: &str) -> (std::path::PathBuf, crate::paths::Paths) {
    let root =
        crate::test_tmp().join(format!("h2-pair-{tag}-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    (root, paths)
}

fn save_pair(paths: &crate::paths::Paths, binding: PairBinding) {
    let mut state = PairStateFile::default();
    let main = binding.main_addr.clone();
    state.bindings.insert(main, binding);
    let path = store::state_path_from_state_dir(&paths.state);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    store::save_state(&path, &state).unwrap();
}

fn cli_binding(root: &std::path::Path, agent: &str, sub: Option<&str>, keep_labels: bool) -> PairBinding {
    let mut spec = PairSubSpec::with_agent(agent);
    spec.kind = PairSubKind::Cli;
    let mut binding = serde_json::from_value::<PairBinding>(serde_json::json!({
        "mainAddr": "t1", "cwd": root, "spec": spec, "boundMs": 1, "updatedMs": 1
    }))
    .unwrap();
    binding.sub_addr = sub.map(str::to_string);
    binding.context_synced = true;
    binding.last_synced_main_turn = 4;
    binding.status = PairStatus::Ready;
    let _ = keep_labels;
    binding
}

#[test]
fn reboot_keeps_cli_resume_for_unkept_and_kept_pair_children() {
    use crate::terminals::{NewTerminal, Registry as PtyRegistry, SavedCliResume};

    let (root, paths) = pair_paths("reboot-cli");
    let transcript = root.join("claude-sid.jsonl");
    std::fs::write(&transcript, "{\"type\":\"user\"}\n").unwrap();
    let mut pty = PtyRegistry::default();
    let main = pty
        .create(
            NewTerminal {
                argv: vec!["/bin/zsh".into()],
                cwd: root.to_string_lossy().into(),
                keep: true,
                cols: 80,
                rows: 24,
                ..Default::default()
            },
            1,
        )
        .unwrap();
    pty.terminals.get_mut(&main).unwrap().pid = Some(11);
    let saved = SavedCliResume {
        kind: "claude".into(),
        session_id: Some("claude-sid".into()),
        transcript_path: Some(transcript.display().to_string()),
        cli_argv: vec!["claude".into(), "--dangerously-skip-permissions".into()],
        wrapper_shell: None,
    };
    let mk = |pty: &mut PtyRegistry, keep: bool, role_main: &str| {
        let id = pty
            .create(
                NewTerminal {
                    argv: vec!["claude".into(), "--dangerously-skip-permissions".into()],
                    cwd: root.to_string_lossy().into(),
                    keep,
                    parent: Some("t1".into()),
                    cols: 80,
                    rows: 24,
                    labels: BTreeMap::from([
                        ("pair.role".into(), "sub".into()),
                        ("pair.main".into(), role_main.into()),
                    ]),
                    ..Default::default()
                },
                2,
            )
            .unwrap();
        let t = pty.terminals.get_mut(&id).unwrap();
        t.pid = Some(20 + id);
        t.saved_cli = Some(saved.clone());
        id
    };
    let unkept = mk(&mut pty, false, "t1");
    std::fs::write(paths.state.join("terminals.json"), serde_json::to_vec(&pty).unwrap()).unwrap();
    save_pair(&paths, cli_binding(&root, "claude", Some("t2"), false));
    let core = Core::start(paths.clone(), crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    {
        let inner = core.pair.inner.lock().unwrap();
        let resume = inner.state.bindings["t1"].sub_resume.as_ref().expect("unkept cli resume");
        assert_eq!(resume.cli_session_id.as_deref(), Some("claude-sid"));
        assert!(inner.state.bindings["t1"].sub_addr.is_none());
        assert!(!core.lock().pty_reg.terminals.contains_key(&unkept));
    }
    drop(core);

    // A second cold boot, with the child already gone, must not wipe the saved resume.
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    {
        let inner = core.pair.inner.lock().unwrap();
        assert_eq!(
            inner.state.bindings["t1"].sub_resume.as_ref().and_then(|r| r.cli_session_id.as_deref()),
            Some("claude-sid")
        );
    }
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn reboot_keeps_acp_resume_and_transcript_snapshot() {
    use crate::acp::proto::AcpContextUsage;
    use crate::agents::{NewAgent, Registry};

    let (root, paths) = pair_paths("reboot-acp");
    let mut reg = Registry::default();
    let main = reg
        .create(
            NewAgent {
                argv: vec!["main".into()],
                cwd: root.to_string_lossy().into(),
                keep: true,
                ..Default::default()
            },
            1,
        )
        .unwrap();
    let sub = reg
        .create(
            NewAgent {
                argv: vec!["agy".into(), "acp".into()],
                cwd: root.to_string_lossy().into(),
                keep: false,
                parent: Some(crate::agents::address(main)),
                labels: BTreeMap::from([
                    ("pair.role".into(), "sub".into()),
                    ("pair.main".into(), crate::agents::address(main)),
                ]),
                ..Default::default()
            },
            2,
        )
        .unwrap();
    {
        let a = reg.agents.get_mut(&sub).unwrap();
        a.pid = Some(42);
        a.acp_session_id = Some("acp-sess".into());
        a.can_load_session = true;
        a.turn = 3;
        a.context_usage = Some(AcpContextUsage { used: 900, size: 4000 });
    }
    let addr = reg.agents[&sub].address.clone();
    std::fs::write(paths.state.join("agents.json"), serde_json::to_vec(&reg).unwrap()).unwrap();
    std::fs::create_dir_all(paths.state.join("transcripts")).unwrap();
    std::fs::write(
        paths.state.join("transcripts").join(format!("{addr}.jsonl")),
        "{\"kind\":\"user\",\"turn\":3,\"text\":\"prior turn\",\"ts_ms\":1}\n",
    )
    .unwrap();
    let mut spec = PairSubSpec::with_agent("agy");
    spec.kind = PairSubKind::Acp;
    let mut binding = serde_json::from_value::<PairBinding>(serde_json::json!({
        "mainAddr": crate::agents::address(main), "cwd": root, "spec": spec, "boundMs": 1, "updatedMs": 1
    }))
    .unwrap();
    binding.sub_addr = Some(addr);
    binding.context_synced = true;
    binding.last_synced_main_turn = 5;
    save_pair(&paths, binding);

    let core = Core::start(paths.clone(), crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let main_addr = crate::agents::address(main);
    {
        let inner = core.pair.inner.lock().unwrap();
        let b = &inner.state.bindings[&main_addr];
        let resume = b.sub_resume.as_ref().expect("acp resume");
        assert_eq!(resume.acp_session_id.as_deref(), Some("acp-sess"));
        assert!(resume.can_load_session && resume.turn == 3 && resume.context_synced);
        assert_eq!(resume.context_usage.map(|u| u.used), Some(900));
        let snap = paths.state.join("pair").join("transcripts").join(resume.transcript_snapshot.as_ref().unwrap());
        assert!(std::fs::read_to_string(&snap).unwrap().contains("prior turn"));
        assert!(b.sub_addr.is_none());
    }
    drop(core);
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    {
        let inner = core.pair.inner.lock().unwrap();
        assert_eq!(
            inner.state.bindings[&main_addr].sub_resume.as_ref().and_then(|r| r.acp_session_id.as_deref()),
            Some("acp-sess")
        );
    }
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

fn paths_of(core: &Core) -> crate::paths::Paths {
    core.paths.clone()
}

#[tokio::test]
async fn reset_unbind_and_rebind_clear_resume_only_when_identity_changes() {
    let (root, paths) = pair_paths("invalidate");
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let main = {
        let mut st = core.lock();
        let id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: root.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.reg.agents[&id].address.clone()
    };
    core.pair
        .bind(
            &core,
            PairBindParams { main: Some(main.clone()), agent: Some("claude".into()), lazy: true, ..Default::default() },
        )
        .await
        .unwrap();
    let snap = paths_of(&core).state.join("pair").join("transcripts").join(format!("{main}.sub.jsonl"));
    std::fs::create_dir_all(snap.parent().unwrap()).unwrap();
    std::fs::write(&snap, "{\"kind\":\"user\",\"turn\":1,\"text\":\"keep\",\"ts_ms\":1}\n").unwrap();
    {
        let mut inner = core.pair.inner.lock().unwrap();
        let b = inner.state.bindings.get_mut(&main).unwrap();
        b.sub_resume = Some(resume::PairSubResume {
            kind: "acp".into(),
            agent: "claude".into(),
            cwd: b.cwd.clone(),
            turn: 2,
            acp_session_id: Some("sess".into()),
            transcript_snapshot: Some(format!("{main}.sub.jsonl")),
            ..resume::PairSubResume::default()
        });
    }
    core.pair.bind(&core, PairBindParams { main: Some(main.clone()), lazy: true, ..Default::default() }).await.unwrap();
    {
        let inner = core.pair.inner.lock().unwrap();
        assert!(inner.state.bindings[&main].sub_resume.is_some(), "unchanged bind keeps resume");
    }
    assert!(snap.exists());
    core.pair
        .bind(
            &core,
            PairBindParams { main: Some(main.clone()), agent: Some("codex".into()), lazy: true, ..Default::default() },
        )
        .await
        .unwrap();
    {
        let inner = core.pair.inner.lock().unwrap();
        assert!(inner.state.bindings[&main].sub_resume.is_none(), "agent change drops resume");
    }
    assert!(!snap.exists());

    std::fs::create_dir_all(snap.parent().unwrap()).unwrap();
    std::fs::write(&snap, "{\"kind\":\"user\",\"turn\":1,\"text\":\"again\",\"ts_ms\":1}\n").unwrap();
    {
        let mut inner = core.pair.inner.lock().unwrap();
        let b = inner.state.bindings.get_mut(&main).unwrap();
        b.sub_resume = Some(resume::PairSubResume {
            kind: b.spec.kind.as_str().into(),
            agent: b.spec.agent.clone(),
            cwd: b.cwd.clone(),
            transcript_snapshot: Some(format!("{main}.sub.jsonl")),
            ..resume::PairSubResume::default()
        });
    }
    core.pair.reset(&core, PairResetParams { main: Some(main.clone()), caller: None, on: None }).await.unwrap();
    {
        let inner = core.pair.inner.lock().unwrap();
        assert!(inner.state.bindings[&main].sub_resume.is_none());
    }
    assert!(!snap.exists());

    std::fs::write(&snap, "{\"kind\":\"user\",\"turn\":1,\"text\":\"gone\",\"ts_ms\":1}\n").unwrap();
    {
        let mut inner = core.pair.inner.lock().unwrap();
        inner.state.bindings.get_mut(&main).unwrap().sub_resume = Some(resume::PairSubResume {
            transcript_snapshot: Some(format!("{main}.sub.jsonl")),
            ..resume::PairSubResume::default()
        });
    }
    core.pair
        .unbind(&core, PairUnbindParams { main: Some(main.clone()), kill_sub: true, ..Default::default() })
        .await
        .unwrap();
    {
        let inner = core.pair.inner.lock().unwrap();
        assert!(!inner.state.bindings.contains_key(&main));
    }
    assert!(!snap.exists());
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn main_session_change_drops_sub_resume() {
    let (root, paths) = pair_paths("sid-clear");
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let main = {
        let mut st = core.lock();
        let id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: root.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.reg.agents[&id].address.clone()
    };
    {
        let mut inner = core.pair.inner.lock().unwrap();
        let mut spec = PairSubSpec::with_agent("agy");
        spec.kind = PairSubKind::Acp;
        let mut b = serde_json::from_value::<PairBinding>(serde_json::json!({
            "mainAddr": main, "cwd": root, "spec": spec, "boundMs": 1, "updatedMs": 1
        }))
        .unwrap();
        b.injected_session_id = Some("old-session".into());
        b.full_spec_injected_epoch = 1;
        b.binding_epoch = 1;
        b.sub_resume = Some(resume::PairSubResume {
            kind: "acp".into(),
            agent: "agy".into(),
            cwd: root.to_string_lossy().into(),
            acp_session_id: Some("sub-sess".into()),
            turn: 2,
            ..resume::PairSubResume::default()
        });
        inner.state.bindings.insert(main.clone(), b);
    }
    let cleared = core.pair.pair_turn_context(&core, &main, Some("new-session"), true, Some("continue the work"), None);
    assert!(cleared.is_some());
    {
        let inner = core.pair.inner.lock().unwrap();
        let b = &inner.state.bindings[&main];
        assert!(b.sub_resume.is_none(), "a new main session drops the sub resume");
        assert!(b.sub_addr.is_none());
    }
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn multi_repo_pair_isolation_error_is_actionable_and_creates_nothing() {
    use std::collections::BTreeSet;
    use std::process::Command;
    let root = crate::test_tmp().join(format!(
        "h2-pair-multi-preflight-{}-{}",
        std::process::id(),
        crate::platform::random_hex()
    ));
    let workspace = root.join("workspace");
    for name in ["A1", "A2"] {
        let repo = workspace.join(name);
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "base"]);
        git(&["config", "herdr2.pairDelivery", "commits"]);
    }
    let plain = root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert!(super::isolation::multi_repo_isolation_error(plain.to_str().unwrap()).is_none());

    let error = super::isolation::multi_repo_isolation_error(workspace.to_str().unwrap()).unwrap();
    assert_eq!(error.kind, "cannot_isolate");
    assert!(error.message.contains("multi-repository workspace"), "{}", error.message);
    assert!(error.message.contains("A1") && error.message.contains("A2"), "{}", error.message);
    assert!(error.message.contains("commit-mode"), "{}", error.message);
    assert!(error.message.contains("no worktrees were created"), "{}", error.message);
    assert!(!error.message.contains("initialize the workspace"), "{}", error.message);
    assert!(error.hint.contains("one repository"), "{}", error.hint);
    assert!(error.hint.contains("do not run `git init`"), "{}", error.hint);
    let entries: BTreeSet<String> = std::fs::read_dir(&workspace)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, BTreeSet::from(["A1".to_string(), "A2".to_string()]));

    let binding: PairBinding = serde_json::from_value(serde_json::json!({
        "mainAddr": "t1",
        "cwd": workspace.to_string_lossy(),
        "spec": PairSubSpec::with_agent("fake"),
        "boundMs": 1,
        "updatedMs": 1
    }))
    .unwrap();
    let state_dir = root.join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    let error =
        super::isolation::ensure_dispatch_isolation(&state_dir, &binding, false, "dp_multi_preflight", false, false)
            .unwrap_err();
    assert_eq!(error.kind, "cannot_isolate", "{error:?}");
    assert!(error.message.contains("multi-repository workspace"), "{}", error.message);
    assert!(error.message.contains("commit-mode"), "{}", error.message);
    assert!(error.message.contains("no worktrees were created"), "{}", error.message);
    assert!(!state_dir.join("worktrees").exists(), "preflight must not create any worktree directory");

    let error =
        super::isolation::ensure_dispatch_isolation(&state_dir, &binding, false, "dp_multi_from_dirty", true, true)
            .unwrap_err();
    assert_eq!(error.kind, "cannot_isolate", "{error:?}");
    assert!(error.message.contains("--from-dirty"), "{}", error.message);
    assert!(!state_dir.join("worktrees").exists(), "from-dirty rejection must not create worktree directories");

    let decision =
        super::isolation::ensure_dispatch_isolation(&state_dir, &binding, false, "dp_multi_formal", true, false)
            .unwrap();
    assert!(decision.freshly_created);
    assert!(decision.ctx.multi_repo_manifest.is_some());
    let manifest = decision.ctx.multi_repo_manifest.as_ref().unwrap();
    assert_eq!(
        crate::worktree::multi_repo::task::validate_multi_repo_task_checkout(&manifest.session_root).unwrap(),
        *manifest
    );
    crate::worktree::multi_repo::task::cleanup_multi_repo_task_checkout(&manifest.session_root).unwrap();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn non_force_unbind_allows_empty_non_git_worktree_and_removes_it() {
    let (root, paths) = pair_paths("empty-wt-unbind");
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let wt_root = isolation::worktrees_root(&core.pair.state_dir());
    std::fs::create_dir_all(&wt_root).unwrap();
    let wt_dir = wt_root.join("herdr2-wt-empty-leftover");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let wt_canon = wt_dir.canonicalize().unwrap();
    let main = {
        let mut st = core.lock();
        let id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: root.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.reg.agents[&id].address.clone()
    };
    {
        let mut inner = core.pair.inner.lock().unwrap();
        let mut spec = PairSubSpec::with_agent("codex");
        spec.kind = PairSubKind::Acp;
        let mut b = serde_json::from_value::<PairBinding>(serde_json::json!({
            "mainAddr": main, "cwd": root, "spec": spec, "boundMs": 1, "updatedMs": 1
        }))
        .unwrap();
        b.active_worktree = Some(wt_canon.to_string_lossy().into_owned());
        b.active_worktree_base = Some("deadbeef".into());
        inner.state.bindings.insert(main.clone(), b);
    }

    let res = core
        .pair
        .unbind(
            &core,
            PairUnbindParams { main: Some(main.clone()), kill_sub: true, force: false, ..Default::default() },
        )
        .await
        .expect("non-force unbind must succeed for empty non-git dir");
    assert!(res.unbound);
    assert!(!wt_canon.exists(), "empty managed leftover directory must be removed on unbind");
    {
        let inner = core.pair.inner.lock().unwrap();
        assert!(!inner.state.bindings.contains_key(&main));
        assert!(
            inner.state.retired_worktrees.is_empty(),
            "empty managed directory must not linger in retired_worktrees: {:?}",
            inner.state.retired_worktrees.keys().collect::<Vec<_>>()
        );
    }
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn force_unbind_clears_binding_and_kills_sub_on_broken_non_empty_worktree() {
    let (root, paths) = pair_paths("broken-wt-force-unbind");
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let wt_root = isolation::worktrees_root(&core.pair.state_dir());
    std::fs::create_dir_all(&wt_root).unwrap();
    let wt_dir = wt_root.join("herdr2-wt-broken-leftover");
    std::fs::create_dir_all(&wt_dir).unwrap();
    std::fs::write(wt_dir.join("leftover.txt"), "keep me\n").unwrap();
    let wt_canon = wt_dir.canonicalize().unwrap();
    let (main, sub) = {
        let mut st = core.lock();
        let main_id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: root.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        let main_addr = st.reg.agents[&main_id].address.clone();
        let sub_id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["sub".into()],
                    cwd: wt_canon.to_string_lossy().into(),
                    keep: true,
                    parent: Some(main_addr.clone()),
                    labels: BTreeMap::from([
                        ("pair.role".into(), "sub".into()),
                        ("pair.main".into(), main_addr.clone()),
                    ]),
                    ..Default::default()
                },
                2,
            )
            .unwrap();
        let sub_addr = st.reg.agents[&sub_id].address.clone();
        (main_addr, sub_addr)
    };
    {
        let mut inner = core.pair.inner.lock().unwrap();
        let mut spec = PairSubSpec::with_agent("codex");
        spec.kind = PairSubKind::Acp;
        let mut b = serde_json::from_value::<PairBinding>(serde_json::json!({
            "mainAddr": main, "cwd": root, "spec": spec, "boundMs": 1, "updatedMs": 1
        }))
        .unwrap();
        b.sub_addr = Some(sub.clone());
        b.active_worktree = Some(wt_canon.to_string_lossy().into_owned());
        b.active_worktree_base = Some("deadbeef".into());
        inner.state.bindings.insert(main.clone(), b);
    }

    let err = core
        .pair
        .unbind(
            &core,
            PairUnbindParams { main: Some(main.clone()), kill_sub: true, force: false, ..Default::default() },
        )
        .await
        .expect_err("non-force unbind must still refuse broken non-empty non-git dir");
    assert_eq!(err.kind, "invalid_state");

    let res = core
        .pair
        .unbind(&core, PairUnbindParams { main: Some(main.clone()), kill_sub: true, force: true, ..Default::default() })
        .await
        .expect("force unbind must succeed on broken non-empty non-git dir");
    assert!(res.unbound);
    assert_eq!(res.killed_sub.as_deref(), Some(sub.as_str()));
    assert!(wt_canon.join("leftover.txt").is_file(), "unknown files in broken dir must be preserved safely");
    {
        let inner = core.pair.inner.lock().unwrap();
        assert!(!inner.state.bindings.contains_key(&main));
    }
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
fn write_fake_acp_script(path: &std::path::Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
fn init_pair_test_repo(path: &std::path::Path) -> String {
    use std::process::Command;
    std::fs::create_dir_all(path).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(path)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-b", "main"]);
    std::fs::write(path.join("README.md"), "base\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "base"]);
    git(&["config", "herdr2.pairDelivery", "commits"]);
    git(&["rev-parse", "HEAD"])
}

#[cfg(unix)]
const FAKE_ACP_OK: &str = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"Fake","version":"1.0"},"agentCapabilities":{}}}'
      ;;
    *'"session/new"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s-1"}}'
      ;;
  esac
done
"#;

#[cfg(unix)]
#[tokio::test]
async fn eager_bind_starts_acp_worker_in_isolated_checkout() {
    let root = crate::test_tmp().join(format!("h2-pair-eager-{}", crate::platform::random_hex()));
    let repo = root.join("repo");
    init_pair_test_repo(&repo);
    let script = root.join("fake-acp");
    write_fake_acp_script(&script, FAKE_ACP_OK);
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let (main_id, main_addr) = {
        let mut st = core.lock();
        let id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: repo.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        (id, st.reg.agents[&id].address.clone())
    };
    let view = core
        .pair
        .bind(
            &core,
            PairBindParams {
                main: Some(main_addr.clone()),
                agent: Some(script.to_string_lossy().into()),
                kind: Some(PairSubKind::Acp),
                sandbox: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect("eager bind starts the ACP worker");
    assert_eq!(view.binding.status, PairStatus::Ready);
    assert!(view.sub_live, "eager bind must return a live worker");
    let sub_addr = view.binding.sub_addr.clone().expect("sub address allocated at bind");
    assert!(sub_addr.starts_with('a'), "{sub_addr}");
    let worktree = view.binding.active_worktree.clone().expect("isolated checkout prepared at bind");
    assert!(std::path::Path::new(&worktree).is_dir());
    assert_ne!(std::path::Path::new(&worktree).canonicalize().unwrap(), repo.canonicalize().unwrap());
    assert_eq!(view.binding.sub_cwd.as_deref(), Some(worktree.as_str()));
    {
        let st = core.lock();
        let main = &st.reg.agents[&main_id];
        assert_eq!(main.labels.get("pair.sub").map(String::as_str), Some(sub_addr.as_str()));
        assert_eq!(main.labels.get("pair.status").map(String::as_str), Some("ready"));
        let sub_id = st.reg.resolve(&sub_addr).unwrap();
        let sub = &st.reg.agents[&sub_id];
        assert_eq!(sub.labels.get("pair.role").map(String::as_str), Some("sub"));
        assert_eq!(sub.labels.get("pair.main").map(String::as_str), Some(main_addr.as_str()));
        assert_eq!(sub.cwd, worktree);
    }
    let res = core
        .pair
        .unbind(&core, PairUnbindParams { main: Some(main_addr), kill_sub: true, ..Default::default() })
        .await
        .unwrap();
    assert!(res.unbound);
    assert!(res.killed_sub.is_some(), "unbind terminates the eager worker");
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn eager_bind_exposes_acp_startup_failure_on_binding_and_labels() {
    let root = crate::test_tmp().join(format!("h2-pair-eager-fail-{}", crate::platform::random_hex()));
    let repo = root.join("repo");
    init_pair_test_repo(&repo);
    let script = root.join("fake-acp-fail");
    write_fake_acp_script(&script, "#!/bin/sh\necho 'Authentication required: please login' >&2\nexit 1\n");
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let (main_id, main_addr) = {
        let mut st = core.lock();
        let id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: repo.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        (id, st.reg.agents[&id].address.clone())
    };
    let err = core
        .pair
        .bind(
            &core,
            PairBindParams {
                main: Some(main_addr.clone()),
                agent: Some(script.to_string_lossy().into()),
                kind: Some(PairSubKind::Acp),
                sandbox: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect_err("ACP startup failure must fail bind");
    assert!(!err.message.trim().is_empty(), "startup failure needs an actionable message");
    let view = core.pair.get(&core, PairGetParams { main: Some(main_addr.clone()), ..Default::default() }).unwrap();
    let binding = view.binding.expect("failed binding is retained for retry/inspection");
    assert_eq!(binding.binding.status, PairStatus::Error);
    assert!(binding.binding.sub_addr.is_none());
    let last_error = binding.binding.last_error.as_deref().unwrap_or_default();
    assert!(!last_error.trim().is_empty(), "failed eager bind must persist its startup error");
    {
        let st = core.lock();
        let main = &st.reg.agents[&main_id];
        assert_eq!(main.labels.get("pair.status").map(String::as_str), Some("error"));
        assert!(main.labels.get("pair.error").is_some_and(|e| !e.is_empty()));
    }
    core.pair
        .unbind(&core, PairUnbindParams { main: Some(main_addr), kill_sub: true, ..Default::default() })
        .await
        .unwrap();
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn eager_bind_multi_repo_prepares_checkout_launches_worker_and_releases_on_unbind() {
    let root = crate::test_tmp().join(format!("h2-pair-eager-multi-{}", crate::platform::random_hex()));
    let workspace = root.join("workspace");
    init_pair_test_repo(&workspace.join("A1"));
    init_pair_test_repo(&workspace.join("A2"));
    let script = root.join("fake-acp");
    write_fake_acp_script(&script, FAKE_ACP_OK);
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let main_addr = {
        let mut st = core.lock();
        let id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: workspace.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.reg.agents[&id].address.clone()
    };
    let view = core
        .pair
        .bind(
            &core,
            PairBindParams {
                main: Some(main_addr.clone()),
                agent: Some(script.to_string_lossy().into()),
                kind: Some(PairSubKind::Acp),
                sandbox: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect("eager bind works on a non-Git multi-repository root");
    assert_eq!(view.binding.status, PairStatus::Ready);
    assert!(view.sub_live);
    assert!(!workspace.join(".git").exists(), "eager bind must never run `git init` at the workspace root");
    let manifest = view.binding.multi_repo_manifest.clone().expect("preflight aggregate manifest");
    assert_eq!(manifest.repos.len(), 2);
    let session_root = manifest.session_root.to_string_lossy().into_owned();
    assert_eq!(view.binding.active_worktree.as_deref(), Some(session_root.as_str()));
    assert_eq!(view.binding.sub_cwd.as_deref(), Some(session_root.as_str()));
    for entry in &manifest.repos {
        assert!(entry.worktree_path.is_dir());
        assert_eq!(entry.origin_root, workspace.join(&entry.logical_name).canonicalize().unwrap());
        let out = std::process::Command::new("git")
            .args(["worktree", "list", "--porcelain"])
            .current_dir(&entry.origin_root)
            .output()
            .unwrap();
        assert!(out.status.success());
        let count = String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.starts_with("worktree ")).count();
        assert_eq!(count, 2, "one worktree per repository after eager bind");
    }
    // Clean unbind releases the preflight checkout and its Core-owned task branches.
    core.pair
        .unbind(&core, PairUnbindParams { main: Some(main_addr), kill_sub: true, ..Default::default() })
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if !manifest.session_root.exists() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            panic!("preflight aggregate checkout was not released after clean unbind");
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    for entry in &manifest.repos {
        let out = std::process::Command::new("git")
            .args(["for-each-ref", "--format=%(refname)", "refs/heads/herdr2/task/"])
            .current_dir(&entry.origin_root)
            .output()
            .unwrap();
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert!(text.is_empty(), "preflight task branch must be deleted, got {text}");
    }
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn auto_bind_new_session_starts_worker_eagerly() {
    let root = crate::test_tmp().join(format!("h2-pair-auto-eager-{}", crate::platform::random_hex()));
    let repo = root.join("repo");
    init_pair_test_repo(&repo);
    let script = root.join("fake-acp");
    write_fake_acp_script(&script, FAKE_ACP_OK);
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let (main_id, main_addr) = {
        let mut st = core.lock();
        let id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: repo.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        let addr = st.reg.agents[&id].address.clone();
        (id, addr)
    };
    {
        let mut inner = core.pair.inner.lock().unwrap();
        inner.config.auto_bind_new_sessions = true;
        let mut spec = PairSubSpec::with_agent(script.to_string_lossy().into_owned());
        spec.kind = PairSubKind::Acp;
        spec.sandbox = false;
        inner.config.default_sub = Some(spec);
    }
    core.pair.maybe_auto_bind_new_session(&core, &main_addr, &repo.to_string_lossy());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let view = loop {
        let v = core.pair.get(&core, PairGetParams { main: Some(main_addr.clone()), ..Default::default() }).unwrap();
        if let Some(b) = v.binding
            && b.binding.status == PairStatus::Ready
            && b.binding.sub_addr.is_some()
        {
            break b;
        }
        if std::time::Instant::now() >= deadline {
            let cur =
                core.pair.get(&core, PairGetParams { main: Some(main_addr.clone()), ..Default::default() }).unwrap();
            panic!("auto-bind did not eagerly start worker: {cur:?}");
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(view.sub_live, "automatic binding starts a live worker");
    assert!(view.binding.active_worktree.is_some(), "automatic binding prepares its checkout");
    {
        let st = core.lock();
        assert_eq!(st.reg.agents[&main_id].labels.get("pair.status").map(String::as_str), Some("ready"));
    }
    core.pair
        .unbind(&core, PairUnbindParams { main: Some(main_addr), kill_sub: true, ..Default::default() })
        .await
        .unwrap();
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}
