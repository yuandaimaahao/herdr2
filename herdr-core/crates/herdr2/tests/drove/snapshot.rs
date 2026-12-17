use super::*;

#[test]
fn parallel_snapshot_workers_and_downstream_exec_share_only_accepted_changes() {
    let s = drove_session();
    wait_web_port(&s);
    configure_fake_coder(&s);
    let repo = s.root.join("batch");
    delivery::init(&repo);
    std::fs::write(repo.join("input"), "staged").unwrap();
    delivery::git(&repo, &["add", "input"]);
    std::fs::write(repo.join("input"), "local").unwrap();
    let index = delivery::git(&repo, &["write-tree"]);
    let head = delivery::git(&repo, &["rev-parse", "HEAD"]);
    let plan = s.root.join("batch.json");
    let mut tasks: Vec<_> = ["left", "right"]
        .iter()
        .map(|key| {
            json!({
                "key":key,"kind":"exec","title":key,
                "exec":{"cmd":format!("cp input {key}")},
                "spec":{"target":key,"change":"copy input","acceptance":"matches","verify":format!("cmp input {key}")}
            })
        })
        .collect();
    tasks.push(json!({"key":"both","kind":"exec","title":"join","deps":["left","right"],
        "exec":{"cmd":"cat left right > combined"},
        "spec":{"target":"combined","change":"join inputs","acceptance":"ok","verify":"grep -qx locallocal combined"}}));
    std::fs::write(&plan, json!({"objective":"batch","maxConcurrency":2,"tasks":tasks}).to_string()).unwrap();
    let started = s.json(&["drove", "plan", "--file", plan.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    let run = started["run"]["id"].as_str().unwrap();
    wait_until("both pending", || {
        let shown = s.json(&["drove", "show", run]);
        shown["tasks"].as_array().unwrap().iter().filter(|t| t["status"] == "awaiting_approval").count() == 2
    });
    let left = s.json(&["drove", "diff", "left", "--run", run]);
    let right = s.json(&["drove", "diff", "right", "--run", run]);
    assert_eq!(left["delivery"]["base"], right["delivery"]["base"]);
    assert_eq!(left["delivery"]["candidate"]["snapshotParent"], head);
    assert!(!left["patch"].as_str().unwrap().contains("a/input"));
    for (key, diff) in [("left", &left), ("right", &right)] {
        s.json(&["drove", "merge", key, "--run", run, "--candidate", delivery::candidate(diff)]);
    }
    let done = delivery::approve_and_wait(&s, &["drove", "wait", "--run", run, "--timeout", "20"]);
    assert_eq!(done["settled"], true, "{done}");
    assert_eq!(std::fs::read_to_string(repo.join("combined")).unwrap(), "locallocal");
    assert_eq!(delivery::git(&repo, &["write-tree"]), index);
    assert_eq!(delivery::git(&repo, &["rev-parse", "HEAD"]), head);
}

#[test]
fn failed_agent_retry_keeps_partial_edits_in_the_candidate_only() {
    let s = drove_session();
    wait_web_port(&s);
    configure_fake_coder(&s);
    let repo = s.root.join("agent-retry");
    delivery::init(&repo);
    let script = r#"SH:if test -f partial; then echo next > finished; herdr2 drove worker done --outcome done --summary resumed; else echo progress > partial; herdr2 drove worker done --outcome failed --no-retry --reason interrupted; fi"#;
    let start = s.json(&["drove", "quick", "--cwd", repo.to_str().unwrap(), script]);
    let run = start["run"]["id"].as_str().unwrap();
    let wait = || s.json(&["drove", "wait", "--run", run, "--timeout", "20"]);
    let first = wait();
    let task = &first["tasks"][0];
    assert_eq!(task["status"], "failed", "{first}");
    let attempt = task["delivery"]["attemptId"].as_str().unwrap();
    let path = format!("refs/herdr2/recovery/{attempt}:partial");
    assert_eq!(delivery::git(&repo, &["show", &path]), "progress");
    let key = task["key"].as_str().unwrap();
    s.json(&["drove", "retry", key, "--run", run]);
    let second = wait();
    assert_eq!(second["tasks"][0]["status"], "awaiting_approval", "{second}");
    let diff = s.json(&["drove", "diff", key, "--run", run]);
    let patch = diff["patch"].as_str().unwrap();
    assert!(patch.contains("+progress") && patch.contains("+next"), "{patch}");
    assert!(!repo.join("partial").exists());
    assert!(!repo.join("finished").exists());
}

#[test]
#[ignore = "set HARNESS_TEMPLATE_DIR to a clean aosp-harness/harness template"]
fn drove_harness_commit_delivery() {
    let template = std::env::var("HARNESS_TEMPLATE_DIR").unwrap();
    let s = drove_session();
    wait_web_port(&s);
    configure_fake_coder(&s);
    let owner = s.root.join("owner");
    let tree = s.root.join("source");
    assert!(s.program("cp").arg("-a").arg(template).arg(&owner).status().unwrap().success());
    workspace::trust(&s, &owner);
    std::fs::write(owner.join("features/dev-sidebar/repos.tsv"), "frameworks/base\tbase\n").unwrap();
    for args in [&["init", "-b", "main"][..], &["add", "-A"][..], &["commit", "-m", "init harness"][..]] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&owner)
            .env("GIT_AUTHOR_NAME", "Drove Test")
            .env("GIT_AUTHOR_EMAIL", "test@drove.local")
            .env("GIT_COMMITTER_NAME", "Drove Test")
            .env("GIT_COMMITTER_EMAIL", "test@drove.local")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    delivery::init(&tree.join("frameworks/base"));
    let setup = s
        .program(owner.join("bin/harness"))
        .current_dir(&owner)
        .args(["setup", "--aosp-root", tree.to_str().unwrap(), "--create-branches"])
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");
    let plan = s.root.join("plan.json");
    std::fs::write(&plan,json!({"objective":"commit delivery", "tasks":[{
        "key":"edit","kind":"exec","title":"edit in Harness","isolation":"worktree",
        "exec":{"cmd":"echo new > aosp/frameworks/base/output"},"spec":{"target":"frameworks/base/output","change":"write output","acceptance":"new file"}
    }]}).to_string()).unwrap();
    let started = s.json(&["drove", "plan", "--file", plan.to_str().unwrap(), "--cwd", owner.to_str().unwrap()]);
    let run = started["run"]["id"].as_str().unwrap();
    let pending = s.json(&["drove", "wait", "--run", run, "--timeout", "15"]);
    let task = &pending["tasks"][0];
    assert_eq!(task["status"], "awaiting_approval", "{pending}");
    assert!(task["delivery"]["providerBase"].is_string());
    let cid = delivery::candidate(task);
    let path = tree.join("frameworks/base/output");
    assert!(!path.exists());
    let diff = s.json(&["drove", "diff", "edit", "--run", run]);
    assert!(diff["patch"].as_str().unwrap().contains("+new"));
    s.json(&["drove", "merge", "edit", "--run", run, "--candidate", cid]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
    let saved = s.json(&["drove", "diff", "edit", "--run", run]);
    assert_eq!(diff["patch"], saved["patch"]);
    let reverted = s.json(&["drove", "rollback", "edit", "--run", run, "--candidate", cid]);
    assert!(reverted["revertCommit"].is_null());
    assert!(reverted["providerReverts"]["frameworks/base"]["after"].is_string(), "{reverted}");
    assert!(!path.exists());
}

#[test]
fn workspace_provider_exec_uses_pinned_manifest() {
    let s = drove_session();
    wait_web_port(&s);
    configure_fake_coder(&s);
    let owner = workspace::fixture(&s);
    workspace::trust(&s, &owner);
    let plan = s.root.join("provider.json");
    let spec = json!({"objective":"external delivery","tasks":[{
        "key":"edit","kind":"exec","title":"write note","isolation":"worktree",
        "exec":{"cmd":"echo test > note"},"spec":{"target":"doc/note","change":"add note","acceptance":"test"}
    }]});
    std::fs::write(&plan, spec.to_string()).unwrap();
    let started = s.json(&["drove", "plan", "--file", plan.to_str().unwrap(), "--cwd", owner.to_str().unwrap()]);
    let run = started["run"]["id"].as_str().unwrap();
    let pending = s.json(&["drove", "wait", "--run", run, "--timeout", "15"]);
    let task = &pending["tasks"][0];
    assert_eq!(task["status"], "awaiting_approval", "{pending}");
    let id = delivery::candidate(task);
    assert!(task["delivery"]["providerBase"].is_string());
    assert!(!owner.join("published").exists());
    s.json(&["drove", "merge", "edit", "--run", run, "--candidate", id]);
    assert_eq!(std::fs::read_to_string(owner.join("published")).unwrap(), "test\n");
    s.json(&["drove", "rollback", "edit", "--run", run, "--candidate", id]);
    assert!(!owner.join("published").exists());
    let calls = std::fs::read_to_string(owner.join("calls")).unwrap();
    assert!(calls.contains("capabilities"), "{calls}");
}
