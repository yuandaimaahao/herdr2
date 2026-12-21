use super::*;

fn bound_main(prompt: &str) -> (Session, String) {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--cwd", repo.to_str().unwrap(), "--permissions", "ask", "--prompt", prompt]);
    wait_until("main ready", || {
        let g = get(&s, &main);
        g["status"]["state"] == "blocked" || (g["turn"].as_u64().unwrap_or(0) > 0 && g["status"]["state"] == "idle")
    });
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    (s, main)
}

fn dispatch(s: &Session, main: &str, wake: bool) -> String {
    let mut args = vec!["pair", "dispatch", "--main", main, "--sync-context", "false", "--no-wait"];
    if wake {
        args.push("--wake-main");
    }
    args.push("SH:echo untrusted-worker-detail");
    let r = s.json(&args);
    assert_eq!(r["status"], "dispatching", "{r}");
    let id = r["dispatchId"].as_str().unwrap();
    wait_until("async dispatch complete", || {
        let status = s.json(&["pair", "status", "--main", main, "--compact"]);
        let last = &status["binding"]["latest"];
        last["dispatchId"] == id && last["status"] == "done"
    });
    id.to_string()
}

fn last(s: &Session, main: &str) -> String {
    s.json(&["read", "--last", main])["text"].as_str().unwrap().to_string()
}

#[test]
fn unrelated_session_cannot_request_an_automatic_main_turn() {
    let (s, main) = bound_main("ready");
    let other = run_fake(&s, &[]);
    let error = rpc_raw(
        &s,
        "pair.dispatch",
        serde_json::json!({
            "main":main, "caller":other, "task":"unauthorized", "wait":false, "wakeMain":true
        }),
    );
    assert_eq!(error["error"]["data"]["kind"], "invalid_params", "{error}");
    assert_eq!(s.json(&["pair", "status", "--main", &main])["binding"]["totalDispatches"], 0);
    assert_eq!(get(&s, &main)["turn"], 1);
}

#[test]
fn only_explicit_wake_runs_a_new_turn_and_results_are_consumed_once() {
    let (s, main) = bound_main("ready");
    assert!(!s.h2(&["pair", "dispatch", "--main", &main, "--wake-main", "invalid"]).status.success());
    let deferred = dispatch(&s, &main, false);
    assert_eq!(get(&s, &main)["turn"], 1);
    s.json(&["send", "--wait", &main, "check"]);
    let text = last(&s, &main);
    assert!(text.contains("event=\"async-result\"") && text.contains(&deferred), "{text}");
    let id = dispatch(&s, &main, true);
    wait_until("one system turn", || {
        let g = get(&s, &main);
        g["turn"] == 3 && g["status"]["state"] == "idle"
    });
    let note = last(&s, &main);
    assert_eq!(note.matches("event=\"async-result\"").count(), 1, "{note}");
    assert!(note.contains(&id) && note.contains("not a new user request or authorization"), "{note}");
    assert!(!note.contains("untrusted-worker-detail"), "{note}");
    s.json(&["send", "--wait", &main, "continue"]);
    assert!(!last(&s, &main).contains("async-result"));
    assert_eq!(get(&s, &main)["turn"], 4);
}

#[test]
fn a_wake_never_answers_a_question_or_permission_request() {
    for (prompt, key) in [("ASK_QUESTION", "pending_question"), ("READ_TOOL", "pending_permission")] {
        let (s, main) = bound_main(prompt);
        let pending = get(&s, &main)[key].clone();
        assert!(pending.is_object(), "{key} {pending}");
        let _ = dispatch(&s, &main, true);
        let g = get(&s, &main);
        assert_eq!(g[key], pending, "{g}");
        assert_eq!(g["status"]["state"], "blocked");
        assert_eq!(g["inbox_len"].as_u64().unwrap_or_default(), 0);
    }
}

#[test]
fn working_main_is_never_interrupted_and_unbind_removes_the_wake() {
    let (s, main) = bound_main("ready");
    s.json(&["send", &main, "HOLD"]);
    wait_until("busy before dispatch", || get(&s, &main)["status"]["state"] == "working");
    let _ = dispatch(&s, &main, true);
    wait_until("wake queued", || get(&s, &main)["inbox"][0]["from"] == "pair");
    let g = get(&s, &main);
    assert_eq!(g["status"]["state"], "working");
    assert_eq!(g["inbox_len"], 1);
    s.json(&["pair", "unbind", "--main", &main]);
    assert_eq!(get(&s, &main)["inbox_len"].as_u64().unwrap_or_default(), 0);
    s.json(&["interrupt", &main]);
    wait_until("idle after interrupt", || get(&s, &main)["status"]["state"] == "idle");
    assert!(!last(&s, &main).contains("async-result"));
}

#[test]
fn restart_preserves_unread_completion_and_never_replays_it() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo");
    init_git_repo(&repo);
    let main = run_fake(&s, &["--keep", "--cwd", repo.to_str().unwrap(), "--prompt", "ready"]);
    wait_until("ready", || get(&s, &main)["turn"] == 1);
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let id = dispatch(&s, &main, false);
    for expected in [true, false] {
        let previous = get(&s, &main)["pid"].clone();
        s.json(&["server", "restart"]);
        wait_until("original ACP Main loaded", || {
            let g = get(&s, &main);
            g["state"] == "live" && g["pid"].is_number() && g["pid"] != previous
        });
        let status = s.json(&["pair", "status", "--main", &main]);
        assert_eq!(status["binding"]["history"][0]["asyncNoticeEpoch"].is_number(), expected, "{status}");
        let prompt = if expected { "first check" } else { "second check" };
        s.json(&["send", "--wait", &main, prompt]);
        wait_until("fresh post-restart reply", || last(&s, &main).contains(prompt));
        let text = last(&s, &main);
        assert_eq!(text.contains("async-result"), expected, "{text}");
        if expected {
            assert!(text.contains(&id), "{text}");
        }
    }
}
