pub(super) use gpui::{div, point, px, size, Context, IntoElement, Render, TestAppContext, Window};
pub(super) use gpui::prelude::*;

mod agents_and_worktrees;
mod assets_and_launch;
mod cli_auto_mount;
mod explorer_spaces;
mod idle_parked_agents;
mod layouts_and_overlays;
mod pair_pty_status;
mod pair_temp_worktree_close;
mod panes_and_models;
mod space_auto_close;
mod spaces_and_pair;
mod status_digests;
mod vm_recovery;
mod window_misc;
mod worktree_last_agent_close;

/// Runs `window::tests::<name>` alone in a test process of its own, on a
/// fresh app home: a window takes process-wide things (the app home, the
/// mods' request channel) that tests beside it would otherwise share.
pub(super) fn in_own_process(name: &str) {
    let slug = name.rsplit("::").next().unwrap_or(name);
    let home = crate::test_tmp().join(format!("herdr2-window-test-{slug}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("window::tests::{name}"), "--nocapture", "--test-threads=1"])
        .env("HERDR2_APP_HOME", &home)
        .env("HERDR2_TEST_WINDOW", slug)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&home);
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && log.contains("1 passed"), "{log}");
}

/// A core that answers every call at once and records each `(method, params)`
/// request for assertions that inspect labels as well as launches.
pub(super) fn answering_requests() -> (std::sync::Arc<crate::hc::Core>, std::sync::mpsc::Receiver<(String, serde_json::Value)>) {
    use serde_json::{Value, json};
    use std::process::Stdio;
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, Mutex, mpsc};
    let (writer, frames) = mpsc::channel::<Vec<u8>>();
    let (requests_tx, requests) = mpsc::channel();
    let (lost_tx, lost) = async_channel::bounded(1);
    std::mem::forget(lost_tx);
    let routes = Arc::new(Mutex::new(crate::hc::Routes::default()));
    let replies = routes.clone();
    std::thread::spawn(move || {
        for (n, frame) in frames.into_iter().enumerate() {
            let Some(Ok(req)) = frame.get(herdr_proto::wire::HEADER..).map(serde_json::from_slice::<Value>) else { continue };
            let method = req["method"].as_str().unwrap_or_default().to_owned();
            let params = req["params"].clone();
            let _ = requests_tx.send((method.clone(), params.clone()));
            let result = if method == "terminal.run" {
                json!({ "address": format!("t{}", 100 + n) })
            } else {
                json!({})
            };
            let id = req["id"].as_u64().unwrap_or_default();
            if let Some(tx) = replies.lock().unwrap().replies.remove(&id) {
                let _ = tx.send(Ok(result));
            }
        }
    });
    let child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let core = Arc::new(crate::hc::Core { hello: Value::Null, writer, routes, next_id: AtomicU64::new(1), child: Mutex::new(Some(child)), lost, mux: None });
    (core, requests)
}

/// In the process `in_own_process` started for `name`: whether to go on.
pub(super) fn running_alone(name: &str) -> bool {
    std::env::var("HERDR2_TEST_WINDOW").as_deref() == Ok(name)
}

/// The window on a core that's never there (`hc::offline`), showing
/// `layout` with `mod_name` (its `main.js`) in the home, past the first-run
/// welcome (it lists machines through the core). No other mods: the
/// shipped ones run programs on threads of their own, which the test
/// executor refuses.
pub(super) fn open_window<'a>(cx: &'a mut gpui::TestAppContext, mod_name: &str, main_js: &str, layout: serde_json::Value) -> (gpui::Entity<super::AppWindow>, &'a mut gpui::VisualTestContext) {
    open_window_on(cx, crate::hc::offline(), mod_name, main_js, layout)
}

pub(super) fn open_window_on<'a>(cx: &'a mut gpui::TestAppContext, core: std::sync::Arc<crate::hc::Core>, mod_name: &str, main_js: &str, layout: serde_json::Value) -> (gpui::Entity<super::AppWindow>, &'a mut gpui::VisualTestContext) {
    use serde_json::json;
    let home = crate::mods::app_dir();
    crate::mods::write_workspace().unwrap();
    let folder = home.join("mods").join(mod_name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("mod.json"), r#"{ "place": "none" }"#).unwrap();
    std::fs::write(folder.join("main.js"), main_js).unwrap();
    std::fs::create_dir_all(home.join("layouts")).unwrap();
    std::fs::write(home.join("layouts/test.json"), layout.to_string()).unwrap();
    cx.update(crate::mods::init);
    let requests = crate::mods::install_policy();
    crate::mods::set_shared("layout".into(), json!("test"));
    crate::mods::set_shared("frame.welcomed".into(), json!("test"));
    let (view, cx) = cx.add_window_view(|window, cx| super::AppWindow::with_file_events(core, requests, Some(crate::files::FileEvents::for_test(home.clone())), window, cx));
    assert_eq!(view.update(cx, |this, _| this.layout_name.clone()), "test");
    (view, cx)
}

/// A mod whose every version keeps `mib` MiB alive at module scope, in
/// 1 MiB strings so no single allocation is large.
pub(super) fn heavy_mod(version: usize, mib: usize) -> String {
    format!("import {{ View, div }} from \"gpui-kit\";\n\
        const kept = Array.from({{ length: {mib} }}, (_, i) => \"{version}-\".padEnd(1 << 20, String(i)));\n\
        export default class Heavy extends View {{ render() {{ return div().child(String(kept.length)); }} }}\n")
}

/// Saves `heavy`'s main.js as `version` and lets the window apply it, then
/// returns the mounted copies and their errors.
pub(super) fn edit_heavy(view: &gpui::Entity<super::AppWindow>, version: usize, mib: usize, cx: &mut gpui::VisualTestContext) -> (usize, Vec<String>) {
    std::fs::write(crate::mods::app_dir().join("mods/heavy/main.js"), heavy_mod(version, mib)).unwrap();
    cx.update(|window, cx| view.update(cx, |this, cx| this.files_changed(vec!["mods/heavy/main.js".into()], window, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.update(cx, |this, _| (
        this.copies.values().filter(|c| c.root.is_some()).count(),
        this.copies.values().filter_map(|c| c.error.clone()).collect(),
    ))
}

pub(super) fn open_heavy(cx: &mut gpui::TestAppContext, mib: usize) -> (gpui::Entity<super::AppWindow>, &mut gpui::VisualTestContext) {
    let (view, cx) = open_window(cx, "heavy", &heavy_mod(0, mib), serde_json::json!({ "id": "heavy", "type": "block", "content": { "mod": "heavy" } }));
    cx.run_until_parked();
    assert_eq!(view.update(cx, |this, _| this.copies.values().filter(|c| c.root.is_some()).count()), 1, "the mod loads");
    (view, cx)
}

/// A core that answers every call at once and records each `terminal.run`
/// params object (cwd, worktree, ...) for launch assertions.
pub(super) fn answering_params() -> (std::sync::Arc<crate::hc::Core>, std::sync::mpsc::Receiver<serde_json::Value>) {
    use serde_json::{Value, json};
    use std::process::Stdio;
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, Mutex, mpsc};
    let (writer, frames) = mpsc::channel::<Vec<u8>>();
    let (runs_tx, runs) = mpsc::channel();
    let (lost_tx, lost) = async_channel::bounded(1);
    std::mem::forget(lost_tx);
    let routes = Arc::new(Mutex::new(crate::hc::Routes::default()));
    let replies = routes.clone();
    std::thread::spawn(move || {
        for (n, frame) in frames.into_iter().enumerate() {
            let Some(Ok(req)) = frame.get(herdr_proto::wire::HEADER..).map(serde_json::from_slice::<Value>) else { continue };
            let result = if req["method"] == "terminal.run" {
                let _ = runs_tx.send(req["params"].clone());
                json!({ "address": format!("t{}", 100 + n) })
            } else {
                json!({})
            };
            let id = req["id"].as_u64().unwrap_or_default();
            if let Some(tx) = replies.lock().unwrap().replies.remove(&id) {
                let _ = tx.send(Ok(result));
            }
        }
    });
    let child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let core = Arc::new(crate::hc::Core { hello: Value::Null, writer, routes, next_id: AtomicU64::new(1), child: Mutex::new(Some(child)), lost, mux: None });
    (core, runs)
}


/// A core whose `terminal.run` replies wait for the test's release channel so
/// in-flight worktree creation state can be observed. Other calls answer `{}`.
pub(super) fn gated_terminal_core() -> (
    std::sync::Arc<crate::hc::Core>,
    std::sync::mpsc::Receiver<serde_json::Value>,
    std::sync::mpsc::Sender<Result<serde_json::Value, serde_json::Value>>,
) {
    use serde_json::{Value, json};
    use std::process::Stdio;
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, Mutex, mpsc};
    let (writer, frames) = mpsc::channel::<Vec<u8>>();
    let (runs_tx, runs) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<Result<Value, Value>>();
    let (lost_tx, lost) = async_channel::bounded(1);
    std::mem::forget(lost_tx);
    let routes = Arc::new(Mutex::new(crate::hc::Routes::default()));
    let replies = routes.clone();
    std::thread::spawn(move || {
        for (_n, frame) in frames.into_iter().enumerate() {
            let Some(Ok(req)) = frame.get(herdr_proto::wire::HEADER..).map(serde_json::from_slice::<Value>) else {
                continue;
            };
            let reply = if req["method"] == "terminal.run" {
                let _ = runs_tx.send(req["params"].clone());
                match release_rx.recv() {
                    Ok(reply) => reply,
                    Err(_) => return,
                }
            } else {
                Ok(json!({}))
            };
            let id = req["id"].as_u64().unwrap_or_default();
            if let Some(tx) = replies.lock().unwrap().replies.remove(&id) {
                let _ = tx.send(reply);
            }
        }
    });
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--help")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let core = Arc::new(crate::hc::Core {
        hello: Value::Null,
        writer,
        routes,
        next_id: AtomicU64::new(1),
        child: Mutex::new(Some(child)),
        lost,
        mux: None,
    });
    (core, runs, release_tx)
}

include!("../pane_size_tests.rs");
include!("../drag_tests.rs");
