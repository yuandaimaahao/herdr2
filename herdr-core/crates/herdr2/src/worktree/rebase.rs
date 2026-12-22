#![allow(dead_code)]
//! Read-only merge preflight diagnostics and the isolated task-branch rebase engine.
//!
//! [`preflight_merge`] answers "what happens if this candidate met today's target branch?"
//! without touching any working tree, index or ref: it lists the commits the target gained
//! since the candidate base, the overlapping changed paths, and runs a real in-memory merge
//! (`git merge-tree --write-tree`) to separate cleanly mergeable overlap from true textual
//! conflicts. It powers the enriched [`super::MergeOutcome::ManualRequired`] diagnostics.
//!
//! [`rebase_branch_in_worktree`] moves a retained worker task branch onto a new base strictly
//! inside its own isolated worktree — never the owner checkout. A recovery ref keeps the
//! pre-rebase tip reachable; conflicts either abort back to the old tip or leave the rebase
//! paused so an agent can resolve and continue. [`abort_rebase_in_worktree`] cleanly aborts
//! a paused rebase.
//!
//! Both entry points fail closed: object ids and branch names are validated before any Git
//! invocation, and every mutation is confined to the checkout passed in.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{
    Candidate, ChangedFile, MergeOutcome, actor_env, changed_files_between, checked_out_branch, git, git_z,
    refuse_in_progress, require_branch_name, require_hex_sha,
};

/// Hidden ref namespace retaining pre-rebase task-branch tips for recovery.
pub const RECOVERY_REF_PREFIX: &str = "refs/herdr2/recovery/";

/// Maximum number of ahead commits listed in a preflight report.
const AHEAD_LIMIT: usize = 20;

/// One commit the target branch gained since the candidate's base.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AheadCommit {
    pub sha: String,
    pub subject: String,
}

/// Read-only diagnosis of integrating a candidate into the current target branch tip.
/// Produced without mutating anything; `conflict_files` comes from a real in-memory merge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergePreflight {
    /// Current commit the target branch points at.
    pub target_head: String,
    /// Up to 20 commits `base_commit..target_head` in `git log` order (newest first).
    pub ahead_commits: Vec<AheadCommit>,
    /// Sorted paths changed on BOTH sides since the base (may still merge cleanly).
    pub overlapping_files: Vec<String>,
    /// Whether the in-memory trial merge of `target_head` and `source_commit` is conflict-free.
    pub clean_mergeable: bool,
    /// Sorted paths with true textual conflicts (empty when cleanly mergeable).
    pub conflict_files: Vec<String>,
}

/// Outcome of an isolated task-branch rebase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RebaseOutcome {
    /// The task branch tip was replayed onto `new_base` (a strictly linear chain).
    Clean {
        old_head: String,
        new_head: String,
        new_tree: String,
        old_base: String,
        new_base: String,
        recovery_ref: String,
        changed_files: Vec<ChangedFile>,
    },
    /// The rebase hit conflicts. `aborted` reports whether the worktree was restored to
    /// `old_head` (true) or the conflict state was left paused for manual resolution (false).
    Conflict {
        old_head: String,
        old_base: String,
        onto_commit: String,
        recovery_ref: String,
        conflict_files: Vec<String>,
        aborted: bool,
        reason: String,
    },
}

/// Builds the enriched `ManualRequired` outcome for a stale candidate base: a read-only
/// preflight against the current target HEAD, with `files` listing the conflicting paths when
/// known (falling back to the merely overlapping ones). Best effort — diagnostics failures
/// still yield the plain stale-base refusal.
pub(crate) fn stale_base_outcome(repo: &Path, candidate: &Candidate, head: &str) -> MergeOutcome {
    let preflight = preflight_merge(repo, &candidate.base_commit, &candidate.target_branch, &candidate.commit).ok();
    let files = preflight
        .as_ref()
        .map(|p| if p.conflict_files.is_empty() { p.overlapping_files.clone() } else { p.conflict_files.clone() })
        .unwrap_or_default();
    MergeOutcome::ManualRequired {
        reason: format!("stale base: HEAD moved to {head} since {}", candidate.base_commit),
        files,
        preflight,
    }
}

/// Diagnoses a trial merge of `source_commit` into `target_branch`'s current tip, purely
/// read-only. When the installed Git predates `merge-tree --write-tree` (2.38), the result
/// degrades to path-overlap heuristics instead of failing.
pub fn preflight_merge(
    repo_root: &Path,
    base_commit: &str,
    target_branch: &str,
    source_commit: &str,
) -> Result<MergePreflight, String> {
    require_hex_sha("base commit", base_commit)?;
    require_hex_sha("source commit", source_commit)?;
    require_branch_name(target_branch)?;
    let target_head = git(repo_root, &["rev-parse", "--verify", &format!("refs/heads/{target_branch}")], &[])
        .map_err(|e| format!("target branch {target_branch} check failed: {e}"))?;
    require_hex_sha("target head", &target_head)?;

    let limit = AHEAD_LIMIT.to_string();
    let range = format!("{base_commit}..{target_head}");
    let ahead_commits = parse_ahead_commits(&git(repo_root, &["log", "--format=%H%x09%s", "-n", &limit, &range], &[])?);

    let mut candidate_files =
        git_z(repo_root, &["diff", "--name-only", "--no-renames", "-z", base_commit, source_commit], &[])?;
    let target_files =
        git_z(repo_root, &["diff", "--name-only", "--no-renames", "-z", base_commit, &target_head], &[])?;
    candidate_files.sort();
    let mut overlapping_files: Vec<String> = {
        let target: std::collections::BTreeSet<&str> = target_files.iter().map(String::as_str).collect();
        candidate_files.iter().filter(|f| target.contains(f.as_str())).cloned().collect()
    };
    overlapping_files.sort();
    overlapping_files.dedup();

    let args = ["merge-tree", "--write-tree", "--name-only", "--no-messages", target_head.as_str(), source_commit];
    let (ok, stdout, stderr) = git_raw(repo_root, &args, &[])?;
    let (clean_mergeable, conflict_files) = if ok {
        (true, Vec::new())
    } else {
        let combined = format!("{} {}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr));
        if combined.contains("unknown option") || combined.contains("usage: git merge-tree") {
            // Git < 2.38: no in-memory merge available; fall back to path-overlap heuristics.
            (overlapping_files.is_empty(), overlapping_files.clone())
        } else {
            // First output line is the (conflicted) merged tree OID; the rest name conflicts.
            let mut files: Vec<String> = String::from_utf8_lossy(&stdout)
                .lines()
                .skip(1)
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect();
            if files.is_empty() {
                return Err(format!("merge-tree failed without a conflict listing: {}", combined.trim()));
            }
            files.sort();
            files.dedup();
            (false, files)
        }
    };

    Ok(MergePreflight { target_head, ahead_commits, overlapping_files, clean_mergeable, conflict_files })
}

/// Rebases the task branch `branch` (checked out in `worktree_dir`) from `old_base` onto
/// `onto_commit`, strictly inside that worktree. Creates `refs/herdr2/recovery/<tag>` at the
/// pre-rebase tip first. On conflicts: aborts back to the old tip when `abort_on_conflict`,
/// otherwise leaves the rebase paused for manual resolution (finish or
/// [`abort_rebase_in_worktree`]).
pub fn rebase_branch_in_worktree(
    worktree_dir: &Path,
    branch: &str,
    old_base: &str,
    onto_commit: &str,
    recovery_tag: &str,
    abort_on_conflict: bool,
) -> Result<RebaseOutcome, String> {
    require_branch_name(branch)?;
    require_hex_sha("old base", old_base)?;
    require_hex_sha("onto commit", onto_commit)?;
    if let Some(reason) = super::branch::clean_worktree_reason(worktree_dir) {
        return Err(format!("worktree {} is dirty: {reason}", worktree_dir.display()));
    }
    refuse_in_progress(worktree_dir)?;
    let on_branch = checked_out_branch(worktree_dir);
    if on_branch.as_deref() != Some(branch) {
        return Err(format!(
            "HEAD is on {:?}, not {branch:?}; check out {branch} first",
            on_branch.unwrap_or_default()
        ));
    }
    let old_head = git(worktree_dir, &["rev-parse", "HEAD"], &[])?;
    require_hex_sha("worktree head", &old_head)?;
    if !super::branch::is_ancestor(worktree_dir, old_base, &old_head)? {
        return Err(format!("old base {old_base} is not an ancestor of the task branch tip {old_head}"));
    }
    let recovery_ref = format!("{RECOVERY_REF_PREFIX}{}", sanitize_recovery_tag(recovery_tag)?);
    git(worktree_dir, &["update-ref", &recovery_ref, &old_head], &[])?;

    let mut env: Vec<(&str, &str)> = actor_env();
    env.extend([("GIT_EDITOR", "true"), ("GIT_SEQUENCE_EDITOR", "true"), ("GIT_TERMINAL_PROMPT", "0")]);
    let args = ["rebase", "--onto", onto_commit, old_base, branch];
    let (ok, _stdout, stderr) = git_raw(worktree_dir, &args, &env)?;
    if ok {
        let new_head = git(worktree_dir, &["rev-parse", "HEAD"], &[])?;
        require_hex_sha("new head", &new_head)?;
        if checked_out_branch(worktree_dir).as_deref() != Some(branch) {
            return Err(format!("rebase finished but HEAD is no longer on {branch}"));
        }
        if !super::branch::is_ancestor(worktree_dir, onto_commit, &new_head)? {
            return Err(format!("rebase finished but {onto_commit} is not an ancestor of the new tip {new_head}"));
        }
        let new_tree = git(worktree_dir, &["rev-parse", &format!("{new_head}^{{tree}}")], &[])?;
        let changed_files = changed_files_between(worktree_dir, onto_commit, &new_tree)?;
        return Ok(RebaseOutcome::Clean {
            old_head,
            new_head,
            new_tree,
            old_base: old_base.to_string(),
            new_base: onto_commit.to_string(),
            recovery_ref,
            changed_files,
        });
    }

    // A non-zero exit either paused on conflicts or failed outright; tell them apart before
    // touching anything, so hard errors are reported instead of mistaken for conflicts.
    if !rebase_in_progress(worktree_dir) {
        return Err(format!("git rebase failed: {}", String::from_utf8_lossy(&stderr).trim()));
    }
    let conflict_files = conflicted_files(worktree_dir)?;
    if abort_on_conflict {
        if let Err(e) = git(worktree_dir, &["rebase", "--abort"], &env) {
            return Err(format!("rebase hit conflicts and `rebase --abort` failed ({e}); recover via {recovery_ref}"));
        }
        if git(worktree_dir, &["rev-parse", "HEAD"], &[])? != old_head {
            return Err(format!("rebase aborted but the worktree is not back at the old tip {old_head}"));
        }
    }
    Ok(RebaseOutcome::Conflict {
        old_head,
        old_base: old_base.to_string(),
        onto_commit: onto_commit.to_string(),
        recovery_ref,
        conflict_files,
        aborted: abort_on_conflict,
        reason: if abort_on_conflict {
            format!("rebase onto {onto_commit} hit conflicts; aborted back to the old tip")
        } else {
            format!("rebase onto {onto_commit} hit conflicts; left paused for manual resolution")
        },
    })
}

/// Rebases a detached checkout whose pinned candidate may still be a
/// synthetic commit while `HEAD` sits on `old_base` with a matching worktree.
/// Writes `refs/herdr2/recovery/<tag>` at `candidate_commit` before any mutation.
pub fn rebase_detached_in_worktree(
    worktree_dir: &Path,
    old_base: &str,
    candidate_commit: &str,
    onto_commit: &str,
    recovery_tag: &str,
    abort_on_conflict: bool,
) -> Result<RebaseOutcome, String> {
    require_hex_sha("old base", old_base)?;
    require_hex_sha("candidate commit", candidate_commit)?;
    require_hex_sha("onto commit", onto_commit)?;
    refuse_in_progress(worktree_dir)?;
    if checked_out_branch(worktree_dir).is_some() {
        return Err(format!("HEAD in {} is attached to a branch; refusing to move it", worktree_dir.display()));
    }
    if !super::branch::is_ancestor(worktree_dir, old_base, candidate_commit)? {
        return Err(format!("old base {old_base} is not an ancestor of candidate {candidate_commit}"));
    }
    let old_head = git(worktree_dir, &["rev-parse", "HEAD"], &[])?;
    require_hex_sha("worktree head", &old_head)?;
    let recovery_ref = format!("{RECOVERY_REF_PREFIX}{}", sanitize_recovery_tag(recovery_tag)?);
    git(worktree_dir, &["update-ref", &recovery_ref, candidate_commit], &[])?;
    align_detached_candidate(worktree_dir, old_base, candidate_commit, &old_head)?;

    let mut env: Vec<(&str, &str)> = actor_env();
    env.extend([("GIT_EDITOR", "true"), ("GIT_SEQUENCE_EDITOR", "true"), ("GIT_TERMINAL_PROMPT", "0")]);
    let (ok, _stdout, stderr) = git_raw(worktree_dir, &["rebase", "--onto", onto_commit, old_base, "HEAD"], &env)?;
    if ok {
        let new_head = git(worktree_dir, &["rev-parse", "HEAD"], &[])?;
        require_hex_sha("new head", &new_head)?;
        if checked_out_branch(worktree_dir).is_some() {
            return Err("rebase finished but HEAD is attached to a branch".into());
        }
        if !super::branch::is_ancestor(worktree_dir, onto_commit, &new_head)? {
            return Err(format!("rebase finished but {onto_commit} is not an ancestor of {new_head}"));
        }
        let new_tree = git(worktree_dir, &["rev-parse", &format!("{new_head}^{{tree}}")], &[])?;
        let changed_files = changed_files_between(worktree_dir, onto_commit, &new_tree)?;
        return Ok(RebaseOutcome::Clean {
            old_head: candidate_commit.to_string(),
            new_head,
            new_tree,
            old_base: old_base.to_string(),
            new_base: onto_commit.to_string(),
            recovery_ref,
            changed_files,
        });
    }
    if !rebase_in_progress(worktree_dir) {
        let _ = restore_detached(worktree_dir, candidate_commit);
        return Err(format!("git rebase failed: {}", String::from_utf8_lossy(&stderr).trim()));
    }
    let conflict_files = conflicted_files(worktree_dir)?;
    if abort_on_conflict {
        if let Err(e) = git(worktree_dir, &["rebase", "--abort"], &env) {
            return Err(format!("rebase hit conflicts and abort failed ({e}); recover via {recovery_ref}"));
        }
        restore_detached(worktree_dir, candidate_commit)?;
        if !live_matches_commit(worktree_dir, old_base, candidate_commit)? {
            return Err(format!("abort did not restore a workspace matching {candidate_commit}"));
        }
    }
    Ok(RebaseOutcome::Conflict {
        old_head: candidate_commit.to_string(),
        old_base: old_base.to_string(),
        onto_commit: onto_commit.to_string(),
        recovery_ref,
        conflict_files,
        aborted: abort_on_conflict,
        reason: if abort_on_conflict {
            format!("rebase onto {onto_commit} hit conflicts; aborted back to the candidate")
        } else {
            format!("rebase onto {onto_commit} hit conflicts; left paused for manual resolution")
        },
    })
}

/// Move a detached checkout onto `candidate_commit` only when the live tree already
/// matches that commit (the `pin_candidate` shape: HEAD still at `old_base`).
fn align_detached_candidate(dir: &Path, old_base: &str, candidate_commit: &str, old_head: &str) -> Result<(), String> {
    let matches = live_matches_commit(dir, old_base, candidate_commit)?;
    let dirty = super::branch::clean_worktree_reason(dir);
    if old_head == candidate_commit && dirty.is_none() {
        return Ok(());
    }
    if !matches {
        return Err(match dirty {
            Some(reason) => format!("worktree {} is dirty and does not match the candidate: {reason}", dir.display()),
            None => format!("worktree HEAD {old_head} does not match candidate {candidate_commit}"),
        });
    }
    restore_detached(dir, candidate_commit)
}

fn live_matches_commit(dir: &Path, base: &str, commit: &str) -> Result<bool, String> {
    let want = git(dir, &["rev-parse", &format!("{commit}^{{tree}}")], &[])?;
    let (live, _) = super::pin_tree(dir, base)?;
    Ok(live == want)
}

pub(crate) fn retain_commit(dir: &Path, commit: &str) -> Result<(), String> {
    require_hex_sha("candidate", commit)?;
    git(dir, &["update-ref", &super::candidate_ref_name(commit), commit], &[]).map(|_| ())
}

pub(crate) fn verify_ref(dir: &Path, rev: &str) -> Result<String, String> {
    if rev.starts_with('-') || rev.contains("..") {
        return Err(format!("refusing revision {rev}"));
    }
    git(dir, &["rev-parse", "--verify", rev], &[])
}

pub(crate) fn checkout_detached_force(dir: &Path, commit: &str) -> Result<(), String> {
    restore_detached(dir, commit)
}

fn restore_detached(dir: &Path, commit: &str) -> Result<(), String> {
    let mut env = actor_env();
    env.push(("GIT_TERMINAL_PROMPT", "0"));
    git(dir, &["checkout", "-f", "--detach", commit], &env)?;
    if checked_out_branch(dir).is_some() {
        return Err(format!("restore of {commit} left HEAD attached"));
    }
    if git(dir, &["rev-parse", "HEAD"], &[])? != commit {
        return Err(format!("failed to restore detached HEAD to {commit}"));
    }
    Ok(())
}

/// Aborts a paused conflict rebase inside `worktree_dir`, restoring the pre-rebase tip.
pub fn abort_rebase_in_worktree(worktree_dir: &Path) -> Result<(), String> {
    if !rebase_in_progress(worktree_dir) {
        return Err(format!("no rebase is in progress in {}", worktree_dir.display()));
    }
    let mut env: Vec<(&str, &str)> = actor_env();
    env.push(("GIT_TERMINAL_PROMPT", "0"));
    git(worktree_dir, &["rebase", "--abort"], &env)?;
    if rebase_in_progress(worktree_dir) {
        return Err("rebase --abort returned success but the sequencer is still present".into());
    }
    Ok(())
}

/// Runs git capturing stdout/stderr and success, for commands whose failure output IS data
/// (`merge-tree` conflict listings, `rebase` conflicts). Never feeds stdin.
fn git_raw(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<(bool, Vec<u8>, Vec<u8>), String> {
    let mut cmd = crate::platform::bg_command("git");
    crate::checkpoint::apply_safe_git_flags(&mut cmd);
    cmd.args(args).current_dir(dir).stdin(std::process::Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().map_err(|e| format!("failed to spawn git {}: {e}", args.join(" ")))?;
    Ok((out.status.success(), out.stdout, out.stderr))
}

fn parse_ahead_commits(raw: &str) -> Vec<AheadCommit> {
    raw.lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(sha, subject)| AheadCommit { sha: sha.trim().to_string(), subject: subject.to_string() })
        .collect()
}

/// Unmerged paths of a paused conflict state, sorted and deduplicated.
fn conflicted_files(dir: &Path) -> Result<Vec<String>, String> {
    let mut files = git_z(dir, &["diff", "--name-only", "--diff-filter=U", "-z"], &[])?;
    if files.is_empty() {
        // Fallback for index states the diff filter misses; each NUL-terminated entry is
        // `<mode> <sha> <stage>\t<path>`.
        let raw = git_z(dir, &["ls-files", "--unmerged", "-z"], &[])?;
        files = raw.iter().filter_map(|e| e.split_once('\t')).map(|(_, p)| p.to_string()).collect();
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn rebase_in_progress(dir: &Path) -> bool {
    let Ok(git_dir) = git(dir, &["rev-parse", "--absolute-git-dir"], &[]) else { return false };
    let gd = Path::new(&git_dir);
    gd.join("rebase-merge").exists() || gd.join("rebase-apply").exists()
}

/// Owner-repo helpers for the pair-level rebase driver (`pair/rebase.rs`): checked-out branch,
/// in-progress refusal, paused-rebase detection and unmerged path listing of an arbitrary
/// checkout. Thin wrappers over this module's private internals — no new behavior.
pub(crate) fn checked_out_branch_of(repo_root: &Path) -> Option<String> {
    super::checked_out_branch(repo_root)
}

pub(crate) fn refuse_in_progress_in(repo_root: &Path) -> Result<(), String> {
    super::refuse_in_progress(repo_root)
}

pub(crate) fn rebase_in_progress_in(dir: &Path) -> bool {
    rebase_in_progress(dir)
}

pub(crate) fn unmerged_files_in(dir: &Path) -> Result<Vec<String>, String> {
    conflicted_files(dir)
}

/// Repo-relative dirty paths (staged, unstaged and untracked) of a checkout, for callers
/// outside the worktree module (session isolation, merge-back preflight).
pub(crate) fn dirty_files_in(repo_root: &Path) -> Result<Vec<String>, String> {
    Ok(super::dirty_paths(repo_root)?.iter().cloned().collect())
}

/// Reduces a caller-supplied tag to a safe single ref component (no separators, no `..`,
/// no `.lock` suffix, bounded length).
fn sanitize_recovery_tag(tag: &str) -> Result<String, String> {
    let mut out = String::with_capacity(tag.len().min(64));
    let mut prev_dash = false;
    for ch in tag.trim().chars() {
        let keep = ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_');
        if !keep && prev_dash {
            continue;
        }
        prev_dash = !keep;
        if out.chars().count() >= 64 {
            break;
        }
        out.push(if keep { ch } else { '-' });
    }
    while out.contains("..") {
        out = out.replace("..", "-");
    }
    let out = out.trim_matches(['-', '.']).to_string();
    let out = out.strip_suffix(".lock").map_or_else(|| out.clone(), |s| format!("{s}-r"));
    if out.is_empty() {
        return Err("recovery tag reduces to an empty ref component".into());
    }
    require_branch_name(&out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{FileChange, branch as task_branch, create_at, merge_candidate, pin_candidate};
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
        assert!(
            out.status.success(),
            "git {args:?} in {} failed: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo(name: &str) -> PathBuf {
        let root = crate::test_tmp().join(format!("h2-rebase-{name}-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&root).unwrap();
        run(&root, &["init", "-b", "main"]);
        run(&root, &["config", "user.name", "Test"]);
        run(&root, &["config", "user.email", "test@example.com"]);
        root
    }

    fn write(path: &Path, contents: &str) {
        std::fs::write(path, contents).unwrap();
    }

    fn commit_all(dir: &Path, msg: &str) -> String {
        run(dir, &["add", "-A"]);
        run(dir, &["commit", "-m", msg]);
        run(dir, &["rev-parse", "HEAD"])
    }

    fn status(dir: &Path) -> String {
        let out = Command::new("git").args(["status", "--porcelain=v1", "-uall"]).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git status failed in {}", dir.display());
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    /// Adds a linked worktree of `root` checking out `branch`, outside the repo.
    fn add_worktree(root: &Path, branch: &str, name: &str) -> PathBuf {
        let parent = crate::test_tmp().join(format!("h2-rebase-wt-{name}-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&parent).unwrap();
        let wt = parent.join("wt");
        run(root, &["worktree", "add", &wt.to_string_lossy(), branch]);
        wt
    }

    #[test]
    fn recovery_tag_sanitizes_to_a_safe_component() {
        assert_eq!(sanitize_recovery_tag("round 7/fix..me.lock").unwrap(), "round-7-fix-me-r");
        assert_eq!(sanitize_recovery_tag("  tidy-tag_2 ").unwrap(), "tidy-tag_2");
        assert_eq!(sanitize_recovery_tag("///").unwrap_err(), "recovery tag reduces to an empty ref component");
        let long = "x".repeat(100) + " lock";
        assert!(sanitize_recovery_tag(&long).unwrap().chars().count() <= 64);
    }

    #[test]
    fn preflight_reports_disjoint_concurrent_work_as_clean() {
        let root = init_repo("disjoint");
        write(&root.join("f.txt"), "base\n");
        let base = commit_all(&root, "base");
        run(&root, &["checkout", "-b", "worker"]);
        write(&root.join("g.txt"), "worker\n");
        let source = commit_all(&root, "worker adds g");
        run(&root, &["checkout", "main"]);
        write(&root.join("h.txt"), "main\n");
        let older = commit_all(&root, "main adds h");
        write(&root.join("i.txt"), "main more\n");
        let head = commit_all(&root, "main adds i");
        let before = status(&root);

        let p = preflight_merge(&root, &base, "main", &source).unwrap();
        assert_eq!(p.target_head, head);
        assert!(p.clean_mergeable);
        assert!(p.overlapping_files.is_empty());
        assert!(p.conflict_files.is_empty());
        // git log order: newest first.
        assert_eq!(p.ahead_commits.len(), 2);
        assert_eq!(p.ahead_commits[0].sha, head);
        assert_eq!(p.ahead_commits[0].subject, "main adds i");
        assert_eq!(p.ahead_commits[1].sha, older);
        assert_eq!(p.ahead_commits[1].subject, "main adds h");
        assert_eq!(status(&root), before, "preflight must not touch the owner working tree");
    }

    #[test]
    fn preflight_flags_overlapping_files_without_conflict() {
        let root = init_repo("overlap");
        write(&root.join("f.txt"), "l1\nl2\nl3\n");
        let base = commit_all(&root, "base");
        run(&root, &["checkout", "-b", "worker"]);
        write(&root.join("f.txt"), "l1\nL2\nl3\n");
        let source = commit_all(&root, "worker edits l2");
        run(&root, &["checkout", "main"]);
        write(&root.join("f.txt"), "l1\nl2\nl3\nl4\n");
        commit_all(&root, "main appends l4");

        let p = preflight_merge(&root, &base, "main", &source).unwrap();
        assert!(p.clean_mergeable, "same-file disjoint hunk edits must merge cleanly");
        assert_eq!(p.overlapping_files, vec!["f.txt".to_string()]);
        assert!(p.conflict_files.is_empty());
        assert_eq!(p.ahead_commits.len(), 1);
    }

    #[test]
    fn preflight_reports_true_conflicts_without_touching_the_owner() {
        let root = init_repo("conflict");
        write(&root.join("f.txt"), "a\nb\nc\n");
        let base = commit_all(&root, "base");
        run(&root, &["checkout", "-b", "worker"]);
        write(&root.join("f.txt"), "a\nB\nc\n");
        let source = commit_all(&root, "worker edits b");
        run(&root, &["checkout", "main"]);
        write(&root.join("f.txt"), "a\nC\nc\n");
        let head = commit_all(&root, "main edits b");
        let before = status(&root);

        let p = preflight_merge(&root, &base, "main", &source).unwrap();
        assert!(!p.clean_mergeable);
        assert_eq!(p.conflict_files, vec!["f.txt".to_string()]);
        assert_eq!(status(&root), before, "the trial merge must leave the owner untouched");
        assert_eq!(run(&root, &["rev-parse", "HEAD"]), head);
    }

    #[test]
    fn rebase_moves_the_task_branch_and_keeps_a_recovery_ref() {
        let root = init_repo("rebase-clean");
        write(&root.join("f.txt"), "base\n");
        let base = commit_all(&root, "base");
        run(&root, &["checkout", "-b", "task"]);
        write(&root.join("g.txt"), "task\n");
        let first_task_commit = commit_all(&root, "task adds g");
        write(&root.join("g.txt"), "task updated\n");
        let old_head = commit_all(&root, "task updates g");
        run(&root, &["checkout", "main"]);
        write(&root.join("h.txt"), "main\n");
        let new_base = commit_all(&root, "main adds h");
        let wt = add_worktree(&root, "task", "clean");

        let outcome = rebase_branch_in_worktree(&wt, "task", &base, &new_base, "rec clean round", true).unwrap();
        let RebaseOutcome::Clean {
            old_head: oh,
            new_head,
            new_tree,
            old_base: ob,
            new_base: nb,
            recovery_ref,
            changed_files,
        } = outcome
        else {
            panic!("expected a clean rebase, got {outcome:?}");
        };
        assert_eq!(oh, old_head);
        assert_eq!(ob, base);
        assert_eq!(nb, new_base);
        assert_eq!(run(&root, &["rev-parse", &recovery_ref]), old_head, "recovery ref pins the pre-rebase tip");
        assert_eq!(run(&wt, &["rev-parse", "HEAD"]), new_head);
        assert_eq!(run(&wt, &["symbolic-ref", "--short", "HEAD"]), "task");
        assert!(task_branch::is_ancestor(&wt, &new_base, &new_head).unwrap(), "new tip must descend from the new base");
        assert!(
            !task_branch::is_ancestor(&wt, &first_task_commit, &new_head).unwrap(),
            "old commits must not be replayed"
        );
        assert_eq!(run(&wt, &["rev-parse", &format!("{new_head}^{{tree}}")]), new_tree);
        // Relative to the new base only the task file changed (main's h.txt is inside new_base).
        let paths: Vec<&str> = changed_files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["g.txt"]);
        assert!(changed_files.iter().all(|f| f.change == FileChange::Added));
        assert_eq!(status(&wt), "", "worktree must be clean after the rebase");
    }

    #[test]
    fn rebase_conflict_with_abort_restores_the_old_tip() {
        let root = init_repo("rebase-abort");
        write(&root.join("f.txt"), "a\nb\nc\n");
        let base = commit_all(&root, "base");
        run(&root, &["checkout", "-b", "task"]);
        write(&root.join("f.txt"), "a\nB\nc\n");
        let old_head = commit_all(&root, "task edits b");
        run(&root, &["checkout", "main"]);
        write(&root.join("f.txt"), "a\nC\nc\n");
        let new_base = commit_all(&root, "main edits b");
        let wt = add_worktree(&root, "task", "abort");

        let outcome = rebase_branch_in_worktree(&wt, "task", &base, &new_base, "rec-abort", true).unwrap();
        let RebaseOutcome::Conflict {
            old_head: oh,
            old_base: ob,
            onto_commit: oc,
            recovery_ref,
            conflict_files,
            aborted,
            reason,
        } = outcome
        else {
            panic!("expected a conflict outcome, got {outcome:?}");
        };
        assert_eq!(oh, old_head);
        assert_eq!(ob, base);
        assert_eq!(oc, new_base);
        assert!(aborted);
        assert!(reason.contains("aborted"), "{reason}");
        assert_eq!(conflict_files, vec!["f.txt".to_string()]);
        assert_eq!(run(&root, &["rev-parse", &recovery_ref]), old_head);
        assert_eq!(run(&wt, &["rev-parse", "HEAD"]), old_head, "abort restores the old tip");
        assert_eq!(run(&wt, &["symbolic-ref", "--short", "HEAD"]), "task");
        assert!(task_branch::clean_worktree_reason(&wt).is_none(), "worktree must be clean after abort");
        assert!(abort_rebase_in_worktree(&wt).is_err(), "aborting a concluded rebase must fail");
    }

    #[test]
    fn rebase_conflict_pause_survives_until_explicit_abort() {
        let root = init_repo("rebase-pause");
        write(&root.join("f.txt"), "a\nb\nc\n");
        let base = commit_all(&root, "base");
        run(&root, &["checkout", "-b", "task"]);
        write(&root.join("f.txt"), "a\nB\nc\n");
        let old_head = commit_all(&root, "task edits b");
        run(&root, &["checkout", "main"]);
        write(&root.join("f.txt"), "a\nC\nc\n");
        let new_base = commit_all(&root, "main edits b");
        let wt = add_worktree(&root, "task", "pause");

        let outcome = rebase_branch_in_worktree(&wt, "task", &base, &new_base, "rec-pause", false).unwrap();
        let RebaseOutcome::Conflict { conflict_files, aborted, recovery_ref, .. } = outcome else {
            panic!("expected a conflict outcome, got {outcome:?}");
        };
        assert!(!aborted);
        assert_eq!(conflict_files, vec!["f.txt".to_string()]);
        assert_eq!(run(&root, &["rev-parse", &recovery_ref]), old_head);
        // Paused: the sequencer is present and HEAD is detached mid-rebase.
        let git_dir = run(&wt, &["rev-parse", "--absolute-git-dir"]);
        assert!(Path::new(&git_dir).join("rebase-merge").exists(), "rebase must stay paused");
        assert_eq!(run(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD", "HEAD must be detached while paused");
        assert_eq!(run(&wt, &["diff", "--name-only", "--diff-filter=U"]).trim(), "f.txt");

        abort_rebase_in_worktree(&wt).unwrap();
        assert_eq!(run(&wt, &["rev-parse", "HEAD"]), old_head);
        assert_eq!(run(&wt, &["symbolic-ref", "--short", "HEAD"]), "task");
        assert!(task_branch::clean_worktree_reason(&wt).is_none());
        assert!(abort_rebase_in_worktree(&wt).is_err(), "a second abort has nothing to abort");
    }

    #[test]
    fn merge_candidate_reports_preflight_when_the_base_went_stale() {
        let root = init_repo("stale-preflight");
        write(&root.join("f.txt"), "base\n");
        let base = commit_all(&root, "base");
        let parent = crate::test_tmp().join(format!("h2-stale-wt-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&parent).unwrap();
        let wt = create_at(&root, &parent, &base).unwrap().dir;
        write(&wt.join("g.txt"), "worker\n");
        let cand = pin_candidate(&wt, &base, "main").unwrap().expect("a candidate");
        write(&root.join("h.txt"), "main\n");
        let moved = commit_all(&root, "main adds h");

        let outcome = merge_candidate(&root, &cand).unwrap();
        let MergeOutcome::ManualRequired { reason, files, preflight } = outcome else {
            panic!("expected ManualRequired, got {outcome:?}");
        };
        assert!(reason.contains("stale base"), "{reason}");
        let p = preflight.expect("stale base must carry merge preflight diagnostics");
        assert_eq!(p.target_head, moved);
        assert_eq!(p.ahead_commits.len(), 1);
        assert_eq!(p.ahead_commits[0].sha, moved);
        assert!(p.clean_mergeable, "disjoint concurrent work merges cleanly");
        assert!(p.conflict_files.is_empty());
        assert!(p.overlapping_files.is_empty());
        assert!(files.is_empty(), "no blocking paths for disjoint work");
        // Nothing mutated and the candidate stays pinned.
        assert_eq!(run(&root, &["rev-parse", "HEAD"]), moved);
        assert_eq!(run(&root, &["rev-parse", &cand.ref_name()]), cand.commit);
    }

    fn detached_pin(name: &str, body: &str) -> (PathBuf, PathBuf, String, crate::worktree::Candidate) {
        let root = init_repo(name);
        write(&root.join("f.txt"), "a\nb\nc\n");
        let base = commit_all(&root, "base");
        let parent = crate::test_tmp().join(format!("h2-det-{name}-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&parent).unwrap();
        let wt = create_at(&root, &parent, &base).unwrap().dir;
        write(&wt.join("f.txt"), body);
        let cand = pin_candidate(&wt, &base, "main").unwrap().expect("candidate");
        assert_eq!(run(&wt, &["rev-parse", "HEAD"]), base, "pin leaves HEAD on the base");
        (root, wt, base, cand)
    }

    #[test]
    fn detached_rebase_replays_a_pinned_worktree_and_keeps_recovery() {
        let (root, wt, base, cand) = detached_pin("det-clean", "a\nb\nc\nworker\n");
        write(&root.join("h.txt"), "main\n");
        let onto = commit_all(&root, "main adds h");
        let outcome = rebase_detached_in_worktree(&wt, &base, &cand.commit, &onto, "det clean", true).unwrap();
        let RebaseOutcome::Clean { new_head, new_base, recovery_ref, changed_files, .. } = outcome else {
            panic!("expected clean rebase, got {outcome:?}");
        };
        assert_eq!(new_base, onto);
        assert_eq!(run(&root, &["rev-parse", &recovery_ref]), cand.commit);
        assert_eq!(run(&wt, &["rev-parse", "HEAD"]), new_head);
        assert_eq!(run(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD");
        assert!(task_branch::is_ancestor(&wt, &onto, &new_head).unwrap());
        assert!(changed_files.iter().any(|f| f.path == "f.txt"));
        assert!(status(&wt).is_empty());
        let rebuilt = crate::worktree::Candidate {
            provider_repos: Default::default(),
            multi_repo: None,
            base_commit: onto.clone(),
            snapshot_parent: None,
            commit: new_head.clone(),
            tree: run(&wt, &["rev-parse", &format!("{new_head}^{{tree}}")]),
            target_branch: "main".into(),
            branch: None,
            changed_files,
        };
        crate::worktree::check_workspace(&wt, &onto, Some(&rebuilt)).unwrap();
    }

    #[test]
    fn detached_rebase_abort_restores_a_checkable_candidate_workspace() {
        let (root, wt, base, cand) = detached_pin("det-abort", "a\nB\nc\n");
        write(&root.join("f.txt"), "a\nC\nc\n");
        let onto = commit_all(&root, "main edits b");
        let outcome = rebase_detached_in_worktree(&wt, &base, &cand.commit, &onto, "det-abort", true).unwrap();
        let RebaseOutcome::Conflict { aborted, conflict_files, recovery_ref, .. } = outcome else {
            panic!("expected conflict, got {outcome:?}");
        };
        assert!(aborted);
        assert_eq!(conflict_files, vec!["f.txt".to_string()]);
        assert_eq!(run(&root, &["rev-parse", &recovery_ref]), cand.commit);
        assert!(!rebase_in_progress(&wt));
        crate::worktree::check_workspace(&wt, &base, Some(&cand)).expect("aborted workspace must still match the pin");
    }

    #[test]
    fn detached_rebase_pause_keeps_the_recovery_ref_until_abort() {
        let (root, wt, base, cand) = detached_pin("det-pause", "a\nB\nc\n");
        write(&root.join("f.txt"), "a\nC\nc\n");
        let onto = commit_all(&root, "main edits b");
        let outcome = rebase_detached_in_worktree(&wt, &base, &cand.commit, &onto, "det-pause", false).unwrap();
        let RebaseOutcome::Conflict { aborted, recovery_ref, conflict_files, .. } = outcome else {
            panic!("expected conflict, got {outcome:?}");
        };
        assert!(!aborted);
        assert_eq!(conflict_files, vec!["f.txt".to_string()]);
        assert_eq!(run(&root, &["rev-parse", &recovery_ref]), cand.commit);
        assert!(rebase_in_progress(&wt));
        abort_rebase_in_worktree(&wt).unwrap();
        assert!(!rebase_in_progress(&wt));
        crate::worktree::check_workspace(&wt, &base, Some(&cand)).expect("explicit abort restores the pin");
    }
}
