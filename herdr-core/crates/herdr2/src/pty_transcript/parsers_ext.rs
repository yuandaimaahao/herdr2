#[allow(unused_imports)]
use super::*;

pub(crate) fn parse_gemini_json(path: &Path) -> (Vec<Entry>, ReadSessionMeta) {
    let mut meta = ReadSessionMeta::default();
    let Ok(raw) = fs::read_to_string(path) else {
        return (Vec::new(), meta);
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return (Vec::new(), meta);
    };
    let Some(msgs) = v.get("messages").and_then(Value::as_array) else {
        return (Vec::new(), meta);
    };
    let mut entries = Vec::new();
    let mut turn: u64 = 0;

    for m in msgs {
        let ts_ms = m.get("timestamp").and_then(Value::as_str).map(parse_ts_ms).unwrap_or(0);
        if let Some(model) = m.get("model").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            meta.model = Some(model.to_string());
        }
        match m.get("type").and_then(Value::as_str) {
            Some("user") => {
                let text = extract_gemini_text(m.get("content"));
                let mut attachments = media::extract_content_images(m.get("content"));
                media::merge_dedup_attachments(&mut attachments, media::extract_inline_image_paths(&text));
                if !text.is_empty() || !attachments.is_empty() {
                    turn += 1;
                    entries.push(Entry::User { turn, from: None, text, attachments, ts_ms });
                }
            }
            Some("gemini" | "assistant" | "model") => {
                if let Some(thoughts) = m.get("thoughts").and_then(Value::as_array) {
                    for th in thoughts {
                        let text = match th {
                            Value::String(s) => s.trim().to_string(),
                            Value::Object(obj) => {
                                let subj = obj.get("subject").and_then(Value::as_str).map(str::trim).unwrap_or("");
                                let desc = obj.get("description").and_then(Value::as_str).map(str::trim).unwrap_or("");
                                match (subj.is_empty(), desc.is_empty()) {
                                    (false, false) => format!("**{subj}**\n\n{desc}"),
                                    (false, true) => subj.to_string(),
                                    (true, false) => desc.to_string(),
                                    (true, true) => String::new(),
                                }
                            }
                            _ => String::new(),
                        };
                        if !text.is_empty() {
                            entries.push(Entry::Thought { turn, text, ts_ms });
                        }
                    }
                }
                if let Some(tcs) = m.get("toolCalls").and_then(Value::as_array) {
                    for tc in tcs {
                        let id = tc.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                        let name = tc.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let args = tc.get("args").unwrap_or(&Value::Null);
                        let (tool_kind, title) = summarize_generic_tool(name, args);
                        let status = match tc.get("status").and_then(Value::as_str) {
                            Some("error" | "failed" | "cancelled") => "failed",
                            Some("executing" | "scheduled" | "awaiting_approval" | "pending" | "in_progress") => {
                                "in_progress"
                            }
                            _ => "completed",
                        };
                        let detail = merge_tool_detail_parts(
                            generic_tool_detail(name, args),
                            value_text_snippet(tc.get("resultDisplay").or_else(|| tc.get("result"))),
                        );
                        entries.push(Entry::ToolCall {
                            turn,
                            id,
                            title,
                            tool_kind,
                            status: status.to_string(),
                            detail,
                            attachments: vec![],
                            ts_ms,
                        });
                    }
                }
                let text = extract_gemini_text(m.get("content"));
                if !text.is_empty() {
                    entries.push(Entry::Assistant { turn, text, attachments: vec![], ts_ms });
                }
            }
            _ => {}
        }
    }
    if !entries.is_empty() || !meta.is_empty() {
        if meta.session_id.is_none()
            && let Some(sid) = v.get("sessionId").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            meta.session_id = Some(sid.to_string());
        }
        meta.provider.get_or_insert_with(|| "gemini".to_string());
    }
    (entries, meta)
}

pub(super) fn extract_gemini_text(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| match p {
                Value::String(s) => Some(s.trim()),
                Value::Object(obj) => obj.get("text").and_then(Value::as_str).map(str::trim),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

pub(super) fn generic_tool_detail(name: &str, args: &Value) -> Option<String> {
    if let Some(q) = format_question_tool_detail(name, args) {
        return Some(q);
    }
    let lower = name.to_ascii_lowercase();
    let str_field = |k: &str| args.get(k).and_then(Value::as_str);
    if lower.contains("edit") || lower.contains("replace") {
        let path = str_field("file_path")
            .or_else(|| str_field("path"))
            .or_else(|| str_field("absolute_path"))
            .or_else(|| str_field("Path"))
            .unwrap_or("file");
        let (old_s, new_s) = str_field("old_string")
            .map(|o| (o, str_field("new_string").unwrap_or("")))
            .or_else(|| str_field("oldText").map(|o| (o, str_field("newText").unwrap_or(""))))
            .or_else(|| str_field("Target").map(|o| (o, str_field("Replacement").unwrap_or(""))))
            .unwrap_or(("", ""));
        if old_s.is_empty() && new_s.is_empty() {
            return None;
        }
        let mut diff = format!("--- {path}\n+++ {path}");
        for line in old_s.lines().take(30) {
            diff.push_str("\n- ");
            diff.push_str(line);
        }
        for line in new_s.lines().take(30) {
            diff.push_str("\n+ ");
            diff.push_str(line);
        }
        cap_tool_detail(&diff)
    } else if lower.contains("write") {
        let content = str_field("content").or_else(|| str_field("Content"))?;
        cap_tool_detail(content)
    } else if lower.contains("shell") || lower.contains("bash") || lower.contains("exec") || lower.contains("command") {
        let cmd = str_field("command").or_else(|| str_field("cmd")).or_else(|| str_field("CommandLine"))?.trim();
        if cmd.contains('\n') || cmd.len() > 100 { cap_tool_detail(cmd) } else { None }
    } else {
        None
    }
}

pub(super) fn merge_tool_detail_parts(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) if !x.contains(&y) => cap_tool_detail(&format!("{x}\n\n{y}")),
        (Some(x), _) | (_, Some(x)) => Some(x),
        (None, None) => None,
    }
}

pub(super) fn extract_plan_lines(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|line| {
            line.starts_with("- ")
                || line.starts_with("* ")
                || line
                    .split_once(". ")
                    .is_some_and(|(num, _)| !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|line| {
            if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
                rest.trim().to_string()
            } else if let Some((_, rest)) = line.split_once(". ") {
                rest.trim().to_string()
            } else {
                line.to_string()
            }
        })
        .filter(|s| !s.is_empty())
        .take(40)
        .collect()
}

pub(super) fn summarize_generic_tool(name: &str, args: &Value) -> (Option<String>, String) {
    if let Some(q) = summarize_question_tool(name, args) {
        return q;
    }
    let lower = name.to_ascii_lowercase();
    let str_field = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    if lower.contains("shell") || lower.contains("bash") || lower.contains("exec") || lower.contains("command") {
        let cmd =
            str_field("command").or_else(|| str_field("cmd")).or_else(|| str_field("CommandLine")).unwrap_or(name);
        (Some("execute".into()), cmd.to_string())
    } else if lower.contains("read") {
        let p = str_field("file_path")
            .or_else(|| str_field("path"))
            .or_else(|| str_field("absolute_path"))
            .or_else(|| str_field("Path"));
        (Some("read".into()), p.map_or_else(|| name.to_string(), |p| format!("{name} {p}")))
    } else if lower.contains("edit") || lower.contains("write") || lower.contains("replace") {
        let p = str_field("file_path").or_else(|| str_field("path")).or_else(|| str_field("Path"));
        (Some("edit".into()), p.map_or_else(|| name.to_string(), |p| format!("{name} {p}")))
    } else if lower.contains("search") || lower.contains("grep") || lower.contains("glob") || lower.contains("find") {
        let q = str_field("pattern").or_else(|| str_field("query")).or_else(|| str_field("Query"));
        (Some("search".into()), q.map_or_else(|| name.to_string(), |q| format!("{name} {q}")))
    } else {
        (None, name.to_string())
    }
}

pub(crate) fn parse_pi_jsonl(path: &Path) -> (Vec<Entry>, ReadSessionMeta) {
    let lines = read_bounded_lines(path);
    let mut entries = Vec::new();
    let mut meta = ReadSessionMeta::default();
    let mut tool_indices: HashMap<String, usize> = HashMap::new();
    let mut turn: u64 = 0;

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(eff) = v
            .get("thinkingLevel")
            .or_else(|| v.get("reasoningEffort"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            meta.reasoning_effort = Some(eff.to_string());
        }
        if v.get("type").and_then(Value::as_str) == Some("session") {
            if meta.session_id.is_none()
                && let Some(sid) = v.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            {
                meta.session_id = Some(sid.to_string());
            }
            continue;
        }
        if v.get("type").and_then(Value::as_str) == Some("model_change")
            && let Some(m) = v.get("modelId").and_then(Value::as_str).filter(|s| !s.trim().is_empty())
        {
            meta.model = Some(m.to_string());
            continue;
        }
        if v.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let ts_ms = v.get("timestamp").and_then(Value::as_str).map(parse_ts_ms).unwrap_or(0);
        let Some(msg) = v.get("message") else {
            continue;
        };
        if let Some(eff) = msg
            .get("thinkingLevel")
            .or_else(|| msg.get("reasoningEffort"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            meta.reasoning_effort = Some(eff.to_string());
        }
        match msg.get("role").and_then(Value::as_str) {
            Some("user") => {
                let text = extract_gemini_text(msg.get("content"));
                let mut attachments = media::extract_content_images(msg.get("content"));
                media::merge_dedup_attachments(&mut attachments, media::extract_inline_image_paths(&text));
                if !text.is_empty() || !attachments.is_empty() {
                    turn += 1;
                    entries.push(Entry::User { turn, from: None, text, attachments, ts_ms });
                }
            }
            Some("assistant") => {
                if let Some(m) = msg.get("model").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                    meta.model = Some(m.to_string());
                }
                let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                    continue;
                };
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("thinking") => {
                            if let Some(t) = block.get("thinking").and_then(Value::as_str) {
                                let clean = t.trim();
                                if !clean.is_empty() {
                                    entries.push(Entry::Thought { turn, text: clean.to_string(), ts_ms });
                                }
                            }
                        }
                        Some("toolCall") => {
                            let id = block.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                            let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                            let args = block.get("arguments").unwrap_or(&Value::Null);
                            let (tool_kind, title) = summarize_generic_tool(name, args);
                            let detail = generic_tool_detail(name, args);
                            let idx = entries.len();
                            entries.push(Entry::ToolCall {
                                turn,
                                id: id.clone(),
                                title,
                                tool_kind,
                                status: "in_progress".to_string(),
                                detail,
                                attachments: vec![],
                                ts_ms,
                            });
                            if !id.is_empty() {
                                tool_indices.insert(id, idx);
                            }
                        }
                        Some("text") => {
                            if let Some(t) = block.get("text").and_then(Value::as_str) {
                                let clean = t.trim();
                                if !clean.is_empty() {
                                    entries.push(Entry::Assistant {
                                        turn,
                                        text: clean.to_string(),
                                        attachments: vec![],
                                        ts_ms,
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("toolResult") => {
                if let Some(id) = msg.get("toolCallId").and_then(Value::as_str)
                    && let Some(&idx) = tool_indices.get(id)
                {
                    let is_err = msg.get("isError").and_then(Value::as_bool) == Some(true);
                    let new_status = if is_err { "failed" } else { "completed" };
                    let out = value_text_snippet(msg.get("content"));
                    merge_tool_output(&mut entries, idx, new_status, out);
                }
            }
            _ => {}
        }
    }
    if !entries.is_empty() || !meta.is_empty() {
        meta.provider.get_or_insert_with(|| "pi".to_string());
    }
    (entries, meta)
}

pub(crate) fn parse_agy_jsonl(path: &Path) -> (Vec<Entry>, ReadSessionMeta) {
    let lines = read_bounded_lines(path);
    let mut entries = Vec::new();
    let mut meta = ReadSessionMeta::default();
    let mut turn: u64 = 0;
    let mut pending_question_indices: Vec<usize> = Vec::new();
    let complete_pending_questions = |entries: &mut [Entry], indices: &mut Vec<usize>| {
        for idx in indices.drain(..) {
            if let Some(Entry::ToolCall { status, .. }) = entries.get_mut(idx) {
                *status = "completed".to_string();
            }
        }
    };

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(m) = v.get("model").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            meta.model = Some(m.to_string());
        }
        let ts_ms = v.get("created_at").and_then(Value::as_str).map(parse_ts_ms).unwrap_or(0);
        match v.get("type").and_then(Value::as_str) {
            Some("GENERIC") => {
                complete_pending_questions(&mut entries, &mut pending_question_indices);
            }
            Some("CHECKPOINT") => {
                let content = v.get("content").and_then(Value::as_str).unwrap_or("");
                if v.get("source").and_then(Value::as_str) == Some("SYSTEM")
                    || content.trim_start().starts_with("# Resuming from a compaction")
                {
                    entries.push(Entry::Thought {
                        turn,
                        text: "[compacted] 上下文已自动压缩，继续执行中…".to_string(),
                        ts_ms,
                    });
                }
            }
            Some("USER_INPUT") => {
                complete_pending_questions(&mut entries, &mut pending_question_indices);
                let raw = v.get("content").and_then(Value::as_str).unwrap_or("");
                let clean = strip_user_request_wrapper(raw);
                let attachments = media::extract_inline_image_paths(&clean);
                if !clean.is_empty() || !attachments.is_empty() {
                    turn += 1;
                    entries.push(Entry::User { turn, from: None, text: clean, attachments, ts_ms });
                }
            }
            Some("PLANNER_RESPONSE") => {
                complete_pending_questions(&mut entries, &mut pending_question_indices);
                if let Some(thinking) = v.get("thinking").and_then(Value::as_str) {
                    let clean = thinking.trim();
                    if !clean.is_empty() {
                        entries.push(Entry::Thought { turn, text: clean.to_string(), ts_ms });
                    }
                }
                if let Some(tcs) = v.get("tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        let id = tc.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                        let name = tc.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let raw_args = tc.get("arguments").or_else(|| tc.get("args"));
                        let parsed_args: Value;
                        let args = match raw_args {
                            Some(Value::String(s)) => {
                                parsed_args = serde_json::from_str::<Value>(s).unwrap_or(Value::Null);
                                &parsed_args
                            }
                            Some(v) => v,
                            None => &Value::Null,
                        };
                        if name == "exit_plan_mode"
                            && let Some(plan_text) =
                                args.get("plan").and_then(Value::as_str).filter(|s| !s.trim().is_empty())
                        {
                            let items = extract_plan_lines(plan_text);
                            if !items.is_empty() {
                                entries.push(Entry::Plan { turn, items, ts_ms });
                            } else if let Some(detail) = cap_tool_detail(plan_text) {
                                entries.push(Entry::ToolCall {
                                    turn,
                                    id,
                                    title: "exit_plan_mode".to_string(),
                                    tool_kind: Some("plan".into()),
                                    status: "completed".to_string(),
                                    detail: Some(detail),
                                    attachments: vec![],
                                    ts_ms,
                                });
                            }
                            continue;
                        }
                        let (tool_kind, title) = summarize_generic_tool(name, args);
                        let detail = generic_tool_detail(name, args);
                        let is_q = tool_kind.as_deref() == Some("ask_question");
                        let idx = entries.len();
                        entries.push(Entry::ToolCall {
                            turn,
                            id,
                            title,
                            tool_kind,
                            status: if is_q { "in_progress" } else { "completed" }.to_string(),
                            detail,
                            attachments: vec![],
                            ts_ms,
                        });
                        if is_q {
                            pending_question_indices.push(idx);
                        }
                    }
                }
                if let Some(content) = v.get("content").and_then(Value::as_str) {
                    let clean = content.trim();
                    if !clean.is_empty() {
                        entries.push(Entry::Assistant { turn, text: clean.to_string(), attachments: vec![], ts_ms });
                    }
                }
            }
            _ => {}
        }
    }
    if !entries.is_empty() || !meta.is_empty() {
        if meta.session_id.is_none() {
            meta.session_id = agy_cid_from_path(path);
        }
        meta.provider.get_or_insert_with(|| "agy".to_string());
    }
    (entries, meta)
}

pub(super) fn strip_xml_tag_blocks(raw: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find(&open) {
        out.push_str(&rest[..start]);
        let after = &rest[start + open.len()..];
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

pub(crate) fn strip_user_request_wrapper(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("[plan review]") {
        return String::new();
    }
    let extracted = if let Some(start) = trimmed.find("<USER_REQUEST>") {
        let after = &trimmed[start + "<USER_REQUEST>".len()..];
        if let Some(end) = after.find("</USER_REQUEST>") {
            after[..end].to_string()
        } else {
            let cut = ["<ADDITIONAL_METADATA>", "<SYSTEM_MESSAGE>"]
                .iter()
                .filter_map(|tag| after.find(tag))
                .min()
                .unwrap_or(after.len());
            after[..cut].to_string()
        }
    } else if trimmed.contains("<SYSTEM_MESSAGE>")
        || trimmed.contains("<CONTEXT_SUMMARY>")
        || trimmed.starts_with("Error: A response attempt was blocked")
    {
        // Background task wakeups, compaction summaries, and safety-filter retry prompts have no
        // `<USER_REQUEST>` block and were NOT sent by the human user; emitting a fake `Entry::User`
        // for their preamble text would advance turn cursors past the real user message!
        return String::new();
    } else {
        trimmed.to_string()
    };
    let no_ctx = strip_xml_tag_blocks(&extracted, "CONTEXT_SUMMARY");
    let no_meta = strip_xml_tag_blocks(&no_ctx, "ADDITIONAL_METADATA");
    let no_sys = strip_xml_tag_blocks(&no_meta, "SYSTEM_MESSAGE");
    no_sys.trim().to_string()
}

pub(super) fn extract_cursor_message_ts_ms(v: &Value) -> Option<u64> {
    if let Some(ts) = v.get("timestamp").and_then(Value::as_str).map(parse_ts_ms).filter(|&t| t > 0) {
        return Some(ts);
    }
    let content = v.pointer("/message/content")?;
    match content {
        Value::String(s) => parse_cursor_timestamp_tag(s),
        Value::Array(blocks) => {
            blocks.iter().find_map(|b| b.get("text").and_then(Value::as_str).and_then(parse_cursor_timestamp_tag))
        }
        _ => None,
    }
}

/// Parses Cursor's inline `<timestamp>Thursday, Nov 26, 2026, 11:19 AM (UTC+8)</timestamp>` into UTC ms.
pub(super) fn parse_cursor_timestamp_tag(raw: &str) -> Option<u64> {
    let start = raw.find("<timestamp>")?;
    let after = &raw[start + "<timestamp>".len()..];
    let end = after.find("</timestamp>")?;
    parse_cursor_human_ts(&after[..end])
}

pub(super) fn parse_cursor_human_ts(raw: &str) -> Option<u64> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let mut tz_offset_secs: i64 = 0;
    if let Some(open) = s.rfind('(')
        && let Some(inside) = s[open + 1..].strip_suffix(')')
    {
        let tz = inside.trim();
        if let Some(rest) = tz.strip_prefix("UTC").or_else(|| tz.strip_prefix("GMT")) {
            let rest = rest.trim();
            if !rest.is_empty() && (rest.starts_with('+') || rest.starts_with('-')) {
                let sign = if rest.starts_with('+') { 1i64 } else { -1i64 };
                let off = &rest[1..];
                let (hh, mm) = if let Some((h, m)) = off.split_once(':') {
                    (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?)
                } else {
                    (off.parse::<i64>().ok()?, 0)
                };
                tz_offset_secs = sign * (hh * 3600 + mm * 60);
            }
        }
        s = s[..open].trim();
    }
    // Strip optional leading weekday (`Thursday, `).
    let parts: Vec<&str> = s.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    let (month_day, year_str, time_str) = match parts.as_slice() {
        [_, md, yr, tm] => (*md, *yr, *tm),
        [md, yr, tm] => (*md, *yr, *tm),
        _ => return None,
    };
    let mut md_it = month_day.split_whitespace();
    let mon_str = md_it.next()?;
    let day: u32 = md_it.next()?.parse().ok()?;
    let month: u32 = match mon_str.to_ascii_lowercase().as_str() {
        "jan" | "january" => 1,
        "feb" | "february" => 2,
        "mar" | "march" => 3,
        "apr" | "april" => 4,
        "may" => 5,
        "jun" | "june" => 6,
        "jul" | "july" => 7,
        "aug" | "august" => 8,
        "sep" | "sept" | "september" => 9,
        "oct" | "october" => 10,
        "nov" | "november" => 11,
        "dec" | "december" => 12,
        _ => return None,
    };
    let year: i64 = year_str.parse().ok()?;
    let mut tm_it = time_str.split_whitespace();
    let clock = tm_it.next()?;
    let ampm = tm_it.next().map(|a| a.to_ascii_uppercase());
    let mut clock_it = clock.split(':');
    let mut hour: i64 = clock_it.next()?.parse().ok()?;
    let min: i64 = clock_it.next()?.parse().ok()?;
    let sec: i64 = clock_it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    if let Some(mer) = ampm.as_deref() {
        match mer {
            "AM" if hour == 12 => {
                hour = 0;
            }
            "PM" if hour < 12 => {
                hour += 12;
            }
            _ => {}
        }
    }
    let days = days_from_civil(year, month, day)?;
    let secs = days * 86_400 + hour * 3600 + min * 60 + sec - tz_offset_secs;
    (secs >= 0).then_some((secs as u64) * 1000)
}

pub(crate) fn clean_cursor_user_text(raw: &str) -> String {
    let mut s = raw.to_string();
    while let Some(start) = s.find("<timestamp>") {
        let after_start = start + "<timestamp>".len();
        if let Some(rel_end) = s[after_start..].find("</timestamp>") {
            let end = after_start + rel_end + "</timestamp>".len();
            s.replace_range(start..end, "");
        } else {
            break;
        }
    }
    if let Some(start) = s.find("<user_query>") {
        let after = &s[start + "<user_query>".len()..];
        let inner = if let Some(end) = after.find("</user_query>") { &after[..end] } else { after };
        return strip_system_reminders(inner);
    }
    strip_system_reminders(&s)
}

pub(super) fn summarize_cursor_tool(name: &str, input: &Value) -> (Option<String>, String) {
    let str_field = |k: &str| input.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    match name {
        "Shell" | "Bash" | "RunCommand" => {
            let title = str_field("command").or_else(|| str_field("description")).unwrap_or(name);
            (Some("execute".into()), title.to_string())
        }
        "AwaitShell" => {
            let title = match str_field("shell_id") {
                Some(id) => format!("AwaitShell {id}"),
                None => "AwaitShell".to_string(),
            };
            (Some("execute".into()), title)
        }
        "Read" | "ReadFile" => {
            let path = str_field("path").or_else(|| str_field("file_path"));
            let title = match path {
                Some(p) => format!("Read {p}"),
                None => "Read".to_string(),
            };
            (Some("read".into()), title)
        }
        "ReadLints" => {
            let first_path = input
                .get("paths")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let title = match first_path {
                Some(p) => format!("ReadLints {p}"),
                None => "ReadLints".to_string(),
            };
            (Some("read".into()), title)
        }
        "Write" | "StrReplace" | "Edit" | "EditFile" | "ApplyPatch" | "Delete" => {
            let path = str_field("path").or_else(|| str_field("file_path"));
            let title = match path {
                Some(p) => format!("{name} {p}"),
                None => name.to_string(),
            };
            (Some("edit".into()), title)
        }
        "Glob" | "Grep" | "SemanticSearch" | "WebSearch" | "WebFetch" => {
            let q = str_field("glob_pattern")
                .or_else(|| str_field("pattern"))
                .or_else(|| str_field("query"))
                .or_else(|| str_field("search_term"))
                .or_else(|| str_field("url"));
            let title = match q {
                Some(q) => format!("{name} {q}"),
                None => name.to_string(),
            };
            (Some("search".into()), title)
        }
        _ => (None, name.to_string()),
    }
}

pub(super) fn cursor_tool_detail(name: &str, input: &Value) -> Option<String> {
    match name {
        "StrReplace" | "Edit" | "EditFile" => {
            let path = input.get("path").or_else(|| input.get("file_path")).and_then(Value::as_str).unwrap_or("file");
            let old_t = input.get("old_string").and_then(Value::as_str).unwrap_or("");
            let new_t = input.get("new_string").and_then(Value::as_str).unwrap_or("");
            if old_t.is_empty() && new_t.is_empty() {
                return None;
            }
            let mut diff = format!("--- {path}\n+++ {path}");
            for line in old_t.lines().take(25) {
                diff.push_str("\n- ");
                diff.push_str(line);
            }
            for line in new_t.lines().take(25) {
                diff.push_str("\n+ ");
                diff.push_str(line);
            }
            cap_tool_detail(&diff)
        }
        "Write" => {
            input.get("contents").or_else(|| input.get("content")).and_then(Value::as_str).and_then(cap_tool_detail)
        }
        "ApplyPatch" => input.as_str().or_else(|| input.get("patch").and_then(Value::as_str)).and_then(cap_tool_detail),
        "Shell" | "Bash" | "RunCommand" => {
            let cmd = input.get("command").and_then(Value::as_str)?.trim();
            if cmd.contains('\n') || cmd.len() > 120 { cap_tool_detail(cmd) } else { None }
        }
        _ => None,
    }
}

pub(super) fn complete_open_tools(entries: &mut [Entry], open_tools: &mut Vec<usize>, new_status: &str) {
    for idx in open_tools.drain(..) {
        if let Some(Entry::ToolCall { status, .. }) = entries.get_mut(idx)
            && status == "in_progress"
        {
            *status = new_status.to_string();
        }
    }
}

pub(crate) fn parse_cursor_jsonl(path: &Path) -> (Vec<Entry>, ReadSessionMeta) {
    let lines = read_bounded_lines(path);
    let mut entries: Vec<Entry> = Vec::new();
    let mut meta = ReadSessionMeta::default();
    let mut open_tools: Vec<usize> = Vec::new();
    let mut turn: u64 = 0;
    let mut tool_seq: usize = 0;
    let mut last_ts_ms: u64 = created_ms(path);

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if v.get("type").and_then(Value::as_str) == Some("turn_ended") {
            let status_str = v.get("status").and_then(Value::as_str).unwrap_or("success");
            let is_err = matches!(status_str, "error" | "failed");
            complete_open_tools(&mut entries, &mut open_tools, if is_err { "failed" } else { "completed" });
            if is_err
                && let Some(err_msg) = v
                    .get("error")
                    .and_then(|e| e.as_str().or_else(|| e.get("message").and_then(Value::as_str)))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                entries.push(Entry::Error { turn, message: err_msg.to_string(), ts_ms: last_ts_ms });
            }
            continue;
        }
        let role = v.get("role").and_then(Value::as_str);
        match role {
            Some("user") => {
                complete_open_tools(&mut entries, &mut open_tools, "completed");
                if let Some(ts) = extract_cursor_message_ts_ms(&v) {
                    last_ts_ms = ts;
                }
                let Some(content) = v.pointer("/message/content") else {
                    continue;
                };
                let mut text_parts = Vec::new();
                match content {
                    Value::String(s) => {
                        let clean = clean_cursor_user_text(s);
                        if !clean.is_empty() {
                            text_parts.push(clean);
                        }
                    }
                    Value::Array(blocks) => {
                        for block in blocks {
                            if block.get("type").and_then(Value::as_str) == Some("text")
                                && let Some(raw) = block.get("text").and_then(Value::as_str)
                            {
                                let clean = clean_cursor_user_text(raw);
                                if !clean.is_empty() {
                                    text_parts.push(clean);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                let joined = text_parts.join("\n\n");
                let mut attachments = media::extract_content_images(Some(content));
                media::merge_dedup_attachments(&mut attachments, media::extract_inline_image_paths(&joined));
                if !joined.is_empty() || !attachments.is_empty() {
                    turn += 1;
                    entries.push(Entry::User { turn, from: None, text: joined, attachments, ts_ms: last_ts_ms });
                }
            }
            Some("assistant") => {
                // Each subsequent assistant message implies tools from the prior message finished.
                complete_open_tools(&mut entries, &mut open_tools, "completed");
                if let Some(m) =
                    v.pointer("/message/model").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                {
                    meta.model = Some(m.to_string());
                }
                let Some(content) = v.pointer("/message/content") else {
                    continue;
                };
                match content {
                    Value::String(s) => {
                        let clean = s.trim();
                        if !clean.is_empty() {
                            entries.push(Entry::Assistant {
                                turn,
                                text: clean.to_string(),
                                attachments: vec![],
                                ts_ms: last_ts_ms,
                            });
                        }
                    }
                    Value::Array(blocks) => {
                        for block in blocks {
                            match block.get("type").and_then(Value::as_str) {
                                Some("thinking") => {
                                    if let Some(text) =
                                        block.get("thinking").or_else(|| block.get("text")).and_then(Value::as_str)
                                    {
                                        let clean = text.trim();
                                        if !clean.is_empty() {
                                            entries.push(Entry::Thought {
                                                turn,
                                                text: clean.to_string(),
                                                ts_ms: last_ts_ms,
                                            });
                                        }
                                    }
                                }
                                Some("tool_use") => {
                                    let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                                    let input = block.get("input").unwrap_or(&Value::Null);
                                    if matches!(name, "TodoWrite" | "CreatePlan")
                                        && let Some(todos) = input.get("todos").and_then(Value::as_array)
                                    {
                                        let items = format_todos(todos);
                                        if !items.is_empty() {
                                            entries.push(Entry::Plan { turn, items, ts_ms: last_ts_ms });
                                            continue;
                                        }
                                    }
                                    tool_seq += 1;
                                    let id = block
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_string)
                                        .unwrap_or_else(|| format!("cursor-tool-{turn}-{tool_seq}"));
                                    let (tool_kind, title) = summarize_cursor_tool(name, input);
                                    let detail = cursor_tool_detail(name, input);
                                    let idx = entries.len();
                                    entries.push(Entry::ToolCall {
                                        turn,
                                        id,
                                        title,
                                        tool_kind,
                                        status: "in_progress".to_string(),
                                        detail,
                                        attachments: vec![],
                                        ts_ms: last_ts_ms,
                                    });
                                    open_tools.push(idx);
                                }
                                Some("text") => {
                                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                                        let clean = text.trim();
                                        if !clean.is_empty() {
                                            entries.push(Entry::Assistant {
                                                turn,
                                                text: clean.to_string(),
                                                attachments: vec![],
                                                ts_ms: last_ts_ms,
                                            });
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if !entries.is_empty() || !meta.is_empty() {
        if meta.session_id.is_none()
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str()).map(str::trim).filter(|s| !s.is_empty())
        {
            meta.session_id = Some(stem.to_string());
        }
        meta.provider.get_or_insert_with(|| "cursor".to_string());
    }
    (entries, meta)
}

pub(crate) fn clean_grok_user_text(raw: &str) -> String {
    let mut s = raw.to_string();
    for (open, close) in [("<timestamp>", "</timestamp>"), ("<user_info>", "</user_info>")] {
        while let Some(start) = s.find(open) {
            let after_start = start + open.len();
            if let Some(rel_end) = s[after_start..].find(close) {
                let end = after_start + rel_end + close.len();
                s.replace_range(start..end, "");
            } else {
                break;
            }
        }
    }
    if let Some(start) = s.find("<user_query>") {
        let after = &s[start + "<user_query>".len()..];
        let inner = if let Some(end) = after.find("</user_query>") { &after[..end] } else { after };
        return strip_system_reminders(inner);
    }
    strip_system_reminders(&s)
}

pub(crate) fn parse_grok_jsonl(path: &Path) -> (Vec<Entry>, ReadSessionMeta) {
    let lines = read_bounded_lines(path);
    let mut entries: Vec<Entry> = Vec::new();
    let mut meta = ReadSessionMeta::default();
    let mut turn: u64 = 0;
    let mut last_ts_ms: u64 = created_ms(path);

    if let Some(dir) = path.parent()
        && let Ok(raw) = fs::read_to_string(dir.join("summary.json"))
        && let Ok(sv) = serde_json::from_str::<Value>(&raw)
    {
        if let Some(sid) = sv.pointer("/info/id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            meta.session_id = Some(sid.to_string());
        }
        if let Some(m) = sv.get("current_model_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            meta.model = Some(m.to_string());
        }
        if let Some(c) = sv.get("created_at").and_then(Value::as_str).map(parse_ts_ms).filter(|&t| t > 0) {
            last_ts_ms = c;
        }
    }

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(ts) =
            v.get("ts").or_else(|| v.get("timestamp")).and_then(Value::as_str).map(parse_ts_ms).filter(|&t| t > 0)
        {
            last_ts_ms = ts;
        }
        match v.get("type").and_then(Value::as_str) {
            Some("user") => {
                let Some(content) = v.get("content") else {
                    continue;
                };
                let mut text_parts = Vec::new();
                match content {
                    Value::String(s) => {
                        let clean = clean_grok_user_text(s);
                        if !clean.is_empty() {
                            text_parts.push(clean);
                        }
                    }
                    Value::Array(blocks) => {
                        for block in blocks {
                            if block.get("type").and_then(Value::as_str) == Some("text")
                                && let Some(raw) = block.get("text").and_then(Value::as_str)
                            {
                                let clean = clean_grok_user_text(raw);
                                if !clean.is_empty() {
                                    text_parts.push(clean);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                let joined = text_parts.join("\n\n");
                let mut attachments = media::extract_content_images(Some(content));
                media::merge_dedup_attachments(&mut attachments, media::extract_inline_image_paths(&joined));
                if !joined.is_empty() || !attachments.is_empty() {
                    turn += 1;
                    entries.push(Entry::User { turn, from: None, text: joined, attachments, ts_ms: last_ts_ms });
                }
            }
            Some("reasoning") => {
                if let Some(summary) = v.get("summary").and_then(Value::as_array) {
                    let parts: Vec<&str> = summary
                        .iter()
                        .filter_map(|item| {
                            item.as_str()
                                .or_else(|| item.get("text").and_then(Value::as_str))
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        })
                        .collect();
                    if !parts.is_empty() {
                        entries.push(Entry::Thought { turn, text: parts.join("\n"), ts_ms: last_ts_ms });
                    }
                }
            }
            Some("assistant") => {
                if let Some(m) = v.get("model_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    meta.model = Some(m.to_string());
                }
                let Some(content) = v.get("content") else {
                    continue;
                };
                match content {
                    Value::String(s) => {
                        let clean = s.trim();
                        if !clean.is_empty() {
                            entries.push(Entry::Assistant {
                                turn,
                                text: clean.to_string(),
                                attachments: vec![],
                                ts_ms: last_ts_ms,
                            });
                        }
                    }
                    Value::Array(blocks) => {
                        for block in blocks {
                            if block.get("type").and_then(Value::as_str) == Some("text")
                                && let Some(text) = block.get("text").and_then(Value::as_str)
                            {
                                let clean = text.trim();
                                if !clean.is_empty() {
                                    entries.push(Entry::Assistant {
                                        turn,
                                        text: clean.to_string(),
                                        attachments: vec![],
                                        ts_ms: last_ts_ms,
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if !entries.is_empty() || !meta.is_empty() {
        if meta.session_id.is_none() {
            meta.session_id = grok_sid_from_path(path);
        }
        meta.provider.get_or_insert_with(|| "grok".to_string());
    }
    (entries, meta)
}
