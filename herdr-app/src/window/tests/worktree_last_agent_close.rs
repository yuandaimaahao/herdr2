use super::*;

#[test]
fn last_agent_removal_in_linked_worktree_opens_close_dialog() {
    in_own_process("worktree_last_agent_close::last_agent_removal_in_linked_worktree_opens_close_dialog_impl");
}

#[gpui::test]
fn last_agent_removal_in_linked_worktree_opens_close_dialog_impl(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("last_agent_removal_in_linked_worktree_opens_close_dialog_impl") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.documents.entry("remote-box".into()).or_default().available = true;
        this.model.spaces.clear();

        let shell = |addr: &str, cwd: &str| {
            json!({ "address": addr, "state": "live", "pid": 100, "argv": ["/bin/zsh"], "cwd": cwd, "labels": {} })
        };
        let acp_agent = |addr: &str, sp: &str, tb: &str, cwd: &str| {
            json!({
                "address": addr, "acp": true, "agent": "codex", "state": "live", "keep": true,
                "cwd": cwd,
                "labels": { "herdr.space": sp, "herdr.owner_space": sp, "herdr.tab": tb }
            })
        };
        let assert_close_overlay = |this: &crate::window::AppWindow, wt_space: &str, wt_folder: &str, branch: &str, main_folder: &str, machine: Option<&str>| {
            assert_eq!(this.overlays.len(), 1, "expected exactly 1 worktree close overlay for {wt_space}");
            let inst = &this.copies.get(&this.overlays[0].slot).unwrap().inst;
            assert_eq!(inst.name, "worktree");
            assert_eq!(inst.props["action"], json!("close"));
            assert_eq!(inst.props["space"], json!(wt_space));
            assert_eq!(inst.props["worktreeSpaceId"], json!(wt_space));
            assert_eq!(inst.props["worktreeFolder"], json!(wt_folder));
            assert_eq!(inst.props["worktreeBranch"], json!(branch));
            assert_eq!(inst.props["mainFolder"], json!(main_folder));
            assert_eq!(inst.props["machine"], machine.map(|m| json!(m)).unwrap_or(serde_json::Value::Null));
            assert_eq!(inst.props["deleteWorktree"], json!(true));
            assert_eq!(inst.props["deleteBranch"], json!(true));
            assert_eq!(inst.props["isSessionWorktree"], json!(false));
        };

        // ---- 1. Primary source: shared("space.worktrees") marks a remote SSH linked worktree.
        // Removing the last agent via agent.trash, terminal.kill, and unconfirmed agent.purge
        // opens the worktree close dialog without trashing the agent or closing the space.
        this.model.add_space("remote-box/sp-main", "Repo", "/srv/repo", crate::window::Tab::new("remote-box/tb-m", "", "p-m", "remote-box/sh-m"));
        this.model.spaces.last_mut().unwrap().machine = Some("remote-box".into());
        this.model.add_space_unshown("remote-box/sp-wt", "feat-ssh", "/srv/wt/feat-ssh", crate::window::Tab::new("remote-box/tb-wt-sh", "", "p-wt-sh", "remote-box/sh-wt"));
        this.model.spaces.last_mut().unwrap().machine = Some("remote-box".into());
        this.model.add_tab_unselected(
            "remote-box/sp-wt",
            crate::window::Tab::with_pane("remote-box/tb-a1", "A1", crate::window::AppWindow::acp_pane_node("p-a1", "remote-box/a1")),
        );
        this.live.insert("remote-box/sh-wt".into(), shell("remote-box/sh-wt", "/srv/wt/feat-ssh"));
        this.live.insert("remote-box/a1".into(), acp_agent("remote-box/a1", "remote-box/sp-wt", "remote-box/tb-a1", "/srv/wt/feat-ssh"));
        crate::mods::set_shared(
            "space.worktrees".into(),
            json!({
                "remote-box/sp-wt": {
                    "linked": true,
                    "parentSpaceId": "remote-box/sp-main",
                    "mainName": "Repo",
                    "mainFolder": "/srv/repo",
                    "worktreeFolder": "/srv/wt/feat-ssh",
                    "branch": "feat/ssh",
                    "machine": "remote-box"
                }
            }),
        );

        let out = this.run_as("agent.trash", json!({ "terminal": "remote-box/a1" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_close_overlay(this, "remote-box/sp-wt", "/srv/wt/feat-ssh", "feat/ssh", "/srv/repo", Some("remote-box"));
        assert_eq!(this.copies.get(&this.overlays[0].slot).unwrap().inst.props["mainSpaceId"], json!("remote-box/sp-main"));
        assert!(this.model.space("remote-box/sp-wt").is_some(), "worktree space must stay open");
        assert!(this.model.any_pane_of("remote-box/a1").is_some(), "agent pane must stay mounted");
        assert!(!this.closing_terminals.contains_key("remote-box/a1"), "agent must not be closing");
        assert!(!crate::window::is_trashed_record(&this.live["remote-box/a1"]), "agent must not be trashed");
        this.overlays.clear();

        let out = this.run_as("terminal.kill", json!({ "terminal": "remote-box/a1" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_close_overlay(this, "remote-box/sp-wt", "/srv/wt/feat-ssh", "feat/ssh", "/srv/repo", Some("remote-box"));
        assert!(this.model.space("remote-box/sp-wt").is_some());
        assert!(!crate::window::is_trashed_record(&this.live["remote-box/a1"]));
        this.overlays.clear();

        let out = this.run_as("agent.purge", json!({ "terminal": "remote-box/a1" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_eq!(out.get("prompted"), Some(&json!("remote-box/a1")));
        assert_close_overlay(this, "remote-box/sp-wt", "/srv/wt/feat-ssh", "feat/ssh", "/srv/repo", Some("remote-box"));
        assert!(this.model.space("remote-box/sp-wt").is_some());
        assert!(!this.closing_terminals.contains_key("remote-box/a1"));
        this.overlays.clear();

        // ---- 2. Non-last agent in a linked worktree trashes immediately without prompting.
        this.model.add_tab_unselected(
            "remote-box/sp-wt",
            crate::window::Tab::with_pane("remote-box/tb-a2", "A2", crate::window::AppWindow::acp_pane_node("p-a2", "remote-box/a2")),
        );
        this.live.insert("remote-box/a2".into(), acp_agent("remote-box/a2", "remote-box/sp-wt", "remote-box/tb-a2", "/srv/wt/feat-ssh"));
        let out = this.run_as("agent.trash", json!({ "terminal": "remote-box/a2" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.overlays.is_empty(), "non-last agent trash must not prompt worktree close");
        assert!(crate::window::is_trashed_record(&this.live["remote-box/a2"]));
        assert!(this.model.space("remote-box/sp-wt").is_some());

        // ---- 3. confirmed: true bypasses the dialog so WorktreeCloseController never loops.
        let out = this.run_as("agent.trash", json!({ "terminal": "remote-box/a1", "confirmed": true }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.overlays.is_empty(), "confirmed agent.trash must bypass the dialog");
        assert!(this.model.space("remote-box/sp-wt").is_none(), "confirmed last-agent trash closes the space");
        assert!(this.closing_terminals.contains_key("remote-box/sh-wt"));
        this.closing_terminals.clear();

        // ---- 4. Ended workspace agent tab.close & pane.close in a linked worktree prompt the dialog.
        this.model.add_space_unshown("remote-box/sp-wt-end", "feat-end", "/srv/wt/feat-end", crate::window::Tab::with_pane("remote-box/tb-end", "Ended", crate::window::AppWindow::acp_pane_node("p-end", "remote-box/a10")));
        this.model.spaces.last_mut().unwrap().machine = Some("remote-box".into());
        this.ended_acp.insert("remote-box/a10".into(), json!({ "address": "remote-box/a10", "acp": true, "agent": "codex", "state": "finished", "status": "ended" }));
        crate::mods::set_shared(
            "space.worktrees".into(),
            json!({
                "remote-box/sp-wt-end": {
                    "linked": true,
                    "parentSpaceId": "remote-box/sp-main",
                    "mainName": "Repo",
                    "mainFolder": "/srv/repo",
                    "worktreeFolder": "/srv/wt/feat-end",
                    "branch": "feat/end",
                    "machine": "remote-box"
                }
            }),
        );
        let out = this.run_as("tab.close", json!({ "id": "remote-box/tb-end" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_close_overlay(this, "remote-box/sp-wt-end", "/srv/wt/feat-end", "feat/end", "/srv/repo", Some("remote-box"));
        assert!(this.model.space("remote-box/sp-wt-end").is_some(), "ended tab close must not close linked worktree");
        assert!(this.ended_acp.contains_key("remote-box/a10"));
        this.overlays.clear();

        // Split pane holding the last ended workspace agent also prompts before removing the pane.
        let mut tb_split = crate::window::Tab::new("remote-box/tb-split", "", "p-sp-sh", "remote-box/sh-sp");
        tb_split.root.split("p-sp-sh", crate::window::Axis::Row, crate::window::AppWindow::acp_pane_node("p-sp-end", "remote-box/a11"), "row".into());
        this.model.add_space_unshown("remote-box/sp-wt-split", "feat-split", "/srv/wt/feat-split", tb_split);
        this.model.spaces.last_mut().unwrap().machine = Some("remote-box".into());
        this.live.insert("remote-box/sh-sp".into(), shell("remote-box/sh-sp", "/srv/wt/feat-split"));
        this.ended_acp.insert("remote-box/a11".into(), json!({ "address": "remote-box/a11", "acp": true, "agent": "codex", "state": "finished", "status": "ended" }));
        crate::mods::set_shared(
            "space.worktrees".into(),
            json!({
                "remote-box/sp-wt-split": {
                    "linked": true,
                    "parentSpaceId": "remote-box/sp-main",
                    "mainName": "Repo",
                    "mainFolder": "/srv/repo",
                    "worktreeFolder": "/srv/wt/feat-split",
                    "branch": "feat/split",
                    "machine": "remote-box"
                }
            }),
        );
        let out = this.run_as("pane.close", json!({ "pane": "p-sp-end" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_close_overlay(this, "remote-box/sp-wt-split", "/srv/wt/feat-split", "feat/split", "/srv/repo", Some("remote-box"));
        assert!(this.model.any_pane_of("remote-box/a11").is_some(), "split pane must remain until confirmed");
        this.overlays.clear();

        // Confirmed tab.close bypasses the dialog.
        let out = this.run_as("tab.close", json!({ "id": "remote-box/tb-end", "confirmed": true }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.overlays.is_empty());
        assert!(this.model.space("remote-box/sp-wt-end").is_none());

        // ---- 5. Fallback A: fork worktree lineage when space.worktrees is empty.
        crate::mods::set_shared("space.worktrees".into(), json!({}));
        this.model.add_space_unshown("sp-local-main", "local-repo", "/tmp/local-repo", crate::window::Tab::new("tb-lm", "", "p-lm", "sh-lm"));
        this.model.add_space_unshown("sp-fork", "", "/tmp/wt-fork-ui", crate::window::Tab::with_pane("tb-fk", "Fork", crate::window::AppWindow::acp_pane_node("p-fk", "a20")));
        this.live.insert(
            "a20".into(),
            json!({
                "address": "a20", "acp": true, "agent": "codex", "state": "live", "keep": true,
                "cwd": "/tmp/wt-fork-ui",
                "labels": { "herdr.space": "sp-fork", "herdr.owner_space": "sp-fork", "herdr.tab": "tb-fk" },
                "lineage": {
                    "worktree_path": "/tmp/wt-fork-ui",
                    "worktree_origin": "/tmp/local-repo",
                    "worktree_branch": "herdr/fork-ui",
                    "worktree_merged": false
                }
            }),
        );
        let out = this.run_as("agent.trash", json!({ "terminal": "a20" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_close_overlay(this, "sp-fork", "/tmp/wt-fork-ui", "herdr/fork-ui", "/tmp/local-repo", None);
        assert_eq!(this.copies.get(&this.overlays[0].slot).unwrap().inst.props["mainSpaceId"], json!("sp-local-main"));
        this.overlays.clear();

        // Active unconfirmed agent.purge on a fork worktree's last agent uses the full worktree close dialog (not confirm-only purge).
        let out = this.run_as("agent.purge", json!({ "terminal": "a20" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_close_overlay(this, "sp-fork", "/tmp/wt-fork-ui", "herdr/fork-ui", "/tmp/local-repo", None);
        this.overlays.clear();

        // ---- 6. Fallback B: local filesystem .git regular file when space.worktrees is empty and no lineage.
        let tmp_root = crate::test_tmp().join(format!("herdr2-wt-last-agent-{}", std::process::id()));
        let main_dir = tmp_root.join("repo");
        let wt_dir = tmp_root.join("wt-local");
        let wt_gitdir = main_dir.join(".git/worktrees/wt-local");
        let _ = std::fs::remove_dir_all(&tmp_root);
        std::fs::create_dir_all(&wt_gitdir).unwrap();
        std::fs::create_dir_all(&wt_dir).unwrap();
        std::fs::write(wt_dir.join(".git"), format!("gitdir: {}\n", wt_gitdir.display())).unwrap();
        std::fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
        std::fs::write(wt_gitdir.join("HEAD"), "ref: refs/heads/feat/local-fs\n").unwrap();

        let main_str = main_dir.to_string_lossy().replace('\\', "/");
        let wt_str = wt_dir.to_string_lossy().replace('\\', "/");
        this.model.add_space_unshown("sp-fs-main", "FsRepo", &main_str, crate::window::Tab::new("tb-fm", "", "p-fm", "sh-fm"));
        this.model.add_space_unshown("sp-fs-wt", "wt-local", &wt_str, crate::window::Tab::with_pane("tb-fw", "Afw", crate::window::AppWindow::acp_pane_node("p-fw", "a21")));
        this.live.insert("a21".into(), acp_agent("a21", "sp-fs-wt", "tb-fw", &wt_str));

        let out = this.run_as("agent.trash", json!({ "terminal": "a21" }), true, window, cx);
        let _ = std::fs::remove_dir_all(&tmp_root);
        assert!(out.get("error").is_none(), "{out}");
        assert_close_overlay(this, "sp-fs-wt", &wt_str, "feat/local-fs", &main_str, None);
        assert_eq!(this.copies.get(&this.overlays[0].slot).unwrap().inst.props["mainSpaceId"], json!("sp-fs-main"));
        assert!(this.model.space("sp-fs-wt").is_some());
        this.overlays.clear();

        // ---- 7. Plain / main workspace (non-linked-worktree) still auto-closes directly without dialog.
        this.model.add_space_unshown("sp-plain", "Plain", "/tmp/plain", crate::window::Tab::with_pane("tb-pl", "Apl", crate::window::AppWindow::acp_pane_node("p-pl", "a22")));
        this.live.insert("a22".into(), acp_agent("a22", "sp-plain", "tb-pl", "/tmp/plain"));
        let out = this.run_as("agent.trash", json!({ "terminal": "a22" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.overlays.is_empty(), "plain workspace must close directly without worktree dialog");
        assert!(this.model.space("sp-plain").is_none());

        // ---- 8. Daemon-managed Pair/Drove temp worktrees are excluded from linked worktree dialog.
        let managed_path = "/state/herdr2/default/pair/worktrees/herdr2-wt-managed";
        this.model.add_space_unshown("sp-managed", "Managed", managed_path, crate::window::Tab::with_pane("tb-mg", "Amg", crate::window::AppWindow::acp_pane_node("p-mg", "a23")));
        this.live.insert(
            "a23".into(),
            json!({
                "address": "a23", "acp": true, "agent": "codex", "state": "live", "keep": true,
                "cwd": managed_path,
                "labels": { "herdr.space": "sp-managed", "herdr.owner_space": "sp-managed", "herdr.tab": "tb-mg" },
                "lineage": {
                    "worktree_path": managed_path,
                    "worktree_origin": "/tmp/local-repo",
                    "worktree_branch": "pair/managed",
                    "worktree_merged": false
                }
            }),
        );
        crate::mods::set_shared(
            "space.worktrees".into(),
            json!({
                "sp-managed": {
                    "linked": true,
                    "parentSpaceId": "sp-local-main",
                    "mainName": "local-repo",
                    "mainFolder": "/tmp/local-repo",
                    "worktreeFolder": managed_path,
                    "branch": "pair/managed"
                }
            }),
        );
        let out = this.run_as("agent.trash", json!({ "terminal": "a23" }), true, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.overlays.is_empty(), "managed Pair/Drove temp worktree must not open formal linked worktree close dialog");
        assert!(this.model.space("sp-managed").is_none());
    });
}
