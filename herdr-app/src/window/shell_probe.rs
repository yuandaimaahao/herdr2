use super::*;

pub(super) const WIN_PS_HOOK: &str = "$global:__h2_prompt = $function:prompt; function global:prompt { $p = & $global:__h2_prompt; $l = $ExecutionContext.SessionState.Path.CurrentLocation; if ($l.Provider.Name -eq 'FileSystem') { try { [Environment]::CurrentDirectory = $l.ProviderPath } catch {} }; $p }";

pub(super) const WIN_GIT_BASH_OSC7_RC: &str = concat!(
    "# Herdr2 Git Bash init: preserve login profile loading and report CWD via OSC 7.\n",
    "export CHERE_INVOKING=1\n",
    "[ -r /etc/profile ] && . /etc/profile\n",
    "if [ -r \"${HOME}/.bash_profile\" ]; then\n",
    "  . \"${HOME}/.bash_profile\"\n",
    "elif [ -r \"${HOME}/.bash_login\" ]; then\n",
    "  . \"${HOME}/.bash_login\"\n",
    "elif [ -r \"${HOME}/.profile\" ]; then\n",
    "  . \"${HOME}/.profile\"\n",
    "elif [ -r \"${HOME}/.bashrc\" ]; then\n",
    "  . \"${HOME}/.bashrc\"\n",
    "fi\n",
    "__h2_osc7() {\n",
    "  local __ec=$?\n",
    "  local __p\n",
    "  __p=\"$(pwd -W 2>/dev/null || pwd)\"\n",
    "  __p=\"${__p//%/%25}\"\n",
    "  __p=\"${__p//#/%23}\"\n",
    "  __p=\"${__p//\\?/%3F}\"\n",
    "  __p=\"${__p// /%20}\"\n",
    "  printf '\\033]7;file:///%s\\033\\\\' \"$__p\"\n",
    "  return $__ec\n",
    "}\n",
    "if [[ \"$(declare -p PROMPT_COMMAND 2>/dev/null)\" == \"declare -a\"* ]]; then\n",
    "  PROMPT_COMMAND=(__h2_osc7 \"${PROMPT_COMMAND[@]}\")\n",
    "elif [[ -n \"${PROMPT_COMMAND:-}\" ]]; then\n",
    "  PROMPT_COMMAND=$'__h2_osc7\\n'\"${PROMPT_COMMAND}\"\n",
    "else\n",
    "  PROMPT_COMMAND=\"__h2_osc7\"\n",
    "fi\n",
);

pub(super) fn is_executable_file(path: &std::path::Path) -> bool {
    if path.is_file() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Microsoft Store / MSIX App Execution Aliases (`%LOCALAPPDATA%\Microsoft\WindowsApps\pwsh.exe`)
        // are reparse points where `is_file()` returns false with ERROR_CANT_ACCESS_FILE (1920),
        // even though `CreateProcessW` executes them normally.
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            let attrs = meta.file_attributes();
            return (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 && (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
        }
    }
    false
}

pub(super) fn find_exe_in_path(path_os: Option<&std::ffi::OsStr>, exe: &str) -> Option<String> {
    let path = path_os?;
    std::env::split_paths(path)
        .map(|dir| dir.join(exe))
        .find(|cand| is_executable_file(cand))
        .map(|cand| cand.to_string_lossy().into_owned())
}

pub(super) fn find_pwsh_with(
    path_os: Option<&std::ffi::OsStr>,
    program_files: Option<&str>,
    program_files_x86: Option<&str>,
    local_app_data: Option<&str>,
    user_profile: Option<&str>,
) -> Option<String> {
    if let Some(found) = find_exe_in_path(path_os, "pwsh.exe") {
        return Some(found);
    }
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    for base in [program_files, program_files_x86].into_iter().flatten() {
        let ps = std::path::Path::new(base).join("PowerShell");
        candidates.push(ps.join("7").join("pwsh.exe"));
        candidates.push(ps.join("7-preview").join("pwsh.exe"));
    }
    if let Some(local) = local_app_data {
        let local = std::path::Path::new(local);
        candidates.push(local.join("Microsoft").join("WindowsApps").join("pwsh.exe"));
        candidates.push(local.join("Programs").join("PowerShell").join("7").join("pwsh.exe"));
    }
    if let Some(profile) = user_profile {
        let profile = std::path::Path::new(profile);
        candidates.push(profile.join(".dotnet").join("tools").join("pwsh.exe"));
        candidates.push(profile.join("scoop").join("shims").join("pwsh.exe"));
    }
    candidates
        .into_iter()
        .find(|cand| is_executable_file(cand))
        .map(|cand| cand.to_string_lossy().into_owned())
}

pub(super) fn ensure_git_bash_rcfile() -> Option<String> {
    let dir = mods::app_dir().join("shell");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("git-bash-init.sh");
    let up_to_date = std::fs::read_to_string(&path).ok().as_deref() == Some(WIN_GIT_BASH_OSC7_RC);
    if !up_to_date {
        std::fs::write(&path, WIN_GIT_BASH_OSC7_RC).ok()?;
    }
    Some(path.to_string_lossy().replace('\\', "/"))
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(super) fn find_powershell_with(
    path_os: Option<&std::ffi::OsStr>,
    system_root: Option<&str>,
) -> Option<String> {
    if let Some(found) = find_exe_in_path(path_os, "powershell.exe") {
        return Some(found);
    }
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Some(root) = system_root.map(str::trim).filter(|s| !s.is_empty()) {
        let root = std::path::Path::new(root);
        candidates.push(root.join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe"));
        candidates.push(root.join("SysWOW64").join("WindowsPowerShell").join("v1.0").join("powershell.exe"));
    }
    candidates
        .into_iter()
        .find(|cand| is_executable_file(cand))
        .map(|cand| cand.to_string_lossy().into_owned())
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(super) fn find_cmd_with(
    path_os: Option<&std::ffi::OsStr>,
    comspec: Option<&str>,
    system_root: Option<&str>,
) -> Option<String> {
    if let Some(cs) = comspec.map(str::trim).filter(|s| !s.is_empty())
        && is_executable_file(std::path::Path::new(cs))
    {
        return Some(cs.to_owned());
    }
    if let Some(found) = find_exe_in_path(path_os, "cmd.exe") {
        return Some(found);
    }
    if let Some(root) = system_root.map(str::trim).filter(|s| !s.is_empty()) {
        let cand = std::path::Path::new(root).join("System32").join("cmd.exe");
        if is_executable_file(&cand) {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    None
}

pub(super) fn find_git_bash_with(
    path_os: Option<&std::ffi::OsStr>,
    program_files: Option<&str>,
    program_files_x86: Option<&str>,
    local_app_data: Option<&str>,
    user_profile: Option<&str>,
) -> Option<String> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    for base in [program_files, program_files_x86].into_iter().flatten() {
        candidates.push(std::path::Path::new(base).join("Git").join("bin").join("bash.exe"));
        candidates.push(std::path::Path::new(base).join("Git").join("usr").join("bin").join("bash.exe"));
    }
    if let Some(local) = local_app_data {
        let git = std::path::Path::new(local).join("Programs").join("Git");
        candidates.push(git.join("bin").join("bash.exe"));
        candidates.push(git.join("usr").join("bin").join("bash.exe"));
    }
    if let Some(profile) = user_profile {
        let scoop_git = std::path::Path::new(profile).join("scoop").join("apps").join("git").join("current");
        candidates.push(scoop_git.join("bin").join("bash.exe"));
        candidates.push(scoop_git.join("usr").join("bin").join("bash.exe"));
    }
    if let Some(cand) = candidates.into_iter().find(|p| is_executable_file(p)) {
        return Some(cand.to_string_lossy().into_owned());
    }
    // Git for Windows often only adds `<GitDir>\cmd` (containing `git.exe`) to PATH.
    if let Some(git_exe) = find_exe_in_path(path_os, "git.exe")
        && let Some(git_root) = std::path::Path::new(&git_exe).parent().and_then(|p| p.parent())
    {
        for rel in [
            git_root.join("bin").join("bash.exe"),
            git_root.join("usr").join("bin").join("bash.exe"),
        ] {
            if is_executable_file(&rel) {
                return Some(rel.to_string_lossy().into_owned());
            }
        }
    }
    if let Some(path) = path_os {
        for dir in std::env::split_paths(path) {
            let cand = dir.join("bash.exe");
            let lower = dir.to_string_lossy().trim_end_matches(['\\', '/']).to_ascii_lowercase();
            let is_system_wsl_dir = lower.ends_with("\\system32")
                || lower.ends_with("/system32")
                || lower.ends_with("\\syswow64")
                || lower.ends_with("/syswow64");
            if is_executable_file(&cand) && !is_system_wsl_dir {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }
    None
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn installed_windows_shells_with(
    path_os: Option<&std::ffi::OsStr>,
    program_files: Option<&str>,
    program_files_x86: Option<&str>,
    local_app_data: Option<&str>,
    user_profile: Option<&str>,
    comspec: Option<&str>,
    system_root: Option<&str>,
) -> Vec<&'static str> {
    let mut shells = Vec::with_capacity(4);
    if find_powershell_with(path_os, system_root).is_some() {
        shells.push("powershell");
    }
    if find_pwsh_with(path_os, program_files, program_files_x86, local_app_data, user_profile).is_some() {
        shells.push("pwsh");
    }
    if find_git_bash_with(path_os, program_files, program_files_x86, local_app_data, user_profile).is_some() {
        shells.push("git-bash");
    }
    if find_cmd_with(path_os, comspec, system_root).is_some() {
        shells.push("cmd");
    }
    shells
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(super) fn merge_path_lists(primary: Option<&std::ffi::OsStr>, fallback: Option<&std::ffi::OsStr>) -> Option<std::ffi::OsString> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_from = |raw: Option<&std::ffi::OsStr>| {
        let Some(raw) = raw else { return };
        for dir in std::env::split_paths(raw) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let key = dir.to_string_lossy().trim_end_matches(['\\', '/']).to_ascii_lowercase();
            if !dirs.iter().any(|d| d.to_string_lossy().trim_end_matches(['\\', '/']).to_ascii_lowercase() == key) {
                dirs.push(dir);
            }
        }
    };
    push_from(primary);
    push_from(fallback);
    if dirs.is_empty() {
        return None;
    }
    std::env::join_paths(dirs).ok()
}

/// Reads the live Windows System + User `PATH` from the registry (merged with the current
/// process `PATH`) so tools installed to custom directories after Herdr started are found
/// immediately without restarting the app.
#[cfg(windows)]
pub(super) fn windows_live_path() -> Option<std::ffi::OsString> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
    use windows_sys::Win32::System::Environment::{
        CreateEnvironmentBlock, DestroyEnvironmentBlock, ExpandEnvironmentStringsForUserW,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let proc_path = std::env::var_os("PATH");
    let live: Option<std::ffi::OsString> = unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut token) == 0 {
            return proc_path;
        }
        let token = OwnedHandle::from_raw_handle(token.cast());
        let mut block = null_mut();
        if CreateEnvironmentBlock(&mut block, token.as_raw_handle() as HANDLE, 0) == 0 {
            return proc_path;
        }
        let mut found = None;
        let mut at = block.cast::<u16>();
        while *at != 0 {
            let len = (0..).take_while(|&i| *at.add(i) != 0).count();
            let entry = String::from_utf16_lossy(std::slice::from_raw_parts(at, len));
            if let Some((k, v)) = entry.split_once('=')
                && k.eq_ignore_ascii_case("PATH")
            {
                found = Some(v.to_owned());
                break;
            }
            at = at.add(len + 1);
        }
        DestroyEnvironmentBlock(block);
        found.map(|raw| {
            if raw.contains('%') {
                let source: Vec<u16> = raw.encode_utf16().chain(Some(0)).collect();
                let mut expanded = vec![0u16; 32768];
                if ExpandEnvironmentStringsForUserW(
                    token.as_raw_handle() as HANDLE,
                    source.as_ptr(),
                    expanded.as_mut_ptr(),
                    expanded.len() as u32,
                ) != 0
                {
                    let len = expanded.iter().position(|&c| c == 0).unwrap_or(expanded.len());
                    return std::ffi::OsString::from(String::from_utf16_lossy(&expanded[..len]));
                }
            }
            std::ffi::OsString::from(raw)
        })
    };
    merge_path_lists(live.as_deref(), proc_path.as_deref()).or(proc_path)
}

#[cfg(not(windows))]
pub(super) fn windows_live_path() -> Option<std::ffi::OsString> {
    std::env::var_os("PATH")
}

pub(crate) fn installed_windows_shells_cached(force_refresh: bool) -> Vec<&'static str> {
    #[cfg(not(windows))]
    {
        let _ = force_refresh;
        Vec::new()
    }
    #[cfg(windows)]
    {
        static CACHE: std::sync::Mutex<Option<(std::time::Instant, Vec<&'static str>)>> = std::sync::Mutex::new(None);
        if !force_refresh
            && let Ok(guard) = CACHE.lock()
            && let Some((at, list)) = guard.as_ref()
            && at.elapsed() < std::time::Duration::from_secs(30)
        {
            return list.clone();
        }
        let path_os = windows_live_path();
        let pf = std::env::var("ProgramFiles").ok();
        let pfx86 = std::env::var("ProgramFiles(x86)").ok();
        let local = std::env::var("LOCALAPPDATA").ok();
        let profile = std::env::var("USERPROFILE").ok();
        let comspec = std::env::var("COMSPEC").ok();
        let sysroot = std::env::var("SystemRoot").ok().or_else(|| std::env::var("WINDIR").ok());
        let list = installed_windows_shells_with(
            path_os.as_deref(),
            pf.as_deref(),
            pfx86.as_deref(),
            local.as_deref(),
            profile.as_deref(),
            comspec.as_deref(),
            sysroot.as_deref(),
        );
        if let Ok(mut guard) = CACHE.lock() {
            *guard = Some((std::time::Instant::now(), list.clone()));
        }
        list
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WindowsShellKind {
    PowerShell,
    GitBash,
    Cmd,
    Custom,
}

pub(super) fn canonical_windows_shell_id(choice: &str) -> Option<&'static str> {
    match choice.trim().to_ascii_lowercase().as_str() {
        "powershell" | "windows-powershell" => Some("powershell"),
        "pwsh" | "powershell7" => Some("pwsh"),
        "git-bash" | "gitbash" | "bash" => Some("git-bash"),
        "cmd" => Some("cmd"),
        _ => None,
    }
}

/// Falls back from a saved default Windows shell (e.g. `pwsh` or `git-bash`) to `"auto"`
/// when that shell is not installed on the current machine, preventing workspace/tab creation failures.
pub(super) fn effective_windows_shell_with(choice: &str, installed: &[&str]) -> String {
    let trimmed = choice.trim();
    if let Some(id) = canonical_windows_shell_id(trimmed)
        && !installed.is_empty()
        && !installed.contains(&id)
    {
        tracing::warn!(shell = trimmed, "configured default Windows shell is not installed; falling back to auto");
        return "auto".to_owned();
    }
    trimmed.to_owned()
}

pub(super) fn windows_exe_stem(exe: &str) -> String {
    let base = exe.rsplit(['/', '\\']).next().unwrap_or(exe).trim_start_matches('-').to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_owned()
}

pub(super) fn resolve_windows_shell_exe_with(
    choice: &str,
    path_os: Option<&std::ffi::OsStr>,
    program_files: Option<&str>,
    program_files_x86: Option<&str>,
    local_app_data: Option<&str>,
    comspec: Option<&str>,
) -> (WindowsShellKind, String) {
    let profile = std::env::var("USERPROFILE").ok();
    let c = choice.trim();
    match c.to_ascii_lowercase().as_str() {
        "" | "auto" | "wsl" => (
            WindowsShellKind::PowerShell,
            find_pwsh_with(path_os, program_files, program_files_x86, local_app_data, profile.as_deref())
                .unwrap_or_else(|| "powershell.exe".into()),
        ),
        "powershell" | "windows-powershell" => (WindowsShellKind::PowerShell, "powershell.exe".into()),
        "pwsh" | "powershell7" => (
            WindowsShellKind::PowerShell,
            find_pwsh_with(path_os, program_files, program_files_x86, local_app_data, profile.as_deref())
                .unwrap_or_else(|| "pwsh.exe".into()),
        ),
        "git-bash" | "gitbash" | "bash" => (
            WindowsShellKind::GitBash,
            find_git_bash_with(path_os, program_files, program_files_x86, local_app_data, profile.as_deref())
                .unwrap_or_else(|| "bash.exe".into()),
        ),
        "cmd" => (
            WindowsShellKind::Cmd,
            comspec.filter(|s| !s.is_empty()).unwrap_or("cmd.exe").into(),
        ),
        _ => {
            let kind = match windows_exe_stem(c).as_str() {
                "pwsh" | "powershell" => WindowsShellKind::PowerShell,
                "bash" | "sh" | "zsh" | "dash" | "ksh" | "fish" => WindowsShellKind::GitBash,
                "cmd" => WindowsShellKind::Cmd,
                _ => WindowsShellKind::Custom,
            };
            (kind, c.to_owned())
        }
    }
}

#[cfg(test)]
pub(crate) fn resolve_windows_shell_argv_with(
    choice: &str,
    path_os: Option<&std::ffi::OsStr>,
    program_files: Option<&str>,
    program_files_x86: Option<&str>,
    local_app_data: Option<&str>,
    comspec: Option<&str>,
) -> Option<Vec<String>> {
    resolve_windows_shell_argv_with_rc(choice, path_os, program_files, program_files_x86, local_app_data, comspec, None)
}

pub(crate) fn resolve_windows_shell_argv_with_rc(
    choice: &str,
    path_os: Option<&std::ffi::OsStr>,
    program_files: Option<&str>,
    program_files_x86: Option<&str>,
    local_app_data: Option<&str>,
    comspec: Option<&str>,
    git_bash_rcfile: Option<&str>,
) -> Option<Vec<String>> {
    let profile = std::env::var("USERPROFILE").ok();
    let ps_argv = |exe: String| vec![exe, "-NoExit".into(), "-Command".into(), WIN_PS_HOOK.into()];
    let c = choice.trim();
    match c.to_ascii_lowercase().as_str() {
        "" | "auto" | "wsl" => None,
        "powershell" | "windows-powershell" => Some(ps_argv("powershell.exe".into())),
        "pwsh" | "powershell7" => Some(ps_argv(
            find_pwsh_with(path_os, program_files, program_files_x86, local_app_data, profile.as_deref())
                .unwrap_or_else(|| "pwsh.exe".into()),
        )),
        "git-bash" | "gitbash" | "bash" => {
            let exe = find_git_bash_with(path_os, program_files, program_files_x86, local_app_data, profile.as_deref())
                .unwrap_or_else(|| "bash.exe".into());
            match git_bash_rcfile.filter(|s| !s.is_empty()) {
                Some(rc) => Some(vec![exe, "--rcfile".into(), rc.to_owned(), "-i".into()]),
                None => Some(vec![exe, "--login".into(), "-i".into()]),
            }
        }
        "cmd" => Some(vec![comspec.filter(|s| !s.is_empty()).unwrap_or("cmd.exe").into()]),
        _ => Some(vec![c.to_owned()]),
    }
}

pub(super) const WIN_GIT_BASH_PROFILE_LOAD: &str = concat!(
    "__h2_pwd=$PWD; ",
    "[ -r /etc/profile ] && . /etc/profile >/dev/null 2>&1; ",
    "exec() { ",
    "case \"${1##*/}\" in ",
    "zsh|zsh.exe|bash|bash.exe|fish|fish.exe|sh|sh.exe|dash|ksh|tmux|tmux.exe|screen|pwsh|pwsh.exe|powershell|powershell.exe|nu|nu.exe) return 0 ;; ",
    "esac; ",
    "builtin exec \"$@\"; ",
    "}; ",
    "if [ -r ~/.bash_profile ]; then . ~/.bash_profile >/dev/null 2>&1; ",
    "elif [ -r ~/.bash_login ]; then . ~/.bash_login >/dev/null 2>&1; ",
    "elif [ -r ~/.profile ]; then . ~/.profile >/dev/null 2>&1; ",
    "elif [ -r ~/.bashrc ]; then . ~/.bashrc >/dev/null 2>&1; ",
    "fi; ",
    "unset -f exec; ",
    "cd \"$__h2_pwd\" 2>/dev/null || true; ",
    "unset __h2_pwd; ",
);

pub(super) const WIN_POSIX_RUN_STAY: &str = concat!(
    "__h2_p=$1; shift; ",
    "__h2_b=$(command -v -- \"$__h2_p\" 2>/dev/null); ",
    "if [ -n \"${MSYS_NO_PATHCONV:-}\" ] && case \"$__h2_b\" in /*) true ;; *) false ;; esac && ! command -v -- \"$__h2_p.exe\" >/dev/null 2>&1 && __h2_ps1=$(command -v -- \"$__h2_p.ps1\" 2>/dev/null); then ",
    "__h2_ps=$(command -v pwsh.exe 2>/dev/null || printf powershell.exe); ",
    "\"$__h2_ps\" -NoProfile -ExecutionPolicy Bypass -File \"$(cygpath -w \"$__h2_ps1\" 2>/dev/null || printf %s \"$__h2_ps1\")\" \"$@\"; ",
    "elif [ -n \"${MSYS_NO_PATHCONV:-}\" ] && case \"$__h2_b\" in /*) true ;; *) false ;; esac && ! command -v -- \"$__h2_p.exe\" >/dev/null 2>&1 && command -v -- \"$__h2_p.cmd\" >/dev/null 2>&1; then ",
    "\"$__h2_p.cmd\" \"$@\"; ",
    "elif [ -n \"$__h2_b\" ]; then ",
    "\"$__h2_p\" \"$@\"; ",
    "elif __h2_ps1=$(command -v -- \"$__h2_p.ps1\" 2>/dev/null); then ",
    "__h2_ps=$(command -v pwsh.exe 2>/dev/null || printf powershell.exe); ",
    "\"$__h2_ps\" -NoProfile -ExecutionPolicy Bypass -File \"$(cygpath -w \"$__h2_ps1\" 2>/dev/null || printf %s \"$__h2_ps1\")\" \"$@\"; ",
    "elif command -v -- \"$__h2_p.cmd\" >/dev/null 2>&1; then ",
    "\"$__h2_p.cmd\" \"$@\"; ",
    "elif command -v -- \"$__h2_p.bat\" >/dev/null 2>&1; then ",
    "\"$__h2_p.bat\" \"$@\"; ",
    "else ",
    "\"$__h2_p\" \"$@\"; ",
    "fi; ",
    "exec \"$0\" -li",
);

pub(super) const WIN_POSIX_RUN_EXEC: &str = concat!(
    "__h2_p=$1; shift; ",
    "__h2_b=$(command -v -- \"$__h2_p\" 2>/dev/null); ",
    "if [ -n \"${MSYS_NO_PATHCONV:-}\" ] && case \"$__h2_b\" in /*) true ;; *) false ;; esac && ! command -v -- \"$__h2_p.exe\" >/dev/null 2>&1 && __h2_ps1=$(command -v -- \"$__h2_p.ps1\" 2>/dev/null); then ",
    "__h2_ps=$(command -v pwsh.exe 2>/dev/null || printf powershell.exe); ",
    "unset HERDR_LAUNCH; exec \"$__h2_ps\" -NoProfile -ExecutionPolicy Bypass -File \"$(cygpath -w \"$__h2_ps1\" 2>/dev/null || printf %s \"$__h2_ps1\")\" \"$@\"; ",
    "elif [ -n \"${MSYS_NO_PATHCONV:-}\" ] && case \"$__h2_b\" in /*) true ;; *) false ;; esac && ! command -v -- \"$__h2_p.exe\" >/dev/null 2>&1 && command -v -- \"$__h2_p.cmd\" >/dev/null 2>&1; then ",
    "unset HERDR_LAUNCH; exec \"$__h2_p.cmd\" \"$@\"; ",
    "elif [ -n \"$__h2_b\" ]; then ",
    "unset HERDR_LAUNCH; exec \"$__h2_p\" \"$@\"; ",
    "elif __h2_ps1=$(command -v -- \"$__h2_p.ps1\" 2>/dev/null); then ",
    "__h2_ps=$(command -v pwsh.exe 2>/dev/null || printf powershell.exe); ",
    "unset HERDR_LAUNCH; exec \"$__h2_ps\" -NoProfile -ExecutionPolicy Bypass -File \"$(cygpath -w \"$__h2_ps1\" 2>/dev/null || printf %s \"$__h2_ps1\")\" \"$@\"; ",
    "elif command -v -- \"$__h2_p.cmd\" >/dev/null 2>&1; then ",
    "unset HERDR_LAUNCH; exec \"$__h2_p.cmd\" \"$@\"; ",
    "elif command -v -- \"$__h2_p.bat\" >/dev/null 2>&1; then ",
    "unset HERDR_LAUNCH; exec \"$__h2_p.bat\" \"$@\"; ",
    "else ",
    "printf '\\033]2;%s\\007cannot start \"%s\": No such file or directory\\n' \"$HERDR_LAUNCH\" \"$__h2_p\" >&2; exit 127; ",
    "fi",
);

pub(crate) fn wrap_windows_command_with(
    choice: &str,
    cmd: Vec<String>,
    stay: bool,
    path_os: Option<&std::ffi::OsStr>,
    program_files: Option<&str>,
    program_files_x86: Option<&str>,
    local_app_data: Option<&str>,
    comspec: Option<&str>,
) -> Vec<String> {
    let (kind, exe) = resolve_windows_shell_exe_with(choice, path_os, program_files, program_files_x86, local_app_data, comspec);
    match kind {
        WindowsShellKind::PowerShell => {
            let mut argv = vec![exe, "-ExecutionPolicy".into(), "Bypass".into()];
            if stay {
                argv.push("-NoExit".into());
            }
            argv.push("-Command".into());
            argv.push(crate::programs::powershell_line(&cmd));
            argv
        }
        WindowsShellKind::GitBash => {
            let stem = windows_exe_stem(&exe);
            if stem == "fish" {
                let script = if stay { "command $argv[2..]; exec $argv[1] -li" } else { crate::remote_shell::FISH_EXEC };
                let mut argv = vec![exe.clone(), "-lic".into(), script.into(), exe];
                argv.extend(cmd);
                return argv;
            }
            // Start non-interactive `-c` so `~/.bashrc` hooks (e.g. `if [ -t 1 ]; then exec zsh; fi`)
            // cannot replace the shell before the CLI command runs, while still loading profiles
            // safely and resolving Windows `.cmd`/`.bat`/`.ps1` shims that POSIX PATH lookup skips.
            let run_body = if stay { WIN_POSIX_RUN_STAY } else { WIN_POSIX_RUN_EXEC };
            let script = if stem == "bash" {
                format!("{WIN_GIT_BASH_PROFILE_LOAD}{run_body}")
            } else {
                format!("[ -r /etc/profile ] && . /etc/profile >/dev/null 2>&1; {run_body}")
            };
            let mut argv = vec![exe.clone(), "-c".into(), script, exe];
            argv.extend(cmd);
            argv
        }
        WindowsShellKind::Cmd => {
            // `cmd.exe /k` and `/c` cannot carry line breaks inside arguments (they truncate
            // at the first `\n` and run subsequent lines as commands). Fall back to PowerShell
            // so multiline CLI agent prompts arrive intact.
            if cmd.iter().any(|arg| arg.contains(['\n', '\r'])) {
                let ps_exe = find_pwsh_with(path_os, program_files, program_files_x86, local_app_data, None)
                    .or_else(|| find_powershell_with(path_os, None))
                    .unwrap_or_else(|| "powershell.exe".into());
                let mut argv = vec![ps_exe, "-ExecutionPolicy".into(), "Bypass".into()];
                if stay {
                    argv.push("-NoExit".into());
                }
                argv.push("-Command".into());
                argv.push(crate::programs::powershell_line(&cmd));
                return argv;
            }
            vec![
                exe,
                "/d".into(),
                "/s".into(),
                if stay { "/k" } else { "/c" }.into(),
                crate::programs::cmd_line(&cmd),
            ]
        }
        WindowsShellKind::Custom => cmd,
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn wrap_windows_command(choice: &str, cmd: Vec<String>, stay: bool) -> Vec<String> {
    let path_os = windows_live_path();
    let pf = std::env::var("ProgramFiles").ok();
    let pfx86 = std::env::var("ProgramFiles(x86)").ok();
    let local = std::env::var("LOCALAPPDATA").ok();
    let comspec = std::env::var("COMSPEC").ok();
    wrap_windows_command_with(
        choice,
        cmd,
        stay,
        path_os.as_deref(),
        pf.as_deref(),
        pfx86.as_deref(),
        local.as_deref(),
        comspec.as_deref(),
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn resolve_windows_shell_exe(choice: &str) -> String {
    let path_os = windows_live_path();
    let pf = std::env::var("ProgramFiles").ok();
    let pfx86 = std::env::var("ProgramFiles(x86)").ok();
    let local = std::env::var("LOCALAPPDATA").ok();
    let comspec = std::env::var("COMSPEC").ok();
    resolve_windows_shell_exe_with(
        choice,
        path_os.as_deref(),
        pf.as_deref(),
        pfx86.as_deref(),
        local.as_deref(),
        comspec.as_deref(),
    )
    .1
}

pub(super) fn resolve_windows_shell_argv(choice: &str) -> Option<Vec<String>> {
    let path_os = windows_live_path();
    let pf = std::env::var("ProgramFiles").ok();
    let pfx86 = std::env::var("ProgramFiles(x86)").ok();
    let local = std::env::var("LOCALAPPDATA").ok();
    let comspec = std::env::var("COMSPEC").ok();
    let is_git_bash = matches!(choice.trim().to_ascii_lowercase().as_str(), "git-bash" | "gitbash" | "bash");
    let rc = is_git_bash.then(ensure_git_bash_rcfile).flatten();
    resolve_windows_shell_argv_with_rc(
        choice,
        path_os.as_deref(),
        pf.as_deref(),
        pfx86.as_deref(),
        local.as_deref(),
        comspec.as_deref(),
        rc.as_deref(),
    )
}

pub fn shell() -> String {
    if cfg!(windows) {
        let path_os = windows_live_path();
        let pf = std::env::var("ProgramFiles").ok();
        let pfx86 = std::env::var("ProgramFiles(x86)").ok();
        let local = std::env::var("LOCALAPPDATA").ok();
        let profile = std::env::var("USERPROFILE").ok();
        return find_pwsh_with(path_os.as_deref(), pf.as_deref(), pfx86.as_deref(), local.as_deref(), profile.as_deref())
            .unwrap_or_else(|| "powershell.exe".into());
    }
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into())
}

pub(super) fn format_terminal_spawn_error(argv: &[String], on: Option<&str>, raw_error: &str, is_zh: bool) -> String {
    let is_pwsh = on.is_none()
        && argv.first().is_some_and(|exe| windows_exe_stem(exe) == "pwsh")
        && raw_error.to_ascii_lowercase().contains("not found");
    if is_pwsh {
        return if is_zh {
            "未检测到 PowerShell 7 (pwsh.exe)。Windows 默认仅自带 Windows PowerShell 5.1，PowerShell 7 需单独安装（可运行 `winget install Microsoft.PowerShell`），或在新建菜单/设置中改选 PowerShell 或自动。".into()
        } else {
            "PowerShell 7 (pwsh.exe) is not installed. Windows only includes Windows PowerShell 5.1 by default; install PowerShell 7 (`winget install Microsoft.PowerShell`) or switch the terminal shell to PowerShell / Auto.".into()
        };
    }
    format!("cannot start a terminal: {raw_error}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn resolve_windows_shell_argv_with_picks_configured_shells() {
        let dir = std::env::temp_dir().join(format!("herdr-win-shell-test-{}", std::process::id()));
        let pwsh_dir = dir.join("pwsh-bin");
        let sys32_dir = dir.join("System32");
        let git_bin_dir = dir.join("ProgramFiles").join("Git").join("bin");
        let _ = std::fs::create_dir_all(&pwsh_dir);
        let _ = std::fs::create_dir_all(&sys32_dir);
        let _ = std::fs::create_dir_all(&git_bin_dir);
        std::fs::write(pwsh_dir.join("pwsh.exe"), b"").unwrap();
        std::fs::write(sys32_dir.join("bash.exe"), b"").unwrap();
        let git_bash = git_bin_dir.join("bash.exe");
        std::fs::write(&git_bash, b"").unwrap();

        let path_joined = std::env::join_paths([&sys32_dir, &pwsh_dir]).unwrap();
        let pf = dir.join("ProgramFiles");
        let pf_str = pf.to_str().unwrap();

        assert_eq!(
            super::resolve_windows_shell_argv_with("auto", Some(&path_joined), Some(pf_str), None, None, Some("C:\\Windows\\System32\\cmd.exe")),
            None,
        );
        let ps = super::resolve_windows_shell_argv_with("powershell", Some(&path_joined), Some(pf_str), None, None, None).unwrap();
        assert_eq!(ps[0], "powershell.exe");
        assert_eq!(ps[1], "-NoExit");
        assert_eq!(ps[2], "-Command");

        let pwsh = super::resolve_windows_shell_argv_with("pwsh", Some(&path_joined), Some(pf_str), None, None, None).unwrap();
        assert_eq!(pwsh[0], pwsh_dir.join("pwsh.exe").to_string_lossy());
        assert_eq!(pwsh[1], "-NoExit");

        // PowerShell 7 installed in Program Files\PowerShell\7 or WindowsApps is found even when not on PATH.
        let pf_pwsh_dir = pf.join("PowerShell").join("7");
        let _ = std::fs::create_dir_all(&pf_pwsh_dir);
        let pf_pwsh = pf_pwsh_dir.join("pwsh.exe");
        std::fs::write(&pf_pwsh, b"").unwrap();
        let pwsh_pf = super::resolve_windows_shell_argv_with("pwsh", None, Some(pf_str), None, None, None).unwrap();
        assert_eq!(pwsh_pf[0], pf_pwsh.to_string_lossy());

        let local_dir = dir.join("LocalAppData");
        let winapps_dir = local_dir.join("Microsoft").join("WindowsApps");
        let _ = std::fs::create_dir_all(&winapps_dir);
        let store_pwsh = winapps_dir.join("pwsh.exe");
        std::fs::write(&store_pwsh, b"").unwrap();
        let pwsh_store = super::resolve_windows_shell_argv_with("pwsh", None, None, None, local_dir.to_str(), None).unwrap();
        assert_eq!(pwsh_store[0], store_pwsh.to_string_lossy());

        let gb = super::resolve_windows_shell_argv_with("git-bash", Some(&path_joined), Some(pf_str), None, None, None).unwrap();
        assert_eq!(gb, vec![git_bash.to_string_lossy().into_owned(), "--login".into(), "-i".into()]);

        let gb_rc = super::resolve_windows_shell_argv_with_rc(
            "git-bash",
            Some(&path_joined),
            Some(pf_str),
            None,
            None,
            None,
            Some("C:/Users/me/AppData/Roaming/herdr2/shell/git-bash-init.sh"),
        )
        .unwrap();
        assert_eq!(
            gb_rc,
            vec![
                git_bash.to_string_lossy().into_owned(),
                "--rcfile".into(),
                "C:/Users/me/AppData/Roaming/herdr2/shell/git-bash-init.sh".into(),
                "-i".into(),
            ]
        );

        let zh_err = super::format_terminal_spawn_error(&["pwsh.exe".into()], None, "pwsh.exe: not found on PATH", true);
        assert!(zh_err.contains("PowerShell 7") && zh_err.contains("winget install Microsoft.PowerShell"));
        let en_err = super::format_terminal_spawn_error(&["pwsh.exe".into()], None, "pwsh.exe: not found on PATH", false);
        assert!(en_err.contains("PowerShell 7") && en_err.contains("winget install Microsoft.PowerShell"));

        let gb_path = super::resolve_windows_shell_argv_with("git-bash", Some(&path_joined), None, None, None, None).unwrap();
        // Should skip System32\bash.exe shim when ProgramFiles has nothing.
        assert_eq!(gb_path, vec!["bash.exe".to_owned(), "--login".into(), "-i".into()]);

        let cmd = super::resolve_windows_shell_argv_with("cmd", None, None, None, None, Some("C:\\Windows\\System32\\cmd.exe")).unwrap();
        assert_eq!(cmd, vec!["C:\\Windows\\System32\\cmd.exe".to_owned()]);

        let wsl = super::resolve_windows_shell_argv_with("wsl", None, None, None, None, None);
        assert_eq!(wsl, None);

        let cli = vec!["claude".to_owned(), "--dangerously-skip-permissions".to_owned(), "fix bug".to_owned()];

        let auto_cli = super::wrap_windows_command_with("auto", cli.clone(), true, Some(&path_joined), Some(pf_str), None, None, None);
        assert_eq!(auto_cli[0], pwsh_dir.join("pwsh.exe").to_string_lossy());
        assert_eq!(&auto_cli[1..5], ["-ExecutionPolicy", "Bypass", "-NoExit", "-Command"]);
        assert_eq!(super::AppWindow::unwrap_shell_agent_argv(auto_cli), cli);

        let ps_cli = super::wrap_windows_command_with("powershell", cli.clone(), true, Some(&path_joined), Some(pf_str), None, None, None);
        assert_eq!(ps_cli[0], "powershell.exe");
        assert_eq!(&ps_cli[1..5], ["-ExecutionPolicy", "Bypass", "-NoExit", "-Command"]);
        assert_eq!(super::AppWindow::unwrap_shell_agent_argv(ps_cli), cli);

        let ps_split = super::wrap_windows_command_with("powershell", cli.clone(), false, Some(&path_joined), Some(pf_str), None, None, None);
        assert_eq!(ps_split[0], "powershell.exe");
        assert_eq!(&ps_split[1..4], ["-ExecutionPolicy", "Bypass", "-Command"]);

        let gb_cli = super::wrap_windows_command_with("git-bash", cli.clone(), true, Some(&path_joined), Some(pf_str), None, None, None);
        assert_eq!(gb_cli[0], git_bash.to_string_lossy());
        assert_eq!(gb_cli[1], "-c");
        assert!(gb_cli[2].contains("/etc/profile") && gb_cli[2].contains("exec \"$0\" -li"));
        assert_eq!(gb_cli[3], git_bash.to_string_lossy());
        assert_eq!(&gb_cli[4..], cli.as_slice());
        assert_eq!(super::AppWindow::unwrap_shell_agent_argv(gb_cli), cli);

        let cmd_cli = super::wrap_windows_command_with("cmd", cli.clone(), true, None, None, None, None, Some("C:\\Windows\\System32\\cmd.exe"));
        assert_eq!(&cmd_cli[..4], ["C:\\Windows\\System32\\cmd.exe", "/d", "/s", "/k"]);
        assert_eq!(super::AppWindow::unwrap_shell_agent_argv(cmd_cli), cli);

        let cmd_split = super::wrap_windows_command_with("cmd", cli.clone(), false, None, None, None, None, Some("C:\\Windows\\System32\\cmd.exe"));
        assert_eq!(&cmd_split[..4], ["C:\\Windows\\System32\\cmd.exe", "/d", "/s", "/c"]);
        assert_eq!(super::AppWindow::unwrap_shell_agent_argv(cmd_split), cli);

        // Multiline prompts must survive Windows wrappers without `.cmd` newline truncation:
        // Git Bash wrapper prefers `.ps1` over `.cmd`/`.bat` (e.g. `cursor-agent.ps1` over
        // `cursor-agent.cmd`), and `cmd.exe` falls back to PowerShell when args contain `\n`.
        let stay_ps1_idx = super::WIN_POSIX_RUN_STAY.find("elif __h2_ps1=$(command -v -- \"$__h2_p.ps1\"").unwrap();
        let stay_cmd_idx = super::WIN_POSIX_RUN_STAY.find("elif command -v -- \"$__h2_p.cmd\"").unwrap();
        assert!(stay_ps1_idx < stay_cmd_idx);
        let exec_ps1_idx = super::WIN_POSIX_RUN_EXEC.find("elif __h2_ps1=$(command -v -- \"$__h2_p.ps1\"").unwrap();
        let exec_cmd_idx = super::WIN_POSIX_RUN_EXEC.find("elif command -v -- \"$__h2_p.cmd\"").unwrap();
        assert!(exec_ps1_idx < exec_cmd_idx);

        let multiline_cli = vec![
            "grok".to_owned(),
            "--always-approve".to_owned(),
            "请帮我排查 Herdr2 在目标主机「本机（local）」上检测到的智能体与 ACP 异常：\n\n- agent: grok\n  error: timeout".to_owned(),
        ];
        let gb_multiline = super::wrap_windows_command_with("git-bash", multiline_cli.clone(), true, Some(&path_joined), Some(pf_str), None, None, None);
        assert_eq!(&gb_multiline[4..], multiline_cli.as_slice());
        assert_eq!(super::AppWindow::unwrap_shell_agent_argv(gb_multiline), multiline_cli);

        let ps_multiline = super::wrap_windows_command_with("powershell", multiline_cli.clone(), true, Some(&path_joined), Some(pf_str), None, None, None);
        assert_eq!(super::AppWindow::unwrap_shell_agent_argv(ps_multiline), multiline_cli);

        let cmd_multiline = super::wrap_windows_command_with("cmd", multiline_cli.clone(), true, Some(&path_joined), Some(pf_str), None, None, Some("C:\\Windows\\System32\\cmd.exe"));
        assert_eq!(cmd_multiline[0], pwsh_dir.join("pwsh.exe").to_string_lossy());
        assert_eq!(&cmd_multiline[1..5], ["-ExecutionPolicy", "Bypass", "-NoExit", "-Command"]);
        assert_eq!(super::AppWindow::unwrap_shell_agent_argv(cmd_multiline), multiline_cli);

        // Stale configured default Windows shell falls back to "auto" when not installed.
        assert_eq!(super::effective_windows_shell_with("pwsh", &["powershell", "cmd"]), "auto");
        assert_eq!(super::effective_windows_shell_with("powershell7", &["powershell", "cmd"]), "auto");
        assert_eq!(super::effective_windows_shell_with("git-bash", &["powershell", "cmd"]), "auto");
        assert_eq!(super::effective_windows_shell_with("pwsh", &["powershell", "pwsh", "cmd"]), "pwsh");
        assert_eq!(super::effective_windows_shell_with("powershell", &["powershell", "cmd"]), "powershell");
        assert_eq!(super::effective_windows_shell_with("auto", &["powershell", "cmd"]), "auto");
        assert_eq!(super::effective_windows_shell_with("pwsh", &[]), "pwsh");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installed_windows_shells_with_reports_only_installed_shells() {
        let dir = std::env::temp_dir().join(format!("herdr-win-installed-shells-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let win_root = dir.join("Windows");
        let sys32 = win_root.join("System32");
        let ps_dir = sys32.join("WindowsPowerShell").join("v1.0");
        std::fs::create_dir_all(&ps_dir).unwrap();
        let ps_exe = ps_dir.join("powershell.exe");
        let cmd_exe = sys32.join("cmd.exe");
        std::fs::write(&ps_exe, b"").unwrap();
        std::fs::write(&cmd_exe, b"").unwrap();
        // WSL shim under System32\bash.exe (even with a trailing slash on PATH) must not count as Git Bash.
        std::fs::write(sys32.join("bash.exe"), b"").unwrap();

        let sys32_trailing = format!("{}/", sys32.display());
        let base_path = std::env::join_paths([std::path::PathBuf::from(&sys32_trailing)]).unwrap();
        let win_root_str = win_root.to_str().unwrap();
        let cmd_str = cmd_exe.to_str().unwrap();

        // Empty environment reports no shells.
        assert_eq!(
            super::installed_windows_shells_with(None, None, None, None, None, None, None),
            Vec::<&str>::new()
        );

        // Stock Windows machine (only Windows PowerShell + CMD, plus System32 WSL bash.exe).
        assert_eq!(
            super::installed_windows_shells_with(Some(&base_path), None, None, None, None, Some(cmd_str), Some(win_root_str)),
            vec!["powershell", "cmd"]
        );

        // Installing PowerShell 7 under ProgramFiles adds "pwsh".
        let pf = dir.join("ProgramFiles");
        let pwsh_dir = pf.join("PowerShell").join("7");
        std::fs::create_dir_all(&pwsh_dir).unwrap();
        std::fs::write(pwsh_dir.join("pwsh.exe"), b"").unwrap();
        let pf_str = pf.to_str().unwrap();
        assert_eq!(
            super::installed_windows_shells_with(Some(&base_path), Some(pf_str), None, None, None, Some(cmd_str), Some(win_root_str)),
            vec!["powershell", "pwsh", "cmd"]
        );

        // Installing Git for Windows in a custom folder where only `<GitDir>\cmd` (git.exe) is on PATH adds "git-bash".
        let custom_git = dir.join("Tools").join("Git");
        std::fs::create_dir_all(custom_git.join("cmd")).unwrap();
        std::fs::create_dir_all(custom_git.join("bin")).unwrap();
        std::fs::write(custom_git.join("cmd").join("git.exe"), b"").unwrap();
        std::fs::write(custom_git.join("bin").join("bash.exe"), b"").unwrap();
        let path_with_git = std::env::join_paths([std::path::PathBuf::from(&sys32_trailing), custom_git.join("cmd")]).unwrap();
        assert_eq!(
            super::installed_windows_shells_with(Some(&path_with_git), Some(pf_str), None, None, None, Some(cmd_str), Some(win_root_str)),
            vec!["powershell", "pwsh", "git-bash", "cmd"]
        );

        let merged = super::merge_path_lists(Some(&path_with_git), Some(&base_path)).unwrap();
        assert_eq!(
            super::installed_windows_shells_with(Some(&merged), Some(pf_str), None, None, None, Some(cmd_str), Some(win_root_str)),
            vec!["powershell", "pwsh", "git-bash", "cmd"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }



}
