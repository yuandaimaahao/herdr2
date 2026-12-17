use super::*;

#[gpui::test]
fn prompt_polish_renders_across_acp_cli_pane_prompt_and_flash_note(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1) Peek composer (ACP & CLI chat view) renders Polish button + polished undo banner with shortcut hint.
    let peek_setup = r#"
        this.input.set_value('请修复登录超时问题并补充单元测试');
        this.polishUndoText = '修下登录超时';
        this.polishSummary = '明确修复范围与测试要求';
        this.polishApplied = true;
    "#;
    let mut peek_values = fixture(
        true,
        json!({ "terminal": "a1", "acp": true, "tab": true }),
        updates("current", "current"),
    );
    peek_values.insert(
        "keys".into(),
        json!([
            { "section": "global", "keys": "ctrl-alt-p", "action": "prompt.polish" },
            { "section": "global", "keys": "ctrl-alt-u", "action": "prompt.polish_undo" }
        ]),
    );
    let acp_tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        peek_values.clone(),
        Some(peek_setup),
    )
    .unwrap();
    assert!(
        acp_tree.contains("acp-polish"),
        "peek composer must render Polish button: {acp_tree}"
    );
    assert!(
        acp_tree.contains("acp-polish-banner"),
        "peek composer must render polished summary banner: {acp_tree}"
    );
    assert!(
        acp_tree.contains("acp-polish-undo"),
        "peek composer must render undo button: {acp_tree}"
    );
    assert!(
        acp_tree.contains("Ctrl+Alt+U"),
        "peek undo button tooltip must include undo shortcut hint: {acp_tree}"
    );

    // Verify revertPolishedPrompt restores original text and hides the undo banner.
    let peek_reverted_tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        peek_values,
        Some(
            r#"
            this.input.set_value('请修复登录超时问题并补充单元测试');
            this.polishUndoText = '修下登录超时';
            this.polishSummary = '明确修复范围与测试要求';
            this.polishApplied = true;
            this.revertPolishedPrompt({ notify() {} });
            if (this.input.value() !== '修下登录超时') throw new Error('expected restored text');
        "#,
        ),
    )
    .unwrap();
    assert!(
        !peek_reverted_tree.contains("acp-polish-banner"),
        "peek undo banner must disappear after revert: {peek_reverted_tree}"
    );

    // 2) Prompt modal in mode="polish" (used by CLI raw terminal panes) renders full polisher, undo button & shortcut.
    let prompt_setup = r#"
        this.textarea.set_value('Refactor auth middleware and add retry backoff tests');
        this.polishUndoText = 'refactor auth add tests';
        this.polishSummary = 'Clarified scope and test target';
    "#;
    let mut prompt_values = fixture(
        true,
        json!({
            "overlay": "ov-polish",
            "mode": "polish",
            "terminal": "t1",
            "agentName": "Codex",
            "agentKind": "cli",
            "cwd": "/fixture/project"
        }),
        updates("current", "current"),
    );
    prompt_values.insert(
        "keys".into(),
        json!([
            { "section": "global", "keys": "ctrl-alt-p", "action": "prompt.polish" },
            { "section": "global", "keys": "ctrl-alt-u", "action": "prompt.polish_undo" }
        ]),
    );
    let prompt_tree = describe_with_values(
        cx,
        &staged,
        "mods/prompt",
        prompt_values.clone(),
        Some(prompt_setup),
    )
    .unwrap();
    assert!(
        prompt_tree.contains("prompt-polish-modal"),
        "prompt modal must render polish view: {prompt_tree}"
    );
    assert!(
        prompt_tree.contains("pm-polish-run"),
        "prompt modal must render AI Polish button: {prompt_tree}"
    );
    assert!(
        prompt_tree.contains("pm-polish-send"),
        "prompt modal must render Send button: {prompt_tree}"
    );
    assert!(
        prompt_tree.contains("pm-polish-undo"),
        "prompt modal must render Undo button: {prompt_tree}"
    );
    assert!(
        prompt_tree.contains("Ctrl+Alt+U"),
        "prompt modal undo button tooltip must include shortcut hint: {prompt_tree}"
    );
    assert!(
        prompt_tree.contains("CLI · Codex"),
        "prompt modal must show CLI agent badge: {prompt_tree}"
    );

    // Verify revertPolish in Prompt modal restores original text.
    let prompt_reverted_tree = describe_with_values(
        cx,
        &staged,
        "mods/prompt",
        prompt_values,
        Some(r#"
            this.textarea.set_value('Refactor auth middleware and add retry backoff tests');
            this.polishUndoText = 'refactor auth add tests';
            this.polishSummary = 'Clarified scope and test target';
            this.revertPolish({ notify() {} });
            if (this.textarea.value() !== 'refactor auth add tests') throw new Error('expected prompt restored');
        "#),
    )
    .unwrap();
    assert!(
        !prompt_reverted_tree.contains("pm-polish-undo"),
        "prompt undo button must disappear after revert: {prompt_reverted_tree}"
    );

    // 3) Pane header & terminals-pane header render Polish + post-polish Undo button with live shortcuts.
    let mut values = fixture(true, json!({ "pane": "p1" }), updates("current", "current"));
    values.insert(
        "keys".into(),
        json!([
            { "section": "global", "keys": "ctrl-alt-p", "action": "prompt.polish" },
            { "section": "global", "keys": "ctrl-alt-u", "action": "prompt.polish_undo" },
            { "section": "global", "keys": "ctrl-shift-h", "action": "agent.handoff" }
        ]),
    );
    values.insert(
        "panes".into(),
        json!([{
            "pane": "p1",
            "terminal": "t1",
            "acp": false,
            "structured": false,
            "title": "Codex",
            "status": "idle",
            "focused": true,
            "cwd": "/fixture/project",
            "program": { "name": "Codex", "agent": true, "tint": true }
        }]),
    );
    values.insert(
        "terminals".into(),
        json!([{
            "address": "t1",
            "title": "Codex",
            "argv": ["codex"],
            "state": "live",
            "status": "idle",
            "program": { "name": "Codex", "agent": true, "tint": true },
            "cwd": "/fixture/project"
        }]),
    );
    let pane_tree_no_undo =
        describe_with_values(cx, &staged, "mods/pane", values.clone(), None).unwrap();
    let polish_pos = pane_tree_no_undo
        .find("ph-polish-p1")
        .expect("CLI terminal pane header must render Polish button");
    assert!(
        pane_tree_no_undo.contains("Ctrl+Alt+P"),
        "Polish tooltip must include shortcut hint: {pane_tree_no_undo}"
    );
    assert!(
        !pane_tree_no_undo.contains("ph-polish-undo-p1"),
        "Undo button must stay hidden before polish completes: {pane_tree_no_undo}"
    );
    if let Some(side_pos) = pane_tree_no_undo.find("ph-side-p1") {
        assert!(
            polish_pos < side_pos,
            "Polish button must appear before Side/Fork/Handoff buttons: {pane_tree_no_undo}"
        );
    }

    let mut values_with_undo = values.clone();
    values_with_undo.insert(
        "shared".into(),
        json!({
            "polish.undo": {
                "t1": { "summary": "Clarified prompt", "createdAtMs": 1_700_000_000_000u64 }
            }
        }),
    );
    let pane_tree_undo =
        describe_with_values(cx, &staged, "mods/pane", values_with_undo.clone(), None).unwrap();
    assert!(
        pane_tree_undo.contains("ph-polish-undo-p1"),
        "CLI pane header must render post-polish undo button: {pane_tree_undo}"
    );
    assert!(
        pane_tree_undo.contains("Ctrl+Alt+U"),
        "CLI pane undo tooltip must include shortcut hint: {pane_tree_undo}"
    );

    let term_pane_tree =
        describe_with_values(cx, &staged, "mods/terminals-pane", values_with_undo, None).unwrap();
    assert!(
        term_pane_tree.contains("tm-polish-p1"),
        "terminals-pane header must render Polish button: {term_pane_tree}"
    );
    assert!(
        term_pane_tree.contains("tm-polish-undo-p1"),
        "terminals-pane header must render post-polish undo button: {term_pane_tree}"
    );
    assert!(
        term_pane_tree.contains("Ctrl+Alt+U"),
        "terminals-pane undo tooltip must include shortcut hint: {term_pane_tree}"
    );

    // 4) Flash Note compose window renders Polish + Undo button (single-entry & multi-entry) and restores on revertPolish.
    let mut fn_values = fixture(true, json!({}), updates("current", "current"));
    fn_values.insert(
        "keys".into(),
        json!([
            { "section": "global", "keys": "ctrl-alt-p", "action": "prompt.polish" },
            { "section": "global", "keys": "ctrl-alt-u", "action": "prompt.polish_undo" }
        ]),
    );
    let fn_tree = describe_with_values(
        cx,
        &staged,
        "mods/flash-note",
        fn_values.clone(),
        Some(
            r#"
            this.entryStates[0].input.set_value('优化后的闪念提示词');
            this.entryStates[0].polishUndoText = '原始闪念';
            this.entryStates[0].polishSummary = '表达更清晰';
            this.polishUndoText = '原始闪念';
            this.polishSummary = '表达更清晰';
            this.lastPolishedEntryId = this.entryStates[0].id;
        "#,
        ),
    )
    .unwrap();
    assert!(
        fn_tree.contains("fn-polish"),
        "flash-note composer must render Polish button: {fn_tree}"
    );
    assert!(
        fn_tree.contains("fn-polish-undo"),
        "flash-note single-entry must render Undo button: {fn_tree}"
    );
    assert!(
        fn_tree.contains("Ctrl+Alt+U"),
        "flash-note undo tooltip must include shortcut hint: {fn_tree}"
    );

    // Verify multi-entry shortcut undo restores the last polished entry even if focus moved to another entry.
    let fn_multi_tree = describe_with_values(
        cx,
        &staged,
        "mods/flash-note",
        fn_values,
        Some(r#"
            const e2 = this.addEntry({ notify() {} }, '润色后的第二条');
            e2.polishUndoText = '第二条原文';
            e2.polishSummary = '补充细节';
            this.lastPolishedEntryId = e2.id;
            this.activeEntryIndex = 0;
            this.revertPolish({ notify() {} });
            if (e2.input.value() !== '第二条原文') throw new Error('expected multi-entry undo to restore last polished entry');
            if (e2.polishUndoText !== null) throw new Error('expected polishUndoText cleared');
        "#),
    )
    .unwrap();
    assert!(
        !fn_multi_tree.contains("fn-polish-undo-1"),
        "multi-entry undo banner must clear after revert: {fn_multi_tree}"
    );

    // 4b) Toast renders explicit post-polish undo button with shortcut tooltip when buttonAction + actionLabel are set.
    let mut toast_values = fixture(
        true,
        json!({
            "overlay": "ov-toast-1",
            "title": "✨ Input polished",
            "body": "Clarified prompt",
            "level": "info",
            "actionLabel": "↩ Undo",
            "actionTooltip": "Undo last polish and restore original input",
            "buttonAction": { "name": "prompt.polish_undo", "args": { "terminal": "t1" } }
        }),
        updates("current", "current"),
    );
    toast_values.insert(
        "keys".into(),
        json!([
            { "section": "global", "keys": "ctrl-alt-u", "action": "prompt.polish_undo" }
        ]),
    );
    let toast_tree = describe_with_values(cx, &staged, "mods/toast", toast_values, None).unwrap();
    assert!(
        toast_tree.contains("toast-action-btn"),
        "post-polish toast must render undo action button: {toast_tree}"
    );
    assert!(
        toast_tree.contains("Ctrl+Alt+U"),
        "post-polish toast button tooltip must include shortcut hint: {toast_tree}"
    );

    // 5) Floating hot-reloadable polish-progress mod renders polishing & applying states cleanly.
    let mut pp_values = fixture(true, json!({}), updates("current", "current"));
    pp_values.insert(
        "shared".into(),
        json!({
            "polish.state": {
                "id": 7,
                "addr": "t1",
                "preview": "第一行输入 第二行约束",
                "lineCount": 3,
                "stage": "polishing",
                "startedAtMs": 1_700_000_000_000u64,
                "stageChangedAtMs": 1_700_000_000_000u64
            }
        }),
    );
    let pp_tree =
        describe_with_values(cx, &staged, "mods/polish-progress", pp_values, None).unwrap();
    assert!(
        pp_tree.contains("polish-progress-card"),
        "polish-progress mod must render card: {pp_tree}"
    );
    assert!(
        pp_tree.contains("polish-progress-cancel"),
        "polish-progress mod must render cancel button while polishing: {pp_tree}"
    );
    assert!(
        pp_tree.contains("3 lines"),
        "polish-progress mod must show multi-line badge: {pp_tree}"
    );
    assert!(
        pp_tree.contains("第一行输入 第二行约束"),
        "polish-progress mod must show prompt preview: {pp_tree}"
    );
}

#[gpui::test]
fn prompt_predict_ui_supports_acp_ghost_text_and_cli_popup(cx: &mut TestAppContext) {
    let staged = Staged::new();

    // 1) ACP peek composer renders Predict button, prediction bar, cycles with Shift+Tab,
    //    and accepts into Textarea with Tab (storing undo snapshot).
    let mut peek_values = fixture(
        true,
        json!({ "terminal": "a1", "acp": true, "tab": true }),
        updates("current", "current"),
    );
    peek_values.insert(
        "terminals".into(),
        json!([
            {
                "address": "a1",
                "title": "Claude ACP",
                "acp": true,
                "agent": "claude",
                "state": "live",
                "status": "idle",
                "cwd": "/fixture/project"
            }
        ]),
    );
    peek_values.insert(
        "keys".into(),
        json!([
            { "section": "global", "keys": "ctrl-alt-g", "action": "prompt.predict" }
        ]),
    );
    let peek_tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        peek_values.clone(),
        Some(
            r#"
            this.predictMode = 'next_turn';
            this.predictBaseDraft = '';
            this.predictItems = [
                { label: 'Run tests', text: 'Run cargo test to verify the change', kind: 'verify' },
                { label: 'Review diff', text: 'Review git diff before committing', kind: 'commit' },
                { label: 'Update docs', text: 'Document the new behavior in README', kind: 'next' }
            ];
            this.predictIdx = 0;
            this.syncPredictGhostText();
        "#,
        ),
    )
    .unwrap();
    assert!(
        peek_tree.contains("acp-predict"),
        "peek composer must render Predict button: {peek_tree}"
    );
    assert!(
        peek_tree.contains("Ctrl+Alt+G"),
        "peek Predict button tooltip must include shortcut hint: {peek_tree}"
    );
    assert!(
        peek_tree.contains("acp-predict-banner"),
        "peek composer must render prediction banner when suggestions are active: {peek_tree}"
    );
    assert!(
        peek_tree.contains("acp-predict-opt-0")
            && peek_tree.contains("acp-predict-opt-1")
            && peek_tree.contains("acp-predict-opt-2"),
        "peek prediction banner must render all 3 candidate cards: {peek_tree}"
    );
    assert!(
        peek_tree.contains("Run cargo test to verify the change")
            && peek_tree.contains("Review git diff before committing")
            && peek_tree.contains("Document the new behavior in README"),
        "peek prediction banner must display all 3 full prompt texts simultaneously without switching: {peek_tree}"
    );

    // Verify Shift+Tab switches candidate and Tab accepts into input with undo snapshot.
    let _ = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        peek_values,
        Some(
            r#"
            this.predictMode = 'next_turn';
            this.predictBaseDraft = '';
            this.predictItems = [
                { label: 'First', text: 'First prompt', kind: 'next' },
                { label: 'Second', text: 'Second prompt', kind: 'verify' }
            ];
            this.predictIdx = 0;
            this.syncPredictGhostText();
            const switched = this.handleCompletionKeyDown({ key: 'tab', modifiers: { shift: true, control: false, alt: false, platform: false } }, { notify() {} });
            if (!switched || this.predictIdx !== 1) throw new Error('expected Shift+Tab to cycle prediction');
            const accepted = this.handleCompletionKeyDown({ key: 'tab', modifiers: { shift: false, control: false, alt: false, platform: false } }, { notify() {} });
            if (!accepted || this.input.value() !== 'Second prompt') throw new Error('expected Tab to accept selected prediction');
            if (this.predictItems.length !== 0) throw new Error('expected prediction cleared after accept');
            if (this.polishUndoText !== '') throw new Error('expected undo snapshot recorded');
        "#,
        ),
    )
    .unwrap();

    // 2) CLI pane header renders Predict button with shortcut tooltip.
    let mut pane_values = fixture(true, json!({ "pane": "p1" }), updates("current", "current"));
    pane_values.insert(
        "terminals".into(),
        json!([
            {
                "address": "t1",
                "title": "Claude CLI",
                "argv": ["claude"],
                "state": "live",
                "status": "idle",
                "program": { "name": "Claude", "agent": true, "tint": true },
                "cwd": "/fixture/project"
            }
        ]),
    );
    pane_values.insert(
        "keys".into(),
        json!([
            { "section": "global", "keys": "ctrl-alt-g", "action": "prompt.predict" }
        ]),
    );
    let pane_tree = describe_with_values(cx, &staged, "mods/pane", pane_values, None).unwrap();
    assert!(
        pane_tree.contains("ph-predict-p1"),
        "CLI pane header must render Predict button: {pane_tree}"
    );
    assert!(
        pane_tree.contains("Ctrl+Alt+G"),
        "CLI pane Predict button tooltip must include shortcut hint: {pane_tree}"
    );

    // 3) CLI prompt-predict popup mod renders predicting and ready states cleanly.
    let mut loading_vals = fixture(true, json!({}), updates("current", "current"));
    loading_vals.insert(
        "shared".into(),
        json!({
            "predict.state": {
                "id": 11,
                "addr": "t1",
                "title": "Claude CLI",
                "mode": "complete",
                "draft": "fix the panic in",
                "startedAtMs": 1_700_000_000_000u64,
                "stage": "predicting",
                "selected": 0,
                "suggestions": []
            }
        }),
    );
    let loading_tree =
        describe_with_values(cx, &staged, "mods/prompt-predict", loading_vals, None).unwrap();
    assert!(
        loading_tree.contains("prompt-predict-card") && loading_tree.contains("prompt-predict-cancel"),
        "prompt-predict mod must render loading card + cancel button: {loading_tree}"
    );

    let mut ready_vals = fixture(true, json!({}), updates("current", "current"));
    ready_vals.insert(
        "shared".into(),
        json!({
            "predict.state": {
                "id": 12,
                "addr": "t1",
                "title": "Claude CLI",
                "mode": "next_turn",
                "draft": "",
                "startedAtMs": 1_700_000_000_000u64,
                "stage": "ready",
                "selected": 1,
                "suggestions": [
                    { "label": "Run tests", "text": "Run cargo test -p herdr2", "kind": "verify" },
                    { "label": "Check diff", "text": "Inspect git diff for regressions", "kind": "commit" }
                ]
            }
        }),
    );
    let ready_tree =
        describe_with_values(cx, &staged, "mods/prompt-predict", ready_vals, None).unwrap();
    assert!(
        ready_tree.contains("prompt-predict-item-0") && ready_tree.contains("prompt-predict-item-1"),
        "prompt-predict mod must render selectable suggestion items: {ready_tree}"
    );
    assert!(
        ready_tree.contains("Inspect git diff for regressions"),
        "prompt-predict mod must render suggestion text: {ready_tree}"
    );
}

#[gpui::test]
fn prompt_predict_acp_preserves_long_suffix_and_multiline_without_truncation(cx: &mut TestAppContext) {
    let staged = Staged::new();
    let mut peek_values = fixture(
        true,
        json!({ "terminal": "a1", "acp": true, "tab": true }),
        updates("current", "current"),
    );
    peek_values.insert(
        "terminals".into(),
        json!([
            {
                "address": "a1",
                "title": "Claude ACP",
                "acp": true,
                "agent": "claude",
                "state": "live",
                "status": "idle",
                "cwd": "/fixture/project"
            }
        ]),
    );

    let tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        peek_values,
        Some(
            r#"
            const draft = '同步禅道任务 http://zentao.example.com/zentao/execution-task-1234.html';
            const fullLong = draft + ' 到 "D:\\android\\Documents\\Doc\\工具\\需求整理\\需求说明.md"';
            const fullMulti = '第一行：同步任务到文档\r\n第二行：核对路径 "D:\\android\\Documents\\Doc\\需求说明.md"\n第三行：输出变更摘要';

            this.applyComposerText(draft, draft.length);
            this.predictMode = 'complete';
            this.predictBaseDraft = draft;
            this.predictItems = [
                { label: '同步到文档', text: fullLong, kind: 'complete' },
                { label: '多行指令', text: fullMulti, kind: 'complete' },
            ];
            this.predictIdx = 0;
            this.syncPredictGhostText();

            const suffix = this.predictGhostSuffix();
            const expectedSuffix = ' 到 "D:\\android\\Documents\\Doc\\工具\\需求整理\\需求说明.md"';
            if (suffix !== expectedSuffix) {
                throw new Error('expected full unsliced ghost suffix, got: ' + JSON.stringify(suffix));
            }

            // Moving caret into the middle of the draft suppresses inline ghost overlap
            // while keeping the full suggestion available for preview/Tab accept.
            this.input.set_selected_range({ start: 4, end: 4 });
            if (this.predictGhostSuffix() !== null) {
                throw new Error('expected ghost suffix hidden when caret is not at end of draft');
            }
            this.input.set_selected_range({ start: draft.length, end: draft.length });
            if (this.predictGhostSuffix() !== expectedSuffix) {
                throw new Error('expected ghost suffix restored when caret returns to end');
            }

            // Accepting long completion writes the complete text without truncation.
            const acceptedLong = this.handleCompletionKeyDown(
                { key: 'tab', modifiers: { shift: false, control: false, alt: false, platform: false } },
                { notify() {} },
            );
            if (!acceptedLong || this.input.value() !== fullLong) {
                throw new Error('expected Tab to write full long completion without truncation: ' + JSON.stringify(this.input.value()));
            }
            const selAfterLong = this.input.selected_range();
            if (selAfterLong.start !== fullLong.length || selAfterLong.end !== fullLong.length) {
                throw new Error('expected caret at end after accepting long completion: ' + JSON.stringify(selAfterLong));
            }

            // Empty draft + CRLF/LF multi-line prediction normalizes to LF and preserves all newlines.
            this.applyComposerText('', 0);
            this.predictMode = 'next_turn';
            this.predictBaseDraft = '';
            this.predictItems = [{ label: '多行指令', text: fullMulti, kind: 'next' }];
            this.predictIdx = 0;
            this.syncPredictGhostText();
            const expectedMulti = '第一行：同步任务到文档\n第二行：核对路径 "D:\\android\\Documents\\Doc\\需求说明.md"\n第三行：输出变更摘要';
            if (this.predictGhostSuffix() !== expectedMulti) {
                throw new Error('expected CRLF normalized and newlines preserved in ghost suffix: ' + JSON.stringify(this.predictGhostSuffix()));
            }
            const acceptedMulti = this.handleCompletionKeyDown(
                { key: 'tab', modifiers: { shift: false, control: false, alt: false, platform: false } },
                { notify() {} },
            );
            if (!acceptedMulti || this.input.value() !== expectedMulti) {
                throw new Error('expected Tab to preserve multi-line newlines verbatim: ' + JSON.stringify(this.input.value()));
            }
        "#,
        ),
    )
    .unwrap();
    assert!(
        tree.contains("acp-input-area"),
        "peek composer must remain rendered after accepting predictions: {tree}"
    );
}

#[gpui::test]
fn prompt_predict_textarea_ghost_text_soft_wraps_and_auto_grows(cx: &mut TestAppContext) {
    use gpui::{
        AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _,
        VisualTestContext, Window, div, px, size,
    };
    use gpui_base::input::{InputBase, Textarea, TextareaState};

    struct GhostWrapHarness(gpui::Entity<TextareaState>);

    impl Render for GhostWrapHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().flex_col().items_start().child(
                div().w(px(280.)).child(
                    InputBase::new("ghost-wrap-test")
                        .flex()
                        .items_start()
                        .w_full()
                        .child(Textarea::new(&self.0)),
                ),
            )
        }
    }

    cx.update(gpui_base::init);
    let mut textarea = None;
    let window = cx.open_window(size(px(300.), px(400.)), |window, cx| {
        let state = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8));
        textarea = Some(state.clone());
        GhostWrapHarness(state)
    });
    let textarea = textarea.unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);

    let draft = "同步禅道任务 http://zentao.example.com/task-123.html";
    let long_single_line_ghost =
        " 到 \"D:\\android\\Documents\\Doc\\工具\\需求整理\\需求说明.md\"，并把关键验收项整理成表格输出";
    let multiline_ghost = format!("{long_single_line_ghost}\n第二行：核对接口字段\n第三行：输出改动清单");

    let draw_settled = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
    };

    cx.update(|window, cx| {
        textarea.update(cx, |state, cx| {
            state.set_value(draft, window, cx);
            let end = state.value().len();
            state.set_selected_range(end..end, cx);
            state.focus(window, cx);
        });
    });
    draw_settled(&mut cx);
    let base_height = cx.read(|cx| textarea.read(cx).input_bounds().size.height);

    // 1) Long single-line ghost suffix (no '\n') must soft-wrap and auto-grow the textarea.
    cx.update(|_, cx| {
        textarea.update(cx, |state, cx| {
            state.set_ghost_text(Some(long_single_line_ghost.to_string()), cx);
        });
    });
    draw_settled(&mut cx);
    let wrapped_height = cx.read(|cx| textarea.read(cx).input_bounds().size.height);
    assert!(
        wrapped_height > base_height,
        "long single-line ghost text must soft-wrap and grow textarea height: wrapped={wrapped_height:?}, base={base_height:?}"
    );

    // 2) Adding explicit newlines expands further without losing line breaks.
    cx.update(|_, cx| {
        textarea.update(cx, |state, cx| {
            state.set_ghost_text(Some(multiline_ghost), cx);
        });
    });
    draw_settled(&mut cx);
    let multiline_height = cx.read(|cx| textarea.read(cx).input_bounds().size.height);
    assert!(
        multiline_height > wrapped_height,
        "multi-line ghost text must preserve explicit newlines and expand height further: multi={multiline_height:?}, wrapped={wrapped_height:?}"
    );

    // 3) Clearing ghost text restores the textarea height back to the draft height.
    cx.update(|_, cx| {
        textarea.update(cx, |state, cx| {
            state.set_ghost_text(None, cx);
        });
    });
    draw_settled(&mut cx);
    let restored_height = cx.read(|cx| textarea.read(cx).input_bounds().size.height);
    assert_eq!(
        restored_height, base_height,
        "clearing ghost text must restore textarea height to base draft height"
    );
}

#[gpui::test]
fn send_context_button_and_dialog_support_cli_and_acp_targets(cx: &mut TestAppContext) {
    let staged = Staged::new();
    let mut values = fixture(true, json!({ "pane": "p1" }), updates("current", "current"));
    values.insert(
        "terminals".into(),
        json!([
            {
                "address": "wsl/t1",
                "title": "Claude CLI",
                "argv": ["claude"],
                "state": "live",
                "status": "idle",
                "program": { "name": "Claude", "agent": true, "tint": true },
                "cwd": "/fixture/project"
            },
            {
                "address": "wsl/a2",
                "title": "Codex ACP",
                "acp": true,
                "agent": "codex",
                "state": "live",
                "status": "working",
                "program": { "name": "Codex", "agent": true, "tint": true },
                "cwd": "/fixture/project"
            },
            {
                "address": "t3",
                "title": "ZCode CLI",
                "argv": ["zcode"],
                "state": "live",
                "status": "idle",
                "program": { "name": "ZCode", "agent": true, "tint": true },
                "cwd": "D:/work/project"
            }
        ]),
    );
    values.insert(
        "agents".into(),
        json!([
            { "address": "wsl/t1", "title": "Claude CLI", "status": "idle", "space_name": "Main" },
            { "address": "wsl/a2", "title": "Codex ACP", "acp": true, "status": "working", "space_name": "Main" },
            { "address": "t3", "title": "ZCode CLI", "status": "idle", "space_name": "Windows" }
        ]),
    );

    // 1) CLI agent pane header renders Send Context button.
    values.insert(
        "panes".into(),
        json!([{
            "pane": "p1",
            "tab": "tab1",
            "terminal": "wsl/t1",
            "acp": false,
            "structured": false,
            "status": "idle",
            "program": { "name": "Claude", "agent": true, "tint": true },
            "cwd": "/fixture/project"
        }]),
    );
    let cli_pane = describe_with_values(cx, &staged, "mods/pane", values.clone(), None).unwrap();
    assert!(
        cli_pane.contains("ph-send-ctx-p1"),
        "CLI pane header must render Send Context button: {cli_pane}"
    );
    let cli_term_pane =
        describe_with_values(cx, &staged, "mods/terminals-pane", values.clone(), None).unwrap();
    assert!(
        cli_term_pane.contains("tm-send-ctx-p1"),
        "terminals-pane header must render Send Context button: {cli_term_pane}"
    );

    // 2) ACP agent pane header also renders Send Context button.
    let mut acp_values = values.clone();
    acp_values.insert(
        "panes".into(),
        json!([{
            "pane": "p1",
            "tab": "tab1",
            "terminal": "wsl/a2",
            "acp": true,
            "structured": true,
            "status": "working",
            "program": { "name": "Codex", "agent": true, "tint": true },
            "cwd": "/fixture/project"
        }]),
    );
    let acp_pane = describe_with_values(cx, &staged, "mods/pane", acp_values, None).unwrap();
    assert!(
        acp_pane.contains("ph-send-ctx-p1"),
        "ACP pane header must render Send Context button: {acp_pane}"
    );

    // 3) Handoff dialog in `send-context` mode lists both ACP and CLI live targets (excluding source), hides creation tabs, and renders note input.
    let mut dlg_values = values.clone();
    dlg_values.insert(
        "props".into(),
        json!({ "overlay": "handoff", "source": "wsl/t1", "kind": "send-context" }),
    );
    let dlg_tree = describe_with_values(cx, &staged, "mods/handoff", dlg_values, None).unwrap();
    assert!(
        dlg_tree.contains("ho-send-target-wsl/a2"),
        "send-context dialog must list live ACP target: {dlg_tree}"
    );
    assert!(
        dlg_tree.contains("ho-send-target-t3"),
        "send-context dialog must list live CLI target: {dlg_tree}"
    );
    assert!(
        !dlg_tree.contains("ho-send-target-wsl/t1"),
        "send-context dialog must exclude source session: {dlg_tree}"
    );
    assert!(
        !dlg_tree.contains("ho-mode-handoff"),
        "send-context dialog must hide creation mode tabs: {dlg_tree}"
    );
    assert!(
        dlg_tree.contains("ho-prompt-input"),
        "send-context dialog must render optional note textarea: {dlg_tree}"
    );
    assert!(
        dlg_tree.contains("ho-focus-target-toggle"),
        "send-context dialog must render focus toggle: {dlg_tree}"
    );
    assert!(
        dlg_tree.contains("ho-turns-1"),
        "send-context dialog must render 1-turn preset: {dlg_tree}"
    );
    assert!(
        dlg_tree.contains("ho-turns-2"),
        "send-context dialog must render 2-turn preset: {dlg_tree}"
    );
    assert!(
        dlg_tree.contains("ho-turns-4"),
        "send-context dialog must render 4-turn preset: {dlg_tree}"
    );
    assert!(
        dlg_tree.contains("ho-turns-0"),
        "send-context dialog must render All preset: {dlg_tree}"
    );
    assert!(
        dlg_tree.contains("ho-turns-custom"),
        "send-context dialog must render Custom turn option: {dlg_tree}"
    );
    assert!(
        !dlg_tree.contains("ho-turns-8"),
        "send-context dialog must not render 8-turn preset: {dlg_tree}"
    );
    assert!(
        !dlg_tree.contains("ho-turns-15"),
        "send-context dialog must not render 15-turn preset: {dlg_tree}"
    );
}

#[gpui::test]
fn polish_shortcut_conflict_dialog_and_settings_sync(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1) Confirm dialog with hideCancel omits the Cancel button and shows primary + secondary actions.
    let mut values = fixture(
        true,
        json!({
            "overlay": "polish-shortcut-conflict",
            "title": "润色快捷键已被其他软件占用",
            "detail": "检测到全局热键 Ctrl+Alt+P 已被系统中的其他软件占用。\n已自动切换为 Ctrl+Alt+R。",
            "hideCancel": true,
            "confirmLabel": "知道了",
            "secondary": {
                "label": "打开快捷键设置",
                "command": { "name": "app.settings", "args": { "section": "keyboard" } }
            }
        }),
        updates("current", "current"),
    );
    let dlg = describe_with_values(cx, &staged, "mods/confirm", values.clone(), None).unwrap();
    assert!(
        dlg.contains("yes"),
        "conflict dialog must show confirm button: {dlg}"
    );
    assert!(
        dlg.contains("secondary"),
        "conflict dialog must show settings button: {dlg}"
    );
    assert!(
        !dlg.contains("\"id\":\"no\"") && !dlg.contains("#no"),
        "hideCancel must omit cancel button: {dlg}"
    );

    // 2) Settings keyboard section reflects updated keys() binding for prompt.polish.
    let mut st_props = props();
    st_props["section"] = json!("keyboard");
    values = fixture(true, st_props, updates("current", "current"));
    values.insert("window".into(), json!({ "platform": "windows" }));
    values.insert(
        "keys".into(),
        json!([
            { "section": "global", "keys": "ctrl-alt-r", "action": "prompt.polish" },
            { "section": "global", "keys": "ctrl-alt-u", "action": "prompt.polish_undo" }
        ]),
    );
    let st = describe_with_values(cx, &staged, "frame/settings", values.clone(), None).unwrap();
    assert!(
        st.contains("st-key-global-prompt.polish"),
        "settings must show polish row: {st}"
    );
    assert!(
        st.contains("Ctrl + Alt + R"),
        "settings must show reassigned polish chord: {st}"
    );

    // 3) Peek & pane tooltips also display the reassigned shortcut from keys().
    let mut peek_values = fixture(
        true,
        json!({ "terminal": "a1", "acp": true, "tab": true }),
        updates("current", "current"),
    );
    peek_values.insert(
        "keys".into(),
        json!([
            { "section": "global", "keys": "ctrl-alt-r", "action": "prompt.polish" },
            { "section": "global", "keys": "ctrl-alt-u", "action": "prompt.polish_undo" }
        ]),
    );
    let peek_tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        peek_values,
        Some("this.input.set_value('测试提示词');"),
    )
    .unwrap();
    assert!(
        peek_tree.contains("Ctrl+Alt+R"),
        "peek polish tooltip must show reassigned shortcut: {peek_tree}"
    );
}


#[gpui::test]
fn ai_polish_button_stops_spinning_after_result_arrives(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref as _;
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // Helper: mounts a mod in a real VisualTestContext where `startPolish*` runs from a
    // call-scoped `cx` (same `ContextBinding::Call` lifetime as `on_click`), awaits async `h2`,
    // and verifies the view re-renders with the polished text and WITHOUT a lingering spinner.
    let assert_polish_finishes = |cx: &mut TestAppContext,
                                  entry: &str,
                                  values: BTreeMap<String, Value>,
                                  setup: &str,
                                  expected_banner_id: &str| {
        let calls = Rc::new(RefCell::new(Calls::default()));
        static NEXT_POLISH_STORE: AtomicU64 = AtomicU64::new(0);
        gpui_shell::policy::set_default(
            Policy::new()
                .with_storage_path(staged.0.join(format!(
                    "store-polish-spin-{}.json",
                    NEXT_POLISH_STORE.fetch_add(1, Ordering::Relaxed)
                )))
                .with_capabilities(
                    Capabilities::new()
                        .storage(true)
                        .read_roots([staged.0.clone()]),
                )
                .with_host_module(module(values, calls.clone()))
                .unwrap(),
        );
        let runtime = staged.runtime();
        let root = staged.wrapper(entry, setup);
        let win =
            cx.add_window(|window, cx| RootedView(runtime.try_load(&root, window, cx).unwrap()));
        let view: gpui::Entity<gpui_shell::ScriptView> = win
            .read_with(cx, |root, cx| {
                root.0.read(cx).content().clone().downcast().unwrap()
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(*win.deref(), cx);
        visual.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let tree = visual.update(|_, cx| {
            view.read(cx)
                .snapshot()
                .map(gpui_shell::RenderSnapshot::debug_tree)
                .unwrap_or_default()
        });
        assert!(
            calls
                .borrow()
                .effects
                .iter()
                .any(|(name, _)| name == "h2.polish"),
            "{entry}: expected h2 ai polish-prompt call, got {:?}",
            calls.borrow().effects
        );
        assert!(
            tree.contains(expected_banner_id),
            "{entry}: expected post-polish banner `{expected_banner_id}` after async polish completed: {tree}"
        );
        assert!(
            !tree.contains("spinner.svg")
                && !tree.contains("Polishing…")
                && !tree.contains("润色中…"),
            "{entry}: AI polish button stayed stuck spinning after result arrived: {tree}"
        );
        visual.update(|window, _| window.remove_window());
        cx.run_until_parked();
    };

    // 1) Flash Note compose window (`#fn-polish` -> `startPolishIdea(cx)`)
    let fn_values = fixture(
        true,
        json!({ "mode": "compose" }),
        updates("current", "current"),
    );
    assert_polish_finishes(
        cx,
        "mods/flash-note",
        fn_values,
        "this.entryStates[0].input.set_value('fix login bug'); this.startPolishIdea(cx);",
        "fn-polish-banner",
    );

    // 2) Prompt polish modal (`#pm-polish-run` -> `startPolish(cx)`)
    let pm_values = fixture(
        true,
        json!({ "mode": "polish", "value": "fix login bug", "terminal": "t1", "agentKind": "cli", "overlay": "ov-pm" }),
        updates("current", "current"),
    );
    assert_polish_finishes(
        cx,
        "mods/prompt",
        pm_values,
        "this.startPolish(cx);",
        "pm-polish-banner",
    );

    // 3) Peek ACP composer (`#acp-polish` -> `startPolishPrompt(cx)`)
    let mut peek_values = fixture(
        true,
        json!({ "terminal": "a1", "acp": true }),
        updates("current", "current"),
    );
    peek_values.insert(
        "terminals".into(),
        json!([{ "address": "a1", "acp": true, "state": "live", "cwd": "/fixture/project", "status": "idle" }]),
    );
    assert_polish_finishes(
        cx,
        "mods/peek",
        peek_values,
        "this.input.set_value('fix login bug'); this.startPolishPrompt(cx);",
        "acp-polish-banner",
    );
}

#[gpui::test]
fn send_context_target_list_scrolls_long_agent_lists(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut vals = fixture(
        true,
        json!({"overlay": "handoff", "source": "t1", "kind": "send-context"}),
        updates("current", "current"),
    );
    let terminals: Vec<Value> = (1..=11)
        .map(|i| {
            json!({
                "address": format!("t{i}"), "title": format!("Agent {i}"), "argv": ["pi"],
                "state": "live", "status": "idle", "cwd": "/fixture/project",
                "program": {"name": "Pi", "agent": true, "tint": true}
            })
        })
        .collect();
    vals.insert("terminals".into(), json!(terminals));
    let tree = describe_with_values(cx, &staged, "mods/handoff", vals.clone(), None).unwrap();
    let lines: Vec<&str> = tree.lines().collect();
    let idx = lines
        .iter()
        .position(|line| line.contains("ho-send-target-scroll"))
        .unwrap();
    assert!(
        lines[idx].contains("overflow_y_scrollbar") && !lines[idx].contains("on_scroll_wheel"),
        "target list scroller must own native wheel scrolling without intercepting it: {tree}"
    );
    assert!(
        lines[..idx].iter().rev().take(4).any(|l| l.contains("on_scroll_wheel")),
        "outer wrapper must stop wheel chaining after native scroll: {tree}"
    );
    let calls = Rc::new(RefCell::new(Calls::default()));
    std::fs::write(
        staged.0.join("main.js"),
        "import Real from './mods/handoff/main.js'; import { setShared } from 'herdr'; export default class S extends Real { render() { const el = super.render(); setShared('test.into', this.intoTarget); return el; } }",
    )
    .unwrap();
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-ho-target-scroll.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(vals, calls.clone()))
            .unwrap(),
    );
    let runtime = staged.runtime();
    let wrapper_dir = staged.0.clone();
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
    let draw = |visual: &mut VisualTestContext| {
        for _ in 0..2 {
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
        }
    };
    draw(&mut visual);
    let into = |calls: &Rc<RefCell<Calls>>| {
        calls
            .borrow()
            .shared
            .get("test.into")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    assert_eq!(into(&calls), "t2", "first live target must be selected initially");
    let mut row1_y = None;
    for y in (80..280).step_by(4) {
        visual.simulate_click(
            gpui::point(gpui::px(280.), gpui::px(y as f32)),
            Default::default(),
        );
        visual.run_until_parked();
        let found = into(&calls);
        if !found.is_empty() && found != "t2" {
            row1_y = Some(y as f32);
            break;
        }
    }
    let row1_y = row1_y.expect("click scan must hit a target row");
    let wheel_pt = gpui::point(gpui::px(280.), gpui::px(row1_y));
    visual.simulate_mouse_move(wheel_pt, None, Default::default());
    let wheel = |visual: &mut VisualTestContext, dy: f32| {
        visual.simulate_event(gpui::ScrollWheelEvent {
            position: wheel_pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(dy))),
            ..Default::default()
        });
        draw(visual);
    };
    for _ in 0..5 {
        wheel(&mut visual, -200.);
    }
    let mut reached_last = false;
    for y in (row1_y as i32..=row1_y as i32 + 154).step_by(4) {
        visual.simulate_click(
            gpui::point(gpui::px(280.), gpui::px(y as f32)),
            Default::default(),
        );
        visual.run_until_parked();
        if into(&calls) == "t11" {
            reached_last = true;
            break;
        }
    }
    assert!(
        reached_last,
        "wheel down must bring last target t11 into clickable view, got {:?}",
        into(&calls)
    );
    for _ in 0..5 {
        wheel(&mut visual, 200.);
    }
    visual.simulate_click(
        gpui::point(gpui::px(280.), gpui::px(row1_y - 19.)),
        Default::default(),
    );
    visual.run_until_parked();
    assert_eq!(
        into(&calls),
        "t2",
        "wheel up must bring first target t2 back into clickable view"
    );
    visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}

