//! Harness keeps the Git objects on the machine hosting the source tree.
//! Only the owner workspace may select the executable and physical repository roots.
use super::{ChangedFile, HarnessCommit, visibility::LiveDiff};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};

pub(crate) fn bound(root: &Path) -> bool {
    root.join("bin/harness").is_file()
        && root.join("harness.json").is_file()
        && (root.join("aosp").is_symlink() || root.join(".harness-target.json").is_file())
}

pub(crate) fn supported(root: &Path) -> bool {
    bound(root) && root.join("lib/aosp_harness/candidate.py").is_file()
}

pub(crate) fn invoke<T: serde::de::DeserializeOwned>(root: &Path, args: &[&str]) -> Result<T, String> {
    if !supported(root) {
        return Err("expected an initialized AOSP Harness with candidate support".into());
    }
    let out = crate::drove::bg_std_command(root.join("bin/harness"))
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "Harness {}: {} {}",
            args[0],
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        ));
    }
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("Harness response: {e}"))?;
    if data["ok"] != true {
        return Err("Harness did not confirm success".into());
    }
    serde_json::from_value(data).map_err(|e| e.to_string())
}

#[derive(Deserialize)]
pub(crate) struct Pin {
    pub id: String,
    pub tree: String,
    pub feature: String,
    pub files: Vec<ChangedFile>,
    pub repos: BTreeMap<String, HarnessCommit>,
}

pub(crate) fn create(owner: &Path, dir: &Path, base: Option<&str>) -> Result<Pin, String> {
    let path = dir.to_string_lossy();
    let mut args = vec!["candidate", "create", "--worktree", &path];
    if let Some(id) = base {
        args.extend(["--from-id", id]);
    }
    invoke(owner, &args)
}

#[derive(Deserialize)]
struct Diff {
    files: Vec<ChangedFile>,
    patch: String,
    truncated: bool,
}

pub(crate) fn diff(root: &Path, id: &str, from: Option<&str>, path: Option<&str>) -> Result<LiveDiff, String> {
    let mut args = vec!["candidate", "diff", "--id", id];
    if let Some(base) = from {
        args.extend(["--from-id", base]);
    }
    if let Some(path) = path {
        args.extend(["--path", path]);
    }
    let d: Diff = invoke(root, &args)?;
    Ok(LiveDiff { files: d.files, patch: d.patch, truncated: d.truncated })
}

pub(crate) fn live(root: &Path, dir: &Path, base: &str, path: Option<&str>) -> Result<LiveDiff, String> {
    let dir = dir.to_string_lossy();
    let mut args = vec!["candidate", "live", "--id", base, "--worktree", &dir];
    if let Some(path) = path {
        args.extend(["--path", path]);
    }
    let d: Diff = invoke(root, &args)?;
    Ok(LiveDiff { files: d.files, patch: d.patch, truncated: d.truncated })
}

pub(crate) fn action(root: &Path, op: &str, id: &str, dir: Option<&Path>) -> Result<(), String> {
    let mut args = vec!["candidate", op, "--id", id];
    let path = dir.map(|d| d.to_string_lossy());
    if let Some(dir) = path.as_deref() {
        args.extend(["--worktree", dir]);
    }
    invoke::<serde_json::Value>(root, &args).map(|_| ())
}

#[derive(Deserialize)]
pub(crate) struct Revert {
    pub receipt: String,
    pub landed: BTreeMap<String, serde_json::Value>,
}

pub(crate) fn rollback(root: &Path, id: &str) -> Result<Revert, String> {
    invoke(root, &["candidate", "rollback", "--id", id])
}
