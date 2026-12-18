//! What the Wayland compositor offers, probed straight over the wire protocol:
//! no compositor libraries, one short bounded connection, cached per socket.
//!
//! Used by Codex CLI PTY env quirks: on compositors without a clipboard
//! data-control protocol (`zwlr_data_control_manager_v1` or
//! `ext_data_control_manager_v1`), a program holding both `DISPLAY` (XWayland)
//! and `WAYLAND_DISPLAY` copies through X11 into a selection a native Wayland
//! client never receives, and never falls back to OSC 52. Dropping `DISPLAY`
//! makes such programs use OSC 52, which the terminal reports upstream.

#[cfg(target_os = "linux")]
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::os::unix::io::FromRawFd;
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

/// Compositors advertising either protocol give programs Wayland clipboard access.
#[cfg(target_os = "linux")]
const WLR_DATA_CONTROL: &str = "zwlr_data_control_manager_v1";
#[cfg(target_os = "linux")]
const EXT_DATA_CONTROL: &str = "ext_data_control_manager_v1";

/// Objects this client assigns in its two opening requests.
#[cfg(target_os = "linux")]
const DISPLAY_OBJECT: u32 = 1;
#[cfg(target_os = "linux")]
const REGISTRY_OBJECT: u32 = 2;
#[cfg(target_os = "linux")]
const SYNC_CALLBACK_OBJECT: u32 = 3;

/// Bounded so a hung compositor cannot delay a PTY spawn for long.
#[cfg(target_os = "linux")]
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(200);

/// Whether the compositor behind `WAYLAND_DISPLAY` advertises a clipboard
/// data-control protocol. `Some(false)` means the compositor answered and
/// advertises neither, so programs wanting the clipboard must reach it another
/// way (OSC 52). `None` means not Linux, no Wayland display, or the probe
/// could not complete.
pub(crate) fn wayland_has_data_control() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        let display = std::env::var("WAYLAND_DISPLAY").ok().filter(|v| !v.trim().is_empty())?;
        let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
        let path = resolve_socket_path(&display, &runtime_dir)?;
        let cache = WAYLAND_DATA_CONTROL_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
        if let Some(known) =
            cache.lock().unwrap_or_else(|p| p.into_inner()).get(&(runtime_dir.clone(), display.clone()))
        {
            return *known;
        }
        let result = probe_socket(&path, PROBE_TIMEOUT);
        if let Some(advertised) = result {
            cache.lock().unwrap_or_else(|p| p.into_inner()).insert((runtime_dir, display), Some(advertised));
        }
        result
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// The two opening requests: `wl_display.get_registry` (new id 2) and
/// `wl_display.sync` (new id 3), as raw wire bytes.
#[cfg(target_os = "linux")]
fn registry_requests() -> [u8; 24] {
    let mut out = [0u8; 24];
    out[0..4].copy_from_slice(&DISPLAY_OBJECT.to_le_bytes());
    out[4..8].copy_from_slice(&((12u32 << 16) | 1u32).to_le_bytes());
    out[8..12].copy_from_slice(&REGISTRY_OBJECT.to_le_bytes());
    out[12..16].copy_from_slice(&DISPLAY_OBJECT.to_le_bytes());
    out[16..20].copy_from_slice(&(12u32 << 16).to_le_bytes());
    out[20..24].copy_from_slice(&SYNC_CALLBACK_OBJECT.to_le_bytes());
    out
}

/// `WAYLAND_DISPLAY` is an absolute socket path, or a name relative to
/// `$XDG_RUNTIME_DIR`. Without either, there is nothing to probe.
#[cfg(target_os = "linux")]
fn resolve_socket_path(display: &str, runtime_dir: &str) -> Option<PathBuf> {
    let display = display.trim();
    if display.is_empty() {
        return None;
    }
    let path = PathBuf::from(display);
    if path.is_absolute() {
        return Some(path);
    }
    let runtime_dir = runtime_dir.trim();
    (!runtime_dir.is_empty()).then(|| PathBuf::from(runtime_dir).join(display))
}

/// One read pass over compositor events: the interfaces advertised so far,
/// how many bytes belong to complete messages, and whether our sync fired.
#[cfg(target_os = "linux")]
struct RegistryScan {
    interfaces: Vec<String>,
    consumed: usize,
    sync_done: bool,
}

/// Pure: parses complete Wayland messages at the start of `buf`, keeping
/// `wl_registry::global` interface names. A partial trailing message is left
/// for the next read; malformed headers stop the scan.
#[cfg(target_os = "linux")]
fn scan_registry_events(buf: &[u8]) -> RegistryScan {
    let mut scan = RegistryScan { interfaces: Vec::new(), consumed: 0, sync_done: false };
    while scan.consumed + 8 <= buf.len() {
        let bytes = &buf[scan.consumed..];
        let object = u32::from_le_bytes(bytes[0..4].try_into().expect("sliced 4 bytes"));
        let size_opcode = u32::from_le_bytes(bytes[4..8].try_into().expect("sliced 4 bytes"));
        let size = (size_opcode >> 16) as usize;
        let opcode = (size_opcode & 0xffff) as u16;
        if size < 8 || scan.consumed + size > buf.len() {
            break;
        }
        let body = &bytes[8..size];
        match (object, opcode) {
            // wl_registry.global: name (u32), interface (string), version (u32).
            (REGISTRY_OBJECT, 0) => {
                if let Some(name) = wire_string(body, 4) {
                    scan.interfaces.push(name);
                }
            }
            // wl_callback.done.
            (SYNC_CALLBACK_OBJECT, 0) => scan.sync_done = true,
            _ => {}
        }
        scan.consumed += size;
    }
    scan
}

/// A Wayland wire string at `at`: a u32 length (including its trailing NUL)
/// followed by that many bytes, padded to a 4-byte boundary after it.
#[cfg(target_os = "linux")]
fn wire_string(body: &[u8], at: usize) -> Option<String> {
    let len = u32::from_le_bytes(body.get(at..at + 4)?.try_into().ok()?) as usize;
    let bytes = body.get(at + 4..at + 4 + len)?;
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == 0 {
        end -= 1;
    }
    std::str::from_utf8(&bytes[..end]).ok().map(str::to_owned)
}

/// Connects (bounded), asks for the registry and a sync, and reads until the
/// sync's callback fires: `Some` only when the exchange completed in time.
#[cfg(target_os = "linux")]
fn probe_socket(path: &std::path::Path, timeout: std::time::Duration) -> Option<bool> {
    use std::io::{ErrorKind, Read, Write};

    let deadline = std::time::Instant::now() + timeout;
    let mut stream = connect_bounded(path, timeout)?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.write_all(&registry_requests()).ok()?;
    let mut buf = Vec::with_capacity(4096);
    loop {
        if std::time::Instant::now() >= deadline {
            return None;
        }
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return None,
            Err(_) => return None,
        }
        let scan = scan_registry_events(&buf);
        if scan.sync_done {
            return Some(scan.interfaces.iter().any(|name| name == WLR_DATA_CONTROL || name == EXT_DATA_CONTROL));
        }
    }
}

/// A blocking `UnixStream` connected to `path` within `timeout`: a nonblocking
/// connect held to a `poll` deadline, then back to blocking. A hung compositor
/// costs the timeout, not the spawn.
#[cfg(target_os = "linux")]
fn connect_bounded(path: &std::path::Path, timeout: std::time::Duration) -> Option<UnixStream> {
    // A filesystem socket path must fit `sockaddr_un::sun_path` with its trailing NUL.
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.is_empty() || raw.len() >= 108 || raw.contains(&0) {
        return None;
    }
    // SAFETY: plain fd creation, a Unix-domain connect and fd flags; nothing
    // here retains pointers beyond the call, and every failure path closes.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return None;
    }
    let close = |at: libc::c_int| unsafe { libc::close(at) };
    let mut addr = libc::sockaddr_un { sun_family: libc::AF_UNIX as libc::sa_family_t, sun_path: [0; 108] };
    // SAFETY: `raw` is shorter than sun_path and lives beside it for the copy.
    unsafe {
        std::ptr::copy_nonoverlapping(raw.as_ptr() as *const libc::c_char, addr.sun_path.as_mut_ptr(), raw.len())
    };
    // SAFETY: `addr` is a fully initialized AF_UNIX address used only for this connect.
    let connected = unsafe {
        libc::connect(
            fd,
            &addr as *const libc::sockaddr_un as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
        )
    };
    if connected != 0 {
        // Nonblocking Unix connects fail fast (refused) or stay pending (busy server).
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINPROGRESS) {
            close(fd);
            return None;
        }
        let mut poll = [libc::pollfd { fd, events: libc::POLLOUT, revents: 0 }];
        let mut error: libc::c_int = 0;
        let mut error_len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: one valid pollfd; getsockopt writes one c_int into `error`.
        let connected_in_time = unsafe {
            libc::poll(poll.as_mut_ptr(), 1, timeout.as_millis() as libc::c_int) == 1
                && libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_ERROR,
                    &mut error as *mut libc::c_int as *mut libc::c_void,
                    &mut error_len,
                ) == 0
                && error == 0
        };
        if !connected_in_time {
            close(fd);
            return None;
        }
    }
    // SAFETY: clearing O_NONBLOCK on a connected fd we own exclusively.
    unsafe { libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) & !libc::O_NONBLOCK) };
    // SAFETY: `fd` is a connected socket this function owns and hands over once.
    Some(unsafe { UnixStream::from_raw_fd(fd) })
}

/// Probe answers cached per `(XDG_RUNTIME_DIR, WAYLAND_DISPLAY)` socket, so a
/// compositor behind another socket is never seen through a stale entry.
/// Failed probes (`None`) stay uncached and retry on the next spawn.
#[cfg(target_os = "linux")]
type ProbeCache = HashMap<(String, String), Option<bool>>;

#[cfg(target_os = "linux")]
static WAYLAND_DATA_CONTROL_CACHE: std::sync::OnceLock<std::sync::Mutex<ProbeCache>> = std::sync::OnceLock::new();

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    /// A `wl_registry.global` event on wire.
    fn global_event(object: u32, name: u32, interface: &str, version: u32) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&name.to_le_bytes());
        let text = format!("{interface}\0");
        // The length covers the string and its NUL; padding trails it uncounted.
        let padded = text.len().div_ceil(4) * 4;
        body.extend_from_slice(&(text.len() as u32).to_le_bytes());
        body.extend_from_slice(text.as_bytes());
        body.extend(std::iter::repeat_n(0u8, padded - text.len()));
        body.extend_from_slice(&version.to_le_bytes());
        let mut message = Vec::new();
        message.extend_from_slice(&object.to_le_bytes());
        message.extend_from_slice(&(((8 + body.len()) as u32) << 16).to_le_bytes());
        message.extend_from_slice(&body);
        message
    }

    /// A `wl_callback.done` event on wire.
    fn done_event(object: u32, serial: u32) -> Vec<u8> {
        let mut message = Vec::new();
        message.extend_from_slice(&object.to_le_bytes());
        message.extend_from_slice(&(12u32 << 16).to_le_bytes());
        message.extend_from_slice(&serial.to_le_bytes());
        message
    }

    #[test]
    fn registry_requests_use_the_wire_layout() {
        // Little-endian: opcode in the low half of the size/opcode word, size in the high half.
        let requests = registry_requests();
        assert_eq!(&requests[0..8], &[1, 0, 0, 0, 1, 0, 12, 0], "wl_display.get_registry");
        assert_eq!(&requests[8..12], &[2, 0, 0, 0], "new id 2: the registry");
        assert_eq!(&requests[12..20], &[1, 0, 0, 0, 0, 0, 12, 0], "wl_display.sync");
        assert_eq!(&requests[20..24], &[3, 0, 0, 0], "new id 3: the callback");
    }

    #[test]
    fn scan_reads_globals_and_stops_at_the_sync() {
        let mut buf = Vec::new();
        buf.extend(global_event(REGISTRY_OBJECT, 1, "wl_compositor", 5));
        buf.extend(global_event(REGISTRY_OBJECT, 2, WLR_DATA_CONTROL, 1));
        buf.extend(done_event(SYNC_CALLBACK_OBJECT, 7));
        let scan = scan_registry_events(&buf);
        assert_eq!(scan.interfaces, ["wl_compositor".to_owned(), WLR_DATA_CONTROL.to_owned()]);
        assert_eq!(scan.consumed, buf.len());
        assert!(scan.sync_done);
    }

    #[test]
    fn scan_skips_foreign_objects_and_keeps_partial_tails() {
        let mut buf = Vec::new();
        buf.extend(global_event(REGISTRY_OBJECT, 1, EXT_DATA_CONTROL, 2));
        buf.extend(global_event(REGISTRY_OBJECT, 9, "wl_output", 4));
        buf.extend(done_event(DISPLAY_OBJECT, 0)); // an event on wl_display, not our sync
        // A global whose interface string is cut in half.
        let mut whole = global_event(REGISTRY_OBJECT, 3, "wl_data_offer", 1);
        let split = whole.len() - 6;
        buf.extend(whole.drain(..split));
        let scan = scan_registry_events(&buf);
        assert_eq!(scan.interfaces, [EXT_DATA_CONTROL.to_owned(), "wl_output".to_owned()]);
        assert_eq!(scan.consumed, buf.len() - split);
        assert!(!scan.sync_done);
        buf.extend(whole);
        buf.extend(done_event(SYNC_CALLBACK_OBJECT, 1));
        let scan = scan_registry_events(&buf);
        assert_eq!(scan.interfaces, [EXT_DATA_CONTROL.to_owned(), "wl_output".to_owned(), "wl_data_offer".to_owned()]);
        assert!(scan.sync_done);
    }

    #[test]
    fn scan_stops_at_malformed_headers() {
        let mut buf = Vec::new();
        buf.extend(global_event(REGISTRY_OBJECT, 1, "wl_seat", 1));
        buf.extend_from_slice(&[5, 0, 0, 0, 4, 0, 0, 0]); // size 4 < the 8-byte header
        buf.extend(done_event(SYNC_CALLBACK_OBJECT, 1));
        let scan = scan_registry_events(&buf);
        assert_eq!(scan.interfaces, ["wl_seat".to_owned()]);
        assert_eq!(scan.consumed, buf.len() - 20);
        assert!(!scan.sync_done);
    }

    #[test]
    fn socket_path_resolution() {
        assert_eq!(resolve_socket_path("wayland-0", "/run/user/1000"), Some(PathBuf::from("/run/user/1000/wayland-0")));
        assert_eq!(resolve_socket_path("/abs/wayland-1", "/run/user/1000"), Some(PathBuf::from("/abs/wayland-1")));
        assert_eq!(resolve_socket_path("wayland-0", ""), None);
        assert_eq!(resolve_socket_path("  ", "/run/user/1000"), None);
    }

    /// A minimal in-process compositor: accepts, reads the opening requests,
    /// then advertises `interfaces` and fires the sync callback.
    fn serve(path: &std::path::Path, interfaces: &[&str], delay: Option<std::time::Duration>) {
        let listener = UnixListener::bind(path).expect("bind fake compositor socket");
        let interfaces: Vec<String> = interfaces.iter().map(|name| name.to_string()).collect();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept probe");
            let mut requests = [0u8; 24];
            let _ = stream.read_exact(&mut requests);
            if let Some(delay) = delay {
                std::thread::sleep(delay);
            }
            let mut out = Vec::new();
            for (i, name) in interfaces.iter().enumerate() {
                out.extend(global_event(REGISTRY_OBJECT, (i + 1) as u32, name, 1));
            }
            out.extend(done_event(SYNC_CALLBACK_OBJECT, 1));
            let _ = stream.write_all(&out);
        });
    }

    fn temp_socket(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("h2-wl-probe-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp socket dir");
        dir.join("wayland-test")
    }

    #[test]
    fn probe_reports_data_control_presence_and_absence() {
        let path = temp_socket("yes");
        serve(&path, &["wl_compositor", WLR_DATA_CONTROL], None);
        assert_eq!(probe_socket(&path, std::time::Duration::from_millis(500)), Some(true));

        let path = temp_socket("no");
        serve(&path, &["wl_compositor", "wl_seat", "wl_data_device_manager"], None);
        assert_eq!(probe_socket(&path, std::time::Duration::from_millis(500)), Some(false));
    }

    #[test]
    fn probe_fails_closed_when_the_compositor_never_answers() {
        let path = temp_socket("hang");
        serve(&path, &[WLR_DATA_CONTROL], Some(std::time::Duration::from_millis(400)));
        assert_eq!(probe_socket(&path, std::time::Duration::from_millis(200)), None);
    }
}
