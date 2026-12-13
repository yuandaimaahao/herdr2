use super::*;

fn review_handoff() -> (Session, String, Value, std::path::PathBuf) {
    let s = Session::new();
    let plan = write_review_plan(
        &s.root,
        &[
            json!({"verdict":"changes_requested","summary":"fix incomplete","findings":[{"severity":"major","file":"hello.txt","message":"incomplete"}]}),
            json!({"verdict":"approved","summary":"next task accepted"}),
        ],
    );
    configure_fake_presets(&s, Some(&plan));
    let repo = s.root.join("handoff");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--keep", "--cwd", repo.to_str().unwrap(), "--prompt", "ready"]);
    wait_until("main ready", || get(&s, &main)["turn"].as_u64().is_some_and(|x| x >= 1));
    s.json(&[
        "pair",
        "bind",
        "--main",
        &main,
        "--agent",
        "fake",
        "--reviewer",
        "fakerev",
        "--review-rounds",
        "1",
        "--sandbox",
        "false",
    ]);
    let d =
        s.json(&["pair", "dispatch", "--main", &main, "--verify", "test -s hello.txt", "SH:echo worker >> hello.txt"]);
    assert_eq!(d["review"]["handoffToMain"], true, "{d}");
    (s, main, d, plan)
}

#[test]
fn takeover_keeps_both_conversations_and_reuses_the_same_processes_after_merge() {
    let (s, main, d, _) = review_handoff();
    let sub = d["subAddr"].as_str().unwrap();
    let reviewer = d["review"]["reviewerAddr"].as_str().unwrap();
    let pids = || [sub, reviewer].map(|addr| get(&s, addr)["pid"].as_u64().unwrap());
    let transcripts =
        || [sub, reviewer].map(|addr| s.json(&["read", "--lines", "200", addr])["text"].as_str().unwrap().to_owned());
    let original_pids = pids();
    let original_chats = transcripts();
    assert!(original_chats[0].contains("echo worker") && original_chats[1].contains("fix incomplete"));

    let t = rpc_ok(&s, "pair.takeover", json!({"caller":main,"dispatchId":d["dispatchId"]}));
    let status = s.json(&["pair", "status", "--main", &main]);
    let b = &status["binding"];
    assert_eq!(b["subLive"], true);
    assert_eq!(b["reviewerLive"], true);
    let labels = &get(&s, &main)["labels"];
    assert_eq!(labels["pair.sub"], sub);
    assert_eq!(labels["pair.reviewer"], reviewer);
    assert_eq!(transcripts(), original_chats);

    std::fs::write(std::path::Path::new(t["execCwd"].as_str().unwrap()).join("hello.txt"), "fixed\n").unwrap();
    let v = rpc_ok(&s, "pair.verify", json!({"caller":main,"taskId":t["taskId"]}));
    assert_eq!(v["status"], "pending", "{v}");
    assert_eq!(transcripts(), original_chats);
    s.json(&[
        "pair",
        "merge",
        "--main",
        &main,
        "--id",
        v["dispatchId"].as_str().unwrap(),
        "--candidate",
        v["candidate"]["commit"].as_str().unwrap(),
    ]);
    let next =
        s.json(&["pair", "dispatch", "--main", &main, "--verify", "grep fixed hello.txt", "SH:echo next >> hello.txt"]);
    assert_eq!(next["subAddr"], sub);
    assert_eq!(next["review"]["reviewerAddr"], reviewer, "{next}");
    assert_eq!(next["review"]["round"], 1);
    assert_eq!(next["review"]["verdict"], "approved");
    assert_eq!(pids(), original_pids);
}

#[test]
fn handoff_is_owner_only_and_survives_restart_without_a_new_review() {
    let (s, main, d, plan) = review_handoff();
    let repo = s.root.join("handoff");
    let id = d["dispatchId"].as_str().unwrap();
    let prior = review_prompt_log(&plan);
    let other = run_fake(&s, &["--cwd", repo.to_str().unwrap(), "--prompt", "hello"]);
    for caller in [d["subAddr"].as_str().unwrap(), d["review"]["reviewerAddr"].as_str().unwrap(), &other] {
        let e = rpc_err(&s, "pair.takeover", json!({"main":main,"caller":caller,"dispatchId":id}));
        assert_eq!(e["error"]["data"]["kind"], "invalid_params", "{e}");
    }
    let t = rpc_ok(&s, "pair.takeover", json!({"caller":main,"dispatchId":id}));
    assert_eq!(t["findings"][0]["message"], "incomplete", "{t}");
    assert_eq!(t["verifyCmd"], "test -s hello.txt");
    let denied = rpc_err(&s, "pair.verify", json!({"main":main,"caller":other,"taskId":t["taskId"]}));
    assert_eq!(denied["error"]["data"]["kind"], "invalid_params");
    s.json(&["server", "restart"]);
    let st = s.json(&["pair", "status", "--main", &main]);
    assert_eq!(st["binding"]["takeover"]["taskId"], t["taskId"], "{st}");
    assert!(st["binding"]["subAddr"].is_null() && st["binding"]["reviewerAddr"].is_null());
    let wt = std::path::Path::new(t["worktree"].as_str().unwrap());
    std::fs::write(wt.join("hello.txt"), "corrected\n").unwrap();
    let result = rpc_ok(&s, "pair.verify", json!({"caller":main,"taskId":t["taskId"]}));
    assert_eq!(result["status"], "pending", "{result}");
    assert_eq!(result["byMain"], true);
    assert!(result["review"].is_null());
    assert_eq!(review_prompt_log(&plan), prior);
    assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "initial\n");
}
