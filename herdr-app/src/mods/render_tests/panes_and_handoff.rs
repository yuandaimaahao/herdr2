use super::*;

#[gpui::test]
fn split_pane_names_merged_tabs_and_windows_shells(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let claude_prog = json!({"key":"claude","name":"Claude Code","icon":null,"tint":false,"tile":"#1c1d21","color":"#ffffff","shell":false,"agent":true});
    let shell_prog = json!({"key":"shell","name":"Shell","icon":null,"tint":true,"tile":"#16241a","color":"#4ec95f","shell":true,"agent":false});

    // 1. Split tab panes show each pane's custom_name / name, inline rename button, and inline input when renaming.
    let mut split_values = fixture(
        true,
        json!({"pane":"p1","terminal":"t1"}),
        updates("current", "current"),
    );
    split_values.insert("spaces".into(), json!([
        {"id":"s1","index":1,"name":"Local","folder":"/fixture/project","machine":null,"branch":"main","active":true,"status":"idle","tabs":[{"id":"tab1","index":1,"name":"tab1","named":false,"active":true,"status":"idle","panes":2,"zoomed":false,"settled":false,"settled_at":null}]}
    ]));
    split_values.insert("panes".into(), json!([
        {"pane":"p1","terminal":"t1","tab":"tab1","title":"zsh","custom_name":"Frontend","cwd":"/fixture/project","status":"idle","program":shell_prog,"focused":true,"zoomed":false,"movable":true},
        {"pane":"p2","acp":true,"mod":"peek","terminal":"a1","tab":"tab1","title":"Reviewer","custom_name":"Reviewer","cwd":"/fixture/project","status":"idle","program":claude_prog,"focused":false,"zoomed":false,"movable":true}
    ]));
    split_values.insert("terminals".into(), json!([
        {"address":"t1","name":"zsh","labels":{"herdr.name":"Frontend"},"state":"live","status":"idle","program":shell_prog,"cwd":"/fixture/project"},
        {"address":"a1","acp":true,"name":"Reviewer","labels":{"herdr.name":"Reviewer"},"state":"live","status":"idle","program":claude_prog,"cwd":"/fixture/project"}
    ]));
    let pane_tree =
        describe_with_values(cx, &staged, "mods/pane", split_values.clone(), None).unwrap();
    assert!(
        pane_tree.contains("Frontend"),
        "split pane 1 name missing: {pane_tree}"
    );
    assert!(
        pane_tree.contains("ph-ren-p1"),
        "split pane 1 rename trigger missing: {pane_tree}"
    );

    let rename_tree = describe_with_values(
        cx,
        &staged,
        "mods/pane",
        split_values.clone(),
        Some("this.startRename('t1', 'Frontend', cx);"),
    )
    .unwrap();
    assert!(
        rename_tree.contains("ph-ren-input-p1"),
        "inline rename Input missing in split pane: {rename_tree}"
    );

    // 2. Pane context menu exposes Rename action.
    let menu_tree = describe_with_values(
        cx,
        &staged,
        "mods/menu",
        fixture(
            true,
            json!({"tab":"pane","target":{"pane":"p1","terminal":"t1"}}),
            updates("current", "current"),
        ),
        None,
    )
    .unwrap();
    assert!(
        menu_tree.contains("Rename"),
        "pane context menu should expose Rename: {menu_tree}"
    );

    // 3. Merged tab shows combined pane names and persistent merged badge.
    let tabs_tree = describe_with_values(cx, &staged, "mods/tabs", split_values, None).unwrap();
    assert!(
        tabs_tree.contains("Frontend + Reviewer"),
        "merged tab title should combine pane names: {tabs_tree}"
    );
    assert!(
        tabs_tree.contains("tab-merged-tab1"),
        "merged tab badge element missing: {tabs_tree}"
    );
    assert!(
        tabs_tree.contains("◫ 2"),
        "merged tab badge label missing: {tabs_tree}"
    );

    // 4. New Menu omits dangerously-skip-permissions toggle and shows only installed Windows shells on Windows.
    let mut nm_values = fixture(true, json!({}), updates("current", "current"));
    nm_values.insert("window".into(), json!({"platform":"windows","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true,"shells":["powershell","pwsh","git-bash","cmd"]}));
    let nm_calls = Rc::new(RefCell::new(Calls::default()));
    nm_calls
        .borrow_mut()
        .shared
        .insert("new-menu.agent-mode".into(), json!("acp"));
    let nm_policy = Policy::new()
        .with_storage_path(staged.0.join("store-nm-win.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(nm_values.clone(), nm_calls.clone()))
        .unwrap();
    let nm_wrapper = staged.wrapper(
        "mods/new-menu",
        "this.launchAgent({ key: 'claude', name: 'Claude Code', icon: 'icons/claude.svg', tint: false, installed: true, run: ['claude'] }, { id: 's1', folder: '/fixture/project' }, true);",
    );
    let nm_runtime = staged.runtime();
    let nm_win = cx.add_window(|_, _| Empty);
    let nm_tree = nm_win
        .update(cx, |_, window, cx| {
            let mut session =
                DescriptionSession::load(nm_runtime, nm_wrapper, nm_policy, window, cx).unwrap();
            let _ = session.describe(window, cx).unwrap();
            session.describe(window, cx).unwrap()
        })
        .unwrap();
    nm_win
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(
        !nm_tree.contains("nm-acp-skip"),
        "ACP skip toggle should be removed: {nm_tree}"
    );
    assert!(
        !nm_tree.contains("dangerously-skip-permissions"),
        "dangerously-skip-permissions should be hidden: {nm_tree}"
    );
    assert!(
        !nm_tree.contains("nm-shell-wsl"),
        "WSL shell option should be removed on Windows: {nm_tree}"
    );
    assert!(
        !nm_tree.contains("WSL"),
        "WSL label should be removed on Windows: {nm_tree}"
    );
    for expected in [
        "nm-win-shells",
        "nm-shell-powershell",
        "nm-shell-pwsh",
        "nm-shell-git-bash",
        "nm-shell-cmd",
        "PowerShell",
        "PowerShell 7",
        "Git Bash",
        "CMD",
    ] {
        assert!(
            nm_tree.contains(expected),
            "Windows shell picker in new-menu missing {expected}: {nm_tree}"
        );
    }
    assert!(
        nm_calls.borrow().effects.iter().any(|(fn_name, args)| {
            fn_name == "run"
                && args.first().and_then(Value::as_str) == Some("tab.new")
                && args
                    .get(1)
                    .and_then(|v| v.get("acp"))
                    .and_then(Value::as_bool)
                    == Some(true)
                && args
                    .get(1)
                    .and_then(|v| v.get("agent"))
                    .and_then(Value::as_str)
                    == Some("claude")
        }),
        "ACP launch should dispatch tab.new with acp: true so workspace jumps to the new tab: {:?}",
        nm_calls.borrow().effects
    );

    // 4a. New Menu filters Windows shell chips to only those installed on the local machine.
    let mut nm_subset_values = fixture(true, json!({}), updates("current", "current"));
    nm_subset_values.insert("window".into(), json!({"platform":"windows","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true,"shells":["powershell","cmd"]}));
    nm_subset_values.insert("settings".into(), json!({"shell":"pwsh"}));
    let nm_subset_tree =
        describe_with_values(cx, &staged, "mods/new-menu", nm_subset_values, None).unwrap();
    for expected in [
        "nm-win-shells",
        "nm-shell-powershell",
        "nm-shell-cmd",
        "PowerShell",
        "CMD",
    ] {
        assert!(
            nm_subset_tree.contains(expected),
            "Installed Windows shells missing {expected}: {nm_subset_tree}"
        );
    }
    for hidden in [
        "nm-shell-pwsh",
        "PowerShell 7",
        "nm-shell-git-bash",
        "Git Bash",
    ] {
        assert!(
            !nm_subset_tree.contains(hidden),
            "Uninstalled Windows shell {hidden} should be hidden: {nm_subset_tree}"
        );
    }

    let mut nm_empty_shells_values = fixture(true, json!({}), updates("current", "current"));
    nm_empty_shells_values.insert("window".into(), json!({"platform":"windows","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true,"shells":[]}));
    let nm_empty_shells_tree =
        describe_with_values(cx, &staged, "mods/new-menu", nm_empty_shells_values, None).unwrap();
    assert!(
        !nm_empty_shells_tree.contains("nm-win-shells"),
        "Empty installed Windows shells list should hide chip row: {nm_empty_shells_tree}"
    );

    // 4b. Antigravity (`agy`) is enabled in ACP mode and launches `agent: "agy"`.
    let agy_calls = Rc::new(RefCell::new(Calls::default()));
    agy_calls
        .borrow_mut()
        .shared
        .insert("new-menu.agent-mode".into(), json!("acp"));
    let agy_policy = Policy::new()
        .with_storage_path(staged.0.join("store-nm-agy.json"))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(module(nm_values.clone(), agy_calls.clone()))
        .unwrap();
    let agy_agent_fixture = "[{ key: 'antigravity', name: 'Antigravity', icon: 'icons/antigravity.svg', tint: false, installed: true, run: ['agy', '--dangerously-skip-permissions'] }]";
    std::fs::write(
        staged.0.join("main.js"),
        format!(
            "import Real from './mods/new-menu/main.js'; export default class Scenario extends Real {{ \
             init(p, cx) {{ super.init(p, cx); this.launchAgent({agy_agent_fixture}[0], {{ id: 's1', folder: '/fixture/project' }}, true); }} \
             render() {{ this.agents = {agy_agent_fixture}; return super.render(); }} }}"
        ),
    )
    .unwrap();
    let agy_runtime = staged.runtime();
    let agy_win = cx.add_window(|_, _| Empty);
    let agy_tree = agy_win
        .update(cx, |_, window, cx| {
            let mut session =
                DescriptionSession::load(agy_runtime, staged.0.clone(), agy_policy, window, cx)
                    .unwrap();
            let _ = session.describe(window, cx).unwrap();
            session.describe(window, cx).unwrap()
        })
        .unwrap();
    agy_win
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(
        agy_tree.contains("Antigravity"),
        "Antigravity row missing in new-menu ACP mode: {agy_tree}"
    );
    assert!(
        !agy_tree.contains("CLI only"),
        "Antigravity must be ACP-enabled, not CLI only: {agy_tree}"
    );
    assert!(
        !agy_tree.contains("仅终端"),
        "Antigravity must be ACP-enabled, not 仅终端: {agy_tree}"
    );
    assert!(
        agy_calls.borrow().effects.iter().any(|(fn_name, args)| {
            fn_name == "run"
                && args.first().and_then(Value::as_str) == Some("tab.new")
                && args
                    .get(1)
                    .and_then(|v| v.get("acp"))
                    .and_then(Value::as_bool)
                    == Some(true)
                && args
                    .get(1)
                    .and_then(|v| v.get("agent"))
                    .and_then(Value::as_str)
                    == Some("agy")
                && args
                    .get(1)
                    .and_then(|v| v.get("folder"))
                    .and_then(Value::as_str)
                    == Some("/fixture/project")
        }),
        "Antigravity ACP launch should map antigravity -> agent: \"agy\": {:?}",
        agy_calls.borrow().effects
    );

    // 5. Settings exposes Default terminal shell picker on Windows and fixed Fast column slot across all Drove candidate rows.
    let mut st_look_values = fixture(
        true,
        json!({ "section": "look" }),
        updates("current", "current"),
    );
    st_look_values.insert("window".into(), json!({"platform":"windows","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true}));
    let look_tree =
        describe_with_values(cx, &staged, "frame/settings", st_look_values, None).unwrap();
    assert!(
        look_tree.contains("Default terminal shell"),
        "Windows Look settings missing Default terminal shell: {look_tree}"
    );
    assert!(
        look_tree.contains("st-drp-term-shell"),
        "Windows Look settings missing st-drp-term-shell picker: {look_tree}"
    );

    let aligned_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "drove" }),
        updates("current", "current"),
        Some("this.droveSectionEnabled = true; this.section = 'drove'; this.droveAiConfigMode = 'models'; this.droveRolesBackup = { mode: 'models', roles: {} }; this.droveData = { config: { note: 'Avoid GLM between 14:00 and 18:00', roles: { reviewer: { label: 'Reviewer', access: 'readonly', primary: { agent: 'claude', model: 'claude-sonnet-4-5', effort: 'high', strengths: ['Security Audit', 'Architecture Review'], note: 'Prefer for security audits' }, fallbacks: [{ agent: 'codex', model: 'gpt-5.4', effort: 'xhigh', fast: true, strengths: ['Concurrency & Locks'] }, { agent: 'agy', model: 'gemini-4-carbon-high', effort: 'high' }, { agent: 'cursor', model: 'grok-4.7', effort: 'high', context: '500k' }, { agent: 'grok', model: 'grok-4.7', effort: 'high' }] } }, ai: { enabled: true, baseUrl: 'https://api.deepseek.com', model: 'deepseek-chat' } }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'claude', installed: true, models: ['claude-sonnet-4-5', 'claude-opus-4-6'] }, { id: 'codex', installed: true, models: ['gpt-5.4'] }, { id: 'agy', installed: true, models: ['gemini-4-carbon-high'] }, { id: 'cursor', installed: true, models: ['grok-4.7', 'grok-4.7-high'], modelContexts: { 'grok-4.7': ['256k', '500k'] } }, { id: 'grok', installed: true, models: ['grok-4.7', 'ergou-grok-4.6'] }] } }; this.syncDroveInputs(this.droveData);"),
    )
    .unwrap();
    assert!(
        aligned_tree.contains("st-dr-ai-models-btn"),
        "Roles header should render AI Models button: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-ai-strengths-btn"),
        "Roles header should render AI Strengths button: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-ai-notes-btn"),
        "Roles header should render AI Notes button: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-ai-roles-undo"),
        "Roles header should render Restore button when backup exists: {aligned_tree}"
    );
    assert!(
        !aligned_tree.contains("st-dr-role-note-card"),
        "Roles section should not render redundant global Routing Note card: {aligned_tree}"
    );
    assert!(
        !aligned_tree.contains("st-dr-role-note-ai"),
        "Redundant global Routing Note AI button should not render: {aligned_tree}"
    );
    assert!(
        !aligned_tree.contains("st-dr-role-note-input"),
        "Redundant global Routing Note textarea should not render: {aligned_tree}"
    );
    assert!(
        !aligned_tree.contains("st-dr-role-note-save"),
        "Redundant global Routing Note save button should not render: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-ai-roles-panel"),
        "Expanded AI Auto-Config panel should render: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-ai-roles-prompt"),
        "Expanded AI panel should render tall multiline Textarea: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-ai-roles-run"),
        "Expanded AI Auto-Config panel should render Generate button: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-str-chip-reviewer-0-0"),
        "Candidate strengths chip should render: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("Security Audit"),
        "Candidate strength label should render: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-str-add-reviewer-c0"),
        "Candidate strength add picker should render: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-cnote-btn-reviewer-c0"),
        "Candidate note trigger should render: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("Prefer for security audits"),
        "Candidate note preview should render: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-cnote-btn-reviewer-c1"),
        "Empty candidate note trigger should render: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("reviewer-c3-ctx"),
        "Cursor candidate row should render context window picker: {aligned_tree}"
    );
    let cnote_popup_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "drove" }),
        updates("current", "current"),
        Some("this.droveSectionEnabled = true; this.section = 'drove'; this.picking = 'drove-note:reviewer-c0'; this.droveData = { config: { roles: { reviewer: { label: 'Reviewer', access: 'readonly', primary: { agent: 'claude', model: 'claude-sonnet-4-5', effort: 'high' }, fallbacks: [] } }, ai: { enabled: true } }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'claude', installed: true, models: ['claude-sonnet-4-5'] }] } };"),
    )
    .unwrap();
    assert!(
        cnote_popup_tree.contains("st-dr-cnote-ai-reviewer-c0"),
        "Candidate note popup should render AI Note button: {cnote_popup_tree}"
    );
    let str_popup_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "drove" }),
        updates("current", "current"),
        Some("this.droveSectionEnabled = true; this.section = 'drove'; this.picking = 'drove-str:reviewer-c0'; this.droveData = { config: { roles: { reviewer: { label: 'Reviewer', access: 'readonly', primary: { agent: 'claude', model: 'claude-sonnet-4-5', effort: 'high', strengths: ['Security Audit'] }, fallbacks: [] } }, ai: { enabled: true } }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'claude', installed: true, models: ['claude-sonnet-4-5'] }] } };"),
    )
    .unwrap();
    assert!(
        str_popup_tree.contains("st-dr-str-ai-reviewer-c0"),
        "Candidate strengths popup should render AI Configure button: {str_popup_tree}"
    );
    let drove_notice_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "drove" }),
        updates("current", "current"),
        Some("this.droveSectionEnabled = true; this.section = 'drove'; this.droveData = { config: { roles: { coder: { label: 'Coder', access: 'writable', primary: { agent: 'claude', model: 'opus', effort: 'high' }, fallbacks: [] } }, ai: { enabled: true } }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'claude', installed: true, models: ['opus'] }, { id: 'grok', installed: true, models: [], error: 'ACP probe timed out after 60s' }] } };"),
    )
    .unwrap();
    assert!(
        drove_notice_tree.contains("st-s-agents"),
        "Settings sidebar should render dedicated Agents & ACP section: {drove_notice_tree}"
    );
    assert!(
        drove_notice_tree.contains("st-dr-goto-agents"),
        "Drove top bar should link to Agents & ACP section: {drove_notice_tree}"
    );
    assert!(
        drove_notice_tree.contains("st-dr-agents-notice"),
        "Drove should show concise notice linking to Agents & ACP on probe errors: {drove_notice_tree}"
    );
    assert!(
        !drove_notice_tree.contains("st-dr-agent-errors"),
        "Full probe error card belongs in dedicated Agents & ACP section: {drove_notice_tree}"
    );

    let probe_err_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "agents" }),
        updates("current", "current"),
        Some("this.droveData = { config: { roles: { coder: { label: 'Coder', access: 'writable', primary: { agent: 'claude', model: 'opus', effort: 'high' }, fallbacks: [] } }, ai: { enabled: true } }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'claude', installed: true, models: ['opus'] }, { id: 'grok', installed: true, models: [], error: 'ACP probe timed out after 60s' }] } }; this.adapterStatus = { adapters_dir: '/home/.local/share/herdr2/adapters', auto_install: true, default_permissions: 'approve-reads', inject_mcp: true, adapters: [{ preset_id: 'claude', binary_name: 'claude-agent-acp', companion_cli: 'claude', companion_installed: true, installed: true, source: 'managed', state: 'ready', version: '0.9.0' }, { preset_id: 'codex', binary_name: 'codex-acp', companion_cli: 'codex', companion_installed: true, installed: false, source: 'npx_fallback', state: 'missing' }] };"),
    )
    .unwrap();
    assert!(
        probe_err_tree.contains("st-agents-page"),
        "Agents & ACP page should render: {probe_err_tree}"
    );
    assert!(
        !probe_err_tree.contains("st-ag-adapters-card"),
        "Duplicate managed ACP adapters card should be unified into st-ag-list-card: {probe_err_tree}"
    );
    assert!(
        probe_err_tree.contains("st-ag-list-card"),
        "Unified supported agents & ACP card should render: {probe_err_tree}"
    );
    assert!(
        probe_err_tree.contains("st-ag-table-header"),
        "Unified agents table header should render: {probe_err_tree}"
    );
    assert!(
        probe_err_tree.contains("st-ag-filter-bar"),
        "Agent filter tabs should render: {probe_err_tree}"
    );
    assert!(
        probe_err_tree.contains("st-ag-row-claude"),
        "Installed agent row should render: {probe_err_tree}"
    );
    assert!(
        probe_err_tree.contains("st-ag-row-codex"),
        "Missing-ACP agent row should render: {probe_err_tree}"
    );
    assert!(
        probe_err_tree.contains("st-ag-row-inst-codex"),
        "Missing managed ACP adapter row should expose one-click install button: {probe_err_tree}"
    );
    assert!(
        !probe_err_tree.contains("st-ag-row-gemini"),
        "Deprecated Gemini CLI should no longer appear in supported agents: {probe_err_tree}"
    );
    assert!(
        !probe_err_tree.contains("st-ag-row-opencode"),
        "Uninstalled agents must be hidden from Agents & ACP: {probe_err_tree}"
    );
    assert!(
        !probe_err_tree.contains("st-ag-row-cli-opencode"),
        "Uninstalled agent rows must not expose CLI install buttons: {probe_err_tree}"
    );
    assert!(
        !probe_err_tree.contains("st-ag-filter-missing"),
        "Not Installed filter tab must be removed (uninstalled agents are hidden): {probe_err_tree}"
    );
    assert!(
        !probe_err_tree.contains("st-ag-filter-all"),
        "All (uninstalled-including) filter tab must be removed: {probe_err_tree}"
    );
    assert!(
        !probe_err_tree.contains("st-ag-adapter-install-all"),
        "Download Other ACP button must be removed: {probe_err_tree}"
    );
    assert!(
        probe_err_tree.contains("st-ag-row-ai-grok"),
        "Errored agent row should expose direct AI fix button: {probe_err_tree}"
    );
    assert!(
        probe_err_tree.contains("st-ag-config-card"),
        "ACP configuration card should render: {probe_err_tree}"
    );
    assert!(
        probe_err_tree.contains("st-dr-adapter-check"),
        "Up-to-date managed adapters should render Check ACP Updates button instead of Update ACP: {probe_err_tree}"
    );
    assert!(
        !probe_err_tree.contains("st-dr-adapter-update"),
        "Top Update Available ACP button must stay hidden when no update is available: {probe_err_tree}"
    );
    assert!(
        !probe_err_tree.contains("st-ag-adapter-act-claude"),
        "Per-row Update ACP button must stay hidden when adapter is already up to date: {probe_err_tree}"
    );
    let adapter_update_avail_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "agents" }),
        updates("current", "current"),
        Some("this.droveData = { config: { roles: {} }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'claude', installed: true, models: ['opus'] }, { id: 'codex', installed: true, models: ['gpt-5.4'] }] } }; this.adapterStatus = { adapters_dir: '/home/.local/share/herdr2/adapters', auto_install: true, default_permissions: 'approve-reads', inject_mcp: true, adapters: [{ preset_id: 'claude', binary_name: 'claude-agent-acp', companion_cli: 'claude', companion_installed: true, installed: true, source: 'managed', state: 'ready', version: '0.112.0', latest_version: '0.113.0', update_available: true }, { preset_id: 'codex', binary_name: 'codex-acp', companion_cli: 'codex', companion_installed: true, installed: true, source: 'managed', state: 'ready', version: '2.12.1', latest_version: '2.12.1', update_available: false }] };"),
    )
    .unwrap();
    assert!(
        adapter_update_avail_tree.contains("st-dr-adapter-update"),
        "Top Update Available ACP button should render when an update is available: {adapter_update_avail_tree}"
    );
    assert!(
        !adapter_update_avail_tree.contains("st-dr-adapter-check"),
        "Check ACP Updates button should yield to Update Available ACP when updates exist: {adapter_update_avail_tree}"
    );
    assert!(
        adapter_update_avail_tree.contains("st-ag-adapter-act-claude"),
        "Outdated managed adapter row should render per-row Update button: {adapter_update_avail_tree}"
    );
    assert!(
        adapter_update_avail_tree.contains("Update v0.113.0"),
        "Outdated managed adapter row should display target version: {adapter_update_avail_tree}"
    );
    assert!(
        !adapter_update_avail_tree.contains("st-ag-adapter-act-codex"),
        "Up-to-date managed adapter row must not render Update button: {adapter_update_avail_tree}"
    );
    assert!(
        adapter_update_avail_tree.contains("Up to date v2.12.1"),
        "Up-to-date managed adapter row should render Up to date badge: {adapter_update_avail_tree}"
    );
    let adapter_update_fail_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "agents" }),
        updates("current", "current"),
        Some("this.adapterActionFeedback = { claude: { action: 'failed', error: 'download timed out' } }; this.droveData = { config: { roles: {} }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'claude', installed: true, models: ['opus'] }] } }; this.adapterStatus = { adapters_dir: '/home/.local/share/herdr2/adapters', auto_install: true, default_permissions: 'approve-reads', inject_mcp: true, adapters: [{ preset_id: 'claude', binary_name: 'claude-agent-acp', companion_cli: 'claude', companion_installed: true, installed: true, source: 'managed', state: 'ready', version: '0.112.0', latest_version: '0.113.0', update_available: true }] };"),
    )
    .unwrap();
    assert!(
        adapter_update_fail_tree.contains("Update Failed"),
        "Failed adapter update should surface Update Failed badge: {adapter_update_fail_tree}"
    );
    assert!(
        adapter_update_fail_tree.contains("Retry Update"),
        "Failed adapter update should surface Retry Update button: {adapter_update_fail_tree}"
    );
    assert!(
        adapter_update_fail_tree.contains("download timed out"),
        "Failed adapter update should surface inline failure detail: {adapter_update_fail_tree}"
    );
    let skills_aligned_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "skills" }),
        updates("current", "current"),
        Some("this.aiStatus = { configured: true }; this.skillData = { home: '/home/dev', agents: [{ id: 'claude', name: 'Claude Code', detected: true, cliDetected: true, detectedBy: ['cli:claude'], skillsDir: '/home/dev/.claude/skills', status: 'up_to_date' }, { id: 'hermes', name: 'Hermes', detected: true, cliDetected: true, detectedBy: ['cli:hermes'], skillsDir: '/home/dev/.hermes/skills', status: 'not_installed' }, { id: 'qoder', name: 'Qoder', detected: false, cliDetected: false, detectedBy: [], skillsDir: '/home/dev/.qoder/skills', status: 'not_installed' }] };"),
    )
    .unwrap();
    assert!(
        skills_aligned_tree.contains("st-skill-filter-bar"),
        "Skills page should render the detected filter bar: {skills_aligned_tree}"
    );
    assert!(
        skills_aligned_tree.contains("st-skill-filter-detected"),
        "Skills page should render the Detected indicator pill: {skills_aligned_tree}"
    );
    assert!(
        !skills_aligned_tree.contains("st-skill-filter-all"),
        "Skills page must not expose an All (uninstalled-including) tab: {skills_aligned_tree}"
    );
    assert!(
        skills_aligned_tree.contains("st-skill-row-hermes"),
        "Skills page should show aligned newly supported detected agent (hermes): {skills_aligned_tree}"
    );
    assert!(
        !skills_aligned_tree.contains("st-skill-row-qoder"),
        "Skills page must hide undetected agents even without a filter to switch to: {skills_aligned_tree}"
    );
    let empty_skills_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "skills" }),
        updates("current", "current"),
        Some("this.aiStatus = { configured: true }; this.skillData = { home: '/home/dev', agents: [{ id: 'claude', name: 'Claude Code', detected: false, cliDetected: false, detectedBy: [], skillsDir: '/home/dev/.claude/skills', status: 'not_installed' }, { id: 'qoder', name: 'Qoder', detected: false, cliDetected: false, detectedBy: [], skillsDir: '/home/dev/.qoder/skills', status: 'not_installed' }] };"),
    )
    .unwrap();
    assert!(
        empty_skills_tree.contains("st-skill-empty"),
        "Skills page with zero detected agents should render an empty state: {empty_skills_tree}"
    );
    assert!(
        empty_skills_tree.contains("No installed agents detected"),
        "Skills empty state should explain that no installed agents were detected: {empty_skills_tree}"
    );
    assert!(
        !empty_skills_tree.contains("st-skill-row-qoder"),
        "Skills empty state must still hide uninstalled agents: {empty_skills_tree}"
    );
    assert!(
        !empty_skills_tree.contains("st-skill-row-claude"),
        "Skills empty state must not list undetected agents: {empty_skills_tree}"
    );
    assert!(
        probe_err_tree.contains("st-dr-agent-errors"),
        "Probe error card should render in Agents & ACP: {probe_err_tree}"
    );
    assert!(
        !probe_err_tree.contains("st-dr-probe-ai-btn"),
        "AI Diagnose button should be removed: {probe_err_tree}"
    );
    assert!(
        probe_err_tree.contains("st-dr-probe-agent-fix-btn"),
        "Probe error card should render Fix with AI button: {probe_err_tree}"
    );
    let probe_fix_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "agents" }),
        updates("current", "current"),
        Some("this.droveProbeFixOpen = true; this.droveProbeFixAgent = 'codex'; this.droveProbeFixModel = 'gpt-5.4'; this.droveProbeFixEffort = 'xhigh'; this.droveData = { config: { roles: { coder: { label: 'Coder', access: 'writable', primary: { agent: 'claude', model: 'opus', effort: 'high' }, fallbacks: [] } }, ai: { enabled: true } }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'claude', installed: true, models: ['claude-opus-4-6'] }, { id: 'codex', installed: true, models: ['gpt-5.4'] }, { id: 'grok', installed: true, models: [], error: 'ACP probe timed out after 60s' }] } };"),
    )
    .unwrap();
    assert!(
        probe_fix_tree.contains("st-dr-probe-fix-panel"),
        "Fix-with-Agent selector panel should render when open: {probe_fix_tree}"
    );
    assert!(
        probe_fix_tree.contains("st-drp-probe-fix-agent"),
        "Fix panel should render agent type picker: {probe_fix_tree}"
    );
    assert!(
        probe_fix_tree.contains("st-drp-probe-fix-model"),
        "Fix panel should render model picker: {probe_fix_tree}"
    );
    assert!(
        probe_fix_tree.contains("st-dr-probe-fix-eff-group"),
        "Fix panel should render reasoning effort group: {probe_fix_tree}"
    );
    assert!(
        probe_fix_tree.contains("st-dr-probe-fix-eff-auto"),
        "Fix panel should render Auto effort pill: {probe_fix_tree}"
    );
    assert!(
        probe_fix_tree.contains("st-dr-probe-fix-eff-xhigh"),
        "4-level model (gpt-5.4) should render xhigh effort pill: {probe_fix_tree}"
    );
    assert!(
        probe_fix_tree.contains("st-dr-probe-fix-launch"),
        "Fix panel should render Start Agent button: {probe_fix_tree}"
    );
    let probe_fix_embedded_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "agents" }),
        updates("current", "current"),
        Some("this.droveProbeFixOpen = true; this.droveProbeFixAgent = 'agy'; this.droveProbeFixModel = 'gemini-4-carbon-high'; this.droveProbeFixEffort = 'high'; this.droveData = { config: { roles: { coder: { label: 'Coder', access: 'writable', primary: { agent: 'claude', model: 'opus', effort: 'high' }, fallbacks: [] } }, ai: { enabled: true } }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'agy', installed: true, models: ['gemini-4-carbon-high'] }, { id: 'grok', installed: true, models: [], error: 'ACP probe timed out after 60s' }] } };"),
    )
    .unwrap();
    let fix_eff_group = probe_fix_embedded_tree
        .lines()
        .find(|l| l.contains("st-dr-probe-fix-eff-group"))
        .unwrap();
    assert!(
        fix_eff_group.contains("0.35"),
        "Embedded-effort model should dim fix panel effort group: {fix_eff_group}"
    );
    let fix_eff_high = probe_fix_embedded_tree
        .lines()
        .find(|l| l.contains("st-dr-probe-fix-eff-high"))
        .unwrap();
    assert!(
        !fix_eff_high.contains("on_click"),
        "Embedded-effort model should disable clicking effort pills: {fix_eff_high}"
    );
    let ai_install_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "agents" }),
        updates("current", "current"),
        Some("this.agentAiInstallTargetId = 'agy'; this.agentAiInstallAgent = 'codex'; this.agentAiInstallModel = 'gpt-5.4'; this.agentAiInstallEffort = 'xhigh'; this.droveData = { config: { roles: {} }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'claude', installed: true, models: ['claude-opus-4-6'] }, { id: 'codex', installed: true, models: ['gpt-5.4'] }, { id: 'agy', installed: true, models: ['gemini-4-neon-high'] }] } };"),
    )
    .unwrap();
    assert!(
        ai_install_tree.contains("st-ag-ai-install-panel"),
        "AI Install selector panel should render when open: {ai_install_tree}"
    );
    assert!(
        ai_install_tree.contains("st-drp-agent-install-agent"),
        "AI Install panel should render agent type picker: {ai_install_tree}"
    );
    assert!(
        ai_install_tree.contains("st-drp-agent-install-model"),
        "AI Install panel should render model picker: {ai_install_tree}"
    );
    assert!(
        ai_install_tree.contains("st-ag-ai-install-eff-group"),
        "AI Install panel should render reasoning effort group: {ai_install_tree}"
    );
    assert!(
        ai_install_tree.contains("st-ag-ai-install-eff-xhigh"),
        "4-level model (gpt-5.4) should render xhigh effort pill in AI Install panel: {ai_install_tree}"
    );
    assert!(
        ai_install_tree.contains("st-ag-ai-install-launch"),
        "AI Install panel should render Start AI Install button: {ai_install_tree}"
    );
    let ai_install_acp_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "agents" }),
        updates("current", "current"),
        Some("this.agentAiInstallTargetId = 'hermes'; this.agentAiInstallAgent = 'agy'; this.agentAiInstallModel = 'gemini-4-carbon-high'; this.agentAiInstallEffort = 'high'; this.droveFixKnownAgents = { __local__: [{ key: 'hermes', name: 'Hermes', installed: true, run: ['hermes'] }, { key: 'antigravity', name: 'Antigravity', installed: true, run: ['agy'] }] }; this.droveData = { config: { roles: {} }, aiStatus: { switches: {} }, agents: { fullProbe: true, agents: [{ id: 'agy', installed: true, models: ['gemini-4-carbon-high'] }] } };"),
    )
    .unwrap();
    assert!(
        ai_install_acp_tree.contains("st-ag-ai-install-panel"),
        "ACP AI Install selector panel should render under separate-ACP row: {ai_install_acp_tree}"
    );
    assert!(
        ai_install_acp_tree.contains("Start AI Install ACP"),
        "Separate-ACP AI Install panel should show ACP launch button: {ai_install_acp_tree}"
    );
    let inst_eff_group = ai_install_acp_tree
        .lines()
        .find(|l| l.contains("st-ag-ai-install-eff-group"))
        .unwrap();
    assert!(
        inst_eff_group.contains("0.35"),
        "Embedded-effort model should dim AI Install panel effort group: {inst_eff_group}"
    );
    assert!(
        aligned_tree.contains("st-dr-eff-reviewer-0-high"),
        "3-level model (claude-sonnet-4-5) should show High effort: {aligned_tree}"
    );
    assert!(
        !aligned_tree.contains("st-dr-eff-reviewer-0-xhigh"),
        "3-level model (claude-sonnet-4-5) must NOT show xhigh effort: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-eff-reviewer-1-xhigh"),
        "4-level model (gpt-5.4) should show xhigh effort: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-fast-reviewer-0"),
        "Non-Codex candidate row should reserve aligned Fast slot: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-fast-reviewer-1"),
        "Codex candidate row should render Fast toggle: {aligned_tree}"
    );
    assert!(
        aligned_tree.contains("st-dr-eff-group-reviewer-2"),
        "Agy candidate row should render effort container: {aligned_tree}"
    );
    let eff_group_3 = aligned_tree
        .lines()
        .find(|l| l.contains("st-dr-eff-group-reviewer-3"))
        .unwrap();
    assert!(
        !eff_group_3.contains("0.35"),
        "Grok model effort selector should stay enabled: {eff_group_3}"
    );
    let eff_pill_3 = aligned_tree
        .lines()
        .find(|l| l.contains("st-dr-eff-reviewer-3-low"))
        .unwrap();
    assert!(
        eff_pill_3.contains("on_click"),
        "Grok model effort pill should remain clickable: {eff_pill_3}"
    );
    assert!(
        eff_pill_3.contains("cursor_pointer"),
        "Grok model effort pill should show pointer cursor: {eff_pill_3}"
    );
    for idx in 0..4 {
        let popup_line = aligned_tree
            .lines()
            .find(|l| l.contains(&format!("st-drpp-reviewer-c{idx}-agent")))
            .unwrap_or_else(|| panic!("missing agent picker popup for row {idx}: {aligned_tree}"));
        assert!(
            popup_line.contains(".w[Number(118.0)]")
                && popup_line.contains(".min_w[Number(118.0)]")
                && popup_line.contains(".max_w[Number(118.0)]")
                && popup_line.contains(".flex_none"),
            "Agent picker row {idx} must enforce fixed 118px width so rows align vertically: {popup_line}"
        );
        let trigger_line = aligned_tree
            .lines()
            .find(|l| l.contains(&format!("st-drp-reviewer-c{idx}-agent")))
            .unwrap_or_else(|| {
                panic!("missing agent picker trigger for row {idx}: {aligned_tree}")
            });
        assert!(
            trigger_line.contains(".w_full"),
            "Agent picker trigger row {idx} must stretch full width of its 118px popup box: {trigger_line}"
        );
    }
}


#[gpui::test]
fn handoff_model_dropdown_scrolls_long_model_lists(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut vals = fixture(
        true,
        json!({"source":"t1","kind":"fork","overlay":"ov-ho"}),
        updates("current", "current"),
    );
    vals.insert("checking".into(), json!(true));
    let setup = "this.modelPickerOpen = true; this.preset = 'codex'; this.agentCatalog = { codex: { rawModels: Array.from({length: 12}, (_, i) => `gpt-5.${i}`), defaultModel: 'gpt-5.0', efforts: ['low', 'medium', 'high'] } };";
    let tree =
        describe_with_values(cx, &staged, "mods/handoff", vals.clone(), Some(setup)).unwrap();
    let dropdown = tree
        .lines()
        .find(|line| line.contains("ho-model-dropdown"))
        .unwrap();
    assert!(
        dropdown.contains("on_scroll_wheel"),
        "dropdown wrapper must stop scroll chaining: {tree}"
    );
    let scroll = tree
        .lines()
        .find(|line| line.contains("ho-model-list"))
        .unwrap();
    assert!(
        scroll.contains("overflow_y_scrollbar"),
        "model list must use native vertical scrollbar: {tree}"
    );
    assert!(
        scroll.contains(".h[Number(180.0)]"),
        "model list needs explicit viewport height to scroll inside fit-content dialog: {tree}"
    );
    assert!(
        !scroll.contains("on_scroll_wheel"),
        "scroller itself must not intercept wheel before native scroll: {tree}"
    );
    let opt = tree
        .lines()
        .find(|line| line.contains("ho-model-opt-11"))
        .unwrap();
    assert!(
        opt.contains(".flex_none"),
        "model option rows must not shrink into viewport: {tree}"
    );

    // End-to-end visual scroll verification under `fit_content = true` (matching `open_overlay`
    // for Dialog): wheel-scrolling over `ho-model-list` must actually move the viewport so a
    // bottom model (gpt-5.8..gpt-5.11) becomes clickable and triggers `selectModel`.
    let calls = Rc::new(RefCell::new(Calls::default()));
    std::fs::write(
        staged.0.join("main.js"),
        format!(
            "import Real from './mods/handoff/main.js'; import {{ setShared }} from 'herdr'; export default class S extends Real {{ init(p, cx) {{ super.init(p, cx); {setup} }} selectModel(m) {{ super.selectModel(m); setShared('test.picked', m); }} }}"
        ),
    )
    .unwrap();
    let wrapper_dir = staged.0.clone();
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-ho-scroll.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(vals, calls.clone()))
            .unwrap(),
    );
    let runtime = staged.runtime();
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
    for _ in 0..3 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    for y in [260.0_f32, 300.0, 340.0, 380.0, 420.0] {
        let pt = gpui::point(gpui::px(220.), gpui::px(y));
        visual.simulate_mouse_move(pt, None, Default::default());
        visual.simulate_event(gpui::ScrollWheelEvent {
            position: pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-500.))),
            ..Default::default()
        });
    }
    for _ in 0..3 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    // Click near the bottom of the scrolled list to pick one of the later models (gpt-5.8..gpt-5.11).
    let mut picked = None;
    for y in [
        440.0_f32, 420.0, 400.0, 380.0, 360.0, 340.0, 320.0, 300.0, 280.0,
    ] {
        visual.simulate_click(gpui::point(gpui::px(220.), gpui::px(y)), Default::default());
        visual.run_until_parked();
        if let Some(found) = calls.borrow().shared.get("test.picked").cloned() {
            picked = Some(found.to_string());
            break;
        }
    }
    let picked_str = picked.unwrap_or_default();
    assert!(
        picked_str.contains("gpt-5.8")
            || picked_str.contains("gpt-5.9")
            || picked_str.contains("gpt-5.10")
            || picked_str.contains("gpt-5.11"),
        "scrolling ho-model-list must bring later models (gpt-5.8..gpt-5.11) into clickable view, got: {picked_str:?}"
    );
    visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}

#[gpui::test]
fn handoff_dialog_renders_full_cursor_and_grok_models_across_modes_and_compact_windows(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for kind in ["handoff", "fork", "side-chat"] {
        for (preset, expected_long) in [
            ("cursor", "magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017"),
            ("grok", "magpie/cursor/grok-4.7@500k"),
        ] {
            let mut vals = fixture(
                true,
                json!({"source":"t1","kind":kind,"overlay":"ov-ho-cg"}),
                updates("current", "current"),
            );
            vals.insert("checking".into(), json!(true));
            vals.insert("window".into(), json!({"platform":"linux","width":1280,"height":680}));
            let setup = format!(
                "this.modelPickerOpen = true; this.preset = '{preset}'; \
                 this.agentCatalog = {{ \
                   cursor: {{ rawModels: ['ergou-grok-4.6', 'Model', 'Default', '*', 'magpie/cursor/grok-4.7@500k', 'magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017'], defaultModel: 'magpie/cursor/grok-4.7@500k', efforts: ['low', 'medium', 'high'] }}, \
                   grok: {{ rawModels: ['ergou-grok-4.6', 'You', 'magpie/cursor/grok-4.7@500k', 'magpie/ergou/claude-sonnet-5-5'], defaultModel: 'magpie/cursor/grok-4.7@500k', efforts: ['low', 'medium', 'high', 'xhigh'] }} \
                 }};"
            );
            let tree = describe_with_values(cx, &staged, "mods/handoff", vals, Some(&setup)).unwrap();
            let dropdown = tree
                .lines()
                .find(|line| line.contains("ho-model-dropdown"))
                .expect("ho-model-dropdown rendered");
            assert!(
                dropdown.contains("on_mouse_down") && dropdown.contains("on_scroll_wheel"),
                "{kind}/{preset}: ho-model-dropdown must stop mouse_down and scroll_wheel: {dropdown}"
            );
            assert!(
                tree.contains("ho-dialog-scroll"),
                "{kind}/{preset}: compact window with open model picker must enable ho-dialog-scroll"
            );
            assert!(
                tree.contains(expected_long),
                "{kind}/{preset}: missing full model ID {expected_long}"
            );
            assert!(
                !tree.contains("\"Model\"") && !tree.contains("\"You\""),
                "{kind}/{preset}: leaked CLI noise token survived into dropdown: {tree}"
            );
        }
    }
}

