//! Cross-platform host / container memory availability detection and heap trimming.
//!
//! Used by idle session reapers (`sweep_idle_sessions`, `PairRuntime`, `WarmPool`) so
//! idle ACP and CLI agent processes stay warm when system memory is comfortable and
//! are reclaimed progressively only when available memory drops below a safe reserve.

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;

/// Conservative per-agent RSS + MCP child-tree credit applied between back-to-back kills
/// within one sweep cycle before the OS finishes asynchronous page reclamation.
pub const ESTIMATED_RECLAIMED_PER_AGENT_BYTES: u64 = 192 * MIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemMemory {
    pub total_bytes: u64,
    pub available_bytes: u64,
}

impl SystemMemory {
    /// Minimum available RAM below which background idle agents become eligible for parking.
    ///
    /// - Explicit `min_available_mb_override` (`Some(mb)` from `config.toml`): `mb * MiB`.
    /// - Default adaptive curve:
    ///   - Tiny hosts (`<= 4 GiB` total): `max(1 GiB, 25% of total)`.
    ///   - Standard/large hosts (`> 4 GiB` total): `clamp(20% of total, 3 GiB, 6 GiB)`.
    ///     (e.g. 8 GiB -> 3 GiB, 16 GiB -> 3.2 GiB, 32+ GiB -> 6 GiB).
    pub fn reclaim_threshold_bytes(&self, min_available_mb_override: Option<u64>) -> u64 {
        if let Some(mb) = min_available_mb_override {
            return mb.saturating_mul(MIB);
        }
        if self.total_bytes <= 4 * GIB {
            (self.total_bytes / 4).max(GIB).min(self.total_bytes)
        } else {
            (self.total_bytes / 5).clamp(3 * GIB, 6 * GIB)
        }
    }

    /// Returns `true` when available RAM meets or exceeds the safe reserve, meaning
    /// idle agent processes should NOT be evicted.
    pub fn is_abundant(&self, min_available_mb_override: Option<u64>) -> bool {
        self.available_bytes >= self.reclaim_threshold_bytes(min_available_mb_override)
    }
}

/// Queries current host (and cgroup, on Linux) memory availability.
///
/// Honors `HERDR2_AVAILABLE_MEMORY_MB` (and optional `HERDR2_TOTAL_MEMORY_MB`) when set
/// for deterministic testing and diagnostics.
pub fn system_memory() -> Option<SystemMemory> {
    if let Some(avail_mb) = std::env::var("HERDR2_AVAILABLE_MEMORY_MB").ok().and_then(|s| s.trim().parse::<u64>().ok())
    {
        let default_total_mb = avail_mb.saturating_mul(4).max(16 * 1024);
        let total_mb = std::env::var("HERDR2_TOTAL_MEMORY_MB")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(default_total_mb)
            .max(avail_mb)
            .max(1);
        return Some(SystemMemory {
            total_bytes: total_mb.saturating_mul(MIB),
            available_bytes: avail_mb.saturating_mul(MIB),
        });
    }
    read_os_memory()
}

/// Returns `true` when system memory is confirmed abundant; returns `false` when memory is
/// below the reserve threshold or cannot be determined (fail-safe to TTL behavior).
pub fn is_memory_abundant(min_available_mb_override: Option<u64>) -> bool {
    system_memory().is_some_and(|m| m.is_abundant(min_available_mb_override))
}

/// Releases unused allocator arenas back to the OS after parking processes.
pub fn trim_process_heap() {
    #[cfg(target_os = "linux")]
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Parses Linux `/proc/meminfo` text into `(total_bytes, available_bytes)`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_proc_meminfo(text: &str) -> Option<SystemMemory> {
    let mut total_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;
    let mut free_kb: u64 = 0;
    let mut buffers_kb: u64 = 0;
    let mut cached_kb: u64 = 0;
    let mut sreclaimable_kb: u64 = 0;
    let mut shmem_kb: u64 = 0;

    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else { continue };
        let val = rest.split_whitespace().next().and_then(|n| n.parse::<u64>().ok());
        let Some(kb) = val else { continue };
        match key.trim() {
            "MemTotal" => total_kb = Some(kb),
            "MemAvailable" => avail_kb = Some(kb),
            "MemFree" => free_kb = kb,
            "Buffers" => buffers_kb = kb,
            "Cached" => cached_kb = kb,
            "SReclaimable" => sreclaimable_kb = kb,
            "Shmem" => shmem_kb = kb,
            _ => {}
        }
    }

    let total = total_kb?.checked_mul(1024)?;
    if total == 0 {
        return None;
    }
    let fallback_kb = free_kb
        .saturating_add(buffers_kb)
        .saturating_add(cached_kb)
        .saturating_add(sreclaimable_kb)
        .saturating_sub(shmem_kb);
    let avail = avail_kb.unwrap_or(fallback_kb).saturating_mul(1024).min(total);
    Some(SystemMemory { total_bytes: total, available_bytes: avail })
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn tighten_with_cgroup(
    host: SystemMemory,
    cgroup_max: Option<u64>,
    cgroup_current: Option<u64>,
    inactive_file: u64,
) -> SystemMemory {
    let Some(max_b) = cgroup_max.filter(|&m| m > 0 && m < host.total_bytes) else {
        return host;
    };
    let Some(cur_b) = cgroup_current else {
        return SystemMemory { total_bytes: max_b, available_bytes: host.available_bytes.min(max_b) };
    };
    let effective_used = cur_b.saturating_sub(inactive_file);
    let cg_avail = max_b.saturating_sub(effective_used);
    SystemMemory { total_bytes: max_b, available_bytes: host.available_bytes.min(cg_avail) }
}

#[cfg(target_os = "linux")]
fn read_cgroup_v2_dir() -> Option<std::path::PathBuf> {
    let cg_text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    for line in cg_text.lines() {
        if let Some(rel) = line.strip_prefix("0::") {
            let clean = rel.trim().trim_start_matches('/');
            let dir = if clean.is_empty() {
                std::path::PathBuf::from("/sys/fs/cgroup")
            } else {
                std::path::Path::new("/sys/fs/cgroup").join(clean)
            };
            if dir.join("memory.max").is_file() {
                return Some(dir);
            }
        }
    }
    let root = std::path::PathBuf::from("/sys/fs/cgroup");
    root.join("memory.max").is_file().then_some(root)
}

#[cfg(target_os = "linux")]
fn read_os_memory() -> Option<SystemMemory> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    let host = parse_proc_meminfo(&meminfo)?;
    let Some(cg_dir) = read_cgroup_v2_dir() else {
        return Some(host);
    };
    let max_raw = std::fs::read_to_string(cg_dir.join("memory.max")).ok();
    let cg_max = max_raw
        .as_deref()
        .map(str::trim)
        .filter(|s| *s != "max")
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&m| m < u64::MAX / 2);
    if cg_max.is_none() {
        return Some(host);
    }
    let cg_cur = std::fs::read_to_string(cg_dir.join("memory.current")).ok().and_then(|s| s.trim().parse::<u64>().ok());
    let inactive_file = std::fs::read_to_string(cg_dir.join("memory.stat"))
        .ok()
        .and_then(|stat| stat.lines().find_map(|l| l.strip_prefix("inactive_file ")?.trim().parse::<u64>().ok()))
        .unwrap_or(0);
    Some(tighten_with_cgroup(host, cg_max, cg_cur, inactive_file))
}

#[cfg(target_os = "macos")]
fn read_os_memory() -> Option<SystemMemory> {
    unsafe {
        let mut total: u64 = 0;
        let mut total_len = std::mem::size_of::<u64>();
        if libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut total).cast(),
            &raw mut total_len,
            std::ptr::null_mut(),
            0,
        ) != 0
            || total == 0
        {
            return None;
        }
        let mut free_pct: libc::c_int = 0;
        let mut pct_len = std::mem::size_of::<libc::c_int>();
        if libc::sysctlbyname(
            c"kern.memorystatus_level".as_ptr(),
            (&raw mut free_pct).cast(),
            &raw mut pct_len,
            std::ptr::null_mut(),
            0,
        ) == 0
            && (0..=100).contains(&free_pct)
        {
            let avail = total.saturating_mul(free_pct as u64) / 100;
            return Some(SystemMemory { total_bytes: total, available_bytes: avail });
        }
        None
    }
}

#[cfg(windows)]
fn read_os_memory() -> Option<SystemMemory> {
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }
    unsafe {
        let mut st: MemoryStatusEx = std::mem::zeroed();
        st.dw_length = std::mem::size_of::<MemoryStatusEx>() as u32;
        if GlobalMemoryStatusEx(&mut st) == 0 || st.ull_total_phys == 0 {
            return None;
        }
        Some(SystemMemory { total_bytes: st.ull_total_phys, available_bytes: st.ull_avail_phys.min(st.ull_total_phys) })
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn read_os_memory() -> Option<SystemMemory> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_meminfo_and_fallback_fields() {
        let sample = "\
MemTotal:       32768000 kB
MemFree:         2048000 kB
MemAvailable:   18432000 kB
Buffers:          512000 kB
Cached:         12288000 kB
";
        let mem = parse_proc_meminfo(sample).expect("parsed");
        assert_eq!(mem.total_bytes, 32_768_000 * 1024);
        assert_eq!(mem.available_bytes, 18_432_000 * 1024);
        assert!(mem.is_abundant(None));

        let legacy = "\
MemTotal:       16384000 kB
MemFree:         1000000 kB
Buffers:          500000 kB
Cached:          4000000 kB
SReclaimable:     300000 kB
Shmem:            200000 kB
";
        let fallback = parse_proc_meminfo(legacy).expect("fallback parsed");
        assert_eq!(fallback.available_bytes, 5_600_000 * 1024);
        assert!(fallback.is_abundant(None));
    }

    #[test]
    fn adaptive_thresholds_scale_cleanly_across_ram_sizes() {
        // 8 GiB machine: reserve = 3 GiB.
        let m8_plenty = SystemMemory { total_bytes: 8 * GIB, available_bytes: 3500 * MIB };
        let m8_tight = SystemMemory { total_bytes: 8 * GIB, available_bytes: 2500 * MIB };
        assert!(m8_plenty.is_abundant(None));
        assert!(!m8_tight.is_abundant(None));

        // 16 GiB machine: reserve = 3.2 GiB.
        let m16_plenty = SystemMemory { total_bytes: 16 * GIB, available_bytes: 4 * GIB };
        let m16_tight = SystemMemory { total_bytes: 16 * GIB, available_bytes: 2800 * MIB };
        assert!(m16_plenty.is_abundant(None));
        assert!(!m16_tight.is_abundant(None));

        // 64 GiB workstation: reserve caps at 6 GiB so 10 GiB free is still treated as abundant!
        let m64_plenty = SystemMemory { total_bytes: 64 * GIB, available_bytes: 10 * GIB };
        let m64_tight = SystemMemory { total_bytes: 64 * GIB, available_bytes: 5 * GIB };
        assert!(m64_plenty.is_abundant(None));
        assert!(!m64_tight.is_abundant(None));

        // Explicit config override wins.
        assert!(m64_tight.is_abundant(Some(4096)));
        assert!(!m64_plenty.is_abundant(Some(12 * 1024)));
    }

    #[test]
    fn cgroup_limit_tightens_host_memory_accounting() {
        let host = SystemMemory { total_bytes: 64 * GIB, available_bytes: 48 * GIB };
        // Container limited to 8 GiB, currently using 7 GiB with 512 MiB reclaimable page cache -> 1.5 GiB left.
        let cg = tighten_with_cgroup(host, Some(8 * GIB), Some(7 * GIB), 512 * MIB);
        assert_eq!(cg.total_bytes, 8 * GIB);
        assert_eq!(cg.available_bytes, 1536 * MIB);
        assert!(!cg.is_abundant(None));
    }
}
