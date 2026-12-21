use super::*;

#[gpui::test]
fn pair_dialog_scrolls_when_reviewer_enabled(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut vals = fixture(
        true,
        json!({"main":"t1","overlay":"ov-pair"}),
        updates("current", "current"),
    );
    vals.insert("window".into(), json!({"platform":"linux","width":1280,"height":612}));
    let setup = "this.loading = false; this.reviewerEnabled = true;";
    let tree =
        describe_with_values(cx, &staged, "mods/pair", vals.clone(), Some(setup)).unwrap();
    let scroller = tree
        .lines()
        .find(|line| line.contains("pair-dialog-scroll"))
        .expect("pair-dialog-scroll element present");
    assert!(
        scroller.contains("overflow_y_scrollbar") && scroller.contains(".min_h[Number(0.0)]"),
        "PairDialog body must use native vertical scrollbar with min_h(0): {scroller}"
    );
    assert!(
        !scroller.contains("on_scroll_wheel"),
        "scroller itself must not intercept wheel events: {scroller}"
    );

    let calls = Rc::new(RefCell::new(Calls::default()));
    std::fs::write(
        staged.0.join("main.js"),
        "import Real from './mods/pair/main.js'; import { setShared } from 'herdr'; export default class S extends Real { async refresh() {} init(p, cx) { super.init(p, cx); this.loading = false; this.reviewerEnabled = true; } render(cx) { setShared('test.rounds', this.reviewerMaxRounds); return super.render(cx); } }",
    )
    .unwrap();
    let wrapper_dir = staged.0.clone();
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-pair-scroll.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(vals, calls.clone()))
            .unwrap(),
    );
    let runtime = staged.runtime();
    // Mirrors exact `render_overlays` (`o.fit == true`) + `render_slot` (`in_overlay == true`) chain.
    struct FitPairOverlay(gpui::Entity<gpui_shell::ShellRoot>);
    impl gpui::Render for FitPairOverlay {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div()
                .w(gpui::px(540.))
                .max_h(gpui::px(520.))
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    gpui::div()
                        .size_full()
                        .h_auto()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(self.0.clone()),
                )
        }
    }
    let window = cx.add_window(|window, cx| {
        let root = runtime.try_load(&wrapper_dir, window, cx).unwrap();
        root.update(cx, |r, cx| r.set_fit_content(true, cx));
        FitPairOverlay(root)
    });
    let mut visual = VisualTestContext::from_window(*window.deref(), cx);
    for _ in 0..3 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    assert_eq!(calls.borrow().shared.get("test.rounds"), Some(&json!(2)));

    // Scroll downward inside `pair-dialog-scroll` so the bottom `pair-rev-round-4` pill enters the 520px viewport.
    let wheel_pt = gpui::point(gpui::px(260.), gpui::px(260.));
    visual.simulate_mouse_move(wheel_pt, None, Default::default());
    for _ in 0..3 {
        visual.simulate_event(gpui::ScrollWheelEvent {
            position: wheel_pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-400.))),
            ..Default::default()
        });
    }
    for _ in 0..3 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }

    // Scan-click the `4` pill column (`x ~ 375`) across the scrolled body viewport (`y = 280..455`, above pinned footer).
    let mut updated = false;
    for y in (280..=455).step_by(12) {
        visual.simulate_click(gpui::point(gpui::px(375.), gpui::px(y as f32)), Default::default());
        visual.run_until_parked();
        if calls.borrow().shared.get("test.rounds") == Some(&json!(4)) {
            updated = true;
            break;
        }
    }
    assert!(
        updated,
        "wheel-scrolling PairDialog with Reviewer enabled must bring `pair-rev-round-4` into clickable view, got rounds={:?}",
        calls.borrow().shared.get("test.rounds")
    );
    visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}

#[gpui::test]
fn pair_dialog_renders_config_body_on_tall_window_by_default(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut vals = fixture(
        true,
        json!({"main":"t1","overlay":"ov-pair-default"}),
        updates("current", "current"),
    );
    // Tall desktop window (`height = 960`) with default state (`reviewerEnabled = false`, `kind = cli`):
    // `#pair-dialog-scroll` MUST keep an explicit height and render clickable config controls
    // (must NOT collapse to 0px inside a fit-content Dialog).
    vals.insert("window".into(), json!({"platform":"linux","width":1440,"height":960}));
    let calls = Rc::new(RefCell::new(Calls::default()));
    std::fs::write(
        staged.0.join("main.js"),
        "import Real from './mods/pair/main.js'; import { setShared } from 'herdr'; export default class S extends Real { async refresh() {} init(p, cx) { super.init(p, cx); this.loading = false; } render(cx) { setShared('test.kind', this.kind); setShared('test.agent', this.agent); return super.render(cx); } }",
    )
    .unwrap();
    let wrapper_dir = staged.0.clone();
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-pair-default.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(vals, calls.clone()))
            .unwrap(),
    );
    let runtime = staged.runtime();
    struct FitPairOverlay(gpui::Entity<gpui_shell::ShellRoot>);
    impl gpui::Render for FitPairOverlay {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div()
                .w(gpui::px(540.))
                .max_h(gpui::px(816.))
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    gpui::div()
                        .size_full()
                        .h_auto()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(self.0.clone()),
                )
        }
    }
    let window = cx.add_window(|window, cx| {
        let root = runtime.try_load(&wrapper_dir, window, cx).unwrap();
        root.update(cx, |r, cx| r.set_fit_content(true, cx));
        FitPairOverlay(root)
    });
    let mut visual = VisualTestContext::from_window(*window.deref(), cx);
    for _ in 0..3 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    assert_eq!(calls.borrow().shared.get("test.kind"), Some(&json!("cli")));
    assert_eq!(calls.borrow().shared.get("test.agent"), Some(&json!("codex")));

    // Click the CLI preset pill (`claude`) near the top of the config body (`y = 80..260`).
    // If `#pair-dialog-scroll` collapsed to 0px, no click in the body can hit `pair-ag-claude`.
    let mut switched_preset = false;
    for y in (60..=400).step_by(10) {
        for x in (12..=480).step_by(8).map(|x| x as f32) {
            visual.simulate_click(gpui::point(gpui::px(x), gpui::px(y as f32)), Default::default());
            visual.run_until_parked();
            if calls.borrow().shared.get("test.agent") == Some(&json!("claude")) {
                switched_preset = true;
                break;
            }
        }
        if switched_preset {
            break;
        }
    }
    assert!(
        switched_preset,
        "default PairDialog on a tall window must render visible, clickable config body controls (not 0px collapse)"
    );
    visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}

#[gpui::test]
fn pair_dialog_renders_full_cursor_and_grok_models_with_protected_dropdown(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let vals = fixture(
        true,
        json!({"main":"t1","overlay":"ov-pair-cg"}),
        updates("current", "current"),
    );
    for (agent, expected_long) in [
        ("cursor", "magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017"),
        ("grok", "magpie/cursor/grok-4.7@500k"),
    ] {
        let setup = format!(
            "this.loading = false; this.agent = '{agent}'; this.modelPickerOpen = true; \
             this.catalog = {{ \
               cursor: {{ installed: true, models: ['ergou-grok-4.6', 'magpie/cursor/grok-4.7@500k', 'magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017'], defaultModel: 'magpie/cursor/grok-4.7@500k', efforts: ['low', 'medium', 'high'] }}, \
               grok: {{ installed: true, models: ['ergou-grok-4.6', 'magpie/cursor/grok-4.7@500k', 'magpie/ergou/claude-sonnet-5-5'], defaultModel: 'magpie/cursor/grok-4.7@500k', efforts: ['low', 'medium', 'high', 'xhigh'] }} \
             }};"
        );
        let tree = describe_with_values(cx, &staged, "mods/pair", vals.clone(), Some(&setup)).unwrap();
        let dropdown = tree
            .lines()
            .find(|line| line.contains("pair-model-dropdown"))
            .expect("pair-model-dropdown rendered");
        assert!(
            dropdown.contains("on_mouse_down") && dropdown.contains("on_scroll_wheel"),
            "pair-model-dropdown must stop mouse_down (scrollbar drag) and scroll_wheel: {dropdown}"
        );
        assert!(
            tree.contains("pair-model-count"),
            "pair model header must render count badge for {agent}: {tree}"
        );
        assert!(
            tree.contains(expected_long),
            "pair model dropdown must render full model ID {expected_long} for {agent}: {tree}"
        );
    }
}
