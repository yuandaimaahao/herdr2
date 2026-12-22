//! Session worktree auto-isolation: `agent.run --worktree auto|always|off` and
//! `terminal.run --worktree …` run a session inside a daemon-owned Git worktree so a busy or
//! dirty origin checkout never blocks new work. Merge-back (`worktree.merge`) fast-forwards
//! — auto-rebasing in the worktree first when the origin moved — and close-time cleanup
//! (`cleanup_session_worktree_safe`) never deletes unmerged commits or dirty files.

use std::path::Path;

use clap::ValueEnum;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::reuse::ACTIVE_BASE_FILE;
use super::{NormalizedOwner, git, git_head_of, ownership_marker_path};
use crate::rpc::RpcError;
use crate::runtime::Core;

/// Per-repository Git config selecting the session worktree policy (`auto | always | off`).
pub const SESSION_WORKTREE_CONFIG_KEY: &str = "herdr2.sessionWorktree";

const SESSION_BRANCH_PREFIX: &str = "herdr2/session/";

/// When a session should run inside a daemon-owned isolated worktree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum SessionWorktreeMode {
    /// Isolate only when the origin checkout is occupied: dirty, another live session
    /// working in it, or the repository sets `herdr2.sessionWorktree=always`.
    #[default]
    Auto,
    /// Always isolate into a fresh session worktree.
    Always,
    /// Never isolate; run in the requested checkout.
    Off,
}

/// A prepared isolated session checkout handed back to the spawn path.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionWorktreeSetup {
    /// Directory the session should run in (origin subdirectory mirrored inside the worktree).
    pub exec_cwd: String,
    /// Absolute worktree path recorded on the session lineage.
    pub worktree_path: String,
    /// Origin repository root the worktree was created from.
    pub worktree_origin: String,
    /// Core-owned branch the session commits on.
    pub worktree_branch: String,
    /// Origin HEAD the worktree was created from.
    pub base_commit: String,
}

/// True when `cwd` resolves inside `root` (canonicalized on both sides).
fn cwd_within(cwd: &str, root: &Path) -> bool {
    std::fs::canonicalize(Path::new(cwd)).map(|c| c.starts_with(root)).unwrap_or(false)
}

fn trashed(labels: &std::collections::BTreeMap<String, String>) -> bool {
    labels.get("herdr.trashed").is_some_and(|s| !s.is_empty())
}

/// Resolved per-repository policy plus the origin snapshot used for creation.
struct OriginPlan {
    norm: NormalizedOwner,
    config: Option<String>,
}

/// Validates the origin checkout for isolation. `Ok(None)` is a graceful fallback (run in
/// place); `Err` is the actionable refusal required by `always`.
fn resolve_policy(requested_cwd: &str, mode: SessionWorktreeMode) -> Result<Option<OriginPlan>, String> {
    let strict = mode == SessionWorktreeMode::Always;
    let refused = |why: String| {
        if strict { Err(format!("--worktree always: {why}")) } else { Ok(None) }
    };
    let norm = match super::normalize_owner(Path::new(requested_cwd)) {
        Ok(n) => n,
        Err(e) => return refused(format!("not a usable Git checkout ({e})")),
    };
    if super::provider::external(&norm.repo_root.to_string_lossy())
        && !super::provider::paired_supported(&norm.repo_root)
    {
        if let Some(untrusted) = super::provider::untrusted_provider(&norm.repo_root) {
            return refused(untrusted.blocked_message(Path::new(requested_cwd)));
        }
        return refused(
            "external workspace providers manage their own isolation; session worktrees do not apply".into(),
        );
    }
    if let Err(e) = super::rebase::refuse_in_progress_in(&norm.repo_root) {
        return refused(format!("a Git operation is already in progress ({e})"));
    }
    let config = git(&norm.repo_root, &["config", "--get", SESSION_WORKTREE_CONFIG_KEY], &[])
        .ok()
        .map(|s| s.trim().to_lowercase());
    Ok(Some(OriginPlan { norm, config }))
}

/// The origin checkout counts as occupied when a live, non-trashed, non-pair session is
/// working in it directly (not in one of its linked worktrees) or it has dirty paths.
fn origin_occupied(core: &Core, norm: &NormalizedOwner) -> bool {
    if super::rebase::dirty_files_in(&norm.repo_root).map(|d| !d.is_empty()).unwrap_or(false) {
        return true;
    }
    let st = core.lock();
    let root = norm.repo_root.as_path();
    let session_inside = |cwd: &str,
                          lineage: Option<&crate::handoff::Lineage>,
                          labels: &std::collections::BTreeMap<String, String>,
                          live: bool| {
        if !live || trashed(labels) || crate::pair::is_pair_child_label(labels) {
            return false;
        }
        let isolated = lineage.and_then(|l| l.worktree_path.as_deref()).is_some_and(|s| !s.trim().is_empty());
        !isolated && cwd_within(cwd, root)
    };
    for a in st.reg.agents.values() {
        if session_inside(&a.cwd, a.lineage.as_ref(), &a.labels, a.is_live()) {
            return true;
        }
    }
    for t in st.pty_reg.terminals.values() {
        if session_inside(&t.cwd, t.lineage.as_ref(), &t.labels, t.is_live()) {
            return true;
        }
    }
    false
}

/// Prepares an isolated session worktree when the requested checkout should be isolated.
/// `Ok(None)` means "run in `requested_cwd` as usual".
pub async fn prepare_session_worktree(
    core: &std::sync::Arc<Core>,
    requested_cwd: &str,
    mode: SessionWorktreeMode,
    worktree_name: Option<&str>,
) -> Result<Option<SessionWorktreeSetup>, RpcError> {
    if mode == SessionWorktreeMode::Off {
        return Ok(None);
    }
    let plan = {
        let requested_cwd = requested_cwd.to_string();
        tokio::task::spawn_blocking(move || resolve_policy(&requested_cwd, mode))
            .await
            .map_err(|e| RpcError::internal(format!("session worktree task failed: {e}")))?
            .map_err(RpcError::invalid_params)?
    };
    let Some(plan) = plan else {
        return Ok(None);
    };
    if mode == SessionWorktreeMode::Auto && plan.config.as_deref() == Some("off") {
        return Ok(None);
    }
    // `always` (requested or configured) isolates unconditionally; `auto` only when the
    // origin checkout is occupied.
    let forced = mode == SessionWorktreeMode::Always || plan.config.as_deref() == Some("always");
    if !forced && !origin_occupied(core, &plan.norm) {
        return Ok(None);
    }
    let state_dir = core.paths.state.clone();
    let norm = plan.norm;
    let worktree_name = worktree_name.map(str::to_string);
    tokio::task::spawn_blocking(move || create_session_worktree(&norm, &state_dir, worktree_name.as_deref()))
        .await
        .map_err(|e| RpcError::internal(format!("session worktree task failed: {e}")))?
        .map(Some)
        .map_err(RpcError::invalid_params)
}

/// Validates an explicit `worktree_name` as a safe Git branch name and returns it trimmed.
fn validate_worktree_name(raw: &str) -> Result<&str, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("worktree name must not be empty".into());
    }
    let invalid = |why: &str| Err(format!("invalid worktree name {name:?}: {why}"));
    if name.starts_with('/') || name.ends_with('/') {
        return invalid("must not start or end with '/'");
    }
    if name.starts_with('-') || name.ends_with('-') {
        return invalid("must not start or end with '-'");
    }
    if name.contains("..") {
        return invalid("must not contain '..'");
    }
    if name.contains("//") {
        return invalid("must not contain '//'");
    }
    if name.contains("@{") {
        return invalid("must not contain '@{'");
    }
    if name.ends_with(".lock") || name.split('/').any(|segment| segment.ends_with(".lock")) {
        return invalid("must not end with '.lock'");
    }
    if name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return invalid("must not contain whitespace or control characters");
    }
    if name.chars().any(|c| matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')) {
        return invalid("contains characters invalid in a Git branch name");
    }
    if name.split('/').any(|segment| segment.is_empty() || segment.starts_with('.')) {
        return invalid("path segments must not start with '.'");
    }
    Ok(name)
}

/// Turns a validated branch name into one safe directory segment (`/` and other chars become `-`).
fn custom_dir_slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    let slug = out.trim_matches('-');
    if slug.is_empty() { "worktree".into() } else { slug.to_string() }
}

/// Creates the isolated checkout from the origin HEAD: `git worktree add -b <branch>
/// <dir> <head>` (works even when the origin has uncommitted dirty files) plus the ownership
/// marker and active-base marker written into the worktree's private Git dir.
fn create_session_worktree(
    norm: &NormalizedOwner,
    state_dir: &Path,
    worktree_name: Option<&str>,
) -> Result<SessionWorktreeSetup, String> {
    let repo_name =
        norm.repo_root.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".into());
    let repo_slug = crate::checkpoint::slug_segment(&repo_name);
    let custom = worktree_name.map(str::trim).filter(|s| !s.is_empty());
    let (branch, dir_name) = match custom {
        Some(raw) => {
            let branch = validate_worktree_name(raw)?;
            let existing =
                git(&norm.repo_root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")], &[]);
            if existing.is_ok() {
                return Err(format!("branch {branch:?} already exists; choose another --worktree-name"));
            }
            (branch.to_string(), format!("{repo_slug}-{}", custom_dir_slug(branch)))
        }
        None => {
            let tag = format!("{repo_slug}-{}", crate::platform::random_hex());
            (format!("{SESSION_BRANCH_PREFIX}{tag}"), tag)
        }
    };
    let sessions_dir = state_dir.join("worktrees").join("sessions");
    std::fs::create_dir_all(&sessions_dir).map_err(|e| format!("failed creating sessions dir: {e}"))?;
    let dir = if custom.is_some() {
        let mut candidate = sessions_dir.join(&dir_name);
        while candidate.exists() {
            let suffix = crate::platform::random_hex();
            candidate = sessions_dir.join(format!("{dir_name}-{}", &suffix[..8]));
        }
        candidate
    } else {
        sessions_dir.join(&dir_name)
    };
    let tag = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or(dir_name);
    super::require_hex_sha("session base", &norm.head)?;
    let caps = super::provider::paired_capabilities(&norm.repo_root);
    let paired = caps.is_some();
    if !paired && super::provider::bound(&norm.repo_root) {
        if let Some(untrusted) = super::provider::untrusted_provider(&norm.repo_root) {
            return Err(untrusted.blocked_message(&norm.repo_root));
        }
        return Err("workspace provider unavailable; refusing plain Git fallback".into());
    }
    if paired {
        super::provider::paired_create(&norm.repo_root, &dir, &branch, None, false)?;
    } else {
        git(&norm.repo_root, &["worktree", "add", "-b", &branch, &dir.to_string_lossy(), &norm.head], &[])?;
    }
    let marked = super::provider::mark_session(&norm.repo_root, &dir, &norm.head, &tag, caps.as_deref());
    if let Err(e) = marked {
        if paired {
            let _ = super::provider::paired_remove(&norm.repo_root, &dir, true, true, false);
        } else {
            let _ = git(&norm.repo_root, &["worktree", "remove", "--force", &dir.to_string_lossy()], &[]);
        }
        return Err(e);
    }
    if let Ok(marker) = ownership_marker_path(&dir) {
        let _ = std::fs::write(marker.with_file_name(ACTIVE_BASE_FILE), format!("{}\n", norm.head));
    }
    let exec_dir = if norm.subdir.is_empty() { dir.clone() } else { dir.join(&norm.subdir) };
    Ok(SessionWorktreeSetup {
        exec_cwd: exec_dir.to_string_lossy().into_owned(),
        worktree_path: dir.to_string_lossy().into_owned(),
        worktree_origin: norm.repo_root.to_string_lossy().into_owned(),
        worktree_branch: branch,
        base_commit: norm.head.clone(),
    })
}

/// Close-time cleanup for a session worktree: refuses anything unowned, dirty or unmerged —
/// the tip must already be an ancestor of the origin HEAD (`already_merged` is advisory;
/// the ancestor check is always authoritative) — then removes the worktree without
/// `--force` and deletes the branch with safe `git branch -d`. Returns `true` when removed.
pub fn cleanup_session_worktree_safe(origin: &str, wt_path: &Path, branch: Option<&str>, already_merged: bool) -> bool {
    let _ = already_merged;
    let Ok(repo) = Path::new(origin).canonicalize() else { return false };
    if super::validate_owned_worktree(&repo, wt_path).is_err() {
        return false;
    }
    if super::provider::paired_supported(&repo) {
        return super::provider::paired_remove(&repo, wt_path, false, true, true).map(|r| r.removed).unwrap_or(false);
    }
    if super::provider::paired_session(wt_path) {
        return false;
    }
    if super::branch::clean_worktree_reason(wt_path).is_some() {
        return false;
    }
    let tip = match branch.map(str::trim).filter(|s| !s.is_empty()) {
        Some(b) => match git(&repo, &["rev-parse", "--verify", &format!("refs/heads/{b}")], &[]) {
            Ok(sha) => sha,
            Err(_) => return false,
        },
        None => match git(wt_path, &["rev-parse", "HEAD"], &[]) {
            Ok(sha) => sha,
            Err(_) => return false,
        },
    };
    let Ok(head) = git_head_of(&repo) else { return false };
    if !super::branch::is_ancestor(&repo, &tip, &head).unwrap_or(false) {
        return false;
    }
    if git(&repo, &["worktree", "remove", &wt_path.to_string_lossy()], &[]).is_err() {
        return false;
    }
    if let Some(b) = branch.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = git(&repo, &["branch", "-d", b], &[]);
    }
    true
}

/// Git-only verdict of a merge-back attempt. The RPC layer turns this into statuses,
/// delegates conflicts to live sessions, marks lineage and cleans up.
#[derive(Debug)]
pub(crate) enum SessionMergeOutcome {
    /// The session tip is already contained in the origin HEAD.
    UpToDate,
    /// Fast-forwarded, possibly after an in-worktree auto-rebase onto the origin tip.
    Merged { landed_commit: String, rebased: bool, recovery_ref: Option<String> },
    /// The origin checkout cannot be touched right now (dirty, detached or busy).
    ManualRequired { files: Vec<String>, reason: String },
    /// True textual conflicts. `recovery_ref` is set when a paused rebase was already
    /// started in the worktree for delegated resolution.
    Conflict { files: Vec<String>, preflight: crate::worktree::rebase::MergePreflight, recovery_ref: Option<String> },
}

/// Fast-forwards `origin` to `commit` under the repository merge guard, re-verifying that
/// the checkout is still clean and still at `head_expect`.
fn ff_merge_under_guard(origin: &Path, head_expect: &str, commit: &str) -> Result<String, String> {
    let _guard = super::RepoMergeGuard::acquire(origin)?;
    if super::rebase::refuse_in_progress_in(origin).is_err() {
        return Err("a Git operation is in progress in the origin checkout".into());
    }
    if super::rebase::dirty_files_in(origin).map(|d| !d.is_empty()).unwrap_or(true) {
        return Err("the origin checkout became dirty".into());
    }
    if git_head_of(origin)? != head_expect {
        return Err("the origin HEAD moved during the merge".into());
    }
    let env: [(&str, &str); 1] = [("GIT_MERGE_AUTOEDIT", "no")];
    git(origin, &["merge", "--ff-only", "--no-autostash", "--no-overwrite-ignore", commit], &env)?;
    git_head_of(origin)
}

/// Rebases the session worktree onto the origin tip. `abort_on_conflict=false` leaves the
/// rebase paused for delegated resolution.
fn rebase_session_wt(
    wt: &Path,
    branch: &str,
    merge_base: &str,
    origin_head: &str,
    tag: &str,
    abort: bool,
) -> Result<crate::worktree::rebase::RebaseOutcome, String> {
    crate::worktree::rebase::rebase_branch_in_worktree(wt, branch, merge_base, origin_head, tag, abort)
}

/// Merges a session worktree back into its origin checkout: direct fast-forward when the
/// origin never moved, otherwise an in-worktree auto-rebase onto the origin tip first.
/// Conflicts are reported without touching anything when `auto_resolve` is false; with it,
/// the rebase is started paused in the worktree so a live session can resolve it.
pub(crate) fn merge_session_worktree(
    origin: &Path,
    wt: &Path,
    branch: Option<&str>,
    tag: &str,
    auto_resolve: bool,
) -> Result<SessionMergeOutcome, String> {
    let supported = super::provider::paired_supported(origin);
    if !supported && super::provider::paired_session(wt) {
        return Err("session provider unavailable; refusing plain Git merge".into());
    }
    if supported {
        let res = super::provider::paired_merge(origin, wt, false, false)?;
        return match res.status.as_str() {
            "up_to_date" => Ok(SessionMergeOutcome::UpToDate),
            "merged" => Ok(SessionMergeOutcome::Merged {
                landed_commit: res.landed_commit.unwrap_or_default(),
                rebased: res.rebased,
                recovery_ref: None,
            }),
            "conflict" => {
                let target_head = git_head_of(origin).unwrap_or_default();
                let files = res.files;
                Ok(SessionMergeOutcome::Conflict {
                    files: files.clone(),
                    preflight: crate::worktree::rebase::MergePreflight {
                        target_head,
                        ahead_commits: Vec::new(),
                        overlapping_files: files.clone(),
                        clean_mergeable: false,
                        conflict_files: files,
                    },
                    recovery_ref: None,
                })
            }
            _ => Ok(SessionMergeOutcome::ManualRequired {
                files: res.files,
                reason: res.reason.unwrap_or_else(|| format!("paired merge status: {}", res.status)),
            }),
        };
    }
    if super::rebase::refuse_in_progress_in(origin).is_err() {
        return Err("a Git operation is in progress in the origin checkout".into());
    }
    let Some(target_branch) = super::rebase::checked_out_branch_of(origin) else {
        return Ok(SessionMergeOutcome::ManualRequired {
            files: Vec::new(),
            reason: "origin HEAD is detached; check out the target branch first".into(),
        });
    };
    let origin_head = git_head_of(origin)?;
    let session_head = git(wt, &["rev-parse", "HEAD"], &[])?;
    let wt_dirty = super::rebase::dirty_files_in(wt)?;
    if !wt_dirty.is_empty() {
        return Ok(SessionMergeOutcome::ManualRequired {
            files: wt_dirty,
            reason: "the session worktree has uncommitted changes; commit them first".into(),
        });
    }
    let merge_base = git(origin, &["merge-base", &origin_head, &session_head], &[])?;
    if super::branch::is_ancestor(origin, &session_head, &origin_head)? {
        return Ok(SessionMergeOutcome::UpToDate);
    }
    let origin_dirty = super::rebase::dirty_files_in(origin)?;
    if !origin_dirty.is_empty() {
        return Ok(SessionMergeOutcome::ManualRequired {
            files: origin_dirty,
            reason: "the origin checkout has uncommitted changes; commit or move them aside first".into(),
        });
    }
    let preflight = crate::worktree::rebase::preflight_merge(origin, &merge_base, &target_branch, &session_head)?;
    if origin_head == merge_base {
        let landed = ff_merge_under_guard(origin, &origin_head, &session_head)?;
        return Ok(SessionMergeOutcome::Merged { landed_commit: landed, rebased: false, recovery_ref: None });
    }
    let Some(branch) = branch.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(SessionMergeOutcome::ManualRequired {
            files: Vec::new(),
            reason: "session worktree has no task branch; merge manually".into(),
        });
    };
    if preflight.clean_mergeable {
        match rebase_session_wt(wt, branch, &merge_base, &origin_head, tag, true)? {
            crate::worktree::rebase::RebaseOutcome::Clean { new_head, recovery_ref, .. } => {
                let landed = ff_merge_under_guard(origin, &origin_head, &new_head)?;
                Ok(SessionMergeOutcome::Merged {
                    landed_commit: landed,
                    rebased: true,
                    recovery_ref: Some(recovery_ref),
                })
            }
            other => Ok(SessionMergeOutcome::ManualRequired {
                files: Vec::new(),
                reason: format!("unexpected rebase outcome during merge-back: {other:?}"),
            }),
        }
    } else if auto_resolve {
        // Delegated resolution: start the rebase PAUSED in the worktree (origin untouched)
        // so the live session can resolve it; the caller sends the prompt.
        match rebase_session_wt(wt, branch, &merge_base, &origin_head, tag, false)? {
            crate::worktree::rebase::RebaseOutcome::Clean { new_head, recovery_ref, .. } => {
                let landed = ff_merge_under_guard(origin, &origin_head, &new_head)?;
                Ok(SessionMergeOutcome::Merged {
                    landed_commit: landed,
                    rebased: true,
                    recovery_ref: Some(recovery_ref),
                })
            }
            crate::worktree::rebase::RebaseOutcome::Conflict { recovery_ref, conflict_files, .. } => {
                Ok(SessionMergeOutcome::Conflict { files: conflict_files, preflight, recovery_ref: Some(recovery_ref) })
            }
        }
    } else {
        Ok(SessionMergeOutcome::Conflict { files: preflight.conflict_files.clone(), preflight, recovery_ref: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::CoreInfo;
    use crate::worktree::OWNERSHIP_MARKER;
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

    fn init_repo(tag: &str) -> PathBuf {
        let root = crate::test_tmp().join(format!("h2-session-{tag}-{}", crate::platform::random_hex()));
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

    fn make_session_wt(owner: &Path, base: &str) -> (PathBuf, String) {
        let parent = crate::test_tmp().join(format!("h2-session-wt-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&parent).unwrap();
        let dir = parent.join("wt");
        let branch = format!("{SESSION_BRANCH_PREFIX}t-{}", crate::platform::random_hex());
        run(owner, &["worktree", "add", "-b", &branch, &dir.to_string_lossy(), base]);
        // Mimic `worktree::create_at`: the ownership marker lives in the worktree's git dir.
        let git_dir = run(&dir, &["rev-parse", "--absolute-git-dir"]);
        std::fs::write(
            Path::new(&git_dir).join(crate::worktree::OWNERSHIP_MARKER),
            format!("repo={}\nbase={base}\ncreated=test\n", owner.canonicalize().unwrap().display()),
        )
        .unwrap();
        (dir, branch)
    }

    #[test]
    fn provider_session_without_owner_hook_is_retained() {
        let owner = init_repo("retired");
        let base = commit_all(&owner, "hello", "hello", "init");
        let (wt, branch) = make_session_wt(&owner, &base);
        let marker = super::super::ownership_marker_path(&wt).unwrap();
        std::fs::remove_file(&marker).unwrap();
        super::super::provider::mark_session(&owner, &wt, &base, "test", Some(&[])).unwrap();
        assert!(super::merge_session_worktree(&owner, &wt, Some(&branch), "test", false).is_err());
        assert!(!super::cleanup_session_worktree_safe(owner.to_str().unwrap(), &wt, Some(&branch), true));
        crate::worktree::cleanup_fork_worktree(owner.to_str().unwrap(), &wt, Some(&branch));
        assert!(wt.is_dir());
        std::fs::remove_dir_all(wt.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(owner).unwrap();
    }

    fn test_core(tag: &str) -> std::sync::Arc<Core> {
        let root = crate::test_tmp().join(format!("h2-session-core-{tag}-{}", crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.clone(),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        Core::start(paths, CoreInfo { id: "here".into(), name: "here".into() }).unwrap()
    }

    fn live_agent(core: &Core, cwd: &Path) {
        let mut st = core.lock();
        let id = st
            .reg
            .create(
                crate::agents::NewAgent {
                    argv: vec!["main".into()],
                    cwd: cwd.to_string_lossy().into(),
                    keep: true,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        st.reg.agents.get_mut(&id).expect("created").state = "live".into();
    }

    #[tokio::test]
    async fn auto_falls_back_on_idle_clean_checkout() {
        let core = test_core("idle");
        let owner = init_repo("idle");
        commit_all(&owner, "f.txt", "base\n", "base");
        assert!(
            prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Auto, None)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn auto_isolates_dirty_main_without_touching_dirty_files() {
        let core = test_core("dirty");
        let owner = init_repo("dirty");
        commit_all(&owner, "f.txt", "base\n", "base");
        std::fs::write(owner.join("wip.txt"), b"owner wip\n").unwrap();
        let setup = prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Auto, None)
            .await
            .unwrap()
            .expect("dirty origin must isolate");
        assert_eq!(setup.worktree_origin, std::fs::canonicalize(&owner).unwrap().to_string_lossy());
        assert!(setup.worktree_branch.starts_with(SESSION_BRANCH_PREFIX));
        assert!(Path::new(&setup.worktree_path).is_dir());
        assert!(Path::new(&setup.exec_cwd).is_dir());
        assert_eq!(setup.base_commit, run(&owner, &["rev-parse", "HEAD"]));
        // The owner's dirty file is untouched and the marker proves ownership.
        assert_eq!(std::fs::read(owner.join("wip.txt")).unwrap(), b"owner wip\n");
        let git_dir = run(Path::new(&setup.worktree_path), &["rev-parse", "--absolute-git-dir"]);
        assert!(Path::new(&git_dir).join(OWNERSHIP_MARKER).exists());
    }

    #[tokio::test]
    async fn auto_isolates_when_a_live_session_occupies_the_checkout() {
        let core = test_core("occupied");
        let owner = init_repo("occupied");
        commit_all(&owner, "f.txt", "base\n", "base");
        live_agent(&core, &owner);
        let setup = prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Auto, None)
            .await
            .unwrap()
            .expect("occupied origin must isolate");
        assert!(Path::new(&setup.worktree_path).is_dir());
    }

    #[tokio::test]
    async fn auto_falls_back_on_non_git_and_config_off() {
        let core = test_core("fallback");
        let plain = crate::test_tmp().join(format!("h2-session-plain-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&plain).unwrap();
        assert!(
            prepare_session_worktree(&core, &plain.to_string_lossy(), SessionWorktreeMode::Auto, None)
                .await
                .unwrap()
                .is_none()
        );

        let owner = init_repo("configoff");
        commit_all(&owner, "f.txt", "base\n", "base");
        run(&owner, &["config", SESSION_WORKTREE_CONFIG_KEY, "off"]);
        assert!(
            prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Auto, None)
                .await
                .unwrap()
                .is_none()
        );
        // An explicit `off` never isolates either.
        assert!(
            prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Off, None)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn config_always_isolates_even_when_clean_and_idle() {
        let core = test_core("configalways");
        let owner = init_repo("configalways");
        commit_all(&owner, "f.txt", "base\n", "base");
        run(&owner, &["config", SESSION_WORKTREE_CONFIG_KEY, "always"]);
        let setup = prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Auto, None)
            .await
            .unwrap()
            .expect("configured always must isolate");
        assert!(setup.worktree_branch.starts_with(SESSION_BRANCH_PREFIX));
    }

    #[tokio::test]
    async fn always_refuses_non_git_while_off_and_auto_stay_quiet() {
        let core = test_core("always");
        let plain = crate::test_tmp().join(format!("h2-session-plain2-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&plain).unwrap();
        let err = prepare_session_worktree(&core, &plain.to_string_lossy(), SessionWorktreeMode::Always, None)
            .await
            .unwrap_err();
        assert!(err.message.contains("--worktree always"), "{}", err.message);
        assert!(
            prepare_session_worktree(&core, &plain.to_string_lossy(), SessionWorktreeMode::Off, None)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn merge_back_fast_forwards_then_supports_rollback() {
        let owner = init_repo("ff");
        let base = commit_all(&owner, "f.txt", "base\n", "base");
        let (wt, branch) = make_session_wt(&owner, &base);
        let tip = commit_all(&wt, "g.txt", "session g\n", "session adds g");

        let outcome = merge_session_worktree(&owner, &wt, Some(&branch), "session-x", false).unwrap();
        let SessionMergeOutcome::Merged { landed_commit, rebased, recovery_ref } = outcome else {
            panic!("expected a fast-forward merge, got {outcome:?}");
        };
        assert!(!rebased);
        assert!(recovery_ref.is_none());
        assert_eq!(landed_commit, tip);
        assert_eq!(run(&owner, &["rev-parse", "HEAD"]), tip);
        assert_eq!(std::fs::read(owner.join("g.txt")).unwrap(), b"session g\n");
        // Re-merging is up-to-date; the worktree is now fully contained.
        assert!(matches!(
            merge_session_worktree(&owner, &wt, Some(&branch), "session-x", false).unwrap(),
            SessionMergeOutcome::UpToDate
        ));
    }

    #[test]
    fn merge_back_autorebases_onto_moved_main() {
        let owner = init_repo("rebase-merge");
        let base = commit_all(&owner, "f.txt", "base\n", "base");
        let (wt, branch) = make_session_wt(&owner, &base);
        commit_all(&wt, "g.txt", "session g\n", "session adds g");
        // Main moves ahead with a disjoint file while the session works.
        let target = commit_all(&owner, "h.txt", "main h\n", "main adds h");

        let pre_tip = run(&wt, &["rev-parse", "HEAD"]);
        let outcome = merge_session_worktree(&owner, &wt, Some(&branch), "session-x", false).unwrap();
        let SessionMergeOutcome::Merged { landed_commit, rebased, recovery_ref } = outcome else {
            panic!("expected an auto-rebase merge, got {outcome:?}");
        };
        assert!(rebased);
        assert_eq!(recovery_ref.as_deref(), Some("refs/herdr2/recovery/session-x"));
        assert_eq!(run(&owner, &["rev-parse", "refs/herdr2/recovery/session-x"]), pre_tip);
        assert_eq!(run(&owner, &["rev-parse", "HEAD"]), landed_commit);
        assert!(crate::worktree::branch::is_ancestor(&owner, &target, &landed_commit).unwrap());
        assert_eq!(std::fs::read(owner.join("g.txt")).unwrap(), b"session g\n");
        assert_eq!(std::fs::read(owner.join("h.txt")).unwrap(), b"main h\n");
        // The worktree branch now sits on top of the merged main.
        assert_eq!(run(&wt, &["rev-parse", "HEAD"]), landed_commit);
    }

    #[test]
    fn merge_back_conflict_without_delegate_touches_nothing() {
        let owner = init_repo("conflict");
        let base = commit_all(&owner, "f.txt", "base\n", "base");
        let (wt, branch) = make_session_wt(&owner, &base);
        commit_all(&wt, "f.txt", "session edit\n", "session edits f");
        let target = commit_all(&owner, "f.txt", "main edit\n", "main edits f");
        let session_tip = run(&wt, &["rev-parse", "HEAD"]);

        let outcome = merge_session_worktree(&owner, &wt, Some(&branch), "session-x", false).unwrap();
        let SessionMergeOutcome::Conflict { files, preflight, recovery_ref, .. } = outcome else {
            panic!("expected a conflict, got {outcome:?}");
        };
        assert_eq!(files, vec!["f.txt".to_string()]);
        assert!(!preflight.clean_mergeable);
        assert_eq!(recovery_ref, None, "no rebase started without delegation");
        // Nothing moved anywhere.
        assert_eq!(run(&owner, &["rev-parse", "HEAD"]), target);
        assert_eq!(std::fs::read(owner.join("f.txt")).unwrap(), b"main edit\n");
        assert_eq!(run(&wt, &["rev-parse", "HEAD"]), session_tip, "the session worktree must be untouched");
    }

    #[test]
    fn merge_back_refuses_dirty_sides() {
        let owner = init_repo("dirty-sides");
        let base = commit_all(&owner, "f.txt", "base\n", "base");
        let (wt, branch) = make_session_wt(&owner, &base);
        commit_all(&wt, "g.txt", "session g\n", "session adds g");
        // Dirty session worktree is refused before anything else.
        std::fs::write(wt.join("wip.txt"), b"session wip\n").unwrap();
        let outcome = merge_session_worktree(&owner, &wt, Some(&branch), "session-x", false).unwrap();
        let SessionMergeOutcome::ManualRequired { files, reason } = outcome else {
            panic!("expected dirty worktree refusal, got {outcome:?}");
        };
        assert!(files.contains(&"wip.txt".to_string()), "{files:?}");
        assert!(reason.contains("worktree has uncommitted changes"), "{reason}");
        run(&wt, &["add", "-A"]);
        run(&wt, &["commit", "-m", "session wip"]);

        // Dirty origin is refused next; the main checkout is never clobbered.
        std::fs::write(owner.join("main-wip.txt"), b"main wip\n").unwrap();
        let outcome = merge_session_worktree(&owner, &wt, Some(&branch), "session-x", false).unwrap();
        let SessionMergeOutcome::ManualRequired { files, reason } = outcome else {
            panic!("expected dirty origin refusal, got {outcome:?}");
        };
        assert!(files.contains(&"main-wip.txt".to_string()), "{files:?}");
        assert!(reason.contains("origin checkout has uncommitted changes"), "{reason}");
        assert_eq!(run(&owner, &["rev-parse", "HEAD"]), base);
    }

    #[test]
    fn cleanup_takes_merged_clean_worktrees_and_refuses_the_rest() {
        let owner = init_repo("cleanup");
        let base = commit_all(&owner, "f.txt", "base\n", "base");
        let origin = owner.canonicalize().unwrap().to_string_lossy().into_owned();
        let (merged_wt, merged_branch) = make_session_wt(&owner, &base);
        let tip = commit_all(&merged_wt, "g.txt", "session g\n", "session adds g");
        // Land the session work first (fast-forward), then let main move on.
        run(&owner, &["merge", "--ff-only", &merged_branch]);
        let after_main = commit_all(&owner, "h.txt", "main h\n", "main adds h");

        assert!(
            cleanup_session_worktree_safe(&origin, &merged_wt, Some(&merged_branch), false),
            "merged clean worktree must be removed"
        );
        assert_eq!(run(&owner, &["rev-parse", "HEAD"]), after_main);
        let _ = tip;
        assert!(!merged_wt.exists());
        assert!(
            !Command::new("git")
                .args(["rev-parse", "--verify", &format!("refs/heads/{merged_branch}")])
                .current_dir(&owner)
                .output()
                .unwrap()
                .status
                .success(),
            "the merged branch must be deleted"
        );
        // An unmerged tip is never removed, even with already_merged=true.
        let (unmerged_wt, unmerged_branch) = make_session_wt(&owner, &base);
        commit_all(&unmerged_wt, "k.txt", "unmerged\n", "session adds k");
        assert!(!cleanup_session_worktree_safe(&origin, &unmerged_wt, Some(&unmerged_branch), true));
        assert!(unmerged_wt.exists());

        // A fully merged worktree with uncommitted edits is still refused.
        std::fs::write(unmerged_wt.join("wip.txt"), b"wip\n").unwrap();
        assert!(!cleanup_session_worktree_safe(&origin, &unmerged_wt, Some(&unmerged_branch), false));
        std::fs::remove_file(unmerged_wt.join("wip.txt")).unwrap();
        let (merged2_wt, merged2_branch) = make_session_wt(&owner, &after_main);
        commit_all(&merged2_wt, "j.txt", "merged j\n", "session adds j");
        run(&owner, &["merge", "--ff-only", &merged2_branch]);
        std::fs::write(merged2_wt.join("dirty.txt"), b"dirty\n").unwrap();
        assert!(!cleanup_session_worktree_safe(&origin, &merged2_wt, Some(&merged2_branch), false));
        std::fs::remove_file(merged2_wt.join("dirty.txt")).unwrap();
        assert!(cleanup_session_worktree_safe(&origin, &merged2_wt, Some(&merged2_branch), false));
    }

    #[tokio::test]
    async fn custom_worktree_name_uses_branch_and_safe_directory() {
        let core = test_core("custom");
        let owner = init_repo("custom");
        commit_all(&owner, "f.txt", "base\n", "base");
        let setup =
            prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Always, Some("login-fix"))
                .await
                .unwrap()
                .expect("always isolates");
        assert_eq!(setup.worktree_branch, "login-fix");
        let wt = Path::new(&setup.worktree_path);
        assert!(wt.is_dir());
        let dir_name = wt.file_name().unwrap().to_string_lossy().into_owned();
        assert!(dir_name.ends_with("-login-fix"), "{dir_name}");
        assert!(!dir_name.contains('/'), "{dir_name}");
        assert!(!run(&owner, &["rev-parse", "--verify", "refs/heads/login-fix"]).is_empty());
    }

    #[tokio::test]
    async fn custom_slash_worktree_name_keeps_branch_and_single_dir_segment() {
        let core = test_core("slash");
        let owner = init_repo("slash");
        commit_all(&owner, "f.txt", "base\n", "base");
        let setup =
            prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Always, Some("feat/login"))
                .await
                .unwrap()
                .expect("always isolates");
        assert_eq!(setup.worktree_branch, "feat/login");
        assert!(!run(&owner, &["rev-parse", "--verify", "refs/heads/feat/login"]).is_empty());
        let wt = Path::new(&setup.worktree_path);
        assert!(wt.is_dir());
        let dir_name = wt.file_name().unwrap().to_string_lossy().into_owned();
        assert!(dir_name.ends_with("-feat-login"), "{dir_name}");
        assert!(!dir_name.contains('/'), "{dir_name}");
        assert_eq!(wt.parent().unwrap().file_name().unwrap(), "sessions");
    }

    #[tokio::test]
    async fn invalid_custom_worktree_names_are_rejected() {
        let core = test_core("invalid");
        let owner = init_repo("invalid");
        commit_all(&owner, "f.txt", "base\n", "base");
        for bad in [
            "-leading",
            "trailing-",
            "/leading",
            "trailing/",
            "a..b",
            "a//b",
            "a@{b",
            "foo.lock",
            ".hidden",
            "feat/.hidden",
            "has space",
            "has\ttab",
            "a~b",
            "a^b",
            "a:b",
            "a?b",
            "a*b",
            "a[b",
            "a\\b",
        ] {
            let err = prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Always, Some(bad))
                .await
                .expect_err(bad);
            assert!(err.message.contains("invalid worktree name"), "{bad:?}: {}", err.message);
        }
        assert_eq!(run(&owner, &["for-each-ref", "--format=%(refname)", "refs/heads"]), "refs/heads/main");
    }

    #[tokio::test]
    async fn duplicate_custom_branch_is_rejected() {
        let core = test_core("duplicate");
        let owner = init_repo("duplicate");
        commit_all(&owner, "f.txt", "base\n", "base");
        prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Always, Some("login-fix"))
            .await
            .unwrap()
            .expect("first custom worktree");
        let err =
            prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Always, Some("login-fix"))
                .await
                .unwrap_err();
        assert!(err.message.contains("already exists"), "{}", err.message);
        assert!(err.message.contains("login-fix"), "{}", err.message);
    }

    #[tokio::test]
    async fn custom_worktree_directory_collision_gets_hex_suffix() {
        let core = test_core("collision");
        let owner = init_repo("collision");
        commit_all(&owner, "f.txt", "base\n", "base");
        let repo_slug = crate::checkpoint::slug_segment(owner.file_name().unwrap().to_string_lossy().as_ref());
        let occupied = core.paths.state.join("worktrees").join("sessions").join(format!("{repo_slug}-login-fix"));
        std::fs::create_dir_all(&occupied).unwrap();
        let setup =
            prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Always, Some("login-fix"))
                .await
                .unwrap()
                .expect("always isolates");
        assert_eq!(setup.worktree_branch, "login-fix");
        let wt = Path::new(&setup.worktree_path);
        assert_ne!(wt, occupied);
        let dir_name = wt.file_name().unwrap().to_string_lossy().into_owned();
        assert!(dir_name.starts_with(&format!("{repo_slug}-login-fix-")), "{dir_name}");
        assert!(wt.is_dir());
        assert!(occupied.is_dir());
    }

    #[tokio::test]
    async fn blank_custom_name_falls_back_to_default_branch() {
        let core = test_core("blank");
        let owner = init_repo("blank");
        commit_all(&owner, "f.txt", "base\n", "base");
        for blank in [None, Some(""), Some("   "), Some("\t\n")] {
            let setup = prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Always, blank)
                .await
                .unwrap()
                .expect("always isolates");
            let tag = setup.worktree_branch.strip_prefix(SESSION_BRANCH_PREFIX).expect("default session branch prefix");
            assert_eq!(Path::new(&setup.worktree_path).file_name().unwrap().to_string_lossy(), tag);
        }
    }

    #[tokio::test]
    async fn cleanup_removes_merged_custom_named_worktree_and_branch() {
        let core = test_core("cleanup-custom");
        let owner = init_repo("cleanup-custom");
        commit_all(&owner, "f.txt", "base\n", "base");
        let origin = owner.canonicalize().unwrap().to_string_lossy().into_owned();
        let setup =
            prepare_session_worktree(&core, &owner.to_string_lossy(), SessionWorktreeMode::Always, Some("feat/login"))
                .await
                .unwrap()
                .expect("always isolates");
        let wt = PathBuf::from(&setup.worktree_path);
        commit_all(&wt, "g.txt", "session g\n", "session adds g");
        run(&owner, &["merge", "--ff-only", &setup.worktree_branch]);
        assert!(cleanup_session_worktree_safe(&origin, &wt, Some(&setup.worktree_branch), false));
        assert!(!wt.exists());
        assert!(git(&owner, &["rev-parse", "--verify", "refs/heads/feat/login"], &[]).is_err());
    }
}
