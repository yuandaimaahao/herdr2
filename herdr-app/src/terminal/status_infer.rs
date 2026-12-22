//! Heuristic status inference and quiet-screen confirmation classification for
//! interactive PTY CLI agents (Cursor Agent, Grok Build, Claude Code, Codex, ZCode, etc.).

use std::borrow::Cow;

/// A title as it's shown: an agent's spinner in front of it (`\u{2733} Fix the
/// tests`, braille dots) is no part of it, nor braille dots after a short
/// prefix (`\u{03c0} \u{2839} task`). Herdr draws its own, and a title that
/// spins would redraw every mod that shows titles, 10 times a second.
pub(crate) fn shown_title(title: &str) -> Cow<'_, str> {
    // Frames agents spin, not status icons (\u{2713} build stays): braille dots,
    // Claude Code's stars and its half circles.
    let spinner = |c: char| {
        matches!(c, '\u{2800}'..='\u{28ff}' | '\u{00b7}' | '\u{2722}' | '\u{2733}' | '\u{2736}' | '\u{273b}' | '\u{273d}' | '\u{25d0}'..='\u{25d3}')
    };
    let rest = title.trim_start_matches(|c: char| spinner(c) || c.is_whitespace());
    let led = title.len() - rest.len();
    if !rest.is_empty() && title[..led].chars().any(spinner) && title[..led].ends_with(char::is_whitespace) {
        return Cow::Borrowed(rest);
    }
    let braille = |w: &str| !w.is_empty() && w.chars().all(|c| matches!(c, '\u{2800}'..='\u{28ff}'));
    let mut words = title.splitn(3, ' ');
    match (words.next(), words.next()) {
        (Some(prefix), Some(frame)) if !prefix.is_empty() && prefix.chars().count() <= 3 && !braille(prefix) && braille(frame) => {
            match words.next().map(str::trim_start).filter(|r| !r.is_empty()) {
                Some(rest) => Cow::Owned(format!("{prefix} {rest}")),
                None => Cow::Borrowed(prefix),
            }
        }
        _ => Cow::Borrowed(title),
    }
}

/// Claude Code parks its idle OSC title at `\u{2733} <Session Name>`; the leading
/// star is a static status icon there, not a spinner frame. [`shown_title`] strips
/// it, so treating the raw title as "shown != raw" (a spinner cue) would report a
/// quiet, idle session as `working`. Strip the prefix through [`shown_title`] so
/// quiet title inference sees the plain session name; titles without the leading
/// star (other agents, active `⠋` spinners, `[ ! ]` prompts) pass through unchanged.
pub(crate) fn strip_claude_idle_title_prefix(raw_title: &str) -> Cow<'_, str> {
    if raw_title.trim_start().starts_with('\u{2733}') { shown_title(raw_title) } else { Cow::Borrowed(raw_title) }
}

/// True when `line` contains an isolated braille spinner glyph (e.g. `⠋ Generating...`,
/// `⠦ esc to interrupt`), while ignoring multi-character braille ASCII art logos
/// (such as Grok Build's welcome/sign-in emblem `⠀⠀⠀⠀⢀⣠⣴⣦⣄⡀⠀⠀⠀⠀`).
pub(crate) fn has_isolated_braille_spinner(line: &str) -> bool {
    let chars: Vec<char> = line.trim().chars().collect();
    if chars.is_empty() {
        return false;
    }
    let is_braille = |c: char| matches!(c, '\u{2800}'..='\u{28ff}');
    let braille_count = chars.iter().filter(|&&c| is_braille(c)).count();
    if braille_count == 0 || braille_count > 2 {
        return false;
    }
    for (idx, &ch) in chars.iter().enumerate() {
        if !is_braille(ch) || ch == '\u{2800}' {
            continue;
        }
        let prev_ok = idx == 0 || chars[idx - 1].is_whitespace() || matches!(chars[idx - 1], '│' | '┃' | '║');
        let next_ok = idx + 1 == chars.len() || chars[idx + 1].is_whitespace();
        if prev_ok && next_ok {
            return true;
        }
    }
    false
}

fn is_dialog_hint_line(lower: &str) -> bool {
    lower.contains("enter to confirm")
        || lower.contains("enter to select")
        || lower.contains("enter to continue")
        || lower.contains("enter to create")
        || lower.contains("select ↑/↓")
        || lower.contains("↑/↓ to navigate")
        || lower.contains("↑↓ to select")
}

/// True when `line` shows an active CLI working/streaming/cancellable-turn indicator.
pub(crate) fn line_has_working_cue(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let l = trimmed.to_ascii_lowercase();
    if is_dialog_hint_line(&l) {
        return false;
    }
    if has_isolated_braille_spinner(trimmed) {
        return true;
    }
    l.contains("ctrl+c to stop")
        || l.contains("esc to interrupt")
        || l.contains("esc to cancel")
        || l.contains("ctrl+c to interrupt")
        || l.contains("ctrl+c to cancel")
        || l.contains("type to queue")
        || l.contains("thinking...")
        || l.contains("calling model")
        || l.contains("generating  —")
        || l.contains("generating —")
}

/// True when the bottom active region of a quiet PTY screen still shows an explicit
/// in-progress turn indicator (e.g. Cursor's `ctrl+c to stop`, `esc to interrupt`, or
/// a live spinner) and is NOT waiting on an interactive permission/confirmation dialog.
pub(crate) fn tail_has_active_working_cue(tail_lines: &[String]) -> bool {
    let non_empty: Vec<&str> = tail_lines.iter().map(String::as_str).filter(|l| !l.trim().is_empty()).collect();
    if non_empty.is_empty() {
        return false;
    }
    let bottom6 = &non_empty[non_empty.len().saturating_sub(6)..];
    if bottom6.iter().any(|l| pty_line_has_direct_ui_prompt(l)) {
        return false;
    }
    let bottom8 = &non_empty[non_empty.len().saturating_sub(8)..];
    bottom8.iter().any(|l| line_has_working_cue(l))
}

/// True when the bottom screen rows clearly depict a CLI launch splash or an idle
/// input prompt (ZCode, Cursor Agent, Grok Build, etc.) with no active turn/spinner cues.
fn is_startup_or_idle_prompt_tail(tail_lines: &[String]) -> bool {
    if tail_lines.is_empty() {
        return false;
    }
    if tail_lines.iter().any(|line| line_has_working_cue(line)) {
        return false;
    }
    let is_zcode_splash = tail_lines.iter().any(|line| line.to_ascii_lowercase().contains("starting zcode"));
    if is_zcode_splash {
        return true;
    }
    let has_box_border = tail_lines.iter().any(|line| {
        let t = line.trim_start();
        t.starts_with("╭─") || t.starts_with("╰─")
    });
    let has_zcode_idle_prompt = tail_lines.iter().any(|line| {
        let t = line.trim();
        t.starts_with('│') && t.to_ascii_lowercase().contains("type a prompt")
    });
    if has_box_border && has_zcode_idle_prompt {
        return true;
    }
    // Cursor Agent welcome / idle prompt box (`▄▄▄` / `→ Plan, search, build anything` / `▀▀▀`).
    let has_cursor_block_border = tail_lines.iter().any(|line| {
        let t = line.trim();
        t.len() >= 18 && t.chars().all(|c| matches!(c, '▄' | '▀' | ' '))
    });
    let has_cursor_idle_prompt = tail_lines.iter().any(|line| {
        let t = line.trim();
        let Some(rest) = t.strip_prefix('→').map(str::trim) else {
            return false;
        };
        let low = rest.to_ascii_lowercase();
        rest.is_empty() || low.starts_with("plan, search, build") || low.starts_with("add a follow-up")
    });
    if has_cursor_idle_prompt && (has_cursor_block_border || tail_lines.iter().any(|l| l.contains("Cursor Agent"))) {
        return true;
    }
    // Grok Build idle prompt box (`╭─...─╮` / `│ ❯ │` / `╰─...─╯` + `Shift+Tab:mode` / `Ctrl+x:shortcuts`)
    // or initial sign-in screen (handled as `blocked` once quiet, never `"working"` while painting).
    let has_grok_idle_prompt = tail_lines.iter().any(|line| {
        let t = line.trim();
        if !(t.starts_with('│') && t.ends_with('│')) {
            return false;
        }
        let inner = t.trim_matches('│').trim();
        inner.is_empty() || inner == "❯" || inner == ">"
    });
    let has_grok_footer = tail_lines.iter().any(|line| {
        let low = line.to_ascii_lowercase();
        low.contains("shift+tab:mode") || low.contains("ctrl+x:shortcuts")
    });
    if has_box_border && has_grok_idle_prompt && has_grok_footer {
        return true;
    }
    let is_grok_signin = tail_lines.iter().any(|l| l.contains("Grok Build"))
        && tail_lines.iter().any(|l| l.to_ascii_lowercase().contains("choose a sign-in method"));
    if is_grok_signin {
        return true;
    }
    false
}

/// Infer an interactive CLI agent's execution state when it does not emit OSC 7501:
/// 1) title cues (`[ ! ]` / `Action Required` / `[ . ]` / spinners / `✦`)
/// 2) active PTY text output (excluding explicit startup splash / idle prompt boxes)
/// 3) quiet screen active working cues (e.g. `ctrl+c to stop`, `esc to interrupt`)
/// 4) quiet screen confirmation prompts on the bottom rows
/// 5) otherwise `"idle"`.
pub(crate) fn infer_pty_agent_state(raw_title: &str, active_output: bool, quiet_ready: bool, tail_lines: &[String]) -> &'static str {
    let lower_title = raw_title.to_ascii_lowercase();
    if raw_title.contains("[ ! ]")
        || lower_title.contains("action required")
        || lower_title.contains("permission required")
        || lower_title.contains("approval required")
    {
        return "blocked";
    }
    if raw_title.contains("[ . ]") || raw_title.trim_start().starts_with(['✦', '❖']) || shown_title(raw_title) != raw_title {
        return "working";
    }
    if active_output {
        if is_startup_or_idle_prompt_tail(tail_lines) {
            return "idle";
        }
        return "working";
    }
    if tail_has_active_working_cue(tail_lines) {
        return "working";
    }
    if quiet_ready && tail_needs_user_confirmation(tail_lines) {
        return "blocked";
    }
    "idle"
}

fn is_tui_chrome_or_footer_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    let low = t.to_ascii_lowercase();
    // Pure box-drawing borders / separators / Cursor Agent block borders / empty prompt boxes.
    if t.chars().all(|c| {
        matches!(
            c,
            '─' | '━' | '═' | '╭' | '╮' | '╰' | '╯' | '│' | '┃' | '┌' | '┐' | '└' | '┘' | '▄' | '▀' | '-' | '=' | '*' | '_' | ' '
        )
    }) {
        return true;
    }
    // Boxed prompt input lines (e.g. ZCode / Claude Code / Grok Build input box).
    if t.starts_with("╭─") || t.starts_with("╰─") || (t.starts_with('│') && t.ends_with('│')) {
        return true;
    }
    // Bare or placeholder CLI input prompts.
    let prompt_rest = t
        .strip_prefix('❯')
        .or_else(|| t.strip_prefix('›'))
        .or_else(|| t.strip_prefix('>'))
        .or_else(|| t.strip_prefix('→'))
        .map(str::trim);
    if let Some(rest) = prompt_rest {
        let rlow = rest.to_ascii_lowercase();
        if rest.is_empty()
            || rlow.starts_with("try \"")
            || rlow.starts_with("type a prompt")
            || rlow.starts_with("ready for your next prompt")
            || rlow.starts_with("ask anything")
            || rlow.starts_with("plan, search, build")
            || rlow.starts_with("add a follow-up")
            || rest.starts_with("输入")
        {
            return true;
        }
    }
    // Common CLI footer / shortcut hints (Claude Code, Cursor Agent, Grok Build, Codex).
    if low.contains("? for shortcuts")
        || low.contains("for shortcuts")
        || low.contains("ctrl+x:shortcuts")
        || low.contains("shift+tab")
        || low.contains("ctrl+c to exit")
        || low.contains("ctrl+d to exit")
        || low.contains("type a prompt")
        || low.contains("bypass permissions")
        || low.contains("auto-accept")
        || low.contains("context left")
        || low.contains("tokens left")
        || low.contains("run everything")
        || (low.contains("account:") && low.contains('|'))
    {
        return true;
    }
    false
}

fn is_polite_pty_signoff(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    const ZH_SIGNOFFS: &[&str] = &[
        "还有什么需要",
        "还有其他需要",
        "还需要我做什么",
        "还有什么可以帮",
        "还有其他问题吗",
        "还有什么问题吗",
        "有其他问题吗",
        "有其他需要吗",
        "有什么其他需要",
        "随时告诉我",
        "随时联系我",
        "欢迎随时",
        "如有问题",
        "如果有问题",
        "如有任何问题",
        "有问题请",
        "如有需要",
        "如果有需要",
        "如有其他",
        "需要调整请",
        "请随时",
        "请查看",
        "请查收",
        "请查阅",
        "请确认效果",
        "请确认是否正常",
        "你可以运行",
        "您可以运行",
        "可以直接运行",
    ];
    if ZH_SIGNOFFS.iter().any(|p| line.contains(p)) {
        return true;
    }
    const EN_SIGNOFFS: &[&str] = &[
        "anything else",
        "any other questions",
        "how else can i help",
        "can i help you with anything",
        "let me know if you need anything",
        "let me know if you'd like anything",
        "let me know if you want any",
        "let me know if you'd like any",
        "let me know if there",
        "please let me know if",
        "if you have any questions",
        "if you need any adjustments",
        "if you'd like any adjustments",
        "feel free to ask",
        "feel free to let me know",
        "happy to help",
    ];
    EN_SIGNOFFS.iter().any(|p| low.contains(p))
}

fn pty_tail_announces_completion(content: &[&str]) -> bool {
    const ZH_DONE: &[&str] = &[
        "已完成",
        "已经完成",
        "改完了",
        "修改完毕",
        "修复完成",
        "已修复",
        "已实现",
        "已更新",
        "全部通过",
        "验证通过",
        "测试通过",
    ];
    const EN_DONE: &[&str] = &[
        "all tests pass",
        "tests pass",
        "changes are complete",
        "implementation is complete",
        "implemented and verified",
        "successfully updated",
        "successfully fixed",
        "i've completed",
        "i have completed",
    ];
    content.iter().any(|line| {
        let low = line.to_ascii_lowercase();
        ZH_DONE.iter().any(|p| line.contains(p)) || EN_DONE.iter().any(|p| low.contains(p))
    })
}

fn pty_is_optional_followup_offer(content: &[&str], line: &str) -> bool {
    if !pty_tail_announces_completion(content) {
        return false;
    }
    let low = line.to_ascii_lowercase();
    const ZH_OFFERS: &[&str] = &[
        "需要我顺便",
        "要不要顺便",
        "需要顺便",
        "是否需要顺便",
        "需要帮你提交",
        "需要我提交",
        "要不要帮你提交",
        "需要我帮你跑",
        "要不要跑一下",
    ];
    if ZH_OFFERS.iter().any(|p| line.contains(p)) {
        return true;
    }
    const EN_OFFERS: &[&str] = &[
        "would you like me to commit",
        "would you like me to push",
        "would you like me to also",
        "want me to commit",
        "want me to push",
        "want me to also",
        "shall i commit",
        "should i also commit",
    ];
    EN_OFFERS.iter().any(|p| low.contains(p))
}

fn pty_line_ends_with_question(line: &str) -> bool {
    let trimmed = line
        .trim()
        .trim_end_matches(|c: char| matches!(c, '*' | '_' | '`' | '"' | '\'' | '”' | '’' | ')' | '）' | ']' | '】' | '>'))
        .trim();
    if !(trimmed.ends_with('?') || trimmed.ends_with('？')) {
        return false;
    }
    let last_token = trimmed.split_whitespace().last().unwrap_or("");
    if last_token.contains("://") {
        return false;
    }
    trimmed.chars().filter(|c| !c.is_whitespace() && !matches!(c, '?' | '？' | '-' | '*' | '#')).count() >= 2
}

fn pty_has_decision_request(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    const ZH_CUES: &[&str] = &[
        "请选择",
        "请先确认",
        "请先选择",
        "请你选择",
        "请你确认",
        "请确认是否",
        "请确认要",
        "请确认哪",
        "请确认目",
        "请决定",
        "请指定",
        "请提供",
        "请补充",
        "等你确认",
        "等你决定",
        "等你回复",
        "等你选择",
        "等待你确认",
        "等待你的确认",
        "等待你选择",
        "等待你的选择",
        "告诉我你的选择",
        "你更倾向",
        "您更倾向",
        "回复数字",
        "回复编号",
        "输入编号",
    ];
    if ZH_CUES.iter().any(|p| line.contains(p)) {
        return true;
    }
    const EN_CUES: &[&str] = &[
        "please choose",
        "please select",
        "please confirm",
        "please specify",
        "please clarify",
        "please provide",
        "please decide",
        "choose an option",
        "select an option",
        "pick an option",
        "pick one",
        "let me know which",
        "tell me which",
        "waiting for your confirmation",
        "waiting for your input",
        "waiting for your decision",
        "before i proceed",
        "before proceeding",
    ];
    EN_CUES.iter().any(|p| low.contains(p))
}

fn pty_is_explicit_choice_header(line: &str) -> bool {
    let t = line.trim();
    if !(t.ends_with(':') || t.ends_with('：')) {
        return false;
    }
    let low = t.to_ascii_lowercase();
    const ZH_HEADERS: &[&str] = &[
        "可选方案",
        "候选方案",
        "以下方案",
        "两种方案",
        "三种方案",
        "几种方案",
        "可选项",
        "以下选项",
    ];
    if ZH_HEADERS.iter().any(|p| t.contains(p))
        && !t.contains("已完成")
        && !t.contains("已实现")
        && !t.contains("已修改")
        && !t.contains("已修复")
    {
        return true;
    }
    const EN_HEADERS: &[&str] = &[
        "options:",
        "available options:",
        "possible approaches:",
        "two options:",
        "three options:",
    ];
    EN_HEADERS.iter().any(|p| low.ends_with(p))
}

fn pty_is_short_choice_hint(line: &str) -> bool {
    let t = line.trim();
    let low = t.to_ascii_lowercase();
    t.chars().count() <= 48
        && ((t.starts_with('(') && t.ends_with(')'))
            || (t.starts_with('（') && t.ends_with('）'))
            || t.contains("推荐")
            || t.contains("默认")
            || t.contains("回复")
            || low.contains("recommended")
            || low.contains("default")
            || low.contains("reply"))
}

/// Returns true when `bytes` represents a Ctrl+C interrupt (raw `0x03`, CSI-u, modifyOtherKeys, or Win32).
pub(crate) fn is_ctrl_c_interrupt_bytes(bytes: &[u8]) -> bool {
    if bytes.contains(&0x03) || bytes == b"\x1b[99;5u" || bytes == b"\x1b[27;5;99~" {
        return true;
    }
    if bytes.starts_with(b"\x1b[") && bytes.ends_with(b"_")
        && let Ok(body) = std::str::from_utf8(&bytes[2..bytes.len() - 1])
    {
        let parts: Vec<u32> = body.split(';').filter_map(|p| p.parse::<u32>().ok()).collect();
        if parts.len() >= 5 && parts[3] == 1 && parts[0] == 67 && (parts[4] & 0x0c) != 0 {
            return true;
        }
    }
    false
}

/// Classifies a single keystroke sent while an interactive TUI confirmation/picker widget is on screen.
/// Returns `Some(true)` for affirmative/selection choices (`Enter`, `Space`, `y`/`Y`, `1`..=`9`),
/// `Some(false)` for explicit rejection/cancel choices (`n`/`N`, `Esc`), and `None` for navigation
/// (`Up`/`Down`/`Tab`), modifiers (`Shift+Enter`), focus/mouse events, or ordinary multi-char typing.
pub(crate) fn classify_interactive_prompt_decision_key(bytes: &[u8]) -> Option<bool> {
    match bytes {
        b"\r" | b"\n" | b"\r\n" | b" " | b"y" | b"Y" | b"1" | b"2" | b"3" | b"4" | b"5" | b"6" | b"7" | b"8"
        | b"9" => return Some(true),
        b"n" | b"N" | b"\x1b" => return Some(false),
        _ => {}
    }
    // Kitty CSI-u: CSI code [; modifiers] u
    if bytes.starts_with(b"\x1b[") && bytes.ends_with(b"u")
        && let Ok(body) = std::str::from_utf8(&bytes[2..bytes.len() - 1])
    {
        let mut parts = body.split(';');
        let code = parts.next().and_then(|p| p.parse::<u32>().ok())?;
        let mods = parts.next().and_then(|p| p.split(':').next()?.parse::<u32>().ok()).unwrap_or(1);
        if mods <= 2 {
            return match code {
                13 if mods == 1 => Some(true),
                32 | 121 | 89 | 49..=57 => Some(true),
                110 | 78 | 27 => Some(false),
                _ => None,
            };
        }
        return None;
    }
    // modifyOtherKeys: CSI 27;mod;code~
    if bytes.starts_with(b"\x1b[27;") && bytes.ends_with(b"~")
        && let Ok(body) = std::str::from_utf8(&bytes[5..bytes.len() - 1])
    {
        let mut parts = body.split(';');
        let mods = parts.next().and_then(|p| p.parse::<u32>().ok())?;
        let code = parts.next().and_then(|p| p.parse::<u32>().ok())?;
        if mods == 1 {
            return match code {
                13 | 32 | 121 | 89 | 49..=57 => Some(true),
                110 | 78 | 27 => Some(false),
                _ => None,
            };
        }
        return None;
    }
    // Win32 input mode: CSI Vk;Sc;Uc;Kd;Cs;Rc _
    if bytes.starts_with(b"\x1b[") && bytes.ends_with(b"_")
        && let Ok(body) = std::str::from_utf8(&bytes[2..bytes.len() - 1])
    {
        let parts: Vec<u32> = body.split(';').filter_map(|p| p.parse::<u32>().ok()).collect();
        if parts.len() >= 5 && parts[3] == 1 {
            let (vk, uc, cs) = (parts[0], parts[2], parts[4]);
            let ctrl_or_alt = (cs & (0x01 | 0x02 | 0x04 | 0x08)) != 0;
            if !ctrl_or_alt {
                if vk == 13 && (cs & 0x10) == 0 {
                    return Some(true);
                }
                if vk == 27 {
                    return Some(false);
                }
                return match uc {
                    32 | 121 | 89 | 49..=57 => Some(true),
                    110 | 78 => Some(false),
                    _ => None,
                };
            }
        }
    }
    None
}

fn pty_line_has_direct_ui_prompt(line: &str) -> bool {
    let t = line.trim();
    // Ignore diff / markdown quote / code-fence lines so code snippets mentioning `(y/n)` do not trigger.
    if t.starts_with("```")
        || t.starts_with("~~~")
        || t.starts_with("+ ")
        || t.starts_with("- ")
        || t.starts_with("@@ ")
    {
        return false;
    }
    let l = t.to_ascii_lowercase();
    l.contains("(y/n)")
        || l.contains("[y/n]")
        || l.contains("(yes/no)")
        || l.contains("do you want to proceed")
        || l.contains("do you want to allow")
        || l.contains("allow once")
        || l.contains("allow always")
        || l.contains("yes, allow")
        || l.contains("yes, i trust this folder")
        || l.contains("do you trust the files in this folder")
        || l.contains("do you trust the contents of this directory")
        || l.contains("workspace trust required")
        || l.contains("choose a sign-in method")
        || l.contains("yes, i accept")
        || l.contains("needs your approval")
        || l.contains("waiting for approval")
        || l.contains("approve this")
        || l.contains("enter to select")
        || l.contains("enter to confirm")
        || l.contains("enter to continue")
        || l.contains("continue enter")
        || l.contains("↑/↓ to navigate")
        || l.contains("select ↑/↓")
        || l.contains("↑↓ to select")
        || l.contains("use arrow keys")
        || l.contains("space to select")
        || l.contains("select an option")
        || t.contains("是否允许")
        || t.contains("允许本次")
        || t.contains("总是允许")
        || t.contains("等待批准")
        || t.contains("需要你的批准")
        || t.contains("按回车确认")
        || t.contains("按回车选择")
        || t.contains("上下键选择")
        || t.contains("方向键选择")
}

/// Returns true when the bottom of `tail_lines` shows an idle CLI input prompt/footer (meaning
/// any interactive permission or picker widget higher up in scrollback has already resolved).
fn has_bottom_idle_cli_prompt(tail_lines: &[String]) -> bool {
    let non_empty: Vec<&str> = tail_lines.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if non_empty.is_empty() {
        return false;
    }
    let bottom4 = &non_empty[non_empty.len().saturating_sub(4)..];
    if bottom4.iter().any(|line| pty_line_has_direct_ui_prompt(line)) {
        return false;
    }
    let bottom5 = &non_empty[non_empty.len().saturating_sub(5)..];
    bottom5.iter().any(|&t| {
        let low = t.to_ascii_lowercase();
        let prompt_rest = t
            .strip_prefix('❯')
            .or_else(|| t.strip_prefix('›'))
            .or_else(|| t.strip_prefix('>'))
            .or_else(|| t.strip_prefix('→'))
            .map(str::trim);
        if let Some(rest) = prompt_rest {
            let rlow = rest.to_ascii_lowercase();
            if !rlow.contains("ctrl+c to stop")
                && (rest.is_empty()
                    || rlow.starts_with("try \"")
                    || rlow.starts_with("type a prompt")
                    || rlow.starts_with("ready for your next prompt")
                    || rlow.starts_with("ask anything")
                    || rlow.starts_with("plan, search, build")
                    || rlow.starts_with("add a follow-up")
                    || rest.starts_with("输入"))
            {
                return true;
            }
        }
        if t.starts_with('│') && t.ends_with('│') {
            let inner = t.trim_matches('│').trim().to_ascii_lowercase();
            if inner.is_empty()
                || inner == ">"
                || inner == "❯"
                || inner.starts_with("type a prompt")
                || inner.starts_with("ask anything")
            {
                return true;
            }
        }
        low.contains("? for shortcuts")
            || low.contains("ctrl+x:shortcuts")
            || low.contains("shift+tab")
            || low.contains("context left")
            || low.contains("tokens left")
    })
}

fn pty_is_option_line(line: &str) -> bool {
    let t = line.trim_start_matches(|c: char| matches!(c, '-' | '*' | '•' | '❯' | '›' | '>' | '●' | '○' | '◉' | ' '));
    let t = t.trim_start_matches(|c: char| matches!(c, '*' | '_' | '`'));
    let low = t.to_ascii_lowercase();
    let bytes = t.as_bytes();
    let numbered = (bytes.len() >= 2 && bytes[0].is_ascii_digit() && matches!(bytes[1], b'.' | b')' | b':'))
        || (bytes.len() >= 3 && bytes[0].is_ascii_digit() && t[1..].starts_with('、'));
    let lettered = bytes.len() >= 2
        && matches!(bytes[0], b'A'..=b'F' | b'a'..=b'f')
        && (matches!(bytes[1], b'.' | b')' | b':') || t[1..].starts_with('：') || t[1..].starts_with('、'));
    let named = t.starts_with("方案")
        || t.starts_with("选项")
        || low.starts_with("option ")
        || low.starts_with("approach ")
        || low.starts_with("choice ");
    numbered || lettered || named
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuietBlockConfidence {
    None,
    /// Conversational question or choice phrase detected in assistant text; AI may confirm or correct.
    AmbiguousText,
    /// Explicit permission prompt or interactive selection picker UI; deterministically blocked.
    ExplicitPrompt,
}

/// Classifies whether a quiet PTY screen tail needs user confirmation/choice and at what confidence tier.
pub(crate) fn classify_quiet_tail_confirmation(tail_lines: &[String]) -> QuietBlockConfidence {
    let idle_prompt_at_bottom = has_bottom_idle_cli_prompt(tail_lines);
    if !idle_prompt_at_bottom {
        let non_empty: Vec<&str> = tail_lines.iter().map(String::as_str).filter(|l| !l.trim().is_empty()).collect();
        // 1. Direct tool permission & interactive picker UI cues in the active bottom region.
        let bottom6 = &non_empty[non_empty.len().saturating_sub(6)..];
        if bottom6.iter().any(|line| pty_line_has_direct_ui_prompt(line)) {
            return QuietBlockConfidence::ExplicitPrompt;
        }

        // 2. Interactive numbered choice picker with cursor marker (`❯ 1. ...` + unselected `2. ...`) at the bottom.
        let bottom8 = &non_empty[non_empty.len().saturating_sub(8)..];
        let is_cursor_numbered = |line: &str| -> bool {
            let t = line.trim_start();
            let after = t.strip_prefix('❯').or_else(|| t.strip_prefix('›')).map(str::trim_start);
            after.is_some_and(|rest| {
                let b = rest.as_bytes();
                b.len() >= 2 && b[0].is_ascii_digit() && matches!(b[1], b'.' | b')')
            })
        };
        let is_unselected_numbered = |line: &str| -> bool {
            let t = line.trim_start();
            if t.starts_with('❯') || t.starts_with('›') {
                return false;
            }
            let b = t.as_bytes();
            b.len() >= 2 && b[0].is_ascii_digit() && matches!(b[1], b'.' | b')')
        };
        if bottom8.iter().any(|l| is_cursor_numbered(l)) && bottom8.iter().any(|l| is_unselected_numbered(l)) {
            return QuietBlockConfidence::ExplicitPrompt;
        }
    }

    // 3. Conversational tail above TUI chrome/input box: question or choice request.
    let content: Vec<&str> = tail_lines
        .iter()
        .map(String::as_str)
        .filter(|l| !is_tui_chrome_or_footer_line(l))
        .map(str::trim)
        .collect();
    let Some(&last) = content.last() else {
        return QuietBlockConfidence::None;
    };
    let is_blocking_q = |line: &str| -> bool {
        !is_polite_pty_signoff(line)
            && !pty_is_optional_followup_offer(&content, line)
            && (pty_line_ends_with_question(line) || pty_has_decision_request(line))
    };
    if is_blocking_q(last) {
        return QuietBlockConfidence::AmbiguousText;
    }

    // Question within the last 3 content lines followed only by options or short hints.
    let recent_start = content.len().saturating_sub(3);
    for idx in (recent_start..content.len().saturating_sub(1)).rev() {
        let line = content[idx];
        if is_blocking_q(line)
            && content[idx + 1..].iter().all(|after| pty_is_option_line(after) || pty_is_short_choice_hint(after))
        {
            return QuietBlockConfidence::AmbiguousText;
        }
    }

    // Contiguous trailing option list (>= 2 choices at the bottom of content) immediately
    // preceded by a question or explicit choice prompt (never matching completed numbered summaries).
    let mut end_idx = content.len();
    while end_idx > 0
        && (pty_is_short_choice_hint(content[end_idx - 1]) || is_polite_pty_signoff(content[end_idx - 1]))
    {
        end_idx -= 1;
    }
    let mut opt_start = end_idx;
    while opt_start > 0 && pty_is_option_line(content[opt_start - 1]) {
        opt_start -= 1;
    }
    if end_idx.saturating_sub(opt_start) >= 2 && opt_start > 0 {
        for idx in (opt_start.saturating_sub(2)..opt_start).rev() {
            let intro = content[idx];
            if pty_is_option_line(intro)
                || is_polite_pty_signoff(intro)
                || pty_is_optional_followup_offer(&content, intro)
            {
                continue;
            }
            if pty_line_ends_with_question(intro)
                || pty_has_decision_request(intro)
                || pty_is_explicit_choice_header(intro)
            {
                return QuietBlockConfidence::AmbiguousText;
            }
        }
    }
    QuietBlockConfidence::None
}

/// Detects permission prompts, interactive selection menus, and assistant questions/choices
/// on a quiet PTY screen tail.
pub(crate) fn tail_needs_user_confirmation(tail_lines: &[String]) -> bool {
    classify_quiet_tail_confirmation(tail_lines) != QuietBlockConfidence::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_idle_title_prefix_is_stripped_but_spinners_and_prompts_survive() {
        // Claude Code's parked idle title: the leading star is a static icon, so it is stripped
        // and quiet inference sees the plain session name instead of a spinner cue.
        assert_eq!(strip_claude_idle_title_prefix("✳ Fix the tests").as_ref(), "Fix the tests");
        assert_eq!(strip_claude_idle_title_prefix("  ✳ herdr2-bug").as_ref(), "herdr2-bug");
        assert_eq!(infer_pty_agent_state(strip_claude_idle_title_prefix("✳ herdr2-bug").as_ref(), false, false, &[]), "idle");
        // A blocked prompt keeps its cue, so it still infers blocked after stripping.
        let blocked = strip_claude_idle_title_prefix("✳ [ ! ] Action required");
        assert_eq!(blocked.as_ref(), "[ ! ] Action required");
        assert_eq!(infer_pty_agent_state(blocked.as_ref(), false, false, &[]), "blocked");
        // Active braille spinners have no leading star: untouched, and still working.
        assert_eq!(strip_claude_idle_title_prefix("⠋ Building herdr2…").as_ref(), "⠋ Building herdr2…");
        assert_eq!(infer_pty_agent_state("⠋ Building herdr2…", false, false, &[]), "working");
        // Titles without the star pass through unchanged.
        assert_eq!(strip_claude_idle_title_prefix("claude — herdr2").as_ref(), "claude — herdr2");
        assert_eq!(strip_claude_idle_title_prefix("grok").as_ref(), "grok");
    }

    #[test]
    fn cursor_agent_welcome_idle_and_working_detection() {
        let cursor_welcome = vec![
            "  Cursor Agent".to_owned(),
            "  v2026.12.04-3564be9".to_owned(),
            "  Tip: Cursor CLI is now Grok Build! Run `cursor-agent update` to switch.".to_owned(),
            " ▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄".to_owned(),
            "  → Plan, search, build anything".to_owned(),
            " ▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀".to_owned(),
            "  Grok 4.7 500K High Fast · MAX               Run Everything".to_owned(),
            "  ~".to_owned(),
        ];
        assert_eq!(infer_pty_agent_state("Cursor Agent", true, false, &cursor_welcome), "idle");
        assert_eq!(infer_pty_agent_state("Cursor Agent", false, true, &cursor_welcome), "idle");

        // Follow-up idle prompt after a completed turn must stay idle, not working or blocked.
        let cursor_done = vec![
            "已完成全部修复并通过单元测试。".to_owned(),
            " ▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄".to_owned(),
            "  → Add a follow-up".to_owned(),
            " ▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀".to_owned(),
            "  Grok 4.7 500K High Fast · MAX               Run Everything".to_owned(),
        ];
        assert_eq!(infer_pty_agent_state("List Files", true, false, &cursor_done), "idle");
        assert_eq!(infer_pty_agent_state("List Files", false, true, &cursor_done), "idle");

        // Active Cursor turn with `ctrl+c to stop` stays working even during >2.2s quiet pause.
        let cursor_working = vec![
            "  ⠋ Thinking...".to_owned(),
            " ▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄".to_owned(),
            "  → Add a follow-up                           ctrl+c to stop".to_owned(),
            " ▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀".to_owned(),
            "  Grok 4.7 500K High Fast · MAX               Run Everything".to_owned(),
        ];
        assert_eq!(infer_pty_agent_state("List Files", true, false, &cursor_working), "working");
        assert_eq!(infer_pty_agent_state("List Files", false, true, &cursor_working), "working");
        assert!(tail_has_active_working_cue(&cursor_working));
    }

    #[test]
    fn grok_build_braille_logo_signin_and_idle_prompt_detection() {
        // Grok Build ASCII braille emblem must NOT be confused with a single-char working spinner.
        assert!(!has_isolated_braille_spinner("⠀⠀⠀⠀⢀⣠⣴⣦⣄⡀⠀⠀⠀⠀"));
        assert!(!has_isolated_braille_spinner("⠀⣀⣤⣶⣿⣿⣿⣿⣿⣿⣶⣤⣀⠀"));
        assert!(has_isolated_braille_spinner("⠋ Generating..."));
        assert!(has_isolated_braille_spinner("⠦ esc to interrupt"));

        let grok_signin = vec![
            "⠀⠀⠀⠀⢀⣠⣴⣦⣄⡀⠀⠀⠀⠀".to_owned(),
            "⠀⣀⣤⣶⣿⣿⣿⣿⣿⣿⣶⣤⣀⠀".to_owned(),
            "Grok Build".to_owned(),
            "v2.0.15".to_owned(),
            "Choose a sign-in method".to_owned(),
            "▶ Sign in with Cursor".to_owned(),
            "  Sign in with Grok".to_owned(),
            "Select ↑/↓ | Continue Enter | Continue signed out Esc | Quit Ctrl+q".to_owned(),
        ];
        // While painting sign-in screen: idle (not fake working). Once quiet: ExplicitPrompt blocked!
        assert_eq!(infer_pty_agent_state("grok", true, false, &grok_signin), "idle");
        assert_eq!(classify_quiet_tail_confirmation(&grok_signin), QuietBlockConfidence::ExplicitPrompt);
        assert_eq!(infer_pty_agent_state("grok", false, true, &grok_signin), "blocked");

        // Grok Build idle prompt box must stay idle even during active repaint.
        let grok_idle = vec![
            "Worked for 11s".to_owned(),
            "╭──────────────────────────────────────────────────────╮".to_owned(),
            "│ ❯                                                    │".to_owned(),
            "╰───────────────────────── Grok 4.7 @ 500k · Cursor ───╯".to_owned(),
            "Shift+Tab:mode  │  Ctrl+x:shortcuts          [unified]".to_owned(),
        ];
        assert_eq!(infer_pty_agent_state("grok", true, false, &grok_idle), "idle");
        assert_eq!(infer_pty_agent_state("grok", false, true, &grok_idle), "idle");
    }
}
