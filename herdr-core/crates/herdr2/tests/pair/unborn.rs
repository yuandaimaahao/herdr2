//! Pair bind on a freshly `git init` repository (unborn HEAD, zero commits).
use super::*;
use std::process::Command;

fn git(dir: &std::path::Path, args: &[&str]) -> String {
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

fn unborn_repo(s: &Session, name: &str) -> std::path::PathBuf {
    let repo = s.root.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    repo
}

fn bind_args<'a>(main: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["pair", "bind", "--kind", "acp", "--main", main, "--agent", "fake", "--sandbox", "false"];
    args.extend_from_slice(extra);
    args
}

#[test]
fn bind_on_unborn_repo_without_opt_in_fails_cleanly() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = unborn_repo(&s, "unborn-no-flag");
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());

    let (_, err) = s.err(&[&["--json"], &bind_args(&main, &[])[..]].concat());
    assert_eq!(err["error"]["kind"], "cannot_isolate", "{err}");
    let message = err["error"]["message"].as_str().unwrap();
    assert!(message.contains("cannot be isolated"), "{message}");
    assert!(message.contains("repository has no commits yet"), "{message}");
    assert!(message.contains("unborn branch 'main'"), "{message}");
    assert!(!message.contains("ambiguous argument"), "{message}");
    assert!(!message.contains('\n'), "{message}");
    let hint = err["error"]["hint"].as_str().unwrap();
    assert!(hint.contains("--init-empty-commit"), "{hint}");
    assert!(!hint.contains("initialize the workspace as a Git repository"), "{hint}");

    let b = s.json(&["pair", "status", "--main", &main])["binding"].clone();
    assert_eq!(b["status"], "error", "{b}");
    assert!(b["lastError"].as_str().unwrap().contains("no commits yet"), "{b}");
    assert!(b["activeWorktree"].is_null(), "{b}");
}

#[test]
fn bind_on_unborn_repo_with_opt_in_creates_empty_commit_and_preserves_files() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = unborn_repo(&s, "unborn-flag");
    std::fs::write(repo.join("staged.txt"), "staged\n").unwrap();
    git(&repo, &["add", "staged.txt"]);
    std::fs::write(repo.join("note.txt"), "untracked\n").unwrap();
    let index_before = std::fs::read(repo.join(".git/index")).unwrap();
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());

    let binding = s.json(&bind_args(&main, &["--init-empty-commit"]));
    assert!(binding["activeWorktree"].as_str().is_some_and(|w| !w.is_empty()), "{binding}");

    // Exactly one commit, and it is empty: the user's files stay uncommitted.
    assert_eq!(git(&repo, &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(git(&repo, &["ls-tree", "-r", "HEAD"]), "");
    assert_eq!(git(&repo, &["ls-files", "--cached"]), "staged.txt");
    assert_eq!(std::fs::read(repo.join(".git/index")).unwrap(), index_before, ".git/index untouched");
    assert_eq!(std::fs::read_to_string(repo.join("note.txt")).unwrap(), "untracked\n");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "A  staged.txt\n?? note.txt");
}

#[test]
fn bind_on_non_git_dir_with_opt_in_still_fails_and_never_runs_git_init() {
    let s = Session::new();
    configure_fake_preset(&s);
    let dir = s.root.join("plain-dir");
    std::fs::create_dir_all(&dir).unwrap();
    let main = spawn_mock_claude_terminal(&s, dir.to_str().unwrap());

    let (_, err) = s.err(&[&["--json"], &bind_args(&main, &["--init-empty-commit"])[..]].concat());
    assert_eq!(err["error"]["kind"], "cannot_isolate", "{err}");
    let message = err["error"]["message"].as_str().unwrap();
    assert!(message.contains("not a Git repository"), "{message}");
    assert!(!message.contains("ambiguous argument"), "{message}");
    let hint = err["error"]["hint"].as_str().unwrap();
    assert!(hint.contains("initialize the workspace as a Git repository"), "{hint}");
    assert!(!dir.join(".git").exists(), "bind must never run `git init`");
}

#[test]
fn bind_opt_in_is_idempotent_when_repository_already_has_head() {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("ready-repo");
    init_git_repo(&repo);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());

    let binding = s.json(&bind_args(&main, &["--init-empty-commit"]));
    assert!(binding["activeWorktree"].as_str().is_some_and(|w| !w.is_empty()), "{binding}");
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head, "no extra commit is created");
}
