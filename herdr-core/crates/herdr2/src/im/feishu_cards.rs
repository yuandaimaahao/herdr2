//! Feishu Card 2.0 builders for agent lists, collapsible terminal blocks, approvals, and elicitations.

use crate::im::formatting::normalize_feishu_markdown;
use crate::im::platform::{AgentListItem, ApprovalPrompt, AskPrompt};
use serde_json::{Value, json};

pub(super) fn build_markdown_card(md: &str) -> Value {
    json!({
        "schema": "2.0",
        "config": { "wide_screen_mode": true, "update_multi": true },
        "body": { "elements": [{ "tag": "markdown", "content": md }] }
    })
}

/// Builds a Feishu Card 2.0 with a collapsed `collapsible_panel` when `raw_text` contains a long
/// ```` ```terminal ```` block (> 12 lines), keeping IM chats clean and scannable.
pub(super) fn build_collapsible_terminal_card(raw_text: &str) -> Option<Value> {
    let start_tag = "```terminal\n";
    let start = raw_text.find(start_tag)?;
    let after_start = &raw_text[start + start_tag.len()..];
    let end_rel = after_start.find("\n```").or_else(|| after_start.find("```"))?;
    let term_body = after_start[..end_rel].trim_matches('\n');
    let line_count = term_body.lines().count();
    if line_count <= 12 {
        return None;
    }

    let before = raw_text[..start].trim();
    let close_skip = if after_start[end_rel..].starts_with("\n```") { 4 } else { 3 };
    let after = after_start[end_rel + close_skip..].trim();

    let mut elements: Vec<Value> = Vec::new();
    if !before.is_empty() {
        elements.push(json!({
            "tag": "markdown",
            "content": normalize_feishu_markdown(before),
        }));
    }
    elements.push(json!({
        "tag": "collapsible_panel",
        "expanded": false,
        "header": {
            "title": {
                "tag": "plain_text",
                "content": format!("🖥️ 展开完整终端输出（{line_count} 行）"),
            }
        },
        "border": { "color": "grey", "corner_radius": "6px" },
        "vertical_spacing": "4px",
        "padding": "6px 10px 6px 10px",
        "elements": [{
            "tag": "markdown",
            "content": format!("```text\n{term_body}\n```"),
        }]
    }));
    if !after.is_empty() {
        elements.push(json!({
            "tag": "markdown",
            "content": normalize_feishu_markdown(after),
        }));
    }
    Some(json!({
        "schema": "2.0",
        "config": { "wide_screen_mode": true, "update_multi": true },
        "body": { "elements": elements }
    }))
}

pub(super) fn build_agent_list_card(items: &[AgentListItem], markdown: &str) -> Value {
    let visible_items: Vec<&AgentListItem> = items
        .iter()
        .filter(|it| it.is_live && !it.is_trashed && !matches!(it.status_state.as_str(), "finished" | "removed"))
        .collect();
    let header_title = format!("🤖 Agent 列表（共 {} 个）", visible_items.len());
    let mut elements = vec![json!({
        "tag": "markdown",
        "content": normalize_feishu_markdown(markdown),
    })];
    if !visible_items.is_empty() {
        let mut columns: Vec<Value> = Vec::new();
        for item in visible_items.iter().take(12) {
            let label =
                if item.is_active { format!("✓ {}", item.address) } else { format!("对话 {}", item.address) };
            columns.push(json!({
                "tag": "column",
                "width": "auto",
                "elements": [{
                    "tag": "button",
                    "text": { "tag": "plain_text", "content": label },
                    "type": if item.is_active { "primary" } else { "default" },
                    "value": { "action": "command", "command": format!("/use {}", item.address) }
                }]
            }));
        }
        elements.push(json!({
            "tag": "column_set",
            "flex_mode": "flow",
            "columns": columns
        }));
    }
    json!({
        "schema": "2.0",
        "config": { "wide_screen_mode": true, "update_multi": true },
        "header": {
            "template": "blue",
            "title": {
                "tag": "plain_text",
                "content": header_title
            }
        },
        "body": { "elements": elements }
    })
}

pub(super) fn build_approval_card(prompt: &ApprovalPrompt, resolved: Option<(bool, &str)>) -> Value {
    let (title, template) = match resolved {
        None => (format!("⚠️ 操作权限确认 (#{})", prompt.approval_id), "orange"),
        Some((true, _)) => (format!("✅ 已批准执行 (#{})", prompt.approval_id), "green"),
        Some((false, _)) => (format!("🚫 已拒绝执行 (#{})", prompt.approval_id), "red"),
    };
    let mut md = format!("**会话**：`{}`\n**请求**：{}", prompt.target_label, prompt.title);
    if let Some(d) = &prompt.detail
        && !d.trim().is_empty()
    {
        md.push_str(&format!("\n**类型**：`{}`", d.trim()));
    }
    if let Some((approved, actor)) = resolved {
        let verb = if approved { "批准" } else { "拒绝" };
        md.push_str(&format!("\n\n**结果**：已由 `{actor}` {verb}。"));
    }
    let mut elements = vec![json!({ "tag": "markdown", "content": md })];
    if resolved.is_none() {
        elements.push(json!({
            "tag": "column_set",
            "flex_mode": "flow",
            "columns": [
                {
                    "tag": "column",
                    "width": "auto",
                    "elements": [{
                        "tag": "button",
                        "text": { "tag": "plain_text", "content": "✓ 批准执行" },
                        "type": "primary",
                        "value": { "action": "approve", "approvalId": prompt.approval_id }
                    }]
                },
                {
                    "tag": "column",
                    "width": "auto",
                    "elements": [{
                        "tag": "button",
                        "text": { "tag": "plain_text", "content": "✕ 拒绝执行" },
                        "type": "danger",
                        "value": { "action": "reject", "approvalId": prompt.approval_id }
                    }]
                }
            ]
        }));
    }
    json!({
        "schema": "2.0",
        "config": { "wide_screen_mode": true, "update_multi": true },
        "header": {
            "title": { "tag": "plain_text", "content": title },
            "template": template
        },
        "body": { "elements": elements }
    })
}

pub(super) fn build_ask_card(prompt: &AskPrompt, resolved_answer: Option<&str>) -> Value {
    let (title, template) = match resolved_answer {
        None => (format!("🙋 Agent 需要你的确认 (#{})", prompt.ask_id), "blue"),
        Some(_) => (format!("✅ 已提交回答 (#{})", prompt.ask_id), "green"),
    };
    let mut md = format!("**会话**：`{}`\n\n{}", prompt.target_label, prompt.question);
    if let Some(ans) = resolved_answer {
        md.push_str(&format!("\n\n**你的回答**：{ans}"));
    }
    let mut elements = vec![json!({ "tag": "markdown", "content": md })];
    if resolved_answer.is_none() {
        for opt in &prompt.options {
            let label = match &opt.description {
                Some(d) if !d.trim().is_empty() => format!("{}. {} — {}", opt.index + 1, opt.label, d.trim()),
                _ => format!("{}. {}", opt.index + 1, opt.label),
            };
            elements.push(json!({
                "tag": "button",
                "text": { "tag": "plain_text", "content": label },
                "type": if opt.index == 0 { "primary" } else { "default" },
                "width": "fill",
                "size": "medium",
                "value": { "action": "ask", "askId": prompt.ask_id, "askOption": opt.index }
            }));
        }
    }
    json!({
        "schema": "2.0",
        "config": { "wide_screen_mode": true, "update_multi": true },
        "header": {
            "title": { "tag": "plain_text", "content": title },
            "template": template
        },
        "body": { "elements": elements }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsible_terminal_card_triggers_only_for_long_blocks() {
        let short = "🖥️ **`t1` 终端输出**\n```terminal\nline 1\nline 2\n```";
        assert!(build_collapsible_terminal_card(short).is_none());

        let long_lines = (0..16).map(|i| format!("row {i}")).collect::<Vec<_>>().join("\n");
        let long = format!("🖥️ **`t1` 终端输出**\n```terminal\n{long_lines}\n```");
        let card = build_collapsible_terminal_card(&long).expect("should build collapsible card");
        let elems = card["body"]["elements"].as_array().unwrap();
        assert_eq!(elems[0]["tag"], "markdown");
        assert_eq!(elems[1]["tag"], "collapsible_panel");
        assert_eq!(elems[1]["expanded"], false);
        assert!(elems[1]["header"]["title"]["content"].as_str().unwrap().contains("16 行"));
    }

    #[test]
    fn agent_list_card_filters_out_trashed_and_removed_and_builds_switch_buttons() {
        let items = vec![
            AgentListItem {
                index: 1,
                address: "a1".into(),
                name: Some("api".into()),
                is_pty: false,
                preset_or_prog: "claude".into(),
                agent_type: Some("claude".into()),
                model: Some("claude-opus-4-6".into()),
                effort: Some("high".into()),
                cwd: "/work/app".into(),
                status_state: "idle".into(),
                status_detail: None,
                completed_turns: 2,
                completed_tasks: vec!["完成接口设计".into()],
                summary: None,
                is_active: true,
                is_live: true,
                is_trashed: false,
            },
            AgentListItem {
                index: 2,
                address: "t2".into(),
                name: None,
                is_pty: true,
                preset_or_prog: "codex".into(),
                agent_type: Some("codex".into()),
                model: None,
                effort: None,
                cwd: "/work/app".into(),
                status_state: "removed".into(),
                status_detail: None,
                completed_turns: 1,
                completed_tasks: vec![],
                summary: None,
                is_active: false,
                is_live: false,
                is_trashed: false,
            },
            AgentListItem {
                index: 3,
                address: "a3".into(),
                name: None,
                is_pty: false,
                preset_or_prog: "claude".into(),
                agent_type: Some("claude".into()),
                model: None,
                effort: None,
                cwd: "/work/app".into(),
                status_state: "idle".into(),
                status_detail: None,
                completed_turns: 1,
                completed_tasks: vec![],
                summary: None,
                is_active: false,
                is_live: true,
                is_trashed: true,
            },
            AgentListItem {
                index: 4,
                address: "a4".into(),
                name: None,
                is_pty: false,
                preset_or_prog: "agy".into(),
                agent_type: Some("agy".into()),
                model: Some("gemini-4-carbon-high".into()),
                effort: Some("high".into()),
                cwd: "/work/app".into(),
                status_state: "idle".into(),
                status_detail: None,
                completed_turns: 0,
                completed_tasks: vec![],
                summary: None,
                is_active: false,
                is_live: true,
                is_trashed: false,
            },
        ];
        let card = build_agent_list_card(&items, "## agents");
        assert_eq!(card["header"]["title"]["content"], "🤖 Agent 列表（共 2 个）");
        let elems = card["body"]["elements"].as_array().unwrap();
        assert_eq!(elems.len(), 2);
        let cols = elems[1]["columns"].as_array().unwrap();
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[0]["elements"][0]["text"]["content"], "✓ a1");
        assert_eq!(cols[0]["elements"][0]["value"]["command"], "/use a1");
        assert_eq!(cols[1]["elements"][0]["text"]["content"], "对话 a4");
        assert_eq!(cols[1]["elements"][0]["value"]["command"], "/use a4");
    }
}
