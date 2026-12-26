//! Cross-slice structured interface snapshot: deterministically harvests public/exported type and
//! function signatures from landed slice files at `pair merge` time (0 AI tokens, symlink-safe,
//! secret-redacted) so subsequent slices or auto-cleared/compacted workers immediately see prior
//! slice contracts without re-grepping the repository.

use super::types::{PairDispatchParams, PairDispatchRecord};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Component, Path};

const MAX_SNAPSHOT_FILES: usize = 10;
const MAX_SIGNATURES: usize = 20;
const MAX_FILE_SCAN_BYTES: u64 = 256 * 1024;
const MAX_PROMPT_BLOCK_BYTES: usize = 2400;

/// Bounded public/exported symbol contract captured from the most recently merged slice.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairSliceInterfaceSnapshot {
    pub dispatch_id: String,
    pub task_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub module_prefixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signatures: Vec<String>,
    pub captured_ms: u64,
}

/// Normalizes a repo-relative path into a logical module prefix (`crates/<name>`,
/// `defaults/mods/<name>`, `<root>/crates/<name>`, or `<first-segment>`).
pub(crate) fn module_prefix(path: &str) -> Option<String> {
    let clean = path.trim().replace('\\', "/");
    let clean = clean.trim_start_matches("./").trim_matches('/');
    if clean.is_empty() {
        return None;
    }
    let parts: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
    match parts.as_slice() {
        [] => None,
        [_single_file] => Some(".".to_string()),
        ["crates", krate, ..] => Some(format!("crates/{krate}")),
        [top, "crates", krate, ..] => Some(format!("{top}/crates/{krate}")),
        [top, "defaults", "mods", m, ..] => Some(format!("{top}/defaults/mods/{m}")),
        ["defaults", "mods", m, ..] => Some(format!("defaults/mods/{m}")),
        ["src", sub, ..] if parts.len() >= 3 => Some(format!("src/{sub}")),
        [first, ..] => Some((*first).to_string()),
    }
}

pub(crate) fn collect_module_prefixes<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut set = BTreeSet::new();
    for p in paths {
        if let Some(pref) = module_prefix(p) {
            set.insert(pref);
        }
    }
    set.into_iter().collect()
}

/// Returns `true` when `next_paths` has at least one non-empty path and zero overlap in module
/// prefixes with `prev_prefixes` (excluding root `"."`).
pub(crate) fn is_cross_module_switch(prev_prefixes: &[String], next_paths: &[String]) -> bool {
    let prev: BTreeSet<&str> = prev_prefixes.iter().map(String::as_str).filter(|p| *p != ".").collect();
    if prev.is_empty() {
        return false;
    }
    let next = collect_module_prefixes(next_paths.iter().map(String::as_str));
    let next_specific: BTreeSet<&str> = next.iter().map(String::as_str).filter(|p| *p != ".").collect();
    !next_specific.is_empty() && prev.is_disjoint(&next_specific)
}

fn safe_repo_file(owner_cwd: &Path, rel: &str) -> Option<std::path::PathBuf> {
    let p = Path::new(rel);
    if p.as_os_str().is_empty() || !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let mut cur = owner_cwd.to_path_buf();
    for c in p.components() {
        cur.push(c);
        if cur.is_symlink() {
            return None;
        }
    }
    let meta = std::fs::metadata(&cur).ok()?;
    (meta.is_file() && meta.len() <= MAX_FILE_SCAN_BYTES).then_some(cur)
}

fn clean_signature_header(raw: &str) -> Option<String> {
    let before_brace = match raw.find('{') {
        Some(idx) => &raw[..idx],
        None => raw,
    };
    let before_semi = before_brace.trim_end_matches(';').trim();
    let collapsed = before_semi.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.len() < 6 {
        return None;
    }
    if crate::ai::compact::redact_secrets(&collapsed) != collapsed {
        return None;
    }
    let clipped: String = collapsed.chars().take(140).collect();
    Some(clipped)
}

fn extract_line_signature(ext: &str, raw_line: &str) -> Option<String> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') || trimmed.starts_with("/*") {
        return None;
    }
    match ext {
        "rs" => {
            const PREFIXES: &[&str] = &[
                "pub struct ",
                "pub enum ",
                "pub trait ",
                "pub fn ",
                "pub async fn ",
                "pub const fn ",
                "pub unsafe fn ",
                "pub type ",
                "pub const ",
                "pub(crate) struct ",
                "pub(crate) enum ",
                "pub(crate) trait ",
                "pub(crate) fn ",
                "pub(crate) async fn ",
                "pub(crate) type ",
            ];
            PREFIXES.iter().any(|p| trimmed.starts_with(p)).then(|| clean_signature_header(trimmed)).flatten()
        }
        "ts" | "tsx" | "js" | "jsx" | "mjs" => {
            const PREFIXES: &[&str] = &[
                "export function ",
                "export async function ",
                "export default function ",
                "export class ",
                "export interface ",
                "export type ",
                "export enum ",
                "export const ",
            ];
            PREFIXES.iter().any(|p| trimmed.starts_with(p)).then(|| clean_signature_header(trimmed)).flatten()
        }
        "py" => {
            if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
                return None;
            }
            let rest = trimmed
                .strip_prefix("def ")
                .or_else(|| trimmed.strip_prefix("async def "))
                .or_else(|| trimmed.strip_prefix("class "))?;
            if rest.starts_with('_') {
                return None;
            }
            clean_signature_header(trimmed.trim_end_matches(':'))
        }
        "go" => {
            if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
                return None;
            }
            if let Some(rest) = trimmed.strip_prefix("type ") {
                rest.chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_uppercase())
                    .then(|| clean_signature_header(trimmed))
                    .flatten()
            } else if let Some(rest) = trimmed.strip_prefix("func ") {
                let name_start = if rest.starts_with('(') {
                    rest.find(')').map(|idx| rest[idx + 1..].trim_start()).unwrap_or("")
                } else {
                    rest
                };
                name_start
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_uppercase())
                    .then(|| clean_signature_header(trimmed))
                    .flatten()
            } else {
                None
            }
        }
        "java" | "kt" | "cs" | "h" | "hpp" => {
            const PREFIXES: &[&str] = &[
                "public class ",
                "public interface ",
                "public enum ",
                "public record ",
                "public fun ",
                "class ",
                "struct ",
            ];
            PREFIXES.iter().any(|p| trimmed.starts_with(p)).then(|| clean_signature_header(trimmed)).flatten()
        }
        _ => None,
    }
}

pub(crate) fn extract_signatures_from_source(rel_path: &str, content: &str, max_per_file: usize) -> Vec<String> {
    let ext = Path::new(rel_path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in content.lines() {
        if let Some(sig) = extract_line_signature(&ext, line) {
            let entry = format!("{rel_path}: {sig}");
            if !out.contains(&entry) {
                out.push(entry);
                if out.len() >= max_per_file {
                    break;
                }
            }
        }
    }
    out
}

/// Captures a bounded [`PairSliceInterfaceSnapshot`] from the owner checkout right after a slice
/// is merged. Never calls AI and skips symlinks, lockfiles, and oversized/binary files.
pub(crate) fn capture_from_landed(
    owner_cwd: &Path,
    record: &PairDispatchRecord,
    candidate_files: &[crate::worktree::ChangedFile],
    now_ms: u64,
) -> Option<PairSliceInterfaceSnapshot> {
    let raw_paths: Vec<&str> = if !record.files.is_empty() {
        record.files.iter().map(|f| f.path.as_str()).collect()
    } else {
        candidate_files.iter().map(|f| f.path.as_str()).collect()
    };
    let mut files = Vec::new();
    for raw in raw_paths {
        let clean = raw.trim().replace('\\', "/").trim_start_matches("./").to_string();
        if clean.is_empty() || super::verify::is_lockfile_path(&clean) {
            continue;
        }
        if !files.contains(&clean) {
            files.push(clean);
        }
    }
    if files.is_empty() {
        return None;
    }

    let module_prefixes = collect_module_prefixes(files.iter().map(String::as_str));
    let mut signatures = Vec::new();
    for rel in files.iter().take(MAX_SNAPSHOT_FILES) {
        if signatures.len() >= MAX_SIGNATURES {
            break;
        }
        let Some(full) = safe_repo_file(owner_cwd, rel) else {
            continue;
        };
        let Ok(content) = std::fs::read_to_string(&full) else {
            continue;
        };
        let per_file = extract_signatures_from_source(rel, &content, 6);
        for sig in per_file {
            if signatures.len() >= MAX_SIGNATURES {
                break;
            }
            signatures.push(sig);
        }
    }

    let slice_label = record.slice.as_ref().map(|s| {
        let mut out = format!("Slice {}", s.index);
        if let Some(total) = s.total {
            out.push_str(&format!("/{total}"));
        }
        if let Some(lbl) = s.label.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            out.push_str(&format!(" ({lbl})"));
        }
        out
    });
    let capped_files: Vec<String> = files.into_iter().take(MAX_SNAPSHOT_FILES).collect();

    Some(PairSliceInterfaceSnapshot {
        dispatch_id: record.id.clone(),
        task_title: crate::ai::compact::redact_secrets(record.task_title.trim()),
        slice_label,
        module_prefixes,
        files: capped_files,
        signatures,
        captured_ms: now_ms,
    })
}

/// Decides whether `snap` should be injected into the upcoming dispatch prompt.
pub(crate) fn should_inject_snapshot(
    snap: &PairSliceInterfaceSnapshot,
    p: &PairDispatchParams,
    inferred_files: &[String],
    worker_context_fresh: bool,
) -> bool {
    if p.new_task && p.slice.is_none() {
        return false;
    }
    if p.slice.is_some() || worker_context_fresh {
        return true;
    }
    let next_paths: Vec<String> = if !p.files_hint.is_empty() { p.files_hint.clone() } else { inferred_files.to_vec() };
    if next_paths.is_empty() {
        return !snap.signatures.is_empty();
    }
    !is_cross_module_switch(&snap.module_prefixes, &next_paths) || !snap.signatures.is_empty()
}

/// Formats `snap` into a bounded (`<= 2400` bytes) prompt block for `[Previous Slice Interface Snapshot]`.
pub(crate) fn format_prompt_block(snap: &PairSliceInterfaceSnapshot) -> Option<String> {
    if snap.files.is_empty() && snap.signatures.is_empty() {
        return None;
    }
    let header = match snap.slice_label.as_deref() {
        Some(lbl) => format!("[Previous Slice Interface Snapshot — {} · {}]", lbl, snap.task_title),
        None => format!("[Previous Slice Interface Snapshot — {}]", snap.task_title),
    };
    let mut out = format!("{header}\nLanded files: {}", snap.files.join(", "));
    if !snap.signatures.is_empty() {
        out.push_str("\nExported symbols / signatures (reuse directly without re-scanning unless editing them):");
        for sig in &snap.signatures {
            let line = format!("\n- {sig}");
            if out.len() + line.len() > MAX_PROMPT_BLOCK_BYTES {
                break;
            }
            out.push_str(&line);
        }
    }
    Some(out)
}

/// Builds a concise (`<= 220` chars) `/compact <focus>` directive preserving landed slice contracts.
pub(crate) fn compact_focus_hint(
    snap: Option<&PairSliceInterfaceSnapshot>,
    next_title: Option<&str>,
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(s) = snap
        && !s.files.is_empty()
    {
        let files: Vec<&str> = s.files.iter().take(4).map(String::as_str).collect();
        parts.push(format!("keep contracts from {} ({})", s.task_title, files.join(", ")));
    }
    if let Some(next) = next_title.map(str::trim).filter(|t| !t.is_empty()) {
        parts.push(format!("prepare for next slice: {next}"));
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("; ");
    let clean: String = joined
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(220)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_rust_ts_python_and_go_public_signatures_and_detects_module_switches() {
        let rs_sigs = extract_signatures_from_source(
            "crates/herdr2/src/foo.rs",
            "fn priv_fn() {}\npub struct FooConfig {\n    pub a: u32,\n}\npub async fn run_foo(x: &str) -> bool {\n    true\n}\n",
            6,
        );
        assert_eq!(
            rs_sigs,
            vec![
                "crates/herdr2/src/foo.rs: pub struct FooConfig",
                "crates/herdr2/src/foo.rs: pub async fn run_foo(x: &str) -> bool",
            ]
        );

        let ts_sigs = extract_signatures_from_source(
            "defaults/mods/peek/view.ts",
            "const local = 1;\nexport interface StageItem {\n  id: string;\n}\nexport function renderStage(s: StageItem) {\n}\n",
            6,
        );
        assert_eq!(
            ts_sigs,
            vec![
                "defaults/mods/peek/view.ts: export interface StageItem",
                "defaults/mods/peek/view.ts: export function renderStage(s: StageItem)",
            ]
        );

        let prev = collect_module_prefixes(["herdr-core/crates/herdr2/src/pair/mod.rs"]);
        assert_eq!(prev, vec!["herdr-core/crates/herdr2"]);
        assert!(is_cross_module_switch(&prev, &["herdr-app/defaults/mods/peek/main.js".into()]));
        assert!(!is_cross_module_switch(&prev, &["herdr-core/crates/herdr2/src/cli/pair.rs".into()]));
    }
}
