//! Feishu Card 2.0 builders and Markdown normalizer for agent lists, collapsible terminal blocks,
//! rich Markdown replies, approvals, and elicitations.

use crate::im::platform::{AgentListItem, ApprovalPrompt, AskPrompt};
use serde_json::{Value, json};

/// Normalizes Markdown for Feishu Card 2.0 and `post` rendering:
/// - Normalizes `\r\n` -> `\n` and converts ` ```terminal ` fences to ` ```text `.
/// - Rewrites non-web links such as `[foo.rs](file:///abs/path#L10-L20)` outside code spans into
///   crisp inline code badges (`` `foo.rs:10-20` ``) because Feishu rejects/breaks `file://` URLs.
/// - Ensures blank lines around Markdown pipe tables, before/after horizontal rules (`---`,
///   preventing accidental Setext `H2` headings), before ATX headings, and after `>` blockquotes.
pub fn normalize_feishu_markdown(text: &str) -> String {
    let unified = text.replace("\r\n", "\n");
    let lines: Vec<&str> = unified.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 8);
    let mut in_code = false;

    for (i, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            if in_code && trimmed == "```terminal" {
                let indent = &raw_line[..raw_line.len() - raw_line.trim_start().len()];
                out.push(format!("{indent}```text"));
            } else {
                out.push((*raw_line).to_string());
            }
            continue;
        }
        if in_code {
            out.push((*raw_line).to_string());
            continue;
        }

        let line = rewrite_non_web_md_links(raw_line);
        let line_trimmed = line.trim();
        let prev_non_empty = out.last().is_some_and(|l| !l.trim().is_empty());
        let prev_is_quote = out.last().is_some_and(|l| l.trim_start().starts_with('>'));

        let is_table = line_trimmed.starts_with('|') && line_trimmed.ends_with('|');
        let prev_is_table = i > 0 && {
            let p = lines[i - 1].trim();
            p.starts_with('|') && p.ends_with('|')
        };
        let is_hr = is_markdown_hr(line_trimmed);
        let is_heading = is_atx_heading(line_trimmed);
        let is_quote = line_trimmed.starts_with('>');

        if (is_table && !prev_is_table && prev_non_empty)
            || (!is_table && prev_is_table && !line_trimmed.is_empty())
            || (is_hr && prev_non_empty)
            || (is_heading && prev_non_empty)
            || (prev_is_quote && !is_quote && !line_trimmed.is_empty())
        {
            out.push(String::new());
        }

        out.push(line);

        if is_hr && i + 1 < lines.len() && !lines[i + 1].trim().is_empty() {
            out.push(String::new());
        }
    }
    out.join("\n")
}

fn is_markdown_hr(trimmed: &str) -> bool {
    trimmed.len() >= 3
        && (trimmed.chars().all(|c| c == '-') || trimmed.chars().all(|c| c == '*') || trimmed.chars().all(|c| c == '_'))
}

fn is_atx_heading(trimmed: &str) -> bool {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ')
}

fn is_supported_feishu_link_scheme(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("lark://")
        || lower.starts_with("feishu://")
        || lower.starts_with("mailto:")
}

fn format_local_link_badge(label: &str, url: &str) -> String {
    let clean_label = label.trim();
    if clean_label.is_empty() {
        return String::new();
    }
    let bare = clean_label.trim_matches('`').trim();
    if bare.is_empty() {
        return clean_label.to_string();
    }
    let line_suffix = url.rsplit_once('#').and_then(|(_, frag)| {
        let f = frag.trim();
        let rest = f.strip_prefix('L').or_else(|| f.strip_prefix('l'))?;
        if rest.is_empty() || !rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return None;
        }
        let normalized_range = rest.replace("-L", "-").replace("-l", "-");
        Some(normalized_range)
    });
    if let Some(lines_str) = line_suffix
        && !bare.contains(':')
        && !bare.contains("#L")
    {
        format!("`{bare}:{lines_str}`")
    } else if clean_label.starts_with('`') && clean_label.ends_with('`') {
        clean_label.to_string()
    } else {
        format!("`{bare}`")
    }
}

/// Rewrites `[label](non_http_url)` into inline code outside `` `...` `` spans while leaving
/// standard `https://` / `lark://` links and inline code untouched.
fn rewrite_non_web_md_links(line: &str) -> String {
    if !line.contains("](") {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let tick_start = i;
            let mut tick_len = 0usize;
            while i < bytes.len() && bytes[i] == b'`' {
                tick_len += 1;
                i += 1;
            }
            let delim = &line[tick_start..tick_start + tick_len];
            if let Some(rel_end) = line[i..].find(delim) {
                let end = i + rel_end + tick_len;
                out.push_str(&line[tick_start..end]);
                i = end;
            } else {
                out.push_str(&line[tick_start..]);
                break;
            }
            continue;
        }
        if bytes[i] == b'['
            && let Some(parsed) = try_parse_md_link(&line[i..])
        {
            let (label, url, consumed) = parsed;
            if is_supported_feishu_link_scheme(url) {
                out.push_str(&line[i..i + consumed]);
            } else {
                out.push_str(&format_local_link_badge(label, url));
            }
            i += consumed;
            continue;
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn try_parse_md_link(s: &str) -> Option<(&str, &str, usize)> {
    let after_open = s.strip_prefix('[')?;
    let mut depth = 1usize;
    let mut in_ticks = false;
    let mut close_bracket = None;
    for (idx, ch) in after_open.char_indices() {
        if ch == '`' {
            in_ticks = !in_ticks;
            continue;
        }
        if in_ticks {
            continue;
        }
        if ch == '[' {
            depth += 1;
        } else if ch == ']' {
            depth -= 1;
            if depth == 0 {
                close_bracket = Some(idx);
                break;
            }
        }
    }
    let rbr = close_bracket?;
    let label = &after_open[..rbr];
    let after_rbr = after_open[rbr + 1..].strip_prefix('(')?;
    let mut paren_depth = 1usize;
    let mut close_paren = None;
    for (idx, ch) in after_rbr.char_indices() {
        if ch == '(' {
            paren_depth += 1;
        } else if ch == ')' {
            paren_depth -= 1;
            if paren_depth == 0 {
                close_paren = Some(idx);
                break;
            }
        }
    }
    let rparen = close_paren?;
    let url = &after_rbr[..rparen];
    // Total bytes consumed in `s`: '[' (1) + rbr + "](" (2) + rparen + ')' (1)
    Some((label, url, 1 + rbr + 2 + rparen + 1))
}

/// Returns `true` if `text` contains a Markdown pipe table outside fenced code blocks.
pub fn has_markdown_table(text: &str) -> bool {
    let mut in_code = false;
    let lines: Vec<&str> = text.split('\n').collect();
    for pair in lines.windows(2) {
        let a = pair[0].trim();
        let b = pair[1].trim();
        if a.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        if a.contains('|') && b.contains('|') && b.contains("---") {
            return true;
        }
    }
    false
}

/// Returns `true` when `text` contains structured Markdown syntax (headings, lists, code blocks or
/// inline code, blockquotes, horizontal rules, bold/strikethrough, tables, or links) that Feishu's
/// legacy `post` message type cannot render faithfully and therefore requires a Card 2.0 message.
pub(super) fn has_feishu_rich_markdown(text: &str) -> bool {
    if text.contains("```")
        || text.contains('`')
        || text.contains("**")
        || text.contains("~~")
        || text.contains("](")
        || has_markdown_table(text)
    {
        return true;
    }
    for line in text.lines() {
        let t = line.trim();
        if is_atx_heading(t)
            || is_markdown_hr(t)
            || t.starts_with("> ")
            || t == ">"
            || t.starts_with("- ")
            || t.starts_with("* ")
        {
            return true;
        }
        let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && t.as_bytes().get(digits..digits + 2) == Some(b". ") {
            return true;
        }
    }
    false
}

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
    // Never hide a blocked permission/question prompt behind a collapsed panel on mobile.
    if before.contains("> ⚠️") {
        return None;
    }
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

fn compact_feishu_button_label(raw: &str, max_chars: usize) -> String {
    let clean = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max_chars {
        clean
    } else {
        let head: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

pub(super) fn build_ask_card(prompt: &AskPrompt, resolved_answer: Option<&str>) -> Value {
    let (title, template) = match resolved_answer {
        None => (format!("🙋 Agent 需要你的确认 (#{})", prompt.ask_id), "blue"),
        Some(_) => (format!("✅ 已提交回答 (#{})", prompt.ask_id), "green"),
    };
    let mut md = format!("**会话**：`{}`\n\n{}", prompt.target_label, prompt.question.trim());
    // Render full option labels and descriptions in wrapped Markdown so Feishu mobile never
    // truncates long descriptions inside single-line buttons.
    if resolved_answer.is_none() && !prompt.options.is_empty() {
        md.push_str("\n\n");
        for opt in &prompt.options {
            match opt.description.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(d) => md.push_str(&format!("{}. **{}** — {d}\n", opt.index + 1, opt.label.trim())),
                None => md.push_str(&format!("{}. {}\n", opt.index + 1, opt.label.trim())),
            }
        }
        md = md.trim_end().to_string();
    }
    if let Some(ans) = resolved_answer {
        md.push_str(&format!("\n\n**你的回答**：{ans}"));
    }
    let mut elements = vec![json!({ "tag": "markdown", "content": normalize_feishu_markdown(&md) })];
    if resolved_answer.is_none() {
        for opt in &prompt.options {
            let short = compact_feishu_button_label(&opt.label, 24);
            let btn_label = format!("{}. {short}", opt.index + 1);
            elements.push(json!({
                "tag": "button",
                "text": { "tag": "plain_text", "content": btn_label },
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

    #[test]
    fn normalize_feishu_markdown_rewrites_file_links_and_separates_blocks_cleanly() {
        let raw = concat!(
            "> 🗜️ 上下文已自动压缩\n",
            "### 1. 主要改动\n",
            "- 核心模块：[resume.rs](file:///home/dev/herdr2/src/resume.rs#L120-L145) 与 [notes.md](file:///tmp/notes.md)\n",
            "- 在线文档：[飞书开放平台](https://open.feishu.cn/document) 与行内代码 `[keep](file:///raw)`\n",
            "段落末尾紧跟分割线\n",
            "---\n",
            "```rust\n",
            "// 代码块内不改写: [ignore](file:///inside/code)\n",
            "```\n"
        );
        let norm = normalize_feishu_markdown(raw);
        assert!(norm.contains("`resume.rs:120-145`"), "expected file+line badge:\n{norm}");
        assert!(norm.contains("`notes.md`"), "expected file badge:\n{norm}");
        assert!(!norm.contains("file:///home/dev"), "file:// url leaked:\n{norm}");
        assert!(norm.contains("[飞书开放平台](https://open.feishu.cn/document)"), "https link lost:\n{norm}");
        assert!(norm.contains("`[keep](file:///raw)`"), "inline code altered:\n{norm}");
        assert!(norm.contains("[ignore](file:///inside/code)"), "fenced code altered:\n{norm}");
        // Blank line after blockquote before heading, and before `---` to avoid Setext H2.
        assert!(norm.contains("> 🗜️ 上下文已自动压缩\n\n### 1. 主要改动"), "missing quote->heading gap:\n{norm}");
        assert!(norm.contains("段落末尾紧跟分割线\n\n---\n\n```rust"), "missing hr spacing:\n{norm}");

        assert!(has_feishu_rich_markdown(&norm));
        assert!(!has_feishu_rich_markdown("已收到请求，请稍候。"));
    }

    #[test]
    fn ask_card_renders_full_options_in_markdown_and_keeps_mobile_buttons_concise() {
        let prompt = AskPrompt {
            ask_id: 7,
            target_label: "t1".into(),
            question: "无绑定模式应该作为默认行为，还是通过配置开关开启？".into(),
            options: vec![
                crate::im::platform::AskPromptOption {
                    index: 0,
                    label: "默认支持无绑定模式并保留现有会话别名以便平滑迁移".into(),
                    description: Some("任意绝对路径或存在的目录作为 root 都可直接操作，无需额外配置。".into()),
                },
                crate::im::platform::AskPromptOption {
                    index: 1,
                    label: "通过配置开关显式开启".into(),
                    description: None,
                },
            ],
        };
        let card = build_ask_card(&prompt, None);
        let elems = card["body"]["elements"].as_array().unwrap();
        let md = elems[0]["content"].as_str().unwrap();
        assert!(md.contains("1. **默认支持无绑定模式并保留现有会话别名以便平滑迁移** — 任意绝对路径"), "{md}");
        assert!(md.contains("2. 通过配置开关显式开启"), "{md}");
        let btn0 = elems[1]["text"]["content"].as_str().unwrap();
        assert!(btn0.starts_with("1. "), "{btn0}");
        assert!(btn0.chars().count() <= 28, "button text should stay concise on mobile: {btn0}");
        assert!(
            !btn0.contains("任意绝对路径"),
            "long description must stay in markdown, not single-line button: {btn0}"
        );
    }

    #[test]
    fn collapsible_terminal_card_never_hides_blocked_question_prompts() {
        let long_lines = (0..18).map(|i| format!("option {i}")).collect::<Vec<_>>().join("\n");
        let blocked = format!(
            "> ⚠️ **`t1` 正在等待交互提问** — 可直接回复继续\n\n🖥️ **`t1` 终端输出**\n```terminal\n{long_lines}\n```"
        );
        assert!(build_collapsible_terminal_card(&blocked).is_none());
    }
}
