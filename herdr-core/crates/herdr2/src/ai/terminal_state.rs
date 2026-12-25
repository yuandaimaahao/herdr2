//! Semantic fallback arbitration for interactive PTY CLI agents that do not emit OSC 7501.
//!
//! Uses volatile-token normalization + local LRU caching (0 tokens on repeated screens) and
//! shares the canonical immutable `HERDR2_CONTROL_PLANE_SYSTEM` KV-cache prefix in stateless
//! `AiTaskTier::Nano` mode.

use super::client::extract_json_object;
use super::compact::{fingerprint_hex, normalize_for_fingerprint, redact_secrets, strip_and_dedup_lines};
use super::prompts::format_op_user_message;
use super::{AiCompleteRequest, AiConversationMode, AiRuntime, AiTaskTier};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

const MIN_CONFIDENCE_TO_OVERRIDE: f64 = 0.70;
const LOCAL_CACHE_TTL: Duration = Duration::from_secs(600);
const CLASSIFY_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PtyApprovalOption {
    pub label: String,
    pub key: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClassifyTerminalStateParams {
    /// Target machine (`--on`). Omit for local core (recommended for local VT arbitration).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// Optional local terminal address (`t1`) to synchronize structured blocked prompts onto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// Detected interactive CLI program key (e.g. `claude`, `codex`, `agy`, `opencode`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    /// Raw terminal window title (preserving spinners / status markers).
    #[serde(default)]
    pub raw_title: String,
    /// Bottom lines of the live terminal viewport (at most 15 lines kept).
    #[serde(default)]
    pub tail_lines: Vec<String>,
    /// Optional latest user prompt submitted to this session for task-completion context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_prompt: Option<String>,
    /// Preferred UI language (`zh-CN` / `en`) for concise `summary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClassifyTerminalStateResult {
    /// Whether AI arbitration was enabled & attempted (false when disabled/unconfigured/circuit open).
    pub used_ai: bool,
    /// Whether the verdict met confidence threshold and should override deterministic `"idle"`.
    pub accepted: bool,
    /// Whether result came from the 0-token local normalized cache.
    #[serde(default)]
    pub from_cache: bool,
    /// Classified state (`working`, `blocked`, `done`, `error`, or `idle`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Sub-kind when `blocked` (`permission`, `question`, `auth`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Calibrated model confidence (0.0..=1.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// Concise human-readable reason (<= 48 chars) for sidebar tooltip/subtitle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Concise semantic task title (<= 24 chars) for unnamed tab / sidebar subtitle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_title: Option<String>,
    /// One-sentence real-time progress summary (<= 96 chars) for zero-click hover tooltip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub micro_summary: Option<String>,
    /// Safe keystroke token (`"y"`, `"1"`, `"enter"`) to approve an unambiguous PTY permission prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve_key: Option<String>,
    /// Safe keystroke token (`"n"`, `"2"`, `"esc"`) to deny an unambiguous PTY permission prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny_key: Option<String>,
    /// Optional command or file path awaiting confirmation on a blocked PTY prompt (<= 80 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Optional structured interactive approval choices with whitelisted single-key tokens.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PtyApprovalOption>,
    /// Normalized bottom-of-screen fingerprint captured with this verdict for TOCTOU verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DistillCliPairReplyResult {
    pub reply: String,
    pub tokens_used: Option<u64>,
    pub cost_usd: Option<f64>,
    pub used_ai: bool,
}

fn clean_bounded(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("null") || s.eq_ignore_ascii_case("none") {
        return None;
    }
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        return None;
    }
    Some(clean.chars().take(max_chars).collect())
}

fn clean_summary(raw: Option<&str>) -> Option<String> {
    clean_bounded(raw, 48)
}

pub async fn classify_terminal_state(
    ai: &AiRuntime,
    params: ClassifyTerminalStateParams,
) -> ClassifyTerminalStateResult {
    if !ai.status_arbitration_enabled() {
        return ClassifyTerminalStateResult::default();
    }

    let raw_joined = params
        .tail_lines
        .iter()
        .rev()
        .take(20)
        .cloned()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    let compact_tail = strip_and_dedup_lines(&raw_joined, 20, 200, 2200);
    if compact_tail.trim().is_empty() && params.raw_title.trim().is_empty() {
        return ClassifyTerminalStateResult::default();
    }

    let lang =
        if params.language.as_deref().is_some_and(|l| l.to_ascii_lowercase().starts_with("zh")) { "zh" } else { "en" };
    let prog = params.program.as_deref().unwrap_or("").trim().to_ascii_lowercase();
    let compact_prompt = params
        .last_user_prompt
        .as_deref()
        .map(|s| strip_and_dedup_lines(s, 4, 160, 280))
        .filter(|s| !s.trim().is_empty());
    let norm_title = normalize_for_fingerprint(&params.raw_title);
    let norm_tail = normalize_for_fingerprint(&compact_tail);
    let norm_prompt = compact_prompt.as_deref().map(normalize_for_fingerprint).unwrap_or_default();
    let cache_key = format!("pty_status:{lang}:{prog}:{}", fingerprint_hex(&[&norm_title, &norm_prompt, &norm_tail]));

    let mut payload = json!({
        "program": prog,
        "raw_title": strip_and_dedup_lines(&params.raw_title, 1, 120, 120),
        "tail": compact_tail,
    });
    if let Some(ref p) = compact_prompt {
        payload["last_user_prompt"] = json!(p);
    }
    let user_prompt = format_op_user_message("pty_status", lang, &payload);

    let Some(resp) = ai
        .complete_bg(AiCompleteRequest {
            op: "pty_status".into(),
            tier: AiTaskTier::Nano,
            mode: AiConversationMode::StatelessSharedPrefix,
            user_prompt,
            max_tokens: 168,
            timeout: CLASSIFY_TIMEOUT,
            cache_key: Some(cache_key),
            cache_ttl: Some(LOCAL_CACHE_TTL),
            prompt_cache_bucket: Some("pty".into()),
            ..Default::default()
        })
        .await
    else {
        return ClassifyTerminalStateResult { used_ai: false, ..Default::default() };
    };

    let mut verdict = parse_verdict(&resp.content, resp.from_local_cache);
    verdict.screen_fingerprint = compute_pty_prompt_fingerprint(&raw_joined);
    if !resp.from_local_cache {
        if verdict.state.is_none() && verdict.confidence.is_none() {
            ai.record_parse_error("pty_status");
        } else if !verdict.accepted {
            ai.record_low_conf_reject("pty_status");
        }
    }
    verdict
}

/// Classifies the final assistant response of a completed ACP turn using the shared Core AI runtime
/// (`op = "pty_status"`, `AiTaskTier::Nano`, KV-cache shared prefix) to accurately arbitrate
/// whether the agent finished (`done`/`idle`) or stopped awaiting user input/choice (`blocked`).
pub async fn classify_acp_turn_state(
    ai: &AiRuntime,
    program: &str,
    last_user_prompt: Option<&str>,
    assistant_text: &str,
    language: Option<&str>,
) -> ClassifyTerminalStateResult {
    if !ai.status_arbitration_enabled() {
        return ClassifyTerminalStateResult::default();
    }

    let stripped = crate::status::strip_fenced_code_blocks(assistant_text);
    let prose_source = if stripped.trim().is_empty() { assistant_text } else { stripped.as_str() };
    let compact_tail = strip_and_dedup_lines(prose_source, 24, 220, 2200);
    if compact_tail.trim().is_empty() {
        return ClassifyTerminalStateResult::default();
    }

    let lang = if language.is_some_and(|l| l.to_ascii_lowercase().starts_with("zh")) { "zh" } else { "en" };
    let prog = program.trim().to_ascii_lowercase();
    let compact_prompt =
        last_user_prompt.map(|s| strip_and_dedup_lines(s, 4, 160, 280)).filter(|s| !s.trim().is_empty());
    let norm_tail = normalize_for_fingerprint(&compact_tail);
    let norm_prompt = compact_prompt.as_deref().map(normalize_for_fingerprint).unwrap_or_default();
    let cache_key = format!("acp_turn_status:{lang}:{prog}:{}", fingerprint_hex(&[&norm_prompt, &norm_tail]));

    let mut payload = json!({
        "program": prog,
        "raw_title": "ACP turn finished: return blocked (kind=question) ONLY if the agent paused asking the user a question/choice to proceed; return done if the agent completed the task without asking a blocking question",
        "tail": compact_tail,
    });
    if let Some(ref p) = compact_prompt {
        payload["last_user_prompt"] = json!(p);
    }
    let user_prompt = format_op_user_message("pty_status", lang, &payload);

    let Some(resp) = ai
        .complete_bg(AiCompleteRequest {
            op: "pty_status".into(),
            tier: AiTaskTier::Nano,
            mode: AiConversationMode::StatelessSharedPrefix,
            user_prompt,
            max_tokens: 112,
            timeout: CLASSIFY_TIMEOUT,
            cache_key: Some(cache_key),
            cache_ttl: Some(LOCAL_CACHE_TTL),
            prompt_cache_bucket: Some("pty".into()),
            ..Default::default()
        })
        .await
    else {
        return ClassifyTerminalStateResult { used_ai: false, ..Default::default() };
    };

    let verdict = parse_verdict(&resp.content, resp.from_local_cache);
    if !resp.from_local_cache {
        if verdict.state.is_none() && verdict.confidence.is_none() {
            ai.record_parse_error("pty_status");
        } else if !verdict.accepted {
            ai.record_low_conf_reject("pty_status");
        }
    }
    verdict
}

pub fn clean_safe_pty_key(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim().to_ascii_lowercase();
    match s.as_str() {
        "y" | "yes" => Some("y".into()),
        "n" | "no" => Some("n".into()),
        "1" => Some("1".into()),
        "2" => Some("2".into()),
        "3" => Some("3".into()),
        "4" => Some("4".into()),
        "5" => Some("5".into()),
        "enter" | "return" => Some("enter".into()),
        "esc" | "escape" => Some("esc".into()),
        _ => None,
    }
}

/// Validates either a single safe PTY approval key or a short navigation+confirm sequence
/// (such as `"down,enter"` for startup dialogs), rejecting arbitrary shell strings or commands.
pub fn clean_safe_pty_key_sequence(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if !s.contains(',') {
        return clean_safe_pty_key(Some(s));
    }
    let parts: Vec<&str> = s.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut normalized = Vec::with_capacity(parts.len());
    for part in parts {
        let lower = part.to_ascii_lowercase();
        let tok = match lower.as_str() {
            "up" | "down" | "left" | "right" | "tab" => lower,
            other => clean_safe_pty_key(Some(other))?,
        };
        normalized.push(tok);
    }
    Some(normalized.join(","))
}

/// Computes a volatile-token-normalized fingerprint of the bottom lines of a PTY screen
/// so interactive approvals can detect TOCTOU screen drift before injecting keystrokes.
pub fn compute_pty_prompt_fingerprint(raw_screen: &str) -> Option<String> {
    let stripped = strip_tui_chrome_fallback(raw_screen, 10);
    if stripped.trim().is_empty() {
        return None;
    }
    let norm = normalize_for_fingerprint(&stripped);
    if norm.trim().is_empty() {
        return None;
    }
    Some(fingerprint_hex(&[&norm]))
}

/// 0ms deterministic extraction of structured approval choices and target command/file
/// from a blocked PTY screen when Core AI is disabled or unconfigured.
pub fn extract_deterministic_pty_approval(raw_screen: &str) -> Option<(Option<String>, Vec<PtyApprovalOption>)> {
    let bottom = strip_tui_chrome_fallback(raw_screen, 10);
    if bottom.trim().is_empty() {
        return None;
    }
    let lines: Vec<&str> = bottom.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut target: Option<String> = None;
    let mut options: Vec<PtyApprovalOption> = Vec::new();

    for line in &lines {
        if target.is_none() {
            for prefix in ["Bash(", "Run ", "Execute ", "Edit(", "Write(", "Command: ", "File: "] {
                if let Some(idx) = line.find(prefix) {
                    let snippet = line[idx..].trim();
                    let redacted = redact_secrets(snippet);
                    target = clean_bounded(Some(&redacted), 80);
                    break;
                }
            }
        }
        let trimmed = line.trim_start_matches(['❯', '>', '*', '•', '-']).trim();
        for num in ["1", "2", "3", "4"] {
            let dot = format!("{num}.");
            let paren = format!("{num})");
            if let Some(rest) = trimmed.strip_prefix(&dot).or_else(|| trimmed.strip_prefix(&paren)) {
                let label = rest.trim();
                if !label.is_empty() && options.len() < 4 && !options.iter().any(|o| o.key == num) {
                    options.push(PtyApprovalOption {
                        label: clean_bounded(Some(label), 36).unwrap_or_else(|| format!("Option {num}")),
                        key: num.to_string(),
                    });
                }
            }
        }
    }

    if options.is_empty() {
        let lower = bottom.to_ascii_lowercase();
        let last_lower =
            lines.last().copied().unwrap_or("").trim_end_matches([':', '>', '?', ' ']).to_ascii_lowercase();
        if last_lower.ends_with("[y/n]")
            || last_lower.ends_with("(y/n)")
            || lower.contains("[y/n]")
            || lower.contains("(y/n)")
        {
            options.push(PtyApprovalOption { label: "Approve (y)".into(), key: "y".into() });
            options.push(PtyApprovalOption { label: "Deny (n)".into(), key: "n".into() });
        }
    }

    if options.is_empty() {
        return None;
    }
    Some((target, options))
}

/// Strips box-drawing TUI chrome and blank noise from raw terminal screen output as a 0ms fallback.
pub fn strip_tui_chrome_fallback(raw: &str, max_lines: usize) -> String {
    let cleaned: Vec<String> = raw
        .lines()
        .map(|l| {
            l.trim_matches(|c: char| {
                matches!(
                    c,
                    '│' | '┃'
                        | '╭'
                        | '╮'
                        | '╯'
                        | '╰'
                        | '┌'
                        | '┐'
                        | '└'
                        | '┘'
                        | '─'
                        | '━'
                        | '═'
                        | '║'
                        | '╔'
                        | '╗'
                        | '╚'
                        | '╝'
                ) || c.is_whitespace()
            })
            .trim()
            .to_string()
        })
        .filter(|l| !l.is_empty() && !l.chars().all(|c| matches!(c, '─' | '━' | '═' | '-' | '·' | '•')))
        .collect();
    let start = cleaned.len().saturating_sub(max_lines);
    cleaned[start..].join("\n")
}

/// Distills a finished CLI sub-agent's raw terminal tail into a clean summary reply (+ visible footer usage)
/// via `AiTaskTier::Nano`, degrading cleanly to deterministic TUI-chrome stripping when Core AI is disabled.
pub async fn distill_cli_pair_reply(
    ai: &AiRuntime,
    program: Option<&str>,
    task: &str,
    raw_tail: &str,
    language: Option<&str>,
) -> DistillCliPairReplyResult {
    let fallback_reply = strip_tui_chrome_fallback(raw_tail, 32);
    if fallback_reply.is_empty() || !ai.is_configured() || ai.is_circuit_open() {
        return DistillCliPairReplyResult { reply: fallback_reply, ..Default::default() };
    }
    let lang = if language.is_some_and(|l| l.to_ascii_lowercase().starts_with("zh")) { "zh" } else { "en" };
    let prog = program.unwrap_or("").trim().to_ascii_lowercase();
    let compact_tail = strip_and_dedup_lines(&fallback_reply, 40, 220, 3200);
    let compact_task = strip_and_dedup_lines(task, 6, 180, 480);
    let cache_key = format!(
        "pair_cli_digest:{lang}:{prog}:{}",
        fingerprint_hex(&[&normalize_for_fingerprint(&compact_task), &normalize_for_fingerprint(&compact_tail)])
    );
    let payload = json!({
        "program": prog,
        "task": compact_task,
        "tail": compact_tail,
    });
    let user_prompt = format_op_user_message("pair_cli_digest", lang, &payload);
    let Some(resp) = ai
        .complete_bg(AiCompleteRequest {
            op: "pair_cli_digest".into(),
            tier: AiTaskTier::Nano,
            mode: AiConversationMode::StatelessSharedPrefix,
            user_prompt,
            max_tokens: 256,
            timeout: CLASSIFY_TIMEOUT,
            cache_key: Some(cache_key),
            cache_ttl: Some(LOCAL_CACHE_TTL),
            prompt_cache_bucket: Some("pty".into()),
            ..Default::default()
        })
        .await
    else {
        return DistillCliPairReplyResult { reply: fallback_reply, ..Default::default() };
    };
    let Some(v) = extract_json_object(&resp.content) else {
        return DistillCliPairReplyResult { reply: fallback_reply, ..Default::default() };
    };
    let reply =
        v["reply"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or(fallback_reply);
    let tokens_used = v["tokens_used"].as_u64().filter(|&n| n > 0);
    let cost_usd = v["cost_usd"].as_f64().filter(|c| c.is_finite() && *c > 0.0);
    DistillCliPairReplyResult { reply, tokens_used, cost_usd, used_ai: true }
}

pub(crate) fn parse_verdict(raw: &str, from_cache: bool) -> ClassifyTerminalStateResult {
    let Some(v) = extract_json_object(raw) else {
        return ClassifyTerminalStateResult { used_ai: true, accepted: false, from_cache, ..Default::default() };
    };
    let state = v["state"]
        .as_str()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "working" | "blocked" | "done" | "error" | "idle"));
    let confidence = v["confidence"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
    let kind = v["kind"]
        .as_str()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "permission" | "question" | "auth"));
    let summary = clean_summary(v["summary"].as_str());
    let semantic_title = clean_bounded(v["semantic_title"].as_str(), 28);
    let micro_summary = clean_bounded(v["micro_summary"].as_str(), 96);
    let approve_key = clean_safe_pty_key(v["approve_key"].as_str());
    let deny_key = clean_safe_pty_key(v["deny_key"].as_str());
    let target = v["target"].as_str().map(redact_secrets).and_then(|s| clean_bounded(Some(&s), 80));
    let mut options = Vec::new();
    if let Some(arr) = v["options"].as_array() {
        for item in arr.iter().take(4) {
            if let Some(key) = clean_safe_pty_key(item["key"].as_str()) {
                let label = clean_bounded(item["label"].as_str(), 36).unwrap_or_else(|| format!("Option ({key})"));
                if !options.iter().any(|o: &PtyApprovalOption| o.key == key) {
                    options.push(PtyApprovalOption { label, key });
                }
            }
        }
    }
    let accepted = state.is_some() && confidence >= MIN_CONFIDENCE_TO_OVERRIDE;

    ClassifyTerminalStateResult {
        used_ai: true,
        accepted,
        from_cache,
        state,
        kind,
        confidence: Some(confidence),
        summary,
        semantic_title,
        micro_summary,
        approve_key,
        deny_key,
        target,
        options,
        screen_fingerprint: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_verdicts_and_rejects_low_confidence() {
        let ok = parse_verdict(
            r#"{"state":"blocked","kind":"question","confidence":0.92,"summary":"询问认证方案选型"}"#,
            false,
        );
        assert!(ok.used_ai && ok.accepted);
        assert_eq!(ok.state.as_deref(), Some("blocked"));
        assert_eq!(ok.kind.as_deref(), Some("question"));
        assert_eq!(ok.summary.as_deref(), Some("询问认证方案选型"));

        let low = parse_verdict(r#"{"state":"blocked","kind":"question","confidence":0.55,"summary":"maybe"}"#, false);
        assert!(low.used_ai && !low.accepted);

        let bad_state = parse_verdict(r#"{"state":"unknown","confidence":0.99}"#, false);
        assert!(!bad_state.accepted);
    }

    #[test]
    fn parses_structured_options_and_enforces_safe_key_whitelist() {
        let parsed = parse_verdict(
            r#"{
                "state":"blocked",
                "kind":"permission",
                "confidence":0.94,
                "summary":"请求执行测试命令",
                "approve_key":"1",
                "deny_key":"3",
                "target":"cargo test --locked",
                "options":[
                    {"label":"Allow once","key":"1"},
                    {"label":"Injected shell","key":"rm -rf /"},
                    {"label":"Deny","key":"3"}
                ]
            }"#,
            false,
        );
        assert!(parsed.accepted);
        assert_eq!(parsed.target.as_deref(), Some("cargo test --locked"));
        assert_eq!(
            parsed.options,
            vec![
                PtyApprovalOption { label: "Allow once".into(), key: "1".into() },
                PtyApprovalOption { label: "Deny".into(), key: "3".into() },
            ]
        );
        assert_eq!(clean_safe_pty_key_sequence(Some("down, enter")), Some("down,enter".into()));
        assert_eq!(clean_safe_pty_key_sequence(Some("rm -rf /")), None);
        assert_eq!(clean_safe_pty_key_sequence(Some("down,enter,up,down,enter")), None);
    }

    #[test]
    fn prompt_fingerprint_tolerates_timer_ticks_but_detects_screen_changes() {
        let s1 = "╭──────────────╮\n│ Run `git push`? │\n│ ❯ 1. Yes (03s) │\n│   2. No        │\n╰──────────────╯";
        let s2 = "╭──────────────╮\n│ Run `git push`? │\n│ ❯ 1. Yes (09s) │\n│   2. No        │\n╰──────────────╯";
        let s3 = "❯ \n  ? for shortcuts";
        let fp1 = compute_pty_prompt_fingerprint(s1).expect("fp1");
        let fp2 = compute_pty_prompt_fingerprint(s2).expect("fp2");
        let fp3 = compute_pty_prompt_fingerprint(s3).expect("fp3");
        assert_eq!(fp1, fp2);
        assert_ne!(fp1, fp3);

        let (target, opts) = extract_deterministic_pty_approval(s1).expect("deterministic options");
        assert!(target.as_deref().unwrap_or("").contains("Run `git push`"));
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0].key, "1");
        assert_eq!(opts[1].key, "2");
    }
}
