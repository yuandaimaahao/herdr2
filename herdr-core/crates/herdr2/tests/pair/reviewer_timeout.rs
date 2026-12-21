use super::*;

#[test]
fn reviewer_timeout_kills_orphan_preserves_worker_budget_and_head_mutation_fails_closed() {
    let s = Session::new();
    let long_preamble = "Audit note line.\n".repeat(1200); // > 18 KiB
    let plan = write_review_plan(
        &s.root,
        &[
            // Round 1 (R04): >18 KiB reply with trailing JSON verdict must NOT be truncated or fail-open.
            json!({
                "raw_reply": format!(
                    "{long_preamble}\nQuoted tool output: {{\"status\":\"ok\"}}\n```json\n{{\"verdict\":\"changes_requested\",\"summary\":\"tail bug found\",\"findings\":[{{\"severity\":\"blocker\",\"file\":\"hello.txt\",\"line\":1,\"message\":\"missing check\"}}]}}\n```"
                )
            }),
            // Round 2 (R05): Reviewer stalls and times out -> verdict=error, orphan terminated, worker budget unchanged.
            json!({ "steps": ["SLEEP:6000"], "verdict": "approved", "summary": "too late" }),
            // Round 3 (R06): Reviewer moves HEAD via git commit -> reverted & workspace_changed (never approved).
            json!({
                "steps": [
                    "SH:git -c user.name=T -c user.email=t@t commit --allow-empty -m rogue-review-commit"
                ],
                "verdict": "approved",
                "summary": "looks good"
            }),
        ],
    );
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-rev-hardening");
    init_git_repo(&repo_dir);
    let main_t = spawn_mock_claude_terminal(&s, repo_dir.to_str().unwrap());
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--reviewer-kind",
        "acp",
        "--main",
        &main_t,
        "--agent",
        "fake",
        "--reviewer",
        "fakerev",
        "--sandbox",
        "false",
    ]);

    // 1. Long reply > 18 KiB: trailing JSON parsed cleanly (not truncated).
    let d1 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--sync-context",
        "false",
        "SH:echo r1 >> hello.txt",
    ]);
    assert_eq!(d1["status"], "changes_requested", "{d1}");
    assert_eq!(d1["review"]["verdict"], "changes_requested", "{d1}");
    assert!(d1["review"]["summary"].as_str().unwrap_or("").contains("tail bug found"), "{d1}");

    // 2. Reviewer timeout: returns verdict=error, kills reviewer process, blocks approval without charging the worker.
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--timeout",
        "1",
        "--sync-context",
        "false",
        "SH:echo r2 >> hello.txt",
    ]);
    assert_eq!(d2["status"], "changes_requested", "{d2}");
    assert_eq!(d2["review"]["verdict"], "error", "{d2}");
    assert!(d2["review"]["summary"].as_str().unwrap_or("").contains("timed out"), "{d2}");
    let timed_out_rev = d2["review"]["reviewerAddr"].as_str().unwrap().to_owned();
    let st2 = s.json(&["pair", "status", "--main", &main_t]);
    assert!(st2["binding"]["reviewerAddr"].is_null(), "errored reviewer must be detached: {st2}");
    assert_eq!(st2["binding"]["consecutiveFailures"], 0, "reviewer failure consumed worker budget: {st2}");
    let compact = s.json(&["pair", "status", "--main", &main_t, "--compact"]);
    let evidence = &compact["binding"]["latest"]["acceptance"];
    assert_eq!(evidence["review"]["processFailure"], true, "{compact}");
    assert!(evidence["blockers"].as_array().unwrap().contains(&json!("reviewer_process_failure")), "{compact}");
    wait_until("timed-out reviewer terminated", || {
        let info = get(&s, &timed_out_rev);
        info.is_null() || info["state"] == "finished" || info["exitCode"].is_number()
    });

    // 3. Reviewer moving HEAD via `git commit`: restored to original HEAD AND fails closed as workspace_changed.
    let d3 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--files",
        "hello.txt",
        "--sync-context",
        "false",
        "SH:echo r3 >> hello.txt",
    ]);
    assert_eq!(d3["status"], "workspace_changed", "HEAD mutation by reviewer must fail closed: {d3}");
    assert!(d3["summary"].as_str().unwrap_or("").contains("HEAD moved"), "summary must report HEAD mutation: {d3}");
}

#[test]
fn reset_interrupts_hung_reviewer_without_blocking() {
    let s = Session::new();
    let plan =
        write_review_plan(&s.root, &[json!({ "steps": ["SLEEP:15000"], "verdict": "approved", "summary": "slow" })]);
    configure_fake_presets(&s, Some(&plan));
    let repo_dir = s.root.join("repo-rev-reset");
    init_git_repo(&repo_dir);
    let main_t = spawn_mock_claude_terminal(&s, repo_dir.to_str().unwrap());
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--reviewer-kind",
        "acp",
        "--main",
        &main_t,
        "--agent",
        "fake",
        "--reviewer",
        "fakerev",
        "--sandbox",
        "false",
    ]);

    let _ = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--no-wait",
        "--files",
        "hello.txt",
        "--sync-context",
        "false",
        "SH:echo rev-wait >> hello.txt",
    ]);
    wait_until("entered reviewing phase", || {
        s.json(&["pair", "status", "--main", &main_t])["binding"]["status"] == "reviewing"
    });

    let started = std::time::Instant::now();
    let reset = s.json(&["pair", "reset", "--main", &main_t]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(6),
        "reset must interrupt hung reviewer quickly, took {:?}",
        started.elapsed()
    );
    assert_eq!(reset["status"], "ready", "{reset}");
}
