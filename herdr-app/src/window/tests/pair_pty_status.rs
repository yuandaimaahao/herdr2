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
