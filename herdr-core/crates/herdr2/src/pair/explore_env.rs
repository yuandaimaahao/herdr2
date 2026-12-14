//! Isolated read-only Explore checkout and cleanup of abandoned checkouts.
use super::types::PairStateFile;
use crate::worktree::{self, OwnedWorktree};
use std::path::{Path, PathBuf};

pub(super) struct Checkout(Option<OwnedWorktree>);

impl Checkout {
    fn remove(&mut self) -> Result<(), String> {
        let Some(w) = self.0.take() else { return Ok(()) };
        worktree::discard_owned_worktree(&w.repo_root, &w.dir)
    }

    pub(super) fn inspect(mut self) -> Result<Vec<String>, String> {
        let w = self.0.as_ref().unwrap();
        let (tree, _) = worktree::pin_tree(&w.dir, &w.base_commit)?;
        let changes = worktree::changed_files_between(&w.dir, &w.base_commit, &tree)?;
        if worktree::git_head_of(&w.dir)? != w.base_commit {
            return Err("exploration moved HEAD".into());
        }
        self.remove().map_err(|e| format!("cannot remove exploration checkout: {e}"))?;
        Ok(changes.into_iter().map(|f| f.path).collect())
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

/// Extracts the owner repo root recorded in `<dir>/.git` -> `<gitdir>/herdr2-owned` (`repo=...`),
/// allowing `sweep` to clean up orphaned exploration checkouts even after their binding unbound (#12).
fn marker_repo_root(dir: &Path) -> Option<PathBuf> {
    let dot = dir.join(".git");
    if dir.is_symlink() || dot.is_symlink() || !dot.is_file() {
        return None;
    }
    let pointer = std::fs::read_to_string(&dot).ok()?;
    let admin = pointer.trim_end().strip_prefix("gitdir: ")?;
    let marker = dir.join(admin).join(worktree::OWNERSHIP_MARKER);
    if marker.is_symlink() || !marker.is_file() {
        return None;
    }
    let body = std::fs::read_to_string(&marker).ok()?;
    for line in body.lines() {
        if let Some(repo) = line.strip_prefix("repo=").map(str::trim).filter(|s| !s.is_empty()) {
            return Some(PathBuf::from(repo));
        }
    }
    None
}

/// Only sweep this daemon's exploration directory before accepting requests.
/// Git registration and the ownership marker must both match a known repository.
pub(super) fn sweep(parent: &Path, state: &PairStateFile) {
    if parent.is_symlink() {
        return;
    }
    let Ok(dirs) = parent.read_dir() else { return };
    let mut known_owners: Vec<PathBuf> = Vec::new();
    for cwd in state
        .bindings
        .values()
        .map(|b| b.cwd.as_str())
        .chain(state.retired_worktrees.values().map(|r| r.owner.as_str()))
    {
        if let Ok(owner) = worktree::normalize_owner(Path::new(cwd))
            && !known_owners.contains(&owner.repo_root)
        {
            known_owners.push(owner.repo_root);
        }
    }
    for entry in dirs.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("herdr2-wt-") {
            continue;
        }
        let path = entry.path();
        if let Some(marker_repo) = marker_repo_root(&path)
            && worktree::discard_owned_worktree(&marker_repo, &path).is_ok()
        {
            continue;
        }
        for repo_root in &known_owners {
            if worktree::discard_owned_worktree(repo_root, &path).is_ok() {
                break;
            }
        }
    }
}

pub(super) fn prepare_at(
    root: &Path,
    subdir: &str,
    parent: &Path,
    commit: &str,
) -> Result<(Checkout, PathBuf), String> {
    if parent.is_symlink() {
        return Err("exploration directory is a symlink".into());
    }
    let w = worktree::create_at(root, parent, commit)?;
    let mut cwd = w.dir.clone();
    let checkout = Checkout(Some(w));
    // Git does not reproduce empty directories. Never traverse a candidate symlink.
    for part in Path::new(subdir).components() {
        let std::path::Component::Normal(name) = part else { return Err("invalid exploration subdirectory".into()) };
        cwd.push(name);
        if cwd.is_symlink() {
            return Err("exploration subdirectory contains a symlink".into());
        }
        if !cwd.is_dir() {
            std::fs::create_dir(&cwd).map_err(|e| e.to_string())?;
        }
    }
    Ok((checkout, cwd))
}
