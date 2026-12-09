//! Sub-agent-authored per-dispatch `.patch` artifact management (`h2 pair patch record|export`),
//! `<pair-result>` completion receipt parsing, unified diff file-stat extraction, and Core AI
//! fallbacks for mutation detection and non-JSON reviewer reply salvage.
//!
//! Architectural invariant: Core NEVER fabricates or overwrites `<dispatch_id>.patch` from
//! workspace-wide snapshots — `.patch` is authored exclusively by the sub-agent (scoped to the
//! repositories and files it actually touched).

use super::types::{PairReviewFinding, PairReviewResult};
use crate::checkpoint::CheckpointFileStat;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const PATCH_DIR_NAME: &str = "herdr2-pair-diffs";
const MAX_SAVED_PATCH_BYTES: usize = 2 * 1024 * 1024;
const GIT_EMPTY_TREE_SHA: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Structured completion receipt optionally emitted by a paired sub-agent at the end of its turn:
/// `<pair-result>{"changed":true,"repos":["buildlink:/work/..."],"targets":["a/b.rs"]}</pair-result>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SubResultReceipt {
    pub changed: bool,
    pub repos: Vec<String>,
    pub targets: Vec<String>,
}

pub(crate) fn dispatch_patch_dir() -> PathBuf {
    std::env::temp_dir().join(PATCH_DIR_NAME)
}

pub(crate) fn dispatch_patch_path(dispatch_id: &str) -> PathBuf {
    dispatch_patch_dir().join(format!("{dispatch_id}.patch"))
}

pub(crate) fn dispatch_ledger_path(dispatch_id: &str) -> PathBuf {
    dispatch_patch_dir().join(format!("{dispatch_id}.ledger.tsv"))
}

fn validate_dispatch_id(raw: &str) -> Result<String, String> {
    let clean = raw.trim();
    if clean.is_empty() || clean.contains('/') || clean.contains('\\') || clean.contains("..") {
        return Err(format!("invalid dispatch id `{raw}`"));
    }
    Ok(clean.to_string())
}

/// Ensures `<sys_temp>/herdr2-pair-diffs` exists (0700 on Unix) before a dispatch starts and
/// clears any stale `<id>.patch` or ledger files from a previous run.
pub(crate) fn prepare_dispatch_patch_slot(dispatch_id: &str) -> PathBuf {
    let dir = dispatch_patch_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join(format!("{dispatch_id}.patch"));
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(dispatch_ledger_path(dispatch_id));
    let _ = fs::remove_file(std::env::temp_dir().join(format!("h2-pre-{dispatch_id}.tsv")));
    path
}

fn ensure_dir(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
}

/// Reads a sub-agent-written `.patch` file (bounded to 2 MiB) when it exists and is non-empty.
pub(crate) fn read_patch_file_bounded(path: &Path) -> Option<String> {
    let mut f = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.by_ref().take((MAX_SAVED_PATCH_BYTES + 1) as u64).read_to_end(&mut buf).ok()?;
    if buf.len() > MAX_SAVED_PATCH_BYTES {
        buf.truncate(MAX_SAVED_PATCH_BYTES);
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

/// Writes or appends `patch` to `path` on behalf of the sub-agent's `h2 pair patch export` CLI.
/// Private to this module so Core daemon code never writes `.patch` files on the sub-agent's behalf.
fn write_sub_exported_patch(path: &Path, patch: &str, append: bool) -> Result<Option<String>, String> {
    let trimmed = patch.trim_end();
    if trimmed.trim().is_empty() {
        if !append {
            let _ = fs::remove_file(path);
            return Ok(None);
        }
        return Ok(read_patch_file_bounded(path).map(|_| path.display().to_string()));
    }
    if let Some(parent) = path.parent() {
        ensure_dir(parent).map_err(|e| format!("failed to prepare patch dir: {e}"))?;
    }
    let mut body = String::new();
    if append && let Some(existing) = read_patch_file_bounded(path) {
        body.push_str(existing.trim_end());
        body.push('\n');
    }
    body.push_str(trimmed);
    body.push('\n');
    let tmp = path.with_extension(format!("patch.tmp.{}", std::process::id()));
    fs::write(&tmp, body.as_bytes()).map_err(|e| format!("failed to write patch file: {e}"))?;
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        fs::write(path, body.as_bytes()).map_err(|e| format!("failed to write patch file: {e}"))?;
    }
    Ok(Some(path.display().to_string()))
}

/// Garbage-collects temporary `.patch` and ledger files on history eviction, unbind, or close.
pub(crate) fn delete_dispatch_patch_files(dispatch_ids: &[String]) {
    if dispatch_ids.is_empty() {
        return;
    }
    let dir = dispatch_patch_dir();
    let tmp = std::env::temp_dir();
    for id in dispatch_ids {
        let Ok(clean) = validate_dispatch_id(id) else { continue };
        let _ = fs::remove_file(dir.join(format!("{clean}.patch")));
        let _ = fs::remove_file(dir.join(format!("{clean}-cumulative.patch")));
        let _ = fs::remove_file(dir.join(format!("{clean}.ledger.tsv")));
        let _ = fs::remove_file(tmp.join(format!("h2-pre-{clean}.tsv")));
    }
}

fn git_toplevel(dir: &str) -> Result<String, String> {
    let out = Command::new("git")
        .args(["-C", dir, "rev-parse", "--show-toplevel"])
        .output()
        .map_err(|e| format!("failed to run git in `{dir}`: {e}"))?;
    if !out.status.success() {
        return Err(format!("`{dir}` is not inside a Git repository: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(fs::canonicalize(&root).map(|p| p.display().to_string()).unwrap_or(root))
}

/// Captures a zero-side-effect Git tree SHA (including untracked files) via a temporary
/// `GIT_INDEX_FILE`, leaving `HEAD`, `.git/index`, and hooks completely untouched.
fn snapshot_git_worktree(repo_root: &str) -> Result<String, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let idx_out = Command::new("git")
        .args(["-C", repo_root, "rev-parse", "--git-path", "index"])
        .output()
        .map_err(|e| format!("git rev-parse --git-path failed in `{repo_root}`: {e}"))?;
    if !idx_out.status.success() {
        return Err(format!(
            "git rev-parse --git-path failed in `{repo_root}`: {}",
            String::from_utf8_lossy(&idx_out.stderr).trim()
        ));
    }
    let raw_idx = String::from_utf8_lossy(&idx_out.stdout).trim().to_string();
    let real_idx = {
        let p = Path::new(&raw_idx);
        if p.is_absolute() { p.to_path_buf() } else { Path::new(repo_root).join(p) }
    };
    let dir = dispatch_patch_dir();
    let _ = ensure_dir(&dir);
    let tmp_idx = dir.join(format!(".tmp-idx-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let _ = fs::remove_file(&tmp_idx);
    if real_idx.is_file() {
        let _ = fs::copy(&real_idx, &tmp_idx);
    }
    let add_out = Command::new("git")
        .args(["-C", repo_root, "add", "-A"])
        .env("GIT_INDEX_FILE", &tmp_idx)
        .output();
    let tree_res = match add_out {
        Ok(o) if o.status.success() => Command::new("git")
            .args(["-C", repo_root, "write-tree"])
            .env("GIT_INDEX_FILE", &tmp_idx)
            .output()
            .map_err(|e| format!("git write-tree failed in `{repo_root}`: {e}")),
        Ok(o) => Err(format!("git add -A failed in `{repo_root}`: {}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => Err(format!("git add -A failed in `{repo_root}`: {e}")),
    };
    let _ = fs::remove_file(&tmp_idx);
    let tree_out = tree_res?;
    if !tree_out.status.success() {
        return Err(format!("git write-tree failed in `{repo_root}`: {}", String::from_utf8_lossy(&tree_out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&tree_out.stdout).trim().to_string())
}

fn git_head_tree_or_empty(repo_root: &str) -> String {
    Command::new("git")
        .args(["-C", repo_root, "rev-parse", "--verify", "HEAD^{tree}"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| GIT_EMPTY_TREE_SHA.to_string())
}

fn read_ledger_entries(ledger_path: &Path) -> Vec<(String, String)> {
    let Ok(raw) = fs::read_to_string(ledger_path) else { return Vec::new() };
    let mut entries = Vec::new();
    for line in raw.lines() {
        let Some((repo, sha)) = line.split_once('\t') else { continue };
        let r = repo.trim();
        let s = sha.trim();
        if !r.is_empty() && !s.is_empty() && !entries.iter().any(|(er, _)| er == r) {
            entries.push((r.to_string(), s.to_string()));
        }
    }
    entries
}

/// `h2 pair patch record --id <dispatch_id> [REPO_DIRS...]`: idempotently snapshots each repo's
/// pre-edit working tree into `<dispatch_id>.ledger.tsv` so prior uncommitted dirty edits are
/// excluded and mid-task newly discovered repos can be added safely.
pub(crate) fn cli_patch_record(dispatch_id: &str, repos: &[String]) -> Result<Value, String> {
    let id = validate_dispatch_id(dispatch_id)?;
    let ledger = dispatch_ledger_path(&id);
    if let Some(parent) = ledger.parent() {
        ensure_dir(parent).map_err(|e| format!("failed to prepare ledger dir: {e}"))?;
    }
    let mut entries = read_ledger_entries(&ledger);
    let targets: Vec<String> =
        if repos.is_empty() { vec![".".into()] } else { repos.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect() };
    let mut recorded = Vec::new();
    let mut skipped = Vec::new();
    for dir in targets {
        let root = git_toplevel(&dir)?;
        if entries.iter().any(|(r, _)| r == &root) {
            skipped.push(root);
            continue;
        }
        let tree = snapshot_git_worktree(&root)?;
        entries.push((root.clone(), tree));
        recorded.push(root);
    }
    let serialized: String = entries.iter().map(|(r, t)| format!("{r}\t{t}\n")).collect();
    fs::write(&ledger, serialized.as_bytes()).map_err(|e| format!("failed to write ledger: {e}"))?;
    Ok(json!({
        "dispatchId": id,
        "ledgerFile": ledger.display().to_string(),
        "recorded": recorded,
        "skippedExisting": skipped,
    }))
}

/// `h2 pair patch export --id <dispatch_id> [--repo <DIR>...] [--files <PATHS...>] [--append]`:
/// exports the sub-agent's incremental unified diff across 1..N Git repos (optionally scoped to the
/// exact `--files` the sub-agent modified so concurrent human/build edits are excluded) into
/// `<sys_temp>/herdr2-pair-diffs/<dispatch_id>.patch`.
pub(crate) fn cli_patch_export(
    dispatch_id: &str,
    repos: &[String],
    files: &[String],
    append: bool,
    keep_ledger: bool,
) -> Result<Value, String> {
    let id = validate_dispatch_id(dispatch_id)?;
    let ledger = dispatch_ledger_path(&id);
    let mut entries = read_ledger_entries(&ledger);
    let mut used_head_fallback = false;
    for dir in repos.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let root = git_toplevel(dir)?;
        if !entries.iter().any(|(r, _)| r == &root) {
            entries.push((root.clone(), git_head_tree_or_empty(&root)));
            used_head_fallback = true;
        }
    }
    if entries.is_empty() {
        let root = git_toplevel(".")?;
        entries.push((root.clone(), git_head_tree_or_empty(&root)));
        used_head_fallback = true;
    }

    let requested_files: Vec<String> = files
        .iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cwd_canon = fs::canonicalize(&cwd).unwrap_or_else(|_| cwd.clone());
    let cwd_toplevel = git_toplevel(".").ok();
    let use_repo_prefix =
        entries.len() > 1 || entries.iter().any(|(root, _)| Some(root.as_str()) != cwd_toplevel.as_deref());
    let labels = compute_unique_repo_labels(&entries);

    let mut combined = String::new();
    let mut exported_repos = Vec::new();
    for ((root, pre_tree), label) in entries.iter().zip(labels.iter()) {
        let Some(scoped_paths) = map_files_for_repo(root, label, &cwd_canon, &requested_files, entries.len() == 1)
        else {
            continue;
        };
        let post_tree = snapshot_git_worktree(root)?;
        if &post_tree == pre_tree {
            continue;
        }
        let mut cmd = Command::new("git");
        cmd.args(["-C", root, "diff"]);
        if use_repo_prefix {
            cmd.arg(format!("--src-prefix=a/{label}/"));
            cmd.arg(format!("--dst-prefix=b/{label}/"));
        }
        cmd.arg(pre_tree).arg(&post_tree);
        if !scoped_paths.is_empty() {
            cmd.arg("--");
            for sp in &scoped_paths {
                cmd.arg(sp);
            }
        }
        let out = cmd.output().map_err(|e| format!("git diff failed in `{root}`: {e}"))?;
        if !out.status.success() {
            return Err(format!("git diff failed in `{root}`: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let chunk = String::from_utf8_lossy(&out.stdout);
        if !chunk.trim().is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&chunk);
            exported_repos.push(root.clone());
        }
    }

    let patch_path = dispatch_patch_path(&id);
    let written = write_sub_exported_patch(&patch_path, &combined, append)?;
    if !keep_ledger {
        let _ = fs::remove_file(&ledger);
    }
    let final_body = read_patch_file_bounded(&patch_path).unwrap_or_default();
    let stats = parse_unified_diff_stats(&final_body);
    let touched: Vec<String> = stats.into_iter().map(|s| s.path).collect();
    Ok(json!({
        "dispatchId": id,
        "patchFile": written,
        "bytes": final_body.len(),
        "repos": exported_repos,
        "files": touched,
        "usedHeadFallback": used_head_fallback,
    }))
}

fn compute_unique_repo_labels(entries: &[(String, String)]) -> Vec<String> {
    let bases: Vec<String> = entries
        .iter()
        .map(|(r, _)| {
            Path::new(r)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("repo")
                .to_string()
        })
        .collect();
    entries
        .iter()
        .zip(bases.iter())
        .map(|((r, _), b)| {
            if bases.iter().filter(|x| *x == b).count() > 1
                && let Some(parent) = Path::new(r).parent().and_then(|p| p.file_name()).and_then(|n| n.to_str())
                && !parent.is_empty()
            {
                format!("{parent}/{b}")
            } else {
                b.clone()
            }
        })
        .collect()
}

fn map_files_for_repo(
    repo_root: &str,
    repo_label: &str,
    cwd_canon: &Path,
    requested_files: &[String],
    single_repo: bool,
) -> Option<Vec<String>> {
    if requested_files.is_empty() {
        return Some(Vec::new());
    }
    let root_path = Path::new(repo_root);
    let label_prefix = format!("{repo_label}/");
    let mut matched = Vec::new();
    for raw in requested_files {
        let clean = raw.trim().trim_start_matches("./");
        if clean.is_empty() {
            continue;
        }
        let p = Path::new(clean);
        let rel_opt = if p.is_absolute() {
            p.strip_prefix(root_path).ok().map(|r| r.to_string_lossy().replace('\\', "/"))
        } else if let Ok(stripped) = cwd_canon.join(p).strip_prefix(root_path) {
            Some(stripped.to_string_lossy().replace('\\', "/"))
        } else if let Some(after_label) = clean.strip_prefix(&label_prefix) {
            Some(after_label.to_string())
        } else if single_repo || root_path.join(p).exists() {
            Some(clean.replace('\\', "/"))
        } else {
            None
        };
        if let Some(rel) = rel_opt {
            let norm = rel.trim_matches('/').to_string();
            if !norm.is_empty() && !matched.contains(&norm) {
                matched.push(norm);
            }
        }
    }
    if matched.is_empty() { None } else { Some(matched) }
}

/// Partition sub-agent-authored patch file stats into `(local_cwd_files, external_files)` and
/// identify any local checkpoint changes outside the sub-agent's `.patch` (for a low-priority
/// supervisor note without polluting `.patch`).
pub(crate) fn reconcile_sub_patch_with_supervisor(
    cwd: &str,
    patch_stats: Vec<CheckpointFileStat>,
    supervisor_local_files: &[CheckpointFileStat],
) -> (Vec<CheckpointFileStat>, Vec<String>, Vec<String>) {
    let cwd_path = Path::new(cwd);
    let mut local_files = Vec::new();
    let mut external_files = Vec::new();
    for stat in patch_stats {
        let in_local_cwd = supervisor_local_files.iter().any(|lf| lf.path == stat.path)
            || cwd_path.join(&stat.path).exists();
        if in_local_cwd {
            local_files.push(stat);
        } else {
            if !external_files.contains(&stat.path) {
                external_files.push(stat.path);
            }
        }
    }
    let unreported: Vec<String> = supervisor_local_files
        .iter()
        .filter(|lf| {
            !local_files.iter().any(|pf| pf.path == lf.path)
                && !external_files.iter().any(|ef| ef == &lf.path || ef.ends_with(&format!("/{}", lf.path)))
        })
        .map(|lf| lf.path.clone())
        .collect();
    (local_files, external_files, unreported)
}

/// Short 1-shot follow-up prompt sent to the sub-agent when code modifications were detected or
/// reported, a reviewer is active, and the sub-agent forgot to export `<dispatch_id>.patch`.
pub(crate) fn build_missing_patch_nudge_prompt(dispatch_id: &str, patch_path: &Path) -> String {
    format!(
        "[Pair Dispatch {id} · Patch Missing]\n\
         You modified files for this task, but `{patch}` was not generated (Core never generates `.patch` on your behalf).\n\
         Export ONLY the unified diff of the files YOU modified in this round into `{patch}` right now:\n\
         - Local/mounted Git repo(s): `h2 pair patch export --id {id} --files '<comma-separated files you edited>'`\n\
         - Remote Git repo(s) without `h2`: export your `git diff <pre> <post> -- <files>` output into local `{patch}`.\n\
         Do NOT re-run full test suites; reply in 1 line once `{patch}` is written.",
        id = dispatch_id,
        patch = patch_path.display(),
    )
}

/// Parses file paths and `+added / -deleted` line counts from standard `git diff` or `diff -u` patches
/// (including multi-repo `--src-prefix=a/<repo>/ --dst-prefix=b/<repo>/` patches).
pub(crate) fn parse_unified_diff_stats(patch: &str) -> Vec<CheckpointFileStat> {
    let mut ordered_paths: Vec<String> = Vec::new();
    let mut by_path: BTreeMap<String, CheckpointFileStat> = BTreeMap::new();
    let mut cur_path: Option<String> = None;
    let mut cur_status: Option<&'static str> = None;
    let mut cur_binary = false;
    let mut cur_added: u64 = 0;
    let mut cur_deleted: u64 = 0;
    let mut in_hunk = false;

    let flush = |cur_path: &mut Option<String>,
                 cur_status: &mut Option<&'static str>,
                 cur_binary: &mut bool,
                 cur_added: &mut u64,
                 cur_deleted: &mut u64,
                 ordered: &mut Vec<String>,
                 map: &mut BTreeMap<String, CheckpointFileStat>| {
        if let Some(p) = cur_path.take()
            && !p.is_empty()
        {
            if let Some(existing) = map.get_mut(&p) {
                existing.added = existing.added.saturating_add(*cur_added);
                existing.deleted = existing.deleted.saturating_add(*cur_deleted);
                existing.binary |= *cur_binary;
            } else {
                ordered.push(p.clone());
                map.insert(
                    p.clone(),
                    CheckpointFileStat {
                        path: p,
                        status: Some(cur_status.unwrap_or("M").to_string()),
                        added: *cur_added,
                        deleted: *cur_deleted,
                        binary: *cur_binary,
                    },
                );
            }
        }
        *cur_status = None;
        *cur_binary = false;
        *cur_added = 0;
        *cur_deleted = 0;
    };

    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(
                &mut cur_path,
                &mut cur_status,
                &mut cur_binary,
                &mut cur_added,
                &mut cur_deleted,
                &mut ordered_paths,
                &mut by_path,
            );
            in_hunk = false;
            cur_path = parse_git_diff_header_path(rest);
            continue;
        }
        if !in_hunk && line.starts_with("--- ") {
            let old_p = clean_diff_header_side(line.trim_start_matches("--- "));
            if old_p == "/dev/null" {
                cur_status = Some("A");
            } else if cur_path.is_none() {
                cur_path = Some(strip_ab_prefix(&old_p));
            }
            continue;
        }
        if !in_hunk && line.starts_with("+++ ") {
            let new_p = clean_diff_header_side(line.trim_start_matches("+++ "));
            if new_p == "/dev/null" {
                cur_status = Some("D");
            } else {
                cur_path = Some(strip_ab_prefix(&new_p));
            }
            continue;
        }
        if !in_hunk {
            if line.starts_with("new file mode ") {
                cur_status = Some("A");
            } else if line.starts_with("deleted file mode ") {
                cur_status = Some("D");
            } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                cur_binary = true;
            } else if line.starts_with("@@ ") {
                if cur_path.is_some() {
                    in_hunk = true;
                }
            }
            continue;
        }
        if line.starts_with("@@ ") {
            continue;
        }
        if line.starts_with("--- ") && !in_hunk {
            continue;
        }
        // Plain `diff -u` without `diff --git` starts the next file with `--- <path>` outside or after a hunk.
        if let Some(rest) = line.strip_prefix("diff -u ") {
            flush(
                &mut cur_path,
                &mut cur_status,
                &mut cur_binary,
                &mut cur_added,
                &mut cur_deleted,
                &mut ordered_paths,
                &mut by_path,
            );
            in_hunk = false;
            cur_path = rest.split_whitespace().last().map(strip_ab_prefix);
            continue;
        }
        if line.starts_with('+') && !line.starts_with("+++ ") {
            cur_added += 1;
        } else if line.starts_with('-') && !line.starts_with("--- ") {
            cur_deleted += 1;
        }
    }
    flush(
        &mut cur_path,
        &mut cur_status,
        &mut cur_binary,
        &mut cur_added,
        &mut cur_deleted,
        &mut ordered_paths,
        &mut by_path,
    );
    ordered_paths.into_iter().filter_map(|p| by_path.remove(&p)).collect()
}

fn parse_git_diff_header_path(rest: &str) -> Option<String> {
    if let Some((_, b_side)) = rest.rsplit_once(" b/") {
        let p = b_side.trim().trim_matches('"');
        if !p.is_empty() {
            return Some(p.to_string());
        }
    }
    let last = rest.split_whitespace().last()?.trim_matches('"');
    let stripped = strip_ab_prefix(last);
    (!stripped.is_empty()).then_some(stripped)
}

fn clean_diff_header_side(raw: &str) -> String {
    let before_tab = raw.split('\t').next().unwrap_or(raw).trim().trim_matches('"');
    before_tab.to_string()
}

fn strip_ab_prefix(p: &str) -> String {
    p.strip_prefix("b/")
        .or_else(|| p.strip_prefix("a/"))
        .unwrap_or(p)
        .trim_start_matches("./")
        .to_string()
}

/// Extracts the trailing standalone `<pair-result>{...}</pair-result>` line (if present) and
/// strips it from the human-facing reply text. Ignores inline/quoted mentions in prose or echoed
/// prompt instructions.
pub(crate) fn extract_and_strip_sub_receipt(raw_reply: &str) -> (String, Option<SubResultReceipt>) {
    const OPEN: &str = "<pair-result>";
    const CLOSE: &str = "</pair-result>";
    let mut search_end = raw_reply.len();
    while let Some(start) = raw_reply[..search_end].rfind(OPEN) {
        let line_start = raw_reply[..start].rfind('\n').map_or(0, |i| i + 1);
        let standalone_line = raw_reply[line_start..start].chars().all(|c| c == ' ' || c == '\t');
        let after_open = start + OPEN.len();
        if standalone_line && let Some(rel_end) = raw_reply[after_open..].find(CLOSE) {
            let end = after_open + rel_end;
            let payload = raw_reply[after_open..end].trim();
            if let Some(receipt) = parse_receipt_json(payload) {
                let mut cleaned = String::with_capacity(raw_reply.len());
                cleaned.push_str(&raw_reply[..line_start]);
                let after_close = end + CLOSE.len();
                let tail = raw_reply[after_close..].strip_prefix('\r').unwrap_or(&raw_reply[after_close..]);
                let tail = tail.strip_prefix('\n').unwrap_or(tail);
                cleaned.push_str(tail);
                return (cleaned.trim().to_string(), Some(receipt));
            }
        }
        search_end = start;
    }
    (raw_reply.trim().to_string(), None)
}

fn parse_receipt_json(raw: &str) -> Option<SubResultReceipt> {
    let obj = crate::ai::client::extract_json_object(raw)?;
    let repos = collect_string_list(&obj, &["repos", "remote", "remotes"]);
    let targets = collect_string_list(&obj, &["targets", "files", "changedFiles", "changed_files"]);
    let changed = obj
        .get("changed")
        .or_else(|| obj.get("modified"))
        .and_then(Value::as_bool)
        .unwrap_or_else(|| !targets.is_empty());
    Some(SubResultReceipt { changed, repos, targets })
}

fn collect_string_list(obj: &Value, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for k in keys {
        match obj.get(*k) {
            Some(Value::Array(arr)) => {
                for item in arr.iter().filter_map(Value::as_str) {
                    let t = item.trim();
                    if !t.is_empty() && !out.iter().any(|e| e == t) && out.len() < 32 {
                        out.push(t.to_string());
                    }
                }
            }
            Some(Value::String(s)) => {
                let t = s.trim();
                if !t.is_empty() && !out.iter().any(|e| e == t) && out.len() < 32 {
                    out.push(t.to_string());
                }
            }
            _ => {}
        }
    }
    out
}

/// Core AI Nano-tier fallback used ONLY when local git diff is empty, no `.patch` file was saved,
/// and the sub-agent omitted `<pair-result>`. Determines from `task + sub_reply` alone whether
/// code/files were actually modified (agent- and MCP-agnostic).
pub(crate) async fn detect_unreported_mutation_ai(
    ai: &crate::ai::AiRuntime,
    task: &str,
    sub_reply: &str,
) -> Option<(SubResultReceipt, f64)> {
    if !ai.is_configured() || ai.is_circuit_open() || sub_reply.trim().is_empty() {
        return None;
    }
    let lang = ai.preferred_prompt_lang();
    let user_prompt = crate::ai::prompts::format_op_user_message(
        "pair_mutation_detect",
        lang,
        &json!({
            "task": task.trim().chars().take(1200).collect::<String>(),
            "reply": sub_reply.trim().chars().take(2400).collect::<String>(),
        }),
    );
    let req = crate::ai::AiCompleteRequest {
        op: "pair_mutation_detect".into(),
        tier: crate::ai::AiTaskTier::Nano,
        mode: crate::ai::AiConversationMode::StatelessSharedPrefix,
        user_prompt,
        max_tokens: 220,
        timeout: Duration::from_secs(3),
        ..Default::default()
    };
    let resp = ai.complete(req).await.ok()?;
    let parsed = crate::ai::client::extract_json_object(&resp.content)?;
    let confidence = parsed.get("confidence").and_then(Value::as_f64).unwrap_or(0.0);
    let receipt = parse_receipt_json(&parsed.to_string())?;
    Some((receipt, confidence))
}

/// Core AI Nano-tier fallback used ONLY when deterministic `parse_review_reply` failed (`verdict == "error"`)
/// on a non-empty reviewer reply, preventing genuine bug findings in free-form prose from being swallowed.
pub(crate) async fn salvage_review_reply_ai(
    ai: &crate::ai::AiRuntime,
    raw_reply: &str,
) -> Option<PairReviewResult> {
    if !ai.is_configured() || ai.is_circuit_open() || raw_reply.trim().is_empty() {
        return None;
    }
    let lang = ai.preferred_prompt_lang();
    let user_prompt = crate::ai::prompts::format_op_user_message(
        "pair_review_parse",
        lang,
        &json!({ "reply": raw_reply.trim().chars().take(4000).collect::<String>() }),
    );
    let req = crate::ai::AiCompleteRequest {
        op: "pair_review_parse".into(),
        tier: crate::ai::AiTaskTier::Nano,
        mode: crate::ai::AiConversationMode::StatelessSharedPrefix,
        user_prompt,
        max_tokens: 400,
        timeout: Duration::from_secs(4),
        ..Default::default()
    };
    let resp = ai.complete(req).await.ok()?;
    let obj = crate::ai::client::extract_json_object(&resp.content)?;
    let verdict = match obj.get("verdict").and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("approved" | "approve" | "pass" | "ok") => "approved".to_string(),
        Some("changes_requested" | "request_changes" | "rejected" | "reject") => "changes_requested".to_string(),
        _ => return None,
    };
    let summary = obj
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let mut findings = Vec::new();
    if let Some(arr) = obj.get("findings").and_then(Value::as_array) {
        for f in arr.iter().take(16) {
            let Some(msg) = f.get("message").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let sev = f
                .get("severity")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| matches!(s.as_str(), "blocker" | "major" | "minor"))
                .unwrap_or_else(|| "major".into());
            findings.push(PairReviewFinding {
                severity: sev,
                file: f.get("file").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
                line: f.get("line").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()),
                message: msg.to_string(),
            });
        }
    }
    let (rr, _) = super::prompts::truncate_utf8(raw_reply.trim(), 8 * 1024);
    Some(PairReviewResult {
        reviewer_addr: String::new(),
        verdict,
        round: 0,
        max_rounds: 0,
        handoff_to_main: false,
        summary,
        findings,
        raw_reply: rr,
        usage: None,
        duration_ms: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_repo_unified_diff_stats_without_colliding_same_filenames() {
        let patch = "\
diff --git a/system/frameworks/base/Common.java b/system/frameworks/base/Common.java
index 2acb597..5798d6c 100644
--- a/system/frameworks/base/Common.java
+++ b/system/frameworks/base/Common.java
@@ -1,2 +1,3 @@
 // base
-old_line
+new_line_1
+new_line_2
diff --git a/vendor/TranSystemServer/Common.java b/vendor/TranSystemServer/Common.java
index 165d72b..494eee4 100644
--- a/vendor/TranSystemServer/Common.java
+++ b/vendor/TranSystemServer/Common.java
@@ -1 +1,2 @@
 // vendor
+added
diff --git a/vendor/TranSystemServer/NewHelper.java b/vendor/TranSystemServer/NewHelper.java
new file mode 100644
index 0000000..e0e850d
--- /dev/null
+++ b/vendor/TranSystemServer/NewHelper.java
@@ -0,0 +1 @@
+class NewHelper {}
";
        let stats = parse_unified_diff_stats(patch);
        assert_eq!(stats.len(), 3);
        assert_eq!(stats[0].path, "system/frameworks/base/Common.java");
        assert_eq!(stats[0].added, 2);
        assert_eq!(stats[0].deleted, 1);
        assert_eq!(stats[0].status.as_deref(), Some("M"));
        assert_eq!(stats[1].path, "vendor/TranSystemServer/Common.java");
        assert_eq!(stats[1].added, 1);
        assert_eq!(stats[1].deleted, 0);
        assert_eq!(stats[2].path, "vendor/TranSystemServer/NewHelper.java");
        assert_eq!(stats[2].added, 1);
        assert_eq!(stats[2].status.as_deref(), Some("A"));
    }

    #[test]
    fn extracts_and_strips_multi_repo_pair_result_receipt() {
        let raw = "Updated 2 remote repos.\n\n<pair-result>{\"changed\":true,\"repos\":[\"buildlink:/work/aosp/frameworks/base\",\"buildlink:/work/aosp/vendor/TranGame\"],\"targets\":[\"frameworks/base/Foo.java\",\"vendor/TranGame/Bar.cpp\"]}</pair-result>\n";
        let (clean, rec) = extract_and_strip_sub_receipt(raw);
        assert_eq!(clean, "Updated 2 remote repos.");
        let rec = rec.expect("receipt parsed");
        assert!(rec.changed);
        assert_eq!(rec.repos.len(), 2);
        assert_eq!(rec.targets, vec!["frameworks/base/Foo.java", "vendor/TranGame/Bar.cpp"]);

        let unchanged = "Checked everything; no edits required.\n<pair-result>{\"changed\":false,\"targets\":[]}</pair-result>";
        let (clean2, rec2) = extract_and_strip_sub_receipt(unchanged);
        assert_eq!(clean2, "Checked everything; no edits required.");
        assert!(!rec2.unwrap().changed);

        // Quoted or echoed instruction lines after a real standalone receipt must not shadow it.
        let with_echo = "<pair-result>{\"changed\":true,\"repos\":[\"r1\"],\"targets\":[\"r1/a.c\"]}</pair-result>\necho: instruction `<pair-result>{\"changed\":true|false}</pair-result>`\n";
        let (clean3, rec3) = extract_and_strip_sub_receipt(with_echo);
        assert!(clean3.starts_with("echo: instruction"));
        assert_eq!(rec3.unwrap().repos, vec!["r1"]);
    }

    #[test]
    fn patch_record_and_scoped_export_exclude_prior_dirty_and_concurrent_edits() {
        let tmp = std::env::temp_dir().join(format!("h2-patch-cli-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&tmp)
                .env("GIT_AUTHOR_NAME", "T")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "T")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(out.status.success());
        };
        run_git(&["init"]);
        fs::write(tmp.join("target.rs"), "fn base() {}\n").unwrap();
        fs::write(tmp.join("concurrent.rs"), "fn human() {}\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "init"]);
        // Dirty edit from an earlier uncommitted round: must NOT leak into this round's patch.
        fs::write(tmp.join("target.rs"), "fn base() {}\n// dirty-round-0\n").unwrap();

        let id = format!("dp_unit_{}", std::process::id());
        let p = prepare_dispatch_patch_slot(&id);
        assert!(!p.exists());
        let root_str = tmp.display().to_string();
        let rec = cli_patch_record(&id, std::slice::from_ref(&root_str)).expect("record");
        assert_eq!(rec["recorded"].as_array().map(Vec::len), Some(1));
        // Second record call on same repo is idempotent even after editing.
        fs::write(tmp.join("target.rs"), "fn base() {}\n// dirty-round-0\nfn sub_added() {}\n").unwrap();
        fs::write(tmp.join("new_sub.rs"), "pub struct SubNew;\n").unwrap();
        // Concurrent human edit in the same workspace: must NOT appear when sub exports `--files`.
        fs::write(tmp.join("concurrent.rs"), "fn human() { /* concurrent */ }\n").unwrap();
        let rec_again = cli_patch_record(&id, std::slice::from_ref(&root_str)).expect("idempotent record");
        assert_eq!(rec_again["skippedExisting"].as_array().map(Vec::len), Some(1));

        let exp = cli_patch_export(
            &id,
            std::slice::from_ref(&root_str),
            &[format!("{root_str}/target.rs"), format!("{root_str}/new_sub.rs")],
            false,
            false,
        )
        .expect("export");
        assert!(exp["patchFile"].is_string());
        let loaded = read_patch_file_bounded(&p).expect("loaded");
        assert!(loaded.contains("+fn sub_added() {}") && loaded.contains("+pub struct SubNew;"), "{loaded}");
        assert!(!loaded.contains("+dirty-round-0") && !loaded.contains("+// dirty-round-0"), "{loaded}");
        assert!(!loaded.contains("concurrent"), "concurrent human edit must be excluded: {loaded}");

        delete_dispatch_patch_files(&[id]);
        let _ = fs::remove_dir_all(&tmp);
        assert!(!p.exists());
    }
}
