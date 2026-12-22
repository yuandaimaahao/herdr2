//! Compatibility wrapper; OS process sandboxing lives in `crate::sandbox`.

use super::config::DrovePaths;
use super::types::RoleAccessMode;

pub use crate::sandbox::{
    WINDOWS_SANDBOX_SUBCOMMAND, bwrap_available, macos_sandbox_available, run_windows_sandbox_entry, sandbox_available,
    sandbox_backend, windows_sandbox_available,
};

pub fn wrap_worker_argv(
    argv: &[String],
    paths: &DrovePaths,
    cwd: &str,
    access: RoleAccessMode,
    isolate_secrets: bool,
) -> (Vec<String>, &'static str) {
    let roots = crate::sandbox::SandboxPaths::from_state_and_config(
        paths.state_dir.clone(),
        paths.secrets_dir.clone(),
        paths.config_file.clone(),
    );
    crate::sandbox::wrap_worker_argv_with_roots(argv, &roots, cwd, access, isolate_secrets)
}
