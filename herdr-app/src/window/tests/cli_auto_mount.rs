use super::*;

#[test]
fn kept_root_cli_agents_auto_mount_policy() {
    use serde_json::json;

    let feishu_cli = json!({
        "address": "t6c",
        "state": "live",
        "keep": true,
        "parent": null,
        "program": { "key": "antigravity", "name": "Antigravity", "agent": true, "shell": false },
        "report": { "app": "antigravity", "state": "idle" },
        "labels": {}
    });
    assert!(crate::window::agent_restore::should_auto_mount_cli(&feishu_cli));

    let ephemeral_cli = json!({
        "address": "t7",
        "state": "live",
        "keep": false,
        "parent": null,
        "program": { "key": "claude", "agent": true },
        "labels": {}
    });
    assert!(!crate::window::agent_restore::should_auto_mount_cli(&ephemeral_cli));

    let plain_shell = json!({
        "address": "t8",
        "state": "live",
        "keep": true,
        "parent": null,
        "program": { "key": "shell", "agent": false, "shell": true },
        "labels": {}
    });
    assert!(!crate::window::agent_restore::should_auto_mount_cli(&plain_shell));

    let parked_cli = json!({
        "address": "t9",
        "state": "live",
        "keep": true,
        "parent": null,
        "program": { "key": "claude", "agent": true },
        "labels": { "herdr.parked": "1" }
    });
    assert!(!crate::window::agent_restore::should_auto_mount_cli(&parked_cli));

    let trashed_cli = json!({
        "address": "t10",
        "state": "live",
        "keep": true,
        "parent": null,
        "program": { "key": "claude", "agent": true },
        "labels": { "herdr.trashed": "1797226706105" }
    });
    assert!(!crate::window::agent_restore::should_auto_mount_cli(&trashed_cli));

    let child_cli = json!({
        "address": "t11",
        "state": "live",
        "keep": true,
        "parent": "t1",
        "program": { "key": "claude", "agent": true },
        "labels": {}
    });
    assert!(!crate::window::agent_restore::should_auto_mount_cli(&child_cli));

    let pair_sub_cli = json!({
        "address": "t12",
        "state": "live",
        "keep": true,
        "parent": null,
        "program": { "key": "claude", "agent": true },
        "labels": { "pair.role": "sub", "pair.main": "t1" }
    });
    assert!(!crate::window::agent_restore::should_auto_mount_cli(&pair_sub_cli));

    let side_chat_cli = json!({
        "address": "t13",
        "state": "live",
        "keep": true,
        "parent": null,
        "lineage": { "kind": "side-chat", "parent": "t1" },
        "program": { "key": "claude", "agent": true },
        "labels": {}
    });
    assert!(!crate::window::agent_restore::should_auto_mount_cli(&side_chat_cli));

    let drove_worker_cli = json!({
        "address": "t14",
        "state": "live",
        "keep": true,
        "parent": null,
        "program": { "key": "claude", "agent": true },
        "labels": { "drove.worker": "wrk_1" }
    });
    assert!(!crate::window::agent_restore::should_auto_mount_cli(&drove_worker_cli));

    let explicit_space_cli = json!({
        "address": "t15",
        "state": "live",
        "keep": true,
        "parent": null,
        "program": { "key": "claude", "agent": true },
        "labels": { "herdr.space": "sp1" }
    });
    assert!(!crate::window::agent_restore::should_auto_mount_cli(&explicit_space_cli));
}

#[test]
fn feishu_cli_sessions_auto_mount_into_spaces_dedup_and_respect_park() {
    in_own_process("cli_auto_mount::feishu_cli_sessions_auto_mount_into_spaces_dedup_and_respect_park_impl");
}

#[gpui::test]
fn feishu_cli_sessions_auto_mount_into_spaces_dedup_and_respect_park_impl(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("feishu_cli_sessions_auto_mount_into_spaces_dedup_and_respect_park_impl") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        this.model.add_space(
            "sp-repo",
            "repo",
            "/tmp/existing-repo",
            crate::window::Tab::new("tb-sh", "", "p-sh", "t1"),
        );
        assert_eq!(this.model.active.as_deref(), Some("sp-repo"));

        // 1. Feishu opens three kept CLI agents without `herdr.space`:
        //    - `t6c` in `/tmp/existing-repo` -> mounts as a new tab in `sp-repo`
        //    - `t6d` & `t6e` in the same new folder `/tmp/feishu-proj` -> share one newly created space
        //    - `t-shell` is a kept plain shell -> must NOT auto-mount
        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t1",
                    "state": "live",
                    "keep": true,
                    "argv": ["/bin/zsh"],
                    "cwd": "/tmp/existing-repo",
                    "labels": { "herdr.space": "sp-repo", "herdr.tab": "tb-sh" }
                },
                {
                    "address": "t6c",
                    "state": "live",
                    "keep": true,
                    "argv": ["agy", "--dangerously-skip-permissions"],
                    "cwd": "/tmp/existing-repo",
                    "status": { "app": "antigravity", "state": "idle" },
                    "labels": {}
                },
                {
                    "address": "t6d",
                    "state": "live",
                    "keep": true,
                    "argv": ["agy", "--dangerously-skip-permissions"],
                    "cwd": "/tmp/feishu-proj",
                    "status": { "app": "antigravity", "state": "idle" },
                    "labels": {}
                },
                {
                    "address": "t6e",
                    "state": "live",
                    "keep": true,
                    "argv": ["claude", "--dangerously-skip-permissions"],
                    "cwd": "/tmp/feishu-proj",
                    "status": { "app": "claude-code", "state": "idle" },
                    "labels": {}
                },
                {
                    "address": "t-shell",
                    "state": "live",
                    "keep": true,
                    "argv": ["/bin/zsh"],
                    "cwd": "/tmp/other-shell",
                    "labels": {}
                }
            ],
            "agents": []
        }), window, cx);

        assert!(!this.pending_terminals.contains_key("t-shell"), "plain shell must not auto-mount");
        let p_c = this.pending_terminals.remove("t6c").expect("t6c auto-mount scheduled");
        let p_d = this.pending_terminals.remove("t6d").expect("t6d auto-mount scheduled");
        let p_e = this.pending_terminals.remove("t6e").expect("t6e auto-mount scheduled");

        let (sp_d, sp_e) = match (&p_d.change, &p_e.change) {
            (
                crate::window::TerminalChange::Keep { space: sd, create_space: Some((fd, None)), .. },
                crate::window::TerminalChange::Keep { space: se, create_space: Some((fe, None)), .. },
            ) => {
                assert_eq!(fd, "/tmp/feishu-proj");
                assert_eq!(fe, "/tmp/feishu-proj");
                (sd.clone(), se.clone())
            }
            _ => panic!("expected paired create_space keeps"),
        };
        assert_eq!(sp_d, sp_e, "two unmounted CLI agents in the same new folder must share one space");

        this.apply_terminal_change("t6c".into(), p_c.change, Ok(()), window, cx);
        this.apply_terminal_change("t6d".into(), p_d.change, Ok(()), window, cx);
        this.apply_terminal_change("t6e".into(), p_e.change, Ok(()), window, cx);

        // `t6c` joined `sp-repo`; `t6d` and `t6e` both live in the single new `/tmp/feishu-proj` space;
        // active space did not steal focus away from `sp-repo`.
        assert_eq!(this.model.active.as_deref(), Some("sp-repo"));
        let pane_c = this.model.pane_of("t6c").expect("t6c mounted");
        assert_eq!(this.model.space_of(&pane_c).map(|s| s.id.as_str()), Some("sp-repo"));
        let pane_d = this.model.pane_of("t6d").expect("t6d mounted");
        let pane_e = this.model.pane_of("t6e").expect("t6e mounted");
        assert_eq!(this.model.space_of(&pane_d).map(|s| s.id.as_str()), Some(sp_d.as_str()));
        assert_eq!(this.model.space_of(&pane_e).map(|s| s.id.as_str()), Some(sp_d.as_str()));
        assert_eq!(
            this.model.spaces.iter().filter(|s| s.folder == "/tmp/feishu-proj").count(),
            1,
            "must create exactly one workspace for /tmp/feishu-proj"
        );

        let spaces_pub = crate::mods::spaces().as_array().cloned().unwrap_or_default();
        assert!(spaces_pub.iter().any(|s| s["id"] == json!(sp_d)), "new Feishu space published in spaces()");
        let agents_pub = crate::mods::agents().as_array().cloned().unwrap_or_default();
        for (addr, want_sp) in [("t6c", "sp-repo"), ("t6d", sp_d.as_str()), ("t6e", sp_d.as_str())] {
            let entry = agents_pub.iter().find(|a| a["address"] == json!(addr)).expect("agent published");
            assert_eq!(entry["space"], json!(want_sp));
            assert!(entry["pane"].as_str().is_some(), "{addr} must have a mounted pane");
        }

        // 2. Parking `t6c` via `TerminalChange::Park` must not bounce back on `reconcile`, even if
        //    a stale core listing still carried `keep: true` and empty `herdr.parked`.
        if let Some(obj) = this.live.get_mut("t6c").and_then(serde_json::Value::as_object_mut) {
            obj.insert("keep".into(), json!(true));
            obj.insert("labels".into(), json!({}));
        }
        this.apply_terminal_change("t6c".into(), crate::window::TerminalChange::Park, Ok(()), window, cx);
        assert!(this.model.pane_of("t6c").is_none());
        let _ = this.reconcile(window, cx);
        assert!(
            !this.pending_terminals.contains_key("t6c"),
            "parked CLI agent must not immediately auto-remount on reconcile"
        );
    });
}
