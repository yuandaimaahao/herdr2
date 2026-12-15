//! Role access guardrails: dirty baseline snapshotting, file-scope matching, and violation checks.

use super::crypto::sha256_hex;
use super::types::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

const PLAIN_DIR_MAX_FILES: usize = 32_768;

pub(super) const DIFF_CACHE_EXCLUDES: [&str; 6] = [
    ":(exclude)**/__pycache__/**",
    ":(exclude)**/*.pyc",
    ":(exclude)**/*.pyo",
    ":(exclude)**/.pytest_cache/**",
    ":(exclude)**/.mypy_cache/**",
    ":(exclude)**/.ruff_cache/**",
];

#[derive(Clone, Debug, Default)]
pub struct DirtyBaseline {
    pub is_git: bool,
    pub is_external: bool,
    pub hashes: BTreeMap<String, String>,
    pub tree_sha: Option<String>,
    pub truncated: bool,
}

/// Captures pre-existing dirty/untracked file hashes and an index-free Git working-tree SHA
/// before a worker starts executing an attempt.
pub fn capture_dirty_baseline(cwd: &str) -> DirtyBaseline {
    if super::integrate::is_external(cwd)
        && let Some(external_diff) = super::integrate::provider_status(cwd, cwd, true)
    {
        return DirtyBaseline {
            is_git: false,
            is_external: true,
            hashes: external_diff.file_hashes,
            tree_sha: external_diff.tree_sha,
            truncated: false,
        };
    }
    if is_git_repo(cwd) {
        let mut hashes = BTreeMap::new();
        for rel in git_status_paths(cwd) {
            hashes.insert(rel.clone(), file_digest_or_tombstone(Path::new(cwd).join(&rel)));
        }
        let tree_sha = compute_git_working_tree_sha(cwd);
        DirtyBaseline { is_git: true, is_external: false, hashes, tree_sha, truncated: false }
    } else {
        let (hashes, truncated) = scan_plain_dir_hashes(Path::new(cwd));
        DirtyBaseline { is_git: false, is_external: false, hashes, tree_sha: None, truncated }
    }
}

/// Computes a side-effect-free Git tree SHA of `cwd` (including unstaged edits and non-ignored
/// untracked files, excluding ephemeral bytecode caches) using a temporary `GIT_INDEX_FILE` so
/// the repository's real `.git/index` is never mutated.
pub(crate) fn compute_git_working_tree_sha(cwd: &str) -> Option<String> {
    let git_dir_out = super::bg_std_command("git").args(["-C", cwd, "rev-parse", "--git-dir"]).output().ok()?;
    if !git_dir_out.status.success() {
        return None;
    }
    struct TempIdx(std::path::PathBuf);
    impl Drop for TempIdx {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let idx_path = std::env::temp_dir().join(format!("drove-idx-{}", super::crypto::rand_id("t")));
    let _ = std::fs::remove_file(&idx_path);
    let _guard = TempIdx(idx_path.clone());

    let has_head = super::bg_std_command("git")
        .args(["-C", cwd, "rev-parse", "--verify", "HEAD"])
        .output()
        .is_ok_and(|o| o.status.success());
    if has_head {
        let _ = super::bg_std_command("git")
            .args(["-C", cwd, "read-tree", "HEAD"])
            .env("GIT_INDEX_FILE", &idx_path)
            .output();
    }
    let mut add_cmd = super::bg_std_command("git");
    add_cmd.args(["-C", cwd, "add", "-A", "--", "."]);
    add_cmd.args(DIFF_CACHE_EXCLUDES);
    add_cmd.env("GIT_INDEX_FILE", &idx_path);
    if !add_cmd.output().is_ok_and(|o| o.status.success()) {
        return None;
    }
    let out =
        super::bg_std_command("git").args(["-C", cwd, "write-tree"]).env("GIT_INDEX_FILE", &idx_path).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

/// Returns workspace-relative paths touched since `baseline`.
pub fn diff_touched_paths(cwd: &str, baseline: &DirtyBaseline) -> Vec<String> {
    if (baseline.is_external || super::integrate::is_external(cwd))
        && let Some(external_diff) = super::integrate::provider_status(cwd, cwd, true)
    {
        let mut all: BTreeSet<String> = external_diff.file_hashes.keys().cloned().collect();
        for prev in baseline.hashes.keys() {
            all.insert(prev.clone());
        }
        let mut touched = Vec::new();
        for rel in all {
            if baseline.hashes.get(&rel) != external_diff.file_hashes.get(&rel) {
                touched.push(rel);
            }
        }
        return touched;
    }
    if baseline.is_git || is_git_repo(cwd) {
        let current_paths = git_status_paths(cwd);
        let mut all: BTreeSet<String> = current_paths.into_iter().collect();
        for prev in baseline.hashes.keys() {
            all.insert(prev.clone());
        }
        let mut touched = Vec::new();
        for rel in all {
            let now_hash = file_digest_or_tombstone(Path::new(cwd).join(&rel));
            let in_git_now = Path::new(cwd).join(&rel).exists() || baseline.hashes.contains_key(&rel);
            match baseline.hashes.get(&rel) {
                None => {
                    if in_git_now {
                        touched.push(rel);
                    }
                }
                Some(prev_hash) => {
                    if prev_hash != &now_hash {
                        touched.push(rel);
                    }
                }
            }
        }
        touched
    } else {
        let (current, cur_truncated) = scan_plain_dir_hashes(Path::new(cwd));
        let any_truncated = baseline.truncated || cur_truncated;
        let mut touched = Vec::new();
        for (rel, cur_hash) in &current {
            match baseline.hashes.get(rel) {
                Some(prev_hash) if prev_hash == cur_hash => {}
                None if baseline.truncated => {
                    // File was beyond the baseline scan cap; compare against current disk state only if newly modified is unknown.
                    // Conservatively skip only if baseline was truncated and file existed before; otherwise check directly.
                    touched.push(rel.clone());
                }
                _ => touched.push(rel.clone()),
            }
        }
        for (rel, prev_hash) in &baseline.hashes {
            if !current.contains_key(rel) {
                if any_truncated {
                    // When scan hit the cap, check the actual file on disk instead of falsely assuming deletion.
                    let disk_hash = file_digest_or_tombstone(Path::new(cwd).join(rel));
                    if &disk_hash != prev_hash {
                        touched.push(rel.clone());
                    }
                } else {
                    touched.push(rel.clone());
                }
            }
        }
        touched.sort();
        touched.dedup();
        touched
    }
}

/// Checks whether `touched` paths violate `role_cfg.access` (`Readonly` or `ScopedWrite`).
/// Returns offending file paths when violated.
pub fn find_scope_violations(role_cfg: &RoleConfig, touched: &[String]) -> Vec<String> {
    let mode = role_cfg.access.unwrap_or(RoleAccessMode::Writable);
    match mode {
        RoleAccessMode::Writable => Vec::new(),
        RoleAccessMode::Readonly => touched.to_vec(),
        RoleAccessMode::ScopedWrite => {
            if role_cfg.allowed_paths.is_empty() {
                return touched.to_vec();
            }
            touched
                .iter()
                .filter(|rel| {
                    let alt = crate::worktree::provider::logical_path(rel);
                    !role_cfg
                        .allowed_paths
                        .iter()
                        .any(|pat| matches_glob(pat, rel) || (alt != rel.as_str() && matches_glob(pat, alt)))
                })
                .cloned()
                .collect()
        }
    }
}

/// Validates a task-level `strictFiles` scope: entries must be non-empty,
/// repository-relative paths or globs. Absolute paths, `..` segments and blank entries
/// are rejected so the scope can never silently widen or escape the repository.
pub fn validate_strict_files_scope(files: &[String]) -> Result<(), String> {
    if files.is_empty() {
        return Err("strictFiles requires a non-empty files list".into());
    }
    for raw in files {
        let entry = raw.trim().replace('\\', "/");
        if entry.is_empty() {
            return Err("strictFiles files entries must be non-empty".into());
        }
        if entry.starts_with('/') || entry.len() >= 2 && entry.as_bytes()[1] == b':' {
            return Err(format!("strictFiles entry {raw:?} must be repository-relative, not absolute"));
        }
        if entry.split('/').any(|seg| seg == "..") {
            return Err(format!("strictFiles entry {raw:?} must not contain `..` segments"));
        }
    }
    Ok(())
}

/// Strict-mode glob: like the role matcher but `**/` only consumes complete path
/// components, so `**/foo` matches `foo` and `a/foo` but never `notfoo`, and a plain
/// `*` never crosses `/`. The path is matched char-for-char verbatim (no trimming or
/// rewriting); only the pattern is normalized. Memoized on (pattern, path) indices so
/// adversarial inputs stay linear-ish instead of blowing up the backtracking.
fn strict_glob_match(pat: &str, path: &str) -> bool {
    let pat: Vec<char> = pat.trim().trim_start_matches("./").replace('\\', "/").chars().collect();
    let p: Vec<char> = path.chars().collect();
    if pat.is_empty() {
        return false;
    }
    let mut seen = vec![vec![false; p.len() + 1]; pat.len() + 1];
    let mut stack = vec![(0usize, 0usize)];
    while let Some((pi, si)) = stack.pop() {
        if pi == pat.len() {
            if si == p.len() {
                return true;
            }
            continue;
        }
        if seen[pi][si] {
            continue;
        }
        seen[pi][si] = true;
        if pat[pi] == '*' && pat.get(pi + 1) == Some(&'*') {
            let mut next = pi + 2;
            if pat.get(next) == Some(&'/') {
                next += 1;
            }
            if next == pat.len() {
                return true;
            }
            stack.push((next, si));
            for (i, &c) in p[si..].iter().enumerate() {
                if c == '/' {
                    stack.push((next, si + i + 1));
                }
            }
        } else if pat[pi] == '*' {
            for end in si..=p.len() {
                if p[si..end].contains(&'/') {
                    break;
                }
                stack.push((pi + 1, end));
            }
        } else if pat[pi] == '?' {
            if si < p.len() && p[si] != '/' {
                stack.push((pi + 1, si + 1));
            }
        } else if si < p.len() && p[si] == pat[pi] {
            stack.push((pi + 1, si + 1));
        }
    }
    false
}

/// Task-level `strictFiles` enforcement: the cumulative changed paths a delivery pins must
/// all fall inside the configured `files` paths/globs (intersected with role checks by
/// construction — both must pass). Actual repository paths are matched verbatim — no
/// provider logical-path rewriting narrows or widens the scope. Returns the out-of-scope
/// paths for rejection; callers preserve the edits so the worker can correct them.
pub fn strict_files_violations(files: &[String], touched: &[String]) -> Vec<String> {
    touched.iter().filter(|rel| !files.iter().any(|pat| strict_glob_match(pat, rel))).cloned().collect()
}

#[cfg(test)]
mod strict_files_tests {
    use super::*;

    #[test]
    fn double_star_consumes_complete_components_only() {
        assert!(strict_glob_match("**/foo.rs", "foo.rs"));
        assert!(strict_glob_match("**/foo.rs", "a/foo.rs"));
        assert!(strict_glob_match("**/foo.rs", "a/b/foo.rs"));
        assert!(!strict_glob_match("**/foo.rs", "notfoo.rs"), "`**/` must not split mid-component");
        assert!(!strict_glob_match("**/foo.rs", "a/notfoo.rs"));
        assert!(strict_glob_match("src/**", "src/a/b.rs"));
        assert!(!strict_glob_match("src/*.rs", "src/a/b.rs"), "single `*` must not cross `/`");
        assert!(strict_glob_match("src/*.rs", "src/a.rs"));
        assert!(strict_glob_match("src/**/x*.rs", "src/a/xb.rs"));
    }

    #[test]
    fn strict_scope_matches_actual_paths_without_logical_rewriting() {
        // Ordinary Git paths are used verbatim: an `aosp/` prefix never collapses.
        assert_eq!(strict_files_violations(&["aosp/x.rs".into()], &["aosp/x.rs".into()]), Vec::<String>::new());
        assert_eq!(
            strict_files_violations(&["x.rs".into()], &["aosp/x.rs".into()]),
            vec!["aosp/x.rs".to_string()],
            "provider logical-path stripping must not leak into strict task scopes"
        );
        assert_eq!(
            strict_files_violations(&["src/**".into(), "docs/*.md".into()], &["src/a.rs".into(), "README.md".into()]),
            vec!["README.md".to_string()]
        );
        assert_eq!(strict_files_violations(&["**/*_test.rs".into()], &["a/b_test.rs".into()]), Vec::<String>::new());
    }

    #[test]
    fn strict_scope_validation_rejects_unsafe_entries() {
        assert!(validate_strict_files_scope(&[]).is_err());
        assert!(validate_strict_files_scope(&["  ".into()]).is_err());
        assert!(validate_strict_files_scope(&["/etc/passwd".into()]).is_err());
        assert!(validate_strict_files_scope(&["C:/win/path".into()]).is_err());
        assert!(validate_strict_files_scope(&["a/../../b".into()]).is_err());
        assert!(validate_strict_files_scope(&["src/**".into(), "docs/*.md".into()]).is_ok());
    }
}

/// Shared guard for every strictFiles enforcement point (worker done, exec completion,
/// coordinator takeover verify). One code and message shape; edits are preserved for
/// correction, never auto-deleted.
pub(super) fn check_strict_files(task: &Task, touched: &[String], action: &str) -> Result<(), super::http::ApiErr> {
    if task.strict_files != Some(true) {
        return Ok(());
    }
    let violations = strict_files_violations(&task.files, touched);
    if violations.is_empty() {
        return Ok(());
    }
    Err(super::http::ApiErr::new(
        422,
        "strict_files_violation",
        format!(
            "Task `{}` strictFiles scope excludes: {}. Revert or move these edits (they are preserved) before {}.",
            task.key,
            violations.join(", "),
            action
        ),
    ))
}

/// Evaluates candidate target file paths from a pre-execution tool call (`ACP request_permission`
/// or CLI `PreToolUse` hook) against `access` and `allowed_paths` anchored at `workspace_cwd`.
/// Returns `Err(reason)` immediately if any target path is out-of-bounds.
pub fn check_pre_tool_paths(
    workspace_cwd: &str,
    access: RoleAccessMode,
    allowed_paths: &[String],
    candidate_paths: &[String],
) -> Result<(), String> {
    match access {
        RoleAccessMode::Writable => Ok(()),
        RoleAccessMode::Readonly => {
            if candidate_paths.is_empty() {
                Err("Blocked by Drove readonly role guardrail: workspace mutations are prohibited.".into())
            } else {
                Err(format!("Blocked by Drove readonly role guardrail: cannot modify {}.", candidate_paths.join(", ")))
            }
        }
        RoleAccessMode::ScopedWrite => {
            if candidate_paths.is_empty() {
                return Ok(());
            }
            if allowed_paths.is_empty() {
                return Err("Blocked by Drove scoped_write guardrail: allowedPaths is empty.".into());
            }
            let root = Path::new(workspace_cwd);
            let ext_roots = crate::worktree::provider::external_roots(root);
            let mut violations = Vec::new();
            for raw in candidate_paths {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.split(['/', '\\']).any(|segment| segment == "..") {
                    violations.push(trimmed.to_string());
                    continue;
                }
                let p = Path::new(trimmed);
                let rel_opt = if p.is_absolute() {
                    p.strip_prefix(root)
                        .ok()
                        .map(|r| r.to_string_lossy().replace('\\', "/"))
                        .or_else(|| strip_authorized_external_root(trimmed, &ext_roots))
                } else {
                    let norm = trimmed.trim_start_matches("./").replace('\\', "/");
                    if norm.starts_with("../") || norm == ".." { None } else { Some(norm) }
                };
                match rel_opt {
                    None => violations.push(trimmed.to_string()),
                    Some(rel) => {
                        let alt = crate::worktree::provider::logical_path(&rel);
                        let matched = allowed_paths
                            .iter()
                            .any(|pat| matches_glob(pat, &rel) || (alt != rel && matches_glob(pat, alt)));
                        if !matched {
                            violations.push(rel);
                        }
                    }
                }
            }
            if violations.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "Blocked by Drove scoped_write guardrail: [{}] is outside allowedPaths [{}]. Only edit files matching allowedPaths.",
                    violations.join(", "),
                    allowed_paths.join(", ")
                ))
            }
        }
    }
}

/// Extracts candidate target file paths from an ACP `session/request_permission` or CLI `PreToolUse` JSON payload.
pub fn extract_tool_target_paths(payload: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |s: &str| {
        let t = s.trim();
        if !t.is_empty() && !out.iter().any(|e| e == t) {
            out.push(t.to_string());
        }
    };

    if let Some(tc) = payload.get("toolCall") {
        if let Some(locs) = tc.get("locations").and_then(serde_json::Value::as_array) {
            for loc in locs {
                if let Some(s) = loc.as_str() {
                    push(s);
                } else if let Some(p) = loc.get("path").or_else(|| loc.get("uri")).and_then(serde_json::Value::as_str) {
                    push(p.strip_prefix("file://").unwrap_or(p));
                }
            }
        }
        if let Some(inp) = tc.get("rawInput").or_else(|| tc.get("input")) {
            collect_input_paths(inp, &mut push);
        }
    }
    if let Some(inp) = payload.get("tool_input").or_else(|| payload.get("input")) {
        collect_input_paths(inp, &mut push);
    }
    out
}

fn collect_input_paths(inp: &serde_json::Value, push: &mut impl FnMut(&str)) {
    let Some(obj) = inp.as_object() else { return };
    for key in [
        "file_path",
        "filePath",
        "path",
        "Path",
        "target_file",
        "TargetFile",
        "notebook_path",
        "remote_path",
        "destination",
        "old_path",
        "new_path",
    ] {
        if let Some(s) = obj.get(key).and_then(serde_json::Value::as_str) {
            push(s);
        }
    }
    if let Some(files) = obj.get("files").and_then(serde_json::Value::as_array) {
        for f in files {
            if let Some(s) = f.as_str() {
                push(s);
            } else if let Some(s) = f.get("path").or_else(|| f.get("file_path")).and_then(serde_json::Value::as_str) {
                push(s);
            }
        }
    }
}

fn strip_authorized_external_root(raw_path: &str, roots: &[(String, String)]) -> Option<String> {
    let norm = raw_path.trim().replace('\\', "/");
    if norm.split('/').any(|seg| seg == "..") {
        return None;
    }
    for (prefix, rel_prefix) in roots {
        if let Some(rest) = norm.strip_prefix(prefix.as_str())
            && let Some(after_slash) = rest.strip_prefix('/')
        {
            let clean = after_slash.trim_matches('/');
            if clean.is_empty() {
                continue;
            }
            return Some(if rel_prefix.is_empty() { clean.to_string() } else { format!("{rel_prefix}/{clean}") });
        }
    }
    None
}

/// Resolved launch access parameters for a Drove worker: converts `reviewer` + `Readonly` into
/// `prompt-readonly` (`ApproveAll`, writable OS sandbox so remote MCPs & diagnostics run freely)
/// while keeping `researcher` (`readonly`) and `ScopedWrite` roles sandboxed.
pub struct DroveLaunchAccess {
    pub sandbox_access: RoleAccessMode,
    pub skip_permissions: bool,
    pub perm_mode: crate::permissions::PermissionMode,
}

pub fn prepare_drove_spawn_access(
    cwd: &str,
    access: RoleAccessMode,
    allowed_paths: &[String],
    labels: &mut BTreeMap<String, String>,
    env: &mut BTreeMap<String, String>,
    restart_env: &mut BTreeMap<String, String>,
) -> DroveLaunchAccess {
    let is_reviewer = labels.get("drove.role").is_some_and(|r| r.trim().eq_ignore_ascii_case("reviewer"));
    // Restricted reviewers bypass the prompt-readonly exception: the permission gate
    // denies writes (ApproveReads) and no permissions are skipped.
    let restricted = labels.get("drove.restricted").is_some_and(|v| v == "1");
    let prompt_ro_rev = is_reviewer && access == RoleAccessMode::Readonly && !restricted;
    let sandbox_access = if prompt_ro_rev { RoleAccessMode::Writable } else { access };
    let skip_permissions = !restricted && (prompt_ro_rev || access == RoleAccessMode::Writable);
    let access_str = if prompt_ro_rev {
        "prompt-readonly"
    } else {
        match access {
            RoleAccessMode::Readonly => "readonly",
            RoleAccessMode::ScopedWrite => "scoped_write",
            RoleAccessMode::Writable => "writable",
        }
    };
    if is_reviewer {
        env.insert("H2_DROVE_ROLE".into(), "reviewer".into());
        env.insert("H2_PAIR_ROLE".into(), "reviewer".into());
        restart_env.insert("H2_DROVE_ROLE".into(), "reviewer".into());
        restart_env.insert("H2_PAIR_ROLE".into(), "reviewer".into());
    }
    env.insert("H2_DROVE_ACCESS".into(), access_str.into());
    env.insert("H2_DROVE_WORK_CWD".into(), cwd.to_string());
    restart_env.insert("H2_DROVE_ACCESS".into(), access_str.into());
    restart_env.insert("H2_DROVE_WORK_CWD".into(), cwd.to_string());
    labels.insert("drove.access".into(), access_str.into());
    if !allowed_paths.is_empty()
        && let Ok(aj) = serde_json::to_string(allowed_paths)
    {
        env.insert("H2_DROVE_ALLOWED_PATHS".into(), aj.clone());
        restart_env.insert("H2_DROVE_ALLOWED_PATHS".into(), aj.clone());
        labels.insert("drove.allowed_paths".into(), aj);
    }
    let perm_mode = match (prompt_ro_rev, access) {
        (false, RoleAccessMode::Readonly) => crate::permissions::PermissionMode::ApproveReads,
        _ => crate::permissions::PermissionMode::ApproveAll,
    };
    DroveLaunchAccess { sandbox_access, skip_permissions, perm_mode }
}

/// Matches a relative path (`a/b/c.rs`) against a gitignore-like glob (`src/**`, `tests/*.rs`, `*.md`).
pub fn matches_glob(pattern: &str, path: &str) -> bool {
    let pat = pattern.trim().trim_start_matches("./").replace('\\', "/");
    let p = path.trim().trim_start_matches("./").replace('\\', "/");
    if pat.is_empty() {
        return false;
    }
    let pat_chars: Vec<char> = pat.chars().collect();
    let path_chars: Vec<char> = p.chars().collect();
    glob_match_chars(&pat_chars, &path_chars)
}

fn glob_match_chars(pat: &[char], path: &[char]) -> bool {
    if pat.is_empty() {
        return path.is_empty();
    }
    if pat.len() >= 2 && pat[0] == '*' && pat[1] == '*' {
        // Consume `**/` or `**`.
        let mut next_pat = &pat[2..];
        if next_pat.first() == Some(&'/') {
            next_pat = &next_pat[1..];
        }
        if glob_match_chars(next_pat, path) {
            return true;
        }
        for i in 0..path.len() {
            if glob_match_chars(next_pat, &path[i + 1..]) {
                return true;
            }
        }
        return false;
    }
    match pat[0] {
        '*' => {
            if glob_match_chars(&pat[1..], path) {
                return true;
            }
            let mut i = 0;
            while i < path.len() && path[i] != '/' {
                if glob_match_chars(&pat[1..], &path[i + 1..]) {
                    return true;
                }
                i += 1;
            }
            false
        }
        '?' => !path.is_empty() && path[0] != '/' && glob_match_chars(&pat[1..], &path[1..]),
        c => !path.is_empty() && path[0] == c && glob_match_chars(&pat[1..], &path[1..]),
    }
}

/// Returns true for ephemeral bytecode/test cache files and directories that must not
/// trigger role scope violations or pollute worktree snapshots/patches.
pub(super) fn is_ephemeral_cache_path(rel: &str) -> bool {
    let norm = rel.trim_start_matches("./").replace('\\', "/");
    if norm.ends_with(".pyc") || norm.ends_with(".pyo") {
        return true;
    }
    norm.split('/').any(|seg| matches!(seg, "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache"))
}

fn is_git_repo(cwd: &str) -> bool {
    super::bg_std_command("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(cwd)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn git_status_paths(cwd: &str) -> Vec<String> {
    let Ok(out) =
        super::bg_std_command("git").args(["status", "--porcelain=v1", "-z", "-uall"]).current_dir(cwd).output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let mut paths = Vec::new();
    let mut it = out.stdout.split(|b| *b == 0);
    while let Some(rec) = it.next() {
        if rec.len() < 4 {
            continue;
        }
        let code = &rec[..2];
        let rel = String::from_utf8_lossy(&rec[3..]).replace('\\', "/");
        if !(rel.is_empty() || (code == b"??" && is_ephemeral_cache_path(&rel))) {
            paths.push(rel);
        }
        if (code[0] == b'R' || code[0] == b'C')
            && let Some(orig) = it.next()
        {
            let o = String::from_utf8_lossy(orig).replace('\\', "/");
            if !o.is_empty() {
                paths.push(o);
            }
        }
    }
    paths
}

fn file_digest_or_tombstone(path: impl AsRef<Path>) -> String {
    match std::fs::read(path) {
        Ok(bytes) => sha256_hex(&bytes),
        Err(_) => "<deleted>".into(),
    }
}

fn is_ignored_plain_dir_name(name: &str) -> bool {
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
            | ".tox"
            | "coverage"
    )
}

fn scan_plain_dir_hashes(root: &Path) -> (BTreeMap<String, String>, bool) {
    let mut out = BTreeMap::new();
    let mut queue = VecDeque::from([root.to_path_buf()]);
    while let Some(dir) = queue.pop_front() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let p = entry.path();
            let name = entry.file_name();
            let ns = name.to_string_lossy();
            if is_ignored_plain_dir_name(ns.as_ref()) {
                continue;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                queue.push_back(p);
            } else if ft.is_file()
                && let Ok(rel) = p.strip_prefix(root)
            {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if is_ephemeral_cache_path(&rel_str) {
                    continue;
                }
                out.insert(rel_str, file_digest_or_tombstone(&p));
                if out.len() >= PLAIN_DIR_MAX_FILES {
                    return (out, true);
                }
            }
        }
    }
    (out, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_tests_and_wildcard_subtrees() {
        assert!(matches_glob("tests/**", "tests/unit/foo.rs"));
        assert!(matches_glob("tests/**/*.rs", "tests/foo.rs"));
        assert!(matches_glob("*.test.ts", "foo.test.ts"));
        assert!(!matches_glob("*.test.ts", "src/foo.test.ts"));
        assert!(!matches_glob("docs/**", "src/lib.rs"));
    }

    #[test]
    fn ephemeral_cache_paths_are_detected() {
        assert!(is_ephemeral_cache_path("src/__pycache__/kvstore.cpython-312.pyc"));
        assert!(is_ephemeral_cache_path("./tests/__pycache__/"));
        assert!(is_ephemeral_cache_path(".pytest_cache/v/cache/nodeids"));
        assert!(is_ephemeral_cache_path("foo.pyo"));
        assert!(!is_ephemeral_cache_path("src/kvstore.py"));
        assert!(!is_ephemeral_cache_path("tests/test_kvstore.py"));
    }

    #[test]
    fn plain_dir_scan_ignores_build_and_venv_dirs() {
        let tmp = std::env::temp_dir().join(format!("herdr2-plain-scan-{}", super::super::crypto::rand_id("t")));
        std::fs::create_dir_all(tmp.join(".venv/lib")).unwrap();
        std::fs::create_dir_all(tmp.join("dist")).unwrap();
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("src/main.rs"), "fn main() {}\n").unwrap();
        let baseline = capture_dirty_baseline(tmp.to_str().unwrap());
        assert!(!baseline.is_git);

        // Creating files inside ignored `.venv/` or `dist/` must not register as touched workspace files.
        std::fs::write(tmp.join(".venv/lib/site.py"), "x = 1\n").unwrap();
        std::fs::write(tmp.join("dist/bundle.js"), "console.log(1);\n").unwrap();
        assert!(diff_touched_paths(tmp.to_str().unwrap(), &baseline).is_empty());

        std::fs::write(tmp.join("src/main.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
        assert_eq!(diff_touched_paths(tmp.to_str().unwrap(), &baseline), vec!["src/main.rs"]);
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn pre_tool_path_guard_blocks_out_of_scope_and_allows_scoped_paths() {
        let allowed = vec!["tests/**".to_string(), "**/*_test.rs".to_string()];
        assert!(
            check_pre_tool_paths("/repo", RoleAccessMode::ScopedWrite, &allowed, &["/repo/tests/api.rs".into()])
                .is_ok()
        );
        assert!(
            check_pre_tool_paths("/repo", RoleAccessMode::ScopedWrite, &allowed, &["src/foo_test.rs".into()]).is_ok()
        );
        let err = check_pre_tool_paths("/repo", RoleAccessMode::ScopedWrite, &allowed, &["/repo/src/lib.rs".into()])
            .unwrap_err();
        assert!(err.contains("outside allowedPaths"));

        let ro_err =
            check_pre_tool_paths("/repo", RoleAccessMode::Readonly, &[], &["tests/api.rs".into()]).unwrap_err();
        assert!(ro_err.contains("readonly"));

        let payload = serde_json::json!({
            "toolCall": {
                "kind": "edit",
                "locations": [{ "path": "/repo/src/lib.rs" }],
                "rawInput": { "file_path": "/repo/src/main.rs" }
            }
        });
        assert_eq!(extract_tool_target_paths(&payload), vec!["/repo/src/lib.rs", "/repo/src/main.rs"]);
    }

    #[cfg(unix)]
    #[test]
    fn aosp_provider_baseline_and_diff_touched_paths_use_harness_diff() {
        use std::os::unix::fs::PermissionsExt;

        let base = std::env::temp_dir().join(format!("herdr2-aosp-roles-{}", super::super::crypto::rand_id("t")));
        let bin_dir = base.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let state_file = base.join("state.json");
        std::fs::write(&state_file, r#"{"ok":true,"tree_sha":"t1","changed_files":[],"file_hashes":{},"patch":""}"#)
            .unwrap();
        let script = format!("#!/usr/bin/env bash\ncat {:?}\n", state_file.display().to_string());
        let bin_path = bin_dir.join("harness");
        std::fs::write(&bin_path, script).unwrap();
        let mut perm = std::fs::metadata(&bin_path).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(&bin_path, perm).unwrap();

        let cwd = base.to_str().unwrap();
        let baseline = capture_dirty_baseline(cwd);
        assert!(baseline.is_external);
        assert_eq!(baseline.tree_sha.as_deref(), Some("t1"));
        assert!(diff_touched_paths(cwd, &baseline).is_empty());

        std::fs::write(
            &state_file,
            r#"{"ok":true,"tree_sha":"t2","changed_files":["frameworks/base/Sidebar.java"],"file_hashes":{"frameworks/base/Sidebar.java":"sha_new"},"patch":""}"#,
        )
        .unwrap();
        assert_eq!(diff_touched_paths(cwd, &baseline), vec!["frameworks/base/Sidebar.java"]);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn aosp_buildlink_scoped_write_tester_allows_nested_tests_remote_worktree_paths_and_upgrades_legacy_v1() {
        let tmp = std::env::temp_dir().join(format!("herdr2-aosp-tester-{}", super::super::crypto::rand_id("t")));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join(".harness-target.json"),
            r#"{"mode":"buildlink","profile":"buildlink","remote_root":"/work/aosp.worktrees/drove-wt1","physical_root":"/work/aosp.worktrees/drove-wt1","primary_remote_root":"/work/aosp"}"#,
        )
        .unwrap();
        std::fs::write(
            tmp.join(".harness-worktree.json"),
            r#"{"mode":"buildlink","remote_root":"/work/aosp","remote_worktree":"/work/aosp.worktrees/drove-wt1","repo_worktrees":{"frameworks/base":"/work/aosp.worktrees/drove-wt1/frameworks/base"}}"#,
        )
        .unwrap();

        // Simulate an existing v1 `drove.json` with the legacy 7-item tester globs.
        let mut cfg = DroveConfig::default();
        cfg.roles.get_mut("tester").unwrap().allowed_paths = vec![
            "test/**".into(),
            "tests/**".into(),
            "__tests__/**".into(),
            "**/*.test.*".into(),
            "**/*.spec.*".into(),
            "**/fixtures/**".into(),
            "**/testdata/**".into(),
        ];
        let tester = super::super::config::resolve_role_config(&cfg, "tester").unwrap();

        // AOSP nested Java/Kotlin/C++ test paths pass both post-turn and pre-tool (relative + remote worktree abs paths).
        let ok_touched = vec![
            "frameworks/base/services/tests/servicestests/src/com/android/server/SidebarServiceTest.java".to_string(),
            "cts/tests/tests/view/src/android/view/cts/ViewTest.kt".to_string(),
            "frameworks/native/services/surfaceflinger/tests/Layer_test.cpp".to_string(),
        ];
        assert!(find_scope_violations(&tester, &ok_touched).is_empty());

        let ws = tmp.to_str().unwrap();
        assert!(
            check_pre_tool_paths(
                ws,
                RoleAccessMode::ScopedWrite,
                &tester.allowed_paths,
                &[
                    "/work/aosp.worktrees/drove-wt1/frameworks/base/services/tests/SidebarServiceTest.java".into(),
                    "/work/aosp/cts/tests/tests/view/ViewTest.java".into(),
                    "frameworks/base/services/tests/FooTest.java".into(),
                ],
            )
            .is_ok()
        );

        // Production service code in remote worktree and unrelated remote/host paths are still blocked!
        assert!(
            check_pre_tool_paths(
                ws,
                RoleAccessMode::ScopedWrite,
                &tester.allowed_paths,
                &["/work/aosp.worktrees/drove-wt1/frameworks/base/services/core/SidebarService.java".into()],
            )
            .is_err()
        );
        assert!(
            check_pre_tool_paths(
                ws,
                RoleAccessMode::ScopedWrite,
                &tester.allowed_paths,
                &["/work/other_unrelated_repo/tests/SidebarServiceTest.java".into()],
            )
            .is_err()
        );

        // User-customized `allowed_paths` on `tester` must NOT be overwritten.
        cfg.roles.get_mut("tester").unwrap().allowed_paths = vec!["custom_qa/**".into()];
        let custom_tester = super::super::config::resolve_role_config(&cfg, "tester").unwrap();
        assert_eq!(custom_tester.allowed_paths, vec!["custom_qa/**".to_string()]);

        let _ = std::fs::remove_dir_all(tmp);
    }
}
