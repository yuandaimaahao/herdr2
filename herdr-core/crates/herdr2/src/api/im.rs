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

/// Default timeout for reverse `im.*` RPCs sent over a `CoreMux` uplink.
const UPLINK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

/// Whether this core forwards `im.*` to the standalone im daemon instead of
/// the in-proc runtime: true under `server.rs` (real traffic), false in
/// `Core::start` so unit/integration tests stay hermetic and in-process.
fn daemon_mode(core: &crate::runtime::Core) -> bool {
    core.use_im_daemon.load(std::sync::atomic::Ordering::Relaxed)
}

/// Routes an `im.*` RPC when the core runs in daemon mode (or has an attached
/// remote `im-daemon` uplink):
/// 1. Local `im.json` has accounts (or `im.account.add` is creating the first
///    local account) -> local `im.sock` (autostarting local `im-daemon` if needed).
/// 2. No local accounts, and a remote `h2 im daemon` is connected directly via
///    `CoreMux` (`$/im_uplink`, e.g. Windows `im-daemon` -> WSL / SSH core) ->
///    reverse JSON-RPC over that open `CoreMux` line.
/// 3. Local `im.sock` is already listening -> local `im.sock` (no autostart).
/// 4. Otherwise -> `None` (caller runs in-proc without spawning an empty daemon).
async fn call_im_plane(
    core: &crate::runtime::Core,
    method: &'static str,
    params: serde_json::Value,
) -> Option<Result<serde_json::Value, RpcError>> {
    let use_daemon = daemon_mode(core);
    let has_local = if use_daemon {
        crate::im::daemon::has_local_accounts(&core.paths)
    } else {
        core.im.has_any_account()
    };

    if use_daemon && (method == "im.account.add" || has_local) {
        let local_res = crate::im::daemon::call_daemon(&core.paths, method, params.clone(), true).await;
        if method == "im.send"
            && let Err(ref err) = local_res
            && err.kind == "unavailable"
            && core.im.uplink.has_uplink()
        {
            return Some(core.im.uplink.call(method, params, UPLINK_TIMEOUT).await);
        }
        return Some(local_res);
    }

    if !has_local && core.im.uplink.has_uplink() {
        return Some(core.im.uplink.call(method, params, UPLINK_TIMEOUT).await);
    }

    if use_daemon && crate::platform::connect(&core.paths.im_socket()).is_ok() {
        return Some(crate::im::daemon::call_daemon(&core.paths, method, params, false).await);
    }

    None
}

async fn fwd_opt<T, P>(core: &crate::runtime::Core, method: &'static str, params: &P) -> Option<Result<T, RpcError>>
where
    P: Serialize,
    T: serde::de::DeserializeOwned,
{
    let val = match serde_json::to_value(params) {
        Ok(v) => v,
        Err(e) => return Some(Err(RpcError::internal(format!("encode {method} params: {e}")))),
    };
    let reply = call_im_plane(core, method, val).await?;
    Some(reply.and_then(|v| {
        serde_json::from_value(v).map_err(|e| RpcError::internal(format!("{method} reply from im daemon: {e}")))
    }))
}

pub(super) async fn im_status(core: Ctx<'_>, p: ImOnParams) -> Result<ImStatusResult, RpcError> {
    if let Some(res) = fwd_opt(core, "im.status", &p).await {
        return res;
    }
    Ok(core.im.status())
}

pub(super) async fn im_account_add(core: Ctx<'_>, p: ImAccountAddParams) -> Result<ImAccountStatus, RpcError> {
    if let Some(res) = fwd_opt(core, "im.account.add", &p).await {
        return res;
    }
    core.im.add_account(p.platform, p.patch, p.auto_start)
}

pub(super) async fn im_account_update(core: Ctx<'_>, p: ImAccountUpdateParams) -> Result<ImAccountStatus, RpcError> {
    if let Some(res) = fwd_opt(core, "im.account.update", &p).await {
        return res;
    }
    core.im.update_account(&p.id, p.patch, p.reconnect)
}

pub(super) async fn im_account_remove(core: Ctx<'_>, p: ImAccountIdParams) -> Result<ImAccountRemoveResult, RpcError> {
    if let Some(res) = fwd_opt(core, "im.account.remove", &p).await {
        return res;
    }
    let removed = core.im.remove_account(&p.id)?;
    Ok(ImAccountRemoveResult { removed, id: p.id })
}

pub(super) async fn im_account_start(core: Ctx<'_>, p: ImAccountIdParams) -> Result<ImAccountStatus, RpcError> {
    if let Some(res) = fwd_opt(core, "im.account.start", &p).await {
        return res;
    }
    core.im.start_account(&p.id)
}

pub(super) async fn im_account_stop(core: Ctx<'_>, p: ImAccountIdParams) -> Result<ImAccountStatus, RpcError> {
    if let Some(res) = fwd_opt(core, "im.account.stop", &p).await {
        return res;
    }
    core.im.stop_account(&p.id)
}

pub(super) async fn im_account_login(core: Ctx<'_>, p: ImAccountIdParams) -> Result<LoginState, RpcError> {
    if let Some(res) = fwd_opt(core, "im.account.login", &p).await {
        return res;
    }
    core.im.start_qr_login(&p.id)
}

pub(super) async fn im_account_login_status(core: Ctx<'_>, p: ImAccountIdParams) -> Result<LoginState, RpcError> {
    if let Some(res) = fwd_opt(core, "im.account.login.status", &p).await {
        return res;
    }
    core.im.login_status(&p.id)
}

pub(super) async fn im_account_login_cancel(core: Ctx<'_>, p: ImAccountIdParams) -> Result<LoginState, RpcError> {
    if let Some(res) = fwd_opt(core, "im.account.login.cancel", &p).await {
        return res;
    }
    core.im.cancel_login(&p.id)
}

pub(super) async fn im_account_allowlist(core: Ctx<'_>, p: ImAllowlistParams) -> Result<ImAccountStatus, RpcError> {
    if let Some(res) = fwd_opt(core, "im.account.allowlist", &p).await {
        return res;
    }
    core.im.mutate_allowlist(&p.id, &p.action, p.sender_id.as_deref())
}

pub(super) async fn im_account_test(core: Ctx<'_>, p: ImTestParams) -> Result<ImTestResult, RpcError> {
    if let Some(res) = fwd_opt(core, "im.account.test", &p).await {
        return res;
    }
    let peer_id = core.im.send_test_message(&p.id, p.text.as_deref()).await?;
    Ok(ImTestResult { ok: true, peer_id })
}

pub(super) async fn im_send(core: Ctx<'_>, p: ImSendParams) -> Result<ImSendResult, RpcError> {
    dispatch_im_send(core, p.account_id.as_deref(), p.peer_id.as_deref(), &p.text).await
}

/// Dispatches an outbound IM message through the local IM daemon, a directly
/// attached `CoreMux` `im-daemon` uplink (e.g. WSL / SSH core -> host
/// `im-daemon`), or the in-process runtime.
pub(crate) async fn dispatch_im_send(
    core: &crate::runtime::Core,
    account_id: Option<&str>,
    peer_id: Option<&str>,
    text: &str,
) -> Result<ImSendResult, RpcError> {
    let p = ImSendParams {
        account_id: account_id.map(str::to_owned),
        peer_id: peer_id.map(str::to_owned),
        text: text.to_owned(),
        on: None,
    };
    if let Some(res) = fwd_opt(core, "im.send", &p).await {
        return res;
    }
    core.im.send_message(account_id, peer_id, text).await
}

pub(super) async fn im_logs(core: Ctx<'_>, p: ImLogsParams) -> Result<ImLogsResult, RpcError> {
    if let Some(res) = fwd_opt(core, "im.logs", &p).await {
        return res;
    }
    Ok(ImLogsResult { path: core.im.paths.diagnostics_file.display().to_string(), lines: core.im.diagnostics(p.lines) })
}
