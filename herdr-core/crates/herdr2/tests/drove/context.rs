use super::*;

#[test]
fn drove_coordinator_context_recovers_once_and_updates_on_changes() {
    use std::process::Stdio;
    let s = drove_session();
    let _ = wait_web_port(&s);
    let repo = s.root.join("ctx-recovery");
    delivery::init(&repo);
    let cwd = repo.to_str().unwrap();
    let owner = spawn_mock_claude_terminal(&s, cwd);
    let other = spawn_mock_claude_terminal(&s, cwd);
    let hook = |addr: &str, phase: &str, payload: Value| -> Value {
        let mut child = s
            .cmd()
            .env("H2_TERMINAL_ID", addr)
            .args(["checkpoint", "hook", "--source", "codex", "--phase", phase])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "hook {phase} failed: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let pre = |addr: &str, sid: &str, prompt: &str| {
        hook(addr, "pre", json!({"hook_event_name":"UserPromptSubmit","session_id":sid,"prompt":prompt}))
    };
    let context =
        |h: &Value| -> String { h["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string() };

    let plan = s.root.join("ctx-plan.json");
    std::fs::write(
        &plan,
        json!({
            "objective": "Recover bounded coordinator context",
            "maxConcurrency": 1,
            "tasks": [
                {"key":"impl","title":"Implement recovery","kind":"exec","exec":{"cmd":"exit 1"}},
                {"key":"later","title":"Dependent step","deps":["impl"],"kind":"exec","exec":{"cmd":"true"}}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let started = s.json(&["drove", "plan", "--session", &owner, "--file", plan.to_str().unwrap(), "--cwd", cwd]);
    let run = started["run"]["id"].as_str().unwrap().to_string();
    wait_until("failed task and skipped dependent recorded", || {
        let w = s.json(&["drove", "wait", "--run", &run, "--now"]);
        w["taskCounts"]["failed"] == 1 && w["taskCounts"]["skipped"] == 1
    });

    // First real user turn gets one bounded recovery block with objective, progress, blockers and next actions.
    let first = pre(&owner, "sid-1", "status?");
    let ctx = context(&first);
    assert!(ctx.contains("<h2-drove event=\"recovery\">"), "{ctx}");
    assert!(ctx.contains("Recover bounded coordinator context"), "{ctx}");
    assert!(ctx.contains("inspect_task") && ctx.contains("failed"), "{ctx}");
    assert!(ctx.len() < 6144, "recovery context must stay budgeted: {} bytes", ctx.len());

    // Non-coordinator sessions and unchanged/background turns get no Drove context and consume nothing.
    assert!(
        !hook(&other, "pre", json!({"hook_event_name":"UserPromptSubmit","session_id":"sid-1","prompt":"status?"}))
            .to_string()
            .contains("h2-drove")
    );
    assert!(!pre(&owner, "sid-1", "status?").to_string().contains("h2-drove"));
    assert!(!pre(&owner, "sid-1", "[drove] worker notification").to_string().contains("h2-drove"));

    // A real graph change yields exactly one bounded change hint.
    let extra = s.root.join("ctx-extra.json");
    std::fs::write(&extra, json!({"tasks":[{"key":"extra","kind":"exec","exec":{"cmd":"exit 1"}}]}).to_string())
        .unwrap();
    s.json(&["drove", "add", "--run", &run, "--file", extra.to_str().unwrap()]);
    wait_until("added task failed", || s.json(&["drove", "wait", "--run", &run, "--now"])["taskCounts"]["failed"] == 2);
    let changed = context(&pre(&owner, "sid-1", "next"));
    assert!(changed.contains("<h2-drove event=\"changed\">"), "{changed}");
    assert!(!changed.contains("event=\"recovery\""), "{changed}");
    assert!(!pre(&owner, "sid-1", "next").to_string().contains("h2-drove"));

    // `/compact` does not inject into the slash turn itself; the next real message recovers in full.
    assert!(!pre(&owner, "sid-1", "/compact").to_string().contains("h2-drove"));
    let after_compact = context(&pre(&owner, "sid-1", "continue"));
    assert!(after_compact.contains("<h2-drove event=\"recovery\">"), "{after_compact}");
    assert!(!pre(&owner, "sid-1", "no change").to_string().contains("h2-drove"));

    // Codex PostCompact with a stale sid is ignored; the active sid forces one full recovery.
    assert_eq!(
        hook(&owner, "postcompact", json!({"hook_event_name":"PostCompact","session_id":"sid-old","trigger":"manual"})),
        json!({})
    );
    assert!(!pre(&owner, "sid-1", "after stale compact").to_string().contains("h2-drove"));
    assert_eq!(
        hook(&owner, "postcompact", json!({"hook_event_name":"PostCompact","session_id":"sid-1","trigger":"manual"})),
        json!({})
    );
    let post_compact = context(&pre(&owner, "sid-1", "continue after postcompact"));
    assert!(post_compact.contains("<h2-drove event=\"recovery\">"), "{post_compact}");
    assert!(!pre(&owner, "sid-1", "after postcompact").to_string().contains("h2-drove"));

    // `/clear` resets the session context; the next real message recovers in full again.
    assert!(!pre(&owner, "sid-1", "/clear").to_string().contains("h2-drove"));
    let after_clear = context(&pre(&owner, "sid-1", "fresh topic"));
    assert!(after_clear.contains("<h2-drove event=\"recovery\">"), "{after_clear}");
}
