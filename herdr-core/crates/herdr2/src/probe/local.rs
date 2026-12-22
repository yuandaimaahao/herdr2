//! Local on-disk model catalog discovery for installed CLI agents.

use super::acp::env_ignore_case;
use super::cli::{merge_model_lists, push_unique};
use super::models::{LocalModelDiscovery, discover_cursor_local_models, discover_grok_local_models};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn user_home_dirs(env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut homes = Vec::new();
    let candidates = if cfg!(windows) {
        [
            env_ignore_case(env, "USERPROFILE").map(String::from),
            env_ignore_case(env, "HOME").map(String::from),
            std::env::var("USERPROFILE").ok(),
            std::env::var("HOME").ok(),
        ]
    } else {
        [
            env_ignore_case(env, "HOME").map(String::from),
            env_ignore_case(env, "USERPROFILE").map(String::from),
            std::env::var("HOME").ok(),
            std::env::var("USERPROFILE").ok(),
        ]
    };
    for val in candidates.into_iter().flatten() {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            let pb = PathBuf::from(trimmed);
            if !homes.contains(&pb) {
                homes.push(pb);
            }
        }
    }
    homes
}

fn collect_catalog_models(path: &Path, dest: &mut Vec<String>) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    if let Some(arr) = val.as_array() {
        for entry in arr {
            if let Some(id) = entry.as_str().or_else(|| entry["id"].as_str()) {
                push_unique(dest, id);
            }
        }
        return;
    }
    for key in ["models", "availableModels"] {
        if let Some(arr) = val[key].as_array() {
            for entry in arr {
                if let Some(id) = entry.as_str().or_else(|| entry["id"].as_str()).or_else(|| entry["slug"].as_str()) {
                    push_unique(dest, id);
                }
            }
        }
    }
}

pub fn normalize_agy_model_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.contains([' ', '(', ')']) {
        return Some(trimmed.to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "orchestrator (carbon)" {
        return Some("gemini-pro-orchestrator".into());
    }
    if lower == "orchestrator (argon)" {
        return Some("gemini-pro-orchestrator-argon".into());
    }
    let replaced = lower.replace("5.5", "5-5");
    let mut slug = String::with_capacity(replaced.len());
    let mut prev_dash = false;
    for ch in replaced.chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' {
            slug.push(ch);
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let cleaned = slug.trim_end_matches('-').to_string();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn push_semicolon_cap_models(raw: &str, dest: &mut Vec<String>) {
    for part in raw.split(';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let model = trimmed.split('=').next().unwrap_or("").trim();
        if !model.is_empty() {
            push_unique(dest, model);
        }
    }
}

fn expand_tilde_in_homes(raw: &str, homes: &[PathBuf]) -> PathBuf {
    match homes.first() {
        Some(home) => herdr_proto::paths::expand_user_path(raw, home),
        None => PathBuf::from(raw.trim()),
    }
}

fn collect_pi_agent_dir_models(agent_dir: &Path, models: &mut Vec<String>, default_model: &mut Option<String>) {
    if let Ok(text) = std::fs::read_to_string(agent_dir.join("settings.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&text)
    {
        let prov = val["defaultProvider"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let dm = val["defaultModel"].as_str().map(str::trim).filter(|s| !s.is_empty());
        if let Some(m) = dm {
            let qualified = if m.contains('/') {
                m.to_string()
            } else if let Some(p) = prov {
                format!("{p}/{m}")
            } else {
                m.to_string()
            };
            default_model.get_or_insert_with(|| qualified.clone());
            push_unique(models, &qualified);
        }
        if let Some(arr) = val["enabledModels"].as_array() {
            for item in arr {
                if let Some(m) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                    && !m.contains(['*', '?', '[', '{'])
                {
                    push_unique(models, m);
                }
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(agent_dir.join("models.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&text)
        && let Some(providers) = val["providers"].as_object()
    {
        for (pname, pval) in providers {
            let pname = pname.trim();
            if pname.is_empty() {
                continue;
            }
            if let Some(arr) = pval["models"].as_array() {
                for entry in arr {
                    if let Some(mid) =
                        entry["id"].as_str().or_else(|| entry.as_str()).map(str::trim).filter(|s| !s.is_empty())
                    {
                        let qualified = if mid.contains('/') { mid.to_string() } else { format!("{pname}/{mid}") };
                        push_unique(models, &qualified);
                    }
                }
            } else if let Some(obj) = pval["models"].as_object() {
                for mkey in obj.keys() {
                    let mid = mkey.trim();
                    if !mid.is_empty() {
                        let qualified = if mid.contains('/') { mid.to_string() } else { format!("{pname}/{mid}") };
                        push_unique(models, &qualified);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) fn discover_local_models(
    agent_id: &str,
    installed: bool,
    env: &BTreeMap<String, String>,
) -> (Vec<String>, Option<String>) {
    let found = discover_local_catalog(agent_id, installed, env, None);
    (found.models, found.default_model)
}

pub(super) fn discover_local_catalog(
    agent_id: &str,
    installed: bool,
    env: &BTreeMap<String, String>,
    exe_path: Option<&str>,
) -> LocalModelDiscovery {
    let homes = user_home_dirs(env);
    if matches!(agent_id, "cursor" | "cursor-agent") {
        return discover_cursor_local_models(&homes, exe_path);
    }
    if agent_id == "grok" {
        return discover_grok_local_models(&homes);
    }
    if agent_id == "pi"
        && let Some(custom_dir) = env_ignore_case(env, "PI_CODING_AGENT_DIR")
            .map(String::from)
            .or_else(|| std::env::var("PI_CODING_AGENT_DIR").ok().filter(|s| !s.trim().is_empty()))
    {
        let mut models = Vec::new();
        let mut default_model = None;
        collect_pi_agent_dir_models(&expand_tilde_in_homes(&custom_dir, &homes), &mut models, &mut default_model);
        let (home_models, home_default) = discover_local_models_in_homes(agent_id, installed, &homes);
        let merged = merge_model_lists(&[models, home_models]);
        let dm = default_model.or(home_default).or_else(|| merged.first().cloned());
        return LocalModelDiscovery { models: merged, default_model: dm, model_efforts: BTreeMap::new() };
    }
    let (models, default_model) = discover_local_models_in_homes(agent_id, installed, &homes);
    LocalModelDiscovery { models, default_model, model_efforts: BTreeMap::new() }
}

pub(super) fn discover_local_models_in_homes(
    agent_id: &str,
    _installed: bool,
    homes: &[PathBuf],
) -> (Vec<String>, Option<String>) {
    let mut models = Vec::new();
    let mut default_model: Option<String> = None;

    match agent_id {
        "claude" => {
            for home in homes {
                collect_catalog_models(&home.join(".orca-claude/agent-model-catalog.json"), &mut models);
                collect_catalog_models(&home.join(".orca/agent-model-catalog.json"), &mut models);
                if let Ok(text) = std::fs::read_to_string(home.join(".cache/claude-magpie/picker-settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    if let Some(m) = val["env"]["ANTHROPIC_MODEL"].as_str().filter(|s| !s.is_empty()) {
                        default_model.get_or_insert_with(|| m.to_string());
                        push_unique(&mut models, m);
                    }
                    for key in [
                        "ANTHROPIC_DEFAULT_OPUS_MODEL",
                        "ANTHROPIC_DEFAULT_SONNET_MODEL",
                        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                        "ANTHROPIC_DEFAULT_FABLE_MODEL",
                        "ANTHROPIC_SMALL_FAST_MODEL",
                    ] {
                        if let Some(m) = val["env"][key].as_str().filter(|s| !s.is_empty()) {
                            push_unique(&mut models, m);
                        }
                    }
                    if let Some(caps) = val["env"]["CLAUDE_CODE_MODEL_CAPABILITIES"].as_str() {
                        push_semicolon_cap_models(caps, &mut models);
                    }
                    if let Some(arr) = val["modelPicker"]["options"].as_array() {
                        for entry in arr {
                            if let Some(id) = entry["model"]
                                .as_str()
                                .or_else(|| entry["id"].as_str())
                                .or_else(|| entry["value"].as_str())
                                .or_else(|| entry.as_str())
                            {
                                push_unique(&mut models, id);
                            }
                        }
                    }
                    if let Some(arr) = val["availableModels"].as_array() {
                        for entry in arr {
                            if let Some(id) =
                                entry.as_str().or_else(|| entry["id"].as_str()).or_else(|| entry["model"].as_str())
                            {
                                push_unique(&mut models, id);
                            }
                        }
                    }
                }
                if let Ok(text) = std::fs::read_to_string(home.join(".cache/claude-magpie/capabilities")) {
                    push_semicolon_cap_models(&text, &mut models);
                }
                if let Ok(text) = std::fs::read_to_string(home.join(".claude/settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    if let Some(m) = val["model"]
                        .as_str()
                        .or_else(|| val["env"]["ANTHROPIC_MODEL"].as_str())
                        .filter(|s| !s.is_empty())
                    {
                        default_model.get_or_insert_with(|| m.to_string());
                        push_unique(&mut models, m);
                    }
                    for key in [
                        "ANTHROPIC_DEFAULT_OPUS_MODEL",
                        "ANTHROPIC_DEFAULT_SONNET_MODEL",
                        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                        "ANTHROPIC_DEFAULT_FABLE_MODEL",
                        "ANTHROPIC_SMALL_FAST_MODEL",
                    ] {
                        if let Some(m) = val["env"][key].as_str().filter(|s| !s.is_empty()) {
                            push_unique(&mut models, m);
                        }
                    }
                    if let Some(caps) = val["env"]["CLAUDE_CODE_MODEL_CAPABILITIES"].as_str() {
                        push_semicolon_cap_models(caps, &mut models);
                    }
                    if let Some(arr) = val["availableModels"].as_array() {
                        for entry in arr {
                            if let Some(id) =
                                entry.as_str().or_else(|| entry["id"].as_str()).or_else(|| entry["model"].as_str())
                            {
                                push_unique(&mut models, id);
                            }
                        }
                    }
                }
            }
            for curated in [
                "default",
                "opus",
                "sonnet",
                "haiku",
                "opusplan",
                "opus[1m]",
                "sonnet[1m]",
                "claude-opus-4-7",
                "claude-opus-4-7[1m]",
                "claude-opus-4-6",
                "claude-opus-4-6[1m]",
                "claude-sonnet-4-6",
                "claude-sonnet-4-6[1m]",
                "claude-sonnet-4-5",
                "claude-haiku-4-5",
            ] {
                push_unique(&mut models, curated);
            }
        }
        "codex" => {
            for home in homes {
                collect_catalog_models(&home.join(".orca-codex/agent-model-catalog.json"), &mut models);
                if let Ok(text) = std::fs::read_to_string(home.join(".codex/models_cache.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(arr) = val["models"].as_array()
                {
                    for entry in arr {
                        if let Some(id) = entry["slug"].as_str().or_else(|| entry["id"].as_str()) {
                            push_unique(&mut models, id);
                        }
                    }
                }
                if let Ok(text) = std::fs::read_to_string(home.join(".codex/config.toml"))
                    && let Ok(val) = toml::from_str::<toml::Value>(&text)
                    && let Some(m) = val.get("model").and_then(toml::Value::as_str).filter(|s| !s.is_empty())
                {
                    default_model.get_or_insert_with(|| m.to_string());
                    push_unique(&mut models, m);
                }
            }
            for curated in ["gpt-5.4", "gpt-5.3-codex", "gpt-5.2-codex", "o3"] {
                push_unique(&mut models, curated);
            }
        }
        "agy" | "antigravity" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".gemini/antigravity-cli/settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(raw_m) =
                        val["model"].as_str().or_else(|| val["model"]["name"].as_str()).filter(|s| !s.is_empty())
                    && let Some(norm) = normalize_agy_model_id(raw_m)
                {
                    default_model.get_or_insert_with(|| norm.clone());
                    push_unique(&mut models, &norm);
                }
            }
            for curated in [
                "gemini-4-carbon-high",
                "gemini-4-carbon-medium",
                "gemini-4-carbon-low",
                "gemini-4-argon-high",
                "gemini-4-argon-medium",
                "gemini-4-argon-low",
                "gemini-4-hydrogen-xhigh",
                "gemini-4-hydrogen-high",
                "gemini-4-hydrogen-medium",
                "gemini-4-hydrogen-low",
                "gemini-pro-orchestrator",
                "gemini-pro-orchestrator-argon",
                "gemini-3.8-flash-high",
                "gemini-3.8-flash-medium",
                "gemini-3.8-flash-low",
                "claude-opus-5-5-high",
                "claude-opus-5-5-medium",
                "claude-opus-5-5-low",
                "claude-sonnet-5-5-high",
                "claude-sonnet-5-5-medium",
                "claude-sonnet-5-5-low",
                "gpt-oss-120b-medium",
            ] {
                push_unique(&mut models, curated);
            }
        }
        "cursor" | "cursor-agent" => {
            let found = discover_cursor_local_models(homes, None);
            models = found.models;
            default_model = found.default_model;
        }
        "grok" => {
            let found = discover_grok_local_models(homes);
            models = found.models;
            default_model = found.default_model;
        }
        "opencode" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".config/opencode/opencode.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    if let Some(m) = val["model"].as_str().filter(|s| !s.is_empty()) {
                        default_model.get_or_insert_with(|| m.to_string());
                        push_unique(&mut models, m);
                    }
                    if let Some(providers) = val["provider"].as_object() {
                        for (pname, pval) in providers {
                            if let Some(pmodels) = pval["models"].as_object() {
                                for mkey in pmodels.keys() {
                                    push_unique(&mut models, &format!("{pname}/{mkey}"));
                                }
                            }
                        }
                    }
                }
            }
        }
        "pi" => {
            for home in homes {
                collect_pi_agent_dir_models(&home.join(".pi/agent"), &mut models, &mut default_model);
            }
        }
        "kimi" => {
            for home in homes {
                for rel in [".kimi/config.toml", ".kimi-code/config.toml"] {
                    if let Ok(text) = std::fs::read_to_string(home.join(rel))
                        && let Ok(val) = toml::from_str::<toml::Value>(&text)
                    {
                        if let Some(m) =
                            val.get("default_model").and_then(toml::Value::as_str).filter(|s| !s.is_empty())
                        {
                            default_model.get_or_insert_with(|| m.to_string());
                            push_unique(&mut models, m);
                        }
                        if let Some(tbl) = val.get("models").and_then(toml::Value::as_table) {
                            for k in tbl.keys() {
                                push_unique(&mut models, k);
                            }
                        }
                    }
                }
            }
            for curated in ["kimi-k2.5", "kimi-for-coding"] {
                push_unique(&mut models, curated);
            }
        }
        "qwen" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".qwen/settings.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && let Some(m) = val["model"].as_str().filter(|s| !s.is_empty())
                {
                    default_model.get_or_insert_with(|| m.to_string());
                    push_unique(&mut models, m);
                }
            }
            for curated in ["qwen3-coder-plus", "qwen-max"] {
                push_unique(&mut models, curated);
            }
        }
        "dsh" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".config/dsh/config.toml"))
                    && let Ok(val) = toml::from_str::<toml::Value>(&text)
                    && let Some(m) = val.get("model").and_then(toml::Value::as_str).filter(|s| !s.is_empty())
                {
                    default_model.get_or_insert_with(|| m.to_string());
                    push_unique(&mut models, m);
                }
            }
            for curated in ["deepseek-chat", "deepseek-reasoner"] {
                push_unique(&mut models, curated);
            }
        }
        "zcode" | "glm" => {
            for home in homes {
                if let Ok(text) = std::fs::read_to_string(home.join(".zcode/v2/provider_config.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    let cfg = &val["config"];
                    if let Some(dm) = cfg["defaultModelSelection"]["modelId"].as_str().filter(|s| !s.is_empty()) {
                        default_model.get_or_insert_with(|| dm.to_string());
                        push_unique(&mut models, dm);
                    }
                    if let Some(rules) = cfg["providerConfigRules"]["providerRules"].as_array() {
                        for rule in rules {
                            for field in ["modelOrder", "personalModelIds", "builtinModelIds"] {
                                if let Some(arr) = rule["config"][field].as_array() {
                                    for item in arr {
                                        if let Some(m) = item.as_str().filter(|s| !s.is_empty()) {
                                            push_unique(&mut models, m);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    for key in ["providerModelRules", "manualProviderModelRules"] {
                        if let Some(arr) = cfg["modelConfigRules"][key].as_array() {
                            for rule in arr {
                                if rule["config"]["enabled"].as_bool() == Some(false) {
                                    continue;
                                }
                                if let Some(m) = rule["modelId"].as_str().filter(|s| !s.is_empty()) {
                                    push_unique(&mut models, m);
                                }
                            }
                        }
                    }
                }
                if let Ok(text) =
                    std::fs::read_to_string(home.join(".zcode/runtime/current/agent/provider/zcode-builtin.json"))
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                {
                    let cfg = &val["config"];
                    if let Some(rules) = cfg["providerConfigRules"]["providerRules"].as_array() {
                        for rule in rules {
                            if rule["providerId"].as_str() == Some("account:bigmodel-individual-coding-plan")
                                && let Some(arr) = rule["config"]["builtinModelIds"].as_array()
                            {
                                for item in arr {
                                    if let Some(m) = item.as_str().filter(|s| !s.is_empty()) {
                                        push_unique(&mut models, m);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(arr) = cfg["modelConfigRules"]["builtinProviderModelRules"].as_array() {
                        for rule in arr {
                            if rule["providerId"].as_str() == Some("account:bigmodel-individual-coding-plan")
                                && rule["config"]["enabled"].as_bool() != Some(false)
                                && let Some(m) = rule["modelId"].as_str().filter(|s| !s.is_empty())
                            {
                                push_unique(&mut models, m);
                            }
                        }
                    }
                }
            }
            for curated in ["GLM-5.4", "GLM-5.3", "GLM-5.3-Flash", "GLM-5.2", "GLM-5-Turbo"] {
                push_unique(&mut models, curated);
            }
        }
        _ => {}
    }

    if default_model.is_none() {
        default_model = models.first().cloned();
    }
    (models, default_model)
}
