#[test]
fn a_pane_hidden_before_first_paint_still_attaches() {
    in_own_process("unpainted_hidden_pane");
}

#[gpui::test]
fn unpainted_hidden_pane(cx: &mut gpui::TestAppContext) {
    if !running_alone("unpainted_hidden_pane") { return; }
    let plain = serde_json::json!({"id": "context", "type": "block", "content": {"tab": "active"}});
    let (view, cx) = open_window(cx, "size-probe", "export default () => null;", plain);
    view.update_in(cx, |this, window, cx| {
        this.folders.retain(|id, _| id == "size-probe");
        this.model = crate::model::Model::default();
        let mut tab = super::Tab::new("tab", "", "a", "probe-a");
        tab.root.split("a", super::Axis::Row, crate::model::pane("b", "probe-b"), "split".into());
        this.model.add_space("space", "test", "/", tab);
        this.sync(window, cx);
        assert!(!this.terms["b"].view.read(cx).lost);
        this.model.tab_mut("tab").unwrap().zoomed = Some("a".into());
        this.sync(window, cx);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
    assert!(view.update(cx, |this, cx| this.terms["b"].view.read(cx).lost),
        "the hidden pane must attempt to attach without ever being painted");
}

#[test]
fn a_covered_pane_attaches_without_painting() {
    in_own_process("covered_pane_deadline");
}

#[gpui::test]
fn covered_pane_deadline(cx: &mut gpui::TestAppContext) {
    if !running_alone("covered_pane_deadline") { return; }
    let plain = serde_json::json!({"id": "context", "type": "block", "content": {"tab": "active"}});
    let (view, cx) = open_window(cx, "size-probe", "export default () => null;", plain);
    view.update_in(cx, |this, window, cx| {
        this.folders.retain(|id, _| id == "size-probe");
        this.model = crate::model::Model::default();
        this.model.add_space("space", "test", "/", super::Tab::new("tab", "", "a", "probe-a"));
        this.sync(window, cx);
        this.live.insert("replacement".into(), serde_json::json!({"state": "live"}));
        this.swapped.insert("a".into(), "replacement".into());
        this.sync(window, cx);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
    assert!(view.update(cx, |this, cx| this.terms["a"].view.read(cx).lost),
        "a covered original pane must still attempt to attach");
}

#[test]
fn an_agent_only_layout_fits_its_pane_before_attaching() {
    in_own_process("agent_only_first_fit");
}

#[gpui::test]
fn agent_only_first_fit(cx: &mut gpui::TestAppContext) {
    if !running_alone("agent_only_first_fit") { return; }
    let layout = serde_json::json!({"id": "agent", "type": "block", "content": {"agent": "focused"}});
    let (view, cx) = open_window(cx, "size-probe", "export default () => null;", layout);
    view.update_in(cx, |this, window, cx| {
        this.folders.retain(|id, _| id == "size-probe");
        this.model = crate::model::Model::default();
        this.model.add_space("space", "test", "/", super::Tab::new("tab", "", "a", "probe-a"));
        this.live.insert("probe-a".into(), serde_json::json!({"state": "live"}));
        this.agent = Some("probe-a".into());
        this.sync(window, cx);
        assert!(!this.terms["a"].view.read(cx).lost);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    view.update(cx, |this, cx| {
        let terminal = this.terms["a"].view.read(cx);
        assert!(terminal.lost, "the drawn agent pane must attach before the deadline");
        assert_ne!(terminal.dimensions(), (120, 40), "replay must use agent-block layout");
    });
}

#[test]
fn initial_pane_size_matches_the_rendered_terminal() {
    in_own_process("initial_pane_size");
}

#[gpui::test]
fn initial_pane_size(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    use super::Axis::{Column, Row};
    if !running_alone("initial_pane_size") { return; }
    let plain = json!({"id": "context", "type": "block", "content": {"tab": "active"}});
    let framed = json!({"id": "context", "type": "block", "padding": [8, 10],
        "border": {"width": 1, "color": "border"},
        "content": {"tab": "active", "pane": {
            "gap": 6, "border": {"width": 2, "color": "border"},
            "header": {"height": 23, "content": {"mod": "size-probe"}}
        }}
    });
    let main: serde_json::Value = serde_json::from_str(include_str!("../../defaults/layouts/main.json")).unwrap();
    let (view, cx) = open_window(cx, "size-probe", "export default () => null;", plain.clone());
    for (label, layout, steps) in [
        ("lone", plain.clone(), vec![]),
        ("right", plain.clone(), vec![Row]),
        ("down", plain.clone(), vec![Column]),
        ("nested", plain.clone(), vec![Row, Column, Row]),
        ("constrained-max", plain.clone(), vec![Row]),
        ("constrained-min", plain.clone(), vec![Row]),
        ("constrained-mixed", plain.clone(), vec![Row, Row]),
        ("thick-border", json!({"id": "context", "type": "block", "padding": [8, 10],
            "border": {"width": 20, "color": "border"}, "content": {"tab": "active"}}), vec![Row]),
        ("headers-padding", framed, vec![Row, Column]),
        ("main-right", main.clone(), vec![Row]),
        ("main-down", main.clone(), vec![Column]),
        ("main-nested", main, vec![Row, Column, Row]),
    ] {
        let mut root = crate::model::pane("a", "probe-a");
        let mut target = "a".to_owned();
        for (i, &axis) in steps.iter().enumerate().take(steps.len().saturating_sub(1)) {
            let next = format!("p{i}");
            root.split(&target, axis, crate::model::pane(&next, &format!("probe-{next}")), format!("s{i}"));
            target = next;
        }
        view.update_in(cx, |this, window, cx| {
            this.folders.retain(|id, _| id == "size-probe");
            this.chrome = serde_json::from_value(layout).unwrap();
            this.bounds.borrow_mut().clear();
            this.model = crate::model::Model::default();
            let mut tab = super::Tab::new("tab", "", "a", "probe-a");
            tab.root = root.clone();
            tab.focus(&target);
            this.model.add_space("space", "test", "/", tab);
            this.sync(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if let Some(&axis) = steps.last() {
            root.split(&target, axis, crate::model::pane("new", "probe-new"), "last".into());
            target = "new".into();
        }
        match label {
            "constrained-max" => root.find_mut("a").unwrap().max = Some(100.0),
            "constrained-min" => root.find_mut("a").unwrap().min = Some(1000.0),
            "constrained-mixed" => {
                root.find_mut("a").unwrap().min = Some(1100.0);
                root.find_mut("p0").unwrap().max = Some(100.0);
            }
            _ => {}
        }
        let predicted = view.update_in(cx, |this, window, _| this.initial_size(&root, &target, window)).expect(label);
        view.update_in(cx, |this, window, cx| {
            let tab = &mut this.model.spaces[0].tabs[0];
            tab.root = root.clone();
            tab.focus(&target);
            this.sync(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let actual = view.update(cx, |this, cx| this.terms[&target].view.read(cx).dimensions());
        let delta = (predicted.0.abs_diff(actual.0), predicted.1.abs_diff(actual.1));
        eprintln!("{label}: initial {predicted:?}, rendered {actual:?}, delta {delta:?} cells");
        assert_eq!(predicted, actual, "{label}: initial size must match the rendered grid exactly");
    }
}

#[test]
fn hidden_tabs_follow_the_window() {
    in_own_process("hidden_tabs_follow");
}

#[gpui::test]
fn hidden_tabs_follow(cx: &mut gpui::TestAppContext) {
    use gpui::{px, size};
    if !running_alone("hidden_tabs_follow") { return; }
    let main: serde_json::Value = serde_json::from_str(include_str!("../../defaults/layouts/main.json")).unwrap();
    let (view, cx) = open_window(cx, "size-probe", "export default () => null;", main);
    // Tab "a" has two panes side by side; tab "b" is the one shown.
    let mut root = crate::model::pane("a", "probe-a");
    root.split("a", super::Axis::Row, crate::model::pane("a2", "probe-a2"), "s".into());
    view.update_in(cx, |this, window, cx| {
        this.folders.retain(|id, _| id == "size-probe");
        this.model = crate::model::Model::default();
        let mut tab = super::Tab::new("ta", "", "a", "probe-a");
        tab.root = root;
        tab.focus("a2");
        this.model.add_space("space", "test", "/", tab);
        this.model.add_tab("space", super::Tab::new("tb", "", "b", "probe-b"));
        this.sync(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let dims = |cx: &mut gpui::VisualTestContext| view.update(cx, |this, cx| ["a", "a2"].map(|p| this.terms[p].view.read(cx).dimensions()));
    let before = dims(cx);
    cx.simulate_resize(size(px(1400.0), px(900.0)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // The first tick after a change waits for the window to settle; the second sizes them.
    view.update_in(cx, |this, window, cx| this.fit_hidden_tabs(window, cx));
    assert_eq!(dims(cx), before, "a tick right after a change must leave hidden tabs alone");
    view.update_in(cx, |this, window, cx| this.fit_hidden_tabs(window, cx));
    let fitted = dims(cx);
    eprintln!("hidden tab: {before:?} before the window grew, {fitted:?} once it settled");
    assert_ne!(fitted, before, "a settled window must size the hidden tab's terminals");
    // Shown, the panes draw with the size they were given: nothing changes.
    view.update_in(cx, |this, window, cx| {
        this.model.select_tab("ta");
        this.sync(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(dims(cx), fitted, "hidden tabs must have been sized as their panes draw them");
}

#[test]
fn split_view_keeps_one_terminal_and_reuses_the_chat() {
    in_own_process("terminal_chat_split");
}

#[gpui::test]
fn terminal_chat_split(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("terminal_chat_split") { return; }
    let layout = json!({"id": "context", "type": "block", "content": {"tab": "active"}});
    let (view, cx) = open_window(cx, "peek", "export default () => null;", layout);
    view.update_in(cx, |this, window, cx| {
        this.model = crate::model::Model::default();
        this.model.add_space("space", "test", "/", super::Tab::new("tab", "", "p1", "t1"));
        this.live.insert("t1".into(), json!({"state":"live", "address":"t1", "labels":{}}));
        this.sync(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (full, chat_id) = view.update_in(cx, |this, window, cx| {
        let grid = this.terms["p1"].view.clone();
        let full = grid.read(cx).dimensions();
        this.dispatch("terminal.view", &json!({"view":"split"}), false, window, cx);
        assert_eq!(this.visible_addresses(), ["t1"]);
        assert_eq!(this.terms["p1"].view, grid);
        assert_eq!(this.model.active_tab().unwrap().root.panes().len(), 1);
        assert!(this.pane_focus("p1", cx).is_some());
        (full, this.copies["p1#peek"].id)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.update_in(cx, |this, window, cx| {
        let split = this.terms["p1"].view.read(cx).dimensions();
        assert!(split.0 < full.0 && split.1 == full.1);
        assert_eq!(this.shown_size(this.model.active_tab().unwrap(), "p1", window), Some(split));
        this.dispatch("terminal.view", &json!({"terminal":"t1","view":"peek"}), false, window, cx);
        assert!(!this.terms.contains_key("p1"));
        assert_eq!(this.copies["p1#peek"].id, chat_id);
        this.dispatch("terminal.view", &json!({"tab":"tab","view":"split"}), false, window, cx);
        assert!(this.terms.contains_key("p1"));
        assert_eq!(this.copies["p1#peek"].id, chat_id);
        this.dispatch("terminal.view", &json!({"view":"toggle"}), false, window, cx);
        assert!(this.terms.contains_key("p1"));
        assert!(!this.is_copy_shown("p1#peek"), "p1#peek should be hidden after toggling back to terminal");
        assert_eq!(this.copies["p1#peek"].id, chat_id, "p1#peek should stay warm while terminal is live");
        assert!(this.live["t1"]["labels"].get("herdr.view").is_none());
        this.dispatch("terminal.view", &json!({"view":"peek"}), false, window, cx);
        assert!(!this.terms.contains_key("p1"));
        assert!(this.is_copy_shown("p1#peek"), "p1#peek should be shown again when returning to chat view");
        assert_eq!(this.copies["p1#peek"].id, chat_id, "returning to chat view must reuse warm peek copy");
    });
}

#[test]
fn peek_retains_live_agent_terminal_view() {
    in_own_process("peek_retains_live_agent_terminal_view_impl");
}

#[gpui::test]
fn peek_retains_live_agent_terminal_view_impl(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("peek_retains_live_agent_terminal_view_impl") { return; }
    let layout = json!({"id": "context", "type": "block", "content": {"tab": "active"}});
    let (view, cx) = open_window(cx, "peek", "export default () => null;", layout);
    view.update_in(cx, |this, window, cx| {
        this.model = crate::model::Model::default();
        this.model.add_space("space", "test", "/", super::Tab::new("tab", "", "p-agent", "t-agent"));
        this.live.insert("t-agent".into(), json!({
            "state": "live", "address": "t-agent",
            "labels": {"herdr.view": "peek"},
            "program": {"agent": true}, "status": "working"
        }));
        this.sync(window, cx);
        assert!(this.is_copy_shown("p-agent#peek"), "conversation view is shown");
        assert!(this.terms.contains_key("p-agent"), "live PTY agent in Peek keeps its hidden TerminalView");

        // Parked agents stay unattached in peek mode.
        this.live.get_mut("t-agent").unwrap()["reason"] = json!("parked");
        this.sync(window, cx);
        assert!(!this.terms.contains_key("p-agent"), "parked peek agent must not retain a TerminalView");
        this.live.get_mut("t-agent").unwrap().as_object_mut().unwrap().remove("reason");

        let set_view = |live: &mut std::collections::HashMap<String, serde_json::Value>, view: &str| {
            if let Some(labels) = live.get_mut("t-agent").and_then(|r| r.get_mut("labels")).and_then(|v| v.as_object_mut()) {
                labels.insert("herdr.view".into(), json!(view));
            }
        };
        // External Split -> Peek label change (no focus on the grid) retains the view.
        set_view(&mut this.live, "split");
        this.sync(window, cx);
        assert!(this.terms.contains_key("p-agent"));
        assert!(this.is_copy_shown("p-agent#peek"));
        set_view(&mut this.live, "peek");
        this.tend_terminals(false, window, cx);
        assert!(this.terms.contains_key("p-agent"), "Split -> Peek keeps the retained view");
        assert!(this.is_copy_shown("p-agent#peek"));

        // A hidden Peek TerminalView that still holds keyboard focus triggers one sync that blurs it.
        set_view(&mut this.live, "split");
        this.sync(window, cx);
        this.terms["p-agent"].focus.focus(window, cx);
        assert!(this.terms["p-agent"].view.read(cx).owns_keyboard_focus(window, cx));
        set_view(&mut this.live, "peek");
        this.tend_terminals(false, window, cx);
        assert!(this.terms.contains_key("p-agent"));
        assert!(
            !this.terms["p-agent"].view.read(cx).owns_keyboard_focus(window, cx),
            "hidden focused Peek terminal is blurred by its one sync"
        );
    });
}

#[test]
fn tab_switch_reuses_acp_and_pty_peek_copies() {
    in_own_process("tab_switch_reuses_peek_copies_inner");
}

#[gpui::test]
fn tab_switch_reuses_peek_copies_inner(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("tab_switch_reuses_peek_copies_inner") { return; }
    let layout = json!({"id": "context", "type": "block", "content": {"tab": "active"}});
    let (view, cx) = open_window(cx, "peek", "export default () => null;", layout);
    let (acp_id, pty_chat_id) = view.update_in(cx, |this, window, cx| {
        this.model = crate::model::Model::default();
        let acp_tab = super::Tab::with_pane("tab-acp", "ACP", super::AppWindow::acp_pane_node("p-acp", "a1"));
        let pty_tab = super::Tab::new("tab-pty", "PTY", "p-pty", "t1");
        let plain_tab = super::Tab::new("tab-plain", "Shell", "p-plain", "t2");
        this.model.add_space("space", "test", "/", acp_tab);
        this.model.spaces[0].tabs.push(pty_tab);
        this.model.spaces[0].tabs.push(plain_tab);
        this.live.insert("a1".into(), json!({"state":"live", "acp":true, "address":"a1", "labels":{}}));
        this.live.insert("t1".into(), json!({"state":"live", "address":"t1", "labels":{"herdr.view":"peek"}}));
        this.live.insert("t2".into(), json!({"state":"live", "address":"t2", "labels":{}}));
        this.sync(window, cx);

        assert!(this.is_copy_shown("p-acp"));
        let acp_id = this.copies["p-acp"].id;

        // Switch to PTY chat tab -> ACP tab stays warm in background, PTY chat spawns.
        this.model.focus_pane("p-pty");
        this.sync(window, cx);
        assert!(!this.is_copy_shown("p-acp"));
        assert_eq!(this.copies["p-acp"].id, acp_id, "ACP peek copy must stay warm across tab switch");
        assert!(this.is_copy_shown("p-pty#peek"));
        let pty_chat_id = this.copies["p-pty#peek"].id;

        // Switch to plain terminal tab -> both chat copies remain warm.
        this.model.focus_pane("p-plain");
        this.sync(window, cx);
        assert!(!this.is_copy_shown("p-acp"));
        assert!(!this.is_copy_shown("p-pty#peek"));
        assert_eq!(this.copies["p-acp"].id, acp_id);
        assert_eq!(this.copies["p-pty#peek"].id, pty_chat_id);
        (acp_id, pty_chat_id)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.update_in(cx, |this, window, cx| {
        // Return to ACP tab -> exact same copy ID reused.
        this.model.focus_pane("p-acp");
        this.sync(window, cx);
        assert!(this.is_copy_shown("p-acp"));
        assert_eq!(this.copies["p-acp"].id, acp_id, "returning to ACP tab must reuse warm peek copy");

        // Return to PTY chat tab -> exact same copy ID reused.
        this.model.focus_pane("p-pty");
        this.sync(window, cx);
        assert!(this.is_copy_shown("p-pty#peek"));
        assert_eq!(this.copies["p-pty#peek"].id, pty_chat_id, "returning to PTY chat tab must reuse warm #peek copy");
    });
}
