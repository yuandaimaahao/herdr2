//! Owner checkout classification (Git / non-Git / unborn HEAD) and the explicit opt-in
//! empty root commit that lets Pair bind in a freshly `git init` repository.
//!
//! Classification never leaks raw multi-line Git stderr: an unborn branch is reported as a
//! single clean sentence so RPC errors stay actionable.

use super::{GIT_ACTOR_EMAIL, GIT_ACTOR_NAME, NormalizedOwner, git, new_temp_index, refuse_in_progress};
use std::path::{Path, PathBuf};

/// Git state of a bound owner path.
#[derive(Debug, Clone)]
pub(crate) enum OwnerState {
    /// Not inside a Git work tree (`git rev-parse --show-toplevel` failed).
    NotGitRepo,
    /// Inside a Git work tree whose HEAD has no commit yet (fresh `git init`).
    Unborn { repo_root: PathBuf, branch: Option<String> },
    /// A normal repository with a HEAD commit.
    Ready(NormalizedOwner),
}

impl OwnerState {
    /// True for a Git work tree whose HEAD has no commit yet.
    pub(crate) fn is_unborn(&self) -> bool {
        matches!(self, OwnerState::Unborn { .. })
    }
}

/// Classifies `owner` without leaking raw multi-line Git stderr. `Err` is reserved for an
/// unusable path (missing directory, unreadable prefix), never for a Git-state verdict.
pub(crate) fn classify(owner: &Path) -> Result<OwnerState, String> {
    if !owner.is_dir() {
        return Err(format!("owner path is not a directory: {}", owner.display()));
    }
    let Ok(top) = git(owner, &["rev-parse", "--show-toplevel"], &[]) else {
        return Ok(OwnerState::NotGitRepo);
    };
    let repo_root =
        PathBuf::from(&top).canonicalize().map_err(|e| format!("cannot resolve repository root {top}: {e}"))?;
    let prefix =
        git(owner, &["rev-parse", "--show-prefix"], &[]).map_err(|e| format!("failed resolving owner prefix: {e}"))?;
    let subdir = prefix.trim_end_matches('/').to_string();
    let branch = git(&repo_root, &["branch", "--show-current"], &[]).ok().filter(|s| !s.is_empty());
    if let Ok(head) = git(&repo_root, &["rev-parse", "--verify", "--quiet", "HEAD"], &[])
        && !head.is_empty()
    {
        return Ok(OwnerState::Ready(NormalizedOwner { repo_root, subdir, head, branch }));
    }
    let unborn = git(&repo_root, &["symbolic-ref", "--quiet", "HEAD"], &[])
        .ok()
        .and_then(|r| r.strip_prefix("refs/heads/").map(str::to_string))
        .filter(|s| !s.is_empty());
    Ok(OwnerState::Unborn { repo_root, branch: unborn.or(branch) })
}

/// Human-readable single-line reason for an owner state.
pub(crate) fn state_reason(state: &OwnerState) -> String {
    match state {
        OwnerState::NotGitRepo => "not a Git repository".to_string(),
        OwnerState::Unborn { branch: Some(b), .. } => format!("repository has no commits yet (unborn branch '{b}')"),
        OwnerState::Unborn { branch: None, .. } => "repository has no commits yet".to_string(),
        OwnerState::Ready(norm) => format!("repository HEAD is {}", norm.head),
    }
}

/// Creates an EMPTY root commit on the current unborn branch and returns its SHA.
///
/// Safety invariants: a ready repository is an idempotent no-op (its HEAD is returned), a
/// non-Git directory is refused (never runs `git init`), an in-progress Git operation is
/// refused, and the commit is built from a temporary index so the user's real `.git/index`
/// and working tree — including staged and untracked files — are never touched.
pub(crate) fn empty_initial_commit(owner: &Path) -> Result<String, String> {
    let repo_root = match classify(owner)? {
        OwnerState::Unborn { repo_root, .. } => repo_root,
        OwnerState::Ready(norm) => return Ok(norm.head),
        OwnerState::NotGitRepo => {
            return Err("not a Git repository; refusing to run `git init` implicitly".to_string());
        }
    };
    refuse_in_progress(&repo_root)?;
    let index = new_temp_index();
    let mut env: Vec<(String, String)> = vec![("GIT_INDEX_FILE".into(), index.0.to_string_lossy().into_owned())];
    // Respect the user's configured identity; only fill in the halves that are missing so a
    // fresh environment without a global Git identity still produces a clean commit.
    if git(&repo_root, &["config", "--get", "user.name"], &[]).is_err() {
        env.push(("GIT_AUTHOR_NAME".into(), GIT_ACTOR_NAME.into()));
        env.push(("GIT_COMMITTER_NAME".into(), GIT_ACTOR_NAME.into()));
    }
    if git(&repo_root, &["config", "--get", "user.email"], &[]).is_err() {
        env.push(("GIT_AUTHOR_EMAIL".into(), GIT_ACTOR_EMAIL.into()));
        env.push(("GIT_COMMITTER_EMAIL".into(), GIT_ACTOR_EMAIL.into()));
    }
    let env_refs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    git(
        &repo_root,
        &["commit", "--allow-empty", "--no-verify", "--no-gpg-sign", "-m", "chore: initial commit"],
        &env_refs,
    )
    .map_err(|e| format!("failed creating an empty initial commit: {e}"))?;
    git(&repo_root, &["rev-parse", "HEAD"], &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn scratch(name: &str) -> PathBuf {
        let root = crate::test_tmp().join(format!("h2-owner-{name}-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn unborn(name: &str) -> PathBuf {
        let root = scratch(name);
        run(&root, &["init", "-b", "main"]);
        root
    }

    #[test]
    fn classifies_unborn_repository_without_raw_stderr() {
        let repo = unborn("classify-unborn");
        let state = classify(&repo).unwrap();
        assert!(state.is_unborn(), "{state:?}");
        let reason = state_reason(&state);
        assert!(reason.contains("repository has no commits yet"), "{reason}");
        assert!(reason.contains("'main'"), "{reason}");
        assert!(!reason.contains('\n'), "{reason}");
        assert!(!reason.contains("ambiguous argument"), "{reason}");
    }

    #[test]
    fn classifies_plain_directory_as_not_git() {
        let dir = scratch("classify-plain");
        let state = classify(&dir).unwrap();
        assert!(matches!(state, OwnerState::NotGitRepo), "{state:?}");
        assert_eq!(state_reason(&state), "not a Git repository");
    }

    #[test]
    fn classifies_repository_with_head_as_ready() {
        let repo = unborn("classify-ready");
        run(&repo, &["commit", "--allow-empty", "-m", "base"]);
        let head = run(&repo, &["rev-parse", "HEAD"]);
        match classify(&repo).unwrap() {
            OwnerState::Ready(norm) => {
                assert_eq!(norm.head, head);
                assert_eq!(norm.branch.as_deref(), Some("main"));
            }
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn empty_initial_commit_preserves_index_and_working_tree() {
        let repo = unborn("empty-commit");
        std::fs::write(repo.join("staged.txt"), "staged\n").unwrap();
        run(&repo, &["add", "staged.txt"]);
        std::fs::write(repo.join("note.txt"), "untracked\n").unwrap();
        let index_before = std::fs::read(repo.join(".git/index")).unwrap();

        let head = empty_initial_commit(&repo).unwrap();

        assert_eq!(run(&repo, &["rev-parse", "HEAD"]), head);
        assert_eq!(run(&repo, &["rev-list", "--count", "HEAD"]), "1");
        assert_eq!(run(&repo, &["ls-tree", "-r", "HEAD"]), "", "root commit must be empty");
        assert_eq!(run(&repo, &["ls-files", "--cached"]), "staged.txt", "staged file stays staged");
        assert_eq!(std::fs::read(repo.join(".git/index")).unwrap(), index_before, ".git/index untouched");
        assert_eq!(std::fs::read_to_string(repo.join("note.txt")).unwrap(), "untracked\n");
        assert_eq!(run(&repo, &["status", "--porcelain"]), "A  staged.txt\n?? note.txt");
    }

    #[test]
    fn empty_initial_commit_is_idempotent_when_head_exists() {
        let repo = unborn("empty-idempotent");
        run(&repo, &["commit", "--allow-empty", "-m", "base"]);
        let head = run(&repo, &["rev-parse", "HEAD"]);
        assert_eq!(empty_initial_commit(&repo).unwrap(), head);
        assert_eq!(run(&repo, &["rev-list", "--count", "HEAD"]), "1");
    }

    #[test]
    fn empty_initial_commit_refuses_non_git_directory() {
        let dir = scratch("empty-non-git");
        let error = empty_initial_commit(&dir).unwrap_err();
        assert!(error.contains("not a Git repository"), "{error}");
        assert!(!dir.join(".git").exists(), "must never run `git init`");
    }

    #[test]
    fn empty_initial_commit_refuses_in_progress_operation() {
        let repo = unborn("empty-in-progress");
        std::fs::write(repo.join(".git/MERGE_HEAD"), "0000\n").unwrap();
        let error = empty_initial_commit(&repo).unwrap_err();
        assert!(error.contains("MERGE_HEAD"), "{error}");
        let head =
            Command::new("git").args(["rev-parse", "--verify", "--quiet", "HEAD"]).current_dir(&repo).output().unwrap();
        assert!(!head.status.success(), "no commit may be created during an in-progress operation");
    }
}
