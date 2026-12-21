use super::*;
use serde_json::json;
use std::io::Write;
use std::process::Stdio;

fn main_call(s: &Session, caller: &str, args: Value, success: bool) -> Value {
    let mut child = s
        .cmd()
        .args(["mcp", "--profile", "pair-main"])
        .env("H2_AGENT_ID", caller)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"h2_pair","arguments":args}});
    writeln!(child.stdin.take().unwrap(), "{req}").unwrap();
    let out = child.wait_with_output().unwrap();
    let response: Value = serde_json::from_slice(&out.stdout).unwrap();
    let result = &response["result"];
    assert_eq!(result["isError"] == true, !success, "{response}");
    if !success {
        return Value::Null;
    }
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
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
        [("task_rev", json!(1)), ("dispatch_id", json!("old")), ("reply_to", json!("p1")), ("main", json!(&main))]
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
import json, os, pathlib, subprocess, sys, time
arg, = [a for a in sys.argv if a.startswith("--mcp-config=")]
config = json.loads(arg.split("=", 1)[1])["mcpServers"]["herdr2_pair"]
key = os.getenv("H2_PAIR_RECEIPT_KEY")
assert not key or key not in arg
request = json.dumps({"jsonrpc":"2.0","method":"tools/list","id":1}) + "\n"
reply = subprocess.run([config["command"], *config["args"]],input=request,text=True,capture_output=True,check=True)
tools = [t["name"] for t in json.loads(reply.stdout)["result"]["tools"]]
out = pathlib.Path(__file__).with_name(os.getenv("H2_PAIR_ROLE","main")+".json")
out.with_suffix(".tmp").write_text(json.dumps(tools))
out.with_suffix(".tmp").replace(out)
time.sleep(60)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    let tools = |role: &str| {
        let path = bin.with_file_name(format!("{role}.json"));
        wait_until("MCP tools list", || path.exists());
        serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap()
    };
    assert_eq!(tools("main"), json!(["h2_pair"]));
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
    assert_eq!(
        tools("sub"),
        json!([
            "pair_task",
            "pair_progress",
            "pair_ask",
            "pair_propose",
            "pair_blocked",
            "pair_ack",
            "pair_inbox",
            "pair_finish"
        ])
    );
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
