use super::*;

#[test]
fn reported_pty_trust_folder_blocked_hold_releases_when_core_resumes_work() {
    in_own_process("pair_pty_status::reported_pty_trust_folder_blocked_hold_releases_on_working_or_idle");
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

#[test]
fn non_7501_cursor_pty_preserves_work_ms_and_shows_git_bash_manual_agent() {
    in_own_process("pair_pty_status::non_7501_cursor_pty_preserves_work_ms_across_ticks");
}

#[gpui::test]
fn non_7501_cursor_pty_preserves_work_ms_across_ticks(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("non_7501_cursor_pty_preserves_work_ms_across_ticks") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        this.model.add_space(
            "sp-win",
            "win-repo",
            r"D:\Users\dev",
            crate::window::Tab::new("tb-cur", "", "p-cur", "t_cur"),
        );

        // 1. Manually launched Cursor CLI inside Windows Git Bash (`argv` is interactive bash,
        //    `foreground` is cursor-agent's bundled node.exe): must appear in `agents()`.
        let cursor_rec = |title: &str| json!({
            "terminals": [{
                "address": "t_cur",
                "state": "live",
                "keep": true,
                "pid": 49424,
                "reported": false,
                "turn": 0,
                "argv": [r"C:\Program Files\Git\bin\bash.exe", "--rcfile", "D:/Users/dev/git-bash-init.sh", "-i"],
                "foreground": {
                    "pid": 55204,
                    "name": "node.exe",
                    "argv": [
                        r"D:\Users\dev\AppData\Local\cursor-agent\versions\2026.12.04-3564be9\node.exe",
                        "D:/Users/dev/AppData/Local/cursor-agent/versions/2026.12.04-3564be9/index.js"
                    ],
                    "cwd": r"D:\Users\dev"
                },
                "cwd": r"D:\Users\dev",
                "title": title,
                "labels": {
                    "herdr.space": "sp-win",
                    "herdr.tab": "tb-cur"
                }
            }]
        });

        this.terminals_listed(cursor_rec("Cursor Agent"), window, cx);
        this.publish(cx);
        let agents_now = crate::mods::agents().as_array().cloned().unwrap_or_default();
        let entry = agents_now.iter().find(|v| v["address"] == json!("t_cur")).expect("manual Git Bash cursor-agent must appear in agents()");
        assert_eq!(entry["program"]["key"], json!("cursor"));
        assert_eq!(entry["status"], json!("idle"));

        // 2. Agent enters working state (spinner in title) -> `working_since` starts and `work_ms` = 0.
        this.terminals_listed(cursor_rec("⠋ Thinking"), window, cx);
        assert_eq!(this.model.status("t_cur"), Some("working"));
        {
            let a = this.model.agents.get_mut("t_cur").expect("agent entry");
            a.working_since = Some(a.working_since.expect("working_since").saturating_sub(12_000));
        }
        // Simulate a non-listed tick while working (writes `work_ms: 0` into `self.live["t_cur"]`).
        this.tend_terminals(false, window, cx);
        assert_eq!(this.live["t_cur"]["work_ms"], json!(0));

        // 3. Agent finishes working -> switches back to plain title -> non-listed tick computes
        //    real `work_ms >= 12_000` and MUST NOT be clobbered back to `0` by stale `self.live["work_ms"]`.
        if let Some(obj) = this.live.get_mut("t_cur").and_then(serde_json::Value::as_object_mut) {
            obj.insert("raw_title".into(), json!("List Files"));
            obj.insert("title".into(), json!("List Files"));
            obj.insert("status".into(), json!("idle"));
        }
        this.tend_terminals(false, window, cx);
        let wm = this.model.agents["t_cur"].work_ms.expect("completed work_ms");
        let tm = this.model.agents["t_cur"].total_work_ms;
        assert!(wm >= 12_000, "work_ms must preserve completed run duration, got {wm}");
        assert!(tm >= 12_000, "total_work_ms must preserve completed run duration, got {tm}");
        assert_eq!(this.live["t_cur"]["work_ms"], json!(wm));
        assert_eq!(this.live["t_cur"]["total_work_ms"], json!(tm));

        // 4. Subsequent Core `terminals_listed` refresh (where Core sends no timing for non-7501 CLI)
        //    must still keep `work_ms` and `total_work_ms` intact.
        this.terminals_listed(cursor_rec("List Files"), window, cx);
        assert_eq!(this.model.agents["t_cur"].work_ms, Some(wm));
        assert_eq!(this.model.agents["t_cur"].total_work_ms, tm);
    });
}

#[test]
fn reboot_pair_binding_stays_visible_in_sidebar_and_cleans_dead_pty_children() {
    in_own_process("pair_pty_status::reboot_pair_binding_stays_visible_in_sidebar_and_cleans_dead_pty_children_inner");
}

#[gpui::test]
fn reboot_pair_binding_stays_visible_in_sidebar_and_cleans_dead_pty_children_inner(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("pair_pty_status::reboot_pair_binding_stays_visible_in_sidebar_and_cleans_dead_pty_children_inner") {
        return;
    }
    let layout = json!({"id": "context", "type": "block", "content": {"tab": "active"}});
    let (view, cx) = open_window(cx, "agents", "export default () => null;", layout);
    view.update_in(cx, |this, window, cx| {
        this.model = crate::model::Model::default();
        this.model.add_space("sp-main", "herdr2", "/repo", crate::window::Tab::new("tb-main", "", "p-main", "t1"));
        this.model.add_space("sp-wt", "wt", "/tmp/wt", crate::window::Tab::new("tb-sub", "", "p-sub", "t2"));
        this.model.add_tab_unselected("sp-wt", crate::window::Tab::new("tb-rev", "", "p-rev", "t3"));

        // After reboot, main `t1` may still be booting its CLI (no status yet, shell argv)
        // while already carrying persisted `pair.agent` + `pair.reviewer.agent` labels.
        this.live.insert(
            "t1".into(),
            json!({
                "address": "t1",
                "state": "live",
                "keep": true,
                "reason": "stopped_by_restart",
                "argv": ["/usr/bin/zsh"],
                "cwd": "/repo",
                "labels": {
                    "herdr.space": "sp-main",
                    "herdr.tab": "tb-main",
                    "pair.agent": "claude",
                    "pair.kind": "cli",
                    "pair.model": "sonnet",
                    "pair.reviewer.agent": "codex",
                    "pair.reviewer.kind": "cli",
                    "pair.reviewer.model": "gpt-5.4"
                }
            }),
        );
        this.publish(cx);
        let agents_now = crate::mods::agents().as_array().cloned().unwrap_or_default();
        assert!(
            agents_now.iter().any(|v| v["address"] == json!("t1")),
            "rebooted main terminal with configured pair/reviewer labels must stay visible in agents() so pending rows render: {agents_now:?}"
        );

        // Stale finished PTY pair sub-agent and reviewer tabs (e.g. `stopped_by_restart`)
        // must be closed cleanly by `checked_closed` and drop their empty worktree space.
        this.checked_closed(
            this.core_generation,
            vec![
                (
                    "p-sub".into(),
                    "t2".into(),
                    Ok(json!({
                        "address": "t2",
                        "state": "finished",
                        "reason": "stopped_by_restart",
                        "parent": "t1",
                        "labels": { "pair.role": "sub", "pair.main": "t1" }
                    })),
                ),
                (
                    "p-rev".into(),
                    "t3".into(),
                    Ok(json!({
                        "address": "t3",
                        "state": "finished",
                        "reason": "stopped_by_restart",
                        "parent": "t1",
                        "labels": { "pair.role": "reviewer", "pair.main": "t1" }
                    })),
                ),
            ],
            window,
            cx,
        );
        assert!(this.model.pane_of("t2").is_none(), "dead PTY pair sub-agent tab must close after reboot");
        assert!(this.model.pane_of("t3").is_none(), "dead PTY pair reviewer tab must close after reboot");
        assert!(this.model.space("sp-wt").is_none(), "empty pair worktree space must close once stale pair child tabs are gone");
    });
}
