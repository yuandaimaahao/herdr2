use super::*;

#[test]
fn drove_edit_cycle_guard_skip_ok_cancel_and_budget_circuit_breaker() {
    let s = drove_session();
    let (port, key_file) = wait_web_port(&s);
    let coord_secret = read_coordinator_secret(&key_file);
    configure_fake_coder(&s);

    let work_dir = s.root.join("edit_budget_repo");
    delivery::init(&work_dir);
    let coord = run_fake(&s, &[]);

    // 1. Create a Run and pause it immediately so we can test dynamic DAG reshaping (`edit` + `cancel --skip-ok`).
    let auth = [("x-drove-coordinator-secret", coord_secret.as_str()), ("x-drove-coordinator", coord.as_str())];
    let created = http_req(
        port,
        "POST",
        "/api/runs",
        &auth,
        Some(&json!({
            "hostSession": coord,
            "objective": "Dynamic edit, cycle guard, skip-ok cancel, and budget pause",
            "cwd": work_dir.to_string_lossy(),
            "maxConcurrency": 1
        })),
    );
    assert_eq!(created.status, 200, "create run: {}", created.body);
    let run_id = created.json.unwrap()["id"].as_str().unwrap().to_string();
    s.json(&["drove", "use", &run_id]);
    s.json(&["drove", "pause", &run_id]);

    s.json(&[
        "drove",
        "add",
        "--run",
        &run_id,
        "--key",
        "step_a",
        "--change",
        "SH:echo 'emitting assistant stream tokens before done'\nSH:sleep 0.1 && printf 'a\\n' > a.txt && herdr2 drove worker patch-export && herdr2 drove worker done --outcome done --summary \"a ok\"",
    ]);
    s.json(&["drove", "add", "--run", &run_id, "--key", "obsolete_mid", "--deps", "step_a", "--change", "SH:exit 1"]);
    s.json(&[
        "drove",
        "add",
        "--run",
        &run_id,
        "--key",
        "step_c",
        "--deps",
        "step_a,obsolete_mid",
        "--change",
        "SH:placeholder",
    ]);

    // 2. Cycle guard: making `step_a` depend on `step_c` must fail with `dependency_cycle`.
    let cyc =
        s.cmd().args(["--json", "drove", "edit", "step_a", "--run", &run_id, "--deps", "step_c"]).output().unwrap();
    assert!(!cyc.status.success(), "cycle edit must be rejected");
    assert!(
        String::from_utf8_lossy(&cyc.stderr).contains("dependency_cycle"),
        "expected dependency_cycle, got: {}",
        String::from_utf8_lossy(&cyc.stderr)
    );

    // 3. `cancel --skip-ok` removes `obsolete_mid` without cascade-skipping `step_c`, and `drove edit` updates `step_c` spec in-place.
    s.json(&["drove", "cancel", "obsolete_mid", "--skip-ok", "--run", &run_id]);
    let edited_c = s.json(&[
        "drove",
        "edit",
        "step_c",
        "--run",
        &run_id,
        "--title",
        "Final Step C",
        "--change",
        "SH:grep -q a a.txt && printf 'c\\n' > c.txt && herdr2 drove worker patch-export && herdr2 drove worker done --outcome done --summary \"c ok\"",
    ]);
    assert_eq!(edited_c["title"], "Final Step C");

    // 4. Configure a tight token budget (`tokens: 1`) so after `step_a` runs and records tokens (or via attempt update),
    //    or patch `budget: { "cost": 0.01 }` and verify budget circuit breaker pauses scheduling until resumed!
    s.json(&["drove", "resume", &run_id]);
    let waited = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "15"]);
    assert_eq!(waited["settled"], true, "edited pipeline should settle cleanly: {waited}");
    assert_eq!(std::fs::read_to_string(work_dir.join("a.txt")).unwrap(), "a\n");
    assert_eq!(std::fs::read_to_string(work_dir.join("c.txt")).unwrap(), "c\n");

    // Wait for trailing turn-end usage accounting from `fake_acp_agent.py` to flush into attempts.
    wait_until("attempt token accounting flushed after turn end", || {
        let snap = s.json(&["drove", "show", &run_id]);
        let used_any_tok: u64 = snap["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                a["tokens"]["input"].as_u64().unwrap_or(0)
                    + a["tokens"]["output"].as_u64().unwrap_or(0)
                    + a["tokens"]["cacheRead"].as_u64().unwrap_or(0)
            })
            .sum();
        used_any_tok >= 1
    });

    let patched_budget =
        http_req(port, "PATCH", &format!("/api/runs/{run_id}"), &auth, Some(&json!({ "budget": { "tokens": 1 } })));
    assert_eq!(patched_budget.status, 200, "patch budget: {}", patched_budget.body);

    // Adding tasks checks the Run version. Let the scheduler publish the budget pause first.
    wait_until("run auto-pauses on budget_exceeded", || {
        let r = s.json(&["drove", "show", &run_id]);
        r["run"]["status"] == "paused" && r["run"]["pauseReason"] == "budget_exceeded"
    });

    s.json(&[
        "drove",
        "add",
        "--run",
        &run_id,
        "--key",
        "after_budget",
        "--change",
        "SH:printf 'resumed\\n' > after.txt && herdr2 drove worker patch-export && herdr2 drove worker done --outcome done --summary \"after ok\"",
    ]);

    assert_eq!(s.json(&["drove", "show", &run_id])["run"]["pauseReason"], "budget_exceeded");
    assert!(!work_dir.join("after.txt").exists(), "task must not dispatch while budget_exceeded");

    // Explicit `drove resume` acknowledges current usage watermark and allows `after_budget` to run!
    s.json(&["drove", "resume", &run_id]);
    let waited_after = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "15"]);
    assert_eq!(waited_after["settled"], true, "resumed run should settle: {waited_after}");
    let snap = s.json(&["drove", "show", &run_id]);
    let attempts = snap["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 3, "resume must not require a failed attempt: {snap}");
    assert_eq!(attempts[2]["reused"], true, "{snap}");
    assert_eq!(std::fs::read_to_string(work_dir.join("after.txt")).unwrap(), "resumed\n");
}

fn exec(key: &str) -> Value {
    json!({"key":key,"kind":"exec","exec":{"cmd":"echo ok"}})
}

#[test]
fn invalid_plans_never_publish_a_partial_run_or_start_a_worker() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("repo");
    delivery::init(&repo);
    let file = s.root.join("plan.json");
    let args = ["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()];
    let mut first = exec("first");
    first["exec"]["cmd"] = json!(format!("touch {}/unexpected", s.root.display()));
    for (extra, reason) in [
        (json!({"key":"first"}), "duplicate_key"),
        (json!({"key":"two","deps":["typo"]}), "unknown_dep"),
        (json!({"key":"two","when":{"task":"missing"}}), "unknown_dep"),
        (json!({"key":"two","when":"missing"}), "invalid_field"),
        (json!({"key":"two","deps":[1]}), "invalid_field"),
        (json!({"key":"two","role":"unknown_test_role"}), "unknown_role"),
        (
            json!({"key":"two","kind":"exec","review":{"keepRegressionTests":true},"exec":{"cmd":"true"}}),
            "unsupported_exec_review",
        ),
        (json!({"key":"two","kind":"exec","exec":{"cmd":"true","parseJson":false},"outputSchema":{}}), "invalid_field"),
        (json!({"key":"two","foreachFrom":{"task":"two"}}), "dependency_cycle"),
        (json!({"key":"two","spec":{"target":42}}), "invalid_field"),
    ] {
        std::fs::write(&file, json!([first, extra]).to_string()).unwrap();
        let out = s.h2(&args);
        let msg = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && msg.contains(reason), "{extra}: {msg}");
        assert_eq!(s.json(&["drove", "ls"])["runs"], json!([]));
    }
    std::fs::write(&file, json!([{"key":"alpha","deps":["beta"]},{"key":"beta","when":{"task":"alpha"}}]).to_string())
        .unwrap();
    let out = s.h2(&args);
    let msg = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && msg.contains("dependency_cycle") && msg.contains("alpha") && msg.contains("beta"),
        "{msg}"
    );
    assert_eq!(s.json(&["drove", "ls"])["runs"], json!([]));
    assert!(!s.root.join("unexpected").exists());
}

#[test]
fn plan_preview_resolves_forward_references_and_when_without_deps() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("repo");
    delivery::init(&repo);
    let file = s.root.join("plan.json");
    let args = ["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()];
    let mut gate = exec("guarded");
    gate["when"] = json!({"task":"source","path":"ok","equals":true});
    let mut source = exec("source");
    source["exec"]["cmd"] = json!(r#"echo '{"ok":false}'"#);
    let mut fan = exec("fan");
    fan["foreach"] = json!(["a", "b"]);
    let mut join = exec("join");
    join["deps"] = json!(["fan"]);
    std::fs::write(&file, json!([gate, join, source, fan]).to_string()).unwrap();
    for flag in ["--dry-run", "--validate-only"] {
        let preview = s.json(&[&args[..], &[flag]].concat());
        assert_eq!(preview["dryRun"], true, "{preview}");
        assert_eq!(preview["tasks"][0]["deps"], json!(["source"]));
        assert_eq!(preview["tasks"][1]["deps"], json!(["fan#1", "fan#2"]));
        assert_eq!(s.json(&["drove", "ls"])["runs"], json!([]));
    }
    let plan = s.json(&args);
    let id = plan["run"]["id"].as_str().unwrap();
    let wait = || s.json(&["drove", "wait", "--run", id, "--timeout", "10"]);
    let result = wait();
    let rows = result["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    for row in rows {
        assert_eq!(row["status"], if row["key"] == "guarded" { "skipped" } else { "succeeded" }, "{result}");
    }
    std::fs::write(&file, json!([exec("extra"), exec("join")]).to_string()).unwrap();
    let fail = s.h2(&["drove", "add", "--run", id, "--file", file.to_str().unwrap()]);
    assert!(!fail.status.success());
    assert_eq!(s.json(&["drove", "show", id])["tasks"].as_array().unwrap().len(), 5);
}

#[test]
fn simultaneous_adds_cannot_publish_half_a_batch_and_edits_rebuild_implicit_edges() {
    let s = drove_session();
    let (port, key_file) = wait_web_port(&s);
    let secret = read_coordinator_secret(&key_file);
    let auth = [("x-drove-coordinator-secret", secret.as_str()), ("x-drove-coordinator", "coordinator")];
    let repo = s.root.join("repo");
    delivery::init(&repo);
    let created = http_req(
        port,
        "POST",
        "/api/runs",
        &auth,
        Some(&json!({
            "hostSession":"coordinator", "objective":"test", "cwd":repo,
        })),
    );
    assert_eq!(created.status, 200, "{}", created.body);
    let run = created.json.unwrap();
    let id = run["id"].as_str().unwrap();
    s.json(&["drove", "pause", id]);
    let path = format!("/api/runs/{id}/tasks");
    let barrier = std::sync::Barrier::new(2);
    let add = |name: &str| {
        barrier.wait();
        http_req(
            port,
            "POST",
            &path,
            &auth,
            Some(&json!({"tasks":[
                exec(name), exec("common"), {"key":"gate","when":{"task":name},"deps":["common"]}
            ]})),
        )
        .status
    };
    let mut statuses = std::thread::scope(|scope| {
        let left = scope.spawn(|| add("left"));
        [add("right"), left.join().unwrap()]
    });
    statuses.sort();
    assert_eq!(statuses, [200, 409]);
    let graph = s.json(&["drove", "show", id]);
    let tasks = graph["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 3);
    assert_eq!(tasks[1]["key"], "common");
    assert_eq!(tasks[2]["key"], "gate");
    let patch = |i: usize, body: Value| {
        http_req(port, "PATCH", &format!("/api/tasks/{}", tasks[i]["id"].as_str().unwrap()), &auth, Some(&body))
    };
    let cycle = patch(1, json!({"when":{"task":"gate"}}));
    assert_eq!(cycle.status, 422, "{}", cycle.body);
    let changed = patch(2, json!({"when":{"task":"common"}}));
    assert_eq!(changed.status, 200, "{}", changed.body);
    assert_eq!(changed.json.unwrap()["deps"], json!([tasks[1]["id"]]));
    let cleared = patch(2, json!({"when":null}));
    assert_eq!(cleared.json.unwrap()["deps"], json!([tasks[1]["id"]]));
}

#[test]
fn dynamic_expansion_waits_for_condition_and_publishes_all_children_before_settlement() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("repo");
    delivery::init(&repo);
    let file = s.root.join("plan.json");
    let mut source = exec("source");
    source["exec"]["cmd"] = json!(r#"echo '{"list":[1,2]}'"#);
    let mut condition = exec("condition");
    condition["exec"]["cmd"] = json!(r#"sleep 0.1 && echo '{"go":true}'"#);
    let mut fan = exec("fan");
    fan["foreachFrom"] = json!({"task":"source","path":"list"});
    fan["when"] = json!({"task":"condition","path":"go","equals":true});
    let mut skip = fan.clone();
    skip["key"] = json!("skip");
    skip["when"]["equals"] = json!(false);
    std::fs::write(&file, json!([fan, skip, source, condition]).to_string()).unwrap();
    let plan = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    let id = plan["run"]["id"].as_str().unwrap();
    let result = s.json(&["drove", "wait", "--run", id, "--timeout", "15"]);
    assert_eq!(result["settled"], true, "{result}");
    let rows = result["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 6, "{result}");
    for row in rows {
        assert_eq!(row["status"], if row["key"] == "skip" { "skipped" } else { "succeeded" }, "{result}");
    }
}

#[test]
fn drove_foreach_exec_retry_across_template_and_mcp_ask_dedup() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    configure_fake_roles(&s);

    let work_dir = s.root.join("foreach_retry_ask_repo");
    delivery::init(&work_dir);
    let gate_flag = work_dir.join("upstream_ok.txt");

    // 1. Start a DAG where `emit_mods` fails on attempt 1 (until `gate_flag` exists),
    //    cascading `skipped` through `dyn_check` (`foreachFrom`, `template: true`) -> `final_join`,
    //    while static `foreach` (`static_touch`) tests `{{item}}` in `exec.cmd` and `files`.
    let plan = json!({
        "objective": "Verify foreach/foreachFrom exec {{item}}, template retry reopen, and MCP ask dedup",
        "cwd": work_dir.display().to_string(),
        "tasks": [
            {
                "key": "static_touch",
                "title": "Static foreach exec placeholder",
                "kind": "exec",
                "foreach": ["alpha", "beta"],
                "files": ["out-{{item}}.txt"],
                "exec": {
                    "cmd": "printf '%s' '{{item}}' > out-{{item}}.txt && cat out-{{item}}.txt"
                },
                "spec": {
                    "target": "out-{{item}}.txt",
                    "change": "Write {{item}}",
                    "acceptance": "File created"
                }
            },
            {
                "key": "emit_mods",
                "title": "Emit JSON array once gate_flag exists",
                "kind": "exec",
                "exec": {
                    "cmd": format!("test -f {} && printf '{{\"items\":[\"m1\",\"m2\"]}}'", gate_flag.display()),
                    "parseJson": true
                },
                "spec": {
                    "target": "manifest",
                    "change": "Emit items",
                    "acceptance": "JSON emitted"
                }
            },
            {
                "key": "dyn_check",
                "title": "Dynamic foreachFrom exec placeholder",
                "kind": "exec",
                "deps": ["emit_mods"],
                "foreachFrom": {
                    "task": "emit_mods",
                    "path": "items"
                },
                "exec": {
                    "cmd": "test -n \"$ITEM_TAG\" && printf '%s' \"dyn-{{item}}-$ITEM_TAG\" > dyn-{{item}}.txt",
                    "env": {
                        "ITEM_TAG": "ok_{{item}}"
                    }
                },
                "spec": {
                    "target": "dyn-{{item}}.txt",
                    "change": "Check {{item}}",
                    "acceptance": "Exits 0"
                }
            },
            {
                "key": "final_join",
                "title": "Downstream dependent behind foreachFrom template",
                "kind": "exec",
                "deps": ["static_touch", "dyn_check"],
                "exec": {
                    "cmd": "test -f dyn-m1.txt && test -f dyn-m2.txt && echo all_joined"
                },
                "spec": {
                    "target": "workspace",
                    "change": "Join all",
                    "acceptance": "Both dyn files exist"
                }
            }
        ]
    });
    let plan_file = s.root.join("foreach-retry-plan.json");
    std::fs::write(&plan_file, serde_json::to_vec(&plan).unwrap()).unwrap();
    let started =
        s.json(&["drove", "plan", "--file", plan_file.to_str().unwrap(), "--cwd", work_dir.to_str().unwrap()]);
    let run_id = started["run"]["id"].as_str().unwrap().to_string();

    // Wait for `emit_mods` to fail, `static_touch#1/#2` to succeed, and `dyn_check`/`final_join` to cascade to `skipped`.
    let w1 = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "15"]);
    assert_eq!(w1["needsAttention"], true, "w1: {w1}");
    let settle_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let snap1 = s.json(&["drove", "show", &run_id]);
        let tasks1 = snap1["tasks"].as_array().unwrap();
        let st1 = tasks1.iter().find(|t| t["key"] == "static_touch#1").unwrap()["status"].as_str().unwrap_or("");
        let st2 = tasks1.iter().find(|t| t["key"] == "static_touch#2").unwrap()["status"].as_str().unwrap_or("");
        let dyn_st = tasks1.iter().find(|t| t["key"] == "dyn_check").unwrap()["status"].as_str().unwrap_or("");
        if st1 == "succeeded" && st2 == "succeeded" && dyn_st == "skipped" {
            break;
        }
        assert!(std::time::Instant::now() < settle_deadline, "wave 1 did not settle: {snap1}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(std::fs::read_to_string(work_dir.join("out-alpha.txt")).unwrap(), "alpha");
    assert_eq!(std::fs::read_to_string(work_dir.join("out-beta.txt")).unwrap(), "beta");

    // Verify retrying `final_join` while upstream `emit_mods` is NOT succeeded keeps `final_join` Pending (not premature Ready).
    let premature = s.json(&["drove", "retry", "final_join", "--run", &run_id]);
    assert_eq!(premature["status"], "pending", "retry with unsatisfied deps must stay pending: {premature}");

    // Unblock `emit_mods` and retry `emit_mods` -> must reopen `dyn_check` (`template: true`) AND `final_join`!
    std::fs::write(&gate_flag, "ok").unwrap();
    let retried = s.json(&["drove", "retry", "emit_mods", "--run", &run_id]);
    assert_eq!(retried["status"], "ready");

    let w2 = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "15"]);
    assert_eq!(w2["settled"], true, "w2 should settle all tasks to succeeded: {w2}");
    let snap2 = s.json(&["drove", "show", &run_id]);
    for key in
        ["static_touch#1", "static_touch#2", "emit_mods", "dyn_check", "dyn_check#1", "dyn_check#2", "final_join"]
    {
        let t = snap2["tasks"].as_array().unwrap().iter().find(|t| t["key"] == key).unwrap_or_else(|| {
            panic!("missing task `{key}` in {snap2}");
        });
        assert_eq!(t["status"], "succeeded", "task `{key}` did not succeed: {t}");
    }
    assert_eq!(std::fs::read_to_string(work_dir.join("dyn-m1.txt")).unwrap(), "dyn-m1-ok_m1");
    assert_eq!(std::fs::read_to_string(work_dir.join("dyn-m2.txt")).unwrap(), "dyn-m2-ok_m2");

    // 2. Complete the run, then test MCP `drove_ask` short-poll (`status: "pending"`) + deduplication on an appended task!
    let completed = s.json(&["drove", "complete", "--run", &run_id, "--summary", "wave 1 done"]);
    assert_eq!(completed["run"]["status"], "done");

    let add_plan = json!({
        "tasks": [
            {
                "key": "mcp_ask_dedup",
                "title": "MCP short-poll ask deduplication",
                "role": "coder",
                "deps": ["final_join"],
                "spec": {
                    "target": "ask.txt",
                    "change": "MCP_CALL:drove_ask:{\"question\":\"Indent 2 or compact?\",\"timeout\":1}\nMCP_CALL:drove_ask:{\"question\":\"Indent 2 or compact?\",\"timeout\":1}\nMCP_CALL:drove_finish:{\"outcome\":\"done\",\"no_changes\":true,\"summary\":\"polled twice without duplicate\"}",
                    "acceptance": "Single question posted"
                }
            }
        ]
    });
    let add_file = s.root.join("add-ask-dedup.json");
    std::fs::write(&add_file, serde_json::to_vec(&add_plan).unwrap()).unwrap();
    let added = s.json(&["drove", "add", "--run", &run_id, "--file", add_file.to_str().unwrap()]);
    // `add_tasks_http` now promotes tasks whose deps are already succeeded to `ready` immediately!
    assert_eq!(added["tasks"][0]["status"], "ready", "added task with satisfied deps should be ready: {added}");

    // First `drove wait` wakes immediately on the single Question message; wait until `mcp_ask_dedup` finishes both 1s polls.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let cur = s.json(&["drove", "show", &run_id]);
        let ask_task = cur["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "mcp_ask_dedup").unwrap();
        if ask_task["status"] == "succeeded" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for mcp_ask_dedup: {cur}");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    let inbox = s.json(&["drove", "inbox", "--run", &run_id]);
    let questions: Vec<&Value> =
        inbox["messages"].as_array().unwrap().iter().filter(|m| m["type"] == "question").collect();
    assert_eq!(questions.len(), 1, "two identical MCP drove_ask polls must deduplicate to 1 question: {inbox}");
}

#[test]
fn exec_requires_valid_structured_output_before_verification_or_delivery() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("repo");
    delivery::init(&repo);
    let file = s.root.join("plan.json");
    let marker = s.root.join("verified");
    let mut task = exec("emit");
    task["outputSchema"] = json!({"type":"object","required":["proof"],"properties":{"proof":{"type":"boolean"}}});
    task["verify"] = json!(format!("touch {}", marker.display()));
    for (value, expected) in
        [("not json", "failed"), ("{}", "failed"), (r#"{"proof":1}"#, "failed"), (r#"{"proof":true}"#, "succeeded")]
    {
        task["exec"]["cmd"] = json!(format!("echo '{value}'"));
        std::fs::write(&file, json!([task]).to_string()).unwrap();
        let plan = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
        let id = plan["run"]["id"].as_str().unwrap();
        let result = s.json(&["drove", "wait", "--run", id, "--timeout", "10"]);
        assert_eq!(result["tasks"][0]["status"], expected, "{result}");
        assert_eq!(marker.exists(), expected == "succeeded");
        if expected == "failed" {
            let snapshot = s.json(&["drove", "show", id]);
            assert!(
                snapshot["attempts"][0]["failure"]["message"].as_str().unwrap().contains("schema_validation_failed"),
                "{snapshot}"
            );
        }
    }
}

#[test]
fn plan_preview_reports_advisory_warnings_without_mutating_anything() {
    let s = drove_session();
    wait_web_port(&s);
    let repo = s.root.join("repo");
    delivery::init(&repo);
    let file = s.root.join("warn-plan.json");
    std::fs::write(
        &file,
        json!([
            {"key":"w1","role":"coder","files":["src/**"],"spec":{"target":"t","change":"c","acceptance":"a"}},
            {"key":"w2","role":"coder","files":["src/api.rs"],"spec":{"target":"t","change":"c","acceptance":"a"}},
            {"key":"after","role":"coder","deps":["w1"],"files":["src/**"],"spec":{"target":"t","change":"c","acceptance":"a"}},
            {"key":"s1","kind":"exec","exec":{"cmd":"true"},"files":["deploy/**"],"spec":{"target":"t","change":"c","acceptance":"a"}},
            {"key":"v1","kind":"exec","exec":{"cmd":"true"},"verify":"cargo test -p crate","spec":{"target":"t","change":"c","acceptance":"a"}},
            {"key":"v2","kind":"exec","exec":{"cmd":"true"},"verify":"cargo test -p crate","spec":{"target":"t","change":"c","acceptance":"a"}}
        ])
        .to_string(),
    )
    .unwrap();
    let args = ["drove", "plan", "--dry-run", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()];

    let preview = s.json(&args);
    assert_eq!(preview["dryRun"], true, "{preview}");
    let warnings = preview["warnings"].as_array().unwrap();
    let by_kind =
        |k: &str| warnings.iter().find(|w| w["kind"] == k).cloned().unwrap_or_else(|| panic!("no {k}: {warnings:?}"));
    assert_eq!(by_kind("parallel_writer_overlap")["taskKeys"], json!(["w1", "w2"]));
    assert_eq!(by_kind("serial_same_files")["taskKeys"], json!(["w1", "after"]));
    assert_eq!(by_kind("sensitive_path_without_review")["taskKeys"], json!(["s1"]));
    assert_eq!(by_kind("duplicate_verify_command")["taskKeys"], json!(["v1", "v2"]));
    let dup = by_kind("duplicate_verify_command").to_string();
    assert!(!dup.contains("cargo test"), "verify command text must not be echoed: {dup}");
    assert!(warnings.len() <= 21, "bounded output: {warnings:?}");

    // Advisory only: the exact same plan is still accepted afterwards, and the preview
    // itself created no run.
    assert_eq!(s.json(&["drove", "ls"])["runs"], json!([]));
    let submit = s.h2(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    assert!(submit.status.success(), "{}", String::from_utf8_lossy(&submit.stderr));
    let id = s.json(&["drove", "ls"])["runs"].as_array().unwrap().len();
    assert_eq!(id, 1, "submission still works despite warnings");

    // Piped stdout falls back to JSON (no tty), so the human rendering is exercised by
    // the success path here; its warning lines mirror the JSON above one-to-one.
    let human = s.h2(&args);
    assert!(human.status.success(), "{}", String::from_utf8_lossy(&human.stderr));
}
