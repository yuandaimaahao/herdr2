//! Task-level aggregate checkout for non-Git multi-repository workspaces.
//!
//! For every independently discovered repository this creates one daemon-owned worktree on a
//! deterministic, create-only Core-owned task branch (`herdr2/task/<task_id>/<logical_name>`)
//! and persists a validated ownership manifest. Creation is all-or-nothing: any failure removes
//! every worktree and task branch created so far. Cleanup only removes checkouts that still pass
//! ownership, registration, branch and HEAD validation and are completely clean.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    discover_non_git_workspace_repos, marker_value, plan_repo_worktrees, remove_empty_tree, validate_relative_path,
    validate_session_tag,
};
use crate::workspace_repos::{LocalGitRepo, LocalRepoScanOptions};
use crate::worktree as wt;

/// Manifest file stored inside the daemon-owned task checkout root.
pub(crate) const MULTI_REPO_TASK_MANIFEST: &str = "herdr2-multi-task-checkout.json";

/// Delivery mode recorded for task-level aggregate checkouts (commit-native task branches).
pub(crate) const MULTI_REPO_TASK_DELIVERY_MODE: &str = "commits";

const TASK_BRANCH_PREFIX: &str = "herdr2/task/";

/// One repository's task-level aggregate worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct MultiRepoTaskCheckoutEntry {
    /// Stable workspace-relative logical name reported by local repository discovery.
    pub logical_name: String,
    /// Canonical absolute origin repository root.
    pub origin_root: PathBuf,
    /// Workspace-relative repository path using `/` separators.
    pub relative_path: String,
    /// Origin `HEAD` commit the task branch and worktree start from.
    pub base_head: String,
    /// Core-owned create-only task branch checked out in the worktree.
    pub branch: String,
    /// Daemon-owned worktree path under the task checkout root.
    pub worktree_path: PathBuf,
    /// Working directory for commands executed in this repository's worktree.
    pub exec_cwd: PathBuf,
    /// Delivery mode recorded for this repository (currently always `commits`).
    pub delivery_mode: String,
}

/// Persisted manifest for one task-level aggregate checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct MultiRepoTaskCheckoutManifest {
    /// Canonical absolute non-Git workspace root.
    pub workspace_root: PathBuf,
    /// Session tag used to namespace daemon-state paths.
    pub session_tag: String,
    /// Task id embedded in every repository's Core-owned task branch.
    pub task_id: String,
    /// Root directory under daemon state containing the repository worktrees.
    pub session_root: PathBuf,
    /// Per-repository entries, sorted by logical name.
    pub repos: Vec<MultiRepoTaskCheckoutEntry>,
}

/// Path of the task checkout manifest inside `session_root`.
pub(crate) fn task_checkout_manifest_path(session_root: &Path) -> PathBuf {
    session_root.join(MULTI_REPO_TASK_MANIFEST)
}

/// Plans deterministic task-level aggregate worktrees and Core-owned task branches for every
/// independent Git repository discovered below a non-Git `workspace_root`. Read-only.
pub(crate) fn plan_multi_repo_task_checkout(
    workspace_root: &Path,
    state_dir: &Path,
    session_tag: &str,
    task_id: &str,
) -> Result<MultiRepoTaskCheckoutManifest, String> {
    let (workspace_root, state_dir, repos) =
        discover_non_git_workspace_repos(workspace_root, state_dir, &LocalRepoScanOptions::default())?;
    plan_task_from_repos(&workspace_root, &state_dir, session_tag, task_id, &repos)
}

fn plan_task_from_repos(
    workspace_root: &Path,
    state_dir: &Path,
    session_tag: &str,
    task_id: &str,
    repos: &[LocalGitRepo],
) -> Result<MultiRepoTaskCheckoutManifest, String> {
    let session_tag = validate_session_tag(session_tag)?;
    let task_id = validate_task_id(task_id)?;
    let session_root = state_dir.join("worktrees").join("tasks").join(session_tag).join(task_id);
    let planned = plan_repo_worktrees(workspace_root, &session_root, repos, |logical_name| {
        repo_task_branch(task_id, logical_name)
    })?;
    let entries = planned
        .into_iter()
        .map(|planned| MultiRepoTaskCheckoutEntry {
            logical_name: planned.logical_name,
            origin_root: planned.origin_root,
            relative_path: planned.relative_path,
            base_head: planned.base_head,
            branch: planned.branch,
            exec_cwd: planned.worktree_path.clone(),
            worktree_path: planned.worktree_path,
            delivery_mode: MULTI_REPO_TASK_DELIVERY_MODE.to_string(),
        })
        .collect();
    Ok(MultiRepoTaskCheckoutManifest {
        workspace_root: workspace_root.to_path_buf(),
        session_tag: session_tag.to_string(),
        task_id: task_id.to_string(),
        session_root,
        repos: entries,
    })
}

pub(super) fn validate_task_id(raw: &str) -> Result<&str, String> {
    if raw.trim() != raw {
        return Err(format!("invalid task id for a task branch: {raw:?}"));
    }
    wt::task_branch_name(raw)?;
    Ok(raw)
}

pub(super) fn repo_task_branch(task_id: &str, logical_name: &str) -> Result<String, String> {
    let task_id = validate_task_id(task_id)?;
    validate_relative_path(logical_name, "logical repository name")?;
    let base = wt::task_branch_name(task_id)?;
    let digest = crate::drove::crypto::sha256_hex(logical_name.as_bytes());
    let readable: String = crate::checkpoint::slug_segment(logical_name).chars().take(32).collect();
    let branch = format!("{base}/{readable}-{}", &digest[..16]);
    wt::require_branch_name(&branch)?;
    Ok(branch)
}

/// Creates a task-level aggregate checkout: one independent worktree on a create-only Core-owned
/// task branch per discovered repository. All-or-nothing; failures roll back earlier worktrees
/// and branches.
pub(crate) fn create_multi_repo_task_checkout(
    workspace_root: &Path,
    state_dir: &Path,
    session_tag: &str,
    task_id: &str,
) -> Result<MultiRepoTaskCheckoutManifest, String> {
    let plan = plan_multi_repo_task_checkout(workspace_root, state_dir, session_tag, task_id)?;
    create_task_checkout_from_plan(&plan)
}

pub(super) fn create_task_checkout_from_plan(
    plan: &MultiRepoTaskCheckoutManifest,
) -> Result<MultiRepoTaskCheckoutManifest, String> {
    validate_task_manifest_shape(plan)?;
    if plan.repos.is_empty() {
        return Err("no Git repositories discovered to isolate".into());
    }
    let session_root = plan.session_root.as_path();
    if session_root.symlink_metadata().is_ok() {
        return Err(format!(
            "task checkout directory already exists: {}; refusing to overwrite",
            session_root.display()
        ));
    }
    for entry in &plan.repos {
        ensure_task_branch_absent(entry)?;
    }
    fs::create_dir_all(session_root)
        .map_err(|e| format!("failed creating task checkout directory {}: {e}", session_root.display()))?;
    let mut created: Vec<&MultiRepoTaskCheckoutEntry> = Vec::new();
    let result = (|| -> Result<MultiRepoTaskCheckoutManifest, String> {
        for entry in &plan.repos {
            let expected = expected_worktree_path(session_root, &entry.relative_path);
            if entry.worktree_path != expected || entry.exec_cwd != entry.worktree_path {
                return Err(format!("unsafe or inconsistent planned worktree path for {}", entry.logical_name));
            }
            if let Some(parent) = expected.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed creating task checkout parent {}: {e}", parent.display()))?;
            }
            wt::git(
                &entry.origin_root,
                &["worktree", "add", "-b", &entry.branch, &expected.to_string_lossy(), &entry.base_head],
                &[],
            )
            .map_err(|e| format!("failed creating task worktree for {}: {e}", entry.logical_name))?;
            created.push(entry);
            verify_task_worktree(entry)?;
            mark_task_worktree(entry, plan)?;
        }
        let bytes =
            serde_json::to_vec_pretty(plan).map_err(|e| format!("failed serializing task checkout manifest: {e}"))?;
        let manifest_path = task_checkout_manifest_path(session_root);
        if manifest_path.symlink_metadata().is_ok() {
            return Err(format!("task checkout manifest already exists: {}", manifest_path.display()));
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&manifest_path)
            .map_err(|e| format!("failed creating task checkout manifest {}: {e}", manifest_path.display()))?;
        file.write_all(&bytes)
            .map_err(|e| format!("failed writing task checkout manifest {}: {e}", manifest_path.display()))?;
        Ok(plan.clone())
    })();
    if result.is_err() {
        rollback_task_entries(&plan.task_id, &created);
        let _ = fs::remove_file(task_checkout_manifest_path(session_root));
        let _ = remove_empty_tree(session_root);
    }
    result
}

fn ensure_task_branch_absent(entry: &MultiRepoTaskCheckoutEntry) -> Result<(), String> {
    let refname = branch_ref(&entry.branch);
    if let Ok(existing) = wt::git(&entry.origin_root, &["rev-parse", "--verify", "--quiet", &refname], &[]) {
        let location = if existing.is_empty() { String::new() } else { format!(" at {existing}") };
        return Err(format!(
            "task branch {} for {}{location} already exists; refusing to overwrite",
            entry.branch, entry.logical_name
        ));
    }
    Ok(())
}

fn verify_task_worktree(entry: &MultiRepoTaskCheckoutEntry) -> Result<(), String> {
    let refname = branch_ref(&entry.branch);
    let attached = wt::git(&entry.worktree_path, &["symbolic-ref", "-q", "HEAD"], &[])
        .map_err(|e| format!("task worktree for {} is not attached to {}: {e}", entry.logical_name, entry.branch))?;
    if attached != refname {
        return Err(format!(
            "task worktree for {} landed on {attached} instead of task branch {}",
            entry.logical_name, entry.branch
        ));
    }
    let head = wt::git_head_of(&entry.worktree_path)?;
    if head != entry.base_head {
        return Err(format!(
            "task worktree for {} landed at {head} instead of base {}",
            entry.logical_name, entry.base_head
        ));
    }
    Ok(())
}

fn mark_task_worktree(entry: &MultiRepoTaskCheckoutEntry, plan: &MultiRepoTaskCheckoutManifest) -> Result<(), String> {
    let marker = wt::ownership_marker_path(&entry.worktree_path)?;
    if marker.symlink_metadata().is_ok() {
        return Err(format!("ownership marker already exists for {}", entry.worktree_path.display()));
    }
    let body = format!(
        "repo={}\nbase={}\ncreated={}\ntask={}\nbranch={}\naggregate={}\n",
        entry.origin_root.display(),
        entry.base_head,
        plan.session_tag,
        plan.task_id,
        entry.branch,
        plan.session_root.display()
    );
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
        .and_then(|mut file| file.write_all(body.as_bytes()))
        .map_err(|e| format!("failed writing task ownership marker: {e}"))?;
    wt::reuse::write_active_base(&entry.worktree_path, &entry.base_head);
    Ok(())
}

fn rollback_task_entries(task_id: &str, created: &[&MultiRepoTaskCheckoutEntry]) {
    for entry in created.iter().rev() {
        let _ = wt::git(
            &entry.origin_root,
            &["worktree", "remove", "--force", &entry.worktree_path.to_string_lossy()],
            &[],
        );
        let _ = delete_owned_task_branch(task_id, entry);
    }
}

fn expected_worktree_path(session_root: &Path, relative_path: &str) -> PathBuf {
    relative_path.split('/').fold(session_root.to_path_buf(), |path, segment| path.join(segment))
}

fn branch_ref(branch: &str) -> String {
    format!("refs/heads/{branch}")
}

fn validate_task_manifest_shape(manifest: &MultiRepoTaskCheckoutManifest) -> Result<(), String> {
    let session_tag = validate_session_tag(&manifest.session_tag)?;
    if session_tag != manifest.session_tag {
        return Err(format!("invalid session tag {:?}", manifest.session_tag));
    }
    let task_id = validate_task_id(&manifest.task_id)?;
    if task_id != manifest.task_id {
        return Err(format!("invalid task id {:?}", manifest.task_id));
    }
    let workspace_root = manifest.workspace_root.canonicalize().map_err(|e| {
        format!("task checkout workspace root {} is unavailable: {e}", manifest.workspace_root.display())
    })?;
    if workspace_root != manifest.workspace_root || !workspace_root.is_dir() {
        return Err("task checkout manifest workspace root is not canonical".into());
    }
    let expected_tail = Path::new("worktrees").join("tasks").join(&manifest.session_tag).join(&manifest.task_id);
    if !manifest.session_root.is_absolute() || !manifest.session_root.ends_with(&expected_tail) {
        return Err("unsafe or inconsistent task checkout session root".into());
    }
    let mut seen_logical = BTreeSet::new();
    let mut previous_logical: Option<&str> = None;
    let mut seen_relative = BTreeSet::new();
    let mut seen_branches = BTreeSet::new();
    let mut seen_worktrees = BTreeSet::new();
    for entry in &manifest.repos {
        validate_relative_path(&entry.logical_name, "logical repository name")?;
        validate_relative_path(&entry.relative_path, "repository relative path")?;
        wt::require_hex_sha("base_head", &entry.base_head)?;
        let expected_branch = repo_task_branch(&manifest.task_id, &entry.logical_name)?;
        if entry.branch != expected_branch || !entry.branch.starts_with(TASK_BRANCH_PREFIX) {
            return Err(format!(
                "task checkout branch for {} is not the expected Core-owned task branch ({})",
                entry.logical_name, entry.branch
            ));
        }
        if entry.delivery_mode != MULTI_REPO_TASK_DELIVERY_MODE {
            return Err(format!("unsupported delivery mode for {}: {}", entry.logical_name, entry.delivery_mode));
        }
        if !seen_logical.insert(entry.logical_name.clone()) {
            return Err(format!("duplicate logical repository name in task manifest: {}", entry.logical_name));
        }
        if let Some(previous) = previous_logical
            && previous >= entry.logical_name.as_str()
        {
            return Err(format!("task manifest repositories are not sorted by logical name: {}", entry.logical_name));
        }
        previous_logical = Some(entry.logical_name.as_str());
        if !seen_relative.insert(entry.relative_path.clone()) {
            return Err(format!("duplicate repository relative path in task manifest: {}", entry.relative_path));
        }
        if !seen_branches.insert(entry.branch.clone()) {
            return Err(format!("duplicate task branch in task manifest: {}", entry.branch));
        }
        let expected_worktree = expected_worktree_path(&manifest.session_root, &entry.relative_path);
        if entry.worktree_path != expected_worktree || entry.exec_cwd != entry.worktree_path {
            return Err(format!("unsafe or inconsistent task worktree path for {}", entry.logical_name));
        }
        if !seen_worktrees.insert(entry.worktree_path.clone()) {
            return Err(format!("duplicate task worktree path in manifest: {}", entry.worktree_path.display()));
        }
        let origin = entry.origin_root.canonicalize().map_err(|e| {
            format!("task checkout origin repository {} is unavailable: {e}", entry.origin_root.display())
        })?;
        if origin != entry.origin_root || !origin.is_dir() {
            return Err(format!("origin repository root is not canonical: {}", entry.origin_root.display()));
        }
        let expected_origin =
            entry.relative_path.split('/').fold(workspace_root.clone(), |path, segment| path.join(segment));
        if origin != expected_origin {
            return Err(format!("task checkout origin does not match workspace path for {}", entry.logical_name));
        }
    }
    Ok(())
}

/// Loads and structurally validates the persisted task checkout manifest. Shared by the base
/// checkout validator and the candidate-generation checkout validator.
fn load_validated_task_manifest(session_root: &Path) -> Result<(PathBuf, MultiRepoTaskCheckoutManifest), String> {
    let metadata = session_root
        .symlink_metadata()
        .map_err(|e| format!("task checkout directory {} is unavailable: {e}", session_root.display()))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(format!("refusing invalid task checkout directory: {}", session_root.display()));
    }
    let root = session_root
        .canonicalize()
        .map_err(|e| format!("task checkout directory {} is unavailable: {e}", session_root.display()))?;
    let manifest_path = task_checkout_manifest_path(&root);
    let manifest_meta = manifest_path
        .symlink_metadata()
        .map_err(|e| format!("missing task checkout ownership manifest {}: {e}", manifest_path.display()))?;
    if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
        return Err(format!("invalid task checkout ownership manifest: {}", manifest_path.display()));
    }
    let manifest: MultiRepoTaskCheckoutManifest = serde_json::from_slice(
        &fs::read(&manifest_path).map_err(|e| format!("cannot read task checkout manifest: {e}"))?,
    )
    .map_err(|e| format!("invalid task checkout manifest {}: {e}", manifest_path.display()))?;
    validate_task_manifest_shape(&manifest)?;
    if manifest.session_root != root {
        return Err("task checkout manifest session root does not match its directory".into());
    }
    if manifest.repos.is_empty() {
        return Err("task checkout manifest contains no repositories".into());
    }
    Ok((root, manifest))
}

/// Validates a task-level aggregate checkout manifest together with every owned worktree's
/// ownership marker, Git worktree registration, checked-out task branch, branch ref and HEAD.
/// Read-only; returns the persisted manifest. Requires each task branch to still sit at its
/// recorded base commit (the fresh checkout state used before candidate work starts).
pub(crate) fn validate_multi_repo_task_checkout(session_root: &Path) -> Result<MultiRepoTaskCheckoutManifest, String> {
    let (root, manifest) = load_validated_task_manifest(session_root)?;
    for entry in &manifest.repos {
        let head = validate_task_entry_ownership(&manifest, entry, &root)?;
        if head != entry.base_head {
            return Err(format!(
                "task worktree for {} moved from recorded HEAD {} to {}",
                entry.logical_name, entry.base_head, head
            ));
        }
    }
    Ok(manifest)
}

/// Validates ownership and branch attachment of a task checkout while allowing each task branch
/// HEAD to advance from its recorded base (for candidate generation). Read-only.
pub(super) fn validate_multi_repo_task_checkout_for_candidate(
    session_root: &Path,
) -> Result<MultiRepoTaskCheckoutManifest, String> {
    let (root, manifest) = load_validated_task_manifest(session_root)?;
    for entry in &manifest.repos {
        validate_task_entry_ownership(&manifest, entry, &root)?;
    }
    Ok(manifest)
}

fn validate_task_entry_ownership(
    manifest: &MultiRepoTaskCheckoutManifest,
    entry: &MultiRepoTaskCheckoutEntry,
    root: &Path,
) -> Result<String, String> {
    wt::validate_owned_worktree(&entry.origin_root, &entry.worktree_path)?;
    let marker_path = wt::ownership_marker_path(&entry.worktree_path)?;
    let marker_meta = marker_path
        .symlink_metadata()
        .map_err(|e| format!("missing task ownership marker {}: {e}", marker_path.display()))?;
    if marker_meta.file_type().is_symlink() || !marker_meta.is_file() {
        return Err(format!("invalid task ownership marker: {}", marker_path.display()));
    }
    let marker = fs::read_to_string(&marker_path).map_err(|e| format!("cannot read task ownership marker: {e}"))?;
    let marker_repo = marker_value(&marker, "repo")
        .ok_or_else(|| format!("task ownership marker missing repo for {}", entry.logical_name))?;
    let marker_repo_canon =
        Path::new(marker_repo).canonicalize().map_err(|e| format!("task ownership marker repo is unavailable: {e}"))?;
    if marker_repo_canon != entry.origin_root {
        return Err(format!("task worktree for {} is owned by another repository", entry.logical_name));
    }
    if marker_value(&marker, "base") != Some(entry.base_head.as_str()) {
        return Err(format!("task worktree for {} has a mismatched base marker", entry.logical_name));
    }
    if marker_value(&marker, "created") != Some(manifest.session_tag.as_str()) {
        return Err(format!("task worktree for {} has a mismatched session tag marker", entry.logical_name));
    }
    if marker_value(&marker, "task") != Some(manifest.task_id.as_str()) {
        return Err(format!("task worktree for {} has a mismatched task marker", entry.logical_name));
    }
    if marker_value(&marker, "branch") != Some(entry.branch.as_str()) {
        return Err(format!("task ownership marker missing or mismatched branch for {}", entry.logical_name));
    }
    let marker_aggregate = marker_value(&marker, "aggregate")
        .ok_or_else(|| format!("task ownership marker missing session for {}", entry.logical_name))?;
    let marker_aggregate_canon = Path::new(marker_aggregate)
        .canonicalize()
        .map_err(|e| format!("task ownership marker session is unavailable: {e}"))?;
    if marker_aggregate_canon != root {
        return Err(format!("task worktree for {} is owned by another checkout session", entry.logical_name));
    }
    let refname = branch_ref(&entry.branch);
    let attached = wt::git(&entry.worktree_path, &["symbolic-ref", "-q", "HEAD"], &[]).map_err(|e| {
        format!("task worktree for {} is not attached to task branch {}: {e}", entry.logical_name, entry.branch)
    })?;
    if attached != refname {
        return Err(format!(
            "task worktree for {} left task branch {} (HEAD attached to {attached})",
            entry.logical_name, entry.branch
        ));
    }
    let branch_sha = wt::git(&entry.origin_root, &["rev-parse", "--verify", &refname], &[])
        .map_err(|e| format!("task branch {} for {} is missing: {e}", entry.branch, entry.logical_name))?;
    let head = wt::git_head_of(&entry.worktree_path)?;
    if branch_sha != head {
        return Err(format!(
            "task branch {} for {} moved from worktree HEAD {} to {}",
            entry.branch, entry.logical_name, head, branch_sha
        ));
    }
    Ok(head)
}

fn worktree_using_branch(origin_root: &Path, branch: &str, ignore: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let listing = wt::git(origin_root, &["worktree", "list", "--porcelain"], &[])?;
    let target = branch_ref(branch);
    let ignore_canon = ignore.map(|path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    let mut current: Option<PathBuf> = None;
    for line in listing.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            current = Some(PathBuf::from(path));
        } else if let Some(name) = line.strip_prefix("branch ")
            && name.trim() == target
            && let Some(path) = &current
        {
            let canon = path.canonicalize().unwrap_or_else(|_| path.clone());
            if ignore_canon.as_deref() != Some(canon.as_path()) {
                return Ok(Some(canon));
            }
        } else if line.trim().is_empty() {
            current = None;
        }
    }
    Ok(None)
}

fn delete_owned_task_branch(task_id: &str, entry: &MultiRepoTaskCheckoutEntry) -> Result<(), String> {
    let expected = repo_task_branch(task_id, &entry.logical_name)?;
    if entry.branch != expected || !entry.branch.starts_with(TASK_BRANCH_PREFIX) {
        return Err(format!("refusing to delete non-Core-owned branch {} for {}", entry.branch, entry.logical_name));
    }
    if let Some(path) = worktree_using_branch(&entry.origin_root, &entry.branch, None)? {
        return Err(format!(
            "task branch {} for {} is still checked out in {}",
            entry.branch,
            entry.logical_name,
            path.display()
        ));
    }
    let refname = branch_ref(&entry.branch);
    let current = wt::git(&entry.origin_root, &["rev-parse", "--verify", &refname], &[])
        .map_err(|e| format!("task branch {} is missing: {e}", entry.branch))?;
    if current != entry.base_head {
        return Err(format!(
            "task branch {} moved from recorded base {} to {}; refusing to delete it",
            entry.branch, entry.base_head, current
        ));
    }
    wt::git(&entry.origin_root, &["update-ref", "-d", &refname, &entry.base_head], &[])
        .map_err(|e| format!("failed deleting Core-owned task branch {}: {e}", entry.branch))?;
    Ok(())
}

/// Removes all worktrees and Core-owned task branches of a task checkout only when every
/// repository is owned by that manifest, on its recorded branch/base, and completely clean.
/// Dirty, moved-HEAD, foreign or tampered entries refuse the whole cleanup.
pub(crate) fn cleanup_multi_repo_task_checkout(session_root: &Path) -> Result<Vec<String>, String> {
    let manifest = validate_multi_repo_task_checkout(session_root)?;
    for entry in &manifest.repos {
        if let Some(reason) = wt::clean_worktree_reason(&entry.worktree_path) {
            return Err(format!(
                "refusing to remove task checkout: {} ({}) is not clean: {reason}",
                entry.logical_name,
                entry.worktree_path.display()
            ));
        }
    }
    for entry in &manifest.repos {
        if let Some(other) = worktree_using_branch(&entry.origin_root, &entry.branch, Some(&entry.worktree_path))? {
            return Err(format!(
                "refusing to remove task checkout: task branch {} for {} is also checked out in {}",
                entry.branch,
                entry.logical_name,
                other.display()
            ));
        }
    }
    for entry in &manifest.repos {
        wt::discard_owned_worktree(&entry.origin_root, &entry.worktree_path).map_err(|e| {
            format!(
                "failed removing owned task worktree {} ({}): {e}",
                entry.logical_name,
                entry.worktree_path.display()
            )
        })?;
    }
    for entry in &manifest.repos {
        delete_owned_task_branch(&manifest.task_id, entry)
            .map_err(|e| format!("failed removing task branch {} for {}: {e}", entry.branch, entry.logical_name))?;
    }
    let manifest_path = task_checkout_manifest_path(&manifest.session_root);
    fs::remove_file(&manifest_path)
        .map_err(|e| format!("failed removing task checkout manifest {}: {e}", manifest_path.display()))?;
    if !remove_empty_tree(&manifest.session_root) {
        return Err(format!(
            "task checkout directory {} is not empty after removing owned worktrees; remaining files were kept",
            manifest.session_root.display()
        ));
    }
    Ok(manifest.repos.into_iter().map(|entry| entry.logical_name).collect())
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
            let path = crate::test_tmp().join(format!("herdr2-multi-task-{label}-{}", crate::platform::random_hex()));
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

    fn branch_sha(dir: &Path, branch: &str) -> Option<String> {
        let output = Command::new("git")
            .args(["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")])
            .current_dir(dir)
            .output()
            .unwrap();
        if output.status.success() { Some(String::from_utf8_lossy(&output.stdout).trim().to_string()) } else { None }
    }

    fn registered_worktrees(dir: &Path) -> usize {
        run_git(dir, &["worktree", "list", "--porcelain"]).lines().filter(|line| line.starts_with("worktree ")).count()
    }

    fn marker_path(worktree: &Path) -> PathBuf {
        crate::worktree::ownership_marker_path(worktree).unwrap()
    }

    #[test]
    fn task_checkout_creates_independent_branch_worktrees_and_roundtrips_manifest() {
        let scratch = Scratch::new("create");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        let head1 = init_repo(&workspace.join("A1"));
        let head2 = init_repo(&workspace.join("group/A2"));

        let manifest = create_multi_repo_task_checkout(&workspace, &state, "pair-7", "task-42").unwrap();
        assert_eq!(manifest.workspace_root, workspace.canonicalize().unwrap());
        assert_eq!(manifest.session_tag, "pair-7");
        assert_eq!(manifest.task_id, "task-42");
        assert_eq!(manifest.session_root, state.canonicalize().unwrap().join("worktrees/tasks/pair-7/task-42"));
        assert_eq!(manifest.repos.len(), 2);
        assert_eq!(
            manifest.repos.iter().map(|entry| entry.logical_name.as_str()).collect::<Vec<_>>(),
            vec!["A1", "group/A2"]
        );
        let manifest_path = task_checkout_manifest_path(&manifest.session_root);
        assert!(manifest_path.is_file());
        let roundtrip: MultiRepoTaskCheckoutManifest =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(roundtrip, manifest);
        assert_eq!(validate_multi_repo_task_checkout(&manifest.session_root).unwrap(), manifest);

        let mut branches = BTreeSet::new();
        for (index, entry) in manifest.repos.iter().enumerate() {
            assert_eq!(entry.base_head.as_str(), if index == 0 { head1.as_str() } else { head2.as_str() });
            assert_eq!(entry.relative_path, entry.logical_name);
            assert_eq!(entry.worktree_path, manifest.session_root.join(&entry.relative_path));
            assert_eq!(entry.exec_cwd, entry.worktree_path);
            assert_eq!(entry.delivery_mode, MULTI_REPO_TASK_DELIVERY_MODE);
            assert!(entry.branch.starts_with("herdr2/task/task-42/"), "{}", entry.branch);
            assert!(entry.branch.contains("task-42"), "{}", entry.branch);
            assert!(entry.branch.contains(&entry.logical_name.replace('/', "_")), "{}", entry.branch);
            assert!(branches.insert(entry.branch.clone()), "task branches must be unique");
            assert!(entry.worktree_path.is_dir());
            assert_eq!(run_git(&entry.worktree_path, &["rev-parse", "HEAD"]), entry.base_head);
            assert_eq!(run_git(&entry.worktree_path, &["branch", "--show-current"]), entry.branch);
            assert_eq!(branch_sha(&entry.origin_root, &entry.branch).as_deref(), Some(entry.base_head.as_str()));
            let listing = run_git(&entry.origin_root, &["worktree", "list", "--porcelain"]);
            assert!(listing.contains(entry.worktree_path.to_string_lossy().as_ref()), "{listing}");
            let body = fs::read_to_string(marker_path(&entry.worktree_path)).unwrap();
            assert!(body.contains("task=task-42"), "{body}");
            assert!(body.contains(&format!("branch={}", entry.branch)), "{body}");
            assert!(body.contains(&format!("aggregate={}", manifest.session_root.display())), "{body}");
        }

        let removed = cleanup_multi_repo_task_checkout(&manifest.session_root).unwrap();
        assert_eq!(removed, vec!["A1".to_string(), "group/A2".to_string()]);
        assert!(!manifest.session_root.exists());
        assert!(!manifest_path.exists());
        for entry in &manifest.repos {
            assert!(!entry.worktree_path.exists());
            assert_eq!(registered_worktrees(&entry.origin_root), 1);
            assert!(branch_sha(&entry.origin_root, &entry.branch).is_none());
        }
    }

    #[test]
    fn task_checkout_refuses_duplicate_task_and_existing_branch_without_partial_worktrees() {
        let scratch = Scratch::new("duplicate");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        init_repo(&workspace.join("A1"));
        let head2 = init_repo(&workspace.join("A2"));

        let bad_task = plan_multi_repo_task_checkout(&workspace, &state, "pair-dup", "../task").unwrap_err();
        assert!(bad_task.contains("task id"), "{bad_task}");

        let manifest = create_multi_repo_task_checkout(&workspace, &state, "pair-dup", "task-dup").unwrap();
        let error = create_multi_repo_task_checkout(&workspace, &state, "pair-dup", "task-dup").unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(validate_multi_repo_task_checkout(&manifest.session_root).unwrap(), manifest);
        for entry in &manifest.repos {
            assert!(entry.worktree_path.is_dir());
            assert_eq!(run_git(&entry.worktree_path, &["branch", "--show-current"]), entry.branch);
            assert_eq!(branch_sha(&entry.origin_root, &entry.branch).as_deref(), Some(entry.base_head.as_str()));
        }
        cleanup_multi_repo_task_checkout(&manifest.session_root).unwrap();

        let existing_branch = repo_task_branch("task-taken", "A2").unwrap();
        run_git(&workspace.join("A2"), &["branch", &existing_branch, &head2]);
        let error = create_multi_repo_task_checkout(&workspace, &state, "pair-taken", "task-taken").unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert!(error.contains("A2"), "{error}");
        let session_root = state.canonicalize().unwrap().join("worktrees/tasks/pair-taken/task-taken");
        assert!(!session_root.exists(), "refused creation must not leave a task checkout directory");
        for (name, head) in [("A1", None), ("A2", Some(head2.as_str()))] {
            let repo = workspace.join(name);
            assert_eq!(registered_worktrees(&repo), 1, "no partial worktree may remain in {name}");
            let branch = repo_task_branch("task-taken", name).unwrap();
            let expected = if name == "A2" { head } else { None };
            assert_eq!(branch_sha(&repo, &branch).as_deref(), expected, "branch state for {name}");
        }
        assert_eq!(
            branch_sha(&workspace.join("A2"), &existing_branch).as_deref(),
            Some(head2.as_str()),
            "an existing task branch must never be overwritten"
        );
    }

    #[test]
    fn task_checkout_creation_rolls_back_partial_worktrees_and_branches() {
        let scratch = Scratch::new("rollback");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        init_repo(&workspace.join("A1"));
        init_repo(&workspace.join("A2"));
        let mut plan = plan_multi_repo_task_checkout(&workspace, &state, "pair-fail", "task-fail").unwrap();
        assert!(!plan.session_root.exists(), "planning must not create worktrees");
        plan.repos[1].base_head = "0000000000000000000000000000000000000000".into();

        let error = create_task_checkout_from_plan(&plan).unwrap_err();
        assert!(error.contains("A2") || error.contains("failed creating task worktree"), "{error}");
        assert!(!plan.session_root.exists(), "partial task directory must be removed");
        assert!(!task_checkout_manifest_path(&plan.session_root).exists());
        for entry in &plan.repos {
            assert!(!entry.worktree_path.exists());
            assert_eq!(
                registered_worktrees(&entry.origin_root),
                1,
                "no partial worktree may remain registered in {}",
                entry.logical_name
            );
            assert!(
                branch_sha(&entry.origin_root, &entry.branch).is_none(),
                "task branch {} in {} must be rolled back",
                entry.branch,
                entry.logical_name
            );
        }
    }

    #[test]
    fn task_cleanup_refuses_dirty_or_tampered_checkout_and_removes_owned_branches() {
        let scratch = Scratch::new("cleanup");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        init_repo(&workspace.join("A1"));
        init_repo(&workspace.join("A2"));
        let manifest = create_multi_repo_task_checkout(&workspace, &state, "pair-clean", "task-clean").unwrap();

        let dirty = manifest.repos[0].worktree_path.join("dirty.txt");
        fs::write(&dirty, "uncommitted\n").unwrap();
        let error = cleanup_multi_repo_task_checkout(&manifest.session_root).unwrap_err();
        assert!(error.contains("is not clean"), "{error}");
        assert!(manifest.session_root.exists());
        for entry in &manifest.repos {
            assert!(entry.worktree_path.exists(), "cleanup must not partially remove worktrees");
            assert!(branch_sha(&entry.origin_root, &entry.branch).is_some(), "cleanup must not delete branches");
        }
        fs::remove_file(&dirty).unwrap();

        let marker = marker_path(&manifest.repos[1].worktree_path);
        let original = fs::read_to_string(&marker).unwrap();
        let tampered: String =
            original.lines().filter(|line| !line.starts_with("branch=")).collect::<Vec<_>>().join("\n");
        fs::write(&marker, &tampered).unwrap();
        let error = validate_multi_repo_task_checkout(&manifest.session_root).unwrap_err();
        assert!(error.contains("branch") || error.contains("ownership marker"), "{error}");
        assert!(cleanup_multi_repo_task_checkout(&manifest.session_root).is_err());
        for entry in &manifest.repos {
            assert!(entry.worktree_path.exists(), "tampered marker must not remove any worktree");
            assert!(
                branch_sha(&entry.origin_root, &entry.branch).is_some(),
                "tampered marker must not delete branches"
            );
        }

        let foreign = original.replacen(
            &format!("repo={}", manifest.repos[1].origin_root.display()),
            &format!("repo={}", manifest.repos[0].origin_root.display()),
            1,
        );
        assert_ne!(foreign, original);
        fs::write(&marker, &foreign).unwrap();
        let error = validate_multi_repo_task_checkout(&manifest.session_root).unwrap_err();
        assert!(error.contains("owned by another repository"), "{error}");
        assert!(cleanup_multi_repo_task_checkout(&manifest.session_root).is_err());
        assert!(manifest.repos[0].worktree_path.exists());
        assert!(manifest.repos[1].worktree_path.exists());

        fs::write(&marker, &original).unwrap();
        assert_eq!(validate_multi_repo_task_checkout(&manifest.session_root).unwrap(), manifest);
        let removed = cleanup_multi_repo_task_checkout(&manifest.session_root).unwrap();
        assert_eq!(removed.len(), 2);
        assert!(!manifest.session_root.exists());
        for entry in &manifest.repos {
            assert!(!entry.worktree_path.exists());
            assert_eq!(registered_worktrees(&entry.origin_root), 1);
            assert!(branch_sha(&entry.origin_root, &entry.branch).is_none());
        }
    }

    #[test]
    fn task_cleanup_refuses_moved_head_and_keeps_branches() {
        let scratch = Scratch::new("moved");
        let workspace = scratch.path.join("workspace");
        let state = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        init_repo(&workspace.join("A1"));
        init_repo(&workspace.join("A2"));
        let manifest = create_multi_repo_task_checkout(&workspace, &state, "pair-moved", "task-moved").unwrap();

        let moved_repo = &manifest.repos[0];
        run_git(&moved_repo.worktree_path, &["commit", "--allow-empty", "-m", "worker commit"]);
        let moved_head = run_git(&moved_repo.worktree_path, &["rev-parse", "HEAD"]);
        assert_ne!(moved_head, moved_repo.base_head);

        let error = cleanup_multi_repo_task_checkout(&manifest.session_root).unwrap_err();
        assert!(error.contains("moved"), "{error}");
        assert!(manifest.session_root.exists());
        for entry in &manifest.repos {
            assert!(entry.worktree_path.exists(), "moved HEAD must not remove any worktree");
            assert!(branch_sha(&entry.origin_root, &entry.branch).is_some(), "moved HEAD must keep branches");
        }
        assert_eq!(branch_sha(&moved_repo.origin_root, &moved_repo.branch).as_deref(), Some(moved_head.as_str()));
    }
}
