//! Opt-in `goal.reviewerAccess: restricted` for Drove reviewers: a real ACP permission
//! gate plus local OS read-only mounts for the owner root, the reviewed checkout and
//! review evidence (provider roots included via the owner). The default stays `prompt`.
//! The mount assembly is factored so a strict researcher explore mode can reuse it.
use super::http::ApiErr;
use super::sandbox;
use super::types::{ReviewMode, RoleAccessMode, Run, Task};
use crate::rpc::RpcError;
use crate::runtime::Core;
use std::path::Path;

/// Reviewer access policy for a run. `prompt` keeps the historical contract-governed
/// reviewer; `restricted` denies writes at the permission gate AND the OS mount level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ReviewerAccess {
    #[default]
    Prompt,
    Restricted,
}

impl Run {
    pub(super) fn restricted_review(&self) -> bool {
        self.goal.as_ref().and_then(|g| g.reviewer_access) == Some(ReviewerAccess::Restricted)
    }

    pub(super) fn check_reviewer(&self, task: &Task) -> Result<(), ApiErr> {
        if !self.restricted_review() {
            return Ok(());
        }
        require_mounts(sandbox::sandbox_backend())?;
        if task.review.as_ref().is_some_and(|r| matches!(r.mode, Some(ReviewMode::Breaker | ReviewMode::Hybrid))) {
            return Err(ApiErr::new(
                422,
                "invalid_reviewer_access",
                format!("Task {} requires a writable breaker. Use static review with restricted access.", task.key),
            ));
        }
        Ok(())
    }
}

pub(super) fn require_mounts(backend: &str) -> Result<(), ApiErr> {
    if backend != "bwrap" {
        return Err(ApiErr::new(
            422,
            "restricted_unavailable",
            "Restricted access requires working Linux bwrap on the target host",
        ));
    }
    Ok(())
}

/// Read-only mounts a restricted reviewer session receives. `owner_root` covers the
/// repository (or provider owner) the run edits; `checkout` is the isolated delivery
/// being reviewed; `evidence` lists extra read-only material such as patch artifacts.
#[derive(Clone, Debug, Default)]
pub struct RestrictedMounts {
    pub owner_root: String,
    pub checkout: String,
    pub evidence: Vec<String>,
}

/// Pure assembly of the restricted mount list on top of an already-sandbox-wrapped
/// argv: the owner root is mounted before the checkout so a subdirectory bind protects
/// both trees, then every evidence path is mounted read-only ahead of `--`.
pub(crate) fn assemble_restricted_mounts(
    wrapped: Vec<String>,
    backend: &'static str,
    mounts: &RestrictedMounts,
) -> Result<Vec<String>, String> {
    let fail = || "cannot enforce restricted reviewer mounts".to_string();
    if backend != "bwrap" || mounts.owner_root == "/" || mounts.checkout == "/" {
        return Err(fail());
    }
    let mut wrapped = wrapped;
    let end = wrapped.iter().position(|s| s == "--").ok_or_else(fail)?;
    let checkout_mount = wrapped[..end]
        .windows(3)
        .position(|args| args == ["--ro-bind", mounts.checkout.as_str(), mounts.checkout.as_str()])
        .ok_or_else(fail)?;
    let mut prepend = vec!["--ro-bind".to_string(), mounts.owner_root.clone(), mounts.owner_root.clone()];
    for ev in &mounts.evidence {
        prepend.extend(["--ro-bind".to_string(), ev.clone(), ev.clone()]);
    }
    // Evidence and owner mounts land before the checkout bind; bwrap applies them in
    // order, so the narrower checkout bind still wins inside.
    wrapped.splice(checkout_mount..checkout_mount, prepend);
    Ok(wrapped)
}

/// Wrap a reviewer argv with the full restricted sandbox. Fails closed when the local
/// backend cannot enforce read-only mounts — the caller must abort the spawn, never
/// downgrade to prompt access.
pub(crate) fn wrap_restricted(
    core: &Core,
    argv: &[String],
    mounts: &RestrictedMounts,
) -> Result<(Vec<String>, &'static str), RpcError> {
    let (wrapped, backend) =
        sandbox::wrap_worker_argv(argv, &core.drove.paths, &mounts.checkout, RoleAccessMode::Readonly, true);
    if backend != "bwrap" {
        return Err(RpcError::invalid_params(
            "restricted reviewerAccess requires working Linux bwrap on this host; refusing prompt-only fallback",
        ));
    }
    let assembled = assemble_restricted_mounts(wrapped, backend, mounts).map_err(RpcError::invalid_params)?;
    Ok((assembled, backend))
}

/// Canonical mounts for reviewing a run delivery: the run's owner repository root
/// (provider owners included), the isolated checkout under review, and the shared
/// review-evidence directory that holds exported patch artifacts.
pub(crate) fn review_mounts(run_cwd: &str, checkout: &str) -> RestrictedMounts {
    let owner_root = crate::worktree::normalize_owner(Path::new(run_cwd))
        .map(|o| o.repo_root.to_string_lossy().into_owned())
        .unwrap_or_else(|_| run_cwd.to_string());
    // Only material that exists is mounted: a missing evidence directory must not
    // break the sandbox, and provider path roots outside the owner are covered too.
    let mut evidence = vec![];
    let patch_dir = super::review_patch::attempt_patch_dir();
    if patch_dir.is_dir() {
        evidence.push(patch_dir.to_string_lossy().into_owned());
    }
    for root in crate::worktree::provider::readonly_roots(Path::new(&owner_root)) {
        if root.is_dir() {
            evidence.push(root.to_string_lossy().into_owned());
        }
    }
    RestrictedMounts {
        checkout: Path::new(checkout).canonicalize().unwrap_or_else(|_| checkout.into()).display().to_string(),
        owner_root,
        evidence,
    }
}
