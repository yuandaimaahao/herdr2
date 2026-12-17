//! `gateway.*` RPC handlers for managing the remote HTTP/WebSocket gateway and paired mobile devices.

use super::{Ctx, Empty};
use crate::gateway::types::*;
use crate::rpc::RpcError;

pub(super) async fn gateway_status(core: Ctx<'_>, _: Empty) -> Result<GatewayStatus, RpcError> {
    Ok(core.gateway.status())
}

pub(super) async fn gateway_config(core: Ctx<'_>, p: GatewayConfigParams) -> Result<GatewayStatus, RpcError> {
    core.gateway.configure(core.core, p).await
}

pub(super) async fn gateway_pair(core: Ctx<'_>, p: GatewayPairParams) -> Result<GatewayPairResult, RpcError> {
    core.gateway.create_pair(core, p)
}

pub(super) async fn gateway_devices(core: Ctx<'_>, _: Empty) -> Result<GatewayDevicesResult, RpcError> {
    Ok(core.gateway.list_devices())
}

pub(super) async fn gateway_revoke(core: Ctx<'_>, p: GatewayRevokeParams) -> Result<GatewayRevokeResult, RpcError> {
    core.gateway.revoke_device(&p.device_id)
}
