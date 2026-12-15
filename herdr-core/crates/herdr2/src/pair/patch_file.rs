//! Sub-agent-authored per-dispatch `.patch` artifact management (`h2 pair patch record|export`),
//! `<pair-result>` completion receipt parsing, unified diff file-stat extraction, and Core AI
//! fallbacks for mutation detection and non-JSON reviewer reply salvage.
//!
//! Architectural invariant: Core NEVER fabricates or overwrites `<dispatch_id>.patch` from
//! workspace-wide snapshots — `.patch` is authored exclusively by the sub-agent (scoped to the
//! repositories and files it actually touched).

pub(crate) use super::diff_parse::parse_unified_diff_stats;
use super::evidence::{self, Batch};
use super::types::{PairReviewFinding, PairReviewResult};
use crate::checkpoint::CheckpointFileStat;
use serde_json::{Value, json};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const PATCH_DIR_NAME: &str = "herdr2-pair-diffs";
pub(crate) const MAX_SAVED_PATCH_BYTES: usize = 2 * 1024 * 1024;
const GIT_EMPTY_TREE_SHA: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Structured completion receipt optionally emitted by a paired sub-agent at the end of its turn:
/// `<pair-result>{"changed":true,"repos":["buildlink:/work/..."],"targets":["a/b.rs"]}</pair-result>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SubResultReceipt {
    pub changed: bool,
    pub repos: Vec<String>,
    pub targets: Vec<String>,
    pub worker_check: Option<super::types::PairWorkerCheck>,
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

/// Ensures `<sys_temp>/herdr2-pair-diffs` exists (0700 on Unix, owned by current UID, non-symlink)
/// before a dispatch starts and clears any stale `<id>.patch`, external attachments, or ledger files.
pub(crate) fn prepare_dispatch_patch_slot(dispatch_id: &str) -> PathBuf {
    let dir = dispatch_patch_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join(format!("{dispatch_id}.patch"));
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(dispatch_ledger_path(dispatch_id));
    super::evidence::cleanup(dispatch_id);
    let _ = fs::remove_file(std::env::temp_dir().join(format!("h2-pre-{dispatch_id}.tsv")));
    let _ = fs::remove_file(Path::new("/tmp").join(format!("h2-pre-{dispatch_id}.tsv")));
    path
}

fn ensure_dir(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("patch directory {} must be a real directory, not a symlink or file", dir.display()),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                let euid = unsafe { libc::geteuid() };
                if meta.uid() != euid {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("patch directory {} is not owned by uid {euid}", dir.display()),
                    ));
                }
                if (meta.mode() & 0o077) != 0 {
                    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(dir)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Truncates raw patch bytes to at most `max_bytes` on a UTF-8 and line boundary.
/// Returns `(decoded_text, truncated)`.
pub(crate) fn truncate_patch_bytes_safely(raw: &[u8], max_bytes: usize) -> (String, bool) {
    if raw.len() <= max_bytes {
        return (String::from_utf8_lossy(raw).into_owned(), false);
    }
    let mut buf = raw[..max_bytes].to_vec();
    let mut lead = buf.len();
    let floor = buf.len().saturating_sub(4);
    while lead > floor && (buf[lead - 1] & 0xC0) == 0x80 {
        lead -= 1;
    }
    if lead > floor && buf[lead - 1] >= 0xC0 && std::str::from_utf8(&buf[lead - 1..]).is_err() {
        buf.truncate(lead - 1);
    }
    if let Some(pos) = buf.iter().rposition(|&b| b == b'\n')
        && pos > 0
    {
        buf.truncate(pos + 1);
    }
    (String::from_utf8_lossy(&buf).into_owned(), true)
}

/// Reads a sub-agent-written `.patch` file (bounded to 2 MiB) when it exists and is non-empty,
/// returning `(content, truncated)`.
pub(crate) fn read_patch_file_bounded_with_status(path: &Path) -> Option<(String, bool)> {
    let mut f = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.by_ref().take((MAX_SAVED_PATCH_BYTES + 1) as u64).read_to_end(&mut buf).ok()?;
    let (text, truncated) = truncate_patch_bytes_safely(&buf, MAX_SAVED_PATCH_BYTES);
    (!text.trim().is_empty()).then_some((text, truncated))
}

/// Reads a sub-agent-written `.patch` file (bounded to 2 MiB) when it exists and is non-empty.
pub(crate) fn read_patch_file_bounded(path: &Path) -> Option<String> {
    read_patch_file_bounded_with_status(path).map(|(text, _)| text)
}

fn read_raw_patch_prefix(path: &Path, limit: usize) -> Option<String> {
    let mut f = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.by_ref().take(limit as u64).read_to_end(&mut buf).ok()?;
    let s = String::from_utf8_lossy(&buf).into_owned();
    (!s.trim().is_empty()).then_some(s)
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
    if append
        && path.is_file()
        && let Some(existing) = read_raw_patch_prefix(path, MAX_SAVED_PATCH_BYTES + 8)
    {
        body.push_str(existing.trim_end());
        body.push('\n');
    }
    body.push_str(trimmed);
    body.push('\n');
    let (capped, _) = cap_patch_bytes_for_disk(body.as_bytes(), MAX_SAVED_PATCH_BYTES);
    let tmp = path.with_extension(format!("patch.tmp.{}", std::process::id()));
    fs::write(&tmp, capped.as_bytes()).map_err(|e| format!("failed to write patch file: {e}"))?;
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        fs::write(path, capped.as_bytes()).map_err(|e| format!("failed to write patch file: {e}"))?;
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
        evidence::cleanup(&clean);
        let _ = fs::remove_file(dir.join(format!("{clean}.patch")));
        let _ = fs::remove_file(dir.join(format!("{clean}-cumulative.patch")));
        let _ = fs::remove_file(dir.join(format!("{clean}.ledger.tsv")));
        let _ = fs::remove_file(tmp.join(format!("h2-pre-{clean}.tsv")));
        let _ = fs::remove_file(Path::new("/tmp").join(format!("h2-pre-{clean}.tsv")));
    }
}

fn git_toplevel(dir: &str) -> Result<String, String> {
    let out = crate::platform::bg_command("git")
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
    let idx_out = crate::platform::bg_command("git")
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
    let add_out = crate::platform::bg_command("git")
        .args(["-C", repo_root, "add", "-A"])
        .env("GIT_INDEX_FILE", &tmp_idx)
        .output();
    let tree_res = match add_out {
        Ok(o) if o.status.success() => crate::platform::bg_command("git")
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
        return Err(format!(
            "git write-tree failed in `{repo_root}`: {}",
            String::from_utf8_lossy(&tree_out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&tree_out.stdout).trim().to_string())
}

fn git_head_tree_or_empty(repo_root: &str) -> String {
    crate::platform::bg_command("git")
        .args(["-C", repo_root, "rev-parse", "--verify", "HEAD^{tree}"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| GIT_EMPTY_TREE_SHA.to_string())
}

#[derive(Clone, Debug)]
struct LedgerRepoEntry {
    root: String,
    pre_tree: String,
    alias: Option<String>,
}

/// Canonicalizes `path` if it exists; otherwise canonicalizes its nearest existing ancestor and
/// re-appends the remaining suffix components so intermediate symlinks (like `<harness>/aosp -> <AOSP_ROOT>`)
/// resolve accurately even for deleted or not-yet-created files.
pub(crate) fn canonicalize_with_missing_tail(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let mut missing = Vec::new();
    let mut cur = path;
    while let Some(name) = cur.file_name() {
        missing.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent;
        if let Ok(mut canon) = fs::canonicalize(cur) {
            for comp in missing.into_iter().rev() {
                canon.push(comp);
            }
            return canon;
        }
    }
    path.to_path_buf()
}

fn clean_relative_alias(raw: &str) -> Option<String> {
    let norm = raw.trim().replace('\\', "/");
    let trimmed = norm.trim_start_matches("./").trim_matches('/');
    if trimmed.is_empty() || trimmed == "." || trimmed.starts_with('/') || trimmed.split('/').any(|p| p == "..") {
        return None;
    }
    if trimmed.as_bytes().get(1) == Some(&b':') && trimmed.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    Some(trimmed.to_string())
}

fn read_ledger_entries(ledger_path: &Path) -> Vec<LedgerRepoEntry> {
    let Ok(raw) = fs::read_to_string(ledger_path) else { return Vec::new() };
    let mut entries: Vec<LedgerRepoEntry> = Vec::new();
    for line in raw.lines() {
        let mut cols = line.split('\t');
        let Some(repo) = cols.next().map(str::trim) else { continue };
        let Some(sha) = cols.next().map(str::trim) else { continue };
        let alias = cols.next().and_then(clean_relative_alias);
        if !repo.is_empty() && !sha.is_empty() && !entries.iter().any(|e| e.root == repo) {
            entries.push(LedgerRepoEntry { root: repo.to_string(), pre_tree: sha.to_string(), alias });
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
    let targets: Vec<String> = if repos.is_empty() {
        vec![".".into()]
    } else {
        repos.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
    };
    let mut recorded = Vec::new();
    let mut skipped = Vec::new();
    for dir in targets {
        let root = git_toplevel(&dir)?;
        let alias = clean_relative_alias(&dir);
        if let Some(existing) = entries.iter_mut().find(|e| e.root == root) {
            if existing.alias.is_none() && alias.is_some() {
                existing.alias = alias;
            }
            skipped.push(root);
            continue;
        }
        let tree = snapshot_git_worktree(&root)?;
        entries.push(LedgerRepoEntry { root: root.clone(), pre_tree: tree, alias });
        recorded.push(root);
    }
    let serialized: String = entries
        .iter()
        .map(|e| match e.alias.as_deref() {
            Some(a) => format!("{}\t{}\t{a}\n", e.root, e.pre_tree),
            None => format!("{}\t{}\n", e.root, e.pre_tree),
        })
        .collect();
    fs::write(&ledger, serialized.as_bytes()).map_err(|e| format!("failed to write ledger: {e}"))?;
    Ok(json!({
        "dispatchId": id,
        "ledgerFile": ledger.display().to_string(),
        "recorded": recorded,
        "skippedExisting": skipped,
    }))
}

/// Preserves at least `max_bytes + 1` UTF-8 bytes when `raw` exceeds `max_bytes` so subsequent
/// bounded reads (`read_patch_file_bounded_with_status`) consistently detect truncation on disk.
pub(crate) fn cap_patch_bytes_for_disk(raw: &[u8], max_bytes: usize) -> (String, bool) {
    if raw.len() <= max_bytes {
        return (String::from_utf8_lossy(raw).into_owned(), false);
    }
    let mut end = (max_bytes + 1).min(raw.len());
    while end < raw.len() && (raw[end] & 0xC0) == 0x80 {
        end += 1;
    }
    (String::from_utf8_lossy(&raw[..end]).into_owned(), true)
}

fn export_raw_patch_bytes(
    dispatch_id: &str,
    raw_bytes: &[u8],
    append: bool,
    source_field: &str,
    repo: Option<&str>,
) -> Result<Value, String> {
    let id = validate_dispatch_id(dispatch_id)?;
    let (raw, input_truncated) = cap_patch_bytes_for_disk(raw_bytes, MAX_SAVED_PATCH_BYTES);
    let patch_path = dispatch_patch_path(&id);
    ensure_dir(&dispatch_patch_dir()).map_err(|e| e.to_string())?;
    let label = repo.unwrap_or("").trim();
    if repo.is_some() && (label.is_empty() || label.len() > 1024 || label.contains(char::is_control)) {
        return Err("invalid --source repository label".into());
    }
    let _lock = evidence::export_lock(&id)?;
    evidence::save(&id, append, vec![Batch::new(label, source_field, None, &raw, input_truncated)])?;
    let written = write_sub_exported_patch(&patch_path, &raw, append)?;
    let (final_body, file_truncated) = read_patch_file_bounded_with_status(&patch_path).unwrap_or_default();
    let truncated = input_truncated || file_truncated;
    let stats = parse_unified_diff_stats(&final_body);
    let touched: Vec<String> = stats.into_iter().map(|s| s.path).collect();
    let mut resp = json!({
        "dispatchId": id,
        "patchFile": written,
        "bytes": final_body.len(),
        "truncated": truncated,
        "repos": Vec::<String>::new(),
        "files": touched,
    });
    resp[source_field] = json!(true);
    if truncated {
        resp["warning"] = json!(format!(
            "patch exceeded {} bytes (2 MiB) and was truncated; inspect touched source files directly",
            MAX_SAVED_PATCH_BYTES
        ));
    }
    Ok(resp)
}

/// `h2 pair patch export --id <dispatch_id> --stdin [--append]`: writes or appends a unified diff
/// piped from stdin (e.g. from `buildlink exec` or `ssh`) into `<dispatch_id>.patch`.
pub(crate) fn cli_patch_export_stdin(dispatch_id: &str, append: bool, repo: Option<&str>) -> Result<Value, String> {
    let mut buf = Vec::new();
    io::stdin()
        .take((MAX_SAVED_PATCH_BYTES + 8) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed reading diff from stdin: {e}"))?;
    export_raw_patch_bytes(dispatch_id, &buf, append, "fromStdin", repo)
}

/// `h2 pair patch export --id <dispatch_id> --from-file <path> [--append]`: imports a unified diff
/// file already transferred to the local host into `<dispatch_id>.patch`.
pub(crate) fn cli_patch_export_from_file(
    dispatch_id: &str,
    from_file: &str,
    append: bool,
    repo: Option<&str>,
) -> Result<Value, String> {
    let trimmed = from_file.trim();
    if trimmed.is_empty() {
        return Err("`--from-file` path cannot be empty".into());
    }
    let src = Path::new(trimmed);
    let mut f = fs::File::open(src).map_err(|e| format!("failed opening `{}`: {e}", src.display()))?;
    let mut buf = Vec::new();
    f.by_ref()
        .take((MAX_SAVED_PATCH_BYTES + 8) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed reading `{}`: {e}", src.display()))?;
    export_raw_patch_bytes(dispatch_id, &buf, append, "fromFile", repo)
}

/// `h2 pair patch export --id <dispatch_id> [--repo <DIR>...] [--files <PATHS...>] [--append]`:
/// exports the sub-agent's incremental unified diff across 1..N Git repos (optionally scoped to the
/// exact `--files` the sub-agent modified so concurrent human/build edits are excluded) into
/// `<sys_temp>/herdr2-pair-diffs/<dispatch_id>.patch`.
///
/// Preserves `<dispatch_id>.ledger.tsv` across exports so retries and corrected
/// `--files` re-runs stay anchored to the dispatch-start baseline (Core cleans it on finalize/evict).
pub(crate) fn cli_patch_export(
    dispatch_id: &str,
    repos: &[String],
    files: &[String],
    append: bool,
    _keep_ledger: bool,
) -> Result<Value, String> {
    let id = validate_dispatch_id(dispatch_id)?;
    let ledger = dispatch_ledger_path(&id);
    let mut entries = read_ledger_entries(&ledger);
    let mut used_head_fallback = false;
    for dir in repos.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let root = git_toplevel(dir)?;
        if !entries.iter().any(|e| e.root == root) {
            entries.push(LedgerRepoEntry {
                root: root.clone(),
                pre_tree: git_head_tree_or_empty(&root),
                alias: clean_relative_alias(dir),
            });
            used_head_fallback = true;
        }
    }
    if entries.is_empty() {
        let root = git_toplevel(".")?;
        entries.push(LedgerRepoEntry { root: root.clone(), pre_tree: git_head_tree_or_empty(&root), alias: None });
        used_head_fallback = true;
    }

    let requested_files: Vec<String> =
        files.iter().flat_map(|s| s.split(',')).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cwd_canon = fs::canonicalize(&cwd).unwrap_or_else(|_| cwd.clone());
    let cwd_toplevel = git_toplevel(".").ok();
    let use_repo_prefix = entries.len() > 1 || entries.iter().any(|e| Some(e.root.as_str()) != cwd_toplevel.as_deref());
    let labels = compute_unique_repo_labels(&entries, &cwd, &cwd_canon);

    let mut combined = String::new();
    let mut exported_repos = Vec::new();
    let mut batches = Vec::new();
    let mut any_repo_dirty = false;
    for (entry, label) in entries.iter().zip(labels.iter()) {
        let post_tree = snapshot_git_worktree(&entry.root)?;
        if post_tree == entry.pre_tree {
            continue;
        }
        any_repo_dirty = true;
        let Some(scoped_paths) =
            map_files_for_repo(&entry.root, label, &cwd, &cwd_canon, &requested_files, entries.len() == 1)
        else {
            continue;
        };
        let mut cmd = crate::platform::bg_command("git");
        cmd.args(["-C", &entry.root, "diff"]);
        if use_repo_prefix {
            cmd.arg(format!("--src-prefix=a/{label}/"));
            cmd.arg(format!("--dst-prefix=b/{label}/"));
        }
        cmd.arg(&entry.pre_tree).arg(&post_tree);
        if !scoped_paths.is_empty() {
            cmd.arg("--");
            for sp in &scoped_paths {
                cmd.arg(sp);
            }
        }
        let out = cmd.output().map_err(|e| format!("git diff failed in `{}`: {e}", entry.root))?;
        if !out.status.success() {
            return Err(format!(
                "git diff failed in `{}`: {}",
                entry.root,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let chunk = String::from_utf8_lossy(&out.stdout);
        if !chunk.trim().is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&chunk);
            batches.push(Batch::new(&entry.root, "git", Some(entry.pre_tree.clone()), &chunk, false));
            exported_repos.push(entry.root.clone());
        }
    }

    let patch_path = dispatch_patch_path(&id);
    ensure_dir(&dispatch_patch_dir()).map_err(|e| e.to_string())?;
    let _lock = evidence::export_lock(&id)?;
    evidence::save(&id, append, batches)?;
    let written = write_sub_exported_patch(&patch_path, &combined, append)?;
    let (final_body, truncated) = read_patch_file_bounded_with_status(&patch_path).unwrap_or_default();
    let stats = parse_unified_diff_stats(&final_body);
    let touched: Vec<String> = stats.into_iter().map(|s| s.path).collect();
    let mut resp = json!({
        "dispatchId": id,
        "patchFile": written,
        "bytes": final_body.len(),
        "truncated": truncated,
        "repos": exported_repos,
        "files": touched,
        "usedHeadFallback": used_head_fallback,
        "ledgerPreserved": ledger.is_file(),
    });
    if truncated {
        resp["warning"] = json!(format!(
            "patch exceeded {} bytes (2 MiB) and was truncated; inspect touched source files directly",
            MAX_SAVED_PATCH_BYTES
        ));
    } else if final_body.is_empty() && any_repo_dirty && !requested_files.is_empty() {
        resp["warning"] =
            json!("modified repositories had changes, but none matched `--files`; ledger preserved for retry");
    }
    Ok(resp)
}

/// Maps a canonical `repo_root` back to a `cwd`-relative path when reachable directly under `cwd`
/// or through workspace symlinks (`<cwd>/aosp`, `<cwd>/ext/<alias>`, or top-level symlink dirs).
fn infer_workspace_repo_label(entry: &LedgerRepoEntry, cwd_raw: &Path, cwd_canon: &Path) -> Option<String> {
    let root_path = Path::new(&entry.root);
    if let Some(ref alias) = entry.alias
        && canonicalize_with_missing_tail(&cwd_raw.join(alias)) == root_path
    {
        return Some(alias.clone());
    }
    if let Ok(rel) = root_path.strip_prefix(cwd_canon) {
        let s = rel.to_string_lossy().replace('\\', "/");
        let clean = s.trim_matches('/');
        if !clean.is_empty() {
            return Some(clean.to_string());
        }
    }
    // Check `<cwd>/aosp` and `<cwd>/ext/*` symlinks (AOSP Harness workspace conventions) plus
    // any top-level symlink directory inside `<cwd>`.
    let mut symlink_mounts: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(target) = fs::canonicalize(cwd_raw.join("aosp"))
        && target.is_dir()
    {
        symlink_mounts.push(("aosp".into(), target));
    }
    let ext_dir = cwd_raw.join("ext");
    if let Ok(rd) = fs::read_dir(&ext_dir) {
        for item in rd.flatten() {
            if let Some(name) = item.file_name().to_str().filter(|s| !s.is_empty())
                && let Ok(target) = fs::canonicalize(item.path())
                && target.is_dir()
            {
                symlink_mounts.push((format!("ext/{name}"), target));
            }
        }
    }
    if let Ok(rd) = fs::read_dir(cwd_raw) {
        for item in rd.flatten() {
            let Ok(ft) = item.file_type() else { continue };
            if !ft.is_symlink() {
                continue;
            }
            let os_name = item.file_name();
            let Some(name) = os_name.to_str().filter(|s| !s.is_empty() && *s != "aosp") else {
                continue;
            };
            if let Ok(target) = fs::canonicalize(item.path())
                && target.is_dir()
            {
                symlink_mounts.push((name.to_string(), target));
            }
        }
    }
    for (mount_prefix, mount_target) in symlink_mounts {
        if let Ok(rel) = root_path.strip_prefix(&mount_target) {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let clean = rel_str.trim_matches('/');
            return Some(if clean.is_empty() { mount_prefix } else { format!("{mount_prefix}/{clean}") });
        }
    }
    None
}

fn compute_unique_repo_labels(entries: &[LedgerRepoEntry], cwd_raw: &Path, cwd_canon: &Path) -> Vec<String> {
    let raw_labels: Vec<(Option<String>, String)> = entries
        .iter()
        .map(|e| {
            let ws = infer_workspace_repo_label(e, cwd_raw, cwd_canon);
            let base = Path::new(&e.root)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("repo")
                .to_string();
            (ws, base)
        })
        .collect();
    entries
        .iter()
        .zip(raw_labels.iter())
        .map(|(e, (ws, b))| {
            if let Some(ws_lbl) = ws {
                return ws_lbl.clone();
            }
            if raw_labels.iter().filter(|(o_ws, o_b)| o_ws.is_none() && o_b == b).count() > 1
                && let Some(parent) = Path::new(&e.root).parent().and_then(|p| p.file_name()).and_then(|n| n.to_str())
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
    cwd_raw: &Path,
    cwd_canon: &Path,
    requested_files: &[String],
    single_repo: bool,
) -> Option<Vec<String>> {
    if requested_files.is_empty() {
        return Some(Vec::new());
    }
    let root_path = Path::new(repo_root);
    let label_prefix = format!("{}/", repo_label.trim_matches('/'));
    let label_without_aosp = repo_label.strip_prefix("aosp/").map(|rest| format!("{rest}/"));
    let base_prefix = root_path.file_name().and_then(|n| n.to_str()).filter(|s| !s.is_empty()).map(|b| format!("{b}/"));
    let aosp_link = cwd_raw.join("aosp");
    let has_aosp_dir = aosp_link.is_dir();

    let mut matched = Vec::new();
    for raw in requested_files {
        let clean_norm = raw.trim().replace('\\', "/");
        let clean = clean_norm.trim_start_matches("./");
        if clean.is_empty() {
            continue;
        }
        let p = Path::new(clean);
        let cwd_joined = cwd_raw.join(p);
        let cwd_resolved = canonicalize_with_missing_tail(&cwd_joined);
        let traversed_external_symlink = !cwd_resolved.starts_with(cwd_canon);

        let rel_opt = if p.is_absolute() {
            let abs_resolved = canonicalize_with_missing_tail(p);
            abs_resolved
                .strip_prefix(root_path)
                .or_else(|_| p.strip_prefix(root_path))
                .ok()
                .map(|r| r.to_string_lossy().replace('\\', "/"))
        } else if let Ok(stripped) = cwd_resolved.strip_prefix(root_path) {
            Some(stripped.to_string_lossy().replace('\\', "/"))
        } else if let Ok(stripped) = cwd_canon.join(p).strip_prefix(root_path) {
            Some(stripped.to_string_lossy().replace('\\', "/"))
        } else if has_aosp_dir
            && let Ok(stripped) = canonicalize_with_missing_tail(&aosp_link.join(p)).strip_prefix(root_path)
        {
            Some(stripped.to_string_lossy().replace('\\', "/"))
        } else if let Some(after_label) = clean.strip_prefix(&label_prefix) {
            Some(after_label.to_string())
        } else if let Some(ref no_aosp_pfx) = label_without_aosp
            && let Some(after_no_aosp) = clean.strip_prefix(no_aosp_pfx.as_str())
        {
            Some(after_no_aosp.to_string())
        } else if let Some(ref bp) = base_prefix
            && let Some(after_base) = clean.strip_prefix(bp.as_str())
            && root_path.join(after_base).exists()
        {
            Some(after_base.to_string())
        } else if root_path.join(p).exists()
            || (single_repo && !traversed_external_symlink && !clean.starts_with("aosp/"))
        {
            Some(clean.to_string())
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

fn nearest_existing_dir(path: &Path) -> Option<PathBuf> {
    let mut cur = path;
    loop {
        if cur.is_dir() {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
}

/// Partition sub-agent-authored patch file stats into `(local_cwd_files, external_files)` and
/// identify any local checkpoint changes outside the sub-agent's `.patch` (for a low-priority
/// supervisor note without polluting `.patch`).
///
/// Only files belonging to `cwd`'s own single Git repository count as `local_cwd_files` (eligible
/// for `h2 pair rollback`); files reached through external symlinks (`aosp/<subrepo>`, `ext/*`)
/// or remote repositories go into `external_files`.
pub(crate) fn reconcile_sub_patch_with_supervisor(
    cwd: &str,
    patch_stats: Vec<CheckpointFileStat>,
    supervisor_local_files: &[CheckpointFileStat],
) -> (Vec<CheckpointFileStat>, Vec<String>, Vec<String>) {
    let cwd_path = Path::new(cwd);
    let cwd_toplevel = git_toplevel(cwd).ok();
    let mut local_files = Vec::new();
    let mut external_files = Vec::new();
    for stat in patch_stats {
        let candidate = cwd_path.join(&stat.path);
        let in_same_git_repo = cwd_toplevel.is_some()
            && candidate.exists()
            && nearest_existing_dir(&candidate).and_then(|d| git_toplevel(&d.display().to_string()).ok())
                == cwd_toplevel;
        let in_local_cwd = supervisor_local_files.iter().any(|lf| lf.path == stat.path) || in_same_git_repo;
        if in_local_cwd {
            local_files.push(stat);
        } else if !external_files.contains(&stat.path) {
            external_files.push(stat.path);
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

/// Detects completed file-mutating tool calls (local or remote MCP) in the turn's transcript
/// entries, ignoring touches to Herdr2's own patch directory (`herdr2-pair-diffs`).
pub(crate) fn detect_completed_edit_tool_calls(entries: &[crate::transcript::Entry]) -> Vec<String> {
    const MUTATING_LEAF_TOOLS: &[&str] = &[
        "server_edit",
        "server_write",
        "server_patch",
        "server_remove",
        "server_rename",
        "transfer_to_server",
        "edit",
        "multiedit",
        "notebookedit",
        "write",
        "edit_file",
        "write_file",
        "create_file",
        "create_or_update_file",
        "delete_file",
        "replace_in_file",
        "apply_patch",
    ];
    let mut found = Vec::new();
    for entry in entries {
        let crate::transcript::Entry::ToolCall { title, tool_kind, status, .. } = entry else {
            continue;
        };
        if !status.trim().eq_ignore_ascii_case("completed") {
            continue;
        }
        let lower_title = title.to_ascii_lowercase();
        if lower_title.contains(PATCH_DIR_NAME) {
            continue;
        }
        let kind_mut = tool_kind
            .as_deref()
            .map(|k| k.trim().to_ascii_lowercase())
            .is_some_and(|k| matches!(k.as_str(), "edit" | "write" | "modify" | "delete"));
        let leaf = title
            .split_whitespace()
            .filter_map(|tok| {
                let raw = tok
                    .trim_matches(|c: char| matches!(c, '`' | '\'' | '"' | '(' | ')' | '[' | ']' | ':' | ','))
                    .rsplit(['.', '/', ':'])
                    .next()
                    .unwrap_or("");
                let clean = raw.rsplit_once("__").map_or(raw, |(_, r)| r).to_ascii_lowercase();
                MUTATING_LEAF_TOOLS.contains(&clean.as_str()).then_some(clean)
            })
            .next();
        if kind_mut || leaf.is_some() {
            let label = leaf.unwrap_or_else(|| tool_kind.as_deref().unwrap_or("edit").trim().to_ascii_lowercase());
            if !found.contains(&label) {
                found.push(label);
            }
        }
    }
    found
}

/// Short 1-shot follow-up prompt sent to the sub-agent when code modifications were detected or
/// reported, a reviewer is active, and the sub-agent forgot to export `<dispatch_id>.patch`.
pub(crate) fn build_missing_patch_nudge_prompt(dispatch_id: &str, patch_path: &Path) -> String {
    format!(
        "[Pair Dispatch {id} · Patch Missing]\n\
         You modified files for this task, but `{patch}` was not generated (Core never generates `.patch` on your behalf).\n\
         Export ONLY the unified diff of the files YOU modified in this round into LOCAL `{patch}` right now:\n\
         - Local/symlinked Git repo(s): `h2 pair patch export --id {id} --files '<comma-separated files you edited>'`\n\
         - Remote Git repo(s) without `h2`: transfer your diff file locally and run `h2 pair patch export --id {id} --from-file <local_file>` (or pipe stdout to `--stdin`).\n\
         Do NOT re-run full test suites; reply in 1 line once `{patch}` is written.",
        id = dispatch_id,
        patch = patch_path.display(),
    )
}

/// Union of two `<pair-result>` receipts (initial turn + an appended answer/fix turn).
pub(crate) fn merge_sub_receipts(base: Option<SubResultReceipt>, extra: SubResultReceipt) -> SubResultReceipt {
    let mut merged = base.unwrap_or_default();
    merged.changed |= extra.changed;
    if extra.worker_check.is_some() || extra.changed {
        merged.worker_check = extra.worker_check;
    }
    for rp in extra.repos {
        if !merged.repos.contains(&rp) {
            merged.repos.push(rp);
        }
    }
    for tg in extra.targets {
        if !merged.targets.contains(&tg) {
            merged.targets.push(tg);
        }
    }
    merged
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
    let changed =
        obj.get("changed").or_else(|| obj.get("modified")).and_then(Value::as_bool).unwrap_or(!targets.is_empty());
    let worker_check = obj
        .get("workerCheck")
        .and_then(|v| serde_json::from_value::<super::types::PairWorkerCheck>(v.clone()).ok())
        .map(|mut check| {
            check.summary = super::prompts::truncate_utf8(check.summary.trim(), 2048).0;
            check
        });
    Some(SubResultReceipt { changed, repos, targets, worker_check })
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
pub(crate) async fn salvage_review_reply_ai(ai: &crate::ai::AiRuntime, raw_reply: &str) -> Option<PairReviewResult> {
    if !ai.is_configured() || ai.is_circuit_open() || raw_reply.trim().is_empty() {
        return None;
    }
    let lang = ai.preferred_prompt_lang();
    let clipped = super::reviewer_parse::clip_head_and_tail_utf8(raw_reply, 4000);
    let user_prompt =
        crate::ai::prompts::format_op_user_message("pair_review_parse", lang, &json!({ "reply": clipped }));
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
        Some("approved" | "approve") => "approved".to_string(),
        Some("changes_requested" | "request_changes" | "rejected" | "reject") => "changes_requested".to_string(),
        _ => return None,
    };
    let summary = obj.get("summary").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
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
                file: f
                    .get("file")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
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
#[path = "patch_file_tests.rs"]
mod tests;
