//! Extracts and idempotently caches user-submitted images from CLI terminal transcripts
//! (Claude Code, Codex, Gemini/Qwen, Pi, Antigravity, Cursor, Grok, CodeBuddy) so the
//! desktop conversation view can display images pasted or referenced in the terminal.

use crate::drove::crypto::sha256_hex;
use crate::transcript::Attachment;
use base64::Engine as _;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ATTACHMENTS_PER_ENTRY: usize = 8;

fn media_cache_dir() -> PathBuf {
    crate::paths::Paths::from_env()
        .ok()
        .map(|p| p.state.join("transcript-media"))
        .unwrap_or_else(|| std::env::temp_dir().join("herdr2-transcript-media"))
}

fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.len() >= 3 && bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.len() >= 2 && bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis") {
        Some("image/avif")
    } else if bytes.len() >= 4 {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(256)]);
        head.trim_start().starts_with("<svg").then_some("image/svg+xml")
    } else {
        None
    }
}

fn normalize_image_mime(raw: &str) -> Option<&'static str> {
    let base = raw.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match base.as_str() {
        "image/png" | "png" => Some("image/png"),
        "image/jpeg" | "image/jpg" | "jpg" | "jpeg" => Some("image/jpeg"),
        "image/webp" | "webp" => Some("image/webp"),
        "image/gif" | "gif" => Some("image/gif"),
        "image/bmp" | "bmp" => Some("image/bmp"),
        "image/svg+xml" | "svg" => Some("image/svg+xml"),
        "image/avif" | "avif" => Some("image/avif"),
        _ => None,
    }
}

fn ext_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        _ => "png",
    }
}

fn mime_for_path(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    normalize_image_mime(&ext)
}

fn decode_base64(raw: &str) -> Option<Vec<u8>> {
    let clean: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if clean.is_empty() || clean.len() > (MAX_IMAGE_BYTES * 4 / 3) + 16 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&clean)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&clean))
        .ok()?;
    (!bytes.is_empty() && bytes.len() <= MAX_IMAGE_BYTES).then_some(bytes)
}

fn stage_base64_in(cache_dir: &Path, raw_mime: Option<&str>, data: &str, name: Option<&str>) -> Option<Attachment> {
    let bytes = decode_base64(data)?;
    let mime = raw_mime.and_then(normalize_image_mime).or_else(|| sniff_image_mime(&bytes))?;
    let ext = ext_for_mime(mime);
    let digest = sha256_hex(&bytes);
    let short = &digest[..digest.len().min(24)];
    let file_name = format!("img-{short}.{ext}");
    let dst = cache_dir.join(&file_name);
    if !dst.is_file() {
        fs::create_dir_all(cache_dir).ok()?;
        let tmp = cache_dir.join(format!(".{file_name}.{}.tmp", crate::platform::random_hex()));
        if fs::write(&tmp, &bytes).is_ok() {
            if fs::rename(&tmp, &dst).is_err() && !dst.is_file() {
                let _ = fs::remove_file(&tmp);
                return None;
            }
        } else {
            let _ = fs::remove_file(&tmp);
            return None;
        }
    }
    let display_name = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or(file_name);
    Some(Attachment {
        kind: "image".to_string(),
        mime_type: Some(mime.to_string()),
        name: Some(display_name),
        path: Some(dst.to_string_lossy().into_owned()),
        uri: None,
        text: None,
        bytes: Some(bytes.len() as u64),
    })
}

fn attachment_from_data_url_in(cache_dir: &Path, raw: &str, name: Option<&str>) -> Option<Attachment> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("data:").or_else(|| trimmed.strip_prefix("DATA:"))?;
    let (header, payload) = rest.split_once(',')?;
    let header_lower = header.to_ascii_lowercase();
    if !header_lower.ends_with(";base64") && !header_lower.contains(";base64;") {
        return None;
    }
    let mime = header.split(';').next().map(str::trim);
    stage_base64_in(cache_dir, mime, payload, name)
}

fn expand_home_prefix(raw: &str) -> Option<PathBuf> {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
        return Some(PathBuf::from(home).join(rest));
    }
    None
}

fn strip_file_uri(raw: &str) -> Option<String> {
    let rest = raw.strip_prefix("file://")?;
    let without_host = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = without_host.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        return Some(without_host[1..].to_string());
    }
    Some(without_host.to_string())
}

fn is_absolute_candidate(raw: &str) -> bool {
    let b = raw.as_bytes();
    raw.starts_with('/')
        || raw.starts_with("~/")
        || raw.starts_with("~\\")
        || raw.starts_with("\\\\")
        || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
}

pub(super) fn attachment_from_local_path(raw: &str) -> Option<Attachment> {
    let cleaned = raw.trim().trim_matches(|c| matches!(c, '\'' | '"' | '`' | '<' | '>'));
    let cleaned = cleaned.strip_prefix('@').unwrap_or(cleaned).trim();
    if cleaned.is_empty() {
        return None;
    }
    let path_str = strip_file_uri(cleaned).unwrap_or_else(|| cleaned.to_string());
    let path = expand_home_prefix(&path_str).unwrap_or_else(|| PathBuf::from(&path_str));
    if !path.is_absolute() {
        return None;
    }
    let mime = mime_for_path(&path)?;
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_IMAGE_BYTES as u64 {
        return None;
    }
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("image").to_string();
    Some(Attachment {
        kind: "image".to_string(),
        mime_type: Some(mime.to_string()),
        name: Some(name),
        path: Some(path.to_string_lossy().into_owned()),
        uri: None,
        text: None,
        bytes: Some(meta.len()),
    })
}

fn attachment_from_ref_in(cache_dir: &Path, raw: &str, name: Option<&str>) -> Option<Attachment> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with("data:") || s.starts_with("DATA:") {
        return attachment_from_data_url_in(cache_dir, s, name);
    }
    if let Some(att) = attachment_from_local_path(s) {
        return Some(att);
    }
    if s.starts_with("https://") || s.starts_with("http://") {
        let display = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string)
            .or_else(|| s.rsplit('/').next().filter(|seg| !seg.is_empty()).map(str::to_string))
            .unwrap_or_else(|| "image".to_string());
        return Some(Attachment {
            kind: "image".to_string(),
            mime_type: None,
            name: Some(display),
            path: None,
            uri: Some(s.to_string()),
            text: None,
            bytes: None,
        });
    }
    None
}

pub(super) fn extract_content_block_image(block: &Value) -> Option<Attachment> {
    extract_content_block_image_in(&media_cache_dir(), block)
}

fn extract_content_block_image_in(cache_dir: &Path, block: &Value) -> Option<Attachment> {
    // Gemini inlineData / inline_data / fileData / file_data parts
    if let Some(inline) = block.get("inlineData").or_else(|| block.get("inline_data")) {
        let mime = inline.get("mimeType").or_else(|| inline.get("mime_type")).and_then(Value::as_str);
        if let Some(data) = inline.get("data").and_then(Value::as_str) {
            return stage_base64_in(cache_dir, mime, data, None);
        }
    }
    if let Some(file_data) = block.get("fileData").or_else(|| block.get("file_data"))
        && let Some(uri) = file_data.get("fileUri").or_else(|| file_data.get("file_uri")).and_then(Value::as_str)
    {
        return attachment_from_ref_in(cache_dir, uri, None);
    }

    let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
    if !matches!(btype, "image" | "input_image" | "image_url") {
        return None;
    }
    let name = block.get("name").or_else(|| block.get("filename")).and_then(Value::as_str);

    // Anthropic / Claude style: { type: "image", source: { type: "base64"|"url"|"file", ... } }
    if let Some(src) = block.get("source") {
        let stype = src.get("type").and_then(Value::as_str).unwrap_or("");
        if stype == "base64" || src.get("data").and_then(Value::as_str).is_some() {
            let mime = src.get("media_type").or_else(|| src.get("mimeType")).or_else(|| src.get("mime_type")).and_then(Value::as_str);
            if let Some(data) = src.get("data").and_then(Value::as_str) {
                return stage_base64_in(cache_dir, mime, data, name);
            }
        }
        if let Some(url) = src.get("url").and_then(Value::as_str) {
            return attachment_from_ref_in(cache_dir, url, name);
        }
        if let Some(path) = src.get("path").and_then(Value::as_str) {
            return attachment_from_local_path(path);
        }
    }

    // OpenAI / Codex / Pi / Cursor style: image_url (string or { url }), url, path, or direct base64 data
    if let Some(img_url) = block.get("image_url") {
        let raw = img_url.as_str().or_else(|| img_url.get("url").and_then(Value::as_str));
        if let Some(url) = raw {
            return attachment_from_ref_in(cache_dir, url, name);
        }
    }
    if let Some(url) = block.get("url").or_else(|| block.get("uri")).and_then(Value::as_str) {
        return attachment_from_ref_in(cache_dir, url, name);
    }
    if let Some(path) = block.get("path").and_then(Value::as_str) {
        return attachment_from_local_path(path);
    }
    if let Some(data) = block.get("data").and_then(Value::as_str) {
        let mime = block
            .get("mimeType")
            .or_else(|| block.get("mime_type"))
            .or_else(|| block.get("media_type"))
            .and_then(Value::as_str);
        return stage_base64_in(cache_dir, mime, data, name);
    }
    None
}

pub(super) fn extract_content_images(content: Option<&Value>) -> Vec<Attachment> {
    let mut out = Vec::new();
    match content {
        Some(Value::Array(blocks)) => {
            for block in blocks {
                if let Some(att) = extract_content_block_image(block) {
                    push_dedup(&mut out, att);
                }
            }
        }
        Some(obj @ Value::Object(_)) => {
            if let Some(att) = extract_content_block_image(obj) {
                push_dedup(&mut out, att);
            }
        }
        _ => {}
    }
    out
}

pub(super) fn extract_codex_event_images(payload: &Value) -> Vec<Attachment> {
    let cache_dir = media_cache_dir();
    let mut out = Vec::new();
    if let Some(local) = payload.get("local_images").and_then(Value::as_array) {
        for item in local {
            let raw = item.as_str().or_else(|| item.get("path").and_then(Value::as_str));
            if let Some(p) = raw
                && let Some(att) = attachment_from_local_path(p)
            {
                push_dedup(&mut out, att);
            }
        }
    }
    if let Some(images) = payload.get("images").and_then(Value::as_array) {
        for item in images {
            if let Some(s) = item.as_str() {
                if let Some(att) = attachment_from_ref_in(&cache_dir, s, None) {
                    push_dedup(&mut out, att);
                }
            } else if let Some(att) = extract_content_block_image_in(&cache_dir, item) {
                push_dedup(&mut out, att);
            }
        }
    }
    out
}

/// Scans user prompt text for references to existing local image files (e.g. terminal drag-and-drop,
/// `@/path/to/shot.png`, quoted paths, or `h2 put` staged paths). Only attaches paths that resolve
/// to real image files on disk (<= 8 MiB).
pub(super) fn extract_inline_image_paths(text: &str) -> Vec<Attachment> {
    let mut out = Vec::new();
    if text.is_empty() {
        return out;
    }
    // 1. Quoted segments (handles paths containing spaces like `'/tmp/my shot.png'`).
    for quote in ['\'', '"', '`'] {
        let mut rest = text;
        while let Some(start) = rest.find(quote) {
            let after = &rest[start + 1..];
            let Some(end) = after.find(quote) else {
                break;
            };
            let cand = after[..end].trim();
            if is_absolute_candidate(cand.strip_prefix('@').unwrap_or(cand))
                && let Some(att) = attachment_from_local_path(cand)
            {
                push_dedup(&mut out, att);
            }
            rest = &after[end + 1..];
        }
    }
    // 2. Whitespace-delimited tokens (handles `/tmp/a.png`, `@/tmp/a.png`, `file:///tmp/a.png`).
    for raw_tok in text.split_whitespace() {
        let tok = raw_tok
            .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '\'' | '"' | '`' | '<' | '>'));
        let stripped = tok.strip_prefix('@').unwrap_or(tok);
        if (stripped.starts_with("file://") || is_absolute_candidate(stripped))
            && let Some(att) = attachment_from_local_path(stripped)
        {
            push_dedup(&mut out, att);
        }
    }
    out
}

pub(super) fn merge_dedup_attachments(dst: &mut Vec<Attachment>, extra: Vec<Attachment>) {
    for att in extra {
        push_dedup(dst, att);
    }
}

fn push_dedup(dst: &mut Vec<Attachment>, att: Attachment) {
    if dst.len() >= MAX_ATTACHMENTS_PER_ENTRY {
        return;
    }
    let dup = dst.iter().any(|existing| {
        (att.path.is_some() && existing.path == att.path)
            || (att.uri.is_some() && existing.uri == att.uri)
    });
    if !dup {
        dst.push(att);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Entry;

    const TINY_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn stages_base64_and_data_url_idempotently() {
        let dir = crate::test_tmp().join(format!("h2-media-test-{}", crate::platform::random_hex()));
        let block = serde_json::json!({
            "type": "image",
            "source": { "type": "base64", "media_type": "image/png", "data": TINY_PNG_B64 }
        });
        let a1 = extract_content_block_image_in(&dir, &block).unwrap();
        let a2 = attachment_from_data_url_in(&dir, &format!("data:image/png;base64,{TINY_PNG_B64}"), None).unwrap();
        assert_eq!(a1.kind, "image");
        assert_eq!(a1.mime_type.as_deref(), Some("image/png"));
        assert_eq!(a1.path, a2.path);
        assert!(Path::new(a1.path.as_deref().unwrap()).is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_existing_inline_image_paths_and_ignores_missing_ones() {
        let dir = crate::test_tmp().join(format!("h2-inline-img-{}", crate::platform::random_hex()));
        fs::create_dir_all(&dir).unwrap();
        let png_bytes = base64::engine::general_purpose::STANDARD.decode(TINY_PNG_B64).unwrap();
        let img1 = dir.join("screen shot.png");
        let img2 = dir.join("clip.webp");
        fs::write(&img1, &png_bytes).unwrap();
        fs::write(&img2, &png_bytes).unwrap();

        let prompt = format!(
            "Check '{}' and @{} and /nonexistent/fake.png please",
            img1.display(),
            img2.display()
        );
        let found = extract_inline_image_paths(&prompt);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name.as_deref(), Some("screen shot.png"));
        assert_eq!(found[1].name.as_deref(), Some("clip.webp"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_codex_and_gemini_parsers_extract_user_images_and_image_only_turns() {
        let dir = crate::test_tmp().join(format!("h2-parse-img-{}", crate::platform::random_hex()));
        fs::create_dir_all(&dir).unwrap();
        let png_bytes = base64::engine::general_purpose::STANDARD.decode(TINY_PNG_B64).unwrap();
        let local_png = dir.join("local.png");
        fs::write(&local_png, &png_bytes).unwrap();

        // 1. Claude JSONL: text+image turn AND image-only turn.
        let claude_path = dir.join("claude.jsonl");
        let claude_lines = format!(
            "{}\n{}\n",
            serde_json::json!({
                "type": "user",
                "timestamp": "2026-12-22T01:00:00Z",
                "message": {
                    "role": "user",
                    "content": [
                        { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": TINY_PNG_B64 } },
                        { "type": "text", "text": "What is in this screenshot?" }
                    ]
                }
            }),
            serde_json::json!({
                "type": "user",
                "timestamp": "2026-12-22T01:01:00Z",
                "message": {
                    "role": "user",
                    "content": [
                        { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": TINY_PNG_B64 } }
                    ]
                }
            }),
        );
        fs::write(&claude_path, claude_lines).unwrap();
        let (c_entries, _) = super::super::parse_claude_jsonl(&claude_path);
        assert_eq!(c_entries.len(), 2);
        match &c_entries[0] {
            Entry::User { text, attachments, .. } => {
                assert_eq!(text, "What is in this screenshot?");
                assert_eq!(attachments.len(), 1);
                assert_eq!(attachments[0].kind, "image");
                assert!(Path::new(attachments[0].path.as_deref().unwrap()).is_file());
            }
            other => panic!("expected user entry, got {other:?}"),
        }
        match &c_entries[1] {
            Entry::User { text, attachments, .. } => {
                assert_eq!(text, "");
                assert_eq!(attachments.len(), 1);
                assert_eq!(attachments[0].kind, "image");
            }
            other => panic!("expected image-only user entry, got {other:?}"),
        }

        // 2. Codex JSONL: event_msg local_images + response_item input_image merged cleanly.
        let codex_path = dir.join("codex.jsonl");
        let data_url = format!("data:image/png;base64,{TINY_PNG_B64}");
        let codex_lines = format!(
            "{}\n{}\n",
            serde_json::json!({
                "type": "event_msg",
                "timestamp": "2026-12-22T01:02:00Z",
                "payload": {
                    "type": "user_message",
                    "message": "Inspect these",
                    "local_images": [local_png.to_string_lossy()]
                }
            }),
            serde_json::json!({
                "type": "response_item",
                "timestamp": "2026-12-22T01:02:01Z",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [
                        { "type": "input_text", "text": "Inspect these" },
                        { "type": "input_image", "image_url": data_url }
                    ]
                }
            }),
        );
        fs::write(&codex_path, codex_lines).unwrap();
        let (x_entries, _) = super::super::parse_codex_jsonl(&codex_path);
        assert_eq!(x_entries.len(), 1);
        match &x_entries[0] {
            Entry::User { text, attachments, .. } => {
                assert_eq!(text, "Inspect these");
                assert_eq!(attachments.len(), 2);
                assert_eq!(attachments[0].name.as_deref(), Some("local.png"));
                assert_eq!(attachments[1].kind, "image");
                assert!(Path::new(attachments[1].path.as_deref().unwrap()).is_file());
            }
            other => panic!("expected codex user entry, got {other:?}"),
        }

        // 3. Gemini JSON: inlineData image part.
        let gemini_path = dir.join("gemini.json");
        let gemini_json = serde_json::json!({
            "messages": [{
                "type": "user",
                "timestamp": "2026-12-22T01:03:00Z",
                "content": [
                    { "inlineData": { "mimeType": "image/png", "data": TINY_PNG_B64 } }
                ]
            }]
        });
        fs::write(&gemini_path, gemini_json.to_string()).unwrap();
        let (g_entries, _) = super::super::parse_gemini_json(&gemini_path);
        assert_eq!(g_entries.len(), 1);
        match &g_entries[0] {
            Entry::User { text, attachments, .. } => {
                assert_eq!(text, "");
                assert_eq!(attachments.len(), 1);
                assert_eq!(attachments[0].kind, "image");
            }
            other => panic!("expected gemini image-only user entry, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
