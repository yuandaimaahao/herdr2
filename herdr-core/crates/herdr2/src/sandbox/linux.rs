//! Linux `bwrap` sandbox argument builder.

use super::{RoleAccessMode, SandboxPaths, canonicalize_best_effort, is_root_path};
use std::path::Path;

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(super) fn build_bwrap_argv(
    argv: &[String],
    paths: &SandboxPaths,
    cwd: &str,
    access: RoleAccessMode,
) -> Option<Vec<String>> {
    if argv.is_empty() {
        return None;
    }

    let state_dir = canonicalize_best_effort(&paths.state_dir);
    let secrets_dir = canonicalize_best_effort(&paths.secrets_dir);
    let core_secrets_dir = paths.state_dir.parent().map(|p| canonicalize_best_effort(&p.join("secrets")));
    let cfg_file = canonicalize_best_effort(&paths.config_file);
    let ai_cfg_file = paths.config_file.parent().map(|p| canonicalize_best_effort(&p.join("ai.json")));
    let cwd_path = canonicalize_best_effort(Path::new(cwd));

    // Avoid binding root `/` as tmpfs or read-only if something went wrong with paths.
    if is_root_path(&secrets_dir) || is_root_path(&state_dir) {
        return None;
    }

    let state_str = state_dir.display().to_string();
    let secrets_str = secrets_dir.display().to_string();
    let cfg_str = cfg_file.display().to_string();
    let cwd_str = cwd_path.display().to_string();

    let mut out = vec![
        "bwrap".to_string(),
        "--dev-bind".into(),
        "/".into(),
        "/".into(),
        "--ro-bind".into(),
        state_str.clone(),
        state_str,
    ];

    if cfg_file.exists() {
        out.extend(["--ro-bind".into(), cfg_str.clone(), cfg_str]);
    }
    if let Some(ai_cfg) = ai_cfg_file
        && ai_cfg.exists()
    {
        let s = ai_cfg.display().to_string();
        out.extend(["--ro-bind".into(), s.clone(), s]);
    }

    if !is_root_path(&cwd_path) && cwd_path.is_dir() {
        if access == RoleAccessMode::Readonly {
            out.extend(["--ro-bind".into(), cwd_str.clone(), cwd_str]);
            for target in crate::worktree::provider::readonly_roots(&cwd_path) {
                let target_str = target.display().to_string();
                out.extend(["--ro-bind".into(), target_str.clone(), target_str]);
            }
        } else if cwd_path.starts_with(&state_dir) {
            // Worktrees live inside state_dir/worktrees; re-bind writable after state_dir --ro-bind.
            out.extend(["--bind".into(), cwd_str.clone(), cwd_str]);
        }
    }

    // Mask secrets last so neither --dev-bind / nor writable cwd can reveal coordinator/AI secrets.
    if let Some(core_sec) = core_secrets_dir
        && !is_root_path(&core_sec)
        && core_sec.is_dir()
    {
        out.extend(["--tmpfs".into(), core_sec.display().to_string()]);
    }
    out.extend([
        "--tmpfs".into(),
        secrets_str,
        "--unshare-pid".into(),
        "--proc".into(),
        "/proc".into(),
        "--die-with-parent".into(),
        "--".into(),
    ]);
    out.extend(argv.iter().cloned());
    Some(out)
}
