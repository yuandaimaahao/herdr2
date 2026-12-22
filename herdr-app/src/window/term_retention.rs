//! Keeps live PTY agents alive across space switches (Windows + WSL both connected)
//! and keeps their status honest while their view is detached.
//!
//! `sync_inner` attaches views only for the active tab, warm background tabs of the
//! active space, and panes with open searches — everything else detaches. Without
//! retention, switching to the WSL space instantly detached every Windows PTY agent,
//! stalling VT output tracking and making `refresh_inferred_statuses` clobber
//! `"working"`/`"blocked"` to `"idle"` (a spurious `"done"` alert) because no view
//! answered. The helpers here are pure and unit-tested on every platform.

use std::collections::HashSet;

use serde_json::Value;

use super::status_arbitration::AiTerminalVerdict;

/// How many live PTY agent panes outside the active space stay attached.
pub(super) const MAX_CROSS_SPACE_AGENT_TERMS: usize = 16;

/// One live PTY pane candidate from a non-settled tab outside the active space.
#[derive(Clone, Copy)]
pub(super) struct CrossSpacePane<'a> {
    pub pane_id: &'a str,
    pub addr: &'a str,
    /// Structured `#peek` (conversation) pane. It no longer excludes retention by
    /// itself: a live non-ACP non-parked PTY agent keeps a hidden `TerminalView`
    /// so VT-backed status inference stays live; ACP / parked / plain-shell / dead
    /// records are still excluded by [`should_retain_peek_term`].
    pub is_peek_pane: bool,
    /// The terminal's live record; `None` means it is not live at all.
    pub rec: Option<&'a Value>,
}

/// A pane chosen for cross-space retention.
pub(super) struct RetainedPane {
    pub pane_id: String,
    pub addr: String,
}

/// Whether a `PtyView::Peek` pane keeps its hidden, blurred `TerminalView` attached.
/// A live non-ACP, non-parked PTY agent (`program.agent` or a string `status`) does,
/// so `best_terminal_view` keeps observing VT output/cues instead of falling back to
/// the title-only detached path; ACP panes, parked sessions, plain shells and dead
/// records do not.
pub(super) fn should_retain_peek_term(addr: &str, rec: Option<&Value>) -> bool {
    let Some(rec) = rec else { return false };
    if crate::window::is_acp_addr(addr) || rec.get("acp").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    if rec.get("reason").and_then(Value::as_str) == Some("parked") {
        return false;
    }
    rec.pointer("/program/agent").and_then(Value::as_bool) == Some(true)
        || rec.get("status").and_then(Value::as_str).is_some()
}

/// Whether the external label-change check should re-sync a `PtyView::Peek` pane.
/// The sync keeps a hidden view attached when it is a retainable live agent (or an
/// open search holds it); it detaches when neither applies, and still re-syncs once
/// while an attached view holds keyboard focus (e.g. an external `Split -> Peek`
/// switch left focus on the grid) so `sync_inner` can blur it.
pub(super) fn peek_term_needs_sync(want_term: bool, has_term: bool, has_open_search: bool, owns_focus: bool) -> bool {
    let expected = want_term || has_open_search;
    expected != has_term || (has_term && owns_focus)
}

/// Lower sorts first: non-reported agents (they depend 100% on client VT state),
/// then actively working/blocked ones, then already-attached panes (less churn).
fn pane_priority(pane: &CrossSpacePane<'_>, attached: &HashSet<&str>) -> [u8; 3] {
    let reported = pane.rec.and_then(|r| r.get("reported")).and_then(Value::as_bool) == Some(true);
    let active = pane
        .rec
        .and_then(|r| r.pointer("/report/state").or_else(|| r.get("status")))
        .and_then(Value::as_str)
        .is_some_and(|s| s == "working" || s == "blocked");
    [u8::from(reported), u8::from(!active), u8::from(!attached.contains(pane.pane_id))]
}

/// Picks live PTY agent panes in inactive spaces to keep attached: never ACP
/// addresses/records, parked sessions (they must not be woken), plain shells, or
/// dead records; a live PTY agent in `PtyView::Peek` is retained too so VT-backed
/// status inference stays live. Capped at `limit`, best candidates first.
pub(super) fn select_cross_space_agent_panes<'a>(
    candidates: impl IntoIterator<Item = CrossSpacePane<'a>>,
    already_wanted: &HashSet<&str>,
    attached: &HashSet<&str>,
    limit: usize,
) -> Vec<RetainedPane> {
    let mut picks: Vec<(CrossSpacePane<'a>, [u8; 3])> = candidates
        .into_iter()
        .filter(|p| {
            if already_wanted.contains(p.pane_id) {
                return false;
            }
            let retain = should_retain_peek_term(p.addr, p.rec);
            if p.is_peek_pane && !retain {
                return false;
            }
            retain
        })
        .map(|p| {
            let key = pane_priority(&p, attached);
            (p, key)
        })
        .collect();
    picks.sort_by_key(|(_, key)| *key);
    picks.truncate(limit);
    picks
        .into_iter()
        .map(|(p, _)| RetainedPane { pane_id: p.pane_id.to_owned(), addr: p.addr.to_owned() })
        .collect()
}

/// The `(status, ai_summary, ai_kind, semantic_title fill, micro_summary fill)` tuple
/// `refresh_inferred_statuses` produces, so detached fallbacks match its shape.
pub(super) type DetachedStatus = (Value, Value, Value, Option<String>, Option<String>);

fn verdict_fields(c: &AiTerminalVerdict) -> DetachedStatus {
    (
        Value::String(c.state.to_owned()),
        (!c.summary.is_empty()).then(|| Value::String(c.summary.clone())).unwrap_or(Value::Null),
        (!c.kind.is_empty()).then(|| Value::String(c.kind.clone())).unwrap_or(Value::Null),
        (!c.semantic_title.is_empty()).then(|| c.semantic_title.clone()),
        (!c.micro_summary.is_empty()).then(|| c.micro_summary.clone()),
    )
}

fn plain(state: &str) -> DetachedStatus {
    (Value::String(state.to_owned()), Value::Null, Value::Null, None, None)
}

/// Status for an unreported PTY agent whose view is detached (space switch,
/// reattach in flight, past the retention cap): title inference first, then the
/// cached AI verdict, then the previous status — never a blind `"idle"`, and the
/// caller must not clear `ai_terminal_states` while detached.
pub(super) fn detached_unreported_status(raw_title: &str, rec: &Value, cached: Option<&AiTerminalVerdict>) -> DetachedStatus {
    // No view means no screen tail and no output clock: the title is the only cue left.
    // Claude Code parks its idle title at `✳ <Session>`; without stripping that static
    // glyph, `shown_title(raw) != raw` alone reads as a spinner and the session would
    // flip to `working` forever just because the conversation view took its terminal away.
    let title = crate::terminal::strip_claude_idle_title_prefix(raw_title);
    let inferred = crate::terminal::infer_pty_agent_state(title.as_ref(), false, false, &[]);
    if inferred == "working" || inferred == "blocked" {
        if inferred == "blocked" && cached.is_some_and(|c| c.state == "blocked") {
            return verdict_fields(cached.unwrap());
        }
        return plain(inferred);
    }
    if let Some(c) = cached {
        return verdict_fields(c);
    }
    match rec.get("status").and_then(Value::as_str) {
        Some(s @ ("working" | "blocked" | "done" | "idle")) => plain(s),
        _ => plain("idle"),
    }
}

/// Status for a reported PTY agent whose view is detached: a cached AI verdict
/// keeps its summary/kind/semantic fields (and a `"blocked"` verdict stays
/// blocked) instead of wiping them back to the quiet core state.
pub(super) fn detached_reported_status(
    base_state: &'static str,
    non_blocked_base: &'static str,
    cached: Option<&AiTerminalVerdict>,
) -> DetachedStatus {
    match cached {
        Some(c) => {
            let state = if c.state == "blocked" { "blocked" } else { non_blocked_base };
            let mut fields = verdict_fields(c);
            fields.0 = Value::String(state.to_owned());
            fields
        }
        None => plain(base_state),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    fn pane<'a>(pane_id: &'a str, addr: &'a str, rec: Option<&'a Value>) -> CrossSpacePane<'a> {
        CrossSpacePane { pane_id, addr, is_peek_pane: false, rec }
    }

    fn peek<'a>(pane_id: &'a str, addr: &'a str, rec: Option<&'a Value>) -> CrossSpacePane<'a> {
        CrossSpacePane { pane_id, addr, is_peek_pane: true, rec }
    }

    #[test]
    fn cross_space_retention_keeps_live_agents_and_skips_the_rest() {
        let agent_unreported = json!({"program": {"agent": true}, "status": "working"});
        let agent_reported = json!({"program": {"agent": true}, "reported": true, "report": {"state": "idle"}});
        let parked = json!({"program": {"agent": true}, "reason": "parked"});
        let shell = json!({"program": {"key": "bash"}});
        let acp_rec = json!({"program": {"agent": true}, "acp": true, "status": "idle"});
        let cands = [
            pane("w1", "t1", Some(&agent_unreported)),
            pane("w2", "t2", Some(&agent_reported)),
            pane("w3", "t3", Some(&parked)),
            pane("w4", "t4", Some(&shell)),
            pane("w5", "a3", Some(&acp_rec)),
            pane("w6", "t6", None),
            peek("w7", "t7", Some(&agent_unreported)),
            peek("w8", "t8", Some(&parked)),
            peek("w9", "t9", Some(&shell)),
            peek("w10", "a4", Some(&acp_rec)),
            peek("w11", "t10", None),
        ];
        let wanted: HashSet<&str> = HashSet::new();
        let attached: HashSet<&str> = HashSet::new();
        let picks = select_cross_space_agent_panes(cands.iter().copied(), &wanted, &attached, MAX_CROSS_SPACE_AGENT_TERMS);
        let ids: Vec<&str> = picks.iter().map(|p| p.pane_id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["w1", "w7", "w2"],
            "live non-parked non-ACP agents are kept in both grid and peek views; parked/ACP/shell/dead records are skipped"
        );
        // Already-wanted panes never duplicate.
        let wanted: HashSet<&str> = HashSet::from(["w1"]);
        let picks = select_cross_space_agent_panes(cands.iter().copied(), &wanted, &attached, MAX_CROSS_SPACE_AGENT_TERMS);
        assert_eq!(picks.iter().map(|p| p.pane_id.as_str()).collect::<Vec<_>>(), vec!["w7", "w2"]);
    }

    #[test]
    fn should_retain_peek_term_only_live_non_acp_non_parked_agents() {
        let agent = json!({"program": {"agent": true}, "status": "working"});
        let status_only = json!({"status": "idle"});
        let acp = json!({"program": {"agent": true}, "acp": true, "status": "idle"});
        let parked = json!({"program": {"agent": true}, "reason": "parked"});
        let shell = json!({"program": {"key": "bash"}});
        assert!(should_retain_peek_term("t1", Some(&agent)));
        assert!(should_retain_peek_term("t2", Some(&status_only)));
        assert!(!should_retain_peek_term("a3", Some(&agent)), "ACP address");
        assert!(!should_retain_peek_term("t4", Some(&acp)), "ACP record");
        assert!(!should_retain_peek_term("t5", Some(&parked)), "parked session");
        assert!(!should_retain_peek_term("t6", Some(&shell)), "plain shell");
        assert!(!should_retain_peek_term("t7", None), "dead record");
    }

    #[test]
    fn peek_term_needs_sync_matches_retention_state() {
        // Retained live agent with its view attached and unfocused: no re-sync loop.
        assert!(!peek_term_needs_sync(true, true, false, false));
        // Retained agent missing its view must attach.
        assert!(peek_term_needs_sync(true, false, false, false));
        // Non-retained pane still holding a view must detach.
        assert!(peek_term_needs_sync(false, true, false, false));
        // An open search keeps the view attached, so no sync is needed.
        assert!(!peek_term_needs_sync(false, true, true, false));
        assert!(peek_term_needs_sync(false, false, true, false), "open search with no view must attach");
        // A still-focused Peek view re-syncs once so sync_inner can blur it (e.g. Split -> Peek).
        assert!(peek_term_needs_sync(true, true, false, true));
        assert!(peek_term_needs_sync(false, true, true, true));
    }

    #[test]
    fn cross_space_retention_prioritizes_and_caps() {
        let idle_reported = json!({"program": {"agent": true}, "reported": true, "report": {"state": "idle"}});
        let working_reported = json!({"program": {"agent": true}, "reported": true, "report": {"state": "working"}});
        let idle_unreported = json!({"program": {"agent": true}, "status": "idle"});
        let working_unreported = json!({"program": {"agent": true}, "status": "working"});
        let cands = [
            pane("r1", "t1", Some(&idle_reported)),
            pane("r2", "t2", Some(&working_reported)),
            pane("u1", "t3", Some(&idle_unreported)),
            pane("u2", "t4", Some(&working_unreported)),
        ];
        let wanted: HashSet<&str> = HashSet::new();
        let attached: HashSet<&str> = HashSet::new();
        // Priority: unreported-working, unreported-idle, reported-working, reported-idle.
        let picks = select_cross_space_agent_panes(cands.iter().copied(), &wanted, &attached, MAX_CROSS_SPACE_AGENT_TERMS);
        assert_eq!(
            picks.iter().map(|p| p.pane_id.as_str()).collect::<Vec<_>>(),
            vec!["u2", "u1", "r2", "r1"]
        );
        // The cap keeps only the best two.
        let picks = select_cross_space_agent_panes(cands.iter().copied(), &wanted, &attached, 2);
        assert_eq!(picks.iter().map(|p| p.pane_id.as_str()).collect::<Vec<_>>(), vec!["u2", "u1"]);
        // Already-attached panes outrank unattached equals so views do not churn.
        let done_unreported = json!({"program": {"agent": true}, "status": "done"});
        let tied = [pane("u1", "t3", Some(&idle_unreported)), pane("u3", "t5", Some(&done_unreported))];
        let attached: HashSet<&str> = HashSet::from(["u3"]);
        let picks = select_cross_space_agent_panes(tied.iter().copied(), &wanted, &attached, 1);
        assert_eq!(picks.iter().map(|p| p.pane_id.as_str()).collect::<Vec<_>>(), vec!["u3"]);
    }

    fn verdict(state: &'static str, summary: &str, kind: &str) -> AiTerminalVerdict {
        AiTerminalVerdict {
            screen_hash: 7,
            output_at: None,
            typed_at: None,
            state,
            kind: kind.to_owned(),
            summary: summary.to_owned(),
            semantic_title: "Fix login timeout".to_owned(),
            micro_summary: "editing auth.rs".to_owned(),
            decided_at: Instant::now(),
            working_rechecks: 0,
        }
    }

    #[test]
    fn detached_unreported_status_infers_and_preserves() {
        // Braille spinner title still infers "working" with no view attached.
        let rec = json!({"status": "idle"});
        let (want, _, _, _, _) = detached_unreported_status("⠋ Building herdr2…", &rec, None);
        assert_eq!(want, json!("working"));
        // A blocked title keeps the cached verdict's summary/kind alongside "blocked".
        let c = verdict("blocked", "needs permission to run tests", "permission");
        let (want, summary, kind, sem, micro) = detached_unreported_status("[ ! ] Action required", &rec, Some(&c));
        assert_eq!(want, json!("blocked"));
        assert_eq!(summary, json!("needs permission to run tests"));
        assert_eq!(kind, json!("permission"));
        assert_eq!(sem.as_deref(), Some("Fix login timeout"));
        assert_eq!(micro.as_deref(), Some("editing auth.rs"));
        // Plain title: the cached verdict survives instead of being wiped.
        let (want, summary, kind, _, _) = detached_unreported_status("claude — herdr2", &rec, Some(&c));
        assert_eq!(want, json!("blocked"));
        assert_eq!(summary, json!("needs permission to run tests"));
        assert_eq!(kind, json!("permission"));
        // No cue, no verdict: the previous status survives (no false idle/done flip).
        let working = json!({"status": "working"});
        let (want, summary, _, _, _) = detached_unreported_status("claude — herdr2", &working, None);
        assert_eq!(want, json!("working"));
        assert_eq!(summary, Value::Null);
        // Nothing known at all: defaults to idle.
        let (want, _, _, _, _) = detached_unreported_status("", &json!({}), None);
        assert_eq!(want, json!("idle"));
    }

    #[test]
    fn detached_claude_idle_title_stays_idle() {
        // Claude Code parks its idle OSC title at `✳ <Session>`; a detached view (e.g. the
        // conversation view took the terminal away) must not read that static star as a
        // spinner and report a permanent, unstoppable "working".
        let idle = json!({"status": "idle"});
        let (want, summary, kind, _, _) = detached_unreported_status("✳ herdr2-bug", &idle, None);
        assert_eq!(want, json!("idle"), "static ✳ idle title must not infer working");
        assert_eq!(summary, Value::Null);
        assert_eq!(kind, Value::Null);
        // A prior "done" survives the same way.
        let done = json!({"status": "done"});
        assert_eq!(detached_unreported_status("✳ herdr2-bug", &done, None).0, json!("done"));
        // A cached non-blocked verdict is preserved instead of being overridden to working.
        let working_verdict = verdict("working", "compiling", "progress");
        assert_eq!(detached_unreported_status("✳ herdr2-bug", &idle, Some(&working_verdict)).0, json!("working"));
        // A real prior working status is preserved (no false idle).
        let prior_working = json!({"status": "working"});
        assert_eq!(detached_unreported_status("✳ herdr2-bug", &prior_working, None).0, json!("working"));
        // Nothing known at all: defaults to idle, not working.
        assert_eq!(detached_unreported_status("✳ herdr2-bug", &json!({}), None).0, json!("idle"));
    }

    #[test]
    fn detached_claude_blocked_and_spinner_titles_still_infer() {
        // A `✳ [ ! ]` approval prompt must still read as blocked, keeping the cached verdict fields.
        let idle = json!({"status": "idle"});
        let c = verdict("blocked", "needs permission to run tests", "permission");
        let (want, summary, kind, _, _) = detached_unreported_status("✳ [ ! ] Action required", &idle, Some(&c));
        assert_eq!(want, json!("blocked"));
        assert_eq!(summary, json!("needs permission to run tests"));
        assert_eq!(kind, json!("permission"));
        // Active spinners still infer working.
        assert_eq!(detached_unreported_status("⠋ Building herdr2…", &idle, None).0, json!("working"));
        assert_eq!(detached_unreported_status("⠂ Thinking...", &idle, None).0, json!("working"));
    }

    #[test]
    fn detached_reported_status_keeps_cached_ai_verdicts() {
        // Quiet core `idle`/`done` no longer wipes an AI-arbitrated blocked verdict.
        let c = verdict("blocked", "waiting on deploy approval", "permission");
        let (want, summary, kind, sem, micro) = detached_reported_status("idle", "idle", Some(&c));
        assert_eq!(want, json!("blocked"));
        assert_eq!(summary, json!("waiting on deploy approval"));
        assert_eq!(kind, json!("permission"));
        assert_eq!(sem.as_deref(), Some("Fix login timeout"));
        assert_eq!(micro.as_deref(), Some("editing auth.rs"));
        let (want, summary, kind, _, _) = detached_reported_status("done", "done", Some(&c));
        assert_eq!(want, json!("blocked"));
        assert_eq!(summary, json!("waiting on deploy approval"));
        assert_eq!(kind, json!("permission"));
        // A non-blocked cached verdict maps onto the non-blocked base state.
        let w = verdict("working", "compiling", "progress");
        let (want, summary, _, _, _) = detached_reported_status("idle", "idle", Some(&w));
        assert_eq!(want, json!("idle"));
        assert_eq!(summary, json!("compiling"));
        // No cached verdict: plain base state, AI fields null.
        let (want, summary, kind, sem, micro) = detached_reported_status("done", "done", None);
        assert_eq!(want, json!("done"));
        assert_eq!(summary, Value::Null);
        assert_eq!(kind, Value::Null);
        assert_eq!(sem, None);
        assert_eq!(micro, None);
    }
}
