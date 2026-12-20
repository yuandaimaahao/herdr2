//! Pair Mode rollback: reverses ONLY the verified sub-authored local `.patch` of one dispatch —
//! never the whole pre/post workspace.
//!
//! Normal (`mode == "patch"`) rollback requires, and refuses otherwise:
//! - an intact, untruncated `.patch` whose SHA-256 matches the hash bound at dispatch finalize,
//! - both hidden checkpoint refs (`pre` + `post`) still resolvable,
//! - no external/remote repository changes on the dispatch record,
//! - every patch path repo-relative and safe (no absolute paths, no `..` escapes),
//! - the patch, applied FORWARD to the pre tree inside a disposable `GIT_INDEX_FILE`, to
//!   reproduce the post tree entry (mode + blob) of every path it touches — paths the patch
//!   does NOT touch (e.g. concurrent human edits made during the dispatch) are ignored,
//!   left alone, and never block the rollback,
//! - a clean `git apply --reverse --check` against the current working tree.
//! Ambiguous changes to a touched file (post disagrees with pre+patch there) refuse the
//! rollback outright; there is no silent fallback to a full snapshot restore.
//!
//! The mutation itself is `git apply --reverse` on the working tree ONLY (never `--index`,
//! never `--3way`), so unrelated concurrent files, pre-existing dirt, and the user's staged
//! index are preserved. `--force` (`mode == "force"`) explicitly restores the full main-repo
//! pre snapshot with a warning (external-only dispatches stay refused). `dry_run` previews
//! mode/affectedFiles/conflicts/warnings with zero side effects.

use super::patch_file;
use crate::checkpoint::{self, RepoInfo};
use crate::rpc::RpcError;
use crate::worktree::Candidate;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Rollback inputs snapshotted from the dispatch record + request (owned: runs on a blocking task).
pub(crate) struct RollbackRequest {
    pub cwd: String,
    pub dispatch_id: String,
    pub pre_ref: String,
    pub post_ref: Option<String>,
    pub patch_file: Option<String>,
    pub patch_truncated: bool,
    pub patch_hash: Option<String>,
    pub external_files: Vec<String>,
    pub external_repos: Vec<String>,
    pub force: bool,
    pub dry_run: bool,
}

/// Successful plan/execution result; `conflicts` is only ever non-empty for `dry_run`.
pub(crate) struct RollbackOutcome {
    pub surgical: bool,
    pub mode: &'static str,
    pub affected_files: Vec<String>,
    pub conflicts: Vec<String>,
    pub warnings: Vec<String>,
}

/// Terminal refusal: `kind` maps onto the RPC error kind (`unavailable` = missing/unsafe data,
/// `conflict` = working-tree conflict).
pub(crate) struct RollbackRefusal {
    pub kind: &'static str,
    pub message: String,
    pub hint: String,
}

fn unavailable(message: String, hint: &str) -> RollbackRefusal {
    RollbackRefusal { kind: "unavailable", message, hint: hint.to_string() }
}

fn conflict(message: String, hint: &str) -> RollbackRefusal {
    RollbackRefusal { kind: "conflict", message, hint: hint.to_string() }
}

/// Explicit fail-closed refusal for multi-repository Pair rollback. Performs no I/O and never
/// mutates owner repositories, worktrees, task branches, files, or Pair state.
pub(crate) fn refuse_multi_repo_rollback(dispatch_id: &str, candidate: &Candidate, landed: bool) -> RpcError {
    let repos: Vec<String> = candidate
        .multi_repo
        .as_ref()
        .map(|multi| {
            multi
                .repos
                .iter()
                .map(|repo| format!("{} ({} -> {})", repo.logical_name, repo.commit, repo.target_branch))
                .collect()
        })
        .unwrap_or_default();
    let repo_list = if repos.is_empty() { String::new() } else { format!(" Repositories: {}.", repos.join(", ")) };
    let message = if landed {
        format!(
            "dispatch {dispatch_id} is a landed multi-repository change; automatic cross-repository rollback is not supported"
        )
    } else {
        format!(
            "dispatch {dispatch_id} is a multi-repository candidate; `h2 pair rollback` cannot automatically discard or revert it across repositories"
        )
    };
    let hint = if landed {
        format!(
            "Nothing was changed. Revert each landed repository commit manually on its target branch (for example `git revert <commit>` in each repository, in order), and update Pair state only after verifying the result; no automatic cross-repository revert or snapshot rollback is provided.{repo_list}"
        )
    } else {
        format!(
            "Nothing was changed. Inspect `h2 pair diff --id {dispatch_id}` and manually discard or revert the task-branch commits in each isolated repository (or return the task to the worker with `h2 pair reject`); no automatic cross-repository revert or snapshot rollback is provided.{repo_list}"
        )
    };
    RpcError::new("invalid_state", message, hint)
}

fn git(cwd: &Path, args: &[&str], env: &[(&str, &str)], stdin: Option<&str>) -> Result<String, String> {
    let bytes = checkpoint::run_git_bytes(cwd, args, env, stdin.map(str::as_bytes))?;
    // NUL-delimited names can contain whitespace. Never silently rewrite path bytes.
    String::from_utf8(bytes)
        .map(|s| if args.contains(&"-z") { s } else { s.trim_end().to_owned() })
        .map_err(|_| "Cannot safely identify non-UTF-8 paths for rollback".to_string())
}

/// `true` when a patch path is repo-relative and cannot escape the repository root.
pub(crate) fn is_safe_patch_path(path: &str) -> bool {
    let p = path.trim().replace('\\', "/");
    let clean = p.trim_start_matches("./");
    if clean.is_empty() || clean == "." || clean.starts_with('/') {
        return false;
    }
    // Windows drive letters (C:/...) are absolute too.
    if clean.as_bytes().get(1) == Some(&b':') && clean.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return false;
    }
    !clean.split('/').any(|seg| seg == "..")
}

/// Parses `git ls-tree -z <tree> -- <paths...>` output into `path -> "<mode> <sha>"` entries.
fn parse_ls_tree_entries(raw: &str) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    for rec in raw.split('\0') {
        let Some((meta, path)) = rec.split_once('\t') else { continue };
        let mut parts = meta.split_whitespace();
        let (Some(mode), Some(_kind), Some(sha)) = (parts.next(), parts.next(), parts.next()) else { continue };
        if !path.is_empty() {
            out.insert(path.to_string(), format!("{mode} {sha}"));
        }
    }
    out
}

struct TempIndex {
    path: PathBuf,
}

impl TempIndex {
    fn new() -> TempIndex {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = patch_file::dispatch_patch_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!(".rb-idx-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_file(&path);
        TempIndex { path }
    }
    fn env(&self) -> String {
        self.path.display().to_string()
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.path.with_extension("lock"));
    }
}

/// Plans and (unless `dry_run`) executes the rollback. See the module docs for the contract.
pub(crate) fn execute(req: &RollbackRequest) -> Result<RollbackOutcome, RollbackRefusal> {
    let repo = checkpoint::probe_repo(Path::new(&req.cwd))
        .ok_or_else(|| unavailable(format!("workspace {} is not a Git repository", req.cwd), ""))?;
    if !checkpoint::ref_exists(&repo, req.pre_ref.as_str()) {
        return Err(unavailable(
            format!("checkpoint ref {} no longer exists", req.pre_ref.as_str()),
            "the pre-dispatch snapshot was garbage-collected; nothing to roll back to",
        ));
    }
    if req.force { run_force(&repo, req) } else { run_patch(&repo, req) }
}

fn git_err(ctx: &str, e: String) -> RollbackRefusal {
    RollbackRefusal { kind: "internal", message: format!("{ctx}: {e}"), hint: String::new() }
}

/// Lists paths that differ between `tree` and the CURRENT working tree (tracked), the index
/// (`--cached`), or that are untracked on disk — all fail closed on git errors.
fn list_current_diff(repo: &RepoInfo, tree: &str, cached: bool, ctx: &str) -> Result<Vec<String>, RollbackRefusal> {
    let mut args = vec!["diff", "--no-renames", "--name-only", "-z"];
    if cached {
        args.push("--cached");
    }
    args.push(tree);
    let raw = git(&repo.toplevel, &args, &[], None).map_err(|e| git_err(ctx, e))?;
    Ok(raw.split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect())
}

fn list_untracked(repo: &RepoInfo, ctx: &str) -> Result<Vec<String>, RollbackRefusal> {
    let raw = git(&repo.toplevel, &["ls-files", "--others", "--exclude-standard", "-z"], &[], None)
        .map_err(|e| git_err(ctx, e))?;
    Ok(raw.split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect())
}

fn run_force(repo: &RepoInfo, req: &RollbackRequest) -> Result<RollbackOutcome, RollbackRefusal> {
    let pre_tree =
        git(&repo.toplevel, &["rev-parse", "--verify", "-q", &format!("{}^{{tree}}", req.pre_ref.as_str())], &[], None)
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| unavailable(format!("checkpoint ref {} no longer resolves", req.pre_ref.as_str()), ""))?;
    // Force restores the FULL snapshot: preview everything that would be overwritten — the
    // current worktree diff vs pre, staged index paths vs pre, AND files created after the
    // dispatch (untracked, wiped by the restore's clean pass) — not just pre vs post.
    let mut affected = list_current_diff(repo, &pre_tree, false, "failed to inspect the working tree")?;
    for p in list_current_diff(repo, &pre_tree, true, "failed to inspect the staged index")? {
        if !affected.contains(&p) {
            affected.push(p);
        }
    }
    for p in list_untracked(repo, "failed to list untracked files")? {
        if !affected.contains(&p) {
            affected.push(p);
        }
    }
    affected.sort();
    let mut warnings = vec![format!(
        "force rollback restores the FULL pre-dispatch snapshot of the main workspace repo ({} affected file(s)); post-dispatch edits and staged changes in it are overwritten",
        affected.len()
    )];
    if !req.external_files.is_empty() || !req.external_repos.is_empty() {
        warnings.push(
            "external/remote repository changes are NOT touched by this rollback; revert them manually via the dispatch `.patch`".into(),
        );
    }
    if req.dry_run {
        return Ok(RollbackOutcome {
            surgical: false,
            mode: "force",
            affected_files: affected,
            conflicts: Vec::new(),
            warnings,
        });
    }
    checkpoint::restore_checkpoint(repo, req.pre_ref.as_str(), Some(Path::new(&req.cwd)))
        .map_err(|e| git_err("rollback failed", e))?;
    Ok(RollbackOutcome { surgical: false, mode: "force", affected_files: affected, conflicts: Vec::new(), warnings })
}

fn run_patch(repo: &RepoInfo, req: &RollbackRequest) -> Result<RollbackOutcome, RollbackRefusal> {
    // 1. No external repository changes: the patch only describes the main workspace repo.
    if !req.external_files.is_empty() || !req.external_repos.is_empty() {
        return Err(unavailable(
            format!(
                "dispatch {} modified external/remote repositories outside the main workspace Git repo; `h2 pair rollback` only rolls back the main workspace repository",
                req.dispatch_id
            ),
            "revert the external repositories directly (see the dispatch `.patch`), or pass `--force` to restore only the main workspace repo snapshot",
        ));
    }
    // 2. Intact, untruncated patch file whose content still matches the dispatch-bound hash.
    let patch_path = req.patch_file.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(PathBuf::from);
    let patch_display = patch_path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "<none>".into());
    let Some((patch_body, truncated_on_disk)) =
        patch_path.as_deref().and_then(patch_file::read_patch_file_bounded_with_status)
    else {
        return Err(unavailable(
            format!(
                "dispatch {} has no intact sub-authored `.patch` file (`{patch_display}`); patch rollback only reverses the patch the sub-agent exported",
                req.dispatch_id
            ),
            "re-dispatch the change, or pass `--force` to restore the full pre-dispatch snapshot",
        ));
    };
    if req.patch_truncated || truncated_on_disk {
        return Err(unavailable(
            format!(
                "dispatch {} `.patch` was truncated at the 2 MiB safety cap; refusing to reverse a partial patch",
                req.dispatch_id
            ),
            "revert the touched files manually, or pass `--force` to restore the full pre-dispatch snapshot",
        ));
    }
    let Some(bound_hash) = req.patch_hash.as_deref().map(str::trim).filter(|h| !h.is_empty()) else {
        return Err(unavailable(
            format!(
                "dispatch {} has no patch hash bound at dispatch time; the `.patch` cannot be verified as the dispatched artifact",
                req.dispatch_id
            ),
            "pass `--force` to restore the full pre-dispatch snapshot instead",
        ));
    };
    let current_hash = crate::drove::crypto::sha256_hex(patch_body.as_bytes());
    if current_hash != bound_hash {
        return Err(unavailable(
            format!(
                "dispatch {} `.patch` content changed after the dispatch (sha256 mismatch); refusing to reverse unverified data",
                req.dispatch_id
            ),
            "restore the original patch file, or pass `--force` to restore the full pre-dispatch snapshot",
        ));
    }
    // 3. Both refs must resolve.
    let post_ref = req.post_ref.as_deref().map(str::trim).filter(|r| !r.is_empty()).ok_or_else(|| {
        unavailable(
            format!(
                "dispatch {} has no post-dispatch checkpoint; both refs are required to verify the patch",
                req.dispatch_id
            ),
            "pass `--force` to restore the full pre-dispatch snapshot",
        )
    })?;
    if !checkpoint::ref_exists(repo, post_ref) {
        return Err(unavailable(format!("checkpoint ref {post_ref} no longer exists"), ""));
    }
    // 4. Patch-declared paths must stay inside the main repo (the authoritative touched set is
    //    derived from Git in step 6; this is a fail-early textual guard).
    let patch_paths: Vec<String> =
        patch_file::parse_unified_diff_stats(&patch_body).into_iter().map(|s| s.path).collect();
    if patch_paths.is_empty() {
        return Err(unavailable(format!("dispatch {} `.patch` contains no file sections", req.dispatch_id), ""));
    }
    if let Some(bad) = patch_paths.iter().find(|p| !is_safe_patch_path(p)) {
        return Err(unavailable(
            format!(
                "dispatch {} `.patch` touches an unsafe path `{bad}` (absolute or escaping the repository root)",
                req.dispatch_id
            ),
            "",
        ));
    }
    let pre_tree =
        git(&repo.toplevel, &["rev-parse", "--verify", "-q", &format!("{}^{{tree}}", req.pre_ref.as_str())], &[], None)
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| unavailable(format!("checkpoint ref {} no longer resolves", req.pre_ref.as_str()), ""))?;
    let post_tree = git(&repo.toplevel, &["rev-parse", "--verify", "-q", &format!("{post_ref}^{{tree}}")], &[], None)
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| unavailable(format!("checkpoint ref {post_ref} no longer resolves"), ""))?;

    // 5. Validate the patch by applying it FORWARD to the pre tree in a disposable Git index.
    let temp = TempIndex::new();
    let idx = temp.env();
    let idx_env: &[(&str, &str)] = &[("GIT_INDEX_FILE", idx.as_str())];
    git(&repo.toplevel, &["read-tree", &pre_tree], idx_env, None)
        .map_err(|e| unavailable(format!("failed to stage the pre-dispatch tree for validation: {e}"), ""))?;
    if let Err(e) = git(
        &repo.toplevel,
        &["-c", "core.autocrlf=false", "apply", "--cached", "--check", "--whitespace=nowarn", "-"],
        idx_env,
        Some(&patch_body),
    ) {
        return Err(unavailable(
            format!(
                "dispatch {} `.patch` does not apply cleanly to the pre-dispatch snapshot (workspace changed underneath the sub-agent): {}",
                req.dispatch_id,
                e.lines().last().unwrap_or(&e)
            ),
            "pass `--force` to restore the full pre-dispatch snapshot",
        ));
    }
    git(
        &repo.toplevel,
        &["-c", "core.autocrlf=false", "apply", "--cached", "--whitespace=nowarn", "-"],
        idx_env,
        Some(&patch_body),
    )
    .map_err(|e| unavailable(format!("failed to apply the patch to the pre-dispatch tree: {e}"), ""))?;
    let candidate_tree = git(&repo.toplevel, &["write-tree"], idx_env, None)
        .map_err(|e| unavailable(format!("failed to capture the validated tree: {e}"), ""))?;
    drop(temp);

    // 6. Touched paths = exactly what the patch changes on the pre tree (pre -> pre+patch),
    //    derived from Git itself so binary/mode-only changes count too. Paths OUTSIDE this set
    //    (concurrent human edits during the dispatch) are irrelevant: they are left alone and
    //    never block the rollback. For each touched path, (pre + patch) must reproduce the post
    //    snapshot entry (mode + blob); a mismatch means ambiguous same-file changes -> refuse.
    let touched: Vec<String> =
        git(&repo.toplevel, &["diff", "--no-renames", "--name-only", "-z", &pre_tree, &candidate_tree], &[], None)
            .map_err(|e| git_err("failed to derive the patch's touched paths", e))?
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect();
    if touched.is_empty() {
        return Err(unavailable(
            format!("dispatch {} `.patch` produces no tree change against the pre-dispatch snapshot", req.dispatch_id),
            "",
        ));
    }
    let entries_for = |tree: &str, ctx: &str| -> Result<std::collections::BTreeMap<String, String>, RollbackRefusal> {
        let mut query: Vec<&str> = vec!["--literal-pathspecs", "ls-tree", "-z", tree, "--"];
        query.extend(touched.iter().map(String::as_str));
        let raw = git(&repo.toplevel, &query, &[], None).map_err(|e| git_err(ctx, e))?;
        Ok(parse_ls_tree_entries(&raw))
    };
    let candidate_entries = entries_for(&candidate_tree, "failed to inspect the validated tree")?;
    let post_entries = entries_for(&post_tree, "failed to inspect the post-dispatch snapshot")?;
    let mismatches: Vec<&String> =
        touched.iter().filter(|p| candidate_entries.get(*p) != post_entries.get(*p)).collect();
    if !mismatches.is_empty() {
        let listed = mismatches.iter().take(5).map(|p| p.as_str()).collect::<Vec<_>>().join(", ");
        let more = mismatches.len().saturating_sub(5);
        return Err(unavailable(
            format!(
                "dispatch {} `.patch` disagrees with the post-dispatch snapshot for touched file(s): {listed}{} (ambiguous same-file changes); refusing an ordinary rollback",
                req.dispatch_id,
                if more > 0 { format!(" +{more} more") } else { String::new() }
            ),
            "pass `--force` to restore the full pre-dispatch snapshot",
        ));
    }

    let mut outcome = RollbackOutcome {
        surgical: true,
        mode: "patch",
        affected_files: touched.clone(),
        conflicts: Vec::new(),
        warnings: Vec::new(),
    };

    // 7. Informational, computed BEFORE any mutation so a query failure can never report after
    //    the fact and the comparison sees the pre-rollback worktree: touched files that drifted
    //    from the post snapshot keep their unrelated hunks.
    let mut drift_query: Vec<&str> =
        vec!["--literal-pathspecs", "diff", "--no-renames", "--name-only", "-z", &post_tree, "--"];
    drift_query.extend(touched.iter().map(String::as_str));
    let drifted = git(&repo.toplevel, &drift_query, &[], None)
        .map_err(|e| git_err("failed to compare the working tree with the post-dispatch snapshot", e))?;
    if !drifted.is_empty() {
        let files: Vec<&str> = drifted.split('\0').filter(|p| !p.is_empty()).collect();
        outcome.warnings.push(format!(
            "working tree drifted from the post-dispatch snapshot for {}: only the patch's hunks are reversed",
            files.join(", ")
        ));
    }

    // 8. Reverse to the working tree ONLY (never the index, never 3-way).
    let check = git(
        &repo.toplevel,
        &["-c", "core.autocrlf=false", "apply", "--reverse", "--check", "--whitespace=nowarn", "-"],
        &[],
        Some(&patch_body),
    );
    if let Err(e) = check {
        let msg = format!(
            "workspace has uncommitted changes made after this dispatch that conflict with rollback: {}",
            e.lines().last().unwrap_or(&e)
        );
        if req.dry_run {
            outcome.conflicts.push(msg);
        } else {
            return Err(conflict(msg, "re-run `h2 pair rollback --force` to overwrite post-dispatch edits"));
        }
    } else if !req.dry_run {
        git(
            &repo.toplevel,
            &["-c", "core.autocrlf=false", "apply", "--reverse", "--whitespace=nowarn", "-"],
            &[],
            Some(&patch_body),
        )
        .map_err(|e| {
            conflict(
                format!("reverse apply failed: {e}"),
                "re-run `h2 pair rollback --force` to overwrite post-dispatch edits",
            )
        })?;
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_rollback_refuses_missing_truncated_and_mixed_patches() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("h2-legacy-{}", crate::drove::crypto::rand_id("rb")));
        fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.org"])
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?} {:?}", out.stderr);
            String::from_utf8(out.stdout).unwrap()
        };
        run(&["init"]);
        let file = dir.join("edit");
        fs::write(&file, "base\n").unwrap();
        run(&["add", "edit"]);
        run(&["commit", "-m", "base"]);
        fs::write(&file, "base\nsub\n").unwrap();
        let patch = run(&["diff"]);
        let slot = dir.join("legacy.patch");
        fs::write(&file, "base\nsub\nowner\n").unwrap();
        run(&["commit", "-am", "mixed"]);
        let mut req = RollbackRequest {
            cwd: dir.display().to_string(),
            dispatch_id: "old".into(),
            pre_ref: "HEAD^".into(),
            post_ref: Some("HEAD".into()),
            patch_file: Some(slot.display().to_string()),
            patch_hash: Some(crate::drove::crypto::sha256_hex(patch.as_bytes())),
            patch_truncated: false,
            external_files: vec![],
            external_repos: vec![],
            force: false,
            dry_run: false,
        };
        assert!(execute(&req).is_err());
        fs::write(&slot, &patch).unwrap();
        req.patch_truncated = true;
        assert!(execute(&req).err().unwrap().message.contains("truncated"));
        req.patch_truncated = false;
        assert_eq!(execute(&req).err().unwrap().kind, "unavailable");
        assert_eq!(fs::read_to_string(&file).unwrap(), "base\nsub\nowner\n");
        fs::write(&file, "base\nsub\n").unwrap();
        run(&["commit", "--amend", "-am", "sub"]);
        assert!(execute(&req).is_ok());
        assert_eq!(fs::read_to_string(&file).unwrap(), "base\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn safe_patch_path_rejects_escapes_and_absolute_paths() {
        assert!(is_safe_patch_path("src/main.rs"));
        assert!(is_safe_patch_path("aosp/frameworks/base/Foo.java"));
        assert!(is_safe_patch_path("./weird/but/fine.rs"));
        assert!(!is_safe_patch_path("../outside.rs"), "parent escape");
        assert!(!is_safe_patch_path("a/../../b.rs"), "nested parent escape");
        assert!(!is_safe_patch_path("/etc/passwd"), "absolute unix path");
        assert!(!is_safe_patch_path("C:/Windows/system32"), "windows drive path");
        assert!(!is_safe_patch_path(""));
        assert!(!is_safe_patch_path("."));
    }

    #[test]
    fn ls_tree_entries_parse_mode_and_sha_per_path() {
        let raw = "100644 blob aa11bb22\tsrc/a.rs\0100755 blob cc33dd44\tsrc/b.rs\0garbage-without-tab\0";
        let map = parse_ls_tree_entries(raw);
        assert_eq!(map.get("src/a.rs").map(String::as_str), Some("100644 aa11bb22"));
        assert_eq!(map.get("src/b.rs").map(String::as_str), Some("100755 cc33dd44"));
        assert!(!map.contains_key("garbage-without-tab"), "malformed records are skipped: {map:?}");
    }
    #[test]
    fn multi_repo_rollback_refusal_is_explicit_manual_guidance_without_io() {
        use crate::worktree::multi_repo::candidate::{MultiRepoCandidate, MultiRepoCandidateRepo};
        let repo = |name: &str, commit: &str| MultiRepoCandidateRepo {
            logical_name: name.into(),
            origin_root: PathBuf::from(format!("/tmp/{name}")),
            relative_path: name.into(),
            base_commit: "a".repeat(40),
            commit: commit.into(),
            tree: "b".repeat(40),
            target_branch: "main".into(),
            branch: format!("herdr2/task/dp_x/{name}"),
            changed_files: Vec::new(),
        };
        let candidate = Candidate {
            provider_repos: Default::default(),
            multi_repo: Some(MultiRepoCandidate {
                workspace_root: PathBuf::from("/tmp/ws"),
                session_tag: "t1".into(),
                task_id: "dp_x".into(),
                repos: vec![repo("A1", &"1".repeat(40)), repo("group/A2", &"2".repeat(40))],
            }),
            base_commit: "c".repeat(64),
            snapshot_parent: None,
            commit: "d".repeat(64),
            tree: "e".repeat(64),
            target_branch: "herdr2/multi-repo".into(),
            branch: None,
            changed_files: Vec::new(),
        };
        let pending = refuse_multi_repo_rollback("dp_x", &candidate, false);
        assert_eq!(pending.kind, "invalid_state");
        assert!(pending.message.contains("multi-repository"), "{}", pending.message);
        assert!(pending.hint.contains("Nothing was changed"), "{}", pending.hint);
        assert!(pending.hint.contains("A1") && pending.hint.contains("group/A2"), "{}", pending.hint);
        let landed = refuse_multi_repo_rollback("dp_x", &candidate, true);
        assert_eq!(landed.kind, "invalid_state");
        assert!(landed.message.contains("landed multi-repository"), "{}", landed.message);
        assert!(landed.hint.contains("manual"), "{}", landed.hint);
        assert!(landed.hint.contains(&"1".repeat(40)), "{}", landed.hint);
        assert!(landed.hint.contains("no automatic cross-repository revert"), "{}", landed.hint);
    }
}
