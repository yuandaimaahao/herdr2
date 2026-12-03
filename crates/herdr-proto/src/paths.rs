//! Canonical cross-platform path normalization helpers (`~` expansion and
//! Windows `\\?\` verbatim prefix stripping).

use std::path::{Path, PathBuf};

/// Expands a leading `~`, `~/...`, or `~\...` against `home`.
/// Leaves non-tilde paths untouched.
pub fn expand_user_path(raw: &str, home: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix(r"~\"))
    {
        let rest = rest.trim_start_matches(['/', '\\']);
        if rest.is_empty() {
            return home.to_path_buf();
        }
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

/// Strips Win32 verbatim prefixes (`\\?\` and `\\?\UNC\`) returned by `Path::canonicalize()`
/// on Windows, while acting as a clean pass-through for non-verbatim paths.
pub fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tilde_variants_safely() {
        let home = Path::new("/home/alice");
        assert_eq!(expand_user_path("~", home), PathBuf::from("/home/alice"));
        assert_eq!(expand_user_path("~/", home), PathBuf::from("/home/alice"));
        assert_eq!(
            expand_user_path("~/work/repo", home),
            PathBuf::from("/home/alice/work/repo")
        );
        assert_eq!(
            expand_user_path(r"~\work\repo", home),
            PathBuf::from(r"/home/alice/work\repo")
        );
        assert_eq!(
            expand_user_path("~other/repo", home),
            PathBuf::from("~other/repo")
        );
        assert_eq!(
            expand_user_path("/abs/path", home),
            PathBuf::from("/abs/path")
        );
    }

    #[test]
    fn strips_windows_verbatim_prefixes() {
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\C:\Users\dev\repo")),
            PathBuf::from(r"C:\Users\dev\repo")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\UNC\server\share\dir")),
            PathBuf::from(r"\\server\share\dir")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new("/tmp/repo")),
            PathBuf::from("/tmp/repo")
        );
    }
}
