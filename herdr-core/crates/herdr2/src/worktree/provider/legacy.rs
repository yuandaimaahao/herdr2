//! Compatibility for checkouts predating generic provider session markers.
//! These hints may prevent Git fallback, but can never authorize a provider.
use std::path::Path;

pub(super) fn session(root: &Path) -> bool {
    root.join(".harness-worktree.json").is_file()
}

pub(super) fn retained_name(name: &str) -> bool {
    name.starts_with("herdr2-wt-harness-")
}

// Recognize retired state only to keep it out of Git isolation and cleanup.
// Never run the old tool or use its metadata to grant access to paths.
pub(super) fn retired_workspace(root: &Path) -> bool {
    session(root)
        || (root.join("harness.json").is_file()
            && (root.join(".harness-target.json").is_file() || root.join("aosp").is_symlink()))
}
