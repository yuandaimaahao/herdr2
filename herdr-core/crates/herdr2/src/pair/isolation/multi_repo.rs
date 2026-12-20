//! Multi-repository Pair isolation helpers: formal commit-mode dispatch creation and precise
//! rejection of read-only, snapshot-mode and `--from-dirty` requests.

use super::*;

/// Discovers a non-Git workspace root containing independent Git repositories.
pub(super) fn workspace(cwd: &str) -> Option<(PathBuf, Vec<crate::workspace_repos::LocalGitRepo>)> {
    let root = Path::new(cwd).canonicalize().ok()?;
    if !root.is_dir() {
        return None;
    }
    let repos = crate::workspace_repos::discover_local_git_repos(&root);
    if repos.is_empty() || repos.iter().any(|repo| repo.logical_name == "." || repo.root == root) {
        return None;
    }
    Some((root, repos))
}

fn multi_repo_repo_names(repos: &[crate::workspace_repos::LocalGitRepo]) -> String {
    let names: Vec<&str> = repos.iter().take(4).map(|repo| repo.logical_name.as_str()).collect();
    let more = if repos.len() > 4 { format!(" +{} more", repos.len() - 4) } else { String::new() };
    format!("{}{more}", names.join(", "))
}

fn multi_repo_read_only_error(root: &Path, repos: &[crate::workspace_repos::LocalGitRepo]) -> RpcError {
    let example = repos.first().map(|repo| repo.root.display().to_string()).unwrap_or_default();
    RpcError::new(
        "cannot_isolate",
        format!(
            "multi-repository workspace {} contains {} independent Git repositories ({}); read-only exploration and snapshot/--from-dirty isolation cannot safely isolate a multi-repository workspace, so no worktrees were created; eager bind prepares a verified aggregate checkout and only formal commit-mode dispatch is supported",
            root.display(),
            repos.len(),
            multi_repo_repo_names(repos)
        ),
        format!(
            "bind from the workspace root to eagerly prepare a verified aggregate checkout and start the worker (one Core-owned task-branch worktree per repository), use a formal commit-mode Pair dispatch from the workspace root, or bind from one repository inside the workspace (for example {example}); do not run `git init` at the workspace root as a workaround"
        ),
    )
}

fn multi_repo_from_dirty_error(root: &Path, repos: &[crate::workspace_repos::LocalGitRepo]) -> RpcError {
    RpcError::new(
        "cannot_isolate",
        format!(
            "multi-repository workspace {} does not support --from-dirty: temporary snapshot baselines cannot represent {} independent Git repositories ({}); no worktrees were created",
            root.display(),
            repos.len(),
            multi_repo_repo_names(repos)
        ),
        "commit or stash local edits in every repository, then dispatch a formal commit-mode task from the workspace root; do not run `git init` at the workspace root",
    )
}

fn multi_repo_delivery_error(root: &Path, repo: &crate::workspace_repos::LocalGitRepo, detail: &str) -> RpcError {
    RpcError::new(
        "cannot_isolate",
        format!(
            "multi-repository workspace {} requires commit-mode delivery (herdr2.pairDelivery=commits) in every repository; repository {} {detail}; no worktrees were created",
            root.display(),
            repo.logical_name
        ),
        "set `git config --local herdr2.pairDelivery commits` in each repository, then re-dispatch",
    )
}

/// Precise fail-closed error when a Pair binding starts at a non-Git workspace containing
/// independent Git repositories on a path that is not a formal commit-mode dispatch (read-only
/// exploration, eager bind checkout or restricted exploration). No worktrees are created.
pub(super) fn isolation_error(cwd: &str) -> Option<RpcError> {
    let (root, repos) = workspace(cwd)?;
    Some(multi_repo_read_only_error(&root, &repos))
}

fn is_multi_repo_checkout(path: &Path) -> bool {
    crate::worktree::multi_repo::task::task_checkout_manifest_path(path).symlink_metadata().is_ok()
}

fn multi_repo_session_tag(main_addr: &str) -> String {
    let readable: String = crate::checkpoint::slug_segment(main_addr).chars().take(32).collect();
    let digest = crate::drove::crypto::sha256_hex(main_addr.as_bytes());
    format!("{readable}-{}", &digest[..16])
}

fn multi_repo_task_notice(manifest: &crate::worktree::multi_repo::task::MultiRepoTaskCheckoutManifest) -> String {
    let branches: Vec<String> =
        manifest.repos.iter().map(|entry| format!("{} ({})", entry.branch, entry.logical_name)).collect();
    format!(
        "New isolated multi-repository aggregate checkout with {} independent Git worktree(s) on Core-owned task branch(es): {}. Work only in your assigned cwd; commit your work round by round on each repository's task branch with clear messages, never rewrite delivered commits, never switch branches, never run destructive Git commands. Read current files before editing.",
        manifest.repos.len(),
        branches.join(", ")
    )
}

fn multi_repo_bind_notice(manifest: &crate::worktree::multi_repo::task::MultiRepoTaskCheckoutManifest) -> String {
    let branches: Vec<String> =
        manifest.repos.iter().map(|entry| format!("{} ({})", entry.branch, entry.logical_name)).collect();
    format!(
        "Prepared isolated multi-repository aggregate checkout with {} independent Git worktree(s) on Core-owned task branch(es): {}. Work only in your assigned cwd; the first formal dispatch reuses this verified checkout. Commit your work round by round on each repository's task branch with clear messages, never rewrite delivered commits, never switch branches, never run destructive Git commands. Read current files before editing.",
        manifest.repos.len(),
        branches.join(", ")
    )
}

fn multi_repo_rework_notice(manifest: &crate::worktree::multi_repo::task::MultiRepoTaskCheckoutManifest) -> String {
    let branches: Vec<String> =
        manifest.repos.iter().map(|entry| format!("{} ({})", entry.branch, entry.logical_name)).collect();
    format!(
        "Rework continues on the retained multi-repository aggregate checkout on Core-owned task branch(es): {}. Prior delivered commits remain — append fixes as new commits in each modified repository, never rewrite them. Re-read current files and address this task only.",
        branches.join(", ")
    )
}

fn multi_repo_isolation_ctx(
    manifest: crate::worktree::multi_repo::task::MultiRepoTaskCheckoutManifest,
    notice: String,
) -> Result<IsolationCtx, RpcError> {
    let base_commit =
        crate::worktree::multi_repo::candidate::multi_repo_base_digest(&manifest).map_err(RpcError::internal)?;
    Ok(IsolationCtx {
        worktree_dir: manifest.session_root.clone(),
        repo_root: manifest.workspace_root.clone(),
        base_commit,
        target_branch: crate::worktree::multi_repo::candidate::MULTI_REPO_CANDIDATE_TARGET_BRANCH.to_string(),
        exec_subdir: String::new(),
        notice,
        task_branch: None,
        prev_candidate: None,
        multi_repo_manifest: Some(manifest),
    })
}

/// Formal commit-mode dispatch for a non-Git workspace of independent Git repositories.
/// Creates (or verifies) a task-level aggregate checkout with one worktree and Core-owned task
/// branch per repository. Read-only, snapshot-mode and `--from-dirty` requests fail closed with
/// precise capability errors before creating anything.
pub(super) fn ensure_multi_repo_dispatch_isolation(
    state_dir: &Path,
    binding: &PairBinding,
    new_task: bool,
    dispatch_id: &str,
    allow_branch_mode: bool,
    from_dirty: bool,
    workspace_root: &Path,
    repos: &[crate::workspace_repos::LocalGitRepo],
) -> Result<IsolationDecision, RpcError> {
    if from_dirty {
        return Err(multi_repo_from_dirty_error(workspace_root, repos));
    }
    if !allow_branch_mode {
        return Err(multi_repo_read_only_error(workspace_root, repos));
    }
    for repo in repos {
        let mode = crate::worktree::delivery_mode(&repo.root).map_err(|e| {
            multi_repo_delivery_error(workspace_root, repo, &format!("has invalid delivery config: {e}"))
        })?;
        if mode != crate::worktree::DeliveryMode::Commits {
            return Err(multi_repo_delivery_error(workspace_root, repo, "is configured for snapshot delivery"));
        }
    }
    if let Some(active) = binding.active_worktree.as_deref() {
        let active_path = PathBuf::from(active);
        if binding.multi_repo_manifest.is_none() && !is_multi_repo_checkout(&active_path) {
            return Err(RpcError::new(
                "cannot_isolate",
                format!(
                    "active checkout {active} is not a verified multi-repository aggregate checkout for workspace {}",
                    workspace_root.display()
                ),
                "inspect or unbind the retained checkout before re-dispatching from the multi-repository workspace",
            ));
        }
        let manifest = crate::worktree::multi_repo::task::validate_multi_repo_task_checkout_for_candidate(&active_path)
            .map_err(|e| {
                RpcError::new(
                    "cannot_isolate",
                    format!("retained multi-repository checkout {active} failed verification: {e}"),
                    "inspect the aggregate checkout, ownership markers and task branches before re-dispatching",
                )
            })?;
        if manifest.workspace_root != workspace_root {
            return Err(RpcError::new(
                "cannot_isolate",
                format!(
                    "retained multi-repository checkout {active} belongs to workspace {} instead of {}",
                    manifest.workspace_root.display(),
                    workspace_root.display()
                ),
                "unbind the previous workspace binding or dispatch from the matching workspace root",
            ));
        }
        if let Some(persisted) = &binding.multi_repo_manifest
            && persisted != &manifest
        {
            return Err(RpcError::new(
                "cannot_isolate",
                format!("persisted multi-repository manifest for {active} does not match the checkout on disk"),
                "inspect or unbind the retained checkout before re-dispatching",
            ));
        }
        let newest = newest_record_for(binding, active);
        match newest.map(|record| record.status.as_str()) {
            None => {
                // Eager bind created a verified preflight aggregate checkout. Adopt it as the
                // first formal task checkout instead of recreating worktrees and task branches.
                let validated = crate::worktree::multi_repo::task::validate_multi_repo_task_checkout(&active_path)
                    .map_err(|e| {
                        RpcError::new(
                            "worktree_protected",
                            format!(
                                "prepared multi-repository checkout {active} is dirty or unverified: {e}"
                            ),
                            "inspect the aggregate checkout and task branches (commit or discard unexpected work), then retry the dispatch",
                        )
                    })?;
                if validated != manifest {
                    return Err(RpcError::new(
                        "cannot_isolate",
                        format!("prepared multi-repository checkout {active} changed during validation"),
                        "inspect or unbind the retained checkout before re-dispatching",
                    ));
                }
                for entry in &manifest.repos {
                    if let Some(reason) = crate::worktree::clean_worktree_reason(&entry.worktree_path) {
                        return Err(RpcError::new(
                            "worktree_protected",
                            format!(
                                "prepared multi-repository checkout {active} has uncommitted work in {} ({reason})",
                                entry.logical_name
                            ),
                            "commit or remove the dirty paths before dispatching (Core never clears task worktrees)",
                        ));
                    }
                }
                let notice = multi_repo_task_notice(&manifest);
                Ok(IsolationDecision {
                    ctx: multi_repo_isolation_ctx(manifest, notice)?,
                    freshly_created: false,
                    continuing: false,
                })
            }
            Some("pending") => {
                return Err(RpcError::new(
                    "pending_candidate",
                    format!(
                        "dispatch {} left an approved candidate awaiting owner integration in {active}",
                        newest.map(|r| r.id.clone()).unwrap_or_else(|| "?".into())
                    ),
                    "resolve the pending multi-repository checkout before dispatching another task",
                ));
            }
            Some("dispatching") => {
                return Err(RpcError::new(
                    "busy",
                    format!("a dispatch is still running in the isolated multi-repository checkout {active}"),
                    "wait for it to finish",
                ));
            }
            Some(status) if repairable_status(status) && !new_task => {
                let task_id = effective_task_id(binding, active, true, dispatch_id);
                if task_id != manifest.task_id {
                    return Err(RpcError::internal(format!(
                        "retained multi-repository checkout {active} is for task {} but the continuing record selects task {task_id}",
                        manifest.task_id
                    )));
                }
                let notice = multi_repo_rework_notice(&manifest);
                Ok(IsolationDecision {
                    ctx: multi_repo_isolation_ctx(manifest, notice)?,
                    freshly_created: false,
                    continuing: true,
                })
            }
            _ => {
                // A concluded task (or an explicit `--new-task` over a repairable task) starts a
                // fresh aggregate checkout. The previous checkout is never overwritten: it must
                // be clean, then `prepare_checkout` retires it into the Pair retention ledger.
                for entry in &manifest.repos {
                    if let Some(reason) = crate::worktree::clean_worktree_reason(&entry.worktree_path) {
                        return Err(RpcError::new(
                            "worktree_protected",
                            format!(
                                "retained multi-repository checkout {active} still holds uncommitted work in {} ({reason}); commit or remove it before starting a new task",
                                entry.logical_name
                            ),
                            "commit or remove the dirty paths (Core never clears task worktrees), then retry --new-task",
                        ));
                    }
                }
                create_fresh_multi_repo_checkout(state_dir, binding, dispatch_id, workspace_root, false)
            }
        }
    } else {
        create_fresh_multi_repo_checkout(state_dir, binding, dispatch_id, workspace_root, false)
    }
}

/// Eager-bind preflight for a non-Git workspace of independent Git repositories. Requires every
/// repository to be commit-mode and creates one verified Core-owned task-branch worktree per
/// repository (or verifies and reuses an existing verified preflight checkout). Dirty or
/// unverified state fails closed without mutating worktrees.
pub(super) fn ensure_multi_repo_bind_isolation(
    state_dir: &Path,
    binding: &PairBinding,
    dispatch_id: &str,
    workspace_root: &Path,
    repos: &[crate::workspace_repos::LocalGitRepo],
) -> Result<IsolationDecision, RpcError> {
    for repo in repos {
        let mode = crate::worktree::delivery_mode(&repo.root).map_err(|e| {
            multi_repo_delivery_error(workspace_root, repo, &format!("has invalid delivery config: {e}"))
        })?;
        if mode != crate::worktree::DeliveryMode::Commits {
            return Err(multi_repo_delivery_error(workspace_root, repo, "is configured for snapshot delivery"));
        }
    }
    if let Some(active) = binding.active_worktree.as_deref() {
        let active_path = PathBuf::from(active);
        if binding.multi_repo_manifest.is_none() && !is_multi_repo_checkout(&active_path) {
            return Err(RpcError::new(
                "cannot_isolate",
                format!(
                    "active checkout {active} is not a verified multi-repository aggregate checkout for workspace {}",
                    workspace_root.display()
                ),
                "inspect or unbind the retained checkout before rebinding",
            ));
        }
        let manifest =
            crate::worktree::multi_repo::task::validate_multi_repo_task_checkout(&active_path).map_err(|e| {
                RpcError::new(
                    "worktree_protected",
                    format!("retained multi-repository checkout {active} is dirty or unverified: {e}"),
                    "inspect the aggregate checkout and task branches, or unbind with --force to quarantine it",
                )
            })?;
        if manifest.workspace_root != workspace_root {
            return Err(RpcError::new(
                "cannot_isolate",
                format!(
                    "retained multi-repository checkout {active} belongs to workspace {} instead of {}",
                    manifest.workspace_root.display(),
                    workspace_root.display()
                ),
                "unbind the previous workspace binding or bind from the matching workspace root",
            ));
        }
        if let Some(persisted) = &binding.multi_repo_manifest
            && persisted != &manifest
        {
            return Err(RpcError::new(
                "cannot_isolate",
                format!("persisted multi-repository manifest for {active} does not match the checkout on disk"),
                "inspect or unbind the retained checkout before rebinding",
            ));
        }
        for entry in &manifest.repos {
            if let Some(reason) = crate::worktree::clean_worktree_reason(&entry.worktree_path) {
                return Err(RpcError::new(
                    "worktree_protected",
                    format!(
                        "retained multi-repository checkout {active} has uncommitted work in {} ({reason})",
                        entry.logical_name
                    ),
                    "commit or remove the dirty paths (Core never clears task worktrees), or unbind with --force to quarantine it",
                ));
            }
        }
        let notice = multi_repo_bind_notice(&manifest);
        Ok(IsolationDecision {
            ctx: multi_repo_isolation_ctx(manifest, notice)?,
            freshly_created: false,
            continuing: false,
        })
    } else {
        create_fresh_multi_repo_checkout(state_dir, binding, dispatch_id, workspace_root, true)
    }
}

fn create_fresh_multi_repo_checkout(
    state_dir: &Path,
    binding: &PairBinding,
    dispatch_id: &str,
    workspace_root: &Path,
    bind_preflight: bool,
) -> Result<IsolationDecision, RpcError> {
    let session_tag = multi_repo_session_tag(&binding.main_addr);
    let manifest = crate::worktree::multi_repo::task::create_multi_repo_task_checkout(
        workspace_root,
        state_dir,
        &session_tag,
        dispatch_id,
    )
    .map_err(|e| {
        RpcError::new(
            "cannot_isolate",
            format!("failed creating aggregate multi-repository checkout for {}: {e}", workspace_root.display()),
            "verify every repository has an initial commit and no conflicting task branch, check disk space and Git worktree permissions, then re-dispatch",
        )
    })?;
    let verified = crate::worktree::multi_repo::task::validate_multi_repo_task_checkout(&manifest.session_root)
        .and_then(|validated| {
            if validated == manifest {
                Ok(validated)
            } else {
                Err("persisted manifest does not match the created plan".into())
            }
        })
        .map_err(|e| {
            let _ = crate::worktree::multi_repo::task::cleanup_multi_repo_task_checkout(&manifest.session_root);
            RpcError::new(
                "cannot_isolate",
                format!("created aggregate multi-repository checkout failed verification: {e}"),
                "inspect the repositories and retry the dispatch",
            )
        })?;
    let notice = if bind_preflight { multi_repo_bind_notice(&verified) } else { multi_repo_task_notice(&verified) };
    Ok(IsolationDecision { ctx: multi_repo_isolation_ctx(verified, notice)?, freshly_created: true, continuing: false })
}

/// Verifies a pinned multi-repository candidate still matches the live aggregate checkout.
pub(super) fn drift(i: &IsolationCtx, candidate: Option<&crate::worktree::Candidate>) -> Option<String> {
    let manifest = i.multi_repo_manifest.as_ref()?;
    let current = match crate::worktree::multi_repo::candidate::build_multi_repo_candidate(manifest) {
        Ok(current) => current,
        Err(e) => return Some(format!("multi-repository checkout verification failed: {e}")),
    };
    match (candidate, current) {
        (Some(expected), Some(actual)) if expected == &actual => None,
        (Some(_), Some(actual)) => {
            Some(format!("multi-repository worktree changed after pinning (current candidate {})", actual.commit))
        }
        (Some(_), None) => Some("multi-repository task branches returned to base after pinning".into()),
        (None, None) => None,
        (None, Some(actual)) => {
            Some(format!("multi-repository worktree changed after verification (candidate {})", actual.commit))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair::types::PairSubSpec;
    use std::fs;
    use std::process::Command;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = crate::test_tmp().join(format!("h2-pair-multi-iso-{label}-{}", crate::platform::random_hex()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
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

    fn init_repo(path: &Path) -> String {
        fs::create_dir_all(path).unwrap();
        run_git(path, &["init", "-b", "main"]);
        fs::write(path.join("README.md"), "base\n").unwrap();
        run_git(path, &["add", "."]);
        run_git(path, &["commit", "-m", "base"]);
        run_git(path, &["config", "herdr2.pairDelivery", "commits"]);
        run_git(path, &["rev-parse", "HEAD"])
    }

    fn binding_for(workspace: &Path) -> PairBinding {
        let value = serde_json::json!({
            "mainAddr": "t1",
            "cwd": workspace.to_string_lossy(),
            "spec": PairSubSpec::with_agent("fake"),
            "boundMs": 1,
            "updatedMs": 1
        });
        let binding: PairBinding = serde_json::from_value(value).unwrap();
        assert!(binding.multi_repo_manifest.is_none(), "legacy binding JSON defaults the new field to None");
        binding
    }

    fn setup(label: &str) -> (Scratch, PathBuf, PathBuf, PairBinding, Vec<String>) {
        let scratch = Scratch::new(label);
        let workspace = scratch.path.join("workspace");
        let state_dir = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state_dir).unwrap();
        let heads = vec![init_repo(&workspace.join("A1")), init_repo(&workspace.join("group/A2"))];
        let binding = binding_for(&workspace);
        (scratch, workspace.canonicalize().unwrap(), state_dir.canonicalize().unwrap(), binding, heads)
    }

    fn worktree_count(repo: &Path) -> usize {
        run_git(repo, &["worktree", "list", "--porcelain"]).lines().filter(|line| line.starts_with("worktree ")).count()
    }

    fn branch_count_for_task(repo: &Path, task_id: &str) -> usize {
        let prefix = format!("refs/heads/herdr2/task/{task_id}/");
        run_git(repo, &["for-each-ref", "--format=%(refname)", &prefix])
            .lines()
            .filter(|line| line.starts_with(&prefix))
            .count()
    }

    #[test]
    fn multi_repo_formal_commit_dispatch_creates_verified_aggregate_checkout() {
        let (_scratch, workspace, state_dir, binding, heads) = setup("create");
        let decision = ensure_dispatch_isolation(&state_dir, &binding, false, "dp_multi", true, false).unwrap();
        assert!(decision.freshly_created);
        assert!(!decision.continuing);
        let ctx = &decision.ctx;
        let manifest = ctx.multi_repo_manifest.as_ref().expect("multi-repo manifest in isolation ctx");
        assert_eq!(ctx.task_branch, None);
        assert_eq!(ctx.exec_subdir, "");
        assert_eq!(ctx.exec_cwd(), manifest.session_root);
        assert_eq!(ctx.worktree_dir, manifest.session_root);
        assert_eq!(ctx.repo_root, workspace);
        assert_eq!(ctx.base_commit.len(), 64);
        assert_eq!(
            crate::worktree::multi_repo::task::validate_multi_repo_task_checkout(&ctx.worktree_dir).unwrap(),
            *manifest
        );

        assert_eq!(manifest.task_id, "dp_multi");
        assert!(!manifest.session_tag.is_empty());
        assert_eq!(
            manifest.repos.iter().map(|entry| entry.logical_name.as_str()).collect::<Vec<_>>(),
            vec!["A1", "group/A2"]
        );
        let mut branches = std::collections::BTreeSet::new();
        for (entry, head) in manifest.repos.iter().zip(&heads) {
            assert_eq!(entry.base_head, *head);
            assert!(entry.branch.starts_with("herdr2/task/dp_multi/"), "{}", entry.branch);
            assert!(entry.branch.contains("dp_multi"), "{}", entry.branch);
            assert!(branches.insert(entry.branch.clone()), "branches must be unique per repository");
            assert!(entry.worktree_path.is_dir());
            assert_eq!(run_git(&entry.worktree_path, &["rev-parse", "HEAD"]), entry.base_head);
            assert_eq!(run_git(&entry.worktree_path, &["branch", "--show-current"]), entry.branch);
            assert_eq!(worktree_count(&entry.origin_root), 2);
            assert_eq!(branch_count_for_task(&entry.origin_root, "dp_multi"), 1);
        }
        assert!(crate::worktree::multi_repo::task::task_checkout_manifest_path(&manifest.session_root).is_file());
        assert!(ctx.notice.contains("dp_multi") && ctx.notice.contains("task branch"), "{}", ctx.notice);

        // Persist manifest on the binding and continue a repairable task in the same checkout.
        let mut updated = binding.clone();
        let session_root = manifest.session_root.to_string_lossy().into_owned();
        updated.active_worktree = Some(session_root.clone());
        updated.active_worktree_base = Some(ctx.base_commit.clone());
        updated.active_worktree_branch = Some(ctx.target_branch.clone());
        updated.active_worktree_subdir = Some(ctx.exec_subdir.clone());
        updated.multi_repo_manifest = Some(manifest.clone());
        updated.history.push(crate::pair::types::PairDispatchRecord {
            id: "dp_multi".into(),
            task_id: Some("dp_multi".into()),
            worktree: Some(session_root.clone()),
            status: "changes_requested".into(),
            delivery: Some("commits".into()),
            ..Default::default()
        });
        let serialized = serde_json::to_value(&updated).unwrap();
        assert!(serialized.get("multiRepoManifest").is_some());
        let roundtrip: PairBinding = serde_json::from_value(serialized).unwrap();
        assert_eq!(roundtrip.multi_repo_manifest, Some(manifest.clone()));

        let rework = ensure_dispatch_isolation(&state_dir, &updated, false, "dp_rework", true, false).unwrap();
        assert!(!rework.freshly_created);
        assert!(rework.continuing);
        assert_eq!(rework.ctx.worktree_dir, manifest.session_root);
        assert_eq!(rework.ctx.multi_repo_manifest.as_ref(), Some(manifest));
        for entry in &manifest.repos {
            assert_eq!(worktree_count(&entry.origin_root), 2);
            assert_eq!(branch_count_for_task(&entry.origin_root, "dp_multi"), 1);
            assert_eq!(branch_count_for_task(&entry.origin_root, "dp_rework"), 0);
        }
        assert!(rework.ctx.notice.contains("Rework continues"), "{}", rework.ctx.notice);

        // A new task creates a fresh aggregate checkout and leaves the old checkout intact.
        let next = ensure_dispatch_isolation(&state_dir, &updated, true, "dp_next", true, false).unwrap();
        assert!(next.freshly_created);
        assert!(!next.continuing);
        let next_manifest = next.ctx.multi_repo_manifest.as_ref().expect("new multi-repo manifest");
        assert_eq!(next_manifest.task_id, "dp_next");
        assert_ne!(next_manifest.session_root, manifest.session_root);
        assert!(manifest.session_root.is_dir(), "old checkout must not be overwritten or deleted");
        assert!(
            crate::worktree::multi_repo::task::validate_multi_repo_task_checkout(&next_manifest.session_root).is_ok()
        );
        for entry in &manifest.repos {
            assert!(entry.worktree_path.is_dir());
            assert_eq!(worktree_count(&entry.origin_root), 3);
            assert_eq!(branch_count_for_task(&entry.origin_root, "dp_multi"), 1);
            assert_eq!(branch_count_for_task(&entry.origin_root, "dp_next"), 1);
        }
    }

    #[test]
    fn multi_repo_formal_dispatch_rejects_read_only_from_dirty_and_snapshot_mode() {
        let (_scratch, _workspace, state_dir, binding, _heads) = setup("reject");
        let tasks_root = state_dir.join("worktrees").join("tasks");

        let error = ensure_dispatch_isolation(&state_dir, &binding, false, "dp_ro", false, false).unwrap_err();
        assert_eq!(error.kind, "cannot_isolate");
        assert!(error.message.contains("multi-repository workspace"), "{}", error.message);
        assert!(error.message.contains("read-only"), "{}", error.message);
        assert!(error.message.contains("no worktrees were created"), "{}", error.message);
        assert!(error.hint.contains("one repository") && error.hint.contains("git init"), "{}", error.hint);
        assert!(!tasks_root.exists(), "read-only rejection must not create worktree directories");

        let plain = state_dir.join("plain");
        fs::create_dir_all(&plain).unwrap();
        assert!(isolation_error(plain.to_str().unwrap()).is_none());

        let error = ensure_dispatch_isolation(&state_dir, &binding, false, "dp_dirty", true, true).unwrap_err();
        assert_eq!(error.kind, "cannot_isolate");
        assert!(error.message.contains("multi-repository workspace"), "{}", error.message);
        assert!(error.message.contains("--from-dirty"), "{}", error.message);
        assert!(error.message.contains("no worktrees were created"), "{}", error.message);
        assert!(!tasks_root.exists(), "--from-dirty rejection must not create worktree directories");

        let snapshots_repo = binding_cwd(&binding).join("group/A2");
        run_git(&snapshots_repo, &["config", "herdr2.pairDelivery", "snapshots"]);
        let error = ensure_dispatch_isolation(&state_dir, &binding, false, "dp_snap", true, false).unwrap_err();
        assert_eq!(error.kind, "cannot_isolate");
        assert!(error.message.contains("commit-mode delivery"), "{}", error.message);
        assert!(error.message.contains("group/A2"), "{}", error.message);
        assert!(error.message.contains("no worktrees were created"), "{}", error.message);
        assert!(!tasks_root.exists(), "snapshot-mode rejection must not create worktree directories");
    }

    fn binding_cwd(binding: &PairBinding) -> PathBuf {
        PathBuf::from(&binding.cwd)
    }

    #[test]
    fn single_repo_commit_dispatch_is_unchanged() {
        let scratch = Scratch::new("single");
        let repo = scratch.path.join("repo");
        let state_dir = scratch.path.join("state");
        fs::create_dir_all(&state_dir).unwrap();
        let head = init_repo(&repo);
        let binding = binding_for(&repo);

        let decision = ensure_dispatch_isolation(&state_dir, &binding, false, "dp_single", true, false).unwrap();
        assert!(decision.freshly_created);
        assert!(!decision.continuing);
        assert!(decision.ctx.multi_repo_manifest.is_none());
        assert_eq!(decision.ctx.task_branch.as_deref(), Some("herdr2/task/dp_single"));
        assert_eq!(decision.ctx.base_commit, head);
        assert_eq!(decision.ctx.exec_subdir, "");
        assert_eq!(decision.ctx.repo_root, repo.canonicalize().unwrap());
        assert!(decision.ctx.worktree_dir.starts_with(state_dir.canonicalize().unwrap()));
        assert_eq!(run_git(&decision.ctx.worktree_dir, &["rev-parse", "HEAD"]), head);
        assert_eq!(run_git(&decision.ctx.worktree_dir, &["branch", "--show-current"]), "herdr2/task/dp_single");
    }
    #[tokio::test]
    async fn prepare_checkout_retires_old_multi_repo_checkout_for_new_task() {
        use crate::pair::isolation::ensure_dispatch_isolation;
        use crate::pair::store;
        use crate::pair::types::PairStateFile;
        use crate::paths::Paths;

        let scratch = Scratch::new("new-task-retire");
        let workspace = scratch.path.join("workspace");
        let state_root = scratch.path.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state_root).unwrap();
        init_repo(&workspace.join("A1"));
        init_repo(&workspace.join("group/A2"));
        let paths = Paths {
            socket: scratch.path.join("core.sock"),
            holder_socket: scratch.path.join("holder.sock"),
            state: state_root.clone(),
            config: scratch.path.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let pair_dir = state_root.join("pair");
        fs::create_dir_all(&pair_dir).unwrap();
        let pair_dir = pair_dir.canonicalize().unwrap();
        let binding = binding_for(&workspace);
        let old = ensure_dispatch_isolation(&pair_dir, &binding, false, "dp_old_task", true, false).unwrap();
        let old_manifest = old.ctx.multi_repo_manifest.clone().unwrap();
        // Leave committed progress on the old checkout so retention must preserve it.
        fs::write(old_manifest.repos[0].worktree_path.join("old.txt"), "old work\n").unwrap();
        run_git(&old_manifest.repos[0].worktree_path, &["add", "old.txt"]);
        run_git(&old_manifest.repos[0].worktree_path, &["commit", "-m", "old commit"]);

        let session_root = old_manifest.session_root.to_string_lossy().into_owned();
        let mut updated = binding.clone();
        updated.active_worktree = Some(session_root.clone());
        updated.active_worktree_base = Some(old.ctx.base_commit.clone());
        updated.active_worktree_branch = Some(old.ctx.target_branch.clone());
        updated.active_worktree_subdir = Some(String::new());
        updated.multi_repo_manifest = Some(old_manifest.clone());
        updated.history.push(crate::pair::types::PairDispatchRecord {
            id: "dp_old_task".into(),
            task_id: Some("dp_old_task".into()),
            worktree: Some(session_root.clone()),
            status: "done".into(),
            delivery: Some("commits".into()),
            ..Default::default()
        });
        let mut state = PairStateFile::default();
        state.bindings.insert(binding.main_addr.clone(), updated.clone());
        let state_path = store::state_path_from_state_dir(&paths.state);
        fs::create_dir_all(state_path.parent().unwrap()).unwrap();
        store::save_state(&state_path, &state).unwrap();
        let runtime = crate::pair::PairRuntime::open(&paths).unwrap();
        let (new_binding, decision) =
            runtime.prepare_checkout(updated, true, "dp_new_task", true, false).await.unwrap();
        assert!(decision.freshly_created);
        let new_manifest = decision.ctx.multi_repo_manifest.clone().unwrap();
        assert_eq!(new_manifest.task_id, "dp_new_task");
        assert_eq!(new_binding.active_worktree.as_deref(), Some(new_manifest.session_root.to_string_lossy().as_ref()));
        assert_eq!(new_binding.multi_repo_manifest.as_ref(), Some(&new_manifest));

        // The old checkout remains on disk and is tracked as a pending retirement, not lost.
        assert!(old_manifest.session_root.is_dir());
        for entry in &old_manifest.repos {
            assert!(entry.worktree_path.is_dir());
            assert!(branch_count_for_task(&entry.origin_root, "dp_old_task") == 1);
            assert!(branch_count_for_task(&entry.origin_root, "dp_new_task") == 1);
        }
        {
            let inner = runtime.inner.lock().unwrap();
            let retired = inner.state.retired_worktrees.get(&session_root).expect("old checkout retirement");
            assert_eq!(retired.state, crate::pair::retention::RetentionState::Pending);
            assert_eq!(retired.multi_repo_manifest.as_ref(), Some(&old_manifest));
            assert_eq!(
                inner.state.bindings[&binding.main_addr].active_worktree.as_deref(),
                Some(new_manifest.session_root.to_string_lossy().as_ref())
            );
        }
    }

    #[test]
    fn new_task_refuses_dirty_retained_multi_repo_checkout_without_creating_checkout() {
        let (_scratch, _workspace, state_dir, mut binding, _heads) = setup("new-task-dirty");
        let old = ensure_dispatch_isolation(&state_dir, &binding, false, "dp_old_dirty", true, false).unwrap();
        let old_manifest = old.ctx.multi_repo_manifest.clone().unwrap();
        let session_root = old_manifest.session_root.to_string_lossy().into_owned();
        binding.active_worktree = Some(session_root.clone());
        binding.active_worktree_base = Some(old.ctx.base_commit.clone());
        binding.active_worktree_branch = Some(old.ctx.target_branch.clone());
        binding.active_worktree_subdir = Some(String::new());
        binding.multi_repo_manifest = Some(old_manifest.clone());
        binding.history.push(crate::pair::types::PairDispatchRecord {
            id: "dp_old_dirty".into(),
            task_id: Some("dp_old_dirty".into()),
            worktree: Some(session_root.clone()),
            status: "changes_requested".into(),
            delivery: Some("commits".into()),
            ..Default::default()
        });
        let dirty = old_manifest.repos[1].worktree_path.join("dirty.txt");
        fs::write(&dirty, "uncommitted\n").unwrap();
        let error = ensure_dispatch_isolation(&state_dir, &binding, true, "dp_new_dirty", true, false).unwrap_err();
        assert_eq!(error.kind, "worktree_protected");
        assert!(error.message.contains("uncommitted"), "{}", error.message);
        assert!(error.message.contains("group/A2"), "{}", error.message);
        let tasks_root = state_dir.join("worktrees").join("tasks");
        let new_roots: Vec<_> = fs::read_dir(&tasks_root)
            .unwrap()
            .flatten()
            .flat_map(|tag| fs::read_dir(tag.path()).unwrap().flatten())
            .filter(|entry| entry.file_name() == "dp_new_dirty")
            .collect();
        assert!(new_roots.is_empty(), "dirty retained checkout must not create a new task checkout");
        assert!(old_manifest.session_root.is_dir());
    }

    #[test]
    fn eager_bind_prepares_preflight_checkout_reused_by_first_dispatch_and_cleaned() {
        let (_scratch, workspace, state_dir, binding, _heads) = setup("eager-bind");
        let pre = ensure_bind_isolation(&state_dir, &binding, "bind_pre").unwrap();
        assert!(pre.freshly_created);
        assert!(!pre.continuing);
        let manifest = pre.ctx.multi_repo_manifest.clone().expect("preflight manifest");
        assert_eq!(manifest.task_id, "bind_pre");
        assert_eq!(manifest.workspace_root, workspace);
        assert_eq!(pre.ctx.worktree_dir, manifest.session_root);
        assert_eq!(pre.ctx.exec_cwd(), manifest.session_root);
        assert_eq!(
            crate::worktree::multi_repo::task::validate_multi_repo_task_checkout(&manifest.session_root).unwrap(),
            manifest
        );
        assert!(pre.ctx.notice.contains("Prepared isolated multi-repository aggregate checkout"));
        for entry in &manifest.repos {
            assert_eq!(worktree_count(&entry.origin_root), 2, "one verified worktree per repository");
            assert_eq!(branch_count_for_task(&entry.origin_root, "bind_pre"), 1);
            assert_eq!(worktree_count(&entry.origin_root), 2);
        }

        let session_root = manifest.session_root.to_string_lossy().into_owned();
        let mut prepared = binding;
        prepared.active_worktree = Some(session_root.clone());
        prepared.active_worktree_base = Some(pre.ctx.base_commit.clone());
        prepared.active_worktree_branch = Some(pre.ctx.target_branch);
        prepared.active_worktree_subdir = Some(String::new());
        prepared.multi_repo_manifest = Some(manifest.clone());
        assert_eq!(
            crate::pair::isolation::effective_task_id(&prepared, &session_root, false, "dp_first"),
            "bind_pre",
            "first dispatch adopts the preflight task branches"
        );

        // First formal commit-mode dispatch reuses the verified preflight checkout.
        let dispatch = ensure_dispatch_isolation(&state_dir, &prepared, false, "dp_first", true, false).unwrap();
        assert!(!dispatch.freshly_created);
        assert!(!dispatch.continuing);
        assert_eq!(dispatch.ctx.worktree_dir, manifest.session_root);
        assert_eq!(dispatch.ctx.multi_repo_manifest.as_ref(), Some(&manifest));
        for entry in &manifest.repos {
            assert_eq!(worktree_count(&entry.origin_root), 2, "dispatch must not recreate worktrees");
            assert_eq!(branch_count_for_task(&entry.origin_root, "bind_pre"), 1);
            assert_eq!(branch_count_for_task(&entry.origin_root, "dp_first"), 0);
        }

        // Rebinding/binding reuse also accepts the same verified checkout.
        let bind_again = ensure_bind_isolation(&state_dir, &prepared, "bind_again").unwrap();
        assert!(!bind_again.freshly_created);
        assert_eq!(bind_again.ctx.worktree_dir, manifest.session_root);

        // Clean retirement/cleanup releases every worktree and Core-owned task branch.
        let released =
            crate::worktree::multi_repo::task::cleanup_multi_repo_task_checkout(&manifest.session_root).unwrap();
        assert_eq!(released, vec!["A1".to_string(), "group/A2".to_string()]);
        for entry in &manifest.repos {
            assert!(!entry.worktree_path.exists());
            assert_eq!(worktree_count(&entry.origin_root), 1);
            assert_eq!(branch_count_for_task(&entry.origin_root, "bind_pre"), 0);
        }
        assert!(!manifest.session_root.exists());
    }

    #[test]
    fn eager_bind_and_first_dispatch_protect_dirty_preflight_checkout() {
        let (_scratch, _workspace, state_dir, binding, _heads) = setup("eager-bind-dirty");
        let pre = ensure_bind_isolation(&state_dir, &binding, "bind_dirty").unwrap();
        let manifest = pre.ctx.multi_repo_manifest.clone().unwrap();
        let dirty = manifest.repos[0].worktree_path.join("dirty.txt");
        fs::write(&dirty, "uncommitted\n").unwrap();
        let session_root = manifest.session_root.to_string_lossy().into_owned();
        let mut prepared = binding;
        prepared.active_worktree = Some(session_root);
        prepared.active_worktree_base = Some(pre.ctx.base_commit.clone());
        prepared.active_worktree_branch = Some(pre.ctx.target_branch);
        prepared.active_worktree_subdir = Some(String::new());
        prepared.multi_repo_manifest = Some(manifest.clone());

        let error = ensure_dispatch_isolation(&state_dir, &prepared, false, "dp_dirty", true, false).unwrap_err();
        assert_eq!(error.kind, "worktree_protected");
        assert!(error.message.contains("dirty.txt") || error.message.contains("uncommitted"), "{}", error.message);
        for entry in &manifest.repos {
            assert_eq!(worktree_count(&entry.origin_root), 2, "dirty preflight must not create new worktrees");
            assert_eq!(branch_count_for_task(&entry.origin_root, "dp_dirty"), 0);
        }
        let error = ensure_bind_isolation(&state_dir, &prepared, "bind_again_dirty").unwrap_err();
        assert_eq!(error.kind, "worktree_protected");
        assert!(
            error.message.contains("uncommitted") || error.message.contains("dirty or unverified"),
            "{}",
            error.message
        );
    }
}
