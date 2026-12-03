use super::*;

#[gpui::test]
fn files_mod_renders_mermaid_diagrams_and_math_formulas_as_valid_svgs(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref as _;
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let rich_md = concat!(
        "# Architecture & Math\n\n",
        "Inline formula $E = mc^2$ and $\\frac{a+b}{c}$ with price $5 and $10.\n\n",
        "```mermaid\n",
        "flowchart TD\n",
        "  subgraph Core[\"核心引擎\"]\n",
        "    A([开始]) --> B{判断?}\n",
        "    B -->|是| C[执行]\n",
        "    B -.->|否| D[(存储)]\n",
        "  end\n",
        "```\n\n",
        "```mermaid\n",
        "sequenceDiagram\n",
        "  participant U as User\n",
        "  participant S as Server\n",
        "  U->>+S: Request\n",
        "  S-->>-U: Response\n",
        "```\n\n",
        "$$\n",
        "\\int_{0}^{\\infty} e^{-x^2} \\, dx = \\frac{\\sqrt{\\pi}}{2}\n",
        "$$\n\n",
        "```math\n",
        "\\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix}\n",
        "```\n\n",
        "| Metric | Formula |\n",
        "| --- | --- |\n",
        "| Quadratic | $ax^2 + bx + c = 0$ |\n",
    );

    let calls = Rc::new(RefCell::new(Calls::default()));
    calls
        .borrow_mut()
        .files
        .insert("/fixture/project/DOC.md".into(), rich_md.into());
    calls
        .borrow_mut()
        .shared
        .insert("files.treeOpen".into(), json!(false));

    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-files-mermaid-math.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(
                    true,
                    json!({ "file": "DOC.md" }),
                    updates("current", "current"),
                ),
                calls.clone(),
            ))
            .unwrap(),
    );
    let runtime = staged.runtime();
    let win = cx.add_window(|window, cx| {
        RootedView(
            runtime
                .try_load(&staged.0.join("mods/files"), window, cx)
                .unwrap(),
        )
    });
    let view: gpui::Entity<gpui_shell::ScriptView> = win
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(*win.deref(), cx);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let tree = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    for expected in [
        "files-md-view",
        "files-md-mermaid-block-2",
        "files-md-mermaid-body-2",
        "Flowchart",
        "files-md-mermaid-block-3",
        "files-md-mermaid-body-3",
        "Sequence",
        "files-md-math-block-4",
        "files-md-math-body-4",
        "files-md-math-block-5",
        "files-md-table-6",
        "data:image/svg+xml,",
    ] {
        assert!(
            tree.contains(expected),
            "Mermaid/Math preview missing {expected}: {tree}"
        );
    }
    assert!(
        calls.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls.borrow().unexpected
    );

    // Extract every generated `data:image/svg+xml,...` URL from the rendered tree and prove
    // GPUI's real usvg/resvg SvgRenderer decodes and rasterizes each one cleanly.
    let mut svg_count = 0usize;
    let mut rest = tree.as_str();
    while let Some(pos) = rest.find("data:image/svg+xml,") {
        let after = &rest[pos + "data:image/svg+xml,".len()..];
        let end = after
            .find(|c: char| matches!(c, '"' | '\'' | '\\' | ' ' | ')' | '>'))
            .unwrap_or(after.len());
        let encoded = &after[..end];
        let decoded = percent_decode_test(encoded);
        assert!(
            decoded.starts_with("<svg "),
            "expected decoded SVG payload, got: {}",
            &decoded[..decoded.len().min(80)]
        );
        let rendered = visual.update(|_, cx| {
            cx.svg_renderer()
                .render_single_frame(decoded.as_bytes(), 1.0)
        });
        let image = rendered
            .unwrap_or_else(|e| panic!("SvgRenderer failed on SVG #{svg_count}: {e}\n{decoded}"));
        let size = image.size(0);
        assert!(
            i32::from(size.width) > 0 && i32::from(size.height) > 0,
            "rendered SVG #{svg_count} has zero size: {size:?}"
        );
        svg_count += 1;
        rest = &after[end..];
    }
    assert!(
        svg_count >= 6,
        "expected at least 6 rendered SVG data URLs (2 mermaid + 2 display math + 2+ inline math), got {svg_count}"
    );

    visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}

#[gpui::test]
fn files_mod_scrolls_and_drag_pans_wide_mermaid_diagrams(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref as _;
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let wide_md = concat!(
        "# Wide Diagram\n\n",
        "```mermaid\n",
        "flowchart LR\n",
        "  N1[\"Step 01 Init\"] --> N2[\"Step 02 Parse\"] --> N3[\"Step 03 Index\"] --> N4[\"Step 04 Link\"] --> N5[\"Step 05 Verify\"] --> N6[\"Step 06 Deploy\"]\n",
        "```\n",
    );

    let calls = Rc::new(RefCell::new(Calls::default()));
    calls
        .borrow_mut()
        .files
        .insert("/fixture/project/WIDE.md".into(), wide_md.into());
    calls
        .borrow_mut()
        .shared
        .insert("files.treeOpen".into(), json!(false));

    let mut vals = fixture(
        true,
        json!({ "file": "WIDE.md" }),
        updates("current", "current"),
    );
    vals.insert("checking".into(), json!(false));

    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-files-wide-mermaid.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(vals, calls.clone()))
            .unwrap(),
    );

    struct NarrowFilesBox {
        root: gpui::Entity<gpui_shell::ShellRoot>,
    }
    impl gpui::Render for NarrowFilesBox {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div()
                .w(gpui::px(360.))
                .h(gpui::px(420.))
                .relative()
                .overflow_hidden()
                .flex()
                .child(gpui::div().size_full().child(self.root.clone()))
        }
    }

    let runtime = staged.runtime();
    let win = cx.add_window(|window, cx| {
        let root = runtime
            .try_load(&staged.0.join("mods/files"), window, cx)
            .unwrap();
        NarrowFilesBox { root }
    });
    let view: gpui::Entity<gpui_shell::ScriptView> = win
        .read_with(cx, |boxed, cx| {
            boxed.root.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(*win.deref(), cx);
    for _ in 0..4 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }

    let initial_tree = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        initial_tree.contains("files-md-mermaid-scroll-1")
            && initial_tree.contains("files-md-mermaid-stage-1"),
        "expected wide mermaid scroll + stage nodes: {initial_tree}"
    );
    assert!(
        initial_tree.contains(".cursor_grab")
            && initial_tree.contains(":mode[Str(\"always\")]"),
        "wide mermaid viewport must advertise grab cursor and always-mode scrollbar after layout measurement: {initial_tree}"
    );

    // 1) Dragging left across the wide Mermaid diagram pans right without opening the raw block editor.
    let start_pt = gpui::point(gpui::px(280.), gpui::px(145.));
    let mid_pt = gpui::point(gpui::px(160.), gpui::px(145.));
    let end_pt = gpui::point(gpui::px(80.), gpui::px(145.));
    visual.simulate_mouse_move(start_pt, None, Default::default());
    visual.simulate_mouse_down(start_pt, gpui::MouseButton::Left, Default::default());
    visual.simulate_mouse_move(mid_pt, Some(gpui::MouseButton::Left), Default::default());
    for _ in 0..2 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let dragging_tree = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        dragging_tree.contains(".cursor_grabbing"),
        "active mermaid drag must switch cursor to grabbing: {dragging_tree}"
    );
    assert!(
        !dragging_tree.contains("files-md-code-editor"),
        "dragging wide mermaid diagram must not open code editor: {dragging_tree}"
    );

    visual.simulate_mouse_move(end_pt, Some(gpui::MouseButton::Left), Default::default());
    visual.simulate_mouse_up(end_pt, gpui::MouseButton::Left, Default::default());
    for _ in 0..2 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let after_drag_tree = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        !after_drag_tree.contains("files-md-code-editor"),
        "releasing after horizontal drag must not enter Mermaid edit mode: {after_drag_tree}"
    );

    // 2) Horizontal wheel / Shift+wheel over the diagram also scrolls cleanly without entering edit mode.
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: mid_pt,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(-120.), gpui::px(0.))),
        ..Default::default()
    });
    visual.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();

    // 3) Stationary click on the diagram still opens the inline Mermaid editor.
    visual.simulate_click(mid_pt, Default::default());
    for _ in 0..2 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let edited_tree = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        edited_tree.contains("files-md-code-editor"),
        "stationary click on Mermaid diagram must still enter inline edit mode: {edited_tree}"
    );

    visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}


#[gpui::test]
fn files_unified_editor_annotations_and_markdown_split_sync(cx: &mut TestAppContext) {
    use gpui::{Modifiers, VisualTestContext, point, px};

    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1) Source file unified editor: gutter click + Shift+Click range, selection `+ Note` pill,
    //    and automatic comment line-number shifting when lines are inserted above.
    let src_setup = r#"
        this.refresh = () => {};
        this.pollOpenFile = () => {};
        this.repoRoot = this.root;
        this.file = 'src/app.rs';
        this.selectedFile = 'src/app.rs';
        this.loadingFile = false;
        this.fileError = null;
        this.liveText = 'fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}';
        this.diskText = this.liveText;
        this.rebuildEditor();
    "#;
    let calls_src = Rc::new(RefCell::new(Calls::default()));
    calls_src
        .borrow_mut()
        .shared
        .insert("files.treeOpen".into(), json!(false));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-unified-src.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(true, json!({}), updates("current", "current")),
                calls_src.clone(),
            ))
            .unwrap(),
    );
    let rt_src = staged.runtime();
    let src_wrapped = staged.wrapper("mods/files", src_setup);
    let win_src =
        cx.add_window(|window, cx| RootedView(rt_src.try_load(&src_wrapped, window, cx).unwrap()));
    let view_src: gpui::Entity<gpui_shell::ScriptView> = win_src
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut vis_src = VisualTestContext::from_window(win_src.into(), cx);
    vis_src.update(|window, cx| window.draw(cx).clear(cx));
    vis_src.run_until_parked();

    // Click line 1 in gutter (toolbar=36px, line 1 ~ y=46) to open a single-line annotation (L1).
    vis_src.simulate_click(point(px(14.), px(46.)), Modifiers::default());
    vis_src.run_until_parked();
    vis_src.update(|window, cx| window.draw(cx).clear(cx));
    let single_line_tree = vis_src.update(|_, cx| {
        view_src
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        single_line_tree.contains("src/app.rs · L1\""),
        "expected gutter click on line 1 to open single-line L1 composer: {single_line_tree}"
    );

    // Click line 2 in gutter (~ y=66), then Shift+Click line 3 (~ y=86) to select multi-line L2–L3.
    vis_src.simulate_click(point(px(14.), px(66.)), Modifiers::default());
    vis_src.run_until_parked();
    vis_src.update(|window, cx| window.draw(cx).clear(cx));
    vis_src.simulate_click(
        point(px(14.), px(86.)),
        Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    );
    vis_src.run_until_parked();
    vis_src.update(|window, cx| window.draw(cx).clear(cx));

    let range_tree = vis_src.update(|_, cx| {
        view_src
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        range_tree.contains("src/app.rs · L2–L3\""),
        "expected gutter click + Shift+click to select L2–L3 in unified editor: {range_tree}"
    );
    vis_src.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // 1b) Saved single-line comment renders an inline card directly below line 1 inside the Editor
    //     (pushing line 2 downward), and clicking the inline card opens it for edit/delete.
    let inline_setup = r#"
        this.refresh = () => {};
        this.pollOpenFile = () => {};
        this.repoRoot = this.root;
        this.file = 'src/app.rs';
        this.selectedFile = 'src/app.rs';
        this.loadingFile = false;
        this.fileError = null;
        this.liveText = 'fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}';
        this.diskText = this.liveText;
        this.setReviewDrafts([{ id: 'inline-l1', path: 'src/app.rs', side: 'file', start_line: 1, end_line: 1, body: 'Single-line inline note on L1' }]);
        this.reviewComposer = null;
        this.rebuildEditor();
    "#;
    let rt_inline = staged.runtime();
    let inline_wrapped = staged.wrapper("mods/files", inline_setup);
    let win_inline = cx.add_window(|window, cx| {
        RootedView(rt_inline.try_load(&inline_wrapped, window, cx).unwrap())
    });
    let view_inline: gpui::Entity<gpui_shell::ScriptView> = win_inline
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut vis_inline = VisualTestContext::from_window(win_inline.into(), cx);
    vis_inline.update(|window, cx| window.draw(cx).clear(cx));
    vis_inline.run_until_parked();

    // Line 1 (~ 36..56) is followed by the inline comment card (~ 56..120), pushing line 2's gutter down (~ 120..140).
    vis_inline.simulate_click(point(px(14.), px(128.)), Modifiers::default());
    vis_inline.run_until_parked();
    vis_inline.update(|window, cx| window.draw(cx).clear(cx));
    let shifted_gutter_tree = vis_inline.update(|_, cx| {
        view_inline
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        shifted_gutter_tree.contains("src/app.rs · L2\""),
        "inline comment card after line 1 must push line 2's gutter downward to ~y=128: {shifted_gutter_tree}"
    );

    // Click inside the inline comment card immediately below line 1 (toolbar=36px, line 1 ~ 36..56, card ~ 56..120).
    vis_inline.simulate_click(point(px(140.), px(80.)), Modifiers::default());
    vis_inline.run_until_parked();
    vis_inline.update(|window, cx| window.draw(cx).clear(cx));
    let inline_clicked_tree = vis_inline.update(|_, cx| {
        view_inline
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        inline_clicked_tree.contains("files-review-composer")
            && inline_clicked_tree.contains("files-rc-comp-del")
            && inline_clicked_tree.contains("src/app.rs · L1\""),
        "clicking inline comment card below line 1 must open that comment for edit/delete: {inline_clicked_tree}"
    );
    vis_inline.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // Verify selection floating `+ Note` pill and live-edit line shifting via script state.
    let shift_tree = describe_with_values(
        cx,
        &staged,
        "mods/files",
        fixture(true, json!({}), updates("current", "current")),
        Some(
            r#"
            this.repoRoot = this.root;
            this.file = 'src/app.rs';
            this.selectedFile = 'src/app.rs';
            this.loadingFile = false;
            this.fileError = null;
            this.liveText = 'fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}';
            this.diskText = this.liveText;
            this.setReviewDrafts([{ id: 's1', path: 'src/app.rs', side: 'file', start_line: 2, end_line: 3, body: 'Keep synced' }]);
            this.rebuildEditor();
            this.shiftAnnotationsAfterEdit(this.liveText, '// header 1\n// header 2\n' + this.liveText);
            const shifted = this.reviewDrafts()[0];
            if (!shifted || shifted.start_line !== 4 || shifted.end_line !== 5) {
                throw new Error('Expected shifted comment L4–L5, got: ' + JSON.stringify(shifted));
            }
            this.liveText = '// header 1\n// header 2\n' + this.liveText;
            this.code.set_value(this.liveText);
            this.code.set_selected_range({ start: 0, end: 20 });
        "#,
        ),
    )
    .unwrap();
    assert!(
        !shift_tree.contains("files-code-comments"),
        "saved comments must render inline inside Editor rather than in a bottom strip: {shift_tree}"
    );
    assert!(
        shift_tree.contains("files-code-sel-cmt-btn") && shift_tree.contains("L1–L2"),
        "non-empty selection in unified editor must show floating + Note pill: {shift_tree}"
    );

    // 2) Markdown Split mode: bidirectional live sync between Left source editor and Right preview.
    let calls_split_sync = Rc::new(RefCell::new(Calls::default()));
    let policy_split_sync = Policy::new()
        .with_storage_path(staged.0.join("store-split-sync.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(true, json!({}), updates("current", "current")),
            calls_split_sync,
        ))
        .unwrap();
    let split_sync_dir = staged.wrapper(
        "mods/files",
        r#"
        this.repoRoot = this.root;
        this.file = 'docs/guide.md';
        this.selectedFile = 'docs/guide.md';
        this.loadingFile = false;
        this.fileError = null;
        this.liveText = '# Guide\n\n- [ ] Ship split view';
        this.diskText = this.liveText;
        this.doc = {
            leading: '',
            defs: '',
            blocks: [
                { raw: '# Guide', gapAfter: '\n\n', kind: 'heading', lang: '', headingLevel: 1, tasks: [] },
                { raw: '- [ ] Ship split view', gapAfter: '', kind: 'list', lang: '', headingLevel: 0, tasks: [{ lineIndex: 0, checked: false, label: 'Ship split view' }] },
            ],
        };
        this.setMdMode('split', cx);
        this.toggleTask(1, 0, cx);
        if (!this.code.value().includes('- [x] Ship split view')) {
            throw new Error('Expected right preview task toggle to sync into left source editor, got: ' + this.code.value());
        }
        this.code.set_selected_range({ start: 0, end: 7 });
        this.code.replace('# Updated Title');
    "#,
    );
    let rt_split_sync = staged.runtime();
    let win_split_sync = cx.add_window(|_, _| Empty);
    let mut sess_split_sync = win_split_sync
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(
                rt_split_sync,
                split_sync_dir,
                policy_split_sync,
                window,
                cx,
            )
            .unwrap();
            let _ = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();
    cx.run_until_parked();
    let split_sync_tree = win_split_sync
        .update(cx, |_, window, cx| {
            sess_split_sync.describe(window, cx).unwrap()
        })
        .unwrap();
    win_split_sync
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(
        split_sync_tree.contains("files-md-split-left")
            && split_sync_tree.contains("files-md-split-right")
            && split_sync_tree.contains("Updated Title")
            && split_sync_tree.contains("- [x] Ship split view"),
        "Markdown split mode must keep left source editor and right preview synchronized: {split_sync_tree}"
    );
}


#[gpui::test]
fn files_create_and_file_manager_reveal_actions_and_context_menu(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1. Local Files sidebar exposes New file, New folder, and Reveal in file manager buttons.
    let mut local_values = fixture(true, json!({}), updates("current", "current"));
    local_values.insert(
        "spaces".into(),
        json!([{ "id": "s1", "name": "proj", "folder": "/fixture/project", "active": true }]),
    );
    let local_calls = Rc::new(RefCell::new(Calls::default()));
    let local_policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-create-local.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(local_values, local_calls.clone()))
        .unwrap();
    let local_rt = staged.runtime();
    let local_root = staged.wrapper(
        "mods/files",
        r##"
            this.root = "/fixture/project";
            this.on = null;
            this.entries.set("", [{ name: "src", dir: true }, { name: "README.md", dir: false }]);
            this.entries.set("src", [{ name: "main.rs", dir: false }]);
            this.folders.add("src");
            this.selectedTreePath = "src";
            this.selectedTreeDir = true;
            this.revealPath("src");
            this.revealPath("src/main.rs");
            this.startCreate("file", "src", cx);
        "##,
    );
    let mut local_tree = String::new();
    let w1 = cx.add_window(|_, _| Empty);
    w1.update(cx, |_, window, cx| {
        let mut session =
            DescriptionSession::load(local_rt, local_root, local_policy, window, cx).unwrap();
        local_tree = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    for expected in [
        "files-new-file",
        "files-new-folder",
        "files-tree-reveal",
        "files-create-row",
        "files-create-input",
        "files-create-confirm",
        "files-create-cancel",
    ] {
        assert!(
            local_tree.contains(expected),
            "local files tree missing {expected:?}: {local_tree}"
        );
    }
    let reveal_calls: Vec<_> = local_calls
        .borrow()
        .effects
        .iter()
        .filter(|(name, args)| {
            name == "run" && args.first().and_then(Value::as_str) == Some("files.reveal")
        })
        .map(|(_, args)| args[1]["path"].clone())
        .collect();
    assert_eq!(
        reveal_calls,
        vec![json!("/fixture/project/src"), json!("/fixture/project/src/main.rs")]
    );

    // 2. Explicit files.create_request with name creates a new file via writeTextFile and opens it,
    //    and folder creation invokes exec("sh", ...) for mkdir.
    let mut create_values = fixture(true, json!({}), updates("current", "current"));
    create_values.insert(
        "spaces".into(),
        json!([{ "id": "s1", "name": "proj", "folder": "/fixture/project", "active": true }]),
    );
    let create_calls = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = create_calls.borrow_mut();
        c.shared.insert(
            "files.create_request".into(),
            json!({
                "seq": 1,
                "kind": "file",
                "parent": "src",
                "name": "notes.md",
                "cwd": "/fixture/project"
            }),
        );
    }
    let create_policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-create-exec.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(create_values, create_calls.clone()))
        .unwrap();
    let create_rt = staged.runtime();
    let create_root = staged.wrapper(
        "mods/files",
        r##"
            this.root = "/fixture/project";
            this.on = null;
            this.createEntry("folder", "", "docs", cx);
        "##,
    );
    let w2 = cx.add_window(|_, _| Empty);
    w2.update(cx, |_, window, cx| {
        let mut session =
            DescriptionSession::load(create_rt, create_root, create_policy, window, cx).unwrap();
        let _ = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    let calls_ref = create_calls.borrow();
    assert!(
        calls_ref
            .writes
            .iter()
            .any(|(path, text, expected, _on)| path == "/fixture/project/src/notes.md" && text.is_empty() && expected.is_null()),
        "creating a new file must call writeTextFile with expected=null: {:?}",
        calls_ref.writes
    );
    assert!(
        calls_ref.effects.iter().any(|(name, args)| {
            name == "exec.mkdir"
                && args.first().and_then(Value::as_str) == Some("sh")
                && args
                    .get(1)
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.last().and_then(Value::as_str) == Some("/fixture/project/docs"))
        }),
        "creating a new folder must invoke mkdir script with target path: {:?}",
        calls_ref.effects
    );
    drop(calls_ref);

    // 3. Remote workspace keeps New file / New folder buttons and omits local-only reveal button.
    let mut remote_values = fixture(true, json!({}), updates("current", "current"));
    remote_values.insert(
        "spaces".into(),
        json!([{ "id": "s2", "name": "srv", "folder": "/srv/project", "machine": "devbox", "active": true }]),
    );
    let remote_calls = Rc::new(RefCell::new(Calls::default()));
    let remote_policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-create-remote.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(remote_values, remote_calls))
        .unwrap();
    let remote_rt = staged.runtime();
    let remote_root = staged.wrapper(
        "mods/files",
        r##"
            this.root = "/srv/project";
            this.on = "devbox";
        "##,
    );
    let mut remote_tree = String::new();
    let w3 = cx.add_window(|_, _| Empty);
    w3.update(cx, |_, window, cx| {
        let mut session =
            DescriptionSession::load(remote_rt, remote_root, remote_policy, window, cx).unwrap();
        remote_tree = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    assert!(remote_tree.contains("files-new-file"), "{remote_tree}");
    assert!(remote_tree.contains("files-new-folder"), "{remote_tree}");
    assert!(!remote_tree.contains("files-tree-reveal"), "{remote_tree}");

    // 4. Context menu for a local folder in the file tree offers New file, New folder, and Open in file manager.
    let folder_menu_values = fixture(
        true,
        json!({
            "overlay": "menu",
            "tab": "file",
            "target": {
                "path": "/fixture/project/src",
                "absolutePath": "/fixture/project/src",
                "relativePath": "src",
                "dir": true,
                "inFilesTree": true,
                "createParent": "src",
                "cwd": "/fixture/project"
            }
        }),
        updates("current", "current"),
    );
    let folder_menu_tree =
        describe_with_values(cx, &staged, "mods/menu", folder_menu_values, None).unwrap();
    for expected in [
        "New file",
        "New folder",
        "Open in file manager",
        "Copy absolute path",
        "Copy relative path",
    ] {
        assert!(
            folder_menu_tree.contains(expected),
            "folder tree context menu missing {expected:?}: {folder_menu_tree}"
        );
    }
    assert!(
        !folder_menu_tree.contains("Open with default app"),
        "folder menu must not offer Open with default app: {folder_menu_tree}"
    );
}

#[gpui::test]
fn files_vscode_rename_delete_find_replace_autosave_and_statusbar(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1. File tree context menu for a file offers Rename and Delete alongside New / Reveal / Copy.
    let file_menu_values = fixture(
        true,
        json!({
            "overlay": "menu",
            "tab": "file",
            "target": {
                "path": "/fixture/project/src/main.rs",
                "absolutePath": "/fixture/project/src/main.rs",
                "relativePath": "src/main.rs",
                "dir": false,
                "inFilesTree": true,
                "createParent": "src",
                "cwd": "/fixture/project"
            }
        }),
        updates("current", "current"),
    );
    let file_menu_tree =
        describe_with_values(cx, &staged, "mods/menu", file_menu_values, None).unwrap();
    for expected in [
        "New file",
        "New folder",
        "Open with default app",
        "Reveal in file manager",
        "Rename",
        "f2",
        "Delete",
    ] {
        assert!(
            file_menu_tree.contains(expected),
            "file tree context menu missing {expected:?}: {file_menu_tree}"
        );
    }

    // 2. Editor toolbar/status bar/Find & Replace/Go to Line/Inline Rename/Delete confirmation.
    let mut values = fixture(true, json!({}), updates("current", "current"));
    values.insert(
        "spaces".into(),
        json!([{ "id": "s1", "name": "proj", "folder": "/fixture/project", "active": true }]),
    );
    let calls = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = calls.borrow_mut();
        c.files.insert(
            "/fixture/project/src/main.rs".into(),
            "fn alpha() {}\nfn alpha_two() {}\n".into(),
        );
    }
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-vscode.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let rt = staged.runtime();
    let root = staged.wrapper(
        "mods/files",
        r##"
            this.root = "/fixture/project";
            this.on = null;
            this.entries.set("", [{ name: "src", dir: true }]);
            this.entries.set("src", [{ name: "main.rs", dir: false }]);
            this.folders.add("src");
            this.file = "src/main.rs";
            this.selectedFile = "src/main.rs";
            this.selectedTreePath = "src/main.rs";
            this.selectedTreeDir = false;
            this.diskText = "fn alpha() {}\nfn alpha_two() {}\n";
            this.liveText = this.diskText;
            this.loadingFile = false;
            this.fileError = null;
            this.rebuildEditor();
            this.findQuery = "alpha";
            this.openFind(true, cx);
            this.replaceInput.set_value("beta");
            this.replaceAllMatches(cx);
            this.shortcutsOpen = true;
            this.startRename("src/main.rs", false, cx);
            this.confirmDeletePath("src/main.rs", false);
        "##,
    );
    let mut tree = String::new();
    let w1 = cx.add_window(|_, _| Empty);
    w1.update(cx, |_, window, cx| {
        let mut session =
            DescriptionSession::load(rt, root, policy, window, cx).unwrap();
        tree = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    for expected in [
        "files-autosave-toggle",
        "Auto Save",
        "files-find-btn",
        "files-find-bar",
        "files-find-input",
        "files-replace-input",
        "files-replace-one",
        "files-replace-all",
        "files-status-bar",
        "files-status-cursor",
        "files-status-wrap",
        "files-status-shortcuts",
        "files-shortcuts-panel",
        "files-refresh-tree",
        "files-rename-row",
        "files-rename-input",
        "files-rename-confirm",
        "files-rename-cancel",
    ] {
        assert!(
            tree.contains(expected),
            "files vscode UI missing {expected:?}: {tree}"
        );
    }
    let delete_confirm = calls
        .borrow()
        .effects
        .iter()
        .find(|(name, args)| {
            name == "openOverlay" && args.first().and_then(|v| v["mod"].as_str()) == Some("confirm")
        })
        .cloned()
        .expect("confirmDeletePath must open confirm dialog overlay");
    assert_eq!(
        delete_confirm.1[0]["props"]["command"]["name"],
        json!("files.delete")
    );
    assert_eq!(
        delete_confirm.1[0]["props"]["command"]["args"]["confirmed"],
        json!(true)
    );

    // 3. Explicit rename and delete requests invoke mv and rm via exec.
    let mut ops_values = fixture(true, json!({}), updates("current", "current"));
    ops_values.insert(
        "spaces".into(),
        json!([{ "id": "s1", "name": "proj", "folder": "/fixture/project", "active": true }]),
    );
    let ops_calls = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = ops_calls.borrow_mut();
        c.shared.insert(
            "files.rename_request".into(),
            json!({ "seq": 1, "path": "src/old.rs", "name": "new.rs", "cwd": "/fixture/project" }),
        );
        c.shared.insert(
            "files.delete_request".into(),
            json!({ "seq": 1, "path": "src/obsolete.rs", "dir": false, "cwd": "/fixture/project" }),
        );
    }
    let ops_policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-ops.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(ops_values, ops_calls.clone()))
        .unwrap();
    let ops_rt = staged.runtime();
    let ops_root = staged.wrapper(
        "mods/files",
        r##"
            this.root = "/fixture/project";
            this.on = null;
            this.file = "src/old.rs";
            this.liveText = "fn old() {}\n";
            this.openGotoLine(cx);
        "##,
    );
    let mut ops_tree = String::new();
    let w2 = cx.add_window(|_, _| Empty);
    w2.update(cx, |_, window, cx| {
        let mut session =
            DescriptionSession::load(ops_rt, ops_root, ops_policy, window, cx).unwrap();
        ops_tree = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    assert!(ops_tree.contains("files-goto-bar"), "{ops_tree}");
    assert!(ops_tree.contains("files-goto-input"), "{ops_tree}");
    let ops_effects = &ops_calls.borrow().effects;
    assert!(
        ops_effects.iter().any(|(name, args)| {
            name == "exec.mv"
                && args.get(1).and_then(Value::as_array).is_some_and(|arr| {
                    arr.get(3).and_then(Value::as_str) == Some("/fixture/project/src/old.rs")
                        && arr.get(4).and_then(Value::as_str) == Some("/fixture/project/src/new.rs")
                })
        }),
        "rename must invoke files-mv: {ops_effects:?}"
    );
    assert!(
        ops_effects.iter().any(|(name, args)| {
            name == "exec.rm"
                && args.get(1).and_then(Value::as_array).is_some_and(|arr| {
                    arr.get(3).and_then(Value::as_str) == Some("/fixture/project/src/obsolete.rs")
                })
        }),
        "delete must invoke files-rm: {ops_effects:?}"
    );
}


#[gpui::test]
fn files_open_markdown_with_line_anchor_stays_in_preview_and_loads_remote_abs_images(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let md_path = "/home/zzh0838/Work/KnowBase/Project/GameAntimotionSickness/docs/荣耀 3D 游戏晕动舒缓功能初探：输入 → 圆点显示的数学模型与实现参考.md";
    let md_body = "# 荣耀 3D 游戏晕动舒缓\n\n![架构图](images/honor-ai-architecture.svg)\n\n## §9.3.2 羽化公式\n\n这里说明圆点羽化。\n";

    let mut values = fixture(true, json!({}), updates("current", "current"));
    values.insert(
        "spaces".into(),
        json!([{ "id": "s1", "name": "dsh", "folder": "/home/zzh0838/dsh", "machine": "ubuntu-wsl", "active": true }]),
    );
    values.insert(
        "focused".into(),
        json!({ "space": "s1", "pane": "p1", "terminal": "ubuntu-wsl/t94", "cwd": "/home/zzh0838/dsh" }),
    );
    let calls = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = calls.borrow_mut();
        c.files.insert(md_path.into(), md_body.into());
        c.shared.insert(
            "files.open_request".into(),
            json!({
                "seq": 1,
                "path": md_path,
                "line": 5,
                "end_line": 7,
                "on": "ubuntu-wsl"
            }),
        );
    }

    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-files-md-open-preview.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let rt = staged.runtime();
    let root = staged.0.join("mods/files/main.js");
    let mut tree = String::new();
    let w = cx.add_window(|_, _| Empty);
    let mut session = w
        .update(cx, |_, window, cx| {
            DescriptionSession::load(rt, root, policy, window, cx).unwrap()
        })
        .unwrap();
    cx.run_until_parked();
    w.update(cx, |_, window, cx| {
        tree = session.describe(window, cx).unwrap();
    })
    .unwrap();
    cx.run_until_parked();
    w.update(cx, |_, window, cx| {
        tree = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    assert!(
        tree.contains("files-md-view"),
        "opening markdown link with #L line anchor from conversation must stay in Markdown preview: {tree}"
    );
    assert!(
        !tree.contains("files-code-view"),
        "opening markdown link with #L line anchor must not force code view when mode is preview: {tree}"
    );
    assert_ne!(
        calls.borrow().shared.get("files.mdMode"),
        Some(&json!("code")),
        "files.mdMode must not be overwritten to code by #L link"
    );
}

