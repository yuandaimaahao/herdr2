//! Validate the endpoint table once, before recording any checkout route.
use super::{BTreeMap, Path, RepositoryLocation, Route};

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "."
        && value != ".."
        && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

pub(super) fn validate(route: &Route, dir: &Path, backends: bool) -> Result<(), String> {
    let mut declared = BTreeMap::new();
    let explicit = backends || !route.repository_locations.is_empty() || !route.remote_path_roots.is_empty();
    let remote = if backends { RepositoryLocation::Remote } else { RepositoryLocation::LegacyRemote };
    if !backends && (!route.repository_backends.is_empty() || !route.repository_profiles.is_empty()) {
        return Err("provider backend metadata was not negotiated".into());
    }
    for (prefix, logical) in route.path_roots.iter().chain(&route.remote_path_roots) {
        if !prefix.starts_with('/')
            || prefix.trim_matches('/').is_empty()
            || logical.is_empty()
            || logical.starts_with('/')
            || [prefix, logical]
                .iter()
                .any(|s| s.contains(['\\', '\0']) || s.split('/').any(|v| matches!(v, "." | "..")))
        {
            return Err("invalid provider path mapping".into());
        }
    }
    if explicit {
        for (location, roots) in [(RepositoryLocation::Local, &route.path_roots), (remote, &route.remote_path_roots)] {
            for (prefix, name) in roots {
                if declared.insert(name.clone(), location).is_some() {
                    return Err(format!("duplicate provider repository: {name}"));
                }
                if location == RepositoryLocation::Local {
                    let path = Path::new(prefix);
                    if path == dir || !path.starts_with(dir) || path.canonicalize().ok().as_deref() != Some(path) {
                        return Err(format!("provider local repository outside checkout: {name}"));
                    }
                }
            }
        }
        if declared.is_empty() || declared != route.repository_locations {
            return Err("provider repository locations do not match path mappings".into());
        }
    }
    if backends {
        if route.repository_backends.keys().ne(declared.keys())
            || route
                .repository_profiles
                .iter()
                .any(|(name, profile)| declared.get(name) != Some(&RepositoryLocation::Remote) || !identifier(profile))
        {
            return Err("invalid provider backend or profile mapping".into());
        }
        for (name, backend) in &route.repository_backends {
            if !identifier(backend) || (backend == "local") != (declared[name] == RepositoryLocation::Local) {
                return Err(format!("invalid provider backend for {name}"));
            }
        }
    }
    Ok(())
}
