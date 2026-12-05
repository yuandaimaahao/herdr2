//! Remote file access for mods (`on: <machine>`): the core's pure channel-FS
//! (`fs.read_bytes`, `fs.write_bytes`, `fs.watch_next`) over the live core's
//! multiplexed connection — bytes travel, paths are never translated between
//! operating systems. Cores without those methods fall back to the legacy
//! shell pipeline; missing files answer `Ok(None)`, never an error.

use crate::hc::{Core, error_kind};
use base64::Engine as _;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// A text file on another machine, decoded as UTF-8 (lossy for stray bytes).
pub fn read_remote(machine: &str, path: &str) -> Result<Option<String>, String> {
    read_remote_via(crate::mods::live_core(), machine, path)
}

pub(crate) fn read_remote_via(
    core: Option<Arc<Core>>,
    machine: &str,
    path: &str,
) -> Result<Option<String>, String> {
    match read_bytes_via(core, machine, path, None)? {
        None => Ok(None),
        Some((bytes, truncated)) => {
            if truncated || bytes.len() as u64 > crate::mod_files::LIMIT {
                return Err("Text file exceeds 1 MiB".into());
            }
            Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
        }
    }
}

/// Bounded preview read of a text file on another machine.
pub fn read_remote_preview(machine: &str, path: &str, max_bytes: u64) -> Result<Option<String>, String> {
    read_remote_preview_via(crate::mods::live_core(), machine, path, max_bytes)
}

pub(crate) fn read_remote_preview_via(
    core: Option<Arc<Core>>,
    machine: &str,
    path: &str,
    max_bytes: u64,
) -> Result<Option<String>, String> {
    let cap = max_bytes.clamp(1, crate::mod_files::LIMIT);
    match read_bytes_via(core, machine, path, Some(cap))? {
        None => Ok(None),
        Some((bytes, _truncated)) => Ok(Some(crate::mod_files::decode_preview_bytes(&bytes, cap as usize))),
    }
}

/// Raw bytes on another machine (images and other binaries, untouched).
pub fn read_remote_bytes(machine: &str, path: &str, limit: u64) -> Result<Option<Vec<u8>>, String> {
    read_remote_bytes_via(crate::mods::live_core(), machine, path, limit)
}

pub(crate) fn read_remote_bytes_via(
    core: Option<Arc<Core>>,
    machine: &str,
    path: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, String> {
    match read_bytes_via(core, machine, path, Some(limit))? {
        None => Ok(None),
        Some((bytes, truncated)) => {
            if truncated || bytes.len() as u64 > limit {
                return Err(format!("File exceeds {limit} bytes"));
            }
            Ok(Some(bytes))
        }
    }
}

/// One channel-FS read: `(bytes, truncated)` or `None` when the file is not
/// there. `max` reads one byte past the cap so callers can detect oversize.
fn read_bytes_via(
    core: Option<Arc<Core>>,
    machine: &str,
    path: &str,
    max: Option<u64>,
) -> Result<Option<(Vec<u8>, bool)>, String> {
    let Some(core) = core else {
        return legacy_read_raw(machine, path, max).map(|out| out.map(|bytes| (bytes, false)));
    };
    let mut params = json!({ "path": path, "on": machine });
    if let Some(cap) = max {
        params["max_bytes"] = json!(cap.saturating_add(1));
    }
    match core.call("fs.read_bytes", params) {
        Ok(v) => {
            let data = v.get("data").and_then(Value::as_str).ok_or_else(|| "fs.read_bytes returned no data".to_string())?;
            let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
            Ok(Some((bytes, v.get("truncated").and_then(Value::as_bool).unwrap_or(false))))
        }
        Err(e) => match error_kind(&e) {
            Some("not_found") => Ok(None),
            Some("unknown_method") => {
                legacy_read_raw(machine, path, max).map(|out| out.map(|bytes| (bytes, false)))
            }
            _ => Err(format!("cannot read {path} on {machine}: {e}")),
        },
    }
}

/// Writes UTF-8 text atomically on another machine, preserving optimistic
/// concurrency: the save fails when the file changed since it was opened.
pub fn write_remote(machine: &str, path: &str, text: &str, expected: Option<&str>) -> Result<(), String> {
    write_remote_via(crate::mods::live_core(), machine, path, text, expected)
}

pub(crate) fn write_remote_via(
    core: Option<Arc<Core>>,
    machine: &str,
    path: &str,
    text: &str,
    expected: Option<&str>,
) -> Result<(), String> {
    if text.len() as u64 > crate::mod_files::LIMIT {
        return Err("Text file exceeds 1 MiB".into());
    }
    let current = read_remote_via(core.clone(), machine, path)?;
    if current.as_deref() != expected {
        return Err("The file changed while saving. Reload before saving.".into());
    }
    let Some(core) = core else {
        return legacy_write(machine, path, text, expected);
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    match core.call("fs.write_bytes", json!({
        "path": path, "on": machine, "data": encoded, "create_dirs": true, "atomic": true,
    })) {
        Ok(_) => Ok(()),
        Err(e) => match error_kind(&e) {
            Some("unknown_method") => legacy_write(machine, path, text, expected),
            _ => Err(format!("cannot write {path} on {machine}: {e}")),
        },
    }
}

/// Watches a folder on another machine through the core's `fs.watch_next`:
/// each call parks server-side for up to 15 s and answers the changed paths.
/// Cancelling the JS promise stops the polling thread at its next wake-up.
pub async fn watch_remote_folder(machine: String, path: String) -> Result<Vec<String>, String> {
    let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
    /// Flips `alive` off whenever the awaiting future is dropped (cancelled).
    struct Guard(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.store(false, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let _guard = Guard(alive.clone());
    let (tx, rx) = async_channel::bounded::<Result<Vec<String>, String>>(1);
    let poll_alive = alive.clone();
    std::thread::spawn(move || {
        let result = loop {
            if !poll_alive.load(std::sync::atomic::Ordering::Relaxed) {
                break Err("watch cancelled".into());
            }
            let Some(core) = crate::mods::live_core() else {
                break Err("not connected to a core".into());
            };
            match core.call_timeout(
                "fs.watch_next",
                json!({ "path": &path, "on": &machine, "timeout_ms": 15000 }),
                Duration::from_secs(20),
            ) {
                Ok(v) => {
                    let paths: Vec<String> = v
                        .get("paths")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(|p| p.as_str().map(String::from)).collect())
                        .unwrap_or_default();
                    if !paths.is_empty() {
                        break Ok(paths);
                    }
                    // Timed out server-side with nothing changed: keep polling.
                }
                Err(e) => break Err(format!("cannot watch {path} on {machine}: {e}")),
            }
        };
        let _ = tx.send_blocking(result);
    });
    match rx.recv().await {
        Ok(result) => result,
        Err(_) => Err("watch cancelled".into()),
    }
}

// ---- legacy fallback: the shell pipeline, for cores without the channel-FS ----

fn legacy_read_raw(machine: &str, path: &str, max_bytes: Option<u64>) -> Result<Option<Vec<u8>>, String> {
    let posix_res = if let Some(cap) = max_bytes {
        let take = cap.saturating_add(1).to_string();
        let script = if let Some(rest) = path.strip_prefix("~/") {
            let arg = rest.to_owned();
            crate::mods::run_remote(
                machine,
                "sh",
                &[
                    "-c".into(),
                    "p=\"$HOME/$1\"; [ -f \"$p\" ] || exit 3; head -c \"$2\" -- \"$p\"".into(),
                    "read".into(),
                    arg,
                    take,
                ],
                None,
            )
        } else {
            crate::mods::run_remote(
                machine,
                "sh",
                &[
                    "-c".into(),
                    "[ -f \"$1\" ] || exit 3; head -c \"$2\" -- \"$1\"".into(),
                    "read".into(),
                    path.into(),
                    take,
                ],
                None,
            )
        };
        script
    } else if let Some(rest) = path.strip_prefix("~/") {
        crate::mods::run_remote(
            machine,
            "sh",
            &["-c".into(), "cat -- \"$HOME/$1\"".into(), "read".into(), rest.into()],
            None,
        )
    } else {
        crate::mods::run_remote(machine, "cat", &["--".into(), path.into()], None)
    };
    let (code, out, _) = match posix_res {
        Err(e) if e.contains("cannot start") => {
            if let Some(cap) = max_bytes {
                let escaped = path.replace('\'', "''");
                let take = cap.saturating_add(1);
                let script = format!(
                    "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); & {{ param($p,$n) if (-not (Test-Path -LiteralPath $p -PathType Leaf)) {{ exit 3 }}; $fs = [IO.File]::OpenRead($p); try {{ $buf = New-Object byte[] ([Math]::Min([int64]$n, $fs.Length)); $got = $fs.Read($buf, 0, $buf.Length); [Convert]::ToBase64String($buf, 0, $got) }} finally {{ $fs.Dispose() }} }} '{escaped}' {take}"
                );
                let (c, o, _) = crate::mods::run_remote(machine, "powershell", &["-NoProfile".into(), "-Command".into(), script], None)?;
                if c != 0 {
                    return Ok(None);
                }
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(String::from_utf8_lossy(&o).trim())
                    .map_err(|err| err.to_string())?;
                return Ok(Some(decoded));
            }
            crate::mods::run_remote(machine, "cmd", &["/d".into(), "/c".into(), "type".into(), path.replace('/', "\\")], None)?
        }
        r => r?,
    };
    if code != 0 {
        return Ok(None);
    }
    Ok(Some(out))
}

fn write_remote_windows_legacy(machine: &str, path: &str, chunks: &[&str], nonce: &str, expect_exists: bool) -> Result<(), String> {
    let ps_quote = |s: &str| s.replace(['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'], "$&$&");
    let dest = path.replace('/', "\\");
    let b64_path = format!("{dest}.herdr-b64-{nonce}");
    let b64_q = ps_quote(&b64_path);
    let dest_q = ps_quote(&dest);

    for (i, chunk) in chunks.iter().enumerate() {
        let op = if i == 0 {
            "[IO.File]::WriteAllText($b, $c, [System.Text.Encoding]::ASCII)"
        } else {
            "[IO.File]::AppendAllText($b, $c, [System.Text.Encoding]::ASCII)"
        };
        let script = format!("& {{ param($b,$c) {op} }} '{b64_q}' '{chunk}'");
        let (code, _, err) =
            crate::mods::run_remote(machine, "powershell", &["-NoProfile".into(), "-Command".into(), script], None)?;
        if code != 0 {
            let cleanup = format!("Remove-Item -LiteralPath '{b64_q}' -Force -ErrorAction SilentlyContinue");
            let _ = crate::mods::run_remote(machine, "powershell", &["-NoProfile".into(), "-Command".into(), cleanup], None);
            let msg = String::from_utf8_lossy(&err).trim().to_owned();
            return Err(if msg.is_empty() { "Failed to stage remote file".into() } else { msg });
        }
    }

    let check = if expect_exists {
        "if (-not (Test-Path -LiteralPath $d)) { throw 'File no longer exists' }"
    } else {
        "if (Test-Path -LiteralPath $d) { throw 'File already exists' }"
    };
    let finish = format!(
        "& {{ param($d,$b) try {{ {check}; $raw = if (Test-Path -LiteralPath $b) {{ [IO.File]::ReadAllText($b) }} else {{ '' }}; $bytes = if ($raw.Length -gt 0) {{ [Convert]::FromBase64String($raw) }} else {{ [byte[]]@() }}; [IO.File]::WriteAllBytes($d, $bytes) }} finally {{ Remove-Item -LiteralPath $b -Force -ErrorAction SilentlyContinue }} }} '{dest_q}' '{b64_q}'"
    );
    let (code, _, err) =
        crate::mods::run_remote(machine, "powershell", &["-NoProfile".into(), "-Command".into(), finish], None)?;
    if code != 0 {
        let msg = String::from_utf8_lossy(&err).trim().to_owned();
        return Err(if msg.is_empty() { "Failed to write remote file".into() } else { msg });
    }
    Ok(())
}

fn legacy_write(machine: &str, path: &str, text: &str, expected: Option<&str>) -> Result<(), String> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    let chunks: Vec<&str> = if encoded.is_empty() {
        vec![""]
    } else {
        encoded
            .as_bytes()
            .chunks(16_384)
            .map(|c| std::str::from_utf8(c).expect("base64 is ASCII"))
            .collect()
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let nonce = format!("{}-{nanos}", std::process::id());
    let mode = if expected.is_some() { "update" } else { "create" };

    if chunks.len() == 1 {
        let script = r#"
set -e
dest="$1"; nonce="$2"; mode="$3"; data="$4"
target="$dest"
if [ "$mode" = "create" ]; then
  [ ! -e "$dest" ] && [ ! -L "$dest" ] || { echo "File already exists" >&2; exit 2; }
else
  if resolved=$(readlink -f -- "$dest" 2>/dev/null) && [ -n "$resolved" ]; then
    target="$resolved"
  elif [ ! -e "$dest" ]; then
    echo "File no longer exists" >&2; exit 2
  fi
fi
dir=$(dirname -- "$target")
base=$(basename -- "$target")
tmp="$dir/.herdr-write-$base-$nonce"
b64="$dir/.herdr-b64-$base-$nonce"
trap 'rm -f -- "$tmp" "$b64"' EXIT
if [ -e "$target" ]; then
  cp -p -- "$target" "$tmp"
else
  : > "$tmp"
fi
umask 077
printf '%s' "$data" > "$b64"
if [ -s "$b64" ]; then
  (base64 -d "$b64" 2>/dev/null || base64 -D -i "$b64") > "$tmp"
else
  : > "$tmp"
fi
mv -f -- "$tmp" "$target"
"#;
        match crate::mods::run_remote(
            machine,
            "sh",
            &[
                "-c".into(),
                script.into(),
                "write".into(),
                path.into(),
                nonce.clone(),
                mode.into(),
                chunks[0].into(),
            ],
            None,
        ) {
            Ok((0, _, _)) => return Ok(()),
            Ok((_, _, err)) => {
                let msg = String::from_utf8_lossy(&err).trim().to_owned();
                return Err(if msg.is_empty() { "Failed to write remote file".into() } else { msg });
            }
            Err(e) if e.contains("cannot start") => {
                return write_remote_windows_legacy(machine, path, &chunks, &nonce, expected.is_some());
            }
            Err(e) => return Err(e),
        }
    }

    let b64_stage = format!("{path}.herdr-b64-{nonce}");
    for (i, chunk) in chunks.iter().enumerate() {
        let stage_script = if i == 0 {
            "set -e; umask 077; printf '%s' \"$2\" > \"$1\""
        } else {
            "set -e; printf '%s' \"$2\" >> \"$1\""
        };
        match crate::mods::run_remote(
            machine,
            "sh",
            &["-c".into(), stage_script.into(), "stage".into(), b64_stage.clone(), (*chunk).into()],
            None,
        ) {
            Ok((0, _, _)) => {}
            Ok((_, _, err)) => {
                let _ = crate::mods::run_remote(machine, "sh", &["-c".into(), "rm -f -- \"$1\"".into(), "rm".into(), b64_stage], None);
                let msg = String::from_utf8_lossy(&err).trim().to_owned();
                return Err(if msg.is_empty() { "Failed to stage remote file".into() } else { msg });
            }
            Err(e) if i == 0 && e.contains("cannot start") => {
                return write_remote_windows_legacy(machine, path, &chunks, &nonce, expected.is_some());
            }
            Err(e) => {
                let _ = crate::mods::run_remote(machine, "sh", &["-c".into(), "rm -f -- \"$1\"".into(), "rm".into(), b64_stage], None);
                return Err(e);
            }
        }
    }

    let commit_script = r#"
set -e
dest="$1"; b64="$2"; nonce="$3"; mode="$4"
target="$dest"
cleanup() { rm -f -- "$tmp" "$b64"; }
trap cleanup EXIT
if [ "$mode" = "create" ]; then
  [ ! -e "$dest" ] && [ ! -L "$dest" ] || { echo "File already exists" >&2; exit 2; }
else
  if resolved=$(readlink -f -- "$dest" 2>/dev/null) && [ -n "$resolved" ]; then
    target="$resolved"
  elif [ ! -e "$dest" ]; then
    echo "File no longer exists" >&2; exit 2
  fi
fi
dir=$(dirname -- "$target")
base=$(basename -- "$target")
tmp="$dir/.herdr-write-$base-$nonce"
if [ -e "$target" ]; then
  cp -p -- "$target" "$tmp"
else
  : > "$tmp"
fi
if [ -s "$b64" ]; then
  (base64 -d "$b64" 2>/dev/null || base64 -D -i "$b64") > "$tmp"
else
  : > "$tmp"
fi
mv -f -- "$tmp" "$target"
"#;
    let (code, _, err) = crate::mods::run_remote(
        machine,
        "sh",
        &[
            "-c".into(),
            commit_script.into(),
            "write".into(),
            path.into(),
            b64_stage,
            nonce,
            mode.into(),
        ],
        None,
    )?;
    if code != 0 {
        let msg = String::from_utf8_lossy(&err).trim().to_owned();
        return Err(if msg.is_empty() { "Failed to write remote file".into() } else { msg });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hc_mux::testkit::mock_mux_core;

    #[test]
    fn read_remote_reads_text_without_touching_local() {
        let (core, local, wsl) = mock_mux_core();
        wsl.files.lock().unwrap().insert("/home/zzh/notes.md".into(), "héllo wörld\nsecond line".as_bytes().to_vec());
        let text = read_remote_via(Some(core), "ubuntu-wsl", "/home/zzh/notes.md").unwrap().unwrap();
        assert_eq!(text, "héllo wörld\nsecond line");
        assert!(wsl.saw("fs.read_bytes").is_some(), "the named core took the read");
        assert!(local.saw("fs.read_bytes").is_none(), "local must not proxy");
    }

    #[test]
    fn a_missing_file_is_none_not_an_error() {
        let (core, _local, _wsl) = mock_mux_core();
        let none = read_remote_via(Some(core), "ubuntu-wsl", "/home/zzh/gone.md").unwrap();
        assert_eq!(none, None);
    }

    #[test]
    fn binary_png_bytes_survive_intact_with_unicode_paths() {
        let (core, _local, wsl) = mock_mux_core();
        let mut png = vec![0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend(0u8..=255);
        png.push(0xff);
        let path = "/home/zzh/中文/ diagram.png";
        wsl.files.lock().unwrap().insert(path.into(), png.clone());
        let got = read_remote_bytes_via(Some(core.clone()), "ubuntu-wsl", path, 1 << 20).unwrap().unwrap();
        assert_eq!(got, png, "binary bytes must not be UTF-8 mangled");
        let seen = wsl.saw("fs.read_bytes").unwrap();
        assert_eq!(seen["path"], json!(path), "the raw path travels untouched");
        assert!(seen.get("on").is_none(), "routing consumed the on hint");

        // Over the limit: an error, never a silent truncation.
        let err = read_remote_bytes_via(Some(core), "ubuntu-wsl", path, 8).unwrap_err();
        assert!(err.contains("exceeds 8 bytes"), "{err}");
    }

    #[test]
    fn preview_reads_one_byte_past_the_cap_and_cuts() {
        let (core, _local, wsl) = mock_mux_core();
        let text = "x".repeat(500);
        wsl.files.lock().unwrap().insert("/home/zzh/big.txt".into(), text.as_bytes().to_vec());
        let preview = read_remote_preview_via(Some(core), "ubuntu-wsl", "/home/zzh/big.txt", 100).unwrap().unwrap();
        assert!(preview.starts_with(&"x".repeat(100)), "preview keeps the first cap bytes: {}", preview.len());
    }

    #[test]
    fn write_remote_checks_concurrency_then_creates_and_updates() {
        let (core, _local, wsl) = mock_mux_core();
        // Create: the file is absent, expected is None.
        write_remote_via(Some(core.clone()), "ubuntu-wsl", "/home/zzh/new.txt", "created", None).unwrap();
        let store = wsl.files.lock().unwrap();
        assert_eq!(store.get("/home/zzh/new.txt").map(Vec::as_slice), Some(b"created".as_slice()));
        drop(store);

        // Update: only with the expected current content.
        write_remote_via(Some(core.clone()), "ubuntu-wsl", "/home/zzh/new.txt", "updated", Some::<&str>("created").as_deref()).unwrap();
        let store = wsl.files.lock().unwrap();
        assert_eq!(store.get("/home/zzh/new.txt").map(Vec::as_slice), Some(b"updated".as_slice()));
        drop(store);

        // A stale expectation refuses the save.
        let err = write_remote_via(Some(core), "ubuntu-wsl", "/home/zzh/new.txt", "clobber", Some::<&str>("created").as_deref()).unwrap_err();
        assert_eq!(err, "The file changed while saving. Reload before saving.");
        let store = wsl.files.lock().unwrap();
        assert_eq!(store.get("/home/zzh/new.txt").map(Vec::as_slice), Some(b"updated".as_slice()), "the clobber never landed");
    }
}
