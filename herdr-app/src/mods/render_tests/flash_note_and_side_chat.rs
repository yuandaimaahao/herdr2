use super::*;

#[gpui::test]
fn side_panel_multiple_side_chats_and_handoff_dialog_render_cleanly(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let claude = json!({"key":"claude", "name":"Claude Code", "icon":null, "tint":false, "tile":"#1c1d21", "color":"#ffffff", "shell":false, "agent":true});
    let codex = json!({"key":"codex", "name":"Codex", "icon":null, "tint":false, "tile":"#1c1d21", "color":"#ffffff", "shell":false, "agent":true});
    let mut values = fixture(
        true,
        json!({"sidePanel": true}),
        updates("current", "current"),
    );
    values.insert("checking".into(), json!(true));
    values.insert("shared".into(), json!({"side-chat.active": "wsl/a4j"}));
    values.insert("terminals".into(), json!([
        {"address":"wsl/t2t","parent":null,"state":"live","status":"idle","program":claude,"cwd":"/tmp/test","labels":{}},
        {"address":"wsl/a4h","acp":true,"agent":"claude","parent":"wsl/t2t","lineage":{"kind":"side-chat","parent":"wsl/t2t"},"state":"live","status":"idle","turn":1,"program":claude,"cwd":"/tmp/test","labels":{}},
        {"address":"wsl/a4j","acp":true,"agent":"codex","parent":"wsl/t2t","lineage":{"kind":"side-chat","parent":"wsl/t2t"},"state":"live","status":"idle","turn":1,"program":codex,"cwd":"/tmp/test","labels":{}}
    ]));
    values.insert("panes".into(), json!([
        {"pane":"p1","tab":"tab1","terminal":"wsl/t2t","title":"Claude","status":"idle","program":claude,"focused":true}
    ]));
    values.insert("agents".into(), json!([
        {"address":"wsl/t2t","pane":"p1","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Claude","status":"idle","program":claude,"title":"Claude","seq":1,"focused":true}
    ]));

    // Render side-chat panel with 2 live side-chats, expanded handoff context card, AND a completed user+assistant turn.
    let tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        values.clone(),
        Some("this.loadedTerminal = 'wsl/a4j'; this.expandedGroups['ho-exp-ho-0'] = true; this.entries = [{kind:'handoff',turn:0,handoff_kind:'side-chat',from_address:'wsl/t2t',from_provider:'claude',from_turns:'1-3',context_markdown:'# Context\\nTurn 1'},{kind:'user',turn:1,text:'check?'},{kind:'assistant',turn:1,text:'all good'}]; this.loadedOnce = true;"),
    ).unwrap();
    assert!(
        tree.contains("side-chat-switcher"),
        "expected side-chat switcher with 2 side-chats: {tree}"
    );
    assert!(
        tree.contains("side-sw-wsl/a4h"),
        "expected first side-chat pill: {tree}"
    );
    assert!(
        tree.contains("side-sw-wsl/a4j"),
        "expected second side-chat pill: {tree}"
    );
    assert!(
        tree.contains("acp-ho-toggle-ho-0"),
        "expected expandable handoff context card: {tree}"
    );
    assert!(
        tree.contains("acp-ho-md-ho-0"),
        "expected expanded handoff markdown view: {tree}"
    );
    assert!(
        !tree.contains("acp-side-new"),
        "top + New button must be removed from side-chat header: {tree}"
    );
    assert!(
        !tree.contains("acp-mount-tab"),
        "side-chat must not expose Open as Tab button: {tree}"
    );
    assert!(
        !tree.contains("acp-split-right"),
        "side-chat must not expose Split right/Dock button: {tree}"
    );
    assert!(
        !tree.contains("acp-fork-turn-"),
        "side-chat must not expose assistant fork button: {tree}"
    );
    assert!(
        !tree.contains("acp-fork-from-"),
        "side-chat must not expose user fork button: {tree}"
    );

    // Side-chat agent context menu must never offer mounting into tabs or splits.
    let mut sc_menu_values = values.clone();
    sc_menu_values.insert(
        "props".into(),
        json!({"overlay":"menu","tab":"agent","target":{"terminal":"wsl/a4h","pane":null}}),
    );
    let sc_menu_tree =
        describe_with_values(cx, &staged, "mods/menu", sc_menu_values, None).unwrap();
    assert!(
        sc_menu_tree.contains("Open in side panel"),
        "side-chat menu should offer Open in side panel: {sc_menu_tree}"
    );
    assert!(
        !sc_menu_tree.contains("Open as Tab"),
        "side-chat menu must not offer Open as Tab: {sc_menu_tree}"
    );
    assert!(
        !sc_menu_tree.contains("Split right"),
        "side-chat menu must not offer Split right: {sc_menu_tree}"
    );
    assert!(
        !sc_menu_tree.contains("Split down"),
        "side-chat menu must not offer Split down: {sc_menu_tree}"
    );

    // Render CLI side-chat terminal header AND CLI side-chat structured chat view toggle buttons.
    let mut cli_values = values.clone();
    cli_values.insert("shared".into(), json!({"side-chat.active": "wsl/t30"}));
    cli_values.insert("terminals".into(), json!([
        {"address":"wsl/t2t","parent":null,"state":"live","status":"idle","program":claude,"cwd":"/tmp/test","labels":{}},
        {"address":"wsl/a4h","acp":true,"agent":"claude","parent":"wsl/t2t","lineage":{"kind":"side-chat","parent":"wsl/t2t"},"state":"live","status":"idle","turn":1,"program":claude,"cwd":"/tmp/test","labels":{}},
        {"address":"wsl/t30","acp":false,"parent":"wsl/t2t","lineage":{"kind":"side-chat","parent":"wsl/t2t"},"state":"live","status":"idle","program":codex,"cwd":"/tmp/test","labels":{}}
    ]));
    let mut cli_hdr_values = cli_values.clone();
    cli_hdr_values.insert(
        "props".into(),
        json!({"sidePanel": true, "sideTermHeader": true}),
    );
    let cli_hdr_tree =
        describe_with_values(cx, &staged, "mods/peek", cli_hdr_values, None).unwrap();
    assert!(
        cli_hdr_tree.contains("side-term-header"),
        "CLI side-chat terminal mode should render compact header: {cli_hdr_tree}"
    );
    assert!(
        cli_hdr_tree.contains("side-to-chat"),
        "CLI side-chat terminal mode should expose switch-to-chat button: {cli_hdr_tree}"
    );
    assert!(
        cli_hdr_tree.contains("side-chat-switcher"),
        "CLI side-chat terminal header should include multi-side switcher: {cli_hdr_tree}"
    );
    assert!(
        !cli_hdr_tree.contains("acp-side-new"),
        "CLI side-chat terminal header must not have + New button: {cli_hdr_tree}"
    );

    let cli_chat_tree = describe_with_values(
        cx,
        &staged,
        "mods/peek",
        cli_values,
        Some("this.loadedTerminal = 'wsl/t30'; this.entries = [{kind:'user',turn:1,text:'hi'},{kind:'assistant',turn:1,text:'yo'}]; this.loadedOnce = true;"),
    ).unwrap();
    assert!(
        cli_chat_tree.contains("side-to-term"),
        "CLI side-chat chat view should expose switch-back-to-terminal button: {cli_chat_tree}"
    );
    assert!(
        !cli_chat_tree.contains("acp-side-new"),
        "CLI side-chat chat view must not have + New button: {cli_chat_tree}"
    );
    assert!(
        !cli_chat_tree.contains("acp-fork-turn-"),
        "CLI side-chat chat view must not expose fork button: {cli_chat_tree}"
    );

    // Render handoff dialog in side-chat, handoff, and fork modes and verify custom turn count UI works across all three.
    for kind in ["handoff", "fork", "side-chat"] {
        let mut ho_values = values.clone();
        ho_values.insert(
            "props".into(),
            json!({"overlay":"handoff","source":"wsl/t2t","kind":kind}),
        );
        let ho_tree =
            describe_with_values(cx, &staged, "mods/handoff", ho_values.clone(), None).unwrap();
        assert!(
            !ho_tree.contains("ho-rt-acp"),
            "ACP option must be removed in {kind} dialog: {ho_tree}"
        );
        assert!(
            ho_tree.contains("ho-rt-pty"),
            "expected CLI Terminal option in {kind} dialog: {ho_tree}"
        );
        assert!(
            !ho_tree.contains("ho-mode-merge-back"),
            "merge-back tab must not appear in {kind} dialog: {ho_tree}"
        );
        assert!(
            ho_tree.contains("ho-turns-custom"),
            "expected Custom turns chip in {kind} dialog: {ho_tree}"
        );
        assert!(
            !ho_tree.contains("ho-turns-custom-input"),
            "custom turns input should stay hidden until Custom is selected: {ho_tree}"
        );

        let custom_tree = describe_with_values(
            cx,
            &staged,
            "mods/handoff",
            ho_values.clone(),
            Some("this.customTurnsMode = true; this.customTurnsInput.set_value('12');"),
        )
        .unwrap();
        assert!(
            custom_tree.contains("ho-turns-custom-input"),
            "expected custom turns input in {kind} dialog: {custom_tree}"
        );
        assert!(
            !custom_tree.contains("ho-turns-custom-error"),
            "valid custom turns should not show validation error: {custom_tree}"
        );

        let invalid_tree = describe_with_values(
            cx,
            &staged,
            "mods/handoff",
            ho_values,
            Some("this.customTurnsMode = true; this.customTurnsInput.set_value('0');"),
        )
        .unwrap();
        assert!(
            invalid_tree.contains("ho-turns-custom-error"),
            "invalid custom turns (0) should show validation error in {kind}: {invalid_tree}"
        );
    }
}

#[gpui::test]
fn handoff_dialog_exposes_trae_across_handoff_fork_and_side_chat(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let base = fixture(true, json!({}), updates("current", "current"));
    let installed_setup = "this.knownList = [{key:'codex',name:'Codex',installed:true},{key:'trae',name:'TRAE CLI',installed:true}]; this.ensurePresetSelected();";

    for kind in ["handoff", "fork", "side-chat"] {
        let mut vals = base.clone();
        vals.insert(
            "terminals".into(),
            json!([{ "address": "a1", "state": "live", "acp": true, "agent": "codex" }]),
        );
        vals.insert(
            "props".into(),
            json!({ "overlay": "handoff", "source": "a1", "kind": kind }),
        );
        let tree = describe_with_values(cx, &staged, "mods/handoff", vals, Some(installed_setup)).unwrap();
        assert!(
            tree.contains("ho-pre-trae"),
            "expected installed TRAE target chip in {kind} dialog: {tree}"
        );
    }

    // Forking from a TRAE source session should recognize `traecli` and default-select `trae`.
    let mut fork_vals = base;
    fork_vals.insert(
        "terminals".into(),
        json!([{ "address": "a2", "state": "live", "acp": true, "agent": "traecli" }]),
    );
    fork_vals.insert(
        "props".into(),
        json!({ "overlay": "handoff", "source": "a2", "kind": "fork" }),
    );
    let fork_tree = describe_with_values(
        cx,
        &staged,
        "mods/handoff",
        fork_vals,
        Some("this.knownList = [{key:'codex',name:'Codex',installed:true},{key:'trae',name:'TRAE CLI',installed:true}]; this.applyMode('fork', true); if (this.preset !== 'trae') throw new Error('expected preset=trae, got ' + this.preset);"),
    )
    .unwrap();
    assert!(
        fork_tree.contains("ho-pre-trae"),
        "expected TRAE chip when forking from TRAE session: {fork_tree}"
    );
}


#[gpui::test]
fn flash_note_button_composer_and_sidebar_list_work_end_to_end(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1) Top-right tabs bar does not render the removed Flash Notes button.
    let tabs_tree = describe(
        cx,
        &staged,
        "mods/tabs",
        true,
        props(),
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(
        !tabs_tree.contains("btn-flash-note"),
        "top-right flash note button should be removed: {tabs_tree}"
    );

    // 2) Bottom-left sidebar list renders empty state and saved notes cleanly.
    let list_empty = describe_with_values(
        cx,
        &staged,
        "mods/flash-note",
        fixture(true, json!({"list": true}), updates("current", "current")),
        None,
    )
    .unwrap();
    assert!(
        list_empty.contains("fn-sidebar"),
        "sidebar flash notes container missing: {list_empty}"
    );
    assert!(
        list_empty.contains("fn-recycle"),
        "sidebar flash notes recycle bin button missing: {list_empty}"
    );
    assert!(
        list_empty.contains("mods/workspace-chrome/archive.svg"),
        "flash notes recycle bin should use the same archive icon as agents: {list_empty}"
    );
    assert!(
        list_empty.contains("fn-list-new"),
        "sidebar flash notes + button missing: {list_empty}"
    );

    let list_calls = Rc::new(RefCell::new(Calls::default()));
    list_calls.borrow_mut().shared.insert(
        "flash_notes.items".into(),
        json!([
            { "id": "n1", "title": "Cache refactor", "text": "Refactor cache invalidation before release", "createdAt": 1700000000000i64, "updatedAt": 1700000001000i64, "sentTo": null, "sentAt": null },
            { "id": "n2", "text": "Add unit test for sidebar list", "createdAt": 1700000000000i64, "updatedAt": 1700000000500i64, "sentTo": "Build (t1)", "sentAt": 1700000000600i64 }
        ]),
    );
    let list_policy = Policy::new()
        .with_storage_path(staged.0.join("store-flash-list.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(true, json!({"list": true}), updates("current", "current")),
            list_calls.clone(),
        ))
        .unwrap();
    let list_rt = staged.runtime();
    let list_win = cx.add_window(|_, _| Empty);
    let list_populated = list_win
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(
                list_rt,
                staged.0.join("mods/flash-note"),
                list_policy,
                window,
                cx,
            )
            .unwrap();
            let tree = session.describe(window, cx).unwrap();
            window.remove_window();
            tree
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        list_populated.contains("fn-item-n1"),
        "first saved note missing: {list_populated}"
    );
    assert!(
        list_populated.contains("Cache refactor"),
        "custom note title missing: {list_populated}"
    );
    assert!(
        list_populated.contains("Refactor cache invalidation"),
        "first note preview missing: {list_populated}"
    );
    assert!(
        list_populated.contains("fn-item-n2"),
        "second saved note missing: {list_populated}"
    );
    assert!(
        list_populated.contains("Sent → Build (t1)"),
        "sent badge missing: {list_populated}"
    );
    // Ascending chronological order: earlier note (n2: 1700000000500) must appear above later note (n1: 1700000001000).
    let pos_n2 = list_populated.find("fn-item-n2").unwrap();
    let pos_n1 = list_populated.find("fn-item-n1").unwrap();
    assert!(
        pos_n2 < pos_n1,
        "flash notes list must sort earlier notes on top and later notes below: {list_populated}"
    );

    // 2b) Inline rename + moving a note to recycle bin + recycle bin popup rendering.
    let ops_calls = Rc::new(RefCell::new(Calls::default()));
    ops_calls.borrow_mut().shared.insert(
        "flash_notes.items".into(),
        json!([
            { "id": "n1", "text": "Refactor cache invalidation before release", "createdAt": 1700000000000i64, "updatedAt": 1700000001000i64, "sentTo": null, "sentAt": null },
            { "id": "n2", "text": "Add unit test for sidebar list", "createdAt": 1700000000000i64, "updatedAt": 1700000000500i64, "sentTo": null, "sentAt": null }
        ]),
    );
    let ops_policy = Policy::new()
        .with_storage_path(staged.0.join("store-flash-ops.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(true, json!({"list": true}), updates("current", "current")),
            ops_calls.clone(),
        ))
        .unwrap();
    let ops_rt = staged.runtime();
    let ops_root = staged.wrapper(
        "mods/flash-note",
        r#"
            const target = this.savedNotes().find((n) => n.id === "n1");
            this.startInlineRename(target, cx);
            this.renameInput.set_value("Release cache plan");
            this.commitInlineRename(cx);
            this.trashNote("n2", cx);
        "#,
    );
    let ops_win = cx.add_window(|_, _| Empty);
    let ops_tree = ops_win
        .update(cx, |_, window, cx| {
            let mut session =
                DescriptionSession::load(ops_rt, ops_root, ops_policy, window, cx).unwrap();
            let tree = session.describe(window, cx).unwrap();
            window.remove_window();
            tree
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        ops_tree.contains("Release cache plan"),
        "renamed note title missing after inline rename: {ops_tree}"
    );
    assert!(
        !ops_tree.contains("fn-item-n2"),
        "trashed note should leave active list: {ops_tree}"
    );
    let items_after = ops_calls
        .borrow()
        .shared
        .get("flash_notes.items")
        .cloned()
        .unwrap_or(Value::Null);
    let trash_after = ops_calls
        .borrow()
        .shared
        .get("flash_notes.trash")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(items_after.as_array().map(|a| a.len()), Some(1));
    assert_eq!(items_after[0]["title"], json!("Release cache plan"));
    assert_eq!(trash_after.as_array().map(|a| a.len()), Some(1));
    assert_eq!(trash_after[0]["id"], json!("n2"));

    let trash_calls = Rc::new(RefCell::new(Calls::default()));
    trash_calls
        .borrow_mut()
        .shared
        .insert("flash_notes.items".into(), items_after.clone());
    trash_calls
        .borrow_mut()
        .shared
        .insert("flash_notes.trash".into(), trash_after.clone());
    let trash_policy = Policy::new()
        .with_storage_path(staged.0.join("store-flash-trash.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(
                true,
                json!({"overlay": "fn-trash-ov", "trashMenu": true}),
                updates("current", "current"),
            ),
            trash_calls.clone(),
        ))
        .unwrap();
    let trash_rt = staged.runtime();
    let trash_win = cx.add_window(|_, _| Empty);
    let trash_tree = trash_win
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(
                trash_rt,
                staged.0.join("mods/flash-note"),
                trash_policy,
                window,
                cx,
            )
            .unwrap();
            let tree = session.describe(window, cx).unwrap();
            window.remove_window();
            tree
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        trash_tree.contains("fn-trash-menu"),
        "recycle bin menu missing: {trash_tree}"
    );
    assert!(
        trash_tree.contains("fn-trash-empty"),
        "recycle bin empty button missing: {trash_tree}"
    );
    assert!(
        trash_tree.contains("fn-trash-row-n2"),
        "trashed note row missing: {trash_tree}"
    );
    assert!(
        trash_tree.contains("fn-trash-restore-n2"),
        "restore button missing: {trash_tree}"
    );
    assert!(
        trash_tree.contains("fn-trash-purge-n2"),
        "purge button missing: {trash_tree}"
    );

    // 3) Floating composer window supports title input, existing agent, new agent (ACP/CLI + space), saving, and sending.
    let compose_existing = describe_with_values(
        cx,
        &staged,
        "mods/flash-note",
        fixture(
            true,
            json!({"overlay": "fn-ov", "mode": "compose"}),
            updates("current", "current"),
        ),
        None,
    )
    .unwrap();
    assert!(
        compose_existing.contains("flash-note-window"),
        "floating flash note window missing: {compose_existing}"
    );
    assert!(
        compose_existing.contains("fn-title-wrap"),
        "composer optional title input missing: {compose_existing}"
    );
    assert!(
        compose_existing.contains("fn-mode-existing") && compose_existing.contains("fn-mode-new"),
        "target mode tabs missing: {compose_existing}"
    );
    assert!(
        compose_existing.contains("fn-existing-btn"),
        "existing agent picker missing: {compose_existing}"
    );
    assert!(
        compose_existing.contains("fn-save") && compose_existing.contains("fn-send"),
        "save/send footer buttons missing: {compose_existing}"
    );

    let compose_new = describe_with_values(
        cx,
        &staged,
        "mods/flash-note",
        fixture(
            true,
            json!({"overlay": "fn-ov", "mode": "compose"}),
            updates("current", "current"),
        ),
        Some("this.targetMode = 'new';"),
    )
    .unwrap();
    assert!(
        compose_new.contains("fn-preset-btn"),
        "new agent preset picker missing: {compose_new}"
    );
    assert!(
        !compose_new.contains("fn-new-rt-acp") && !compose_new.contains("fn-new-rt-cli"),
        "ACP/CLI mode toggles must be removed: {compose_new}"
    );
    assert!(
        compose_new.contains("fn-model-btn"),
        "new agent model picker missing: {compose_new}"
    );
    assert!(
        compose_new.contains("fn-eff-default") && compose_new.contains("fn-eff-high"),
        "new agent reasoning effort chips missing: {compose_new}"
    );
    assert!(
        compose_new.contains("fn-space-btn"),
        "workspace picker missing: {compose_new}"
    );

    // Verify saving persists title + text into shared("flash_notes.items") and sending to a new CLI agent dispatches tab.new with model, effort, and task.
    let calls = Rc::new(RefCell::new(Calls::default()));
    let values = fixture(
        true,
        json!({"overlay": "fn-ov", "mode": "compose"}),
        updates("current", "current"),
    );
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-flash-note.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let runtime = staged.runtime();
    let root = staged.wrapper(
        "mods/flash-note",
        r#"
            this.titleInput.set_value("Idle memory check");
            this.input.set_value("Investigate memory spike on idle");
            this.saveIdea(cx);
            this.targetMode = "new";
            this.selectPreset("claude");
            this.selectModel("opus");
            this.selectedEffort = "high";
            this.sendIdea(cx);
            this.selectPreset("antigravity");
            this.selectModel("gemini-4-carbon");
            this.selectedEffort = "high";
            this.input.set_value("markdown 的预览页面能否增加行数和批注功能");
            this.sendIdea(cx);
        "#,
    );
    let window = cx.add_window(|_, _| Empty);
    window
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(runtime, root, policy, window, cx).unwrap();
            let _ = session.describe(window, cx).unwrap();
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();

    let saved = calls
        .borrow()
        .shared
        .get("flash_notes.items")
        .cloned()
        .unwrap_or(Value::Null);
    let saved_arr = saved
        .as_array()
        .expect("flash_notes.items must be persisted as array");
    assert_eq!(saved_arr.len(), 1);
    assert_eq!(saved_arr[0]["title"], json!("Idle memory check"));
    let tab_new_calls: Vec<Value> = calls
        .borrow()
        .effects
        .iter()
        .filter(|(name, args)| {
            name == "run" && args.first().and_then(Value::as_str) == Some("tab.new")
        })
        .map(|(_, args)| args[1].clone())
        .collect();
    assert_eq!(
        tab_new_calls.len(),
        2,
        "expected two CLI tab.new dispatches: {tab_new_calls:?}"
    );
    assert!(tab_new_calls[0].get("acp").is_none(), "ACP launch must be removed: {tab_new_calls:?}");
    assert_eq!(tab_new_calls[0]["name"], json!("Claude Code"));
    assert_eq!(tab_new_calls[0]["argv"], json!(["claude", "--dangerously-skip-permissions"]));
    assert_eq!(tab_new_calls[0]["model"], json!("opus"));
    assert_eq!(tab_new_calls[0]["effort"], json!("high"));
    assert_eq!(
        tab_new_calls[0]["task"],
        json!("Investigate memory spike on idle")
    );

    assert!(tab_new_calls[1].get("acp").is_none(), "ACP launch must be removed: {tab_new_calls:?}");
    assert_eq!(tab_new_calls[1]["name"], json!("Antigravity"));
    assert_eq!(
        tab_new_calls[1]["argv"],
        json!(["agy", "--dangerously-skip-permissions"])
    );
    assert_eq!(tab_new_calls[1]["model"], json!("gemini-4-carbon-high"));
    assert_eq!(tab_new_calls[1]["effort"], json!("high"));
    assert_eq!(
        tab_new_calls[1]["task"],
        json!("markdown 的预览页面能否增加行数和批注功能")
    );
    assert!(
        !calls
            .borrow()
            .effects
            .iter()
            .any(|(name, _)| name == "closeOverlay"),
        "saving or sending flash notes must keep the composer window open",
    );
}

#[gpui::test]
fn flash_note_group_supports_multiple_inputs_selective_send_and_group_send(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1) Compose window with 3 entries: save group, send selected subset (keeps window open),
    //    send a single entry directly, and send the whole group to a new agent.
    let calls = Rc::new(RefCell::new(Calls::default()));
    let values = fixture(
        true,
        json!({"overlay": "fn-group-ov", "mode": "compose"}),
        updates("current", "current"),
    );
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-flash-group.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let runtime = staged.runtime();
    let root = staged.wrapper(
        "mods/flash-note",
        r#"
            this.titleInput.set_value("Sprint Ideas");
            this.entryStates[0].input.set_value("Optimize terminal scroll");
            this.addEntry(cx, "Render mermaid diagrams");
            this.addEntry(cx, "Support LaTeX formulas");
            this.targetMode = "new";
            this.selectPreset("claude");
            // Uncheck entry #1 (second item) -> auto-switches to sendScope="selected" (items #1 and #3).
            this.toggleEntrySelected(1, cx);
            this.sendIdea(cx);
        "#,
    );
    let win = cx.add_window(|_, _| Empty);
    let partial_tree = win
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(runtime, root, policy, window, cx).unwrap();
            let tree = session.describe(window, cx).unwrap();
            window.remove_window();
            tree
        })
        .unwrap();
    cx.run_until_parked();

    for expected in [
        "fn-group-bar",
        "fn-add-entry",
        "fn-entries-list",
        "fn-entry-check-0",
        "fn-entry-check-1",
        "fn-entry-check-2",
        "fn-entry-send-1",
        "fn-send-scope",
        "fn-scope-all",
        "fn-scope-selected",
    ] {
        assert!(
            partial_tree.contains(expected),
            "multi-entry flash note composer missing {expected}: {partial_tree}"
        );
    }

    // Verify partial send dispatched ONLY the 2 selected items, saved the 3-entry group, and kept overlay open.
    let tab_new_partial: Vec<Value> = calls
        .borrow()
        .effects
        .iter()
        .filter(|(name, args)| {
            name == "run" && args.first().and_then(Value::as_str) == Some("tab.new")
        })
        .map(|(_, args)| args[1].clone())
        .collect();
    assert_eq!(
        tab_new_partial.len(),
        1,
        "expected 1 selective send tab.new call: {tab_new_partial:?}"
    );
    assert_eq!(
        tab_new_partial[0]["task"],
        json!("[Sprint Ideas]\n\n1. Optimize terminal scroll\n\n2. Support LaTeX formulas"),
    );
    let closed_after_partial = calls
        .borrow()
        .effects
        .iter()
        .any(|(name, _)| name == "closeOverlay");
    assert!(
        !closed_after_partial,
        "partial group send must keep composer open for remaining unsent items"
    );

    let saved_group = calls
        .borrow()
        .shared
        .get("flash_notes.items")
        .cloned()
        .unwrap_or(Value::Null);
    let saved_arr = saved_group
        .as_array()
        .expect("flash_notes.items must be array");
    assert_eq!(saved_arr.len(), 1);
    let saved_entries = saved_arr[0]["entries"]
        .as_array()
        .expect("entries array missing");
    assert_eq!(saved_entries.len(), 3);
    assert!(
        saved_entries[0]["sentTo"].is_string(),
        "entry 0 must be marked sent"
    );
    assert!(
        saved_entries[1]["sentTo"].is_null(),
        "entry 1 must remain unsent"
    );
    assert!(
        saved_entries[2]["sentTo"].is_string(),
        "entry 2 must be marked sent"
    );

    // 2) Sidebar list renders the saved group badge (3 ideas) and partial sent progress (2/3 sent).
    let list_calls = Rc::new(RefCell::new(Calls::default()));
    list_calls
        .borrow_mut()
        .shared
        .insert("flash_notes.items".into(), saved_group.clone());
    let list_policy = Policy::new()
        .with_storage_path(staged.0.join("store-flash-group-list.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(true, json!({"list": true}), updates("current", "current")),
            list_calls.clone(),
        ))
        .unwrap();
    let list_rt = staged.runtime();
    let list_win = cx.add_window(|_, _| Empty);
    let list_tree = list_win
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(
                list_rt,
                staged.0.join("mods/flash-note"),
                list_policy,
                window,
                cx,
            )
            .unwrap();
            let tree = session.describe(window, cx).unwrap();
            window.remove_window();
            tree
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        list_tree.contains("Sprint Ideas"),
        "group title missing in sidebar: {list_tree}"
    );
    assert!(
        list_tree.contains("3 ideas"),
        "group count badge missing in sidebar: {list_tree}"
    );
    assert!(
        list_tree.contains("2/3 sent"),
        "partial sent progress missing in sidebar: {list_tree}"
    );

    // 3) Re-opening the saved group restores all 3 entries; sending the whole group dispatches all 3 and closes overlay.
    let group_id = saved_arr[0]["id"].as_str().unwrap().to_owned();
    let full_calls = Rc::new(RefCell::new(Calls::default()));
    full_calls
        .borrow_mut()
        .shared
        .insert("flash_notes.items".into(), saved_group);
    let full_policy = Policy::new()
        .with_storage_path(staged.0.join("store-flash-group-full.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(
                true,
                json!({"overlay": "fn-group-ov2", "mode": "compose", "noteId": group_id}),
                updates("current", "current"),
            ),
            full_calls.clone(),
        ))
        .unwrap();
    let full_rt = staged.runtime();
    let full_root = staged.wrapper(
        "mods/flash-note",
        r#"
            this.targetMode = "new";
            this.selectPreset("codex");
            this.sendScope = "all";
            this.sendIdea(cx);
        "#,
    );
    let full_win = cx.add_window(|_, _| Empty);
    full_win
        .update(cx, |_, window, cx| {
            let mut session =
                DescriptionSession::load(full_rt, full_root, full_policy, window, cx).unwrap();
            let _ = session.describe(window, cx).unwrap();
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();

    let tab_new_full: Vec<Value> = full_calls
        .borrow()
        .effects
        .iter()
        .filter(|(name, args)| {
            name == "run" && args.first().and_then(Value::as_str) == Some("tab.new")
        })
        .map(|(_, args)| args[1].clone())
        .collect();
    assert_eq!(
        tab_new_full.len(),
        1,
        "expected 1 whole-group tab.new dispatch: {tab_new_full:?}"
    );
    assert_eq!(
        tab_new_full[0]["task"],
        json!(
            "[Sprint Ideas]\n\n1. Optimize terminal scroll\n\n2. Render mermaid diagrams\n\n3. Support LaTeX formulas"
        ),
    );
    assert!(
        !full_calls
            .borrow()
            .effects
            .iter()
            .any(|(name, _)| name == "closeOverlay"),
        "sending the whole group must keep the composer overlay open until closed via the top-right X button",
    );
}

#[gpui::test]
fn flash_note_composer_supports_image_attachments_and_dispatches_them(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = Policy::new()
        .with_storage_path(staged.0.join("store-flash-img.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(
            fixture(
                true,
                json!({"overlay": "fn-img-ov", "mode": "compose"}),
                updates("current", "current"),
            ),
            calls.clone(),
        ))
        .unwrap();
    let rt = staged.runtime();
    let root = staged.wrapper(
        "mods/flash-note",
        r#"
            this.titleInput.set_value("Screenshot Bug");
            this.entryStates[0].input.set_value("Inspect layout overlap");
            this.entryStates[0].images = [{
              kind: "image",
              path: "/tmp/flash-shot.png",
              preview: "data/flash-note-images/clip-1.png",
              name: "flash-shot.png",
              mimeType: "image/png",
              bytes: 2048
            }];
            this.saveIdea(cx);
            this.targetMode = "new";
            this.selectPreset("claude");
            this.sendIdea(cx);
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

    assert!(tree.contains("fn-add-image"), "composer must expose Add Image button: {tree}");
    assert!(tree.contains("fn-entry-images-0"), "composer must render image preview strip: {tree}");
    assert!(tree.contains("fn-entry-img-0-0"), "composer must render attached thumbnail: {tree}");
    assert!(tree.contains("fn-entry-img-rm-0-0"), "composer must render remove button: {tree}");

    let saved = calls
        .borrow()
        .shared
        .get("flash_notes.items")
        .cloned()
        .expect("saved flash note with image");
    assert_eq!(
        saved[0]["entries"][0]["images"][0]["path"],
        json!("/tmp/flash-shot.png")
    );

    let tab_new: Vec<Value> = calls
        .borrow()
        .effects
        .iter()
        .filter(|(name, args)| {
            name == "run" && args.first().and_then(Value::as_str) == Some("tab.new")
        })
        .map(|(_, args)| args[1].clone())
        .collect();
    assert_eq!(tab_new.len(), 1, "expected 1 tab.new call: {tab_new:?}");
    assert_eq!(tab_new[0]["task"], json!("Inspect layout overlap"));
    assert_eq!(tab_new[0]["images"], json!(["/tmp/flash-shot.png"]));

    // Sidebar list renders the image count badge for saved notes with images.
    let mut list_values = fixture(true, json!({"list": true}), updates("current", "current"));
    list_values.insert("shared".into(), json!({"flash_notes.items": saved}));
    let list_tree = describe_with_values(cx, &staged, "mods/flash-note", list_values, None).unwrap();
    let note_id = saved[0]["id"].as_str().unwrap();
    assert!(
        list_tree.contains(&format!("fn-img-badge-{note_id}")),
        "sidebar list must render image badge: {list_tree}"
    );
}

