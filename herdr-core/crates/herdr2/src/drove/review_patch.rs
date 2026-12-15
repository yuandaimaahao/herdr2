//! Per-attempt incremental `.patch` slot management (local + multi-repo remote `git write-tree`
//! diffs), inline prompt-governed Reviewer prompt assembly, pre-review dirty-file backup/restore,
//! and Core AI (`pair_review_parse`) fallback extraction for free-form reviewer verdicts.

use super::DroveRuntime;
use super::roles::{DirtyBaseline, diff_touched_paths};
use super::store::NewDaemonEvent;
use super::types::*;
use crate::ai::{AiCompleteRequest, AiConversationMode, AiTaskTier};
use crate::runtime::Core;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const PATCH_DIR_NAME: &str = "herdr2-drove-diffs";
const MAX_BACKUP_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_INLINE_REVIEW_PATCH_CHARS: usize = 48_000;

pub fn attempt_patch_dir() -> PathBuf {
    std::env::temp_dir().join(PATCH_DIR_NAME)
}

pub fn attempt_patch_path(attempt_id: &str) -> PathBuf {
    attempt_patch_dir().join(format!("{attempt_id}.patch"))
}

pub fn attempt_ledger_path(attempt_id: &str) -> PathBuf {
    std::env::temp_dir().join(format!("h2-drove-pre-{attempt_id}.tsv"))
}

pub fn attempt_plain_snap_dir(attempt_id: &str) -> PathBuf {
    std::env::temp_dir().join(format!("h2-drove-snap-{attempt_id}"))
}

pub fn attempt_git_obj_dir(attempt_id: &str) -> PathBuf {
    std::env::temp_dir().join(format!("h2-drove-objs-{attempt_id}"))
}

/// Ensures `<sys_temp>/herdr2-drove-diffs` exists (0700 via `platform::private_dir`) and clears
/// any stale `<attempt_id>.patch`, ledger, plain-dir snapshot, or git object quarantine before an attempt runs.
pub fn prepare_attempt_patch_slot(attempt_id: &str) -> PathBuf {
    let dir = attempt_patch_dir();
    let _ = crate::platform::private_dir(&dir);
    let patch_path = dir.join(format!("{attempt_id}.patch"));
    let _ = fs::remove_file(&patch_path);
    let _ = fs::remove_file(attempt_ledger_path(attempt_id));
    let _ = fs::remove_dir_all(attempt_plain_snap_dir(attempt_id));
    let _ = fs::remove_dir_all(attempt_git_obj_dir(attempt_id));
    patch_path
}

/// Atomically writes non-whitespace `patch` text to `path`, returning the saved path string.
pub fn write_patch_file(path: &Path, patch: &str) -> Option<String> {
    let trimmed = patch.trim_end();
    if trimmed.trim().is_empty() {
        return None;
    }
    if let Some(parent) = path.parent() {
        crate::platform::private_dir(parent).ok()?;
    }
    let tmp = path.with_extension(format!("patch.tmp.{}", std::process::id()));
    let mut body = trimmed.to_string();
    body.push('\n');
    fs::write(&tmp, body.as_bytes()).ok()?;
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        fs::write(path, body.as_bytes()).ok()?;
    }
    Some(path.display().to_string())
}

pub fn has_attempt_patch(attempt_id: &str) -> bool {
    read_patch_file_bounded(&attempt_patch_path(attempt_id)).is_some()
}

pub fn peek_attempt_patch_paths(attempt_id: &str) -> Vec<String> {
    read_patch_file_bounded(&attempt_patch_path(attempt_id))
        .map(|p| extract_patch_touched_paths(&p))
        .unwrap_or_default()
}

#[path = "patch_guard.rs"]
pub(crate) mod patch_guard;
pub(super) use self::patch_guard::validate_and_reconcile_worker_patch;
pub use self::patch_guard::{read_patch_excerpt, resolve_task_patch_path};

/// Enforces the single-track programmer-generated `.patch` contract on `worker done` / `drove_finish`:
/// writable/scoped-write tasks MUST export `<attempt_id>.patch` (or explicitly pass `no_changes: true`).
#[allow(dead_code)]
pub(super) fn validate_worker_done_patch(
    role_cfg: &RoleConfig,
    task: &Task,
    attempt_id: &str,
    no_changes: bool,
) -> Result<Vec<String>, super::http::ApiErr> {
    let access = role_cfg.access.unwrap_or(RoleAccessMode::Writable);
    let requires_patch = access != RoleAccessMode::Readonly && task.kind.as_deref() != Some("exec");
    let patch_opt = read_patch_file_bounded(&attempt_patch_path(attempt_id));
    if requires_patch && !no_changes && patch_opt.is_none() {
        return Err(self::patch_guard::missing_patch_err(attempt_id, None));
    }
    Ok(patch_opt.map(|p| extract_patch_touched_paths(&p)).unwrap_or_default())
}

/// Reads and consumes the programmer's exported `.patch` for the current review round, resetting
/// the slot, ledger, and plain snapshot so any subsequent rework round captures a pure per-round delta.
pub fn take_attempt_external_patch_with_status(attempt_id: &str) -> Option<(String, bool)> {
    let patch_path = attempt_patch_path(attempt_id);
    let content = read_patch_file_bounded_with_status(&patch_path);
    let _ = fs::remove_file(&patch_path);
    let _ = fs::remove_file(attempt_ledger_path(attempt_id));
    let _ = fs::remove_dir_all(attempt_plain_snap_dir(attempt_id));
    let _ = fs::remove_dir_all(attempt_git_obj_dir(attempt_id));
    content
}

pub fn take_attempt_external_patch(attempt_id: &str) -> Option<String> {
    take_attempt_external_patch_with_status(attempt_id).map(|(text, _)| text)
}

pub fn read_patch_file_bounded_with_status(path: &Path) -> Option<(String, bool)> {
    let (text, truncated) = crate::pair::patch_file::read_patch_file_bounded_with_status(path)?;
    let trimmed = text.trim_end();
    (!trimmed.trim().is_empty()).then(|| (format!("{trimmed}\n"), truncated))
}

pub fn read_patch_file_bounded(path: &Path) -> Option<String> {
    read_patch_file_bounded_with_status(path).map(|(text, _)| text)
}

pub fn delete_attempt_patch_files(attempt_ids: &[String]) {
    if attempt_ids.is_empty() {
        return;
    }
    let dir = attempt_patch_dir();
    for id in attempt_ids {
        let clean = id.trim();
        if clean.is_empty() || clean.contains('/') || clean.contains('\\') {
            continue;
        }
        let _ = fs::remove_file(dir.join(format!("{clean}.patch")));
        let _ = fs::remove_file(attempt_ledger_path(clean));
        let _ = fs::remove_dir_all(attempt_plain_snap_dir(clean));
        let _ = fs::remove_dir_all(attempt_git_obj_dir(clean));
    }
}

pub fn is_no_workspace_changes(patch: &str) -> bool {
    let t = patch.trim();
    t.is_empty() || t == "No workspace changes"
}

/// Combines local `work_cwd` patch text and any worker-exported remote/external multi-repo patch
/// without leaking the `"No workspace changes"` placeholder when remote edits exist.
pub fn combine_drove_patches(local_patch: &str, external_patch: Option<&str>) -> String {
    let has_local = !is_no_workspace_changes(local_patch);
    let loc = local_patch.trim_end();
    let ext = external_patch.map(str::trim_end).filter(|s| !is_no_workspace_changes(s));
    match (has_local, ext) {
        (true, Some(e)) if loc == e => format!("{loc}\n"),
        (true, Some(e)) => format!("{loc}\n{e}\n"),
        (true, None) => format!("{loc}\n"),
        (false, Some(e)) => format!("{e}\n"),
        (false, None) => "No workspace changes\n".into(),
    }
}

/// Extracts unique ordered touched file paths (including multi-repo `<repo_dir>/<rel_path>`)
/// from a unified diff patch.
pub fn extract_patch_touched_paths(patch: &str) -> Vec<String> {
    if is_no_workspace_changes(patch) {
        return Vec::new();
    }
    crate::pair::patch_file::parse_unified_diff_stats(patch).into_iter().map(|s| s.path).collect()
}

/// Archives any unconsumed external `.patch` written during `attempt_id` (for tasks without an
/// inline `task.review` gate, e.g. upstream tasks feeding a downstream standalone `role: reviewer`
/// task) into Run artifacts and populates `files_modified` with touched remote paths.
pub fn persist_unconsumed_external_patch(
    drove: &DroveRuntime,
    run_id: &str,
    attempt_id: &str,
    files_modified: &mut Option<Vec<String>>,
) -> Option<PathBuf> {
    let ext = take_attempt_external_patch(attempt_id)?;
    let paths = extract_patch_touched_paths(&ext);
    if !paths.is_empty() {
        let list = files_modified.get_or_insert_with(Vec::new);
        for p in paths {
            if !list.iter().any(|existing| existing == &p) {
                list.push(p);
            }
        }
    }
    drove.store.write_artifact(run_id, &format!("attempt-{attempt_id}.patch"), ext.as_bytes()).ok()
}

/// Resolves the on-disk `.patch` artifact path for a completed upstream task when one exists
/// (either from its inline review gate or from `persist_unconsumed_external_patch`).
pub fn resolve_upstream_patch_path(drove: &DroveRuntime, run_id: &str, task: &Task) -> Option<PathBuf> {
    resolve_task_patch_path(&drove.store, run_id, task, None, true)
}

/// Lightweight byte backup of pre-review dirty/untracked files in `cwd` so accidental local
/// mutations by a prompt-governed Reviewer can be surgically reverted per-file without disturbing
/// concurrent sibling tasks in `run.cwd`.
#[derive(Default)]
pub struct ReviewerDirtyBackup {
    files: BTreeMap<String, Option<Vec<u8>>>,
    complete_plain_backup: bool,
}

impl ReviewerDirtyBackup {
    pub fn capture(cwd: &str, baseline: &DirtyBaseline) -> Self {
        let can_backup_all =
            baseline.is_git || baseline.is_external || (!baseline.truncated && baseline.hashes.len() <= 128);
        if !can_backup_all {
            return Self::default();
        }
        let root = Path::new(cwd);
        let mut files = BTreeMap::new();
        for rel in baseline.hashes.keys() {
            let full = root.join(rel);
            let snapshot = match fs::metadata(&full) {
                Ok(m) if m.is_file() && m.len() <= MAX_BACKUP_FILE_BYTES => fs::read(&full).ok(),
                Ok(m) if m.is_file() => return Self::default(),
                _ => None,
            };
            files.insert(rel.clone(), snapshot);
        }
        Self { files, complete_plain_backup: !baseline.is_git && !baseline.is_external }
    }
}

/// Restores ONLY `rogue_paths` inside `cwd` back to their pre-review state (`backup` for files
/// already dirty before review, `git show HEAD:<rel>` for clean tracked files, or removal for
/// newly-created untracked files). Returns `true` if `cwd` has zero remaining rogue diffs.
pub fn restore_rogue_mutations(
    cwd: &str,
    baseline: &DirtyBaseline,
    backup: &ReviewerDirtyBackup,
    rogue_paths: &[String],
) -> bool {
    if rogue_paths.is_empty() {
        return true;
    }
    let root = Path::new(cwd);
    for rel in rogue_paths {
        let target = root.join(rel);
        if let Some(saved_opt) = backup.files.get(rel) {
            match saved_opt {
                Some(bytes) => {
                    if let Some(parent) = target.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    if fs::write(&target, bytes).is_err() {
                        return false;
                    }
                }
                None => remove_path(&target),
            }
        } else if baseline.is_git {
            let head_spec = format!("HEAD:{}", rel.replace('\\', "/"));
            let head_out = super::bg_std_command("git").args(["-C", cwd, "show", &head_spec]).output().ok();
            match head_out {
                Some(out) if out.status.success() => {
                    if let Some(parent) = target.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    if fs::write(&target, &out.stdout).is_err() {
                        return false;
                    }
                }
                _ => remove_path(&target),
            }
        } else if backup.complete_plain_backup {
            remove_path(&target);
        } else {
            return false;
        }
    }
    diff_touched_paths(cwd, baseline).into_iter().all(|p| !rogue_paths.iter().any(|r| r == &p))
}

fn remove_path(p: &Path) {
    if let Ok(meta) = fs::symlink_metadata(p) {
        if meta.is_dir() {
            let _ = fs::remove_dir_all(p);
        } else {
            let _ = fs::remove_file(p);
        }
    }
}

pub struct InlineReviewPromptInput<'a> {
    pub task: &'a Task,
    pub spec: &'a ReviewSpec,
    pub run_cwd: &'a str,
    pub work_cwd: &'a str,
    pub round: u32,
    pub max_rounds: u32,
    pub is_post_handoff: bool,
    /// The reviewer has served other turns in the same conversation.
    pub warm_session: bool,
    pub full_patch_text: &'a str,
    pub delta_patch_text: Option<&'a str>,
    pub full_patch_path: Option<&'a Path>,
    pub delta_patch_path: Option<&'a Path>,
    pub prev_round: Option<&'a AttemptReview>,
    pub unreported_local_files: &'a [String],
    pub patch_truncated: bool,
    /// Explicit note when a rework round has no preserved round baseline and shows cumulative diff.
    pub round_diff_fallback: Option<&'a str>,
    /// The attempt itself is a rework round (starts from an earlier round's result).
    pub rework_attempt: bool,
}

/// Builds the prompt-governed read-only Drove Reviewer prompt, feeding `full_patch_text` on Round 1
/// and the true per-round `delta_patch_text` on Round 2+ along with on-disk `.patch` paths.
pub fn build_inline_review_prompt(inp: &InlineReviewPromptInput<'_>) -> String {
    let criteria_block = inp
        .spec
        .criteria
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|c| format!("\nReview criteria:\n{c}\n"))
        .unwrap_or_default();
    let post_handoff_block = if inp.is_post_handoff {
        "\nPOST-HANDOFF FINAL REVIEW (1/1): The Coordinator directly took over and fixed prior blocking issues. Focus strictly on whether prior blocking issues are resolved; do NOT expand scope with speculative second-order issues.\n"
    } else {
        ""
    };
    let cwd_disambiguation = if inp.work_cwd != inp.run_cwd {
        if let Some(hint) = crate::worktree::provider::review_hint(inp.run_cwd, inp.work_cwd) {
            hint
        } else {
            format!(
                "IMPORTANT PATH RULE: Candidate changes live in isolated worktree `{}` (your process cwd is base repo `{}`). When reading local files or searching symbols, ALWAYS pass absolute paths under `{}/...` — NEVER relative paths (which would read unmerged stale files in `{}`).\n",
                inp.work_cwd, inp.run_cwd, inp.work_cwd, inp.run_cwd
            )
        }
    } else {
        String::new()
    };

    let delta_mode = inp.round > 1 || inp.rework_attempt;
    let (active_patch, active_path, mode_title) = if delta_mode {
        let delta = inp.delta_patch_text.unwrap_or(inp.full_patch_text);
        (
            delta,
            inp.delta_patch_path.or(inp.full_patch_path),
            if inp.round_diff_fallback.is_some() {
                "Author-Exported Round Diff (NOT snapshot-verified)".to_string()
            } else if inp.round > 1 {
                format!("Delta Diff (Round {}/{})", inp.round, inp.max_rounds)
            } else {
                "Rework Attempt Diff (current round only)".to_string()
            },
        )
    } else {
        (inp.full_patch_text, inp.full_patch_path, "Full Diff (Round 1)".to_string())
    };

    let mut patch_files_block = String::new();
    if delta_mode {
        if inp.round > 1 {
            patch_files_block.push_str(&format!(
                "\nREWORK REVIEW (Round {}/{}): Verify whether the prior blocking findings below were genuinely resolved and audit the new delta for regressions; do NOT re-raise resolved findings or add new minor nitpicks on untouched code.\n",
                inp.round, inp.max_rounds
            ));
            if let Some(prev) = inp.prev_round {
                if let Some(fs) = prev.findings.as_ref().filter(|v| !v.is_empty()) {
                    patch_files_block.push_str(&format!("Prior Round {} findings:\n", prev.round));
                    for f in fs.iter().take(12) {
                        patch_files_block.push_str(&format!(
                            "- [{}] {}: {}\n",
                            f.severity.as_deref().unwrap_or("issue"),
                            f.file.as_deref().unwrap_or("*"),
                            f.message
                        ));
                    }
                } else if let Some(sum) = prev.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                    patch_files_block.push_str(&format!("Prior Round {} summary: {sum}\n", prev.round));
                }
            }
        } else {
            patch_files_block.push_str(
                "\nREWORK ATTEMPT REVIEW: This attempt starts from the previous round's result. The patch below is ONLY this attempt's diff from its actual round start (reversions included); use the cumulative candidate patch file for full context. Verify prior blocking findings are resolved and audit this round for regressions; do NOT re-raise resolved findings or add new minor nitpicks on untouched code.\n",
            );
            if let Some(prev) = inp.prev_round {
                if let Some(fs) = prev.findings.as_ref().filter(|v| !v.is_empty()) {
                    patch_files_block.push_str(&format!("Prior Round {} findings:\n", prev.round));
                    for f in fs.iter().take(12) {
                        patch_files_block.push_str(&format!(
                            "- [{}] {}: {}\n",
                            f.severity.as_deref().unwrap_or("issue"),
                            f.file.as_deref().unwrap_or("*"),
                            f.message
                        ));
                    }
                } else if let Some(sum) = prev.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                    patch_files_block.push_str(&format!("Prior Round {} summary: {sum}\n", prev.round));
                }
            }
        }
        if let Some(reason) = inp.round_diff_fallback {
            patch_files_block.push_str(&format!(
                "ROUND DIFF FALLBACK (UNVERIFIED): {reason}. This round's patch below comes from the author export and could not be verified against a preserved round snapshot; the cumulative candidate patch is attached only as a separate file, not substituted as this round's patch.\n"
            ));
        }
        if let Some(dp) = inp.delta_patch_path {
            let label = if inp.round_diff_fallback.is_some() {
                "Author-exported round patch file (unverified against round snapshots)"
            } else if inp.round > 1 {
                "Authoritative delta patch file (THIS rework round ONLY)"
            } else {
                "Authoritative round patch file (THIS rework attempt ONLY)"
            };
            patch_files_block.push_str(&format!("{label}: `{}`\n", dp.display()));
        }
        if let Some(fp) = inp.full_patch_path {
            if inp.round_diff_fallback.is_some() {
                patch_files_block.push_str(&format!(
                    "Cumulative candidate patch file (separate context only, NOT this round's patch): `{}`\n",
                    fp.display()
                ));
            } else {
                patch_files_block
                    .push_str(&format!("Cumulative candidate patch file (since Round 1): `{}`\n", fp.display()));
            }
        }
    } else if let Some(fp) = inp.full_patch_path {
        patch_files_block
            .push_str(&format!("Authoritative incremental patch file (THIS attempt ONLY): `{}`\n", fp.display()));
    }
    if active_path.is_some() {
        patch_files_block.push_str(
            "SCOPE & CONTEXT RULE: Local or remote working trees may contain uncommitted edits from earlier rounds — treat the patch file above as the authoritative boundary of what changed in THIS round (never assume bare `git diff HEAD` equals this round), and read full local/remote source files (e.g. `Read` / `buildlink.server_read`) to audit surrounding locks, caller contracts, and lifecycle.\n",
        );
    }
    if inp.patch_truncated {
        patch_files_block.push_str(
            "⚠ WARNING: Exported `.patch` exceeded the 2 MiB safety cap and was truncated — do NOT assume this diff is complete; inspect touched source files directly.\n",
        );
    }
    if !inp.unreported_local_files.is_empty() {
        let extra: Vec<&str> = inp.unreported_local_files.iter().take(16).map(String::as_str).collect();
        patch_files_block.push_str(&format!(
            "Supervisor note: local workspace also changed outside programmer's reported patch: {} (may be concurrent edit or build side-effect; ignore unless coupled to the task).\n",
            extra.join(", ")
        ));
    }

    let mut patch_preview: String = active_patch.chars().take(MAX_INLINE_REVIEW_PATCH_CHARS).collect();
    if active_patch.chars().count() > MAX_INLINE_REVIEW_PATCH_CHARS {
        let hint_target = active_path.map(|p| format!("read `{}` directly or ", p.display())).unwrap_or_default();
        patch_preview.push_str(&format!(
            "\n... [diff truncated at {MAX_INLINE_REVIEW_PATCH_CHARS} chars; {hint_target}call `drove_context(action=\"read\", target=\"review\")` / `h2 drove worker read review`]"
        ));
    }

    let warm_boundary_block = if inp.warm_session {
        format!(
            "For task `{}` review round {}/{}, re-read the files in `{}`. Ignore earlier conversations and cached file contents. Use the current patch and only the prior findings supplied here.\n",
            inp.task.key, inp.round, inp.max_rounds, inp.work_cwd
        )
    } else {
        String::new()
    };

    format!(
        "You are the independent Drove Reviewer for task `{}` (`{}`).\n\
         STRICTLY READ-ONLY BY CONTRACT: full tool access is enabled so you can freely read local and remote source files across all touched repositories and run read-only diagnostics (`git diff`, `git show`, `git log`, `git blame`, `rg`). NEVER modify, create, delete, stage, or commit any local or remote file, and NEVER run builds, flashes, or state-mutating commands.\n\
         {warm_boundary_block}\
         Candidate workspace: `{}`\n\
         {cwd_disambiguation}Target: {}\nAcceptance: {}\n{criteria_block}{post_handoff_block}{patch_files_block}\n\
         {mode_title}:\n```diff\n{patch_preview}\n```\n\n\
         Reply ONLY with a single JSON object (no other prose if possible):\n\
         {{\"verdict\":\"approve\"|\"changes_requested\",\"summary\":\"...\",\"findings\":[{{\"severity\":\"high\"|\"medium\",\"file\":\"...\",\"message\":\"...\"}}]}}",
        inp.task.key, inp.task.title, inp.work_cwd, inp.task.spec.target, inp.task.spec.acceptance
    )
}

pub fn normalize_review_verdict_token(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "approve" | "approved" | "pass" | "passed" | "ok" | "lgtm" => Some("approve"),
        "changes_requested" | "request_changes" | "reject" | "rejected" | "needs_changes" | "fail" | "failed" => {
            Some("changes_requested")
        }
        _ => None,
    }
}

/// Parses a structured `ReviewVerdict` JSON object when present, ignoring non-verdict prose or placeholders.
pub fn try_parse_review_verdict(raw: &str) -> Option<ReviewVerdict> {
    let normalize = |mut v: ReviewVerdict| -> Option<ReviewVerdict> {
        if v.summary == "..." {
            return None;
        }
        v.verdict = normalize_review_verdict_token(&v.verdict)?.to_string();
        Some(v)
    };
    if let Ok(v) = serde_json::from_str::<ReviewVerdict>(raw.trim())
        && let Some(norm) = normalize(v)
    {
        return Some(norm);
    }
    for (idx, _) in raw.match_indices('{') {
        let mut de = serde_json::Deserializer::from_str(&raw[idx..]).into_iter::<ReviewVerdict>();
        if let Some(Ok(v)) = de.next()
            && let Some(norm) = normalize(v)
        {
            return Some(norm);
        }
    }
    None
}

/// Parses a `ReviewVerdict` JSON object even when surrounded by markdown fences or prose.
pub fn parse_review_verdict(raw: &str) -> ReviewVerdict {
    if let Some(v) = try_parse_review_verdict(raw) {
        return v;
    }
    ReviewVerdict {
        verdict: "changes_requested".into(),
        summary: if raw.trim().is_empty() {
            "Reviewer produced no structured verdict JSON".into()
        } else {
            raw.trim().chars().take(300).collect()
        },
        findings: None,
    }
}

pub(crate) fn capture_candidate_patch(work_cwd: &str, baseline: &DirtyBaseline) -> String {
    if let Some(cur_tree) = git_tree_sha(work_cwd) {
        let base_tree = baseline.tree_sha.clone().or_else(|| {
            super::bg_std_command("git")
                .args(["-C", work_cwd, "rev-parse", "--verify", "HEAD^{tree}"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
        });
        if let Some(base_t) = base_tree {
            if base_t == cur_tree {
                return "No workspace changes\n".into();
            }
            if let Some(diff) = git_diff_trees(work_cwd, &base_t, &cur_tree) {
                if diff.trim().is_empty() {
                    return "No workspace changes\n".into();
                }
                return diff;
            }
        }
    }
    let touched: Vec<String> = diff_touched_paths(work_cwd, baseline)
        .into_iter()
        .filter(|p| !super::roles::is_ephemeral_cache_path(p))
        .collect();
    if touched.is_empty() {
        "No workspace changes\n".into()
    } else {
        format!("Modified files:\n{}\n", touched.join("\n"))
    }
}

pub(crate) fn git_tree_sha(work_cwd: &str) -> Option<String> {
    if super::integrate::is_external(work_cwd)
        && let Some(aosp_diff) = super::integrate::provider_status(work_cwd, work_cwd, true)
    {
        return aosp_diff.tree_sha;
    }
    super::roles::compute_git_working_tree_sha(work_cwd)
}

pub(crate) fn git_diff_trees(work_cwd: &str, a: &str, b: &str) -> Option<String> {
    let mut diff_cmd = super::bg_std_command("git");
    diff_cmd.args(["-C", work_cwd, "diff", a, b, "--", "."]);
    diff_cmd.args(super::roles::DIFF_CACHE_EXCLUDES);
    let out = diff_cmd.output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

/// Core AI Nano-tier fallback (`op = "pair_review_parse"`) used when a reviewer outputs free-form
/// prose instead of strict JSON, preventing false `changes_requested` rejections on prose approvals
/// and preserving structured findings on prose rejections.
pub async fn salvage_review_verdict_ai(
    core: &Arc<Core>,
    run_id: &str,
    task_id: &str,
    raw_reply: &str,
) -> Option<ReviewVerdict> {
    if !core.ai.is_configured() || core.ai.is_circuit_open() || raw_reply.trim().is_empty() {
        return None;
    }
    let lang = super::ai::drove_ai_lang(core, None);
    let user_prompt = crate::ai::prompts::format_op_user_message(
        "pair_review_parse",
        lang,
        &json!({ "reply": raw_reply.trim().chars().take(4000).collect::<String>() }),
    );
    let req = AiCompleteRequest {
        op: "pair_review_parse".into(),
        tier: AiTaskTier::Nano,
        mode: AiConversationMode::StatelessSharedPrefix,
        user_prompt,
        max_tokens: 400,
        timeout: Duration::from_secs(4),
        prompt_cache_bucket: Some(if run_id.trim().is_empty() { "cp".into() } else { format!("run:{run_id}") }),
        ..Default::default()
    };
    let resp = core.ai.complete(req).await.ok()?;
    let in_tok = resp.usage.input_tokens;
    let out_tok = resp.usage.output_tokens;
    let cache_tok = resp.usage.cached_input_tokens;
    if !resp.from_local_cache && (in_tok > 0 || out_tok > 0 || cache_tok > 0) && !run_id.trim().is_empty() {
        let _ = core.drove.store.update_run(run_id, |r| {
            let mut u = r.ai_usage.clone().unwrap_or_default();
            u.calls += 1;
            u.input_tokens += in_tok;
            u.output_tokens += out_tok;
            u.cache_hit_tokens += cache_tok;
            r.ai_usage = Some(u);
        });
        core.drove.store.append_daemon_event(NewDaemonEvent {
            run_id: Some(run_id.to_string()),
            task_id: (!task_id.trim().is_empty()).then(|| task_id.to_string()),
            attempt_id: None,
            worker_id: None,
            message_id: None,
            category: "ai".into(),
            kind: "pair_review_parse".into(),
            status: "ok".into(),
            title: format!("AI review_parse ({})", resp.model),
            detail: None,
            duration_ms: Some(resp.latency_ms),
            tokens: Some(DaemonEventTokens { input: in_tok, output: out_tok, cache_hit: cache_tok }),
            cost: None,
        });
    }
    parse_salvaged_verdict_json(&resp.content, raw_reply)
}

pub fn parse_salvaged_verdict_json(ai_content: &str, raw_reply: &str) -> Option<ReviewVerdict> {
    let obj = crate::ai::client::extract_json_object(ai_content)?;
    let verdict = normalize_review_verdict_token(obj.get("verdict").and_then(Value::as_str)?)?.to_string();
    let summary = obj
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| raw_reply.trim().chars().take(280).collect());
    let mut findings = Vec::new();
    if let Some(arr) = obj.get("findings").and_then(Value::as_array) {
        for f in arr.iter().take(16) {
            let Some(msg) = f.get("message").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let sev = match f.get("severity").and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase()).as_deref()
            {
                Some("blocker" | "high" | "critical") => "high",
                Some("minor" | "low" | "nit") => "low",
                _ => "medium",
            };
            findings.push(ReviewFinding {
                severity: Some(sev.into()),
                file: f.get("file").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(String::from),
                message: msg.to_string(),
            });
        }
    }
    Some(ReviewVerdict { verdict, summary, findings: (!findings.is_empty()).then_some(findings) })
}

pub(super) fn extract_review_verdicts(tasks: &[Task]) -> Vec<Value> {
    let mut out = Vec::new();
    for t in tasks {
        if t.template == Some(true) || matches!(t.status, TaskStatus::Cancelled | TaskStatus::Skipped) {
            continue;
        }
        let Some(data) = t.result.as_ref().and_then(|r| r.data.as_ref()) else {
            continue;
        };
        let raw_verdict = data
            .get("review_status")
            .or_else(|| data.get("reviewStatus"))
            .or_else(|| data.get("verdict"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase());
        if let Some(v) = raw_verdict
            && matches!(v.as_str(), "changes_requested" | "request_changes" | "rejected" | "needs_changes")
        {
            out.push(json!({
                "taskId": t.id,
                "taskKey": t.key,
                "key": t.key,
                "verdict": v,
                "summary": t.result.as_ref().map(|r| r.summary.as_str()).unwrap_or(""),
            }));
        }
    }
    out
}

/// Enforces review completion invariants on `POST /api/runs/<id>/complete` when `force != true`:
/// blocks closing a Run while any non-cancelled/non-skipped task is awaiting user decision,
/// pending Coordinator post-handoff review, or carrying an unresolved `changes_requested` verdict.
pub(super) fn validate_run_review_completion_guard(tasks: &[Task]) -> Result<(), super::http::ApiErr> {
    let active_tasks: Vec<&Task> = tasks
        .iter()
        .filter(|t| t.template != Some(true) && !matches!(t.status, TaskStatus::Cancelled | TaskStatus::Skipped))
        .collect();
    if active_tasks.iter().any(|t| t.review_circuit.as_ref().is_some_and(|rc| rc.awaiting_user_decision)) {
        return Err(super::http::ApiErr::new(
            409,
            "review_circuit_open",
            "run has task(s) in `awaiting_user_decision` after review circuit breaker tripped; report status, divergence, and your recommendation to the user first, then pass `--force` or cancel the task after user approval",
        ));
    }
    if active_tasks.iter().any(|t| {
        t.review_circuit
            .as_ref()
            .is_some_and(|rc| rc.stage == ReviewCircuitStage::HandoffToCoordinator && !rc.post_handoff_review_used)
    }) {
        return Err(super::http::ApiErr::new(
            409,
            "review_handoff_required",
            "run has task(s) in `handoff_to_coordinator` awaiting Coordinator direct fix and post-handoff review (`h2 drove retry <task>`); resolve or pass `--force`",
        ));
    }
    let unresolved = extract_review_verdicts(tasks);
    if !unresolved.is_empty() {
        let keys: Vec<&str> = unresolved.iter().filter_map(|v| v["key"].as_str()).collect();
        return Err(super::http::ApiErr::new(
            409,
            "review_changes_requested",
            format!(
                "run has unresolved review `changes_requested` verdict(s) on [{}]; fix findings and re-run review via `h2 drove retry`, cancel the review task, or pass `--force`",
                keys.join(", ")
            ),
        ));
    }
    Ok(())
}

/// Collects workspace-relative file paths claimed or modified by concurrent sibling tasks sharing
/// the same non-worktree `run.cwd` during `[att.started_at, now]`, excluding any file explicitly
/// declared in `att`'s own `task.files`.
pub(super) fn concurrent_shared_cwd_sibling_files(drove: &DroveRuntime, worker: &Worker, att: &Attempt) -> Vec<String> {
    if worker.worktree.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return Vec::new();
    }
    let own_files: Vec<String> = drove
        .store
        .get_task(&att.task_id)
        .map(|t| t.files.into_iter().map(|f| f.trim().trim_start_matches("./").replace('\\', "/")).collect())
        .unwrap_or_default();
    let workers = drove.store.list_workers(Some(&att.run_id));
    let mut out = Vec::new();
    for t in drove.store.list_tasks(&att.run_id) {
        if t.id == att.task_id || t.template == Some(true) || t.isolation == Isolation::Worktree {
            continue;
        }
        if t.effective_isolation == Some(Isolation::Worktree) {
            continue;
        }
        let overlapped = t.status == TaskStatus::Running
            || (t.status == TaskStatus::Succeeded && t.updated_at.as_str() >= att.started_at.as_str());
        if !overlapped {
            continue;
        }
        let ran_in_wt = t
            .assign
            .as_ref()
            .and_then(|a| a.worker.as_deref())
            .and_then(|wid| workers.iter().find(|w| w.id == wid))
            .is_some_and(|w| w.worktree.as_deref().is_some_and(|s| !s.trim().is_empty()));
        if ran_in_wt {
            continue;
        }
        let modified = t.result.as_ref().and_then(|r| r.files_modified.as_ref()).cloned().unwrap_or_default();
        for raw in t.files.into_iter().chain(modified) {
            let norm = raw.trim().trim_start_matches("./").replace('\\', "/");
            if !norm.is_empty() && !own_files.contains(&norm) && !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    out
}

pub(super) fn extract_review_circuits(tasks: &[Task]) -> Vec<Value> {
    let mut out = Vec::new();
    for t in tasks {
        if t.template == Some(true) || t.status == TaskStatus::Cancelled {
            continue;
        }
        let Some(rc) = &t.review_circuit else {
            continue;
        };
        if rc.stage == ReviewCircuitStage::PostHandoffReview && t.status == TaskStatus::Succeeded {
            continue;
        }
        if matches!(
            rc.stage,
            ReviewCircuitStage::HandoffToCoordinator
                | ReviewCircuitStage::PostHandoffReview
                | ReviewCircuitStage::AwaitingUserDecision
        ) {
            out.push(json!({
                "taskId": t.id,
                "taskKey": t.key,
                "stage": rc.stage,
                "reviewRounds": rc.review_rounds,
                "maxNormalRounds": rc.max_normal_rounds,
                "handoffToCoordinator": rc.handoff_to_coordinator,
                "postHandoffReviewUsed": rc.post_handoff_review_used,
                "awaitingUserDecision": rc.awaiting_user_decision,
                "userOverrides": rc.user_overrides,
            }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_drove_patches_replaces_no_changes_placeholder_with_remote_multi_repo_diff() {
        let remote = "diff --git a/frameworks/base/Foo.java b/frameworks/base/Foo.java\n--- a/frameworks/base/Foo.java\n+++ b/frameworks/base/Foo.java\n@@ -1 +1,2 @@\n class Foo {}\n+// remote\ndiff --git a/vendor/Tran/Bar.java b/vendor/Tran/Bar.java\nnew file mode 100644\n--- /dev/null\n+++ b/vendor/Tran/Bar.java\n@@ -0,0 +1 @@\n+class Bar {}\n";
        let merged = combine_drove_patches("No workspace changes\n", Some(remote));
        assert!(!merged.contains("No workspace changes"), "{merged}");
        assert!(merged.contains("frameworks/base/Foo.java") && merged.contains("vendor/Tran/Bar.java"));
        let paths = extract_patch_touched_paths(&merged);
        assert_eq!(paths, vec!["frameworks/base/Foo.java", "vendor/Tran/Bar.java"]);

        let both = combine_drove_patches("diff --git a/local.rs b/local.rs\n+1\n", Some(remote));
        assert!(both.contains("local.rs") && both.contains("vendor/Tran/Bar.java"));

        assert_eq!(combine_drove_patches("No workspace changes\n", None), "No workspace changes\n");
    }

    #[test]
    fn restore_rogue_mutations_reverts_reviewer_edits_without_touching_author_or_sibling_edits() {
        let dir = std::env::temp_dir().join(format!("herdr2-drove-restore-{}", super::super::crypto::rand_id("t")));
        fs::create_dir_all(&dir).unwrap();
        let run_git = |args: &[&str]| {
            let out = super::super::bg_std_command("git").args(args).current_dir(&dir).output().unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["config", "user.email", "t@drove.local"]);
        run_git(&["config", "user.name", "Test"]);
        fs::write(dir.join("author.rs"), "fn base() {}\n").unwrap();
        fs::write(dir.join("clean.rs"), "fn untouched() {}\n").unwrap();
        fs::write(dir.join("sibling.rs"), "fn sibling_base() {}\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "init"]);

        // Author has uncommitted work before review starts.
        fs::write(dir.join("author.rs"), "fn author_candidate() {}\n").unwrap();
        let cwd = dir.to_string_lossy().to_string();
        let rev_base = super::super::roles::capture_dirty_baseline(&cwd);
        let backup = ReviewerDirtyBackup::capture(&cwd, &rev_base);

        // Concurrent sibling modifies `sibling.rs` while rogue reviewer clobbers `author.rs`, `clean.rs`, and `rogue.tmp`.
        fs::write(dir.join("sibling.rs"), "fn sibling_in_flight() {}\n").unwrap();
        fs::write(dir.join("author.rs"), "fn clobbered_by_reviewer() {}\n").unwrap();
        fs::write(dir.join("clean.rs"), "fn clobbered_clean() {}\n").unwrap();
        fs::write(dir.join("rogue.tmp"), "scratch\n").unwrap();

        let rogue = vec!["author.rs".to_string(), "clean.rs".to_string(), "rogue.tmp".to_string()];
        assert!(restore_rogue_mutations(&cwd, &rev_base, &backup, &rogue));
        assert_eq!(fs::read_to_string(dir.join("author.rs")).unwrap(), "fn author_candidate() {}\n");
        assert_eq!(fs::read_to_string(dir.join("clean.rs")).unwrap(), "fn untouched() {}\n");
        assert_eq!(fs::read_to_string(dir.join("sibling.rs")).unwrap(), "fn sibling_in_flight() {}\n");
        assert!(!dir.join("rogue.tmp").exists());

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn inline_review_prompt_feeds_delta_patch_on_round_two_and_parses_salvaged_ai_json() {
        let task: Task = serde_json::from_value(json!({
            "id": "tsk_1",
            "runId": "run_1",
            "key": "fix-lock",
            "title": "Fix lock order",
            "spec": {
                "target": "WindowState.java",
                "change": "Fix lock",
                "acceptance": "No deadlock"
            },
            "status": "running",
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        let prev = AttemptReview {
            round: 1,
            max_rounds: Some(2),
            base_tree_sha: None,
            tree_sha: None,
            patch_artifact_id: Some("review-att1-r1".into()),
            delta_patch_artifact_id: None,
            verdict: Some("changes_requested".into()),
            summary: Some("Lock inverted".into()),
            findings: Some(vec![ReviewFinding {
                severity: Some("high".into()),
                file: Some("WindowState.java".into()),
                message: "Acquire mGlobalLock before mStateLock".into(),
            }]),
        };
        let prompt = build_inline_review_prompt(&InlineReviewPromptInput {
            task: &task,
            spec: &ReviewSpec::default(),
            run_cwd: "/work/repo",
            work_cwd: "/work/repo",
            round: 2,
            max_rounds: 2,
            is_post_handoff: false,
            warm_session: false,
            full_patch_text: "FULL_ROUND1_PLUS_ROUND2_MARKER",
            delta_patch_text: Some("ONLY_ROUND2_DELTA_MARKER"),
            full_patch_path: Some(Path::new("/tmp/artifacts/review-att1-r2.patch")),
            delta_patch_path: Some(Path::new("/tmp/artifacts/review-att1-delta-r2.patch")),
            prev_round: Some(&prev),
            unreported_local_files: &[],
            patch_truncated: false,
            round_diff_fallback: None,
            rework_attempt: false,
        });
        assert!(prompt.contains("ONLY_ROUND2_DELTA_MARKER"), "{prompt}");
        assert!(
            !prompt.contains("FULL_ROUND1_PLUS_ROUND2_MARKER"),
            "R2 inline diff must feed delta, not full: {prompt}"
        );
        assert!(prompt.contains("Acquire mGlobalLock before mStateLock"), "{prompt}");
        assert!(prompt.contains("/tmp/artifacts/review-att1-delta-r2.patch"), "{prompt}");
        assert!(prompt.contains("/tmp/artifacts/review-att1-r2.patch"), "{prompt}");

        let salvaged = parse_salvaged_verdict_json(
            r#"{"verdict":"approved","summary":"All lock ordering issues resolved cleanly.","findings":[]}"#,
            "LGTM, lock order fixed.",
        )
        .unwrap();
        assert_eq!(salvaged.verdict, "approve");
        assert!(salvaged.findings.is_none());
    }

    #[test]
    fn inline_review_prompt_warm_session_boundary_isolates_previous_review_residue() {
        let task: Task = serde_json::from_value(json!({
            "id": "tsk_warm",
            "runId": "run_warm",
            "key": "fix-race",
            "title": "Fix data race",
            "spec": {
                "target": "queue.rs",
                "change": "Guard the queue",
                "acceptance": "No race"
            },
            "status": "running",
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        let prev = AttemptReview {
            round: 1,
            max_rounds: Some(2),
            base_tree_sha: None,
            tree_sha: None,
            patch_artifact_id: Some("review-attw-r1".into()),
            delta_patch_artifact_id: None,
            verdict: Some("changes_requested".into()),
            summary: Some("Unguarded pop".into()),
            findings: Some(vec![ReviewFinding {
                severity: Some("high".into()),
                file: Some("queue.rs".into()),
                message: "Hold the mutex across pop()".into(),
            }]),
        };
        let spec = ReviewSpec::default();
        let input = |warm_session: bool| InlineReviewPromptInput {
            task: &task,
            spec: &spec,
            run_cwd: "/work/repo",
            work_cwd: "/work/repo/wt-7",
            round: 2,
            max_rounds: 2,
            is_post_handoff: false,
            warm_session,
            full_patch_text: "FULL_CUMULATIVE_MARKER",
            delta_patch_text: Some("DELTA_ROUND2_MARKER"),
            full_patch_path: Some(Path::new("/tmp/artifacts/review-attw-r2.patch")),
            delta_patch_path: Some(Path::new("/tmp/artifacts/review-attw-delta-r2.patch")),
            prev_round: Some(&prev),
            unreported_local_files: &[],
            patch_truncated: false,
            round_diff_fallback: None,
            rework_attempt: false,
        };

        let fresh = build_inline_review_prompt(&input(false));
        let warm = build_inline_review_prompt(&input(true));
        assert!(!fresh.contains("Ignore earlier conversations"));
        assert!(warm.contains("task `fix-race` review round 2/2"));
        assert!(warm.contains("re-read the files in `/work/repo/wt-7`"));
        assert!(warm.contains("Ignore earlier conversations"));
        assert!(warm.contains("only the prior findings supplied here"));
        assert!(warm.contains("Hold the mutex across pop()"));
    }

    #[test]
    fn inline_review_prompt_injects_remote_buildlink_worktree_root_disambiguation() {
        let tmp = std::env::temp_dir().join(format!("herdr2-rev-blwt-{}", super::super::crypto::rand_id("t")));
        let run_dir = tmp.join("harness");
        let wt_dir = tmp.join("wt-1");
        fs::create_dir_all(&run_dir).unwrap();
        fs::create_dir_all(&wt_dir).unwrap();
        fs::write(
            wt_dir.join(".harness-worktree.json"),
            r#"{"mode":"buildlink","remote_root":"/work/aosp","remote_worktree":"/work/aosp.worktrees/drove-wt-99","repos":["frameworks/base"]}"#,
        )
        .unwrap();
        let task: Task = serde_json::from_value(json!({
            "id": "tsk_bl",
            "runId": "run_bl",
            "key": "impl-boot",
            "title": "Boot phase check",
            "spec": {
                "target": "frameworks/base/SidebarService.java",
                "change": "Add boot phase",
                "acceptance": "Clean boot"
            },
            "status": "running",
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();

        let prompt = build_inline_review_prompt(&InlineReviewPromptInput {
            task: &task,
            spec: &ReviewSpec::default(),
            run_cwd: run_dir.to_str().unwrap(),
            work_cwd: wt_dir.to_str().unwrap(),
            round: 1,
            max_rounds: 2,
            is_post_handoff: false,
            warm_session: false,
            full_patch_text: "diff --git a/frameworks/base/SidebarService.java b/frameworks/base/SidebarService.java\n",
            delta_patch_text: None,
            full_patch_path: None,
            delta_patch_path: None,
            prev_round: None,
            unreported_local_files: &[],
            patch_truncated: false,
            round_diff_fallback: None,
            rework_attempt: false,
        });
        assert!(prompt.contains("IMPORTANT REMOTE WORKTREE PATH RULE"), "{prompt}");
        assert!(prompt.contains("root: \"/work/aosp.worktrees/drove-wt-99\""), "{prompt}");
        assert!(prompt.contains("isolated repo(s): [frameworks/base]"), "{prompt}");

        let _ = fs::remove_dir_all(tmp);
    }
}
