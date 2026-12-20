//! Pure planning for multi-repository session worktrees.
//!
//! A non-Git project root can contain several independent Git repositories. This module
//! discovers those repositories and computes a deterministic manifest of per-repository
//! worktree paths and branches under daemon state. It does not create directories,
//! branches, or worktrees, and does not change session spawn or merge behavior.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::workspace_repos::{LocalGitRepo, LocalRepoScanOptions, discover_local_git_repos_with_options};

/// Branch namespace shared with single-repository session worktrees.
const SESSION_BRANCH_PREFIX: &str = "herdr2/session/";

/// One repository's planned session worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MultiRepoWorktreeEntry {
    /// Stable workspace-relative logical name reported by local repository discovery.
    pub logical_name: String,
    /// Canonical absolute origin repository root.
    pub origin_root: PathBuf,
    /// Workspace-relative repository path using `/` separators.
    pub relative_path: String,
    /// Origin `HEAD` commit the worktree will be based on.
    pub base_head: String,
    /// Deterministic branch name planned for this repository's session worktree.
    pub branch: String,
    /// Planned worktree path under daemon state.
    pub worktree_path: PathBuf,
    /// Working directory for commands executed in this repository's worktree.
    pub exec_cwd: PathBuf,
}

/// Deterministic manifest of repository worktrees for one multi-repository session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MultiRepoWorktreeManifest {
    /// Canonical absolute non-Git workspace root.
    pub workspace_root: PathBuf,
    /// Session tag used to namespace branches and daemon-state paths.
    pub session_tag: String,
    /// Root directory under daemon state mirroring the workspace's repository layout.
    pub session_root: PathBuf,
    /// Per-repository entries, sorted by logical name.
    pub repos: Vec<MultiRepoWorktreeEntry>,
}

/// Aggregate checkout manifest file stored inside the daemon-owned session root.
pub const MULTI_REPO_AGGREGATE_MANIFEST: &str = "herdr2-multi-checkout.json";

/// Task-level aggregate checkout helpers used by focused tests; wired into Pair isolation next.
#[allow(dead_code)]
pub(crate) mod task;

/// Multi-repository candidate model and builder/validator helpers; wired into Pair scope next.
#[allow(dead_code)]
pub(crate) mod candidate;

/// Sequential per-repository owner merge helpers for multi-repository Pair candidates.
pub mod merge;
pub(crate) use candidate::{MultiRepoCandidate, validate_multi_repo_candidate};

/// Per-repository record persisted by an aggregate multi-repository checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MultiRepoCheckoutEntry {
    pub logical_name: String,
    pub origin_root: PathBuf,
    pub relative_path: String,
    pub base_head: String,
    pub worktree_path: PathBuf,
    pub exec_cwd: PathBuf,
}

/// Persisted manifest for a daemon-owned aggregate checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MultiRepoCheckoutManifest {
    pub workspace_root: PathBuf,
    pub session_tag: String,
    pub session_root: PathBuf,
    pub repos: Vec<MultiRepoCheckoutEntry>,
}

/// Path of the aggregate checkout manifest inside `session_root`.
pub fn aggregate_manifest_path(session_root: &Path) -> PathBuf {
    session_root.join(MULTI_REPO_AGGREGATE_MANIFEST)
}

/// Plans deterministic session worktrees for every independent Git repository discovered below
/// a non-Git `workspace_root`.
///
/// `state_dir` is the daemon state directory. The plan is read-only: it validates each
/// repository's `HEAD` and computes paths and branches, but creates nothing. A missing or
/// non-directory root/state directory, a Git workspace root, a repository without a valid
/// `HEAD`, duplicate logical names or paths, and unsafe relative paths or session tags are
/// rejected.
pub fn plan_multi_repo_session_worktrees(
    workspace_root: &Path,
    state_dir: &Path,
    session_tag: &str,
) -> Result<MultiRepoWorktreeManifest, String> {
    plan_multi_repo_session_worktrees_with_options(
        workspace_root,
        state_dir,
        session_tag,
        &LocalRepoScanOptions::default(),
    )
}

/// Same as [`plan_multi_repo_session_worktrees`], with explicit repository scan options.
pub fn plan_multi_repo_session_worktrees_with_options(
    workspace_root: &Path,
    state_dir: &Path,
    session_tag: &str,
    options: &LocalRepoScanOptions,
) -> Result<MultiRepoWorktreeManifest, String> {
    let (workspace_root, state_dir, repos) = discover_non_git_workspace_repos(workspace_root, state_dir, options)?;
    plan_from_repos(&workspace_root, &state_dir, session_tag, &repos)
}

/// Validates the workspace/state directories and discovers independent Git repositories below a
/// non-Git workspace root. Shared by session planning and task-level aggregate checkout helpers.
pub(super) fn discover_non_git_workspace_repos(
    workspace_root: &Path,
    state_dir: &Path,
    options: &LocalRepoScanOptions,
) -> Result<(PathBuf, PathBuf, Vec<LocalGitRepo>), String> {
    let workspace_root = canonical_existing_dir(workspace_root, "workspace root")?;
    let state_dir = canonical_existing_dir(state_dir, "daemon state directory")?;
    let repos = discover_local_git_repos_with_options(&workspace_root, options);
    if repos.iter().any(|repo| repo.logical_name == "." || repo.root == workspace_root) {
        return Err(format!(
            "workspace root {} is a Git repository; multi-repository worktree planning requires a non-Git root containing independent Git repositories",
            workspace_root.display()
        ));
    }
    Ok((workspace_root, state_dir, repos))
}

pub(super) fn canonical_existing_dir(path: &Path, label: &str) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("{label} {} is unavailable: {e}; ensure it exists and is readable", path.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{label} is not a directory: {}", canonical.display()));
    }
    Ok(canonical)
}

/// Shared validated, sorted worktree plan for one discovered repository.
pub(super) struct PlannedRepoWorktree {
    pub(super) logical_name: String,
    pub(super) origin_root: PathBuf,
    pub(super) relative_path: String,
    pub(super) base_head: String,
    pub(super) branch: String,
    pub(super) worktree_path: PathBuf,
}

/// Validates repository discovery results and computes deterministic per-repository worktree
/// paths and branches. Read-only: creates no directories, refs or worktrees.
pub(super) fn plan_repo_worktrees(
    workspace_root: &Path,
    session_root: &Path,
    repos: &[LocalGitRepo],
    branch_for: impl Fn(&str) -> Result<String, String>,
) -> Result<Vec<PlannedRepoWorktree>, String> {
    let mut seen_logical = BTreeSet::new();
    let mut seen_relative = BTreeSet::new();
    let mut seen_branches = BTreeSet::new();
    let mut pending = Vec::with_capacity(repos.len());

    for repo in repos {
        validate_relative_path(&repo.logical_name, "logical repository name")?;
        let origin_root = repo
            .root
            .canonicalize()
            .map_err(|e| format!("invalid repository root {} for {}: {e}", repo.root.display(), repo.logical_name))?;
        if !origin_root.is_dir() {
            return Err(format!(
                "repository root for {} is not a directory: {}",
                repo.logical_name,
                origin_root.display()
            ));
        }
        let relative_path = relative_repo_path(&origin_root, workspace_root)?;
        if !seen_logical.insert(repo.logical_name.clone()) {
            return Err(format!("duplicate logical repository name: {}", repo.logical_name));
        }
        if !seen_relative.insert(relative_path.clone()) {
            return Err(format!("duplicate repository relative path: {relative_path}"));
        }
        let branch = branch_for(&repo.logical_name)
            .map_err(|e| format!("invalid planned branch for {}: {e}", repo.logical_name))?;
        super::require_branch_name(&branch)
            .map_err(|e| format!("invalid planned branch for {}: {e}", repo.logical_name))?;
        if !seen_branches.insert(branch.clone()) {
            return Err(format!("duplicate planned worktree branch: {branch}"));
        }
        let worktree_path =
            relative_path.split('/').fold(session_root.to_path_buf(), |path, segment| path.join(segment));
        if !worktree_path.starts_with(session_root) || worktree_path == session_root {
            return Err(format!("unsafe worktree path for {}: {}", repo.logical_name, worktree_path.display()));
        }
        pending.push((repo.logical_name.clone(), origin_root, relative_path, branch, worktree_path));
    }

    let mut entries = Vec::with_capacity(pending.len());
    for (logical_name, origin_root, relative_path, branch, worktree_path) in pending {
        let base_head = repository_head(&origin_root).map_err(|e| {
            format!(
                "repository {logical_name} at {} has no valid HEAD commit: {e}; make an initial commit or repair HEAD before planning a session worktree",
                origin_root.display()
            )
        })?;
        entries.push(PlannedRepoWorktree {
            logical_name,
            origin_root,
            relative_path,
            base_head,
            branch,
            worktree_path,
        });
    }
    entries.sort_by(|a, b| a.logical_name.cmp(&b.logical_name));
    Ok(entries)
}

fn plan_from_repos(
    workspace_root: &Path,
    state_dir: &Path,
    session_tag: &str,
    repos: &[LocalGitRepo],
) -> Result<MultiRepoWorktreeManifest, String> {
    let session_tag = validate_session_tag(session_tag)?;
    let session_root = state_dir.join("worktrees").join("sessions").join(session_tag);
    let planned = plan_repo_worktrees(workspace_root, &session_root, repos, |logical_name| {
        Ok(repo_session_branch(session_tag, logical_name))
    })?;
    let entries = planned
        .into_iter()
        .map(|planned| MultiRepoWorktreeEntry {
            logical_name: planned.logical_name,
            origin_root: planned.origin_root,
            relative_path: planned.relative_path,
            base_head: planned.base_head,
            branch: planned.branch,
            exec_cwd: planned.worktree_path.clone(),
            worktree_path: planned.worktree_path,
        })
        .collect();

    Ok(MultiRepoWorktreeManifest {
        workspace_root: workspace_root.to_path_buf(),
        session_tag: session_tag.to_string(),
        session_root,
        repos: entries,
    })
}

/// Creates a daemon-owned aggregate directory with one detached worktree per discovered
/// repository, preserving relative paths and writing an ownership manifest. Any partial
/// failure rolls back every worktree and directory created so far.
pub fn create_multi_repo_aggregate_checkout(
    workspace_root: &Path,
    state_dir: &Path,
    session_tag: &str,
) -> Result<MultiRepoCheckoutManifest, String> {
    let plan = plan_multi_repo_session_worktrees(workspace_root, state_dir, session_tag)?;
    if plan.repos.is_empty() {
        return Err("no Git repositories discovered to isolate".into());
    }
    create_aggregate_checkout_from_plan(&plan)
}

fn create_aggregate_checkout_from_plan(plan: &MultiRepoWorktreeManifest) -> Result<MultiRepoCheckoutManifest, String> {
    let session_root = plan.session_root.as_path();
    if session_root.symlink_metadata().is_ok() {
        return Err(format!(
            "aggregate checkout directory already exists: {}; refusing to overwrite",
            session_root.display()
        ));
    }
    fs::create_dir_all(session_root)
        .map_err(|e| format!("failed creating aggregate checkout directory {}: {e}", session_root.display()))?;
    let mut created: Vec<&MultiRepoWorktreeEntry> = Vec::new();
    let result = (|| -> Result<MultiRepoCheckoutManifest, String> {
        for entry in &plan.repos {
            validate_relative_path(&entry.relative_path, "repository relative path")?;
            super::require_hex_sha("session base", &entry.base_head)?;
            let expected =
                entry.relative_path.split('/').fold(session_root.to_path_buf(), |path, segment| path.join(segment));
            if expected != entry.worktree_path || entry.exec_cwd != entry.worktree_path {
                return Err(format!("unsafe or inconsistent planned worktree path for {}", entry.logical_name));
            }
            if let Some(parent) = expected.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed creating aggregate parent {}: {e}", parent.display()))?;
            }
            super::git(
                &entry.origin_root,
                &["worktree", "add", "--detach", &expected.to_string_lossy(), &entry.base_head],
                &[],
            )
            .map_err(|e| format!("failed creating worktree for {}: {e}", entry.logical_name))?;
            if let Err(e) = mark_aggregate_worktree(entry, plan) {
                let _ = super::git(
                    &entry.origin_root,
                    &["worktree", "remove", "--force", &expected.to_string_lossy()],
                    &[],
                );
                return Err(format!("failed marking aggregate worktree for {}: {e}", entry.logical_name));
            }
            created.push(entry);
        }
        let manifest = MultiRepoCheckoutManifest {
            workspace_root: plan.workspace_root.clone(),
            session_tag: plan.session_tag.clone(),
            session_root: session_root.to_path_buf(),
            repos: plan
                .repos
                .iter()
                .map(|entry| MultiRepoCheckoutEntry {
                    logical_name: entry.logical_name.clone(),
                    origin_root: entry.origin_root.clone(),
                    relative_path: entry.relative_path.clone(),
                    base_head: entry.base_head.clone(),
                    worktree_path: entry.worktree_path.clone(),
                    exec_cwd: entry.exec_cwd.clone(),
                })
                .collect(),
        };
        let bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| format!("failed serializing aggregate checkout manifest: {e}"))?;
        let manifest_path = aggregate_manifest_path(session_root);
        if manifest_path.symlink_metadata().is_ok() {
            return Err(format!("aggregate manifest already exists: {}", manifest_path.display()));
        }
        fs::write(&manifest_path, bytes).map_err(|e| format!("failed writing aggregate checkout manifest: {e}"))?;
        Ok(manifest)
    })();
    if result.is_err() {
        for entry in created.iter().rev() {
            let _ = super::git(
                &entry.origin_root,
                &["worktree", "remove", "--force", &entry.worktree_path.to_string_lossy()],
                &[],
            );
        }
        let _ = fs::remove_file(aggregate_manifest_path(session_root));
        let _ = remove_empty_tree(session_root);
    }
    result
}

fn mark_aggregate_worktree(entry: &MultiRepoWorktreeEntry, plan: &MultiRepoWorktreeManifest) -> Result<(), String> {
    let marker = super::ownership_marker_path(&entry.worktree_path)?;
    if marker.symlink_metadata().is_ok() {
        return Err(format!("ownership marker already exists for {}", entry.worktree_path.display()));
    }
    let body = format!(
        "repo={}\nbase={}\ncreated={}\naggregate={}\n",
        entry.origin_root.display(),
        entry.base_head,
        plan.session_tag,
        plan.session_root.display()
    );
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
        .and_then(|mut file| file.write_all(body.as_bytes()))
        .map_err(|e| format!("failed writing aggregate ownership marker: {e}"))?;
    super::reuse::write_active_base(&entry.worktree_path, &entry.base_head);
    Ok(())
}

pub(super) fn remove_empty_tree(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return fs::remove_dir(dir).is_ok();
    };
    for entry in entries.flatten() {
        if let Ok(file_type) = entry.file_type()
            && file_type.is_dir()
            && !file_type.is_symlink()
        {
            let _ = remove_empty_tree(&entry.path());
        }
    }
    fs::remove_dir(dir).is_ok()
}

/// Validates an aggregate checkout manifest, every owned worktree marker, registration, and
/// recorded `HEAD`. Read-only; returns the persisted manifest.
pub fn validate_multi_repo_aggregate_checkout(session_root: &Path) -> Result<MultiRepoCheckoutManifest, String> {
    let metadata = session_root
        .symlink_metadata()
        .map_err(|e| format!("aggregate checkout directory {} is unavailable: {e}", session_root.display()))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(format!("refusing invalid aggregate checkout directory: {}", session_root.display()));
    }
    let root = session_root
        .canonicalize()
        .map_err(|e| format!("aggregate checkout directory {} is unavailable: {e}", session_root.display()))?;
    let manifest_path = aggregate_manifest_path(&root);
    let manifest_meta = manifest_path
        .symlink_metadata()
        .map_err(|e| format!("missing aggregate ownership manifest {}: {e}", manifest_path.display()))?;
    if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
        return Err(format!("invalid aggregate ownership manifest: {}", manifest_path.display()));
    }
    let manifest: MultiRepoCheckoutManifest =
        serde_json::from_slice(&fs::read(&manifest_path).map_err(|e| format!("cannot read aggregate manifest: {e}"))?)
            .map_err(|e| format!("invalid aggregate manifest {}: {e}", manifest_path.display()))?;
    validate_session_tag(&manifest.session_tag)?;
    if manifest.session_root != root {
        return Err("aggregate manifest session root does not match its directory".into());
    }
    if manifest.repos.is_empty() {
        return Err("aggregate manifest contains no repositories".into());
    }
    let workspace_root = manifest
        .workspace_root
        .canonicalize()
        .map_err(|e| format!("aggregate workspace root {} is unavailable: {e}", manifest.workspace_root.display()))?;
    if workspace_root != manifest.workspace_root {
        return Err("aggregate manifest workspace root is not canonical".into());
    }
    let mut seen_logical = BTreeSet::new();
    let mut seen_relative = BTreeSet::new();
    let mut seen_worktrees = BTreeSet::new();
    for entry in &manifest.repos {
        validate_relative_path(&entry.logical_name, "logical repository name")?;
        validate_relative_path(&entry.relative_path, "repository relative path")?;
        super::require_hex_sha("base_head", &entry.base_head)?;
        if !seen_logical.insert(entry.logical_name.clone()) {
            return Err(format!("duplicate logical repository name in aggregate manifest: {}", entry.logical_name));
        }
        if !seen_relative.insert(entry.relative_path.clone()) {
            return Err(format!("duplicate repository relative path in aggregate manifest: {}", entry.relative_path));
        }
        let expected_root = entry.relative_path.split('/').fold(root.clone(), |path, segment| path.join(segment));
        if entry.worktree_path != expected_root || entry.exec_cwd != entry.worktree_path {
            return Err(format!("unsafe or inconsistent aggregate worktree path for {}", entry.logical_name));
        }
        if !seen_worktrees.insert(entry.worktree_path.clone()) {
            return Err(format!("duplicate worktree path in aggregate manifest: {}", entry.worktree_path.display()));
        }
        let origin = entry
            .origin_root
            .canonicalize()
            .map_err(|e| format!("origin repository {} is unavailable: {e}", entry.origin_root.display()))?;
        if origin != entry.origin_root {
            return Err(format!("origin repository root is not canonical: {}", entry.origin_root.display()));
        }
        let expected_origin =
            entry.relative_path.split('/').fold(workspace_root.clone(), |path, segment| path.join(segment));
        if origin != expected_origin {
            return Err(format!("aggregate manifest origin does not match workspace path for {}", entry.logical_name));
        }
        super::validate_owned_worktree(&origin, &entry.worktree_path)?;
        let marker_path = super::ownership_marker_path(&entry.worktree_path)?;
        let marker_meta = marker_path
            .symlink_metadata()
            .map_err(|e| format!("missing aggregate ownership marker {}: {e}", marker_path.display()))?;
        if marker_meta.file_type().is_symlink() || !marker_meta.is_file() {
            return Err(format!("invalid aggregate ownership marker: {}", marker_path.display()));
        }
        let marker =
            fs::read_to_string(&marker_path).map_err(|e| format!("cannot read aggregate ownership marker: {e}"))?;
        let marker_repo = marker_value(&marker, "repo")
            .ok_or_else(|| format!("aggregate ownership marker missing repo for {}", entry.logical_name))?;
        let marker_repo_canon = Path::new(marker_repo)
            .canonicalize()
            .map_err(|e| format!("aggregate ownership marker repo is unavailable: {e}"))?;
        if marker_repo_canon != origin {
            return Err(format!("aggregate worktree for {} is owned by another repository", entry.logical_name));
        }
        if marker_value(&marker, "base") != Some(entry.base_head.as_str()) {
            return Err(format!("aggregate worktree for {} has a mismatched base marker", entry.logical_name));
        }
        let marker_aggregate = marker_value(&marker, "aggregate")
            .ok_or_else(|| format!("aggregate ownership marker missing session for {}", entry.logical_name))?;
        let marker_aggregate_canon = Path::new(marker_aggregate)
            .canonicalize()
            .map_err(|e| format!("aggregate ownership marker session is unavailable: {e}"))?;
        if marker_aggregate_canon != root {
            return Err(format!("worktree for {} is owned by another aggregate session", entry.logical_name));
        }
        let head = super::git_head_of(&entry.worktree_path)?;
        if head != entry.base_head {
            return Err(format!(
                "aggregate worktree for {} moved from recorded HEAD {} to {}",
                entry.logical_name, entry.base_head, head
            ));
        }
    }
    Ok(manifest)
}

pub(super) fn marker_value<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}=");
    body.lines().find_map(|line| line.strip_prefix(&prefix).map(str::trim).filter(|value| !value.is_empty()))
}

/// Removes all worktrees of an aggregate checkout only when every repository is owned by that
/// manifest and clean. Any dirty, moved-HEAD, foreign, or tampered entry refuses the whole cleanup.
pub fn cleanup_multi_repo_aggregate_checkout(session_root: &Path) -> Result<Vec<String>, String> {
    let manifest = validate_multi_repo_aggregate_checkout(session_root)?;
    for entry in &manifest.repos {
        if let Some(reason) = super::clean_worktree_reason(&entry.worktree_path) {
            return Err(format!(
                "refusing to remove aggregate checkout: {} ({}) is not clean: {reason}",
                entry.logical_name,
                entry.worktree_path.display()
            ));
        }
    }
    for entry in &manifest.repos {
        super::discard_owned_worktree(&entry.origin_root, &entry.worktree_path).map_err(|e| {
            format!("failed removing owned worktree {} ({}): {e}", entry.logical_name, entry.worktree_path.display())
        })?;
    }
    let manifest_path = aggregate_manifest_path(&manifest.session_root);
    fs::remove_file(&manifest_path)
        .map_err(|e| format!("failed removing aggregate manifest {}: {e}", manifest_path.display()))?;
    if !remove_empty_tree(&manifest.session_root) {
        return Err(format!(
            "aggregate checkout directory {} is not empty after removing owned worktrees; remaining files were kept",
            manifest.session_root.display()
        ));
    }
    Ok(manifest.repos.into_iter().map(|entry| entry.logical_name).collect())
}

pub(super) fn repository_head(root: &Path) -> Result<String, String> {
    let head = super::git(root, &["rev-parse", "--verify", "HEAD^{commit}"], &[])?;
    if head.is_empty() {
        return Err("HEAD is empty".into());
    }
    super::require_hex_sha("repository HEAD", &head)?;
    Ok(head)
}

fn repo_session_branch(session_tag: &str, logical_name: &str) -> String {
    let digest = crate::drove::crypto::sha256_hex(logical_name.as_bytes());
    let readable: String = crate::checkpoint::slug_segment(logical_name).chars().take(32).collect();
    format!("{SESSION_BRANCH_PREFIX}{session_tag}/{readable}-{}", &digest[..16])
}

fn relative_repo_path(origin_root: &Path, workspace_root: &Path) -> Result<String, String> {
    let relative = origin_root.strip_prefix(workspace_root).map_err(|_| {
        format!("repository root {} is outside workspace root {}", origin_root.display(), workspace_root.display())
    })?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                let text = part
                    .to_str()
                    .ok_or_else(|| format!("repository path is not valid UTF-8: {}", origin_root.display()))?;
                parts.push(text.to_string());
            }
            _ => return Err(format!("unsafe repository path: {}", origin_root.display())),
        }
    }
    let path = parts.join("/");
    validate_relative_path(&path, "repository relative path")?;
    Ok(path)
}

pub(super) fn validate_relative_path(raw: &str, label: &str) -> Result<(), String> {
    let unsafe_path = || Err(format!("unsafe {label}: {raw:?}"));
    if raw.is_empty() || raw.starts_with('/') || raw.ends_with('/') || raw.contains("//") || raw.contains(['\0', '\\'])
    {
        return unsafe_path();
    }
    for segment in raw.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment == ".git"
            || segment.contains(':')
            || segment.chars().any(|ch| ch.is_control())
        {
            return unsafe_path();
        }
    }
    Ok(())
}

pub(super) fn validate_session_tag(raw: &str) -> Result<&str, String> {
    let tag = raw.trim();
    if tag.is_empty() {
        return Err("session tag must not be empty".into());
    }
    if tag.len() > 64 {
        return Err(format!("session tag is too long: {tag:?}"));
    }
    if tag == "."
        || tag == ".."
        || tag.starts_with(['.', '-'])
        || tag.ends_with('.')
        || tag.ends_with(".lock")
        || tag.contains("..")
        || tag.contains("@{")
    {
        return Err(format!("invalid session tag {tag:?}"));
    }
    if tag.chars().any(|ch| !(ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.')) || ch.is_control()) {
        return Err(format!("invalid session tag {tag:?}"));
    }
    Ok(tag)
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
                crate::test_tmp().join(format!("herdr2-multi-worktree-{label}-{}", crate::platform::random_hex()));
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

    #[test]
    fn plans_deterministic_entries_for_discovered_repositories() {
        let scratch = Scratch::new("plan");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        let heads = [
            ("A1", init_repo(&workspace.join("A1"))),
            ("A2", init_repo(&workspace.join("A2"))),
            ("group/A3", init_repo(&workspace.join("group/A3"))),
        ];

        let plan = plan_multi_repo_session_worktrees(&workspace, &state, "sess-1").unwrap();
        assert_eq!(plan, plan_multi_repo_session_worktrees(&workspace, &state, "sess-1").unwrap());
        let workspace_root = workspace.canonicalize().unwrap();
        let session_root = state.canonicalize().unwrap().join("worktrees").join("sessions").join("sess-1");
        assert_eq!(plan.workspace_root, workspace_root);
        assert_eq!(plan.session_tag, "sess-1");
        assert_eq!(plan.session_root, session_root);
        assert!(!session_root.exists(), "planning must not create worktree directories");

        let names: Vec<&str> = plan.repos.iter().map(|entry| entry.logical_name.as_str()).collect();
        assert_eq!(names, vec!["A1", "A2", "group/A3"]);
        for (entry, (name, head)) in plan.repos.iter().zip(heads) {
            assert_eq!(entry.logical_name, name);
            assert_eq!(entry.relative_path, name);
            assert_eq!(entry.origin_root, workspace_root.join(name));
            assert_eq!(entry.base_head, head);
            assert_eq!(entry.worktree_path, session_root.join(name));
            assert_eq!(entry.exec_cwd, entry.worktree_path);
            assert!(entry.worktree_path.starts_with(&session_root));
            assert!(entry.branch.starts_with("herdr2/session/sess-1/"));
            assert!(entry.branch.contains(&entry.logical_name.replace('/', "_")));
            run_git(&entry.origin_root, &["check-ref-format", "--branch", &entry.branch]);
        }
        let branches: BTreeSet<&str> = plan.repos.iter().map(|entry| entry.branch.as_str()).collect();
        assert_eq!(branches.len(), 3, "each repository gets a distinct branch");
        for entry in &plan.repos {
            assert!(!entry.worktree_path.exists(), "planning must not create worktrees");
        }
        let shallow = plan_multi_repo_session_worktrees_with_options(
            &workspace,
            &state,
            "sess-1",
            &LocalRepoScanOptions { max_depth: Some(1), exclude: Vec::new() },
        )
        .unwrap();
        assert_eq!(shallow.repos.iter().map(|entry| entry.logical_name.as_str()).collect::<Vec<_>>(), vec!["A1", "A2"]);
        let excluded = plan_multi_repo_session_worktrees_with_options(
            &workspace,
            &state,
            "sess-1",
            &LocalRepoScanOptions { max_depth: None, exclude: vec!["group".to_string()] },
        )
        .unwrap();
        assert_eq!(
            excluded.repos.iter().map(|entry| entry.logical_name.as_str()).collect::<Vec<_>>(),
            vec!["A1", "A2"]
        );
    }

    #[test]
    fn missing_state_directory_has_actionable_error() {
        let scratch = Scratch::new("missing-state");
        let workspace = scratch.path.join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        let missing = scratch.path.join("missing-state");
        let error = plan_multi_repo_session_worktrees(&workspace, &missing, "sess-1").unwrap_err();
        assert!(error.contains("daemon state directory"), "{error}");
        assert!(error.contains("ensure it exists"), "{error}");
    }

    #[test]
    fn rejects_repository_without_a_valid_head() {
        let scratch = Scratch::new("unborn");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(workspace.join("A1")).unwrap();
        fs::create_dir_all(&state).unwrap();
        run_git(&workspace.join("A1"), &["init", "-b", "main"]);

        let error = plan_multi_repo_session_worktrees(&workspace, &state, "sess-1").unwrap_err();
        assert!(error.contains("A1"), "error names the repository: {error}");
        assert!(error.contains("HEAD"), "error explains the missing HEAD: {error}");
    }

    #[test]
    fn rejects_duplicate_names_and_unsafe_paths() {
        let scratch = Scratch::new("invalid");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        let a1 = workspace.join("A1");
        let a2 = workspace.join("A2");
        init_repo(&a1);
        init_repo(&a2);
        let outside = scratch.path.join("outside-repo");
        init_repo(&outside);
        let workspace_root = workspace.canonicalize().unwrap();
        let state_dir = state.canonicalize().unwrap();
        let repo = |name: &str, root: &Path| LocalGitRepo {
            logical_name: name.to_string(),
            root: root.canonicalize().unwrap(),
        };

        let duplicate = [repo("A1", &a1), repo("A1", &a2)];
        let error = plan_from_repos(&workspace_root, &state_dir, "sess-1", &duplicate).unwrap_err();
        assert!(error.contains("duplicate logical repository name"), "{error}");

        let duplicate_path = [repo("A1", &a1), repo("A1-alias", &a1)];
        let error = plan_from_repos(&workspace_root, &state_dir, "sess-1", &duplicate_path).unwrap_err();
        assert!(error.contains("duplicate repository relative path"), "{error}");

        let unsafe_name = [repo("../A1", &a1)];
        let error = plan_from_repos(&workspace_root, &state_dir, "sess-1", &unsafe_name).unwrap_err();
        assert!(error.contains("unsafe logical repository name"), "{error}");

        let outside_repo = [repo("A1", &outside)];
        let error = plan_from_repos(&workspace_root, &state_dir, "sess-1", &outside_repo).unwrap_err();
        assert!(error.contains("outside workspace root"), "{error}");

        let bad_tag = plan_multi_repo_session_worktrees(&workspace, &state, "../sess").unwrap_err();
        assert!(bad_tag.contains("invalid session tag"), "{bad_tag}");
    }

    #[test]
    fn empty_non_git_root_yields_empty_manifest_and_git_root_is_rejected() {
        let scratch = Scratch::new("empty");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        let manifest = plan_multi_repo_session_worktrees(&workspace, &state, "sess-empty").unwrap();
        assert!(manifest.repos.is_empty());
        assert_eq!(manifest.session_root, state.canonicalize().unwrap().join("worktrees/sessions/sess-empty"));

        let git_root = scratch.path.join("git-workspace");
        init_repo(&git_root);
        let error = plan_multi_repo_session_worktrees(&git_root, &state, "sess-git").unwrap_err();
        assert!(error.contains("requires a non-Git root"), "{error}");
    }

    #[test]
    fn aggregate_checkout_creates_owned_detached_worktrees_and_manifest() {
        let scratch = Scratch::new("aggregate");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        let head1 = init_repo(&workspace.join("A1"));
        let head2 = init_repo(&workspace.join("group/A2"));

        let manifest = create_multi_repo_aggregate_checkout(&workspace, &state, "pair-1").unwrap();
        assert_eq!(manifest.repos.len(), 2);
        assert_eq!(
            manifest.repos.iter().map(|entry| entry.logical_name.as_str()).collect::<Vec<_>>(),
            vec!["A1", "group/A2"]
        );
        assert!(aggregate_manifest_path(&manifest.session_root).is_file());
        assert_eq!(validate_multi_repo_aggregate_checkout(&manifest.session_root).unwrap(), manifest);
        for (index, entry) in manifest.repos.iter().enumerate() {
            assert_eq!(entry.base_head.as_str(), if index == 0 { head1.as_str() } else { head2.as_str() });
            assert_eq!(entry.worktree_path, manifest.session_root.join(&entry.relative_path));
            assert_eq!(entry.exec_cwd, entry.worktree_path);
            assert!(entry.worktree_path.is_dir());
            assert_eq!(run_git(&entry.worktree_path, &["rev-parse", "HEAD"]), entry.base_head);
            assert_eq!(run_git(&entry.worktree_path, &["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD");
            let marker = super::super::ownership_marker_path(&entry.worktree_path).unwrap();
            let body = fs::read_to_string(marker).unwrap();
            assert!(body.contains(&format!("aggregate={}", manifest.session_root.display())), "{body}");
            let listing = run_git(&entry.origin_root, &["worktree", "list", "--porcelain"]);
            let worktree = entry.worktree_path.to_string_lossy();
            assert!(listing.contains(worktree.as_ref()), "{listing}");
        }

        let removed = cleanup_multi_repo_aggregate_checkout(&manifest.session_root).unwrap();
        assert_eq!(removed, vec!["A1".to_string(), "group/A2".to_string()]);
        assert!(!manifest.session_root.exists());
        for entry in &manifest.repos {
            assert!(!entry.worktree_path.exists());
            assert_eq!(
                run_git(&entry.origin_root, &["worktree", "list", "--porcelain"])
                    .lines()
                    .filter(|line| line.starts_with("worktree "))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn aggregate_checkout_creation_rolls_back_partial_worktrees() {
        let scratch = Scratch::new("aggregate-rollback");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        init_repo(&workspace.join("A1"));
        init_repo(&workspace.join("A2"));
        let mut plan = plan_multi_repo_session_worktrees(&workspace, &state, "pair-fail").unwrap();
        plan.repos[1].base_head = "0000000000000000000000000000000000000000".into();

        let error = create_aggregate_checkout_from_plan(&plan).unwrap_err();
        assert!(error.contains("A2") || error.contains("failed creating worktree"), "{error}");
        assert!(!plan.session_root.exists(), "partial aggregate directory must be removed");
        assert!(!aggregate_manifest_path(&plan.session_root).exists());
        for entry in &plan.repos {
            assert!(!entry.worktree_path.exists());
            assert_eq!(
                run_git(&entry.origin_root, &["worktree", "list", "--porcelain"])
                    .lines()
                    .filter(|line| line.starts_with("worktree "))
                    .count(),
                1,
                "no partial worktree may remain registered in {}",
                entry.logical_name
            );
        }
    }

    #[test]
    fn aggregate_cleanup_refuses_dirty_or_tampered_owned_worktrees() {
        let scratch = Scratch::new("aggregate-cleanup");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        init_repo(&workspace.join("A1"));
        init_repo(&workspace.join("A2"));
        let manifest = create_multi_repo_aggregate_checkout(&workspace, &state, "pair-clean").unwrap();

        let dirty = manifest.repos[0].worktree_path.join("dirty.txt");
        fs::write(&dirty, "uncommitted\n").unwrap();
        let error = cleanup_multi_repo_aggregate_checkout(&manifest.session_root).unwrap_err();
        assert!(error.contains("is not clean"), "{error}");
        assert!(manifest.session_root.exists());
        for entry in &manifest.repos {
            assert!(entry.worktree_path.exists(), "cleanup must not partially remove worktrees");
        }
        fs::remove_file(&dirty).unwrap();

        let marker = super::super::ownership_marker_path(&manifest.repos[1].worktree_path).unwrap();
        let original = fs::read_to_string(&marker).unwrap();
        let tampered: String =
            original.lines().filter(|line| !line.starts_with("aggregate=")).collect::<Vec<_>>().join("\n");
        fs::write(&marker, tampered).unwrap();
        let error = validate_multi_repo_aggregate_checkout(&manifest.session_root).unwrap_err();
        assert!(error.contains("aggregate ownership marker") || error.contains("aggregate session"), "{error}");
        assert!(cleanup_multi_repo_aggregate_checkout(&manifest.session_root).is_err());
        for entry in &manifest.repos {
            assert!(entry.worktree_path.exists(), "ownership failure must not remove any worktree");
        }
        fs::write(&marker, original).unwrap();

        let removed = cleanup_multi_repo_aggregate_checkout(&manifest.session_root).unwrap();
        assert_eq!(removed.len(), 2);
        assert!(!manifest.session_root.exists());
        for entry in &manifest.repos {
            assert!(!entry.worktree_path.exists());
        }
    }
}
