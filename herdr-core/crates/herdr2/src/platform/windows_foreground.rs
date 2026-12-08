//! A pseudo console has no foreground process group. What stands in for one:
//! the newest live program a known shell root started itself. A directly
//! launched program keeps its place when it starts tools or helper processes.
//!
//! The process-tree walk (`Proc`/`newest_child`) is pure and unit-tested on
//! every platform; the Win32 plumbing (`in_front`/`job_processes`/`about`) is
//! compiled only on Windows.

#[cfg(windows)]
use std::collections::HashSet;
#[cfg(windows)]
use std::mem::{size_of, zeroed};
#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
#[cfg(windows)]
use std::ptr::null_mut;
#[cfg(windows)]
use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{FILETIME, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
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
    let mut procs = unsafe { job_processes(job) };
    let pick = newest_child(root, &procs);
    // If a POSIX shell inside a breakaway-enabled job (e.g. Git Bash started from PowerShell
    // or a pre-upgrade holder) broke its child out of the job, discover live descendants via
    // ToolHelp snapshot so the real foreground CLI is still detected.
    let needs_scan = procs.iter().any(|p| p.pid == root && is_shell_name(&p.name))
        && match pick {
            None => true,
            Some(pid) => procs
                .iter()
                .find(|p| p.pid == pid)
                .is_some_and(|p| is_shell_name(&p.name) || is_transparent_wrapper(&p.name)),
        };
    if needs_scan && unsafe { append_snapshot_descendants(&mut procs) } {
        return newest_child(root, &procs).unwrap_or(root);
    }
    pick.unwrap_or(root)
}

/// Walks down newest non-host children through shells and transparent wrappers
/// (`winpty`, `env`), stopping at the first real program (never descending into
/// a program's own helper/MCP child processes).
#[cfg_attr(not(windows), allow(dead_code))]
fn walk_to_program<'a>(start: &'a Proc, root: u32, procs: &'a [Proc]) -> (&'a Proc, u32) {
    let mut cur = start;
    let mut depth = 0u32;
    for _ in 0..16 {
        if !is_shell_name(&cur.name) && !is_transparent_wrapper(&cur.name) {
            return (cur, depth);
        }
        let Some(next) = procs
            .iter()
            .filter(|p| p.parent == cur.pid && p.pid != cur.pid && p.pid != root && !is_host_name(&p.name))
            .max_by_key(|p| p.started)
        else {
            break;
        };
        cur = next;
        depth += 1;
    }
    (cur, depth)
}

/// A known shell root's newest child, console hosts aside (Windows starts
/// them for console programs; they are never what a person is using).
/// Walks through nested wrapper shells (e.g. Git for Windows `Git\bin\bash.exe`
/// spawning `Git\usr\bin\bash.exe` or `zsh.exe`) and transparent launchers (`winpty`)
/// so programs started inside Git Bash are detected, while returning `None`
/// (root) only when idle at the wrapper's inner shell.
#[cfg_attr(not(windows), allow(dead_code))]
fn newest_child(root: u32, procs: &[Proc]) -> Option<u32> {
    let root_proc = procs.iter().find(|p| p.pid == root && is_shell_name(&p.name))?;
    let (cur, depth) = walk_to_program(root_proc, root, procs);
    if !is_shell_name(&cur.name) {
        // Real program or an idling transparent wrapper (`winpty`) with nothing under it.
        return Some(cur.pid);
    }
    // The walk ended on a shell. Manually launched agents in Git Bash / zsh / MSYS2
    // frequently live in an orphaned subtree whose intermediate fork/exec stub exited:
    // e.g. `zsh -> [dead stub] -> sh.exe .../cursor-agent -> node.exe`, or
    // `bash -> [dead cmd.exe] -> node.exe`. Walk each orphaned root down to its program.
    let live: std::collections::HashSet<u32> = procs.iter().map(|p| p.pid).collect();
    let mut best_prog: Option<&Proc> = None;
    let mut best_shell: Option<&Proc> = None;
    for orphan_root in procs.iter().filter(|p| p.pid != root && !is_host_name(&p.name) && !live.contains(&p.parent)) {
        let (resolved, _) = walk_to_program(orphan_root, root, procs);
        let slot = if !is_shell_name(&resolved.name) { &mut best_prog } else { &mut best_shell };
        if slot.is_none_or(|prev| resolved.started > prev.started) {
            *slot = Some(resolved);
        }
    }
    if let Some(prog) = best_prog {
        return Some(prog.pid);
    }
    if let Some(shell) = best_shell {
        return Some(shell.pid);
    }
    if cur.pid == root || (depth == 1 && cur.name.eq_ignore_ascii_case(&root_proc.name)) {
        // Idle Git Bash wrapper: `Git\bin\bash.exe` -> `Git\usr\bin\bash.exe`.
        return None;
    }
    // A nested shell running a script (`bash .../cursor-agent`, depth >= 2) or a
    // different shell started from this one: it is what the person is using.
    Some(cur.pid)
}

/// Appends any live non-host processes whose parent chain leads back to a process
/// already in `procs` (catches children that broke away from the Job Object).
#[cfg(windows)]
unsafe fn append_snapshot_descendants(procs: &mut Vec<Proc>) -> bool {
    let mut seen: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return false;
    }
    let snap = unsafe { OwnedHandle::from_raw_handle(snap as _) };
    let mut all: Vec<(u32, u32)> = Vec::new();
    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut ok = unsafe { Process32FirstW(snap.as_raw_handle() as HANDLE, &mut entry) };
    while ok != 0 {
        if entry.th32ProcessID != 0 {
            all.push((entry.th32ProcessID, entry.th32ParentProcessID));
        }
        ok = unsafe { Process32NextW(snap.as_raw_handle() as HANDLE, &mut entry) };
    }
    let mut added_pids: Vec<u32> = Vec::new();
    let mut frontier: Vec<u32> = seen.iter().copied().collect();
    for _ in 0..8 {
        let mut next_frontier = Vec::new();
        for &(pid, ppid) in &all {
            if frontier.contains(&ppid) && seen.insert(pid) {
                added_pids.push(pid);
                next_frontier.push(pid);
            }
        }
        if next_frontier.is_empty() {
            break;
        }
        frontier = next_frontier;
    }
    if added_pids.is_empty() {
        return false;
    }
    let before = procs.len();
    for pid in added_pids {
        if let Some(p) = unsafe { about(pid) }
            && !is_host_name(&p.name)
        {
            procs.push(p);
        }
    }
    procs.len() > before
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

    #[test]
    fn git_bash_exec_zsh_with_orphaned_sh_cursor_agent_finds_node_not_mcp_helper() {
        let p = |pid, parent, started, name: &str| Proc { pid, parent, started, name: name.into() };
        // Real Windows Git Bash (`~/.bash_profile` -> `exec zsh`) where `zsh` forked a temporary
        // stub (pid 50976, now exited) that ran `sh.exe .../cursor-agent` -> `node.exe` -> `magpie.exe`.
        let procs = [
            p(49424, 18464, 1, "bash.exe"),
            p(28432, 49424, 2, "bash.exe"),
            p(34952, 28432, 3, "zsh.exe"),
            p(54640, 50976, 4, "sh.exe"),
            p(55204, 54640, 5, "node.exe"),
            p(2564, 55204, 6, "magpie.exe"),
        ];
        assert_eq!(newest_child(49424, &procs), Some(55204));

        // Direct orphaned grok.exe with its own child helper stops at grok.exe.
        let grok_procs = [
            p(49424, 18464, 1, "bash.exe"),
            p(28432, 49424, 2, "bash.exe"),
            p(34952, 28432, 3, "zsh.exe"),
            p(60001, 59999, 4, "grok.exe"),
            p(60002, 60001, 5, "agent-host.exe"),
        ];
        assert_eq!(newest_child(49424, &grok_procs), Some(60001));

        // Orphaned script shell before node.exe launches still reports the script shell, not idle zsh.
        let starting_procs = [
            p(49424, 18464, 1, "bash.exe"),
            p(28432, 49424, 2, "bash.exe"),
            p(34952, 28432, 3, "zsh.exe"),
            p(54640, 50976, 4, "sh.exe"),
        ];
        assert_eq!(newest_child(49424, &starting_procs), Some(54640));
    }
}
