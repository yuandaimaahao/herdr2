use super::*;
use crate::pair::isolation::ensure_dispatch_isolation;
use crate::pair::scope;
use crate::worktree::multi_repo::candidate::validate_multi_repo_candidate;
use crate::worktree::multi_repo::task::{
    MultiRepoTaskCheckoutManifest, task_checkout_manifest_path, validate_multi_repo_task_checkout_for_candidate,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let root = crate::test_tmp().join(format!("h2-pair-history-{label}-{}", crate::platform::random_hex()));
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

async fn setup_pending_multi(label: &str) -> Fixture {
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
    let iso = ensure_dispatch_isolation(&pair_dir, &binding, false, "dp_multi_rb", true, false).unwrap().ctx;
    let manifest = iso.multi_repo_manifest.clone().unwrap();
    commit_file(&manifest.repos[0].worktree_path, "a.txt", "a\n");
    commit_file(&manifest.repos[1].worktree_path, "b.txt", "b\n");
    let start = scope::Start::capture(&iso, None).await.unwrap();
    let scoped = scope::pin(&iso, &start, &[], false, false).await.unwrap();
    let candidate = scoped.candidate.clone().unwrap();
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
            id: "dp_multi_rb".into(),
            task_id: Some("dp_multi_rb".into()),
            task_title: "multi rollback".into(),
            task: "multi rollback".into(),
            status: "pending".into(),
            delivery: Some("commits".into()),
            worktree: Some(session_root),
            candidate: Some(candidate.clone()),
            ..Default::default()
        });
    }
    drop(scoped);
    Fixture { _scratch: scratch, core, main, manifest, candidate }
}

fn rollback_params(f: &Fixture, dry_run: bool, force: bool) -> PairRollbackParams {
    PairRollbackParams {
        main: Some(f.main.clone()),
        dispatch_id: Some("dp_multi_rb".into()),
        dry_run,
        force,
        ..Default::default()
    }
}

#[derive(Debug, PartialEq, Eq)]
struct DiskSnapshot {
    manifests: Vec<Vec<u8>>,
    owner_heads: Vec<String>,
    task_branches: Vec<String>,
    worktree_heads: Vec<(String, String)>,
}

fn snapshot(f: &Fixture) -> DiskSnapshot {
    DiskSnapshot {
        manifests: f
            .manifest
            .repos
            .iter()
            .map(|_| fs::read(task_checkout_manifest_path(&f.manifest.session_root)).unwrap())
            .collect(),
        owner_heads: f.manifest.repos.iter().map(|r| run_git(&r.origin_root, &["rev-parse", "HEAD"])).collect(),
        task_branches: f
            .manifest
            .repos
            .iter()
            .map(|r| run_git(&r.origin_root, &["rev-parse", &format!("refs/heads/{}", r.branch)]))
            .collect(),
        worktree_heads: f
            .manifest
            .repos
            .iter()
            .map(|r| {
                (
                    run_git(&r.worktree_path, &["rev-parse", "HEAD"]),
                    run_git(&r.worktree_path, &["status", "--porcelain"]),
                )
            })
            .collect(),
    }
}

fn record_status(f: &Fixture) -> String {
    let inner = f.core.pair.inner.lock().unwrap();
    inner.state.bindings.get(&f.main).unwrap().history.last().unwrap().status.clone()
}

#[tokio::test]
async fn multi_repo_rollback_is_fail_closed_pending_without_mutation() {
    let f = setup_pending_multi("pending").await;
    let before = snapshot(&f);
    for (dry_run, force) in [(false, false), (true, false), (false, true)] {
        let error = f.core.pair.rollback(&f.core, rollback_params(&f, dry_run, force)).await.unwrap_err();
        assert_eq!(error.kind, "invalid_state", "{error:?}");
        assert!(error.message.contains("multi-repository"), "{}", error.message);
        assert!(error.hint.contains("Nothing was changed"), "{}", error.hint);
        assert!(error.hint.contains("A1") && error.hint.contains("group/A2"), "{}", error.hint);
        assert_eq!(snapshot(&f), before, "refused rollback must not mutate files, refs or worktrees");
        assert_eq!(record_status(&f), "pending", "refused rollback must not change dispatch state");
        assert!(validate_multi_repo_task_checkout_for_candidate(&f.manifest.session_root).is_ok());
        assert!(f.manifest.session_root.is_dir());
    }
    let _ = f.candidate;
}

#[tokio::test]
async fn multi_repo_rollback_is_fail_closed_landed_without_mutation() {
    let f = setup_pending_multi("landed").await;
    let merged = f
        .core
        .pair
        .merge(
            &f.core,
            PairMergeParams {
                main: Some(f.main.clone()),
                dispatch_id: Some("dp_multi_rb".into()),
                candidate: Some(f.candidate.commit.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(merged.merged, "{merged:?}");
    let before = snapshot(&f);
    assert_eq!(record_status(&f), "merged");
    for (dry_run, force) in [(true, false), (false, false), (false, true)] {
        let error = f.core.pair.rollback(&f.core, rollback_params(&f, dry_run, force)).await.unwrap_err();
        assert_eq!(error.kind, "invalid_state", "{error:?}");
        assert!(error.message.contains("landed multi-repository"), "{}", error.message);
        assert!(error.hint.contains("Nothing was changed") && error.hint.contains("manually"), "{}", error.hint);
        for repo in &f.candidate.multi_repo.as_ref().unwrap().repos {
            assert!(error.hint.contains(&repo.commit), "{}", error.hint);
        }
        assert_eq!(snapshot(&f), before, "refused rollback must not touch landed repositories or worktrees");
        assert_eq!(record_status(&f), "merged", "refused rollback must not change dispatch state");
        let inner = f.core.pair.inner.lock().unwrap();
        let rec = &inner.state.bindings.get(&f.main).unwrap().history.last().unwrap();
        assert!(rec.landed.is_some());
        drop(inner);
        assert!(validate_multi_repo_task_checkout_for_candidate(&f.manifest.session_root).is_ok());
    }
}
