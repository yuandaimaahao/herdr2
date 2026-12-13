//! Pair and Drove share isolated, daemon-owned Git worktrees. New tasks use the
//! owner's working files or HEAD according to `herdr2.workspaceBase`. Candidates
//! are immutable, single-parent commits, so live and pinned diffs have the same base.
//! A repository-wide lock serializes integration. HEAD candidates fast-forward,
//! snapshot deltas leave the branch and real index alone. Rework keeps its base.
//! Only registered, marked worktrees may be recycled or removed.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub(crate) mod visibility;
pub(crate) use visibility::live_diff;
pub(crate) mod reuse;
pub mod snapshot;
pub(crate) use reuse::refresh_owned_worktree;

pub use snapshot::{
    BASELINE_CONFIG_KEY, Baseline, BaselineMode, baseline_still_current as baseline_is_current, is_sensitive_path,
};

/// Hidden ref namespace under which pinned candidate commits are retained.
pub const CANDIDATE_REF_PREFIX: &str = "refs/herdr2/candidates/";

/// Ownership marker placed in every worktree this module creates; discard refuses any
/// registered worktree that does not carry it.
pub const OWNERSHIP_MARKER: &str = "herdr2-owned";

/// Identity stamped on internal candidate commits (mirrors checkpoint.rs).
const GIT_ACTOR_NAME: &str = "Herdr2";
const GIT_ACTOR_EMAIL: &str = "herdr2@local";

/// Maximum number of paths passed to a single Git pathspec invocation.
const PATHSPEC_CHUNK: usize = 200;

// ---------------------------------------------------------------------------
// Public serializable types
// ---------------------------------------------------------------------------

/// A pinned worktree candidate: the complete diff of an isolated worker worktree against its
/// immutable base, retained as a single child commit of that base.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    /// Immutable base commit the worker worktree was created from.
    pub base_commit: String,
    /// For a workspace snapshot, the actual target HEAD when the baseline was captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_parent: Option<String>,
    /// Candidate commit SHA (exactly one parent: the base).
    pub commit: String,
    /// Tree SHA of the candidate commit.
    pub tree: String,
    /// Target branch the candidate is intended to fast-forward (e.g. `main`).
    pub target_branch: String,
    /// Repo-relative changed files relative to the base.
    pub changed_files: Vec<ChangedFile>,
}

impl Candidate {
    /// Full hidden ref name retaining this candidate commit.
    pub fn ref_name(&self) -> String {
        candidate_ref_name(&self.commit)
    }

    /// Validates every deserialized object id and the target branch before any Git use, so a
    /// tampered candidate can never smuggle options or revisions into a Git invocation.
    pub fn validate(&self) -> Result<(), String> {
        require_hex_sha("base commit", &self.base_commit)?;
        require_hex_sha("candidate commit", &self.commit)?;
        require_hex_sha("candidate tree", &self.tree)?;
        require_branch_name(&self.target_branch)
    }
}

/// One changed file in a candidate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    /// Repo-relative path (forward slashes).
    pub path: String,
    /// Kind of change relative to the base.
    pub change: FileChange,
}

/// Kind of change relative to the base commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
}

impl FileChange {
    fn from_name_status(code: &str) -> Option<FileChange> {
        match code {
            "A" => Some(FileChange::Added),
            "M" | "T" => Some(FileChange::Modified),
            "D" => Some(FileChange::Deleted),
            _ => None,
        }
    }
}

/// Owner repository resolved from a possibly sub-directory path.
#[derive(Debug, Clone)]
pub struct NormalizedOwner {
    /// Real repository root (`git rev-parse --show-toplevel`).
    pub repo_root: PathBuf,
    /// Sub-directory inside the repository the owner path pointed at (`""` for the root).
    pub subdir: String,
    /// HEAD commit SHA.
    pub head: String,
    /// Current branch short name, when HEAD is attached.
    pub branch: Option<String>,
}

/// A detached worktree created (and owned) by this module.
#[derive(Debug, Clone)]
pub struct OwnedWorktree {
    /// Absolute path of the worktree (unique, under the daemon-supplied parent dir).
    pub dir: PathBuf,
    /// Repository root the worktree belongs to.
    pub repo_root: PathBuf,
    /// Commit the worktree is detached at (the immutable base for pinning).
    pub base_commit: String,
}

/// Live-tree drift report for a pinned candidate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DriftReport {
    /// True when the live tree no longer matches the pinned candidate tree.
    pub drifted: bool,
    /// Paths added since the reference point (see module docs for the reference choice).
    pub added: Vec<String>,
    /// Paths modified since the reference point.
    pub modified: Vec<String>,
    /// Paths deleted since the reference point.
    pub deleted: Vec<String>,
    /// Live paths excluded from pinning by the ephemeral-cache policy.
    pub cache_excluded: Vec<String>,
}

/// Registration record of a landed integration (auto-merged or manually merged).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LandedRecord {
    /// Base the landed work started from.
    pub base_commit: String,
    /// Commit on the target branch, or the candidate ID for a working-tree application.
    pub landed_commit: String,
    /// Target branch the work landed on.
    pub target_branch: String,
    /// True for a manual integration with mixed or unverified content.
    pub manual: bool,
    /// Whether this integration supports guarded automatic rollback.
    pub auto_revert_safe: bool,
    /// The pinned candidate this record was matched against, when one existed.
    pub candidate: Option<Candidate>,
    /// True when the work landed as working-tree edits from a snapshot baseline (no branch
    /// commit; HEAD and the owner index were never touched). Rollback runs through
    /// [`snapshot::revert_applied_delta`] instead of `git revert`.
    #[serde(default)]
    pub worktree_applied: bool,
}

/// Outcome of the explicit owner-only merge call.
#[derive(Debug, Clone, PartialEq)]
pub enum MergeOutcome {
    /// Target branch fast-forwarded to the candidate commit.
    Merged { landed_commit: String, target_branch: String },
    /// Snapshot-based candidate: ONLY the worker delta was applied to the owner working tree;
    /// the owner index, branch and HEAD are untouched (the owner reviews and commits).
    AppliedToWorktree { commit: String, target_branch: String, files: Vec<String> },
    /// Nothing was mutated; the caller must integrate manually. `reason` is actionable and
    /// `files` lists the blocking paths when known.
    ManualRequired { reason: String, files: Vec<String> },
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// True for paths excluded from candidate pinning because they are ephemeral caches.
/// Mirrors the existing Drove policy (`drove::roles::is_ephemeral_cache_path`).
pub fn is_ephemeral_cache_path(rel: &str) -> bool {
    let norm = rel.trim_start_matches("./").replace('\\', "/");
    if norm.ends_with(".pyc") || norm.ends_with(".pyo") {
        return true;
    }
    norm.split('/').any(|seg| matches!(seg, "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache"))
}

/// Hidden ref name retaining a given candidate commit.
pub fn candidate_ref_name(commit: &str) -> String {
    format!("{CANDIDATE_REF_PREFIX}{commit}")
}

/// A temporary Git index file removed on drop.
struct TempIndexGuard(PathBuf);

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn git(cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String, String> {
    let bytes = crate::checkpoint::run_git_bytes(cwd, args, env, None)?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_string())
}

fn git_z(cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Vec<String>, String> {
    let bytes = crate::checkpoint::run_git_bytes(cwd, args, env, None)?;
    // Paths are taken verbatim (Git porcelain already emits portable forward slashes): no
    // trimming and no backslash rewriting, so exact path whitespace survives round-trips.
    Ok(bytes.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).to_string()).collect())
}

/// Parents of `commit`, derived authoritatively (`rev-list --parents`); fails closed on errors.
fn commit_parents(repo: &Path, commit: &str) -> Result<Vec<String>, String> {
    let out = git(repo, &["rev-list", "--parents", "-n", "1", commit], &[])?;
    Ok(out.split_whitespace().skip(1).map(|s| s.to_string()).collect())
}

/// Identity env used for internal object creation (candidate commits).
fn actor_env() -> Vec<(&'static str, &'static str)> {
    vec![
        ("GIT_AUTHOR_NAME", GIT_ACTOR_NAME),
        ("GIT_AUTHOR_EMAIL", GIT_ACTOR_EMAIL),
        ("GIT_COMMITTER_NAME", GIT_ACTOR_NAME),
        ("GIT_COMMITTER_EMAIL", GIT_ACTOR_EMAIL),
    ]
}

/// Rejects anything that is not a plain full hex object id (prevents option/ref injection).
fn require_hex_sha(label: &str, value: &str) -> Result<(), String> {
    let ok = (value.len() == 40 || value.len() == 64)
        && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if ok { Ok(()) } else { Err(format!("{label} is not a valid object id")) }
}

/// Rejects anything that is not a plain branch name component (prevents option/ref injection).
fn require_branch_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && !name.starts_with('-')
        && !name.starts_with('.')
        && !name.ends_with('/')
        && !name.contains("..")
        && !name.contains([' ', '\t', '\n', '\r', '\0', '\\', ':', '?', '*', '[', '^', '~'])
        && !name.ends_with(".lock");
    if ok { Ok(()) } else { Err(format!("invalid branch name {name:?}")) }
}

fn unique_suffix() -> String {
    format!("{}-{}", std::process::id(), crate::platform::random_hex())
}

fn new_temp_index() -> TempIndexGuard {
    TempIndexGuard(std::env::temp_dir().join(format!("herdr2-wt-idx-{}", unique_suffix())))
}

// ---------------------------------------------------------------------------
// Owner normalization + worktree creation
// ---------------------------------------------------------------------------

/// Resolves an owner path that may point at a sub-directory of a Git repository.
pub fn normalize_owner(owner: &Path) -> Result<NormalizedOwner, String> {
    if !owner.is_dir() {
        return Err(format!("owner path is not a directory: {}", owner.display()));
    }
    // Both must be resolved from the owner path itself so a sub-directory owner reports its
    // real prefix (`--show-prefix` run at the repo root would always be empty).
    let repo_root = git(owner, &["rev-parse", "--show-toplevel"], &[])
        .map_err(|e| format!("not inside a Git work tree ({e})"))
        .and_then(|s| PathBuf::from(s).canonicalize().map_err(|e| e.to_string()))?;
    let prefix =
        git(owner, &["rev-parse", "--show-prefix"], &[]).map_err(|e| format!("failed resolving owner prefix: {e}"))?;
    let head =
        git(&repo_root, &["rev-parse", "HEAD"], &[]).map_err(|e| format!("repository has no HEAD commit: {e}"))?;
    let branch = git(&repo_root, &["branch", "--show-current"], &[]).ok().filter(|s| !s.is_empty());
    Ok(NormalizedOwner { repo_root, subdir: prefix.trim_end_matches('/').to_string(), head, branch })
}

/// Creates a detached worktree at the owner HEAD commit under `parent_dir`.
///
/// The checkout target is the *pinned* resolved HEAD SHA (not a re-read `HEAD`), so the worktree
/// is created from exactly the commit reported to the caller. Worktree content comes from the
/// commit itself, so uncommitted dirty owner edits are never included. `parent_dir` is a
/// daemon-controlled directory (never user supplied).
pub fn create_detached_worktree(owner: &Path, parent_dir: &Path) -> Result<OwnedWorktree, String> {
    let norm = normalize_owner(owner)?;
    create_at(&norm.repo_root, parent_dir, &norm.head)
}

/// HEAD commit of a checkout (worktree or owner); fails when unreadable.
pub fn git_head_of(dir: &Path) -> Result<String, String> {
    git(dir, &["rev-parse", "HEAD"], &[])
}

/// Create an isolated working copy from a single read of the selected baseline.
pub fn create_isolated_worktree(owner: &Path, parent_dir: &Path) -> Result<OwnedWorktree, String> {
    let norm = normalize_owner(owner)?;
    let baseline = snapshot::current(&norm)?;
    create_at(&norm.repo_root, parent_dir, &baseline.commit)
}

pub(crate) fn create_at(root: &Path, parent_dir: &Path, base: &str) -> Result<OwnedWorktree, String> {
    require_hex_sha("worktree base", base)?;
    std::fs::create_dir_all(parent_dir).map_err(|e| format!("failed creating worktree parent: {e}"))?;
    let dir = parent_dir
        .canonicalize()
        .unwrap_or_else(|_| parent_dir.to_path_buf())
        .join(format!("herdr2-wt-{}", unique_suffix()));
    git(root, &["worktree", "add", "--detach", &dir.to_string_lossy(), base], &[])?;
    let marked = ownership_marker_path(&dir).and_then(|marker| {
        std::fs::write(marker, format!("repo={}\nbase={base}\ncreated={}\n", root.display(), unique_suffix()))
            .map_err(|e| format!("failed writing worktree ownership marker: {e}"))
    });
    if let Err(e) = marked {
        let _ = git(root, &["worktree", "remove", "--force", &dir.to_string_lossy()], &[]);
        return Err(e);
    }
    Ok(OwnedWorktree { dir, repo_root: root.to_path_buf(), base_commit: base.to_owned() })
}

/// Path of the ownership marker for a worktree (its private Git dir).
fn ownership_marker_path(worktree_dir: &Path) -> Result<PathBuf, String> {
    let git_dir = git(worktree_dir, &["rev-parse", "--absolute-git-dir"], &[])
        .map_err(|e| format!("failed resolving worktree git dir: {e}"))?;
    Ok(PathBuf::from(git_dir).join(OWNERSHIP_MARKER))
}

// ---------------------------------------------------------------------------
// Pinning
// ---------------------------------------------------------------------------

/// Builds a tree from the live isolated worktree against `base_commit` using a temporary Git
/// index. Returns the tree SHA plus the live paths excluded by the ephemeral-cache policy.
fn pin_tree(worktree_dir: &Path, base_commit: &str) -> Result<(String, Vec<String>), String> {
    require_hex_sha("base commit", base_commit)?;
    git(worktree_dir, &["rev-parse", "--verify", &format!("{base_commit}^{{tree}}")], &[])
        .map_err(|e| format!("base commit not present: {e}"))?;

    let idx = new_temp_index();
    let idx_path = idx.0.to_string_lossy().into_owned();
    let idx_env: Vec<(&str, &str)> = vec![("GIT_INDEX_FILE", idx_path.as_str())];

    git(worktree_dir, &["read-tree", base_commit], &idx_env)?;
    git(worktree_dir, &["add", "-A"], &idx_env)?;

    // Unstage ephemeral caches that `add -A` picked up (mirrors the Drove capture policy).
    let added =
        git_z(worktree_dir, &["diff", "--cached", "--name-only", "--diff-filter=A", "-z", base_commit], &idx_env)?;
    let cache_excluded: Vec<String> = added.into_iter().filter(|rel| is_ephemeral_cache_path(rel)).collect();
    for chunk in cache_excluded.chunks(PATHSPEC_CHUNK) {
        let mut args: Vec<&str> = vec!["--literal-pathspecs", "reset", "-q", base_commit, "--"];
        args.extend(chunk.iter().map(|s| s.as_str()));
        git(worktree_dir, &args, &idx_env)?;
    }

    let tree = git(worktree_dir, &["write-tree"], &idx_env)?;
    Ok((tree, cache_excluded))
}

/// Lists changed files of `tree` relative to `base_commit` (no rename detection: a rename is
/// reported as its delete + add components).
fn changed_files_between(worktree_dir: &Path, base_commit: &str, tree: &str) -> Result<Vec<ChangedFile>, String> {
    let bytes = crate::checkpoint::run_git_bytes(
        worktree_dir,
        &["diff", "--name-status", "--no-renames", "-z", base_commit, tree],
        &[],
        None,
    )?;
    let chunks: Vec<&[u8]> = bytes.split(|b| *b == 0).filter(|s| !s.is_empty()).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < chunks.len() {
        let code = String::from_utf8_lossy(chunks[i]).trim().to_string();
        let path = String::from_utf8_lossy(chunks[i + 1]).to_string();
        if let Some(change) = FileChange::from_name_status(&code) {
            out.push(ChangedFile { path, change });
        }
        i += 2;
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Pins the current state of an isolated worktree against its immutable base commit.
///
/// The result is a single commit whose only parent is the base, retained under the safe unique
/// hidden ref `refs/herdr2/candidates/<commit>`. Returns `Ok(None)` when the worktree matches
/// the base (after applying the ephemeral-cache exclusion policy).
pub fn pin_candidate(worktree_dir: &Path, base_commit: &str, target_branch: &str) -> Result<Option<Candidate>, String> {
    require_branch_name(target_branch)?;
    let (tree, _cache) = pin_tree(worktree_dir, base_commit)?;
    let base_tree = git(worktree_dir, &["rev-parse", "--verify", &format!("{base_commit}^{{tree}}")], &[])?;
    if tree == base_tree {
        return Ok(None);
    }
    let commit = git(
        worktree_dir,
        &[
            "commit-tree",
            &tree,
            "-p",
            base_commit,
            "-m",
            &format!("herdr2 candidate {base_commit}\n\nDelivery: {}", unique_suffix()),
        ],
        &actor_env(),
    )?;
    let ref_name = candidate_ref_name(&commit);
    git(worktree_dir, &["update-ref", &ref_name, &commit], &[])?;
    let changed_files = changed_files_between(worktree_dir, base_commit, &tree)?;
    Ok(Some(Candidate {
        base_commit: base_commit.to_string(),
        snapshot_parent: snapshot::snapshot_parent(worktree_dir, base_commit),
        commit,
        tree,
        target_branch: target_branch.to_string(),
        changed_files,
    }))
}

// ---------------------------------------------------------------------------
// Drift + review diffs
// ---------------------------------------------------------------------------

/// Checks whether the pinned candidate still matches the live isolated worktree tree.
///
/// When clean, `added`/`modified`/`deleted` describe the candidate itself relative to the base;
/// when drifted they describe what changed since the pin (live tree vs candidate tree).
/// `cache_excluded` always lists live paths the cache policy kept out of the pin.
pub fn check_drift(worktree_dir: &Path, candidate: &Candidate) -> Result<DriftReport, String> {
    candidate.validate()?;
    let (live_tree, cache_excluded) = pin_tree(worktree_dir, &candidate.base_commit)?;
    let reference = if live_tree == candidate.tree { &candidate.base_commit } else { &candidate.tree };
    let files = changed_files_between(worktree_dir, reference, &live_tree)?;
    let mut report = DriftReport {
        drifted: live_tree != candidate.tree,
        added: Vec::new(),
        modified: Vec::new(),
        deleted: Vec::new(),
        cache_excluded,
    };
    for f in files {
        let bucket = match f.change {
            FileChange::Added => &mut report.added,
            FileChange::Modified => &mut report.modified,
            FileChange::Deleted => &mut report.deleted,
        };
        bucket.push(f.path);
    }
    Ok(report)
}

/// Recheck the approved tree, including a worker that originally reported no changes.
pub fn check_workspace(dir: &Path, base: &str, candidate: Option<&Candidate>) -> Result<(), String> {
    if let Some(c) = candidate {
        let r = check_drift(dir, c)?;
        if r.drifted {
            return Err(format!("added {:?}, modified {:?}, deleted {:?}", r.added, r.modified, r.deleted));
        }
    } else {
        let (tree, _) = pin_tree(dir, base)?;
        let files = changed_files_between(dir, base, &tree)?;
        if !files.is_empty() {
            return Err(format!("unexpected changes: {files:?}"));
        }
    }
    Ok(())
}

/// Human-readable diffstat of the candidate against its base, for review.
pub fn diff_stat(worktree_dir: &Path, candidate: &Candidate) -> Result<String, String> {
    candidate.validate()?;
    git(worktree_dir, &["diff", "--stat", &candidate.base_commit, &candidate.commit], &[])
}

/// Full review patch of the candidate against its base, optionally scoped to `paths`
/// (repo-relative). Binary files appear as `Binary files differ` lines.
pub fn diff_patch(worktree_dir: &Path, candidate: &Candidate, paths: &[&str]) -> Result<String, String> {
    candidate.validate()?;
    let mut args: Vec<&str> = vec!["diff", &candidate.base_commit, &candidate.commit, "--"];
    args.extend(paths.iter().copied());
    git(worktree_dir, &args, &[])
}

// ---------------------------------------------------------------------------
// Per-repository merge serialization (shared across Pair + Drove)
// ---------------------------------------------------------------------------

/// Exclusive per-repository integration lock.
///
/// The lock file lives in the repository's Git *common* dir, so every worktree of the repository
/// (Pair worker worktrees, Drove worktrees, the owner checkout) serializes on the same file.
/// Dropping the guard releases the lock; the lock file itself is deliberately left in place.
pub struct RepoMergeGuard {
    file: Option<std::fs::File>,
    /// Git common dir this guard serializes; `merge_candidate_guarded` verifies it matches the
    /// owner repository so a guard held for another repo can never silently bypass serialization.
    common_dir: PathBuf,
}

impl Drop for RepoMergeGuard {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
    }
}

impl RepoMergeGuard {
    /// Git common dir of `repo_root` (absolute).
    fn common_dir(repo_root: &Path) -> Result<PathBuf, String> {
        let raw = git(repo_root, &["rev-parse", "--git-common-dir"], &[])?;
        let p = PathBuf::from(&raw);
        let abs = if p.is_absolute() { p } else { repo_root.join(p) };
        abs.canonicalize().map_err(|e| format!("failed resolving git common dir: {e}"))
    }

    fn open_lock_file(repo_root: &Path) -> Result<(PathBuf, PathBuf, std::fs::File), String> {
        let common = Self::common_dir(repo_root)?;
        let path = common.join("herdr2-merge.lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .append(true)
            .open(&path)
            .map_err(|e| format!("failed opening merge lock {}: {e}", path.display()))?;
        Ok((common, path, file))
    }

    /// Blocks until the repository-wide integration lock is acquired.
    pub fn acquire(repo_root: &Path) -> Result<RepoMergeGuard, String> {
        let (common, path, file) = Self::open_lock_file(repo_root)?;
        file.lock().map_err(|e| format!("failed locking {}: {e}", path.display()))?;
        Ok(RepoMergeGuard { file: Some(file), common_dir: common })
    }

    /// Fails instead of blocking when the lock is already held.
    pub fn try_acquire(repo_root: &Path) -> Result<RepoMergeGuard, String> {
        let (common, path, file) = Self::open_lock_file(repo_root)?;
        file.try_lock().map_err(|_| format!("merge already in progress ({})", path.display()))?;
        Ok(RepoMergeGuard { file: Some(file), common_dir: common })
    }
}

// ---------------------------------------------------------------------------
// Owner-only merge
// ---------------------------------------------------------------------------

/// Short name of the currently checked-out branch (None when HEAD is detached).
fn checked_out_branch(repo_root: &Path) -> Option<String> {
    git(repo_root, &["symbolic-ref", "--short", "HEAD"], &[]).ok().filter(|s| !s.is_empty())
}

/// Refuses when a Git merge/sequencer operation is already in progress, so this module never
/// attempts (and its error paths never abort) someone else's operation.
fn refuse_in_progress(repo_root: &Path) -> Result<(), String> {
    let git_dir = git(repo_root, &["rev-parse", "--absolute-git-dir"], &[])?;
    let gd = PathBuf::from(git_dir);
    for name in
        ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG", "rebase-merge", "rebase-apply", "sequencer"]
    {
        if gd.join(name).exists() {
            return Err(format!("a {name} operation is already in progress; conclude or abort it first"));
        }
    }
    Ok(())
}

/// Repo-relative dirty paths (staged, unstaged and untracked) of a repository.
fn dirty_paths(repo_root: &Path) -> Result<Vec<String>, String> {
    let bytes = crate::checkpoint::run_git_bytes(repo_root, &["status", "--porcelain=v1", "-z", "-uall"], &[], None)?;
    let mut out = Vec::new();
    let mut fields = bytes.split(|b| *b == 0).filter(|s| !s.is_empty());
    while let Some(entry) = fields.next() {
        // Exact `XY <path>` prefix (single separator space); the path is kept verbatim — no
        // trimming, no backslash rewriting — because -z output is never quoted.
        let entry = String::from_utf8_lossy(entry).to_string();
        if entry.len() < 3 {
            continue;
        }
        let path = entry[3..].to_string();
        if !path.is_empty() {
            out.push(path);
        }
        // Renames/copies carry the original path as the next NUL field.
        let xy = entry.as_bytes()[0];
        if (xy == b'R' || xy == b'C')
            && let Some(orig) = fields.next()
        {
            let orig = String::from_utf8_lossy(orig).to_string();
            if !orig.is_empty() {
                out.push(orig);
            }
        }
    }
    Ok(out)
}

/// The explicit owner-only integration call. Acquires the repository merge lock, then runs
/// [`merge_candidate_guarded`].
pub fn merge_candidate(owner: &Path, candidate: &Candidate) -> Result<MergeOutcome, String> {
    let norm = normalize_owner(owner)?;
    let guard = RepoMergeGuard::acquire(&norm.repo_root)?;
    merge_candidate_guarded(owner, candidate, &guard)
}

/// Lock-holding variant of [`merge_candidate`] for callers (Drove) that already hold the
/// repository merge guard — e.g. acquired before waiting on cancellation so integration and
/// cancellation agree on the same critical section. The guard is NOT reacquired here; the
/// caller must hold it for `owner`'s repository.
///
/// `owner` is the owner repository path (a daemon input; user-supplied paths never reach this
/// call). Validates that `candidate.target_branch` still points at the candidate base, that the
/// current `HEAD` equals that base, that the actually checked-out branch is the target (a
/// same-SHA switch to another branch is refused), and that the candidate commit is really a
/// single child of the base with the recorded tree. Overlap between the candidate's changed
/// files and any dirty (staged/unstaged/untracked) owner path returns
/// [`MergeOutcome::ManualRequired`] without mutating anything. Otherwise runs a plain
/// `git merge --ff-only --no-autostash --no-overwrite-ignore` — no stash, no reset, no clean,
/// no autostash, no overwriting ignored files — so unrelated dirty/staged/untracked owner work
/// is preserved untouched.
pub fn merge_candidate_guarded(
    owner: &Path,
    candidate: &Candidate,
    guard: &RepoMergeGuard,
) -> Result<MergeOutcome, String> {
    let norm = normalize_owner(owner)?;
    let repo = &norm.repo_root;
    candidate.validate()?;
    // The held guard must serialize THIS repository's Git common dir — a guard acquired for a
    // different repository must never silently bypass per-repository serialization.
    let repo_common = RepoMergeGuard::common_dir(repo)?;
    if guard.common_dir != repo_common {
        return Err(format!(
            "held merge guard locks {} but {} lives in {}",
            guard.common_dir.display(),
            repo.display(),
            repo_common.display()
        ));
    }

    let head = git_head_of(repo)?;
    let snapshot = head != candidate.base_commit;
    if snapshot && snapshot::snapshot_parent(repo, &candidate.base_commit).as_ref() != Some(&head) {
        return Ok(MergeOutcome::ManualRequired {
            reason: format!("stale base: HEAD moved to {head} since {}", candidate.base_commit),
            files: Vec::new(),
        });
    }

    // Target ref must exist and point at the base.
    let target_ref = format!("refs/heads/{}", candidate.target_branch);
    let target_sha = git(repo, &["rev-parse", "--verify", &target_ref], &[])
        .map_err(|e| format!("target branch check failed: {e}"))?;
    if target_sha != head {
        return Ok(MergeOutcome::ManualRequired {
            reason: format!(
                "target branch {} moved to {target_sha} since the candidate was pinned",
                candidate.target_branch
            ),
            files: Vec::new(),
        });
    }

    // The actually checked-out branch must be the target: a same-SHA switch to another branch
    // would otherwise fast-forward the wrong branch.
    match checked_out_branch(repo) {
        Some(b) if b == candidate.target_branch => {}
        Some(b) => {
            return Ok(MergeOutcome::ManualRequired {
                reason: format!(
                    "checked-out branch is {b} but the candidate targets {}; check out {} first or integrate manually",
                    candidate.target_branch, candidate.target_branch
                ),
                files: Vec::new(),
            });
        }
        None => {
            return Ok(MergeOutcome::ManualRequired {
                reason: format!("HEAD is detached; check out {} before integrating", candidate.target_branch),
                files: Vec::new(),
            });
        }
    }

    // Never attempt (nor abort) an in-progress operation owned by someone else.
    if let Err(e) = refuse_in_progress(repo) {
        return Ok(MergeOutcome::ManualRequired { reason: format!("{e}; integrate manually"), files: Vec::new() });
    }

    // Candidate identity: known object, exactly one parent equal to the base, expected tree.
    let commit = git(repo, &["rev-parse", "--verify", &format!("{}^{{commit}}", candidate.commit)], &[])
        .map_err(|e| format!("candidate commit not present in repository: {e}"))?;
    if commit != candidate.commit {
        return Ok(MergeOutcome::ManualRequired {
            reason: "candidate commit identity mismatch".into(),
            files: Vec::new(),
        });
    }
    let parents = commit_parents(repo, &candidate.commit)?;
    if parents.len() != 1 {
        return Ok(MergeOutcome::ManualRequired {
            reason: format!(
                "candidate commit has {} parents; exactly one (the base {}) is required",
                parents.len(),
                candidate.base_commit
            ),
            files: Vec::new(),
        });
    }
    if parents[0] != candidate.base_commit {
        return Ok(MergeOutcome::ManualRequired {
            reason: format!("candidate parent {} is not the recorded base {}", parents[0], candidate.base_commit),
            files: Vec::new(),
        });
    }
    let tree = git(repo, &["rev-parse", &format!("{}^{{tree}}", candidate.commit)], &[])?;
    if tree != candidate.tree {
        return Ok(MergeOutcome::ManualRequired { reason: "candidate tree mismatch".into(), files: Vec::new() });
    }

    if snapshot {
        return snapshot::apply_candidate_delta(repo, candidate);
    }

    // Overlap precheck: never touch paths the owner has dirty work on. The changed-path set is
    // derived from an authoritative Git diff of the validated commits — the deserialized
    // `changed_files` list is advisory and must never narrow this check.
    let changed: Vec<String> =
        git_z(repo, &["diff", "--name-only", "--no-renames", "-z", &candidate.base_commit, &candidate.commit], &[])?;
    let dirty = dirty_paths(repo)?;
    let overlap: Vec<String> = {
        let mut o: Vec<String> = dirty.iter().filter(|d| changed.contains(d)).cloned().collect();
        o.sort();
        o.dedup();
        o
    };
    if !overlap.is_empty() {
        return Ok(MergeOutcome::ManualRequired {
            reason: format!(
                "local changes overlap candidate files ({}); commit or move them aside, or integrate manually",
                overlap.join(", ")
            ),
            files: overlap,
        });
    }

    // Plain fast-forward merge: no stash / reset / clean / autostash, ignored files are never
    // overwritten, and unrelated dirty work stays untouched.
    let merge_env: Vec<(&str, &str)> = vec![("GIT_MERGE_AUTOEDIT", "no")];
    let merged =
        git(repo, &["merge", "--ff-only", "--no-autostash", "--no-overwrite-ignore", &candidate.commit], &merge_env);
    match merged {
        Ok(_) => {
            let head = git(repo, &["rev-parse", "HEAD"], &[])?;
            if head != candidate.commit {
                return Ok(MergeOutcome::ManualRequired {
                    reason: format!("merge reported success but HEAD is {head}"),
                    files: Vec::new(),
                });
            }
            Ok(MergeOutcome::Merged {
                landed_commit: candidate.commit.clone(),
                target_branch: candidate.target_branch.clone(),
            })
        }
        Err(e) => Ok(MergeOutcome::ManualRequired {
            reason: format!("fast-forward merge refused by git: {e}; integrate manually"),
            files: Vec::new(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Manual registration + revert
// ---------------------------------------------------------------------------

/// Registers a commit that was merged manually on the target branch.
///
/// Validates that `landed_commit` genuinely exists, is reachable on `target_branch`, and is new
/// since `base_commit`. When `candidate` is provided and the landed commit is an exact match
/// (single parent == base and identical tree), the record is exact and auto-revert safe;
/// otherwise the record is marked `manual` and unsafe for auto-revert.
pub fn record_manual_merge(
    owner: &Path,
    base_commit: &str,
    target_branch: &str,
    landed_commit: &str,
    candidate: Option<&Candidate>,
) -> Result<LandedRecord, String> {
    let norm = normalize_owner(owner)?;
    let repo = &norm.repo_root;
    require_hex_sha("base commit", base_commit)?;
    require_hex_sha("landed commit", landed_commit)?;
    require_branch_name(target_branch)?;

    let _guard = RepoMergeGuard::acquire(repo)?;

    git(repo, &["rev-parse", "--verify", &format!("{landed_commit}^{{commit}}")], &[])
        .map_err(|e| format!("landed commit not present: {e}"))?;
    let target_ref = format!("refs/heads/{target_branch}");

    let parent = snapshot::snapshot_parent(repo, base_commit);
    let origin = parent.as_deref().unwrap_or(base_commit);
    let is_on_target =
        crate::checkpoint::run_git_bytes(repo, &["merge-base", "--is-ancestor", landed_commit, &target_ref], &[], None)
            .is_ok();
    if !is_on_target {
        return Err(format!("landed commit {landed_commit} is not reachable on {target_branch}"));
    }
    let is_new =
        crate::checkpoint::run_git_bytes(repo, &["merge-base", "--is-ancestor", origin, landed_commit], &[], None)
            .is_ok();
    if !is_new || landed_commit == origin || landed_commit == base_commit {
        return Err(format!("landed commit {landed_commit} is not new since base {base_commit}"));
    }

    let mut record = LandedRecord {
        base_commit: base_commit.to_string(),
        landed_commit: landed_commit.to_string(),
        target_branch: target_branch.to_string(),
        manual: true,
        auto_revert_safe: false,
        candidate: candidate.cloned(),
        worktree_applied: false,
    };
    if let Some(c) = candidate {
        c.validate()?;
        let parents = commit_parents(repo, landed_commit)?;
        let tree = git(repo, &["rev-parse", &format!("{landed_commit}^{{tree}}")], &[]).ok();
        // Exactness requires a single-parent commit directly on the base with the candidate's
        // tree; a --no-ff merge commit (two parents) is always manual and never auto-reverted.
        let exact = parent.is_none()
            && parents.len() == 1
            && parents[0] == base_commit
            && tree.as_deref() == Some(c.tree.as_str());
        record.manual = !exact;
        record.auto_revert_safe = exact;
    }
    Ok(record)
}

/// Safely reverts a known isolated landed commit with `git revert`.
///
/// Fails closed unless the record is auto-revert safe (an exact isolated landing), the actually
/// checked-out branch is the record's target branch, and no in-progress operation exists (a
/// preexisting operation is refused and never aborted). Later *unrelated* commits on top of the
/// landed commit are allowed — the landed commit must merely remain an ancestor of HEAD with no
/// later modifications to the paths it changed. The working tree must be clean of tracked
/// changes and no untracked file may overlap the landed change set. The revert itself is a
/// plain `git revert --no-edit` (git 2.43 sequencers reject --no-overwrite-ignore, so the
/// ignored-overwrite guarantee comes from the clean prechecks above); if it conflicts, the operation this
/// call started is aborted and an error returned without leaving state behind.
pub fn revert_landed(owner: &Path, record: &LandedRecord) -> Result<String, String> {
    if record.worktree_applied {
        return Err(format!(
            "landed record {} was applied to the working tree (snapshot baseline); use the working-tree rollback",
            record.landed_commit
        ));
    }
    if !record.auto_revert_safe {
        return Err(format!(
            "landed commit {} was merged manually; automatic revert is disabled (revert manually if needed)",
            record.landed_commit
        ));
    }
    require_hex_sha("base commit", &record.base_commit)?;
    require_hex_sha("landed commit", &record.landed_commit)?;
    require_branch_name(&record.target_branch)?;
    let norm = normalize_owner(owner)?;
    let repo = &norm.repo_root;
    let _guard = RepoMergeGuard::acquire(repo)?;

    // The actually checked-out branch must be the record's target branch.
    match checked_out_branch(repo) {
        Some(b) if b == record.target_branch => {}
        Some(b) => {
            return Err(format!(
                "checked-out branch is {b} but the landed record targets {}; check out {} first",
                record.target_branch, record.target_branch
            ));
        }
        None => return Err(format!("HEAD is detached; check out {} before reverting", record.target_branch)),
    }

    // Refuse preexisting operations up front so the abort path below can only ever abort an
    // operation this call started.
    refuse_in_progress(repo)?;

    // Correct base: the landed commit must remain an isolated single child of the recorded
    // base — a --no-ff merge can never be auto-reverted.
    let parents = commit_parents(repo, &record.landed_commit)?;
    if parents.len() != 1 || parents[0] != record.base_commit {
        return Err(format!(
            "landed commit {} is not an isolated single child of base {}; refusing to auto-revert",
            record.landed_commit, record.base_commit
        ));
    }

    let head = git(repo, &["rev-parse", "HEAD"], &[])?;
    let is_ancestor = crate::checkpoint::run_git_bytes(
        repo,
        &["merge-base", "--is-ancestor", &record.landed_commit, "HEAD"],
        &[],
        None,
    )
    .is_ok();
    if !is_ancestor {
        return Err(format!(
            "landed commit {} is not an ancestor of HEAD ({head}); refusing to revert non-isolated state",
            record.landed_commit
        ));
    }

    let landed_paths = git_z(
        repo,
        &["diff", "--name-only", "--no-renames", "-z", &format!("{}^", record.landed_commit), &record.landed_commit],
        &[],
    )?;
    // Later unrelated commits are fine, but any later change to the landed paths is a conflict.
    let later_paths = git_z(repo, &["diff", "--name-only", "--no-renames", "-z", &record.landed_commit, "HEAD"], &[])?;
    let conflicting: Vec<String> = {
        let mut o: Vec<String> = later_paths.iter().filter(|p| landed_paths.contains(p)).cloned().collect();
        o.sort();
        o.dedup();
        o
    };
    if !conflicting.is_empty() {
        return Err(format!(
            "later commits modified files changed by the landed commit ({}); revert manually",
            conflicting.join(", ")
        ));
    }

    let dirty = dirty_paths(repo)?;
    let overlap: Vec<String> = {
        let mut o: Vec<String> = dirty.iter().filter(|d| landed_paths.contains(d)).cloned().collect();
        o.sort();
        o.dedup();
        o
    };
    if !overlap.is_empty() {
        return Err(format!("local changes overlap the landed commit ({}); revert manually", overlap.join(", ")));
    }
    // Fail closed on any staged or unstaged tracked change at all (an errored diff is treated
    // as dirty, never as clean).
    let tracked_changes = git_z(repo, &["diff", "HEAD", "--name-only", "-z"], &[])?;
    if !tracked_changes.is_empty() {
        return Err(format!(
            "working tree has tracked changes ({}); revert manually after committing or moving them",
            tracked_changes.join(", ")
        ));
    }

    // Protect ignored and other invisible-on-state files the revert would restore or rewrite.
    refuse_restoring_over_local_artifacts(repo, &landed_paths)?;

    let mut revert_env = actor_env();
    let autoedit = ("GIT_MERGE_AUTOEDIT", "no");
    revert_env.push(autoedit);
    match git(repo, &["revert", "--no-edit", &record.landed_commit], &revert_env) {
        Ok(_) => git(repo, &["rev-parse", "HEAD"], &[]),
        Err(e) => {
            // Only reachable after the in-progress refusal above, so any sequencer state is ours.
            let _ = crate::checkpoint::run_git_bytes(repo, &["revert", "--abort"], &[], None);
            Err(format!("revert conflicted (no changes were kept): {e}"))
        }
    }
}

// ---------------------------------------------------------------------------
// Discard
// ---------------------------------------------------------------------------

/// Fails closed when the revert restoring or rewriting `landed_paths` would clobber local disk
/// state that `git status` cannot see: a directory occupying a path the commit expects as a
/// file, a regular file occupying a parent-directory prefix (path prefix collision), or an
/// existing untracked — typically ignored — file at a path the revert restores (ignored files
/// are invisible to the status-based checks above). Only the specific literal landed paths are
/// probed; the potentially huge set of ignored artifacts is never listed.
fn refuse_restoring_over_local_artifacts(repo_root: &Path, landed_paths: &[String]) -> Result<(), String> {
    let mut blocked: Vec<String> = Vec::new();
    for rel in landed_paths {
        let abs = repo_root.join(rel);
        // A regular file sitting where a parent directory of `rel` must exist.
        let segments: Vec<&str> = rel.split('/').collect();
        let mut prefix = PathBuf::new();
        for seg in &segments[..segments.len().saturating_sub(1)] {
            prefix.push(seg);
            if repo_root.join(&prefix).is_file() {
                blocked.push(format!("{rel} (file occupies parent path {})", prefix.display()));
            }
        }
        if abs.is_dir() {
            blocked.push(format!("{rel} (directory occupies the path)"));
        } else if abs.exists()
            && crate::checkpoint::run_git_bytes(repo_root, &["ls-files", "--error-unmatch", "--", rel], &[], None)
                .is_err()
        {
            // Not in the index while present on disk: an ignored/untracked local artifact the
            // revert would overwrite.
            blocked.push(format!("{rel} (untracked/ignored local file would be overwritten)"));
        }
    }
    if blocked.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "local files would be overwritten by the revert: {}; move them aside or revert manually",
            blocked.join(", ")
        ))
    }
}

/// Checks a worktree created by [`create_detached_worktree`].
///
/// The path is validated against `git worktree list` of the repository *and* must carry this
/// module's ownership marker in its private Git dir, so neither an arbitrary path nor another
/// registered (foreign) worktree can ever be removed; removal is delegated to
/// `git worktree remove` and the main worktree is always refused.
pub(crate) fn validate_owned_worktree(repo_root: &Path, dir: &Path) -> Result<(), String> {
    if dir.is_symlink() {
        return Err("refusing a symlink in place of an owned worktree".into());
    }
    let listing = git(repo_root, &["worktree", "list", "--porcelain"], &[])?;
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut registered = false;
    for line in listing.lines().filter(|l| l.starts_with("worktree ")) {
        if let Ok(p) = PathBuf::from(line.trim_start_matches("worktree ")).canonicalize()
            && p == canonical
        {
            registered = true;
            break;
        }
    }
    if !registered {
        return Err(format!("{} is not a registered worktree of this repository", dir.display()));
    }
    if canonical == repo_root.canonicalize().unwrap_or_else(|_| repo_root.to_path_buf()) {
        return Err("refusing to remove the main worktree".into());
    }
    let marker = ownership_marker_path(dir)?;
    if !marker.exists() {
        return Err(format!(
            "{} is a registered worktree but not owned by herdr2; refusing to remove it",
            dir.display()
        ));
    }
    Ok(())
}

pub fn discard_owned_worktree(repo_root: &Path, dir: &Path) -> Result<(), String> {
    validate_owned_worktree(repo_root, dir)?;
    git(repo_root, &["worktree", "remove", "--force", &dir.to_string_lossy()], &[])?;
    Ok(())
}

/// Deletes the hidden ref retaining a candidate commit.
pub fn drop_candidate_ref(repo_root: &Path, candidate: &Candidate) -> Result<(), String> {
    candidate.validate()?;
    let ref_name = candidate.ref_name();
    let _ = git(repo_root, &["update-ref", "-d", &ref_name], &[]);
    Ok(())
}

/// Discards an owned worktree and (when supplied) the candidate ref retaining its commit.
pub fn discard(repo_root: &Path, worktree: &OwnedWorktree, candidate: Option<&Candidate>) -> Result<(), String> {
    discard_owned_worktree(repo_root, &worktree.dir)?;
    if let Some(c) = candidate {
        drop_candidate_ref(repo_root, c)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
