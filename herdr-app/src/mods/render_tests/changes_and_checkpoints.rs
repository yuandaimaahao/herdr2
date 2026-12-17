use super::*;

#[gpui::test]
fn checkpoints_long_multiline_names_render_single_line_cleanly(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let values = fixture(true, json!({}), updates("current", "current"));
    let tree = describe_with_values(
        cx,
        &staged,
        "mods/checkpoints",
        values,
        Some(r#"
            this.targetAddr = 't3y';
            this.context = this.viewKey();
            this.selectedTurn = 1;
            this.checkpoints = [
                { turn: 0, files: [] },
                { turn: 1, prompt: '<pasted_content id="1b85">\n[来自 t2t 的会话分叉] 请先读取完整的上下文交接文件\n[Worktree 工作区声明] 很长的中文快照标题用于验证单行截断不遮挡\n</pasted_content id="1b85">', files: [{ path: 'calc.py', added: 140, deleted: 16 }] }
            ];
        "#),
    ).unwrap();
    assert!(
        tree.contains("ckpt-0"),
        "expected T0 checkpoint row: {tree}"
    );
    assert!(
        tree.contains("ckpt-1"),
        "expected T1 checkpoint row: {tree}"
    );
    assert!(
        !tree.contains("pasted_content"),
        "pasted_content wrapper tags should be stripped from summary: {tree}"
    );
    assert!(
        tree.contains("[来自 t2t 的会话分叉] 请先读取完整的上下文交接文件 [Worktree 工作区声明]"),
        "multiline prompt should be collapsed into a single line: {tree}"
    );
}

#[gpui::test]
fn changes_and_checkpoints_render_diff_lines_and_inline_review_without_errors(
    cx: &mut TestAppContext,
) {
    use gpui::VisualTestContext;
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1) Changes mod: verify description AND real GPUI draw() executing measured `list` layout pass without throwing.
    let changes_setup = r#"
        this.root = '/repo/demo';
        this.on = null;
        this.context = this.viewKey();
        this.files = [{ path: 'src/api.rs', status: 'M', fresh: false, add: 2, del: 1 }];
        this.open = 'src/api.rs';
        this.setLines(['@@ -10,2 +10,3 @@', '-let old_v = 1;', '+let new_v = "a very long line that must wrap cleanly to the viewport width instead of being truncated off-screen in narrow panels";', '+let extra = 3;']);
        this.setDrafts([{ id: 'c1', path: 'src/api.rs', side: 'new', start_line: 10, end_line: 11, body: 'Validate range before assigning' }]);
        this.composer = { file: 'src/api.rs', startRowIdx: 2, endRowIdx: 3, side: 'new', startLine: 10, endLine: 11, editingId: null };
    "#;
    let changes_tree = describe_with_values(
        cx,
        &staged,
        "mods/changes",
        fixture(true, json!({}), updates("current", "current")),
        Some(changes_setup),
    )
    .unwrap();
    assert!(
        changes_tree.contains("list \"changes-diff\" ×5 :on_item_click"),
        "expected measured list with 4 diff rows + 1 comment: {changes_tree}"
    );
    assert!(
        !changes_tree.contains("changes-diff-x"),
        "changes diff should wrap to container width without horizontal overflow wrapper: {changes_tree}"
    );
    assert!(
        changes_tree.contains("chg-inline-composer"),
        "docked composer must render: {changes_tree}"
    );
    assert!(
        changes_tree.contains("chg-review-bar"),
        "review send bar must render: {changes_tree}"
    );

    // Draw real frames so GPUI executes list's layout renderer callback and verify zero runtime errors.
    let calls = Rc::new(RefCell::new(Calls::default()));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-changes-draw.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(true, json!({}), updates("current", "current")),
                calls.clone(),
            ))
            .unwrap(),
    );
    let rt_changes = staged.runtime();
    let changes_wrapped = staged.wrapper("mods/changes", changes_setup);
    let win = cx.add_window(|window, cx| {
        RootedView(rt_changes.try_load(&changes_wrapped, window, cx).unwrap())
    });
    let mut visual = VisualTestContext::from_window(win.into(), cx);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    let err = win.read_with(cx, |r, cx| {
        r.0.read(cx)
            .content()
            .clone()
            .downcast::<gpui_shell::ScriptView>()
            .ok()
            .and_then(|v| v.read(cx).build_error().map(str::to_owned))
    });
    assert_eq!(
        err.unwrap(),
        None,
        "changes list layout pass must produce zero errors"
    );
    visual.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // 2) Checkpoints mod: real multi-file patch diff lines + saved comment + real GPUI draw().
    let ckpt_setup = r#"
        this.targetAddr = 'a1';
        this.context = this.viewKey();
        this.selectedTurn = 2;
        this.checkpoints = [{ turn: 0, files: [] }, { turn: 2, prompt: 'Refactor parser', files: [{ path: 'src/p.rs', added: 2, deleted: 1 }] }];
        this.setLines(['File: src/deeply/nested/path/that/exceeds/narrow/panel/width/p.rs', '@@ -1,1 +1,2 @@', '-old_fn()', '+new_fn("a very long argument string that should wrap cleanly inside checkpoints diff view")', '+check()']);
        this.setDrafts([{ id: 'k1', path: 'src/deeply/nested/path/that/exceeds/narrow/panel/width/p.rs', side: 'new', start_line: 1, body: 'Add unit test for check()' }]);
    "#;
    let ckpt_tree = describe_with_values(
        cx,
        &staged,
        "mods/checkpoints",
        fixture(true, json!({}), updates("current", "current")),
        Some(ckpt_setup),
    )
    .unwrap();
    assert!(
        ckpt_tree.contains("list \"checkpoints-diff\" ×6 :on_item_click"),
        "expected measured list with 5 diff rows + 1 comment: {ckpt_tree}"
    );
    assert!(
        !ckpt_tree.contains("checkpoints-diff-x"),
        "checkpoints diff should wrap to container width without horizontal overflow wrapper: {ckpt_tree}"
    );
    assert!(
        ckpt_tree.contains("ckpt-review-bar"),
        "checkpoints review bar must render: {ckpt_tree}"
    );

    let rt_ckpt = staged.runtime();
    let ckpt_wrapped = staged.wrapper("mods/checkpoints", ckpt_setup);
    let win2 = cx
        .add_window(|window, cx| RootedView(rt_ckpt.try_load(&ckpt_wrapped, window, cx).unwrap()));
    let mut visual2 = VisualTestContext::from_window(win2.into(), cx);
    visual2.update(|window, cx| window.draw(cx).clear(cx));
    visual2.run_until_parked();
    let err2 = win2.read_with(cx, |r, cx| {
        r.0.read(cx)
            .content()
            .clone()
            .downcast::<gpui_shell::ScriptView>()
            .ok()
            .and_then(|v| v.read(cx).build_error().map(str::to_owned))
    });
    assert_eq!(
        err2.unwrap(),
        None,
        "checkpoints list layout pass must produce zero errors"
    );
    visual2.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // 3) Files mod: Markdown preview block annotations + shared review bar render cleanly.
    let files_setup = r#"
        this.repoRoot = this.root;
        this.file = 'docs/plan.md';
        this.selectedFile = 'docs/plan.md';
        this.loadingFile = false;
        this.fileError = null;
        this.mdRenderLimit = 10;
        this.liveText = '# Plan\n\nImplement inline comments.';
        this.diskText = this.liveText;
        this.doc = {
            leading: '',
            defs: '',
            blocks: [
                { raw: '# Plan', gapAfter: '\n\n', kind: 'heading', lang: '', headingLevel: 1, tasks: [] },
                { raw: 'Implement inline comments.', gapAfter: '', kind: 'paragraph', lang: '', headingLevel: 0, tasks: [] },
            ],
        };
        this.setReviewDrafts([{ id: 'f1', path: 'docs/plan.md', side: 'file', start_line: 3, body: 'Add fallback note' }]);
        this.reviewComposer = { path: 'docs/plan.md', startLine: 3, endLine: 3, blockIndex: 1, editingId: null };
    "#;
    let files_tree = describe_with_values(
        cx,
        &staged,
        "mods/files",
        fixture(true, json!({}), updates("current", "current")),
        Some(files_setup),
    )
    .unwrap();
    assert!(
        files_tree.contains("files-toolbar-comment-count"),
        "files toolbar comment count badge must render: {files_tree}"
    );
    assert!(
        !files_tree.contains("files-add-comment"),
        "separate review mode pill must be merged away: {files_tree}"
    );
    assert!(
        files_tree.contains("Add fallback note"),
        "markdown inline comment card must render: {files_tree}"
    );
    assert!(
        files_tree.contains("files-review-composer"),
        "markdown docked composer must render: {files_tree}"
    );
    assert!(
        files_tree.contains("files-review-bar"),
        "files shared review bar must render: {files_tree}"
    );

    // 4) Files mod unified Editor + inline line-comment cards: syntax editor + gutter annotations + inline view-zones + docked composer + real GPUI draw().
    let files_review_setup = r#"
        this.repoRoot = this.root;
        this.file = 'src/main.rs';
        this.selectedFile = 'src/main.rs';
        this.loadingFile = false;
        this.fileError = null;
        this.liveText = 'fn main() {\n    let x = "a very long string literal that must wrap according to panel width in files editor mode";\n    println!("{x}");\n}';
        this.diskText = this.liveText;
        this.setReviewDrafts([{ id: 'fr1', path: 'src/main.rs', side: 'file', start_line: 2, end_line: 3, body: 'Extract helper' }]);
        this.reviewComposer = { path: 'src/main.rs', startRowIdx: 1, endRowIdx: 2, startLine: 2, endLine: 3, blockIndex: null, editingId: null };
        this.rebuildEditor();
    "#;
    let files_review_tree = describe_with_values(
        cx,
        &staged,
        "mods/files",
        fixture(true, json!({}), updates("current", "current")),
        Some(files_review_setup),
    )
    .unwrap();
    assert!(
        files_review_tree.contains("files-code-view") && files_review_tree.contains("Editor #"),
        "expected unified code editor in files view: {files_review_tree}"
    );
    assert!(
        !files_review_tree.contains("files-edit-mode")
            && !files_review_tree.contains("files-add-comment")
            && !files_review_tree.contains("files-code-comments"),
        "separate Edit/Note pills and bottom strip must be replaced by inline editor annotations: {files_review_tree}"
    );
    assert!(
        files_review_tree.contains("files-review-composer"),
        "expected docked composer in unified code editor: {files_review_tree}"
    );
    assert!(
        files_review_tree.contains("files-review-bar"),
        "expected review bar in unified code editor: {files_review_tree}"
    );

    let rt_files_rev = staged.runtime();
    let files_rev_wrapped = staged.wrapper("mods/files", files_review_setup);
    let win3 = cx.add_window(|window, cx| {
        RootedView(
            rt_files_rev
                .try_load(&files_rev_wrapped, window, cx)
                .unwrap(),
        )
    });
    let mut visual3 = VisualTestContext::from_window(win3.into(), cx);
    visual3.update(|window, cx| window.draw(cx).clear(cx));
    visual3.run_until_parked();
    let err3 = win3.read_with(cx, |r, cx| {
        r.0.read(cx)
            .content()
            .clone()
            .downcast::<gpui_shell::ScriptView>()
            .ok()
            .and_then(|v| v.read(cx).build_error().map(str::to_owned))
    });
    assert_eq!(
        err3.unwrap(),
        None,
        "files review list layout pass must produce zero errors"
    );
    visual3.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

#[gpui::test]
fn files_changes_and_checkpoints_wrap_long_lines_to_narrow_panel_width(cx: &mut TestAppContext) {
    use gpui::prelude::*;
    use gpui::{Modifiers, VisualTestContext, div, point, px};

    struct NarrowRoot(gpui::Entity<gpui_shell::ShellRoot>);
    impl gpui::Render for NarrowRoot {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div().w(px(300.)).h(px(520.)).child(self.0.clone())
        }
    }

    struct SplitRoot(gpui::Entity<gpui_shell::ShellRoot>);
    impl gpui::Render for SplitRoot {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div().w(px(520.)).h(px(520.)).child(self.0.clone())
        }
    }

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long_token = "long_identifier_segment_without_breaks_".repeat(12);

    // 1) Changes: side-by-side layout (left files ~220px | right diff ~300px).
    //    A 400+ char diff line at row 1 must wrap past 50px tall in the right ~300px diff pane,
    //    so clicking at x=360, y=150 (56px below start of row 1) still selects line 1 (not line 2).
    let changes_setup = format!(
        r#"
        this.viewKey = () => 'pinned-wrap-test';
        this.refresh = () => {{}};
        this.loading = false;
        this.root = '/repo/demo';
        this.on = null;
        this.context = 'pinned-wrap-test';
        this.files = [{{ path: 'src/long.rs', status: 'M', fresh: false, add: 2, del: 0 }}];
        this.open = 'src/long.rs';
        this.gitLogOpen = false;
        this.setLines(['@@ -1,0 +1,2 @@', '+let s = "{long_token}";', '+let short_line = 2;']);
    "#
    );
    let calls = Rc::new(RefCell::new(Calls::default()));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-wrap-changes.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(true, json!({}), updates("current", "current")),
                calls.clone(),
            ))
            .unwrap(),
    );
    let rt_chg = staged.runtime();
    let chg_wrapped = staged.wrapper("mods/changes", &changes_setup);
    let win_chg =
        cx.add_window(|window, cx| SplitRoot(rt_chg.try_load(&chg_wrapped, window, cx).unwrap()));
    let view_chg: gpui::Entity<gpui_shell::ScriptView> = win_chg
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut vis_chg = VisualTestContext::from_window(win_chg.into(), cx);
    vis_chg.update(|window, cx| window.draw(cx).clear(cx));
    vis_chg.run_until_parked();
    // Header(42) + diff toolbar(32) + hunk(20) = ~94px -> row 1 starts around y=94 in the right pane (x > 220);
    // clicking at (360, 150) is ~56px inside row 1, which ONLY hits L1 if row 1 wrapped to >= 3 visual lines!
    vis_chg.simulate_click(point(px(360.), px(150.)), Modifiers::default());
    vis_chg.run_until_parked();
    vis_chg.update(|window, cx| window.draw(cx).clear(cx));
    let chg_tree = vis_chg.update(|_, cx| {
        view_chg
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        chg_tree.contains("h_resizable \"changes-split\""),
        "Changes must use draggable h_resizable split layout: {chg_tree}"
    );
    assert!(
        chg_tree.contains("src/long.rs · L1\""),
        "expected wrapped diff line 1 in Changes right pane to span past y=150 (hitting L1, not L2): {chg_tree}"
    );
    vis_chg.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // 1b) Changes in Split (side-by-side Before / After) diff mode: renders header & wrapped split list with zero errors.
    let calls_split = Rc::new(RefCell::new(Calls::default()));
    calls_split
        .borrow_mut()
        .shared
        .insert("diff.viewMode".into(), json!("split"));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-wrap-changes-split.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(true, json!({}), updates("current", "current")),
                calls_split.clone(),
            ))
            .unwrap(),
    );
    let changes_split_setup = format!(
        r#"
        this.viewKey = () => 'pinned-split-test';
        this.refresh = () => {{}};
        this.loading = false;
        this.root = '/repo/demo';
        this.on = null;
        this.context = 'pinned-split-test';
        this.files = [{{ path: 'src/long.rs', status: 'M', fresh: false, add: 2, del: 1 }}];
        this.open = 'src/long.rs';
        this.gitLogOpen = false;
        this.setLines(['@@ -1,1 +1,2 @@', '-let old_s = "{long_token}";', '+let new_s = "{long_token}";', '+let short_line = 2;']);
    "#
    );
    let rt_split = staged.runtime();
    let split_wrapped = staged.wrapper("mods/changes", &changes_split_setup);
    let win_split = cx
        .add_window(|window, cx| SplitRoot(rt_split.try_load(&split_wrapped, window, cx).unwrap()));
    let view_split: gpui::Entity<gpui_shell::ScriptView> = win_split
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut vis_split = VisualTestContext::from_window(win_split.into(), cx);
    vis_split.update(|window, cx| window.draw(cx).clear(cx));
    vis_split.run_until_parked();
    let split_err = vis_split.update(|_, cx| view_split.read(cx).build_error().map(str::to_owned));
    assert_eq!(
        split_err, None,
        "changes split diff layout pass must produce zero errors"
    );
    // Header(42) + toolbar(32) + split header(22) + hunk(20) = ~116px; clicking at (360, 175) hits wrapped pair row 1 (L1).
    vis_split.simulate_click(point(px(360.), px(175.)), Modifiers::default());
    vis_split.run_until_parked();
    vis_split.update(|window, cx| window.draw(cx).clear(cx));
    let split_tree = vis_split.update(|_, cx| {
        view_split
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        split_tree.contains("chg-split-header"),
        "split mode must render Before/After header: {split_tree}"
    );
    assert!(
        split_tree.contains("list \"changes-diff-split\" ×3 :on_item_click"),
        "split mode must pair -/+ into 3 rows (hunk + 2 pairs): {split_tree}"
    );
    assert!(
        split_tree.contains("src/long.rs · L1\""),
        "clicking wrapped split row 1 must open composer on L1: {split_tree}"
    );
    vis_split.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // Restore unified mode for remaining wrapping checks.
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-wrap-ckpt.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(true, json!({}), updates("current", "current")),
                calls.clone(),
            ))
            .unwrap(),
    );

    // 2) Checkpoints: same real-layout wrapping proof in a 300px panel.
    let ckpt_setup = format!(
        r#"
        this.viewKey = () => 'pinned-wrap-test';
        this.refresh = () => {{}};
        this.loading = false;
        this.targetAddr = 'a1';
        this.context = 'pinned-wrap-test';
        this.selectedTurn = 1;
        this.checkpoints = [{{ turn: 0, files: [] }}, {{ turn: 1, prompt: 'Wrap test', files: [{{ path: 'src/long.rs', added: 2, deleted: 0 }}] }}];
        this.setLines(['File: src/long.rs', '@@ -1,0 +1,2 @@', '+let s = "{long_token}";', '+let short_line = 2;']);
    "#
    );
    let rt_ckpt = staged.runtime();
    let ckpt_wrapped = staged.wrapper("mods/checkpoints", &ckpt_setup);
    let win_ckpt = cx
        .add_window(|window, cx| NarrowRoot(rt_ckpt.try_load(&ckpt_wrapped, window, cx).unwrap()));
    let view_ckpt: gpui::Entity<gpui_shell::ScriptView> = win_ckpt
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut vis_ckpt = VisualTestContext::from_window(win_ckpt.into(), cx);
    vis_ckpt.update(|window, cx| window.draw(cx).clear(cx));
    vis_ckpt.run_until_parked();
    // Header(42) + bisect bar(39) + checkpoints list(86) + diff toolbar(30) + file header(24) + hunk(20) = ~241px;
    // clicking at y=300 is ~59px inside row 1, which ONLY hits L1 if row 1 wrapped!
    vis_ckpt.simulate_click(point(px(120.), px(300.)), Modifiers::default());
    vis_ckpt.run_until_parked();
    vis_ckpt.update(|window, cx| window.draw(cx).clear(cx));
    let ckpt_tree = vis_ckpt.update(|_, cx| {
        view_ckpt
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        ckpt_tree.contains("src/long.rs · L1\""),
        "expected wrapped diff line 1 in Checkpoints to span past y=270 (hitting L1, not L2): {ckpt_tree}"
    );
    vis_ckpt.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // 3) Files unified editor gutter annotation: same real-layout wrapping proof in a 300px panel.
    let files_rev_setup = format!(
        r#"
        this.refresh = () => {{}};
        this.pollOpenFile = () => {{}};
        this.repoRoot = this.root;
        this.file = 'src/long.rs';
        this.selectedFile = 'src/long.rs';
        this.loadingFile = false;
        this.fileError = null;
        this.liveText = 'let s = "{long_token}";\nlet short_line = 2;';
        this.diskText = this.liveText;
        this.rebuildEditor();
    "#
    );
    let calls_f = Rc::new(RefCell::new(Calls::default()));
    calls_f
        .borrow_mut()
        .shared
        .insert("files.treeOpen".into(), json!(false));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-wrap-files.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(true, json!({}), updates("current", "current")),
                calls_f.clone(),
            ))
            .unwrap(),
    );
    let rt_frev = staged.runtime();
    let frev_wrapped = staged.wrapper("mods/files", &files_rev_setup);
    let win_frev = cx
        .add_window(|window, cx| NarrowRoot(rt_frev.try_load(&frev_wrapped, window, cx).unwrap()));
    let view_frev: gpui::Entity<gpui_shell::ScriptView> = win_frev
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut vis_frev = VisualTestContext::from_window(win_frev.into(), cx);
    vis_frev.update(|window, cx| window.draw(cx).clear(cx));
    vis_frev.run_until_parked();
    // Toolbar(36) -> row 0 (L1) starts at y=36; clicking in the left annotation gutter (x=14)
    // at y=96 is 60px below top of L1, which ONLY hits L1 if line 1 wrapped across multiple visual rows!
    vis_frev.simulate_click(point(px(14.), px(96.)), Modifiers::default());
    vis_frev.run_until_parked();
    vis_frev.update(|window, cx| window.draw(cx).clear(cx));
    let frev_tree = vis_frev.update(|_, cx| {
        view_frev
            .read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        frev_tree.contains("src/long.rs · L1\""),
        "expected wrapped source line 1 gutter in unified Files editor to span past y=96 (hitting L1, not L2): {frev_tree}"
    );
    vis_frev.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // 4) Files source code editor: a 400+ char line 1 wraps across multiple visual rows in a 300px panel,
    //    so clicking 60px below the top of line 1 and typing 'Z' edits line 1 (not line 2).
    let long_src = format!("let s = \"{long_token}\";\nlet short_line = 2;\n");
    let calls_code = Rc::new(RefCell::new(Calls::default()));
    calls_code
        .borrow_mut()
        .files
        .insert("/fixture/project/src/long.rs".into(), long_src.clone());
    calls_code
        .borrow_mut()
        .shared
        .insert("files.treeOpen".into(), json!(false));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-wrap-files-code.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(
                    true,
                    json!({ "file": "src/long.rs" }),
                    updates("current", "current"),
                ),
                calls_code.clone(),
            ))
            .unwrap(),
    );
    let rt_code = staged.runtime();
    let win_code = cx.add_window(|window, cx| {
        NarrowRoot(
            rt_code
                .try_load(&staged.0.join("mods/files"), window, cx)
                .unwrap(),
        )
    });
    let mut vis_code = VisualTestContext::from_window(win_code.into(), cx);
    vis_code.update(|window, cx| window.draw(cx).clear(cx));
    vis_code.run_until_parked();
    vis_code.update(|window, cx| window.draw(cx).clear(cx));
    vis_code.simulate_click(point(px(120.), px(96.)), Modifiers::default());
    vis_code.simulate_keystrokes("Z");
    vis_code.run_until_parked();
    vis_code.simulate_keystrokes("ctrl-s");
    vis_code.run_until_parked();
    vis_code.update(|window, cx| window.draw(cx).clear(cx));
    let written = calls_code
        .borrow()
        .writes
        .last()
        .map(|(_, text, _, _)| text.clone())
        .unwrap_or_default();
    let mut lines_iter = written.lines();
    let first_line = lines_iter.next().unwrap_or_default();
    let second_line = lines_iter.next().unwrap_or_default();
    assert!(
        first_line.contains('Z') && second_line == "let short_line = 2;",
        "expected soft-wrapped source editor line 1 to receive 'Z' at y=96 while line 2 stays untouched, got:\nline1={first_line}\nline2={second_line}"
    );
    vis_code.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}


#[gpui::test]
fn changes_renders_git_branch_status_and_recent_log_without_errors(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1) Branch info + git status summary + staged file pill + recent git log.
    let setup = r#"
        this.root = '/repo/demo';
        this.on = null;
        this.context = this.viewKey();
        this.hasHead = true;
        this.gitBranch = {
            name: 'feat/git-panel',
            detached: false,
            hasHead: true,
            headOid: '8962c5907e763c13a7f1a885e20dbc7a2bc2ffca',
            headShort: '8962c59',
            upstream: 'origin/feat/git-panel',
            upstreamGone: false,
            ahead: 2,
            behind: 1,
        };
        this.gitStatus = {
            staged: 1,
            unstaged: 1,
            untracked: 1,
            conflicts: 0,
            total: 3,
            clean: false,
        };
        this.stashCount = 1;
        this.files = [
            { path: 'src/api.rs', status: 'M', staged: true, unstaged: false, fresh: false, add: 4, del: 1 },
            { path: 'src/new.rs', status: 'A', staged: false, unstaged: false, fresh: true, add: 12, del: 0 },
        ];
        this.gitLog = [
            { hash: '8962c5907e763c13a7f1a885e20dbc7a2bc2ffca', shortHash: '8962c59', subject: 'feat(pty): track CLI foreground', author: 'Alice', relTime: '3m ago', refs: ['HEAD -> feat/git-panel'] },
            { hash: '0206eaeede86ac76fd67e79065cf054f0af33300', shortHash: '0206eae', subject: 'fix(ui): polish changes panel', author: 'Bob', relTime: '2h ago', refs: ['tag: v0.4.1'] },
        ];
        this.open = 'src/api.rs';
        this.setLines(['@@ -1,2 +1,3 @@', '-old', '+new', '+more']);
    "#;
    let tree_collapsed = describe_with_values(
        cx,
        &staged,
        "mods/changes",
        fixture(true, json!({}), updates("current", "current")),
        Some(setup),
    )
    .unwrap();
    assert!(
        tree_collapsed.contains("chg-git-log"),
        "collapsed recent git log bar must render: {tree_collapsed}"
    );
    assert!(
        tree_collapsed.contains("feat(pty): track CLI foreground"),
        "collapsed recent git log must preview latest commit subject: {tree_collapsed}"
    );
    assert!(
        tree_collapsed.contains("chg-git-log-collapsed-grip"),
        "collapsed recent git log must expose top drag-to-expand grip: {tree_collapsed}"
    );
    assert!(
        !tree_collapsed.contains("list \"chg-git-log-list\""),
        "recent git log should default to collapsed: {tree_collapsed}"
    );

    let expanded_setup = format!("{setup}\nthis.gitLogOpen = true;");
    let tree = describe_with_values(
        cx,
        &staged,
        "mods/changes",
        fixture(true, json!({}), updates("current", "current")),
        Some(&expanded_setup),
    )
    .unwrap();
    assert!(
        tree.contains("chg-git-info"),
        "git info bar must render: {tree}"
    );
    assert!(
        tree.contains("feat/git-panel"),
        "branch name must render: {tree}"
    );
    assert!(
        tree.contains("8962c59"),
        "short HEAD sha must render: {tree}"
    );
    assert!(
        tree.contains("→ origin/feat/git-panel"),
        "upstream branch must render: {tree}"
    );
    assert!(tree.contains("↑2"), "ahead badge must render: {tree}");
    assert!(tree.contains("↓1"), "behind badge must render: {tree}");
    assert!(
        tree.contains("stash 1"),
        "stash count badge must render: {tree}"
    );
    assert!(
        tree.contains("chg-git-status-bar"),
        "git status bar must render: {tree}"
    );
    assert!(
        tree.contains("1 staged"),
        "staged count pill must render: {tree}"
    );
    assert!(
        tree.contains("1 modified"),
        "modified count pill must render: {tree}"
    );
    assert!(
        tree.contains("1 untracked"),
        "untracked count pill must render: {tree}"
    );
    assert!(
        tree.contains("changes-vertical-split"),
        "expanded recent git log must wrap in v_resizable changes-vertical-split: {tree}"
    );
    assert!(
        tree.contains("chg-git-log"),
        "recent git log section must render: {tree}"
    );
    assert!(
        tree.contains("list \"chg-git-log-list\" ×2 :on_item_click"),
        "virtualized full commit log list must render both commits: {tree}"
    );
    // Verify chg-git-log renders full-width below changes-split, not inside narrow changes-sidebar.
    let split_pos = tree.find("changes-split").expect("changes-split");
    let detail_pos = tree.find("changes-detail").expect("changes-detail");
    let log_pos = tree.find("chg-git-log").expect("chg-git-log");
    assert!(
        log_pos > detail_pos && detail_pos > split_pos,
        "chg-git-log must render full-width below changes-split: {tree}"
    );

    // 2) Commit preview mode + expanded multi-line git log + clean working tree + real GPUI draw().
    let preview_setup = r#"
        this.root = '/repo/demo';
        this.on = null;
        this.context = this.viewKey();
        this.hasHead = true;
        this.gitBranch = {
            name: 'master',
            detached: false,
            hasHead: true,
            headOid: '8962c5907e763c13a7f1a885e20dbc7a2bc2ffca',
            headShort: '8962c59',
            upstream: '',
            upstreamGone: false,
            ahead: 0,
            behind: 0,
        };
        this.gitStatus = { staged: 0, unstaged: 0, untracked: 0, conflicts: 0, total: 0, clean: true };
        this.files = [];
        this.gitCommitTotal = 120;
        this.gitLogHasMore = true;
        this.gitLogOpen = true;
        this.gitLog = [
            {
                hash: '8962c5907e763c13a7f1a885e20dbc7a2bc2ffca',
                shortHash: '8962c59',
                subject: 'feat(pty): track CLI foreground',
                title: 'feat(pty): track CLI foreground',
                body: '- detail line 1\n- detail line 2',
                message: 'feat(pty): track CLI foreground\n\n- detail line 1\n- detail line 2',
                author: 'Alice',
                authorEmail: 'alice@example.com',
                authorDate: '2026-12-03 10:00:00',
                relTime: '3m ago',
                refs: ['HEAD -> master', 'tag: v2.1.0']
            },
        ];
        this.selectedCommit = this.gitLog[0];
        this.commitFiles = [
            { path: 'src/pty.rs', oldPath: null, status: 'M', add: 14, del: 3, binary: false },
            { path: 'src/renamed.rs', oldPath: 'src/old.rs', status: 'R', add: 2, del: 1, binary: false },
            { path: 'assets/icon.png', oldPath: null, status: 'A', add: 0, del: 0, binary: true },
        ];
        this.commitFilesTotal = 3;
        this.selectedCommitFile = 'src/renamed.rs';
        this.setLines(['@@ -1,1 +1,2 @@', '-old', '+new']);
    "#;
    let preview_tree = describe_with_values(
        cx,
        &staged,
        "mods/changes",
        fixture(true, json!({}), updates("current", "current")),
        Some(preview_setup),
    )
    .unwrap();
    assert!(
        preview_tree.contains("Clean working tree"),
        "clean working tree badge must render: {preview_tree}"
    );
    assert!(
        preview_tree.contains("chg-commit-banner"),
        "commit preview banner must render: {preview_tree}"
    );
    assert!(
        preview_tree.contains("chg-commit-close"),
        "commit preview back button must render: {preview_tree}"
    );
    assert!(
        preview_tree.contains("changes-commit-files-header"),
        "commit changed files sidebar header must render: {preview_tree}"
    );
    assert!(
        preview_tree.contains("change-commit-all"),
        "commit all-files row must render in sidebar: {preview_tree}"
    );
    assert!(
        preview_tree.contains("change-commit-src/pty.rs"),
        "commit modified file row must render in sidebar: {preview_tree}"
    );
    assert!(
        preview_tree.contains("change-commit-src/renamed.rs"),
        "commit renamed file row must render in sidebar: {preview_tree}"
    );
    assert!(
        preview_tree.contains("chg-commit-file-bar"),
        "selected commit file sub-toolbar must render in detail pane: {preview_tree}"
    );
    assert!(
        preview_tree.contains("src/old.rs → src/renamed.rs"),
        "selected renamed commit file bar must display old -> new path: {preview_tree}"
    );
    assert!(
        !preview_tree.contains("No uncommitted changes"),
        "working tree empty placeholder must not obscure commit files in sidebar: {preview_tree}"
    );

    let calls = Rc::new(RefCell::new(Calls::default()));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-changes-git-info.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(
                fixture(true, json!({}), updates("current", "current")),
                calls.clone(),
            ))
            .unwrap(),
    );
    let rt = staged.runtime();
    let wrapped = staged.wrapper("mods/changes", preview_setup);
    let win = cx.add_window(|window, cx| RootedView(rt.try_load(&wrapped, window, cx).unwrap()));
    let mut visual = VisualTestContext::from_window(win.into(), cx);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    let err = win.read_with(cx, |r, cx| {
        r.0.read(cx)
            .content()
            .clone()
            .downcast::<gpui_shell::ScriptView>()
            .ok()
            .and_then(|v| v.read(cx).build_error().map(str::to_owned))
    });
    assert_eq!(
        err.unwrap(),
        None,
        "changes git info + log + commit preview must draw with zero errors"
    );
    visual.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // Verify external (out-of-project) ACP changed files render cleanly in sidebar + detail pane + split mode.
    let ext_setup = r#"
        this.root = '/fixture/repo';
        this.context = this.viewKey();
        this.files = [];
        this.externalFiles = [
            { path: '/tmp/buildlink-audit-claude/harness.py', displayPath: '/tmp/buildlink-audit-claude/harness.py', on: null, add: 3, del: 1, status: 'M', sourceKind: 'agent-diff', terminal: 'a65', turn: 1 },
            { path: '/tmp/buildlink-audit-claude/x0_smoke.py', displayPath: '/tmp/buildlink-audit-claude/x0_smoke.py', on: null, add: 15, del: 0, status: 'A', sourceKind: 'file-content', terminal: 'a65', turn: 1 },
        ];
        this.selectedExternal = this.externalFiles[0];
        this.setLines(['@@ -1,1 +1,3 @@', '-old_line()', '+new_line()', '+extra_line()']);
    "#;
    let ext_tree = describe_with_values(
        cx,
        &staged,
        "mods/changes",
        fixture(true, json!({}), updates("current", "current")),
        Some(ext_setup),
    )
    .unwrap();
    assert!(
        ext_tree.contains("changes-external-section"),
        "external files sidebar section must render: {ext_tree}"
    );
    assert!(
        ext_tree.contains("chg-ext-banner"),
        "external file preview banner must render: {ext_tree}"
    );
    assert!(
        ext_tree.contains("chg-ext-open-file"),
        "open in files button must render: {ext_tree}"
    );
    assert!(
        ext_tree.contains("chg-ext-close"),
        "external preview back button must render: {ext_tree}"
    );
    assert!(
        ext_tree.contains("/tmp/buildlink-audit-claude/harness.py"),
        "external path must be visible: {ext_tree}"
    );

    let rt_ext = staged.runtime();
    let ext_wrapped = staged.wrapper("mods/changes", ext_setup);
    let win_ext =
        cx.add_window(|window, cx| RootedView(rt_ext.try_load(&ext_wrapped, window, cx).unwrap()));
    let mut visual_ext = VisualTestContext::from_window(win_ext.into(), cx);
    visual_ext.update(|window, cx| window.draw(cx).clear(cx));
    visual_ext.run_until_parked();
    let ext_err = win_ext.read_with(cx, |r, cx| {
        r.0.read(cx)
            .content()
            .clone()
            .downcast::<gpui_shell::ScriptView>()
            .ok()
            .and_then(|v| v.read(cx).build_error().map(str::to_owned))
    });
    assert_eq!(
        ext_err.unwrap(),
        None,
        "changes external file diff must draw with zero errors"
    );
    visual_ext.update(|window, _| window.remove_window());
    cx.run_until_parked();

    // Verify in-project preview (e.g. already-committed or gitignored file inside repo) never renders as External.
    let in_proj_setup = r#"
        this.root = '/fixture/repo';
        this.context = this.viewKey();
        this.files = [];
        this.externalFiles = [];
        this.selectedExternal = {
            path: '/fixture/repo/src/committed.rs',
            displayPath: 'src/committed.rs',
            relPath: 'src/committed.rs',
            inProject: true,
            on: null,
            add: 2,
            del: 1,
            status: 'M',
            sourceKind: 'agent-diff',
            terminal: 'a65',
            turn: 1,
        };
        this.setLines(['@@ -1,1 +1,2 @@', '-old_line()', '+new_line()', '+extra_line()']);
    "#;
    let in_proj_tree = describe_with_values(
        cx,
        &staged,
        "mods/changes",
        fixture(true, json!({}), updates("current", "current")),
        Some(in_proj_setup),
    )
    .unwrap();
    assert!(
        !in_proj_tree.contains("changes-external-section"),
        "in-project preview must not show external section: {in_proj_tree}"
    );
    assert!(
        in_proj_tree.contains("chg-ext-banner"),
        "in-project preview banner must render: {in_proj_tree}"
    );
    assert!(
        in_proj_tree.contains("In project"),
        "in-project preview must be labeled In project: {in_proj_tree}"
    );
    assert!(
        in_proj_tree.contains("src/committed.rs"),
        "in-project preview must show relative path: {in_proj_tree}"
    );
}

