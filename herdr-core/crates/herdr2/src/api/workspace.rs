//! Local workspace repository discovery and worktree-plan RPC handlers and types.

use super::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
pub struct WorkspaceReposParams {
    /// Project directory. It may be a non-Git directory containing independent Git repositories. Defaults to the current directory.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Maximum subdirectory depth below the workspace root to scan (1 = direct children; default: unlimited).
    #[arg(long, value_name = "N")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<usize>,
    /// Directory names to skip while scanning (repeatable). The workspace root itself is never excluded.
    #[arg(long = "exclude", value_name = "NAME")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct WorkspaceReposResult {
    pub workspace_root: String,
    pub repositories: Vec<crate::workspace_repos::LocalGitRepoStatus>,
    pub repository_count: usize,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
pub struct WorkspaceWorktreePlanParams {
    /// Project directory. It may be a non-Git directory containing independent Git repositories. Defaults to the current directory.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Session tag used for planned worktree branches and daemon-state paths.
    #[arg(long, value_name = "TAG")]
    pub session_tag: String,
    /// Maximum subdirectory depth below the workspace root to scan (1 = direct children; default: unlimited).
    #[arg(long, value_name = "N")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<usize>,
    /// Directory names to skip while scanning (repeatable). The workspace root itself is never excluded.
    #[arg(long = "exclude", value_name = "NAME")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceWorktreePlanResult {
    /// Canonical absolute non-Git workspace root.
    pub workspace_root: String,
    /// Session tag used to namespace branches and daemon-state paths.
    pub session_tag: String,
    /// Root directory under daemon state mirroring the workspace's repository layout.
    pub session_root: String,
    /// Per-repository planned worktrees, sorted by logical name.
    pub repositories: Vec<crate::worktree::multi_repo::MultiRepoWorktreeEntry>,
    pub repository_count: usize,
}

pub(super) async fn workspace_repos(_: Ctx<'_>, p: WorkspaceReposParams) -> Result<WorkspaceReposResult, RpcError> {
    let cwd = p
        .cwd
        .filter(|value| !value.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .ok_or_else(|| RpcError::invalid_params("workspace directory is unavailable"))?;
    let root = cwd
        .canonicalize()
        .map_err(|e| RpcError::invalid_params(format!("invalid workspace directory {}: {e}", cwd.display())))?;
    if !root.is_dir() {
        return Err(RpcError::invalid_params(format!("workspace directory is not a directory: {}", root.display())));
    }
    let options = crate::workspace_repos::LocalRepoScanOptions { max_depth: p.max_depth, exclude: p.exclude };
    let repositories = crate::workspace_repos::inspect_local_git_workspace_with_options(&root, &options);
    let repository_count = repositories.len();
    Ok(WorkspaceReposResult { workspace_root: root.to_string_lossy().into_owned(), repositories, repository_count })
}

pub(super) async fn workspace_worktree_plan(
    core: Ctx<'_>,
    p: WorkspaceWorktreePlanParams,
) -> Result<WorkspaceWorktreePlanResult, RpcError> {
    let cwd = p
        .cwd
        .filter(|value| !value.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .ok_or_else(|| RpcError::invalid_params("workspace directory is unavailable"))?;
    let root = cwd
        .canonicalize()
        .map_err(|e| RpcError::invalid_params(format!("invalid workspace directory {}: {e}", cwd.display())))?;
    if !root.is_dir() {
        return Err(RpcError::invalid_params(format!("workspace directory is not a directory: {}", root.display())));
    }
    let state_dir = core.paths.state.clone();
    let options = crate::workspace_repos::LocalRepoScanOptions { max_depth: p.max_depth, exclude: p.exclude };
    let session_tag = p.session_tag;
    tokio::task::spawn_blocking(move || plan_workspace_worktree(&root, &state_dir, &session_tag, &options))
        .await
        .map_err(|e| RpcError::internal(format!("multi-repository worktree plan task panicked: {e}")))?
}

fn plan_workspace_worktree(
    root: &std::path::Path,
    state_dir: &std::path::Path,
    session_tag: &str,
    options: &crate::workspace_repos::LocalRepoScanOptions,
) -> Result<WorkspaceWorktreePlanResult, RpcError> {
    let manifest = crate::worktree::multi_repo::plan_multi_repo_session_worktrees_with_options(
        root, state_dir, session_tag, options,
    )
    .map_err(|e| {
        RpcError::invalid_params(format!("multi-repository worktree plan failed: {e}")).with_hint(
            "check the workspace directory, session tag, daemon state directory, and that every repository has a valid HEAD commit",
        )
    })?;
    let repositories = manifest.repos;
    let repository_count = repositories.len();
    Ok(WorkspaceWorktreePlanResult {
        workspace_root: manifest.workspace_root.to_string_lossy().into_owned(),
        session_tag: manifest.session_tag,
        session_root: manifest.session_root.to_string_lossy().into_owned(),
        repositories,
        repository_count,
    })
}
