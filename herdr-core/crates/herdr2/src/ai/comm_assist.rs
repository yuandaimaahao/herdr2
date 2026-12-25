//! Core AI communication & PTY reliability assistants:
//! 1. Pre-delivery PTY prompt readiness gate (`pty_input_gate`) preventing accidental delivery
//!    into bare OS shells, startup gates, modal pickers, or full-screen editors.
//! 2. High-density wakeup beacon summarization (`wakeup_summary`) for oversized cross-agent payloads.
//! 3. Post-interrupt screen verification (`pty_interrupt_check`) resolving false `unknown` freezes.
//! 4. Generalized TUI footer token/context/cost & stage telemetry (`tui_telemetry`).
//!
//! Every helper starts with a 0ms deterministic fast-path and degrades cleanly when Core AI is
//! disabled, unconfigured, or circuit-broken.

use super::client::extract_json_object;
use super::compact::{fingerprint_hex, normalize_for_fingerprint, redact_secrets, strip_and_dedup_lines};
use super::prompts::format_op_user_message;
use super::terminal_state::strip_tui_chrome_fallback;
use super::{AiCompleteRequest, AiConversationMode, AiRuntime, AiTaskTier};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

const GATE_MIN_CONFIDENCE: f64 = 0.78;
const INTERRUPT_MIN_CONFIDENCE: f64 = 0.80;
const FAST_ASSIST_TIMEOUT: Duration = Duration::from_secs(3);
const ASSIST_CACHE_TTL: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PtyInputReadiness {
    Ready { used_ai: bool },
    NotReady { blocker: String, reason: String, used_ai: bool },
}

impl PtyInputReadiness {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WakeupAiSummary {
    pub intent: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_points: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PostInterruptVerdict {
    pub interrupted: bool,
    pub used_ai: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnStageSummary {
    /// `"explore"`, `"edit"`, `"verify"`, `"blocker"`, or `"summary"`.
    pub phase: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TuiTurnTelemetry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<TurnStageSummary>,
    #[serde(default)]
    pub used_ai: bool,
}

impl TuiTurnTelemetry {
    pub fn is_empty(&self) -> bool {
        self.tokens_used.is_none()
            && self.context_size.is_none()
            && self.context_percent.is_none()
            && self.cost_usd.is_none()
            && self.stages.is_empty()
    }
}

fn clean_one_line(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("null") || s.eq_ignore_ascii_case("none") {
        return None;
    }
    let collapsed: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!collapsed.is_empty()).then(|| collapsed.chars().take(max_chars).collect())
}

fn leaf_program_name(cmd: &str) -> String {
    let first = cmd.split_whitespace().next().unwrap_or("");
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    base.strip_suffix(".exe").unwrap_or(base).to_ascii_lowercase()
}

pub fn is_modal_editor_or_pager(foreground_cmd: Option<&str>) -> bool {
    let Some(cmd) = foreground_cmd else {
        return false;
    };
    matches!(
        leaf_program_name(cmd).as_str(),
        "vim" | "nvim" | "vi" | "nano" | "emacs" | "hx" | "helix" | "less" | "more" | "man" | "top" | "htop" | "btop"
    )
}

pub fn is_bare_shell_program(foreground_cmd: Option<&str>) -> bool {
    let Some(cmd) = foreground_cmd else {
        return false;
    };
    matches!(
        leaf_program_name(cmd).as_str(),
        "bash" | "zsh" | "fish" | "sh" | "dash" | "ksh" | "csh" | "tcsh" | "pwsh" | "powershell" | "cmd"
    )
}

/// Heuristic check for an unmistakable OS shell prompt at the bottom of a terminal screen
/// when a managed coding-agent CLI process has exited back to its parent shell.
pub fn looks_like_bare_shell_tail(raw_screen: &str) -> bool {
    let stripped = strip_tui_chrome_fallback(raw_screen, 6);
    let Some(last) = stripped.lines().rev().map(str::trim).find(|l| !l.is_empty()) else {
        return false;
    };
    if crate::templates::is_cli_prompt_ready(raw_screen) {
        return false;
    }
    // Typical shell prompts: `user@host:~/dir$`, `~/repo %`, `[user@host dir]$`, `PS C:\repo>`, `bash-5.2$`
    if (last.starts_with("PS ") && last.ends_with('>'))
        || last.starts_with("bash-")
        || last.starts_with("zsh")
        || last.ends_with(":~$")
        || last.ends_with("]$")
        || last.ends_with("]#")
    {
        return true;
    }
    let has_user_host = last.contains('@') && (last.contains(':') || last.contains('~'));
    has_user_host && (last.ends_with('$') || last.ends_with('%') || last.ends_with('#'))
}

/// Checks whether a PTY terminal is safely parked at an agent's main input prompt before
/// `communication::delivery` injects a queued message.
pub async fn check_pty_input_ready(
    ai: &AiRuntime,
    program: Option<&str>,
    is_managed_agent: bool,
    foreground_cmd: Option<&str>,
    raw_title: &str,
    raw_screen: &str,
) -> PtyInputReadiness {
    if is_modal_editor_or_pager(foreground_cmd) {
        return PtyInputReadiness::NotReady {
            blocker: "editor".into(),
            reason: "modal editor or pager owns terminal foreground".into(),
            used_ai: false,
        };
    }
    if raw_screen.trim().is_empty() {
        return PtyInputReadiness::Ready { used_ai: false };
    }
    if crate::templates::is_pty_startup_dialog(raw_screen) {
        return PtyInputReadiness::NotReady {
            blocker: "startup_gate".into(),
            reason: "interactive startup confirmation dialog on screen".into(),
            used_ai: false,
        };
    }
    if crate::templates::is_cli_prompt_ready(raw_screen) {
        return PtyInputReadiness::Ready { used_ai: false };
    }
    if is_managed_agent
        && (is_bare_shell_program(foreground_cmd) || foreground_cmd.is_none())
        && looks_like_bare_shell_tail(raw_screen)
    {
        return PtyInputReadiness::NotReady {
            blocker: "bare_shell".into(),
            reason: "managed agent exited back to a bare OS shell prompt".into(),
            used_ai: false,
        };
    }
    if !is_managed_agent || !ai.status_arbitration_enabled() {
        return PtyInputReadiness::Ready { used_ai: false };
    }

    let compact_tail = strip_and_dedup_lines(raw_screen, 16, 200, 1800);
    if compact_tail.trim().is_empty() {
        return PtyInputReadiness::Ready { used_ai: false };
    }
    let prog = program.unwrap_or("").trim().to_ascii_lowercase();
    let fg = foreground_cmd.unwrap_or("").trim().to_ascii_lowercase();
    let norm_tail = normalize_for_fingerprint(&compact_tail);
    let norm_title = normalize_for_fingerprint(raw_title);
    let cache_key = format!("pty_gate:{prog}:{fg}:{}", fingerprint_hex(&[&norm_title, &norm_tail]));

    let payload = json!({
        "program": prog,
        "foreground": fg,
        "raw_title": strip_and_dedup_lines(raw_title, 1, 120, 120),
        "tail": compact_tail,
    });
    let user_prompt = format_op_user_message("pty_input_gate", "en", &payload);
    let Some(resp) = ai
        .complete_bg(AiCompleteRequest {
            op: "pty_input_gate".into(),
            tier: AiTaskTier::Nano,
            mode: AiConversationMode::StatelessSharedPrefix,
            user_prompt,
            max_tokens: 96,
            timeout: FAST_ASSIST_TIMEOUT,
            cache_key: Some(cache_key),
            cache_ttl: Some(ASSIST_CACHE_TTL),
            prompt_cache_bucket: Some("pty".into()),
            ..Default::default()
        })
        .await
    else {
        return PtyInputReadiness::Ready { used_ai: false };
    };

    let Some(v) = extract_json_object(&resp.content) else {
        if !resp.from_local_cache {
            ai.record_parse_error("pty_input_gate");
        }
        return PtyInputReadiness::Ready { used_ai: true };
    };
    let ready = v["ready"].as_bool().unwrap_or(true);
    let confidence = v["confidence"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
    let blocker = v["blocker"]
        .as_str()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|b| matches!(b.as_str(), "bare_shell" | "startup_gate" | "modal_dialog" | "editor"));
    if !ready
        && confidence >= GATE_MIN_CONFIDENCE
        && let Some(blocker) = blocker
    {
        let reason = clean_one_line(v["reason"].as_str(), 64).unwrap_or_else(|| blocker.clone());
        return PtyInputReadiness::NotReady { blocker, reason, used_ai: true };
    }
    if !ready && !resp.from_local_cache {
        ai.record_low_conf_reject("pty_input_gate");
    }
    PtyInputReadiness::Ready { used_ai: true }
}

/// Generates a cached, secret-redacted high-density wakeup summary for cross-agent messages
/// that exceed inline PTY paste limits, returning `None` when Core AI is off or unavailable.
pub async fn summarize_wakeup_beacon(
    ai: &AiRuntime,
    sender: &str,
    kind: &str,
    rendered_body: &str,
    language: Option<&str>,
) -> Option<WakeupAiSummary> {
    if rendered_body.trim().is_empty() || !ai.is_configured() || ai.is_circuit_open() {
        return None;
    }
    let snap = ai.config_snapshot();
    if !snap.enabled || !snap.semantic_summary {
        return None;
    }
    let redacted = if snap.redact_secrets { redact_secrets(rendered_body) } else { rendered_body.to_string() };
    let excerpt = strip_and_dedup_lines(&redacted, 48, 200, 3200);
    if excerpt.trim().is_empty() {
        return None;
    }
    let lang = if language.or(snap.language.as_deref()).is_some_and(|l| l.to_ascii_lowercase().starts_with("zh"))
        || super::agent_digest::has_cjk(&excerpt)
    {
        "zh"
    } else {
        "en"
    };
    let cache_key = format!("wakeup_sum:{lang}:{kind}:{}", fingerprint_hex(&[&excerpt]));
    let payload = json!({
        "sender": sender,
        "kind": kind,
        "body": excerpt,
    });
    let user_prompt = format_op_user_message("wakeup_summary", lang, &payload);
    let resp = ai
        .complete_bg(AiCompleteRequest {
            op: "wakeup_summary".into(),
            tier: AiTaskTier::Nano,
            mode: AiConversationMode::StatelessSharedPrefix,
            user_prompt,
            max_tokens: 160,
            timeout: FAST_ASSIST_TIMEOUT,
            cache_key: Some(cache_key),
            cache_ttl: Some(ASSIST_CACHE_TTL),
            prompt_cache_bucket: Some("pty".into()),
            ..Default::default()
        })
        .await?;
    let v = extract_json_object(&resp.content)?;
    let intent = clean_one_line(v["intent"].as_str(), 120)?;
    let key_points = v["key_points"]
        .as_array()
        .map(|arr| arr.iter().take(3).filter_map(|item| clean_one_line(item.as_str(), 90)).collect::<Vec<_>>())
        .unwrap_or_default();
    Some(WakeupAiSummary { intent, key_points })
}

/// Deterministic fast-path check for unmistakable interrupt/cancel confirmation at the bottom
/// of a settled CLI terminal screen.
pub fn deterministic_post_interrupt_check(raw_screen: &str) -> Option<String> {
    if raw_screen.trim().is_empty() {
        return None;
    }
    let stripped = strip_tui_chrome_fallback(raw_screen, 10);
    if stripped.trim().is_empty() {
        return None;
    }
    let lower = stripped.to_ascii_lowercase();
    let has_interrupt_marker = [
        "interrupted by user",
        "conversation interrupted",
        "turn interrupted",
        "request cancelled",
        "request canceled",
        "operation cancelled",
        "operation canceled",
        "cancelled by user",
        "canceled by user",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
        || stripped.lines().any(|l| {
            let t = l.trim();
            t == "^C"
                || t.starts_with("^C ")
                || t.eq_ignore_ascii_case("interrupted")
                || t.eq_ignore_ascii_case("cancelled")
        });
    if !has_interrupt_marker {
        return None;
    }
    let prompt_ready =
        crate::templates::is_cli_prompt_ready(raw_screen)
            || stripped.lines().rev().take(3).any(|l| {
                matches!(l.trim(), "❯" | ">" | "›") || l.trim().starts_with("❯ ") || l.trim().starts_with("› ")
            });
    prompt_ready.then(|| "screen shows interrupt marker and ready prompt".into())
}

/// Verifies whether a settled terminal screen after an interrupt request confirms the active turn
/// actually stopped, reducing false `unknown` freezes when CLIs omit OSC 7501 reports.
pub async fn verify_post_interrupt_screen(
    ai: &AiRuntime,
    program: Option<&str>,
    raw_title: &str,
    raw_screen: &str,
    output_settled: bool,
) -> PostInterruptVerdict {
    if !output_settled || raw_screen.trim().is_empty() {
        return PostInterruptVerdict::default();
    }
    if let Some(reason) = deterministic_post_interrupt_check(raw_screen) {
        return PostInterruptVerdict { interrupted: true, used_ai: false, reason: Some(reason) };
    }
    if !ai.status_arbitration_enabled() {
        return PostInterruptVerdict::default();
    }
    let compact_tail = strip_and_dedup_lines(raw_screen, 16, 200, 1800);
    if compact_tail.trim().is_empty() {
        return PostInterruptVerdict::default();
    }
    let prog = program.unwrap_or("").trim().to_ascii_lowercase();
    let norm_tail = normalize_for_fingerprint(&compact_tail);
    let norm_title = normalize_for_fingerprint(raw_title);
    let cache_key = format!("pty_int:{prog}:{}", fingerprint_hex(&[&norm_title, &norm_tail]));
    let payload = json!({
        "program": prog,
        "raw_title": strip_and_dedup_lines(raw_title, 1, 120, 120),
        "tail": compact_tail,
    });
    let user_prompt = format_op_user_message("pty_interrupt_check", "en", &payload);
    let Some(resp) = ai
        .complete_bg(AiCompleteRequest {
            op: "pty_interrupt_check".into(),
            tier: AiTaskTier::Nano,
            mode: AiConversationMode::StatelessSharedPrefix,
            user_prompt,
            max_tokens: 96,
            timeout: FAST_ASSIST_TIMEOUT,
            cache_key: Some(cache_key),
            cache_ttl: Some(ASSIST_CACHE_TTL),
            prompt_cache_bucket: Some("pty".into()),
            ..Default::default()
        })
        .await
    else {
        return PostInterruptVerdict::default();
    };
    let Some(v) = extract_json_object(&resp.content) else {
        if !resp.from_local_cache {
            ai.record_parse_error("pty_interrupt_check");
        }
        return PostInterruptVerdict { interrupted: false, used_ai: true, reason: None };
    };
    let interrupted = v["interrupted"].as_bool().unwrap_or(false);
    let confidence = v["confidence"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
    if interrupted && confidence >= INTERRUPT_MIN_CONFIDENCE {
        return PostInterruptVerdict {
            interrupted: true,
            used_ai: true,
            reason: clean_one_line(v["reason"].as_str(), 64),
        };
    }
    if interrupted && !resp.from_local_cache {
        ai.record_low_conf_reject("pty_interrupt_check");
    }
    PostInterruptVerdict { interrupted: false, used_ai: true, reason: None }
}

fn parse_compact_tokens(tok: &str) -> Option<u64> {
    let clean = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
    if clean.is_empty() {
        return None;
    }
    let (num, mult) = if let Some(n) = clean.strip_suffix(['k', 'K']) {
        (n, 1_000.0)
    } else if let Some(n) = clean.strip_suffix(['m', 'M']) {
        (n, 1_000_000.0)
    } else {
        (clean, 1.0)
    };
    let v: f64 = num.parse().ok()?;
    (v.is_finite() && v > 0.0).then(|| (v * mult).round() as u64)
}

/// 0ms deterministic extraction of visible TUI footer metrics (`tokens_used`, `context_size`,
/// `context_percent`, `cost_usd`) and high-level turn activity stages from a CLI screen.
pub fn extract_deterministic_tui_telemetry(raw_screen: &str) -> TuiTurnTelemetry {
    let mut out = TuiTurnTelemetry::default();
    if raw_screen.trim().is_empty() {
        return out;
    }
    if let Some(ctx) = crate::pair::live_status::parse_tui_screen_context_usage(raw_screen) {
        if ctx.used > 0 {
            out.tokens_used = Some(ctx.used);
        }
        if ctx.size > 0 {
            out.context_size = Some(ctx.size);
            out.context_percent = Some(((ctx.used as f64 / ctx.size as f64) * 100.0).clamp(0.0, 100.0));
        }
    }

    let lines: Vec<&str> = raw_screen.lines().collect();
    let footer_start = lines.len().saturating_sub(12);
    for line in &lines[footer_start..] {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for (idx, raw_tok) in tokens.iter().enumerate() {
            let trimmed = raw_tok.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | '·' | '|'));
            if out.cost_usd.is_none()
                && let Some(num) = trimmed.strip_prefix('$')
                && let Ok(cost) = num.parse::<f64>()
                && cost.is_finite()
                && (0.0..10_000.0).contains(&cost)
                && cost > 0.0
            {
                out.cost_usd = Some(cost);
            }
            if out.context_percent.is_none()
                && let Some(pct_str) = trimmed.strip_suffix('%')
                && let Ok(pct) = pct_str.parse::<f64>()
                && pct.is_finite()
                && (0.0..=100.0).contains(&pct)
            {
                let prev = idx.checked_sub(1).and_then(|i| tokens.get(i)).copied().unwrap_or("").to_ascii_lowercase();
                let next = tokens.get(idx + 1).copied().unwrap_or("").to_ascii_lowercase();
                if prev.contains("ctx")
                    || prev.contains("context")
                    || next.starts_with("ctx")
                    || next.starts_with("context")
                    || next.starts_with("left")
                    || next.starts_with("used")
                {
                    let used_pct = if next.starts_with("left") || next.starts_with("remaining") {
                        (100.0 - pct).clamp(0.0, 100.0)
                    } else {
                        pct
                    };
                    out.context_percent = Some(used_pct);
                }
            }
            if out.tokens_used.is_none()
                && let Some(next) = tokens.get(idx + 1)
                && next.trim_matches(|c: char| !c.is_ascii_alphabetic()).eq_ignore_ascii_case("tokens")
                && let Some(toks) = parse_compact_tokens(trimmed)
            {
                out.tokens_used = Some(toks);
            }
        }
    }

    // Deterministic stage extraction across visible tool/command markers.
    let stripped = strip_tui_chrome_fallback(raw_screen, 48);
    let mut push_stage = |phase: &str, text: &str| {
        if let Some(clean) = clean_one_line(Some(&redact_secrets(text)), 72)
            && !out.stages.iter().any(|s| s.phase == phase && s.text == clean)
            && out.stages.len() < 4
        {
            out.stages.push(TurnStageSummary { phase: phase.to_string(), text: clean });
        }
    };
    for line in stripped.lines() {
        let t = line.trim().trim_start_matches(['⏺', '•', '●', '▸', '-']).trim();
        let lower = t.to_ascii_lowercase();
        if t.starts_with("Read(")
            || t.starts_with("Search(")
            || t.starts_with("Grep(")
            || lower.starts_with("explored ")
            || lower.starts_with("reading ")
        {
            push_stage("explore", t);
        } else if t.starts_with("Edit(")
            || t.starts_with("Write(")
            || t.starts_with("Update(")
            || lower.starts_with("edited ")
            || lower.starts_with("updated ")
        {
            push_stage("edit", t);
        } else if t.starts_with("Bash(")
            || t.starts_with("$ ")
            || lower.starts_with("ran ")
            || lower.contains("test result:")
            || lower.starts_with("cargo test")
            || lower.starts_with("bun test")
        {
            push_stage("verify", t);
        }
    }
    out
}

/// Extracts TUI footer usage metrics and turn stages, combining 0ms deterministic parsing with
/// an optional cached `Nano` Core AI pass when metrics or stages are missing.
pub async fn extract_tui_turn_telemetry(
    ai: &AiRuntime,
    program: Option<&str>,
    raw_screen: &str,
    allow_ai: bool,
) -> TuiTurnTelemetry {
    let mut out = extract_deterministic_tui_telemetry(raw_screen);
    if !allow_ai
        || raw_screen.trim().is_empty()
        || !ai.is_configured()
        || ai.is_circuit_open()
        || !ai.config_snapshot().semantic_summary
        || (out.tokens_used.is_some() && !out.stages.is_empty())
    {
        return out;
    }
    let compact_tail = strip_and_dedup_lines(&redact_secrets(raw_screen), 28, 200, 2400);
    if compact_tail.trim().is_empty() {
        return out;
    }
    let prog = program.unwrap_or("").trim().to_ascii_lowercase();
    let cache_key = format!("tui_tel:{prog}:{}", fingerprint_hex(&[&normalize_for_fingerprint(&compact_tail)]));
    let payload = json!({
        "program": prog,
        "tail": compact_tail,
    });
    let user_prompt = format_op_user_message("tui_telemetry", "en", &payload);
    let Some(resp) = ai
        .complete_bg(AiCompleteRequest {
            op: "tui_telemetry".into(),
            tier: AiTaskTier::Nano,
            mode: AiConversationMode::StatelessSharedPrefix,
            user_prompt,
            max_tokens: 180,
            timeout: FAST_ASSIST_TIMEOUT,
            cache_key: Some(cache_key),
            cache_ttl: Some(ASSIST_CACHE_TTL),
            prompt_cache_bucket: Some("pty".into()),
            ..Default::default()
        })
        .await
    else {
        return out;
    };
    let Some(v) = extract_json_object(&resp.content) else {
        if !resp.from_local_cache {
            ai.record_parse_error("tui_telemetry");
        }
        return out;
    };
    out.used_ai = true;
    if out.tokens_used.is_none() {
        out.tokens_used = v["tokens_used"].as_u64().filter(|&n| n > 0);
    }
    if out.context_percent.is_none() {
        out.context_percent = v["context_percent"].as_f64().filter(|p| p.is_finite() && (0.0..=100.0).contains(p));
    }
    if out.cost_usd.is_none() {
        out.cost_usd = v["cost_usd"].as_f64().filter(|c| c.is_finite() && *c > 0.0 && *c < 10_000.0);
    }
    if out.stages.is_empty()
        && let Some(arr) = v["stages"].as_array()
    {
        for item in arr.iter().take(4) {
            let phase = item["phase"]
                .as_str()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|p| matches!(p.as_str(), "explore" | "edit" | "verify" | "blocker" | "summary"));
            if let (Some(phase), Some(text)) = (phase, clean_one_line(item["text"].as_str(), 72)) {
                out.stages.push(TurnStageSummary { phase, text });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_gate_blocks_startup_dialogs_editors_and_bare_shell_dropouts() {
        assert!(is_modal_editor_or_pager(Some("/usr/bin/nvim src/main.rs")));
        assert!(is_bare_shell_program(Some("/bin/zsh")));
        assert!(!is_bare_shell_program(Some("claude")));

        let bare_shell = "Claude session exited.\nzzh0838@workstation:~/Work/herdr2$";
        assert!(looks_like_bare_shell_tail(bare_shell));

        let ready_claude = "❯ \n  ⏵⏵ bypass permissions on (shift+tab to cycle)   ? for shortcuts";
        assert!(!looks_like_bare_shell_tail(ready_claude));
    }

    #[test]
    fn deterministic_interrupt_check_recognizes_interrupted_prompt() {
        let interrupted_screen = "⏺ Running cargo test\n  Interrupted by user\n❯ \n  ? for shortcuts";
        assert!(deterministic_post_interrupt_check(interrupted_screen).is_some());

        let still_streaming = "⏺ Compiling herdr2 v2.1.3\n  Building [====>   ] 14/22";
        assert!(deterministic_post_interrupt_check(still_streaming).is_none());
    }

    #[test]
    fn deterministic_tui_telemetry_extracts_tokens_percent_cost_and_stages() {
        let screen = "\
⏺ Read(src/communication/delivery.rs)
⏺ Edit(src/communication/delivery.rs)
⏺ Bash(cargo test --locked)
  test result: ok. 12 passed; 0 failed
❯
  93.4k / 200k · 46.7% context · $0.18 · ? for shortcuts";
        let tel = extract_deterministic_tui_telemetry(screen);
        assert_eq!(tel.tokens_used, Some(93_400));
        assert_eq!(tel.context_size, Some(200_000));
        assert!((tel.context_percent.unwrap_or(0.0) - 46.7).abs() < 0.2);
        assert_eq!(tel.cost_usd, Some(0.18));
        assert_eq!(tel.stages.len(), 4);
        assert_eq!(tel.stages[0].phase, "explore");
        assert_eq!(tel.stages[1].phase, "edit");
        assert_eq!(tel.stages[2].phase, "verify");
        assert_eq!(tel.stages[3].phase, "verify");
    }

    #[tokio::test]
    async fn ai_gate_wakeup_interrupt_and_telemetry_work_with_mock_endpoint() {
        use crate::ai::AiSettingsSetParams;
        use crate::paths::Paths;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 8192];
                    loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let hdr = String::from_utf8_lossy(&buf[..hdr_end]);
                            let clen = hdr
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.trim()
                                        .eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())?
                                })
                                .unwrap_or(0);
                            if buf.len() >= hdr_end + 4 + clen {
                                break;
                            }
                        }
                    }
                    let req = String::from_utf8_lossy(&buf);
                    let content = if req.contains("\\\"op\\\":\\\"pty_input_gate\\\"") {
                        r#"{"ready":false,"blocker":"modal_dialog","confidence":0.91,"reason":"model picker open"}"#
                    } else if req.contains("\\\"op\\\":\\\"wakeup_summary\\\"") {
                        r#"{"intent":"修复 delivery.rs 的输入边界竞态","key_points":["检查裸 shell 提示符","补齐单元测试"]}"#
                    } else if req.contains("\\\"op\\\":\\\"pty_interrupt_check\\\"") {
                        r#"{"interrupted":true,"confidence":0.88,"reason":"returned to prompt after Ctrl+C"}"#
                    } else {
                        r#"{"tokens_used":42000,"context_percent":21.0,"cost_usd":0.07,"stages":[{"phase":"summary","text":"All checks passed"}]}"#
                    };
                    let body = serde_json::json!({
                        "id": "chatcmpl-test",
                        "object": "chat.completion",
                        "model": "mock-nano",
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 1200, "completion_tokens": 40, "prompt_tokens_details": {"cached_tokens": 1024}}
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let tmp = crate::test_tmp().join(format!("h2-comm-ai-{}", crate::platform::random_hex()));
        let paths = Paths {
            socket: tmp.join("core.sock"),
            holder_socket: tmp.join("holder.sock"),
            state: tmp.join("state"),
            config: tmp.join("config/config.toml"),
        };
        paths.create_dirs().unwrap();
        let rt = AiRuntime::open(&paths).unwrap();
        rt.update_settings(AiSettingsSetParams {
            enabled: Some(true),
            base_url: Some(format!("http://127.0.0.1:{port}/v1")),
            model: Some("mock-nano".into()),
            api_key: Some("sk-test-123456".into()),
            ..Default::default()
        })
        .await
        .unwrap();

        let gate = check_pty_input_ready(
            &rt,
            Some("claude"),
            true,
            Some("claude"),
            "Claude",
            "Select model:\n ❯ 1. Sonnet\n   2. Opus",
        )
        .await;
        assert_eq!(
            gate,
            PtyInputReadiness::NotReady {
                blocker: "modal_dialog".into(),
                reason: "model picker open".into(),
                used_ai: true,
            }
        );

        let sum =
            summarize_wakeup_beacon(&rt, "t1", "task.dispatch", "请修改 delivery.rs 并补充边界测试", Some("zh-CN"))
                .await
                .expect("wakeup summary");
        assert!(sum.intent.contains("delivery.rs"));
        assert_eq!(sum.key_points.len(), 2);

        let intr = verify_post_interrupt_screen(&rt, Some("codex"), "Codex", "Stopped active command.\n› ", true).await;
        assert!(intr.interrupted && intr.used_ai);

        let tel = extract_tui_turn_telemetry(&rt, Some("custom-cli"), "Custom CLI finished work.", true).await;
        assert_eq!(tel.tokens_used, Some(42_000));
        assert_eq!(tel.cost_usd, Some(0.07));
        assert_eq!(tel.stages.len(), 1);

        let _ = std::fs::remove_dir_all(tmp);
    }
}
