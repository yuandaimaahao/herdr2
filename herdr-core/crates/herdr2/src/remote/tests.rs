use super::*;
use crate::events::{Filter, Sink};
use crate::paths::Paths;
use std::sync::atomic::AtomicBool;

#[tokio::test]
async fn removing_or_replacing_a_machine_drops_its_status_poll() {
    for replacement in [false, true] {
        let root = std::path::PathBuf::from(format!("/var/tmp/h2-poll-{}", crate::platform::random_hex()));
        let paths = Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.clone(),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
        let machine: Machine = serde_json::from_value(json!({
            "name": "away", "target": "away", "id": "away", "host": "away",
            "version": "test", "session": null
        }))
        .unwrap();
        core.lock().machines.push(machine.clone());
        let mut child = tokio::process::Command::new("cat")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let dialed = crate::machines::Dialed {
            stdin: child.stdin.take().unwrap(),
            stdout: tokio::io::BufReader::new(child.stdout.take().unwrap()),
            stderr: child.stderr.take().unwrap(),
            child,
            hello: json!({}),
        };
        let owner = core.clone();
        let task = tokio::spawn(async move { hold(&owner, &machine, dialed).await });
        core.lock().line_tasks.insert("away".into(), task.abort_handle());
        let line = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(LineState::Connected(line)) = core.lock().lines.get("away")
                    && !lock(&line.pending).is_empty()
                {
                    break line.clone();
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let weak = Arc::downgrade(&line);
        drop(line);
        {
            let mut st = core.lock();
            forget(&core, &mut st, "away");
            if replacement {
                st.lines.insert("away".into(), LineState::Connecting);
            } else {
                st.machines.clear();
            }
        }
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(1), async {
            while weak.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("removed line is still retained by a detached poll");
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[tokio::test]
async fn a_send_on_an_already_closed_line_fails_without_waiting() {
    for writer_gone in [false, true] {
        let (frames, mut rx) = mpsc::unbounded_channel();
        let line = Line::new(frames, &json!({}));
        if writer_gone {
            rx.close();
        } else {
            line.close(); // The writer may not have finished shutting down yet.
        }
        let sent = tokio::time::timeout(
            Duration::from_millis(200),
            line.call("away", "agent.send", json!({"agent": "a1", "text": "hi"}), Duration::from_secs(30)),
        )
        .await
        .expect("a closed transport must not hold a send");
        assert!(sent.unwrap_err().message.contains("lost the line"));
        assert!(lock(&line.pending).is_empty());
    }
}

#[test]
fn remote_misses_and_renames_keep_subscribers_on_the_current_machine() {
    let root =
        crate::test_tmp().join(format!("h2-doc-missed-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let machine = Machine {
        name: "rohan".into(),
        target: "rohan".into(),
        via: false,
        temporary: false,
        session: None,
        id: "remote".into(),
        host: "rohan".into(),
        version: "test".into(),
        keeps_running_after_logout: None,
        logout_linger_user: None,
    };
    let (tx, mut rx) = mpsc::channel(4);
    let (filtered_tx, mut filtered_rx) = mpsc::channel(4);
    {
        let mut st = core.lock();
        st.events.seq = 7;
        st.machines.push(machine.clone());
        core.subscribe(&mut st, Filter::default(), Sink::Plain { tx, behind: Arc::new(AtomicBool::new(false)) });
        core.subscribe(
            &mut st,
            Filter { agent: Some("a1".into()), ..Default::default() },
            Sink::Plain { tx: filtered_tx, behind: Arc::new(AtomicBool::new(false)) },
        );
    }
    let (frames, _rx) = mpsc::unbounded_channel();
    let line = Line::new(frames, &json!({}));
    mirror_events(&core, &machine, &line, b"{\"method\":\"missed\",\"params\":{\"seq\":9999,\"agents\":[]}}\n");
    let msg: Value = serde_json::from_str(&rx.try_recv().expect("local missed notification")).unwrap();
    assert_eq!(msg["method"], "missed");
    assert_eq!(msg["params"]["seq"], 7);
    assert!(filtered_rx.try_recv().is_err());
    mirror_replace(&core, &machine, vec![json!({"address":"a1", "state":"live", "status":{"state":"working"}})]);
    rx.try_recv().unwrap();
    let conn = Arc::new(Conn::default());
    conn.with(|out| {
        out.open(1);
        assert!(out.data_lines(1, &vec![b'\n'; wire::MAX_PENDING]));
    });
    {
        let mut st = core.lock();
        core.subscribe(
            &mut st,
            Filter { agent: Some("renamed/a1".into()), ..Default::default() },
            Sink::Framed { conn: conn.clone(), channel: 1 },
        );
        st.machines[0].name = "renamed".into();
        rename_mirror(&core, &mut st, &machine.id, "rohan", "renamed");
    }
    let mut bytes = Vec::new();
    conn.with(|out| {
        while let Some(frame) = out.next_frame() {
            bytes.extend_from_slice(&frame[wire::HEADER..]);
        }
    });
    let missed = bytes
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find(|line| line["method"] == "missed")
        .expect("backpressure snapshot");
    assert_eq!(missed["params"]["agents"][0]["address"], "renamed/a1");
    let removed: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
    let created: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
    assert_eq!(removed["params"]["agent"], "rohan/a1");
    assert_eq!(removed["params"]["type"], "removed");
    assert_eq!(created["params"]["agent"], "renamed/a1");
    assert_eq!(created["params"]["data"]["status"]["state"], "working");
    mirror_events(
        &core,
        &machine,
        &line,
        b"{\"method\":\"event\",\"params\":{\"type\":\"status\",\"agent\":\"a1\",\"data\":{\"status\":{\"state\":\"blocked\"}}}}\n",
    );
    let status: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
    assert_eq!(status["params"]["agent"], "renamed/a1");
    assert_eq!(core.lock().mirrors[&machine.id]["renamed/a1"]["status"]["state"], "blocked");
    core.lock().machines.clear();
    mirror_event(&core, &machine, json!({"type": "doc", "data": {"name": "app", "version": 1}}));
    assert!(rx.try_recv().is_err(), "removed machines must not emit doc events");
    drop(core);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn remote_handoff_localizes_from_address_and_routes_into() {
    let root =
        crate::test_tmp().join(format!("h2-handoff-remote-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let machine = Machine {
        name: "wsl".into(),
        target: "wsl".into(),
        via: false,
        temporary: false,
        session: None,
        id: "wsl-id".into(),
        host: "wsl-host".into(),
        version: "test".into(),
        keeps_running_after_logout: None,
        logout_linger_user: None,
    };
    core.lock().machines.push(machine);

    // 1. Transcript `Entry::Handoff` must localize `from_address` while leaving non-address `source` fields intact.
    let read_reply = localize(
        &core,
        "wsl",
        &[],
        json!({
            "entries": [{
                "kind": "handoff",
                "turn": 0,
                "handoff_kind": "side-chat",
                "from_address": "t22",
                "from_provider": "claude",
                "from_turns": "1-3"
            }],
            "config_options": [{
                "id": "model",
                "name": "Model",
                "kind": "select",
                "current_value": "opus",
                "source": "legacy_model"
            }]
        }),
    );
    assert_eq!(read_reply["entries"][0]["from_address"], "wsl/t22");
    assert_eq!(read_reply["config_options"][0]["source"], "legacy_model");

    // 2. `HandoffResult` localizes `target`, `source`, and `lineage.parent`.
    let ho_reply = localize(
        &core,
        "wsl",
        &[],
        json!({
            "target": "a4",
            "target_kind": "agent",
            "kind": "side-chat",
            "source": "t22",
            "lineage": { "kind": "side-chat", "parent": "t22" }
        }),
    );
    assert_eq!(ho_reply["target"], "wsl/a4");
    assert_eq!(ho_reply["source"], "wsl/t22");
    assert_eq!(ho_reply["lineage"]["parent"], "wsl/t22");

    // 3. `route` for remote `agent.handoff` strips matching machine prefix from both `source` and `into`.
    let routed = route(&core, "agent.handoff", &json!({ "source": "wsl/a4", "into": "wsl/t22", "kind": "handoff" }))
        .unwrap()
        .expect("routed to wsl");
    assert_eq!(routed.1["source"], "a4");
    assert_eq!(routed.1["into"], "t22");

    // 4. `route` for remote `ai.handoff_recommend` and `checkpoint.bisect` strips matching machine prefix.
    let rec_routed =
        route(&core, "ai.handoff_recommend", &json!({ "source": "wsl/a4", "installedPresets": ["claude", "codex"] }))
            .unwrap()
            .expect("ai.handoff_recommend routed to wsl");
    assert_eq!(rec_routed.1["source"], "a4");

    let bisect_routed =
        route(&core, "checkpoint.bisect", &json!({ "target": "wsl/t22", "query": "which turn broke auth?" }))
            .unwrap()
            .expect("checkpoint.bisect routed to wsl");
    assert_eq!(bisect_routed.1["target"], "t22");

    // 5. Cron RPC replies are opaque so `localize()` never prefixes `CronJob.agent` (e.g. `"claude"`)
    //    or `CronRemoveResult.removed` (a job ID) with `<machine>/`.
    for m in [
        "cron.list",
        "cron.get",
        "cron.create",
        "cron.edit",
        "cron.pause",
        "cron.resume",
        "cron.run",
        "cron.runs",
        "cron.rm",
        "cron.tick",
        "doc.get",
        "ai.status",
    ] {
        assert!(is_opaque_remote_reply(m), "{m} must skip address localization");
    }
    for m in ["agent.list", "agent.get", "agent.run", "terminal.list", "terminal.run", "agent.handoff"] {
        assert!(!is_opaque_remote_reply(m), "{m} must continue localizing remote addresses");
    }

    // 6. Multi-device cron routing: `on: "local"` stays local, `<machine>/<job>` routes and strips,
    //    unknown `<prefix>/...` stays local, and `annotate_cron_reply` stamps `machine` without touching `agent`.
    assert!(route(&core, "cron.list", &json!({ "all": true, "on": "local" })).unwrap().is_none());
    let cron_on = route(&core, "cron.create", &json!({ "schedule": "manual", "agent": "claude", "on": "wsl" }))
        .unwrap()
        .expect("cron.create routed to wsl");
    assert!(cron_on.1.get("on").is_none());
    assert_eq!(cron_on.1["agent"], "claude");

    let cron_ref = route(&core, "cron.run", &json!({ "job": "wsl/#2", "target": "wsl/a4" }))
        .unwrap()
        .expect("cron.run with machine prefix routed to wsl");
    assert_eq!(cron_ref.1["job"], "#2");
    assert_eq!(cron_ref.1["target"], "a4");

    assert!(route(&core, "cron.get", &json!({ "job": "team/nightly-sync" })).unwrap().is_none());

    let mut list_reply = json!({
        "jobs": [{ "id": "c1", "agent": "claude", "name": "nightly" }],
        "running_count": 0,
        "scheduler_running": true
    });
    super::cron::annotate_cron_reply("cron.list", "wsl", &mut list_reply);
    assert_eq!(list_reply["jobs"][0]["machine"], "wsl");
    assert_eq!(list_reply["jobs"][0]["agent"], "claude");

    let mut run_reply = json!({
        "job": { "id": "c1", "agent": "codex" },
        "run": { "run_id": "r1", "job_id": "c1" }
    });
    super::cron::annotate_cron_reply("cron.run", "wsl", &mut run_reply);
    assert_eq!(run_reply["job"]["machine"], "wsl");
    assert_eq!(run_reply["job"]["agent"], "codex");
    assert_eq!(run_reply["run"]["machine"], "wsl");

    drop(core);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn deadline_for_covers_pair_mailbox_wait_timeouts() {
    let root =
        crate::test_tmp().join(format!("h2-wait-deadline-{}-{}", std::process::id(), crate::platform::random_hex()));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let base = crate::config::load(&core.paths.config).unwrap_or_default().machine_timeout();

    let legacy = deadline_for(&core, "pair.mailbox", &json!({"action": "wait", "dispatchId": "dp_1", "after": 0}));
    assert_eq!(legacy, base + Duration::from_secs(30));
    let explicit = deadline_for(&core, "pair.mailbox", &json!({"action": "wait", "timeout": 600}));
    assert_eq!(explicit, base + Duration::from_secs(615));
    let settled = deadline_for(&core, "pair.mailbox", &json!({"action": "wait", "untilSettled": true}));
    assert_eq!(settled, base + Duration::from_secs(615));
    let clamped = deadline_for(&core, "pair.mailbox", &json!({"action": "wait", "timeout": 9999}));
    assert_eq!(clamped, base + Duration::from_secs(615));
    let inbox = deadline_for(&core, "pair.mailbox", &json!({"action": "inbox"}));
    assert_eq!(inbox, base);

    drop(core);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn deadline_for_covers_worktree_runs_but_not_off() {
    let root = crate::test_tmp().join(format!(
        "h2-worktree-deadline-{}-{}",
        std::process::id(),
        crate::platform::random_hex()
    ));
    let paths = Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let base = crate::config::load(&core.paths.config).unwrap_or_default().machine_timeout();
    for method in ["terminal.run", "agent.run"] {
        for mode in ["always", "auto", " ALWAYS "] {
            let deadline = deadline_for(&core, method, &json!({"worktree": mode}));
            assert_eq!(deadline, base + Duration::from_secs(300), "{method} {mode}");
        }
        for params in [
            json!({"worktree": "off"}),
            json!({"worktree": " OFF "}),
            json!({"worktree": ""}),
            json!({"worktree": null}),
            json!({}),
        ] {
            assert_eq!(deadline_for(&core, method, &params), base, "{method} {params}");
        }
    }
    let waited = deadline_for(&core, "terminal.run", &json!({"worktree": "always", "wait": true, "timeout": 10}));
    assert_eq!(waited, base + Duration::from_secs(310));
    let other = deadline_for(&core, "terminal.list", &json!({"worktree": "always"}));
    assert_eq!(other, base, "only terminal.run/agent.run get the worktree grace");

    drop(core);
    std::fs::remove_dir_all(root).unwrap();
}
