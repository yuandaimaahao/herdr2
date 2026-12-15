//! State crossing a task boundary in a private Git checkout.
use super::{
    Candidate, git, git_head_of, git_z, inspect_discard, is_ephemeral_cache_path, ownership_marker_path,
    require_hex_sha, snapshot, validate_owned_worktree,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// Admin-dir file storing the most recent refreshed base commit (separate from the immutable
/// `herdr2-owned` creation marker so refresh updates never alter checkout identity).
pub(crate) const ACTIVE_BASE_FILE: &str = "herdr2-base";

/// Path that cannot be safely/completely captured into a Git recovery snapshot ref.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UncoveredPath {
    pub path: String,
    pub reason: String,
}

/// Coverage-verified result of attempting to preserve a worktree before a destructive action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RecoveryOutcome {
    /// Complete inspection proved zero non-ephemeral data would be lost relative to `base`.
    Clean { fingerprint: String },
    /// Every non-ephemeral change was captured into an immutable recovery ref and verified unchanged.
    Complete { reference: String, fingerprint: String },
    /// Partial or uncovered changes exist (ignored, sensitive, >16 MiB, symlink, staged/worktree
    /// split, unique detached HEAD commits, etc.). The directory MUST NOT be removed or cleared.
    Incomplete { reference: Option<String>, fingerprint: String, uncovered: Vec<UncoveredPath> },
    /// Inspection or snapshot creation failed. The directory MUST NOT be removed or cleared.
    Failed { reason: String },
}

impl RecoveryOutcome {
    pub(crate) fn is_safe_to_clear(&self) -> bool {
        matches!(self, Self::Clean { .. } | Self::Complete { .. })
    }

    pub(crate) fn reference(&self) -> Option<&str> {
        match self {
            Self::Complete { reference, .. } => Some(reference.as_str()),
            Self::Incomplete { reference, .. } => reference.as_deref(),
            Self::Clean { .. } | Self::Failed { .. } => None,
        }
    }

    pub(crate) fn summary_reason(&self) -> String {
        match self {
            Self::Clean { .. } => "clean".into(),
            Self::Complete { reference, .. } => format!("saved in {reference}"),
            Self::Incomplete { uncovered, .. } => {
                let sample: Vec<String> =
                    uncovered.iter().take(6).map(|u| format!("{} ({})", u.path, u.reason)).collect();
                let extra = if uncovered.len() > 6 { format!(" +{} more", uncovered.len() - 6) } else { String::new() };
                format!("uncovered paths prevent automatic cleanup: {}{}", sample.join(", "), extra)
            }
            Self::Failed { reason } => reason.clone(),
        }
    }
}

pub(crate) fn write_active_base(dir: &Path, base: &str) {
    if let Ok(marker) = ownership_marker_path(dir) {
        let _ = std::fs::write(marker.with_file_name(ACTIVE_BASE_FILE), format!("{base}\n"));
    }
}

pub(crate) fn read_active_base(dir: &Path) -> Option<String> {
    let marker = ownership_marker_path(dir).ok()?;
    let raw = std::fs::read_to_string(marker.with_file_name(ACTIVE_BASE_FILE)).ok()?;
    let trimmed = raw.trim();
    require_hex_sha("active base", trimmed).ok()?;
    Some(trimmed.to_owned())
}

pub(crate) fn refresh_owned_worktree(root: &Path, dir: &Path, base: &str) -> Result<String, String> {
    validate_owned_worktree(root, dir)?;
    require_hex_sha("base commit", base)?;
    let before = git_head_of(dir)?;
    git(dir, &["checkout", "-f", "--detach", base], &[])?;
    git(dir, &["clean", "-fdx"], &[])?;
    write_active_base(dir, base);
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

/// Inspects a worktree for any data that would be lost by clearing/removing it relative to `base`.
/// If `landed_candidate` is provided (for an already-merged commit candidate whose files are still
/// checked out in the worktree), paths that exactly match that landed candidate are accounted for.
pub(crate) fn inspect_uncovered(
    dir: &Path,
    base: &str,
    landed_candidate: Option<&Candidate>,
) -> Result<(String, Vec<String>, Vec<UncoveredPath>, bool), String> {
    let (fingerprint, all_paths) = inspect_discard(dir, base)?;
    let env = &[("GIT_OPTIONAL_LOCKS", "0")];
    if !git_z(dir, &["ls-files", "--unmerged", "-z"], env)?.is_empty() {
        return Err("unmerged index entries present in worktree".into());
    }
    let mut uncovered = Vec::new();
    let head = git_head_of(dir)?;
    if head != base {
        let is_anc =
            crate::checkpoint::run_git_bytes(dir, &["merge-base", "--is-ancestor", &head, base], env, None).is_ok();
        if !is_anc {
            uncovered.push(UncoveredPath { path: "HEAD".into(), reason: format!("unique_head_commit:{head}") });
        }
    }

    // Detect paths where staged (index) content differs from the working tree: working_tree()
    // snapshots only disk state and would lose the distinct staged version.
    let staged_vs_base: BTreeSet<String> =
        git_z(dir, &["diff", "--cached", "--no-renames", "--name-only", "-z", base, "--"], env)?.into_iter().collect();
    let worktree_vs_index: BTreeSet<String> =
        git_z(dir, &["diff", "--no-renames", "--name-only", "-z", "--"], env)?.into_iter().collect();
    let ignored_set: BTreeSet<String> =
        git_z(dir, &["ls-files", "--others", "--ignored", "--exclude-standard", "-z"], env)?.into_iter().collect();
    let tracked_in_base: BTreeSet<String> =
        git_z(dir, &["ls-tree", "-r", "--name-only", "-z", base], env)?.into_iter().collect();

    // If a verified commit candidate has already been merged, check whether the live tree still
    // matches that landed candidate without drift.
    let landed_exact =
        if let Some(cand) = landed_candidate { super::check_drift(dir, cand).is_ok_and(|r| !r.drifted) } else { false };
    let landed_paths: BTreeSet<&str> = if landed_exact {
        landed_candidate.map(|c| c.changed_files.iter().map(|f| f.path.as_str()).collect()).unwrap_or_default()
    } else {
        BTreeSet::new()
    };

    let mut has_coverable_changes = false;
    for p in &all_paths {
        if is_ephemeral_cache_path(p) && !tracked_in_base.contains(p) {
            continue;
        }
        if landed_exact
            && landed_paths.contains(p.as_str())
            && !ignored_set.contains(p)
            && !(staged_vs_base.contains(p) && worktree_vs_index.contains(p))
        {
            // Already landed in the verified commit and unchanged since pinning.
            continue;
        }
        if staged_vs_base.contains(p) && worktree_vs_index.contains(p) {
            uncovered.push(UncoveredPath { path: p.clone(), reason: "staged_worktree_split".into() });
            continue;
        }
        if snapshot::is_sensitive_path(p) {
            uncovered.push(UncoveredPath { path: p.clone(), reason: "sensitive".into() });
            continue;
        }
        if ignored_set.contains(p) {
            uncovered.push(UncoveredPath { path: p.clone(), reason: "ignored".into() });
            continue;
        }
        match std::fs::symlink_metadata(dir.join(p)) {
            Ok(m) if m.is_symlink() => uncovered.push(UncoveredPath { path: p.clone(), reason: "symlink".into() }),
            Ok(m) if m.is_file() && m.len() > 16 * 1024 * 1024 => {
                uncovered.push(UncoveredPath { path: p.clone(), reason: "oversized_file".into() });
            }
            Ok(m) if !m.is_file() => uncovered.push(UncoveredPath { path: p.clone(), reason: "special_file".into() }),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                uncovered.push(UncoveredPath { path: p.clone(), reason: format!("unreadable:{e}") });
            }
            _ => {
                has_coverable_changes = true;
            }
        }
    }
    Ok((fingerprint, all_paths, uncovered, has_coverable_changes))
}

/// Saves coverable changes into an immutable (create-only) recovery ref and reports exact
/// coverage. Never overwrites an existing recovery ref pointing at a different commit.
pub(crate) fn save_verified(
    root: &Path,
    dir: &Path,
    base: &str,
    id: &str,
    landed_candidate: Option<&Candidate>,
) -> RecoveryOutcome {
    if let Err(reason) = validate_owned_worktree(root, dir).and_then(|()| require_hex_sha("recovery base", base)) {
        return RecoveryOutcome::Failed { reason };
    }
    let (fp_before, _all_paths, uncovered, has_coverable) = match inspect_uncovered(dir, base, landed_candidate) {
        Ok(v) => v,
        Err(reason) => return RecoveryOutcome::Failed { reason },
    };
    if uncovered.is_empty() && !has_coverable {
        return RecoveryOutcome::Clean { fingerprint: fp_before };
    }
    let saved_ref = if has_coverable {
        match save_immutable_ref(dir, base, id) {
            Ok(r) => r,
            Err(reason) => return RecoveryOutcome::Failed { reason },
        }
    } else {
        None
    };
    // Re-verify fingerprint after snapshot to catch concurrent writes.
    match inspect_discard(dir, base) {
        Ok((fp_after, _)) if fp_after == fp_before => {
            if !uncovered.is_empty() {
                return RecoveryOutcome::Incomplete { reference: saved_ref, fingerprint: fp_after, uncovered };
            }
            match saved_ref {
                Some(reference) => RecoveryOutcome::Complete { reference, fingerprint: fp_after },
                None => RecoveryOutcome::Clean { fingerprint: fp_after },
            }
        }
        Ok(_) => RecoveryOutcome::Failed { reason: "worktree changed concurrently during recovery snapshot".into() },
        Err(reason) => RecoveryOutcome::Failed { reason },
    }
}

/// Refreshes an owned worktree in place ONLY after proving no unrecovered data will be lost.
/// If `prev_base` has unexpected coverable edits, they are preserved in an immutable recovery ref
/// first; if uncovered paths exist (ignored, sensitive, >16 MiB, symlink, staged split, unique
/// HEAD commit), refresh is refused and the worktree stays untouched.
pub(crate) fn refresh_owned_worktree_safe(
    root: &Path,
    dir: &Path,
    prev_base: &str,
    new_base: &str,
    recovery_id: &str,
    landed_candidate: Option<&Candidate>,
) -> Result<(String, Option<String>), String> {
    let outcome = save_verified(root, dir, prev_base, recovery_id, landed_candidate);
    let expected_fp = match &outcome {
        RecoveryOutcome::Clean { fingerprint } | RecoveryOutcome::Complete { fingerprint, .. } => fingerprint.clone(),
        RecoveryOutcome::Incomplete { reference, .. } => {
            let ref_note =
                reference.as_deref().map(|r| format!(" (partial recovery saved in {r})")).unwrap_or_default();
            return Err(format!(
                "refusing to clear worktree {}: {}{ref_note}",
                dir.display(),
                outcome.summary_reason()
            ));
        }
        RecoveryOutcome::Failed { reason } => {
            return Err(format!("refusing to clear worktree {}: {reason}", dir.display()));
        }
    };
    // Final TOCTOU recheck immediately prior to destructive reset.
    let (live_fp, _) = inspect_discard(dir, prev_base)?;
    if live_fp != expected_fp {
        return Err(format!("refusing to clear worktree {}: contents changed after safety inspection", dir.display()));
    }
    let mut notice = refresh_owned_worktree(root, dir, new_base)?;
    let saved_ref = outcome.reference().map(str::to_owned);
    if let Some(ref r) = saved_ref {
        notice.push_str(&format!(" Preserved prior edits in {r}."));
    }
    Ok((notice, saved_ref))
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

/// Atomically creates an immutable recovery ref (create-only with zero old-oid).
/// If `refs/herdr2/recovery/<id>` already points to the exact same commit, reuses it idempotently;
/// if it points to a different commit, allocates a unique suffixed ref so prior recovery points
/// are never overwritten.
fn save_immutable_ref(dir: &Path, base: &str, id: &str) -> Result<Option<String>, String> {
    let base_name = recovery_ref(id)?;
    let tree = snapshot::working_tree(dir, base)?;
    if tree == git(dir, &["rev-parse", &format!("{base}^{{tree}}")], &[])? {
        return Ok(None);
    }
    let commit = snapshot::snapshot_id(dir, base, &tree, true)?;
    let zero_oid = "0".repeat(commit.len());

    // First try the canonical ref name if unused or already pointing to this exact commit.
    if let Ok(existing) = git(dir, &["rev-parse", "--verify", "--quiet", &base_name], &[]) {
        if existing == commit {
            // Atomic CAS verify: confirms the ref is writable/unlocked without altering its target.
            git(dir, &["update-ref", &base_name, &commit, &commit], &[])?;
            return Ok(Some(base_name));
        }
    } else {
        match git(dir, &["update-ref", &base_name, &commit, &zero_oid], &[]) {
            Ok(_) => return Ok(Some(base_name)),
            Err(err) => {
                // Only fall through to a suffixed ref if another writer raced and created `base_name`.
                // Real Git errors (lockfile, permissions, I/O) must fail closed immediately.
                let Ok(existing) = git(dir, &["rev-parse", "--verify", "--quiet", &base_name], &[]) else {
                    return Err(err);
                };
                if existing == commit {
                    return Ok(Some(base_name));
                }
            }
        }
    }

    // Existing ref holds a different snapshot: allocate a fresh immutable ref.
    let mut last_err = None;
    for _ in 0..8 {
        let suffix = crate::platform::random_hex();
        let short = &suffix[..suffix.len().min(8)];
        let candidate = format!("{base_name}_{short}");
        match git(dir, &["update-ref", &candidate, &commit, &zero_oid], &[]) {
            Ok(_) => return Ok(Some(candidate)),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| format!("failed allocating immutable recovery ref for {base_name}")))
}

/// Capture only eligible working files into an immutable recovery ref.
/// Never moves a branch, stages owner edits, or overwrites an existing different recovery ref.
pub(crate) fn save(root: &Path, dir: &Path, base: &str, id: &str) -> Result<Option<String>, String> {
    validate_owned_worktree(root, dir)?;
    require_hex_sha("recovery base", base)?;
    save_immutable_ref(dir, base, id)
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
