//! Lightweight availability probing for release artifacts referenced by update manifests.
//!
//! Prevents advertising an available App / UI / Core update when a manifest has been updated
//! before the target platform's archive is uploaded (or when the archive returns HTTP 404).

use std::path::Path;
use std::process::Stdio;

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

fn file_url_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let without_host = rest.strip_prefix("localhost").unwrap_or(rest);
    if cfg!(windows) {
        let bytes = without_host.as_bytes();
        if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
            return Some(without_host[1..].to_owned());
        }
    }
    Some(without_host.to_owned())
}

fn probe_http_status(url: &str, range_get: bool) -> Result<u16, String> {
    let mut cmd = crate::update::curl_command();
    if range_get {
        cmd.args(["-sSL", "-r", "0-0"]);
    } else {
        cmd.arg("-sSLI");
    }
    let out = cmd
        .args([
            "-H",
            "Cache-Control: no-cache",
            "--connect-timeout",
            "10",
            "--max-time",
            "15",
            "-o",
            null_device(),
            "-w",
            "%{http_code}",
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    let code_str = String::from_utf8_lossy(&out.stdout);
    let code = code_str.trim().parse::<u16>().unwrap_or(0);
    if code == 0 {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("artifact probe failed for {url}")
        } else {
            format!("artifact probe failed for {url}: {stderr}")
        });
    }
    Ok(code)
}

/// Returns `Ok(true)` when the release artifact at `url` exists and is downloadable,
/// `Ok(false)` when it is definitively absent (missing local file or HTTP 404/410),
/// and `Err(...)` on transient network or server errors.
pub(crate) fn artifact_ready(url: &str) -> Result<bool, String> {
    let url = url.trim();
    if url.is_empty() {
        return Ok(false);
    }
    if let Some(path) = file_url_path(url) {
        return Ok(Path::new(&path).is_file());
    }
    let head = probe_http_status(url, false)?;
    match head {
        200..=299 => Ok(true),
        404 | 410 => Ok(false),
        // Signed object-storage redirects (GitHub Releases / S3 / Azure) may reject HEAD with 403/405.
        403 | 405 => match probe_http_status(url, true)? {
            200 | 206 => Ok(true),
            404 | 410 => Ok(false),
            code => Err(format!("artifact probe failed for {url}: HTTP {code}")),
        },
        code => Err(format!("artifact probe failed for {url}: HTTP {code}")),
    }
}

/// Validates that `targets[target_key]` defines non-empty `url` and `sha256` and that
/// the referenced release artifact actually exists before advertising an update.
pub(crate) fn target_artifact_ready(targets: &serde_json::Value, target_key: &str) -> Result<bool, String> {
    let entry = &targets[target_key];
    let (Some(dl_url), Some(sha)) = (entry["url"].as_str(), entry["sha256"].as_str()) else {
        return Ok(false);
    };
    if dl_url.trim().is_empty() || sha.trim().is_empty() {
        return Ok(false);
    }
    artifact_ready(dl_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn serve_once(responses: Vec<&'static str>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for resp in responses {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            }
        });
        format!("http://{addr}/herdr2.tar.gz")
    }

    #[test]
    fn file_url_probe_reflects_artifact_existence() {
        let dir = std::env::temp_dir().join(format!("herdr2-probe-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("release.tar.gz");
        let url = format!("file://{}", archive.display());

        assert_eq!(artifact_ready(&url).unwrap(), false);
        std::fs::write(&archive, b"ok").unwrap();
        assert_eq!(artifact_ready(&url).unwrap(), true);
        assert_eq!(artifact_ready("").unwrap(), false);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_probe_handles_200_404_and_head_405_range_fallback() {
        let url_ok = serve_once(vec!["HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n"]);
        assert_eq!(artifact_ready(&url_ok).unwrap(), true);

        let url_missing = serve_once(vec!["HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"]);
        assert_eq!(artifact_ready(&url_missing).unwrap(), false);

        let url_fallback = serve_once(vec![
            "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/10\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx",
        ]);
        assert_eq!(artifact_ready(&url_fallback).unwrap(), true);
    }

    #[cfg(unix)]
    #[test]
    fn ui_manifest_suppresses_update_until_artifact_exists() {
        let dir = std::env::temp_dir().join(format!("herdr2-ui-probe-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app_dir = dir.join("app");
        let ota_dir = dir.join("releases/download/ota-latest");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&ota_dir).unwrap();

        let archive = ota_dir.join("herdr2-ui-bundle.tar.gz");
        let manifest = serde_json::json!({
            "version": "99.9.9-ui.1",
            "app_version_min": env!("CARGO_PKG_VERSION"),
            "host_api_generation": crate::mods::UI_HOST_API_GENERATION,
            "url": format!("file://{}", archive.display()),
            "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
        });
        std::fs::write(ota_dir.join("ui-latest.json"), manifest.to_string()).unwrap();
        let base_url = format!("file://{}", ota_dir.display());

        // Manifest exists, but bundle tarball is not uploaded yet -> must NOT advertise an update.
        assert!(crate::ui_update::check_manifest_from(&app_dir, &base_url).unwrap().is_none());
        assert!(crate::ui_update::ready().is_none());

        // Once the tarball exists, the update becomes visible.
        std::fs::write(&archive, b"placeholder").unwrap();
        assert_eq!(
            crate::ui_update::check_manifest_from(&app_dir, &base_url).unwrap().map(|m| m.version),
            Some("99.9.9-ui.1".into())
        );

        crate::ui_update::clear_available();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn app_and_core_manifests_suppress_update_when_target_artifact_missing() {
        let dir = std::env::temp_dir().join(format!("herdr2-app-core-probe-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("install");
        let ota_dir = dir.join("releases/download/ota-latest");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&ota_dir).unwrap();

        let app_archive = ota_dir.join("herdr2-app.tar.gz");
        let target_key = crate::update::current_target();
        let app_manifest = serde_json::json!({
            "version": "99.9.9",
            "targets": {
                &target_key: {
                    "url": format!("file://{}", app_archive.display()),
                    "sha256": "deadbeef"
                }
            }
        });
        std::fs::write(ota_dir.join("app-latest.json"), app_manifest.to_string()).unwrap();
        let base_url = format!("file://{}", ota_dir.display());

        // App artifact missing -> suppressed.
        assert!(crate::update::probe_app_update_for_test(&root, &base_url).unwrap().is_none());
        std::fs::write(&app_archive, b"archive").unwrap();
        assert_eq!(
            crate::update::probe_app_update_for_test(&root, &base_url).unwrap().as_deref(),
            Some("99.9.9")
        );

        // Core manifest missing current platform target or pointing at missing archive -> suppressed.
        let core_archive = ota_dir.join("herdr2-core.tar.gz");
        let core_manifest = serde_json::json!({
            "version": "99.9.9",
            "generation": crate::hc::GENERATION,
            "targets": {
                &target_key: {
                    "url": format!("file://{}", core_archive.display()),
                    "sha256": "deadbeef"
                }
            }
        });
        std::fs::write(ota_dir.join("core-latest.json"), core_manifest.to_string()).unwrap();
        assert!(!target_artifact_ready(&core_manifest["targets"], &target_key).unwrap());
        std::fs::write(&core_archive, b"core").unwrap();
        assert!(target_artifact_ready(&core_manifest["targets"], &target_key).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
