//! Shared filtering, `--stat` summaries and UTF-8-safe byte pagination for Pair diff views.

use super::*;
use crate::checkpoint::CheckpointFileStat;
use crate::rpc::RpcError;

const MAX_PATCH_BYTES: usize = patch_file::MAX_SAVED_PATCH_BYTES;

/// Validated view over a full diff result (params already passed `validate`).
#[derive(Clone, Debug)]
pub(crate) struct DiffView {
    includes: Vec<String>,
    excludes: Vec<String>,
    stat: bool,
    offset: Option<usize>,
    max_bytes: Option<usize>,
}

/// Reject impossible or conflicting diff view options.
pub(crate) fn validate(p: &PairDiffParams) -> Result<(), RpcError> {
    if p.max_bytes == Some(0) {
        return Err(RpcError::invalid_params("maxBytes must be at least 1"));
    }
    if p.stat && (p.offset.is_some() || p.max_bytes.is_some()) {
        return Err(RpcError::invalid_params("--stat cannot be combined with --offset or --max-bytes"));
    }
    Ok(())
}

/// Single plain include path that can also be pushed down to Git/provider helpers.
pub(crate) fn push_down_path(p: &PairDiffParams) -> Option<String> {
    if p.exclude.iter().any(|e| !e.trim().is_empty()) {
        return None;
    }
    let includes: Vec<&str> = p
        .path
        .iter()
        .map(String::as_str)
        .chain(p.paths.iter().map(String::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    match includes.as_slice() {
        [only] if !only.contains(['*', '?']) => Some((*only).to_string()),
        _ => None,
    }
}

fn normalize_pattern(raw: &str) -> String {
    raw.trim().replace('\\', "/").trim_start_matches("./").to_string()
}

fn normalize_path(raw: &str) -> String {
    raw.trim().replace('\\', "/").trim_start_matches("./").to_string()
}

/// Match one path against a normalized path/prefix/glob pattern.
fn pattern_matches(path: &str, pattern: &str) -> bool {
    let pat = normalize_pattern(pattern);
    if pat.is_empty() {
        return false;
    }
    let path = normalize_path(path);
    if pat.contains(['*', '?']) {
        if verify::glob_matches(pat.as_bytes(), path.as_bytes()) {
            return true;
        }
        if !pat.contains('/') {
            let base = path.rsplit('/').next().unwrap_or(path.as_str());
            return verify::glob_matches(pat.as_bytes(), base.as_bytes());
        }
        false
    } else {
        verify::path_matches_filter(&path, &pat)
            || (!pat.contains('/') && path.rsplit('/').next() == Some(pat.as_str()))
    }
}

fn floor_char_boundary(text: &str, mut idx: usize) -> usize {
    idx = idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

impl DiffView {
    pub(crate) fn from_params(p: &PairDiffParams) -> Self {
        let mut includes: Vec<String> = Vec::new();
        let mut push = |raw: &str| {
            let norm = normalize_pattern(raw);
            if !norm.is_empty() {
                includes.push(norm);
            }
        };
        if let Some(path) = &p.path {
            push(path);
        }
        for path in &p.paths {
            push(path);
        }
        let excludes: Vec<String> = p.exclude.iter().map(|e| normalize_pattern(e)).filter(|e| !e.is_empty()).collect();
        Self { includes, excludes, stat: p.stat, offset: p.offset, max_bytes: p.max_bytes }
    }

    fn matches(&self, path: &str) -> bool {
        let included = self.includes.is_empty() || self.includes.iter().any(|p| pattern_matches(path, p));
        included && !self.excludes.iter().any(|p| pattern_matches(path, p))
    }

    fn filter_files(&self, files: Vec<CheckpointFileStat>) -> Vec<CheckpointFileStat> {
        if self.includes.is_empty() && self.excludes.is_empty() {
            return files;
        }
        files.into_iter().filter(|f| self.matches(&f.path)).collect()
    }

    /// Filter a unified patch section-by-section, keeping file order intact.
    pub(crate) fn filter_patch(&self, patch: &str) -> String {
        if self.includes.is_empty() && self.excludes.is_empty() {
            return patch.to_string();
        }
        let mut out = String::with_capacity(patch.len());
        for section in verify::split_diff_sections(patch) {
            let keep = match verify::diff_section_path(section) {
                Some(path) => self.matches(&path),
                None => self.includes.is_empty(),
            };
            if keep {
                out.push_str(section);
            }
        }
        out
    }

    /// Apply file/patch filtering, populate file stats, and produce the requested page/stat view.
    pub(crate) fn apply(&self, mut result: PairDiffResult) -> PairDiffResult {
        let upstream_truncated = result.truncated;
        let mut files = self.filter_files(std::mem::take(&mut result.files));
        let mut patch = self.filter_patch(&result.patch);
        isolation::fill_diff_stats(&mut files, &patch);
        let total_bytes = patch.len();
        result.files = files;
        result.stat = self.stat;
        result.total_bytes = total_bytes;
        if self.stat {
            result.patch.clear();
            result.next_offset = None;
            result.truncated = upstream_truncated;
            return result;
        }
        let start = floor_char_boundary(&patch, self.offset.unwrap_or(0));
        if start >= total_bytes {
            result.patch.clear();
            result.next_offset = None;
            result.truncated = upstream_truncated;
            return result;
        }
        let budget = self.max_bytes.unwrap_or(MAX_PATCH_BYTES).clamp(1, MAX_PATCH_BYTES);
        let mut end = floor_char_boundary(&patch, start.saturating_add(budget).min(total_bytes));
        if end <= start {
            end = start + patch[start..].chars().next().map(char::len_utf8).unwrap_or(0);
        }
        let more = end < total_bytes;
        result.patch = patch[start..end].to_string();
        result.next_offset = more.then_some(end);
        result.truncated = if more { true } else { upstream_truncated };
        patch.clear();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> CheckpointFileStat {
        CheckpointFileStat { path: path.into(), status: None, added: 0, deleted: 0, binary: false }
    }

    fn patch_with(paths: &[(&str, &str)]) -> String {
        paths
            .iter()
            .map(|(path, body)| {
                format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -0,0 +1 @@\n+{body}\n")
            })
            .collect::<Vec<_>>()
            .join("")
    }

    fn result(files: Vec<CheckpointFileStat>, patch: String) -> PairDiffResult {
        PairDiffResult {
            attempt: false,
            dispatch_id: "dp_1".into(),
            main_addr: "t1".into(),
            pre_ref: "a".into(),
            post_ref: "b".into(),
            files,
            patch,
            truncated: false,
            stat: false,
            total_bytes: 0,
            next_offset: None,
            live: false,
            worktree: None,
        }
    }

    #[test]
    fn patterns_cover_exact_prefix_and_basename_globs() {
        assert!(pattern_matches("src/a/one.txt", "src/a/one.txt"));
        assert!(pattern_matches("src/a/one.txt", "src"));
        assert!(pattern_matches("Cargo.lock", "*.lock"));
        assert!(pattern_matches("nested/Cargo.lock", "*.lock"));
        assert!(pattern_matches("nested/Cargo.lock", "Cargo.lock"));
        assert!(pattern_matches("herdr-core/schema/a.json", "herdr-core/schema/*.json"));
        assert!(pattern_matches("herdr-core/crates/herdr2/schema/a.json", "**/schema/**"));
        assert!(!pattern_matches("src/a/one.txt", "*.md"));
        assert!(!pattern_matches("srcx/one.txt", "src"));
    }

    #[test]
    fn filters_include_exclude_and_stat_clear_patch_after_stats_fill() {
        let patch = patch_with(&[("src/a/one.txt", "one"), ("src/b/two.txt", "two"), ("Cargo.lock", "lock")]);
        let files = vec![file("src/a/one.txt"), file("src/b/two.txt"), file("Cargo.lock")];
        let p = PairDiffParams { paths: vec!["src/**".into()], exclude: vec!["src/b/*".into()], ..Default::default() };
        validate(&p).unwrap();
        let view = DiffView::from_params(&p);
        let out = view.apply(result(files, patch));
        assert_eq!(out.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/a/one.txt"]);
        assert!(out.patch.contains("+one") && !out.patch.contains("+two") && !out.patch.contains("+lock"));
        assert_eq!(out.files[0].added, 1);
        assert_eq!(out.total_bytes, out.patch.len());
        assert_eq!(out.next_offset, None);

        let stat = PairDiffParams { stat: true, ..Default::default() };
        let out = DiffView::from_params(&stat).apply(result(vec![file("x")], patch_with(&[("x", "y")])));
        assert!(out.stat && out.patch.is_empty() && out.total_bytes > 0 && out.next_offset.is_none());
        assert_eq!(out.files[0].added, 1);
    }

    #[test]
    fn pagination_is_utf8_safe_and_reports_next_offsets() {
        let patch = patch_with(&[("x", "héllo")]);
        let p = PairDiffParams { max_bytes: Some(5), ..Default::default() };
        let _ = DiffView::from_params(&p);
        let mut offset = 0usize;
        let mut assembled = String::new();
        let total = patch.len();
        // Drive pages through the explicit offset loop.
        loop {
            let out = DiffView::from_params(&PairDiffParams {
                offset: Some(offset),
                max_bytes: Some(5),
                ..Default::default()
            })
            .apply(result(vec![file("x")], patch.clone()));
            let page = out.patch.clone();
            if let Some(next) = out.next_offset {
                assert!(next > offset && next <= total);
                assert!(out.truncated);
                assembled.push_str(&page);
                offset = next;
            } else {
                assembled.push_str(&page);
                assert!(!out.truncated);
                break;
            }
        }
        assert_eq!(assembled, patch);
        let past = DiffView::from_params(&PairDiffParams { offset: Some(total + 3), ..Default::default() })
            .apply(result(vec![file("x")], patch.clone()));
        assert!(past.patch.is_empty() && past.next_offset.is_none());
        assert_eq!(past.total_bytes, total);
        let mid = DiffView::from_params(&PairDiffParams { offset: Some(1), max_bytes: Some(4), ..Default::default() })
            .apply(result(vec![file("x")], patch));
        assert!(std::str::from_utf8(mid.patch.as_bytes()).is_ok());
        assert!(!mid.patch.is_empty());
    }

    #[test]
    fn validates_limits_and_conflicts() {
        let zero = PairDiffParams { max_bytes: Some(0), ..Default::default() };
        assert_eq!(validate(&zero).unwrap_err().message, "maxBytes must be at least 1");
        let conflict = PairDiffParams { stat: true, offset: Some(1), ..Default::default() };
        assert_eq!(validate(&conflict).unwrap_err().message, "--stat cannot be combined with --offset or --max-bytes");
        let single = PairDiffParams { path: Some("src".into()), ..Default::default() };
        assert_eq!(push_down_path(&single).as_deref(), Some("src"));
        let glob = PairDiffParams { path: Some("src/*.rs".into()), ..Default::default() };
        assert_eq!(push_down_path(&glob), None);
        let excluded =
            PairDiffParams { path: Some("src".into()), exclude: vec!["*.lock".into()], ..Default::default() };
        assert_eq!(push_down_path(&excluded), None);
    }
}
