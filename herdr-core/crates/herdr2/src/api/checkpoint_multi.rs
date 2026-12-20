//! Multi-repository checkpoint diff and rollback RPC helpers extracted from `api.rs`.

use super::*;
use crate::checkpoint::CheckpointDiff;
use crate::runtime::TargetKey;
use crate::workspace_repos::MultiRepoCheckpointMeta;

pub(super) async fn multi_repo_diff(
    from_multi: MultiRepoCheckpointMeta,
    to_multi: MultiRepoCheckpointMeta,
    from_turn: u64,
    to_turn: u64,
) -> Result<CheckpointDiff, RpcError> {
    tokio::task::spawn_blocking(move || -> Result<CheckpointDiff, String> {
        let mut files = Vec::new();
        let mut patches = Vec::new();
        for to_repo in &to_multi.repos {
            let Some(from_repo) = from_multi.repos.iter().find(|repo| repo.logical_name == to_repo.logical_name) else {
                continue;
            };
            let Some(repo) = crate::checkpoint::probe_repo(std::path::Path::new(&to_repo.root)) else {
                continue;
            };
            let diff =
                crate::checkpoint::diff_checkpoints(&repo, from_turn, to_turn, &from_repo.ref_name, &to_repo.ref_name)?;
            files.extend(diff.files.into_iter().map(|mut file| {
                file.path = format!("{}/{}", to_repo.logical_name, file.path);
                file
            }));
            if !diff.patch.trim().is_empty() {
                patches.push(prefix_multi_repo_patch(&diff.patch, &to_repo.logical_name));
            }
        }
        Ok(CheckpointDiff {
            from_turn,
            to_turn,
            from_ref: "multi-repository".into(),
            to_ref: "multi-repository".into(),
            files,
            patch: patches.join("\n"),
            truncated: false,
        })
    })
    .await
    .map_err(|e| RpcError::internal(format!("multi-repository diff task panicked: {e}")))?
    .map_err(RpcError::internal)
}

fn prefix_multi_repo_patch(patch: &str, logical_name: &str) -> String {
    patch
        .lines()
        .map(|line| {
            if let Some(rest) = line.strip_prefix("diff --git a/") {
                if let Some((left, right)) = rest.split_once(" b/") {
                    return format!("diff --git a/{logical_name}/{left} b/{logical_name}/{right}");
                }
            }
            if let Some(rest) = line.strip_prefix("--- a/") {
                return format!("--- a/{logical_name}/{rest}");
            }
            if let Some(rest) = line.strip_prefix("+++ b/") {
                return format!("+++ b/{logical_name}/{rest}");
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn multi_repo_for_turn(core: &Core, tk: TargetKey, to: u64) -> Option<MultiRepoCheckpointMeta> {
    let mut st = core.lock();
    let addr = match tk {
        TargetKey::Agent(id) => st.reg.agents.get(&id).map(|agent| agent.address.clone()),
        TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).map(|terminal| terminal.address.clone()),
    };
    addr.and_then(|addr| {
        let tc = core.target_checkpoints(&mut st, &addr);
        tc.checkpoints
            .iter()
            .find(|checkpoint| checkpoint.turn == to)
            .and_then(|checkpoint| checkpoint.multi_repo.clone())
    })
}

pub(super) async fn multi_repo_rollback(
    core: Ctx<'_>,
    p: &CheckpointRollbackParams,
    tk: TargetKey,
    multi: MultiRepoCheckpointMeta,
) -> Result<crate::checkpoint::CheckpointRollbackResult, RpcError> {
    if !p.restore_files {
        return match tk {
            TargetKey::Agent(id) => crate::acp::rollback_acp_agent(core, id, p.to, false, p.confirm).await,
            TargetKey::Terminal(id) => {
                crate::pty_adapters::rollback_pty_terminal(core, id, p.to, false, p.confirm).await
            }
        };
    }
    let live_snapshot = {
        let st = core.lock();
        crate::checkpoint_safety::snapshot_live_targets(&st)
    };
    for repo_meta in &multi.repos {
        let repo = crate::checkpoint::probe_repo(std::path::Path::new(&repo_meta.root)).ok_or_else(|| {
            RpcError::invalid_params(format!("repository `{}` is no longer a Git worktree", repo_meta.root))
        })?;
        crate::checkpoint_safety::enforce_restore_safety(&p.target, &repo, &live_snapshot, p.confirm)?;
    }
    let restore = multi.clone();
    tokio::task::spawn_blocking(move || crate::checkpoint::restore_multi_repo_checkpoint(&restore))
        .await
        .map_err(|e| RpcError::internal(format!("multi-repository restore task panicked: {e}")))?
        .map_err(RpcError::internal)?;
    let mut result = match tk {
        TargetKey::Agent(id) => crate::acp::rollback_acp_agent(core, id, p.to, false, p.confirm).await?,
        TargetKey::Terminal(id) => crate::pty_adapters::rollback_pty_terminal(core, id, p.to, false, p.confirm).await?,
    };
    result.restored_files = true;
    Ok(result)
}
