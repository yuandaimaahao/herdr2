//! Warm Drove checkout reuse. Ignored build caches stay on disk.
//! A refused switch leaves the old checkout untouched and allocates a fresh one.

use super::types::Delivery;
use crate::worktree::Candidate;
use std::path::{Path, PathBuf};

fn same_checkout(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (Path::new(a).canonicalize(), Path::new(b).canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// Candidate already landed as a branch commit. Manual landings, working-tree
/// landings, and rollbacks still need a recovery snapshot, so they return `None`.
pub(super) fn clean_landed_candidate(delivery: &Delivery) -> Option<Candidate> {
    if delivery.reverted.is_some() {
        return None;
    }
    let landed = delivery.landed.as_ref().filter(|record| !record.manual && !record.worktree_applied)?;
    delivery.candidate.clone().or_else(|| landed.candidate.clone())
}

/// Latest clean landing recorded against `worktree`, if any.
pub(super) fn prior_landed_candidate(deliveries: &[Delivery], worktree: &str) -> Option<Candidate> {
    deliveries.iter().rev().find_map(|delivery| {
        if !same_checkout(&delivery.worktree, worktree) {
            return None;
        }
        clean_landed_candidate(delivery)
    })
}

/// Switch `existing` onto `new_base` without `git clean`. On refusal the old
/// checkout is left as it was and a new detached checkout is created under `fresh_parent`.
pub(super) fn switch_warm_checkout(
    repo_root: &Path,
    existing: &Path,
    prev_base: &str,
    new_base: &str,
    recovery_id: &str,
    landed_candidate: Option<&Candidate>,
    fresh_parent: &Path,
) -> Result<(PathBuf, String), String> {
    match crate::worktree::refresh_owned_worktree_keep_ignored(
        repo_root,
        existing,
        prev_base,
        new_base,
        recovery_id,
        landed_candidate,
    ) {
        Ok((notice, _)) => Ok((existing.to_path_buf(), notice)),
        Err(reason) => {
            eprintln!(
                "drove: warm checkout {} refused in-place switch ({reason}); leaving it untouched and allocating a fresh checkout",
                existing.display()
            );
            let owned = crate::worktree::create_at(repo_root, fresh_parent, new_base)?;
            Ok((owned.dir, format!("New isolated checkout at base {new_base}. Read current files.")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{FileChange, LandedRecord};

    fn sha(fill: char) -> String {
        fill.to_string().repeat(40)
    }

    fn candidate(commit: &str) -> Candidate {
        Candidate {
            provider_repos: Default::default(),
            multi_repo: None,
            base_commit: sha('b'),
            snapshot_parent: None,
            commit: commit.into(),
            tree: sha('c'),
            target_branch: "main".into(),
            branch: None,
            changed_files: vec![crate::worktree::ChangedFile {
                path: "src/lib.rs".into(),
                change: FileChange::Modified,
            }],
        }
    }

    fn delivery(worktree: &str, landed: Option<LandedRecord>, pin: Option<Candidate>) -> Delivery {
        Delivery {
            worktree: worktree.into(),
            base: sha('b'),
            branch: "main".into(),
            attempt_id: "att".into(),
            worker_id: "wrk".into(),
            candidate: pin,
            provider_hash: None,
            provider_base: None,
            refresh_required: false,
            integration_interrupted: None,
            landed,
            reverted: None,
            prior_evidence: Vec::new(),
        }
    }

    fn landed(manual: bool, worktree_applied: bool, commit: &str) -> LandedRecord {
        LandedRecord {
            base_commit: sha('b'),
            landed_commit: sha('d'),
            target_branch: "main".into(),
            manual,
            auto_revert_safe: !manual,
            candidate: Some(candidate(commit)),
            worktree_applied,
        }
    }

    #[test]
    fn clean_branch_landing_supplies_its_candidate_and_other_landings_do_not() {
        let pin = candidate(&sha('1'));
        let clean = delivery("/wt/a", Some(landed(false, false, &sha('2'))), Some(pin.clone()));
        assert_eq!(clean_landed_candidate(&clean).as_ref().map(|c| c.commit.as_str()), Some(pin.commit.as_str()));

        let from_record = delivery("/wt/a", Some(landed(false, false, &sha('2'))), None);
        assert_eq!(clean_landed_candidate(&from_record).as_ref().map(|c| c.commit.as_str()), Some(sha('2').as_str()));
        assert!(
            clean_landed_candidate(&delivery("/wt/a", Some(landed(true, false, &sha('2'))), Some(pin.clone())))
                .is_none()
        );
        assert!(
            clean_landed_candidate(&delivery("/wt/a", Some(landed(false, true, &sha('2'))), Some(pin.clone())))
                .is_none()
        );
        assert!(clean_landed_candidate(&delivery("/wt/a", None, Some(pin.clone()))).is_none());
        let mut rolled_back = delivery("/wt/a", Some(landed(false, false, &sha('2'))), Some(pin));
        rolled_back.reverted = Some("rev_1".into());
        assert!(clean_landed_candidate(&rolled_back).is_none());

        let older = delivery("/wt/a", Some(landed(false, false, &sha('3'))), Some(candidate(&sha('3'))));
        let other = delivery("/wt/b", Some(landed(false, false, &sha('5'))), Some(candidate(&sha('5'))));
        let picked = prior_landed_candidate(&[other, older], "/wt/a").unwrap();
        assert_eq!(picked.commit, sha('3'));
        let latest = delivery("/wt/a", Some(landed(false, false, &sha('4'))), Some(candidate(&sha('4'))));
        let picked = prior_landed_candidate(&[latest], "/wt/a").unwrap();
        assert_eq!(picked.commit, sha('4'));
        assert!(prior_landed_candidate(&[], "/wt/missing").is_none());
    }
}
