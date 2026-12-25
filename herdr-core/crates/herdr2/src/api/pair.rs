//! `pair.*` JSON-RPC handlers (local + transparent `--on <machine>` remote forwarding).

use super::*;
use crate::pair::types::*;

pub(super) async fn forward_if_remote<T: serde::de::DeserializeOwned>(
    core: Ctx<'_>,
    on: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> Result<Option<T>, RpcError> {
    let Some(machine) = on.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let m = {
        let st = core.lock();
        st.machines.iter().find(|m| m.name == machine).cloned().ok_or_else(|| {
            RpcError::new("machine_unknown", format!("unknown machine {machine:?}"), "see `h2 machine ls`")
        })?
    };
    let mut forwarded = params;
    if let Some(obj) = forwarded.as_object_mut() {
        obj.remove("on");
    }
    let val = crate::remote::forward(core.core, &m, method, forwarded).await?;
    let parsed: T =
        serde_json::from_value(val).map_err(|e| RpcError::internal(format!("bad remote {method} reply: {e}")))?;
    Ok(Some(parsed))
}

fn bridge_pair(
    core: Ctx<'_>,
    kind: &str,
    main: &str,
    sub: Option<&str>,
    dispatch_id: Option<&str>,
    task_id: Option<&str>,
    payload: serde_json::Value,
) {
    let _ = core.communication.bridge_pair_event(kind, main, sub, dispatch_id, task_id, payload);
}

pub(super) async fn pair_config_get(core: Ctx<'_>, p: PairConfigGetParams) -> Result<PairConfig, RpcError> {
    if let Some(r) = forward_if_remote(core, p.on.as_deref(), "pair.config.get", json!({})).await? {
        return Ok(r);
    }
    Ok(core.pair.config_get())
}

fn requires_restricted_config(p: &PairConfigSetParams) -> bool {
    p.default_sub
        .iter()
        .chain(p.workspace_sub.iter())
        .chain(p.workspaces.iter().flat_map(|w| w.values()))
        .any(|spec| spec.active_reviewer().is_some_and(|r| r.access == PairReviewerAccess::Restricted))
}

pub(super) async fn pair_config_set_restricted(core: Ctx<'_>, p: PairConfigSetParams) -> Result<PairConfig, RpcError> {
    if !requires_restricted_config(&p) {
        return Err(RpcError::invalid_params("expected restricted reviewer defaults"));
    }
    pair_config_set(core, p).await
}

pub(super) async fn pair_bind_restricted(core: Ctx<'_>, p: PairBindParams) -> Result<PairBindingView, RpcError> {
    if !requires_restricted_bind(&p) {
        return Err(RpcError::invalid_params("expected restricted reviewer"));
    }
    pair_bind(core, p).await
}

fn requires_restricted_bind(p: &PairBindParams) -> bool {
    p.reviewer_access == Some(PairReviewerAccess::Restricted)
        || p.reviewer.as_ref().is_some_and(|r| r.access == PairReviewerAccess::Restricted)
}

pub(super) async fn pair_config_set(core: Ctx<'_>, p: PairConfigSetParams) -> Result<PairConfig, RpcError> {
    let method = if requires_restricted_config(&p) { "pair.config.set.restricted" } else { "pair.config.set" };
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), method, serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.config_set(core.core, p)
}

pub(super) async fn pair_bind(core: Ctx<'_>, p: PairBindParams) -> Result<PairBindingView, RpcError> {
    let method = if requires_restricted_bind(&p) {
        if p.reviewer_enabled == Some(false)
            || p.reviewer.as_ref().is_some_and(|r| !r.enabled || r.access != PairReviewerAccess::Restricted)
        {
            return Err(RpcError::invalid_params("conflicting restricted reviewer settings"));
        }
        "pair.bind.restricted"
    } else {
        "pair.bind"
    };
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), method, serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.bind(core.core, p).await
}

pub(super) async fn pair_unbind_keep(core: Ctx<'_>, p: PairUnbindParams) -> Result<PairUnbindResult, RpcError> {
    if p.kill_sub {
        return Err(RpcError::invalid_params("invalid parameters for pair.unbind.keep"));
    }
    pair_unbind(core, p).await
}

pub(super) async fn pair_unbind(core: Ctx<'_>, p: PairUnbindParams) -> Result<PairUnbindResult, RpcError> {
    let method = if !p.kill_sub { "pair.unbind.keep" } else { "pair.unbind" };
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), method, serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.unbind(core.core, p).await
}

pub(super) async fn pair_acknowledge(core: Ctx<'_>, p: PairAcknowledgeParams) -> Result<PairAcknowledgement, RpcError> {
    let caller = p.caller.clone();
    let notice_id = p.notice_id.clone();
    let result = core.pair.acknowledge(core.core, p)?;
    bridge_pair(
        core,
        "acknowledged",
        &caller,
        None,
        None,
        None,
        json!({"notice_id": notice_id, "acknowledged_ms": result.acknowledged_ms}),
    );
    Ok(result)
}

pub(super) async fn pair_bypass(core: Ctx<'_>, p: PairBypassParams) -> Result<PairBypassResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.bypass", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.bypass(core.core, p)
}

pub(super) async fn pair_get(core: Ctx<'_>, p: PairGetParams) -> Result<PairGetResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.get", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.get(core.core, p)
}

pub(super) async fn pair_list(core: Ctx<'_>, p: PairListParams) -> Result<PairListResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.list", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    Ok(core.pair.list(core.core))
}

pub(super) async fn pair_explore(core: Ctx<'_>, p: PairExploreParams) -> Result<PairExploreResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.explore", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.explore(core.core, p).await
}

pub(super) async fn pair_dispatch(core: Ctx<'_>, p: PairDispatchParams) -> Result<PairDispatchResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.dispatch", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    let objective = p.task.clone();
    let result = core.pair.dispatch(core.core, p).await?;
    let _ = core.communication.bridge_pair_dispatch(
        &result.main_addr,
        &result.sub_addr,
        &result.dispatch_id,
        result.task_id.as_deref(),
        &objective,
        &result.status,
        &result.summary,
    );
    Ok(result)
}

use crate::pair::mailbox::{PairMailboxParams, PairMailboxResult, PairWorkerParams};

pub(super) async fn pair_resume(
    core: Ctx<'_>,
    p: crate::pair::dialogue::PairResumeParams,
) -> Result<PairDispatchResult, RpcError> {
    let result = core.pair.resume_dialogue(core.core, p).await?;
    let _ = core.communication.bridge_pair_dispatch(
        &result.main_addr,
        &result.sub_addr,
        &result.dispatch_id,
        result.task_id.as_deref(),
        "",
        &result.status,
        &result.summary,
    );
    Ok(result)
}

pub(super) async fn pair_nudge(
    core: Ctx<'_>,
    p: crate::pair::nudge::PairNudgeParams,
) -> Result<PairDispatchResult, RpcError> {
    let target_dispatch = p.dispatch_id.clone();
    let result = core.pair.nudge_receipt(core.core, p).await?;
    bridge_pair(
        core,
        "nudged",
        &result.main_addr,
        Some(&result.sub_addr),
        Some(&result.dispatch_id),
        result.task_id.as_deref(),
        json!({"nudged_from": target_dispatch, "status": result.status}),
    );
    let _ = core.communication.bridge_pair_dispatch(
        &result.main_addr,
        &result.sub_addr,
        &result.dispatch_id,
        result.task_id.as_deref(),
        "",
        &result.status,
        &result.summary,
    );
    Ok(result)
}

pub(super) async fn pair_worker(core: Ctx<'_>, p: PairWorkerParams) -> Result<PairMailboxResult, RpcError> {
    use crate::pair::mailbox::WorkerAction;
    let action = match &p.action {
        WorkerAction::Task => "task",
        WorkerAction::Progress => "progress",
        WorkerAction::Ask => "ask",
        WorkerAction::Propose => "propose",
        WorkerAction::Blocked => "blocked",
        WorkerAction::Ack => "ack",
        WorkerAction::Inbox => "inbox",
    };
    let main = p.main.clone();
    let sub = p.caller.clone();
    let dispatch_id = p.dispatch_id.clone();
    let task_id = p.task_id.clone();
    let result = core.pair.worker_message(core.core, p).await?;
    // Committed mailbox entries are projected with their structured payload by pair::mailbox.
    if action == "task" {
        bridge_pair(
            core,
            "task",
            &main,
            Some(&sub),
            Some(&dispatch_id),
            Some(&task_id),
            json!({"action": action, "status": result.status, "cursor": result.cursor}),
        );
    }
    Ok(result)
}

pub(super) async fn pair_mailbox(core: Ctx<'_>, p: PairMailboxParams) -> Result<PairMailboxResult, RpcError> {
    use crate::pair::mailbox::MainAction;
    let action = match &p.action {
        MainAction::Inbox => "inbox",
        MainAction::Wait => "wait",
        MainAction::Reply => "reply",
    };
    let main = p.caller.clone();
    let dispatch_id = p.dispatch_id.clone();
    let result = core.pair.mailbox(core.core, p).await?;
    // A newly committed decision is projected by pair::mailbox with its structured payload.
    if action != "reply" {
        let waiting: Vec<&str> = result
            .messages
            .iter()
            .filter(|message| {
                matches!(
                    message.kind,
                    crate::pair::mailbox::MessageKind::Question
                        | crate::pair::mailbox::MessageKind::Proposal
                        | crate::pair::mailbox::MessageKind::Blocked
                )
            })
            .map(|message| message.message_id.as_str())
            .collect();
        if !waiting.is_empty() {
            bridge_pair(
                core,
                "waiting_reply",
                &main,
                None,
                Some(&dispatch_id),
                Some(&result.task_id),
                json!({"pending": result.pending, "message_ids": waiting, "status": result.status}),
            );
        }
    }
    Ok(result)
}

pub(super) async fn pair_receipt(core: Ctx<'_>, p: PairReceiptParams) -> Result<PairReceiptAck, RpcError> {
    let main = p.main.clone();
    let sub = p.caller.clone();
    let result = core.pair.record_receipt(core.core, p)?;
    bridge_pair(
        core,
        "finished",
        &main,
        Some(&sub),
        Some(&result.dispatch_id),
        None,
        json!({"task_rev": result.task_rev, "digest": result.digest}),
    );
    Ok(result)
}

pub(super) async fn pair_steer_active(core: Ctx<'_>, p: PairSteerParams) -> Result<PairSteerResult, RpcError> {
    if p.dispatch_id.as_ref().is_none_or(|id| id.trim().is_empty()) {
        return Err(RpcError::invalid_params("dispatch ID required"));
    }
    pair_steer(core, p).await
}

pub(super) async fn pair_steer(core: Ctx<'_>, p: PairSteerParams) -> Result<PairSteerResult, RpcError> {
    let method = if p.dispatch_id.is_some() { "pair.steer.active" } else { "pair.steer" };
    let dispatch_id = p.dispatch_id.clone();
    let task_id = p.revision.as_ref().and_then(|revision| revision.task_id.clone());
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), method, serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    let result = core.pair.steer(core.core, p).await?;
    bridge_pair(
        core,
        "steered",
        &result.main_addr,
        Some(&result.sub_addr),
        dispatch_id.as_deref(),
        task_id.as_deref(),
        json!({"delivered": result.delivered, "status": result.status, "task_version": result.task_version}),
    );
    Ok(result)
}

pub(super) async fn pair_inspect(core: Ctx<'_>, p: PairInspectParams) -> Result<PairInspectResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.inspect", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.inspect(core.core, p).await
}

pub(super) async fn pair_diff(core: Ctx<'_>, p: PairDiffParams) -> Result<PairDiffResult, RpcError> {
    if let Some(r) = forward_if_remote::<PairDiffResult>(
        core,
        p.on.as_deref(),
        "pair.diff",
        serde_json::to_value(&p).unwrap_or_default(),
    )
    .await?
    {
        if p.attempt && !r.attempt {
            return Err(RpcError::invalid_params("target daemon lacks attempt diffs"));
        }
        if let Some(repo) = p.external_repo.as_deref()
            && r.post_ref != format!("external:{repo}")
        {
            return Err(RpcError::invalid_params("target daemon lacks external diff support"));
        }
        return Ok(r);
    }
    core.pair.diff(core.core, p).await
}

pub(super) async fn pair_merge(core: Ctx<'_>, p: PairMergeParams) -> Result<PairMergeResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.merge", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    let result = core.pair.merge(core.core, p).await?;
    let kind = if result.merged { "merged" } else { "merge_failed" };
    bridge_pair(
        core,
        kind,
        &result.main_addr,
        None,
        Some(&result.dispatch_id),
        None,
        json!({"status": result.status, "merged": result.merged, "landed_commit": result.landed_commit, "target_branch": result.target_branch, "reason": result.reason}),
    );
    Ok(result)
}

pub(super) async fn pair_merged(core: Ctx<'_>, p: PairMergedParams) -> Result<PairMergedResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.merged", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.merged(core.core, p).await
}

pub(super) async fn pair_reject(core: Ctx<'_>, p: PairRejectParams) -> Result<PairRejectResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.reject", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    let result = core.pair.reject(core.core, p).await?;
    bridge_pair(
        core,
        "rejected",
        &result.main_addr,
        None,
        Some(&result.dispatch_id),
        None,
        json!({"status": result.status, "patch_file": result.patch_file}),
    );
    Ok(result)
}

pub(super) async fn pair_rebase(
    core: Ctx<'_>,
    p: crate::pair::types::PairRebaseParams,
) -> Result<crate::pair::types::PairRebaseResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.rebase", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.rebase(core.core, p).await
}

pub(super) async fn pair_rollback_confirmed(
    core: Ctx<'_>,
    p: PairRollbackParams,
) -> Result<PairRollbackResult, RpcError> {
    if p.expected_tree.is_none() || p.dispatch_id.is_none() || p.dry_run || p.force {
        return Err(RpcError::invalid_params("invalid parameters for pair.rollback.confirmed"));
    }
    pair_rollback(core, p).await
}

pub(super) async fn pair_rollback(core: Ctx<'_>, p: PairRollbackParams) -> Result<PairRollbackResult, RpcError> {
    // A dry-run request must NEVER mutate: forwarded to remotes via the dedicated preview
    // method (a legacy remote that ignores the unknown `dryRun` flag would roll back for
    // real), and locally forced through the preview path — never falling back to a real rollback.
    if p.dry_run {
        return pair_rollback_preview(core, p).await;
    }
    let method = if p.expected_tree.is_some() { "pair.rollback.confirmed" } else { "pair.rollback" };
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), method, serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    let result = core.pair.rollback(core.core, p).await?;
    bridge_pair(
        core,
        "rollback",
        &result.main_addr,
        None,
        Some(&result.dispatch_id),
        None,
        json!({"status": result.status, "mode": result.mode, "restored_files": result.restored_files, "restored_ref": result.restored_ref}),
    );
    Ok(result)
}

/// Preview-only variant of `pair.rollback`: forces `dry_run` and reports
/// mode/affectedFiles/conflicts/warnings with zero side effects.
pub(super) async fn pair_rollback_preview(
    core: Ctx<'_>,
    mut p: PairRollbackParams,
) -> Result<PairRollbackResult, RpcError> {
    p.dry_run = true;
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.rollback.preview", serde_json::to_value(&p).unwrap_or_default())
            .await?
    {
        return Ok(r);
    }
    core.pair.rollback(core.core, p).await
}

pub(super) async fn pair_clear(
    core: Ctx<'_>,
    p: crate::pair::context_ops::PairClearParams,
) -> Result<crate::pair::context_ops::PairClearResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.clear", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.clear(core.core, p).await
}

pub(super) async fn pair_compact(
    core: Ctx<'_>,
    p: crate::pair::context_ops::PairCompactParams,
) -> Result<crate::pair::context_ops::PairCompactResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.compact", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.compact(core.core, p).await
}

pub(super) async fn pair_reset(core: Ctx<'_>, p: PairResetParams) -> Result<PairResetResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.reset", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.reset(core.core, p).await
}

pub(super) async fn pair_takeover(core: Ctx<'_>, p: PairTakeoverParams) -> Result<PairTakeoverResult, RpcError> {
    let dispatch_id = p.dispatch_id.clone();
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.takeover", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    let result = core.pair.takeover(core.core, p).await?;
    bridge_pair(
        core,
        "takeover",
        &result.main_addr,
        None,
        dispatch_id.as_deref(),
        None,
        json!({"worktree": result.worktree, "base_commit": result.base_commit, "files": result.files.len()}),
    );
    Ok(result)
}

pub(super) async fn pair_finish(core: Ctx<'_>, p: PairFinishParams) -> Result<PairMergeResult, RpcError> {
    let method = "pair.finish";
    let task_id = p.task_id.clone();
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), method, serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    let result = core.pair.finish_takeover(core.core, p).await?;
    bridge_pair(
        core,
        "finished",
        &result.main_addr,
        None,
        Some(&result.dispatch_id),
        task_id.as_deref(),
        json!({"status": result.status, "merged": result.merged, "landed_commit": result.landed_commit}),
    );
    Ok(result)
}

pub(super) async fn pair_worktrees(core: Ctx<'_>, p: PairWorktreesParams) -> Result<PairWorktreesResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.worktrees", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    Ok(core.pair.list_worktrees(core.core))
}

pub(super) async fn pair_gc(core: Ctx<'_>, p: PairGcParams) -> Result<PairGcResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.gc", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.gc(core.core, p).await
}

pub(super) async fn pair_recovery_list(
    core: Ctx<'_>,
    p: PairRecoveryListParams,
) -> Result<PairRecoveryListResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.recovery.list", serde_json::to_value(&p).unwrap_or_default())
            .await?
    {
        return Ok(r);
    }
    core.pair.recovery_list(core.core, p).await
}

pub(super) async fn pair_recovery_inspect(
    core: Ctx<'_>,
    p: PairRecoveryInspectParams,
) -> Result<PairRecoveryInspectResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.recovery.inspect", serde_json::to_value(&p).unwrap_or_default())
            .await?
    {
        return Ok(r);
    }
    core.pair.recovery_inspect(core.core, p).await
}

pub(super) async fn pair_recovery_restore(
    core: Ctx<'_>,
    p: PairRecoveryRestoreParams,
) -> Result<PairRecoveryRestoreResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.recovery.restore", serde_json::to_value(&p).unwrap_or_default())
            .await?
    {
        return Ok(r);
    }
    core.pair.recovery_restore(core.core, p).await
}

pub(super) async fn pair_recovery_delete(
    core: Ctx<'_>,
    p: PairRecoveryDeleteParams,
) -> Result<PairRecoveryDeleteResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.recovery.delete", serde_json::to_value(&p).unwrap_or_default())
            .await?
    {
        return Ok(r);
    }
    core.pair.recovery_delete(core.core, p).await
}

pub(super) async fn pair_refs(core: Ctx<'_>, p: PairRefsParams) -> Result<PairRefsResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.refs", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.list_refs(core.core, p).await
}
