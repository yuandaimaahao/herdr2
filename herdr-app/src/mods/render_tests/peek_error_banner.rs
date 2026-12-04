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
