use super::*;

#[test]
fn startup_errors_keep_the_cores_message_and_recovery_hint() {
    let stderr = json!({"error": {
        "kind": "unavailable", "message": "the core pipe cannot be accessed",
        "hint": "stop it with h2 server stop in an elevated terminal"
    }})
    .to_string();
    assert_eq!(
        crate::hc_mux::connect_error(&stderr).unwrap().to_string(),
        "the core pipe cannot be accessed\n\nstop it with h2 server stop in an elevated terminal"
    );
    assert!(crate::hc_mux::connect_error("not JSON").is_none());
}

#[test]
fn the_event_stream_keeps_the_terminals_as_the_core_has_them() {
    let event = |seq: u64, kind: &str, t: &str, data: Value| {
        format!(
            "{}\n",
            json!({"method": "event", "params": {"seq": seq, "type": kind, "terminal": t, "data": data}})
        )
    };
    let rec =
        |a: &str| json!({"address": a, "state": "live", "title": "", "labels": {}, "status": null});
    let mut lines = EventLines::new(&json!({"seq": 5, "terminals": [rec("t1")]}));
    let addresses = |l: &EventLines| {
        l.live()["terminals"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["address"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(addresses(&lines), ["t1"]);
    assert!(
        !lines
            .push(event(5, "title", "t1", json!({"title": "old"})).as_bytes())
            .terminals,
        "not newer than the snapshot"
    );
    let got = lines.push(
        format!(
            "{}{}",
            event(6, "created", "t2", rec("t2")),
            event(7, "title", "t1", json!({"title": "hi"}))
        )
        .as_bytes(),
    );
    assert!(got.terminals && !got.docs);
    assert_eq!(addresses(&lines), ["t1", "t2"]);
    assert_eq!(lines.live()["terminals"][0]["title"], "hi");
    lines.push(
        event(
            8,
            "status",
            "t2",
            json!({"status": {"state": "working"}, "records": {}, "reported": true}),
        )
        .as_bytes(),
    );
    lines.push(
        event(
            9,
            "foreground",
            "t2",
            json!({"pid": 7, "name": "vim", "argv": ["vim"], "cwd": "/src"}),
        )
        .as_bytes(),
    );
    assert_eq!(lines.live()["terminals"][1]["status"]["state"], "working");
    assert_eq!(lines.live()["terminals"][1]["foreground"]["cwd"], "/src");
    lines.push(
        event(
            10,
            "finished",
            "t1",
            json!({"reason": "exited", "exit_code": 0, "signal": null, "finished_ms": 1}),
        )
        .as_bytes(),
    );
    assert_eq!(addresses(&lines), ["t2"], "finished: no longer live");
    lines.push(event(11, "removed", "t2", json!({})).as_bytes());
    assert!(addresses(&lines).is_empty());
    let missed = format!(
        "{}\n",
        json!({"method": "missed", "params": {"seq": 20, "terminals": [rec("t9")]}})
    );
    let got = lines.push(missed.as_bytes());
    assert!(got.terminals && got.docs, "missed: everything again");
    assert_eq!(addresses(&lines), ["t9"]);
    assert!(
        lines
            .push(
                format!(
                    "{}\n",
                    json!({"method": "event", "params": {"seq": 21, "type": "doc"}})
                )
                .as_bytes()
            )
            .docs
    );
}

#[test]
fn a_seen_write_stays_known_under_a_later_lower_one() {
    let labels = |seq: u64, seen: &str| {
        format!(
            "{}\n",
            json!({"method": "event", "params": {"seq": seq, "type": "labels", "terminal": "t1", "data": {"labels": {"herdr.seen": seen}}}})
        )
    };
    let mut lines = EventLines::new(
        &json!({"seq": 1, "terminals": [{"address": "t1", "state": "live", "labels": {}}]}),
    );
    assert_eq!(
        lines.take_seen(),
        (HashMap::new(), true),
        "a snapshot: can't tell"
    );
    // Ours (5), then another client's mark unread (4), in one drain.
    lines.push(format!("{}{}", labels(2, "5"), labels(3, "4")).as_bytes());
    assert_eq!(lines.live()["terminals"][0]["labels"]["herdr.seen"], "4");
    assert_eq!(
        lines.take_seen(),
        (HashMap::from([("t1".to_owned(), 5)]), false)
    );
    assert_eq!(lines.take_seen(), (HashMap::new(), false));
    lines.push(
        format!(
            "{}\n",
            json!({"method": "missed", "params": {"seq": 9, "terminals": []}})
        )
        .as_bytes(),
    );
    assert!(lines.take_seen().1, "missed: can't tell");
}

#[test]
fn parent_addresses_match_the_viewing_cores_terminal_addresses() {
    let lines = EventLines::new(&json!({"terminals": [
        {"address": "beta/t2", "state": "live", "parent": "host-local/t1"},
        {"address": "beta/t3", "state": "live", "parent": "host-alpha/t4"},
        {"address": "beta/t6", "state": "live", "parent": "t7"},
        {"address": "t10", "state": "live", "parent": "alpha-id/t4"},
        {"address": "t11", "state": "live", "parent": "local-id/t1"},
        {"address": "t12", "state": "live", "parent": "alpha/t4"},
        {"address": "t13", "state": "live", "parent": "unknown/t1"},
        {"address": "t14", "state": "live", "parent": null},
        {"address": "t15", "state": "live", "parent": "shared-host/t4"},
        {"address": "t16", "state": "live", "parent": "beta/t4"}
    ]}));
    let hello = json!({"core": {"id": "local-id", "name": "host-local"}});
    let machines = json!({"machines": [
        {"name": "alpha", "id": "alpha-id", "host": "host-alpha"},
        {"name": "beta", "id": "beta-id", "host": "host-beta"},
        {"name": "gamma", "id": "gamma-id", "host": "shared-host"},
        {"name": "delta", "id": "delta-id", "host": "shared-host"},
        {"name": "epsilon", "id": "epsilon-id", "host": "beta"}
    ]});
    let parents = |machines: &Value| {
        lines.live_for(&hello, machines)["terminals"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["parent"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        parents(&machines),
        vec![
            json!("t1"),
            json!("alpha/t4"),
            json!("t7"),
            json!("alpha/t4"),
            json!("t1"),
            json!("alpha/t4"),
            json!("unknown/t1"),
            Value::Null,
            json!("shared-host/t4"),
            json!("beta/t4"),
        ]
    );
}

#[test]
fn document_and_missed_events_survive_arbitrary_frame_boundaries() {
    for line in [
        b"{\"method\":\"event\",\"params\":{\"type\":\"doc\"}}\n".as_slice(),
        b"{\"method\":\"missed\",\"params\":{\"terminals\":[]}}\n".as_slice(),
    ] {
        for at in 1..line.len() {
            let mut lines = EventLines::default();
            assert!(!lines.push(&line[..at]).docs);
            assert!(lines.push(&line[at..]).docs);
            assert!(lines.pending_is_empty());
        }
        let mut lines = EventLines::default();
        let mut refresh = false;
        for chunk in line.chunks(3) {
            refresh |= lines.push(chunk).docs;
        }
        assert!(refresh);
    }
    let mut old = EventLines::default();
    old.push(b"{\"method\":\"mis");
    let mut replacement = EventLines::default();
    assert!(replacement.push(b"{\"method\":\"missed\"}\n").docs);
}

#[test]
fn calls_after_disconnect_fail_without_waiting_for_a_reply() {
    let (writer, _frames) = mpsc::channel();
    let (_lost_tx, lost) = async_channel::bounded(1);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--help")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let core = Core {
        hello: Value::Null,
        writer,
        routes: Arc::new(Mutex::new(Routes {
            closed: true,
            ..Default::default()
        })),
        next_id: AtomicU64::new(1),
        child: Mutex::new(Some(child)),
        lost,
        mux: None,
    };
    let start = std::time::Instant::now();
    assert!(
        core.call("doc.get", json!({"name":"herdr2-app"}))
            .unwrap_err()
            .to_string()
            .contains("lost the core")
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(core.routes.lock().unwrap().replies.is_empty());
}

#[test]
fn run_sends_initial_size_and_display_together() {
    let (writer, frames) = mpsc::channel();
    let (_lost_tx, lost) = async_channel::bounded(1);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--help")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let core = Core {
        hello: Value::Null,
        writer,
        routes: Arc::new(Mutex::new(Routes::default())),
        next_id: AtomicU64::new(1),
        child: Mutex::new(Some(child)),
        lost,
        mux: None,
    };
    let routes = core.routes.clone();
    let display = json!({"fg": "#25272c", "bg": "#ffffff", "cursor": "#25272c", "cell": [9, 18]});
    let expected = display.clone();
    let peer = std::thread::spawn(move || {
        let frame = frames.recv().unwrap();
        let request: Value = serde_json::from_slice(&frame[herdr_proto::wire::HEADER..]).unwrap();
        assert_eq!(request["method"], "terminal.run");
        assert_eq!(request["params"]["size"], json!({"cols": 80, "rows": 24}));
        assert_eq!(request["params"]["display"], expected);
        routes
            .lock()
            .unwrap()
            .replies
            .remove(&request["id"].as_u64().unwrap())
            .unwrap()
            .send(Ok(json!({"address": "t1"})))
            .unwrap();
    });
    assert_eq!(
        core.run(vec![], None, json!({}), None, Some((80, 24)), display)
            .unwrap(),
        "t1"
    );
    peer.join().unwrap();
}

#[test]
fn run_ext_sends_worktree_and_returns_actual_cwd() {
    let (writer, frames) = mpsc::channel();
    let (_lost_tx, lost) = async_channel::bounded(1);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--help")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let core = Core {
        hello: Value::Null,
        writer,
        routes: Arc::new(Mutex::new(Routes::default())),
        next_id: AtomicU64::new(1),
        child: Mutex::new(Some(child)),
        lost,
        mux: None,
    };
    let routes = core.routes.clone();
    let peer = std::thread::spawn(move || {
        let frame = frames.recv().unwrap();
        let request: Value = serde_json::from_slice(&frame[herdr_proto::wire::HEADER..]).unwrap();
        assert_eq!(request["method"], "terminal.run");
        assert_eq!(request["params"]["worktree"], json!("always"));
        assert_eq!(request["params"]["worktree_name"], json!("feat/custom"));
        routes
            .lock()
            .unwrap()
            .replies
            .remove(&request["id"].as_u64().unwrap())
            .unwrap()
            .send(Ok(
                json!({"address": "t1", "cwd": "/state/worktrees/sessions/repo-abc"}),
            ))
            .unwrap();
    });
    let (address, cwd) = core
        .run_ext(
            vec![],
            None,
            json!({}),
            None,
            None,
            json!({}),
            Some("always"),
            Some("feat/custom"),
        )
        .unwrap();
    peer.join().unwrap();
    assert_eq!(address, "t1");
    assert_eq!(cwd.as_deref(), Some("/state/worktrees/sessions/repo-abc"));
}

#[test]
fn replies_are_tagged_only_on_capable_attach_channels() {
    let (writer, frames) = mpsc::channel();
    let (_lost_tx, lost) = async_channel::bounded(1);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--help")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let core = Core {
        hello: Value::Null,
        writer,
        routes: Arc::new(Mutex::new(Routes::default())),
        next_id: AtomicU64::new(1),
        child: Mutex::new(Some(child)),
        lost,
        mux: None,
    };
    core.routes.lock().unwrap().automatic_input.insert(7);
    core.automatic_input(7, b"\x1b");
    core.automatic_input(7, b"[48;24;80t");
    core.input(7, b"x");
    core.automatic_input(8, b"old core reply");
    core.automatic_input(7, b"");
    let sent: Vec<_> = frames
        .try_iter()
        .map(|frame| (frame[4], frame[herdr_proto::wire::HEADER..].to_vec()))
        .collect();
    assert_eq!(
        sent,
        vec![
            (AUTOMATIC_INPUT, b"\x1b".to_vec()),
            (AUTOMATIC_INPUT, b"[48;24;80t".to_vec()),
            (DATA, b"x".to_vec()),
            (DATA, b"old core reply".to_vec()),
        ]
    );
}

#[test]
#[ignore = "requires an isolated H2_SESSION=test-* and a running h2 on PATH"]
fn two_app_viewers_answer_queries_without_idle_size_theft() {
    assert!(std::env::var("H2_SESSION").unwrap().starts_with("test-"));
    let root = std::path::PathBuf::from(std::env::var_os("XDG_STATE_HOME").unwrap());
    std::fs::create_dir_all(&root).unwrap();
    let core = Core::connect().unwrap();
    let program = format!(
        "stty raw -echo; cat </dev/tty > {0}/received & printf ready; for n in 0 1 2; do \
         while [ ! -e {0}/query$n ]; do sleep 0.02; done; \
         printf '\\033[?2048l\\033[?2048h\\033_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\\033\\\\'; done; wait",
        root.display()
    );
    let result = core
        .call("terminal.run", json!({"argv": ["sh", "-c", program]}))
        .unwrap();
    let t = result["address"].as_str().unwrap();
    let idle = core.attach(t, 80, 24, json!({})).unwrap();
    let leader = core.attach(t, 100, 30, json!({})).unwrap();
    let capable = core
        .routes
        .lock()
        .unwrap()
        .automatic_input
        .contains(&idle.channel);
    let mut idle_vt = crate::vt::Vt::new(80, 24);
    let mut leader_vt = crate::vt::Vt::new(100, 30);
    idle_vt.resize(80, 24, 10, 20);
    leader_vt.resize(100, 30, 10, 20);
    for round in 0..3 {
        std::fs::write(root.join(format!("query{round}")), "").unwrap();
        for (name, viewer, vt, expected) in [
            ("idle", &idle, &mut idle_vt, if capable { 100 } else { 80 }),
            ("leader", &leader, &mut leader_vt, 100),
        ] {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut replies = Vec::new();
            while !replies.windows(3).any(|w| w == b";OK") {
                assert!(
                    std::time::Instant::now() < deadline,
                    "query never reached {name}"
                );
                match viewer.stream.try_recv() {
                    Ok(Stream::Data(bytes)) => {
                        vt.write(&bytes);
                        core.credit(viewer.channel, bytes.len());
                        replies.extend(vt.take_replies());
                    }
                    Ok(_) => panic!("viewer disconnected"),
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
            core.automatic_input(viewer.channel, &replies);
            let size = core.call("terminal.get", json!({"terminal": t})).unwrap();
            eprintln!(
                "round {round} {name}: {}x{}, replies {:?}",
                size["cols"],
                size["rows"],
                String::from_utf8_lossy(&replies)
            );
            assert_eq!(size["cols"], expected);
        }
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let received = std::fs::read(root.join("received")).unwrap_or_default();
        if received.windows(3).filter(|w| *w == b";OK").count() == 6 {
            eprintln!(
                "program received six kitty replies (two per query): {:?}",
                String::from_utf8_lossy(&received)
            );
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    core.call("terminal.kill", json!({"terminal": t})).unwrap();
}

fn hello(generation: u64, version: &str, methods: &[&str]) -> Value {
    json!({ "generation": generation, "version": version, "methods": methods })
}

#[test]
fn a_core_serves_the_app_by_generation_version_and_methods() {
    assert_eq!(check(&hello(1, "9.9.9", USES)), Ok(()));
    assert_eq!(
        check(&hello(1, "0.0.0", USES)),
        Err(Mismatch::TooOld {
            have: "0.0.0".into(),
            need: core_min().into()
        })
    );
    assert_eq!(
        check(&hello(2, "9.9.9", USES)),
        Err(Mismatch::Newer { generation: 2 })
    );
    assert_eq!(
        check(&hello(1, "9.9.9", &["terminal.run"])),
        Err(Mismatch::Missing(
            USES[1..].iter().map(|m| m.to_string()).collect()
        ))
    );
    // 0.10 is newer than 0.9 (numbers, not text).
    assert!(semver("0.10.0") > semver("0.9.3"));
}

#[test]
fn event_lines_tracks_acp_agents_and_normalizes_parents() {
    let mut lines = EventLines::new(&json!({
        "seq": 10,
        "terminals": [{"address": "t1", "state": "live"}],
        "agents": [{"address": "wsl/a6", "state": "live", "parent": "win-id/t1", "status": {"state": "idle"}, "turn": 1, "labels": {"herdr.seen": "1"}}],
    }));
    let (seen, resynced) = lines.take_seen();
    assert!(seen.is_empty() && resynced);

    let ev = |seq: u64, kind: &str, agent: &str, data: Value| {
        format!(
            "{}\n",
            json!({"jsonrpc": "2.0", "method": "event", "params": {"seq": seq, "type": kind, "agent": agent, "data": data}})
        )
    };
    let mut stream = String::new();
    stream.push_str(&ev(11, "created", "a1", json!({"address": "a1", "state": "live", "parent": "t1", "status": {"state": "starting"}, "turn": 0, "labels": {}})));
    stream.push_str(&ev(
        12,
        "status",
        "a1",
        json!({
            "status": {"state": "blocked", "kind": "permission"},
            "records": {},
            "reported": true,
            "pending_permission": {"request_id": "r1", "title": "Allow bash"},
            "inbox_len": 2,
            "inbox": [
                {"id": 10, "text": "first queued", "queued_ms": 1000},
                {"id": 11, "text": "second queued", "from": "a2", "queued_ms": 2000}
            ]
        }),
    ));
    stream.push_str(&ev(
        13,
        "transcript",
        "a1",
        json!({"kind": "assistant", "text": "hello"}),
    ));
    stream.push_str(&ev(
        14,
        "labels",
        "a1",
        json!({"labels": {"herdr.seen": "4"}}),
    ));
    stream.push_str(&ev(15, "turn", "a1", json!({"turn": 4, "state": "idle"})));
    stream.push_str(&ev(
        16,
        "finished",
        "wsl/a6",
        json!({"reason": "exited", "exit_code": 0, "signal": null, "finished_ms": 999}),
    ));

    let pushed = lines.push(stream.as_bytes());
    assert!(pushed.terminals);
    let (seen, resynced) = lines.take_seen();
    assert!(!resynced);
    assert_eq!(seen.get("a1"), Some(&4));

    let hello = json!({"core": {"id": "win-id", "name": "win"}});
    let machines = json!({"machines": [{"id": "wsl-id", "name": "wsl", "host": "wsl-host"}]});
    let live = lines.live_for(&hello, &machines);
    assert_eq!(live["terminals"].as_array().unwrap().len(), 1);
    let agents = live["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0]["address"], "a1");
    assert_eq!(agents[0]["status"]["state"], "blocked");
    assert_eq!(agents[0]["pending_permission"]["request_id"], "r1");
    assert_eq!(agents[0]["inbox_len"], 2);
    assert_eq!(agents[0]["inbox"].as_array().unwrap().len(), 2);
    assert_eq!(agents[0]["inbox"][1]["from"], "a2");
    assert_eq!(agents[0]["transcript_seq"], 1);
    assert_eq!(agents[0]["turn"], 4);

    let cleared = lines.push(
        ev(
            17,
            "status",
            "a1",
            json!({
                "status": {"state": "idle"},
                "records": {},
                "reported": true,
                "pending_permission": null,
                "inbox_len": 0,
                "inbox": []
            }),
        )
        .as_bytes(),
    );
    assert!(cleared.terminals);
    let live_cleared = lines.live_for(&hello, &machines);
    assert_eq!(live_cleared["agents"][0]["inbox_len"], 0);
    assert_eq!(live_cleared["agents"][0]["inbox"], json!([]));

    let missed = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "method": "missed",
            "params": {
                "seq": 20,
                "terminals": [],
                "agents": [{"address": "wsl/a9", "state": "live", "parent": "win/t1"}],
            }
        })
    );
    let pushed = lines.push(missed.as_bytes());
    assert!(pushed.docs && pushed.terminals);
    let live2 = lines.live_for(&hello, &machines);
    assert_eq!(live2["agents"][0]["parent"], "t1");
}

#[test]
fn restarted_and_labels_preserve_and_bump_transcript_and_checkpoint_seqs() {
    let mut lines = EventLines::new(&json!({
        "seq": 1,
        "terminals": [],
        "agents": [{"address": "a1", "state": "live", "status": {"state": "idle"}, "turn": 5, "labels": {}}],
    }));
    let ev = |seq: u64, kind: &str, agent: &str, data: Value| {
        format!(
            "{}\n",
            json!({"jsonrpc": "2.0", "method": "event", "params": {"seq": seq, "type": kind, "agent": agent, "data": data}})
        )
    };
    let hello = json!({"core": {"id": "local", "name": "local"}});
    let machines = json!({"machines": []});

    // Initial transcript & checkpoint updates set seqs to 2 and 1.
    let mut stream = String::new();
    stream.push_str(&ev(
        2,
        "transcript",
        "a1",
        json!({"entry": {"kind": "user", "turn": 5, "text": "hi"}}),
    ));
    stream.push_str(&ev(
        3,
        "transcript",
        "a1",
        json!({"entry": {"kind": "assistant", "turn": 5, "text": "ok"}}),
    ));
    stream.push_str(&ev(4, "checkpoint", "a1", json!({"turn": 5})));
    lines.push(stream.as_bytes());
    let a = &lines.live_for(&hello, &machines)["agents"][0];
    assert_eq!(a["transcript_seq"], 2);
    assert_eq!(a["checkpoint_seq"], 1);

    // Label record replacement must preserve existing seqs rather than wiping them.
    lines.push(ev(5, "labels", "a1", json!({
        "labels": {"herdr.seen": "5"},
        "record": {"address": "a1", "state": "live", "status": {"state": "idle"}, "turn": 5, "labels": {"herdr.seen": "5"}}
    })).as_bytes());
    let a = &lines.live_for(&hello, &machines)["agents"][0];
    assert_eq!(a["transcript_seq"], 2);
    assert_eq!(a["checkpoint_seq"], 1);

    // Rollback emits restarted -> transcript -> checkpoint: seqs must increase monotonically.
    let mut rb = String::new();
    rb.push_str(&ev(6, "restarted", "a1", json!({"address": "a1", "state": "live", "status": {"state": "idle"}, "turn": 4, "labels": {}})));
    rb.push_str(&ev(
        7,
        "transcript",
        "a1",
        json!({"entry": {"kind": "rewind", "to_turn": 4, "restore_files": true}}),
    ));
    rb.push_str(&ev(
        8,
        "checkpoint",
        "a1",
        json!({"rewound_to": 4, "restored_files": true}),
    ));
    lines.push(rb.as_bytes());
    let a = &lines.live_for(&hello, &machines)["agents"][0];
    assert_eq!(a["turn"], 4);
    assert_eq!(a["transcript_seq"], 4);
    assert_eq!(a["checkpoint_seq"], 3);
}

#[test]
fn paused_inbox_syncs_from_status_events_and_clears_on_finish() {
    let mut lines = EventLines::new(&json!({
        "seq": 1,
        "terminals": [],
        "agents": [{
            "address": "a1",
            "state": "live",
            "status": {"state": "idle"},
            "turn": 2,
            "labels": {},
            "paused_inbox": [{"id": 7, "text": "resume me", "queued_ms": 100}]
        }],
    }));
    let ev = |seq: u64, kind: &str, agent: &str, data: Value| {
        format!(
            "{}\n",
            json!({"jsonrpc": "2.0", "method": "event", "params": {"seq": seq, "type": kind, "agent": agent, "data": data}})
        )
    };
    let hello = json!({"core": {"id": "local", "name": "local"}});
    let machines = json!({"machines": []});

    let a = &lines.live_for(&hello, &machines)["agents"][0];
    assert_eq!(a["paused_inbox"].as_array().unwrap().len(), 1);
    assert_eq!(a["paused_inbox"][0]["text"], "resume me");

    lines.push(
        ev(
            2,
            "status",
            "a1",
            json!({
                "status": {"state": "working"},
                "records": {},
                "reported": true,
                "pending_permission": null,
                "inbox_len": 1,
                "inbox": [{"id": 8, "text": "resume me", "queued_ms": 100}],
                "paused_inbox": []
            }),
        )
        .as_bytes(),
    );
    let a = &lines.live_for(&hello, &machines)["agents"][0];
    assert_eq!(a["paused_inbox"].as_array().unwrap().len(), 0);
    assert_eq!(a["inbox"].as_array().unwrap().len(), 1);

    lines.push(
        ev(
            3,
            "finished",
            "a1",
            json!({"reason": "exited", "exit_code": 0, "signal": null, "finished_ms": 200}),
        )
        .as_bytes(),
    );
    assert!(
        lines.live_for(&hello, &machines)["agents"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn usage_events_ignore_transient_zero_after_nonzero_usage() {
    let mut lines = EventLines::new(&json!({
        "seq": 1,
        "terminals": [],
        "agents": [{"address": "a1", "state": "live", "status": {"state": "working"}, "turn": 1, "labels": {}}],
    }));
    let ev = |seq: u64, kind: &str, agent: &str, data: Value| {
        format!(
            "{}\n",
            json!({"jsonrpc": "2.0", "method": "event", "params": {"seq": seq, "type": kind, "agent": agent, "data": data}})
        )
    };
    let hello = json!({"core": {"id": "local", "name": "local"}});
    let machines = json!({"machines": []});

    // Fresh session accepts initial 0 / 1M.
    let p = lines.push(ev(2, "usage", "a1", json!({"used": 0, "size": 1_000_000})).as_bytes());
    assert!(p.terminals);
    assert_eq!(
        lines.live_for(&hello, &machines)["agents"][0]["context_usage"],
        json!({"used": 0, "size": 1_000_000})
    );

    // Real usage updates to 203654 / 1M.
    let p = lines.push(
        ev(
            3,
            "usage",
            "a1",
            json!({"used": 203_654, "size": 1_000_000}),
        )
        .as_bytes(),
    );
    assert!(p.terminals);
    assert_eq!(
        lines.live_for(&hello, &machines)["agents"][0]["context_usage"],
        json!({"used": 203_654, "size": 1_000_000})
    );

    // Transient 0 / 1M does not overwrite non-zero usage and is a no-op.
    let p = lines.push(ev(4, "usage", "a1", json!({"used": 0, "size": 1_000_000})).as_bytes());
    assert!(!p.terminals);
    assert_eq!(
        lines.live_for(&hello, &machines)["agents"][0]["context_usage"],
        json!({"used": 203_654, "size": 1_000_000})
    );

    // Label record replacement from an older core carrying `used: 0` also preserves non-zero usage.
    lines.push(ev(5, "labels", "a1", json!({
        "labels": {"herdr.seen": "1"},
        "record": {"address": "a1", "state": "live", "status": {"state": "working"}, "turn": 1, "labels": {"herdr.seen": "1"}, "context_usage": {"used": 0, "size": 1_000_000}}
    })).as_bytes());
    assert_eq!(
        lines.live_for(&hello, &machines)["agents"][0]["context_usage"],
        json!({"used": 203_654, "size": 1_000_000})
    );

    // Legitimate compaction drop (positive used < previous) is still applied.
    let p = lines.push(ev(6, "usage", "a1", json!({"used": 18_000, "size": 1_000_000})).as_bytes());
    assert!(p.terminals);
    assert_eq!(
        lines.live_for(&hello, &machines)["agents"][0]["context_usage"],
        json!({"used": 18_000, "size": 1_000_000})
    );
}

#[test]
fn lineage_events_update_session_worktree_merge_flag() {
    let mut lines = EventLines::new(&json!({
        "seq": 1,
        "terminals": [],
        "agents": [{"address": "a1", "state": "live", "labels": {}, "lineage": {
            "kind": "session", "parent": "", "worktree_path": "/state/wt/a1",
            "worktree_origin": "/repo", "worktree_branch": "herdr2/session/a1"
        }}],
    }));
    let ev = |seq: u64, lineage: Value| {
        format!(
            "{}\n",
            json!({
                "jsonrpc": "2.0", "method": "event",
                "params": {"seq": seq, "type": "lineage", "agent": "a1", "data": {"lineage": lineage}}
            })
        )
    };
    let hello = json!({"core": {"id": "local", "name": "local"}});
    let machines = json!({"machines": []});
    let pushed = lines.push(ev(2, json!({
        "kind": "session", "parent": "", "worktree_path": "/state/wt/a1",
        "worktree_origin": "/repo", "worktree_branch": "herdr2/session/a1", "worktree_merged": true
    })).as_bytes());
    assert!(pushed.terminals);
    let live = lines.live_for(&hello, &machines);
    assert_eq!(live["agents"][0]["lineage"]["worktree_merged"], json!(true));
    assert_eq!(
        live["agents"][0]["lineage"]["worktree_origin"],
        json!("/repo")
    );
}

#[test]
fn run_timeout_gives_worktree_launches_extra_time() {
    assert_eq!(Core::run_timeout(None), Duration::from_secs(10));
    assert_eq!(Core::run_timeout(Some("")), Duration::from_secs(10));
    assert_eq!(Core::run_timeout(Some("off")), Duration::from_secs(10));
    assert_eq!(Core::run_timeout(Some(" OFF ")), Duration::from_secs(10));
    assert_eq!(Core::run_timeout(Some("auto")), Duration::from_secs(300));
    assert_eq!(Core::run_timeout(Some("always")), Duration::from_secs(300));
    assert_eq!(
        Core::run_timeout(Some(" Always ")),
        Duration::from_secs(300)
    );
}

#[test]
fn worktree_provider_helpers_send_path_and_optional_machine() {
    let (writer, frames) = mpsc::channel::<Vec<u8>>();
    let (seen_tx, seen) = mpsc::channel();
    let (lost_tx, lost) = async_channel::bounded(1);
    std::mem::forget(lost_tx);
    let routes = Arc::new(Mutex::new(Routes::default()));
    let replies = routes.clone();
    std::thread::spawn(move || {
        for frame in frames {
            let Some(Ok(req)) = frame
                .get(herdr_proto::wire::HEADER..)
                .map(serde_json::from_slice::<Value>)
            else {
                continue;
            };
            let method = req["method"].as_str().unwrap_or_default().to_owned();
            let params = req["params"].clone();
            let _ = seen_tx.send((method.clone(), params.clone()));
            let result = json!({
                "configPath": "/tmp/workspace-providers.json",
                "providers": [],
                "entries": [],
                "addedPath": params.get("path").and_then(Value::as_str).unwrap_or_default(),
                "removedPath": params.get("path").and_then(Value::as_str).unwrap_or_default(),
            });
            let id = req["id"].as_u64().unwrap_or_default();
            if let Some(tx) = replies.lock().unwrap().replies.remove(&id) {
                let _ = tx.send(Ok(result));
            }
        }
    });
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--help")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let core = Core {
        hello: Value::Null,
        writer,
        routes,
        next_id: AtomicU64::new(1),
        child: Mutex::new(Some(child)),
        lost,
        mux: None,
    };

    let listed = core.worktree_providers_list(Some("wsl")).unwrap();
    assert_eq!(listed["configPath"], "/tmp/workspace-providers.json");
    assert_eq!(
        seen.recv().unwrap(),
        ("worktree.providers.list".into(), json!({"on": "wsl"}))
    );
    core.worktree_providers_list(None).unwrap();
    assert_eq!(
        seen.recv().unwrap(),
        ("worktree.providers.list".into(), json!({}))
    );

    core.worktree_providers_add("/repo/owner", Some("rohan"))
        .unwrap();
    assert_eq!(
        seen.recv().unwrap(),
        (
            "worktree.providers.add".into(),
            json!({"path": "/repo/owner", "on": "rohan"})
        )
    );
    core.worktree_providers_add("/repo/owner", None).unwrap();
    assert_eq!(
        seen.recv().unwrap(),
        (
            "worktree.providers.add".into(),
            json!({"path": "/repo/owner"})
        )
    );

    core.worktree_providers_remove("/repo/owner", Some("wsl"))
        .unwrap();
    assert_eq!(
        seen.recv().unwrap(),
        (
            "worktree.providers.remove".into(),
            json!({"path": "/repo/owner", "on": "wsl"})
        )
    );
}
