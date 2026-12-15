//! Asynchronous text files for mods. Writes reject a stale editor snapshot.
use gpui_shell::{HostError, HostValue};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Mutex;

pub const LIMIT: u64 = 1024 * 1024;
pub const IMAGE_LIMIT: u64 = 8 * 1024 * 1024;
pub const MAX_ATTACHMENT_BATCH: usize = 8;
const MAX_DIR_SCAN_DEPTH: usize = 4;
const MAX_DIR_TREE_ENTRIES: usize = 200;
const MAX_DIR_SUMMARY_BYTES: usize = 16 * 1024;
const IGNORED_DIR_NAMES: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".cache",
    ".idea",
    ".vscode",
    "coverage",
    "out",
];
const ATTACHMENT_DIR_REL: &str = "data/acp-attachments";
const PERSISTENT_IMAGE_DIR_REL: &str = "data/flash-note-images";
const ATTACHMENT_TTL_SECS: u64 = 24 * 60 * 60;
static WRITES: Mutex<()> = Mutex::new(());
static NEXT_ATTACH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn mime_ext(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        "image/x-icon" => "ico",
        _ => "png",
    }
}

fn detect_resource_mime(path_hint: &str, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"%PDF-") {
        return "application/pdf";
    }
    let ext = Path::new(path_hint)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("md" | "markdown") => "text/markdown",
        Some("json") => "application/json",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("csv") => "text/csv",
        Some("xml") => "application/xml",
        Some("yaml" | "yml") => "text/yaml",
        Some("toml") => "application/toml",
        Some("pdf") => "application/pdf",
        Some("txt" | "log" | "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "c" | "h" | "cpp" | "java" | "sh") => {
            "text/plain"
        }
        _ => {
            if !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok() {
                "text/plain"
            } else {
                "application/octet-stream"
            }
        }
    }
}

/// Removes temporary composer attachment previews older than 24 hours.
pub fn prune_stale_attachments(app_dir: &Path) {
    let dir = app_dir.join(ATTACHMENT_DIR_REL);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if let Ok(modified) = meta.modified()
            && let Ok(age) = now.duration_since(modified)
            && age.as_secs() > ATTACHMENT_TTL_SECS
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn write_preview_file(app_dir: &Path, rel_dir: &str, prefix: &str, ext: &str, bytes: &[u8]) -> Result<(std::path::PathBuf, String), String> {
    let dir = app_dir.join(rel_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let seq = NEXT_ATTACH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let filename = format!("{prefix}-{stamp}-{seq}.{ext}");
    let abs = dir.join(&filename);
    std::fs::write(&abs, bytes).map_err(|e| e.to_string())?;
    Ok((abs, format!("{rel_dir}/{filename}")))
}

/// Stages raw clipboard image bytes into `<app_dir>/data/acp-attachments/` for preview and `h2 send --image`.
#[cfg(test)]
pub fn stage_clipboard_image(app_dir: &Path, raw_bytes: &[u8]) -> Result<serde_json::Value, String> {
    stage_clipboard_image_in(app_dir, raw_bytes, false)
}

/// Stages raw clipboard image bytes into either temporary `data/acp-attachments/` (pruned after 24h)
/// or persistent `data/flash-note-images/` (retained for saved Flash Notes).
pub fn stage_clipboard_image_in(app_dir: &Path, raw_bytes: &[u8], persistent: bool) -> Result<serde_json::Value, String> {
    if raw_bytes.is_empty() {
        return Err("Clipboard image is empty.".into());
    }
    let (bytes, mime) = match detect_image_mime("", raw_bytes) {
        Some(m @ ("image/png" | "image/jpeg" | "image/gif" | "image/webp")) => (raw_bytes.to_vec(), m),
        _ => {
            let img = image::load_from_memory(raw_bytes)
                .map_err(|_| "Clipboard does not hold a readable image.".to_owned())?;
            let mut png = std::io::Cursor::new(Vec::new());
            img.write_to(&mut png, image::ImageFormat::Png)
                .map_err(|_| "Could not encode clipboard image as PNG.".to_owned())?;
            (png.into_inner(), "image/png")
        }
    };
    if bytes.len() as u64 > IMAGE_LIMIT {
        return Err("Pasted image exceeds the 8 MiB limit.".into());
    }
    if !persistent {
        prune_stale_attachments(app_dir);
    }
    let rel_dir = if persistent { PERSISTENT_IMAGE_DIR_REL } else { ATTACHMENT_DIR_REL };
    let ext = mime_ext(mime);
    let (abs, preview) = write_preview_file(app_dir, rel_dir, "clip", ext, &bytes)?;
    let name = abs
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("clipboard.png")
        .to_string();
    Ok(serde_json::json!({
        "kind": "image",
        "path": clean_display_path(&abs),
        "preview": preview,
        "name": name,
        "mimeType": mime,
        "bytes": bytes.len(),
    }))
}

fn clean_display_path(p: &Path) -> String {
    let raw = p.display().to_string();
    #[cfg(windows)]
    {
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    raw
}

fn load_simple_gitignore_rules(dir: &Path) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(dir.join(".gitignore")) else {
        return Vec::new();
    };
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with('!'))
        .map(|line| line.trim_start_matches("./").trim_start_matches('/').to_string())
        .filter(|line| !line.is_empty())
        .take(256)
        .collect()
}

fn matches_simple_glob(pattern: &str, text: &str) -> bool {
    if let Some(suffix) = pattern.strip_prefix("*.") {
        return text.ends_with(&format!(".{suffix}"));
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return text.starts_with(prefix);
    }
    if let Some(suffix) = pattern.strip_prefix('*') {
        return text.ends_with(suffix);
    }
    pattern == text
}

fn is_ignored_dir_entry(name: &str, rel_posix: &str, is_dir: bool, gitignore: &[String]) -> bool {
    if is_dir && IGNORED_DIR_NAMES.iter().any(|ignored| name.eq_ignore_ascii_case(ignored)) {
        return true;
    }
    for rule in gitignore {
        let dir_only = rule.ends_with('/');
        let pat = rule.trim_end_matches('/');
        if pat.is_empty() || (dir_only && !is_dir) {
            continue;
        }
        if pat.contains('/') {
            if matches_simple_glob(pat, rel_posix) {
                return true;
            }
        } else if matches_simple_glob(pat, name) {
            return true;
        }
    }
    false
}

fn summarize_directory_attachment(dir: &Path) -> serde_json::Value {
    let abs = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let abs_display = clean_display_path(&abs);
    let name = abs
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| abs_display.clone());
    let gitignore = load_simple_gitignore_rules(&abs);

    let mut lines: Vec<String> = Vec::new();
    let mut tree_bytes: usize = 0;
    let mut shown_entries: usize = 0;
    let mut file_count: usize = 0;
    let mut dir_count: usize = 0;
    let mut truncated = false;

    fn walk_dir(
        root: &Path,
        current: &Path,
        depth: usize,
        gitignore: &[String],
        lines: &mut Vec<String>,
        tree_bytes: &mut usize,
        shown_entries: &mut usize,
        file_count: &mut usize,
        dir_count: &mut usize,
        truncated: &mut bool,
    ) {
        if depth > MAX_DIR_SCAN_DEPTH {
            *truncated = true;
            return;
        }
        let Ok(read_dir) = std::fs::read_dir(current) else {
            return;
        };
        let mut children: Vec<(String, std::path::PathBuf, bool)> = Vec::new();
        for entry in read_dir.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = ft.is_dir();
            let rel_posix = path
                .strip_prefix(root)
                .ok()
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|| entry_name.clone());
            if is_ignored_dir_entry(&entry_name, &rel_posix, is_dir, gitignore) {
                continue;
            }
            children.push((entry_name, path, is_dir));
        }
        children.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));

        let indent = "  ".repeat(depth.saturating_sub(1));
        for (entry_name, path, is_dir) in children {
            if *shown_entries >= MAX_DIR_TREE_ENTRIES || *tree_bytes >= MAX_DIR_SUMMARY_BYTES {
                *truncated = true;
                return;
            }
            let line = if is_dir {
                *dir_count += 1;
                format!("{indent}- {entry_name}/")
            } else {
                *file_count += 1;
                format!("{indent}- {entry_name}")
            };
            if *tree_bytes + line.len() + 1 > MAX_DIR_SUMMARY_BYTES {
                *truncated = true;
                return;
            }
            *tree_bytes += line.len() + 1;
            *shown_entries += 1;
            lines.push(line);
            if is_dir {
                if depth < MAX_DIR_SCAN_DEPTH {
                    walk_dir(
                        root,
                        &path,
                        depth + 1,
                        gitignore,
                        lines,
                        tree_bytes,
                        shown_entries,
                        file_count,
                        dir_count,
                        truncated,
                    );
                } else {
                    *truncated = true;
                }
            }
        }
    }

    walk_dir(
        &abs,
        &abs,
        1,
        &gitignore,
        &mut lines,
        &mut tree_bytes,
        &mut shown_entries,
        &mut file_count,
        &mut dir_count,
        &mut truncated,
    );

    let mut summary = if truncated {
        format!("[Attached folder: {abs_display} ({file_count}+ files, {dir_count}+ subdirs, truncated)]")
    } else {
        format!("[Attached folder: {abs_display} ({file_count} files, {dir_count} subdirs)]")
    };
    if !lines.is_empty() {
        summary.push('\n');
        summary.push_str(&lines.join("\n"));
        if truncated {
            summary.push_str("\n… (additional entries omitted)");
        }
    }

    serde_json::json!({
        "kind": "directory",
        "path": abs_display,
        "name": name,
        "mimeType": "inode/directory",
        "bytes": 0,
        "fileCount": file_count,
        "dirCount": dir_count,
        "truncated": truncated,
        "summary": summary,
    })
}

/// Inspects local paths (from drag-and-drop, file picker, or copied files) into composer attachment descriptors.
/// Images get a cached preview under `<app_dir>/data/acp-attachments/`; folders produce a bounded directory
/// context summary (`kind: "directory"`); other regular files attach as ACP resources.
#[cfg(test)]
pub fn prepare_attachments(app_dir: &Path, paths: &[std::path::PathBuf]) -> Vec<serde_json::Value> {
    prepare_attachments_in(app_dir, paths, false)
}

/// Inspects local paths into attachment descriptors. When `persistent` is true, image files are
/// copied into `<app_dir>/data/flash-note-images/` (never auto-pruned) so saved Flash Notes retain
/// both thumbnail previews and sendable files even if the original file moves or is deleted.
pub fn prepare_attachments_in(app_dir: &Path, paths: &[std::path::PathBuf], persistent: bool) -> Vec<serde_json::Value> {
    if !persistent {
        prune_stale_attachments(app_dir);
    }
    let rel_dir = if persistent { PERSISTENT_IMAGE_DIR_REL } else { ATTACHMENT_DIR_REL };
    paths
        .iter()
        .take(MAX_ATTACHMENT_BATCH)
        .map(|p| {
            let full_path = clean_display_path(p);
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| full_path.clone());
            let meta = match std::fs::metadata(p) {
                Ok(m) => m,
                Err(_) => {
                    return serde_json::json!({
                        "code": "unreadable",
                        "path": full_path,
                        "name": name,
                        "error": format!("Cannot read `{full_path}`."),
                    });
                }
            };
            if meta.is_dir() {
                return summarize_directory_attachment(p);
            }
            if !meta.is_file() {
                return serde_json::json!({
                    "code": "not_regular_file",
                    "path": full_path,
                    "name": name,
                    "error": format!("`{full_path}` is not a regular file."),
                });
            }
            if meta.len() > IMAGE_LIMIT {
                return serde_json::json!({
                    "code": "too_large",
                    "path": full_path,
                    "name": name,
                    "error": format!("`{full_path}` exceeds the 8 MiB limit."),
                });
            }
            let bytes = match std::fs::read(p) {
                Ok(b) => b,
                Err(_) => {
                    return serde_json::json!({
                        "code": "unreadable",
                        "path": full_path,
                        "name": name,
                        "error": format!("Cannot read `{full_path}`."),
                    });
                }
            };
            let abs = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
            let abs_display = clean_display_path(&abs);
            if let Some(mime) = detect_image_mime(&name, &bytes) {
                let (final_bytes, final_mime, send_path) = match mime {
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/svg+xml" => {
                        (bytes, mime, abs_display.clone())
                    }
                    _ => match image::load_from_memory(&bytes) {
                        Ok(img) => {
                            let mut png = std::io::Cursor::new(Vec::new());
                            if img.write_to(&mut png, image::ImageFormat::Png).is_ok() {
                                let out = png.into_inner();
                                if out.len() as u64 > IMAGE_LIMIT {
                                    return serde_json::json!({
                                        "code": "too_large",
                                        "path": full_path,
                                        "name": name,
                                        "error": format!("`{full_path}` exceeds the 8 MiB limit."),
                                    });
                                }
                                match write_preview_file(app_dir, rel_dir, "att", "png", &out) {
                                    Ok((conv_abs, preview)) => {
                                        return serde_json::json!({
                                            "kind": "image",
                                            "path": clean_display_path(&conv_abs),
                                            "preview": preview,
                                            "name": name,
                                            "mimeType": "image/png",
                                            "bytes": out.len(),
                                        });
                                    }
                                    Err(e) => {
                                        return serde_json::json!({
                                            "code": "stage_failed",
                                            "path": full_path,
                                            "name": name,
                                            "error": e,
                                        });
                                    }
                                }
                            }
                            (bytes, mime, abs_display.clone())
                        }
                        Err(_) => (bytes, mime, abs_display.clone()),
                    },
                };
                let (stored_path, preview) = match write_preview_file(app_dir, rel_dir, "att", mime_ext(final_mime), &final_bytes) {
                    Ok((stored_abs, rel)) => {
                        let out_path = if persistent { clean_display_path(&stored_abs) } else { send_path };
                        (out_path, Some(rel))
                    }
                    Err(_) => (send_path, None),
                };
                serde_json::json!({
                    "kind": "image",
                    "path": stored_path,
                    "preview": preview,
                    "name": name,
                    "mimeType": final_mime,
                    "bytes": final_bytes.len(),
                })
            } else {
                let mime = detect_resource_mime(&name, &bytes);
                serde_json::json!({
                    "kind": "resource",
                    "path": abs_display,
                    "name": name,
                    "mimeType": mime,
                    "bytes": bytes.len(),
                })
            }
        })
        .collect()
}

pub fn read_image_data_url(path: &Path) -> Result<Option<String>, String> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !file.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(IMAGE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    encode_image_data_url(&path.to_string_lossy(), &bytes).map(Some)
}

pub fn encode_image_data_url(path_hint: &str, bytes: &[u8]) -> Result<String, String> {
    use base64::Engine as _;
    if bytes.len() as u64 > IMAGE_LIMIT {
        return Err("Image file exceeds 8 MiB".into());
    }
    let mime = detect_image_mime(path_hint, bytes)
        .ok_or_else(|| "Unsupported or unreadable image format".to_owned())?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(format!("data:{mime};base64,{encoded}"))
}

fn detect_image_mime(path_hint: &str, bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if bytes.starts_with(b"II*\x00") || bytes.starts_with(b"MM\x00*") {
        return Some("image/tiff");
    }
    if bytes.starts_with(b"\x00\x00\x01\x00") {
        return Some("image/x-icon");
    }
    if let Ok(text) = std::str::from_utf8(&bytes[..bytes.len().min(2048)]) {
        let trimmed = text.trim_start_matches('\u{feff}').trim_start();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("<svg")
            || ((lower.starts_with("<?xml") || lower.starts_with("<!doctype svg"))
                && lower.contains("<svg"))
        {
            return Some("image/svg+xml");
        }
    }
    let ext = Path::new(path_hint)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        Some("svg") => Some("image/svg+xml"),
        Some("bmp") => Some("image/bmp"),
        Some("ico") => Some("image/x-icon"),
        Some("tif" | "tiff") => Some("image/tiff"),
        _ => None,
    }
}

pub fn read(path: &Path) -> Result<Option<String>, String> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut text = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > LIMIT {
        return Err("Text file exceeds 1 MiB".into());
    }
    Ok(Some(text))
}

/// Reads up to `max_bytes` of a text file for previewing, without rejecting
/// files larger than 1 MiB or containing occasional non-UTF-8 bytes.
/// If NUL bytes are present, returns `"\0"` so callers detect binary files.
pub fn read_preview(path: &Path, max_bytes: u64) -> Result<Option<String>, String> {
    let cap = max_bytes.clamp(1, LIMIT);
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !file.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return Err("Path is not a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(Some(decode_preview_bytes(&bytes, cap as usize)))
}

pub const TRUNCATED_SENTINEL: &str = "\n\u{fffd}__HERDR_TRUNCATED__";

pub fn decode_preview_bytes(bytes: &[u8], cap: usize) -> String {
    if bytes.contains(&0) {
        return "\0".to_owned();
    }
    let truncated = bytes.len() > cap;
    let slice = if truncated { &bytes[..cap] } else { bytes };
    // Avoid splitting a multi-byte UTF-8 character at the truncation boundary.
    let valid_slice = if truncated {
        match std::str::from_utf8(slice) {
            Ok(s) => return format!("{s}{TRUNCATED_SENTINEL}"),
            Err(e) if e.error_len().is_none() => &slice[..e.valid_up_to()],
            Err(_) => slice,
        }
    } else {
        slice
    };
    let mut text = String::from_utf8_lossy(valid_slice).into_owned();
    if truncated {
        text.push_str(TRUNCATED_SENTINEL);
    }
    text
}

pub fn write(path: &Path, text: &str, expected: Option<&str>) -> Result<(), String> {
    let _guard = WRITES.lock().map_err(|e| e.to_string())?;
    if text.len() as u64 > LIMIT {
        return Err("Text file exceeds 1 MiB".into());
    }
    if read(path)?.as_deref() != expected {
        return Err(
            "The file changed outside Herdr. Reload before saving; your draft is still here."
                .into(),
        );
    }
    let parent = path.parent().ok_or("File needs a parent directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    if expected.is_none() {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        return f.write_all(text.as_bytes()).map_err(|e| e.to_string());
    }
    // Resolve symlinks so replacing the file does not replace the link itself.
    let target = crate::persist::resolve_target(path).map_err(|e| e.to_string())?;
    let temp = target.with_file_name(format!(
        ".herdr-app-write-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| e.to_string())?;
        f.set_permissions(
            std::fs::metadata(&target)
                .map_err(|e| e.to_string())?
                .permissions(),
        )
        .map_err(|e| e.to_string())?;
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        if read(&target)?.as_deref() != expected {
            return Err("The file changed while saving. Reload before saving.".into());
        }
        std::fs::rename(&temp, &target).map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_file(temp);
    result
}

/// Reads off the UI thread: the text, or null when absent.
pub fn read_with(
    read: impl FnOnce() -> Result<Option<String>, String> + Send + 'static,
) -> impl std::future::Future<Output = Result<HostValue, HostError>> + Send {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(read());
    });
    async move {
        let value = rx
            .recv()
            .await
            .map_err(|e| HostError::new(e.to_string()))?
            .map_err(HostError::new)?;
        Ok(value.map(HostValue::from).unwrap_or(HostValue::Null))
    }
}

/// Writes off the UI thread.
pub fn write_with(
    write: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> impl std::future::Future<Output = Result<HostValue, HostError>> + Send {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(write());
    });
    async move {
        rx.recv()
            .await
            .map_err(|e| HostError::new(e.to_string()))?
            .map_err(HostError::new)?;
        Ok(HostValue::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn creates_updates_and_rejects_stale_text() {
        let root = crate::test_tmp().join(format!(
            "herdr-app-files-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = root.join(".brain/todo.md");
        assert_eq!(read(&path).unwrap(), None);
        write(&path, "- [ ] Task\n", None).unwrap();
        assert!(write(&path, "overwrite", None).is_err());
        write(&path, "- [x] Task\n", Some("- [ ] Task\n")).unwrap();
        assert!(write(&path, "stale", Some("- [ ] Task\n")).is_err());
        assert_eq!(read(&path).unwrap().unwrap(), "- [x] Task\n");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_and_encodes_images_as_data_urls() {
        let root = crate::test_tmp().join(format!(
            "herdr-app-images-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let png_path = root.join("dot.png");
        let svg_path = root.join("box.svg");
        let png = [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
        ];
        std::fs::write(&png_path, png).unwrap();
        std::fs::write(&svg_path, b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();

        let png_url = read_image_data_url(&png_path).unwrap().unwrap();
        assert!(png_url.starts_with("data:image/png;base64,"));
        let svg_url = read_image_data_url(&svg_path).unwrap().unwrap();
        assert!(svg_url.starts_with("data:image/svg+xml;base64,"));
        assert_eq!(read_image_data_url(&root.join("missing.png")).unwrap(), None);
        assert!(encode_image_data_url("plain.bin", b"not-an-image").is_err());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stages_clipboard_images_and_prepares_mixed_attachments() {
        let root = crate::test_tmp().join(format!(
            "herdr-app-att-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let app_dir = root.join("app");
        let files_dir = root.join("files");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&files_dir).unwrap();

        let png = [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
        ];
        let pasted = stage_clipboard_image(&app_dir, &png).unwrap();
        assert_eq!(pasted["kind"], "image");
        assert_eq!(pasted["mimeType"], "image/png");
        assert!(pasted["preview"].as_str().unwrap().starts_with("data/acp-attachments/clip-"));
        assert!(Path::new(pasted["path"].as_str().unwrap()).is_file());

        let persistent_pasted = stage_clipboard_image_in(&app_dir, &png, true).unwrap();
        assert_eq!(persistent_pasted["kind"], "image");
        assert!(persistent_pasted["preview"].as_str().unwrap().starts_with("data/flash-note-images/clip-"));
        assert!(Path::new(persistent_pasted["path"].as_str().unwrap()).is_file());

        let img_file = files_dir.join("shot.png");
        let md_file = files_dir.join("spec.md");
        std::fs::write(&img_file, png).unwrap();
        std::fs::write(&md_file, "# Spec\n").unwrap();

        let persistent_prepared = prepare_attachments_in(&app_dir, std::slice::from_ref(&img_file), true);
        assert_eq!(persistent_prepared.len(), 1);
        assert_eq!(persistent_prepared[0]["kind"], "image");
        assert!(persistent_prepared[0]["preview"].as_str().unwrap().starts_with("data/flash-note-images/att-"));
        assert!(persistent_prepared[0]["path"].as_str().unwrap().contains("flash-note-images"));
        assert!(Path::new(persistent_prepared[0]["path"].as_str().unwrap()).is_file());

        let prepared = prepare_attachments(&app_dir, &[img_file, md_file, files_dir.join("missing.png")]);
        assert_eq!(prepared.len(), 3);
        assert_eq!(prepared[0]["kind"], "image");
        assert_eq!(prepared[0]["name"], "shot.png");
        assert!(prepared[0]["preview"].as_str().unwrap().starts_with("data/acp-attachments/att-"));
        assert_eq!(prepared[1]["kind"], "resource");
        assert_eq!(prepared[1]["mimeType"], "text/markdown");
        assert_eq!(prepared[1]["name"], "spec.md");
        assert!(prepared[2]["error"].as_str().is_some());
        assert_eq!(prepared[2]["code"], "unreadable");
        assert!(
            prepared[2]["error"]
                .as_str()
                .unwrap()
                .contains(&files_dir.join("missing.png").display().to_string())
        );

        // Folder attachment with Chinese path components, ignore rules (.git, node_modules, .gitignore).
        let folder_dir = root.join("中文项目").join("Ux");
        std::fs::create_dir_all(folder_dir.join("src")).unwrap();
        std::fs::create_dir_all(folder_dir.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(folder_dir.join(".git")).unwrap();
        std::fs::write(folder_dir.join(".gitignore"), "*.log\nsecret_dir/\n").unwrap();
        std::fs::create_dir_all(folder_dir.join("secret_dir")).unwrap();
        std::fs::write(folder_dir.join("secret_dir/key.txt"), "skip").unwrap();
        std::fs::write(folder_dir.join("debug.log"), "skip").unwrap();
        std::fs::write(folder_dir.join("node_modules/pkg/index.js"), "skip").unwrap();
        std::fs::write(folder_dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(folder_dir.join("README.md"), "# Ux\n").unwrap();
        std::fs::write(folder_dir.join("src/app.ts"), "export const x = 1;\n").unwrap();

        let dir_prepared = prepare_attachments(&app_dir, &[folder_dir.clone()]);
        assert_eq!(dir_prepared.len(), 1);
        assert_eq!(dir_prepared[0]["kind"], "directory");
        assert_eq!(dir_prepared[0]["name"], "Ux");
        assert_eq!(dir_prepared[0]["mimeType"], "inode/directory");
        let dir_path = dir_prepared[0]["path"].as_str().unwrap();
        assert!(dir_path.contains("中文项目"), "full Chinese path must be preserved: {dir_path}");
        let summary = dir_prepared[0]["summary"].as_str().unwrap();
        assert!(summary.contains("README.md"), "{summary}");
        assert!(summary.contains("src/"), "{summary}");
        assert!(summary.contains("app.ts"), "{summary}");
        assert!(!summary.contains("node_modules"), "node_modules must be ignored: {summary}");
        assert!(!summary.contains(".git/"), ".git must be ignored: {summary}");
        assert!(!summary.contains("debug.log"), ".gitignore pattern must be respected: {summary}");
        assert!(!summary.contains("secret_dir"), ".gitignore dir must be respected: {summary}");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn read_preview_truncates_large_utf8_cleanly_and_flags_binary() {
        let root = crate::test_tmp().join(format!(
            "herdr-app-preview-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let small = root.join("small.txt");
        std::fs::write(&small, "hello world\n").unwrap();
        assert_eq!(read_preview(&small, 1024).unwrap().as_deref(), Some("hello world\n"));

        // Multi-byte UTF-8 file exceeding cap must truncate cleanly on a char boundary with sentinel.
        let big = root.join("big.txt");
        let content = "中文测试行\n".repeat(40);
        std::fs::write(&big, &content).unwrap();
        let preview = read_preview(&big, 50).unwrap().unwrap();
        assert!(preview.ends_with(TRUNCATED_SENTINEL));
        let body = preview.strip_suffix(TRUNCATED_SENTINEL).unwrap();
        assert!(body.len() <= 50 && body.starts_with("中文"));

        let bin = root.join("bin.dat");
        std::fs::write(&bin, b"abc\0def").unwrap();
        assert_eq!(read_preview(&bin, 1024).unwrap().as_deref(), Some("\0"));

        std::fs::remove_dir_all(root).unwrap();
    }
}
