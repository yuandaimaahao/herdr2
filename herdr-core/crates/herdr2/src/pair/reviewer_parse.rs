//! Resilient, fail-closed verdict parsing for Pair Reviewer replies.
//!
//! Scans the full reply (never head-truncating trailing JSON), evaluates every balanced JSON
//! object from the end so earlier quoted tool/code JSON cannot shadow the final verdict, rejects
//! generic `"status": "ok"|"pass"|true` payloads that could fail-open to `approved`, and checks
//! negation/rejection cues before approval cues in plain-text fallback lines.

use super::types::{PairReviewFinding, PairReviewResult};
use serde_json::Value;

pub(super) const MAX_REVIEW_REPLY_BYTES: usize = 8 * 1024;
const MAX_REVIEW_PARSE_TAIL_BYTES: usize = 256 * 1024;

/// Preserves both head and tail when `s` exceeds `max_bytes` so summaries and trailing verdicts
/// both remain inspectable in stored `raw_reply` and Nano salvage inputs.
pub(crate) fn clip_head_and_tail_utf8(s: &str, max_bytes: usize) -> String {
    let trimmed = s.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_string();
    }
    const SEP: &str = "\n…\n";
    if max_bytes <= SEP.len() + 8 {
        let (out, _) = super::prompts::truncate_utf8(trimmed, max_bytes);
        return out;
    }
    let budget = max_bytes - SEP.len();
    let head_budget = budget / 3;
    let tail_budget = budget - head_budget;

    let mut head_end = head_budget.min(trimmed.len());
    while head_end > 0 && !trimmed.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = trimmed.len().saturating_sub(tail_budget);
    while tail_start < trimmed.len() && !trimmed.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start <= head_end {
        return trimmed.to_string();
    }
    format!("{}{SEP}{}", &trimmed[..head_end], &trimmed[tail_start..])
}

/// Resilient verdict parser: `<pair-review>` tag, last fenced JSON block, last balanced JSON
/// object with an explicit verdict key, or a plain `VERDICT: APPROVED|CHANGES_REQUESTED` line.
pub(crate) fn parse_review_reply(raw: &str) -> PairReviewResult {
    let trimmed = raw.trim();
    let parse_window = if trimmed.len() <= MAX_REVIEW_PARSE_TAIL_BYTES {
        trimmed
    } else {
        let mut start = trimmed.len() - MAX_REVIEW_PARSE_TAIL_BYTES;
        while start < trimmed.len() && !trimmed.is_char_boundary(start) {
            start += 1;
        }
        &trimmed[start..]
    };
    let mut result = parse_review_json_candidates(parse_window)
        .or_else(|| parse_review_verdict_line(parse_window))
        .unwrap_or_else(|| PairReviewResult {
            reviewer_addr: String::new(),
            verdict: "error".into(),
            round: 0,
            max_rounds: 0,
            handoff_to_main: false,
            summary: "reviewer reply contained no parseable verdict".into(),
            findings: Vec::new(),
            raw_reply: String::new(),
            usage: None,
            duration_ms: 0,
        });
    result.raw_reply = clip_head_and_tail_utf8(trimmed, MAX_REVIEW_REPLY_BYTES);
    result
}

fn parse_review_json_candidates(reply: &str) -> Option<PairReviewResult> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(start) = reply.rfind("<pair-review>")
        && let Some(end) = reply.rfind("</pair-review>")
        && start < end
    {
        candidates.push(reply[start + "<pair-review>".len()..end].trim().to_string());
    }
    let mut fenced: Vec<String> = Vec::new();
    let mut in_block = false;
    let mut block = String::new();
    for line in reply.lines() {
        let t = line.trim();
        if t.starts_with("```") {
            if in_block {
                fenced.push(block.trim().to_string());
                block.clear();
            }
            in_block = !in_block;
            continue;
        }
        if in_block {
            block.push_str(line);
            block.push('\n');
        }
    }
    if in_block && !block.trim().is_empty() {
        fenced.push(block.trim().to_string());
    }
    // Prefer the last fenced block (models put the final answer last).
    for f in fenced.into_iter().rev() {
        candidates.push(f);
    }
    // Fall back to scanning all balanced JSON objects in the full reply (from the end).
    candidates.push(reply.trim().to_string());

    for cand in candidates {
        for obj in extract_json_objects(&cand).into_iter().rev() {
            let Some(verdict) = json_verdict(&obj) else { continue };
            let findings = parse_findings(&obj);
            let summary = obj
                .get("summary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("")
                .to_string();
            return Some(PairReviewResult {
                reviewer_addr: String::new(),
                verdict,
                round: 0,
                max_rounds: 0,
                handoff_to_main: false,
                summary,
                findings,
                raw_reply: String::new(),
                usage: None,
                duration_ms: 0,
            });
        }
    }
    None
}

/// Extracts every top-level balanced JSON object `{...}` in `text` (respecting JSON string
/// escaping). Skips invalid `{...}` prose snippets without stopping the scan.
fn extract_json_objects(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while let Some(rel) = text[offset..].find('{') {
        let start = offset + rel;
        let mut depth = 0i32;
        let mut in_str = false;
        let mut esc = false;
        let mut closed_end: Option<usize> = None;
        for (idx, ch) in text[start..].char_indices() {
            if in_str {
                if esc {
                    esc = false;
                } else if ch == '\\' {
                    esc = true;
                } else if ch == '"' {
                    in_str = false;
                }
                continue;
            }
            match ch {
                '"' => in_str = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        closed_end = Some(start + idx + ch.len_utf8());
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(end) = closed_end
            && let Ok(val) = serde_json::from_str::<Value>(&text[start..end])
            && val.is_object()
        {
            out.push(val);
            offset = end;
            continue;
        }
        // Advance past this `{` so nested or subsequent valid JSON objects are still discovered.
        offset = start + 1;
    }
    out
}

fn json_verdict(obj: &Value) -> Option<String> {
    if let Some(v) = obj.get("verdict").or_else(|| obj.get("review_status")).or_else(|| obj.get("reviewStatus")) {
        let raw = match v {
            Value::String(s) => s.trim().to_ascii_lowercase(),
            Value::Bool(b) => return Some(if *b { "approved" } else { "changes_requested" }.into()),
            _ => return None,
        };
        let norm = raw.replace([' ', '-'], "_");
        return match norm.as_str() {
            "approved" | "approve" | "accepted" | "accept" => Some("approved".into()),
            "changes_requested" | "changesrequest" | "change_requested" | "request_changes" | "changes"
            | "rejected" | "reject" | "needs_changes" | "needs_change" => Some("changes_requested".into()),
            _ => None,
        };
    }
    if let Some(b) = obj.get("approved").and_then(Value::as_bool) {
        return Some(if b { "approved" } else { "changes_requested" }.into());
    }
    // Only accept `"status"` when it carries an explicit review verdict (never generic
    // `"ok"|"pass"|"passed"|true` from quoted tool/API output, which could fail-open to approved).
    if let Some(s) = obj.get("status").and_then(Value::as_str) {
        let norm = s.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        return match norm.as_str() {
            "approved" => Some("approved".into()),
            "changes_requested" | "change_requested" | "request_changes" | "rejected" | "needs_changes" => {
                Some("changes_requested".into())
            }
            _ => None,
        };
    }
    None
}

fn parse_findings(obj: &Value) -> Vec<PairReviewFinding> {
    let mut out = Vec::new();
    let Some(arr) = obj.get("findings").or_else(|| obj.get("issues")).and_then(Value::as_array) else {
        return out;
    };
    for f in arr.iter().take(32) {
        let Some(message) = f.get("message").or_else(|| f.get("issue")).and_then(Value::as_str) else {
            continue;
        };
        let message = message.trim().to_string();
        if message.is_empty() {
            continue;
        }
        let severity = f
            .get("severity")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| matches!(s.as_str(), "blocker" | "major" | "minor"))
            .unwrap_or_else(|| "major".into());
        out.push(PairReviewFinding {
            severity,
            file: f.get("file").or_else(|| f.get("path")).and_then(Value::as_str).map(str::to_string),
            line: f
                .get("line")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
                .and_then(|l| u32::try_from(l).ok()),
            message,
        });
    }
    out
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let n = needle.len();
    let mut pos = 0usize;
    while let Some(rel) = haystack[pos..].find(needle) {
        let start = pos + rel;
        let end = start + n;
        let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        pos = start + 1;
    }
    false
}

fn parse_review_verdict_line(reply: &str) -> Option<PairReviewResult> {
    let line = reply.lines().rev().find(|l| l.to_ascii_lowercase().contains("verdict"))?.to_ascii_lowercase();
    // Always evaluate negative / rejection cues BEFORE positive cues so strings like
    // "Verdict: NOT approved — changes_requested" never fail-open to `approved`.
    let rejected = line.contains("changes_requested")
        || line.contains("changes requested")
        || line.contains("request_changes")
        || line.contains("request changes")
        || line.contains("needs_changes")
        || line.contains("needs changes")
        || line.contains("not approved")
        || line.contains("not approve")
        || line.contains("cannot approve")
        || line.contains("can't approve")
        || line.contains("disapprove")
        || line.contains("unapproved")
        || contains_word(&line, "reject")
        || contains_word(&line, "rejected");
    let verdict = if rejected {
        "changes_requested"
    } else if contains_word(&line, "approved") || contains_word(&line, "approve") {
        "approved"
    } else {
        return None;
    };
    Some(PairReviewResult {
        reviewer_addr: String::new(),
        verdict: verdict.into(),
        round: 0,
        max_rounds: 0,
        handoff_to_main: false,
        summary: "verdict parsed from plain-text fallback line".into(),
        findings: Vec::new(),
        raw_reply: String::new(),
        usage: None,
        duration_ms: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json_tag_and_verdict_fallbacks() {
        let fenced = "I checked the patch.\n```json\n{\"verdict\":\"changes_requested\",\"summary\":\"bug in loop\",\"findings\":[{\"severity\":\"major\",\"file\":\"src/a.rs\",\"line\":12,\"message\":\"off-by-one\"}]}\n```";
        let r = parse_review_reply(fenced);
        assert_eq!(r.verdict, "changes_requested");
        assert_eq!(r.findings.len(), 1);
        assert_eq!(r.findings[0].severity, "major");
        assert_eq!(r.findings[0].line, Some(12));

        let tag = "<pair-review>{\"verdict\":\"approved\",\"summary\":\"ok\"}</pair-review>";
        assert_eq!(parse_review_reply(tag).verdict, "approved");

        let bare = "Verdict: APPROVED — nothing to change.";
        assert_eq!(parse_review_reply(bare).verdict, "approved");

        let garbage = "I could not produce JSON";
        let err = parse_review_reply(garbage);
        assert_eq!(err.verdict, "error");
        assert!(!err.summary.is_empty());
    }

    #[test]
    fn long_reply_trailing_json_is_not_truncated_and_tail_survives() {
        let preamble = "Detailed file-by-file audit note.\n".repeat(700); // > 20 KiB
        let reply = format!(
            "{preamble}\n```json\n{{\"verdict\":\"changes_requested\",\"summary\":\"tail defect\",\"findings\":[{{\"severity\":\"blocker\",\"file\":\"src/x.rs\",\"line\":9,\"message\":\"race\"}}]}}\n```"
        );
        let r = parse_review_reply(&reply);
        assert_eq!(r.verdict, "changes_requested", "{r:?}");
        assert_eq!(r.summary, "tail defect");
        assert_eq!(r.findings.len(), 1);
        assert!(r.raw_reply.contains("\"tail defect\""), "raw_reply must retain tail: {}", r.raw_reply);
    }

    #[test]
    fn generic_status_ok_json_never_fail_opens_and_last_object_wins() {
        let tool_only = "Tool returned {\"status\":\"ok\",\"count\":3} while inspecting logs.";
        assert_eq!(parse_review_reply(tool_only).verdict, "error");

        let status_pass = "{\"status\":\"pass\",\"summary\":\"unit test\"}";
        assert_eq!(parse_review_reply(status_pass).verdict, "error");

        let two_objs = "Quoted API body: {\"status\":\"ok\"}\nFinal decision: {\"verdict\":\"changes_requested\",\"summary\":\"missing check\"}";
        let r = parse_review_reply(two_objs);
        assert_eq!(r.verdict, "changes_requested", "{r:?}");
        assert_eq!(r.summary, "missing check");
    }

    #[test]
    fn negated_verdict_line_never_fail_opens_to_approved() {
        for line in [
            "Verdict: NOT approved — changes_requested",
            "Verdict: cannot approve due to race condition",
            "Verdict: can't approve yet",
            "Verdict: disapproved",
            "Verdict: unapproved",
            "Verdict: rejected (previously approved items regressed)",
        ] {
            let r = parse_review_reply(line);
            assert_eq!(r.verdict, "changes_requested", "line={line:?} -> {r:?}");
        }
    }
}
