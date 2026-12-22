//! Forked-session worktree preflight, creation, inspection, and safe cleanup.
//! Shared by Handoff sessions and other callers.

use super::provider;
use std::path::Path;

fn is_git_repo(cwd: &str) -> bool {
    crate::exec::bg_std_command("git")
        .args(["-C", cwd, "rev-parse", "--is-inside-work-tree"])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn git_stdout_trimmed(run_cwd: &str, args: &[&str], idx_env: Option<&Path>) -> Result<String, String> {
    let mut cmd = crate::exec::bg_std_command("git");
    cmd.args(["-c", "core.fsmonitor=false", "-C", run_cwd]);
    cmd.args(args);
    if let Some(idx) = idx_env {
        cmd.env("GIT_INDEX_FILE", idx);
    }
    let out = cmd.output().map_err(|e| format!("spawn git {}: {e}", args.first().copied().unwrap_or("")))?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn detect_in_progress_git_op(origin_cwd: &str) -> Option<String> {
    let git_dir_str = git_stdout_trimmed(origin_cwd, &["rev-parse", "--git-dir"], None).ok()?;
    let git_dir_path = Path::new(&git_dir_str);
    let git_dir =
        if git_dir_path.is_absolute() { git_dir_path.to_path_buf() } else { Path::new(origin_cwd).join(git_dir_path) };
    if git_dir.join("MERGE_HEAD").exists() {
        return Some("merge".into());
    }
    if git_dir.join("rebase-merge").exists()
        || git_dir.join("rebase-apply").exists()
        || git_dir.join("REBASE_HEAD").exists()
    {
        return Some("rebase".into());
    }
    if git_dir.join("CHERRY_PICK_HEAD").exists() {
        return Some("cherry-pick".into());
    }
    if git_dir.join("REVERT_HEAD").exists() {
        return Some("revert".into());
    }
    if git_dir.join("BISECT_LOG").exists() {
        return Some("bisect".into());
    }
    None
}

pub(crate) fn cleanup_worktree_dir(run_cwd: &str, wt_dir: &Path) {
    if !wt_dir.is_dir() || wt_dir.canonicalize().ok() == Path::new(run_cwd).canonicalize().ok() {
        return;
    }
    if provider::external(run_cwd) || provider::managed(wt_dir) || provider::external(&wt_dir.to_string_lossy()) {
        provider::cleanup(Path::new(run_cwd), wt_dir);
        return;
    }
    if wt_dir.file_name().is_some_and(|n| n.to_string_lossy().starts_with("herdr2-wt-")) {
        let root = crate::worktree::normalize_owner(Path::new(run_cwd))
            .map(|o| o.repo_root)
            .unwrap_or_else(|_| std::path::PathBuf::from(run_cwd));
        if let Some(base) =
            crate::worktree::reuse::read_active_base(wt_dir).or_else(|| crate::worktree::git_head_of(wt_dir).ok())
        {
            let rec_id = format!("worktree_cleanup_{}", crate::crypto::rand_id("wt"));
            let outcome = crate::worktree::save_verified(&root, wt_dir, &base, &rec_id, None);
            let expected_fp = match &outcome {
                crate::worktree::RecoveryOutcome::Clean { fingerprint }
                | crate::worktree::RecoveryOutcome::Complete { fingerprint, .. } => Some(fingerprint.as_str()),
                _ => None,
            };
            if let Some(fp) = expected_fp
                && crate::worktree::inspect_discard(wt_dir, &base).map(|(live, _)| live).ok().as_deref() == Some(fp)
            {
                let _ = crate::worktree::discard_owned_worktree(&root, wt_dir);
            } else {
                eprintln!(
                    "worktree: preserving worktree {} during cleanup: {}",
                    wt_dir.display(),
                    outcome.summary_reason()
                );
            }
            return;
        }
        eprintln!("worktree: preserving worktree {} during cleanup: missing baseline commit", wt_dir.display());
        return;
    }
    let _ = crate::exec::bg_std_command("git")
        .args(["-C", run_cwd, "worktree", "remove", "--force", &wt_dir.display().to_string()])
        .output();
}

/// Safely cleans up a forked session's worktree directory and deletes its dedicated Git branch
/// ONLY when no uncommitted edits exist and the branch has genuinely been merged into HEAD.
/// Unmerged fork branches and dirty worktrees are preserved so user commits/edits are never lost.
pub(crate) fn cleanup_fork_worktree(origin_cwd: &str, wt_dir: &Path, branch: Option<&str>) {
    if provider::paired_supported(Path::new(origin_cwd)) {
        if wt_dir.exists() {
            let _ = provider::paired_remove(Path::new(origin_cwd), wt_dir, false, true, true);
        }
        return;
    }
    if provider::paired_session(wt_dir) || provider::external(origin_cwd) {
        return;
    }
    if wt_dir.exists() {
        let dirty = crate::exec::bg_std_command("git")
            .args(["-C", &wt_dir.display().to_string(), "status", "--porcelain"])
            .output()
            .map(|o| !o.status.success() || !o.stdout.is_empty())
            .unwrap_or(true);
        if dirty {
            eprintln!(
                "fork: preserving dirty worktree {} (and branch {:?}) to avoid data loss",
                wt_dir.display(),
                branch
            );
            return;
        }
        cleanup_worktree_dir(origin_cwd, wt_dir);
    }
    if let Some(b) = branch.map(str::trim).filter(|s| !s.is_empty() && *s != "HEAD") {
        let merged = crate::exec::bg_std_command("git")
            .args(["-C", origin_cwd, "merge-base", "--is-ancestor", &format!("refs/heads/{b}"), "HEAD"])
            .output()
            .is_ok_and(|o| o.status.success());
        if merged {
            // Use safe `-d`, never `-D`: refuse deleting if branch diverged concurrently.
            let _ = crate::exec::bg_std_command("git").args(["-C", origin_cwd, "branch", "-d", b]).output();
        } else {
            eprintln!("fork: preserving unmerged branch {b} in {origin_cwd}");
        }
    }
}

/// Structured preflight blocker returned when a repository is not ready for a forked Git worktree.
#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct WorktreeBlocker {
    pub code: &'static str,
    pub cwd: String,
    pub op: Option<String>,
    pub files: Vec<String>,
    pub total_dirty: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_owner: Option<bool>,
}

impl WorktreeBlocker {
    fn simple(code: &'static str, cwd: &str) -> Self {
        Self {
            code,
            cwd: cwd.to_string(),
            op: None,
            files: Vec::new(),
            total_dirty: 0,
            owner: None,
            config_path: None,
            session_owner: None,
        }
    }

    pub(crate) fn wire_message(&self) -> String {
        let payload = serde_json::to_string(self).unwrap_or_else(|_| "{}".into());
        format!("WORKTREE_BLOCKED:{payload}")
    }
}

#[allow(clippy::result_large_err)]
pub(crate) fn check_fork_worktree_ready(origin_cwd: &str) -> Result<String, WorktreeBlocker> {
    let origin = Path::new(origin_cwd);
    let repo_root = crate::worktree::normalize_owner(origin).ok().map(|n| n.repo_root);
    let paired_root = if provider::paired_supported(origin) {
        Some(origin.to_path_buf())
    } else {
        repo_root.as_deref().filter(|root| provider::paired_supported(root)).map(Path::to_path_buf)
    };
    let external = provider::external(origin_cwd)
        || repo_root.as_deref().is_some_and(|root| provider::external(&root.to_string_lossy()));
    if external && paired_root.is_none() {
        let untrusted = provider::untrusted_provider(origin)
            .or_else(|| repo_root.as_deref().filter(|root| *root != origin).and_then(provider::untrusted_provider));
        if let Some(untrusted) = untrusted {
            return Err(WorktreeBlocker {
                code: "untrusted_workspace_provider",
                cwd: origin_cwd.to_string(),
                op: None,
                files: Vec::new(),
                total_dirty: 0,
                owner: Some(untrusted.owner.to_string_lossy().into_owned()),
                config_path: Some(untrusted.config.to_string_lossy().into_owned()),
                session_owner: Some(untrusted.session_owner),
            });
        }
        return Err(WorktreeBlocker::simple("external_workspace", origin_cwd));
    }
    if let Some(root) = &paired_root
        && let Err(msg) = provider::preflight(root)
    {
        return Err(WorktreeBlocker {
            files: vec![msg],
            total_dirty: 1,
            ..WorktreeBlocker::simple("workspace_provider", origin_cwd)
        });
    }
    if !is_git_repo(origin_cwd) {
        return Err(WorktreeBlocker::simple("not_git_repo", origin_cwd));
    }
    let Ok(head_sha) = git_stdout_trimmed(origin_cwd, &["rev-parse", "--verify", "HEAD"], None) else {
        return Err(WorktreeBlocker::simple("no_commits", origin_cwd));
    };

    let mut op = detect_in_progress_git_op(origin_cwd);
    let mut dirty: Vec<String> = Vec::new();
    if let Ok(out) = crate::exec::bg_std_command("git")
        .args(["-C", origin_cwd, "status", "--porcelain=v1", "-z", "-unormal"])
        .output()
        && out.status.success()
    {
        let mut iter = out.stdout.split(|b| *b == 0);
        while let Some(raw) = iter.next() {
            if raw.len() < 4 {
                continue;
            }
            let x = raw[0] as char;
            let y = raw[1] as char;
            let xy = [x, y];
            let path = String::from_utf8_lossy(&raw[3..]).to_string();
            if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
                let _ = iter.next(); // consume original path for rename/copy
            }
            if matches!(xy, ['D', 'D'] | ['A', 'U'] | ['U', 'D'] | ['U', 'A'] | ['D', 'U'] | ['A', 'A'] | ['U', 'U'])
                && op.is_none()
            {
                op = Some("conflict".into());
            }
            if xy == ['?', '?'] && super::is_ephemeral_cache_path(path.trim_end_matches('/')) {
                continue;
            }
            dirty.push(format!("{x}{y} {path}"));
        }
    }

    if let Some(in_prog) = op {
        let total_dirty = dirty.len();
        return Err(WorktreeBlocker {
            op: Some(in_prog),
            files: dirty.into_iter().take(8).collect(),
            total_dirty,
            ..WorktreeBlocker::simple("in_progress_op", origin_cwd)
        });
    }
    if !dirty.is_empty() {
        let total_dirty = dirty.len();
        return Err(WorktreeBlocker {
            files: dirty.into_iter().take(8).collect(),
            total_dirty,
            ..WorktreeBlocker::simple("dirty_worktree", origin_cwd)
        });
    }
    Ok(head_sha)
}

/// Creates a Git worktree on a dedicated local branch (never detached HEAD) for a forked session
/// directly from the repository's clean `HEAD` commit so main and fork share exact Git history.
/// Returns `(worktree_path, branch_name)`.
pub(crate) fn create_fork_worktree(state_dir: &Path, origin_cwd: &str, tag: &str) -> Result<(String, String), String> {
    let head_sha = check_fork_worktree_ready(origin_cwd).map_err(|b| b.wire_message())?;
    let repo_name: String = Path::new(origin_cwd)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|name| {
            name.chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "repo".into());
    let wt_parent = state_dir.join("worktrees").join("forks");
    std::fs::create_dir_all(&wt_parent).map_err(|e| format!("mkdir fork worktree parent: {e}"))?;
    let wt_dir = wt_parent.join(format!("{repo_name}-{tag}"));
    let wt_str = wt_dir.display().to_string();
    let branch = format!("herdr/fork-{tag}");
    let origin = Path::new(origin_cwd);
    if let Some(caps) = provider::paired_capabilities(origin) {
        provider::paired_create(origin, &wt_dir, &branch, None, false)?;
        if let Err(error) = provider::mark_session(origin, &wt_dir, &head_sha, tag, Some(&caps)) {
            let _ = provider::paired_remove(origin, &wt_dir, true, true, false);
            return Err(error);
        }
        return Ok((wt_str, branch));
    }
    if provider::external(origin_cwd) {
        return Err("workspace provider unavailable; refusing plain Git fallback".into());
    }
    let out = crate::exec::bg_std_command("git")
        .args(["-C", origin_cwd, "worktree", "add", "-b", &branch, &wt_str, &head_sha])
        .output()
        .map_err(|e| format!("spawn git worktree add: {e}"))?;
    if !out.status.success() {
        return Err(format!("git worktree add failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok((wt_str, branch))
}

/// Read-only snapshot of a fork worktree's branch, commits ahead of origin `HEAD`, and uncommitted files.
#[derive(Clone, Debug, Default)]
pub(crate) struct ForkWorktreeSummary {
    pub branch: String,
    pub ahead_commits: Vec<String>,
    pub dirty_files: Vec<String>,
}

pub(crate) fn inspect_fork_worktree(
    origin_cwd: &str,
    wt_dir: &str,
    fallback_branch: Option<&str>,
) -> ForkWorktreeSummary {
    let mut summary =
        ForkWorktreeSummary { branch: fallback_branch.unwrap_or_default().trim().to_string(), ..Default::default() };
    if !Path::new(wt_dir).is_dir() {
        return summary;
    }
    if provider::paired_supported(Path::new(origin_cwd))
        && let Ok(st) = provider::paired_status(Path::new(origin_cwd), Path::new(wt_dir))
    {
        if !st.combined.wt_branch.is_empty() {
            summary.branch = st.combined.wt_branch;
        }
        summary.dirty_files = st.combined.dirty_files.into_iter().take(40).collect();
        summary.ahead_commits = st
            .combined
            .commits
            .into_iter()
            .take(20)
            .filter_map(|v| {
                let sha = v.get("hash").or_else(|| v.get("sha")).and_then(|s| s.as_str()).unwrap_or("");
                let sub = v.get("subject").and_then(|s| s.as_str()).unwrap_or("");
                let line = format!("{sha} {sub}").trim().to_string();
                (!line.is_empty()).then_some(line)
            })
            .collect();
        return summary;
    }
    if let Ok(b) = git_stdout_trimmed(wt_dir, &["rev-parse", "--abbrev-ref", "HEAD"], None)
        && !b.is_empty()
        && b != "HEAD"
    {
        summary.branch = b;
    }
    if let Ok(origin_head) = git_stdout_trimmed(origin_cwd, &["rev-parse", "--verify", "HEAD"], None)
        && !origin_head.is_empty()
    {
        let range = format!("{origin_head}..HEAD");
        if let Ok(out) =
            crate::exec::bg_std_command("git").args(["-C", wt_dir, "log", "--oneline", "-n", "20", &range]).output()
            && out.status.success()
        {
            summary.ahead_commits = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }
    if let Ok(out) = crate::exec::bg_std_command("git").args(["-C", wt_dir, "status", "--short"]).output()
        && out.status.success()
    {
        summary.dirty_files = String::from_utf8_lossy(&out.stdout)
            .lines()
            .take(40)
            .map(|l| l.trim_end().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    summary
}
