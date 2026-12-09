//! CLI & local model-catalog discovery, parsing, and noise sanitization for
//! `drove probe` (`cursor-agent --list-models`, `grok models`, `agy models`,
//! `opencode models`, `~/.cursor/cli-config.json`, `~/.grok/config.toml`),
//! shared by `probe.rs` and `drove/mod.rs`.
//!
//! Extracted from `probe.rs` (a legacy >48 KiB file that must not grow) so the
//! line-format heuristics and local-config parsers live next to their unit tests.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Structured result of fast local model discovery (e.g. `~/.grok/config.toml`, `~/.cursor/cli-config.json`).
#[derive(Debug, Default)]
pub(crate) struct LocalModelDiscovery {
    pub models: Vec<String>,
    pub default_model: Option<String>,
    pub model_efforts: BTreeMap<String, Vec<String>>,
}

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
const PROSE_PREFIXES: [(&str, bool); 24] = [
    ("fetching ", true),
    ("loading ", true),
    ("available ", true),
    ("default model", true),
    ("current model", true),
    ("selected model", true),
    ("active model", true),
    ("no models", true),
    ("models:", true),
    ("model ", true),
    ("tip:", true),
    ("you are ", true),
    ("logged in", false),
    ("signed in", false),
    ("authenticated ", true),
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

/// Standalone English header/prose words that must never survive as model IDs.
const NOISE_EXACT: [&str; 15] = [
    "tip",
    "tip:",
    "you",
    "model",
    "models",
    "id",
    "name",
    "status",
    "none",
    "null",
    "available",
    "error",
    "warning",
    "note",
    "usage",
];

/// True when `raw` is a leaked CLI header/prose token or sentinel rather than a real model ID.
///
/// Preserves `"default"` for `"claude"` (whose curated alias list includes `"default"`) and
/// structured JSON-array model IDs like `["deepseek-official","deepseek-v4-flash"]` used by `dsh`.
pub(crate) fn is_noise_model_id(agent_id: &str, raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 200 {
        return true;
    }
    // `dsh` exposes structured JSON-tuple model IDs such as `["magpie","ergou/grok-4.6"]`.
    if s.starts_with("[\"") && s.ends_with(']') {
        return false;
    }
    let low = s.to_ascii_lowercase();
    if low == "default" || low == "default:" {
        return !(low == "default" && agent_id.eq_ignore_ascii_case("claude"));
    }
    if NOISE_EXACT.contains(&low.as_str()) {
        return true;
    }
    if s.ends_with(':') || s.ends_with('.') {
        return true;
    }
    !s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
}

/// Removes noise/duplicate entries from `models` (and clears a noisy `default_model`).
/// Returns `true` if `models` or `default_model` was modified.
pub(crate) fn sanitize_agent_models(
    agent_id: &str,
    models: &mut Vec<String>,
    default_model: &mut Option<String>,
) -> bool {
    let mut changed = false;
    let mut clean: Vec<String> = Vec::with_capacity(models.len());
    for m in models.iter() {
        let trimmed = m.trim();
        if is_noise_model_id(agent_id, trimmed) {
            changed = true;
            continue;
        }
        if clean.iter().any(|existing| existing == trimmed) {
            changed = true;
            continue;
        }
        if trimmed != m {
            changed = true;
        }
        clean.push(trimmed.to_string());
    }
    if changed {
        *models = clean;
    }
    if let Some(dm) = default_model.as_deref()
        && is_noise_model_id(agent_id, dm)
    {
        *default_model = None;
        changed = true;
    }
    changed
}

/// Returns `true` when `exe_path` (or its symlink target) points to a unified Grok Build binary
/// (e.g. `~/.local/bin/cursor-agent -> ~/.grok/bin/agent-host`).
pub(crate) fn is_grok_backed_binary(exe_path: Option<&str>) -> bool {
    let Some(raw) = exe_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let path = Path::new(raw);
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    resolved.components().any(|c| {
        let s = c.as_os_str().to_string_lossy().to_ascii_lowercase();
        s == ".grok" || s == "grok" || s == "grok.exe"
    })
}

/// Reads `~/.grok/config.toml` (`[models].default`, `[model.<id>]` keys, and per-model `reasoning_efforts`).
pub(crate) fn discover_grok_local_models(homes: &[PathBuf]) -> LocalModelDiscovery {
    let mut out = LocalModelDiscovery::default();
    for home in homes {
        let Ok(text) = std::fs::read_to_string(home.join(".grok/config.toml")) else {
            continue;
        };
        let Ok(val) = toml::from_str::<toml::Value>(&text) else {
            continue;
        };
        if let Some(m) = val
            .get("models")
            .and_then(|t| t.get("default"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|s| !is_noise_model_id("grok", s))
        {
            out.default_model.get_or_insert_with(|| m.to_string());
            push_unique(&mut out.models, m);
        }
        if let Some(tbl) = val.get("model").and_then(toml::Value::as_table) {
            for (mkey, mval) in tbl {
                let mkey = mkey.trim();
                if is_noise_model_id("grok", mkey) {
                    continue;
                }
                push_unique(&mut out.models, mkey);
                if let Some(arr) = mval.get("reasoning_efforts").and_then(toml::Value::as_array) {
                    let mut effs = Vec::new();
                    for item in arr {
                        if let Some(e) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            let low = e.to_ascii_lowercase();
                            if low != "default" && low != "none" && !effs.contains(&low) {
                                effs.push(low);
                            }
                        }
                    }
                    if !effs.is_empty() {
                        out.model_efforts.entry(mkey.to_string()).or_insert(effs);
                    }
                }
            }
        }
    }
    out
}

/// Reads `~/.cursor/cli-config.json` (`model`, `selectedModel`, `modelSelectionHistory`, `modelParameters`)
/// plus `~/.grok/config.toml` whenever `cursor-agent` is backed by the unified Grok binary, followed by
/// curated Cursor baseline models.
pub(crate) fn discover_cursor_local_models(homes: &[PathBuf], exe_path: Option<&str>) -> LocalModelDiscovery {
    let mut out = if is_grok_backed_binary(exe_path) {
        discover_grok_local_models(homes)
    } else {
        LocalModelDiscovery::default()
    };

    for home in homes {
        let Ok(text) = std::fs::read_to_string(home.join(".cursor/cli-config.json")) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        for cand in [val["model"]["modelId"].as_str(), val["model"].as_str(), val["selectedModel"]["modelId"].as_str()]
            .into_iter()
            .flatten()
        {
            let m = cand.trim();
            if !is_noise_model_id("cursor", m) {
                out.default_model.get_or_insert_with(|| m.to_string());
                push_unique(&mut out.models, m);
            }
        }
        if let Some(arr) = val["modelSelectionHistory"].as_array() {
            for item in arr {
                if let Some(m) = item.as_str().map(str::trim)
                    && !is_noise_model_id("cursor", m)
                {
                    push_unique(&mut out.models, m);
                }
            }
        }
        if let Some(obj) = val["modelParameters"].as_object() {
            for mkey in obj.keys() {
                let m = mkey.trim();
                if !is_noise_model_id("cursor", m) {
                    push_unique(&mut out.models, m);
                }
            }
        }
    }

    for curated in ["auto", "claude-4.6-sonnet-thinking", "gpt-5.4", "gemini-2.5-pro"] {
        push_unique(&mut out.models, curated);
    }
    out
}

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
fn is_valid_model_token(agent_id: &str, id: &str) -> bool {
    if is_noise_model_id(agent_id, id) || id.len() > 120 {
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
/// separators, and prose (`Tip:`, `Default model:`, `You are logged in...`, auth warnings).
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
        if is_valid_model_token(agent_id, id) {
            push_unique(&mut models, id);
        }
    }
    models
}

#[cfg(test)]
mod tests {
    use super::{
        discover_cursor_local_models, discover_grok_local_models, is_noise_model_id, parse_cli_models,
        sanitize_agent_models,
    };

    #[test]
    fn cursor_models_parse_bulleted_and_dash_label_formats_without_noise() {
        let raw = "\nYou are logged in with cursor.com.\n\nDefault model: magpie/cursor/grok-4.7@500k\n\n\
                   Available models:\n  * grok-4.7 (default)\n  - claude-4.6-sonnet\nauto - Auto\n\
                   grok-4.7-high - Grok 4.7 High\n• grok-4.7-fast\n\
                   - magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017\n\
                   Model  Description\n\
                   Tip: use --model to pin a model\nDefault model: default\nYou are not authenticated.\n\
                   # comment\n──────────────────\n";
        assert_eq!(
            parse_cli_models("cursor", raw),
            vec![
                "grok-4.7",
                "claude-4.6-sonnet",
                "auto",
                "grok-4.7-high",
                "grok-4.7-fast",
                "magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017",
            ]
        );
    }

    #[test]
    fn cursor_models_reject_sentence_and_sentinel_tokens() {
        let raw = "fetching models...\nYou are logged in with cursor.com.\n  * default (default)\n[PRO TIP] pick one\n(: enjoy\n";
        assert_eq!(parse_cli_models("cursor", raw), Vec::<String>::new());
    }

    #[test]
    fn grok_models_parse_bullets_dash_labels_and_bullets_with_labels() {
        let raw = "You are logged in with cursor.com.\n\nDefault model: magpie/cursor/grok-4.7@500k\n\n\
                   Available models:\n  * ergou-grok-4.6 (default)\n  - grok-4.7\n• grok-4.7-fast\n\
                   grok-4.7-mini - Grok 4.7 Mini\n  * magpie/cursor/grok-4.7@500k (default)\n  * default (default)\n";
        assert_eq!(
            parse_cli_models("grok", raw),
            vec!["ergou-grok-4.6", "grok-4.7", "grok-4.7-fast", "grok-4.7-mini", "magpie/cursor/grok-4.7@500k"]
        );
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

    #[test]
    fn sanitize_strips_leaked_headers_while_preserving_claude_default_and_dsh_tuples() {
        let mut cursor_models = vec![
            "ergou-grok-4.6".into(),
            "Model".into(),
            "Default".into(),
            "*".into(),
            "You".into(),
            "grok-4.7".into(),
            "grok-4.7".into(),
        ];
        let mut cursor_def = Some("Default".into());
        assert!(sanitize_agent_models("cursor", &mut cursor_models, &mut cursor_def));
        assert_eq!(cursor_models, vec!["ergou-grok-4.6", "grok-4.7"]);
        assert_eq!(cursor_def, None);

        assert!(!is_noise_model_id("claude", "default"));
        assert!(is_noise_model_id("cursor", "default"));
        assert!(!is_noise_model_id("dsh", r#"["deepseek-official","deepseek-v4-flash"]"#));
    }

    #[test]
    fn local_discovery_reads_cursor_history_params_and_grok_backed_config() {
        let tmp = crate::test_tmp().join(format!("probe-models-local-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(tmp.join(".cursor")).unwrap();
        std::fs::create_dir_all(tmp.join(".grok/bin")).unwrap();
        std::fs::write(
            tmp.join(".cursor/cli-config.json"),
            r#"{
              "model": {"modelId": "grok-4.7"},
              "modelSelectionHistory": ["grok-4.7", "gpt-5.6-sol", "claude-opus-5-5", "default"],
              "modelParameters": {"composer-2.5": [{"id":"fast","value":"true"}], "default": []}
            }"#,
        )
        .unwrap();
        std::fs::write(
            tmp.join(".grok/config.toml"),
            "[models]\ndefault = \"magpie/cursor/grok-4.7@500k\"\n\n\
             [model.\"ergou-grok-4.6\"]\nmodel = \"grok-4.6\"\n\n\
             [model.\"magpie/ergou/claude-sonnet-5-5\"]\nmodel = \"ergou/claude-sonnet-5-5\"\n\
             reasoning_efforts = [\"low\", \"medium\", \"high\", \"xhigh\", \"max\"]\n",
        )
        .unwrap();

        let grok = discover_grok_local_models(std::slice::from_ref(&tmp));
        assert_eq!(grok.default_model.as_deref(), Some("magpie/cursor/grok-4.7@500k"));
        assert!(grok.models.contains(&"ergou-grok-4.6".to_string()));
        assert!(grok.models.contains(&"magpie/ergou/claude-sonnet-5-5".to_string()));
        assert_eq!(
            grok.model_efforts.get("magpie/ergou/claude-sonnet-5-5").cloned(),
            Some(vec!["low".into(), "medium".into(), "high".into(), "xhigh".into(), "max".into()])
        );

        // Plain cursor-agent binary: gets cli-config.json history + params + curated.
        let cursor_plain =
            discover_cursor_local_models(std::slice::from_ref(&tmp), Some("/usr/local/bin/cursor-agent"));
        assert_eq!(cursor_plain.default_model.as_deref(), Some("grok-4.7"));
        for expected in ["grok-4.7", "gpt-5.6-sol", "claude-opus-5-5", "composer-2.5", "auto"] {
            assert!(
                cursor_plain.models.contains(&expected.to_string()),
                "missing {expected} in {:?}",
                cursor_plain.models
            );
        }
        assert!(!cursor_plain.models.contains(&"default".to_string()));

        // Unified Grok-backed cursor-agent binary: also inherits ~/.grok/config.toml models & efforts.
        let fake_grok_bin = tmp.join(".grok/bin/agent-host");
        std::fs::write(&fake_grok_bin, "").unwrap();
        let cursor_grok =
            discover_cursor_local_models(std::slice::from_ref(&tmp), Some(fake_grok_bin.to_str().unwrap()));
        assert_eq!(cursor_grok.default_model.as_deref(), Some("magpie/cursor/grok-4.7@500k"));
        assert!(cursor_grok.models.contains(&"magpie/ergou/claude-sonnet-5-5".to_string()));
        assert!(cursor_grok.models.contains(&"composer-2.5".to_string()));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
