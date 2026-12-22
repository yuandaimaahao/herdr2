#![cfg(unix)] // Windows: tests/windows.rs

mod common;

use common::*;
use herdr2::wire;
use serde_json::json;
use std::time::Duration;

/// The DEC modes `terminal.reset_mouse` must clear: every mouse tracking and
/// mouse format mode.
const RESET_MOUSE: &[u8] =
    b"\x1b[?9l\x1b[?1000l\x1b[?1001l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1016l";

fn spawn_terminal(s: &Session, script: Option<&str>) -> String {
    let bin = s.root.join("reset-mouse-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let sleeper = bin.join("reset-mouse-sleep");
    if !sleeper.exists() {
        std::fs::write(&sleeper, "#!/bin/sh\nsleep 60\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&sleeper, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let (argv, cwd) = match script {
        // The program's own output reaches the core screen raw (terminal.send
        // pastes are stripped of ESC bytes by the paste encoder, so only a
        // program can switch the screen into a mode).
        Some(script) => {
            (vec!["/bin/sh".to_owned(), "-c".to_owned(), format!("{script}; sleep 30")], s.root.display().to_string())
        }
        None => (vec![sleeper.display().to_string()], s.root.display().to_string()),
    };
    let term = rpc_ok(s, "terminal.run", json!({"cwd": cwd, "argv": argv}));
    term["address"].as_str().unwrap().to_owned()
}

/// Whether `paint` emits a `?N<h|l>` DEC mode sequence for `N`.
fn has_mode(paint: &[u8], mode: u16, on: bool) -> bool {
    let needle = format!("\x1b[?{mode}{0}", if on { 'h' } else { 'l' });
    paint.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// Attach an observing viewer and return (framed, channel, first paint).
fn attach_viewer(s: &Session, t: &str) -> (common::framed::Framed, u32, Vec<u8>) {
    let mut framed = common::framed::Framed::open(s);
    let attach =
        framed.call("terminal.attach", json!({"terminal": t, "observe": true, "history": 0, "cols": 80, "rows": 24}));
    assert!(attach.get("error").is_none(), "attach failed: {attach}");
    let channel = attach["result"]["channel"].as_u64().unwrap() as u32;
    let mut paint = Vec::new();
    while paint.is_empty() {
        let Some((ch, kind, payload)) = framed.read(Duration::from_secs(5)) else { break };
        if ch == channel && kind == wire::DATA {
            paint = payload;
        }
    }
    assert!(!paint.is_empty(), "no first paint arrived");
    (framed, channel, paint)
}

#[test]
fn reset_mouse_clears_tracking_formats_and_viewers_keep_bracketed_paste() {
    let s = Session::new();
    // A TUI leaves ?1002h/?1003h/?1006h active on the core screen and ?2004h
    // (bracketed paste) which must survive the reset. The program's own output
    // reaches the screen raw: terminal.send pastes are stripped of ESC bytes
    // by the paste encoder, so only a program can switch the screen's modes.
    let t = spawn_terminal(&s, Some("printf '\\033[?1002h\\033[?1003h\\033[?1006h\\033[?2004hSTUCK'"));

    let (mut framed, channel, first_paint) = attach_viewer(&s, &t);
    // ?1002h was superseded by ?1003h (mutually exclusive event modes, the
    // formatter emits only the effective one), so the paint shows 1003 and
    // the 1006 format, plus the bracketed paste that must survive.
    assert!(
        has_mode(&first_paint, 1003, true) && has_mode(&first_paint, 1006, true) && has_mode(&first_paint, 2004, true),
        "the stuck modes must be on the screen before the reset: {}",
        String::from_utf8_lossy(&first_paint)
    );

    let r = framed.call("terminal.reset_mouse", json!({"terminal": &t}));
    assert!(r.get("error").is_none(), "reset_mouse failed: {r}");
    assert_eq!(r["result"]["was_tracking"], true, "{r}");

    // A second reset reports that nothing tracks anymore.
    let r2 = framed.call("terminal.reset_mouse", json!({"terminal": &t}));
    assert_eq!(r2["result"]["was_tracking"], false, "{r2}");

    // The reset bytes reached the attached viewer on its channel.
    let mut got = false;
    while !got {
        let Some((ch, kind, payload)) = framed.read(Duration::from_secs(5)) else { break };
        if ch == channel && kind == wire::DATA && payload.windows(RESET_MOUSE.len()).any(|w| w == RESET_MOUSE) {
            got = true;
        }
    }
    assert!(got, "viewer never received the reset bytes");

    // The screen's own state is clean: a paint emits no mouse tracking or
    // format mode, and bracketed paste survived untouched.
    let (_, _, paint) = attach_viewer(&s, &t);
    for mode in [9, 1000, 1001, 1002, 1003, 1005, 1006, 1015, 1016] {
        assert!(!has_mode(&paint, mode, true), "stale ?{mode}h in paint: {}", String::from_utf8_lossy(&paint));
    }
    assert!(has_mode(&paint, 2004, true), "bracketed paste must survive: {}", String::from_utf8_lossy(&paint));
}

#[test]
fn reset_mouse_rejects_missing_and_finished_terminals() {
    let s = Session::new();
    s.json(&["server", "start"]);
    let mut c = s.connect();
    let _ = c.call(1, "hello", json!({}));

    // Missing terminal.
    let missing = c.call(2, "terminal.reset_mouse", json!({"terminal": "t9999"}));
    assert_eq!(missing["error"]["data"]["kind"], "not_found", "{missing}");

    // A live terminal that then finishes is no longer resettable.
    let t = spawn_terminal(&s, None);
    s.json(&["kill", &t]);
    wait_until("terminal finished", || s.json(&["get", &t])["state"] == "finished");
    let finished = c.call(3, "terminal.reset_mouse", json!({"terminal": &t}));
    assert_eq!(finished["error"]["data"]["kind"], "not_found", "{finished}");
}
