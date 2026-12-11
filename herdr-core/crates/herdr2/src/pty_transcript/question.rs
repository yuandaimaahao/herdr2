//! Structured extraction and mobile-friendly Markdown formatting for interactive
//! CLI question tool calls (`ask_question`, `AskUserQuestion`, `request_user_input`, etc.).

use serde_json::Value;

use crate::status::is_question_tool_name;
use crate::transcript::cap_tool_detail;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedQuestionOption {
    label: String,
    description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedQuestionItem {
    header: Option<String>,
    question: String,
    multi_select: bool,
    options: Vec<ParsedQuestionOption>,
}

pub(crate) fn is_question_tool(name: &str) -> bool {
    is_question_tool_name(&name.trim().to_ascii_lowercase())
}

fn clean_inline(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn compact_snippet(s: &str, max_chars: usize) -> String {
    let clean = clean_inline(s);
    if clean.chars().count() <= max_chars {
        clean
    } else {
        let head: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn parse_option_value(val: &Value) -> Option<ParsedQuestionOption> {
    match val {
        Value::String(s) => {
            let label = clean_inline(s);
            (!label.is_empty()).then_some(ParsedQuestionOption { label, description: None })
        }
        Value::Object(obj) => {
            let label = obj
                .get("label")
                .or_else(|| obj.get("title"))
                .or_else(|| obj.get("text"))
                .or_else(|| obj.get("value"))
                .and_then(Value::as_str)
                .map(clean_inline)
                .filter(|s| !s.is_empty())?;
            let description = obj
                .get("description")
                .or_else(|| obj.get("desc"))
                .and_then(Value::as_str)
                .map(clean_inline)
                .filter(|s| !s.is_empty() && *s != label);
            Some(ParsedQuestionOption { label, description })
        }
        _ => None,
    }
}

fn parse_question_item(val: &Value) -> Option<ParsedQuestionItem> {
    let obj = val.as_object()?;
    let question = obj
        .get("question")
        .or_else(|| obj.get("prompt"))
        .or_else(|| obj.get("text"))
        .or_else(|| obj.get("title"))
        .and_then(Value::as_str)
        .map(clean_inline)
        .filter(|s| !s.is_empty())?;
    let header = obj
        .get("header")
        .or_else(|| obj.get("category"))
        .and_then(Value::as_str)
        .map(clean_inline)
        .filter(|s| !s.is_empty() && *s != question);
    let multi_select = obj
        .get("multiSelect")
        .or_else(|| obj.get("is_multi_select"))
        .or_else(|| obj.get("multi_select"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let options_val = obj.get("options").or_else(|| obj.get("choices"));
    let parsed_options_arr;
    let options_slice = match options_val {
        Some(Value::Array(arr)) => Some(arr.as_slice()),
        Some(Value::String(raw)) => {
            parsed_options_arr = serde_json::from_str::<Vec<Value>>(raw).ok();
            parsed_options_arr.as_deref()
        }
        _ => None,
    };
    let options = options_slice
        .map(|arr| arr.iter().filter_map(parse_option_value).collect::<Vec<_>>())
        .unwrap_or_default();
    Some(ParsedQuestionItem { header, question, multi_select, options })
}

fn extract_question_items(args: &Value) -> Vec<ParsedQuestionItem> {
    let parsed_root;
    let root = match args {
        Value::String(raw) => {
            parsed_root = serde_json::from_str::<Value>(raw).unwrap_or(Value::Null);
            &parsed_root
        }
        other => other,
    };
    if let Some(q_val) = root.get("questions") {
        let parsed_arr;
        let arr = match q_val {
            Value::Array(a) => Some(a.as_slice()),
            // Antigravity CLI (`agy`) serializes `args.questions` as a JSON string in `transcript.jsonl`.
            Value::String(raw) => {
                parsed_arr = serde_json::from_str::<Vec<Value>>(raw).ok();
                parsed_arr.as_deref()
            }
            _ => None,
        };
        if let Some(items_raw) = arr {
            let items: Vec<ParsedQuestionItem> = items_raw.iter().filter_map(parse_question_item).collect();
            if !items.is_empty() {
                return items;
            }
        }
    }
    if let Some(single) = parse_question_item(root) {
        return vec![single];
    }
    Vec::new()
}

/// Summarizes an interactive question tool call (`AskUserQuestion`, `ask_question`,
/// `request_user_input`, etc.) into `(Some("ask_question"), title)`.
pub(super) fn summarize_question_tool(name: &str, args: &Value) -> Option<(Option<String>, String)> {
    if !is_question_tool(name) {
        return None;
    }
    let items = extract_question_items(args);
    let title = match items.first() {
        Some(first) if items.len() > 1 => {
            format!("{name}: {} (+{} 个问题)", compact_snippet(&first.question, 60), items.len() - 1)
        }
        Some(first) => format!("{name}: {}", compact_snippet(&first.question, 72)),
        None => name.to_string(),
    };
    Some((Some("ask_question".into()), title))
}

/// Formats an interactive question tool call's questions & options into clean, mobile-friendly
/// Markdown suitable for both Desktop Peek and IM bots (Feishu / Telegram / QQ / WeChat).
pub(super) fn format_question_tool_detail(name: &str, args: &Value) -> Option<String> {
    if !is_question_tool(name) {
        return None;
    }
    let items = extract_question_items(args);
    if items.is_empty() {
        return None;
    }
    let multi_q = items.len() > 1;
    let mut blocks: Vec<String> = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let mut lines: Vec<String> = Vec::new();
        let multi_tag = if item.multi_select { "（可多选）" } else { "" };
        let heading = match (multi_q, item.header.as_deref()) {
            (true, Some(h)) => format!("**问题 {}（{h}）**：{}{multi_tag}", idx + 1, item.question),
            (true, None) => format!("**问题 {}**：{}{multi_tag}", idx + 1, item.question),
            (false, Some(h)) => format!("**{h}**：{}{multi_tag}", item.question),
            (false, None) => format!("**问题**：{}{multi_tag}", item.question),
        };
        lines.push(heading);
        for (opt_idx, opt) in item.options.iter().enumerate() {
            match opt.description.as_deref() {
                Some(desc) => lines.push(format!("{}. **{}** — {desc}", opt_idx + 1, opt.label)),
                None => lines.push(format!("{}. {}", opt_idx + 1, opt.label)),
            }
        }
        blocks.push(lines.join("\n"));
    }
    cap_tool_detail(&blocks.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_agy_stringified_multi_question_payload() {
        let args = json!({
            "questions": r#"[{"is_multi_select":false,"options":["(Recommended) 默认支持无绑定","通过开关开启"],"question":"无绑定模式是否默认开启？"},{"is_multi_select":true,"options":["~/.ssh","~/.cache/buildlink-agent"],"question":"默认保护哪些路径？"}]"#
        });
        let (kind, title) = summarize_question_tool("ask_question", &args).unwrap();
        assert_eq!(kind.as_deref(), Some("ask_question"));
        assert!(title.contains("无绑定模式是否默认开启？"), "{title}");
        assert!(title.contains("+1 个问题"), "{title}");

        let detail = format_question_tool_detail("ask_question", &args).unwrap();
        assert!(detail.contains("**问题 1**：无绑定模式是否默认开启？"), "{detail}");
        assert!(detail.contains("1. (Recommended) 默认支持无绑定"), "{detail}");
        assert!(detail.contains("**问题 2**：默认保护哪些路径？（可多选）"), "{detail}");
        assert!(detail.contains("2. ~/.cache/buildlink-agent"), "{detail}");
    }

    #[test]
    fn formats_claude_and_qoder_ask_user_question_objects() {
        let args = json!({
            "questions": [{
                "header": "修复范围",
                "question": "这次修复覆盖到哪一类？",
                "multiSelect": false,
                "options": [
                    { "label": "全部五类（推荐）", "description": "改动最大，五章都要动。" },
                    { "label": "只修甲类", "description": "仅修高影响问题。" }
                ]
            }]
        });
        let (kind, title) = summarize_question_tool("AskUserQuestion", &args).unwrap();
        assert_eq!(kind.as_deref(), Some("ask_question"));
        assert!(title.contains("这次修复覆盖到哪一类？"), "{title}");

        let detail = format_question_tool_detail("AskUserQuestion", &args).unwrap();
        assert!(detail.contains("**修复范围**：这次修复覆盖到哪一类？"), "{detail}");
        assert!(detail.contains("1. **全部五类（推荐）** — 改动最大，五章都要动。"), "{detail}");
        assert!(detail.contains("2. **只修甲类** — 仅修高影响问题。"), "{detail}");
    }
}
