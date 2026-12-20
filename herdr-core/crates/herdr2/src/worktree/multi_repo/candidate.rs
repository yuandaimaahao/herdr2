//! Multi-repository Pair candidate model, builder and strict validator.
//!
//! A task-level aggregate checkout is turned into one per-repository branch candidate while
//! preserving each repository's real branch HEAD commit and tree. The aggregate `Candidate`
//! keeps the single-repository wire shape: top-level `base_commit`, `commit` and `tree` are
//! stable SHA-256 digests over the per-repository evidence, `changed_files` uses
//! `<logical_name>/<path>` aggregate paths, and the per-repository details live in the optional
//! `multi_repo` field. Generation is read-only: it inspects Git state but never mutates refs,
//! HEAD, the index or worktrees.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::task::{self, MultiRepoTaskCheckoutEntry, MultiRepoTaskCheckoutManifest};
use super::{validate_relative_path, validate_session_tag};
use crate::worktree as wt;

/// Synthetic top-level target branch marker for aggregate multi-repository candidates.
pub(crate) const MULTI_REPO_CANDIDATE_TARGET_BRANCH: &str = "herdr2/multi-repo";

const DIGEST_SCHEMA: &str = "herdr2.multi_repo_candidate.v1";

/// One repository's evidence inside a multi-repository candidate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MultiRepoCandidateRepo {
    /// Stable workspace-relative logical name reported by local repository discovery.
    pub logical_name: String,
    /// Canonical absolute origin repository root.
    pub origin_root: PathBuf,
    /// Workspace-relative repository path using `/` separators.
    pub relative_path: String,
    /// Origin commit the task branch and worktree started from.
    pub base_commit: String,
    /// Original task branch HEAD commit preserved for this repository.
    pub commit: String,
    /// Tree SHA of the task branch HEAD commit.
    pub tree: String,
    /// Checked-out target branch of the origin repository.
    pub target_branch: String,
    /// Core-owned task branch checked out in the worktree.
    pub branch: String,
    /// Repo-relative changed files relative to `base_commit`, sorted by path.
    pub changed_files: Vec<wt::ChangedFile>,
}

/// Per-repository evidence attached to an aggregate multi-repository `Candidate`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MultiRepoCandidate {
    /// Canonical absolute non-Git workspace root.
    pub workspace_root: PathBuf,
    /// Session tag of the task checkout the candidate came from.
    pub session_tag: String,
    /// Task id embedded in every repository's Core-owned task branch.
    pub task_id: String,
    /// Per-repository candidates, sorted by logical name.
    pub repos: Vec<MultiRepoCandidateRepo>,
}

/// Builds an aggregate multi-repository candidate from an already-created task checkout manifest.
///
/// Validates the persisted checkout manifest, ownership markers, branch attachment, clean
/// worktrees and linear branch history. Returns `Ok(None)` when no repository has changes.
/// Read-only; never creates or mutates commits, refs, index or worktree files.
pub(crate) fn build_multi_repo_candidate(
    manifest: &MultiRepoTaskCheckoutManifest,
) -> Result<Option<wt::Candidate>, String> {
    let persisted = task::validate_multi_repo_task_checkout_for_candidate(&manifest.session_root)?;
    if persisted != *manifest {
        return Err("task checkout manifest does not match the persisted task checkout manifest".into());
    }
    build_candidate_from_validated_checkout(&persisted)
}

/// Convenience entry point that loads and validates the task checkout from `session_root`, then
/// builds its aggregate multi-repository candidate.
pub(crate) fn build_multi_repo_candidate_at(session_root: &Path) -> Result<Option<wt::Candidate>, String> {
    let manifest = task::validate_multi_repo_task_checkout_for_candidate(session_root)?;
    build_candidate_from_validated_checkout(&manifest)
}

fn build_candidate_from_validated_checkout(
    manifest: &MultiRepoTaskCheckoutManifest,
) -> Result<Option<wt::Candidate>, String> {
    let mut entries: Vec<&MultiRepoTaskCheckoutEntry> = manifest.repos.iter().collect();
    entries.sort_by(|a, b| a.logical_name.cmp(&b.logical_name));
    let mut repos = Vec::with_capacity(entries.len());
    let mut changed_map: BTreeMap<String, wt::FileChange> = BTreeMap::new();

    for entry in entries {
        validate_relative_path(&entry.logical_name, "logical repository name")?;
        validate_relative_path(&entry.relative_path, "repository relative path")?;
        if let Some(reason) = wt::clean_worktree_reason(&entry.worktree_path) {
            return Err(format!(
                "task worktree for {} ({}) is not clean: {reason}",
                entry.logical_name,
                entry.worktree_path.display()
            ));
        }
        wt::git(&entry.origin_root, &["rev-parse", "--verify", &format!("{}^{{commit}}", entry.base_head)], &[])
            .map_err(|e| format!("recorded base {} is unavailable for {}: {e}", entry.base_head, entry.logical_name))?;
        let refname = format!("refs/heads/{}", entry.branch);
        let head = wt::git_head_of(&entry.worktree_path)?;
        wt::require_hex_sha("task branch HEAD", &head)?;
        let branch_sha = wt::git(&entry.origin_root, &["rev-parse", "--verify", &refname], &[])
            .map_err(|e| format!("task branch {} for {} is missing: {e}", entry.branch, entry.logical_name))?;
        if branch_sha != head {
            return Err(format!(
                "task branch {} for {} moved from worktree HEAD {} to {}",
                entry.branch, entry.logical_name, head, branch_sha
            ));
        }
        if head != entry.base_head {
            if !wt::branch::is_ancestor(&entry.worktree_path, &entry.base_head, &head)? {
                return Err(format!(
                    "task branch {} for {} moved away from recorded base {} to {}",
                    entry.branch, entry.logical_name, entry.base_head, head
                ));
            }
            let range = format!("{}..{}", entry.base_head, head);
            let parents = wt::git(&entry.worktree_path, &["rev-list", "--parents", &range], &[])?;
            for line in parents.lines() {
                if line.split_whitespace().count() != 2 {
                    let sha = line.split_whitespace().next().unwrap_or("?");
                    return Err(format!(
                        "task branch {} for {} contains a merge commit ({sha}); keep the chain linear",
                        entry.branch, entry.logical_name
                    ));
                }
            }
        }
        let tree = wt::git(&entry.worktree_path, &["rev-parse", "--verify", &format!("{head}^{{tree}}")], &[])
            .map_err(|e| format!("failed resolving tree for {} at {head}: {e}", entry.logical_name))?;
        wt::require_hex_sha("candidate tree", &tree)?;
        let mut changed_files = wt::changed_files_between(&entry.worktree_path, &entry.base_head, &tree)
            .map_err(|e| format!("failed computing changed files for {}: {e}", entry.logical_name))?;
        changed_files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut seen_paths = BTreeSet::new();
        for file in &changed_files {
            validate_relative_path(&file.path, "changed file path")?;
            if !seen_paths.insert(file.path.clone()) {
                return Err(format!("duplicate changed file path {} in {}", file.path, entry.logical_name));
            }
            let aggregate_path = format!("{}/{}", entry.logical_name, file.path);
            validate_relative_path(&aggregate_path, "aggregate changed file path")?;
            if changed_map.insert(aggregate_path.clone(), file.change).is_some() {
                return Err(format!("duplicate aggregate changed file path: {aggregate_path}"));
            }
        }
        let target_branch = wt::git(&entry.origin_root, &["branch", "--show-current"], &[])?;
        if target_branch.is_empty() {
            return Err(format!(
                "origin repository {} for {} has a detached HEAD; check out its target branch",
                entry.origin_root.display(),
                entry.logical_name
            ));
        }
        wt::require_branch_name(&target_branch)?;
        if target_branch == entry.branch {
            return Err(format!(
                "target branch for {} must differ from its task branch {}",
                entry.logical_name, entry.branch
            ));
        }
        repos.push(MultiRepoCandidateRepo {
            logical_name: entry.logical_name.clone(),
            origin_root: entry.origin_root.clone(),
            relative_path: entry.relative_path.clone(),
            base_commit: entry.base_head.clone(),
            commit: head,
            tree,
            target_branch,
            branch: entry.branch.clone(),
            changed_files,
        });
    }

    if changed_map.is_empty() {
        return Ok(None);
    }
    let changed_files: Vec<wt::ChangedFile> =
        changed_map.into_iter().map(|(path, change)| wt::ChangedFile { path, change }).collect();
    let multi = MultiRepoCandidate {
        workspace_root: manifest.workspace_root.clone(),
        session_tag: manifest.session_tag.clone(),
        task_id: manifest.task_id.clone(),
        repos,
    };
    let (base_digest, commit_digest, tree_digest) = candidate_digests(&multi)?;
    let candidate = wt::Candidate {
        provider_repos: Default::default(),
        multi_repo: Some(multi),
        base_commit: base_digest,
        snapshot_parent: None,
        commit: commit_digest,
        tree: tree_digest,
        target_branch: MULTI_REPO_CANDIDATE_TARGET_BRANCH.to_string(),
        branch: None,
        changed_files,
    };
    validate_multi_repo_candidate(&candidate)?;
    Ok(Some(candidate))
}

/// Aggregate changed files for `current` relative to `previous` (or the recorded base when
/// `previous` is `None`). Paths are prefixed with each repository's `logical_name` and sorted.
pub(crate) fn multi_repo_changed_files_between(
    previous: Option<&wt::Candidate>,
    current: &wt::Candidate,
) -> Result<Vec<wt::ChangedFile>, String> {
    validate_multi_repo_candidate(current)?;
    let current_multi = current.multi_repo.as_ref().ok_or("candidate is not a multi-repository candidate")?;
    let Some(previous) = previous else {
        return Ok(current.changed_files.clone());
    };
    validate_multi_repo_candidate(previous)?;
    let previous_multi = previous.multi_repo.as_ref().ok_or("baseline candidate is not multi-repository")?;
    let mut changed: BTreeMap<String, wt::FileChange> = BTreeMap::new();
    for repo in &current_multi.repos {
        let previous_repo = previous_multi
            .repos
            .iter()
            .find(|entry| entry.logical_name == repo.logical_name)
            .ok_or_else(|| format!("baseline candidate is missing repository {}", repo.logical_name))?;
        if previous_repo.relative_path != repo.relative_path || previous_repo.origin_root != repo.origin_root {
            return Err(format!("baseline repository {} does not match the current candidate", repo.logical_name));
        }
        if previous_repo.commit == repo.commit {
            continue;
        }
        let files = wt::changed_files_between(&repo.origin_root, &previous_repo.commit, &repo.commit)
            .map_err(|e| format!("failed computing changed files for {}: {e}", repo.logical_name))?;
        for file in files {
            validate_relative_path(&file.path, "changed file path")?;
            let path = format!("{}/{}", repo.logical_name, file.path);
            validate_relative_path(&path, "aggregate changed file path")?;
            if changed.insert(path.clone(), file.change).is_some() {
                return Err(format!("duplicate aggregate changed file path: {path}"));
            }
        }
    }
    Ok(changed.into_iter().map(|(path, change)| wt::ChangedFile { path, change }).collect())
}

/// Generates a reviewable aggregate unified diff for a multi-repository candidate.
///
/// `from` is the previous aggregate candidate for an attempt-only rework delta (`None` diffs each
/// repository's recorded base to its candidate commit). `path` optionally filters to one
/// aggregate `<logical_name>` or `<logical_name>/<repo-relative-path>`. Headers are prefixed with
/// each repository's `logical_name` so identical relative paths never collide. Read-only.
pub(crate) fn multi_repo_candidate_patch(
    candidate: &wt::Candidate,
    from: Option<&wt::Candidate>,
    path: Option<&str>,
) -> Result<String, String> {
    validate_multi_repo_candidate(candidate)?;
    let multi = candidate.multi_repo.as_ref().ok_or("candidate is not a multi-repository candidate")?;
    let previous = match from {
        Some(previous) => {
            validate_multi_repo_candidate(previous)?;
            Some(previous.multi_repo.as_ref().ok_or("baseline candidate is not multi-repository")?)
        }
        None => None,
    };
    let filter = path
        .map(|value| value.trim().trim_start_matches("./").trim_end_matches('/'))
        .filter(|value| !value.is_empty() && *value != ".");
    if let Some(filter) = filter {
        validate_relative_path(filter, "diff path filter")?;
    }
    let mut patch = String::new();
    for repo in &multi.repos {
        let repo_filter = match filter {
            None => None,
            Some(filter) if filter == repo.logical_name => None,
            Some(filter) => match filter.strip_prefix(&format!("{}/", repo.logical_name)) {
                Some(rest) if !rest.is_empty() => Some(rest),
                _ => continue,
            },
        };
        let from_commit = match previous {
            Some(previous) => {
                let previous_repo = previous
                    .repos
                    .iter()
                    .find(|entry| entry.logical_name == repo.logical_name)
                    .ok_or_else(|| format!("baseline candidate is missing repository {}", repo.logical_name))?;
                if previous_repo.relative_path != repo.relative_path || previous_repo.origin_root != repo.origin_root {
                    return Err(format!(
                        "baseline repository {} does not match the current candidate",
                        repo.logical_name
                    ));
                }
                previous_repo.commit.as_str()
            }
            None => repo.base_commit.as_str(),
        };
        if from_commit == repo.commit {
            continue;
        }
        let src_prefix = format!("--src-prefix=a/{}/", repo.logical_name);
        let dst_prefix = format!("--dst-prefix=b/{}/", repo.logical_name);
        let mut args: Vec<&str> = vec![
            "-c",
            "core.autocrlf=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            &src_prefix,
            &dst_prefix,
            from_commit,
            &repo.commit,
        ];
        if let Some(repo_filter) = repo_filter {
            args.push("--");
            args.push(repo_filter);
        }
        let bytes = crate::checkpoint::run_git_bytes(&repo.origin_root, &args, &[], None)
            .map_err(|e| format!("failed generating diff for {}: {e}", repo.logical_name))?;
        if bytes.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        if !patch.is_empty() && !patch.ends_with('\n') {
            patch.push('\n');
        }
        patch.push_str(&text);
    }
    Ok(patch.trim_end().to_string())
}

#[derive(Serialize)]
struct DigestEnvelope<'a, T: Serialize> {
    schema: &'static str,
    kind: &'a str,
    workspace_root: &'a Path,
    session_tag: &'a str,
    task_id: &'a str,
    repos: T,
}

#[derive(Serialize)]
struct BaseDigestRepo<'a> {
    logical_name: &'a str,
    relative_path: &'a str,
    base_commit: &'a str,
}

#[derive(Serialize)]
struct CommitDigestRepo<'a> {
    logical_name: &'a str,
    relative_path: &'a str,
    base_commit: &'a str,
    commit: &'a str,
    tree: &'a str,
    target_branch: &'a str,
    branch: &'a str,
    changed_files: &'a [wt::ChangedFile],
}

#[derive(Serialize)]
struct TreeDigestRepo<'a> {
    logical_name: &'a str,
    relative_path: &'a str,
    commit: &'a str,
    tree: &'a str,
}

fn digest_document_parts<T: Serialize>(
    kind: &str,
    workspace_root: &Path,
    session_tag: &str,
    task_id: &str,
    repos: T,
) -> Result<String, String> {
    let envelope = DigestEnvelope { schema: DIGEST_SCHEMA, kind, workspace_root, session_tag, task_id, repos };
    let bytes = serde_json::to_vec(&envelope)
        .map_err(|e| format!("failed serializing multi-repository candidate digest: {e}"))?;
    Ok(crate::drove::crypto::sha256_hex(&bytes))
}

fn digest_document<T: Serialize>(kind: &str, multi: &MultiRepoCandidate, repos: T) -> Result<String, String> {
    digest_document_parts(kind, &multi.workspace_root, &multi.session_tag, &multi.task_id, repos)
}

/// Deterministic aggregate base commit digest for a task checkout manifest. Matches the
/// aggregate `Candidate.base_commit` produced before any repository changes.
pub(crate) fn multi_repo_base_digest(manifest: &MultiRepoTaskCheckoutManifest) -> Result<String, String> {
    let mut entries: Vec<&MultiRepoTaskCheckoutEntry> = manifest.repos.iter().collect();
    entries.sort_by(|a, b| a.logical_name.cmp(&b.logical_name));
    let repos: Vec<BaseDigestRepo<'_>> = entries
        .into_iter()
        .map(|entry| BaseDigestRepo {
            logical_name: &entry.logical_name,
            relative_path: &entry.relative_path,
            base_commit: &entry.base_head,
        })
        .collect();
    digest_document_parts("base", &manifest.workspace_root, &manifest.session_tag, &manifest.task_id, &repos)
}

/// Returns `(base_digest, commit_digest, tree_digest)` over canonical per-repository evidence.
fn candidate_digests(multi: &MultiRepoCandidate) -> Result<(String, String, String), String> {
    let base_repos: Vec<BaseDigestRepo<'_>> = multi
        .repos
        .iter()
        .map(|repo| BaseDigestRepo {
            logical_name: &repo.logical_name,
            relative_path: &repo.relative_path,
            base_commit: &repo.base_commit,
        })
        .collect();
    let commit_repos: Vec<CommitDigestRepo<'_>> = multi
        .repos
        .iter()
        .map(|repo| CommitDigestRepo {
            logical_name: &repo.logical_name,
            relative_path: &repo.relative_path,
            base_commit: &repo.base_commit,
            commit: &repo.commit,
            tree: &repo.tree,
            target_branch: &repo.target_branch,
            branch: &repo.branch,
            changed_files: &repo.changed_files,
        })
        .collect();
    let tree_repos: Vec<TreeDigestRepo<'_>> = multi
        .repos
        .iter()
        .map(|repo| TreeDigestRepo {
            logical_name: &repo.logical_name,
            relative_path: &repo.relative_path,
            commit: &repo.commit,
            tree: &repo.tree,
        })
        .collect();
    Ok((
        digest_document("base", multi, &base_repos)?,
        digest_document("commit", multi, &commit_repos)?,
        digest_document("tree", multi, &tree_repos)?,
    ))
}

fn validate_absolute_clean_path(path: &Path, label: &str) -> Result<(), String> {
    let ok = path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::RootDir | Component::Normal(_) | Component::Prefix(_)));
    if ok { Ok(()) } else { Err(format!("unsafe {label}: {}", path.display())) }
}

fn aggregate_changed_files(multi: &MultiRepoCandidate) -> Result<Vec<wt::ChangedFile>, String> {
    let mut out: BTreeMap<String, wt::FileChange> = BTreeMap::new();
    for repo in &multi.repos {
        for file in &repo.changed_files {
            validate_relative_path(&file.path, "changed file path")?;
            let path = format!("{}/{}", repo.logical_name, file.path);
            validate_relative_path(&path, "aggregate changed file path")?;
            if out.insert(path.clone(), file.change).is_some() {
                return Err(format!("duplicate aggregate changed file path: {path}"));
            }
        }
    }
    Ok(out.into_iter().map(|(path, change)| wt::ChangedFile { path, change }).collect())
}

fn validate_multi_repo_candidate_data(multi: &MultiRepoCandidate) -> Result<(), String> {
    validate_absolute_clean_path(&multi.workspace_root, "workspace root")?;
    let session_tag = validate_session_tag(&multi.session_tag)?;
    if session_tag != multi.session_tag {
        return Err(format!("invalid session tag {:?}", multi.session_tag));
    }
    let task_id = task::validate_task_id(&multi.task_id)?;
    if task_id != multi.task_id {
        return Err(format!("invalid task id {:?}", multi.task_id));
    }
    if multi.repos.is_empty() {
        return Err("multi-repository candidate contains no repositories".into());
    }
    let mut previous_logical: Option<&str> = None;
    let mut seen_relative = BTreeSet::new();
    for repo in &multi.repos {
        validate_relative_path(&repo.logical_name, "logical repository name")?;
        validate_relative_path(&repo.relative_path, "repository relative path")?;
        if let Some(previous) = previous_logical
            && previous >= repo.logical_name.as_str()
        {
            return Err(format!(
                "multi-repository candidate repositories must be sorted and unique by logical name: {}",
                repo.logical_name
            ));
        }
        previous_logical = Some(repo.logical_name.as_str());
        if !seen_relative.insert(repo.relative_path.clone()) {
            return Err(format!(
                "duplicate repository relative path in multi-repository candidate: {}",
                repo.relative_path
            ));
        }
        validate_absolute_clean_path(&repo.origin_root, "origin repository root")?;
        let expected_origin =
            repo.relative_path.split('/').fold(multi.workspace_root.clone(), |path, segment| path.join(segment));
        if repo.origin_root != expected_origin {
            return Err(format!(
                "origin repository root for {} does not match workspace root and relative path",
                repo.logical_name
            ));
        }
        wt::require_hex_sha("repo base commit", &repo.base_commit)?;
        wt::require_hex_sha("repo commit", &repo.commit)?;
        wt::require_hex_sha("repo tree", &repo.tree)?;
        wt::require_branch_name(&repo.target_branch)?;
        wt::require_branch_name(&repo.branch)?;
        let expected_branch = task::repo_task_branch(&multi.task_id, &repo.logical_name)?;
        if repo.branch != expected_branch {
            return Err(format!(
                "branch {} for {} is not the expected Core-owned task branch",
                repo.branch, repo.logical_name
            ));
        }
        if repo.target_branch == repo.branch {
            return Err(format!("target branch for {} must differ from its task branch", repo.logical_name));
        }
        let mut previous_path: Option<&str> = None;
        for file in &repo.changed_files {
            validate_relative_path(&file.path, "changed file path")?;
            if let Some(previous) = previous_path
                && previous >= file.path.as_str()
            {
                return Err(format!("changed files for {} must be sorted and unique", repo.logical_name));
            }
            previous_path = Some(file.path.as_str());
        }
    }
    Ok(())
}

/// Strictly validates a multi-repository aggregate `Candidate`: per-repository fields, paths,
/// SHAs, Core-owned branches, aggregate changed-file prefixes and deterministic digests.
pub(crate) fn validate_multi_repo_candidate(candidate: &wt::Candidate) -> Result<(), String> {
    let Some(multi) = candidate.multi_repo.as_ref() else {
        return Err("candidate is not a multi-repository candidate".into());
    };
    if !candidate.provider_repos.is_empty() {
        return Err("multi-repository candidate must not carry provider repos".into());
    }
    if candidate.branch.is_some() {
        return Err("multi-repository candidate must not carry a single branch".into());
    }
    if candidate.snapshot_parent.is_some() {
        return Err("multi-repository candidate must not carry a snapshot parent".into());
    }
    if candidate.target_branch != MULTI_REPO_CANDIDATE_TARGET_BRANCH {
        return Err(format!("multi-repository candidate target branch must be {}", MULTI_REPO_CANDIDATE_TARGET_BRANCH));
    }
    wt::require_hex_sha("base commit", &candidate.base_commit)?;
    wt::require_hex_sha("candidate commit", &candidate.commit)?;
    wt::require_hex_sha("candidate tree", &candidate.tree)?;
    validate_multi_repo_candidate_data(multi)?;
    let (base_digest, commit_digest, tree_digest) = candidate_digests(multi)?;
    if candidate.base_commit != base_digest {
        return Err("multi-repository candidate base digest does not match per-repository bases".into());
    }
    if candidate.commit != commit_digest {
        return Err("multi-repository candidate commit digest does not match per-repository commits".into());
    }
    if candidate.tree != tree_digest {
        return Err("multi-repository candidate tree digest does not match per-repository trees".into());
    }
    let expected_changed_files = aggregate_changed_files(multi)?;
    if expected_changed_files.is_empty() {
        return Err("multi-repository candidate must contain at least one changed file".into());
    }
    if candidate.changed_files != expected_changed_files {
        return Err("multi-repository candidate changed_files do not match per-repository changed files".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            let path =
                crate::test_tmp().join(format!("herdr2-multi-candidate-{label}-{}", crate::platform::random_hex()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} in {} failed: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn init_repo(path: &Path) -> String {
        fs::create_dir_all(path).unwrap();
        run_git(path, &["init", "-b", "main"]);
        fs::write(path.join("README.md"), "base\n").unwrap();
        run_git(path, &["add", "."]);
        run_git(path, &["commit", "-m", "base"]);
        run_git(path, &["rev-parse", "HEAD"])
    }

    fn commit_file(worktree: &Path, name: &str, content: &str) {
        fs::write(worktree.join(name), content).unwrap();
        run_git(worktree, &["add", name]);
        run_git(worktree, &["commit", "-m", &format!("change {name}")]);
    }

    fn setup_checkout(label: &str, session_tag: &str, task_id: &str) -> (Scratch, MultiRepoTaskCheckoutManifest) {
        let scratch = Scratch::new(label);
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        init_repo(&workspace.join("A1"));
        init_repo(&workspace.join("group/A2"));
        let manifest = task::create_multi_repo_task_checkout(&workspace, &state, session_tag, task_id).unwrap();
        (scratch, manifest)
    }

    #[test]
    fn builds_per_repo_candidates_with_same_path_isolation_and_no_side_effects() {
        let (_scratch, manifest) = setup_checkout("build", "pair-cand", "task-cand");
        let a1 = &manifest.repos[0];
        let a2 = &manifest.repos[1];
        assert_eq!(a1.logical_name, "A1");
        assert_eq!(a2.logical_name, "group/A2");

        fs::write(a1.worktree_path.join("README.md"), "A1 change\n").unwrap();
        run_git(&a1.worktree_path, &["add", "README.md"]);
        run_git(&a1.worktree_path, &["commit", "-m", "change a1 readme"]);
        commit_file(&a1.worktree_path, "only-a1.txt", "a1\n");
        fs::write(a2.worktree_path.join("README.md"), "A2 change\n").unwrap();
        run_git(&a2.worktree_path, &["add", "README.md"]);
        run_git(&a2.worktree_path, &["commit", "-m", "change a2 readme"]);
        commit_file(&a2.worktree_path, "only-a2.txt", "a2\n");
        let a1_head = run_git(&a1.worktree_path, &["rev-parse", "HEAD"]);
        let a1_tree = run_git(&a1.worktree_path, &["rev-parse", "HEAD^{tree}"]);
        let a2_head = run_git(&a2.worktree_path, &["rev-parse", "HEAD"]);
        let a2_tree = run_git(&a2.worktree_path, &["rev-parse", "HEAD^{tree}"]);

        let before: Vec<(String, String, String)> = manifest
            .repos
            .iter()
            .map(|entry| {
                (
                    entry.worktree_path.display().to_string(),
                    run_git(&entry.worktree_path, &["rev-parse", "HEAD"]),
                    run_git(&entry.worktree_path, &["status", "--porcelain"]),
                )
            })
            .collect();
        let refs_before = run_git(&a1.origin_root, &["for-each-ref", "--format=%(refname) %(objectname)"]);

        let candidate = build_multi_repo_candidate(&manifest).unwrap().unwrap();
        let after: Vec<(String, String, String)> = manifest
            .repos
            .iter()
            .map(|entry| {
                (
                    entry.worktree_path.display().to_string(),
                    run_git(&entry.worktree_path, &["rev-parse", "HEAD"]),
                    run_git(&entry.worktree_path, &["status", "--porcelain"]),
                )
            })
            .collect();
        assert_eq!(before, after, "candidate generation must not mutate worktrees or HEADs");
        assert_eq!(refs_before, run_git(&a1.origin_root, &["for-each-ref", "--format=%(refname) %(objectname)"]));

        assert_eq!(candidate.provider_repos.len(), 0);
        assert_eq!(candidate.branch, None);
        assert_eq!(candidate.snapshot_parent, None);
        assert_eq!(candidate.target_branch, MULTI_REPO_CANDIDATE_TARGET_BRANCH);
        assert_eq!(candidate.base_commit.len(), 64);
        assert_eq!(candidate.commit.len(), 64);
        assert_eq!(candidate.tree.len(), 64);
        candidate.validate().unwrap();
        validate_multi_repo_candidate(&candidate).unwrap();

        let multi = candidate.multi_repo.as_ref().unwrap();
        assert_eq!(multi.workspace_root, manifest.workspace_root);
        assert_eq!(multi.session_tag, "pair-cand");
        assert_eq!(multi.task_id, "task-cand");
        assert_eq!(multi.repos.len(), 2);
        let repo1 = &multi.repos[0];
        assert_eq!(repo1.logical_name, "A1");
        assert_eq!(repo1.origin_root, a1.origin_root);
        assert_eq!(repo1.relative_path, "A1");
        assert_eq!(repo1.base_commit, a1.base_head);
        assert_eq!(repo1.commit, a1_head);
        assert_eq!(repo1.tree, a1_tree);
        assert_eq!(repo1.target_branch, "main");
        assert_eq!(repo1.branch, a1.branch);
        assert_eq!(
            repo1.changed_files.iter().map(|f| (f.path.as_str(), f.change)).collect::<Vec<_>>(),
            vec![("README.md", wt::FileChange::Modified), ("only-a1.txt", wt::FileChange::Added)]
        );
        let repo2 = &multi.repos[1];
        assert_eq!(repo2.logical_name, "group/A2");
        assert_eq!(repo2.commit, a2_head);
        assert_eq!(repo2.tree, a2_tree);
        assert_eq!(repo2.base_commit, a2.base_head);
        assert_eq!(repo2.target_branch, "main");
        assert_eq!(repo2.branch, a2.branch);
        assert_eq!(
            repo2.changed_files.iter().map(|f| (f.path.as_str(), f.change)).collect::<Vec<_>>(),
            vec![("README.md", wt::FileChange::Modified), ("only-a2.txt", wt::FileChange::Added)]
        );
        assert_eq!(
            candidate.changed_files.iter().map(|f| (f.path.as_str(), f.change)).collect::<Vec<_>>(),
            vec![
                ("A1/README.md", wt::FileChange::Modified),
                ("A1/only-a1.txt", wt::FileChange::Added),
                ("group/A2/README.md", wt::FileChange::Modified),
                ("group/A2/only-a2.txt", wt::FileChange::Added),
            ]
        );

        let json = serde_json::to_value(&candidate).unwrap();
        assert!(json.get("multiRepo").is_some());
        let decoded: wt::Candidate = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, candidate);
    }

    #[test]
    fn supports_unchanged_repositories_and_returns_none_without_any_change() {
        let (_scratch, manifest) = setup_checkout("unchanged", "pair-unchanged", "task-unchanged");
        let fresh = build_multi_repo_candidate(&manifest).unwrap();
        assert!(fresh.is_none(), "no changed repository must yield no candidate");

        let a2 = &manifest.repos[1];
        commit_file(&a2.worktree_path, "changed.txt", "changed\n");
        let candidate = build_multi_repo_candidate(&manifest).unwrap().unwrap();
        let multi = candidate.multi_repo.as_ref().unwrap();
        assert_eq!(multi.repos.len(), 2);
        let unchanged = &multi.repos[0];
        assert_eq!(unchanged.logical_name, "A1");
        assert_eq!(unchanged.base_commit, manifest.repos[0].base_head);
        assert_eq!(unchanged.commit, unchanged.base_commit);
        assert_eq!(
            unchanged.tree,
            run_git(&unchanged.origin_root, &["rev-parse", &format!("{}^{{tree}}", unchanged.base_commit)])
        );
        assert!(unchanged.changed_files.is_empty());
        let changed = &multi.repos[1];
        assert_eq!(changed.changed_files.len(), 1);
        assert_eq!(changed.changed_files[0].path, "changed.txt");
        assert_eq!(
            candidate.changed_files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            vec!["group/A2/changed.txt"]
        );
        validate_multi_repo_candidate(&candidate).unwrap();
    }

    #[test]
    fn rejects_dirty_worktree_without_side_effects() {
        let (_scratch, manifest) = setup_checkout("dirty", "pair-dirty", "task-dirty");
        let a2 = &manifest.repos[1];
        commit_file(&manifest.repos[0].worktree_path, "work.txt", "work\n");
        let dirty = a2.worktree_path.join("dirty.txt");
        fs::write(&dirty, "uncommitted\n").unwrap();
        let before_heads: Vec<String> =
            manifest.repos.iter().map(|entry| run_git(&entry.worktree_path, &["rev-parse", "HEAD"])).collect();

        let error = build_multi_repo_candidate(&manifest).unwrap_err();
        assert!(error.contains("not clean"), "{error}");
        assert!(error.contains("group/A2"), "{error}");
        let after_heads: Vec<String> =
            manifest.repos.iter().map(|entry| run_git(&entry.worktree_path, &["rev-parse", "HEAD"])).collect();
        assert_eq!(before_heads, after_heads, "failed generation must not mutate HEADs");

        fs::remove_file(&dirty).unwrap();
        let candidate = build_multi_repo_candidate(&manifest).unwrap().unwrap();
        assert_eq!(candidate.multi_repo.as_ref().unwrap().repos.len(), 2);
    }

    #[test]
    fn rejects_moved_worktree_head_off_task_branch() {
        let (_scratch, manifest) = setup_checkout("moved", "pair-moved", "task-moved");
        let a1 = &manifest.repos[0];
        run_git(&a1.worktree_path, &["checkout", "--quiet", "-b", "not-the-task-branch"]);
        let head = run_git(&a1.worktree_path, &["rev-parse", "HEAD"]);
        let task_branch_sha = run_git(&a1.origin_root, &["rev-parse", &format!("refs/heads/{}", a1.branch)]);
        assert_eq!(head, task_branch_sha);

        let error = build_multi_repo_candidate(&manifest).unwrap_err();
        assert!(error.contains("left task branch") || error.contains("not attached"), "{error}");
        assert_eq!(
            run_git(&a1.worktree_path, &["rev-parse", "HEAD"]),
            head,
            "failed generation must not move HEAD back or create commits"
        );
        assert!(build_multi_repo_candidate(&manifest).is_err());
    }

    #[test]
    fn rejects_tampered_manifest_and_restores_after_revert() {
        let (_scratch, manifest) = setup_checkout("tampered", "pair-tampered", "task-tampered");
        let mut tampered = manifest.clone();
        tampered.repos[0].branch = "herdr2/task/task-tampered/other".into();
        let error = build_multi_repo_candidate(&tampered).unwrap_err();
        assert!(error.contains("branch") || error.contains("manifest"), "{error}");

        let manifest_path = task::task_checkout_manifest_path(&manifest.session_root);
        let original = fs::read_to_string(&manifest_path).unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&original).unwrap();
        json["repos"][0]["base_head"] = serde_json::Value::String("0".repeat(40));
        fs::write(&manifest_path, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
        let error = build_multi_repo_candidate_at(&manifest.session_root).unwrap_err();
        assert!(error.contains("base") || error.contains("marker"), "{error}");
        fs::write(&manifest_path, original).unwrap();
        assert!(build_multi_repo_candidate_at(&manifest.session_root).unwrap().is_none());
    }

    #[test]
    fn aggregate_digests_are_stable_and_track_base_and_commits_separately() {
        let (_scratch, manifest) = setup_checkout("digest", "pair-digest", "task-digest");
        commit_file(&manifest.repos[0].worktree_path, "a.txt", "a\n");
        let first = build_multi_repo_candidate(&manifest).unwrap().unwrap();
        let second = build_multi_repo_candidate(&manifest).unwrap().unwrap();
        assert_eq!(first, second);
        assert_eq!(first.base_commit, second.base_commit);
        assert_eq!(first.commit, second.commit);
        assert_eq!(first.tree, second.tree);

        commit_file(&manifest.repos[1].worktree_path, "b.txt", "b\n");
        let third = build_multi_repo_candidate(&manifest).unwrap().unwrap();
        assert_eq!(third.base_commit, first.base_commit, "base digest is stable across new commits");
        assert_ne!(third.commit, first.commit);
        assert_ne!(third.tree, first.tree);
        validate_multi_repo_candidate(&third).unwrap();
    }

    #[test]
    fn validation_rejects_tampered_multi_candidate_fields() {
        let (_scratch, manifest) = setup_checkout("validate", "pair-validate", "task-validate");
        commit_file(&manifest.repos[0].worktree_path, "a.txt", "a\n");
        commit_file(&manifest.repos[1].worktree_path, "b.txt", "b\n");
        let valid = build_multi_repo_candidate(&manifest).unwrap().unwrap();
        validate_multi_repo_candidate(&valid).unwrap();

        let mut bad = valid.clone();
        bad.multi_repo.as_mut().unwrap().repos[0].base_commit = "not-a-sha".into();
        assert!(validate_multi_repo_candidate(&bad).is_err());
        assert!(bad.validate().is_err());

        let mut bad = valid.clone();
        bad.multi_repo.as_mut().unwrap().repos[0].branch = "main".into();
        assert!(validate_multi_repo_candidate(&bad).is_err());

        let mut bad = valid.clone();
        bad.multi_repo.as_mut().unwrap().repos[0].relative_path = "../escape".into();
        assert!(validate_multi_repo_candidate(&bad).is_err());

        let mut bad = valid.clone();
        bad.multi_repo.as_mut().unwrap().repos[0].origin_root =
            valid.multi_repo.as_ref().unwrap().workspace_root.join("outside");
        assert!(validate_multi_repo_candidate(&bad).is_err());

        let mut bad = valid.clone();
        bad.multi_repo.as_mut().unwrap().repos[0].changed_files[0].path = "../escape.txt".into();
        assert!(validate_multi_repo_candidate(&bad).is_err());

        let mut bad = valid.clone();
        let first_name = bad.multi_repo.as_ref().unwrap().repos[0].logical_name.clone();
        bad.multi_repo.as_mut().unwrap().repos[1].logical_name = first_name;
        assert!(validate_multi_repo_candidate(&bad).is_err());

        let mut bad = valid.clone();
        bad.changed_files[0].path = "A1/../escape.txt".into();
        assert!(validate_multi_repo_candidate(&bad).is_err());

        let mut bad = valid.clone();
        bad.commit = "0".repeat(64);
        assert!(validate_multi_repo_candidate(&bad).is_err());

        let mut bad = valid.clone();
        bad.provider_repos.insert(
            "extra".into(),
            crate::worktree::RepositoryCommit {
                base: "a".repeat(40),
                commit: "b".repeat(40),
                tree: "c".repeat(40),
                location: None,
                backend: None,
                profile: None,
            },
        );
        assert!(validate_multi_repo_candidate(&bad).is_err());
    }

    #[test]
    fn legacy_candidate_json_remains_compatible_without_multi_repo_field() {
        let legacy = serde_json::json!({
            "baseCommit": "a".repeat(40),
            "commit": "b".repeat(40),
            "tree": "c".repeat(40),
            "targetBranch": "main",
            "changedFiles": [{"path": "src/lib.rs", "change": "modified"}]
        });
        let candidate: wt::Candidate = serde_json::from_value(legacy).unwrap();
        assert!(candidate.multi_repo.is_none());
        assert!(candidate.provider_repos.is_empty());
        assert!(candidate.snapshot_parent.is_none());
        assert!(candidate.branch.is_none());
        assert_eq!(candidate.base_commit, "a".repeat(40));
        candidate.validate().unwrap();
        let serialized = serde_json::to_value(&candidate).unwrap();
        assert!(serialized.get("multiRepo").is_none());
        assert_eq!(serialized["targetBranch"], "main");

        let legacy_branch = serde_json::json!({
            "baseCommit": "a".repeat(40),
            "commit": "b".repeat(40),
            "tree": "c".repeat(40),
            "targetBranch": "main",
            "branch": "herdr2/task/legacy",
            "changedFiles": []
        });
        let candidate: wt::Candidate = serde_json::from_value(legacy_branch).unwrap();
        assert!(candidate.multi_repo.is_none());
        assert_eq!(candidate.branch.as_deref(), Some("herdr2/task/legacy"));
        candidate.validate().unwrap();
    }
}
