//! Run each check against the exact Git object being considered for delivery.
//! A detached checkout isolates normal filesystem writes, not arbitrary shell commands.
use super::{isolation::IsolationCtx, types::*, verify};
use crate::{
    drove::child,
    worktree::{self, Candidate, OwnedWorktree},
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) struct Checkout(Option<OwnedWorktree>);

impl Checkout {
    fn remove(&mut self) -> Result<(), String> {
        let Some(w) = self.0.take() else { return Ok(()) };
        worktree::discard_owned_worktree(&w.repo_root, &w.dir)
    }

    pub(super) fn inspect(mut self) -> Result<Vec<String>, String> {
        let w = self.0.as_ref().unwrap();
        let (tree, _) = worktree::pin_tree(&w.dir, &w.base_commit)?;
        let changes = worktree::changed_files_between(&w.dir, &w.base_commit, &tree)?;
        if worktree::git_head_of(&w.dir)? != w.base_commit {
            return Err("verification moved HEAD".into());
        }
        self.remove().map_err(|e| format!("cannot remove verification checkout: {e}"))?;
        Ok(changes.into_iter().map(|f| f.path).collect())
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

/// Extracts the owner repo root recorded in `<dir>/.git` -> `<gitdir>/herdr2-owned` (`repo=...`),
/// allowing `sweep` to clean up orphaned verification checkouts even after their binding unbound (#12).
fn marker_repo_root(dir: &Path) -> Option<PathBuf> {
    let dot = dir.join(".git");
    if dir.is_symlink() || dot.is_symlink() || !dot.is_file() {
        return None;
    }
    let pointer = std::fs::read_to_string(&dot).ok()?;
    let admin = pointer.trim_end().strip_prefix("gitdir: ")?;
    let marker = dir.join(admin).join(worktree::OWNERSHIP_MARKER);
    if marker.is_symlink() || !marker.is_file() {
        return None;
    }
    let body = std::fs::read_to_string(&marker).ok()?;
    for line in body.lines() {
        if let Some(repo) = line.strip_prefix("repo=").map(str::trim).filter(|s| !s.is_empty()) {
            return Some(PathBuf::from(repo));
        }
    }
    None
}

/// Only sweep this daemon's verification directory before accepting requests.
/// Git registration and the ownership marker must both match a known repository.
pub(super) fn sweep(parent: &Path, state: &PairStateFile) {
    if parent.is_symlink() {
        return;
    }
    let Ok(dirs) = parent.read_dir() else { return };
    let mut known_owners: Vec<PathBuf> = Vec::new();
    for cwd in state
        .bindings
        .values()
        .map(|b| b.cwd.as_str())
        .chain(state.retired_worktrees.values().map(|r| r.owner.as_str()))
    {
        if let Ok(owner) = worktree::normalize_owner(Path::new(cwd))
            && !known_owners.contains(&owner.repo_root)
        {
            known_owners.push(owner.repo_root);
        }
    }
    for entry in dirs.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("herdr2-wt-") {
            continue;
        }
        let path = entry.path();
        if let Some(marker_repo) = marker_repo_root(&path)
            && worktree::discard_owned_worktree(&marker_repo, &path).is_ok()
        {
            continue;
        }
        for repo_root in &known_owners {
            if worktree::discard_owned_worktree(repo_root, &path).is_ok() {
                break;
            }
        }
    }
}

fn prepare(iso: &IsolationCtx, parent: &Path, commit: &str) -> Result<(Checkout, PathBuf), String> {
    prepare_at(&iso.repo_root, &iso.exec_subdir, parent, commit)
}

pub(super) fn prepare_at(
    root: &Path,
    subdir: &str,
    parent: &Path,
    commit: &str,
) -> Result<(Checkout, PathBuf), String> {
    if parent.is_symlink() {
        return Err("verification directory is a symlink".into());
    }
    let w = worktree::create_at(root, parent, commit)?;
    let mut cwd = w.dir.clone();
    let checkout = Checkout(Some(w));
    // Git does not reproduce empty directories. Never traverse a candidate symlink.
    for part in Path::new(subdir).components() {
        let std::path::Component::Normal(name) = part else { return Err("invalid verification subdirectory".into()) };
        cwd.push(name);
        if cwd.is_symlink() {
            return Err("verification subdirectory contains a symlink".into());
        }
        if !cwd.is_dir() {
            std::fs::create_dir(&cwd).map_err(|e| e.to_string())?;
        }
    }
    Ok((checkout, cwd))
}

async fn execute(
    iso: &IsolationCtx,
    parent: PathBuf,
    commit: String,
    cmd: &str,
    timeout_secs: u64,
) -> Result<PairVerifyResult, String> {
    let timeout = if timeout_secs == 0 { Duration::MAX } else { Duration::from_secs(timeout_secs) };
    let ctx = iso.clone();
    if super::harness::managed(&ctx.worktree_dir) {
        if cmd != "harness:check" {
            return Err("use harness:check for the isolated manifest; run integrated builds separately".into());
        }
        if !worktree::harness::supported(&ctx.repo_root) {
            return Err("Harness binding or candidate support unavailable".into());
        }
        let mut command = crate::platform::bg_tokio_command(ctx.repo_root.join("bin/harness"));
        command
            .current_dir(&ctx.repo_root)
            .args(["candidate", "check", "--id", &commit, "--worktree"])
            .arg(&ctx.worktree_dir);
        let run = child::run_controlled(command, timeout, child::never_cancelled()).await?;
        if run.timed_out {
            return Ok(PairVerifyResult {
                output: format!("Harness check timed out after {timeout_secs}s"),
                reason: Some("timeout".into()),
                ..Default::default()
            });
        }
        if !run.success || !serde_json::from_str::<serde_json::Value>(&run.stdout).is_ok_and(|v| v["ok"] == true) {
            return Err(verify::head_and_tail_truncate_utf8(&run.combined(), MAX_VERIFY_OUTPUT_BYTES).0);
        }
        return Ok(PairVerifyResult {
            ok: true,
            exit_code: Some(0),
            output: "Harness manifest and isolated trees match. No build or device test ran.".into(),
            reason: Some("passed".into()),
            ..Default::default()
        });
    }
    let (checkout, cwd, cache) = tokio::task::spawn_blocking(move || {
        let (checkout, cwd) = prepare(&ctx, &parent, &commit)?;
        let cache = worktree::reuse::cache_env(&ctx.worktree_dir.to_string_lossy());
        Ok::<_, String>((checkout, cwd, cache))
    })
    .await
    .map_err(|e| e.to_string())??;
    let mut command = crate::platform::verification_shell(cmd);
    command.envs(cache).current_dir(cwd);
    let has_submodules = checkout.0.as_ref().unwrap().dir.join(".gitmodules").is_file();
    let result = child::run_controlled(command, timeout, child::never_cancelled()).await;
    let changed_files = tokio::task::spawn_blocking(move || checkout.inspect()).await.map_err(|e| e.to_string())??;
    let run = result?;
    let (mut text, mut ok) = verify::zero_tests_guard(&run.combined(), run.success);
    if !run.success && has_submodules {
        text.push_str("\nThe isolated checkout does not initialize submodules or copy ignored worker inputs. Check prerequisites.");
    }
    let mut reason = if run.timed_out {
        text.push_str(&format!("\nverify command timed out after {timeout_secs}s"));
        "timeout"
    } else if ok {
        "passed"
    } else if run.success {
        "zero_tests"
    } else {
        "failed"
    };
    if !changed_files.is_empty() {
        // Preserve an existing `"timeout"` or `"failed"` failure reason so auto-fix and
        // diagnostics still see why the verify command failed (#12); only switch `reason` to
        // `"workspace_changed"` when the command itself would otherwise have passed.
        if ok || matches!(reason, "passed" | "zero_tests") {
            reason = "workspace_changed";
        }
        ok = false;
        text.push_str(&format!("\nVerification changed files in the temporary checkout: {}", changed_files.join(", ")));
    }
    let (output, truncated) = verify::head_and_tail_truncate_utf8(text.trim(), MAX_VERIFY_OUTPUT_BYTES);
    Ok(PairVerifyResult {
        ok,
        exit_code: run.exit_code,
        output,
        truncated,
        changed_files,
        reason: Some(reason.into()),
        ..Default::default()
    })
}

pub(super) async fn run(
    iso: &IsolationCtx,
    parent: PathBuf,
    candidate: Option<&Candidate>,
    cmd: &str,
    timeout_secs: u64,
) -> PairVerifyResult {
    let started = Instant::now();
    let commit = candidate.map_or(&iso.base_commit, |c| &c.commit).clone();
    let mut result =
        execute(iso, parent, commit.clone(), cmd, timeout_secs).await.unwrap_or_else(|e| PairVerifyResult {
            reason: Some("environment_error".into()),
            output: format!("verification environment failed: {e}"),
            ..Default::default()
        });
    result.cmd = cmd.to_owned();
    result.verified_commit = Some(commit);
    result.duration_ms = started.elapsed().as_millis() as u64;
    result
}
