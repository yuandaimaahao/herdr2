use super::linux::build_bwrap_argv;
use super::macos::{MACOS_SANDBOX_EXEC_PATH, build_macos_sandbox_argv, build_macos_sbpl_profile, sbpl_escape};
use super::windows::build_windows_sandbox_argv;
use super::*;
use crate::paths::Paths;

fn test_paths(base: &Path) -> SandboxPaths {
    let p = Paths {
        socket: base.join("s.sock"),
        holder_socket: base.join("h.sock"),
        state: base.join("state"),
        config: base.join("config/config.toml"),
    };
    SandboxPaths::from_paths(&p)
}

#[test]
fn wrap_falls_back_cleanly_when_isolation_disabled() {
    let base = std::env::temp_dir().join("drove-test-sb-disabled");
    let paths = test_paths(&base);
    let argv = vec!["python3".into(), "agent.py".into()];
    let (out, mode) = wrap_worker_argv_with_roots(&argv, &paths, "/tmp", RoleAccessMode::Writable, false);
    assert_eq!(out, argv);
    assert_eq!(mode, "none");
}

#[test]
fn sbpl_escape_handles_spaces_quotes_backslashes_and_trailing_slashes() {
    assert_eq!(sbpl_escape(Path::new("/Users/dev/my project/")), Some("\"/Users/dev/my project\"".into()));
    assert_eq!(sbpl_escape(Path::new("/Users/a\"b\\c")), Some("\"/Users/a\\\"b\\\\c\"".into()));
    assert_eq!(sbpl_escape(Path::new("/")), Some("\"/\"".into()));
    assert_eq!(sbpl_escape(Path::new("/bad\npath")), None);
    assert_eq!(sbpl_escape(Path::new("")), None);
}

#[test]
fn macos_sbpl_profile_isolates_secrets_state_readonly_cwd_and_allows_worktree() {
    let root = std::env::temp_dir().join(format!(
        "drove-test-sb-mac-{}-{}",
        std::process::id(),
        crate::platform::random_hex()
    ));
    let paths = test_paths(&root);
    paths.ensure_dirs().unwrap();
    let core_secrets = root.join("state/secrets");
    std::fs::create_dir_all(&core_secrets).unwrap();
    let project_dir = root.join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let worktree_dir = paths.state_dir.join("worktrees/run-1/wt-1");
    std::fs::create_dir_all(&worktree_dir).unwrap();

    let state_canon = canonicalize_best_effort(&paths.state_dir);
    let secrets_canon = canonicalize_best_effort(&paths.secrets_dir);
    let core_secrets_canon = canonicalize_best_effort(&core_secrets);
    let project_canon = canonicalize_best_effort(&project_dir);
    let worktree_canon = canonicalize_best_effort(&worktree_dir);

    // 1. Readonly role on normal project dir denies writes to state, config, project, and denies r/w to secrets.
    let ro = build_macos_sbpl_profile(&paths, project_dir.to_str().unwrap(), RoleAccessMode::Readonly).unwrap();
    assert!(ro.starts_with("(version 1)\n(allow default)\n"));
    assert!(ro.contains(&format!("(deny file-write* (subpath \"{}\"))", state_canon.display())));
    assert!(ro.contains(&format!("(deny file-write* (subpath \"{}\"))", project_canon.display())));
    let sec_rule = format!("(deny file-read* file-write* (subpath \"{}\"))", secrets_canon.display());
    let core_sec_rule = format!("(deny file-read* file-write* (subpath \"{}\"))", core_secrets_canon.display());
    assert!(ro.contains(&core_sec_rule));
    assert!(ro.ends_with(&sec_rule));

    // 2. Writable role inside state_dir/worktrees re-allows worktree writes AFTER denying state_dir,
    //    and STILL denies secrets AFTER re-allowing the worktree.
    let wt = build_macos_sbpl_profile(&paths, worktree_dir.to_str().unwrap(), RoleAccessMode::Writable).unwrap();
    let state_deny_pos = wt.find(&format!("(deny file-write* (subpath \"{}\"))", state_canon.display())).unwrap();
    let wt_allow_pos = wt.find(&format!("(allow file-write* (subpath \"{}\"))", worktree_canon.display())).unwrap();
    let sec_deny_pos = wt.find(&sec_rule).unwrap();
    assert!(state_deny_pos < wt_allow_pos, "worktree allow must follow state_dir deny");
    assert!(wt_allow_pos < sec_deny_pos, "secrets deny must follow worktree allow");

    // 3. Wrapped argv places `--` right before inner command so preset detectors work.
    let argv = vec!["agy".into(), "acp".into()];
    let wrapped = build_macos_sandbox_argv(
        MACOS_SANDBOX_EXEC_PATH,
        &argv,
        &paths,
        project_dir.to_str().unwrap(),
        RoleAccessMode::Readonly,
    )
    .unwrap();
    assert_eq!(wrapped[0], MACOS_SANDBOX_EXEC_PATH);
    assert_eq!(wrapped[1], "-p");
    assert_eq!(wrapped[3], "--");
    assert_eq!(&wrapped[4..], &["agy", "acp"]);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn windows_sandbox_argv_uses_internal_subcommand_and_separator() {
    let exe = Path::new(r"C:\Users\dev\bin\herdr2.exe");
    let argv = vec!["codex-acp".into(), "--stdio".into()];
    let wrapped = build_windows_sandbox_argv(exe, &argv, false).unwrap();
    assert_eq!(
        wrapped,
        vec![r"C:\Users\dev\bin\herdr2.exe", WINDOWS_SANDBOX_SUBCOMMAND, "--", "codex-acp", "--stdio",]
    );
    let restricted = build_windows_sandbox_argv(exe, &argv, true).unwrap();
    assert_eq!(
        restricted,
        vec![
            r"C:\Users\dev\bin\herdr2.exe",
            WINDOWS_SANDBOX_SUBCOMMAND,
            WINDOWS_RESTRICTED_TOKEN_FLAG,
            "--",
            "codex-acp",
            "--stdio",
        ]
    );
}

#[test]
fn sandbox_preference_parses_off_job_object_and_restricted_token() {
    assert_eq!(parse_sandbox_preference(None), SandboxPreference::Auto);
    assert_eq!(parse_sandbox_preference(Some("auto")), SandboxPreference::Auto);
    assert_eq!(parse_sandbox_preference(Some("off")), SandboxPreference::Off);
    assert_eq!(parse_sandbox_preference(Some("none")), SandboxPreference::Off);
    assert_eq!(parse_sandbox_preference(Some("false")), SandboxPreference::Off);
    assert_eq!(parse_sandbox_preference(Some("job-object")), SandboxPreference::WindowsJobObject);
    assert_eq!(parse_sandbox_preference(Some("restricted-token")), SandboxPreference::WindowsRestrictedToken);
}

#[test]
fn bwrap_argv_does_not_false_match_sibling_dir_prefix() {
    let root = std::env::temp_dir().join(format!(
        "drove-test-sb-bwrap-{}-{}",
        std::process::id(),
        crate::platform::random_hex()
    ));
    let paths = test_paths(&root);
    paths.ensure_dirs().unwrap();
    // Sibling directory whose string prefix matches `<state>/drove` (".../drove2")
    let sibling = root.join("state/drove2");
    std::fs::create_dir_all(&sibling).unwrap();

    let argv = vec!["claude-agent-acp".into()];
    let wrapped = build_bwrap_argv(&argv, &paths, sibling.to_str().unwrap(), RoleAccessMode::Writable).unwrap();
    // Should NOT emit `--bind <sibling> <sibling>` because it is not a path child of state_dir.
    assert!(!wrapped.iter().any(|a| a == "--bind"));

    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn readonly_sandbox_locks_external_aosp_symlink_target() {
    let root = std::env::temp_dir().join(format!(
        "drove-test-sb-aosp-{}-{}",
        std::process::id(),
        crate::platform::random_hex()
    ));
    let paths = test_paths(&root);
    paths.ensure_dirs().unwrap();
    let harness_dir = root.join("harness");
    let real_aosp = root.join("real-aosp");
    std::fs::create_dir_all(&harness_dir).unwrap();
    std::fs::create_dir_all(&real_aosp).unwrap();
    std::os::unix::fs::symlink(&real_aosp, harness_dir.join("aosp")).unwrap();
    let real_aosp_canon = canonicalize_best_effort(&real_aosp);
    let target_str = real_aosp_canon.display().to_string();

    let argv = vec!["claude-agent-acp".into()];
    let ro_bwrap = build_bwrap_argv(&argv, &paths, harness_dir.to_str().unwrap(), RoleAccessMode::Readonly).unwrap();
    assert!(
        ro_bwrap.windows(3).any(|w| w[0] == "--ro-bind" && w[1] == target_str && w[2] == target_str),
        "bwrap readonly must --ro-bind external aosp symlink target: {ro_bwrap:?}"
    );

    let ro_sbpl = build_macos_sbpl_profile(&paths, harness_dir.to_str().unwrap(), RoleAccessMode::Readonly).unwrap();
    assert!(
        ro_sbpl.contains(&format!("(deny file-write* (subpath \"{target_str}\"))")),
        "macOS Seatbelt readonly must deny writes to external aosp symlink target:\n{ro_sbpl}"
    );

    // Writable role must NOT ro-bind the external AOSP tree.
    let rw_bwrap = build_bwrap_argv(&argv, &paths, harness_dir.to_str().unwrap(), RoleAccessMode::Writable).unwrap();
    assert!(
        !rw_bwrap.windows(3).any(|w| w[0] == "--ro-bind" && w[1] == target_str),
        "writable role should not ro-bind external aosp tree: {rw_bwrap:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
