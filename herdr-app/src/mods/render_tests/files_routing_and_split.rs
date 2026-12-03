use super::*;

#[gpui::test]
fn files_open_request_loads_external_path_and_peek_ctrl_clicks_files(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1. Files mod consumes shared("files.open_request") for an external absolute path outside workspace root.
    let calls_files = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = calls_files.borrow_mut();
        c.files.insert(
            "/tmp/external-notes/sample.rs".into(),
            "fn one() {}\nfn two() {}\nfn three() {}\n".into(),
        );
        c.shared.insert(
            "files.open_request".into(),
            json!({ "seq": 1, "path": "/tmp/external-notes/sample.rs", "line": 2, "end_line": 2 }),
        );
    }
    let files_values = fixture(false, json!({}), updates("current", "current"));
    let files_policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-ext.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(files_values, calls_files.clone()))
        .unwrap();
    let files_rt = staged.runtime();
    let files_root = staged.wrapper("mods/files", "");
    let w1 = cx.add_window(|_, _| Empty);
    let mut tree = String::new();
    w1.update(cx, |_, window, cx| {
        let mut session =
            DescriptionSession::load(files_rt, files_root, files_policy, window, cx).unwrap();
        let _ = session.describe(window, cx).unwrap();
        tree = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        tree.contains("sample.rs"),
        "external filename missing in files toolbar: {tree}"
    );
    assert!(
        tree.contains("/tmp/external-notes"),
        "external dir badge missing in files toolbar: {tree}"
    );

    // 2. Peek mod opens file links on both direct left-click and Ctrl+left-click (and ignores Alt/Shift-click).
    let calls_peek = Rc::new(RefCell::new(Calls::default()));
    let mut peek_values = fixture(
        true,
        json!({ "terminal": "a1", "acp": true }),
        updates("current", "current"),
    );
    peek_values.insert(
        "terminals".into(),
        json!([{ "address": "a1", "acp": true, "state": "live", "cwd": "/fixture/project", "status": "idle" }]),
    );
    let peek_policy = Policy::new()
        .with_storage_path(staged.0.join("store-peek-link.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(peek_values, calls_peek.clone()))
        .unwrap();
    let peek_rt = staged.runtime();
    let peek_root = staged.wrapper(
        "mods/peek",
        r#"
            this.handleMarkdownLinkClick("herdr-file://src/window.rs:42", { button: "left", ctrl: false, meta: false, shift: true, alt: false }, cx);
            this.handleMarkdownLinkClick("herdr-file://src/window.rs:42", { button: "left", ctrl: false, meta: false, shift: false, alt: false }, cx);
            this.handleMarkdownLinkClick("herdr-file://src/window.rs:42-48", { button: "left", ctrl: true, meta: false, shift: false, alt: false }, cx);
        "#,
    );
    let w2 = cx.add_window(|_, _| Empty);
    w2.update(cx, |_, window, cx| {
        let mut session =
            DescriptionSession::load(peek_rt, peek_root, peek_policy, window, cx).unwrap();
        let _ = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    let open_calls: Vec<_> = calls_peek
        .borrow()
        .effects
        .iter()
        .filter(|(name, args)| {
            name == "run" && args.first().and_then(Value::as_str) == Some("files.open")
        })
        .cloned()
        .collect();
    assert_eq!(
        open_calls.len(),
        2,
        "both direct left-click and Ctrl+left-click should trigger files.open (ignoring Shift+click): {open_calls:?}"
    );
    let direct_args = &open_calls[0].1[1];
    assert_eq!(direct_args["path"], json!("src/window.rs"));
    assert_eq!(direct_args["line"], json!(42));
    let args = &open_calls[1].1[1];
    assert_eq!(args["path"], json!("src/window.rs"));
    assert_eq!(args["line"], json!(42));
    assert_eq!(args["end_line"], json!(48));
    assert_eq!(args["cwd"], json!("/fixture/project"));
}

#[gpui::test]
fn file_link_right_click_opens_file_menu_and_local_files_offer_external_actions(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1. Right-clicking a file link in peek opens the "file" context menu (and never jumps externally).
    let calls_peek = Rc::new(RefCell::new(Calls::default()));
    let mut peek_values = fixture(
        true,
        json!({ "terminal": "a1", "acp": true }),
        updates("current", "current"),
    );
    peek_values.insert(
        "terminals".into(),
        json!([{ "address": "a1", "acp": true, "state": "live", "cwd": "/fixture/project", "status": "idle" }]),
    );
    let peek_policy = Policy::new()
        .with_storage_path(staged.0.join("store-peek-rclick.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(peek_values, calls_peek.clone()))
        .unwrap();
    let peek_rt = staged.runtime();
    let peek_root = staged.wrapper(
        "mods/peek",
        r#"
            this.handleMarkdownLinkClick("herdr-file://src/window.rs:42-48", { button: "right", ctrl: false, meta: false, shift: false, alt: false }, cx);
        "#,
    );
    let w1 = cx.add_window(|_, _| Empty);
    w1.update(cx, |_, window, cx| {
        let mut session =
            DescriptionSession::load(peek_rt, peek_root, peek_policy, window, cx).unwrap();
        let _ = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    let effects = calls_peek.borrow().effects.clone();
    assert!(
        !effects.iter().any(|(name, _)| name == "run"),
        "right-clicking a file link must not immediately run open/external commands: {effects:?}"
    );
    let overlay_call = effects
        .iter()
        .find(|(name, _)| name == "openOverlay")
        .expect("right-clicking a file link should open the file context menu");
    let spec = &overlay_call.1[0];
    assert_eq!(spec["mod"], json!("menu"));
    assert_eq!(spec["props"]["tab"], json!("file"));
    assert_eq!(spec["props"]["target"]["fromLink"], json!(true));
    assert_eq!(spec["props"]["target"]["path"], json!("src/window.rs"));
    assert_eq!(spec["props"]["target"]["absolutePath"], json!("/fixture/project/src/window.rs"));
    assert_eq!(spec["props"]["target"]["relativePath"], json!("src/window.rs"));
    assert_eq!(spec["props"]["target"]["line"], json!(42));
    assert_eq!(spec["props"]["target"]["endLine"], json!(48));

    // 2. Local file context menu offers internal open, external default app, file manager reveal, and copy actions.
    let mut local_menu_values = fixture(
        true,
        json!({
            "overlay": "menu",
            "tab": "file",
            "target": {
                "path": "src/window.rs",
                "absolutePath": "/fixture/project/src/window.rs",
                "relativePath": "src/window.rs",
                "cwd": "/fixture/project",
                "fromLink": true,
            }
        }),
        updates("current", "current"),
    );
    let local_menu_tree =
        describe_with_values(cx, &staged, "mods/menu", local_menu_values.clone(), None).unwrap();
    for expected in [
        "Open in Files panel",
        "Open with default app",
        "Reveal in file manager",
        "Copy absolute path",
        "Copy relative path",
    ] {
        assert!(
            local_menu_tree.contains(expected),
            "local file menu missing {expected:?}: {local_menu_tree}"
        );
    }

    // 3. Remote file context menu omits local-only external open / file manager actions.
    local_menu_values.insert(
        "props".into(),
        json!({
            "overlay": "menu",
            "tab": "file",
            "target": {
                "path": "src/window.rs",
                "absolutePath": "/srv/project/src/window.rs",
                "relativePath": "src/window.rs",
                "on": "devbox",
                "cwd": "/srv/project",
                "fromLink": true,
            }
        }),
    );
    let remote_menu_tree =
        describe_with_values(cx, &staged, "mods/menu", local_menu_values, None).unwrap();
    assert!(remote_menu_tree.contains("Open in Files panel"), "{remote_menu_tree}");
    assert!(remote_menu_tree.contains("Copy absolute path"), "{remote_menu_tree}");
    assert!(!remote_menu_tree.contains("Open with default app"), "{remote_menu_tree}");
    assert!(!remote_menu_tree.contains("Reveal in file manager"), "{remote_menu_tree}");

    // 4. Files toolbar exposes local external open and reveal buttons for a local file.
    let mut files_values = fixture(true, json!({}), updates("current", "current"));
    files_values.insert("spaces".into(), json!([{ "id": "s1", "name": "proj", "folder": "/fixture/project", "active": true }]));
    let files_calls = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = files_calls.borrow_mut();
        c.files.insert("/fixture/project/README.md".into(), "# Hello\n".into());
    }
    let files_policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-toolbar.json"))
        .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
        .with_host_module(module(files_values, files_calls))
        .unwrap();
    let files_rt = staged.runtime();
    let files_root = staged.wrapper(
        "mods/files",
        r##"
            this.root = "/fixture/project";
            this.on = null;
            this.file = "README.md";
            this.liveText = "# Hello\n";
            this.loadingFile = false;
            this.fileError = null;
        "##,
    );
    let mut files_tree = String::new();
    let w2 = cx.add_window(|_, _| Empty);
    w2.update(cx, |_, window, cx| {
        let mut session =
            DescriptionSession::load(files_rt, files_root, files_policy, window, cx).unwrap();
        files_tree = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    assert!(files_tree.contains("files-reveal"), "toolbar missing reveal button: {files_tree}");
    assert!(files_tree.contains("files-open-external"), "toolbar missing external open button: {files_tree}");
    assert!(files_tree.contains("mods/files/external-link.svg"), "toolbar missing external-link icon: {files_tree}");

    // 5. ACP permission item renders cleanly in zh-CN and omits empty trailing shortcut nodes.
    let mut perm_menu_values = fixture(
        true,
        json!({
            "overlay": "menu",
            "tab": "pane",
            "target": { "pane": "p1", "terminal": "a1" }
        }),
        updates("current", "current"),
    );
    perm_menu_values.insert("settings".into(), json!({ "language": "zh-CN" }));
    perm_menu_values.insert(
        "terminals".into(),
        json!([{
            "address": "a1",
            "acp": true,
            "agent": "claude",
            "state": "live",
            "mode": "bypassPermissions",
            "status": "idle",
            "cwd": "/fixture/project",
            "labels": {}
        }]),
    );
    perm_menu_values.insert(
        "panes".into(),
        json!([{ "pane": "p1", "tab": "t1", "terminal": "a1", "acp": true, "status": "idle", "focused": true }]),
    );
    let perm_tree =
        describe_with_values(cx, &staged, "mods/menu", perm_menu_values, None).unwrap();
    assert!(
        perm_tree.contains("✓ dangerously-skip-permissions（恢复默认）"),
        "zh-CN bypass permission label should render in full: {perm_tree}"
    );
}

#[gpui::test]
fn files_switching_between_cached_code_and_markdown_via_open_request_never_errors_in_render(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let calls = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = calls.borrow_mut();
        c.files.insert(
            "/tmp/switch-a.rs".into(),
            "fn alpha() {}\nfn beta() {}\nfn gamma() {}\n".into(),
        );
        c.files.insert(
            "/tmp/switch-b.md".into(),
            "# Title\n\nBody paragraph.\n".into(),
        );
        c.files
            .insert("/tmp/switch-c.js".into(), "export const ok = 42;\n".into());
        c.shared.insert(
            "files.open_request".into(),
            json!({ "seq": 1, "path": "/tmp/switch-a.rs", "line": 2, "end_line": 2 }),
        );
    }

    let values = fixture(false, json!({}), updates("current", "current"));
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-switch.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let rt = staged.runtime();
    let root = staged.wrapper("mods/files", "");
    let w = cx.add_window(|_, _| Empty);

    let mut session_slot = None;
    w.update(cx, |_, window, cx| {
        let mut session = DescriptionSession::load(rt, root, policy, window, cx).unwrap();
        let _ = session.describe(window, cx).unwrap();
        session_slot = Some(session);
    })
    .unwrap();
    cx.run_until_parked();

    let mut session = session_slot.unwrap();
    let mut tree_a = String::new();
    w.update(cx, |_, window, cx| {
        tree_a = session.describe(window, cx).unwrap();
    })
    .unwrap();
    assert!(
        tree_a.contains("switch-a.rs"),
        "initial file A missing: {tree_a}"
    );

    // Switch to Markdown file B (releases code EditorState).
    calls.borrow_mut().shared.insert(
        "files.open_request".into(),
        json!({ "seq": 2, "path": "/tmp/switch-b.md" }),
    );
    w.update(cx, |_, window, cx| {
        let _ = session.describe(window, cx).unwrap();
    })
    .unwrap();
    cx.run_until_parked();
    let mut tree_b = String::new();
    w.update(cx, |_, window, cx| {
        tree_b = session.describe(window, cx).unwrap();
    })
    .unwrap();
    assert!(
        tree_b.contains("switch-b.md"),
        "file B missing after switch: {tree_b}"
    );

    // Switch BACK to cached Rust file A with a line jump: previously threw
    // `EditorState.new(...) cannot run during render` inside `render(cx)`.
    calls.borrow_mut().shared.insert(
        "files.open_request".into(),
        json!({ "seq": 3, "path": "/tmp/switch-a.rs", "line": 3, "end_line": 3 }),
    );
    w.update(cx, |_, window, cx| {
        let _ = session.describe(window, cx).unwrap();
    })
    .unwrap();
    cx.run_until_parked();
    let mut tree_a2 = String::new();
    w.update(cx, |_, window, cx| {
        tree_a2 = session.describe(window, cx).unwrap();
    })
    .unwrap();
    assert!(
        tree_a2.contains("switch-a.rs"),
        "cached file A missing after switch back: {tree_a2}"
    );
    assert!(
        !tree_a2.contains("Loading file"),
        "cached file A stuck loading: {tree_a2}"
    );
    assert!(
        !tree_a2.contains("Preparing editor"),
        "cached file A editor failed to build: {tree_a2}"
    );

    // Switch to JS file C (different language signature) and back to cached A.
    calls.borrow_mut().shared.insert(
        "files.open_request".into(),
        json!({ "seq": 4, "path": "/tmp/switch-c.js" }),
    );
    w.update(cx, |_, window, cx| {
        let _ = session.describe(window, cx).unwrap();
    })
    .unwrap();
    cx.run_until_parked();
    let mut tree_c = String::new();
    w.update(cx, |_, window, cx| {
        tree_c = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        tree_c.contains("switch-c.js"),
        "file C missing after switch: {tree_c}"
    );
    assert!(
        !tree_c.contains("Loading file"),
        "file C stuck loading: {tree_c}"
    );
    assert!(
        !tree_c.contains("Preparing editor"),
        "file C editor failed to build: {tree_c}"
    );
}

#[gpui::test]
fn files_wakes_via_next_command_open_request_without_refresh(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let calls = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = calls.borrow_mut();
        c.files
            .insert("/tmp/wake-a.rs".into(), "fn wake_a() {}\n".into());
        c.files.insert(
            "/tmp/wake-b.py".into(),
            "def wake_b():\n    return 1\n".into(),
        );
    }

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<String>();
    let values = fixture(false, json!({}), updates("current", "current"));
    let host_mod = module(values, calls.clone()).async_function("nextCommand", move |_| {
        let rx = cmd_rx.clone();
        Ok(async move {
            rx.recv()
                .await
                .map(HostValue::Str)
                .map_err(|_| gpui_shell::HostError::new("closed"))
        })
    });
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-wake.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(host_mod)
        .unwrap();
    let rt = staged.runtime();
    let root = staged.wrapper("mods/files", "");
    let w = cx.add_window(|_, _| Empty);

    let mut session_slot = None;
    w.update(cx, |_, window, cx| {
        let mut session = DescriptionSession::load(rt, root, policy, window, cx).unwrap();
        let initial = session.describe(window, cx).unwrap();
        assert!(
            initial.contains("Select a file"),
            "expected empty detail pane initially: {initial}"
        );
        session_slot = Some(session);
    })
    .unwrap();
    cx.run_until_parked();

    // Deliver open_request ONLY via nextCommand() — no runtime.refresh() before run_until_parked().
    calls.borrow_mut().shared.insert(
        "files.open_request".into(),
        json!({ "seq": 1, "path": "/tmp/wake-a.rs", "line": 1, "end_line": 1 }),
    );
    cmd_tx.try_send("open_request".into()).unwrap();
    cx.run_until_parked();

    let mut session = session_slot.unwrap();
    let mut tree_a = String::new();
    w.update(cx, |_, window, cx| {
        tree_a = session.describe(window, cx).unwrap();
    })
    .unwrap();
    assert!(
        tree_a.contains("wake-a.rs"),
        "file A did not open via nextCommand: {tree_a}"
    );
    assert!(
        !tree_a.contains("Select a file"),
        "detail pane stayed empty: {tree_a}"
    );

    // Switch to file B via nextCommand() alone.
    calls.borrow_mut().shared.insert(
        "files.open_request".into(),
        json!({ "seq": 2, "path": "/tmp/wake-b.py", "line": 2, "end_line": 2 }),
    );
    cmd_tx.try_send("open_request".into()).unwrap();
    cx.run_until_parked();

    let mut tree_b = String::new();
    w.update(cx, |_, window, cx| {
        tree_b = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        tree_b.contains("wake-b.py"),
        "file B did not open via nextCommand: {tree_b}"
    );
    assert!(
        !tree_b.contains("Loading file"),
        "file B stuck loading: {tree_b}"
    );
}

#[gpui::test]
fn files_switching_agent_a_to_b_and_back_to_a_restores_open_file_without_hanging_on_loading(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let calls = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = calls.borrow_mut();
        c.files.insert(
            "/fixture/agent-a/src/app.rs".into(),
            "fn from_agent_a() {}\n".into(),
        );
        c.files
            .insert("/fixture/agent-b/README.md".into(), "# Agent B\n".into());
    }

    // Dynamic host module so we can switch active space/focused agent between renders.
    let active_agent = Rc::new(RefCell::new("a"));
    let mut base = fixture(false, json!({}), updates("current", "current"));
    let base_mod = module(base.clone(), calls.clone());
    let _ = base_mod;
    let a_flag = active_agent.clone();
    let a_flag2 = active_agent.clone();
    let a_flag3 = active_agent.clone();
    let values_ref = Rc::new(RefCell::new(std::mem::take(&mut base)));
    let make_dyn_module = {
        let calls = calls.clone();
        let values_ref = values_ref.clone();
        move || {
            let mut m = module(values_ref.borrow().clone(), calls.clone());
            let f1 = a_flag.clone();
            m = m.function("spaces", move |_| {
                let is_a = *f1.borrow() == "a";
                Ok(to_host(&json!([
                    { "id": "sa", "name": "Agent A", "folder": "/fixture/agent-a", "machine": null, "active": is_a, "index": 0 },
                    { "id": "sb", "name": "Agent B", "folder": "/fixture/agent-b", "machine": null, "active": !is_a, "index": 1 }
                ])))
            });
            let f2 = a_flag2.clone();
            m = m.function("panes", move |_| {
                let is_a = *f2.borrow() == "a";
                Ok(to_host(&json!([
                    { "pane": "pa", "terminal": "ta", "cwd": "/fixture/agent-a", "focused": is_a },
                    { "pane": "pb", "terminal": "tb", "cwd": "/fixture/agent-b", "focused": !is_a }
                ])))
            });
            let f3 = a_flag3.clone();
            m = m.function("focused", move |_| {
                let is_a = *f3.borrow() == "a";
                Ok(to_host(&if is_a {
                    json!({ "pane": "pa", "terminal": "ta", "cwd": "/fixture/agent-a", "agent": "ta" })
                } else {
                    json!({ "pane": "pb", "terminal": "tb", "cwd": "/fixture/agent-b", "agent": "tb" })
                }))
            });
            m
        }
    };

    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-agent-switch.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(make_dyn_module())
        .unwrap();
    let rt = staged.runtime();
    // Open `src/app.rs` in Agent A during init.
    let root = staged.wrapper(
        "mods/files",
        r#"
            this.show("src/app.rs", cx);
        "#,
    );
    let w = cx.add_window(|_, _| Empty);

    let mut session_slot = None;
    w.update(cx, |_, window, cx| {
        let mut session = DescriptionSession::load(rt, root, policy, window, cx).unwrap();
        let _ = session.describe(window, cx).unwrap();
        session_slot = Some(session);
    })
    .unwrap();
    cx.run_until_parked();

    let mut session = session_slot.unwrap();
    let mut tree_a1 = String::new();
    w.update(cx, |_, window, cx| {
        tree_a1 = session.describe(window, cx).unwrap();
    })
    .unwrap();
    assert!(
        tree_a1.contains("app.rs"),
        "Agent A initial file missing: {tree_a1}"
    );
    assert!(
        !tree_a1.contains("Loading file"),
        "Agent A initial file stuck loading: {tree_a1}"
    );

    // Switch to Agent B.
    *active_agent.borrow_mut() = "b";
    w.update(cx, |_, window, cx| {
        let _ = session.describe(window, cx).unwrap();
    })
    .unwrap();
    cx.run_until_parked();

    // Switch back to Agent A: previously `show(saved.file, cx)` ran inside render() and threw
    // on `cx.notify()` after setting `loadingFile = true`, leaving "Loading file…" forever.
    *active_agent.borrow_mut() = "a";
    w.update(cx, |_, window, cx| {
        let _ = session.describe(window, cx).unwrap();
    })
    .unwrap();
    cx.run_until_parked();
    let mut tree_a2 = String::new();
    w.update(cx, |_, window, cx| {
        tree_a2 = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    assert!(
        tree_a2.contains("app.rs"),
        "Agent A restored file missing: {tree_a2}"
    );
    assert!(
        !tree_a2.contains("Loading file"),
        "Agent A restored file stuck on Loading file: {tree_a2}"
    );
    assert!(
        !tree_a2.contains("Preparing editor"),
        "Agent A restored editor failed to build: {tree_a2}"
    );
}


#[gpui::test]
fn files_markdown_split_syncs_vertical_scroll_bidirectionally(cx: &mut TestAppContext) {
    use gpui::{Modifiers, VisualTestContext, point, px};
    use std::ops::Deref;

    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // Build a long Markdown document so both left source editor and right preview overflow vertically.
    let long_md = (1..=30)
        .map(|i| {
            format!(
                "## Section {i}\n\nParagraph content for section {i} with enough detail to span multiple wrapped lines in the split preview pane and exercise vertical scroll synchronization cleanly across both panes.\n\n- Item A for section {i}\n- Item B for section {i}\n- Item C for section {i}\n"
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let calls = Rc::new(RefCell::new(Calls::default()));
    calls
        .borrow_mut()
        .files
        .insert("/fixture/project/README.md".into(), long_md);
    calls
        .borrow_mut()
        .shared
        .insert("files.treeOpen".into(), json!(false));
    calls
        .borrow_mut()
        .shared
        .insert("files.mdMode".into(), json!("split"));

    let wrapper_dir = staged.0.clone();
    std::fs::write(
        wrapper_dir.join("main.js"),
        r#"import Real from './mods/files/main.js';
import { div } from 'gpui-kit';
import { setShared } from 'herdr';
export default class SplitScrollProbe extends Real {
  render(cx) {
    const base = super.render(cx);
    return div().size_full().relative().child(base).child(
      div()
        .id("test-scroll-probe-btn")
        .absolute()
        .top(0)
        .left(0)
        .w(8)
        .h(8)
        .on_click(() => {
          setShared("test.scrollProbe", {
            leftOff: this.code?.scroll_offset?.() ?? null,
            leftMax: this.code?.max_scroll_offset?.() ?? null,
            rightOff: this.mdScrollHandle?.offset?.() ?? null,
            rightMax: this.mdScrollHandle?.max_offset?.() ?? null,
          });
        })
    );
  }
}
"#,
    )
    .unwrap();

    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-files-split-scroll-sync.json"))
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
                calls.clone(),
            ))
            .unwrap(),
    );

    let runtime = staged.runtime();
    let win = cx.add_window(|window, cx| {
        RootedView(runtime.try_load(&wrapper_dir, window, cx).unwrap())
    });
    let mut visual = VisualTestContext::from_window(*win.deref(), cx);
    for _ in 0..4 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }

    let read_probe = |visual: &mut VisualTestContext| -> serde_json::Value {
        visual.simulate_click(point(px(4.), px(4.)), Modifiers::default());
        visual.run_until_parked();
        calls
            .borrow()
            .shared
            .get("test.scrollProbe")
            .cloned()
            .expect("probe button should populate test.scrollProbe")
    };

    let initial = read_probe(&mut visual);
    let left_max = initial["leftMax"]["y"].as_f64().unwrap_or(0.0);
    let right_max = initial["rightMax"]["y"].as_f64().unwrap_or(0.0);
    assert!(
        left_max > 50.0,
        "left editor should overflow vertically: {initial}"
    );
    assert!(
        right_max > 50.0,
        "right preview should overflow vertically: {initial}"
    );

    // 1. Scroll the left pane (code editor) via mouse wheel and verify right preview follows.
    let bounds = visual.update(|window, _| window.viewport_size());
    let left_pt = point(bounds.width * 0.25, bounds.height * 0.5);
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: left_pt,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-1200.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    for _ in 0..3 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }

    let after_left = read_probe(&mut visual);
    let left_y = after_left["leftOff"]["y"].as_f64().unwrap_or(0.0);
    let right_y = after_left["rightOff"]["y"].as_f64().unwrap_or(0.0);
    assert!(
        left_y < -100.0,
        "left editor should have scrolled down: {after_left}"
    );
    assert!(
        right_y < -50.0,
        "right preview should have followed left scroll: {after_left}"
    );
    let left_ratio = -left_y / after_left["leftMax"]["y"].as_f64().unwrap();
    let right_ratio = -right_y / after_left["rightMax"]["y"].as_f64().unwrap();
    assert!(
        (left_ratio - right_ratio).abs() < 0.02,
        "left/right scroll progress should match after scrolling left: left={left_ratio:.3} right={right_ratio:.3} ({after_left})"
    );

    // Wait past the echo suppression window before scrolling the opposite pane.
    std::thread::sleep(std::time::Duration::from_millis(130));

    // 2. Scroll the right pane (markdown preview) via mouse wheel and verify left editor follows.
    let right_pt = point(bounds.width * 0.75, bounds.height * 0.5);
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: right_pt,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-250.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    for _ in 0..4 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }

    let after_right = read_probe(&mut visual);
    let left_y2 = after_right["leftOff"]["y"].as_f64().unwrap_or(0.0);
    let right_y2 = after_right["rightOff"]["y"].as_f64().unwrap_or(0.0);
    assert!(
        right_y2 < right_y - 50.0,
        "right preview should have scrolled further down: before={right_y} after={after_right}"
    );
    assert!(
        left_y2 < left_y - 100.0,
        "left editor should have followed right scroll: before={left_y} after={after_right}"
    );
    let left_ratio2 = -left_y2 / after_right["leftMax"]["y"].as_f64().unwrap();
    let right_ratio2 = -right_y2 / after_right["rightMax"]["y"].as_f64().unwrap();
    assert!(
        (left_ratio2 - right_ratio2).abs() < 0.02,
        "left/right scroll progress should match after scrolling right: left={left_ratio2:.3} right={right_ratio2:.3} ({after_right})"
    );
}
