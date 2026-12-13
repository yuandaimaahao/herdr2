use super::*;

#[gpui::test]
fn acp_peek_renders_t3_conversation_and_permission_card(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"pi", "name":"Pi", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    let mut values = fixture(
        true,
        json!({"overlay":"o1","terminal":"a1","acp":true}),
        updates("current", "current"),
    );
    values.insert("terminals".into(), json!([
        {"address":"t1","name":"Build","title":"Build","argv":["pi"],"parent":null,"labels":{},"state":"running","status":"working","report":{"app":"pi"},"program":program,"cwd":"/fixture/project"},
        {"address":"a1","name":"Reviewer","title":"Reviewer","argv":["pi"],"parent":"t1","labels":{},"state":"running","status":"blocked","turn":2,"transcript_seq":4,"inbox_len":2,"pending_permission":{"request_id":"req-1","title":"Run cargo test","options":[{"option_id":"once","name":"Allow once"}]},"report":{"app":"pi"},"program":program,"cwd":"/fixture/project"}
    ]));
    values.insert("agents".into(), json!([
        {"address":"t1","pane":"p1","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Build","status":"working","app":"pi","program":program,"title":"Build","seq":1,"focused":true},
        {"address":"a1","pane":"","space":"s1","space_name":"Local","tab":"","tab_index":0,"tab_name":"","status":"blocked","app":"pi","program":program,"title":"Reviewer","seq":2,"focused":false}
    ]));

    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-acp-peek.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let runtime = staged.runtime();
    let root = staged.0.join("mods/peek");
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(runtime, root, policy, window, cx).unwrap();
            let _initial = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();

    // Let async `h2(["read", "--json", "a1"])` resolve and trigger re-render.
    cx.run_until_parked();
    let tree = window
        .update(cx, |_, window, cx| session.describe(window, cx).unwrap())
        .unwrap();
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    assert!(
        calls.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls.borrow().unexpected
    );
    assert!(
        !tree.contains("<h2"),
        "raw <h2 envelope leaked into rendered tree: {tree}"
    );
    assert!(
        tree.contains("Fix bug"),
        "cleaned user prompt missing: {tree}"
    );
    assert!(tree.contains("from Build"), "parent badge missing: {tree}");
    assert!(
        tree.contains("1 tool call · 1 thought · 1 plan"),
        "activity group summary missing: {tree}"
    );
    assert!(
        tree.contains("copy-as-4-code-1"),
        "code card copy button missing: {tree}"
    );
    assert!(
        !tree.contains("Diagnostic stderr"),
        "noisy stderr diagnostic drawer should be hidden: {tree}"
    );
    assert!(
        tree.contains("Sandbox warning"),
        "error card missing: {tree}"
    );
    assert!(
        tree.contains("Run cargo test"),
        "permission card title missing: {tree}"
    );
    assert!(
        tree.contains("perm-opt-0"),
        "permission approve option missing: {tree}"
    );
    assert!(
        tree.contains("2 queued"),
        "queued inbox pill missing: {tree}"
    );
    assert!(
        tree.contains("acp-stage"),
        "floating transcript stage missing: {tree}"
    );
    assert!(
        tree.contains("acp-u-fold-u-0"),
        "delegated prompt FoldedMessageHeader missing: {tree}"
    );
    assert!(
        tree.contains("acp-composer-card"),
        "composer card missing: {tree}"
    );
    assert!(
        tree.contains("acp-input-area"),
        "spacious composer input area missing: {tree}"
    );
    assert!(
        tree.contains("acp-send"),
        "composer send button missing: {tree}"
    );
    assert!(
        tree.contains("wrap-as-4-code-1"),
        "code card wrap toggle missing: {tree}"
    );
    assert!(
        tree.contains("acp-cfg-bar"),
        "capability pill bar missing: {tree}"
    );
    assert!(tree.contains("GPT-5.4"), "model pill missing: {tree}");
    assert!(tree.contains("High"), "reasoning pill missing: {tree}");
    assert!(tree.contains("Fast"), "fast-mode pill missing: {tree}");
    assert!(tree.contains("Code"), "mode pill missing: {tree}");
    assert!(
        tree.contains("acp-mount-tab") && tree.contains("Open as Tab"),
        "Open as Tab button missing in dialog: {tree}"
    );
    assert!(
        tree.contains("acp-split-right") && tree.contains("Split right"),
        "Split right button missing in dialog: {tree}"
    );
    assert!(
        tree.contains("acp-attach"),
        "composer attach button missing: {tree}"
    );
}

#[gpui::test]
fn acp_peek_renders_multimodal_attachments_and_composer_drafts(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"pi", "name":"Pi", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    let mut values = fixture(
        true,
        json!({"overlay":"o1","terminal":"a_media","acp":true}),
        updates("current", "current"),
    );
    values.insert("terminals".into(), json!([
        {"address":"a_media","name":"Visual","title":"Visual","argv":["pi"],"parent":null,"labels":{},"state":"live","status":"idle","turn":1,"transcript_seq":3,"prompt_capabilities":{"image":true,"audio":false,"embeddedContext":true},"report":{"app":"pi"},"program":program,"cwd":"/fixture/project"}
    ]));
    values.insert("agents".into(), json!([
        {"address":"a_media","pane":"p1","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Visual","status":"idle","app":"pi","program":program,"title":"Visual","seq":1,"focused":true}
    ]));

    let data_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAEUlEQVR4nGMUMgn7z8DAwAAACQ0BnfdmzRUAAAAASUVORK5CYII=";
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls
        .borrow_mut()
        .images
        .insert("/fixture/files/bug-shot.png".into(), data_png.into());
    calls
        .borrow_mut()
        .images
        .insert("/fixture/files/verified.png".into(), data_png.into());
    calls
        .borrow_mut()
        .images
        .insert("/fixture/files/after.png".into(), data_png.into());

    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-acp-media.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let runtime = staged.runtime();
    let root = staged.wrapper(
        "mods/peek",
        "this.handleDropFiles(['/tmp/dropped.png', '/tmp/report.md'], cx);",
    );
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(runtime, root, policy, window, cx).unwrap();
            let _initial = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();

    cx.run_until_parked();
    let tree = window
        .update(cx, |_, window, cx| session.describe(window, cx).unwrap())
        .unwrap();
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    assert!(
        calls.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls.borrow().unexpected
    );
    assert!(
        tree.contains("acp-media-u-0-att-0") && tree.contains("bug-shot.png"),
        "user image card missing: {tree}"
    );
    assert!(
        tree.contains("acp-res-u-0-att-1") && tree.contains("spec.md"),
        "user resource card missing: {tree}"
    );
    assert!(
        tree.contains("acp-media-as-2-att-0") && tree.contains("verified.png"),
        "assistant image card missing: {tree}"
    );
    assert!(
        tree.contains("acp-res-as-2-att-1") && tree.contains("Design doc"),
        "assistant resource_link card missing: {tree}"
    );
    assert!(
        tree.contains("acp-draft-attachments"),
        "composer draft attachments bar missing: {tree}"
    );
    assert!(
        tree.contains("dropped.png") && tree.contains("report.md"),
        "dropped draft attachments missing: {tree}"
    );
    assert!(
        tree.contains("acp-attach"),
        "composer attach button missing: {tree}"
    );
}

#[gpui::test]
fn acp_peek_tab_mode_renders_background_action_without_dialog_close(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"pi", "name":"Pi", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    let mut values = fixture(
        true,
        json!({"terminal":"a1","acp":true,"tab":true,"pane":"p2"}),
        updates("current", "current"),
    );
    values.insert("terminals".into(), json!([
        {"address":"a1","name":"Reviewer","title":"Reviewer","argv":["pi"],"parent":null,"labels":{},"state":"live","status":"idle","turn":1,"transcript_seq":1,"report":{"app":"pi"},"program":program,"cwd":"/fixture/project"}
    ]));
    values.insert("agents".into(), json!([
        {"address":"a1","acp":true,"pane":"p2","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Reviewer","status":"idle","app":"pi","program":program,"title":"Reviewer","seq":1,"focused":true}
    ]));

    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-acp-tab.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let runtime = staged.runtime();
    let root = staged.0.join("mods/peek");
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(runtime, root, policy, window, cx).unwrap();
            let _initial = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();

    cx.run_until_parked();
    let tree = window
        .update(cx, |_, window, cx| session.describe(window, cx).unwrap())
        .unwrap();
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    assert!(
        calls.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls.borrow().unexpected
    );
    assert!(
        !tree.contains("acp-header"),
        "duplicate acp-header should be omitted in tab mode: {tree}"
    );
    assert!(
        !tree.contains("acp-close\""),
        "dialog close button should be omitted in tab mode: {tree}"
    );
    assert!(
        tree.contains("GPT-5.4"),
        "model pill missing in tab mode: {tree}"
    );

    let mut pane_values = fixture(
        true,
        json!({"pane":"p2","terminal":"a1"}),
        updates("current", "current"),
    );
    pane_values.insert("terminals".into(), json!([
        {"address":"a1","acp":true,"name":"Reviewer","state":"live","status":"working","program":program,"context_usage":{"used":28000,"size":200000}}
    ]));
    pane_values.insert("panes".into(), json!([
        {"pane":"p2","acp":true,"mod":"peek","terminal":"a1","tab":"tab1","title":"Reviewer","cwd":"/fixture/project","status":"working","program":program,"context_usage":{"used":28000,"size":200000},"focused":true,"zoomed":false,"movable":false}
    ]));
    let pane_tree = describe_with_values(
        cx,
        &staged,
        "mods/pane",
        pane_values.clone(),
        Some("this.hovered = true;"),
    )
    .unwrap();
    assert!(
        !pane_tree.contains("Reviewer"),
        "sole ACP tab pane omits duplicate agent name below tab pill: {pane_tree}"
    );
    assert!(
        pane_tree.contains("ph-type-p2"),
        "sole ACP pane header missing type badge: {pane_tree}"
    );
    assert!(
        pane_tree.contains("ph-time-p2"),
        "sole ACP pane header missing execution time badge: {pane_tree}"
    );
    assert!(
        pane_tree.contains("Ctx 14%"),
        "ACP pane header missing context usage ratio: {pane_tree}"
    );
    assert!(
        pane_tree.contains("ph-stop-p2"),
        "ACP pane header missing inline Stop button: {pane_tree}"
    );
    assert!(
        pane_tree.contains("ph-r-p2"),
        "ACP pane header missing split-right button: {pane_tree}"
    );
    assert!(
        pane_tree.contains("ph-x-p2"),
        "ACP pane header missing background button: {pane_tree}"
    );

    // When split alongside another pane in the same tab, the ACP pane header identifies itself by name & ACP badge.
    pane_values.insert("panes".into(), json!([
        {"pane":"p1","acp":false,"terminal":"t1","tab":"tab1","title":"zsh","cwd":"/fixture/project","status":null,"program":null,"focused":false,"zoomed":false,"movable":true},
        {"pane":"p2","acp":true,"mod":"peek","terminal":"a1","tab":"tab1","title":"Reviewer","cwd":"/fixture/project","status":"working","program":program,"context_usage":{"used":28000,"size":200000},"focused":true,"zoomed":false,"movable":true}
    ]));
    let split_tree = describe_with_values(cx, &staged, "mods/pane", pane_values, None).unwrap();
    assert!(
        split_tree.contains("Reviewer"),
        "split ACP pane header missing agent name: {split_tree}"
    );
    assert!(
        split_tree.contains("ACP"),
        "split ACP pane header missing ACP badge: {split_tree}"
    );
    assert!(
        split_tree.contains("ph-time-p2"),
        "split ACP pane header missing execution time badge: {split_tree}"
    );
}

#[gpui::test]
fn acp_capability_popup_opens_anchored_above_trigger_without_warnings(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"pi", "name":"Pi", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    let mut values = fixture(
        true,
        json!({"terminal":"a1","acp":true,"tab":true,"pane":"p2"}),
        updates("current", "current"),
    );
    let config_options = json!([
        {"id":"model","name":"Model","category":"model","kind":"select","current_value":"gpt-5.4","options":[{"value":"gpt-5.4","name":"GPT-5.4"},{"value":"gpt-5.3-codex","name":"GPT-5.3 Codex"}]},
        {"id":"fast-mode","name":"Fast Mode","category":"model_config","kind":"boolean","current_value":false}
    ]);
    values.insert("terminals".into(), json!([
        {"address":"a1","name":"Reviewer","title":"Reviewer","argv":["pi"],"parent":null,"labels":{},"state":"live","status":"idle","turn":1,"transcript_seq":1,"config_options":config_options,"report":{"app":"pi"},"program":program,"cwd":"/fixture/project"}
    ]));
    values.insert("agents".into(), json!([
        {"address":"a1","acp":true,"pane":"p2","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Reviewer","status":"idle","app":"pi","program":program,"title":"Reviewer","seq":1,"focused":true}
    ]));

    let tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        values.clone(),
        Some("this.openConfigPopover(this.configOptionsFor(this.term())[0], cx);"),
    )
    .unwrap();

    assert!(
        tree.contains("Popup \"acp-popup-model\""),
        "anchored Popup missing: {tree}"
    );
    assert!(
        tree.contains("acp-cfg-popover-model"),
        "animated popover card missing: {tree}"
    );
    assert!(
        tree.contains("GPT-5.3 Codex"),
        "model choices missing inside open popup: {tree}"
    );

    // Toggling Fast Mode while Model popup is open immediately flips Fast to On and animates Model closed.
    let after_fast = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        values,
        Some("const opts = this.configOptionsFor(this.term()); this.openConfigPopover(opts[0], cx); this.setConfigOption(opts[1], true, cx);"),
    ).unwrap();
    assert!(
        !after_fast.contains("chevron-up.svg"),
        "model trigger should close immediately on fast toggle: {after_fast}"
    );
    assert!(
        after_fast.contains("Fast Mode: On"),
        "fast-mode should toggle optimistically: {after_fast}"
    );
    assert!(
        !after_fast.contains("acp-cfg-popover-model")
            || after_fast.contains(":transition(opacity, 130ms, 0ms, ease-in)"),
        "model popup must unmount or be in its closing animation: {after_fast}"
    );
}

#[gpui::test]
fn acp_peek_renders_and_mutates_queued_inbox_items(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"pi", "name":"Pi", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    let mut values = fixture(
        true,
        json!({"terminal":"a1","acp":true,"tab":true,"pane":"p2"}),
        updates("current", "current"),
    );
    let inbox = json!([
        {"id": 101, "text": "First queued prompt", "queued_ms": 1700000000000i64},
        {"id": 102, "text": "<h2 from=\"t1\">\nSecond queued prompt\n</h2>", "from": "t1", "queued_ms": 1700000060000i64}
    ]);
    values.insert("terminals".into(), json!([
        {"address":"t1","name":"Build","title":"Build","argv":["zsh"],"parent":null,"labels":{},"state":"live","status":"idle","program":program,"cwd":"/fixture/project"},
        {"address":"a1","name":"Reviewer","title":"Reviewer","argv":["pi"],"parent":"t1","labels":{},"state":"live","status":"working","turn":2,"transcript_seq":4,"inbox_len":2,"inbox":inbox,"report":{"app":"pi"},"program":program,"cwd":"/fixture/project"}
    ]));
    values.insert("agents".into(), json!([
        {"address":"a1","acp":true,"pane":"p2","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Reviewer","status":"working","app":"pi","program":program,"title":"Reviewer","seq":1,"focused":true}
    ]));

    let tree = describe_with_values(cx, &staged, "mods/peek", values.clone(), None).unwrap();
    assert!(
        tree.contains("acp-inbox-queue"),
        "queued inbox container missing: {tree}"
    );
    assert!(
        tree.contains("Input queue (2)"),
        "queue header missing count: {tree}"
    );
    assert!(
        tree.contains("First queued prompt"),
        "first queued item missing: {tree}"
    );
    assert!(
        tree.contains("Second queued prompt"),
        "second queued item missing: {tree}"
    );
    assert!(
        tree.contains("Build (t1)"),
        "friendly sender label missing: {tree}"
    );
    assert!(
        tree.contains("acp-inbox-send-101")
            && tree.contains("acp-inbox-edit-101")
            && tree.contains("acp-inbox-rm-101"),
        "send-now/edit/remove buttons missing: {tree}"
    );
    assert!(
        !tree.contains("<h2"),
        "raw <h2 envelope leaked into queue UI: {tree}"
    );

    // Inline editor renders for item #102 and saves back via `h2 inbox edit`.
    let editing_tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        values.clone(),
        Some(
            "const items = this.inboxItemsFor(this.term()); this.startEditInboxItem(items[1], cx);",
        ),
    )
    .unwrap();
    assert!(
        editing_tree.contains("acp-inbox-editor-102"),
        "inline editor missing: {editing_tree}"
    );
    assert!(
        editing_tree.contains("acp-inbox-save-102")
            && editing_tree.contains("acp-inbox-cancel-102"),
        "editor save/cancel buttons missing: {editing_tree}"
    );

    // Saving edit then removing item #101 mutates the rendered queue cleanly.
    let after_edit = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        values.clone(),
        Some("const items = this.inboxItemsFor(this.term()); this.startEditInboxItem(items[1], cx); this.inboxEditInput.set_value('Updated second prompt'); this.saveEditInboxItem(cx);"),
    ).unwrap();
    assert!(
        after_edit.contains("Updated second prompt"),
        "optimistic/saved edit missing: {after_edit}"
    );

    let after_send_now = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        values.clone(),
        Some("this.sendInboxItemNow(102, cx);"),
    )
    .unwrap();
    assert!(
        !after_send_now.contains("Second queued prompt"),
        "sent-now queued item still visible: {after_send_now}"
    );
    assert!(
        after_send_now.contains("Input queue (1)"),
        "remaining count should drop to 1 after send now: {after_send_now}"
    );

    let after_rm = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        values,
        Some("this.removeInboxItem(101, cx);"),
    )
    .unwrap();
    assert!(
        !after_rm.contains("First queued prompt"),
        "removed queued item still visible: {after_rm}"
    );
    assert!(
        after_rm.contains("Input queue (1)"),
        "remaining count should drop to 1: {after_rm}"
    );
}

#[gpui::test]
fn acp_peek_syncs_conversation_after_checkpoint_rollback_in_shared_runtime(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let sibling_dir = staged.0.join("mods/sibling-microtask");
    std::fs::create_dir_all(&sibling_dir).unwrap();
    std::fs::write(
        sibling_dir.join("main.js"),
        r#"
import { View, div } from "gpui-kit";
import { shared } from "herdr";
export default class Sibling extends View {
  render() {
    const sync = shared("checkpoint.sync") ?? "";
    // Queue a bare microtask before peek renders in the same shared QuickJS runtime.
    Promise.resolve().then(() => {});
    return div().child(`sibling:${sync}`);
  }
}
"#,
    )
    .unwrap();

    let program = json!({"key":"claude", "name":"Claude", "icon":null, "tint":false, "tile":"#1c1d21", "color":"#ffffff", "shell":false, "agent":true});
    let calls = Rc::new(RefCell::new(Calls::default()));

    let mut peek_values = fixture(
        true,
        json!({"terminal":"a_rb","acp":true,"tab":true,"pane":"p2"}),
        updates("current", "current"),
    );
    peek_values.insert("terminals".into(), json!([
        {"address":"a_rb","acp":true,"name":"Claude","title":"Claude","argv":["claude-agent-acp"],"parent":null,"labels":{},"state":"live","status":"idle","turn":2,"transcript_seq":2,"checkpoint_seq":2,"report":{"app":"claude-code"},"program":program,"cwd":"/fixture/project"}
    ]));
    peek_values.insert("agents".into(), json!([
        {"address":"a_rb","acp":true,"pane":"p2","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Claude","status":"idle","app":"claude-code","program":program,"title":"Claude","seq":1,"focused":true}
    ]));
    let sibling_values = fixture(true, json!({}), updates("current", "current"));

    let peek_policy = Policy::new()
        .with_host_module(module(peek_values, calls.clone()))
        .unwrap();
    let sibling_policy = Policy::new()
        .with_host_module(module(sibling_values, calls.clone()))
        .unwrap();

    let runtime = staged.runtime();
    let window = cx.add_window(|_, _| Empty);

    let (mut sibling, mut peek) = window
        .update(cx, |_, window, cx| {
            let sibling =
                DescriptionSession::load(runtime.clone(), &sibling_dir, sibling_policy, window, cx)
                    .unwrap();
            let peek = DescriptionSession::load(
                runtime.clone(),
                &staged.0.join("mods/peek"),
                peek_policy,
                window,
                cx,
            )
            .unwrap();
            (sibling, peek)
        })
        .unwrap();
    cx.run_until_parked();

    let before = window
        .update(cx, |_, window, cx| {
            let _ = sibling.describe(window, cx).unwrap();
            peek.describe(window, cx).unwrap()
        })
        .unwrap();
    assert!(
        before.contains("Add trigonometry"),
        "initial turn 2 prompt missing: {before}"
    );
    assert!(
        before.contains("Implemented sin and cos."),
        "initial turn 2 reply missing: {before}"
    );

    // Simulate checkpoint rollback from mods/checkpoints updating shared("checkpoint.sync")
    // and refreshing both mods in the same frame (sibling renders first with empty props).
    calls
        .borrow_mut()
        .shared
        .insert("checkpoint.sync".into(), json!("a_rb:1:1700000009999"));
    window
        .update(cx, |_, window, cx| {
            let _ = sibling.describe(window, cx).unwrap();
            let _ = peek.describe(window, cx).unwrap();
        })
        .unwrap();
    cx.run_until_parked();

    let after = window
        .update(cx, |_, window, cx| peek.describe(window, cx).unwrap())
        .unwrap();
    assert!(
        after.contains("Implemented add and sub."),
        "turn 1 reply should remain after rollback: {after}"
    );
    assert!(
        after.contains("Restored to turn 1"),
        "rewind divider missing after rollback: {after}"
    );
    assert!(
        !after.contains("Add trigonometry"),
        "stale turn 2 prompt still rendered after rollback: {after}"
    );
    assert!(
        !after.contains("Implemented sin and cos."),
        "stale turn 2 reply still rendered after rollback: {after}"
    );

    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}


#[gpui::test]
fn claude_acp_peek_exposes_dangerously_skip_permissions_in_mode_and_banner(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"claude", "name":"Claude Code", "icon":null, "tint":false, "tile":"#1c1d21", "color":"#ffffff", "shell":false, "agent":true});
    let mut values = fixture(
        true,
        json!({"terminal":"a1","acp":true,"tab":true,"pane":"p2"}),
        updates("current", "current"),
    );
    let config_options = json!([
        {"id":"model","name":"Model","category":"model","kind":"select","current_value":"sonnet","options":[{"value":"sonnet","name":"Sonnet"}]},
        {"id":"mode","name":"Mode","category":"mode","kind":"select","current_value":"default","options":[
            {"value":"default","name":"Manual","description":"Always ask before making changes"},
            {"value":"acceptEdits","name":"Accept edits","description":"Automatically accept all file edits"},
            {"value":"plan","name":"Plan","description":"Create a plan before making changes"},
            {"value":"auto","name":"Auto","description":"Claude handles permission decisions"},
            {"value":"bypassPermissions","name":"Bypass permissions","description":"Accepts all permissions"}
        ]}
    ]);
    values.insert("terminals".into(), json!([
        {"address":"a1","acp":true,"agent":"claude","mode":"default","name":"Claude","title":"Claude","argv":["claude-agent-acp"],"parent":null,"labels":{},"state":"live","status":"blocked","turn":1,"transcript_seq":1,"pending_permission":{"request_id":"req-1","title":"Run bash","options":[{"option_id":"allow-once","name":"Yes"}]},"config_options":config_options,"report":{"app":"claude-code"},"program":program,"cwd":"/fixture/project"}
    ]));
    values.insert("agents".into(), json!([
        {"address":"a1","agent":"claude","acp":true,"pane":"p2","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Claude","status":"blocked","app":"claude-code","program":program,"title":"Claude","seq":1,"focused":true}
    ]));

    let tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        values.clone(),
        Some("const mode = this.configOptionsFor(this.term()).find((o) => o.id === 'mode'); this.openConfigPopover(mode, cx);"),
    ).unwrap();

    assert!(
        tree.contains("perm-skip-all"),
        "dangerously-skip-permissions quick approve button missing in permission banner: {tree}"
    );
    assert!(
        tree.contains("acp-cfg-popover-mode"),
        "mode popover missing: {tree}"
    );
    assert!(
        tree.contains("acp-cfg-choice-mode-4"),
        "5th Claude mode choice missing in mode menu: {tree}"
    );
    assert!(
        tree.contains("dangerously-skip-permissions"),
        "dangerously-skip-permissions choice missing in mode menu: {tree}"
    );
    let list_line = tree.lines().find(|l| l.contains("acp-cfg-list")).unwrap();
    assert!(
        list_line.contains(".max_h[Number(420.0)]"),
        "mode choice list max_h must expand to avoid clipping 5th choice: {list_line}"
    );

    let mut menu_values = values;
    menu_values.insert(
        "props".into(),
        json!({"tab":"agent","target":{"terminal":"a1","pane":"p2"}}),
    );
    let menu_tree =
        describe_with_values(cx, &staged, "mods/menu", menu_values.clone(), None).unwrap();
    assert!(
        menu_tree.contains("Permissions: dangerously-skip-permissions"),
        "ACP agent right-click menu missing quick bypass option: {menu_tree}"
    );

    if let Some(list) = menu_values
        .get_mut("terminals")
        .and_then(Value::as_array_mut)
    {
        list[0]["mode"] = json!("bypassPermissions");
    }
    let bypass_menu_tree =
        describe_with_values(cx, &staged, "mods/menu", menu_values, None).unwrap();
    assert!(
        bypass_menu_tree.contains("✓ dangerously-skip-permissions (Reset)"),
        "ACP agent right-click menu missing active bypass reset label: {bypass_menu_tree}"
    );
}


#[gpui::test]
fn tab_menu_structured_view_toggle_and_pty_peek_render_cleanly(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"claude", "name":"Claude Code", "icon":null, "tint":false, "tile":"#1c1d21", "color":"#ffffff", "shell":false, "agent":true});

    let mut off_values = fixture(
        true,
        json!({"tab":"tab","target":{"id":"tab1","space":"s1"}}),
        updates("current", "current"),
    );
    off_values.insert("panes".into(), json!([
        {"pane":"p1","terminal":"t1","tab":"tab1","title":"Claude Code","cwd":"/fixture/project","status":"idle","program":program,"structured":false,"focused":true,"zoomed":false,"movable":false}
    ]));
    let off_menu =
        describe_with_values(cx, &staged, "mods/menu", off_values.clone(), None).unwrap();
    assert!(
        off_menu.contains("Structured chat view") && off_menu.contains("Side by side"),
        "tab menu missing Structured chat view toggle: {off_menu}"
    );
    assert!(
        off_menu.contains("mi-sw-"),
        "tab menu missing visual toggle switch element: {off_menu}"
    );

    let mut on_values = off_values;
    on_values.insert("panes".into(), json!([
        {"pane":"p1","terminal":"t1","tab":"tab1","title":"Claude Code","cwd":"/fixture/project","status":"working","program":program,"structured":true,"focused":true,"zoomed":false,"movable":false}
    ]));
    on_values.get_mut("settings").unwrap()["language"] = json!("zh-CN");
    let on_menu = describe_with_values(cx, &staged, "mods/menu", on_values, None).unwrap();
    assert!(
        on_menu.contains("结构化对话视图") && on_menu.contains("终端与对话并排"),
        "zh-CN tab menu missing 结构化对话视图: {on_menu}"
    );
    assert!(
        on_menu.contains("mi-sw-"),
        "zh-CN tab menu missing visual toggle switch element: {on_menu}"
    );

    let mut peek_values = fixture(
        true,
        json!({"terminal":"t1","acp":true,"pty":true,"tab":true,"pane":"p1"}),
        updates("current", "current"),
    );
    peek_values.insert("terminals".into(), json!([
        {"address":"t1","name":"Claude Code","title":"Claude Code","argv":["claude"],"parent":null,"labels":{"herdr.view":"peek"},"state":"live","status":"blocked","turn":1,"program":program,"cwd":"/fixture/project"}
    ]));
    peek_values.insert("agents".into(), json!([
        {"address":"t1","pane":"p1","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Claude Code","status":"blocked","app":"claude-code","program":program,"title":"Claude Code","seq":1,"focused":true}
    ]));
    peek_values.insert("panes".into(), json!([
        {"pane":"p1","terminal":"t1","tab":"tab1","title":"Claude Code","cwd":"/fixture/project","status":"blocked","program":program,"structured":true,"focused":true,"zoomed":false,"movable":false}
    ]));
    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-pty-peek.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(peek_values, calls.clone()))
        .unwrap();
    let runtime = staged.runtime();
    let root = staged.0.join("mods/peek");
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(runtime, root, policy, window, cx).unwrap();
            let _initial = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();
    cx.run_until_parked();
    let peek_tree = window
        .update(cx, |_, window, cx| session.describe(window, cx).unwrap())
        .unwrap();
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    assert!(
        calls.borrow().unexpected.is_empty(),
        "unexpected host calls: {:?}",
        calls.borrow().unexpected
    );

    assert!(
        peek_tree.contains("acp-switch-terminal"),
        "PTY peek missing Terminal view pill: {peek_tree}"
    );
    assert!(
        peek_tree.contains("CLI Agent"),
        "PTY peek missing CLI Agent badge: {peek_tree}"
    );
    assert!(
        peek_tree.contains("pty-blocked-banner"),
        "blocked PTY peek missing interactive confirmation banner: {peek_tree}"
    );
    assert!(
        peek_tree.contains("pty-open-terminal"),
        "blocked PTY peek missing Open terminal button: {peek_tree}"
    );
    assert!(
        peek_tree.contains("Fix CLI layout"),
        "PTY peek missing parsed user entry: {peek_tree}"
    );
    assert!(
        peek_tree.contains("Updated the layout."),
        "PTY peek missing parsed assistant entry: {peek_tree}"
    );

    let mut tabs_values = fixture(true, json!({}), updates("current", "current"));
    tabs_values.insert("panes".into(), json!([
        {"pane":"p1","terminal":"t1","tab":"tab1","title":"Claude Code","cwd":"/fixture/project","status":"working","program":program,"structured":true,"focused":true,"zoomed":false,"movable":false}
    ]));
    let tabs_tree =
        describe_with_values(cx, &staged, "mods/tabs", tabs_values.clone(), None).unwrap();
    assert!(
        tabs_tree.contains("Terminal Agent (Structured View)"),
        "structured terminal tab badge tooltip missing: {tabs_tree}"
    );
    assert!(
        tabs_tree.contains("tab-time-tab1"),
        "structured terminal tab execution timer missing: {tabs_tree}"
    );

    tabs_values.insert("props".into(), json!({"pane":"p1","terminal":"t1"}));
    let pane_tree = describe_with_values(cx, &staged, "mods/pane", tabs_values, None).unwrap();
    assert!(
        pane_tree.contains("ph-type-p1"),
        "structured PTY pane header missing agent type badge: {pane_tree}"
    );
    assert!(
        pane_tree.contains("ph-time-p1"),
        "structured PTY pane header missing execution timer: {pane_tree}"
    );
    assert!(
        pane_tree.contains("ph-stop-p1"),
        "structured PTY pane header missing Stop button: {pane_tree}"
    );
    assert!(
        pane_tree.contains("ph-view-p1"),
        "structured PTY pane header missing 1-click Terminal toggle: {pane_tree}"
    );

    let mut load_and_describe = |addr: &str, turn: u64, status: &str| {
        let mut pv = fixture(
            true,
            json!({"terminal":addr,"acp":true,"pty":true,"tab":true,"pane":"p1"}),
            updates("current", "current"),
        );
        pv.insert("terminals".into(), json!([
            {"address":addr,"name":"Claude Code","title":"Claude Code","argv":["claude"],"parent":null,"labels":{"herdr.view":"peek"},"state":"live","status":status,"turn":turn,"program":program,"cwd":"/fixture/project"}
        ]));
        pv.insert("agents".into(), json!([
            {"address":addr,"pane":"p1","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Claude Code","status":status,"app":"claude-code","program":program,"title":"Claude Code","seq":1,"focused":true}
        ]));
        pv.insert("panes".into(), json!([
            {"pane":"p1","terminal":addr,"tab":"tab1","title":"Claude Code","cwd":"/fixture/project","status":status,"program":program,"structured":true,"focused":true,"zoomed":false,"movable":false}
        ]));
        let c = Rc::new(RefCell::new(Calls::default()));
        let pol = Policy::new()
            .with_storage_path(staged.0.join(format!("store-pty-{addr}.json")))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(pv, c.clone()))
            .unwrap();
        let rt = staged.runtime();
        let w = cx.add_window(|_, _| Empty);
        let mut s = w
            .update(cx, |_, window, cx| {
                let mut s =
                    DescriptionSession::load(rt, staged.0.join("mods/peek"), pol, window, cx)
                        .unwrap();
                let _ = s.describe(window, cx).unwrap();
                s
            })
            .unwrap();
        cx.run_until_parked();
        let tree = w
            .update(cx, |_, window, cx| s.describe(window, cx).unwrap())
            .unwrap();
        w.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        assert!(
            c.borrow().unexpected.is_empty(),
            "unexpected host calls for {addr}: {:?}",
            c.borrow().unexpected
        );
        tree
    };

    let idle_tree = load_and_describe("t_idle", 0, "idle");
    assert!(
        idle_tree.contains("No messages yet. Send a prompt below to begin."),
        "turn-0 idle PTY must show empty state: {idle_tree}"
    );
    assert!(
        !idle_tree.contains("▐▛███▛█"),
        "turn-0 idle PTY leaked raw welcome banner: {idle_tree}"
    );

    let snap_tree = load_and_describe("t_snap", 1, "done");
    assert!(
        snap_tree.contains("Terminal snapshot"),
        "screen fallback missing Terminal snapshot header: {snap_tree}"
    );
    assert!(
        snap_tree.contains("Copy"),
        "screen fallback missing Copy pill: {snap_tree}"
    );
    assert!(
        snap_tree.contains("pty-snap-open-terminal"),
        "screen fallback missing Open terminal pill: {snap_tree}"
    );
}

#[gpui::test]
fn escape_interrupts_working_acp_and_structured_pty_peek(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"claude", "name":"Claude Code", "icon":null, "tint":false, "tile":"#1c1d21", "color":"#ffffff", "shell":false, "agent":true});

    let mut acp_values = fixture(
        true,
        json!({"terminal":"a1","acp":true,"tab":true,"pane":"p2"}),
        updates("current", "current"),
    );
    acp_values.insert("terminals".into(), json!([
        {"address":"a1","acp":true,"agent":"claude","name":"Claude","title":"Claude","argv":["claude-agent-acp"],"parent":null,"labels":{},"state":"live","status":"working","turn":1,"transcript_seq":1,"program":program,"cwd":"/fixture/project"}
    ]));
    acp_values.insert("agents".into(), json!([
        {"address":"a1","acp":true,"pane":"p2","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Claude","status":"working","app":"claude-code","program":program,"title":"Claude","seq":1,"focused":true}
    ]));
    acp_values.insert("panes".into(), json!([
        {"pane":"p2","acp":true,"mod":"peek","terminal":"a1","tab":"tab1","title":"Claude","cwd":"/fixture/project","status":"working","program":program,"focused":true,"zoomed":false,"movable":false}
    ]));

    let tree = describe_with_values(cx, &staged, "mods/peek", acp_values.clone(), None).unwrap();
    assert!(
        tree.contains("acp-stop"),
        "working tab composer should render Stop · Esc pill: {tree}"
    );

    let calls = Rc::new(RefCell::new(Calls::default()));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-esc-acp.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(acp_values, calls.clone()))
            .unwrap(),
    );
    let runtime = staged.runtime();
    let window = cx.add_window(|window, cx| {
        RootedView(
            runtime
                .try_load(&staged.0.join("mods/peek"), window, cx)
                .unwrap(),
        )
    });
    let mut visual = VisualTestContext::from_window(*window.deref(), cx);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert_eq!(
        calls.borrow().interrupted,
        vec!["a1"],
        "unexpected: {:?}",
        calls.borrow().unexpected
    );
    visual.update(|window, _| window.remove_window());
    cx.run_until_parked();

    let mut pty_values = fixture(
        true,
        json!({"terminal":"t1","acp":true,"pty":true,"tab":true,"pane":"p1"}),
        updates("current", "current"),
    );
    pty_values.insert("terminals".into(), json!([
        {"address":"t1","name":"Claude Code","title":"Claude Code","argv":["claude"],"parent":null,"labels":{"herdr.view":"peek"},"state":"live","status":"working","turn":1,"program":program,"cwd":"/fixture/project"}
    ]));
    pty_values.insert("agents".into(), json!([
        {"address":"t1","pane":"p1","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Claude Code","status":"working","app":"claude-code","program":program,"title":"Claude Code","seq":1,"focused":true}
    ]));
    pty_values.insert("panes".into(), json!([
        {"pane":"p1","terminal":"t1","tab":"tab1","title":"Claude Code","cwd":"/fixture/project","status":"working","program":program,"structured":true,"focused":true,"zoomed":false,"movable":false}
    ]));

    let pty_tree =
        describe_with_values(cx, &staged, "mods/peek", pty_values.clone(), None).unwrap();
    assert!(
        pty_tree.contains("acp-stop"),
        "working structured PTY composer should render Stop · Esc pill: {pty_tree}"
    );

    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-esc-pty.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(pty_values, calls.clone()))
            .unwrap(),
    );
    let pty_runtime = staged.runtime();
    let pty_window = cx.add_window(|window, cx| {
        RootedView(
            pty_runtime
                .try_load(&staged.0.join("mods/peek"), window, cx)
                .unwrap(),
        )
    });
    let mut pty_visual = VisualTestContext::from_window(*pty_window.deref(), cx);
    pty_visual.update(|window, cx| window.draw(cx).clear(cx));
    pty_visual.run_until_parked();
    pty_visual.simulate_keystrokes("escape");
    pty_visual.run_until_parked();
    assert_eq!(
        calls.borrow().interrupted,
        vec!["a1", "t1"],
        "unexpected: {:?}",
        calls.borrow().unexpected
    );
    pty_visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}

