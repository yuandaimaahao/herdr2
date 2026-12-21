use super::*;

#[test]
fn showing_the_tab_again_gives_its_pane_the_keyboard() {
    in_own_process("layouts_and_overlays::tab_shown_again");
}

/// A home page in a stack beside the tab: a space made while it shows
/// gets the keyboard once `layout.select` shows the tab again.
#[gpui::test]
fn tab_shown_again(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("tab_shown_again") {
        return;
    }
    let (view, cx) = open_window(cx, "home", "", json!({
        "id": "center", "type": "stack", "active": "main", "children": [
            { "id": "main", "type": "block", "content": { "tab": "active" } },
            { "id": "home", "type": "block", "content": { "mod": "home" } }
        ]
    }));
    let select = |child: &str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |this, cx| this.run("layout.select", json!({ "stack": "center", "child": child }), window, cx)));
        cx.run_until_parked();
    };
    select("home", cx);
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.model.add_space("sp1", "", "/tmp", crate::model::Tab::new("tb1", "", "p1", "t1"));
        this.sync(window, cx);
    }));
    cx.run_until_parked();
    let pane_focused = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| view.read(cx).pane_focus("p1", cx).unwrap().is_focused(window));
    assert!(!pane_focused(cx), "hidden, the pane can't hold the keyboard");
    select("main", cx);
    assert!(pane_focused(cx));
}

#[test]
fn close_keys_dismiss_the_top_dialog_without_closing_the_tab() {
    in_own_process("layouts_and_overlays::close_keys_dismiss_dialog");
}

#[gpui::test]
fn close_keys_dismiss_dialog(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("close_keys_dismiss_dialog") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "root", "type": "block", "content": { "tab": "active" }
    }));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.model.add_space("sp1", "", "/tmp", crate::model::Tab::new("tb1", "", "p1", "t1"));
        this.sync(window, cx);
        this.open_overlay("bottom".into(), json!({"kind": "dialog"}), window, cx);
        for kind in ["dialog", "popup"] {
            for name in ["tab.close", "pane.close"] {
                let mut bindings = vec![None, Some(json!({}))];
                if name == "tab.close" {
                    bindings.extend([Some(json!({"confirmed": true})), Some(json!({"id": null})), Some(json!({"id": null, "confirmed": true}))]);
                } else {
                    bindings.push(Some(json!({"pane": null})));
                }
                for args in bindings {
                    this.open_overlay("top".into(), json!({"kind": kind}), window, cx);
                    if let Some(args) = args {
                        this.run_key(name, args, window, cx);
                    } else {
                        this.run_action(name, window, cx);
                    }
                    assert!(!this.overlays.iter().any(|o| o.id == "top"));
                    assert!(this.overlays.iter().any(|o| o.id == "bottom"));
                    assert_eq!(this.model.focused_pane().as_deref(), Some("p1"));
                    assert!(this.model.tab("tb1").is_some());
                }
            }
        }
    }));
}

#[test]
fn a_second_rename_press_closes_the_prompt() {
    in_own_process("layouts_and_overlays::rename_prompt_opens_once");
}

#[gpui::test]
fn rename_prompt_opens_once(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("rename_prompt_opens_once") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "root", "type": "block", "content": { "tab": "active" }
    }));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.model.add_space("sp1", "", "/tmp", crate::model::Tab::new("tb1", "", "p1", "t1"));
        this.sync(window, cx);
        let prompts = |this: &crate::window::AppWindow| this.overlays.iter().filter(|o| o.id == "rename").count();
        this.run("tab.rename", json!({}), window, cx);
        assert_eq!(prompts(this), 1);
        this.run("tab.rename", json!({}), window, cx);
        assert_eq!(prompts(this), 0, "a second press closes the prompt");
        this.run("tab.rename", json!({}), window, cx);
        assert_eq!(prompts(this), 1, "and a third opens it again");
    }));
}

#[test]
fn pane_ring_follows_keyboard_focus() {
    in_own_process("layouts_and_overlays::pane_ring_focus");
}

#[gpui::test]
fn pane_ring_focus(cx: &mut gpui::TestAppContext) {
    if !running_alone("pane_ring_focus") {
        return;
    }
    let (view, cx) = open_window(cx, "unused", "", serde_json::json!({
        "id": "pane", "type": "block", "content": { "terminal": "t1" }
    }));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.focused_pane = Some("pane".into());
        let pane = this.pane_focus("pane", cx).unwrap();
        pane.focus(window, cx);
        assert!(this.focused_path(window, cx).contains("pane"));
        let input = cx.focus_handle();
        input.focus(window, cx);
        assert!(this.focused_path(window, cx).is_empty());
        assert_eq!(this.focused_pane.as_deref(), Some("pane"));
        pane.focus(window, cx);
        assert!(this.focused_path(window, cx).contains("pane"));
    }));
    cx.deactivate_window();
    cx.update(|window, cx| view.update(cx, |this, cx| {
        assert!(this.focused_path(window, cx).contains("pane"));
    }));
}

#[test]
fn new_tabs_without_focus_leave_the_shown_tab() {
    in_own_process("layouts_and_overlays::tab_new_without_focus");
}

#[test]
fn a_split_starts_a_program_in_your_shell() {
    in_own_process("layouts_and_overlays::split_in_shell");
}

/// `terminal.open --argv` runs the program in your shell whatever the place, so
/// it reads your rc files (and so your PATH). A split's shell becomes the program.
#[gpui::test]
fn split_in_shell(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("split_in_shell") {
        return;
    }
    let (core, runs) = crate::hc::answering();
    let (view, cx) = open_window_on(cx, core, "board", "", json!({
        "id": "main", "type": "block", "content": { "tab": "active" }
    }));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
        this.model.select_tab("a");
        this.sync(window, cx);
    }));
    let mut started = Vec::new();
    for place in ["tab", "right", "down"] {
        let r = cx.update(|window, cx| view.update(cx, |this, cx| {
            this.run_as("terminal.open", json!({ "argv": ["node", "tool.js"], "place": place }), false, window, cx)
        }));
        assert!(r.get("terminal").is_some(), "{place}: {r}");
        started.push(runs.try_iter().last().unwrap_or_else(|| panic!("{place}: no terminal.run")));
    }
    let cmd = vec!["node".to_owned(), "tool.js".to_owned()];
    let split = json!(if cfg!(windows) { cmd } else { crate::window::unix_agent_argv(crate::window::shell(), cmd, cfg!(target_os = "macos"), false) });
    assert_ne!(started[0], json!(["node", "tool.js"]), "a tab runs it in a shell");
    assert_eq!(started[1], split, "right");
    assert_eq!(started[2], split, "down");
}

/// `tab.new {mod, focus: false}` adds the tab at the end of its space,
/// in the shown space or another, and keeps what is shown; without focus the
/// new tab is shown.
#[gpui::test]
fn tab_new_without_focus(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("tab_new_without_focus") {
        return;
    }
    let (view, cx) = open_window(cx, "board", "", json!({
        "id": "main", "type": "block", "content": { "tab": "active" }
    }));
    let shown = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| view.read_with(cx, |this, _| {
        (this.model.active.clone().unwrap_or_default(), this.model.active_tab().map(|c| c.id.clone()).unwrap_or_default())
    }));
    let new_tab = |args: serde_json::Value, cx: &mut gpui::VisualTestContext| cx.update(|window, cx| view.update(cx, |this, cx| {
        // No core here: count its layout as read, as a connected core's would be.
        this.documents.entry(String::new()).or_default().available = true;
        this.run_as("tab.new", args, false, window, cx)
    }));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
        this.model.add_space("s2", "two", "", crate::model::Tab::new("b", "b", "pb", "t2"));
        this.model.select_tab("a");
        this.sync(window, cx);
    }));
    assert_eq!(shown(cx), ("s1".into(), "a".into()));

    let here = new_tab(json!({ "space": "s1", "mod": "board", "focus": false }), cx);
    assert_eq!(here["space"], "s1", "{here}");
    assert_eq!(shown(cx), ("s1".into(), "a".into()));
    let s1_tabs = cx.update(|_, cx| view.read_with(cx, |this, _| this.model.space("s1").unwrap().tabs.len()));
    assert_eq!(s1_tabs, 2);
    let refused = new_tab(json!({ "space": "s1", "mod": "board", "focus": "false" }), cx);
    assert!(refused["error"].as_str().is_some_and(|e| e.contains("true or false")), "{refused}");
    let there = new_tab(json!({ "space": "s2", "mod": "board", "focus": false }), cx);
    assert_eq!(there["space"], "s2", "{there}");
    assert_eq!(shown(cx), ("s1".into(), "a".into()));
    let s2_selected = cx.update(|_, cx| view.read_with(cx, |this, _| this.model.space("s2").unwrap().active.clone()));
    assert_eq!(s2_selected.as_deref(), Some("b"), "s2 still opens on its own tab");

    let shown_now = new_tab(json!({ "space": "s2", "mod": "board" }), cx);
    let tab = shown_now["tab"].as_str().unwrap().to_owned();
    assert_eq!(shown(cx), ("s2".into(), tab));
}

#[test]
fn tab_new_view_is_always_terminal() {
    in_own_process("layouts_and_overlays::tab_new_view_terminal");
}

/// `tab.new` accepts `terminal` plus legacy `conversation`/`processing`, always
/// creates the tab in terminal view, never sets `herdr.view=peek`, and rejects
/// unknown view values.
#[gpui::test]
fn tab_new_view_terminal(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("tab_new_view_terminal") {
        return;
    }
    let (core, requests) = answering_requests();
    let (view, cx) = open_window_on(cx, core, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.documents.entry(String::new()).or_default().available = true;
        this.model.spaces.clear();
        this.model.add_space("sp1", "", "/repo/app", crate::window::Tab::new("tb1", "", "p1", "t1"));
        this.model.select_tab("tb1");
        for view_arg in ["terminal", "conversation", "processing", " CONVERSATION "] {
            let r = this.run_as(
                "tab.new",
                json!({ "space": "sp1", "name": "Claude", "argv": ["claude"], "view": view_arg }),
                false,
                window,
                cx,
            );
            assert!(r.get("error").is_none(), "view {view_arg:?} should open terminal view: {r}");
            let addr = r["terminal"].as_str().expect("created terminal").to_owned();
            assert!(
                this.live.get(&addr).and_then(|rec| rec.pointer("/labels/herdr.view")).is_none(),
                "tab.new with view {view_arg:?} must not set herdr.view: {:?}",
                this.live.get(&addr)
            );
        }
        let bad = this.run_as(
            "tab.new",
            json!({ "space": "sp1", "name": "Claude", "argv": ["claude"], "view": "peek" }),
            false,
            window,
            cx,
        );
        assert!(
            bad["error"].as_str().is_some_and(|e| e.contains("tab.new view")),
            "unknown view must fail clearly: {bad}"
        );
    }));
    cx.run_until_parked();
    let reqs: Vec<_> = requests.try_iter().collect();
    assert!(
        reqs.iter().any(|(method, _)| method == "terminal.run"),
        "tab.new should launch terminals: {reqs:?}"
    );
    assert!(
        !reqs.iter().any(|(method, params)| method == "terminal.label"
            && params.pointer("/labels/herdr.view").is_some()),
        "tab.new must never write herdr.view label: {reqs:?}"
    );
}

#[test]
fn find_focus_survives_tab_and_space_switches() {
    in_own_process("layouts_and_overlays::find_focus_switches");
}

#[gpui::test]
fn find_focus_switches(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("find_focus_switches") {
        return;
    }
    cx.update(gpui_base::init);
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "main", "type": "block", "content": { "tab": "active" }
    }));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
        this.model.add_tab("s1", crate::model::Tab::new("b", "b", "pb", "t2"));
        this.model.add_space("s2", "two", "", crate::model::Tab::new("c", "c", "pc", "t3"));
        this.model.select_tab("a");
        this.sync(window, cx);
        this.dispatch("terminal.search", &json!({}), true, window, cx);
    }));
    cx.run_until_parked();
    cx.simulate_keystrokes("n e e d l e");
    for (action, args) in [
        ("tab.select", json!({"id": "b"})),
        ("tab.select", json!({"id": "a"})),
        ("space.select", json!({"id": "s2"})),
        ("space.select", json!({"id": "s1"})),
    ] {
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.dispatch(action, &args, true, window, cx);
        }));
        cx.run_until_parked();
        if args["id"] == "a" || args["id"] == "s1" {
            cx.update(|window, cx| view.update(cx, |this, cx| {
                let term = this.pane_term("pa").unwrap();
                assert!(!term.focus.is_focused(window), "returning must not send a find query to the program");
                assert!(this.pane_focus("pa", cx).unwrap().is_focused(window));
                assert!(this.focused_path(window, cx).contains("pa"), "Find focus must keep the pane ring");
            }));
            cx.simulate_keystrokes("x");
        }
    }
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| view.update(cx, |this, _| {
        assert!(this.pane_term("pa").unwrap().focus.is_focused(window));
    }));
}

#[test]
fn the_toast_clock_runs_only_while_a_toast_is_up() {
    in_own_process("layouts_and_overlays::toast_clock");
}

/// No mod root wakes for toasts it doesn't have: the clock starts with a
/// toast and stops once the last one has left.
#[gpui::test]
fn toast_clock(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("toast_clock") {
        return;
    }
    let (view, cx) = open_window(cx, "probe", "import { View, div } from \"gpui-kit\";\nexport default class P extends View { render() { return div(); } }", json!({ "id": "probe", "type": "block", "content": { "mod": "probe" } }));
    cx.run_until_parked();
    let roots: Vec<_> = view.update(cx, |this, _| this.copies.values().filter_map(|c| c.root.clone()).collect());
    assert!(!roots.is_empty(), "no mod loaded");
    let running = |cx: &mut gpui::VisualTestContext| roots.iter().filter(|r| r.read_with(cx, |r, _| r.toast_clock_running())).count();
    assert_eq!(running(cx), 0, "no toasts, no clock");
    let root = roots[0].clone();
    cx.update(|window, cx| root.update(cx, |r, cx| r.push_toast(gpui_shell::ToastRequest::new("Saved"), window, cx)));
    assert_eq!(running(cx), 1, "a toast starts its root's clock, and only its");
    cx.executor().advance_clock(gpui_shell::ToastRequest::DEFAULT_TIMEOUT / 2);
    cx.run_until_parked();
    assert_eq!((running(cx), root.read_with(cx, |r, _| r.toast_count())), (1, 1), "still up, still ticking");
    cx.executor().advance_clock(gpui_shell::ToastRequest::DEFAULT_TIMEOUT * 2);
    cx.run_until_parked();
    assert_eq!(root.read_with(cx, |r, _| r.toast_count()), 0, "the toast timed out and left");
    assert_eq!(running(cx), 0, "and the clock stopped with it");
}

/// Mods see window().active follow the focus, losing it too: a probe mod
/// notes every value it renders with while the window is focused and
/// blurred, and the poll that checks the focus runs in between.
#[test]
fn mods_see_the_window_lose_and_regain_focus() {
    in_own_process("layouts_and_overlays::focus_window");
}

#[gpui::test]
fn focus_window(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("focus_window") {
        return;
    }
    let probe = r#"import { View, div } from "gpui-kit";
import { window, shared, setShared } from "herdr";

export default class Probe extends View {
  render() {
const active = window().active;
if (active !== this.last) {
  this.last = active;
  setShared("probe.seen", [...(shared("probe.seen") ?? []), active]);
}
return div();
  }
}
"#;
    let layout = json!({ "id": "root", "type": "row", "children": [
        { "id": "probe", "type": "block", "content": { "mod": "active-probe" } }
    ] });
    let (_view, cx) = open_window(cx, "active-probe", probe, layout);
    // What the probe saw last, after the focus poll (every 400 ms) had its turn.
    let seen = |cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        crate::mods::shared("probe.seen").and_then(|v| v.as_array()?.last().cloned())
    };
    for _ in 0..2 {
        cx.update(|window, _| window.activate_window());
        assert_eq!(seen(cx), Some(json!(true)), "focused: {:?}", crate::mods::shared("probe.seen"));
        cx.deactivate_window();
        assert_eq!(seen(cx), Some(json!(false)), "blurred: {:?}", crate::mods::shared("probe.seen"));
    }
}

#[test]
fn focused_selection_follows_the_terminal_receiving_commands() {
    in_own_process("layouts_and_overlays::selection_view_focus");
}

#[gpui::test]
fn selection_view_focus(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("selection_view_focus") {
        return;
    }
    let probe = r#"import { View, div } from "gpui-kit";
import { focused, setShared } from "herdr";
export default class Probe extends View {
  render() {
const value = focused();
const text = JSON.stringify(value);
if (text !== this.last) {
  this.last = text;
  setShared("probe.focused", value);
}
return div();
  }
}
"#;
    let (view, cx) = open_window(cx, "selection-probe", probe, json!({
        "id": "root", "type": "row", "children": [
            {"id": "main", "type": "block", "content": {"tab": "active"}},
            {"id": "agent", "type": "block", "content": {"agent": "focused"}},
            {"id": "probe", "type": "block", "content": {"mod": "selection-probe"}}
        ],
        "floating": [{"id": "float", "content": {"terminal": "t2"}}]
    }));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
        for address in ["t1", "t2", "t3"] {
            this.live.insert(address.into(), json!({"address": address}));
        }
        this.agent = Some("t3".into());
        this.sync(window, cx);
    }));
    cx.run_until_parked();
    for (slot, col) in [("pa", 1), ("float:float", 2), ("agent", 3)] {
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.terms[slot].focus.focus(window, cx);
            let result = this.run_as("terminal.select", json!({"at": {"row": 0, "col": col}}), false, window, cx);
            assert!(result.get("error").is_none(), "{result}");
            assert_eq!(this.focused_terminal(window, cx).unwrap().address, this.terms[slot].address);
        }));
        cx.run_until_parked();
        let focused = crate::mods::shared("probe.focused").unwrap();
        assert_eq!(focused["terminal"], "t1", "logical identity stays with the model pane");
        assert_eq!(focused["selection"]["end"], json!({"row": 0, "col": col}), "{slot}: {focused}");
    }
    // Moving the keyboard alone must publish the destination's existing selection.
    for (slot, col) in [("float:float", 2), ("pa", 1), ("agent", 3)] {
        cx.update(|window, cx| view.update(cx, |this, cx| this.terms[slot].focus.focus(window, cx)));
        cx.run_until_parked();
        let focused = crate::mods::shared("probe.focused").unwrap();
        assert_eq!(focused["selection"]["end"], json!({"row": 0, "col": col}), "{slot}: {focused}");
    }
}

#[test]
fn mods_set_the_window_title() {
    in_own_process("layouts_and_overlays::window_title");
}

#[gpui::test]
fn window_title(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("window_title") {
        return;
    }
    let probe = r#"import { View, div } from "gpui-kit";
import { setWindowTitle, shared } from "herdr";

export default class Probe extends View {
  render() {
const title = shared("probe.title");
if (title !== undefined) setWindowTitle(title);
return div();
  }
}
"#;
    let layout = json!({ "id": "root", "type": "row", "children": [
        { "id": "probe", "type": "block", "content": { "mod": "title-probe" } }
    ] });
    let (_view, cx) = open_window(cx, "title-probe", probe, layout);
    let title = |value, cx: &mut gpui::VisualTestContext| {
        crate::mods::set_shared("probe.title".into(), value);
        cx.run_until_parked();
        cx.window_title()
    };
    assert_eq!(title(json!("acorn"), cx).as_deref(), Some("acorn"));
    assert_eq!(title(json!(null), cx).as_deref(), Some("Herdr2"));
}


/// What a `{"command":"tab.move","args":{"by":-1}}` key runs.
#[test]
fn tab_move_by_steps_the_active_tab() {
    in_own_process("layouts_and_overlays::tab_move_by");
}

#[gpui::test]
fn tab_move_by(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("tab_move_by") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    let order = |this: &crate::window::AppWindow|this.model.active_space().unwrap().tabs.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("space", "test", "/", crate::window::Tab::new("t1", "", "a", "term-a"));
        this.model.add_tab_unselected("space", crate::window::Tab::new("t2", "", "b", "term-b"));
        this.model.add_tab_unselected("space", crate::window::Tab::new("t3", "", "c", "term-c"));
        this.documents.entry(String::new()).or_default().available = true;
        this.sync(window, cx);
        for (by, expected) in [(1, ["t2", "t1", "t3"]), (1, ["t2", "t3", "t1"]), (1, ["t1", "t2", "t3"]), (-1, ["t2", "t3", "t1"])] {
            let out = this.run_as("tab.move", json!({ "by": by }), false, window, cx);
            assert!(out.get("error").is_none(), "{out}");
            assert_eq!(order(this), expected, "by {by}");
            assert_eq!(this.model.active_tab().unwrap().id, "t1");
        }
        let out = this.run_as("tab.move", json!({ "index": 1 }), false, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert_eq!(order(this), ["t1", "t2", "t3"]);
        for args in [json!({}), json!({ "index": 1, "by": 1 })] {
            let out = this.run_as("tab.move", args.clone(), false, window, cx);
            assert!(out.get("error").is_some(), "{args}: {out}");
            assert_eq!(order(this), ["t1", "t2", "t3"]);
        }
    });
}

#[test]
fn acp_pane_split_and_close_move_acp_agents_to_background() {
    in_own_process("layouts_and_overlays::acp_tab_and_pane_close_park");
}

#[gpui::test]
fn acp_tab_and_pane_close_park(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("acp_tab_and_pane_close_park") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    view.update_in(cx, |this, window, cx| {
        let mut tb2 = crate::window::Tab::new("tb2", "work", "pb", "term-b");
        tb2.root.split("pb", crate::window::Axis::Row, crate::window::AppWindow::acp_pane_node("acp-p1", "a1"), "row".into());
        this.model.add_space("space", "test", "/", crate::window::Tab::new("tb1", "", "pa", "term-a"));
        this.model.add_tab_unselected("space", tb2);
        this.model.add_tab_unselected("space", crate::window::Tab::with_pane("tb3", "Codex", crate::window::AppWindow::acp_pane_node("acp-p2", "a2")));
        for (addr, tab) in [("a1", "tb2"), ("a2", "tb3")] {
            this.live.insert(addr.into(), json!({
                "address": addr,
                "acp": true,
                "state": "live",
                "keep": true,
                "labels": { "herdr.space": "space", "herdr.tab": tab }
            }));
        }
        for addr in ["term-a", "term-b"] {
            this.live.insert(addr.into(), json!({ "address": addr, "state": "live" }));
        }
        this.documents.entry(String::new()).or_default().available = true;
        this.model.select_tab("tb2");
        this.model.focus_pane("pb");
        this.sync(window, cx);

        // Sub-agents spawned by a main agent (or Drove workers) do not auto-create tabs on reconcile.
        this.live.insert("a3".into(), json!({
            "address": "a3",
            "acp": true,
            "parent": "term-a",
            "state": "live",
            "labels": {}
        }));
        this.live.insert("a5".into(), json!({
            "address": "a5",
            "acp": true,
            "state": "live",
            "labels": { "drove.worker": "wrk_1" }
        }));
        this.reconcile(window, cx);
        assert!(this.model.acp_pane_of("a3").is_none());
        assert!(this.model.acp_pane_of("a5").is_none());

        // Clicking or focusing an unmounted ACP sub-agent opens ACP Peek instead of creating a tab.
        let out = this.run_as("terminal.peek", json!({ "terminal": "a3" }), false, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.acp_pane_of("a3").is_none());
        assert!(!this.changing_terminals.contains("a3"));
        assert_eq!(this.peeked_agent.as_deref(), Some("a3"));
        assert!(this.overlays.iter().any(|o| o.id == "terminal-peek"));
        this.close_overlay("terminal-peek", window, cx);
        assert!(this.peeked_agent.is_none());

        let out = this.run_as("agent.focus", json!({ "terminal": "a3" }), false, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.acp_pane_of("a3").is_none());
        assert!(!this.changing_terminals.contains("a3"));
        assert_eq!(this.peeked_agent.as_deref(), Some("a3"));
        this.close_overlay("terminal-peek", window, cx);
        this.live.remove("a3");
        this.live.remove("a5");
        this.model.select_tab("tb2");
        this.model.focus_pane("pb");

        // Moving already-mounted ACP agent a2 beside focused pane pb splits tb2 horizontally.
        assert!(this.keep_terminal("a2", "right", window, cx).is_ok());
        assert_eq!(this.model.tab_of("acp-p2").map(|t| t.id.as_str()), Some("tb2"));

        // Closing a split ACP pane parks a1 to background without killing it.
        let out = this.run_as("pane.close", json!({ "pane": "acp-p1" }), false, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.acp_pane_of("a1").is_none());
        assert!(!this.closing_terminals.contains_key("a1"));
        assert_eq!(this.live["a1"]["keep"], json!(false));
        assert_eq!(this.live["a1"]["labels"]["herdr.space"], json!(""));

        // Closing a tab containing ACP agent a2 and shell term-b parks a2 without killing a2.
        let out = this.run_as("tab.close", json!({ "id": "tb2" }), false, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.acp_pane_of("a2").is_none());
        assert!(!this.closing_terminals.contains_key("a2"));
        assert_eq!(this.live["a2"]["keep"], json!(false));
        assert_eq!(this.live["a2"]["labels"]["herdr.tab"], json!(""));

        // Externally finished ACP tab stays mounted as read-only "ended" until manually closed.
        let mut tb4 = crate::window::Tab::with_pane("tb4", "codex-arch-svg", crate::window::AppWindow::acp_pane_node("acp-p4", "a4"));
        tb4.focus("acp-p4");
        this.model.add_tab("space", tb4);
        this.checked_closed(
            this.core_generation,
            vec![(
                "acp-p4".into(),
                "a4".into(),
                Ok(json!({
                    "address": "a4",
                    "agent": "codex",
                    "name": "codex-arch-svg",
                    "state": "finished",
                    "reason": "killed"
                })),
            )],
            window,
            cx,
        );
        assert_eq!(this.model.acp_pane_of("a4").as_deref(), Some("acp-p4"));
        assert_eq!(this.ended_acp["a4"]["status"], json!("ended"));
        let out = this.run_as("tab.close", json!({ "id": "tb4" }), false, window, cx);
        assert!(out.get("error").is_none(), "{out}");
        assert!(this.model.acp_pane_of("a4").is_none());
        assert!(!this.ended_acp.contains_key("a4"));

        // ACP tab that fails during async startup (`spawn_failed`) also stays mounted in `ended_acp`
        // so the pane does not abruptly disappear and the user can read the diagnostic error.
        let mut tb5 = crate::window::Tab::with_pane("tb5", "agy", crate::window::AppWindow::acp_pane_node("acp-p5", "a5"));
        tb5.focus("acp-p5");
        this.model.add_tab("space", tb5);
        this.checked_closed(
            this.core_generation,
            vec![(
                "acp-p5".into(),
                "a5".into(),
                Ok(json!({
                    "address": "a5",
                    "agent": "antigravity",
                    "name": "agy",
                    "state": "finished",
                    "reason": "spawn_failed"
                })),
            )],
            window,
            cx,
        );
        assert_eq!(this.model.acp_pane_of("a5").as_deref(), Some("acp-p5"));
        assert_eq!(this.ended_acp["a5"]["status"], json!("ended"));
        assert_eq!(this.ended_acp["a5"]["reason"], json!("spawn_failed"));
    });
}

#[test]
fn directional_navigation_moves_zoom_and_keyboard_focus() {
    in_own_process("layouts_and_overlays::zoomed_navigation");
}

#[gpui::test]
fn zoomed_navigation(cx: &mut gpui::TestAppContext) {
    use crate::model::pane;
    use serde_json::json;
    if !running_alone("zoomed_navigation") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({
        "id": "context", "type": "block", "content": { "tab": "active" }
    }));
    let mut tab = crate::window::Tab::new("tab", "", "a", "term-a");
    tab.root.split("a", crate::window::Axis::Row, pane("b", "term-b"), "row".into());
    tab.root.split("b", crate::window::Axis::Column, pane("c", "term-c"), "column".into());
    tab.focus("c");
    tab.zoomed = Some("c".into());
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("space", "test", "/", tab);
        this.sync(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.update(cx, |this, _| {
        assert!(!this.bounds.borrow().contains_key("a"), "start without cached split bounds");
        assert!(!this.bounds.borrow().contains_key("b"));
    });
    for (direction, expected) in [("up", "b"), ("down", "c"), ("left", "a"), ("right", "c"), ("right", "c")] {
        view.update_in(cx, |this, window, cx| this.run("pane.go", json!({"direction": direction}), window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update_in(cx, |this, window, _| {
            let tab = this.model.active_tab().unwrap();
            assert_eq!(tab.zoomed.as_deref(), Some(expected), "{direction}");
            assert_eq!(tab.focused.as_deref(), Some(expected));
            assert_eq!(tab.shown().id, expected);
            assert!(this.terms[expected].focus.is_focused(window));
        });
    }
    let (left, right) = if cfg!(target_os = "macos") { ("cmd-alt-left", "cmd-alt-right") } else { ("alt-h", "alt-l") };
    cx.simulate_keystrokes(left);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.update_in(cx, |this, window, cx| {
        assert_eq!(this.model.active_tab().unwrap().zoomed.as_deref(), Some("a"));
        assert!(this.terms["a"].focus.is_focused(window));
        this.run("pane.zoom", json!({}), window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_keystrokes(right);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.update_in(cx, |this, window, _| {
        let tab = this.model.active_tab().unwrap();
        assert_eq!(tab.zoomed, None);
        assert_eq!(tab.focused.as_deref(), Some("c"));
        assert!(this.terms["c"].focus.is_focused(window));
    });
}


/// The whole path, in a real window: a layout names the toast mod, a
/// notification opens it with its props, and it can close itself (as one
/// that hands notifications to the system does). Unknown: the shipped toast.
#[test]
fn a_layout_s_toast_mod_gets_every_notification() {
    in_own_process("layouts_and_overlays::toast_window");
}

#[gpui::test]
fn toast_window(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("toast_window") {
        return;
    }
    let forward = r#"import { View, div } from "gpui-kit";
import { props, closeOverlay, shared, setShared } from "herdr";

export default class SystemToast extends View {
  render() {
const p = props();
// A real one would exec("notify-send", [p.title, p.body]) here.
setShared("toast-test.seen", [...(shared("toast-test.seen") ?? []), `${p.title}: ${p.body}`]);
closeOverlay(p.overlay);
return div();
  }
}
"#;
    let layout = json!({ "id": "root", "type": "row", "toast": "system-toast", "children": [] });
    let (view, cx) = open_window(cx, "system-toast", forward, layout);
    let notify = |cx: &mut gpui::VisualTestContext| {
        view.update_in(cx, |this, window, cx| {
            this.sync_folders(window, cx);
            let note = json!({ "kind": "toast", "notification": { "title": "Build finished", "body": "All green", "level": "success" } });
            let id = crate::mods::new_overlay_id();
            this.open_overlay(id.clone(), note, window, cx);
            (id.clone(), this.copies[&format!("overlay:{id}")].inst.name.clone())
        })
    };
    // Herdr's own notes ("Your edits are in …") may show up too.
    let shown = |id: &str, cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        view.update(cx, |this, _| this.overlays.iter().any(|o| o.id == id))
    };

    let (id, name) = notify(cx);
    assert_eq!(name, "system-toast");
    assert!(!shown(&id, cx), "the layout's mod closed the notification");
    let seen = crate::mods::shared("toast-test.seen").unwrap_or_default();
    assert!(seen.as_array().unwrap().contains(&json!("Build finished: All green")), "the mod got the notification's props: {seen}");

    view.update(cx, |this, _| this.chrome.toast = Some("no-such-mod".into()));
    let (id, name) = notify(cx);
    assert_eq!(name, "toast");
    assert!(shown(&id, cx), "an unknown mod falls back to the shipped toast, which stays");
}

#[test]
fn docking_keeps_the_layouts_notification_and_menu_mods() {
    in_own_process("layouts_and_overlays::dock_root_choices");
}

#[gpui::test]
fn dock_root_choices(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("dock_root_choices") {
        return;
    }
    let layout = json!({
        "id": "root", "type": "row", "toast": "chosen", "terminal_menu": "chosen", "children": []
    });
    let (view, cx) = open_window(cx, "chosen", "", layout);
    let check_handlers = |cx: &mut gpui::VisualTestContext| {
        view.update_in(cx, |this, window, cx| {
            let id = crate::mods::new_overlay_id();
            this.open_overlay(id.clone(), json!({
                "kind": "toast", "notification": { "title": "After docking", "body": "Still chosen" }
            }), window, cx);
            assert_eq!(this.copies[&format!("overlay:{id}")].inst.name, "chosen");
            this.close_overlay(&id, window, cx);
            this.open_menu("tab", json!({}), None, window, cx);
            let id = this.overlays.last().unwrap().id.clone();
            assert_eq!(this.copies[&format!("overlay:{id}")].inst.name, "chosen");
            this.close_overlay(&id, window, cx);
        });
    };
    check_handlers(cx);
    let folder = crate::mods::app_dir().join("mods/new-top");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("mod.json"), r#"{"place":"top"}"#).unwrap();
    std::fs::write(folder.join("main.js"), "").unwrap();
    view.update_in(cx, |this, window, cx| {
        this.sync_folders(window, cx);
        assert_eq!(this.chrome.axis(), Some(crate::layout::Axis::Column));
        assert!(this.chrome.walk().iter().any(|n| matches!(
            n.content(), Some(crate::layout::Content::Mod { name, .. }) if name == "new-top"
        )));
        this.save();
    });
    check_handlers(cx);
    view.update_in(cx, |this, window, cx| {
        this.load_layout("test");
        this.sync(window, cx);
    });
    check_handlers(cx);
}

#[test]
fn toast_is_a_root_layout_choice_that_roundtrips() {
    let mut root = crate::window::default_layout("main");
    assert_eq!(root.toast, None);
    assert!(serde_json::to_value(&root).unwrap().get("toast").is_none());
    root.toast = Some("system-toast".into());
    let restored: crate::window::Node = serde_json::from_value(serde_json::to_value(&root).unwrap()).unwrap();
    assert_eq!(restored.toast.as_deref(), Some("system-toast"));
}
