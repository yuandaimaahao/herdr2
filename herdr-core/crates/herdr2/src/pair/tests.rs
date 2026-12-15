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
        sub_cwd: None,
        bound_ms: 1000,
        updated_ms: 1002,
        pending_rollback_notices: Vec::new(),
        history: Vec::new(),
        tasks: std::collections::BTreeMap::new(),
        explorations: Vec::new(),
        explorations_trimmed: false,
        takeover: None,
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
        assert!(main.labels.get("pair.sub").is_none(), "stale pair.sub address must be cleared after reboot");
        assert!(main.labels.get("pair.reviewer").is_none(), "stale pair.reviewer address must be cleared after reboot");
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
