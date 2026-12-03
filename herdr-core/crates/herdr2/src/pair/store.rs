//! Atomic config (`pair.json`) and runtime state (`<state>/pair/state.json`) persistence.

use super::types::{PairConfig, PairStateFile, PairSubSpec};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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

pub fn load_state(path: &Path) -> PairStateFile {
    let Ok(raw) = fs::read_to_string(path) else {
        return PairStateFile::default();
    };
    let mut state: PairStateFile = serde_json::from_str(&raw).unwrap_or_default();
    for b in state.bindings.values_mut() {
        migrate_legacy_spec_timeout(&mut b.spec);
    }
    state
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
