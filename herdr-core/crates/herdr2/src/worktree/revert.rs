use super::*;
use std::collections::BTreeMap;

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
    // A clean diff may refresh the real index after an mtime-only change.
    let env = [("GIT_OPTIONAL_LOCKS", "0")];
    let mut tracked_changes = git_z(repo, &["diff", "HEAD", "--name-only", "-z"], &env)?;
    tracked_changes.extend(git_z(repo, &["diff", "--cached", "HEAD", "--name-only", "-z"], &env)?);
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

/// The optional path states use the same raw bytes as the discard fingerprint.
/// Only investigations need to keep them for comparison with a second scan.
pub(crate) struct WorktreeState {
    pub fingerprint: String,
    pub head: String,
    pub path_states: BTreeMap<String, Vec<u8>>,
}

/// Fingerprint both layers reset by checkout -f, plus ignored files removed by clean -fdx.
/// hash-object without -w hashes file contents without changing the index or object store.
pub(crate) fn inspect_discard(dir: &Path, base: &str) -> Result<(String, Vec<String>), String> {
    let (state, paths) = scan_worktree(dir, base, false)?;
    Ok((state.fingerprint, paths))
}

pub(crate) fn inspect_worktree_state(dir: &Path, base: &str) -> Result<WorktreeState, String> {
    scan_worktree(dir, base, true).map(|(state, _)| state)
}

fn scan_worktree(dir: &Path, base: &str, collect_states: bool) -> Result<(WorktreeState, Vec<String>), String> {
    require_hex_sha("base commit", base)?;
    refuse_in_progress(dir)?;
    let env = [("GIT_OPTIONAL_LOCKS", "0")];
    let head = git_head_of(dir)?;
    let mut input = format!("{base}\0{head}\0").into_bytes();
    let cached_raw = crate::checkpoint::run_git_bytes(
        dir,
        &["diff", "--cached", "--raw", "--no-abbrev", "--no-renames", "-z", base, "--"],
        &env,
        None,
    )?;
    input.extend(&cached_raw);
    let mut paths = Vec::new();
    for args in [
        &["diff", "--no-renames", "--name-only", "-z", base, "--"][..],
        &["diff", "--cached", "--no-renames", "--name-only", "-z", base, "--"],
        &["ls-files", "--others", "-z"],
    ] {
        let bytes = crate::checkpoint::run_git_bytes(dir, args, &env, None)?;
        let names = std::str::from_utf8(&bytes).map_err(|_| "cannot safely preview non-UTF8 filenames")?;
        paths.extend(names.split_terminator('\0').map(String::from));
    }
    paths.sort();
    paths.dedup();
    let mut files = Vec::new();
    let mut path_states = BTreeMap::new();
    for name in &paths {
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
        let out = crate::checkpoint::run_git_bytes(dir, &args, &env, None)?;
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
    let fingerprint = crate::drove::crypto::sha256_hex(&input);
    Ok((WorktreeState { fingerprint, head, path_states }, paths))
}
