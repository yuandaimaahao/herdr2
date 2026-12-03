use super::*;

#[gpui::test]
fn files_mod_shows_collapsible_tree_and_edits_markdown_in_preview(cx: &mut TestAppContext) {
    use gpui::{Modifiers, VisualTestContext, point, px};
    use std::ops::Deref as _;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let initial_md = "# Title\n\n- [ ] Ship images\n\nBody paragraph.\n";
    let data_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAEUlEQVR4nGMUMgn7z8DAwAAACQ0BnfdmzRUAAAAASUVORK5CYII=";

    // 1. Right-side tree + Markdown preview without Split, Wrap, or Open-in-Tab.
    let calls_open = Rc::new(RefCell::new(Calls::default()));
    calls_open
        .borrow_mut()
        .files
        .insert("/fixture/project/README.md".into(), initial_md.into());
    let policy_open = Policy::new()
        .with_storage_path(staged.0.join("store-files-open.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(
                true,
                json!({ "file": "README.md" }),
                updates("current", "current"),
            ),
            calls_open.clone(),
        ))
        .unwrap();
    let runtime_open = staged.runtime();
    let win_open = cx.add_window(|_, _| Empty);
    let mut sess_open = win_open
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(
                runtime_open,
                staged.0.join("mods/files"),
                policy_open,
                window,
                cx,
            )
            .unwrap();
            let _ = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();
    cx.run_until_parked();
    let tree_open = win_open
        .update(cx, |_, window, cx| sess_open.describe(window, cx).unwrap())
        .unwrap();
    win_open
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    assert!(
        calls_open.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls_open.borrow().unexpected
    );
    for expected in [
        "files-split",
        "files-tree",
        "README.md",
        "src",
        "files-collapse-tree",
        "files-toggle-tree",
        "mods/files/panel-right.svg",
        "files-md-view",
        "files-md-preview",
        "files-md-code",
        "files-md-block-0",
        "files-md-block-1",
        "files-md-block-2",
        "files-task-1-0",
    ] {
        assert!(
            tree_open.contains(expected),
            "side-by-side files view missing {expected}: {tree_open}"
        );
    }
    let md_pos = tree_open
        .find("files-md-view")
        .expect("files-md-view missing");
    let tree_pos = tree_open.find("files-tree").expect("files-tree missing");
    assert!(
        md_pos < tree_pos,
        "file tree must appear to the right of Markdown viewer: {tree_open}"
    );
    assert!(
        tree_open.contains("files-md-split"),
        "Split mode button must render for Markdown files: {tree_open}"
    );
    assert!(
        !tree_open.contains("files-add-comment"),
        "Separate review mode button must be merged away: {tree_open}"
    );
    assert!(
        !tree_open.contains("files-wrap"),
        "Wrap button must be removed: {tree_open}"
    );
    assert!(
        !tree_open.contains("files-open-tab"),
        "Open in Tab button must be removed: {tree_open}"
    );

    // 1b. Markdown Split mode renders source editor on the left and live preview on the right.
    let calls_split = Rc::new(RefCell::new(Calls::default()));
    calls_split
        .borrow_mut()
        .files
        .insert("/fixture/project/README.md".into(), initial_md.into());
    let policy_split = Policy::new()
        .with_storage_path(staged.0.join("store-files-split.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(
                true,
                json!({ "file": "README.md" }),
                updates("current", "current"),
            ),
            calls_split.clone(),
        ))
        .unwrap();
    let split_dir = staged.wrapper("mods/files", "this.setMdMode('split', cx);");
    let runtime_split = staged.runtime();
    let win_split = cx.add_window(|_, _| Empty);
    let mut sess_split = win_split
        .update(cx, |_, window, cx| {
            let mut session =
                DescriptionSession::load(runtime_split, split_dir, policy_split, window, cx)
                    .unwrap();
            let _ = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();
    cx.run_until_parked();
    let tree_split = win_split
        .update(cx, |_, window, cx| sess_split.describe(window, cx).unwrap())
        .unwrap();
    win_split
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    for expected in [
        "files-md-split-pane",
        "files-md-split-left",
        "files-code-view",
        "Editor #",
        "files-md-split-right",
        "files-md-view",
        "files-md-block-0",
    ] {
        assert!(
            tree_split.contains(expected),
            "Markdown split view missing {expected}: {tree_split}"
        );
    }
    let left_pos = tree_split.find("files-md-split-left").unwrap();
    let right_pos = tree_split.find("files-md-split-right").unwrap();
    assert!(
        left_pos < right_pos,
        "Markdown split view must place source editor on the left and preview on the right: {tree_split}"
    );

    // 2. Collapsible file tree hides treeSidebar while keeping Markdown preview & toggle button.
    let calls_collapsed = Rc::new(RefCell::new(Calls::default()));
    calls_collapsed
        .borrow_mut()
        .files
        .insert("/fixture/project/README.md".into(), initial_md.into());
    let policy_collapsed = Policy::new()
        .with_storage_path(staged.0.join("store-files-collapsed.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(
                true,
                json!({ "file": "README.md" }),
                updates("current", "current"),
            ),
            calls_collapsed.clone(),
        ))
        .unwrap();
    let collapsed_dir = staged.wrapper("mods/files", "this.setTreeOpen(false, cx);");
    let runtime_collapsed = staged.runtime();
    let win_collapsed = cx.add_window(|_, _| Empty);
    let mut sess_collapsed = win_collapsed
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(
                runtime_collapsed,
                collapsed_dir,
                policy_collapsed,
                window,
                cx,
            )
            .unwrap();
            let _ = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();
    cx.run_until_parked();
    let tree_collapsed = win_collapsed
        .update(cx, |_, window, cx| {
            sess_collapsed.describe(window, cx).unwrap()
        })
        .unwrap();
    win_collapsed
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    assert!(
        calls_collapsed.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls_collapsed.borrow().unexpected
    );
    assert!(
        !tree_collapsed.contains("files-tree"),
        "collapsed tree must not build files-tree: {tree_collapsed}"
    );
    assert!(
        tree_collapsed.contains("files-md-view"),
        "collapsed tree must keep files-md-view: {tree_collapsed}"
    );
    assert!(
        tree_collapsed.contains("files-toggle-tree"),
        "collapsed tree must keep expand toggle: {tree_collapsed}"
    );
    assert_eq!(
        calls_collapsed.borrow().shared.get("files.treeOpen"),
        Some(&json!(false))
    );

    // 3. Real mouse click + real keystroke editing in Markdown Preview, Escape commit, and Ctrl+S save (local workspace).
    let calls_edit = Rc::new(RefCell::new(Calls::default()));
    calls_edit
        .borrow_mut()
        .files
        .insert("/fixture/project/README.md".into(), initial_md.into());
    calls_edit
        .borrow_mut()
        .shared
        .insert("files.treeOpen".into(), json!(false));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-files-edit.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(
                    true,
                    json!({ "file": "README.md" }),
                    updates("current", "current"),
                ),
                calls_edit.clone(),
            ))
            .unwrap(),
    );
    let runtime_edit = staged.runtime();
    let win_edit = cx.add_window(|window, cx| {
        RootedView(
            runtime_edit
                .try_load(&staged.0.join("mods/files"), window, cx)
                .unwrap(),
        )
    });
    let view_edit: gpui::Entity<gpui_shell::ScriptView> = win_edit
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(*win_edit.deref(), cx);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    visual.simulate_click(point(px(80.), px(60.)), Modifiers::default());
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let opened_editor_tree = visual.update(|_, cx| {
        view_edit
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        opened_editor_tree.contains("files-md-block-editor"),
        "clicking #files-md-block-0 must open inline block editor: {opened_editor_tree}"
    );
    assert!(
        !opened_editor_tree.contains("files-md-block-done"),
        "Typora block editor must not show header chrome/Done button: {opened_editor_tree}"
    );

    visual.simulate_keystrokes("!");
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let dirty_tree = visual.update(|_, cx| {
        view_edit
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        dirty_tree.contains("files-save"),
        "Save button must appear after typing in block editor: {dirty_tree}"
    );

    // Down arrow at end of heading block seamlessly commits and moves cursor into next block.
    visual.simulate_keystrokes("down");
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let after_down_tree = visual.update(|_, cx| {
        view_edit
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        after_down_tree.contains("# Title!"),
        "Down arrow must commit previous block edit: {after_down_tree}"
    );
    assert!(
        after_down_tree.contains("files-md-block-editor"),
        "Down arrow must enter editing on next block: {after_down_tree}"
    );

    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let committed_tree = visual.update(|_, cx| {
        view_edit
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        !committed_tree.contains("files-md-block-editor"),
        "Escape must commit and close block editor: {committed_tree}"
    );
    assert!(
        committed_tree.contains("# Title!"),
        "committed block edit missing updated heading: {committed_tree}"
    );

    visual.simulate_click(point(px(300.), px(18.)), Modifiers::default());
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let saved_tree = visual.update(|_, cx| {
        view_edit
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert_eq!(
        calls_edit.borrow().writes,
        vec![(
            "/fixture/project/README.md".to_owned(),
            "# Title!\n\n- [ ] Ship images\n\nBody paragraph.\n".to_owned(),
            json!(initial_md),
            Value::Null,
        )],
        "unexpected local writes: {:?}",
        calls_edit.borrow().writes,
    );
    assert!(
        !saved_tree.contains("files-save"),
        "Save button should disappear after Ctrl+S save: {saved_tree}"
    );
    assert!(
        calls_edit.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls_edit.borrow().unexpected
    );

    visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();

    // 4. Remote / WSL workspace editing in Markdown Preview passes { on: "remote" } to writeTextFile.
    let mut remote_values = fixture(
        true,
        json!({ "file": "README.md" }),
        updates("current", "current"),
    );
    let program = json!({"key":"pi", "name":"Pi", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    remote_values.insert("spaces".into(), json!([
        {"id":"s1","index":1,"name":"Local","folder":"/fixture/project","machine":null,"branch":"main","active":false,"status":"working","tabs":[{"id":"tab1","index":1,"name":"Build","active":true,"status":"working","panes":1,"zoomed":false,"settled":false,"settled_at":null}]},
        {"id":"s2","index":2,"name":"Remote","folder":"/remote/project","machine":"remote","branch":null,"active":true,"status":"done","tabs":[{"id":"tab2","index":1,"name":"Done","active":true,"status":"done","panes":1,"zoomed":false,"settled":false,"settled_at":null}]}
    ]));
    remote_values.insert("panes".into(), json!([
        {"pane":"p2","terminal":"t2","tab":"tab2","title":"Remote task","cwd":"/remote/project","branch":null,"status":"done","app":"pi","program":program,"focused":true,"zoomed":false}
    ]));
    remote_values.insert("focused".into(), json!({"space":"s2","tab":"tab2","pane":"p2","terminal":"t2","agent":"t2","shown":null,"cwd":"/remote/project"}));

    let calls_remote = Rc::new(RefCell::new(Calls::default()));
    calls_remote
        .borrow_mut()
        .files
        .insert("/remote/project/README.md".into(), initial_md.into());
    calls_remote
        .borrow_mut()
        .shared
        .insert("files.treeOpen".into(), json!(false));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-files-remote.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(remote_values, calls_remote.clone()))
            .unwrap(),
    );
    let runtime_remote = staged.runtime();
    let win_remote = cx.add_window(|window, cx| {
        RootedView(
            runtime_remote
                .try_load(&staged.0.join("mods/files"), window, cx)
                .unwrap(),
        )
    });
    let view_remote: gpui::Entity<gpui_shell::ScriptView> = win_remote
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut remote_visual = VisualTestContext::from_window(*win_remote.deref(), cx);
    remote_visual.update(|window, cx| window.draw(cx).clear(cx));
    remote_visual.run_until_parked();
    remote_visual.update(|window, cx| window.draw(cx).clear(cx));

    remote_visual.simulate_click(point(px(80.), px(60.)), Modifiers::default());
    remote_visual.run_until_parked();
    remote_visual.update(|window, cx| window.draw(cx).clear(cx));
    let remote_editor_tree = remote_visual.update(|_, cx| {
        view_remote
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        remote_editor_tree.contains("files-md-block-editor"),
        "remote workspace click must open block editor: {remote_editor_tree}"
    );

    remote_visual.simulate_keystrokes("!");
    remote_visual.simulate_keystrokes("escape");
    remote_visual.run_until_parked();
    remote_visual.update(|window, cx| window.draw(cx).clear(cx));
    remote_visual.simulate_click(point(px(300.), px(18.)), Modifiers::default());
    remote_visual.simulate_keystrokes("ctrl-s");
    remote_visual.run_until_parked();
    remote_visual.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        calls_remote.borrow().writes,
        vec![(
            "/remote/project/README.md".to_owned(),
            "# Title!\n\n- [ ] Ship images\n\nBody paragraph.\n".to_owned(),
            json!(initial_md),
            json!("remote"),
        )],
        "unexpected remote writes: {:?}",
        calls_remote.borrow().writes,
    );
    assert!(
        calls_remote.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls_remote.borrow().unexpected
    );

    remote_visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();

    // 5. Source code file (.rs) is directly editable and savable, with Wrap/Open-in-Tab removed.
    let initial_rs = "fn main() {}\n";
    let calls_code = Rc::new(RefCell::new(Calls::default()));
    calls_code
        .borrow_mut()
        .files
        .insert("/fixture/project/src/main.rs".into(), initial_rs.into());
    calls_code
        .borrow_mut()
        .shared
        .insert("files.treeOpen".into(), json!(false));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-files-code.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(
                    true,
                    json!({ "file": "src/main.rs" }),
                    updates("current", "current"),
                ),
                calls_code.clone(),
            ))
            .unwrap(),
    );
    let runtime_code = staged.runtime();
    let win_code = cx.add_window(|window, cx| {
        RootedView(
            runtime_code
                .try_load(&staged.0.join("mods/files"), window, cx)
                .unwrap(),
        )
    });
    let view_code: gpui::Entity<gpui_shell::ScriptView> = win_code
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut code_visual = VisualTestContext::from_window(*win_code.deref(), cx);
    code_visual.update(|window, cx| window.draw(cx).clear(cx));
    code_visual.run_until_parked();
    code_visual.update(|window, cx| window.draw(cx).clear(cx));

    let code_tree = code_visual.update(|_, cx| {
        view_code
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        code_tree.contains("files-code-view"),
        "source file missing files-code-view: {code_tree}"
    );
    assert!(
        !code_tree.contains("files-wrap"),
        "source file toolbar must not have Wrap button: {code_tree}"
    );
    assert!(
        !code_tree.contains("files-open-tab"),
        "source file toolbar must not have Open in Tab button: {code_tree}"
    );

    code_visual.simulate_click(point(px(120.), px(80.)), Modifiers::default());
    code_visual.simulate_keystrokes("/");
    code_visual.run_until_parked();
    code_visual.update(|window, cx| window.draw(cx).clear(cx));
    let dirty_code_tree = code_visual.update(|_, cx| {
        view_code
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        dirty_code_tree.contains("files-save"),
        "Save button must appear after typing in source code editor: {dirty_code_tree}"
    );

    code_visual.simulate_keystrokes("ctrl-s");
    code_visual.run_until_parked();
    code_visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        calls_code.borrow().writes.len() == 1
            && calls_code.borrow().writes[0].0 == "/fixture/project/src/main.rs"
            && calls_code.borrow().writes[0].1.contains('/'),
        "expected modified src/main.rs write with '/', got {:?}",
        calls_code.borrow().writes,
    );
    assert!(
        calls_code.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls_code.borrow().unexpected
    );

    code_visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();

    // 6. Binary image preview renders files-image-view via readImageDataUrl.
    let calls_img = Rc::new(RefCell::new(Calls::default()));
    calls_img
        .borrow_mut()
        .images
        .insert("/fixture/project/hero.png".into(), data_png.into());
    let policy_img = Policy::new()
        .with_storage_path(staged.0.join("store-files-img.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(
                true,
                json!({ "file": "hero.png" }),
                updates("current", "current"),
            ),
            calls_img.clone(),
        ))
        .unwrap();
    let runtime_img = staged.runtime();
    let win_img = cx.add_window(|_, _| Empty);
    let mut sess_img = win_img
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(
                runtime_img,
                staged.0.join("mods/files"),
                policy_img,
                window,
                cx,
            )
            .unwrap();
            let _ = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();
    cx.run_until_parked();
    let img_tree = win_img
        .update(cx, |_, window, cx| sess_img.describe(window, cx).unwrap())
        .unwrap();
    win_img
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    assert!(
        calls_img.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls_img.borrow().unexpected
    );
    assert!(
        img_tree.contains("files-image-view"),
        "binary image preview missing files-image-view: {img_tree}"
    );
    assert!(
        img_tree.contains("PNG"),
        "binary image preview missing PNG badge: {img_tree}"
    );

    // 6b. SVG files render directly as images (files-image-view via readImageDataUrl), not source code.
    let svg_src = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32" viewBox="0 0 64 32"><rect width="64" height="32" fill="#3b82f6"/></svg>"##;
    let data_svg = crate::mod_files::encode_image_data_url("diagram.svg", svg_src.as_bytes()).unwrap();
    let calls_svg = Rc::new(RefCell::new(Calls::default()));
    calls_svg
        .borrow_mut()
        .images
        .insert("/fixture/project/diagram.svg".into(), data_svg.clone());
    calls_svg
        .borrow_mut()
        .files
        .insert("/fixture/project/diagram.svg".into(), svg_src.into());
    let policy_svg = Policy::new()
        .with_storage_path(staged.0.join("store-files-svg.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(
                true,
                json!({ "file": "diagram.svg" }),
                updates("current", "current"),
            ),
            calls_svg.clone(),
        ))
        .unwrap();
    let runtime_svg = staged.runtime();
    let win_svg = cx.add_window(|_, _| Empty);
    let mut sess_svg = win_svg
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(
                runtime_svg,
                staged.0.join("mods/files"),
                policy_svg,
                window,
                cx,
            )
            .unwrap();
            let _ = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();
    cx.run_until_parked();
    let svg_tree = win_svg
        .update(cx, |_, window, cx| sess_svg.describe(window, cx).unwrap())
        .unwrap();
    win_svg
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    assert!(
        calls_svg.borrow().unexpected.is_empty(),
        "unexpected host calls for svg: {:?}",
        calls_svg.borrow().unexpected
    );
    assert!(
        svg_tree.contains("files-image-view"),
        "SVG preview missing files-image-view: {svg_tree}"
    );
    assert!(
        svg_tree.contains("SVG"),
        "SVG preview missing SVG badge: {svg_tree}"
    );
    assert!(
        svg_tree.contains(&data_svg),
        "SVG preview missing encoded SVG data URL: {svg_tree}"
    );
    assert!(
        !svg_tree.contains("<svg"),
        "SVG preview must not display raw SVG source: {svg_tree}"
    );
    assert!(
        !svg_tree.contains("files-code-editor"),
        "SVG preview must not render source code editor: {svg_tree}"
    );

    // 7. Typora direct visual table cell editing, fenced code block card, and debounced auto-save.
    let spec_md =
        "| Name | Role |\n| :--- | ---: |\n| Alice | Dev |\n\n```rust\nfn demo() {}\n```\n";
    let calls_typora = Rc::new(RefCell::new(Calls::default()));
    calls_typora
        .borrow_mut()
        .files
        .insert("/fixture/project/SPEC.md".into(), spec_md.into());
    calls_typora
        .borrow_mut()
        .shared
        .insert("files.treeOpen".into(), json!(false));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-files-typora.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(
                    true,
                    json!({ "file": "SPEC.md" }),
                    updates("current", "current"),
                ),
                calls_typora.clone(),
            ))
            .unwrap(),
    );
    let runtime_typora = staged.runtime();
    let win_typora = cx.add_window(|window, cx| {
        RootedView(
            runtime_typora
                .try_load(&staged.0.join("mods/files"), window, cx)
                .unwrap(),
        )
    });
    let view_typora: gpui::Entity<gpui_shell::ScriptView> = win_typora
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut typora_visual = VisualTestContext::from_window(*win_typora.deref(), cx);
    typora_visual.update(|window, cx| window.draw(cx).clear(cx));
    typora_visual.run_until_parked();
    typora_visual.update(|window, cx| window.draw(cx).clear(cx));

    let typora_init_tree = typora_visual.update(|_, cx| {
        view_typora
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    for expected in [
        "files-md-table-0",
        "files-md-cell-0-h-0",
        "files-md-cell-0-0-1",
        "files-md-code-block-1",
        "files-md-code-lang-1",
        "files-md-code-body-1",
    ] {
        assert!(
            typora_init_tree.contains(expected),
            "Typora preview missing {expected}: {typora_init_tree}"
        );
    }

    // Click header cell (0, h, 0) ("Name"), type "!", wait for debounced auto-save without pressing Ctrl+S.
    typora_visual.simulate_click(point(px(80.), px(64.)), Modifiers::default());
    typora_visual.run_until_parked();
    typora_visual.update(|window, cx| window.draw(cx).clear(cx));
    let cell_open_tree = typora_visual.update(|_, cx| {
        view_typora
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        cell_open_tree.contains("files-md-table-cell-editor"),
        "clicking table cell must open inline input: {cell_open_tree}"
    );

    typora_visual.simulate_keystrokes("!");
    typora_visual.run_until_parked();
    typora_visual
        .executor()
        .advance_clock(std::time::Duration::from_millis(1000));
    typora_visual.run_until_parked();
    typora_visual.update(|window, cx| window.draw(cx).clear(cx));
    let autosaved_tree = typora_visual.update(|_, cx| {
        view_typora
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        autosaved_tree.contains("files-md-table-cell-editor"),
        "debounced auto-save must keep active cell editor open: {autosaved_tree}"
    );
    assert_eq!(
        calls_typora.borrow().writes.len(),
        1,
        "expected 1 debounced auto-save write: {:?}",
        calls_typora.borrow().writes
    );
    assert!(
        calls_typora.borrow().writes[0].1.contains("Name!"),
        "auto-saved table missing 'Name!': {:?}",
        calls_typora.borrow().writes
    );

    // Click fenced code block body below the table to open direct code-body editor (without raw ``` markers).
    typora_visual.simulate_click(point(px(120.), px(175.)), Modifiers::default());
    typora_visual.run_until_parked();
    typora_visual.update(|window, cx| window.draw(cx).clear(cx));
    let code_open_tree = typora_visual.update(|_, cx| {
        view_typora
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        code_open_tree.contains("files-md-code-editor"),
        "clicking code block body must open inline code editor: {code_open_tree}"
    );
    assert!(
        calls_typora.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls_typora.borrow().unexpected
    );

    typora_visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();

    // 8. Multi-file switching: same-language EditorState reuse and immediate cached Markdown restoration.
    let calls_switch = Rc::new(RefCell::new(Calls::default()));
    {
        let mut f = calls_switch.borrow_mut();
        f.files
            .insert("/fixture/project/README.md".into(), initial_md.into());
        f.files.insert(
            "/fixture/project/src/main.rs".into(),
            "fn main() {}\n".into(),
        );
        f.files.insert(
            "/fixture/project/src/lib.rs".into(),
            "pub fn lib_fn() -> usize { 42 }\n".into(),
        );
        f.shared.insert("files.treeOpen".into(), json!(false));
    }
    let switch_dir = staged.0.clone();
    std::fs::write(
        switch_dir.join("main.js"),
        r#"import Real from './mods/files/main.js';
import { div } from 'gpui-kit';
export default class SwitchTest extends Real {
  init(props, cx) {
    super.init(props, cx);
    this.trackedFile = null;
    this.trackedCode = null;
    this.codeReusedCount = 0;
  }
  render(cx) {
    const out = super.render(cx);
    if (this.file && !this.loadingFile && !this.fileError) {
      if (this.trackedFile !== this.file) {
        if (this.trackedFile && this.trackedCode && this.code && this.trackedCode === this.code) {
          this.codeReusedCount++;
        }
        this.trackedFile = this.file;
        this.trackedCode = this.code;
      } else if (!this.trackedCode && this.code) {
        this.trackedCode = this.code;
      }
    }
    return div()
      .size_full()
      .id(`switch-reused-${this.codeReusedCount}`)
      .on_key_down((e, cx) => {
        if (e.key === "1") this.show("README.md", cx);
        else if (e.key === "2") this.show("src/main.rs", cx);
        else if (e.key === "3") this.show("src/lib.rs", cx);
      })
      .child(out);
  }
}
"#,
    )
    .unwrap();
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-files-switch.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(
                    true,
                    json!({ "file": "README.md" }),
                    updates("current", "current"),
                ),
                calls_switch.clone(),
            ))
            .unwrap(),
    );
    let runtime_switch = staged.runtime();
    let win_switch = cx.add_window(|window, cx| {
        RootedView(runtime_switch.try_load(&switch_dir, window, cx).unwrap())
    });
    let view_switch: gpui::Entity<gpui_shell::ScriptView> = win_switch
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut switch_visual = VisualTestContext::from_window(*win_switch.deref(), cx);
    switch_visual.update(|window, cx| window.draw(cx).clear(cx));
    switch_visual.run_until_parked();
    switch_visual.update(|window, cx| window.draw(cx).clear(cx));

    // Focus the panel cleanly, then switch to src/main.rs -> src/lib.rs (same Rust language).
    switch_visual.simulate_click(point(px(20.), px(20.)), Modifiers::default());
    switch_visual.simulate_keystrokes("2");
    switch_visual.run_until_parked();
    switch_visual.update(|window, cx| window.draw(cx).clear(cx));
    let main_tree = switch_visual.update(|_, cx| {
        view_switch
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        main_tree.contains("text \"main.rs\""),
        "expected main.rs in tree: {main_tree}"
    );
    assert!(
        main_tree.contains("files-code-view"),
        "expected files-code-view for src/main.rs: {main_tree}"
    );
    assert!(
        !main_tree.contains("Loading file"),
        "must not flash loading indicator: {main_tree}"
    );

    switch_visual.simulate_keystrokes("3");
    switch_visual.run_until_parked();
    switch_visual.update(|window, cx| window.draw(cx).clear(cx));
    let lib_tree = switch_visual.update(|_, cx| {
        view_switch
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        lib_tree.contains("text \"lib.rs\""),
        "expected lib.rs in tree: {lib_tree}"
    );
    assert!(
        lib_tree.contains("files-code-view"),
        "expected files-code-view for src/lib.rs: {lib_tree}"
    );
    assert!(
        lib_tree.contains("switch-reused-1"),
        "expected EditorState reuse across Rust files: {lib_tree}"
    );

    // Switching back to cached README.md updates synchronously on the first draw before async tasks run.
    switch_visual.simulate_keystrokes("1");
    switch_visual.update(|window, cx| window.draw(cx).clear(cx));
    let cached_md_tree = switch_visual.update(|_, cx| {
        view_switch
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        cached_md_tree.contains("files-md-view"),
        "cached Markdown must render on first frame: {cached_md_tree}"
    );
    assert!(
        cached_md_tree.contains("# Title"),
        "cached Markdown content missing on first frame: {cached_md_tree}"
    );
    assert!(
        !cached_md_tree.contains("Loading file"),
        "cached Markdown switch must not flash Loading: {cached_md_tree}"
    );

    switch_visual.run_until_parked();
    assert!(
        calls_switch.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls_switch.borrow().unexpected
    );
    assert!(
        calls_switch
            .borrow()
            .reads
            .iter()
            .any(|p| p.ends_with("src/main.rs")),
        "expected read of src/main.rs"
    );
    assert!(
        calls_switch
            .borrow()
            .reads
            .iter()
            .any(|p| p.ends_with("src/lib.rs")),
        "expected read of src/lib.rs"
    );

    switch_visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}

