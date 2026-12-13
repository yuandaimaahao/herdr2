use super::*;

#[test]
fn handoff_is_owner_only_and_survives_restart_without_a_new_review() {
    let s = Session::new();
    let plan = write_review_plan(
        &s.root,
        &[
            json!({"verdict":"changes_requested","summary":"fix incomplete","findings":[{"severity":"major","file":"hello.txt","message":"incomplete"}]}),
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
