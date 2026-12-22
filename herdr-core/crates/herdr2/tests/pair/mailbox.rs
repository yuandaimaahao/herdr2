use super::*;
use serde_json::json;

fn main_call(s: &Session, caller: &str, args: Value, success: bool) -> Value {
    let action = args["action"].as_str().expect("pair action");
    let mut cli: Vec<String> = vec!["--json".into(), "pair".into(), action.into()];
    macro_rules! push {
        ($flag:expr, $value:expr) => {{
            cli.push($flag.into());
            cli.push($value.into());
        }};
    }
    let mut trailing: Option<String> = None;
    match action {
        "dispatch" => {
            let main = args.get("main").and_then(Value::as_str).unwrap_or(caller);
            push!("--main", main);
            if args.get("wait") == Some(&Value::Bool(false)) {
                cli.push("--no-wait".into());
            }
            if args.get("compact") == Some(&Value::Bool(true)) {
                cli.push("--compact".into());
            }
            if let Some(sync) = args.get("sync_context").and_then(Value::as_bool) {
                push!("--sync-context", if sync { "true" } else { "false" });
            }
            if args.get("strict_files") == Some(&Value::Bool(true)) {
                cli.push("--strict-files".into());
            }
            if let Some(files) = args.get("files_hint").and_then(Value::as_array) {
                for file in files.iter().filter_map(Value::as_str) {
                    push!("--files", file);
                }
            }
            if let Some(verify) = args.get("verify_cmd").and_then(Value::as_str) {
                push!("--verify", verify);
            }
            trailing = args.get("task").and_then(Value::as_str).map(str::to_owned);
        }
        "wait" => {
            push!("--id", args["dispatch_id"].as_str().unwrap());
            if let Some(after) = args.get("after").and_then(Value::as_u64) {
                push!("--after", &after.to_string());
            }
            if let Some(timeout) = args.get("timeout").and_then(Value::as_u64) {
                push!("--timeout", &timeout.to_string());
            }
            if args.get("until_settled") == Some(&Value::Bool(true)) {
                cli.push("--until-settled".into());
            }
            if args.get("wake_on_progress") == Some(&Value::Bool(true)) {
                cli.push("--wake-on-progress".into());
            }
        }
        "inbox" => {
            push!("--id", args["dispatch_id"].as_str().unwrap());
            if let Some(after) = args.get("after").and_then(Value::as_u64) {
                push!("--after", &after.to_string());
            }
        }
        "reply" => {
            let main = args.get("main").and_then(Value::as_str).unwrap_or(caller);
            push!("--main", main);
            push!("--id", args["dispatch_id"].as_str().unwrap());
            push!("--task-rev", &args["task_rev"].as_u64().unwrap().to_string());
            push!("--reply-to", args["reply_to"].as_str().unwrap());
            if let Some(selected) = args.get("selected").and_then(Value::as_str) {
                push!("--selected", selected);
            }
            trailing = args.get("text").and_then(Value::as_str).map(str::to_owned);
        }
        "resume" => {
            push!("--id", args["dispatch_id"].as_str().unwrap());
            push!("--task-rev", &args["task_rev"].as_u64().unwrap().to_string());
        }
        "acknowledge" => {
            push!("--notice-id", args["notice_id"].as_str().unwrap());
        }
        "status" | "plan" => {
            if let Some(main) = args.get("main").and_then(Value::as_str) {
                push!("--main", main);
            }
            if args.get("compact") == Some(&Value::Bool(true)) || action == "plan" {
                cli.push("--compact".into());
            }
        }
        "result" => {
            if let Some(main) = args.get("main").and_then(Value::as_str) {
                push!("--main", main);
            }
            push!("--id", args["dispatch_id"].as_str().unwrap());
            if let Some(section) = args.get("section").and_then(Value::as_str) {
                push!("--section", section);
            }
        }
        "bind" => {
            let main = args.get("main").and_then(Value::as_str).unwrap_or(caller);
            push!("--main", main);
            if let Some(agent) = args.get("agent").and_then(Value::as_str) {
                push!("--agent", agent);
            }
            if let Some(kind) = args.get("kind").and_then(Value::as_str) {
                push!("--kind", kind);
            }
            if let Some(sandbox) = args.get("sandbox").and_then(Value::as_bool) {
                push!("--sandbox", if sandbox { "true" } else { "false" });
            }
            if let Some(sync) = args.get("auto_sync_context").and_then(Value::as_bool) {
                push!("--auto-sync-context", if sync { "true" } else { "false" });
            }
        }
        other => panic!("unsupported pair CLI mapping for {other:?}"),
    }
    if let Some(task) = trailing {
        cli.push("--".into());
        cli.push(task);
    }
    let out = s.cmd().env("H2_AGENT_ID", caller).args(&cli).output().unwrap();
    let ok = out.status.success();
    assert_eq!(
        ok,
        success,
        "h2 {} failed/succeeded unexpectedly (status={}): stdout={} stderr={}",
        cli.join(" "),
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !success {
        return Value::Null;
    }
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("bad pair CLI JSON ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn setup() -> (Session, String) {
    setup_delivery(false)
}

fn setup_delivery(commits: bool) -> (Session, String) {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("dialogue");
    init_git_repo(&repo);
    if commits {
        assert!(
            Command::new("git")
                .args(["config", "--unset", "herdr2.pairDelivery"])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
    }
    let main = run_fake(&s, &["--keep", "--cwd", repo.to_str().unwrap(), "--prompt", "ready"]);
    wait_until("ready", || get(&s, &main)["turn"] == 1);
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    (s, main)
}

#[test]
fn pair_mcp_dialogue_wait_reply_finish_and_restart() {
    let (s, main) = setup();
    let d = main_call(
        &s,
        &main,
        json!({"action":"dispatch","wait":false,"task":"PAIR_DIALOGUE","sync_context":false}),
        true,
    );
    let id = d["dispatchId"].as_str().unwrap();
    let mut page = main_call(&s, &main, json!({"action":"wait","dispatch_id":id,"timeout":10}), true);
    assert_eq!(page["messages"][0]["kind"], "progress", "{page}");
    if page["cursor"] == 1 {
        page = main_call(&s, &main, json!({"action":"wait","dispatch_id":id,"after":1,"timeout":10}), true);
    }
    assert_eq!(page["pending"], json!(["q1"]), "{page}");
    let reply = json!({"action":"reply","dispatch_id":id,"task_rev":0,"reply_to":"q1","text":"Keep v1"});
    for (name, value) in
        [("task_rev", json!(1)), ("dispatch_id", json!("old")), ("reply_to", json!("p1")), ("main", json!("a_other"))]
    {
        let mut invalid = reply.clone();
        invalid[name] = value;
        main_call(&s, &main, invalid, false);
    }
    let decision = main_call(&s, &main, reply.clone(), true);
    assert_eq!(decision["cursor"], 3);
    wait_until("settled", || s.json(&["pair", "status", "--main", &main])["binding"]["activeDispatchId"].is_null());
    let result = s.json(&["pair", "result", "--main", &main, "--id", id]);
    assert_eq!(result["acceptance"]["receipt"]["state"], "received", "{result}");
    main_call(&s, &main, reply, false);
    for restart in [false, true] {
        if restart {
            s.json(&["server", "restart"]);
        }
        let inbox = main_call(&s, &main, json!({"action":"inbox","dispatch_id":id}), true);
        assert_eq!(inbox["messages"].as_array().unwrap().len(), 3);
        assert_eq!(inbox["messages"][2]["replyTo"], "q1");
        assert_eq!(inbox["pending"], json!([]));
    }
}

#[test]
fn synchronous_worker_cannot_wait_for_main() {
    let (s, main) = setup();
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "PAIR_SYNC_ASK"]);
    assert_eq!(d["workerCheck"]["summary"], "dialogue verified", "{d}");
}

#[test]
fn cli_wait_timeout_is_read_only() {
    let (s, main) = setup();
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "--no-wait", "HOLD"]);
    let id = d["dispatchId"].as_str().unwrap();
    let out = s
        .cmd()
        .env("H2_AGENT_ID", &main)
        .args(["--json", "pair", "wait", "--id", id, "--timeout", "0"])
        .output()
        .unwrap();
    let page: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(page["timedOut"], true, "{page}");
    assert_eq!(page["cursor"], 0);
    assert_eq!(page["status"], "dispatching");
}

#[test]
fn cli_round_trip_without_mcp_uses_same_journal_and_rejects_identity_override() {
    let s = Session::new();
    configure_fake_preset(&s);
    let config = s.root.join("config/herdr2/config.toml");
    std::fs::write(&config, format!("inject_mcp = false\n{}", std::fs::read_to_string(&config).unwrap())).unwrap();
    let repo = s.root.join("cli-dialogue");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--cwd", repo.to_str().unwrap(), "--prompt", "ready"]);
    wait_until("main ready", || get(&s, &main)["turn"] == 1);
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let script = s.root.join("worker_mail.py");
    std::fs::write(&script,r#"
import os,json,subprocess
identity=json.JSONDecoder().raw_decode(os.environ["H2_TEST_PROMPT"].rsplit("Use identity ",1)[1])[0]
def send(action,ok=True,**extra):
    body={k:identity[k] for k in ("taskId","dispatchId","taskRev","bindingEpoch")}
    body.update(action=action,**extra)
    r=subprocess.run([os.environ["H2_BIN"],"--json","pair","worker"],input=json.dumps(body),text=True,capture_output=True)
    assert (r.returncode==0)==ok
    assert os.environ["H2_PAIR_RECEIPT_KEY"] not in r.stdout+r.stderr
    if ok:return json.loads(r.stdout)
send("task",False,caller="a99")
ask=send("ask",messageId="q",text="Which interface?")
reply=send("inbox",after=ask["cursor"])
assert reply["messages"][0]["text"]=="v1"
report=dict(identity,changed=False,workerCheck=dict(status="passed",summary="CLI verified"))
subprocess.run([os.environ["H2_BIN"],"pair","receipt"],input=json.dumps(report),text=True,capture_output=True,check=True)
print("verified")
"#).unwrap();
    let cmd = format!("SH:python3 {}", script.display());
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "--no-wait", &cmd]);
    let id = d["dispatchId"].as_str().unwrap();
    let cli = |args: &[&str]| {
        let out = s.cmd().env("H2_AGENT_ID", &main).args(["--json", "pair"]).args(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(cli(&["wait", "--id", id])["pending"], json!(["q"]));
    let status = cli(&["status", "--compact"]);
    assert_eq!(status["binding"]["mailbox"]["pending"], json!(["q"]));
    assert!(!status.to_string().contains("Which interface?"));
    assert_eq!(cli(&["reply", "--id", id, "--task-rev", "0", "--reply-to", "q", "v1"])["cursor"], 2);
    wait_until("settled CLI worker", || cli(&["status", "--compact"])["binding"]["activeDispatchId"].is_null());
    assert_eq!(cli(&["inbox", "--id", id, "--after", "1"])["messages"][0]["kind"], "decision");
    assert_eq!(cli(&["result", "--id", id])["workerCheck"]["summary"], "CLI verified");
}

#[test]
fn managed_cli_launch_starts_role_specific_stdio_servers() {
    use std::os::unix::fs::PermissionsExt;
    let s = Session::new();
    let repo = s.root.join("cli-profile");
    init_git_repo(&repo);
    let bin = s.root.join("mock-cli-bin/claude");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::write(
        &bin,
        r#"#!/usr/bin/env python3
import json, os, pathlib, sys, time
argv = sys.argv[1:]
role = os.getenv("H2_PAIR_ROLE", "main")
payload = {
    "role": role,
    "argv": argv,
    "has_mcp_config": any(a == "--mcp-config" or a.startswith("--mcp-config=") or "herdr2_pair" in a for a in argv),
    "receipt_key_in_argv": bool(os.getenv("H2_PAIR_RECEIPT_KEY") and os.getenv("H2_PAIR_RECEIPT_KEY") in " ".join(argv)),
    "has_h2_bin": bool(os.getenv("H2_BIN")),
    "has_pair_main": bool(os.getenv("H2_PAIR_MAIN")),
    "has_terminal_id": bool(os.getenv("H2_TERMINAL_ID")),
}
out = pathlib.Path(__file__).with_name(role + ".json")
out.with_suffix(".tmp").write_text(json.dumps(payload))
out.with_suffix(".tmp").replace(out)
time.sleep(60)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let launch = |role: &str| {
        let path = bin.with_file_name(format!("{role}.json"));
        wait_until("CLI launch record", || path.exists());
        serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap()
    };
    let main_launch = launch("main");
    assert_eq!(main_launch["has_mcp_config"], false, "{main_launch}");
    assert_eq!(main_launch["has_terminal_id"], true, "{main_launch}");
    s.json(&[
        "pair",
        "bind",
        "--main",
        &main,
        "--kind",
        "cli",
        "--agent",
        "claude",
        "--arg",
        bin.to_str().unwrap(),
        "--sandbox",
        "false",
    ]);
    let sub_launch = launch("sub");
    assert_eq!(sub_launch["role"], "sub", "{sub_launch}");
    assert_eq!(sub_launch["has_mcp_config"], false, "{sub_launch}");
    assert_eq!(sub_launch["receipt_key_in_argv"], false, "{sub_launch}");
    assert_eq!(sub_launch["has_h2_bin"], true, "{sub_launch}");
    assert_eq!(sub_launch["has_pair_main"], true, "{sub_launch}");
    // 2.1.0 removed `h2 mcp` from the runtime: every profile fails with the stable `removed` error.
    for profile in ["default", "pair-main", "pair-worker"] {
        let out = s.h2(&["--json", "mcp", "--profile", profile]);
        assert!(!out.status.success(), "h2 mcp --profile {profile} must be removed");
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["error"]["kind"], "removed", "{err}");
    }
}

#[test]
fn paused_worker_requires_all_decisions_and_explicit_single_resume() {
    decision_pause(false);
}

#[test]
fn paused_branch_preserves_uncommitted_work_without_replaying_commands() {
    decision_pause(true);
}

fn decision_pause(commits: bool) {
    let (s, main) = setup_delivery(commits);
    let task = if commits { "SH:echo before-pause >> hello.txt\nPAIR_PAUSE" } else { "PAIR_PAUSE" };
    let dispatch = main_call(
        &s,
        &main,
        json!({"action":"dispatch","wait":false,"task":task,"sync_context":false,"strict_files":true,"files_hint":["hello.txt"]}),
        true,
    );
    let id = dispatch["dispatchId"].as_str().unwrap();
    let status = || s.json(&["pair", "status", "--main", &main])["binding"].clone();
    wait_until("paused", || status()["activeDispatchId"].is_null());
    let b = status();
    assert_eq!(b["mailbox"]["pending"], json!(["-choice", "b1"]), "{b}");
    assert_eq!(b["history"][0]["status"], "changes_requested");
    assert_eq!(b["history"][0]["paused"]["strictFiles"], true);
    assert_eq!(b["mailbox"]["canReply"], true);
    s.json(&["server", "restart"]);
    assert_eq!(status()["mailbox"]["pending"], json!(["-choice", "b1"]));
    let resume = json!({"action":"resume","dispatch_id":id,"task_rev":0});
    main_call(&s, &main, resume.clone(), false);
    main_call(&s, &main, json!({"action":"dispatch","task":"duplicate"}), false);
    let bad = json!({"action":"reply","dispatch_id":id,"task_rev":0,"reply_to":"-choice","text":"Compatibility"});
    main_call(&s, &main, bad.clone(), false);
    let mut invalid = bad;
    invalid["selected"] = json!("other");
    main_call(&s, &main, invalid, false);
    let reply = [
        "--json",
        "pair",
        "reply",
        "--main",
        &main,
        "--id",
        id,
        "--task-rev",
        "0",
        "--reply-to",
        "-choice",
        "--selected",
        "--two",
        "--",
        "-legacy",
    ];
    assert!(!s.cmd().args(reply).env("H2_PAIR_ROLE", "sub").output().unwrap().status.success());
    let out = s.cmd().args(reply).env_remove("H2_AGENT_ID").env_remove("H2_TERMINAL_ID").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    main_call(&s, &main, resume.clone(), false);
    let answer = json!({"action":"reply","dispatch_id":id,"task_rev":0,"reply_to":"b1","text":"fixture-A"});
    let page = main_call(&s, &main, answer.clone(), true);
    assert_eq!(page["canResume"], true);
    assert_eq!(page, main_call(&s, &main, answer, true));
    assert_eq!(status()["history"].as_array().unwrap().len(), 1);
    main_call(&s, &main, json!({"action":"resume","dispatch_id":id,"task_rev":1}), false);
    let next = main_call(&s, &main, resume.clone(), true);
    assert_eq!(next["taskId"], id, "{next}");
    assert_ne!(next["dispatchId"], id);
    wait_until("resumed", || status()["activeDispatchId"].is_null());
    main_call(&s, &main, resume, false);
    let b = status();
    assert_eq!(b["history"][1]["workerCheck"]["status"], "passed", "{b}");
    if commits {
        let record = &b["history"][1];
        assert_eq!(record["delivery"], "commits");
        assert_eq!(record["status"], "pending", "{record}");
        let path = std::path::Path::new(record["worktree"].as_str().unwrap()).join("hello.txt");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "initial\nbefore-pause\n");
        assert_eq!(std::fs::read_to_string(s.root.join("dialogue/hello.txt")).unwrap(), "initial\n");
    }
    assert_eq!(b["mailbox"]["decisions"], 2);
    assert_eq!(b["mailbox"]["acknowledgements"], 1);
    assert_eq!(b["mailbox"]["resumptions"], 1);
    assert_eq!(b["mailbox"]["reworkCount"], 0);
    assert_eq!(b["mailbox"]["duplicateDispatches"], 0);
    let stats = s.json(&["pair", "stats", "--main", &main, "--task-id", id]);
    assert_eq!(stats["tasks"][0]["mailbox"]["decisions"], 2, "{stats}");
}

#[test]
fn pair_mailbox_and_receipt_events_project_to_main_and_sub_symmetrically() {
    let (s, main) = setup();
    let d = main_call(
        &s,
        &main,
        json!({"action":"dispatch","wait":false,"task":"PAIR_DIALOGUE","sync_context":false}),
        true,
    );
    let id = d["dispatchId"].as_str().unwrap();
    let sub = d["subAddr"].as_str().unwrap();
    let task_id = d["taskId"].as_str().unwrap_or(id);
    let read = |session: &str| s.json(&["message", "read", "--session", session, "--json"]);
    let find = |events: &Value, kind: &str| {
        events["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["kind"] == kind)
            .cloned()
            .unwrap_or_else(|| panic!("missing {kind} in {events}"))
    };

    let mut page = main_call(&s, &main, json!({"action":"wait","dispatch_id":id,"timeout":10}), true);
    if page["cursor"] == 1 {
        page = main_call(&s, &main, json!({"action":"wait","dispatch_id":id,"after":1,"timeout":10}), true);
    }
    assert_eq!(page["pending"], json!(["q1"]), "{page}");
    let main_read = read(&main);
    let sub_read = read(sub);
    let progress = find(&main_read, "pair.progress");
    assert_eq!(progress["payload"]["dispatch_id"], id, "{progress}");
    assert_eq!(progress["payload"]["task_id"], task_id, "{progress}");
    assert_eq!(progress["payload"]["message_id"], "p1", "{progress}");
    assert_eq!(progress["payload"]["text"], "Checked interface", "{progress}");
    assert_eq!(find(&sub_read, "pair.progress")["payload"], progress["payload"]);
    let question = find(&main_read, "pair.question");
    assert_eq!(question["payload"]["message_id"], "q1", "{question}");
    assert_eq!(question["payload"]["text"], "Keep compatibility?", "{question}");
    assert_eq!(find(&sub_read, "pair.question")["payload"], question["payload"]);
    let snapshot = rpc_ok(&s, "communication.snapshot", json!({}));
    let task = snapshot["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task_id"] == task_id)
        .unwrap_or_else(|| panic!("task {task_id} missing from {snapshot}"));
    assert_eq!(task["status"], "waiting_reply", "{snapshot}");

    let reply = json!({"action":"reply","dispatch_id":id,"task_rev":0,"reply_to":"q1","text":"Keep v1"});
    let decision = main_call(&s, &main, reply, true);
    assert_eq!(decision["cursor"], 3);
    wait_until("settled", || s.json(&["pair", "status", "--main", &main])["binding"]["activeDispatchId"].is_null());
    let main_read = read(&main);
    let sub_read = read(sub);
    let decision_event = find(&main_read, "pair.decision");
    assert_eq!(decision_event["payload"]["message_id"], "reply:q1", "{decision_event}");
    assert_eq!(decision_event["payload"]["reply_to"], "q1", "{decision_event}");
    assert_eq!(decision_event["payload"]["text"], "Keep v1", "{decision_event}");
    assert_eq!(find(&sub_read, "pair.decision")["payload"], decision_event["payload"]);
    let receipt = find(&main_read, "pair.receipt");
    assert_eq!(receipt["payload"]["task_rev"], 0, "{receipt}");
    assert_eq!(receipt["payload"]["changed"], false, "{receipt}");
    assert_eq!(receipt["payload"]["worker_check"]["status"], "passed", "{receipt}");
    assert_eq!(receipt["payload"]["worker_check"]["summary"], "dialogue verified", "{receipt}");
    assert!(receipt["payload"]["digest"].as_str().is_some_and(|digest| digest.len() == 64), "{receipt}");
    assert_eq!(find(&sub_read, "pair.receipt")["payload"], receipt["payload"]);
    assert_eq!(find(&main_read, "pair.dispatched")["payload"]["dispatch_id"], id);
    assert_eq!(find(&sub_read, "pair.dispatched")["payload"]["dispatch_id"], id);
    for events in [&main_read, &sub_read] {
        let seqs: Vec<u64> =
            events["events"].as_array().unwrap().iter().map(|event| event["seq"].as_u64().unwrap()).collect();
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "seq must stay monotonic: {events}");
    }
}

fn write_wait_worker(s: &Session, name: &str) -> std::path::PathBuf {
    let path = s.root.join(name);
    std::fs::write(
        &path,
        r#"import json, os, subprocess, sys, time
raw = os.environ["H2_TEST_PROMPT"]
ident = json.JSONDecoder().raw_decode(raw.rsplit("Use identity ", 1)[1])[0]
def worker(action, **extra):
    body = {k: ident[k] for k in ("taskId", "dispatchId", "taskRev", "bindingEpoch")}
    body.update(action=action, **extra)
    r = subprocess.run([os.environ["H2_BIN"], "--json", "pair", "worker"], input=json.dumps(body), text=True, capture_output=True)
    assert r.returncode == 0, (action, r.stderr)
    return json.loads(r.stdout)
def receipt():
    rep = dict(ident, changed=False, workerCheck={"status": "passed", "summary": "wait verified"})
    r = subprocess.run([os.environ["H2_BIN"], "--json", "pair", "receipt"], input=json.dumps(rep), text=True, capture_output=True)
    assert r.returncode == 0, r.stderr
mode = sys.argv[1]
if mode == "settle":
    worker("progress", messageId="p1", text="step1")
    time.sleep(0.4)
    worker("progress", messageId="p2", text="step2")
    time.sleep(0.4)
    receipt()
elif mode == "progress_long":
    worker("progress", messageId="p1", text="step1")
    time.sleep(1.5)
    receipt()
elif mode in ("ask", "propose", "blocked"):
    worker("progress", messageId="p1", text="step1")
    time.sleep(0.2)
    if mode == "ask":
        worker("ask", messageId="q1", text="Need input")
    elif mode == "propose":
        worker("propose", messageId="pr1", text="Pick?", options=["a", "b"], recommended="a")
    else:
        worker("blocked", messageId="b1", text="Need fixture")
    time.sleep(1.0)
"#,
    )
    .unwrap();
    path
}

fn dispatch_worker_script(s: &Session, main: &str, script: &std::path::Path, mode: &str) -> String {
    let task = format!("SH:python3 {} {mode}", script.display());
    let d = main_call(s, main, json!({"action":"dispatch","wait":false,"task":task,"sync_context":false}), true);
    assert_eq!(d["status"], "dispatching", "{d}");
    d["dispatchId"].as_str().unwrap().to_owned()
}

#[test]
fn cli_wait_accepts_timeout_up_to_600_and_rejects_over_limit() {
    let (s, main) = setup();
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:true"]);
    assert_ne!(d["status"], "dispatching", "{d}");
    let id = d["dispatchId"].as_str().unwrap();
    let out = s
        .cmd()
        .env("H2_AGENT_ID", &main)
        .args(["--json", "pair", "wait", "--id", id, "--timeout", "600"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let page: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(page["timedOut"], false, "{page}");
    assert_eq!(page["status"], d["status"], "{page}");

    let bad = s
        .cmd()
        .env("H2_AGENT_ID", &main)
        .args(["--json", "pair", "wait", "--id", id, "--timeout", "601"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    let err: Value = serde_json::from_slice(&bad.stderr).unwrap();
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");

    for (action, extra) in [("inbox", json!({"untilSettled": true})), ("inbox", json!({"wakeOnProgress": true}))] {
        let mut params = json!({"caller": main, "action": action, "dispatchId": id});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let resp = rpc_raw(&s, "pair.mailbox", params);
        assert_eq!(resp["error"]["data"]["kind"], "invalid_params", "{resp}");
    }
}

#[test]
fn until_settled_ignores_progress_until_dispatch_settles() {
    let (s, main) = setup();
    let script = write_wait_worker(&s, "wait_settle.py");
    let id = dispatch_worker_script(&s, &main, &script, "settle");
    let started = std::time::Instant::now();
    let page = main_call(&s, &main, json!({"action":"wait","dispatch_id":id,"timeout":10,"until_settled":true}), true);
    assert!(!page["timedOut"].as_bool().unwrap(), "{page}");
    assert_ne!(page["status"], "dispatching", "{page}");
    assert!(started.elapsed() >= std::time::Duration::from_millis(600), "woke early on progress: {page}");
    let messages = page["messages"].as_array().unwrap();
    assert!(messages.iter().any(|m| m["messageId"] == "p1"), "{page}");
    assert!(messages.iter().any(|m| m["messageId"] == "p2"), "{page}");
}

#[test]
fn until_settled_wakes_on_worker_ask_propose_or_blocked() {
    for (mode, id, kind) in [("ask", "q1", "question"), ("propose", "pr1", "proposal"), ("blocked", "b1", "blocked")] {
        let (s, main) = setup();
        let script = write_wait_worker(&s, "wait_events.py");
        let dispatch_id = dispatch_worker_script(&s, &main, &script, mode);
        let page = main_call(
            &s,
            &main,
            json!({"action":"wait","dispatch_id":dispatch_id,"timeout":5,"until_settled":true}),
            true,
        );
        assert_eq!(page["status"], "dispatching", "{mode}: {page}");
        assert_eq!(page["pending"], json!([id]), "{mode}: {page}");
        assert!(!page["timedOut"].as_bool().unwrap(), "{mode}: {page}");
        assert!(
            page["messages"].as_array().unwrap().iter().any(|m| m["messageId"] == id && m["kind"] == kind),
            "{mode}: {page}"
        );
    }
}

#[test]
fn until_settled_with_wake_on_progress_wakes_on_progress() {
    let (s, main) = setup();
    let script = write_wait_worker(&s, "wait_progress.py");
    let id = dispatch_worker_script(&s, &main, &script, "progress_long");
    let page = main_call(
        &s,
        &main,
        json!({"action":"wait","dispatch_id":id,"timeout":5,"until_settled":true,"wake_on_progress":true}),
        true,
    );
    assert_eq!(page["status"], "dispatching", "{page}");
    assert!(!page["timedOut"].as_bool().unwrap(), "{page}");
    assert!(
        page["messages"].as_array().unwrap().iter().any(|m| m["messageId"] == "p1" && m["kind"] == "progress"),
        "{page}"
    );
}

#[test]
fn until_settled_deadline_returns_accumulated_messages() {
    let (s, main) = setup();
    let script = write_wait_worker(&s, "wait_deadline.py");
    let id = dispatch_worker_script(&s, &main, &script, "progress_long");
    let page = main_call(&s, &main, json!({"action":"wait","dispatch_id":id,"timeout":1,"until_settled":true}), true);
    assert_eq!(page["timedOut"], true, "{page}");
    assert_eq!(page["status"], "dispatching", "{page}");
    assert!(
        page["messages"].as_array().unwrap().iter().any(|m| m["messageId"] == "p1" && m["kind"] == "progress"),
        "{page}"
    );
}

#[test]
fn pair_id_primary_flag_and_dispatch_id_alias_work_across_subcommands() {
    for flag in ["--id", "--dispatch-id"] {
        let (s, main) = setup();
        let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo one > one.txt"]);
        assert_eq!(d["status"], "pending", "{flag}: {d}");
        let id = d["dispatchId"].as_str().unwrap();
        let diff = s.json(&["pair", "diff", "--main", &main, flag, id]);
        assert_eq!(diff["dispatchId"], id, "diff {flag}: {diff}");
        let preview = s.json(&["pair", "rollback", "--main", &main, flag, id, "--dry-run"]);
        assert_eq!(preview["dispatchId"], id, "rollback {flag}: {preview}");
        let rejected = s.json(&["pair", "reject", "--main", &main, flag, id]);
        assert_eq!(rejected["dispatchId"], id, "reject {flag}: {rejected}");

        let (s, main) = setup();
        let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo two > two.txt"]);
        assert_eq!(d["status"], "pending", "{flag}: {d}");
        let id = d["dispatchId"].as_str().unwrap();
        let candidate = d["candidate"]["commit"].as_str().unwrap();
        let merged = s.json(&["pair", "merge", "--main", &main, flag, id, "--candidate", candidate]);
        assert_eq!(merged["merged"], true, "merge {flag}: {merged}");
        assert_eq!(merged["dispatchId"], id, "merge {flag}: {merged}");
    }
}

fn write_task_bridge_worker(s: &Session, name: &str) -> std::path::PathBuf {
    let path = s.root.join(name);
    std::fs::write(
        &path,
        r#"import json, os, pathlib, subprocess, sys, time
raw = os.environ["H2_TEST_PROMPT"]
ident = json.JSONDecoder().raw_decode(raw.rsplit("Use identity ", 1)[1])[0]
mode = sys.argv[1]
result_path = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 and sys.argv[2] else None
session = os.environ.get("H2_AGENT_ID") or os.environ.get("H2_TERMINAL_ID")
def h2(*args, stdin=None):
    return subprocess.run([os.environ["H2_BIN"], "--json", *args], input=stdin, text=True, capture_output=True)
def task_update(status, version, payload):
    args = ["task", "update", "--session", session, "--id", ident["taskId"],
            "--version", str(version), "--status", status, "--body", json.dumps(payload)]
    r = h2(*args)
    assert r.returncode == 0, (args, r.stdout, r.stderr)
    return json.loads(r.stdout)
def receipt(task_rev=None):
    rep = dict(ident, changed=False, workerCheck={"status": "passed", "summary": "task bridge verified"})
    if task_rev is not None:
        rep["taskRev"] = task_rev
    r = h2("pair", "receipt", stdin=json.dumps(rep))
    assert r.returncode == 0, r.stderr
if mode == "progress":
    time.sleep(0.5)
    task_update("progress", 0, {"summary": "step from task update"})
    time.sleep(1.2)
    receipt()
elif mode == "ack_blocked":
    task_update("acknowledged", 0, {"summary": "worker acked"})
    time.sleep(0.2)
    task_update("blocked", 0, {"reason": "Need fixture"})
    time.sleep(1.2)
elif mode == "steer":
    marker = pathlib.Path(sys.argv[3])
    deadline = time.time() + 8
    while not marker.exists() and time.time() < deadline:
        time.sleep(0.05)
    res = task_update("progress", 1, {"summary": "after steer"})
    if result_path:
        result_path.write_text(json.dumps(res))
    time.sleep(0.2)
    receipt(task_rev=1)
"#,
    )
    .unwrap();
    path
}

#[test]
fn task_update_ack_progress_blocked_bridge_into_pair_mailbox_and_wake_wait() {
    // Progress wakes `wait --until-settled --wake-on-progress` before the worker settles.
    let (s, main) = setup();
    let script = write_task_bridge_worker(&s, "task_bridge.py");
    let task = format!("SH:python3 {} progress", script.display());
    let d = main_call(&s, &main, json!({"action":"dispatch","wait":false,"task":task,"sync_context":false}), true);
    let id = d["dispatchId"].as_str().unwrap();
    let page = main_call(
        &s,
        &main,
        json!({"action":"wait","dispatch_id":id,"timeout":5,"until_settled":true,"wake_on_progress":true}),
        true,
    );
    assert_eq!(page["status"], "dispatching", "{page}");
    assert!(!page["timedOut"].as_bool().unwrap(), "{page}");
    let progress = page["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["kind"] == "progress")
        .cloned()
        .unwrap_or_else(|| panic!("missing bridged progress: {page}"));
    assert_eq!(progress["text"], "step from task update", "{progress}");
    wait_until("progress dispatch settled", || {
        s.json(&["pair", "status", "--main", &main])["binding"]["activeDispatchId"].is_null()
    });

    // Acknowledged and blocked bridge into inbox; async blocked wakes settlement wait.
    let (s, main) = setup();
    let script = write_task_bridge_worker(&s, "task_bridge.py");
    let task = format!("SH:python3 {} ack_blocked", script.display());
    let d = main_call(&s, &main, json!({"action":"dispatch","wait":false,"task":task,"sync_context":false}), true);
    let id = d["dispatchId"].as_str().unwrap();
    let page = main_call(&s, &main, json!({"action":"wait","dispatch_id":id,"timeout":5,"until_settled":true}), true);
    assert_eq!(page["status"], "dispatching", "{page}");
    assert!(!page["timedOut"].as_bool().unwrap(), "{page}");
    assert_eq!(page["pending"], json!(["tu-blocked-2"]), "{page}");
    let messages = page["messages"].as_array().unwrap();
    assert!(messages.iter().any(|m| m["kind"] == "ack" && m["text"] == "worker acked"), "{page}");
    assert!(messages.iter().any(|m| m["kind"] == "blocked" && m["text"] == "Need fixture"), "{page}");
    let inbox = main_call(&s, &main, json!({"action":"inbox","dispatch_id":id}), true);
    assert!(inbox["messages"].as_array().unwrap().iter().any(|m| m["messageId"] == "tu-blocked-2"), "{inbox}");
}

#[test]
fn pair_steer_syncs_communication_task_version_for_followup_task_update() {
    let (s, main) = setup();
    let script = write_task_bridge_worker(&s, "task_bridge.py");
    let marker = s.root.join("steer-synced");
    let result = s.root.join("task-update-result.json");
    let task = format!(
        "SH:python3 {} steer {} {}",
        script.display(),
        shell_quote(result.to_str().unwrap()),
        shell_quote(marker.to_str().unwrap())
    );
    let d = main_call(&s, &main, json!({"action":"dispatch","wait":false,"task":task,"sync_context":false}), true);
    let id = d["dispatchId"].as_str().unwrap().to_owned();
    let sub = d["subAddr"].as_str().unwrap().to_owned();
    let task_id = d["taskId"].as_str().unwrap().to_owned();
    wait_until("worker mid-turn", || get(&s, &sub)["status"]["state"] == "working");
    let steer =
        s.json(&["pair", "steer", "--main", &main, "--id", &id, "--no-interrupt", "keep the existing API contract"]);
    assert_eq!(steer["delivered"], true, "{steer}");
    let snapshot = rpc_ok(&s, "communication.snapshot", json!({}));
    let mirrored = snapshot["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["task_id"] == task_id)
        .unwrap_or_else(|| panic!("task {task_id} missing: {snapshot}"));
    assert_eq!(mirrored["task_version"], 1, "{mirrored}");
    std::fs::write(&marker, "").unwrap();
    wait_until("task update version 1 result", || result.exists());
    let updated: Value = serde_json::from_slice(&std::fs::read(&result).unwrap()).unwrap();
    assert_eq!(updated["task_version"], 1, "{updated}");
    assert_eq!(updated["status"], "progress", "{updated}");
    wait_until("steered dispatch settled", || {
        s.json(&["pair", "status", "--main", &main])["binding"]["activeDispatchId"].is_null()
    });
    let inbox = main_call(&s, &main, json!({"action":"inbox","dispatch_id":id}), true);
    assert!(
        inbox["messages"].as_array().unwrap().iter().any(|m| m["kind"] == "progress" && m["text"] == "after steer"),
        "{inbox}"
    );
}
