use super::*;

#[test]
fn finished_drove_workers_and_pair_explorers_leave_no_spaces() {
    in_own_process(
        "drove_and_explorer_spaces::finished_drove_workers_and_pair_explorers_evict_cleanly",
    );
}

#[gpui::test]
fn finished_drove_workers_and_pair_explorers_evict_cleanly(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("finished_drove_workers_and_pair_explorers_evict_cleanly") {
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
        this.model.spaces.clear();
        this.model.add_space(
            "sp-main",
            "main",
            "/tmp/main",
            crate::window::Tab::new("tb-main", "Shell", "p-main", "t-main"),
        );
        // Mounted tabs for a finished Drove worker (`a-drove`, both labels), a finished
        // Drove reviewer carrying only `drove.run` (`a-run`), and a finished pair explorer (`a-exp`).
        for (tab, pane, addr) in [("tb-worker", "p-worker", "a-drove"), ("tb-run", "p-run", "a-run"), ("tb-exp", "p-exp", "a-exp")] {
            this.model.add_tab_unselected(
                "sp-main",
                crate::window::Tab::with_pane(tab, "", crate::window::AppWindow::acp_pane_node(pane, addr)),
            );
        }
        this.live.insert("t-main".into(), json!({
            "address": "t-main",
            "state": "live",
            "keep": true,
            "argv": ["zsh"],
            "cwd": "/tmp/main",
            "labels": { "herdr.space": "sp-main", "herdr.tab": "tb-main" }
        }));
        this.documents.entry(String::new()).or_default().available = true;

        // Finished Drove workers and pair explorers close their tabs at once instead of
        // lingering in `ended_acp`, where dropping out of `terminals()` would make their
        // dedicated spaces reappear in the Spaces sidebar.
        this.checked_closed(
            this.core_generation,
            vec![
                (
                    "p-worker".into(),
                    "a-drove".into(),
                    Ok(json!({
                        "address": "a-drove",
                        "agent": "claude",
                        "state": "finished",
                        "reason": "killed",
                        "labels": { "drove.worker": "w-7", "drove.run": "r-1" }
                    })),
                ),
                (
                    "p-run".into(),
                    "a-run".into(),
                    Ok(json!({
                        "address": "a-run",
                        "agent": "claude",
                        "state": "finished",
                        "reason": "killed",
                        "labels": { "drove.run": "r-1" }
                    })),
                ),
                (
                    "p-exp".into(),
                    "a-exp".into(),
                    Ok(json!({
                        "address": "a-exp",
                        "agent": "claude",
                        "parent": "t-main",
                        "state": "finished",
                        "reason": "killed",
                        "labels": { "pair.role": "explorer", "pair.main": "t-main" }
                    })),
                ),
            ],
            window,
            cx,
        );
        for addr in ["a-drove", "a-run", "a-exp"] {
            assert!(this.model.acp_pane_of(addr).is_none(), "{addr} tab must be closed");
            assert!(!this.ended_acp.contains_key(addr), "{addr} must not enter ended_acp");
        }

        // A stale `ended_acp` entry carrying drove labels is evicted by reconcile in one pass.
        this.model.add_tab_unselected(
            "sp-main",
            crate::window::Tab::with_pane("tb-stale", "", crate::window::AppWindow::acp_pane_node("p-stale", "a-stale")),
        );
        this.ended_acp.insert(
            "a-stale".into(),
            crate::window::AppWindow::normalize_ended_acp(
                "a-stale",
                json!({
                    "address": "a-stale",
                    "agent": "claude",
                    "state": "finished",
                    "reason": "killed",
                    "labels": { "drove.run": "r-2" }
                }),
            ),
        );
        let reconciled = this.reconcile(window, cx);
        assert!(reconciled, "reconcile must close the stale ended Drove worker tab");
        assert!(this.model.acp_pane_of("a-stale").is_none(), "stale ended Drove worker tab must be removed");
        assert!(!this.ended_acp.contains_key("a-stale"));

        // Live Drove workers and pair explorers are never adopted as orphan spaces.
        let drove_rec = json!({
            "address": "t-x",
            "state": "live",
            "labels": { "herdr.space": "sp-main", "herdr.tab": "tb-worker", "drove.worker": "w-9", "drove.run": "r-3" }
        });
        assert!(!crate::window::adoptable(&drove_rec, "sp-main", Some("tb-worker"), None));
        let explorer_rec = json!({
            "address": "t-y",
            "state": "live",
            "labels": { "herdr.space": "sp-main", "herdr.tab": "tb-exp", "pair.role": "explorer", "pair.main": "t-main" }
        });
        assert!(!crate::window::adoptable(&explorer_rec, "sp-main", Some("tb-exp"), None));
        assert!(crate::window::is_drove_worker_record(&drove_rec));
        assert!(!crate::window::is_drove_worker_record(&json!({ "labels": { "drove.worker": "", "drove.run": "" } })));
        assert!(crate::window::is_pair_child_record(&explorer_rec));
    });
}

#[test]
fn pair_managed_worktree_never_creates_or_hijacks_workspace() {
    in_own_process(
        "drove_and_explorer_spaces::pair_managed_worktree_never_creates_or_hijacks_workspace_inner",
    );
}

#[gpui::test]
fn pair_managed_worktree_never_creates_or_hijacks_workspace_inner(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("pair_managed_worktree_never_creates_or_hijacks_workspace_inner") {
        return;
    }
    assert!(
        crate::window::space_routing::is_managed_worker_worktree_path(
            "/home/u/.local/state/herdr2/default/pair/pair/worktrees/herdr2-wt-2293009-6649325d"
        )
    );
    assert!(
        crate::window::space_routing::is_managed_worker_worktree_path(
            "/home/u/.local/state/herdr2/default/pair/pair/worktrees/herdr2-wt-2293009-6649325d/herdr-core"
        )
    );
    assert!(
        crate::window::space_routing::is_managed_worker_worktree_path(
            r"C:\Users\u\AppData\Local\herdr2\default\pair\worktrees\herdr2-wt-42-abcd"
        )
    );
    assert!(
        crate::window::space_routing::is_managed_worker_worktree_path(
            "/home/u/.local/state/herdr2/default/pair/worktrees/herdr2-wt-provider-123"
        )
    );
    assert!(
        crate::window::space_routing::is_managed_worker_worktree_path(
            "/home/u/.local/state/herdr2/default/drove/worktrees/run_42/herdr2-wt-789-ghi"
        )
    );
    assert!(
        !crate::window::space_routing::is_managed_worker_worktree_path(
            "/home/u/.herdr/worktrees/herdr2/feat-demo"
        )
    );
    assert!(
        !crate::window::space_routing::is_managed_worker_worktree_path(
            "/home/u/.local/state/herdr2/worktrees/forks/herdr2-fk1"
        )
    );

    let pair_wt =
        "/home/u/.local/state/herdr2/default/pair/pair/worktrees/herdr2-wt-2293009-6649325d";
    let (view, cx) = open_window(
        cx,
        "unused",
        "",
        json!({
            "id": "context", "type": "block", "content": { "tab": "active" }
        }),
    );
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        this.model.add_space(
            "sp-main",
            "",
            "/tmp/repo",
            crate::window::Tab::new("tb-main", "", "p-main", "t-main"),
        );
        // Mount a CLI Pair sub-agent as a tab inside `sp-main` whose cwd is its Pair worktree.
        this.model.add_tab_unselected(
            "sp-main",
            crate::window::Tab::new("tb-sub", "", "p-sub", "t-sub"),
        );
        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t-main",
                    "state": "live",
                    "keep": true,
                    "argv": ["claude"],
                    "cwd": "/tmp/repo",
                    "status": { "state": "idle", "app": "claude-code" },
                    "labels": { "herdr.space": "sp-main", "herdr.tab": "tb-main", "pair.sub": "t-sub" }
                },
                {
                    "address": "t-sub",
                    "state": "live",
                    "keep": true,
                    "parent": "t-main",
                    "argv": ["claude"],
                    "cwd": pair_wt,
                    "foreground": { "pid": 9999, "name": "claude", "argv": ["claude"], "cwd": pair_wt },
                    "status": { "state": "working", "app": "claude-code" },
                    "labels": { "herdr.space": "sp-main", "herdr.tab": "tb-sub", "pair.role": "sub", "pair.main": "t-main" }
                }
            ],
            "agents": []
        }), window, cx);

        assert_eq!(this.model.spaces.len(), 1, "CLI Pair sub-agent must NOT be relocated into a new worktree space");
        assert_eq!(this.model.space("sp-main").unwrap().folder, "/tmp/repo");
        assert_eq!(this.model.space_of("p-sub").map(|s| s.id.as_str()), Some("sp-main"));

        // Focusing the Pair sub-agent tab must NOT cause `folder_for` to inherit the Pair worktree.
        this.model.focus_pane("p-sub");
        assert_eq!(this.folder_for("sp-main"), "/tmp/repo");

        // Even a detached `--keep-sub` agent (labels cleared) still running inside `herdr2-wt-*`
        // must NOT trigger relocation into a Pair worktree space.
        this.terminals_listed(json!({
            "terminals": [
                {
                    "address": "t-main",
                    "state": "live",
                    "keep": true,
                    "argv": ["claude"],
                    "cwd": "/tmp/repo",
                    "status": { "state": "idle", "app": "claude-code" },
                    "labels": { "herdr.space": "sp-main", "herdr.tab": "tb-main" }
                },
                {
                    "address": "t-sub",
                    "state": "live",
                    "keep": true,
                    "argv": ["claude"],
                    "cwd": pair_wt,
                    "foreground": { "pid": 9999, "name": "claude", "argv": ["claude"], "cwd": pair_wt },
                    "status": { "state": "working", "app": "claude-code" },
                    "labels": { "herdr.space": "sp-main", "herdr.tab": "tb-sub" }
                }
            ],
            "agents": []
        }), window, cx);

        assert_eq!(this.model.spaces.len(), 1, "detached agent in Pair worktree must still never spawn a worktree space");
        assert_eq!(this.model.space("sp-main").unwrap().folder, "/tmp/repo");
    });
}
