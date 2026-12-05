//! Outbound formatting, code-fence-safe IM chunk splitting, Telegram HTML conversion,
//! Feishu Markdown normalization, PTY terminal output delta/cleaning/classification,
//! plain-text Markdown downgrade (WeChat / QQ), `[SEND_FILE: ...]` parsing,
//! path safety validation, and QR code rendering (SVG data URL + Unicode terminal art).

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
    let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let expanded = herdr_proto::paths::expand_user_path(trimmed, &home);
    if !expanded.is_absolute() {
        return Err("请提供绝对路径".into());
    }
    let canon =
        std::fs::canonicalize(&expanded).map_err(|_| format!("目录不存在或无法访问: {}", expanded.display()))?;
    if !canon.is_dir() {
        return Err(format!("路径不是目录: {}", canon.display()));
    }
    let lower = canon.to_string_lossy().to_ascii_lowercase().replace('\\', "/");
    let blocked_exact =
        ["/", "/etc", "/var", "/usr", "/bin", "/sbin", "/root", "/proc", "/sys", "/dev", "c:/", "c:/windows"];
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
    let path = if candidate.is_absolute() { candidate.to_path_buf() } else { Path::new(cwd?).join(candidate) };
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
        let trimmed_code = code.trim_matches('\n');
        let esc_code = html_escape(trimmed_code);
        let html = if lang == "terminal" {
            if trimmed_code.lines().count() > 12 {
                format!("<blockquote expandable><pre><code>{esc_code}</code></pre></blockquote>")
            } else {
                format!("<pre><code>{esc_code}</code></pre>")
            }
        } else if lang.is_empty() {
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

pub use super::feishu_cards::{has_markdown_table, normalize_feishu_markdown};

/// Structured result of formatting PTY terminal output for IM delivery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PtyFormattedOutput {
    /// IM-ready Markdown body to send inline (may include a `terminal` or `diff` code fence).
    pub body: String,
    /// Full cleaned output to upload as a `.log` file attachment when the output is too long inline.
    pub attachment_text: Option<String>,
}

/// Strips ANSI CSI/OSC/DCS/charset escape sequences, simulates `\r` carriage-return overwrites
/// and `\x08` backspaces (common in progress bars & spinners), and removes non-printable control chars.
pub fn sanitize_terminal_text(raw: &str) -> String {
    let mut stripped = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    // CSI: ESC [ ... final byte 0x40..=0x7E
                    i += 1;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                b']' | b'P' | b'^' | b'_' => {
                    // OSC / DCS / PM / APC: terminated by BEL (0x07) or ST (ESC \)
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                b'(' | b')' | b'*' | b'+' => {
                    // Charset selection: ESC ( X
                    i = (i + 2).min(bytes.len());
                }
                _ => {
                    i += 1;
                }
            }
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        let len = ch.len_utf8();
        if !ch.is_control() || matches!(ch, '\n' | '\r' | '\t' | '\x08') {
            stripped.push(ch);
        }
        i += len;
    }

    // Normalize \r\n -> \n, then apply single-line \r overwrite & \x08 backspace simulation.
    let normalized = stripped.replace("\r\n", "\n");
    let mut out_lines: Vec<String> = Vec::new();
    for raw_line in normalized.split('\n') {
        let mut buf: Vec<char> = Vec::new();
        let mut cursor: usize = 0;
        for ch in raw_line.chars() {
            match ch {
                '\r' => {
                    cursor = 0;
                }
                '\x08' => {
                    cursor = cursor.saturating_sub(1);
                }
                _ => {
                    if cursor < buf.len() {
                        buf[cursor] = ch;
                    } else {
                        buf.push(ch);
                    }
                    cursor += 1;
                }
            }
        }
        let line: String = buf.into_iter().collect();
        out_lines.push(line.trim_end().to_string());
    }
    out_lines.join("\n")
}

/// Extracts the incremental output added between `before` and `after` terminal snapshots,
/// stripping echoed `sent_prompt` lines at the top when present.
pub fn extract_pty_delta(before: &str, after: &str, sent_prompt: Option<&str>) -> String {
    let before_clean = sanitize_terminal_text(before);
    let after_clean = sanitize_terminal_text(after);

    let mut before_lines: Vec<&str> = before_clean.lines().collect();
    let mut after_lines: Vec<&str> = after_clean.lines().collect();
    while before_lines.last().is_some_and(|l| l.trim().is_empty()) {
        before_lines.pop();
    }
    while after_lines.last().is_some_and(|l| l.trim().is_empty()) {
        after_lines.pop();
    }
    if after_lines.is_empty() {
        return String::new();
    }

    let mut redraw_fallback = false;
    let delta_slice: &[&str] = if before_lines.is_empty() {
        &after_lines
    } else {
        // 1. Check longest common prefix first.
        let lcp = before_lines.iter().zip(after_lines.iter()).take_while(|(a, b)| a == b).count();

        if lcp == before_lines.len() {
            &after_lines[lcp..]
        } else {
            // 2. Anchor search on the trailing non-chrome lines of `before` (handles scrollback shift
            //    and bottom prompt line replacement).
            let anchor_pool: Vec<&str> = before_lines
                .iter()
                .copied()
                .filter(|l| {
                    let unwrapped = strip_tui_block_art(unwrap_box_sides(l));
                    let t = unwrapped.trim();
                    !t.is_empty()
                        && !is_tui_box_or_rule(t)
                        && !is_bare_prompt_line(t)
                        && !is_spinner_or_transient_status(t)
                        && !is_tui_chrome_footer(t)
                })
                .collect();
            let mut anchored_start: Option<usize> = None;
            for anchor_len in [3usize, 2, 1] {
                if anchor_pool.len() < anchor_len {
                    continue;
                }
                let anchor = &anchor_pool[anchor_pool.len() - anchor_len..];
                if anchor_len == 1 && anchor[0].trim().chars().count() < 8 {
                    continue;
                }
                // Find the last occurrence of `anchor` inside `after_lines` (allowing blank/chrome lines only for len==1).
                for idx in (0..=after_lines.len().saturating_sub(anchor_len)).rev() {
                    if &after_lines[idx..idx + anchor_len] == anchor {
                        anchored_start = Some(idx + anchor_len);
                        break;
                    }
                }
                if anchored_start.is_some() {
                    break;
                }
            }

            if let Some(start) = anchored_start {
                &after_lines[start..]
            } else if lcp >= 2 {
                &after_lines[lcp..]
            } else {
                redraw_fallback = true; // full-screen redraw defeated anchors and common prefix
                &after_lines
            }
        }
    };

    // Strip everything above the echoed prompt: scan from the BOTTOM across all lines (TUI redraws
    // can defeat lcp+anchors and hand us the whole screen) so earlier turns never leak to IM.
    let mut lines: Vec<&str> = delta_slice.to_vec();
    if let Some(prompt) = sent_prompt.map(str::trim).filter(|p| !p.is_empty()) {
        let prompt_first = prompt.lines().next().unwrap_or(prompt).trim();
        let prompt_line_count = prompt.lines().count();
        let mut drop_idx: Option<usize> = None;
        for i in (0..lines.len()).rev() {
            let unwrapped = unwrap_box_sides(lines[i]);
            let stripped = strip_leading_prompt_marker(unwrapped.trim());
            if !stripped.is_empty()
                && (stripped == prompt_first
                    || stripped == prompt
                    || (prompt_first.chars().count() >= 4 && stripped.starts_with(prompt_first))
                    || (stripped.chars().count() >= 10 && prompt_first.starts_with(stripped)))
            {
                let mut end = (i + prompt_line_count).min(lines.len());
                while end < lines.len() {
                    let cont = unwrap_box_sides(lines[end]).trim();
                    if !cont.is_empty() && cont.chars().count() >= 4 && prompt.contains(cont) {
                        end += 1;
                    } else {
                        break;
                    }
                }
                drop_idx = Some(end);
                break;
            }
        }
        if drop_idx.is_none() && !before_lines.is_empty() && redraw_fallback {
            // Full-screen redraw without an echoed prompt: drain above the last prompt-looking line.
            for i in (0..lines.len()).rev() {
                let u = unwrap_box_sides(lines[i]).trim();
                let s = strip_leading_prompt_marker(u);
                if s.len() < u.len() && !s.is_empty() {
                    drop_idx = Some(i + 1);
                    break;
                }
            }
        }
        if let Some(end) = drop_idx {
            lines.drain(0..end);
        }
    }

    lines.join("\n")
}

/// Cleans PTY terminal output for IM reading: strips ANSI/control chars, drops TUI chrome
/// (box borders, spinners, shortcut footers, bare prompts), unwraps framed box content,
/// collapses repetitive lines, and trims excess blank lines.
pub fn clean_terminal_output(raw: &str) -> String {
    let sanitized = sanitize_terminal_text(raw);
    let mut kept: Vec<String> = Vec::new();
    for raw_line in sanitized.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            kept.push(String::new());
            continue;
        }
        if is_tui_box_or_rule(trimmed) {
            continue;
        }
        let unwrapped = unwrap_box_sides(raw_line);
        let line = strip_tui_block_art(unwrapped);
        let t = line.trim();
        if t.is_empty()
            || is_tui_box_or_rule(t)
            || is_spinner_or_transient_status(t)
            || is_tui_chrome_footer(t)
            || is_bare_prompt_line(t)
        {
            continue;
        }
        kept.push(line.trim_end().to_string());
    }

    // Collapse consecutive identical non-empty lines (when repeated >= 3 times) and extra blank lines.
    let mut collapsed: Vec<String> = Vec::new();
    let mut i = 0;
    while i < kept.len() {
        if kept[i].is_empty() {
            if !collapsed.is_empty() && !collapsed.last().is_some_and(String::is_empty) {
                collapsed.push(String::new());
            }
            i += 1;
            continue;
        }
        let mut run = 1usize;
        while i + run < kept.len() && kept[i + run] == kept[i] {
            run += 1;
        }
        if run >= 3 {
            collapsed.push(format!("{} [x{run}]", kept[i]));
        } else {
            for _ in 0..run {
                collapsed.push(kept[i].clone());
            }
        }
        i += run;
    }

    while collapsed.last().is_some_and(String::is_empty) {
        collapsed.pop();
    }
    while collapsed.first().is_some_and(String::is_empty) {
        collapsed.remove(0);
    }
    collapsed.join("\n")
}

/// Formats cleaned (or raw) PTY output into IM-friendly Markdown plus an optional `.log` attachment
/// when terminal log output is too long to read comfortably inline.
pub fn format_pty_for_im(
    text: &str,
    addr: &str,
    max_inline_chars: usize,
    raw_mode: bool,
    blocked_notice: Option<&str>,
) -> PtyFormattedOutput {
    let trimmed = text.trim();
    let prefix =
        blocked_notice.map(str::trim).filter(|s| !s.is_empty()).map(|s| format!("{s}\n\n")).unwrap_or_default();

    if trimmed.is_empty() {
        let body = if prefix.is_empty() {
            format!("✓ 已投递给 `{addr}`（暂无新增输出）。")
        } else {
            prefix.trim_end().to_string()
        };
        return PtyFormattedOutput { body, attachment_text: None };
    }

    if raw_mode {
        let sanitized = sanitize_terminal_text(trimmed);
        let tail: Vec<&str> =
            sanitized.trim_end().lines().rev().take(60).collect::<Vec<_>>().into_iter().rev().collect();
        let safe = escape_code_fence_lines(&tail.join("\n"));
        return PtyFormattedOutput {
            body: format!("{prefix}🖥️ **`{addr}` 终端原屏**\n```terminal\n{safe}\n```"),
            attachment_text: None,
        };
    }

    let is_diff = looks_like_unified_diff(trimmed);
    let is_prose = !is_diff && looks_like_markdown_or_prose(trimmed);

    if is_prose {
        // Natural language / Markdown response: render directly without wrapping in a code fence!
        let char_count = trimmed.chars().count();
        let attachment_text = (char_count > 12_000).then(|| trimmed.to_string());
        return PtyFormattedOutput { body: format!("{prefix}{trimmed}"), attachment_text };
    }

    // Terminal log or unified diff output.
    let lang = if is_diff { "diff" } else { "terminal" };
    let lines: Vec<&str> = trimmed.lines().collect();
    let inline_limit = max_inline_chars.clamp(600, 2400);
    let char_count = trimmed.chars().count();

    if lines.len() > 45 || char_count > inline_limit {
        let head_n = 10usize.min(lines.len());
        let tail_n = 25usize.min(lines.len().saturating_sub(head_n));
        let omitted = lines.len().saturating_sub(head_n + tail_n);
        let mut preview_lines: Vec<String> = lines[..head_n].iter().map(|s| (*s).to_string()).collect();
        if omitted > 0 {
            preview_lines.push(format!("…（已省略 {omitted} 行，完整日志见附件）…"));
        }
        preview_lines.extend(lines[lines.len().saturating_sub(tail_n)..].iter().map(|s| (*s).to_string()));
        let mut preview = preview_lines.join("\n");
        if preview.chars().count() > inline_limit {
            let take = inline_limit.saturating_sub(32);
            let tail_chars: String = preview.chars().rev().take(take).collect::<Vec<_>>().into_iter().rev().collect();
            preview = format!("…（前文已省略，完整日志见附件）…\n{tail_chars}");
        }
        let safe = escape_code_fence_lines(&preview);
        return PtyFormattedOutput {
            body: format!(
                "{prefix}🖥️ **`{addr}` 终端输出**（共 {} 行，完整内容已附文件）\n```{lang}\n{safe}\n```",
                lines.len()
            ),
            attachment_text: Some(trimmed.to_string()),
        };
    }

    let safe = escape_code_fence_lines(trimmed);
    let header =
        if is_diff { format!("📝 **`{addr}` Diff 输出**") } else { format!("🖥️ **`{addr}` 终端输出**") };
    PtyFormattedOutput { body: format!("{prefix}{header}\n```{lang}\n{safe}\n```"), attachment_text: None }
}

/// Converts Markdown into clean, readable plain text for IM platforms without native Markdown
/// rendering (e.g. WeChat iLink, or QQ accounts with `markdown_support = false`).
pub fn markdown_to_plain_text(md: &str) -> String {
    if md.is_empty() {
        return String::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut in_code = false;
    for raw_line in md.split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            if !in_code {
                in_code = true;
                let lang = trimmed.trim_start_matches('`').trim();
                if lang.is_empty() || lang == "text" || lang == "terminal" {
                    out.push("────────────".into());
                } else {
                    out.push(format!("── {lang} ──"));
                }
            } else {
                in_code = false;
                out.push("────────────".into());
            }
            continue;
        }
        if in_code {
            out.push(raw_line.to_string());
            continue;
        }

        // Horizontal rule
        if trimmed.len() >= 3
            && (trimmed.chars().all(|c| c == '-')
                || trimmed.chars().all(|c| c == '*')
                || trimmed.chars().all(|c| c == '_'))
        {
            out.push("───────────────".into());
            continue;
        }

        // Markdown table separator row `| :--- | :--- |` -> skip
        if trimmed.starts_with('|')
            && trimmed.ends_with('|')
            && trimmed.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
            && trimmed.contains("---")
        {
            continue;
        }

        // Markdown table data row -> clean `col1 | col2`
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            let cells: Vec<String> = trimmed.trim_matches('|').split('|').map(|c| strip_inline_md(c.trim())).collect();
            out.push(cells.join(" | "));
            continue;
        }

        // Headings
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let title = strip_inline_md(trimmed[hashes + 1..].trim());
            if hashes <= 2 {
                out.push(format!("【{title}】"));
            } else {
                out.push(format!("▸ {title}"));
            }
            continue;
        }

        // Blockquotes
        if let Some(q) = trimmed.strip_prefix("> ").or_else(|| trimmed.strip_prefix('>')) {
            out.push(format!("▎ {}", strip_inline_md(q.trim())));
            continue;
        }

        // Bullet lists
        let indent_len = raw_line.len() - raw_line.trim_start().len();
        let after_indent = &raw_line[indent_len..];
        if let Some(item) = after_indent.strip_prefix("- ").or_else(|| after_indent.strip_prefix("* ")) {
            out.push(format!("{}• {}", &raw_line[..indent_len], strip_inline_md(item)));
            continue;
        }

        out.push(strip_inline_md(raw_line));
    }
    out.join("\n")
}

fn strip_inline_md(line: &str) -> String {
    let mut s = strip_md_links(line);
    s = strip_paired_delim(&s, "**");
    s = strip_paired_delim(&s, "__");
    s = strip_paired_delim(&s, "~~");
    s = strip_paired_delim(&s, "`");
    s
}

fn strip_paired_delim(input: &str, delim: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(delim) {
        let after_start = &rest[start + delim.len()..];
        if let Some(end) = after_start.find(delim) {
            let inner = &after_start[..end];
            if !inner.is_empty() {
                out.push_str(&rest[..start]);
                out.push_str(inner);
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

fn strip_md_links(input: &str) -> String {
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
                    if label.is_empty() || label == url {
                        out.push_str(url);
                    } else {
                        out.push_str(&format!("{label} ({url})"));
                    }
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

fn escape_code_fence_lines(text: &str) -> String {
    text.lines()
        .map(|l| if l.trim_start().starts_with("```") { l.replacen("```", "``\u{200b}`", 1) } else { l.to_string() })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_tui_box_or_rule(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    t.chars().all(|c| {
        matches!(
            c,
            '\u{2500}'..='\u{257F}'
                | '\u{2580}'..='\u{259F}'
                | '■'
                | '▪'
                | '◼'
                | '◾'
                | '⬛'
                | '-'
                | '='
                | '_'
                | '~'
                | '+'
                | ' '
                | '\t'
        )
    })
}

fn strip_tui_block_art(line: &str) -> String {
    if !line.chars().any(|c| matches!(c, '\u{2580}'..='\u{259F}' | '\u{FFFD}' | '\u{E000}'..='\u{F8FF}')) {
        return line.to_string();
    }
    let cleaned: String = line
        .chars()
        .filter(|&c| !matches!(c, '\u{2580}'..='\u{259F}' | '\u{FFFD}' | '\u{E000}'..='\u{F8FF}'))
        .collect();
    cleaned.trim().to_string()
}

fn unwrap_box_sides(line: &str) -> &str {
    let trimmed = line.trim();
    for ch in ['│', '┃', '║'] {
        if let Some(rest) = trimmed.strip_prefix(ch)
            && let Some(inner) = rest.strip_suffix(ch)
        {
            return inner.trim();
        }
    }
    line
}

fn is_spinner_glyph(c: char) -> bool {
    matches!(
        c,
        '⠋' | '⠙'
            | '⠹'
            | '⠸'
            | '⠼'
            | '⠴'
            | '⠦'
            | '⠧'
            | '⠇'
            | '⠏'
            | '⣾'
            | '⣽'
            | '⣻'
            | '⢿'
            | '⡿'
            | '⣟'
            | '⣯'
            | '⣷'
            | '◐'
            | '◓'
            | '◑'
            | '◒'
            | '⠁'
            | '⠂'
            | '⠄'
            | '⡀'
            | '⢀'
            | '⠠'
            | '⠐'
            | '⠈'
            | '✳'
            | '✶'
            | '✻'
            | '✽'
            | '✢'
            | '·'
    )
}

fn is_spinner_or_transient_status(trimmed: &str) -> bool {
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    if !is_spinner_glyph(first) {
        return false;
    }
    let rest = trimmed[first.len_utf8()..].trim();
    if rest.is_empty() {
        return true;
    }
    let lower = rest.to_ascii_lowercase();
    lower.contains("esc to interrupt")
        || lower.contains("esc to cancel")
        || lower.starts_with("thinking")
        || lower.starts_with("working")
        || lower.starts_with("loading")
        || lower.starts_with("running")
        || lower.starts_with("reading")
        || lower.starts_with("searching")
        || lower.starts_with("editing")
        || lower.starts_with("writing")
        || lower.starts_with("exploring")
        || lower.starts_with("generating")
        || lower.starts_with("pondering")
        || lower.starts_with("boondoggling")
        || lower.starts_with("churning")
        || lower.starts_with("思考中")
        || lower.starts_with("处理中")
        || rest.ends_with("...")
        || rest.ends_with('…')
        || rest.chars().all(|c| c.is_ascii_digit() || matches!(c, 's' | 'm' | '.' | ' ' | '…' | '(' | ')'))
}

fn is_tui_chrome_footer(trimmed: &str) -> bool {
    let normalized_ws;
    let s = if trimmed.contains('\u{00a0}') {
        normalized_ws = trimmed.replace('\u{00a0}', " ");
        normalized_ws.trim()
    } else {
        trimmed
    };
    if s.chars().count() > 160 {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    if (lower.starts_with("model: ") && lower.contains(" | "))
        || (lower.starts_with("context: ") && (lower.contains(" | cwd:") || lower.contains("%)")))
        || (s.starts_with('⎇') && s.contains('|'))
        || ((s.contains("Agent: idle") || s.contains("Agent: working") || s.contains("Agent: blocked"))
            && s.contains(" | "))
        || (lower.contains("% rem |") && lower.contains("rem"))
        || (lower.contains("k/1.0m (")
            || lower.contains("k/200k (")
            || (s.contains('↑') && s.contains('↓') && s.contains(" | ")))
        || s.starts_with("▸ Thought for ")
        || s.starts_with("○ Thought for ")
        || lower == "conversation compacted"
    {
        return true;
    }
    let patterns = [
        "? for shortcuts",
        "for shortcuts",
        "esc to interrupt",
        "esc to cancel",
        "shift+tab to cycle",
        "ctrl+c to exit",
        "ctrl+d to exit",
        "ctrl+o to expand",
        "ctrl+r to expand",
        "ctrl+t to hide",
        "bypass permissions on",
        "accept edits on",
        "auto-accept edits",
        "plan mode on",
        "press enter to continue",
        "press enter to submit",
        "type a message",
        "send a message",
        "ask anything",
    ];
    patterns.iter().any(|p| lower.contains(p))
}

fn is_bare_prompt_line(trimmed: &str) -> bool {
    let t = trimmed.trim();
    if matches!(t, ">" | "❯" | "›" | "»" | "$" | "%" | "#" | ">>>" | "...") {
        return true;
    }
    // Typical shell prompt with no command: `user@host:~/dir$` or `~/proj %`
    if t.chars().count() <= 80
        && (t.ends_with("$") || t.ends_with("%") || t.ends_with("#"))
        && (t.contains('@') || t.contains("~/") || t.contains(":/"))
        && !t.contains(' ')
    {
        return true;
    }
    false
}

fn strip_leading_prompt_marker(s: &str) -> &str {
    let mut cur = s.trim_start();
    for marker in ["❯", "›", "»", ">>>", ">", "$", "%", "#"] {
        if let Some(rest) = cur.strip_prefix(marker) {
            cur = rest.trim_start();
            break;
        }
    }
    cur
}

fn looks_like_unified_diff(text: &str) -> bool {
    let has_git_diff = text.lines().any(|l| l.starts_with("diff --git "));
    let has_hunk = text.lines().any(|l| l.starts_with("@@ -") && l.contains(" @@"));
    let has_headers = text.lines().any(|l| l.starts_with("--- a/")) && text.lines().any(|l| l.starts_with("+++ b/"));
    has_git_diff || (has_hunk && has_headers)
}

fn looks_like_markdown_or_prose(text: &str) -> bool {
    // Never wrap text that already contains fenced code blocks inside another code fence.
    if text.lines().any(|l| l.trim_start().starts_with("```")) {
        return true;
    }
    let non_empty: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if non_empty.is_empty() {
        return false;
    }

    let md_signals = non_empty
        .iter()
        .filter(|l| {
            l.starts_with("# ")
                || l.starts_with("## ")
                || l.starts_with("### ")
                || l.contains("**")
                || l.starts_with("> ")
                || (l.starts_with("- ") && l.chars().count() > 8)
                || (l.starts_with("1. ") && l.chars().count() > 8)
        })
        .count();
    if md_signals >= 2 {
        return true;
    }

    let log_signals = non_empty
        .iter()
        .filter(|l| {
            let u = l.to_ascii_uppercase();
            u.contains(" INFO ")
                || u.contains(" WARN ")
                || u.contains(" ERROR ")
                || u.contains(" DEBUG ")
                || u.contains(" TRACE ")
                || l.starts_with("[") && l.contains("] ")
                || l.starts_with("at ")
                || l.starts_with("Traceback")
                || l.starts_with("error[E")
                || l.starts_with("warning:")
                || l.starts_with("Compiling ")
                || l.starts_with("Finished ")
                || l.starts_with("test ") && (l.ends_with("... ok") || l.ends_with("... FAILED"))
        })
        .count();
    if log_signals * 3 >= non_empty.len() {
        return false;
    }

    let prose_lines = non_empty
        .iter()
        .filter(|l| {
            let has_cjk = l.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));
            let words = l.split_whitespace().count();

            (has_cjk && l.chars().count() >= 6)
                || (words >= 5 && !l.contains("::") && !l.starts_with('/') && !l.starts_with("./"))
        })
        .count();
    prose_lines * 2 >= non_empty.len()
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
    let svg_data_url =
        format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg_xml.as_bytes()));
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
        assert!(
            html.contains("<pre><code class=\"language-rust\">fn main() { println!(\"&lt;hi&gt;\"); }</code></pre>")
        );
        assert!(html.contains("<blockquote>quote</blockquote>"));
    }

    #[test]
    fn extract_send_file_works() {
        let (clean, files) =
            extract_send_file_directives("Done!\n[SEND_FILE: ./out/report.pdf]\n[SEND_FILE: `/tmp/a.png`]");
        assert_eq!(clean, "Done!");
        assert_eq!(files, vec!["./out/report.pdf", "/tmp/a.png"]);
    }

    #[test]
    fn qr_payload_generates_svg_and_terminal() {
        let (svg_url, term) = render_qr_payload("https://herdr2.work").unwrap();
        assert!(svg_url.starts_with("data:image/svg+xml;base64,"));
        assert!(!term.is_empty());
    }

    #[test]
    fn sanitize_terminal_strips_ansi_and_applies_carriage_returns() {
        let raw = "\x1b[32mDownloading 10%\rDownloading 60%\r\x1b[1mDone!\x1b[0m\n\x1b]0;window title\x07ab\x08c";
        let clean = sanitize_terminal_text(raw);
        assert_eq!(clean, "Done!oading 60%\nac");
    }

    #[test]
    fn extract_pty_delta_strips_history_and_prompt_echo() {
        let before = "Welcome to CLI\nPrevious answer line 1\nPrevious answer line 2\n❯ ";
        let after = "Welcome to CLI\nPrevious answer line 1\nPrevious answer line 2\n❯ explain main.rs\n\n## Summary\nThe entry point initializes the daemon.\n❯ ";
        let delta = extract_pty_delta(before, after, Some("explain main.rs"));
        assert!(!delta.contains("Previous answer"));
        assert!(!delta.contains("explain main.rs"));
        assert!(delta.contains("## Summary"));
        assert!(delta.contains("The entry point initializes the daemon."));
    }

    #[test]
    fn clean_terminal_output_filters_tui_chrome_and_spinners() {
        let raw = "\
╭────────────────────────────────────╮
│ ⠋ Thinking... (esc to interrupt)   │
│ 已完成代码检查，共发现 2 处问题：     │
│ - 缺少错误处理                       │
│ - 未释放锁                           │
╰────────────────────────────────────╯
? for shortcuts · shift+tab to cycle
❯ ";
        let cleaned = clean_terminal_output(raw);
        assert!(cleaned.contains("已完成代码检查，共发现 2 处问题："));
        assert!(cleaned.contains("- 缺少错误处理"));
        assert!(!cleaned.contains("Thinking"));
        assert!(!cleaned.contains("for shortcuts"));
        assert!(!cleaned.contains("╭"));
        assert!(!cleaned.contains("❯"));
    }

    #[test]
    fn format_pty_for_im_renders_prose_directly_and_attaches_long_logs() {
        let prose = "## 分析结论\n- **原因**：连接超时\n- **建议**：增加重试间隔";
        let out_prose = format_pty_for_im(prose, "t1", 2000, false, None);
        assert!(!out_prose.body.contains("```terminal"));
        assert!(out_prose.body.contains("## 分析结论"));
        assert!(out_prose.attachment_text.is_none());

        let diff =
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n-old\n+new";
        let out_diff = format_pty_for_im(diff, "t1", 2000, false, None);
        assert!(out_diff.body.contains("```diff\n"));
        assert!(out_diff.attachment_text.is_none());

        let long_log = (0..80).map(|i| format!("[INFO] step {i}: compiling crate_{i}")).collect::<Vec<_>>().join("\n");
        let out_long = format_pty_for_im(&long_log, "t1", 2000, false, None);
        assert!(out_long.body.contains("```terminal\n"));
        assert!(out_long.body.contains("已省略"));
        assert_eq!(out_long.attachment_text.as_deref(), Some(long_log.as_str()));
    }

    #[test]
    fn telegram_html_uses_expandable_blockquote_for_long_terminal_blocks() {
        let lines = (0..18).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let md = format!("🖥️ **`t1` 终端输出**\n```terminal\n{lines}\n```");
        let html = format_telegram_html(&md);
        assert!(html.contains("<blockquote expandable><pre><code>"));
        assert!(html.contains("</code></pre></blockquote>"));
    }

    #[test]
    fn markdown_to_plain_text_strips_syntax_cleanly() {
        let md =
            "## 标题\n- **粗体** 和 `code` 以及 [官网](https://herdr2.work)\n> 提示信息\n```rust\nlet x = **1**;\n```";
        let plain = markdown_to_plain_text(md);
        assert!(plain.contains("【标题】"));
        assert!(plain.contains("• 粗体 和 code 以及 官网 (https://herdr2.work)"));
        assert!(plain.contains("▎ 提示信息"));
        assert!(plain.contains("── rust ──"));
        // Inside code blocks, symbols are preserved verbatim
        assert!(plain.contains("let x = **1**;"));
        assert!(!plain.contains("```"));
    }
}
