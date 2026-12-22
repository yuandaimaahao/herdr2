#![allow(dead_code)]
use super::*;
use std::collections::BTreeMap;
use std::io::Read as _;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const DISPOSABLE_IGNORED_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".parcel-cache",
    ".turbo",
    ".vite",
    ".cache",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".venv",
    "venv",
    ".gradle",
    ".dart_tool",
    ".zig-cache",
    "zig-out",
    "bazel-out",
    "bazel-bin",
    "bazel-testlogs",
];

/// Returns true for disposable, reproducible build/dependency artifacts when already excluded by
/// `.gitignore` (e.g. Rust `target/`, JS `node_modules/` & `dist/`, Python caches/venvs).
/// Sensitive files (`.env`, private keys, etc.) are NEVER treated as disposable.
pub(crate) fn is_disposable_ignored_artifact(rel: &str) -> bool {
    let norm = rel.trim_start_matches("./").trim_end_matches('/').replace('\\', "/");
    if norm.is_empty() || super::snapshot::is_sensitive_path(&norm) {
        return false;
    }
    if norm.ends_with(".pyc") || norm.ends_with(".pyo") {
        return true;
    }
    norm.split('/').any(|seg| DISPOSABLE_IGNORED_DIRS.contains(&seg))
}

/// Lists untracked `.gitignore`d files that still warrant safety inspection/quarantine (such as
/// `.env` or user-created ignored notes), skipping disposable build/dependency directories
/// (`target/`, `node_modules/`, `dist/`, etc.) at the directory level via `--directory` so
/// worktree GC/retirement never traverses or hashes tens of thousands of build artifacts.
pub(crate) fn list_protected_ignored_paths(
    dir: &Path,
    env: &[(&str, &str)],
    cancel: Option<&AtomicBool>,
) -> Result<Vec<String>, String> {
    let bytes = run_git_bytes_cancellable(
        dir,
        &["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory", "-z"],
        env,
        cancel,
    )?;
    let names = std::str::from_utf8(&bytes).map_err(|_| "cannot safely preview non-UTF8 filenames")?;
    let mut protected = Vec::new();
    let mut expand_dirs = Vec::new();
    for entry in names.split_terminator('\0') {
        if entry.is_empty() {
            continue;
        }
        if let Some(dir_rel) = entry.strip_suffix('/') {
            if !is_disposable_ignored_artifact(dir_rel) {
                expand_dirs.push(dir_rel.to_string());
            }
        } else if !is_disposable_ignored_artifact(entry) {
            protected.push(entry.to_string());
        }
    }
    for chunk in expand_dirs.chunks(PATHSPEC_CHUNK) {
        let mut args = vec!["ls-files", "--others", "--ignored", "--exclude-standard", "-z", "--"];
        for d in chunk {
            args.push(d.as_str());
        }
        let sub_bytes = run_git_bytes_cancellable(dir, &args, env, cancel)?;
        let sub_names = std::str::from_utf8(&sub_bytes).map_err(|_| "cannot safely preview non-UTF8 filenames")?;
        for name in sub_names.split_terminator('\0') {
            if !name.is_empty() && !is_disposable_ignored_artifact(name) {
                protected.push(name.to_string());
            }
        }
    }
    Ok(protected)
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Acquire))
}

fn run_git_bytes_cancellable(
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    let Some(flag) = cancel else {
        return crate::checkpoint::run_git_bytes(cwd, args, env, None);
    };
    if flag.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    let mut cmd = crate::platform::bg_command("git");
    crate::checkpoint::apply_safe_git_flags(&mut cmd);
    cmd.args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| format!("failed to spawn git {}: {e}", args.join(" ")))?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    std::thread::scope(|scope| {
        let out_t = scope.spawn(move || {
            let mut buf = Vec::new();
            if let Some(ref mut r) = stdout_pipe {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        });
        let err_t = scope.spawn(move || {
            let mut buf = Vec::new();
            if let Some(ref mut r) = stderr_pipe {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        });
        let status = loop {
            if flag.load(Ordering::Acquire) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_t.join();
                let _ = err_t.join();
                return Err("cancelled".into());
            }
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_t.join();
                    let _ = err_t.join();
                    return Err(format!("failed waiting for git {}: {e}", args.join(" ")));
                }
            }
        };
        let stdout = out_t.join().unwrap_or_default();
        let stderr_bytes = err_t.join().unwrap_or_default();
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
            return Err(if stderr.is_empty() {
                format!("git {} failed with status {}", args.join(" "), status)
            } else {
                format!("git {} failed: {stderr}", args.join(" "))
            });
        }
        Ok(stdout)
    })
}

// Keep the guard alive across the checks and the actual revert.
fn checked_revert(owner: &Path, record: &LandedRecord) -> Result<(PathBuf, RepoMergeGuard, Vec<String>), String> {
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

    // Correct base: a legacy landed commit must remain an isolated single child of the recorded
    // base — a --no-ff merge can never be auto-reverted. A task-branch chain record instead
    // requires the landed tip to still descend from the recorded base; its cumulative change
    // set (and any rollback) spans every commit of the task, not just the tip.
    let chain_branch = record.candidate.as_ref().and_then(|c| c.branch.clone());
    if let Some(branch) = &chain_branch {
        if !super::branch::is_ancestor(repo, &record.base_commit, &record.landed_commit)? {
            return Err(format!(
                "landed tip {} of task branch {branch} does not descend from base {}; refusing to auto-revert",
                record.landed_commit, record.base_commit
            ));
        }
    } else {
        let parents = commit_parents(repo, &record.landed_commit)?;
        if parents.len() != 1 || parents[0] != record.base_commit {
            return Err(format!(
                "landed commit {} is not an isolated single child of base {}; refusing to auto-revert",
                record.landed_commit, record.base_commit
            ));
        }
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

    let landed_paths = if chain_branch.is_some() {
        // Cumulative task change set: every path the whole chain touched since the base.
        git_z(repo, &["diff", "--name-only", "--no-renames", "-z", &record.base_commit, &record.landed_commit], &[])?
    } else {
        git_z(
            repo,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                &format!("{}^", record.landed_commit),
                &record.landed_commit,
            ],
            &[],
        )?
    };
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
    // Reuse the read-only status above for both staged and unstaged changes.
    // A clean diff against HEAD can refresh the real index even with GIT_OPTIONAL_LOCKS=0.
    let mut tracked_changes = dirty.tracked;
    tracked_changes.sort();
    tracked_changes.dedup();
    if !tracked_changes.is_empty() {
        return Err(format!(
            "working tree has tracked changes ({}); revert manually after committing or moving them",
            tracked_changes.join(", ")
        ));
    }

    // Protect ignored and other invisible-on-state files the revert would restore or rewrite.
    refuse_restoring_over_local_artifacts(repo, &landed_paths)?;

    Ok((norm.repo_root, _guard, landed_paths))
}

pub(crate) fn preview_revert(owner: &Path, record: &LandedRecord) -> Result<Vec<String>, String> {
    checked_revert(owner, record).map(|(_, _, paths)| paths)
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
    let (root, _guard, _) = checked_revert(owner, record)?;
    let repo = &root;
    let mut revert_env = actor_env();
    revert_env.push(("GIT_MERGE_AUTOEDIT", "no"));
    // Task-branch chains revert as ONE commit covering the whole cumulative delta of the task
    // (base..landed) instead of per-commit reverts, keeping multi-round rollback complete and
    // the resulting history minimal. The reverse binary patch is applied with `--index` so
    // files DELETED by the task are restored AND staged (a plain `commit -a` would miss
    // restored untracked paths); the commit itself is a normal `git commit -m`. The prechecks
    // above proved a clean tracked tree, so on failure nothing is reset — the staged scene
    // stays inspectable and the error says exactly where it stopped.
    if record.candidate.as_ref().is_some_and(|c| c.branch.is_some()) {
        let patch = super::snapshot::patch(repo, &record.base_commit, &record.landed_commit)?;
        let check = crate::checkpoint::run_git_bytes(
            repo,
            &["apply", "--check", "--reverse", "--index", "--whitespace=nowarn", "-"],
            &[],
            Some(&patch),
        );
        if let Err(e) = check {
            return Err(format!("cumulative revert conflicts with current state (nothing was changed): {e}"));
        }
        let applied = crate::checkpoint::run_git_bytes(
            repo,
            &["apply", "--reverse", "--index", "--whitespace=nowarn", "-"],
            &[],
            Some(&patch),
        );
        let message = format!("Revert \"herdr2 pair task chain {}..{}\"", record.base_commit, record.landed_commit);
        return match applied {
            Ok(_) => match git(repo, &["commit", "-m", &message], &revert_env) {
                Ok(_) => git(repo, &["rev-parse", "HEAD"], &[]),
                Err(e) => Err(format!(
                    "cumulative revert was applied and staged but the commit failed ({e}); the staged reverse changes (including restored deletions) are kept for inspection — commit or unstage them consciously, then retry"
                )),
            },
            Err(e) => Err(format!(
                "cumulative reverse apply failed after staging began ({e}); inspect the index and working tree before retrying"
            )),
        };
    }
    match git(repo, &["revert", "--no-edit", &record.landed_commit], &revert_env) {
        Ok(_) => git(repo, &["rev-parse", "HEAD"], &[]),
        Err(e) => {
            // Only reachable after the in-progress refusal above, so any sequencer state is ours.
            let _ = crate::checkpoint::run_git_bytes(repo, &["revert", "--abort"], &[], None);
            Err(format!("revert conflicted (no changes were kept): {e}"))
        }
    }
}

/// The optional path states use the same raw bytes as the discard fingerprint.
/// Only investigations need to keep them for comparison with a second scan.
#[derive(Debug)]
pub(crate) struct WorktreeState {
    pub fingerprint: String,
    pub head: String,
    pub path_states: BTreeMap<String, Vec<u8>>,
}

/// Fingerprint both layers reset by checkout -f, plus ignored files removed by clean -fdx.
/// hash-object without -w hashes file contents without changing the index or object store.
pub(crate) fn inspect_discard(dir: &Path, base: &str) -> Result<(String, Vec<String>), String> {
    inspect_discard_cancellable(dir, base, None)
}

pub(crate) fn inspect_discard_cancellable(
    dir: &Path,
    base: &str,
    cancel: Option<&AtomicBool>,
) -> Result<(String, Vec<String>), String> {
    let (state, paths) = scan_worktree_cancellable(dir, base, false, false, cancel)?;
    Ok((state.fingerprint, paths))
}

/// Non-destructive variant: skips ignored files entirely (no traversal, no hashing) so a
/// keep-ignored refresh never pays for unrelated build artifacts. The fingerprint covers only
/// the tracked layer plus non-ignored untracked content.
pub(crate) fn inspect_discard_exclude_ignored(dir: &Path, base: &str) -> Result<(String, Vec<String>), String> {
    let (state, paths) = scan_worktree(dir, base, false, true)?;
    Ok((state.fingerprint, paths))
}

pub(crate) fn inspect_worktree_state(dir: &Path, base: &str) -> Result<WorktreeState, String> {
    scan_worktree_cancellable(dir, base, true, false, None).map(|(state, _)| state)
}

/// Read-only investigation variant: skips `.gitignore` build artifacts (e.g. `target/`,
/// `node_modules/`) so drift checks never hash gigabytes of ignored files, and honors an
/// optional cancellation flag so `reset`/`unbind`/`bind` can preempt an in-flight scan.
pub(crate) fn inspect_worktree_state_exclude_ignored(
    dir: &Path,
    base: &str,
    cancel: Option<&AtomicBool>,
) -> Result<WorktreeState, String> {
    scan_worktree_cancellable(dir, base, true, true, cancel).map(|(state, _)| state)
}

fn scan_worktree(
    dir: &Path,
    base: &str,
    collect_states: bool,
    exclude_ignored_others: bool,
) -> Result<(WorktreeState, Vec<String>), String> {
    scan_worktree_cancellable(dir, base, collect_states, exclude_ignored_others, None)
}

fn scan_worktree_cancellable(
    dir: &Path,
    base: &str,
    collect_states: bool,
    exclude_ignored_others: bool,
    cancel: Option<&AtomicBool>,
) -> Result<(WorktreeState, Vec<String>), String> {
    require_hex_sha("base commit", base)?;
    if is_cancelled(cancel) {
        return Err("cancelled".into());
    }
    refuse_in_progress(dir)?;
    let env = [("GIT_OPTIONAL_LOCKS", "0")];
    let head = git_head_of(dir)?;
    let mut input = format!("{base}\0{head}\0").into_bytes();
    let cached_raw = run_git_bytes_cancellable(
        dir,
        &["diff", "--cached", "--raw", "--no-abbrev", "--no-renames", "-z", base, "--"],
        &env,
        cancel,
    )?;
    input.extend(&cached_raw);
    let mut paths = Vec::new();
    for args in [
        &["diff", "--no-renames", "--name-only", "-z", base, "--"][..],
        &["diff", "--cached", "--no-renames", "--name-only", "-z", base, "--"][..],
        &["ls-files", "--others", "--exclude-standard", "-z"][..],
    ] {
        let bytes = run_git_bytes_cancellable(dir, args, &env, cancel)?;
        let names = std::str::from_utf8(&bytes).map_err(|_| "cannot safely preview non-UTF8 filenames")?;
        paths.extend(names.split_terminator('\0').map(String::from));
    }
    if !exclude_ignored_others {
        paths.extend(list_protected_ignored_paths(dir, &env, cancel)?);
    }
    paths.sort();
    paths.dedup();
    let mut files = Vec::new();
    let mut path_states = BTreeMap::new();
    for name in &paths {
        if is_cancelled(cancel) {
            return Err("cancelled".into());
        }
        input.extend(name.as_bytes());
        input.push(0);
        let path = dir.join(name);
        if path.ancestors().skip(1).take_while(|p| *p != dir).any(Path::is_symlink) {
            return Err(format!("symlink in parent path of {name}"));
        }
        let start = input.len();
        match path.symlink_metadata() {
            Ok(m) if m.is_symlink() => {
                let target = path.read_link().map_err(|e| e.to_string())?;
                input.push(b'l');
                input.extend(target.as_os_str().as_encoded_bytes());
            }
            Ok(m) if m.is_file() => {
                input.push(b'f');
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    input.extend(m.permissions().mode().to_le_bytes());
                }
                files.push(name.as_str());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => input.push(b'-'),
            Ok(m) if m.is_dir() => {
                return Err(format!(
                    "cannot safely preview {name} (directory or nested git repository in worktree; inspect or remove it manually before discarding)"
                ));
            }
            _ => {
                return Err(format!(
                    "cannot safely preview {name} (special file in worktree; inspect or remove it manually before discarding)"
                ));
            }
        }
        input.push(0);
        if collect_states {
            path_states.insert(name.clone(), input[start..].to_vec());
        }
    }
    for chunk in files.chunks(PATHSPEC_CHUNK) {
        let mut args = vec!["hash-object", "--no-filters", "--"];
        args.extend_from_slice(chunk);
        let out = run_git_bytes_cancellable(dir, &args, &env, cancel)?;
        if collect_states {
            let mut hashes = out.split(|b| *b == b'\n').filter(|s| !s.is_empty());
            for &name in chunk {
                let hash = hashes.next().ok_or("missing file hash during investigation")?;
                path_states.get_mut(name).expect("file state collected").extend_from_slice(hash);
            }
            if hashes.next().is_some() {
                return Err("unexpected extra file hashes during investigation".into());
            }
        }
        input.extend(out);
    }
    if collect_states {
        // --no-renames -z produces pairs of raw index metadata and NUL-terminated paths.
        let mut parts = cached_raw.split(|b| *b == 0).filter(|s| !s.is_empty());
        while let Some(meta) = parts.next() {
            let path = parts.next().ok_or("missing path in index diff")?;
            let name = std::str::from_utf8(path).map_err(|_| "non-UTF8 filename in index diff")?;
            path_states.entry(name.to_owned()).or_default().extend_from_slice(meta);
        }
    }
    let fingerprint = crate::crypto::sha256_hex(&input);
    Ok((WorktreeState { fingerprint, head, path_states }, paths))
}

// ---------------------------------------------------------------------------
// Per-round baseline snapshots (incremental rework review/revert)
// ---------------------------------------------------------------------------

pub const ROUND_REF_PREFIX: &str = "refs/herdr2/rounds/";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoundSnapshot {
    pub commit: String,
    pub tree: String,
}

pub(crate) fn round_ref_name(commit: &str) -> String {
    format!("{ROUND_REF_PREFIX}{commit}")
}

/// Creates a hidden commit/ref snapshot of the worktree's actual current tree (including
/// earlier rounds' uncommitted edits) relative to `base_commit`, without touching HEAD,
/// the real index or worktree files. The commit message uses an independent random label,
/// never a caller token, so shared Git objects cannot leak coordinator secrets.
pub(crate) fn pin_round_start(worktree_dir: &Path, base_commit: &str) -> Result<RoundSnapshot, String> {
    require_hex_sha("base commit", base_commit)?;
    let (tree, _) = pin_tree(worktree_dir, base_commit)?;
    let commit = git(
        worktree_dir,
        &["commit-tree", &tree, "-p", base_commit, "-m", &format!("herdr2 round start {}", unique_suffix())],
        &actor_env(),
    )?;
    require_hex_sha("round snapshot commit", &commit)?;
    let reference = round_ref_name(&commit);
    git(worktree_dir, &["update-ref", &reference, &commit], &[])?;
    Ok(RoundSnapshot { commit, tree })
}

/// Drops one hidden round ref only after proving it still points at the expected snapshot
/// commit. Never deletes a ref that was moved elsewhere.
pub(crate) fn drop_round_ref(repo_root: &Path, commit: &str) -> Result<(), String> {
    require_hex_sha("round snapshot commit", commit)?;
    let reference = round_ref_name(commit);
    match git(repo_root, &["rev-parse", "--verify", "--quiet", &reference], &[]) {
        Ok(pointed) if pointed == commit => {
            git(repo_root, &["update-ref", "-d", &reference, commit], &[])?;
            Ok(())
        }
        Ok(_) => Err("round snapshot ref points to a different commit; refusing to delete".into()),
        Err(_) => Ok(()),
    }
}

/// Verifies a stored round baseline commit/tree identity and its hidden ref.
pub(crate) fn round_snapshot_valid(worktree_dir: &Path, commit: &str, tree: &str) -> Result<(), String> {
    require_hex_sha("round base commit", commit)?;
    require_hex_sha("round base tree", tree)?;
    let actual = git(worktree_dir, &["rev-parse", "--verify", &format!("{commit}^{{tree}}")], &[])?;
    if actual != tree {
        return Err("round baseline commit/tree mismatch".into());
    }
    let reference = round_ref_name(commit);
    let pointed = git(worktree_dir, &["rev-parse", "--verify", "--quiet", &reference], &[])
        .map_err(|_| "round baseline snapshot ref is missing".to_string())?;
    if pointed != commit {
        return Err("round baseline snapshot ref points to a different commit".into());
    }
    Ok(())
}

/// Tree object id of a validated commit.
pub(crate) fn commit_tree(worktree_dir: &Path, commit: &str) -> Result<String, String> {
    require_hex_sha("commit", commit)?;
    git(worktree_dir, &["rev-parse", "--verify", &format!("{commit}^{{tree}}")], &[])
}

/// Diff between two validated tree objects, including reversions. Never touches the index.
pub(crate) fn tree_diff(worktree_dir: &Path, from_tree: &str, to_tree: &str) -> Result<String, String> {
    require_hex_sha("round base tree", from_tree)?;
    require_hex_sha("round end tree", to_tree)?;
    let _ = git(worktree_dir, &["rev-parse", "--verify", &format!("{from_tree}^{{tree}}")], &[])?;
    let _ = git(worktree_dir, &["rev-parse", "--verify", &format!("{to_tree}^{{tree}}")], &[])?;
    git(
        worktree_dir,
        &["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--no-color", from_tree, to_tree, "--"],
        &[],
    )
}

/// Returns `(mode, blob_oid)` for an exact regular file entry in `tree`; symlinks, submodules
/// and directories are rejected.
pub(crate) fn tree_regular_blob(
    worktree_dir: &Path,
    tree: &str,
    path: &str,
) -> Result<Option<(String, String)>, String> {
    require_hex_sha("round base tree", tree)?;
    let raw = crate::checkpoint::run_git_bytes(worktree_dir, &["ls-tree", "-r", "-z", tree, "--", path], &[], None)?;
    let mut found = None;
    for entry in raw.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let Some(tab) = entry.iter().position(|b| *b == b'\t') else { continue };
        let meta = String::from_utf8_lossy(&entry[..tab]);
        let name = String::from_utf8_lossy(&entry[tab + 1..]);
        if name != path {
            continue;
        }
        let mut parts = meta.split_whitespace();
        let mode = parts.next().unwrap_or_default().to_string();
        let kind = parts.next().unwrap_or_default().to_string();
        let oid = parts.next().unwrap_or_default().to_string();
        if kind != "blob" || !matches!(mode.as_str(), "100644" | "100755") {
            return Err(format!("round baseline entry for {path:?} is not a regular file"));
        }
        require_hex_sha("blob oid", &oid)?;
        if found.is_some() {
            return Err(format!("ambiguous round baseline entries for {path:?}"));
        }
        found = Some((mode, oid));
    }
    Ok(found)
}

pub(crate) fn read_blob(worktree_dir: &Path, oid: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    require_hex_sha("blob oid", oid)?;
    let size = git(worktree_dir, &["cat-file", "-s", oid], &[])?;
    let size: u64 = size.parse().map_err(|_| "invalid blob size".to_string())?;
    if size > max_bytes {
        return Err(format!("round baseline file exceeds {max_bytes} byte revert bound"));
    }
    crate::checkpoint::run_git_bytes(worktree_dir, &["cat-file", "blob", oid], &[], None)
}

// ---------------------------------------------------------------------------
// Safe exact-file round revert primitives
// ---------------------------------------------------------------------------

/// Maximum size of one file restored by an explicit round revert.
pub(crate) const ROUND_FILE_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Index paths whose staged content differs from `base`; any staged change blocks revert.
pub(crate) fn staged_index_paths(dir: &Path, base: &str) -> Result<Vec<String>, String> {
    require_hex_sha("base commit", base)?;
    git_z(dir, &["diff", "--cached", "--no-renames", "--name-only", "-z", base, "--"], &[("GIT_OPTIONAL_LOCKS", "0")])
}

/// Unmerged index entries, if any, block revert.
pub(crate) fn unmerged_index_paths(dir: &Path) -> Result<Vec<String>, String> {
    let raw =
        crate::checkpoint::run_git_bytes(dir, &["ls-files", "--unmerged", "-z"], &[("GIT_OPTIONAL_LOCKS", "0")], None)?;
    Ok(raw
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|entry| {
            let tab = entry.iter().position(|b| *b == b'\t').map(|i| i + 1).unwrap_or(0);
            String::from_utf8_lossy(&entry[tab..]).into_owned()
        })
        .collect())
}

/// Stable digest of the real index state; used to prove revert never modified the index.
pub(crate) fn index_digest(dir: &Path) -> Result<String, String> {
    let raw =
        crate::checkpoint::run_git_bytes(dir, &["ls-files", "--stage", "-z"], &[("GIT_OPTIONAL_LOCKS", "0")], None)?;
    Ok(crate::crypto::sha256_hex(&raw))
}

/// True when `path` is ignored and untracked (ignored paths cannot be reverted).
pub(crate) fn ignored_untracked_path(dir: &Path, path: &str) -> Result<bool, String> {
    let raw = crate::checkpoint::run_git_bytes(
        dir,
        &["ls-files", "--others", "--ignored", "--exclude-standard", "-z", "--", path],
        &[("GIT_OPTIONAL_LOCKS", "0")],
        None,
    )?;
    Ok(raw.split(|b| *b == 0).any(|entry| entry == path.as_bytes()))
}

/// Refuses any Git attribute or core.autocrlf setting that would silently transform bytes
/// while restoring a working-tree file.
pub(crate) fn git_attributes_convert(dir: &Path, path: &str) -> Result<bool, String> {
    let raw = crate::checkpoint::run_git_bytes(
        dir,
        &["check-attr", "-a", "-z", "--", path],
        &[("GIT_OPTIONAL_LOCKS", "0")],
        None,
    )?;
    let tokens: Vec<&[u8]> = raw.split(|b| *b == 0).filter(|s| !s.is_empty()).collect();
    for chunk in tokens.chunks(3) {
        if chunk.len() != 3 {
            return Err("unexpected git check-attr output".into());
        }
        let attr = String::from_utf8_lossy(chunk[1]).into_owned();
        let info = String::from_utf8_lossy(chunk[2]).into_owned();
        if info != "unspecified" {
            let transform = matches!(
                attr.as_str(),
                "text" | "eol" | "crlf" | "filter" | "ident" | "working-tree-encoding" | "binary"
            );
            if transform {
                return Ok(true);
            }
        }
    }
    let autocrlf = git(dir, &["config", "--default", "false", "--get", "core.autocrlf"], &[])?;
    Ok(!matches!(autocrlf.to_ascii_lowercase().as_str(), "false" | "off" | ""))
}

fn round_path_root<'a>(worktree_dir: &Path, path: &'a str) -> Result<(PathBuf, Vec<&'a str>), String> {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') || path.contains('\0') {
        return Err("unsafe round revert path".into());
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return Err("unsafe round revert path".into());
    }
    let root_meta = std::fs::symlink_metadata(worktree_dir).map_err(|e| format!("worktree unavailable: {e}"))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err("worktree root is not a real directory".into());
    }
    let root = worktree_dir.canonicalize().map_err(|e| format!("worktree canonicalize failed: {e}"))?;
    Ok((root, segments))
}

/// Reads a worktree target without following symlinks and rejects hard-linked or non-regular
/// targets. Returns `(bytes, permission_bits)` on Unix; `None` when the target or a parent is absent.
pub(crate) fn read_round_target_state(
    worktree_dir: &Path,
    path: &str,
) -> Result<(Option<Vec<u8>>, Option<u32>), String> {
    let (root, segments) = round_path_root(worktree_dir, path)?;
    let mut cur = root;
    for (idx, seg) in segments.iter().enumerate() {
        cur.push(seg);
        let last = idx + 1 == segments.len();
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(if last {
                    "symbolic link target is not supported".into()
                } else {
                    "symlink in parent path is not supported".into()
                });
            }
            Ok(m) if !last && m.is_dir() => {}
            Ok(m) if last && m.is_file() => {
                if m.len() > ROUND_FILE_MAX_BYTES {
                    return Err(format!("target file exceeds {ROUND_FILE_MAX_BYTES} byte revert bound"));
                }
                if crate::platform::file_nlink(&m) > 1 {
                    return Err("hard-linked target file is not supported".into());
                }
                let bytes = std::fs::read(&cur).map_err(|e| format!("cannot read target file: {e}"))?;
                if bytes.len() as u64 > ROUND_FILE_MAX_BYTES {
                    return Err(format!("target file exceeds {ROUND_FILE_MAX_BYTES} byte revert bound"));
                }
                let mode = Some(crate::platform::file_permission_bits(&m));
                return Ok((Some(bytes), mode));
            }
            Ok(_) if last => return Err("target is not a regular file".into()),
            Ok(_) => return Err("non-directory path component in target".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((None, None)),
            Err(e) => return Err(format!("cannot inspect target path: {e}")),
        }
    }
    Err("unsafe round revert path".into())
}

pub(crate) fn read_round_target(worktree_dir: &Path, path: &str) -> Result<Option<Vec<u8>>, String> {
    read_round_target_state(worktree_dir, path).map(|(bytes, _)| bytes)
}

/// Verifies the target still matches the previewed author-end content/executable state.
/// Returns the existing permission bits when the target exists (None if expected missing).
fn check_round_target_end(
    worktree_dir: &Path,
    path: &str,
    expected_bytes: Option<&[u8]>,
    expected_exec: Option<bool>,
) -> Result<Option<u32>, String> {
    let (current, mode) = read_round_target_state(worktree_dir, path)?;
    match (expected_bytes, expected_exec) {
        (Some(expect), Some(exec)) => {
            let Some(got) = current.as_deref() else {
                return Err("target is missing; expected pre-revert content".into());
            };
            if got != expect {
                return Err("target content changed since preview; refusing to overwrite".into());
            }
            let Some(mode) = mode else { return Err("target permissions unavailable".into()) };
            let cur_exec = crate::platform::permission_bits_executable(mode);
            if cur_exec != exec {
                return Err("target executable bit differs from the previewed end state; refusing to overwrite".into());
            }
            Ok(Some(mode))
        }
        (None, None) => {
            if current.is_some() {
                return Err("target unexpectedly exists; refusing to overwrite".into());
            }
            Ok(None)
        }
        _ => Err("incomplete expected target state; refusing to overwrite".into()),
    }
}

/// Writes one exact regular file inside the worktree only: rejects symlinks and hard links,
/// verifies just before replacing that the target still matches the previewed author-end
/// content/missing state and executable bit, preserves existing read/write permission bits
/// (only the round-baseline executable bit is restored), uses a same-directory temp file with
/// an atomic rename, and never touches the real Git index or HEAD.
pub(crate) fn write_round_target(
    worktree_dir: &Path,
    path: &str,
    bytes: &[u8],
    executable: bool,
    expected_end_bytes: Option<&[u8]>,
    expected_end_exec: Option<bool>,
) -> Result<(), String> {
    use std::io::Write as _;
    let (root, segments) = round_path_root(worktree_dir, path)?;
    let (file_name, parent_segments) = segments.split_last().ok_or("unsafe round revert path")?;
    let mut cur = root.clone();
    for seg in parent_segments {
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return Err("symlink in parent path is not supported".into()),
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err("non-directory parent in round revert path".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&cur).map_err(|e| format!("cannot create parent directory: {e}"))?;
                let m = std::fs::symlink_metadata(&cur).map_err(|e| format!("cannot inspect created parent: {e}"))?;
                if m.file_type().is_symlink() || !m.is_dir() {
                    return Err("created parent is not a real directory".into());
                }
            }
            Err(e) => return Err(format!("cannot inspect parent path: {e}")),
        }
    }
    let parent = cur.canonicalize().map_err(|e| format!("cannot canonicalize parent: {e}"))?;
    if !parent.starts_with(&root) {
        return Err("round revert target escapes the worktree".into());
    }
    let target = parent.join(file_name);
    let _ = check_round_target_end(worktree_dir, path, expected_end_bytes, expected_end_exec)?;
    let tmp = parent.join(format!(".herdr2-revert-{}.tmp", crate::platform::random_hex()));
    let mut file = crate::platform::private_file(&tmp).map_err(|e| format!("cannot create revert temp file: {e}"))?;
    let result = (|| -> Result<(), String> {
        file.write_all(bytes).map_err(|e| format!("cannot write revert temp file: {e}"))?;
        file.sync_all().map_err(|e| format!("cannot sync revert temp file: {e}"))?;
        drop(file);
        // Final check immediately before replacing the target, and use its latest
        // existing permissions so overwriting never widens read/write access.
        let existing_mode = check_round_target_end(worktree_dir, path, expected_end_bytes, expected_end_exec)?;
        crate::platform::set_round_file_permissions(&tmp, existing_mode, executable)
            .map_err(|e| format!("cannot set revert file mode: {e}"))?;
        let _ = check_round_target_end(worktree_dir, path, expected_end_bytes, expected_end_exec)?;
        std::fs::rename(&tmp, &target).map_err(|e| format!("cannot replace target file: {e}"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Creates an immutable recovery snapshot ref even when the live tree equals the base
/// (Clean relative to base), so every explicit round revert returns a recoverable point.
pub(crate) fn pin_recovery_ref(worktree_dir: &Path, base_commit: &str, id: &str) -> Result<String, String> {
    require_hex_sha("recovery base", base_commit)?;
    if id.is_empty() || id.len() > 128 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err("Invalid recovery id".into());
    }
    let tree = git(worktree_dir, &["rev-parse", &format!("{base_commit}^{{tree}}")], &[])?;
    let commit = git(
        worktree_dir,
        &["commit-tree", &tree, "-p", base_commit, "-m", &format!("herdr2 revert recovery {}", unique_suffix())],
        &actor_env(),
    )?;
    require_hex_sha("recovery commit", &commit)?;
    let reference = format!("refs/herdr2/recovery/{id}");
    let zero = "0".repeat(commit.len());
    git(worktree_dir, &["update-ref", &reference, &commit, &zero], &[])?;
    Ok(reference)
}

#[cfg(test)]
mod explore_snapshot_tests {
    use super::*;

    fn init_repo(label: &str) -> (PathBuf, String) {
        let dir = crate::test_tmp().join(format!("h2-wt-snap-{label}-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-b", "main"], &[]).unwrap();
        std::fs::write(dir.join(".gitignore"), "target/\n*.o\n").unwrap();
        std::fs::write(dir.join("src.rs"), "fn main() {}\n").unwrap();
        git(&dir, &["add", ".gitignore", "src.rs"], &[]).unwrap();
        git(&dir, &["commit", "-m", "init"], &actor_env()).unwrap();
        let base = git(&dir, &["rev-parse", "HEAD"], &[]).unwrap();
        (dir, base)
    }

    #[test]
    fn exclude_ignored_skips_build_artifacts_but_detects_real_drift() {
        let (dir, base) = init_repo("skip-ignored");
        let before = inspect_worktree_state_exclude_ignored(&dir, &base, None).unwrap();

        // Writing ignored build artifacts must not change the explore snapshot or get hashed.
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::write(dir.join("target/debug/huge.o"), "build artifact\n").unwrap();
        let after_ignored = inspect_worktree_state_exclude_ignored(&dir, &base, None).unwrap();
        assert_eq!(before.fingerprint, after_ignored.fingerprint);
        assert!(!after_ignored.path_states.contains_key("target/debug/huge.o"));

        // Modifying a tracked file or adding a non-ignored file still trips drift detection.
        std::fs::write(dir.join("untracked.rs"), "pub fn extra() {}\n").unwrap();
        let after_real = inspect_worktree_state_exclude_ignored(&dir, &base, None).unwrap();
        assert_ne!(before.fingerprint, after_real.fingerprint);
        assert!(after_real.path_states.contains_key("untracked.rs"));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn exclude_ignored_aborts_immediately_when_cancelled() {
        let (dir, base) = init_repo("cancelled");
        let cancel = AtomicBool::new(true);
        let err = inspect_worktree_state_exclude_ignored(&dir, &base, Some(&cancel)).unwrap_err();
        assert_eq!(err, "cancelled");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn inspect_discard_and_uncovered_skip_disposable_build_dirs_but_protect_env_and_notes() {
        let (dir, _base) = init_repo("gc-build-dirs");
        std::fs::write(dir.join(".gitignore"), "target/\nnode_modules/\ndist/\n.env\nnotes.ignored\n").unwrap();
        git(&dir, &["add", ".gitignore"], &[]).unwrap();
        git(&dir, &["commit", "-m", "ignore rules"], &actor_env()).unwrap();
        let base = git(&dir, &["rev-parse", "HEAD"], &[]).unwrap();
        let (clean_fp, clean_paths) = inspect_discard(&dir, &base).unwrap();
        assert!(clean_paths.is_empty());

        // Disposable ignored build/dependency artifacts must not affect fingerprint or trigger quarantine.
        std::fs::create_dir_all(dir.join("herdr-app/target/debug")).unwrap();
        std::fs::write(dir.join("herdr-app/target/debug/huge.o"), "obj").unwrap();
        std::fs::create_dir_all(dir.join("drove-web/node_modules/esbuild")).unwrap();
        std::fs::write(dir.join("drove-web/node_modules/esbuild/index.js"), "js").unwrap();
        std::fs::create_dir_all(dir.join("drove-web/dist/assets")).unwrap();
        std::fs::write(dir.join("drove-web/dist/assets/app.js"), "bundle").unwrap();
        let (after_build_fp, after_build_paths) = inspect_discard(&dir, &base).unwrap();
        assert_eq!(clean_fp, after_build_fp);
        assert!(after_build_paths.is_empty());
        let (_, _, uncovered_build, has_cov) = super::super::reuse::inspect_uncovered(&dir, &base, None).unwrap();
        assert!(uncovered_build.is_empty());
        assert!(!has_cov);

        // Ordinary ignored notes and sensitive `.env` must STILL be detected and protected.
        std::fs::write(dir.join("notes.ignored"), "keep me").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1").unwrap();
        let (_, protected_paths) = inspect_discard(&dir, &base).unwrap();
        assert!(protected_paths.contains(&".env".to_string()));
        assert!(protected_paths.contains(&"notes.ignored".to_string()));
        let (_, _, uncovered_prot, _) = super::super::reuse::inspect_uncovered(&dir, &base, None).unwrap();
        assert!(uncovered_prot.iter().any(|u| u.path == ".env" && u.reason == "sensitive"));
        assert!(uncovered_prot.iter().any(|u| u.path == "notes.ignored" && u.reason == "ignored"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
