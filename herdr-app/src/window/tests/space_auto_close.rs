use super::*;

#[test]
fn closing_last_agent_closes_workspace_and_cleans_up_shells() {
    in_own_process("space_auto_close::closing_last_agent_closes_workspace_and_cleans_up_shells_impl");
}

/// Synchronous workspace auto-close driven by the person: trashing/purging the last
/// active workspace agent closes its space without confirmation and kills leftover
/// plain shell PTYs; live agents on `tab.close` park instead; ended ACP tabs/panes
/// close their space once nothing active remains; side chats never close a space.
#[gpui::test]
fn closing_last_agent_closes_workspace_and_cleans_up_shells_impl(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("closing_last_agent_closes_workspace_and_cleans_up_shells_impl") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        let shell = |addr: &str| {
            json!({ "address": addr, "state": "live", "pid": 100, "argv": ["/bin/zsh"], "cwd": "/tmp", "labels": {} })
        };

        // ---- 1. Trashing the last workspace agent closes its space, kills the leftover
        // plain shell, spares the mod tab's pane slot work, and leaves other spaces alone.
        this.model.add_space("sp1", "One", "/tmp/one", crate::window::Tab::new("tb-sh", "", "p-sh", "sh1"));
        this.model.add_tab_unselected(
            "sp1",
            crate::window::Tab::with_pane(
                "tb-mod",
                "Files",
                crate::layout::Node::block("p-mod", crate::layout::Content::Mod { name: "files".into(), props: json!({}) }),
            ),
        );
        this.model.add_tab_unselected("sp1", crate::window::Tab::with_pane("tb-a1", "Agent", crate::window::AppWindow::acp_pane_node("acp-p1", "a1")));
        this.model.add_space_unshown("sp-other", "Other", "/tmp/other", crate::window::Tab::new("tb-oth", "", "p-oth", "sh-oth"));
        this.live.insert("sh1".into(), shell("sh1"));
        this.live.insert(
            "a1".into(),
            json!({
                "address": "a1", "acp": true, "agent": "codex", "state": "live", "keep": true,
                "cwd": "/tmp/one", "labels": { "herdr.space": "sp1", "herdr.owner_space": "sp1", "herdr.tab": "tb-a1" }
            }),
        );
        assert_eq!(this.model.active.as_deref(), Some("sp1"));

        let out = this.run_as("agent.trash", json!({ "terminal": "a1" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.overlays.is_empty(), "trashing the last agent must close the space without confirmation");
        assert!(this.model.space("sp1").is_none(), "workspace with no active agents left closes synchronously");
        assert!(this.closing_terminals.contains_key("sh1"), "leftover plain shell dies with its workspace");
        assert!(this.model.space("sp-other").is_some());
        assert_eq!(this.model.active.as_deref(), Some("sp-other"), "the remaining workspace becomes active");
        this.closing_terminals.clear();

        // ---- 2. A parked agent still owns its space: tab.close parks the live agent,
        // trashing one of two agents keeps the space, trashing the parked one closes it.
        this.model.add_space("sp2", "Two", "/tmp/two", crate::window::Tab::new("tb-sh2", "", "p-sh2", "sh2"));
        this.model.add_tab_unselected("sp2", crate::window::Tab::with_pane("tb-a2", "A2", crate::window::AppWindow::acp_pane_node("acp-p2", "a2")));
        this.model.add_tab_unselected("sp2", crate::window::Tab::with_pane("tb-a3", "A3", crate::window::AppWindow::acp_pane_node("acp-p3", "a3")));
        this.live.insert("sh2".into(), shell("sh2"));
        this.live.insert(
            "a2".into(),
            json!({
                "address": "a2", "acp": true, "agent": "codex", "state": "live", "keep": true,
                "cwd": "/tmp/two", "labels": { "herdr.space": "sp2", "herdr.owner_space": "sp2", "herdr.tab": "tb-a2" }
            }),
        );
        this.live.insert(
            "a3".into(),
            json!({
                "address": "a3", "acp": true, "agent": "codex", "state": "live", "keep": true,
                "cwd": "/tmp/two", "labels": { "herdr.space": "sp2", "herdr.owner_space": "sp2", "herdr.tab": "tb-a3" }
            }),
        );

        let out = this.run_as("tab.close", json!({ "id": "tb-a2" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_eq!(this.live["a2"]["labels"]["herdr.parked"], json!("1"), "tab.close parks the live agent");
        assert_eq!(this.live["a2"]["labels"]["herdr.owner_space"], json!("sp2"));
        assert!(this.live.contains_key("a2") && !this.closing_terminals.contains_key("a2"), "parked agent stays alive");
        assert!(this.model.space("sp2").is_some());

        let out = this.run_as("agent.trash", json!({ "terminal": "a3" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.space("sp2").is_some(), "parked a2 still owns sp2");
        assert!(!this.closing_terminals.contains_key("sh2"), "shell survives while a parked agent remains");

        let out = this.run_as("agent.trash", json!({ "terminal": "a2" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.space("sp2").is_none(), "all workspace agents gone: space closes");
        assert!(this.closing_terminals.contains_key("sh2"), "leftover plain shell dies with its workspace");
        this.closing_terminals.clear();

        // ---- 3. Ended ACP agents: closing their tab (or pane in a split tab) drops the
        // ended entry and closes the space when no active workspace agents remain.
        this.model.add_space("sp3", "Three", "/tmp/three", crate::window::Tab::new("tb-sh3", "", "p-sh3", "sh3"));
        this.model.add_tab_unselected("sp3", crate::window::Tab::with_pane("tb-end", "Ended", crate::window::AppWindow::acp_pane_node("p-end", "a4")));
        this.live.insert("sh3".into(), shell("sh3"));
        this.ended_acp.insert("a4".into(), json!({ "address": "a4", "acp": true, "agent": "codex", "state": "finished", "status": "ended" }));

        let out = this.run_as("tab.close", json!({ "id": "tb-end" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.overlays.is_empty(), "ended agent on the last agent tab closes the space without confirmation");
        assert!(this.ended_acp.get("a4").is_none(), "ended entry dropped with its tab");
        assert!(this.model.space("sp3").is_none(), "ended workspace agent no longer holds the space open");
        assert!(this.closing_terminals.contains_key("sh3"));
        this.closing_terminals.clear();

        let mut tb4 = crate::window::Tab::new("tb-sp4", "", "p-sh4", "sh4");
        tb4.root.split("p-sh4", crate::window::Axis::Row, crate::window::AppWindow::acp_pane_node("acp-p5", "a5"), "row".into());
        this.model.add_space("sp4", "Four", "/tmp/four", tb4);
        this.live.insert("sh4".into(), shell("sh4"));
        this.ended_acp.insert("a5".into(), json!({ "address": "a5", "acp": true, "agent": "codex", "state": "finished", "status": "ended" }));

        let out = this.run_as("pane.close", json!({ "pane": "acp-p5" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.ended_acp.get("a5").is_none(), "ended entry dropped with its pane");
        assert!(this.model.space("sp4").is_none(), "ended workspace agent in a split pane closes the space");
        assert!(this.closing_terminals.contains_key("sh4"));
        this.closing_terminals.clear();

        // ---- 4. agent.purge closes the space of a live agent; purging an ALREADY-trashed
        // agent must not close an unrelated pure-shell workspace sharing its folder.
        this.model.add_space("sp5", "Five", "/tmp/five", crate::window::Tab::new("tb-sh5", "", "p-sh5", "sh5"));
        this.model.add_tab_unselected("sp5", crate::window::Tab::with_pane("tb-a6", "A6", crate::window::AppWindow::acp_pane_node("acp-p6", "a6")));
        this.live.insert("sh5".into(), shell("sh5"));
        this.live.insert(
            "a6".into(),
            json!({
                "address": "a6", "acp": true, "agent": "codex", "state": "live", "keep": true,
                "cwd": "/tmp/five", "labels": { "herdr.space": "sp5", "herdr.owner_space": "sp5", "herdr.tab": "tb-a6" }
            }),
        );
        let out = this.run_as("agent.purge", json!({ "terminal": "a6", "confirmed": true }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.space("sp5").is_none(), "purging the last live agent closes its workspace");
        assert!(this.closing_terminals.contains_key("sh5"));
        this.closing_terminals.clear();

        this.model.add_space("sp-pure", "Pure", "/tmp/shared-dir", crate::window::Tab::new("tb-p1", "", "p-pure1", "sh-pure1"));
        this.model.add_tab_unselected("sp-pure", crate::window::Tab::new("tb-p2", "", "p-pure2", "sh-pure2"));
        this.live.insert("sh-pure1".into(), shell("sh-pure1"));
        this.live.insert("sh-pure2".into(), shell("sh-pure2"));
        this.live.insert(
            "a-old".into(),
            json!({
                "address": "a-old", "acp": true, "agent": "codex", "state": "live", "keep": false,
                "cwd": "/tmp/shared-dir", "labels": { "herdr.parked": "1", "herdr.trashed": "12345" }
            }),
        );
        let out = this.run_as("agent.purge", json!({ "terminal": "a-old", "confirmed": true }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.space("sp-pure").is_some(), "purging an already-trashed agent never closes an unrelated shell workspace");

        // Confirmed purge on an already-removed agent is idempotent (no spurious toast),
        // while unconfirmed purge on an unknown address still reports an error.
        let already = this.run_as("agent.purge", json!({ "terminal": "a-already-gone", "confirmed": true }), true, window, cx);
        assert!(already.get("error").is_none(), "{already}");
        assert_eq!(already.get("already_gone"), Some(&json!(true)));
        let bogus = this.run_as("agent.purge", json!({ "terminal": "a-never-existed" }), false, window, cx);
        assert!(bogus.get("error").is_some(), "{bogus}");
    });
}

#[test]
fn agent_process_exit_and_external_close_sync_close_workspace() {
    in_own_process("space_auto_close::agent_process_exit_and_external_close_sync_close_workspace_impl");
}

/// Synchronous workspace auto-close driven by the agent's own lifecycle: CLI/ACP process
/// exit confirmed via `checked_closed`, and unmounted/parked or externally trashed agents
/// vanishing from a `terminals_listed` snapshot. Side chats and plain shell exits never
/// close a workspace.
#[gpui::test]
fn agent_process_exit_and_external_close_sync_close_workspace_impl(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("agent_process_exit_and_external_close_sync_close_workspace_impl") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        let shell = |addr: &str, cwd: &str| {
            json!({ "address": addr, "state": "live", "pid": 100, "argv": ["/bin/zsh"], "cwd": cwd, "labels": {} })
        };

        // ---- 1. A CLI agent PTY whose process exits (confirmed by `checked_closed`)
        // closes its workspace and kills the leftover plain shell.
        this.model.add_space("sp-cli", "Cli", "/tmp/cli", crate::window::Tab::new("tb-cli-sh", "", "p-cli-sh", "sh-cli"));
        this.model.add_tab_unselected("sp-cli", crate::window::Tab::new("tb-cli", "Claude", "p-cli", "t-cli"));
        this.live.insert("sh-cli".into(), shell("sh-cli", "/tmp/cli"));
        this.live.insert("t-cli".into(), json!({ "address": "t-cli", "state": "live", "argv": ["claude"], "cwd": "/tmp/cli", "labels": {} }));
        this.model.agents.insert("t-cli".into(), crate::model::Agent::default());

        this.live.remove("t-cli");
        this.checked_closed(
            this.core_generation,
            vec![(
                "p-cli".into(),
                "t-cli".into(),
                Ok(json!({ "address": "t-cli", "state": "finished", "reason": "exited", "argv": ["claude"] })),
            )],
            window,
            cx,
        );
        assert!(this.model.space("sp-cli").is_none(), "exited CLI agent's workspace closes");
        assert!(this.closing_terminals.contains_key("sh-cli"), "leftover plain shell dies with its workspace");
        this.closing_terminals.clear();

        // ---- 2. An ACP agent gone from core (`not_found`) closes its workspace too.
        this.model.add_space("sp-acp", "Acp", "/tmp/acp", crate::window::Tab::new("tb-acp-sh", "", "p-acp-sh", "sh-acp"));
        this.model.add_tab_unselected("sp-acp", crate::window::Tab::with_pane("tb-acp", "Gone", crate::window::AppWindow::acp_pane_node("p-acp", "a7")));
        this.live.insert("sh-acp".into(), shell("sh-acp", "/tmp/acp"));

        this.checked_closed(
            this.core_generation,
            vec![(
                "p-acp".into(),
                "a7".into(),
                Err(crate::hc::RpcError(json!({ "data": { "kind": "not_found" } })).into()),
            )],
            window,
            cx,
        );
        assert!(this.model.space("sp-acp").is_none(), "ACP agent lost from core: workspace closes");
        assert!(this.closing_terminals.contains_key("sh-acp"));
        this.closing_terminals.clear();

        // ---- 3. Parked/unmounted agent exiting, and a mounted agent trashed externally
        // (e.g. from Feishu), both close their workspaces on the next `terminals_listed`.
        this.model.add_space("sp-parked", "Parked", "/tmp/parked", crate::window::Tab::new("tb-parked", "", "p-parked", "sh-parked"));
        this.model.add_space_unshown("sp-ext", "Ext", "/tmp/ext", crate::window::Tab::new("tb-ext", "", "p-ext", "sh-ext"));
        this.terminals_listed(
            json!({
                "terminals": [
                    { "address": "sh-parked", "state": "live", "pid": 101, "argv": ["/bin/zsh"], "cwd": "/tmp/parked", "labels": {} },
                    { "address": "sh-ext", "state": "live", "pid": 102, "argv": ["/bin/zsh"], "cwd": "/tmp/ext", "labels": {} }
                ],
                "agents": [
                    {
                        "address": "a-parked", "state": "live", "agent": "claude", "cwd": "/tmp/parked",
                        "status": { "state": "idle" },
                        "labels": { "herdr.parked": "1", "herdr.owner_space": "sp-parked" }
                    },
                    {
                        "address": "a-ext", "state": "live", "agent": "claude", "cwd": "/tmp/ext",
                        "status": { "state": "working" },
                        "labels": { "herdr.space": "sp-ext", "herdr.owner_space": "sp-ext", "herdr.tab": "tb-ext" }
                    }
                ]
            }),
            window,
            cx,
        );
        assert!(this.model.space("sp-parked").is_some());
        assert!(this.model.space("sp-ext").is_some());

        // `a-parked` exited externally (omitted); `a-ext` was trashed from another client.
        this.terminals_listed(
            json!({
                "terminals": [
                    { "address": "sh-parked", "state": "live", "pid": 101, "argv": ["/bin/zsh"], "cwd": "/tmp/parked", "labels": {} },
                    { "address": "sh-ext", "state": "live", "pid": 102, "argv": ["/bin/zsh"], "cwd": "/tmp/ext", "labels": {} }
                ],
                "agents": [
                    {
                        "address": "a-ext", "state": "live", "agent": "claude", "cwd": "/tmp/ext",
                        "status": { "state": "idle" },
                        "labels": { "herdr.space": "", "herdr.parked": "1", "herdr.trashed": "99999" }
                    }
                ]
            }),
            window,
            cx,
        );
        assert!(this.model.space("sp-parked").is_none(), "parked agent's exit closes its workspace");
        assert!(this.closing_terminals.contains_key("sh-parked"));
        assert!(this.model.space("sp-ext").is_none(), "externally trashed agent's workspace closes");
        assert!(this.closing_terminals.contains_key("sh-ext"));
        this.closing_terminals.clear();

        // ---- 4. Negative checks: a side chat's trash and a plain shell's exit never
        // close a workspace.
        this.model.add_space("sp-shell", "Shell", "/tmp/sh", crate::window::Tab::new("tb-s1", "", "p-s1", "sh-s1"));
        this.model.add_tab_unselected("sp-shell", crate::window::Tab::new("tb-s2", "", "p-s2", "sh-s2"));
        this.live.insert("sh-s1".into(), shell("sh-s1", "/tmp/sh"));
        this.live.insert("sh-s2".into(), shell("sh-s2", "/tmp/sh"));
        this.live.insert(
            "a-sc".into(),
            json!({
                "address": "a-sc", "acp": true, "agent": "claude", "state": "live",
                "cwd": "/tmp/sh", "parent": "sh-s1",
                "lineage": { "kind": "side-chat", "parent": "sh-s1" },
                "labels": {}
            }),
        );

        let out = this.run_as("agent.trash", json!({ "terminal": "a-sc" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.space("sp-shell").is_some(), "trashing a side chat never closes the workspace");

        this.checked_closed(
            this.core_generation,
            vec![(
                "p-s2".into(),
                "sh-s2".into(),
                Ok(json!({ "address": "sh-s2", "state": "finished", "reason": "exited", "argv": ["/bin/zsh"] })),
            )],
            window,
            cx,
        );
        assert!(this.model.space("sp-shell").is_some(), "a plain shell's exit never closes the workspace");
    });
}

#[test]
fn restore_trashed_agent_recreates_cwd_workspace_and_reroutes_stale_cache() {
    in_own_process("space_auto_close::restore_trashed_agent_recreates_cwd_workspace_and_reroutes_stale_cache_impl");
}

#[gpui::test]
fn restore_trashed_agent_recreates_cwd_workspace_and_reroutes_stale_cache_impl(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("restore_trashed_agent_recreates_cwd_workspace_and_reroutes_stale_cache_impl") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();

        // 1. Two spaces exist: `Work` (/home/u/Work) and `temp3` (/home/u/temp3).
        this.model.add_space(
            "sp-work",
            "",
            "/home/u/Work",
            crate::window::Tab::new("tb-w1", "", "p-w1", "t-w1"),
        );
        this.model.add_space(
            "sp-temp3",
            "",
            "/home/u/temp3",
            crate::window::Tab::new("tb-t147", "", "p-t147", "t147"),
        );
        this.terminals_listed(
            json!({
                "terminals": [
                    {
                        "address": "t-w1",
                        "state": "live",
                        "argv": ["claude"],
                        "cwd": "/home/u/Work",
                        "foreground": { "pid": 100, "name": "claude", "argv": ["claude"], "cwd": "/home/u/Work" },
                        "status": { "state": "idle", "app": "claude-code" },
                        "labels": { "herdr.space": "sp-work", "herdr.owner_space": "sp-work", "herdr.tab": "tb-w1" }
                    },
                    {
                        "address": "t147",
                        "state": "live",
                        "argv": ["claude"],
                        "cwd": "/home/u/temp3",
                        "foreground": { "pid": 101, "name": "claude", "argv": ["claude"], "cwd": "/home/u/temp3" },
                        "status": { "state": "done", "app": "claude-code" },
                        "labels": { "herdr.space": "sp-temp3", "herdr.owner_space": "sp-temp3", "herdr.tab": "tb-t147" }
                    }
                ],
                "agents": []
            }),
            window,
            cx,
        );
        assert_eq!(
            this.routed_cli_agents.get("t147"),
            Some(&("sp-temp3".to_owned(), "/home/u/temp3".to_owned()))
        );

        // 2. Trashing `t147` auto-closes `sp-temp3` and activates `sp-work`.
        let out = this.run_as("agent.trash", json!({ "terminal": "t147" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.space("sp-temp3").is_none(), "temp3 closes after last agent is trashed");
        assert_eq!(this.model.active.as_deref(), Some("sp-work"));

        // 3. Restoring `t147` must NOT dump it into active `sp-work`; it must recreate a `/home/u/temp3` workspace.
        let out = this.run_as("agent.restore", json!({ "terminal": "t147" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        let restored_pane = this.model.pane_of("t147").expect("t147 mounted after restore");
        let restored_space = this.model.space_of(&restored_pane).expect("t147 space");
        assert_ne!(restored_space.id, "sp-work", "restored agent must not fall back into unrelated active Work space");
        assert_eq!(restored_space.folder, "/home/u/temp3");
        assert_eq!(restored_space.name, "", "unnamed auto-folder workspace stays unnamed");
        assert_eq!(this.model.space_name(restored_space, "/home/u"), "temp3");
        assert_eq!(this.model.space("sp-work").unwrap().tabs.len(), 1);

        // 4. Even if `t147` is mounted inside `sp-work` while `routed_cli_agents` still holds an older
        //    entry for `(old_space, "/home/u/temp3")`, `relocate_cli_agents_to_cwd_spaces` must still relocate it.
        let recreated_id = restored_space.id.clone();
        this.routed_cli_agents.insert("t147".into(), (recreated_id.clone(), "/home/u/temp3".into()));
        let _ = this.model.relocate_pane_to_space(&restored_pane, "sp-work", None, false).unwrap();
        assert_eq!(this.model.space_of(&restored_pane).map(|s| s.id.as_str()), Some("sp-work"));

        let relocated = this.relocate_cli_agents_to_cwd_spaces(window, cx);
        assert!(relocated, "stale routed_cli_agents entry for a different space must not block relocation");
        let final_space = this.model.space_of(&restored_pane).expect("t147 space after relocation");
        assert_ne!(final_space.id, "sp-work");
        assert_eq!(final_space.folder, "/home/u/temp3");
    });
}
