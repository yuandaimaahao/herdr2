//! The OS half of `fs.watch_next`: recursive inotify watches on Linux, a
//! bounded snapshot poller elsewhere. Called from `crate::fs_watch`, which
//! owns the registry, the wake-up, and every platform-neutral decision.

use crate::fs_watch::WatchRoot;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Subtrees that are all churn and no signal: never watched or walked.
const SKIP_DIRS: &[&str] = &["node_modules", "target"];
const LINUX_MAX_DIRS: usize = 4096;

/// Heavy subtrees never watched or walked: `node_modules`, `target`, and the
/// object store inside `.git`.
fn skip_dir(parent: &Path, name: &str) -> bool {
    if SKIP_DIRS.contains(&name) {
        return true;
    }
    parent.file_name().is_some_and(|p| p == std::ffi::OsStr::new(".git")) && name == "objects"
}

/// The body of a root's watcher thread: watch until 30 s past the last
/// waiter, then let the registry reclaim it.
pub(crate) fn watch_root_thread(root: &Path, wr: &Arc<WatchRoot>) {
    #[cfg(target_os = "linux")]
    run_inotify_watcher(root, wr);
    #[cfg(not(target_os = "linux"))]
    run_poll_watcher(root, wr);
}

/// Unix permission bits for a freshly written file (`fs.write_bytes`).
pub(crate) fn apply_mode(path: &Path, mode: Option<u32>) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(m))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}

/// A temp file created for an atomic swap opens 0600 when it will inherit an
/// existing file's mode, so others never see the new content unprotected.
pub(crate) fn set_new_file_mode(opts: &mut std::fs::OpenOptions, preserve: bool) {
    #[cfg(unix)]
    if preserve {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    {
        let _ = (opts, preserve);
    }
}

/// Recursive inotify watches on the root's tree, polled without blocking the
/// runtime. New subdirectories pick watches up as they are created.
#[cfg(target_os = "linux")]
fn run_inotify_watcher(root: &Path, wr: &Arc<WatchRoot>) {
    use std::ffi::CString;
    const MASK: u32 = libc::IN_MODIFY
        | libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_CLOSE_WRITE
        | libc::IN_ATTRIB
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;
    unsafe {
        let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
        if fd < 0 {
            return;
        }
        let watch_dir = |dir: &Path, by_wd: &mut HashMap<i32, PathBuf>| -> bool {
            let Ok(path) = CString::new(dir.as_os_str().as_encoded_bytes().to_vec()) else { return false };
            let wd = libc::inotify_add_watch(fd, path.as_ptr(), MASK);
            if wd < 0 {
                return false;
            }
            by_wd.entry(wd).or_insert_with(|| dir.to_path_buf());
            true
        };
        let mut by_wd: HashMap<i32, PathBuf> = HashMap::new();
        let mut dir_count = 0usize;
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            if dir_count >= LINUX_MAX_DIRS {
                break;
            }
            if !watch_dir(&dir, &mut by_wd) {
                continue;
            }
            dir_count += 1;
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_dir() && !ft.is_symlink() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if skip_dir(&dir, &name) {
                        continue;
                    }
                    stack.push(entry.path());
                }
            }
        }
        let mut buf = vec![0u8; 64 << 10];
        loop {
            if wr.should_exit() {
                break;
            }
            let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            if libc::poll(&mut pfd, 1, 400) <= 0 || pfd.revents & libc::POLLIN == 0 {
                continue;
            }
            loop {
                let n = libc::read(fd, buf.as_mut_ptr().cast(), buf.len());
                if n <= 0 {
                    break; // drained (EAGAIN) or gone
                }
                let n = n as usize;
                let header = std::mem::size_of::<libc::inotify_event>();
                let mut at = 0usize;
                while at + header <= n {
                    let ev = std::ptr::read_unaligned(buf.as_ptr().add(at) as *const libc::inotify_event);
                    let ev_len = ev.len as usize;
                    let name_end = (at + header + ev_len).min(n);
                    let name_bytes = &buf[(at + header).min(n)..name_end];
                    let stop = name_bytes.iter().position(|b| *b == 0).unwrap_or(name_bytes.len());
                    let name = String::from_utf8_lossy(&name_bytes[..stop]).into_owned();
                    at += header + ev_len;
                    if ev.mask & libc::IN_Q_OVERFLOW != 0 {
                        wr.push(root.display().to_string());
                        continue;
                    }
                    let Some(dir) = by_wd.get(&ev.wd).cloned() else { continue };
                    if ev.mask & libc::IN_ISDIR != 0
                        && ev.mask & libc::IN_CREATE != 0
                        && dir_count < LINUX_MAX_DIRS
                        && watch_dir(&dir.join(&name), &mut by_wd)
                    {
                        dir_count += 1;
                    }
                    if ev.mask & libc::IN_IGNORED != 0 {
                        by_wd.remove(&ev.wd);
                        continue;
                    }
                    let path = if name.is_empty() { dir.clone() } else { dir.join(&name) };
                    wr.push(path.display().to_string());
                }
                if n < buf.len() {
                    break;
                }
            }
        }
        for wd in by_wd.keys() {
            libc::inotify_rm_watch(fd, *wd);
        }
        libc::close(fd);
    }
}

/// Elsewhere (macOS, Windows): a quiet background walker that diffs a bounded
/// `(mtime, len)` snapshot every 400 ms while someone is waiting.
#[cfg(not(target_os = "linux"))]
fn run_poll_watcher(root: &Path, wr: &Arc<WatchRoot>) {
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    const POLL_INTERVAL_MS: u64 = 400;
    let mut snap: HashMap<PathBuf, (u64, u64)> = poll_snapshot(root);
    loop {
        if wr.should_exit() {
            return;
        }
        std::thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
        if wr.waiters.load(Ordering::Relaxed) == 0 {
            continue;
        }
        let now = poll_snapshot(root);
        let mut changed = Vec::new();
        for (path, sig) in &now {
            if snap.get(path) != Some(sig) {
                changed.push(path.display().to_string());
            }
        }
        for path in snap.keys() {
            if !now.contains_key(path) {
                changed.push(path.display().to_string());
            }
        }
        snap = now;
        for p in changed {
            wr.push(p);
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn poll_snapshot(root: &Path) -> HashMap<PathBuf, (u64, u64)> {
    const POLL_MAX_ENTRIES: usize = 8000;
    let mut out = HashMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= POLL_MAX_ENTRIES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(md) = entry.metadata() else { continue };
            if md.is_dir() && !md.is_symlink() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !skip_dir(&dir, &name) {
                    stack.push(path.clone());
                }
            }
            if out.len() >= POLL_MAX_ENTRIES {
                break;
            }
            out.insert(path, (crate::fs_watch::mtime_ms(&md), md.len()));
        }
    }
    out
}
