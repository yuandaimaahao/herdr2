use super::*;

#[gpui::test]
fn brand_leaves_room_for_macos_traffic_lights_only_outside_full_screen(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (fullscreen, inset) in [(false, true), (true, false)] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert(
            "window".into(),
            json!({"platform":"macos","titlebar":"none","fullscreen":fullscreen,"buttons":false}),
        );
        let tree =
            describe_with_values(cx, &staged, "mods/workspace-chrome", values, None).unwrap();
        let root = tree.lines().next().unwrap();
        assert_eq!(
            root.contains(".pl[Number(76.0)]"),
            inset,
            "fullscreen={fullscreen}: {tree}"
        );
    }
}

#[gpui::test]
fn tabs_leave_room_for_macos_traffic_lights(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (platform, titlebar, fullscreen, width, lights, zoom, expected) in [
        ("macos", "none", false, 44, true, 1.0, 32),
        ("macos", "none", false, 44, true, 0.5, 108),
        ("macos", "none", false, 44, true, 2.0, 10),
        ("macos", "none", false, 60, true, 1.0, 16),
        ("macos", "none", false, 76, true, 1.0, 10),
        ("macos", "none", false, 268, true, 1.0, 10),
        ("macos", "none", true, 44, true, 1.0, 10),
        ("macos", "system", false, 44, true, 1.0, 10),
        ("macos", "none", false, 44, false, 1.0, 10),
        ("linux", "none", false, 44, true, 1.0, 10),
        ("windows", "none", false, 44, true, 1.0, 10),
    ] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("window".into(), json!({"platform":platform,"titlebar":titlebar,"fullscreen":fullscreen,"buttons":false}));
        values.get_mut("settings").unwrap()["zoom"] = json!(zoom);
        let layout = values.get_mut("layout").unwrap();
        layout["children"][0]["size"]["px"] = json!(width);
        if !lights {
            layout.as_object_mut().unwrap().remove("traffic_lights");
        }
        let tree = describe_with_values(cx, &staged, "mods/tabs", values, None).unwrap();
        let root = tree.lines().next().unwrap();
        assert!(
            root.contains(&format!(".pl[Number({expected}.0)]")),
            "{platform}/{titlebar}/{fullscreen}/{width}/{lights}: {tree}"
        );
        assert!(
            tree.contains("tab-tab1"),
            "first tab must remain visible: {tree}"
        );
    }
}

#[gpui::test]
fn windows_tab_buttons_use_matching_vector_icons(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for platform in ["windows", "linux"] {
        for maximized in [false, true] {
            let mut values = fixture(true, props(), updates("current", "current"));
            values.insert(
                "window".into(),
                json!({"platform":platform,"buttons":true,"maximized":maximized}),
            );
            let tree = describe_with_values(cx, &staged, "mods/tabs", values, None).unwrap();
            if platform == "windows" {
                for icon in [
                    "win-min.svg",
                    if maximized {
                        "win-restore.svg"
                    } else {
                        "win-max.svg"
                    },
                    "win-close.svg",
                ] {
                    assert!(tree.contains(icon), "missing {icon}: {tree}");
                }
            } else {
                assert!(!tree.contains("mods/tabs/win-"), "{tree}");
                assert!(tree.contains("mods/pane/close.svg"), "{tree}");
            }
        }
    }
}

#[gpui::test]
fn font_pickers_contain_scroll_on_the_wrapper(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for which in ["font", "ui_font"] {
        let mut p = props();
        p["section"] = json!("look");
        let tree = describe(
            cx,
            &staged,
            "frame/settings",
            true,
            p,
            updates("current", "current"),
            Some(&format!("this.picking = '{which}';")),
        )
        .unwrap();
        let scroll = tree
            .lines()
            .find(|line| line.contains(&format!("st-fl-{which}")))
            .unwrap();
        assert!(scroll.contains("overflow_y_scrollbar"), "{tree}");
        assert!(
            !scroll.contains("on_scroll_wheel"),
            "the native scroller must receive the event: {tree}"
        );
        assert_eq!(
            tree.matches("on_scroll_wheel").count(),
            1,
            "the wrapper must stop scroll chaining: {tree}"
        );
    }
}


#[gpui::test]
fn a_mod_hears_a_pinch_only_over_its_element(cx: &mut TestAppContext) {
    use gpui::{Modifiers, PinchEvent, TouchPhase, VisualTestContext, point, px};

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    std::fs::write(staged.0.join("main.js"), r#"
import { View, div } from "gpui-kit";
import { v_flex } from "gpui-base";
export default class Demo extends View {
  init() { this.log = []; }
  render() {
    return v_flex().w(300).h(200)
      .child(div().w(100).h(50).on_pinch((event, cx) => {
        this.log.push(`${event.delta}:${event.touch_phase}:${event.local_position.x}:${event.modifiers.platform}`);
        cx.notify();
      }))
      .child(div().child(`log=${this.log.join(" ")}`));
  }
}
"#).unwrap();
    let runtime = staged.runtime();
    let window =
        cx.add_window(|window, cx| RootedView(runtime.try_load(&staged.0, window, cx).unwrap()));
    let mut context = VisualTestContext::from_window(window.into(), cx);
    context.update(|window, cx| window.draw(cx).clear(cx));
    let view: gpui::Entity<gpui_shell::ScriptView> = window
        .root(&mut context)
        .unwrap()
        .read_with(&context, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        });

    let pinch = |x: f32, delta: f32, phase: TouchPhase, platform: bool| PinchEvent {
        position: point(px(x), px(20.)),
        delta,
        modifiers: Modifiers {
            platform,
            ..Modifiers::default()
        },
        phase,
    };
    // A hitbox counts as hovered only once the last input is the pointer.
    context.simulate_mouse_move(point(px(20.), px(20.)), None, Modifiers::default());
    context.simulate_event(pinch(20., 0.5, TouchPhase::Moved, true));
    // Outside the element: GPUI only calls the listener on its hitbox.
    context.simulate_event(pinch(250., 0.25, TouchPhase::Moved, false));
    context.simulate_event(pinch(30., -0.25, TouchPhase::Ended, false));
    context.run_until_parked();
    context.update(|window, cx| window.draw(cx).clear(cx));

    let tree = context.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        tree.contains("log=0.5:moved:20:true -0.25:ended:30:false"),
        "{tree}"
    );
}

#[gpui::test]
fn long_theme_names_stay_inside_their_card(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "catppuccin-macchiato";
    let mut p = props();
    p["section"] = json!("look");
    let mut values = fixture(true, p, updates("current", "current"));
    let theme = values["theme"].clone();
    values.insert(
        "themes".into(),
        json!([{ "name": long, "light": false, "colors": theme }]),
    );
    let mut settings = values["settings"].clone();
    settings["theme_dark"] = json!(long);
    values.insert("settings".into(), settings);
    let tree = describe_with_values(cx, &staged, "frame/settings", values, None).unwrap();
    let lines: Vec<&str> = tree.lines().collect();
    let card = lines
        .iter()
        .position(|l| l.contains(&format!("st-t-{long}")))
        .unwrap();
    let row = lines[card..]
        .iter()
        .find(|l| l.trim_start().starts_with("h_flex") && l.contains("min_w"))
        .unwrap();
    assert!(
        row.contains(".w_full"),
        "the name row must fill the card: {row}"
    );
    assert!(
        row.contains(".min_w[Number(0.0)]"),
        "the name row must be allowed to shrink: {row}"
    );
    let name = lines[card..]
        .iter()
        .find(|l| l.contains("truncate"))
        .unwrap();
    assert!(
        name.contains(":tooltip[Str(\"catppuccin macchiato\")]"),
        "a cut name needs its full text on hover: {name}"
    );
    let check = lines[card..]
        .iter()
        .find(|l| l.contains("check.svg"))
        .unwrap();
    assert!(
        check.contains(".flex_none"),
        "the selected check must not shrink: {check}"
    );
}

#[gpui::test]
fn confirm_dialog_background_follows_the_frame_corners(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p["title"] = json!("Close space?");
    p["detail"] = json!("Worktree warning");
    p["items"] = json!([
        {
            "address": "wsl/a2",
            "name": "fork-one",
            "branch": "herdr/fork-fk1",
            "path": "/home/u/.local/state/herdr2/worktrees/forks/repo-fk1",
            "space_name": "repo-fk1",
            "live": true
        },
        {
            "address": "wsl/a3",
            "name": "fork-two",
            "branch": "herdr/fork-fk2",
            "path": "/home/u/.local/state/herdr2/worktrees/forks/repo-fk2",
            "space_name": "repo-fk2",
            "live": false
        }
    ]);
    p["command"] = json!({"name": "agent.empty_trash", "args": {"confirmed": true}});
    let tree = describe(
        cx,
        &staged,
        "mods/confirm",
        true,
        p,
        updates("current", "current"),
        None,
    )
    .unwrap();
    let root = tree
        .lines()
        .find(|l| l.contains(":id[Str(\"confirm\")]"))
        .unwrap();
    assert!(
        root.contains(".rounded[Number(8.0)]"),
        "the dialog background must follow the frame's corners: {root}"
    );
    assert!(
        !root.contains(".size_full"),
        "fit-content confirm dialog must not use size_full: {root}"
    );
    let detail = tree
        .lines()
        .find(|l| l.contains(":id[Str(\"confirm-detail\")]"))
        .unwrap();
    assert!(
        !detail.contains(".overflow_y_scrollbar"),
        "fit-content detail must not collapse via flex_1 scroll container: {detail}"
    );
    assert!(
        tree.contains("fork-one"),
        "confirm dialog must render first forked agent name: {tree}"
    );
    assert!(
        tree.contains("WT · herdr/fork-fk1"),
        "confirm dialog must render first branch badge: {tree}"
    );
    assert!(
        tree.contains("/home/u/.local/state/herdr2/worktrees/forks/repo-fk1"),
        "confirm dialog must render first path: {tree}"
    );
    assert!(
        tree.contains("fork-two"),
        "confirm dialog must render second forked agent name: {tree}"
    );
    assert!(
        tree.contains("WT · herdr/fork-fk2"),
        "confirm dialog must render second branch badge: {tree}"
    );
    assert!(
        tree.contains("/home/u/.local/state/herdr2/worktrees/forks/repo-fk2"),
        "confirm dialog must render second path: {tree}"
    );
}

#[gpui::test]
fn pane_header_divider_faces_the_terminal(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (position, reveal) in [
        ("bottom", "always"),
        ("top", "always"),
        ("", "always"),
        ("bottom", "hover"),
        ("top", "hover"),
    ] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("layout".into(), json!({
            "id": "root", "type": "column", "children": [
                {"id": "hidden", "type": "block", "hidden": true,
                 "content": {"tab": "active", "pane": {"header": {"position": "bottom"}}}},
                {"id": "stack", "type": "stack", "active": "shown", "children": [
                    {"id": "inactive", "type": "block",
                     "content": {"tab": "active", "pane": {"header": {"position": "bottom"}}}},
                    {"id": "shown", "type": "block",
                     "content": {"tab": "active", "pane": {"header": {"position": position, "reveal": reveal}}}}
                ]}
            ]
        }));
        if position.is_empty() {
            values.get_mut("layout").unwrap()["children"][1]["children"][1]["content"]["pane"]["header"].as_object_mut().unwrap().remove("position");
        }
        let tree = describe_with_values(cx, &staged, "mods/pane", values, None).unwrap();
        let head = tree.lines().find(|l| l.contains("pane-head-")).unwrap();
        let (edge, outside) = if position == "bottom" {
            ("t", "b")
        } else {
            ("b", "t")
        };
        assert!(
            head.contains(&format!(".border_{edge}[Number(1.0)]")),
            "{position}: {head}"
        );
        assert!(
            !head.contains(&format!(".border_{outside}[")),
            "{position}: {head}"
        );
    }
}

#[gpui::test]
fn layout_previews_stay_inside_their_cards(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p["section"] = json!("look");
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("layouts".into(), json!(["main"]));
    let tree = describe_with_values(
        cx,
        &staged,
        "frame/settings",
        values,
        Some("this.previews = { main: 'layouts/portrait.png' }; this.previewsOf = 'main';"),
    )
    .unwrap();
    let lines: Vec<&str> = tree.lines().collect();
    let image = lines
        .iter()
        .position(|l| l.contains("layouts/portrait.png"))
        .unwrap();
    assert!(
        lines[image].contains(".h[Number(62.0)]"),
        "a preview keeps the card's height: {}",
        lines[image]
    );
    assert!(
        lines[image - 1].contains(".overflow_hidden"),
        "a preview cannot spill out of its card: {}",
        lines[image - 1]
    );
}

#[gpui::test]
fn check_materializes_retained_elements_in_a_rendered_view(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for body in [
        "v_flex().h(400).child(v_virtual_list('rows', 0, 28, (i) => 'a', () => { throw new Error('deferred rows ran'); }))",
        "v_flex().h(400).child(v_virtual_list('rows', 1, 28, (i) => 'a', () => { throw new Error('deferred rows ran'); }))",
        "div().w(100).h(50).left(10).transition('left', 200)",
        "div().w(100).h(50).transition('width', 200)",
        "div().w(100).h(50).left(10).spring('left')",
        "div().opacity(0.5).transition('opacity', 200)",
    ] {
        std::fs::write(staged.0.join("main.js"), format!(
            "import {{ View, div }} from 'gpui-kit'; import {{ v_flex, v_virtual_list }} from 'gpui-base'; export default class Demo extends View {{ render() {{ return {body}; }} }}"
        )).unwrap();
        let runtime = staged.runtime();
        let window = cx.add_window(|_, _| Empty);
        let description = window
            .update(cx, |_, window, cx| runtime.check(&staged.0, window, cx))
            .unwrap()
            .unwrap();
        assert!(!description.is_empty(), "{body}");
        gpui::AnyWindowHandle::from(window)
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[gpui::test]
fn long_space_names_use_the_sidebar_width(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let name = "quarterly infrastructure cost review";
    let mut values = fixture(true, props(), updates("current", "current"));
    let spaces = values.get_mut("spaces").unwrap().as_array_mut().unwrap();
    spaces[0]["name"] = json!(name);
    // A worktree of the first space's repo, drawn nested under it.
    spaces.insert(1, json!({"id":"s3","index":2,"name":"portal rewrite","folder":"/fixture/portal","machine":null,"branch":null,"active":false,"status":"idle","tabs":[]}));
    // The remote space is on main in a repo named after it: its tail has nothing to show.
    let git = "this.git[JSON.stringify([null, '/fixture/project'])] = { name: 'herdr', branch: 'feature/rate-limiting', ahead: 0, behind: 0, repo: JSON.stringify([null, '/fixture/project/.git']), linked: false };
        this.git[JSON.stringify([null, '/fixture/portal'])] = { name: 'herdr', branch: 'portal-rewrite', ahead: 0, behind: 0, repo: JSON.stringify([null, '/fixture/project/.git']), linked: true };
        this.git[JSON.stringify(['remote', '/remote/project'])] = { name: 'remote', branch: 'main', ahead: 0, behind: 0, repo: JSON.stringify(['remote', '/remote/project/.git']), linked: false };";
    let tree = describe_with_values(cx, &staged, "mods/spaces", values, Some(git)).unwrap();
    let lines: Vec<&str> = tree.lines().collect();
    let text = lines
        .iter()
        .position(|l| l.contains(&format!("text {name:?}")))
        .unwrap();
    let label = lines[text - 1];
    assert!(
        !label.contains(".max_w"),
        "a wider sidebar must show more of the name: {label}"
    );
    assert!(
        !label.contains(".flex_shrink[Number(0.0)]"),
        "the name must give way when the row is full: {label}"
    );
    assert!(
        label.contains(".min_w[Number(48.0)]"),
        "the name shrinks, but a short one stays readable: {label}"
    );
    let tail = lines[text + 1..]
        .iter()
        .find(|l| l.contains(".justify_end"))
        .unwrap();
    assert!(
        tail.contains(".flex_auto") && !tail.contains(".flex_1"),
        "the git tail must start from its text's width, so both sides give way in proportion: {tail}"
    );
    assert!(
        tail.contains(".min_w[Number(48.0)]"),
        "the git tail shrinks, but a short one stays readable: {tail}"
    );
    let remote = lines
        .iter()
        .position(|l| l.contains("text \"Remote\""))
        .unwrap();
    let empty = lines[remote + 1..]
        .iter()
        .find(|l| l.contains(".justify_end"))
        .unwrap();
    assert!(
        empty.contains(".min_w[Number(0.0)]"),
        "an empty git tail must not take room from the name: {empty}"
    );
    let icon = lines
        .iter()
        .find(|l| l.contains("branch.svg"))
        .expect("the worktree space is nested");
    assert!(
        icon.contains(".flex_none"),
        "a worktree's icon keeps its size while the name gives way: {icon}"
    );
}

#[gpui::test]
fn rebuilt_machine_offers_connect_only_for_identity_mismatch(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (state, why, offered) in [
        (
            "unreachable",
            "a different core answers there (\"new-id\")",
            true,
        ),
        ("unreachable", "connection refused", false),
        ("unreachable", "a different core answers there", false),
        (
            "connected",
            "a different core answers there (\"new-id\")",
            false,
        ),
    ] {
        let setup = format!(
            "this.machines = [{{name:'cloud', state:{}, why:{}, target:'host'}}]; this.folded.add('cloud');",
            json!(state),
            json!(why)
        );
        let tree = describe(
            cx,
            &staged,
            "mods/spaces",
            false,
            props(),
            updates("current", "current"),
            Some(&setup),
        )
        .unwrap();
        assert_eq!(
            tree.contains("machine-connect-cloud"),
            offered,
            "{state}/{why}: {tree}"
        );
        assert_eq!(tree.contains("rebuilt ·"), offered, "{tree}");
        assert_eq!(
            tree.contains("This machine was rebuilt or replaced. Click to connect to the new one."),
            offered,
            "{tree}"
        );
        assert!(
            !tree.contains("machine-reconnect-"),
            "reconnect belongs in the machine row: {tree}"
        );
    }
}

#[gpui::test]
fn machine_logout_warning_tracks_current_remote_state(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for state in ["false", "true", "null", "undefined"] {
        let setup = format!(
            "this.hosts = []; this.added = [{{name:'cloud', target:'host', keeps_running_after_logout:{state}, logout_linger_user:'-alice'}}];"
        );
        let tree = describe(
            cx,
            &staged,
            "mods/machine-add",
            false,
            props(),
            updates("current", "current"),
            Some(&setup),
        )
        .unwrap();
        assert_eq!(
            tree.contains("Agents on cloud stop when you disconnect"),
            state == "false",
            "{tree}"
        );
        assert_eq!(
            tree.contains("ma-logout-copy-cloud"),
            state == "false",
            "{tree}"
        );
        if state == "false" {
            assert!(
                tree.contains("sudo loginctl enable-linger -- -alice"),
                "{tree}"
            );
        }
        let setup = format!(
            "this.machines = [{{name:'cloud', target:'host', state:'connected', keeps_running_after_logout:{state}}}];"
        );
        let tree = describe(
            cx,
            &staged,
            "mods/spaces",
            false,
            props(),
            updates("current", "current"),
            Some(&setup),
        )
        .unwrap();
        assert_eq!(
            tree.contains("machine-logout-cloud"),
            state == "false",
            "{tree}"
        );
    }
}

#[gpui::test]
fn machine_picker_keeps_long_lists_scrollable(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tree = describe(
        cx,
        &staged,
        "mods/machine-add",
        false,
        props(),
        updates("current", "current"),
        Some(
            "this.hosts = Array.from({length: 30}, (_, i) => ({alias: `host-${i}`, aliases: []}));",
        ),
    )
    .unwrap();
    let scroll = tree.lines().find(|line| line.contains("ma-hosts")).unwrap();
    assert!(
        scroll.contains("overflow_y_scroll") && !scroll.contains("overflow_y_scrollbar"),
        "{tree}"
    );
    assert!(scroll.contains(".min_h[Number(0.0)]"), "{tree}");
    assert!(tree.contains("ma-row-host-29"), "{tree}");
    assert_eq!(
        tree.matches(".flex_none").count(),
        60,
        "rows must not shrink into the viewport: {tree}"
    );
}

#[gpui::test]
fn machine_add_needing_input_keeps_the_picker_and_shows_instructions(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = Policy::new()
        .with_host_module(module(
            fixture(false, props(), updates("current", "current")),
            calls.clone(),
        ))
        .unwrap();
    let root = staged.wrapper(
        "mods/machine-add",
        "this.typed = 'host'; this.add('host', cx);",
    );
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| {
            DescriptionSession::load(
                staged.runtime(),
                root,
                policy,
                window,
                cx,
            )
            .unwrap()
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            let tree = session.describe(window, cx).unwrap();
            assert!(tree.contains("machine-add"), "{tree}");
            assert!(tree.contains("ma-message-host"), "{tree}");
            assert!(tree.contains("h2 machine add --install host"), "{tree}");
            window.remove_window();
        })
        .unwrap();
    let calls = calls.borrow();
    assert!(calls.unexpected.is_empty(), "{:?}", calls.unexpected);
    assert!(
        !calls
            .effects
            .iter()
            .any(|(name, _)| name == "openOverlay" || name == "closeOverlay"),
        "the picker stays open without a setup dialog"
    );
}

#[gpui::test]
fn option_key_settings_are_only_shown_on_macos(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for platform in ["linux", "windows", "macos"] {
        let mut p = props();
        p["section"] = json!("keyboard");
        let mut values = fixture(true, p, updates("current", "current"));
        values.insert("window".into(), json!({"platform":platform}));
        let tree = describe_with_values(cx, &staged, "frame/settings", values, None).unwrap();
        for value in ["auto", "on", "off", "left", "right"] {
            assert_eq!(
                tree.contains(&format!("st-option-{value}")),
                platform == "macos",
                "{platform}: {tree}"
            );
        }
        assert!(
            tree.contains("st-s-keyboard"),
            "Shortcuts section must be visible on {platform}: {tree}"
        );
        assert!(
            tree.contains("st-shortcuts"),
            "Shortcuts editor must render on {platform}: {tree}"
        );
        assert!(
            tree.contains("st-key-global-prompt.polish"),
            "AI prompt polish shortcut row missing on {platform}: {tree}"
        );
        assert!(
            tree.contains("st-key-global-prompt.polish_undo"),
            "Undo AI polish shortcut row missing on {platform}: {tree}"
        );
        assert!(
            tree.contains("st-key-global-tab.new"),
            "New tab shortcut row missing on {platform}: {tree}"
        );
        assert!(
            tree.contains("st-key-global-terminal.open"),
            "New terminal shortcut row missing on {platform}: {tree}"
        );
        assert!(
            tree.contains("st-key-global-mod.open:flash-note"),
            "Flash note shortcut row missing on {platform}: {tree}"
        );
        assert!(
            tree.contains("st-keys-reset-all"),
            "Reset all shortcuts button missing on {platform}: {tree}"
        );
    }
}

#[gpui::test]
fn settings_sections_and_updates(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for section in [
        "look", "keyboard", "machines", "ai", "drove", "alerts", "updates",
    ] {
        let mut p = props();
        p["section"] = json!(section);
        let tree = describe(
            cx,
            &staged,
            "frame/settings",
            true,
            p,
            updates("current", "current"),
            None,
        )
        .unwrap();
        assert!(
            !tree.contains("st-s-privacy") && !tree.contains("st-telemetry"),
            "upstream telemetry privacy tab must stay removed in {section}: {tree}"
        );
        assert!(
            tree.contains("st-s-updates"),
            "self-hosted updates tab should render in {section}: {tree}"
        );
    }
    let mut p = props();
    p["section"] = json!("updates");
    let mut up_state = updates("ready", "ready");
    up_state["last_error"] = json!("curl: (7) Failed to connect");
    up_state["machines"] = json!([
        {"name":"linux-ok","target":"dev@10.0.0.1","version":"0.1.6","state":"connected","raw_state":"connected","why":null,"ready":null,"needs_update":false,"unreachable":false,"updating":false,"error":null},
        {"name":"linux-down","target":"dev@10.0.0.2","version":"0.1.4","state":"needs_update","raw_state":"unreachable","why":"ssh timed out","ready":"0.1.6","needs_update":true,"unreachable":true,"updating":false,"error":null}
    ]);
    let up = describe(cx, &staged, "frame/settings", true, p, up_state, None).unwrap();
    assert!(
        up.contains("st-check-updates")
            && up.contains("st-ai-update")
            && up.contains("st-ai-update-retry")
            && up.contains("st-releases-url")
            && up.contains("st-update-hosts")
            && up.contains("st-update-host-local")
            && up.contains("st-update-host-linux-ok")
            && up.contains("st-update-host-linux-down")
            && up.contains("needs_update")
            && !up.contains("st-ui-mode-auto")
            && !up.contains("st-gh-releases-url"),
        "updates section should render check button, AI update buttons, URL input, and local/remote host versions with needs_update: {up}"
    );
    let mut p = props();
    p["section"] = json!("privacy");
    let fallback = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        p,
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(
        !fallback.contains("st-s-privacy") && !fallback.contains("st-telemetry"),
        "removed privacy section must fall back cleanly: {fallback}"
    );
}

#[gpui::test]
fn animated_images_advance_with_explicit_and_implicit_ids(cx: &mut TestAppContext) {
    use gpui::{
        Styled as _,
        http_client::{AsyncBody, FakeHttpClient, Response},
    };
    use image::{Delay, Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};
    use std::{sync::Arc, time::Duration};

    cx.update(gpui_shell::init);
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
            encoder
                .encode_frame(Frame::from_parts(
                    RgbaImage::from_pixel(2, 2, Rgba(color)),
                    0,
                    0,
                    Delay::from_numer_denom_ms(20, 1),
                ))
                .unwrap();
        }
    }
    let (ready, waiting) = async_channel::unbounded::<()>();
    let client = FakeHttpClient::create(move |_| {
        let bytes = bytes.clone();
        let waiting = waiting.clone();
        async move {
            waiting.recv().await.unwrap();
            Ok(Response::builder()
                .status(200)
                .body(AsyncBody::from(bytes))
                .unwrap())
        }
    });
    cx.update(|cx| cx.set_http_client(client));
    let staged = Staged::new();
    for explicit in [false, true] {
        let runtime = staged.runtime();
        let url = format!("https://images.example/animation-{explicit}.gif");
        let source = format!(
            "import {{ View, image }} from 'gpui-kit'; export default class Demo extends View {{ render() {{ return image('{url}'){}.size(20); }} }}",
            if explicit { ".id('clip')" } else { "" }
        );
        std::fs::write(staged.0.join("main.js"), source).unwrap();
        let context = cx.add_empty_window();
        let view = context.update(|window, cx| {
            let root = runtime.try_load(&staged.0, window, cx).unwrap();
            root.read(cx).content().clone()
        });
        struct AnimationRoot(gpui::AnyView);
        impl gpui::Render for AnimationRoot {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                self.0
                    .clone()
                    .cached(gpui::StyleRefinement::default().size_full())
            }
        }
        // Load while inactive, then tick frames explicitly so the executor can park.
        context.deactivate_window();
        let root = context
            .update(|window, cx| window.replace_root(cx, |_, _| AnimationRoot(view.clone())));
        context.run_until_parked();
        // A cached subtree must keep its pending load across an unrelated parent draw.
        context.update(|_, cx| root.update(cx, |_, cx| cx.notify()));
        context.run_until_parked();
        ready.try_send(()).unwrap();
        context.run_until_parked();
        let resource = gpui::Resource::Uri(url.into());
        let still: Arc<gpui::RenderImage> = context.update(|_, cx| {
            cx.fetch_asset::<gpui::ImgResourceLoader>(&resource)
                .unwrap()
                .unwrap()
        });
        assert_eq!(still.frame_count(), 1);
        let data = context
            .update(|window, _| {
                window
                    .displayed_images()
                    .into_iter()
                    .find(|image| image.frame_count() == 2)
            })
            .unwrap();
        assert_eq!(
            data.as_bytes(0).unwrap().as_ptr(),
            still.as_bytes(0).unwrap().as_ptr()
        );
        context.update(|window, cx| {
            window.replace_root(cx, |_, _| Empty);
            window.activate_window();
        });
        context.run_until_parked();
        context.update(|window, cx| {
            window.replace_root(cx, |_, _| AnimationRoot(view.clone()));
        });
        let draw = |context: &mut gpui::VisualTestContext| {
            context.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        };
        draw(context);
        assert!(context.update(|window, _| window.is_window_active()));
        assert_eq!(data.frame_count(), 2);
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 0)));
        assert!(!context.update(|window, _| window.has_image_frame_atlas_entry(&data, 1)));
        // GPUI's image clock is wall time, not the test executor's clock.
        std::thread::sleep(Duration::from_millis(25));
        draw(context);
        assert!(
            context.update(|window, _| window.has_image_frame_atlas_entry(&data, 1)),
            "the next animation frame must paint (explicit id: {explicit})"
        );
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 0)));
        std::thread::sleep(Duration::from_millis(25));
        draw(context);
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 0)));
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 1)));
        context.update(|window, cx| {
            window.replace_root(cx, |_, _| Empty);
        });
        context.deactivate_window();
    }
}

#[gpui::test]
fn local_state_and_overlay_initial_descriptions(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let start = Instant::now();
    let staged = Staged::new();
    for page in 1..=5 {
        let tree = describe(
            cx,
            &staged,
            "frame/welcome",
            true,
            props(),
            updates("current", "current"),
            Some(&format!("this.page = {page};")),
        )
        .unwrap();
        let expected = [
            "Terminals and agents that stay alive in the background",
            "Choose your panels",
            "Core AI & other machines",
            "Detect agents & configure ACP",
            "Make it yours & h2 CLI",
        ][page - 1];
        assert!(tree.contains(expected), "welcome page {page}: {tree}");
        assert!(
            tree.contains("Welcome to Herdr2"),
            "welcome header on page {page}: {tree}"
        );
        if page == 3 {
            assert!(
                tree.contains("DeepSeek Official"),
                "welcome page 3 DeepSeek provider: {tree}"
            );
            assert!(
                tree.contains("Custom (OpenAI / Claude)"),
                "welcome page 3 Custom OpenAI/Claude provider: {tree}"
            );
            assert!(
                tree.contains("Fetch Models"),
                "welcome page 3 Fetch Models button: {tree}"
            );
            assert!(tree.contains("Skip"), "welcome page 3 Skip button: {tree}");
            assert!(
                !tree.contains("deepseek-reasoner"),
                "welcome page 3 must not hardcode deepseek-reasoner chip: {tree}"
            );
            assert!(
                !tree.contains("deepseek-chat"),
                "welcome page 3 must not default model to deepseek-chat: {tree}"
            );
        }
        if page == 4 {
            assert!(
                tree.contains("w-agents-card"),
                "welcome page 4 Agents & ACP detection card: {tree}"
            );
            assert!(
                tree.contains("w-acp-config-card"),
                "welcome page 4 ACP configuration card: {tree}"
            );
            assert!(
                tree.contains("Auto-install managed ACP adapters"),
                "welcome page 4 auto-install option: {tree}"
            );
            assert!(
                tree.contains("Default ACP permissions"),
                "welcome page 4 default permissions option: {tree}"
            );
            assert!(
                tree.contains("Auto-inject herdr2 MCP server"),
                "welcome page 4 inject-mcp option: {tree}"
            );
        }
    }
    let zh_tree = describe(
        cx,
        &staged,
        "frame/welcome",
        true,
        props(),
        updates("current", "current"),
        Some("this.languageOverride = 'zh-CN'; this.page = 1;"),
    )
    .unwrap();
    assert!(
        zh_tree.contains("欢迎使用 Herdr2"),
        "welcome zh-CN header: {zh_tree}"
    );
    assert!(
        zh_tree.contains("真终端与无头智能体，关闭窗口也在后台运行"),
        "welcome zh-CN hero: {zh_tree}"
    );
    for query in ["settings", "no-such-command"] {
        let tree = describe(
            cx,
            &staged,
            "frame/palette",
            true,
            props(),
            updates("current", "current"),
            Some(&format!("this.query = {query:?};")),
        )
        .unwrap();
        // The query sits in a native text field; what the list shows tells it apart.
        let expected = if query == "settings" {
            "Settings"
        } else {
            "Nothing matches"
        };
        assert!(tree.contains(expected), "palette query {query}: {tree}");
    }
    // Reviewed overlay contract table, not extracted from arbitrary JS call sites.
    let scenarios = [
        (
            "mods/menu",
            json!({"tab":"pane","target":{"pane":"p1","terminal":"t1"}}),
        ),
        (
            "mods/menu",
            json!({"tab":"tab","target":{"id":"tab1","space":"s1"}}),
        ),
        ("mods/menu", json!({"tab":"space","target":{"id":"s1"}})),
        ("mods/prompt", json!({"machines":true})),
        (
            "mods/confirm",
            json!({"title":"Close space?","command":{"name":"space.close","args":{"id":"s1"}}}),
        ),
        (
            "mods/toast",
            json!({"title":"Done","body":"Build complete","level":"success","action":{"name":"app.help"}}),
        ),
        ("mods/peek", json!({"terminal":"t1"})),
        ("mods/peek", json!({"terminal":"missing"})),
        ("mods/worktree", json!({"space":"s1","action":"new"})),
        ("mods/worktree", json!({"space":"s1","action":"remove"})),
    ];
    let entries = staged.entries();
    for (entry, patch) in scenarios {
        assert!(
            entries.iter().any(|e| e == entry),
            "orphan scenario: {entry}"
        );
        let mut p = props();
        p.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        describe(
            cx,
            &staged,
            entry,
            true,
            p,
            updates("current", "current"),
            None,
        )
        .unwrap();
    }
    let mut wt_remove_props = props();
    wt_remove_props.as_object_mut().unwrap().extend(
        json!({"space":"s1","action":"remove"})
            .as_object()
            .unwrap()
            .clone(),
    );
    let wt_remove_tree = describe(
        cx,
        &staged,
        "mods/worktree",
        true,
        wt_remove_props,
        updates("current", "current"),
        Some(
            "this.repo = { top: '/home/u/.herdr/worktrees/repo/feat-demo', main: '/home/u/repo', name: 'repo', linked: true }; this.branch = 'feat/demo'; this.branchUnmerged = true; this.deleteBranch = true;",
        ),
    )
    .unwrap();
    assert!(
        wt_remove_tree.contains("Also delete local branch")
            && wt_remove_tree.contains("feat/demo")
            && wt_remove_tree.contains("Unmerged"),
        "worktree remove dialog must render branch deletion toggle: {wt_remove_tree}"
    );
    eprintln!(
        "18 local-state/overlay cases, each twice: {:?}",
        start.elapsed()
    );
}

#[gpui::test]
fn duplicate_element_negative_control(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let dir = staged.0.join("negative");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("main.js"), "import { View, div } from 'gpui-kit'; export default class Bad extends View { render() { const child = div().child('reused'); return div().child(div().child(child)).child(div().child(child)); } }").unwrap();
    let error = describe(
        cx,
        &staged,
        "negative",
        false,
        props(),
        updates("current", "current"),
        None,
    )
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("already added to a parent"),
        "{error:#}"
    );
}

#[test]
fn shipped_layouts_and_keys() {
    let staged = Staged::new();
    let mods: BTreeSet<_> = staged
        .entries()
        .into_iter()
        .filter_map(|p| p.strip_prefix("mods/").map(str::to_owned))
        .collect();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("defaults/layouts");
    let mut layouts = BTreeSet::new();
    fn references(v: &Value, mods: &BTreeSet<String>) {
        match v {
            Value::Object(o) => {
                if let Some(Value::String(name)) = o.get("mod") {
                    assert!(mods.contains(name), "unknown layout mod {name}");
                }
                for v in o.values() {
                    references(v, mods);
                }
            }
            Value::Array(a) => {
                for v in a {
                    references(v, mods);
                }
            }
            _ => {}
        }
    }
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str::<Node>(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        references(&serde_json::from_str::<Value>(&text).unwrap(), &mods);
        layouts.insert(path.file_stem().unwrap().to_str().unwrap().to_owned());
    }
    assert_eq!(
        layouts,
        crate::window::shipped_layouts()
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
    let mod_commands = ["ribbon.next"];
    for text in [
        include_str!("../../../defaults/keys.json"),
        include_str!("../../../defaults/keys.macos.json"),
    ] {
        crate::keys::parse(text).unwrap();
        let sections: BTreeMap<String, BTreeMap<String, String>> =
            serde_json::from_str(text).unwrap();
        for bindings in sections.values() {
            for action in bindings.values() {
                let name = action.split(':').next().unwrap();
                if let Some(command) = crate::commands::find(name) {
                    let args = match action.split_once(':') {
                        Some((_, value)) => {
                            assert!(
                                !command.args.is_empty(),
                                "unexpected shipped key argument {action}"
                            );
                            crate::commands::shorthand(command, value)
                        }
                        None => Value::Null,
                    };
                    crate::commands::validate_args(command, &args).unwrap();
                    assert!(
                        crate::commands::missing(command, &args).is_none(),
                        "missing shipped key argument {action}"
                    );
                }
                assert!(
                    action == "terminal"
                        || action.starts_with("send:")
                        || crate::commands::COMMANDS.iter().any(|c| c.name == name)
                        || (mod_commands.contains(&name)
                            && mods.contains(name.split('.').next().unwrap())),
                    "unknown shipped key action {action}"
                );
            }
        }
    }
}

#[gpui::test]
fn picker_scrolls_the_selection_into_view(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, props(), updates("current", "current"));
    let tabs: Vec<Value> = (1..=12)
        .map(|i| json!({"id":format!("tab{i}"),"index":i,"name":format!("Task {i}"),"active":i==1,"status":"done","panes":1,"zoomed":false,"settled":false,"settled_at":null,"changed_at":null,"working_since":null}))
        .collect();
    values.insert("spaces".into(), json!([
        {"id":"s1","index":1,"name":"Local","folder":"/fixture/project","machine":null,"branch":"main","active":true,"status":"working","tabs":tabs}
    ]));
    // Selecting the last row (with the arrows) must scroll it into the visible 320px.
    let tree = describe_with_values(
        cx,
        &staged,
        "mods/picker",
        values,
        Some("this.at = 999; cx.notify();"),
    )
    .unwrap();
    let top = tree
        .lines()
        .find(|l| l.contains("pk-space-here"))
        .unwrap_or_else(|| panic!("selected row missing: {tree}"));
    let px: f64 = top
        .split(".top[Number(")
        .nth(1)
        .unwrap_or_else(|| panic!("selected row must be placed inside the scrolled list: {tree}"))
        .split(")")
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        px <= 320.0 - 32.0,
        "selected row at {px}px is below the visible list: {tree}"
    );
}

#[gpui::test]
fn status_bar_shows_the_real_palette_key(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut bound = fixture(true, props(), updates("current", "current"));
    bound.insert(
        "keys".into(),
        json!([{"section":"global","keys":"ctrl-p","action":"app.palette"}]),
    );
    let tree = describe_with_values(cx, &staged, "mods/workspace-status", bound, None).unwrap();
    assert!(
        tree.contains("Ctrl+P"),
        "hint must show the real binding: {tree}"
    );
    assert!(!tree.contains("Shift P"), "stale hardcoded hint: {tree}");

    let mut unbound = fixture(true, props(), updates("current", "current"));
    unbound.insert(
        "keys".into(),
        json!([{"section":"global","keys":"ctrl-k","action":"app.help"}]),
    );
    let tree = describe_with_values(cx, &staged, "mods/workspace-status", unbound, None).unwrap();
    assert!(
        tree.contains("commands"),
        "unbound hint still offers commands: {tree}"
    );
    assert!(
        !tree.contains("Shift P"),
        "unbound hint must not invent a key: {tree}"
    );
}

#[gpui::test]
fn status_bar_counts_agents_in_the_singular_and_the_plural(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let agent = |n: u32| json!({"address":format!("t{n}"),"pane":format!("p{n}"),"space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Build","status":"blocked","app":"pi","program":null,"title":"Build","seq":n,"focused":n==1});

    let mut one = fixture(true, props(), updates("current", "current"));
    one.insert("agents".into(), json!([agent(1)]));
    let tree = describe_with_values(cx, &staged, "mods/workspace-status", one, None).unwrap();
    assert!(
        tree.contains("1 agent") && !tree.contains("1 agents"),
        "one agent is singular: {tree}"
    );
    assert!(
        tree.contains("1 needs you"),
        "one blocked agent needs you: {tree}"
    );

    let mut two = fixture(true, props(), updates("current", "current"));
    two.insert("agents".into(), json!([agent(1), agent(2)]));
    let tree = describe_with_values(cx, &staged, "mods/workspace-status", two, None).unwrap();
    assert!(tree.contains("2 agents"), "two agents are plural: {tree}");
    assert!(
        tree.contains("2 need you") && !tree.contains("2 needs you"),
        "two blocked agents need you: {tree}"
    );
}

