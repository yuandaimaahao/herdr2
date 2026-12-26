use super::*;
use crate::pty_adapters::{ensure_agy_plugin_at, handle_checkpoint_hook};

fn setup_bound_terminal(
    agent: &str,
    total_dispatches: u64,
) -> (std::path::PathBuf, Arc<Core>, u32, String, std::path::PathBuf) {
    let root = crate::test_tmp().join(format!("h2-pair-guard-{}", crate::platform::random_hex()));
    let repo = root.join("bound-repo");
    let sibling = root.join("sibling-repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&sibling).unwrap();
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.join("state"),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let id = {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(
                crate::terminals::NewTerminal {
                    argv: vec![agent.into()],
                    cwd: repo.to_string_lossy().into_owned(),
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
    rt.block_on(core.pair.bind(
        &core,
        PairBindParams { main: Some(addr.clone()), agent: Some("claude".into()), lazy: true, ..Default::default() },
    ))
    .unwrap();
    if total_dispatches > 0 {
        core.pair.update_binding_state(&core, &addr, |b| {
            b.total_dispatches = total_dispatches;
            b.full_spec_injected_epoch = b.binding_epoch;
        });
    }
    (root, core, id, addr, sibling)
}

#[test]
fn targets_bound_repo_distinguishes_bound_from_sibling_and_worktree() {
    let repo = "/work/aosp-harness";
    let wt = "/state/worktrees/aosp-1";
    assert!(targets_bound_repo(repo, Some(wt), Some(repo), &["src/main.rs".into()]));
    assert!(targets_bound_repo(repo, Some(wt), Some("/tmp"), &["/work/aosp-harness/lib.rs".into()]));
    assert!(!targets_bound_repo(repo, Some(wt), Some(repo), &["/work/herdr2/src/lib.rs".into()]));
    assert!(!targets_bound_repo(repo, Some(wt), Some(repo), &["../herdr2/src/lib.rs".into()]));
    assert!(!targets_bound_repo(repo, Some(wt), Some(repo), &["/state/worktrees/aosp-1/src/main.rs".into()]));
    assert!(!targets_bound_repo(repo, None, Some("/work/herdr2"), &[]));
    assert!(targets_bound_repo(repo, None, None, &[]));
}

#[test]
fn confirm_once_enforces_across_mature_lifecycle_and_allows_cross_repo() {
    let (root, core, id, addr, sibling) = setup_bound_terminal("claude", 3);
    let repo_file = root.join("bound-repo/src/lib.rs").to_string_lossy().into_owned();
    let sibling_file = sibling.join("src/other.rs").to_string_lossy().into_owned();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

    // First consume initial turn so mid-turn notice is cleared.
    let _ = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("pre"),
        None,
        &json!({ "session_id": "s1", "prompt": "implement feature" }),
    ));

    // Cross-repo edit is allowed without triggering any strike or block.
    let sibling_out = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("guard"),
        None,
        &json!({ "tool_name": "Edit", "tool_input": { "file_path": sibling_file } }),
    ));
    assert_eq!(sibling_out, json!({}), "sibling repo edit must pass unhindered: {sibling_out}");

    // First bound-repo edit on a MATURE binding (total_dispatches == 3) is denied once.
    let first_edit = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("guard"),
        None,
        &json!({ "tool_name": "Edit", "tool_input": { "file_path": repo_file } }),
    ));
    assert_eq!(first_edit["injectSteps"][0]["hookSpecificOutput"]["permissionDecision"], "deny", "{first_edit}");
    assert!(
        first_edit["injectSteps"][0]["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .is_some_and(|s| s.contains("h2 pair dispatch") && s.contains("h2 pair bypass")),
        "{first_edit}"
    );

    // Retrying in the same turn is allowed under default `confirm_once`.
    let second_edit = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("guard"),
        None,
        &json!({ "tool_name": "Edit", "tool_input": { "file_path": repo_file } }),
    ));
    assert_eq!(second_edit, json!({}), "second edit in same turn should pass under confirm_once: {second_edit}");

    // Next real user turn re-arms first-strike guard.
    let _ = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("pre"),
        None,
        &json!({ "session_id": "s1", "prompt": "next task" }),
    ));
    let next_turn_edit = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("guard"),
        None,
        &json!({ "tool_name": "Write", "tool_input": { "file_path": repo_file } }),
    ));
    assert_eq!(next_turn_edit["injectSteps"][0]["hookSpecificOutput"]["permissionDecision"], "deny");

    // Conversion tracking: dispatching/exploring in the same turn after a block increments guard_conversions.
    core.pair.note_turn_pair_activity(&core, &addr);
    let (_, stats) = core.pair.guard_awareness_snapshot(&addr);
    let stats = stats.expect("guard stats expected");
    assert_eq!(stats.guard_blocks, 2);
    assert_eq!(stats.guard_conversions, 1);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn strict_guard_blocks_until_explicit_turn_bypass_and_resets_next_turn() {
    let (root, core, id, addr, _) = setup_bound_terminal("claude", 2);
    core.pair
        .config_set(&core, PairConfigSetParams { guard_mode: Some(PairGuardMode::Strict), ..Default::default() })
        .unwrap();
    let repo_file = root.join("bound-repo/app.rs").to_string_lossy().into_owned();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let _ = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("pre"),
        None,
        &json!({ "session_id": "s1", "prompt": "work" }),
    ));

    // Both 1st and 2nd edit are denied under strict mode.
    for attempt in 1..=2 {
        let out = rt.block_on(handle_checkpoint_hook(
            &core,
            id,
            "claude",
            Some("guard"),
            None,
            &json!({ "tool_name": "Edit", "tool_input": { "file_path": repo_file } }),
        ));
        assert_eq!(
            out["injectSteps"][0]["hookSpecificOutput"]["permissionDecision"], "deny",
            "attempt {attempt}: {out}"
        );
    }

    // Explicit turn bypass unlocks this turn.
    let res = core
        .pair
        .bypass(
            &core,
            PairBypassParams {
                main: Some(addr.clone()),
                caller: Some(addr),
                reason: Some("user asked for direct edit".into()),
                on: None,
            },
        )
        .unwrap();
    assert!(res.bypassed);
    assert_eq!(res.expires, "next_turn");

    let after_bypass = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("guard"),
        None,
        &json!({ "tool_name": "Edit", "tool_input": { "file_path": repo_file } }),
    ));
    assert_eq!(after_bypass, json!({}), "bypass must allow edits for this turn: {after_bypass}");

    // Next user turn expires the bypass.
    let _ = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("pre"),
        None,
        &json!({ "session_id": "s1", "prompt": "another task" }),
    ));
    let next_turn = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("guard"),
        None,
        &json!({ "tool_name": "Edit", "tool_input": { "file_path": repo_file } }),
    ));
    assert_eq!(next_turn["injectSteps"][0]["hookSpecificOutput"]["permissionDecision"], "deny");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn agy_pre_tool_use_blocks_bound_writes_and_queues_explore_nudge_after_four_reads() {
    let (root, core, id, _addr, sibling) = setup_bound_terminal("agy", 1);
    let plugin_dir = ensure_agy_plugin_at(&root, "/usr/bin/h2").unwrap();
    let hooks_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(plugin_dir.join("hooks.json")).unwrap()).unwrap();
    assert!(
        hooks_json["herdr2-checkpoints"]["PreToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .is_some_and(|c| c.contains("--source agy --event PreToolUse")),
        "agy plugin must register PreToolUse: {hooks_json}"
    );

    let repo_file = root.join("bound-repo/src/main.rs").to_string_lossy().into_owned();
    let sibling_file = sibling.join("src/other.rs").to_string_lossy().into_owned();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

    // Start turn 1 via PreInvocation(invocationNum=0, initialNumSteps=10).
    let inv0 = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "c1", "invocationNum": 0, "initialNumSteps": 10, "lastUserInput": "start" }),
    ));
    assert!(inv0["injectSteps"][0]["systemMessage"]["systemMessage"].as_str().is_some(), "{inv0}");

    // Sibling read does not count; 4 bound-repo reads arm a one-shot explore nudge.
    for _ in 0..3 {
        let out = rt.block_on(handle_checkpoint_hook(
            &core,
            id,
            "agy",
            None,
            Some("PreToolUse"),
            &json!({ "toolCall": { "name": "read_file", "args": { "Path": sibling_file } } }),
        ));
        assert_eq!(out, json!({}));
    }
    for _ in 0..4 {
        let out = rt.block_on(handle_checkpoint_hook(
            &core,
            id,
            "agy",
            None,
            Some("PreToolUse"),
            &json!({ "toolCall": { "name": "read_file", "args": { "Path": repo_file } } }),
        ));
        assert_eq!(out, json!({}), "read_file must never be denied: {out}");
    }

    // Next mid-turn PreInvocation(invocationNum=5) delivers the one-shot explore reminder.
    let inv5 = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "c1", "invocationNum": 5, "initialNumSteps": 15, "lastUserInput": "start" }),
    ));
    let explore_msg = inv5["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("explore reminder expected on mid-turn PreInvocation after 4 repo reads");
    assert!(explore_msg.contains("explore-reminder") && explore_msg.contains("h2 pair explore"), "{explore_msg}");

    // Following mid-turn PreInvocation is silent again.
    let inv6 = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "c1", "invocationNum": 6, "initialNumSteps": 16, "lastUserInput": "start" }),
    ));
    assert_eq!(inv6, json!({}), "explore reminder must fire at most once per turn: {inv6}");

    // Bound-repo edit_file is denied with agy's strict protojson shape; sibling edit_file is allowed.
    let allow_sibling = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreToolUse"),
        &json!({ "toolCall": { "name": "edit_file", "args": { "Path": sibling_file } } }),
    ));
    assert_eq!(allow_sibling, json!({}));

    let deny_bound = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreToolUse"),
        &json!({ "toolCall": { "name": "edit_file", "args": { "Path": repo_file } } }),
    ));
    assert_eq!(deny_bound["decision"], "deny", "{deny_bound}");
    assert!(deny_bound["reason"].as_str().is_some_and(|s| s.contains("h2 pair dispatch")), "{deny_bound}");

    // Implicit compaction detection: initialNumSteps drops sharply (10 -> 2) => full protocol re-injected!
    let compacted = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "c1", "invocationNum": 0, "initialNumSteps": 2, "lastUserInput": "continue" }),
    ));
    let refreshed = compacted["injectSteps"][0]["systemMessage"]["systemMessage"].as_str().unwrap_or("");
    assert!(
        refreshed.contains("<h2-pair event=\"bound\""),
        "sharp initialNumSteps drop must trigger full protocol refresh: {refreshed}"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn periodic_full_refresh_and_post_turn_drift_warning_work_across_long_conversations() {
    let (root, core, id, addr, _) = setup_bound_terminal("claude", 2);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

    // Initial turn delivers the onboarding full protocol for this session.
    let initial = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("pre"),
        None,
        &json!({ "session_id": "s1", "prompt": "initial onboarding turn" }),
    ));
    let initial_ctx = initial["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(initial_ctx.contains("<h2-pair event=\"bound\""), "initial turn delivers full spec: {initial_ctx}");

    // Turns 1..7 get compact micro-anchor with growing idleTurns; turn 8 gets a periodic full refresh.
    for turn in 1..PERIODIC_FULL_REFRESH_TURNS {
        let out = rt.block_on(handle_checkpoint_hook(
            &core,
            id,
            "claude",
            Some("pre"),
            None,
            &json!({ "session_id": "s1", "prompt": format!("chat turn {turn}") }),
        ));
        let ctx = out["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
        assert!(!ctx.contains("<h2-pair event=\"bound\""), "turn {turn} should stay compact: {ctx}");
        if turn >= 2 {
            assert!(ctx.contains(&format!("idleTurns=\"{turn}\"")), "turn {turn} missing idleTurns: {ctx}");
        }
    }
    let refresh_turn = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("pre"),
        None,
        &json!({ "session_id": "s1", "prompt": "chat turn 8" }),
    ));
    let refresh_ctx = refresh_turn["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(
        refresh_ctx.contains("<h2-pair event=\"bound\""),
        "turn {} must periodically re-inject full protocol: {refresh_ctx}",
        PERIODIC_FULL_REFRESH_TURNS
    );

    // Post-turn local-edit drift surfaces in PairAwareness AND injects a drift-warning on the next turn.
    core.pair.observe_main_turn_files(&core, &addr, 4);
    let (drift_files, stats) = core.pair.guard_awareness_snapshot(&addr);
    assert_eq!(drift_files, Some(4));
    assert_eq!(stats.unwrap().local_edit_drift_turns, 1);

    let after_drift = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("pre"),
        None,
        &json!({ "session_id": "s1", "prompt": "next turn after drift" }),
    ));
    let drift_ctx = after_drift["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(
        drift_ctx.contains("<h2-pair event=\"drift-warning\"") && drift_ctx.contains("4 file(s)"),
        "expected drift-warning on next turn: {drift_ctx}"
    );

    // Clean turn with 0 local edits clears the UI drift badge.
    core.pair.observe_main_turn_files(&core, &addr, 0);
    let (cleared, _) = core.pair.guard_awareness_snapshot(&addr);
    assert_eq!(cleared, None);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn codex_post_tool_use_nudges_on_direct_bound_repo_edits_and_repeated_reads() {
    let (root, core, id, _addr, sibling) = setup_bound_terminal("codex", 1);
    let repo_file = root.join("bound-repo/src/lib.rs").to_string_lossy().into_owned();
    let sibling_file = sibling.join("src/other.rs").to_string_lossy().into_owned();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

    // Pin session first via UserPromptSubmit.
    let _ = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "codex",
        Some("pre"),
        None,
        &json!({ "hook_event_name": "UserPromptSubmit", "session_id": "cx-1", "prompt": "fix bug" }),
    ));

    // Sibling edit is ignored.
    let sibling_out = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "codex",
        Some("posttool"),
        None,
        &json!({
            "hook_event_name": "PostToolUse",
            "session_id": "cx-1",
            "tool_name": "apply_patch",
            "tool_input": { "file_path": sibling_file }
        }),
    ));
    assert_eq!(sibling_out, json!({}));

    // Bound-repo apply_patch injects a one-shot delegation reminder.
    let edit_out = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "codex",
        Some("posttool"),
        None,
        &json!({
            "hook_event_name": "PostToolUse",
            "session_id": "cx-1",
            "tool_name": "apply_patch",
            "tool_input": { "file_path": repo_file }
        }),
    ));
    let ctx = edit_out["injectSteps"][0]["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("");
    assert!(ctx.contains("delegation-reminder") && ctx.contains("--from-dirty"), "{edit_out}");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn explore_nudge_asks_for_slice_boundaries_before_bounded_dispatch() {
    let binding: PairBinding = serde_json::from_value(json!({
        "mainAddr": "t1",
        "cwd": "/tmp",
        "spec": { "agent": "claude" },
        "boundMs": 0,
        "updatedMs": 0
    }))
    .unwrap();
    let msg = build_explore_nudge_message(&binding, 4);
    assert!(msg.contains("explore-reminder") && msg.contains("h2 pair explore"), "{msg}");
    assert!(msg.contains("map module seams and slice boundaries"), "{msg}");
    assert!(msg.contains("one focused, bounded implementation slice"), "{msg}");
    assert!(msg.contains("out-of-scope boundaries") && msg.contains("unsliced plan"), "{msg}");
}

#[test]
fn agy_mid_turn_pre_invocation_keeps_pair_activity_and_turn_bypass() {
    // Part 1: mid-turn PreInvocation with a forced context refresh must not wipe turn activity.
    let (root, core, id, addr, _) = setup_bound_terminal("agy", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let start = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "c1", "invocationNum": 0, "lastUserInput": "start" }),
    ));
    assert!(start["injectSteps"][0]["systemMessage"]["systemMessage"].as_str().is_some(), "{start}");
    core.pair.note_turn_pair_activity(&core, &addr);
    // A mid-turn rebind/refresh makes `needs_full` true while AGY may omit invocationNum.
    core.pair.update_binding_state(&core, &addr, |b| b.binding_epoch = b.binding_epoch.saturating_add(1));
    let mid = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "c1", "lastUserInput": "start" }),
    ));
    assert!(mid["injectSteps"][0]["systemMessage"]["systemMessage"].as_str().is_some(), "{mid}");
    core.pair.observe_main_turn_files(&core, &addr, 3);
    let (drift, stats) = core.pair.guard_awareness_snapshot(&addr);
    assert_eq!(drift, None, "mid-turn PreInvocation must preserve pair activity: {stats:?}");
    assert!(stats.is_none_or(|s| s.local_edit_drift_turns == 0));
    // Turn-end capture reset turns: a subsequent direct-edit turn raises drift again.
    core.pair.observe_main_turn_files(&core, &addr, 2);
    assert_eq!(core.pair.guard_awareness_snapshot(&addr).0, Some(2));
    let _ = std::fs::remove_dir_all(root);

    // Part 2: an explicit turn bypass also survives mid-turn PreInvocation steps.
    let (root, core, id, addr, _) = setup_bound_terminal("agy", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let _ = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "c2", "invocationNum": 0, "lastUserInput": "edit this turn" }),
    ));
    let bypass = core
        .pair
        .bypass(
            &core,
            PairBypassParams {
                main: Some(addr.clone()),
                caller: Some(addr.clone()),
                reason: Some("user waived delegation".into()),
                on: None,
            },
        )
        .unwrap();
    assert!(bypass.bypassed);
    core.pair.update_binding_state(&core, &addr, |b| b.binding_epoch = b.binding_epoch.saturating_add(1));
    let mid = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "c2", "lastUserInput": "edit this turn" }),
    ));
    assert!(mid["injectSteps"][0]["systemMessage"]["systemMessage"].as_str().is_some(), "{mid}");
    let repo_file = root.join("bound-repo/src/lib.rs").to_string_lossy().into_owned();
    let edit = |core: &Arc<Core>| {
        rt.block_on(handle_checkpoint_hook(
            core,
            id,
            "agy",
            None,
            Some("PreToolUse"),
            &json!({ "toolCall": { "name": "edit_file", "args": { "Path": repo_file } } }),
        ))
    };
    let allowed = edit(&core);
    assert_eq!(allowed, json!({}), "turn bypass must survive mid-turn PreInvocation: {allowed}");
    // A real new user turn expires the bypass.
    let _ = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "agy",
        None,
        Some("PreInvocation"),
        &json!({ "conversationId": "c2", "invocationNum": 0, "lastUserInput": "next user prompt" }),
    ));
    let denied = edit(&core);
    assert_eq!(denied["decision"], "deny", "new user turn must reset bypass: {denied}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pair_integration_exemption_prevents_drift_and_resets_per_checkpoint() {
    let (root, core, _id, addr, _) = setup_bound_terminal("claude", 2);
    // Production merge/merged/finish/rollback all mark this exemption before returning.
    core.pair.note_pair_integration(&core, &addr);
    core.pair.observe_main_turn_files(&core, &addr, 5);
    let (drift, stats) = core.pair.guard_awareness_snapshot(&addr);
    assert_eq!(drift, None, "Pair integration files must not raise a drift badge: {stats:?}");
    assert!(stats.is_none_or(|s| s.local_edit_drift_turns == 0));
    // The exemption is consumed by the checkpoint capture; a later direct-edit turn still warns.
    core.pair.observe_main_turn_files(&core, &addr, 2);
    let (drift, stats) = core.pair.guard_awareness_snapshot(&addr);
    assert_eq!(drift, Some(2), "un-exempted direct edits must still raise drift: {stats:?}");
    assert_eq!(stats.expect("stats").local_edit_drift_turns, 1);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_sizing_gate_fast_paths_single_file_micro_edits_and_blocks_second_file_or_large_edits() {
    let (root, core, id, addr, _) = setup_bound_terminal("claude", 2);
    let file_a = root.join("bound-repo/src/a.rs").to_string_lossy().into_owned();
    let file_b = root.join("bound-repo/src/b.rs").to_string_lossy().into_owned();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

    let _ = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("pre"),
        None,
        &json!({ "session_id": "s-micro", "prompt": "fix one-line constant" }),
    ));

    // 1. Single-file 2-line micro-edit passes ConfirmOnce directly without blocking or drift warning.
    let micro = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("guard"),
        None,
        &json!({
            "tool_name": "Edit",
            "tool_input": {
                "file_path": file_a,
                "old_string": "const TIMEOUT: u64 = 10;\n",
                "new_string": "const TIMEOUT: u64 = 30;\n",
            }
        }),
    ));
    assert_eq!(micro, json!({}), "bounded single-file micro-edit should pass: {micro}");
    core.pair.observe_main_turn_files(&core, &addr, 1);
    let (drift, stats) = core.pair.guard_awareness_snapshot(&addr);
    assert_eq!(drift, None, "authorized 1-file micro-edit must not raise drift badge");
    assert_eq!(stats.expect("stats").micro_edit_passes, 1);

    // 2. Touching a SECOND file in the next turn escalates immediately to the delegation guard.
    let _ = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("pre"),
        None,
        &json!({ "session_id": "s-micro", "prompt": "edit two files" }),
    ));
    let first_ok = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("guard"),
        None,
        &json!({
            "tool_name": "Edit",
            "tool_input": {
                "file_path": file_a,
                "old_string": "let a = 1;",
                "new_string": "let a = 2;",
            }
        }),
    ));
    assert_eq!(first_ok, json!({}));
    let second_file_denied = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("guard"),
        None,
        &json!({
            "tool_name": "Edit",
            "tool_input": {
                "file_path": file_b,
                "old_string": "let b = 1;",
                "new_string": "let b = 2;",
            }
        }),
    ));
    assert_eq!(
        second_file_denied["injectSteps"][0]["hookSpecificOutput"]["permissionDecision"], "deny",
        "touching a 2nd file in the same turn must escalate to Pair dispatch: {second_file_denied}"
    );

    // 3. Strict mode disables micro-edit fast-path altogether.
    core.pair
        .config_set(&core, PairConfigSetParams { guard_mode: Some(PairGuardMode::Strict), ..Default::default() })
        .unwrap();
    let _ = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("pre"),
        None,
        &json!({ "session_id": "s-micro", "prompt": "strict turn" }),
    ));
    let strict_denied = rt.block_on(handle_checkpoint_hook(
        &core,
        id,
        "claude",
        Some("guard"),
        None,
        &json!({
            "tool_name": "Edit",
            "tool_input": {
                "file_path": file_a,
                "old_string": "let a = 2;",
                "new_string": "let a = 3;",
            }
        }),
    ));
    assert_eq!(strict_denied["injectSteps"][0]["hookSpecificOutput"]["permissionDecision"], "deny");

    let _ = std::fs::remove_dir_all(root);
}
