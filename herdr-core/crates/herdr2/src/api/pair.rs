//! `pair.*` JSON-RPC handlers (local + transparent `--on <machine>` remote forwarding).

use super::*;
use crate::pair::types::*;

async fn forward_if_remote<T: serde::de::DeserializeOwned>(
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

pub(super) async fn pair_config_get(core: Ctx<'_>, p: PairConfigGetParams) -> Result<PairConfig, RpcError> {
    if let Some(r) = forward_if_remote(core, p.on.as_deref(), "pair.config.get", json!({})).await? {
        return Ok(r);
    }
    Ok(core.pair.config_get())
}

pub(super) async fn pair_config_set(core: Ctx<'_>, p: PairConfigSetParams) -> Result<PairConfig, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.config.set", serde_json::to_value(&p).unwrap_or_default())
            .await?
    {
        return Ok(r);
    }
    core.pair.config_set(core.core, p)
}

pub(super) async fn pair_bind(core: Ctx<'_>, p: PairBindParams) -> Result<PairBindingView, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.bind", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.bind(core.core, p).await
}

pub(super) async fn pair_unbind(core: Ctx<'_>, p: PairUnbindParams) -> Result<PairUnbindResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.unbind", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.unbind(core.core, p).await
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

pub(super) async fn pair_dispatch(core: Ctx<'_>, p: PairDispatchParams) -> Result<PairDispatchResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.dispatch", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.dispatch(core.core, p).await
}

pub(super) async fn pair_steer(core: Ctx<'_>, p: PairSteerParams) -> Result<PairSteerResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.steer", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.steer(core.core, p).await
}

pub(super) async fn pair_diff(core: Ctx<'_>, p: PairDiffParams) -> Result<PairDiffResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.diff", serde_json::to_value(&p).unwrap_or_default()).await?
    {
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
    core.pair.merge(core.core, p).await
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
    core.pair.reject(core.core, p).await
}

pub(super) async fn pair_rollback(core: Ctx<'_>, p: PairRollbackParams) -> Result<PairRollbackResult, RpcError> {
    // A dry-run request must NEVER mutate: forwarded to remotes via the dedicated preview
    // method (a legacy remote that ignores the unknown `dryRun` flag would roll back for
    // real), and locally forced through the preview path — never falling back to a real rollback.
    if p.dry_run {
        return pair_rollback_preview(core, p).await;
    }
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.rollback", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.rollback(core.core, p).await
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

pub(super) async fn pair_reset(core: Ctx<'_>, p: PairResetParams) -> Result<PairResetResult, RpcError> {
    if let Some(r) =
        forward_if_remote(core, p.on.as_deref(), "pair.reset", serde_json::to_value(&p).unwrap_or_default()).await?
    {
        return Ok(r);
    }
    core.pair.reset(core.core, p).await
}
