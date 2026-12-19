//! Local multi-repository workspace discovery.
//!
//! A workspace root need not itself be a Git repository: it can contain
//! independent repositories such as `A1`, `A2`, and `A3`. This module finds
//! those repository roots without changing any state or invoking Git. A `.git`
//! directory or file marks a repository root; a workspace root that is itself
//! a repository yields just that root. Descent stops at each repository
//! boundary, so embedded repositories or submodules are not promoted to
//! separate workspace repositories. Directory symlinks are never followed, so
//! symlink cycles and aliases cannot expand or duplicate the traversal.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use schemars::JsonSchema;
use serde::Serialize;

/// One local Git repository discovered below a workspace root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalGitRepo {
    /// Stable workspace-relative logical name using `/` separators, such as
    /// `A1` or `group/A2`. A workspace root that is itself a repository uses
    /// `.`.
    pub logical_name: String,
    /// Absolute repository root (never the `.git` directory).
    pub root: PathBuf,
}

/// The observable state of one repository in a local workspace.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LocalGitRepoStatus {
    pub logical_name: String,
    pub root: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub changed_files: usize,
    pub changed_paths: Vec<String>,
    pub clean: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Discovers local Git repositories below `workspace_root`, sorted by
/// [`LocalGitRepo::logical_name`]. A missing, non-directory, unreadable, or
/// repository-free root yields an empty list. A root that is itself a Git
/// repository yields only that repository. The result is deterministic for a
/// given tree and is deduplicated by canonical repository root.
pub fn discover_local_git_repos(workspace_root: &Path) -> Vec<LocalGitRepo> {
    let Ok(root) = fs::canonicalize(workspace_root) else {
        return Vec::new();
    };
    if !root.is_dir() {
        return Vec::new();
    }
    if is_git_root(&root) {
        return vec![LocalGitRepo { logical_name: ".".to_string(), root }];
    }

    let mut repos: BTreeMap<String, LocalGitRepo> = BTreeMap::new();
    let mut seen_roots: BTreeSet<PathBuf> = BTreeSet::new();
    let mut pending: Vec<(PathBuf, Vec<String>)> = vec![(root, Vec::new())];

    while let Some((dir, parent_name)) = pending.pop() {
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = read_dir.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());

        for entry in entries {
            let file_name = entry.file_name();
            if file_name == OsStr::new(".git") {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            // `DirEntry::file_type` does not follow symlinks: skipping symlink
            // entries avoids cycles, duplicate aliases, and escaping the root.
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            let child = entry.path();
            let mut logical_parts = parent_name.clone();
            logical_parts.push(file_name.to_string_lossy().into_owned());
            if is_git_root(&child) {
                let canonical = fs::canonicalize(&child).unwrap_or_else(|_| child.clone());
                if seen_roots.insert(canonical.clone()) {
                    let logical_name = logical_parts.join("/");
                    repos.entry(logical_name.clone()).or_insert(LocalGitRepo { logical_name, root: canonical });
                }
                continue;
            }
            pending.push((child, logical_parts));
        }
    }

    repos.into_values().collect()
}

/// Discovers repositories and reads their status without changing any Git state.
pub fn inspect_local_git_workspace(workspace_root: &Path) -> Vec<LocalGitRepoStatus> {
    discover_local_git_repos(workspace_root).into_iter().map(|repo| inspect_repo(repo)).collect()
}

fn inspect_repo(repo: LocalGitRepo) -> LocalGitRepoStatus {
    let run = |args: &[&str]| {
        Command::new("git")
            .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
            .args(args)
            .current_dir(&repo.root)
            .stdin(Stdio::null())
            .output()
    };
    let branch = run(&["branch", "--show-current"])
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|value| !value.is_empty());
    let head = run(&["rev-parse", "--verify", "HEAD"])
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|value| !value.is_empty());
    let status = run(&["status", "--porcelain=v1", "--untracked-files=normal"]);
    let (changed_paths, error) = match status {
        Ok(out) if out.status.success() => (
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| line.get(3..).map(str::trim).filter(|path| !path.is_empty()).map(str::to_owned))
                .collect::<Vec<_>>(),
            None,
        ),
        Ok(out) => (Vec::new(), Some(String::from_utf8_lossy(&out.stderr).trim().to_string())),
        Err(err) => (Vec::new(), Some(err.to_string())),
    };
    let changed_files = changed_paths.len();
    LocalGitRepoStatus {
        logical_name: repo.logical_name,
        root: repo.root,
        branch,
        head,
        changed_files,
        changed_paths,
        clean: error.is_none() && changed_files == 0,
        error,
    }
}

/// Marker-based check: a regular `.git` directory or file marks a working-tree
/// repository root. Symlinked markers are not followed.
fn is_git_root(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join(".git"))
        .is_ok_and(|metadata| metadata.file_type().is_dir() || metadata.file_type().is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = crate::test_tmp().join(format!("h2-ws-repos-{label}-{}", crate::platform::random_hex()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn repo_with_git_dir(path: &Path) {
        fs::create_dir_all(path.join(".git")).unwrap();
    }

    fn repo_with_git_file(path: &Path) {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join(".git"), "gitdir: ../git/worktrees/example\n").unwrap();
    }

    fn names(repos: &[LocalGitRepo]) -> Vec<&str> {
        repos.iter().map(|repo| repo.logical_name.as_str()).collect()
    }

    #[test]
    fn discovers_independent_repositories_under_a_non_git_root() {
        let scratch = Scratch::new("three");
        let root = &scratch.path;
        repo_with_git_dir(&root.join("A1"));
        repo_with_git_file(&root.join("A2"));
        repo_with_git_dir(&root.join("A3"));
        fs::create_dir_all(root.join("plain/sub")).unwrap();

        let repos = discover_local_git_repos(root);
        assert_eq!(names(&repos), vec!["A1", "A2", "A3"]);
        for (repo, expected) in repos.iter().zip(["A1", "A2", "A3"]) {
            assert_eq!(repo.root, fs::canonicalize(root.join(expected)).unwrap());
            assert!(repo.root.is_dir());
            assert!(!repo.root.ends_with(".git"));
        }
        assert_eq!(discover_local_git_repos(root), repos, "repeated discovery is stable");
    }

    #[test]
    fn logical_names_are_relative_slash_paths() {
        let scratch = Scratch::new("nested");
        let root = &scratch.path;
        repo_with_git_file(&root.join("group/deep/A2"));
        repo_with_git_dir(&root.join("A1"));

        let repos = discover_local_git_repos(root);
        assert_eq!(names(&repos), vec!["A1", "group/deep/A2"]);
        assert_eq!(repos[1].root, fs::canonicalize(root.join("group/deep/A2")).unwrap());
    }

    #[test]
    fn skips_git_internals_and_stops_at_repository_boundaries() {
        let scratch = Scratch::new("boundary");
        let root = &scratch.path;
        repo_with_git_dir(&root.join("A1"));
        repo_with_git_dir(&root.join("A1/.git/objects/fake"));
        repo_with_git_dir(&root.join("A1/embedded"));
        repo_with_git_dir(&root.join("A1/nested/sub"));

        let repos = discover_local_git_repos(root);
        assert_eq!(names(&repos), vec!["A1"]);
    }

    #[test]
    fn empty_missing_and_file_roots_yield_no_repositories() {
        let scratch = Scratch::new("empty");
        fs::create_dir_all(scratch.path.join("plain/child")).unwrap();
        assert!(discover_local_git_repos(&scratch.path).is_empty());

        let missing = scratch.path.join("does-not-exist");
        assert!(discover_local_git_repos(&missing).is_empty());

        let file = scratch.path.join("plain/file.txt");
        fs::write(&file, "not a directory").unwrap();
        assert!(discover_local_git_repos(&file).is_empty());
    }

    #[test]
    fn git_workspace_root_yields_only_the_root_itself() {
        let scratch = Scratch::new("root-repo");
        let root = &scratch.path;
        repo_with_git_dir(root);
        repo_with_git_dir(&root.join("nested"));

        let repos = discover_local_git_repos(root);
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].logical_name, ".");
        assert_eq!(repos[0].root, fs::canonicalize(root).unwrap());
    }

    #[test]
    fn inspects_branch_head_and_changed_paths_without_mutating_the_repo() {
        let scratch = Scratch::new("status");
        let repo = scratch.path.join("A1");
        fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let out = Command::new("git").args(args).current_dir(&repo).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "herdr2-test@example.invalid"]);
        run(&["config", "user.name", "Herdr2 Test"]);
        fs::write(repo.join("tracked.txt"), "before\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "initial"]);
        fs::write(repo.join("tracked.txt"), "after\n").unwrap();
        fs::write(repo.join("new.txt"), "new\n").unwrap();

        let status = inspect_local_git_workspace(&scratch.path);
        assert_eq!(status.len(), 1);
        assert_eq!(status[0].logical_name, "A1");
        assert!(status[0].branch.is_some());
        assert!(status[0].head.is_some());
        assert_eq!(status[0].changed_files, 2);
        assert_eq!(status[0].changed_paths, vec!["tracked.txt", "new.txt"]);
        assert!(!status[0].clean);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_cycles_and_aliases_do_not_loop_or_duplicate() {
        use std::os::unix::fs::symlink;

        let scratch = Scratch::new("symlink");
        let root = &scratch.path;
        repo_with_git_dir(&root.join("A1"));
        symlink(root, root.join("loop")).unwrap();
        symlink(root.join("A1"), root.join("alias")).unwrap();
        symlink(root, root.join("A1/back")).unwrap();

        let repos = discover_local_git_repos(root);
        assert_eq!(names(&repos), vec!["A1"]);
        assert_eq!(repos[0].root, fs::canonicalize(root.join("A1")).unwrap());
    }
}
