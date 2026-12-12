#![cfg(unix)]

mod common;

use common::*;
use serde_json::{Value, json};

#[test]
fn cron_executes_acp_agent_ephemeral_and_archives_output() {
    let s = Session::new();
    let spec = fake_acp_spec();

    let created = s.json(&[
        "cron",
        "create",
        "every 1h",
        "hello-scheduled-acp",
        "--name",
        "acp-brief",
        "--kind",
        "acp",
        "--agent",
        &spec,
    ]);
    let job_id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["kind"], "acp");
    assert_eq!(created["state"], "scheduled");
    assert!(created["next_run_at_ms"].is_u64());

    let listed = s.json(&["cron", "ls"]);
    assert_eq!(listed["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(listed["scheduler_running"], true);

    let status = s.json(&["cron", "status"]);
    assert_eq!(status["scheduler_running"], true);
    assert_eq!(status["enabled_jobs"], 1);

    let run_res = s.json(&["cron", "run", &job_id, "--wait"]);
    let run = &run_res["run"];
    assert_eq!(run["status"], "completed", "{run_res}");
    assert_eq!(run["trigger"], "manual");
    assert!(run["target"].as_str().unwrap().starts_with('a'), "{run}");
    let out_text = run_res["output"].as_str().unwrap();
    assert!(out_text.contains("echo:"), "{out_text}");
    assert!(out_text.contains("hello-scheduled-acp"), "{out_text}");

    // Archived output file is readable via `h2 cron output <run_id>` and `h2 cron output --job <id>`.
    let run_id = run["run_id"].as_str().unwrap();
    let archived = s.json(&["cron", "output", run_id]);
    assert!(archived["content"].as_str().unwrap().contains("hello-scheduled-acp"), "{archived}");
    let by_job = s.json(&["cron", "output", "--job", &job_id]);
    assert_eq!(by_job["run_id"], run_id);

    // Ephemeral session must be cleaned up automatically after archiving output.
    let ls_all = s.json(&["ls", "--all"]);
    assert_eq!(ls_all["agents"].as_array().unwrap().len(), 0, "ephemeral ACP agent should be removed: {ls_all}");
}

#[test]
fn cron_executes_cli_agent_via_pty_and_supports_keep_and_reuse_session() {
    let s = Session::new();

    // 1) Ephemeral CLI shell line: runs in PTY, captures output, cleans up terminal.
    let cli_job = s.json(&[
        "cron",
        "create",
        "every 1h",
        "--name",
        "cli-ping",
        "--kind",
        "cli",
        "--line",
        "echo scheduled-cli-ok",
    ]);
    let cli_id = cli_job["id"].as_str().unwrap().to_string();
    let cli_run = s.json(&["cron", "run", &cli_id, "--wait"]);
    assert_eq!(cli_run["run"]["status"], "completed", "{cli_run}");
    assert!(cli_run["run"]["target"].as_str().unwrap().starts_with('t'), "{cli_run}");
    assert!(cli_run["output"].as_str().unwrap().contains("scheduled-cli-ok"), "{cli_run}");
    let ls_after_ephemeral = s.json(&["ls", "--all"]);
    assert!(
        ls_after_ephemeral.get("terminals").and_then(Value::as_array).is_none_or(Vec::is_empty),
        "ephemeral CLI terminal should be cleaned up: {ls_after_ephemeral}"
    );

    // 2) Interactive CLI script with `--keep-session`: prompt delivered to PTY and terminal stays alive!
    let script_path = s.root.join("fake_cli.py");
    std::fs::write(
        &script_path,
        r#"import sys
sys.stdout.write("READY> ")
sys.stdout.flush()
buf = []
while True:
    line = sys.stdin.readline()
    if not line:
        break
    buf.append(line.strip())
    if "END_PROMPT_MARKER" in line:
        print("CLI_ECHO:" + " | ".join(buf), flush=True)
        sys.exit(0)
"#,
    )
    .unwrap();
    let interactive_job = s.json(&[
        "cron",
        "create",
        "every 1h",
        "check-cli END_PROMPT_MARKER",
        "--name",
        "cli-interactive",
        "--kind",
        "cli",
        "--keep-session",
        "--",
        "python3",
        &script_path.display().to_string(),
    ]);
    let int_id = interactive_job["id"].as_str().unwrap().to_string();
    let int_run = s.json(&["cron", "run", &int_id, "--wait"]);
    assert_eq!(int_run["run"]["status"], "completed", "{int_run}");
    assert!(int_run["output"].as_str().unwrap().contains("CLI_ECHO:"), "{int_run}");
    let kept_term = int_run["run"]["target"].as_str().unwrap();
    let ls_kept = s.json(&["ls", "--all"]);
    assert!(
        ls_kept["terminals"].as_array().unwrap().iter().any(|t| t["address"] == kept_term),
        "keep_session terminal {kept_term} should remain present: {ls_kept}"
    );

    // 3) ACP job with `--reuse-session` reuses the exact same warm ACP agent across runs!
    let spec = fake_acp_spec();
    let warm_job = s.json(&[
        "cron",
        "create",
        "every 1h",
        "warm-turn",
        "--name",
        "acp-warm",
        "--kind",
        "acp",
        "--agent",
        &spec,
        "--reuse-session",
    ]);
    let warm_id = warm_job["id"].as_str().unwrap().to_string();
    let r1 = s.json(&["cron", "run", &warm_id, "--wait"]);
    let r2 = s.json(&["cron", "run", &warm_id, "--wait"]);
    assert_eq!(r1["run"]["status"], "completed", "{r1}");
    assert_eq!(r2["run"]["status"], "completed", "{r2}");
    assert_eq!(r1["run"]["target"], r2["run"]["target"], "warm ACP agent must be reused across runs");
}

#[test]
fn cron_supports_continuity_and_context_from_chaining() {
    let s = Session::new();
    let spec = fake_acp_spec();

    let job_a = s.json(&[
        "cron",
        "create",
        "every 1h",
        "alpha-signal-123",
        "--name",
        "scout-a",
        "--kind",
        "acp",
        "--agent",
        &spec,
        "--continuity",
    ]);
    let id_a = job_a["id"].as_str().unwrap().to_string();
    let a1 = s.json(&["cron", "run", &id_a, "--wait"]);
    assert_eq!(a1["run"]["status"], "completed", "{a1}");

    // Second run of A with `--continuity` receives its own previous output.
    let a2 = s.json(&["cron", "run", &id_a, "--wait"]);
    let a2_out = a2["output"].as_str().unwrap();
    assert!(a2_out.contains("[Previous Run Output]"), "expected continuity header: {a2_out}");
    assert!(a2_out.contains("alpha-signal-123"), "expected prior output content: {a2_out}");

    // Job B with `--context-from scout-a` receives Job A's latest output.
    let job_b = s.json(&[
        "cron",
        "create",
        "every 1h",
        "digest-b",
        "--name",
        "digest-b",
        "--kind",
        "acp",
        "--agent",
        &spec,
        "--context-from",
        "scout-a",
    ]);
    let id_b = job_b["id"].as_str().unwrap().to_string();
    let b1 = s.json(&["cron", "run", &id_b, "--wait"]);
    let b1_out = b1["output"].as_str().unwrap();
    assert!(b1_out.contains("[Context from Scheduled Task: scout-a]"), "expected upstream context: {b1_out}");
    assert!(b1_out.contains("alpha-signal-123"), "expected upstream content: {b1_out}");
}

#[test]
fn cron_background_scheduler_fires_automatically_and_persists_across_restart() {
    let s = Session::new();
    let spec = fake_acp_spec();

    // Short 1s interval with repeat=2: background ticker must fire twice and auto-complete!
    let created = s.json(&[
        "cron",
        "create",
        "1s",
        "auto-tick-ping",
        "--name",
        "auto-two",
        "--kind",
        "acp",
        "--agent",
        &spec,
        "--repeat",
        "2",
    ]);
    let job_id = created["id"].as_str().unwrap().to_string();

    wait_until("background scheduler completes 2 scheduled runs", || {
        let j = s.json(&["cron", "get", &job_id]);
        j["state"] == "completed" && j["repeat_completed"].as_u64() == Some(2)
    });

    let runs = s.json(&["cron", "runs", &job_id]);
    assert_eq!(runs["runs"].as_array().unwrap().len(), 2, "{runs}");

    // Pause/edit/resume + persist across `h2 server restart`!
    let paused_job = s.json(&[
        "cron",
        "create",
        "0 9 * * 1-5",
        "weekday-standup",
        "--name",
        "standup",
        "--kind",
        "acp",
        "--agent",
        &spec,
        "--timezone",
        "+08:00",
        "--paused",
        "--paused-reason",
        "draft",
    ]);
    let pid = paused_job["id"].as_str().unwrap().to_string();
    assert_eq!(paused_job["state"], "paused");
    assert_eq!(paused_job["enabled"], false);

    let resumed = s.json(&["cron", "resume", &pid]);
    assert_eq!(resumed["state"], "scheduled");
    assert!(resumed["next_run_at"].as_str().unwrap().ends_with("+08:00"), "{resumed}");

    let edited = s.json(&["cron", "edit", &pid, "--name", "standup-v2", "--grace-minutes", "15"]);
    assert_eq!(edited["name"], "standup-v2");
    assert_eq!(edited["grace_minutes"], 15);

    s.h2(&["server", "restart"]);
    s.json(&["server", "status"]);

    let after_restart = s.json(&["cron", "get", &pid]);
    assert_eq!(after_restart["name"], "standup-v2");
    assert_eq!(after_restart["state"], "scheduled");
    assert_eq!(after_restart["grace_minutes"], 15);

    let removed = s.json(&["cron", "rm", &pid]);
    assert_eq!(removed["removed"], pid);
    let (code, _) = s.err(&["cron", "get", &pid]);
    assert_eq!(code, 3);
}

#[test]
fn cron_cancel_stops_inflight_run_without_changing_schedule() {
    let s = Session::new();

    let slow = s.json(&["cron", "create", "every 1h", "--name", "slow-cli", "--kind", "cli", "--line", "sleep 30"]);
    let job_id = slow["id"].as_str().unwrap().to_string();
    let orig_next = slow["next_run_at_ms"].as_u64().unwrap();

    // Non-blocking manual trigger
    let triggered = s.json(&["cron", "run", &job_id]);
    assert_eq!(triggered["run"]["status"], "running", "{triggered}");

    wait_until("slow job enters active running state", || s.json(&["cron", "get", &job_id])["running"] == true);

    let cancelled = s.json(&["cron", "cancel", &job_id, "--reason", "operator stop"]);
    assert_eq!(cancelled["cancelled"], true, "{cancelled}");

    wait_until("slow job settles as cancelled", || {
        let j = s.json(&["cron", "get", &job_id]);
        j["running"] == false && j["last_status"] == "cancelled"
    });

    // Schedule itself remains intact!
    let after = s.json(&["cron", "get", &job_id]);
    assert_eq!(after["state"], "scheduled");
    assert_eq!(after["next_run_at_ms"].as_u64(), Some(orig_next));
}

#[test]
fn cron_mcp_tool_works_and_blocks_recursion_inside_cron_run() {
    let s = Session::new();
    let parent = run_fake(&s, &[]);
    let spec = fake_acp_spec();

    // 1) Normal agent can create and list scheduled jobs via `h2_cron`.
    let create_prompt = format!(
        "MCP_CALL:h2_cron:{}",
        json!({
            "action": "create",
            "schedule": "every 1h",
            "name": "mcp-created",
            "kind": "acp",
            "agent": spec,
            "prompt": format!(
                "MCP_CALL:h2_cron:{}",
                json!({
                    "action": "create",
                    "schedule": "every 5m",
                    "kind": "acp",
                    "agent": spec,
                    "prompt": "nested"
                })
            )
        })
    );
    s.json(&["send", "--wait", &parent, &create_prompt]);
    let hist = s.json(&["read", "--lines", "100", &parent])["text"].as_str().unwrap().to_string();
    assert!(hist.contains("MCP_RESULT:") && hist.contains("mcp-created"), "{hist}");

    // 2) Running that scheduled job must REFUSE nested `h2_cron(action="create")`!
    let nested_run = s.json(&["cron", "run", "mcp-created", "--wait"]);
    assert_eq!(nested_run["run"]["status"], "completed", "{nested_run}");
    let out = nested_run["output"].as_str().unwrap();
    assert!(out.contains("MCP_ERROR:") || out.contains("recursion"), "expected anti-recursion block: {out}");

    // Ensure no nested job was created.
    let all = s.json(&["cron", "ls", "--all"]);
    assert_eq!(all["jobs"].as_array().unwrap().len(), 1, "nested cron job must not be created: {all}");
}

#[test]
fn cron_supports_natural_language_schedules_and_model_effort_configuration() {
    let s = Session::new();
    let spec = fake_acp_spec();

    // 1) Create job using Chinese natural language schedule + explicit model & effort.
    let created = s.json(&[
        "cron",
        "create",
        "每个工作日早上9点",
        "汇总每日 CI 状态",
        "--name",
        "nl-daily",
        "--kind",
        "acp",
        "--agent",
        &spec,
        "--model",
        "claude-opus-4-7",
        "--effort",
        "high",
    ]);
    let job_id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["schedule"]["kind"], "cron");
    assert_eq!(created["schedule"]["display"], "每个工作日早上9点");
    assert_eq!(created["schedule"]["expr"], "0 9 * * 1-5");
    assert_eq!(created["model"], "claude-opus-4-7");
    assert_eq!(created["effort"], "high");

    // `h2 cron get` returns persisted model & effort cleanly.
    let fetched = s.json(&["cron", "get", &job_id]);
    assert_eq!(fetched["model"], "claude-opus-4-7");
    assert_eq!(fetched["effort"], "high");
    assert_eq!(fetched["schedule"]["expr"], "0 9 * * 1-5");

    // 2) Edit schedule to Chinese time-window natural language & clear model/effort back to default.
    let edited =
        s.json(&["cron", "edit", &job_id, "--schedule", "工作日 9:00-18:00 每2小时", "--model", "", "--effort", ""]);
    assert_eq!(edited["schedule"]["expr"], "0 9-18/2 * * 1-5");
    assert_eq!(edited["schedule"]["display"], "工作日 9:00-18:00 每2小时");
    assert!(edited.get("model").is_none() || edited["model"].is_null());
    assert!(edited.get("effort").is_none() || edited["effort"].is_null());

    // 3) `cron optimize-schedule` returns deterministic canonical schedule & nextRunAt even without Core AI.
    let opt = s.json(&["cron", "optimize-schedule", "--lang", "zh-CN", "--", "每天早上9点半"]);
    assert_eq!(opt["schedule"], "30 9 * * *");
    assert!(opt["nextRunAt"].as_str().is_some(), "{opt}");
}

#[test]
fn cron_run_history_trash_restore_purge_and_empty_trash_lifecycle() {
    let s = Session::new();
    let spec = fake_acp_spec();

    let created = s.json(&[
        "cron",
        "create",
        "every 1h",
        "audit-report",
        "--name",
        "audit-job",
        "--kind",
        "acp",
        "--agent",
        &spec,
    ]);
    let job_id = created["id"].as_str().unwrap().to_string();

    // Execute 3 runs so we have distinct run records and archived Markdown output files.
    let r1 = s.json(&["cron", "run", &job_id, "--prompt", "run-one", "--wait"])["run"].clone();
    let r2 = s.json(&["cron", "run", &job_id, "--prompt", "run-two", "--wait"])["run"].clone();
    let r3 = s.json(&["cron", "run", &job_id, "--prompt", "run-three", "--wait"])["run"].clone();
    let r1_id = r1["run_id"].as_str().unwrap().to_string();
    let r2_id = r2["run_id"].as_str().unwrap().to_string();
    let r3_id = r3["run_id"].as_str().unwrap().to_string();
    let r1_path = r1["output_path"].as_str().unwrap().to_string();
    let r2_path = r2["output_path"].as_str().unwrap().to_string();
    let r3_path = r3["output_path"].as_str().unwrap().to_string();
    assert!(std::path::Path::new(&r1_path).exists());
    assert!(std::path::Path::new(&r2_path).exists());
    assert!(std::path::Path::new(&r3_path).exists());

    let active_before = s.json(&["cron", "runs", &job_id]);
    assert_eq!(active_before["runs"].as_array().unwrap().len(), 3);
    assert_eq!(active_before["trashed_count"], 0);

    // 1) Move the latest run (r3) to the recycle bin.
    let trashed_r3 = s.json(&["cron", "run-trash", &r3_id]);
    assert_eq!(trashed_r3["count"], 1, "{trashed_r3}");
    assert_eq!(trashed_r3["trashed_count"], 1, "{trashed_r3}");

    let active_after = s.json(&["cron", "runs", &job_id]);
    assert_eq!(active_after["runs"].as_array().unwrap().len(), 2);
    assert_eq!(active_after["trashed_count"], 1);
    assert_eq!(active_after["runs"][0]["run_id"], r2_id);

    let bin_list = s.json(&["cron", "runs", &job_id, "--trash"]);
    assert_eq!(bin_list["runs"].as_array().unwrap().len(), 1);
    assert_eq!(bin_list["runs"][0]["run_id"], r3_id);
    assert!(bin_list["runs"][0]["trashed_at_ms"].is_u64());

    // Archived output of r3 stays readable by run_id while in recycle bin,
    // while job-latest output & job summary fall back to r2!
    assert!(std::path::Path::new(&r3_path).exists());
    let trashed_out = s.json(&["cron", "output", &r3_id]);
    assert!(trashed_out["content"].as_str().unwrap().contains("run-three"), "{trashed_out}");
    let job_latest_out = s.json(&["cron", "output", "--job", &job_id]);
    assert_eq!(job_latest_out["run_id"], r2_id);
    let job_state = s.json(&["cron", "get", &job_id]);
    assert_eq!(job_state["last_run_id"], r2_id);
    assert_eq!(job_state["last_output_path"], r2_path);

    // 2) Recycle bin state persists across daemon restart.
    s.h2(&["server", "restart"]);
    s.json(&["server", "status"]);
    let bin_after_restart = s.json(&["cron", "runs", &job_id, "--trash"]);
    assert_eq!(bin_after_restart["runs"].as_array().unwrap().len(), 1);
    assert_eq!(bin_after_restart["runs"][0]["run_id"], r3_id);

    // 3) Restore r3 back to active history; job summary syncs back to r3.
    let restored = s.json(&["cron", "run-restore", &r3_id]);
    assert_eq!(restored["count"], 1, "{restored}");
    assert_eq!(restored["trashed_count"], 0, "{restored}");
    assert_eq!(s.json(&["cron", "runs", &job_id])["runs"].as_array().unwrap().len(), 3);
    assert_eq!(s.json(&["cron", "get", &job_id])["last_run_id"], r3_id);

    // 4) Purging a non-trashed run without --force is rejected.
    let (code, _) = s.err(&["cron", "run-purge", &r1_id]);
    assert_ne!(code, 0);

    // 5) Batch-trash all finished runs for the job, then verify job summary cleared.
    let batch_trash = s.json(&["cron", "run-trash", "--job", &job_id]);
    assert_eq!(batch_trash["count"], 3, "{batch_trash}");
    assert_eq!(batch_trash["trashed_count"], 3, "{batch_trash}");
    assert_eq!(s.json(&["cron", "runs", &job_id])["runs"].as_array().unwrap().len(), 0);
    let job_cleared = s.json(&["cron", "get", &job_id]);
    assert!(job_cleared.get("last_run_id").is_none() || job_cleared["last_run_id"].is_null());

    // 6) Permanently delete r1 from recycle bin: removes record AND its .md output file.
    let purged = s.json(&["cron", "run-purge", &r1_id]);
    assert_eq!(purged["count"], 1, "{purged}");
    assert_eq!(purged["deleted_files"], 1, "{purged}");
    assert_eq!(purged["trashed_count"], 2, "{purged}");
    assert!(!std::path::Path::new(&r1_path).exists(), "purged run output file must be removed");
    let (out_code, _) = s.err(&["cron", "output", &r1_id]);
    assert_eq!(out_code, 3);

    // 7) Restore r3, then empty remaining recycle bin (r2) and confirm only r2 file is removed.
    s.json(&["cron", "run-restore", &r3_id]);
    let emptied = s.json(&["cron", "runs-empty-trash", "--job", &job_id]);
    assert_eq!(emptied["count"], 1, "{emptied}");
    assert_eq!(emptied["deleted_files"], 1, "{emptied}");
    assert_eq!(emptied["trashed_count"], 0, "{emptied}");
    assert!(!std::path::Path::new(&r2_path).exists(), "emptied run output file must be removed");
    assert!(std::path::Path::new(&r3_path).exists(), "restored run output file must stay intact");
    let final_active = s.json(&["cron", "runs", &job_id]);
    assert_eq!(final_active["runs"].as_array().unwrap().len(), 1);
    assert_eq!(final_active["runs"][0]["run_id"], r3_id);

    // 8) Running execution cannot be moved to recycle bin.
    let slow =
        s.json(&["cron", "create", "every 1h", "--name", "slow-trash-guard", "--kind", "cli", "--line", "sleep 20"]);
    let slow_id = slow["id"].as_str().unwrap().to_string();
    let live_run = s.json(&["cron", "run", &slow_id])["run"]["run_id"].as_str().unwrap().to_string();
    wait_until("slow job running", || s.json(&["cron", "get", &slow_id])["running"] == true);
    let (busy_code, _) = s.err(&["cron", "run-trash", &live_run]);
    assert_ne!(busy_code, 0, "must refuse trashing an actively running execution");
    s.json(&["cron", "cancel", &slow_id]);
}

#[test]
fn cron_supports_manual_schedule_unique_numbers_and_agent_orchestration_modes() {
    let s = Session::new();
    let spec = fake_acp_spec();

    // 1) Create manual-only tasks (Chinese & English) and a timed task; verify unique monotonic task numbers (`seq`).
    let t1 = s.json(&[
        "cron",
        "create",
        "手动执行",
        "collect repo metrics",
        "--name",
        "manual-metrics",
        "--kind",
        "acp",
        "--agent",
        &spec,
    ]);
    assert_eq!(t1["seq"], 1, "{t1}");
    assert_eq!(t1["schedule"]["kind"], "manual", "{t1}");
    assert!(t1.get("next_run_at_ms").is_none() || t1["next_run_at_ms"].is_null(), "{t1}");
    assert_eq!(t1["enabled"], true);
    assert_eq!(t1["state"], "scheduled");

    let t2 = s.json(&[
        "cron",
        "create",
        "manual",
        "deep security audit",
        "--name",
        "manual-audit",
        "--kind",
        "acp",
        "--agent",
        &spec,
    ]);
    assert_eq!(t2["seq"], 2, "{t2}");
    assert_eq!(t2["schedule"]["kind"], "manual");

    let t3 = s.json(&[
        "cron",
        "create",
        "every 1h",
        "hourly digest",
        "--name",
        "hourly-digest",
        "--kind",
        "acp",
        "--agent",
        &spec,
    ]);
    assert_eq!(t3["seq"], 3, "{t3}");

    // Background tick must NEVER auto-fire manual tasks.
    let tick_res = s.json(&["cron", "tick", "--wait"]);
    assert!(tick_res["dispatched"].as_array().unwrap().is_empty(), "manual jobs must not auto-fire: {tick_res}");

    // Tasks can be resolved by `#N`, `N`, and `任务N`.
    assert_eq!(s.json(&["cron", "get", "#1"])["name"], "manual-metrics");
    assert_eq!(s.json(&["cron", "get", "2"])["name"], "manual-audit");
    assert_eq!(s.json(&["cron", "get", "任务3"])["name"], "hourly-digest");

    // Switching a timed task (#3) to manual clears `next_run_at_ms`, and pause/resume on a manual task works cleanly.
    let edited_manual = s.json(&["cron", "edit", "#3", "--schedule", "手动执行"]);
    assert_eq!(edited_manual["schedule"]["kind"], "manual");
    assert!(edited_manual.get("next_run_at_ms").is_none() || edited_manual["next_run_at_ms"].is_null());
    let paused = s.json(&["cron", "pause", "#3"]);
    assert_eq!(paused["state"], "paused");
    let resumed = s.json(&["cron", "resume", "#3"]);
    assert_eq!(resumed["state"], "scheduled");
    assert!(resumed.get("next_run_at_ms").is_none() || resumed["next_run_at_ms"].is_null());

    // Deleting #3 and restarting server preserves monotonic numbering (next created task gets seq=4, never reusing 3!).
    s.json(&["cron", "rm", "#3"]);
    s.h2(&["server", "restart"]);
    s.json(&["server", "status"]);
    let t4 = s.json(&[
        "cron",
        "create",
        "manual",
        "post-restart task",
        "--name",
        "after-restart",
        "--kind",
        "acp",
        "--agent",
        &spec,
    ]);
    assert_eq!(t4["seq"], 4, "task number must stay monotonically unique across deletion & restart: {t4}");

    // 2) Dispatch into an existing live Agent via `--mode current --target <a*>`: keeps target Agent alive & captures output.
    let live_agent = run_fake(&s, &[]);
    let cur_run = s.json(&["cron", "run", "#1", "--mode", "current", "--target", &live_agent, "--wait"]);
    assert_eq!(cur_run["execution_mode"], "current", "{cur_run}");
    assert_eq!(cur_run["run"]["status"], "completed", "{cur_run}");
    assert_eq!(cur_run["run"]["target"], live_agent, "{cur_run}");
    assert_eq!(cur_run["run"]["job_seq"], 1, "{cur_run}");
    assert!(cur_run["output"].as_str().unwrap().contains("collect repo metrics"), "{cur_run}");
    assert!(cur_run["output"].as_str().unwrap().contains("[Task #1: manual-metrics"), "{cur_run}");

    // 3) Agent-side multi-task orchestration via MCP `h2_cron`:
    //    - Default (omitting `mode`) runs inline in current Agent (`execution_mode: "current"`, `inline: true`) and returns prompt.
    let inline_prompt = format!(
        "MCP_CALL:h2_cron:{}",
        json!({
            "action": "run",
            "job": "#1",
            "prompt": "focus on perf"
        })
    );
    s.json(&["send", "--wait", &live_agent, &inline_prompt]);
    let inline_hist = s.json(&["read", "--lines", "120", &live_agent])["text"].as_str().unwrap().to_string();
    assert!(inline_hist.contains("\"execution_mode\": \"current\""), "{inline_hist}");
    assert!(inline_hist.contains("\"inline\": true"), "{inline_hist}");
    assert!(inline_hist.contains("collect repo metrics"), "{inline_hist}");
    assert!(inline_hist.contains("focus on perf"), "{inline_hist}");

    //    - Explicit `mode: "new"` spawns a brand-new Agent (`target != live_agent`) and runs `#2` in isolation.
    let new_agent_prompt = format!(
        "MCP_CALL:h2_cron:{}",
        json!({
            "action": "run",
            "job": "#2",
            "mode": "new",
            "wait": true
        })
    );
    s.json(&["send", "--wait", &live_agent, &new_agent_prompt]);
    let new_hist = s.json(&["read", "--lines", "120", &live_agent])["text"].as_str().unwrap().to_string();
    assert!(new_hist.contains("\"execution_mode\": \"new\""), "{new_hist}");
    assert!(new_hist.contains("deep security audit"), "{new_hist}");
    let t2_runs = s.json(&["cron", "runs", "#2"]);
    let spawned_target = t2_runs["runs"][0]["target"].as_str().unwrap();
    assert_ne!(spawned_target, live_agent, "mode=new must spawn a separate Agent");
}

#[test]
fn cron_run_current_handles_machine_prefixed_target_and_trash_closes_agent() {
    let s = Session::new();
    let spec = fake_acp_spec();

    // 1) Machine-qualified target (`ubuntu-wsl/a*`) passed to `--mode current --target` resolves local live agent cleanly.
    let job = s.json(&[
        "cron",
        "create",
        "手动执行",
        "check remote target dispatch",
        "--name",
        "prefixed-current",
        "--kind",
        "acp",
        "--agent",
        &spec,
        "--reuse-session",
    ]);
    let job_id = job["id"].as_str().unwrap().to_string();

    let live_agent = run_fake(&s, &[]);
    let prefixed_target = format!("ubuntu-wsl/{live_agent}");
    let cur_run = s.json(&["cron", "run", &job_id, "--mode", "current", "--target", &prefixed_target, "--wait"]);
    assert_eq!(cur_run["execution_mode"], "current", "{cur_run}");
    assert_eq!(cur_run["run"]["status"], "completed", "{cur_run}");
    assert_eq!(cur_run["run"]["target"], live_agent, "{cur_run}");
    assert!(cur_run["output"].as_str().unwrap().contains("check remote target dispatch"), "{cur_run}");

    // 2) Run in a fresh kept/warm session so the cron-spawned agent stays live after completion.
    let warm_run = s.json(&["cron", "run", &job_id, "--wait"]);
    assert_eq!(warm_run["run"]["status"], "completed", "{warm_run}");
    let warm_run_id = warm_run["run"]["run_id"].as_str().unwrap().to_string();
    let warm_agent = warm_run["run"]["target"].as_str().unwrap().to_string();
    assert_ne!(warm_agent, live_agent);
    let ls_before = s.json(&["ls"]);
    assert!(
        ls_before["agents"].as_array().unwrap().iter().any(|a| a["address"] == warm_agent),
        "warm session agent {warm_agent} should stay live before deleting run history: {ls_before}"
    );
    assert_eq!(s.json(&["cron", "get", &job_id])["warm_target"], warm_agent);

    // 3) Deleting the execution history (`run-trash`) synchronously closes the associated agent and clears `warm_target`.
    let trashed = s.json(&["cron", "run-trash", &warm_run_id]);
    assert_eq!(trashed["count"], 1, "{trashed}");
    assert!(
        trashed["closed_targets"].as_array().unwrap().iter().any(|t| t == &warm_agent),
        "expected {warm_agent} in closed_targets: {trashed}"
    );
    let ls_after = s.json(&["ls"]);
    assert!(
        !ls_after["agents"].as_array().unwrap().iter().any(|a| a["address"] == warm_agent),
        "agent {warm_agent} must be closed & removed after deleting run history: {ls_after}"
    );
    let job_after = s.json(&["cron", "get", &job_id]);
    assert!(
        job_after.get("warm_target").is_none() || job_after["warm_target"].is_null(),
        "warm_target should be cleared when associated agent is closed: {job_after}"
    );
}

#[test]
fn cron_create_and_edit_normalize_machine_prefixed_agent_preset() {
    let s = Session::new();

    let created = s.json(&[
        "cron",
        "create",
        "manual",
        "check prefixed preset on create",
        "--name",
        "wsl-prefixed-create",
        "--kind",
        "cli",
        "--agent",
        "ubuntu-wsl/claude",
    ]);
    assert_eq!(created["agent"], "claude", "cron create must normalize machine-prefixed preset: {created}");
    let job_id = created["id"].as_str().unwrap().to_string();

    let edited = s.json(&["cron", "edit", &job_id, "--kind", "cli", "--agent", "ubuntu-wsl/codex"]);
    assert_eq!(edited["agent"], "codex", "cron edit must normalize machine-prefixed preset: {edited}");

    // Switching ACP -> CLI with a machine-prefixed preset must persist the bare preset name.
    let edited_acp = s.json(&["cron", "edit", &job_id, "--kind", "acp", "--agent", "ubuntu-wsl/claude"]);
    assert_eq!(edited_acp["kind"], "acp");
    assert_eq!(edited_acp["agent"], "claude");

    let edited_cli = s.json(&["cron", "edit", &job_id, "--kind", "cli", "--agent", "ubuntu-wsl/claude"]);
    assert_eq!(edited_cli["kind"], "cli");
    assert_eq!(edited_cli["agent"], "claude");

    // Explicit filesystem path commands must NOT be stripped.
    let edited_path = s.json(&["cron", "edit", &job_id, "--kind", "cli", "--agent", "/usr/local/bin/claude"]);
    assert_eq!(edited_path["agent"], "/usr/local/bin/claude");
}

#[test]
fn cron_supports_explicit_local_device_alias_here_flag_and_local_prefixed_refs() {
    let s = Session::new();

    let created = s.json(&[
        "cron",
        "create",
        "manual",
        "Check local status",
        "--name",
        "local-check",
        "--kind",
        "acp",
        "--agent",
        "claude",
        "--device",
        "local",
    ]);
    let job_id = created["id"].as_str().unwrap().to_string();
    assert!(created.get("machine").is_none());

    let listed = s.json(&["cron", "ls", "--all", "--here"]);
    assert_eq!(listed["jobs"].as_array().unwrap().len(), 1);

    let listed_local = s.json(&["cron", "ls", "--all", "--on", "local"]);
    assert_eq!(listed_local["jobs"].as_array().unwrap().len(), 1);

    let got_prefixed = s.json(&["cron", "get", "local/#1"]);
    assert_eq!(got_prefixed["id"], job_id);

    let removed = s.json(&["cron", "rm", "local/#1"]);
    assert_eq!(removed["removed"], job_id);
}

#[cfg(unix)]
#[test]
fn cron_multi_device_create_list_fanout_and_prefixed_routing() {
    let rohan = Session::new();
    let mut local = Session::new();
    local.env.push(common::fake_ssh(&local, &[("rohan", &rohan)]));
    local.env.push(("H2_RECONNECT_MS".into(), "200".into()));
    local.json(&["machine", "add", "rohan"]);

    let local_job = local.json(&[
        "cron",
        "create",
        "manual",
        "Run on local",
        "--name",
        "local-task",
        "--kind",
        "acp",
        "--agent",
        "claude",
        "--on",
        "local",
    ]);
    assert!(local_job.get("machine").is_none());

    let remote_job = local.json(&[
        "cron",
        "create",
        "manual",
        "Run on rohan",
        "--name",
        "remote-task",
        "--kind",
        "acp",
        "--agent",
        "codex",
        "--device",
        "rohan",
    ]);
    assert_eq!(remote_job["machine"], "rohan");
    assert_eq!(remote_job["agent"], "codex", "remote cron reply must not prefix agent preset");
    let remote_id = remote_job["id"].as_str().unwrap().to_string();

    // Aggregated `h2 cron ls --all` returns both local and remote jobs + per-device status summary.
    let agg = local.json(&["cron", "ls", "--all"]);
    let jobs = agg["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 2, "expected jobs from both local and rohan: {agg}");
    assert!(jobs.iter().any(|j| j["name"] == "local-task" && j.get("machine").is_none()));
    assert!(jobs.iter().any(|j| j["name"] == "remote-task" && j["machine"] == "rohan"));
    let machines = agg["machines"].as_array().unwrap();
    assert_eq!(machines.len(), 2, "expected 2 device statuses: {agg}");
    assert!(machines.iter().any(|m| m.get("name").is_none() && m["online"] == true && m["job_count"] == 1));
    assert!(machines.iter().any(|m| m["name"] == "rohan" && m["online"] == true && m["job_count"] == 1));

    // `--here` lists only local tasks.
    let here = local.json(&["cron", "ls", "--all", "--here"]);
    assert_eq!(here["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(here["jobs"][0]["name"], "local-task");

    // Machine-qualified task ref `rohan/#1` routes to rohan directly without `--on`.
    let got_remote = local.json(&["cron", "get", "rohan/#1"]);
    assert_eq!(got_remote["id"], remote_id);
    assert_eq!(got_remote["machine"], "rohan");

    // Remove remote task via `rohan/#1` and verify local task stays intact.
    let rm_remote = local.json(&["cron", "rm", "rohan/#1"]);
    assert_eq!(rm_remote["removed"], remote_id);
    let after = local.json(&["cron", "ls", "--all"]);
    assert_eq!(after["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(after["jobs"][0]["name"], "local-task");
}
