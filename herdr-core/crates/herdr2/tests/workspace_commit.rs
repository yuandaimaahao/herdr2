#![cfg(unix)]

mod common;

use common::*;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Herdr2 Test")
        .env("GIT_AUTHOR_EMAIL", "test@herdr2.local")
        .env("GIT_COMMITTER_NAME", "Herdr2 Test")
        .env("GIT_COMMITTER_EMAIL", "test@herdr2.local")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?} in {} failed: {}", dir.display(), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(dir: &Path) -> String {
    fs::create_dir_all(dir.join("src")).unwrap();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Herdr2 Test"]);
    git(dir, &["config", "user.email", "test@herdr2.local"]);
    for name in ["selected.txt", "other.txt"] {
        fs::write(dir.join(name), "base\n").unwrap();
    }
    fs::write(dir.join("src/shared.txt"), "base\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "base"]);
    git(dir, &["rev-parse", "HEAD"])
}

fn dirty_selected(repo: &Path) {
    fs::write(repo.join("selected.txt"), "changed\n").unwrap();
    fs::write(repo.join("other.txt"), "unselected\n").unwrap();
    fs::write(repo.join("src/shared.txt"), "shared changed\n").unwrap();
}

fn workspace_with_repos(s: &Session, names: &[&str]) -> (std::path::PathBuf, Vec<(String, std::path::PathBuf)>) {
    let workspace = s.root.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let mut repos = Vec::new();
    for name in names {
        let repo = workspace.join(name);
        init_repo(&repo);
        dirty_selected(&repo);
        repos.push(((*name).to_string(), repo));
    }
    (workspace, repos)
}

#[test]
fn workspace_commit_dry_run_then_scopes_each_repository_commit() {
    let s = Session::new();
    let (workspace, repos) = workspace_with_repos(&s, &["A1", "A2"]);
    let a1 = &repos[0].1;
    let a2 = &repos[1].1;
    fs::write(a1.join("new.txt"), "new\n").unwrap();
    fs::write(a2.join("unselected_new.txt"), "keep untracked\n").unwrap();
    let before = [git(a1, &["rev-parse", "HEAD"]), git(a2, &["rev-parse", "HEAD"])];
    let ws = workspace.canonicalize().unwrap();

    let dry = rpc_ok(
        &s,
        "workspace.commit",
        json!({
            "cwd": workspace.to_string_lossy(),
            "dry_run": true,
            "message": "would commit",
            "selections": [
                {"repo": "A1", "path": "selected.txt"},
                {"repo": "A1", "path": "new.txt"},
                {"repo": "A2", "path": "selected.txt"}
            ]
        }),
    );
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["workspace_root"], ws.to_string_lossy().as_ref());
    assert_eq!(dry["repository_count"], 2);
    assert_eq!(dry["attempted_count"], 0);
    assert_eq!(dry["succeeded_count"], 0);
    assert_eq!(dry["failed_count"], 0);
    let rows = dry["repositories"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["logical_name"], "A1");
    assert_eq!(rows[0]["paths"], json!(["selected.txt", "new.txt"]));
    assert_eq!(rows[0]["phase"], "dry_run");
    assert_eq!(rows[0]["attempted"], false);
    assert_eq!(rows[1]["logical_name"], "A2");
    assert_eq!(rows[1]["root"], a2.canonicalize().unwrap().to_string_lossy().as_ref());
    assert_eq!([git(a1, &["rev-parse", "HEAD"]), git(a2, &["rev-parse", "HEAD"])], before);
    assert!(git(a1, &["status", "--porcelain"]).contains("selected.txt"));

    let committed = rpc_ok(
        &s,
        "workspace.commit",
        json!({
            "cwd": workspace.to_string_lossy(),
            "message": "commit selected",
            "selections": [
                {"repo": "A1", "path": "selected.txt"},
                {"repo": "A1", "path": "new.txt"},
                {"repo": a2.canonicalize().unwrap().to_string_lossy(), "path": "selected.txt"}
            ]
        }),
    );
    assert_eq!(committed["dry_run"], false);
    assert_eq!(committed["message"], "commit selected");
    assert_eq!(committed["repository_count"], 2);
    assert_eq!(committed["attempted_count"], 2);
    assert_eq!(committed["succeeded_count"], 2);
    assert_eq!(committed["failed_count"], 0);
    let rows = committed["repositories"].as_array().unwrap();
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["logical_name"], if index == 0 { "A1" } else { "A2" });
        assert_eq!(row["attempted"], true);
        assert_eq!(row["succeeded"], true);
        assert_eq!(row["failed"], false);
        assert_eq!(row["phase"], "done");
        assert!(row.get("error").is_none());
    }
    assert_eq!(rows[0]["paths"], json!(["selected.txt", "new.txt"]));
    assert_eq!(rows[1]["paths"], json!(["selected.txt"]));

    for (repo, expected_files) in [(a1, "new.txt\nselected.txt"), (a2, "selected.txt")] {
        assert_eq!(git(repo, &["show", "--name-only", "--format=", "HEAD"]), expected_files);
        assert_eq!(git(repo, &["show", "-s", "--format=%s", "HEAD"]), "commit selected");
    }
    assert!(git(a1, &["status", "--porcelain"]).contains("other.txt"));
    assert!(git(a2, &["status", "--porcelain"]).contains("other.txt"));
    assert!(git(a2, &["status", "--porcelain"]).contains("unselected_new.txt"));
    assert!(!git(a2, &["show", "--name-only", "--format=", "HEAD"]).contains("unselected_new.txt"));

    let cli = s.json(&[
        "workspace",
        "commit",
        "--cwd",
        workspace.to_str().unwrap(),
        "--selection",
        "A1:src/shared.txt",
        "--selection",
        "A2:src/shared.txt",
        "--message",
        "cli commit",
        "--dry-run",
    ]);
    assert_eq!(cli["dry_run"], true);
    assert_eq!(cli["repository_count"], 2);
    assert_eq!(cli["repositories"][0]["paths"], json!(["src/shared.txt"]));
}

#[test]
fn workspace_commit_preserves_partial_results_and_rejects_invalid_selections() {
    let s = Session::new();
    let (workspace, repos) = workspace_with_repos(&s, &["A1", "A2", "A3"]);
    let [a1, a2, a3] = [&repos[0].1, &repos[1].1, &repos[2].1];
    let a2_head = git(a2, &["rev-parse", "HEAD"]);
    let partial = rpc_ok(
        &s,
        "workspace.commit",
        json!({
            "cwd": workspace.to_string_lossy(),
            "message": "partial commit",
            "selections": [
                {"repo": "A1", "path": "selected.txt"},
                {"repo": "A2", "path": "missing.txt"},
                {"repo": "A3", "path": "selected.txt"}
            ]
        }),
    );
    assert_eq!(partial["attempted_count"], 3);
    assert_eq!(partial["succeeded_count"], 2);
    assert_eq!(partial["failed_count"], 1);
    let rows = partial["repositories"].as_array().unwrap();
    assert_eq!(rows[0]["logical_name"], "A1");
    assert_eq!(rows[0]["succeeded"], true);
    assert_eq!(rows[0]["phase"], "done");
    assert_eq!(rows[1]["logical_name"], "A2");
    assert_eq!(rows[1]["attempted"], true);
    assert_eq!(rows[1]["failed"], true);
    assert_eq!(rows[1]["phase"], "add");
    assert!(rows[1]["error"].as_str().is_some_and(|e| !e.is_empty()), "{partial}");
    assert_eq!(rows[2]["logical_name"], "A3");
    assert_eq!(rows[2]["succeeded"], true);
    assert_eq!(git(a1, &["show", "-s", "--format=%s", "HEAD"]), "partial commit");
    assert_eq!(git(a2, &["rev-parse", "HEAD"]), a2_head, "failed repo must not commit");
    assert_eq!(git(a3, &["show", "-s", "--format=%s", "HEAD"]), "partial commit");
    assert!(git(a2, &["status", "--porcelain"]).contains("selected.txt"));

    let invalid = |params: Value, needle: &str| {
        let resp = rpc_raw(&s, "workspace.commit", params);
        assert!(resp.get("error").is_some(), "{resp}");
        assert_eq!(resp["error"]["data"]["kind"], "invalid_params", "{resp}");
        let message = resp["error"]["message"].as_str().unwrap();
        assert!(message.contains(needle), "expected {needle:?} in {message}");
    };
    invalid(
        json!({"cwd": workspace.to_string_lossy(), "message": "x", "selections": []}),
        "at least one repository/path selection",
    );
    invalid(
        json!({"cwd": workspace.to_string_lossy(), "message": "", "selections": [{"repo":"A1","path":"selected.txt"}]}),
        "non-empty commit message",
    );
    invalid(
        json!({"cwd": workspace.to_string_lossy(), "message": "x", "selections": [{"repo":"A1","path":"selected.txt"},{"repo":"A1","path":"selected.txt/"}]}),
        "duplicate path",
    );
    invalid(
        json!({"cwd": workspace.to_string_lossy(), "message": "x", "selections": [{"repo":"A1","path":"../outside"}]}),
        "unsafe repository path",
    );
    invalid(
        json!({"cwd": workspace.to_string_lossy(), "message": "x", "selections": [{"repo":"A1","path":"/etc/passwd"}]}),
        "unsafe repository path",
    );
    invalid(
        json!({"cwd": workspace.to_string_lossy(), "message": "x", "selections": [{"repo":"Nope","path":"a.txt"}]}),
        "not a discovered repository",
    );

    let git_root = s.root.join("single-repo");
    init_repo(&git_root);
    invalid(
        json!({"cwd": git_root.to_string_lossy(), "message": "x", "selections": [{"repo":"A1","path":"selected.txt"}]}),
        "non-Git root",
    );
}
