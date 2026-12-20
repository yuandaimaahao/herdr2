use super::*;
use crate::pair::mcp_tool;
use crate::runtime::Core;
use serde_json::json;
use std::path::PathBuf;
use std::process::Command;

fn run(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(tag: &str) -> PathBuf {
    let root = crate::test_tmp().join(format!("h2-pair-rebase-{tag}-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&root).unwrap();
    run(&root, &["init", "-b", "main"]);
    run(&root, &["config", "user.name", "Test"]);
    run(&root, &["config", "user.email", "test@example.com"]);
    root
}

fn commit_all(dir: &Path, path: &str, content: &str, msg: &str) -> String {
    std::fs::write(dir.join(path), content).unwrap();
    run(dir, &["add", "-A"]);
    run(dir, &["commit", "-m", msg]);
    run(dir, &["rev-parse", "HEAD"])
}

/// Owner repo at base A on `main`, a detached daemon worktree with the task branch
/// `herdr2/task/dp_<tag>` holding one worker commit, and the candidate pinned to `main`.
fn fixture(
    tag: &str,
    worker_path: &str,
    worker_content: &str,
) -> (PathBuf, String, PathBuf, String, crate::worktree::Candidate) {
    let owner = init_repo(tag);
    let base = commit_all(&owner, "f.txt", "base\n", "base");
    let parent = crate::test_tmp().join(format!("h2-pair-rebase-wt-{tag}-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&parent).unwrap();
    let wt = crate::worktree::create_at(&owner, &parent, &base).unwrap().dir;
    let task_id = format!("dp_{tag}");
    let branch = format!("herdr2/task/{task_id}");
    crate::worktree::branch::open_task_branch(&wt, &base, &task_id).unwrap();
    let tip = commit_all(&wt, worker_path, worker_content, "task adds g");
    let cand = crate::worktree::branch::pin_branch_candidate(&wt, &base, "main", &branch, None, false)
        .unwrap()
        .expect("candidate");
    assert_eq!(cand.commit, tip);
    (owner, base, wt, branch, cand)
}

async fn test_core(
    tag: &str,
    owner: &Path,
    wt: &Path,
    base: &str,
    cand: &crate::worktree::Candidate,
) -> (Arc<Core>, String) {
    let root = crate::test_tmp().join(format!("h2-pair-rebase-core-{tag}-{}", crate::platform::random_hex()));
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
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
                    cwd: owner.to_string_lossy().into(),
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
    let wt_str = wt.to_string_lossy().into_owned();
    let mut inner = core.pair.inner.lock().unwrap();
    let b = inner.state.bindings.get_mut(&main).unwrap();
    b.status = PairStatus::Ready;
    b.active_worktree = Some(wt_str.clone());
    b.active_worktree_base = Some(base.to_string());
    b.history.push(PairDispatchRecord {
        id: "dp_test1".into(),
        status: "pending".into(),
        worktree: Some(wt_str),
        candidate: Some(cand.clone()),
        task_title: "add g file".into(),
        task: "Add the g file on the task branch.".into(),
        ..Default::default()
    });
    drop(inner);
    (core, main)
}

fn rebase_params(main: &str, delegate: bool) -> PairRebaseParams {
    PairRebaseParams {
        main: Some(main.to_string()),
        dispatch_id: Some("dp_test1".into()),
        delegate_conflicts: delegate,
        ..Default::default()
    }
}

#[tokio::test]
async fn rebase_repins_and_merge_then_revert_succeed_end_to_end() {
    let (owner, base, wt, _branch, cand) = fixture("clean", "g.txt", "task g\n");
    // Main moves ahead with a disjoint file.
    let target = commit_all(&owner, "h.txt", "main h\n", "main adds h");
    let (core, main) = test_core("clean", &owner, &wt, &base, &cand).await;

    {
        let mut inner = core.pair.inner.lock().unwrap();
        let b = inner.state.bindings.get_mut(&main).unwrap();
        b.review_round = 1;
        let r = b.history.last_mut().unwrap();
        r.worker_check = Some(PairWorkerCheck { status: PairCheckStatus::Passed, summary: "old".into() });
        r.verify =
            Some(PairVerifyResult { ok: true, verified_commit: Some(cand.commit.clone()), ..Default::default() });
        r.receipt_state = Some("received".into());
        r.review = Some(
            serde_json::from_value(json!({"reviewerAddr":"a4","verdict":"approved","round":1,
                "maxRounds":2,"summary":"old","durationMs":12}))
            .unwrap(),
        );
    }
    // A stale-base merge is refused with diagnostics and leaves the record usable.
    let merge_view = core
        .pair
        .merge(
            &core,
            crate::pair::types::PairMergeParams {
                main: Some(main.clone()),
                dispatch_id: Some("dp_test1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(merge_view.status, "manual_required");
    assert!(merge_view.preflight.is_some(), "stale base must carry preflight");
    assert!(merge_view.preflight.as_ref().unwrap().clean_mergeable);

    let res = core.pair.rebase(&core, rebase_params(&main, false)).await.unwrap();
    assert_eq!(res.status, "rebased");
    assert_eq!(res.new_base, target);
    assert_eq!(res.old_candidate.as_deref(), Some(cand.commit.as_str()));
    assert!(!res.resolved_by_worker);
    assert!(res.recovery_ref.as_deref().is_some_and(|r| r.starts_with(crate::worktree::rebase::RECOVERY_REF_PREFIX)));

    let new_cand = {
        let inner = core.pair.inner.lock().unwrap();
        let b = inner.state.bindings.get(&main).unwrap();
        assert_eq!(b.active_worktree_base.as_deref(), Some(target.as_str()));
        let rec = b.history.last().unwrap();
        assert_eq!(rec.status, "pending");
        assert_eq!(rec.post_ref.as_deref(), res.new_candidate.as_deref());
        assert_eq!(b.review_round, 0);
        assert!(rec.verify.is_none() && rec.worker_check.is_none() && rec.review.is_none());
        let old = &rec.prior_evidence[0];
        assert_eq!(old.commit, cand.commit);
        assert_eq!(old.recovery_ref, res.recovery_ref.as_deref().unwrap());
        assert_eq!(old.review.as_ref().unwrap().verdict, "approved");
        assert!(old.verify.as_ref().unwrap().ok);
        assert_eq!(old.receipt_state.as_deref(), Some("received"));
        let summary = report::summary(&serde_json::to_value(rec).unwrap());
        assert!(summary["verify"].is_null() && summary["review"].is_null());
        assert_eq!(summary["acceptance"]["receipt"]["state"], "superseded");
        assert!(summary["acceptance"]["blockers"].as_array().unwrap().contains(&json!("candidate_requires_recheck")));
        rec.candidate.clone().unwrap()
    };
    let denied = core
        .pair
        .merge(
            &core,
            PairMergeParams { main: Some(main.clone()), dispatch_id: Some("dp_test1".into()), ..Default::default() },
        )
        .await
        .unwrap_err();
    assert!(denied.message.contains("--candidate"));
    assert_eq!(run(&owner, &["rev-parse", "HEAD"]), target);
    assert_eq!(new_cand.base_commit, target);
    assert_ne!(new_cand.commit, cand.commit);
    // The worktree HEAD is the re-pinned tip; the recovery ref holds the old tip.
    assert_eq!(run(&wt, &["rev-parse", "HEAD"]), new_cand.commit);
    assert_eq!(run(&owner, &["rev-parse", res.recovery_ref.as_deref().unwrap()]), cand.commit);

    // The re-pinned candidate now fast-forwards cleanly and supports rollback.
    let owner2 = owner.clone();
    let outcome = tokio::task::spawn_blocking(move || crate::worktree::merge_candidate(&owner2, &new_cand).unwrap())
        .await
        .unwrap();
    let crate::worktree::MergeOutcome::Merged { landed_commit, target_branch } = outcome else {
        panic!("expected a clean fast-forward after rebase");
    };
    assert_eq!(target_branch, "main");
    let landed = crate::worktree::LandedRecord {
        base_commit: target,
        landed_commit,
        target_branch: "main".into(),
        manual: false,
        auto_revert_safe: true,
        candidate: None,
        worktree_applied: false,
    };
    let owner3 = owner.clone();
    tokio::task::spawn_blocking(move || crate::worktree::revert_landed(&owner3, &landed).unwrap()).await.unwrap();
    // The task's file is gone again; main's own commit stays.
    assert!(!owner.join("g.txt").exists());
    assert_eq!(std::fs::read(owner.join("h.txt")).unwrap(), b"main h\n");
}

#[tokio::test]
async fn rebase_conflict_without_delegate_reports_and_restores() {
    let (owner, base, wt, branch, cand) = fixture("conflict", "f.txt", "task overwrite\n");
    // Main rewrites the same file differently → textual conflict.
    let target = commit_all(&owner, "f.txt", "main overwrite\n", "main rewrites f");
    let (core, main) = test_core("conflict", &owner, &wt, &base, &cand).await;

    let res = core.pair.rebase(&core, rebase_params(&main, false)).await.unwrap();
    assert_eq!(res.status, "conflict");
    assert!(!res.conflict_files.is_empty());
    assert!(!res.resolved_by_worker);
    assert!(res.hint.as_deref().is_some_and(|h| h.contains("--delegate")));
    assert_eq!(run(&owner, &["rev-parse", res.recovery_ref.as_deref().unwrap()]), cand.commit);
    assert_eq!(run(&owner, &["rev-parse", "HEAD"]), target);
    // Aborted cleanly back to the old tip; the record keeps its old candidate.
    assert_eq!(run(&wt, &["rev-parse", "HEAD"]), cand.commit);
    assert_eq!(run(&wt, &["symbolic-ref", "--short", "HEAD"]), branch);
    let inner = core.pair.inner.lock().unwrap();
    let b = inner.state.bindings.get(&main).unwrap();
    assert_eq!(b.history.last().unwrap().candidate.as_ref().unwrap().base_commit, base);
    assert_eq!(b.active_worktree_base.as_deref(), Some(base.as_str()));
}

#[tokio::test]
async fn rebase_reports_up_to_date_without_mutation() {
    let (owner, base, wt, _branch, cand) = fixture("uptodate", "g.txt", "task g\n");
    let (core, main) = test_core("uptodate", &owner, &wt, &base, &cand).await;

    let res = core.pair.rebase(&core, rebase_params(&main, false)).await.unwrap();
    assert_eq!(res.status, "up_to_date");
    assert_eq!(res.new_base, base);
    let inner = core.pair.inner.lock().unwrap();
    let b = inner.state.bindings.get(&main).unwrap();
    assert_eq!(b.history.last().unwrap().candidate.as_ref().unwrap().commit, cand.commit);
    assert_eq!(b.active_worktree_base.as_deref(), Some(base.as_str()));
}

#[test]
fn mcp_rebase_routes_and_blocks_sub_roles() {
    let (method, params) = mcp_tool::route_with_role(None, &json!({ "action": "rebase", "main": "t1" }), None).unwrap();
    assert_eq!(method, "pair.rebase");
    assert_eq!(params["main"], "t1");
    // `delegate` maps onto delegateConflicts; the snake_case alias works too.
    let (_, params) = mcp_tool::route_with_role(None, &json!({ "action": "rebase", "delegate": true }), None).unwrap();
    assert_eq!(params["delegateConflicts"], true);
    let (_, params) =
        mcp_tool::route_with_role(None, &json!({ "action": "rebase", "delegate_conflicts": true }), None).unwrap();
    assert_eq!(params["delegateConflicts"], true);
    for role in ["sub", "reviewer"] {
        let err = mcp_tool::route_with_role(None, &json!({ "action": "rebase" }), Some(role)).unwrap_err();
        assert!(err.contains("recursive delegation is disabled"), "{role}: {err}");
    }
}
#[test]
fn multi_repo_rebase_refusal_is_explicit_and_does_not_mutate_state() {
    use crate::pair::store;
    use crate::pair::types::{PairStateFile, PairSubSpec};
    use crate::worktree::multi_repo::candidate::{MultiRepoCandidate, MultiRepoCandidateRepo};

    let repo = |name: &str, commit: &str| MultiRepoCandidateRepo {
        logical_name: name.into(),
        origin_root: PathBuf::from(format!("/tmp/{name}")),
        relative_path: name.into(),
        base_commit: "a".repeat(40),
        commit: commit.into(),
        tree: "b".repeat(40),
        target_branch: "main".into(),
        branch: format!("herdr2/task/dp_multi_rb/{name}"),
        changed_files: Vec::new(),
    };
    let candidate = crate::worktree::Candidate {
        provider_repos: Default::default(),
        multi_repo: Some(MultiRepoCandidate {
            workspace_root: PathBuf::from("/tmp/ws"),
            session_tag: "t1".into(),
            task_id: "dp_multi_rb".into(),
            repos: vec![repo("A1", &"1".repeat(40)), repo("group/A2", &"2".repeat(40))],
        }),
        base_commit: "c".repeat(64),
        snapshot_parent: None,
        commit: "d".repeat(64),
        tree: "e".repeat(64),
        target_branch: "herdr2/multi-repo".into(),
        branch: None,
        changed_files: Vec::new(),
    };
    let root = crate::test_tmp().join(format!("h2-pair-rebase-multi-{}", crate::platform::random_hex()));
    let paths = crate::paths::Paths {
        socket: root.join("core.sock"),
        holder_socket: root.join("holder.sock"),
        state: root.clone(),
        config: root.join("config.toml"),
    };
    paths.create_dirs().unwrap();
    let mut binding: PairBinding = serde_json::from_value(json!({
        "mainAddr": "t1",
        "cwd": "/tmp/ws",
        "spec": PairSubSpec::with_agent("fake"),
        "boundMs": 1,
        "updatedMs": 1
    }))
    .unwrap();
    binding.active_worktree = Some("/tmp/ws/pair/worktrees/tasks/t1/dp_multi_rb".into());
    binding.history.push(PairDispatchRecord {
        id: "dp_multi_rb".into(),
        task_id: Some("dp_multi_rb".into()),
        worktree: Some("/tmp/ws/pair/worktrees/tasks/t1/dp_multi_rb".into()),
        status: "pending".into(),
        delivery: Some("commits".into()),
        candidate: Some(candidate.clone()),
        ..Default::default()
    });
    let mut state = PairStateFile::default();
    state.bindings.insert("t1".into(), binding.clone());
    let state_path = store::state_path_from_state_dir(&paths.state);
    std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
    store::save_state(&state_path, &state).unwrap();
    let runtime = PairRuntime::open(&paths).unwrap();
    let before = binding.clone();
    let error = resolve_rebase_record(&runtime, "t1", Some("dp_multi_rb")).unwrap_err();
    assert_eq!(error.kind, "invalid_state");
    assert!(error.message.contains("multi-repository"), "{}", error.message);
    assert!(error.hint.contains("Nothing was changed"), "{}", error.hint);
    assert!(error.hint.contains("A1") && error.hint.contains("group/A2"), "{}", error.hint);
    let inner = runtime.inner.lock().unwrap();
    assert_eq!(inner.state.bindings["t1"], before, "refused rebase must not mutate binding state");
    drop(inner);
    let _ = std::fs::remove_dir_all(root);
}
