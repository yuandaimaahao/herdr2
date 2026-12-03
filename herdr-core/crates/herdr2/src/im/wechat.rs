//! Pure-Rust WeChat ClawBot / iLink Bot API gateway:
//! - QR code login (`get_bot_qrcode` / `get_qrcode_status` with `scaned_but_redirect` + auto-refresh)
//! - Long polling (`getupdates`) with HTTP 403 exclusive-poller lock detection & `-14`/`-2` session expiry pause
//! - Outbound text & AES-128-ECB CDN media (`sendmessage` with `context_token` + `-14` retry fallback)
//! - Typing indicator (`getconfig` + `sendtyping`)

use crate::im::config::{ImAccountConfig, ImAccountSecret, ImPaths, ImPlatformKind, append_diagnostic};
use crate::im::crypto::{
    aes128_ecb_decrypt, aes128_ecb_encrypt, aes128_padded_size, encode_wechat_aes_key_for_api, hex_encode, md5_hex,
    parse_wechat_aes_key,
};
use crate::im::formatting::{markdown_to_plain_text, render_qr_payload};
use crate::im::platform::{
    BotIdentity, BoxFuture, ConnectionStatus, InboundAttachment, InboundEvent, InboundMessage, LoginState,
    PlatformCapabilities, PlatformGateway, SendOpts,
};
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc};

const DEFAULT_ILINK_BASE: &str = "https://ilinkai.weixin.qq.com";
const WEIXIN_CDN_BASE: &str = "https://novac2c.cdn.weixin.qq.com/c2c";
const ILINK_APP_ID: &str = "bot";
const CHANNEL_VERSION: &str = "2.2.0";
const ILINK_APP_CLIENT_VERSION: u32 = (2 << 16) | (2 << 8);

const LONG_POLL_TIMEOUT_MS: u64 = 35_000;
const API_TIMEOUT_MS: u64 = 15_000;
const DEDUP_TTL: Duration = Duration::from_secs(300);
const TYPING_TICKET_TTL: Duration = Duration::from_secs(600);
const SESSION_EXPIRED_PAUSE: Duration = Duration::from_secs(600);

pub type StatusCallback = Arc<dyn Fn(ConnectionStatus, Option<String>, Option<BotIdentity>) + Send + Sync>;
pub type SyncStateCallback = Arc<dyn Fn(String, BTreeMap<String, String>) + Send + Sync>;

#[derive(Clone, Debug)]
pub struct WechatQrCredentials {
    pub account_id: String,
    pub bot_token: String,
    pub base_url: String,
    pub user_id: String,
}

fn random_bytes_arr<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    let mut hex = String::new();
    while hex.len() < N * 2 {
        hex.push_str(&crate::platform::random_hex());
    }
    if let Some(decoded) = crate::im::crypto::hex_decode(&hex[..N * 2]) {
        out.copy_from_slice(&decoded[..N]);
    }
    out
}

fn base_info() -> Value {
    json!({ "channel_version": CHANNEL_VERSION })
}

fn is_stale_session_ret(ret: i64, errcode: i64, errmsg: &str) -> bool {
    if ret == -14 || errcode == -14 {
        return true;
    }
    if ret == -2 || errcode == -2 {
        let m = errmsg.to_ascii_lowercase();
        return m == "unknown error" || m == "prepare failed" || m.contains("expired") || m.contains("token");
    }
    false
}

/// Runs the WeChat ClawBot QR code login flow, pushing live `LoginState` updates via `on_login`.
pub async fn run_wechat_qr_login(
    initial_base_url: &str,
    cancel: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    on_login: Arc<dyn Fn(LoginState) + Send + Sync>,
) -> Result<WechatQrCredentials, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(35))
        .build()
        .map_err(|e| format!("无法初始化 HTTP 客户端: {e}"))?;

    let mut current_base = initial_base_url.trim().trim_end_matches('/').to_string();
    if current_base.is_empty() {
        current_base = DEFAULT_ILINK_BASE.to_string();
    }

    on_login(LoginState {
        phase: "starting".into(),
        message: Some("正在获取微信登录二维码…".into()),
        ..Default::default()
    });

    let fetch_qr = |client: &reqwest::Client, base: &str| {
        let url = format!("{base}/ilink/bot/get_bot_qrcode?bot_type=3");
        client
            .get(url)
            .header("iLink-App-Id", ILINK_APP_ID)
            .header("iLink-App-ClientVersion", ILINK_APP_CLIENT_VERSION.to_string())
    };

    let mut refresh_count = 0u32;
    let deadline = Instant::now() + Duration::from_secs(480);

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消扫码登录".into());
        }
        let resp = tokio::select! {
            _ = cancel_notify.notified() => return Err("已取消扫码登录".into()),
            r = fetch_qr(&client, &current_base).send() => r.map_err(|e| format!("获取微信二维码失败: {e}"))?,
        };
        let raw: Value = resp.json().await.map_err(|e| format!("解析微信二维码响应失败: {e}"))?;
        let token = raw["qrcode"].as_str().unwrap_or("").to_string();
        let img_content = raw["qrcode_img_content"].as_str().unwrap_or("").to_string();
        if token.is_empty() {
            return Err(format!("微信未返回有效二维码: {raw}"));
        }
        let qrcode_token = token;
        let scan_data = if img_content.is_empty() { qrcode_token.clone() } else { img_content };
        let (qr_svg, qr_term) = render_qr_payload(&scan_data).map_or((None, None), |(s, t)| (Some(s), Some(t)));
        on_login(LoginState {
            phase: "qr".into(),
            qr_url: Some(scan_data),
            qr_svg_data_url: qr_svg,
            qr_terminal: qr_term,
            message: Some("请使用手机微信扫描二维码并确认登录".into()),
            error: None,
        });

        let mut need_refresh = false;
        while Instant::now() < deadline {
            if cancel.load(Ordering::Relaxed) {
                return Err("已取消扫码登录".into());
            }
            let status_url = format!(
                "{current_base}/ilink/bot/get_qrcode_status?qrcode={}",
                url::form_urlencoded::byte_serialize(qrcode_token.as_bytes()).collect::<String>()
            );
            let res = tokio::select! {
                _ = cancel_notify.notified() => return Err("已取消扫码登录".into()),
                r = client
                    .get(&status_url)
                    .header("iLink-App-Id", ILINK_APP_ID)
                    .header("iLink-App-ClientVersion", ILINK_APP_CLIENT_VERSION.to_string())
                    .send() => r,
            };
            let Ok(resp) = res else {
                tokio::select! {
                    _ = cancel_notify.notified() => return Err("已取消扫码登录".into()),
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                continue;
            };
            let Ok(v) = resp.json::<Value>().await else {
                tokio::select! {
                    _ = cancel_notify.notified() => return Err("已取消扫码登录".into()),
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                continue;
            };
            let state = v["status"].as_str().unwrap_or("wait");
            match state {
                "scaned" => {
                    on_login(LoginState {
                        phase: "scanned".into(),
                        message: Some("已扫码，请在手机微信上点击确认…".into()),
                        ..Default::default()
                    });
                }
                "scaned_but_redirect" => {
                    if let Some(host) = v["redirect_host"].as_str().filter(|s| !s.is_empty()) {
                        current_base = format!("https://{}", host.trim_end_matches('/'));
                    }
                    on_login(LoginState {
                        phase: "scanned".into(),
                        message: Some("已扫码，正在跟随区域节点确认…".into()),
                        ..Default::default()
                    });
                }
                "expired" => {
                    refresh_count += 1;
                    if refresh_count > 3 {
                        return Err("微信二维码已多次过期，请重新发起扫码".into());
                    }
                    need_refresh = true;
                    break;
                }
                "confirmed" => {
                    let bot_token = v["bot_token"].as_str().unwrap_or("").to_string();
                    let account_id = v["ilink_bot_id"].as_str().unwrap_or("").to_string();
                    let user_id = v["ilink_user_id"].as_str().unwrap_or("").to_string();
                    let final_base = v["baseurl"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.trim_end_matches('/').to_string())
                        .unwrap_or(current_base.clone());
                    if bot_token.is_empty() {
                        return Err("微信确认成功但未返回 bot_token".into());
                    }
                    on_login(LoginState {
                        phase: "done".into(),
                        message: Some(format!("微信 Bot 登录成功（{account_id}）")),
                        ..Default::default()
                    });
                    return Ok(WechatQrCredentials { account_id, bot_token, base_url: final_base, user_id });
                }
                _ => {}
            }
            tokio::select! {
                _ = cancel_notify.notified() => return Err("已取消扫码登录".into()),
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
        if !need_refresh {
            return Err("微信扫码登录超时（8 分钟）".into());
        }
    }
}

pub struct WechatGateway {
    account_id: String,
    bot_token: String,
    base_url: String,
    ilink_account_id: String,
    client: reqwest::Client,
    paths: ImPaths,
    max_chars: usize,
    sync_buf: Mutex<String>,
    context_tokens: Mutex<BTreeMap<String, String>>,
    typing_tickets: Mutex<HashMap<String, (String, Instant)>>,
    seen_msgs: Mutex<HashMap<String, Instant>>,
    stopped: AtomicBool,
    stop_notify: Notify,
}

impl WechatGateway {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        cfg: &ImAccountConfig,
        secret: &ImAccountSecret,
        initial_sync_buf: String,
        initial_context_tokens: BTreeMap<String, String>,
        paths: ImPaths,
        events_tx: mpsc::UnboundedSender<InboundEvent>,
        on_status: StatusCallback,
        on_sync: SyncStateCallback,
    ) -> Result<Arc<Self>, String> {
        let bot_token = secret.bot_token.trim().to_string();
        if bot_token.is_empty() {
            return Err("微信 Bot 尚未扫码登录（缺少 bot_token）".into());
        }
        let base_url = cfg.base_url.trim().trim_end_matches('/').to_string();
        let base_url = if base_url.is_empty() { DEFAULT_ILINK_BASE.into() } else { base_url };
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("无法初始化微信 HTTP 客户端: {e}"))?;

        let gw = Arc::new(Self {
            account_id: cfg.id.clone(),
            bot_token,
            base_url,
            ilink_account_id: cfg.wechat_account_id.clone(),
            client,
            paths,
            max_chars: cfg.effective_max_chars().min(2000),
            sync_buf: Mutex::new(initial_sync_buf),
            context_tokens: Mutex::new(initial_context_tokens),
            typing_tickets: Mutex::new(HashMap::new()),
            seen_msgs: Mutex::new(HashMap::new()),
            stopped: AtomicBool::new(false),
            stop_notify: Notify::new(),
        });

        let runner = Arc::clone(&gw);
        tokio::spawn(async move {
            runner.run_loop(events_tx, on_status, on_sync).await;
        });

        Ok(gw)
    }

    async fn post_json(
        &self,
        endpoint: &str,
        mut payload: Value,
        timeout_ms: u64,
    ) -> Result<(u16, Value), (u16, String)> {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("base_info".into(), base_info());
        }
        let body = serde_json::to_string(&payload).map_err(|e| (0, e.to_string()))?;
        let uin_bytes = random_bytes_arr::<4>();
        let uin = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(uin_bytes);
        let url = format!("{}/{endpoint}", self.base_url);
        let resp = self
            .client
            .post(&url)
            .timeout(Duration::from_millis(timeout_ms))
            .header("Content-Type", "application/json")
            .header("AuthorizationType", "ilink_bot_token")
            .header("Authorization", format!("Bearer {}", self.bot_token))
            .header("X-WECHAT-UIN", uin)
            .header("iLink-App-Id", ILINK_APP_ID)
            .header("iLink-App-ClientVersion", ILINK_APP_CLIENT_VERSION.to_string())
            .body(body)
            .send()
            .await
            .map_err(|e| (0, e.to_string()))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| (status, e.to_string()))?;
        if !(200..300).contains(&status) {
            return Err((status, format!("iLink POST {endpoint} HTTP {status}: {}", &text[..text.len().min(200)])));
        }
        let json: Value = serde_json::from_str(&text).map_err(|e| (status, format!("JSON parse error: {e}")))?;
        Ok((status, json))
    }

    async fn run_loop(
        self: Arc<Self>,
        events_tx: mpsc::UnboundedSender<InboundEvent>,
        on_status: StatusCallback,
        on_sync: SyncStateCallback,
    ) {
        let identity = BotIdentity {
            account_id: if self.ilink_account_id.is_empty() { "wechat".into() } else { self.ilink_account_id.clone() },
            display_name: "微信 ClawBot".into(),
            username: None,
        };
        on_status(ConnectionStatus::Online, None, Some(identity.clone()));
        append_diagnostic(&self.paths, &self.account_id, "info", "wechat iLink long-poll started");

        let mut poll_timeout_ms = LONG_POLL_TIMEOUT_MS;
        let mut backoff_secs = 2u64;

        while !self.stopped.load(Ordering::Relaxed) {
            let buf = self.sync_buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
            let req_fut = self.post_json("ilink/bot/getupdates", json!({ "get_updates_buf": buf }), poll_timeout_ms);
            let res = tokio::select! {
                _ = self.stop_notify.notified() => break,
                r = req_fut => r,
            };

            match res {
                Ok((_, raw)) => {
                    backoff_secs = 2;
                    let ret = raw["ret"].as_i64().unwrap_or(0);
                    let errcode = raw["errcode"].as_i64().unwrap_or(0);
                    let errmsg = raw["errmsg"].as_str().unwrap_or("");
                    if is_stale_session_ret(ret, errcode, errmsg) {
                        let msg = format!(
                            "微信 iLink 会话过期 (ret={ret}, errcode={errcode}, errmsg={errmsg})，暂停轮询 10 分钟或请重新扫码"
                        );
                        append_diagnostic(&self.paths, &self.account_id, "warn", &msg);
                        on_status(ConnectionStatus::Reconnecting, Some(msg), Some(identity.clone()));
                        tokio::select! {
                            _ = self.stop_notify.notified() => break,
                            _ = tokio::time::sleep(SESSION_EXPIRED_PAUSE) => {}
                        }
                        continue;
                    }
                    if ret != 0 || errcode != 0 {
                        append_diagnostic(
                            &self.paths,
                            &self.account_id,
                            "warn",
                            &format!("getupdates error ret={ret} errcode={errcode} errmsg={errmsg}"),
                        );
                        tokio::select! {
                            _ = self.stop_notify.notified() => break,
                            _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                        }
                        backoff_secs = (backoff_secs * 2).min(30);
                        continue;
                    }
                    if let Some(suggested) = raw["longpolling_timeout_ms"].as_u64().filter(|&n| n >= 5_000) {
                        poll_timeout_ms = suggested.min(60_000);
                    }
                    let mut state_changed = false;
                    if let Some(next_buf) = raw["get_updates_buf"].as_str() {
                        let mut guard = self.sync_buf.lock().unwrap_or_else(|p| p.into_inner());
                        if *guard != next_buf {
                            *guard = next_buf.to_string();
                            state_changed = true;
                        }
                    }
                    if let Some(msgs) = raw["msgs"].as_array() {
                        for m in msgs {
                            if self.handle_inbound_msg(m, &events_tx).await {
                                state_changed = true;
                            }
                        }
                    }
                    if state_changed {
                        let cur_buf = self.sync_buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
                        let cur_ctx = self.context_tokens.lock().unwrap_or_else(|p| p.into_inner()).clone();
                        on_sync(cur_buf, cur_ctx);
                    }
                }
                Err((403, err)) => {
                    // Exclusive poller conflict: fatal, stop immediately without retrying!
                    let fatal = format!(
                        "微信 iLink 冲突 (HTTP 403)：同一 bot_token 正在被其他客户端轮询，已停止轮询。详情: {err}"
                    );
                    append_diagnostic(&self.paths, &self.account_id, "error", &fatal);
                    on_status(ConnectionStatus::Error, Some(fatal), Some(identity));
                    return;
                }
                Err((_, err)) => {
                    if self.stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    // Client-side timeout during long poll is normal
                    if err.contains("timed out") || err.contains("timeout") {
                        continue;
                    }
                    append_diagnostic(&self.paths, &self.account_id, "warn", &format!("wechat poll error: {err}"));
                    tokio::select! {
                        _ = self.stop_notify.notified() => break,
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(30);
                }
            }
        }
        on_status(ConnectionStatus::Offline, None, Some(identity));
    }

    async fn handle_inbound_msg(&self, m: &Value, events_tx: &mpsc::UnboundedSender<InboundEvent>) -> bool {
        let msg_id = m["message_id"]
            .as_str()
            .map(String::from)
            .or_else(|| m["message_id"].as_i64().map(|n| n.to_string()))
            .unwrap_or_default();
        if !msg_id.is_empty() {
            let mut seen = self.seen_msgs.lock().unwrap_or_else(|p| p.into_inner());
            let now = Instant::now();
            seen.retain(|_, ts| now.duration_since(*ts) < DEDUP_TTL);
            if seen.contains_key(&msg_id) {
                return false;
            }
            seen.insert(msg_id.clone(), now);
        }

        let from_user = m["from_user_id"].as_str().unwrap_or("").to_string();
        if from_user.is_empty() || (!self.ilink_account_id.is_empty() && from_user == self.ilink_account_id) {
            return false;
        }
        let to_user = m["to_user_id"].as_str().unwrap_or("");
        let room_id = m["room_id"].as_str().or_else(|| m["chat_room_id"].as_str()).unwrap_or("");
        let msg_type = m["msg_type"].as_i64().unwrap_or(0);
        let is_group = !room_id.is_empty()
            || (!to_user.is_empty()
                && !self.ilink_account_id.is_empty()
                && to_user != self.ilink_account_id
                && msg_type == 1);

        let mut ctx_updated = false;
        if let Some(ctx_tok) = m["context_token"].as_str().filter(|s| !s.is_empty()) {
            let mut guard = self.context_tokens.lock().unwrap_or_else(|p| p.into_inner());
            if guard.get(&from_user).map(String::as_str) != Some(ctx_tok) {
                guard.insert(from_user.clone(), ctx_tok.to_string());
                ctx_updated = true;
            }
        }

        let mut text_parts = Vec::new();
        let mut attachments = Vec::new();
        if let Some(items) = m["item_list"].as_array() {
            for item in items {
                let itype = item["type"].as_i64().unwrap_or(0);
                match itype {
                    1 => {
                        if let Some(t) = item["text_item"]["text"].as_str() {
                            text_parts.push(t.to_string());
                        }
                    }
                    3 => {
                        if let Some(t) = item["voice_item"]["text"].as_str().filter(|s| !s.is_empty()) {
                            text_parts.push(t.to_string());
                        }
                    }
                    2 => {
                        // Image item
                        let img = &item["image_item"];
                        let param = img["media"]["encrypt_query_param"].as_str();
                        let full = img["media"]["full_url"].as_str();
                        let key_raw = img["aeskey"]
                            .as_str()
                            .or_else(|| img["aes_key"].as_str())
                            .or_else(|| img["media"]["aes_key"].as_str());
                        if let Ok(att) = self
                            .download_cdn_media("image", "wechat_image.png", Some("image/png"), param, full, key_raw)
                            .await
                        {
                            attachments.push(att);
                        }
                    }
                    4 => {
                        // File item
                        let file = &item["file_item"];
                        let fname = file["file_name"].as_str().unwrap_or("wechat_file.bin");
                        let param = file["media"]["encrypt_query_param"].as_str();
                        let full = file["media"]["full_url"].as_str();
                        let key_raw = file["media"]["aes_key"].as_str().or_else(|| file["aes_key"].as_str());
                        if let Ok(att) = self.download_cdn_media("file", fname, None, param, full, key_raw).await {
                            attachments.push(att);
                        }
                    }
                    _ => {}
                }
            }
        }

        let text = text_parts.join("\n").trim().to_string();
        if !text.is_empty() || !attachments.is_empty() {
            let _ = events_tx.send(InboundEvent::Message(InboundMessage {
                account_id: self.account_id.clone(),
                peer_id: from_user.clone(),
                sender_id: from_user,
                sender_name: None,
                is_group,
                message_id: msg_id,
                thread_id: None,
                text,
                attachments,
            }));
        }
        ctx_updated
    }

    async fn download_cdn_media(
        &self,
        kind: &str,
        name: &str,
        mime: Option<&str>,
        encrypt_param: Option<&str>,
        full_url: Option<&str>,
        key_raw: Option<&str>,
    ) -> Result<InboundAttachment, String> {
        let url = if let Some(u) = full_url.filter(|s| !s.is_empty()) {
            u.to_string()
        } else if let Some(p) = encrypt_param.filter(|s| !s.is_empty()) {
            format!(
                "{WEIXIN_CDN_BASE}/download?encrypted_query_param={}",
                url::form_urlencoded::byte_serialize(p.as_bytes()).collect::<String>()
            )
        } else {
            return Err("missing CDN download URL".into());
        };
        let raw = self
            .client
            .get(&url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .bytes()
            .await
            .map_err(|e| e.to_string())?;
        let plain = if let Some(kr) = key_raw
            && let Some(key) = parse_wechat_aes_key(kr)
        {
            aes128_ecb_decrypt(&key, &raw).unwrap_or_else(|_| raw.to_vec())
        } else {
            raw.to_vec()
        };
        let _ = self.paths.ensure_dirs();
        let safe_name = name.replace(['/', '\\', '\0'], "_");
        let dest = self.paths.media_dir.join(format!("{}_{safe_name}", crate::runtime::now_ms()));
        std::fs::write(&dest, &plain).map_err(|e| e.to_string())?;
        Ok(InboundAttachment {
            kind: kind.into(),
            name: name.to_string(),
            mime_type: mime.map(String::from),
            local_path: dest,
            bytes: plain.len() as u64,
        })
    }

    async fn send_item(&self, peer_id: &str, item: Value) -> Result<(), String> {
        let ctx_token = self.context_tokens.lock().unwrap_or_else(|p| p.into_inner()).get(peer_id).cloned();
        let build_payload = |ctx_tok: Option<&str>| {
            let mut msg = json!({
                "from_user_id": "",
                "to_user_id": peer_id,
                "client_id": format!("h2_{}_{}", crate::runtime::now_ms(), &crate::platform::random_hex()[..8]),
                "message_type": 2,
                "message_state": 2,
                "item_list": [item.clone()],
            });
            if let Some(t) = ctx_tok {
                msg["context_token"] = json!(t);
            }
            json!({ "msg": msg })
        };

        let (_, res) = self
            .post_json("ilink/bot/sendmessage", build_payload(ctx_token.as_deref()), API_TIMEOUT_MS)
            .await
            .map_err(|(_, e)| e)?;
        let ret = res["ret"].as_i64().unwrap_or(0);
        let errcode = res["errcode"].as_i64().unwrap_or(0);
        if ret == 0 && errcode == 0 {
            return Ok(());
        }
        // Context token expired (-14): drop stale context_token and retry once without it
        if (ret == -14 || errcode == -14) && ctx_token.is_some() {
            self.context_tokens.lock().unwrap_or_else(|p| p.into_inner()).remove(peer_id);
            let (_, retry) = self
                .post_json("ilink/bot/sendmessage", build_payload(None), API_TIMEOUT_MS)
                .await
                .map_err(|(_, e)| e)?;
            if retry["ret"].as_i64().unwrap_or(0) == 0 && retry["errcode"].as_i64().unwrap_or(0) == 0 {
                return Ok(());
            }
            return Err(format!("微信发送消息失败: {retry}"));
        }
        Err(format!("微信发送消息失败 (ret={ret}, errcode={errcode}): {}", res["errmsg"].as_str().unwrap_or("")))
    }

    async fn get_typing_ticket(&self, peer_id: &str) -> Option<String> {
        {
            let guard = self.typing_tickets.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((ticket, ts)) = guard.get(peer_id)
                && ts.elapsed() < TYPING_TICKET_TTL
            {
                return Some(ticket.clone());
            }
        }
        let ctx_token = self.context_tokens.lock().unwrap_or_else(|p| p.into_inner()).get(peer_id).cloned();
        let mut payload = json!({ "ilink_user_id": peer_id });
        if let Some(ct) = ctx_token {
            payload["context_token"] = json!(ct);
        }
        let (_, res) = self.post_json("ilink/bot/getconfig", payload, 10_000).await.ok()?;
        let ticket = res["typing_ticket"].as_str().filter(|s| !s.is_empty())?.to_string();
        self.typing_tickets
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(peer_id.to_string(), (ticket.clone(), Instant::now()));
        Some(ticket)
    }
}

impl PlatformGateway for WechatGateway {
    fn kind(&self) -> ImPlatformKind {
        ImPlatformKind::Wechat
    }

    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            supports_group: false,
            supports_media: true,
            supports_typing: true,
            supports_streaming: false,
            supports_buttons: false,
            supports_qr_login: true,
            max_message_chars: self.max_chars,
        }
    }

    fn send_text<'a>(
        &'a self,
        peer_id: &'a str,
        text: &'a str,
        _opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            let plain = markdown_to_plain_text(text);
            let item = json!({ "type": 1, "text_item": { "text": plain } });
            self.send_item(peer_id, item).await?;
            Ok(None)
        })
    }

    fn send_typing<'a>(&'a self, peer_id: &'a str, active: bool) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(ticket) = self.get_typing_ticket(peer_id).await else { return };
            let status = if active { 1 } else { 2 };
            let _ = self
                .post_json(
                    "ilink/bot/sendtyping",
                    json!({ "ilink_user_id": peer_id, "typing_ticket": ticket, "status": status }),
                    10_000,
                )
                .await;
        })
    }

    fn send_media<'a>(
        &'a self,
        peer_id: &'a str,
        path: &'a std::path::Path,
        _caption: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let plain = std::fs::read(path).map_err(|e| format!("读取文件失败: {e}"))?;
            let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file.bin").to_string();
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp");
            let upload_media_type = if is_image { 1 } else { 3 }; // 1=IMAGE, 3=FILE

            let filekey = hex_encode(&random_bytes_arr::<16>());
            let aes_key = random_bytes_arr::<16>();
            let aes_key_hex = hex_encode(&aes_key);
            let raw_md5 = md5_hex(&plain);
            let padded_size = aes128_padded_size(plain.len());

            let (_, up_res) = self
                .post_json(
                    "ilink/bot/getuploadurl",
                    json!({
                        "filekey": filekey,
                        "media_type": upload_media_type,
                        "to_user_id": peer_id,
                        "rawsize": plain.len(),
                        "rawfilemd5": raw_md5,
                        "filesize": padded_size,
                        "no_need_thumb": true,
                        "aeskey": aes_key_hex,
                    }),
                    API_TIMEOUT_MS,
                )
                .await
                .map_err(|(_, e)| e)?;

            let upload_url = if let Some(full) = up_res["upload_full_url"].as_str().filter(|s| !s.is_empty()) {
                full.to_string()
            } else if let Some(param) = up_res["upload_param"].as_str().filter(|s| !s.is_empty()) {
                format!(
                    "{WEIXIN_CDN_BASE}/upload?encrypted_query_param={}&filekey={filekey}",
                    url::form_urlencoded::byte_serialize(param.as_bytes()).collect::<String>()
                )
            } else {
                return Err(format!("微信 getuploadurl 未返回上传地址: {up_res}"));
            };

            let cipher = aes128_ecb_encrypt(&aes_key, &plain);
            let cdn_resp = self
                .client
                .post(&upload_url)
                .timeout(Duration::from_secs(60))
                .header("Content-Type", "application/octet-stream")
                .body(cipher)
                .send()
                .await
                .map_err(|e| format!("微信 CDN 上传失败: {e}"))?;
            if !cdn_resp.status().is_success() {
                return Err(format!("微信 CDN 上传 HTTP {}", cdn_resp.status()));
            }
            let enc_param = cdn_resp
                .headers()
                .get("x-encrypted-param")
                .and_then(|v| v.to_str().ok())
                .ok_or("微信 CDN 响应缺少 x-encrypted-param")?
                .to_string();

            let api_aes_key = encode_wechat_aes_key_for_api(&aes_key);
            let item = if is_image {
                json!({
                    "type": 2,
                    "image_item": {
                        "media": {
                            "encrypt_query_param": enc_param,
                            "aes_key": api_aes_key,
                            "aeskey": aes_key_hex,
                            "encrypt_type": 1,
                        },
                        "aeskey": aes_key_hex,
                        "aes_key": api_aes_key,
                        "filesize": padded_size,
                        "rawsize": plain.len(),
                        "rawfilemd5": raw_md5,
                    }
                })
            } else {
                json!({
                    "type": 4,
                    "file_item": {
                        "file_name": file_name,
                        "len": plain.len().to_string(),
                        "media": {
                            "encrypt_query_param": enc_param,
                            "aes_key": api_aes_key,
                            "encrypt_type": 1,
                        }
                    }
                })
            };
            self.send_item(peer_id, item).await
        })
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.stop_notify.notify_waiters();
    }
}
