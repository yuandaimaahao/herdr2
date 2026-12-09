use super::*;

fn mk_tool_item(id: u64, tool_id: &str, kind: &str, title: &str, status: &str) -> Item {
    Item {
        id,
        worker_id: "wrk_1".into(),
        attempt_id: Some("att_1".into()),
        ts: now_iso(),
        kind: "tool".into(),
        text: None,
        tool: Some(ItemTool {
            id: tool_id.into(),
            title: Some(title.into()),
            kind: Some(kind.into()),
            status: Some(status.into()),
            locations: None,
            input: None,
            output: None,
        }),
        usage: None,
    }
}

#[test]
fn distinct_finished_tools_deduplicates_streaming_updates() {
    let items = vec![
        mk_tool_item(1, "tc_1", "execute", "cargo test", "pending"),
        mk_tool_item(2, "tc_1", "execute", "cargo test", "in_progress"),
        mk_tool_item(3, "tc_1", "execute", "cargo test", "completed"),
        mk_tool_item(4, "tc_2", "read", "Read", "completed"),
        mk_tool_item(5, "tc_1", "execute", "cargo test", "completed"),
    ];
    let distinct = collect_distinct_finished_tools(&items);
    assert_eq!(distinct.len(), 2);
    assert_eq!(distinct[0].id, "tc_2");
    assert_eq!(distinct[1].id, "tc_1");
    assert!(is_generic_tool_title("Read"));
    assert!(is_generic_tool_title("bash"));
    assert!(!is_generic_tool_title("cargo test --package herdr2"));
}

#[test]
fn worker_usage_watermark_accumulates_deltas_without_double_counting() {
    let dir = std::env::temp_dir().join(format!("herdr2-pool-test-{}", super::super::crypto::rand_id("t")));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = crate::paths::Paths {
        state: dir.clone(),
        config: dir.join("config.toml"),
        socket: dir.join("core.sock"),
        holder_socket: dir.join("core.holder.sock"),
    };
    let ai = crate::ai::AiRuntime::open(&paths).unwrap();
    let drove = super::super::DroveRuntime::open(&paths, ai).unwrap();

    assert_eq!(drove.advance_worker_usage_watermark("wrk_1", 10_000), 10_000);
    assert_eq!(drove.advance_worker_usage_watermark("wrk_1", 10_000), 0);
    // Transient zero usage_update must not reset the watermark or cause double counting.
    assert_eq!(drove.advance_worker_usage_watermark("wrk_1", 0), 0);
    assert_eq!(drove.advance_worker_usage_watermark("wrk_1", 25_000), 15_000);
    // Compaction / session reset drops used tokens below watermark: count new usage cleanly.
    assert_eq!(drove.advance_worker_usage_watermark("wrk_1", 4_000), 4_000);

    // Explicit (input, output, cache_read) usage watermark returns only incremental per-attempt deltas.
    assert_eq!(drove.advance_worker_explicit_usage_watermark("wrk_1", 1000, 200, 500), (1000, 200, 500));
    assert_eq!(drove.advance_worker_explicit_usage_watermark("wrk_1", 1600, 350, 900), (600, 150, 400));
    assert_eq!(drove.advance_worker_explicit_usage_watermark("wrk_1", 1600, 350, 900), (0, 0, 0));

    // Cross-attempt attribution routes stale pre-min_turn frames back to previous attempt.
    drove.set_worker_last_attempt("wrk_1", "att_1");
    drove.set_worker_last_attempt("wrk_1", "att_2");
    drove.set_attempt_min_turn("att_2", 3);
    let worker = Worker {
        id: "wrk_1".into(),
        run_id: "run_1".into(),
        agent: "agy".into(),
        model: None,
        context_window: None,
        effort: None,
        fast: None,
        session_key: "run_1:wrk_1".into(),
        h2_agent: Some("a1".into()),
        cwd: "/tmp".into(),
        worktree: None,
        state: WorkerState::Busy,
        current_attempt_id: Some("att_2".into()),
        pid: None,
        fingerprint: Fingerprint::default(),
        context: WorkerContext::default(),
        totals: WorkerTotals::default(),
        created_at: now_iso(),
        last_active_at: now_iso(),
        role: Some("coder".into()),
        forked_from: None,
        protocol_gen: Some(1),
        read_only_dir: None,
    };
    assert_eq!(resolve_signal_attempt_id(&drove, "wrk_1", Some(&worker), Some(2)).as_deref(), Some("att_1"));
    assert_eq!(resolve_signal_attempt_id(&drove, "wrk_1", Some(&worker), Some(3)).as_deref(), Some("att_2"));

    // Estimated output tokens accumulate and clear cleanly.
    assert_eq!(drove.add_attempt_estimated_output("att_2", 120), 120);
    assert_eq!(drove.add_attempt_estimated_output("att_2", 80), 200);
    drove.clear_loop_watermark("att_2");
    assert_eq!(drove.add_attempt_estimated_output("att_2", 10), 10);

    assert!(is_recoverable_model_or_quota_error("HTTP 429 Too Many Requests: rate_limit_error"));
    assert!(is_recoverable_model_or_quota_error("RESOURCE_EXHAUSTED: quota exceeded"));
    assert!(!is_recoverable_model_or_quota_error("syntax error in Cargo.toml"));
    assert!(same_acp_adapter_family("antigravity", "agy"));
    assert!(same_acp_adapter_family("cursor-agent", "cursor"));
    assert!(same_acp_adapter_family("grok", "grok"));
    assert!(!same_acp_adapter_family("claude", "codex"));
}
