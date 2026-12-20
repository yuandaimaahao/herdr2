//! Eager-bind checkout resolution (single-repository snapshots and multi-repo preflight).
use super::*;

/// Eager-bind checkout resolution. Single-repository/provider paths keep the legacy
/// detached checkout; non-Git workspace roots with independent Git repositories prepare a
/// verified preflight aggregate checkout so the worker can start immediately.
pub(crate) fn ensure_bind_isolation(
    state_dir: &std::path::Path,
    binding: &PairBinding,
    dispatch_id: &str,
) -> Result<IsolationDecision, RpcError> {
    if super::super::provider::bound(std::path::Path::new(&binding.cwd))
        || binding.active_worktree.as_ref().is_some_and(|d| super::super::provider::managed(std::path::Path::new(d)))
    {
        return ensure_dispatch_isolation(state_dir, binding, false, dispatch_id, false, false);
    }
    match crate::worktree::normalize_owner(std::path::Path::new(&binding.cwd)) {
        Ok(_) => ensure_dispatch_isolation(state_dir, binding, false, dispatch_id, false, false),
        Err(e) => {
            if let Some((workspace_root, repos)) = multi_repo::workspace(&binding.cwd) {
                return multi_repo::ensure_multi_repo_bind_isolation(
                    state_dir,
                    binding,
                    dispatch_id,
                    &workspace_root,
                    &repos,
                );
            }
            Err(RpcError::new(
                "cannot_isolate",
                format!(
                    "Pair requires an isolated Git worktree, but the bound cwd {} cannot be isolated: {e}",
                    binding.cwd
                ),
                "initialize the workspace as a Git repository with at least one commit, then retry",
            ))
        }
    }
}
