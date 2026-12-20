use super::*;
use crate::pair::isolation::ensure_dispatch_isolation;
use crate::pair::scope;
use crate::worktree::multi_repo::candidate::validate_multi_repo_candidate;
use crate::worktree::multi_repo::task::MultiRepoTaskCheckoutManifest;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let root = crate::test_tmp().join(format!("h2-pair-integration-{label}-{}", crate::platform::random_hex()));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn run_git(dir: &Path, args: &[&str]) -> String {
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

fn init_repo(path: &Path) {
    fs::create_dir_all(path).unwrap();
    run_git(path, &["init", "-b", "main"]);
    fs::write(path.join("README.md"), "base\n").unwrap();
    run_git(path, &["add", "."]);
    run_git(path, &["commit", "-m", "base"]);
    run_git(path, &["config", "herdr2.pairDelivery", "commits"]);
}

fn commit_file(worktree: &Path, name: &str, content: &str) {
    fs::write(worktree.join(name), content).unwrap();
    run_git(worktree, &["add", name]);
    run_git(worktree, &["commit", "-m", &format!("change {name}")]);
}

struct Fixture {
    _scratch: Scratch,
    core: Arc<Core>,
    main: String,
    manifest: MultiRepoTaskCheckoutManifest,
    candidate: crate::worktree::Candidate,
}

async fn setup_pending_multi_candidate(label: &str) -> Fixture {
    let scratch = Scratch::new(label);
    let workspace = scratch.root.join("workspace");
    let state_root = scratch.root.join("state");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&state_root).unwrap();
    init_repo(&workspace.join("A1"));
    init_repo(&workspace.join("group/A2"));

    let paths = crate::paths::Paths {
        socket: scratch.root.join("core.sock"),
        holder_socket: scratch.root.join("holder.sock"),
        state: state_root.clone(),
        config: scratch.root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let main = {
        let mut st = core.lock();
        let id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: workspace.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.reg.agents[&id].address.clone()
    };
    core.pair
        .bind(
            &core,
            PairBindParams { main: Some(main.clone()), agent: Some("claude".into()), lazy: true, ..Default::default() },
        )
        .await
        .unwrap();
    let binding = {
        let inner = core.pair.inner.lock().unwrap();
        inner.state.bindings.get(&main).cloned().unwrap()
    };
    let pair_dir = state_root.join("pair");
    fs::create_dir_all(&pair_dir).unwrap();
    let decision = ensure_dispatch_isolation(&pair_dir, &binding, false, "dp_multi_merge", true, false).unwrap();
    let iso = decision.ctx;
    let manifest = iso.multi_repo_manifest.clone().unwrap();
    commit_file(&manifest.repos[0].worktree_path, "a.txt", "a\n");
    fs::write(manifest.repos[1].worktree_path.join("README.md"), "A2 change\n").unwrap();
    run_git(&manifest.repos[1].worktree_path, &["add", "README.md"]);
    run_git(&manifest.repos[1].worktree_path, &["commit", "-m", "a2 readme"]);
    let start = scope::Start::capture(&iso, None).await.unwrap();
    let scoped = scope::pin(&iso, &start, &[], false, false).await.unwrap();
    let candidate = scoped.candidate.clone().expect("multi-repo candidate");
    validate_multi_repo_candidate(&candidate).unwrap();
    let session_root = manifest.session_root.to_string_lossy().into_owned();
    {
        let mut inner = core.pair.inner.lock().unwrap();
        let b = inner.state.bindings.get_mut(&main).unwrap();
        b.status = PairStatus::Ready;
        b.active_worktree = Some(session_root.clone());
        b.active_worktree_base = Some(iso.base_commit.clone());
        b.active_worktree_branch = Some(iso.target_branch.clone());
        b.active_worktree_subdir = Some(String::new());
        b.multi_repo_manifest = Some(manifest.clone());
        b.history.push(PairDispatchRecord {
            id: "dp_multi_merge".into(),
            task_id: Some("dp_multi_merge".into()),
            task_title: "multi repo task".into(),
            task: "multi repo task".into(),
            status: "pending".into(),
            delivery: Some("commits".into()),
            worktree: Some(session_root),
            candidate: Some(candidate.clone()),
            ..Default::default()
        });
    }
    drop(scoped);
    // Drop of scoped would call drop_candidate_ref (skipped for multi candidates).
    Fixture { _scratch: scratch, core, main, manifest, candidate }
}

fn merge_params(f: &Fixture) -> PairMergeParams {
    PairMergeParams {
        main: Some(f.main.clone()),
        dispatch_id: Some("dp_multi_merge".into()),
        candidate: Some(f.candidate.commit.clone()),
        ..Default::default()
    }
}

fn main_head(repo: &Path) -> String {
    run_git(repo, &["rev-parse", "refs/heads/main"])
}

#[tokio::test]
async fn multi_repo_merge_lands_each_repository_sequentially_and_concludes() {
    let f = setup_pending_multi_candidate("success").await;
    let result = f.core.pair.merge(&f.core, merge_params(&f)).await.unwrap();
    assert!(result.merged, "{result:?}");
    assert_eq!(result.status, "merged");
    assert!(!result.partial);
    assert_eq!(result.landed_commit, None);
    assert_eq!(result.repos.len(), 2);
    let candidate_repos = &f.candidate.multi_repo.as_ref().unwrap().repos;
    for ((outcome, manifest_repo), candidate_repo) in result.repos.iter().zip(&f.manifest.repos).zip(candidate_repos) {
        assert_eq!(outcome.logical_name, manifest_repo.logical_name);
        assert_eq!(outcome.status, "merged");
        assert!(outcome.merged);
        assert_eq!(outcome.landed_commit.as_deref(), Some(candidate_repo.commit.as_str()));
        assert_eq!(main_head(&manifest_repo.origin_root), candidate_repo.commit);
    }
    let inner = f.core.pair.inner.lock().unwrap();
    let b = inner.state.bindings.get(&f.main).unwrap();
    let rec = b.history.last().unwrap();
    assert_eq!(rec.status, "merged");
    let landed = rec.landed.as_ref().expect("landed record");
    assert!(landed.manual && !landed.auto_revert_safe, "multi-repo landing is not auto-revert safe");
    assert_eq!(landed.candidate.as_ref().unwrap().multi_repo.as_ref().unwrap().repos.len(), 2);
}

#[tokio::test]
async fn multi_repo_partial_failure_reports_each_repo_and_retry_skips_already_merged() {
    let f = setup_pending_multi_candidate("partial").await;
    let a1 = &f.manifest.repos[0];
    let a2 = &f.manifest.repos[1];
    let candidate_repos = &f.candidate.multi_repo.as_ref().unwrap().repos;
    let a2_before = main_head(&a2.origin_root);
    let dirty = a2.origin_root.join("dirty.txt");
    fs::write(&dirty, "uncommitted\n").unwrap();

    let partial = f.core.pair.merge(&f.core, merge_params(&f)).await.unwrap();
    assert!(!partial.merged, "partial merge must not claim atomic success: {partial:?}");
    assert_eq!(partial.status, "partial_merged");
    assert!(partial.partial);
    assert_eq!(partial.landed_commit, None);
    assert!(partial.reason.as_deref().unwrap_or("").contains("group/A2"), "{partial:?}");
    assert_eq!(partial.repos.len(), 2);
    assert_eq!(partial.repos[0].status, "merged");
    assert_eq!(partial.repos[0].landed_commit.as_deref(), Some(candidate_repos[0].commit.as_str()));
    assert_eq!(partial.repos[1].status, "manual_required");
    assert!(!partial.repos[1].merged);
    assert!(partial.repos[1].reason.as_deref().unwrap_or("").contains("clean"), "{partial:?}");
    assert_eq!(main_head(&a1.origin_root), candidate_repos[0].commit, "first repo stays landed");
    assert_eq!(main_head(&a2.origin_root), a2_before, "failed repo must be untouched");
    {
        let inner = f.core.pair.inner.lock().unwrap();
        let rec = &inner.state.bindings.get(&f.main).unwrap().history.last().unwrap();
        assert_eq!(rec.status, "pending", "partial failure keeps the dispatch retryable");
    }

    fs::remove_file(&dirty).unwrap();
    let retry = f.core.pair.merge(&f.core, merge_params(&f)).await.unwrap();
    assert!(retry.merged, "{retry:?}");
    assert_eq!(retry.status, "merged");
    assert!(!retry.partial);
    assert_eq!(retry.repos.len(), 2);
    assert_eq!(retry.repos[0].status, "already_merged");
    assert_eq!(retry.repos[1].status, "merged");
    assert_eq!(main_head(&a1.origin_root), candidate_repos[0].commit);
    assert_eq!(main_head(&a2.origin_root), candidate_repos[1].commit);
    let inner = f.core.pair.inner.lock().unwrap();
    let rec = &inner.state.bindings.get(&f.main).unwrap().history.last().unwrap();
    assert_eq!(rec.status, "merged");
}

#[tokio::test]
async fn multi_repo_merge_rejects_tampered_worktree_without_owner_writes() {
    let f = setup_pending_multi_candidate("stale").await;
    let a1 = &f.manifest.repos[0];
    let a2 = &f.manifest.repos[1];
    let a1_before = main_head(&a1.origin_root);
    let a2_before = main_head(&a2.origin_root);
    commit_file(&a2.worktree_path, "late.txt", "late\n");

    let result = f.core.pair.merge(&f.core, merge_params(&f)).await.unwrap();
    assert!(!result.merged, "{result:?}");
    assert_eq!(result.status, "rejected_stale");
    assert!(!result.partial);
    assert!(result.repos.is_empty());
    assert_eq!(main_head(&a1.origin_root), a1_before);
    assert_eq!(main_head(&a2.origin_root), a2_before);
}

#[tokio::test]
async fn single_repo_merge_result_defaults_are_unchanged() {
    let scratch = Scratch::new("single");
    let workspace = scratch.root.join("workspace");
    let state_root = scratch.root.join("state");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&state_root).unwrap();
    init_repo(&workspace);
    let paths = crate::paths::Paths {
        socket: scratch.root.join("core.sock"),
        holder_socket: scratch.root.join("holder.sock"),
        state: state_root.clone(),
        config: scratch.root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
    let main = {
        let mut st = core.lock();
        let id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: workspace.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.reg.agents[&id].address.clone()
    };
    core.pair
        .bind(
            &core,
            PairBindParams { main: Some(main.clone()), agent: Some("claude".into()), lazy: true, ..Default::default() },
        )
        .await
        .unwrap();
    let binding = {
        let inner = core.pair.inner.lock().unwrap();
        inner.state.bindings.get(&main).cloned().unwrap()
    };
    let pair_dir = state_root.join("pair");
    fs::create_dir_all(&pair_dir).unwrap();
    let iso = ensure_dispatch_isolation(&pair_dir, &binding, false, "dp_single_merge", true, false).unwrap().ctx;
    assert!(iso.multi_repo_manifest.is_none());
    commit_file(&iso.worktree_dir, "single.txt", "single\n");
    let start = scope::Start::capture(&iso, None).await.unwrap();
    let scoped = scope::pin(&iso, &start, &[], false, false).await.unwrap();
    let candidate = scoped.candidate.clone().unwrap();
    assert!(candidate.multi_repo.is_none());
    let worktree = iso.worktree_dir.to_string_lossy().into_owned();
    {
        let mut inner = core.pair.inner.lock().unwrap();
        let b = inner.state.bindings.get_mut(&main).unwrap();
        b.status = PairStatus::Ready;
        b.active_worktree = Some(worktree.clone());
        b.active_worktree_base = Some(iso.base_commit.clone());
        b.active_worktree_branch = Some(iso.target_branch.clone());
        b.active_worktree_subdir = Some(String::new());
        b.history.push(PairDispatchRecord {
            id: "dp_single_merge".into(),
            task_id: Some("dp_single_merge".into()),
            task_title: "single repo task".into(),
            task: "single repo task".into(),
            status: "pending".into(),
            delivery: Some("commits".into()),
            worktree: Some(worktree),
            candidate: Some(candidate.clone()),
            ..Default::default()
        });
    }
    drop(scoped);
    let result = core
        .pair
        .merge(
            &core,
            PairMergeParams {
                main: Some(main.clone()),
                dispatch_id: Some("dp_single_merge".into()),
                candidate: Some(candidate.commit.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(result.merged);
    assert_eq!(result.status, "merged");
    assert!(!result.partial);
    assert!(result.repos.is_empty());
    assert_eq!(result.landed_commit.as_deref(), Some(candidate.commit.as_str()));
    assert_eq!(main_head(&workspace), candidate.commit);
    let json = serde_json::to_value(&result).unwrap();
    assert!(json.get("partial").is_none() && json.get("repos").is_none());
}
#[tokio::test]
async fn multi_repo_merge_locks_all_repositories_before_writing_any_owner_branch() {
    let f = setup_pending_multi_candidate("locks").await;
    let candidate_repos = f.candidate.multi_repo.as_ref().unwrap().repos.clone();
    let a1 = &f.manifest.repos[0];
    let a2 = &f.manifest.repos[1];
    let a1_before = main_head(&a1.origin_root);
    let a2_before = main_head(&a2.origin_root);
    let held = crate::worktree::RepoMergeGuard::acquire(&a2.origin_root).unwrap();
    let repos_for_thread = candidate_repos.clone();
    let handle =
        std::thread::spawn(move || crate::worktree::multi_repo::merge::merge_multi_repo_candidate(&repos_for_thread));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(
        main_head(&a1.origin_root),
        a1_before,
        "no repository may be written while another repository's merge lock is held"
    );
    assert_eq!(main_head(&a2.origin_root), a2_before);
    drop(held);
    let outcomes = handle.join().unwrap();
    assert!(outcomes.iter().all(|outcome| outcome.merged), "{outcomes:?}");
    assert_eq!(main_head(&a1.origin_root), candidate_repos[0].commit);
    assert_eq!(main_head(&a2.origin_root), candidate_repos[1].commit);
}
