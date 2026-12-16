use super::*;

// ---------------------------------------------------------------------------
// Shared snapshot baseline lifecycle (Pair + Drove writable tasks)
// ---------------------------------------------------------------------------

/// Dirty owner fixture: committed base plus uncommitted working files.
fn dirty_owner(name: &str) -> (PathBuf, String) {
    let owner = init_repo(name);
    write(&owner.join("lib.txt"), b"committed\n");
    write(&owner.join("keep.txt"), b"committed keep\n");
    let base = commit_all(&owner, "base");
    write(&owner.join("lib.txt"), b"committed\nowner wip\n");
    write(&owner.join("wip.txt"), b"owner untracked wip\n");
    (owner, base)
}

#[test]
fn snapshot_baseline_folds_dirty_files_excluding_ignored_sensitive_and_caches() {
    let (owner, head) = dirty_owner("snap-fold");
    write(&owner.join(".gitignore"), b"ignored.txt\n*.log\n");
    write(&owner.join("ignored.txt"), b"ignored\n");
    write(&owner.join("debug.log"), b"log\n");
    write(&owner.join(".env"), b"SECRET=1\n");
    write(&owner.join("certs/server.pem"), b"-----BEGIN\n");
    write(&owner.join("__pycache__/m.pyc"), b"cache\n");
    let before_head = git(&owner, &["rev-parse", "HEAD"]);
    let before_status = status_codes(&owner);

    let b = snapshot::snapshot_baseline(&owner, &head, snapshot::BaselineMode::Auto).unwrap();
    assert!(b.is_snapshot);
    assert_ne!(b.commit, head);
    // Owner HEAD is the snapshot parent.
    assert_eq!(snapshot::snapshot_parent(&owner, &b.commit), Some(head.clone()));
    // The owner checkout is untouched: same HEAD, same status, same index.
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), before_head);
    assert_eq!(status_codes(&owner), before_status);

    // Folded: dirty tracked edit + untracked wip. Excluded: ignored, sensitive, caches.
    let tree_files = git(&owner, &["ls-tree", "-r", "--name-only", &b.commit]);
    assert!(tree_files.contains("lib.txt"));
    assert!(tree_files.contains("wip.txt"));
    assert!(!tree_files.contains("ignored.txt"));
    assert!(!tree_files.contains("debug.log"));
    assert!(!tree_files.contains(".env"));
    assert!(!tree_files.contains("certs/server.pem"));
    assert!(!tree_files.contains("__pycache__/m.pyc"));
    assert_eq!(git_bytes(&owner, &["cat-file", "-p", &format!("{}:lib.txt", b.commit)]), b"committed\nowner wip\n");
    // Deterministic: the same dirty state reuses the retained snapshot commit.
    let again = snapshot::snapshot_baseline(&owner, &head, snapshot::BaselineMode::Auto).unwrap();
    assert_eq!(again.commit, b.commit);
    // A changed dirty state produces a fresh snapshot and shifts the current baseline.
    write(&owner.join("wip.txt"), b"owner untracked wip changed\n");
    let moved = snapshot::snapshot_baseline(&owner, &head, snapshot::BaselineMode::Auto).unwrap();
    assert_ne!(moved.commit, b.commit);
    assert!(!snapshot::baseline_still_current(&owner, &b.commit));
    assert!(snapshot::baseline_still_current(&owner, &moved.commit));
}

#[test]
fn baseline_config_and_clean_auto_degrade_preserve_head_behavior() {
    // Clean owner: auto degrades to the plain HEAD baseline (original FF lifecycle).
    let owner = init_repo("snap-clean");
    write(&owner.join("a.txt"), b"x\n");
    let head = commit_all(&owner, "base");
    let clean = snapshot::snapshot_baseline(&owner, &head, snapshot::BaselineMode::Auto).unwrap();
    assert_eq!(clean.commit, head);
    assert!(!clean.is_snapshot);

    // Config override `head` keeps dirty files out even when dirty.
    let (owner2, head2) = dirty_owner("snap-head");
    git(&owner2, &["config", "herdr2.workspaceBase", "head"]);
    let wt2 = create_isolated_worktree(&owner2, &worktree_parent("snap-head")).unwrap();
    assert_eq!(wt2.base_commit, head2);
    assert_eq!(std::fs::read(wt2.dir.join("lib.txt")).unwrap(), b"committed\n");
    assert!(!wt2.dir.join("wip.txt").exists());

    // Config override `snapshot` snapshots even a clean tree (explicitly separate base).
    let (owner3, _) = dirty_owner("snap-force");
    write(&owner3.join("lib.txt"), b"committed\n"); // clean it up
    std::fs::remove_file(owner3.join("wip.txt")).unwrap();
    git(&owner3, &["config", "herdr2.workspaceBase", "snapshot"]);
    let wt3 = create_isolated_worktree(&owner3, &worktree_parent("snap-force")).unwrap();
    let head = git(&owner3, &["rev-parse", "HEAD"]);
    assert_ne!(wt3.base_commit, head);
    assert!(!snapshot::baseline_still_current(&owner3, &head));
    git(&owner3, &["config", "herdr2.workspaceBase", "head"]);
    assert!(!snapshot::baseline_still_current(&owner3, &wt3.base_commit));
}

#[test]
fn snapshot_lifecycle_worker_delta_merge_and_rollback_preserve_index_and_head() {
    let (owner, head) = dirty_owner("snap-e2e");
    // Unrelated owner staged work that must survive every step.
    write(&owner.join("staged.txt"), b"owner staged\n");
    git(&owner, &["add", "staged.txt"]);

    let wt = create_isolated_worktree(&owner, &worktree_parent("snap-e2e")).unwrap();
    // Worker baseline includes the owner dirty files.
    assert_eq!(std::fs::read(wt.dir.join("lib.txt")).unwrap(), b"committed\nowner wip\n");
    assert_eq!(std::fs::read(wt.dir.join("wip.txt")).unwrap(), b"owner untracked wip\n");

    // Worker edits one inherited dirty file and adds one new file.
    write(&wt.dir.join("lib.txt"), b"committed\nowner wip\nworker edit\n");
    write(&wt.dir.join("new.txt"), b"worker new\n");
    let cand = pin_candidate(&wt.dir, &wt.base_commit, "main").unwrap().expect("candidate expected");
    // The candidate diff excludes the owner dirty files: only the worker delta shows.
    let paths: Vec<String> = cand.changed_files.iter().map(|f| f.path.clone()).collect();
    assert_eq!(paths, vec!["lib.txt".to_string(), "new.txt".to_string()]);

    // Owner makes DISJOINT parallel edits after the snapshot: still safe to merge.
    write(&owner.join("keep.txt"), b"committed keep\nowner parallel\n");

    let outcome = merge_candidate(&owner, &cand).unwrap();
    let MergeOutcome::AppliedToWorktree { commit, target_branch, files } = outcome else {
        panic!("expected working-tree application, got {outcome:?}");
    };
    assert_eq!(commit, cand.commit);
    assert_eq!(target_branch, "main");
    assert_eq!(files, vec!["lib.txt".to_string(), "new.txt".to_string()]);
    // Delta applied on top of the owner's (dirty) baseline.
    assert_eq!(std::fs::read(owner.join("lib.txt")).unwrap(), b"committed\nowner wip\nworker edit\n");
    assert!(owner.join("new.txt").is_file());
    // HEAD, branch and the staged index are untouched.
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&owner, &["rev-parse", "--verify", "refs/heads/main"]), head);
    assert!(status_codes(&owner).lines().any(|l| l.starts_with("A ") && l.ends_with("staged.txt")));
    assert!(status_codes(&owner).lines().any(|l| l.starts_with(" M ") && l.ends_with("lib.txt")));
    assert!(status_codes(&owner).lines().any(|l| l.starts_with("?? ") && l.ends_with("new.txt")));
    // Disjoint parallel owner edit preserved.
    assert_eq!(std::fs::read(owner.join("keep.txt")).unwrap(), b"committed keep\nowner parallel\n");

    // A newer edit blocks the entire reversal, including untouched siblings.
    write(&owner.join("new.txt"), b"worker new\nowner after merge\n");
    let record = LandedRecord {
        base_commit: cand.base_commit.clone(),
        landed_commit: cand.commit.clone(),
        target_branch: "main".to_string(),
        manual: false,
        auto_revert_safe: true,
        candidate: Some(cand),
        worktree_applied: true,
    };
    assert!(revert_landed(&owner, &record).unwrap_err().contains("working tree"));
    assert!(snapshot::revert_applied_delta(&owner, &record).is_err());
    assert_eq!(std::fs::read(owner.join("new.txt")).unwrap(), b"worker new\nowner after merge\n");
    assert_eq!(std::fs::read(owner.join("lib.txt")).unwrap(), b"committed\nowner wip\nworker edit\n");
    write(&owner.join("new.txt"), b"worker new\n");
    std::fs::remove_file(owner.join("new.txt")).unwrap();
    assert!(snapshot::undo(&owner, &record, true).is_err());
    assert!(!owner.join("new.txt").exists(), "preview must not restore deleted files");
    write(&owner.join("new.txt"), b"worker new\n");
    let reverted = snapshot::revert_applied_delta(&owner, &record).unwrap();
    assert_eq!(reverted, vec!["lib.txt".to_string(), "new.txt".to_string()]);
    assert_eq!(std::fs::read(owner.join("lib.txt")).unwrap(), b"committed\nowner wip\n");
    assert!(!owner.join("new.txt").exists());
    // Index and HEAD still untouched after rollback.
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), head);
    assert!(status_codes(&owner).lines().any(|l| l.starts_with("A ") && l.ends_with("staged.txt")));
}

#[test]
fn snapshot_merge_fails_closed_on_overlapping_and_stale_state() {
    let (owner, head) = dirty_owner("snap-conflict");
    let wt = create_isolated_worktree(&owner, &worktree_parent("snap-conflict")).unwrap();
    write(&wt.dir.join("lib.txt"), b"committed\nowner wip\nworker edit\n");
    write(&wt.dir.join("worker.txt"), b"worker\n");
    let cand = pin_candidate(&wt.dir, &wt.base_commit, "main").unwrap().unwrap();

    // The owner edits an inherited dirty file AFTER the snapshot: overlap → fail closed.
    write(&owner.join("lib.txt"), b"committed\nowner wip moved on\n");
    let outcome = merge_candidate(&owner, &cand).unwrap();
    let MergeOutcome::ManualRequired { reason, files, .. } = outcome else {
        panic!("expected manual required, got {outcome:?}");
    };
    assert_eq!(files, vec!["lib.txt".to_string()]);
    assert!(reason.contains("lib.txt") && reason.contains("stale"), "reason: {reason}");
    assert_eq!(std::fs::read(owner.join("lib.txt")).unwrap(), b"committed\nowner wip moved on\n");
    assert!(!owner.join("worker.txt").exists());
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), head);

    // An untracked owner artifact at a path the delta adds is a conflict too.
    write(&owner.join("lib.txt"), b"committed\nowner wip\n");
    write(&owner.join("worker.txt"), b"owner artifact\n");
    let outcome = merge_candidate(&owner, &cand).unwrap();
    let MergeOutcome::ManualRequired { files, .. } = outcome else {
        panic!("expected manual required, got {outcome:?}");
    };
    assert!(files.contains(&"worker.txt".to_string()), "{files:?}");
    assert_eq!(std::fs::read(owner.join("worker.txt")).unwrap(), b"owner artifact\n");
    std::fs::remove_file(owner.join("worker.txt")).unwrap();

    // Stale: the owner branch moved (new commit) → the snapshot is no longer HEAD's child.
    let moved = commit_all(&owner, "owner advance");
    let outcome = merge_candidate(&owner, &cand).unwrap();
    let MergeOutcome::ManualRequired { reason, .. } = outcome else {
        panic!("expected manual required, got {outcome:?}");
    };
    assert!(reason.contains("stale"), "reason: {reason}");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), moved);
    // A HEAD-based candidate against the moved HEAD is NOT a snapshot: refused as stale.
    let wt2 = create_detached_worktree(&owner, &worktree_parent("snap-conflict-2")).unwrap();
    write(&wt2.dir.join("x.txt"), b"x\n");
    let cand2 = pin_candidate(&wt2.dir, &moved, "main").unwrap().unwrap();
    let mut doctored = cand2;
    doctored.base_commit = wt.base_commit; // claims the old snapshot as base
    let outcome = merge_candidate(&owner, &doctored).unwrap();
    assert!(matches!(outcome, MergeOutcome::ManualRequired { .. }), "got {outcome:?}");
    assert_eq!(git(&owner, &["rev-parse", "HEAD"]), moved);
}

#[test]
fn same_file_parallel_edits_and_staging_survive_merge_and_undo() {
    let (owner, head) = dirty_owner("snapshot-concurrent");
    write(&owner.join("lib.txt"), b"staged\n");
    git(&owner, &["add", "lib.txt"]);
    write(&owner.join("lib.txt"), b"owner\na\nb\nc\nd\noriginal\n");
    let index = git(&owner, &["write-tree"]);
    let wt = create_isolated_worktree(&owner, &worktree_parent("snapshot-concurrent")).unwrap();
    write(&wt.dir.join("lib.txt"), b"owner\na\nb\nc\nd\nworker\n");
    write(&wt.dir.join("new.bin"), b"\x00\xffnew");
    let c = pin_candidate(&wt.dir, &wt.base_commit, "main").unwrap().unwrap();
    assert_eq!(c.snapshot_parent.as_deref(), Some(head.as_str()));
    let owner_data = b"newer\na\nb\nc\nd\noriginal\n";
    write(&owner.join("lib.txt"), owner_data);
    let merged = merge_candidate(&owner, &c).unwrap();
    assert!(matches!(merged, MergeOutcome::AppliedToWorktree { .. }), "{merged:?}");
    assert_eq!(std::fs::read(owner.join("lib.txt")).unwrap(), b"newer\na\nb\nc\nd\nworker\n");
    assert_eq!(std::fs::read(owner.join("new.bin")).unwrap(), b"\x00\xffnew");
    assert_eq!(git(&owner, &["write-tree"]), index);
    let r = LandedRecord {
        base_commit: c.base_commit.clone(),
        landed_commit: c.commit.clone(),
        target_branch: c.target_branch.clone(),
        manual: false,
        auto_revert_safe: true,
        candidate: Some(c.clone()),
        worktree_applied: true,
    };
    discard(&owner, &wt, Some(&c)).unwrap();
    git(&owner, &["gc", "--prune=now"]);
    snapshot::undo(&owner, &r, true).unwrap();
    assert!(owner.join("new.bin").exists());
    snapshot::revert_applied_delta(&owner, &r).unwrap();
    assert!(!owner.join("new.bin").exists());
    assert_eq!(git(&owner, &["write-tree"]), index);
    assert_eq!(std::fs::read(owner.join("lib.txt")).unwrap(), owner_data);
    assert!(git(&owner, &["for-each-ref", "refs/herdr2/applied/"]).is_empty());
}

#[test]
fn parallel_replay_advances_only_the_combined_committed_tree() {
    let (owner, base, a) = fixture("snapshot-replay");
    let b = create_isolated_worktree(&owner, &worktree_parent("snapshot-replay-2")).unwrap();
    write(&a.dir.join("first.txt"), b"first");
    write(&b.dir.join("second.txt"), b"second");
    let c1 = pin_candidate(&a.dir, &base, "main").unwrap().unwrap();
    let c2 = pin_candidate(&b.dir, &base, "main").unwrap().unwrap();
    assert!(matches!(merge_candidate(&owner, &c1).unwrap(), MergeOutcome::Merged { .. }));
    let rebased = snapshot::replay(&owner, &c2).unwrap().unwrap();
    assert_eq!(rebased.base_commit, c1.commit);
    assert!(matches!(merge_candidate(&owner, &rebased).unwrap(), MergeOutcome::Merged { .. }));
    assert_eq!(std::fs::read(owner.join("first.txt")).unwrap(), b"first");
    assert_eq!(std::fs::read(owner.join("second.txt")).unwrap(), b"second");
}

#[test]
fn snapshot_does_not_overwrite_excluded_owner_files_or_leak_their_blobs() {
    let (owner, _) = dirty_owner("snapshot-sensitive");
    write(&owner.join(".env"), b"confidential\n");
    let hash = git(&owner, &["hash-object", ".env"]);
    let wt = create_isolated_worktree(&owner, &worktree_parent("snapshot-sensitive")).unwrap();
    assert!(super::super::git(&owner, &["cat-file", "-e", &hash], &[]).is_err());
    write(&wt.dir.join(".env"), b"placeholder");
    let c = pin_candidate(&wt.dir, &wt.base_commit, "main").unwrap().unwrap();
    assert!(matches!(merge_candidate(&owner, &c).unwrap(), MergeOutcome::ManualRequired { .. }));
    assert_eq!(std::fs::read(owner.join(".env")).unwrap(), b"confidential\n");
}
#[test]
fn head_baseline_goes_stale_when_owner_dirties_after_bind() {
    let owner = init_repo("snap-stale-head");
    write(&owner.join("a.txt"), b"x\n");
    let head = commit_all(&owner, "base");
    // Clean at bind: auto degrades to the plain HEAD baseline, current while the owner stays clean.
    assert!(snapshot::baseline_still_current(&owner, &head));
    // The owner was clean at bind but got dirty before the dispatch: a NEW task would now start
    // from a snapshot of the dirty tree, so the HEAD baseline is stale.
    write(&owner.join("late.txt"), b"owner wip\n");
    assert!(!snapshot::baseline_still_current(&owner, &head));
    // The `head` override pins committed-HEAD baselines regardless of dirt.
    git(&owner, &["config", "herdr2.workspaceBase", "head"]);
    assert!(snapshot::baseline_still_current(&owner, &head));
}

#[test]
fn refresh_owned_worktree_resets_contents_in_place() {
    let (owner, base, wt) = fixture("refresh");
    write(&wt.dir.join("a.txt"), b"worker edits\n");
    write(&wt.dir.join("sub/leftover.txt"), b"junk\n");
    write(&wt.dir.join(".gitignore"), b"cache/\n");
    write(&wt.dir.join("cache/ignored.txt"), b"generated");
    // Foreign directories (including the main worktree itself) are refused.
    assert!(refresh_owned_worktree(&owner, &owner, &base).is_err());
    let foreign = init_repo("refresh-foreign");
    write(&foreign.join("x.txt"), b"x\n");
    commit_all(&foreign, "base");
    assert!(refresh_owned_worktree(&owner, &foreign, &base).is_err());
    // In-place refresh: tracked edits reset, untracked leftovers removed, HEAD re-pinned.
    refresh_owned_worktree(&owner, &wt.dir, &base).unwrap();
    assert_eq!(std::fs::read(wt.dir.join("a.txt")).unwrap(), b"base a\n");
    assert!(!wt.dir.join("sub/leftover.txt").exists());
    assert!(!wt.dir.join("cache/ignored.txt").exists());
    assert_eq!(git(&wt.dir, &["rev-parse", "HEAD"]), base);
    // The worktree stays registered and owned, so a later discard still works.
    assert!(discard_owned_worktree(&owner, &wt.dir).is_ok());
    assert!(!wt.dir.exists());
}

#[cfg(unix)]
#[test]
fn snapshot_preserves_committed_link_target_and_skips_local_links() {
    use std::os::unix::fs::symlink;
    let owner = init_repo("snapshot-links");
    let tracked = owner.join("tracked-link");
    symlink("original", &tracked).unwrap();
    commit_all(&owner, "tracked link");
    std::fs::remove_file(&tracked).unwrap();
    symlink(&owner, &tracked).unwrap();
    symlink(&owner, owner.join("staged-link")).unwrap();
    git(&owner, &["add", "staged-link"]);
    symlink(&owner, owner.join("untracked-link")).unwrap();
    write(&owner.join("input"), b"local");
    let wt = create_isolated_worktree(&owner, &worktree_parent("snapshot-links")).unwrap();
    assert_eq!(std::fs::read_link(wt.dir.join("tracked-link")).unwrap(), Path::new("original"));
    assert!(!wt.dir.join("staged-link").is_symlink());
    assert!(!wt.dir.join("untracked-link").is_symlink());
    assert_eq!(std::fs::read_link(tracked).unwrap(), owner);
    assert_eq!(std::fs::read(wt.dir.join("input")).unwrap(), b"local");

    // A file type change in the isolated checkout must be visible to review and drift guards.
    std::fs::remove_file(wt.dir.join("tracked-link")).unwrap();
    write(&wt.dir.join("tracked-link"), b"ordinary file");
    assert!(check_workspace(&wt.dir, &wt.base_commit, None).is_err());
    let candidate = pin_candidate(&wt.dir, &wt.base_commit, "main").unwrap().unwrap();
    assert_eq!(
        candidate.changed_files,
        vec![ChangedFile { path: "tracked-link".into(), change: FileChange::Modified }]
    );
}

#[cfg(unix)]
#[test]
fn snapshot_merge_and_undo_refuse_owner_symlink_collisions() {
    use std::os::unix::fs::symlink;
    let (owner, _) = dirty_owner("snapshot-outside");
    let outside = init_repo("outside-target");
    let wt = create_isolated_worktree(&owner, &worktree_parent("outside-target")).unwrap();
    write(&wt.dir.join("folder/file"), b"worker");
    write(&wt.dir.join("other"), b"ordinary");
    let c = pin_candidate(&wt.dir, &wt.base_commit, "main").unwrap().unwrap();
    let folder = owner.join("folder");
    symlink(&outside, &folder).unwrap();
    assert!(matches!(merge_candidate(&owner, &c).unwrap(), MergeOutcome::ManualRequired { .. }));
    assert!(!outside.join("file").exists());
    assert!(!owner.join("other").exists());
    std::fs::remove_file(&folder).unwrap();
    symlink(outside.join("dangling"), owner.join("other")).unwrap();
    assert!(matches!(merge_candidate(&owner, &c).unwrap(), MergeOutcome::ManualRequired { .. }));
    assert!(owner.join("other").is_symlink());
    assert!(!outside.join("dangling").exists());
    assert!(!folder.exists());
    std::fs::remove_file(owner.join("other")).unwrap();
    assert!(matches!(merge_candidate(&owner, &c).unwrap(), MergeOutcome::AppliedToWorktree { .. }));
    let record = LandedRecord {
        base_commit: c.base_commit.clone(),
        landed_commit: c.commit.clone(),
        target_branch: "main".into(),
        manual: false,
        auto_revert_safe: true,
        candidate: Some(c),
        worktree_applied: true,
    };
    std::fs::rename(&folder, owner.join("moved")).unwrap();
    write(&outside.join("file"), b"worker");
    symlink(&outside, &folder).unwrap();
    assert!(snapshot::undo(&owner, &record, true).is_err());
    assert!(snapshot::undo(&owner, &record, false).is_err());
    assert_eq!(std::fs::read(outside.join("file")).unwrap(), b"worker");
    assert_eq!(std::fs::read(owner.join("other")).unwrap(), b"ordinary");
}

#[test]
fn recovery_restores_only_this_attempt_and_only_onto_its_original_base() {
    let (root, base, wt) = fixture("recovery");
    let dir = &wt.dir;
    let idx = git(&root, &["write-tree"]);
    write(&dir.join("a.txt"), b"staged\n");
    git(dir, &["add", "a.txt"]);
    write(&dir.join("a.txt"), b"final\n");
    write(&dir.join("x.bin"), b"\0\xFF");
    std::fs::remove_file(dir.join("del.txt")).unwrap();
    write(&dir.join(".env"), b"private");
    write(&dir.join("__pycache__/ignore.pyc"), b"data");
    assert!(reuse::save(&root, &root, &base, "att_bad").is_err());
    assert!(reuse::save(&root, dir, &base, "../x").is_err());
    let name = reuse::save(&root, dir, &base, "att_a").unwrap().unwrap();
    assert_eq!(name, "refs/herdr2/recovery/att_a");
    let summary = refresh_owned_worktree(&root, dir, &base).unwrap();
    assert!(summary.contains("unchanged baseline"));
    assert!(reuse::restore(&root, dir, "att_b").unwrap().is_none());
    assert!(status_codes(dir).is_empty());
    assert!(reuse::restore(&root, dir, "att_a").unwrap().unwrap().contains("restored unfinished"));
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"final\n");
    assert_eq!(std::fs::read(dir.join("x.bin")).unwrap(), b"\0\xFF");
    for path in ["del.txt", ".env", "__pycache__/ignore.pyc"] {
        assert!(!dir.join(path).exists());
    }
    assert_eq!(git(dir, &["write-tree"]), idx);
    let candidate = pin_candidate(dir, &base, "main").unwrap().unwrap();
    assert_eq!(candidate.changed_files.len(), 3);
    assert_eq!(git(&root, &["write-tree"]), idx);
    assert!(status_codes(&root).is_empty());
    write(&root.join("new.txt"), b"upstream");
    let new_base = commit_all(&root, "advance");
    let summary = refresh_owned_worktree(&root, dir, &new_base).unwrap();
    assert!(summary.contains("new.txt") && summary.contains(&base) && summary.contains(&new_base));
    assert!(reuse::restore(&root, dir, "att_a").unwrap().unwrap().contains("No edits restored"));
    assert!(status_codes(dir).is_empty());
    assert_eq!(git(&root, &["show", &format!("{name}:a.txt")]), "final");
    discard_owned_worktree(&root, dir).unwrap();
}

#[test]
fn opt_in_cache_is_private_to_the_checkout_and_survives_clean() {
    let (root, base, first) = fixture("cache");
    let second = create_detached_worktree(&root, &worktree_parent("cache2")).unwrap();
    let env = |dir: &Path| reuse::cache_env(dir.to_str().unwrap());
    assert!(env(&first.dir).is_empty());
    git(&root, &["config", "herdr2.workerCache", "true"]);
    assert!(env(&root).is_empty());
    let vars = env(&first.dir);
    for (key, value) in &vars {
        assert_ne!(Some(value), env(&second.dir).get(key));
        let file = Path::new(value).join("cached");
        assert!(!file.starts_with(&first.dir));
        write(&file, b"artifact");
        refresh_owned_worktree(&root, &first.dir, &base).unwrap();
        assert!(file.is_file());
    }
    assert!(
        !vars.is_empty()
            || ["CARGO_TARGET_DIR", "GOCACHE", "npm_config_cache"].iter().all(|k| std::env::var_os(k).is_some())
    );
    assert!(pin_candidate(&first.dir, &base, "main").unwrap().is_none());
    discard_owned_worktree(&root, &first.dir).unwrap();
    for path in vars.values() {
        assert!(!Path::new(path).exists());
    }
    discard_owned_worktree(&root, &second.dir).unwrap();
}

#[test]
fn save_verified_detects_uncovered_paths_keeps_refs_immutable_and_guards_refresh() {
    let (root, _base, wt) = fixture("verified");
    let dir = &wt.dir;
    write(&dir.join(".gitignore"), b"*.ignored\n");
    git(dir, &["add", ".gitignore"]);
    let base_with_ignore = commit_all(dir, "add gitignore");
    git(&root, &["checkout", "-f", &base_with_ignore]);
    reuse::write_active_base(dir, &base_with_ignore);

    // 1. Clean worktree reports Clean.
    assert!(matches!(
        reuse::save_verified(&root, dir, &base_with_ignore, "att_clean", None),
        reuse::RecoveryOutcome::Clean { .. }
    ));

    // 2. Mixed coverable + sensitive + ignored reports Incomplete and refuses refresh_owned_worktree_safe.
    write(&dir.join("a.txt"), b"v1\n");
    write(&dir.join(".env"), b"TOKEN=secret\n");
    write(&dir.join("scratch.ignored"), b"keep me\n");
    let outcome = reuse::save_verified(&root, dir, &base_with_ignore, "att_mix", None);
    let first_ref = match &outcome {
        reuse::RecoveryOutcome::Incomplete { reference, uncovered, .. } => {
            assert!(uncovered.iter().any(|u| u.path == ".env" && u.reason == "sensitive"), "{uncovered:?}");
            assert!(uncovered.iter().any(|u| u.path == "scratch.ignored" && u.reason == "ignored"), "{uncovered:?}");
            reference.clone().expect("coverable a.txt should still be saved")
        }
        other => panic!("expected Incomplete, got {other:?}"),
    };
    assert_eq!(first_ref, "refs/herdr2/recovery/att_mix");
    let err = reuse::refresh_owned_worktree_safe(&root, dir, &base_with_ignore, &base_with_ignore, "att_ref", None)
        .unwrap_err();
    assert!(err.contains("uncovered paths"), "{err}");
    assert!(dir.join(".env").is_file(), ".env must survive refused refresh");
    assert!(dir.join("scratch.ignored").is_file(), "ignored file must survive refused refresh");

    // 3. Immutable create-only recovery refs: saving a DIFFERENT snapshot under the same id
    //    never overwrites `refs/herdr2/recovery/att_mix` and allocates a fresh suffixed ref.
    std::fs::remove_file(dir.join(".env")).unwrap();
    std::fs::remove_file(dir.join("scratch.ignored")).unwrap();
    write(&dir.join("a.txt"), b"v2\n");
    let second_outcome = reuse::save_verified(&root, dir, &base_with_ignore, "att_mix", None);
    let second_ref = match second_outcome {
        reuse::RecoveryOutcome::Complete { reference, .. } => reference,
        other => panic!("expected Complete, got {other:?}"),
    };
    assert_ne!(second_ref, first_ref, "immutable ref must not overwrite existing different snapshot");
    assert!(second_ref.starts_with("refs/herdr2/recovery/att_mix_"), "{second_ref}");
    assert_eq!(git(&root, &["show", &format!("{first_ref}:a.txt")]), "v1");
    assert_eq!(git(&root, &["show", &format!("{second_ref}:a.txt")]), "v2");

    // 4. Staged-vs-working-tree split is reported as Incomplete (`staged_worktree_split`).
    git(dir, &["add", "a.txt"]);
    write(&dir.join("a.txt"), b"v3-unstaged\n");
    match reuse::save_verified(&root, dir, &base_with_ignore, "att_split", None) {
        reuse::RecoveryOutcome::Incomplete { uncovered, .. } => {
            assert!(
                uncovered.iter().any(|u| u.path == "a.txt" && u.reason == "staged_worktree_split"),
                "{uncovered:?}"
            );
        }
        other => panic!("expected Incomplete for staged split, got {other:?}"),
    }

    // 5. Unique detached HEAD commit is reported as Incomplete (`unique_head_commit:...`).
    git(dir, &["add", "a.txt"]);
    let unique_head = commit_all(dir, "worker local commit");
    match reuse::save_verified(&root, dir, &base_with_ignore, "att_commit", None) {
        reuse::RecoveryOutcome::Incomplete { uncovered, .. } => {
            assert!(
                uncovered.iter().any(|u| u.path == "HEAD" && u.reason == format!("unique_head_commit:{unique_head}")),
                "{uncovered:?}"
            );
        }
        other => panic!("expected Incomplete for unique HEAD commit, got {other:?}"),
    }

    discard_owned_worktree(&root, dir).unwrap();
}

#[test]
fn drove_cleanup_worktree_dir_preserves_uncovered_and_removes_clean() {
    let (root, base, wt) = fixture("drove_clean");
    let dir = &wt.dir;
    reuse::write_active_base(dir, &base);
    write(&dir.join(".env"), b"SECRET=keep\n");
    crate::drove::integrate::cleanup_worktree_dir(&root.to_string_lossy(), dir);
    assert!(dir.join(".env").is_file(), "Drove cleanup must preserve worktree with uncovered .env");

    std::fs::remove_file(dir.join(".env")).unwrap();
    crate::drove::integrate::cleanup_worktree_dir(&root.to_string_lossy(), dir);
    assert!(!dir.exists(), "Drove cleanup must remove verified clean worktree");
}

// ---------------------------------------------------------------------------
// Keep-ignored task switch (no git clean, no force, bridge via Git only)
// ---------------------------------------------------------------------------

fn keep_fixture(name: &str, gitignore: &str) -> (PathBuf, String, OwnedWorktree) {
    let owner = init_repo(name);
    write(&owner.join("a.txt"), b"base a\n");
    write(&owner.join(".gitignore"), gitignore.as_bytes());
    let base = commit_all(&owner, "base");
    let wt = create_detached_worktree(&owner, &worktree_parent(name)).unwrap();
    (owner, base, wt)
}

#[test]
fn keep_ignored_refresh_switches_tasks_preserving_ignored_and_protected_files() {
    let (root, base, wt) = keep_fixture("keep-refresh", "/target/\n/node_modules/\n*.log\n/secrets/\n");
    let dir = &wt.dir;
    write(&dir.join("a.txt"), b"task A edit\n");
    write(&dir.join("extra.rs"), b"pub fn f() {}\n");
    write(&dir.join("target/debug/artifact.o"), b"build");
    write(&dir.join("node_modules/pkg/index.js"), b"dep");
    write(&dir.join("run.log"), b"log");
    write(&dir.join("secrets/.env"), b"TOKEN=1");
    write(&root.join("new.txt"), b"upstream\n");
    let new_base = commit_all(&root, "advance");
    let (notice, saved_ref) =
        reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &new_base, "keep1", None).unwrap();
    let r = saved_ref.expect("recovery ref captures tracked edit + untracked source");
    for p in ["target/debug/artifact.o", "node_modules/pkg/index.js", "run.log", "secrets/.env"] {
        assert!(dir.join(p).is_file(), "{p} must survive the switch");
    }
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"base a\n");
    assert!(dir.join("new.txt").is_file());
    assert_eq!(git(dir, &["rev-parse", "HEAD"]), new_base);
    assert!(!dir.join("extra.rs").exists(), "untracked source change must not pollute the next candidate");
    assert_eq!(git(dir, &["show", &format!("{r}:extra.rs")]), "pub fn f() {}");
    assert_eq!(git(dir, &["show", &format!("{r}:a.txt")]), "task A edit");
    assert!(
        !Command::new("git")
            .args(["cat-file", "-e", &format!("{r}:secrets/.env")])
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success(),
        "ignored .env must never enter Git"
    );
    assert!(notice.contains(&base) && notice.contains(&new_base), "{notice}");
    discard_owned_worktree(&root, dir).unwrap();
}

#[test]
fn keep_ignored_refresh_refuses_same_name_collisions_and_restores_the_scene() {
    let (root, base, wt) = keep_fixture("keep-collide", "*.out\n");
    let dir = &wt.dir;
    write(&dir.join("a.txt"), b"task A edit\n");
    write(&dir.join("build.out"), b"precious ignored\n");
    write(&root.join("build.out"), b"tracked upstream\n");
    git(&root, &["add", "-f", "build.out"]);
    let new_base = commit_all(&root, "track build.out");
    let err = reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &new_base, "keep2", None).unwrap_err();
    assert!(err.contains("refused the task switch"), "{err}");
    assert_eq!(std::fs::read(dir.join("build.out")).unwrap(), b"precious ignored\n");
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"task A edit\n", "tracked edit survives the refusal");
    assert_eq!(git(dir, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(dir, &["write-tree"]), git(dir, &["rev-parse", &format!("{base}^{{tree}}")]));
    // After the colliding tracked path is gone from the target baseline, the same scene switches.
    write(&root.join("build.out"), b"");
    std::fs::remove_file(root.join("build.out")).unwrap();
    let new_base2 = commit_all(&root, "drop build.out");
    reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &new_base2, "keep2b", None).unwrap();
    assert_eq!(std::fs::read(dir.join("build.out")).unwrap(), b"precious ignored\n");
    discard_owned_worktree(&root, dir).unwrap();
}

#[test]
fn keep_ignored_refresh_lands_identical_candidate_files_and_replaces_diverging_ones() {
    let (root, base, wt) = keep_fixture("keep-landed", "");
    let dir = &wt.dir;
    write(&dir.join("feature.rs"), b"impl shipped\n");
    write(&dir.join("other.rs"), b"worker version\n");
    write(&root.join("feature.rs"), b"impl shipped\n");
    write(&root.join("other.rs"), b"owner evolved\n");
    let new_base = commit_all(&root, "land candidate files");
    let (_, saved_ref) =
        reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &new_base, "keep3", None).unwrap();
    assert_eq!(
        std::fs::read(dir.join("feature.rs")).unwrap(),
        b"impl shipped\n",
        "identical landed file switches normally"
    );
    assert_eq!(std::fs::read(dir.join("other.rs")).unwrap(), b"owner evolved\n");
    assert_eq!(git(dir, &["rev-parse", "HEAD"]), new_base);
    let r = saved_ref.expect("diverging worker content preserved");
    assert_eq!(git(dir, &["show", &format!("{r}:other.rs")]), "worker version");
    discard_owned_worktree(&root, dir).unwrap();
}

#[test]
fn keep_ignored_refresh_refuses_attached_branch_and_never_moves_it() {
    let (root, base, wt) = keep_fixture("keep-attached", "");
    let dir = &wt.dir;
    write(&dir.join("a.txt"), b"task A edit\n");
    git(dir, &["checkout", "-b", "worker-branch"]);
    write(&root.join("new.txt"), b"upstream\n");
    let new_base = commit_all(&root, "advance");
    let err = reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &new_base, "keep4", None).unwrap_err();
    assert!(err.contains("attached to a branch"), "{err}");
    assert_eq!(git(dir, &["rev-parse", "worker-branch"]), base, "the branch itself never moved");
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"task A edit\n");
    discard_owned_worktree(&root, dir).unwrap();
}

#[cfg(unix)]
#[test]
fn keep_ignored_refresh_refuses_symlink_blocking_a_tracked_path() {
    let (root, base, wt) = keep_fixture("keep-symlink", "");
    let dir = &wt.dir;
    write(&dir.join("a.txt"), b"task A edit\n");
    std::os::unix::fs::symlink("/tmp", dir.join("link.txt")).unwrap();
    write(&root.join("link.txt"), b"tracked\n");
    let new_base = commit_all(&root, "track link.txt");
    let err = reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &new_base, "keep5", None).unwrap_err();
    assert!(err.contains("refused the task switch"), "{err}");
    assert_eq!(std::fs::read_link(dir.join("link.txt")).unwrap(), std::path::Path::new("/tmp"));
    assert_eq!(git(dir, &["rev-parse", "HEAD"]), base);
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"task A edit\n");
    discard_owned_worktree(&root, dir).unwrap();
}

#[test]
fn keep_ignored_refresh_allows_pure_rule_additions_and_rule_changes_without_exposure() {
    // Purely ADDING rules never blocks, even with ignored entries on disk.
    let (root, base, wt) = keep_fixture("expose-add", "opaque/\n");
    let dir = &wt.dir;
    write(&dir.join("opaque/private.txt"), b"secret scratch");
    write(&root.join(".gitignore"), b"opaque/\nextra/\n");
    let new_base = commit_all(&root, "add extra rule");
    reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &new_base, "exp2", None).unwrap();
    assert!(dir.join("opaque/private.txt").is_file());
    // A rule removal with NOTHING ignored on disk proceeds normally.
    let (root2, base2, wt2) = keep_fixture("expose-none", "oldstuff/\n");
    let dir2 = &wt2.dir;
    write(&root2.join(".gitignore"), b"");
    let new_base2 = commit_all(&root2, "drop rule, nothing exposed");
    reuse::refresh_owned_worktree_keep_ignored(&root2, dir2, &base2, &new_base2, "exp3", None).unwrap();
    discard_owned_worktree(&root, dir).unwrap();
    discard_owned_worktree(&root2, dir2).unwrap();
}

#[test]
fn keep_ignored_refresh_refuses_rule_removal_exposure_preserving_the_scene() {
    let (root, base, wt) = keep_fixture("expose", "opaque/\n");
    let dir = &wt.dir;
    write(&dir.join("opaque/private.txt"), b"secret scratch");
    write(&dir.join("a.txt"), b"task A edit\n");
    write(&root.join(".gitignore"), b"");
    let new_base = commit_all(&root, "drop opaque rule");
    let err = reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &new_base, "exp1", None).unwrap_err();
    assert!(err.contains("may become exposed") && err.contains("opaque"), "{err}");
    assert!(!err.contains("opaque/\\n"), "rule contents must not be echoed: {err}");
    assert_eq!(git(dir, &["rev-parse", "HEAD"]), base);
    assert_eq!(std::fs::read(dir.join("opaque/private.txt")).unwrap(), b"secret scratch");
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"task A edit\n");
    write(&root.join(".gitignore"), b"opaque/\n");
    let new_base2 = commit_all(&root, "restore rule");
    reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &new_base2, "exp1b", None).unwrap();
    assert!(dir.join("opaque/private.txt").is_file());
    discard_owned_worktree(&root, dir).unwrap();
}

#[test]
fn keep_ignored_refresh_blocks_negation_append_and_allows_pure_addition() {
    // Appending `!opaque/` cancels the ignore and would expose the private file: refuse.
    let (root, base, wt) = keep_fixture("expose-neg", "opaque/\n");
    let dir = &wt.dir;
    write(&dir.join("opaque/private.txt"), b"secret scratch");
    write(&root.join(".gitignore"), b"opaque/\n!opaque/\n");
    let neg = commit_all(&root, "negate opaque");
    let err = reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &neg, "exp2", None).unwrap_err();
    assert!(err.contains("may become exposed"), "{err}");
    assert_eq!(git(dir, &["rev-parse", "HEAD"]), base);
    // Pure ordered append of non-negation rules passes with ignored entries on disk.
    write(&root.join(".gitignore"), b"opaque/\nextra/\n");
    let add = commit_all(&root, "add extra rule");
    reuse::refresh_owned_worktree_keep_ignored(&root, dir, &base, &add, "exp2b", None).unwrap();
    assert!(dir.join("opaque/private.txt").is_file());
    discard_owned_worktree(&root, dir).unwrap();
    // Rule removal with NOTHING ignored on disk proceeds; disk-side (worker-edited) rules count.
    let (root2, base2, wt2) = keep_fixture("expose-none", "oldstuff/\n");
    let dir2 = &wt2.dir;
    write(&root2.join(".gitignore"), b"");
    let nb2 = commit_all(&root2, "drop unused rule");
    reuse::refresh_owned_worktree_keep_ignored(&root2, dir2, &base2, &nb2, "exp3", None).unwrap();
    // Worker locally added a rule the target lacks: going there removes it — with an exposed
    // entry under its scope the switch must refuse (old side is the disk, not prev_base).
    let (root3, base3, wt3) = keep_fixture("expose-disk", "");
    let dir3 = &wt3.dir;
    write(&dir3.join(".gitignore"), b"scratch/\n");
    write(&dir3.join("scratch/note"), b"private");
    let err3 = reuse::refresh_owned_worktree_keep_ignored(&root3, dir3, &base3, &base3, "exp4", None).unwrap_err();
    assert!(err3.contains("may become exposed"), "{err3}");
    discard_owned_worktree(&root2, dir2).unwrap();
    discard_owned_worktree(&root3, dir3).unwrap();
}
