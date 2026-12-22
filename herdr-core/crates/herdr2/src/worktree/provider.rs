#![allow(dead_code)]
//! Workspace provider v1. Only the owner can select an executable. Worker directories
//! have an adjacent routing record, never an executable discovered by walking up.
use super::{ChangedFile, visibility::LiveDiff};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The immutable Git objects retained by a workspace provider in one source repository.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
pub struct RepositoryCommit {
    pub base: String,
    pub commit: String,
    pub tree: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<RepositoryLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RepositoryLocation {
    Local,
    Remote,
    /// Legacy wire value. New providers describe the transport separately.
    #[serde(rename = "buildlink")]
    LegacyRemote,
}

const HOOK: &str = ".herdr2/workspace-provider";
const REQUIRED: &[&str] = &[
    "preflight",
    "prepare",
    "snapshot",
    "diff",
    "live",
    "status",
    "verify",
    "merge",
    "preview-rollback",
    "rollback",
    "release",
];
pub(crate) const PREFIX: &str = "herdr2-wt-provider-";

fn declared(root: &Path) -> bool {
    root.join(HOOK).symlink_metadata().is_ok()
}

/// A regular, non-symlink `.herdr2/workspace-provider` file directly under `owner`.
pub(super) fn has_regular_hook(owner: &Path) -> bool {
    owner.join(HOOK).symlink_metadata().is_ok_and(|meta| meta.file_type().is_file())
}

fn has_canonical_hook(owner: &Path) -> bool {
    let bin = owner.join(HOOK);
    bin.is_file() && bin.canonicalize().ok().as_ref() == Some(&bin)
}

pub(crate) mod allowlist;
mod legacy;

const SESSION_PROVIDER: &str = "session_provider=v1";
const SESSION_ROUTE: &str = "session_route=v1";

/// Both session and fork checkouts carry their routing grant in Git's private directory.
/// A missing parent must never convert an external checkout into a plain Git workspace.
pub(crate) fn mark_session(
    origin: &Path,
    dir: &Path,
    base: &str,
    tag: &str,
    caps: Option<&[String]>,
) -> Result<(), String> {
    use std::io::Write;
    let owner = origin.canonicalize().map_err(|e| e.to_string())?;
    if owner.to_string_lossy().contains(['\r', '\n']) || tag.contains(['\r', '\n']) {
        return Err("invalid worktree marker fields".into());
    }
    let mut marker = format!("repo={}\nbase={base}\ncreated={tag}\n", owner.display());
    if let Some(caps) = caps {
        marker.push_str(SESSION_PROVIDER);
        marker.push('\n');
        if caps.iter().any(|c| c == "paired.route") {
            marker.push_str(SESSION_ROUTE);
            marker.push('\n');
        }
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(super::ownership_marker_path(dir)?)
        .and_then(|mut f| f.write_all(marker.as_bytes()))
        .map_err(|e| format!("failed writing worktree ownership marker: {e}"))
}

fn session_marker(root: &Path) -> Option<String> {
    if !root.join(".git").is_file() {
        return None;
    }
    let marker = super::ownership_marker_path(root).ok()?;
    if marker.is_symlink() {
        return None;
    }
    fs::read_to_string(marker).ok().filter(|s| s.lines().any(|l| l == SESSION_PROVIDER))
}

pub(crate) fn paired_session(root: &Path) -> bool {
    legacy::session(root) || session_marker(root).is_some()
}

pub(crate) fn bound(root: &Path) -> bool {
    declared(root) || legacy::retired_workspace(root) || session_marker(root).is_some()
}
pub(crate) fn managed(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        name.starts_with(PREFIX) || legacy::retained_name(&name)
    })
}
pub(crate) fn check_command(cmd: &str) -> bool {
    cmd == "provider:check"
}
pub(crate) fn marker_id(marker: &str) -> Option<&str> {
    marker.strip_prefix("provider=").filter(|id| !id.is_empty())
}

#[derive(Serialize, Deserialize)]
struct Route {
    owner: PathBuf,
    #[serde(default)]
    worker_hint: String,
    #[serde(default)]
    review_hint: String,
    #[serde(default)]
    path_roots: BTreeMap<String, String>,
    // A remote prefix is an opaque server path. Never canonicalize or mount it locally.
    #[serde(default)]
    remote_path_roots: BTreeMap<String, String>,
    #[serde(default)]
    repository_locations: BTreeMap<String, RepositoryLocation>,
    #[serde(default)]
    repository_backends: BTreeMap<String, String>,
    #[serde(default)]
    repository_profiles: BTreeMap<String, String>,
    #[serde(default)]
    rebase: bool,
    #[serde(default)]
    overlay_digest: Option<String>,
}
fn record(dir: &Path) -> PathBuf {
    dir.with_file_name(format!(".{}.workspace.json", dir.file_name().unwrap_or_default().to_string_lossy()))
}
fn route(dir: &Path) -> Option<Route> {
    serde_json::from_slice(&fs::read(record(dir)).ok()?).ok()
}
pub(crate) fn external(cwd: &str) -> bool {
    let path = Path::new(cwd);
    bound(path) || record(path).is_file()
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UntrustedProvider {
    pub owner: PathBuf,
    pub config: PathBuf,
    pub session_owner: bool,
}

fn untrusted_message(owner: &Path, config: &Path, session_owner: bool) -> String {
    let kind =
        if session_owner { "untrusted session workspace provider owner" } else { "untrusted workspace provider" };
    format!("{kind}. After reviewing the hook, add {} to the JSON array in {}", owner.display(), config.display())
}

impl UntrustedProvider {
    pub(crate) fn message(&self) -> String {
        untrusted_message(&self.owner, &self.config, self.session_owner)
    }

    /// Human message plus the trailing single-line structured blocker consumed by
    /// CLI callers and the desktop UI.
    pub(crate) fn blocked_message(&self, cwd: &Path) -> String {
        let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        let payload = json!({
            "code": "untrusted_workspace_provider",
            "cwd": cwd.to_string_lossy(),
            "owner": self.owner.to_string_lossy(),
            "config_path": self.config.to_string_lossy(),
            "session_owner": self.session_owner,
        });
        format!("{}\nWORKTREE_BLOCKED:{payload}", self.message())
    }
}

fn session_owner_marker(root: &Path, state_root: &Path) -> Result<Option<(PathBuf, String)>, String> {
    if !paired_session(root) {
        return Ok(None);
    }
    if !["sessions", "forks"].iter().any(|kind| {
        state_root.join("worktrees").join(kind).canonicalize().is_ok_and(|p| Some(p.as_path()) == root.parent())
    }) {
        return Ok(None);
    }
    let marker = super::ownership_marker_path(root)?;
    if marker.is_symlink() {
        return Err("invalid session ownership marker".into());
    }
    let contents = fs::read_to_string(marker).map_err(|e| format!("missing session ownership marker: {e}"))?;
    let parent = PathBuf::from(
        contents.lines().next().and_then(|s| s.strip_prefix("repo=")).ok_or("invalid session ownership marker")?,
    );
    Ok(Some((parent, contents)))
}

/// Detects a valid provider hook owned by `root` (or by a Core-owned
/// session/fork checkout's recorded `repo=<parent>`) that is missing from
/// `workspace-providers.json`.
pub(crate) fn untrusted_provider(root: &Path) -> Option<UntrustedProvider> {
    let paths = crate::paths::Paths::from_env().ok()?;
    untrusted_provider_with_paths(root, &paths)
}

fn untrusted_provider_with_paths(root: &Path, paths: &crate::paths::Paths) -> Option<UntrustedProvider> {
    let root = root.canonicalize().ok()?;
    let config = allowlist::config_path(paths);
    let allowed = allowlist::read_lenient(&config);
    if let Ok(Some((parent, _))) = session_owner_marker(&root, &paths.state) {
        let canonical_parent = parent.canonicalize().ok()?;
        if !has_canonical_hook(&canonical_parent) {
            return None;
        }
        let trusted = allowed.contains(&parent) && parent == canonical_parent;
        if trusted {
            return None;
        }
        return Some(UntrustedProvider { owner: canonical_parent, config, session_owner: true });
    }
    if !has_canonical_hook(&root) || allowed.contains(&root) {
        return None;
    }
    Some(UntrustedProvider { owner: root, config, session_owner: false })
}

fn trusted_hook(root: &Path) -> Result<PathBuf, String> {
    let paths = crate::paths::Paths::from_env().map_err(|e| e.message)?;
    trusted_hook_with_paths(root, &paths)
}

fn trusted_hook_with_paths(root: &Path, paths: &crate::paths::Paths) -> Result<PathBuf, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let config = allowlist::config_path(paths);
    let allowed = allowlist::read_lenient(&config);
    // Only Core-owned session checkouts may route through an authorized parent.
    // Never execute a hook or import Python modules from a derived checkout.
    let mut origin = root.clone();
    if let Some((parent, contents)) = session_owner_marker(&root, &paths.state)? {
        if !allowed.contains(&parent) || parent.canonicalize().ok().as_ref() != Some(&parent) {
            let owner = parent.canonicalize().unwrap_or(parent);
            return Err(untrusted_message(&owner, &config, true));
        }
        if !(contents.lines().any(|l| l == SESSION_ROUTE)
            || legacy::session(&root) && legacy::retired_workspace(&parent))
        {
            return Err("session owner does not support paired.route".into());
        }
        super::validate_owned_worktree(&parent, &root)?;
        origin = parent;
    }
    let bin = origin.join(HOOK);
    if !declared(&origin) {
        return Err("missing .herdr2/workspace-provider. Upgrade the workspace to provider v1 and authorize its owner before starting a new task. Preserve existing checkouts for manual recovery.".into());
    }
    if !bin.is_file() || bin.canonicalize().ok().as_ref() != Some(&bin) {
        return Err("workspace provider must be a regular owner file without symlinks".into());
    }
    if !allowed.contains(&origin) {
        return Err(untrusted_message(&origin, &config, false));
    }
    Ok(bin)
}

fn command(root: &Path, op: &str, mut params: Value) -> Result<Command, String> {
    let hook = trusted_hook(root)?;
    let owner = hook.parent().and_then(Path::parent).ok_or("invalid provider path")?;
    let mut cmd = crate::platform::bg_command(&hook);
    params["version"] = 1.into();
    params["op"] = op.into();
    let session = root.canonicalize().map_err(|e| e.to_string())?;
    if owner != session {
        // An old provider rejects this separate operation instead of silently acting on the owner.
        params = json!({"version":1,"op":"paired.route","sessionRoot":session,"request":params});
    }
    cmd.current_dir(owner).arg(params.to_string()).stdin(std::process::Stdio::null());
    Ok(cmd)
}

fn error_text(op: &str, data: &Value) -> String {
    let mut text = format!("provider {op}: {}", data["error"].as_str().unwrap_or("operation failed"));
    if let Some(id) = data["operationId"].as_str()
        && super::require_hex_sha("operation", id).is_ok()
        && !text.contains(id)
    {
        text.push_str(&format!(" (operation {id})"));
    }
    let hint = data["fix_hint"].as_str().or_else(|| data["hint"].as_str()).unwrap_or("").trim();
    if !hint.is_empty() && !text.contains(hint) {
        text.push_str(&format!(" ({hint})"));
    }
    text
}

fn decode<T: DeserializeOwned>(op: &str, bytes: &[u8]) -> Result<T, String> {
    let data: Value = serde_json::from_slice(bytes).map_err(|e| format!("provider {op}: {e}"))?;
    if data["version"] != 1 || data["op"] != op {
        return Err(format!("provider {op}: incompatible response version or operation"));
    }
    if data["ok"] != true {
        return Err(error_text(op, &data));
    }
    serde_json::from_value(data).map_err(|e| format!("provider {op}: {e}"))
}

fn call<T: DeserializeOwned>(root: &Path, op: &str, params: Value) -> Result<T, String> {
    let out = command(root, op, params)?.output().map_err(|e| format!("provider {op}: {e}"))?;
    if !out.status.success() {
        if let Ok(data) = serde_json::from_slice::<Value>(&out.stdout)
            && data["ok"] == false
        {
            return Err(decode::<Value>(op, &out.stdout).err().unwrap_or_else(|| error_text(op, &data)));
        }
        return Err(format!(
            "provider {op}: {} {}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        ));
    }
    decode(op, &out.stdout)
}

fn negotiate(root: &Path) -> Result<(), String> {
    let result: Value = call(root, "capabilities", json!({}))?;
    let ops = result["capabilities"].as_array().ok_or("missing workspace provider capabilities")?;
    for op in REQUIRED {
        if !ops.iter().any(|s| s.as_str() == Some(op)) {
            return Err(format!("workspace provider missing capability {op}"));
        }
    }
    Ok(())
}

pub(crate) fn preflight(root: &Path) -> Result<(), String> {
    negotiate(root)?;
    call::<Value>(root, "preflight", json!({})).map(drop)
}

fn mapping<T: DeserializeOwned>(data: &Value, key: &str) -> Result<BTreeMap<String, T>, String> {
    match data.get(key) {
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("invalid provider {key}: {e}")),
        None => Ok(BTreeMap::new()),
    }
}

pub(crate) fn supports_rebase(dir: &Path) -> bool {
    route(dir).is_some_and(|r| r.rebase)
}

pub(crate) fn validate_locations(dir: &Path, repos: &BTreeMap<String, RepositoryCommit>) -> Result<(), String> {
    let route = route(dir).ok_or("missing Provider route")?;
    let locations = &route.repository_locations;
    if (!locations.is_empty() && repos.len() != locations.len())
        || repos.iter().any(|(name, r)| {
            (!locations.is_empty() && !locations.contains_key(name))
                || r.location.as_ref() != locations.get(name)
                || r.backend.as_ref() != route.repository_backends.get(name)
                || r.profile.as_ref() != route.repository_profiles.get(name)
        })
    {
        return Err("Provider repository location or membership changed (including backend/profile); inspect the retained checkout".into());
    }
    Ok(())
}

mod locations;

pub(crate) fn prepare(root: &Path, dir: &Path, hints: &[String]) -> Result<String, String> {
    if dir.exists() || record(dir).exists() {
        return Err("provider destination exists".into());
    }
    let caps = capabilities(root);
    let backends = caps.iter().any(|c| c == "repository-backends");
    let mut client = vec!["repository-locations"];
    if backends {
        client.push("repository-backends");
    }
    let data: Value = call(root, "prepare", json!({"worktree":dir,"hints":hints,"clientCapabilities":client}))?;
    if !dir.is_dir() || dir.is_symlink() {
        return Err("provider did not create the requested isolated directory".into());
    }
    let mut route = Route {
        overlay_digest: None,
        owner: root.canonicalize().map_err(|e| e.to_string())?,
        worker_hint: data["workerHint"].as_str().unwrap_or_default().into(),
        review_hint: data["reviewHint"].as_str().unwrap_or_default().into(),
        rebase: caps.iter().any(|c| c == "rebase"),
        remote_path_roots: mapping(&data, "remotePathRoots")?,
        repository_locations: mapping(&data, "repositoryLocations")?,
        repository_backends: mapping(&data, "repositoryBackends")?,
        repository_profiles: mapping(&data, "repositoryProfiles")?,
        path_roots: mapping(&data, "pathRoots")?,
    };
    locations::validate(&route, dir, backends)?;
    if !route.path_roots.is_empty() || !route.remote_path_roots.is_empty() {
        // An unverifiable overlay can still be used, but cannot be automatically removed.
        route.overlay_digest = overlay_digest(dir, &route.path_roots, &[], false).ok();
    }
    let f = fs::OpenOptions::new().write(true).create_new(true).open(record(dir)).map_err(|e| e.to_string())?;
    serde_json::to_writer(f, &route).map_err(|e| e.to_string())?;
    Ok(route.worker_hint)
}

/// A provider may prepare local configuration files and symlinks around its
/// repositories. Fingerprint these without following links or reading remote roots.
/// Only descend through the checkout itself, never through a provider-supplied path.
fn overlay_digest(
    dir: &Path,
    roots: &BTreeMap<String, String>,
    files: &[ChangedFile],
    index_recovery: bool,
) -> Result<String, String> {
    let mut entries = BTreeMap::new();
    let mut stack = vec![dir.to_owned()];
    let mut budget = 16 * 1024 * 1024u64;
    while let Some(cur) = stack.pop() {
        if let Some(label) = cur.to_str().and_then(|path| roots.get(path)) {
            // Provider verification covers tracked files. Check ignored and other
            // untracked files independently, since they may be absent from the pin.
            if !cur.join(".git").is_file() || cur.join(".git").is_symlink() {
                return Err("expected a mapped Git worktree".into());
            }
            // Only a Provider explicitly preserving a separate index tree may retire staged edits.
            if !index_recovery {
                super::git(&cur, &["diff-index", "--cached", "--quiet", "HEAD", "--"], &[])?;
            }
            for path in super::git_z(&cur, &["ls-files", "-z", "--others", "--"], &[])? {
                let logical = format!("{label}/{path}");
                if !files.iter().any(|file| file.path == logical) {
                    return Err(format!("uncovered provider file: {logical}"));
                }
            }
            entries.insert(cur, "repository".to_owned());
            continue;
        }
        for entry in fs::read_dir(cur).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            budget = budget.checked_sub(meta.len()).ok_or("provider overlay too large to verify")?;
            let digest = if meta.is_symlink() {
                let target = fs::read_link(&path).map_err(|e| e.to_string())?;
                format!("link:{}", target.to_str().ok_or("invalid link path")?)
            } else if meta.is_file() {
                crate::crypto::sha256_hex(&fs::read(&path).map_err(|e| e.to_string())?)
            } else {
                return Err("unsupported provider overlay entry".into());
            };
            entries.insert(path, digest);
        }
    }
    Ok(crate::crypto::sha256_hex(&serde_json::to_vec(&entries).map_err(|e| e.to_string())?))
}

/// Return false for providers without mapped roots, which use flat file coverage instead.
pub(super) fn verify_overlay(dir: &Path, files: &[ChangedFile], index_recovery: bool) -> Result<bool, String> {
    let route = route(dir).ok_or("missing provider routing record")?;
    if route.path_roots.is_empty() && route.remote_path_roots.is_empty() {
        return Ok(false);
    }
    let expected = route.overlay_digest.ok_or("missing provider overlay baseline")?;
    if overlay_digest(dir, &route.path_roots, files, index_recovery)? != expected {
        return Err("provider overlay changed since preparation".into());
    }
    Ok(true)
}

pub(crate) fn checkout(root: &Path, dir: &Path) -> Result<String, String> {
    if !dir.is_dir() || dir.is_symlink() {
        return Err("missing provider checkout".into());
    }
    if let Some(route) = route(dir) {
        if root.canonicalize().ok() != Some(route.owner) {
            return Err("provider owner changed".into());
        }
        trusted_hook(root)?;
        return Ok(route.worker_hint);
    }
    Err("missing provider routing record. Preserve this checkout for manual recovery".into())
}

pub(crate) fn review_hint(run: &str, work: &str) -> Option<String> {
    let owner = Path::new(run);
    let r = route(Path::new(work))?;
    if r.owner != owner.canonicalize().ok()? || trusted_hook(owner).is_err() || r.review_hint.is_empty() {
        return None;
    }
    Some(r.review_hint)
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub tree_sha: Option<String>,
    pub changed_files: Vec<String>,
    pub file_hashes: BTreeMap<String, String>,
    pub patch: String,
    pub truncated: bool,
}
pub(crate) fn status(run: &str, work: &str, stat_only: bool) -> Option<Status> {
    let dir = Path::new(work);
    let root = Path::new(run);
    let saved = route(dir);
    let owner = if run == work { saved.as_ref().map_or(root, |r| r.owner.as_path()) } else { root };
    if let Some(r) = &saved
        && owner.canonicalize().ok().as_ref() != Some(&r.owner)
    {
        return None;
    }
    if owner != dir && saved.is_none() {
        return None;
    }
    let path = (owner != dir).then_some(dir);
    call(owner, "status", json!({"worktree":path,"statOnly":stat_only})).ok()
}

pub(crate) fn cleanup(root: &Path, dir: &Path) {
    if checkout(root, dir).is_ok() && call::<Value>(root, "release", json!({"worktree":dir})).is_ok() {
        let _ = fs::remove_file(record(dir));
    }
}

#[derive(Deserialize)]
pub(crate) struct Pin {
    pub id: String,
    pub tree: String,
    pub target: String,
    pub files: Vec<ChangedFile>,
    pub repos: BTreeMap<String, RepositoryCommit>,
}
pub(crate) fn create(root: &Path, dir: &Path, base: Option<&str>) -> Result<Pin, String> {
    checkout(root, dir)?;
    let pin: Pin = call(root, "snapshot", json!({"worktree":dir,"base":base}))?;
    validate_locations(dir, &pin.repos)?;
    super::require_branch_name(&pin.target)?;
    if pin.repos.is_empty() {
        return Err("provider returned no repositories".into());
    }
    for (label, sha) in [("manifest", &pin.id), ("tree", &pin.tree)] {
        super::require_hex_sha(label, sha)?
    }
    for repo in pin.repos.values() {
        super::require_hex_sha("repository base", &repo.base)?;
        super::require_hex_sha("repository commit", &repo.commit)?;
        super::require_hex_sha("repository tree", &repo.tree)?;
    }
    Ok(pin)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Rebased {
    pub status: String,
    pub base: String,
    pub candidate: Option<Pin>,
    #[serde(default)]
    pub conflict_files: Vec<String>,
}

pub(crate) fn rebase(root: &Path, dir: &Path, candidate: &super::Candidate) -> Result<Rebased, String> {
    checkout(root, dir)?;
    if !capabilities(root).iter().any(|s| s == "rebase") {
        return Err("this workspace provider does not support rebase".into());
    }
    let result: Rebased = call(
        root,
        "rebase",
        json!({
            "worktree":dir, "id":candidate.commit, "base":candidate.base_commit
        }),
    )?;
    if let Some(pin) = &result.candidate {
        validate_locations(dir, &pin.repos)?;
    }
    super::require_hex_sha("Provider base", &result.base)?;
    Ok(result)
}

#[derive(Deserialize)]
struct Diff {
    files: Vec<ChangedFile>,
    patch: String,
    truncated: bool,
}
fn read_diff(
    root: &Path,
    op: &str,
    id: &str,
    dir: Option<&Path>,
    from: Option<&str>,
    path: Option<&str>,
) -> Result<LiveDiff, String> {
    if let Some(dir) = dir {
        checkout(root, dir)?;
    }
    let d: Diff = call(root, op, json!({"id":id,"worktree":dir,"from":from,"path":path}))?;
    Ok(LiveDiff { files: d.files, patch: d.patch, truncated: d.truncated })
}
pub(crate) fn diff(root: &Path, id: &str, from: Option<&str>, path: Option<&str>) -> Result<LiveDiff, String> {
    read_diff(root, "diff", id, None, from, path)
}
pub(crate) fn live(root: &Path, dir: &Path, base: &str, path: Option<&str>) -> Result<LiveDiff, String> {
    read_diff(root, "live", base, Some(dir), None, path)
}

pub(crate) fn action(root: &Path, op: &str, id: &str, dir: Option<&Path>) -> Result<(), String> {
    if let Some(dir) = dir {
        checkout(root, dir)?;
    }
    let operation = if op == "check" { "verify" } else { op };
    call::<Value>(root, operation, json!({"id":id,"worktree":dir}))?;
    if op == "release"
        && let Some(dir) = dir
    {
        let _ = fs::remove_file(record(dir));
    }
    Ok(())
}

/// Calls the trusted provider hook (`op=verification`, routed via `paired.route` for session
/// checkouts) and returns the raw validated v1 response wrapper for evidence evaluation.
pub(crate) fn verify_evidence(root: &Path, dir: &Path, id: &str, verification: &Value) -> Result<Value, String> {
    checkout(root, dir)?;
    call(root, "verification", json!({"id": id, "worktree": dir, "verification": verification}))
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReleaseInspection {
    #[serde(default)]
    pub files: Vec<ChangedFile>,
    #[serde(default)]
    pub clean: bool,
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub uncovered: Vec<super::UncoveredPath>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecoverySave {
    #[serde(default)]
    pub complete: bool,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub uncovered: Vec<super::UncoveredPath>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReleaseIfUnchanged {
    #[serde(default)]
    pub released: bool,
    #[serde(default)]
    pub failed_repos: Vec<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

const PAIRED_REQUIRED: &[&str] = &["paired.create", "paired.status", "paired.merge", "paired.remove"];

pub(crate) fn capabilities(root: &Path) -> Vec<String> {
    if !bound(root) {
        return Vec::new();
    }
    call::<Value>(root, "capabilities", json!({}))
        .ok()
        .and_then(|v| v["capabilities"].as_array().cloned())
        .map(|arr| arr.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

pub(crate) fn paired_capabilities(root: &Path) -> Option<Vec<String>> {
    if !declared(root) || trusted_hook(root).is_err() {
        return None;
    }
    let caps = capabilities(root);
    PAIRED_REQUIRED.iter().all(|req| caps.iter().any(|c| c == req)).then_some(caps)
}

pub(crate) fn paired_supported(root: &Path) -> bool {
    paired_capabilities(root).is_some()
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct PairedCreateResult {
    #[serde(default)]
    pub worktree: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default, alias = "aosp_branch", alias = "aospBranch")]
    pub repository_branch: String,
    #[serde(default)]
    pub feature: String,
    #[serde(default)]
    pub mode: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct PairedCombinedStatus {
    #[serde(default)]
    pub state: String,
    #[serde(default, alias = "dirty_count")]
    pub dirty_count: usize,
    #[serde(default, alias = "unmerged_commits")]
    pub unmerged_commits: usize,
    #[serde(default, alias = "total_commits")]
    pub total_commits: usize,
    #[serde(default, alias = "dirty_files")]
    pub dirty_files: Vec<String>,
    #[serde(default)]
    pub commits: Vec<Value>,
    #[serde(default, alias = "parent_branch")]
    pub parent_branch: String,
    #[serde(default, alias = "wt_branch")]
    pub wt_branch: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct PairedStatusResult {
    #[serde(default)]
    pub synced: bool,
    #[serde(default, alias = "sync_issues")]
    pub sync_issues: Vec<String>,
    #[serde(default)]
    pub combined: PairedCombinedStatus,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct PairedMergeResult {
    #[serde(default)]
    pub status: String,
    #[serde(default, alias = "origin_path")]
    pub origin_path: String,
    #[serde(default, alias = "target_branch")]
    pub target_branch: String,
    #[serde(default, alias = "worktree_branch")]
    pub worktree_branch: String,
    #[serde(default, alias = "landed_commit")]
    pub landed_commit: Option<String>,
    #[serde(default)]
    pub rebased: bool,
    #[serde(default, alias = "worktree_cleaned")]
    pub worktree_cleaned: bool,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct PairedRemoveResult {
    #[serde(default)]
    pub removed: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

pub(crate) fn paired_create(
    root: &Path,
    dir: &Path,
    branch: &str,
    feature: Option<&str>,
    reuse_branch: bool,
) -> Result<PairedCreateResult, String> {
    call(
        root,
        "paired.create",
        json!({"worktree": dir, "branch": branch, "feature": feature, "reuseBranch": reuse_branch}),
    )
}

pub(crate) fn paired_status(root: &Path, dir: &Path) -> Result<PairedStatusResult, String> {
    call(root, "paired.status", json!({"worktree": dir}))
}

pub(crate) fn paired_merge(
    root: &Path,
    dir: &Path,
    cleanup: bool,
    delete_branch: bool,
) -> Result<PairedMergeResult, String> {
    call(root, "paired.merge", json!({"worktree": dir, "cleanup": cleanup, "deleteBranch": delete_branch}))
}

pub(crate) fn paired_remove(
    root: &Path,
    dir: &Path,
    force: bool,
    delete_branch: bool,
    safe_only: bool,
) -> Result<PairedRemoveResult, String> {
    call(
        root,
        "paired.remove",
        json!({"worktree": dir, "force": force, "deleteBranch": delete_branch, "safeOnly": safe_only}),
    )
}

pub(crate) fn inspect_release(root: &Path, id: &str, dir: &Path) -> Result<ReleaseInspection, String> {
    checkout(root, dir)?;
    call(root, "inspect-release", json!({"id": id, "worktree": dir}))
}

pub(crate) fn save_recovery(root: &Path, id: &str, dir: &Path) -> Result<RecoverySave, String> {
    checkout(root, dir)?;
    call(root, "save-recovery", json!({"id": id, "worktree": dir}))
}

pub(crate) fn release_if_unchanged(
    root: &Path,
    id: &str,
    dir: &Path,
    expected_fingerprint: &str,
) -> Result<ReleaseIfUnchanged, String> {
    checkout(root, dir)?;
    let res: ReleaseIfUnchanged = call(
        root,
        "release-if-unchanged",
        json!({"id": id, "worktree": dir, "expectedFingerprint": expected_fingerprint}),
    )?;
    if res.released && res.failed_repos.is_empty() {
        let _ = fs::remove_file(record(dir));
    }
    Ok(res)
}
#[derive(Deserialize)]
pub(crate) struct Revert {
    pub receipt: String,
    pub landed: BTreeMap<String, Value>,
}
pub(crate) fn rollback(root: &Path, id: &str) -> Result<Revert, String> {
    call(root, "rollback", json!({"id":id}))
}

pub(crate) fn external_roots(dir: &Path) -> Vec<(String, String)> {
    let Some(r) = route(dir) else { return vec![] };
    if trusted_hook(&r.owner).is_err() {
        return vec![];
    }
    let mut roots: Vec<_> = r.path_roots.into_iter().collect();
    roots.sort_by_key(|r| std::cmp::Reverse(r.0.len()));
    roots
}

#[cfg_attr(not(any(target_os = "linux", target_os = "macos", test)), allow(dead_code))]
pub(crate) fn readonly_roots(dir: &Path) -> Vec<PathBuf> {
    // Read-only sandboxes also protect directories reached via top-level symlinks.
    let links = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_symlink()))
        .map(|e| e.path());
    let mapped = route(dir).into_iter().flat_map(|r| r.path_roots.into_keys()).map(PathBuf::from);
    let mut roots = Vec::new();
    for path in links.chain(mapped) {
        if let Ok(target) = path.canonicalize()
            && target.is_dir()
            && target.parent().is_some()
            && !target.starts_with(dir)
            && !roots.contains(&target)
        {
            roots.push(target)
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_replies_preserve_provider_hint() {
        let id = "ad".repeat(32);
        let interrupted = json!({"version":1,"op":"merge","ok":false,"error":"interrupted","operationId":id});
        let message = decode::<Value>("merge", &serde_json::to_vec(&interrupted).unwrap()).unwrap_err();
        assert!(message.contains(&id));
        let fix = decode::<Value>(
            "merge",
            br#"{"version":1,"op":"merge","ok":false,"error":"dirty_main","fix_hint":"commit or stash owner edits"}"#,
        )
        .unwrap_err();
        assert!(fix.contains("dirty_main") && fix.contains("commit or stash owner edits"), "{fix}");
        let hint = decode::<Value>(
            "merge",
            br#"{"version":1,"op":"merge","ok":false,"error":"dirty_main","hint":"clean the main tree"}"#,
        )
        .unwrap_err();
        assert!(hint.contains("clean the main tree"), "{hint}");
    }

    #[test]
    fn replies_must_confirm_requested_operation_and_version() {
        for invalid in [
            r#"{"ok":true,"version":2,"op":"merge"}"#,
            r#"{"ok":true,"version":1,"op":"verify"}"#,
            r#"{"ok":false,"version":1,"op":"merge"}"#,
            r#"{"version":1,"op":"merge"}"#,
            r#"{"version":1,"op":"merge","ok":true} {}"#,
        ] {
            assert!(decode::<Value>("merge", invalid.as_bytes()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn old_candidate_records_retain_repository_identity() {
        let base = "1".repeat(40);
        let commit = "2".repeat(40);
        let tree = "3".repeat(40);
        let data = json!({"harnessRepos":{"doc":{"base":base,"commit":commit,"tree":tree}},
                        "baseCommit":"0".repeat(64),"commit":"1".repeat(64),"tree":"2".repeat(64),
                        "targetBranch":"main","changedFiles":[]});
        let parsed: super::super::Candidate = serde_json::from_value(data).unwrap();
        parsed.validate().unwrap();
        let value = serde_json::to_value(parsed).unwrap();
        assert_eq!(value["providerRepos"]["doc"]["commit"], commit);
        assert!(value.get("harnessRepos").is_none());
        assert_eq!(marker_id("harness=old"), None);
        assert!(managed(Path::new("herdr2-wt-harness-old")));
        assert!(!check_command("harness:check"));
        assert!(check_command("provider:check"));
    }

    #[test]
    fn paired_provider_responses_decode_snake_and_camel_case() {
        let created: PairedCreateResult = decode(
            "paired.create",
            br#"{"version":1,"op":"paired.create","ok":true,"worktree":"/wt/a","branch":"feat-a","aosp_branch":"feat-a","feature":"dev-sidebar","mode":"local"}"#,
        )
        .unwrap();
        assert_eq!(created.branch, "feat-a");
        assert_eq!(created.repository_branch, "feat-a");
        assert_eq!(created.feature, "dev-sidebar");

        let status: PairedStatusResult = decode(
            "paired.status",
            br#"{"version":1,"op":"paired.status","ok":true,"synced":false,"sync_issues":["missing system/sepolicy"],"combined":{"state":"unmerged","dirty_count":2,"unmerged_commits":1,"total_commits":1,"dirty_files":["M frameworks/base/A.java"],"commits":[{"hash":"abc1234","subject":"fix"}],"parent_branch":"main","wt_branch":"feat-a"}}"#,
        )
        .unwrap();
        assert!(!status.synced);
        assert_eq!(status.sync_issues, vec!["missing system/sepolicy"]);
        assert_eq!(status.combined.dirty_count, 2);
        assert_eq!(status.combined.unmerged_commits, 1);
        assert_eq!(status.combined.dirty_files, vec!["M frameworks/base/A.java"]);

        let merged: PairedMergeResult = decode(
            "paired.merge",
            br#"{"version":1,"op":"paired.merge","ok":true,"status":"merged","origin_path":"/h","target_branch":"main","worktree_branch":"feat-a","landed_commit":"1111111111111111111111111111111111111111","rebased":true,"worktree_cleaned":false,"files":[]}"#,
        )
        .unwrap();
        assert_eq!(merged.status, "merged");
        assert!(merged.rebased);
        assert_eq!(merged.landed_commit.as_deref(), Some("1111111111111111111111111111111111111111"));

        let removed: PairedRemoveResult = decode(
            "paired.remove",
            br#"{"version":1,"op":"paired.remove","ok":true,"removed":false,"reason":"dirty aosp repo"}"#,
        )
        .unwrap();
        assert!(!removed.removed);
        assert_eq!(removed.reason.as_deref(), Some("dirty aosp repo"));
    }

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn temp_paths(tag: &str) -> (PathBuf, crate::paths::Paths) {
        let root = crate::test_tmp().join(format!("h2-provider-trust-{tag}-{}", crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.join("state"),
            config: root.join("config/herdr2/config.toml"),
        };
        fs::create_dir_all(&paths.state).unwrap();
        fs::create_dir_all(paths.config.parent().unwrap()).unwrap();
        (root, paths)
    }

    fn owner_with_hook(root: &Path, name: &str) -> PathBuf {
        let owner = root.join(name);
        fs::create_dir_all(owner.join(".herdr2")).unwrap();
        fs::write(owner.join(".herdr2/workspace-provider"), "#!/bin/sh\nexit 0\n").unwrap();
        owner
    }

    #[test]
    fn untrusted_provider_reports_direct_owner_and_turns_trusted_after_add() {
        let (root, paths) = temp_paths("direct");
        let owner = owner_with_hook(&root, "owner");
        let canonical = owner.canonicalize().unwrap();
        let config = allowlist::config_path(&paths);

        let err = trusted_hook_with_paths(&owner, &paths).unwrap_err();
        assert!(err.contains("untrusted workspace provider"), "{err}");
        assert!(err.contains(&format!("add {}", canonical.display())), "{err}");
        assert!(err.contains(&config.display().to_string()), "{err}");

        let untrusted = untrusted_provider_with_paths(&owner, &paths).expect("untrusted");
        assert_eq!(untrusted.owner, canonical);
        assert_eq!(untrusted.config, config);
        assert!(!untrusted.session_owner);
        let blocked = untrusted.blocked_message(&owner);
        let payload: Value = serde_json::from_str(blocked.split_once("WORKTREE_BLOCKED:").unwrap().1).unwrap();
        assert_eq!(payload["code"], "untrusted_workspace_provider");
        assert_eq!(payload["owner"], canonical.to_string_lossy().as_ref());
        assert_eq!(payload["config_path"], config.to_string_lossy().as_ref());
        assert_eq!(payload["session_owner"], false);
        assert!(payload["cwd"].is_string(), "{payload}");

        allowlist::add(&config, owner.to_str().unwrap()).unwrap();
        assert!(trusted_hook_with_paths(&owner, &paths).is_ok());
        assert!(untrusted_provider_with_paths(&owner, &paths).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn untrusted_provider_detects_session_checkout_owner() {
        let (root, paths) = temp_paths("session");
        let owner = owner_with_hook(&root, "owner");
        git_in(&owner, &["init", "-b", "main"]);
        git_in(&owner, &["config", "user.name", "Test"]);
        git_in(&owner, &["config", "user.email", "test@example.com"]);
        fs::write(owner.join("f.txt"), "base\n").unwrap();
        git_in(&owner, &["add", "-A"]);
        git_in(&owner, &["commit", "-m", "init"]);
        let base = git_in(&owner, &["rev-parse", "HEAD"]);
        let canonical_owner = owner.canonicalize().unwrap();

        let sessions = paths.state.join("worktrees/sessions");
        fs::create_dir_all(&sessions).unwrap();
        let wt = sessions.join("checkout");
        let owner_arg = canonical_owner.to_string_lossy().into_owned();
        let wt_arg = wt.to_string_lossy().into_owned();
        git_in(&owner, &["worktree", "add", "-b", "herdr2/session/test", &wt_arg, &base]);
        let marker_dir = PathBuf::from(git_in(&wt, &["rev-parse", "--absolute-git-dir"]));
        fs::write(
            marker_dir.join(super::super::OWNERSHIP_MARKER),
            format!(
                "repo={}\nbase={base}\ncreated=test\n{}\n{SESSION_ROUTE}\n",
                canonical_owner.display(),
                SESSION_PROVIDER
            ),
        )
        .unwrap();

        let err = trusted_hook_with_paths(&wt, &paths).unwrap_err();
        assert!(err.starts_with("untrusted session workspace provider owner"), "{err}");
        assert!(err.contains(&format!("add {}", canonical_owner.display())), "{err}");
        assert!(err.contains(&allowlist::config_path(&paths).display().to_string()), "{err}");

        let untrusted = untrusted_provider_with_paths(&wt, &paths).expect("untrusted session");
        assert_eq!(untrusted.owner, canonical_owner);
        assert_eq!(untrusted.config, allowlist::config_path(&paths));
        assert!(untrusted.session_owner);
        let payload: Value =
            serde_json::from_str(untrusted.blocked_message(&wt).split_once("WORKTREE_BLOCKED:").unwrap().1).unwrap();
        assert_eq!(payload["session_owner"], true);

        allowlist::add(&allowlist::config_path(&paths), &owner_arg).unwrap();
        assert!(trusted_hook_with_paths(&wt, &paths).is_ok());
        assert!(untrusted_provider_with_paths(&wt, &paths).is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
