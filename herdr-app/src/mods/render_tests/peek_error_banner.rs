use super::*;

#[gpui::test]
fn peek_composer_send_failure_keeps_error_banner_and_draft_across_reload(cx: &mut TestAppContext) {
    use gpui::{Modifiers, VisualTestContext, point, px};
    use std::ops::Deref as _;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({
        "key":"codex","name":"Codex","icon":null,"tint":true,"tile":"#112233",
        "color":"#10a37f","shell":false,"agent":true
    });
    let mut values = fixture(
        true,
        json!({ "terminal": "a1", "acp": true, "tab": true, "pane": "p2" }),
        updates("current", "current"),
    );
    values.insert("terminals".into(), json!([
        {
            "address": "a1", "acp": true, "name": "Codex", "title": "Codex",
            "argv": ["codex-acp"], "parent": null, "labels": {}, "state": "live", "status": "idle",
            "turn": 1,
            "available_commands": [
                { "name": "compact", "description": "Compact context", "source": "command" }
            ],
            "report": { "app": "codex" }, "program": program, "cwd": "/fixture/project"
        }
    ]));
    values.insert("agents".into(), json!([
        {
            "address": "a1", "agent": "codex", "acp": true, "pane": "p2", "space": "s1",
            "space_name": "Local", "tab": "tab1", "tab_index": 1, "tab_name": "Codex",
            "status": "idle", "app": "codex", "program": program, "title": "Codex",
            "seq": 1, "focused": true
        }
    ]));

    let calls = Rc::new(RefCell::new(Calls::default()));
    let host_calls_module = calls.clone();
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-send-fail-banner.json"))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(
                module(values, calls.clone()).async_function("h2", move |a| {
                    let first = a.get(0).map(from_host).unwrap_or(Value::Null);
                    let reply = if first
                        .as_array()
                        .is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("send"))
                    {
                        calls.borrow_mut().effects.push(("h2.send".into(), vec![first.clone()]));
                        json!({
                            "code": 5,
                            "stdout": "",
                            "stderr": "{\"error\":{\"kind\":\"unavailable\",\"message\":\"a1 is blocked\"}}"
                        })
                    } else if first == json!(["read", "--json", "a1"]) {
                        calls.borrow_mut().effects.push(("h2.read".into(), vec![first.clone()]));
                        json!({
                            "code": 0,
                            "stdout": serde_json::to_string(&json!({
                                "complete": true,
                                "entries": [
                                    {"kind":"user","turn":1,"text":"Fix bug","ts_ms":1700000000000i64},
                                    {"kind":"assistant","turn":1,"text":"Found the issue.","ts_ms":1700000001000i64}
                                ],
                                "text": ""
                            }))
                            .unwrap(),
                            "stderr": ""
                        })
                    } else if first == json!(["get", "--json", "a1"]) {
                        calls.borrow_mut().effects.push(("h2.get".into(), vec![first.clone()]));
                        json!({
                            "code": 0,
                            "stdout": serde_json::to_string(&json!({
                                "address": "a1", "state": "live", "status": "idle", "turn": 1,
                                "cwd": "/fixture/project", "inbox_len": 0, "config_options": []
                            }))
                            .unwrap(),
                            "stderr": ""
                        })
                    } else {
                        json!({"code": 0, "stdout": "{}", "stderr": ""})
                    };
                    Ok(async move { Ok(to_host(&reply)) })
                }),
            )
            .unwrap(),
    );
    let calls = &host_calls_module;
    // The wrapper pins a click probe (fires the exact `reloadTranscript` under test) at a known
    // position (top-left), plus a live composer-value probe (textarea values are not in the
    // debug tree), pinned at the bottom-left.
    let dir = staged.0.clone();
    std::fs::write(
        dir.join("main.js"),
        r#"import { div } from 'gpui-kit';
import Real from './mods/peek/main.js';
export default class Scenario extends Real {
  init(props, cx) { super.init(props, cx); this.input?.focus?.(); }
  render(cx) {
    const el = super.render(cx);
    return div().size_full().relative()
      .child(el)
      .child(div().id('probe-reload').absolute().top(0).left(0).w(20).h(20)
        .on_click(() => { this.reloadTranscript(this.cx, { forceDetail: true }); }))
      .child(div().id('probe-value').absolute().bottom(0).left(0)
        .child(`VALUE=[[${this.input?.value?.() ?? ''}]]`));
  }
}"#,
    )
    .unwrap();
    let runtime = staged.runtime();
    let window = cx.add_window(|window, cx| RootedView(runtime.try_load(&dir, window, cx).unwrap()));
    let view: gpui::Entity<gpui_shell::ScriptView> = window
        .read_with(cx, |root, cx| root.0.read(cx).content().clone().downcast().unwrap())
        .unwrap();
    let mut visual = VisualTestContext::from_window(*window.deref(), cx);
    let pump = |v: &mut VisualTestContext| {
        v.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });
        v.run_until_parked();
    };
    pump(&mut visual);
    pump(&mut visual);

    let tree = |visual: &mut VisualTestContext| {
        visual.update(|_, cx| {
            view.read(cx).snapshot().map(gpui_shell::RenderSnapshot::debug_tree).unwrap_or_default()
        })
    };
    let host_calls = |calls: &Rc<RefCell<Calls>>, key: &str| -> usize {
        calls.borrow().effects.iter().filter(|(k, _)| k == key).count()
    };

    let before = tree(&mut visual);
    assert!(!before.contains("acp-error-banner"), "idle peek must start without a banner: {before}");
    assert!(!before.contains("draft msg"), "composer must start empty: {before}");
    let gets_at_rest = host_calls(calls, "h2.get");
    assert!(gets_at_rest >= 1, "initial mount must load agent detail");

    // 1) Submitting the draft fails (h2 send exits 5): banner appears, draft is restored.
    visual.simulate_input("draft msg");
    pump(&mut visual);
    visual.simulate_keystrokes("enter");
    pump(&mut visual);
    let after_send = tree(&mut visual);
    assert!(after_send.contains("acp-error-banner"), "failed send must show the banner: {after_send}");
    assert!(after_send.contains("a1 is blocked"), "banner must carry the failure message: {after_send}");
    assert!(after_send.contains("VALUE=[[draft msg]]"), "unsent draft must be restored: {after_send}");
    assert_eq!(host_calls(calls, "h2.send"), 1);
    assert_eq!(
        host_calls(calls, "h2.get"),
        gets_at_rest,
        "a failed send must NOT schedule a reload"
    );

    // 2) Force `reloadTranscript(cx, { forceDetail: true })` via the probe:
    //    the banner and the restored draft must both survive it.
    visual.simulate_click(point(px(10.), px(10.)), Modifiers::default());
    pump(&mut visual);
    let after_reload = tree(&mut visual);
    assert_eq!(
        host_calls(calls, "h2.get"),
        gets_at_rest + 1,
        "the forced reload must actually run (forceDetail refreshes agent detail)"
    );
    assert!(after_reload.contains("acp-error-banner"), "banner must survive the reload: {after_reload}");
    assert!(after_reload.contains("a1 is blocked"), "banner message must survive the reload: {after_reload}");
    assert!(after_reload.contains("VALUE=[[draft msg]]"), "draft must survive the reload: {after_reload}");

    // 3) Clicking #acp-error-dismiss clears the banner. The test display is 1920x1080, so the
    //    justify-between dismiss button (h 22, px 5, icon 12) centers near the right edge.
    visual.simulate_click(point(px(1891.), px(19.)), Modifiers::default());
    pump(&mut visual);
    let after_dismiss = tree(&mut visual);
    assert!(!after_dismiss.contains("acp-error-banner"), "dismiss must clear the banner: {after_dismiss}");
    assert!(!after_dismiss.contains("a1 is blocked"), "dismiss must clear the message: {after_dismiss}");

    visual.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

#[gpui::test]
fn acp_code_blocks_render_copy_buttons_for_top_level_and_nested_markdown(cx: &mut TestAppContext) {
    use gpui::{Modifiers, VisualTestContext};
    use std::ops::Deref as _;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({
        "key":"claude","name":"Claude","icon":null,"tint":true,"tile":"#112233",
        "color":"#d97757","shell":false,"agent":true
    });
    let mut values = fixture(
        true,
        json!({ "terminal": "a14", "acp": true, "tab": true }),
        updates("current", "current"),
    );
    values.insert(
        "terminals".into(),
        json!([
            {
                "address": "a14",
                "title": "Claude ACP",
                "acp": true,
                "agent": "claude",
                "state": "live",
                "status": "idle",
                "turn": 1,
                "program": program,
                "cwd": "/fixture/project"
            }
        ]),
    );
    values.insert(
        "agents".into(),
        json!([
            {
                "address": "a14",
                "agent": "claude",
                "acp": true,
                "pane": "p1",
                "space": "s1",
                "space_name": "Local",
                "tab": "tab1",
                "tab_index": 1,
                "tab_name": "Claude",
                "status": "idle",
                "app": "claude",
                "program": program,
                "title": "Claude ACP",
                "seq": 1,
                "focused": true
            }
        ]),
    );

    let calls = Rc::new(RefCell::new(Calls::default()));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-code-copy.json"))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(
                module(values, calls.clone()).async_function("h2", move |a| {
                    let first = a.get(0).map(from_host).unwrap_or(Value::Null);
                    let reply = if first == json!(["read", "--json", "a14"]) {
                        json!({
                            "code": 0,
                            "stdout": serde_json::to_string(&json!({
                                "complete": true,
                                "entries": [
                                    {
                                        "kind": "user",
                                        "turn": 1,
                                        "text": "如何配置 No proxy?",
                                        "ts_ms": 1700000000000i64
                                    },
                                    {
                                        "kind": "assistant",
                                        "turn": 1,
                                        "text": "1. 在 `No proxy for:` 中填入：\n\n   ```text\n   localhost, 127.0.0.1, ::1\n   ```\n\n2. 点击 Apply。\n\n```rust\nfn top_level() {}\n```",
                                        "ts_ms": 1700000001000i64
                                    }
                                ],
                                "text": ""
                            }))
                            .unwrap(),
                            "stderr": ""
                        })
                    } else if first == json!(["get", "--json", "a14"]) {
                        json!({
                            "code": 0,
                            "stdout": serde_json::to_string(&json!({
                                "address": "a14", "state": "live", "status": "idle", "turn": 1,
                                "cwd": "/fixture/project", "inbox_len": 0, "config_options": []
                            }))
                            .unwrap(),
                            "stderr": ""
                        })
                    } else {
                        json!({"code": 0, "stdout": "{}", "stderr": ""})
                    };
                    Ok(async move { Ok(to_host(&reply)) })
                }),
            )
            .unwrap(),
    );

    let root_dir = staged.0.join("mods/peek");
    let runtime = staged.runtime();
    let window = cx.add_window(|window, cx| RootedView(runtime.try_load(&root_dir, window, cx).unwrap()));
    let view: gpui::Entity<gpui_shell::ScriptView> = window
        .read_with(cx, |root, cx| root.0.read(cx).content().clone().downcast().unwrap())
        .unwrap();
    let mut visual = VisualTestContext::from_window(*window.deref(), cx);
    for _ in 0..3 {
        visual.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }

    let snapshot_tree = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    // 1) Top-level code block renders `#acp-codecard-...` with its header Copy button.
    assert!(
        snapshot_tree.contains("acp-codecard-") && snapshot_tree.contains("copy-"),
        "top-level ACP code block must render code card and Copy button: {snapshot_tree}"
    );

    // 2) List-nested code block (`1. ... \n   ```text\n   localhost, 127.0.0.1, ::1\n   ````)
    //    paints the native `tv-code-copy` action button inside `TextView.markdown`, and clicking
    //    it copies the exact code payload to the clipboard!
    let copy_bounds = visual
        .debug_bounds("tv-code-copy")
        .expect("list-nested Markdown code block must paint a `tv-code-copy` button");
    visual.simulate_click(copy_bounds.center(), Modifiers::default());
    visual.run_until_parked();

    let clip = visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(
        clip.as_deref(),
        Some("localhost, 127.0.0.1, ::1"),
        "clicking native code-block Copy button must copy nested code block text"
    );

    visual.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

#[gpui::test]
fn acp_multi_question_card_renders_per_question_steps_and_supports_arrow_navigation(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref as _;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({
        "key":"codex","name":"Codex","icon":null,"tint":true,"tile":"#112233",
        "color":"#10a37f","shell":false,"agent":true
    });
    let mut values = fixture(
        true,
        json!({ "terminal": "a15", "acp": true, "tab": true, "pane": "p2" }),
        updates("current", "current"),
    );
    values.insert("terminals".into(), json!([
        {
            "address": "a15", "acp": true, "name": "Codex", "title": "Codex",
            "argv": ["codex-acp"], "parent": null, "labels": {}, "state": "live", "status": "idle",
            "turn": 1, "available_commands": [], "report": { "app": "codex" },
            "program": program, "cwd": "/fixture/project"
        }
    ]));
    values.insert("agents".into(), json!([
        {
            "address": "a15", "agent": "codex", "acp": true, "pane": "p2", "space": "s1",
            "space_name": "Local", "tab": "tab1", "tab_index": 1, "tab_name": "Codex",
            "status": "idle", "app": "codex", "program": program, "title": "Codex",
            "seq": 1, "focused": true
        }
    ]));

    let assistant_text = concat!(
        "请确认你的选择（连同上一条的 2 项）：\n\n",
        "1. **横屏 90° 偏转（Case 2 & 3）**：本轮按 方案 1（`I` 模式内置横屏 90° 补偿 + 设置面板左/右/不旋转切换），还是 方案 2（先只做 `I` 模式 + 黑边裁剪，横屏留到下一轮）？\n",
        "2. **`FancPlatApi.aar` 衔接**：方式 A 还是 方式 B？\n",
        "3. **AirPlay 是否自动切 `I` 模式**：保持不自动覆盖（用户手动选 `iOS(I)` 并记住），还是 AirPlay 启动时自动切 `I`？"
    );

    let calls = Rc::new(RefCell::new(Calls::default()));
    let calls_ref = calls.clone();
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-multi-q-card.json"))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(
                module(values, calls.clone()).async_function("h2", move |a| {
                    let first = a.get(0).map(from_host).unwrap_or(Value::Null);
                    let reply = if first
                        .as_array()
                        .is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("send"))
                    {
                        calls.borrow_mut().effects.push(("h2.send".into(), vec![first.clone()]));
                        json!({"code": 0, "stdout": "{}", "stderr": ""})
                    } else if first == json!(["read", "--json", "a15"]) {
                        json!({
                            "code": 0,
                            "stdout": serde_json::to_string(&json!({
                                "complete": true,
                                "entries": [
                                    {"kind": "user", "turn": 1, "text": "继续", "ts_ms": 1700000000000i64},
                                    {"kind": "assistant", "turn": 1, "text": assistant_text, "ts_ms": 1700000001000i64}
                                ],
                                "text": ""
                            }))
                            .unwrap(),
                            "stderr": ""
                        })
                    } else if first == json!(["get", "--json", "a15"]) {
                        json!({
                            "code": 0,
                            "stdout": serde_json::to_string(&json!({
                                "address": "a15", "state": "live", "status": "idle", "turn": 1,
                                "cwd": "/fixture/project", "inbox_len": 0, "config_options": []
                            }))
                            .unwrap(),
                            "stderr": ""
                        })
                    } else {
                        json!({"code": 0, "stdout": "{}", "stderr": ""})
                    };
                    Ok(async move { Ok(to_host(&reply)) })
                }),
            )
            .unwrap(),
    );

    let root_dir = staged.0.join("mods/peek");
    let runtime = staged.runtime();
    let window = cx.add_window(|window, cx| RootedView(runtime.try_load(&root_dir, window, cx).unwrap()));
    let view: gpui::Entity<gpui_shell::ScriptView> = window
        .read_with(cx, |root, cx| root.0.read(cx).content().clone().downcast().unwrap())
        .unwrap();
    let mut visual = VisualTestContext::from_window(*window.deref(), cx);
    let draw = |visual: &mut VisualTestContext| {
        for _ in 0..3 {
            visual.update(|window, cx| {
                window.activate_window();
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
        }
    };
    draw(&mut visual);

    let tree_step1 = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(tree_step1.contains("acp-question-card"), "question card must render: {tree_step1}");
    assert!(tree_step1.contains("acp-q-stepper"), "3-question card must show stepper: {tree_step1}");
    assert!(tree_step1.contains("1 / 3"), "initial step must be 1 / 3: {tree_step1}");
    assert!(tree_step1.contains("方案 1") && tree_step1.contains("方案 2"), "step 1 must show Q1 options: {tree_step1}");
    assert!(tree_step1.contains("acp-q-next"), "non-last step must show Next button: {tree_step1}");
    assert!(!tree_step1.contains("acp-q-submit"), "non-last step must not show Submit button: {tree_step1}");

    // Step 1: Down selects 方案 2, Enter advances to Step 2
    visual.simulate_keystrokes("down enter");
    draw(&mut visual);
    let tree_step2 = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(tree_step2.contains("2 / 3"), "Enter on step 1 must advance to 2 / 3: {tree_step2}");
    assert!(tree_step2.contains("方式 A") && tree_step2.contains("方式 B"), "step 2 must show Q2 options: {tree_step2}");

    // Step 2: keep default 方式 A, Enter advances to Step 3
    visual.simulate_keystrokes("enter");
    draw(&mut visual);
    let tree_step3 = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(tree_step3.contains("3 / 3"), "Enter on step 2 must advance to 3 / 3: {tree_step3}");
    assert!(tree_step3.contains("保持不自动覆盖") && tree_step3.contains("AirPlay 启动时自动切"), "step 3 must show Q3 options: {tree_step3}");
    assert!(tree_step3.contains("acp-q-submit"), "last step must show Submit button: {tree_step3}");

    // Step 3: Down selects AirPlay 启动时自动切 `I`, Enter submits all 3 answers
    visual.simulate_keystrokes("down enter");
    draw(&mut visual);

    let sent = calls_ref
        .borrow()
        .effects
        .iter()
        .find(|(k, _)| k == "h2.send")
        .and_then(|(_, args)| args.first())
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.last())
        .and_then(Value::as_str)
        .map(str::to_string)
        .expect("submitting step 3 must invoke h2 send");
    assert!(sent.contains("→ 方案 2"), "Q1 answer should be 方案 2: {sent}");
    assert!(sent.contains("→ 方式 A"), "Q2 answer should be 方式 A: {sent}");
    assert!(sent.contains("→ AirPlay 启动时自动切 `I`"), "Q3 answer should be AirPlay 启动时自动切 `I`: {sent}");

    visual.update(|window, _| window.remove_window());
    cx.run_until_parked();
}
