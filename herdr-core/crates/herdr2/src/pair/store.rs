//! Atomic config (`pair.json`) and runtime state (`<state>/pair/state.json`) persistence.

use super::types::{PairConfig, PairStateFile, PairSubSpec};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Outcome of loading `<state>/pair/state.json` on startup.
/// Any non-clean status (`Corrupt` / `Unreadable`) places orphan GC in read-only protection mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StateLoadStatus {
    #[default]
    Loaded,
    Missing,
    Corrupt,
    Unreadable,
}

pub fn config_path_from_core_config(core_config_path: &Path) -> PathBuf {
    core_config_path.parent().unwrap_or_else(|| Path::new(".")).join("pair.json")
}

pub fn state_path_from_state_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("pair").join("state.json")
}

fn migrate_legacy_spec_timeout(spec: &mut PairSubSpec) {
    // Legacy v2.0.37 persisted `dispatchTimeoutSec: 300` by default; Pair Mode now enforces
    // zero execution wall-clock limit by default (monitoring active liveness instead).
    if spec.dispatch_timeout_sec == 300 {
        spec.dispatch_timeout_sec = 0;
    }
}

pub fn load_config(path: &Path) -> PairConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return PairConfig::default();
    };
    let mut cfg: PairConfig = serde_json::from_str(&raw).unwrap_or_default();
    if let Some(ref mut sub) = cfg.default_sub {
        migrate_legacy_spec_timeout(sub);
    }
    for spec in cfg.workspaces.values_mut() {
        migrate_legacy_spec_timeout(spec);
    }
    cfg
}

pub fn save_config(path: &Path, cfg: &PairConfig) -> io::Result<()> {
    write_json_atomic(path, cfg)
}

pub fn load_state_with_status(path: &Path) -> (PairStateFile, StateLoadStatus) {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (PairStateFile::default(), StateLoadStatus::Missing),
        Err(e) => {
            eprintln!("core: pair state.json unreadable ({e}); entering read-only GC protection mode");
            return (PairStateFile::default(), StateLoadStatus::Unreadable);
        }
    };
    let mut state: PairStateFile = match serde_json::from_str(&raw) {
        Ok(s) => s,
        Err(e) => {
            let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
            let backup = path.with_extension(format!("json.corrupt.{ts}"));
            let backup_note = match fs::copy(path, &backup) {
                Ok(_) => format!("backed up corrupt file to {}", backup.display()),
                Err(copy_err) => format!("failed to back up corrupt file: {copy_err}"),
            };
            eprintln!("core: pair state.json corrupt ({e}); {backup_note}");
            return (PairStateFile::default(), StateLoadStatus::Corrupt);
        }
    };
    for b in state.bindings.values_mut() {
        migrate_legacy_spec_timeout(&mut b.spec);
    }
    (state, StateLoadStatus::Loaded)
}

pub fn load_state(path: &Path) -> PairStateFile {
    load_state_with_status(path).0
}

pub fn save_state(path: &Path, state: &PairStateFile) -> io::Result<()> {
    write_json_atomic(path, state)
}

fn write_json_atomic<T: serde::Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    fs::write(&tmp, &bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn normalize_workspace_key(cwd: &str) -> String {
    let trimmed = cwd.trim().replace('\\', "/");
    let stripped = trimmed.trim_end_matches('/');
    if stripped.is_empty() && trimmed.starts_with('/') { "/".into() } else { stripped.to_string() }
}

/// Resolves the best default sub-agent specification for `cwd`:
/// longest matching workspace prefix in `cfg.workspaces`, falling back to `cfg.default_sub`.
pub fn resolve_default_sub(cfg: &PairConfig, cwd: &str) -> Option<PairSubSpec> {
    let norm = normalize_workspace_key(cwd);
    if !norm.is_empty() {
        let mut best: Option<(usize, &PairSubSpec)> = None;
        for (raw_key, spec) in &cfg.workspaces {
            let key = normalize_workspace_key(raw_key);
            if key.is_empty() {
                continue;
            }
            let matches = norm == key
                || (key == "/" && norm.starts_with('/'))
                || norm.strip_prefix(&key).is_some_and(|rest| rest.starts_with('/'));
            if matches && best.is_none_or(|(len, _)| key.len() > len) {
                best = Some((key.len(), spec));
            }
        }
        if let Some((_, spec)) = best {
            return Some(spec.clone());
        }
    }
    cfg.default_sub.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair::types::PairSubKind;
    use std::collections::BTreeMap;

    #[test]
    fn normalize_workspace_key_handles_slashes_and_root() {
        assert_eq!(normalize_workspace_key("/work/app/"), "/work/app");
        assert_eq!(normalize_workspace_key("/work/app///"), "/work/app");
        assert_eq!(normalize_workspace_key("  /work/app  "), "/work/app");
        assert_eq!(normalize_workspace_key("C:\\work\\app\\"), "C:/work/app");
        assert_eq!(normalize_workspace_key("/"), "/");
        assert_eq!(normalize_workspace_key("///"), "/");
        assert_eq!(normalize_workspace_key(""), "");
        assert_eq!(normalize_workspace_key("   "), "");
    }

    #[test]
    fn resolve_default_sub_prefers_longest_prefix_without_sibling_collision() {
        let work = PairSubSpec::with_agent("agy");
        let app = PairSubSpec::with_agent("codex");
        let global = PairSubSpec::with_agent("qwen");
        let cfg = PairConfig {
            default_sub: Some(global.clone()),
            workspaces: BTreeMap::from([("/work".to_string(), work.clone()), ("/work/app".to_string(), app.clone())]),
            ..PairConfig::default()
        };
        // Exact and nested paths pick the longest matching workspace prefix.
        assert_eq!(resolve_default_sub(&cfg, "/work/app"), Some(app.clone()));
        assert_eq!(resolve_default_sub(&cfg, "/work/app/src"), Some(app));
        assert_eq!(resolve_default_sub(&cfg, "/work"), Some(work.clone()));
        // Sibling `/work/app2` must NOT match the `/work/app` prefix (remaining segment lacks leading `/`).
        assert_eq!(resolve_default_sub(&cfg, "/work/app2/src"), Some(work));
        // No workspace match falls back to `default_sub`.
        assert_eq!(resolve_default_sub(&cfg, "/opt/other"), Some(global));
    }

    #[test]
    fn load_config_and_state_migrate_legacy_300s_timeout_and_preserve_custom() {
        let dir = std::env::temp_dir().join(format!(
            "herdr2_pair_store_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("pair.json");
        fs::write(
            &config_path,
            r#"{
            "defaultSub": {"agent": "agy", "dispatchTimeoutSec": 300},
            "workspaces": {"/work/app": {"agent": "codex", "dispatchTimeoutSec": 120}}
        }"#,
        )
        .unwrap();
        let state_path = dir.join("state.json");
        fs::write(
            &state_path,
            r#"{
            "bindings": {
                "a1": {
                    "mainAddr": "a1",
                    "cwd": "/work/app",
                    "spec": {"agent": "agy", "dispatchTimeoutSec": 300},
                    "boundMs": 1,
                    "updatedMs": 1
                }
            }
        }"#,
        )
        .unwrap();

        let cfg = load_config(&config_path);
        let state = load_state(&state_path);

        let default_sub = cfg.default_sub.expect("default_sub should be present");
        assert_eq!(default_sub.dispatch_timeout_sec, 0, "legacy 300s default migrates to 0");
        assert_eq!(default_sub.kind, PairSubKind::Acp, "kind defaults to Acp");
        assert_eq!(cfg.workspaces["/work/app"].dispatch_timeout_sec, 120, "custom timeout preserved");
        assert_eq!(state.bindings["a1"].spec.dispatch_timeout_sec, 0, "state binding migrates too");
        assert_eq!(state.bindings["a1"].spec.kind, PairSubKind::Acp);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_state_backs_up_corrupt_file_instead_of_silently_discarding() {
        let dir = std::env::temp_dir().join(format!(
            "h2-pair-corrupt-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("state.json");
        fs::write(&state_path, "{ not valid json").unwrap();
        let loaded = load_state(&state_path);
        assert!(loaded.bindings.is_empty());
        let backups: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("state.json.corrupt."))
            .collect();
        assert_eq!(backups.len(), 1, "corrupt state.json must be backed up");
        let _ = fs::remove_dir_all(&dir);
    }
}
