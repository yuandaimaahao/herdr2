//! Neutral installed agent and model discovery shared by Core RPC/CLI and desktop panels.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

mod acp;
mod cli;
mod local;
pub(crate) mod models;

#[cfg(test)]
mod tests;

pub use acp::{probe_agents, refresh_installed_status};
pub use local::normalize_agy_model_id;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProbedAgent {
    pub id: String,
    pub command: Vec<String>,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_info: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_contexts: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_efforts: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSnapshot {
    pub probed_at: String,
    #[serde(default)]
    pub full_probe: bool,
    pub agents: Vec<ProbedAgent>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AgentsProbeParams {
    /// Another machine; omitted for this core.
    pub on: Option<String>,
    #[serde(default)]
    pub refresh: bool,
}

const PROBE_CACHE_FILE: &str = "probe-cache.json";

/// Current UTC timestamp formatted as RFC 3339 / ISO-8601 (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub(super) fn now_iso() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let ms =
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let secs = (ms / 1000) as i64;
    let millis = ms % 1000;
    let days = secs.div_euclid(86_400);
    let sec_of_day = secs.rem_euclid(86_400);
    let hour = sec_of_day / 3600;
    let min = (sec_of_day % 3600) / 60;
    let sec = sec_of_day % 60;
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
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

/// Path of the durable probe snapshot cache under the core state directory.
pub fn probe_cache_path(paths: &crate::paths::Paths) -> PathBuf {
    paths.state.join(PROBE_CACHE_FILE)
}

fn read_cache(path: &std::path::Path) -> Option<ProbeSnapshot> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_cache(path: &std::path::Path, snap: &ProbeSnapshot) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec(snap) {
        let _ = crate::paths::write_atomic(path, &bytes);
    }
}

/// Returns a cached full probe snapshot when available, refreshing installed flags cheaply;
/// otherwise runs a quick or full probe (depending on `refresh`) and persists it.
pub async fn probe_cached(core: &crate::runtime::Core, refresh: bool) -> ProbeSnapshot {
    let cache = probe_cache_path(&core.paths);
    if !refresh {
        if let Some(mut cached) = read_cache(&cache)
            && cached.full_probe
        {
            if refresh_installed_status(core, &mut cached).await {
                write_cache(&cache, &cached);
            }
            return cached;
        }
        let snap = probe_agents(core, true).await;
        write_cache(&cache, &snap);
        return snap;
    }
    let snap = probe_agents(core, false).await;
    write_cache(&cache, &snap);
    snap
}
