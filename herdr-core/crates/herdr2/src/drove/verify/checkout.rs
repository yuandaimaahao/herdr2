//! A verification command never runs in the author's or coordinator's Git checkout.
//! This isolates relative writes. It does not sandbox the command's filesystem access.
use super::{ApiErr, CommandRunOutput, Core, Delivery, Run, run_verify_command};
use crate::worktree::{self, BaselineMode, OwnedWorktree};
use std::path::{Path, PathBuf};
use tokio::sync::watch;

pub(super) struct Checked {
    pub output: CommandRunOutput,
    pub tree: String,
    pub cwd: String,
}

pub(super) enum Source<'a> {
    Run,
    Task(Option<&'a Delivery>),
    Replay(&'a str),
}

struct Scratch(OwnedWorktree);
struct Prepared {
    scratch: Scratch,
    cwd: String,
    tree: String,
    branch: Option<String>,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Also runs if the request future is dropped during verification.
        let _ = worktree::discard_owned_worktree(&self.0.repo_root, &self.0.dir);
    }
}

fn prepare(owner: &str, parent: PathBuf, pinned: Option<&str>) -> Result<Prepared, String> {
    let norm = worktree::normalize_owner(Path::new(owner))?;
    let commit = match pinned {
        Some(commit) => commit.to_owned(),
        // Run verification includes accepted snapshot deltas and unstaged files even
        // when the user prefers starting new workers from HEAD.
        None => worktree::snapshot::snapshot_baseline(&norm.repo_root, &norm.head, BaselineMode::Auto)?.commit,
    };
    let scratch = Scratch(worktree::create_at(&norm.repo_root, &parent, &commit)?);
    let mut cwd = scratch.0.dir.clone();
    // Empty subdirectories do not appear in a Git tree. Never follow a symlink
    // from an earlier revision of a directory during their reconstruction.
    for part in Path::new(&norm.subdir).components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err("invalid verification subdirectory".into());
        }
        cwd.push(part);
        if !cwd.try_exists().map_err(|e| e.to_string())? {
            std::fs::create_dir(&cwd).map_err(|e| e.to_string())?;
        }
        if cwd.is_symlink() || !cwd.is_dir() {
            return Err("verification path must be a directory inside the checkout".into());
        }
    }
    let tree = crate::checkpoint::run_git_bytes(&scratch.0.dir, &["rev-parse", "HEAD^{tree}"], &[], None)?;
    let tree = String::from_utf8(tree).map_err(|e| e.to_string())?.trim().to_owned();
    Ok(Prepared { scratch, cwd: cwd.display().to_string(), tree, branch: norm.branch })
}

pub(super) async fn run(
    core: &Core,
    run: &Run,
    source: Source<'_>,
    cmd: &str,
    seconds: u64,
    cancel: watch::Receiver<bool>,
) -> Result<Checked, ApiErr> {
    let unavailable = |why: String| ApiErr::new(422, "verify_isolation_unavailable", why);
    let cancelled = || {
        let code = if matches!(source, Source::Run) { "run_cancelled" } else { "task_cancelled" };
        ApiErr::new(409, code, "verification cancelled")
    };
    if *cancel.borrow() {
        return Err(cancelled());
    }
    let pinned = match source {
        Source::Run | Source::Task(None) => None,
        Source::Task(Some(d)) => Some(d.candidate.as_ref().map_or(&d.base, |c| &c.commit).clone()),
        Source::Replay(commit) => Some(commit.to_owned()),
    };
    if super::super::integrate::is_aosp_harness(&run.cwd) || pinned.as_deref() == Some("") {
        return Err(unavailable(
            "Verification requires an isolated Git snapshot. This harness cannot clone the candidate.".into(),
        ));
    }
    let check_source = pinned.is_none();
    let owner = run.cwd.clone();
    let parent = core.drove.paths.state_dir.join("worktrees").join(&run.id);
    let Prepared { scratch, cwd, tree, branch } =
        tokio::task::spawn_blocking(move || prepare(&owner, parent, pinned.as_deref()))
            .await
            .map_err(|e| unavailable(e.to_string()))?
            .map_err(unavailable)?;
    if *cancel.borrow() {
        return Err(cancelled());
    }
    let output = run_verify_command(&cwd, cmd, seconds, cancel.clone()).await;
    let owner = run.cwd.clone();
    let check_tracked = output.success;
    let current = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let commit = scratch.0.base_commit.clone();
        // New build products are disposable. A successful check that rewrote
        // input files must not certify an untested tree.
        if check_tracked
            && (worktree::git_head_of(&scratch.0.dir)? != commit
                || crate::checkpoint::run_git_bytes(
                    &scratch.0.dir,
                    &["diff", "--quiet", "--no-ext-diff", "HEAD", "--"],
                    &[],
                    None,
                )
                .is_err())
        {
            return Err("Verification modified tracked inputs or HEAD in the temporary checkout.".into());
        }
        drop(scratch);
        if check_source {
            let norm = worktree::normalize_owner(Path::new(&owner))?;
            let baseline = worktree::snapshot::snapshot_baseline(&norm.repo_root, &norm.head, BaselineMode::Auto)?;
            if branch != norm.branch || commit != baseline.commit {
                return Err("Source changed during verification. Verify again.".into());
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| unavailable(e.to_string()))?;
    if *cancel.borrow() || output.cancelled {
        return Err(cancelled());
    }
    current.map_err(|why| ApiErr::new(409, "workspace_changed", why))?;
    Ok(Checked { output, tree, cwd })
}
