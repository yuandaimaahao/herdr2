//! Pair task lifecycle for multi-repository workspaces.
use super::isolation::{self, IsolationCtx, IsolationDecision};
use super::types::PairBinding;
use crate::rpc::RpcError;
pub(super) use crate::worktree::harness::{action, bound, diff, live};
use crate::worktree::{
    Candidate,
    harness::{create, invoke},
};
use std::path::{Path, PathBuf};
const PREFIX: &str = "herdr2-wt-harness-";

pub(super) fn managed(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(PREFIX))
}

pub(super) fn pin(iso: &IsolationCtx) -> Result<Candidate, String> {
    let p = create(&iso.repo_root, &iso.worktree_dir, Some(&iso.base_commit))?;
    if p.feature != iso.target_branch || p.repos.is_empty() {
        return Err("Harness feature or repository set changed".into());
    }
    let candidate = Candidate {
        base_commit: iso.base_commit.clone(),
        snapshot_parent: None,
        commit: p.id,
        tree: p.tree,
        target_branch: p.feature,
        changed_files: p.files,
        harness_repos: p.repos,
    };
    candidate.validate()?;
    Ok(candidate)
}

pub(super) fn retained(binding: &PairBinding, worktree_dir: PathBuf) -> Result<IsolationCtx, RpcError> {
    if worktree_dir.is_symlink() || !worktree_dir.join(".harness-worktree.json").is_file() {
        return Err(RpcError::internal("missing Harness checkout"));
    }
    Ok(IsolationCtx {
        repo_root: PathBuf::from(&binding.cwd),
        worktree_dir,
        base_commit: binding
            .active_worktree_base
            .clone()
            .ok_or_else(|| RpcError::internal("missing Harness baseline"))?,
        target_branch: binding.active_worktree_branch.clone().ok_or_else(|| RpcError::internal("missing feature"))?,
        exec_subdir: String::new(),
        notice: "Continuing in the existing isolated Harness checkout. Re-read its metadata.".into(),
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
                    "resolve the existing Harness task first",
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
        let dir = parent.canonicalize().map_err(|e| e.to_string())?.join(crate::drove::crypto::rand_id(PREFIX));
        invoke::<serde_json::Value>(root, &["worktree", "preflight", "--json"])?;
        invoke::<serde_json::Value>(root, &["worktree", "add", &dir.to_string_lossy()])?;
        let p = create(root, &dir, None).map_err(|e| format!("{}: {e}", dir.display()))?;
        if !p.files.is_empty() || p.repos.is_empty() {
            return Err(format!("unclean Harness checkout {}", dir.display()));
        }
        Ok(IsolationCtx {
            repo_root: root.to_owned(),
            worktree_dir: dir,
            base_commit: p.id,
            target_branch: p.feature,
            exec_subdir: String::new(),
            notice: "New isolated AOSP Harness task. Read .harness-worktree.json before editing.".into(),
        })
    };
    let ctx = setup().map_err(|e| {
        RpcError::new("cannot_isolate", e, "check Harness setup, feature branches and Buildlink status")
    })?;
    Ok(IsolationDecision { ctx, freshly_created: true, continuing: false })
}

pub(super) async fn preview(iso: &IsolationCtx, c: &Candidate, from: Option<&str>) -> Result<(String, bool), RpcError> {
    let iso = iso.clone();
    let c = c.clone();
    let from = from.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        if c.harness_repos.is_empty() {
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
