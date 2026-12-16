//! Regression tests for the shared worktree candidate API. All tests use real, fully isolated
//! temporary Git repositories (no live sessions, no shared state).

use super::*;
use std::path::Path;
use std::process::Command;

fn git_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> String {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "git {:?} in {} failed: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_env(dir, args, &[])
}

fn git_bytes(dir: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(
        out.status.success(),
        "git {:?} in {} failed: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn init_repo(name: &str) -> PathBuf {
    let root = crate::test_tmp().join(format!("h2-wtree-{name}-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    root
}

fn write(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
}

fn commit_all(dir: &Path, msg: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

/// Raw porcelain output (the shared `git` helper trims, which would eat the leading space of
/// the first ` M` line).
fn status_codes(dir: &Path) -> String {
    let out = Command::new("git").args(["status", "--porcelain=v1", "-uall"]).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git status failed in {}", dir.display());
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// Builds an owner repo with a base commit and a detached worker worktree on top of it.
/// Returns (owner_root, base_commit, worktree).
/// Worktree parents live OUTSIDE the owner repo (as the daemon arranges), so worker files never
/// pollute the owner's status or `add -A`.
fn worktree_parent(name: &str) -> PathBuf {
    crate::test_tmp().join(format!("h2-wtree-parent-{name}-{}", crate::platform::random_hex()))
}

fn fixture(name: &str) -> (PathBuf, String, OwnedWorktree) {
    let owner = init_repo(name);
    write(&owner.join("a.txt"), b"base a\n");
    write(&owner.join("del.txt"), b"to be deleted\n");
    write(&owner.join("mode.sh"), b"#!/bin/sh\necho hi\n");
    write(&owner.join("keep.txt"), b"untouched\n");
    let base = commit_all(&owner, "base");
    let wt = create_detached_worktree(&owner, &worktree_parent(name)).unwrap();
    (owner, base, wt)
}

#[test]
fn normalize_owner_resolves_root_subdir_head_and_branch() {
    let owner = init_repo("normalize");
    write(&owner.join("a.txt"), b"x\n");
    commit_all(&owner, "c1");
    std::fs::create_dir_all(owner.join("sub/deep")).unwrap();
    let norm = normalize_owner(&owner.join("sub/deep")).unwrap();
    assert_eq!(norm.repo_root, owner.canonicalize().unwrap());
    assert_eq!(norm.subdir, "sub/deep");
    assert_eq!(norm.head, git(&owner, &["rev-parse", "HEAD"]));
    assert_eq!(norm.branch.as_deref(), Some("main"));
    assert!(normalize_owner(&owner.join("nope")).is_err());
}

#[test]
fn create_detached_worktree_contains_head_only_not_dirty_owner_edits() {
    let name = "detached";
    let owner = init_repo(name);
    write(&owner.join("a.txt"), b"committed\n");
    let base = commit_all(&owner, "base");
    // Dirty owner state after the commit: modified tracked file + untracked file.
    write(&owner.join("a.txt"), b"dirty local edit\n");
    write(&owner.join("untracked.txt"), b"local only\n");
    let wt = create_detached_worktree(&owner, &worktree_parent(name)).unwrap();
    assert_eq!(wt.base_commit, base);
    assert!(wt.dir.is_dir());
    assert_eq!(std::fs::read(wt.dir.join("a.txt")).unwrap(), b"committed\n");
    assert!(!wt.dir.join("untracked.txt").exists());
    assert_eq!(git(&wt.dir, &["rev-parse", "HEAD"]), base);
}

#[test]
fn pin_candidate_returns_none_without_changes() {
    let (owner, base, wt) = fixture("pin-none");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap();
    assert!(cand.is_none());
    drop(cand);
    let _ = owner;
}

#[test]
fn pin_candidate_captures_add_modify_delete_mode_and_binary() {
    let (_owner, base, wt) = fixture("pin-full");
    write(&wt.dir.join("a.txt"), b"modified a\n");
    write(&wt.dir.join("b.bin"), &[0u8, 1, 2, 0, 255, 254]);
    std::fs::remove_file(wt.dir.join("del.txt")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(wt.dir.join("mode.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().expect("candidate expected");
    assert_eq!(cand.base_commit, base);
    let paths: Vec<(String, FileChange)> = cand.changed_files.iter().map(|f| (f.path.clone(), f.change)).collect();
    assert!(paths.contains(&("a.txt".into(), FileChange::Modified)));
    assert!(paths.contains(&("b.bin".into(), FileChange::Added)));
    assert!(paths.contains(&("del.txt".into(), FileChange::Deleted)));
    // Exactly one parent, the base.
    assert_eq!(git(&wt.dir, &["rev-parse", &format!("{}^", cand.commit)]), base);
    assert_eq!(git(&wt.dir, &["rev-list", "--count", &format!("{base}..{}", cand.commit)]), "1");
    // Binary content survives verbatim.
    assert_eq!(
        git_bytes(&wt.dir, &["cat-file", "-p", &format!("{}:b.bin", cand.commit)]),
        vec![0u8, 1, 2, 0, 255, 254]
    );
    // Retained under the hidden ref.
    assert_eq!(git(&wt.dir, &["rev-parse", "--verify", &cand.ref_name()]), cand.commit);
    // Serializable public fields round-trip.
    let json = serde_json::to_string(&cand).unwrap();
    let back: Candidate = serde_json::from_str(&json).unwrap();
    assert_eq!(back, cand);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(wt.dir.join("mode.sh")).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111);
    }
}

#[test]
fn pin_candidate_excludes_ephemeral_caches_and_reports_policy() {
    let (_owner, base, wt) = fixture("pin-cache");
    write(&wt.dir.join("src/new.txt"), b"real\n");
    write(&wt.dir.join("__pycache__/mod.pyc"), b"cache\n");
    write(&wt.dir.join("sub/.pytest_cache/v.txt"), b"cache\n");
    write(&wt.dir.join("sub/x.pyo"), b"cache\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().expect("candidate expected");
    let paths: Vec<String> = cand.changed_files.iter().map(|f| f.path.clone()).collect();
    assert_eq!(paths, vec!["src/new.txt".to_string()]);
    let drift = check_drift(&wt.dir, &cand).unwrap();
    assert!(!drift.drifted);
    assert!(drift.cache_excluded.iter().any(|p| p.contains("__pycache__/mod.pyc")));
    assert!(drift.cache_excluded.iter().any(|p| p.contains(".pytest_cache/v.txt")));
    assert!(drift.cache_excluded.iter().any(|p| p == "sub/x.pyo"));
}

#[test]
fn check_drift_reports_live_changes_relative_to_pin() {
    let (_owner, base, wt) = fixture("drift");
    write(&wt.dir.join("a.txt"), b"pinned edit\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    let clean = check_drift(&wt.dir, &cand).unwrap();
    assert!(!clean.drifted);
    assert_eq!(clean.modified, vec!["a.txt".to_string()]);
    // Live tree moves on after the pin.
    write(&wt.dir.join("a.txt"), b"pinned edit then more\n");
    write(&wt.dir.join("late.txt"), b"appeared after pin\n");
    std::fs::remove_file(wt.dir.join("keep.txt")).unwrap();
    let drift = check_drift(&wt.dir, &cand).unwrap();
    assert!(drift.drifted);
    assert_eq!(drift.modified, vec!["a.txt".to_string()]);
    assert_eq!(drift.added, vec!["late.txt".to_string()]);
    assert_eq!(drift.deleted, vec!["keep.txt".to_string()]);
}

#[test]
fn diff_stat_and_patch_cover_base_for_review() {
    let (_owner, base, wt) = fixture("diff");
    write(&wt.dir.join("a.txt"), b"base a\nnew line for review\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    let stat = diff_stat(&wt.dir, &cand).unwrap();
    assert!(stat.contains("a.txt"), "stat missing file: {stat}");
    let patch = diff_patch(&wt.dir, &cand, &[]).unwrap();
    assert!(patch.contains("+++ b/a.txt"), "patch missing header: {patch}");
    assert!(patch.contains("+new line for review"), "patch missing addition: {patch}");
    let scoped = diff_patch(&wt.dir, &cand, &["other.txt"]).unwrap();
    assert!(!scoped.contains("a.txt"));
}

#[test]
fn merge_preserves_unrelated_dirty_staged_and_untracked_owner_work() {
    let (owner, base, wt) = fixture("merge-clean");
    // Candidate changes a.txt only.
    write(&wt.dir.join("a.txt"), b"candidate a\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    // Unrelated owner work: staged new file, unstaged tracked edit, untracked file.
    write(&owner.join("staged_new.txt"), b"staged\n");
    git(&owner, &["add", "staged_new.txt"]);
    write(&owner.join("keep.txt"), b"untouched locally edited\n");
    write(&owner.join("fresh_untracked.txt"), b"untracked\n");
    // Owner path may point into a sub-directory of the repo.
    std::fs::create_dir_all(owner.join("sub")).unwrap();
    let outcome = merge_candidate(&owner.join("sub"), &cand).unwrap();
    let MergeOutcome::Merged { landed_commit, target_branch } = outcome else {
        panic!("expected merge, got {outcome:?}");
    };
    assert_eq!(landed_commit, cand.commit);
    assert_eq!(target_branch, "main");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), cand.commit);
    assert_eq!(std::fs::read(owner.join("a.txt")).unwrap(), b"candidate a\n");
    // Staged file stays staged and intact.
    assert_eq!(std::fs::read(owner.join("staged_new.txt")).unwrap(), b"staged\n");
    assert!(status_codes(&owner).lines().any(|l| l.starts_with("A ") && l.ends_with("staged_new.txt")));
    // Unstaged tracked edit preserved.
    assert_eq!(std::fs::read(owner.join("keep.txt")).unwrap(), b"untouched locally edited\n");
    assert!(status_codes(&owner).lines().any(|l| l.starts_with(" M ") && l.ends_with("keep.txt")));
    // Untracked file untouched (not staged, not deleted).
    assert_eq!(std::fs::read(owner.join("fresh_untracked.txt")).unwrap(), b"untracked\n");
    assert!(status_codes(&owner).lines().any(|l| l.starts_with("?? ") && l.ends_with("fresh_untracked.txt")));
}

#[test]
fn merge_refuses_overlapping_dirty_owner_paths_without_mutation() {
    let (owner, base, wt) = fixture("merge-overlap");
    write(&wt.dir.join("a.txt"), b"candidate a\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    // Owner has an unstaged edit on exactly the candidate path.
    write(&owner.join("a.txt"), b"local conflicting edit\n");
    let outcome = merge_candidate(&owner, &cand).unwrap();
    let MergeOutcome::ManualRequired { reason, files } = outcome else {
        panic!("expected manual required, got {outcome:?}");
    };
    assert_eq!(files, vec!["a.txt".to_string()]);
    assert!(reason.contains("a.txt"), "reason not actionable: {reason}");
    // Nothing mutated.
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), base);
    assert_eq!(std::fs::read(owner.join("a.txt")).unwrap(), b"local conflicting edit\n");
    // Overlapping untracked additions are refused too.
    std::fs::write(owner.join("staged_new.txt"), b"x\n").unwrap();
    git(&owner, &["add", "staged_new.txt"]);
    write(&wt.dir.join("staged_new.txt"), b"also from candidate\n");
    let cand2 = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    let outcome2 = merge_candidate(&owner, &cand2).unwrap();
    assert!(matches!(outcome2, MergeOutcome::ManualRequired { .. }), "got {outcome2:?}");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), base);
}

#[test]
fn merge_refuses_stale_base_and_moved_target_without_mutation() {
    let (owner, base, wt) = fixture("merge-stale");
    write(&wt.dir.join("a.txt"), b"candidate a\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    // Owner moves forward.
    write(&owner.join("keep.txt"), b"owner moved on\n");
    let moved = commit_all(&owner, "owner advance");
    let outcome = merge_candidate(&owner, &cand).unwrap();
    let MergeOutcome::ManualRequired { reason, files } = outcome else {
        panic!("expected manual required, got {outcome:?}");
    };
    assert!(files.is_empty());
    assert!(reason.contains("stale") || reason.contains("moved"), "reason: {reason}");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), moved);
    // Candidate identity is validated too: a doctored candidate is rejected.
    let mut fake = cand.clone();
    fake.commit = moved.clone();
    fake.tree = git(&owner, &["rev-parse", &format!("{moved}^{{tree}}")]);
    let outcome2 = merge_candidate(&owner, &fake).unwrap();
    assert!(matches!(outcome2, MergeOutcome::ManualRequired { .. }), "got {outcome2:?}");
}

#[test]
fn record_manual_merge_validates_reachability_and_marks_exactness() {
    let (owner, base, wt) = fixture("manual");
    write(&wt.dir.join("a.txt"), b"candidate a\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();

    // Mixed case: user lands a manual commit with different content since base.
    write(&owner.join("a.txt"), b"hand merged differently\n");
    write(&owner.join("hand.txt"), b"manual\n");
    let hand = commit_all(&owner, "hand merge");
    let rec = record_manual_merge(&owner, &base, "main", &hand, Some(&cand)).unwrap();
    assert!(rec.manual);
    assert!(!rec.auto_revert_safe);
    assert_eq!(rec.landed_commit, hand);

    // Refusals: not new since base, and not reachable on the target branch.
    assert!(record_manual_merge(&owner, &base, "main", &base, None).is_err());
    git(&owner, &["checkout", "-b", "side"]);
    write(&owner.join("side.txt"), b"side\n");
    let side = commit_all(&owner, "side commit");
    git(&owner, &["checkout", "main"]);
    assert!(record_manual_merge(&owner, &base, "main", &side, None).is_err());
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), hand);

    // Exact case: user fast-forwards to the candidate themselves, then registers it.
    let owner2 = init_repo("manual-exact");
    write(&owner2.join("a.txt"), b"base a\n");
    let base2 = commit_all(&owner2, "base");
    let wt2 = create_detached_worktree(&owner2, &worktree_parent("manual-exact")).unwrap();
    write(&wt2.dir.join("a.txt"), b"candidate a\n");
    let cand2 = pin_candidate(&wt2.dir, &base2, "main").unwrap().unwrap();
    git(&owner2, &["merge", "--ff-only", &cand2.commit]);
    let rec2 = record_manual_merge(&owner2, &base2, "main", &cand2.commit, Some(&cand2)).unwrap();
    assert!(!rec2.manual);
    assert!(rec2.auto_revert_safe);
    // No candidate supplied => always manual.
    let rec3 = record_manual_merge(&owner2, &base2, "main", &cand2.commit, None).unwrap();
    assert!(rec3.manual);
    assert!(!rec3.auto_revert_safe);
}

#[test]
fn revert_landed_only_for_safe_isolated_records_and_fails_closed() {
    let (owner, base, wt) = fixture("revert");
    write(&wt.dir.join("a.txt"), b"candidate a\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    let outcome = merge_candidate(&owner, &cand).unwrap();
    assert!(matches!(outcome, MergeOutcome::Merged { .. }), "got {outcome:?}");

    // Dirty tracked file (even unrelated) fails closed.
    write(&owner.join("keep.txt"), b"dirtied\n");
    let rec = record_manual_merge(&owner, &base, "main", &cand.commit, Some(&cand)).unwrap();
    let err = revert_landed(&owner, &rec).unwrap_err();
    assert!(err.contains("tracked changes"), "err: {err}");
    // Restore cleanliness.
    git(&owner, &["checkout", "--", "keep.txt"]);

    // Manual record refuses auto revert outright.
    let mut manual_rec = rec.clone();
    manual_rec.auto_revert_safe = false;
    manual_rec.manual = true;
    let err = revert_landed(&owner, &manual_rec).unwrap_err();
    assert!(err.contains("manually"), "err: {err}");

    // HEAD moved past the landed commit with changes to the same file refuses (conflict).
    write(&owner.join("a.txt"), b"later touching same file\n");
    commit_all(&owner, "later same-file");
    let err = revert_landed(&owner, &rec).unwrap_err();
    assert!(err.contains("later commits"), "err: {err}");
    git(&owner, &["reset", "--hard", &cand.commit]);

    // Safe case: revert restores base content via a new commit.
    let revert_commit = revert_landed(&owner, &rec).unwrap();
    assert_ne!(revert_commit, cand.commit);
    assert_ne!(revert_commit, base);
    assert_eq!(std::fs::read(owner.join("a.txt")).unwrap(), b"base a\n");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), revert_commit);
}

#[test]
fn revert_allows_later_unrelated_commits_and_refuses_branch_switch() {
    let (owner, base, wt) = fixture("revert-later");
    write(&wt.dir.join("a.txt"), b"candidate a\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    let merged = merge_candidate(&owner, &cand).unwrap();
    assert!(matches!(merged, MergeOutcome::Merged { .. }), "got {merged:?}");
    let rec = record_manual_merge(&owner, &base, "main", &cand.commit, Some(&cand)).unwrap();
    assert!(rec.auto_revert_safe);

    // Later unrelated commits are allowed: ancestry + per-path conflict precheck decide.
    write(&owner.join("keep.txt"), b"later unrelated work\n");
    commit_all(&owner, "later unrelated");
    let revert_commit = revert_landed(&owner, &rec).unwrap();
    assert_eq!(std::fs::read(owner.join("a.txt")).unwrap(), b"base a\n");
    assert_eq!(std::fs::read(owner.join("keep.txt")).unwrap(), b"later unrelated work\n");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), revert_commit);

    // A same-SHA switch to another branch is refused on merge and revert alike.
    let (owner2, base2, wt2) = fixture("branch-switch");
    write(&wt2.dir.join("a.txt"), b"candidate a\n");
    let cand2 = pin_candidate(&wt2.dir, &base2, "main").unwrap().unwrap();
    git(&owner2, &["checkout", "-b", "other"]);
    let outcome = merge_candidate(&owner2, &cand2).unwrap();
    let MergeOutcome::ManualRequired { reason, .. } = &outcome else {
        panic!("expected manual required, got {outcome:?}");
    };
    assert!(reason.contains("checked-out branch"), "reason: {reason}");
    assert_eq!(git(&owner2, &["rev-parse", "HEAD"]), base2);
    assert_eq!(git(&owner2, &["rev-parse", "--verify", "refs/heads/main"]), base2);
    assert_eq!(git(&owner2, &["rev-parse", "--verify", "refs/heads/other"]), base2);
    // Back on the target branch the same candidate merges.
    git(&owner2, &["checkout", "main"]);
    assert!(matches!(merge_candidate(&owner2, &cand2).unwrap(), MergeOutcome::Merged { .. }));
    let rec2 = record_manual_merge(&owner2, &base2, "main", &cand2.commit, Some(&cand2)).unwrap();
    git(&owner2, &["checkout", "-b", "side2"]);
    let err = revert_landed(&owner2, &rec2).unwrap_err();
    assert!(err.contains("checked-out branch"), "err: {err}");
}

#[test]
fn merge_guard_serializes_per_repository_across_worktrees() {
    let name = "lock";
    let owner = init_repo(name);
    write(&owner.join("a.txt"), b"x\n");
    commit_all(&owner, "base");
    let wt = create_detached_worktree(&owner, &worktree_parent(name)).unwrap();
    let other = init_repo("lock-other");
    write(&other.join("a.txt"), b"x\n");
    commit_all(&other, "base");

    // Locked via the worktree path (same Git common dir as the owner checkout).
    let guard = RepoMergeGuard::acquire(&wt.dir).unwrap();
    assert!(RepoMergeGuard::try_acquire(&owner).is_err(), "owner checkout must share the lock");
    assert!(RepoMergeGuard::try_acquire(&wt.dir).is_err(), "worktree must share the lock");
    // A different repository is independent.
    let other_guard = RepoMergeGuard::try_acquire(&other).unwrap();
    drop(other_guard);
    drop(guard);
    // Released after drop.
    let again = RepoMergeGuard::try_acquire(&owner).unwrap();
    drop(again);
}

#[test]
fn discard_drops_owned_worktree_and_refs_and_refuses_foreign_paths() {
    let (owner, base, wt) = fixture("discard");
    write(&wt.dir.join("a.txt"), b"candidate a\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    assert_eq!(git(&owner, &["rev-parse", "--verify", &cand.ref_name()]), cand.commit);
    discard(&owner, &wt, Some(&cand)).unwrap();
    assert!(!wt.dir.exists());
    assert!(!git(&owner, &["worktree", "list", "--porcelain"]).contains(wt.dir.to_string_lossy().as_ref()));
    assert!(
        Command::new("git")
            .args(["rev-parse", "--verify", &cand.ref_name()])
            .current_dir(&owner)
            .output()
            .unwrap()
            .status
            .success()
            == false
    );
    // Arbitrary paths are refused; the main worktree is refused; and a registered worktree
    // that lacks our ownership marker (foreign) is refused too.
    assert!(discard_owned_worktree(&owner, &owner).is_err());
    let foreign = init_repo("discard-foreign");
    write(&foreign.join("x.txt"), b"x\n");
    commit_all(&foreign, "base");
    assert!(discard_owned_worktree(&owner, &foreign).is_err());
    let foreign_wt = crate::test_tmp().join(format!("h2-wtree-foreign-{}", crate::platform::random_hex()));
    git(&owner, &["worktree", "add", "--detach", &foreign_wt.to_string_lossy(), &base]);
    assert!(foreign_wt.is_dir());
    assert!(discard_owned_worktree(&owner, &foreign_wt).is_err());
    assert!(foreign_wt.is_dir(), "foreign worktree must survive");
    git(&owner, &["worktree", "remove", "--force", &foreign_wt.to_string_lossy()]);
}

#[test]
fn in_progress_operations_are_refused_and_never_aborted() {
    let (owner, base, wt) = fixture("inprogress");
    write(&wt.dir.join("a.txt"), b"candidate a\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    // Simulate a preexisting operation owned by someone else.
    let git_dir = git(&owner, &["rev-parse", "--absolute-git-dir"]);
    let merge_head = Path::new(&git_dir).join("MERGE_HEAD");
    std::fs::write(&merge_head, format!("{base}\n")).unwrap();
    let outcome = merge_candidate(&owner, &cand).unwrap();
    let MergeOutcome::ManualRequired { reason, .. } = &outcome else {
        panic!("expected manual required, got {outcome:?}");
    };
    assert!(reason.contains("already in progress"), "reason: {reason}");
    let rec = LandedRecord {
        base_commit: base.clone(),
        landed_commit: cand.commit.clone(),
        target_branch: "main".to_string(),
        manual: false,
        auto_revert_safe: true,
        candidate: Some(cand.clone()),
        worktree_applied: false,
    };
    let err = revert_landed(&owner, &rec).unwrap_err();
    assert!(err.contains("already in progress"), "err: {err}");
    // The preexisting operation marker survives every refused attempt.
    assert!(merge_head.exists(), "preexisting MERGE_HEAD must not be aborted");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), base);
    std::fs::remove_file(&merge_head).unwrap();
    assert!(matches!(merge_candidate(&owner, &cand).unwrap(), MergeOutcome::Merged { .. }));
}

#[test]
fn guarded_merge_variant_uses_the_callers_held_lock() {
    let (owner, base, wt) = fixture("guarded");
    write(&wt.dir.join("a.txt"), b"candidate a\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    // Hold the repository lock up front (as Drove does across cancellation waits) and run the
    // guarded variant: it must proceed without reacquiring (a reacquire would self-deadlock).
    let guard = RepoMergeGuard::acquire(&owner).unwrap();
    assert!(RepoMergeGuard::try_acquire(&owner).is_err());
    let outcome = merge_candidate_guarded(&owner, &cand, &guard).unwrap();
    assert!(matches!(outcome, MergeOutcome::Merged { .. }), "got {outcome:?}");
    drop(guard);
    assert!(RepoMergeGuard::try_acquire(&owner).is_ok());
}

#[test]
fn merge_serializes_concurrent_candidates_on_same_repository() {
    let (owner, base, wt_a) = fixture("race-a");
    let wt_b = create_detached_worktree(&owner, &worktree_parent("race-b")).unwrap();
    write(&wt_a.dir.join("a.txt"), b"from worker a\n");
    write(&wt_b.dir.join("keep.txt"), b"from worker b\n");
    let cand_a = pin_candidate(&wt_a.dir, &base, "main").unwrap().unwrap();
    let cand_b = pin_candidate(&wt_b.dir, &base, "main").unwrap().unwrap();

    let merged = merge_candidate(&owner, &cand_a).unwrap();
    assert!(matches!(merged, MergeOutcome::Merged { .. }), "got {merged:?}");
    // Second candidate is now stale against the moved HEAD: manual integration required.
    let second = merge_candidate(&owner, &cand_b).unwrap();
    assert!(matches!(second, MergeOutcome::ManualRequired { .. }), "got {second:?}");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), cand_a.commit);
}

#[test]
fn two_parent_and_no_ff_commits_are_never_exactly_integrated() {
    let (owner, base, wt) = fixture("twoparent");
    write(&wt.dir.join("a.txt"), b"candidate a\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();

    // Build a real --no-ff merge commit whose FIRST parent is the base and whose tree differs.
    git(&owner, &["checkout", "-b", "side"]);
    write(&owner.join("side.txt"), b"side\n");
    let side = commit_all(&owner, "side");
    git(&owner, &["checkout", "main"]);
    git(&owner, &["merge", "--no-ff", "--no-edit", &side]);
    let merge_commit = git(&owner, &["rev-parse", "HEAD"]);
    assert_eq!(git(&owner, &["rev-list", "--parents", "-n", "1", &merge_commit]).split_whitespace().count(), 3);
    git(&owner, &["reset", "--hard", &base]);

    // Doctored candidate claims the two-parent merge commit; the identity check must refuse.
    let mut doctored = cand.clone();
    doctored.commit = merge_commit.clone();
    doctored.tree = git(&owner, &["rev-parse", &format!("{merge_commit}^{{tree}}")]);
    let outcome = merge_candidate(&owner, &doctored).unwrap();
    let MergeOutcome::ManualRequired { reason, .. } = &outcome else {
        panic!("expected manual required, got {outcome:?}");
    };
    assert!(reason.contains("parents"), "reason: {reason}");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), base);

    // A genuine --no-ff landing of the candidate registers as manual and never auto-reverts.
    git(&owner, &["merge", "--no-ff", "--no-edit", &cand.commit]);
    let no_ff = git(&owner, &["rev-parse", "HEAD"]);
    assert_eq!(git(&owner, &["rev-list", "--parents", "-n", "1", &no_ff]).split_whitespace().count(), 3);
    let rec = record_manual_merge(&owner, &base, "main", &no_ff, Some(&cand)).unwrap();
    assert!(rec.manual);
    assert!(!rec.auto_revert_safe);
    let err = revert_landed(&owner, &rec).unwrap_err();
    assert!(err.contains("manually"), "err: {err}");
}

#[test]
fn revert_refuses_to_restore_over_ignored_and_colliding_paths() {
    // Landed commit deletes del.txt; the user later parks an ignored artifact at that path.
    let (owner, base, wt) = fixture("ignored");
    std::fs::remove_file(wt.dir.join("del.txt")).unwrap();
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    assert!(matches!(merge_candidate(&owner, &cand).unwrap(), MergeOutcome::Merged { .. }));
    assert!(!owner.join("del.txt").exists());
    let rec = record_manual_merge(&owner, &base, "main", &cand.commit, Some(&cand)).unwrap();
    assert!(rec.auto_revert_safe);
    write(&owner.join(".git/info/exclude"), b"del.txt\n");
    write(&owner.join("del.txt"), b"user artifact\n");
    let err = revert_landed(&owner, &rec).unwrap_err();
    assert!(err.contains("del.txt") && err.contains("overwritten"), "err: {err}");
    assert_eq!(std::fs::read(owner.join("del.txt")).unwrap(), b"user artifact\n");
    // Moving the artifact aside unblocks the revert, which restores the base content.
    std::fs::remove_file(owner.join("del.txt")).unwrap();
    revert_landed(&owner, &rec).unwrap();
    assert_eq!(std::fs::read(owner.join("del.txt")).unwrap(), b"to be deleted\n");

    // Path prefix collision: landed deletes sub/file.txt; a local file now occupies `sub`.
    let owner3 = init_repo("ancestor");
    write(&owner3.join("sub/file.txt"), b"tracked\n");
    let base3 = commit_all(&owner3, "base");
    let wt3 = create_detached_worktree(&owner3, &worktree_parent("ancestor")).unwrap();
    std::fs::remove_file(wt3.dir.join("sub/file.txt")).unwrap();
    let cand3 = pin_candidate(&wt3.dir, &base3, "main").unwrap().unwrap();
    assert!(matches!(merge_candidate(&owner3, &cand3).unwrap(), MergeOutcome::Merged { .. }));
    write(&owner3.join(".git/info/exclude"), b"sub\n");
    write(&owner3.join("sub"), b"artifact file blocking the directory\n");
    let rec3 = record_manual_merge(&owner3, &base3, "main", &cand3.commit, Some(&cand3)).unwrap();
    let err = revert_landed(&owner3, &rec3).unwrap_err();
    assert!(err.contains("sub/file.txt") && err.contains("parent path"), "err: {err}");
    assert_eq!(std::fs::read(owner3.join("sub")).unwrap(), b"artifact file blocking the directory\n");
}

#[test]
fn merge_overlap_comes_from_authoritative_diff_and_preserves_whitespace() {
    let (owner, base, wt) = fixture("whitespace");
    write(&wt.dir.join("a b.txt"), b"candidate spaced\n");
    write(&wt.dir.join(" lead.txt"), b"candidate leading space\n");
    let mut cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    // Path whitespace survives the pin itself.
    let mut declared: Vec<String> = cand.changed_files.iter().map(|f| f.path.clone()).collect();
    declared.sort();
    assert_eq!(declared, vec![" lead.txt".to_string(), "a b.txt".to_string()]);
    // A doctored advisory list claims nothing changed; the owner dirties both paths.
    cand.changed_files = Vec::new();
    write(&owner.join("a b.txt"), b"local spaced\n");
    write(&owner.join(" lead.txt"), b"local leading\n");
    let outcome = merge_candidate(&owner, &cand).unwrap();
    let MergeOutcome::ManualRequired { reason, files } = outcome else {
        panic!("expected manual required, got {outcome:?}");
    };
    // The overlap is derived from Git's own diff of the validated commits, with exact paths.
    assert_eq!(files, vec![" lead.txt".to_string(), "a b.txt".to_string()]);
    assert!(reason.contains("a b.txt"), "reason: {reason}");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), base);
    assert_eq!(std::fs::read(owner.join("a b.txt")).unwrap(), b"local spaced\n");
}

#[test]
fn deserialized_candidates_are_validated_before_git_use() {
    let (_owner, base, wt) = fixture("validate");
    write(&wt.dir.join("a.txt"), b"x\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    let mut bad = cand.clone();
    bad.commit = "--upload-pack=evil".to_string();
    assert!(check_drift(&wt.dir, &bad).is_err());
    assert!(diff_stat(&wt.dir, &bad).is_err());
    assert!(diff_patch(&wt.dir, &bad, &[]).is_err());
    assert!(drop_candidate_ref(&wt.dir, &bad).is_err());
    let mut bad_branch = cand.clone();
    bad_branch.target_branch = "-Global".to_string();
    assert!(check_drift(&wt.dir, &bad_branch).is_err());
    assert!(diff_stat(&wt.dir, &bad_branch).is_err());
    // The pristine candidate still works and the ref check is scoped to the candidate itself.
    assert!(check_drift(&wt.dir, &cand).is_ok());
    assert!(diff_stat(&wt.dir, &cand).is_ok());
}

#[test]
fn guarded_merge_rejects_guard_held_for_another_repository() {
    let (owner, base, wt) = fixture("guardmatch");
    write(&wt.dir.join("a.txt"), b"x\n");
    let cand = pin_candidate(&wt.dir, &base, "main").unwrap().unwrap();
    let other = init_repo("guardmatch-other");
    write(&other.join("x.txt"), b"x\n");
    commit_all(&other, "base");
    let foreign = RepoMergeGuard::acquire(&other).unwrap();
    let err = merge_candidate_guarded(&owner, &cand, &foreign).unwrap_err();
    assert!(err.contains("held merge guard locks"), "err: {err}");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), base);
    drop(foreign);
    // A guard held for the right repository still works without reacquiring.
    let own = RepoMergeGuard::acquire(&owner).unwrap();
    assert!(matches!(merge_candidate_guarded(&owner, &cand, &own).unwrap(), MergeOutcome::Merged { .. }));
}

#[test]
fn live_diff_filters_before_truncation_and_keeps_staging_intact() {
    use crate::pair::patch_file::MAX_SAVED_PATCH_BYTES;
    let (owner, base, wt) = fixture("live-path");
    let dir = &wt.dir;
    write(&dir.join("a.txt"), &vec![b'x'; MAX_SAVED_PATCH_BYTES + 1]);
    git(dir, &["add", "a.txt"]);
    write(&dir.join("keep.txt"), b"unstaged\n");
    std::fs::remove_file(dir.join("del.txt")).unwrap();
    write(&dir.join("z[1].txt"), b"tail\n");
    write(&dir.join("z1.txt"), b"other\n");
    write(&dir.join("__pycache__/ignored.pyc"), b"cache");
    let staged = git_bytes(dir, &["ls-files", "-s", "-z"]);
    let all = live_diff(&owner, dir, &base, None).unwrap();
    assert!(all.truncated && all.patch.len() <= MAX_SAVED_PATCH_BYTES);
    assert_eq!(all.files.len(), 5);
    assert!(all.files.iter().any(|f| f.path == "del.txt" && f.change == FileChange::Deleted));
    assert!(all.files.iter().any(|f| f.path == "keep.txt" && f.change == FileChange::Modified));
    assert_eq!(git(dir, &["rev-parse", "HEAD"]), base);
    let one = live_diff(&owner, dir, &base, Some("z[1].txt")).unwrap();
    assert!(!one.truncated && one.patch.contains("+tail") && !one.patch.contains("+other"));
    assert_eq!(one.files.len(), 1);
    assert_eq!(git_bytes(dir, &["ls-files", "-s", "-z"]), staged);
    assert!(live_diff(&owner, &owner, &base, None).is_err());
    assert!(git(&owner, &["for-each-ref", "refs/herdr2/candidates/"]).is_empty());
    discard(&owner, &wt, None).unwrap();
    std::fs::remove_dir_all(owner).unwrap();
    std::fs::remove_dir(wt.dir.parent().unwrap()).unwrap();
}

// ---------------------------------------------------------------------------
// Task-branch (commit-mode) delivery
// ---------------------------------------------------------------------------

fn branch_fixture(name: &str) -> (PathBuf, String, OwnedWorktree, String) {
    let (owner, base, wt) = fixture(name);
    let branch = branch::open_task_branch(&wt.dir, &base, "dp_test1").unwrap();
    (owner, base, wt, branch)
}

#[test]
fn task_branch_pin_accepts_linear_chain_and_blocks_violations() {
    let (_owner, base, wt, branch) = branch_fixture("pin-branch");
    // Linear chain round 1.
    std::fs::remove_file(wt.dir.join("del.txt")).unwrap();
    write(&wt.dir.join("work.txt"), b"round1\n");
    commit_all(&wt.dir, "round1");
    let round1 =
        branch::pin_branch_candidate(&wt.dir, &base, "main", &branch, None, false).unwrap().expect("linear chain pins");
    assert_eq!(round1.branch.as_deref(), Some(branch.as_str()));
    assert_eq!(round1.commit, git(&wt.dir, &["rev-parse", "HEAD"]));
    assert!(round1.changed_files.iter().any(|f| f.path == "del.txt" && f.change == FileChange::Deleted));

    // Dirty delivery refused (never auto-committed by Core).
    write(&wt.dir.join("work.txt"), b"uncommitted\n");
    let err = branch::pin_branch_candidate(&wt.dir, &base, "main", &branch, Some(&round1.commit), false).unwrap_err();
    assert!(err.contains("dirty delivery"), "{err}");
    std::fs::write(wt.dir.join("work.txt"), b"round1\n").unwrap();

    // Leaving the task branch refused — even at the SAME commit.
    git(&wt.dir, &["checkout", "-q", "-b", "lookalike"]);
    let err = branch::pin_branch_candidate(&wt.dir, &base, "main", &branch, Some(&round1.commit), false).unwrap_err();
    assert!(err.contains("left the task branch"), "{err}");
    git(&wt.dir, &["checkout", "-q", &branch]);

    // Merge commits in the chain refused.
    git(&wt.dir, &["checkout", "-q", "-b", "side", &base]);
    write(&wt.dir.join("side.txt"), b"s\n");
    commit_all(&wt.dir, "side");
    git(&wt.dir, &["checkout", "-q", &branch]);
    git(&wt.dir, &["merge", "--no-ff", "-m", "merge in chain", "side"]);
    let err = branch::pin_branch_candidate(&wt.dir, &base, "main", &branch, Some(&round1.commit), false).unwrap_err();
    assert!(err.contains("merge commit"), "{err}");
    // Undo the merge: rewind to the pre-merge chain tip (prev stays an ancestor afterwards).
    git(&wt.dir, &["reset", "--hard", &round1.commit]);

    // Rewriting delivered history (reset to base + divergent commit) refused.
    git(&wt.dir, &["reset", "--hard", &base]);
    write(&wt.dir.join("z.txt"), b"z\n");
    commit_all(&wt.dir, "rewritten");
    let err = branch::pin_branch_candidate(&wt.dir, &base, "main", &branch, Some(&round1.commit), false).unwrap_err();
    assert!(err.contains("history was rewritten"), "{err}");

    // Resetting all the way back to the base after a delivery refused as well.
    git(&wt.dir, &["reset", "--hard", &base]);
    let err = branch::pin_branch_candidate(&wt.dir, &base, "main", &branch, Some(&round1.commit), false).unwrap_err();
    assert!(err.contains("reset back to the base"), "{err}");

    // Appending properly after restoring the chain pins a cumulative candidate.
    git(&wt.dir, &["reset", "--hard", &round1.commit]);
    write(&wt.dir.join("work2.txt"), b"round2\n");
    commit_all(&wt.dir, "round2");
    let round2 = branch::pin_branch_candidate(&wt.dir, &base, "main", &branch, Some(&round1.commit), false)
        .unwrap()
        .expect("appended round pins");
    assert!(round2.changed_files.iter().any(|f| f.path == "work2.txt"));
    assert!(round2.changed_files.iter().any(|f| f.path == "del.txt"));
    assert_eq!(round2.commit, git(&wt.dir, &["rev-parse", "HEAD"]));
}

#[test]
fn task_branch_chain_merges_ff_and_reverts_cumulatively_restoring_deletions() {
    let (owner, base, wt, branch) = branch_fixture("merge-branch");
    std::fs::remove_file(wt.dir.join("del.txt")).unwrap();
    write(&wt.dir.join("new.txt"), b"n1\n");
    commit_all(&wt.dir, "r1");
    write(&wt.dir.join("new2.txt"), b"n2\n");
    commit_all(&wt.dir, "r2");
    let cand = branch::pin_branch_candidate(&wt.dir, &base, "main", &branch, None, false).unwrap().expect("chain pins");

    // Even an UNRELATED dirty owner path blocks a task-branch integration.
    write(&owner.join("unrelated.txt"), b"local\n");
    match merge_candidate(&owner, &cand).unwrap() {
        MergeOutcome::ManualRequired { reason, .. } => assert!(reason.contains("fully clean"), "{reason}"),
        other => panic!("expected ManualRequired, got {other:?}"),
    }
    std::fs::remove_file(owner.join("unrelated.txt")).unwrap();

    let MergeOutcome::Merged { landed_commit, target_branch } = merge_candidate(&owner, &cand).unwrap() else {
        panic!("clean owner fast-forwards");
    };
    assert_eq!(landed_commit, cand.commit);
    assert_eq!(target_branch, "main");
    assert!(!owner.join("del.txt").exists());

    // Cumulative rollback restores the DELETED file and removes BOTH additions.
    let record = LandedRecord {
        base_commit: base.clone(),
        landed_commit: cand.commit.clone(),
        target_branch: "main".into(),
        manual: false,
        auto_revert_safe: true,
        candidate: Some(cand.clone()),
        worktree_applied: false,
    };
    let new_head = revert_landed(&owner, &record).unwrap();
    assert_ne!(new_head, cand.commit);
    assert!(owner.join("del.txt").exists(), "deleted file must be restored");
    assert!(!owner.join("new.txt").exists());
    assert!(!owner.join("new2.txt").exists());
    assert_eq!(git(&owner, &["status", "--porcelain"]), "", "owner stays clean after revert");
    let base_tree = git(&owner, &["rev-parse", &format!("{base}^{{tree}}")]);
    assert_eq!(git(&owner, &["rev-parse", "HEAD^{tree}"]), base_tree, "revert restores the base tree");
}

#[test]
fn switch_task_branch_requires_clean_sides_and_keeps_the_old_branch() {
    let (owner, base, wt, branch) = branch_fixture("switch-branch");
    std::fs::remove_file(wt.dir.join("del.txt")).unwrap();
    write(&wt.dir.join("work.txt"), b"r1\n");
    commit_all(&wt.dir, "r1");

    // A dirty task worktree refuses the switch — nothing is cleared by Core.
    write(&wt.dir.join("wip.txt"), b"wip\n");
    let err = branch::switch_task_branch(&owner, &wt.dir, &base, "dp_test2").unwrap_err();
    assert!(err.contains("uncommitted path"), "{err}");
    assert!(wt.dir.join("wip.txt").exists(), "refusal keeps the WIP in place");
    std::fs::remove_file(wt.dir.join("wip.txt")).unwrap();

    // A dirty owner refuses the switch.
    write(&owner.join("odirty.txt"), b"o\n");
    let err = branch::switch_task_branch(&owner, &wt.dir, &base, "dp_test2").unwrap_err();
    assert!(err.contains("dirty path"), "{err}");
    std::fs::remove_file(owner.join("odirty.txt")).unwrap();

    // Owner advances; the clean switch lands on a NEW branch at the new base, and the previous
    // task branch (unmerged work) is retained, never deleted.
    write(&owner.join("a.txt"), b"base a\nnext\n");
    let new_base = commit_all(&owner, "owner next");
    let b2 = branch::switch_task_branch(&owner, &wt.dir, &new_base, "dp_test2").unwrap();
    assert_eq!(b2, "herdr2/task/dp_test2");
    assert_eq!(git(&wt.dir, &["rev-parse", "HEAD"]), new_base);
    assert_eq!(git(&wt.dir, &["symbolic-ref", "--short", "HEAD"]), b2);
    assert!(wt.dir.join("del.txt").exists(), "switch restores the new baseline content");
    let old = git(&owner, &["rev-parse", "--verify", &format!("refs/heads/{branch}")]);
    assert_eq!(old, git(&wt.dir, &["rev-parse", &branch]), "old task branch is kept");
}

#[test]
fn verify_task_branch_delivery_rejects_moved_head_and_in_progress_ops() {
    let (_owner, base, wt, branch) = branch_fixture("verify-branch");
    write(&wt.dir.join("work.txt"), b"r1\n");
    commit_all(&wt.dir, "r1");
    let cand = branch::pin_branch_candidate(&wt.dir, &base, "main", &branch, None, false).unwrap().unwrap();

    // A same-content commit under a different SHA (cherry-picked twin) is rejected by identity.
    git(&wt.dir, &["checkout", "-q", "-b", "twin", &base]);
    git(&wt.dir, &["cherry-pick", &cand.commit]);
    let twin_head = git(&wt.dir, &["rev-parse", "HEAD"]);
    assert_eq!(git(&wt.dir, &["rev-parse", &format!("{twin_head}^{{tree}}")]), cand.tree, "twin has identical content");
    let err = branch::verify_task_branch_delivery(&wt.dir, &cand).unwrap_err();
    assert!(err.contains("left the task branch"), "{err}");
    git(&wt.dir, &["checkout", "-q", &branch]);
    branch::verify_task_branch_delivery(&wt.dir, &cand).unwrap();

    // An in-progress operation (MERGE_HEAD) in the task worktree blocks integration.
    let git_dir = git(&wt.dir, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(std::path::Path::new(&git_dir).join("MERGE_HEAD"), &cand.commit).unwrap();
    let err = branch::verify_task_branch_delivery(&wt.dir, &cand).unwrap_err();
    assert!(err.contains("MERGE_HEAD"), "{err}");
    std::fs::remove_file(std::path::Path::new(&git_dir).join("MERGE_HEAD")).unwrap();
    branch::verify_task_branch_delivery(&wt.dir, &cand).unwrap();

    // A moved branch HEAD (post-review commit with identical tree) is rejected.
    git(&wt.dir, &["commit", "--allow-empty", "-m", "post-review"]);
    let err = branch::verify_task_branch_delivery(&wt.dir, &cand).unwrap_err();
    assert!(err.contains("moved to"), "{err}");
}

#[test]
fn merged_task_branch_tip_is_not_a_unique_head_for_read_only_refresh() {
    let (owner, base, wt, branch) = branch_fixture("landed-tip");
    std::fs::remove_file(wt.dir.join("del.txt")).unwrap();
    write(&wt.dir.join("work.txt"), b"r1\n");
    commit_all(&wt.dir, "r1");
    let cand = branch::pin_branch_candidate(&wt.dir, &base, "main", &branch, None, false).unwrap().unwrap();
    let MergeOutcome::Merged { landed_commit, .. } = merge_candidate(&owner, &cand).unwrap() else {
        panic!("merge");
    };
    let _ = landed_commit;
    // Like a real read-only exploration after a merge: detach the settled task branch in place
    // first, then the legacy refresh must accept the merged tip instead of refusing with
    // unique_head_commit.
    assert!(branch::detach_readonly(&wt.dir).unwrap());
    let (notice, _ref) = refresh_owned_worktree_keep_ignored(
        &owner,
        &wt.dir,
        &base,
        &git(&owner, &["rev-parse", "HEAD"]),
        "landed_refresh",
        Some(&cand),
    )
    .expect("landed task tip refreshes without unique_head_commit");
    assert!(!notice.contains("unique_head_commit"), "{notice}");
}

#[path = "snapshot_tests.rs"]
mod snapshot_tests;
