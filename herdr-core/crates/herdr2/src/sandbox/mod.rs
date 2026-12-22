//! Process launch sandboxing across Linux, macOS, and Windows:
//!
//! - **Linux (`bwrap`)**: bind-mounts the sandbox state dir read-only, shadows secrets with
//!   `--tmpfs`, re-binds writable worktrees inside the state dir, and mounts `<cwd>` read-only
//!   for `RoleAccessMode::Readonly`.
//! - **macOS (`sandbox-exec`)**: runs commands under an inline Seatbelt (SBPL) profile that
//!   denies writes to state, config, and AI config files (re-allowing writable worktrees under
//!   the state dir), denies writes to `<cwd>` for `RoleAccessMode::Readonly`, and denies all
//!   reads and writes to secrets directories.
//! - **Windows (`job-object`, optional `restricted-token`)**: wraps execution through
//!   `herdr2 __drove-sandbox -- <argv>`, spawning the child with a privilege-stripped token
//!   (`CreateRestrictedToken` with `DISABLE_MAX_PRIVILEGE` and **no** `SidsToRestrict`) via
//!   `CreateProcessAsUserW` and a `KILL_ON_JOB_CLOSE` Job Object. Omitting `SidsToRestrict` is
//!   essential on Windows because any restricting SID breaks Win32 Schannel
//!   `AcquireCredentialsHandle` (`SEC_E_NO_CREDENTIALS` / `0x8009030E`), which prevents cloud ACP
//!   agents, `curl.exe`, `.NET`, and `git` from establishing outbound HTTPS/TLS connections.
//!   Workspace `Readonly`/`ScopedWrite` isolation on Windows is enforced by path guard checks.
//!   Callers can override sandboxing via `H2_DROVE_SANDBOX=off|auto|job-object|restricted-token`
//!   (where `restricted-token` opts into `S-1-5-12` restricting SIDs + NTFS deny ACEs for offline
//!   or OpenSSL-only workers).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

mod linux;
mod macos;
mod windows;

#[cfg(test)]
mod tests;

/// Internal hidden subcommand used on Windows to launch a process inside the sandbox wrapper.
pub const WINDOWS_SANDBOX_SUBCOMMAND: &str = "__drove-sandbox";
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) const WINDOWS_RESTRICTED_TOKEN_FLAG: &str = "--restricted-token";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum RoleAccessMode {
    Readonly,
    ScopedWrite,
    #[default]
    Writable,
}

/// Filesystem roots protected by the OS sandbox. `from_paths` mirrors the legacy Drove layout
/// so existing Pair/Drove sandbox boundaries remain identical after extraction.
#[derive(Clone, Debug)]
pub struct SandboxPaths {
    pub state_dir: PathBuf,
    pub secrets_dir: PathBuf,
    pub config_file: PathBuf,
}

impl SandboxPaths {
    pub fn from_paths(paths: &crate::paths::Paths) -> Self {
        let config_dir = paths.config.parent().unwrap_or_else(|| Path::new("."));
        let config_file = std::env::var_os("H2_DROVE_CONFIG")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| config_dir.join("drove.json"));
        let state_dir = paths.state.join("drove");
        let secrets_dir = state_dir.join("secrets");
        Self { state_dir, secrets_dir, config_file }
    }

    /// Builds roots from explicit state/secrets/config paths (used by compatibility wrappers).
    pub fn from_state_and_config(state_dir: PathBuf, secrets_dir: PathBuf, config_file: PathBuf) -> Self {
        Self { state_dir, secrets_dir, config_file }
    }

    pub fn from_state_dir(state_dir: &Path) -> Self {
        let state_dir = state_dir.to_path_buf();
        let secrets_dir = state_dir.join("secrets");
        let config_file = state_dir.join("drove.json");
        Self { state_dir, secrets_dir, config_file }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        if let Some(parent) = self.config_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::platform::private_dir(&self.state_dir)?;
        crate::platform::private_dir(&self.secrets_dir)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SandboxPreference {
    Auto,
    Off,
    WindowsJobObject,
    WindowsRestrictedToken,
}

fn parse_sandbox_preference(raw: Option<&str>) -> SandboxPreference {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("off" | "none" | "0" | "false" | "disabled") => SandboxPreference::Off,
        Some("job-object" | "job" | "job_object") => SandboxPreference::WindowsJobObject,
        Some("restricted-token" | "restricted" | "restricted_token") => SandboxPreference::WindowsRestrictedToken,
        _ => SandboxPreference::Auto,
    }
}

fn sandbox_preference() -> SandboxPreference {
    let raw = std::env::var("H2_DROVE_SANDBOX").ok();
    parse_sandbox_preference(raw.as_deref())
}

static BWRAP_USABLE: OnceLock<bool> = OnceLock::new();
static MACOS_SANDBOX_USABLE: OnceLock<bool> = OnceLock::new();
static WINDOWS_SANDBOX_USABLE: OnceLock<bool> = OnceLock::new();

/// Probes once whether Linux `bwrap` exists in `PATH` and user namespaces permit mounting.
pub fn bwrap_available() -> bool {
    *BWRAP_USABLE.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return false;
        }
        Command::new("bwrap")
            .args(["--dev-bind", "/", "/", "--", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Probes once whether macOS `sandbox-exec` (Seatbelt) is available and permits sandboxing.
pub fn macos_sandbox_available() -> bool {
    *MACOS_SANDBOX_USABLE.get_or_init(|| {
        if !cfg!(target_os = "macos") {
            return false;
        }
        let bin = macos::sandbox_exec_bin();
        Command::new(bin)
            .args(["-p", "(version 1)(allow default)", "--", "/usr/bin/true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Probes once whether Windows Restricted Token sandboxing (`CreateRestrictedToken` +
/// `CreateProcessAsUserW`) is available for this process.
pub fn windows_sandbox_available() -> bool {
    *WINDOWS_SANDBOX_USABLE.get_or_init(windows::probe_available)
}

/// Returns `true` when the current host OS has a working process sandbox backend.
pub fn sandbox_available() -> bool {
    sandbox_backend() != "none"
}

/// Returns the active process sandbox backend name for this host (`"bwrap"`, `"sandbox-exec"`,
/// `"job-object"`, `"restricted-token"`, or `"none"`).
pub fn sandbox_backend() -> &'static str {
    let pref = sandbox_preference();
    if pref == SandboxPreference::Off {
        return "none";
    }
    if cfg!(target_os = "linux") && bwrap_available() {
        "bwrap"
    } else if cfg!(target_os = "macos") && macos_sandbox_available() {
        "sandbox-exec"
    } else if cfg!(windows) && windows_sandbox_available() {
        if pref == SandboxPreference::WindowsRestrictedToken { "restricted-token" } else { "job-object" }
    } else {
        "none"
    }
}

/// Wraps command argv with the host OS sandbox to isolate Core secrets, protect state/config
/// from writes, and enforce read-only workspace mounts when `access == RoleAccessMode::Readonly`.
pub fn wrap_worker_argv(
    argv: &[String],
    paths: &crate::paths::Paths,
    cwd: &str,
    access: RoleAccessMode,
    isolate_secrets: bool,
) -> (Vec<String>, &'static str) {
    wrap_worker_argv_with_roots(argv, &SandboxPaths::from_paths(paths), cwd, access, isolate_secrets)
}

/// Same as `wrap_worker_argv` but with explicit sandbox roots (compatibility wrapper path).
pub(crate) fn wrap_worker_argv_with_roots(
    argv: &[String],
    paths: &SandboxPaths,
    cwd: &str,
    access: RoleAccessMode,
    isolate_secrets: bool,
) -> (Vec<String>, &'static str) {
    let pref = sandbox_preference();
    if argv.is_empty() || !isolate_secrets || pref == SandboxPreference::Off {
        return (argv.to_vec(), "none");
    }

    #[cfg(target_os = "linux")]
    {
        if !bwrap_available() {
            return (argv.to_vec(), "none");
        }
        let _ = paths.ensure_dirs();
        if let Some(wrapped) = linux::build_bwrap_argv(argv, paths, cwd, access) {
            return (wrapped, "bwrap");
        }
        (argv.to_vec(), "none")
    }

    #[cfg(target_os = "macos")]
    {
        if !macos_sandbox_available() {
            return (argv.to_vec(), "none");
        }
        let _ = paths.ensure_dirs();
        if let Some(wrapped) = macos::build_macos_sandbox_argv(macos::sandbox_exec_bin(), argv, paths, cwd, access) {
            return (wrapped, "sandbox-exec");
        }
        (argv.to_vec(), "none")
    }

    #[cfg(windows)]
    {
        let _ = (cwd, access);
        if !windows_sandbox_available() {
            return (argv.to_vec(), "none");
        }
        let use_restricted = pref == SandboxPreference::WindowsRestrictedToken;
        if use_restricted {
            let _ = paths.ensure_dirs();
            if windows::ensure_sandbox_acls(paths).is_err() {
                return (argv.to_vec(), "none");
            }
        }
        let Some(exe) = crate::client::exe_path().or_else(|| std::env::current_exe().ok()) else {
            return (argv.to_vec(), "none");
        };
        if let Some(wrapped) = windows::build_windows_sandbox_argv(&exe, argv, use_restricted) {
            return (wrapped, if use_restricted { "restricted-token" } else { "job-object" });
        }
        (argv.to_vec(), "none")
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (paths, cwd, access);
        (argv.to_vec(), "none")
    }
}

/// Entrypoint for the internal `herdr2 __drove-sandbox` helper subcommand (Windows only).
pub fn run_windows_sandbox_entry(args: &[OsString]) -> i32 {
    windows::run_entry(args)
}

/// Canonicalizes `p` if it exists; otherwise canonicalizes its nearest existing ancestor and
/// re-appends the remaining suffix components. This ensures symlinked prefixes (such as macOS
/// `/var` -> `/private/var` and `/tmp` -> `/private/tmp`) are always resolved even for paths that
/// have not been created yet.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos", test)), allow(dead_code))]
pub(super) fn canonicalize_best_effort(p: &Path) -> PathBuf {
    if let Ok(canon) = p.canonicalize() {
        return canon;
    }
    let mut missing = Vec::new();
    let mut cur = p;
    while let Some(name) = cur.file_name() {
        missing.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent;
        if let Ok(mut canon) = cur.canonicalize() {
            for comp in missing.into_iter().rev() {
                canon.push(comp);
            }
            return canon;
        }
    }
    p.to_path_buf()
}

#[cfg_attr(not(any(target_os = "linux", target_os = "macos", test)), allow(dead_code))]
pub(super) fn is_root_path(p: &Path) -> bool {
    p == Path::new("/") || (p.parent().is_none() && p.has_root())
}
