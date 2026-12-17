//! End-to-end versioned `h2 drove send` and worker spec-revision receipts.
use super::*;
use serde_json::{Value, json};

fn coord_cmd(s: &Session, coord: &str, args: &[&str]) -> std::process::Command {
    let mut c = s.cmd();
    c.env("H2_AGENT_ID", coord);
    c.args([&["--json"], args].concat());
    c
}

fn coord_json(s: &Session, coord: &str, args: &[&str]) -> Value {
    let out = coord_cmd(s, coord, args).output().unwrap();
    assert!(out.status.success(), "h2 {args:?} failed: {}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("bad json ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn coord_err(s: &Session, coord: &str, args: &[&str]) -> Value {
    let out = coord_cmd(s, coord, args).output().unwrap();
    assert!(!out.status.success(), "h2 {args:?} unexpectedly succeeded: {}", String::from_utf8_lossy(&out.stdout));
    serde_json::from_slice(&out.stderr)
        .unwrap_or_else(|e| panic!("bad json error ({e}): {}", String::from_utf8_lossy(&out.stderr)))
}

fn task_of(show: &Value, key: &str) -> Value {
    show["tasks"].as_array().unwrap().iter().find(|t| t["key"] == key).unwrap().clone()
}

fn wait_worker_live(s: &Session, coord: &str, run_id: &str, key: &str) -> Value {
    let mut last = Value::Null;
    for _ in 0..100 {
        let show = coord_json(s, coord, &["drove", "show", run_id, "--full"]);
        let task = task_of(&show, key);
        if task["status"] == "running" {
            let tid = task["id"].as_str().unwrap_or("");
            let wid = show["attempts"]
                .as_array()
                .and_then(|as_| as_.iter().rev().find(|a| a["taskId"] == tid))
                .and_then(|a| a["workerId"].as_str());
            if let Some(wid) = wid
                && show["workers"].as_array().is_some_and(|ws| {
                    ws.iter().any(|w| w["id"] == wid && w["h2Agent"].as_str().is_some_and(|a| !a.is_empty()))
                })
            {
                return task;
            }
        }
        last = task["status"].clone();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("task {key} did not attach a live worker agent (last status {last})");
}

fn wait_status(s: &Session, coord: &str, run_id: &str, key: &str, status: &str) -> Value {
    let mut last = Value::Null;
    for _ in 0..100 {
        let show = coord_json(s, coord, &["drove", "show", run_id, "--full"]);
        let task = task_of(&show, key);
        if task["status"] == status {
            return task;
        }
        last = task["status"].clone();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("task {key} did not reach {status} (last {last})");
}

fn plan_waiting(
    s: &Session,
    coord: &str,
    repo: &std::path::Path,
    flag: &std::path::Path,
    out: &std::path::Path,
    key: &str,
) -> String {
    let plan = s.root.join(format!("{key}-plan.yaml"));
    let script = format!(
        "SH:while [ ! -f \"{}\" ]; do sleep 0.05; done; rev=$(cat \"{}\"); herdr2 --json drove worker done --outcome done --no-changes --summary \"acked $rev\" --spec-revision \"$rev\" > \"{}\"",
        flag.display(),
        flag.with_extension("rev").display(),
        out.display()
    );
    std::fs::write(
        &plan,
        format!(
            "objective: spec revisions\ntasks:\n  - key: {key}\n    title: Revise\n    role: coder\n    spec:\n      target: note.txt\n      change: |\n        {script}\n      acceptance: noted\n"
        ),
    )
    .unwrap();
    let planned =
        coord_json(s, coord, &["drove", "plan", "--file", plan.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    planned["run"]["id"].as_str().unwrap().to_string()
}

#[test]
fn versioned_send_records_revisions_and_worker_receipt_reports_unconfirmed() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    configure_fake_coder(&s);
    let coord = run_fake(&s, &[]);
    let repo = s.root.join("rev_repo");
    delivery::init(&repo);

    let flag = s.root.join("go-old");
    let done = s.root.join("done-old.json");
    let run_id = plan_waiting(&s, &coord, &repo, &flag, &done, "edit");
    wait_worker_live(&s, &coord, &run_id, "edit");

    let v1 = coord_json(&s, &coord, &["drove", "send", "edit", "--run", &run_id, "keep-alpha", "--kind", "append"]);
    assert_eq!(v1["specVersion"], 1, "{v1}");
    assert_eq!(v1["revision"]["kind"], "append", "{v1}");
    let v2 = coord_json(
        &s,
        &coord,
        &["drove", "send", "edit", "--run", &run_id, "use-beta", "--kind", "replace", "--target-version", "1"],
    );
    assert_eq!(v2["specVersion"], 2, "{v2}");
    let effective = v2["effectiveChange"].as_str().unwrap_or("");
    assert!(effective.contains("use-beta"), "{v2}");
    assert!(!effective.contains("keep-alpha"), "{v2}");
    let err = coord_err(
        &s,
        &coord,
        &["drove", "send", "edit", "--run", &run_id, "again", "--kind", "replace", "--target-version", "1"],
    );
    assert_eq!(err["error"]["kind"], "revision_superseded", "{err}");

    std::fs::write(flag.with_extension("rev"), "1").unwrap();
    std::fs::write(&flag, "go").unwrap();
    wait_status(&s, &coord, &run_id, "edit", "succeeded");
    let receipt: Value = serde_json::from_slice(&std::fs::read(&done).unwrap()).unwrap();
    assert_eq!(receipt["unconfirmedRevisions"], json!([2]), "{receipt}");
    assert_eq!(receipt["specVersion"], 2, "{receipt}");

    let compact = coord_json(&s, &coord, &["drove", "inspect", "edit", "--run", &run_id, "--compact"]);
    assert_eq!(compact["compact"]["specVersion"], 2, "{compact}");
    assert_eq!(compact["compact"]["unconfirmedRevisions"], json!([2]), "{compact}");
    assert!(!compact["compact"]["effectiveChange"].as_str().unwrap_or("").contains("keep-alpha"), "{compact}");
    let evidence = coord_json(&s, &coord, &["drove", "inspect", "edit", "--run", &run_id, "--section", "evidence"]);
    assert_eq!(evidence["data"]["unconfirmedRevisions"], json!([2]), "{evidence}");
    assert_eq!(evidence["data"]["specVersion"], 2, "{evidence}");

    let flag2 = s.root.join("go-new");
    let done2 = s.root.join("done-new.json");
    let run2 = plan_waiting(&s, &coord, &repo, &flag2, &done2, "edit2");
    wait_worker_live(&s, &coord, &run2, "edit2");
    let _ = coord_json(&s, &coord, &["drove", "send", "edit2", "--run", &run2, "keep-alpha", "--kind", "append"]);
    let _ = coord_json(
        &s,
        &coord,
        &["drove", "send", "edit2", "--run", &run2, "use-beta", "--kind", "replace", "--target-version", "1"],
    );
    std::fs::write(flag2.with_extension("rev"), "2").unwrap();
    std::fs::write(&flag2, "go").unwrap();
    wait_status(&s, &coord, &run2, "edit2", "succeeded");
    let cleared: Value = serde_json::from_slice(&std::fs::read(&done2).unwrap()).unwrap();
    assert_eq!(cleared["unconfirmedRevisions"], json!([]), "{cleared}");
    let compact2 = coord_json(&s, &coord, &["drove", "inspect", "edit2", "--run", &run2, "--compact"]);
    assert_eq!(compact2["compact"]["specVersion"], 2, "{compact2}");
    assert!(compact2["compact"]["unconfirmedRevisions"].is_null(), "empty unconfirmed stays off compact: {compact2}");
}
