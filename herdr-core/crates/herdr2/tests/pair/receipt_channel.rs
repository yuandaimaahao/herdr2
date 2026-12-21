use super::*;

fn setup() -> (Session, String, String) {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("receipt");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--keep", "--cwd", repo.to_str().unwrap(), "--prompt", "ready"]);
    wait_until("main ready", || get(&s, &main)["turn"] == 1);
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let script = s.root.join("submit.py");
    std::fs::write(&script, r#"
import json,os,pathlib,subprocess,sys
prompt=os.environ['H2_TEST_PROMPT']
saved=pathlib.Path(__file__).with_suffix('.identity')
if "Use identity " in prompt:
    identity=json.JSONDecoder().raw_decode(prompt.rsplit("Use identity ",1)[1])[0]
    saved.write_text(json.dumps(identity))
else:
    identity=json.loads(saved.read_text())
    assert 'taskRev 1' in prompt
    identity['taskRev']=1
    msg={k:identity[k] for k in ('taskRev','taskId','dispatchId','bindingEpoch')}
    msg.update(action="ack",messageId="confirm-1",text="understood the revised task")
    for rev in (0,1,1):
        proc=subprocess.run([os.environ["H2_BIN"],"--json","pair","worker"],input=json.dumps(dict(msg,taskRev=rev)),text=True,capture_output=True)
        assert (proc.returncode == 0) == (rev==1)
        if rev==1: assert json.loads(proc.stdout)["cursor"]==1
report=dict(identity,changed=True,targets=['hello.txt'],workerCheck=dict(status="passed",summary="fixture"))
def send(body,success,**env):
    ret=subprocess.run([os.environ['H2_BIN'],'--json','pair','receipt'],input=json.dumps(body),text=True,env=dict(os.environ,**env),capture_output=True)
    assert (ret.returncode==0)==success,(ret.returncode,ret.stderr[:150])
    assert os.environ['H2_PAIR_RECEIPT_KEY'] not in (ret.stderr+ret.stdout)
    if success:return json.loads(ret.stdout)
for item in [dict(version=0),dict(taskId='wrong'),dict(taskRev=1-identity["taskRev"]),dict(bindingEpoch=0),dict(dispatchId='stale'),dict(complete=False),dict(extra='unsupported')]:
    send(dict(report,**item),False)
send(report,False,H2_PAIR_RECEIPT_KEY="0"*64)
send(report,False,H2_AGENT_ID=os.environ["H2_PAIR_MAIN"])
pathlib.Path('hello.txt').write_text('updated\n')
if pathlib.Path(__file__).with_suffix('.fault').exists():
    state,=(pathlib.Path(__file__).parent/'state').glob('**/pair/state.json')
    backup=state.with_suffix('.orig')
    state.rename(backup)
    state.mkdir()
    try:
        send(report,False)
    finally:
        state.rmdir()
        backup.rename(state)
ack=send(report,True)
assert ack==send(report,True)
for f in (pathlib.Path(__file__).parent/'state').rglob('*.json'):
    assert os.environ['H2_PAIR_RECEIPT_KEY'].encode() not in f.read_bytes(),f.name
send(dict(report,changed=False),False)
assert ack['dispatchId']==identity['dispatchId']
pathlib.Path(__file__).with_suffix('.ok').write_text(json.dumps(ack))
print("plain reply only")
"#).unwrap();
    let command = format!("SH:python3 {}", script.display());
    (s, main, command)
}

#[test]
fn independent_receipt_is_durable_idempotent_and_never_owner_approval() {
    let (s, main, cmd) = setup();
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", &cmd]);
    assert_eq!(d["status"], "pending", "{d}");
    assert_eq!(d["receiptState"], "received", "{d}");
    assert_eq!(d["workerCheck"]["status"], "passed", "{d}");
    assert!(d["subReply"].as_str().unwrap().contains("plain reply only"), "{d}");
    let ack: Value = serde_json::from_slice(&std::fs::read(s.root.join("submit.ok")).unwrap()).unwrap();
    for restart in [false, true] {
        if restart {
            s.json(&["server", "restart"]);
        }
        let status = s.json(&["pair", "status", "--main", &main]);
        let r = &status["binding"]["history"][0];
        assert_eq!(r["submittedReceipt"]["ack"], ack, "{r}");
        assert_eq!(r["status"], "pending");
        let task = s.json(&[
            "pair",
            "result",
            "--main",
            &main,
            "--id",
            d["dispatchId"].as_str().unwrap(),
            "--section",
            "task",
        ]);
        let summary = s.json(&[
            "pair",
            "result",
            "--main",
            &main,
            "--id",
            d["dispatchId"].as_str().unwrap(),
            "--section",
            "summary",
        ]);
        assert_eq!(summary["acceptance"]["receipt"]["ack"], ack, "{summary}");
        let progress = task["task"]["progress"].as_array().unwrap();
        assert_eq!(progress.iter().filter(|p| p["phase"] == "receipt_received").count(), 1);
    }
    assert_eq!(std::fs::read_to_string(s.root.join("receipt/hello.txt")).unwrap(), "initial\n");
}

#[test]
fn divergent_trailer_does_not_override_a_worker_submission() {
    let (s, main, cmd) = setup();
    let task = reported(&cmd, "failed");
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", &task]);
    assert_eq!(d["receiptState"], "conflict", "{d}");
    assert_eq!(d["status"], "changes_requested", "{d}");
    assert!(d["workerCheck"].is_null());
    assert!(!s.h2(&["pair", "merge", "--main", &main]).status.success());
}

#[test]
fn truncated_trailer_cannot_reinstate_a_passed_check() {
    let (s, main, cmd) = setup();
    let task = format!("{cmd}\nSH:echo '<pair-result>{{'");
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", &task]);
    assert_eq!(d["receiptState"], "conflict", "{d}");
    assert_eq!(d["status"], "changes_requested", "{d}");
    assert!(d["workerCheck"].is_null());
}

fn before_settlement(s: &Session, main: &str, cmd: &str) -> Value {
    let task = format!("{cmd}\nHOLD");
    let d = s.json(&["pair", "dispatch", "--main", main, "--sync-context", "false", "--no-wait", &task]);
    wait_until("worker receipt", || s.root.join("submit.ok").exists());
    let status = s.json(&["pair", "status", "--main", main]);
    let b = &status["binding"];
    assert_eq!(b["activeDispatchId"], d["dispatchId"], "{status}");
    assert_eq!(b["history"][0]["receiptState"], "recorded", "{status}");
    assert!(b["history"][0]["candidate"].is_null());
    d
}

#[test]
fn interruption_preserves_ack_without_completing_or_rerunning() {
    let (s, main, cmd) = setup();
    let d = before_settlement(&s, &main, &cmd);
    for _ in 0..2 {
        s.json(&["server", "restart"]);
        let status = s.json(&["pair", "status", "--main", &main]);
        let b = &status["binding"];
        let r = &b["history"][0];
        assert_eq!(b["totalDispatches"], 1);
        assert_eq!(r["submittedReceipt"]["ack"]["dispatchId"], d["dispatchId"]);
        assert_eq!(r["status"], "error", "{r}");
        assert_eq!(r["receiptState"], "received", "{r}");
        assert!(r["candidate"].is_null());
    }
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(d["worktree"].as_str().unwrap()).join("hello.txt")).unwrap(),
        "updated\n"
    );
}

#[test]
fn revision_invalidates_a_posted_ack_before_completion() {
    let (s, main, cmd) = setup();
    let d = before_settlement(&s, &main, &cmd);
    s.json(&["pair", "steer", "--main", &main, "--id", d["dispatchId"].as_str().unwrap(), "also check tests"]);
    let status = s.json(&["pair", "status", "--main", &main]);
    assert_eq!(status["binding"]["history"][0]["receiptState"], "stale", "{status}");
    s.json(&["server", "restart"]);
    let status = s.json(&["pair", "status", "--main", &main]);
    assert_ne!(status["binding"]["history"][0]["receiptState"], "received", "{status}");
}

#[test]
fn revised_worker_can_replace_a_superseded_receipt() {
    let (s, main, cmd) = setup();
    let d = before_settlement(&s, &main, &cmd);
    s.json(&["pair", "steer", "--main", &main, "--id", d["dispatchId"].as_str().unwrap(), &cmd]);
    wait_until("revised report", || {
        s.json(&["pair", "status", "--main", &main])["binding"]["activeDispatchId"].is_null()
    });
    let status = s.json(&["pair", "status", "--main", &main]);
    let r = &status["binding"]["history"][0];
    assert_eq!(r["submittedReceipt"]["ack"]["taskRev"], 1, "{r}");
    assert_eq!(r["messages"][0]["kind"], "ack");
    assert_eq!(r["messages"][0]["taskRev"], 1);
    assert_eq!(status["binding"]["tasks"][r["taskId"].as_str().unwrap()]["revisions"][0]["acknowledged"], true);
    assert_eq!(r["receiptState"], "received", "{r}");
    assert_eq!(r["status"], "pending", "{r}");
}

#[test]
fn failed_storage_does_not_ack_or_poison_retry() {
    let (s, main, cmd) = setup();
    std::fs::write(s.root.join("submit.fault"), "").unwrap();
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", &cmd]);
    assert_eq!(d["receiptState"], "received", "{d}");
    s.json(&["server", "restart"]);
    let status = s.json(&["pair", "status", "--main", &main]);
    assert_eq!(status["binding"]["history"][0]["submittedReceipt"]["ack"]["dispatchId"], d["dispatchId"]);
}
