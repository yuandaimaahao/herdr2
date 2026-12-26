use super::*;

#[test]
fn dispatch_prompt_is_minimal_contract_without_process_micromanagement() {
    let params = PairDispatchParams {
        task: "Update handler and call sites".into(),
        files_hint: vec!["src/handler.ts".into(), "src/routes.ts".into()],
        check_cmd: Some("npx tsc --noEmit".into()),
        verify_cmd: Some("npm test".into()),
        ..Default::default()
    };

    // v2 isolated prompt shape (snapshot mode); legacy shape is asserted further below.
    let iso_prompt =
        build_dispatch_prompt("dp_1", "", &params, None, InferredHints::default(), WorkspaceMode::Git, None);
    assert!(iso_prompt.contains("ISOLATED Git worktree"), "{iso_prompt}");
    assert!(!iso_prompt.contains("patch export --id dp_1 --files"), "local export protocol must be gone: {iso_prompt}");
    assert!(iso_prompt.contains("--from-file"), "{iso_prompt}");
    assert!(iso_prompt.contains("<pair-result>"), "{iso_prompt}");
    let provider = build_dispatch_prompt(
        "dp_1",
        "[Workspace] Deliver by git commit",
        &params,
        None,
        InferredHints::default(),
        WorkspaceMode::Provider,
        None,
    );
    assert!(provider.contains("[Workspace] Deliver by git commit"));
    assert!(provider.contains("each isolated repository"));
    assert!(!provider.contains("Do not commit") && !provider.contains("Core records Git commits"));
    assert!(provider.contains("Verification guidance (prompt expectation"), "{provider}");
    // Commit-mode (task-branch) shape: commit delivery + head receipt, still no patch protocol.
    let branch_prompt = build_dispatch_prompt(
        "dp_1",
        "",
        &params,
        None,
        InferredHints::default(),
        WorkspaceMode::Git,
        Some("herdr2/task/dp_1"),
    );
    assert!(branch_prompt.contains("ISOLATED Git worktree"), "{branch_prompt}");
    assert!(branch_prompt.contains("on task branch herdr2/task/dp_1"), "{branch_prompt}");
    assert!(branch_prompt.contains("Deliver by COMMITTING"), "{branch_prompt}");
    assert!(branch_prompt.contains("NEVER rewrite commits you already delivered"), "{branch_prompt}");
    assert!(branch_prompt.contains("CLEAN worktree"), "{branch_prompt}");
    assert!(branch_prompt.contains("set \"head\" to the FULL commit SHA"), "{branch_prompt}");
    assert!(
        !branch_prompt.contains("patch export --id dp_1 --files"),
        "local export protocol must be gone: {branch_prompt}"
    );
    assert!(is_receipt_template_payload(&receipt_template_payload_branch("dp_1"), "dp_1"));
    let prompt =
        build_dispatch_prompt("dp_1", "", &params, None, InferredHints::default(), WorkspaceMode::Legacy, None);
    assert!(prompt.contains("Reference check: `npx tsc --noEmit`"));
    assert!(prompt.contains("Verification guidance (prompt expectation"), "{prompt}");
    assert!(
        prompt.contains(
            "\n\nVerification guidance (prompt expectation — adapt verification dynamically to your changes; Core never executes this as a fixed command):\nnpm test"
        ),
        "{prompt}"
    );
    assert!(!prompt.contains("Requested worker check"), "{prompt}");
    assert!(!prompt.contains("Independent verification"), "{prompt}");
    assert!(prompt.contains("Suggested starting points:"), "{prompt}");
    assert!(!prompt.contains("Read ONLY"));
    assert!(!prompt.contains("Batch-edit"));
    assert!(!prompt.contains("Preserve full diagnostics"));

    // Scope guardrail: worker chooses checks, no narration.
    assert!(prompt.contains("Choose and run relevant checks yourself, fix actionable failures and report commands, results or reasons for skipping. Core will not rerun checks"), "{prompt}");
    assert!(prompt.contains("avoid repo-wide formatters, linters, or full test suites"), "{prompt}");
    assert!(prompt.contains("ignore unrelated pre-existing failures in files you did not touch"), "{prompt}");
    assert!(prompt.contains("dp_1.patch"), "{prompt}");
    assert!(
        prompt.contains("h2 pair patch record --id dp_1")
            && prompt.contains("h2 pair patch export --id dp_1")
            && prompt.contains("--from-file")
            && prompt.contains("--stdin"),
        "{prompt}"
    );
    assert!(!prompt.contains("GIT_INDEX_FILE"), "remote inline bash snippet should be slimmed: {prompt}");
    assert!(prompt.contains("Core never generates `.patch` on your behalf"), "{prompt}");
    assert!(prompt.contains("<pair-result>"), "{prompt}");
    // Present verbatim even without a verify command.
    let no_verify = build_dispatch_prompt(
        "dp_2",
        "",
        &PairDispatchParams { task: "t".into(), ..Default::default() },
        None,
        InferredHints::default(),
        WorkspaceMode::Git,
        None,
    );
    assert!(no_verify.contains("Choose and run relevant checks yourself, fix actionable failures and report commands, results or reasons for skipping. Core will not rerun checks"), "{no_verify}");

    assert!(no_verify.contains("workerCheck") && !no_verify.contains("Independent verification"));
    let binding: PairBinding = serde_json::from_value(json!({
        "mainAddr": "t1",
        "cwd": "/tmp",
        "spec": { "agent": "claude", "model": "haiku" },
        "boundMs": 0,
        "updatedMs": 0
    }))
    .unwrap();
    let full_ctx = build_full_pair_context(&binding, true, None);
    let micro_ctx = build_micro_pair_anchor(&binding, false, None, 0);
    assert!(full_ctx.contains("independently verifiable slice") && !full_ctx.contains("1-3 cohesive files"));
    assert!(full_ctx.contains("final verification backstop"), "{full_ctx}");
    assert!(micro_ctx.contains("1 small, bounded, verifiable slice") && !micro_ctx.contains("1-3 cohesive files"));
    assert!(full_ctx.contains("--compact") && full_ctx.contains("cumulative diff"), "{full_ctx}");
    assert!(micro_ctx.contains("--compact") && micro_ctx.contains("prior decisions"), "{micro_ctx}");
    let slice_hint = "For multi-step or multi-module plans, dispatch the first small, independently verifiable slice (not the entire plan at once) before local edits";
    assert!(full_ctx.contains(slice_hint), "{full_ctx}");
    assert!(micro_ctx.contains(slice_hint), "{micro_ctx}");
    assert!(full_ctx.contains("Planning alone authorizes no edits"), "{full_ctx}");
    assert!(micro_ctx.contains("Planning alone authorizes no edits"), "{micro_ctx}");
    assert!(full_ctx.contains("Never silently substitute"));
    assert!(micro_ctx.contains("report blockers"));
    assert!(micro_ctx.contains("pair explore"), "{micro_ctx}");
    assert!(!micro_ctx.contains("haiku"), "micro-anchor must not highlight lightweight model bias: {micro_ctx}");
    assert!(!full_ctx.contains("haiku"), "full prompt must not highlight lightweight model bias: {full_ctx}");
    assert!(micro_ctx.len() < 640, "idle reminder grew to {} bytes", micro_ctx.len());
    let cli_ctx = build_full_pair_context(&binding, false, None);
    assert!(full_ctx.contains("never paste full implementation code"), "{full_ctx}");
    assert!(full_ctx.contains("`--files` is optional"), "{full_ctx}");
    assert!(cli_ctx.contains("`--files` is optional"), "{cli_ctx}");
    assert!(!cli_ctx.contains("--verify"), "{cli_ctx}");
    assert!(micro_ctx.contains("never full implementation code"), "{micro_ctx}");
    assert!(micro_ctx.contains("File hints are optional"), "{micro_ctx}");
    // Review-mode hints appear only when a reviewer is bound.
    assert!(!full_ctx.contains("--review skip") && !full_ctx.contains("--review force"));
    assert!(!micro_ctx.contains("--review skip") && !micro_ctx.contains("--review force"));
}

#[test]
fn trust_by_default_applies_to_fresh_and_mature_bindings_without_cheap_edit_loophole() {
    let fresh: PairBinding = serde_json::from_value(json!({
        "mainAddr": "t1",
        "cwd": "/tmp",
        "spec": { "agent": "claude", "model": "haiku" },
        "boundMs": 0,
        "updatedMs": 0
    }))
    .unwrap();
    let full = build_full_pair_context(&fresh, false, None);
    assert!(!full.contains("Do simple edits directly when cheaper"), "{full}");
    assert!(full.contains("0 dispatches so far"), "{full}");
    assert!(full.contains("Trust the user-configured worker"), "{full}");
    assert!(full.contains("cross-repo"), "{full}");
    assert!(full.contains("h2 pair explore"), "{full}");
    assert!(full.contains("--from-dirty") && !full.contains("from_dirty=true"), "{full}");
    assert!(build_micro_pair_anchor(&fresh, false, None, 0).len() < 640);

    let mut mature = fresh;
    mature.total_dispatches = 3;
    let full = build_full_pair_context(&mature, false, None);
    assert!(!full.contains("Do simple edits directly when cheaper"), "{full}");
    assert!(!full.contains("0 dispatches so far"), "{full}");
    assert!(full.contains("Trust the user-configured worker"), "{full}");
    assert!(full.contains("h2 pair bypass"), "{full}");

    let idle_micro = build_micro_pair_anchor(&mature, false, None, 5);
    assert!(idle_micro.contains("idleTurns=\"5\""), "{idle_micro}");
    assert!(idle_micro.contains("Trust bound worker"), "{idle_micro}");
    assert!(idle_micro.contains("pair explore"), "{idle_micro}");
}

#[test]
fn repeated_failure_leaves_main_a_choice_but_review_handoff_blocks_rework() {
    let mut b: PairBinding = serde_json::from_value(json!({
        "mainAddr":"t1", "cwd":"/tmp", "boundMs":0,"updatedMs":0,
        "spec":{"agent":"claude"}, "consecutiveFailures":2
    }))
    .unwrap();
    let reminder = build_micro_pair_anchor(&b, false, None, 0);
    assert!(reminder.contains("decide whether to retry or take over"), "{reminder}");
    b.review_handoff_turn = Some(0);
    let handoff = build_micro_pair_anchor(&b, true, None, 0);
    assert!(handoff.contains("Stop delegating") && !handoff.contains("retry"), "{handoff}");
}

#[test]
fn reviewer_bound_contexts_mention_review_modes() {
    let binding: PairBinding = serde_json::from_value(json!({
        "mainAddr": "t1",
        "cwd": "/tmp",
        "spec": { "agent": "claude", "reviewer": { "agent": "rev", "maxRounds": 2 } },
        "boundMs": 0,
        "updatedMs": 0
    }))
    .unwrap();
    let full_ctx = build_full_pair_context(&binding, true, None);
    let micro_ctx = build_micro_pair_anchor(&binding, true, None, 0);
    assert!(full_ctx.contains("--review skip") && full_ctx.contains("--review force"), "{full_ctx}");
    assert!(full_ctx.contains("5. INDEPENDENT REVIEWER") && full_ctx.contains("6. WORKER CONTEXT"), "{full_ctx}");
    assert!(micro_ctx.contains("--review skip") && micro_ctx.contains("--review force"), "{micro_ctx}");
}

#[test]
fn dispatch_prompt_distinguishes_explicit_inferred_and_strict_focus_files() {
    let mut params = PairDispatchParams {
        task: "Add rate limiting".into(),
        acceptance: Some("Reject excess requests".into()),
        verify_cmd: Some("cargo test rate_limit".into()),
        ..Default::default()
    };
    let render = |p: &PairDispatchParams, inferred: &[String]| {
        build_dispatch_prompt(
            "dp_1",
            "",
            p,
            None,
            InferredHints { files: inferred, acceptance: None },
            WorkspaceMode::Git,
            None,
        )
    };
    let plain = render(&params, &[]);
    assert!(plain.contains("Locate the relevant implementation, callers and tests"));
    assert!(plain.contains("Reject excess requests") && plain.contains("cargo test rate_limit"));
    assert!(!plain.contains("Suggested starting points") && !plain.contains("Edit only these paths"));

    let inferred = render(&params, &["src/inferred.rs".into()]);
    assert!(inferred.contains("Suggested starting points (inferred from task):\n- src/inferred.rs"));
    assert!(!inferred.contains("Edit only these paths"));

    params.files_hint.push("src/limit/*.rs".into());
    let hinted = render(&params, &[]);
    assert!(hinted.contains("Suggested starting points:\n- src/limit/*.rs"));
    assert!(!hinted.contains("Edit only these paths"));

    params.strict_files = true;
    let strict = render(&params, &[]);
    assert!(strict.contains("Edit only these paths") && strict.contains("- src/limit/*.rs"));
    assert!(!strict.contains("Suggested starting points"));
}

#[test]
fn worker_context_guidance_appears_when_usage_is_high() {
    let binding: PairBinding = serde_json::from_value(json!({
        "mainAddr": "t1", "cwd": "/tmp", "spec": {"agent": "claude"}, "boundMs": 0, "updatedMs": 0,
        "totalUsage": {"contextUsed": 70, "contextSize": 100}
    }))
    .unwrap();
    let full = build_full_pair_context(&binding, false, None);
    assert!(
        full.contains("5. WORKER CONTEXT")
            && !full.contains("6. WORKER CONTEXT")
            && full.contains("h2 pair compact")
            && full.contains("h2 pair clear")
            && full.contains("h2 pair reset"),
        "{full}"
    );
    let micro = build_micro_pair_anchor(&binding, true, None, 0);
    assert!(
        micro.contains("70% full") && micro.contains("h2 pair compact") && micro.contains("h2 pair clear"),
        "{micro}"
    );
    let quiet: PairBinding = serde_json::from_value(json!({
        "mainAddr": "t1", "cwd": "/tmp", "spec": {"agent": "claude"}, "boundMs": 0, "updatedMs": 0
    }))
    .unwrap();
    assert!(!build_micro_pair_anchor(&quiet, false, None, 0).contains("70% full"));
}

#[test]
fn delegation_prompts_require_small_bounded_slices_without_weakening_anti_bypass() {
    let fresh: PairBinding = serde_json::from_value(json!({
        "mainAddr": "t1",
        "cwd": "/tmp",
        "spec": { "agent": "claude" },
        "boundMs": 0,
        "updatedMs": 0
    }))
    .unwrap();
    let full = build_full_pair_context(&fresh, false, None);
    let micro = build_micro_pair_anchor(&fresh, false, None, 0);
    // Anti-bypass rules remain intact alongside slicing guidance.
    assert!(
        full.contains("never skip or substitute it because of its model tier, task complexity, or file count"),
        "{full}"
    );
    assert!(micro.contains("never bypass for model tier or size"), "{micro}");
    assert!(micro.contains("h2 pair dispatch --no-wait"), "{micro}");
    assert!(!micro.contains("h2_pair"), "{micro}");
    // Trust does not justify dumping a whole multi-module plan into one dispatch.
    assert!(full.contains("Trust does NOT mean dumping an entire multi-module feature into one dispatch"), "{full}");
    assert!(
        full.contains(
            "one focused, bounded slice (~1-6 files or one cohesive concern that compiles and passes targeted checks)"
        ),
        "{full}"
    );
    assert!(
        full.contains("explore seams first")
            && full.contains("split sequentially")
            && full.contains("types/schema -> core logic -> CLI/API/UI wiring -> integration tests/docs"),
        "{full}"
    );
    assert!(full.contains("out-of-scope boundaries"), "{full}");
    assert!(full.contains("Keep coupled changes together only as needed for the current slice"), "{full}");
    assert!(
        micro.contains(
            "Delegate 1 small, bounded, verifiable slice (split multi-module plans; state out-of-scope boundaries)"
        ),
        "{micro}"
    );
    assert!(micro.contains("for seams/boundaries"), "{micro}");
}

#[test]
fn dispatch_prompt_renders_slice_context_and_out_of_scope() {
    let params = PairDispatchParams {
        task: "Add PairSliceSpec".into(),
        out_of_scope: Some("Do not edit sizing.rs or insights.rs".into()),
        slice: Some(PairSliceSpec {
            index: 1,
            total: Some(3),
            label: Some("types".into()),
            plan_summary: Some("add slice metadata end to end".into()),
        }),
        ..Default::default()
    };
    let prompt = build_dispatch_prompt("dp_1", "", &params, None, InferredHints::default(), WorkspaceMode::Git, None);
    assert!(prompt.contains("[Slice Plan Context]"), "{prompt}");
    assert!(prompt.contains("Slice 1/3 (types) — Overall plan: add slice metadata end to end"), "{prompt}");
    assert!(
        prompt.contains("Implement ONLY this slice. Leave subsequent slices for follow-up dispatches."),
        "{prompt}"
    );
    assert!(
        prompt.contains("Out of scope (DO NOT touch in this slice):\nDo not edit sizing.rs or insights.rs"),
        "{prompt}"
    );

    // Optional slice parts are omitted cleanly.
    let minimal = PairDispatchParams {
        task: "t".into(),
        slice: Some(PairSliceSpec { index: 2, ..Default::default() }),
        ..Default::default()
    };
    let prompt = build_dispatch_prompt("dp_2", "", &minimal, None, InferredHints::default(), WorkspaceMode::Git, None);
    assert!(prompt.contains("Slice 2\nImplement ONLY this slice."), "{prompt}");
    assert!(!prompt.contains("Overall plan:"), "{prompt}");
    assert!(!prompt.contains("Out of scope"), "{prompt}");

    // Out-of-scope text is capped at MAX_SPEC_FIELD_BYTES.
    let huge = PairDispatchParams {
        task: "t".into(),
        out_of_scope: Some("z".repeat(MAX_SPEC_FIELD_BYTES + 512)),
        ..Default::default()
    };
    let prompt = build_dispatch_prompt("dp_3", "", &huge, None, InferredHints::default(), WorkspaceMode::Git, None);
    assert!(prompt.contains("…(truncated)"), "{prompt}");
    assert!(prompt.len() < MAX_SPEC_FIELD_BYTES + 4096, "{}", prompt.len());
}

#[test]
fn rpc_receipt_dispatch_prompt_forbids_prose_trailer_and_uses_pair_receipt_only() {
    let params = PairDispatchParams { task: "fix drift".into(), ..Default::default() };
    let prompt = build_dispatch_prompt_rpc_receipt(
        "dp_1",
        "",
        &params,
        None,
        InferredHints::default(),
        WorkspaceMode::Git,
        Some("herdr2/task/dp_1"),
    );
    assert!(!prompt.contains("<pair-result>"), "RPC receipt prompt must not embed a prose trailer: {prompt}");
    assert!(prompt.contains("ONLY") && prompt.contains("`\"$H2_BIN\" --json pair receipt`"), "{prompt}");
    assert!(prompt.contains("Never print a standalone tagged or JSON receipt trailer"), "{prompt}");
    let identity =
        json!({"version":1,"dispatchId":"dp_1","taskId":"task-1","bindingEpoch":1,"taskRev":0,"complete":true});
    let protocol = cli_worker_protocol_section(&identity, true, false);
    assert!(protocol.contains("Use identity {"), "{protocol}");
    assert!(protocol.contains("ONLY") && protocol.contains("--json pair receipt"), "{protocol}");
    assert!(protocol.contains("Never print a standalone tagged or JSON receipt trailer"), "{protocol}");
}

#[test]
fn verify_cmd_renders_as_prompt_guidance_for_natural_language_expectations() {
    let guidance = "动态检查受影响模块的边界条件并运行必要单测；\n确认 CLI 帮助与文档已同步";
    let params = PairDispatchParams {
        task: "Refactor pair dispatch".into(),
        verify_cmd: Some(guidance.into()),
        ..Default::default()
    };
    let prompt = build_dispatch_prompt("dp_1", "", &params, None, InferredHints::default(), WorkspaceMode::Git, None);
    assert!(prompt.contains("Verification guidance (prompt expectation"), "{prompt}");
    assert!(prompt.contains(guidance), "{prompt}");
    assert!(prompt.contains("adapt verification dynamically to your changes"), "{prompt}");
    assert!(prompt.contains("Core never executes this as a fixed command"), "{prompt}");
    assert!(prompt.contains("Core will not rerun checks"), "{prompt}");
    assert!(prompt.contains("workerCheck"), "{prompt}");
    assert!(!prompt.contains("Requested worker check"), "{prompt}");
    assert!(!prompt.contains("Independent verification"), "{prompt}");

    let provider_guidance = "按实际改动自主制定多仓模块验证方案并在 workerCheck 汇报；由主 Agent 最终验收兜底";
    let provider = build_dispatch_prompt(
        "dp_2",
        "",
        &PairDispatchParams {
            task: "provider task".into(),
            verify_cmd: Some(provider_guidance.into()),
            ..Default::default()
        },
        None,
        InferredHints::default(),
        WorkspaceMode::Provider,
        None,
    );
    assert!(provider.contains("Verification guidance (prompt expectation"), "{provider}");
    assert!(provider.contains(provider_guidance), "{provider}");
}
