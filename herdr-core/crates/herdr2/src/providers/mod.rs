//! Unified registry of coding CLI and ACP agent providers: canonical keys, aliases,
//! executable/shim stem & path heuristics, display names, Pair capability, and transcript mapping.

/// Metadata for a known coding CLI or ACP agent provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderSpec {
    pub key: &'static str,
    pub display_name: &'static str,
    pub aliases: &'static [&'static str],
    pub supports_pair: bool,
    pub transcript_provider: Option<&'static str>,
}

pub const PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        key: "claude",
        display_name: "Claude Code",
        aliases: &["claude", "claude-code", "claude code", "claude-agent-acp", "claude-code-acp"],
        supports_pair: true,
        transcript_provider: Some("claude"),
    },
    ProviderSpec {
        key: "codex",
        display_name: "Codex",
        aliases: &["codex", "codex-acp", "codex-cli"],
        supports_pair: true,
        transcript_provider: Some("codex"),
    },
    ProviderSpec {
        key: "agy",
        display_name: "Antigravity",
        aliases: &["agy", "antigravity", "antigravity-cli", "agy-cli"],
        supports_pair: true,
        transcript_provider: Some("agy"),
    },
    ProviderSpec {
        key: "cursor",
        display_name: "Cursor",
        aliases: &["cursor", "cursor-agent", "cursor agent"],
        supports_pair: false,
        transcript_provider: Some("cursor"),
    },
    ProviderSpec {
        key: "grok",
        display_name: "Grok",
        aliases: &["grok", "grok-cli", "grok-build"],
        supports_pair: false,
        transcript_provider: Some("grok"),
    },
    ProviderSpec {
        key: "zcode",
        display_name: "ZCode",
        aliases: &["zcode", "zcode-cli", "zcode-acp-server"],
        supports_pair: true,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "dsh",
        display_name: "DSH",
        aliases: &["dsh", "dsh-tui", "dst", "deepseek harness"],
        supports_pair: true,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "opencode",
        display_name: "OpenCode",
        aliases: &["opencode", "opencode-ai"],
        supports_pair: false,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "qwen",
        display_name: "Qwen Code",
        aliases: &["qwen", "qwen-code", "qwen code"],
        supports_pair: false,
        transcript_provider: Some("qwen"),
    },
    ProviderSpec {
        key: "gemini",
        display_name: "Gemini CLI",
        aliases: &["gemini", "gemini-cli", "gemini cli"],
        supports_pair: false,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "pi",
        display_name: "Pi",
        aliases: &["pi", "pi-acp"],
        supports_pair: false,
        transcript_provider: Some("pi"),
    },
    ProviderSpec {
        key: "omp",
        display_name: "oh-my-pi",
        aliases: &["omp", "oh-my-pi"],
        supports_pair: false,
        transcript_provider: Some("pi"),
    },
    ProviderSpec {
        key: "hermes",
        display_name: "Hermes",
        aliases: &["hermes", "hermes-acp", "hermes-agent"],
        supports_pair: false,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "kimi",
        display_name: "Kimi",
        aliases: &["kimi", "kimi-code", "kimi-cli", "kimicodecli"],
        supports_pair: false,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "copilot",
        display_name: "GitHub Copilot",
        aliases: &["copilot", "github-copilot"],
        supports_pair: false,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "qoder",
        display_name: "Qoder",
        aliases: &["qoder", "qodercli", "qoder-cli"],
        supports_pair: false,
        transcript_provider: Some("qoder"),
    },
    ProviderSpec {
        key: "qodercn",
        display_name: "Qoder CN",
        aliases: &["qodercn", "qoder-cn", "qoderclicn", "qoder-cli-cn", "qoder cn"],
        supports_pair: false,
        transcript_provider: Some("qodercn"),
    },
    ProviderSpec {
        key: "kiro",
        display_name: "Kiro",
        aliases: &["kiro", "kiro-cli"],
        supports_pair: false,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "amp",
        display_name: "Amp",
        aliases: &["amp"],
        supports_pair: false,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "crush",
        display_name: "Crush",
        aliases: &["crush"],
        supports_pair: false,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "trae",
        display_name: "TRAE CLI",
        aliases: &["trae", "traecli", "traex", "trae-cli"],
        supports_pair: false,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "glm",
        display_name: "GLM",
        aliases: &["glm", "glm-acp-agent"],
        supports_pair: false,
        transcript_provider: None,
    },
    ProviderSpec {
        key: "codebuddy",
        display_name: "CodeBuddy",
        aliases: &["codebuddy", "codebuddy-code", "cbc", "codebuddy-cli"],
        supports_pair: true,
        transcript_provider: Some("codebuddy"),
    },
];

const KNOWN_SHIM_EXTS: &[&str] = &[".exe", ".cmd", ".bat", ".ps1", ".js", ".mjs", ".cjs", ".ts", ".py", ".rb"];

/// Returns `true` when `raw` points inside a desktop GUI installation (such as `/opt/zcode/`)
/// that shares a binary name with a CLI tool but is not a terminal coding CLI.
pub fn is_excluded_desktop_app_path(raw: &str) -> bool {
    raw.replace('\\', "/").to_ascii_lowercase().contains("/opt/zcode/")
}

/// Normalizes an executable path or command token down to its lowercase stem without shim extensions.
pub fn normalized_executable_stem(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).to_ascii_lowercase();
    let no_ext = KNOWN_SHIM_EXTS.iter().find_map(|ext| base.strip_suffix(ext)).unwrap_or(&base);
    no_ext.strip_suffix(".real").unwrap_or(no_ext).to_string()
}

fn match_alias(lower_label: &str) -> Option<&'static ProviderSpec> {
    PROVIDERS.iter().find(|spec| spec.aliases.contains(&lower_label))
}

/// Resolves an agent alias, binary path, shim (`.exe`/`.cmd`/`.cjs`), or bundled runtime path to
/// its canonical provider spec.
pub fn provider_spec(raw: &str) -> Option<&'static ProviderSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || is_excluded_desktop_app_path(trimmed) {
        return None;
    }

    let stem = normalized_executable_stem(trimmed);
    if let Some(spec) = match_alias(&stem) {
        return Some(spec);
    }
    if stem.starts_with("qoderclicn-") {
        return match_alias("qodercn");
    }
    if stem.starts_with("qodercli-") {
        return match_alias("qoder");
    }

    if !trimmed.contains('/') && !trimmed.contains('\\') {
        return None;
    }

    let lower = trimmed.replace('\\', "/").to_ascii_lowercase();
    if lower.contains("/.qoder-cn/") || lower.contains("/qoderclicn/") {
        return match_alias("qodercn");
    }
    if lower.contains("/.qoder/") || lower.contains("/qodercli/") {
        return match_alias("qoder");
    }
    if lower.contains("/claude/versions/") || lower.contains("/claude-code/") {
        return match_alias("claude");
    }
    if lower.contains("/codex/")
        || lower.ends_with("/codex.js")
        || lower.ends_with("/codex.cjs")
        || lower.ends_with("/codex.mjs")
    {
        return match_alias("codex");
    }
    if lower.contains("/antigravity/") {
        return match_alias("agy");
    }
    if lower.ends_with("/zcode.cjs") {
        return match_alias("zcode");
    }
    if lower.contains("/dsh-tui/") || lower.ends_with("/dsh-tui.js") {
        return match_alias("dsh");
    }

    // Check bundled versioned runtime paths (`.../cursor-agent/versions/<ver>/index.js`)
    // and `node_modules` package layouts (`.../node_modules/@scope/<pkg>/bin/...`).
    let segs: Vec<&str> = lower.split('/').filter(|s| !s.is_empty()).collect();
    for i in (1..segs.len().saturating_sub(1)).rev() {
        if segs[i] == "versions"
            && segs.len().saturating_sub(i) <= 4
            && let Some(spec) = match_alias(segs[i - 1])
        {
            return Some(spec);
        }
    }
    if let Some(nm_idx) = segs.iter().rposition(|s| *s == "node_modules") {
        for seg in segs[nm_idx + 1..segs.len().saturating_sub(1)].iter().rev() {
            if seg.starts_with('@') {
                continue;
            }
            if let Some(spec) = match_alias(seg) {
                return Some(spec);
            }
        }
    }

    None
}

/// Resolves an agent identifier, alias, or executable path to its canonical agent key.
pub fn canonical_agent_key(raw: &str) -> Option<&'static str> {
    provider_spec(raw).map(|spec| spec.key)
}

/// Human-friendly display name for an agent key or alias.
pub fn agent_display_name(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("all") || trimmed == "*" {
        return "All CLI Agents";
    }
    provider_spec(trimmed).map_or("CLI Agent", |spec| spec.display_name)
}

/// Returns `true` when the agent/CLI supports Pair Mode pre-turn context injection hooks.
pub fn supports_pair(raw: &str) -> bool {
    provider_spec(raw).is_some_and(|spec| spec.supports_pair)
}

/// Maps an agent key, alias, or binary path to its structured transcript parser provider key, if any.
pub fn transcript_provider_key(raw: &str) -> Option<&'static str> {
    provider_spec(raw).and_then(|spec| spec.transcript_provider)
}

/// Resolves an exact label/title (without stripping `.py`/`.js` source file extensions) to a `pty_transcript` hint.
pub fn pty_transcript_label_hint(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let spec = match_alias(&lower)?;
    if let Some(tp) = spec.transcript_provider {
        Some(tp)
    } else if spec.key == "zcode" {
        Some("zcode")
    } else {
        None
    }
}

/// Resolves the terminal agent hint used by `pty_transcript` (transcript-capable providers plus `zcode`).
pub fn pty_transcript_hint(raw: &str) -> Option<&'static str> {
    let spec = provider_spec(raw)?;
    if let Some(tp) = spec.transcript_provider {
        Some(tp)
    } else if spec.key == "zcode" {
        Some("zcode")
    } else {
        None
    }
}

/// Resolves an IM preset or program name to a canonical IM preset key, preserving unknown custom names.
pub fn canonical_im_preset_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(key) = canonical_agent_key(trimmed) {
        return key.to_string();
    }
    let stem = normalized_executable_stem(trimmed);
    if stem == "agent" {
        return "cursor".to_string();
    }
    stem
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_aliases_and_acp_binaries_consistently() {
        assert_eq!(canonical_agent_key("claude"), Some("claude"));
        assert_eq!(canonical_agent_key("claude-code"), Some("claude"));
        assert_eq!(canonical_agent_key("Claude Code"), Some("claude"));
        assert_eq!(canonical_agent_key("claude-agent-acp"), Some("claude"));
        assert_eq!(canonical_agent_key("codex-acp"), Some("codex"));
        assert_eq!(canonical_agent_key("antigravity"), Some("agy"));
        assert_eq!(canonical_agent_key("antigravity-cli"), Some("agy"));
        assert_eq!(canonical_agent_key("agy-cli"), Some("agy"));
        assert_eq!(canonical_agent_key("cursor-agent"), Some("cursor"));
        assert_eq!(canonical_agent_key("grok-build"), Some("grok"));
        assert_eq!(canonical_agent_key("dsh-tui"), Some("dsh"));
        assert_eq!(canonical_agent_key("dst"), Some("dsh"));
        assert_eq!(canonical_agent_key("oh-my-pi"), Some("omp"));
        assert_eq!(canonical_agent_key("kimicodecli"), Some("kimi"));
        assert_eq!(canonical_agent_key("traecli"), Some("trae"));
        assert_eq!(canonical_agent_key("qodercn"), Some("qodercn"));
        assert_eq!(canonical_agent_key("qoder-cn"), Some("qodercn"));
        assert_eq!(canonical_agent_key("qoderclicn"), Some("qodercn"));
        assert_eq!(canonical_agent_key("qoder-cli-cn"), Some("qodercn"));
        assert_eq!(canonical_agent_key("qoderclicn-1.1.109"), Some("qodercn"));
        assert_eq!(canonical_agent_key("glm-acp-agent"), Some("glm"));
        assert_eq!(canonical_agent_key("codebuddy"), Some("codebuddy"));
        assert_eq!(canonical_agent_key("codebuddy-code"), Some("codebuddy"));
        assert_eq!(canonical_agent_key("cbc"), Some("codebuddy"));
        assert_eq!(canonical_agent_key("--resume"), None);
        assert_eq!(canonical_agent_key(""), None);
    }

    #[test]
    fn resolves_windows_and_node_shims_and_bundled_paths() {
        assert_eq!(canonical_agent_key(r"C:\Users\dev\AppData\Roaming\npm\claude.cmd"), Some("claude"));
        assert_eq!(canonical_agent_key(r"C:\Users\dev\.local\bin\agy.exe"), Some("agy"));
        assert_eq!(canonical_agent_key("/usr/local/bin/agy.real"), Some("agy"));
        assert_eq!(canonical_agent_key("/home/dev/.zcode/runtime/zcode.cjs"), Some("zcode"));
        assert_eq!(
            canonical_agent_key(r"C:\Users\dev\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\cli.js"),
            Some("claude")
        );
        assert_eq!(
            canonical_agent_key("/home/dev/.local/share/cursor-agent/versions/2026.02.01/index.js"),
            Some("cursor")
        );
        assert_eq!(
            canonical_agent_key("/home/dev/.npm/_npx/node_modules/@deepseek-harness-tui/dsh-tui/bin/dsh-tui.js"),
            Some("dsh")
        );
        assert_eq!(canonical_agent_key("/home/dev/.qoder-cn/bin/qoderclicn/qoderclicn-1.1.109"), Some("qodercn"));
        assert_eq!(canonical_agent_key("/home/dev/.qoder-cn/entry/qodercn"), Some("qodercn"));
        assert_eq!(canonical_agent_key("/home/dev/.qoder/bin/qodercli/qodercli-1.1.109"), Some("qoder"));
    }

    #[test]
    fn excludes_opt_zcode_desktop_app_on_all_path_separators() {
        assert_eq!(canonical_agent_key("/opt/zcode/zcode"), None);
        assert_eq!(canonical_agent_key("/opt/zcode/zcode-cli"), None);
        assert_eq!(canonical_agent_key(r"C:\opt\zcode\zcode.exe"), None);
        assert_eq!(canonical_agent_key("/usr/local/bin/zcode"), Some("zcode"));
        assert_eq!(canonical_agent_key("/usr/local/bin/zcode-cli"), Some("zcode"));
    }

    #[test]
    fn exposes_display_names_pair_capability_and_transcript_mapping() {
        assert_eq!(agent_display_name("all"), "All CLI Agents");
        assert_eq!(agent_display_name("antigravity"), "Antigravity");
        assert_eq!(agent_display_name("omp"), "oh-my-pi");
        assert_eq!(agent_display_name("qoderclicn"), "Qoder CN");
        assert_eq!(agent_display_name("unknown-tool"), "CLI Agent");

        assert!(supports_pair("claude"));
        assert!(supports_pair("codex"));
        assert!(supports_pair("antigravity"));
        assert!(supports_pair("zcode-cli"));
        assert!(supports_pair("dsh-tui"));
        assert!(!supports_pair("cursor"));
        assert!(!supports_pair("opencode"));
        assert!(!supports_pair("/opt/zcode/zcode"));

        assert_eq!(transcript_provider_key("omp"), Some("pi"));
        assert_eq!(transcript_provider_key("pi"), Some("pi"));
        assert_eq!(transcript_provider_key("antigravity"), Some("agy"));
        assert_eq!(transcript_provider_key("zcode"), None);
        assert_eq!(pty_transcript_hint("zcode"), Some("zcode"));
        assert_eq!(pty_transcript_hint("dsh-tui"), None);

        assert_eq!(canonical_im_preset_key("agent.exe"), "cursor");
        assert_eq!(canonical_im_preset_key("claude-agent-acp.cmd"), "claude");
        assert_eq!(canonical_im_preset_key("my-custom-bot"), "my-custom-bot");
    }
}
