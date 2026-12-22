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
/// with the 8 px margin: its body may not paint past the window border
/// (the reported right-edge menu clip).
#[gpui::test]
fn popup_at_right_edge_snaps_inside(cx: &mut TestAppContext) {
    struct PopupView { at: gpui::Point<gpui::Pixels> }
    impl Render for PopupView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(crate::window::position_popup(
                self.at,
                div().id("popup-body").debug_selector(|| "POPUP".into()).w(px(220.)).h(px(140.)).bg(gpui::rgb(0x00ff00)),
            ))
        }
    }
    let window = cx.open_window(size(px(800.), px(600.)), |_, _| PopupView {
        at: point(px(770.), px(100.)),   // 220 wide: 770 + 220 = 990, well past the 800 px edge
    });
    cx.run_until_parked();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    let bounds = visual.debug_bounds("POPUP").expect("the popup body never laid out");
    // The right edge sits exactly 8 px inside the window: SwitchAnchor alone
    // would turn the anchor around and stop 220 px short (right at 770), so
    // this range pins the margin, not just "somewhere inside". A pixel of
    // rounding is allowed.
    assert!(
        bounds.right() >= gpui::px(780.) && bounds.right() <= gpui::px(793.),
        "popup is not snapped to the right margin: right = {:?}",
        bounds.right(),
    );
    assert!(
        bounds.left() >= gpui::px(8.),
        "popup lost its left margin: left = {:?}",
        bounds.left(),
    );
}

#[gpui::test]
fn agent_and_tab_renames_sync_names_and_keep_terminal_stays_dynamic(cx: &mut TestAppContext) {
    use serde_json::{Value, json};
    if !running_alone("agent_and_tab_renames_sync_names_and_keep_terminal_stays_dynamic") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        let mut tb1 = crate::window::Tab::with_pane("tb1", "", crate::window::AppWindow::acp_pane_node("p1", "a1"));
        tb1.focus("p1");
        this.model.add_space("sp1", "Repo", "/tmp/repo", tb1);
        this.live.insert("a1".into(), json!({
            "address": "a1",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "status": "idle",
            "title": "Claude Code",
            "semantic_title": "初始任务",
            "labels": {}
        }));
        this.live_order = vec!["a1".into()];
        this.publish(cx);

        // 1. agent.rename sets herdr.name and tab.name, and survives an in-flight stale listing.
        assert!(this.run_as("agent.rename", json!({ "terminal": "a1", "name": "自定义名称" }), false, window, cx).get("error").is_none());
        assert_eq!(this.live["a1"]["labels"]["herdr.name"], json!("自定义名称"));
        assert_eq!(this.model.tab("tb1").map(|t| t.name.as_str()), Some("自定义名称"));
        let published = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert_eq!(published.iter().find(|v| v["address"] == json!("a1")).unwrap()["custom_name"], json!("自定义名称"));

        // Simulate an in-flight core event arriving before write_core_label finishes.
        this.terminals_listed(json!({
            "terminals": [],
            "agents": [{
                "address": "a1",
                "agent": "claude",
                "state": "live",
                "status": { "state": "working" },
                "title": "Claude Code",
                "semantic_title": "初始任务",
                "labels": {}
            }]
        }), window, cx);
        assert_eq!(this.live["a1"]["labels"]["herdr.name"], json!("自定义名称"), "pending rename must not be reverted by stale listing");

        // 2. tab.rename on a single-pane tab syncs herdr.name so sidebar agents list updates too.
        assert!(this.run_as("tab.rename", json!({ "id": "tb1", "name": "标签改名" }), false, window, cx).get("error").is_none());
        assert_eq!(this.live["a1"]["labels"]["herdr.name"], json!("标签改名"));
        let published = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert_eq!(published.iter().find(|v| v["address"] == json!("a1")).unwrap()["custom_name"], json!("标签改名"));

        // Clearing tab name also clears herdr.name so automatic semantic_title resumes.
        assert!(this.run_as("tab.rename", json!({ "id": "tb1", "name": "" }), false, window, cx).get("error").is_none());
        assert!(this.live["a1"]["labels"].get("herdr.name").is_none());
        let published = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert_eq!(published.iter().find(|v| v["address"] == json!("a1")).unwrap()["custom_name"], Value::Null);

        // 3. Mounting a headless ACP agent without herdr.name leaves its new tab unnamed so semantic_title updates work.
        this.live.insert("a2".into(), json!({
            "address": "a2",
            "acp": true,
            "agent": "codex",
            "state": "live",
            "keep": false,
            "title": "Old initial title",
            "cwd": "/tmp/repo",
            "labels": {}
        }));
        let keep_out = this.keep_terminal_with_focus("a2", "tab", false, window, cx).unwrap();
        let new_tab_id = keep_out["tab"].as_str().unwrap().to_owned();
        let pending = this.pending_terminals.remove("a2").expect("pending keep for a2");
        this.apply_terminal_change("a2".into(), pending.change, Ok(()), window, cx);
        assert_eq!(this.model.tab(&new_tab_id).map(|t| t.name.as_str()), Some(""), "auto-mounted ACP tab must stay unnamed so semantic_title/title can update");

        // 4. Stale auto/program `herdr.name` (e.g. "Antigravity" on t4j) is filtered out of published
        // `custom_name` so `semantic_title` updates display in real time, and renaming to an auto name clears it.
        this.model.spaces[0].tabs.push(crate::model::Tab::new("tb-t4j", "", "p-t4j", "wsl/t4j"));
        this.terminals_listed(json!({
            "terminals": [{
                "address": "wsl/t4j",
                "state": "live",
                "status": { "app": "antigravity", "state": "working" },
                "semantic_title": "修复热更新同步问题",
                "labels": { "herdr.name": "Antigravity" }
            }],
            "agents": []
        }), window, cx);
        let published_t4j = crate::mods::agents().as_array().cloned().unwrap_or_default();
        let t4j_entry = published_t4j.iter().find(|v| v["address"] == json!("wsl/t4j")).expect("wsl/t4j published");
        assert_eq!(t4j_entry["custom_name"], Value::Null, "auto program herdr.name must not lock custom_name");
        assert_eq!(t4j_entry["semantic_title"], json!("修复热更新同步问题"));
        assert!(this.run_as("agent.rename", json!({ "terminal": "wsl/t4j", "name": "Antigravity" }), false, window, cx).get("error").is_none());
        assert!(this.live["wsl/t4j"]["labels"].get("herdr.name").is_none(), "renaming to auto program name clears herdr.name");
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
fn agent_probe_warm_check_only_refreshes_when_cache_is_missing_or_empty() {
    assert!(crate::window::AppWindow::probe_snapshot_needs_full_refresh(&serde_json::json!({
        "fullProbe": false,
        "agents": [{ "id": "claude", "installed": true, "models": [] }]
    })));
    assert!(crate::window::AppWindow::probe_snapshot_needs_full_refresh(&serde_json::json!({
        "fullProbe": true,
        "agents": [{ "id": "claude", "installed": true, "models": [] }]
    })));
    assert!(!crate::window::AppWindow::probe_snapshot_needs_full_refresh(&serde_json::json!({
        "fullProbe": true,
        "agents": [
            { "id": "claude", "installed": true, "models": ["claude-opus-4-6"] },
            { "id": "codex", "installed": false, "models": [] }
        ]
    })));
    assert!(!crate::window::AppWindow::probe_snapshot_needs_full_refresh(&serde_json::json!({
        "fullProbe": true,
        "agents": [{ "id": "claude", "installed": false, "models": [] }]
    })));
}

#[test]
fn blocked_hold_and_manual_status_follow_strict_user_operation_gates() {
    let t0 = std::time::Instant::now();
    let t1 = t0 + std::time::Duration::from_millis(50);
    let t_settled = t0 + std::time::Duration::from_millis(1200);

    // 1. Unreported PTY agent latched as blocked: passive events, typing without submitting,
    //    bare Enter, and unverified state/turn values MUST NOT release.
    let pty_hold = crate::window::BlockedHold {
        ai_kind: Some("question".into()),
        ai_summary: Some("Confirm deploy?".into()),
        source: "ai",
        latched_action_at: Some(t0),
        latched_turn: 3,
        latched_raw_state: None,
        had_pending_permission: false,
        is_acp: false,
    };
    assert!(!crate::window::should_release_blocked_hold(&pty_hold, false, Some(t0), 3, false, None, 0, false));
    assert!(!crate::window::should_release_blocked_hold(&pty_hold, false, Some(t0), 4, false, Some("working"), 0, false));
    assert!(!crate::window::should_release_blocked_hold(&pty_hold, false, None, 3, false, None, 0, false));
    // Concrete user operation (prompt submit or TUI confirmation key) -> releases hold.
    assert!(crate::window::should_release_blocked_hold(&pty_hold, false, Some(t1), 3, false, None, 0, false));
    // Manual status override -> releases hold.
    assert!(crate::window::should_release_blocked_hold(&pty_hold, true, Some(t0), 3, false, None, 0, false));

    // 1b. Reported PTY agent (e.g. Claude Code / Pair CLI sub-agent) latched on startup
    //     protocol `"blocked"` dialog ("trust this folder"): stays locked while still blocked,
    //     releases once Core reports the dialog cleared (`idle`/`done`), work resumed (`working`),
    //     or a new non-blocked turn completed externally (`h2 keys` / `h2 send` / `h2 pair`).
    let reported_trust_hold = crate::window::BlockedHold {
        ai_kind: Some("permission".into()),
        ai_summary: Some("trust this folder".into()),
        source: "protocol",
        latched_action_at: None,
        latched_turn: 0,
        latched_raw_state: Some("blocked".into()),
        had_pending_permission: false,
        is_acp: false,
    };
    assert!(!crate::window::should_release_blocked_hold(&reported_trust_hold, false, None, 0, false, Some("blocked"), 0, true));
    // Session restore advancing turn while Core STILL reports `blocked` must NOT release.
    assert!(!crate::window::should_release_blocked_hold(&reported_trust_hold, false, None, 2, false, Some("blocked"), 0, true));
    // External confirmation clearing the trust dialog -> releases immediately.
    assert!(crate::window::should_release_blocked_hold(&reported_trust_hold, false, None, 0, false, Some("idle"), 0, true));
    assert!(crate::window::should_release_blocked_hold(&reported_trust_hold, false, None, 0, false, Some("working"), 0, true));
    assert!(crate::window::should_release_blocked_hold(&reported_trust_hold, false, None, 3, false, Some("done"), 0, true));

    // 1c. Reported PTY agent latched by AI after a finished turn (`latched_raw_state == Some("done")`):
    //     passive polls on the same turn MUST stay locked; real resumed work or next turn releases.
    let reported_ai_question_hold = crate::window::BlockedHold {
        ai_kind: Some("question".into()),
        ai_summary: Some("选择认证方案".into()),
        source: "ai",
        latched_action_at: Some(t0),
        latched_turn: 3,
        latched_raw_state: Some("done".into()),
        had_pending_permission: false,
        is_acp: false,
    };
    assert!(!crate::window::should_release_blocked_hold(&reported_ai_question_hold, false, Some(t0), 3, false, Some("done"), 0, true));
    assert!(!crate::window::should_release_blocked_hold(&reported_ai_question_hold, false, Some(t0), 3, false, Some("idle"), 0, true));
    assert!(crate::window::should_release_blocked_hold(&reported_ai_question_hold, false, Some(t0), 3, false, Some("working"), 0, true));
    assert!(crate::window::should_release_blocked_hold(&reported_ai_question_hold, false, Some(t0), 4, false, Some("done"), 0, true));

    // 2. PTY agent latched before any user action (`latched_action_at == None`): first concrete action releases;
    //    and if it later becomes a reported agent reporting `idle`/`working`, startup hold releases.
    let pty_fresh = crate::window::BlockedHold {
        ai_kind: None,
        ai_summary: None,
        source: "inferred",
        latched_action_at: None,
        latched_turn: 0,
        latched_raw_state: None,
        had_pending_permission: false,
        is_acp: false,
    };
    assert!(!crate::window::should_release_blocked_hold(&pty_fresh, false, None, 0, false, None, 0, false));
    assert!(crate::window::should_release_blocked_hold(&pty_fresh, false, Some(t0), 0, false, None, 0, false));
    assert!(!crate::window::should_release_blocked_hold(&pty_fresh, false, None, 0, false, Some("blocked"), 0, true));
    assert!(crate::window::should_release_blocked_hold(&pty_fresh, false, None, 0, false, Some("idle"), 0, true));

    // 3. ACP agent latched on permission or question: passive polls stay locked; permission resolution,
    //    queued prompt, resumed working state, or new turn releases immediately.
    let acp_perm_hold = crate::window::BlockedHold {
        ai_kind: Some("permission".into()),
        ai_summary: Some("Run cargo test".into()),
        source: "permission",
        latched_action_at: None,
        latched_turn: 2,
        latched_raw_state: Some("blocked".into()),
        had_pending_permission: true,
        is_acp: true,
    };
    assert!(!crate::window::should_release_blocked_hold(&acp_perm_hold, false, None, 2, true, Some("blocked"), 0, true));
    assert!(crate::window::should_release_blocked_hold(&acp_perm_hold, false, None, 2, false, Some("working"), 0, true));
    assert!(crate::window::should_release_blocked_hold(&acp_perm_hold, false, None, 3, false, Some("idle"), 0, true));
    assert!(crate::window::should_release_blocked_hold(&acp_perm_hold, false, None, 2, true, Some("blocked"), 1, true));

    // 4. Manual status stays locked on passive polls, and releases on a new concrete user operation
    //    or a newly started reported turn after settling.
    let manual = crate::window::ManualStatus {
        status: Some("done".into()),
        set_at: t0,
        label_synced: true,
        latched_action_at: Some(t0),
        latched_turn: 4,
        latched_raw_state: Some("idle".into()),
    };
    assert!(!crate::window::should_release_manual_status(&manual, t1, Some(t0), 4, Some("idle"), true));
    assert!(!crate::window::should_release_manual_status(&manual, t_settled, Some(t0), 4, Some("idle"), true));
    assert!(crate::window::should_release_manual_status(&manual, t1, Some(t1), 4, Some("idle"), false));
    assert!(crate::window::should_release_manual_status(&manual, t_settled, Some(t0), 5, Some("idle"), true));
    assert!(crate::window::should_release_manual_status(&manual, t_settled, Some(t0), 4, Some("working"), true));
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
fn folder_info_recognizes_fresh_unborn_git_repo_without_commits() {
    let tmp = std::env::temp_dir().join(format!("herdr-unborn-repo-{}", std::process::id()));
    let repo = tmp.join("Work").join("KnowBase").join("AI2D").join("openskydive-android");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&repo).unwrap();
    let init = std::process::Command::new("git")
        .args(["-C", repo.to_str().unwrap(), "init"])
        .output()
        .expect("git init");
    assert!(init.status.success(), "git init failed: {}", String::from_utf8_lossy(&init.stderr));

    let repo_s = std::fs::canonicalize(&repo).unwrap().to_string_lossy().into_owned();
    let (info, is_repo) = crate::window::folder_info(&repo_s, tmp.to_str().unwrap(), None);
    assert!(is_repo, "fresh git init repo must be detected as a repo");
    assert!(info.is_repo, "FolderInfo.is_repo must be true for unborn HEAD repo");
    assert_eq!(info.top, repo_s);
    assert!(info.branch.is_some(), "unborn HEAD branch name should be resolved");
    assert!(
        !crate::window::path_matches_root_with_repo(
            &repo_s,
            info.repo_top(),
            &tmp.join("Work").to_string_lossy(),
            true,
            true,
        ),
        "remote parent container `Work` must not swallow fresh unborn git repo"
    );
    let _ = std::fs::remove_dir_all(&tmp);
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
