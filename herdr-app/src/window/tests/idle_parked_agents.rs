use super::*;

#[test]
fn idle_parked_cli_agents_stay_in_sidebar_without_selecting_workspace() {
    in_own_process("idle_parked_agents::idle_parked_cli_agents_stay_in_sidebar_without_selecting_workspace_impl");
}

#[gpui::test]
fn idle_parked_cli_agents_stay_in_sidebar_without_selecting_workspace_impl(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("idle_parked_cli_agents_stay_in_sidebar_without_selecting_workspace_impl") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();

        // Active workspace `sp-active`, plus two inactive background workspaces `sp-b` and `sp-c`.
        this.model.add_space(
            "sp-active",
            "Active",
            "/home/u/Work/Active",
            crate::window::Tab::new("tb-act", "", "p-act", "t1"),
        );
        this.model.add_space_unshown(
            "sp-b",
            "Backend",
            "/home/u/Work/Backend",
            crate::window::Tab::new("tb-b1", "", "p-b1", "t2"),
        );
        this.model.add_tab_unselected("sp-b", crate::window::Tab::new("tb-b2", "", "p-b2", "t3"));
        this.model.add_space_unshown(
            "sp-c",
            "LegacyRemote",
            "/home/u/Work/Legacy",
            crate::window::Tab::new("tb-c1", "", "p-c1", "t4"),
        );
        assert_eq!(this.model.active.as_deref(), Some("sp-active"));

        // 1. Initial live state:
        // - `t1`: plain shell in active workspace (never an agent)
        // - `t2`: shell-launched Claude CLI in inactive `sp-b` tab 1, completed unseen turn 2 (`done`)
        // - `t3`: shell-launched non-7501 ZCode CLI in inactive `sp-b` tab 2
        // - `t4`: shell-launched Codex CLI in inactive `sp-c`
        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t1",
                    "state": "live",
                    "pid": 100,
                    "argv": ["/bin/zsh"],
                    "foreground": { "pid": 100, "name": "zsh", "argv": ["/bin/zsh"], "cwd": "/home/u/Work/Active" },
                    "cwd": "/home/u/Work/Active",
                    "labels": { "herdr.space": "sp-active", "herdr.owner_space": "sp-active", "herdr.tab": "tb-act" }
                },
                {
                    "address": "t2",
                    "state": "live",
                    "pid": 200,
                    "argv": ["/bin/zsh"],
                    "foreground": { "pid": 205, "name": "claude", "argv": ["claude"], "cwd": "/home/u/Work/Backend" },
                    "cwd": "/home/u/Work/Backend",
                    "status": { "state": "idle", "app": "claude-code" },
                    "reported": true,
                    "turn": 2,
                    "work_ms": 15000,
                    "total_work_ms": 42000,
                    "semantic_title": "Fix auth token refresh",
                    "title": "Claude Code",
                    "labels": {
                        "herdr.space": "sp-b",
                        "herdr.owner_space": "sp-b",
                        "herdr.tab": "tb-b1",
                        "herdr.seen": "1"
                    }
                },
                {
                    "address": "t3",
                    "state": "live",
                    "pid": 300,
                    "argv": ["/bin/zsh"],
                    "foreground": { "pid": 305, "name": "zcode", "argv": ["zcode"], "cwd": "/home/u/Work/Backend" },
                    "cwd": "/home/u/Work/Backend",
                    "semantic_title": "Refactor API schema",
                    "title": "zcode-cli",
                    "labels": {
                        "herdr.space": "sp-b",
                        "herdr.owner_space": "sp-b",
                        "herdr.tab": "tb-b2"
                    }
                },
                {
                    "address": "t4",
                    "state": "live",
                    "pid": 400,
                    "argv": ["/bin/zsh"],
                    "foreground": { "pid": 405, "name": "codex", "argv": ["codex"], "cwd": "/home/u/Work/Legacy" },
                    "cwd": "/home/u/Work/Legacy",
                    "status": { "state": "idle", "app": "codex" },
                    "reported": true,
                    "turn": 1,
                    "work_ms": 8000,
                    "total_work_ms": 8000,
                    "semantic_title": "Audit SQL queries",
                    "labels": {
                        "herdr.space": "sp-c",
                        "herdr.owner_space": "sp-c",
                        "herdr.tab": "tb-c1",
                        "herdr.seen": "1"
                    }
                }
            ],
            "agents": []
        }), window, cx);

        let before = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert_eq!(before.len(), 3, "t2, t3, t4 must appear in agents(): {before:?}");
        assert_eq!(before.iter().find(|v| v["address"] == json!("t2")).unwrap()["status"], json!("done"));

        // 2. Long idle period passes: Core parks `t2`, `t3` (with wrapped argv & preserved status),
        //    and `t4` simulates a legacy/remote parked payload (`status: null`, bare shell `argv: ["/bin/zsh"]`).
        //    Without clicking `sp-b` or `sp-c` (`active` remains `sp-active`), all three must stay rendered!
        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t1",
                    "state": "live",
                    "pid": 100,
                    "argv": ["/bin/zsh"],
                    "foreground": { "pid": 100, "name": "zsh", "argv": ["/bin/zsh"], "cwd": "/home/u/Work/Active" },
                    "cwd": "/home/u/Work/Active",
                    "labels": { "herdr.space": "sp-active", "herdr.owner_space": "sp-active", "herdr.tab": "tb-act" }
                },
                {
                    "address": "t2",
                    "state": "live",
                    "pid": null,
                    "reason": "parked",
                    "argv": ["/bin/zsh", "-ic", "\"$@\"; exec \"$0\" -i", "/bin/zsh", "claude"],
                    "cwd": "/home/u/Work/Backend",
                    "status": { "state": "idle", "app": "claude-code" },
                    "reported": true,
                    "turn": 2,
                    "work_ms": 15000,
                    "total_work_ms": 42000,
                    "semantic_title": "Fix auth token refresh",
                    "title": "Claude Code",
                    "labels": {
                        "herdr.space": "sp-b",
                        "herdr.owner_space": "sp-b",
                        "herdr.tab": "tb-b1",
                        "herdr.seen": "1"
                    }
                },
                {
                    "address": "t3",
                    "state": "live",
                    "pid": null,
                    "reason": "parked",
                    "argv": ["/bin/zsh", "-ic", "\"$@\"; exec \"$0\" -i", "/bin/zsh", "zcode"],
                    "cwd": "/home/u/Work/Backend",
                    "semantic_title": "Refactor API schema",
                    "title": "zcode-cli",
                    "labels": {
                        "herdr.space": "sp-b",
                        "herdr.owner_space": "sp-b",
                        "herdr.tab": "tb-b2"
                    }
                },
                {
                    "address": "t4",
                    "state": "live",
                    "pid": null,
                    "reason": "parked",
                    "argv": ["/bin/zsh"],
                    "cwd": "/home/u/Work/Legacy",
                    "status": null,
                    "reported": true,
                    "turn": 1,
                    "labels": {
                        "herdr.space": "sp-c",
                        "herdr.owner_space": "sp-c",
                        "herdr.tab": "tb-c1",
                        "herdr.seen": "1"
                    }
                }
            ],
            "agents": []
        }), window, cx);

        assert_eq!(this.model.active.as_deref(), Some("sp-active"));
        let parked = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert_eq!(
            parked.len(),
            3,
            "all idle-parked CLI agents must remain in agents() without clicking their workspaces: {parked:?}"
        );
        let p_t2 = parked.iter().find(|v| v["address"] == json!("t2")).expect("t2 stays in sidebar");
        assert_eq!(p_t2["program"]["key"], json!("claude"));
        assert_eq!(p_t2["program"]["agent"], json!(true));
        assert_eq!(p_t2["status"], json!("done"), "unseen completed turn stays 'done' while parked");
        assert_eq!(p_t2["work_ms"], json!(15000));
        assert_eq!(p_t2["total_work_ms"], json!(42000));
        assert_eq!(p_t2["semantic_title"], json!("Fix auth token refresh"));
        assert_eq!(p_t2["space"], json!("sp-b"));

        let p_t3 = parked.iter().find(|v| v["address"] == json!("t3")).expect("t3 stays in sidebar");
        assert_eq!(p_t3["program"]["key"], json!("zcode"));
        assert_eq!(p_t3["program"]["agent"], json!(true));
        assert_eq!(p_t3["status"], json!("idle"));
        assert_eq!(p_t3["semantic_title"], json!("Refactor API schema"));

        let p_t4 = parked.iter().find(|v| v["address"] == json!("t4")).expect("legacy parked t4 stays in sidebar");
        assert_eq!(p_t4["program"]["key"], json!("codex"));
        assert_eq!(p_t4["program"]["agent"], json!(true));
        assert_eq!(p_t4["status"], json!("idle"));
        assert_eq!(p_t4["work_ms"], json!(8000));
        assert_eq!(p_t4["semantic_title"], json!("Audit SQL queries"));

        // 3. When `t2` wakes up with a brand-new wrapper shell PID (`500`, `fg_pid == 500` while sourcing rc files),
        //    PID-scoped `shell_child_seen` must NOT mistake the new wrapper shell for an exited child.
        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t2",
                    "state": "live",
                    "pid": 500,
                    "argv": ["/bin/zsh", "-ic", "\"$@\"; exec \"$0\" -i", "/bin/zsh", "claude", "--resume", "sid-1"],
                    "foreground": { "pid": 500, "name": "zsh", "argv": ["/bin/zsh", "-ic", "\"$@\"; exec \"$0\" -i"], "cwd": "/home/u/Work/Backend" },
                    "cwd": "/home/u/Work/Backend",
                    "turn": 2,
                    "work_ms": 15000,
                    "total_work_ms": 42000,
                    "semantic_title": "Fix auth token refresh",
                    "labels": {
                        "herdr.space": "sp-b",
                        "herdr.owner_space": "sp-b",
                        "herdr.tab": "tb-b1",
                        "herdr.seen": "1"
                    }
                }
            ],
            "agents": []
        }), window, cx);
        let waking = crate::mods::agents().as_array().cloned().unwrap_or_default();
        let w_t2 = waking.iter().find(|v| v["address"] == json!("t2")).expect("t2 stays in sidebar during wakeup");
        assert_eq!(w_t2["program"]["key"], json!("claude"));
        assert_eq!(w_t2["semantic_title"], json!("Fix auth token refresh"));

        // 4. Once child PID `505` runs and then genuinely exits back to shell PID `500`, `t2` leaves `agents()`.
        this.terminals_listed(json!({
            "terminals": [{
                "address": "t2",
                "state": "live",
                "pid": 500,
                "argv": ["/bin/zsh", "-ic", "\"$@\"; exec \"$0\" -i", "/bin/zsh", "claude", "--resume", "sid-1"],
                "foreground": { "pid": 505, "name": "claude", "argv": ["claude"], "cwd": "/home/u/Work/Backend" },
                "cwd": "/home/u/Work/Backend",
                "status": { "state": "idle", "app": "claude-code" },
                "reported": true,
                "labels": { "herdr.space": "sp-b", "herdr.owner_space": "sp-b", "herdr.tab": "tb-b1" }
            }],
            "agents": []
        }), window, cx);
        this.terminals_listed(json!({
            "terminals": [{
                "address": "t2",
                "state": "live",
                "pid": 500,
                "argv": ["/bin/zsh", "-i"],
                "foreground": { "pid": 500, "name": "zsh", "argv": ["/bin/zsh", "-i"], "cwd": "/home/u/Work/Backend" },
                "cwd": "/home/u/Work/Backend",
                "status": null,
                "reported": false,
                "labels": { "herdr.space": "sp-b", "herdr.owner_space": "sp-b", "herdr.tab": "tb-b1" }
            }],
            "agents": []
        }), window, cx);
        let after_exit = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert!(
            !after_exit.iter().any(|v| v["address"] == json!("t2")),
            "genuinely exited CLI returning to interactive shell must leave agents(): {after_exit:?}"
        );
    });
}

#[test]
fn inactive_workspace_names_stay_accurate_on_initial_render_and_across_idle_parking() {
    in_own_process("idle_parked_agents::inactive_workspace_names_stay_accurate_on_initial_render_and_across_idle_parking_impl");
}

#[gpui::test]
fn inactive_workspace_names_stay_accurate_on_initial_render_and_across_idle_parking_impl(cx: &mut gpui::TestAppContext) {
    use serde_json::{Value, json};
    if !running_alone("inactive_workspace_names_stay_accurate_on_initial_render_and_across_idle_parking_impl") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();

        // Phase 1: Startup race A — `Document` loads BEFORE `terminals_listed` (`self.live` is still empty).
        // `sp-late` has a stale creation folder `/home/u/Work/StaleOrigin` and a mounted ACP pane `a-late`.
        // `sync` must NOT prematurely lock `sp-late` to `StaleOrigin` while `self.live` is empty.
        let doc_phase1: crate::mirror::Document = serde_json::from_value(json!({
            "spaces": [
                {
                    "id": "sp-active",
                    "name": "",
                    "folder": "/home/u/Work/Active",
                    "tabs": [{
                        "id": "tb-act",
                        "name": "",
                        "root": {
                            "id": "r-act",
                            "type": "row",
                            "children": [{ "id": "p-act", "type": "block", "content": { "terminal": "t1" } }]
                        }
                    }]
                },
                {
                    "id": "sp-late",
                    "name": "",
                    "folder": "/home/u/Work/StaleOrigin",
                    "tabs": [{
                        "id": "tb-late",
                        "name": "",
                        "root": {
                            "id": "r-late",
                            "type": "row",
                            "children": [{
                                "id": "p-late",
                                "type": "block",
                                "content": { "mod": "peek", "props": { "acp": true, "tab": true, "terminal": "a-late" } }
                            }]
                        }
                    }]
                }
            ]
        })).unwrap();
        doc_phase1.replace(&mut this.model, None);
        this.model.active = Some("sp-active".into());
        this.sync_without_marking_seen(window, cx);
        assert!(
            !this.model.locked_space_folders.contains_key("sp-late"),
            "empty live list must not prematurely lock sp-late to StaleOrigin"
        );

        // Now `terminals_listed` arrives with `a-late` running in `/home/u/Work/RealService`,
        // plus terminals for Phase 2 (`t-sh`, `t-cli`, `a-web`) BEFORE Phase 2's document update arrives!
        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t1",
                    "state": "live",
                    "pid": 100,
                    "argv": ["/bin/zsh"],
                    "foreground": { "pid": 100, "name": "zsh", "argv": ["/bin/zsh"], "cwd": "/home/u/Work/Active" },
                    "cwd": "/home/u/Work/Active",
                    "labels": { "herdr.space": "sp-active", "herdr.tab": "tb-act" }
                },
                {
                    "address": "t-sh",
                    "state": "live",
                    "pid": 200,
                    "argv": ["/bin/zsh"],
                    "foreground": { "pid": 200, "name": "zsh", "argv": ["/bin/zsh"], "cwd": "/home/u/Work/DocsPortal" },
                    "cwd": "/home/u/Work/Active",
                    "labels": { "herdr.space": "sp-shell", "herdr.tab": "tb-sh" }
                },
                {
                    "address": "t-cli",
                    "state": "live",
                    "pid": 300,
                    "argv": ["/bin/zsh"],
                    "foreground": { "pid": 305, "name": "claude", "argv": ["claude"], "cwd": "/home/u/Work/KernelMod" },
                    "cwd": "/home/u/Work/Active",
                    "status": { "state": "idle", "app": "claude-code" },
                    "reported": true,
                    "labels": { "herdr.space": "sp-cli", "herdr.owner_space": "sp-cli", "herdr.tab": "tb-cli" }
                }
            ],
            "agents": [
                {
                    "address": "a-late",
                    "state": "live",
                    "agent": "codex",
                    "status": { "state": "idle", "app": "codex" },
                    "cwd": "/home/u/Work/RealService",
                    "labels": { "herdr.space": "sp-late", "herdr.owner_space": "sp-late", "herdr.tab": "tb-late" }
                },
                {
                    "address": "a-web",
                    "state": "live",
                    "agent": "claude",
                    "status": { "state": "idle", "app": "claude-code" },
                    "cwd": "/home/u/Work/WebFrontend",
                    "labels": { "herdr.space": "sp-acp", "herdr.owner_space": "sp-acp", "herdr.tab": "tb-acp" }
                }
            ]
        }), window, cx);

        let sp_after_p1 = crate::mods::spaces().as_array().cloned().unwrap_or_default();
        assert_eq!(
            sp_after_p1.iter().find(|s| s["id"] == json!("sp-late")).unwrap()["name"],
            json!("RealService"),
            "sp-late must immediately heal from StaleOrigin to RealService without clicking it"
        );

        // Phase 2: Startup race B — `Document` replaces spaces AFTER `terminals_listed` already populated `self.cwds`.
        // Even before async `folder_info` runs, `publish()` must call `note_pane_folders()` first so
        // `sp-shell`, `sp-acp`, and `sp-cli` publish their real names immediately without clicking them!
        let doc_phase2: crate::mirror::Document = serde_json::from_value(json!({
            "spaces": [
                {
                    "id": "sp-active",
                    "name": "",
                    "folder": "/home/u/Work/Active",
                    "tabs": [{
                        "id": "tb-act",
                        "name": "",
                        "root": {
                            "id": "r-act",
                            "type": "row",
                            "children": [{ "id": "p-act", "type": "block", "content": { "terminal": "t1" } }]
                        }
                    }]
                },
                {
                    "id": "sp-shell",
                    "name": "",
                    "folder": "/home/u/Work/Active",
                    "tabs": [{
                        "id": "tb-sh",
                        "name": "",
                        "root": {
                            "id": "r-sh",
                            "type": "row",
                            "children": [{ "id": "p-sh", "type": "block", "content": { "terminal": "t-sh" } }]
                        }
                    }]
                },
                {
                    "id": "sp-acp",
                    "name": "",
                    "folder": "/home/u",
                    "tabs": [{
                        "id": "tb-acp",
                        "name": "",
                        "root": {
                            "id": "r-acp",
                            "type": "row",
                            "children": [{
                                "id": "p-acp",
                                "type": "block",
                                "content": { "mod": "peek", "props": { "acp": true, "tab": true, "terminal": "a-web" } }
                            }]
                        }
                    }]
                },
                {
                    "id": "sp-cli",
                    "name": "",
                    "folder": "/home/u/Work/Active",
                    "tabs": [{
                        "id": "tb-cli",
                        "name": "",
                        "root": {
                            "id": "r-cli",
                            "type": "row",
                            "children": [{ "id": "p-cli", "type": "block", "content": { "terminal": "t-cli" } }]
                        }
                    }]
                }
            ]
        })).unwrap();
        this.model.folder_info.clear();
        this.model.pane_folders.clear();
        this.model.locked_space_folders.clear();
        doc_phase2.replace(&mut this.model, None);
        this.model.active = Some("sp-active".into());
        this.sync_without_marking_seen(window, cx);

        let sp_initial = crate::mods::spaces().as_array().cloned().unwrap_or_default();
        let name_of = |list: &[Value], id: &str| -> String {
            list.iter()
                .find(|s| s["id"] == json!(id))
                .and_then(|s| s["name"].as_str())
                .unwrap_or("")
                .to_owned()
        };
        assert_eq!(name_of(&sp_initial, "sp-shell"), "DocsPortal", "plain-shell space must not show stale Active before clicking");
        assert_eq!(name_of(&sp_initial, "sp-acp"), "WebFrontend", "ACP space must not show stale ~ before clicking");
        assert_eq!(name_of(&sp_initial, "sp-cli"), "KernelMod", "CLI space must not show stale Active before clicking");

        // Phase 3: Long idle parking (including legacy/remote Core sending stale spawn `cwd` and transient empty `foreground.cwd: ""`).
        // Active space remains `sp-active` (no manual click on `sp-shell` or `sp-cli`).
        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t1",
                    "state": "live",
                    "pid": 100,
                    "argv": ["/bin/zsh"],
                    "foreground": { "pid": 100, "name": "zsh", "argv": ["/bin/zsh"], "cwd": "" },
                    "cwd": "/home/u/Work/Active",
                    "labels": { "herdr.space": "sp-active", "herdr.tab": "tb-act" }
                },
                {
                    "address": "t-sh",
                    "state": "live",
                    "pid": null,
                    "reason": "holder_lost",
                    "argv": ["/bin/zsh"],
                    "cwd": "/home/u/Work/Active",
                    "labels": { "herdr.space": "sp-shell", "herdr.tab": "tb-sh" }
                },
                {
                    "address": "t-cli",
                    "state": "live",
                    "pid": null,
                    "reason": "parked",
                    "argv": ["/bin/zsh"],
                    "cwd": "/home/u/Work/Active",
                    "status": null,
                    "reported": true,
                    "labels": { "herdr.space": "sp-cli", "herdr.owner_space": "sp-cli", "herdr.tab": "tb-cli" }
                }
            ],
            "agents": [
                {
                    "address": "a-web",
                    "state": "live",
                    "agent": "claude",
                    "reason": "parked",
                    "status": { "state": "idle", "app": "claude-code" },
                    "cwd": "/home/u/Work/WebFrontend",
                    "labels": { "herdr.space": "sp-acp", "herdr.owner_space": "sp-acp", "herdr.tab": "tb-acp" }
                }
            ]
        }), window, cx);

        assert_eq!(this.model.active.as_deref(), Some("sp-active"));
        let sp_parked = crate::mods::spaces().as_array().cloned().unwrap_or_default();
        assert_eq!(name_of(&sp_parked, "sp-active"), "Active", "empty foreground.cwd must fall back to terminal cwd instead of ~");
        assert_eq!(name_of(&sp_parked, "sp-shell"), "DocsPortal", "lost/parked shell space keeps DocsPortal without clicking");
        assert_eq!(name_of(&sp_parked, "sp-acp"), "WebFrontend", "parked ACP space keeps WebFrontend without clicking");
        assert_eq!(name_of(&sp_parked, "sp-cli"), "KernelMod", "parked CLI space keeps KernelMod without clicking");

        // Phase 4: Switching active workspace to `sp-acp` views mounted parked `a-web`, which must
        // eagerly transition out of `reason == "parked"` into `"starting"` to wake in the background!
        this.window_active = true;
        this.model.active = Some("sp-acp".into());
        this.sync(window, cx);
        assert!(
            this.live["a-web"]["reason"].is_null(),
            "viewing mounted parked ACP agent must eagerly clear parked reason: {}",
            this.live["a-web"]
        );
        assert_eq!(
            this.live["a-web"]["raw_state"],
            json!("starting"),
            "viewing mounted parked ACP agent must optimistically enter starting state"
        );
    });
}

#[test]
fn warm_retention_caps_follow_host_memory_abundance() {
    use crate::window::{AppWindow, term_retention};
    use serde_json::json;
    use std::collections::HashSet;

    assert_eq!(AppWindow::max_warm_bg_tabs_for(true), usize::MAX);
    assert_eq!(AppWindow::max_warm_bg_mod_tabs_for(true), usize::MAX);
    assert_eq!(AppWindow::max_cross_space_agent_terms_for(true), usize::MAX);

    assert_eq!(AppWindow::max_warm_bg_tabs_for(false), 2);
    assert_eq!(AppWindow::max_warm_bg_mod_tabs_for(false), 6);
    assert_eq!(
        AppWindow::max_cross_space_agent_terms_for(false),
        term_retention::MAX_CROSS_SPACE_AGENT_TERMS
    );

    let rec = json!({ "program": { "agent": true }, "status": "idle" });
    let panes: Vec<(String, String)> = (0..20).map(|i| (format!("p{i}"), format!("t{i}"))).collect();
    let cands: Vec<term_retention::CrossSpacePane<'_>> = panes
        .iter()
        .map(|(pane_id, addr)| term_retention::CrossSpacePane {
            pane_id,
            addr,
            is_peek_pane: false,
            rec: Some(&rec),
        })
        .collect();
    let empty = HashSet::new();

    let kept_abundant = term_retention::select_cross_space_agent_panes(
        cands.iter().copied(),
        &empty,
        &empty,
        AppWindow::max_cross_space_agent_terms_for(true),
    );
    assert_eq!(kept_abundant.len(), 20, "abundant memory must retain all cross-space PTY agents");

    let kept_tight = term_retention::select_cross_space_agent_panes(
        cands.iter().copied(),
        &empty,
        &empty,
        AppWindow::max_cross_space_agent_terms_for(false),
    );
    assert_eq!(kept_tight.len(), 16, "constrained memory keeps the bounded cross-space cap");
}

#[test]
fn env_memory_override_bypasses_cache_for_abundant_and_tight() {
    use crate::window::AppWindow;

    let exe = std::env::current_exe().unwrap();
    if std::env::var("HERDR2_TEST_ENV_MEM").as_deref() == Ok("1") {
        assert_eq!(AppWindow::max_warm_bg_tabs(), usize::MAX);
        assert_eq!(AppWindow::max_warm_bg_mod_tabs(), usize::MAX);
        assert_eq!(AppWindow::max_cross_space_agent_terms(), usize::MAX);
        return;
    }
    if std::env::var("HERDR2_TEST_ENV_MEM").as_deref() == Ok("2") {
        assert_eq!(AppWindow::max_warm_bg_tabs(), 2);
        assert_eq!(AppWindow::max_warm_bg_mod_tabs(), 6);
        assert_eq!(AppWindow::max_cross_space_agent_terms(), 16);
        return;
    }
    let test_name = "window::tests::idle_parked_agents::env_memory_override_bypasses_cache_for_abundant_and_tight";
    let abundant = std::process::Command::new(&exe)
        .args(["--exact", test_name, "--test-threads=1"])
        .env("HERDR2_TEST_ENV_MEM", "1")
        .env("HERDR2_AVAILABLE_MEMORY_MB", "81920")
        .env("HERDR2_TOTAL_MEMORY_MB", "96256")
        .output()
        .unwrap();
    assert!(
        abundant.status.success(),
        "{}{}",
        String::from_utf8_lossy(&abundant.stdout),
        String::from_utf8_lossy(&abundant.stderr)
    );

    let tight = std::process::Command::new(&exe)
        .args(["--exact", test_name, "--test-threads=1"])
        .env("HERDR2_TEST_ENV_MEM", "2")
        .env("HERDR2_AVAILABLE_MEMORY_MB", "512")
        .env("HERDR2_TOTAL_MEMORY_MB", "16384")
        .output()
        .unwrap();
    assert!(
        tight.status.success(),
        "{}{}",
        String::from_utf8_lossy(&tight.stdout),
        String::from_utf8_lossy(&tight.stderr)
    );
}
