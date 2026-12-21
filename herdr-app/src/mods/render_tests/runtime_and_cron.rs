use super::*;

#[gpui::test]
fn mod_text_selection_stays_in_its_shell_root(cx: &mut TestAppContext) {
    use gpui::*;
    use gpui_base::{SelectableText, TextSelection, TextView, TextViewState};
    use gpui_shell::ShellRoot;

    struct Column {
        texts: Vec<Entity<TextViewState>>,
        label: &'static str,
    }
    impl Render for Column {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .size_full()
                .gap(px(20.))
                .children(
                    self.texts
                        .iter()
                        .map(|text| TextView::new(text).scrollable(false).selectable(true)),
                )
                .child(
                    SelectableText::new("plain", format!("{} plain text", self.label))
                        .document_order(u64::MAX),
                )
        }
    }
    struct Columns {
        roots: Vec<Entity<ShellRoot>>,
    }
    impl Render for Columns {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().size_full().children(
                self.roots
                    .iter()
                    .map(|root| div().w(px(240.)).h_full().child(root.clone())),
            )
        }
    }
    cx.update(gpui_shell::init);
    let mut texts = Vec::new();
    let (_, cx) = cx.add_window_view(|window, cx| {
        let roots = ["LEFT", "CENTER", "RIGHT"]
            .into_iter()
            .map(|label| {
                let blocks = ["first", "middle", "second"]
                    .into_iter()
                    .map(|block| {
                        cx.new(|cx| TextViewState::markdown(&format!("{label} {block} block"), cx))
                    })
                    .collect::<Vec<_>>();
                texts.push(blocks.clone());
                let content = cx
                    .new(|_| Column {
                        texts: blocks,
                        label,
                    })
                    .into();
                cx.new(|cx| ShellRoot::new(content, window, cx))
            })
            .collect();
        Columns { roots }
    });
    cx.run_until_parked();
    let bounds = |column: usize, block: usize, cx: &mut VisualTestContext| {
        texts[column][block].read_with(cx, |text, _| text.bounds())
    };
    let start = bounds(1, 0, cx).origin + point(px(1.), px(10.));
    let inside = bounds(1, 2, cx);
    let neighbor = bounds(2, 2, cx);
    for end in [
        point(inside.right() - px(1.), inside.top() + px(10.)),
        point(neighbor.right() - px(1.), neighbor.top() + px(10.)),
        point(px(900.), px(400.)),
        point(px(-20.), px(400.)),
    ] {
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let copied = cx.update(|window, cx| TextSelection::selected_text(window, cx));
        assert!(copied.contains("CENTER first block"), "{copied:?}");
        assert!(
            copied.contains("CENTER middle block"),
            "end {end:?}: {copied:?}"
        );
        assert!(
            copied.contains("CENTER second block"),
            "end {end:?}: {copied:?}"
        );
        assert!(
            !copied.contains("LEFT") && !copied.contains("RIGHT"),
            "{copied:?}"
        );
        if end.y == px(400.) {
            assert!(copied.contains("CENTER plain text"), "{copied:?}");
        }
        cx.simulate_mouse_move(neighbor.center(), None, Modifiers::default());
        assert_eq!(
            cx.update(|window, cx| TextSelection::selected_text(window, cx)),
            copied
        );
    }
}


#[gpui::test]
fn mod_copies_share_code_without_sharing_props_state_or_lifetime(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("main.js"),
        r#"
import { View, div } from 'gpui-kit';
import { props, mark, next } from 'copy';
const evaluation = mark();
const row = globalThis.__template(value => div().child(value));
export default class Panel extends View {
  init(_, cx) {
    if (props() === 'bad') throw Error('bad props');
    this.count = 0;
    this.count++;
    this.async = 'waiting';
    cx.spawn(async cx => { await next(); this.async = props(); cx.notify(); });
  }
  render() { return row(props() + ':' + this.count + ':' + evaluation + ':' + this.async); }
}
"#,
    )
    .unwrap();
    let marks = Rc::new(Cell::new(0));
    let policy = |name: &'static str| {
        let marks = marks.clone();
        Policy::new()
            .with_host_module(
                HostModule::new("copy")
                    .function("props", move |_| Ok(name.into()))
                    .function("mark", move |_| {
                        marks.set(marks.get() + 1);
                        Ok((marks.get() as f64).into())
                    })
                    .async_function("next", |_| Ok(std::future::ready(Ok(HostValue::Null)))),
            )
            .unwrap()
    };
    let runtime = staged.runtime();
    let window = cx.add_window(|_, _| Empty);
    let (first, mut second) = window
        .update(cx, |_, window, cx| {
            let mut first =
                DescriptionSession::load(runtime.clone(), &root, policy("A"), window, cx).unwrap();
            let mut second =
                DescriptionSession::load(runtime.clone(), &root, policy("B"), window, cx).unwrap();
            assert!(first.describe(window, cx).unwrap().contains("A:1:1"));
            assert!(second.describe(window, cx).unwrap().contains("B:1:1"));
            assert!(
                DescriptionSession::load(runtime.clone(), &root, policy("bad"), window, cx)
                    .is_err()
            );
            (first, second)
        })
        .unwrap();
    cx.run_until_parked();
    drop(first);
    cx.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            let tree = second.describe(window, cx).unwrap();
            assert!(tree.contains("B:1:1:B"), "{tree}");
        })
        .unwrap();
    drop(second);
    cx.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            let mut reopened =
                DescriptionSession::load(runtime.clone(), &root, policy("C"), window, cx).unwrap();
            assert!(reopened.describe(window, cx).unwrap().contains("C:1:1"));
        })
        .unwrap();
    assert_eq!(
        marks.get(),
        1,
        "reopening and failed init must reuse evaluated code"
    );
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn mod_code_revisions_share_successes_and_failures_without_poisoning_old_copies(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("main.js"),
        r#"
import { View, div } from 'gpui-kit';
import { version } from './part.js';
export default class Panel extends View { render() { return div().child('version:' + version); } }
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("part.js"),
        "import { mark } from 'copy'; mark(); export const version = 1;",
    )
    .unwrap();
    let marks = Rc::new(Cell::new(0));
    let policy = || {
        let marks = marks.clone();
        Policy::new()
            .with_host_module(HostModule::new("copy").function("mark", move |_| {
                marks.set(marks.get() + 1);
                Ok(HostValue::Null)
            }))
            .unwrap()
    };
    let runtime = staged.runtime();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let mut old = DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).unwrap();
        for version in [2, 3] {
            std::fs::write(root.join("part.js"), format!("import {{ mark }} from 'copy'; mark(); export const version = {version};{}", " ".repeat(version))).unwrap();
            for _ in 0..20 {
                let mut new = DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).unwrap();
                assert!(new.describe(window, cx).unwrap().contains(&format!("version:{version}")));
            }
        }
        assert_eq!(marks.get(), 3);
        std::fs::write(root.join("part.js"), "import { mark } from 'copy'; mark(); throw Error('broken save'); export const version = 4;").unwrap();
        for _ in 0..20 {
            assert!(DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).is_err());
        }
        assert_eq!(marks.get(), 4, "a failed revision evaluates once, not on every open");
        assert!(old.describe(window, cx).unwrap().contains("version:1"));
        std::fs::write(root.join("part.js"), "import { mark } from 'copy'; mark(); export const version = 5;").unwrap();
        let mut fixed = DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).unwrap();
        assert!(fixed.describe(window, cx).unwrap().contains("version:5"));
        assert_eq!(marks.get(), 5);
        assert!(DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx).is_err(),
            "an ungranted host module must not reuse another policy's linked class");
    }).unwrap();
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn mod_host_imports_keep_sync_async_and_missing_export_surfaces_distinct(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("main.js"),
        r#"
import { View, div } from 'gpui-kit';
import { value } from 'copy';
export default class Panel extends View {
  init() { this.kind = typeof value(); }
  render() { return div().child('kind:' + this.kind); }
}
"#,
    )
    .unwrap();
    let runtime = staged.runtime();
    let window = cx.add_window(|_, _| Empty);
    window
        .update(cx, |_, window, cx| {
            let sync = HostModule::new("copy").function("value", |_| Ok(HostValue::Number(1.0)));
            let mut a = DescriptionSession::load(
                runtime.clone(),
                &root,
                Policy::new().with_host_module(sync).unwrap(),
                window,
                cx,
            )
            .unwrap();
            assert!(a.describe(window, cx).unwrap().contains("kind:number"));
            let asynchronous = HostModule::new("copy")
                .async_function("value", |_| Ok(std::future::ready(Ok(HostValue::Null))));
            let mut b = DescriptionSession::load(
                runtime.clone(),
                &root,
                Policy::new().with_host_module(asynchronous).unwrap(),
                window,
                cx,
            )
            .unwrap();
            assert!(b.describe(window, cx).unwrap().contains("kind:object"));
            let missing = HostModule::new("copy").function("other", |_| Ok(HostValue::Null));
            assert!(
                DescriptionSession::load(
                    runtime.clone(),
                    &root,
                    Policy::new().with_host_module(missing).unwrap(),
                    window,
                    cx
                )
                .is_err()
            );
            assert!(a.describe(window, cx).unwrap().contains("kind:number"));
        })
        .unwrap();
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}


#[gpui::test]
fn shipped_initial_descriptions(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let start = Instant::now();
    let staged = Staged::new();
    let entries = staged.entries();
    let mut count = 0;
    for entry in &entries {
        for populated in [false, true] {
            describe(
                cx,
                &staged,
                entry,
                populated,
                props(),
                updates("current", "current"),
                None,
            )
            .unwrap_or_else(|e| {
                panic!(
                    "{entry}/{}: {e:#}",
                    if populated { "populated" } else { "empty" }
                )
            });
            count += 1;
        }
    }
    eprintln!(
        "{count} initial-description cases ({} entries, each twice): {:?}",
        entries.len(),
        start.elapsed()
    );
}

#[gpui::test]
fn sessions_panel_and_context_menu_describe_cleanly(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tree = describe(
        cx,
        &staged,
        "mods/sessions",
        true,
        props(),
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(tree.contains("sessions-list"), "{tree}");
    assert!(tree.contains("sessions-transcript"), "{tree}");

    let mut menu_props = props();
    menu_props["tab"] = json!("session");
    menu_props["target"] = json!({
        "sessionId": "sess-1",
        "title": "Fix CLI layout",
        "agent": "claude",
        "resumeCommand": "claude --dangerously-skip-permissions --resume sess-1"
    });
    let menu_tree = describe(
        cx,
        &staged,
        "mods/menu",
        true,
        menu_props,
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(
        menu_tree.contains("Resume session"),
        "session context menu must include Resume session: {menu_tree}"
    );
    assert!(
        menu_tree.contains("Copy resume command (full access)"),
        "{menu_tree}"
    );
    assert!(menu_tree.contains("Copy session ID"), "{menu_tree}");
}

#[gpui::test]
fn cron_panel_renders_jobs_runs_and_create_form_cleanly(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(
            "this.jobs = [{ id: 'c1234567', name: 'Morning CI Brief', kind: 'acp', agent: 'claude', \
             model: 'claude-opus-4-7', effort: 'high', \
             state: 'scheduled', enabled: true, running: false, schedule: { kind: 'cron', display: '每个工作日早上9点', expr: '0 9 * * 1-5' }, \
             next_run_at: '2026-12-01T09:00:00+08:00', last_status: 'completed', prompt: 'Summarize CI' }]; \
             this.selectedJobId = 'c1234567'; \
             this.runs = [{ run_id: 'r1111111', job_id: 'c1234567', status: 'completed', trigger: 'scheduled', \
             target: 'a1', started_at: '2026-11-30T09:00:00+08:00', duration_ms: 4200, output_preview: 'All green' }]; \
             this.selectedRunId = 'r1111111'; \
             this.outputContent = '# Scheduled Run\\nAll checks passed';",
        ),
    )
    .unwrap();
    assert!(tree.contains("cron-panel"), "{tree}");
    assert!(tree.contains("Morning CI Brief"), "{tree}");
    assert!(tree.contains("CLI:claude"), "{tree}");
    assert!(tree.contains("claude-opus-4-7"), "{tree}");
    assert!(tree.contains("0 9 * * 1-5"), "{tree}");
    assert!(tree.contains("cron-runs-pane"), "{tree}");
    assert!(tree.contains("cron-output-viewer"), "{tree}");

    let form_tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(
            "this.formOpen = true; \
             this.agentInput.set_value('zcode'); \
             this.formAgent = 'zcode'; \
             this.selectModel('GLM-5-Turbo'); \
             this.modelPickerOpen = true; \
             this.scheduleInput.set_value('每个工作日早上9点'); \
             this.promptInput.set_value('检查构建状态');",
        ),
    )
    .unwrap();
    assert!(form_tree.contains("cron-form"), "{form_tree}");
    assert!(!form_tree.contains("cron-kind-acp"), "ACP option must be removed: {form_tree}");
    assert!(form_tree.contains("cron-kind-cli"), "{form_tree}");
    assert!(form_tree.contains("cron-model-toggle"), "{form_tree}");
    assert!(form_tree.contains("cron-model-dropdown"), "{form_tree}");
    assert!(form_tree.contains("GLM-5-Turbo"), "{form_tree}");
    // Per-model reasoning efforts for GLM-5-Turbo: disabled & enabled (plus default)
    assert!(form_tree.contains("cron-eff-default"), "{form_tree}");
    assert!(form_tree.contains("cron-eff-disabled"), "{form_tree}");
    assert!(form_tree.contains("cron-eff-enabled"), "{form_tree}");
    // Two-column schedule editor (Parsed Rule + Natural Language input), guide, preview, and AI optimize buttons
    assert!(form_tree.contains("cron-schedule-columns"), "{form_tree}");
    assert!(form_tree.contains("cron-schedule-rule-col"), "{form_tree}");
    assert!(form_tree.contains("cron-schedule-rule-box"), "{form_tree}");
    assert!(form_tree.contains("cron-schedule-input-col"), "{form_tree}");
    assert!(form_tree.contains("0 9 * * 1-5"), "{form_tree}");
    assert!(form_tree.contains("cron-schedule-guide"), "{form_tree}");
    assert!(form_tree.contains("cron-schedule-preview"), "{form_tree}");
    assert!(form_tree.contains("cron-schedule-optimize"), "{form_tree}");
    assert!(form_tree.contains("cron-prompt-optimize"), "{form_tree}");
    // Supported agy preset appears in default cron chips
    assert!(form_tree.contains("cron-agent-agy"), "{form_tree}");
}

#[gpui::test]
fn cron_panel_groups_jobs_by_workspace_and_folds_groups(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The populated fixture has spaces s1=/fixture/project ("Local") and s2=/remote/project ("Remote").
    let jobs_setup = "this.jobs = [ \
        { id: 'c1111111', name: 'Local build check', kind: 'acp', agent: 'claude', state: 'scheduled', enabled: true, running: false, \
         schedule: { kind: 'cron', display: '9am', expr: '0 9 * * *' }, cwd: '/fixture/project' }, \
        { id: 'c2222222', name: 'Orphan tool task', kind: 'cli', argv: ['make'], state: 'scheduled', enabled: true, running: false, \
         schedule: { kind: 'cron', display: 'hourly', expr: '0 * * * *' }, cwd: '/opt/tools' }, \
        { id: 'c3333333', name: 'No workspace task', kind: 'acp', agent: 'codex', state: 'scheduled', enabled: true, running: false, \
         schedule: { kind: 'manual' } }];";
    let tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(jobs_setup),
    )
    .unwrap();
    // Workspace groups render for the open space, the standalone cwd, and unassigned jobs.
    assert!(tree.contains("cron-ws-group-s1"), "{tree}");
    assert!(tree.contains("cron-ws-body-s1"), "{tree}");
    assert!(tree.contains("cron-ws-group-opt-tools"), "{tree}");
    assert!(tree.contains("cron-ws-body-opt-tools"), "{tree}");
    assert!(tree.contains("cron-ws-group-unassigned"), "{tree}");
    assert!(tree.contains("Local"), "open space group keeps its name: {tree}");
    assert!(tree.contains("tools"), "cwd group is labeled by folder basename: {tree}");
    assert!(tree.contains("cron-job-c1111111"), "{tree}");
    assert!(tree.contains("cron-job-c2222222"), "{tree}");
    assert!(tree.contains("cron-job-c3333333"), "{tree}");
    assert!(tree.contains("chevron-down.svg"), "expanded groups point down: {tree}");

    // Folding one group hides only its body and jobs; other groups stay expanded.
    let folded_tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(&format!(
            "{jobs_setup} this.foldedGroups = new Set(['sp:s1']);"
        )),
    )
    .unwrap();
    assert!(folded_tree.contains("cron-ws-group-s1"), "folded group keeps its header: {folded_tree}");
    assert!(!folded_tree.contains("cron-ws-body-s1"), "folded group hides its body: {folded_tree}");
    assert!(!folded_tree.contains("cron-job-c1111111"), "folded group hides its job rows: {folded_tree}");
    assert!(folded_tree.contains("chevron-right.svg"), "folded group points right: {folded_tree}");
    assert!(folded_tree.contains("cron-ws-body-opt-tools"), "other groups stay expanded: {folded_tree}");
    assert!(folded_tree.contains("cron-ws-body-unassigned"), "unassigned group stays expanded: {folded_tree}");
    assert!(folded_tree.contains("cron-job-c2222222"), "{folded_tree}");
}

#[gpui::test]
fn cron_panel_optimizes_schedule_and_prompt_and_submits_model_and_effort(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref as _;
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));
    let values = fixture(true, props(), updates("current", "current"));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-cron-ai.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(values, calls.clone()))
            .unwrap(),
    );
    let runtime = staged.runtime();
    let root = staged.wrapper(
        "mods/cron",
        "this.formOpen = true; \
         this.selectAgentPreset('claude'); \
         this.selectModel('claude-opus-4-7'); \
         this.formEffort = 'high'; \
         this.scheduleInput.set_value('工作日白天每隔两小时'); \
         this.promptInput.set_value('看看构建有没有挂'); \
         cx.spawn(async (acx) => { \
           await this.optimizeSchedule(acx); \
           await this.optimizePrompt(acx); \
           await this.performSubmit(); \
           this.formOpen = true; \
           acx.notify(); \
         });",
    );
    let win = cx.add_window(|window, cx| RootedView(runtime.try_load(&root, window, cx).unwrap()));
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
    let effects = calls.borrow().effects.clone();
    let opt_sched = effects.iter().find(|(k, _)| k == "h2.cron.optimize-schedule");
    assert!(opt_sched.is_some(), "expected cron optimize-schedule call, got {effects:?}");
    let opt_sched_args = opt_sched.unwrap().1[0].to_string();
    assert!(
        opt_sched_args.find("\"--json\"").unwrap_or(usize::MAX)
            < opt_sched_args.find("\"--\"").unwrap_or(0),
        "--json must precede `--` separator: {opt_sched_args}"
    );
    let opt_prompt = effects.iter().find(|(k, _)| k == "h2.polish");
    assert!(opt_prompt.is_some(), "expected ai polish-prompt call, got {effects:?}");
    let created = effects
        .iter()
        .find(|(k, _)| k == "h2.cron.create")
        .expect("expected cron create call");
    let create_args = created.1[0].to_string();
    assert!(create_args.contains("\"--model\",\"claude-opus-4-7\""), "{create_args}");
    assert!(create_args.contains("\"--effort\",\"high\""), "{create_args}");
    assert!(create_args.contains("每个工作日 09:00-18:00 每2小时"), "{create_args}");
    assert!(create_args.contains("Polished prompt with clear constraints"), "{create_args}");
    assert!(tree.contains("cron-form"), "{tree}");
    assert!(!tree.contains("spinner.svg"), "AI optimize spinner should stop: {tree}");
    visual.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

#[gpui::test]
fn cron_panel_run_history_delete_and_recycle_bin_lifecycle(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref as _;
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1) Active view renders delete button on finished run, Clear button, Recycle bin button, and output viewer delete button.
    let active_tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(
            "this.selectedJobId = 'c1234567'; \
             this.trashedCount = 2; \
             this.runs = [ \
               { run_id: 'r0000000', job_id: 'c1234567', status: 'running', trigger: 'manual', started_at: '2026-12-01T10:00:00+08:00' }, \
               { run_id: 'r1111111', job_id: 'c1234567', status: 'completed', trigger: 'scheduled', target: 'a1', started_at: '2026-11-30T09:00:00+08:00', duration_ms: 4200, output_preview: 'All green' } \
             ]; \
             this.selectedRunId = 'r1111111'; \
             this.outputContent = '# Archived Run\\nAll checks passed';",
        ),
    )
    .unwrap();
    assert!(active_tree.contains("cron-runs-recycle"), "{active_tree}");
    assert!(active_tree.contains("cron-runs-clear"), "{active_tree}");
    assert!(active_tree.contains("cron-run-trash-r1111111"), "{active_tree}");
    assert!(!active_tree.contains("cron-run-trash-r0000000"), "{active_tree}");
    assert!(active_tree.contains("cron-output-trash"), "{active_tree}");

    // 1b) Open edit/create form sits inside a 3-panel vertical resizable split (`cron-split-with-form`)
    //     and job list displays structured rule & next-run rows (`cron-job-rule-*`, `cron-job-next-*`).
    let form_split_tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(
            "this.formOpen = true; \
             this.jobs = [{ id: 'c1234567', name: 'Weekday Brief', kind: 'acp', agent: 'claude', \
             state: 'scheduled', enabled: true, running: false, \
             schedule: { kind: 'cron', display: '0 9 * * 1-5', expr: '0 9 * * 1-5' }, \
             next_run_at: '2026-12-02T09:00:00+08:00', next_run_at_ms: 1796173200000 }];",
        ),
    )
    .unwrap();
    assert!(form_split_tree.contains("cron-split-with-form"), "{form_split_tree}");
    assert!(form_split_tree.contains("cron-form"), "{form_split_tree}");
    assert!(form_split_tree.contains("cron-job-rule-c1234567"), "{form_split_tree}");
    assert!(form_split_tree.contains("cron-job-next-c1234567"), "{form_split_tree}");

    // 2) Recycle bin view renders trashed runs, restore/purge controls, empty button, and archived output viewer.
    let trash_tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(
            "this.selectedJobId = 'c1234567'; \
             this.runsViewMode = 'trash'; \
             this.trashedCount = 1; \
             this.trashedRuns = [{ run_id: 'r1111111', job_id: 'c1234567', status: 'completed', trigger: 'scheduled', \
             target: 'a1', started_at: '2026-11-30T09:00:00+08:00', duration_ms: 4200, output_preview: 'All green', trashed_at_ms: Date.now() - 60000 }]; \
             this.selectedRunId = 'r1111111'; \
             this.outputContent = '# Trashed Run Output\\nStill inspectable';",
        ),
    )
    .unwrap();
    assert!(trash_tree.contains("cron-runs-back"), "{trash_tree}");
    assert!(trash_tree.contains("cron-trash-row-r1111111"), "{trash_tree}");
    assert!(trash_tree.contains("cron-trash-restore-r1111111"), "{trash_tree}");
    assert!(trash_tree.contains("cron-trash-purge-r1111111"), "{trash_tree}");
    assert!(trash_tree.contains("cron-trash-restore-all"), "{trash_tree}");
    assert!(trash_tree.contains("cron-trash-empty"), "{trash_tree}");
    assert!(trash_tree.contains("cron-output-restore"), "{trash_tree}");
    assert!(trash_tree.contains("cron-output-purge"), "{trash_tree}");

    // 3) Interactive trash -> restore -> purge -> empty-trash dispatch exact h2 CLI commands.
    let calls = Rc::new(RefCell::new(Calls::default()));
    let values = fixture(true, props(), updates("current", "current"));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-cron-trash.json"))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(module(values, calls.clone()))
            .unwrap(),
    );
    let runtime = staged.runtime();
    let root = staged.wrapper(
        "mods/cron",
        "this.selectedJobId = 'c1234567'; \
         const r1 = { run_id: 'r1111111', job_id: 'c1234567', status: 'completed' }; \
         this.runs = [r1]; \
         cx.spawn(async (acx) => { \
           await this.performTrashRun(r1, acx); \
           this.trashedRuns = [r1]; \
           await this.performRestoreRun(r1, acx); \
           this.trashedRuns = [r1]; \
           await this.performPurgeRun(r1, acx); \
           this.trashedRuns = [r1]; \
           await this.performEmptyRunsTrash(acx); \
           acx.notify(); \
         });",
    );
    let win = cx.add_window(|window, cx| RootedView(runtime.try_load(&root, window, cx).unwrap()));
    let mut visual = VisualTestContext::from_window(*win.deref(), cx);
    visual.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    let effects = calls.borrow().effects.clone();
    assert!(effects.iter().any(|(k, _)| k == "h2.cron.run-trash"), "missing run-trash: {effects:?}");
    assert!(effects.iter().any(|(k, _)| k == "h2.cron.run-restore"), "missing run-restore: {effects:?}");
    assert!(effects.iter().any(|(k, _)| k == "h2.cron.run-purge"), "missing run-purge: {effects:?}");
    assert!(effects.iter().any(|(k, _)| k == "h2.cron.runs-empty-trash"), "missing runs-empty-trash: {effects:?}");
    visual.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

#[gpui::test]
fn cron_panel_run_output_sanitizes_block_artifacts_uses_markdown_and_collapses(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1) Expanded run renders TextView.markdown with block-art/ANSI stripped, has Collapse button, and no duplicate Scrollbar overlay.
    let expanded_tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(
            "this.selectedJobId = 'c1234567'; \
             this.runs = [{ run_id: 'r1111111', job_id: 'c1234567', status: 'completed', trigger: 'manual', \
             started_at: '2026-12-03T10:00:00+08:00', output_path: '/tmp/r1111111.md', \
             output_preview: '▐▛███▜▌ ▝▜█████▛▘ Clean preview text' }]; \
             this.selectedRunId = 'r1111111'; \
             this.runOutputCollapsed = false; \
             this.outputContent = '# Task Run\\n\\n▐▛███▜▌ Claude\\n████████\\nAll checks passed';",
        ),
    )
    .unwrap();
    assert!(expanded_tree.contains("cron-output-viewer"), "{expanded_tree}");
    assert!(expanded_tree.contains("cron-output-collapse"), "{expanded_tree}");
    assert!(expanded_tree.contains("cron-output-md-r1111111"), "{expanded_tree}");
    assert!(expanded_tree.contains("Clean preview text"), "{expanded_tree}");
    assert!(expanded_tree.contains("All checks passed"), "{expanded_tree}");
    assert!(!expanded_tree.contains('█'), "block-art glyph must be stripped: {expanded_tree}");
    assert!(!expanded_tree.contains('▛'), "block-art glyph must be stripped: {expanded_tree}");
    assert!(!expanded_tree.contains("Scrollbar \"cron-runs-scroll\""), "duplicate Scrollbar must be removed: {expanded_tree}");

    // 2) Calling collapseRunOutput() hides the output viewer cleanly.
    let collapsed_tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(
            "this.selectedJobId = 'c1234567'; \
             this.runs = [{ run_id: 'r1111111', job_id: 'c1234567', status: 'completed', trigger: 'manual', \
             started_at: '2026-12-03T10:00:00+08:00', output_path: '/tmp/r1111111.md', \
             output_preview: 'Clean preview text' }]; \
             this.selectedRunId = 'r1111111'; \
             this.runOutputCollapsed = false; \
             this.outputContent = '# Task Run\\nAll checks passed'; \
             this.collapseRunOutput(cx);",
        ),
    )
    .unwrap();
    assert!(collapsed_tree.contains("cron-run-row-r1111111"), "{collapsed_tree}");
    assert!(!collapsed_tree.contains("cron-output-viewer"), "output viewer should stay collapsed: {collapsed_tree}");
}

#[gpui::test]
fn cron_panel_run_history_jumps_to_existing_agent_only(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    use std::ops::Deref as _;
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1) Rendered tree: the run targeting the live `t1` gets a clickable badge and an
    //    output-viewer jump button; the run targeting the missing `a999` stays plain text.
    let tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(
            "this.selectedJobId = 'c1234567'; \
             this.runs = [ \
               { run_id: 'r_live', job_id: 'c1234567', status: 'completed', trigger: 'scheduled', \
                 target: 't1', started_at: '2026-11-30T09:00:00+08:00', duration_ms: 4200, output_preview: 'All green' }, \
               { run_id: 'r_gone', job_id: 'c1234567', status: 'completed', trigger: 'manual', \
                 target: 'a999', started_at: '2026-11-29T09:00:00+08:00', output_preview: 'Old run' } \
             ]; \
             this.selectedRunId = 'r_live'; \
             this.runOutputCollapsed = false; \
             this.outputContent = '# Live Run Output\\nAll checks passed';",
        ),
    )
    .unwrap();
    assert!(tree.contains("cron-run-target-r_live"), "{tree}");
    assert!(tree.contains("cron-output-focus-agent"), "{tree}");
    assert!(tree.contains("t1 ↗"), "{tree}");
    assert!(!tree.contains("cron-run-target-r_gone"), "{tree}");
    assert!(tree.contains("[a999]"), "gone target stays plain text: {tree}");

    // 2) focusRunTarget dispatches agent.focus for the existing target (validated against
    //    commands::validate_args) and produces no run effect for the missing one.
    let calls = Rc::new(RefCell::new(Calls::default()));
    let values = fixture(true, props(), updates("current", "current"));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-cron-jump.json"))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(module(values, calls.clone()))
            .unwrap(),
    );
    let runtime = staged.runtime();
    let root = staged.wrapper(
        "mods/cron",
        "this.selectedJobId = 'c1234567'; \
         this.runs = [ \
           { run_id: 'r_live', job_id: 'c1234567', status: 'completed', trigger: 'scheduled', target: 't1', started_at: '2026-11-30T09:00:00+08:00' }, \
           { run_id: 'r_gone', job_id: 'c1234567', status: 'completed', trigger: 'manual', target: 'a999', started_at: '2026-11-29T09:00:00+08:00' } \
         ]; \
         cx.spawn(async (acx) => { \
           this.focusRunTarget(this.runs[0]); \
           this.focusRunTarget(this.runs[1]); \
           acx.notify(); \
         });",
    );
    let win = cx.add_window(|window, cx| RootedView(runtime.try_load(&root, window, cx).unwrap()));
    let mut visual = VisualTestContext::from_window(*win.deref(), cx);
    visual.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    let effects = calls.borrow().effects.clone();
    let run_effects: Vec<_> = effects.iter().filter(|(k, _)| k == "run").collect();
    assert_eq!(run_effects.len(), 1, "only the live target may jump: {effects:?}");
    assert_eq!(
        run_effects[0].1,
        vec![json!("agent.focus"), json!({ "terminal": "t1" })]
    );
    visual.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

#[gpui::test]
fn cron_panel_renders_multi_device_filter_bar_and_form_device_picker(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let tree = describe(
        cx,
        &staged,
        "mods/cron",
        true,
        props(),
        updates("current", "current"),
        Some(
            "this.machineStatuses = [ \
               { name: null, online: true, scheduler_running: true, job_count: 1, running_count: 0 }, \
               { name: 'ubuntu-wsl', online: true, scheduler_running: true, job_count: 1, running_count: 0 }, \
               { name: 'devbox', online: false, scheduler_running: false, job_count: 0, running_count: 0, error: 'offline' } \
             ]; \
             this.jobs = [ \
               { id: 'c_loc', seq: 1, name: 'Local Check', kind: 'acp', agent: 'claude', state: 'scheduled', enabled: true, running: false, \
                 cwd: '/fixture/project', schedule: { kind: 'manual', display: '手动执行' } }, \
               { id: 'c_wsl', seq: 1, name: 'WSL Build', machine: 'ubuntu-wsl', kind: 'cli', agent: 'codex', state: 'scheduled', enabled: true, running: false, \
                 cwd: '/fixture/project', schedule: { kind: 'cron', display: '每天早上9点', expr: '0 9 * * *' } } \
             ]; \
             this.openEditForm(this.jobs[0], cx); \
             this.selectFormDevice('ubuntu-wsl', cx);",
        ),
    )
    .unwrap();

    assert!(tree.contains("cron-device-filter-bar"), "{tree}");
    assert!(tree.contains("cron-dev-filter-all"), "{tree}");
    assert!(tree.contains("cron-dev-filter-local"), "{tree}");
    assert!(tree.contains("cron-dev-filter-ubuntu-wsl"), "{tree}");
    assert!(tree.contains("cron-dev-filter-devbox"), "{tree}");
    assert!(tree.contains("cron-form-device-section"), "{tree}");
    assert!(tree.contains("cron-form-dev-local"), "{tree}");
    assert!(tree.contains("cron-form-dev-ubuntu-wsl"), "{tree}");
    assert!(tree.contains("cron-form-migrate-notice"), "{tree}");
    // Same cwd on local and ubuntu-wsl must split into two separate workspace groups.
    assert!(tree.contains("cron-ws-group-s1"), "{tree}");
    assert!(tree.contains("cron-ws-group-ubuntu-wsl-fixture-project"), "{tree}");
}

/// A mod's localStorage write lands on the executor; one that lands after the
/// staged folder's drop recreates it, and the folder outlives the test.
#[gpui::test]
fn a_described_mod_leaves_no_folder_behind(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let path = staged.0.clone();
    describe(
        cx,
        &staged,
        "mods/agents",
        true,
        props(),
        updates("current", "current"),
        None,
    )
    .unwrap();
    drop(staged);
    cx.run_until_parked();
    assert!(
        !path.exists(),
        "left behind: {:?}",
        std::fs::read_dir(&path).map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>())
    );
}

