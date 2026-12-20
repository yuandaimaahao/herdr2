//! Pure planning for multi-repository session worktrees.
//!
//! A non-Git project root can contain several independent Git repositories. This module
//! discovers those repositories and computes a deterministic manifest of per-repository
//! worktree paths and branches under daemon state. It does not create directories,
//! branches, or worktrees, and does not change session spawn or merge behavior.

use std::collections::BTreeSet;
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
    let workspace_root = canonical_existing_dir(workspace_root, "workspace root")?;
    let state_dir = canonical_existing_dir(state_dir, "daemon state directory")?;
    let repos = discover_local_git_repos_with_options(&workspace_root, options);
    if repos.iter().any(|repo| repo.logical_name == "." || repo.root == workspace_root) {
        return Err(format!(
            "workspace root {} is a Git repository; multi-repository worktree planning requires a non-Git root containing independent Git repositories",
            workspace_root.display()
        ));
    }
    plan_from_repos(&workspace_root, &state_dir, session_tag, &repos)
}

fn canonical_existing_dir(path: &Path, label: &str) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("{label} {} is unavailable: {e}; ensure it exists and is readable", path.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{label} is not a directory: {}", canonical.display()));
    }
    Ok(canonical)
}

fn plan_from_repos(
    workspace_root: &Path,
    state_dir: &Path,
    session_tag: &str,
    repos: &[LocalGitRepo],
) -> Result<MultiRepoWorktreeManifest, String> {
    let session_tag = validate_session_tag(session_tag)?;
    let session_root = state_dir.join("worktrees").join("sessions").join(session_tag);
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
        let branch = repo_session_branch(session_tag, &repo.logical_name);
        super::require_branch_name(&branch)
            .map_err(|e| format!("invalid planned branch for {}: {e}", repo.logical_name))?;
        if !seen_branches.insert(branch.clone()) {
            return Err(format!("duplicate planned worktree branch: {branch}"));
        }
        let worktree_path = relative_path.split('/').fold(session_root.clone(), |path, segment| path.join(segment));
        if !worktree_path.starts_with(&session_root) || worktree_path == session_root {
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
        entries.push(MultiRepoWorktreeEntry {
            logical_name,
            origin_root,
            relative_path,
            base_head,
            branch,
            exec_cwd: worktree_path.clone(),
            worktree_path,
        });
    }
    entries.sort_by(|a, b| a.logical_name.cmp(&b.logical_name));

    Ok(MultiRepoWorktreeManifest {
        workspace_root: workspace_root.to_path_buf(),
        session_tag: session_tag.to_string(),
        session_root,
        repos: entries,
    })
}

fn repository_head(root: &Path) -> Result<String, String> {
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

fn validate_relative_path(raw: &str, label: &str) -> Result<(), String> {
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

fn validate_session_tag(raw: &str) -> Result<&str, String> {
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
}
