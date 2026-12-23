use super::*;

/// with the 8 px margin: its body may not paint past the window border
/// (the reported right-edge menu clip).
#[gpui::test]
fn popup_at_right_edge_snaps_inside(cx: &mut TestAppContext) {
    struct PopupView {
        at: gpui::Point<gpui::Pixels>,
    }
    impl Render for PopupView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(crate::window::position_popup(
                self.at,
                div()
                    .id("popup-body")
                    .debug_selector(|| "POPUP".into())
                    .w(px(220.))
                    .h(px(140.))
                    .bg(gpui::rgb(0x00ff00)),
            ))
        }
    }
    let window = cx.open_window(size(px(800.), px(600.)), |_, _| PopupView {
        at: point(px(770.), px(100.)), // 220 wide: 770 + 220 = 990, well past the 800 px edge
    });
    cx.run_until_parked();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    let bounds = visual
        .debug_bounds("POPUP")
        .expect("the popup body never laid out");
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
    assert!(!crate::window::should_release_blocked_hold(
        &pty_hold,
        false,
        Some(t0),
        3,
        false,
        None,
        0,
        false
    ));
    assert!(!crate::window::should_release_blocked_hold(
        &pty_hold,
        false,
        Some(t0),
        4,
        false,
        Some("working"),
        0,
        false
    ));
    assert!(!crate::window::should_release_blocked_hold(
        &pty_hold, false, None, 3, false, None, 0, false
    ));
    // Concrete user operation (prompt submit or TUI confirmation key) -> releases hold.
    assert!(crate::window::should_release_blocked_hold(
        &pty_hold,
        false,
        Some(t1),
        3,
        false,
        None,
        0,
        false
    ));
    // Manual status override -> releases hold.
    assert!(crate::window::should_release_blocked_hold(
        &pty_hold,
        true,
        Some(t0),
        3,
        false,
        None,
        0,
        false
    ));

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
    assert!(!crate::window::should_release_blocked_hold(
        &reported_trust_hold,
        false,
        None,
        0,
        false,
        Some("blocked"),
        0,
        true
    ));
    // Session restore advancing turn while Core STILL reports `blocked` must NOT release.
    assert!(!crate::window::should_release_blocked_hold(
        &reported_trust_hold,
        false,
        None,
        2,
        false,
        Some("blocked"),
        0,
        true
    ));
    // External confirmation clearing the trust dialog -> releases immediately.
    assert!(crate::window::should_release_blocked_hold(
        &reported_trust_hold,
        false,
        None,
        0,
        false,
        Some("idle"),
        0,
        true
    ));
    assert!(crate::window::should_release_blocked_hold(
        &reported_trust_hold,
        false,
        None,
        0,
        false,
        Some("working"),
        0,
        true
    ));
    assert!(crate::window::should_release_blocked_hold(
        &reported_trust_hold,
        false,
        None,
        3,
        false,
        Some("done"),
        0,
        true
    ));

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
    assert!(!crate::window::should_release_blocked_hold(
        &reported_ai_question_hold,
        false,
        Some(t0),
        3,
        false,
        Some("done"),
        0,
        true
    ));
    assert!(!crate::window::should_release_blocked_hold(
        &reported_ai_question_hold,
        false,
        Some(t0),
        3,
        false,
        Some("idle"),
        0,
        true
    ));
    assert!(crate::window::should_release_blocked_hold(
        &reported_ai_question_hold,
        false,
        Some(t0),
        3,
        false,
        Some("working"),
        0,
        true
    ));
    assert!(crate::window::should_release_blocked_hold(
        &reported_ai_question_hold,
        false,
        Some(t0),
        4,
        false,
        Some("done"),
        0,
        true
    ));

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
    assert!(!crate::window::should_release_blocked_hold(
        &pty_fresh, false, None, 0, false, None, 0, false
    ));
    assert!(crate::window::should_release_blocked_hold(
        &pty_fresh,
        false,
        Some(t0),
        0,
        false,
        None,
        0,
        false
    ));
    assert!(!crate::window::should_release_blocked_hold(
        &pty_fresh,
        false,
        None,
        0,
        false,
        Some("blocked"),
        0,
        true
    ));
    assert!(crate::window::should_release_blocked_hold(
        &pty_fresh,
        false,
        None,
        0,
        false,
        Some("idle"),
        0,
        true
    ));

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
    assert!(!crate::window::should_release_blocked_hold(
        &acp_perm_hold,
        false,
        None,
        2,
        true,
        Some("blocked"),
        0,
        true
    ));
    assert!(crate::window::should_release_blocked_hold(
        &acp_perm_hold,
        false,
        None,
        2,
        false,
        Some("working"),
        0,
        true
    ));
    assert!(crate::window::should_release_blocked_hold(
        &acp_perm_hold,
        false,
        None,
        3,
        false,
        Some("idle"),
        0,
        true
    ));
    assert!(crate::window::should_release_blocked_hold(
        &acp_perm_hold,
        false,
        None,
        2,
        true,
        Some("blocked"),
        1,
        true
    ));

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
    assert!(!crate::window::should_release_manual_status(
        &manual,
        t1,
        Some(t0),
        4,
        Some("idle"),
        true
    ));
    assert!(!crate::window::should_release_manual_status(
        &manual,
        t_settled,
        Some(t0),
        4,
        Some("idle"),
        true
    ));
    assert!(crate::window::should_release_manual_status(
        &manual,
        t1,
        Some(t1),
        4,
        Some("idle"),
        false
    ));
    assert!(crate::window::should_release_manual_status(
        &manual,
        t_settled,
        Some(t0),
        5,
        Some("idle"),
        true
    ));
    assert!(crate::window::should_release_manual_status(
        &manual,
        t_settled,
        Some(t0),
        4,
        Some("working"),
        true
    ));
}

#[test]
fn folder_info_recognizes_fresh_unborn_git_repo_without_commits() {
    let tmp = std::env::temp_dir().join(format!("herdr-unborn-repo-{}", std::process::id()));
    let repo = tmp
        .join("Work")
        .join("KnowBase")
        .join("AI2D")
        .join("openskydive-android");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&repo).unwrap();
    let init = std::process::Command::new("git")
        .args(["-C", repo.to_str().unwrap(), "init"])
        .output()
        .expect("git init");
    assert!(
        init.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    let repo_s = std::fs::canonicalize(&repo)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let (info, is_repo) = crate::window::folder_info(&repo_s, tmp.to_str().unwrap(), None);
    assert!(is_repo, "fresh git init repo must be detected as a repo");
    assert!(
        info.is_repo,
        "FolderInfo.is_repo must be true for unborn HEAD repo"
    );
    assert_eq!(info.top, repo_s);
    assert!(
        info.branch.is_some(),
        "unborn HEAD branch name should be resolved"
    );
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
fn agent_probe_warm_check_only_refreshes_when_cache_is_missing_or_empty() {
    assert!(crate::window::AppWindow::probe_snapshot_needs_full_refresh(
        &serde_json::json!({
            "fullProbe": false,
            "agents": [{ "id": "claude", "installed": true, "models": [] }]
        })
    ));
    assert!(crate::window::AppWindow::probe_snapshot_needs_full_refresh(
        &serde_json::json!({
            "fullProbe": true,
            "agents": [{ "id": "claude", "installed": true, "models": [] }]
        })
    ));
    assert!(
        !crate::window::AppWindow::probe_snapshot_needs_full_refresh(&serde_json::json!({
            "fullProbe": true,
            "agents": [
                { "id": "claude", "installed": true, "models": ["claude-opus-4-6"] },
                { "id": "codex", "installed": false, "models": [] }
            ]
        }))
    );
    assert!(
        !crate::window::AppWindow::probe_snapshot_needs_full_refresh(&serde_json::json!({
            "fullProbe": true,
            "agents": [{ "id": "claude", "installed": false, "models": [] }]
        }))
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
fn auto_tab_names_cover_cli_aliases_and_machine_prefixes_without_hijacking_custom_names() {
    use serde_json::json;
    let rec = json!({"program": {"name": "Gemini CLI", "key": "gemini"}, "agent": "gemini"});
    for name in [
        "gemini",
        "Gemini CLI",
        "gemini-cli",
        "qwen code",
        "qwen-code",
        "GitHub Copilot",
        "antigravity cli",
        "antigravity-cli",
        "kimi code",
        "kimi-cli",
        "ubuntu-p2p/agy",
        "devbox/claude",
        "ubuntu-p2p/Claude Code",
        "ubuntu-p2p/t4",
        "ubuntu-p2p/Gemini CLI",
    ] {
        assert!(
            crate::window::AppWindow::is_auto_tab_name_for_addr(name, Some(&rec), "ubuntu-p2p/t4"),
            "{name} should be auto"
        );
    }
    for name in ["项目管理", "my-repo/work", "repo/feature", "ubuntu-p2p/custom-work"] {
        assert!(
            !crate::window::AppWindow::is_auto_tab_name_for_addr(name, Some(&rec), "ubuntu-p2p/t4"),
            "{name} should stay explicit custom"
        );
    }
    // Program/agent fields still identify auto names behind a machine prefix.
    let custom_prog = json!({"program": {"name": "Some Agent", "key": "some-agent"}, "agent": "some-agent"});
    assert!(crate::window::AppWindow::is_auto_tab_name_for_addr(
        "devbox/Some Agent",
        Some(&custom_prog),
        "devbox/t9"
    ));
    assert!(crate::window::AppWindow::is_auto_tab_name_for_addr("devbox/t9", Some(&custom_prog), "devbox/t9"));
}

#[test]
fn program_of_recognizes_gemini_and_bwrap_wrapped_claude() {
    use serde_json::json;
    let gemini = crate::window::program_of(&json!({}), Some(&json!(["gemini"])));
    assert_eq!(gemini["key"], json!("gemini"));
    assert_eq!(gemini["agent"], json!(true));
    let bwrap = crate::window::program_of(
        &json!({}),
        Some(&json!([
            "bwrap",
            "--dev-bind",
            "/",
            "/",
            "--",
            "claude",
            "--dangerously-skip-permissions"
        ])),
    );
    assert_eq!(bwrap["key"], json!("claude"));
    assert_eq!(bwrap["agent"], json!(true));
}
