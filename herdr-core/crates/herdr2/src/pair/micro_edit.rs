//! Smart Sizing Gate for Pair Mode: allows bounded single-file micro-edits (`<= 20` changed
//! lines in one existing file with no pending worker candidate) to pass directly on the main
//! session without forcing a full `dispatch -> receipt -> merge` round-trip, while immediately
//! escalating multi-file, new-file, or `> 20`-line edits to the paired worker.

use serde_json::Value;

/// Maximum cumulative added + removed lines allowed for direct main-session micro-edits per turn.
pub(crate) const MAX_MICRO_EDIT_LINES: u32 = 20;
/// Maximum cumulative added + removed bytes allowed for direct main-session micro-edits per turn.
pub(crate) const MAX_MICRO_EDIT_BYTES: usize = 1200;
/// Hard cap on total replacement payload bytes (including surrounding anchor context).
const MAX_PAYLOAD_WINDOW_BYTES: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MicroEditSpan {
    pub norm_path: String,
    pub changed_lines: u32,
    pub changed_bytes: usize,
}

/// Computes `(changed_lines, changed_bytes)` between `old` and `new` after stripping identical
/// leading and trailing anchor context lines (which edit tools require for unique matching).
pub(crate) fn diff_text_span(old: &str, new: &str) -> Option<(u32, usize)> {
    if old == new || old.len().saturating_add(new.len()) > MAX_PAYLOAD_WINDOW_BYTES {
        return None;
    }
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();

    let mut prefix = 0usize;
    while prefix < old_lines.len() && prefix < new_lines.len() && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix && new_end > prefix && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }

    let removed = &old_lines[prefix..old_end];
    let added = &new_lines[prefix..new_end];
    let changed_lines = (removed.len() + added.len()).max(1);
    let changed_bytes: usize =
        removed.iter().map(|l| l.len()).sum::<usize>().saturating_add(added.iter().map(|l| l.len()).sum::<usize>());
    Some((u32::try_from(changed_lines).ok()?, changed_bytes))
}

fn inspect_apply_patch(raw_patch: &str, resolve_path: impl Fn(&str) -> String) -> Option<MicroEditSpan> {
    if raw_patch.len() > MAX_PAYLOAD_WINDOW_BYTES {
        return None;
    }
    let mut updated_file: Option<String> = None;
    let mut changed_lines = 0u32;
    let mut changed_bytes = 0usize;

    for line in raw_patch.lines() {
        if line.starts_with("*** Add File:") || line.starts_with("*** Delete File:") || line.starts_with("*** Move to:")
        {
            return None;
        }
        if let Some(rest) = line.strip_prefix("*** Update File:") {
            let p = rest.trim();
            if p.is_empty() {
                return None;
            }
            let norm = resolve_path(p);
            if let Some(ref prev) = updated_file
                && prev != &norm
            {
                return None;
            }
            updated_file = Some(norm);
            continue;
        }
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") || line.starts_with("***") {
            continue;
        }
        if let Some(body) = line.strip_prefix('+').or_else(|| line.strip_prefix('-')) {
            changed_lines = changed_lines.saturating_add(1);
            changed_bytes = changed_bytes.saturating_add(body.len());
            if changed_lines > MAX_MICRO_EDIT_LINES || changed_bytes > MAX_MICRO_EDIT_BYTES {
                return None;
            }
        }
    }

    let norm_path = updated_file?;
    (changed_lines > 0 && changed_lines <= MAX_MICRO_EDIT_LINES && changed_bytes <= MAX_MICRO_EDIT_BYTES)
        .then_some(MicroEditSpan { norm_path, changed_lines, changed_bytes })
}

fn extract_pair_strings<'a>(obj: &'a Value, old_key: &str, new_key: &str) -> Option<(&'a str, &'a str)> {
    let old_opt = obj.get(old_key).and_then(Value::as_str);
    let new_opt = obj.get(new_key).and_then(Value::as_str);
    if old_opt.is_none() && new_opt.is_none() {
        return None;
    }
    Some((old_opt.unwrap_or(""), new_opt.unwrap_or("")))
}

/// Inspects a hook tool call payload and returns `Some(MicroEditSpan)` only when it represents a
/// concrete, bounded single-file in-place edit (`1..=20` changed lines and `<= 1200` changed bytes).
///
/// Full-file writes (`Write`, `write_file`), multi-file edits, file additions/deletions, and
/// opaque payloads without explicit old/new text always return `None`.
pub(crate) fn inspect_micro_edit(
    tool_name: &str,
    payload: Option<&Value>,
    target_paths: &[String],
    resolve_path: impl Fn(&str) -> String,
) -> Option<MicroEditSpan> {
    let payload = payload?;
    let tool = tool_name.trim();
    if !matches!(tool, "Edit" | "edit_file" | "replace_file_content" | "apply_patch") {
        return None;
    }
    let input =
        payload.get("tool_input").or_else(|| payload.pointer("/toolCall/args")).or_else(|| payload.get("args"))?;

    if tool == "apply_patch"
        && let Some(patch_text) =
            input.get("patch").or_else(|| input.get("input")).or_else(|| input.get("diff")).and_then(Value::as_str)
    {
        return inspect_apply_patch(patch_text, resolve_path);
    }

    // Must target a single distinct file path.
    let mut norm_path: Option<String> = None;
    for raw in target_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resolved = resolve_path(trimmed);
        if let Some(ref existing) = norm_path {
            if existing != &resolved {
                return None;
            }
        } else {
            norm_path = Some(resolved);
        }
    }
    let norm_path = norm_path?;

    // Check single old/new replacement pair first.
    if let Some((old_s, new_s)) = extract_pair_strings(input, "old_string", "new_string")
        .or_else(|| extract_pair_strings(input, "oldText", "newText"))
        .or_else(|| extract_pair_strings(input, "Target", "Replacement"))
        .or_else(|| extract_pair_strings(input, "targetContent", "replacementContent"))
    {
        let (changed_lines, changed_bytes) = diff_text_span(old_s, new_s)?;
        return (changed_lines <= MAX_MICRO_EDIT_LINES && changed_bytes <= MAX_MICRO_EDIT_BYTES)
            .then_some(MicroEditSpan { norm_path, changed_lines, changed_bytes });
    }

    // Check bounded multi-chunk edits within that same single file (`Edits` / `ReplacementChunks`).
    let chunks = input
        .get("Edits")
        .or_else(|| input.get("edits"))
        .or_else(|| input.get("ReplacementChunks"))
        .and_then(Value::as_array)?;
    if chunks.is_empty() || chunks.len() > 4 {
        return None;
    }
    let mut total_lines = 0u32;
    let mut total_bytes = 0usize;
    for chunk in chunks {
        let (old_s, new_s) = extract_pair_strings(chunk, "Target", "Replacement")
            .or_else(|| extract_pair_strings(chunk, "old_string", "new_string"))
            .or_else(|| extract_pair_strings(chunk, "targetContent", "replacementContent"))?;
        let (lines, bytes) = diff_text_span(old_s, new_s)?;
        total_lines = total_lines.saturating_add(lines);
        total_bytes = total_bytes.saturating_add(bytes);
        if total_lines > MAX_MICRO_EDIT_LINES || total_bytes > MAX_MICRO_EDIT_BYTES {
            return None;
        }
    }
    (total_lines > 0).then_some(MicroEditSpan { norm_path, changed_lines: total_lines, changed_bytes: total_bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strips_anchor_context_and_accepts_bounded_single_file_micro_edits() {
        let old = "fn a() {\n    let x = 1;\n    let typo = 2;\n    let z = 3;\n}\n";
        let new = "fn a() {\n    let x = 1;\n    let fixed = 2;\n    let z = 3;\n}\n";
        let (lines, _) = diff_text_span(old, new).unwrap();
        assert_eq!(lines, 2, "unchanged surrounding anchor lines must not inflate changed_lines");

        let payload = json!({
            "tool_name": "Edit",
            "tool_input": {
                "file_path": "src/lib.rs",
                "old_string": old,
                "new_string": new,
            }
        });
        let span = inspect_micro_edit("Edit", Some(&payload), &["src/lib.rs".into()], |p| format!("/repo/{p}"))
            .expect("micro edit expected");
        assert_eq!(span.norm_path, "/repo/src/lib.rs");
        assert_eq!(span.changed_lines, 2);
    }

    #[test]
    fn rejects_opaque_write_multifile_and_large_replacements() {
        let id = |p: &str| format!("/repo/{p}");
        // Opaque Edit without old/new strings must not fast-path.
        let opaque = json!({ "tool_input": { "file_path": "src/lib.rs" } });
        assert!(inspect_micro_edit("Edit", Some(&opaque), &["src/lib.rs".into()], id).is_none());

        // Write tool creating/overwriting whole file must not fast-path.
        let write = json!({ "tool_input": { "file_path": "src/new.rs", "content": "pub fn x() {}\n" } });
        assert!(inspect_micro_edit("Write", Some(&write), &["src/new.rs".into()], id).is_none());

        // Multi-file paths must not fast-path.
        let two_files = json!({ "tool_input": { "old_string": "a", "new_string": "b" } });
        assert!(inspect_micro_edit("Edit", Some(&two_files), &["a.rs".into(), "b.rs".into()], id).is_none());

        // > 20 changed lines must not fast-path.
        let big_new = (0..22).map(|i| format!("let v{i} = {i};")).collect::<Vec<_>>().join("\n");
        let big =
            json!({ "tool_input": { "file_path": "src/lib.rs", "old_string": "let v0 = 0;", "new_string": big_new } });
        assert!(inspect_micro_edit("Edit", Some(&big), &["src/lib.rs".into()], id).is_none());
    }
}
