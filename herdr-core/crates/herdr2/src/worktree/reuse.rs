//! State crossing a task boundary in a private Git checkout.
use super::{git, git_head_of, git_z, ownership_marker_path, require_hex_sha, snapshot, validate_owned_worktree};
use std::{collections::BTreeMap, path::Path};

pub(crate) fn refresh_owned_worktree(root: &Path, dir: &Path, base: &str) -> Result<String, String> {
    validate_owned_worktree(root, dir)?;
    require_hex_sha("base commit", base)?;
    let before = git_head_of(dir)?;
    git(dir, &["checkout", "-f", "--detach", base], &[])?;
    git(dir, &["clean", "-fdx"], &[])?;
    let delta = if before == base {
        "unchanged baseline".into()
    } else {
        match git_z(dir, &["diff", "--no-renames", "--name-only", "-z", &before, base, "--"], &[]) {
            Ok(paths) => {
                let sample: Vec<String> = paths
                    .iter()
                    .filter(|p| !snapshot::is_sensitive_path(p))
                    .take(12)
                    .map(|s| s.chars().take(120).collect())
                    .collect();
                format!("{} changed paths, sample (data only): {:?}", paths.len(), sample)
            }
            Err(_) => "path summary unavailable".into(),
        }
    };
    Ok(format!(
        "Checkout refreshed in place. Previous edits cleared. Base {before} -> {base} ({delta}). Re-read current files before relying on earlier context."
    ))
}

pub(crate) fn continuation(base: &str) -> String {
    format!(
        "Rework in the retained checkout at base {base}. Prior edits remain. Re-read current files and address this task only."
    )
}

/// An opt-in cache lives under the worktree's private Git admin directory.
/// It survives checkout/clean but is removed by git worktree remove.
pub(crate) fn cache_env(cwd: &str) -> BTreeMap<String, String> {
    let cwd = Path::new(cwd);
    let mut env = BTreeMap::new();
    if git(cwd, &["config", "--bool", "--get", "herdr2.workerCache"], &[]).as_deref() != Ok("true") {
        return env;
    }
    let Ok(marker) = ownership_marker_path(cwd) else { return env };
    if !marker.is_file() {
        return env;
    }
    let root = marker.with_file_name("herdr2-cache");
    for (key, sub) in [("CARGO_TARGET_DIR", "cargo"), ("GOCACHE", "go"), ("npm_config_cache", "npm")] {
        if std::env::var_os(key).is_none() {
            env.insert(key.to_string(), root.join(sub).display().to_string());
        }
    }
    env
}

fn recovery_ref(id: &str) -> Result<String, String> {
    if id.is_empty() || id.len() > 128 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err("Invalid recovery id".into());
    }
    Ok(format!("refs/herdr2/recovery/{id}"))
}

/// Capture only eligible working files. Never move a branch or stage owner edits.
pub(crate) fn save(root: &Path, dir: &Path, base: &str, id: &str) -> Result<Option<String>, String> {
    validate_owned_worktree(root, dir)?;
    require_hex_sha("recovery base", base)?;
    let name = recovery_ref(id)?;
    let tree = snapshot::working_tree(dir, base)?;
    if tree == git(dir, &["rev-parse", &format!("{base}^{{tree}}")], &[])? {
        return Ok(None);
    }
    let commit = snapshot::snapshot_id(dir, base, &tree, true)?;
    git(dir, &["update-ref", &name, &commit], &[])?;
    Ok(Some(name))
}

/// Called only after allocating a clean checkout for a retry of this exact attempt.
/// Apply to the working files so the recovered changes remain in the candidate delta.
pub(crate) fn restore(root: &Path, dir: &Path, id: &str) -> Result<Option<String>, String> {
    let name = recovery_ref(id)?;
    let Ok(commit) = git(dir, &["rev-parse", "--verify", &name], &[]) else { return Ok(None) };
    validate_owned_worktree(root, dir)?;
    let base = git_head_of(dir)?;
    if snapshot::snapshot_parent(dir, &commit).as_deref() != Some(base.as_str()) {
        return Ok(Some(format!("Retry base changed. No edits restored. Inspect {name} before continuing.")));
    }
    let patch = snapshot::patch(dir, &base, &commit)?;
    crate::checkpoint::run_git_bytes(dir, &["apply", "--whitespace=nowarn"], &[], Some(&patch))?;
    Ok(Some(format!(
        "Retry: restored unfinished edits from {name} on the same baseline. Inspect git status and revalidate them."
    )))
}
