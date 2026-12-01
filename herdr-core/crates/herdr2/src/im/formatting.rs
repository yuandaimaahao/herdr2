//! Outbound formatting, code-fence-safe IM chunk splitting, Telegram HTML conversion,
//! Feishu Markdown normalization, `[SEND_FILE: ...]` parsing, path safety validation,
//! and QR code rendering (SVG data URL + Unicode terminal art).

use base64::Engine as _;
use qrcode::QrCode;
use qrcode::render::svg;
use std::path::{Path, PathBuf};

/// Splits text into chunks of at most `max_chars` Unicode scalar values while preserving
/// fenced code blocks (` ```lang ... ``` `) cleanly across chunk boundaries.
pub fn split_for_im(text: &str, max_chars: usize) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let limit = max_chars.max(200);
    if trimmed.chars().count() <= limit {
        return vec![trimmed.to_string()];
    }

    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_chars = 0usize;
    let mut open_fence: Option<String> = None;

    for raw_line in trimmed.split('\n') {
        let line_trimmed = raw_line.trim_start();
        let is_fence = line_trimmed.starts_with("```");

        // Reserve room for closing a fence at chunk boundary if needed.
        let fence_close_reserve = if open_fence.is_some() { 5 } else { 0 };
        let line_chars = raw_line.chars().count() + 1;

        if current_chars > 0 && current_chars + line_chars + fence_close_reserve > limit {
            if open_fence.is_some() {
                current.push_str("\n```");
            }
            chunks.push(current.trim_end().to_string());
            current.clear();
            current_chars = 0;
            if let Some(lang) = &open_fence {
                current.push_str("```");
                current.push_str(lang);
                current.push('\n');
                current_chars = current.chars().count();
            }
        }

        // Handle single oversized line by hard-splitting at char boundary.
        if raw_line.chars().count() + fence_close_reserve > limit {
            let mut buf = String::new();
            let mut buf_len = 0usize;
            let piece_limit = limit.saturating_sub(fence_close_reserve + 8).max(64);
            for ch in raw_line.chars() {
                if buf_len >= piece_limit {
                    if !current.is_empty() {
                        current.push('\n');
                    }
                    current.push_str(&buf);
                    if open_fence.is_some() {
                        current.push_str("\n```");
                    }
                    chunks.push(current.trim_end().to_string());
                    current.clear();
                    current_chars = 0;
                    if let Some(lang) = &open_fence {
                        current.push_str("```");
                        current.push_str(lang);
                        current.push('\n');
                        current_chars = current.chars().count();
                    }
                    buf.clear();
                    buf_len = 0;
                }
                buf.push(ch);
                buf_len += 1;
            }
            if !buf.is_empty() {
                if !current.is_empty() && !current.ends_with('\n') {
                    current.push('\n');
                    current_chars += 1;
                }
                current.push_str(&buf);
                current_chars += buf_len;
            }
        } else {
            if !current.is_empty() && !current.ends_with('\n') {
                current.push('\n');
                current_chars += 1;
            }
            current.push_str(raw_line);
            current_chars += raw_line.chars().count();
        }

        if is_fence {
            if open_fence.is_some() {
                open_fence = None;
            } else {
                let lang = line_trimmed.trim_start_matches('`').trim().to_string();
                open_fence = Some(lang);
            }
        }
    }

    if !current.trim().is_empty() {
        chunks.push(current.trim_end().to_string());
    }
    chunks
}

/// Extracts `[SEND_FILE: <path>]` directives from assistant text and returns
/// `(cleaned_text, raw_paths)`.
pub fn extract_send_file_directives(text: &str) -> (String, Vec<String>) {
    let mut paths = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("[SEND_FILE:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "[SEND_FILE:".len()..];
        if let Some(end) = after.find(']') {
            let raw_path = after[..end].trim().trim_matches(|c| c == '"' || c == '\'' || c == '`');
            if !raw_path.is_empty() {
                paths.push(raw_path.to_string());
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    (out.trim().to_string(), paths)
}

/// Validates that a workspace path is safe to register (rejects root, system dirs, and secret dirs).
pub fn validate_safe_workspace_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("路径不能为空".into());
    }
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        std::env::home_dir().unwrap_or_else(|| PathBuf::from("/")).join(rest)
    } else if trimmed == "~" {
        std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
    } else {
        PathBuf::from(trimmed)
    };
    if !expanded.is_absolute() {
        return Err("请提供绝对路径".into());
    }
    let canon = std::fs::canonicalize(&expanded).map_err(|_| format!("目录不存在或无法访问: {}", expanded.display()))?;
    if !canon.is_dir() {
        return Err(format!("路径不是目录: {}", canon.display()));
    }
    let lower = canon.to_string_lossy().to_ascii_lowercase().replace('\\', "/");
    let blocked_exact = ["/", "/etc", "/var", "/usr", "/bin", "/sbin", "/root", "/proc", "/sys", "/dev", "c:/", "c:/windows"];
    if blocked_exact.contains(&lower.as_str()) {
        return Err("禁止将系统根目录或关键系统目录注册为工作区".into());
    }
    let blocked_segments = ["/.ssh", "/.gnupg", "/.aws", "/.kube", "/secrets"];
    if blocked_segments.iter().any(|seg| lower.contains(seg)) {
        return Err("禁止将敏感凭据目录注册为工作区".into());
    }
    Ok(canon)
}

/// Checks whether a local file path is safe to send via `[SEND_FILE: ...]` (must reside inside
/// `cwd` or temp dir, and never inside sensitive credential directories).
pub fn resolve_allowed_send_file(raw: &str, cwd: Option<&str>) -> Option<PathBuf> {
    let candidate = Path::new(raw);
    let path = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        Path::new(cwd?).join(candidate)
    };
    let canon = std::fs::canonicalize(&path).ok()?;
    if !canon.is_file() {
        return None;
    }
    let lower = canon.to_string_lossy().to_ascii_lowercase().replace('\\', "/");
    for forbidden in ["/.ssh/", "/.gnupg/", "/.aws/", "/.kube/", "/secrets/", "/.env"] {
        if lower.contains(forbidden) || lower.ends_with("/.env") {
            return None;
        }
    }
    if let Some(dir) = cwd
        && let Ok(canon_cwd) = std::fs::canonicalize(dir)
        && canon.starts_with(&canon_cwd)
    {
        return Some(canon);
    }
    if let Ok(canon_tmp) = std::fs::canonicalize(std::env::temp_dir())
        && canon.starts_with(&canon_tmp)
    {
        return Some(canon);
    }
    None
}

/// Converts standard Markdown into Telegram-safe HTML (matching `dsh-bridge`'s formatter),
/// avoiding Telegram MarkdownV2 escaping pitfalls.
pub fn format_telegram_html(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    // 1. Protect fenced code blocks ```lang\n...\n```
    let mut code_blocks: Vec<(String, String)> = Vec::new();
    let mut s = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        s.push_str(&rest[..start]);
        let after = &rest[start + 3..];
        if let Some(end) = after.find("```") {
            let block = &after[..end];
            let (lang, code) = match block.find('\n') {
                Some(nl) => {
                    let first = block[..nl].trim();
                    if first.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                        (first.to_string(), block[nl + 1..].trim_end_matches('\r').to_string())
                    } else {
                        (String::new(), block.to_string())
                    }
                }
                None => (String::new(), block.to_string()),
            };
            let idx = code_blocks.len();
            code_blocks.push((lang, code));
            s.push_str(&format!("%%TG_CODE_{idx}%%"));
            rest = &after[end + 3..];
        } else {
            s.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    s.push_str(rest);

    // 2. Protect inline code `...`
    let mut inline_codes: Vec<String> = Vec::new();
    let mut s2 = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '`' {
            let mut code = String::new();
            let mut closed = false;
            while let Some(&next_ch) = chars.peek() {
                if next_ch == '\n' || next_ch == '\r' {
                    break;
                }
                chars.next();
                if next_ch == '`' {
                    closed = true;
                    break;
                }
                code.push(next_ch);
            }
            if closed && !code.is_empty() {
                let idx = inline_codes.len();
                inline_codes.push(code);
                s2.push_str(&format!("%%TG_INLINE_{idx}%%"));
            } else {
                s2.push('`');
                s2.push_str(&code);
            }
        } else {
            s2.push(ch);
        }
    }

    // 3. Escape HTML entities
    let escaped = html_escape(&s2);

    // 4. Line-level transforms (headings, blockquotes, list bullets, horizontal rules)
    let mut lines: Vec<String> = Vec::new();
    for line in escaped.split('\n') {
        let trimmed = line.trim();
        if trimmed.len() >= 3
            && (trimmed.chars().all(|c| c == '-')
                || trimmed.chars().all(|c| c == '*')
                || trimmed.chars().all(|c| c == '_'))
        {
            lines.push("───────────────".into());
            continue;
        }
        if let Some(heading) = strip_md_heading(line) {
            lines.push(format!("<b>{}</b>", format_inline_md(heading)));
            continue;
        }
        if let Some(quote) = line.strip_prefix("&gt; ").or_else(|| line.strip_prefix("&gt;")) {
            lines.push(format!("<blockquote>{}</blockquote>", format_inline_md(quote.trim())));
            continue;
        }
        let indent_len = line.len() - line.trim_start().len();
        let after_indent = &line[indent_len..];
        if let Some(item) = after_indent.strip_prefix("- ").or_else(|| after_indent.strip_prefix("* ")) {
            lines.push(format!("{}• {}", &line[..indent_len], format_inline_md(item)));
            continue;
        }
        lines.push(format_inline_md(line));
    }
    let mut out = lines.join("\n");

    // 5. Restore inline code & fenced blocks
    for (idx, code) in inline_codes.iter().enumerate() {
        let token = format!("%%TG_INLINE_{idx}%%");
        let html = format!("<code>{}</code>", html_escape(code));
        out = out.replace(&token, &html);
    }
    for (idx, (lang, code)) in code_blocks.iter().enumerate() {
        let token = format!("%%TG_CODE_{idx}%%");
        let esc_code = html_escape(code.trim_matches('\n'));
        let html = if lang.is_empty() {
            format!("<pre><code>{esc_code}</code></pre>")
        } else {
            format!("<pre><code class=\"language-{lang}\">{esc_code}</code></pre>")
        };
        out = out.replace(&token, &html);
    }
    out
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn strip_md_heading(line: &str) -> Option<&str> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        Some(line[hashes + 1..].trim())
    } else {
        None
    }
}

fn format_inline_md(line: &str) -> String {
    let mut s = replace_paired(line, "**", "<b>", "</b>");
    s = replace_paired(&s, "~~", "<s>", "</s>");
    s = replace_links(&s);
    s
}

fn replace_paired(input: &str, delim: &str, open_tag: &str, close_tag: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(delim) {
        let after_start = &rest[start + delim.len()..];
        if let Some(end) = after_start.find(delim) {
            let inner = &after_start[..end];
            if !inner.is_empty() {
                out.push_str(&rest[..start]);
                out.push_str(open_tag);
                out.push_str(inner);
                out.push_str(close_tag);
                rest = &after_start[end + delim.len()..];
                continue;
            }
        }
        out.push_str(&rest[..start + delim.len()]);
        rest = after_start;
    }
    out.push_str(rest);
    out
}

fn replace_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(lbr) = rest.find('[') {
        out.push_str(&rest[..lbr]);
        let after_lbr = &rest[lbr + 1..];
        if let Some(rbr) = after_lbr.find("](") {
            let label = &after_lbr[..rbr];
            let after_url = &after_lbr[rbr + 2..];
            if let Some(rparen) = after_url.find(')') {
                let url = &after_url[..rparen];
                if url.starts_with("http://") || url.starts_with("https://") {
                    out.push_str(&format!("<a href=\"{url}\">{label}</a>"));
                    rest = &after_url[rparen + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        rest = after_lbr;
    }
    out.push_str(rest);
    out
}

/// Normalizes Markdown for Feishu `post` (`md`) and Card 2.0 rendering:
/// ensures blank lines around Markdown tables and after blockquotes.
pub fn normalize_feishu_markdown(text: &str) -> String {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.split('\n').collect();
    let mut in_code = false;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            out.push((*line).to_string());
            continue;
        }
        if !in_code {
            let is_table = trimmed.starts_with('|') && trimmed.ends_with('|');
            let prev_is_table = i > 0 && {
                let p = lines[i - 1].trim();
                p.starts_with('|') && p.ends_with('|')
            };
            if is_table && !prev_is_table && !out.last().is_none_or(|l: &String| l.trim().is_empty()) {
                out.push(String::new());
            }
            if !is_table && prev_is_table && !trimmed.is_empty() {
                out.push(String::new());
            }
        }
        out.push((*line).to_string());
    }
    out.join("\n")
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

/// Generates a crisp QR code as a `data:image/svg+xml;base64,...` data URL (for GPUI settings UI)
/// and a Unicode half-block terminal string (for `h2 im login` CLI).
pub fn render_qr_payload(content: &str) -> Option<(String, String)> {
    let code = QrCode::new(content.as_bytes()).ok()?;
    let svg_xml = code
        .render::<svg::Color<'_>>()
        .min_dimensions(220, 220)
        .dark_color(svg::Color("#111111"))
        .light_color(svg::Color("#ffffff"))
        .quiet_zone(true)
        .build();
    let svg_data_url = format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(svg_xml.as_bytes())
    );
    let term_art = render_qr_terminal(&code);
    Some((svg_data_url, term_art))
}

fn render_qr_terminal(code: &QrCode) -> String {
    let width = code.width();
    let quiet = 2usize;
    let total = width + quiet * 2;
    let is_dark = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= quiet + width || y >= quiet + width {
            false
        } else {
            code[(x - quiet, y - quiet)] == qrcode::Color::Dark
        }
    };
    let mut out = String::new();
    let mut y = 0;
    while y < total {
        for x in 0..total {
            let top = is_dark(x, y);
            let bottom = if y + 1 < total { is_dark(x, y + 1) } else { false };
            // Invert for dark terminal backgrounds (white = quiet zone, black = module)
            let ch = match (top, bottom) {
                (true, true) => ' ',
                (true, false) => '▄',
                (false, true) => '▀',
                (false, false) => '█',
            };
            out.push(ch);
        }
        out.push('\n');
        y += 2;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_preserves_code_fences() {
        let mut s = String::from("Intro\n```rust\n");
        for i in 0..40 {
            s.push_str(&format!("let x_{i} = \"hello world from herdr2\";\n"));
        }
        s.push_str("```\nOutro");
        let chunks = split_for_im(&s, 260);
        assert!(chunks.len() >= 3);
        for chunk in &chunks {
            assert_eq!(chunk.matches("```").count() % 2, 0, "unbalanced fence in chunk:\n{chunk}");
        }
    }

    #[test]
    fn telegram_html_formats_markdown_safely() {
        let md = "## Title\nUse **bold** and `a < b`:\n```rust\nfn main() { println!(\"<hi>\"); }\n```\n> quote";
        let html = format_telegram_html(md);
        assert!(html.contains("<b>Title</b>"));
        assert!(html.contains("<b>bold</b>"));
        assert!(html.contains("<code>a &lt; b</code>"));
        assert!(html.contains("<pre><code class=\"language-rust\">fn main() { println!(\"&lt;hi&gt;\"); }</code></pre>"));
        assert!(html.contains("<blockquote>quote</blockquote>"));
    }

    #[test]
    fn extract_send_file_works() {
        let (clean, files) = extract_send_file_directives("Done!\n[SEND_FILE: ./out/report.pdf]\n[SEND_FILE: `/tmp/a.png`]");
        assert_eq!(clean, "Done!");
        assert_eq!(files, vec!["./out/report.pdf", "/tmp/a.png"]);
    }

    #[test]
    fn qr_payload_generates_svg_and_terminal() {
        let (svg_url, term) = render_qr_payload("https://herdr2.work").unwrap();
        assert!(svg_url.starts_with("data:image/svg+xml;base64,"));
        assert!(!term.is_empty());
    }
}
