use super::*;

/// Configures the `fake` worker preset plus a scripted reviewer preset `fakerev` for `plan_path`.
fn configure_reviewer_preset(s: &Session, plan_path: &std::path::Path) {
    let quote = |spec: &str| spec.split_whitespace().map(|p| format!("{p:?}")).collect::<Vec<_>>().join(", ");
    let rev_spec = format!("python3 {} --review-plan {}", fake_acp_path(), plan_path.display());
    let conf_dir = s.root.join("config/herdr2");
    std::fs::create_dir_all(&conf_dir).unwrap();
    std::fs::write(
        conf_dir.join("config.toml"),
        format!("[agents]\nfake = [{}]\nfakerev = [{}]\n", quote(&fake_acp_spec()), quote(&rev_spec)),
    )
    .unwrap();
}

fn write_review_plan(s: &Session, entries: &[Value]) -> std::path::PathBuf {
    let path = s.root.join(format!("review-plan-{}.json", std::process::id()));
    std::fs::write(&path, serde_json::to_string(entries).unwrap()).unwrap();
    path
}

fn history_record(s: &Session, main: &str, dp_id: &str) -> Value {
    s.json(&["pair", "status", "--main", main])["binding"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == dp_id)
        .cloned()
        .unwrap_or_else(|| panic!("no record {dp_id}"))
}

/// R01: an inter-agent message delivered to the BUSY main while the worker is mid-turn must
/// neither be consumed by Pair's internal waiter nor finalize the worker wait early (#1).
#[test]
fn pair_message_to_main_never_finalizes_the_worker_wait() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-msg-main");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    // Main ACP agent busy on its own long turn: `agent.send` to it lands in `messages[main]`.
    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "SLEEP:9000"]);
    wait_until("main ACP working", || get(&s, &main_a)["status"]["state"] == "working");
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);

    let helper = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("helper ready", || get(&s, &helper)["turn"].as_u64().is_some_and(|t| t >= 1));

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_a,
        "--no-wait",
        "--sync-context",
        "false",
        "--verify",
        "grep -q done hello.txt",
        "SLEEP:3000\nSH:echo done >> hello.txt",
    ]);
    let dp_id = d["dispatchId"].as_str().unwrap().to_owned();
    let sub_a = d["subAddr"].as_str().unwrap().to_owned();
    wait_until("worker mid-turn", || get(&s, &sub_a)["status"]["state"] == "working");

    // Inter-agent message to the BUSY main: `messages[main]` is set and `changed` fires —
    // exactly the wake that used to end the wait with `reason == "message"`.
    rpc_ok(&s, "agent.send", serde_json::json!({ "agent": main_a, "text": "ping busy main", "caller": helper }));

    // Ample time for a prematurely-finalizing waiter to (wrongly) settle the dispatch.
    std::thread::sleep(std::time::Duration::from_millis(800));
    let st = s.json(&["pair", "status", "--main", &main_a]);
    assert_eq!(st["binding"]["status"], "dispatching", "message to main must not finalize the worker wait: {st}");
    assert_eq!(st["binding"]["activeDispatchId"], dp_id, "{st}");

    wait_until("dispatch settles after the worker turn", || {
        s.json(&["pair", "status", "--main", &main_a])["binding"]["status"] == "ready"
    });
    let rec = history_record(&s, &main_a, &dp_id);
    assert_eq!(rec["status"], "pending", "{rec}");
    assert!(rec["verify"].is_null());
    assert!(rec["files"].as_array().is_some_and(|f| f.iter().any(|x| x["path"] == "hello.txt")), "{rec}");
}

/// R02: an ACP interrupt-steer that cancels turn `k` and completes turn `k+1` must report a
/// NOT-cancelled dispatch with both turns' usage accumulated (#2).
#[test]
fn pair_acp_interrupt_steer_accumulates_both_turns_and_reports_completed() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-steer-span");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);

    // Turn k records context usage mid-turn, then hangs until the interrupt-steer cancels it.
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_a,
        "--no-wait",
        "--sync-context",
        "false",
        "USAGE:5000/100000\nSLEEP:8000",
    ]);
    let dp_id = d["dispatchId"].as_str().unwrap().to_owned();
    let sub_a = d["subAddr"].as_str().unwrap().to_owned();
    wait_until("worker mid-turn", || get(&s, &sub_a)["status"]["state"] == "working");

    // Interrupt-steer cancels turn k and delivers a follow-up turn k+1 that completes cleanly.
    let steer =
        s.json(&["pair", "steer", "--main", &main_a, "--id", &dp_id, "TOKENS:150:60\nSH:echo steered >> hello.txt"]);
    assert_eq!(steer["delivered"], true, "{steer}");

    wait_until("steered dispatch settles", || {
        s.json(&["pair", "status", "--main", &main_a])["binding"]["status"] == "ready"
    });
    let rec = history_record(&s, &main_a, &dp_id);
    assert_eq!(rec["status"], "pending", "cancelled turn k + completed turn k+1 must NOT be cancelled: {rec}");
    let usage = &rec["usage"];
    assert_eq!(usage["inputTokens"], 150, "turn k+1 tokens must be counted: {rec}");
    assert_eq!(usage["outputTokens"], 60, "{rec}");
    assert_eq!(usage["contextUsed"], 5000, "turn k context usage must be accumulated: {rec}");
    // The steered turn's own assistant reply is the visible outcome (per-turn slicing, N9).
    assert!(rec["summary"].as_str().unwrap_or("").contains("tokens:150:60"), "{rec}");
    assert!(rec["files"].as_array().is_some_and(|f| f.iter().any(|x| x["path"] == "hello.txt")), "{rec}");
}

#[test]
fn pair_steer_rejected_during_review() {
    let s = Session::new();
    let marker = s.root.join("phase-marker");
    let plan = write_review_plan(
        &s,
        &[serde_json::json!({
            "verdict": "approved",
            "summary": "clean",
            "steps": [format!("SH:touch {} && sleep 3", marker.display())]
        })],
    );
    configure_reviewer_preset(&s, &plan);
    let repo_dir = s.root.join("repo-steer-phases");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main_t, "--agent", "fake", "--sandbox", "false"]);

    s.json(&["pair", "bind", "--reviewer-kind", "acp", "--main", &main_t, "--reviewer", "fakerev"]);
    let _ = std::fs::remove_file(&marker);
    let d2 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--no-wait",
        "--sync-context",
        "false",
        "--verify",
        "grep -q y hello.txt",
        "SH:echo y >> hello.txt",
    ]);
    let dp2 = d2["dispatchId"].as_str().unwrap().to_owned();
    wait_until("review phase started", || {
        s.json(&["pair", "status", "--main", &main_t])["binding"]["status"] == "reviewing"
    });
    let (_, rev_no_id) = s.err(&["--json", "pair", "steer", "--main", &main_t, "mid-review steer"]);
    assert_eq!(rev_no_id["error"]["kind"], "invalid_params", "steer during review must be rejected: {rev_no_id}");
    let (_, rev_id) = s.err(&["--json", "pair", "steer", "--main", &main_t, "--id", &dp2, "mid-review steer"]);
    assert_eq!(rev_id["error"]["kind"], "invalid_params", "{rev_id}");

    // The reviewer turn completes normally: approved verdict, round 1, dispatch pending.
    wait_until("review dispatch settles", || {
        let st = s.json(&["pair", "status", "--main", &main_t]);
        st["binding"]["status"] == "ready"
            && st["binding"]["history"]
                .as_array()
                .is_some_and(|h| h.iter().any(|r| r["id"] == dp2 && r["status"] != "dispatching"))
    });
    let rec2 = history_record(&s, &main_t, &dp2);
    assert_eq!(rec2["status"], "pending", "{rec2}");
    assert_eq!(rec2["review"]["verdict"], "approved", "reviewer turn must be unperturbed: {rec2}");
    assert_eq!(rec2["review"]["round"], 1, "{rec2}");
}

/// N9: per-dispatch ACP transcript slicing + receipt survival across the 12 KiB reply truncation.
#[test]
fn pair_acp_turn_slice_isolation_and_long_reply_receipt_survival() {
    let s = Session::new();
    let plan =
        write_review_plan(&s, &[serde_json::json!({ "verdict": "changes_requested", "summary": "must not run" })]);
    configure_reviewer_preset(&s, &plan);
    let repo_dir = s.root.join("repo-slice");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();
    let main_t = spawn_mock_claude_terminal(&s, repo_str);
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
    ]);

    // (a) Dispatch 1 leaves a completed EDIT tool call on the warm worker's transcript (review
    // skipped for it via --review skip). The next dispatch's `turn_entries` must be sliced to
    // ITS OWN entries: the stale edit tool call must not set `mutation_detected` and start an
    // unrequested review that would consume the scripted plan entry.
    let d1 =
        s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "--review", "skip", "WRITE_TOOL"]);
    assert_eq!(d1["status"], "done", "{d1}");
    assert!(d1["review"].is_null(), "{d1}");

    let d2 = s.json(&["pair", "dispatch", "--main", &main_t, "--sync-context", "false", "echo only"]);
    assert_eq!(d2["status"], "done", "{d2}");
    assert!(d2["review"].is_null(), "prior-dispatch edit tool calls must not trigger a review: {d2}");
    assert_eq!(d2["reviewSkippedReason"], "no local file changes (pass --review force for remote edits)", "{d2}");

    // (b) A >12 KiB reply whose trailing `<pair-result>` receipt sits past the truncation point
    // must still have its receipt extracted from the UNTRUNCATED text before head truncation.
    let long_script = s.root.join("emit-long-receipt.sh");
    std::fs::write(
        &long_script,
        "#!/bin/sh\npython3 -c \"print('x' * 13000)\"\nprintf '%s\\n' '<pair-result>{\"changed\":false,\"repos\":[],\"targets\":[]}</pair-result>'\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&long_script, PermissionsExt::from_mode(0o755)).unwrap();
    }
    let d3 = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_t,
        "--sync-context",
        "false",
        &format!("SH:{}", long_script.display()),
    ]);
    assert_eq!(d3["status"], "done", "{d3}");
    assert!(
        d3["reviewSkippedReason"].as_str().is_some_and(|r| r.contains("sub-agent reported no code changes")),
        "truncated-away receipt would fall back to a different skip reason: {d3}"
    );
    let reply = d3["subReply"].as_str().unwrap_or("");
    assert!(!reply.contains("<pair-result>"), "receipt must be stripped from the visible reply: {d3}");
    assert!(reply.len() <= 13 * 1024, "reply stays head-truncated: {}", reply.len());
}

/// Finding 3: a second (`--no-interrupt`) steer queues its prompt in the worker's ACP inbox
/// while the steered turn is still running. The waiter must NOT finalize over the queued prompt:
/// both edits land and verify passes — previously the wait closed after the running turn and the
/// queued steer's edit arrived after pin/verify.
#[test]
fn pair_back_to_back_steers_with_queued_inbox_prompt_do_not_finalize_early() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-queued-steer");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_a,
        "--no-wait",
        "--sync-context",
        "false",
        "--verify",
        "grep -q s1 hello.txt && grep -q s2 hello.txt",
        "SLEEP:9000",
    ]);
    let dp_id = d["dispatchId"].as_str().unwrap().to_owned();
    let sub_a = d["subAddr"].as_str().unwrap().to_owned();
    wait_until("worker mid-turn", || get(&s, &sub_a)["status"]["state"] == "working");

    // Interrupt-steer cancels turn 1 and starts turn 2; the immediate `--no-interrupt` steer
    // queues behind it in `st.inboxes` while turn 2 is still running.
    let s1 = s.json(&["pair", "steer", "--main", &main_a, "--id", &dp_id, "SLEEP:1200\nSH:echo s1 >> hello.txt"]);
    assert_eq!(s1["delivered"], true, "{s1}");
    let s2 = s.json(&["pair", "steer", "--main", &main_a, "--id", &dp_id, "--no-interrupt", "SH:echo s2 >> hello.txt"]);
    assert_eq!(s2["delivered"], true, "{s2}");

    wait_until("queued-steer dispatch settles", || {
        s.json(&["pair", "status", "--main", &main_a])["binding"]["status"] == "ready"
    });
    let rec = history_record(&s, &main_a, &dp_id);
    assert_eq!(rec["status"], "pending", "both steered edits must land before pin/verify: {rec}");
    assert!(rec["verify"].is_null());
    let wt = std::path::Path::new(rec["worktree"].as_str().unwrap()).join("hello.txt");
    let content = std::fs::read_to_string(&wt).unwrap_or_default();
    assert!(content.contains("s1") && content.contains("s2"), "worktree must hold both edits: {content:?}");
}

/// Two back-to-back default (interrupt) steers against the same running ACP turn must NOT
/// collapse identical `after_turn` values into a single maximum: the second interrupt steer
/// runs to completion before pin/verify (whether it interrupts the first steer mid-flight or
/// queues ahead of it while turn 1 is still cancelling).
#[test]
fn pair_back_to_back_interrupt_steers_both_complete_before_finalize() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-double-int-steer");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_a,
        "--no-wait",
        "--sync-context",
        "false",
        "--verify",
        "grep -q i2 hello.txt",
        "SLEEP:9000",
    ]);
    let dp_id = d["dispatchId"].as_str().unwrap().to_owned();
    let sub_a = d["subAddr"].as_str().unwrap().to_owned();
    wait_until("worker mid-turn", || get(&s, &sub_a)["status"]["state"] == "working");

    // Send two interrupt steers back-to-back against the same running turn.
    let s1 = s.json(&["pair", "steer", "--main", &main_a, "--id", &dp_id, "SLEEP:200"]);
    assert_eq!(s1["delivered"], true, "{s1}");
    let s2 = s.json(&["pair", "steer", "--main", &main_a, "--id", &dp_id, "SLEEP:400\nSH:echo i2 >> hello.txt"]);
    assert_eq!(s2["delivered"], true, "{s2}");

    wait_until("double-interrupt dispatch settles", || {
        s.json(&["pair", "status", "--main", &main_a])["binding"]["status"] == "ready"
    });
    let rec = history_record(&s, &main_a, &dp_id);
    assert_eq!(rec["status"], "pending", "latest interrupt-steered turn must finish: {rec}");
    assert!(
        std::fs::read_to_string(std::path::Path::new(rec["worktree"].as_str().unwrap()).join("hello.txt"))
            .unwrap()
            .contains("i2")
    );
}

/// When an ACP turn blocks on a permission prompt while a non-interrupt steer is queued in the
/// inbox, `wait_while_sub_working` must NOT spin forever on `inbox_busy`; it must exit cleanly
/// and surface `blocked` so the caller can approve or answer.
#[test]
fn pair_blocked_turn_with_queued_steer_exits_cleanly_without_spinning() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-blocked-queued");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--main",
        &main_a,
        "--agent",
        "fake",
        "--permissions",
        "ask",
        "--sandbox",
        "false",
    ]);

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_a,
        "--no-wait",
        "--sync-context",
        "false",
        "SLEEP:600\nWRITE_TOOL",
    ]);
    let dp_id = d["dispatchId"].as_str().unwrap().to_owned();
    let sub_a = d["subAddr"].as_str().unwrap().to_owned();
    wait_until("worker mid-turn before perm", || get(&s, &sub_a)["status"]["state"] == "working");

    // Queue a non-interrupt steer while the worker is still in the pre-permission sleep.
    let st = s.json(&["pair", "steer", "--main", &main_a, "--id", &dp_id, "--no-interrupt", "followup"]);
    assert_eq!(st["delivered"], true, "{st}");

    wait_until("blocked dispatch surfaces instead of spinning", || {
        let rec = history_record(&s, &main_a, &dp_id);
        rec["status"] == "blocked"
    });
    let rec = history_record(&s, &main_a, &dp_id);
    assert_eq!(rec["status"], "blocked", "{rec}");
}

/// §5.2 persistent task record: plain and structured steers append versioned revisions
/// (validated against task identity and target version), progress marks stay ordered and
/// deduplicated, the receipt-revision state is retrievable from `result --section task`, and
/// the compact status exposes a bounded taskRecord view without instruction text.
#[test]
fn pair_task_record_revisions_progress_and_result_section() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo_dir = s.root.join("repo-task-record");
    init_git_repo(&repo_dir);
    let repo_str = repo_dir.to_str().unwrap();

    let main_a = run_fake(&s, &["--cwd", repo_str, "--prompt", "ready"]);
    wait_until("main ACP ready", || get(&s, &main_a)["turn"].as_u64().is_some_and(|t| t >= 1));
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main_a, "--agent", "fake", "--sandbox", "false"]);

    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main_a,
        "--no-wait",
        "--sync-context",
        "false",
        "--acceptance",
        "hello.txt has all lines",
        "--constraints",
        "touch only hello.txt",
        "--verify",
        "grep -q s1 hello.txt && grep -q s2 hello.txt",
        "SLEEP:9000",
    ]);
    let dp_id = d["dispatchId"].as_str().unwrap().to_owned();
    let task_id = d["taskId"].as_str().unwrap().to_owned();
    let sub_a = d["subAddr"].as_str().unwrap().to_owned();
    wait_until("worker mid-turn", || get(&s, &sub_a)["status"]["state"] == "working");

    // Plain steer (legacy shape): append revision v1.
    let s1 = s.json(&["pair", "steer", "--main", &main_a, "--id", &dp_id, "SLEEP:1500\nSH:echo s1 >> hello.txt"]);
    assert_eq!(s1["delivered"], true, "{s1}");
    assert_eq!(s1["taskVersion"], 1, "plain steers append a revision: {s1}");

    // Structured replace of v1: the steered message names its kind and target.
    let s2 = s.json(&[
        "pair",
        "steer",
        "--main",
        &main_a,
        "--id",
        &dp_id,
        "--rev-kind",
        "replace",
        "--target-version",
        "1",
        "--no-interrupt",
        "SLEEP:1500\nSH:echo s2 >> hello.txt",
    ]);
    assert_eq!(s2["taskVersion"], 2, "{s2}");

    // Wrong task identity and stale/unknown targets are refused without recording anything.
    let (code_wrong_task, _) = s.err(&[
        "--json",
        "pair",
        "steer",
        "--main",
        &main_a,
        "--id",
        &dp_id,
        "--rev-kind",
        "append",
        "--rev-task-id",
        "dp_other",
        "SH:echo no >> hello.txt",
    ]);
    assert_ne!(code_wrong_task, 0, "wrong task identity must refuse");
    let (code_stale, _) = s.err(&[
        "--json",
        "pair",
        "steer",
        "--main",
        &main_a,
        "--id",
        &dp_id,
        "--rev-kind",
        "correct",
        "--target-version",
        "9",
        "SH:echo no >> hello.txt",
    ]);
    assert_ne!(code_stale, 0, "unknown target version must refuse");

    wait_until("steered dispatch settles", || {
        s.json(&["pair", "status", "--main", &main_a])["binding"]["status"] == "ready"
    });

    // Compact status: bounded taskRecord view, no instruction text.
    let compact = s.json(&["pair", "status", "--main", &main_a, "--compact"]);
    let tr = &compact["binding"]["taskRecord"];
    assert_eq!(tr["taskId"], task_id.as_str(), "{tr}");
    assert_eq!(tr["version"], 2, "{tr}");
    let phases: Vec<String> = tr["progress"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["phase"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(phases, ["dispatched", "submitted", "steered", "settled:pending"]);
    // Consecutive identical phases collapse (two steers -> one mark).
    assert_eq!(phases.iter().filter(|p| *p == "steered").count(), 1, "{phases:?}");
    assert!(!compact.to_string().contains("touch only hello.txt"), "compact must not carry instruction text");

    // Full record via result --section task: revisions with delivery state, computed
    // unconfirmedRevisions (v1 is superseded by the delivered v2 replace).
    let task = s.json(&["pair", "result", "--main", &main_a, "--id", &dp_id, "--section", "task"])["task"].clone();
    assert_eq!(task["taskId"], task_id.as_str(), "{task}");
    assert_eq!(task["version"], 2, "{task}");
    assert_eq!(task["goalVersion"], 0, "no goal replace in this flow: {task}");
    assert_eq!(task["unconfirmedRevisions"], serde_json::json!([2]), "{task}");
    let revs = task["revisions"].as_array().unwrap();
    assert_eq!(revs.len(), 2, "{task}");
    assert_eq!(revs[0]["kind"], "append");
    assert_eq!(revs[1]["kind"], "replace");
    assert_eq!(revs[1]["supersedes"], 1, "{task}");
    assert_eq!(task["acceptance"], "hello.txt has all lines", "{task}");
    assert_eq!(task["constraints"], "touch only hello.txt", "{task}");

    let rec = history_record(&s, &main_a, &dp_id);
    let wt = std::path::Path::new(rec["worktree"].as_str().unwrap()).join("hello.txt");
    let content = std::fs::read_to_string(&wt).unwrap_or_default();
    assert!(content.contains("s1") && content.contains("s2"), "worker implemented both steers: {content:?}");
}

#[test]
fn worker_reads_only_structured_review_on_same_task_rework() {
    let s = Session::new();
    let plan = write_review_plan(
        &s,
        &[
            serde_json::json!({"verdict":"changes_requested","summary":"fix","findings":[{"severity":"major","file":"hello.txt","message":"missing"}]}),
            serde_json::json!({"verdict":"approved","summary":"accepted"}),
        ],
    );
    configure_reviewer_preset(&s, &plan);
    let repo = s.root.join("feedback");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--keep", "--cwd", repo.to_str().unwrap(), "--prompt", "ready"]);
    wait_until("main ready", || get(&s, &main)["turn"] == 1);
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--reviewer-kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--reviewer",
        "fakerev",
        "--sandbox",
        "false",
    ]);
    let dispatch = |task: &str| {
        s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "--review", "force", task])
    };
    let first = dispatch("review me");
    assert_eq!(first["review"]["verdict"], "changes_requested", "{first}");
    let next = dispatch("PAIR_REWORK");
    assert_eq!(next["workerCheck"]["status"], "passed", "{next}");
    assert_eq!(next["review"]["verdict"], "approved", "{next}");
}
