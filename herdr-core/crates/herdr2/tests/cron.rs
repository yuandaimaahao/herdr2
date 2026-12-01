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
    let edited = s.json(&[
        "cron",
        "edit",
        &job_id,
        "--schedule",
        "工作日 9:00-18:00 每2小时",
        "--model",
        "",
        "--effort",
        "",
    ]);
    assert_eq!(edited["schedule"]["expr"], "0 9-18/2 * * 1-5");
    assert_eq!(edited["schedule"]["display"], "工作日 9:00-18:00 每2小时");
    assert!(edited.get("model").is_none() || edited["model"].is_null());
    assert!(edited.get("effort").is_none() || edited["effort"].is_null());

    // 3) `cron optimize-schedule` returns deterministic canonical schedule & nextRunAt even without Core AI.
    let opt = s.json(&["cron", "optimize-schedule", "--lang", "zh-CN", "--", "每天早上9点半"]);
    assert_eq!(opt["schedule"], "30 9 * * *");
    assert!(opt["nextRunAt"].as_str().is_some(), "{opt}");
}
