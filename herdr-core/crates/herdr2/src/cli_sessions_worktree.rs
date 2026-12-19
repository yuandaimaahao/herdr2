//! Linked Git worktree discovery for CLI session workspaces: the pure
//! `git worktree list --porcelain` parser, its bounded invocation, and the
//! workspace set (main repository + linked worktrees + the queried folder)
//! that session listing scans and attributes.

use std::path::Path;

use crate::pty_transcript::normalize_cwd;

/// One entry of `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeEntry {
    pub path: String,
    /// Branch name without `refs/heads/`; `None` when detached or bare.
    pub branch: Option<String>,
    /// Commit the worktree's HEAD points at, when reported.
    pub head: Option<String>,
    pub bare: bool,
    pub detached: bool,
}

/// Pure: parses `git worktree list --porcelain` output into entries, in the
/// order git reports them (the first is the main worktree). `locked` and
/// `prunable` annotations are ignored; anything before the first `worktree`
/// line is skipped.
pub(crate) fn parse_worktree_porcelain(out: &str) -> Vec<WorktreeEntry> {
    let mut entries: Vec<WorktreeEntry> = Vec::new();
    for line in out.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            entries.push(WorktreeEntry {
                path: path.trim().to_string(),
                branch: None,
                head: None,
                bare: false,
                detached: false,
            });
            continue;
        }
        let Some(entry) = entries.last_mut() else { continue };
        if let Some(branch) = line.strip_prefix("branch ") {
            let short = branch.trim().strip_prefix("refs/heads/").unwrap_or(branch.trim());
            entry.branch = (!short.is_empty()).then(|| short.to_string());
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            entry.head = Some(head.trim().to_string());
        } else if line.trim() == "bare" {
            entry.bare = true;
        } else if line.trim() == "detached" {
            entry.detached = true;
        }
    }
    entries.retain(|e| !e.path.is_empty());
    entries
}

/// Bounded `git worktree list --porcelain` for the repository containing
/// `dir`: empty when `git` is missing, `dir` is outside any repository, or
/// the command fails. Safe fallback everywhere.
pub(crate) fn list_worktrees(dir: &Path) -> Vec<WorktreeEntry> {
    let out = crate::platform::bg_command("git")
        .args(["-C", &dir.to_string_lossy(), "worktree", "list", "--porcelain"])
        .output();
    match out {
        Ok(out) if out.status.success() => parse_worktree_porcelain(&String::from_utf8_lossy(&out.stdout)),
        _ => Vec::new(),
    }
}

/// One workspace whose CLI sessions belong together: the main repository
/// worktree, a linked worktree, or the queried folder itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeWorkspace {
    /// Path aliases of this one place, to match session cwds against.
    pub targets: Vec<String>,
    /// Where sessions of this workspace ran (primary normalized path).
    pub cwd: String,
    /// True for a linked worktree; never for the main worktree.
    pub is_worktree: bool,
    /// Short display name (folder basename) for linked worktrees.
    pub name: Option<String>,
    /// Git branch of that linked worktree, when known.
    pub branch: Option<String>,
}

/// The set of workspaces to scan for CLI sessions around `cwd`: the queried
/// folder (so a subfolder query still finds its own sessions), plus the main
/// Git repository and every linked worktree when `cwd` sits inside one.
/// Paths are canonicalized and deduplicated; a folder outside any repository
/// yields just the queried folder.
pub(crate) fn workspace_worktrees(cwd: &str) -> Vec<WorktreeWorkspace> {
    let norm = normalize_cwd(cwd);
    let mut spaces: Vec<WorktreeWorkspace> = Vec::new();
    let mut seen: Vec<String> = Vec::new();

    let push = |targets: Vec<String>,
                is_worktree: bool,
                name: Option<String>,
                branch: Option<String>,
                spaces: &mut Vec<WorktreeWorkspace>,
                seen: &mut Vec<String>| {
        let Some(primary) = targets.iter().map(|t| t.trim()).find(|t| !t.is_empty()) else {
            return;
        };
        let primary = primary.to_string();
        if seen.iter().any(|s| s == &primary) {
            return;
        }
        seen.push(primary.clone());
        spaces.push(WorktreeWorkspace { targets, cwd: primary, is_worktree, name, branch });
    };

    // The main worktree and every linked one, when the folder sits in a
    // repository. The first entry is the main worktree; every later one is a
    // linked worktree. Bare entries have no working tree to scan.
    let mut entries = list_worktrees(Path::new(&norm));
    if entries.is_empty()
        && let Some(repo) = crate::checkpoint::probe_repo(Path::new(&norm))
    {
        entries = list_worktrees(&repo.toplevel);
    }
    for (index, entry) in entries.into_iter().enumerate() {
        if entry.bare {
            continue;
        }
        let is_worktree = index > 0;
        let mut targets = vec![normalize_cwd(&entry.path)];
        if let Ok(canon) = std::fs::canonicalize(Path::new(&entry.path)) {
            let cn = normalize_cwd(&canon.to_string_lossy());
            if !cn.is_empty() && !targets.contains(&cn) {
                targets.push(cn);
            }
        }
        let name = is_worktree.then(|| folder_basename(&entry.path));
        push(targets, is_worktree, name, entry.branch, &mut spaces, &mut seen);
    }

    // The queried folder itself, so sessions that ran in a subfolder (or
    // outside any repository) still match. Inside a linked worktree it
    // inherits that worktree's attribution.
    if !norm.is_empty() {
        let mut targets = vec![norm.clone()];
        let canon = std::fs::canonicalize(Path::new(&norm)).ok().map(|p| normalize_cwd(&p.to_string_lossy()));
        if let Some(cn) = canon.filter(|cn| !cn.is_empty() && cn != &norm) {
            targets.push(cn);
        }
        let inside =
            spaces.iter().rev().find(|ws| targets.iter().any(|t| Path::new(t).starts_with(Path::new(&ws.cwd))));
        let (is_worktree, name, branch) = match inside {
            Some(ws) if ws.is_worktree => (true, ws.name.clone(), ws.branch.clone()),
            _ => (false, None, None),
        };
        push(targets, is_worktree, name, branch, &mut spaces, &mut seen);
    }
    spaces
}

/// Runs a per-cwd locator over the workspace candidates, first hit wins.
pub(crate) fn first_locate<T>(cwds: &[Option<String>], locate: impl Fn(Option<&str>) -> Option<T>) -> Option<T> {
    cwds.iter().find_map(|c| locate(c.as_deref()))
}

/// Reconciles `active_sid` when it does not match any discovered session in `sessions` (e.g.
/// when an ephemeral helper hook overwrote `cli_session_id`) by checking whether `transcript_path`
/// maps to one of the discovered sessions.
pub(crate) fn reconcile_active_session_id(
    sessions: &[crate::cli_sessions::CliSessionSummary],
    active_sid: &mut Option<String>,
    norm_active_agent: Option<&str>,
    canon_agent: &str,
    transcript_path: Option<&str>,
) {
    let agent_matches = |s: &crate::cli_sessions::CliSessionSummary| match norm_active_agent {
        Some(act) => s.agent == act,
        None => true,
    };
    if let Some(cur) = active_sid.as_deref()
        && sessions.iter().any(|s| agent_matches(s) && s.session_id == cur)
    {
        return;
    }
    let Some(tp) = transcript_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let hint = norm_active_agent.or_else(|| (canon_agent != "all").then_some(canon_agent));
    let Some(tp_sid) = crate::pty_transcript::session_id_from_transcript_path(Path::new(tp), hint) else {
        return;
    };
    if sessions.iter().any(|s| agent_matches(s) && s.session_id == tp_sid) {
        *active_sid = Some(tp_sid);
    }
}

fn folder_basename(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    Path::new(trimmed)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_parses_main_linked_detached_and_ignores_annotations() {
        let out = "\
worktree /repos/main
HEAD abc123def4567890abcdef1234567890abcdef12
branch refs/heads/main

worktree /repos/wt feature
HEAD 1111222233334444555566667777888899990000
branch refs/heads/feature/deep/name
locked reason why

worktree /repos/detached
HEAD 2222333344445555666677778888999900001111
detached

worktree /repos/bare
bare
";
        let entries = parse_worktree_porcelain(out);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].path, "/repos/main");
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert!(!entries[0].bare && !entries[0].detached);
        assert_eq!(entries[1].path, "/repos/wt feature", "paths keep their spaces");
        assert_eq!(entries[1].branch.as_deref(), Some("feature/deep/name"), "refs/heads/ is stripped");
        assert!(entries[1].head.as_deref().is_some_and(|h| h.starts_with("1111")));
        assert_eq!(entries[2].branch, None, "detached has no branch");
        assert!(entries[2].detached);
        assert!(entries[3].bare);
        assert_eq!(entries[3].branch, None);
    }

    #[test]
    fn porcelain_is_safe_on_empty_malformed_and_prefixless_input() {
        assert_eq!(parse_worktree_porcelain(""), Vec::new());
        assert_eq!(parse_worktree_porcelain("garbage\nlines\n"), Vec::new());
        assert_eq!(parse_worktree_porcelain("worktree \n"), Vec::new(), "a pathless entry is dropped");
        let one = parse_worktree_porcelain("worktree /only\n");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].path, "/only");
        assert!(one[0].branch.is_none());
        // `locked`/`prunable` before any worktree line do not create entries.
        assert_eq!(
            parse_worktree_porcelain("prunable\nlocked why\nworktree /x\n"),
            parse_worktree_porcelain("worktree /x\n")
        );
    }

    #[test]
    fn bare_repos_skip_the_bare_entry_and_mark_later_worktrees_linked() {
        // This mirrors workspace_worktrees' rule set without touching the filesystem.
        let entries =
            parse_worktree_porcelain("worktree /srv/bare.git\nbare\n\nworktree /srv/w1\nbranch refs/heads/a\n");
        assert!(entries[0].bare);
        assert_eq!(entries[1].branch.as_deref(), Some("a"));
    }
}
