use super::*;
use std::fs;

fn writer(key: &str, file: &str) -> Value {
    json!({"key":key,"kind":"exec","files":[file],"exec":{"cmd":format!("echo {key} > {file}")},
           "verify":format!("grep -qx {key} {file}")})
}

fn submit(s: &Session, dir: &Path, plan: Value) -> String {
    wait_web_port(s);
    delivery::init(dir);
    fs::write(dir.join("owner"), "private").unwrap();
    let path = s.root.join("batch-plan.json");
    fs::write(&path, plan.to_string()).unwrap();
    let created = s.json(&["drove", "plan", "--cwd", dir.to_str().unwrap(), "--file", path.to_str().unwrap()]);
    let run = created["run"]["id"].as_str().unwrap();
    wait_until("all isolated candidates ready", || {
        let state = s.json(&["drove", "wait", run, "--now"]);
        assert_eq!(state["taskCounts"]["failed"], 0, "{state}");
        state["taskCounts"]["awaiting_approval"] == plan["tasks"].as_array().unwrap().len()
    });
    run.to_owned()
}

fn row<'a>(page: &'a Value, key: &str) -> &'a Value {
    page["candidates"].as_array().unwrap().iter().find(|r| r["key"] == key).unwrap()
}

fn selection(row: &Value) -> Value {
    json!({"taskId":row["taskId"],"candidate":row["candidate"],"reviewId":row["reviewId"]})
}

fn approve(s: &Session, run: &str, selected: Value, error: Option<&str>) -> Value {
    let path = s.root.join("reviewed.json");
    fs::write(&path, selected.to_string()).unwrap();
    let args = ["drove", "approve", run, "--file", path.to_str().unwrap()];
    if let Some(code) = error {
        let out = s.h2(&args);
        assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains(code), "{out:?}");
        return Value::Null;
    }
    s.json(&args)
}

#[test]
fn batches_require_opt_in_and_coordinator_review() {
    let s = drove_session();
    let repo = s.root.join("default");
    let run = submit(&s, &repo, json!({"tasks":[writer("note","notes.md")]}));
    let invalid = s.root.join("invalid.json");
    fs::write(&invalid, json!({"goal":{"batchApproval":"high"},"tasks":[writer("task","test.md")]}).to_string())
        .unwrap();
    let rejected =
        s.h2(&["drove", "plan", "--dry-run", "--cwd", repo.to_str().unwrap(), "--file", invalid.to_str().unwrap()]);
    assert!(
        !rejected.status.success() && String::from_utf8_lossy(&rejected.stderr).contains("invalid_policy"),
        "{rejected:?}"
    );
    let page = s.json(&["drove", "candidates", &run]);
    let candidate = row(&page, "note");
    assert_eq!(page["policy"], "off");
    assert_eq!(candidate["risk"], "low", "{page}");
    assert_eq!(candidate["eligible"], false);
    assert!(candidate["reviewId"].is_null());
    approve(&s, &run, json!([selection(candidate)]), Some("batch_blocked"));
    let out = s.cmd().env("H2_DROVE_WORKER_ID", "worker").args(["drove", "candidates", &run]).output().unwrap();
    assert!(!out.status.success());
    assert!(!repo.join("notes.md").exists());
    s.json(&["drove", "merge", "note", "--run", &run, "--candidate", candidate["candidate"].as_str().unwrap()]);
    assert_eq!(fs::read_to_string(repo.join("notes.md")).unwrap(), "note\n");
}

#[test]
fn only_explicit_verified_candidates_within_policy_can_land() {
    let s = drove_session();
    let dir = s.root.join("low");
    let mut unchecked = writer("unchecked", "unchecked.txt");
    unchecked.as_object_mut().unwrap().remove("verify");
    let run = submit(
        &s,
        &dir,
        json!({"goal":{"batchApproval":"low"},"tasks":[
            writer("docs","guide.md"),writer("code","lib.rs"),writer("sensitive","secrets.txt"),writer("instructions","CLAUDE.md"),writer("build","CMakeLists.txt"),unchecked
        ]}),
    );
    let page = s.json(&["drove", "candidates", &run]);
    let docs = row(&page, "docs");
    assert_eq!(docs["eligible"], true, "{page}");
    assert!(docs["patch"].as_str().unwrap().contains("+docs"));
    assert!(docs["verifyLogArtifactId"].is_string());
    for (key, risk) in
        [("code", "medium"), ("sensitive", "high"), ("instructions", "high"), ("build", "high"), ("unchecked", "high")]
    {
        let denied = row(&page, key);
        assert_eq!(denied["risk"], risk, "{page}");
        assert_eq!(denied["eligible"], false);
        assert!(denied["reviewId"].is_null());
        let mut forged = selection(denied);
        forged["reviewId"] = docs["reviewId"].clone();
        approve(&s, &run, json!([selection(docs), forged]), Some("batch_blocked"));
        assert!(!dir.join("guide.md").exists());
    }
    assert_eq!(approve(&s, &run, json!([selection(docs)]), None)["ok"], true);
    let state = s.json(&["drove", "wait", &run, "--now"]);
    assert_eq!(state["taskCounts"]["awaiting_approval"], 5);
    assert_eq!(state["taskCounts"]["succeeded"], 1);
    assert!(!dir.join("lib.rs").exists());
    assert!(!dir.join("secrets.txt").exists());
    assert!(!dir.join("unchecked.txt").exists());
}

#[test]
fn stale_or_duplicate_selection_blocks_all_before_successful_multi_merge() {
    let s = drove_session();
    let dir = s.root.join("medium");
    let run = submit(
        &s,
        &dir,
        json!({"goal":{"batchApproval":"medium","autoComplete":true},
        "verify":"test -f a.md && test -f b.rs","tasks":[writer("a","a.md"),writer("b","b.rs")]}),
    );
    let head = delivery::git(&dir, &["rev-parse", "HEAD"]);
    let index = delivery::git(&dir, &["write-tree"]);
    let page = s.json(&["drove", "candidates", &run]);
    let a = selection(row(&page, "a"));
    let b = selection(row(&page, "b"));
    for field in ["candidate", "reviewId"] {
        let mut stale = b.clone();
        stale[field] = a[field].clone();
        approve(&s, &run, json!([a, stale]), Some("batch_blocked"));
    }
    approve(&s, &run, json!([a, a]), Some("batch_blocked"));
    approve(&s, &run, json!([]), Some("invalid_batch"));
    approve(&s, &run, page["candidates"].clone(), Some("invalid_batch"));
    assert!(s.h2(&["server", "stop"]).status.success());
    approve(&s, &run, json!([a, b]), Some("batch_blocked"));
    let refreshed = s.json(&["drove", "candidates", &run]);
    let [new_a, new_b] = ["a", "b"].map(|key| selection(row(&refreshed, key)));
    assert_eq!(new_a["candidate"], a["candidate"]);
    assert_ne!(new_a["reviewId"], a["reviewId"]);
    let (a, b) = (new_a, new_b);
    assert!(!dir.join("a.md").exists() && !dir.join("b.rs").exists());
    let merged = approve(&s, &run, json!([b, a]), None);
    assert_eq!(merged["ok"], true, "{merged}");
    assert_eq!(merged["merged"][0]["taskId"], b["taskId"]);
    assert_eq!(merged["merged"][1]["candidate"], a["candidate"]);
    let state = s.json(&["drove", "wait", &run, "--timeout", "15"]);
    assert_eq!(state["run"]["status"], "done", "{state}");
    assert!(state["run"]["verifiedAt"].is_string());
    assert_eq!(s.json(&["drove", "candidates", &run])["total"], 0);
    assert_eq!(fs::read_to_string(dir.join("a.md")).unwrap(), "a\n");
    assert_eq!(fs::read_to_string(dir.join("b.rs")).unwrap(), "b\n");
    assert_eq!(fs::read_to_string(dir.join("owner")).unwrap(), "private");
    assert_eq!(delivery::git(&dir, &["rev-parse", "HEAD"]), head);
    assert_eq!(delivery::git(&dir, &["write-tree"]), index);
    approve(&s, &run, json!([b, a]), Some("batch_blocked"));
}

#[test]
fn replay_verification_failure_stops_before_the_next_approval() {
    let s = drove_session();
    let dir = s.root.join("partial");
    let mut b = writer("b", "b.md");
    b["verify"] = json!("test -f b.md && test ! -e a.md");
    let run =
        submit(&s, &dir, json!({"goal":{"batchApproval":"low"},"tasks":[writer("a","a.md"),b,writer("c","c.md")]}));
    let page = s.json(&["drove", "candidates", &run]);
    let [a, b, c] = ["a", "b", "c"].map(|key| selection(row(&page, key)));
    let file = s.root.join("partial.json");
    fs::write(&file, json!([a, b, c]).to_string()).unwrap();
    let response =
        s.cmd().args(["--json", "drove", "approve", &run, "--file", file.to_str().unwrap()]).output().unwrap();
    assert!(!response.status.success(), "{response:?}");
    let out: Value = serde_json::from_slice(&response.stdout).unwrap_or_else(|e| panic!("{e}: {response:?}"));
    assert_eq!(out["ok"], false, "{out}");
    assert_eq!(out["merged"].as_array().unwrap().len(), 1);
    assert_eq!(out["merged"][0]["taskId"], a["taskId"]);
    assert_eq!(out["failed"]["taskId"], b["taskId"]);
    assert_eq!(out["failed"]["error"], "manual_required");
    assert!(out["failed"]["message"].as_str().unwrap().contains("combined verification failed"));
    assert_eq!(out["remaining"], json!([c["taskId"]]));
    assert_eq!(fs::read_to_string(dir.join("a.md")).unwrap(), "a\n");
    assert!(!dir.join("b.md").exists() && !dir.join("c.md").exists());
    let state = s.json(&["drove", "wait", &run, "--now"]);
    assert_eq!(state["taskCounts"]["awaiting_approval"], 2);
    assert_eq!(state["taskCounts"]["succeeded"], 1);
    assert_eq!(state["run"]["status"], "active");
}

#[test]
fn overlapping_files_block_the_batch_even_across_review_pages() {
    let s = drove_session();
    let dir = s.root.join("overlap");
    let tasks: Vec<_> = (0..9).map(|i| writer(&format!("task{i}"), "common.md")).collect();
    let run = submit(&s, &dir, json!({"goal":{"batchApproval":"low"},"tasks":tasks}));
    let first = s.json(&["drove", "candidates", &run]);
    assert_eq!(first["total"], 9);
    assert_eq!(first["nextOffset"], 8);
    assert_eq!(first["candidates"].as_array().unwrap().len(), 8);
    let last = s.json(&["drove", "candidates", &run, "--offset", "8"]);
    assert_eq!(last["candidates"].as_array().unwrap().len(), 1);
    assert!(last["nextOffset"].is_null());
    let a = selection(&first["candidates"][0]);
    let b = selection(&last["candidates"][0]);
    assert_ne!(a["taskId"], b["taskId"]);
    approve(&s, &run, json!([a, b]), Some("batch_blocked"));
    assert!(!dir.join("common.md").exists());
    assert_eq!(s.json(&["drove", "wait", &run, "--now"])["taskCounts"]["awaiting_approval"], 9);
    assert_eq!(approve(&s, &run, json!([a]), None)["ok"], true);
    let applied = fs::read(dir.join("common.md")).unwrap();
    approve(&s, &run, json!([b]), Some("batch_blocked"));
    assert_eq!(fs::read(dir.join("common.md")).unwrap(), applied);
}

#[test]
fn pause_during_batch_replay_revokes_the_write_claim() {
    let s = drove_session();
    let dir = s.root.join("pause");
    let marker = s.root.join("replaying");
    let release = s.root.join("release");
    let mut second = writer("beta", "beta.md");
    second["verify"] = json!({"cmd":format!("if test -e alpha.md; then touch {} && while ! test -e {}; do sleep .05; done; fi",marker.display(),release.display()),"timeoutSec":15});
    let id = submit(&s, &dir, json!({"goal":{"batchApproval":"low"},"tasks":[writer("alpha","alpha.md"),second]}));
    let page = s.json(&["drove", "candidates", &id]);
    let selections = ["alpha", "beta"].map(|key| selection(row(&page, key)));
    let file = s.root.join("reviewed.json");
    fs::write(&file, json!(selections).to_string()).unwrap();
    let child = s
        .cmd()
        .args(["--json", "drove", "approve", &id, "--file", file.to_str().unwrap()])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    wait_until("second candidate in replay", || marker.exists());
    s.json(&["drove", "pause", &id]);
    fs::write(release, "resume verification").unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(!done.status.success(), "{done:?}");
    let outcome: Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(outcome["merged"][0]["taskId"], selections[0]["taskId"]);
    assert_eq!(outcome["failed"]["taskId"], selections[1]["taskId"]);
    assert!(dir.join("alpha.md").exists());
    assert!(!dir.join("beta.md").exists());
    let pending = s.json(&["drove", "candidates", &id]);
    assert_eq!(row(&pending, "beta")["eligible"], false);
    assert!(row(&pending, "beta")["reviewId"].is_null());
    assert_eq!(outcome["batch"]["completed"], 1);
    let batch = outcome["batch"]["id"].as_str().unwrap();
    assert!(s.h2(&["server", "stop"]).status.success());
    let recap = s.json(&["drove", "recap", &id]);
    assert_eq!(recap["batches"][0]["id"], batch);
    assert_eq!(recap["batches"][0]["state"], "stopped");
    s.json(&["drove", "resume", &id]);
    let page = s.json(&["drove", "candidates", &id]);
    fs::write(&file, json!([selection(row(&page, "beta"))]).to_string()).unwrap();
    let run =
        |batch: &str| s.h2(&["--json", "drove", "approve", &id, "--resume", batch, "--file", file.to_str().unwrap()]);
    assert!(!run("batch_unknown").status.success());
    assert!(!dir.join("beta.md").exists());
    let done = run(batch);
    assert!(done.status.success(), "{done:?}");
    let result: Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(result["batch"]["completed"], 2);
    assert_eq!(result["batch"]["state"], "done");
    assert_eq!(result["merged"].as_array().unwrap().len(), 1);
    assert!(dir.join("beta.md").exists());
    assert!(!run(batch).status.success());
}

#[test]
fn crashed_integration_requires_manual_inspection_before_batch_retry() {
    let s = drove_session();
    let dir = s.root.join("crashed");
    let run = submit(&s, &dir, json!({"goal":{"batchApproval":"low"},"tasks":[writer("crash","crash.md")]}));
    let page = s.json(&["drove", "candidates", &run]);
    assert_eq!(row(&page, "crash")["eligible"], true, "{page}");
    let old = selection(row(&page, "crash"));
    let task = old["taskId"].as_str().unwrap().to_string();
    // Durable state from the middle of a batch merge: the write claim flipped the
    // task to Integrating and the owner checkout already saw a partial apply.
    assert!(s.h2(&["server", "stop"]).status.success());
    fs::write(dir.join("crash.md"), "half applied").unwrap();
    let path = s.root.join("state/herdr2/test/drove/state.json");
    let mut state: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    state["tasks"][task.as_str()]["execPhase"] = json!("integrating");
    fs::write(&path, state.to_string()).unwrap();
    let ready = s.json(&["drove", "wait", &run, "--timeout", "15"]);
    assert_eq!(ready["timedOut"], false, "{ready}");
    let recap = s.json(&["drove", "recap", &run]);
    assert_eq!(recap["nextActions"][0]["kind"], "inspect_integration", "{recap}");
    assert_eq!(recap["nextActions"][0]["taskId"], task.as_str(), "{recap}");
    let pending = s.json(&["drove", "candidates", &run]);
    let crashed = row(&pending, "crash");
    assert_eq!(crashed["risk"], "high", "{pending}");
    assert_eq!(crashed["reason"], "integration_interrupted", "{pending}");
    assert_eq!(crashed["eligible"], false);
    assert!(crashed["reviewId"].is_null(), "{pending}");
    approve(&s, &run, json!([old]), Some("batch_blocked"));
    assert_eq!(fs::read_to_string(dir.join("crash.md")).unwrap(), "half applied");
    assert_eq!(fs::read_to_string(dir.join("owner")).unwrap(), "private");
}

#[test]
fn individual_paths_force_manual_review_without_matching_siblings() {
    let s = drove_session();
    let dir = s.root.join("individual");
    let mut item = writer("restricted", "finance/notes.md");
    item["exec"]["cmd"] = json!("mkdir -p finance && echo restricted > finance/notes.md");
    let id = submit(
        &s,
        &dir,
        json!({"goal":{"batchApproval":"medium","individualPaths":["finance"]},"tasks":[item,writer("public","finance.md")]}),
    );
    let page = s.json(&["drove", "candidates", &id]);
    assert_eq!(row(&page, "restricted")["reason"], "individual_path");
    assert_eq!(row(&page, "restricted")["eligible"], false);
    assert_eq!(row(&page, "public")["eligible"], true);
}

#[test]
fn semantic_gate_evaluates_git_hunks_without_mistaking_markdown_for_code() {
    let s = drove_session();
    let dir = s.root.join("semantic");
    let text = |key: &str, body: &str| {
        json!({
            "key":key,"kind":"exec","files":[format!("{key}.md")],
            "exec":{"cmd":format!("printf '%s\\n' '{body}' > {key}.md")},
            "verify":format!("test -s {key}.md")
        })
    };
    let id = submit(
        &s,
        &dir,
        json!({"goal":{"batchApproval":"low"},"tasks":[
            text("guide","Use `recap` to resume work."),
            text("notes","DROP TABLE test_only;"),
            text("example","api_key: \"example-value\"")
        ]}),
    );
    let page = s.json(&["drove", "candidates", &id]);
    assert_eq!(row(&page, "guide")["eligible"], true, "{page}");
    for (key, reason) in [("notes", "destructive_command"), ("example", "credential_change")] {
        let denied = row(&page, key);
        assert_eq!(denied["reason"], reason, "{page}");
        assert_eq!(denied["risk"], "high");
        assert_eq!(denied["eligible"], false);
        assert!(denied["reviewId"].is_null());
    }
}
