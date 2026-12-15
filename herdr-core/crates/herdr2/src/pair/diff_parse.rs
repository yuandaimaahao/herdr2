//! Unified diff (`git diff` and headerless/commanded `diff -u`) file-stat parser supporting
//! multi-repo `--src-prefix` / `--dst-prefix` headers, hunk line-count tracking, pure/modified
//! renames & copies, unquoted spaces, and Git C/octal quoted path decoding.

use crate::checkpoint::CheckpointFileStat;
use std::collections::BTreeMap;

/// Parses file paths and `+added / -deleted` line counts from standard `git diff` or `diff -u` patches
/// (including multi-repo `--src-prefix=a/<repo>/ --dst-prefix=b/<repo>/` patches).
pub(crate) fn parse_unified_diff_stats(patch: &str) -> Vec<CheckpointFileStat> {
    struct FileCursor {
        path: Option<String>,
        status: Option<&'static str>,
        binary: bool,
        added: u64,
        deleted: u64,
        in_hunk: bool,
        old_rem: u64,
        new_rem: u64,
        /// `diff --git` a-side with the `a/` prefix removed, used to recover `<repo>/` on rename/copy.
        a_path: Option<String>,
        /// `rename from` / `copy from` path (no custom diff prefix).
        meta_from: Option<String>,
    }

    let mut ordered_paths: Vec<String> = Vec::new();
    let mut by_path: BTreeMap<String, CheckpointFileStat> = BTreeMap::new();
    let mut cur = FileCursor {
        path: None,
        status: None,
        binary: false,
        added: 0,
        deleted: 0,
        in_hunk: false,
        old_rem: 0,
        new_rem: 0,
        a_path: None,
        meta_from: None,
    };

    let flush = |cur: &mut FileCursor, ordered: &mut Vec<String>, map: &mut BTreeMap<String, CheckpointFileStat>| {
        if let Some(p) = cur.path.take()
            && !p.is_empty()
        {
            if let Some(existing) = map.get_mut(&p) {
                existing.added = existing.added.saturating_add(cur.added);
                existing.deleted = existing.deleted.saturating_add(cur.deleted);
                existing.binary |= cur.binary;
            } else {
                ordered.push(p.clone());
                map.insert(
                    p.clone(),
                    CheckpointFileStat {
                        path: p,
                        status: Some(cur.status.unwrap_or("M").to_string()),
                        added: cur.added,
                        deleted: cur.deleted,
                        binary: cur.binary,
                    },
                );
            }
        }
        cur.status = None;
        cur.binary = false;
        cur.added = 0;
        cur.deleted = 0;
        cur.in_hunk = false;
        cur.old_rem = 0;
        cur.new_rem = 0;
        cur.a_path = None;
        cur.meta_from = None;
    };

    let lines: Vec<&str> = patch.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(&mut cur, &mut ordered_paths, &mut by_path);
            if let Some((a, b)) = parse_git_diff_sides(rest) {
                cur.a_path = (!a.is_empty()).then_some(a);
                cur.path = (!b.is_empty()).then_some(b);
            }
            i += 1;
            continue;
        }
        if let Some(rest) = line.strip_prefix("diff -u ") {
            flush(&mut cur, &mut ordered_paths, &mut by_path);
            cur.path = diff_u_initial_path(rest);
            i += 1;
            continue;
        }
        if line.starts_with("@@ ") {
            if cur.path.is_some() {
                cur.in_hunk = true;
                if let Some((old_n, new_n)) = parse_hunk_remainings(line) {
                    cur.old_rem = old_n;
                    cur.new_rem = new_n;
                } else {
                    cur.old_rem = u64::MAX;
                    cur.new_rem = u64::MAX;
                }
            }
            i += 1;
            continue;
        }
        if cur.in_hunk && (cur.old_rem > 0 || cur.new_rem > 0) {
            if line.starts_with('\\') {
                i += 1;
                continue;
            }
            if line.starts_with('+') {
                cur.added += 1;
                cur.new_rem = cur.new_rem.saturating_sub(1);
            } else if line.starts_with('-') {
                cur.deleted += 1;
                cur.old_rem = cur.old_rem.saturating_sub(1);
            } else if line.starts_with(' ') || line.is_empty() {
                cur.old_rem = cur.old_rem.saturating_sub(1);
                cur.new_rem = cur.new_rem.saturating_sub(1);
            }
            i += 1;
            continue;
        }
        if !cur.in_hunk {
            if let Some(src) = diff_meta_dest(line, "rename from ") {
                cur.meta_from = Some(src);
                i += 1;
                continue;
            }
            if let Some(src) = diff_meta_dest(line, "copy from ") {
                cur.meta_from = Some(src);
                i += 1;
                continue;
            }
            if let Some(dest) = diff_meta_dest(line, "rename to ") {
                cur.status = Some("R");
                cur.path = Some(with_repo_prefix(&dest, &cur.path, &cur.a_path, &cur.meta_from));
                i += 1;
                continue;
            }
            if let Some(dest) = diff_meta_dest(line, "copy to ") {
                cur.status = Some("C");
                cur.path = Some(with_repo_prefix(&dest, &cur.path, &cur.a_path, &cur.meta_from));
                i += 1;
                continue;
            }
        }
        let next_is_plus_header = lines.get(i + 1).is_some_and(|next| next.starts_with("+++ "));
        if line.starts_with("--- ") && (!cur.in_hunk || next_is_plus_header) {
            if cur.in_hunk {
                flush(&mut cur, &mut ordered_paths, &mut by_path);
            }
            apply_old_file_header(line, &mut cur.path, &mut cur.status);
            i += 1;
            if lines.get(i).is_some_and(|next| next.starts_with("+++ ")) {
                apply_new_file_header(lines[i], &mut cur.path, &mut cur.status);
                i += 1;
            }
            continue;
        }
        if !cur.in_hunk && line.starts_with("+++ ") {
            apply_new_file_header(line, &mut cur.path, &mut cur.status);
            i += 1;
            continue;
        }
        if !cur.in_hunk {
            if line.starts_with("new file mode ") {
                cur.status = Some("A");
            } else if line.starts_with("deleted file mode ") {
                cur.status = Some("D");
            } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                cur.binary = true;
            }
        }
        i += 1;
    }
    flush(&mut cur, &mut ordered_paths, &mut by_path);
    ordered_paths.into_iter().filter_map(|p| by_path.remove(&p)).collect()
}

fn parse_git_diff_sides(rest: &str) -> Option<(String, String)> {
    let rest = rest.trim();
    if rest.starts_with('"') {
        let (a_raw, rem) = take_git_path_token(rest)?;
        let rem = rem.trim_start();
        let b_raw = if rem.starts_with('"') { take_git_path_token(rem)?.0 } else { rem.to_string() };
        return Some((strip_ab_prefix(&a_raw), strip_ab_prefix(&b_raw)));
    }
    if let Some(q_idx) = rest.find(" \"") {
        let a_raw = &rest[..q_idx];
        let (b_raw, _) = take_git_path_token(&rest[q_idx + 1..])?;
        return Some((strip_ab_prefix(a_raw), strip_ab_prefix(&b_raw)));
    }
    if rest.len() % 2 == 1 && rest.as_bytes()[rest.len() / 2] == b' ' {
        let mid = rest.len() / 2;
        let a_s = strip_ab_prefix(&rest[..mid]);
        let b_s = strip_ab_prefix(&rest[mid + 1..]);
        if a_s == b_s {
            return Some((a_s, b_s));
        }
    }
    if let Some((a_raw, b_tail)) = rest.split_once(" b/") {
        return Some((strip_ab_prefix(a_raw), b_tail.trim_start_matches("./").to_string()));
    }
    let (a_raw, rem) = take_git_path_token(rest)?;
    let (b_raw, _) = take_git_path_token(rem)?;
    Some((strip_ab_prefix(&a_raw), strip_ab_prefix(&b_raw)))
}

fn parse_hunk_remainings(line: &str) -> Option<(u64, u64)> {
    let rest = line.strip_prefix("@@ ")?;
    let mut parts = rest.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    Some((parse_hunk_count(old)?, parse_hunk_count(new)?))
}

fn parse_hunk_count(spec: &str) -> Option<u64> {
    match spec.split_once(',') {
        Some((_, count)) => count.parse().ok(),
        None => Some(1),
    }
}

/// Last operand of `diff -u <from> <to>`; leaves path unset on `/dev/null` deletions so `---` supplies it.
fn diff_u_initial_path(rest: &str) -> Option<String> {
    let trimmed = rest.trim();
    if trimmed.ends_with("/dev/null") {
        return None;
    }
    let mut last = None;
    let mut cur = trimmed;
    while !cur.is_empty() {
        let (tok, next) = if let Some(after_sq) = cur.strip_prefix('\'')
            && let Some(end) = after_sq.find('\'')
        {
            (after_sq[..end].to_string(), &after_sq[end + 1..])
        } else {
            let Some(pair) = take_git_path_token(cur) else { break };
            pair
        };
        if tok != "/dev/null" && !tok.starts_with('-') {
            let stripped = strip_ab_prefix(&tok);
            if !stripped.is_empty() {
                last = Some(stripped);
            }
        }
        cur = next.trim_start();
    }
    last
}

fn clean_diff_header_side(raw: &str) -> String {
    let raw = raw.trim();
    if raw.starts_with('"')
        && let Some((path, _)) = take_git_path_token(raw)
    {
        return path;
    }
    let before_tab = raw.split('\t').next().unwrap_or(raw).trim();
    unquote_git_path(before_tab)
}

fn strip_ab_prefix(p: &str) -> String {
    p.strip_prefix("b/").or_else(|| p.strip_prefix("a/")).unwrap_or(p).trim_start_matches("./").to_string()
}

fn apply_old_file_header(line: &str, cur_path: &mut Option<String>, cur_status: &mut Option<&'static str>) {
    let old_p = clean_diff_header_side(line.trim_start_matches("--- "));
    if old_p == "/dev/null" {
        *cur_status = Some("A");
    } else if cur_path.is_none() {
        *cur_path = Some(strip_ab_prefix(&old_p));
    }
}

fn apply_new_file_header(line: &str, cur_path: &mut Option<String>, cur_status: &mut Option<&'static str>) {
    let new_p = clean_diff_header_side(line.trim_start_matches("+++ "));
    if new_p == "/dev/null" {
        *cur_status = Some("D");
    } else {
        *cur_path = Some(strip_ab_prefix(&new_p));
    }
}

fn diff_meta_dest(line: &str, prefix: &str) -> Option<String> {
    let rest = line.strip_prefix(prefix)?.trim();
    let path = if rest.starts_with('"') { take_git_path_token(rest).map(|(p, _)| p)? } else { rest.to_string() };
    (!path.is_empty()).then_some(path)
}

fn with_repo_prefix(dest: &str, cur_path: &Option<String>, a_path: &Option<String>, from: &Option<String>) -> String {
    if let Some(prefixed) = a_path.as_deref().zip(from.as_deref()).and_then(|(full, tail)| {
        let prefix = strip_meta_prefix(full, tail)?;
        Some(join_meta_prefix(prefix, dest))
    }) {
        return prefixed;
    }
    if let Some(cur) = cur_path
        && (cur == dest || (!dest.is_empty() && cur.ends_with(&format!("/{dest}"))))
    {
        return cur.clone();
    }
    dest.to_string()
}

fn strip_meta_prefix<'a>(full: &'a str, tail: &str) -> Option<&'a str> {
    if tail.is_empty() {
        return None;
    }
    if full == tail {
        return Some("");
    }
    full.strip_suffix(tail)?.strip_suffix('/')
}

fn join_meta_prefix(prefix: &str, dest: &str) -> String {
    if prefix.is_empty() { dest.to_string() } else { format!("{prefix}/{dest}") }
}

fn take_git_path_token(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[0] != b'"' {
        let end = s.find(char::is_whitespace).unwrap_or(s.len());
        if end == 0 {
            return None;
        }
        return Some((s[..end].to_string(), &s[end..]));
    }
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if i + 1 >= bytes.len() {
                return None;
            }
            if (b'0'..=b'7').contains(&bytes[i + 1]) {
                i += 2;
                let mut n = 1;
                while n < 3 && i < bytes.len() && (b'0'..=b'7').contains(&bytes[i]) {
                    i += 1;
                    n += 1;
                }
            } else {
                i += 2;
            }
            continue;
        }
        if bytes[i] == b'"' {
            return Some((unquote_git_path(&s[..=i]), &s[i + 1..]));
        }
        i += 1;
    }
    None
}

fn unquote_git_path(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        decode_git_c_quoted(&t[1..t.len() - 1])
    } else {
        t.to_string()
    }
}

fn decode_git_c_quoted(body: &str) -> String {
    let bytes = body.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            out.push(b'\\');
            break;
        }
        let b = bytes[i];
        if (b'0'..=b'7').contains(&b) {
            let mut val = u32::from(b - b'0');
            i += 1;
            let mut n = 1;
            while n < 3 && i < bytes.len() && (b'0'..=b'7').contains(&bytes[i]) {
                val = val * 8 + u32::from(bytes[i] - b'0');
                i += 1;
                n += 1;
            }
            out.push(val as u8);
            continue;
        }
        out.push(match b {
            b'\\' => b'\\',
            b'"' => b'"',
            b'a' => 0x07,
            b'b' => 0x08,
            b'f' => 0x0c,
            b't' => b'\t',
            b'n' => b'\n',
            b'r' => b'\r',
            b'v' => 0x0b,
            other => other,
        });
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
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
        assert_eq!((stats[0].added, stats[0].deleted, stats[0].status.as_deref()), (2, 1, Some("M")));
        assert_eq!(stats[1].path, "vendor/TranSystemServer/Common.java");
        assert_eq!((stats[1].added, stats[1].deleted), (1, 0));
        assert_eq!(stats[2].path, "vendor/TranSystemServer/NewHelper.java");
        assert_eq!((stats[2].added, stats[2].status.as_deref()), (1, Some("A")));
    }

    #[test]
    fn parses_headerless_and_blank_context_unified_diffs_without_false_splits() {
        let patch = "\
--- a/first.rs\t2024-01-01
+++ b/first.rs\t2024-01-02
@@ -1,8 +1,7 @@
 fn keep() {

-old_line
+new_line
---not-a-header
--- a
 still here
--- a/still-in-hunk
+replacement
+++ plusplus-payload
 }
--- a/dashy.txt
+++ b/dashy.txt
@@ -1 +1 @@
--- old
+++ new
--- a/after.txt
+++ b/after.txt
@@ -1 +1 @@
-a
\\ No newline at end of file
+b
";
        let stats = parse_unified_diff_stats(patch);
        assert_eq!(stats.len(), 3, "{stats:?}");
        assert_eq!((stats[0].path.as_str(), stats[0].added, stats[0].deleted), ("first.rs", 3, 4));
        assert_eq!((stats[1].path.as_str(), stats[1].added, stats[1].deleted), ("dashy.txt", 1, 1));
        assert_eq!((stats[2].path.as_str(), stats[2].added, stats[2].deleted), ("after.txt", 1, 1));
    }

    #[test]
    fn parses_git_renames_copies_unquoted_spaces_diff_u_deletions_and_c_escapes() {
        assert_eq!(unquote_git_path(r#""caf\303\251.txt""#), "café.txt");
        assert_eq!(unquote_git_path(r#""\a\b\f\v\\\"\t\n\r""#), "\x07\x08\x0c\x0b\\\"\t\n\r");
        let patch = r#"diff --git a/repo a/src/old.rs b/repo a/src/new.rs
similarity index 100%
rename from src/old.rs
rename to src/new.rs
diff --git a/repo_b/src/old.rs b/repo_b/src/new.rs
similarity index 80%
rename from src/old.rs
rename to src/new.rs
--- a/repo_b/src/old.rs
+++ b/repo_b/src/new.rs
@@ -1 +1 @@
-old
+new
diff --git a/two words.sh b/two words.sh
old mode 100644
new mode 100755
diff --git a/repo_b/orig.rs b/repo_b/copy.rs
similarity index 100%
copy from orig.rs
copy to copy.rs
diff --git "a/cafe.txt" "b/caf\303\251.txt"
similarity index 100%
rename from cafe.txt
rename to "caf\303\251.txt"
diff -u 'old file.txt' /dev/null
--- old file.txt
+++ /dev/null
@@ -1 +0,0 @@
-gone
"#;
        let stats = parse_unified_diff_stats(patch);
        assert_eq!(stats.len(), 6, "{stats:?}");
        assert_eq!((stats[0].path.as_str(), stats[0].status.as_deref()), ("repo a/src/new.rs", Some("R")));
        assert_eq!(
            (stats[1].path.as_str(), stats[1].status.as_deref(), stats[1].added),
            ("repo_b/src/new.rs", Some("R"), 1)
        );
        assert_eq!((stats[2].path.as_str(), stats[2].status.as_deref()), ("two words.sh", Some("M")));
        assert_eq!((stats[3].path.as_str(), stats[3].status.as_deref()), ("repo_b/copy.rs", Some("C")));
        assert_eq!((stats[4].path.as_str(), stats[4].status.as_deref()), ("café.txt", Some("R")));
        assert_eq!(
            (stats[5].path.as_str(), stats[5].status.as_deref(), stats[5].deleted),
            ("old file.txt", Some("D"), 1)
        );
    }
}
