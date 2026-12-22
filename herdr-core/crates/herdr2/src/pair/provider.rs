//! Pair task lifecycle for multi-repository workspaces.
use super::isolation::{self, IsolationCtx, IsolationDecision};
use super::types::PairBinding;
use crate::rpc::RpcError;
pub(super) use crate::worktree::provider::{action, bound, check_command, diff, live, managed};
use crate::worktree::{
    Candidate,
    provider::{self as backend, create},
};
use std::path::{Path, PathBuf};

pub(super) fn pin(iso: &IsolationCtx) -> Result<Candidate, String> {
    let p = create(&iso.repo_root, &iso.worktree_dir, Some(&iso.base_commit))?;
    candidate(p, &iso.base_commit, &iso.target_branch)
}

pub(super) fn candidate(p: backend::Pin, base: &str, target: &str) -> Result<Candidate, String> {
    if p.target != target || p.repos.is_empty() {
        return Err("Provider target or repository set changed".into());
    }
    let candidate = Candidate {
        base_commit: base.to_owned(),
        snapshot_parent: None,
        commit: p.id,
        tree: p.tree,
        target_branch: p.target,
        branch: None,
        changed_files: p.files,
        provider_repos: p.repos,
        multi_repo: None,
    };
    candidate.validate()?;
    Ok(candidate)
}

// A recovery manifest can be used as a diff baseline, never as a delivery.
// Older providers still use their existing snapshot semantics.
fn can_recover(iso: &IsolationCtx) -> bool {
    backend::capabilities(&iso.repo_root).iter().any(|c| c == "recovery-manifest")
}

fn recover(iso: &IsolationCtx, expected: Option<&str>) -> Result<String, String> {
    let saved = backend::save_recovery(&iso.repo_root, &iso.base_commit, &iso.worktree_dir)?;
    if !saved.complete || !saved.uncovered.is_empty() || saved.fingerprint.is_empty() {
        return Err("incomplete Provider recovery; inspect the retained checkout".into());
    }
    if expected.is_some_and(|fp| fp != saved.fingerprint) {
        return Err("Provider checkout changed; preview discard again".into());
    }
    let id = saved.reference.ok_or("missing Provider recovery manifest")?;
    crate::worktree::require_hex_sha("recovery manifest", &id)?;
    Ok(id)
}

pub(super) fn checkpoint(iso: &IsolationCtx) -> Result<String, String> {
    if can_recover(iso) { recover(iso, None) } else { Ok(pin(iso)?.commit) }
}

pub(super) fn discard_preview(
    iso: &IsolationCtx,
    dry_run: bool,
    expected: Option<&str>,
) -> Result<(Option<String>, Vec<String>), String> {
    let recovery = can_recover(iso);
    let (fingerprint, files) = if recovery {
        let info = backend::inspect_release(&iso.repo_root, &iso.base_commit, &iso.worktree_dir)?;
        if !info.uncovered.is_empty() || info.fingerprint.is_empty() {
            return Err("uncovered Provider files; inspect the retained checkout".into());
        }
        (info.fingerprint, info.files)
    } else {
        let c = pin(iso)?;
        (c.tree, c.changed_files)
    };
    if !dry_run {
        if expected != Some(&fingerprint) {
            return Err("preview Provider discard and pass --expected-tree".into());
        }
        if recovery {
            recover(iso, expected)?;
        }
    }
    Ok((dry_run.then_some(fingerprint), files.into_iter().map(|f| f.path).collect()))
}

pub(super) fn retained(binding: &PairBinding, worktree_dir: PathBuf) -> Result<IsolationCtx, RpcError> {
    let notice = backend::checkout(Path::new(&binding.cwd), &worktree_dir).map_err(RpcError::internal)?;
    Ok(IsolationCtx {
        repo_root: PathBuf::from(&binding.cwd),
        worktree_dir,
        base_commit: binding
            .active_worktree_base
            .clone()
            .ok_or_else(|| RpcError::internal("missing Provider baseline"))?,
        target_branch: binding.active_worktree_branch.clone().ok_or_else(|| RpcError::internal("missing target"))?,
        exec_subdir: String::new(),
        notice,
        task_branch: None,
        prev_candidate: None,
        multi_repo_manifest: None,
    })
}

pub(super) fn prepare(state: &Path, b: &PairBinding, new_task: bool) -> Result<IsolationDecision, RpcError> {
    let root = Path::new(&b.cwd);
    if let Some(dir) = b.active_worktree.as_deref() {
        if !managed(Path::new(dir)) {
            return Err(RpcError::invalid_params("workspace provider changed; unbind first"));
        }
        let last = b.history.last().filter(|r| r.worktree.as_deref() == Some(dir));
        if last.is_none() || isolation::needs_resolution(b, dir) {
            if let Some(r) = last
                && (!isolation::repairable_status(&r.status) || new_task || b.review_handoff_turn.is_some())
            {
                return Err(RpcError::new(
                    "pending_candidate",
                    "resolve the existing Provider task first",
                    "merge, reject, take over or roll back the active dispatch",
                ));
            }
            return Ok(IsolationDecision {
                ctx: retained(b, dir.into())?,
                freshly_created: false,
                continuing: last.is_some(),
            });
        }
    }
    let setup = || -> Result<IsolationCtx, String> {
        let parent = isolation::worktrees_root(state);
        std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
        let dir = parent.canonicalize().map_err(|e| e.to_string())?.join(crate::crypto::rand_id(backend::PREFIX));
        backend::preflight(root)?;
        let notice = backend::prepare(root, &dir, &[])?;
        let p = create(root, &dir, None).map_err(|e| format!("{}: {e}", dir.display()))?;
        if !p.files.is_empty() || p.repos.is_empty() {
            return Err(format!("unclean Provider checkout {}", dir.display()));
        }
        Ok(IsolationCtx {
            repo_root: root.to_owned(),
            worktree_dir: dir,
            base_commit: p.id,
            target_branch: p.target,
            exec_subdir: String::new(),
            notice,
            task_branch: None,
            prev_candidate: None,
            multi_repo_manifest: None,
        })
    };
    let ctx = setup().map_err(|e| {
        let hint = if e.contains("untrusted workspace provider")
            || e.contains("untrusted session workspace provider owner")
        {
            "review the workspace provider hook, then add the owner's canonical path to the JSON array in workspace-providers.json and retry"
        } else if e.contains("missing .herdr2/workspace-provider") {
            "upgrade the workspace to provider v1 and authorize its owner in workspace-providers.json before retrying"
        } else if e.contains("provider preflight:") || e.contains("provider prepare:") {
            "resolve the workspace provider preflight/prepare error (for example finish an in-progress operation or clean the main checkout), then retry"
        } else {
            "check workspace provider configuration and availability"
        };
        RpcError::new("cannot_isolate", e, hint)
    })?;
    Ok(IsolationDecision { ctx, freshly_created: true, continuing: false })
}

pub(super) async fn preview(iso: &IsolationCtx, c: &Candidate, from: Option<&str>) -> Result<(String, bool), RpcError> {
    if c.multi_repo.is_some() {
        if from.is_some() {
            return Err(RpcError::invalid_params(
                "multi-repository candidate preview requires the previous aggregate candidate for an attempt diff",
            ));
        }
        let candidate = c.clone();
        return tokio::task::spawn_blocking(move || {
            crate::worktree::multi_repo::candidate::multi_repo_candidate_patch(&candidate, None, None)
                .map(|patch| (patch, false))
        })
        .await
        .map_err(|e| RpcError::internal(e.to_string()))?
        .map_err(RpcError::internal);
    }
    let iso = iso.clone();
    let c = c.clone();
    let from = from.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        if c.provider_repos.is_empty() {
            let mut candidate = c;
            if let Some(start) = from {
                candidate.base_commit = start;
            }
            crate::worktree::diff_patch(&iso.worktree_dir, &candidate, &[]).map(|p| (p, false))
        } else {
            diff(&iso.repo_root, &c.commit, from.as_deref(), None).map(|d| (d.patch, d.truncated))
        }
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?
    .map_err(RpcError::internal)
}

pub(super) async fn preview_multi_attempt(
    current: &Candidate,
    previous: &Candidate,
) -> Result<(String, bool), RpcError> {
    let current = current.clone();
    let previous = previous.clone();
    tokio::task::spawn_blocking(move || {
        crate::worktree::multi_repo::candidate::multi_repo_candidate_patch(&current, Some(&previous), None)
            .map(|patch| (patch, false))
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?
    .map_err(RpcError::internal)
}
