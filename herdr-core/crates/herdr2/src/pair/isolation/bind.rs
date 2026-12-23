//! Eager-bind checkout resolution (single-repository snapshots and multi-repo preflight).
use super::*;
use crate::worktree::owner::{self, OwnerState};

/// Fail-closed `cannot_isolate` error for a bound cwd that cannot be isolated. `unborn` selects
/// the actionable hint (initial commit vs. Git initialization) and `verb` ends it (`retry` for
/// bind/explore, `re-dispatch` for dispatch).
fn isolation_error(cwd: &str, reason: &str, unborn: bool, verb: &str) -> RpcError {
    let hint = if unborn {
        format!(
            "make an initial commit in the bound repository, or re-run `h2 pair bind --init-empty-commit` to create an empty root commit, then {verb}"
        )
    } else {
        format!("initialize the workspace as a Git repository with at least one commit, then {verb}")
    };
    RpcError::new(
        "cannot_isolate",
        format!("Pair requires an isolated Git worktree, but the bound cwd {cwd} cannot be isolated: {reason}"),
        hint,
    )
}

/// Shared classification error for dispatch and explore paths (no checkout is prepared here).
pub(super) fn classify_error(cwd: &str, state: &OwnerState, verb: &str) -> RpcError {
    isolation_error(cwd, &owner::state_reason(state), state.is_unborn(), verb)
}

/// Error for a bound cwd that cannot even be classified (missing directory, unreadable prefix).
pub(super) fn unusable_error(cwd: &str, reason: &str, verb: &str) -> RpcError {
    isolation_error(cwd, reason, false, verb)
}

/// Eager-bind checkout resolution. Single-repository/provider paths keep the legacy
/// detached checkout; non-Git workspace roots with independent Git repositories prepare a
/// verified preflight aggregate checkout so the worker can start immediately.
///
/// `init_empty_commit` is the explicit opt-in that creates an empty root commit in a verified
/// unborn repository so the checkout can be prepared; it never runs `git init` and never
/// touches the index or working tree.
pub(crate) fn ensure_bind_isolation(
    state_dir: &std::path::Path,
    binding: &PairBinding,
    dispatch_id: &str,
    init_empty_commit: bool,
) -> Result<IsolationDecision, RpcError> {
    if super::super::provider::bound(std::path::Path::new(&binding.cwd))
        || binding.active_worktree.as_ref().is_some_and(|d| super::super::provider::managed(std::path::Path::new(d)))
    {
        return ensure_dispatch_isolation(state_dir, binding, false, dispatch_id, false, false);
    }
    let state = owner::classify(std::path::Path::new(&binding.cwd))
        .map_err(|e| isolation_error(&binding.cwd, &e, false, "retry"))?;
    match state {
        OwnerState::Ready(_) => ensure_dispatch_isolation(state_dir, binding, false, dispatch_id, false, false),
        OwnerState::Unborn { .. } if init_empty_commit => {
            owner::empty_initial_commit(std::path::Path::new(&binding.cwd))
                .map_err(|e| isolation_error(&binding.cwd, &e, true, "retry"))?;
            ensure_dispatch_isolation(state_dir, binding, false, dispatch_id, false, false)
        }
        OwnerState::Unborn { .. } => Err(classify_error(&binding.cwd, &state, "retry")),
        OwnerState::NotGitRepo => {
            if let Some((workspace_root, repos)) = multi_repo::workspace(&binding.cwd) {
                return multi_repo::ensure_multi_repo_bind_isolation(
                    state_dir,
                    binding,
                    dispatch_id,
                    &workspace_root,
                    &repos,
                );
            }
            Err(classify_error(&binding.cwd, &state, "retry"))
        }
    }
}
