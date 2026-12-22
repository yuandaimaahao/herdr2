//! Mouse tracking recovery: reading it, releasing a stuck TUI's capture, and
//! the tests for both the Shift+wheel scrollback bypass and `release_mouse`.

use super::*;

/// Only the DEC mouse tracking (9/1000/1001/1002/1003) and mouse format
/// (1005/1006/1015/1016) modes. Nothing else: bracketed paste, focus reports,
/// the alternate screen and keyboard modes belong to the program, and the
/// bytes never reach the child PTY (no stdin).
pub(super) const RESET_MOUSE: &[u8] =
    b"\x1b[?9l\x1b[?1000l\x1b[?1001l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1016l";

/// Whether the program currently tracks the mouse (wheel and clicks go to it).
pub(super) fn mouse_tracking(t: &TerminalView) -> bool {
    t.grid.borrow().vt.mouse_tracking()
}

/// Publishes mouse tracking when the program's modes (or a local reset)
/// flipped it, so mods' `terminals().mouseTracking` stays current.
pub(super) fn mouse_tracking_changed(t: &mut TerminalView, cx: &mut Context<TerminalView>) {
    let tracking = mouse_tracking(t);
    if tracking != t.published_mouse_tracking {
        t.published_mouse_tracking = tracking;
        cx.emit(TerminalEvent::MouseTrackingChanged);
    }
}

/// Turns off every DEC mouse tracking and mouse format mode on this view's
/// VT and fires a best-effort Core `terminal.reset_mouse` so the core's
/// screen and other viewers release capture too. Never touches the
/// program itself. Returns whether tracking was on.
pub(super) fn release_mouse(t: &mut TerminalView, cx: &mut Context<TerminalView>) -> bool {
    let was_tracking;
    {
        let mut g = t.grid.borrow_mut();
        was_tracking = g.vt.mouse_tracking();
        g.vt.write(RESET_MOUSE);
        g.buttons_down.clear();
    }
    mouse_tracking_changed(t, cx);
    t.selection_changed(cx);
    t.publish_scroll_if_changed(cx);
    cx.notify();
    let (core, address) = {
        let g = t.grid.borrow();
        (g.core.clone(), t.address.clone())
    };
    cx.background_executor()
        .spawn(async move {
            let _ = core.call("terminal.reset_mouse", serde_json::json!({"terminal": address, "caller": address}));
        })
        .detach();
    was_tracking
}

#[cfg(test)]
mod tests {
    use crate::terminal::{self as term_mod, TerminalEvent};

    #[gpui::test]
    fn shift_wheel_scrolls_local_history_while_a_stuck_tui_tracks_the_mouse(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        use std::time::Duration;

        struct Root(Entity<term_mod::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }

        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root(cx.new(|cx| {
                let mut terminal = term_mod::TerminalView::attach(crate::hc::offline(), "t_shift_scroll".into(), (30, 6), cx);
                terminal.attached_at = std::time::Instant::now() - Duration::from_secs(30);
                // History first, so the viewport has something to scroll into.
                let mut g = terminal.grid.borrow_mut();
                for i in 0..12 {
                    g.vt.write(format!("line {i}\r\n").as_bytes());
                }
                drop(g);
                terminal
            }))
        });
        cx.run_until_parked();
        let terminal = root.read_with(cx, |root, _| root.0.clone());
        // The attach replay settles first: modes written before it would be
        // wiped by the paint's mode-clearing preamble.
        terminal.update(cx, |t, _| {
            // A fixed grid, so the history depth doesn't depend on the test
            // screen: 6 rows, 12 written lines = 6 scrollback lines.
            {
                let (cell, scale) = {
                    let g = t.grid.borrow();
                    (g.cell, g.scale)
                };
                t.grid.borrow_mut().fit(30, 6, cell, scale);
            }
            let mut g = t.grid.borrow_mut();
            for i in 0..12 {
                g.vt.write(format!("line {i}\r\n").as_bytes());
            }
            // An agy-class TUI left mouse tracking + SGR format on the MAIN
            // screen (no alt screen), so a plain wheel is forwarded and dies.
            g.vt.write(b"\x1b[?1002h\x1b[?1003h\x1b[?1006h\x1b[H> ");
        });
        cx.update(|window, app| {
            window.simulate_next_frame(app);
            window.draw(app).clear(app);
        });
        cx.run_until_parked();

        // A reflowed viewport may sit inside history; both wheels are judged
        // against where it was before each one.
        let before = terminal.read_with(cx, |terminal, _| {
            let g = terminal.grid.borrow();
            let sb = g.vt.scrollbar();
            assert!(g.vt.mouse_tracking(), "the TUI's modes left tracking on");
            assert!(!g.vt.alt_screen(), "the modes are on the main screen");
            assert!(sb.total > sb.len, "the grid has scrollback to scroll into");
            sb.offset
        });

        // Unshifted wheel: forwarded to the program, no local scroll.
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(40.), px(60.)),
            delta: ScrollDelta::Lines(point(0., 3.)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        });
        terminal.read_with(cx, |terminal, _| {
            let g = terminal.grid.borrow();
            assert_eq!(g.vt.scrollbar().offset, before, "unshifted wheel is forwarded, not scrolled locally");
        });

        // Shift+wheel: Herdr's scrollback scrolls instead (3 lines up).
        let mut shift = Modifiers::default();
        shift.shift = true;
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(40.), px(60.)),
            delta: ScrollDelta::Lines(point(0., 3.)),
            modifiers: shift,
            touch_phase: TouchPhase::Moved,
        });
        terminal.read_with(cx, |terminal, _| {
            let g = terminal.grid.borrow();
            let after = g.vt.scrollbar().offset;
            assert_ne!(after, before, "shift+wheel moves the local viewport past mouse tracking");
            assert!(before.abs_diff(after) >= 3, "shift+wheel scrolled 3 lines ({before} -> {after})");
        });

        // The alternate screen stays forwarded even with Shift: no scrollback there.
        terminal.update(cx, |t, cx| {
            t.grid.borrow_mut().vt.write(b"\x1b[?1049h\x1b[2J\x1b[HALT> ");
        });
        cx.run_until_parked();
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(40.), px(60.)),
            delta: ScrollDelta::Lines(point(0., 3.)),
            modifiers: shift,
            touch_phase: TouchPhase::Moved,
        });
        terminal.read_with(cx, |terminal, _| {
            assert!(terminal.scrolled_at.get().is_some(), "alt-screen wheel (even shifted) is forwarded to the program");
        });
    }

    #[gpui::test]
    fn release_mouse_clears_tracking_and_keeps_bracketed_paste(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        cx.update(gpui_base::init);
        let terminal = cx.new(|cx| term_mod::TerminalView::attach(crate::hc::offline(), "t_release".into(), (30, 6), cx));
        terminal.update(cx, |t, cx| {
            {
                let mut g = t.grid.borrow_mut();
                // Stuck modes: tracking, format, and bracketed paste which must survive.
                g.vt.write(b"\x1b[?1002h\x1b[?1003h\x1b[?1006h\x1b[?2004houtput\r\n> ");
            }
            assert!(t.mouse_tracking(), "the TUI's modes left tracking on");
            let was = t.release_mouse(cx);
            assert!(was, "release reports tracking was on");
            assert!(!t.mouse_tracking(), "tracking cleared");
            {
                let g = t.grid.borrow();
                for mode in [9, 1000, 1002, 1003, 1005, 1006, 1015, 1016] {
                    assert!(!g.vt.dec_mode(mode), "mouse mode {mode} must be off after release");
                }
                assert!(g.vt.dec_mode(2004), "bracketed paste must survive the release");
                assert!(g.buttons_down.is_empty(), "stuck button state is dropped");
            }
            // A second release reports tracking was already off.
            let again = t.release_mouse(cx);
            assert!(!again, "release reports tracking was off");
        });
    }
}
