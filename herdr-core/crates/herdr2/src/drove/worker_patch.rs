//! Worker-side diff generation commands (`h2 drove worker patch-init` & `patch-export`) and
//! guard helpers so programmer agents explicitly own and export their exact per-round `.patch`
//! across single-repo, multi-repo, and non-Git workspaces without Core guessing workspace state.

use super::review_patch::{
    attempt_git_obj_dir, attempt_ledger_path, attempt_patch_path, attempt_plain_snap_dir, extract_patch_touched_paths,
    read_patch_file_bounded, write_patch_file,
};
use super::roles::{DIFF_CACHE_EXCLUDES, is_ephemeral_cache_path};
use crate::rpc::RpcError;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const EMPTY_GIT_TREE_SHA: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const MAX_PLAIN_DIFF_FILE_BYTES: u64 = 1024 * 1024;
const MAX_PLAIN_SCAN_FILES: usize = 4096;

#[derive(Clone, Debug)]
struct LedgerEntry {
    kind: String,
    label: String,
    root: String,
    baseline: String,
}

pub fn default_worker_cwd() -> String {
    std::env::var("H2_DROVE_WORK_CWD")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::current_dir().ok().map(|p| p.display().to_string()))
        .unwrap_or_else(|| ".".into())
}

pub fn worker_env_guard_spec() -> (String, super::types::RoleAccessMode, Vec<String>) {
    let cwd = default_worker_cwd();
    let access = match std::env::var("H2_DROVE_ACCESS").unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "readonly" => super::types::RoleAccessMode::Readonly,
        "scoped_write" => super::types::RoleAccessMode::ScopedWrite,
        _ => super::types::RoleAccessMode::Writable,
    };
    let allowed: Vec<String> = std::env::var("H2_DROVE_ALLOWED_PATHS")
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default();
    (cwd, access, allowed)
}

pub fn execute_worker_check_path(paths: &[String]) -> Result<(Value, String), RpcError> {
    let (cwd, access, allowed) = worker_env_guard_spec();
    match super::roles::check_pre_tool_paths(&cwd, access, &allowed, paths) {
        Ok(()) => Ok((json!({ "ok": true, "access": access }), "allowed".into())),
        Err(reason) => Err(RpcError::new("role_scope_violation", reason, "")),
    }
}

pub fn execute_worker_guard_hook() -> Result<(Value, String), RpcError> {
    let (cwd, access, allowed) = worker_env_guard_spec();
    if access == super::types::RoleAccessMode::Writable {
        return Ok((json!({}), "{}".into()));
    }
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let payload: Value = serde_json::from_str(raw.trim()).unwrap_or_else(|_| json!({}));
    let tool_name = payload["tool_name"]
        .as_str()
        .or_else(|| payload["toolName"].as_str())
        .or_else(|| payload["name"].as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_write_tool = matches!(
        tool_name.as_str(),
        "edit"
            | "write"
            | "multiedit"
            | "notebookedit"
            | "edit_file"
            | "write_file"
            | "create_file"
            | "delete_file"
            | "replace_in_file"
    );
    let is_ro_tool = crate::permissions::is_read_only_tool(None, &tool_name);
    let targets = super::roles::extract_tool_target_paths(&payload);
    if !is_ro_tool
        && (is_write_tool || !targets.is_empty())
        && let Err(reason) = super::roles::check_pre_tool_paths(&cwd, access, &allowed, &targets)
    {
        eprintln!("{reason}");
        std::process::exit(2);
    }
    Ok((json!({}), "{}".into()))
}

/// Records idempotent pre-edit baselines (`git write-tree` for Git repos, file snapshot for plain
/// non-Git dirs) into `<sys_temp>/h2-drove-pre-<attempt_id>.tsv` without mutating `HEAD` or `.git/index`.
pub fn execute_patch_init(attempt_id: &str, raw_paths: &[String]) -> Result<(Value, String), RpcError> {
    let att = require_attempt_id(attempt_id)?;
    let work_cwd = canon_dir_str(&default_worker_cwd());
    let targets: Vec<String> = if raw_paths.is_empty() { vec![work_cwd.clone()] } else { raw_paths.to_vec() };

    let ledger_path = attempt_ledger_path(&att);
    let patch_path = attempt_patch_path(&att);
    let mut entries = read_ledger(&ledger_path);
    let mut newly_recorded = Vec::new();

    for raw in &targets {
        let resolved = resolve_target_dir(&work_cwd, raw)?;
        if super::integrate::is_aosp_harness(&resolved) {
            match discover_aosp_harness_context(&resolved) {
                Some(AospHarnessPatchContext::Local { repos }) if !repos.is_empty() => {
                    for (repo_id, git_root) in repos {
                        if entries.iter().any(|e| e.kind == "git" && e.root == git_root) {
                            continue;
                        }
                        let pre_tree = compute_quarantined_git_tree_sha(&att, &git_root).map_err(RpcError::internal)?;
                        entries.push(LedgerEntry {
                            kind: "git".into(),
                            label: repo_id,
                            root: git_root.clone(),
                            baseline: pre_tree,
                        });
                        newly_recorded.push(git_root);
                    }
                    continue;
                }
                Some(AospHarnessPatchContext::Buildlink { profile, root_arg, repos }) if !repos.is_empty() => {
                    let pending: Vec<(String, String)> = repos
                        .into_iter()
                        .filter(|(_, rdir)| !entries.iter().any(|e| e.kind == "buildlink_git" && e.root == *rdir))
                        .collect();
                    if !pending.is_empty() {
                        let reset_remote_q = entries.is_empty();
                        let remote_trees = capture_buildlink_remote_tree_shas(
                            &att,
                            &resolved,
                            &profile,
                            root_arg.as_deref(),
                            &pending,
                            reset_remote_q,
                        )
                        .map_err(RpcError::internal)?;
                        for (repo_id, rdir) in pending {
                            if let Some(pre_tree) = remote_trees.get(&rdir) {
                                entries.push(LedgerEntry {
                                    kind: "buildlink_git".into(),
                                    label: repo_id,
                                    root: rdir.clone(),
                                    baseline: pre_tree.clone(),
                                });
                                newly_recorded.push(format!("buildlink:{rdir}"));
                            }
                        }
                    }
                    continue;
                }
                _ => {
                    if !entries.iter().any(|e| e.kind == "aosp_harness" && e.root == resolved) {
                        entries.push(LedgerEntry {
                            kind: "aosp_harness".into(),
                            label: String::new(),
                            root: resolved.clone(),
                            baseline: String::new(),
                        });
                        newly_recorded.push(resolved);
                    }
                    continue;
                }
            }
        }
        if let Some(git_root) = detect_git_toplevel(&resolved) {
            if entries.iter().any(|e| e.kind == "git" && e.root == git_root) {
                continue;
            }
            let pre_tree = compute_quarantined_git_tree_sha(&att, &git_root).map_err(RpcError::internal)?;
            let label = compute_repo_label(&work_cwd, &git_root);
            entries.push(LedgerEntry { kind: "git".into(), label, root: git_root.clone(), baseline: pre_tree });
            newly_recorded.push(git_root);
        } else {
            if entries.iter().any(|e| e.kind == "plain" && e.root == resolved) {
                continue;
            }
            let snap_base = attempt_plain_snap_dir(&att);
            let snap_sub = snap_base.join(format!("slot_{}", entries.len()));
            copy_plain_dir_snapshot(Path::new(&resolved), &snap_sub)
                .map_err(|e| RpcError::internal(format!("failed snapshotting {resolved}: {e}")))?;
            let label = compute_repo_label(&work_cwd, &resolved);
            entries.push(LedgerEntry {
                kind: "plain".into(),
                label,
                root: resolved.clone(),
                baseline: snap_sub.display().to_string(),
            });
            newly_recorded.push(resolved);
        }
    }

    write_ledger(&ledger_path, &entries)
        .map_err(|e| RpcError::internal(format!("failed writing ledger {}: {e}", ledger_path.display())))?;
    let val = json!({
        "ok": true,
        "attemptId": att,
        "ledgerFile": ledger_path.display().to_string(),
        "patchFile": patch_path.display().to_string(),
        "recorded": newly_recorded,
        "totalTrackedRoots": entries.len(),
    });
    let msg = format!("initialized patch baseline for {} root(s) -> {}", entries.len(), ledger_path.display());
    Ok((val, msg))
}

/// Exports the programmer's unified diff across all initialized (or explicitly specified) Git repos
/// / directories into `<sys_temp>/herdr2-drove-diffs/<attempt_id>.patch`.
///
/// Keeps `<ledger>` intact so re-exports after a `spec.verify` failure remain anchored to the true
/// round-start baseline; Core resets both `<patch>` and `<ledger>` when a review round consumes it.
pub fn execute_patch_export(
    attempt_id: &str,
    raw_paths: &[String],
    filter_files: &[String],
) -> Result<(Value, String), RpcError> {
    execute_patch_export_opts(attempt_id, raw_paths, filter_files, &[], false, false)
}

pub fn execute_patch_export_with_excludes(
    attempt_id: &str,
    raw_paths: &[String],
    filter_files: &[String],
    exclude_files: &[String],
) -> Result<(Value, String), RpcError> {
    execute_patch_export_opts(attempt_id, raw_paths, filter_files, exclude_files, false, false)
}

/// Writes or appends `patch` into `path` (preserving existing patch content when `append == true`
/// and `patch` is empty, mirroring `h2 pair patch export --append`).
fn write_or_append_patch_file(path: &Path, patch: &str, append: bool) -> Option<String> {
    let trimmed = patch.trim_end();
    if trimmed.trim().is_empty() {
        if !append {
            let _ = fs::remove_file(path);
            return None;
        }
        return read_patch_file_bounded(path).map(|_| path.display().to_string());
    }
    if append && let Some(existing) = read_patch_file_bounded(path) {
        let merged = format!("{}\n{}", existing.trim_end(), trimmed);
        return write_patch_file(path, &merged);
    }
    write_patch_file(path, trimmed)
}

pub fn execute_patch_export_opts(
    attempt_id: &str,
    raw_paths: &[String],
    filter_files: &[String],
    exclude_files: &[String],
    append: bool,
    from_stdin: bool,
) -> Result<(Value, String), RpcError> {
    let att = require_attempt_id(attempt_id)?;
    let patch_path = attempt_patch_path(&att);

    if from_stdin {
        let mut buf = Vec::new();
        std::io::stdin()
            .take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut buf)
            .map_err(|e| RpcError::internal(format!("failed reading diff from stdin: {e}")))?;
        let raw = String::from_utf8_lossy(&buf);
        return finalize_exported_patch(&att, &patch_path, &raw, append);
    }

    let work_cwd = canon_dir_str(&default_worker_cwd());
    let work_cwd_path = Path::new(&work_cwd);
    let ledger_path = attempt_ledger_path(&att);

    let mut entries = read_ledger(&ledger_path);
    let fallback_targets: Vec<String> =
        if entries.is_empty() && raw_paths.is_empty() { vec![work_cwd.clone()] } else { raw_paths.to_vec() };

    for raw in &fallback_targets {
        let resolved = resolve_target_dir(&work_cwd, raw)?;
        if super::integrate::is_aosp_harness(&resolved) {
            match discover_aosp_harness_context(&resolved) {
                Some(AospHarnessPatchContext::Local { repos }) if !repos.is_empty() => {
                    for (repo_id, git_root) in repos {
                        if !entries.iter().any(|e| e.kind == "git" && e.root == git_root) {
                            let head_tree =
                                git_head_tree_sha(&git_root).unwrap_or_else(|| EMPTY_GIT_TREE_SHA.to_string());
                            entries.push(LedgerEntry {
                                kind: "git".into(),
                                label: repo_id,
                                root: git_root,
                                baseline: head_tree,
                            });
                        }
                    }
                }
                _ => {
                    if !entries.iter().any(|e| e.kind == "aosp_harness" && e.root == resolved) {
                        entries.push(LedgerEntry {
                            kind: "aosp_harness".into(),
                            label: String::new(),
                            root: resolved,
                            baseline: String::new(),
                        });
                    }
                }
            }
            continue;
        }
        if let Some(git_root) = detect_git_toplevel(&resolved) {
            if !entries.iter().any(|e| e.kind == "git" && e.root == git_root) {
                let head_tree = git_head_tree_sha(&git_root).unwrap_or_else(|| EMPTY_GIT_TREE_SHA.to_string());
                let label = compute_repo_label(&work_cwd, &git_root);
                entries.push(LedgerEntry { kind: "git".into(), label, root: git_root, baseline: head_tree });
            }
        } else if !entries.iter().any(|e| e.kind == "plain" && e.root == resolved) {
            let label = compute_repo_label(&work_cwd, &resolved);
            entries.push(LedgerEntry { kind: "plain".into(), label, root: resolved, baseline: String::new() });
        }
    }
    disambiguate_entry_labels(&mut entries);

    let multi_or_external = entries.len() > 1 || entries.first().is_some_and(|e| e.root != work_cwd);
    let single_repo = entries.len() == 1;
    let clean_filters: Vec<String> = filter_files
        .iter()
        .flat_map(|s| s.split(','))
        .map(|f| f.trim().trim_start_matches("./").replace('\\', "/"))
        .filter(|f| !f.is_empty())
        .collect();
    let clean_excludes: Vec<String> = exclude_files
        .iter()
        .map(|f| f.trim().trim_start_matches("./").replace('\\', "/"))
        .filter(|f| !f.is_empty() && !clean_filters.contains(f))
        .collect();

    let mut chunks = Vec::new();
    let mut buildlink_batch: Vec<(&LedgerEntry, Vec<String>, Vec<String>, String)> = Vec::new();
    for entry in &entries {
        if entry.kind == "aosp_harness" {
            if let Some(aosp_diff) = super::integrate::run_aosp_harness_diff(&entry.root, &entry.root, false) {
                let filtered = filter_unified_diff_sections(&aosp_diff.patch, &clean_filters, &clean_excludes);
                if !filtered.trim().is_empty() {
                    chunks.push(filtered.trim_end().to_string());
                }
            }
            continue;
        }
        let is_remote_entry = entry.kind == "buildlink_git";
        let Some(scoped_filters) = map_files_for_repo_opts(
            &entry.root,
            &entry.label,
            work_cwd_path,
            &clean_filters,
            single_repo,
            is_remote_entry,
        ) else {
            continue;
        };
        let scoped_excludes = map_files_for_repo_opts(
            &entry.root,
            &entry.label,
            work_cwd_path,
            &clean_excludes,
            single_repo,
            is_remote_entry,
        )
        .unwrap_or_default();
        let prefix = if (multi_or_external || is_remote_entry) && !entry.label.is_empty() {
            format!("{}/", entry.label.trim_matches('/'))
        } else {
            String::new()
        };
        if is_remote_entry {
            buildlink_batch.push((entry, scoped_filters, scoped_excludes, prefix));
            continue;
        }
        if entry.kind == "git" {
            let (q_dir, alts) = repo_quarantine_git_env(&att, &entry.root).map_err(RpcError::internal)?;
            let post_tree =
                compute_quarantined_git_tree_sha_with_env(&entry.root, &q_dir, &alts).map_err(RpcError::internal)?;
            if post_tree == entry.baseline {
                continue;
            }
            let mut cmd = super::bg_std_command("git");
            cmd.env("GIT_OBJECT_DIRECTORY", &q_dir).env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &alts);
            cmd.args([
                "-C",
                &entry.root,
                "diff",
                &format!("--src-prefix=a/{prefix}"),
                &format!("--dst-prefix=b/{prefix}"),
                &entry.baseline,
                &post_tree,
                "--",
            ]);
            if scoped_filters.is_empty() {
                cmd.arg(".");
                cmd.args(DIFF_CACHE_EXCLUDES);
                for ex in &scoped_excludes {
                    cmd.arg(format!(":(exclude){ex}"));
                }
            } else {
                cmd.args(&scoped_filters);
            }
            let out = cmd
                .output()
                .map_err(|e| RpcError::internal(format!("failed spawning git diff in {}: {e}", entry.root)))?;
            if !out.status.success() {
                return Err(RpcError::internal(format!(
                    "git diff in {} failed: {}",
                    entry.root,
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            let diff = String::from_utf8_lossy(&out.stdout);
            if !diff.trim().is_empty() {
                chunks.push(diff.trim_end().to_string());
            }
        } else {
            let snap_opt = (!entry.baseline.is_empty()).then(|| Path::new(&entry.baseline));
            let diff = diff_plain_dirs(snap_opt, Path::new(&entry.root), &prefix, &scoped_filters, &scoped_excludes);
            if !diff.trim().is_empty() {
                chunks.push(diff.trim_end().to_string());
            }
        }
    }

    if !buildlink_batch.is_empty() {
        let remote_diff =
            export_buildlink_remote_diffs(&att, &work_cwd, &buildlink_batch).map_err(RpcError::internal)?;
        if !remote_diff.trim().is_empty() {
            chunks.push(remote_diff.trim_end().to_string());
        }
    }

    let combined = chunks.join("\n");
    finalize_exported_patch(&att, &patch_path, &combined, append)
}

fn finalize_exported_patch(
    att: &str,
    patch_path: &Path,
    combined: &str,
    append: bool,
) -> Result<(Value, String), RpcError> {
    if let Some(saved_path) = write_or_append_patch_file(patch_path, combined, append) {
        let final_body = read_patch_file_bounded(patch_path).unwrap_or_default();
        let files = extract_patch_touched_paths(&final_body);
        let bytes = final_body.len();
        let val = json!({
            "ok": true,
            "changed": !files.is_empty() || bytes > 0,
            "attemptId": att,
            "patchFile": saved_path,
            "bytes": bytes,
            "files": files,
        });
        let msg = format!("exported {} byte(s) across {} file(s) -> {}", bytes, files.len(), patch_path.display());
        Ok((val, msg))
    } else {
        let val = json!({
            "ok": true,
            "changed": false,
            "attemptId": att,
            "patchFile": patch_path.display().to_string(),
            "bytes": 0,
            "files": [],
            "hint": "No diff detected; pass `--no-changes` to `h2 drove worker done` (or `no_changes: true` to `drove_finish`) if zero files were modified.",
        });
        Ok((val, "no changes detected (patch file empty)".into()))
    }
}

fn disambiguate_entry_labels(entries: &mut [LedgerEntry]) {
    let counts: Vec<usize> =
        entries.iter().map(|e| entries.iter().filter(|o| !e.label.is_empty() && o.label == e.label).count()).collect();
    for (entry, dup_count) in entries.iter_mut().zip(counts) {
        if dup_count > 1 {
            let comps: Vec<String> = Path::new(&entry.root)
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(os) => Some(os.to_string_lossy().to_string()),
                    _ => None,
                })
                .collect();
            let start = comps.len().saturating_sub(3);
            entry.label = comps[start..].join("/");
        }
    }
}

/// Maps requested file paths (absolute, `work_cwd`-relative, `<label>/...`, or repo-relative)
/// to paths inside `repo_root`, mirroring `pair::patch_file::map_files_for_repo`.
/// Returns `None` when `requested_files` is non-empty and zero paths belong to `repo_root`.
fn map_files_for_repo_opts(
    repo_root: &str,
    repo_label: &str,
    work_cwd: &Path,
    requested_files: &[String],
    single_repo: bool,
    virtual_remote: bool,
) -> Option<Vec<String>> {
    if requested_files.is_empty() {
        return Some(Vec::new());
    }
    let root_path = Path::new(repo_root);
    let label_trimmed = repo_label.trim_matches('/');
    let label_prefix = (!label_trimmed.is_empty()).then(|| format!("{label_trimmed}/"));
    let base_prefix = root_path.file_name().and_then(|n| n.to_str()).filter(|s| !s.is_empty()).map(|b| format!("{b}/"));
    let mut matched = Vec::new();
    for raw in requested_files {
        let mut clean = raw.trim().trim_start_matches("./");
        if let Some(stripped_aosp) = clean.strip_prefix("aosp/")
            && !label_trimmed.starts_with("aosp/")
        {
            clean = stripped_aosp;
        }
        if clean.is_empty() {
            continue;
        }
        let p = Path::new(clean);
        let rel_opt = if p.is_absolute() {
            p.strip_prefix(root_path).ok().map(|r| r.to_string_lossy().replace('\\', "/"))
        } else if !virtual_remote && let Ok(stripped) = work_cwd.join(p).strip_prefix(root_path) {
            Some(stripped.to_string_lossy().replace('\\', "/"))
        } else if let Some(ref lp) = label_prefix
            && let Some(after) = clean.strip_prefix(lp.as_str())
        {
            Some(after.to_string())
        } else if let Some(ref bp) = base_prefix
            && let Some(after) = clean.strip_prefix(bp.as_str())
            && (virtual_remote || root_path.join(after).exists())
        {
            Some(after.to_string())
        } else if single_repo || (!virtual_remote && root_path.join(p).exists()) {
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

fn require_attempt_id(attempt_id: &str) -> Result<String, RpcError> {
    let trimmed = attempt_id.trim();
    if trimmed.is_empty() {
        return Err(RpcError::invalid_params(
            "missing active attempt ID (run inside a Drove worker or pass `--attempt <ATTEMPT_ID>`)",
        ));
    }
    Ok(trimmed.to_string())
}

fn canon_dir_str(p: &str) -> String {
    fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p)).display().to_string()
}

fn resolve_target_dir(work_cwd: &str, raw: &str) -> Result<String, RpcError> {
    let trimmed = raw.trim();
    let candidate = if trimmed.is_empty() || trimmed == "." {
        PathBuf::from(work_cwd)
    } else {
        let p = Path::new(trimmed);
        if p.is_absolute() { p.to_path_buf() } else { Path::new(work_cwd).join(p) }
    };
    if !candidate.exists() {
        return Err(RpcError::invalid_params(format!("path does not exist: {}", candidate.display())));
    }
    let dir = if candidate.is_file() { candidate.parent().unwrap_or(&candidate).to_path_buf() } else { candidate };
    Ok(fs::canonicalize(&dir).unwrap_or(dir).display().to_string())
}

fn detect_git_toplevel(dir: &str) -> Option<String> {
    let out = super::bg_std_command("git").args(["-C", dir, "rev-parse", "--show-toplevel"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!raw.is_empty()).then(|| canon_dir_str(&raw))
}

fn git_head_tree_sha(repo_root: &str) -> Option<String> {
    let out =
        super::bg_std_command("git").args(["-C", repo_root, "rev-parse", "--verify", "HEAD^{tree}"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

fn resolve_real_git_objects_dir(repo_root: &str) -> Result<PathBuf, String> {
    let out = super::bg_std_command("git")
        .args(["-C", repo_root, "rev-parse", "--git-path", "objects"])
        .output()
        .map_err(|e| format!("failed spawning git rev-parse in {repo_root}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git rev-parse --git-path objects in {repo_root} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let candidate = if Path::new(&raw).is_absolute() { PathBuf::from(&raw) } else { Path::new(repo_root).join(&raw) };
    Ok(fs::canonicalize(&candidate).unwrap_or(candidate))
}

fn repo_quarantine_git_env(attempt_id: &str, repo_root: &str) -> Result<(PathBuf, std::ffi::OsString), String> {
    let real_objs = resolve_real_git_objects_dir(repo_root)?;
    let repo_hash = &super::crypto::sha256_hex(repo_root.as_bytes())[..12];
    let q_dir = attempt_git_obj_dir(attempt_id).join(repo_hash);
    crate::platform::private_dir(&q_dir)
        .map_err(|e| format!("failed creating temporary git object dir {}: {e}", q_dir.display()))?;

    let mut alts = vec![real_objs.clone()];
    let info_alts = real_objs.join("info/alternates");
    if let Ok(raw) = fs::read_to_string(&info_alts) {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let p = if Path::new(trimmed).is_absolute() { PathBuf::from(trimmed) } else { real_objs.join(trimmed) };
            if !alts.contains(&p) {
                alts.push(p);
            }
        }
    }
    if let Some(existing) = std::env::var_os("GIT_ALTERNATE_OBJECT_DIRECTORIES") {
        for p in std::env::split_paths(&existing) {
            if !p.as_os_str().is_empty() && p != q_dir && !alts.contains(&p) {
                alts.push(p);
            }
        }
    }
    let joined = std::env::join_paths(alts).map_err(|e| format!("join GIT_ALTERNATE_OBJECT_DIRECTORIES: {e}"))?;
    Ok((q_dir, joined))
}

fn compute_quarantined_git_tree_sha(attempt_id: &str, repo_root: &str) -> Result<String, String> {
    let (q_dir, alts) = repo_quarantine_git_env(attempt_id, repo_root)?;
    compute_quarantined_git_tree_sha_with_env(repo_root, &q_dir, &alts)
}

/// Computes a working-tree SHA using BOTH a temporary `GIT_INDEX_FILE` and a temporary `/tmp`
/// `GIT_OBJECT_DIRECTORY` (with the repository's real `.git/objects` mounted read-only via
/// `GIT_ALTERNATE_OBJECT_DIRECTORIES`). This never writes loose objects into `<main_repo>/.git/objects`
/// and succeeds inside sandboxed linked Git worktrees (e.g. `codex-acp` Landlock worktree sandboxes).
fn compute_quarantined_git_tree_sha_with_env(
    repo_root: &str,
    q_dir: &Path,
    alts: &std::ffi::OsStr,
) -> Result<String, String> {
    struct TempIdx(PathBuf);
    impl Drop for TempIdx {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let idx_path = std::env::temp_dir().join(format!("drove-qidx-{}", super::crypto::rand_id("i")));
    let _ = fs::remove_file(&idx_path);
    let _guard = TempIdx(idx_path.clone());

    if git_head_tree_sha(repo_root).is_some() {
        let rt = super::bg_std_command("git")
            .args(["-C", repo_root, "read-tree", "HEAD"])
            .env("GIT_INDEX_FILE", &idx_path)
            .env("GIT_OBJECT_DIRECTORY", q_dir)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", alts)
            .output()
            .map_err(|e| format!("failed spawning git read-tree in {repo_root}: {e}"))?;
        if !rt.status.success() {
            return Err(format!(
                "git read-tree HEAD in {repo_root} failed: {}",
                String::from_utf8_lossy(&rt.stderr).trim()
            ));
        }
    }

    let mut add_cmd = super::bg_std_command("git");
    add_cmd.args(["-C", repo_root, "add", "-A", "--", "."]);
    add_cmd.args(DIFF_CACHE_EXCLUDES);
    add_cmd
        .env("GIT_INDEX_FILE", &idx_path)
        .env("GIT_OBJECT_DIRECTORY", q_dir)
        .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", alts);
    let add_out = add_cmd.output().map_err(|e| format!("failed spawning git add -A in {repo_root}: {e}"))?;
    if !add_out.status.success() {
        return Err(format!("git add -A in {repo_root} failed: {}", String::from_utf8_lossy(&add_out.stderr).trim()));
    }

    let wt_out = super::bg_std_command("git")
        .args(["-C", repo_root, "write-tree"])
        .env("GIT_INDEX_FILE", &idx_path)
        .env("GIT_OBJECT_DIRECTORY", q_dir)
        .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", alts)
        .output()
        .map_err(|e| format!("failed spawning git write-tree in {repo_root}: {e}"))?;
    if !wt_out.status.success() {
        return Err(format!(
            "git write-tree in {repo_root} failed: {}",
            String::from_utf8_lossy(&wt_out.stderr).trim()
        ));
    }
    let sha = String::from_utf8_lossy(&wt_out.stdout).trim().to_string();
    if sha.is_empty() {
        return Ok(EMPTY_GIT_TREE_SHA.to_string());
    }
    Ok(sha)
}

fn compute_repo_label(work_cwd: &str, repo_root: &str) -> String {
    if repo_root == work_cwd {
        return String::new();
    }
    let work_p = Path::new(work_cwd);
    let repo_p = Path::new(repo_root);
    if let Ok(rel) = repo_p.strip_prefix(work_p) {
        let s = rel.to_string_lossy().replace('\\', "/");
        if !s.is_empty() {
            return s;
        }
    }
    let comps: Vec<String> = repo_p
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(os) => Some(os.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    let start = comps.len().saturating_sub(2);
    comps[start..].join("/")
}

fn read_ledger(path: &Path) -> Vec<LedgerEntry> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(4, '\t');
            let kind = parts.next()?.trim().to_string();
            let label = parts.next()?.trim().to_string();
            let root = parts.next()?.trim().to_string();
            let baseline = parts.next()?.trim().to_string();
            (!kind.is_empty() && !root.is_empty()).then_some(LedgerEntry { kind, label, root, baseline })
        })
        .collect()
}

fn write_ledger(path: &Path, entries: &[LedgerEntry]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = crate::platform::private_dir(parent);
    }
    let body: String =
        entries.iter().map(|e| format!("{}\t{}\t{}\t{}\n", e.kind, e.label, e.root, e.baseline)).collect();
    fs::write(path, body.as_bytes())
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "node_modules"
            | "target"
            | "dist"
            | "build"
            | "out"
            | ".next"
            | ".nuxt"
            | ".venv"
            | "venv"
            | "vendor"
            | ".gradle"
            | ".idea"
            | ".vscode"
            | "__pycache__"
            | ".pytest_cache"
            | ".mypy_cache"
            | ".ruff_cache"
    )
}

fn collect_plain_text_files(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if !root.is_dir() {
        return out;
    }
    let mut queue = VecDeque::from([root.to_path_buf()]);
    while let Some(dir) = queue.pop_front() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            if is_ignored_dir(name.to_string_lossy().as_ref()) {
                continue;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let p = entry.path();
            if ft.is_dir() {
                queue.push_back(p);
            } else if ft.is_file()
                && let Ok(rel) = p.strip_prefix(root)
            {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if is_ephemeral_cache_path(&rel_str) {
                    continue;
                }
                if let Ok(meta) = entry.metadata()
                    && meta.len() <= MAX_PLAIN_DIFF_FILE_BYTES
                    && let Ok(bytes) = fs::read(&p)
                {
                    let text = if bytes.contains(&0) {
                        format!("<binary {} bytes>\n", bytes.len())
                    } else {
                        String::from_utf8_lossy(&bytes).into_owned()
                    };
                    out.insert(rel_str, text);
                    if out.len() >= MAX_PLAIN_SCAN_FILES {
                        return out;
                    }
                }
            }
        }
    }
    out
}

fn copy_plain_dir_snapshot(src: &Path, dst: &Path) -> std::io::Result<()> {
    let _ = fs::remove_dir_all(dst);
    crate::platform::private_dir(dst)?;
    for (rel, content) in collect_plain_text_files(src) {
        let target = dst.join(&rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(target, content.as_bytes())?;
    }
    Ok(())
}

fn diff_plain_dirs(
    snap_dir: Option<&Path>,
    live_dir: &Path,
    prefix: &str,
    filters: &[String],
    excludes: &[String],
) -> String {
    let before = snap_dir.filter(|p| p.is_dir()).map(collect_plain_text_files).unwrap_or_default();
    let after = collect_plain_text_files(live_dir);
    let mut all_paths: BTreeSet<String> = before.keys().chain(after.keys()).cloned().collect();
    if !filters.is_empty() {
        all_paths.retain(|rel| filters.iter().any(|f| rel == f || rel.starts_with(&format!("{f}/"))));
    } else if !excludes.is_empty() {
        all_paths.retain(|rel| !excludes.iter().any(|ex| rel == ex || rel.starts_with(&format!("{ex}/"))));
    }
    let mut out = String::new();
    for rel in all_paths {
        let old_opt = before.get(&rel);
        let new_opt = after.get(&rel);
        if old_opt == new_opt {
            continue;
        }
        let full_rel = format!("{prefix}{rel}");
        out.push_str(&format!("diff --git a/{full_rel} b/{full_rel}\n"));
        match (old_opt, new_opt) {
            (None, Some(new_txt)) => {
                out.push_str("new file mode 100644\n--- /dev/null\n");
                out.push_str(&format!("+++ b/{full_rel}\n"));
                let new_lines: Vec<&str> = new_txt.lines().collect();
                if !new_lines.is_empty() {
                    out.push_str(&format!("@@ -0,0 +1,{} @@\n", new_lines.len()));
                    for l in new_lines {
                        out.push('+');
                        out.push_str(l);
                        out.push('\n');
                    }
                }
            }
            (Some(old_txt), None) => {
                out.push_str("deleted file mode 100644\n");
                out.push_str(&format!("--- a/{full_rel}\n+++ /dev/null\n"));
                let old_lines: Vec<&str> = old_txt.lines().collect();
                out.push_str(&format!("@@ -1,{} +0,0 @@\n", old_lines.len()));
                for l in old_lines {
                    out.push('-');
                    out.push_str(l);
                    out.push('\n');
                }
            }
            (Some(old_txt), Some(new_txt)) => {
                out.push_str(&format!("--- a/{full_rel}\n+++ b/{full_rel}\n"));
                let old_lines: Vec<&str> = old_txt.lines().collect();
                let new_lines: Vec<&str> = new_txt.lines().collect();
                out.push_str(&format!("@@ -1,{} +1,{} @@\n", old_lines.len(), new_lines.len()));
                for l in old_lines {
                    out.push('-');
                    out.push_str(l);
                    out.push('\n');
                }
                for l in new_lines {
                    out.push('+');
                    out.push_str(l);
                    out.push('\n');
                }
            }
            (None, None) => {}
        }
    }
    out
}

#[path = "worker_patch_aosp.rs"]
mod aosp;
use aosp::*;

#[cfg(test)]
#[path = "worker_patch_tests.rs"]
mod tests;
