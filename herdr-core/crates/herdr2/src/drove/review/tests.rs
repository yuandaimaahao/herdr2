use super::*;

#[test]
fn provider_error_detection_catches_codex_model_not_found() {
    let raw = "Warning: Model metadata for `gpt-6.2-sol` not found.\n\n{\"error\":{\"type\":\"invalid_request_error\",\"message\":\"The 'gpt-6.2-sol' model is not supported when using Codex with a ChatGPT account.\",\"code\":\"model_not_found\"},\"status\":400,\"type\":\"error\"}\n";
    assert!(try_parse_review_verdict(raw).is_none());
    let err = looks_like_provider_error(raw).expect("expected provider error");
    assert!(err.contains("gpt-6.2-sol"), "{err}");
}

#[test]
fn build_reviewer_candidates_orders_fallbacks_and_respects_different_agent() {
    let cfg = RoleConfig {
        label: None,
        summary: None,
        access: Some(RoleAccessMode::Readonly),
        allowed_paths: Vec::new(),
        primary: RoleTarget {
            agent: "codex".into(),
            model: Some("gpt-6.2-sol".into()),
            effort: Effort::High,
            fast: false,
            context: None,
            strengths: Vec::new(),
            note: None,
        },
        fallbacks: vec![RoleTarget {
            agent: "agy".into(),
            model: Some("gemini-4-carbon-high".into()),
            effort: Effort::High,
            fast: false,
            context: None,
            strengths: Vec::new(),
            note: None,
        }],
        prompt: None,
    };
    let spec = ReviewSpec { different_agent: Some(true), max_rounds: Some(1), ..Default::default() };
    let cands = build_reviewer_candidates(&cfg, &spec, "codex", None, &[], &[]);
    assert_eq!(cands.len(), 2);
    assert_eq!(cands[0].agent, "agy");
    assert_eq!(cands[1].agent, "codex");

    let failed_att = Attempt {
        id: "att_rev_fail".into(),
        task_id: "tsk_1".into(),
        run_id: "run_1".into(),
        worker_id: "wrk_rev_fail".into(),
        agent: "codex".into(),
        model: Some("gpt-6.2-sol".into()),
        effort: None,
        fast: None,
        route_reason: "review".into(),
        reused: false,
        retry_of: None,
        hint: None,
        started_at: "2026-01-01T00:00:00Z".into(),
        ended_at: None,
        awaiting_late_done: None,
        tokens: TokenCounts::default(),
        cost: None,
        estimated: None,
        outcome: Some(Outcome::Failed),
        failure: Some(AttemptFailure { kind: FailureKind::AgentError, message: "model_not_found".into() }),
        result: None,
        kind: Some("review".into()),
        review_round: None,
        verifying: None,
        verify_rejections: None,
        stagnant_rejections: None,
        last_verify_hash: None,
        last_tree_sha: None,
        round_base_tree: None,
        round_base_commit: None,
        verify_log_artifact_id: None,
        verify_ms: None,
        approval_wait_ms: None,
        verify_ai_digest: None,
        ai_diagnosis: None,
        spinning_detected_at: None,
        acknowledged_spec_version: None,
        unconfirmed_revisions: Vec::new(),
        worker_check: None,
    };
    let cands_after_fail = build_reviewer_candidates(
        &cfg,
        &ReviewSpec { max_rounds: Some(1), ..Default::default() },
        "claude",
        None,
        &[],
        &[failed_att],
    );
    assert_eq!(cands_after_fail[0].agent, "agy");
    assert_eq!(cands_after_fail[1].agent, "codex");

    // Default (`different_agent: None`) prefers heterogeneous reviewer over author's agent.
    let cands_default_diff = build_reviewer_candidates(
        &cfg,
        &ReviewSpec { max_rounds: Some(1), ..Default::default() },
        "codex",
        None,
        &[],
        &[],
    );
    assert_eq!(cands_default_diff[0].agent, "agy");
    assert_eq!(cands_default_diff[1].agent, "codex");

    // Explicit `different_agent: Some(false)` keeps primary agent first.
    let cands_same_ok = build_reviewer_candidates(
        &cfg,
        &ReviewSpec { different_agent: Some(false), max_rounds: Some(1), ..Default::default() },
        "codex",
        None,
        &[],
        &[],
    );
    assert_eq!(cands_same_ok[0].agent, "codex");
}

#[test]
fn review_circuit_state_machine_enforces_two_rounds_handoff_then_single_post_handoff_then_hard_stop() {
    let dir = std::env::temp_dir().join(format!("herdr2-review-cb-{}", super::super::crypto::rand_id("t")));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = crate::paths::Paths {
        state: dir.clone(),
        config: dir.join("config.toml"),
        socket: dir.join("core.sock"),
        holder_socket: dir.join("core.holder.sock"),
    };
    let dpaths = super::super::config::DrovePaths::from_paths(&paths);
    let store = super::super::store::Store::open(&dpaths).unwrap();
    let run = store.create_run(super::super::store::CreateRunInput {
        objective: "test review circuit".into(),
        cwd: dir.display().to_string(),
        host: "herdr2".into(),
        host_session: "t1".into(),
        agent: None,
        model: None,
        host_pid: None,
        session_bound: None,
        max_concurrency: 2,
        budget: None,
        verify: None,
        verify_policy: None,
        goal: None,
    });
    let task = store.create_task(super::super::store::CreateTaskInput {
        run_id: run.id,
        key: "final-review".into(),
        title: "Final Review".into(),
        phase: None,
        spec: Spec {
            target: "workspace".into(),
            change: "Review".into(),
            constraints: None,
            ownership: None,
            acceptance: "Approved".into(),
            verify: None,
            verify_mode: None,
        },
        tags: Vec::new(),
        files: Vec::new(),
        strict_files: None,
        deps: Vec::new(),
        output_schema: None,
        isolation: Isolation::None,
        timeout_sec: None,
        stall_warn_sec: None,
        stall_kill_sec: None,
        when: None,
        assign: Some(Assign { role: Some("reviewer".into()), ..Default::default() }),
        status: TaskStatus::Ready,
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
        channels: Vec::new(),
        research_refs: Vec::new(),
    });
    assert!(is_standalone_reviewer_task(&task));

    // Round 1 fails -> still Normal (1/2).
    let (t1, out1) = record_review_non_pass(
        &store,
        &task.id,
        DEFAULT_MAX_NORMAL_REVIEW_ROUNDS,
        "changes_requested",
        "R1 issue",
        vec!["missing timeout".into()],
        Some("att_1"),
    );
    assert_eq!(out1, ReviewCircuitOutcome::ContinueNormal);
    let rc1 = t1.unwrap().review_circuit.unwrap();
    assert_eq!(rc1.stage, ReviewCircuitStage::Normal);
    assert_eq!(rc1.review_rounds, 1);
    assert!(!rc1.handoff_to_coordinator);

    // Round 2 fails -> trips HandoffToCoordinator (2/2).
    let (t2, out2) = record_review_non_pass(
        &store,
        &task.id,
        DEFAULT_MAX_NORMAL_REVIEW_ROUNDS,
        "changes_requested",
        "R2 issue",
        vec!["race condition".into()],
        Some("att_2"),
    );
    assert_eq!(out2, ReviewCircuitOutcome::HandoffToCoordinator);
    let rc2 = t2.unwrap().review_circuit.unwrap();
    assert_eq!(rc2.stage, ReviewCircuitStage::HandoffToCoordinator);
    assert_eq!(rc2.review_rounds, 2);
    assert!(rc2.handoff_to_coordinator);
    assert!(!rc2.post_handoff_review_used);
    assert!(!rc2.awaiting_user_decision);
    assert_eq!(rc2.history.len(), 2);

    // Simulate Coordinator triggering the single post-handoff review.
    store.update_task(&task.id, |t| {
        let rc = t.review_circuit.as_mut().unwrap();
        rc.stage = ReviewCircuitStage::PostHandoffReview;
        rc.post_handoff_review_used = true;
    });

    // Round 3 (post-handoff) fails -> trips hard AwaitingUserDecision!
    let (t3, out3) = record_review_non_pass(
        &store,
        &task.id,
        DEFAULT_MAX_NORMAL_REVIEW_ROUNDS,
        "rejected",
        "R3 disagreement",
        vec!["second-order fault injection".into()],
        Some("att_3"),
    );
    assert_eq!(out3, ReviewCircuitOutcome::AwaitingUserDecision);
    let rc3 = t3.unwrap().review_circuit.unwrap();
    assert_eq!(rc3.stage, ReviewCircuitStage::AwaitingUserDecision);
    assert_eq!(rc3.review_rounds, 3);
    assert!(rc3.handoff_to_coordinator);
    assert!(rc3.post_handoff_review_used);
    assert!(rc3.awaiting_user_decision);
    assert!(rc3.history.last().unwrap().post_handoff);

    // Approval clears circuit cleanly.
    record_review_passed(&store, &task.id);
    let rc4 = store.get_task(&task.id).unwrap().review_circuit.unwrap();
    assert_eq!(rc4.stage, ReviewCircuitStage::Cleared);
    assert!(!rc4.awaiting_user_decision);

    // Helper checks for structured verdicts & findings.
    assert_eq!(
        is_review_rejection_data(Some(&serde_json::json!({ "review_status": "changes_requested" })), None).as_deref(),
        Some("changes_requested")
    );
    assert_eq!(
        is_review_rejection_data(Some(&serde_json::json!({ "verdict": "reject" })), None).as_deref(),
        Some("reject")
    );
    assert_eq!(
        is_review_rejection_data(Some(&serde_json::json!({ "approved": false })), None).as_deref(),
        Some("changes_requested")
    );
    assert_eq!(is_review_rejection_data(None, Some(&["blocking defect".into()])).as_deref(), Some("changes_requested"));
    assert!(is_review_approval_data(Some(&serde_json::json!({ "reviewStatus": "approved" }))));
    assert!(is_review_approval_data(Some(&serde_json::json!({ "verdict": "lgtm" }))));
    assert!(is_review_approval_data(Some(&serde_json::json!({ "approved": true }))));
    assert!(!is_review_approval_data(Some(&serde_json::json!({ "approved": false }))));

    let extracted = extract_key_findings(
        Some(&serde_json::json!({ "findings": [{ "severity": "high", "file": "a.rs", "message": "leak" }] })),
        None,
        "fallback",
    );
    assert_eq!(extracted, vec!["[high] a.rs: leak"]);
    assert_eq!(
        extract_key_findings(
            Some(&serde_json::json!({ "blockers": ["missing lock", "race on drop"] })),
            None,
            "fallback",
        ),
        vec!["missing lock", "race on drop"]
    );
    assert_eq!(extract_key_findings(None, None, "fallback summary"), vec!["fallback summary"]);

    // History caps at 8 entries even across repeated override failures.
    for i in 0..8 {
        let _ = record_review_non_pass(
            &store,
            &task.id,
            DEFAULT_MAX_NORMAL_REVIEW_ROUNDS,
            "changes_requested",
            &format!("extra {i}"),
            Vec::new(),
            None,
        );
    }
    let capped = store.get_task(&task.id).unwrap().review_circuit.unwrap();
    assert_eq!(capped.history.len(), 8);
    assert_eq!(capped.stage, ReviewCircuitStage::AwaitingUserDecision);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn candidate_patch_excludes_preexisting_dirty_files_and_preserves_git_index() {
    let dir = std::env::temp_dir().join(format!("herdr2-patch-iso-{}", super::super::crypto::rand_id("t")));
    std::fs::create_dir_all(&dir).unwrap();
    let cwd = dir.to_str().unwrap();
    for args in [&["init"][..], &["config", "user.email", "t@drove.local"][..], &["config", "user.name", "Drove"][..]] {
        assert!(super::super::bg_std_command("git").arg("-C").arg(&dir).args(args).output().unwrap().status.success());
    }
    std::fs::write(dir.join("committed.txt"), "base\n").unwrap();
    std::fs::write(dir.join("user_dirty.txt"), "clean\n").unwrap();
    assert!(super::super::bg_std_command("git").args(["-C", cwd, "add", "."]).output().unwrap().status.success());
    assert!(
        super::super::bg_std_command("git")
            .args(["-C", cwd, "commit", "-m", "init"])
            .output()
            .unwrap()
            .status
            .success()
    );

    // User has pre-existing unstaged + untracked changes BEFORE the task starts (`isolation: none`).
    std::fs::write(dir.join("user_dirty.txt"), "user-uncommitted-edit\n").unwrap();
    std::fs::write(dir.join("user_untracked.txt"), "user-scratch\n").unwrap();
    let index_before = std::fs::read(dir.join(".git/index")).unwrap();

    let baseline = super::super::roles::capture_dirty_baseline(cwd);
    assert!(baseline.tree_sha.is_some());

    // Task author modifies `committed.txt` and creates `task_new.txt`.
    std::fs::write(dir.join("committed.txt"), "author-updated\n").unwrap();
    std::fs::write(dir.join("task_new.txt"), "author-new\n").unwrap();

    let patch = capture_candidate_patch(cwd, &baseline);
    let index_after = std::fs::read(dir.join(".git/index")).unwrap();

    assert_eq!(index_before, index_after, "capture_candidate_patch must never mutate .git/index");
    assert!(patch.contains("committed.txt") && patch.contains("+author-updated"), "missing author edit: {patch}");
    assert!(patch.contains("task_new.txt") && patch.contains("+author-new"), "missing author new file: {patch}");
    assert!(!patch.contains("user_dirty.txt"), "leaked pre-existing unstaged file into review patch: {patch}");
    assert!(!patch.contains("user_untracked.txt"), "leaked pre-existing untracked file into review patch: {patch}");

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn breaker_verdict_parser_and_scope_globs_enforce_test_only_mutations() {
    let broken = try_parse_breaker_verdict(
        r#"Found race condition: {"verdict":"broken","summary":"panics on empty slice","findings":[{"severity":"high","file":"tests/edge_test.rs","message":"panicked at index 0"}]}"#,
    )
    .expect("should parse broken verdict");
    assert!(is_breaker_broken_claim(&broken.verdict));
    assert_eq!(broken.summary, "panics on empty slice");

    let passed = try_parse_breaker_verdict(r#"{"verdict":"pass","summary":"All boundary tests green"}"#)
        .expect("should parse pass verdict");
    assert!(!is_breaker_broken_claim(&passed.verdict));

    let scope_cfg = RoleConfig {
        label: None,
        summary: None,
        access: Some(RoleAccessMode::ScopedWrite),
        allowed_paths: default_breaker_test_globs(),
        primary: RoleTarget {
            agent: "codex".into(),
            model: None,
            effort: Effort::High,
            fast: false,
            context: None,
            strengths: Vec::new(),
            note: None,
        },
        fallbacks: Vec::new(),
        prompt: None,
    };
    assert!(
        super::super::roles::find_scope_violations(
            &scope_cfg,
            &["tests/auth_edge.rs".into(), "crates/api/src/foo_test.rs".into()]
        )
        .is_empty()
    );
    assert_eq!(
        super::super::roles::find_scope_violations(&scope_cfg, &["tests/auth_edge.rs".into(), "src/auth.rs".into()]),
        vec!["src/auth.rs".to_string()]
    );
}

#[test]
fn external_round_patch_remains_default_delta_and_truncation_flag_is_preserved() {
    let selected = select_review_patches("CUMULATIVE_EXTERNAL".into(), "ROUND2_EXTERNAL_DELTA".into(), true, None);
    assert_eq!(selected.cumulative, "CUMULATIVE_EXTERNAL");
    assert_eq!(selected.round, "ROUND2_EXTERNAL_DELTA");
    assert!(selected.truncated, "legacy round patch truncation must not be lost");
    assert!(selected.fallback_reason.is_none());
    assert!(!selected.rework_attempt);

    let fallback = select_review_patches(
        "cumulative-fallback".into(),
        "ROUND2_EXTERNAL_DELTA".into(),
        true,
        Some(super::super::rounds::ReviewPatches {
            round: "CUMULATIVE_SNAPSHOT_FALLBACK".into(),
            cumulative: "CUMULATIVE_SNAPSHOT_FALLBACK".into(),
            fallback_reason: Some("round baseline unavailable".into()),
            rework_attempt: false,
        }),
    );
    assert_eq!(fallback.round, "ROUND2_EXTERNAL_DELTA", "unreliable snapshot must not replace the external delta");
    assert!(fallback.truncated, "fallback keeps the exported patch truncation flag");
    assert_eq!(fallback.fallback_reason.as_deref(), Some("round baseline unavailable"));

    let reliable = select_review_patches(
        "CUMULATIVE_SNAPSHOT".into(),
        "ROUND2_EXTERNAL_DELTA".into(),
        true,
        Some(super::super::rounds::ReviewPatches {
            round: "TRUE_ROUND2_TREE_DIFF".into(),
            cumulative: "CUMULATIVE_SNAPSHOT".into(),
            fallback_reason: None,
            rework_attempt: false,
        }),
    );
    assert_eq!(reliable.round, "TRUE_ROUND2_TREE_DIFF");
    assert!(!reliable.truncated, "reliable full tree diff replaces the truncated export flag");
    assert!(reliable.fallback_reason.is_none());
}

#[test]
fn reviewer_prompt_fallback_keeps_author_round_patch_unverified_and_cumulative_separate() {
    use crate::drove::review_patch::{InlineReviewPromptInput, build_inline_review_prompt};
    use crate::drove::types::{ReviewSpec, Task};
    use serde_json::json;
    use std::path::Path;
    let task: Task = serde_json::from_value(json!({
        "id": "tsk_fb",
        "runId": "run_fb",
        "key": "rework-fallback",
        "title": "Fallback round review",
        "spec": {"target": "service.rs", "change": "Fix", "acceptance": "ok"},
        "status": "running",
        "createdAt": "2026-01-01T00:00:00Z",
        "updatedAt": "2026-01-01T00:00:00Z"
    }))
    .unwrap();
    let prompt = build_inline_review_prompt(&InlineReviewPromptInput {
        task: &task,
        spec: &ReviewSpec::default(),
        run_cwd: "/work/repo",
        work_cwd: "/work/repo",
        round: 2,
        max_rounds: 2,
        is_post_handoff: false,
        warm_session: false,
        full_patch_text: "CUMULATIVE_CONTEXT_ONLY_MARKER",
        delta_patch_text: Some("AUTHOR_EXPORTED_ROUND_PATCH_MARKER"),
        full_patch_path: Some(Path::new("/tmp/artifacts/review-att-fb-r2.patch")),
        delta_patch_path: Some(Path::new("/tmp/artifacts/review-att-fb-delta-r2.patch")),
        prev_round: None,
        unreported_local_files: &[],
        patch_truncated: true,
        round_diff_fallback: Some("round baseline snapshot unavailable; author export is not snapshot-verified"),
        rework_attempt: false,
    });
    assert!(prompt.contains("AUTHOR_EXPORTED_ROUND_PATCH_MARKER"), "{prompt}");
    assert!(!prompt.contains("CUMULATIVE_CONTEXT_ONLY_MARKER"), "{prompt}");
    assert!(prompt.contains("ROUND DIFF FALLBACK (UNVERIFIED)"), "{prompt}");
    assert!(prompt.contains("comes from the author export"), "{prompt}");
    assert!(prompt.contains("could not be verified against a preserved round snapshot"), "{prompt}");
    assert!(prompt.contains("attached only as a separate file"), "{prompt}");
    assert!(prompt.contains("Author-exported round patch file (unverified against round snapshots)"), "{prompt}");
    assert!(
        prompt.contains("Cumulative candidate patch file (separate context only, NOT this round's patch)"),
        "{prompt}"
    );
    assert!(prompt.contains("Author-Exported Round Diff (NOT snapshot-verified)"), "{prompt}");
    assert!(!prompt.contains("The patch below is the cumulative candidate patch"), "{prompt}");
    assert!(!prompt.contains("Fallback cumulative patch file"), "{prompt}");
    assert!(prompt.contains("Exported `.patch` exceeded the 2 MiB safety cap"), "{prompt}");
}
