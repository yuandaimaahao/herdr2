//! Real-time Pair binding telemetry & `agent-host` (`cursor-agent` / `grok`) session usage:
//! - Enriches `PairBindingView` with live in-turn PTY screen / ACP transcript activity summaries
//!   and live context occupancy (`100k / 500k`) so `h2 pair dispatch` heartbeats are never blind.
//! - Parses per-turn API token counts (`inputTokens`, `cachedReadTokens`, `outputTokens`,
//!   `primaryModelId` `@500k` context capacity) from `~/.grok/agent-host/sessions/<sid>/usage.json`.

use super::types::{PairBinding, PairBindingView, PairModelView, PairTokenUsage};
use super::{is_acp_sub_healthy, is_pty_sub_healthy, parse_sub_target};
use crate::acp::proto::AcpContextUsage;
use crate::runtime::{Core, State, TargetKey};
use crate::transcript::{Entry, Transcript};
use serde_json::Value;
use std::fs;
use std::path::Path;

const MAX_ACTIVITY_CHARS: usize = 84;
const MAX_OBSERVED_MODEL_CHARS: usize = 64;

/// Ticks the active dispatch's `elapsedMs` from its `createdMs` so a long-running dispatch
/// never reports `0` in `pair.get`/`status`. Only the in-flight `"dispatching"` record of the
/// active dispatch is touched in this ephemeral view; completed records keep their frozen
/// finalize-time value and persisted state is never rewritten.
pub(super) fn apply_live_elapsed(b: &mut PairBinding, now: u64) {
    if b.active_dispatch_id.as_deref().is_none() {
        return;
    }
    if let Some(last) = b.history.last_mut()
        && last.status == "dispatching"
        && b.active_dispatch_id.as_deref() == Some(last.id.as_str())
    {
        last.elapsed_ms = now.saturating_sub(last.created_ms).max(last.elapsed_ms);
    }
}

/// Observed model from the worker's own protocol advertisement (`session/config_options`,
/// including the legacy `model` option). This is configuration state the agent reports —
/// no PTY screen is ever read for an ACP sub-agent.
fn acp_config_model(a: &crate::agents::Agent) -> Option<PairModelView> {
    a.config_options
        .iter()
        .find(|o| o.id == "model" || o.category.as_deref() == Some("model") || o.source == "legacy_model")
        .and_then(|o| o.current_value.as_str())
        .map(str::trim)
        .filter(|m| !m.is_empty() && m.chars().count() <= MAX_OBSERVED_MODEL_CHARS)
        .map(|m| PairModelView { model: m.to_string(), source: "acp_config".into() })
}

/// Replaces the non-breaking spaces real CLI status bars use (U+00A0, including around
/// the `|` separator) with plain spaces so prefix/segment checks see ASCII whitespace.
fn nbsp_normalize(line: &str) -> String {
    if line.contains('\u{00a0}') { line.replace('\u{00a0}', " ") } else { line.to_string() }
}

/// Qoder paints a model, effort, context capacity and a bar with a percentage.
/// A percentage alone does not give us an exact token count. Never copy the path.
fn qoder_footer_model(line: &str) -> Option<&str> {
    let (model, rest) = line.split_once(" Model · ")?;
    let (effort, rest) = rest.split_once(" · ")?;
    let (capacity, occupancy) = rest.split_once(" context · ctx ")?;
    let (bar, pct) = occupancy.split_once(' ')?;
    let pct = pct.split_whitespace().next()?.strip_suffix('%')?.parse::<u8>().ok()?;
    let size = capacity.strip_suffix(['M', 'K', 'k'])?.parse::<u32>().ok()?;
    if size == 0
        || pct > 100
        || model.is_empty()
        || model.chars().count() > MAX_OBSERVED_MODEL_CHARS
        || !model.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:/".contains(c))
        || effort.is_empty()
        || !effort.chars().all(|c| c.is_ascii_alphabetic())
        || bar.chars().count() < 3
        || !bar.chars().all(|c| ('░'..='▓').contains(&c) || c == '█')
    {
        return None;
    }
    Some(model)
}

/// Observed model from the bottom-most explicit CLI TUI status bar ONLY. A qualifying bar
/// (NBSP-normalized) starts with `Model:`, stays within one status line (<=160 chars) and is
/// a combination of at least two known status segments (`Model`/`Context`/`Thinking`/`Skill`/
/// `Out`/`cwd`/`Effort`/`Mode`), e.g. `Model: zcode/GLM-5.3[1m] | Thinking: high | Skill:
/// none | Out: 52.2 t/s`. Ordinary output that merely contains `Model: A | B` never matches.
pub(crate) fn parse_tui_status_bar_model(raw_screen: &str) -> Option<String> {
    // Use only the bottom row and require a nearby input shortcut. A pasted
    // model example in the conversation is not authoritative.
    let mut footer = raw_screen.lines().rev().map(str::trim).filter(|line| !line.is_empty());
    if let Some(last) = footer.next()
        && let Some(model) = qoder_footer_model(&nbsp_normalize(last))
        && footer.take(8).any(|line| crate::pty_input::qoder_mode_status(line).is_some() || line == "? for shortcuts")
    {
        return Some(model.to_string());
    }
    const BAR_SEGMENTS: &[&str] = &["model", "context", "thinking", "skill", "out", "cwd", "effort", "mode"];
    for raw_line in raw_screen.lines().rev() {
        let norm = nbsp_normalize(raw_line);
        let t = norm.trim();
        if !t.starts_with("Model:") || t.len() > 160 {
            continue;
        }
        let segments: Vec<&str> = t.split(" | ").collect();
        let recognized = segments
            .iter()
            .filter(|s| {
                s.split_once(':')
                    .is_some_and(|(key, _)| BAR_SEGMENTS.contains(&key.trim().to_ascii_lowercase().as_str()))
            })
            .count();
        if segments.first().is_some_and(|s| s.starts_with("Model:")) && recognized >= 2 {
            let m = segments[0]["Model:".len()..].trim();
            if !m.is_empty() && m.chars().count() <= MAX_OBSERVED_MODEL_CHARS {
                return Some(m.to_string());
            }
        }
    }
    None
}

pub(crate) fn enrich_binding(core: &Core, binding: PairBinding) -> PairBindingView {
    let mut binding = binding;
    apply_live_elapsed(&mut binding, crate::runtime::now_ms());
    let mailbox = super::dialogue::view(&core.pair, &binding);
    let st = core.lock();
    let awareness_samples = binding.notice.as_ref().map(|n| n.samples.clone()).unwrap_or_default();
    let mut awareness = super::acknowledge::view(&st, &mut binding);
    let launch = match TargetKey::parse(&binding.main_addr) {
        Some(TargetKey::Terminal(id)) => st.pty_reg.terminals.get(&id).and_then(|t| t.scope.clone()),
        _ => None,
    };
    let main_live = match TargetKey::parse(&binding.main_addr) {
        Some(TargetKey::Agent(id)) => st.reg.agents.get(&id).is_some_and(|a| a.is_live()),
        Some(TargetKey::Terminal(id)) => st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()),
        None => false,
    };
    let custom_argv = !binding.spec.argv.is_empty();
    let (sub_live, sub_state, pending_permission, pending_question, sub_activity, sub_ctx, sub_model) =
        match binding.sub_addr.as_deref().and_then(parse_sub_target) {
            Some(TargetKey::Agent(id)) => {
                let a = st.reg.agents.get(&id);
                let act = st.transcripts.get(&id).and_then(extract_acp_live_activity);
                let ctx = a.and_then(|a| a.context_usage);
                (
                    a.is_some_and(is_acp_sub_healthy),
                    a.and_then(|a| a.status.as_ref().map(|s| s.state.clone())),
                    a.and_then(|a| a.pending_permission.clone()),
                    a.and_then(|a| a.pending_question.clone()),
                    act,
                    ctx,
                    a.and_then(acp_config_model),
                )
            }
            Some(TargetKey::Terminal(id)) => {
                let t = st.pty_reg.terminals.get(&id);
                let (act, ctx, model) = inspect_live_pty_screen(&st, id);
                (
                    t.is_some_and(|t| is_pty_sub_healthy(t, custom_argv)),
                    t.and_then(|t| t.status.as_ref().map(|s| s.state.clone())),
                    t.and_then(|t| t.pending_permission.clone()),
                    t.and_then(|t| t.pending_question.clone()),
                    act,
                    ctx,
                    model.map(|m| PairModelView { model: m, source: "cli_status_bar".into() }),
                )
            }
            None => (false, None, None, None, None, None, None),
        };
    let reviewer_custom_argv = binding.spec.reviewer.as_ref().is_some_and(|r| !r.argv.is_empty());
    let (reviewer_live, reviewer_state, reviewer_activity, rev_ctx) = match binding
        .reviewer_addr
        .as_deref()
        .and_then(parse_sub_target)
    {
        Some(TargetKey::Agent(id)) => {
            let a = st.reg.agents.get(&id);
            let act = st.transcripts.get(&id).and_then(extract_acp_live_activity);
            let ctx = a.and_then(|a| a.context_usage);
            (a.is_some_and(is_acp_sub_healthy), a.and_then(|a| a.status.as_ref().map(|s| s.state.clone())), act, ctx)
        }
        Some(TargetKey::Terminal(id)) => {
            let t = st.pty_reg.terminals.get(&id);
            let (act, ctx, _) = inspect_live_pty_screen(&st, id);
            (
                t.is_some_and(|t| is_pty_sub_healthy(t, reviewer_custom_argv)),
                t.and_then(|t| t.status.as_ref().map(|s| s.state.clone())),
                act,
                ctx,
            )
        }
        None => (false, None, None, None),
    };
    let sub_context_used =
        sub_ctx.as_ref().map(|c| c.used).filter(|&u| u > 0).unwrap_or(binding.total_usage.context_used);
    let sub_context_size =
        sub_ctx.as_ref().map(|c| c.size).filter(|&s| s > 0).unwrap_or(binding.total_usage.context_size);
    let reviewer_context_used =
        rev_ctx.as_ref().map(|c| c.used).filter(|&u| u > 0).unwrap_or(binding.reviewer_total_usage.context_used);
    let reviewer_context_size =
        rev_ctx.as_ref().map(|c| c.size).filter(|&s| s > 0).unwrap_or(binding.reviewer_total_usage.context_size);
    drop(st);
    if let Some(ms) = super::acknowledge::hook_failure_newer(
        &core.paths,
        &binding.main_addr,
        launch.as_deref(),
        binding.bound_ms,
        awareness.last_hook_ms,
        awareness.delivered_ms,
    ) {
        awareness.hook_issue = Some("core_unreachable".into());
        awareness.last_hook_failure_ms = Some(ms);
    }
    let (drift_files, guard_stats) = core.pair.guard_awareness_snapshot(&binding.main_addr);
    awareness.local_edit_drift_files = drift_files;
    awareness.guard_stats = guard_stats;
    // Undelivered binding reminder (armed hook window or queued ACP notice prompt). Probed
    // only while the onboarding protocol has not been delivered; a delivered reminder is None
    // and never implies a dispatch (see `activeDispatchId` / `totalDispatches`). The queued
    // epoch must match the current binding (a stale superseded epoch reports nothing), and
    // both maps are probed only after `drop(st)` — never while holding `core.lock()` — matching
    // `cancel_mid_turn_bind_notice`'s ordering (no simultaneous hold, deadlock-free).
    let bind_notice = (binding.full_spec_injected_epoch < binding.binding_epoch)
        .then(|| {
            let armed = core
                .pair
                .mid_turn_bind_pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&binding.main_addr)
                .is_some_and(|e| e.binding_epoch == binding.binding_epoch);
            if armed {
                Some("armed".into())
            } else if core
                .pair
                .mid_turn_notices
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&binding.main_addr)
                .is_some_and(|epoch| *epoch == binding.binding_epoch)
            {
                Some("queued".into())
            } else {
                None
            }
        })
        .flatten();

    let (busy_op, busy_phase, busy_elapsed_ms) = match core.pair.active_op_snapshot(&binding.main_addr) {
        Some((op, phase, elapsed)) => (Some(op), Some(phase), Some(elapsed)),
        None => (None, None, None),
    };
    let mut view = PairBindingView {
        mailbox,
        awareness_samples,
        awareness: Some(awareness),
        active_task: None,
        binding,
        main_live,
        sub_live,
        sub_state,
        sub_model,
        bind_notice,
        sub_activity,
        sub_context_used,
        sub_context_size,
        reviewer_live,
        reviewer_state,
        reviewer_activity,
        reviewer_context_used,
        reviewer_context_size,
        pending_permission,
        pending_question,
        busy_op,
        busy_phase,
        busy_elapsed_ms,
    };
    view.active_task = task_view(core, &view);
    view
}

fn task_view(core: &Core, view: &PairBindingView) -> Option<super::types::PairTaskView> {
    let b = &view.binding;
    let r = b.history.last()?;
    let task_id = r.task_id.as_deref().unwrap_or(&r.id);
    let running = b.active_dispatch_id.is_some();
    if b.active_dispatch_id.as_ref().is_some_and(|id| id != &r.id) {
        return None;
    }
    let waiting = view.pending_permission.is_some() || view.pending_question.is_some();
    let owned = b.takeover.is_some();
    let checkout = r.worktree.as_ref().filter(|dir| Some(*dir) == b.active_worktree.as_ref());
    let repair = super::isolation::repairable_status(&r.status);
    let pending = r.status == "pending";
    let phase = if waiting {
        "blocked"
    } else if running && r.by_main {
        "finishing"
    } else if running {
        b.status.as_str()
    } else if r.status == "merged" && r.landed.as_ref().is_some_and(|l| l.worktree_applied) {
        "applied"
    } else if owned && repair {
        "taken_over"
    } else {
        &r.status
    };
    let mut actions: Vec<String> = Vec::new();
    if r.candidate.is_some() || r.patch_file.is_some() || !r.external_patches.is_empty() {
        actions.push("diff".into())
    }
    if r.attempt_base.is_some() && r.candidate.is_some() {
        actions.push("attempt".into())
    }
    if checkout.is_some() && (running || repair || pending) {
        actions.push("live".into())
    }
    // Same predicate the RPC enforces: only a steerable worker-turn stage of the live dispatch
    // advertises `steer` (never during pin/review, N2/#7) — bound to the exact displayed
    // dispatch record (review finding 8).
    let can_steer = running
        && !waiting
        && !owned
        && view.sub_live
        && view.sub_state.as_deref() == Some("working")
        && core.pair.can_steer_worker(&b.main_addr, Some(&r.id));
    if can_steer {
        actions.push("steer".into())
    }
    if let Some(mail) = &view.mailbox {
        if mail.can_reply {
            actions.extend(["inbox".into(), "reply".into()]);
        }
        if mail.can_resume {
            actions.push("resume".into());
        }
    }
    if !running && !waiting {
        if checkout.is_some() && pending && r.candidate.is_some() {
            if r.evidence_issues.is_empty() {
                actions.push("merge".into());
                if r.candidate.as_ref().is_some_and(|c| c.provider_repos.is_empty()) {
                    actions.push("merged".into());
                }
            }
            actions.push("reject".into());
        }
        // A stale base (target moved past the pinned candidate base) makes `rebase` the
        // natural next step for commit-mode task-branch candidates — same predicate the
        // `pair.rebase` RPC enforces.
        let rebaseable = r.candidate.as_ref().is_some_and(|c| c.branch.is_some() && c.provider_repos.is_empty());
        let owner_moved = pending
            && checkout.is_some()
            && crate::checkpoint::run_git_bytes(Path::new(&b.cwd), &["rev-parse", "HEAD"], &[], None)
                .ok()
                .map(|v| String::from_utf8_lossy(&v).trim().to_string())
                .is_some_and(|head| r.candidate.as_ref().is_some_and(|c| c.base_commit != head));
        let provider_rebase = r.candidate.as_ref().is_some_and(|c| !c.provider_repos.is_empty())
            && r.worktree.as_deref().is_some_and(|dir| crate::worktree::provider::supports_rebase(Path::new(dir)));
        if checkout.is_some()
            && ((rebaseable && (r.status == "manual_required" || owner_moved))
                || (provider_rebase && (pending || r.status == "manual_required")))
        {
            actions.push("rebase".into());
        }
        if checkout.is_some()
            && repair
            && view.sub_state.as_deref() != Some("working")
            && view.reviewer_state.as_deref() != Some("working")
        {
            if owned && r.status == "manual_required" {
                actions.push("merged".into());
            }
            actions.push(if owned { "finish" } else { "takeover" }.into());
        }
        if r.status != "rolled_back"
            && (r.landed.is_some()
                || (checkout.is_some() && (repair || pending))
                || (r.worktree.is_none() && r.pre_ref.is_some()))
        {
            actions.push("rollback".into());
        }
    }
    Some(super::types::PairTaskView {
        dispatch_id: r.id.clone(),
        task_id: task_id.into(),
        phase: phase.into(),
        next_actions: actions,
        round: b.history.iter().rev().take_while(|h| h.task_id.as_deref().unwrap_or(&h.id) == task_id).count(),
        exec_cwd: checkout.map(|dir| {
            Path::new(dir).join(b.active_worktree_subdir.as_deref().unwrap_or("")).to_string_lossy().into_owned()
        }),
    })
}

/// True once context usage reaches the warm-reuse ceiling percentage.
fn context_at_limit(used: u64, size: u64) -> bool {
    const WARM_CONTEXT_MAX_PCT: u64 = 65;
    size != 0 && u128::from(used) * 100 >= u128::from(size) * u128::from(WARM_CONTEXT_MAX_PCT)
}

/// Only use a current reading. Cumulative billing from an older process is not a live window.
pub(super) fn context_full(st: &State, target: TargetKey) -> bool {
    let usage = match target {
        TargetKey::Agent(id) => st.reg.agents.get(&id).and_then(|a| a.context_usage),
        TargetKey::Terminal(id) => inspect_live_pty_screen(st, id).1,
    };
    usage.is_some_and(|u| context_at_limit(u.used, u.size))
}

pub(super) fn inspect_live_pty_screen(
    st: &State,
    tid: u32,
) -> (Option<String>, Option<AcpContextUsage>, Option<String>) {
    let Some(scr) = st.screens.get(&tid) else {
        return (None, None, None);
    };
    let raw = crate::stitch::text(&scr.screen_rows());
    if raw.trim().is_empty() {
        return (None, None, None);
    }
    (extract_pty_screen_activity(&raw), parse_tui_screen_context_usage(&raw), parse_tui_status_bar_model(&raw))
}

fn extract_acp_live_activity(tr: &Transcript) -> Option<String> {
    for entry in tr.entries().iter().rev().take(12) {
        match entry {
            Entry::ToolCall { title, status, .. } if !title.trim().is_empty() => {
                let s = if status.trim().is_empty() {
                    title.trim().to_string()
                } else {
                    format!("{} ({})", title.trim(), status.trim())
                };
                return Some(clip_one_line(&s, MAX_ACTIVITY_CHARS));
            }
            Entry::Thought { text, .. } if !text.trim().is_empty() => {
                let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("thinking…");
                return Some(clip_one_line(&format!("Thinking: {line}"), MAX_ACTIVITY_CHARS));
            }
            Entry::Assistant { text, .. } if !text.trim().is_empty() => {
                let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
                return Some(clip_one_line(line, MAX_ACTIVITY_CHARS));
            }
            _ => {}
        }
    }
    None
}

/// Extracts a concise 1-line live activity summary from a coding CLI's PTY screen (`cursor-agent`,
/// `grok`, `codex`, `claude`, `agy`), skipping TUI borders, empty input prompts, and shortcut bars.
pub(crate) fn extract_pty_screen_activity(raw_screen: &str) -> Option<String> {
    const SPINNERS: &[char] =
        &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏', '✻', '✽', '✢', '✳', '◐', '◓', '◑', '◒'];
    let mut spinner_status: Option<String> = None;
    let mut milestone_action: Option<String> = None;
    let mut fallback_line: Option<String> = None;

    for raw_line in raw_screen.lines().rev() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || is_tui_chrome_line(trimmed) {
            continue;
        }
        let first_ch = trimmed.chars().next().unwrap_or(' ');
        if SPINNERS.contains(&first_ch) {
            if spinner_status.is_none() {
                let rest = trimmed[first_ch.len_utf8()..].trim();
                let left_col = split_wide_spacer(rest);
                if !left_col.is_empty() {
                    spinner_status = Some(left_col.to_string());
                }
            }
            continue;
        }
        for marker in ["◈ ", "⏺ ", "• ", "◆ ", "▪ "] {
            if let Some(after) = trimmed.strip_prefix(marker) {
                let clean = split_wide_spacer(after.trim());
                if !clean.is_empty() && milestone_action.is_none() {
                    milestone_action = Some(clean.to_string());
                }
                break;
            }
        }
        if milestone_action.is_some() && spinner_status.is_some() {
            break;
        }
        if fallback_line.is_none() && !trimmed.starts_with('┃') && !trimmed.starts_with("❯ ") {
            let clean = split_wide_spacer(trimmed);
            if clean.chars().count() >= 4 {
                fallback_line = Some(clean.to_string());
            }
        }
    }

    let combined = match (spinner_status, milestone_action) {
        (Some(sp), Some(act)) if !act.eq_ignore_ascii_case(&sp) => format!("{sp} · {act}"),
        (Some(sp), _) => sp,
        (None, Some(act)) => act,
        (None, None) => fallback_line?,
    };
    Some(clip_one_line(&combined, MAX_ACTIVITY_CHARS))
}

fn split_wide_spacer(s: &str) -> &str {
    let s = s.strip_suffix("[stop]").map(str::trim_end).unwrap_or(s);
    match s.find("    ") {
        Some(idx) if idx >= 3 => s[..idx].trim_end(),
        _ => s.trim(),
    }
}

fn is_tui_chrome_line(t: &str) -> bool {
    if t.starts_with("╭")
        || t.starts_with("╰")
        || t.starts_with("┌")
        || t.starts_with("└")
        || t.starts_with("───")
        || t.starts_with("│")
        || t.starts_with("› Ask ")
        || t.starts_with("← for agents")
        || t.starts_with("enter/esc latest")
        || t.starts_with("Shift+Tab:")
        || t.starts_with("Enter:expand")
        || t.contains("│ [Dashboard]")
        || t.contains("[Pair Dispatch ")
        || t.contains("<herdr2-handoff")
        || t.contains("<pair-result>")
        || (t.starts_with('{') && t.contains("\"dispatchId\"") && t.contains("\"workerCheck\""))
        || crate::pty_input::qoder_mode_status(t).is_some()
        || t.strip_prefix('>').is_some_and(|s| s.trim() == "Type your message or @path/to/file")
    {
        return true;
    }
    // Codex footer status bar (`GPT-6.2-Sol high fast · weekly ... · Context 11% used ...`).
    if t.contains(" · weekly ") && t.contains("Context ") {
        return true;
    }
    // Agent TUI shortcut / permission mode footers (Claude/ZCode bottom bars such as
    // `⏵⏵ bypass permissions on (shift+tab to cycle)   ? for shortcuts`) and ZCode-style
    // segmented status bars (`Model: … | Thinking: … | Skill: … | Out: …`, NBSP-separated)
    // are chrome, never activity.
    let norm = nbsp_normalize(t);
    let lower = norm.to_ascii_lowercase();
    if qoder_footer_model(&norm).is_some()
        || norm.starts_with("⏵⏵")
        || norm.starts_with("▷▷")
        || lower.starts_with("model: ") && norm.contains(" | ")
        || lower.starts_with("context: ") && (norm.contains(" | cwd:") || lower.contains("%)"))
        || lower.starts_with("thinking: ") && norm.contains(" | ")
        || lower.contains("? for shortcuts")
        || lower.contains("esc to interrupt")
        || lower.contains("esc to cancel")
        || lower.contains("ctrl+c to cancel")
        || lower.contains("bypass permissions on")
        || lower.contains("auto-accept edits on")
        || lower.contains("accept edits on")
        || lower.contains("plan mode on")
        || (lower.contains("shift+tab") && (lower.contains("cycle") || lower.contains("mode")))
    {
        return true;
    }
    false
}

fn clip_one_line(s: &str, max_chars: usize) -> String {
    let single = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        return single;
    }
    let mut out: String = single.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Parses live context window occupancy from a CLI TUI screen, such as:
/// - `cursor-agent` / `grok` top bar: `main ~/repo   100k / 500k │ [Dashboard]` or `93.4k / 200k`
/// - `cursor-agent` / `grok` spinner + border: `13m34s ⇣100k [stop]` + `Grok 4.7 @ 500k`
pub(crate) fn parse_tui_screen_context_usage(raw_screen: &str) -> Option<AcpContextUsage> {
    let mut arrow_used: Option<u64> = None;
    let mut model_cap: Option<u64> = None;

    for line in raw_screen.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for w in tokens.windows(3) {
            if w[1] == "/"
                && (has_km_suffix(w[0]) || has_km_suffix(w[2]))
                && let (Some(used), Some(size)) = (parse_compact_token_num(w[0]), parse_compact_token_num(w[2]))
                && size >= 8_000
                && used <= size.saturating_mul(2)
            {
                return Some(AcpContextUsage { used, size });
            }
        }
        for tok in &tokens {
            if let Some(rest) = tok.strip_prefix('⇣').or_else(|| tok.strip_prefix('↓'))
                && has_km_suffix(rest)
                && let Some(u) = parse_compact_token_num(rest)
            {
                arrow_used = Some(u);
            }
        }
        for w in tokens.windows(2) {
            if w[0] == "@"
                && has_km_suffix(w[1])
                && let Some(cap) = parse_compact_token_num(w[1])
                && cap >= 8_000
            {
                model_cap = Some(cap);
            }
        }
        for tok in &tokens {
            if let Some((_, after_at)) = tok.rsplit_once('@')
                && has_km_suffix(after_at)
                && let Some(cap) = parse_compact_token_num(after_at)
                && cap >= 8_000
            {
                model_cap = Some(cap);
            }
        }
    }
    if let Some(used) = arrow_used.filter(|&u| u > 0) {
        return Some(AcpContextUsage { used, size: model_cap.unwrap_or(0) });
    }
    None
}

fn has_km_suffix(raw: &str) -> bool {
    let clean = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
    clean.ends_with(['k', 'K', 'm', 'M'])
}

pub(crate) fn parse_compact_token_num(raw: &str) -> Option<u64> {
    let clean = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
    if clean.is_empty() {
        return None;
    }
    let (num_part, mult) = if let Some(n) = clean.strip_suffix(['k', 'K']) {
        (n, 1_000.0)
    } else if let Some(n) = clean.strip_suffix(['m', 'M']) {
        (n, 1_000_000.0)
    } else {
        (clean, 1.0)
    };
    let val: f64 = num_part.parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    Some((val * mult).round() as u64)
}

/// Discovers the `agent-host` `usage.json` file for `(cwd, terminal_created_ms)`.
pub(crate) fn discover_agent_host_usage_file(
    home: &Path,
    cwd: &str,
    terminal_created_ms: u64,
    dispatch_floor_ms: u64,
) -> Option<std::path::PathBuf> {
    let sessions_root = home.join(".grok/agent-host/sessions");
    let rd = fs::read_dir(&sessions_root).ok()?;
    let cwd_norm = fs::canonicalize(cwd)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| cwd.trim_end_matches(['/', '\\']).to_string());

    let mut best_dir: Option<(u64, u64, std::path::PathBuf)> = None;
    for ent in rd.flatten() {
        let dir = ent.path();
        let Ok(meta_raw) = fs::read_to_string(dir.join("meta.json")) else { continue };
        let Ok(mv) = serde_json::from_str::<Value>(&meta_raw) else { continue };
        let updated_ms = mv["updatedAtMs"].as_u64().unwrap_or(0);
        if dispatch_floor_ms > 0 && updated_ms > 0 && updated_ms.saturating_add(5_000) < dispatch_floor_ms {
            continue;
        }
        let ws_matches = mv["workspacePaths"].as_array().is_some_and(|arr| {
            arr.iter().filter_map(Value::as_str).any(|w| {
                let wn = fs::canonicalize(w)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| w.trim_end_matches(['/', '\\']).to_string());
                wn == cwd_norm
            })
        });
        if !ws_matches {
            continue;
        }
        let created_ms = mv["createdAtMs"].as_u64().unwrap_or(0);
        // Reject older sibling sessions created long before this sub-agent terminal spawned.
        if terminal_created_ms > 0 && created_ms > 0 && created_ms.saturating_add(15_000) < terminal_created_ms {
            continue;
        }
        let dist = created_ms.abs_diff(terminal_created_ms);
        let better = match &best_dir {
            None => true,
            Some((best_dist, best_upd, _)) => dist < *best_dist || (dist == *best_dist && updated_ms > *best_upd),
        };
        if better {
            best_dir = Some((dist, updated_ms, dir));
        }
    }

    let (_, _, session_dir) = best_dir?;
    let usage_path = session_dir.join("usage.json");
    usage_path.is_file().then_some(usage_path)
}

pub(crate) fn count_agent_host_turns(usage_path: &Path) -> usize {
    let Ok(raw) = fs::read_to_string(usage_path) else { return 0 };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else { return 0 };
    v["turns"].as_array().map_or(0, Vec::len)
}

/// Discovers and parses exact per-turn API token usage from `~/.grok/agent-host/sessions/<sid>/usage.json`
/// (written by both `grok` v2 and `cursor-agent` backed by unified `agent-host`).
#[cfg(test)]
pub(crate) fn collect_agent_host_turn_usage(
    home: &Path,
    cwd: &str,
    terminal_created_ms: u64,
    dispatch_floor_ms: u64,
) -> Option<(PairTokenUsage, Option<AcpContextUsage>)> {
    let usage_path = discover_agent_host_usage_file(home, cwd, terminal_created_ms, dispatch_floor_ms)?;
    parse_agent_host_usage_file(&usage_path, dispatch_floor_ms)
}

/// Boundary-scoped variant: skips `turns_seen` recorded before sending when reading the same
/// `usage.json` file, avoiding any `-2000ms` lookback overlap across fast follow-ups.
pub(crate) fn collect_agent_host_turn_usage_since(
    home: &Path,
    cwd: &str,
    terminal_created_ms: u64,
    boundary: &super::cli_telemetry::CliTurnBoundary,
) -> Option<(PairTokenUsage, Option<AcpContextUsage>)> {
    let usage_path = discover_agent_host_usage_file(home, cwd, terminal_created_ms, boundary.sent_ms)?;
    let skip_turns = if boundary.agent_host_usage_path.as_deref() == Some(usage_path.as_path()) {
        boundary.agent_host_turns_seen
    } else {
        0
    };
    let floor_ms = if skip_turns > 0 { 0 } else { boundary.sent_ms };
    parse_agent_host_usage_file_since(&usage_path, skip_turns, floor_ms)
}

#[cfg(test)]
pub(crate) fn parse_agent_host_usage_file(
    usage_path: &Path,
    dispatch_floor_ms: u64,
) -> Option<(PairTokenUsage, Option<AcpContextUsage>)> {
    parse_agent_host_usage_file_since(usage_path, 0, dispatch_floor_ms)
}

pub(crate) fn parse_agent_host_usage_file_since(
    usage_path: &Path,
    skip_turns: usize,
    dispatch_floor_ms: u64,
) -> Option<(PairTokenUsage, Option<AcpContextUsage>)> {
    let raw = fs::read_to_string(usage_path).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let turns = v["turns"].as_array()?;

    let mut uncached_in_sum = 0u64;
    let mut cached_sum = 0u64;
    let mut cache_write_sum = 0u64;
    let mut out_sum = 0u64;
    let mut cost_sum = 0.0f64;
    let mut has_cost = false;
    let mut last_raw_in = 0u64;
    let mut model_id = v["session"]["primaryModelId"].as_str().unwrap_or("").to_string();
    let mut matched_any = false;

    for t in turns.iter().skip(skip_turns) {
        let ended_ms = t["endedAt"].as_str().map(crate::pty_transcript::parse_ts_ms).unwrap_or(0);
        if dispatch_floor_ms > 0 && ended_ms > 0 && ended_ms < dispatch_floor_ms {
            continue;
        }
        matched_any = true;
        let raw_in = t["inputTokens"].as_u64().unwrap_or(0);
        let out = t["outputTokens"].as_u64().unwrap_or(0);
        let cache_write = t["cacheCreationTokens"].as_u64().unwrap_or(0);
        let cached = t["cachedReadTokens"].as_u64().unwrap_or(0) + cache_write;
        let total = t["totalTokens"].as_u64().unwrap_or(0);
        // In `agent-host`, `totalTokens == inputTokens + outputTokens` (i.e. `inputTokens` includes
        // `cachedReadTokens`). Store uncached input in `input_tokens` so `input_tokens + cached_read_tokens`
        // equals total prompt tokens without double-counting.
        let uncached_in =
            if total > 0 && raw_in.saturating_add(out) == total && raw_in >= cached { raw_in - cached } else { raw_in };
        uncached_in_sum = uncached_in_sum.saturating_add(uncached_in);
        cached_sum = cached_sum.saturating_add(cached);
        cache_write_sum = cache_write_sum.saturating_add(cache_write);
        out_sum = out_sum.saturating_add(out);
        if let Some(c) = t["costUsd"]
            .as_f64()
            .or_else(|| t["costUSD"].as_f64())
            .or_else(|| t["cost"].as_f64())
            .filter(|n| n.is_finite() && *n > 0.0)
        {
            cost_sum += c;
            has_cost = true;
        }
        if raw_in > 0 {
            last_raw_in = raw_in;
        }
        if let Some(m) = t["primaryModelId"].as_str().filter(|s| !s.is_empty()) {
            model_id = m.to_string();
        }
    }
    if !matched_any {
        return None;
    }
    let ctx_size = model_id
        .rsplit_once('@')
        .and_then(|(_, suffix)| has_km_suffix(suffix).then(|| parse_compact_token_num(suffix)).flatten())
        .or_else(|| super::cli_cost::lookup_model_pricing(&model_id).map(|r| r.default_context_window))
        .unwrap_or(0);
    let ctx_usage = (last_raw_in > 0).then_some(AcpContextUsage { used: last_raw_in, size: ctx_size });
    let mut usage = PairTokenUsage {
        input_tokens: uncached_in_sum,
        cached_read_tokens: cached_sum,
        cache_write_tokens: cache_write_sum,
        output_tokens: out_sum,
        context_used: last_raw_in,
        context_size: ctx_size,
        cost_usd: has_cost.then_some(cost_sum),
        model: (!model_id.trim().is_empty()).then_some(model_id),
        ..Default::default()
    };
    super::cli_cost::populate_estimated_cost(&mut usage, None);
    Some((usage, ctx_usage))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filters_cli_footer_noise_and_parses_status_bar_model() {
        // Verbatim ZCode bottom status bar: every space (including around `|`) is U+00A0.
        let bar = "Model:\u{00a0}zcode/GLM-5.3[1m]\u{00a0}|\u{00a0}Thinking:\u{00a0}high\u{00a0}|\u{00a0}Skill:\u{00a0}none\u{00a0}|\u{00a0}Out:\u{00a0}52.2\u{00a0}t/s";
        let screen = format!(
            "\
   ⠹ Thinking… 12s                       13m34s ⇣100k [stop]
  Use Model: gpt-5 to fix the parser
  ⏵⏵ bypass permissions on (shift+tab to cycle)   ? for shortcuts
{bar}
"
        );
        let act = extract_pty_screen_activity(&screen).expect("activity parsed");
        assert!(act.contains("Thinking… 12s"), "{act}");
        for noise in ["bypass permissions", "esc to interrupt", "Model:", "GLM-5.3", "shift+tab"] {
            assert!(!act.contains(noise), "activity leaked footer noise {noise:?}: {act}");
        }
        assert_eq!(parse_tui_status_bar_model(&screen).as_deref(), Some("zcode/GLM-5.3[1m]"));

        // Ordinary content never qualifies: a bare `Model: A | B` line lacks a second known
        // status segment, and mid-screen mentions lose to the bottom-most real bar.
        assert!(parse_tui_status_bar_model("Model: gpt-5 | notes from the discussion").is_none());
        assert!(parse_tui_status_bar_model("Model: gpt-5").is_none());
        let bar2 = "Model:\u{00a0}zcode/GLM-5.3[1m]\u{00a0}|\u{00a0}Context:\u{00a0}45%\u{00a0}(23k/200k)";
        let screen2 = format!("Model: gpt-5 | Thinking: high\n{bar2}\n");
        assert_eq!(parse_tui_status_bar_model(&screen2).as_deref(), Some("zcode/GLM-5.3[1m]"));
        // ASCII-space bars from other CLI layouts still parse.
        assert_eq!(
            parse_tui_status_bar_model("Model: claude-opus | Context: 45% (23k/200k) | cwd: /w").as_deref(),
            Some("claude-opus")
        );
    }

    #[test]
    fn qoder_model_is_a_footer_observation_not_an_activity_or_token_count() {
        let bar = "DeepSeek-Flash Model · Max · 1M context · ctx ░░░░░░░░░░ 1% · /private/repo";
        let screen = format!(
            "▪ 221\n  {{\"dispatchId\":\"dp_1\",\"workerCheck\":{{}}}}\n ? for shortcuts\n───\n Default Shift+Tab to Accept Edits   ⠹ Updating from 1 to 2\n───\n >   Type your message or @path/to/file\n───\n {bar}\n"
        );
        assert_eq!(extract_pty_screen_activity(&screen).as_deref(), Some("221"));
        assert_eq!(parse_tui_status_bar_model(&screen).as_deref(), Some("DeepSeek-Flash"));
        assert!(parse_tui_screen_context_usage(&screen).is_none());
        assert!(parse_tui_status_bar_model(bar).is_none());
        assert!(parse_tui_status_bar_model(&format!("{screen}another line")).is_none());
        assert!(parse_tui_status_bar_model(&screen.replace("1%", "101%")).is_none());
        assert!(parse_tui_status_bar_model(&screen.replace("░░░", "abc")).is_none());
    }

    #[test]
    fn live_elapsed_ticks_only_for_the_active_dispatch() {
        let record = |id: &str, status: &str, created: u64| {
            json!({"id": id, "status": status, "taskTitle": "t", "task": "t",
                   "summary": "s", "createdMs": created, "elapsedMs": 0})
        };
        let mut b: PairBinding = serde_json::from_value(json!({
            "mainAddr": "t1", "cwd": "/w", "spec": {"agent": "codex"},
            "boundMs": 1, "updatedMs": 1, "activeDispatchId": "dp1",
            "history": [record("dp1", "dispatching", 1_000)]
        }))
        .unwrap();
        apply_live_elapsed(&mut b, 139_000);
        assert_eq!(b.history[0].elapsed_ms, 138_000, "in-flight dispatch elapsed must tick");
        apply_live_elapsed(&mut b, 140_000);
        assert_eq!(b.history[0].elapsed_ms, 139_000, "monotonic from createdMs");
        b.history[0].status = "pending".into();
        apply_live_elapsed(&mut b, 1_000_000);
        assert_eq!(b.history[0].elapsed_ms, 139_000, "completed records stay frozen");
        b.active_dispatch_id = None;
        b.history.push(serde_json::from_value(record("dp2", "dispatching", 2_000)).unwrap());
        apply_live_elapsed(&mut b, 500_000);
        assert_eq!(b.history[1].elapsed_ms, 0, "record outside the active dispatch is untouched");
    }

    #[test]
    fn extracts_cursor_and_codex_tui_activity_and_context_window() {
        let cursor_screen = "\
  main ~/W/K/AI2D/herdr2                                                   100k / 500k │ [Dashboard]
     ◈ Edited patch_file.rs, explored 2 files, 3 searches, ran 6 commands +278 -13
   ⠹ Thinking… 12s                                                         13m34s ⇣100k [stop]
  ╭───────────────────────────────────────────────────────────────────────────────────╮
  │ ❯ Build anything                                                                  │
  ╰──────────────────────────────────── Grok 4.7 @ 500k · Cursor (high) · always-approve ─╯
  Enter:expand  │  Ctrl+c:cancel
";
        let ctx = parse_tui_screen_context_usage(cursor_screen).expect("cursor context parsed");
        assert_eq!((ctx.used, ctx.size), (100_000, 500_000));
        let act = extract_pty_screen_activity(cursor_screen).expect("cursor activity parsed");
        assert!(act.contains("Thinking… 12s") && act.contains("Edited patch_file.rs"), "{act}");

        // Top bar scrolled off: fallback to `⇣100k` + `@ 500k` on bottom border.
        let bottom_only = "\
   ⠦ Responding… 8s                                                        4m10s ⇣92.5k [stop]
  ╰──────────────────────────────────── Grok 4.7 @ 500k · Cursor (high) ─╯
";
        let ctx2 = parse_tui_screen_context_usage(bottom_only).expect("bottom context fallback");
        assert_eq!((ctx2.used, ctx2.size), (92_500, 500_000));
    }

    #[test]
    fn parses_agent_host_usage_json_without_double_counting_cached_input() {
        let dir = std::env::temp_dir().join(format!("h2-agent-host-usage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let sdir = dir.join(".grok/agent-host/sessions/s1");
        fs::create_dir_all(&sdir).unwrap();
        let ws = dir.join("ws");
        fs::create_dir_all(&ws).unwrap();

        fs::write(
            sdir.join("meta.json"),
            json!({
                "sessionId": "s1",
                "createdAtMs": 1_796_787_630_000u64,
                "updatedAtMs": 1_796_789_507_000u64,
                "workspacePaths": [ws.display().to_string()]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            sdir.join("usage.json"),
            json!({
                "session": { "primaryModelId": "magpie/cursor/grok-4.7@500k" },
                "turns": [
                    {
                        "turnNumber": 1,
                        "endedAt": "2026-12-09T03:52:34Z",
                        "inputTokens": 99970,
                        "outputTokens": 469,
                        "cachedReadTokens": 99072,
                        "cacheCreationTokens": 0,
                        "totalTokens": 100439,
                        "primaryModelId": "magpie/cursor/grok-4.7@500k"
                    },
                    {
                        "turnNumber": 2,
                        "endedAt": "2026-12-09T04:11:47Z",
                        "inputTokens": 103109,
                        "outputTokens": 227,
                        "cachedReadTokens": 102784,
                        "cacheCreationTokens": 0,
                        "totalTokens": 103336,
                        "primaryModelId": "magpie/cursor/grok-4.7@500k"
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        // Floor after Turn 1 (`2026-12-09T04:00:00Z`) selects ONLY Turn 2.
        let floor_r2 = crate::pty_transcript::parse_ts_ms("2026-12-09T04:00:00Z");
        let (u, ctx) =
            collect_agent_host_turn_usage(&dir, ws.to_str().unwrap(), 1_796_787_627_000, floor_r2).expect("parsed");
        assert_eq!(u.input_tokens, 103109 - 102784);
        assert_eq!(u.cached_read_tokens, 102784);
        assert_eq!(u.output_tokens, 227);
        assert_eq!(u.input_tokens + u.cached_read_tokens, 103109);
        let ctx = ctx.expect("ctx");
        assert_eq!((ctx.used, ctx.size), (103109, 500_000));
        let _ = fs::remove_dir_all(&dir);
    }
}
