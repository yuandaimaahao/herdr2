//! Task-level `strictFiles`: admission validation, delivery gating for agent and exec
//! tasks, edit revalidation, and wholesale foreachFrom template failure.

use super::*;
use std::path::Path;

fn api_err(s: &Session, args: &[&str]) -> Value {
    let mut full = vec!["--json"];
    full.extend(args);
    s.err(&full).1
}

fn dry_run(s: &Session, repo: &Path, name: &str, plan: Value) -> Value {
    let file = s.root.join(name);
    std::fs::write(&file, plan.to_string()).unwrap();
    api_err(s, &["drove", "plan", "--dry-run", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()])
}

fn submit(s: &Session, repo: &Path, name: &str, plan: Value) -> String {
    let file = s.root.join(name);
    std::fs::write(&file, plan.to_string()).unwrap();
    let started = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    started["run"]["id"].as_str().unwrap().to_owned()
}

#[test]
fn strict_files_admission_and_edit_revalidation() {
    let s = drove_session();
    wait_web_port(&s);
    let reviews = s.root.join("sf-reviews.json");
    std::fs::write(&reviews, "[]").unwrap();
    configure_drove_roles(&s, &reviews);
    let repo = s.root.join("sf-admit");
    init_git_repo_with_file(&repo, "input", "original\n");

    // Empty scope, absolute paths, `..` segments and blank entries are rejected.
    let cases = [
        json!({"tasks":[{"key":"x","strictFiles":true}]}),
        json!({"tasks":[{"key":"x","strictFiles":true,"files":["/etc/passwd"]}]}),
        json!({"tasks":[{"key":"x","strictFiles":true,"files":["C:/win/path"]}]}),
        json!({"tasks":[{"key":"x","strictFiles":true,"files":["a/../../b"]}]}),
        json!({"tasks":[{"key":"x","strictFiles":true,"files":["  "]}]}),
    ];
    for (i, plan) in cases.iter().enumerate() {
        let err = dry_run(&s, &repo, &format!("sf-bad-{i}.json"), plan.clone());
        assert_eq!(err["error"]["kind"], "invalid_strict_files", "case {i}: {err}");
    }

    // Valid strict scope passes; default files stay advisory (no strictFiles key).
    let ok_file = s.root.join("sf-ok.json");
    std::fs::write(
        &ok_file,
        json!({"tasks":[{"key":"x","strictFiles":true,"files":["src/**","docs/*.md"]}]}).to_string(),
    )
    .unwrap();
    let ok =
        s.json(&["drove", "plan", "--dry-run", "--cwd", repo.to_str().unwrap(), "--file", ok_file.to_str().unwrap()]);
    assert!(ok["dryRun"].as_bool().unwrap_or(false), "{ok}");

    // Edits revalidate: typed parse rejects garbage, unsafe scope rejects, clearing works.
    let run_id = submit(
        &s,
        &repo,
        "sf-edit-plan.json",
        json!({"tasks":[{"key":"gate","kind":"exec","exec":{"cmd":"sleep 60"}},
                        {"key":"editme","deps":["gate"],"files":["src/**"]}]}),
    );
    let snap = s.json(&["drove", "show", &run_id]);
    let tid = snap["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "editme").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let patch = s.root.join("sf-edit-badtype.json");
    std::fs::write(&patch, json!({"strictFiles": "yes"}).to_string()).unwrap();
    let bad_type = api_err(&s, &["drove", "edit", &tid, "--file", patch.to_str().unwrap()]);
    assert_eq!(bad_type["error"]["kind"], "invalid_field", "{bad_type}");

    let patch = s.root.join("sf-edit-unsafe.json");
    std::fs::write(&patch, json!({"strictFiles": true, "files": ["/abs"]} ).to_string()).unwrap();
    let unsafe_edit = api_err(&s, &["drove", "edit", &tid, "--file", patch.to_str().unwrap()]);
    assert_eq!(unsafe_edit["error"]["kind"], "invalid_strict_files", "{unsafe_edit}");

    let patch = s.root.join("sf-edit-ok.json");
    std::fs::write(&patch, json!({"strictFiles": true, "files": ["src/**", "docs/*.md"]}).to_string()).unwrap();
    let good = s.json(&["drove", "edit", &tid, "--file", patch.to_str().unwrap()]);
    assert_eq!(good["strictFiles"], true, "{good}");
}

#[test]
fn strict_files_gate_agent_delivery_preserves_out_of_scope_edits() {
    let s = drove_session();
    wait_web_port(&s);
    let reviews = s.root.join("sf-agent-reviews.json");
    std::fs::write(&reviews, "[]").unwrap();
    configure_drove_roles(&s, &reviews);
    let work_dir = s.root.join("sf-agent");
    delivery::init(&work_dir);

    let plan_yaml = concat!(
        "objective: strictFiles delivery gating\n",
        "tasks:\n",
        "  - key: sf_agent\n",
        "    title: strict scope writer\n",
        "    role: coder\n",
        "    strictFiles: true\n",
        "    files: [\"src/**\"]\n",
        "    spec:\n",
        "      target: src/feature.rs\n",
        "      change: |\n",
        "        SH:herdr2 drove worker patch-init && mkdir -p src && echo ok > src/feature.rs && echo bad > illegal.txt && herdr2 drove worker patch-export\n",
        "        SH:! herdr2 drove worker done --outcome done --summary \"out of scope attempt\" && echo UNREACHABLE\n",
        "        SH:test -f illegal.txt && echo yes > src/preserved.marker\n",
        "        SH:rm illegal.txt && herdr2 drove worker patch-export\n",
        "        SH:herdr2 drove worker done --outcome done --summary \"strict scope ok\"\n",
        "      acceptance: only src/feature.rs changed\n",
        "  - key: sf_exec\n",
        "    title: strict scope exec\n",
        "    kind: exec\n",
        "    strictFiles: true\n",
        "    files: [\"out/**\"]\n",
        "    exec:\n",
        "      cmd: mkdir -p out && echo ok > out/data.txt && echo bad > illegal-root.txt\n",
        "    spec:\n",
        "      target: out/data.txt\n",
        "      change: write inside out only\n",
        "      acceptance: out/data.txt exists\n",
        "  - key: sf_foreach_src\n",
        "    title: emits items\n",
        "    kind: exec\n",
        "    exec:\n",
        "      cmd: echo '[\"ok\", \"../escape\"]'\n",
        "    spec:\n",
        "      target: items\n",
        "      change: emit item list\n",
        "      acceptance: JSON list printed\n",
        "  - key: sf_tpl\n",
        "    title: strict template\n",
        "    foreachFrom: {task: sf_foreach_src}\n",
        "    strictFiles: true\n",
        "    files: [\"pkg/{{item}}/**\"]\n",
        "    spec:\n",
        "      target: pkg\n",
        "      change: touch pkg files per item\n",
        "      acceptance: expanded\n",
        "    deps: [sf_foreach_src]\n",
    );
    let file = s.root.join("sf-agent-plan.yaml");
    std::fs::write(&file, plan_yaml).unwrap();
    let started = s.json(&["drove", "plan", "--cwd", work_dir.to_str().unwrap(), "--file", file.to_str().unwrap()]);
    let run_id = started["run"]["id"].as_str().unwrap().to_owned();

    // The failed strict template raises `needsAttention` while the writer and exec tasks
    // are still running, so a single blocking wait returns early. Poll until every task
    // is terminal, then run the approval loop for the surviving candidate.
    wait_until("all strictFiles tasks terminal", || {
        let snap = s.json(&["drove", "show", &run_id]);
        snap["tasks"].as_array().unwrap().iter().all(|t| {
            matches!(t["status"].as_str(), Some("succeeded" | "failed" | "skipped" | "cancelled" | "awaiting_approval"))
        })
    });
    let settled = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "40"]);
    assert_eq!(settled["settled"], true, "{settled}");
    let snap = s.json(&["drove", "show", &run_id]);
    let by_key = |k: &str| {
        snap["tasks"].as_array().unwrap().iter().find(|t| t["key"] == k).cloned().unwrap_or_else(|| panic!("task {k}"))
    };

    // The writer task completes only after removing the out-of-scope edit. The merged
    // `src/preserved.marker` proves illegal.txt still existed right after the rejection:
    // out-of-scope edits are preserved for correction, never auto-deleted.
    let agent = by_key("sf_agent");
    assert_eq!(agent["status"], "succeeded", "{agent}");
    assert_eq!(agent["result"]["summary"], "strict scope ok");
    let files = agent["result"]["filesModified"].as_array().unwrap();
    assert!(!files.iter().any(|f| f.as_str().unwrap().contains("illegal")), "{files:?}");
    assert!(files.iter().any(|f| f.as_str().unwrap().contains("src/feature.rs")), "{files:?}");
    assert_eq!(std::fs::read_to_string(work_dir.join("src/preserved.marker")).unwrap_or_default(), "yes\n");

    // The exec task fails its strict gate: the checkout keeps the edits for correction.
    let exec_t = by_key("sf_exec");
    assert_eq!(exec_t["status"], "failed", "{exec_t}");
    let attempts = snap["attempts"].as_array().unwrap();
    let exec_att = attempts.iter().find(|a| a["taskId"] == exec_t["id"]).unwrap();
    assert!(exec_att["failure"]["message"].as_str().unwrap().contains("strict_files_violation"), "{exec_att}");
    assert!(exec_att["failure"]["message"].as_str().unwrap().contains("illegal-root.txt"), "{exec_att}");

    // The strict template fails wholesale on the unsafe interpolated scope; no children.
    let tpl = by_key("sf_tpl");
    assert_eq!(tpl["status"], "failed", "{tpl}");
    assert!(tpl["result"]["summary"].as_str().unwrap().contains("strictFiles"), "{tpl}");
    assert!(
        !snap["tasks"].as_array().unwrap().iter().any(|t| t["key"].as_str().unwrap().starts_with("sf_tpl#")),
        "no partial expansion: {snap}"
    );
}
