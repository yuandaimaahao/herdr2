//! Unified per-dispatch `.patch` artifact management, `<pair-result>` sub-agent completion
//! receipt parsing, unified diff file-stat extraction, and Core AI fallbacks for remote/external
//! mutation detection and non-JSON reviewer reply salvage.

use super::types::{PairReviewFinding, PairReviewResult};
use crate::checkpoint::CheckpointFileStat;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

const PATCH_DIR_NAME: &str = "herdr2-pair-diffs";
const MAX_SAVED_PATCH_BYTES: usize = 2 * 1024 * 1024;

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

pub(crate) fn dispatch_cumulative_patch_path(dispatch_id: &str) -> PathBuf {
    dispatch_patch_dir().join(format!("{dispatch_id}-cumulative.patch"))
}

/// Ensures `<sys_temp>/herdr2-pair-diffs` exists (0700 on Unix) before a dispatch starts so a
/// sub-agent can redirect `> <patch_path>` directly without `mkdir -p`.
pub(crate) fn prepare_dispatch_patch_slot(dispatch_id: &str) -> PathBuf {
    let dir = dispatch_patch_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join(format!("{dispatch_id}.patch"));
    let _ = fs::remove_file(&path);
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

/// Atomically writes `patch` to `path` when `patch` has non-whitespace content, returning the path string.
pub(crate) fn write_patch_file(path: &Path, patch: &str) -> Option<String> {
    let trimmed = patch.trim_end();
    if trimmed.trim().is_empty() {
        return None;
    }
    if let Some(parent) = path.parent() {
        ensure_dir(parent).ok()?;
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

/// Combines local checkpoint diff (`pre_ref..post_ref`) and any sub-agent-exported external/remote
/// diff into one authoritative per-dispatch patch without duplicating identical content.
pub(crate) fn merge_local_and_external_patches(local_patch: &str, external_patch: Option<&str>) -> String {
    let loc = local_patch.trim_end();
    let ext = external_patch.map(str::trim_end).unwrap_or("");
    match (!loc.trim().is_empty(), !ext.trim().is_empty()) {
        (true, true) if loc == ext => loc.to_string(),
        (true, true) => format!("{loc}\n{ext}"),
        (true, false) => loc.to_string(),
        (false, true) => ext.to_string(),
        (false, false) => String::new(),
    }
}

/// Garbage-collects temporary `.patch`, `-cumulative.patch`, and `/tmp/h2-pre-<id>.tsv` files.
pub(crate) fn delete_dispatch_patch_files(dispatch_ids: &[String]) {
    if dispatch_ids.is_empty() {
        return;
    }
    let dir = dispatch_patch_dir();
    let tmp = std::env::temp_dir();
    for id in dispatch_ids {
        let clean = id.trim();
        if clean.is_empty() || clean.contains('/') || clean.contains('\\') {
            continue;
        }
        let _ = fs::remove_file(dir.join(format!("{clean}.patch")));
        let _ = fs::remove_file(dir.join(format!("{clean}-cumulative.patch")));
        let _ = fs::remove_file(tmp.join(format!("h2-pre-{clean}.tsv")));
    }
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
    fn patch_slot_write_read_and_gc_lifecycle() {
        let id = format!("dp_unit_{}", std::process::id());
        let p = prepare_dispatch_patch_slot(&id);
        assert!(!p.exists());
        let written = write_patch_file(&p, "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n");
        assert!(written.is_some());
        let loaded = read_patch_file_bounded(&p).expect("loaded");
        assert!(loaded.contains("+b"));
        delete_dispatch_patch_files(&[id]);
        assert!(!p.exists());
    }
}
