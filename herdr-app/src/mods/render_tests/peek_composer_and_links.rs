use super::*;

#[gpui::test]
fn working_cli_peek_renders_large_transcript_within_quickjs_budget(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"antigravity", "name":"Antigravity", "icon":null, "tint":false, "tile":"#1c1d21", "color":"#ffffff", "shell":false, "agent":true});
    let mut pty_values = fixture(
        true,
        json!({"terminal":"t_large_working","acp":true,"pty":true,"tab":true,"pane":"p1"}),
        updates("current", "current"),
    );
    pty_values.insert("terminals".into(), json!([
        {"address":"t_large_working","name":"Antigravity","title":"Antigravity","argv":["agy"],"parent":null,"labels":{"herdr.view":"peek"},"state":"live","status":"working","turn":26,"program":program,"cwd":"/home/zzh0838/Project/herdr2","working_since":1795267674185i64}
    ]));
    pty_values.insert("agents".into(), json!([
        {"address":"t_large_working","pane":"p1","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Antigravity","status":"working","app":"antigravity","program":program,"title":"Antigravity","seq":1,"focused":true}
    ]));
    pty_values.insert("panes".into(), json!([
        {"pane":"p1","terminal":"t_large_working","tab":"tab1","title":"Antigravity","cwd":"/home/zzh0838/Project/herdr2","status":"working","program":program,"structured":true,"focused":true,"zoomed":false,"movable":false}
    ]));

    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-large-working-cli.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(pty_values, calls.clone()))
        .unwrap();
    let runtime = staged.runtime();
    let root = staged.0.join("mods/peek");
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(runtime, root, policy, window, cx).unwrap();
            let _ = session.describe(window, cx).unwrap();
            session
        })
        .unwrap();
    cx.run_until_parked();
    let tree = window
        .update(cx, |_, window, cx| session.describe(window, cx))
        .unwrap()
        .unwrap();
    assert!(
        !tree.contains("acp-error-banner"),
        "working CLI peek should render without error banner: {tree}"
    );
    assert!(
        tree.contains("acp-load-earlier"),
        "long transcript should window earlier items: {tree}"
    );
    assert!(
        tree.contains("acp-grp-more-"),
        "expanded working activity group should cap visible steps: {tree}"
    );
    assert!(
        tree.contains("acp-working-tail"),
        "working CLI peek should show active working tail: {tree}"
    );
    assert!(
        tree.contains("acp-stop"),
        "working CLI peek should render stop button: {tree}"
    );
}


#[gpui::test]
fn peek_composer_up_down_recalls_prompt_history_in_acp_and_pty_chat(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({
        "key": "claude",
        "name": "Claude Code",
        "icon": null,
        "tint": false,
        "tile": "#1c1d21",
        "color": "#ffffff",
        "shell": false,
        "agent": true
    });

    for (label, addr, is_pty) in [("acp", "a_hist", false), ("pty_chat", "t_hist", true)] {
        let mut values = fixture(
            true,
            json!({"terminal": addr, "acp": true, "pty": is_pty, "tab": true, "pane": "p1"}),
            updates("current", "current"),
        );
        values.insert(
            "terminals".into(),
            json!([{
                "address": addr,
                "acp": !is_pty,
                "agent": "claude",
                "name": "Claude",
                "title": "Claude",
                "argv": if is_pty { json!(["claude"]) } else { json!(["claude-agent-acp"]) },
                "parent": null,
                "labels": if is_pty { json!({"herdr.view": "peek"}) } else { json!({}) },
                "state": "live",
                "status": "idle",
                "turn": 3,
                "transcript_seq": 3,
                "program": program,
                "cwd": "/fixture/project"
            }]),
        );
        values.insert(
            "agents".into(),
            json!([{
                "address": addr,
                "acp": !is_pty,
                "pane": "p1",
                "space": "s1",
                "space_name": "Local",
                "tab": "tab1",
                "tab_index": 1,
                "tab_name": "Claude",
                "status": "idle",
                "app": "claude-code",
                "program": program,
                "title": "Claude",
                "seq": 3,
                "focused": true
            }]),
        );
        values.insert(
            "panes".into(),
            json!([{
                "pane": "p1",
                "acp": !is_pty,
                "structured": is_pty,
                "mod": "peek",
                "terminal": addr,
                "tab": "tab1",
                "title": "Claude",
                "cwd": "/fixture/project",
                "status": "idle",
                "program": program,
                "focused": true,
                "zoomed": false,
                "movable": false
            }]),
        );

        let calls = Rc::new(RefCell::new(Calls::default()));
        gpui_shell::policy::set_default(
            Policy::new()
                .with_storage_path(staged.0.join(format!("store-hist-{label}.json")))
                .with_capabilities(
                    Capabilities::new()
                        .storage(true)
                        .read_roots([staged.0.clone()]),
                )
                .with_host_module(module(values, calls.clone()))
                .unwrap(),
        );
        let wrapper = staged.wrapper("mods/peek", "this.input?.focus?.();");
        let runtime = staged.runtime();
        let window =
            cx.add_window(|window, cx| RootedView(runtime.try_load(&wrapper, window, cx).unwrap()));
        let mut visual = VisualTestContext::from_window(*window.deref(), cx);
        let pump = |v: &mut VisualTestContext| {
            v.update(|window, cx| window.draw(cx).clear(cx));
            v.run_until_parked();
        };
        pump(&mut visual);
        pump(&mut visual);

        // 1) Type an unsent draft, press Up 3x across single-line & multi-line entries,
        //    then Down 3x to restore the exact draft and submit it.
        visual.simulate_input("draft msg");
        pump(&mut visual);
        visual.simulate_keystrokes("up");
        pump(&mut visual);
        visual.simulate_keystrokes("up");
        pump(&mut visual);
        visual.simulate_keystrokes("up");
        pump(&mut visual);
        visual.simulate_keystrokes("down");
        pump(&mut visual);
        visual.simulate_keystrokes("down");
        pump(&mut visual);
        visual.simulate_keystrokes("down");
        pump(&mut visual);
        visual.simulate_keystrokes("enter");
        pump(&mut visual);

        // 2) Immediately press Up to recall the just-sent prompt ("draft msg"), then Up again
        //    to recall "latest prompt", and submit it.
        visual.simulate_keystrokes("up");
        pump(&mut visual);
        visual.simulate_keystrokes("up");
        pump(&mut visual);
        visual.simulate_keystrokes("enter");
        pump(&mut visual);

        // 3) History is now ["first prompt", "multi line one\nmulti line two", "latest prompt", "draft msg", "latest prompt"].
        //    Press Up 5x from empty input to reach "first prompt" (skipping past the multi-line entry
        //    with one Up press per history item), then submit.
        for _ in 0..5 {
            visual.simulate_keystrokes("up");
            pump(&mut visual);
        }
        visual.simulate_keystrokes("enter");
        pump(&mut visual);

        // 4) Inside a multi-line draft, pressing Up from line 2 moves the caret to line 1
        //    instead of replacing the draft with history.
        visual.simulate_input("aaa");
        visual.simulate_keystrokes("shift-enter");
        visual.simulate_input("bbb");
        pump(&mut visual);
        visual.simulate_keystrokes("up");
        pump(&mut visual);
        visual.simulate_input("X");
        pump(&mut visual);
        visual.simulate_keystrokes("down");
        pump(&mut visual);
        visual.simulate_keystrokes("enter");
        pump(&mut visual);

        let sent: Vec<String> = calls
            .borrow()
            .effects
            .iter()
            .filter(|(k, _)| k == "h2.send")
            .filter_map(|(_, args)| {
                args.first()
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.last())
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(
            sent,
            vec![
                "draft msg".to_owned(),
                "latest prompt".to_owned(),
                "first prompt".to_owned(),
                "aaaX\nbbb".to_owned(),
            ],
            "[{label}] unexpected sent prompts sequence"
        );

        visual.update(|window, _| window.remove_window());
        gpui_shell::policy::set_default(Policy::new());
        cx.run_until_parked();
    }
}

#[gpui::test]
fn acp_and_pty_peek_render_slash_and_codex_at_command_completion_popups(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1. ACP Claude agent typing `/` shows live available_commands popup.
    let claude_prog = json!({"key":"claude", "name":"Claude Code", "icon":null, "tint":false, "tile":"#1c1d21", "color":"#ffffff", "shell":false, "agent":true});
    let mut claude_values = fixture(
        true,
        json!({"terminal":"a1","acp":true,"tab":true,"pane":"p2"}),
        updates("current", "current"),
    );
    claude_values.insert("terminals".into(), json!([
        {
            "address":"a1","acp":true,"agent":"claude","name":"Claude","title":"Claude",
            "argv":["claude-agent-acp"],"parent":null,"labels":{},"state":"live","status":"idle",
            "turn":1,"transcript_seq":1,"config_options":[],
            "available_commands":[
                {"name":"compact","description":"Compact conversation","input_hint":"[instructions]","source":"command"},
                {"name":"pair","description":"Paired sub-agent helper","source":"skill"},
                {"name":"drove","description":"Multi-agent DAG planning","source":"skill"}
            ],
            "report":{"app":"claude-code"},"program":claude_prog,"cwd":"/fixture/project"
        }
    ]));
    claude_values.insert("agents".into(), json!([
        {"address":"a1","agent":"claude","acp":true,"pane":"p2","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Claude","status":"idle","app":"claude-code","program":claude_prog,"title":"Claude","seq":1,"focused":true}
    ]));
    let claude_tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        claude_values,
        Some("this.inputFocused = true; this.input.set_value('/'); this.input.set_selected_range({start:1,end:1});"),
    ).unwrap();
    assert!(
        claude_tree.contains("acp-completion-popup"),
        "slash completion popup missing: {claude_tree}"
    );
    assert!(
        claude_tree.contains("/compact"),
        "slash command /compact missing: {claude_tree}"
    );
    assert!(
        claude_tree.contains("/pair"),
        "skill /pair missing: {claude_tree}"
    );
    assert!(
        !claude_tree.contains("/drove"),
        "built-in /drove skill should be hidden in composer suggestions: {claude_tree}"
    );

    // 2. ACP Codex agent typing `@` surfaces Codex commands, $skills, and workspace files.
    let codex_prog = json!({"key":"codex", "name":"Codex", "icon":null, "tint":false, "tile":"#1c1d21", "color":"#ffffff", "shell":false, "agent":true});
    let mut codex_values = fixture(
        true,
        json!({"terminal":"a1","acp":true,"tab":true,"pane":"p2"}),
        updates("current", "current"),
    );
    codex_values.insert(
        "terminals".into(),
        json!([
            {
                "address":"a1","acp":true,"agent":"codex","name":"Codex","title":"Codex",
                "argv":["codex-acp"],"parent":null,"labels":{},"state":"live","status":"idle",
                "turn":1,"transcript_seq":1,"config_options":[],
                "available_commands":[
                    {"name":"plan","description":"Turn plan mode on.","source":"command"},
                    {"name":"$pair","description":"Paired sub-agent helper","source":"skill"},
                    {"name":"$drove","description":"Multi-agent DAG planning","source":"skill"}
                ],
                "report":{"app":"codex"},"program":codex_prog,"cwd":"/fixture/project"
            }
        ]),
    );
    codex_values.insert("agents".into(), json!([
        {"address":"a1","agent":"codex","acp":true,"pane":"p2","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Codex","status":"idle","app":"codex","program":codex_prog,"title":"Codex","seq":1,"focused":true}
    ]));
    let codex_tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        codex_values,
        Some("this.workspaceFilesCache.set('local:/fixture/project', {files:['README.md','src/main.rs'], fetchedAt: Date.now(), loading: false}); this.inputFocused = true; this.input.set_value('@'); this.input.set_selected_range({start:1,end:1});"),
    ).unwrap();
    assert!(
        codex_tree.contains("acp-completion-popup"),
        "codex @ completion popup missing: {codex_tree}"
    );
    assert!(
        codex_tree.contains("/plan"),
        "codex /plan missing on @ trigger: {codex_tree}"
    );
    assert!(
        codex_tree.contains("$pair"),
        "codex $pair skill missing on @ trigger: {codex_tree}"
    );
    assert!(
        !codex_tree.contains("$drove"),
        "codex $drove skill should be hidden on @ trigger: {codex_tree}"
    );
    assert!(
        codex_tree.contains("@README.md"),
        "codex @README.md file missing on @ trigger: {codex_tree}"
    );

    // 3. PTY CLI agent in structured chat view (`pty: true`) typing `/co` renders discovered commands and accepts cleanly.
    let mut pty_values = fixture(
        true,
        json!({"terminal":"t1","acp":true,"pty":true,"tab":true,"pane":"p2"}),
        updates("current", "current"),
    );
    pty_values.insert("terminals".into(), json!([
        {
            "address":"t1","acp":false,"name":"Claude CLI","title":"Claude CLI",
            "argv":["claude"],"parent":null,"labels":{},"state":"live","status":"idle",
            "turn":1,"report":{"app":"claude-code"},"program":claude_prog,"cwd":"/fixture/project"
        }
    ]));
    pty_values.insert("agents".into(), json!([
        {"address":"t1","acp":false,"pane":"p2","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Claude CLI","status":"idle","app":"claude-code","program":claude_prog,"title":"Claude CLI","seq":1,"focused":true}
    ]));
    let pty_tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        pty_values.clone(),
        Some("this.readAvailableCommands = [{name:'compact',description:'Compact context',source:'command'},{name:'review',description:'Review diff',source:'command'}]; this.inputFocused = true; this.input.set_value('/co'); this.input.set_selected_range({start:3,end:3});"),
    ).unwrap();
    assert!(
        pty_tree.contains("acp-completion-popup"),
        "PTY chat view slash popup missing: {pty_tree}"
    );
    assert!(
        pty_tree.contains("/compact"),
        "PTY chat view /compact missing: {pty_tree}"
    );
    assert!(
        !pty_tree.contains("/review"),
        "non-matching /review should be filtered out: {pty_tree}"
    );

    // Accepting the completion replaces `/co` with `/compact ` and closes the popup.
    let accepted_tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        pty_values,
        Some("this.readAvailableCommands = [{name:'compact',description:'Compact context',source:'command'}]; this.inputFocused = true; this.input.set_value('/co'); this.input.set_selected_range({start:3,end:3}); this.handleComposerKeyDown({key:'tab',modifiers:{}}, cx);"),
    ).unwrap();
    assert!(
        !accepted_tree.contains("acp-completion-popup"),
        "popup should close after accepting completion: {accepted_tree}"
    );
}


#[gpui::test]
fn acp_completion_tab_and_enter_complete_without_sending(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref as _;
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let codex_prog = json!({
        "key":"codex","name":"Codex","icon":null,"tint":true,"tile":"#112233",
        "color":"#10a37f","shell":false,"agent":true
    });

    let make_values = || {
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
                    { "name": "compact", "description": "Compact context", "source": "command" },
                    { "name": "plan", "description": "Plan mode", "source": "command" },
                    { "name": "$helper", "description": "Custom skill helper", "source": "skill" },
                    { "name": "$drove", "description": "Multi-agent orchestration", "source": "skill" }
                ],
                "report": { "app": "codex" }, "program": codex_prog, "cwd": "/fixture/project"
            }
        ]));
        values.insert(
            "agents".into(),
            json!([
                {
                    "address": "a1", "agent": "codex", "acp": true, "pane": "p2", "space": "s1",
                    "space_name": "Local", "tab": "tab1", "tab_index": 1, "tab_name": "Codex",
                    "status": "idle", "app": "codex", "program": codex_prog, "title": "Codex",
                    "seq": 1, "focused": true
                }
            ]),
        );
        values
    };

    let run_scenario = |cx: &mut TestAppContext, setup: &str, keystrokes: &str| {
        static NEXT_STORE: AtomicU64 = AtomicU64::new(0);
        let calls = Rc::new(RefCell::new(Calls::default()));
        gpui_shell::policy::set_default(
            Policy::new()
                .with_storage_path(staged.0.join(format!(
                    "store-acp-comp-{}.json",
                    NEXT_STORE.fetch_add(1, Ordering::Relaxed)
                )))
                .with_capabilities(
                    Capabilities::new()
                        .storage(true)
                        .read_roots([staged.0.clone()]),
                )
                .with_host_module(module(make_values(), calls.clone()))
                .unwrap(),
        );
        let runtime = staged.runtime();
        let dir = staged.0.clone();
        // Wrap Peek so we also render the exact live textarea value and focus flag
        // into a probe node for assertions without bypassing real GPUI keystroke dispatch.
        std::fs::write(
            dir.join("main.js"),
            format!(
                "import {{ div }} from 'gpui-kit'; \
                 import {{ v_flex }} from 'gpui-base'; \
                 import Real from './mods/peek/main.js'; \
                 export default class Scenario extends Real {{ \
                   init(props, cx) {{ super.init(props, cx); {setup} cx.spawn(async () => {{ this.input?.focus?.(); }}); }} \
                   render(cx) {{ \
                     const el = super.render(cx); \
                     return v_flex().size_full().child(el).child(div().id('probe').child(`VALUE=[[${{this.input?.value?.() ?? ''}}]] FOCUSED=${{this.inputFocused}}`)); \
                   }} \
                 }}"
            ),
        )
        .unwrap();
        let win =
            cx.add_window(|window, cx| RootedView(runtime.try_load(&dir, window, cx).unwrap()));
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

        let before_tree = visual.update(|_, cx| {
            view.read(cx)
                .snapshot()
                .map(gpui_shell::RenderSnapshot::debug_tree)
                .unwrap_or_default()
        });
        assert!(
            before_tree.contains("acp-completion-popup"),
            "expected completion popup before keystrokes `{keystrokes}`: {before_tree}"
        );

        visual.simulate_keystrokes(keystrokes);
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));

        let after_tree = visual.update(|_, cx| {
            view.read(cx)
                .snapshot()
                .map(gpui_shell::RenderSnapshot::debug_tree)
                .unwrap_or_default()
        });
        let sends: Vec<Value> = calls
            .borrow()
            .effects
            .iter()
            .filter(|(k, _)| k == "h2.send")
            .flat_map(|(_, args)| args.clone())
            .collect();
        visual.update(|window, _| window.remove_window());
        cx.run_until_parked();
        (after_tree, sends)
    };

    // 1) Slash trigger + real Tab keystroke: completes `/compact `, keeps focus, does NOT indent or send.
    let (tree, sends) = run_scenario(
        cx,
        "this.input.set_value('/co'); this.input.set_selected_range({start:3,end:3}); this.input.focus();",
        "tab",
    );
    assert!(
        tree.contains("VALUE=[[/compact ]]"),
        "Tab should complete `/co` to `/compact `: {tree}"
    );
    assert!(
        tree.contains("FOCUSED=true"),
        "Tab completion must keep focus in textarea: {tree}"
    );
    assert!(
        !tree.contains("acp-completion-popup"),
        "popup should close after Tab completion: {tree}"
    );
    assert!(
        sends.is_empty(),
        "Tab completion must not send prompt: {sends:?}"
    );

    // 2) Slash trigger + real Enter keystroke: completes `/compact ` without inserting newline or sending.
    let (tree, sends) = run_scenario(
        cx,
        "this.input.set_value('/co'); this.input.set_selected_range({start:3,end:3}); this.input.focus();",
        "enter",
    );
    assert!(
        tree.contains("VALUE=[[/compact ]]"),
        "Enter should complete `/co` to `/compact ` without newline: {tree}"
    );
    assert!(
        !tree.contains("acp-completion-popup"),
        "popup should close after Enter completion: {tree}"
    );
    assert!(
        sends.is_empty(),
        "Enter while completion popup is open must NOT send prompt: {sends:?}"
    );

    // 3) Slash trigger + Enter (completes) + second Enter (sends completed command cleanly).
    let (_tree, sends) = run_scenario(
        cx,
        "this.input.set_value('/co'); this.input.set_selected_range({start:3,end:3}); this.input.focus();",
        "enter enter",
    );
    assert_eq!(
        sends.len(),
        1,
        "second Enter after completion closes should send once: {sends:?}"
    );
    assert!(
        sends[0].to_string().contains("/compact"),
        "second Enter should send completed `/compact`: {sends:?}"
    );

    // 4) Dollar skill trigger + real Tab keystroke (built-in $drove stays hidden while $helper completes).
    let (tree, sends) = run_scenario(
        cx,
        "this.input.set_value('use $he'); this.input.set_selected_range({start:7,end:7}); this.input.focus();",
        "tab",
    );
    assert!(
        tree.contains("VALUE=[[use $helper ]]"),
        "Tab should complete `$he` to `$helper `: {tree}"
    );
    assert!(
        sends.is_empty(),
        "Tab on $ trigger must not send: {sends:?}"
    );

    // 5) Multiline @ trigger + real Down + Enter: Down navigates popup (not cursor line) and Enter accepts 2nd item.
    let (tree, sends) = run_scenario(
        cx,
        "this.workspaceFilesCache.set('local:/fixture/project', {files:['README.md','src/main.rs'], fetchedAt: Date.now(), loading: false}); \
         this.input.set_value('check\\n@\\nplease'); \
         this.input.set_selected_range({start:7,end:7}); \
         this.input.focus();",
        "down enter",
    );
    // With Codex @ not at prompt start, skills ($drove) come first, then files (README.md is index 1!).
    // Suffix starts with `\n`, so `applyComposerCompletion` cleanly avoids adding a trailing space before `\n`.
    assert!(
        tree.contains(r"VALUE=[[check\n@README.md\nplease]]"),
        "Down should select 2nd item (@README.md after $drove) and Enter should insert it without moving cursor off line: {tree}"
    );
    assert!(
        sends.is_empty(),
        "Down + Enter on @ trigger must not send: {sends:?}"
    );

    // 6) Escape dismisses completion popup without altering text or sending.
    let (tree, sends) = run_scenario(
        cx,
        "this.input.set_value('/co'); this.input.set_selected_range({start:3,end:3}); this.input.focus();",
        "escape",
    );
    assert!(
        tree.contains("VALUE=[[/co]]"),
        "Escape should keep text unchanged: {tree}"
    );
    assert!(
        !tree.contains("acp-completion-popup"),
        "Escape should dismiss popup: {tree}"
    );
    assert!(sends.is_empty(), "Escape must not send: {sends:?}");

    // 7) Shift+Enter still inserts a newline without accepting completion or sending.
    let (tree, sends) = run_scenario(
        cx,
        "this.input.set_value('/co'); this.input.set_selected_range({start:3,end:3}); this.input.focus();",
        "shift-enter",
    );
    assert!(
        tree.contains(r"VALUE=[[/co\n]]"),
        "Shift+Enter should insert a newline: {tree}"
    );
    assert!(sends.is_empty(), "Shift+Enter must not send: {sends:?}");
}


#[gpui::test]
fn peek_renders_mermaid_diagrams_in_acp_and_cli_chat_view(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let claude = json!({"key":"claude", "name":"Claude Code", "icon":null, "tint":false, "tile":"#1c1d21", "color":"#ffffff", "shell":false, "agent":true});

    let assistant_md = [
        "Architecture overview:",
        "",
        "```mermaid",
        "flowchart LR",
        "  User[User] --> Peek[Peek Mod]",
        "  Peek --> SVG[Mermaid SVG]",
        "```",
        "",
        "```mermaid",
        "sequenceDiagram",
        "  participant A as ACP",
        "  participant U as UI",
        "  A->>U: markdown",
        "```",
        "",
        "```mermaid",
        "unsupportedDiagramType",
        "  X --> Y",
        "```",
    ]
    .join("\n");

    let streaming_md = "Generating:\n\n```mermaid\nflowchart TD\n  A --> B";

    for (mode_label, props_val, term_val) in [
        (
            "acp",
            json!({"terminal": "local/a1", "acp": true}),
            json!({"address":"local/a1","acp":true,"agent":"claude","parent":null,"state":"live","status":"idle","turn":2,"program":claude,"cwd":"/tmp/test","labels":{}}),
        ),
        (
            "cli-chat",
            json!({"terminal": "local/t1", "acp": true, "pty": true, "tab": true, "pane": "p1"}),
            json!({"address":"local/t1","acp":false,"parent":null,"state":"live","status":"idle","turn":2,"program":claude,"cwd":"/tmp/test","labels":{}}),
        ),
    ] {
        let addr = term_val["address"].as_str().unwrap();
        let mut values = fixture(true, props_val, updates("current", "current"));
        values.insert("checking".into(), json!(true));
        values.insert("terminals".into(), json!([term_val]));
        values.insert("panes".into(), json!([
            {"pane":"p1","tab":"tab1","terminal":addr,"title":"Claude","status":"idle","program":claude,"focused":true}
        ]));
        values.insert("agents".into(), json!([
            {"address":addr,"pane":"p1","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Claude","status":"idle","program":claude,"title":"Claude","seq":1,"focused":true}
        ]));

        let setup_js = format!(
            "this.loadedTerminal = {addr_json}; this.entries = [{{kind:'user',turn:1,text:'draw diagram'}},{{kind:'assistant',turn:1,text:{md_json}}},{{kind:'assistant',turn:2,text:{stream_json}}}]; this.loadedOnce = true;",
            addr_json = serde_json::to_string(addr).unwrap(),
            md_json = serde_json::to_string(&assistant_md).unwrap(),
            stream_json = serde_json::to_string(streaming_md).unwrap(),
        );

        let tree = describe_with_values(cx, &staged, "mods/peek", values.clone(), Some(&setup_js))
            .unwrap_or_else(|e| panic!("{mode_label} render failed: {e}"));

        for expected in [
            "acp-mermaid-block-as-1-code-1",
            "acp-mermaid-body-as-1-code-1",
            "Flowchart",
            "acp-mermaid-block-as-1-code-2",
            "acp-mermaid-body-as-1-code-2",
            "Sequence",
            "acp-mermaid-fallback-as-1-code-3",
            "acp-mermaid-source-as-2-code-1",
            "data:image/svg+xml,",
        ] {
            assert!(
                tree.contains(expected),
                "{mode_label} missing expected Mermaid element {expected}: {tree}"
            );
        }
        assert!(
            !tree.contains("acp-mermaid-fallback-as-2-code-1"),
            "{mode_label} streaming unclosed mermaid fence must not show fallback error: {tree}"
        );

        // Verify every generated SVG data URL rasterizes cleanly via GPUI's usvg/resvg SvgRenderer.
        let mut svg_count = 0usize;
        let mut rest = tree.as_str();
        while let Some(pos) = rest.find("data:image/svg+xml,") {
            let after = &rest[pos + "data:image/svg+xml,".len()..];
            let end = after
                .find(|c: char| matches!(c, '"' | '\'' | '\\' | ' ' | ')' | '>'))
                .unwrap_or(after.len());
            let decoded = percent_decode_test(&after[..end]);
            assert!(
                decoded.starts_with("<svg "),
                "{mode_label} expected decoded SVG payload, got: {}",
                &decoded[..decoded.len().min(80)]
            );
            let rendered = cx.update(|cx| {
                cx.svg_renderer()
                    .render_single_frame(decoded.as_bytes(), 1.0)
            });
            let image = rendered.unwrap_or_else(|e| {
                panic!("{mode_label} SvgRenderer failed on SVG #{svg_count}: {e}\n{decoded}")
            });
            let size = image.size(0);
            assert!(
                i32::from(size.width) > 0 && i32::from(size.height) > 0,
                "{mode_label} rendered SVG #{svg_count} has zero size: {size:?}"
            );
            svg_count += 1;
            rest = &after[end..];
        }
        assert!(
            svg_count >= 2,
            "{mode_label} expected at least 2 rendered Mermaid SVGs, got {svg_count}"
        );

        // Verify toggling source view switches block 1 from diagram body to source code.
        let toggle_js = format!("{setup_js} this.mermaidSourceBlocks['as-1-code-1'] = true;");
        let src_tree = describe_with_values(cx, &staged, "mods/peek", values, Some(&toggle_js))
            .unwrap_or_else(|e| panic!("{mode_label} source-toggle render failed: {e}"));
        assert!(
            src_tree.contains("acp-mermaid-source-as-1-code-1"),
            "{mode_label} toggled mermaid block must show source view: {src_tree}"
        );
        assert!(
            !src_tree.contains("acp-mermaid-body-as-1-code-1"),
            "{mode_label} toggled mermaid block must hide diagram body: {src_tree}"
        );
    }
}


#[gpui::test]
fn cli_agent_peek_renders_chinese_paths_and_latex_math_formulas(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"agy", "name":"Antigravity", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    let mut values = fixture(
        true,
        json!({"terminal":"t94","acp":true}),
        updates("current", "current"),
    );
    values.insert(
        "terminals".into(),
        json!([{
            "address":"t94",
            "name":"GameAntimotionSickness",
            "title":"agy",
            "argv":["/usr/bin/zsh"],
            "parent":null,
            "labels":{},
            "state":"live",
            "status":"done",
            "turn":1,
            "report":{"app":"antigravity"},
            "program":program,
            "cwd":"/home/zzh0838/Work/KnowBase/Project/GameAntimotionSickness"
        }]),
    );
    values.insert(
        "agents".into(),
        json!([{
            "address":"t94",
            "pane":"p1",
            "space":"s1",
            "space_name":"Local",
            "tab":"tab1",
            "tab_index":1,
            "tab_name":"t94",
            "status":"done",
            "app":"antigravity",
            "program":program,
            "title":"t94",
            "seq":1,
            "focused":true
        }]),
    );

    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-peek-zh-math.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let rt = staged.runtime();
    let root = staged.wrapper(
        "mods/peek",
        r#"
            this.loadedOnce = true;
            this.readHow = "transcript";
            this.entries = [
                {
                    kind: "user",
                    turn: 1,
                    ts_ms: 1700000001000,
                    text: "/home/zzh0838/Work/KnowBase/Project/GameAntimotionSickness/docs/荣耀 3D 游戏晕动舒缓功能初探：输入 → 圆点显示的数学模型与实现参考（易懂版）.md 解释下公式",
                },
                {
                    kind: "assistant",
                    turn: 1,
                    ts_ms: 1700000002000,
                    text: [
                        "结合项目文档（[02-核心机制.md](file:///home/zzh0838/Work/KnowBase/Project/GameAntimotionSickness/docs/final/理论/02-核心机制.md) 与 [07-生命周期·形态模型.md](file:///home/zzh0838/Work/KnowBase/Project/GameAntimotionSickness/docs/final/理论/07-生命周期·形态模型.md#L75-L137)）：",
                        "",
                        "1. 半透明上限 $\\alpha_{\\max} = 0.80$，覆盖率约束：",
                        "   $$f = \\frac{N^* \\cdot \\pi \\bar{r}^2}{W \\cdot H} < 1\\%$$",
                        "",
                        "$$s(\\tau) = \\begin{cases}",
                        "s^{\\text{in}} + (1 - s^{\\text{in}})\\,\\dfrac{\\tau}{\\tau_{\\text{in}}} & \\tau \\in [0, \\tau_{\\text{in}}] \\quad\\text{（渐入段）} \\\\[0.8em]",
                        "1 & \\tau \\in [\\tau_{\\text{in}}, \\tau_{\\text{out}}] \\quad\\text{（稳定段）}",
                        "\\end{cases}$$",
                    ].join("\n"),
                },
            ];
            this.handleMarkdownLinkClick(
                "file:///home/zzh0838/Work/KnowBase/Project/GameAntimotionSickness/docs/final/%E7%90%86%E8%AE%BA/07-%E7%94%9F%E5%91%BD%E5%91%A8%E6%9C%9F%C2%B7%E5%BD%A2%E6%80%81%E6%A8%A1%E5%9E%8B.md#L75-L137",
                { button: "left", ctrl: true, meta: false, shift: false, alt: false },
                cx,
            );
        "#,
    );
    let win = cx.add_window(|_, _| Empty);
    let tree = win
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(rt, root, policy, window, cx).unwrap();
            let tree = session.describe(window, cx).unwrap();
            window.remove_window();
            tree
        })
        .unwrap();
    cx.run_until_parked();

    assert!(
        tree.contains("acp-math-as-1-math-1"),
        "top-level display math block card missing: {tree}"
    );
    assert!(
        tree.contains("data:image/svg+xml,"),
        "rendered math SVG data URL missing: {tree}"
    );
    assert!(
        !tree.contains("$\\alpha_{\\max}"),
        "raw inline LaTeX leaked into rendered tree: {tree}"
    );
    assert!(
        !tree.contains("$$f ="),
        "raw indented display LaTeX leaked into rendered tree: {tree}"
    );
    assert!(
        tree.contains("[02-核心机制.md](file:///home/zzh0838/Work/KnowBase/Project/GameAntimotionSickness/docs/final/%E7%90%86%E8%AE%BA/02-%E6%A0%B8%E5%BF%83%E6%9C%BA%E5%88%B6.md)"),
        "normalized Chinese file:// link missing: {tree}"
    );
    assert!(
        tree.contains("[/home/zzh0838/Work/KnowBase/Project/GameAntimotionSickness/docs/荣耀 3D 游戏晕动舒缓功能初探：输入 → 圆点显示的数学模型与实现参考（易懂版）.md](herdr-file://"),
        "bare spaced Chinese path in user message was split or unlinked: {tree}"
    );

    let open_calls: Vec<_> = calls
        .borrow()
        .effects
        .iter()
        .filter(|(name, args)| {
            name == "run" && args.first().and_then(Value::as_str) == Some("files.open")
        })
        .cloned()
        .collect();
    assert_eq!(open_calls.len(), 1, "Ctrl+click on Chinese file link must dispatch files.open: {open_calls:?}");
    let args = &open_calls[0].1[1];
    assert_eq!(
        args["path"],
        json!("/home/zzh0838/Work/KnowBase/Project/GameAntimotionSickness/docs/final/理论/07-生命周期·形态模型.md")
    );
    assert_eq!(args["line"], json!(75));
    assert_eq!(args["end_line"], json!(137));
}

#[gpui::test]
fn acp_peek_windows_table_links_open_on_direct_and_ctrl_click_and_copy_original_path_on_right_click(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));
    let mut values = fixture(
        true,
        json!({ "terminal": "a1h", "acp": true }),
        updates("current", "current"),
    );
    values.insert(
        "terminals".into(),
        json!([{ "address": "a1h", "acp": true, "state": "live", "cwd": "C:\\Users\\demo", "status": "idle" }]),
    );
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-peek-win-table-links.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let rt = staged.runtime();
    let root = staged.wrapper(
        "mods/peek",
        r#"
            const winUrl = "D:\\android\\Documents\\Doc\\工作总结\\anjiemo-20261130-20261130\\工作内容总结.md";
            this.handleMarkdownLinkClick(winUrl, { button: "left", ctrl: false, meta: false, shift: false, alt: false }, cx);
            this.handleMarkdownLinkClick(winUrl, { button: "left", ctrl: true, meta: false, shift: false, alt: false }, cx);
            this.handleMarkdownLinkClick(winUrl, { button: "right", ctrl: false, meta: false, shift: false, alt: false }, cx);
        "#,
    );
    let win = cx.add_window(|_, _| Empty);
    win.update(cx, |_, window, cx| {
        let mut session = DescriptionSession::load(rt, root, policy, window, cx).unwrap();
        let _ = session.describe(window, cx).unwrap();
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    let effects = calls.borrow().effects.clone();
    let open_calls: Vec<_> = effects
        .iter()
        .filter(|(name, args)| {
            name == "run" && args.first().and_then(Value::as_str) == Some("files.open")
        })
        .collect();
    assert_eq!(
        open_calls.len(),
        2,
        "direct click and Ctrl+click on Windows drive link must both dispatch files.open: {open_calls:?}"
    );
    assert_eq!(
        open_calls[0].1[1]["path"],
        json!("D:\\android\\Documents\\Doc\\工作总结\\anjiemo-20261130-20261130\\工作内容总结.md")
    );

    let overlay_call = effects
        .iter()
        .find(|(name, _)| name == "openOverlay")
        .expect("right-clicking Windows file link must open file context menu");
    let target = &overlay_call.1[0]["props"]["target"];
    assert_eq!(
        target["absolutePath"],
        json!("D:\\android\\Documents\\Doc\\工作总结\\anjiemo-20261130-20261130\\工作内容总结.md")
    );

    // Also verify the native hover tooltip formatter decodes herdr-file:// and file:///
    // Windows Chinese paths cleanly and applies the localized hint.
    let (primary, hint) = gpui_base::text::format_link_tooltip_text(
        "herdr-file://D:%5Candroid%5CDocuments%5CDoc%5C%E5%B7%A5%E4%BD%9C%E6%80%BB%E7%BB%93%5Canjiemo-20261130-20261130%5C%E5%B7%A5%E4%BD%9C%E5%86%85%E5%AE%B9%E6%80%BB%E7%BB%93.md",
        None,
        Some("点击打开 · 右键复制路径"),
    )
    .expect("herdr-file Windows link produces tooltip");
    assert_eq!(
        primary.as_ref(),
        "D:\\android\\Documents\\Doc\\工作总结\\anjiemo-20261130-20261130\\工作内容总结.md"
    );
    assert_eq!(hint.as_deref(), Some("点击打开 · 右键复制路径"));

    let (file_primary, file_hint) = gpui_base::text::format_link_tooltip_text(
        "file:///D:/android/Doc/%E5%B7%A5%E4%BD%9C%E6%80%BB%E7%BB%93/%E5%8E%9F%E5%A7%8B%E5%B7%A5%E4%BD%9C%E8%AE%B0%E5%BD%95.txt",
        None,
        None,
    )
    .expect("file:/// Windows link produces tooltip");
    assert_eq!(file_primary.as_ref(), "D:/android/Doc/工作总结/原始工作记录.txt");
    assert_eq!(
        file_hint.as_deref(),
        Some("Click to open · Right-click to copy path")
    );

    let (web_primary, web_hint) = gpui_base::text::format_link_tooltip_text(
        "https://example.com/docs",
        Some("Docs"),
        Some("点击打开 · 右键复制路径"),
    )
    .expect("web link produces tooltip");
    assert_eq!(web_primary.as_ref(), "Docs\nhttps://example.com/docs");
    assert!(web_hint.is_none());

    // Verify the file context menu renders Copy absolute path and Open in Files panel
    // using the exact props emitted by peek's right-click handler.
    let menu_calls = Rc::new(RefCell::new(Calls::default()));
    let menu_values = fixture(
        true,
        overlay_call.1[0]["props"].clone(),
        updates("current", "current"),
    );
    let menu_policy = Policy::new()
        .with_storage_path(staged.0.join("store-menu-win-file-link.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(menu_values, menu_calls.clone()))
        .unwrap();
    let menu_rt = staged.runtime();
    let menu_root = staged.wrapper("mods/menu", "");
    let mut menu_tree = String::new();
    let menu_win = cx.add_window(|_, _| Empty);
    menu_win
        .update(cx, |_, window, cx| {
            let mut session =
                DescriptionSession::load(menu_rt, menu_root, menu_policy, window, cx).unwrap();
            menu_tree = session.describe(window, cx).unwrap();
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        menu_tree.contains("Copy absolute path"),
        "file link context menu must include Copy absolute path: {menu_tree}"
    );
    assert!(
        menu_tree.contains("Open in Files panel"),
        "file link context menu must include Open in Files panel: {menu_tree}"
    );
}

