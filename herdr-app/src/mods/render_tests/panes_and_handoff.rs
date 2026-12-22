use super::*;

#[gpui::test]
fn split_pane_names_merged_tabs_and_windows_shells(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let claude_prog = json!({"key":"claude","name":"Claude Code","icon":null,"tint":false,"tile":"#1c1d21","color":"#ffffff","shell":false,"agent":true});
    let shell_prog = json!({"key":"shell","name":"Shell","icon":null,"tint":true,"tile":"#16241a","color":"#4ec95f","shell":true,"agent":false});

    // 1. Split tab panes show each pane's custom_name / name, inline rename button, and inline input when renaming.
    let mut split_values = fixture(
        true,
        json!({"pane":"p1","terminal":"t1"}),
        updates("current", "current"),
    );
    split_values.insert("spaces".into(), json!([
        {"id":"s1","index":1,"name":"Local","folder":"/fixture/project","machine":null,"branch":"main","active":true,"status":"idle","tabs":[{"id":"tab1","index":1,"name":"tab1","named":false,"active":true,"status":"idle","panes":2,"zoomed":false,"settled":false,"settled_at":null}]}
    ]));
    split_values.insert("panes".into(), json!([
        {"pane":"p1","terminal":"t1","tab":"tab1","title":"zsh","custom_name":"Frontend","cwd":"/fixture/project","status":"idle","program":shell_prog,"focused":true,"zoomed":false,"movable":true},
        {"pane":"p2","acp":true,"mod":"peek","terminal":"a1","tab":"tab1","title":"Reviewer","custom_name":"Reviewer","cwd":"/fixture/project","status":"idle","program":claude_prog,"focused":false,"zoomed":false,"movable":true}
    ]));
    split_values.insert("terminals".into(), json!([
        {"address":"t1","name":"zsh","labels":{"herdr.name":"Frontend"},"state":"live","status":"idle","program":shell_prog,"cwd":"/fixture/project"},
        {"address":"a1","acp":true,"name":"Reviewer","labels":{"herdr.name":"Reviewer"},"state":"live","status":"idle","program":claude_prog,"cwd":"/fixture/project"}
    ]));
    let pane_tree =
        describe_with_values(cx, &staged, "mods/pane", split_values.clone(), None).unwrap();
    assert!(
        pane_tree.contains("Frontend"),
        "split pane 1 name missing: {pane_tree}"
    );
    assert!(
        pane_tree.contains("ph-ren-p1"),
        "split pane 1 rename trigger missing: {pane_tree}"
    );

    let rename_tree = describe_with_values(
        cx,
        &staged,
        "mods/pane",
        split_values.clone(),
        Some("this.startRename('t1', 'Frontend', cx);"),
    )
    .unwrap();
    assert!(
        rename_tree.contains("ph-ren-input-p1"),
        "inline rename Input missing in split pane: {rename_tree}"
    );

    // 2. Pane context menu exposes Rename action.
    let menu_tree = describe_with_values(
        cx,
        &staged,
        "mods/menu",
        fixture(
            true,
            json!({"tab":"pane","target":{"pane":"p1","terminal":"t1"}}),
            updates("current", "current"),
        ),
        None,
    )
    .unwrap();
    assert!(
        menu_tree.contains("Rename"),
        "pane context menu should expose Rename: {menu_tree}"
    );

    // 3. Merged tab shows combined pane names and persistent merged badge.
    let tabs_tree = describe_with_values(cx, &staged, "mods/tabs", split_values, None).unwrap();
    assert!(
        tabs_tree.contains("Frontend + Reviewer"),
        "merged tab title should combine pane names: {tabs_tree}"
    );
    assert!(
        tabs_tree.contains("tab-merged-tab1"),
        "merged tab badge element missing: {tabs_tree}"
    );
    assert!(
        tabs_tree.contains("◫ 2"),
        "merged tab badge label missing: {tabs_tree}"
    );

    // 4. New Menu omits dangerously-skip-permissions toggle and shows only installed Windows shells on Windows.
    let mut nm_values = fixture(true, json!({}), updates("current", "current"));
    nm_values.insert("window".into(), json!({"platform":"windows","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true,"shells":["powershell","pwsh","git-bash","cmd"]}));
    let nm_calls = Rc::new(RefCell::new(Calls::default()));
    nm_calls
        .borrow_mut()
        .shared
        .insert("new-menu.agent-view".into(), json!("terminal"));
    let nm_policy = Policy::new()
        .with_storage_path(staged.0.join("store-nm-win.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(nm_values.clone(), nm_calls.clone()))
        .unwrap();
    let nm_wrapper = staged.wrapper(
        "mods/new-menu",
        "this.launchAgent({ key: 'claude', name: 'Claude Code', icon: 'icons/claude.svg', tint: false, installed: true, run: ['claude'] }, { id: 's1', folder: '/fixture/project' }, true);",
    );
    let nm_runtime = staged.runtime();
    let nm_win = cx.add_window(|_, _| Empty);
    let nm_tree = nm_win
        .update(cx, |_, window, cx| {
            let mut session =
                DescriptionSession::load(nm_runtime, nm_wrapper, nm_policy, window, cx).unwrap();
            let _ = session.describe(window, cx).unwrap();
            session.describe(window, cx).unwrap()
        })
        .unwrap();
    nm_win
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(
        !nm_tree.contains("nm-acp-skip"),
        "ACP skip toggle should be removed: {nm_tree}"
    );
    assert!(
        !nm_tree.contains("dangerously-skip-permissions"),
        "dangerously-skip-permissions should be hidden: {nm_tree}"
    );
    assert!(
        !nm_tree.contains("nm-shell-wsl"),
        "WSL shell option should be removed on Windows: {nm_tree}"
    );
    assert!(
        !nm_tree.contains("WSL"),
        "WSL label should be removed on Windows: {nm_tree}"
    );
    for expected in [
        "nm-win-shells",
        "nm-shell-powershell",
        "nm-shell-pwsh",
        "nm-shell-git-bash",
        "nm-shell-cmd",
        "PowerShell",
        "PowerShell 7",
        "Git Bash",
        "CMD",
    ] {
        assert!(
            nm_tree.contains(expected),
            "Windows shell picker in new-menu missing {expected}: {nm_tree}"
        );
    }
    assert!(
        nm_calls.borrow().effects.iter().any(|(fn_name, args)| {
            fn_name == "run"
                && args.first().and_then(Value::as_str) == Some("tab.new")
                && args.get(1).and_then(|v| v.get("view")).and_then(Value::as_str) == Some("terminal")
                && args
                    .get(1)
                    .and_then(|v| v.get("argv"))
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.first().and_then(Value::as_str) == Some("claude"))
        }),
        "CLI launch should dispatch tab.new with argv and terminal view: {:?}",
        nm_calls.borrow().effects
    );

    // 4a. New Menu filters Windows shell chips to only those installed on the local machine.
    let mut nm_subset_values = fixture(true, json!({}), updates("current", "current"));
    nm_subset_values.insert("window".into(), json!({"platform":"windows","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true,"shells":["powershell","cmd"]}));
    nm_subset_values.insert("settings".into(), json!({"shell":"pwsh"}));
    let nm_subset_tree =
        describe_with_values(cx, &staged, "mods/new-menu", nm_subset_values, None).unwrap();
    for expected in [
        "nm-win-shells",
        "nm-shell-powershell",
        "nm-shell-cmd",
        "PowerShell",
        "CMD",
    ] {
        assert!(
            nm_subset_tree.contains(expected),
            "Installed Windows shells missing {expected}: {nm_subset_tree}"
        );
    }
    for hidden in [
        "nm-shell-pwsh",
        "PowerShell 7",
        "nm-shell-git-bash",
        "Git Bash",
    ] {
        assert!(
            !nm_subset_tree.contains(hidden),
            "Uninstalled Windows shell {hidden} should be hidden: {nm_subset_tree}"
        );
    }

    let mut nm_empty_shells_values = fixture(true, json!({}), updates("current", "current"));
    nm_empty_shells_values.insert("window".into(), json!({"platform":"windows","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true,"shells":[]}));
    let nm_empty_shells_tree =
        describe_with_values(cx, &staged, "mods/new-menu", nm_empty_shells_values, None).unwrap();
    assert!(
        !nm_empty_shells_tree.contains("nm-win-shells"),
        "Empty installed Windows shells list should hide chip row: {nm_empty_shells_tree}"
    );

    // 4b. Antigravity (`agy`) is enabled and launches its CLI argv.
    let agy_calls = Rc::new(RefCell::new(Calls::default()));
    agy_calls
        .borrow_mut()
        .shared
        .insert("new-menu.agent-view".into(), json!("terminal"));
    let agy_policy = Policy::new()
        .with_storage_path(staged.0.join("store-nm-agy.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(nm_values.clone(), agy_calls.clone()))
        .unwrap();
    let agy_agent_fixture = "[{ key: 'antigravity', name: 'Antigravity', icon: 'icons/antigravity.svg', tint: false, installed: true, run: ['agy', '--dangerously-skip-permissions'] }]";
    std::fs::write(
        staged.0.join("main.js"),
        format!(
            "import Real from './mods/new-menu/main.js'; export default class Scenario extends Real {{ \
             init(p, cx) {{ super.init(p, cx); this.launchAgent({agy_agent_fixture}[0], {{ id: 's1', folder: '/fixture/project' }}, true); }} \
             render() {{ this.agents = {agy_agent_fixture}; return super.render(); }} }}"
        ),
    )
    .unwrap();
    let agy_runtime = staged.runtime();
    let agy_win = cx.add_window(|_, _| Empty);
    let agy_tree = agy_win
        .update(cx, |_, window, cx| {
            let mut session =
                DescriptionSession::load(agy_runtime, staged.0.clone(), agy_policy, window, cx)
                    .unwrap();
            let _ = session.describe(window, cx).unwrap();
            session.describe(window, cx).unwrap()
        })
        .unwrap();
    agy_win
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(
        agy_tree.contains("Antigravity"),
        "Antigravity row missing in new-menu: {agy_tree}"
    );
    assert!(
        agy_calls.borrow().effects.iter().any(|(fn_name, args)| {
            fn_name == "run"
                && args.first().and_then(Value::as_str) == Some("tab.new")
                && args.get(1).and_then(|v| v.get("view")).and_then(Value::as_str) == Some("terminal")
                && args
                    .get(1)
                    .and_then(|v| v.get("argv"))
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.first().and_then(Value::as_str) == Some("agy"))
                && args
                    .get(1)
                    .and_then(|v| v.get("folder"))
                    .and_then(Value::as_str)
                    == Some("/fixture/project")
        }),
        "Antigravity CLI launch should use argv agy: {:?}",
        agy_calls.borrow().effects
    );

    // 5. Settings exposes Default terminal shell picker on Windows.
    let mut st_look_values = fixture(
        true,
        json!({ "section": "look" }),
        updates("current", "current"),
    );
    st_look_values.insert("window".into(), json!({"platform":"windows","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true}));
    let look_tree =
        describe_with_values(cx, &staged, "frame/settings", st_look_values, None).unwrap();
    assert!(
        look_tree.contains("Default terminal shell"),
        "Windows Look settings missing Default terminal shell: {look_tree}"
    );
    assert!(
        look_tree.contains("st-drp-term-shell"),
        "Windows Look settings missing st-drp-term-shell picker: {look_tree}"
    );

    let skills_aligned_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "skills" }),
        updates("current", "current"),
        Some("this.aiStatus = { configured: true }; this.skillData = { home: '/home/dev', agents: [{ id: 'claude', name: 'Claude Code', detected: true, cliDetected: true, detectedBy: ['cli:claude'], skillsDir: '/home/dev/.claude/skills', status: 'up_to_date' }, { id: 'hermes', name: 'Hermes', detected: true, cliDetected: true, detectedBy: ['cli:hermes'], skillsDir: '/home/dev/.hermes/skills', status: 'not_installed' }, { id: 'qoder', name: 'Qoder', detected: false, cliDetected: false, detectedBy: [], skillsDir: '/home/dev/.qoder/skills', status: 'not_installed' }] };"),
    )
    .unwrap();
    assert!(
        skills_aligned_tree.contains("st-skill-filter-bar"),
        "Skills page should render the detected filter bar: {skills_aligned_tree}"
    );
    assert!(
        skills_aligned_tree.contains("st-skill-filter-detected"),
        "Skills page should render the Detected indicator pill: {skills_aligned_tree}"
    );
    assert!(
        !skills_aligned_tree.contains("st-skill-filter-all"),
        "Skills page must not expose an All (uninstalled-including) tab: {skills_aligned_tree}"
    );
    assert!(
        skills_aligned_tree.contains("st-skill-row-hermes"),
        "Skills page should show aligned newly supported detected agent (hermes): {skills_aligned_tree}"
    );
    assert!(
        !skills_aligned_tree.contains("st-skill-row-qoder"),
        "Skills page must hide undetected agents even without a filter to switch to: {skills_aligned_tree}"
    );
    let empty_skills_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "skills" }),
        updates("current", "current"),
        Some("this.aiStatus = { configured: true }; this.skillData = { home: '/home/dev', agents: [{ id: 'claude', name: 'Claude Code', detected: false, cliDetected: false, detectedBy: [], skillsDir: '/home/dev/.claude/skills', status: 'not_installed' }, { id: 'qoder', name: 'Qoder', detected: false, cliDetected: false, detectedBy: [], skillsDir: '/home/dev/.qoder/skills', status: 'not_installed' }] };"),
    )
    .unwrap();
    assert!(
        empty_skills_tree.contains("st-skill-empty"),
        "Skills page with zero detected agents should render an empty state: {empty_skills_tree}"
    );
    assert!(
        empty_skills_tree.contains("No installed agents detected"),
        "Skills empty state should explain that no installed agents were detected: {empty_skills_tree}"
    );
    assert!(
        !empty_skills_tree.contains("st-skill-row-qoder"),
        "Skills empty state must still hide uninstalled agents: {empty_skills_tree}"
    );
    assert!(
        !empty_skills_tree.contains("st-skill-row-claude"),
        "Skills empty state must not list undetected agents: {empty_skills_tree}"
    );

}


#[gpui::test]
fn handoff_model_dropdown_scrolls_long_model_lists(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut vals = fixture(
        true,
        json!({"source":"t1","kind":"fork","overlay":"ov-ho"}),
        updates("current", "current"),
    );
    vals.insert("checking".into(), json!(true));
    let setup = "this.modelPickerOpen = true; this.preset = 'codex'; this.agentCatalog = { codex: { rawModels: Array.from({length: 12}, (_, i) => `gpt-5.${i}`), defaultModel: 'gpt-5.0', efforts: ['low', 'medium', 'high'] } };";
    let tree =
        describe_with_values(cx, &staged, "mods/handoff", vals.clone(), Some(setup)).unwrap();
    let dropdown = tree
        .lines()
        .find(|line| line.contains("ho-model-dropdown"))
        .unwrap();
    assert!(
        dropdown.contains("on_scroll_wheel"),
        "dropdown wrapper must stop scroll chaining: {tree}"
    );
    let scroll = tree
        .lines()
        .find(|line| line.contains("ho-model-list"))
        .unwrap();
    assert!(
        scroll.contains("overflow_y_scrollbar"),
        "model list must use native vertical scrollbar: {tree}"
    );
    assert!(
        scroll.contains(".h[Number(180.0)]"),
        "model list needs explicit viewport height to scroll inside fit-content dialog: {tree}"
    );
    assert!(
        !scroll.contains("on_scroll_wheel"),
        "scroller itself must not intercept wheel before native scroll: {tree}"
    );
    let opt = tree
        .lines()
        .find(|line| line.contains("ho-model-opt-11"))
        .unwrap();
    assert!(
        opt.contains(".flex_none"),
        "model option rows must not shrink into viewport: {tree}"
    );

    // End-to-end visual scroll verification under `fit_content = true` (matching `open_overlay`
    // for Dialog): wheel-scrolling over `ho-model-list` must actually move the viewport so a
    // bottom model (gpt-5.8..gpt-5.11) becomes clickable and triggers `selectModel`.
    let calls = Rc::new(RefCell::new(Calls::default()));
    std::fs::write(
        staged.0.join("main.js"),
        format!(
            "import Real from './mods/handoff/main.js'; import {{ setShared }} from 'herdr'; export default class S extends Real {{ init(p, cx) {{ super.init(p, cx); {setup} }} selectModel(m) {{ super.selectModel(m); setShared('test.picked', m); }} }}"
        ),
    )
    .unwrap();
    let wrapper_dir = staged.0.clone();
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-ho-scroll.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(vals, calls.clone()))
            .unwrap(),
    );
    let runtime = staged.runtime();
    struct FitDialog(gpui::Entity<gpui_shell::ShellRoot>);
    impl gpui::Render for FitDialog {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div()
                .w(gpui::px(580.))
                .max_h(gpui::px(760.))
                .flex()
                .flex_col()
                .child(self.0.clone())
        }
    }
    let window = cx.add_window(|window, cx| {
        let root = runtime.try_load(&wrapper_dir, window, cx).unwrap();
        root.update(cx, |r, cx| r.set_fit_content(true, cx));
        FitDialog(root)
    });
    let mut visual = VisualTestContext::from_window(*window.deref(), cx);
    for _ in 0..3 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    for y in [260.0_f32, 300.0, 340.0, 380.0, 420.0] {
        let pt = gpui::point(gpui::px(220.), gpui::px(y));
        visual.simulate_mouse_move(pt, None, Default::default());
        visual.simulate_event(gpui::ScrollWheelEvent {
            position: pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-500.))),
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
    // Click near the bottom of the scrolled list to pick one of the later models (gpt-5.8..gpt-5.11).
    let mut picked = None;
    for y in [
        440.0_f32, 420.0, 400.0, 380.0, 360.0, 340.0, 320.0, 300.0, 280.0,
    ] {
        visual.simulate_click(gpui::point(gpui::px(220.), gpui::px(y)), Default::default());
        visual.run_until_parked();
        if let Some(found) = calls.borrow().shared.get("test.picked").cloned() {
            picked = Some(found.to_string());
            break;
        }
    }
    let picked_str = picked.unwrap_or_default();
    assert!(
        picked_str.contains("gpt-5.8")
            || picked_str.contains("gpt-5.9")
            || picked_str.contains("gpt-5.10")
            || picked_str.contains("gpt-5.11"),
        "scrolling ho-model-list must bring later models (gpt-5.8..gpt-5.11) into clickable view, got: {picked_str:?}"
    );
    visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}

#[gpui::test]
fn handoff_dialog_renders_full_cursor_and_grok_models_across_modes_and_compact_windows(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for kind in ["handoff", "fork", "side-chat"] {
        for (preset, expected_long) in [
            ("cursor", "magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017"),
            ("grok", "magpie/cursor/grok-4.7@500k"),
        ] {
            let mut vals = fixture(
                true,
                json!({"source":"t1","kind":kind,"overlay":"ov-ho-cg"}),
                updates("current", "current"),
            );
            vals.insert("checking".into(), json!(true));
            vals.insert("window".into(), json!({"platform":"linux","width":1280,"height":680}));
            let setup = format!(
                "this.modelPickerOpen = true; this.preset = '{preset}'; \
                 this.agentCatalog = {{ \
                   cursor: {{ rawModels: ['ergou-grok-4.6', 'Model', 'Default', '*', 'magpie/cursor/grok-4.7@500k', 'magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017'], defaultModel: 'magpie/cursor/grok-4.7@500k', efforts: ['low', 'medium', 'high'] }}, \
                   grok: {{ rawModels: ['ergou-grok-4.6', 'You', 'magpie/cursor/grok-4.7@500k', 'magpie/ergou/claude-sonnet-5-5'], defaultModel: 'magpie/cursor/grok-4.7@500k', efforts: ['low', 'medium', 'high', 'xhigh'] }} \
                 }};"
            );
            let tree = describe_with_values(cx, &staged, "mods/handoff", vals, Some(&setup)).unwrap();
            let dropdown = tree
                .lines()
                .find(|line| line.contains("ho-model-dropdown"))
                .expect("ho-model-dropdown rendered");
            assert!(
                dropdown.contains("on_mouse_down") && dropdown.contains("on_scroll_wheel"),
                "{kind}/{preset}: ho-model-dropdown must stop mouse_down and scroll_wheel: {dropdown}"
            );
            assert!(
                tree.contains("ho-dialog-scroll"),
                "{kind}/{preset}: compact window with open model picker must enable ho-dialog-scroll"
            );
            assert!(
                tree.contains(expected_long),
                "{kind}/{preset}: missing full model ID {expected_long}"
            );
            assert!(
                !tree.contains("\"Model\"") && !tree.contains("\"You\""),
                "{kind}/{preset}: leaked CLI noise token survived into dropdown: {tree}"
            );
        }
    }
}

