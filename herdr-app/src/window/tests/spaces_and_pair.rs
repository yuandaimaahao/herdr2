use super::*;

#[test]
fn nested_git_repo_under_parent_work_space_gets_own_workspace() {
    in_own_process("spaces_and_pair::nested_git_repo_under_parent_work_space_routes_to_repo_workspace");
}

#[gpui::test]
fn nested_git_repo_under_parent_work_space_routes_to_repo_workspace(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("nested_git_repo_under_parent_work_space_routes_to_repo_workspace") {
        return;
    }
    let tmp = std::env::temp_dir().join(format!("herdr-nested-repo-space-{}", std::process::id()));
    let work = tmp.join("Work");
    let temp = tmp.join("temp");
    let graphic = work.join("KnowBase").join("Tutorial").join("Graphic");
    let graphic_sub = graphic.join("001").join("tutorial");
    let graphic2 = work.join("KnowBase").join("Tutorial").join("Graphic2");
    let graphic2_sub = graphic2.join("sub");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&temp).unwrap();
    std::fs::create_dir_all(graphic.join(".git")).unwrap();
    std::fs::create_dir_all(&graphic_sub).unwrap();
    std::fs::create_dir_all(graphic2.join(".git")).unwrap();
    std::fs::create_dir_all(&graphic2_sub).unwrap();

    let work_s = work.to_string_lossy().into_owned();
    let temp_s = temp.to_string_lossy().into_owned();
    let graphic_s = graphic.to_string_lossy().into_owned();
    let graphic_sub_s = graphic_sub.to_string_lossy().into_owned();
    let graphic2_s = graphic2.to_string_lossy().into_owned();
    let graphic2_sub_s = graphic2_sub.to_string_lossy().into_owned();
    let fake_home = tmp.to_string_lossy().into_owned();

    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();

        // 1. Existing `Work` space running a job in `<tmp>/Work` (non-git parent folder),
        //    plus a second tab `t-from-work` that cd'd into `Graphic/001/tutorial` and started `agy`.
        this.model.add_space(
            "sp-work",
            "",
            &work_s,
            crate::window::Tab::new("tb-cron", "", "p-cron", "t-cron"),
        );
        this.model.add_tab("sp-work", crate::window::Tab::new("tb-from-work", "", "p-from-work", "t-from-work"));

        // 2. Newly created unnamed space `sp-new` whose initial folder inherited `<tmp>/Work`,
        //    with single pane `t12d` cd'd into `<tmp>/Work/KnowBase/Tutorial/Graphic` running `agy`.
        this.model.add_space(
            "sp-new",
            "",
            &work_s,
            crate::window::Tab::new("tb-12d", "", "p-12d", "t12d"),
        );

        // 3. Space `sp-temp` (`<tmp>/temp`) whose pane `t12c` cd'd into `<tmp>/Work/KnowBase/Tutorial/Graphic2/sub`
        //    and started `agy`. Must NOT be swallowed by `sp-work`.
        this.model.add_space(
            "sp-temp",
            "",
            &temp_s,
            crate::window::Tab::new("tb-127", "", "p-127", "t127"),
        );
        this.model.add_tab("sp-temp", crate::window::Tab::new("tb-12c", "", "p-12c", "t12c"));

        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t-cron",
                    "state": "live",
                    "argv": ["claude"],
                    "foreground": { "pid": 2001, "name": "claude", "argv": ["claude"], "cwd": work_s },
                    "cwd": work_s,
                    "status": { "state": "done", "app": "claude-code" },
                    "labels": { "herdr.space": "sp-work", "herdr.owner_space": "sp-work", "herdr.tab": "tb-cron" }
                },
                {
                    "address": "t12d",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 2002, "name": "agy.real", "argv": ["agy.real"], "cwd": graphic_s },
                    "cwd": work_s,
                    "status": { "state": "idle", "app": "antigravity" },
                    "labels": { "herdr.space": "sp-new", "herdr.owner_space": "sp-new", "herdr.tab": "tb-12d" }
                },
                {
                    "address": "t-from-work",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 2003, "name": "agy.real", "argv": ["agy.real"], "cwd": graphic_sub_s },
                    "cwd": work_s,
                    "status": { "state": "working", "app": "antigravity" },
                    "labels": { "herdr.space": "sp-work", "herdr.owner_space": "sp-work", "herdr.tab": "tb-from-work" }
                },
                {
                    "address": "t127",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 2004, "name": "agy.real", "argv": ["agy.real"], "cwd": temp_s },
                    "cwd": temp_s,
                    "status": { "state": "done", "app": "antigravity" },
                    "labels": { "herdr.space": "sp-temp", "herdr.owner_space": "sp-temp", "herdr.tab": "tb-127" }
                },
                {
                    "address": "t12c",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 2005, "name": "agy.real", "argv": ["agy.real"], "cwd": graphic2_sub_s },
                    "cwd": temp_s,
                    "status": { "state": "working", "app": "antigravity" },
                    "labels": { "herdr.space": "sp-temp", "herdr.owner_space": "sp-temp", "herdr.tab": "tb-12c" }
                }
            ],
            "agents": []
        }), window, cx);

        // `sp-work` remains `Work` with only `t-cron`.
        let sp_work = this.model.space("sp-work").expect("sp-work exists");
        assert_eq!(sp_work.folder, work_s);
        assert_eq!(this.model.space_name(sp_work, &fake_home), "Work");
        assert_eq!(this.model.space_of("p-cron").map(|s| s.id.as_str()), Some("sp-work"));

        // `t12d` promoted `sp-new` (or relocated into Graphic) and `t-from-work` joined the same `Graphic` space.
        let graphic_space = this
            .model
            .spaces
            .iter()
            .find(|s| s.folder == graphic_s)
            .expect("Graphic space exists");
        let graphic_space_id = graphic_space.id.clone();
        assert_eq!(this.model.space_name(graphic_space, &fake_home), "Graphic");
        assert_eq!(this.model.space_of("p-12d").map(|s| s.id.as_str()), Some(graphic_space_id.as_str()));
        assert_eq!(this.model.space_of("p-from-work").map(|s| s.id.as_str()), Some(graphic_space_id.as_str()));

        // `t12c` (started in `Graphic2/sub` from `temp`) got its own `Graphic2` space at repo root,
        // NOT swallowed into `sp-work`.
        let graphic2_space = this
            .model
            .spaces
            .iter()
            .find(|s| s.folder == graphic2_s)
            .expect("Graphic2 space created at repo root");
        let graphic2_space_id = graphic2_space.id.clone();
        assert_eq!(this.model.space_name(graphic2_space, &fake_home), "Graphic2");
        assert_eq!(this.model.space_of("p-12c").map(|s| s.id.as_str()), Some(graphic2_space_id.as_str()));
        assert_ne!(graphic2_space_id, "sp-work");
    });

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn files_new_and_reveal_commands_route() {
    in_own_process("spaces_and_pair::files_new_and_reveal_commands_route_and_expand_tilde");
}

#[gpui::test]
fn files_new_and_reveal_commands_route_and_expand_tilde(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("files_new_and_reveal_commands_route_and_expand_tilde") {
        return;
    }
    let (view, cx) = open_window(
        cx,
        "unused",
        "",
        json!({
            "id": "root",
            "type": "row",
            "children": [
                { "id": "main", "type": "block", "content": { "tab": "active" } },
                {
                    "id": "panel",
                    "type": "column",
                    "hidden": true,
                    "children": [
                        {
                            "id": "panel-body",
                            "type": "stack",
                            "active": "changes",
                            "children": [
                                { "id": "changes", "type": "block", "content": { "mod": "changes" } },
                                { "id": "files", "type": "block", "content": { "mod": "files" } }
                            ]
                        }
                    ]
                }
            ]
        }),
    );
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        this.model.add_space(
            "s1",
            "",
            "/tmp/proj",
            crate::window::Tab::new("tb1", "", "p1", "t1"),
        );
        this.model.active = Some("s1".into());

        let out_file = this.run_as(
            "files.new_file",
            json!({ "parent": "src", "name": "hello.txt" }),
            true,
            window,
            cx,
        );
        assert!(out_file.get("error").is_none(), "unexpected error: {out_file}");
        let req = crate::mods::shared("files.create_request").expect("create_request published");
        assert_eq!(req["kind"], json!("file"));
        assert_eq!(req["parent"], json!("src"));
        assert_eq!(req["name"], json!("hello.txt"));
        assert_eq!(req["cwd"], json!("/tmp/proj"));
        assert!(!this.chrome.find("panel").unwrap().hidden);
        assert!(matches!(
            &this.chrome.find("panel-body").unwrap().kind,
            crate::layout::Kind::Stack { active, .. } if active.as_deref() == Some("files")
        ));

        let out_folder = this.run_as(
            "files.new_folder",
            json!({ "parent": "" }),
            true,
            window,
            cx,
        );
        assert!(out_folder.get("error").is_none(), "unexpected error: {out_folder}");
        let req2 = crate::mods::shared("files.create_request").expect("create_request updated");
        assert_eq!(req2["kind"], json!("folder"));
        assert_eq!(req2["parent"], json!(""));
        assert!(req2["name"].is_null());

        let out_rename = this.run_as(
            "files.rename",
            json!({ "path": "src/a.rs", "name": "b.rs" }),
            true,
            window,
            cx,
        );
        assert!(out_rename.get("error").is_none(), "unexpected error: {out_rename}");
        let req_ren = crate::mods::shared("files.rename_request").expect("rename_request published");
        assert_eq!(req_ren["path"], json!("src/a.rs"));
        assert_eq!(req_ren["name"], json!("b.rs"));

        // F2 (tab.rename) while focus is in the Files panel must trigger inline files.rename
        // without opening the modal "rename" dialog.
        let prev_ren_seq = req_ren["seq"].as_u64().unwrap_or(0);
        this.rename_focus = crate::window::RenameFocus::Files;
        assert!(this.files_panel_visible());
        this.run_key("tab.rename", json!({}), window, cx);
        assert!(
            !this.overlays.iter().any(|o| o.id == "rename"),
            "F2 in files panel must rename in-place without opening rename popup dialog"
        );
        let req_ren_f2 = crate::mods::shared("files.rename_request").expect("f2 rename_request published");
        assert!(req_ren_f2["seq"].as_u64().unwrap_or(0) > prev_ren_seq);
        assert!(req_ren_f2["path"].is_null());
        assert!(req_ren_f2["name"].is_null());

        let prev_overlays = this.overlays.len();
        let out_del_prompt = this.run_as(
            "files.delete",
            json!({ "path": "src/b.rs", "dir": false }),
            true,
            window,
            cx,
        );
        assert!(out_del_prompt.get("error").is_none(), "unexpected error: {out_del_prompt}");
        assert_eq!(this.overlays.len(), prev_overlays + 1, "unconfirmed delete must open confirm dialog");
        assert!(crate::mods::shared("files.delete_request").is_none(), "unconfirmed delete must not emit delete_request");

        let out_del_confirmed = this.run_as(
            "files.delete",
            json!({ "path": "src/b.rs", "dir": false, "confirmed": true }),
            true,
            window,
            cx,
        );
        assert!(out_del_confirmed.get("error").is_none(), "unexpected error: {out_del_confirmed}");
        let req_del = crate::mods::shared("files.delete_request").expect("delete_request published");
        assert_eq!(req_del["path"], json!("src/b.rs"));

        let home = std::env::home_dir().expect("home dir");
        assert_eq!(this.resolve_local_file_path("~", None, None).unwrap(), home);
        assert_eq!(
            this.resolve_local_file_path("~/docs/a.md", None, None).unwrap(),
            home.join("docs/a.md")
        );
    });
}

#[test]
fn closing_main_agent_closes_all_sub_agents_in_ui() {
    in_own_process("spaces_and_pair::closing_main_agent_cascades_to_all_sub_agents");
}

#[gpui::test]
fn closing_main_agent_cascades_to_all_sub_agents(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("closing_main_agent_cascades_to_all_sub_agents") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("space", "test", "/tmp", crate::window::Tab::new("tb1", "shell", "pa", "term-a"));
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb2", "Main", crate::window::AppWindow::acp_pane_node("acp-main", "a1")));
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb3", "SubTab", crate::window::AppWindow::acp_pane_node("acp-sub", "a2")));
        this.live.insert("term-a".into(), json!({ "address": "term-a", "state": "live", "argv": ["zsh"] }));
        this.live.insert("a1".into(), json!({
            "address": "a1",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "keep": true,
            "cwd": "/tmp",
            "labels": {
                "herdr.space": "space",
                "herdr.tab": "tb2",
                "pair.agent": "codex",
                "pair.sub": "a2",
                "pair.status": "ready"
            }
        }));
        // Paired sub-agent even if mounted in a tab and currently peeked.
        this.live.insert("a2".into(), json!({
            "address": "a2",
            "acp": true,
            "agent": "codex",
            "parent": "a1",
            "state": "live",
            "keep": false,
            "cwd": "/tmp",
            "labels": {
                "herdr.space": "space",
                "herdr.tab": "tb3",
                "pair.role": "sub",
                "pair.main": "a1"
            }
        }));
        // Regular child sub-agent of a1.
        this.live.insert("a3".into(), json!({
            "address": "a3",
            "acp": true,
            "agent": "codex",
            "parent": "a1",
            "state": "live",
            "keep": false,
            "cwd": "/tmp",
            "labels": {}
        }));
        // Grandchild sub-agent under a2.
        this.live.insert("a4".into(), json!({
            "address": "a4",
            "acp": true,
            "agent": "codex",
            "parent": "a2",
            "state": "live",
            "keep": false,
            "cwd": "/tmp",
            "labels": {}
        }));
        // Independent fork session must NOT be closed with a1.
        this.live.insert("a5".into(), json!({
            "address": "a5",
            "acp": true,
            "agent": "claude",
            "parent": "a1",
            "lineage": { "kind": "fork", "parent": "a1" },
            "state": "live",
            "keep": true,
            "cwd": "/tmp",
            "labels": { "herdr.space": "space" }
        }));
        this.peeked_agent = Some("a2".into());
        this.documents.entry(String::new()).or_default().available = true;
        this.sync(window, cx);

        let out = this.run_as("agent.trash", json!({ "terminal": "a1" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");

        assert!(this.model.acp_pane_of("a1").is_none(), "main pane closed");
        assert!(this.model.acp_pane_of("a2").is_none(), "paired sub-agent pane closed");
        assert_eq!(this.peeked_agent, None, "peeked paired sub-agent overlay closed");
        assert!(this.live["a1"]["labels"].get("pair.agent").is_none(), "pair labels cleared on main");
        assert!(this.live["a1"]["labels"].get("pair.sub").is_none(), "pair.sub label cleared on main");

        assert!(this.closing_terminals.contains_key("a2"), "paired sub-agent must close");
        assert!(this.closing_terminals.contains_key("a3"), "child sub-agent must close");
        assert!(this.closing_terminals.contains_key("a4"), "grandchild sub-agent must close");
        assert!(!this.closing_terminals.contains_key("a5"), "independent fork must NOT close");

        let trash = crate::mods::shared("agents.trash").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        assert_eq!(trash.len(), 1, "only main agent enters recycle bin, not sub-agents");
        assert_eq!(trash[0]["address"], json!("a1"));
    });
}

#[test]
fn closing_paired_sub_agent_in_ui() {
    in_own_process("spaces_and_pair::closing_paired_sub_agent_removes_from_list_and_clears_main_binding");
}

#[gpui::test]
fn closing_paired_sub_agent_removes_from_list_and_clears_main_binding(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("closing_paired_sub_agent_removes_from_list_and_clears_main_binding") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("space", "test", "/tmp", crate::window::Tab::new("tb1", "shell", "pa", "term-a"));
        this.model.add_tab_unselected(
            "space",
            crate::window::Tab::with_pane("tb2", "Main", crate::window::AppWindow::acp_pane_node("acp-main", "a1")),
        );
        this.model.add_tab_unselected(
            "space",
            crate::window::Tab::with_pane("tb3", "SubTab", crate::window::AppWindow::acp_pane_node("acp-sub", "a2")),
        );
        this.live.insert("term-a".into(), json!({ "address": "term-a", "state": "live", "argv": ["zsh"], "cwd": "/tmp" }));
        this.live.insert("a1".into(), json!({
            "address": "a1",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "keep": true,
            "cwd": "/tmp",
            "labels": {
                "herdr.space": "space",
                "herdr.tab": "tb2",
                "pair.agent": "codex",
                "pair.model": "gpt-5.3-codex",
                "pair.sub": "a2",
                "pair.status": "ready"
            }
        }));
        this.live.insert("a2".into(), json!({
            "address": "a2",
            "acp": true,
            "agent": "codex",
            "parent": "a1",
            "state": "live",
            "keep": true,
            "cwd": "/tmp",
            "labels": {
                "herdr.space": "space",
                "herdr.tab": "tb3",
                "pair.role": "sub",
                "pair.main": "a1"
            }
        }));
        this.live.insert("t1".into(), json!({
            "address": "t1",
            "state": "live",
            "keep": true,
            "argv": ["claude"],
            "cwd": "/tmp",
            "labels": {
                "herdr.space": "space",
                "pair.agent": "codex",
                "pair.model": "gpt-5.3-codex",
                "pair.status": "ready"
            }
        }));
        this.live_order = vec!["term-a".into(), "a1".into(), "a2".into(), "t1".into()];
        this.peeked_agent = Some("a2".into());
        // Deliberately mark local document unavailable to verify closing a mounted paired sub-agent
        // does NOT fail with a `require_document` error.
        this.documents.entry(String::new()).or_default().available = false;
        this.sync(window, cx);

        // 1. Closing a live paired sub-agent via `agent.trash` (left sidebar `×` / context menu).
        let out = this.run_as("agent.trash", json!({ "terminal": "a2" }), true, window, cx);
        assert!(out.get("error").is_none(), "closing paired sub-agent must succeed: {out}");
        assert!(this.model.acp_pane_of("a2").is_none(), "paired sub-agent tab pane must close");
        assert_eq!(this.peeked_agent, None, "peek overlay on paired sub-agent must close");
        assert!(this.closing_terminals.contains_key("a2"), "paired sub-agent must be marked closing/killed");

        // Main agent pair labels must be cleared immediately and sub-agent must NOT enter recycle bin.
        assert!(this.live["a1"]["labels"].get("pair.agent").is_none(), "pair.agent cleared on main");
        assert!(this.live["a1"]["labels"].get("pair.model").is_none(), "pair.model cleared on main");
        assert!(this.live["a1"]["labels"].get("pair.sub").is_none(), "pair.sub cleared on main");
        assert!(this.live["a1"]["labels"].get("pair.status").is_none(), "pair.status cleared on main");
        assert!(this.model.acp_pane_of("a1").is_some(), "main agent pane stays open");

        let ordered = this.ordered_live_values().as_array().cloned().unwrap_or_default();
        assert!(!ordered.iter().any(|v| v["address"] == json!("a2")), "paired sub removed from ordered list");
        let main_pub = ordered.iter().find(|v| v["address"] == json!("a1")).expect("main remains in list");
        assert!(main_pub["labels"].get("pair.agent").is_none());
        assert!(main_pub["labels"].get("pair.sub").is_none());

        let trash = crate::mods::shared("agents.trash").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        assert!(!trash.iter().any(|v| v["address"] == json!("a2")), "paired sub must NOT enter recycle bin");

        // 2. Stale in-flight listing carrying old `pair.*` labels on `a1` must NOT bounce back a `pair-pending` row.
        this.terminals_listed(json!({
            "terminals": [
                { "address": "term-a", "state": "live", "argv": ["zsh"], "cwd": "/tmp" },
                {
                    "address": "t1",
                    "state": "live",
                    "keep": true,
                    "argv": ["claude"],
                    "cwd": "/tmp",
                    "labels": { "herdr.space": "space", "pair.agent": "codex", "pair.status": "ready" }
                }
            ],
            "agents": [
                {
                    "address": "a1",
                    "acp": true,
                    "agent": "claude",
                    "state": "live",
                    "keep": true,
                    "cwd": "/tmp",
                    "labels": {
                        "herdr.space": "space",
                        "herdr.tab": "tb2",
                        "pair.agent": "codex",
                        "pair.sub": "a2",
                        "pair.status": "ready"
                    }
                },
                {
                    "address": "a2",
                    "acp": true,
                    "agent": "codex",
                    "parent": "a1",
                    "state": "live",
                    "keep": true,
                    "cwd": "/tmp",
                    "labels": { "pair.role": "sub", "pair.main": "a1" }
                }
            ]
        }), window, cx);
        assert!(this.live["a1"]["labels"].get("pair.agent").is_none(), "stale snapshot must not restore pair.agent");
        assert!(this.live["a1"]["labels"].get("pair.sub").is_none(), "stale snapshot must not restore pair.sub");
        let ordered_after_stale = this.ordered_live_values().as_array().cloned().unwrap_or_default();
        assert!(!ordered_after_stale.iter().any(|v| v["address"] == json!("a2")));

        // 3. Closing a pending placeholder (`pair-pending:t1`) via `agent.trash` must also succeed and clear `t1`'s pair labels.
        let out_pending = this.run_as("agent.trash", json!({ "terminal": "pair-pending:t1" }), true, window, cx);
        assert!(out_pending.get("error").is_none(), "closing pair-pending row must succeed: {out_pending}");
        assert!(this.live["t1"]["labels"].get("pair.agent").is_none(), "pair.agent cleared on t1");
        assert!(this.live["t1"]["labels"].get("pair.status").is_none(), "pair.status cleared on t1");
        assert!(this.pending_pair_unbind.contains_key("t1"), "t1 enters pending_pair_unbind");

        // 4. Stale snapshot for `t1` carrying only old `pair.agent` (no live `pair.sub`) is still suppressed,
        //    while re-adding a fresh live sub-agent (`a3` on `a1`, `a4` on `t1`) immediately clears
        //    `pending_pair_unbind` and preserves the new `pair.*` labels on both mains!
        this.terminals_listed(json!({
            "terminals": [
                { "address": "term-a", "state": "live", "argv": ["zsh"], "cwd": "/tmp" },
                {
                    "address": "t1",
                    "state": "live",
                    "keep": true,
                    "argv": ["claude"],
                    "cwd": "/tmp",
                    "labels": { "herdr.space": "space", "pair.agent": "codex", "pair.status": "ready" }
                }
            ],
            "agents": [
                {
                    "address": "a1",
                    "acp": true,
                    "agent": "claude",
                    "state": "live",
                    "keep": true,
                    "cwd": "/tmp",
                    "labels": {
                        "herdr.space": "space",
                        "herdr.tab": "tb2",
                        "pair.agent": "codex",
                        "pair.sub": "a3",
                        "pair.status": "ready"
                    }
                },
                {
                    "address": "a3",
                    "acp": true,
                    "agent": "codex",
                    "parent": "a1",
                    "state": "live",
                    "keep": false,
                    "cwd": "/tmp",
                    "labels": { "pair.role": "sub", "pair.main": "a1" }
                }
            ]
        }), window, cx);
        assert!(this.live["t1"]["labels"].get("pair.agent").is_none(), "stale pending snapshot on t1 stays suppressed");
        assert!(!this.pending_pair_unbind.contains_key("a1"), "new live sub a3 clears pending_pair_unbind on a1");
        assert_eq!(this.live["a1"]["labels"].get("pair.agent"), Some(&json!("codex")));
        assert_eq!(this.live["a1"]["labels"].get("pair.sub"), Some(&json!("a3")));

        // Re-adding a fresh live sub-agent `a4` on `t1` (after closing `pair-pending:t1` where `closed_sub` was `None`)
        // must immediately clear `pending_pair_unbind` and keep `t1`'s new `pair.*` labels intact.
        this.terminals_listed(json!({
            "terminals": [
                { "address": "term-a", "state": "live", "argv": ["zsh"], "cwd": "/tmp" },
                {
                    "address": "t1",
                    "state": "live",
                    "keep": true,
                    "argv": ["claude"],
                    "cwd": "/tmp",
                    "labels": {
                        "herdr.space": "space",
                        "pair.agent": "claude",
                        "pair.sub": "a4",
                        "pair.status": "ready"
                    }
                }
            ],
            "agents": [
                {
                    "address": "a4",
                    "acp": true,
                    "agent": "claude",
                    "parent": "t1",
                    "state": "live",
                    "keep": false,
                    "cwd": "/tmp",
                    "labels": { "pair.role": "sub", "pair.main": "t1" }
                }
            ]
        }), window, cx);
        assert!(!this.pending_pair_unbind.contains_key("t1"), "new live sub a4 clears pending_pair_unbind on t1");
        assert_eq!(this.live["t1"]["labels"].get("pair.agent"), Some(&json!("claude")));
        assert_eq!(this.live["t1"]["labels"].get("pair.sub"), Some(&json!("a4")));
    });
}

#[test]
fn closing_main_agent_also_closes_reviewer_in_ui() {
    in_own_process("spaces_and_pair::closing_main_agent_cascades_to_pair_reviewer");
}

#[gpui::test]
fn closing_main_agent_cascades_to_pair_reviewer(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("spaces_and_pair::closing_main_agent_cascades_to_pair_reviewer") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("space", "test", "/tmp", crate::window::Tab::new("tb1", "shell", "pa", "term-a"));
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb2", "Main", crate::window::AppWindow::acp_pane_node("acp-main", "a1")));
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb3", "SubTab", crate::window::AppWindow::acp_pane_node("acp-sub", "a2")));
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb4", "ReviewTab", crate::window::AppWindow::acp_pane_node("acp-rev", "a9")));
        this.live.insert("term-a".into(), json!({ "address": "term-a", "state": "live", "argv": ["zsh"] }));
        this.live.insert("a1".into(), json!({
            "address": "a1",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "keep": true,
            "cwd": "/tmp",
            "labels": {
                "herdr.space": "space",
                "herdr.tab": "tb2",
                "pair.agent": "codex",
                "pair.sub": "a2",
                "pair.status": "ready",
                "pair.reviewer.agent": "claude",
                "pair.reviewer": "a9"
            }
        }));
        this.live.insert("a2".into(), json!({
            "address": "a2",
            "acp": true,
            "agent": "codex",
            "parent": "a1",
            "state": "live",
            "keep": false,
            "cwd": "/tmp",
            "labels": { "herdr.space": "space", "herdr.tab": "tb3", "pair.role": "sub", "pair.main": "a1" }
        }));
        this.live.insert("a9".into(), json!({
            "address": "a9",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "keep": false,
            "cwd": "/tmp",
            "labels": { "herdr.space": "space", "herdr.tab": "tb4", "pair.role": "reviewer", "pair.main": "a1" }
        }));
        this.peeked_agent = Some("a9".into());
        this.documents.entry(String::new()).or_default().available = true;
        this.sync(window, cx);

        let out = this.run_as("agent.trash", json!({ "terminal": "a1" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");

        assert!(this.model.acp_pane_of("a1").is_none(), "main pane closed");
        assert!(this.model.acp_pane_of("a2").is_none(), "sub-agent pane closed");
        assert!(this.model.acp_pane_of("a9").is_none(), "reviewer pane closed");
        assert_eq!(this.peeked_agent, None, "peeked reviewer overlay closed");
        assert!(this.closing_terminals.contains_key("a2"), "paired sub-agent must close");
        assert!(this.closing_terminals.contains_key("a9"), "pair reviewer must close with its main");
        assert!(this.live["a1"]["labels"].get("pair.reviewer.agent").is_none(), "reviewer labels cleared on main");

        let trash = crate::mods::shared("agents.trash").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        assert!(!trash.iter().any(|v| v["address"] == json!("a9")), "reviewer must NOT enter recycle bin");
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0]["address"], json!("a1"));
    });
}

#[test]
fn closing_pair_reviewer_keeps_sub_binding_in_ui() {
    in_own_process("spaces_and_pair::closing_pair_reviewer_clears_only_reviewer_labels");
}

#[gpui::test]
fn closing_pair_reviewer_clears_only_reviewer_labels(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("spaces_and_pair::closing_pair_reviewer_clears_only_reviewer_labels") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("space", "test", "/tmp", crate::window::Tab::new("tb1", "shell", "pa", "term-a"));
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb2", "Main", crate::window::AppWindow::acp_pane_node("acp-main", "a1")));
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb3", "SubTab", crate::window::AppWindow::acp_pane_node("acp-sub", "a2")));
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb4", "ReviewTab", crate::window::AppWindow::acp_pane_node("acp-rev", "a9")));
        this.live.insert("term-a".into(), json!({ "address": "term-a", "state": "live", "argv": ["zsh"], "cwd": "/tmp" }));
        this.live.insert("a1".into(), json!({
            "address": "a1",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "keep": true,
            "cwd": "/tmp",
            "labels": {
                "herdr.space": "space",
                "herdr.tab": "tb2",
                "pair.agent": "codex",
                "pair.sub": "a2",
                "pair.status": "dispatching",
                "pair.reviewer.agent": "claude",
                "pair.reviewer.kind": "acp",
                "pair.reviewer.model": "sonnet",
                "pair.reviewer.max_rounds": "2",
                "pair.reviewer": "a9"
            }
        }));
        this.live.insert("a2".into(), json!({
            "address": "a2",
            "acp": true,
            "agent": "codex",
            "parent": "a1",
            "state": "live",
            "keep": true,
            "cwd": "/tmp",
            "labels": { "herdr.space": "space", "herdr.tab": "tb3", "pair.role": "sub", "pair.main": "a1" }
        }));
        this.live.insert("a9".into(), json!({
            "address": "a9",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "keep": false,
            "cwd": "/tmp",
            "labels": { "herdr.space": "space", "herdr.tab": "tb4", "pair.role": "reviewer", "pair.main": "a1" }
        }));
        this.documents.entry(String::new()).or_default().available = false;
        this.sync(window, cx);

        // 1. Closing the live reviewer keeps the sub-agent binding fully intact.
        let out = this.run_as("agent.trash", json!({ "terminal": "a9" }), true, window, cx);
        assert!(out.get("error").is_none(), "closing reviewer must succeed: {out}");
        assert!(this.model.acp_pane_of("a9").is_none(), "reviewer pane must close");
        assert!(this.closing_terminals.contains_key("a9"), "reviewer must be marked closing");
        assert!(this.model.acp_pane_of("a2").is_some(), "sub-agent pane stays open");
        assert!(!this.closing_terminals.contains_key("a2"), "sub-agent must keep running");
        let a1_labels = &this.live["a1"]["labels"];
        assert_eq!(a1_labels.get("pair.agent"), Some(&json!("codex")), "pair.agent must survive");
        assert_eq!(a1_labels.get("pair.sub"), Some(&json!("a2")), "pair.sub must survive");
        assert_eq!(a1_labels.get("pair.status"), Some(&json!("dispatching")), "pair.status must survive");
        assert!(a1_labels.get("pair.reviewer.agent").is_none(), "pair.reviewer.agent cleared");
        assert!(a1_labels.get("pair.reviewer.kind").is_none(), "pair.reviewer.kind cleared");
        assert!(a1_labels.get("pair.reviewer.model").is_none(), "pair.reviewer.model cleared");
        assert!(a1_labels.get("pair.reviewer.max_rounds").is_none(), "pair.reviewer.max_rounds cleared");
        assert!(a1_labels.get("pair.reviewer").is_none(), "pair.reviewer addr cleared");
        assert!(!this.pending_pair_unbind.contains_key("a1"), "no pair.unbind pending for the sub binding");

        let trash = crate::mods::shared("agents.trash").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        assert!(!trash.iter().any(|v| v["address"] == json!("a9")), "reviewer must NOT enter recycle bin");

        // 2. Closing a reviewer-pending placeholder on a CLI main also clears only reviewer labels.
        this.live.insert("t1".into(), json!({
            "address": "t1",
            "state": "live",
            "keep": true,
            "argv": ["claude"],
            "cwd": "/tmp",
            "labels": {
                "herdr.space": "space",
                "pair.agent": "codex",
                "pair.sub": "t25",
                "pair.status": "ready",
                "pair.reviewer.agent": "claude",
                "pair.reviewer.max_rounds": "3"
            }
        }));
        this.sync(window, cx);
        let out_pending = this.run_as("agent.trash", json!({ "terminal": "pair-reviewer-pending:t1" }), true, window, cx);
        assert!(out_pending.get("error").is_none(), "closing reviewer-pending row must succeed: {out_pending}");
        let t1_labels = &this.live["t1"]["labels"];
        assert_eq!(t1_labels.get("pair.agent"), Some(&json!("codex")), "CLI main keeps pair.agent");
        assert_eq!(t1_labels.get("pair.sub"), Some(&json!("t25")), "CLI main keeps pair.sub");
        assert!(t1_labels.get("pair.reviewer.agent").is_none(), "CLI main clears pair.reviewer.agent");
        assert!(t1_labels.get("pair.reviewer.max_rounds").is_none(), "CLI main clears pair.reviewer.max_rounds");
    });
}

#[test]
fn finished_paired_sub_agent_tab_never_flickers_in_agents_list() {
    in_own_process("spaces_and_pair::finished_paired_sub_agent_tab_closes_without_ghost_flicker");
}

#[gpui::test]
fn finished_paired_sub_agent_tab_closes_without_ghost_flicker(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("finished_paired_sub_agent_tab_closes_without_ghost_flicker") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.model.spaces.clear();
        this.model.add_space(
            "sp-herdr2",
            "herdr2",
            "/tmp/herdr2",
            crate::window::Tab::new("tb-main", "Antigravity", "p-main", "t11w"),
        );
        // Mounted tabs for a finished paired sub-agent (`a93`) and a finished regular ACP agent (`a4`).
        this.model.add_tab_unselected(
            "sp-herdr2",
            crate::window::Tab::with_pane("tb-sub", "", crate::window::AppWindow::acp_pane_node("p-sub", "a93")),
        );
        this.model.add_tab_unselected(
            "sp-herdr2",
            crate::window::Tab::with_pane("tb-reg", "", crate::window::AppWindow::acp_pane_node("p-reg", "a4")),
        );
        this.live.insert("t11w".into(), json!({
            "address": "t11w",
            "state": "live",
            "keep": true,
            "argv": ["agy"],
            "status": "working",
            "program": { "key": "antigravity", "name": "Antigravity", "agent": true },
            "cwd": "/tmp/herdr2",
            "labels": {
                "herdr.space": "sp-herdr2",
                "herdr.tab": "tb-main",
                "pair.agent": "claude",
                "pair.status": "ready"
            }
        }));
        this.model.set_word("t11w", Some("working".into()), Some("antigravity".into()), false);
        this.documents.entry(String::new()).or_default().available = true;

        // 1. Before `checked_closed` returns, unlisted ACP tabs (`a93`, `a4`) must NOT appear as ghost rows in `agents()`.
        this.publish(cx);
        let agents_before = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert!(agents_before.iter().any(|v| v["address"] == json!("t11w")));
        assert!(
            !agents_before.iter().any(|v| v["address"] == json!("a93")),
            "unlisted finished pair sub-agent must not flash in agents(): {agents_before:?}"
        );
        assert!(
            !agents_before.iter().any(|v| v["address"] == json!("a4")),
            "unlisted finished regular ACP agent must not flash in agents(): {agents_before:?}"
        );

        // 2. When `checked_closed` reports `a93` is a finished `pair.role=sub` agent and `a4` is a regular finished agent:
        //    - `a93` tab must be closed immediately (and NOT inserted into `ended_acp`), preventing reconcile/check_closed ping-pong.
        //    - `a4` tab must remain mounted in `ended_acp` as a read-only ended tab.
        this.checked_closed(
            this.core_generation,
            vec![
                (
                    "p-sub".into(),
                    "a93".into(),
                    Ok(json!({
                        "address": "a93",
                        "agent": "claude",
                        "parent": "t11w",
                        "state": "finished",
                        "reason": "killed",
                        "labels": { "pair.role": "sub", "pair.main": "t11w" }
                    })),
                ),
                (
                    "p-reg".into(),
                    "a4".into(),
                    Ok(json!({
                        "address": "a4",
                        "agent": "codex",
                        "state": "finished",
                        "reason": "killed",
                        "labels": {}
                    })),
                ),
            ],
            window,
            cx,
        );
        assert!(this.model.acp_pane_of("a93").is_none(), "finished paired sub-agent tab must be closed");
        assert!(!this.ended_acp.contains_key("a93"), "finished paired sub-agent must not enter ended_acp");
        assert_eq!(this.model.acp_pane_of("a4").as_deref(), Some("p-reg"), "regular finished ACP tab stays mounted");
        assert_eq!(this.ended_acp["a4"]["status"], json!("ended"));

        // 3. Even if a stale `pair.role=sub` entry is somehow present in `ended_acp`, `reconcile()` closes its pane
        //    and removes it in one pass instead of leaving an orphaned tab behind.
        this.model.add_tab_unselected(
            "sp-herdr2",
            crate::window::Tab::with_pane("tb-sub2", "", crate::window::AppWindow::acp_pane_node("p-sub2", "a96")),
        );
        this.ended_acp.insert(
            "a96".into(),
            crate::window::AppWindow::normalize_ended_acp(
                "a96",
                json!({
                    "address": "a96",
                    "agent": "claude",
                    "parent": "t11w",
                    "state": "finished",
                    "reason": "killed",
                    "labels": { "pair.role": "sub", "pair.main": "t11w" }
                }),
            ),
        );
        let reconciled = this.reconcile(window, cx);
        assert!(reconciled, "reconcile must report closing stale ended pair sub-agent tab");
        assert!(this.model.acp_pane_of("a96").is_none(), "stale ended pair sub-agent tab must be removed");
        assert!(!this.ended_acp.contains_key("a96"));

        this.publish(cx);
        let agents_after = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert_eq!(agents_after.len(), 1, "only live t11w should be published: {agents_after:?}");
        assert_eq!(agents_after[0]["address"], json!("t11w"));
    });
}

#[test]
fn reported_pty_trust_folder_blocked_hold_releases_when_core_resumes_work() {
    in_own_process("spaces_and_pair::reported_pty_trust_folder_blocked_hold_releases_on_working_or_idle");
}

#[gpui::test]
fn reported_pty_trust_folder_blocked_hold_releases_on_working_or_idle(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("reported_pty_trust_folder_blocked_hold_releases_on_working_or_idle") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        this.model.add_space(
            "sp-e2e",
            "pair-cli-e2e-repo",
            "/tmp/pair-cli-e2e-repo",
            crate::window::Tab::new("tb-t124", "", "p-t124", "t124"),
        );

        // 1. Claude Code CLI sub-agent `t124` starts on its folder trust dialog and latches BlockedHold.
        this.terminals_listed(json!({
            "terminals": [{
                "address": "t124",
                "state": "live",
                "keep": true,
                "reported": true,
                "turn": 0,
                "argv": ["claude", "--dangerously-skip-permissions"],
                "cwd": "/tmp/pair-cli-e2e-repo",
                "status": { "app": "claude-code", "state": "blocked", "msg": "trust this folder" },
                "labels": {
                    "herdr.space": "sp-e2e",
                    "herdr.tab": "tb-t124",
                    "pair.role": "sub",
                    "pair.kind": "cli",
                    "pair.main": "t11p"
                }
            }]
        }), window, cx);
        assert!(this.blocked_holds.contains_key("t124"), "t124 must latch BlockedHold on trust dialog");
        assert_eq!(this.model.status("t124"), Some("blocked"));
        assert_eq!(
            this.status_presentation_meta("t124", Some("blocked")).2.as_deref(),
            Some("trust this folder")
        );

        // 2. Dialog is confirmed externally (no local TerminalView keystroke) and Pair dispatches work:
        //    Core reports `working` -> BlockedHold must release immediately and clear "trust this folder".
        this.terminals_listed(json!({
            "terminals": [{
                "address": "t124",
                "state": "live",
                "keep": true,
                "reported": true,
                "turn": 1,
                "argv": ["claude", "--dangerously-skip-permissions"],
                "cwd": "/tmp/pair-cli-e2e-repo",
                "status": { "app": "claude-code", "state": "working", "msg": "Writing src/registry.py" },
                "labels": {
                    "herdr.space": "sp-e2e",
                    "herdr.tab": "tb-t124",
                    "pair.role": "sub",
                    "pair.kind": "cli",
                    "pair.main": "t11p"
                }
            }]
        }), window, cx);
        assert!(!this.blocked_holds.contains_key("t124"), "BlockedHold must release when reported PTY resumes working");
        assert_eq!(this.model.status("t124"), Some("working"));
        assert_ne!(
            this.live["t124"].get("ai_status_summary").and_then(serde_json::Value::as_str),
            Some("trust this folder")
        );

        // 3. Turn finishes (`done`) -> published agents() and live record show `done` with no stale trust reason.
        this.terminals_listed(json!({
            "terminals": [{
                "address": "t124",
                "state": "live",
                "keep": true,
                "reported": true,
                "turn": 3,
                "argv": ["claude", "--dangerously-skip-permissions"],
                "cwd": "/tmp/pair-cli-e2e-repo",
                "status": { "app": "claude-code", "state": "done" },
                "labels": {
                    "herdr.space": "sp-e2e",
                    "herdr.tab": "tb-t124",
                    "pair.role": "sub",
                    "pair.kind": "cli",
                    "pair.main": "t11p"
                }
            }]
        }), window, cx);
        assert!(!this.blocked_holds.contains_key("t124"));
        assert_eq!(this.model.status("t124"), Some("done"));
        assert_eq!(this.status_presentation_meta("t124", Some("done")).2, None);
        this.publish(cx);
        let agents_now = crate::mods::agents().as_array().cloned().unwrap_or_default();
        let t124 = agents_now.iter().find(|v| v["address"] == json!("t124")).expect("t124 in agents()");
        assert_eq!(t124["status"], json!("done"));
        assert!(t124["status_reason"].is_null());
        assert!(t124["ai_status_summary"].is_null());
    });
}
