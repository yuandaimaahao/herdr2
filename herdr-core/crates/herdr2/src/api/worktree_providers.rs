//! `worktree.providers.*`: inspect and manage `workspace-providers.json`.

use super::*;
use crate::worktree::provider::allowlist::{self, WorkspaceProviderEntry};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersListParams {
    /// Inspect another machine's allowlist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersListResult {
    pub config_path: String,
    pub providers: Vec<String>,
    pub entries: Vec<WorkspaceProviderEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersAddParams {
    /// Existing workspace owner directory to authorize.
    pub path: String,
    /// Manage another machine's allowlist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersAddResult {
    pub config_path: String,
    pub added_path: String,
    pub already_present: bool,
    pub has_hook: bool,
    pub providers: Vec<String>,
    pub entries: Vec<WorkspaceProviderEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersRemoveParams {
    /// Owner path to remove from the allowlist.
    pub path: String,
    /// Manage another machine's allowlist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersRemoveResult {
    pub config_path: String,
    pub removed_path: String,
    pub removed: bool,
    pub providers: Vec<String>,
    pub entries: Vec<WorkspaceProviderEntry>,
}

pub(super) async fn providers_list(core: Ctx<'_>, p: ProvidersListParams) -> Result<ProvidersListResult, RpcError> {
    if let Some(r) = super::pair::forward_if_remote(
        core,
        p.on.as_deref(),
        "worktree.providers.list",
        serde_json::to_value(&p).unwrap_or_default(),
    )
    .await?
    {
        return Ok(r);
    }
    let config = allowlist::config_path(&core.paths);
    let out = allowlist::list(&config)?;
    Ok(ProvidersListResult {
        config_path: out.config.to_string_lossy().into_owned(),
        providers: out.providers,
        entries: out.entries,
    })
}

pub(super) async fn providers_add(core: Ctx<'_>, p: ProvidersAddParams) -> Result<ProvidersAddResult, RpcError> {
    if let Some(r) = super::pair::forward_if_remote(
        core,
        p.on.as_deref(),
        "worktree.providers.add",
        serde_json::to_value(&p).unwrap_or_default(),
    )
    .await?
    {
        return Ok(r);
    }
    let config = allowlist::config_path(&core.paths);
    let out = allowlist::add(&config, &p.path)?;
    Ok(ProvidersAddResult {
        config_path: out.config.to_string_lossy().into_owned(),
        added_path: out.added_path,
        already_present: out.already_present,
        has_hook: out.has_hook,
        providers: out.providers,
        entries: out.entries,
    })
}

pub(super) async fn providers_remove(
    core: Ctx<'_>,
    p: ProvidersRemoveParams,
) -> Result<ProvidersRemoveResult, RpcError> {
    if let Some(r) = super::pair::forward_if_remote(
        core,
        p.on.as_deref(),
        "worktree.providers.remove",
        serde_json::to_value(&p).unwrap_or_default(),
    )
    .await?
    {
        return Ok(r);
    }
    let config = allowlist::config_path(&core.paths);
    let out = allowlist::remove(&config, &p.path)?;
    Ok(ProvidersRemoveResult {
        config_path: out.config.to_string_lossy().into_owned(),
        removed_path: out.removed_path,
        removed: out.removed,
        providers: out.providers,
        entries: out.entries,
    })
}
