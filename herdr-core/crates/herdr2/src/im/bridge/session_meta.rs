//! Session & provider metadata extraction (`agent_type`, `model`, `effort`, `cwd`) and
//! lifecycle filtering (excluding removed, finished, recycle-bin, and plain-shell sessions)
//! for IM `/agents` display.

use crate::acp::proto::AcpConfigOption;
use crate::agents::Agent;
use crate::runtime::{Core, State};
use crate::terminals::Terminal;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub(super) const MISSING_FIELD_DISPLAY: &str = "-";

const EMBEDDED_EFFORT_SUFFIXES: &[(&str, &str)] = &[
    ("-extra-high", "xhigh"),
    ("-xhigh", "xhigh"),
    ("-minimal", "minimal"),
    ("-medium", "medium"),
    ("-med", "medium"),
    ("-high", "high"),
    ("-low", "low"),
    ("-none", "none"),
    ("-max", "max"),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ResolvedSessionMeta {
    pub(super) agent_type: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) cwd: Option<String>,
}

pub(super) fn display_or_placeholder(val: Option<&str>) -> &str {
    val.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(MISSING_FIELD_DISPLAY)
}

/// Trims a working-directory string and drops empty/blank values so the reply
/// header can fall back to the `-` placeholder.
pub(super) fn non_empty_cwd(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

pub(super) fn parse_trashed_label(labels: &BTreeMap<String, String>) -> Option<u64> {
    let raw = labels.get("herdr.trashed")?.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("false") || raw == "0" {
        None
    } else {
        Some(raw.parse::<u64>().unwrap_or(1))
    }
}

pub(super) fn parse_trashed_value(rec: &Value) -> Option<u64> {
    if rec.get("trashed").and_then(Value::as_bool) == Some(true) {
        return Some(1);
    }
    if let Some(ts) = rec.get("trashed_at").and_then(Value::as_u64).filter(|&v| v > 0) {
        return Some(ts);
    }
    let v = rec.pointer("/labels/herdr.trashed")?;
    if v.as_bool() == Some(true) {
        return Some(1);
    }
    let raw = v.as_str()?.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("false") || raw == "0" {
        None
    } else {
        Some(raw.parse::<u64>().unwrap_or(1))
    }
}

pub(super) fn is_trashed_local(
    labels: &BTreeMap<String, String>,
    address: &str,
    live: bool,
    keep: bool,
    app_trash_map: &HashMap<String, Value>,
) -> bool {
    if parse_trashed_label(labels).is_some() {
        return true;
    }
    if !app_trash_map.contains_key(address) {
        return false;
    }
    let mounted = labels.get("herdr.space").is_some_and(|s| !s.trim().is_empty());
    !live || (!keep && !mounted)
}

pub(super) fn is_trashed_mirror(
    rec: &Value,
    address: &str,
    live: bool,
    app_trash_map: &HashMap<String, Value>,
) -> bool {
    if parse_trashed_value(rec).is_some() {
        return true;
    }
    if !app_trash_map.contains_key(address) {
        return false;
    }
    let keep = rec.get("keep").and_then(Value::as_bool).unwrap_or(false);
    let mounted = rec.pointer("/labels/herdr.space").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
    !live || (!keep && !mounted)
}

pub(super) fn is_removed_local(
    labels: &BTreeMap<String, String>,
    live: bool,
    is_killing: bool,
    reason: Option<&str>,
) -> bool {
    if !live || is_killing {
        return true;
    }
    if labels
        .get("herdr.removed")
        .map(String::as_str)
        .map(str::trim)
        .is_some_and(|s| !s.is_empty() && !s.eq_ignore_ascii_case("false") && s != "0")
    {
        return true;
    }
    matches!(reason.map(str::trim), Some("killed" | "removed"))
}

pub(super) fn is_removed_mirror(rec: &Value, live: bool) -> bool {
    if !live || rec.get("removed").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if rec.get("state").and_then(Value::as_str) == Some("removed") {
        return true;
    }
    if let Some(v) = rec.pointer("/labels/herdr.removed") {
        if v.as_bool() == Some(true) {
            return true;
        }
        if v.as_str().map(str::trim).is_some_and(|s| !s.is_empty() && !s.eq_ignore_ascii_case("false") && s != "0") {
            return true;
        }
    }
    matches!(rec.get("reason").and_then(Value::as_str).map(str::trim), Some("killed" | "removed"))
}

/// Returns `true` when PTY terminal `t` hosts a CLI agent session rather than a plain interactive shell
/// (or a shell whose CLI child has already exited back to the prompt).
pub(super) fn is_cli_agent_terminal(t: &Terminal) -> bool {
    if t.foreground.as_ref().is_some_and(crate::foreground::is_cli_foreground) {
        return true;
    }
    if t.saved_cli.is_some() || t.status.is_some() || t.template.is_some() {
        return true;
    }
    if t.labels.get("herdr.status").is_some_and(|s| !s.trim().is_empty()) {
        return true;
    }
    !t.argv.is_empty() && crate::pty_adapters::extract_interactive_shell(&t.argv).is_none()
}

pub(super) fn is_cli_agent_mirror_terminal(rec: &Value, raw_argv: &[String]) -> bool {
    if rec.get("saved_cli").is_some_and(|v| !v.is_null())
        || rec.get("status").is_some_and(|v| !v.is_null())
        || rec.get("template").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    if rec.pointer("/labels/herdr.status").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()) {
        return true;
    }
    if let Some(fg_argv) = json_str_vec(rec.pointer("/foreground/argv"))
        && !fg_argv.is_empty()
        && crate::pty_adapters::extract_interactive_shell(&fg_argv).is_none()
    {
        return true;
    }
    !raw_argv.is_empty() && crate::pty_adapters::extract_interactive_shell(raw_argv).is_none()
}

pub(super) fn normalize_model_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(['"', '\'']).trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "default" | "auto" | "default[]" | "none" | "null" | "unknown" | "-") {
        return None;
    }
    Some(trimmed.to_string())
}

pub(super) fn normalize_effort_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(['"', '\'']).trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "default" | "auto" | "null" | "unknown" | "-") {
        return None;
    }
    Some(match lower.as_str() {
        "extra-high" => "xhigh".into(),
        "med" => "medium".into(),
        _ => lower,
    })
}

pub(super) fn normalize_effort_value(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => normalize_effort_str(s),
        Value::Bool(true) => Some("on".into()),
        Value::Bool(false) => Some("off".into()),
        _ => None,
    }
}

pub(super) fn extract_embedded_effort_from_model_str(model: &str) -> Option<String> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "auto" | "default" | "default[]") {
        return None;
    }
    let mut slug = lower.as_str();
    if let Some(bracket_start) = lower.find('[')
        && lower.ends_with(']')
    {
        let inner = &lower[bracket_start + 1..lower.len() - 1];
        for entry in inner.split(',') {
            let Some((k, v)) = entry.split_once('=') else { continue };
            let k = k.trim();
            if matches!(k, "effort" | "reasoning_effort" | "reasoning" | "thought" | "thought_level" | "thinking")
                && let Some(eff) = normalize_effort_str(v)
            {
                return Some(eff);
            }
        }
        slug = lower[..bracket_start].trim();
    }
    let slug = slug.strip_suffix("-fast").unwrap_or(slug);
    for (suffix, mapped) in EMBEDDED_EFFORT_SUFFIXES {
        if slug.ends_with(suffix) {
            return Some((*mapped).to_string());
        }
    }
    None
}

pub(super) fn extract_cli_model_and_effort(argv: &[String]) -> (Option<String>, Option<String>) {
    let unwrapped = crate::pty_adapters::unwrap_shell_cli_argv(argv);
    let tokens: &[String] = if unwrapped.is_empty() { argv } else { &unwrapped };
    let mut model: Option<String> = None;
    let mut effort: Option<String> = None;
    let mut i = 0usize;
    while i < tokens.len() {
        let arg = tokens[i].as_str().trim();
        if matches!(arg, "--model" | "-m") {
            if let Some(next) = tokens.get(i + 1).map(String::as_str).filter(|s| !s.starts_with('-')) {
                model = normalize_model_value(next).or(model);
                i += 2;
                continue;
            }
        } else if let Some(val) = arg.strip_prefix("--model=") {
            model = normalize_model_value(val).or(model);
        } else if matches!(
            arg,
            "--effort"
                | "--reasoning-effort"
                | "--thinking-effort"
                | "--thinking-level"
                | "--thought-level"
                | "--thinking"
        ) {
            if let Some(next) = tokens.get(i + 1).map(String::as_str).filter(|s| !s.starts_with('-')) {
                effort = normalize_effort_str(next).or(effort);
                i += 2;
                continue;
            }
        } else if let Some(val) = arg
            .strip_prefix("--effort=")
            .or_else(|| arg.strip_prefix("--reasoning-effort="))
            .or_else(|| arg.strip_prefix("--thinking-effort="))
            .or_else(|| arg.strip_prefix("--thinking-level="))
            .or_else(|| arg.strip_prefix("--thought-level="))
            .or_else(|| arg.strip_prefix("--thinking="))
        {
            effort = normalize_effort_str(val).or(effort);
        } else if matches!(arg, "-c" | "--config") {
            if let Some(kv) = tokens.get(i + 1).map(String::as_str) {
                parse_config_kv(kv, &mut model, &mut effort);
                i += 2;
                continue;
            }
        } else if let Some(kv) = arg.strip_prefix("-c=").or_else(|| arg.strip_prefix("--config=")) {
            parse_config_kv(kv, &mut model, &mut effort);
        }
        i += 1;
    }
    (model, effort)
}

fn parse_config_kv(kv: &str, model: &mut Option<String>, effort: &mut Option<String>) {
    let Some((raw_k, raw_v)) = kv.split_once('=') else { return };
    let key = raw_k.trim().to_ascii_lowercase();
    match key.as_str() {
        "model" => {
            *model = normalize_model_value(raw_v).or_else(|| model.take());
        }
        "model_reasoning_effort" | "reasoning_effort" | "effort" | "thinking_effort" | "thought_level" => {
            *effort = normalize_effort_str(raw_v).or_else(|| effort.take());
        }
        _ => {}
    }
}

fn resolve_type_from_tokens<'a>(tokens: impl IntoIterator<Item = &'a str>) -> Option<String> {
    for tok in tokens {
        let trimmed = tok.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            continue;
        }
        if let Some(k) = crate::providers::canonical_agent_key(trimmed) {
            return Some(k.to_string());
        }
    }
    None
}

fn resolve_type_from_agent_info(agent_info: &str) -> Option<String> {
    let trimmed = agent_info.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(k) = crate::providers::canonical_agent_key(trimmed) {
        return Some(k.to_string());
    }
    // Strip trailing version segment (e.g. `"claude-code 1.0.24"`, `"Antigravity 2.0"`).
    if let Some((head, tail)) = trimmed.rsplit_once(' ')
        && tail.chars().next().is_some_and(|c| c.is_ascii_digit() || c == 'v')
        && let Some(k) = crate::providers::canonical_agent_key(head)
    {
        return Some(k.to_string());
    }
    resolve_type_from_tokens(trimmed.split_whitespace())
}

fn resolve_from_config_options(options: &[AcpConfigOption]) -> (Option<String>, Option<String>) {
    let model = options
        .iter()
        .find(|o| o.id == "model" || o.category.as_deref() == Some("model"))
        .and_then(|o| o.current_value.as_str())
        .and_then(normalize_model_value);

    let eff_id = crate::acp::resolve_config_option_id("reasoning_effort", options);
    let effort = options
        .iter()
        .find(|o| {
            o.id == eff_id
                || o.category.as_deref() == Some("thought_level")
                || o.category.as_deref() == Some("effort")
                || matches!(
                    o.id.as_str(),
                    "reasoning_effort" | "thought_level" | "thought" | "effort" | "thinking" | "reasoning"
                )
        })
        .and_then(|o| normalize_effort_value(&o.current_value));

    (model, effort)
}

fn env_ci<'a>(env: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    env.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str()).filter(|s| !s.trim().is_empty())
}

fn resolve_env_model_and_effort(env: &BTreeMap<String, String>) -> (Option<String>, Option<String>) {
    let model = ["ANTHROPIC_MODEL", "OPENAI_MODEL", "GEMINI_MODEL", "HERDR_MODEL"]
        .into_iter()
        .find_map(|k| env_ci(env, k).and_then(normalize_model_value));
    let effort = ["CLAUDE_CODE_EFFORT_LEVEL", "CODEX_REASONING_EFFORT", "OPENAI_REASONING_EFFORT", "HERDR_EFFORT"]
        .into_iter()
        .find_map(|k| env_ci(env, k).and_then(normalize_effort_str));
    (model, effort)
}

pub(super) fn resolve_provider_homes(core_config_path: &Path, restart_env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut homes = Vec::new();
    for key in ["HOME", "USERPROFILE"] {
        if let Some(val) = env_ci(restart_env, key) {
            let pb = PathBuf::from(val.trim());
            if !homes.contains(&pb) {
                homes.push(pb);
            }
        }
    }
    if !homes.is_empty() {
        return homes;
    }
    if let Some(real_home) = std::env::home_dir()
        && core_config_path.starts_with(&real_home)
    {
        homes.push(real_home);
        return homes;
    }
    // Isolated session/test config layout (`<root>/config/herdr2/config.toml` or `<root>/config.toml`).
    if let Some(parent) = core_config_path.parent() {
        let candidate = if parent.file_name().and_then(|s| s.to_str()) == Some("herdr2") {
            parent
                .parent()
                .and_then(|cfg_dir| {
                    if cfg_dir.file_name().and_then(|s| s.to_str()) == Some("config") {
                        cfg_dir.parent()
                    } else {
                        Some(cfg_dir)
                    }
                })
                .unwrap_or(parent)
        } else {
            parent
        };
        homes.push(candidate.to_path_buf());
    }
    homes
}

pub(super) fn discover_local_model_in_homes(agent_id: &str, homes: &[PathBuf]) -> Option<String> {
    match agent_id {
        "claude" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".cache/claude-magpie/picker-settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(m) = val["env"]["ANTHROPIC_MODEL"].as_str().and_then(normalize_model_value)
                {
                    return Some(m);
                }
                if let Ok(text) = std::fs::read_to_string(home.join(".claude/settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(m) = val["model"]
                        .as_str()
                        .or_else(|| val["env"]["ANTHROPIC_MODEL"].as_str())
                        .and_then(normalize_model_value)
                {
                    return Some(m);
                }
            }
        }
        "codex" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".codex/config.toml"))
                    && let Ok(val) = toml::from_str::<toml::Value>(&text)
                    && let Some(m) = val.get("model").and_then(toml::Value::as_str).and_then(normalize_model_value)
                {
                    return Some(m);
                }
            }
        }
        "agy" | "antigravity" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".gemini/antigravity-cli/settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(raw_m) = val["model"].as_str().or_else(|| val["model"]["name"].as_str())
                    && let Some(norm) = crate::drove::probe::normalize_agy_model_id(raw_m)
                    && let Some(m) = normalize_model_value(&norm)
                {
                    return Some(m);
                }
            }
        }
        "dsh" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".config/dsh/config.toml"))
                    && let Ok(val) = toml::from_str::<toml::Value>(&text)
                    && let Some(m) = val.get("model").and_then(toml::Value::as_str).and_then(normalize_model_value)
                {
                    return Some(m);
                }
            }
        }
        "cursor" | "cursor-agent" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".cursor/cli-config.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(m) = val["model"]["modelId"]
                        .as_str()
                        .or_else(|| val["model"].as_str())
                        .and_then(normalize_model_value)
                {
                    return Some(m);
                }
            }
        }
        "grok" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".grok/config.toml"))
                    && let Ok(val) = toml::from_str::<toml::Value>(&text)
                    && let Some(m) = val
                        .get("models")
                        .and_then(|t| t.get("default"))
                        .and_then(toml::Value::as_str)
                        .and_then(normalize_model_value)
                {
                    return Some(m);
                }
            }
        }
        "opencode" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".config/opencode/opencode.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(m) = val["model"].as_str().and_then(normalize_model_value)
                {
                    return Some(m);
                }
            }
        }
        "pi" | "omp" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".pi/agent/settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(dm) = val["defaultModel"].as_str().and_then(normalize_model_value)
                {
                    let prov = val["defaultProvider"].as_str().map(str::trim).filter(|s| !s.is_empty());
                    return Some(match prov {
                        Some(p) if !dm.contains('/') => format!("{p}/{dm}"),
                        _ => dm,
                    });
                }
            }
        }
        "kimi" => {
            for home in homes {
                for rel in [".kimi/config.toml", ".kimi-code/config.toml"] {
                    if let Ok(text) = std::fs::read_to_string(home.join(rel))
                        && let Ok(val) = toml::from_str::<toml::Value>(&text)
                        && let Some(m) =
                            val.get("default_model").and_then(toml::Value::as_str).and_then(normalize_model_value)
                    {
                        return Some(m);
                    }
                }
            }
        }
        "qwen" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".qwen/settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(m) = val["model"].as_str().and_then(normalize_model_value)
                {
                    return Some(m);
                }
            }
        }
        "zcode" | "glm" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".zcode/v2/provider_config.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(m) =
                        val["config"]["defaultModelSelection"]["modelId"].as_str().and_then(normalize_model_value)
                {
                    return Some(m);
                }
            }
        }
        _ => {}
    }
    None
}

pub(super) fn discover_local_effort_in_homes(agent_id: &str, homes: &[PathBuf]) -> Option<String> {
    match agent_id {
        "claude" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".claude/settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    let raw = val["effortLevel"]
                        .as_str()
                        .or_else(|| val["reasoningEffort"].as_str())
                        .or_else(|| val["effort"].as_str())
                        .or_else(|| val["env"]["CLAUDE_CODE_EFFORT_LEVEL"].as_str());
                    if let Some(eff) = raw.and_then(normalize_effort_str) {
                        return Some(eff);
                    }
                }
            }
        }
        "codex" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".codex/config.toml"))
                    && let Ok(val) = toml::from_str::<toml::Value>(&text)
                {
                    let raw = val
                        .get("model_reasoning_effort")
                        .or_else(|| val.get("reasoning_effort"))
                        .or_else(|| val.get("effort"))
                        .and_then(toml::Value::as_str);
                    if let Some(eff) = raw.and_then(normalize_effort_str) {
                        return Some(eff);
                    }
                }
            }
        }
        "agy" | "antigravity" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".gemini/antigravity-cli/settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    let raw = val["effort"]
                        .as_str()
                        .or_else(|| val["thoughtLevel"].as_str())
                        .or_else(|| val["thinkingLevel"].as_str())
                        .or_else(|| val["reasoningEffort"].as_str());
                    if let Some(eff) = raw.and_then(normalize_effort_str) {
                        return Some(eff);
                    }
                }
            }
        }
        "dsh" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".config/dsh/config.toml"))
                    && let Ok(val) = toml::from_str::<toml::Value>(&text)
                {
                    let raw = val
                        .get("reasoning_effort")
                        .or_else(|| val.get("thinking_effort"))
                        .or_else(|| val.get("effort"))
                        .and_then(toml::Value::as_str);
                    if let Some(eff) = raw.and_then(normalize_effort_str) {
                        return Some(eff);
                    }
                }
            }
        }
        "pi" | "omp" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".pi/agent/settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    let raw = val["defaultThinkingLevel"]
                        .as_str()
                        .or_else(|| val["thinkingLevel"].as_str())
                        .or_else(|| val["reasoningEffort"].as_str());
                    if let Some(eff) = raw.and_then(normalize_effort_str) {
                        return Some(eff);
                    }
                }
            }
        }
        "opencode" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".config/opencode/opencode.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    let raw = val["reasoningEffort"].as_str().or_else(|| val["effort"].as_str());
                    if let Some(eff) = raw.and_then(normalize_effort_str) {
                        return Some(eff);
                    }
                }
            }
        }
        "cursor" | "cursor-agent" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".cursor/cli-config.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    let raw = val["reasoningEffort"].as_str().or_else(|| val["effort"].as_str());
                    if let Some(eff) = raw.and_then(normalize_effort_str) {
                        return Some(eff);
                    }
                }
            }
        }
        "grok" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".grok/config.toml"))
                    && let Ok(val) = toml::from_str::<toml::Value>(&text)
                {
                    let raw = val.get("reasoning_effort").or_else(|| val.get("effort")).and_then(toml::Value::as_str);
                    if let Some(eff) = raw.and_then(normalize_effort_str) {
                        return Some(eff);
                    }
                }
            }
        }
        "zcode" | "glm" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".zcode/v2/provider_config.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    let raw = val["config"]["defaultModelSelection"]["reasoningEffort"]
                        .as_str()
                        .or_else(|| val["config"]["defaultModelSelection"]["thought"].as_str())
                        .or_else(|| val["config"]["defaultModelSelection"]["thinking"].as_str());
                    if let Some(eff) = raw.and_then(normalize_effort_str) {
                        return Some(eff);
                    }
                }
            }
        }
        _ => {}
    }
    None
}

fn lookup_pair_sub_main_labels<'a>(
    st: &'a State,
    labels: &BTreeMap<String, String>,
) -> Option<&'a BTreeMap<String, String>> {
    if labels.get("pair.role").map(String::as_str) != Some("sub") {
        return None;
    }
    let main_raw = labels.get("pair.main")?.trim();
    let local_main = main_raw.rsplit('/').next().unwrap_or(main_raw);
    if let Some(aid) = crate::agents::parse_id(local_main) {
        return st.reg.agents.get(&aid).map(|a| &a.labels);
    }
    if let Some(tid) = crate::terminals::parse_id(local_main) {
        return st.pty_reg.terminals.get(&tid).map(|t| &t.labels);
    }
    None
}

pub(super) fn resolve_acp_session_meta(
    core: &Core,
    st: &State,
    a: &Agent,
    custom_agents: &BTreeMap<String, Vec<String>>,
) -> ResolvedSessionMeta {
    let tmpl = a.template.as_deref().and_then(|name| crate::templates::load(&core.paths, name).ok().flatten());
    let custom_argv = a.agent.as_deref().and_then(|k| custom_agents.get(k));
    let pair_main_labels = lookup_pair_sub_main_labels(st, &a.labels);
    let drove_worker = core.drove.store.find_worker_by_h2_agent(&a.address);

    let unwrapped_argv = crate::pty_adapters::unwrap_shell_cli_argv(&a.argv);
    let agent_type = a
        .agent
        .as_deref()
        .and_then(crate::providers::canonical_agent_key)
        .map(String::from)
        .or_else(|| custom_argv.and_then(|argv| resolve_type_from_tokens(argv.iter().map(String::as_str))))
        .or_else(|| {
            tmpl.as_ref().and_then(|t| {
                t.agent
                    .as_deref()
                    .and_then(crate::providers::canonical_agent_key)
                    .map(String::from)
                    .or_else(|| resolve_type_from_tokens(t.command.split_whitespace()))
            })
        })
        .or_else(|| resolve_type_from_tokens(unwrapped_argv.iter().map(String::as_str)))
        .or_else(|| resolve_type_from_tokens(a.argv.iter().map(String::as_str)))
        .or_else(|| a.status.as_ref().and_then(|s| crate::providers::canonical_agent_key(&s.app)).map(String::from))
        .or_else(|| a.agent_info.as_deref().and_then(resolve_type_from_agent_info))
        .or_else(|| {
            pair_main_labels
                .and_then(|l| l.get("pair.agent"))
                .and_then(|s| crate::providers::canonical_agent_key(s))
                .map(String::from)
        })
        .or_else(|| {
            drove_worker.as_ref().and_then(|w| crate::providers::canonical_agent_key(&w.agent)).map(String::from)
        })
        .or_else(|| {
            // Preserve explicit user-defined `[agents]` key from `config.toml` when configured.
            a.agent
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty() && custom_agents.contains_key(*k))
                .map(String::from)
        });

    let (opt_model, opt_effort) = resolve_from_config_options(&a.config_options);
    let override_model = a.config_overrides.get("model").and_then(Value::as_str).and_then(normalize_model_value);
    let override_effort = ["reasoning_effort", "thought_level", "thought", "effort", "thinking", "reasoning"]
        .into_iter()
        .find_map(|k| a.config_overrides.get(k).and_then(normalize_effort_value));
    let (argv_model, argv_effort) = extract_cli_model_and_effort(&a.argv);
    let (custom_model, custom_effort) =
        custom_argv.map(|argv| extract_cli_model_and_effort(argv)).unwrap_or((None, None));
    let (env_model, env_effort) = resolve_env_model_and_effort(&a.restart_env);
    let homes = resolve_provider_homes(&core.paths.config, &a.restart_env);

    let model = opt_model
        .or(override_model)
        .or_else(|| a.model.as_deref().and_then(normalize_model_value))
        .or(argv_model)
        .or(custom_model)
        .or(env_model)
        .or_else(|| tmpl.as_ref().and_then(|t| t.model.as_deref()).and_then(normalize_model_value))
        .or_else(|| pair_main_labels.and_then(|l| l.get("pair.model")).and_then(|m| normalize_model_value(m)))
        .or_else(|| drove_worker.as_ref().and_then(|w| w.model.as_deref()).and_then(normalize_model_value))
        .or_else(|| agent_type.as_deref().and_then(|at| discover_local_model_in_homes(at, &homes)));

    let embedded_effort = a
        .model
        .as_deref()
        .and_then(|m| {
            crate::acp::split_model_variant_for_options(m, &a.config_options)
                .effort
                .and_then(|e| normalize_effort_str(&e))
                .or_else(|| extract_embedded_effort_from_model_str(m))
        })
        .or_else(|| model.as_deref().and_then(extract_embedded_effort_from_model_str));

    let effort = opt_effort
        .or(override_effort)
        .or(argv_effort)
        .or(custom_effort)
        .or(embedded_effort)
        .or(env_effort)
        .or_else(|| pair_main_labels.and_then(|l| l.get("pair.effort")).and_then(|e| normalize_effort_str(e)))
        .or_else(|| drove_worker.as_ref().and_then(|w| w.effort.map(|e| e.as_str().to_string())))
        .or_else(|| agent_type.as_deref().and_then(|at| discover_local_effort_in_homes(at, &homes)));

    ResolvedSessionMeta { agent_type, model, effort, cwd: non_empty_cwd(Some(&a.cwd)) }
}

pub(super) fn resolve_pty_session_meta(
    core: &Core,
    st: &State,
    t: &Terminal,
    custom_agents: &BTreeMap<String, Vec<String>>,
) -> ResolvedSessionMeta {
    let tc = st.checkpoints.get(&t.address);
    let (detected_cli, detected_sid) = crate::cli_sessions::detect_terminal_cli_agent(t, tc);
    let tmpl = t.template.as_deref().and_then(|name| crate::templates::load(&core.paths, name).ok().flatten());
    let pair_main_labels = lookup_pair_sub_main_labels(st, &t.labels);

    let mut agent_type = detected_cli
        .or_else(|| {
            t.saved_cli.as_ref().and_then(|sc| resolve_type_from_tokens(sc.cli_argv.iter().map(String::as_str)))
        })
        .or_else(|| {
            tmpl.as_ref().and_then(|tm| {
                tm.agent
                    .as_deref()
                    .and_then(crate::providers::canonical_agent_key)
                    .map(String::from)
                    .or_else(|| resolve_type_from_tokens(tm.command.split_whitespace()))
            })
        })
        .or_else(|| {
            pair_main_labels
                .and_then(|l| l.get("pair.agent"))
                .and_then(|s| crate::providers::canonical_agent_key(s))
                .map(String::from)
        })
        .or_else(|| {
            let unwrapped = crate::pty_adapters::unwrap_shell_cli_argv(&t.argv);
            unwrapped
                .first()
                .map(String::as_str)
                .map(str::trim)
                .filter(|k| !k.is_empty() && custom_agents.contains_key(*k))
                .map(String::from)
        });

    let transcript_meta = load_bound_pty_session_meta(t, tc, agent_type.as_deref(), detected_sid.as_deref());
    if agent_type.is_none()
        && let Some(prov) = transcript_meta.as_ref().and_then(|m| m.provider.as_deref())
        && let Some(k) = crate::providers::canonical_agent_key(prov)
    {
        agent_type = Some(k.to_string());
    }

    let (fg_model, fg_effort) = t
        .foreground
        .as_ref()
        .filter(|fg| crate::foreground::is_cli_foreground(fg))
        .map(|fg| extract_cli_model_and_effort(&fg.argv))
        .unwrap_or((None, None));
    let (saved_model, saved_effort) =
        t.saved_cli.as_ref().map(|sc| extract_cli_model_and_effort(&sc.cli_argv)).unwrap_or((None, None));
    let (argv_model, argv_effort) = extract_cli_model_and_effort(&t.argv);
    let (env_model, env_effort) = resolve_env_model_and_effort(&t.restart_env);
    let homes = resolve_provider_homes(&core.paths.config, &t.restart_env);

    let model = transcript_meta
        .as_ref()
        .and_then(|m| m.model.as_deref())
        .and_then(normalize_model_value)
        .or(fg_model)
        .or(saved_model)
        .or(argv_model)
        .or(env_model)
        .or_else(|| tmpl.as_ref().and_then(|tm| tm.model.as_deref()).and_then(normalize_model_value))
        .or_else(|| pair_main_labels.and_then(|l| l.get("pair.model")).and_then(|m| normalize_model_value(m)))
        .or_else(|| agent_type.as_deref().and_then(|at| discover_local_model_in_homes(at, &homes)));

    let effort = transcript_meta
        .as_ref()
        .and_then(|m| m.reasoning_effort.as_deref())
        .and_then(normalize_effort_str)
        .or(fg_effort)
        .or(saved_effort)
        .or(argv_effort)
        .or_else(|| model.as_deref().and_then(extract_embedded_effort_from_model_str))
        .or(env_effort)
        .or_else(|| pair_main_labels.and_then(|l| l.get("pair.effort")).and_then(|e| normalize_effort_str(e)))
        .or_else(|| agent_type.as_deref().and_then(|at| discover_local_effort_in_homes(at, &homes)));

    let cwd = [
        t.foreground.as_ref().map(|f| f.cwd.as_str()),
        t.reported_cwd.as_deref(),
        t.last_cwd.as_deref(),
        Some(t.cwd.as_str()),
    ]
    .into_iter()
    .find_map(non_empty_cwd);

    ResolvedSessionMeta { agent_type, model, effort, cwd }
}

fn load_bound_pty_session_meta(
    t: &Terminal,
    tc: Option<&crate::checkpoint::TargetCheckpoints>,
    agent_type: Option<&str>,
    pinned_sid: Option<&str>,
) -> Option<crate::api::ReadSessionMeta> {
    if let Some(tp) = tc
        .and_then(|c| c.cli_transcript_path.as_deref())
        .or_else(|| t.saved_cli.as_ref().and_then(|sc| sc.transcript_path.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let path = Path::new(tp);
        if path.is_file() {
            let hint = tc
                .and_then(|c| c.cli_kind.as_deref())
                .or_else(|| t.saved_cli.as_ref().map(|sc| sc.kind.as_str()))
                .or(agent_type);
            let (_, meta) = crate::pty_transcript::extract_transcript_from_path(path, hint);
            if meta.is_some() {
                return meta;
            }
        }
    }
    let sid = pinned_sid.map(str::trim).filter(|s| !s.is_empty())?;
    let mut snap = crate::pty_transcript::snapshot_from_terminal(t, None);
    if snap.agent_hint.is_none() {
        snap.agent_hint = agent_type.and_then(crate::providers::pty_transcript_hint).map(String::from);
    }
    snap.pinned_session_id = Some(sid.to_string());
    crate::pty_transcript::extract_transcript(&snap).1
}

pub(super) fn json_str_vec(val: Option<&Value>) -> Option<Vec<String>> {
    let arr = val?.as_array()?;
    Some(arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
}

pub(super) fn resolve_mirror_acp_session_meta(rec: &Value) -> ResolvedSessionMeta {
    let raw_argv = json_str_vec(rec.get("argv")).unwrap_or_default();
    let unwrapped_argv = crate::pty_adapters::unwrap_shell_cli_argv(&raw_argv);
    let agent_type = rec
        .get("agent")
        .and_then(Value::as_str)
        .and_then(crate::providers::canonical_agent_key)
        .map(String::from)
        .or_else(|| {
            rec.get("template")
                .and_then(Value::as_str)
                .and_then(crate::providers::canonical_agent_key)
                .map(String::from)
        })
        .or_else(|| resolve_type_from_tokens(unwrapped_argv.iter().map(String::as_str)))
        .or_else(|| resolve_type_from_tokens(raw_argv.iter().map(String::as_str)))
        .or_else(|| {
            rec.pointer("/status/app")
                .and_then(Value::as_str)
                .and_then(crate::providers::canonical_agent_key)
                .map(String::from)
        })
        .or_else(|| rec.get("agent_info").and_then(Value::as_str).and_then(resolve_type_from_agent_info));

    let config_options: Vec<AcpConfigOption> =
        rec.get("config_options").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    let (opt_model, opt_effort) = resolve_from_config_options(&config_options);
    let (argv_model, argv_effort) = extract_cli_model_and_effort(&raw_argv);
    let rec_model = rec.get("model").and_then(Value::as_str).and_then(normalize_model_value);
    let rec_effort = ["effort", "reasoning_effort", "thought_level", "thinking"]
        .into_iter()
        .find_map(|k| rec.get(k).and_then(normalize_effort_value));

    let model = opt_model.or(rec_model.clone()).or(argv_model);
    let embedded_effort = rec_model
        .as_deref()
        .and_then(|m| {
            crate::acp::split_model_variant_for_options(m, &config_options)
                .effort
                .and_then(|e| normalize_effort_str(&e))
                .or_else(|| extract_embedded_effort_from_model_str(m))
        })
        .or_else(|| model.as_deref().and_then(extract_embedded_effort_from_model_str));
    let effort = opt_effort.or(rec_effort).or(argv_effort).or(embedded_effort);

    ResolvedSessionMeta { agent_type, model, effort, cwd: non_empty_cwd(rec.get("cwd").and_then(Value::as_str)) }
}

pub(super) fn resolve_mirror_pty_session_meta(rec: &Value, raw_argv: &[String]) -> ResolvedSessionMeta {
    let fg_argv = json_str_vec(rec.pointer("/foreground/argv")).unwrap_or_default();
    let saved_argv = json_str_vec(rec.pointer("/saved_cli/cli_argv")).unwrap_or_default();
    let unwrapped_fg = crate::pty_adapters::unwrap_shell_cli_argv(&fg_argv);
    let unwrapped_raw = crate::pty_adapters::unwrap_shell_cli_argv(raw_argv);

    // The sender may have already resolved a first-party type; trust it first.
    let agent_type = rec
        .get("agent_type")
        .and_then(Value::as_str)
        .and_then(crate::providers::canonical_agent_key)
        .map(String::from)
        .or_else(|| {
            resolve_type_from_tokens(
                unwrapped_fg.iter().map(String::as_str).chain(rec.pointer("/foreground/name").and_then(Value::as_str)),
            )
        })
        .or_else(|| {
            rec.pointer("/status/app")
                .and_then(Value::as_str)
                .and_then(crate::providers::canonical_agent_key)
                .map(String::from)
        })
        .or_else(|| {
            rec.pointer("/saved_cli/kind")
                .and_then(Value::as_str)
                .and_then(crate::providers::canonical_agent_key)
                .map(String::from)
        })
        .or_else(|| resolve_type_from_tokens(saved_argv.iter().map(String::as_str)))
        .or_else(|| resolve_type_from_tokens(unwrapped_raw.iter().map(String::as_str)))
        .or_else(|| {
            rec.get("template")
                .and_then(Value::as_str)
                .and_then(crate::providers::canonical_agent_key)
                .map(String::from)
        });

    let (fg_model, fg_effort) = if !fg_argv.is_empty() { extract_cli_model_and_effort(&fg_argv) } else { (None, None) };
    let (saved_model, saved_effort) =
        if !saved_argv.is_empty() { extract_cli_model_and_effort(&saved_argv) } else { (None, None) };
    let (argv_model, argv_effort) = extract_cli_model_and_effort(raw_argv);

    let model = rec
        .get("model")
        .and_then(Value::as_str)
        .and_then(normalize_model_value)
        .or(fg_model)
        .or(saved_model)
        .or(argv_model);
    let effort = ["effort", "reasoning_effort", "thought_level", "thinking"]
        .into_iter()
        .find_map(|k| rec.get(k).and_then(normalize_effort_value))
        .or(fg_effort)
        .or(saved_effort)
        .or(argv_effort)
        .or_else(|| model.as_deref().and_then(extract_embedded_effort_from_model_str));

    let cwd = [
        rec.pointer("/foreground/cwd").and_then(Value::as_str),
        rec.get("reported_cwd").and_then(Value::as_str),
        rec.get("last_cwd").and_then(Value::as_str),
        rec.get("cwd").and_then(Value::as_str),
    ]
    .into_iter()
    .find_map(non_empty_cwd);

    ResolvedSessionMeta { agent_type, model, effort, cwd }
}

/// Merges `session_meta` returned by an `agent.read` RPC response (`{ provider, model, reasoning_effort }`)
/// into `meta`, preferring live transcript model/effort when present. A top-level (or
/// `session_meta`) `cwd` fills a missing working directory without overriding a live one.
pub(super) fn merge_rpc_session_meta(meta: &mut ResolvedSessionMeta, rpc_val: &Value) {
    let Some(sm) = rpc_val.get("session_meta").filter(|v| v.is_object()) else {
        if meta.cwd.is_none() {
            meta.cwd = non_empty_cwd(rpc_val.get("cwd").and_then(Value::as_str));
        }
        return;
    };
    if meta.agent_type.is_none()
        && let Some(prov) = sm.get("provider").and_then(Value::as_str).and_then(crate::providers::canonical_agent_key)
    {
        meta.agent_type = Some(prov.to_string());
    }
    if let Some(m) = sm.get("model").and_then(Value::as_str).and_then(normalize_model_value) {
        meta.model = Some(m);
    }
    if let Some(eff) = sm.get("reasoning_effort").or_else(|| sm.get("effort")).and_then(normalize_effort_value) {
        meta.effort = Some(eff);
    } else if meta.effort.is_none() {
        meta.effort = meta.model.as_deref().and_then(extract_embedded_effort_from_model_str);
    }
    if meta.cwd.is_none() {
        meta.cwd = non_empty_cwd(rpc_val.get("cwd").and_then(Value::as_str))
            .or_else(|| non_empty_cwd(sm.get("cwd").and_then(Value::as_str)));
    }
}

pub(super) fn merge_cached_session_meta(meta: &mut ResolvedSessionMeta, cached: Option<&ResolvedSessionMeta>) {
    let Some(c) = cached else { return };
    if meta.agent_type.is_none() {
        meta.agent_type = c.agent_type.clone();
    }
    if meta.model.is_none() {
        meta.model = c.model.clone();
    }
    if meta.effort.is_none() {
        meta.effort =
            c.effort.clone().or_else(|| meta.model.as_deref().and_then(extract_embedded_effort_from_model_str));
    }
    if meta.cwd.is_none() {
        meta.cwd = c.cwd.clone();
    }
}

pub(crate) fn discover_home_model_and_effort(agent_id: &str, home: &Path) -> (Option<String>, Option<String>) {
    let homes = [home.to_path_buf()];
    let model = discover_local_model_in_homes(agent_id, &homes);
    let effort = discover_local_effort_in_homes(agent_id, &homes)
        .or_else(|| model.as_deref().and_then(extract_embedded_effort_from_model_str));
    (model, effort)
}
