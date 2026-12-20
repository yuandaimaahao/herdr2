use super::*;

#[test]
fn closing_paired_sub_agent_with_temp_worktree_opens_close_dialog_in_ui() {
    in_own_process("pair_temp_worktree_close::closing_paired_sub_agent_with_temp_worktree_opens_close_dialog");
}

#[gpui::test]
fn closing_paired_sub_agent_with_temp_worktree_opens_close_dialog(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("closing_paired_sub_agent_with_temp_worktree_opens_close_dialog") {
        return;
    }
    let capture_mod = r#"import { View, div } from "gpui-kit";
import { props, closeOverlay, shared, setShared } from "herdr";
export default class WorktreeStub extends View {
  render() {
    const p = props();
    setShared("test.worktreeOverlays", [...(shared("test.worktreeOverlays") ?? []), p]);
    closeOverlay(p.overlay);
    return div();
  }
}
"#;
    let (view, cx) = open_window(cx, "worktree", capture_mod, json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        this.sync_folders(window, cx);
        let wt_root = "/home/dev/.local/state/herdr2/default/pair/worktrees/herdr2-wt-1218438-abc";
        let wt_sub = format!("{wt_root}/crates/herdr2");
        this.model.add_space("sp-main", "herdr2", "/repo/herdr2", crate::window::Tab::new("tb1", "main", "pa", "t12f"));
        this.live.insert("t12f".into(), json!({
            "address": "t12f",
            "state": "live",
            "keep": true,
            "argv": ["claude"],
            "cwd": "/repo/herdr2",
            "labels": {
                "herdr.space": "sp-main",
                "pair.agent": "codex",
                "pair.sub": "t12m",
                "pair.status": "ready"
            }
        }));
        this.live.insert("t12m".into(), json!({
            "address": "t12m",
            "state": "live",
            "keep": true,
            "parent": "t12f",
            "argv": ["codex"],
            "cwd": wt_sub,
            "labels": {
                "pair.role": "sub",
                "pair.main": "t12f"
            }
        }));
        this.live_order = vec!["t12f".into(), "t12m".into()];
        this.sync(window, cx);

        // 1. Closing a live paired sub-agent whose cwd is inside a managed temp worktree opens
        //    the shared worktree close confirmation dialog instead of killing/unbinding directly.
        let out = this.run_as("agent.trash", json!({ "terminal": "t12m" }), true, window, cx);
        assert!(out.get("error").is_none(), "expected dialog open to succeed: {out}");
        assert!(!this.closing_terminals.contains_key("t12m"), "sub-agent must not be killed before confirmation");
        assert!(this.live["t12f"]["labels"].get("pair.sub").is_some(), "main binding stays intact until confirmed");
        let ov_id = this.overlays.last().expect("worktree close dialog overlay must open").id.clone();
        assert_eq!(this.copies[&format!("overlay:{ov_id}")].inst.name, "worktree");
    });
    cx.run_until_parked();
    let seen = crate::mods::shared("test.worktreeOverlays").and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let wt_root = "/home/dev/.local/state/herdr2/default/pair/worktrees/herdr2-wt-1218438-abc";
    let p1 = seen.last().expect("worktree mod received props");
    assert_eq!(p1["action"], json!("close"));
    assert_eq!(p1["isTempWorktree"], json!(true));
    assert_eq!(p1["deleteWorktree"], json!(true));
    assert_eq!(p1["worktreeFolder"], json!(wt_root));
    assert_eq!(p1["subAgentAddr"], json!("t12m"));
    assert_eq!(p1["mainAgentAddr"], json!("t12f"));
    assert_eq!(p1["mainFolder"], json!("/repo/herdr2"));

    // 2. Closing a `pair-pending:<main>` placeholder also finds the temp worktree via
    //    `space.discoveredWorktrees` even when the sub record has no cwd.
    let wt_pending = "/home/dev/.local/state/herdr2/default/pair/worktrees/herdr2-wt-pending-1";
    view.update_in(cx, |this, window, cx| {
        this.overlays.clear();
        crate::mods::set_shared(
            "space.discoveredWorktrees".into(),
            json!({
                "repo-1": [
                    {
                        "path": wt_pending,
                        "isTempWorktree": true,
                        "branch": "herdr2/task/dp_p1",
                        "mainAgentAddr": "t12f",
                        "mainAgentFolder": "/repo/herdr2",
                        "mainSpaceId": "sp-main",
                        "mainSpaceName": "herdr2",
                        "subAgentAddr": "a99",
                        "subAgents": [{ "address": "a99", "shortId": "a99", "displayName": "Codex", "role": "sub", "kind": "acp", "live": false, "status": "idle" }]
                    }
                ]
            }),
        );
        this.live.get_mut("t12m").unwrap().as_object_mut().unwrap().insert("cwd".into(), json!("/tmp"));
        let out_pending = this.run_as("agent.trash", json!({ "terminal": "pair-pending:t12f" }), true, window, cx);
        assert!(out_pending.get("error").is_none(), "expected pending dialog open to succeed: {out_pending}");
        assert!(!this.pending_pair_unbind.contains_key("t12f"), "must not unbind before user confirms");
    });
    cx.run_until_parked();
    let seen2 = crate::mods::shared("test.worktreeOverlays").and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let p2 = seen2
        .iter()
        .find(|p| p["worktreeFolder"] == json!(wt_pending))
        .expect("discoveredWorktrees temp worktree must open close dialog for pair-pending");
    assert_eq!(p2["isTempWorktree"], json!(true));
    assert_eq!(p2["deleteWorktree"], json!(true));
    assert_eq!(p2["worktreeBranch"], json!("herdr2/task/dp_p1"));
}
