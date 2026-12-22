//! Shared checkout identity, coverage and last-moment fingerprint checks.
//! Callers validate their private root and exclude active users before entering.
use crate::worktree::{self, provider};
use std::{collections::BTreeSet, path::Path};

pub(crate) enum ReleaseOutcome {
    Released {
        recovery_ref: Option<String>,
    },
    Quarantined {
        recovery_ref: Option<String>,
        uncovered: Vec<worktree::UncoveredPath>,
        fingerprint: Option<String>,
        reason: String,
    },
    NeedsAttention {
        reason: String,
    },
    Retryable {
        reason: String,
    },
}

pub(crate) const EMPTY_DIR_MARKER: &str = "empty_dir=1";

/// Returns `true` only when `dir` is a real (non-symlink) directory with zero entries.
pub(crate) fn is_empty_non_symlink_dir(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir())
        && std::fs::read_dir(dir).is_ok_and(|mut it| it.next().is_none())
}

/// Removes an empty non-symlink directory (treating already-removed as `Ok(())`).
pub(crate) fn remove_empty_dir(dir: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot stat empty checkout directory: {e}")),
        Ok(meta) if !meta.is_dir() => return Err("refusing to remove symlink or non-directory checkout path".into()),
        Ok(_) => {}
    }
    if !std::fs::read_dir(dir).is_ok_and(|mut it| it.next().is_none()) {
        return Err("checkout directory is no longer empty; preserving for manual inspection".into());
    }
    match std::fs::remove_dir(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot remove empty checkout directory: {e}")),
    }
}

// Read the private marker without launching Git under either registry lock. The reaper
// independently verifies Git registration and resolves the marker again before removal.
pub(crate) fn marker(dir: &Path) -> Result<String, String> {
    let dot = dir.join(".git");
    if dir.is_symlink() || dot.is_symlink() || !dot.is_file() {
        return Err("invalid checkout path".into());
    }
    let pointer = std::fs::read_to_string(dot).map_err(|e| e.to_string())?;
    let admin = pointer.trim_end().strip_prefix("gitdir: ").ok_or("missing gitdir")?;
    let file = dir.join(admin).join(worktree::OWNERSHIP_MARKER);
    if file.is_symlink() || !file.is_file() {
        return Err("missing private ownership marker".into());
    }
    std::fs::read_to_string(file).map_err(|e| e.to_string())
}

pub(crate) fn marker_repo(body: &str) -> Option<String> {
    body.lines().find_map(|l| l.strip_prefix("repo=").map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
}

pub(crate) fn path_within(child: &str, base: &Path) -> bool {
    let child_path = Path::new(child);
    if child_path.starts_with(base) {
        return true;
    }
    let Ok(child_canon) = child_path.canonicalize() else { return false };
    let base_canon = base.canonicalize().unwrap_or_else(|_| base.to_path_buf());
    child_canon.starts_with(base_canon)
}

pub(crate) fn terminal_occupies(t: &crate::terminals::Terminal, path: &str) -> bool {
    let p = Path::new(path);
    if path_within(&t.cwd, p) {
        return true;
    }
    if t.last_cwd.as_deref().is_some_and(|c| !c.is_empty() && path_within(c, p)) {
        return true;
    }
    if t.foreground.as_ref().is_some_and(|f| !f.cwd.is_empty() && path_within(&f.cwd, p)) {
        return true;
    }
    false
}

/// Checks whether a local non-Git Provider checkout contains any extra files not accounted for by
/// the provider's own `status` / `changedFiles` report.
fn find_uncovered_provider_files(
    owner: &Path,
    dir: &Path,
    id: &str,
    index_recovery: bool,
) -> Result<Vec<worktree::UncoveredPath>, String> {
    let live = provider::live(owner, dir, id, None)?;
    if provider::verify_overlay(dir, &live.files, index_recovery)? {
        return Ok(Vec::new());
    }
    let covered_names: BTreeSet<String> = live
        .files
        .iter()
        .flat_map(|f| {
            let norm = f.path.trim_start_matches("./").replace('\\', "/");
            let mut keys = vec![norm.clone()];
            if let Some((_, rest)) = norm.split_once('/') {
                keys.push(rest.to_string());
            }
            keys
        })
        .collect();

    let mut uncovered = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((cur, prefix)) = stack.pop() {
        let entries = std::fs::read_dir(&cur).map_err(|e| format!("scan provider checkout: {e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("read provider entry: {e}"))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                continue;
            }
            let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("stat {rel}: {e}"))?;
            if meta.is_symlink() {
                uncovered.push(worktree::UncoveredPath { path: rel, reason: "symlink".into() });
            } else if meta.is_dir() {
                stack.push((path, rel));
            } else if !covered_names.contains(&rel) {
                uncovered.push(worktree::UncoveredPath { path: rel, reason: "uncovered_provider_file".into() });
            }
        }
    }
    uncovered.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(uncovered)
}

pub(crate) struct Release<'a> {
    pub owner: &'a str,
    pub repo_root: Option<&'a str>,
    pub marker: &'a str,
    pub base: Option<&'a str>,
    pub landed_candidate: Option<&'a worktree::Candidate>,
    pub provider_concluded: bool,
    pub force_discard: bool,
    pub recovery_id: String,
}
impl Release<'_> {
    pub fn run(self, dir: &Path) -> ReleaseOutcome {
        self.run_cancellable(dir, None)
    }

    pub fn run_cancellable(self, dir: &Path, cancel: Option<&std::sync::atomic::AtomicBool>) -> ReleaseOutcome {
        let is_provider = provider::managed(dir) || self.marker.starts_with("provider=");
        let missing = dir.symlink_metadata().err().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        if missing {
            if !is_provider {
                return ReleaseOutcome::Released { recovery_ref: None };
            }
            return ReleaseOutcome::NeedsAttention {
                reason: "provider checkout directory is missing locally; preserving for manual inspection without remote release"
                    .into(),
            };
        }
        if is_provider {
            let Some(id) = crate::worktree::provider::marker_id(self.marker) else {
                return ReleaseOutcome::NeedsAttention { reason: "missing Provider ownership marker".into() };
            };
            let owner = Path::new(self.owner);
            if !self.force_discard {
                let caps = crate::worktree::provider::capabilities(owner);
                let has_v2_safe_release =
                    caps.iter().any(|c| c == "inspect-release") && caps.iter().any(|c| c == "release-if-unchanged");
                if has_v2_safe_release {
                    let insp = match crate::worktree::provider::inspect_release(owner, id, dir) {
                        Ok(i) => i,
                        Err(e) => {
                            return ReleaseOutcome::Quarantined {
                                recovery_ref: None,
                                uncovered: Vec::new(),
                                fingerprint: None,
                                reason: format!("Provider inspect-release failed: {e}"),
                            };
                        }
                    };
                    let mut extra = match find_uncovered_provider_files(
                        owner,
                        dir,
                        id,
                        !insp.clean && caps.iter().any(|c| c == "recovery-manifest"),
                    ) {
                        Ok(list) => list,
                        Err(e) => {
                            return ReleaseOutcome::Quarantined {
                                recovery_ref: None,
                                uncovered: insp.uncovered,
                                fingerprint: (!insp.fingerprint.is_empty()).then_some(insp.fingerprint),
                                reason: format!("unable to verify Provider directory coverage: {e}"),
                            };
                        }
                    };
                    let mut all_uncovered = insp.uncovered;
                    for u in extra.drain(..) {
                        if !all_uncovered.iter().any(|e| e.path == u.path) {
                            all_uncovered.push(u);
                        }
                    }
                    if !all_uncovered.is_empty() {
                        return ReleaseOutcome::Quarantined {
                            recovery_ref: None,
                            uncovered: all_uncovered,
                            fingerprint: (!insp.fingerprint.is_empty()).then_some(insp.fingerprint),
                            reason: "Provider checkout contains uncovered files".into(),
                        };
                    }
                    let mut saved_ref = None;
                    let mut expected_fp = insp.fingerprint;
                    if !insp.clean {
                        if !caps.iter().any(|c| c == "save-recovery") {
                            return ReleaseOutcome::Quarantined {
                                recovery_ref: None,
                                uncovered: Vec::new(),
                                fingerprint: (!expected_fp.is_empty()).then_some(expected_fp),
                                reason: "Provider checkout is dirty and provider lacks save-recovery".into(),
                            };
                        }
                        match crate::worktree::provider::save_recovery(owner, id, dir) {
                            Ok(saved) if saved.complete && saved.uncovered.is_empty() => {
                                saved_ref = saved.reference;
                                if !saved.fingerprint.is_empty() {
                                    expected_fp = saved.fingerprint;
                                }
                            }
                            Ok(saved) => {
                                return ReleaseOutcome::Quarantined {
                                    recovery_ref: saved.reference,
                                    uncovered: saved.uncovered,
                                    fingerprint: (!saved.fingerprint.is_empty()).then_some(saved.fingerprint),
                                    reason: "Provider save-recovery did not cover all changes".into(),
                                };
                            }
                            Err(e) => {
                                return ReleaseOutcome::Retryable {
                                    reason: format!("Provider save-recovery failed: {e}"),
                                };
                            }
                        }
                    }
                    return match crate::worktree::provider::release_if_unchanged(owner, id, dir, &expected_fp) {
                        Ok(res) if res.released && res.failed_repos.is_empty() => {
                            ReleaseOutcome::Released { recovery_ref: saved_ref }
                        }
                        Ok(res) if !res.failed_repos.is_empty() => ReleaseOutcome::Retryable {
                            reason: format!(
                                "Provider partial release failed for repos: {} ({})",
                                res.failed_repos.join(", "),
                                res.reason.as_deref().unwrap_or("retryable")
                            ),
                        },
                        Ok(res) => ReleaseOutcome::Quarantined {
                            recovery_ref: saved_ref,
                            uncovered: Vec::new(),
                            fingerprint: (!expected_fp.is_empty()).then_some(expected_fp),
                            reason: res
                                .reason
                                .unwrap_or_else(|| "Provider checkout changed before release-if-unchanged".into()),
                        },
                        Err(e) => {
                            ReleaseOutcome::Retryable { reason: format!("Provider release-if-unchanged failed: {e}") }
                        }
                    };
                }
                if !self.provider_concluded {
                    return ReleaseOutcome::Quarantined {
                        recovery_ref: None,
                        uncovered: Vec::new(),
                        fingerprint: None,
                        reason: "Provider checkout has unresolved or kept work without full recovery verification"
                            .into(),
                    };
                }
                if let Err(e) = provider::action(owner, "check", id, Some(dir)) {
                    return ReleaseOutcome::Quarantined {
                        recovery_ref: None,
                        uncovered: Vec::new(),
                        fingerprint: None,
                        reason: format!("Provider checkout drifted since conclusion: {e}"),
                    };
                }
                match find_uncovered_provider_files(owner, dir, id, false) {
                    Ok(extra) if !extra.is_empty() => {
                        return ReleaseOutcome::Quarantined {
                            recovery_ref: None,
                            uncovered: extra,
                            fingerprint: None,
                            reason: "Provider checkout contains extra files not covered by provider snapshot".into(),
                        };
                    }
                    Err(e) => {
                        return ReleaseOutcome::Quarantined {
                            recovery_ref: None,
                            uncovered: Vec::new(),
                            fingerprint: None,
                            reason: format!("unable to verify Provider directory coverage: {e}"),
                        };
                    }
                    Ok(_) => {}
                }
            }
            return match provider::action(owner, "release", id, Some(dir)) {
                Ok(()) => ReleaseOutcome::Released { recovery_ref: None },
                Err(e) => ReleaseOutcome::Retryable { reason: format!("provider release failed: {e}") },
            };
        }

        // Standard Git worktree: resolve owner repo root (falling back to cached repo_root if a
        // subdirectory owner was removed while the repository itself still exists).
        let root = match worktree::normalize_owner(Path::new(self.owner)) {
            Ok(o) => o.repo_root,
            Err(owner_err) => match self.repo_root.and_then(|r| worktree::normalize_owner(Path::new(r)).ok()) {
                Some(o) => o.repo_root,
                None => {
                    return ReleaseOutcome::NeedsAttention {
                        reason: format!("owner repository unavailable ({owner_err}); preserving checkout"),
                    };
                }
            },
        };
        if let Err(e) = worktree::validate_owned_worktree(&root, dir) {
            return ReleaseOutcome::NeedsAttention { reason: e };
        }
        let live_marker = match marker(dir) {
            Ok(m) => m,
            Err(e) => return ReleaseOutcome::NeedsAttention { reason: e },
        };
        if self.marker.is_empty()
            || live_marker != self.marker
            || !self.marker.starts_with(&format!("repo={}\n", root.display()))
        {
            return ReleaseOutcome::NeedsAttention { reason: "checkout ownership changed".into() };
        }

        let mut saved_ref = None;
        if !self.force_discard {
            let base = match worktree::reuse::read_active_base(dir).or_else(|| self.base.map(str::to_owned)) {
                Some(b) => b,
                None => return ReleaseOutcome::NeedsAttention { reason: "missing recovery base".into() },
            };
            let outcome = worktree::reuse::save_verified_cancellable(
                &root,
                dir,
                &base,
                &self.recovery_id,
                self.landed_candidate,
                cancel,
            );
            match outcome {
                worktree::RecoveryOutcome::Clean { fingerprint } => {
                    if worktree::revert::inspect_discard_cancellable(dir, &base, cancel)
                        .map(|(fp, _)| fp)
                        .ok()
                        .as_deref()
                        != Some(fingerprint.as_str())
                    {
                        return ReleaseOutcome::Retryable {
                            reason: "worktree changed after clean safety inspection".into(),
                        };
                    }
                }
                worktree::RecoveryOutcome::Complete { reference, fingerprint } => {
                    if worktree::revert::inspect_discard_cancellable(dir, &base, cancel)
                        .map(|(fp, _)| fp)
                        .ok()
                        .as_deref()
                        != Some(fingerprint.as_str())
                    {
                        return ReleaseOutcome::Retryable {
                            reason: format!("worktree changed after saving recovery ref {reference}"),
                        };
                    }
                    saved_ref = Some(reference);
                }
                worktree::RecoveryOutcome::Incomplete { reference, fingerprint, uncovered } => {
                    let reason = worktree::RecoveryOutcome::Incomplete {
                        reference: reference.clone(),
                        fingerprint: String::new(),
                        uncovered: uncovered.clone(),
                    }
                    .summary_reason();
                    return ReleaseOutcome::Quarantined {
                        recovery_ref: reference,
                        uncovered,
                        fingerprint: Some(fingerprint),
                        reason,
                    };
                }
                worktree::RecoveryOutcome::Failed { reason } => {
                    return ReleaseOutcome::Retryable { reason: format!("recovery inspection failed: {reason}") };
                }
            }
        }

        match worktree::discard_owned_worktree(&root, dir) {
            Ok(()) => ReleaseOutcome::Released { recovery_ref: saved_ref },
            Err(e) => ReleaseOutcome::Retryable { reason: e },
        }
    }
}
