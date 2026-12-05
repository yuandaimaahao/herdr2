//! Shared multi-endpoint registry (`endpoints.json`) and qualified-address
//! routing helpers, used by `herdr-app`, `h2`, and `h2 im-daemon` alike.
//!
//! Addresses spoken inside a core stay local-shaped (`a1`, `t11w`); a remote
//! endpoint is qualified as `<endpoint>/<addr>` (`ubuntu-wsl/a1`) only at the
//! client boundary, so cores never see or rewrite foreign prefixes.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Schema version written by this crate. Readers accept files whose `version`
/// they understand and migrate older ones forward on load.
pub const ENDPOINTS_SCHEMA_VERSION: u32 = 1;

/// Where an endpoint physically lives and how it is reached.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointKind {
    /// This machine, reached in-process.
    Local,
    /// A Windows Subsystem for Linux distro on this machine.
    Wsl,
    /// A remote machine reached over ssh (or a `via` command).
    Ssh,
}

/// One named line to a core: the shared registry row behind `<endpoint>/<addr>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointEntry {
    /// What everyone calls it: `local`, `ubuntu-wsl`, `devbox`.
    pub name: String,
    /// How it is reached.
    pub kind: EndpointKind,
    /// Disabled lines stay configured but are skipped by callers.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// For [`EndpointKind::Wsl`]: the distro name; `None` means the default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro: Option<String>,
    /// For [`EndpointKind::Ssh`]: an ssh target (`user@host:22`) or a `via` command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// `target` is a command that runs a shell line there, given as its last argument.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub via: bool,
    /// The h2 session there (`None`: its default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The other core's permanent id, when it has been seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_id: Option<String>,
    /// What that core calls itself (its hostname), when it has been seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

impl EndpointEntry {
    /// The always-present local entry every registry keeps at index 0.
    pub fn local() -> Self {
        Self {
            name: "local".to_string(),
            kind: EndpointKind::Local,
            enabled: true,
            distro: None,
            target: None,
            via: false,
            session: None,
            core_id: None,
            host: None,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_version() -> u32 {
    ENDPOINTS_SCHEMA_VERSION
}

/// The user-level `endpoints.json` shared by every Herdr2 surface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointsConfig {
    /// Registry schema version; defaults to [`ENDPOINTS_SCHEMA_VERSION`].
    #[serde(default = "default_version")]
    pub version: u32,
    /// All configured lines; index 0 is always the local one after [`Self::ensure_local`].
    #[serde(default)]
    pub endpoints: Vec<EndpointEntry>,
}

impl EndpointsConfig {
    /// A fresh registry with only the enabled `local` entry.
    pub fn with_local_default() -> Self {
        Self {
            version: ENDPOINTS_SCHEMA_VERSION,
            endpoints: vec![EndpointEntry::local()],
        }
    }

    /// Ensures an entry with `kind == EndpointKind::Local` sits at index 0 and
    /// is the only entry carrying its name (dedupe by name).
    pub fn ensure_local(&mut self) {
        let pos = self
            .endpoints
            .iter()
            .position(|e| e.kind == EndpointKind::Local);
        let local = match pos {
            Some(i) => self.endpoints.remove(i),
            None => EndpointEntry::local(),
        };
        self.endpoints.retain(|e| e.name != local.name);
        self.endpoints.insert(0, local);
    }

    /// The entry named `name`, if configured.
    pub fn get(&self, name: &str) -> Option<&EndpointEntry> {
        self.endpoints.iter().find(|e| e.name == name)
    }

    /// Inserts `entry`, replacing any existing entry with the same `name` in place.
    pub fn upsert(&mut self, entry: EndpointEntry) {
        match self.endpoints.iter_mut().find(|e| e.name == entry.name) {
            Some(slot) => *slot = entry,
            None => self.endpoints.push(entry),
        }
    }

    /// Removes the entry named `name`. Refuses `"local"` and any
    /// [`EndpointKind::Local`] entry, returning `false`; otherwise returns
    /// whether anything was removed.
    pub fn remove(&mut self, name: &str) -> bool {
        let Some(pos) = self.endpoints.iter().position(|e| e.name == name) else {
            return false;
        };
        if name == "local" || self.endpoints[pos].kind == EndpointKind::Local {
            return false;
        }
        self.endpoints.remove(pos);
        true
    }
}

/// Splits `<endpoint>/<rest>` against the known endpoint names, returning
/// `(endpoint, rest)`. A literal `"local"` prefix always wins; an unqualified
/// address, or one whose prefix names no known endpoint, is treated as local.
pub fn split_qualified_address<'a>(
    addr: &'a str,
    known_endpoints: &[EndpointEntry],
) -> (&'a str, &'a str) {
    let Some((prefix, rest)) = addr.split_once('/') else {
        return ("local", addr);
    };
    if prefix == "local" || known_endpoints.iter().any(|e| e.name == prefix) {
        (prefix, rest)
    } else {
        ("local", addr)
    }
}

/// Prefixes `local_addr` with `endpoint/` unless the endpoint is local (or
/// empty) or `local_addr` is already qualified with it.
pub fn qualify_address(endpoint: &str, local_addr: &str) -> String {
    let already_qualified = local_addr
        .strip_prefix(endpoint)
        .is_some_and(|rest| rest.starts_with('/'));
    if endpoint.is_empty() || endpoint == "local" || already_qualified {
        return local_addr.to_string();
    }
    format!("{endpoint}/{local_addr}")
}

/// Qualifies the address-bearing fields of a JSON record (an `agent.list` row,
/// an event payload) so a non-local endpoint's rows read `<endpoint>/<addr>`.
/// `address` is always normalized through [`qualify_address`]; `parent` only
/// when it is a non-empty string without a `/` (an already-qualified or
/// foreign-shaped parent is left untouched).
pub fn qualify_record_addresses(endpoint: &str, record: &mut serde_json::Value) {
    if endpoint.is_empty() || endpoint == "local" {
        return;
    }
    let Some(obj) = record.as_object_mut() else {
        return;
    };
    if let Some(addr) = obj.get("address").and_then(serde_json::Value::as_str) {
        let qualified = qualify_address(endpoint, addr);
        obj.insert("address".to_string(), serde_json::Value::String(qualified));
    }
    if let Some(parent) = obj.get("parent").and_then(serde_json::Value::as_str) {
        if !parent.is_empty() && !parent.contains('/') {
            let qualified = qualify_address(endpoint, parent);
            obj.insert("parent".to_string(), serde_json::Value::String(qualified));
        }
    }
}

/// Where the shared `endpoints.json` lives: `$XDG_CONFIG_HOME/herdr2/` first
/// on every platform (so `herdr-core`'s `H2_*` test and sandbox setups agree
/// with this crate), then `%APPDATA%\herdr2\` on Windows, `~/.config/herdr2/`
/// on Unix. `None` when the platform home directories cannot be determined.
pub fn default_endpoints_path() -> Option<std::path::PathBuf> {
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                std::env::var_os("APPDATA")
                    .map(std::path::PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("USERPROFILE")
                            .map(|home| std::path::PathBuf::from(home).join(r"AppData\Roaming"))
                    })
            } else {
                std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".config"))
            }
        })?;
    Some(config_dir.join("herdr2").join("endpoints.json"))
}

/// Where this session's legacy per-session `machines.json` lives:
/// `$XDG_STATE_HOME/herdr2/<session>/machines.json` (else
/// `~/.local/state/...`) on Unix, `%LOCALAPPDATA%\herdr2\<session>\machines.json`
/// on Windows. `H2_SESSION` trims to `"default"` when unset or empty.
/// `None` when the platform home directories cannot be determined.
pub fn default_legacy_machines_path() -> Option<std::path::PathBuf> {
    let session = std::env::var("H2_SESSION")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_string());
    let state_dir = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                std::env::var_os("LOCALAPPDATA")
                    .map(std::path::PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("USERPROFILE")
                            .map(|home| std::path::PathBuf::from(home).join(r"AppData\Local"))
                    })
            } else {
                std::env::var_os("HOME")
                    .map(|home| std::path::PathBuf::from(home).join(".local/state"))
            }
        })?;
    Some(state_dir.join("herdr2").join(session).join("machines.json"))
}

/// Parses a legacy `state/machines.json` array into endpoint entries,
/// skipping `temporary == true` rows. An entry is a WSL endpoint when its
/// `target` is `wsl`, `wsl:<distro>` (the distro is carried over), or a
/// `via` command starting with `wsl ` / `wsl.exe `; everything else is ssh.
/// Rows without a usable `name` or `target` are dropped.
pub fn parse_legacy_machines_json(raw: &str) -> Vec<EndpointEntry> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str(raw) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            if obj
                .get("temporary")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                return None;
            }
            let name = obj
                .get("name")
                .and_then(serde_json::Value::as_str)?
                .to_string();
            let target = obj.get("target").and_then(serde_json::Value::as_str)?;
            let via = obj
                .get("via")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let session = obj
                .get("session")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let core_id = obj
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let host = obj
                .get("host")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let (kind, distro, target) = if target == "wsl" {
                (EndpointKind::Wsl, None, None)
            } else if let Some(distro) = target.strip_prefix("wsl:") {
                (
                    EndpointKind::Wsl,
                    (!distro.is_empty()).then(|| distro.to_string()),
                    None,
                )
            } else if via && (target.starts_with("wsl ") || target.starts_with("wsl.exe ")) {
                (EndpointKind::Wsl, None, None)
            } else {
                (EndpointKind::Ssh, None, Some(target.to_string()))
            };
            Some(EndpointEntry {
                name,
                kind,
                enabled: true,
                distro,
                target,
                via,
                session,
                core_id,
                host,
            })
        })
        .collect()
}

/// Loads `endpoints_path`, migrating a legacy `machines.json` on first run.
/// An existing registry file wins outright (parse failures surface as
/// `InvalidData`); otherwise a default-with-local registry is seeded from the
/// legacy file (when given and present), persisted once it yielded entries.
pub fn load_or_migrate(
    endpoints_path: &Path,
    legacy_machines_path: Option<&Path>,
) -> std::io::Result<EndpointsConfig> {
    if endpoints_path.exists() {
        let raw = std::fs::read_to_string(endpoints_path)?;
        let mut cfg: EndpointsConfig = serde_json::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        cfg.ensure_local();
        return Ok(cfg);
    }
    let mut cfg = EndpointsConfig::with_local_default();
    let mut migrated = false;
    if let Some(legacy) = legacy_machines_path {
        if legacy.exists() {
            let raw = std::fs::read_to_string(legacy)?;
            for entry in parse_legacy_machines_json(&raw) {
                migrated = true;
                cfg.upsert(entry);
            }
        }
    }
    if migrated {
        save_atomic(endpoints_path, &cfg)?;
    }
    Ok(cfg)
}

/// Re-syncs the registry from one legacy `machines.json` snapshot: the
/// non-local entries are replaced with what the snapshot holds (parsed by
/// [`parse_legacy_machines_json`]), while a same-named existing entry's
/// `enabled` flag is preserved — a user-disabled machine stays disabled.
/// The merged registry is persisted atomically and returned.
pub fn sync_from_legacy_machines(
    endpoints_path: &Path,
    legacy_machines_raw: &str,
) -> std::io::Result<EndpointsConfig> {
    let mut cfg = if endpoints_path.exists() {
        serde_json::from_str::<EndpointsConfig>(&std::fs::read_to_string(endpoints_path)?)
            .unwrap_or_else(|_| EndpointsConfig::with_local_default())
    } else {
        EndpointsConfig::with_local_default()
    };
    let mut entries = parse_legacy_machines_json(legacy_machines_raw);
    for entry in entries.iter_mut() {
        if let Some(existing) = cfg.get(&entry.name) {
            entry.enabled = existing.enabled;
        }
    }
    cfg.endpoints.retain(|e| e.kind == EndpointKind::Local);
    for entry in entries {
        cfg.upsert(entry);
    }
    cfg.ensure_local();
    save_atomic(endpoints_path, &cfg)?;
    Ok(cfg)
}

/// Writes `cfg` pretty-printed to `endpoints_path` via a uniquely named
/// `.tmp` sibling plus `rename`, so readers never see a partial file.
pub fn save_atomic(endpoints_path: &Path, cfg: &EndpointsConfig) -> std::io::Result<()> {
    if let Some(parent) = endpoints_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let name = endpoints_path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "endpoints path has no file name",
        )
    })?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = endpoints_path.with_file_name(format!(
        "{}.tmp.{}.{nanos}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let bytes = serde_json::to_vec_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, endpoints_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A scratch directory unique to one test invocation, cleaned by the caller.
    fn scratch_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "herdr-proto-endpoints-{}-{}-{nanos}",
            std::process::id(),
            tag
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn legacy_machines() -> &'static str {
        r#"[
            {"name": "ubuntu-wsl", "target": "wsl", "via": false, "temporary": false,
             "session": null, "id": "core-a", "host": "ubuntu"},
            {"name": "wsl-24", "target": "wsl:Ubuntu-24.04", "via": false, "temporary": false,
             "session": "s1", "id": "core-b", "host": "wsl-host"},
            {"name": "sandbox", "target": "zzh@sandbox:22", "via": true, "temporary": true,
             "session": null, "id": "core-c", "host": "sandbox"},
            {"name": "devbox", "target": "zzh@10.0.0.8", "via": false, "temporary": false,
             "session": null, "id": "core-d", "host": "devbox"}
        ]"#
    }

    #[test]
    fn parses_legacy_machines_with_wsl_temporary_and_ssh() {
        let entries = parse_legacy_machines_json(legacy_machines());
        assert_eq!(entries.len(), 3);
        let by_name = |n: &str| entries.iter().find(|e| e.name == n).unwrap();

        let wsl = by_name("ubuntu-wsl");
        assert_eq!(wsl.kind, EndpointKind::Wsl);
        assert_eq!(wsl.distro, None);
        assert_eq!(wsl.core_id.as_deref(), Some("core-a"));
        assert_eq!(wsl.host.as_deref(), Some("ubuntu"));
        assert!(wsl.enabled);

        let wsl24 = by_name("wsl-24");
        assert_eq!(wsl24.kind, EndpointKind::Wsl);
        assert_eq!(wsl24.distro.as_deref(), Some("Ubuntu-24.04"));
        assert_eq!(wsl24.session.as_deref(), Some("s1"));

        let ssh = by_name("devbox");
        assert_eq!(ssh.kind, EndpointKind::Ssh);
        assert_eq!(ssh.target.as_deref(), Some("zzh@10.0.0.8"));
        assert_eq!(ssh.core_id.as_deref(), Some("core-d"));

        assert!(
            entries.iter().all(|e| e.name != "sandbox"),
            "temporary entry must be skipped"
        );
    }

    #[test]
    fn classifies_wsl_edge_shapes_and_garbage() {
        let entries = parse_legacy_machines_json(
            r#"[
                {"name": "a", "target": "wsl:"},
                {"name": "b", "target": "wsl.exe -d Debian h2 connect", "via": true},
                {"name": "c", "target": "ssh://x"},
                {"name": "no-target"}
            ]"#,
        );
        assert_eq!(entries.len(), 3);
        assert_eq!(
            entries[0],
            EndpointEntry {
                name: "a".into(),
                kind: EndpointKind::Wsl,
                distro: None,
                ..EndpointEntry::local()
            }
        );
        assert_eq!(entries[0].distro, None, "empty `wsl:` distro means default");
        assert_eq!(entries[1].kind, EndpointKind::Wsl);
        assert!(entries[1].via);
        assert_eq!(
            entries[2],
            EndpointEntry {
                name: "c".into(),
                kind: EndpointKind::Ssh,
                target: Some("ssh://x".into()),
                ..EndpointEntry::local()
            }
        );
        assert_eq!(parse_legacy_machines_json("not json at all"), Vec::new());
    }

    #[test]
    fn migrates_legacy_file_once_then_reads_registry_back() {
        let dir = scratch_dir("migrate");
        let endpoints = dir.join("endpoints.json");
        let legacy = dir.join("machines.json");
        std::fs::write(&legacy, legacy_machines()).unwrap();

        let cfg = load_or_migrate(&endpoints, Some(&legacy)).unwrap();
        assert!(
            endpoints.exists(),
            "first run must persist the migrated registry"
        );
        assert_eq!(cfg.version, ENDPOINTS_SCHEMA_VERSION);
        assert_eq!(cfg.endpoints[0].name, "local");
        assert!(cfg.get("ubuntu-wsl").is_some());
        assert!(cfg.get("devbox").is_some());
        assert!(cfg.get("sandbox").is_none());

        // Second run reads the registry file; legacy edits no longer leak in.
        std::fs::write(&legacy, r#"[{"name": "intruder", "target": "x"}]"#).unwrap();
        let again = load_or_migrate(&endpoints, Some(&legacy)).unwrap();
        assert_eq!(again, cfg);
        assert!(again.get("intruder").is_none());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn fresh_registry_without_legacy_stays_local_only() {
        let dir = scratch_dir("fresh");
        let endpoints = dir.join("endpoints.json");
        let cfg = load_or_migrate(&endpoints, None).unwrap();
        assert_eq!(cfg, EndpointsConfig::with_local_default());
        assert!(!endpoints.exists(), "nothing to migrate: no file written");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn corrupt_registry_is_invalid_data_error() {
        let dir = scratch_dir("corrupt");
        let endpoints = dir.join("endpoints.json");
        std::fs::write(&endpoints, "{ not json").unwrap();
        let err = load_or_migrate(&endpoints, None).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_local_in_registry_is_restored_at_index_zero() {
        let dir = scratch_dir("restore");
        let endpoints = dir.join("endpoints.json");
        std::fs::write(
            &endpoints,
            r#"{"version": 1, "endpoints": [{"name": "devbox", "kind": "ssh", "target": "zzh@10.0.0.8"}]}"#,
        )
        .unwrap();
        let cfg = load_or_migrate(&endpoints, None).unwrap();
        assert_eq!(cfg.endpoints[0], EndpointEntry::local());
        assert_eq!(cfg.endpoints[1].name, "devbox");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn serde_defaults_fill_optional_fields() {
        let minimal: EndpointEntry =
            serde_json::from_str(r#"{"name": "x", "kind": "ssh"}"#).unwrap();
        assert!(minimal.enabled, "enabled defaults to true");
        assert_eq!(minimal.target, None);
        assert!(!minimal.via);
        assert_eq!(minimal.distro, None);

        let disabled: EndpointEntry =
            serde_json::from_str(r#"{"name": "local", "kind": "local", "enabled": false}"#)
                .unwrap();
        assert!(!disabled.enabled, "an explicit enabled=false is preserved");

        // Omitted optional fields are not written back out.
        let json = serde_json::to_string(&minimal).unwrap();
        assert!(
            !json.contains("distro") && !json.contains("session"),
            "{json}"
        );
        assert!(!json.contains("via"), "via=false is omitted: {json}");

        let cfg: EndpointsConfig = serde_json::from_str(r#"{"endpoints": []}"#).unwrap();
        assert_eq!(cfg.version, ENDPOINTS_SCHEMA_VERSION, "version defaults");
    }

    #[test]
    fn ensure_local_moves_and_dedupes() {
        let mut cfg = EndpointsConfig {
            version: 1,
            endpoints: vec![
                EndpointEntry {
                    name: "devbox".into(),
                    kind: EndpointKind::Ssh,
                    target: Some("a@b".into()),
                    ..EndpointEntry::local()
                },
                EndpointEntry {
                    name: "mine".into(),
                    kind: EndpointKind::Local,
                    ..EndpointEntry::local()
                },
                EndpointEntry {
                    name: "mine".into(),
                    kind: EndpointKind::Ssh,
                    target: Some("dup".into()),
                    ..EndpointEntry::local()
                },
            ],
        };
        cfg.ensure_local();
        assert_eq!(cfg.endpoints[0].name, "mine");
        assert_eq!(cfg.endpoints[0].kind, EndpointKind::Local);
        assert_eq!(cfg.endpoints.len(), 2, "same-name duplicates are dropped");
        cfg.ensure_local();
        assert_eq!(cfg.endpoints[0].name, "mine", "idempotent");

        let mut empty = EndpointsConfig {
            version: 1,
            endpoints: Vec::new(),
        };
        empty.ensure_local();
        assert_eq!(empty.endpoints, vec![EndpointEntry::local()]);
    }

    #[test]
    fn upsert_and_remove_respect_local() {
        let mut cfg = EndpointsConfig::with_local_default();
        cfg.upsert(EndpointEntry {
            name: "devbox".into(),
            kind: EndpointKind::Ssh,
            target: Some("zzh@10.0.0.8".into()),
            ..EndpointEntry::local()
        });
        assert_eq!(
            cfg.get("devbox").unwrap().target.as_deref(),
            Some("zzh@10.0.0.8")
        );

        // Upserting an existing name replaces in place, order kept.
        cfg.upsert(EndpointEntry {
            name: "devbox".into(),
            kind: EndpointKind::Ssh,
            target: Some("zzh@10.0.0.9".into()),
            ..EndpointEntry::local()
        });
        assert_eq!(
            cfg.get("devbox").unwrap().target.as_deref(),
            Some("zzh@10.0.0.9")
        );
        assert_eq!(cfg.endpoints.len(), 2);
        assert_eq!(cfg.endpoints[1].name, "devbox");

        assert!(!cfg.remove("local"), "refuses local by name");
        assert!(!cfg.remove("nope"), "unknown name");
        assert!(cfg.remove("devbox"));
        assert!(cfg.get("devbox").is_none());
        assert!(!cfg.remove("devbox"), "already gone");
        assert!(cfg.get("local").is_some(), "local survives removals");
    }

    #[test]
    fn split_qualified_address_routes_by_known_names() {
        let known = parse_legacy_machines_json(legacy_machines());

        assert_eq!(split_qualified_address("local/a1", &known), ("local", "a1"));
        assert_eq!(
            split_qualified_address("local/a1", &[]),
            ("local", "a1"),
            "local needs no config"
        );
        assert_eq!(
            split_qualified_address("ubuntu-wsl/t11w", &known),
            ("ubuntu-wsl", "t11w")
        );
        assert_eq!(
            split_qualified_address("ubuntu-wsl/a/t1", &known),
            ("ubuntu-wsl", "a/t1")
        );
        assert_eq!(
            split_qualified_address("ghost/a1", &known),
            ("local", "ghost/a1"),
            "unknown prefix"
        );
        assert_eq!(
            split_qualified_address("t11w", &known),
            ("local", "t11w"),
            "unqualified"
        );
        assert_eq!(split_qualified_address("", &known), ("local", ""));
    }

    #[test]
    fn qualify_address_is_idempotent_and_local_aware() {
        assert_eq!(qualify_address("local", "a1"), "a1");
        assert_eq!(qualify_address("", "a1"), "a1");
        assert_eq!(qualify_address("ubuntu-wsl", "t11w"), "ubuntu-wsl/t11w");
        assert_eq!(
            qualify_address("ubuntu-wsl", "ubuntu-wsl/t11w"),
            "ubuntu-wsl/t11w"
        );
        assert_eq!(
            qualify_address("ubuntu-wsl", "ubuntu/t11w"),
            "ubuntu-wsl/ubuntu/t11w",
            "prefix must be exact"
        );
    }

    #[test]
    fn qualify_record_addresses_qualifies_address_and_bare_parent() {
        let mut record = json!({"address": "a1", "parent": "t0", "name": "agent"});
        qualify_record_addresses("ubuntu-wsl", &mut record);
        assert_eq!(record["address"], json!("ubuntu-wsl/a1"));
        assert_eq!(record["parent"], json!("ubuntu-wsl/t0"));
        assert_eq!(record["name"], json!("agent"));

        // Already-qualified or slash-bearing parents are left alone.
        let mut record = json!({"address": "ubuntu-wsl/a1", "parent": "ubuntu-wsl/t0"});
        qualify_record_addresses("ubuntu-wsl", &mut record);
        assert_eq!(record["address"], json!("ubuntu-wsl/a1"));
        assert_eq!(record["parent"], json!("ubuntu-wsl/t0"));

        let mut record = json!({"address": "a1", "parent": ""});
        qualify_record_addresses("ubuntu-wsl", &mut record);
        assert_eq!(record["parent"], json!(""));

        // Local and non-object records pass through untouched.
        let mut record = json!({"address": "a1", "parent": "t0"});
        qualify_record_addresses("local", &mut record);
        assert_eq!(record["address"], json!("a1"));
        let mut scalar = json!("a1");
        qualify_record_addresses("ubuntu-wsl", &mut scalar);
        assert_eq!(scalar, json!("a1"));
    }

    #[test]
    fn save_atomic_roundtrips_a_full_registry() {
        let dir = scratch_dir("roundtrip");
        let endpoints = dir.join("nested").join("endpoints.json");
        let mut cfg = EndpointsConfig::with_local_default();
        cfg.upsert(EndpointEntry {
            name: "ubuntu-wsl".into(),
            kind: EndpointKind::Wsl,
            distro: Some("Ubuntu-24.04".into()),
            ..EndpointEntry::local()
        });
        cfg.upsert(EndpointEntry {
            name: "devbox".into(),
            kind: EndpointKind::Ssh,
            target: Some("zzh@10.0.0.8".into()),
            ..EndpointEntry::local()
        });

        save_atomic(&endpoints, &cfg).unwrap();
        assert_eq!(load_or_migrate(&endpoints, None).unwrap(), cfg);
        // No `.tmp` siblings left behind.
        let leftovers: Vec<_> = std::fs::read_dir(endpoints.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn default_endpoints_path_matches_platform_layout() {
        // Shape only: the function must yield `herdr2/endpoints.json` under a
        // config dir when one of the platform env vars is present.
        let path = default_endpoints_path();
        if let Some(path) = path {
            let rendered = path.to_string_lossy().replace('\\', "/");
            assert!(rendered.ends_with("herdr2/endpoints.json"), "{rendered}");
        }
    }

    #[test]
    fn sync_from_legacy_preserves_enabled_and_prunes_removed_machines() {
        let dir = scratch_dir("sync");
        let endpoints = dir.join("endpoints.json");
        std::fs::write(
            &endpoints,
            r#"{"version": 1, "endpoints": [
                {"name": "local", "kind": "local"},
                {"name": "devbox", "kind": "ssh", "target": "zzh@10.0.0.8", "enabled": false},
                {"name": "stale", "kind": "ssh", "target": "x@y"}
            ]}"#,
        )
        .unwrap();

        let raw = r#"[
            {"name": "devbox", "target": "zzh@10.0.0.9"},
            {"name": "fresh", "target": "a@b"}
        ]"#;
        let cfg = sync_from_legacy_machines(&endpoints, raw).unwrap();
        assert_eq!(cfg.endpoints[0].name, "local");
        let devbox = cfg.get("devbox").unwrap();
        assert_eq!(
            devbox.target.as_deref(),
            Some("zzh@10.0.0.9"),
            "target follows the legacy snapshot"
        );
        assert!(
            !devbox.enabled,
            "a user-disabled machine stays disabled across syncs"
        );
        assert!(cfg.get("fresh").is_some(), "new legacy machines come in");
        assert!(
            cfg.get("stale").is_none(),
            "machines deleted from the legacy registry are removed"
        );

        // The merged registry was persisted and reads back identically.
        assert_eq!(load_or_migrate(&endpoints, None).unwrap(), cfg);

        // A fresh file (no registry yet) still works, local entry first.
        let fresh = dir.join("nested").join("endpoints.json");
        let cfg = sync_from_legacy_machines(&fresh, r#"[{"name": "w", "target": "wsl"}]"#).unwrap();
        assert_eq!(cfg.endpoints[0], EndpointEntry::local());
        assert_eq!(cfg.get("w").unwrap().kind, EndpointKind::Wsl);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn default_legacy_machines_path_matches_session_layout() {
        let path = default_legacy_machines_path();
        if let Some(path) = path {
            let rendered = path.to_string_lossy().replace('\\', "/");
            assert!(rendered.ends_with("/machines.json"), "{rendered}");
            let session = std::env::var("H2_SESSION")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let expected = session.unwrap_or_else(|| "default".into());
            assert!(
                rendered.contains(&format!("herdr2/{expected}/machines.json")),
                "{rendered}"
            );
        }
    }
}
