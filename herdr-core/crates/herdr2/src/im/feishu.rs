//! Pure-Rust Feishu / Lark gateway:
//! - Official WebSocket long connection (`/callback/ws/endpoint` + `pbbp2.Frame` protobuf framing)
//! - Official OAuth 2.0 device-code one-click QR app registration (`run_feishu_qr_register`)
//! - `tenant_access_token` caching & automatic refresh
//! - Outbound `post` (`md`) + automatic Card 2.0 upgrade for Markdown tables
//! - CardKit 2.0 typewriter streaming (`cardkit/v1/cards` -> `elements/stream_md/content` -> `settings`)
//! - Interactive Approval & Ask Card 2.0 with in-place resolution updates & WS toast ACK
//! - Bidirectional image/file upload & resource download + optional slash command menu sync

use crate::im::config::{ImAccountConfig, ImAccountSecret, ImPaths, ImPlatformKind, append_diagnostic};
use crate::im::feishu_pb::{PbFrame, PbHeader};
use crate::im::formatting::{has_markdown_table, normalize_feishu_markdown, render_qr_payload, split_for_im};
use crate::im::platform::{
    AgentListItem, ApprovalPrompt, AskPrompt, BotIdentity, BoxFuture, ConnectionStatus, InboundAction,
    InboundActionKind, InboundAttachment, InboundEvent, InboundMessage, LoginState, PlatformCapabilities,
    PlatformGateway, SendOpts, SentCardHandle, StreamSession,
};
use crate::im::ws::{build_http_client, connect_ws};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message as WsMessage;

const FEISHU_OPEN_DOMAIN: &str = "https://open.feishu.cn";
const LARK_OPEN_DOMAIN: &str = "https://open.larksuite.com";
const FEISHU_ACCOUNTS_DOMAIN: &str = "https://accounts.feishu.cn";
const LARK_ACCOUNTS_DOMAIN: &str = "https://accounts.larksuite.com";
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Safe UTF-8 byte ceiling for a single Feishu CardKit 2.0 streaming card payload
/// (Feishu enforces ~30 KB serialized envelope limit across the whole card JSON).
const FEISHU_STREAM_CARD_MAX_BYTES: usize = 20_000;

pub type StatusCallback = Arc<dyn Fn(ConnectionStatus, Option<String>, Option<BotIdentity>) + Send + Sync>;

#[derive(Clone, Debug)]
pub struct FeishuRegisteredApp {
    pub app_id: String,
    pub app_secret: String,
    pub domain: String, // "feishu" or "lark"
    pub owner_open_id: Option<String>,
}

/// Builds the user-facing QR / browser authorization URL for Feishu CN or Lark International.
///
/// For Lark International (`domain_hint == "lark"`), uses `https://open.larksuite.com/page/cli?user_code=...`
/// per official `larksuite/cli` guidance (Lark's legacy `/page/launcher` rejects newly issued codes as expired).
pub(crate) fn build_feishu_qr_url(
    domain_hint: &str,
    verification_uri_complete: &str,
    user_code: Option<&str>,
) -> Result<String, String> {
    let mut parsed_qr = if domain_hint.eq_ignore_ascii_case("lark")
        && let Some(code) = user_code.map(str::trim).filter(|s| !s.is_empty())
    {
        let mut u = url::Url::parse(&format!("{LARK_OPEN_DOMAIN}/page/cli"))
            .map_err(|e| format!("构造 Lark 扫码链接失败: {e}"))?;
        u.query_pairs_mut().append_pair("user_code", code);
        u
    } else {
        url::Url::parse(verification_uri_complete).map_err(|e| format!("无效扫码链接: {e}"))?
    };

    parsed_qr
        .query_pairs_mut()
        .append_pair("from", "sdk")
        .append_pair("source", "node-sdk/herdr2")
        .append_pair("tp", "sdk")
        .append_pair("name", "Herdr2 AI 助手");
    Ok(parsed_qr.to_string())
}

/// Runs Feishu/Lark official OAuth 2.0 device-code one-click QR app creation.
pub async fn run_feishu_qr_register(
    domain_hint: &str,
    proxy: &str,
    cancel: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    on_login: Arc<dyn Fn(LoginState) + Send + Sync>,
) -> Result<FeishuRegisteredApp, String> {
    let client = build_http_client(Some(proxy), Duration::from_secs(15), Some(Duration::from_secs(30)))?;

    // Per official `larksuite/cli`, registration always bootstraps `action=begin` on `accounts.feishu.cn`
    // and switches polling to `accounts.larksuite.com` when `tenant_brand == "lark"`.
    let mut accounts_base = FEISHU_ACCOUNTS_DOMAIN.to_string();

    on_login(LoginState {
        phase: "starting".into(),
        message: Some("正在向飞书开放平台申请扫码创建应用…".into()),
        ..Default::default()
    });

    if cancel.load(Ordering::Relaxed) {
        return Err("已取消飞书扫码创建应用".into());
    }

    let begin_url = format!("{accounts_base}/oauth/v1/app/registration");
    let begin_resp = tokio::select! {
        _ = cancel_notify.notified() => return Err("已取消飞书扫码创建应用".into()),
        res = client
            .post(&begin_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body("action=begin&archetype=PersonalAgent&auth_method=client_secret&request_user_info=open_id+tenant_brand")
            .send() => res.map_err(|e| format!("请求飞书注册接口失败: {e}"))?,
    };
    let begin_status = begin_resp.status();
    let begin_raw = begin_resp.text().await.map_err(|e| format!("读取注册响应失败: {e}"))?;
    let begin_json: Value = serde_json::from_str(&begin_raw).map_err(|e| {
        let snippet: String = begin_raw.chars().take(200).collect();
        format!("解析注册响应失败 (HTTP {begin_status}): {e} ({snippet})")
    })?;
    if let Some(err) = begin_json["error"].as_str().filter(|s| !s.is_empty()) {
        let desc = begin_json["error_description"].as_str().filter(|s| !s.is_empty()).unwrap_or(err);
        return Err(format!("飞书注册初始化失败: {desc}"));
    }

    let device_code = begin_json["device_code"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("飞书未返回 device_code (HTTP {begin_status}): {begin_raw}"))?
        .to_string();
    let uri = begin_json["verification_uri_complete"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("飞书未返回 verification_uri_complete: {begin_raw}"))?;
    let user_code = begin_json["user_code"].as_str().filter(|s| !s.is_empty());
    let mut interval_sec = begin_json["interval"].as_u64().unwrap_or(5).max(2);
    let expires_in = begin_json["expires_in"].as_u64().or_else(|| begin_json["expire_in"].as_u64()).unwrap_or(600);

    let qr_url = build_feishu_qr_url(domain_hint, uri, user_code)?;
    let (qr_svg, qr_term) = render_qr_payload(&qr_url).map_or((None, None), |(s, t)| (Some(s), Some(t)));
    let scan_msg = match user_code {
        Some(code) => format!("请使用手机飞书扫描二维码，或在浏览器打开授权页（确认码：{code}）"),
        None => "请使用手机飞书扫描二维码，或在浏览器打开授权页一键创建机器人应用".into(),
    };

    on_login(LoginState {
        phase: "qr".into(),
        qr_url: Some(qr_url),
        qr_svg_data_url: qr_svg,
        qr_terminal: qr_term,
        message: Some(scan_msg),
        error: None,
    });

    let deadline = Instant::now() + Duration::from_secs(expires_in);
    let mut switched_to_lark = false;
    let mut skip_next_sleep = false;
    let mut consecutive_poll_errors = 0u32;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消飞书扫码创建应用".into());
        }
        if !skip_next_sleep {
            tokio::select! {
                _ = cancel_notify.notified() => return Err("已取消飞书扫码创建应用".into()),
                _ = tokio::time::sleep(Duration::from_secs(interval_sec)) => {}
            }
        }
        skip_next_sleep = false;
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消飞书扫码创建应用".into());
        }
        let poll_url = format!("{accounts_base}/oauth/v1/app/registration");
        let body = format!(
            "action=poll&device_code={}",
            url::form_urlencoded::byte_serialize(device_code.as_bytes()).collect::<String>()
        );
        let resp = tokio::select! {
            _ = cancel_notify.notified() => return Err("已取消飞书扫码创建应用".into()),
            res = client
                .post(&poll_url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(body)
                .send() => res,
        };
        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                consecutive_poll_errors += 1;
                if consecutive_poll_errors >= 8 {
                    return Err(format!("轮询飞书授权结果持续网络异常: {e}"));
                }
                continue;
            }
        };
        let Ok(raw) = resp.text().await else {
            consecutive_poll_errors += 1;
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            consecutive_poll_errors += 1;
            continue;
        };
        consecutive_poll_errors = 0;

        // Tenant brand switch to international Lark
        if let Some(brand) = v["user_info"]["tenant_brand"].as_str()
            && brand.eq_ignore_ascii_case("lark")
            && !switched_to_lark
            && v["client_id"].as_str().unwrap_or("").is_empty()
        {
            switched_to_lark = true;
            accounts_base = LARK_ACCOUNTS_DOMAIN.to_string();
            skip_next_sleep = true;
            continue;
        }

        if let Some(cid) = v["client_id"].as_str().filter(|s| !s.is_empty())
            && let Some(csec) = v["client_secret"].as_str().filter(|s| !s.is_empty())
        {
            let brand = v["user_info"]["tenant_brand"].as_str().unwrap_or(domain_hint);
            let domain = if brand.eq_ignore_ascii_case("lark") || switched_to_lark {
                "lark".to_string()
            } else {
                "feishu".to_string()
            };
            let owner = v["user_info"]["open_id"].as_str().filter(|s| !s.is_empty()).map(String::from);
            on_login(LoginState {
                phase: "done".into(),
                message: Some(format!("飞书应用创建成功（{cid}）")),
                ..Default::default()
            });
            return Ok(FeishuRegisteredApp {
                app_id: cid.to_string(),
                app_secret: csec.to_string(),
                domain,
                owner_open_id: owner,
            });
        }

        match v["error"].as_str().unwrap_or("") {
            "" | "authorization_pending" => {}
            "slow_down" => {
                interval_sec = (interval_sec + 5).min(20);
            }
            "access_denied" => return Err("用户在飞书端拒绝了应用创建授权".into()),
            "expired_token" | "invalid_grant" => return Err("飞书扫码二维码已过期，请重新发起".into()),
            other => {
                let desc = v["error_description"].as_str().filter(|s| !s.is_empty()).unwrap_or(other);
                return Err(format!("飞书扫码创建失败: {desc}"));
            }
        }
    }
    Err("飞书扫码创建应用超时".into())
}

fn receive_id_type(to: &str) -> &'static str {
    if to.starts_with("oc_") {
        "chat_id"
    } else if to.starts_with("ou_") {
        "open_id"
    } else if to.starts_with("on_") {
        "union_id"
    } else if to.contains('@') {
        "email"
    } else {
        "user_id"
    }
}

struct FragmentBuf {
    sum: usize,
    parts: BTreeMap<usize, Vec<u8>>,
    created_at: Instant,
}

pub struct FeishuGateway {
    account_id: String,
    app_id: String,
    app_secret: String,
    open_base: String,
    proxy: String,
    sync_slash: bool,
    client: reqwest::Client,
    paths: ImPaths,
    max_chars: usize,
    token_cache: Arc<tokio::sync::Mutex<Option<(String, Instant)>>>,
    bot_open_id: Mutex<Option<String>>,
    seen_events: Mutex<HashMap<String, Instant>>,
    stopped: AtomicBool,
    stop_notify: Notify,
}

impl FeishuGateway {
    pub fn spawn(
        cfg: &ImAccountConfig,
        secret: &ImAccountSecret,
        paths: ImPaths,
        events_tx: mpsc::UnboundedSender<InboundEvent>,
        on_status: StatusCallback,
    ) -> Result<Arc<Self>, String> {
        let app_id = cfg.app_id.trim().to_string();
        let app_secret = secret.app_secret.trim().to_string();
        if app_id.is_empty() || app_secret.is_empty() {
            return Err("飞书机器人缺少 App ID 或 App Secret".into());
        }
        let open_base = if cfg.domain.eq_ignore_ascii_case("lark") {
            LARK_OPEN_DOMAIN.to_string()
        } else {
            FEISHU_OPEN_DOMAIN.to_string()
        };
        let proxy = cfg.proxy.trim().to_string();
        let client = build_http_client(Some(&proxy), Duration::from_secs(15), Some(Duration::from_secs(30)))
            .map_err(|e| format!("无法初始化飞书 HTTP 客户端: {e}"))?;

        let gw = Arc::new(Self {
            account_id: cfg.id.clone(),
            app_id,
            app_secret,
            open_base,
            proxy,
            sync_slash: cfg.sync_slash_commands,
            client,
            paths,
            max_chars: cfg.effective_max_chars().min(4000),
            token_cache: Arc::new(tokio::sync::Mutex::new(None)),
            bot_open_id: Mutex::new(None),
            seen_events: Mutex::new(HashMap::new()),
            stopped: AtomicBool::new(false),
            stop_notify: Notify::new(),
        });

        let runner = Arc::clone(&gw);
        tokio::spawn(async move {
            runner.run_loop(events_tx, on_status).await;
        });

        Ok(gw)
    }

    async fn tenant_token(&self) -> Result<String, String> {
        let mut cache = self.token_cache.lock().await;
        if let Some((tok, exp)) = cache.as_ref()
            && Instant::now() < *exp
        {
            return Ok(tok.clone());
        }
        let url = format!("{}/open-apis/auth/v3/tenant_access_token/internal", self.open_base);
        let resp = self
            .client
            .post(&url)
            .json(&json!({ "app_id": self.app_id, "app_secret": self.app_secret }))
            .send()
            .await
            .map_err(|e| format!("获取飞书 tenant_access_token 网络错误: {e}"))?;
        let v: Value = resp.json().await.map_err(|e| format!("解析 tenant_access_token 失败: {e}"))?;
        if v["code"].as_i64().unwrap_or(-1) != 0 {
            return Err(format!("获取飞书 token 失败 ({}): {}", v["code"], v["msg"].as_str().unwrap_or("")));
        }
        let tok = v["tenant_access_token"].as_str().unwrap_or("").to_string();
        let expire = v["expire"].as_u64().unwrap_or(7200);
        let ttl = expire.saturating_sub(180).max(60);
        *cache = Some((tok.clone(), Instant::now() + Duration::from_secs(ttl)));
        Ok(tok)
    }

    async fn clear_cached_token(&self) {
        *self.token_cache.lock().await = None;
    }

    async fn api_json(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, String> {
        const MAX_ATTEMPTS: usize = 3;
        let mut refreshed_token = false;
        let mut last_err = String::new();

        for attempt in 0..MAX_ATTEMPTS {
            let tok = self.tenant_token().await?;
            let url = format!("{}{path}", self.open_base);
            let mut req = self.client.request(method.clone(), &url).header("Authorization", format!("Bearer {tok}"));
            if let Some(b) = &body {
                req = req.json(b);
            }
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    last_err = format!("飞书 API {path} 网络错误: {e}");
                    if attempt + 1 < MAX_ATTEMPTS {
                        tokio::time::sleep(Duration::from_millis(400 * (attempt as u64 + 1))).await;
                        continue;
                    }
                    return Err(last_err);
                }
            };
            let status = resp.status();
            let raw = match resp.text().await {
                Ok(r) => r,
                Err(e) => {
                    last_err = format!("飞书 API {path} 读取响应失败: {e}");
                    if attempt + 1 < MAX_ATTEMPTS {
                        tokio::time::sleep(Duration::from_millis(400 * (attempt as u64 + 1))).await;
                        continue;
                    }
                    return Err(last_err);
                }
            };
            if (status.as_u16() == 429 || status.is_server_error()) && attempt + 1 < MAX_ATTEMPTS {
                last_err = format!("飞书 API {path} HTTP {status}");
                tokio::time::sleep(Duration::from_millis(500 * (attempt as u64 + 1))).await;
                continue;
            }
            let v: Value = match serde_json::from_str(&raw) {
                Ok(parsed) => parsed,
                Err(e) => {
                    return Err(format!("飞书 API {path} JSON 解析失败 (HTTP {status}): {e}"));
                }
            };
            let code = v["code"].as_i64().unwrap_or(0);
            if code == 0 {
                return Ok(v);
            }
            // Invalid / expired tenant_access_token -> clear cache and retry once.
            if matches!(code, 99991661 | 99991663 | 99991668) && !refreshed_token {
                refreshed_token = true;
                self.clear_cached_token().await;
                continue;
            }
            // Rate limit / transient card sequence busy -> brief backoff retry.
            if matches!(code, 99991400 | 230020 | 11232) && attempt + 1 < MAX_ATTEMPTS {
                last_err = format!("飞书 API {path} 限流 ({code}): {}", v["msg"].as_str().unwrap_or(&raw));
                tokio::time::sleep(Duration::from_millis(500 * (attempt as u64 + 1))).await;
                continue;
            }
            return Err(format!("飞书 API {path} 失败 ({code}): {}", v["msg"].as_str().unwrap_or(&raw)));
        }
        Err(last_err)
    }

    async fn fetch_bot_identity(&self) -> Option<BotIdentity> {
        let v = self.api_json(reqwest::Method::GET, "/open-apis/bot/v3/info", None).await.ok()?;
        let bot = &v["bot"];
        let open_id = bot["open_id"].as_str().unwrap_or("").to_string();
        let app_name = bot["app_name"].as_str().unwrap_or("飞书 Bot").to_string();
        if !open_id.is_empty() {
            *self.bot_open_id.lock().unwrap_or_else(|p| p.into_inner()) = Some(open_id.clone());
        }
        Some(BotIdentity {
            account_id: if open_id.is_empty() { self.app_id.clone() } else { open_id },
            display_name: app_name,
            username: None,
        })
    }

    async fn fetch_ws_endpoint(&self) -> Result<(String, i32, u64), String> {
        let url = format!("{}/callback/ws/endpoint", self.open_base);
        let resp = self
            .client
            .post(&url)
            .header("locale", "zh")
            .json(&json!({ "AppID": self.app_id, "AppSecret": self.app_secret }))
            .send()
            .await
            .map_err(|e| format!("请求飞书 WS 端点失败: {e}"))?;
        let status = resp.status();
        let raw = resp.text().await.map_err(|e| format!("读取飞书 WS 端点响应失败 (HTTP {status}): {e}"))?;
        let v: Value = serde_json::from_str(&raw).map_err(|e| {
            let snippet: String = raw.chars().take(200).collect();
            format!("解析飞书 WS 端点失败 (HTTP {status}): {e} ({snippet})")
        })?;
        let code = v["code"].as_i64().unwrap_or(-1);
        if code != 0 {
            let msg = v["error"]["localizedMessage"]["message"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| v["msg"].as_str().filter(|s| !s.is_empty()))
                .unwrap_or("unknown error");
            return Err(format!(
                "飞书长连接认证失败 (code={code}): {msg}（请检查 AppID/AppSecret、平台域名以及是否已开启「使用长连接接收事件」）"
            ));
        }
        let ws_url = v["data"]["URL"].as_str().filter(|s| !s.is_empty()).ok_or("飞书未返回 WebSocket URL")?.to_string();
        let ping_interval = v["data"]["ClientConfig"]["PingInterval"].as_u64().unwrap_or(120).clamp(15, 300);
        let service_id = url::Url::parse(&ws_url)
            .ok()
            .and_then(|u| u.query_pairs().find(|(k, _)| k == "service_id").and_then(|(_, v)| v.parse::<i32>().ok()))
            .unwrap_or(0);
        Ok((ws_url, service_id, ping_interval))
    }

    async fn run_loop(self: Arc<Self>, events_tx: mpsc::UnboundedSender<InboundEvent>, on_status: StatusCallback) {
        on_status(ConnectionStatus::Starting, None, None);
        let identity_cell: Arc<Mutex<Option<BotIdentity>>> = Arc::new(Mutex::new(None));
        let slash_synced = Arc::new(AtomicBool::new(false));

        let mut backoff_secs = 3u64;
        while !self.stopped.load(Ordering::Relaxed) {
            let (ws_url, service_id, mut ping_interval_sec) = match self.fetch_ws_endpoint().await {
                Ok(x) => x,
                Err(err) => {
                    append_diagnostic(&self.paths, &self.account_id, "error", &err);
                    let id_snap = identity_cell.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    on_status(ConnectionStatus::Error, Some(err), id_snap);
                    tokio::select! {
                        _ = self.stop_notify.notified() => break,
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(60);
                    continue;
                }
            };

            let ws_stream = match connect_ws(&ws_url, Some(&self.proxy), WS_CONNECT_TIMEOUT).await {
                Ok(stream) => stream,
                Err(err) => {
                    let msg = format!("飞书 WebSocket 连接失败: {err}");
                    append_diagnostic(&self.paths, &self.account_id, "warn", &msg);
                    let id_snap = identity_cell.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    on_status(ConnectionStatus::Reconnecting, Some(msg), id_snap);
                    tokio::select! {
                        _ = self.stop_notify.notified() => break,
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(60);
                    continue;
                }
            };

            backoff_secs = 3;
            append_diagnostic(&self.paths, &self.account_id, "info", "feishu websocket connected");
            {
                let id_snap = identity_cell.lock().unwrap_or_else(|p| p.into_inner()).clone();
                on_status(ConnectionStatus::Online, None, id_snap);
            }

            // Fetch bot identity and sync slash commands asynchronously so initial WS connection is never delayed.
            let need_identity = identity_cell.lock().unwrap_or_else(|p| p.into_inner()).is_none();
            let need_slash = self.sync_slash && !slash_synced.swap(true, Ordering::Relaxed);
            if need_identity || need_slash {
                let gw_bg = Arc::clone(&self);
                let id_bg = Arc::clone(&identity_cell);
                let status_bg = Arc::clone(&on_status);
                tokio::spawn(async move {
                    if need_identity && let Some(bot) = gw_bg.fetch_bot_identity().await {
                        *id_bg.lock().unwrap_or_else(|p| p.into_inner()) = Some(bot.clone());
                        if !gw_bg.stopped.load(Ordering::Relaxed) {
                            status_bg(ConnectionStatus::Online, None, Some(bot));
                        }
                    }
                    if need_slash && !gw_bg.stopped.load(Ordering::Relaxed) {
                        let _ = gw_bg.sync_slash_commands().await;
                    }
                });
            }

            let (mut write, mut read) = ws_stream.split();
            let mut frags: HashMap<String, FragmentBuf> = HashMap::new();
            let mut last_activity = Instant::now();
            let mut ping_timer = tokio::time::interval(Duration::from_secs(ping_interval_sec));
            ping_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ping_timer.tick().await; // consume immediate tick

            // Send an initial pbbp2 ping right after connecting (matches official lark-oapi behavior).
            let init_ping = PbFrame::ping(service_id).encode();
            let mut disconnect_reason: Option<String> = None;
            if let Err(err) = write.send(WsMessage::Binary(init_ping.into())).await {
                disconnect_reason = Some(format!("发送初始飞书心跳失败: {err}"));
            } else {
                loop {
                    tokio::select! {
                        _ = self.stop_notify.notified() => {
                            let _ = write.close().await;
                            break;
                        }
                        _ = ping_timer.tick() => {
                            let dead_after = Duration::from_secs(ping_interval_sec.saturating_mul(2) + 30);
                            if last_activity.elapsed() > dead_after {
                                disconnect_reason = Some(format!(
                                    "飞书长连接心跳超时（{}s 未收到服务端响应）",
                                    last_activity.elapsed().as_secs()
                                ));
                                let _ = write.close().await;
                                break;
                            }
                            let ping = PbFrame::ping(service_id).encode();
                            if let Err(err) = write.send(WsMessage::Binary(ping.into())).await {
                                disconnect_reason = Some(format!("发送飞书心跳失败: {err}"));
                                break;
                            }
                        }
                        next = read.next() => {
                            let Some(msg_res) = next else {
                                disconnect_reason = Some("飞书 WebSocket 连接已被服务端关闭".into());
                                break;
                            };
                            let ws_msg = match msg_res {
                                Ok(m) => m,
                                Err(err) => {
                                    disconnect_reason = Some(format!("飞书 WebSocket 读取失败: {err}"));
                                    break;
                                }
                            };
                            last_activity = Instant::now();
                            match ws_msg {
                                WsMessage::Binary(bin) => {
                                    let frame = match PbFrame::decode(&bin) {
                                        Ok(f) => f,
                                        Err(err) => {
                                            append_diagnostic(
                                                &self.paths,
                                                &self.account_id,
                                                "warn",
                                                &format!("feishu pbbp2 frame decode failed: {err}"),
                                            );
                                            continue;
                                        }
                                    };
                                    let frame_type = frame.header("type").unwrap_or("");
                                    if frame.method == 0 && frame_type == "pong" {
                                        if let Some(p) = &frame.payload
                                            && let Ok(cfg) = serde_json::from_slice::<Value>(p)
                                            && let Some(pi) = cfg["PingInterval"].as_u64().filter(|&n| (15..=300).contains(&n))
                                            && pi != ping_interval_sec
                                        {
                                            ping_interval_sec = pi;
                                            ping_timer = tokio::time::interval(Duration::from_secs(ping_interval_sec));
                                            ping_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                                            ping_timer.tick().await;
                                        }
                                        continue;
                                    }
                                    if frame.method == 1 {
                                        let t0 = Instant::now();
                                        let full_payload = reassemble_fragment(&mut frags, &frame);
                                        if let Some(payload_bytes) = full_payload {
                                            let ack_data = self.process_ws_event(&payload_bytes, &events_tx);
                                            let elapsed = t0.elapsed().as_millis().to_string();
                                            let mut ack_headers: Vec<PbHeader> = frame
                                                .headers
                                                .iter()
                                                .filter(|h| h.key != "biz_rt")
                                                .cloned()
                                                .collect();
                                            ack_headers.push(PbHeader { key: "biz_rt".into(), value: elapsed });
                                            let ack_json = match ack_data {
                                                Some(val) => {
                                                    let encoded = base64::engine::general_purpose::STANDARD
                                                        .encode(val.to_string().as_bytes());
                                                    json!({ "code": 200, "data": encoded })
                                                }
                                                None => json!({ "code": 200 }),
                                            };
                                            let ack_frame = PbFrame {
                                                seq_id: frame.seq_id,
                                                log_id: frame.log_id,
                                                service: frame.service,
                                                method: frame.method,
                                                headers: ack_headers,
                                                payload_encoding: frame.payload_encoding,
                                                payload_type: frame.payload_type,
                                                payload: Some(ack_json.to_string().into_bytes()),
                                                log_id_new: frame.log_id_new,
                                            };
                                            if let Err(err) = write.send(WsMessage::Binary(ack_frame.encode().into())).await {
                                                disconnect_reason = Some(format!("发送飞书事件 ACK 失败: {err}"));
                                                break;
                                            }
                                        }
                                    }
                                }
                                WsMessage::Ping(d) => {
                                    let _ = write.send(WsMessage::Pong(d)).await;
                                }
                                WsMessage::Close(close_frame) => {
                                    disconnect_reason = Some(match close_frame {
                                        Some(cf) => format!("飞书长连接关闭 (code={}, reason={})", cf.code, cf.reason),
                                        None => "飞书长连接已关闭".into(),
                                    });
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }

            if !self.stopped.load(Ordering::Relaxed) {
                let reason = disconnect_reason.unwrap_or_else(|| "飞书长连接已断开，正在重连…".into());
                append_diagnostic(&self.paths, &self.account_id, "warn", &reason);
                let id_snap = identity_cell.lock().unwrap_or_else(|p| p.into_inner()).clone();
                on_status(ConnectionStatus::Reconnecting, Some(reason), id_snap);
                tokio::select! {
                    _ = self.stop_notify.notified() => break,
                    _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                }
                backoff_secs = (backoff_secs * 2).min(60);
            }
        }
        let id_snap = identity_cell.lock().unwrap_or_else(|p| p.into_inner()).clone();
        on_status(ConnectionStatus::Offline, None, id_snap);
    }

    fn process_ws_event(
        self: &Arc<Self>,
        payload: &[u8],
        events_tx: &mpsc::UnboundedSender<InboundEvent>,
    ) -> Option<Value> {
        let Ok(v) = serde_json::from_slice::<Value>(payload) else { return None };
        let event_id = v["header"]["event_id"].as_str().unwrap_or("");
        if !event_id.is_empty() {
            let mut seen = self.seen_events.lock().unwrap_or_else(|p| p.into_inner());
            let now = Instant::now();
            seen.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(300));
            if seen.contains_key(event_id) {
                return None;
            }
            seen.insert(event_id.to_string(), now);
        }

        let event_type = v["header"]["event_type"].as_str().unwrap_or("");
        match event_type {
            "im.message.receive_v1" => {
                // Spawn message handling so image/file downloads never push WS ACK past Feishu's 3s deadline.
                let gw = Arc::clone(self);
                let ev = v["event"].clone();
                let tx = events_tx.clone();
                tokio::spawn(async move {
                    gw.handle_im_message(&ev, &tx).await;
                });
                None
            }
            "card.action.trigger" => self.handle_card_action(&v["event"], events_tx),
            _ => None,
        }
    }

    async fn handle_im_message(&self, ev: &Value, events_tx: &mpsc::UnboundedSender<InboundEvent>) {
        // Ignore messages sent by bots to prevent loops
        if ev["sender"]["sender_type"].as_str() == Some("app") {
            return;
        }
        let sender_id = ev["sender"]["sender_id"]["open_id"].as_str().unwrap_or("").to_string();
        let msg = &ev["message"];
        let chat_id = msg["chat_id"].as_str().unwrap_or("").to_string();
        if sender_id.is_empty() || chat_id.is_empty() {
            return;
        }
        let chat_type = msg["chat_type"].as_str().unwrap_or("p2p");
        let is_group = chat_type == "group";
        let message_id = msg["message_id"].as_str().unwrap_or("").to_string();
        let msg_type = msg["message_type"].as_str().unwrap_or("text");
        let thread_id = msg["thread_id"].as_str().filter(|s| !s.is_empty()).map(String::from);

        // In group chats, require @mentioning this bot
        if is_group {
            let bot_oid = self.bot_open_id.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if !is_bot_mentioned_in_group(msg["mentions"].as_array(), bot_oid.as_deref()) {
                return;
            }
        }

        let content_raw = msg["content"].as_str().unwrap_or("{}");
        let content_json: Value = serde_json::from_str(content_raw).unwrap_or_default();
        let mut text = String::new();
        let mut attachments = Vec::new();

        match msg_type {
            "text" => {
                text = content_json["text"].as_str().unwrap_or("").to_string();
            }
            "post" => {
                // Flatten rich post blocks to text
                if let Some(blocks) = content_json["content"].as_array() {
                    let mut lines = Vec::new();
                    for row in blocks {
                        if let Some(elems) = row.as_array() {
                            let line: String =
                                elems.iter().filter_map(|el| el["text"].as_str()).collect::<Vec<_>>().join("");
                            if !line.trim().is_empty() {
                                lines.push(line);
                            }
                        }
                    }
                    text = lines.join("\n");
                }
            }
            "image" => {
                if let Some(key) = content_json["image_key"].as_str()
                    && let Ok(att) =
                        self.download_resource(&message_id, key, "image", "feishu_image.png", Some("image/png")).await
                {
                    attachments.push(att);
                }
            }
            "file" => {
                if let Some(key) = content_json["file_key"].as_str() {
                    let fname = content_json["file_name"].as_str().unwrap_or("feishu_file.bin");
                    if let Ok(att) = self.download_resource(&message_id, key, "file", fname, None).await {
                        attachments.push(att);
                    }
                }
            }
            _ => {}
        }

        // Strip Feishu mention placeholders (`@_user_1`, `@_all`)
        if let Some(mentions) = msg["mentions"].as_array() {
            for m in mentions {
                if let Some(key) = m["key"].as_str() {
                    text = text.replace(key, "");
                }
            }
        }
        text = text.trim().to_string();

        if !text.is_empty() || !attachments.is_empty() {
            let _ = events_tx.send(InboundEvent::Message(InboundMessage {
                account_id: self.account_id.clone(),
                peer_id: chat_id,
                sender_id,
                sender_name: None,
                is_group,
                message_id,
                thread_id,
                text,
                attachments,
            }));
        }
    }

    fn handle_card_action(&self, ev: &Value, events_tx: &mpsc::UnboundedSender<InboundEvent>) -> Option<Value> {
        let val = &ev["action"]["value"];
        let sender_id = ev["operator"]["open_id"].as_str().unwrap_or("").to_string();
        let sender_name = ev["operator"]["name"].as_str().map(String::from);
        let peer_id =
            ev["context"]["open_chat_id"].as_str().or_else(|| ev["open_chat_id"].as_str()).unwrap_or("").to_string();
        let message_id =
            ev["context"]["open_message_id"].as_str().or_else(|| ev["open_message_id"].as_str()).map(String::from);
        let action_name = val["action"].as_str().unwrap_or("");

        let (kind, toast) = match action_name {
            "approve" => {
                let aid = val["approvalId"].as_u64().unwrap_or(0);
                (Some(InboundActionKind::Approve { approval_id: aid, approve: true }), "已批准执行")
            }
            "reject" => {
                let aid = val["approvalId"].as_u64().unwrap_or(0);
                (Some(InboundActionKind::Approve { approval_id: aid, approve: false }), "已拒绝执行")
            }
            "ask" => {
                let qid = val["askId"].as_u64().unwrap_or(0);
                let opt = val["askOption"].as_u64().unwrap_or(0) as usize;
                (Some(InboundActionKind::AskAnswer { ask_id: qid, option_index: opt }), "已提交回答")
            }
            "command" => {
                let cmd = val["command"].as_str().map(str::trim).unwrap_or("");
                if cmd.is_empty() {
                    (None, "无效操作")
                } else {
                    (Some(InboundActionKind::Command { text: cmd.to_string() }), "已执行操作")
                }
            }
            _ => (None, "已收到操作"),
        };

        if let Some(kind) = kind {
            let _ = events_tx.send(InboundEvent::Action(InboundAction {
                account_id: self.account_id.clone(),
                peer_id,
                sender_id,
                sender_name,
                message_id,
                kind,
            }));
        }
        Some(json!({ "toast": { "type": "success", "content": toast } }))
    }

    async fn download_resource(
        &self,
        message_id: &str,
        file_key: &str,
        res_type: &str,
        name: &str,
        mime: Option<&str>,
    ) -> Result<InboundAttachment, String> {
        let tok = self.tenant_token().await?;
        let url =
            format!("{}/open-apis/im/v1/messages/{message_id}/resources/{file_key}?type={res_type}", self.open_base);
        let bytes = self
            .client
            .get(&url)
            .header("Authorization", format!("Bearer {tok}"))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .bytes()
            .await
            .map_err(|e| e.to_string())?;
        let _ = self.paths.ensure_dirs();
        let safe_name = name.replace(['/', '\\', '\0'], "_");
        let dest = self.paths.media_dir.join(format!("{}_{safe_name}", crate::runtime::now_ms()));
        std::fs::write(&dest, &bytes).map_err(|e| e.to_string())?;
        Ok(InboundAttachment {
            kind: res_type.into(),
            name: name.to_string(),
            mime_type: mime.map(String::from),
            local_path: dest,
            bytes: bytes.len() as u64,
        })
    }

    async fn send_im_message(
        &self,
        to: &str,
        msg_type: &str,
        content: Value,
        opts: &SendOpts,
    ) -> Result<String, String> {
        let content_str = serde_json::to_string(&content).map_err(|e| e.to_string())?;
        if let Some(reply_to) = opts.reply_to.as_deref().filter(|s| !s.is_empty())
            && opts.thread_id.is_some()
        {
            match self
                .api_json(
                    reqwest::Method::POST,
                    &format!("/open-apis/im/v1/messages/{reply_to}/reply"),
                    Some(json!({
                        "msg_type": msg_type,
                        "content": content_str,
                        "reply_in_thread": true,
                    })),
                )
                .await
            {
                Ok(res) => return Ok(res["data"]["message_id"].as_str().unwrap_or("").to_string()),
                Err(err) => {
                    append_diagnostic(
                        &self.paths,
                        &self.account_id,
                        "warn",
                        &format!("feishu thread reply failed ({err}), falling back to direct chat send"),
                    );
                }
            }
        }
        let id_type = receive_id_type(to);
        let res = self
            .api_json(
                reqwest::Method::POST,
                &format!("/open-apis/im/v1/messages?receive_id_type={id_type}"),
                Some(json!({
                    "receive_id": to,
                    "msg_type": msg_type,
                    "content": content_str,
                })),
            )
            .await?;
        Ok(res["data"]["message_id"].as_str().unwrap_or("").to_string())
    }

    async fn create_card_entity(&self, card_json: Value) -> Result<String, String> {
        let res = self
            .api_json(
                reqwest::Method::POST,
                "/open-apis/cardkit/v1/cards",
                Some(json!({
                    "type": "card_json",
                    "data": card_json.to_string(),
                })),
            )
            .await?;
        res["data"]["card_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from)
            .ok_or_else(|| "CardKit 未返回 card_id".into())
    }

    async fn update_card_full(&self, card_id: &str, card_json: Value, seq: u32) -> Result<(), String> {
        let _ = self
            .api_json(
                reqwest::Method::PUT,
                &format!("/open-apis/cardkit/v1/cards/{card_id}"),
                Some(json!({
                    "card": { "type": "card_json", "data": card_json.to_string() },
                    "sequence": seq,
                    "uuid": format!("u_{card_id}_{seq}"),
                })),
            )
            .await?;
        Ok(())
    }

    async fn sync_slash_commands(&self) -> Result<(), String> {
        let defs = [
            ("agents", "查看所有 Agent（ID/任务/状态）", "List all agents with status and tasks"),
            ("use", "选中并切换指定 Agent 对话", "Select an agent to chat with"),
            ("send", "直接向指定 Agent 发送消息", "Send a message to a specific agent"),
            ("new", "新建 Agent（支持指定路径）", "Create a new agent (supports path)"),
            ("workspaces", "查看可用工作区", "List workspaces"),
            ("read", "读取最新回复或终端屏幕", "Read latest output"),
            ("raw", "读取终端原始屏显", "Read raw terminal screen"),
            ("diff", "查看代码改动并导出补丁", "Show workspace diff"),
            ("model", "查看或热切模型", "View or switch model"),
            ("status", "查看 Herdr2 状态看板", "Show status dashboard"),
            ("stop", "中断当前任务", "Stop running turn"),
            ("help", "查看指令帮助", "Show help"),
        ];
        // Best-effort: list existing and create missing
        let Ok(existing) =
            self.api_json(reqwest::Method::GET, "/open-apis/application/v7/app_slash_commands", None).await
        else {
            return Ok(());
        };
        let have: Vec<String> = existing["data"]["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x["command"].as_str().map(String::from))
            .collect();
        for (cmd, zh, en) in defs {
            if have.iter().any(|c| c == cmd) {
                continue;
            }
            let _ = self
                .api_json(
                    reqwest::Method::POST,
                    "/open-apis/application/v7/app_slash_commands",
                    Some(json!({
                        "command": cmd,
                        "description": {
                            "default_value": zh,
                            "i18n": { "zh_cn": zh, "en_us": en }
                        }
                    })),
                )
                .await;
        }
        Ok(())
    }
}

fn reassemble_fragment(frags: &mut HashMap<String, FragmentBuf>, frame: &PbFrame) -> Option<Vec<u8>> {
    let payload = frame.payload.as_ref()?;
    let sum = frame.header("sum").and_then(|s| s.parse::<usize>().ok()).unwrap_or(1);
    let seq = frame.header("seq").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    if sum <= 1 {
        return Some(payload.clone());
    }
    let msg_id = frame.header("message_id")?.to_string();
    let now = Instant::now();
    frags.retain(|_, buf| now.duration_since(buf.created_at) < Duration::from_secs(10));
    let entry =
        frags.entry(msg_id.clone()).or_insert_with(|| FragmentBuf { sum, parts: BTreeMap::new(), created_at: now });
    entry.parts.insert(seq, payload.clone());
    if entry.parts.len() >= entry.sum {
        let done = frags.remove(&msg_id)?;
        let mut combined = Vec::new();
        for (_, chunk) in done.parts {
            combined.extend_from_slice(&chunk);
        }
        Some(combined)
    } else {
        None
    }
}

struct FeishuStream {
    gw: Arc<FeishuGateway>,
    card_id: String,
    peer_id: String,
    thread_id: Option<String>,
    seq: AtomicU32,
}

/// Splits normalized Markdown into a UTF-8 byte-bounded prefix for a Feishu CardKit streaming
/// card (`<= max_bytes`) plus any overflow tail, keeping fenced code blocks balanced across
/// the boundary so neither side renders broken Markdown.
pub(crate) fn split_feishu_stream_body(text: &str, max_bytes: usize) -> (String, Option<String>) {
    let limit = max_bytes.max(512);
    if text.len() <= limit {
        return (text.to_string(), None);
    }

    let mut head = String::new();
    let mut open_fence: Option<String> = None;
    let lines: Vec<&str> = text.split('\n').collect();
    let mut split_line_idx: Option<usize> = None;

    for (idx, raw_line) in lines.iter().enumerate() {
        let fence_reserve = if open_fence.is_some() { 5 } else { 0 };
        let add_len = raw_line.len() + usize::from(!head.is_empty());
        if !head.is_empty() && head.len() + add_len + fence_reserve > limit {
            split_line_idx = Some(idx);
            break;
        }
        if head.is_empty() && raw_line.len() + fence_reserve > limit {
            // Single oversized line: split cleanly on a UTF-8 char boundary.
            let budget = limit.saturating_sub(fence_reserve);
            let mut cut = 0usize;
            for (bidx, ch) in raw_line.char_indices() {
                if bidx + ch.len_utf8() > budget {
                    break;
                }
                cut = bidx + ch.len_utf8();
            }
            if cut == 0 {
                cut = raw_line.chars().next().map_or(0, char::len_utf8);
            }
            head.push_str(&raw_line[..cut]);
            let mut tail = String::from(&raw_line[cut..]);
            if idx + 1 < lines.len() {
                tail.push('\n');
                tail.push_str(&lines[idx + 1..].join("\n"));
            }
            return (head, (!tail.trim().is_empty()).then_some(tail));
        }

        if !head.is_empty() {
            head.push('\n');
        }
        head.push_str(raw_line);

        let trimmed = raw_line.trim_start();
        if trimmed.starts_with("```") {
            if open_fence.is_some() {
                open_fence = None;
            } else {
                open_fence = Some(trimmed.trim_start_matches('`').trim().to_string());
            }
        }
    }

    let Some(next_idx) = split_line_idx else {
        return (head, None);
    };

    let mut tail = String::new();
    if let Some(lang) = &open_fence {
        head.push_str("\n```");
        tail.push_str("```");
        tail.push_str(lang);
        tail.push('\n');
    }
    tail.push_str(&lines[next_idx..].join("\n"));
    let tail_trimmed = tail.trim();
    (head, (!tail_trimmed.is_empty()).then(|| tail_trimmed.to_string()))
}

impl FeishuStream {
    async fn push_content(&self, content: &str) -> Result<(), String> {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        self.gw
            .api_json(
                reqwest::Method::PUT,
                &format!("/open-apis/cardkit/v1/cards/{}/elements/stream_md/content", self.card_id),
                Some(json!({
                    "content": content,
                    "sequence": seq,
                    "uuid": format!("c_{}_{seq}", self.card_id),
                })),
            )
            .await?;
        Ok(())
    }

    async fn close_streaming_mode(&self, summary_src: &str) -> Result<(), String> {
        let summary: String = summary_src.chars().take(60).collect();
        let settings = json!({
            "config": {
                "streaming_mode": false,
                "summary": { "content": summary }
            }
        });
        let mut last_err = String::new();
        for attempt in 0..2 {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            match self
                .gw
                .api_json(
                    reqwest::Method::PATCH,
                    &format!("/open-apis/cardkit/v1/cards/{}/settings", self.card_id),
                    Some(json!({
                        "settings": settings.to_string(),
                        "sequence": seq,
                        "uuid": format!("s_{}_{seq}", self.card_id),
                    })),
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(err) => {
                    last_err = err;
                    if attempt == 0 {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                }
            }
        }
        Err(last_err)
    }
}

impl StreamSession for FeishuStream {
    fn update<'a>(&'a self, full_text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let content = normalize_feishu_markdown(full_text);
            let (head, overflow) = split_feishu_stream_body(&content, FEISHU_STREAM_CARD_MAX_BYTES);
            let body = if overflow.is_some() {
                format!("{head}\n\n> _（内容较长，完成后将自动分段补发剩余部分…）_")
            } else {
                head
            };
            self.push_content(&body).await
        })
    }

    fn finish<'a>(&'a self, final_text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let normalized = normalize_feishu_markdown(final_text);
            let (first_part, overflow) = split_feishu_stream_body(&normalized, FEISHU_STREAM_CARD_MAX_BYTES);

            // Never swallow final content push errors: if updating the card fails (e.g. 10-minute
            // CardKit streaming expiry, payload/rate error), close streaming best-effort and return
            // Err so ConversationBridge delivers the complete reply via send_chunked.
            if let Err(err) = self.push_content(&first_part).await {
                append_diagnostic(
                    &self.gw.paths,
                    &self.gw.account_id,
                    "warn",
                    &format!("feishu stream finish update failed (card={}): {err}", self.card_id),
                );
                let _ = self.close_streaming_mode(final_text).await;
                return Err(err);
            }

            if let Err(err) = self.close_streaming_mode(final_text).await {
                append_diagnostic(
                    &self.gw.paths,
                    &self.gw.account_id,
                    "warn",
                    &format!("feishu stream close_streaming_mode failed (card={}): {err}", self.card_id),
                );
            }

            if let Some(rest) = overflow {
                let chunks = split_for_im(&rest, self.gw.max_chars);
                let overflow_opts = SendOpts { reply_to: None, thread_id: self.thread_id.clone() };
                for (i, chunk) in chunks.iter().enumerate() {
                    if i > 0 {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                    }
                    if let Err(err) = self.gw.send_text(&self.peer_id, chunk, overflow_opts.clone()).await {
                        append_diagnostic(
                            &self.gw.paths,
                            &self.gw.account_id,
                            "warn",
                            &format!("feishu stream overflow chunk send failed: {err}"),
                        );
                        return Err(err);
                    }
                }
            }
            Ok(())
        })
    }

    fn abort<'a>(&'a self, reason: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _ = self.finish(reason).await;
        })
    }
}

fn build_markdown_card(md: &str) -> Value {
    json!({
        "schema": "2.0",
        "config": { "wide_screen_mode": true, "update_multi": true },
        "body": { "elements": [{ "tag": "markdown", "content": md }] }
    })
}

/// Builds a Feishu Card 2.0 with a collapsed `collapsible_panel` when `raw_text` contains a long
/// ```` ```terminal ```` block (> 12 lines), keeping IM chats clean and scannable.
fn build_collapsible_terminal_card(raw_text: &str) -> Option<Value> {
    let start_tag = "```terminal\n";
    let start = raw_text.find(start_tag)?;
    let after_start = &raw_text[start + start_tag.len()..];
    let end_rel = after_start.find("\n```").or_else(|| after_start.find("```"))?;
    let term_body = after_start[..end_rel].trim_matches('\n');
    let line_count = term_body.lines().count();
    if line_count <= 12 {
        return None;
    }

    let before = raw_text[..start].trim();
    let close_skip = if after_start[end_rel..].starts_with("\n```") { 4 } else { 3 };
    let after = after_start[end_rel + close_skip..].trim();

    let mut elements: Vec<Value> = Vec::new();
    if !before.is_empty() {
        elements.push(json!({
            "tag": "markdown",
            "content": normalize_feishu_markdown(before),
        }));
    }
    elements.push(json!({
        "tag": "collapsible_panel",
        "expanded": false,
        "header": {
            "title": {
                "tag": "plain_text",
                "content": format!("🖥️ 展开完整终端输出（{line_count} 行）"),
            }
        },
        "border": { "color": "grey", "corner_radius": "6px" },
        "vertical_spacing": "4px",
        "padding": "6px 10px 6px 10px",
        "elements": [{
            "tag": "markdown",
            "content": format!("```text\n{term_body}\n```"),
        }]
    }));
    if !after.is_empty() {
        elements.push(json!({
            "tag": "markdown",
            "content": normalize_feishu_markdown(after),
        }));
    }
    Some(json!({
        "schema": "2.0",
        "config": { "wide_screen_mode": true, "update_multi": true },
        "body": { "elements": elements }
    }))
}

fn build_agent_list_card(items: &[AgentListItem], markdown: &str) -> Value {
    let live_items: Vec<&AgentListItem> = items.iter().filter(|it| it.is_live).collect();
    let mut elements = vec![json!({
        "tag": "markdown",
        "content": normalize_feishu_markdown(markdown),
    })];
    if !live_items.is_empty() {
        let mut columns: Vec<Value> = Vec::new();
        for item in live_items.iter().take(12) {
            let label =
                if item.is_active { format!("✓ {}", item.address) } else { format!("对话 {}", item.address) };
            columns.push(json!({
                "tag": "column",
                "width": "auto",
                "elements": [{
                    "tag": "button",
                    "text": { "tag": "plain_text", "content": label },
                    "type": if item.is_active { "primary" } else { "default" },
                    "value": { "action": "command", "command": format!("/use {}", item.address) }
                }]
            }));
        }
        elements.push(json!({
            "tag": "column_set",
            "flex_mode": "flow",
            "columns": columns
        }));
    }
    json!({
        "schema": "2.0",
        "config": { "wide_screen_mode": true, "update_multi": true },
        "header": {
            "template": "blue",
            "title": {
                "tag": "plain_text",
                "content": format!("🤖 Agent 列表（共 {} 个）", items.len())
            }
        },
        "body": { "elements": elements }
    })
}

fn build_approval_card(prompt: &ApprovalPrompt, resolved: Option<(bool, &str)>) -> Value {
    let (title, template) = match resolved {
        None => (format!("⚠️ 操作权限确认 (#{})", prompt.approval_id), "orange"),
        Some((true, _)) => (format!("✅ 已批准执行 (#{})", prompt.approval_id), "green"),
        Some((false, _)) => (format!("🚫 已拒绝执行 (#{})", prompt.approval_id), "red"),
    };
    let mut md = format!("**会话**：`{}`\n**请求**：{}", prompt.target_label, prompt.title);
    if let Some(d) = &prompt.detail
        && !d.trim().is_empty()
    {
        md.push_str(&format!("\n**类型**：`{}`", d.trim()));
    }
    if let Some((approved, actor)) = resolved {
        let verb = if approved { "批准" } else { "拒绝" };
        md.push_str(&format!("\n\n**结果**：已由 `{actor}` {verb}。"));
    }
    let mut elements = vec![json!({ "tag": "markdown", "content": md })];
    if resolved.is_none() {
        elements.push(json!({
            "tag": "column_set",
            "flex_mode": "flow",
            "columns": [
                {
                    "tag": "column",
                    "width": "auto",
                    "elements": [{
                        "tag": "button",
                        "text": { "tag": "plain_text", "content": "✓ 批准执行" },
                        "type": "primary",
                        "value": { "action": "approve", "approvalId": prompt.approval_id }
                    }]
                },
                {
                    "tag": "column",
                    "width": "auto",
                    "elements": [{
                        "tag": "button",
                        "text": { "tag": "plain_text", "content": "✕ 拒绝执行" },
                        "type": "danger",
                        "value": { "action": "reject", "approvalId": prompt.approval_id }
                    }]
                }
            ]
        }));
    }
    json!({
        "schema": "2.0",
        "config": { "wide_screen_mode": true, "update_multi": true },
        "header": {
            "title": { "tag": "plain_text", "content": title },
            "template": template
        },
        "body": { "elements": elements }
    })
}

fn build_ask_card(prompt: &AskPrompt, resolved_answer: Option<&str>) -> Value {
    let (title, template) = match resolved_answer {
        None => (format!("🙋 Agent 需要你的确认 (#{})", prompt.ask_id), "blue"),
        Some(_) => (format!("✅ 已提交回答 (#{})", prompt.ask_id), "green"),
    };
    let mut md = format!("**会话**：`{}`\n\n{}", prompt.target_label, prompt.question);
    if let Some(ans) = resolved_answer {
        md.push_str(&format!("\n\n**你的回答**：{ans}"));
    }
    let mut elements = vec![json!({ "tag": "markdown", "content": md })];
    if resolved_answer.is_none() {
        for opt in &prompt.options {
            let label = match &opt.description {
                Some(d) if !d.trim().is_empty() => format!("{}. {} — {}", opt.index + 1, opt.label, d.trim()),
                _ => format!("{}. {}", opt.index + 1, opt.label),
            };
            elements.push(json!({
                "tag": "button",
                "text": { "tag": "plain_text", "content": label },
                "type": if opt.index == 0 { "primary" } else { "default" },
                "width": "fill",
                "size": "medium",
                "value": { "action": "ask", "askId": prompt.ask_id, "askOption": opt.index }
            }));
        }
    }
    json!({
        "schema": "2.0",
        "config": { "wide_screen_mode": true, "update_multi": true },
        "header": {
            "title": { "tag": "plain_text", "content": title },
            "template": template
        },
        "body": { "elements": elements }
    })
}

impl PlatformGateway for FeishuGateway {
    fn kind(&self) -> ImPlatformKind {
        ImPlatformKind::Feishu
    }

    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            supports_group: true,
            supports_media: true,
            supports_typing: false,
            supports_streaming: true,
            supports_buttons: true,
            supports_qr_login: true,
            max_message_chars: self.max_chars,
        }
    }

    fn send_text<'a>(
        &'a self,
        peer_id: &'a str,
        text: &'a str,
        opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            if let Some(card) = build_collapsible_terminal_card(text)
                && let Ok(mid) = self.send_im_message(peer_id, "interactive", card, &opts).await
            {
                return Ok(Some(mid));
            }
            let normalized = normalize_feishu_markdown(text);
            if has_markdown_table(&normalized) {
                let card = build_markdown_card(&normalized);
                if let Ok(mid) = self.send_im_message(peer_id, "interactive", card, &opts).await {
                    return Ok(Some(mid));
                }
            }
            let post = json!({
                "zh_cn": {
                    "title": "",
                    "content": [[{ "tag": "md", "text": normalized }]]
                }
            });
            match self.send_im_message(peer_id, "post", post, &opts).await {
                Ok(mid) => Ok(Some(mid)),
                Err(_) => {
                    let mid = self.send_im_message(peer_id, "text", json!({ "text": text }), &opts).await?;
                    Ok(Some(mid))
                }
            }
        })
    }

    fn send_typing<'a>(&'a self, _peer_id: &'a str, _active: bool) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn send_media<'a>(
        &'a self,
        peer_id: &'a str,
        path: &'a std::path::Path,
        _caption: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let tok = self.tenant_token().await?;
            let bytes = std::fs::read(path).map_err(|e| format!("读取文件失败: {e}"))?;
            let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file.bin").to_string();
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp");

            if is_image {
                let form =
                    Form::new().text("image_type", "message").part("image", Part::bytes(bytes).file_name(file_name));
                let resp = self
                    .client
                    .post(format!("{}/open-apis/im/v1/images", self.open_base))
                    .header("Authorization", format!("Bearer {tok}"))
                    .multipart(form)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let v: Value = resp.json().await.map_err(|e| e.to_string())?;
                let key = v["data"]["image_key"].as_str().ok_or_else(|| format!("飞书上传图片失败: {v}"))?;
                self.send_im_message(peer_id, "image", json!({ "image_key": key }), &SendOpts::default()).await?;
            } else {
                let form = Form::new()
                    .text("file_type", "stream")
                    .text("file_name", file_name.clone())
                    .part("file", Part::bytes(bytes).file_name(file_name));
                let resp = self
                    .client
                    .post(format!("{}/open-apis/im/v1/files", self.open_base))
                    .header("Authorization", format!("Bearer {tok}"))
                    .multipart(form)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let v: Value = resp.json().await.map_err(|e| e.to_string())?;
                let key = v["data"]["file_key"].as_str().ok_or_else(|| format!("飞书上传文件失败: {v}"))?;
                self.send_im_message(peer_id, "file", json!({ "file_key": key }), &SendOpts::default()).await?;
            }
            Ok(())
        })
    }

    fn start_stream<'a>(
        &'a self,
        peer_id: &'a str,
        opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<Box<dyn StreamSession>>, String>> {
        Box::pin(async move {
            let init_card = json!({
                "schema": "2.0",
                "config": {
                    "streaming_mode": true,
                    "summary": { "content": "正在思考…" },
                    "streaming_config": {
                        "print_frequency_ms": { "default": 70 },
                        "print_step": { "default": 2 },
                        "print_strategy": "fast"
                    }
                },
                "body": {
                    "elements": [{ "tag": "markdown", "element_id": "stream_md", "content": "正在思考…" }]
                }
            });
            let Ok(card_id) = self.create_card_entity(init_card).await else {
                return Ok(None);
            };
            let card_ref = json!({ "type": "card", "data": { "card_id": card_id } });
            if self.send_im_message(peer_id, "interactive", card_ref, &opts).await.is_err() {
                return Ok(None);
            }
            let gw = Arc::new(Self {
                account_id: self.account_id.clone(),
                app_id: self.app_id.clone(),
                app_secret: self.app_secret.clone(),
                open_base: self.open_base.clone(),
                proxy: self.proxy.clone(),
                sync_slash: false,
                client: self.client.clone(),
                paths: self.paths.clone(),
                max_chars: self.max_chars,
                token_cache: Arc::clone(&self.token_cache),
                bot_open_id: Mutex::new(None),
                seen_events: Mutex::new(HashMap::new()),
                stopped: AtomicBool::new(false),
                stop_notify: Notify::new(),
            });
            Ok(Some(Box::new(FeishuStream {
                gw,
                card_id,
                peer_id: peer_id.to_string(),
                thread_id: opts.thread_id,
                seq: AtomicU32::new(1),
            }) as Box<dyn StreamSession>))
        })
    }

    fn send_approval<'a>(
        &'a self,
        peer_id: &'a str,
        prompt: &'a ApprovalPrompt,
    ) -> BoxFuture<'a, Result<Option<SentCardHandle>, String>> {
        Box::pin(async move {
            let card = build_approval_card(prompt, None);
            if let Ok(card_id) = self.create_card_entity(card.clone()).await {
                let card_ref = json!({ "type": "card", "data": { "card_id": card_id } });
                let mid = self.send_im_message(peer_id, "interactive", card_ref, &SendOpts::default()).await?;
                return Ok(Some(SentCardHandle { message_id: mid, card_id: Some(card_id) }));
            }
            let mid = self.send_im_message(peer_id, "interactive", card, &SendOpts::default()).await?;
            Ok(Some(SentCardHandle { message_id: mid, card_id: None }))
        })
    }

    fn resolve_approval_card<'a>(
        &'a self,
        _peer_id: &'a str,
        handle: &'a SentCardHandle,
        prompt: &'a ApprovalPrompt,
        approved: bool,
        actor: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let updated = build_approval_card(prompt, Some((approved, actor)));
            if let Some(cid) = &handle.card_id {
                let _ = self.update_card_full(cid, updated, 1).await;
            } else if !handle.message_id.is_empty() {
                let _ = self
                    .api_json(
                        reqwest::Method::PATCH,
                        &format!("/open-apis/im/v1/messages/{}", handle.message_id),
                        Some(json!({ "content": updated.to_string() })),
                    )
                    .await;
            }
        })
    }

    fn send_ask<'a>(
        &'a self,
        peer_id: &'a str,
        prompt: &'a AskPrompt,
    ) -> BoxFuture<'a, Result<Option<SentCardHandle>, String>> {
        Box::pin(async move {
            let card = build_ask_card(prompt, None);
            if let Ok(card_id) = self.create_card_entity(card.clone()).await {
                let card_ref = json!({ "type": "card", "data": { "card_id": card_id } });
                let mid = self.send_im_message(peer_id, "interactive", card_ref, &SendOpts::default()).await?;
                return Ok(Some(SentCardHandle { message_id: mid, card_id: Some(card_id) }));
            }
            let mid = self.send_im_message(peer_id, "interactive", card, &SendOpts::default()).await?;
            Ok(Some(SentCardHandle { message_id: mid, card_id: None }))
        })
    }

    fn resolve_ask_card<'a>(
        &'a self,
        _peer_id: &'a str,
        handle: &'a SentCardHandle,
        prompt: &'a AskPrompt,
        answer_summary: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let updated = build_ask_card(prompt, Some(answer_summary));
            if let Some(cid) = &handle.card_id {
                let _ = self.update_card_full(cid, updated, 1).await;
            } else if !handle.message_id.is_empty() {
                let _ = self
                    .api_json(
                        reqwest::Method::PATCH,
                        &format!("/open-apis/im/v1/messages/{}", handle.message_id),
                        Some(json!({ "content": updated.to_string() })),
                    )
                    .await;
            }
        })
    }

    fn send_agent_list<'a>(
        &'a self,
        peer_id: &'a str,
        items: &'a [AgentListItem],
        fallback_markdown: &'a str,
        opts: SendOpts,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if !items.is_empty() && fallback_markdown.chars().count() <= 3400 {
                let card = build_agent_list_card(items, fallback_markdown);
                if self.send_im_message(peer_id, "interactive", card, &opts).await.is_ok() {
                    return Ok(());
                }
            }
            self.send_text(peer_id, fallback_markdown, opts).await?;
            Ok(())
        })
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.stop_notify.notify_waiters();
    }
}

fn is_bot_mentioned_in_group(mentions: Option<&Vec<Value>>, bot_open_id: Option<&str>) -> bool {
    mentions.is_some_and(|arr| {
        arr.iter().any(|m| {
            let oid = m["id"]["open_id"].as_str().unwrap_or("");
            match bot_open_id {
                Some(b) if !b.is_empty() => oid == b,
                _ => m["key"].as_str().is_some_and(|k| k.starts_with("@_user_")),
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_feishu_qr_url_handles_cn_and_lark_intl() {
        let cn = build_feishu_qr_url(
            "feishu",
            "https://open.feishu.cn/page/launcher?user_code=ABCD-1234",
            Some("ABCD-1234"),
        )
        .unwrap();
        let cn_u = url::Url::parse(&cn).unwrap();
        assert_eq!(cn_u.host_str(), Some("open.feishu.cn"));
        assert_eq!(cn_u.path(), "/page/launcher");
        let cn_q: HashMap<_, _> = cn_u.query_pairs().into_owned().collect();
        assert_eq!(cn_q.get("user_code").map(String::as_str), Some("ABCD-1234"));
        assert_eq!(cn_q.get("from").map(String::as_str), Some("sdk"));
        assert_eq!(cn_q.get("tp").map(String::as_str), Some("sdk"));

        let lark =
            build_feishu_qr_url("lark", "https://open.feishu.cn/page/launcher?user_code=ABCD-1234", Some("ABCD-1234"))
                .unwrap();
        let lark_u = url::Url::parse(&lark).unwrap();
        assert_eq!(lark_u.host_str(), Some("open.larksuite.com"));
        assert_eq!(lark_u.path(), "/page/cli");
        let lark_q: HashMap<_, _> = lark_u.query_pairs().into_owned().collect();
        assert_eq!(lark_q.get("user_code").map(String::as_str), Some("ABCD-1234"));
        assert_eq!(lark_q.get("from").map(String::as_str), Some("sdk"));
    }

    #[test]
    fn group_mention_matches_bot_only_when_bot_open_id_known() {
        let other_only = vec![json!({
            "key": "@_user_1",
            "id": { "open_id": "ou_human_alice" }
        })];
        let with_bot = vec![
            json!({ "key": "@_user_1", "id": { "open_id": "ou_human_alice" } }),
            json!({ "key": "@_user_2", "id": { "open_id": "ou_bot_123" } }),
        ];
        assert!(!is_bot_mentioned_in_group(Some(&other_only), Some("ou_bot_123")));
        assert!(is_bot_mentioned_in_group(Some(&with_bot), Some("ou_bot_123")));
        assert!(is_bot_mentioned_in_group(Some(&other_only), None));
        assert!(!is_bot_mentioned_in_group(None, Some("ou_bot_123")));
    }

    #[tokio::test]
    async fn qr_register_cancels_immediately_without_waiting() {
        let cancel = Arc::new(AtomicBool::new(true));
        let notify = Arc::new(Notify::new());
        let cb: Arc<dyn Fn(LoginState) + Send + Sync> = Arc::new(|_| {});
        let res = run_feishu_qr_register("feishu", "", cancel, notify, cb).await;
        assert!(res.is_err());
    }

    #[test]
    fn collapsible_terminal_card_triggers_only_for_long_blocks() {
        let short = "🖥️ **`t1` 终端输出**\n```terminal\nline 1\nline 2\n```";
        assert!(build_collapsible_terminal_card(short).is_none());

        let long_lines = (0..16).map(|i| format!("row {i}")).collect::<Vec<_>>().join("\n");
        let long = format!("🖥️ **`t1` 终端输出**\n```terminal\n{long_lines}\n```");
        let card = build_collapsible_terminal_card(&long).expect("should build collapsible card");
        let elems = card["body"]["elements"].as_array().unwrap();
        assert_eq!(elems[0]["tag"], "markdown");
        assert_eq!(elems[1]["tag"], "collapsible_panel");
        assert_eq!(elems[1]["expanded"], false);
        assert!(elems[1]["header"]["title"]["content"].as_str().unwrap().contains("16 行"));
    }

    #[test]
    fn agent_list_card_builds_quick_switch_buttons_for_live_agents() {
        let items = vec![
            AgentListItem {
                index: 1,
                address: "a1".into(),
                name: Some("api".into()),
                is_pty: false,
                preset_or_prog: "claude".into(),
                cwd: "/work/app".into(),
                status_state: "idle".into(),
                status_detail: None,
                completed_turns: 2,
                completed_tasks: vec!["完成接口设计".into()],
                summary: None,
                is_active: true,
                is_live: true,
            },
            AgentListItem {
                index: 2,
                address: "t2".into(),
                name: None,
                is_pty: true,
                preset_or_prog: "codex".into(),
                cwd: "/work/app".into(),
                status_state: "finished".into(),
                status_detail: None,
                completed_turns: 1,
                completed_tasks: vec![],
                summary: None,
                is_active: false,
                is_live: false,
            },
        ];
        let card = build_agent_list_card(&items, "## agents");
        let elems = card["body"]["elements"].as_array().unwrap();
        assert_eq!(elems.len(), 2);
        let cols = elems[1]["columns"].as_array().unwrap();
        assert_eq!(cols.len(), 1);
        assert_eq!(cols[0]["elements"][0]["value"]["action"], "command");
        assert_eq!(cols[0]["elements"][0]["value"]["command"], "/use a1");
    }

    #[test]
    fn split_feishu_stream_body_respects_utf8_byte_budget_and_balances_code_fences() {
        let short = "简短回复";
        assert_eq!(split_feishu_stream_body(short, 1024), (short.to_string(), None));

        let mut md = String::from("## 代码分析\n```rust\n");
        for i in 0..80 {
            md.push_str(&format!("// 中文注释行 {i}: 这是一段用于测试字节上限的较长文本\n"));
        }
        md.push_str("```\n结论完成。");
        let (head, tail) = split_feishu_stream_body(&md, 1024);
        assert!(head.len() <= 1024, "head bytes {} exceeded 1024", head.len());
        assert_eq!(head.matches("```").count() % 2, 0, "head must close open code fence:\n{head}");
        let rest = tail.expect("overflow tail must be preserved");
        assert_eq!(rest.matches("```").count() % 2, 0, "tail must reopen and balance code fence:\n{rest}");
        assert!(rest.contains("结论完成。"));
    }
}
