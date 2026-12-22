//! macOS Seatbelt (`sandbox-exec`) sandbox profile and argument builder.

use super::{RoleAccessMode, SandboxPaths, canonicalize_best_effort, is_root_path};
use std::path::Path;

pub(super) const MACOS_SANDBOX_EXEC_PATH: &str = "/usr/bin/sandbox-exec";

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn sandbox_exec_bin() -> &'static str {
    if Path::new(MACOS_SANDBOX_EXEC_PATH).is_file() { MACOS_SANDBOX_EXEC_PATH } else { "sandbox-exec" }
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn sbpl_escape(path: &Path) -> Option<String> {
    let raw = path.to_str()?;
    let trimmed = if raw == "/" { raw } else { raw.trim_end_matches('/') };
    if trimmed.is_empty() || trimmed.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len() + 2);
    out.push('"');
    for ch in trimmed.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out.push('"');
    Some(out)
}

/// Builds a macOS Seatbelt (SBPL) profile matching the Linux `bwrap` isolation policy.
/// In Seatbelt, later rules override earlier rules ("last match wins").
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn build_macos_sbpl_profile(paths: &SandboxPaths, cwd: &str, access: RoleAccessMode) -> Option<String> {
    let state_dir = canonicalize_best_effort(&paths.state_dir);
    let secrets_dir = canonicalize_best_effort(&paths.secrets_dir);
    let core_secrets_dir = paths.state_dir.parent().map(|p| canonicalize_best_effort(&p.join("secrets")));
    let cfg_file = canonicalize_best_effort(&paths.config_file);
    let ai_cfg_file = paths.config_file.parent().map(|p| canonicalize_best_effort(&p.join("ai.json")));
    let cwd_path = canonicalize_best_effort(Path::new(cwd));

    if is_root_path(&secrets_dir) || is_root_path(&state_dir) {
        return None;
    }

    let state_q = sbpl_escape(&state_dir)?;
    let secrets_q = sbpl_escape(&secrets_dir)?;
    let cfg_q = sbpl_escape(&cfg_file)?;

    let mut rules = vec![
        "(version 1)".to_string(),
        "(allow default)".to_string(),
        format!("(deny file-write* (subpath {state_q}))"),
        format!("(deny file-write* (literal {cfg_q}))"),
    ];

    if let Some(ai_cfg) = ai_cfg_file
        && let Some(ai_q) = sbpl_escape(&ai_cfg)
    {
        rules.push(format!("(deny file-write* (literal {ai_q}))"));
    }

    if !is_root_path(&cwd_path) && cwd_path.is_dir() {
        let cwd_q = sbpl_escape(&cwd_path)?;
        if access == RoleAccessMode::Readonly {
            rules.push(format!("(deny file-write* (subpath {cwd_q}))"));
            for target in crate::worktree::provider::readonly_roots(&cwd_path) {
                let escaped = sbpl_escape(&target)?;
                rules.push(format!("(deny file-write* (subpath {escaped}))"));
            }
        } else if cwd_path.starts_with(&state_dir) {
            // Worktrees live inside state_dir/worktrees; re-allow writes after denying state_dir.
            rules.push(format!("(allow file-write* (subpath {cwd_q}))"));
        }
    }

    // Secrets are denied last so neither `(allow default)` nor a writable worktree can reveal them.
    if let Some(core_sec) = core_secrets_dir
        && !is_root_path(&core_sec)
        && let Some(core_q) = sbpl_escape(&core_sec)
    {
        rules.push(format!("(deny file-read* file-write* (subpath {core_q}))"));
    }
    rules.push(format!("(deny file-read* file-write* (subpath {secrets_q}))"));

    Some(rules.join("\n"))
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn build_macos_sandbox_argv(
    bin: &str,
    argv: &[String],
    paths: &SandboxPaths,
    cwd: &str,
    access: RoleAccessMode,
) -> Option<Vec<String>> {
    if argv.is_empty() {
        return None;
    }
    let profile = build_macos_sbpl_profile(paths, cwd, access)?;
    let mut out = Vec::with_capacity(argv.len() + 4);
    out.push(bin.to_string());
    out.push("-p".into());
    out.push(profile);
    out.push("--".into());
    out.extend(argv.iter().cloned());
    Some(out)
}
