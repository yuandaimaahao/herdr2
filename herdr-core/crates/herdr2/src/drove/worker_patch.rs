//! Worker-side diff generation commands (`h2 drove worker patch-init` & `patch-export`) and
//! guard helpers so programmer agents explicitly own and export their exact per-round `.patch`
//! across single-repo, multi-repo, and non-Git workspaces without Core guessing workspace state.

use super::review_patch::{
    attempt_ledger_path, attempt_patch_path, attempt_plain_snap_dir, extract_patch_touched_paths, write_patch_file,
};
use super::roles::{DIFF_CACHE_EXCLUDES, compute_git_working_tree_sha, is_ephemeral_cache_path};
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
        if let Some(git_root) = detect_git_toplevel(&resolved) {
            if entries.iter().any(|e| e.kind == "git" && e.root == git_root) {
                continue;
            }
            let pre_tree = compute_git_working_tree_sha(&git_root).unwrap_or_else(|| EMPTY_GIT_TREE_SHA.to_string());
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
    let att = require_attempt_id(attempt_id)?;
    let work_cwd = canon_dir_str(&default_worker_cwd());
    let ledger_path = attempt_ledger_path(&att);
    let patch_path = attempt_patch_path(&att);

    let mut entries = read_ledger(&ledger_path);
    let fallback_targets: Vec<String> =
        if entries.is_empty() && raw_paths.is_empty() { vec![work_cwd.clone()] } else { raw_paths.to_vec() };

    for raw in &fallback_targets {
        let resolved = resolve_target_dir(&work_cwd, raw)?;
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

    let multi_or_external = entries.len() > 1 || entries.first().is_some_and(|e| e.root != work_cwd);
    let clean_filters: Vec<String> = filter_files
        .iter()
        .map(|f| f.trim().trim_start_matches("./").replace('\\', "/"))
        .filter(|f| !f.is_empty())
        .collect();

    let mut chunks = Vec::new();
    for entry in &entries {
        let prefix = if multi_or_external && !entry.label.is_empty() {
            format!("{}/", entry.label.trim_matches('/'))
        } else {
            String::new()
        };
        if entry.kind == "git" {
            let Some(post_tree) = compute_git_working_tree_sha(&entry.root) else {
                continue;
            };
            if post_tree == entry.baseline {
                continue;
            }
            let mut cmd = super::bg_std_command("git");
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
            if clean_filters.is_empty() {
                cmd.arg(".");
                cmd.args(DIFF_CACHE_EXCLUDES);
            } else {
                cmd.args(&clean_filters);
            }
            if let Ok(out) = cmd.output()
                && out.status.success()
            {
                let diff = String::from_utf8_lossy(&out.stdout);
                if !diff.trim().is_empty() {
                    chunks.push(diff.trim_end().to_string());
                }
            }
        } else {
            let snap_opt = (!entry.baseline.is_empty()).then(|| Path::new(&entry.baseline));
            let diff = diff_plain_dirs(snap_opt, Path::new(&entry.root), &prefix, &clean_filters);
            if !diff.trim().is_empty() {
                chunks.push(diff.trim_end().to_string());
            }
        }
    }

    let combined = chunks.join("\n");
    if let Some(saved_path) = write_patch_file(&patch_path, &combined) {
        let files = extract_patch_touched_paths(&combined);
        let bytes = combined.len() + 1;
        let val = json!({
            "ok": true,
            "changed": true,
            "attemptId": att,
            "patchFile": saved_path,
            "bytes": bytes,
            "files": files,
        });
        let msg = format!("exported {} byte(s) across {} file(s) -> {}", bytes, files.len(), patch_path.display());
        Ok((val, msg))
    } else {
        let _ = fs::remove_file(&patch_path);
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

fn diff_plain_dirs(snap_dir: Option<&Path>, live_dir: &Path, prefix: &str, filters: &[String]) -> String {
    let before = snap_dir.filter(|p| p.is_dir()).map(collect_plain_text_files).unwrap_or_default();
    let after = collect_plain_text_files(live_dir);
    let mut all_paths: BTreeSet<String> = before.keys().chain(after.keys()).cloned().collect();
    if !filters.is_empty() {
        all_paths.retain(|rel| filters.iter().any(|f| rel == f || rel.starts_with(&format!("{f}/"))));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_init_and_export_handles_multi_repo_git_and_preserves_ledger_across_verify_retries() {
        let root = std::env::temp_dir().join(format!("herdr2-wpatch-{}", super::super::crypto::rand_id("t")));
        let r1 = root.join("frameworks/base");
        let r2 = root.join("vendor/Tran");
        for r in [&r1, &r2] {
            fs::create_dir_all(r).unwrap();
            for args in [
                &["init", "-b", "main"][..],
                &["config", "user.email", "t@drove.local"][..],
                &["config", "user.name", "Test"][..],
            ] {
                assert!(
                    super::super::bg_std_command("git").arg("-C").arg(r).args(args).output().unwrap().status.success()
                );
            }
            fs::write(r.join("Base.java"), "class Base {}\n").unwrap();
            assert!(
                super::super::bg_std_command("git")
                    .args(["-C", r.to_str().unwrap(), "add", "."])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            assert!(
                super::super::bg_std_command("git")
                    .args(["-C", r.to_str().unwrap(), "commit", "-m", "init"])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        // Pre-existing uncommitted file in r1 before task starts.
        fs::write(r1.join("OtherWorker.java"), "class OtherWorker {}\n").unwrap();

        let att = format!("att_wpatch_{}", super::super::crypto::rand_id("a"));
        let paths = vec![r1.display().to_string(), r2.display().to_string()];
        let (init_val, _) = execute_patch_init(&att, &paths).unwrap();
        assert_eq!(init_val["totalTrackedRoots"], 2);

        // First edit + export.
        fs::write(r1.join("Base.java"), "class Base { int x = 1; }\n").unwrap();
        let (exp1, _) = execute_patch_export(&att, &[], &[]).unwrap();
        assert_eq!(exp1["changed"], true);

        // Simulate fixing a `verify` failure in r2 and re-exporting in the SAME round:
        // must include BOTH r1 and r2 edits while still excluding `OtherWorker.java`!
        fs::write(r2.join("NewSrv.java"), "class NewSrv {}\n").unwrap();
        let (exp2, _) = execute_patch_export(&att, &[], &[]).unwrap();
        let patch_txt = fs::read_to_string(attempt_patch_path(&att)).unwrap();
        assert!(patch_txt.contains("int x = 1") && patch_txt.contains("class NewSrv"), "{patch_txt}");
        assert!(!patch_txt.contains("OtherWorker"), "leaked pre-existing dirty file: {patch_txt}");
        assert_eq!(exp2["files"].as_array().unwrap().len(), 2);

        super::super::review_patch::delete_attempt_patch_files(&[att]);
        let _ = fs::remove_dir_all(root);
    }
}
