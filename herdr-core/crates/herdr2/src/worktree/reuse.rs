#![allow(dead_code)]
//! State crossing a task boundary in a private Git checkout.
use super::{
    Candidate, git, git_head_of, git_z, is_ephemeral_cache_path, ownership_marker_path, require_hex_sha, snapshot,
    validate_owned_worktree,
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
    Ok(format!(
        "Checkout refreshed in place. Previous edits cleared. Base {before} -> {base} ({}). Re-read current files before relying on earlier context.",
        baseline_delta(dir, &before, base)
    ))
}

/// Human-facing changed-path sample between two baselines (data only, never instructions).
fn baseline_delta(dir: &Path, before: &str, base: &str) -> String {
    if before == base {
        return "unchanged baseline".into();
    }
    match git_z(dir, &["diff", "--no-renames", "--name-only", "-z", before, base, "--"], &[]) {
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
}

/// Inspects a worktree for any data that would be lost by clearing/removing it relative to `base`.
/// If `landed_candidate` is provided (for an already-merged commit candidate whose files are still
/// checked out in the worktree), paths that exactly match that landed candidate are accounted for.
pub(crate) fn inspect_uncovered(
    dir: &Path,
    base: &str,
    landed_candidate: Option<&Candidate>,
) -> Result<(String, Vec<String>, Vec<UncoveredPath>, bool), String> {
    inspect_uncovered_impl(dir, base, landed_candidate, false, None)
}

/// Keep-ignored variant for non-destructive task switches: ignored files are never scanned,
/// hashed or reported (they survive in place), and purely untracked content never blocks.
/// Only content the refresh itself would lose — tracked-layer changes, staged/worktree splits,
/// unique HEAD commits — is inspected with the same rigor as the destructive path.
fn inspect_uncovered_impl(
    dir: &Path,
    base: &str,
    landed_candidate: Option<&Candidate>,
    keep_ignored: bool,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(String, Vec<String>, Vec<UncoveredPath>, bool), String> {
    let (fingerprint, all_paths) = if keep_ignored {
        super::inspect_discard_exclude_ignored(dir, base)?
    } else {
        super::revert::inspect_discard_cancellable(dir, base, cancel)?
    };
    let env = &[("GIT_OPTIONAL_LOCKS", "0")];
    if !git_z(dir, &["ls-files", "--unmerged", "-z"], env)?.is_empty() {
        return Err("unmerged index entries present in worktree".into());
    }
    let mut uncovered = Vec::new();
    let head = git_head_of(dir)?;
    if head != base {
        let is_anc =
            crate::checkpoint::run_git_bytes(dir, &["merge-base", "--is-ancestor", &head, base], env, None).is_ok();
        // A task-branch tip that IS the landed candidate is protected by the merge: its commits
        // are reachable from the target branch, so clearing the worktree loses nothing unique.
        let landed_tip = landed_candidate.is_some_and(|c| c.branch.is_some() && c.commit == head);
        if !is_anc && !landed_tip {
            uncovered.push(UncoveredPath { path: "HEAD".into(), reason: format!("unique_head_commit:{head}") });
        }
    }

    // Detect paths where staged (index) content differs from the working tree: working_tree()
    // snapshots only disk state and would lose the distinct staged version.
    let staged_vs_base: BTreeSet<String> =
        git_z(dir, &["diff", "--cached", "--no-renames", "--name-only", "-z", base, "--"], env)?.into_iter().collect();
    let worktree_vs_index: BTreeSet<String> =
        git_z(dir, &["diff", "--no-renames", "--name-only", "-z", "--"], env)?.into_iter().collect();
    let ignored_set: BTreeSet<String> = if keep_ignored {
        BTreeSet::new()
    } else {
        super::revert::list_protected_ignored_paths(dir, env, cancel)?.into_iter().collect()
    };
    // Tracked-layer changes relative to the base: their loss-relevant superset. In keep mode
    // only these can be destroyed by the refresh, so purely untracked paths never block.
    let worktree_vs_base: BTreeSet<String> = if keep_ignored {
        git_z(dir, &["diff", "--no-renames", "--name-only", "-z", base, "--"], env)?.into_iter().collect()
    } else {
        BTreeSet::new()
    };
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
        if keep_ignored && !staged_vs_base.contains(p) && !worktree_vs_base.contains(p) {
            // Purely untracked relative to the base: never blocks a keep-ignored refresh.
            // Sensitive, symlinked, special, oversized and ephemeral entries stay in place
            // (never captured, never removed). Regular files are coverable — the recovery
            // snapshot captures them so the refresh may clear them without data loss.
            if !snapshot::is_sensitive_path(p)
                && matches!(std::fs::symlink_metadata(dir.join(p)), Ok(m) if m.is_file() && m.len() <= 16 * 1024 * 1024)
            {
                has_coverable_changes = true;
            }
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
        if !keep_ignored && ignored_set.contains(p) {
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
    save_verified_impl(root, dir, base, id, landed_candidate, false, None)
}

pub(crate) fn save_verified_cancellable(
    root: &Path,
    dir: &Path,
    base: &str,
    id: &str,
    landed_candidate: Option<&Candidate>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> RecoveryOutcome {
    save_verified_impl(root, dir, base, id, landed_candidate, false, cancel)
}

/// Keep-ignored variant: ignored and purely untracked content never blocks (nothing in a
/// keep-ignored refresh would delete it); loss-capable content is preserved exactly like
/// `save_verified`.
pub(crate) fn save_verified_keep_ignored(
    root: &Path,
    dir: &Path,
    base: &str,
    id: &str,
    landed_candidate: Option<&Candidate>,
) -> RecoveryOutcome {
    save_verified_impl(root, dir, base, id, landed_candidate, true, None)
}

fn save_verified_impl(
    root: &Path,
    dir: &Path,
    base: &str,
    id: &str,
    landed_candidate: Option<&Candidate>,
    keep_ignored: bool,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> RecoveryOutcome {
    if let Err(reason) = validate_owned_worktree(root, dir).and_then(|()| require_hex_sha("recovery base", base)) {
        return RecoveryOutcome::Failed { reason };
    }
    let (fp_before, _all_paths, uncovered, has_coverable) =
        match inspect_uncovered_impl(dir, base, landed_candidate, keep_ignored, cancel) {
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
    let rescan = if keep_ignored { super::inspect_discard_exclude_ignored } else { super::inspect_discard };
    match rescan(dir, base) {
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
#[cfg(test)]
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
    let (live_fp, _) = super::inspect_discard(dir, prev_base)?;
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

/// Splits rule-file bytes into lines, dropping the phantom empty line produced by a trailing
/// newline so ordered prefix comparison is newline-style agnostic.
fn rule_byte_lines(raw: &[u8]) -> Vec<Vec<u8>> {
    let mut lines: Vec<Vec<u8>> = raw.split(|&b| b == b'\n').map(<[u8]>::to_vec).collect();
    if lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

/// Reads one on-disk ignore-rule file as RAW BYTES for literal byte comparison. Only `NotFound`
/// counts as absent; anything unconfirmable (IO error, symlink, non-regular file, oversized,
/// symlinked directory ancestor — a `.gitignore` following links could read outside the
/// checkout) conservatively refuses the switch instead of being treated as empty rules.
fn read_rule_file_bytes(dir: &Path, rel: &str) -> Result<Option<Vec<u8>>, String> {
    let path = dir.join(rel);
    let mut ancestor = path.as_path();
    while let Some(up) = ancestor.parent() {
        if up == dir {
            break;
        }
        if std::fs::symlink_metadata(up).is_ok_and(|m| m.is_symlink()) {
            return Err(format!("ignore rule file {rel} sits under a symlinked directory; verify it before switching"));
        }
        ancestor = up;
    }
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot inspect ignore rule file {rel}: {e}")),
        Ok(m) if m.is_symlink() => Err(format!("ignore rule file {rel} is a symlink; verify it before switching")),
        Ok(m) if !m.is_file() => Err(format!("ignore rule file {rel} is not a regular file")),
        Ok(m) if m.len() > 64 * 1024 => Err(format!("ignore rule file {rel} is unexpectedly large")),
        Ok(_) => std::fs::read(&path).map(Some).map_err(|e| format!("cannot read ignore rule file {rel}: {e}")),
    }
}

/// Candidate-integrity guard for keep-ignored task switches: when the target baseline's
/// ignore rules would stop ignoring files that are currently ignored ON THE SUB-AGENT'S DISK
/// (the old side is the working tree, including this round's edits), those files would count
/// as ordinary untracked source and silently pollute the next task's candidate. Runs BEFORE
/// any Git object is written; a refusal preserves HEAD, index, files and task identity.
///
/// Only `.gitignore` files that actually change between the disk and `new_base` are analyzed,
/// per path, in order: a pure ordered APPEND of non-negation lines passes (it only ignores
/// more); any other change (deletion, reordering, in-place edits, appended or introduced `!`
/// negations — which can cancel ignores — or a new rule file containing negations) marks that
/// file's directory as possibly-exposing. If any ignored entry exists on disk under a
/// possibly-exposing directory, the switch refuses. Rule contents are never echoed and ignored
/// file contents are never read (`--directory` folding only).
pub(crate) fn ignore_exposure_guard(dir: &Path, new_base: &str) -> Result<(), String> {
    let env = &[("GIT_OPTIONAL_LOCKS", "0")];
    let rules = ":(glob)**/.gitignore";
    let mut changed = git_z(dir, &["diff", "--no-renames", "--name-only", "-z", new_base, "--", rules], env)?;
    changed.extend(git_z(dir, &["ls-files", "--others", "--exclude-standard", "-z", "--", rules], env)?);
    changed.sort();
    changed.dedup();
    if changed.is_empty() {
        return Ok(());
    }
    let mut risky_scopes: Vec<String> = Vec::new();
    for path in &changed {
        let disk_lines = read_rule_file_bytes(dir, path)?;
        // Rule files are compared as RAW BYTES line-by-line: no UTF-8 lossy conversion that
        // could silently equate different files.
        // A missing file is a deletion. Other read failures and changes to links
        // must never be treated as proof that a rule is still in effect.
        let literal = &[("GIT_OPTIONAL_LOCKS", "0"), ("GIT_LITERAL_PATHSPECS", "1")];
        let entry = git(dir, &["ls-tree", "-l", new_base, "--", path], literal)?;
        let new_lines = if entry.is_empty() {
            Vec::new()
        } else {
            let mut fields = entry.split_whitespace();
            if !matches!(fields.next(), Some("100644" | "100755"))
                || fields.nth(2).and_then(|s| s.parse::<u64>().ok()).is_none_or(|n| n > 65536)
            {
                return Err(format!("cannot verify changed ignore rule file {path}"));
            }
            let bytes =
                crate::checkpoint::run_git_bytes(dir, &["cat-file", "blob", &format!("{new_base}:{path}")], env, None)?;
            rule_byte_lines(&bytes)
        };
        let disk_lines: Vec<Vec<u8>> = disk_lines.map(|raw| rule_byte_lines(&raw)).unwrap_or_default();
        if disk_lines == new_lines {
            continue;
        }
        let scope = path.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_string());
        // Pure ordered append of lines that cannot cancel an ignore (blank/comment/non-`!`)
        // only ignores more and never exposes anything; every other change is risky.
        let prefix_kept = new_lines.len() >= disk_lines.len() && new_lines[..disk_lines.len()] == disk_lines[..];
        let appended_safe = new_lines.get(disk_lines.len()..).is_some_and(|appended| {
            appended.iter().all(|l| {
                let first = l.iter().find(|&&b| b != b' ' && b != b'\t' && b != b'\r');
                first != Some(&b'!')
            })
        });
        if !(prefix_kept && appended_safe) {
            risky_scopes.push(scope);
        }
    }
    if risky_scopes.is_empty() {
        return Ok(());
    }
    risky_scopes.sort();
    risky_scopes.dedup();
    for scope in &risky_scopes {
        // The scope probe treats its pathspec literally (a scope directory may contain glob
        // metacharacters); `--literal-pathspecs` is a git top-level option, so it rides as env.
        let probe_env = &[("GIT_OPTIONAL_LOCKS", "0"), ("GIT_LITERAL_PATHSPECS", "1")];
        let mut args: Vec<String> = ["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        if !scope.is_empty() {
            args.push("--".into());
            args.push(format!("{scope}/"));
        }
        let exposed: Vec<String> = git_z(dir, &args.iter().map(String::as_str).collect::<Vec<_>>(), probe_env)?;
        if !exposed.is_empty() {
            let sample: Vec<String> = exposed.iter().take(6).map(|s| s.chars().take(80).collect()).collect();
            return Err(format!(
                "refusing to switch tasks in worktree {}: the new baseline changes ignore rules so files currently ignored on disk may become exposed and pollute the next task's candidate (affected: {}; ignored entries present: {}). Check the affected ignore rules before retrying",
                dir.display(),
                risky_scopes
                    .iter()
                    .map(|s| if s.is_empty() { ".".to_string() } else { s.clone() })
                    .collect::<Vec<_>>()
                    .join(", "),
                sample.join(", ")
            ));
        }
    }
    Ok(())
}

/// Preserve covered source edits in a recovery ref. A temporary Git tree represents
/// those edits, so non-forced checkout can remove them without cleaning the disk.
/// Ignored paths are never staged. A conflict restores the prior detached HEAD and
/// index. GC and explicit discard keep their own stricter preflight.
pub(crate) fn refresh_owned_worktree_keep_ignored(
    root: &Path,
    dir: &Path,
    prev_base: &str,
    new_base: &str,
    recovery_id: &str,
    landed_candidate: Option<&Candidate>,
) -> Result<(String, Option<String>), String> {
    validate_owned_worktree(root, dir)?;
    require_hex_sha("base commit", prev_base)?;
    require_hex_sha("base commit", new_base)?;
    ignore_exposure_guard(dir, new_base)?;
    let outcome = save_verified_impl(root, dir, prev_base, recovery_id, landed_candidate, true, None);
    let expected_fp = match &outcome {
        RecoveryOutcome::Clean { fingerprint } | RecoveryOutcome::Complete { fingerprint, .. } => fingerprint.clone(),
        RecoveryOutcome::Incomplete { reference, .. } => {
            let ref_note =
                reference.as_deref().map(|r| format!(" (partial recovery saved in {r})")).unwrap_or_default();
            return Err(format!(
                "refusing to switch tasks in worktree {}: {}{ref_note}",
                dir.display(),
                outcome.summary_reason()
            ));
        }
        RecoveryOutcome::Failed { reason } => {
            return Err(format!("refusing to switch tasks in worktree {}: {reason}", dir.display()));
        }
    };
    let saved_ref = outcome.reference().map(str::to_owned);
    let before = git_head_of(dir)?;
    // Capture the bridge BEFORE the final fingerprint verification so nothing collected
    // after verification can be swept into the bridge and deleted by the checkout. The
    // verification below then proves this tree is exactly what the recovery inspection saw,
    // hence exactly what the recovery ref captured: no ordinary untracked file can skip
    // recovery and still be cleared through the bridge.
    let base_tree = git(dir, &["rev-parse", &format!("{before}^{{tree}}")], &[])?;
    let bridge = match snapshot::working_tree(dir, &before)? {
        ref tree if tree == &base_tree => None,
        tree => Some((tree.clone(), snapshot::snapshot_id(dir, &before, &tree, true)?)),
    };
    let (live_fp, _) = super::inspect_discard_exclude_ignored(dir, prev_base)?;
    if live_fp != expected_fp {
        return Err(format!(
            "refusing to switch tasks in worktree {}: contents changed after safety inspection",
            dir.display()
        ));
    }
    // Owned worktrees are created detached. An attached HEAD would let a bare HEAD update
    // move a user branch — refuse instead of ever touching it.
    if git(dir, &["symbolic-ref", "-q", "HEAD"], &[]).is_ok() {
        return Err(format!(
            "refusing to switch tasks in worktree {}: HEAD is attached to a branch, not detached",
            dir.display()
        ));
    }
    // Scene pieces needed to undo the bridge if the checkout refuses.
    let index_before = git(dir, &["write-tree"], &[])?;
    // Apply the bridge: adopt the captured tree in the index and HEAD. `--no-deref` plus the
    // expected old value make the move conditional and incapable of pushing any branch; Git
    // reads and writes no file contents here.
    if let Some((tree, commit)) = &bridge
        && let Err(err) = git(dir, &["read-tree", tree], &[])
            .and_then(|_| git(dir, &["update-ref", "--no-deref", "HEAD", commit, &before], &[]))
    {
        let restore = git(dir, &["read-tree", &index_before], &[]);
        return Err(format!(
            "worktree {}: bridge update failed, files untouched ({}index restored via Git{}): {err}",
            dir.display(),
            if restore.is_ok() { "" } else { "NOT " },
            restore.err().map(|e| format!(" failed: {e}")).unwrap_or_default()
        ));
    }
    // Git's own untracked/ignored protection decides the switch. No force flags: any leftover
    // untracked or ignored entry in the way of a new-baseline tracked path aborts here.
    if let Err(err) = git(dir, &["checkout", "--no-overwrite-ignore", "--detach", new_base], &[]) {
        let restore_index = git(dir, &["read-tree", &index_before], &[]);
        let restore_head =
            bridge.as_ref().map(|(_, commit)| git(dir, &["update-ref", "--no-deref", "HEAD", &before, commit], &[]));
        let restore_note = match (&restore_index, restore_head.as_ref()) {
            (Ok(_), None) | (Ok(_), Some(Ok(_))) => "index and HEAD restored".to_string(),
            _ => format!(
                "RESTORE INCOMPLETE (index {}: {}): inspect the worktree manually",
                if restore_index.is_ok() { "restored" } else { "NOT restored" },
                restore_index
                    .err()
                    .or_else(|| restore_head.as_ref().and_then(|r| r.as_ref().err()).cloned())
                    .unwrap_or_default()
            ),
        };
        return Err(format!(
            "worktree {} refused the task switch (ignored or untracked files occupy paths the new baseline tracks); files untouched, {}; prior edits preserved in recovery{}: {err}",
            dir.display(),
            restore_note,
            saved_ref.as_deref().map(|r| format!(" {r}")).unwrap_or_default()
        ));
    }
    if git_head_of(dir)? != new_base {
        return Err(format!("worktree {} did not land on {new_base} after checkout", dir.display()));
    }
    write_active_base(dir, new_base);
    let mut notice = format!(
        "Checkout refreshed in place. Tracked edits cleared; ignored and user-protected files left untouched. Base {before} -> {new_base} ({}). Re-read current files before relying on earlier context.",
        baseline_delta(dir, &before, new_base)
    );
    if let Some(ref r) = saved_ref {
        notice.push_str(&format!(" Preserved prior edits in {r}."));
    }
    Ok((notice, saved_ref))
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
    let name = recovery_ref(id.strip_prefix("refs/herdr2/recovery/").unwrap_or(id))?;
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
