//! A pseudo console has no foreground process group. What stands in for one:
//! the newest live program a known shell root started itself. A directly
//! launched program keeps its place when it starts tools or helper processes.
//!
//! The process-tree walk (`Proc`/`newest_child`) is pure and unit-tested on
//! every platform; the Win32 plumbing (`in_front`/`job_processes`/`about`) is
//! compiled only on Windows.

#[cfg(windows)]
use std::mem::{size_of, zeroed};
#[cfg(windows)]
use std::os::windows::io::{FromRawHandle, OwnedHandle};
#[cfg(windows)]
use std::ptr::null_mut;
#[cfg(windows)]
use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{JobObjectBasicProcessIdList, QueryInformationJobObject};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::*;

/// A process in the terminal's job.
#[cfg_attr(not(windows), allow(dead_code))]
struct Proc {
    pid: u32,
    parent: u32,
    started: u64,
    name: String,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn is_shell_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.strip_suffix(".exe").unwrap_or(&name),
        "zsh"
            | "bash"
            | "fish"
            | "sh"
            | "dash"
            | "nu"
            | "pwsh"
            | "powershell"
            | "cmd"
            | "elvish"
            | "xonsh"
            | "tcsh"
            | "csh"
            | "ksh"
            | "ion"
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
fn is_host_name(name: &str) -> bool {
    ["conhost.exe", "OpenConsole.exe"].iter().any(|h| name.eq_ignore_ascii_case(h))
}

/// Launchers that only stand between a shell and the program it runs (`winpty`
/// wraps console programs in a pseudo console); the walk passes through them.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_transparent_wrapper(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(name.strip_suffix(".exe").unwrap_or(&name), "winpty" | "winpty-agent" | "env")
}

/// The pid in front of terminal `root`, whose job holds everything it started.
#[cfg(windows)]
pub(super) fn in_front(job: HANDLE, root: u32) -> u32 {
    newest_child(root, &unsafe { job_processes(job) }).unwrap_or(root)
}

/// A known shell root's newest child, console hosts aside (Windows starts
/// them for console programs; they are never what a person is using).
/// Walks through nested wrapper shells (e.g. Git for Windows `Git\bin\bash.exe`
/// spawning `Git\usr\bin\bash.exe`) and transparent launchers (`winpty`) so
/// programs started inside Git Bash are detected, while returning `None`
/// (root) only when idle at the wrapper's inner shell.
#[cfg_attr(not(windows), allow(dead_code))]
fn newest_child(root: u32, procs: &[Proc]) -> Option<u32> {
    let root_proc = procs.iter().find(|p| p.pid == root && is_shell_name(&p.name))?;
    let mut cur = root_proc;
    let mut depth = 0u32;
    for _ in 0..16 {
        let Some(next) = procs
            .iter()
            .filter(|p| p.parent == cur.pid && p.pid != cur.pid && p.pid != root && !is_host_name(&p.name))
            .max_by_key(|p| p.started)
        else {
            break;
        };
        cur = next;
        depth += 1;
        if !is_shell_name(&cur.name) && !is_transparent_wrapper(&cur.name) {
            return Some(cur.pid);
        }
    }
    if !is_shell_name(&cur.name) {
        // A transparent wrapper with nothing under it (winpty idling): it stands in front.
        return Some(cur.pid);
    }
    // The walk ended on a shell. Manually launched agents often reach the CLI
    // through multi-hop launchers (`sh`/`cmd`/`powershell` running the npm
    // wrapper) that exit after spawning `node.exe`, leaving it orphaned in the
    // job with a dead parent pid: adopt the newest such live orphan.
    let live: std::collections::HashSet<u32> = procs.iter().map(|p| p.pid).collect();
    if let Some(orphan) = procs
        .iter()
        .filter(|p| p.pid != root && !is_shell_name(&p.name) && !is_host_name(&p.name) && !live.contains(&p.parent))
        .max_by_key(|p| p.started)
    {
        return Some(orphan.pid);
    }
    if cur.pid == root || (depth == 1 && cur.name.eq_ignore_ascii_case(&root_proc.name)) {
        // Idle Git Bash wrapper: `Git\bin\bash.exe` -> `Git\usr\bin\bash.exe`.
        return None;
    }
    // A nested shell running a script (`bash .../cursor-agent`, depth >= 2) or a
    // different shell started from this one: it is what the person is using.
    Some(cur.pid)
}

/// The job's live processes: a few per terminal, so read one by one (a
/// whole-system snapshot would cost more, twice a second per terminal).
#[cfg(windows)]
unsafe fn job_processes(job: HANDLE) -> Vec<Proc> {
    #[repr(C)]
    struct Ids {
        assigned: u32,
        listed: u32,
        ids: [usize; 64],
    }
    unsafe {
        let mut list: Ids = zeroed();
        // More than fit fails with the list filled as far as it goes: enough.
        QueryInformationJobObject(
            job,
            JobObjectBasicProcessIdList,
            (&raw mut list).cast(),
            size_of::<Ids>() as u32,
            null_mut(),
        );
        let n = (list.listed as usize).min(list.ids.len());
        list.ids[..n].iter().filter_map(|&pid| about(pid as u32)).collect()
    }
}

#[cfg(windows)]
unsafe fn about(pid: u32) -> Option<Proc> {
    unsafe {
        let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if raw.is_null() {
            return None;
        }
        let _process = OwnedHandle::from_raw_handle(raw);
        let h = raw as HANDLE;
        let mut basic: PROCESS_BASIC_INFORMATION = zeroed();
        let size = size_of::<PROCESS_BASIC_INFORMATION>() as u32;
        if NtQueryInformationProcess(h, ProcessBasicInformation, (&raw mut basic).cast(), size, null_mut()) != 0 {
            return None;
        }
        let [mut started, mut exited, mut kernel, mut user]: [FILETIME; 4] = zeroed();
        if GetProcessTimes(h, &mut started, &mut exited, &mut kernel, &mut user) == 0 {
            return None;
        }
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len) == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&path[..len as usize]);
        Some(Proc {
            pid,
            parent: basic.InheritedFromUniqueProcessId as u32,
            started: (started.dwHighDateTime as u64) << 32 | started.dwLowDateTime as u64,
            name: path.rsplit('\\').next().unwrap_or_default().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_program_the_shell_started_is_in_front() {
        let p = |pid, parent, started, name: &str| Proc { pid, parent, started, name: name.into() };
        let shell = p(10, 1, 1, "powershell.exe");
        assert_eq!(newest_child(10, &[p(10, 1, 1, "powershell.exe")]), None, "only the shell: it is in front");
        let procs = [
            shell,
            p(11, 10, 2, "node.exe"),
            p(12, 10, 3, "claude.exe"),
            p(13, 10, 4, "conhost.exe"),
            p(14, 12, 5, "node.exe"), // the agent's own helper
        ];
        assert_eq!(newest_child(10, &procs), Some(12));
    }

    #[test]
    fn a_direct_program_keeps_its_place_when_it_starts_a_helper() {
        let p = |pid, parent, name: &str| Proc { pid, parent, started: pid as u64, name: name.into() };
        assert_eq!(newest_child(10, &[p(10, 1, "node.exe"), p(11, 10, "ping.exe")]), None);
        for shell in ["cmd.exe", "PwSh.EXE", "powershell.exe", "nu.exe", "bash", "sh.exe"] {
            assert_eq!(newest_child(10, &[p(10, 1, shell), p(11, 10, "node.exe")]), Some(11), "{shell}");
        }
    }

    #[test]
    fn git_bash_wrapper_walks_to_inner_program_and_returns_root_when_idle() {
        let p = |pid, parent, started, name: &str| Proc { pid, parent, started, name: name.into() };
        // Idle `Git\bin\bash.exe` -> `Git\usr\bin\bash.exe` keeps root so `is_at_shell_root` stays true.
        assert_eq!(newest_child(10, &[p(10, 1, 1, "bash.exe"), p(11, 10, 2, "bash.exe")]), None);
        // Active program inside `Git\usr\bin\bash.exe` is detected across the wrapper hop.
        assert_eq!(
            newest_child(10, &[p(10, 1, 1, "bash.exe"), p(11, 10, 2, "bash.exe"), p(12, 11, 3, "claude.exe")]),
            Some(12),
        );
        // Switching to a different shell (e.g. PowerShell inside Git Bash) reports that shell.
        assert_eq!(
            newest_child(10, &[p(10, 1, 1, "bash.exe"), p(11, 10, 2, "bash.exe"), p(12, 11, 3, "powershell.exe")]),
            Some(12),
        );
    }

    #[test]
    fn git_bash_adopts_orphaned_node_when_intermediate_launcher_exited() {
        let p = |pid, parent, started, name: &str| Proc { pid, parent, started, name: name.into() };
        // `bash -> bash -> cmd.exe /c cursor-agent.cmd` where `cmd.exe` (pid 99) already exited:
        // `node.exe` lives on in the job with a dead parent pid.
        let procs = [p(10, 1, 1, "bash.exe"), p(11, 10, 2, "bash.exe"), p(50, 99, 5, "node.exe")];
        assert_eq!(newest_child(10, &procs), Some(50));
    }

    #[test]
    fn git_bash_walks_through_winpty_to_the_program_under_it() {
        let p = |pid, parent, started, name: &str| Proc { pid, parent, started, name: name.into() };
        let procs =
            [p(10, 1, 1, "bash.exe"), p(11, 10, 2, "bash.exe"), p(12, 11, 3, "winpty.exe"), p(13, 12, 4, "node.exe")];
        assert_eq!(newest_child(10, &procs), Some(13));
        // An idling `winpty` with nothing under it stands in front itself.
        assert_eq!(
            newest_child(10, &[p(10, 1, 1, "bash.exe"), p(11, 10, 2, "bash.exe"), p(12, 11, 3, "winpty-agent.exe")]),
            Some(12),
        );
    }

    #[test]
    fn git_bash_reports_nested_script_shell_instead_of_idling() {
        let p = |pid, parent, started, name: &str| Proc { pid, parent, started, name: name.into() };
        // `Git\bin\bash.exe` -> `Git\usr\bin\bash.exe` -> `bash.exe .../cursor-agent`:
        // depth-2 `bash.exe` is running a script, not an idle wrapper.
        let procs = [p(10, 1, 1, "bash.exe"), p(11, 10, 2, "bash.exe"), p(12, 11, 3, "bash.exe")];
        assert_eq!(newest_child(10, &procs), Some(12));
    }

    #[test]
    fn git_bash_walks_sh_powershell_launchers_to_node() {
        let p = |pid, parent, started, name: &str| Proc { pid, parent, started, name: name.into() };
        // `bash -> bash -> sh.exe -> powershell.exe -File cursor-agent.ps1 -> node.exe`.
        let procs = [
            p(10, 1, 1, "bash.exe"),
            p(11, 10, 2, "bash.exe"),
            p(12, 11, 3, "sh.exe"),
            p(13, 12, 4, "powershell.exe"),
            p(14, 13, 5, "node.exe"),
        ];
        assert_eq!(newest_child(10, &procs), Some(14));
    }
}
