//! Structured `<pair-result>` completion receipts: parsing, identity validation, template-echo
//! rejection and dedup — kept separate from `.patch` slot/ledger/export mechanics.
use super::types::{PairReviewFinding, PairReviewResult};
use serde_json::{Value, json};
use std::time::Duration;

/// Structured completion receipt optionally emitted by a paired sub-agent at the end of its turn:
/// `<pair-result>{"dispatchId":"dp_..","changed":true,"repos":["buildlink:/work/..."],"targets":["a/b.rs"]}</pair-result>`.
/// `dispatchId` is optional identity provenance: present receipts must match the current dispatch
/// (stale receipts from earlier rounds are rejected); absent means a legacy receipt accepted only
/// from the current turn's final message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SubResultReceipt {
    pub dispatch_id: Option<String>,
    /// Task-record revision version the worker confirmed (`taskRev`). Absent on legacy receipts.
    pub task_rev: Option<u64>,
    /// Task-branch delivery: the commit SHA the worker reports as the task-branch HEAD.
    /// Advisory cross-check only — Core verifies the real HEAD itself; a mismatch is an error.
    pub head: Option<String>,
    pub changed: bool,
    pub repos: Vec<String>,
    pub targets: Vec<String>,
    pub worker_check: Option<super::types::PairWorkerCheck>,
}

/// `Some(diagnostic)` when the receipt carries an explicit identity that does NOT belong to this
/// dispatch. Such a receipt is stale (an earlier round's output) and must never count as this
/// turn's completion report.
pub(crate) fn receipt_identity_error(receipt: &SubResultReceipt, dispatch_id: &str) -> Option<String> {
    receipt.dispatch_id.as_deref().is_some_and(|id| id != dispatch_id).then(|| {
        format!(
            "stale receipt ignored: identifies dispatch {} but current dispatch is {dispatch_id}",
            receipt.dispatch_id.as_deref().unwrap_or("?")
        )
    })
}

/// Union of two `<pair-result>` receipts (initial turn + an appended answer/fix turn).
pub(crate) fn merge_sub_receipts(base: Option<SubResultReceipt>, extra: SubResultReceipt) -> SubResultReceipt {
    let mut merged = base.unwrap_or_default();
    merged.changed |= extra.changed;
    if extra.task_rev.is_some() {
        merged.task_rev = extra.task_rev;
    }
    if extra.head.is_some() {
        merged.head = extra.head;
    }
    if extra.worker_check.is_some() || extra.changed {
        merged.worker_check = extra.worker_check;
    }
    for rp in extra.repos {
        if !merged.repos.contains(&rp) {
            merged.repos.push(rp);
        }
    }
    for tg in extra.targets {
        if !merged.targets.contains(&tg) {
            merged.targets.push(tg);
        }
    }
    merged
}

/// Extracts the trailing standalone `<pair-result>{...}</pair-result>` line (if present) and
/// strips it from the human-facing reply text. Ignores inline/quoted mentions in prose or echoed
/// prompt instructions.
pub(crate) fn extract_and_strip_sub_receipt(raw_reply: &str) -> (String, Option<SubResultReceipt>) {
    if has_truncated_receipt_open(raw_reply) {
        return (raw_reply.trim().to_string(), None);
    }
    let spans = standalone_receipt_payloads(raw_reply);
    if spans.is_empty() {
        return (raw_reply.trim().to_string(), None);
    }
    // Repeated IDENTICAL receipts count once; any CONFLICT (differing payloads — including a
    // malformed newest occurrence) rejects the whole set: there is never a fallback to an
    // older receipt, so a broken re-emit cannot resurrect an earlier "passed".
    let payload = spans[0].2;
    if spans.iter().any(|(_, _, p)| *p != payload) {
        return (raw_reply.trim().to_string(), None);
    }
    let Some(receipt) = parse_receipt_json(payload) else {
        return (raw_reply.trim().to_string(), None);
    };
    (remove_receipt_spans(raw_reply, &spans), Some(receipt))
}

/// `true` when the NEWEST `<pair-result>` opening tag has no closing tag after it: the receipt
/// was truncated mid-emit. The turn is treated as receipt-less rather than falling back to an
/// earlier complete receipt on the same screen/message.
pub(crate) fn has_truncated_receipt_open(raw: &str) -> bool {
    const OPEN: &str = "<pair-result>";
    const CLOSE: &str = "</pair-result>";
    let Some(start) = raw.rfind(OPEN) else {
        return false;
    };
    let line_start = raw[..start].rfind('\n').map_or(0, |i| i + 1);
    raw[line_start..start].chars().all(|c| c == ' ' || c == '\t') && raw[start + OPEN.len()..].find(CLOSE).is_none()
}

/// All standalone `<pair-result>...</pair-result>` payload spans (opening tag is the first
/// non-blank content of its line), in document order.
pub(crate) fn standalone_receipt_payloads(raw: &str) -> Vec<(usize, usize, &str)> {
    const OPEN: &str = "<pair-result>";
    const CLOSE: &str = "</pair-result>";
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = raw[from..].find(OPEN) {
        let start = from + rel;
        let line_start = raw[..start].rfind('\n').map_or(0, |i| i + 1);
        let after_open = start + OPEN.len();
        if raw[line_start..start].chars().all(|c| c == ' ' || c == '\t')
            && let Some(rel_end) = raw[after_open..].find(CLOSE)
        {
            let end = after_open + rel_end;
            out.push((line_start, end + CLOSE.len(), raw[after_open..end].trim()));
            // A nested opening tag makes the outer payload invalid. Never remove overlapping spans.
            from = end + CLOSE.len();
            continue;
        }
        from = after_open;
    }
    out
}

pub(crate) fn strip_all_standalone_receipts(raw: &str) -> String {
    let spans = standalone_receipt_payloads(raw);
    remove_receipt_spans(raw, &spans)
}

/// Removes every standalone receipt span (plus its trailing newline), preserving all text
/// between occurrences.
fn remove_receipt_spans(raw: &str, spans: &[(usize, usize, &str)]) -> String {
    if spans.is_empty() {
        return raw.to_string();
    }
    let mut cleaned = String::with_capacity(raw.len());
    let mut cursor = 0usize;
    for (start, end, _) in spans {
        cleaned.push_str(&raw[cursor..*start]);
        cursor = *end;
        if raw[cursor..].starts_with('\r') {
            cursor += 1;
        }
        if raw[cursor..].starts_with('\n') {
            cursor += 1;
        }
    }
    cleaned.push_str(&raw[cursor..]);
    cleaned.trim().to_string()
}

/// Structural counterpart of the prompt-template rejection: a receipt whose parsed value is
/// exactly the dispatch prompt's unfilled example (current id, `changed:true`, no repos/targets,
/// `workerCheck` skipped with the literal placeholder summary) is an echoed instruction line,
/// not a worker report. Applies to turn-message parsing too, where a re-wrapped echo can land
/// on its own line.
pub(crate) fn receipt_is_prompt_template_echo(receipt: &SubResultReceipt, dispatch_id: &str) -> bool {
    receipt.dispatch_id.as_deref() == Some(dispatch_id)
        && receipt.changed
        && receipt.repos.is_empty()
        && receipt.targets.is_empty()
        && matches!(
            &receipt.worker_check,
            Some(c) if c.status == super::types::PairCheckStatus::Skipped && c.summary == "commands and outcomes"
        )
}

/// STRICT screen-receipt recovery for transcript-less CLIs. Unlike the current-message parser
/// above, a screen cannot be scoped to one turn, so acceptance requires full provenance:
/// - the receipt must carry EXACTLY the current dispatch id (legacy id-less receipts, receipts
///   naming another dispatch, and invalid payloads are all rejected), and
/// - the payload must not be the prompt's own template example (an echoed instruction line), and
/// - only the NEWEST `<pair-result>` occurrence is considered: when it is invalid there is no
///   fallback to an older receipt on the screen.
pub(crate) fn recover_screen_receipt_line(raw: &str, dispatch_id: &str) -> Option<String> {
    const OPEN: &str = "<pair-result>";
    const CLOSE: &str = "</pair-result>";
    let start = raw.rfind(OPEN)?;
    let line_start = raw[..start].rfind('\n').map_or(0, |i| i + 1);
    if !raw[line_start..start].chars().all(|c| c == ' ' || c == '\t') {
        return None;
    }
    let after_open = start + OPEN.len();
    let end = after_open + raw[after_open..].find(CLOSE)?;
    let payload = raw[after_open..end].trim();
    let receipt = parse_receipt_json(payload)?;
    if receipt.dispatch_id.as_deref() != Some(dispatch_id) {
        return None;
    }
    if super::prompts::is_receipt_template_payload(payload, dispatch_id)
        || receipt_is_prompt_template_echo(&receipt, dispatch_id)
    {
        return None;
    }
    Some(raw[line_start..end + CLOSE.len()].trim_end().to_string())
}

/// Parse protocol fields with Serde so duplicate keys (including aliases) cannot
/// shadow stale identities. Explicit null is invalid, unlike an omitted legacy field.
fn required_if_present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReceiptFields {
    #[serde(default, alias = "dispatch_id", alias = "dispatch", deserialize_with = "required_if_present")]
    dispatch_id: Option<String>,
    #[serde(default, alias = "task_rev", alias = "taskVersion", deserialize_with = "required_if_present")]
    task_rev: Option<u64>,
    #[serde(default)]
    worker_check: Option<Value>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

fn parse_receipt_json(raw: &str) -> Option<SubResultReceipt> {
    let fields: ReceiptFields = serde_json::from_str(raw).ok()?;
    let dispatch_id = fields.dispatch_id.map(|s| s.trim().to_owned());
    if dispatch_id.as_ref().is_some_and(String::is_empty) {
        return None;
    }
    let task_rev = fields.task_rev;
    let obj = Value::Object(fields.extra);
    let repos = collect_string_list(&obj, &["repos", "remote", "remotes"]);
    let targets = collect_string_list(&obj, &["targets", "files", "changedFiles", "changed_files"]);
    let changed =
        obj.get("changed").or_else(|| obj.get("modified")).and_then(Value::as_bool).unwrap_or(!targets.is_empty());
    // Reported task-branch HEAD. A value still containing the prompt's angle-bracket
    // placeholder (e.g. "<task-branch HEAD sha>") is an echoed instruction, not a report.
    let head = collect_string_list(&obj, &["head", "commitSha", "commit_sha", "sha"])
        .into_iter()
        .next()
        .filter(|s| s.chars().all(|c| c.is_ascii_hexdigit()) && (s.len() == 40 || s.len() == 64));
    let worker_check = fields
        .worker_check
        .as_ref()
        .and_then(|v| serde_json::from_value::<super::types::PairWorkerCheck>(v.clone()).ok())
        .map(|mut check| {
            check.summary = super::prompts::truncate_utf8(check.summary.trim(), 2048).0;
            check
        });
    Some(SubResultReceipt { dispatch_id, task_rev, head, changed, repos, targets, worker_check })
}

fn collect_string_list(obj: &Value, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for k in keys {
        match obj.get(*k) {
            Some(Value::Array(arr)) => {
                for item in arr.iter().filter_map(Value::as_str) {
                    let t = item.trim();
                    if !t.is_empty() && !out.iter().any(|e| e == t) && out.len() < 32 {
                        out.push(t.to_string());
                    }
                }
            }
            Some(Value::String(s)) => {
                let t = s.trim();
                if !t.is_empty() && !out.iter().any(|e| e == t) && out.len() < 32 {
                    out.push(t.to_string());
                }
            }
            _ => {}
        }
    }
    out
}

/// Core AI Nano-tier fallback used ONLY when local git diff is empty, no `.patch` file was saved,
/// and the sub-agent omitted `<pair-result>`. Determines from `task + sub_reply` alone whether
/// code/files were actually modified (agent- and MCP-agnostic).
pub(crate) async fn detect_unreported_mutation_ai(
    ai: &crate::ai::AiRuntime,
    task: &str,
    sub_reply: &str,
) -> Option<(SubResultReceipt, f64)> {
    if !ai.is_configured() || ai.is_circuit_open() || sub_reply.trim().is_empty() {
        return None;
    }
    let lang = ai.preferred_prompt_lang();
    let user_prompt = crate::ai::prompts::format_op_user_message(
        "pair_mutation_detect",
        lang,
        &json!({
            "task": task.trim().chars().take(1200).collect::<String>(),
            "reply": sub_reply.trim().chars().take(2400).collect::<String>(),
        }),
    );
    let req = crate::ai::AiCompleteRequest {
        op: "pair_mutation_detect".into(),
        tier: crate::ai::AiTaskTier::Nano,
        mode: crate::ai::AiConversationMode::StatelessSharedPrefix,
        user_prompt,
        max_tokens: 220,
        timeout: Duration::from_secs(3),
        ..Default::default()
    };
    let resp = ai.complete(req).await.ok()?;
    let parsed = crate::ai::client::extract_json_object(&resp.content)?;
    let confidence = parsed.get("confidence").and_then(Value::as_f64).unwrap_or(0.0);
    let receipt = parse_receipt_json(&parsed.to_string())?;
    Some((receipt, confidence))
}

/// Core AI Nano-tier fallback used ONLY when deterministic `parse_review_reply` failed (`verdict == "error"`)
/// on a non-empty reviewer reply, preventing genuine bug findings in free-form prose from being swallowed.
pub(crate) async fn salvage_review_reply_ai(ai: &crate::ai::AiRuntime, raw_reply: &str) -> Option<PairReviewResult> {
    if !ai.is_configured() || ai.is_circuit_open() || raw_reply.trim().is_empty() {
        return None;
    }
    let lang = ai.preferred_prompt_lang();
    let clipped = super::reviewer_parse::clip_head_and_tail_utf8(raw_reply, 4000);
    let user_prompt =
        crate::ai::prompts::format_op_user_message("pair_review_parse", lang, &json!({ "reply": clipped }));
    let req = crate::ai::AiCompleteRequest {
        op: "pair_review_parse".into(),
        tier: crate::ai::AiTaskTier::Nano,
        mode: crate::ai::AiConversationMode::StatelessSharedPrefix,
        user_prompt,
        max_tokens: 400,
        timeout: Duration::from_secs(4),
        ..Default::default()
    };
    let resp = ai.complete(req).await.ok()?;
    let obj = crate::ai::client::extract_json_object(&resp.content)?;
    let verdict = match obj.get("verdict").and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("approved" | "approve") => "approved".to_string(),
        Some("changes_requested" | "request_changes" | "rejected" | "reject") => "changes_requested".to_string(),
        _ => return None,
    };
    let summary = obj.get("summary").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
    let mut findings = Vec::new();
    if let Some(arr) = obj.get("findings").and_then(Value::as_array) {
        for f in arr.iter().take(16) {
            let Some(msg) = f.get("message").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let sev = f
                .get("severity")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| matches!(s.as_str(), "blocker" | "major" | "minor"))
                .unwrap_or_else(|| "major".into());
            findings.push(PairReviewFinding {
                severity: sev,
                file: f
                    .get("file")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                line: f.get("line").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()),
                message: msg.to_string(),
            });
        }
    }
    let (rr, _) = super::prompts::truncate_utf8(raw_reply.trim(), 8 * 1024);
    Some(PairReviewResult {
        reviewer_addr: String::new(),
        verdict,
        round: 0,
        max_rounds: 0,
        handoff_to_main: false,
        summary,
        findings,
        raw_reply: rr,
        usage: None,
        duration_ms: 0,
    })
}

#[cfg(test)]
#[path = "receipt_tests.rs"]
mod receipt_tests;
