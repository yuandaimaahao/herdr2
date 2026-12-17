use super::*;

fn parse_probe(line: &str) -> (usize, usize, usize, bool, bool) {
    let mut val_len = 0usize;
    let mut sel_start = 0usize;
    let mut sel_end = 0usize;
    let mut focused = false;
    let mut has_undo = false;
    for part in line.trim_matches('"').split_whitespace() {
        if let Some(v) = part.strip_prefix("VAL_LEN=") {
            val_len = v.parse().unwrap_or(0);
        } else if let Some(v) = part.strip_prefix("SEL=") {
            if let Some((a, b)) = v.split_once("..") {
                sel_start = a.parse().unwrap_or(0);
                sel_end = b.parse().unwrap_or(0);
            }
        } else if let Some(v) = part.strip_prefix("FOC=") {
            focused = v == "true";
        } else if let Some(v) = part.strip_prefix("UNDO=") {
            has_undo = v == "true";
        }
    }
    (val_len, sel_start, sel_end, focused, has_undo)
}

/// Regression: in a multi-`ShellRoot` window (like `AppWindow`, where `workspace-status`
/// is painted after the `peek` pane), dragging or double-clicking inside the ACP composer
/// `Textarea` after AI polish or after undo must keep focus on the composer and select
/// text cleanly even when selectable transcript `TextView` entries sit directly behind
/// `bottomOverlay`. Transcript selection above the composer must continue working too.
#[gpui::test]
fn acp_composer_selection_and_editing_survive_polish_and_undo_with_sibling_shell_root(
    cx: &mut TestAppContext,
) {
    use gpui::{
        Modifiers, MouseButton, ParentElement as _, Styled as _, VisualTestContext, point, px, size,
    };
    use std::ops::Deref as _;

    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let mut peek_values = fixture(
        true,
        json!({ "terminal": "a1", "acp": true, "tab": true }),
        updates("current", "current"),
    );
    peek_values.insert(
        "terminals".into(),
        json!([{ "address": "a1", "acp": true, "state": "live", "cwd": "/fixture/project", "status": "idle" }]),
    );

    let calls = Rc::new(RefCell::new(Calls::default()));
    let (polish_tx, polish_rx) = async_channel::bounded::<()>(1);
    let (cmd_tx, cmd_rx) = async_channel::bounded::<String>(4);
    let mut host_mod = module(peek_values, calls.clone());
    host_mod = host_mod.async_function("nextCommand", move |_| {
        let rx = cmd_rx.clone();
        Ok(async move {
            match rx.recv().await {
                Ok(cmd) => Ok(HostValue::Str(cmd)),
                Err(_) => std::future::pending::<gpui_shell::HostResult>().await,
            }
        })
    });
    host_mod = host_mod.async_function("h2", move |a| {
        let argv = a.get(0).map(from_host).unwrap_or(Value::Null);
        let is_polish = argv
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v == "polish-prompt"));
        let is_read = argv
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v == "read"));
        let rx = polish_rx.clone();
        Ok(async move {
            if is_polish {
                let _ = rx.recv().await;
                let out = json!({
                    "usedAi": true,
                    "polished": "请排查并修复以下问题：\n1. 在 ACP Agent 模式下执行 AI 润色后，输入框文本选择异常。\n2. 点击反悔恢复按钮后，依然无法正常用鼠标选中文本。\n3. 请补充单元测试与回归验证，确保润色和恢复后都可以自由选择和编辑。\n4. 检查中文多行自动增高和滚动偏移场景。\n5. 检查第 5 行文本。\n6. 检查第 6 行文本。\n7. 检查第 7 行文本。\n8. 检查第 8 行文本。\n9. 检查第 9 行文本。",
                    "summary": "补充排查步骤与验证要求"
                });
                return Ok(to_host(&json!({ "code": 0, "stdout": out.to_string(), "stderr": "" })));
            }
            if is_read {
                let mut entries = Vec::new();
                for i in 1..=20 {
                    entries.push(json!({
                        "id": format!("u-{i}"),
                        "kind": "user",
                        "text": format!("这是第 {i} 轮用户提问：请帮我分析一下 ACP Agent 模式下输入框和文本选择的交互逻辑。")
                    }));
                    entries.push(json!({
                        "id": format!("a-{i}"),
                        "kind": "assistant",
                        "text": format!("好的，这是第 {i} 轮回复内容，包含足够长的文字以确保对话区域铺满整个视口并延伸到输入框卡片下方：\n\n- 检查 `TextView.markdown` 的可选中区域是否与 `bottomOverlay` 重叠。\n- 检查 `acp-composer-card` 的事件冒泡和遮挡行为。")
                    }));
                }
                let out = json!({
                    "kind": "acp",
                    "state": "live",
                    "entries": entries
                });
                return Ok(to_host(&json!({ "code": 0, "stdout": out.to_string(), "stderr": "" })));
            }
            Ok(to_host(&json!({ "code": 0, "stdout": "{}", "stderr": "" })))
        })
    });
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-polish-sel.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(host_mod)
            .unwrap(),
    );

    let runtime = staged.runtime();
    let dir = staged.0.clone();
    std::fs::write(
        dir.join("main.js"),
        r#"
        import { div } from 'gpui-kit';
        import { v_flex } from 'gpui-base';
        import Real from './mods/peek/main.js';
        export default class ProbePeek extends Real {
          init(props, cx) {
            super.init(props, cx);
            this.input.set_value('润色前测试一下能不能选文本');
            this.input.set_selected_range({ start: 13, end: 13 });
          }
          render(cx) {
            const el = super.render(cx);
            const sel = this.input?.selected_range?.() ?? { start: -1, end: -1 };
            const val = this.input?.value?.() ?? '';
            return v_flex().size_full().child(el).child(
              div().id('probe-bar').h(20).flex_none().child(
                `VAL_LEN=${val.length} SEL=${sel.start}..${sel.end} FOC=${this.inputFocused} UNDO=${this.polishUndoText != null}`
              )
            );
          }
        }
        "#,
    )
    .unwrap();

    let status_dir = staged.0.join("status-bar");
    std::fs::create_dir_all(&status_dir).unwrap();
    std::fs::write(
        status_dir.join("main.js"),
        "import { div } from 'gpui-kit'; export default class Status { render() { return div().h(28).child('status'); } }",
    )
    .unwrap();

    struct PaneAndStatus(
        gpui::Entity<gpui_shell::ShellRoot>,
        gpui::Entity<gpui_shell::ShellRoot>,
    );
    impl gpui::Render for PaneAndStatus {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
                .flex()
                .flex_col()
                .size_full()
                .child(gpui::div().flex_1().min_h_0().child(self.0.clone()))
                .child(gpui::div().flex_none().h(px(28.)).child(self.1.clone()))
        }
    }

    let win = cx.open_window(size(px(900.), px(728.)), |window, cx| {
        let peek_root = runtime.try_load(&dir, window, cx).unwrap();
        let status_root = runtime.try_load(&status_dir, window, cx).unwrap();
        PaneAndStatus(peek_root, status_root)
    });
    let view: gpui::Entity<gpui_shell::ScriptView> = win
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(*win.deref(), cx);
    visual.update(|window, _| window.activate_window());

    let draw = |visual: &mut VisualTestContext| {
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
    };
    let probe = |visual: &mut VisualTestContext| -> (usize, usize, usize, bool, bool) {
        visual.update(|window, cx| {
            view.update(cx, |v, cx| v.refresh(cx));
            window.draw(cx).clear(cx);
        });
        let line = visual.update(|_, cx| {
            let tree = view
                .read(cx)
                .snapshot()
                .map(gpui_shell::RenderSnapshot::debug_tree)
                .unwrap_or_default();
            tree.lines()
                .find(|l| l.contains("VAL_LEN="))
                .and_then(|l| l.split("text ").nth(1))
                .unwrap_or("")
                .trim()
                .to_string()
        });
        parse_probe(&line)
    };

    draw(&mut visual);
    draw(&mut visual);

    // 1. Trigger AI polish via #acp-polish click and resolve after spinner renders.
    visual.simulate_click(point(px(700.), px(610.)), Modifiers::default());
    draw(&mut visual);
    visual
        .background_executor
        .advance_clock(std::time::Duration::from_millis(300));
    draw(&mut visual);

    // Scroll transcript up so selectable TextView entries sit directly behind bottomOverlay.
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: point(px(300.), px(200.)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(600.))),
        ..Default::default()
    });
    draw(&mut visual);

    polish_tx.try_send(()).unwrap();
    draw(&mut visual);
    draw(&mut visual);

    // 2. Drag L->R inside polished textarea while transcript TextView sits behind bottomOverlay.
    visual.simulate_mouse_down(point(px(140.), px(460.)), MouseButton::Left, Modifiers::default());
    let (_, _, _, foc_after_down, has_undo) = probe(&mut visual);
    assert!(has_undo, "polish undo banner should be active after polish");
    assert!(
        foc_after_down,
        "textarea must keep focus on mouse down (sibling ShellRoot TextSelectionLayer must not steal focus to transcript behind composer)"
    );
    visual.simulate_mouse_move(
        point(px(280.), px(460.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_up(point(px(280.), px(460.)), MouseButton::Left, Modifiers::default());
    let (polished_len, s_start, s_end, foc_after_drag, _) = probe(&mut visual);
    let ts_after_polish_drag =
        visual.update(|window, cx| gpui_base::TextSelection::selected_text(window, cx));
    assert!(polished_len > 100, "polished prompt should be loaded, got len={polished_len}");
    assert!(
        s_end > s_start,
        "dragging in polished textarea must select text, got {s_start}..{s_end}"
    );
    assert!(foc_after_drag, "textarea must stay focused after drag selection");
    assert!(
        ts_after_polish_drag.is_empty(),
        "dragging in composer must not select transcript behind it, got {ts_after_polish_drag:?}"
    );

    // 3. Double-click in polished textarea selects word and keeps focus for editing.
    let _ = visual.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(180.), px(460.)),
                modifiers: Modifiers::default(),
                click_count: 2,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(180.), px(460.)),
                modifiers: Modifiers::default(),
                click_count: 2,
            }),
            cx,
        );
    });
    draw(&mut visual);
    let (_, d_start, d_end, foc_after_dbl, _) = probe(&mut visual);
    assert!(d_end > d_start, "double-click must select text, got {d_start}..{d_end}");
    assert!(foc_after_dbl, "textarea must keep focus after double-click");

    // Typing replaces the selected range inside the polished prompt.
    visual.simulate_keystrokes("X");
    let (edited_len, _, _, _, _) = probe(&mut visual);
    assert_eq!(
        edited_len,
        polished_len - (d_end - d_start) + 1,
        "typing after polish must edit the textarea content"
    );

    // 4. Undo polish and verify selection & editing still work with transcript directly behind composer.
    cmd_tx.try_send("polish_undo".into()).unwrap();
    draw(&mut visual);
    draw(&mut visual);
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: point(px(300.), px(200.)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(120.))),
        ..Default::default()
    });
    draw(&mut visual);

    visual.simulate_mouse_down(point(px(140.), px(560.)), MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(
        point(px(260.), px(560.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_up(point(px(260.), px(560.)), MouseButton::Left, Modifiers::default());
    let (orig_len, u_start, u_end, foc_after_undo_drag, has_undo_after) = probe(&mut visual);
    let ts_after_undo_drag =
        visual.update(|window, cx| gpui_base::TextSelection::selected_text(window, cx));
    assert!(!has_undo_after, "undo banner should be cleared after polish_undo");
    assert_eq!(orig_len, 13, "original prompt should be restored");
    assert!(
        u_end > u_start,
        "dragging in textarea after polish undo must select text, got {u_start}..{u_end}"
    );
    assert!(foc_after_undo_drag, "textarea must stay focused after undo drag");
    assert!(
        ts_after_undo_drag.is_empty(),
        "dragging in composer after undo must not select transcript behind it, got {ts_after_undo_drag:?}"
    );

    visual.simulate_keystrokes("Z");
    let (after_type_len, _, _, _, _) = probe(&mut visual);
    assert_eq!(
        after_type_len,
        orig_len - (u_end - u_start) + 1,
        "typing after undo must replace selected text"
    );

    // 5. Transcript text selection above bottomOverlay must still work inside the same multi-root window.
    visual.simulate_mouse_down(point(px(200.), px(120.)), MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(
        point(px(500.), px(220.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_up(point(px(500.), px(220.)), MouseButton::Left, Modifiers::default());
    draw(&mut visual);
    let transcript_sel =
        visual.update(|window, cx| gpui_base::TextSelection::selected_text(window, cx));
    assert!(
        !transcript_sel.trim().is_empty(),
        "selecting text in acp-transcript above composer must continue to work"
    );

    visual.update(|window, _| window.remove_window());
    cx.run_until_parked();
}
