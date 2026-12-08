//! CLI model-catalog parsing for `drove probe` (`cursor-agent --list-models`,
//! `grok models`, `agy models`, `opencode models`), shared by `probe.rs`.
//!
//! Extracted from `probe.rs` (a legacy >48 KiB file that must not grow) so the
//! line-format heuristics live next to their unit tests.

/// Strips ANSI CSI/OSC escape sequences (cursor moves, erase-line, titles).
pub(crate) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    while let Some(&nc) = chars.peek() {
                        chars.next();
                        if ('@'..='~').contains(&nc) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(nc) = chars.next() {
                        if nc == '\x07' {
                            break;
                        }
                        if nc == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Prose/header/footer prefixes that never carry a model ID on their line.
const PROSE_PREFIXES: [(&str, bool); 15] = [
    ("fetching ", true),
    ("loading ", true),
    ("available ", true),
    ("default model", true),
    ("tip:", true),
    ("you are not authenticated", true),
    ("not authenticated", true),
    ("not logged in", true),
    ("login required", true),
    ("usage:", true),
    ("error", false),
    ("warning", false),
    ("note:", true),
    ("run ", true),
    ("use ", true),
];

/// True for lines that are headers, spinners, separators, or CLI prose rather than model entries.
fn is_skippable_line(line: &str) -> bool {
    if line.is_empty() || line.starts_with('#') || line.starts_with("──") {
        return true;
    }
    if line.chars().next().is_some_and(|c| ('\u{2800}'..='\u{28FF}').contains(&c)) {
        return true; // braille spinner frames
    }
    let lower = line.to_ascii_lowercase();
    for (prefix, bounded) in PROSE_PREFIXES {
        if !lower.starts_with(prefix) {
            continue;
        }
        if bounded {
            return true;
        }
        // Bare words (`error`, `warning`) must be followed by a delimiter so IDs
        // like `errorcode-x` or `warning-shot` survive.
        return !lower[prefix.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    }
    false
}

/// Strips optional leading list bullets (`* `, `- `, `• `, `◦ `, `· `, `▸ `, `> `).
fn strip_bullets(line: &str) -> &str {
    let mut s = line.trim_start();
    loop {
        let rest = s
            .strip_prefix("* ")
            .or_else(|| s.strip_prefix("- "))
            .or_else(|| s.strip_prefix("• "))
            .or_else(|| s.strip_prefix("◦ "))
            .or_else(|| s.strip_prefix("· "))
            .or_else(|| s.strip_prefix("▸ "))
            .or_else(|| s.strip_prefix("> "));
        match rest {
            Some(r) => s = r.trim_start(),
            None => return s,
        }
    }
}

/// `<id> - <display name>` lines yield the left side's first token; other lines the first token.
fn extract_model_token(line: &str) -> &str {
    if let Some((left, _)) = line.split_once(" - ") {
        left.split_whitespace().next().unwrap_or("")
    } else {
        line.split_whitespace().next().unwrap_or("")
    }
}

/// Model IDs may use ASCII alphanumerics plus these punctuation characters.
fn is_valid_model_token(id: &str) -> bool {
    if id.is_empty() || id.len() > 120 {
        return false;
    }
    if id.eq_ignore_ascii_case("default") {
        return false;
    }
    if id.ends_with(':') || id.ends_with('.') {
        return false;
    }
    if !id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    id.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/' | ':' | '@' | '[' | ']' | '=' | ',' | '+')
    })
}

fn push_unique(dest: &mut Vec<String>, item: &str) {
    if !dest.iter().any(|x| x == item) {
        dest.push(item.to_string());
    }
}

/// Parses `--list-models`-style CLI output into a deduplicated model-ID list.
///
/// Handles both bulleted (`* grok-4.7 (default)`, `- claude-4.6-sonnet`) and
/// dash-label (`grok-4.7 - Grok 4.7`) formats for Cursor/Grok, `agy models`
/// tables, and `provider/model` opencode lines, while skipping spinners,
/// separators, and prose (`Tip:`, `Default model:`, auth warnings).
pub(crate) fn parse_cli_models(agent_id: &str, text: &str) -> Vec<String> {
    let cleaned = strip_ansi(text);
    let mut models = Vec::new();
    for raw_line in cleaned.split(['\n', '\r']) {
        let line = strip_bullets(raw_line.trim());
        if is_skippable_line(line) {
            continue;
        }
        let id = match agent_id {
            "agy" | "antigravity" => {
                // `<id>\t<label>` or `<id>  <label>`
                let cand = line.split('\t').next().unwrap_or(line).split_whitespace().next().unwrap_or("");
                if cand.eq_ignore_ascii_case("id")
                    || cand.eq_ignore_ascii_case("model")
                    || !cand.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
                {
                    ""
                } else {
                    cand
                }
            }
            "opencode" => {
                let cand = line.split_whitespace().next().unwrap_or("");
                if cand.contains('/') { cand } else { "" }
            }
            // `cursor` | `cursor-agent` | `grok` (and any future cursor-runtime CLI)
            // share both the bulleted and `<id> - <label>` formats.
            _ => extract_model_token(line),
        };
        if is_valid_model_token(id) {
            push_unique(&mut models, id);
        }
    }
    models
}

#[cfg(test)]
mod tests {
    use super::parse_cli_models;

    #[test]
    fn cursor_models_parse_bulleted_and_dash_label_formats_without_noise() {
        let raw = "\n  * grok-4.7 (default)\n  - claude-4.6-sonnet\nauto - Auto\ngrok-4.7-high - Grok 4.7 High\n\
                   • grok-4.7-fast\nTip: use --model to pin a model\nDefault model: default\nYou are not authenticated.\n\
                   # comment\n──────────────────\n";
        assert_eq!(
            parse_cli_models("cursor", raw),
            vec!["grok-4.7", "claude-4.6-sonnet", "auto", "grok-4.7-high", "grok-4.7-fast"]
        );
    }

    #[test]
    fn cursor_models_reject_sentence_and_sentinel_tokens() {
        let raw = "fetching models...\n  * default (default)\n[PRO TIP] pick one\n(: enjoy\n";
        assert_eq!(parse_cli_models("cursor", raw), Vec::<String>::new());
    }

    #[test]
    fn grok_models_parse_bullets_dash_labels_and_bullets_with_labels() {
        let raw = "Available models:\n  * ergou-grok-4.6 (default)\n  - grok-4.7\n• grok-4.7-fast\ngrok-4.7-mini - Grok 4.7 Mini\n  * default (default)\n";
        assert_eq!(parse_cli_models("grok", raw), vec!["ergou-grok-4.6", "grok-4.7", "grok-4.7-fast", "grok-4.7-mini"]);
    }

    #[test]
    fn grok_models_keep_errorcode_style_ids_but_skip_error_prose() {
        let raw =
            "error: failed to reach endpoint\nerrorcode-x - keeps parsing\nwarning: check auth\nnot logged in yet\n";
        assert_eq!(parse_cli_models("grok", raw), vec!["errorcode-x"]);
    }

    #[test]
    fn trailing_colon_or_dot_tokens_are_rejected() {
        let raw = "Tip:\nModels:\ndefault:\ngrok-4.7.\nvalid/id:7b\n";
        assert_eq!(parse_cli_models("grok", raw), vec!["valid/id:7b"]);
    }

    #[test]
    fn keeps_legacy_cursor_and_grok_shapes_from_probe_tests() {
        assert_eq!(
            parse_cli_models(
                "cursor",
                "auto - Auto\ngrok-4.7-high - Grok 4.7 High\nclaude-4.6-sonnet-thinking - Claude 4.6 Sonnet\n"
            ),
            vec!["auto", "grok-4.7-high", "claude-4.6-sonnet-thinking"]
        );
        assert_eq!(
            parse_cli_models("grok", "Available models:\n  * ergou-grok-4.6 (default)\n  - grok-4.7\n"),
            vec!["ergou-grok-4.6", "grok-4.7"]
        );
    }
}
