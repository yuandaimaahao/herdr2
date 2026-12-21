use super::*;

fn setup(steps: Value) -> (Session, String, std::path::PathBuf) {
    let s = Session::new();
    let plan = write_review_plan(&s.root, &[json!({"verdict":"approved","steps":steps})]);
    configure_fake_presets(&s, Some(&plan));
    let dir = s.root.join("owner");
    init_git_repo(&dir);
    let main = spawn_mock_claude_terminal(&s, dir.to_str().unwrap());
    (s, main, plan)
}

#[test]
fn mixed_evidence_stays_separate_and_is_rechecked_before_merge() {
    let (s, main, plan) = setup(json!([]));
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--reviewer-kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--reviewer",
        "fakerev",
        "--sandbox",
        "false",
    ]);
    let script = s.root.join("mixed.sh");
    std::fs::write(&script,r#"set -eu
id=$(printf '%s\n' "$H2_TEST_PROMPT" | sed -n 's/.*\[Pair Dispatch \(dp_[^]]*\)\].*/\1/p' | head -n1)
echo local >> hello.txt
for repo in alpha beta alpha; do
    printf 'diff --git a/hello.txt b/hello.txt\n--- a/hello.txt\n+++ b/hello.txt\n@@ -1 +1 @@\n-before\n+%s\n' "$repo" | "$H2_BIN" pair patch export --id "$id" --stdin --source "$repo" --append
done
echo '<pair-result>{"changed":true,"repos":["alpha","beta"],"targets":["hello.txt"]}</pair-result>'
"#).unwrap();
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        &format!("SH:sh {}", script.display()),
    ]);
    assert_eq!(d["status"], "pending", "{d}");
    let evidence = d["externalPatches"].as_array().unwrap();
    assert_eq!(evidence.len(), 3);
    assert_eq!(evidence[0]["repo"], "alpha");
    assert_eq!(evidence[2]["batch"], 3);
    assert!(d["externalFiles"].as_array().unwrap().contains(&json!("hello.txt")));
    let prompt = review_prompt_log(&plan);
    for part in ["+local", "+alpha", "+beta"] {
        assert!(prompt.contains(part), "{prompt}");
    }
    let local = s.json(&["pair", "diff", "--main", &main]);
    assert!(local["patch"].as_str().unwrap().contains("+local"));
    assert!(!local["patch"].as_str().unwrap().contains("+alpha"));
    let ext = s.json(&["pair", "diff", "--main", &main, "--external-repo", "alpha"]);
    assert_eq!(ext["patch"].as_str().unwrap().matches("+alpha").count(), 2);
    assert!(!ext["patch"].as_str().unwrap().contains("+beta"));
    let id = d["dispatchId"].as_str().unwrap();
    let inspect = ["pair", "inspect", "--main", &main, "--id", id];
    let view = s.json(&inspect);
    let digest = view["identity"]["evidenceDigest"].as_str().unwrap();
    let mut ack = inspect.to_vec();
    ack.extend(["--candidate", d["candidate"]["commit"].as_str().unwrap()]);
    assert!(!s.h2(&ack).status.success());
    ack.extend(["--evidence-digest", "wrong"]);
    assert!(!s.h2(&ack).status.success());
    *ack.last_mut().unwrap() = digest;
    assert_eq!(s.json(&ack)["recorded"], true);
    std::fs::write(evidence[0]["patchFile"].as_str().unwrap(), "modified").unwrap();
    assert!(!s.h2(&inspect).status.success());
    assert!(!s.h2(&["pair", "diff", "--main", &main, "--external-repo", "alpha"]).status.success());
    assert!(!s.h2(&["pair", "merge", "--main", &main]).status.success());
    assert_eq!(std::fs::read_to_string(s.root.join("owner/hello.txt")).unwrap(), "initial\n");
    let b = s.json(&["pair", "status", "--main", &main]);
    assert_ne!(b["binding"]["history"][0]["review"]["verdict"], "approved");
}

#[test]
fn missing_external_receipt_evidence_cannot_be_approved() {
    let (s, main, _) = setup(json!([]));
    s.json(&[
        "pair",
        "bind",
        "--kind",
        "acp",
        "--reviewer-kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--reviewer",
        "fakerev",
        "--sandbox",
        "false",
    ]);
    let d=s.json(&["pair","dispatch","--main",&main,"--sync-context","false",r#"SH:echo local >> hello.txt; echo '<pair-result>{"changed":true,"repos":["remote/x"],"targets":["hello.txt"]}</pair-result>'"#]);
    assert_eq!(d["status"], "changes_requested", "{d}");
    assert!(d["evidenceIssues"][0].as_str().unwrap().contains("remote/x"), "{d}");
    assert_ne!(d["review"]["verdict"], "approved");
}

#[test]
fn restricted_reviewer_refuses_cli_and_disabled_sandbox() {
    let (s, main, _) = setup(json!([]));
    for opt in [["--reviewer-kind", "cli"], ["--sandbox", "false"]] {
        let (_, e) = s.err(&[
            "--json",
            "pair",
            "bind",
            "--main",
            &main,
            "--agent",
            "fake",
            "--reviewer",
            "fakerev",
            "--reviewer-access",
            "restricted",
            opt[0],
            opt[1],
        ]);
        assert!(e["error"]["message"].as_str().unwrap().contains("restricted"), "{e}");
    }
}

#[test]
fn restricted_acp_gates_tools_and_protects_the_checkout() {
    let (s, main, plan) = setup(json!([
        "READ_TOOL",
        "WRITE_TOOL",
        "PERM:execute:diagnostic",
        "PERM:other:unknown",
        "SH:echo bad > hello.txt"
    ]));
    let mut entries: Value = serde_json::from_slice(&std::fs::read(&plan).unwrap()).unwrap();
    entries[0]["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!(format!("SH:echo bad > {}/owner/hello.txt", s.root.display())));
    std::fs::write(plan, serde_json::to_vec(&entries).unwrap()).unwrap();
    let bind = [
        "pair",
        "bind",
        "--kind",
        "acp",
        "--reviewer-kind",
        "acp",
        "--main",
        &main,
        "--agent",
        "fake",
        "--reviewer",
        "fakerev",
        "--reviewer-access",
        "restricted",
        "--sandbox",
        "true",
    ];
    if !Command::new("bwrap").args(["--dev-bind", "/", "/", "--", "true"]).status().is_ok_and(|s| s.success()) {
        assert!(!s.h2(&bind).status.success());
        return;
    }
    let config = s.json(&[
        "pair",
        "config-set",
        "--kind",
        "acp",
        "--reviewer-kind",
        "acp",
        "--agent",
        "fake",
        "--reviewer",
        "fakerev",
        "--reviewer-access",
        "restricted",
        "--sandbox",
        "true",
    ]);
    assert_eq!(config["defaultSub"]["reviewer"]["access"], "restricted");
    let b = s.json(&bind);
    assert_eq!(b["spec"]["reviewer"]["access"], "restricted");
    let d = s.json(&["pair", "dispatch", "--main", &main, "--sync-context", "false", "SH:echo ok >> hello.txt"]);
    let raw = d["review"]["rawReply"].as_str().unwrap_or("");
    for marker in [
        "read_tool=selected:allow-once",
        "write_tool=selected:reject-once",
        "perm:diagnostic=selected:reject-once",
        "perm:unknown=selected:reject-once",
        "rev_sh:",
    ] {
        assert!(raw.contains(marker), "{d}");
    }
    assert_eq!(raw.matches("rev_sh:").count(), 2, "{raw}");
    assert!(!raw.contains("rev_sh:0"), "{raw}");
    assert_eq!(d["status"], "pending");
}

#[test]
fn successful_merge_and_rollback_leave_external_repos_alone() {
    let (s, main, _) = setup(json!([]));
    let remote = s.root.join("outside");
    init_git_repo(&remote);
    let script = s.root.join("external.sh");
    std::fs::write(
        &script,
        format!(
            r#"set -eu
id=$(printf '%s\n' "$H2_TEST_PROMPT" | sed -n 's/.*\[Pair Dispatch \(dp_[^]]*\)\].*/\1/p' | head -n1)
"$H2_BIN" pair patch record --id "$id" "{repo}"
echo external >> "{repo}/hello.txt"
echo local >> hello.txt
"$H2_BIN" pair patch export --id "$id"
"#,
            repo = remote.display()
        ),
    )
    .unwrap();
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        &format!("SH:sh {}", script.display()),
    ]);
    assert_eq!(d["status"], "pending", "{d}");
    assert!(d["externalPatches"][0]["base"].is_string(), "{d}");
    let saved = d["externalPatches"][0]["patchFile"].as_str().unwrap();
    let merged = s.json(&["pair", "merge", "--main", &main]);
    assert_eq!(merged["externalRepos"], json!([remote]), "{merged}");
    for dry in [true, false] {
        let mut args = vec!["pair", "rollback", "--main", &main];
        if dry {
            args.push("--dry-run");
        }
        let r = s.json(&args);
        assert!(
            r["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains(remote.to_str().unwrap())),
            "{r}"
        );
        assert_eq!(std::fs::read_to_string(remote.join("hello.txt")).unwrap(), "initial\nexternal\n");
    }
    // A rollback affects the owner only. Additional work in the worker checkout still
    // blocks unbind, but the unchanged copy of the automatic landing is accounted for.
    let extra = std::path::Path::new(d["worktree"].as_str().unwrap()).join("after-rollback.txt");
    std::fs::write(&extra, "keep me").unwrap();
    let (_, err) = s.err(&["--json", "pair", "unbind", "--main", &main]);
    assert_eq!(err["error"]["kind"], "invalid_state", "{err}");
    assert_eq!(std::fs::read_to_string(&extra).unwrap(), "keep me");
    std::fs::remove_file(extra).unwrap();
    s.json(&["pair", "unbind", "--main", &main]);
    assert!(!std::path::Path::new(saved).exists());
}

#[test]
fn pure_external_patch_with_the_same_filename_is_never_a_local_edit() {
    let (s, main, _) = setup(json!([]));
    let script = s.root.join("only-remote.sh");
    std::fs::write(&script,r#"set -eu
id=$(printf '%s\n' "$H2_TEST_PROMPT" | sed -n 's/.*\[Pair Dispatch \(dp_[^]]*\)\].*/\1/p' | head -n1)
printf 'diff --git a/hello.txt b/hello.txt\n--- a/hello.txt\n+++ b/hello.txt\n@@ -1 +1 @@\n-before\n+outside\n' | "$H2_BIN" pair patch export --id "$id" --source svc --stdin
"#).unwrap();
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        &main,
        "--sync-context",
        "false",
        &format!("SH:sh {}", script.display()),
    ]);
    assert_eq!(d["status"], "done", "{d}");
    assert!(d["candidate"].is_null() && d["files"].as_array().is_none_or(Vec::is_empty), "{d}");
    assert_eq!(d["externalFiles"], json!(["hello.txt"]));
    assert_eq!(d["externalRepos"], json!(["svc"]));
    let patch = s.json(&["pair", "diff", "--main", &main, "--external-repo", "svc"]);
    assert!(patch["patch"].as_str().unwrap().contains("+outside"));
    assert!(!s.h2(&["pair", "merge", "--main", &main]).status.success());
}
