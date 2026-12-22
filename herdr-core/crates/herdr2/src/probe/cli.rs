//! CLI model-catalog probing and probe error formatting/noise sanitization.

use super::models::{parse_cli_models, strip_ansi};
use std::collections::BTreeMap;
use std::time::Duration;

pub(super) const CLI_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
pub(super) struct CliModelsProbe {
    pub(super) models: Vec<String>,
    pub(super) error: Option<String>,
}

fn is_probe_auth_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("authentication required")
        || lower.contains("auth_required")
        || lower.contains("configure an api key")
        || lower.contains("onboarding is incomplete")
        || lower.contains("please run /login")
        || lower.contains("not logged in")
        || lower.contains("login required")
        || lower.contains("please log in")
        || lower.contains("please login")
        || lower.contains("sign in required")
        || lower.contains("session expired")
        || lower.contains("unauthenticated")
        || lower.contains("unauthorized")
        || (lower.contains("-32000")
            && (lower.contains("auth") || lower.contains("login") || lower.contains("api key")))
}

fn strip_raw_auth_methods_noise(msg: &str) -> String {
    let without_sdk_stderr = if let Some((head, tail)) = msg.split_once("\nstderr:\n")
        && tail.trim_start().starts_with("Error handling request")
    {
        head.trim()
    } else {
        msg.trim()
    };
    if let Some((prefix, rest)) = without_sdk_stderr.split_once(": {\"authMethods\":") {
        let code_suffix = rest.rfind("(code ").map(|idx| format!(" {}", &rest[idx..])).unwrap_or_default();
        return format!("{}{code_suffix}", prefix.trim());
    }
    without_sdk_stderr.to_string()
}

pub(super) fn format_probe_acp_error(agent_id: &str, raw: &str) -> String {
    let pre_trimmed = raw.trim();
    if pre_trimmed.is_empty() {
        return String::new();
    }
    if !is_probe_auth_error(pre_trimmed) {
        return sanitize_probe_error(pre_trimmed);
    }
    if agent_id.eq_ignore_ascii_case("pi") {
        let env_note = if cfg!(windows) {
            "; Windows API key env vars must be set in User/System environment, not only PowerShell $PROFILE"
        } else {
            ""
        };
        return format!(
            "Authentication required: Pi has no configured API key or OAuth login. Run `pi` and execute `/login` (or configure ~/.pi/agent/models.json{env_note})."
        );
    }
    sanitize_probe_error(&strip_raw_auth_methods_noise(pre_trimmed))
}

pub(super) fn sanitize_probe_error(raw: &str) -> String {
    let cleaned = strip_ansi(raw);
    let mut lines: Vec<&str> = Vec::new();
    for part in cleaned.split(['\n', '\r']) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().next().is_some_and(|c| ('\u{2800}'..='\u{28FF}').contains(&c)) {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("fetching ") || lower.starts_with("loading ") {
            continue;
        }
        lines.push(trimmed);
    }
    let joined = lines.join("\n");
    const MAX_LEN: usize = 600;
    if joined.chars().count() <= MAX_LEN {
        joined
    } else {
        let prefix: String = joined.chars().take(MAX_LEN).collect();
        format!("{}…", prefix.trim_end())
    }
}

fn extract_cli_output_snippet(stderr: &[u8], stdout: &[u8]) -> Option<String> {
    for bytes in [stderr, stdout] {
        let raw = String::from_utf8_lossy(bytes);
        let cleaned = sanitize_probe_error(&raw);
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

fn summarize_cli_failure(cmd_label: &str, status: std::process::ExitStatus, stderr: &[u8], stdout: &[u8]) -> String {
    let status_desc = match status.code() {
        Some(code) => format!("exited with code {code}"),
        None => "terminated by signal".to_string(),
    };
    match extract_cli_output_snippet(stderr, stdout) {
        Some(detail) => format!("`{cmd_label}` {status_desc}\nstderr:\n{detail}"),
        None => format!("`{cmd_label}` {status_desc}"),
    }
}

pub(super) async fn probe_cli_version(
    program: &str,
    env: &BTreeMap<String, String>,
    cwd: &str,
) -> Result<Option<String>, String> {
    let argv = vec![program.to_string(), "--version".to_string()];
    let mut cmd = crate::platform::agent_command(&argv, env, cwd)
        .map_err(|e| format!("failed to prepare `{program} --version`: {e}"))?;
    cmd.stdin(std::process::Stdio::null());
    let out = match tokio::time::timeout(CLI_PROBE_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(format!("failed to run `{program} --version`: {e}")),
        Err(_) => return Err(format!("`{program} --version` timed out after {}s", CLI_PROBE_TIMEOUT.as_secs())),
    };
    if !out.status.success() {
        return Err(summarize_cli_failure(&format!("{program} --version"), out.status, &out.stderr, &out.stdout));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = strip_ansi(&text).lines().next().unwrap_or("").trim().to_string();
    Ok((!line.is_empty()).then_some(line))
}

pub(super) fn push_unique(dest: &mut Vec<String>, item: &str) {
    let trimmed = item.trim();
    if !trimmed.is_empty() && !dest.iter().any(|existing| existing == trimmed) {
        dest.push(trimmed.to_string());
    }
}

pub(super) fn merge_model_lists(lists: &[Vec<String>]) -> Vec<String> {
    let mut out = Vec::new();
    for list in lists {
        for item in list {
            push_unique(&mut out, item);
        }
    }
    out
}

pub(super) fn default_efforts() -> Vec<String> {
    vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()]
}

pub(super) async fn probe_cli_models(agent_id: &str, env: &BTreeMap<String, String>, cwd: &str) -> CliModelsProbe {
    let cli_argv: Vec<String> = match agent_id {
        "agy" | "antigravity" => vec!["agy".into(), "models".into()],
        "cursor" | "cursor-agent" => vec!["cursor-agent".into(), "--list-models".into()],
        "grok" => vec!["grok".into(), "models".into()],
        "opencode" => vec!["opencode".into(), "models".into()],
        _ => return CliModelsProbe::default(),
    };
    let label = cli_argv.join(" ");
    let mut cmd = match crate::platform::agent_command(&cli_argv, env, cwd) {
        Ok(c) => c,
        Err(e) => {
            return CliModelsProbe { models: Vec::new(), error: Some(format!("failed to prepare `{label}`: {e}")) };
        }
    };
    cmd.stdin(std::process::Stdio::null());
    let out = match tokio::time::timeout(CLI_PROBE_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            return CliModelsProbe { models: Vec::new(), error: Some(format!("failed to run `{label}`: {e}")) };
        }
        Err(_) => {
            return CliModelsProbe {
                models: Vec::new(),
                error: Some(format!("`{label}` timed out after {}s", CLI_PROBE_TIMEOUT.as_secs())),
            };
        }
    };
    if !out.status.success() {
        return CliModelsProbe {
            models: Vec::new(),
            error: Some(summarize_cli_failure(&label, out.status, &out.stderr, &out.stdout)),
        };
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let models = parse_cli_models(agent_id, &text);
    if models.is_empty() && matches!(agent_id, "agy" | "antigravity") {
        let error = match extract_cli_output_snippet(&out.stderr, &out.stdout) {
            Some(detail) => format!("`{label}` returned no models\nstderr:\n{detail}"),
            None => format!("`{label}` returned no models"),
        };
        return CliModelsProbe { models, error: Some(error) };
    }
    CliModelsProbe { models, error: None }
}
