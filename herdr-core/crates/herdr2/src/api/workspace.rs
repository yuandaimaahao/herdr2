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

/// One repository/path selection for `workspace.commit`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct WorkspaceCommitSelection {
    /// Repository logical name from `workspace.repos`, or its absolute root path.
    pub repo: String,
    /// Repository-relative path to stage and commit.
    pub path: String,
}

impl std::str::FromStr for WorkspaceCommitSelection {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (repo, path) = s.split_once(':').ok_or_else(|| format!("expected REPO:PATH, got {s:?}"))?;
        if repo.trim().is_empty() || path.is_empty() {
            return Err(format!("expected non-empty REPO:PATH, got {s:?}"));
        }
        Ok(Self { repo: repo.trim().to_string(), path: path.to_string() })
    }
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
pub struct WorkspaceCommitParams {
    /// Project directory. It may be a non-Git directory containing independent Git repositories. Defaults to the current directory.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Repository/path selection in `REPO:PATH` form (repeatable; REPO is a logical name from `workspace repos`).
    #[arg(long = "selection", value_name = "REPO:PATH", required = true)]
    #[serde(default)]
    pub selections: Vec<WorkspaceCommitSelection>,
    /// Commit message shared by every selected repository.
    #[arg(long, short = 'm', value_name = "TEXT")]
    pub message: String,
    /// Validate selections and report the planned per-repository commits without running Git.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
}

/// Per-repository result for `workspace.commit`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct WorkspaceCommitRepositoryResult {
    pub logical_name: String,
    pub root: String,
    pub paths: Vec<String>,
    pub attempted: bool,
    pub succeeded: bool,
    pub failed: bool,
    /// Command phase reached: `dry_run`, `add`, `commit`, or `done`.
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceCommitResult {
    pub workspace_root: String,
    pub dry_run: bool,
    pub message: String,
    pub repositories: Vec<WorkspaceCommitRepositoryResult>,
    pub repository_count: usize,
    pub attempted_count: usize,
    pub succeeded_count: usize,
    pub failed_count: usize,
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

#[derive(Debug)]
struct WorkspaceCommitPlan {
    logical_name: String,
    root: std::path::PathBuf,
    paths: Vec<String>,
}

fn normalize_commit_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("path must not be empty".into());
    }
    if raw.chars().any(char::is_control) {
        return Err(format!("unsafe repository path {raw:?}: control characters are not allowed"));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(format!("unsafe repository path {raw:?}: path must be repository-relative"));
    }
    if raw.contains('\\') {
        return Err(format!("unsafe repository path {raw:?}: use '/' separators"));
    }
    if raw.contains(':') {
        return Err(format!("unsafe repository path {raw:?}: ':' is not allowed"));
    }
    let path = raw.trim_end_matches('/');
    if path.is_empty() {
        return Err(format!("unsafe repository path {raw:?}: path is empty"));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.eq_ignore_ascii_case(".git") {
            return Err(format!("unsafe repository path {raw:?}: path segments must be plain relative names"));
        }
    }
    Ok(path.to_string())
}

fn resolve_commit_repository(
    repo_ref: &str,
    workspace_root: &std::path::Path,
    repos: &[crate::workspace_repos::LocalGitRepo],
) -> Option<usize> {
    if let Some(index) = repos.iter().position(|repo| repo.logical_name == repo_ref) {
        return Some(index);
    }
    let candidate = std::path::Path::new(repo_ref);
    let candidate = if candidate.is_absolute() { candidate.to_path_buf() } else { workspace_root.join(candidate) };
    let canonical = candidate.canonicalize().ok()?;
    repos.iter().position(|repo| repo.root == canonical)
}

fn plan_workspace_commit(
    workspace_root: &std::path::Path,
    repos: &[crate::workspace_repos::LocalGitRepo],
    selections: &[WorkspaceCommitSelection],
) -> Result<Vec<WorkspaceCommitPlan>, RpcError> {
    if selections.is_empty() {
        return Err(RpcError::invalid_params(
            "workspace.commit requires at least one repository/path selection (use --selection REPO:PATH or selections)",
        ));
    }
    let mut plans: Vec<WorkspaceCommitPlan> = Vec::new();
    let mut seen_paths: Vec<std::collections::BTreeSet<String>> = Vec::new();
    for selection in selections {
        let repo_ref = selection.repo.trim();
        if repo_ref.is_empty() {
            return Err(RpcError::invalid_params("workspace.commit repository selection must not be empty"));
        }
        let Some(repo_index) = resolve_commit_repository(repo_ref, workspace_root, repos) else {
            return Err(RpcError::invalid_params(format!(
                "repository {repo_ref:?} is not a discovered repository in {}",
                workspace_root.display()
            )));
        };
        let repo = &repos[repo_index];
        let path = normalize_commit_path(&selection.path)
            .map_err(|e| RpcError::invalid_params(format!("repository {}: {e}", repo.logical_name)))?;
        let plan_index = match plans.iter().position(|plan| plan.logical_name == repo.logical_name) {
            Some(index) => index,
            None => {
                plans.push(WorkspaceCommitPlan {
                    logical_name: repo.logical_name.clone(),
                    root: repo.root.clone(),
                    paths: Vec::new(),
                });
                seen_paths.push(std::collections::BTreeSet::new());
                plans.len() - 1
            }
        };
        if !seen_paths[plan_index].insert(path.clone()) {
            return Err(RpcError::invalid_params(format!(
                "duplicate path {path:?} for repository {}",
                repo.logical_name
            )));
        }
        plans[plan_index].paths.push(path);
    }
    Ok(plans)
}

fn run_git_commit_step(root: &std::path::Path, args: &[&str]) -> Result<(), String> {
    let output = crate::platform::bg_command("git")
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("failed to start git {}: {e}", args.first().copied().unwrap_or("command")))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("git {} exited with status {}", args.first().copied().unwrap_or("command"), output.status)
    };
    Err(detail)
}

fn run_workspace_commit(
    workspace_root: &std::path::Path,
    selections: &[WorkspaceCommitSelection],
    message: &str,
    dry_run: bool,
) -> Result<WorkspaceCommitResult, RpcError> {
    if message.trim().is_empty() {
        return Err(RpcError::invalid_params("workspace.commit requires a non-empty commit message"));
    }
    let repos = crate::workspace_repos::discover_local_git_repos(workspace_root);
    if repos.iter().any(|repo| repo.logical_name == "." || repo.root == workspace_root) {
        return Err(RpcError::invalid_params(format!(
            "workspace {} is itself a Git repository; workspace.commit requires a non-Git root containing independent Git repositories",
            workspace_root.display()
        )));
    }
    if repos.is_empty() {
        return Err(RpcError::invalid_params(format!(
            "no Git repositories found under workspace {}",
            workspace_root.display()
        )));
    }
    let plans = plan_workspace_commit(workspace_root, &repos, selections)?;
    let mut repositories = Vec::with_capacity(plans.len());
    let mut attempted_count = 0usize;
    let mut succeeded_count = 0usize;
    let mut failed_count = 0usize;
    for plan in &plans {
        let mut result = WorkspaceCommitRepositoryResult {
            logical_name: plan.logical_name.clone(),
            root: plan.root.to_string_lossy().into_owned(),
            paths: plan.paths.clone(),
            attempted: false,
            succeeded: false,
            failed: false,
            phase: if dry_run { "dry_run".into() } else { "add".into() },
            error: None,
        };
        if dry_run {
            repositories.push(result);
            continue;
        }
        result.attempted = true;
        attempted_count += 1;
        let mut add_args: Vec<&str> = vec!["add", "-A", "--"];
        add_args.extend(plan.paths.iter().map(String::as_str));
        if let Err(error) = run_git_commit_step(&plan.root, &add_args) {
            result.failed = true;
            result.phase = "add".into();
            result.error = Some(error);
            failed_count += 1;
            repositories.push(result);
            continue;
        }
        let mut commit_args: Vec<&str> = vec!["commit", "-m", message, "--"];
        commit_args.extend(plan.paths.iter().map(String::as_str));
        if let Err(error) = run_git_commit_step(&plan.root, &commit_args) {
            result.failed = true;
            result.phase = "commit".into();
            result.error = Some(error);
            failed_count += 1;
            repositories.push(result);
            continue;
        }
        result.succeeded = true;
        result.phase = "done".into();
        succeeded_count += 1;
        repositories.push(result);
    }
    let repository_count = repositories.len();
    Ok(WorkspaceCommitResult {
        workspace_root: workspace_root.to_string_lossy().into_owned(),
        dry_run,
        message: message.to_string(),
        repositories,
        repository_count,
        attempted_count,
        succeeded_count,
        failed_count,
    })
}

pub(super) async fn workspace_commit(_: Ctx<'_>, p: WorkspaceCommitParams) -> Result<WorkspaceCommitResult, RpcError> {
    let WorkspaceCommitParams { cwd, selections, message, dry_run } = p;
    let cwd = cwd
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
    tokio::task::spawn_blocking(move || run_workspace_commit(&root, &selections, &message, dry_run))
        .await
        .map_err(|e| RpcError::internal(format!("workspace commit task panicked: {e}")))?
}
