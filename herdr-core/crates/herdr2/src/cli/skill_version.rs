//! Skill version metadata, Core compatibility assessment, and `h2 skill status`.

use super::Out;
use super::skill::{AgentSkillStatus, BUNDLED_SKILLS, detect_agents_in, fingerprint_hex, list_home_dot_hints};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

pub(crate) const USABLE_BASE_COMMANDS: &[&str] =
    &["h2 message read", "h2 message send", "h2 message wait", "h2 task dispatch", "h2 pair status --compact"];

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct SkillMeta {
    pub(crate) skill_version: Option<String>,
    pub(crate) min_core_version: Option<String>,
    pub(crate) core_capabilities: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SkillCompatibility {
    pub(crate) skill_id: String,
    pub(crate) installed_version: Option<String>,
    pub(crate) expected_version: String,
    pub(crate) min_core_version: Option<String>,
    pub(crate) core_version: String,
    pub(crate) status: String,
    pub(crate) compatible: bool,
    pub(crate) compatibility_warning: Option<String>,
    pub(crate) upgrade_hint: Option<String>,
    pub(crate) usable_commands: Vec<String>,
    pub(crate) missing_capabilities: Vec<String>,
    pub(crate) core_capabilities: Vec<String>,
}

/// Parses the `<!-- skill-meta ... -->` block embedded in a bundled or installed skill.
pub(crate) fn parse_skill_meta(content: &str) -> SkillMeta {
    let Some(start) = content.find("<!-- skill-meta") else {
        return SkillMeta::default();
    };
    let rest = &content[start..];
    let Some(end) = rest.find("-->") else {
        return SkillMeta::default();
    };
    let block = &rest[..end];
    let mut meta = SkillMeta::default();
    for line in block.lines().skip(1) {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "skill_version" => meta.skill_version = Some(unquote(value)),
            "min_core_version" => meta.min_core_version = Some(unquote(value)),
            "core_capabilities" => meta.core_capabilities = parse_capabilities(value),
            _ => {}
        }
    }
    meta
}

fn unquote(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_capabilities(value: &str) -> Vec<String> {
    let trimmed = value.trim();
    if trimmed.starts_with('[') {
        if let Ok(items) = serde_json::from_str::<Vec<String>>(trimmed) {
            return items;
        }
        return trimmed
            .trim_start_matches('[')
            .trim_end_matches(']')
            .split(',')
            .map(|item| unquote(item.trim()))
            .filter(|item| !item.is_empty())
            .collect();
    }
    trimmed.split(',').map(|item| unquote(item.trim())).filter(|item| !item.is_empty()).collect()
}

pub(crate) fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let stripped = raw.trim().trim_start_matches(['v', 'V']);
    let core = stripped.split(['-', '+']).next().unwrap_or(stripped);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn version_lt(left: &str, right: &str) -> bool {
    match (parse_version(left), parse_version(right)) {
        (Some(a), Some(b)) => a < b,
        _ => false,
    }
}

fn version_gt(left: &str, right: &str) -> bool {
    match (parse_version(left), parse_version(right)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Assesses an installed skill file against the bundled skill and the running Core.
pub(crate) fn assess_skill(
    skill_id: &str,
    expected_content: &str,
    installed_content: Option<&str>,
    core_version: &str,
) -> SkillCompatibility {
    let expected = parse_skill_meta(expected_content);
    let expected_version = expected.skill_version.clone().unwrap_or_else(|| core_version.to_string());
    let installed_meta = installed_content.map(parse_skill_meta);
    let installed_version = installed_meta.as_ref().and_then(|meta| meta.skill_version.clone());
    let usable_commands: Vec<String> = USABLE_BASE_COMMANDS.iter().map(|c| (*c).to_string()).collect();

    let (status, mut warning) = match (installed_content, &installed_version) {
        (None, _) => (
            "missing".to_string(),
            Some(format!("{skill_id} skill is not installed; install it with `h2 skill install`")),
        ),
        (Some(_), None) => (
            "missing_version".to_string(),
            Some(format!("installed {skill_id} skill has no skill_version metadata; update it with `h2 skill sync`")),
        ),
        (Some(_), Some(version)) if parse_version(version).is_none() => (
            "invalid_version".to_string(),
            Some(format!("installed {skill_id} skill has an unreadable version {version:?}; run `h2 skill sync`")),
        ),
        (Some(_), Some(version)) if version_lt(version, &expected_version) => (
            "outdated".to_string(),
            Some(format!(
                "installed {skill_id} skill v{version} is older than expected v{expected_version}; update with `h2 skill sync`"
            )),
        ),
        _ => ("up_to_date".to_string(), None),
    };
    let mut compatible = status == "up_to_date";
    if let Some(min_core) = &expected.min_core_version
        && version_gt(min_core, core_version)
    {
        compatible = false;
        let message = format!(
            "{skill_id} skill requires Core >= {min_core}, but this Core is {core_version}; update Herdr2 Core"
        );
        warning = Some(match warning {
            Some(existing) => format!("{existing}; {message}"),
            None => message,
        });
    }
    let missing_capabilities = match &installed_meta {
        Some(meta) => expected
            .core_capabilities
            .iter()
            .filter(|capability| !meta.core_capabilities.contains(capability))
            .cloned()
            .collect(),
        None => expected.core_capabilities.clone(),
    };
    let upgrade_hint = if compatible {
        None
    } else {
        Some(format!(
            "run `h2 skill sync` to update the {skill_id} skill to v{expected_version}; basic commands remain available"
        ))
    };
    SkillCompatibility {
        skill_id: skill_id.to_string(),
        installed_version,
        expected_version,
        min_core_version: expected.min_core_version.clone(),
        core_version: core_version.to_string(),
        status,
        compatible,
        compatibility_warning: warning,
        upgrade_hint,
        usable_commands,
        missing_capabilities,
        core_capabilities: expected.core_capabilities,
    }
}

fn assess_installed_for_agent(agent: &AgentSkillStatus, core_version: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for skill in BUNDLED_SKILLS {
        let path = Path::new(&agent.skills_dir).join(skill.id).join("SKILL.md");
        let installed = std::fs::read_to_string(&path).ok();
        let assessment = assess_skill(skill.id, skill.content, installed.as_deref(), core_version);
        let mut value = serde_json::to_value(&assessment).unwrap_or_default();
        if let Some(obj) = value.as_object_mut() {
            obj.insert("agent".into(), json!(agent.id));
            obj.insert("skillsDir".into(), json!(agent.skills_dir));
            obj.insert("path".into(), json!(path.display().to_string()));
        }
        out.push(value);
    }
    out
}

pub(crate) fn status_out(home: &Path) -> Out {
    let core_version = env!("CARGO_PKG_VERSION").to_string();
    let agents = detect_agents_in(home);
    let home_config_dirs = list_home_dot_hints(home);
    let bundled: Vec<Value> = BUNDLED_SKILLS
        .iter()
        .map(|s| {
            let meta = parse_skill_meta(s.content);
            json!({
                "id": s.id,
                "fingerprint": fingerprint_hex(s.content.as_bytes()),
                "summaryEn": s.summary_en,
                "summaryZh": s.summary_zh,
                "version": meta.skill_version,
                "minCoreVersion": meta.min_core_version,
                "capabilities": meta.core_capabilities,
            })
        })
        .collect();
    let mut compatibility = Vec::new();
    for agent in &agents {
        if !agent.detected && agent.status == "not_installed" {
            continue;
        }
        compatibility.extend(assess_installed_for_agent(agent, &core_version));
    }
    let expected_version = BUNDLED_SKILLS
        .first()
        .and_then(|skill| parse_skill_meta(skill.content).skill_version)
        .unwrap_or_else(|| core_version.clone());
    let needs_update: Vec<&Value> =
        compatibility.iter().filter(|item| item["compatible"].as_bool() != Some(true)).collect();
    let compatibility_warning = if needs_update.is_empty() {
        None
    } else {
        let ids: Vec<String> = needs_update
            .iter()
            .map(|item| {
                format!(
                    "{}@{} ({})",
                    item["skillId"].as_str().unwrap_or("?"),
                    item["agent"].as_str().unwrap_or("?"),
                    item["status"].as_str().unwrap_or("?")
                )
            })
            .collect();
        Some(format!(
            "{} installed skill {} need{} attention (expected v{expected_version}): {}",
            needs_update.len(),
            if needs_update.len() == 1 { "entry" } else { "entries" },
            if needs_update.len() == 1 { "s" } else { "" },
            ids.join(", ")
        ))
    };
    let upgrade_hint = compatibility_warning
        .as_ref()
        .map(|_| "run `h2 skill sync` or `h2 skill install`; basic commands remain usable".to_string());
    let usable_commands: Vec<String> = USABLE_BASE_COMMANDS.iter().map(|c| (*c).to_string()).collect();
    let detected_count = agents.iter().filter(|a| a.detected).count();
    let installed_count = agents.iter().filter(|a| a.status == "up_to_date").count();
    let mut human_lines: Vec<String> = agents
        .iter()
        .map(|a| {
            let mark = if a.detected { "*" } else { " " };
            format!("{mark} {:<12} {:<14} {}", a.id, a.status, a.skills_dir)
        })
        .collect();
    if let Some(warning) = &compatibility_warning {
        human_lines.push(format!("warning: {warning}"));
        if let Some(hint) = &upgrade_hint {
            human_lines.push(format!("hint: {hint}"));
        }
        human_lines.push(format!("usable commands: {}", usable_commands.join(", ")));
    }
    Out {
        json: json!({
            "home": home.display().to_string(),
            "coreVersion": core_version,
            "homeConfigDirs": home_config_dirs,
            "bundledSkills": bundled,
            "skillCompatibility": {
                "coreVersion": core_version,
                "expectedVersion": expected_version,
                "compatible": compatibility_warning.is_none(),
                "compatibilityWarning": compatibility_warning,
                "upgradeHint": upgrade_hint,
                "usableCommands": usable_commands,
                "skills": compatibility,
            },
            "agents": agents,
            "summary": {
                "detectedAgents": detected_count,
                "upToDateAgents": installed_count,
                "skillUpdateRecommended": compatibility_warning.is_some(),
            }
        }),
        human: format!(
            "Bundled skills: {}\n{}",
            BUNDLED_SKILLS.iter().map(|s| s.id).collect::<Vec<_>>().join(", "),
            human_lines.join("\n")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED: &str = "---\nname: herdr2\n---\n<!-- skill-meta\nskill_version: \"2.1.0\"\nmin_core_version: \"2.1.0\"\ncore_capabilities: [\"message\", \"pair\"]\n-->\nbody\n";

    #[test]
    fn parses_skill_metadata() {
        let meta = parse_skill_meta(EXPECTED);
        assert_eq!(meta.skill_version.as_deref(), Some("2.1.0"));
        assert_eq!(meta.min_core_version.as_deref(), Some("2.1.0"));
        assert_eq!(meta.core_capabilities, vec!["message", "pair"]);
        assert_eq!(parse_skill_meta("no metadata").skill_version, None);
    }

    #[test]
    fn detects_outdated_missing_and_compatible_skills() {
        let ok = assess_skill("herdr2", EXPECTED, Some(EXPECTED), "2.1.0");
        assert_eq!(ok.status, "up_to_date");
        assert!(ok.compatible);
        assert!(ok.compatibility_warning.is_none());

        let old = EXPECTED.replace("2.1.0", "2.0.0");
        let outdated = assess_skill("herdr2", EXPECTED, Some(&old), "2.1.0");
        assert_eq!(outdated.status, "outdated");
        assert_eq!(outdated.installed_version.as_deref(), Some("2.0.0"));
        assert_eq!(outdated.expected_version, "2.1.0");
        assert!(!outdated.compatible);
        assert!(outdated.compatibility_warning.as_deref().unwrap().contains("older"));
        assert!(outdated.upgrade_hint.as_deref().unwrap().contains("h2 skill sync"));
        assert!(outdated.usable_commands.contains(&"h2 message read".to_string()));

        let missing_version = assess_skill("herdr2", EXPECTED, Some("---\nname: herdr2\n---\n"), "2.1.0");
        assert_eq!(missing_version.status, "missing_version");
        assert!(missing_version.compatibility_warning.is_some());

        let missing = assess_skill("herdr2", EXPECTED, None, "2.1.0");
        assert_eq!(missing.status, "missing");
        assert_eq!(missing.installed_version, None);
        assert!(missing.compatibility_warning.as_deref().unwrap().contains("not installed"));

        let too_new_core = assess_skill("herdr2", EXPECTED, Some(EXPECTED), "2.0.5");
        assert!(!too_new_core.compatible);
        assert!(too_new_core.compatibility_warning.as_deref().unwrap().contains("requires Core"));
    }

    #[test]
    fn bundled_skills_declare_matching_versions_and_capabilities() {
        for skill in BUNDLED_SKILLS {
            let meta = parse_skill_meta(skill.content);
            assert_eq!(meta.skill_version.as_deref(), Some("2.1.0"), "{}", skill.id);
            assert_eq!(meta.min_core_version.as_deref(), Some("2.1.0"), "{}", skill.id);
            assert!(meta.core_capabilities.iter().any(|c| c == "message"), "{}", skill.id);
            assert!(meta.core_capabilities.iter().any(|c| c == "pair"), "{}", skill.id);
        }
    }
}
