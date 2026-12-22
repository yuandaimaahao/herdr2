use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

fn walk_rerun_dir(dir: &Path, base: &Path) {
    if let Ok(rel) = dir.strip_prefix(base) {
        let rel = rel.to_string_lossy().replace('\\', "/");
        if !rel.is_empty() {
            println!("cargo:rerun-if-changed={rel}");
        }
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk_rerun_dir(&p, base);
        } else if p.is_file()
            && let Ok(rel) = p.strip_prefix(base)
        {
            println!("cargo:rerun-if-changed={}", rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn emit_build_identity() {
    let pkg_ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    // Watch crate sources & manifest so incremental dirty builds refresh H2_BUILD_TIME and H2_BUILD_GIT_SHA.
    println!("cargo:rerun-if-changed=Cargo.toml");
    walk_rerun_dir(&manifest.join("src"), &manifest);
    // Locate nearest .git directory up to workspace parent so build sha refreshes on HEAD switch or staging.
    for ancestor in [manifest.join("../.."), manifest.join("../../..")] {
        let git_head = ancestor.join(".git/HEAD");
        if git_head.is_file() {
            println!("cargo:rerun-if-changed={}", git_head.display());
            let git_index = ancestor.join(".git/index");
            if git_index.is_file() {
                println!("cargo:rerun-if-changed={}", git_index.display());
            }
            break;
        }
    }
    let git_sha = Command::new("git")
        .args(["rev-parse", "--short=8", "HEAD"])
        .current_dir(&manifest)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into());
    let dirty = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .current_dir(&manifest)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty());
    let sha_tag = if dirty && git_sha != "unknown" { format!("{git_sha}+dirty") } else { git_sha };
    let build_time = format_utc_now();
    let long_ver = format!("{pkg_ver} ({sha_tag} {build_time})");
    println!("cargo:rustc-env=H2_BUILD_GIT_SHA={sha_tag}");
    println!("cargo:rustc-env=H2_BUILD_TIME={build_time}");
    println!("cargo:rustc-env=H2_LONG_VERSION={long_ver}");
}

fn format_utc_now() -> String {
    let secs = SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3600;
    let min = (sod % 3600) / 60;
    let sec = sod % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn main() {
    emit_build_identity();
    println!("cargo:rerun-if-changed=../../distribution/macos-Info.plist");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let plist = include_str!("../../distribution/macos-Info.plist")
        .replace("@VERSION@", &std::env::var("CARGO_PKG_VERSION").unwrap());
    let path = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("Info.plist");
    std::fs::write(&path, plist).unwrap();
    // Separate arguments preserve paths containing spaces.
    for arg in ["-sectcreate", "__TEXT", "__info_plist"] {
        println!("cargo:rustc-link-arg-bin=herdr2=-Wl,{arg}");
    }
    println!("cargo:rustc-link-arg-bin=herdr2={}", path.display());
}
