#![cfg(unix)]

mod common;

use common::*;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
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

fn owner_with_hook(root: &Path, name: &str) -> PathBuf {
    let owner = root.join(name);
    fs::create_dir_all(owner.join(".herdr2")).unwrap();
    fs::write(owner.join(".herdr2/workspace-provider"), "#!/bin/sh\nexit 0\n").unwrap();
    owner
}

fn blocked_payload(message: &str) -> Value {
    let (_, tail) = message.split_once("WORKTREE_BLOCKED:").expect("WORKTREE_BLOCKED marker");
    serde_json::from_str(tail.trim()).expect("WORKTREE_BLOCKED JSON")
}

fn config_path(s: &Session) -> String {
    s.root.join("config/herdr2/workspace-providers.json").display().to_string()
}

#[test]
fn providers_cli_and_rpc_list_add_remove_and_reject_malformed_json() {
    let s = Session::new();
    let initial = s.json(&["worktree", "providers", "list"]);
    assert_eq!(initial["configPath"], config_path(&s));
    assert_eq!(initial["providers"], json!([]));
    assert_eq!(initial["entries"], json!([]));

    let first = owner_with_hook(&s.root, "providers-first");
    let second = owner_with_hook(&s.root, "providers-second");
    let first_canonical = first.canonicalize().unwrap().display().to_string();
    let second_canonical = second.canonicalize().unwrap().display().to_string();

    let added = s.json(&["worktree", "providers", "add", first.to_str().unwrap()]);
    assert_eq!(added["addedPath"], first_canonical);
    assert_eq!(added["alreadyPresent"], false);
    assert_eq!(added["hasHook"], true);
    assert_eq!(added["providers"], json!([first_canonical]));
    assert_eq!(added["entries"][0]["isCanonical"], true);
    assert_eq!(added["entries"][0]["exists"], true);
    assert_eq!(added["entries"][0]["hasHook"], true);

    let mode =
        fs::metadata(s.root.join("config/herdr2/workspace-providers.json")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "workspace-providers.json must stay private");
    let text = fs::read_to_string(s.root.join("config/herdr2/workspace-providers.json")).unwrap();
    assert!(text.ends_with("]\n") && text.contains("\n  "), "{text}");

    let again = rpc_ok(&s, "worktree.providers.add", json!({"path": format!("{}/", first.display())}));
    assert_eq!(again["alreadyPresent"], true);
    assert_eq!(again["providers"], json!([first_canonical]));

    let added_second = s.json(&["worktree", "providers", "add", second.to_str().unwrap()]);
    assert_eq!(added_second["providers"], json!([first_canonical, second_canonical]));
    let listed = rpc_ok(&s, "worktree.providers.list", json!({}));
    assert_eq!(listed["providers"], json!([first_canonical, second_canonical]));

    let removed = s.json(&["worktree", "providers", "remove", first.to_str().unwrap()]);
    assert_eq!(removed["removed"], true);
    assert_eq!(removed["removedPath"], first_canonical);
    assert_eq!(removed["providers"], json!([second_canonical]));
    let again = rpc_ok(&s, "worktree.providers.remove", json!({"path": first.to_str().unwrap()}));
    assert_eq!(again["removed"], false);

    fs::write(s.root.join("config/herdr2/workspace-providers.json"), "[not-json").unwrap();
    for (method, params) in [
        ("worktree.providers.list", json!({})),
        ("worktree.providers.add", json!({"path": first.to_str().unwrap()})),
        ("worktree.providers.remove", json!({"path": second.to_str().unwrap()})),
    ] {
        let resp = rpc_raw(&s, method, params);
        assert_eq!(resp["error"]["data"]["kind"], "config", "{method}: {resp}");
    }
    assert_eq!(
        fs::read_to_string(s.root.join("config/herdr2/workspace-providers.json")).unwrap(),
        "[not-json",
        "malformed allowlist must never be overwritten"
    );
}

#[test]
fn providers_rpc_forwards_on_to_remote_machine() {
    let rohan = Session::new();
    rohan.json(&["server", "start"]);
    let mut s = Session::new();
    let (var, fake) = fake_ssh(&s, &[("rohan", &rohan)]);
    s.env.push((var, fake));
    s.env.push(("H2_RECONNECT_MS".into(), "200".into()));
    s.json(&["machine", "add", "rohan"]);
    wait_until("rohan connected", || {
        let out = s.h2(&["--json", "machine", "ls"]);
        serde_json::from_slice::<Value>(&out.stdout).ok().is_some_and(|v| v["machines"][0]["state"] == "connected")
    });

    let owner = owner_with_hook(&s.root, "remote-provider");
    let canonical = owner.canonicalize().unwrap().display().to_string();
    let added = s.json(&["worktree", "providers", "add", owner.to_str().unwrap(), "--on", "rohan"]);
    let remote_config = rohan.root.join("config/herdr2/workspace-providers.json");
    assert_eq!(added["configPath"], remote_config.display().to_string());
    assert_eq!(added["addedPath"], canonical);
    assert_eq!(added["providers"], json!([canonical]));
    assert!(remote_config.is_file(), "allowlist must be written on the remote machine");
    assert!(!s.root.join("config/herdr2/workspace-providers.json").exists(), "local allowlist stays untouched");

    let remote_list = rpc_ok(&s, "worktree.providers.list", json!({"on": "rohan"}));
    assert_eq!(remote_list["providers"], json!([canonical]));
    let local_list = rpc_ok(&s, "worktree.providers.list", json!({}));
    assert_eq!(local_list["providers"], json!([]));

    let removed = s.json(&["worktree", "providers", "remove", owner.to_str().unwrap(), "--on", "rohan"]);
    assert_eq!(removed["removed"], true);
    assert_eq!(removed["providers"], json!([]));
    assert_eq!(rohan.json(&["worktree", "providers", "list"])["providers"], json!([]));
}

#[test]
fn session_worktree_with_untrusted_provider_emits_worktree_blocked() {
    let s = Session::new();
    let owner = owner_with_hook(&s.root, "session-owner");
    init_git_repo(&owner);
    let canonical_owner = owner.canonicalize().unwrap().display().to_string();
    let out = s.h2(&["--json", "run", "--agent", "fake", "--cwd", owner.to_str().unwrap(), "--worktree", "always"]);
    assert!(!out.status.success(), "{out:?}");
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    let message = err["error"]["message"].as_str().unwrap();
    assert!(message.contains("untrusted workspace provider"), "{message}");
    assert!(message.contains(&canonical_owner), "{message}");
    let blocked = blocked_payload(message);
    assert_eq!(blocked["code"], "untrusted_workspace_provider");
    assert_eq!(blocked["owner"], canonical_owner);
    assert_eq!(blocked["config_path"], config_path(&s));
    assert_eq!(blocked["session_owner"], false);
    assert_eq!(blocked["cwd"], owner.canonicalize().unwrap().display().to_string());
}

#[test]
fn session_checkout_with_untrusted_owner_emits_session_blocker() {
    let s = Session::new();
    let owner = owner_with_hook(&s.root, "checkout-owner");
    init_git_repo(&owner);
    let base = git(&owner, &["rev-parse", "HEAD"]);
    let canonical_owner = owner.canonicalize().unwrap();
    let sessions = s.root.join("state/herdr2/test/worktrees/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let wt = sessions.join("checkout");
    git(&owner, &["worktree", "add", "-b", "herdr2/session/check", &wt.display().to_string(), &base]);
    let git_dir = PathBuf::from(git(&wt, &["rev-parse", "--absolute-git-dir"]));
    fs::write(
        git_dir.join("herdr2-owned"),
        format!(
            "repo={}\nbase={base}\ncreated=test\nsession_provider=v1\nsession_route=v1\n",
            canonical_owner.display()
        ),
    )
    .unwrap();

    let out = s.h2(&["--json", "run", "--agent", "fake", "--cwd", wt.to_str().unwrap(), "--worktree", "always"]);
    assert!(!out.status.success(), "{out:?}");
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    let message = err["error"]["message"].as_str().unwrap();
    assert!(message.contains("untrusted session workspace provider owner"), "{message}");
    assert!(message.contains(&canonical_owner.display().to_string()), "{message}");
    let blocked = blocked_payload(message);
    assert_eq!(blocked["code"], "untrusted_workspace_provider");
    assert_eq!(blocked["owner"], canonical_owner.display().to_string());
    assert_eq!(blocked["config_path"], config_path(&s));
    assert_eq!(blocked["session_owner"], true);
}

#[test]
fn fork_worktree_with_untrusted_provider_emits_structured_blocker() {
    let s = Session::new();
    let owner = owner_with_hook(&s.root, "fork-owner");
    init_git_repo(&owner);
    let canonical_owner = owner.canonicalize().unwrap().display().to_string();
    let term = rpc_ok(&s, "terminal.run", json!({"cwd": owner.to_str().unwrap(), "argv": ["sh", "-c", "sleep 60"]}));
    let addr =
        term["address"].as_str().or_else(|| term["terminal"]["address"].as_str()).expect("terminal address").to_owned();
    let (_, err) = s.err(&["--json", "handoff", &addr, "--kind", "fork", "--worktree", "--prompt", "fork me"]);
    assert_eq!(err["error"]["kind"], "worktree_blocked", "{err}");
    let message = err["error"]["message"].as_str().unwrap();
    let blocked = blocked_payload(message);
    assert_eq!(blocked["code"], "untrusted_workspace_provider");
    assert_eq!(blocked["owner"], canonical_owner);
    assert_eq!(blocked["config_path"], config_path(&s));
    assert_eq!(blocked["session_owner"], false);
    assert_eq!(blocked["cwd"], canonical_owner);
}
