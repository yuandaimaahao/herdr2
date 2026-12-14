//! Compatibility only. Versioned workspace providers never use this command dialect.
use super::Blocker;
use super::Status;
use crate::platform::bg_command as bg_std_command;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
pub fn detect(cwd: &str) -> bool {
    Path::new(cwd).join("bin/harness").is_file()
}

fn parse_last_json_object(stdout: &str) -> Option<serde_json::Value> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && val.is_object()
    {
        return Some(val);
    }
    for line in trimmed.lines().rev() {
        let candidate = line.trim();
        if candidate.starts_with('{')
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(candidate)
            && val.is_object()
        {
            return Some(val);
        }
    }
    None
}

/// Invokes `./bin/harness diff --json` on an AOSP harness workspace (or isolated worktree)
/// without mutating `.git/index`. Returns `None` if `cwd` is not an AOSP harness or uses an
/// older template that does not yet implement the `diff` subcommand.
pub fn status(run_cwd: &str, work_cwd: &str, stat_only: bool) -> Option<Status> {
    let base_cwd = if detect(run_cwd) {
        run_cwd
    } else if detect(work_cwd) {
        work_cwd
    } else {
        return None;
    };
    let bin = Path::new(base_cwd).join("bin/harness");
    let mut cmd = bg_std_command(bin);
    cmd.arg("diff").arg("--json");
    if stat_only {
        cmd.arg("--stat-only");
    }
    if !work_cwd.trim().is_empty()
        && (work_cwd != base_cwd || Path::new(work_cwd).join(".harness-worktree.json").is_file())
    {
        cmd.arg("--worktree").arg(work_cwd);
    }
    let out = cmd.current_dir(base_cwd).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val = parse_last_json_object(&String::from_utf8_lossy(&out.stdout))?;
    if val.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        return None;
    }
    let tree_sha = val
        .get("tree_sha")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let changed_files = val
        .get("changed_files")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let mut file_hashes = BTreeMap::new();
    if let Some(obj) = val.get("file_hashes").and_then(serde_json::Value::as_object) {
        for (k, v) in obj {
            if let Some(h) = v.as_str() {
                file_hashes.insert(k.clone(), h.to_string());
            }
        }
    }
    let patch = val.get("patch").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
    let truncated = val.get("truncated").and_then(serde_json::Value::as_bool).unwrap_or(false);
    Some(Status { tree_sha, changed_files, file_hashes, patch, truncated })
}

/// Metadata extracted from `<work_cwd>/.harness-worktree.json` when an AOSP Harness isolated
/// worktree runs in remote `buildlink` mode.
#[derive(Clone, Debug)]
pub struct AospBuildlinkWorktreeMeta {
    pub remote_worktree: String,
    pub remote_root: Option<String>,
    pub repos: Vec<String>,
}

/// Reads `<work_cwd>/.harness-worktree.json` when present and returns remote `buildlink` worktree
/// routing details so Reviewers and path guardrails can resolve `<remote_root>.worktrees/drove-<id>`.
pub fn read_aosp_buildlink_worktree_meta(work_cwd: &str) -> Option<AospBuildlinkWorktreeMeta> {
    let meta_path = Path::new(work_cwd).join(".harness-worktree.json");
    let raw = std::fs::read_to_string(meta_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    if val.get("mode").and_then(serde_json::Value::as_str) != Some("buildlink") {
        return None;
    }
    let remote_worktree = val
        .get("remote_worktree")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let remote_root = val
        .get("remote_root")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let repos = val
        .get("repos")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    Some(AospBuildlinkWorktreeMeta { remote_worktree, remote_root, repos })
}

pub(crate) fn bound(root: &Path) -> bool {
    root.join("bin/harness").is_file()
        && root.join("harness.json").is_file()
        && (root.join("aosp").is_symlink() || root.join(".harness-target.json").is_file())
}

pub(crate) fn supported(root: &Path) -> bool {
    bound(root) && root.join("lib/aosp_harness/candidate.py").is_file()
}

pub(crate) fn invoke<T: serde::de::DeserializeOwned>(root: &Path, args: &[&str]) -> Result<T, String> {
    if !supported(root) {
        return Err("expected an initialized AOSP Harness with candidate support".into());
    }
    let out =
        bg_std_command(root.join("bin/harness")).current_dir(root).args(args).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "Harness {}: {} {}",
            args[0],
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        ));
    }
    let mut data: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("Harness response: {e}"))?;
    if data["ok"] != true {
        return Err("Harness did not confirm success".into());
    }
    if args.starts_with(&["candidate", "create"]) {
        data["target"] = data["feature"].take();
    }
    serde_json::from_value(data).map_err(|e| e.to_string())
}

pub(super) fn prepare(run_cwd: &str, wt_dir: &Path, hints: &[String]) -> Result<(), String> {
    let bin = Path::new(run_cwd).join("bin/harness");
    let mut cmd = bg_std_command(bin);
    cmd.args(["worktree", "add", &wt_dir.display().to_string()]);
    for hint in hints {
        cmd.args(["--hint", hint]);
    }
    let out = cmd.current_dir(run_cwd).output().map_err(|e| format!("spawn harness worktree add: {e}"))?;
    if !out.status.success() {
        return Err(format!("harness worktree add failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

pub(crate) fn merge(run_cwd: &str, wt_dir: &str) -> Result<(Vec<String>, bool), String> {
    let bin = Path::new(run_cwd).join("bin/harness");
    let merge_out = bg_std_command(&bin)
        .args(["worktree", "merge", wt_dir])
        .current_dir(run_cwd)
        .output()
        .map_err(|e| format!("harness merge failed: {e}"))?;
    if !merge_out.status.success() {
        let err_txt = String::from_utf8_lossy(&merge_out.stderr).trim().to_string();
        let detail =
            if err_txt.is_empty() { String::from_utf8_lossy(&merge_out.stdout).trim().to_string() } else { err_txt };
        return Err(format!("Harness worktree merge failed: {detail}"));
    }
    let mut outcome = (vec![], false);
    if let Some(val) = parse_last_json_object(&String::from_utf8_lossy(&merge_out.stdout)) {
        if let Some(arr) = val.get("changed_files").and_then(serde_json::Value::as_array) {
            outcome.0 = arr
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
        }
        outcome.1 = val.get("base_diverged").and_then(serde_json::Value::as_bool).unwrap_or(false);
    }
    let _ = bg_std_command(bin).args(["worktree", "remove", wt_dir]).current_dir(run_cwd).output();
    Ok(outcome)
}

pub(super) fn cleanup(run_cwd: &str, wt_dir: &Path) {
    let bin = Path::new(run_cwd).join("bin/harness");
    let wt_str = wt_dir.display().to_string();
    let out = bg_std_command(&bin).args(["worktree", "remove", "--force", &wt_str]).current_dir(run_cwd).output();
    // Fallback for older aosp-harness templates that do not yet recognize `--force`.
    if let Ok(o) = &out
        && !o.status.success()
    {
        let stderr = String::from_utf8_lossy(&o.stderr);
        if stderr.contains("unrecognized") || stderr.contains("unknown") {
            let _ = bg_std_command(&bin).args(["worktree", "remove", &wt_str]).current_dir(run_cwd).output();
        }
    }
    // Older adapters leave an empty directory. Never delete retained files on a failed release.
    let _ = std::fs::remove_dir(wt_dir);
}

#[allow(clippy::result_large_err)]
pub(super) fn preflight(origin_cwd: &str) -> Result<(), Blocker> {
    let bin = Path::new(origin_cwd).join("bin/harness");
    let Ok(out) = bg_std_command(bin).args(["worktree", "preflight", "--json"]).current_dir(origin_cwd).output() else {
        return Ok(());
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if out.status.success() {
        return Ok(());
    }
    // Gracefully fall back for older aosp-harness templates that lack `worktree preflight`.
    if stderr.contains("invalid choice") || stderr.contains("unrecognized arguments") {
        return Ok(());
    }
    if let Some(val) = parse_last_json_object(&stdout)
        && val.get("ok").and_then(serde_json::Value::as_bool) == Some(false)
    {
        let code = val.get("code").and_then(serde_json::Value::as_str).unwrap_or("aosp_not_ready").to_string();
        let message = val
            .get("message")
            .or_else(|| val.get("error"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("AOSP Harness 工作区未满足并行 Worktree 条件")
            .to_string();
        let fix_hint = val
            .get("fix_hint")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("请先运行 `./bin/harness check` 修复工作区状态后重试。")
            .to_string();
        let op = val.get("op").and_then(serde_json::Value::as_str).map(String::from);
        let files = val
            .get("files")
            .and_then(serde_json::Value::as_array)
            .map(|arr| arr.iter().filter_map(serde_json::Value::as_str).map(String::from).collect())
            .unwrap_or_default();
        return Err(Blocker { code, message, fix_hint, op, files });
    }
    let detail = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
    Err(Blocker {
        code: "aosp_not_ready".into(),
        message: format!("AOSP Harness worktree preflight 失败：{detail}"),
        fix_hint: "请运行 `./bin/harness doctor` 与 `./bin/harness check` 检查源码树绑定及分支状态。".into(),
        op: None,
        files: Vec::new(),
    })
}

pub(super) fn review_hint(run: &str, work: &str) -> Option<String> {
    let bl_wt = read_aosp_buildlink_worktree_meta(work)?;
    let base_root = bl_wt.remote_root.as_deref().unwrap_or("<primary_remote_root>");
    let repos_note = if bl_wt.repos.is_empty() {
        String::new()
    } else {
        format!(" (isolated repo(s): [{}])", bl_wt.repos.join(", "))
    };
    Some(format!(
        "IMPORTANT REMOTE WORKTREE PATH RULE: Candidate changes live on the remote `buildlink` server inside isolated worktree `{}`{repos_note} (local overlay `{}`; your process cwd `{}` binds `buildlink` MCP to base root `{base_root}`). Whenever calling `buildlink` read/search tools (`server_read`, `server_read_many`, `server_search`, `server_find`, `server_ls`, `server_stat`) on an isolated candidate repo, ALWAYS pass `root: \"{}\"` (or full remote path `{}/<repo>/...`) — NEVER omit `root` on isolated repos, which would read unmerged stale files from `{base_root}`.\n",
        bl_wt.remote_worktree,
        work,
        run,
        bl_wt.remote_worktree,
        bl_wt.remote_worktree.trim_end_matches('/'),
    ))
}
pub(super) const PREFIX: &str = "herdr2-wt-harness-";
pub(super) fn managed(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| n.to_string_lossy().starts_with(PREFIX))
}
pub(super) fn marker_id(m: &str) -> Option<&str> {
    m.strip_prefix("harness=")
}
pub(super) fn check_command(cmd: &str) -> bool {
    cmd == "harness:check"
}
pub(super) fn worker_hint() -> &'static str {
    "Read .harness-worktree.json. Use the task's scoped Buildlink tools for remote repositories."
}
pub(super) fn checkout(root: &Path, dir: &Path) -> Result<String, String> {
    if !supported(root) || !dir.join(".harness-worktree.json").is_file() {
        return Err("missing legacy checkout".into());
    }
    Ok(worker_hint().into())
}
pub(super) fn candidate<T: serde::de::DeserializeOwned>(
    root: &Path,
    op: &str,
    id: Option<&str>,
    dir: Option<&Path>,
    from: Option<&str>,
    path: Option<&str>,
) -> Result<T, String> {
    let work = dir.map(|d| d.to_string_lossy());
    let mut args = vec!["candidate", op];
    for (flag, value) in [("--id", id), ("--worktree", work.as_deref()), ("--from-id", from), ("--path", path)] {
        if let Some(value) = value {
            args.extend([flag, value]);
        }
    }
    invoke(root, &args)
}
pub(super) fn verify_command(root: &Path, dir: &Path, id: &str) -> Result<tokio::process::Command, String> {
    if !supported(root) {
        return Err("missing legacy provider".into());
    }
    let mut cmd = crate::platform::bg_tokio_command(root.join("bin/harness"));
    cmd.current_dir(root).args(["candidate", "check", "--id", id, "--worktree"]).arg(dir);
    Ok(cmd)
}
/// Collects `(external_abs_prefix, logical_rel_prefix)` pairs bound to `workspace_root` by an
/// AOSP Harness workspace (`aosp` / `ext/<alias>` symlinks locally, or `.harness-target.json` /
/// `.harness-worktree.json` / `.harness-ext-repos.json` remote `buildlink` roots) so `ScopedWrite`
/// roles passing remote/symlink-resolved absolute paths to `buildlink.server_edit` or file tools
/// are normalized to workspace-relative paths without permitting arbitrary host paths.
pub(super) fn external_roots(workspace_root: &Path) -> Vec<(String, String)> {
    let mut roots: Vec<(String, String)> = Vec::new();
    let mut add = |abs_prefix: &str, rel_prefix: &str| {
        let norm = abs_prefix.trim().replace('\\', "/").trim_end_matches('/').to_string();
        if norm.is_empty() || norm == "/" {
            return;
        }
        let rel = rel_prefix.trim_matches('/').to_string();
        if !roots.iter().any(|(p, _)| p == &norm) {
            roots.push((norm, rel));
        }
    };

    if let Ok(canon_ws) = std::fs::canonicalize(workspace_root) {
        add(&canon_ws.display().to_string(), "");
    }
    let main_root = std::fs::canonicalize(workspace_root.join("bin"))
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| workspace_root.to_path_buf());

    for base in [workspace_root, main_root.as_path()] {
        let aosp_link = base.join("aosp");
        if let Ok(target) = std::fs::read_link(&aosp_link) {
            let resolved = if target.is_absolute() { target } else { base.join(target) };
            add(&resolved.display().to_string(), "");
            if let Ok(canon) = std::fs::canonicalize(&resolved) {
                add(&canon.display().to_string(), "");
            }
        }
        let ext_dir = base.join("ext");
        if let Ok(rd) = std::fs::read_dir(&ext_dir) {
            for entry in rd.flatten() {
                let alias = entry.file_name().to_string_lossy().to_string();
                let p = entry.path();
                if let Ok(target) = std::fs::read_link(&p) {
                    let resolved = if target.is_absolute() { target } else { ext_dir.join(target) };
                    let rel_pref = format!("ext/{alias}");
                    add(&resolved.display().to_string(), &rel_pref);
                    if let Ok(canon) = std::fs::canonicalize(&resolved) {
                        add(&canon.display().to_string(), &rel_pref);
                    }
                }
            }
        }
    }

    let read_json = |p: std::path::PathBuf| -> Option<serde_json::Value> {
        std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok())
    };
    if let Some(target) = read_json(workspace_root.join(".harness-target.json"))
        .or_else(|| read_json(main_root.join(".harness-target.json")))
        && target.get("mode").and_then(serde_json::Value::as_str) == Some("buildlink")
    {
        for key in ["remote_root", "physical_root", "primary_remote_root", "root_arg"] {
            if let Some(s) = target.get(key).and_then(serde_json::Value::as_str)
                && s.starts_with('/')
            {
                add(s, "");
            }
        }
    }
    if let Some(wt_meta) = read_json(workspace_root.join(".harness-worktree.json")) {
        for key in ["remote_worktree", "remote_root", "aosp_worktree"] {
            if let Some(s) = wt_meta.get(key).and_then(serde_json::Value::as_str)
                && s.starts_with('/')
            {
                add(s, "");
            }
        }
        for map_key in ["repo_worktrees", "wt_paths", "repo_paths"] {
            if let Some(obj) = wt_meta.get(map_key).and_then(serde_json::Value::as_object) {
                for (repo_id, val) in obj {
                    if let Some(s) = val.as_str()
                        && s.starts_with('/')
                    {
                        let rel = if let Some(alias) = repo_id.strip_prefix('@') {
                            format!("ext/{alias}")
                        } else {
                            repo_id.clone()
                        };
                        add(s, &rel);
                    }
                }
            }
        }
    }
    if let Some(ext_map) = read_json(workspace_root.join(".harness-ext-repos.json"))
        .or_else(|| read_json(main_root.join(".harness-ext-repos.json")))
        && let Some(obj) = ext_map.as_object()
    {
        for (alias, info) in obj {
            if let Some(s) = info.get("path").and_then(serde_json::Value::as_str)
                && s.starts_with('/')
            {
                add(s, &format!("ext/{alias}"));
            }
        }
    }

    // Match longest (most specific) prefixes first so `<root>.worktrees/drove-wt/repo` beats `<root>`.
    roots.sort_by_key(|r| std::cmp::Reverse(r.0.len()));
    roots
}

/// Resolves `<cwd>/aosp` when it is an external symlink (as in an AOSP Harness workspace) so
/// `Readonly` OS sandboxes (`bwrap` / Seatbelt) also lock the real AOSP source tree read-only.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos", test)), allow(dead_code))]
pub(super) fn readonly_root(cwd_path: &Path) -> Option<PathBuf> {
    let link = cwd_path.join("aosp");
    let meta = std::fs::symlink_metadata(&link).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    let resolved = std::fs::canonicalize(&link).ok()?;
    if !resolved.is_dir() || resolved.parent().is_none() || resolved.starts_with(cwd_path) {
        return None;
    }
    Some(resolved)
}

pub(super) fn logical_path(path: &str) -> &str {
    path.strip_prefix("aosp/").unwrap_or(path)
}

pub(super) fn pair_preflight(root: &Path) -> Result<(), String> {
    invoke::<serde_json::Value>(root, &["worktree", "preflight", "--json"]).map(drop)
}
