//! End-to-end coverage for the non-mutating Drove rollback preview and stale guard.
use super::*;
use serde_json::Value;

fn git_of(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.email=drove@test", "-c", "user.name=Coordinator"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn init_repo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    delivery::init(dir);
}

/// Pending discard: dry-run mutates nothing, a drifted checkout refuses the stale
/// expectedTree, and a fresh confirmation discards cleanly.
#[test]
fn rollback_preview_pending_discard_no_mutation_drift_and_confirmation() {
    let s = drove_session();
    let _ = wait_web_port(&s);

    let repo = s.root.join("rbv_pending_repo");
    init_repo(&repo);

    let plan_path = s.root.join("rbv-pending-plan.yaml");
    std::fs::write(
        &plan_path,
        "objective: Pending rollback preview\n\
         tasks:\n  \
           - key: fix\n    \
             title: Fix\n    \
             kind: exec\n    \
             isolation: worktree\n    \
             exec:\n      \
               cmd: echo author > out.txt\n    \
             spec:\n      \
               target: out.txt\n      \
               change: write out.txt\n      \
               acceptance: out.txt discarded\n      \
               verify: grep -q author out.txt\n",
    )
    .unwrap();
    let planned = s.json(&["drove", "plan", "--file", plan_path.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();

    let w = s.json(&["drove", "wait", "--run", &run_id, "--timeout", "15", "--full"]);
    let task = &w["tasks"][0];
    assert_eq!(task["status"], "awaiting_approval", "{w}");
    let tid = task["id"].as_str().unwrap().to_string();
    let pinned = delivery::candidate(task).to_string();
    let worktree = std::path::PathBuf::from(task["delivery"]["worktree"].as_str().unwrap());

    // Dry-run without --candidate: no mutation of task, worktree or candidate refs.
    let preview = s.json(&["drove", "rollback", "fix", "--run", &run_id, "--dry-run"]);
    assert_eq!(preview["mode"], "discard", "{preview}");
    assert_eq!(preview["candidate"], pinned);
    let tree1 = preview["expectedTree"].as_str().unwrap().to_string();
    assert!(!tree1.is_empty(), "{preview}");
    let paths: Vec<&str> =
        preview["affectedPaths"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap();
    assert!(paths.contains(&"out.txt"), "{preview}");
    assert_eq!(preview["blockers"], json!([]), "{preview}");
    assert_eq!(preview["wouldInvalidate"], json!([]), "{preview}");
    let after_preview = s.json(&["drove", "show", &run_id]);
    let t2 = after_preview["tasks"].as_array().unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap();
    assert_eq!(t2["status"], "awaiting_approval", "preview must not mutate the task: {after_preview}");
    assert_eq!(
        std::fs::read_to_string(worktree.join("out.txt")).unwrap(),
        "author\n",
        "preview must not touch the checkout"
    );
    assert!(
        !git_of(&repo, &["for-each-ref", "refs/herdr2/candidates/"]).is_empty(),
        "preview must keep the pinned ref"
    );

    // Drift since the preview: the stale expectedTree is refused without any mutation.
    std::fs::write(worktree.join("out.txt"), "author\ndrifted\n").unwrap();
    let (code, err) =
        s.err(&["drove", "rollback", "fix", "--run", &run_id, "--candidate", &pinned, "--expected-tree", &tree1]);
    assert_eq!(code, 1, "stale expectedTree: {err}");
    assert_eq!(err["error"]["kind"], "rollback_stale", "{err}");
    // Unconfirmed drift: the legacy candidate-only discard refuses to throw the edits away.
    let (code, err) = s.err(&["drove", "rollback", "fix", "--run", &run_id, "--candidate", &pinned]);
    assert_eq!(code, 1, "legacy drift discard: {err}");
    assert_eq!(err["error"]["kind"], "workspace_changed", "{err}");
    assert!(err["error"]["message"].as_str().unwrap_or("").contains("dry-run"), "{err}");
    let after_stale = s.json(&["drove", "show", &run_id]);
    let t3 = after_stale["tasks"].as_array().unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap();
    assert_eq!(t3["status"], "awaiting_approval", "stale input must not mutate: {after_stale}");
    assert_eq!(
        std::fs::read_to_string(worktree.join("out.txt")).unwrap(),
        "author\ndrifted\n",
        "stale input must keep edits"
    );

    // A fresh preview reflects the drift; confirming it discards cleanly.
    let preview2 = s.json(&["drove", "rollback", "fix", "--run", &run_id, "--dry-run"]);
    let tree2 = preview2["expectedTree"].as_str().unwrap().to_string();
    assert_ne!(tree2, tree1, "drift must change the fingerprint: {preview2}");
    let done =
        s.json(&["drove", "rollback", "fix", "--run", &run_id, "--candidate", &pinned, "--expected-tree", &tree2]);
    assert_eq!(done["status"], "cancelled", "{done}");
    assert!(!worktree.exists(), "retained checkout must be cleaned after discard");
    assert!(!repo.join("out.txt").exists(), "discard must not touch the owner checkout");
}

/// Landed revert: the preview reports would-invalidate over when edges, a paused run
/// makes execution stale, and the legacy --candidate-only call still reverts cleanly.
#[test]
fn rollback_preview_landed_revert_would_invalidate_stale_and_legacy() {
    let s = drove_session();
    let _ = wait_web_port(&s);

    let repo = s.root.join("rbv_landed_repo");
    init_repo(&repo);

    // `dep` depends on `impl` through an unsatisfied `when`, so it stays Pending and the
    // preview must still count it via the when edge.
    let plan_path = s.root.join("rbv-landed-plan.yaml");
    std::fs::write(
        &plan_path,
        "objective: Landed rollback preview\n\
         tasks:\n  \
           - key: impl\n    \
             title: Impl\n    \
             kind: exec\n    \
             isolation: worktree\n    \
             exec:\n      \
               cmd: echo author > out.txt\n    \
             spec:\n      \
               target: out.txt\n      \
               change: write out.txt\n      \
               acceptance: merged\n      \
               verify: grep -q author out.txt\n  \
           - key: dep\n    \
             title: Dependent\n    \
             kind: exec\n    \
             isolation: worktree\n    \
             deps: [impl]\n    \
             when:\n              \
               task: impl\n              \
               path: data.absent\n              \
               exists: true\n    \
             exec:\n      \
               cmd: echo dep > dep.txt\n    \
             spec:\n      \
               target: dep.txt\n      \
               change: write dep.txt\n      \
               acceptance: skipped\n",
    )
    .unwrap();
    let planned = s.json(&["drove", "plan", "--file", plan_path.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();

    // Merge only `impl`; `dep` stays Pending behind the unsatisfied when.
    let w = s.json(&["drove", "wait", "--run", &run_id, "--timeout", "15", "--full"]);
    let impl_task = w["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "impl").unwrap();
    assert_eq!(impl_task["status"], "awaiting_approval", "{w}");
    let pinned = delivery::candidate(impl_task).to_string();
    let merged = s.json(&["drove", "merge", "impl", "--run", &run_id, "--candidate", &pinned]);
    assert_eq!(merged["task"]["status"], "succeeded", "{merged}");
    assert!(repo.join("out.txt").exists());

    // Preview: mode revert, affected path, real token, and the when-edge dependent.
    let preview = s.json(&["drove", "rollback", "impl", "--run", &run_id, "--dry-run", "--candidate", &pinned]);
    assert_eq!(preview["mode"], "revert", "{preview}");
    assert_eq!(preview["candidate"], pinned);
    let tree1 = preview["expectedTree"].as_str().unwrap_or("").to_string();
    assert_eq!(tree1.len(), 64, "landed preview must return a fingerprint token: {preview}");
    let paths: Vec<&str> =
        preview["affectedPaths"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap();
    assert!(paths.contains(&"out.txt"), "{preview}");
    assert_eq!(preview["blockers"], json!([]), "{preview}");
    assert_eq!(preview["wouldInvalidate"], json!(["dep"]), "{preview}");

    // Changed downstream state (an edit bumps the dependent's version) stales the token.
    s.json(&["drove", "edit", "dep", "--run", &run_id, "--change", "edited dependent"]);
    let (code, err) =
        s.err(&["drove", "rollback", "impl", "--run", &run_id, "--candidate", &pinned, "--expected-tree", &tree1]);
    assert_eq!(code, 1, "changed downstream token: {err}");
    assert_eq!(err["error"]["kind"], "rollback_stale", "{err}");
    assert!(repo.join("out.txt").exists(), "stale token execution must not revert");

    // A moved owner HEAD also stales the token; nothing mutates.
    let preview2 = s.json(&["drove", "rollback", "impl", "--run", &run_id, "--dry-run", "--candidate", &pinned]);
    let tree2 = preview2["expectedTree"].as_str().unwrap_or("").to_string();
    assert_ne!(tree2, tree1, "downstream edit must change the token: {preview2}");
    git_of(&repo, &["commit", "--allow-empty", "-m", "unrelated owner commit"]);
    let (code, err) =
        s.err(&["drove", "rollback", "impl", "--run", &run_id, "--candidate", &pinned, "--expected-tree", &tree2]);
    assert_eq!(code, 1, "stale landed token: {err}");
    assert_eq!(err["error"]["kind"], "rollback_stale", "{err}");
    assert!(repo.join("out.txt").exists(), "stale token execution must not revert");

    // A fresh confirmation still reverts and invalidates the dependent.
    let preview3 = s.json(&["drove", "rollback", "impl", "--run", &run_id, "--dry-run", "--candidate", &pinned]);
    let tree3 = preview3["expectedTree"].as_str().unwrap_or("").to_string();
    assert_ne!(tree3, tree2, "owner HEAD move must change the token: {preview3}");
    let done =
        s.json(&["drove", "rollback", "impl", "--run", &run_id, "--candidate", &pinned, "--expected-tree", &tree3]);
    assert_eq!(done["task"]["status"], "cancelled", "{done}");
    assert!(done["task"]["delivery"]["reverted"].as_str().is_some(), "{done}");
    assert!(!repo.join("out.txt").exists(), "revert must remove the landed file");
    let after = s.json(&["drove", "show", &run_id]);
    let dep = after["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "dep").unwrap();
    assert_eq!(dep["status"], "skipped", "dependent must be invalidated: {after}");
}

/// A landed downstream delivery blocks the rollback: the preview reports it and the
/// execution is refused without mutation.
#[test]
fn rollback_preview_landed_blockers_reject_without_mutation() {
    let s = drove_session();
    let _ = wait_web_port(&s);

    let repo = s.root.join("rbv_block_repo");
    init_repo(&repo);

    let plan_path = s.root.join("rbv-block-plan.yaml");
    std::fs::write(
        &plan_path,
        "objective: Blocked rollback preview\n\
         tasks:\n  \
           - key: impl\n    \
             title: Impl\n    \
             kind: exec\n    \
             isolation: worktree\n    \
             exec:\n      \
               cmd: echo author > out.txt\n    \
             spec:\n      \
               target: out.txt\n      \
               change: write out.txt\n      \
               acceptance: merged\n  \
           - key: dep\n    \
             title: Dependent\n    \
             kind: exec\n    \
             isolation: worktree\n    \
             deps: [impl]\n    \
             exec:\n      \
               cmd: echo dep > dep.txt\n    \
             spec:\n      \
               target: dep.txt\n      \
               change: write dep.txt\n      \
               acceptance: merged\n",
    )
    .unwrap();
    let planned = s.json(&["drove", "plan", "--file", plan_path.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();

    // Both land: the dependent's own delivery becomes a rollback blocker.
    delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "20"]);
    let after = s.json(&["drove", "show", &run_id]);
    let impl_task = after["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "impl").unwrap();
    assert_eq!(impl_task["status"], "succeeded", "{after}");
    let tid = impl_task["id"].as_str().unwrap().to_string();
    let pinned = delivery::candidate(&s.json(&["drove", "diff", &tid])).to_string();
    assert!(repo.join("out.txt").exists());

    let preview = s.json(&["drove", "rollback", "impl", "--run", &run_id, "--dry-run", "--candidate", &pinned]);
    assert_eq!(preview["mode"], "revert", "{preview}");
    assert_eq!(preview["blockers"], json!(["dep"]), "{preview}");
    assert_eq!(preview["wouldInvalidate"], json!([]), "{preview}");

    let (code, err) = s.err(&["drove", "rollback", "impl", "--run", &run_id, "--candidate", &pinned]);
    assert_eq!(code, 1, "blocked rollback: {err}");
    assert_eq!(err["error"]["kind"], "downstream_busy", "{err}");
    let unchanged = s.json(&["drove", "show", &run_id]);
    let impl_after = unchanged["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "impl").unwrap();
    assert_eq!(impl_after["status"], "succeeded", "refused rollback must not mutate: {unchanged}");
    assert!(repo.join("out.txt").exists(), "refused rollback must keep the landing");

    // Legacy --candidate-only execution still works: roll the dependent back first, then impl.
    let dep_id = unchanged["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "dep").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let dep_pinned = delivery::candidate(&s.json(&["drove", "diff", &dep_id])).to_string();
    let dep_done = s.json(&["drove", "rollback", "dep", "--run", &run_id, "--candidate", &dep_pinned]);
    assert_eq!(dep_done["task"]["status"], "cancelled", "{dep_done}");
    assert!(!repo.join("dep.txt").exists(), "dependent revert must remove its landing");
    let impl_done = s.json(&["drove", "rollback", "impl", "--run", &run_id, "--candidate", &pinned]);
    assert_eq!(impl_done["task"]["status"], "cancelled", "{impl_done}");
    assert!(!repo.join("out.txt").exists(), "legacy revert must remove the landed file");
}
