//! `workspace-providers.json`: read, validate and atomically update the
//! external workspace provider owner allowlist.

use crate::paths::Paths;
use crate::rpc::RpcError;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const FILE_NAME: &str = "workspace-providers.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceProviderEntry {
    pub path: String,
    pub exists: bool,
    pub has_hook: bool,
    pub canonical_path: Option<String>,
    pub is_canonical: bool,
}

#[derive(Debug)]
pub(crate) struct ListOutcome {
    pub config: PathBuf,
    pub providers: Vec<String>,
    pub entries: Vec<WorkspaceProviderEntry>,
}

#[derive(Debug)]
pub(crate) struct AddOutcome {
    pub config: PathBuf,
    pub added_path: String,
    pub already_present: bool,
    pub has_hook: bool,
    pub providers: Vec<String>,
    pub entries: Vec<WorkspaceProviderEntry>,
}

#[derive(Debug)]
pub(crate) struct RemoveOutcome {
    pub config: PathBuf,
    pub removed_path: String,
    pub removed: bool,
    pub providers: Vec<String>,
    pub entries: Vec<WorkspaceProviderEntry>,
}

pub(crate) fn config_path(paths: &Paths) -> PathBuf {
    paths.config.with_file_name(FILE_NAME)
}

/// Existing trust-check read: fail closed to an empty allowlist when the file
/// is absent, unreadable, or malformed. CRUD operations use [`read_strict`].
pub(crate) fn read_lenient(config: &Path) -> Vec<PathBuf> {
    fs::read(config).ok().and_then(|bytes| serde_json::from_slice::<Vec<PathBuf>>(&bytes).ok()).unwrap_or_default()
}

fn config_error(config: &Path, message: String) -> RpcError {
    RpcError::new("config", message, format!("fix or remove {}", config.display()))
}

fn read_strict(config: &Path) -> Result<Vec<String>, RpcError> {
    let bytes = match fs::read(config) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(config_error(config, format!("cannot read {}: {e}", config.display()))),
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| config_error(config, format!("{} is not valid JSON: {e}", config.display())))?;
    let items = value
        .as_array()
        .ok_or_else(|| config_error(config, format!("{} must be a JSON array of path strings", config.display())))?;
    let mut providers = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(path) = item.as_str() else {
            return Err(config_error(config, format!("{}[{index}] must be a string path", config.display())));
        };
        providers.push(path.to_owned());
    }
    Ok(providers)
}

fn write_strict(config: &Path, providers: &[String]) -> Result<(), RpcError> {
    let write_error =
        |message: String| RpcError::new("internal", message, format!("check permissions on {}", config.display()));
    if let Some(parent) = config.parent() {
        crate::platform::private_dir(parent)
            .map_err(|e| write_error(format!("cannot create {}: {e}", parent.display())))?;
    }
    let mut bytes = serde_json::to_vec_pretty(providers)
        .map_err(|e| write_error(format!("cannot serialize {}: {e}", config.display())))?;
    bytes.push(b'\n');
    let name = config.file_name().and_then(|n| n.to_str()).unwrap_or(FILE_NAME);
    let tmp = config.with_file_name(format!(".{name}.{}.tmp", crate::platform::random_hex()));
    let _ = fs::remove_file(&tmp);
    let mut file = crate::platform::private_file(&tmp)
        .map_err(|e| write_error(format!("cannot create {}: {e}", tmp.display())))?;
    if let Err(e) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(write_error(format!("cannot write {}: {e}", tmp.display())));
    }
    drop(file);
    fs::rename(&tmp, config).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        write_error(format!("cannot replace {}: {e}", config.display()))
    })
}

fn entry(path: &str) -> WorkspaceProviderEntry {
    let target = Path::new(path);
    let canonical = target.canonicalize().ok();
    let canonical_path = canonical.as_ref().map(|p| p.to_string_lossy().into_owned());
    WorkspaceProviderEntry {
        path: path.to_owned(),
        exists: target.is_dir(),
        has_hook: super::has_regular_hook(target),
        is_canonical: canonical_path.as_deref() == Some(path),
        canonical_path,
    }
}

fn entries(providers: &[String]) -> Vec<WorkspaceProviderEntry> {
    providers.iter().map(|p| entry(p)).collect()
}

fn clean_path(raw: &str) -> Result<&str, RpcError> {
    let path = raw.trim();
    if path.is_empty() {
        return Err(RpcError::invalid_params("workspace provider path must not be empty"));
    }
    Ok(path)
}

fn same_provider(existing: &str, trimmed: &str, canonical: &Path) -> bool {
    if existing == trimmed || Path::new(existing) == canonical {
        return true;
    }
    Path::new(existing).canonicalize().ok().as_deref() == Some(canonical)
}

pub(crate) fn list(config: &Path) -> Result<ListOutcome, RpcError> {
    let providers = read_strict(config)?;
    let entries = entries(&providers);
    Ok(ListOutcome { config: config.to_path_buf(), providers, entries })
}

pub(crate) fn add(config: &Path, raw: &str) -> Result<AddOutcome, RpcError> {
    let trimmed = clean_path(raw)?;
    let target = Path::new(trimmed);
    if !target.is_dir() {
        return Err(RpcError::invalid_params(format!(
            "workspace provider path is not an existing directory: {trimmed}"
        )));
    }
    let canonical = target
        .canonicalize()
        .map_err(|e| RpcError::invalid_params(format!("cannot resolve workspace provider path {trimmed}: {e}")))?;
    let added_path = canonical.to_string_lossy().into_owned();
    let mut providers = read_strict(config)?;
    let already_present = providers.iter().any(|p| same_provider(p, trimmed, &canonical));
    if !already_present {
        providers.push(added_path.clone());
        write_strict(config, &providers)?;
    }
    let entries = entries(&providers);
    let has_hook = super::has_regular_hook(&canonical);
    Ok(AddOutcome { config: config.to_path_buf(), added_path, already_present, has_hook, providers, entries })
}

pub(crate) fn remove(config: &Path, raw: &str) -> Result<RemoveOutcome, RpcError> {
    let trimmed = clean_path(raw)?;
    let canonical = Path::new(trimmed).canonicalize().ok();
    let providers = read_strict(config)?;
    let mut kept = Vec::with_capacity(providers.len());
    let mut removed_path = None;
    for provider in providers {
        let matches = provider == trimmed
            || canonical.as_deref().is_some_and(|canonical| {
                Path::new(&provider) == canonical
                    || Path::new(&provider).canonicalize().ok().as_deref() == Some(canonical)
            });
        if matches {
            if removed_path.is_none() {
                removed_path = Some(provider);
            }
        } else {
            kept.push(provider);
        }
    }
    let removed = removed_path.is_some();
    if removed {
        write_strict(config, &kept)?;
    }
    let removed_path = removed_path.unwrap_or_else(|| trimmed.to_owned());
    let entries = entries(&kept);
    Ok(RemoveOutcome { config: config.to_path_buf(), removed_path, removed, providers: kept, entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config(tag: &str) -> (PathBuf, PathBuf) {
        let root = crate::test_tmp().join(format!("h2-providers-{tag}-{}", crate::platform::random_hex()));
        let config = root.join("herdr2/workspace-providers.json");
        (root, config)
    }

    fn dir_with_hook(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(dir.join(".herdr2")).unwrap();
        fs::write(dir.join(".herdr2/workspace-provider"), "#!/bin/sh\n").unwrap();
        dir
    }

    #[test]
    fn list_missing_is_empty_and_add_writes_pretty_0600() {
        let (root, config) = temp_config("add");
        let listed = list(&config).unwrap();
        assert!(listed.providers.is_empty() && listed.entries.is_empty());
        let owner = dir_with_hook(&root, "owner");
        let added = add(&config, owner.to_str().unwrap()).unwrap();
        let canonical = owner.canonicalize().unwrap().to_string_lossy().into_owned();
        assert_eq!(added.added_path, canonical);
        assert!(!added.already_present);
        assert!(added.has_hook);
        assert_eq!(added.providers, vec![canonical.clone()]);
        assert_eq!(added.entries[0].canonical_path.as_deref(), Some(canonical.as_str()));
        assert!(added.entries[0].is_canonical && added.entries[0].exists && added.entries[0].has_hook);
        let text = fs::read_to_string(&config).unwrap();
        assert!(text.ends_with("]\n"));
        assert!(text.contains("\n  \""), "{text}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&config).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "allowlist must stay private");
        }
        let again = add(&config, &format!("{}/", owner.to_str().unwrap())).unwrap();
        assert!(again.already_present);
        assert_eq!(again.providers, vec![canonical]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn add_canonicalizes_symlinks_preserves_order_and_rejects_bad_input() {
        let (root, config) = temp_config("order");
        let first = dir_with_hook(&root, "first");
        let second = dir_with_hook(&root, "second");
        let link = root.join("linked");
        std::os::unix::fs::symlink(&second, &link).unwrap();
        add(&config, first.to_str().unwrap()).unwrap();
        let added = add(&config, link.to_str().unwrap()).unwrap();
        let canonical_second = second.canonicalize().unwrap().to_string_lossy().into_owned();
        assert_eq!(added.added_path, canonical_second);
        assert_eq!(added.providers.len(), 2);
        assert_eq!(added.providers[0], first.canonicalize().unwrap().to_string_lossy());
        assert_eq!(added.providers[1], canonical_second);
        assert!(add(&config, "   ").is_err());
        assert!(add(&config, root.join("missing").to_str().unwrap()).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_config_is_explicit_and_never_overwritten() {
        let (root, config) = temp_config("broken");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        for bad in ["[1,", "{\"a\":1}", "[\"ok\", 2]", "[null]"] {
            fs::write(&config, bad).unwrap();
            let err = list(&config).unwrap_err();
            assert_eq!(err.kind, "config", "{bad}");
            assert!(add(&config, root.to_str().unwrap()).is_err(), "{bad}");
            assert!(remove(&config, "/x").is_err(), "{bad}");
            assert_eq!(fs::read_to_string(&config).unwrap(), bad, "must preserve corrupted file");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn remove_matches_exact_or_canonical_and_preserves_order() {
        let (root, config) = temp_config("remove");
        let first = dir_with_hook(&root, "first");
        let second = dir_with_hook(&root, "second");
        add(&config, first.to_str().unwrap()).unwrap();
        add(&config, second.to_str().unwrap()).unwrap();
        let canonical_first = first.canonicalize().unwrap().to_string_lossy().into_owned();
        let canonical_second = second.canonicalize().unwrap().to_string_lossy().into_owned();
        let link = root.join("remove-link");
        std::os::unix::fs::symlink(&first, &link).unwrap();
        let removed = remove(&config, link.to_str().unwrap()).unwrap();
        assert!(removed.removed);
        assert_eq!(removed.removed_path, canonical_first);
        assert_eq!(removed.providers, vec![canonical_second.clone()]);
        let none = remove(&config, &canonical_second).unwrap();
        assert!(none.removed);
        assert!(none.providers.is_empty());
        let missing = remove(&config, "/not/here").unwrap();
        assert!(!missing.removed);
        assert!(!missing.removed_path.is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
