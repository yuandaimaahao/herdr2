//! Pair-inspired multi-signal patch validation, reconciliation, and artifact resolution for Drove.
//!
//! Guards against false `no_changes: true` declarations (live local edits, self-contradictory
//! `filesModified`, completed remote/file mutating MCP/ACP tools such as `buildlink.server_edit`,
//! and Core AI `pair_mutation_detect`), catches stale post-verify-failure `.patch` files and
//! omitted multi-repo files, and resolves archived or live `.patch` artifacts for `drove inspect`.

use super::{attempt_patch_path, extract_patch_touched_paths, is_no_workspace_changes, read_patch_file_bounded};
use crate::ai::{AiCompleteRequest, AiConversationMode, AiTaskTier};
use crate::drove::types::*;
use crate::runtime::Core;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub(in crate::drove) fn missing_patch_err(attempt_id: &str, prefix_reason: Option<&str>) -> crate::drove::http::ApiErr {
    let p = attempt_patch_path(attempt_id);
    let base = format!(
        "export your changes first via `h2 drove worker patch-export` (for remote `buildlink`/SSH repos, transfer the diff locally and run `h2 drove worker patch-export --from-file <local_file>` or pipe `git diff` into `--stdin`; local target `{}`), then retry `drove_finish` / `h2 drove worker done` (pass `no_changes: true` / `--no-changes` ONLY when zero local or remote files were modified).",
        p.display()
    );
    let msg = match prefix_reason {
        Some(reason) => format!("{reason} — {base}"),
        None => format!("Missing programmer-generated diff patch at `{}`: {base}", p.display()),
    };
    crate::drove::http::ApiErr::new(422, "missing_patch", msg)
}

pub(crate) fn paths_refer_to_same_file(a: &str, b: &str) -> bool {
    let na = a.trim().trim_start_matches("./").trim_matches('/').replace('\\', "/");
    let nb = b.trim().trim_start_matches("./").trim_matches('/').replace('\\', "/");
    !na.is_empty() && !nb.is_empty() && (na == nb || na.ends_with(&format!("/{nb}")) || nb.ends_with(&format!("/{na}")))
}

/// Detects completed file-mutating or remote-file-mutating ACP tool calls after `after_item_id`.
pub(crate) fn detect_completed_edit_tools_since(items: &[Item], after_item_id: u64) -> Vec<String> {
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
    type ToolLatest = (u64, Option<String>, Option<String>, Option<String>);
    let mut latest: BTreeMap<String, ToolLatest> = BTreeMap::new();
    for it in items {
        if it.id <= after_item_id || it.kind != "tool" {
            continue;
        }
        let Some(tl) = it.tool.as_ref() else { continue };
        let key = if tl.id.is_empty() { format!("idx-{}", it.id) } else { tl.id.clone() };
        let entry = latest.entry(key).or_insert((it.id, None, None, None));
        entry.0 = it.id;
        if let Some(t) = tl.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            entry.1 = Some(t.to_string());
        }
        if let Some(k) = tl.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            entry.2 = Some(k.to_ascii_lowercase());
        }
        if let Some(st) = tl.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            entry.3 = Some(st.to_ascii_lowercase());
        }
    }
    let mut found = Vec::new();
    for (_id, (_seq, title_opt, kind_opt, status_opt)) in latest {
        if status_opt.as_deref() != Some("completed") {
            continue;
        }
        let kind_mut = matches!(kind_opt.as_deref(), Some("edit" | "write" | "modify" | "delete"));
        let title = title_opt.unwrap_or_default();
        let leaf = title
            .split_whitespace()
            .last()
            .unwrap_or(&title)
            .trim_matches(|c: char| matches!(c, '`' | '\'' | '"' | '(' | ')' | '[' | ']' | ':' | ','))
            .rsplit(['.', '/', ':'])
            .next()
            .unwrap_or("");
        let leaf = leaf.rsplit_once("__").map_or(leaf, |(_, r)| r).to_ascii_lowercase();
        let leaf_mut = MUTATING_LEAF_TOOLS.contains(&leaf.as_str());
        if kind_mut || leaf_mut {
            let label = if !leaf.is_empty() { leaf } else { kind_opt.unwrap_or_else(|| "edit".into()) };
            if !found.contains(&label) {
                found.push(label);
            }
        }
    }
    found
}

fn has_exec_tool_since(items: &[Item], after_item_id: u64) -> bool {
    items.iter().any(|it| {
        it.id > after_item_id
            && it.kind == "tool"
            && it.tool.as_ref().is_some_and(|tl| {
                tl.status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("completed"))
                    && (tl.kind.as_deref().is_some_and(|k| k.eq_ignore_ascii_case("execute"))
                        || tl.title.as_deref().is_some_and(|t| t.contains("server_exec")))
            })
    })
}

/// Pair-inspired multi-signal patch validation & reconciliation on `worker done` / `drove_finish`:
/// blocks false `no_changes: true`, catches post-verify stale patches and omitted multi-repo files,
/// and records unreported local workspace changes for Reviewer supervisor notes.
#[allow(clippy::too_many_arguments)]
pub(in crate::drove) async fn validate_and_reconcile_worker_patch(
    core: &Arc<Core>,
    role_cfg: &RoleConfig,
    task: &Task,
    worker: &Worker,
    att: &Attempt,
    work_cwd: &str,
    local_touched: &[String],
    declared_files: &[String],
    summary: &str,
    no_changes: bool,
) -> Result<Vec<String>, crate::drove::http::ApiErr> {
    let access = role_cfg.access.unwrap_or(RoleAccessMode::Writable);
    let requires_patch = access != RoleAccessMode::Readonly && task.kind.as_deref() != Some("exec");
    let patch_path = attempt_patch_path(&att.id);
    let patch_opt = read_patch_file_bounded(&patch_path);
    let round = att.review_round.as_ref().map_or(1, |r| r.round + 1);
    let watermark = core.drove.get_attempt_patch_tool_watermark(&att.id);
    let items = core.drove.store.list_items(&worker.id, Some(&att.id), None, 200);

    if let Some(patch_text) = patch_opt {
        if let Some((failed_at, fail_wm, prev_touched)) = core.drove.get_attempt_verify_fail_gate(&att.id) {
            let patch_stale =
                fs::metadata(&patch_path).and_then(|m| m.modified()).ok().is_some_and(|mt| mt <= failed_at);
            if patch_stale {
                let post_fail_tools = detect_completed_edit_tools_since(&items, fail_wm);
                let local_changed_after_fail = local_touched != prev_touched.as_slice()
                    || local_touched.iter().any(|rel| {
                        fs::metadata(Path::new(work_cwd).join(rel))
                            .and_then(|m| m.modified())
                            .ok()
                            .is_some_and(|mt| mt > failed_at)
                    });
                if !post_fail_tools.is_empty() || local_changed_after_fail {
                    return Err(missing_patch_err(
                        &att.id,
                        Some(&format!(
                            "Stale diff patch at `{}`: files were modified after the previous verification failure without refreshing the patch",
                            patch_path.display()
                        )),
                    ));
                }
            }
        }

        let patch_paths = extract_patch_touched_paths(&patch_text);
        if requires_patch && !declared_files.is_empty() {
            let missing_declared: Vec<&str> = declared_files
                .iter()
                .map(String::as_str)
                .filter(|df| !df.trim().is_empty() && !patch_paths.iter().any(|pp| paths_refer_to_same_file(pp, df)))
                .collect();
            if !missing_declared.is_empty() && !core.drove.mark_incomplete_patch_challenged(&att.id, round) {
                return Err(crate::drove::http::ApiErr::new(
                    422,
                    "missing_patch",
                    format!(
                        "Incomplete diff patch at `{}`: declared modified file(s) [{}] are missing from the exported patch (currently covering [{}]). Export all touched repos (use `h2 drove worker patch-export --append` to combine multiple local/remote repos) before calling `drove_finish`.",
                        patch_path.display(),
                        missing_declared.join(", "),
                        patch_paths.join(", "),
                    ),
                ));
            }
        }
        let unreported_local: Vec<String> = local_touched
            .iter()
            .filter(|lt| !patch_paths.iter().any(|pp| paths_refer_to_same_file(pp, lt)))
            .cloned()
            .collect();
        core.drove.set_attempt_unreported_local_files(&att.id, unreported_local);
        return Ok(patch_paths);
    }

    if !requires_patch {
        return Ok(Vec::new());
    }
    if !no_changes {
        return Err(missing_patch_err(&att.id, None));
    }
    if !local_touched.is_empty() {
        let preview: Vec<&str> = local_touched.iter().take(8).map(String::as_str).collect();
        return Err(missing_patch_err(
            &att.id,
            Some(&format!(
                "Cannot pass `no_changes: true`: local workspace modifications were detected in [{}]",
                preview.join(", ")
            )),
        ));
    }
    let clean_declared: Vec<&str> = declared_files.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if !clean_declared.is_empty() {
        return Err(missing_patch_err(
            &att.id,
            Some(&format!(
                "Cannot pass `no_changes: true` while declaring modified files [{}]",
                clean_declared.join(", ")
            )),
        ));
    }

    let edit_tools = detect_completed_edit_tools_since(&items, watermark);
    if !edit_tools.is_empty() && !core.drove.mark_no_changes_challenged(&att.id, round) {
        return Err(missing_patch_err(
            &att.id,
            Some(&format!(
                "`no_changes: true` was passed without a `.patch` file, but mutating edit tool(s) [{}] ran in this round (if you forgot pre-edit `LEDGER` on a remote repo, export `git -C <repo> diff $(git -C <repo> rev-parse --verify HEAD^{{tree}}) $post -- <files>` into `{}`; if all edits were genuinely reverted to zero net diff, repeat `no_changes: true` to confirm)",
                edit_tools.join(", "),
                patch_path.display()
            )),
        ));
    }

    let looks_substantive = summary.trim().chars().count() >= 24
        && (has_exec_tool_since(&items, watermark)
            || summary.contains('/')
            || [".rs", ".java", ".kt", ".py", ".ts", ".tsx", ".js", ".cpp", ".c", ".h", ".go"]
                .iter()
                .any(|ext| summary.contains(ext)));
    if edit_tools.is_empty()
        && looks_substantive
        && let Some((targets, conf)) =
            detect_unreported_mutation_ai(core, &att.run_id, &task.id, &task.spec.change, summary).await
        && conf >= 0.80
        && !core.drove.mark_no_changes_challenged(&att.id, round)
    {
        let tgt_note = if targets.is_empty() { String::new() } else { format!(" ({})", targets.join(", ")) };
        return Err(missing_patch_err(
            &att.id,
            Some(&format!(
                "`no_changes: true` contradicts completion summary reporting code changes{tgt_note} (if all edits were genuinely reverted to zero net diff, repeat `no_changes: true` to confirm)"
            )),
        ));
    }

    core.drove.set_attempt_unreported_local_files(&att.id, Vec::new());
    Ok(Vec::new())
}

/// Core AI Nano-tier fallback (`op = "pair_mutation_detect"`) shared with Pair Mode to catch
/// unreported remote/shell file edits when a worker passes `no_changes: true` without a `.patch`.
async fn detect_unreported_mutation_ai(
    core: &Arc<Core>,
    run_id: &str,
    task_id: &str,
    task_change: &str,
    summary: &str,
) -> Option<(Vec<String>, f64)> {
    if !core.ai.is_configured() || core.ai.is_circuit_open() || summary.trim().is_empty() {
        return None;
    }
    let lang = crate::drove::ai::drove_ai_lang(core, None);
    let user_prompt = crate::ai::prompts::format_op_user_message(
        "pair_mutation_detect",
        lang,
        &json!({
            "task": task_change.trim().chars().take(1000).collect::<String>(),
            "reply": summary.trim().chars().take(1600).collect::<String>(),
        }),
    );
    let req = AiCompleteRequest {
        op: "pair_mutation_detect".into(),
        tier: AiTaskTier::Nano,
        mode: AiConversationMode::StatelessSharedPrefix,
        user_prompt,
        max_tokens: 220,
        timeout: Duration::from_secs(3),
        prompt_cache_bucket: Some(if run_id.trim().is_empty() { "cp".into() } else { format!("run:{run_id}") }),
        ..Default::default()
    };
    let resp = core.ai.complete(req).await.ok()?;
    let _ = task_id;
    let parsed = crate::ai::client::extract_json_object(&resp.content)?;
    let changed = parsed.get("changed").and_then(Value::as_bool).unwrap_or(false);
    if !changed {
        return None;
    }
    let conf = parsed.get("confidence").and_then(Value::as_f64).unwrap_or(0.0);
    let mut targets = Vec::new();
    for key in ["targets", "files", "repos"] {
        if let Some(arr) = parsed.get(key).and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_str) {
                let t = item.trim();
                if !t.is_empty() && !targets.iter().any(|e| e == t) && targets.len() < 16 {
                    targets.push(t.to_string());
                }
            }
        }
    }
    Some((targets, conf))
}

/// Resolves the best available `.patch` file for `task` (or `preferred_attempt_id`), checking
/// archived review/attempt artifacts first and falling back to an active attempt's live `/tmp` slot.
pub fn resolve_task_patch_path(
    store: &crate::drove::store::Store,
    run_id: &str,
    task: &Task,
    preferred_attempt_id: Option<&str>,
    succeeded_only: bool,
) -> Option<PathBuf> {
    let find_patch = |stem: &str| store.existing_artifact_path(run_id, &format!("{stem}.patch"));
    let resolve_for_att = |att: &Attempt| -> Option<PathBuf> {
        if let Some(art_id) = att.review_round.as_ref().and_then(|r| r.patch_artifact_id.as_deref())
            && let Some(p) = find_patch(art_id)
        {
            return Some(p);
        }
        if let Some(p) = find_patch(&format!("attempt-{}", att.id)) {
            return Some(p);
        }
        let live = attempt_patch_path(&att.id);
        (read_patch_file_bounded(&live).is_some()).then_some(live)
    };

    if let Some(pref_id) = preferred_attempt_id
        && let Some(att) = store.get_attempt(pref_id)
        && att.kind.as_deref() != Some("review")
        && (!succeeded_only || att.outcome == Some(Outcome::Succeeded))
        && let Some(p) = resolve_for_att(&att)
    {
        return Some(p);
    }
    if let Some(art_id) = task.review_state.as_ref().and_then(|s| s.patch_artifact_id.as_deref())
        && let Some(p) = find_patch(art_id)
    {
        return Some(p);
    }
    let attempts = store.list_attempts(Some(run_id), Some(&task.id), None);
    if let Some(p) = attempts
        .iter()
        .rev()
        .filter(|a| a.kind.as_deref() != Some("review") && a.outcome == Some(Outcome::Succeeded))
        .find_map(resolve_for_att)
    {
        return Some(p);
    }
    if !succeeded_only {
        return attempts.iter().rev().filter(|a| a.kind.as_deref() != Some("review")).find_map(resolve_for_att);
    }
    None
}

/// Reads a bounded diff excerpt (up to `max_bytes` UTF-8 boundary) from a resolved `.patch` file.
pub fn read_patch_excerpt(path: &Path, max_bytes: usize) -> Option<(String, bool)> {
    let raw = read_patch_file_bounded(path)?;
    if is_no_workspace_changes(&raw) {
        return None;
    }
    let (excerpt, truncated) = crate::pair::verify::build_review_diff_excerpt(&raw, max_bytes);
    (!excerpt.trim().is_empty()).then_some((excerpt, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_tool_item(id: u64, tid: &str, kind: Option<&str>, title: &str, status: &str) -> Item {
        Item {
            id,
            worker_id: "w1".into(),
            attempt_id: Some("a1".into()),
            ts: now_iso(),
            kind: "tool".into(),
            text: None,
            tool: Some(ItemTool {
                id: tid.into(),
                title: Some(title.into()),
                kind: kind.map(String::from),
                status: Some(status.into()),
                locations: None,
                input: None,
                output: None,
            }),
            usage: None,
        }
    }

    #[test]
    fn edit_tool_detector_catches_buildlink_remote_writes_and_respects_watermark() {
        let items = vec![
            mk_tool_item(1, "t1", None, "Call tool `mcp__buildlink__server_edit`", "completed"),
            mk_tool_item(2, "t2", Some("read"), "mcp__buildlink__server_read", "completed"),
            mk_tool_item(3, "t3", Some("execute"), "cargo test --lib", "completed"),
            mk_tool_item(4, "t4", None, "buildlink.transfer_to_server", "completed"),
            mk_tool_item(5, "t5", Some("write"), "Write src/foo.rs", "failed"),
        ];
        assert_eq!(detect_completed_edit_tools_since(&items, 0), vec!["server_edit", "transfer_to_server"]);
        assert_eq!(detect_completed_edit_tools_since(&items, 1), vec!["transfer_to_server"]);
        assert!(detect_completed_edit_tools_since(&items, 4).is_empty());

        assert!(paths_refer_to_same_file("frameworks/base/Foo.java", "/work/aosp/frameworks/base/Foo.java"));
        assert!(paths_refer_to_same_file("frameworks/base/Foo.java", "Foo.java"));
        assert!(!paths_refer_to_same_file("frameworks/base/Foo.java", "vendor/Tran/Bar.java"));
    }
}
