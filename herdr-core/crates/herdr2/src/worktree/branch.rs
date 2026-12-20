//! Task-branch delivery for normal Git Pair dispatches (default mode).
//!
//! The worker commits each round on a Core-owned task branch under `refs/heads/herdr2/task/…`
//! and reports the resulting HEAD. Core never stages, commits, cleans or rewrites anything in
//! the task worktree: the branch itself is the retention reference for the reviewed candidate,
//! rework appends commits, and every verification failure is an explicit, actionable error the
//! worker (or, during takeover, the main agent) must correct.

use super::{Candidate, dirty_paths, git, git_head_of, git_z, require_branch_name, require_hex_sha};
use std::path::Path;

/// Per-repository delivery mode selector. `commits` (default) requires a clean owner checkout
/// and task-branch commit delivery; `snapshots` keeps the legacy tree-pin + delta-apply flow.
pub const PAIR_DELIVERY_CONFIG_KEY: &str = "herdr2.pairDelivery";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeliveryMode {
    Commits,
    Snapshots,
}

pub(crate) fn delivery_mode(repo_root: &Path) -> Result<DeliveryMode, String> {
    let value = git(repo_root, &["config", "--default", "commits", "--get", PAIR_DELIVERY_CONFIG_KEY], &[])?;
    match value.to_ascii_lowercase().as_str() {
        "commits" => Ok(DeliveryMode::Commits),
        "snapshots" | "snapshot" => Ok(DeliveryMode::Snapshots),
        _ => Err(format!("invalid {PAIR_DELIVERY_CONFIG_KEY}: expected commits or snapshots")),
    }
}

/// Core-owned branch name for one task (`herdr2/task/<task id>`). Task ids come from
/// `rand_id`, so only safe ref components are accepted — anything else is rejected.
pub(crate) fn task_branch_name(task_id: &str) -> Result<String, String> {
    let ok = !task_id.is_empty()
        && task_id.len() <= 128
        && task_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !ok {
        return Err(format!("invalid task id for a task branch: {task_id:?}"));
    }
    let name = format!("herdr2/task/{task_id}");
    require_branch_name(&name)?;
    Ok(name)
}

/// Reason the OWNER checkout blocks a new commit-mode dispatch, when it does: any in-progress
/// Git operation, and any staged, unstaged or untracked (non-ignored) path. Core only blocks;
/// reviewing, informing the user and committing local work is the main agent's job. A failed
/// status inspection is NOT treated as clean.
pub(crate) fn owner_dirty_reason(repo_root: &Path) -> Option<String> {
    if let Err(e) = super::refuse_in_progress(repo_root) {
        return Some(e);
    }
    let dirty = match dirty_paths(repo_root) {
        Ok(dirty) => dirty,
        Err(e) => return Some(format!("owner checkout status could not be verified: {e}")),
    };
    let total = dirty.tracked.len() + dirty.untracked.len();
    if total == 0 {
        return None;
    }
    let sample: Vec<String> = dirty.iter().take(8).cloned().collect();
    Some(format!(
        "{} dirty path(s) in the owner checkout ({}{}): staged, unstaged and untracked files block commit-mode dispatch",
        total,
        sample.join(", "),
        if total > sample.len() { " …" } else { "" }
    ))
}

/// Switches an owned worktree from a concluded task onto a fresh task branch at `new_base`.
///
/// Independent of the legacy snapshot refresh: NO recovery snapshot, bridge commit or tree
/// clearing — both the owner and the worktree must be verifiably clean, the directory must be
/// this daemon's registered worktree, HEAD must be detached or on a Core-owned task branch,
/// and ignore-rule exposure is guarded. Only then a create-only `checkout -b
/// --no-overwrite-ignore` runs. Any refusal leaves the worktree completely untouched.
pub(crate) fn switch_task_branch(root: &Path, dir: &Path, new_base: &str, task_id: &str) -> Result<String, String> {
    let branch = task_branch_name(task_id)?;
    require_hex_sha("base commit", new_base)?;
    super::validate_owned_worktree(root, dir)?;
    if let Some(reason) = owner_dirty_reason(root) {
        return Err(format!("cannot start a task-branch task: {reason}"));
    }
    if let Err(e) = super::refuse_in_progress(dir) {
        return Err(format!("worktree {} has a Git operation in progress: {e}", dir.display()));
    }
    let dirty = dirty_paths(dir)?;
    let total = dirty.tracked.len() + dirty.untracked.len();
    if total > 0 {
        let sample: Vec<String> = dirty.iter().take(8).cloned().collect();
        return Err(format!(
            "worktree {} still holds {} uncommitted path(s) from the previous task ({}{}); commit or remove them first — Core never clears task worktrees",
            dir.display(),
            total,
            sample.join(", "),
            if total > sample.len() { " …" } else { "" }
        ));
    }
    if let Some(sym) = git(dir, &["symbolic-ref", "-q", "HEAD"], &[]).ok().filter(|s| !s.is_empty())
        && !sym.starts_with("refs/heads/herdr2/task/")
    {
        return Err(format!(
            "worktree {} HEAD is attached to {sym}, which this daemon does not own; refusing to switch tasks",
            dir.display()
        ));
    }
    super::reuse::ignore_exposure_guard(dir, new_base)?;
    let refname = format!("refs/heads/{branch}");
    if let Ok(existing) = git(dir, &["rev-parse", "--verify", "--quiet", &refname], &[]) {
        return Err(format!("task branch {branch} already exists at {existing}; task ids must be unique per task"));
    }
    git(dir, &["checkout", "--no-overwrite-ignore", "-b", &branch, new_base], &[])
        .map_err(|e| format!("worktree {} refused the switch to task branch {branch}: {e}", dir.display()))?;
    if git_head_of(dir)? != new_base || git(dir, &["symbolic-ref", "-q", "HEAD"], &[])? != refname {
        return Err(format!("worktree {} did not land on task branch {branch} at {new_base}", dir.display()));
    }
    // The previous task branch is intentionally KEPT (merged or not): reclaiming refs by name
    // prefix alone is unsafe, and retained branches are cheap. `pair refs` inventories them.
    super::reuse::write_active_base(dir, new_base);
    Ok(branch)
}

/// Adopts a legacy detached worktree (or re-attaches after restart) onto its task branch at
/// the CURRENT HEAD, keeping any uncommitted edits in place. Used for continuing dispatches.
pub(crate) fn adopt_task_branch(dir: &Path, task_id: &str) -> Result<Option<String>, String> {
    let branch = task_branch_name(task_id)?;
    let refname = format!("refs/heads/{branch}");
    if head_on_branch(dir, &branch)? {
        return Ok(None);
    }
    if let Ok(sym) = git(dir, &["symbolic-ref", "-q", "HEAD"], &[])
        && !sym.is_empty()
        && !sym.starts_with("refs/heads/herdr2/task/")
    {
        return Err(format!("worktree {} HEAD is attached to {sym}, which this daemon does not own", dir.display()));
    }
    if let Ok(existing) = git(dir, &["rev-parse", "--verify", "--quiet", &refname], &[]) {
        // A branch for this task exists but HEAD is not on it: never guess, fail closed.
        return Err(format!(
            "task branch {branch} exists at {existing} but the worktree HEAD is elsewhere; inspect the worktree before continuing"
        ));
    }
    let head = git_head_of(dir)?;
    git(dir, &["checkout", "--no-overwrite-ignore", "-b", &branch, &head], &[])
        .map_err(|e| format!("failed adopting task branch {branch} in {}: {e}", dir.display()))?;
    if !head_on_branch(dir, &branch)? {
        return Err(format!("task branch {branch} adoption did not attach HEAD"));
    }
    Ok(Some(branch))
}

/// Creates the task branch at `base` (create-only) and checks it out without touching ignored
/// files. Used right after a fresh detached worktree was created at `base`.
pub(crate) fn open_task_branch(dir: &Path, base: &str, task_id: &str) -> Result<String, String> {
    let branch = task_branch_name(task_id)?;
    require_hex_sha("base commit", base)?;
    let refname = format!("refs/heads/{branch}");
    if let Ok(existing) = git(dir, &["rev-parse", "--verify", "--quiet", &refname], &[]) {
        return Err(format!("task branch {branch} already exists at {existing}; task ids must be unique per task"));
    }
    git(dir, &["branch", &branch, base], &[])?;
    checkout_task_branch(dir, &branch)?;
    Ok(branch)
}

fn checkout_task_branch(dir: &Path, branch: &str) -> Result<(), String> {
    git(dir, &["checkout", "--no-overwrite-ignore", branch], &[])
        .map_err(|e| format!("failed checking out task branch {branch}: {e}"))?;
    if !head_on_branch(dir, branch)? {
        return Err(format!("task branch {branch} checkout did not attach HEAD"));
    }
    Ok(())
}

/// A detached checkout has an empty current branch. Propagate Git errors.
pub(crate) fn head_on_branch(dir: &Path, branch: &str) -> Result<bool, String> {
    require_branch_name(branch)?;
    Ok(git(dir, &["branch", "--show-current"], &[])? == branch)
}

/// An ancestor has no commits outside the history of its descendant.
pub(crate) fn is_ancestor(dir: &Path, ancestor: &str, descendant: &str) -> Result<bool, String> {
    require_hex_sha("ancestor", ancestor)?;
    require_hex_sha("descendant", descendant)?;
    Ok(git(dir, &["rev-list", "-1", ancestor, "--not", descendant], &[])?.is_empty())
}

/// Reason a task worktree is NOT in a clean settled state, when it is not: an in-progress Git
/// operation or any staged/unstaged/untracked (non-ignored) path.
pub(crate) fn clean_worktree_reason(dir: &Path) -> Option<String> {
    if let Err(e) = super::refuse_in_progress(dir) {
        return Some(e);
    }
    let dirty = match dirty_paths(dir) {
        Ok(dirty) => dirty,
        Err(e) => return Some(format!("worktree status could not be verified: {e}")),
    };
    let total = dirty.tracked.len() + dirty.untracked.len();
    if total == 0 {
        return None;
    }
    let sample: Vec<String> = dirty.iter().take(8).cloned().collect();
    Some(format!(
        "{} uncommitted path(s) ({}{})",
        total,
        sample.join(", "),
        if total > sample.len() { " …" } else { "" }
    ))
}

/// Direct pre-integration verification of a pinned task-branch candidate against its worktree:
/// the task branch must be checked out, its HEAD must be EXACTLY the pinned commit (identical
/// trees under different SHAs are rejected — history identity matters), the worktree must be
/// clean and no Git operation may be in progress. Replaces tree-snapshot drift checks, so no
/// temporary `git add -A` index is ever built for this path.
pub(crate) fn verify_task_branch_delivery(dir: &Path, candidate: &Candidate) -> Result<(), String> {
    candidate.validate()?;
    let Some(branch) = candidate.branch.as_deref() else {
        return Err("candidate is not a task-branch delivery".into());
    };
    if let Some(reason) = clean_worktree_reason(dir) {
        return Err(format!("task worktree is not settled: {reason}"));
    }
    if !head_on_branch(dir, branch)? {
        return Err(format!(
            "task worktree left the task branch {branch}; it must be checked out there for integration"
        ));
    }
    let head = git_head_of(dir)?;
    if head != candidate.commit {
        return Err(format!(
            "task branch HEAD moved to {head} but the pinned candidate is {} (identical content under a different SHA is not accepted); re-review the new tip or reject for rework",
            candidate.commit
        ));
    }
    Ok(())
}

/// Read-only explorations reuse the legacy (detached) refresh flow, which refuses an attached
/// HEAD. A concluded commit-mode checkout sitting on its Core-owned task branch with a CLEAN
/// worktree is detached in place (same commit, no file content changes) before that flow runs.
/// Returns whether a detach happened.
pub(crate) fn detach_readonly(dir: &Path) -> Result<bool, String> {
    let sym = git(dir, &["branch", "--show-current"], &[])?;
    if sym.is_empty() {
        return Ok(false);
    }
    if !sym.starts_with("herdr2/task/") {
        return Err(format!("worktree {} HEAD is attached to {sym}, which this daemon does not own", dir.display()));
    }
    if let Some(reason) = clean_worktree_reason(dir) {
        return Err(format!(
            "worktree {} cannot be inspected read-only while its task branch holds uncommitted work: {reason}",
            dir.display()
        ));
    }
    git(dir, &["checkout", "--detach", "HEAD"], &[])
        .map_err(|e| format!("failed detaching the settled task branch in {}: {e}", dir.display()))?;
    Ok(true)
}

/// Verifies the worker's task-branch delivery and pins it as the reviewed candidate.
///
/// The candidate is the REAL branch HEAD — a strictly linear chain of worker commits on `base` —
/// and the task branch ref is its retention. Fails closed (no partial candidate) when the worker
/// left the task branch, left uncommitted changes behind (`lenient` keeps interrupted turns'
/// partial work reviewable), produced merge commits, rewound the branch to the base discarding
/// delivered work, rewrote previously delivered history, or detached from `base`. Core never
/// repairs any of these itself.
pub(crate) fn pin_branch_candidate(
    worktree_dir: &Path,
    base_commit: &str,
    target_branch: &str,
    branch: &str,
    prev_commit: Option<&str>,
    lenient: bool,
) -> Result<Option<Candidate>, String> {
    require_branch_name(target_branch)?;
    require_branch_name(branch)?;
    require_hex_sha("base commit", base_commit)?;
    if let Some(prev) = prev_commit {
        require_hex_sha("previous candidate commit", prev)?;
    }
    if !head_on_branch(worktree_dir, branch)? {
        return Err(format!(
            "delivery left the task branch {branch}: switch back to it (never commit elsewhere) and finish the turn there"
        ));
    }
    let env = &[("GIT_OPTIONAL_LOCKS", "0")];
    if !git_z(worktree_dir, &["ls-files", "--unmerged", "-z"], env)?.is_empty() {
        return Err("conflicted (unmerged) files remain in the task worktree; resolve them first".into());
    }
    if !lenient {
        let dirty = dirty_paths(worktree_dir)?;
        let total = dirty.tracked.len() + dirty.untracked.len();
        if total > 0 {
            let sample: Vec<String> = dirty.iter().take(8).cloned().collect();
            return Err(format!(
                "dirty delivery: {} uncommitted path(s) remain ({}{}); commit them on task branch {branch} or remove them, then finish the turn",
                total,
                sample.join(", "),
                if total > sample.len() { " …" } else { "" }
            ));
        }
    }
    let head = git_head_of(worktree_dir)?;
    if head == base_commit {
        if prev_commit.is_some() {
            return Err(format!(
                "task branch {branch} was reset back to the base {base_commit}, discarding previously delivered work; restore the delivered commits (they are still on the branch ref) and append fixes instead"
            ));
        }
        return Ok(None);
    }
    if !is_ancestor(worktree_dir, base_commit, &head)? {
        return Err(format!("task branch HEAD {head} no longer descends from base {base_commit}"));
    }
    if let Some(prev) = prev_commit
        && prev != head
        && !is_ancestor(worktree_dir, prev, &head)?
    {
        return Err(format!(
            "previously delivered commit {prev} is not an ancestor of HEAD {head}: history was rewritten instead of appended; append commits on the same branch"
        ));
    }
    // Strictly linear chain: every commit in the range base..head (excludes everything
    // reachable from the base — the range syntax, not a two-commit rev-list) must have
    // exactly one parent, so merge commits are rejected outright.
    let range = format!("{base_commit}..{head}");
    let parents_lines = git(worktree_dir, &["rev-list", "--parents", &range], &[])?;
    let mut count = 0usize;
    for line in parents_lines.lines() {
        count += 1;
        if line.split_whitespace().count() != 2 {
            let sha = line.split_whitespace().next().unwrap_or("?");
            return Err(format!(
                "task branch {branch} contains a merge commit ({sha}); keep the chain linear (rebase or cherry-pick instead)"
            ));
        }
    }
    if count == 0 {
        return Err(format!("task branch {branch} has no commits since base {base_commit}"));
    }
    let tree = git(worktree_dir, &["rev-parse", &format!("{head}^{{tree}}")], &[])?;
    let changed_files = super::changed_files_between(worktree_dir, base_commit, &tree)?;
    Ok(Some(Candidate {
        provider_repos: Default::default(),
        multi_repo: None,
        base_commit: base_commit.to_string(),
        snapshot_parent: None,
        commit: head,
        tree,
        target_branch: target_branch.to_string(),
        branch: Some(branch.to_string()),
        changed_files,
    }))
}
