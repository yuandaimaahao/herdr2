use super::*;

#[test]
fn terminal_menu_preserves_clicked_target_and_uses_mod_dimensions() {
    use serde_json::json;
    let target = json!({ "pane": "p2", "terminal": "t8" });
    let stock = crate::window::terminal_menu_spec("menu", &json!({}), "pane", target.clone());
    assert_eq!(stock["width"], 220.0);
    assert_eq!(stock["height"], 260.0);
    let custom = crate::window::terminal_menu_spec(
        "personal-menu",
        &json!({"kind": "dialog", "width": 310, "height": 120}),
        "pane",
        target.clone(),
    );
    assert_eq!(custom["mod"], "personal-menu");
    assert_eq!(custom["kind"], "popup");
    assert_eq!(custom["width"], 310.0);
    assert_eq!(custom["height"], 120.0);
    assert_eq!(custom["props"], json!({"tab": "pane", "target": target}));
    let partial = crate::window::terminal_menu_spec(
        "personal-menu",
        &json!({"width": 0.4}),
        "pane",
        json!({}),
    );
    assert_eq!(partial["width"], 0.4);
    assert_eq!(partial["height"], 260.0);
}

#[test]
fn composition_focus_only_uses_visible_terminal_blocks() {
    let chrome: crate::window::Node = serde_json::from_value(serde_json::json!({
        "id": "composition", "type": "row", "children": [
            { "id": "left", "type": "block", "content": {"terminal": "t1"} },
            { "id": "right", "type": "block", "content": {"terminal": "other/t2"} },
            { "id": "hidden", "type": "block", "hidden": true, "content": {"terminal": "t3"} },
            { "id": "tabs", "type": "block", "content": {"tab": "active"} }
        ]
    }))
    .unwrap();
    assert_eq!(
        crate::window::terminal_block(&chrome, Some("left")).and_then(|n| n.terminal()),
        Some("t1")
    );
    assert_eq!(
        crate::window::terminal_block(&chrome, Some("right")).and_then(|n| n.terminal()),
        Some("other/t2")
    );
    for id in [
        None,
        Some("hidden"),
        Some("tabs"),
        Some("source-pane"),
        Some("overlay:term"),
    ] {
        assert!(crate::window::terminal_block(&chrome, id).is_none());
    }
}

#[test]
fn pane_swap_refuses_a_direction_that_is_not_a_string() {
    use serde_json::json;
    for direction in [
        json!(false),
        json!(1),
        json!(["left"]),
        json!({"to": "left"}),
    ] {
        for args in [
            json!({"direction": direction}),
            json!({"direction": direction, "target": "p2"}),
        ] {
            assert_eq!(
                crate::window::swap_by(&args),
                Err("pane.swap direction must be a string (or null to omit it)".into()),
                "{args}"
            );
        }
    }
    assert_eq!(
        crate::window::swap_by(&json!({"direction": null, "target": "p2"})),
        Ok(crate::window::SwapBy::Target("p2"))
    );
}

fn swap_model() -> crate::window::Model {
    use crate::layout::Axis;
    let mut m = crate::window::Model::default();
    m.add_space(
        "s1",
        "api",
        "/src",
        crate::window::Tab::new("c1", "", "x1", "t1"),
    );
    m.split("x1", Axis::Row, "x2", "t2");
    m.add_tab("s1", crate::window::Tab::new("c2", "", "x3", "t3"));
    m.select_tab("c1");
    m.focus_pane("x1");
    m
}

fn swap_state(m: &crate::window::Model) -> (Vec<String>, Vec<String>, Option<String>) {
    let order = |tab: &str| {
        m.tab(tab)
            .unwrap()
            .root
            .panes()
            .iter()
            .map(|n| n.id.clone())
            .collect()
    };
    (order("c1"), order("c2"), m.focused_pane())
}

#[test]
fn an_explicit_pane_swaps_with_its_neighbor_in_the_shown_tab() {
    let mut m = swap_model();
    assert_eq!(
        crate::window::swap_with_neighbor(&mut m, "x2", true, Some("x1".into())),
        Ok(())
    );
    assert_eq!(
        swap_state(&m),
        (
            vec!["x2".into(), "x1".into()],
            vec!["x3".into()],
            Some("x1".into())
        )
    );
    assert_eq!(
        crate::window::swap_with_neighbor(&mut m, "x2", true, None),
        Ok(())
    );
    assert_eq!(swap_state(&m).0, ["x2", "x1"]);
}

#[test]
fn an_explicit_pane_swap_by_direction_refuses_panes_it_cannot_place() {
    let mut m = swap_model();
    let container = m.tab("c1").unwrap().root.id.clone();
    let before = swap_state(&m);
    let cases = [
        ("nope".to_owned(), "no pane \"nope\"".to_owned()),
        (container.clone(), format!("no pane {container:?}")),
        (
            "x3".to_owned(),
            "pane.swap direction needs a pane in the shown tab, not \"x3\"".to_owned(),
        ),
    ];
    for (pane, error) in cases {
        assert_eq!(
            crate::window::swap_with_neighbor(&mut m, &pane, true, Some("x1".into())),
            Err(error),
            "{pane}"
        );
        assert_eq!(swap_state(&m), before, "{pane}");
    }
}

#[test]
fn pane_swap_takes_exactly_one_of_direction_or_target() {
    use crate::window::SwapBy;
    use serde_json::json;
    for dir in ["left", "right", "up", "down"] {
        assert_eq!(
            crate::window::swap_by(&json!({"direction": dir})),
            Ok(SwapBy::Direction(dir))
        );
    }
    assert_eq!(
        crate::window::swap_by(&json!({"target": "p2", "pane": "p1"})),
        Ok(SwapBy::Target("p2"))
    );
    assert_eq!(
        crate::window::swap_by(&json!({"direction": "left", "target": "p2"})),
        Err("pane.swap takes direction or target, not both".into())
    );
    for neither in [
        json!({}),
        json!(null),
        json!({"pane": "p1"}),
        json!({"direction": null, "target": null}),
    ] {
        assert_eq!(
            crate::window::swap_by(&neither),
            Err("pane.swap needs direction or target".into()),
            "{neither}"
        );
    }
    assert_eq!(
        crate::window::swap_by(&json!({"direction": "sideways"})),
        Err("pane.swap direction is left, right, up or down, not \"sideways\"".into())
    );
}

#[test]
fn composition_commands_never_default_to_a_source_pane() {
    use serde_json::json;
    for name in [
        "pane.split",
        "pane.close",
        "pane.detach",
        "pane.zoom",
        "pane.go",
        "pane.swap",
        "terminal.show",
    ] {
        assert!(crate::window::needs_model_pane(name, &json!({})), "{name}");
        assert!(
            crate::window::needs_model_pane(name, &json!({"pane": null})),
            "{name}"
        );
    }
    for name in [
        "pane.split",
        "pane.close",
        "pane.detach",
        "pane.zoom",
        "pane.swap",
        "terminal.show",
    ] {
        assert!(
            !crate::window::needs_model_pane(name, &json!({"pane": "explicit-pane"})),
            "{name}"
        );
    }
    assert!(crate::window::needs_model_pane(
        "pane.go",
        &json!({"pane": "explicit-pane"})
    ));
    for name in ["terminal.open", "terminal.keep"] {
        for place in ["right", "down"] {
            assert!(
                crate::window::needs_model_pane(name, &json!({"place": place})),
                "{name} {place}"
            );
        }
        assert!(!crate::window::needs_model_pane(name, &json!({})), "{name}");
        assert!(
            !crate::window::needs_model_pane(name, &json!({"place": "tab"})),
            "{name}"
        );
    }
    for name in [
        "pane.focus",
        "terminal.copy",
        "terminal.paste",
        "terminal.paste_image",
        "terminal.right_click",
    ] {
        assert!(!crate::window::needs_model_pane(name, &json!({})), "{name}");
    }
}

#[test]
fn a_folder_is_asked_again_only_when_its_answer_could_have_changed() {
    use crate::window::{FOLDER_FALLBACK, FolderCheck, recheck};
    use std::time::{Duration, Instant};
    let checked = |busy, agent, repo, ago: Duration| FolderCheck {
        at: Instant::now() - ago,
        cwd: "/src".into(),
        busy,
        agent,
        repo,
    };
    let (now, later) = (Duration::ZERO, FOLDER_FALLBACK + Duration::from_secs(1));
    assert!(recheck(None, "/src", false, false, false), "never asked");
    assert!(
        !recheck(Some(&checked(false, false, true, now)), "/src", false, false, true),
        "nothing happened"
    );
    assert!(
        recheck(Some(&checked(false, false, true, now)), "/elsewhere", false, false, false),
        "it moved"
    );
    assert!(
        recheck(Some(&checked(true, false, true, now)), "/src", false, false, false),
        "a command or turn ended"
    );
    assert!(
        !recheck(Some(&checked(false, false, true, now)), "/src", true, false, true),
        "one started"
    );
    assert!(
        recheck(Some(&checked(false, false, false, now)), "/src", false, true, true),
        "an agent just started in a directory that may now be a git repo"
    );
    assert!(
        !recheck(Some(&checked(false, true, false, now)), "/src", false, true, true),
        "already checked after agent started"
    );
    assert!(
        recheck(Some(&checked(false, false, true, later)), "/src", false, false, true),
        "a repo, a minute on, in front"
    );
    assert!(
        !recheck(Some(&checked(false, false, true, later)), "/src", false, false, false),
        "not while the window is behind"
    );
    assert!(
        !recheck(Some(&checked(false, false, false, later)), "/src", false, false, true),
        "not a repo: never on a timer"
    );
}

#[test]
fn busy_is_an_agent_working_or_a_program_in_front_of_the_shell() {
    let rec = |status: &str, shell: bool, agent: bool| serde_json::json!({ "status": status, "program": { "shell": shell, "agent": agent } });
    assert!(
        crate::window::busy(&rec("working", false, true)),
        "an agent's turn"
    );
    assert!(
        !crate::window::busy(&rec("done", false, true)),
        "an agent started from a shell, its turn over"
    );
    assert!(
        crate::window::busy(&rec("", false, false)),
        "vim in front of the shell"
    );
    assert!(
        !crate::window::busy(&rec("", true, false)),
        "the shell's prompt"
    );
}

#[test]
fn shipped_layouts_parse_and_show_what_they_promise() {
    let main = crate::window::default_layout("main");
    assert!(main.find("main").is_some() && main.find("sidebar").is_some());
    assert!(
        main.walk()
            .iter()
            .any(|n| matches!(n.content(), Some(crate::window::Content::Context { .. })))
    );
    let terminals = crate::window::default_layout("terminals");
    assert!(terminals.find("tabs").is_some());
    assert!(matches!(
        terminals.find("main").and_then(|n| n.content()),
        Some(crate::window::Content::Context { .. })
    ));
}

#[test]
fn a_finished_terminal_is_not_put_back_in_its_tab() {
    let record = |state: &str| serde_json::json!({ "state": state, "labels": { "herdr.space": "sp1", "herdr.tab": "tb1" } });
    assert!(crate::window::adoptable(
        &record("live"),
        "sp1",
        Some("tb1"),
        None
    ));
    assert!(!crate::window::adoptable(
        &record("finished"),
        "sp1",
        Some("tb1"),
        None
    ));
    assert!(!crate::window::adoptable(
        &record("live"),
        "sp2",
        Some("tb1"),
        None
    ));
    assert!(!crate::window::adoptable(
        &record("live"),
        "sp1",
        Some("tb2"),
        None
    ));
    assert!(!crate::window::adoptable(
        &serde_json::json!({ "state": "live", "address": "a1", "labels": { "herdr.space": "sp1" } }),
        "sp1",
        None,
        None
    ));
}

#[test]
fn acp_address_and_powershell_child_exit_helpers() {
    assert!(crate::window::is_acp_addr("a1"));
    assert!(crate::window::is_acp_addr("a1b"));
    assert!(crate::window::is_acp_addr("wsl/a6"));
    assert!(!crate::window::is_acp_addr("t1"));
    assert!(!crate::window::is_acp_addr("wsl/t2"));
    assert!(!crate::window::is_acp_addr("agent"));

    let rec: serde_json::Map<String, serde_json::Value> = serde_json::from_value(serde_json::json!({
        "pid": 100,
        "argv": ["powershell.exe", "-NoExit", "-Command", "& 'claude'"],
        "foreground": { "pid": 100, "argv": ["powershell.exe", "-NoExit", "-Command", "& 'claude'"] }
    })).unwrap();
    // Before seeing a child process, initial launch argv is preserved so launching CLI is recognized.
    assert_eq!(
        crate::window::effective_running_argv(&rec, false),
        Some(serde_json::json!([
            "powershell.exe",
            "-NoExit",
            "-Command",
            "& 'claude'"
        ]))
    );
    // After child agent exits back to the shell PID, revert to shell only.
    assert_eq!(
        crate::window::effective_running_argv(&rec, true),
        Some(serde_json::json!(["powershell.exe"]))
    );

    assert!(crate::window::path_within_or_eq(
        "/home/u/Work/herdr2",
        "/home/u/Work/herdr2/"
    ));
    assert!(crate::window::path_within_or_eq(
        "/home/u/Work/herdr2/herdr-app",
        "/home/u/Work/herdr2"
    ));
    assert!(!crate::window::path_within_or_eq(
        "/home/u/Work/herdr20",
        "/home/u/Work/herdr2"
    ));
    assert!(crate::window::path_matches_root(
        "/home/u/Work/herdr2/sub",
        "/home/u/Work/herdr2",
        true
    ));
    assert!(!crate::window::path_matches_root(
        "/home/u/Work/herdr2",
        "/home/u",
        true
    ));
    assert!(crate::window::path_matches_root(
        "/home/u", "/home/u", false
    ));
    assert!(!crate::window::path_matches_root(
        "/home/u/Work/herdr2",
        "/home/u/Work/herdr2/sub",
        true
    ));

    // Explicit repo boundary: a parent container folder like `/home/u/Work` must not swallow
    // an independent Git repo nested under it, while subdirectories inside the same repo still match.
    assert!(!crate::window::path_matches_root_with_repo(
        "/home/u/Work/KnowBase/Tutorial/Graphic",
        Some("/home/u/Work/KnowBase/Tutorial/Graphic"),
        "/home/u/Work",
        true,
        true,
    ));
    assert!(!crate::window::path_matches_root_with_repo(
        "/home/u/Work/KnowBase/Tutorial/Graphic/001/tutorial",
        Some("/home/u/Work/KnowBase/Tutorial/Graphic"),
        "/home/u/Work",
        true,
        true,
    ));
    assert!(crate::window::path_matches_root_with_repo(
        "/home/u/Work/KnowBase/Tutorial/Graphic/001/tutorial",
        Some("/home/u/Work/KnowBase/Tutorial/Graphic"),
        "/home/u/Work/KnowBase/Tutorial/Graphic",
        true,
        true,
    ));
    assert!(crate::window::path_matches_root_with_repo(
        "/home/u/Work/KnowBase/Tutorial/Graphic/001/tutorial",
        Some("/home/u/Work/KnowBase/Tutorial/Graphic"),
        "/home/u/Work/KnowBase/Tutorial/Graphic/001",
        true,
        true,
    ));
    assert!(crate::window::path_matches_root_with_repo(
        "/home/u/Work",
        None,
        "/home/u/Work",
        true,
        true,
    ));

    // Local filesystem `.git` detection (even before async folder_info resolves).
    let tmp = std::env::temp_dir().join(format!("herdr-nested-git-test-{}", std::process::id()));
    let work = tmp.join("Work");
    let graphic = work.join("KnowBase").join("Tutorial").join("Graphic");
    let graphic_sub = graphic.join("001").join("tutorial");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(graphic.join(".git")).unwrap();
    std::fs::create_dir_all(&graphic_sub).unwrap();
    let work_s = work.to_string_lossy();
    let graphic_s = graphic.to_string_lossy();
    let graphic_sub_s = graphic_sub.to_string_lossy();
    assert!(!crate::window::path_matches_root_with_repo(
        &graphic_s, None, &work_s, true, false
    ));
    assert!(!crate::window::path_matches_root_with_repo(
        &graphic_sub_s,
        None,
        &work_s,
        true,
        false
    ));
    assert!(crate::window::path_matches_root_with_repo(
        &graphic_sub_s,
        None,
        &graphic_s,
        true,
        false
    ));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn acp_subagents_do_not_auto_mount_tabs_by_default() {
    use serde_json::json;
    let root_acp = json!({ "address": "a1", "state": "live", "parent": null, "labels": {} });
    assert!(!crate::window::is_acp_subagent(&root_acp));
    assert!(crate::window::should_auto_mount_acp(&root_acp));

    let cli_subagent = json!({ "address": "a2", "state": "live", "parent": "t1", "labels": {} });
    assert!(crate::window::is_acp_subagent(&cli_subagent));
    assert!(!crate::window::should_auto_mount_acp(&cli_subagent));

    let remote_subagent =
        json!({ "address": "wsl/a2", "state": "live", "parent": "wsl/t13", "labels": {} });
    assert!(crate::window::is_acp_subagent(&remote_subagent));
    assert!(!crate::window::should_auto_mount_acp(&remote_subagent));

    let acp_subagent = json!({ "address": "a3", "state": "live", "parent": "a1", "labels": {} });
    assert!(crate::window::is_acp_subagent(&acp_subagent));
    assert!(!crate::window::should_auto_mount_acp(&acp_subagent));

    let drove_worker = json!({ "address": "a4", "state": "live", "parent": null, "labels": { "drove.worker": "wrk_1" } });
    assert!(crate::window::is_acp_subagent(&drove_worker));
    assert!(!crate::window::should_auto_mount_acp(&drove_worker));

    let explicit_mounted = json!({ "address": "a2", "state": "live", "parent": "t1", "labels": { "herdr.space": "sp1", "herdr.parked": "" } });
    assert!(crate::window::should_auto_mount_acp(&explicit_mounted));

    let parked_subagent = json!({ "address": "a2", "state": "live", "parent": "t1", "labels": { "herdr.space": "", "herdr.parked": "1" } });
    assert!(!crate::window::should_auto_mount_acp(&parked_subagent));
}

#[test]
fn agent_recycle_bin_preserves_and_restores_deleted_agents() {
    in_own_process("panes_and_models::agent_trash_restore_and_purge");
}

#[gpui::test]
fn agent_trash_restore_and_purge(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("agent_trash_restore_and_purge") {
        return;
    }
    let (view, cx) = open_window(
        cx,
        "unused",
        "",
        json!({
            "id": "context", "type": "block", "content": { "tab": "active" }
        }),
    );
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("space", "test", "/tmp", crate::window::Tab::new("tb1", "shell", "pa", "term-a"));
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb2", "Codex", crate::window::AppWindow::acp_pane_node("acp-p1", "a1")));
        // A second active workspace agent keeps "space" open while a1 is trashed and purged;
        // a space whose LAST workspace agent goes away now closes synchronously instead.
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb3", "Helper", crate::window::AppWindow::acp_pane_node("acp-p2", "a2")));
        this.live.insert("term-a".into(), json!({ "address": "term-a", "state": "live", "argv": ["zsh"] }));
        this.live.insert("a1".into(), json!({
            "address": "a1",
            "acp": true,
            "agent": "codex",
            "model": "gpt-5.4",
            "semantic_title": "生成单日工作总结",
            "micro_summary": "已生成 16 条提交总结",
            "state": "live",
            "keep": true,
            "cwd": "/tmp",
            "labels": { "herdr.space": "space", "herdr.tab": "tb2", "herdr.name": "coder", "drove.display": "Summarizer" }
        }));
        this.live.insert("a2".into(), json!({
            "address": "a2",
            "acp": true,
            "agent": "codex",
            "state": "live",
            "keep": true,
            "cwd": "/tmp",
            "labels": { "herdr.space": "space", "herdr.tab": "tb3" }
        }));
        this.documents.entry(String::new()).or_default().available = true;
        this.sync(window, cx);

        let out = this.run_as("agent.trash", json!({ "terminal": "a1" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.acp_pane_of("a1").is_none());
        assert!(this.live["a1"]["labels"]["herdr.trashed"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(this.live["a1"]["keep"], json!(false));
        assert!(this.model.space("space").is_some(), "a space with another active agent stays open");
        let trash = crate::mods::shared("agents.trash").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0]["address"], json!("a1"));
        assert_eq!(trash[0]["custom_name"], json!("coder"));
        assert_eq!(trash[0]["semantic_title"], json!("生成单日工作总结"));
        assert_eq!(trash[0]["micro_summary"], json!("已生成 16 条提交总结"));
        assert_eq!(trash[0]["drove_display"], json!("Summarizer"));
        assert_eq!(trash[0]["model"], json!("gpt-5.4"));

        // Simulate an older persisted trash entry missing semantic_title/micro_summary; sync_trashed_agents must backfill it.
        crate::mods::set_shared("agents.trash".into(), json!([{ "address": "a1", "acp": true, "live": true }]));
        this.sync_trashed_agents();
        let backfilled = crate::mods::shared("agents.trash").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        assert_eq!(backfilled[0]["semantic_title"], json!("生成单日工作总结"));
        assert_eq!(backfilled[0]["micro_summary"], json!("已生成 16 条提交总结"));
        assert_eq!(backfilled[0]["model"], json!("gpt-5.4"));

        let out = this.run_as("agent.restore", json!({ "terminal": "a1" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.acp_pane_of("a1").is_some());
        assert_eq!(this.live["a1"]["labels"]["herdr.trashed"], json!(""));
        assert_eq!(this.live["a1"]["keep"], json!(true));
        let trash = crate::mods::shared("agents.trash").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        assert!(trash.is_empty());

        // Trash again, then permanently purge.
        assert!(this.run_as("agent.trash", json!({ "terminal": "a1" }), true, window, cx).get("error").is_none());
        assert!(this.run_as("agent.purge", json!({ "terminal": "a1" }), true, window, cx).get("error").is_none());
        assert!(this.closing_terminals.contains_key("a1"));
        let trash = crate::mods::shared("agents.trash").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        assert!(trash.is_empty());

        // Restoring a trashed side-chat agent opens it in the right side-chat panel, NOT as a top tab.
        this.live.insert("a9".into(), json!({
            "address": "a9",
            "acp": true,
            "agent": "claude",
            "parent": "term-a",
            "lineage": { "kind": "side-chat", "parent": "term-a" },
            "state": "live",
            "keep": false,
            "cwd": "/tmp",
            "labels": {}
        }));
        let tabs_before = this.model.space("space").unwrap().tabs.len();
        assert!(this.run_as("agent.trash", json!({ "terminal": "a9" }), true, window, cx).get("error").is_none());
        assert!(this.live["a9"]["labels"]["herdr.trashed"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(this.run_as("agent.restore", json!({ "terminal": "a9" }), true, window, cx).get("error").is_none());
        assert_eq!(this.live["a9"]["labels"]["herdr.trashed"], json!(""));
        assert!(this.model.any_pane_of("a9").is_none(), "restored side-chat must not open as a top tab");
        assert_eq!(this.model.space("space").unwrap().tabs.len(), tabs_before);
        assert_eq!(crate::mods::shared("side-chat.active"), Some(json!("a9")));

        // terminal.keep / agent.focus / terminal.peek on a side-chat must never mount it in a tab.
        for (cmd, args) in [
            ("terminal.keep", json!({ "terminal": "a9", "place": "tab" })),
            ("terminal.keep", json!({ "terminal": "a9", "place": "right" })),
            ("agent.focus", json!({ "terminal": "a9" })),
            ("terminal.peek", json!({ "terminal": "a9" })),
        ] {
            let res = this.run_as(cmd, args, true, window, cx);
            assert!(res.get("error").is_none(), "{cmd}: {res}");
            assert!(this.model.any_pane_of("a9").is_none(), "{cmd} mounted side-chat in a tab");
            assert_eq!(this.model.space("space").unwrap().tabs.len(), tabs_before);
            assert_eq!(crate::mods::shared("side-chat.active"), Some(json!("a9")));
        }

        // If a side-chat ever slipped into a tab (e.g. from a persisted layout), reconcile evicts it.
        this.model.add_tab("space", crate::window::Tab::with_pane("tb-sc", "side", crate::window::AppWindow::acp_pane_node("p-sc", "a9")));
        assert!(this.model.any_pane_of("a9").is_some());
        assert!(this.reconcile(window, cx));
        assert!(this.model.any_pane_of("a9").is_none(), "reconcile must evict side-chat from tabs");

        // PTY side-chats and paired CLI sub-agents are never adoptable into tabs even if labeled with herdr.space.
        let pty_side_chat = json!({
            "address": "t9",
            "state": "live",
            "parent": "term-a",
            "lineage": { "kind": "side-chat", "parent": "term-a" },
            "labels": { "herdr.space": "space" }
        });
        assert!(!crate::window::adoptable(&pty_side_chat, "space", None, None));
        let pty_pair_sub = json!({
            "address": "t10",
            "state": "live",
            "parent": "term-a",
            "labels": { "herdr.space": "space", "pair.role": "sub", "pair.kind": "cli", "pair.main": "term-a" }
        });
        assert!(!crate::window::adoptable(&pty_pair_sub, "space", None, None));
        let acp_pair_sub = json!({
            "address": "a10",
            "acp": true,
            "state": "live",
            "parent": "term-a",
            "labels": { "pair.role": "sub", "pair.kind": "acp", "pair.main": "term-a" }
        });
        assert!(!crate::window::should_auto_mount_acp(&acp_pair_sub));
        assert!(!this.is_cross_space_shell_launched_acp("a10", &acp_pair_sub));

        // Dead/exited agent key and shell-wrapped argv normalization.
        assert_eq!(crate::window::AppWindow::normalize_agent_program_key("claude-code"), "claude");
        assert_eq!(crate::window::AppWindow::normalize_agent_program_key("cursor-agent"), "cursor");
        assert_eq!(crate::window::AppWindow::normalize_agent_program_key("grok-build"), "grok");
        assert_eq!(crate::window::AppWindow::normalize_agent_program_key("zcode-cli"), "zcode");
        assert_eq!(crate::window::AppWindow::normalize_agent_program_key("codebuddy-code"), "codebuddy");
        assert_eq!(crate::window::AppWindow::normalize_agent_program_key("cbc"), "codebuddy");
        assert_eq!(crate::window::AppWindow::normalize_agent_program_key("codebuddy-cli"), "codebuddy");
        assert_eq!(crate::window::AppWindow::normalize_agent_program_key("agy.real"), "antigravity");
        assert_eq!(
            crate::window::AppWindow::unwrap_shell_agent_argv(vec![
                "sh".into(),
                "-c".into(),
                "exec".into(),
                "sh".into(),
                "claude".into(),
                "--dangerously-skip-permissions".into(),
            ]),
            vec!["claude".to_string(), "--dangerously-skip-permissions".to_string()],
        );
        assert_eq!(
            crate::window::AppWindow::unwrap_shell_agent_argv(vec![
                "/bin/zsh".into(),
                "-ic".into(),
                "\"$@\"; exec \"$0\" -i".into(),
                "/bin/zsh".into(),
                "agy".into(),
                "--dangerously-skip-permissions".into(),
            ]),
            vec!["agy".to_string(), "--dangerously-skip-permissions".to_string()],
        );

        // Forked CLI agent running wrapped `agy.real` (no OSC 7501) stays recognized as Antigravity
        // across trash -> restore and in-flight stale core listings.
        this.model.add_tab("space", crate::window::Tab::new("tb-fk", "", "p-fk", "t-fk"));
        this.terminals_listed(json!({
            "terminals": [
                { "address": "term-a", "state": "live", "argv": ["zsh"], "cwd": "/tmp" },
                {
                    "address": "t-fk",
                    "state": "live",
                    "keep": true,
                    "pid": 4242,
                    "argv": ["agy", "--dangerously-skip-permissions"],
                    "foreground": {
                        "pid": 4242,
                        "name": "agy.real",
                        "argv": ["/home/u/.local/bin/agy.real", "--dangerously-skip-permissions"],
                        "cwd": "/tmp"
                    },
                    "cwd": "/tmp",
                    "semantic_title": "分析分叉恢复异常",
                    "lineage": { "kind": "fork", "parent": "t-parent" },
                    "labels": { "herdr.space": "space", "herdr.tab": "tb-fk" }
                }
            ],
            "agents": []
        }), window, cx);
        assert_eq!(this.live["t-fk"]["program"]["key"], json!("antigravity"));
        assert_eq!(this.live["t-fk"]["program"]["name"], json!("Antigravity"));
        assert_eq!(this.live["t-fk"]["program"]["agent"], json!(true));
        let published_before = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert!(
            published_before.iter().any(|v| v["address"] == json!("t-fk") && v["program"]["name"] == json!("Antigravity")),
            "forked agy.real CLI agent must appear in sidebar agents list before trash: {published_before:?}"
        );

        // Move forked CLI agent to recycle bin.
        let out = this.run_as("agent.trash", json!({ "terminal": "t-fk" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.pane_of("t-fk").is_none());
        let trashed_at = this.live["t-fk"]["labels"]["herdr.trashed"].as_str().unwrap().to_owned();
        assert!(!trashed_at.is_empty());
        let published_trashed = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert!(!published_trashed.iter().any(|v| v["address"] == json!("t-fk")));

        // Restore forked CLI agent from recycle bin.
        let out = this.run_as("agent.restore", json!({ "terminal": "t-fk" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        let restored_pane = this.model.pane_of("t-fk").expect("restored forked CLI agent mounted in a pane");
        assert_eq!(this.live["t-fk"]["labels"]["herdr.trashed"], json!(""));
        let trash_after = crate::mods::shared("agents.trash").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        assert!(!trash_after.iter().any(|v| v["address"] == json!("t-fk")));
        let published_restored = crate::mods::agents().as_array().cloned().unwrap_or_default();
        let fk_agent = published_restored
            .iter()
            .find(|v| v["address"] == json!("t-fk"))
            .expect("restored forked agy.real CLI agent must show in sidebar agents list");
        assert_eq!(fk_agent["program"]["key"], json!("antigravity"));
        assert_eq!(fk_agent["program"]["name"], json!("Antigravity"));
        assert_eq!(fk_agent["program"]["agent"], json!(true));
        assert_eq!(fk_agent["semantic_title"], json!("分析分叉恢复异常"));
        let restored_prog = this.program("t-fk");
        assert_eq!(restored_prog["name"], json!("Antigravity"));
        assert_eq!(restored_prog["agent"], json!(true));
        assert_eq!(this.model.tab_of(&restored_pane).map(|t| t.name.as_str()), Some(""));

        // Stale in-flight listing carrying the old herdr.trashed timestamp must NOT revert restore or re-hide it.
        this.terminals_listed(json!({
            "terminals": [
                { "address": "term-a", "state": "live", "argv": ["zsh"], "cwd": "/tmp" },
                {
                    "address": "t-fk",
                    "state": "live",
                    "keep": false,
                    "pid": 4242,
                    "argv": ["agy", "--dangerously-skip-permissions"],
                    "foreground": {
                        "pid": 4242,
                        "name": "agy.real",
                        "argv": ["/home/u/.local/bin/agy.real", "--dangerously-skip-permissions"],
                        "cwd": "/tmp"
                    },
                    "cwd": "/tmp",
                    "semantic_title": "分析分叉恢复异常",
                    "lineage": { "kind": "fork", "parent": "t-parent" },
                    "labels": { "herdr.trashed": trashed_at, "herdr.parked": "1" }
                }
            ],
            "agents": []
        }), window, cx);
        assert_eq!(this.live["t-fk"]["labels"]["herdr.trashed"], json!(""));
        let published_after_stale = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert!(
            published_after_stale.iter().any(|v| v["address"] == json!("t-fk") && v["program"]["name"] == json!("Antigravity")),
            "stale listing after restore must not hide forked CLI agent: {published_after_stale:?}"
        );
        let trash_after_stale = crate::mods::shared("agents.trash").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        assert!(!trash_after_stale.iter().any(|v| v["address"] == json!("t-fk")));
    });
}

#[test]
fn fork_worktree_close_confirmation_handles_unmerged_and_merged() {
    in_own_process("panes_and_models::fork_worktree_close_prompts_for_unmerged_and_merged_states");
}

#[gpui::test]
fn fork_worktree_close_prompts_for_unmerged_and_merged_states(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("fork_worktree_close_prompts_for_unmerged_and_merged_states") {
        return;
    }
    let (view, cx) = open_window(
        cx,
        "unused",
        "",
        json!({
            "id": "context", "type": "block", "content": { "tab": "active" }
        }),
    );
    view.update_in(cx, |this, window, cx| {
        // Main repo space + dedicated worktree space.
        this.model.add_space("sp-main", "repo", "/tmp/repo", crate::window::Tab::new("tb1", "shell", "pa", "term-a"));
        this.model.add_space("sp-wt1", "", "/tmp/wt-fork-1", crate::window::Tab::new("tb-wt1-sh", "shell", "p-wt1-sh", "term-wt1"));
        this.model.add_tab("sp-wt1", crate::window::Tab::with_pane("tb2", "Fork 1", crate::window::AppWindow::acp_pane_node("acp-fk1", "a2")));
        this.live.insert("term-a".into(), json!({ "address": "term-a", "state": "live", "argv": ["zsh"], "cwd": "/tmp/repo" }));
        this.live.insert("term-wt1".into(), json!({ "address": "term-wt1", "state": "live", "argv": ["zsh"], "cwd": "/tmp/wt-fork-1" }));
        this.live.insert("a2".into(), json!({
            "address": "a2",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "keep": true,
            "cwd": "/tmp/wt-fork-1",
            "lineage": {
                "kind": "fork",
                "parent": "a1",
                "worktree_path": "/tmp/wt-fork-1",
                "worktree_origin": "/tmp/repo",
                "worktree_branch": "herdr/fork-fk1",
                "worktree_merged": false
            },
            "labels": { "herdr.space": "sp-wt1", "herdr.tab": "tb2", "herdr.name": "fork-one" }
        }));
        this.documents.entry(String::new()).or_default().available = true;
        this.sync(window, cx);

        // 1. Mounted worktree forked agent belongs to its dedicated worktree space in agents snapshot.
        let published_agents = crate::mods::agents().as_array().cloned().unwrap_or_default();
        let a2_entry = published_agents.iter().find(|v| v["address"] == json!("a2")).expect("a2 in agents");
        assert_eq!(a2_entry["space"], json!("sp-wt1"));
        assert_eq!(a2_entry["space_name"], json!("wt-fork-1"));

        // 2. Closing a fork worktree tab parks the agent in background, AND parked worktree agent STILL
        //    belongs to its dedicated worktree space (never hijacked by the parent origin space).
        let out = this.run_as("tab.close", json!({ "id": "tb2" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.tab("tb2").is_none(), "tab should close cleanly");
        assert!(!this.closing_terminals.contains_key("a2"), "tab.close must never kill agent");
        assert_eq!(this.live["a2"]["labels"]["herdr.parked"], json!("1"));
        assert!(this.overlays.is_empty(), "tab.close must not prompt deletion");
        let sp_main = this.model.space("sp-main").unwrap();
        let sp_wt1 = this.model.space("sp-wt1").unwrap();
        assert!(!this.acp_matches_space("a2", &this.live["a2"], sp_main), "worktree fork must not match parent space when worktree space exists");
        assert!(this.acp_matches_space("a2", &this.live["a2"], sp_wt1), "worktree fork must match its own worktree space");
        let published_agents = crate::mods::agents().as_array().cloned().unwrap_or_default();
        let a2_parked = published_agents.iter().find(|v| v["address"] == json!("a2")).expect("parked a2 in agents");
        assert_eq!(a2_parked["space"], json!("sp-wt1"));

        // 3. Keeping an unmounted worktree fork with NO existing worktree space targets a brand-new worktree space.
        this.live.insert("a3".into(), json!({
            "address": "a3",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "keep": false,
            "cwd": "/tmp/wt-fork-2",
            "lineage": {
                "kind": "fork",
                "parent": "a1",
                "worktree_path": "/tmp/wt-fork-2",
                "worktree_origin": "/tmp/repo",
                "worktree_branch": "herdr/fork-fk2",
                "worktree_merged": false
            },
            "labels": { "herdr.name": "fork-two" }
        }));
        this.model.active = Some("sp-main".into());
        let keep_out = this.keep_terminal_with_focus("a3", "tab", true, window, cx).unwrap();
        assert_eq!(keep_out["pending"], json!(true));
        let pending = this.pending_terminals.remove("a3").expect("pending keep for a3");
        this.apply_terminal_change("a3".into(), pending.change, Ok(()), window, cx);
        let wt2_space = this.model.spaces.iter().find(|s| s.folder == "/tmp/wt-fork-2").expect("dedicated worktree space created for a3");
        let wt2_id = wt2_space.id.clone();
        assert_eq!(wt2_space.name, "", "worktree space stays unnamed so spaces mod nests it under the repo");
        assert_eq!(this.model.active.as_deref(), Some(wt2_id.as_str()));
        let published_agents = crate::mods::agents().as_array().cloned().unwrap_or_default();
        let a3_entry = published_agents.iter().find(|v| v["address"] == json!("a3")).expect("a3 in agents");
        assert_eq!(a3_entry["space"], json!(wt2_id));
        assert_eq!(a3_entry["space_name"], json!("wt-fork-2"));

        // 4. Trashing a worktree fork when its space closes, then restoring it recreates its dedicated worktree space
        //    (NOT restoring into sp-main).
        assert!(this.run_as("agent.trash", json!({ "terminal": "a3", "confirmed": true }), true, window, cx).get("error").is_none());
        assert!(this.model.space(&wt2_id).is_none(), "test without live core closes 1-tab space");
        this.model.active = Some("sp-main".into());
        assert!(this.run_as("agent.restore", json!({ "terminal": "a3" }), true, window, cx).get("error").is_none());
        let wt2_restored = this.model.spaces.iter().find(|s| s.folder == "/tmp/wt-fork-2").expect("restore must recreate worktree space");
        let wt2_restored_id = wt2_restored.id.clone();
        assert_eq!(wt2_restored.name, "", "recreated worktree space stays unnamed");
        this.model.add_tab_unselected(&wt2_restored_id, crate::window::Tab::new("tb-wt2-sh", "shell", "p-wt2-sh", "term-wt2"));
        this.live.insert("term-wt2".into(), json!({ "address": "term-wt2", "state": "live", "argv": ["zsh"], "cwd": "/tmp/wt-fork-2" }));

        // 5. Move both fork worktree agents to recycle bin (preserving them in trash without killing).
        assert!(this.run_as("agent.trash", json!({ "terminal": "a2", "confirmed": true }), true, window, cx).get("error").is_none());
        assert!(this.run_as("agent.trash", json!({ "terminal": "a3", "confirmed": true }), true, window, cx).get("error").is_none());
        assert!(!this.closing_terminals.contains_key("a2"));
        assert!(!this.closing_terminals.contains_key("a3"));

        // 6. Permanently purging an unmerged fork worktree from recycle bin shows a single-step deletion warning
        //    (NO merge-back prompt, NO secondary button, NO nextStep).
        let out = this.run_as("agent.purge", json!({ "terminal": "a2" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(!this.closing_terminals.contains_key("a2"), "unconfirmed purge must keep agent in trash");
        assert_eq!(this.overlays.len(), 1);
        let props1 = &this.copies.get(&this.overlays[0].slot).unwrap().inst.props;
        assert!(props1.get("secondary").is_none(), "purge must NOT ask to merge back: {props1}");
        assert!(props1.get("nextStep").is_none(), "purge must be single-step: {props1}");
        assert_eq!(props1["confirmDanger"], json!(true));
        let items1 = props1["items"].as_array().expect("purge dialog includes structured items");
        assert_eq!(items1.len(), 1);
        assert_eq!(items1[0]["address"], json!("a2"));
        assert_eq!(items1[0]["name"], json!("fork-one"));
        assert_eq!(items1[0]["branch"], json!("herdr/fork-fk1"));
        assert_eq!(items1[0]["path"], json!("/tmp/wt-fork-1"));
        assert_eq!(props1["command"]["name"], json!("agent.purge"));
        assert_eq!(props1["command"]["args"]["confirmed"], json!(true));
        this.overlays.clear();

        // 7. Emptying recycle bin with multiple worktree forked agents shows ONE aggregated confirmation dialog
        //    listing both worktrees instead of prompting one by one.
        let out = this.run_as("agent.empty_trash", json!({}), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(!this.closing_terminals.contains_key("a2"));
        assert!(!this.closing_terminals.contains_key("a3"));
        assert_eq!(this.overlays.len(), 1, "must aggregate multiple worktrees into a single dialog");
        let empty_props = &this.copies.get(&this.overlays[0].slot).unwrap().inst.props;
        assert!(empty_props.get("secondary").is_none());
        assert!(empty_props.get("nextStep").is_none());
        assert_eq!(empty_props["confirmDanger"], json!(true));
        let empty_items = empty_props["items"].as_array().expect("empty_trash dialog includes structured items");
        assert_eq!(empty_items.len(), 2, "must list both worktree forked agents: {empty_items:?}");
        assert!(empty_items.iter().any(|it| it["address"] == json!("a2") && it["path"] == json!("/tmp/wt-fork-1") && it["branch"] == json!("herdr/fork-fk1")));
        assert!(empty_items.iter().any(|it| it["address"] == json!("a3") && it["path"] == json!("/tmp/wt-fork-2") && it["branch"] == json!("herdr/fork-fk2")));
        assert_eq!(empty_props["command"]["name"], json!("agent.empty_trash"));
        assert_eq!(empty_props["command"]["args"]["confirmed"], json!(true));
        this.overlays.clear();

        // 8. Confirmed empty_trash permanently removes both worktree agents, closes their worktree spaces,
        //    and schedules their worktree shells to terminate before removal.
        let out = this.run_as("agent.empty_trash", json!({ "confirmed": true }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.closing_terminals.contains_key("a2"));
        assert!(this.closing_terminals.contains_key("a3"));
        assert!(this.closing_terminals.contains_key("term-wt1"));
        assert!(this.closing_terminals.contains_key("term-wt2"));
        assert!(this.model.space("sp-wt1").is_none(), "worktree space sp-wt1 should close on purge");
        assert!(this.model.space(&wt2_restored_id).is_none(), "worktree space wt2 should close on purge");
        assert!(this.model.space("sp-main").is_some(), "parent repo space must remain intact");

        // 9. Empty trash with only non-worktree agents executes immediately without prompting.
        this.live.insert("a4".into(), json!({
            "address": "a4",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "keep": false,
            "cwd": "/tmp/repo",
            "labels": {}
        }));
        assert!(this.run_as("agent.trash", json!({ "terminal": "a4" }), true, window, cx).get("error").is_none());
        let out = this.run_as("agent.empty_trash", json!({}), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.overlays.is_empty(), "non-worktree empty_trash should not prompt");
        assert!(this.closing_terminals.contains_key("a4"));
    });
}

#[gpui::test]
fn pane_split_and_terminal_open_support_ratio_focus_left_up_and_keep_open(
    cx: &mut gpui::TestAppContext,
) {
    use serde_json::json;
    if !running_alone("pane_split_and_terminal_open_support_ratio_focus_left_up_and_keep_open") {
        return;
    }
    let (core, runs) = crate::hc::answering();
    let (view, cx) = open_window_on(
        cx,
        core,
        "board",
        "",
        json!({ "id": "main", "type": "block", "content": { "tab": "active" } }),
    );
    cx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.documents.entry(String::new()).or_default().available = true;
            this.model.add_space(
                "s1",
                "one",
                "/tmp",
                crate::model::Tab::new("tb1", "main", "p-main", "t1"),
            );
            this.model.select_tab("tb1");
            this.sync(window, cx);

            // 1) Split down with ratio 25% and focus: false -> `p-main` stays focused, bottom pane gets 0.25 weight.
            let res = this.run_as(
                "terminal.open",
                json!({
                    "place": "down",
                    "ratio": 25,
                    "focus": false,
                    "keep_open": true,
                    "shell": "none",
                    "argv": ["cargo", "test"],
                }),
                false,
                window,
                cx,
            );
            let p_bottom = res["pane"].as_str().expect("bottom pane id").to_owned();
            let t_bottom = res["terminal"]
                .as_str()
                .expect("bottom terminal")
                .to_owned();
            assert_eq!(
                runs.try_iter().last(),
                Some(json!(["cargo", "test"])),
                "shell=none runs argv directly"
            );
            assert!(
                this.has_keep_open_label(&t_bottom),
                "keep_open sets herdr.keep_open label"
            );

            let tab = this.model.tab("tb1").unwrap();
            assert_eq!(
                tab.focused.as_deref(),
                Some("p-main"),
                "focus: false must preserve focus on p-main"
            );
            assert_eq!(
                tab.root.find(&p_bottom).and_then(|n| n.size),
                Some(crate::layout::Size::Weight { weight: 0.25 }),
            );

            // 2) Split `p-main` to the left (`direction: "left"`) with ratio 30%: outer 0.75/0.25 column ratio stays intact!
            let left_res = this.run_as(
                "pane.split",
                json!({ "pane": "p-main", "direction": "left", "ratio": 30 }),
                false,
                window,
                cx,
            );
            let p_left = left_res["pane"].as_str().expect("left pane id").to_owned();
            let tab = this.model.tab("tb1").unwrap();
            assert_eq!(tab.focused.as_deref(), Some(p_left.as_str()));
            assert_eq!(
                tab.root.find(&p_bottom).and_then(|n| n.size),
                Some(crate::layout::Size::Weight { weight: 0.25 }),
                "outer column ratio must stay preserved",
            );
            let panes: Vec<_> = tab
                .root
                .panes()
                .into_iter()
                .map(|n| n.id.as_str())
                .collect();
            assert_eq!(panes, [p_left.as_str(), "p-main", p_bottom.as_str()]);
        });
    });
}
