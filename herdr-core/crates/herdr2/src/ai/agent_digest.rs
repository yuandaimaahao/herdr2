//! Adaptive semantic naming and zero-click hover micro-summary for ACP & PTY agents.
//!
//! Produces an immediate 0ms deterministic baseline from structured transcripts or terminal
//! metadata, then optionally refines via Core AI (`op = "agent_digest"`, `AiTaskTier::Nano`)
//! sharing the byte-immutable `HERDR2_CONTROL_PLANE_SYSTEM` KV-cache prefix.
//!
//! Stability contract:
//! - `semantic_title` represents the session's **overall task identity**, anchored to
//!   substantive user turns (or a telling OSC title when no structured transcript exists).
//! - `micro_summary` represents **live turn progress** and updates freely as tools/status move.
//! - Tool calls, status transitions, screen scrolling, hover refreshes, and trivial follow-ups
//!   never churn an established `semantic_title`.

use super::client::extract_json_object;
use super::compact::{fingerprint_hex, strip_and_dedup_lines};
use super::prompts::format_op_user_message;
use super::{AiCompleteRequest, AiConversationMode, AiRuntime, AiTaskTier};
use crate::permissions::PublicPermission;
use crate::transcript::Entry;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

const DIGEST_CACHE_TTL: Duration = Duration::from_secs(300);
pub(crate) const DIGEST_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_RECENT_USER_TURNS: usize = 5;

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SummarizeAgentParams {
    /// Target agent or terminal address (`a1`, `t1`, name, or `machine/a1`).
    pub target: String,
    /// Preferred UI language (`zh-CN` / `en`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Optional client-inferred status (`working`, `blocked`, `done`, `idle`) for non-7501 PTY CLIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Skip AI call and return only deterministic summary when false (default true).
    #[serde(default = "default_true")]
    pub include_ai: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentDigestResult {
    pub address: String,
    /// Concise semantic task title (<= 28 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_title: Option<String>,
    /// One-sentence real-time progress micro-summary (<= 96 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub micro_summary: Option<String>,
    pub used_ai: bool,
    #[serde(default)]
    pub from_cache: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeterministicDigest {
    pub semantic_title: Option<String>,
    pub micro_summary: Option<String>,
    /// Initial conversation task hint (first meaningful substantive user prompt).
    pub initial_task_hint: String,
    /// Latest substantive user intent (skipping trivial follow-up commands when earlier recent turns exist).
    pub task_hint: String,
    /// Chronological list of the user's recent few turns (up to 5, oldest -> newest).
    pub recent_user_turns: Vec<String>,
    pub recent_steps: Vec<String>,
    /// Stable fingerprint of the substantive user intent (or telling OSC title / initial screen)
    /// that anchors `semantic_title` so tool calls, status changes, and log scrolling do not churn it.
    pub title_intent_fp: String,
    /// True when the digest came from structured `Entry::User` turns (higher authority than screen-only).
    pub from_transcript: bool,
}

/// Returns true when text contains CJK Unified Ideographs (used for language auto-detection when unspecified).
pub fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

/// Returns true when recent conversation entries prefer Chinese.
/// Prioritizes user and assistant turns so bursts of English tool calls (`read_file`, `cargo test`)
/// never flip a Chinese conversation's digest language to English.
pub fn entries_prefer_zh(entries: &[Entry]) -> bool {
    let mut saw_user_or_assistant = false;
    let mut user_checked = 0usize;
    let mut assistant_checked = 0usize;
    for entry in entries.iter().rev() {
        match entry {
            Entry::User { text, .. } if user_checked < 6 => {
                saw_user_or_assistant = true;
                user_checked += 1;
                if has_cjk(text) {
                    return true;
                }
            }
            Entry::Assistant { text, .. } if assistant_checked < 4 => {
                saw_user_or_assistant = true;
                assistant_checked += 1;
                if has_cjk(text) {
                    return true;
                }
            }
            _ => {}
        }
        if user_checked >= 6 && assistant_checked >= 4 {
            break;
        }
    }
    if saw_user_or_assistant {
        return false;
    }
    entries.iter().rev().take(12).any(|e| match e {
        Entry::ToolCall { title, .. } => has_cjk(title),
        Entry::Plan { items, .. } => items.iter().any(|i| has_cjk(i)),
        Entry::Error { message, .. } => has_cjk(message),
        _ => false,
    })
}

/// Strips leading `<herdr2-context-handoff>`, `<herdr2-handoff>`, `<h2 ...>` envelopes and normalizes whitespace.
pub fn strip_h2_envelope(raw: &str) -> String {
    let stripped = crate::transcript::strip_h2_envelope(raw);
    let mut s = stripped.trim();
    if s.starts_with("<h2 ")
        && let Some(end) = s.find('>')
    {
        s = &s[end + 1..];
        if let Some(close) = s.rfind("</h2>") {
            s = &s[..close];
        }
    }
    s.trim().to_string()
}

/// Strips inline XML/paste placeholders (`<pasted_content ...>`, `<image ...>`, `<user_request>`,
/// `<system-reminder>...</system-reminder>`, `[Image #1]`, `[Pasted text #1 ...]`).
fn strip_inline_markup_noise(raw: &str) -> String {
    let mut s = strip_paired_tag(raw, "system-reminder");
    for tag in ["<pasted_content", "<image", "<attachment", "<user_request", "</user_request", "<context", "</context"]
    {
        s = strip_single_tag(&s, tag);
    }
    for prefix in ["[Image #", "[Pasted text #"] {
        s = strip_bracket_placeholder(&s, prefix);
    }
    s
}

fn strip_paired_tag(raw: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find(&open) {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        if let Some(end) = after.find(&close) {
            rest = &after[end + close.len()..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn strip_single_tag(raw: &str, open_prefix: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find(open_prefix) {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        if let Some(end) = after.find('>') {
            rest = &after[end + 1..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn strip_bracket_placeholder(raw: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find(prefix) {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        if let Some(end) = after.find(']') {
            rest = &after[end + 1..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn clean_bounded(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let stripped = strip_inline_markup_noise(raw?);
    let s = stripped.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("null") || s.eq_ignore_ascii_case("none") {
        return None;
    }
    let trimmed = s.trim_matches(|c| matches!(c, '"' | '\'' | '`' | '“' | '”'));
    let clean: String = trimmed
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        return None;
    }
    let count = clean.chars().count();
    if count <= max_chars {
        Some(clean)
    } else {
        let mut out: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        Some(out)
    }
}

/// If `raw` begins with a CLI slash command (`/plan ...`, `/compact`), returns `(command, remainder)`.
fn split_leading_slash_command(raw: &str) -> Option<(&str, &str)> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let mut end = 1usize;
    for (idx, ch) in trimmed[1..].char_indices() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':') {
            end = 1 + idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end <= 1 {
        return None;
    }
    let cmd = &trimmed[..end];
    let rest = trimmed[end..].trim();
    // Avoid mistaking absolute Unix paths (`/home/user/foo.rs`) for slash commands.
    if rest.starts_with('/') || trimmed[end..].starts_with('/') {
        return None;
    }
    Some((cmd, rest))
}

fn is_meta_slash_command(cmd: &str) -> bool {
    matches!(
        cmd.to_ascii_lowercase().as_str(),
        "/compact"
            | "/clear"
            | "/new"
            | "/reset"
            | "/status"
            | "/help"
            | "/model"
            | "/models"
            | "/cost"
            | "/usage"
            | "/exit"
            | "/quit"
            | "/resume"
            | "/continue"
            | "/login"
            | "/logout"
            | "/init"
            | "/doctor"
            | "/memory"
            | "/vim"
            | "/config"
            | "/settings"
            | "/permissions"
            | "/context"
            | "/mcp"
            | "/hooks"
            | "/undo"
            | "/redo"
            | "/diff"
            | "/fast"
            | "/effort"
            | "/think"
            | "/thinking"
            | "/bug"
            | "/version"
            | "/rename"
            | "/export"
            | "/copy"
            | "/paste"
            | "/theme"
            | "/agents"
            | "/skills"
    )
}

fn is_low_signal_prompt_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with("```") || trimmed.starts_with("---") || trimmed.starts_with("===") {
        return true;
    }
    if (trimmed.starts_with('<') && trimmed.ends_with('>'))
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        return true;
    }
    let no_at = trimmed.strip_prefix('@').unwrap_or(trimmed);
    if !no_at.contains(' ')
        && (no_at.starts_with('/')
            || no_at.starts_with("~/")
            || no_at.starts_with("./")
            || no_at.starts_with("../")
            || (no_at.len() >= 3 && no_at.as_bytes()[1] == b':' && no_at.as_bytes()[2] == b'\\'))
    {
        return true;
    }
    false
}

pub(crate) fn first_meaningful_line(raw: &str) -> Option<String> {
    let cleaned_full = strip_inline_markup_noise(raw);
    let mut fallback: Option<String> = None;
    for line in cleaned_full.lines() {
        let mut trimmed = line.trim().trim_start_matches(['#', '-', '*', '>', ' ']).trim();
        if trimmed.is_empty() || trimmed.starts_with("```") || trimmed.starts_with("---") || trimmed.starts_with("===")
        {
            continue;
        }
        if let Some((cmd, rest)) = split_leading_slash_command(trimmed) {
            if is_meta_slash_command(cmd) && rest.is_empty() {
                continue;
            }
            if !rest.is_empty() && !is_meta_slash_command(cmd) {
                trimmed = rest;
            } else if is_meta_slash_command(cmd) {
                continue;
            }
        }
        if fallback.is_none() {
            fallback = Some(trimmed.to_string());
        }
        if !is_low_signal_prompt_line(trimmed) {
            return Some(trimmed.to_string());
        }
    }
    fallback
}

/// Returns true when a short user utterance is merely a generic confirmation, continuation,
/// choice selection, slash meta-command, or build/test/install follow-up that advances the
/// preceding task rather than introducing a new intent.
pub(crate) fn is_followup_meta_prompt(raw: &str) -> bool {
    let cleaned = strip_h2_envelope(raw);
    let stripped = strip_inline_markup_noise(&cleaned);
    let trimmed = stripped.trim().trim_end_matches(['.', '!', '?', '。', '！', '？', '~', '～', ' ', ',', '，', '、']);
    if trimmed.is_empty() {
        return true;
    }
    if let Some((cmd, rest)) = split_leading_slash_command(trimmed) {
        if is_meta_slash_command(cmd) {
            return true;
        }
        if rest.is_empty() {
            return true;
        }
    }
    if trimmed.chars().count() <= 1 {
        return true;
    }
    if trimmed.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ')' | '(' | '-' | ' ')) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "ok" | "okay"
            | "yes"
            | "yes please"
            | "yep"
            | "yeah"
            | "no"
            | "nope"
            | "go"
            | "go ahead"
            | "go for it"
            | "do it"
            | "ship it"
            | "continue"
            | "please continue"
            | "proceed"
            | "retry"
            | "try again"
            | "lgtm"
            | "looks good"
            | "sounds good"
            | "sure"
            | "thanks"
            | "thank you"
            | "thx"
            | "done"
            | "next"
            | "option 1"
            | "option 2"
            | "option 3"
            | "option a"
            | "option b"
            | "option c"
            | "choice 1"
            | "choice 2"
            | "choice 3"
            | "plan a"
            | "plan b"
            | "go with 1"
            | "go with 2"
            | "go with a"
            | "go with b"
            | "build"
            | "rebuild"
            | "build it"
            | "install"
            | "build and install"
            | "compile"
            | "test"
            | "run tests"
            | "run test"
            | "run it"
            | "run cargo test"
            | "fix it"
            | "still failing"
            | "still broken"
            | "check again"
            | "verify"
            | "commit"
            | "commit it"
            | "commit and push"
            | "push"
            | "git push"
            | "好"
            | "好的"
            | "好的，继续"
            | "好的继续"
            | "好的，开始吧"
            | "可以"
            | "可以的"
            | "可以，开始吧"
            | "可以，继续"
            | "行"
            | "行的"
            | "嗯"
            | "嗯嗯"
            | "是"
            | "是的"
            | "对"
            | "对的"
            | "继续"
            | "继续吧"
            | "继续排查"
            | "开始"
            | "开始吧"
            | "执行"
            | "执行吧"
            | "确认"
            | "同意"
            | "没问题"
            | "按这个来"
            | "就按这个"
            | "就按这个方案"
            | "按你说的办"
            | "就用这个"
            | "选1"
            | "选2"
            | "选3"
            | "选a"
            | "选b"
            | "选c"
            | "方案1"
            | "方案2"
            | "方案3"
            | "方案一"
            | "方案二"
            | "方案三"
            | "第一个"
            | "第二个"
            | "第三个"
            | "重试"
            | "再试一次"
            | "再试试"
            | "再试下"
            | "再来"
            | "再看看"
            | "再检查下"
            | "再检查一下"
            | "修一下"
            | "改一下"
            | "不对"
            | "还是报错"
            | "还有报错"
            | "还有问题"
            | "有报错"
            | "看下日志"
            | "看看日志"
            | "谢谢"
            | "编译"
            | "重新编译"
            | "编译一下"
            | "编一下"
            | "安装"
            | "编译安装"
            | "编译安装一下"
            | "编译安装最新版"
            | "编译安装最新版本"
            | "编译安装最新的版本"
            | "编译并安装"
            | "编译并安装最新版"
            | "编译并安装最新版本"
            | "测试"
            | "测试一下"
            | "测一下"
            | "跑测试"
            | "跑下测试"
            | "跑一下测试"
            | "再跑下测试"
            | "再跑一下测试"
            | "运行测试"
            | "跑一下单测"
            | "跑下单测"
            | "再跑一下单测"
            | "再跑下单测"
            | "再跑一遍"
            | "提交"
            | "提交吧"
            | "帮我提交"
            | "提交代码"
            | "推送"
            | "推一下"
            | "推送代码"
            | "提交并推送"
    ) {
        return true;
    }
    false
}

/// Pure, 0ms deterministic digest derived from structured ACP/PTY transcript entries.
/// Captures the opening goal (`initial_task_hint`), the user's recent few turns (`recent_user_turns`),
/// a stable `title_intent_fp` anchored only on substantive user turns, and latest execution steps.
pub fn build_deterministic_acp_digest(
    status: &str,
    turn: u64,
    pending_permission: Option<&PublicPermission>,
    entries: &[Entry],
    existing_title: Option<&str>,
    is_zh: bool,
) -> DeterministicDigest {
    let mut initial_task_hint = String::new();
    let mut all_user_turns: Vec<String> = Vec::new();
    let mut all_substantive_turns: Vec<String> = Vec::new();
    for entry in entries {
        if let Entry::User { text, .. } = entry {
            let clean = strip_h2_envelope(text);
            if let Some(line) = first_meaningful_line(&clean)
                && let Some(bounded) = clean_bounded(Some(&line), 120)
            {
                let is_meta = is_followup_meta_prompt(&clean) || is_followup_meta_prompt(&bounded);
                if !is_meta {
                    if initial_task_hint.is_empty() {
                        initial_task_hint = bounded.clone();
                    }
                    all_substantive_turns.push(bounded.clone());
                }
                all_user_turns.push(bounded);
            }
        }
    }
    if initial_task_hint.is_empty()
        && let Some(first) = all_user_turns.first()
    {
        initial_task_hint = first.clone();
    }
    let recent_user_turns: Vec<String> = if all_user_turns.len() > MAX_RECENT_USER_TURNS {
        all_user_turns.split_off(all_user_turns.len() - MAX_RECENT_USER_TURNS)
    } else {
        all_user_turns
    };
    let latest_raw_user = recent_user_turns.last().cloned().unwrap_or_default();
    let latest_substantive_user = all_substantive_turns.last().cloned().unwrap_or_else(|| {
        recent_user_turns
            .iter()
            .rev()
            .find(|u| !is_followup_meta_prompt(u))
            .cloned()
            .unwrap_or_else(|| latest_raw_user.clone())
    });
    let mut task_hint =
        if !latest_substantive_user.is_empty() { latest_substantive_user.clone() } else { initial_task_hint.clone() };
    if task_hint.is_empty()
        && let Some(et) = existing_title.and_then(|s| sanitize_semantic_title(Some(s), None))
    {
        task_hint = et;
    }

    let recent_substantive_slice: Vec<&str> =
        all_substantive_turns.iter().rev().take(MAX_RECENT_USER_TURNS).rev().map(String::as_str).collect();
    let title_intent_fp = if !recent_substantive_slice.is_empty() {
        let joined = recent_substantive_slice.join("\n");
        format!("turns:{}", fingerprint_hex(&[&initial_task_hint, &joined]))
    } else {
        String::new()
    };

    let semantic_title =
        clean_bounded((!latest_substantive_user.is_empty()).then_some(latest_substantive_user.as_str()), 22)
            .and_then(|s| sanitize_semantic_title(Some(&s), None))
            .or_else(|| existing_title.and_then(|s| sanitize_semantic_title(Some(s), None)))
            .or_else(|| {
                clean_bounded((!task_hint.is_empty()).then_some(task_hint.as_str()), 22)
                    .and_then(|s| sanitize_semantic_title(Some(&s), None))
            });

    let mut recent_steps: Vec<String> = Vec::new();
    let mut latest_user_idx: Option<usize> = None;
    let mut latest_tool: Option<(usize, String)> = None;
    let mut latest_plan: Option<(usize, String)> = None;
    let mut latest_assistant: Option<(usize, String)> = None;
    let mut latest_error: Option<(usize, String)> = None;
    let mut latest_checkpoint_files: Option<(usize, usize)> = None;

    let tail: Vec<&Entry> = entries.iter().rev().take(24).collect::<Vec<_>>().into_iter().rev().collect();
    for (idx, entry) in tail.into_iter().enumerate() {
        match entry {
            Entry::User { text, .. } => {
                let c = strip_h2_envelope(text);
                if let Some(line) = first_meaningful_line(&c)
                    && let Some(b) = clean_bounded(Some(&line), 90)
                {
                    latest_user_idx = Some(idx);
                    recent_steps.push(format!("user: {b}"));
                }
            }
            Entry::ToolCall { title, status: ts, .. } => {
                if let Some(b) = clean_bounded(Some(title), 72) {
                    latest_tool = Some((idx, b.clone()));
                    recent_steps.push(format!("tool({ts}): {b}"));
                }
            }
            Entry::Plan { items, .. } => {
                if let Some(first) = items.iter().find(|i| !i.trim().is_empty())
                    && let Some(b) = clean_bounded(Some(first), 72)
                {
                    latest_plan = Some((idx, b.clone()));
                    recent_steps.push(format!("plan: {b}"));
                }
            }
            Entry::Assistant { text, .. } => {
                if let Some(line) = first_meaningful_line(text)
                    && let Some(b) = clean_bounded(Some(&line), 90)
                {
                    latest_assistant = Some((idx, b.clone()));
                    recent_steps.push(format!("assistant: {b}"));
                }
            }
            Entry::Error { message, .. } => {
                if let Some(line) = first_meaningful_line(message)
                    && let Some(b) = clean_bounded(Some(&line), 90)
                {
                    latest_error = Some((idx, b.clone()));
                    recent_steps.push(format!("error: {b}"));
                }
            }
            Entry::Permission { title, outcome, .. } => {
                if let Some(b) = clean_bounded(Some(title), 72) {
                    recent_steps.push(format!("perm({outcome}): {b}"));
                }
            }
            Entry::Checkpoint { files, .. } if !files.is_empty() => {
                latest_checkpoint_files = Some((idx, files.len()));
            }
            _ => {}
        }
    }
    if recent_steps.len() > 10 {
        recent_steps = recent_steps.split_off(recent_steps.len() - 10);
    }

    let user_floor = latest_user_idx.unwrap_or(0);
    let current_turn_tool = latest_tool.as_ref().filter(|(i, _)| *i >= user_floor).map(|(_, s)| s.as_str());
    let current_turn_plan = latest_plan.as_ref().filter(|(i, _)| *i >= user_floor).map(|(_, s)| s.as_str());
    let current_turn_assistant = latest_assistant.as_ref().filter(|(i, _)| *i >= user_floor);
    let tool_after_assistant = match (&latest_tool, &latest_assistant) {
        (Some((ti, ts)), Some((ai, _))) if ti > ai && *ti >= user_floor => Some(ts.as_str()),
        (Some((ti, ts)), None) if *ti >= user_floor => Some(ts.as_str()),
        _ => None,
    };

    let micro_summary = if let Some(perm) = pending_permission {
        let label =
            clean_bounded(Some(&perm.title), 64).or_else(|| perm.kind.clone()).unwrap_or_else(|| "permission".into());
        Some(if is_zh { format!("等待审批：{label}") } else { format!("Waiting approval: {label}") })
    } else if status == "error" {
        let err = latest_error
            .map(|(_, e)| e)
            .unwrap_or_else(|| if is_zh { "执行异常".into() } else { "Execution error".into() });
        clean_bounded(Some(&if is_zh { format!("异常：{err}") } else { format!("Error: {err}") }), 90)
    } else if status == "working" {
        if let Some(tool) = current_turn_tool {
            clean_bounded(
                Some(&if is_zh {
                    format!("执行中：{tool}（第 {} 轮）", turn.max(1))
                } else {
                    format!("Running: {tool} (turn {})", turn.max(1))
                }),
                90,
            )
        } else if let Some(plan) = current_turn_plan {
            clean_bounded(Some(&if is_zh { format!("计划推进：{plan}") } else { format!("Plan: {plan}") }), 90)
        } else if !latest_raw_user.is_empty() {
            clean_bounded(
                Some(&if is_zh {
                    format!("处理中：{latest_raw_user}")
                } else {
                    format!("Working on: {latest_raw_user}")
                }),
                90,
            )
        } else {
            clean_bounded(
                Some(&if is_zh {
                    format!("思考与处理中（第 {} 轮）", turn.max(1))
                } else {
                    format!("Working on turn {}", turn.max(1))
                }),
                90,
            )
        }
    } else if let Some(tool) = tool_after_assistant {
        clean_bounded(Some(&if is_zh { format!("执行中：{tool}") } else { format!("Running: {tool}") }), 90)
    } else if let Some((ai, ans)) = current_turn_assistant {
        let suffix = latest_checkpoint_files
            .filter(|(ci, _)| *ci >= *ai || *ci >= user_floor)
            .map(|(_, n)| if is_zh { format!("（改动 {n} 个文件）") } else { format!(" ({n} files changed)") });
        let combined = match suffix {
            Some(s) => format!("{ans}{s}"),
            None => ans.clone(),
        };
        clean_bounded(Some(&combined), 90)
    } else if !latest_raw_user.is_empty() {
        clean_bounded(Some(&latest_raw_user), 90)
    } else if let Some((_, ans)) = latest_assistant {
        clean_bounded(Some(&ans), 90)
    } else if !task_hint.is_empty() {
        clean_bounded(Some(&task_hint), 90)
    } else {
        None
    };

    DeterministicDigest {
        semantic_title,
        micro_summary,
        initial_task_hint,
        task_hint,
        recent_user_turns,
        recent_steps,
        title_intent_fp,
        from_transcript: !recent_substantive_slice.is_empty(),
    }
}

fn is_auto_program_label(lower: &str) -> bool {
    matches!(
        lower,
        "terminal"
            | "终端"
            | "shell"
            | "zsh"
            | "bash"
            | "sh"
            | "fish"
            | "nu"
            | "nushell"
            | "dash"
            | "pwsh"
            | "powershell"
            | "powershell 7"
            | "windows powershell"
            | "cmd"
            | "claude"
            | "claude code"
            | "claude-code"
            | "codex"
            | "antigravity"
            | "antigravity cli"
            | "antigravity-cli"
            | "agy"
            | "agy.real"
            | "opencode"
            | "cursor"
            | "cursor-agent"
            | "pi"
            | "pig"
            | "omp"
            | "oh-my-pi"
            | "kimi"
            | "kimi code"
            | "kimi-code"
            | "kimi-cli"
            | "qwen"
            | "qwen code"
            | "qwen-code"
            | "gemini"
            | "gemini cli"
            | "gemini-cli"
            | "kiro"
            | "kiro-cli"
            | "qoder"
            | "qodercli"
            | "qodercn"
            | "qoder-cn"
            | "qoderclicn"
            | "qoder-cli-cn"
            | "qoder cn"
            | "copilot"
            | "github copilot"
            | "github-copilot"
            | "amp"
            | "grok"
            | "hermes"
            | "goose"
            | "crush"
            | "dsh"
            | "dsh-tui"
            | "deepseek"
            | "deepseek harness"
            | "zcode"
            | "zcode-cli"
            | "trae"
            | "trae cli"
            | "traecli"
            | "traex"
            | "trae-cli"
            | "mastra code"
            | "mastracode"
            | "command code"
            | "command-code"
            | "prime"
            | "prime-agent"
            | "empryo"
            | "muse"
            | "ollama"
            | "codebuddy"
            | "codebuddy-code"
            | "codebuddy-cli"
            | "cbc"
            | "glm"
            | "agent"
    )
}

fn is_startup_session_boilerplate(lower: &str) -> bool {
    let trimmed = lower.trim().trim_end_matches(['.', '…', ':', '!', '?', ' ', '。', '！', '？']);
    if matches!(
        trimmed,
        "会话启动"
            | "启动会话"
            | "会话已启动"
            | "session start"
            | "session started"
            | "starting session"
            | "starting new session"
            | "session starting"
    ) {
        return true;
    }
    for suffix in ["会话启动", "启动会话", "会话已启动", "session start", "session started", "starting session"]
    {
        if let Some(prefix) = trimmed.strip_suffix(suffix) {
            let prefix = prefix.trim().trim_end_matches(['·', '-', ':', '|', '—', '–', ' ', ',', '，']);
            if prefix.is_empty() || is_auto_program_label(prefix) {
                return true;
            }
        }
    }
    false
}

fn is_transient_status_or_tool_label(lower: &str) -> bool {
    let trimmed = lower.trim().trim_end_matches(['.', '…', ':', ' ']);
    if is_startup_session_boilerplate(trimmed) {
        return true;
    }
    matches!(
        trimmed,
        "thinking"
            | "working"
            | "running"
            | "loading"
            | "starting"
            | "connecting"
            | "generating"
            | "searching"
            | "editing"
            | "reading"
            | "writing"
            | "streaming"
            | "processing"
            | "analyzing"
            | "executing"
            | "idle"
            | "ready"
            | "done"
            | "waiting"
            | "blocked"
            | "error"
            | "unknown"
            | "untitled"
            | "new chat"
            | "new session"
            | "welcome"
            | "空闲"
            | "空闲中"
            | "运行中"
            | "执行中"
            | "思考中"
            | "处理中"
            | "加载中"
            | "启动中"
            | "等待输入"
            | "等待指令"
            | "待确认"
            | "已完成"
            | "无任务"
            | "暂无任务"
            | "新对话"
            | "新会话"
            | "未知"
            | "node"
            | "python"
            | "python3"
            | "cargo"
            | "rustc"
            | "git"
            | "npm"
            | "pnpm"
            | "yarn"
            | "bun"
            | "make"
            | "cmake"
            | "vim"
            | "nvim"
            | "nano"
            | "less"
            | "more"
            | "ssh"
            | "tmux"
            | "screen"
            | "docker"
            | "kubectl"
            | "sudo"
            | "grep"
            | "rg"
            | "cat"
            | "tail"
            | "head"
            | "top"
            | "htop"
            | "watch"
            | "curl"
            | "wget"
    )
}

fn is_launch_command_title(lower: &str, program: Option<&str>) -> bool {
    let mut parts = lower.split_whitespace();
    let Some(first) = parts.next() else {
        return false;
    };
    let Some(second) = parts.next() else {
        return false;
    };
    if !second.starts_with('-') {
        return false;
    }
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    let stem = base.strip_suffix(".exe").unwrap_or(base);
    let clean = stem.strip_suffix(".real").unwrap_or(stem);
    if is_auto_program_label(clean) {
        return true;
    }
    program
        .map(|p| p.trim().to_ascii_lowercase())
        .filter(|p| !p.is_empty())
        .is_some_and(|p| clean == p || clean == p.strip_suffix(".real").unwrap_or(&p))
}

/// Filters out generic program names, status words, bare slash commands, or empty placeholders
/// so neither deterministic fallbacks nor small Nano models can emit meaningless agent titles.
pub(crate) fn sanitize_semantic_title(raw: Option<&str>, program: Option<&str>) -> Option<String> {
    let full = clean_bounded(raw, 512)?;
    let lower = full.to_ascii_lowercase();
    if is_auto_program_label(&lower) || is_transient_status_or_tool_label(&lower) {
        return None;
    }
    if let Some(p) = program.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty())
        && (lower == p || lower == p.strip_suffix(".real").unwrap_or(&p))
    {
        return None;
    }
    if is_launch_command_title(&lower, program) {
        return None;
    }
    if let Some((cmd, rest)) = split_leading_slash_command(&full)
        && (rest.is_empty() || is_meta_slash_command(cmd))
    {
        return None;
    }
    if is_followup_meta_prompt(&full) {
        return None;
    }
    clean_bounded(Some(&full), 24)
}

pub(crate) fn clean_telling_osc_title(raw: Option<&str>, program: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let stripped_glyphs =
        raw.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '~' && c != '/' && c != '[' && c != '(');
    if stripped_glyphs.starts_with("~/")
        || stripped_glyphs.starts_with('/')
        || (stripped_glyphs.len() >= 3
            && stripped_glyphs.as_bytes()[0].is_ascii_alphabetic()
            && stripped_glyphs.as_bytes()[1] == b':'
            && stripped_glyphs.as_bytes()[2] == b'\\')
    {
        return None;
    }
    let raw_cleaned = stripped_glyphs
        .strip_prefix("[ ! ] ")
        .or_else(|| stripped_glyphs.strip_prefix("[ . ] "))
        .unwrap_or(stripped_glyphs)
        .trim();
    if raw_cleaned.is_empty() || raw_cleaned.contains('@') {
        return None;
    }
    // Strip a leading "<AutoProgram> · " / "<AutoProgram> - " prefix so task text isn't
    // truncated by an 18-char program label and the real task title survives the 24-char cap.
    let mut cleaned = raw_cleaned.to_string();
    for sep in [" · ", " - "] {
        if let Some((prefix, rest)) = raw_cleaned.split_once(sep) {
            let prefix_lower = prefix.trim().to_ascii_lowercase();
            let program_lower = program.map(str::trim).map(str::to_ascii_lowercase).filter(|s| !s.is_empty());
            if !rest.trim().is_empty()
                && (is_auto_program_label(&prefix_lower)
                    || program_lower.as_deref() == Some(prefix_lower.as_str())
                    || crate::providers::canonical_agent_key(&prefix_lower).is_some())
            {
                cleaned = rest.trim().to_string();
                break;
            }
        }
    }
    if cleaned.is_empty() || cleaned.contains('@') {
        return None;
    }
    if cleaned.starts_with("~/")
        || cleaned.starts_with('/')
        || (cleaned.len() >= 3
            && cleaned.as_bytes()[0].is_ascii_alphabetic()
            && cleaned.as_bytes()[1] == b':'
            && cleaned.as_bytes()[2] == b'\\')
    {
        return None;
    }
    let lower = cleaned.to_ascii_lowercase();
    if let Some(p) = program.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty())
        && (lower == p || lower == p.strip_suffix(".real").unwrap_or(&p))
    {
        return None;
    }
    if is_auto_program_label(&lower)
        || is_transient_status_or_tool_label(&lower)
        || is_launch_command_title(&lower, program)
    {
        return None;
    }
    clean_bounded(Some(&cleaned), 24)
}

/// Fallback deterministic digest from raw terminal screen text when a CLI agent has no structured
/// transcript file yet (e.g., opencode, cursor-agent, copilot, or pre-flush sessions).
pub fn build_deterministic_screen_digest(screen_text: &str, existing_title: Option<&str>) -> DeterministicDigest {
    build_deterministic_screen_digest_with_title(screen_text, existing_title, None, None)
}

/// Like [`build_deterministic_screen_digest`], also considering the terminal's live OSC title
/// so CLIs without structured transcript files still refresh `semantic_title` when their live
/// task/command title updates.
pub fn build_deterministic_screen_digest_with_title(
    screen_text: &str,
    existing_title: Option<&str>,
    live_title: Option<&str>,
    program: Option<&str>,
) -> DeterministicDigest {
    build_deterministic_screen_digest_with_signals(screen_text, existing_title, live_title, None, program, 0)
}

/// Extended screen fallback: also considers OSC 7501 `status_title` (preferred after tell
/// `live_title`) and the terminal `turn` so CLIs without structured transcripts unlock title
/// re-evaluation after each completed turn while same-turn scrolling stays stable.
pub fn build_deterministic_screen_digest_with_signals(
    screen_text: &str,
    existing_title: Option<&str>,
    live_title: Option<&str>,
    status_title: Option<&str>,
    program: Option<&str>,
    turn: u64,
) -> DeterministicDigest {
    let cleaned = strip_and_dedup_lines(screen_text, 16, 120, 1100);
    let recent_steps: Vec<String> =
        cleaned.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| format!("screen: {l}")).collect();
    let telling_live = clean_telling_osc_title(live_title, program);
    let telling_status = if telling_live.is_none() { clean_telling_osc_title(status_title, program) } else { None };
    let telling = telling_live.clone().or(telling_status.clone());
    let existing_clean = existing_title.and_then(|s| sanitize_semantic_title(Some(s), program));
    let semantic_title = telling.clone().or_else(|| existing_clean.clone());
    let task_hint = telling.or(existing_clean).unwrap_or_default();
    let title_intent_fp = if let Some(ref osc) = telling_live {
        format!("osc:{}", fingerprint_hex(&[&osc.to_ascii_lowercase()]))
    } else if let Some(ref status) = telling_status {
        format!("status:{}", fingerprint_hex(&[&status.to_ascii_lowercase()]))
    } else if turn > 0 {
        format!("screen:turn:{turn}")
    } else if !recent_steps.is_empty() {
        "screen:init".to_string()
    } else {
        String::new()
    };
    DeterministicDigest {
        semantic_title,
        micro_summary: None,
        initial_task_hint: String::new(),
        task_hint,
        recent_user_turns: Vec::new(),
        recent_steps,
        title_intent_fp,
        from_transcript: false,
    }
}

/// True when the deterministic digest carries a title authority derived from a transcript or a
/// telling OSC/status title (not an inherited raw screen guess).
pub(crate) fn deterministic_title_is_authoritative(det: &DeterministicDigest) -> bool {
    det.semantic_title.is_some()
        && (det.from_transcript
            || det.title_intent_fp.starts_with("osc:")
            || det.title_intent_fp.starts_with("status:"))
}

/// True when `raw` survives semantic-title sanitization (filters boilerplate/program/status words).
pub(crate) fn title_is_valid(raw: &str) -> bool {
    sanitize_semantic_title(Some(raw), None).is_some()
}

/// Refines a deterministic agent digest using the shared Core AI runtime (`op = "agent_digest"`).
pub async fn refine_agent_digest(
    ai: &AiRuntime,
    address: &str,
    program: &str,
    status: &str,
    det: &DeterministicDigest,
    existing_title: Option<&str>,
    language: Option<&str>,
) -> AgentDigestResult {
    refine_agent_digest_with_lock(ai, address, program, status, det, existing_title, language, false).await
}

/// Like [`refine_agent_digest`], with explicit `lock_title`: when `true` and `existing_title` is
/// non-empty, `semantic_title` is strictly preserved while `micro_summary` is freely updated.
#[allow(clippy::too_many_arguments)]
pub async fn refine_agent_digest_with_lock(
    ai: &AiRuntime,
    address: &str,
    program: &str,
    status: &str,
    det: &DeterministicDigest,
    existing_title: Option<&str>,
    language: Option<&str>,
    lock_title: bool,
) -> AgentDigestResult {
    let existing = existing_title
        .map(str::trim)
        .filter(|s| !s.is_empty() && sanitize_semantic_title(Some(s), Some(program)).is_some());
    let locked_existing = (lock_title).then_some(existing).flatten().map(str::to_string);
    let fallback_title =
        locked_existing.clone().or_else(|| det.semantic_title.clone().or_else(|| existing.map(str::to_string)));
    let fallback = AgentDigestResult {
        address: address.to_string(),
        semantic_title: fallback_title,
        micro_summary: det.micro_summary.clone(),
        used_ai: false,
        from_cache: false,
    };
    let cfg = ai.config_snapshot();
    if !cfg.enabled
        || !cfg.semantic_summary
        || cfg.base_url.trim().is_empty()
        || ai.is_circuit_open()
        || (det.task_hint.is_empty() && det.recent_user_turns.is_empty() && det.recent_steps.is_empty())
    {
        return fallback;
    }

    let lang = resolve_digest_lang(ai, language, existing, det);
    let numbered_user_turns: Vec<String> =
        det.recent_user_turns.iter().enumerate().map(|(i, u)| format!("{}. {u}", i + 1)).collect();
    let substantive_turns = det.recent_user_turns.iter().filter(|t| !is_followup_meta_prompt(t)).count();
    let include_initial_task = lock_title || substantive_turns <= 1;
    let initial_task = (include_initial_task
        && !det.initial_task_hint.is_empty()
        && det.recent_user_turns.first().map(String::as_str) != Some(det.initial_task_hint.as_str()))
    .then(|| strip_and_dedup_lines(&det.initial_task_hint, 1, 140, 140))
    .filter(|s| !s.is_empty());
    let task_hint_clean = (numbered_user_turns.is_empty() && !det.task_hint.is_empty())
        .then(|| strip_and_dedup_lines(&det.task_hint, 2, 140, 240))
        .filter(|s| !s.is_empty());
    let user_turns_joined = if numbered_user_turns.is_empty() {
        task_hint_clean.clone().unwrap_or_default()
    } else {
        strip_and_dedup_lines(&numbered_user_turns.join("\n"), MAX_RECENT_USER_TURNS, 140, 720)
    };
    let steps_joined = strip_and_dedup_lines(&det.recent_steps.join("\n"), 10, 140, 1100);
    let existing_str = existing.unwrap_or("");
    let lock_flag = if locked_existing.is_some() { "L" } else { "U" };
    let cache_key = format!(
        "agent_digest:v3:{lang}:{program}:{status}:{lock_flag}:{}",
        fingerprint_hex(&[initial_task.as_deref().unwrap_or(""), &user_turns_joined, existing_str, &steps_joined,])
    );

    let mut payload = json!({
        "program": program,
        "status": status,
        "recent_user_turns": numbered_user_turns,
        "existing_title": if existing_str.is_empty() { serde_json::Value::Null } else { json!(existing_str) },
        "recent_steps": steps_joined,
    });
    if let Some(ref init) = initial_task {
        payload["initial_task"] = json!(init);
    }
    if let Some(ref hint) = task_hint_clean {
        payload["task_hint"] = json!(hint);
    }
    if locked_existing.is_some() {
        payload["keep_existing_title"] = json!(true);
    }
    let user_prompt = format_op_user_message("agent_digest", lang, &payload);

    let Some(resp) = ai
        .complete_bg(AiCompleteRequest {
            op: "agent_digest".into(),
            tier: AiTaskTier::Nano,
            mode: AiConversationMode::StatelessSharedPrefix,
            user_prompt,
            max_tokens: 512,
            timeout: DIGEST_TIMEOUT,
            cache_key: Some(cache_key),
            cache_ttl: Some(DIGEST_CACHE_TTL),
            prompt_cache_bucket: Some("cp".into()),
            ..Default::default()
        })
        .await
    else {
        return fallback;
    };

    let Some(parsed) = extract_json_object(&resp.content) else {
        if !resp.from_local_cache {
            ai.record_parse_error("agent_digest");
        }
        return fallback;
    };
    let semantic_title = if let Some(locked) = locked_existing {
        Some(locked)
    } else {
        sanitize_semantic_title(parsed["semantic_title"].as_str(), Some(program))
            .or_else(|| fallback.semantic_title.clone())
            .or_else(|| existing.map(str::to_string))
    };
    let micro_summary = clean_bounded(parsed["micro_summary"].as_str(), 92).or(fallback.micro_summary);
    AgentDigestResult {
        address: address.to_string(),
        semantic_title,
        micro_summary,
        used_ai: true,
        from_cache: resp.from_local_cache,
    }
}

fn resolve_digest_lang(
    ai: &AiRuntime,
    language: Option<&str>,
    existing_title: Option<&str>,
    det: &DeterministicDigest,
) -> &'static str {
    if let Some(raw) = language
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto") && !s.eq_ignore_ascii_case("default"))
    {
        return super::prompt_lang_code(raw);
    }
    if det.recent_user_turns.iter().any(|s| has_cjk(s))
        || has_cjk(&det.initial_task_hint)
        || has_cjk(&det.task_hint)
        || existing_title.is_some_and(has_cjk)
    {
        return "zh";
    }
    ai.preferred_prompt_lang()
}

#[cfg(test)]
#[path = "agent_digest_tests.rs"]
mod tests;
