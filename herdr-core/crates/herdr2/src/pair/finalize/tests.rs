use super::*;
use crate::pair::isolation::{IsolationCtx, ensure_dispatch_isolation};
use crate::pair::types::{PairBinding, PairSubSpec};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let path = crate::test_tmp().join(format!("h2-pair-finalize-{label}-{}", crate::platform::random_hex()));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_git(dir: &std::path::Path, args: &[&str]) -> String {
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

fn init_repo(path: &std::path::Path) {
    fs::create_dir_all(path).unwrap();
    run_git(path, &["init", "-b", "main"]);
    fs::write(path.join("README.md"), "base\n").unwrap();
    run_git(path, &["add", "."]);
    run_git(path, &["commit", "-m", "base"]);
    run_git(path, &["config", "herdr2.pairDelivery", "commits"]);
}

fn commit_file(worktree: &std::path::Path, name: &str, content: &str) {
    fs::write(worktree.join(name), content).unwrap();
    run_git(worktree, &["add", name]);
    run_git(worktree, &["commit", "-m", &format!("change {name}")]);
}

async fn setup_iso(label: &str) -> (Scratch, IsolationCtx) {
    let scratch = Scratch::new(label);
    let workspace = scratch.path.join("workspace");
    let state_dir = scratch.path.join("state");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&state_dir).unwrap();
    init_repo(&workspace.join("A1"));
    init_repo(&workspace.join("group/A2"));
    let binding: PairBinding = serde_json::from_value(serde_json::json!({
        "mainAddr": "t1",
        "cwd": workspace.to_string_lossy(),
        "spec": PairSubSpec::with_agent("fake"),
        "boundMs": 1,
        "updatedMs": 1
    }))
    .unwrap();
    let decision = ensure_dispatch_isolation(&state_dir, &binding, false, "dp_finalize_task", true, false).unwrap();
    (scratch, decision.ctx)
}

#[tokio::test]
async fn multi_repo_pinned_candidate_produces_reviewable_aggregate_diff_and_drift() {
    let (_scratch, iso) = setup_iso("preview").await;
    let manifest = iso.multi_repo_manifest.as_ref().unwrap();
    commit_file(&manifest.repos[0].worktree_path, "a.txt", "a\n");
    fs::write(manifest.repos[1].worktree_path.join("README.md"), "A2 change\n").unwrap();
    run_git(&manifest.repos[1].worktree_path, &["add", "README.md"]);
    run_git(&manifest.repos[1].worktree_path, &["commit", "-m", "a2 readme"]);

    let start = scope::Start::capture(&iso, None).await.unwrap();
    let scoped = scope::pin(&iso, &start, &[], false, false).await.unwrap();
    let candidate = scoped.candidate.as_ref().expect("pinned multi-repo candidate");
    candidate.validate().unwrap();

    let (patch, capped) = crate::pair::provider::preview(&iso, candidate, None).await.unwrap();
    assert!(!capped);
    assert!(patch.contains("diff --git a/A1/a.txt b/A1/a.txt"), "{patch}");
    assert!(patch.contains("diff --git a/group/A2/README.md b/group/A2/README.md"), "{patch}");
    let stats = isolation::candidate_file_stats(candidate);
    assert_eq!(stats.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["A1/a.txt", "group/A2/README.md"]);
    let mut filled = stats.clone();
    isolation::fill_diff_stats(&mut filled, &patch);
    assert!(filled.iter().any(|f| f.path == "A1/a.txt" && f.added == 1 && f.deleted == 0), "{filled:?}");
    assert!(filled.iter().any(|f| f.path == "group/A2/README.md" && f.added == 1 && f.deleted == 1), "{filled:?}");
    let filtered = super::verify::filter_patch_for_path(&patch, "A1/a.txt");
    assert!(filtered.contains("a/A1/a.txt"), "{filtered}");
    assert!(!filtered.contains("group/A2"), "{filtered}");

    let drift = isolation::check_drift(Some(&iso), Some(candidate)).await;
    assert!(drift.is_none(), "{drift:?}");

    let second_start = scope::Start::capture(&iso, Some("refs/heads/unused".into())).await.unwrap();
    let previous = second_start.multi_repo_before().expect("previous aggregate candidate").clone();
    commit_file(&manifest.repos[1].worktree_path, "b.txt", "b\n");
    let second_scoped = scope::pin(&iso, &second_start, &[], false, false).await.unwrap();
    let second = second_scoped.candidate.as_ref().unwrap();
    let (delta, capped) = crate::pair::provider::preview_multi_attempt(second, &previous).await.unwrap();
    assert!(!capped);
    assert!(delta.contains("a/group/A2/b.txt"), "{delta}");
    assert!(!delta.contains("a/A1/a.txt"), "{delta}");
    assert!(!delta.contains("README.md"), "{delta}");

    fs::write(manifest.repos[0].worktree_path.join("uncommitted.txt"), "dirty\n").unwrap();
    let drift = isolation::check_drift(Some(&iso), Some(second)).await;
    assert!(drift.is_some(), "uncommitted edits must be detected as drift");
}
