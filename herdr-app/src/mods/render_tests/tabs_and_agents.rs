use super::*;

#[gpui::test]
fn brand_and_panel_buttons_render_by_default(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let chrome = describe(
        cx,
        &staged,
        "mods/workspace-chrome",
        false,
        props(),
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(
        chrome.contains("Herdr2"),
        "top-left sidebar header must say Herdr2: {chrome}"
    );
    assert!(
        !chrome.contains("text \"Herdr\""),
        "stale Herdr label in workspace-chrome: {chrome}"
    );

    let tabs = describe(
        cx,
        &staged,
        "mods/tabs",
        false,
        props(),
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(
        tabs.contains("panel-files"),
        "Files button missing in top-right tab bar: {tabs}"
    );
    assert!(
        tabs.contains("panel-changes"),
        "Changes button missing in top-right tab bar: {tabs}"
    );
    assert!(
        tabs.contains("panel-checkpoints"),
        "Checkpoints button missing in top-right tab bar: {tabs}"
    );

    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = Policy::new()
        .with_host_module(module(
            fixture(true, props(), updates("current", "current")),
            calls.clone(),
        ))
        .unwrap();
    let runtime = staged.runtime();
    let root = staged.wrapper("frame/welcome", "this.page = 2;");
    let window = cx.add_window(|_, _| Empty);
    let welcome = window
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(runtime, root, policy, window, cx).unwrap();
            let tree = session.describe(window, cx).unwrap();
            window.remove_window();
            tree
        })
        .unwrap();
    assert!(welcome.contains("Choose your panels"), "{welcome}");
    assert!(
        !calls.borrow().shared.contains_key("workspace.panels"),
        "welcome panels step must not reset workspace.panels to []"
    );

    let welcome_agents_root = staged.wrapper(
        "frame/welcome",
        "this.page = 4; this.aiSkipped = true; this.knownAgentsList = [{ key: 'claude', name: 'Claude Code', installed: true }, { key: 'codex', name: 'Codex', installed: true }]; this.adapterStatus = { autoInstall: true, defaultPermissions: 'approve-reads', injectMcp: true, adapters: [{ preset_id: 'claude', binary_name: 'claude-agent-acp', companion_cli: 'claude', companion_installed: true, installed: true, source: 'managed', state: 'ready', version: '0.9.0' }, { preset_id: 'codex', binary_name: 'codex-acp', companion_cli: 'codex', companion_installed: true, installed: false, source: 'missing', state: 'missing' }] }; this.agentProbe = { fullProbe: true, agents: [{ id: 'claude', installed: true, models: ['claude-opus-4-6'] }] };",
    );
    let welcome_agents_window = cx.add_window(|_, _| Empty);
    let welcome_agents_runtime = staged.runtime();
    let welcome_agents_policy = Policy::new()
        .with_host_module(module(
            fixture(true, props(), updates("current", "current")),
            calls.clone(),
        ))
        .unwrap();
    let welcome_agents = welcome_agents_window
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(
                welcome_agents_runtime,
                welcome_agents_root,
                welcome_agents_policy,
                window,
                cx,
            )
            .unwrap();
            let tree = session.describe(window, cx).unwrap();
            window.remove_window();
            tree
        })
        .unwrap();
    assert!(
        welcome_agents.contains("w-agents-page"),
        "Welcome page 4 must render Agents & ACP setup: {welcome_agents}"
    );
    assert!(
        welcome_agents.contains("w-agents-install-missing"),
        "Welcome page 4 must offer installing missing adapters: {welcome_agents}"
    );
    assert!(
        welcome_agents.contains("w-acp-config-card"),
        "Welcome page 4 must render ACP configuration card: {welcome_agents}"
    );
    assert!(
        welcome_agents.contains("w-acp-auto-install"),
        "Welcome page 4 must render auto-install toggle: {welcome_agents}"
    );
    assert!(
        welcome_agents.contains("w-acp-inject-mcp"),
        "Welcome page 4 must render inject-mcp toggle: {welcome_agents}"
    );

    let settings = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({"section":"look"}),
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(
        settings.contains("st-panel-files"),
        "Files panel toggle missing in Settings Look: {settings}"
    );
    assert!(
        settings.contains("st-panel-changes"),
        "Changes panel toggle missing in Settings Look: {settings}"
    );
    assert!(
        settings.contains("st-panel-checkpoints"),
        "Checkpoints panel toggle missing in Settings Look: {settings}"
    );
}


#[gpui::test]
fn agents_status_button_and_manual_status_menus_render(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let agents_tree = describe(
        cx,
        &staged,
        "mods/agents",
        true,
        props(),
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(
        agents_tree.contains("status-t1"),
        "agents panel missing status button for t1: {agents_tree}"
    );
    assert!(
        agents_tree.contains("ag-recycle"),
        "agents panel missing recycle bin button: {agents_tree}"
    );

    let mut trash_props = props();
    trash_props
        .as_object_mut()
        .unwrap()
        .insert("trashMenu".into(), json!(true));
    let trash_tree = describe(
        cx,
        &staged,
        "mods/agents",
        true,
        trash_props,
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(
        trash_tree.contains("Recycle Bin (0)"),
        "trashMenu missing header: {trash_tree}"
    );

    let mut status_props = props();
    status_props.as_object_mut().unwrap().extend([
        ("statusMenu".into(), json!(true)),
        ("terminal".into(), json!("t1")),
    ]);
    let status_menu_tree = describe(
        cx,
        &staged,
        "mods/agents",
        true,
        status_props,
        updates("current", "current"),
        None,
    )
    .unwrap();
    for label in ["Idle", "Working", "Needs you", "Done", "Auto detect"] {
        assert!(
            status_menu_tree.contains(label),
            "statusMenu missing {label}: {status_menu_tree}"
        );
    }

    let mut agent_menu_props = props();
    agent_menu_props.as_object_mut().unwrap().extend([
        ("tab".into(), json!("agent")),
        ("target".into(), json!({"terminal": "t1", "pane": "p1"})),
    ]);
    let agent_menu_tree = describe(
        cx,
        &staged,
        "mods/menu",
        true,
        agent_menu_props.clone(),
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(
        agent_menu_tree.contains("Rename"),
        "agent context menu missing Rename: {agent_menu_tree}"
    );
    for removed in [
        "Status: Idle",
        "Status: Working",
        "Status: Needs you",
        "Status: Done",
        "Status: Auto detect",
    ] {
        assert!(
            !agent_menu_tree.contains(removed),
            "agent context menu should not include {removed}: {agent_menu_tree}"
        );
    }

    let mut zh_values = fixture(true, agent_menu_props, updates("current", "current"));
    zh_values.get_mut("settings").unwrap()["language"] = json!("zh-CN");
    let zh_menu_tree = describe_with_values(cx, &staged, "mods/menu", zh_values, None).unwrap();
    assert!(
        zh_menu_tree.contains("重命名"),
        "zh-CN agent context menu missing 重命名: {zh_menu_tree}"
    );
}

#[gpui::test]
fn simplified_chinese_language_renders_localized_chrome_and_settings(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let zh_values = |mod_props: Value| {
        let mut values = fixture(true, mod_props, updates("current", "current"));
        values.get_mut("settings").unwrap()["language"] = json!("zh-CN");
        values
    };

    let settings_tree =
        describe_with_values(cx, &staged, "frame/settings", zh_values(props()), None).unwrap();
    for expected in ["界面语言", "简体中文", "外观"] {
        assert!(
            settings_tree.contains(expected),
            "zh-CN settings missing {expected}: {settings_tree}"
        );
    }

    let tabs_tree =
        describe_with_values(cx, &staged, "mods/tabs", zh_values(props()), None).unwrap();
    for expected in ["文件", "变更", "终端", "tab-time-tab1"] {
        assert!(
            tabs_tree.contains(expected),
            "zh-CN tabs missing {expected}: {tabs_tree}"
        );
    }

    let pane_zh_tree =
        describe_with_values(cx, &staged, "mods/pane", zh_values(props()), None).unwrap();
    for expected in ["终端", "ph-type-p1", "ph-time-p1"] {
        assert!(
            pane_zh_tree.contains(expected),
            "zh-CN pane header missing {expected}: {pane_zh_tree}"
        );
    }

    let agents_tree =
        describe_with_values(cx, &staged, "mods/agents", zh_values(props()), None).unwrap();
    assert!(
        agents_tree.contains("智能体"),
        "zh-CN agents header missing: {agents_tree}"
    );

    let chrome_tree = describe_with_values(
        cx,
        &staged,
        "mods/workspace-chrome",
        zh_values(json!({"footer": true})),
        None,
    )
    .unwrap();
    for expected in ["设置", "添加主机"] {
        assert!(
            chrome_tree.contains(expected),
            "zh-CN footer missing {expected}: {chrome_tree}"
        );
    }

    let menu_tree = describe_with_values(
        cx,
        &staged,
        "mods/menu",
        zh_values(json!({"tab": "global"})),
        None,
    )
    .unwrap();
    for expected in ["新建工作区", "Language: 简体中文"] {
        assert!(
            menu_tree.contains(expected),
            "zh-CN global menu missing {expected}: {menu_tree}"
        );
    }
}


#[gpui::test]
fn catchup_briefing_semantic_naming_and_ai_switch_render_cleanly(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let claude = json!({"key":"claude","name":"Claude Code","icon":null,"tint":false,"tile":"#1c1d21","color":"#ffffff","shell":false,"agent":true});

    let agents_list = json!([
        {"address":"a1","acp":true,"pane":null,"space":"s1","space_name":"API","tab":null,"tab_index":0,"tab_name":"headless","status":"blocked","program":claude,"title":"Claude Code","semantic_title":"修复登录超时","micro_summary":"等待审批 cargo test","seq":10,"pinned":false,"focused":false},
        {"address":"wsl/a2","acp":true,"pane":null,"space":"s1","space_name":"API","tab":null,"tab_index":0,"tab_name":"headless","status":"blocked","program":claude,"title":"Claude Code","semantic_title":"迁移存储层","micro_summary":"等待审批 cargo test","seq":11,"pinned":false,"focused":false},
        {"address":"t1","acp":false,"pane":"p1","space":"s1","space_name":"API","tab":"tab1","tab_index":1,"tab_name":"1","status":"done","program":claude,"title":"Claude Code","semantic_title":"重构缓存键","micro_summary":"已完成 3/3 个文件迁移并通过单测","seq":12,"pinned":false,"focused":false}
    ]);
    let terminals_list = json!([
        {"address":"a1","acp":true,"state":"live","status":"blocked","semantic_title":"修复登录超时","micro_summary":"等待审批 cargo test","pending_permission":{"request_id":"r1","title":"Run cargo test auth","kind":"execute","options":[]},"labels":{},"cwd":"/repo/api","program":claude},
        {"address":"wsl/a2","acp":true,"state":"live","status":"blocked","semantic_title":"迁移存储层","micro_summary":"等待审批 cargo test","pending_permission":{"request_id":"r2","title":"Run cargo test storage","kind":"execute","options":[]},"labels":{},"cwd":"/repo/api","program":claude},
        {"address":"t1","acp":false,"state":"live","status":"done","semantic_title":"重构缓存键","micro_summary":"已完成 3/3 个文件迁移并通过单测","labels":{},"cwd":"/repo/api","program":claude}
    ]);
    let spaces_list = json!([
        {"id":"s1","index":1,"name":"API","folder":"/repo/api","machine":null,"branch":"feat/cache","active":true,"status":"blocked","tabs":[{"id":"tab1","index":1,"name":"1","named":false,"active":false,"status":"done","panes":1,"zoomed":false,"settled":false,"settled_at":null}]}
    ]);
    let panes_list = json!([
        {"pane":"p1","terminal":"t1","tab":"tab1","title":"Claude Code","semantic_title":"重构缓存键","micro_summary":"已完成 3/3 个文件迁移并通过单测","cwd":"/repo/api","branch":"feat/cache","status":"done","program":claude,"focused":false,"zoomed":false,"movable":false}
    ]);

    // 1. Agents sidebar displays semantic titles and Catch-up Briefing trigger button.
    let mut sidebar_vals = fixture(true, json!({}), updates("current", "current"));
    sidebar_vals.get_mut("settings").unwrap()["language"] = json!("zh-CN");
    sidebar_vals.insert("agents".into(), agents_list.clone());
    sidebar_vals.insert("terminals".into(), terminals_list.clone());
    sidebar_vals.insert("spaces".into(), spaces_list.clone());
    sidebar_vals.insert("panes".into(), panes_list.clone());
    let sidebar_tree =
        describe_with_values(cx, &staged, "mods/agents", sidebar_vals, None).unwrap();
    for expected in [
        "ag-briefing",
        "速览",
        "修复登录超时",
        "迁移存储层",
        "重构缓存键",
    ] {
        assert!(
            sidebar_tree.contains(expected),
            "Agents sidebar missing {expected}: {sidebar_tree}"
        );
    }

    // 2. Catch-up Briefing dialog renders clustered batch approvals, Drove downstream impact, and ready-to-review diff actions.
    let mut brief_vals = fixture(
        true,
        json!({ "briefing": true, "awayMinutes": 15, "overlay": "ov-br" }),
        updates("current", "current"),
    );
    brief_vals.insert("checking".into(), json!(true));
    brief_vals.get_mut("settings").unwrap()["language"] = json!("zh-CN");
    brief_vals.insert("agents".into(), agents_list);
    brief_vals.insert("terminals".into(), terminals_list.clone());
    brief_vals.insert("spaces".into(), spaces_list.clone());
    brief_vals.insert("panes".into(), panes_list.clone());
    let brief_tree = describe_with_values(
        cx,
        &staged,
        "mods/agents",
        brief_vals,
        Some("this.coreBriefing = { generatedMs: 2000, headline: '核心 schema 失败正阻塞 3 个下游任务；2 个测试审批可一键全批。', headlineFromAi: true, criticalBlockers: [{ id: 'drove_task:t1', kind: 'drove_blocker', title: 'schema: Update OpenRPC', summary: '正阻塞 3 个下游任务 · compile error', status: 'error', blockedDownstreamCount: 3, runId: 'run_1', taskKey: 'schema' }], permissionClusters: [], pendingDecisions: [], readyToReview: [], workingItems: [] };"),
    ).unwrap();
    for expected in [
        "ag-briefing-dialog",
        "全局进展速览",
        "离开 15 分钟",
        "阻塞 +3 下游",
        "一键全批 (2)",
        "检视 Diff",
        "重构缓存键",
    ] {
        assert!(
            brief_tree.contains(expected),
            "Briefing dialog missing {expected}: {brief_tree}"
        );
    }

    // 3. Unnamed tab adopts semantic_title in tabs bar.
    let mut tabs_vals = fixture(true, json!({}), updates("current", "current"));
    tabs_vals.get_mut("settings").unwrap()["language"] = json!("zh-CN");
    tabs_vals.insert("spaces".into(), spaces_list);
    tabs_vals.insert("panes".into(), panes_list);
    tabs_vals.insert("terminals".into(), terminals_list);
    let tabs_tree = describe_with_values(cx, &staged, "mods/tabs", tabs_vals, None).unwrap();
    assert!(
        tabs_tree.contains("重构缓存键"),
        "Unnamed tab should adopt semantic_title: {tabs_tree}"
    );

    // 4. Settings -> AI Assistant exposes the new Semantic Naming & Hover Micro-Summary toggle.
    let mut ai_vals = fixture(
        true,
        json!({ "section": "ai" }),
        updates("current", "current"),
    );
    ai_vals.get_mut("settings").unwrap()["language"] = json!("zh-CN");
    let ai_tree = describe_with_values(
        cx,
        &staged,
        "frame/settings",
        ai_vals,
        Some("this.aiStatus = { enabled: true, configured: true, baseUrl: 'https://api.example.com/v1', model: 'gpt-4o-mini', effort: 'low', switches: { ptyStatusArbitration: true, notesDigest: true, promptCacheEnabled: true, semanticSummary: true }, usage: { totalCalls: 1, localCacheHits: 0, sessionsReused: 0, activeSessions: 0, inputTokens: 1000, cachedInputTokens: 0, outputTokens: 50, cacheHitRatio: 0 } };"),
    )
    .unwrap();
    assert!(
        ai_tree.contains("st-ai-sw-semantic"),
        "AI settings missing st-ai-sw-semantic: {ai_tree}"
    );
    assert!(
        ai_tree.contains("语义命名与悬停微摘要"),
        "AI settings missing zh label: {ai_tree}"
    );
}


#[gpui::test]
fn exited_cli_agent_hides_task_summary_timer_and_badges_in_tabs_and_pane_header(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let shell_prog = json!({
        "key": "shell",
        "name": "zsh",
        "icon": null,
        "tint": true,
        "tile": "#334455",
        "color": "#aabbcc",
        "shell": true,
        "agent": false
    });
    let mut values = fixture(
        true,
        json!({"pane":"p1","terminal":"t1"}),
        updates("current", "current"),
    );
    // Simulate a terminal whose CLI agent exited back to zsh even if stale agent metadata is still present.
    values.insert(
        "spaces".into(),
        json!([
            {
                "id": "s1",
                "index": 1,
                "name": "Local",
                "folder": "/fixture/project",
                "machine": null,
                "branch": "main",
                "active": true,
                "status": "done",
                "tabs": [{
                    "id": "tab1",
                    "index": 1,
                    "name": "1",
                    "named": false,
                    "active": true,
                    "status": "done",
                    "panes": 1,
                    "zoomed": false,
                    "settled": false,
                    "settled_at": null,
                    "changed_at": 1700000000000i64,
                    "working_since": null,
                    "work_ms": 42000,
                    "total_work_ms": 42000
                }]
            }
        ]),
    );
    values.insert(
        "panes".into(),
        json!([{
            "pane": "p1",
            "terminal": "t1",
            "tab": "tab1",
            "title": "zsh",
            "semantic_title": "Stale CLI task title",
            "micro_summary": "Stale CLI task progress",
            "ai_status_summary": "Stale AI status",
            "cwd": "/fixture/project",
            "branch": "main",
            "status": null,
            "app": null,
            "program": shell_prog,
            "structured": false,
            "working_since": null,
            "work_ms": 42000,
            "total_work_ms": 42000,
            "focused": true,
            "zoomed": false
        }]),
    );
    values.insert(
        "terminals".into(),
        json!([{
            "address": "t1",
            "name": null,
            "title": "zsh",
            "argv": ["zsh"],
            "parent": null,
            "labels": {},
            "state": "live",
            "status": null,
            "turn": 3,
            "semantic_title": "Stale CLI task title",
            "micro_summary": "Stale CLI task progress",
            "ai_status_summary": "Stale AI status",
            "program": shell_prog,
            "cwd": "/fixture/project"
        }]),
    );

    let tabs_tree = describe_with_values(cx, &staged, "mods/tabs", values.clone(), None).unwrap();
    assert!(
        !tabs_tree.contains("Stale CLI task title"),
        "tab bar must not show stale semantic title after CLI exit: {tabs_tree}"
    );
    assert!(
        !tabs_tree.contains("Stale CLI task progress"),
        "tab bar must not show stale micro summary after CLI exit: {tabs_tree}"
    );
    assert!(
        !tabs_tree.contains("tab-time-tab1"),
        "tab bar must not show execution timer after CLI exit: {tabs_tree}"
    );
    assert!(
        !tabs_tree.contains("\"CLI\"") && !tabs_tree.contains("\"终端\""),
        "tab bar must not show CLI badge after CLI exit: {tabs_tree}"
    );
    assert!(
        tabs_tree.contains("zsh"),
        "tab bar should revert to shell program name: {tabs_tree}"
    );

    let pane_tree = describe_with_values(cx, &staged, "mods/pane", values, None).unwrap();
    assert!(
        !pane_tree.contains("Stale CLI task title"),
        "pane header must not show stale semantic title after CLI exit: {pane_tree}"
    );
    assert!(
        !pane_tree.contains("Stale CLI task progress"),
        "pane header must not show stale micro summary after CLI exit: {pane_tree}"
    );
    assert!(
        !pane_tree.contains("Stale AI status"),
        "pane header must not show stale AI status after CLI exit: {pane_tree}"
    );
    assert!(
        !pane_tree.contains("ph-type-p1"),
        "pane header must not show CLI type badge after CLI exit: {pane_tree}"
    );
    assert!(
        !pane_tree.contains("ph-time-p1"),
        "pane header must not show execution timer after CLI exit: {pane_tree}"
    );
    assert!(
        !pane_tree.contains("ph-addr-p1"),
        "pane header must not show agent id badge after CLI exit: {pane_tree}"
    );
    assert!(
        !pane_tree.contains("ph-ho-p1"),
        "pane header must not show handoff button after CLI exit: {pane_tree}"
    );
    assert!(
        pane_tree.contains("Interactive terminal"),
        "pane header summary should revert to Interactive terminal: {pane_tree}"
    );
}

#[gpui::test]
fn fresh_cli_agent_tab_ignores_launch_command_osc_title(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let agy_prog = json!({
        "key": "antigravity",
        "name": "Antigravity",
        "icon": "icons/antigravity.svg",
        "tint": false,
        "shell": false,
        "agent": true
    });
    let mut values = fixture(
        true,
        json!({"pane":"p1","terminal":"t1"}),
        updates("current", "current"),
    );
    values.insert(
        "spaces".into(),
        json!([{
            "id": "s1",
            "name": "Local",
            "folder": "/fixture/project",
            "active": true,
            "tabs": [{
                "id": "tab1",
                "name": "Antigravity",
                "named": true,
                "active": true,
                "status": "idle",
                "zoomed": false
            }]
        }]),
    );
    values.insert(
        "panes".into(),
        json!([{
            "pane": "p1",
            "terminal": "t1",
            "tab": "tab1",
            "title": "agy --dangerously-skip-permissions",
            "cwd": "/fixture/project",
            "branch": "main",
            "status": "idle",
            "program": agy_prog,
            "focused": true,
            "zoomed": false
        }]),
    );
    values.insert(
        "terminals".into(),
        json!([{
            "address": "t1",
            "name": null,
            "title": "agy --dangerously-skip-permissions",
            "argv": ["agy", "--dangerously-skip-permissions"],
            "parent": null,
            "labels": {},
            "state": "live",
            "status": "idle",
            "turn": 0,
            "program": agy_prog,
            "cwd": "/fixture/project"
        }]),
    );

    let tabs_tree = describe_with_values(cx, &staged, "mods/tabs", values, None).unwrap();
    assert!(
        tabs_tree.contains("Antigravity"),
        "fresh CLI tab should display program name: {tabs_tree}"
    );
    assert!(
        !tabs_tree.contains("agy --dangerously-skip-permissions"),
        "fresh CLI tab must not display raw shell preexec launch command: {tabs_tree}"
    );
}


#[gpui::test]
fn agents_sidebar_scrolls_when_vertically_narrow(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let program = json!({
        "key": "claude",
        "name": "Claude",
        "icon": null,
        "tint": true,
        "tile": "#d97757",
        "color": "#ffffff",
        "shell": false,
        "agent": true
    });
    let many_agents: Vec<Value> = (1..=12)
        .map(|i| {
            json!({
                "address": format!("a{i}"),
                "agent": "claude",
                "acp": true,
                "pane": format!("p{i}"),
                "space": "s1",
                "space_name": "Local",
                "tab": format!("tab{i}"),
                "tab_index": i,
                "tab_name": format!("Agent {i}"),
                "status": "idle",
                "app": "claude-code",
                "program": program,
                "title": format!("Agent {i}"),
                "seq": i,
                "focused": i == 1
            })
        })
        .collect();
    let many_terms: Vec<Value> = (1..=12)
        .map(|i| {
            json!({
                "address": format!("a{i}"),
                "acp": true,
                "agent": "claude",
                "name": format!("Agent {i}"),
                "title": format!("Agent {i}"),
                "argv": ["claude-agent-acp"],
                "parent": null,
                "labels": {},
                "state": "live",
                "status": "idle",
                "program": program,
                "cwd": "/fixture/project"
            })
        })
        .collect();
    let many_panes: Vec<Value> = (1..=12)
        .map(|i| {
            json!({
                "pane": format!("p{i}"),
                "terminal": format!("a{i}"),
                "tab": format!("tab{i}"),
                "space": "s1",
                "focused": i == 1
            })
        })
        .collect();

    for (height, label) in [
        (90.0_f32, "min-90"),
        (120.0_f32, "narrow-120"),
        (70.0_f32, "very-narrow-70"),
    ] {
        let mut vals = fixture(true, json!({}), updates("current", "current"));
        vals.insert("agents".into(), Value::Array(many_agents.clone()));
        vals.insert("terminals".into(), Value::Array(many_terms.clone()));
        vals.insert("panes".into(), Value::Array(many_panes.clone()));
        vals.insert("checking".into(), json!(false));

        let calls = Rc::new(RefCell::new(Calls::default()));
        gpui_shell::policy::set_default(
            Policy::new()
                .with_storage_path(staged.0.join(format!("store-ag-scroll-{label}.json")))
                .with_capabilities(
                    Capabilities::new()
                        .storage(true)
                        .read_roots([staged.0.clone()]),
                )
                .with_host_module(module(vals, calls.clone()))
                .unwrap(),
        );
        let runtime = staged.runtime();
        let mod_dir = staged.0.join("mods/agents");

        struct NarrowAgentsBox {
            root: gpui::Entity<gpui_shell::ShellRoot>,
            height: f32,
        }
        impl gpui::Render for NarrowAgentsBox {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                use gpui::{ParentElement as _, Styled as _};
                gpui::div()
                    .w(gpui::px(268.))
                    .h(gpui::px(self.height))
                    .relative()
                    .overflow_hidden()
                    .flex()
                    .child(gpui::div().size_full().child(self.root.clone()))
            }
        }

        let window = cx.add_window(|window, cx| {
            let root = runtime.try_load(&mod_dir, window, cx).unwrap();
            NarrowAgentsBox { root, height }
        });
        let mut visual = VisualTestContext::from_window(*window.deref(), cx);
        for _ in 0..3 {
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
        }

        // 1) Mouse wheel scrolling down inside ag-list (header is 41px, border 1px -> list starts at y=42).
        let wheel_pt = gpui::point(gpui::px(120.), gpui::px(height - 14.0));
        visual.simulate_mouse_move(wheel_pt, None, Default::default());
        for _ in 0..5 {
            visual.simulate_event(gpui::ScrollWheelEvent {
                position: wheel_pt,
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-200.))),
                ..Default::default()
            });
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
        }
        visual.simulate_click(wheel_pt, Default::default());
        visual.run_until_parked();
        let after_wheel = calls
            .borrow()
            .shared
            .get("agents.selected")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        assert_eq!(
            after_wheel, "a12",
            "[{label}] wheel-scrolling down must reach the bottom agent a12"
        );

        // Reset scroll to top via positive wheel, then nudge past the 30px group header
        // so we can confirm top items (a1/a2) are reachable without clicking the fold header.
        for _ in 0..5 {
            visual.simulate_event(gpui::ScrollWheelEvent {
                position: wheel_pt,
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(200.))),
                ..Default::default()
            });
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
        }
        visual.simulate_event(gpui::ScrollWheelEvent {
            position: wheel_pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-40.))),
            ..Default::default()
        });
        for _ in 0..2 {
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
        }
        calls.borrow_mut().shared.remove("agents.selected");
        visual.simulate_click(wheel_pt, Default::default());
        visual.run_until_parked();
        let after_reset = calls
            .borrow()
            .shared
            .get("agents.selected")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        assert!(
            matches!(after_reset.as_str(), "a1" | "a2" | "a3"),
            "[{label}] wheel-scrolling back up must return to top agents, got {after_reset:?}"
        );
        // Return all the way to offset 0 before testing scrollbar thumb drag.
        visual.simulate_event(gpui::ScrollWheelEvent {
            position: wheel_pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(200.))),
            ..Default::default()
        });
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
        calls.borrow_mut().shared.remove("agents.selected");

        // 2) Scrollbar thumb drag from top of ag-list scrollbar (x=260, y=47) to bottom (x=260, y=height-2).
        let thumb_start = gpui::point(gpui::px(260.), gpui::px(47.));
        let thumb_end = gpui::point(gpui::px(260.), gpui::px(height - 2.0));
        visual.simulate_mouse_move(thumb_start, None, Default::default());
        visual.simulate_mouse_down(thumb_start, gpui::MouseButton::Left, Default::default());
        visual.simulate_mouse_move(thumb_end, gpui::MouseButton::Left, Default::default());
        visual.simulate_mouse_up(thumb_end, gpui::MouseButton::Left, Default::default());
        for _ in 0..3 {
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
        }
        // Moving pointer off the scrollbar and onto a row (which triggers hover re-renders)
        // must keep the scrolled position instead of snapping back to top.
        visual.simulate_mouse_move(wheel_pt, None, Default::default());
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
        visual.simulate_click(wheel_pt, Default::default());
        visual.run_until_parked();
        let after_thumb = calls
            .borrow()
            .shared
            .get("agents.selected")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        assert!(
            matches!(after_thumb.as_str(), "a11" | "a12"),
            "[{label}] dragging scrollbar thumb down on narrow agents panel must scroll to bottom (a11/a12), got {after_thumb:?}"
        );

        // 3) Return to top and verify clicking the lower scrollbar track jumps downward too.
        for _ in 0..5 {
            visual.simulate_event(gpui::ScrollWheelEvent {
                position: wheel_pt,
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(200.))),
                ..Default::default()
            });
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
        }
        calls.borrow_mut().shared.remove("agents.selected");
        visual.simulate_mouse_move(thumb_end, None, Default::default());
        visual.simulate_click(thumb_end, Default::default());
        for _ in 0..3 {
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
        }
        visual.simulate_mouse_move(wheel_pt, None, Default::default());
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
        visual.simulate_click(wheel_pt, Default::default());
        visual.run_until_parked();
        let after_track = calls
            .borrow()
            .shared
            .get("agents.selected")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        assert!(
            matches!(after_track.as_str(), "a10" | "a11" | "a12"),
            "[{label}] clicking bottom of scrollbar track on narrow agents panel must jump near bottom, got {after_track:?}"
        );

        visual.update(|window, _| window.remove_window());
        gpui_shell::policy::set_default(Policy::new());
        cx.run_until_parked();
    }
}

#[gpui::test]
fn agents_worktree_nesting_and_merge_dialog_render_cleanly(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let claude = json!({
        "key": "claude",
        "name": "Claude Code",
        "icon": null,
        "tint": true,
        "tile": "#d97757",
        "color": "#ffffff",
        "shell": false,
        "agent": true
    });
    let mut vals = fixture(true, json!({}), updates("current", "current"));
    vals.insert("settings".into(), json!({ "language": "zh-CN", "font_family": "JetBrains Mono" }));
    vals.insert(
        "spaces".into(),
        json!([
            { "id": "sp-main", "name": "herdr2", "folder": "/home/u/Project/herdr2", "machine": null, "active": true, "tabs": [{ "id": "tb1", "name": "1", "named": false }] },
            { "id": "sp-wt1", "name": "feat-wt", "folder": "/home/u/.herdr/worktrees/herdr2/feat-wt", "machine": null, "branch": "feat-wt", "active": false, "tabs": [{ "id": "tb2", "name": "1", "named": false }] }
        ]),
    );
    vals.insert(
        "agents".into(),
        json!([
            { "address": "a1", "acp": true, "pane": "p1", "space": "sp-main", "space_name": "herdr2", "tab": "tb1", "tab_index": 1, "tab_name": "1", "status": "idle", "program": claude, "title": "Main Agent", "seq": 1, "focused": true },
            { "address": "a2", "acp": true, "pane": "p2", "space": "sp-wt1", "space_name": "feat-wt", "tab": "tb2", "tab_index": 1, "tab_name": "1", "status": "working", "program": claude, "title": "WT Agent", "seq": 2, "focused": false }
        ]),
    );
    vals.insert(
        "terminals".into(),
        json!([
            { "address": "a1", "acp": true, "agent": "claude", "state": "live", "status": "idle", "program": claude, "cwd": "/home/u/Project/herdr2", "labels": {} },
            { "address": "a2", "acp": true, "agent": "claude", "state": "live", "status": "working", "program": claude, "cwd": "/home/u/.herdr/worktrees/herdr2/feat-wt", "labels": {} }
        ]),
    );
    vals.insert(
        "panes".into(),
        json!([
            { "pane": "p1", "terminal": "a1", "tab": "tb1", "focused": true, "cwd": "/home/u/Project/herdr2" },
            { "pane": "p2", "terminal": "a2", "tab": "tb2", "focused": false, "cwd": "/home/u/.herdr/worktrees/herdr2/feat-wt" }
        ]),
    );
    let shared_map = json!({
        "agents.sort": "grouped",
        "space.worktrees": {
            "sp-wt1": {
                "repo": "[null,\"/home/u/Project/herdr2/.git\"]",
                "linked": true,
                "parentSpaceId": "sp-main",
                "mainFolder": "/home/u/Project/herdr2",
                "mainName": "herdr2",
                "worktreeFolder": "/home/u/.herdr/worktrees/herdr2/feat-wt",
                "branch": "feat-wt",
                "machine": null,
                "mergeStatus": { "state": "unmerged", "dirtyCount": 0, "unmergedCommits": 2, "parentBranch": "main" }
            }
        },
        "new-menu.agents": {
            "": [{ "key": "claude", "name": "Claude Code", "run": ["claude"], "installed": true }]
        },
        "handoff.agentCatalogByMachine": {
            "": {
                "claude": {
                    "installed": true,
                    "rawModels": ["claude-sonnet-4-6", "claude-opus-4-6"],
                    "models": ["claude-sonnet-4-6", "claude-opus-4-6"],
                    "defaultModel": "claude-sonnet-4-6",
                    "efforts": ["low", "medium", "high"],
                    "defaultEffort": "medium",
                    "modelEfforts": {}
                }
            }
        }
    });
    vals.insert("shared".into(), shared_map);

    let agents_tree = describe_with_values(cx, &staged, "mods/agents", vals.clone(), None).unwrap();
    assert!(
        agents_tree.contains("wt-children-sp-sp-main")
            && agents_tree.contains("wt-status-sp-wt1")
            && agents_tree.contains("未合入 +2")
            && agents_tree.contains("wt-merge-sp-wt1")
            && agents_tree.contains("合入"),
        "agents sidebar must nest child worktree under main workspace with merge status and Merge button: {agents_tree}"
    );
    // Workspace headers always carry their fold chevron (left of the title).
    assert!(
        agents_tree.contains("chevron-down.svg"),
        "open workspace headers show chevron-down: {agents_tree}"
    );

    // Grouped by workspace is the default: without the stored sort the same
    // grouped tree renders and no urgency sections appear.
    let mut default_vals = vals.clone();
    if let Some(obj) = default_vals.get_mut("shared").and_then(Value::as_object_mut) {
        obj.remove("agents.sort");
    }
    let default_tree = describe_with_values(cx, &staged, "mods/agents", default_vals, None).unwrap();
    assert!(
        default_tree.contains("wt-children-sp-sp-main") && !default_tree.contains("sec-2"),
        "agents sidebar must default to grouped by workspace: {default_tree}"
    );

    // An explicit priority sort still switches to urgency sections (sec-*).
    let mut prio_vals = vals.clone();
    if let Some(obj) = prio_vals.get_mut("shared").and_then(Value::as_object_mut) {
        obj.insert("agents.sort".into(), json!("priority"));
    }
    let prio_tree = describe_with_values(cx, &staged, "mods/agents", prio_vals, None).unwrap();
    assert!(
        prio_tree.contains("sec-2") && !prio_tree.contains("wt-children-sp-sp-main"),
        "priority sort must render urgency sections without worktree nesting: {prio_tree}"
    );

    let mut merge_vals = vals;
    merge_vals.insert("checking".into(), json!(true));
    merge_vals.insert(
        "props".into(),
        json!({
            "overlay": "ov-wt-merge",
            "action": "merge",
            "worktreeSpaceId": "sp-wt1",
            "worktreeName": "feat-wt",
            "worktreeFolder": "/home/u/.herdr/worktrees/herdr2/feat-wt",
            "worktreeBranch": "feat-wt",
            "mainSpaceId": "sp-main",
            "mainSpaceName": "herdr2",
            "mainFolder": "/home/u/Project/herdr2",
            "machine": null
        }),
    );
    let merge_tree = describe_with_values(cx, &staged, "mods/worktree", merge_vals, None).unwrap();
    assert!(
        merge_tree.contains("合入 Worktree")
            && merge_tree.contains("主工作区新建智能体")
            && merge_tree.contains("主工作区已有智能体")
            && merge_tree.contains("wt-merge-preset-claude")
            && merge_tree.contains("wt-merge-model-trigger")
            && merge_tree.contains("wt-merge-eff-high"),
        "worktree merge dialog must render cleanly in QuickJS with agent/model/effort and existing-agent switch: {merge_tree}"
    );
}

#[gpui::test]
fn new_menu_disables_worktree_outside_git_repositories(cx: &mut TestAppContext) {
    let staged = Staged::new();
    let new_menu_vals = |pane_branch: Value| {
        let mut vals = fixture(
            true,
            json!({"overlay": "ov-new-menu"}),
            updates("current", "current"),
        );
        vals.insert(
            "settings".into(),
            json!({"language": "en", "worktrees": {"agentMode": "always"}}),
        );
        vals.insert(
            "spaces".into(),
            json!([{
                "id": "s1", "index": 1, "name": "Plain", "folder": "/repo/app",
                "branch": "main", "active": true,
                "tabs": [{"id": "tab1", "index": 1, "name": "tab1", "active": true}]
            }]),
        );
        vals.insert(
            "panes".into(),
            json!([{
                "pane": "p1", "terminal": "t1", "tab": "tab1", "cwd": "/tmp/plain",
                "branch": pane_branch, "focused": true, "tab_focused": true
            }]),
        );
        vals
    };

    let plain = describe_with_values(
        cx,
        &staged,
        "mods/new-menu",
        new_menu_vals(Value::Null),
        None,
    )
    .unwrap();
    let always = plain
        .lines()
        .find(|line| line.contains("nm-wt-always"))
        .unwrap();
    assert!(
        always.contains(".opacity[Number(0.45)]")
            && always.contains(".cursor_default")
            && plain.contains("Current directory is not a Git repository"),
        "non-Git foreground directory must disable and gray out New worktree: {plain}"
    );
    assert!(
        !plain.contains("nm-wt-name"),
        "non-Git foreground directory must hide the custom worktree name input: {plain}"
    );

    let git = describe_with_values(
        cx,
        &staged,
        "mods/new-menu",
        new_menu_vals(json!("main")),
        None,
    )
    .unwrap();
    let always = git
        .lines()
        .find(|line| line.contains("nm-wt-always"))
        .unwrap();
    assert!(
        !always.contains(".opacity[Number(0.45)]") && always.contains(".cursor_pointer"),
        "Git foreground directory must keep New worktree enabled: {git}"
    );
    assert!(
        git.contains("nm-wt-name"),
        "Git foreground directory with agentMode=always must show the worktree name input: {git}"
    );
}


