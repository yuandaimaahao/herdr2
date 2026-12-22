use super::*;

#[gpui::test]
fn worktree_blocked_dialog_explains_reason_and_offers_agent_send_fix(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("worktree_blocked_dialog_explains_reason_and_offers_agent_send_fix") { return; }
    let parsed = crate::window::AppWindow::parse_worktree_blocked_error(
        r#"agent.handoff: wsl: WORKTREE_BLOCKED:{"code":"dirty_worktree","cwd":"/home/u/test","op":null,"files":["M calc.py"],"total_dirty":1}"#,
    )
    .expect("should parse WORKTREE_BLOCKED JSON");
    assert_eq!(parsed["code"], json!("dirty_worktree"));
    assert_eq!(parsed["total_dirty"], json!(1));

    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.live.insert("t2t".into(), json!({
            "address": "t2t",
            "title": "Claude Code",
            "state": "live",
            "cwd": "/home/u/test",
            "labels": {}
        }));
        this.open_worktree_blocked_dialog("t2t", &parsed, window, cx);
        let ov = this.overlays.iter().find(|o| o.id == "worktree-blocked").expect("worktree-blocked dialog must open");
        let props = &this.copies.get(&ov.slot).unwrap().inst.props;
        assert_eq!(props["command"]["name"], json!("agent.send"));
        assert_eq!(props["command"]["args"]["agent"], json!("t2t"));
        assert_eq!(props["command"]["args"]["focus"], json!(true));
        let prompt = props["command"]["args"]["text"].as_str().unwrap_or("");
        assert!(prompt.contains("/home/u/test") && prompt.contains("M calc.py"), "unexpected fix prompt: {prompt}");
        assert_eq!(props["items"].as_array().map(Vec::len), Some(1));
    });
}
#[test]
fn parked_and_headless_agents_keep_space_ownership_without_cross_space_drift() {
    in_own_process("agents_and_worktrees::agent_space_ownership_never_leaks_across_spaces");
}

#[gpui::test]
fn agent_space_ownership_never_leaks_across_spaces(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("agent_space_ownership_never_leaks_across_spaces") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        // Reproduce real cross-space collision:
        // Space 1 ("GameAntimotionSickness") is earlier in `spaces` and inherited stale folder `/home/u/Work/herdr2`
        // plus one pane still in `herdr2` and one in `GameAntimotionSickness`.
        // Space 2 ("herdr2") is later in `spaces`, has empty `folder`, and all its panes are in `/home/u/Work/herdr2`.
        this.model.add_space("wsl/sp-game", "GameAntimotionSickness", "/home/u/Work/herdr2", crate::window::Tab::new("wsl/tb-g1", "1", "wsl/p-g1", "wsl/t-g1"));
        this.model.space_mut("wsl/sp-game").unwrap().machine = Some("wsl".into());
        this.model.add_tab("wsl/sp-game", crate::window::Tab::new("wsl/tb-g2", "2", "wsl/p-g2", "wsl/t-g2"));

        this.model.add_space("wsl/sp-herdr2", "herdr2", "", crate::window::Tab::new("wsl/tb-h1", "1", "wsl/p-h1", "wsl/t1"));
        this.model.space_mut("wsl/sp-herdr2").unwrap().machine = Some("wsl".into());
        this.model.add_tab("wsl/sp-herdr2", crate::window::Tab::with_pane("wsl/tb-h2", "ZCode", crate::window::AppWindow::acp_pane_node("wsl/p-h2", "wsl/a10")));

        this.cwds.insert("wsl/t-g1".into(), "/home/u/Work/herdr2".into());
        this.cwds.insert("wsl/t-g2".into(), "/home/u/Work/GameAntimotionSickness".into());
        this.cwds.insert("wsl/t1".into(), "/home/u/Work/herdr2".into());
        this.cwds.insert("wsl/a10".into(), "/home/u/Work/herdr2".into());

        this.live.insert("wsl/t-g1".into(), json!({ "address": "wsl/t-g1", "state": "live", "argv": ["zsh"], "cwd": "/home/u/Work/herdr2" }));
        this.live.insert("wsl/t-g2".into(), json!({ "address": "wsl/t-g2", "state": "live", "argv": ["zsh"], "cwd": "/home/u/Work/GameAntimotionSickness" }));
        this.live.insert("wsl/t1".into(), json!({ "address": "wsl/t1", "state": "live", "argv": ["zsh"], "cwd": "/home/u/Work/herdr2" }));
        this.live.insert("wsl/a10".into(), json!({
            "address": "wsl/a10",
            "acp": true,
            "agent": "zcode",
            "state": "live",
            "keep": true,
            "cwd": "/home/u/Work/herdr2",
            "labels": { "herdr.space": "sp-herdr2", "herdr.tab": "tb-h2" }
        }));
        // Already-parked legacy agent without herdr.owner_space, only `where: "herdr2 / 6"`
        this.live.insert("wsl/a11".into(), json!({
            "address": "wsl/a11",
            "acp": true,
            "agent": "zcode",
            "state": "live",
            "keep": false,
            "cwd": "/home/u/Work/herdr2",
            "labels": { "herdr.parked": "1", "where": "herdr2 / 6" }
        }));
        // Brand-new label-less headless agent in `/home/u/Work/herdr2`
        this.live.insert("wsl/a12".into(), json!({
            "address": "wsl/a12",
            "acp": true,
            "agent": "zcode",
            "state": "live",
            "keep": false,
            "cwd": "/home/u/Work/herdr2",
            "labels": {}
        }));
        // Parked CLI agent owned by `sp-herdr2`
        this.live.insert("wsl/t10".into(), json!({
            "address": "wsl/t10",
            "state": "live",
            "keep": false,
            "argv": ["claude"],
            "cwd": "/home/u/Work/herdr2",
            "labels": { "herdr.parked": "1", "herdr.owner_space": "sp-herdr2" }
        }));
        this.documents.entry("wsl".into()).or_default().available = true;
        this.sync(window, cx);

        // 1. Closing a tab in `herdr2` parks `wsl/a10` and persists `herdr.owner_space = "sp-herdr2"`,
        //    keeping it strictly under `wsl/sp-herdr2` (never hijacked by earlier `wsl/sp-game`).
        let out = this.run_as("tab.close", json!({ "id": "wsl/tb-h2" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_eq!(this.live["wsl/a10"]["labels"]["herdr.space"], json!(""));
        assert_eq!(this.live["wsl/a10"]["labels"]["herdr.owner_space"], json!("sp-herdr2"));
        assert_eq!(this.resolve_agent_space("wsl/a10", &this.live["wsl/a10"]).map(|s| s.id.as_str()), Some("wsl/sp-herdr2"));

        // 2. Legacy parked agent (`where: "herdr2 / 6"`) and label-less headless agent both resolve to `wsl/sp-herdr2`.
        assert_eq!(this.resolve_agent_space("wsl/a11", &this.live["wsl/a11"]).map(|s| s.id.as_str()), Some("wsl/sp-herdr2"));
        assert_eq!(this.resolve_agent_space("wsl/a12", &this.live["wsl/a12"]).map(|s| s.id.as_str()), Some("wsl/sp-herdr2"));

        // 3. Published agents snapshot puts all three under `wsl/sp-herdr2`.
        this.sync(window, cx);
        let published = crate::mods::agents().as_array().cloned().unwrap_or_default();
        for addr in ["wsl/a10", "wsl/a11", "wsl/a12"] {
            let entry = published.iter().find(|v| v["address"] == json!(addr)).expect("agent published");
            assert_eq!(entry["space"], json!("wsl/sp-herdr2"), "{addr} drifted to wrong space: {entry}");
        }

        // 4. Reopening a parked CLI agent (`terminal.keep place="tab"`) while viewing `wsl/sp-game`
        //    must restore it into its own space `wsl/sp-herdr2`, NOT the active space `wsl/sp-game`.
        this.model.active = Some("wsl/sp-game".into());
        let keep_res = this.keep_terminal_with_focus("wsl/t10", "tab", true, window, cx);
        assert!(keep_res.is_ok(), "{keep_res:?}");
        let pending = this.pending_terminals.get("wsl/t10").expect("pending keep");
        match &pending.change {
            crate::window::TerminalChange::Keep { space, .. } => assert_eq!(space, "wsl/sp-herdr2"),
            crate::window::TerminalChange::Park => panic!("expected TerminalChange::Keep, got Park"),
        }
    });
}

#[test]
fn terminal_cd_and_agent_launch_creates_space_b_and_locks_space_a() {
    in_own_process("agents_and_worktrees::terminal_cd_to_b_and_start_agent_routes_to_space_b_and_locks_space_a_name");
}

#[gpui::test]
fn terminal_cd_to_b_and_start_agent_routes_to_space_b_and_locks_space_a_name(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("terminal_cd_to_b_and_start_agent_routes_to_space_b_and_locks_space_a_name") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();

        // 1. Space A (unnamed, folder /home/u/Work/ProjA) already has an open ACP agent `a1`
        //    plus a plain shell terminal `t2` opened inside Space A.
        this.model.add_space(
            "sp-a",
            "",
            "/home/u/Work/ProjA",
            crate::window::Tab::with_pane("tb-a1", "", crate::window::AppWindow::acp_pane_node("p-a1", "a1")),
        );
        this.model.add_tab("sp-a", crate::window::Tab::new("tb-t2", "", "p-t2", "t2"));
        this.model.focus_pane("p-t2");
        this.focused_pane = Some("p-t2".into());

        // Shell `t2` cd's from ProjA to ProjB while still a plain shell.
        this.terminals_listed(json!({
            "terminals": [{
                "address": "t2",
                "state": "live",
                "argv": ["zsh"],
                "foreground": { "pid": 200, "name": "zsh", "argv": ["zsh"], "cwd": "/home/u/Work/ProjB" },
                "cwd": "/home/u/Work/ProjA",
                "labels": { "herdr.space": "sp-a", "herdr.owner_space": "sp-a", "herdr.tab": "tb-t2" }
            }],
            "agents": [{
                "address": "a1",
                "agent": "claude",
                "state": "live",
                "status": { "state": "idle", "app": "claude" },
                "cwd": "/home/u/Work/ProjA",
                "labels": { "herdr.space": "sp-a", "herdr.owner_space": "sp-a", "herdr.tab": "tb-a1" }
            }]
        }), window, cx);

        // Space A already has an open agent (`a1`), so its name MUST stay "ProjA" even though `t2` cd'd to ProjB.
        assert_eq!(this.model.spaces.len(), 1, "plain shell cd must not create Space B yet");
        assert_eq!(this.model.space_name(this.model.space("sp-a").unwrap(), "/home/u"), "ProjA");
        assert_eq!(
            this.model.locked_space_folders.get("sp-a").map(String::as_str),
            Some("/home/u/Work/ProjA")
        );
        let space_a_json = crate::model::space_json(&this.model, this.model.space("sp-a").unwrap(), 0, None, "/home/u");
        assert_eq!(space_a_json["name"], json!("ProjA"));
        assert_eq!(space_a_json["locked"], json!(true));

        // 2. Now user starts CLI agent C (`claude`) inside `t2` while at /home/u/Work/ProjB.
        this.terminals_listed(json!({
            "terminals": [{
                "address": "t2",
                "state": "live",
                "argv": ["zsh"],
                "foreground": { "pid": 201, "name": "claude", "argv": ["claude"], "cwd": "/home/u/Work/ProjB" },
                "cwd": "/home/u/Work/ProjA",
                "status": { "state": "working", "app": "claude" },
                "labels": { "herdr.space": "sp-a", "herdr.owner_space": "sp-a", "herdr.tab": "tb-t2" }
            }],
            "agents": [{
                "address": "a1",
                "agent": "claude",
                "state": "live",
                "status": { "state": "idle", "app": "claude" },
                "cwd": "/home/u/Work/ProjA",
                "labels": { "herdr.space": "sp-a", "herdr.owner_space": "sp-a", "herdr.tab": "tb-a1" }
            }]
        }), window, cx);

        // Requirement 1: Space B is created for /home/u/Work/ProjB; Space A remains intact with name "ProjA".
        assert_eq!(this.model.spaces.len(), 2, "Space B must be created");
        let sp_b = this.model.spaces.iter().find(|s| s.folder == "/home/u/Work/ProjB").expect("Space B created");
        let sp_b_id = sp_b.id.clone();
        assert_eq!(this.model.space_name(sp_b, "/home/u"), "ProjB");
        assert_eq!(this.model.space_name(this.model.space("sp-a").unwrap(), "/home/u"), "ProjA");
        assert_eq!(this.model.space("sp-a").unwrap().tabs.len(), 1);

        // Requirement 2: Newly started agent C (`t2`) belongs to Space B and stays focused.
        assert_eq!(this.model.space_of("p-t2").map(|s| s.id.as_str()), Some(sp_b_id.as_str()));
        assert_eq!(this.model.active.as_deref(), Some(sp_b_id.as_str()));
        assert_eq!(this.live["t2"]["labels"]["herdr.space"], json!(sp_b_id));
        assert_eq!(this.live["t2"]["labels"]["herdr.owner_space"], json!(sp_b_id));

        // Requirement 3: Agents list snapshot shows Space B with agent C under Space B, and Space A with a1.
        let published_agents = crate::mods::agents().as_array().cloned().unwrap_or_default();
        let c_entry = published_agents.iter().find(|v| v["address"] == json!("t2")).expect("agent C in agents()");
        assert_eq!(c_entry["space"], json!(sp_b_id));
        assert_eq!(c_entry["space_name"], json!("ProjB"));
        let a1_entry = published_agents.iter().find(|v| v["address"] == json!("a1")).expect("agent a1 in agents()");
        assert_eq!(a1_entry["space"], json!("sp-a"));
        assert_eq!(a1_entry["space_name"], json!("ProjA"));

        // 3. Another terminal `t3` opened in Space A, cd'd to ProjB (which ALREADY exists), starts `codex`
        //    -> joins existing Space B without creating a duplicate space.
        this.model.add_tab("sp-a", crate::window::Tab::new("tb-t3", "", "p-t3", "t3"));
        // Also test a terminal `t4` in a subdirectory of Space A -> stays in Space A.
        this.model.add_tab("sp-a", crate::window::Tab::new("tb-t4", "", "p-t4", "t4"));
        // Also test a plain shell `t5` in Space A that cd'd to ProjC and spawns an ACP agent `a5` (parent: "t5").
        this.model.add_tab("sp-a", crate::window::Tab::new("tb-t5", "", "p-t5", "t5"));

        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t2",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 201, "name": "claude", "argv": ["claude"], "cwd": "/home/u/Work/ProjB" },
                    "cwd": "/home/u/Work/ProjB",
                    "status": { "state": "working", "app": "claude" },
                    "labels": { "herdr.space": sp_b_id, "herdr.owner_space": sp_b_id, "herdr.tab": "tb-t2" }
                },
                {
                    "address": "t3",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 301, "name": "codex", "argv": ["codex"], "cwd": "/home/u/Work/ProjB" },
                    "cwd": "/home/u/Work/ProjA",
                    "status": { "state": "working", "app": "codex" },
                    "labels": { "herdr.space": "sp-a", "herdr.owner_space": "sp-a", "herdr.tab": "tb-t3" }
                },
                {
                    "address": "t4",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 401, "name": "claude", "argv": ["claude"], "cwd": "/home/u/Work/ProjA/crates/core" },
                    "cwd": "/home/u/Work/ProjA",
                    "status": { "state": "working", "app": "claude" },
                    "labels": { "herdr.space": "sp-a", "herdr.owner_space": "sp-a", "herdr.tab": "tb-t4" }
                },
                {
                    "address": "t5",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 500, "name": "zsh", "argv": ["zsh"], "cwd": "/home/u/Work/ProjC" },
                    "cwd": "/home/u/Work/ProjA",
                    "labels": { "herdr.space": "sp-a", "herdr.owner_space": "sp-a", "herdr.tab": "tb-t5" }
                }
            ],
            "agents": [
                {
                    "address": "a1",
                    "agent": "claude",
                    "state": "live",
                    "status": { "state": "idle", "app": "claude" },
                    "cwd": "/home/u/Work/ProjA",
                    "labels": { "herdr.space": "sp-a", "herdr.owner_space": "sp-a", "herdr.tab": "tb-a1" }
                },
                {
                    "address": "a5",
                    "agent": "claude",
                    "state": "live",
                    "parent": "t5",
                    "status": { "state": "working", "app": "claude" },
                    "cwd": "/home/u/Work/ProjC",
                    "labels": {}
                }
            ]
        }), window, cx);

        // `t3` moved into existing Space B (no duplicate Space B); `t4` stayed in Space A.
        assert_eq!(this.model.space_of("p-t3").map(|s| s.id.as_str()), Some(sp_b_id.as_str()));
        assert_eq!(this.model.space_of("p-t4").map(|s| s.id.as_str()), Some("sp-a"));
        assert_eq!(this.model.spaces.iter().filter(|s| s.folder == "/home/u/Work/ProjB").count(), 1);

        // `a5` (ACP agent launched from plain shell `t5` after `cd /home/u/Work/ProjC`) scheduled Space C creation.
        let pending_a5 = this.pending_terminals.remove("a5").expect("a5 auto-mount pending");
        this.apply_terminal_change("a5".into(), pending_a5.change, Ok(()), window, cx);
        let sp_c = this.model.spaces.iter().find(|s| s.folder == "/home/u/Work/ProjC").expect("Space C created for a5");
        let sp_c_id = sp_c.id.clone();
        assert_eq!(this.model.space_name(sp_c, "/home/u"), "ProjC");
        assert_eq!(this.model.space_name(this.model.space("sp-a").unwrap(), "/home/u"), "ProjA");

        this.sync(window, cx);
        let published_after = crate::mods::agents().as_array().cloned().unwrap_or_default();
        let a5_entry = published_after.iter().find(|v| v["address"] == json!("a5")).expect("a5 in agents()");
        assert_eq!(a5_entry["space"], json!(sp_c_id));
        assert_eq!(a5_entry["space_name"], json!("ProjC"));
        assert!(!published_after.iter().any(|v| v["address"] == json!("t5")), "plain shell t5 must not appear as an agent in Space A");
    });
}

#[test]
fn stale_space_folder_heals_to_active_agents_workspace() {
    in_own_process("agents_and_worktrees::stale_space_folder_heals_to_active_agents_workspace_without_splitting");
}

#[gpui::test]
fn stale_space_folder_heals_to_active_agents_workspace_without_splitting(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("stale_space_folder_heals_to_active_agents_workspace_without_splitting") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();

        // 1. Space `sp-lineage` was created with stale folder `/home/u/Project/herdr2`,
        //    while all its agents (`t8`, `t11`) and shell (`t1d`) run in `/home/u/MyWork/lineageos`.
        //    Space `sp-herdr2` is the real `/home/u/Project/herdr2` workspace.
        this.model.add_space(
            "sp-lineage",
            "",
            "/home/u/Project/herdr2",
            crate::window::Tab::new("tb-t8", "", "p-t8", "t8"),
        );
        this.model.add_tab("sp-lineage", crate::window::Tab::new("tb-t11", "", "p-t11", "t11"));
        this.model.add_tab("sp-lineage", crate::window::Tab::new("tb-t1d", "", "p-t1d", "t1d"));
        this.model.add_space(
            "sp-herdr2",
            "",
            "/home/u/Project/herdr2",
            crate::window::Tab::new("tb-t16", "", "p-t16", "t16"),
        );
        // 2. Also test a space `sp-single` with stale folder `/home/u/Project/herdr2`,
        //    containing 1 agent (`t20`) + 1 shell (`t21`) both in `/home/u/MyWork/kernel`.
        this.model.add_space(
            "sp-single",
            "",
            "/home/u/Project/herdr2",
            crate::window::Tab::new("tb-t20", "", "p-t20", "t20"),
        );
        this.model.add_tab("sp-single", crate::window::Tab::new("tb-t21", "", "p-t21", "t21"));

        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t8",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 1001, "name": "agy", "argv": ["agy"], "cwd": "/home/u/MyWork/lineageos" },
                    "cwd": "/home/u/Project/herdr2",
                    "status": { "state": "done", "app": "antigravity" },
                    "labels": { "herdr.space": "sp-lineage", "herdr.owner_space": "sp-lineage", "herdr.tab": "tb-t8" }
                },
                {
                    "address": "t11",
                    "state": "live",
                    "argv": ["agy"],
                    "foreground": { "pid": 1002, "name": "agy", "argv": ["agy"], "cwd": "/home/u/MyWork/lineageos" },
                    "cwd": "/home/u/MyWork/lineagesos",
                    "status": { "state": "done", "app": "antigravity" },
                    "labels": { "herdr.space": "sp-lineage", "herdr.owner_space": "sp-lineage", "herdr.tab": "tb-t11" }
                },
                {
                    "address": "t1d",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 1003, "name": "zsh", "argv": ["zsh"], "cwd": "/home/u/MyWork/lineageos" },
                    "cwd": "/home/u/MyWork/lineageos",
                    "labels": { "herdr.space": "sp-lineage", "herdr.owner_space": "sp-lineage", "herdr.tab": "tb-t1d" }
                },
                {
                    "address": "t16",
                    "state": "live",
                    "argv": ["agy"],
                    "foreground": { "pid": 1004, "name": "agy", "argv": ["agy"], "cwd": "/home/u/Project/herdr2" },
                    "cwd": "/home/u/Project/herdr2",
                    "status": { "state": "working", "app": "antigravity" },
                    "labels": { "herdr.space": "sp-herdr2", "herdr.owner_space": "sp-herdr2", "herdr.tab": "tb-t16" }
                },
                {
                    "address": "t20",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 1005, "name": "agy", "argv": ["agy"], "cwd": "/home/u/MyWork/kernel" },
                    "cwd": "/home/u/Project/herdr2",
                    "status": { "state": "idle", "app": "antigravity" },
                    "labels": { "herdr.space": "sp-single", "herdr.owner_space": "sp-single", "herdr.tab": "tb-t20" }
                },
                {
                    "address": "t21",
                    "state": "live",
                    "argv": ["zsh"],
                    "foreground": { "pid": 1006, "name": "zsh", "argv": ["zsh"], "cwd": "/home/u/MyWork/kernel" },
                    "cwd": "/home/u/MyWork/kernel",
                    "labels": { "herdr.space": "sp-single", "herdr.owner_space": "sp-single", "herdr.tab": "tb-t21" }
                }
            ],
            "agents": []
        }), window, cx);

        // No duplicate spaces were spawned; each stale space healed in-place.
        assert_eq!(this.model.spaces.len(), 3);
        let sp_lineage = this.model.space("sp-lineage").expect("sp-lineage exists");
        assert_eq!(sp_lineage.folder, "/home/u/MyWork/lineageos");
        assert_eq!(this.model.space_name(sp_lineage, "/home/u"), "lineageos");
        assert_eq!(
            this.model.locked_space_folders.get("sp-lineage").map(String::as_str),
            Some("/home/u/MyWork/lineageos")
        );
        assert_eq!(this.model.space_of("p-t8").map(|s| s.id.as_str()), Some("sp-lineage"));
        assert_eq!(this.model.space_of("p-t11").map(|s| s.id.as_str()), Some("sp-lineage"));
        assert_eq!(this.model.space_of("p-t1d").map(|s| s.id.as_str()), Some("sp-lineage"));

        let sp_herdr2 = this.model.space("sp-herdr2").expect("sp-herdr2 exists");
        assert_eq!(sp_herdr2.folder, "/home/u/Project/herdr2");
        assert_eq!(this.model.space_name(sp_herdr2, "/home/u"), "herdr2");

        let sp_single = this.model.space("sp-single").expect("sp-single exists");
        assert_eq!(sp_single.folder, "/home/u/MyWork/kernel");
        assert_eq!(this.model.space_name(sp_single, "/home/u"), "kernel");
        assert_eq!(this.model.space_of("p-t20").map(|s| s.id.as_str()), Some("sp-single"));
        assert_eq!(this.model.space_of("p-t21").map(|s| s.id.as_str()), Some("sp-single"));

        let published_agents = crate::mods::agents().as_array().cloned().unwrap_or_default();
        for addr in ["t8", "t11"] {
            let entry = published_agents.iter().find(|v| v["address"] == json!(addr)).expect("lineage agent published");
            assert_eq!(entry["space"], json!("sp-lineage"));
            assert_eq!(entry["space_name"], json!("lineageos"));
        }
        let t16_entry = published_agents.iter().find(|v| v["address"] == json!("t16")).expect("herdr2 agent published");
        assert_eq!(t16_entry["space"], json!("sp-herdr2"));
        assert_eq!(t16_entry["space_name"], json!("herdr2"));
        let t20_entry = published_agents.iter().find(|v| v["address"] == json!("t20")).expect("kernel agent published");
        assert_eq!(t20_entry["space"], json!("sp-single"));
        assert_eq!(t20_entry["space_name"], json!("kernel"));
    });
}

#[test]
fn unnamed_space_cd_updates_immediately_and_launches_in_foreground_dir() {
    in_own_process("agents_and_worktrees::unnamed_space_cd_updates_immediately_and_launches_in_foreground_dir_impl");
}

#[gpui::test]
fn unnamed_space_cd_updates_immediately_and_launches_in_foreground_dir_impl(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("unnamed_space_cd_updates_immediately_and_launches_in_foreground_dir_impl") { return; }
    let (core, runs) = answering_params();
    let (view, cx) = open_window_on(cx, core, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        this.model.add_space("sp1", "", "/repo/herdr2", crate::window::Tab::new("tb1", "", "p1", "t1"));
        this.model.select_tab("tb1");
        this.cwds.insert("t1".into(), "/repo/herdr2".into());
        this.model.folder_info.insert(
            "t1".into(),
            crate::model::FolderInfo { top: "/repo/herdr2".into(), branch: Some("main".into()), is_repo: true },
        );
        this.terminals_listed(json!({
            "terminals": [{
                "address": "t1", "state": "live", "argv": ["zsh"],
                "foreground": { "pid": 200, "name": "zsh", "argv": ["zsh"], "cwd": "/home/u/temp" },
                "cwd": "/repo/herdr2",
                "labels": { "herdr.space": "sp1", "herdr.owner_space": "sp1", "herdr.tab": "tb1" }
            }],
            "agents": []
        }), window, cx);
        assert!(this.model.folder_info.get("t1").is_none(), "cwd change must clear stale folder_info immediately");
        let sp = this.model.space("sp1").expect("space sp1");
        assert_eq!(sp.folder, "/home/u/temp");
        assert_eq!(this.model.space_name(sp, "/home/u"), "temp");
        let published = crate::mods::spaces().as_array().cloned().unwrap_or_default();
        let published_sp = published.iter().find(|s| s["id"] == json!("sp1")).expect("sp1 published");
        assert_eq!(published_sp["name"], json!("temp"));
        assert_eq!(published_sp["folder"], json!("/home/u/temp"));

        // A locked space with an active agent keeps its folder and name when a plain shell cd's away.
        this.model.add_space(
            "sp-agent",
            "",
            "/home/u/Work/ProjA",
            crate::window::Tab::with_pane("tb-agent", "", crate::window::AppWindow::acp_pane_node("p-agent", "a1")),
        );
        this.model.add_tab("sp-agent", crate::window::Tab::new("tb-t2", "", "p-t2", "t2"));
        this.model.select_tab("tb-t2");
        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t1", "state": "live", "argv": ["zsh"],
                    "foreground": { "pid": 200, "name": "zsh", "argv": ["zsh"], "cwd": "/home/u/temp" },
                    "cwd": "/home/u/temp",
                    "labels": { "herdr.space": "sp1", "herdr.owner_space": "sp1", "herdr.tab": "tb1" }
                },
                {
                    "address": "t2", "state": "live", "argv": ["zsh"],
                    "foreground": { "pid": 201, "name": "zsh", "argv": ["zsh"], "cwd": "/home/u/elsewhere" },
                    "cwd": "/home/u/Work/ProjA",
                    "labels": { "herdr.space": "sp-agent", "herdr.owner_space": "sp-agent", "herdr.tab": "tb-t2" }
                }
            ],
            "agents": [{
                "address": "a1", "agent": "claude", "state": "live",
                "status": { "state": "idle", "app": "claude" },
                "cwd": "/home/u/Work/ProjA",
                "labels": { "herdr.space": "sp-agent", "herdr.owner_space": "sp-agent", "herdr.tab": "tb-agent" }
            }]
        }), window, cx);
        let locked = this.model.space("sp-agent").expect("locked space");
        assert_eq!(locked.folder, "/home/u/Work/ProjA");
        assert_eq!(this.model.space_name(locked, "/home/u"), "ProjA");

        // tab.new with worktree "off" (with or without explicit folder) starts in the foreground dir.
        let no_folder = this.run_as(
            "tab.new",
            json!({ "space": "sp1", "name": "Claude", "argv": ["claude"], "worktree": "off" }),
            false,
            window,
            cx,
        );
        assert!(no_folder.get("error").is_none(), "{no_folder}");
        let p1 = runs.try_iter().last().expect("terminal.run params");
        assert_eq!(p1["cwd"], json!("/home/u/temp"));
        assert_eq!(p1["worktree"], json!("off"));
        let explicit = this.run_as(
            "tab.new",
            json!({ "space": "sp1", "name": "Claude", "argv": ["claude"], "worktree": "off", "folder": "/home/u/temp" }),
            false,
            window,
            cx,
        );
        assert!(explicit.get("error").is_none(), "{explicit}");
        let p2 = runs.try_iter().last().expect("terminal.run params");
        assert_eq!(p2["cwd"], json!("/home/u/temp"));
        assert_eq!(p2["worktree"], json!("off"));
    });
}

#[gpui::test]
fn worktree_untrusted_provider_parses_and_offers_trust_retry(cx: &mut gpui::TestAppContext) {
    use serde_json::{Value, json};
    let parsed = crate::window::AppWindow::parse_worktree_blocked_error(
        r#"terminal.run: WORKTREE_BLOCKED:{"code":"untrusted_workspace_provider","cwd":"/w","owner":"/repo owner","config_path":"/home/u/.config/herdr2/workspace-providers.json","session_owner":false} (see `h2 schema`)"#,
    )
    .expect("JSON blocker");
    assert_eq!(parsed["code"], json!("untrusted_workspace_provider"));
    assert_eq!(parsed["owner"], json!("/repo owner"));
    assert_eq!(
        parsed["config_path"],
        json!("/home/u/.config/herdr2/workspace-providers.json")
    );
    assert_eq!(parsed["session_owner"], json!(false));

    let fallback = crate::window::AppWindow::parse_worktree_blocked_error(
        "terminal.run: --worktree always: untrusted workspace provider. After reviewing the hook, add /canonical owner to the JSON array in /home/u/.config/herdr2/workspace-providers.json (review the workspace provider hook, then add the owner's canonical path to the JSON array in workspace-providers.json and retry)",
    )
    .expect("plain untrusted provider fallback");
    assert_eq!(fallback["code"], json!("untrusted_workspace_provider"));
    assert_eq!(fallback["owner"], json!("/canonical owner"));
    assert_eq!(
        fallback["config_path"],
        json!("/home/u/.config/herdr2/workspace-providers.json")
    );
    assert_eq!(fallback["session_owner"], json!(false));

    let session = crate::window::AppWindow::parse_worktree_blocked_error(
        "untrusted session workspace provider owner. After reviewing the hook, add /parent/owner to the JSON array in /cfg/workspace-providers.json",
    )
    .expect("plain session owner fallback");
    assert_eq!(session["owner"], json!("/parent/owner"));
    assert_eq!(
        session["config_path"],
        json!("/cfg/workspace-providers.json")
    );
    assert_eq!(session["session_owner"], json!(true));

    let (view, cx) = open_window(
        cx,
        "unused",
        "",
        json!({
            "id": "context", "type": "block", "content": { "tab": "active" }
        }),
    );
    view.update_in(cx, |this, window, cx| {
        let retry = json!({"name": "tab.new", "args": {"space": "sp1", "name": "Claude", "argv": ["claude"], "worktree": "always"}});
        this.open_worktree_blocked_dialog_with_retry("", &parsed, Some("rohan"), Some(&retry), window, cx);
        let ov = this.overlays.iter().find(|o| o.id == "worktree-blocked").expect("worktree-blocked dialog");
        let props = &this.copies.get(&ov.slot).unwrap().inst.props;
        let detail = props["detail"].as_str().expect("detail");
        assert!(detail.contains(".herdr2/workspace-provider"), "{detail}");
        assert!(detail.contains("workspace-providers.json"), "{detail}");
        assert!(detail.contains("/repo owner"), "{detail}");
        assert!(detail.contains("/home/u/.config/herdr2/workspace-providers.json"), "{detail}");
        let zh = crate::settings::get().language == crate::settings::Language::ZhCn;
        assert_eq!(props["confirmLabel"], json!(if zh { "一键添加配置并重试" } else { "Add to Allowlist & Retry" }));
        assert_eq!(props["command"]["name"], json!("worktree.trust_provider"));
        assert_eq!(props["command"]["args"]["path"], json!("/repo owner"));
        assert_eq!(props["command"]["args"]["on"], json!("rohan"));
        assert_eq!(props["command"]["args"]["retry"], retry);

        this.open_worktree_blocked_dialog("", &parsed, window, cx);
        let ov = this.overlays.iter().find(|o| o.id == "worktree-blocked").expect("worktree-blocked dialog");
        let props = &this.copies.get(&ov.slot).unwrap().inst.props;
        assert_eq!(props["confirmLabel"], json!(if zh { "一键添加配置" } else { "Add to Allowlist" }));
        assert_eq!(props["command"]["args"]["on"], Value::Null);
        assert_eq!(props["command"]["args"]["retry"], Value::Null);
    });
}

#[test]
fn worktree_trust_provider_adds_and_retries_command() {
    in_own_process("agents_and_worktrees::worktree_trust_provider_adds_and_retries");
}

#[gpui::test]
fn worktree_trust_provider_adds_and_retries(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("worktree_trust_provider_adds_and_retries") {
        return;
    }
    let (core, requests) = answering_requests();
    let (view, cx) = open_window_on(
        cx,
        core,
        "unused",
        "",
        json!({
            "id": "context", "type": "block", "content": { "tab": "active" }
        }),
    );
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        this.model.add_space("sp1", "", "/repo/app", crate::window::Tab::new("tb1", "", "p1", "t1"));
        this.model.select_tab("tb1");
        let retry = json!({"name": "tab.new", "args": {"space": "sp1", "name": "Claude", "argv": ["claude"], "worktree": "off"}});
        let r = this.run_as(
            "worktree.trust_provider",
            json!({"path": "/repo/owner", "on": "wsl", "retry": retry}),
            true,
            window,
            cx,
        );
        assert!(r.get("error").is_none(), "{r}");
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        let ready = view.update(cx, |this, _| {
            this.model.space("sp1").is_some_and(|s| s.tabs.len() > 1)
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "trust_provider did not retry"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let reqs: Vec<_> = requests.try_iter().collect();
    assert!(
        reqs.iter()
            .any(|(method, params)| method == "worktree.providers.add"
                && params == &json!({"path": "/repo/owner", "on": "wsl"})),
        "{reqs:?}"
    );
    assert!(
        reqs.iter()
            .any(|(method, params)| method == "terminal.run" && params["worktree"] == json!("off")),
        "{reqs:?}"
    );
}

#[test]
fn async_worktree_tab_new_publishes_loading_and_handles_failure() {
    in_own_process(
        "agents_and_worktrees::async_worktree_tab_new_publishes_loading_and_handles_failure_impl",
    );
}

#[gpui::test]
fn async_worktree_tab_new_publishes_loading_and_handles_failure_impl(
    cx: &mut gpui::TestAppContext,
) {
    use serde_json::{Value, json};
    if !running_alone("async_worktree_tab_new_publishes_loading_and_handles_failure_impl") {
        return;
    }
    let (core, runs, release) = gated_terminal_core();
    let (view, cx) = open_window_on(
        cx,
        core,
        "unused",
        "",
        json!({
            "id": "context", "type": "block", "content": { "tab": "active" }
        }),
    );
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        this.model.add_space("sp1", "", "/repo/app", crate::window::Tab::new("tb1", "", "p1", "t1"));
        this.model.select_tab("tb1");
        let out = this.run_as(
            "tab.new",
            json!({"space": "sp1", "name": "Claude", "argv": ["claude"], "worktree": "always", "worktree_name": "feat/x"}),
            false,
            window,
            cx,
        );
        assert!(out.get("error").is_none(), "{out}");
        let creating = crate::mods::shared("worktree.creating").expect("worktree.creating published");
        assert_eq!(creating["active"], json!(true));
        assert_eq!(creating["label"], json!("Claude"));
        assert_eq!(creating["folder"], json!("/repo/app"));
        assert_eq!(creating["worktree_name"], json!("feat/x"));
        assert_eq!(creating["machine"], Value::Null);
        assert!(creating["started_ms"].as_u64().is_some(), "{creating}");
        assert!(this.copies.values().any(|c| c.inst.props.get("title") == Some(&json!("Creating worktree…"))), "creating toast shown");
        assert_eq!(this.model.space("sp1").unwrap().tabs.len(), 1, "tab appears only after creation");
    });
    let rel = release.clone();
    let waiter = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        rel.send(Ok(
            json!({"address": "t9", "cwd": "/repo/.herdr/worktrees/feat-x"}),
        ))
        .unwrap();
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        let done = view.update(cx, |this, _| {
            crate::mods::shared("worktree.creating") == Some(Value::Null)
                && this.model.space("sp1").is_some_and(|sp| sp.tabs.len() == 2)
        });
        if done {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "async worktree tab did not complete"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    waiter.join().unwrap();
    let params = runs.try_iter().last().expect("terminal.run request");
    assert_eq!(params["worktree"], json!("always"));
    assert_eq!(params["worktree_name"], json!("feat/x"));
    assert_eq!(params["cwd"], json!("/repo/app"));
    view.update(cx, |this, _| {
        let sp = this.model.space("sp1").expect("sp1");
        let tab = sp.tabs.last().expect("new tab");
        assert_eq!(tab.name, "Claude");
        assert!(
            tab.root
                .panes()
                .iter()
                .any(|n| n.any_terminal() == Some("t9"))
        );
        assert!(this.born.borrow().contains_key("t9"));
        assert_eq!(
            this.cwds.get("t9").map(String::as_str),
            Some("/repo/.herdr/worktrees/feat-x")
        );
        assert!(
            !this
                .copies
                .values()
                .any(|c| c.inst.props.get("title") == Some(&json!("Creating worktree…"))),
            "creating toast closed"
        );
    });

    // Failure with WORKTREE_BLOCKED opens the trust dialog with machine + retry.
    let retry_args =
        json!({"space": "sp1", "name": "Claude", "argv": ["claude"], "worktree": "always"});
    view.update_in(cx, |this, window, cx| {
        let out = this.run_as("tab.new", retry_args.clone(), false, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_eq!(
            crate::mods::shared("worktree.creating").and_then(|v| v["active"].as_bool()),
            Some(true)
        );
    });
    let rel = release.clone();
    let waiter = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let message = "terminal.run: --worktree always: untrusted workspace provider. After reviewing the hook, add /repo owner to the JSON array in /cfg/workspace-providers.json\nWORKTREE_BLOCKED:{\"code\":\"untrusted_workspace_provider\",\"cwd\":\"/repo/app\",\"owner\":\"/repo owner\",\"config_path\":\"/cfg/workspace-providers.json\",\"session_owner\":false} (see `h2 schema`)";
        rel.send(Err(json!({"code": -32602, "message": message, "data": {"kind": "invalid_params", "hint": "see `h2 schema`"}})))
            .unwrap();
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        let done = view.update(cx, |this, _| {
            crate::mods::shared("worktree.creating") == Some(Value::Null)
                && this.overlays.iter().any(|o| o.id == "worktree-blocked")
        });
        if done {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "blocked error did not open dialog"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    waiter.join().unwrap();
    view.update(cx, |this, _| {
        let ov = this
            .overlays
            .iter()
            .find(|o| o.id == "worktree-blocked")
            .expect("blocked dialog");
        let props = &this.copies.get(&ov.slot).unwrap().inst.props;
        assert_eq!(props["command"]["name"], json!("worktree.trust_provider"));
        assert_eq!(props["command"]["args"]["path"], json!("/repo owner"));
        assert_eq!(props["command"]["args"]["on"], Value::Null);
        assert_eq!(
            props["command"]["args"]["retry"],
            json!({"name": "tab.new", "args": retry_args})
        );
        let zh = crate::settings::get().language == crate::settings::Language::ZhCn;
        assert_eq!(
            props["confirmLabel"],
            json!(if zh {
                "一键添加配置并重试"
            } else {
                "Add to Allowlist & Retry"
            })
        );
    });
}
