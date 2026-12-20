//! Sequential owner-side merge for a validated multi-repository Pair candidate.
//!
//! Each repository is integrated independently through the normal per-repository merge guard.
//! There is deliberately no cross-repository atomicity or automatic rollback: a later failure
//! reports the exact per-repository outcome while earlier repositories remain landed.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::candidate::MultiRepoCandidateRepo;
use crate::worktree::{self as wt, MergeOutcome};

/// Per-repository outcome of a sequential multi-repository merge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MultiRepoMergeOutcome {
    pub logical_name: String,
    pub origin_root: String,
    pub base_commit: String,
    pub commit: String,
    pub branch: String,
    pub target_branch: String,
    /// `"merged" | "already_merged" | "unchanged" | "manual_required" | "error"`.
    pub status: String,
    /// True when this repository required no remaining integration action.
    pub merged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight: Option<wt::rebase::MergePreflight>,
}

fn target_branch_head(repo_root: &std::path::Path, branch: &str) -> Result<String, String> {
    wt::git(repo_root, &["rev-parse", "--verify", &format!("refs/heads/{branch}")], &[])
        .map_err(|e| format!("target branch {branch} is unavailable: {e}"))
}

/// Integrates every repository of a multi-repository candidate sequentially in logical-name
/// order. One repository failing never rolls back earlier repositories and never blocks the
/// remaining independent repositories from being attempted.
pub fn merge_multi_repo_candidate(repos: &[MultiRepoCandidateRepo]) -> Vec<MultiRepoMergeOutcome> {
    repos.iter().map(merge_one_repo).collect()
}

fn merge_one_repo(repo: &MultiRepoCandidateRepo) -> MultiRepoMergeOutcome {
    let mut outcome = MultiRepoMergeOutcome {
        logical_name: repo.logical_name.clone(),
        origin_root: repo.origin_root.to_string_lossy().into_owned(),
        base_commit: repo.base_commit.clone(),
        commit: repo.commit.clone(),
        branch: repo.branch.clone(),
        target_branch: repo.target_branch.clone(),
        status: "error".into(),
        merged: false,
        landed_commit: None,
        reason: None,
        files: Vec::new(),
        preflight: None,
    };
    if repo.commit == repo.base_commit && repo.changed_files.is_empty() {
        outcome.status = "unchanged".into();
        outcome.merged = true;
        return outcome;
    }
    if let Ok(norm) = wt::normalize_owner(&repo.origin_root)
        && norm.branch.as_deref() == Some(repo.target_branch.as_str())
        && norm.head == repo.commit
    {
        match target_branch_head(&repo.origin_root, &repo.target_branch) {
            Ok(head) if head == repo.commit => {
                outcome.status = "already_merged".into();
                outcome.merged = true;
                outcome.landed_commit = Some(repo.commit.clone());
                return outcome;
            }
            Ok(head) => {
                outcome.reason = Some(format!(
                    "target branch {} is at {head}, not the previously landed commit {}",
                    repo.target_branch, repo.commit
                ));
                return outcome;
            }
            Err(e) => {
                outcome.reason = Some(e);
                return outcome;
            }
        }
    }
    let single = wt::Candidate {
        provider_repos: Default::default(),
        multi_repo: None,
        base_commit: repo.base_commit.clone(),
        snapshot_parent: None,
        commit: repo.commit.clone(),
        tree: repo.tree.clone(),
        target_branch: repo.target_branch.clone(),
        branch: Some(repo.branch.clone()),
        changed_files: repo.changed_files.clone(),
    };
    match wt::merge_candidate(&repo.origin_root, &single) {
        Ok(MergeOutcome::Merged { landed_commit, target_branch }) => {
            outcome.target_branch = target_branch.clone();
            match target_branch_head(&repo.origin_root, &target_branch) {
                Ok(head) if head == landed_commit => {
                    outcome.status = "merged".into();
                    outcome.merged = true;
                    outcome.landed_commit = Some(landed_commit);
                }
                Ok(head) => {
                    outcome.status = "error".into();
                    outcome.merged = false;
                    outcome.reason =
                        Some(format!("merge reported {landed_commit} but target branch {target_branch} is at {head}"));
                }
                Err(e) => {
                    outcome.status = "error".into();
                    outcome.merged = false;
                    outcome.reason = Some(e);
                }
            }
        }
        Ok(MergeOutcome::AppliedToWorktree { .. }) => {
            outcome.status = "error".into();
            outcome.merged = false;
            outcome.reason = Some(
                "multi-repository candidates require commit-mode task branches; snapshot delivery is not supported"
                    .into(),
            );
        }
        Ok(MergeOutcome::ManualRequired { reason, files, preflight }) => {
            outcome.status = "manual_required".into();
            outcome.merged = false;
            outcome.reason = Some(reason);
            outcome.files = files;
            outcome.preflight = preflight;
        }
        Err(e) => {
            outcome.status = "error".into();
            outcome.merged = false;
            outcome.reason = Some(e);
        }
    }
    outcome
}
