use super::*;

#[test]
fn select_run_isolates_sessions_matches_cwd_and_refuses_ambiguous_writes() {
    let runs = vec![
        json!({
            "id": "run_a",
            "status": "active",
            "cwd": "/tmp/repo-a",
            "coordinator": { "hostSession": "t1" }
        }),
        json!({
            "id": "run_b",
            "status": "active",
            "cwd": "/tmp/repo-b",
            "coordinator": { "hostSession": "t2" }
        }),
    ];

    // 1. Session-scoped `drove use` takes precedence over global active list.
    assert_eq!(
        select_run_from_list(&runs, Some("t1"), Some("/tmp/repo-b"), Some("run_a"), None, ResolveMode::Write)
            .unwrap(),
        "run_a"
    );

    // 2. Host session ownership matches its own Run even when another terminal starts a newer Run.
    assert_eq!(
        select_run_from_list(&runs, Some("t2"), Some("/tmp/other"), None, None, ResolveMode::Write).unwrap(),
        "run_b"
    );

    // 3. CWD matching resolves unambiguously for an unbound terminal inside `/tmp/repo-b`.
    assert_eq!(
        select_run_from_list(&runs, Some("t3"), Some("/tmp/repo-b"), None, None, ResolveMode::Write).unwrap(),
        "run_b"
    );

    // 4. Unrelated session + unrelated cwd MUST refuse write operations when multiple runs are active.
    let err = select_run_from_list(&runs, Some("t9"), Some("/tmp/other"), None, None, ResolveMode::Write)
        .expect_err("ambiguous multi-run write must be refused");
    assert_eq!(err.kind, "ambiguous_run");
    assert!(err.message.contains("run_a") && err.message.contains("run_b"));

    // 5. Read mode falls back cleanly without failing.
    assert_eq!(
        select_run_from_list(&runs, Some("t9"), Some("/tmp/other"), None, Some("run_b"), ResolveMode::Read)
            .unwrap(),
        "run_b"
    );
}

#[test]
fn cli_accepts_both_run_flag_and_positional_run_id_across_commands() {
    for args in [
        vec!["drove", "complete", "--run", "run_1", "--summary", "ok"],
        vec!["drove", "complete", "run_1", "--summary", "ok"],
        vec!["drove", "pause", "--run", "run_1"],
        vec!["drove", "pause", "run_1"],
        vec!["drove", "resume", "--run", "run_1"],
        vec!["drove", "resume", "run_1"],
        vec!["drove", "show", "--run", "run_1", "--full"],
        vec!["drove", "show", "run_1"],
        vec!["drove", "wait", "--run", "run_1", "--on-task-done", "--full"],
        vec!["drove", "wait", "run_1", "--on-change"],
        vec!["drove", "inbox", "--run", "run_1"],
        vec!["drove", "inbox", "run_1"],
        vec!["drove", "inspect", "task1", "--tail", "80"],
        vec!["drove", "retry", "final-review", "--user-override", "--override-reason", "user approved"],
        vec!["drove", "settings", "--section", "roles", "--compact"],
        vec!["drove", "worker", "patch-export", "--from-file", "/tmp/a.patch", "--append"],
    ] {
        let parsed =
            StandaloneCli::try_parse_from(args.clone()).unwrap_or_else(|e| panic!("failed to parse {args:?}: {e}"));
        assert!(parsed.cmd.is_some());
    }
}

#[test]
fn settings_section_and_compact_strip_large_model_lists() {
    let sample = json!({
        "machine": "local",
        "webPort": 7799,
        "config": {
            "maxConcurrencyDefault": 4,
            "note": "prefer codex",
            "roles": {
                "coder": {
                    "access": "writable",
                    "primary": { "agent": "codex", "model": "gpt-5.4", "effort": "high" },
                    "fallbacks": [{ "agent": "agy" }]
                }
            },
            "ai": { "enabled": true },
            "magpie": { "enabled": false }
        },
        "aiStatus": { "configured": true, "model": "gpt-4o-mini" },
        "probed": {
            "probedAt": "2026-11-24T00:00:00Z",
            "fullProbe": true,
            "agents": [
                { "id": "codex", "installed": true, "defaultModel": "gpt-5.4", "models": ["a", "b", "c"], "efforts": ["high"] },
                { "id": "gemini", "installed": false, "models": [], "efforts": [] }
            ]
        }
    });

    let (roles, _) = format_settings_output(sample.clone(), Some("roles"), false).unwrap();
    assert!(roles.get("roles").is_some());
    assert!(roles.get("probed").is_none());

    let (compact, _) = format_settings_output(sample, None, true).unwrap();
    assert_eq!(compact["installedAgents"].as_array().unwrap().len(), 1);
    assert_eq!(compact["installedAgents"][0]["modelCount"], 3);
    assert!(compact["installedAgents"][0].get("models").is_none());
}

#[test]
fn compact_show_strips_spec_and_surfaces_review_verdicts() {
    let raw = json!({
        "run": { "id": "run_1", "status": "active" },
        "tasks": [
            {
                "id": "tsk_rev",
                "key": "review",
                "status": "succeeded",
                "spec": { "change": "very long spec text" },
                "result": { "data": { "review_status": "changes_requested" } }
            }
        ],
        "messages": []
    });
    let compact = compact_show_snapshot(raw);
    assert!(compact["tasks"][0].get("spec").is_none());
    assert_eq!(compact["needsAttention"], true);
    assert_eq!(compact["reviewVerdicts"][0]["taskKey"], "review");
    assert_eq!(compact["reviewVerdicts"][0]["verdict"], "changes_requested");
}

#[test]
fn compact_show_and_wait_human_surface_review_circuits() {
    let raw = json!({
        "run": { "id": "run_1", "status": "active" },
        "tasks": [
            {
                "id": "tsk_rev",
                "key": "final-review",
                "status": "succeeded",
                "spec": { "change": "long spec" },
                "reviewCircuit": {
                    "stage": "awaiting_user_decision",
                    "reviewRounds": 3,
                    "maxNormalRounds": 2,
                    "handoffToCoordinator": true,
                    "postHandoffReviewUsed": true,
                    "awaitingUserDecision": true
                }
            }
        ],
        "messages": []
    });
    let compact = compact_show_snapshot(raw);
    assert_eq!(compact["needsAttention"], true);
    assert_eq!(compact["reviewCircuits"][0]["taskKey"], "final-review");
    assert_eq!(compact["reviewCircuits"][0]["stage"], "awaiting_user_decision");
    assert_eq!(compact["reviewCircuits"][0]["reviewRounds"], 3);

    let wait_line = format_wait_human(
        "run_1",
        &json!({
            "settled": true,
            "timedOut": false,
            "needsAttention": true,
            "messages": [],
            "reviewCircuits": compact["reviewCircuits"]
        }),
    );
    assert!(
        wait_line.contains("reviewCircuits=[final-review:awaiting_user_decision(r3/2)]"),
        "unexpected wait line: {wait_line}"
    );
}

#[test]
fn format_inbox_human_prints_message_details_and_compact_show_ignores_stale_post_handoff() {
    let inbox = format_inbox_human(
        "run_1",
        &json!({
            "messages": [{
                "id": "msg_abc123",
                "type": "question",
                "taskId": "tsk_test",
                "subject": "Pick serialization format",
                "options": ["json", "csv"],
                "body": "Which default export format should tests assert?"
            }]
        }),
    );
    assert!(inbox.contains("msg_abc123"), "missing message id: {inbox}");
    assert!(inbox.contains("Pick serialization format"), "missing subject: {inbox}");
    assert!(inbox.contains("options: json | csv"), "missing options: {inbox}");
    assert!(inbox.contains("h2 drove reply msg_abc123"), "missing reply hint: {inbox}");

    let stale = compact_show_snapshot(json!({
        "run": { "id": "run_1", "status": "active" },
        "tasks": [{
            "id": "tsk_impl",
            "key": "impl_cache",
            "status": "succeeded",
            "reviewCircuit": {
                "stage": "post_handoff_review",
                "reviewRounds": 2,
                "maxNormalRounds": 2,
                "handoffToCoordinator": true,
                "postHandoffReviewUsed": true,
                "awaitingUserDecision": false
            }
        }],
        "messages": []
    }));
    assert_eq!(stale["needsAttention"], false);
    assert!(stale.get("reviewCircuits").is_none());
}
