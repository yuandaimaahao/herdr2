use super::*;

#[test]
fn acp_launch_failure_notifies_user_when_login_is_required() {
    let cursor_rec = serde_json::json!({
        "agent": "cursor",
        "reason": "spawn_failed",
        "cwd": r"D:\Users\zhihao.zou",
    });
    let cursor_err = "ACP session/new failed: Authentication required: Authentication required. Please run 'agent login' first, then call authenticate() with methodId 'cursor_login'. (code -32000)";
    let cursor_zh = crate::window::acp_launch_failure_toast_spec(&cursor_rec, Some(cursor_err), true, false);
    assert_eq!(cursor_zh["notification"]["title"], "Cursor 需要先登录");
    assert!(cursor_zh["notification"]["body"].as_str().unwrap().contains("cursor-agent login"));
    assert_eq!(cursor_zh["notification"]["buttonAction"]["args"]["argv"], serde_json::json!(["cursor-agent", "login"]));
    let cursor_en = crate::window::acp_launch_failure_toast_spec(&cursor_rec, Some(cursor_err), false, false);
    assert_eq!(cursor_en["notification"]["title"], "Cursor login required");

    let grok_rec = serde_json::json!({
        "agent": "grok",
        "reason": "spawn_failed",
        "cwd": r"D:\Users\zhihao.zou",
    });
    let auth_err = "ACP session/new failed: Authentication required. Please run 'grok login' first. (code -32000)";

    let zh = crate::window::acp_launch_failure_toast_spec(&grok_rec, Some(auth_err), true, false);
    assert_eq!(zh["notification"]["title"], "Grok 需要先登录");
    assert_eq!(zh["notification"]["level"], "warning");
    assert!(zh["notification"]["body"].as_str().unwrap().contains("grok login"));
    assert_eq!(zh["notification"]["actionLabel"], "打开终端登录");
    assert_eq!(zh["notification"]["buttonAction"]["name"], "tab.new");
    assert_eq!(zh["notification"]["buttonAction"]["args"]["argv"], serde_json::json!(["grok", "login"]));
    assert_eq!(zh["notification"]["buttonAction"]["args"]["folder"], r"D:\Users\zhihao.zou");

    let en = crate::window::acp_launch_failure_toast_spec(&grok_rec, Some(auth_err), false, false);
    assert_eq!(en["notification"]["title"], "Grok login required");
    assert_eq!(en["notification"]["actionLabel"], "Sign in");

    let remote = crate::window::acp_launch_failure_toast_spec(&grok_rec, Some(auth_err), true, true);
    assert!(remote["notification"].get("buttonAction").is_none());

    let generic = crate::window::acp_launch_failure_toast_spec(
        &serde_json::json!({"agent": "codex", "reason": "spawn_failed"}),
        Some("ACP handshake timed out after 90s"),
        true,
        false,
    );
    assert_eq!(generic["notification"]["title"], "Codex ACP 启动失败");
    assert_eq!(generic["notification"]["level"], "error");
    assert!(generic["notification"]["body"].as_str().unwrap().contains("timed out"));

    let read = serde_json::json!({
        "entries": [
            { "kind": "error", "turn": 0, "message": auth_err }
        ]
    });
    assert_eq!(crate::window::extract_acp_error_message(&read).as_deref(), Some(auth_err));

    let claude_rec = serde_json::json!({
        "agent": "claude",
        "reason": "spawn_failed",
        "cwd": r"D:\Users\zhihao.zou",
    });
    let claude_onboarding_err = "Authentication required: Claude CLI onboarding is incomplete. Please run 'claude' in a terminal to choose a theme and sign in first.";
    let claude_zh = crate::window::acp_launch_failure_toast_spec(&claude_rec, Some(claude_onboarding_err), true, false);
    assert_eq!(claude_zh["notification"]["title"], "Claude 需要先在 CLI 中完成登录");
    assert!(claude_zh["notification"]["body"].as_str().unwrap().contains("选择主题并完成登录"));
    assert_eq!(claude_zh["notification"]["actionLabel"], "打开 Claude CLI");
    assert_eq!(claude_zh["notification"]["buttonAction"]["args"]["argv"], serde_json::json!(["claude"]));
    let claude_en = crate::window::acp_launch_failure_toast_spec(&claude_rec, Some(claude_onboarding_err), false, false);
    assert_eq!(claude_en["notification"]["title"], "Claude CLI setup & login required");
    assert_eq!(claude_en["notification"]["actionLabel"], "Open Claude CLI");

    let pi_rec = serde_json::json!({
        "agent": "pi",
        "reason": "spawn_failed",
        "cwd": r"D:\Users\zhihao.zou",
    });
    let pi_err = "ACP session/new failed: Authentication required: Configure an API key or log in with an OAuth provider. (code -32000)";
    let pi_zh = crate::window::acp_launch_failure_toast_spec(&pi_rec, Some(pi_err), true, false);
    assert_eq!(pi_zh["notification"]["title"], "Pi 需要先登录");
    assert_eq!(pi_zh["notification"]["actionLabel"], "打开终端登录");
    assert_eq!(pi_zh["notification"]["buttonAction"]["args"]["argv"], serde_json::json!(["pi"]));
}

/// The split wrapper's own "cannot start" comes after the person's shell config, so a
/// slow config can't hide it. Its program's own exits keep the 2 s rule, even an exit 127
/// that prints the same words: only the wrapper knows its launch token.
#[cfg(unix)]
#[test]
fn a_split_that_cannot_start_its_program_fails_however_slow_the_shell() {
    use std::os::unix::process::CommandExt;
    let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
    let home = temp.join(format!("herdr-split-slow-test-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".config/fish")).unwrap();
    let rc = "case $- in *i*) [ -z \"$SLOW_RC\" ] || sleep 2.1;; esac\n";
    for file in [".bashrc", ".zshrc", ".profile", ".bash_profile", ".zprofile"] {
        std::fs::write(home.join(file), rc).unwrap();
    }
    std::fs::write(home.join(".config/fish/config.fish"), "if status is-interactive; and set -q SLOW_RC\nsleep 2.1\nend\n").unwrap();
    let token = "herdr-test-launch-token";
    // As the core records it: exit, start and end, argv, the last title the terminal set, labels.
    let run = |argv: Vec<String>, shell: &str, slow: bool| {
        let mut cmd = std::process::Command::new(&argv[0]);
        cmd.args(&argv[1..]).env_clear().env("HOME", &home).env("ZDOTDIR", &home).env("SHELL", shell)
            .env("PATH", "/usr/bin:/bin").env("TERM", "dumb").env("HERDR_LAUNCH", token).stdin(std::process::Stdio::null());
        if slow {
            cmd.env("SLOW_RC", "1");
        }
        unsafe extern "C" {
            fn setsid() -> std::ffi::c_int;
        }
        unsafe { cmd.pre_exec(|| if setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
        let start = std::time::Instant::now();
        let out = cmd.output().unwrap();
        let bytes = [out.stdout, out.stderr].concat();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let title = text.rsplit("\x1b]2;").next().filter(|_| text.contains("\x1b]2;")).and_then(|t| t.split('\x07').next()).unwrap_or_default().to_owned();
        let record = serde_json::json!({"reason":"exited", "exit_code":out.status.code(), "created_ms":0, "finished_ms":start.elapsed().as_millis() as u64,
            "argv":argv, "title":title, "labels":{"herdr.launch":token}});
        (record, text.replace(&format!("\x1b]2;{title}\x07"), ""))
    };
    let missing = vec!["no-such-prog".to_owned()];
    // Astra's case: `sh` starts, runs past 2 s, says the wrapper's words itself, exits 127.
    let own_127 = ["sh", "-c", "sleep 2.1; printf 'cannot start \"sh\": No such file or directory\\n'; exit 127"].map(String::from).to_vec();
    let shells = ["/bin/bash", "/bin/zsh", "/usr/bin/fish"].into_iter().filter(|s| std::path::Path::new(s).exists());
    let wrapped = |cmd: &Vec<String>| shells.clone().flat_map(|sh| [(sh, crate::window::unix_agent_argv(sh.into(), cmd.clone(), false, false)), (sh, crate::remote_shell::exec(cmd.clone()))]).collect::<Vec<_>>();
    std::thread::scope(|s| {
        let mut checks = vec![];
        for (sh, argv) in wrapped(&missing) {
            checks.push(s.spawn(move || {
                let (record, output) = run(argv.clone(), sh, true);
                assert!(record["finished_ms"].as_u64().unwrap() > 2000, "{argv:?}: {record}");
                let toast = crate::window::launch_failure(&record, || output.clone());
                assert!(toast.as_deref().is_some_and(|t| t.starts_with("Exit code 127\n") && t.contains("\ncannot start \"no-such-prog\": No such file or directory")), "{argv:?}: {toast:?} {record} {output:?}");
            }));
        }
        for (sh, argv) in wrapped(&own_127) {
            checks.push(s.spawn(move || {
                let (record, output) = run(argv.clone(), sh, false);
                assert_eq!(record["exit_code"], 127, "{argv:?}: {output:?}");
                assert!(output.contains("cannot start \"sh\": No such file or directory"), "{argv:?}: {output:?}");
                assert!(record["finished_ms"].as_u64().unwrap() > 2000, "{argv:?}: {record}");
                assert_eq!(crate::window::launch_failure(&record, || output.clone()), None, "{argv:?}: {record} {output:?}");
            }));
        }
        // The program never sees the token, so it can't say it by accident.
        for (sh, argv) in wrapped(&vec!["env".to_owned()]) {
            checks.push(s.spawn(move || {
                let (record, output) = run(argv.clone(), sh, false);
                assert_eq!(record["exit_code"], 0, "{argv:?}: {output:?}");
                assert!(output.contains("SHELL=") && !output.contains(token), "{argv:?}: {output:?}");
            }));
        }
        for check in checks {
            check.join().unwrap();
        }
    });
    // A late exit with the wrapper's token in the title but another code keeps the 2 s rule.
    let record = serde_json::json!({"reason":"exited", "exit_code":7, "created_ms":0, "finished_ms":9000, "title":token, "labels":{"herdr.launch":token}});
    assert!(crate::window::launch_failure(&record, || "cannot start \"x\": No such file or directory\n".into()).is_none());
    std::fs::remove_dir_all(&home).unwrap();
}

#[gpui::test]
fn traffic_light_dividers_start_below_the_toolbar(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};
    let mut layout: crate::layout::Node = serde_json::from_str(include_str!("../../../defaults/layouts/main.json")).unwrap();
    let context = cx.add_empty_window();
    for (macos, titlebar, width, zoom, expected) in [
        (true, crate::layout::Titlebar::Layout, 44.0, 1.0, 42.0),
        (true, crate::layout::Titlebar::Layout, 90.0, 0.75, 42.0),
        (true, crate::layout::Titlebar::Layout, 60.0, 1.5, 0.0),
        (true, crate::layout::Titlebar::Layout, 60.0, 1.0, 42.0),
        (true, crate::layout::Titlebar::Layout, 76.0, 1.0, 42.0),
        (true, crate::layout::Titlebar::Layout, 268.0, 1.0, 0.0),
        (false, crate::layout::Titlebar::Layout, 44.0, 1.0, 0.0),
        (true, crate::layout::Titlebar::System, 44.0, 1.0, 0.0),
    ] {
        layout.titlebar = Some(titlebar);
        layout.children_mut().unwrap()[0].size = Some(crate::layout::Size::Px { px: width });
        let top = crate::window::traffic_light_divider_inset(&layout, crate::layout::Axis::Row, 0, macos, zoom);
        assert_eq!(top, expected);
        let bounds = Rc::new(Cell::new(gpui::Bounds::default()));
        let observed = bounds.clone();
        context.draw(point(px(0.0), px(0.0)), size(px(1.0), px(100.0)), move |_, _| {
            div().size_full().relative().flex().items_center().justify_center().child(
                crate::window::separator_line(true, 1.0, gpui::rgb(0xffffff).into(), top).child(
                    gpui::canvas(move |bounds, _, _| observed.set(bounds), |_, _, _, _| {}).size_full()
                )
            )
        });
        assert_eq!(bounds.get().origin.y, px(expected));
        assert_eq!(bounds.get().size.height, px(100.0 - expected));
    }
    layout.traffic_lights = None;
    assert_eq!(crate::window::traffic_light_divider_inset(&layout, crate::layout::Axis::Row, 0, true, 1.0), 0.0);
}

#[gpui::test]
fn fitted_popups_use_their_rendered_size_at_the_window_edge(cx: &mut TestAppContext) {
    struct Popup {
        height: f32,
        edge: bool,
    }
    impl Render for Popup {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let viewport = window.viewport_size();
            let at = if self.edge {
                point(viewport.width - px(40.0), viewport.height - px(40.0))
            } else {
                point(px(100.0), px(200.0))
            };
            div().size_full().child(crate::window::position_popup(
                at,
                div()
                    .id("popup")
                    .debug_selector(|| "popup".into())
                    .w(px(220.0))
                    .max_h(viewport.height * 0.85)
                    .child(div().h(px(self.height))),
            ))
        }
    }
    let (view, cx) = cx.add_window_view(|_, _| Popup { height: 72.0, edge: false });
    for (height, edge) in [(72.0, false), (72.0, true), (300.0, true)] {
        view.update(cx, |view, cx| {
            view.height = height;
            view.edge = edge;
            cx.notify();
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("popup").unwrap();
        assert_eq!(bounds.size, size(px(220.0), px(height)));
        if edge {
            let viewport = cx.update(|window, _| window.viewport_size());
            assert_eq!(bounds.bottom_right(), point(viewport.width - px(8.0), viewport.height - px(8.0)));
        } else {
            assert_eq!(bounds.origin, point(px(100.0), px(200.0)));
        }
    }
}

#[test]
fn terminal_menu_is_a_root_layout_choice_that_roundtrips() {
    let mut root = crate::window::default_layout("main");
    assert_eq!(root.terminal_menu, None);
    assert!(serde_json::to_value(&root).unwrap().get("terminal_menu").is_none());
    root.terminal_menu = Some("personal-menu".into());
    let restored: crate::window::Node = serde_json::from_value(serde_json::to_value(&root).unwrap()).unwrap();
    assert_eq!(restored.terminal_menu.as_deref(), Some("personal-menu"));
}

#[test]
fn repeated_mod_edits_start_a_new_vm_before_the_old_one_fills() {
    in_own_process("vm_recovery::edits_restart_full_vm");
}

/// QuickJS frees evaluated modules only with their context, so each edit
/// leaves the replaced version in the window's VM. At 16 MiB a version the
/// 256 MiB ceiling fails a reload within twenty edits unless the window
/// moves its mods to a new VM first. The full VM and its code cache go away.
#[gpui::test]
fn edits_restart_full_vm(cx: &mut gpui::TestAppContext) {
    if !running_alone("edits_restart_full_vm") {
        return;
    }
    let (view, cx) = open_heavy(cx, 16);
    let first = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
    for version in 1..=40 {
        assert_eq!(edit_heavy(&view, version, 16, cx), (1, vec![]), "edit {version}");
    }
    assert!(first.upgrade().is_none(), "the replaced VM, with its code cache, is freed");
    let share = view.update(cx, |this, _| this.runtime.as_ref().unwrap().memory_share());
    assert!(share < crate::window::RESTART_MODS_AT, "the current VM has room: {share}");
}

#[test]
fn a_reload_that_runs_out_of_memory_starts_a_new_vm() {
    in_own_process("vm_recovery::out_of_memory_restarts_vm");
}

/// One version fills more than half the VM, so the first edit cannot fit
/// beside it. The reload fails with out of memory. The window then loads
/// the saved code in a new VM instead of leaving the failed view.
#[gpui::test]
fn out_of_memory_restarts_vm(cx: &mut gpui::TestAppContext) {
    if !running_alone("out_of_memory_restarts_vm") {
        return;
    }
    let (view, cx) = open_heavy(cx, 140);
    let first = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
    assert!(view.update(cx, |this, _| this.runtime.as_ref().unwrap().memory_share()) < crate::window::RESTART_MODS_AT);
    assert_eq!(edit_heavy(&view, 1, 140, cx), (1, vec![]));
    assert!(first.upgrade().is_none(), "the exhausted VM is freed");
}

#[test]
fn reload_errors_share_the_load_recovery_cap() {
    in_own_process("vm_recovery::reload_recovery_cap");
}

#[gpui::test]
fn reload_recovery_cap(cx: &mut gpui::TestAppContext) {
    if !running_alone("reload_recovery_cap") {
        return;
    }
    let (view, cx) = open_heavy(cx, 140);
    assert_eq!(edit_heavy(&view, 1, 140, cx), (1, vec![]));
    let fresh = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
    let (loaded, errors) = edit_heavy(&view, 2, 140, cx);
    assert_eq!(loaded, 1, "a failed reload keeps the previous view");
    assert_eq!(errors.len(), 1, "the capped reload error is reported");
    view.update(cx, |this, _| {
        assert!(std::rc::Rc::ptr_eq(&fresh.upgrade().unwrap(), this.runtime.as_ref().unwrap()));
        this.load_recovery = Some(std::time::Instant::now() - std::time::Duration::from_secs(61));
    });
    assert_eq!(edit_heavy(&view, 3, 140, cx), (1, vec![]));
    assert!(fresh.upgrade().is_none(), "a later edit can recover again");
}

#[test]
fn unchanged_mod_events_do_not_restart_a_healthy_vm() {
    in_own_process("vm_recovery::unchanged_mod_events");
}

#[gpui::test]
fn unchanged_mod_events(cx: &mut gpui::TestAppContext) {
    if !running_alone("unchanged_mod_events") {
        return;
    }
    let (view, cx) = open_heavy(cx, 200);
    let first = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
    std::fs::write(crate::mods::app_dir().join("mods/heavy/gpui-kit.d.ts"), "generated").unwrap();
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.files_changed(vec!["mods/heavy".into(), "mods/heavy/main.js".into()], window, cx);
    }));
    cx.run_until_parked();
    view.update(cx, |this, _| {
        assert!(std::rc::Rc::ptr_eq(&first.upgrade().unwrap(), this.runtime.as_ref().unwrap()));
        assert!(this.copies.values().all(|c| c.error.is_none()));
    });
    assert_eq!(edit_heavy(&view, 1, 200, cx), (1, vec![]));
    assert!(first.upgrade().is_none(), "a real edit refreshes the healthy full VM");
    assert_eq!(edit_heavy(&view, 2, 200, cx), (1, vec![]), "healthy proactive refreshes are not capped");
}

#[test]
fn failed_mass_mounts_retry_on_a_fresh_vm() {
    in_own_process("vm_recovery::mounts_restart_full_vm");
}

#[gpui::test]
fn mounts_restart_full_vm(cx: &mut gpui::TestAppContext) {
    if !running_alone("mounts_restart_full_vm") {
        return;
    }
    let (view, cx) = open_heavy(cx, 140);
    let first = view.update(cx, |this, _| {
        std::rc::Rc::downgrade(this.runtime.as_ref().unwrap())
    });
    cx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.chrome = serde_json::from_value(
                serde_json::json!({"id":"empty","type":"column","children":[]}),
            )
            .unwrap();
            this.sync(window, cx);
        })
    });
    assert_eq!(edit_heavy(&view, 1, 140, cx), (0, vec![]));
    let share = view.update(cx, |this, _| this.runtime.as_ref().unwrap().memory_share());
    eprintln!("heap share before mount: {share}");
    assert!(share < crate::window::RESTART_MODS_AT);
    cx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.chrome = serde_json::from_value(serde_json::json!({
                "id":"many","type":"column","children": (0..20).map(|i| serde_json::json!({
                    "id":format!("copy{i}"),"type":"block","content":{"mod":"heavy"}
                })).collect::<Vec<_>>()
            }))
            .unwrap();
            this.sync(window, cx);
            eprintln!(
                "heap share after mount: {}",
                this.runtime.as_ref().unwrap().memory_share()
            );
        })
    });
    cx.run_until_parked();
    let (loaded, errors) = view.update(cx, |this, _| {
        (
            this.copies.values().filter(|c| c.root.is_some()).count(),
            this.copies
                .values()
                .filter_map(|c| c.error.clone())
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(loaded, 20, "{errors:?}");
    assert!(errors.is_empty());
    assert!(first.upgrade().is_none(), "the exhausted VM is freed");
}

#[test]
fn opaque_load_errors_near_the_limit_retry_only_once() {
    in_own_process("vm_recovery::opaque_load_recovery");
}

#[gpui::test]
fn opaque_load_recovery(cx: &mut gpui::TestAppContext) {
    if running_alone("opaque_load_recovery") {
        check_failed_load_recovery(cx, 200, "throw null;");
    }
}

#[test]
fn oversized_mods_do_not_restart_forever() {
    in_own_process("vm_recovery::oversized_load_recovery");
}

#[gpui::test]
fn oversized_load_recovery(cx: &mut gpui::TestAppContext) {
    if running_alone("oversized_load_recovery") {
        check_failed_load_recovery(cx, 1, &heavy_mod(0, 300));
    }
}

fn check_failed_load_recovery(cx: &mut gpui::TestAppContext, held_mib: usize, broken: &str) {
    let (view, cx) = open_heavy(cx, held_mib);
    let folder = crate::mods::app_dir().join("mods/broken");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("mod.json"), r#"{"place":"none"}"#).unwrap();
    std::fs::write(folder.join("main.js"), broken).unwrap();
    crate::mods::set_shared("vmdead.sentinel".into(), serde_json::json!(42));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.open_overlay("dialog".into(), serde_json::json!({"kind":"dialog","mod":"heavy"}), window, cx);
    }));
    let first = view.update(cx, |this, _| {
        std::rc::Rc::downgrade(this.runtime.as_ref().unwrap())
    });
    cx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.sync_folders(window, cx);
            this.chrome = serde_json::from_value(serde_json::json!({
                "id":"root","type":"row","children":[
                    {"id":"heavy","type":"block","content":{"mod":"heavy"}},
                    {"id":"broken","type":"block","content":{"mod":"broken"}}
                ]
            }))
            .unwrap();
            this.sync(window, cx);
        })
    });
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(first.upgrade().is_none(), "a failed load gets one fresh VM");
    let fresh = view.update(cx, |this, _| {
        std::rc::Rc::downgrade(this.runtime.as_ref().unwrap())
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    view.update(cx, |this, _| {
        assert!(std::rc::Rc::ptr_eq(
            &fresh.upgrade().unwrap(),
            this.runtime.as_ref().unwrap()
        ));
        assert_eq!(this.copies.values().filter(|c| c.root.is_some()).count(), 2);
        assert_eq!(crate::mods::shared("vmdead.sentinel"), Some(serde_json::json!(42)));
        let errors: Vec<_> = this
            .copies
            .values()
            .filter_map(|c| c.error.as_ref())
            .collect();
        assert_eq!(errors.len(), 1, "the broken mod's error is still reported");
        if held_mib == 200 {
            assert!(this.runtime.as_ref().unwrap().memory_share() >= crate::window::RESTART_MODS_AT);
            assert!(!errors[0].contains("out of memory"), "{errors:?}");
        }
    });
    cx.update(|window, cx| {
        let this = view.read(cx);
        let dialog = this.overlays.iter().find(|o| o.id == "dialog").unwrap();
        assert!(this.copies[&dialog.slot].root.is_some());
        assert!(dialog.focus.contains_focused(window, cx), "the reopened dialog keeps the keyboard");
    });
}


#[test]
fn persistent_load_errors_do_not_restart_on_layout_switches() {
    in_own_process("vm_recovery::load_recovery_survives_switches");
}

#[gpui::test]
fn load_recovery_survives_switches(cx: &mut gpui::TestAppContext) {
    if !running_alone("load_recovery_survives_switches") {
        return;
    }
    let home = crate::mods::app_dir();
    std::fs::create_dir_all(home.join("layouts")).unwrap();
    for name in ["broken", "other"] {
        let folder = home.join("mods").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mod.json"), r#"{"place":"none"}"#).unwrap();
        std::fs::write(folder.join("main.js"), "export default class {").unwrap();
    }
    for (layout, bad) in [("bad-a", "broken"), ("bad-b", "broken"), ("bad-other", "other")] {
        std::fs::write(home.join(format!("layouts/{layout}.json")), serde_json::json!({
            "id":"root","type":"row","children":[
                {"id":"heavy","type":"block","content":{"mod":"heavy"}},
                {"id":"bad","type":"block","content":{"mod":bad}}
            ]
        }).to_string()).unwrap();
    }
    let (view, cx) = open_heavy(cx, 200);
    let first = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.sync_folders(window, cx);
        this.switch_layout(Some("bad-a"), window, cx);
    }));
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(first.upgrade().is_none(), "the initial load failure gets one recovery");
    let fresh = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
    for (layout, expired) in [("bad-b", false), ("bad-a", false), ("bad-other", false), ("bad-b", true)] {
        if expired {
            view.update(cx, |this, _| this.load_recovery = Some(std::time::Instant::now() - std::time::Duration::from_secs(61)));
        }
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.switch_layout(Some(layout), window, cx);
            this.files_changed(vec!["layouts/.state/bad-a.json".into()], window, cx);
            this.files_changed(vec!["mods/heavy".into()], window, cx);
        }));
        cx.run_until_parked();
        if layout == "bad-b" && !expired {
            let (_, errors) = edit_heavy(&view, 1, 200, cx);
            assert_eq!(errors.len(), 2, "a real edit reports its reload error during the cooldown");
            let (_, errors) = edit_heavy(&view, 2, 1, cx);
            assert_eq!(errors.len(), 1, "a small repair can still reload in the current VM");
        }
        view.update(cx, |this, _| {
            assert!(std::rc::Rc::ptr_eq(&fresh.upgrade().unwrap(), this.runtime.as_ref().unwrap()), "{layout} must not restart the VM");
            assert!(this.runtime.as_ref().unwrap().memory_share() >= crate::window::RESTART_MODS_AT);
            assert_eq!(this.copies.values().filter(|c| c.error.is_some()).count(), 1);
            assert_eq!(this.copies.values().filter(|c| c.root.is_some()).count(), 1);
        });
    }
    std::fs::write(home.join("mods/broken/main.js"), "throw null;").unwrap();
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.files_changed(vec!["mods/broken/main.js".into()], window, cx);
    }));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    let state = view.update(cx, |this, _| format!("cooldown={:?} suppressed={:?} copies={:?}", this.load_recovery.map(|t| t.elapsed()), this.failed_loads, this.copies.values().map(|c| (&c.inst.name, &c.error)).collect::<Vec<_>>()));
    assert!(fresh.upgrade().is_none(), "its own source edit allows another recovery: {state}");
    view.update(cx, |this, _| {
        assert_eq!(this.copies.values().filter(|c| c.error.is_some()).count(), 1);
    });
}

#[test]
fn layout_terminals_survive_stream_loss_until_confirmed_closed() {
    in_own_process("vm_recovery::layout_terminal_stream_loss");
}

#[gpui::test]
fn layout_terminal_stream_loss(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("layout_terminal_stream_loss") {
        return;
    }
    let (view, cx) = open_window(cx, "neighbor", "", json!({
        "id": "root", "type": "row", "children": [
            { "id": "left", "type": "column", "children": [
                { "id": "terminal", "type": "block", "content": { "terminal": "t1" } }
            ] },
            { "id": "right", "type": "column", "children": [
                { "id": "neighbor", "type": "block", "content": { "mod": "neighbor" } }
            ] }
        ]
    }));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        let saved = |this: &mut crate::window::AppWindow| -> crate::layout::Node {
            this.save();
            serde_json::from_str(&std::fs::read_to_string(crate::window::layout_path("test")).unwrap()).unwrap()
        };
        let original = this.chrome.clone();
        this.terms["terminal"].view.update(cx, |v, _| v.ended = Some("holder_lost".into()));
        this.terminal_ended("terminal", window, cx);
        assert_eq!(this.chrome, original);
        assert_eq!(saved(this), original, "saving while disconnected must retain the slot");
        this.live.insert("t1".into(), json!({"pid": 1, "state": "live"}));
        this.tend_terminals(false, window, cx);
        assert!(this.terms["terminal"].view.read(cx).ended.is_none(), "recovered terminal reattaches");

        let mut closed = original.clone();
        closed.remove_slot("terminal");
        this.terms["terminal"].view.update(cx, |v, _| v.ended = Some("exited".into()));
        this.terminal_ended("terminal", window, cx);
        assert_eq!(this.chrome, closed, "exit removes only the slot");
        assert_eq!(saved(this), closed);

        let error = |kind| Err(crate::hc::RpcError(json!({"data": {"kind": kind}})).into());
        for (result, stale, removed) in [
            (Ok(json!({"state": "finished", "reason": "holder_lost"})), false, true),
            (error("not_found"), false, false),
            (error("unavailable"), false, false),
            (Ok(json!({"state": "finished", "reason": "holder_lost"})), true, false),
            (Ok(json!({"state": "live", "reason": "holder_lost"})), false, false),
        ] {
            this.chrome = original.clone();
            this.sync(window, cx);
            let generation = this.core_generation;
            if stale { this.core_generation += 1; }
            this.checking_closed = true;
            this.checked_closed(generation, vec![("terminal".into(), "t1".into(), result)], window, cx);
            assert!(!this.checking_closed);
            let expected = if removed { &closed } else { &original };
            assert_eq!(&this.chrome, expected);
            assert_eq!(&saved(this), expected);
        }
    }));
}

#[test]
fn a_new_vm_loads_the_open_popup_again() {
    in_own_process("vm_recovery::new_vm_keeps_popup");
}

/// A popup's copy loads when it opens, not with the layout's. When the
/// window moves its mods to a new VM, the open popup loads there too
/// instead of staying an empty frame that holds the keyboard.
#[gpui::test]
fn new_vm_keeps_popup(cx: &mut gpui::TestAppContext) {
    if !running_alone("new_vm_keeps_popup") {
        return;
    }
    let (view, cx) = open_heavy(cx, 1);
    cx.update(|window, cx| view.update(cx, |this, cx| this.open_overlay("menu".into(), serde_json::json!({ "kind": "popup", "mod": "heavy" }), window, cx)));
    cx.run_until_parked();
    let popup = |view: &gpui::Entity<crate::window::AppWindow>, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            let this = view.read(cx);
            let o = this.overlays.iter().find(|o| o.id == "menu").expect("the popup stays open");
            let copy = this.copies.get(&o.slot);
            (copy.is_some_and(|c| c.root.is_some() && c.error.is_none()), o.focus.contains_focused(window, cx))
        })
    };
    assert_eq!(popup(&view, cx), (true, true), "the popup shows its mod and holds the keyboard");
    let note = serde_json::json!({ "kind": "toast", "notification": { "title": "Saved", "body": "", "level": "info" } });
    cx.update(|window, cx| view.update(cx, |this, cx| this.open_overlay("note".into(), note, window, cx)));
    let first = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
    cx.update(|window, cx| view.update(cx, |this, cx| this.restart_mods(window, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(first.upgrade().is_none(), "the old VM is freed");
    assert_eq!(popup(&view, cx), (true, true), "on the new VM the popup shows its mod again");
    assert!(view.update(cx, |this, _| !this.overlays.iter().any(|o| o.id == "note")), "a toast is not shown twice");
    assert_eq!(view.update(cx, |this, _| this.copies.values().filter(|c| c.root.is_some()).count()), 2, "the block and the popup");
}
