//! JSON-RPC handlers and schema types for the native Herdr2 IM Bot matrix (`im.*`).

use super::Ctx;
use crate::im::config::ImPlatformKind;
use crate::im::platform::{ImAccountStatus, LoginState};
use crate::im::{ImAccountPatch, ImSendResult, ImStatusResult};
use crate::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

fn default_log_lines() -> usize {
    60
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImOnParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImAccountIdParams {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImAccountAddParams {
    pub platform: ImPlatformKind,
    #[serde(flatten)]
    pub patch: ImAccountPatch,
    #[serde(default = "default_true")]
    pub auto_start: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImAccountUpdateParams {
    pub id: String,
    #[serde(flatten)]
    pub patch: ImAccountPatch,
    #[serde(default)]
    pub reconnect: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImAccountRemoveResult {
    pub removed: bool,
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImAllowlistParams {
    pub id: String,
    /// `"add"`, `"rm"`, or `"clear"`.
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImTestParams {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImTestResult {
    pub ok: bool,
    pub peer_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImSendParams {
    /// Target IM account ID (e.g. `feishu`), or omit / `"auto"` to pick an online bot (preferring Feishu).
    #[serde(default, alias = "id", alias = "account_id", skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    /// Target peer/chat ID (e.g. Feishu `oc_...` chat_id or `ou_...` open_id). Defaults to the account's last active peer.
    #[serde(default, alias = "to", alias = "peer_id", skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    /// Message text (Markdown supported; long messages are automatically split across chunks).
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImLogsParams {
    #[serde(default = "default_log_lines")]
    pub lines: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImLogsResult {
    pub path: String,
    pub lines: Vec<String>,
}

/// Whether this core forwards `im.*` to the standalone im daemon instead of
/// the in-proc runtime: true under `server.rs` (real traffic), false in
/// `Core::start` so unit/integration tests stay hermetic and in-process.
fn daemon_mode(core: Ctx<'_>) -> bool {
    core.use_im_daemon.load(std::sync::atomic::Ordering::Relaxed)
}

/// Forwards one `im.*` call to the standalone im daemon, autostarting it
/// detached when needed, and decodes the typed reply.
async fn fwd<T, P>(core: Ctx<'_>, method: &'static str, params: P) -> Result<T, RpcError>
where
    P: Serialize,
    T: serde::de::DeserializeOwned,
{
    let params =
        serde_json::to_value(&params).map_err(|e| RpcError::internal(format!("encode {method} params: {e}")))?;
    let reply = crate::im::daemon::call_daemon(&core.paths, method, params, true).await?;
    serde_json::from_value(reply).map_err(|e| RpcError::internal(format!("{method} reply from im daemon: {e}")))
}

pub(super) async fn im_status(core: Ctx<'_>, p: ImOnParams) -> Result<ImStatusResult, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.status", p).await;
    }
    Ok(core.im.status())
}

pub(super) async fn im_account_add(core: Ctx<'_>, p: ImAccountAddParams) -> Result<ImAccountStatus, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.account.add", p).await;
    }
    core.im.add_account(p.platform, p.patch, p.auto_start)
}

pub(super) async fn im_account_update(core: Ctx<'_>, p: ImAccountUpdateParams) -> Result<ImAccountStatus, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.account.update", p).await;
    }
    core.im.update_account(&p.id, p.patch, p.reconnect)
}

pub(super) async fn im_account_remove(core: Ctx<'_>, p: ImAccountIdParams) -> Result<ImAccountRemoveResult, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.account.remove", p).await;
    }
    let removed = core.im.remove_account(&p.id)?;
    Ok(ImAccountRemoveResult { removed, id: p.id })
}

pub(super) async fn im_account_start(core: Ctx<'_>, p: ImAccountIdParams) -> Result<ImAccountStatus, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.account.start", p).await;
    }
    core.im.start_account(&p.id)
}

pub(super) async fn im_account_stop(core: Ctx<'_>, p: ImAccountIdParams) -> Result<ImAccountStatus, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.account.stop", p).await;
    }
    core.im.stop_account(&p.id)
}

pub(super) async fn im_account_login(core: Ctx<'_>, p: ImAccountIdParams) -> Result<LoginState, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.account.login", p).await;
    }
    core.im.start_qr_login(&p.id)
}

pub(super) async fn im_account_login_status(core: Ctx<'_>, p: ImAccountIdParams) -> Result<LoginState, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.account.login.status", p).await;
    }
    core.im.login_status(&p.id)
}

pub(super) async fn im_account_login_cancel(core: Ctx<'_>, p: ImAccountIdParams) -> Result<LoginState, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.account.login.cancel", p).await;
    }
    core.im.cancel_login(&p.id)
}

pub(super) async fn im_account_allowlist(core: Ctx<'_>, p: ImAllowlistParams) -> Result<ImAccountStatus, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.account.allowlist", p).await;
    }
    core.im.mutate_allowlist(&p.id, &p.action, p.sender_id.as_deref())
}

pub(super) async fn im_account_test(core: Ctx<'_>, p: ImTestParams) -> Result<ImTestResult, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.account.test", p).await;
    }
    let peer_id = core.im.send_test_message(&p.id, p.text.as_deref()).await?;
    Ok(ImTestResult { ok: true, peer_id })
}

pub(super) async fn im_send(core: Ctx<'_>, p: ImSendParams) -> Result<ImSendResult, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.send", p).await;
    }
    core.im.send_message(p.account_id.as_deref(), p.peer_id.as_deref(), &p.text).await
}

pub(super) async fn im_logs(core: Ctx<'_>, p: ImLogsParams) -> Result<ImLogsResult, RpcError> {
    if daemon_mode(core) {
        return fwd(core, "im.logs", p).await;
    }
    Ok(ImLogsResult { path: core.im.paths.diagnostics_file.display().to_string(), lines: core.im.diagnostics(p.lines) })
}
