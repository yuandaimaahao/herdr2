//! Process tree activity used by the Pair stall watchdog.

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DescendantActivity {
    pids: Vec<u32>,
    total_cpu_ticks: u64,
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_stat_cpu_ticks(stat: &str) -> Option<u64> {
    // Format: "<pid> (<comm>) <state> <ppid> ... <utime(14)> <stime(15)> ..."
    // Find the LAST ')' because `<comm>` can contain spaces or parentheses.
    let after = stat.rsplit_once(')')?.1;
    let mut fields = after.split_whitespace();
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    Some(utime.saturating_add(stime))
}

/// Samples live descendant PIDs and cumulative CPU ticks (`utime + stime`) of `pid`'s process
/// subtree. Returns `None` when `pid` has no child processes at all.
///
/// Unlike bare child-existence checks, comparing two snapshots distinguishes genuinely working
/// quiet subprocesses (`cargo test` burning CPU or spawning compilers) from idle/deadlocked
/// wrappers such as `bwrap` or persistent MCP servers (#6).
pub(crate) fn sample_descendant_activity(pid: Option<u32>) -> Option<DescendantActivity> {
    let root_pid = pid.filter(|&p| p > 0)?;
    #[cfg(target_os = "linux")]
    {
        use std::collections::{HashSet, VecDeque};
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        seen.insert(root_pid);
        queue.push_back((root_pid, 0u8));
        let mut descendants = Vec::new();
        while let Some((cur, depth)) = queue.pop_front() {
            if depth >= 4 || descendants.len() >= 128 {
                continue;
            }
            let tasks_dir = format!("/proc/{cur}/task");
            let Ok(entries) = std::fs::read_dir(tasks_dir) else { continue };
            for ent in entries.flatten() {
                let Ok(children) = std::fs::read_to_string(ent.path().join("children")) else { continue };
                for tok in children.split_whitespace() {
                    if let Ok(cpid) = tok.parse::<u32>()
                        && seen.insert(cpid)
                    {
                        descendants.push(cpid);
                        if descendants.len() >= 128 {
                            break;
                        }
                        queue.push_back((cpid, depth + 1));
                    }
                }
            }
        }
        if descendants.is_empty() {
            return None;
        }
        descendants.sort_unstable();
        let mut total_cpu_ticks = std::fs::read_to_string(format!("/proc/{root_pid}/stat"))
            .ok()
            .and_then(|s| parse_proc_stat_cpu_ticks(&s))
            .unwrap_or(0);
        for &cpid in &descendants {
            if let Ok(stat) = std::fs::read_to_string(format!("/proc/{cpid}/stat"))
                && let Some(ticks) = parse_proc_stat_cpu_ticks(&stat)
            {
                total_cpu_ticks = total_cpu_ticks.saturating_add(ticks);
            }
        }
        Some(DescendantActivity { pids: descendants, total_cpu_ticks })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root_pid;
        None
    }
}

pub(crate) fn pid_has_active_children(pid: Option<u32>) -> bool {
    let Some(root_pid) = pid.filter(|&p| p > 0) else {
        return false;
    };
    #[cfg(target_os = "linux")]
    {
        let tasks_dir = format!("/proc/{root_pid}/task");
        if let Ok(entries) = std::fs::read_dir(tasks_dir) {
            for ent in entries.flatten() {
                if let Ok(children) = std::fs::read_to_string(ent.path().join("children"))
                    && children.split_whitespace().next().is_some()
                {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root_pid;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_proc_stat_handles_spaces_and_parens_in_comm() {
        // pid (comm with ) and spaces) state ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime stime
        let stat = "1234 (bwrap (sandbox)) S 1 1234 1234 0 -1 4194304 100 0 0 0 42 18 0 0 20 0 1 0 1000";
        assert_eq!(parse_proc_stat_cpu_ticks(stat), Some(60));
        assert_eq!(parse_proc_stat_cpu_ticks("malformed"), None);
    }
}
