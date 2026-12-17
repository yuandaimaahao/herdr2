//! Bounded review navigation for `h2 drove inspect --since-read`.
//! Advisory only: it never authorizes a merge or a partial acknowledgement.
use super::types::{Attempt, ReviewFinding, Task};
use crate::worktree::{ChangedFile, FileChange};
use serde::Serialize;
use serde_json::Value;

const NAV_CAP: usize = 64;
const LINES_PER_PATH: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReviewNavPath {
    pub path: String,
    pub category: String,
    pub signals: Vec<String>,
    pub finding_lines: Vec<u32>,
    pub changed_since_read: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FindingCite {
    pub file: String,
    pub line: Option<u32>,
}

/// Which paths count as changed since the last acknowledged read.
pub(super) enum ChangeSet {
    /// A full read: every listed path is new to this reader.
    All,
    /// Delta or unchanged. Paths absent from `files` are still listed.
    Only(Vec<String>),
}

pub(super) fn classify(path: &str) -> &'static str {
    let name = path.to_ascii_lowercase();
    if is_binary(&name) {
        "binary"
    } else if name.ends_with(".md") || name.starts_with("docs/") {
        "docs"
    } else if name.starts_with("tests/")
        || name.contains("/tests/")
        || name.contains("_test")
        || name.contains(".test.")
    {
        "test"
    } else if name.ends_with(".lock") || name.ends_with(".toml") || name.ends_with(".json") || name.ends_with(".yaml") {
        "configuration"
    } else {
        "source"
    }
}

fn is_binary(name: &str) -> bool {
    let Some(ext) = name.rsplit_once('.').map(|(_, ext)| ext) else { return false };
    matches!(
        ext,
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "ico"
            | "pdf"
            | "zip"
            | "gz"
            | "wasm"
            | "so"
            | "dylib"
            | "dll"
            | "exe"
            | "bin"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "mp3"
            | "mp4"
            | "wav"
    )
}

/// First positive line cited in free text (`line 12`, `line: 12`). `deadline` does not match.
pub(super) fn line_in_text(text: &str) -> Option<u32> {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find("line") {
        let start = from + rel;
        from = start + 4;
        let boundary = start == 0 || !lower.as_bytes()[start - 1].is_ascii_alphanumeric();
        if !boundary {
            continue;
        }
        let rest = lower[from..].trim_start_matches([' ', ':', '#']);
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<u32>()
            && n > 0
        {
            return Some(n);
        }
    }
    None
}

pub(super) fn finding_lines(cites: &[FindingCite], path: &str) -> Vec<u32> {
    let mut lines = Vec::new();
    for cite in cites.iter().filter(|c| c.file == path) {
        if let Some(line) = cite.line
            && lines.len() < LINES_PER_PATH
            && !lines.contains(&line)
        {
            lines.push(line);
        }
    }
    lines
}

pub(super) fn build(files: &[ChangedFile], changed: ChangeSet, cites: &[FindingCite]) -> Vec<ReviewNavPath> {
    let only = match &changed {
        ChangeSet::Only(paths) => Some(paths.iter().cloned().collect::<std::collections::BTreeSet<_>>()),
        ChangeSet::All => None,
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut entries = Vec::new();
    for file in files {
        if !seen.insert(file.path.clone()) {
            continue;
        }
        entries.push(entry(&file.path, file.change == FileChange::Deleted, only.as_ref(), cites));
    }
    if let Some(paths) = &only {
        for path in paths {
            if seen.insert(path.clone()) {
                entries.push(entry(path, false, Some(paths), cites));
            }
        }
    }
    entries.sort_by(|a, b| rank(a).cmp(&rank(b)));
    entries.truncate(NAV_CAP);
    entries
}

fn entry(
    path: &str,
    deleted: bool,
    only: Option<&std::collections::BTreeSet<String>>,
    cites: &[FindingCite],
) -> ReviewNavPath {
    let mut signals = Vec::new();
    if deleted {
        signals.push("deletion".into());
    }
    let lines = finding_lines(cites, path);
    if cites.iter().any(|c| c.file == path) {
        signals.push("review_finding".into());
    }
    let changed_since_read = match only {
        None => true,
        Some(paths) => paths.contains(path),
    };
    ReviewNavPath {
        path: path.to_string(),
        category: classify(path).to_string(),
        signals,
        finding_lines: lines,
        changed_since_read,
    }
}

/// `review_finding`, then `deletion`, then `changedSinceRead`, then source/configuration/binary, then path.
fn rank(path: &ReviewNavPath) -> (u8, u8, u8, u8, &str) {
    (
        u8::from(!path.signals.iter().any(|s| s == "review_finding")),
        u8::from(!path.signals.iter().any(|s| s == "deletion")),
        u8::from(!path.changed_since_read),
        match path.category.as_str() {
            "source" | "configuration" | "binary" => 0,
            _ => 1,
        },
        path.path.as_str(),
    )
}

pub(super) fn cites(task: &Task, attempts: &[Attempt]) -> Vec<FindingCite> {
    let mut out = Vec::new();
    if let Some(state) = &task.review_state {
        for finding in state.findings.iter().flatten() {
            push_finding(&mut out, finding);
        }
    }
    if let Some(circuit) = &task.review_circuit {
        for round in &circuit.history {
            for text in &round.key_findings {
                if let Some(cite) = cite_key_finding(text) {
                    out.push(cite);
                }
            }
        }
    }
    for attempt in attempts {
        if let Some(round) = &attempt.review_round {
            for finding in round.findings.iter().flatten() {
                push_finding(&mut out, finding);
            }
        }
        if let Some(data) = attempt.result.as_ref().and_then(|r| r.data.as_ref()) {
            push_structured(&mut out, data);
        }
    }
    out
}

fn push_finding(out: &mut Vec<FindingCite>, finding: &ReviewFinding) {
    let Some(file) = finding.file.as_deref().map(str::trim).filter(|s| !s.is_empty() && *s != "*") else {
        return;
    };
    out.push(FindingCite { file: file.to_string(), line: line_in_text(&finding.message) });
}

fn cite_key_finding(text: &str) -> Option<FindingCite> {
    let rest = text.trim().strip_prefix('[')?.split_once(']')?.1.trim();
    let (file, message) = rest.split_once(':')?;
    let file = file.trim();
    if file.is_empty() || file == "*" {
        return None;
    }
    Some(FindingCite { file: file.to_string(), line: line_in_text(message) })
}

fn push_structured(out: &mut Vec<FindingCite>, data: &Value) {
    for key in ["findings", "issues", "blockers"] {
        let Some(items) = data.get(key).and_then(Value::as_array) else { continue };
        for item in items {
            let Some(obj) = item.as_object() else { continue };
            let Some(file) = obj
                .get("file")
                .or_else(|| obj.get("path"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "*")
            else {
                continue;
            };
            let line = obj
                .get("line")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .or_else(|| obj.get("message").and_then(Value::as_str).and_then(line_in_text));
            out.push(FindingCite { file: file.to_string(), line });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, change: FileChange) -> ChangedFile {
        ChangedFile { path: path.into(), change }
    }

    fn cite(file: &str, line: Option<u32>) -> FindingCite {
        FindingCite { file: file.into(), line }
    }

    #[test]
    fn categories_follow_path_shape() {
        assert_eq!(classify("src/lib.rs"), "source");
        assert_eq!(classify("docs/guide.md"), "docs");
        assert_eq!(classify("README.md"), "docs");
        assert_eq!(classify("tests/nav.rs"), "test");
        assert_eq!(classify("src/foo_test.rs"), "test");
        assert_eq!(classify("Cargo.toml"), "configuration");
        assert_eq!(classify("assets/logo.png"), "binary");
    }

    #[test]
    fn signals_mark_deletions_and_review_findings() {
        let cites = [cite("src/a.rs", Some(4))];
        let nav = build(
            &[file("src/a.rs", FileChange::Modified), file("src/gone.rs", FileChange::Deleted)],
            ChangeSet::All,
            &cites,
        );
        let found = nav.iter().find(|p| p.path == "src/a.rs").unwrap();
        assert_eq!(found.signals, ["review_finding"]);
        assert_eq!(found.finding_lines, [4]);
        let gone = nav.iter().find(|p| p.path == "src/gone.rs").unwrap();
        assert_eq!(gone.signals, ["deletion"]);
        assert!(gone.finding_lines.is_empty());
    }

    #[test]
    fn sort_prefers_findings_then_deletions_then_fresh_source() {
        let cites = [cite("src/a.rs", Some(1))];
        let nav = build(
            &[
                file("docs/a.md", FileChange::Modified),
                file("src/b.rs", FileChange::Deleted),
                file("src/a.rs", FileChange::Modified),
                file("tests/t.rs", FileChange::Modified),
                file("src/c.rs", FileChange::Modified),
                file("Cargo.toml", FileChange::Modified),
            ],
            ChangeSet::Only(vec!["src/c.rs".into(), "tests/t.rs".into()]),
            &cites,
        );
        let order: Vec<_> = nav.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(order, ["src/a.rs", "src/b.rs", "src/c.rs", "tests/t.rs", "Cargo.toml", "docs/a.md"]);
        assert!(!nav.iter().find(|p| p.path == "docs/a.md").unwrap().changed_since_read);
        assert!(nav.iter().find(|p| p.path == "src/c.rs").unwrap().changed_since_read);
    }

    #[test]
    fn finding_lines_dedup_and_cap_at_eight() {
        let cites =
            [4u32, 4, 9, 2, 9, 1, 8, 7, 6, 5, 3].into_iter().map(|n| cite("src/a.rs", Some(n))).collect::<Vec<_>>();
        assert_eq!(finding_lines(&cites, "src/a.rs"), vec![4, 9, 2, 1, 8, 7, 6, 5]);
        assert_eq!(line_in_text("check line 12, then line 4"), Some(12));
        assert_eq!(line_in_text("Line: 8"), Some(8));
        assert_eq!(line_in_text("deadline slipped"), None);
    }

    #[test]
    fn navigation_keeps_the_highest_priority_sixty_four() {
        let mut files = (0..70).map(|n| file(&format!("p{n:02}.rs"), FileChange::Modified)).collect::<Vec<_>>();
        files.push(file("p99.rs", FileChange::Modified));
        let nav = build(&files, ChangeSet::All, &[cite("p99.rs", Some(3))]);
        assert_eq!(nav.len(), 64);
        assert_eq!(nav[0].path, "p99.rs");
        assert!(nav.iter().all(|p| p.path != "p69.rs"));
    }

    #[test]
    fn structured_payload_lines_are_read_once() {
        let data = serde_json::json!({
            "findings": [
                {"file": "src/a.rs", "line": 10, "message": "again"},
                {"file": "src/a.rs", "line": "10", "message": "dup"},
                {"file": "src/a.rs", "message": "see line 11"}
            ]
        });
        let mut cites = Vec::new();
        push_structured(&mut cites, &data);
        assert_eq!(finding_lines(&cites, "src/a.rs"), vec![10, 11]);
    }
}
