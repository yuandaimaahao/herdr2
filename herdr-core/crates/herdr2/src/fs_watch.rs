//! Native channel-FS primitives behind the `fs.*` RPCs: caller-vantage path
//! resolution, stat, listing, byte reads/writes, and a bounded long-poll
//! folder watcher (inotify on Linux, snapshot polling elsewhere).
//!
//! The handlers in `api/fs.rs` resolve each request from the caller's vantage
//! point and run the blocking parts on the blocking pool; everything here is
//! plain sync code over resolved absolute paths.

use crate::rpc::RpcError;
use base64::Engine as _;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Default and hard cap for `fs.list` entries.
pub const DEFAULT_LIST_ENTRIES: usize = 500;
pub const MAX_LIST_ENTRIES: usize = 5000;
/// Default and hard cap for one `fs.read_bytes`.
pub const DEFAULT_READ_BYTES: usize = 8 << 20;
pub const MAX_READ_BYTES: usize = 16 << 20;
/// Hard cap for one `fs.write_bytes` payload.
pub const MAX_WRITE_BYTES: usize = 16 << 20;

const WATCH_DEFAULT_TIMEOUT_MS: u64 = 25_000;
const WATCH_MIN_TIMEOUT_MS: u64 = 50;
const WATCH_MAX_TIMEOUT_MS: u64 = 60_000;
/// Editor saves fire several events: batch this long after the first hit.
const WATCH_BATCH_MS: u64 = 150;
const WATCH_MAX_ROOTS: usize = 64;
const WATCH_IDLE_RECLAIM_MS: u64 = 30_000;
const WATCH_MAX_PENDING: usize = 1024;

/// Where a request's file really is: `~` against this user's home, everything
/// else from `cwd` (the caller's own folder, or the core's when from afar).
pub fn resolve_fs_path(raw: &str, cwd: Option<&str>, from_afar: bool) -> PathBuf {
    let trimmed = raw.trim();
    if (trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with(r"~\"))
        && let Some(home) = crate::pty_transcript::user_home_dir()
    {
        return herdr_proto::paths::expand_user_path(trimmed, &home);
    }
    Path::new(&crate::exec::folder(cwd, from_afar)).join(trimmed)
}

pub(crate) fn mtime_ms(md: &std::fs::Metadata) -> u64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn kind_of(is_symlink: bool, md: &std::fs::Metadata) -> &'static str {
    if is_symlink {
        "symlink"
    } else if md.is_dir() {
        "dir"
    } else if md.is_file() {
        "file"
    } else {
        "other"
    }
}

fn io_err(path: &Path, e: std::io::Error) -> RpcError {
    match e.kind() {
        std::io::ErrorKind::NotFound => {
            RpcError::new("not_found", format!("no file {}", path.display()), "check the path, or fs.stat it first")
        }
        _ => RpcError::new("io", format!("{}: {e}", path.display()), ""),
    }
}

/// What `fs.stat` reports. Broken symlinks read as not-there but keep
/// `kind: "symlink"`; missing paths read as `kind: "missing"`; nothing errors.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FsStatResult {
    pub exists: bool,
    /// `file`, `dir`, `symlink`, `other`, or `missing`.
    pub kind: String,
    pub size: u64,
    pub mtime_ms: u64,
    pub readonly: bool,
    /// The absolute path as resolved on this machine.
    pub resolved_path: String,
}

pub fn stat_path(path: &Path) -> FsStatResult {
    let resolved_path = path.display().to_string();
    let Some(link) = std::fs::symlink_metadata(path).ok() else {
        return FsStatResult {
            exists: false,
            kind: "missing".into(),
            size: 0,
            mtime_ms: 0,
            readonly: false,
            resolved_path,
        };
    };
    if link.is_symlink() {
        return match std::fs::metadata(path) {
            Ok(target) => FsStatResult {
                exists: true,
                kind: "symlink".into(),
                size: target.len(),
                mtime_ms: mtime_ms(&target),
                readonly: target.permissions().readonly(),
                resolved_path,
            },
            Err(_) => FsStatResult {
                exists: false,
                kind: "symlink".into(),
                size: 0,
                mtime_ms: mtime_ms(&link),
                readonly: false,
                resolved_path,
            },
        };
    }
    FsStatResult {
        exists: true,
        kind: kind_of(false, &link).into(),
        size: link.len(),
        mtime_ms: mtime_ms(&link),
        readonly: link.permissions().readonly(),
        resolved_path,
    }
}

/// One child of a listed directory.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FsDirEntry {
    pub name: String,
    /// `dir`, `file`, `symlink`, or `other`.
    pub kind: String,
    pub size: u64,
    pub mtime_ms: u64,
}

/// What `fs.list` reports: immediate children, directories first.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FsListResult {
    pub path: String,
    pub entries: Vec<FsDirEntry>,
    /// There were more matching children than were returned.
    pub truncated: bool,
}

pub fn list_dir(path: &Path, max_entries: usize, include_hidden: bool) -> Result<FsListResult, RpcError> {
    let cap = max_entries.clamp(1, MAX_LIST_ENTRIES);
    let read = std::fs::read_dir(path).map_err(|e| io_err(path, e))?;
    let mut entries = Vec::new();
    let mut total = 0usize;
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !include_hidden && name.starts_with('.') {
            continue;
        }
        total += 1;
        if entries.len() >= cap {
            continue;
        }
        let Ok(md) = entry.metadata() else { continue };
        entries.push(FsDirEntry {
            name,
            kind: kind_of(md.is_symlink(), &md).into(),
            size: md.len(),
            mtime_ms: mtime_ms(&md),
        });
    }
    entries.sort_by(|a, b| (b.kind == "dir").cmp(&(a.kind == "dir")).then_with(|| a.name.cmp(&b.name)));
    let truncated = total > entries.len();
    Ok(FsListResult { path: path.display().to_string(), entries, truncated })
}

/// What `fs.read_bytes` reports: raw file bytes, base64.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FsReadBytesResult {
    pub path: String,
    /// The bytes read, standard base64.
    pub data: String,
    pub bytes: usize,
    /// The whole file's size, so a caller can page with `offset`.
    pub total_size: u64,
    /// There is more after `offset + bytes`.
    pub truncated: bool,
}

pub fn read_bytes(path: &Path, offset: u64, max_bytes: usize) -> Result<FsReadBytesResult, RpcError> {
    use std::io::{Read, Seek, SeekFrom};
    let cap = max_bytes.clamp(1, MAX_READ_BYTES);
    // A pipe or device could block forever or never end: regular files only.
    let md = std::fs::metadata(path).map_err(|e| io_err(path, e))?;
    if !md.is_file() {
        return Err(RpcError::invalid_params(format!("{} is not a regular file", path.display())));
    }
    let total_size = md.len();
    let mut file = std::fs::File::open(path).map_err(|e| io_err(path, e))?;
    file.seek(SeekFrom::Start(offset.min(total_size))).map_err(|e| io_err(path, e))?;
    let mut bytes = Vec::with_capacity(cap.min(64 << 10));
    (&mut file).take(cap as u64).read_to_end(&mut bytes).map_err(|e| io_err(path, e))?;
    let read_end = offset.min(total_size) + bytes.len() as u64;
    let truncated = read_end < total_size;
    Ok(FsReadBytesResult {
        path: path.display().to_string(),
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        bytes: bytes.len(),
        total_size,
        truncated,
    })
}

/// `fs.write_bytes`: decode, place, and (optionally) permission one file.
/// Returns the resolved path and the byte count.
pub fn write_bytes(
    path: &Path,
    data: &str,
    create_dirs: bool,
    atomic: bool,
    mode: Option<u32>,
) -> Result<(String, usize), RpcError> {
    // Bound the payload before decoding it.
    if data.len() / 4 * 3 > MAX_WRITE_BYTES + 3 {
        return Err(RpcError::invalid_params(format!("at most {} MB per write", MAX_WRITE_BYTES >> 20)));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map_err(|_| RpcError::invalid_params("data is not base64"))?;
    if bytes.len() > MAX_WRITE_BYTES {
        return Err(RpcError::invalid_params(format!("at most {} MB per write", MAX_WRITE_BYTES >> 20)));
    }
    if create_dirs && let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
    }
    if atomic {
        swap_in(path, &bytes)?;
    } else {
        std::fs::write(path, &bytes).map_err(|e| io_err(path, e))?;
    }
    crate::platform::fs_watch::apply_mode(path, mode).map_err(|e| io_err(path, e))?;
    Ok((path.display().to_string(), bytes.len()))
}

/// Writes beside the file and renames it in: a reader sees old or new, never
/// half. Through a symlink to its target, like `file.write`; an existing file
/// keeps its mode.
fn swap_in(path: &Path, bytes: &[u8]) -> Result<(), RpcError> {
    let mut target = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::read_link(&target) {
            Ok(to) => target = target.parent().map_or(to.clone(), |dir| dir.join(&to)),
            Err(_) => break,
        }
    }
    let dir = target.parent().ok_or_else(|| RpcError::invalid_params("a file, not a folder"))?;
    std::fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{}.{}.tmp", name, crate::platform::random_hex()));
    let mode = std::fs::metadata(&target).ok().map(|m| m.permissions());
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    crate::platform::fs_watch::set_new_file_mode(&mut opts, mode.is_some());
    let done = opts
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, bytes))
        .and_then(|()| mode.map_or(Ok(()), |m| std::fs::set_permissions(&tmp, m)))
        .and_then(|()| std::fs::rename(&tmp, &target));
    if let Err(e) = done {
        let _ = std::fs::remove_file(&tmp);
        return Err(io_err(&target, e));
    }
    Ok(())
}

/// What `fs.watch_next` reports: one long-poll batch.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FsWatchResult {
    /// The canonical root this batch belongs to.
    pub root: String,
    /// Absolute paths created, changed, or removed since the last drain.
    pub paths: Vec<String>,
    /// The wait ran out with nothing to report.
    pub timed_out: bool,
}

/// One watched root: the change paths buffered since the last drain, and the
/// wake-up for whoever is parked on it. `crate::platform::fs_watch` feeds it.
pub(crate) struct WatchRoot {
    pub(crate) pending: Mutex<Vec<String>>,
    pub(crate) notify: tokio::sync::Notify,
    pub(crate) waiters: AtomicUsize,
    pub(crate) last_waiter_ms: AtomicU64,
    pub(crate) dead: AtomicBool,
}

impl WatchRoot {
    pub(crate) fn push(&self, path: String) {
        {
            let mut q = self.pending.lock().unwrap_or_else(|p| p.into_inner());
            if q.len() >= WATCH_MAX_PENDING || q.iter().any(|p| p == &path) {
                return;
            }
            q.push(path);
        }
        self.notify.notify_waiters();
    }

    pub(crate) fn drain(&self) -> Vec<String> {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// No waiter has held this root for a while: its watcher thread may stop.
    pub(crate) fn should_exit(&self) -> bool {
        self.waiters.load(Ordering::Relaxed) == 0
            && crate::runtime::now_ms().saturating_sub(self.last_waiter_ms.load(Ordering::Relaxed))
                > WATCH_IDLE_RECLAIM_MS
    }

    fn is_idle(&self, now: u64) -> bool {
        self.waiters.load(Ordering::Relaxed) == 0
            && now.saturating_sub(self.last_waiter_ms.load(Ordering::Relaxed)) > WATCH_IDLE_RECLAIM_MS
    }
}

/// The watcher threads: one per root, started on first use, gone 30 s after
/// their last waiter leaves.
struct WaiterGuard(Arc<WatchRoot>);

impl WaiterGuard {
    fn new(wr: &Arc<WatchRoot>) -> Self {
        wr.waiters.fetch_add(1, Ordering::Relaxed);
        wr.last_waiter_ms.store(crate::runtime::now_ms(), Ordering::Relaxed);
        Self(wr.clone())
    }
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        self.0.waiters.fetch_sub(1, Ordering::Relaxed);
        self.0.last_waiter_ms.store(crate::runtime::now_ms(), Ordering::Relaxed);
    }
}

struct WatchRegistry {
    roots: Mutex<HashMap<PathBuf, Arc<WatchRoot>>>,
}

static REGISTRY: OnceLock<WatchRegistry> = OnceLock::new();

fn registry() -> &'static WatchRegistry {
    REGISTRY.get_or_init(|| WatchRegistry { roots: Mutex::new(HashMap::new()) })
}

impl WatchRegistry {
    fn get_or_start(&self, root: PathBuf) -> Result<Arc<WatchRoot>, RpcError> {
        let mut roots = self.roots.lock().unwrap_or_else(|p| p.into_inner());
        let now = crate::runtime::now_ms();
        roots.retain(|_, wr| !wr.dead.load(Ordering::Relaxed));
        if let Some(wr) = roots.get(&root) {
            wr.last_waiter_ms.store(now, Ordering::Relaxed);
            return Ok(wr.clone());
        }
        if roots.len() >= WATCH_MAX_ROOTS {
            roots.retain(|_, wr| !wr.is_idle(now));
            if roots.len() >= WATCH_MAX_ROOTS {
                return Err(RpcError::new(
                    "too_many_watchers",
                    format!("at most {WATCH_MAX_ROOTS} watched roots"),
                    "let idle watchers lapse, or watch fewer roots",
                ));
            }
        }
        let wr = Arc::new(WatchRoot {
            pending: Mutex::new(Vec::new()),
            notify: tokio::sync::Notify::new(),
            waiters: AtomicUsize::new(0),
            last_waiter_ms: AtomicU64::new(now),
            dead: AtomicBool::new(false),
        });
        let label = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        std::thread::Builder::new()
            .name(format!("fs-watch {label}"))
            .spawn({
                let root = root.clone();
                let wr = wr.clone();
                move || watcher_thread(root, wr)
            })
            .map_err(|e| RpcError::internal(format!("cannot start folder watcher: {e}")))?;
        roots.insert(root, wr.clone());
        Ok(wr)
    }

    fn remove(&self, root: &Path) {
        self.roots.lock().unwrap_or_else(|p| p.into_inner()).remove(root);
    }
}

fn watcher_thread(root: PathBuf, wr: Arc<WatchRoot>) {
    crate::platform::fs_watch::watch_root_thread(&root, &wr);
    wr.dead.store(true, Ordering::Relaxed);
    wr.notify.notify_waiters();
    registry().remove(&root);
}

/// `fs.watch_next`: one long-poll. Paths buffered since the last drain come
/// back at once; otherwise this sleeps on the root's wake-up until
/// `timeout_ms` (25 s by default, `50..=60000`), coalescing each editor burst
/// for 150 ms before draining.
pub async fn watch_next(path: &Path, timeout_ms: Option<u64>) -> Result<FsWatchResult, RpcError> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|_| RpcError::new("not_found", format!("no folder {}", path.display()), "watch folders that exist"))?;
    let canonical = herdr_proto::paths::strip_windows_verbatim_prefix(&canonical);
    if !canonical.is_dir() {
        return Err(RpcError::new(
            "not_found",
            format!("{} is not a folder", canonical.display()),
            "watch folders, not files",
        ));
    }
    let timeout = timeout_ms.unwrap_or(WATCH_DEFAULT_TIMEOUT_MS).clamp(WATCH_MIN_TIMEOUT_MS, WATCH_MAX_TIMEOUT_MS);
    let wr = registry().get_or_start(canonical.clone())?;
    let _guard = WaiterGuard::new(&wr);
    let root = canonical.display().to_string();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout);
    loop {
        let paths = wr.drain();
        if !paths.is_empty() {
            return Ok(FsWatchResult { root, paths, timed_out: false });
        }
        // Arm the wake-up before re-checking, so a push that lands in between
        // is never slept through.
        let mut notified = std::pin::pin!(wr.notify.notified());
        notified.as_mut().enable();
        let paths = wr.drain();
        if !paths.is_empty() {
            return Ok(FsWatchResult { root, paths, timed_out: false });
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(FsWatchResult { root, paths: Vec::new(), timed_out: true });
        }
        tokio::select! {
            () = &mut notified => {
                let batch_end = tokio::time::Instant::now() + Duration::from_millis(WATCH_BATCH_MS);
                loop {
                    tokio::select! {
                        () = wr.notify.notified() => {}
                        () = tokio::time::sleep_until(batch_end) => break,
                    }
                }
            }
            () = tokio::time::sleep_until(deadline) => {
                let paths = wr.drain();
                let timed_out = paths.is_empty();
                return Ok(FsWatchResult { root, paths, timed_out });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = crate::test_tmp().join(format!("h2fs-{}-{tag}", crate::platform::random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolve_expands_home_and_joins_cwd() {
        let raw = resolve_fs_path("~/notes/x.txt", None, true);
        if let Some(home) = crate::pty_transcript::user_home_dir() {
            assert_eq!(raw, home.join("notes/x.txt"));
        }
        let rel = resolve_fs_path("f.txt", Some("sub/dir"), false);
        let expected = Path::new(&crate::exec::folder(Some("sub/dir"), false)).join("f.txt");
        assert_eq!(rel, expected);
    }

    #[test]
    fn stat_reports_file_dir_missing_and_broken_symlinks() {
        let dir = scratch("stat");
        let file = dir.join("a.txt");
        std::fs::write(&file, b"hello").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();

        let st = stat_path(&file);
        assert!(st.exists && st.kind == "file" && st.size == 5 && !st.readonly);

        let st = stat_path(&dir.join("sub"));
        assert!(st.exists && st.kind == "dir");

        let st = stat_path(&dir.join("nope"));
        assert!(!st.exists && st.kind == "missing" && st.size == 0 && st.mtime_ms == 0);

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&file, dir.join("good")).unwrap();
            symlink(dir.join("gone"), dir.join("broken")).unwrap();
            let st = stat_path(&dir.join("good"));
            assert!(st.exists && st.kind == "symlink" && st.size == 5, "follows to its target");
            let st = stat_path(&dir.join("broken"));
            assert!(!st.exists && st.kind == "symlink", "broken links read as not-there");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn list_sorts_dirs_first_and_honors_hidden_and_cap() {
        let dir = scratch("list");
        std::fs::write(dir.join(".hidden"), b"x").unwrap();
        std::fs::write(dir.join("zeta.txt"), b"hello").unwrap();
        std::fs::write(dir.join("alpha.txt"), b"hi").unwrap();
        std::fs::create_dir(dir.join("beta_dir")).unwrap();

        let r = list_dir(&dir, DEFAULT_LIST_ENTRIES, false).unwrap();
        assert!(!r.truncated);
        assert_eq!(
            r.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["beta_dir", "alpha.txt", "zeta.txt"]
        );
        assert_eq!(r.entries[0].kind, "dir");
        assert_eq!(r.entries[1].size, 2, "alpha.txt is 2 bytes");

        let r = list_dir(&dir, DEFAULT_LIST_ENTRIES, true).unwrap();
        assert_eq!(r.entries.len(), 4, "hidden included");
        assert!(r.entries.iter().any(|e| e.name == ".hidden"));

        let r = list_dir(&dir, 2, true).unwrap();
        assert!(r.truncated);
        assert_eq!(r.entries.len(), 2, "dirs first even under the cap");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn read_bytes_reads_from_offset_and_flags_truncation() {
        let dir = scratch("read");
        let file = dir.join("bin.dat");
        let payload: Vec<u8> = (0..100u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &payload).unwrap();

        let r = read_bytes(&file, 0, DEFAULT_READ_BYTES).unwrap();
        assert_eq!(r.bytes, 100);
        assert!(!r.truncated);
        assert_eq!(r.total_size, 100);
        let decoded = base64::engine::general_purpose::STANDARD.decode(&r.data).unwrap();
        assert_eq!(decoded, payload);

        let r = read_bytes(&file, 95, 5).unwrap();
        assert_eq!(r.bytes, 5);
        assert!(!r.truncated, "read to the end");
        let decoded = base64::engine::general_purpose::STANDARD.decode(&r.data).unwrap();
        assert_eq!(decoded, payload[95..]);

        let r = read_bytes(&file, 50, 10).unwrap();
        assert!(r.truncated);
        assert_eq!(r.total_size, 100, "paging hint stays");

        let err = read_bytes(&dir, 0, DEFAULT_READ_BYTES).unwrap_err();
        assert_eq!(err.kind, "invalid_params", "directories are not regular files");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn write_bytes_roundtrips_binary_and_overwrites_atomically() {
        let dir = scratch("write");
        let file = dir.join("nested").join("bin.dat");
        let payload = vec![0u8, 255, 7, 0, 128, 42];
        let data = base64::engine::general_purpose::STANDARD.encode(&payload);

        let (path, n) = write_bytes(&file, &data, true, true, Some(0o600)).unwrap();
        assert_eq!(n, payload.len());
        assert!(path.ends_with("bin.dat"));
        assert_eq!(std::fs::read(&file).unwrap(), payload);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }

        // Atomic overwrite swaps the whole content, keeping the mode.
        let second = base64::engine::general_purpose::STANDARD.encode(b"replacement");
        let (_, n) = write_bytes(&file, &second, false, true, None).unwrap();
        assert_eq!(n, 11);
        assert_eq!(std::fs::read(&file).unwrap(), b"replacement");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "mode carried over");
        }

        let r = read_bytes(&file, 0, DEFAULT_READ_BYTES).unwrap();
        let decoded = base64::engine::general_purpose::STANDARD.decode(&r.data).unwrap();
        assert_eq!(decoded, b"replacement");

        let err = write_bytes(&file, "not base64!", false, false, None).unwrap_err();
        assert_eq!(err.kind, "invalid_params");
        let big = base64::engine::general_purpose::STANDARD.encode(vec![0u8; MAX_WRITE_BYTES + 4096]);
        let err = write_bytes(&file, &big, false, false, None).unwrap_err();
        assert_eq!(err.kind, "invalid_params", "payloads over the cap are refused");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn watch_next_reports_a_new_file_and_times_out_when_idle() {
        let dir = scratch("watch");
        let wait = tokio::spawn({
            let dir = dir.clone();
            async move { watch_next(&dir, Some(2000)).await }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        std::fs::write(dir.join("new.txt"), b"hi").unwrap();
        std::fs::write(dir.join("new.txt"), b"updated").unwrap();

        let r = wait.await.unwrap().unwrap();
        assert!(!r.timed_out);
        assert!(r.paths.iter().any(|p| p.ends_with("new.txt")), "paths: {:?}", r.paths);
        assert_eq!(r.root, std::fs::canonicalize(&dir).unwrap().display().to_string());

        // A fresh, quiet root: the long-poll runs out and says so.
        let quiet = scratch("watch-idle");
        let r = watch_next(&quiet, Some(120)).await.unwrap();
        assert!(r.timed_out && r.paths.is_empty());
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&quiet).ok();
    }
}
