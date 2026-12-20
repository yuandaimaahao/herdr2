#![cfg(unix)]

mod common;

use common::*;
use serde_json::json;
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
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("README.md"), "base\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "base"]);
    git(dir, &["rev-parse", "HEAD"])
}

#[test]
fn workspace_worktree_plan_rpc_and_cli_only_plan() {
    let s = Session::new();
    let workspace = s.root.join("multi-workspace");
    fs::create_dir_all(&workspace).unwrap();
    let base_heads = [
        ("A1", init_repo(&workspace.join("A1"))),
        ("A2", init_repo(&workspace.join("A2"))),
        ("group/A3", init_repo(&workspace.join("group/A3"))),
    ];
    let ws = workspace.canonicalize().unwrap();
    let result =
        rpc_ok(&s, "workspace.worktree_plan", json!({"cwd": workspace.to_string_lossy(), "session_tag": "sess-1"}));
    assert_eq!(result["workspace_root"], ws.to_string_lossy().as_ref());
    assert_eq!(result["session_tag"], "sess-1");
    assert_eq!(result["repository_count"], 3);
    let session_root = result["session_root"].as_str().unwrap();
    assert!(session_root.ends_with("/worktrees/sessions/sess-1"), "{result}");
    assert!(!Path::new(session_root).exists(), "RPC must not create worktrees");
    let repositories = result["repositories"].as_array().unwrap();
    assert_eq!(repositories.len(), 3);
    for (index, (name, base_head)) in base_heads.iter().enumerate() {
        let entry = &repositories[index];
        assert_eq!(entry["logical_name"], *name);
        assert_eq!(entry["relative_path"], *name);
        assert_eq!(entry["origin_root"], ws.join(name).to_string_lossy().as_ref());
        assert_eq!(entry["base_head"], *base_head);
        let worktree = entry["worktree_path"].as_str().unwrap();
        assert!(worktree.starts_with(session_root), "{entry}");
        assert_eq!(entry["exec_cwd"], worktree);
        assert!(entry["branch"].as_str().unwrap().starts_with("herdr2/session/sess-1/"));
        assert!(!Path::new(worktree).exists(), "RPC must not create worktree directories");
    }

    let shallow = rpc_ok(
        &s,
        "workspace.worktree_plan",
        json!({"cwd": workspace.to_string_lossy(), "session_tag": "sess-shallow", "max_depth": 1}),
    );
    assert_eq!(shallow["repository_count"], 2);
    assert_eq!(shallow["repositories"][0]["logical_name"], "A1");
    assert_eq!(shallow["repositories"][1]["logical_name"], "A2");

    let cli =
        s.json(&["workspace", "worktree-plan", "--cwd", workspace.to_str().unwrap(), "--session-tag", "sess-cli"]);
    assert_eq!(cli["repository_count"], 3);
    assert_eq!(cli["session_tag"], "sess-cli");
    assert_eq!(cli["repositories"][2]["logical_name"], "group/A3");
    assert!(!s.root.join("state/herdr2/test/worktrees/sessions/sess-cli").exists());
}

#[test]
fn workspace_worktree_plan_errors_are_actionable() {
    let s = Session::new();
    let git_root = s.root.join("single-repo");
    init_repo(&git_root);
    let response =
        rpc_raw(&s, "workspace.worktree_plan", json!({"cwd": git_root.to_string_lossy(), "session_tag": "sess-1"}));
    assert!(response.get("error").is_some(), "{response}");
    assert_eq!(response["error"]["data"]["kind"], "invalid_params");
    let message = response["error"]["message"].as_str().unwrap();
    assert!(message.contains("non-Git root"), "{message}");
    assert!(!response["error"]["data"]["hint"].as_str().unwrap().is_empty());

    let workspace = s.root.join("unborn-workspace");
    fs::create_dir_all(workspace.join("A1")).unwrap();
    git(&workspace.join("A1"), &["init", "-b", "main"]);
    let response =
        rpc_raw(&s, "workspace.worktree_plan", json!({"cwd": workspace.to_string_lossy(), "session_tag": "sess-1"}));
    assert!(response.get("error").is_some(), "{response}");
    assert_eq!(response["error"]["data"]["kind"], "invalid_params");
    let message = response["error"]["message"].as_str().unwrap();
    assert!(message.contains("A1") && message.contains("HEAD"), "{message}");
}
