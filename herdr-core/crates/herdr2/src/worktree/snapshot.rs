//! Immutable per-task baselines. Identical (HEAD, tree) pairs produce one commit.
//! The detached worktree and pinned candidate keep it alive, so sharing a baseline
//! needs neither a mutable ref count nor an unbounded list of snapshot refs.

use super::{
    Candidate, LandedRecord, MergeOutcome, NormalizedOwner, RepoMergeGuard, actor_env, commit_parents, git,
    git_head_of, git_z, new_temp_index, normalize_owner, refuse_in_progress, require_hex_sha,
};
use crate::checkpoint::run_git_bytes;
use std::path::Path;

pub const BASELINE_CONFIG_KEY: &str = "herdr2.workspaceBase";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BaselineMode {
    #[default]
    Auto,
    Head,
    Snapshot,
}

#[derive(Debug, Clone)]
pub struct Baseline {
    pub commit: String,
    pub is_snapshot: bool,
}

pub(crate) fn mode(repo: &Path) -> Result<BaselineMode, String> {
    let value = git(repo, &["config", "--default", "auto", "--get", BASELINE_CONFIG_KEY], &[])?;
    match value.to_ascii_lowercase().as_str() {
        "head" => Ok(BaselineMode::Head),
        "snapshot" => Ok(BaselineMode::Snapshot),
        "auto" => Ok(BaselineMode::Auto),
        _ => Err(format!("invalid {BASELINE_CONFIG_KEY}: expected auto, head or snapshot")),
    }
}

pub(crate) fn current(owner: &NormalizedOwner) -> Result<Baseline, String> {
    snapshot_baseline(&owner.repo_root, &owner.head, mode(&owner.repo_root)?)
}

pub fn is_sensitive_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase().replace('\\', "/");
    let name = lower.rsplit('/').next().unwrap_or("");
    lower.split('/').any(|s| matches!(s, ".ssh" | ".aws" | ".gnupg"))
        || matches!(name, ".env" | ".git-credentials" | ".netrc" | ".npmrc" | "credentials.json" | "secrets.json")
        || [".env.", "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"].iter().any(|s| name.starts_with(s))
        || [".pem", ".key", ".p12", ".pfx"].iter().any(|s| name.ends_with(s))
}

// Never run git add on excluded material. Filtering after git add would leave the
// excluded contents in the shared object database. Read from disk even for staged files.
pub(super) fn working_tree(repo: &Path, head: &str) -> Result<String, String> {
    let env = &[("GIT_OPTIONAL_LOCKS", "0")];
    if !git_z(repo, &["ls-files", "--unmerged", "-z"], env)?.is_empty() {
        return Err("resolve unmerged paths before taking a workspace snapshot".into());
    }
    let mut paths =
        git_z(repo, &["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--name-only", "-z", head, "--"], env)?;
    paths.extend(git_z(repo, &["ls-files", "--others", "--exclude-standard", "-z"], env)?);
    paths.sort();
    paths.dedup();
    let mut names = Vec::new();
    for path in paths {
        if path.contains('\u{fffd}') {
            return Err("snapshot path cannot be represented as UTF-8".into());
        }
        if is_sensitive_path(&path) || super::is_ephemeral_cache_path(&path) {
            continue;
        }
        match std::fs::symlink_metadata(repo.join(&path)) {
            // Local symlinks can point back into the owner or another checkout.
            Ok(m) if !m.is_file() || m.len() > 16 * 1024 * 1024 => continue,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
        names.extend_from_slice(path.as_bytes());
        names.push(0);
    }
    if names.is_empty() {
        return git(repo, &["rev-parse", &format!("{head}^{{tree}}")], &[]);
    }
    let tmp = new_temp_index();
    let idx = tmp.0.to_string_lossy();
    let env = &[("GIT_INDEX_FILE", idx.as_ref())];
    git(repo, &["read-tree", head], env)?;
    run_git_bytes(
        repo,
        &["--literal-pathspecs", "add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
        env,
        Some(&names),
    )?;
    git(repo, &["write-tree"], env)
}

// Use a fixed identity & timestamp so concurrent workers resolve the same content ID.
// A normal commit with a matching subject is not a snapshot.
pub(super) fn snapshot_id(repo: &Path, head: &str, tree: &str, write: bool) -> Result<String, String> {
    let who = "Herdr2 <herdr2@local> 1000000000 +0000";
    let buf = format!("tree {tree}\nparent {head}\nauthor {who}\ncommitter {who}\n\nherdr2 workspace snapshot\n");
    let mut args = vec!["hash-object", "-t", "commit", "--stdin"];
    if write {
        args.push("-w");
    }
    let raw = run_git_bytes(repo, &args, &[], Some(buf.as_bytes()))?;
    Ok(String::from_utf8_lossy(&raw).trim().to_owned())
}

pub(crate) fn snapshot_parent(repo: &Path, base: &str) -> Option<String> {
    require_hex_sha("snapshot", base).ok()?;
    let info = git(repo, &["show", "-s", "--format=%P%n%T", base], &[]).ok()?;
    let (parent, tree) = info.split_once('\n')?;
    require_hex_sha("parent", parent).ok()?;
    (snapshot_id(repo, parent, tree, false).ok()? == base).then(|| parent.to_owned())
}

pub fn snapshot_baseline(repo: &Path, head: &str, mode: BaselineMode) -> Result<Baseline, String> {
    require_hex_sha("owner HEAD", head)?;
    let mut commit = head.to_owned();
    if mode != BaselineMode::Head {
        let tree = working_tree(repo, head)?;
        if mode == BaselineMode::Snapshot || tree != git(repo, &["rev-parse", &format!("{head}^{{tree}}")], &[])? {
            commit = snapshot_id(repo, head, &tree, true)?;
        }
    }
    if git_head_of(repo)? != head {
        return Err("HEAD moved during snapshot, retry the task".into());
    }
    Ok(Baseline { is_snapshot: commit != head, commit })
}

pub fn baseline_still_current(owner: &Path, base: &str) -> bool {
    normalize_owner(owner).and_then(|o| current(&o)).is_ok_and(|b| b.commit == base)
}

pub(super) fn patch(repo: &Path, from: &str, to: &str) -> Result<Vec<u8>, String> {
    run_git_bytes(
        repo,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--binary",
            "--full-index",
            "--no-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            from,
            to,
            "--",
        ],
        &[],
        None,
    )
}

// Merge entirely in a disposable index. A conflict never writes conflict markers
// or partially applies the other files to the user's checkout.
pub(crate) fn combine(repo: &Path, ours: &str, c: &Candidate) -> Result<String, String> {
    c.validate()?;
    if commit_parents(repo, &c.commit)? != [c.base_commit.clone()]
        || git(repo, &["rev-parse", &format!("{}^{{tree}}", c.commit)], &[])? != c.tree
    {
        return Err("invalid pinned candidate identity".into());
    }
    let tmp = new_temp_index();
    let idx = tmp.0.to_string_lossy();
    let env = &[("GIT_INDEX_FILE", idx.as_ref())];
    git(repo, &["read-tree", ours], env)?;
    let delta = patch(repo, &c.base_commit, &c.commit)?;
    run_git_bytes(repo, &["apply", "--cached", "--3way", "--whitespace=nowarn"], env, Some(&delta))?;
    git(repo, &["write-tree"], env)
}

fn write_delta(repo: &Path, before: &str, after: &str, preview: bool) -> Result<(), String> {
    let tmp = new_temp_index();
    let idx = tmp.0.to_string_lossy();
    let env = &[("GIT_INDEX_FILE", idx.as_ref())];
    git(repo, &["read-tree", before], env)?;
    // Even "git apply --index --check" can restore a missing file from its
    // index. Compare exact preimages separately, then do a worktree-only apply.
    let touched = paths(repo, before, after)?;
    let changed = git_z(
        repo,
        &["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--name-only", "-z", before, "--"],
        env,
    )?;
    if let Some(path) = changed.iter().find(|p| touched.contains(p)) {
        return Err(format!("local changes in {path}, refusing to overwrite"));
    }
    let delta = patch(repo, before, after)?;
    let mut args = vec!["apply", "--whitespace=nowarn", "--check"];
    run_git_bytes(repo, &args, env, Some(&delta))?;
    if !preview {
        args.pop();
        run_git_bytes(repo, &args, env, Some(&delta))?;
    }
    Ok(())
}

fn paths(repo: &Path, a: &str, b: &str) -> Result<Vec<String>, String> {
    git_z(repo, &["diff", "--no-renames", "--name-only", "-z", a, b, "--"], &[])
}

fn receipt(c: &Candidate) -> String {
    format!("refs/herdr2/applied/{}", c.commit)
}

pub(super) fn apply_candidate_delta(repo: &Path, c: &Candidate) -> Result<MergeOutcome, String> {
    let head = git_head_of(repo)?;
    let before = working_tree(repo, &head)?;
    let changed = paths(repo, &c.base_commit, &c.commit)?;
    let concurrent = paths(repo, &c.base_commit, &before)?;
    let conflicts: Vec<_> = changed.iter().filter(|p| concurrent.contains(p)).cloned().collect();
    let manual = |reason: String| MergeOutcome::ManualRequired {
        reason: format!("stale or conflicting workspace changes ({}) — {reason}", conflicts.join(", ")),
        files: if conflicts.is_empty() { changed.clone() } else { conflicts.clone() },
        preflight: None,
    };
    let after = match combine(repo, &before, c) {
        Ok(result) => result,
        Err(e) => return Ok(manual(e)),
    };
    let files = paths(repo, &before, &after)?;
    if files.is_empty() {
        return Ok(manual("the owner already has these changes".into()));
    }
    // The actual pre/post trees may differ from both baseline and candidate after
    // a three-way merge. Retain just this reversible receipt until undo.
    let prior = snapshot_id(repo, &head, &before, true)?;
    let post =
        git(repo, &["commit-tree", &after, "-p", &prior, "-p", &c.commit, "-m", "herdr2 applied delta"], &actor_env())?;
    let reference = receipt(c);
    git(repo, &["update-ref", &reference, &post, ""], &[])?;
    let applied = (|| {
        if git_head_of(repo)? != head || super::checked_out_branch(repo).as_ref() != Some(&c.target_branch) {
            return Err("target changed while merging".into());
        }
        write_delta(repo, &before, &after, false)
    })();
    if let Err(e) = applied {
        let _ = git(repo, &["update-ref", "-d", &reference, &post], &[]);
        return Ok(manual(e));
    }
    Ok(MergeOutcome::AppliedToWorktree { commit: c.commit.clone(), target_branch: c.target_branch.clone(), files })
}

/// Reversal is all-or-nothing. Return the exact paths restored.
pub fn revert_applied_delta(owner: &Path, r: &LandedRecord) -> Result<Vec<String>, String> {
    undo(owner, r, false)
}

pub(crate) fn undo(owner: &Path, r: &LandedRecord, preview: bool) -> Result<Vec<String>, String> {
    let c = r.candidate.as_ref().ok_or("missing applied delta")?;
    c.validate()?;
    if !r.worktree_applied
        || r.manual
        || !r.auto_revert_safe
        || r.landed_commit != c.commit
        || r.base_commit != c.base_commit
        || r.target_branch != c.target_branch
    {
        return Err("unsafe worktree rollback record".into());
    }
    let norm = normalize_owner(owner)?;
    let repo = &norm.repo_root;
    let _lock = RepoMergeGuard::acquire(repo)?;
    refuse_in_progress(repo)?;
    if super::checked_out_branch(repo).as_ref() != Some(&r.target_branch) {
        return Err("target branch changed".into());
    }
    let reference = receipt(c);
    let post = git(repo, &["rev-parse", "--verify", &reference], &[])?;
    let parents = commit_parents(repo, &post)?;
    if parents.len() != 2
        || parents[1] != c.commit
        || snapshot_parent(repo, &parents[0]).as_ref() != Some(&git_head_of(repo)?)
    {
        return Err("HEAD or rollback receipt changed, undo manually".into());
    }
    let prior = &parents[0];
    let reverted = paths(repo, &post, prior)?;
    write_delta(repo, &post, prior, preview)?;
    if !preview {
        let _ = git(repo, &["update-ref", "-d", &reference, &post], &[]);
    }
    Ok(reverted)
}

/// A sibling may have advanced the coordinator branch or applied an unstaged
/// delta. Replay the pinned change on today's tree for isolated verification.
#[allow(dead_code)]
pub(crate) fn replay(owner: &Path, candidate: &Candidate) -> Result<Option<Candidate>, String> {
    let norm = normalize_owner(owner)?;
    let repo = &norm.repo_root;
    candidate.validate()?;
    refuse_in_progress(repo)?;
    if norm.branch.as_ref() != Some(&candidate.target_branch) {
        return Err("target branch changed".into());
    }
    let origin = snapshot_parent(repo, &candidate.base_commit);
    if origin.is_none() && norm.head == candidate.base_commit {
        return Ok(None);
    }
    let ancestor = origin.as_ref().unwrap_or(&candidate.base_commit);
    git(repo, &["merge-base", "--is-ancestor", ancestor, &norm.head], &[])?;
    let baseline = current(&norm)?;
    if baseline.commit == candidate.base_commit {
        return Ok(None);
    }
    if origin.is_some() && !baseline.is_snapshot {
        return Err("snapshot no longer matches the owner's working files".into());
    }
    let base_commit = baseline.commit;
    let tree = combine(repo, &base_commit, candidate)?;
    let changed_files = super::changed_files_between(repo, &base_commit, &tree)?;
    if changed_files.is_empty() {
        return Err("candidate already applied".into());
    }
    let commit = git(
        repo,
        &["commit-tree", &tree, "-p", &base_commit, "-m", &format!("herdr2 replay {}", candidate.commit)],
        &actor_env(),
    )?;
    Ok(Some(Candidate {
        provider_repos: Default::default(),
        multi_repo: None,
        snapshot_parent: snapshot_parent(repo, &base_commit),
        base_commit,
        commit,
        tree,
        target_branch: candidate.target_branch.clone(),
        branch: None,
        changed_files,
    }))
}

pub(crate) fn receipt_ref(r: &LandedRecord) -> Option<String> {
    let c = r.candidate.as_ref()?;
    (r.worktree_applied && c.validate().is_ok() && c.commit == r.landed_commit).then(|| receipt(c))
}

pub(crate) fn forget_receipt(repo: &Path, reference: &str) {
    if reference.strip_prefix("refs/herdr2/applied/").is_some_and(|s| require_hex_sha("receipt", s).is_ok()) {
        let _ = git(repo, &["update-ref", "-d", reference], &[]);
    }
}
