//! Pure-Rust QQ Official Bot API v2 gateway:
//! - App Access Token (`https://bots.qq.com/app/getAppAccessToken`) with proactive refresh
//! - Official WebSocket gateway (`GET https://api.sgroup.qq.com/gateway`) with HELLO/IDENTIFY/RESUME/HEARTBEAT
//! - C2C (`C2C_MESSAGE_CREATE`) & Group (`GROUP_AT_MESSAGE_CREATE`) + Interactive buttons (`INTERACTION_CREATE`)
//! - Passive reply anchor & quota tracking (C2C max 4 / Group max 5 + `40034005` proactive fallback)
//! - C2C `stream_messages` typewriter streaming (`input_state` 1 -> 10)
//! - Markdown (`msg_type: 2`) with automatic plain-text fallback on `50056`
//! - Typing indicator (`input_notify`) and media upload/send

use crate::im::config::{ImAccountConfig, ImAccountSecret, ImPaths, ImPlatformKind, append_diagnostic};
use crate::im::formatting::{markdown_to_plain_text, normalize_feishu_markdown};
use crate::im::platform::{
    ApprovalPrompt, AskPrompt, BotIdentity, BoxFuture, ConnectionStatus, InboundAction, InboundActionKind,
    InboundAttachment, InboundEvent, InboundMessage, PlatformCapabilities, PlatformGateway, SendOpts, SentCardHandle,
    StreamSession,
};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message as WsMessage;

const QQ_TOKEN_URL: &str = "https://bots.qq.com/app/getAppAccessToken";
const QQ_API_BASE: &str = "https://api.sgroup.qq.com";
/// `GROUP_AND_C2C (1 << 25) | INTERACTION (1 << 26)`
const QQ_INTENTS: u64 = (1 << 25) | (1 << 26);

const PASSIVE_LIMIT_C2C: u32 = 4;
const PASSIVE_LIMIT_GROUP: u32 = 5;

pub type StatusCallback = Arc<dyn Fn(ConnectionStatus, Option<String>, Option<BotIdentity>) + Send + Sync>;
pub type SessionStateCallback = Arc<dyn Fn(String, Option<u64>) + Send + Sync>;

#[derive(Clone)]
struct ReplyAnchor {
    msg_id: String,
    used: u32,
    created_at: Instant,
}

fn next_msg_seq() -> u16 {
    let ms = (crate::runtime::now_ms() % 100_000_000) as u32;
    let rand_u16 = u16::from_str_radix(&crate::platform::random_hex()[..4], 16).unwrap_or(1);
    (((ms ^ (rand_u16 as u32)) % 65535) as u16).max(1)
}

fn parse_peer(peer_id: &str) -> (bool, &str) {
    if let Some(gid) = peer_id.strip_prefix("group:") {
        (true, gid)
    } else if let Some(uid) = peer_id.strip_prefix("c2c:") {
        (false, uid)
    } else {
        (false, peer_id)
    }
}

fn strip_qq_mentions(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<@") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        if let Some(end) = after.find('>') {
            rest = &after[end + 1..];
        } else {
            out.push_str(after);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

pub struct QqGateway {
    account_id: String,
    app_id: String,
    app_secret: String,
    markdown_support: AtomicBool,
    client: reqwest::Client,
    paths: ImPaths,
    max_chars: usize,
    token_cache: tokio::sync::Mutex<Option<(String, Instant)>>,
    session_state: Mutex<(String, Option<u64>)>,
    reply_anchors: Mutex<HashMap<String, ReplyAnchor>>,
    stopped: AtomicBool,
    stop_notify: Notify,
}

impl QqGateway {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        cfg: &ImAccountConfig,
        secret: &ImAccountSecret,
        initial_session_id: String,
        initial_seq: Option<u64>,
        paths: ImPaths,
        events_tx: mpsc::UnboundedSender<InboundEvent>,
        on_status: StatusCallback,
        on_session: SessionStateCallback,
    ) -> Result<Arc<Self>, String> {
        let app_id = cfg.app_id.trim().to_string();
        let app_secret = secret.app_secret.trim().to_string();
        if app_id.is_empty() || app_secret.is_empty() {
            return Err("QQ 机器人缺少 AppID 或 AppSecret".into());
        }
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| format!("无法初始化 QQ HTTP 客户端: {e}"))?;

        let gw = Arc::new(Self {
            account_id: cfg.id.clone(),
            app_id,
            app_secret,
            markdown_support: AtomicBool::new(cfg.markdown_support),
            client,
            paths,
            max_chars: cfg.effective_max_chars().min(4500),
            token_cache: tokio::sync::Mutex::new(None),
            session_state: Mutex::new((initial_session_id, initial_seq)),
            reply_anchors: Mutex::new(HashMap::new()),
            stopped: AtomicBool::new(false),
            stop_notify: Notify::new(),
        });

        let runner = Arc::clone(&gw);
        tokio::spawn(async move {
            runner.run_loop(events_tx, on_status, on_session).await;
        });

        Ok(gw)
    }

    async fn access_token(&self, force_refresh: bool) -> Result<String, String> {
        let mut cache = self.token_cache.lock().await;
        if !force_refresh
            && let Some((tok, exp)) = cache.as_ref()
            && Instant::now() < *exp
        {
            return Ok(tok.clone());
        }
        let resp = self
            .client
            .post(QQ_TOKEN_URL)
            .json(&json!({ "appId": self.app_id, "clientSecret": self.app_secret }))
            .send()
            .await
            .map_err(|e| format!("获取 QQ AccessToken 网络错误: {e}"))?;
        let v: Value = resp.json().await.map_err(|e| format!("解析 QQ AccessToken 失败: {e}"))?;
        let tok = v["access_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("QQ 鉴权失败: {v}"))?
            .to_string();
        let expires_in =
            v["expires_in"].as_u64().or_else(|| v["expires_in"].as_str().and_then(|s| s.parse().ok())).unwrap_or(7200);
        let margin = (expires_in / 3).min(300);
        let ttl = expires_in.saturating_sub(margin).max(60);
        *cache = Some((tok.clone(), Instant::now() + Duration::from_secs(ttl)));
        Ok(tok)
    }

    async fn api_json(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, (i64, String)> {
        let tok = self.access_token(false).await.map_err(|e| (0, e))?;
        let url = format!("{QQ_API_BASE}{path}");
        let mut req = self.client.request(method, &url).header("Authorization", format!("QQBot {tok}"));
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.map_err(|e| (0, format!("QQ API {path} 网络错误: {e}")))?;
        let status = resp.status();
        let raw = resp.text().await.map_err(|e| (status.as_u16() as i64, e.to_string()))?;
        if raw.trim().is_empty() && status.is_success() {
            return Ok(json!({}));
        }
        let v: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({ "raw": raw }));
        if !status.is_success() {
            let code = v["code"].as_i64().or_else(|| v["err_code"].as_i64()).unwrap_or(status.as_u16() as i64);
            let msg = v["message"].as_str().unwrap_or(&raw);
            return Err((code, format!("QQ API {path} 失败 ({code}): {msg}")));
        }
        Ok(v)
    }

    async fn run_loop(
        self: Arc<Self>,
        events_tx: mpsc::UnboundedSender<InboundEvent>,
        on_status: StatusCallback,
        on_session: SessionStateCallback,
    ) {
        on_status(ConnectionStatus::Starting, None, None);
        let mut identity: Option<BotIdentity> = None;
        let mut backoff_secs = 3u64;

        while !self.stopped.load(Ordering::Relaxed) {
            let tok = match self.access_token(false).await {
                Ok(t) => t,
                Err(err) => {
                    append_diagnostic(&self.paths, &self.account_id, "error", &err);
                    on_status(ConnectionStatus::Error, Some(err), identity.clone());
                    tokio::select! {
                        _ = self.stop_notify.notified() => break,
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(60);
                    continue;
                }
            };

            let ws_url = match self.api_json(reqwest::Method::GET, "/gateway", None).await {
                Ok(v) => match v["url"].as_str().filter(|s| !s.is_empty()) {
                    Some(u) => u.to_string(),
                    None => {
                        let msg = format!("QQ /gateway 未返回 url: {v}");
                        on_status(ConnectionStatus::Error, Some(msg), identity.clone());
                        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                        backoff_secs = (backoff_secs * 2).min(60);
                        continue;
                    }
                },
                Err((_, err)) => {
                    append_diagnostic(&self.paths, &self.account_id, "warn", &err);
                    on_status(ConnectionStatus::Reconnecting, Some(err), identity.clone());
                    tokio::select! {
                        _ = self.stop_notify.notified() => break,
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(60);
                    continue;
                }
            };

            let ws_stream = match crate::im::ws::connect_ws(&ws_url, None, Duration::from_secs(20)).await {
                Ok(stream) => stream,
                Err(err) => {
                    let msg = format!("QQ WebSocket 连接失败: {err}");
                    append_diagnostic(&self.paths, &self.account_id, "warn", &msg);
                    on_status(ConnectionStatus::Reconnecting, Some(msg), identity.clone());
                    tokio::select! {
                        _ = self.stop_notify.notified() => break,
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(60);
                    continue;
                }
            };

            backoff_secs = 3;
            let (mut write, mut read) = ws_stream.split();
            let mut hb_interval = tokio::time::interval(Duration::from_secs(30));
            hb_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            hb_interval.tick().await;
            let mut hb_started = false;
            let mut fatal_close = false;

            loop {
                tokio::select! {
                    _ = self.stop_notify.notified() => {
                        let _ = write.close().await;
                        break;
                    }
                    _ = hb_interval.tick(), if hb_started => {
                        let seq = self.session_state.lock().unwrap_or_else(|p| p.into_inner()).1;
                        let hb = json!({ "op": 1, "d": seq });
                        if write.send(WsMessage::Text(hb.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    next = read.next() => {
                        let Some(msg_res) = next else { break };
                        let Ok(ws_msg) = msg_res else { break };
                        match ws_msg {
                            WsMessage::Text(txt) => {
                                let Ok(pkt) = serde_json::from_str::<Value>(&txt) else { continue };
                                let op = pkt["op"].as_i64().unwrap_or(-1);
                                if let Some(s) = pkt["s"].as_u64() {
                                    let mut guard = self.session_state.lock().unwrap_or_else(|p| p.into_inner());
                                    guard.1 = Some(s);
                                    let (sid, seq) = guard.clone();
                                    drop(guard);
                                    on_session(sid, seq);
                                }
                                match op {
                                    10 => {
                                        // HELLO
                                        let ms = pkt["d"]["heartbeat_interval"].as_u64().unwrap_or(30_000).clamp(5_000, 120_000);
                                        hb_interval = tokio::time::interval(Duration::from_millis(ms));
                                        hb_interval.tick().await;
                                        hb_started = true;

                                        let (sid, seq) = self.session_state.lock().unwrap_or_else(|p| p.into_inner()).clone();
                                        let auth_pkt = if !sid.is_empty() && seq.is_some() {
                                            json!({
                                                "op": 6,
                                                "d": {
                                                    "token": format!("QQBot {tok}"),
                                                    "session_id": sid,
                                                    "seq": seq.unwrap_or(0),
                                                }
                                            })
                                        } else {
                                            json!({
                                                "op": 2,
                                                "d": {
                                                    "token": format!("QQBot {tok}"),
                                                    "intents": QQ_INTENTS,
                                                    "shard": [0, 1],
                                                }
                                            })
                                        };
                                        if write.send(WsMessage::Text(auth_pkt.to_string().into())).await.is_err() {
                                            break;
                                        }
                                    }
                                    0 => {
                                        // DISPATCH
                                        let ev_name = pkt["t"].as_str().unwrap_or("");
                                        match ev_name {
                                            "READY" => {
                                                let sid = pkt["d"]["session_id"].as_str().unwrap_or("").to_string();
                                                let uid = pkt["d"]["user"]["id"].as_str().unwrap_or(&self.app_id).to_string();
                                                let uname = pkt["d"]["user"]["username"].as_str().unwrap_or("QQ Bot").to_string();
                                                let id_obj = BotIdentity { account_id: uid, display_name: uname.clone(), username: Some(uname) };
                                                identity = Some(id_obj.clone());
                                                {
                                                    let mut guard = self.session_state.lock().unwrap_or_else(|p| p.into_inner());
                                                    guard.0 = sid.clone();
                                                }
                                                on_session(sid, self.session_state.lock().unwrap_or_else(|p| p.into_inner()).1);
                                                append_diagnostic(&self.paths, &self.account_id, "info", "qq gateway READY");
                                                on_status(ConnectionStatus::Online, None, Some(id_obj));
                                            }
                                            "RESUMED" => {
                                                append_diagnostic(&self.paths, &self.account_id, "info", "qq gateway RESUMED");
                                                on_status(ConnectionStatus::Online, None, identity.clone());
                                            }
                                            "C2C_MESSAGE_CREATE" => {
                                                self.handle_c2c_message(&pkt["d"], &events_tx).await;
                                            }
                                            "GROUP_AT_MESSAGE_CREATE" => {
                                                self.handle_group_message(&pkt["d"], &events_tx).await;
                                            }
                                            "INTERACTION_CREATE" => {
                                                self.handle_interaction(&pkt["d"], &events_tx).await;
                                            }
                                            _ => {}
                                        }
                                    }
                                    7 => {
                                        // RECONNECT (preserve session for RESUME)
                                        break;
                                    }
                                    9 => {
                                        // INVALID_SESSION
                                        if pkt["d"].as_bool() != Some(true) {
                                            *self.session_state.lock().unwrap_or_else(|p| p.into_inner()) = (String::new(), None);
                                            let _ = self.access_token(true).await;
                                        }
                                        tokio::time::sleep(Duration::from_secs(3)).await;
                                        break;
                                    }
                                    11 => {} // HEARTBEAT_ACK
                                    _ => {}
                                }
                            }
                            WsMessage::Close(frame) => {
                                if let Some(cf) = frame {
                                    let code: u16 = cf.code.into();
                                    if code == 4914 || code == 4915 {
                                        let fatal = format!("QQ 机器人已被下线或封禁 (close={code})，已停止重连。");
                                        append_diagnostic(&self.paths, &self.account_id, "error", &fatal);
                                        on_status(ConnectionStatus::Error, Some(fatal), identity.clone());
                                        fatal_close = true;
                                        break;
                                    }
                                    if matches!(code, 4004 | 4006 | 4007 | 4009 | 4900..=4913) {
                                        *self.session_state.lock().unwrap_or_else(|p| p.into_inner()) = (String::new(), None);
                                        let _ = self.access_token(true).await;
                                    }
                                    if code == 4008 {
                                        backoff_secs = 60;
                                    }
                                }
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }

            if fatal_close {
                return;
            }
            if !self.stopped.load(Ordering::Relaxed) {
                on_status(ConnectionStatus::Reconnecting, Some("QQ 网关已断开，正在重连…".into()), identity.clone());
                tokio::select! {
                    _ = self.stop_notify.notified() => break,
                    _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                }
                backoff_secs = (backoff_secs * 2).min(60);
            }
        }
        on_status(ConnectionStatus::Offline, None, identity);
    }

    async fn handle_c2c_message(&self, d: &Value, events_tx: &mpsc::UnboundedSender<InboundEvent>) {
        let user_openid = d["author"]["user_openid"].as_str().unwrap_or("").to_string();
        let msg_id = d["id"].as_str().unwrap_or("").to_string();
        if user_openid.is_empty() {
            return;
        }
        let peer_id = format!("c2c:{user_openid}");
        if !msg_id.is_empty() {
            self.record_anchor(&peer_id, &msg_id);
        }
        let text = d["content"].as_str().unwrap_or("").trim().to_string();
        let attachments = self.download_attachments(d["attachments"].as_array()).await;
        if !text.is_empty() || !attachments.is_empty() {
            let _ = events_tx.send(InboundEvent::Message(InboundMessage {
                account_id: self.account_id.clone(),
                peer_id,
                sender_id: user_openid,
                sender_name: None,
                is_group: false,
                message_id: msg_id,
                thread_id: None,
                text,
                attachments,
            }));
        }
    }

    async fn handle_group_message(&self, d: &Value, events_tx: &mpsc::UnboundedSender<InboundEvent>) {
        let group_openid = d["group_openid"].as_str().unwrap_or("").to_string();
        let sender_id = d["author"]["member_openid"].as_str().unwrap_or("").to_string();
        let msg_id = d["id"].as_str().unwrap_or("").to_string();
        if group_openid.is_empty() || sender_id.is_empty() {
            return;
        }
        let peer_id = format!("group:{group_openid}");
        if !msg_id.is_empty() {
            self.record_anchor(&peer_id, &msg_id);
        }
        let text = strip_qq_mentions(d["content"].as_str().unwrap_or(""));
        let attachments = self.download_attachments(d["attachments"].as_array()).await;
        if !text.is_empty() || !attachments.is_empty() {
            let _ = events_tx.send(InboundEvent::Message(InboundMessage {
                account_id: self.account_id.clone(),
                peer_id,
                sender_id,
                sender_name: d["author"]["username"].as_str().map(String::from),
                is_group: true,
                message_id: msg_id,
                thread_id: None,
                text,
                attachments,
            }));
        }
    }

    async fn handle_interaction(&self, d: &Value, events_tx: &mpsc::UnboundedSender<InboundEvent>) {
        let interaction_id = d["id"].as_str().unwrap_or("");
        if !interaction_id.is_empty() {
            // Must ACK within 5 seconds
            let _ = self
                .api_json(reqwest::Method::PUT, &format!("/interactions/{interaction_id}"), Some(json!({ "code": 0 })))
                .await;
        }
        let btn_data = d["data"]["resolved"]["button_data"].as_str().unwrap_or("");
        let Ok(parsed) = serde_json::from_str::<Value>(btn_data) else { return };

        let peer_id = if let Some(g) = d["group_openid"].as_str().filter(|s| !s.is_empty()) {
            format!("group:{g}")
        } else if let Some(u) = d["user_openid"].as_str().filter(|s| !s.is_empty()) {
            format!("c2c:{u}")
        } else {
            return;
        };
        let sender_id =
            d["group_member_openid"].as_str().or_else(|| d["user_openid"].as_str()).unwrap_or("").to_string();

        let kind = match parsed["t"].as_str().unwrap_or("") {
            "approval" => {
                let n = parsed["n"].as_u64().unwrap_or(0);
                let approve = parsed["d"].as_str() == Some("allow");
                Some(InboundActionKind::Approve { approval_id: n, approve })
            }
            "question" => {
                let q = parsed["q"].as_u64().unwrap_or(0);
                let i = parsed["i"].as_u64().unwrap_or(0) as usize;
                Some(InboundActionKind::AskAnswer { ask_id: q, option_index: i })
            }
            _ => None,
        };
        if let Some(kind) = kind {
            let _ = events_tx.send(InboundEvent::Action(InboundAction {
                account_id: self.account_id.clone(),
                peer_id,
                sender_id,
                sender_name: None,
                message_id: d["data"]["resolved"]["message_id"].as_str().map(String::from),
                kind,
            }));
        }
    }

    async fn download_attachments(&self, arr: Option<&Vec<Value>>) -> Vec<InboundAttachment> {
        let mut out = Vec::new();
        let Some(items) = arr else { return out };
        for item in items {
            let Some(url) = item["url"].as_str().filter(|s| !s.is_empty()) else { continue };
            let url = if url.starts_with("//") { format!("https:{url}") } else { url.to_string() };
            let Ok(resp) = self.client.get(&url).send().await else { continue };
            let Ok(bytes) = resp.bytes().await else { continue };
            let ct = item["content_type"].as_str().unwrap_or("application/octet-stream");
            let name = item["filename"].as_str().unwrap_or("qq_attachment.bin");
            let kind = if ct.starts_with("image/") { "image" } else { "file" };
            let _ = self.paths.ensure_dirs();
            let safe = name.replace(['/', '\\', '\0'], "_");
            let dest = self.paths.media_dir.join(format!("{}_{safe}", crate::runtime::now_ms()));
            if std::fs::write(&dest, &bytes).is_ok() {
                out.push(InboundAttachment {
                    kind: kind.into(),
                    name: name.to_string(),
                    mime_type: Some(ct.to_string()),
                    local_path: dest,
                    bytes: bytes.len() as u64,
                });
            }
        }
        out
    }

    fn record_anchor(&self, peer_id: &str, msg_id: &str) {
        self.reply_anchors.lock().unwrap_or_else(|p| p.into_inner()).insert(
            peer_id.to_string(),
            ReplyAnchor { msg_id: msg_id.to_string(), used: 0, created_at: Instant::now() },
        );
    }

    fn claim_passive_msg_id(&self, peer_id: &str, is_group: bool) -> Option<String> {
        let limit = if is_group { PASSIVE_LIMIT_GROUP } else { PASSIVE_LIMIT_C2C };
        let ttl = if is_group { Duration::from_secs(280) } else { Duration::from_secs(3500) };
        let mut guard = self.reply_anchors.lock().unwrap_or_else(|p| p.into_inner());
        let anchor = guard.get_mut(peer_id)?;
        if anchor.created_at.elapsed() >= ttl || anchor.used >= limit {
            return None;
        }
        anchor.used += 1;
        Some(anchor.msg_id.clone())
    }

    async fn send_message_payload(
        &self,
        peer_id: &str,
        text: &str,
        keyboard: Option<Value>,
        prefer_markdown: bool,
    ) -> Result<Option<String>, String> {
        let (is_group, target_id) = parse_peer(peer_id);
        let endpoint = if is_group {
            format!("/v2/groups/{target_id}/messages")
        } else {
            format!("/v2/users/{target_id}/messages")
        };
        let msg_id = self.claim_passive_msg_id(peer_id, is_group);
        let use_md = prefer_markdown && self.markdown_support.load(Ordering::Relaxed);

        let build_body = |md: bool, passive_id: Option<&str>| {
            let mut body = if md {
                let md_text = normalize_feishu_markdown(text);
                json!({
                    "msg_type": 2,
                    "markdown": { "content": md_text },
                    "msg_seq": next_msg_seq(),
                })
            } else {
                let plain = markdown_to_plain_text(text);
                json!({
                    "msg_type": 0,
                    "content": plain,
                    "msg_seq": next_msg_seq(),
                })
            };
            if let Some(pid) = passive_id {
                body["msg_id"] = json!(pid);
            }
            if let Some(kb) = &keyboard
                && md
            {
                body["keyboard"] = kb.clone();
            }
            body
        };

        match self.api_json(reqwest::Method::POST, &endpoint, Some(build_body(use_md, msg_id.as_deref()))).await {
            Ok(v) => Ok(v["id"].as_str().map(String::from)),
            Err((50056, _)) if use_md => {
                // Bot lacks Markdown permission -> permanently downgrade to plain text
                self.markdown_support.store(false, Ordering::Relaxed);
                let v = self
                    .api_json(reqwest::Method::POST, &endpoint, Some(build_body(false, msg_id.as_deref())))
                    .await
                    .map_err(|(_, e)| e)?;
                Ok(v["id"].as_str().map(String::from))
            }
            Err((40034005, _)) if msg_id.is_some() => {
                // Expired msg_id -> retry once proactively without msg_id
                let v = self
                    .api_json(reqwest::Method::POST, &endpoint, Some(build_body(use_md, None)))
                    .await
                    .map_err(|(_, e)| e)?;
                Ok(v["id"].as_str().map(String::from))
            }
            Err((_, e)) => Err(e),
        }
    }
}

struct QqC2cStream {
    gw: Arc<QqGateway>,
    openid: String,
    msg_id: String,
    msg_seq: u16,
    index: AtomicU32,
    stream_msg_id: Mutex<Option<String>>,
}

impl QqC2cStream {
    async fn send_frame(&self, content: &str, input_state: u8) -> Result<(), String> {
        let idx = self.index.fetch_add(1, Ordering::Relaxed);
        let sid = self.stream_msg_id.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let mut body = json!({
            "input_mode": "replace",
            "input_state": input_state,
            "content_type": "markdown",
            "content_raw": content,
            "event_id": self.msg_id,
            "msg_id": self.msg_id,
            "msg_seq": self.msg_seq,
            "index": idx,
        });
        if let Some(s) = sid {
            body["stream_msg_id"] = json!(s);
        }
        let v = self
            .gw
            .api_json(reqwest::Method::POST, &format!("/v2/users/{}/stream_messages", self.openid), Some(body))
            .await
            .map_err(|(_, e)| e)?;
        if let Some(id) = v["id"].as_str().filter(|s| !s.is_empty()) {
            let mut guard = self.stream_msg_id.lock().unwrap_or_else(|p| p.into_inner());
            if guard.is_none() {
                *guard = Some(id.to_string());
            }
        }
        Ok(())
    }
}

impl StreamSession for QqC2cStream {
    fn update<'a>(&'a self, full_text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.send_frame(full_text, 1).await })
    }

    fn finish<'a>(&'a self, final_text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.send_frame(final_text, 10).await })
    }

    fn abort<'a>(&'a self, reason: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _ = self.send_frame(reason, 10).await;
        })
    }
}

impl PlatformGateway for QqGateway {
    fn kind(&self) -> ImPlatformKind {
        ImPlatformKind::Qq
    }

    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            supports_group: true,
            supports_media: true,
            supports_typing: true,
            supports_streaming: true,
            supports_buttons: true,
            supports_qr_login: false,
            max_message_chars: self.max_chars,
        }
    }

    fn send_text<'a>(
        &'a self,
        peer_id: &'a str,
        text: &'a str,
        _opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move { self.send_message_payload(peer_id, text, None, true).await })
    }

    fn send_typing<'a>(&'a self, peer_id: &'a str, active: bool) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !active {
                return;
            }
            let (is_group, openid) = parse_peer(peer_id);
            if is_group {
                return;
            }
            let msg_id =
                self.reply_anchors.lock().unwrap_or_else(|p| p.into_inner()).get(peer_id).map(|a| a.msg_id.clone());
            let mut body = json!({
                "msg_type": 6,
                "input_notify": { "input_type": 1, "input_second": 30 },
                "msg_seq": next_msg_seq(),
            });
            if let Some(pid) = msg_id {
                body["msg_id"] = json!(pid);
            }
            let _ = self.api_json(reqwest::Method::POST, &format!("/v2/users/{openid}/messages"), Some(body)).await;
        })
    }

    fn send_media<'a>(
        &'a self,
        peer_id: &'a str,
        path: &'a std::path::Path,
        _caption: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let (is_group, target_id) = parse_peer(peer_id);
            let bytes = std::fs::read(path).map_err(|e| format!("读取文件失败: {e}"))?;
            let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file.bin");
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            let file_type = match ext.as_str() {
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => 1,
                "mp4" | "mov" | "webm" => 2,
                "silk" | "amr" | "wav" | "mp3" => 3,
                _ => 4,
            };
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let upload_ep =
                if is_group { format!("/v2/groups/{target_id}/files") } else { format!("/v2/users/{target_id}/files") };
            let mut up_body = json!({
                "file_type": file_type,
                "srv_send_msg": false,
                "file_data": b64,
            });
            if file_type == 4 {
                up_body["file_name"] = json!(file_name);
            }
            let res = self.api_json(reqwest::Method::POST, &upload_ep, Some(up_body)).await.map_err(|(_, e)| e)?;
            let file_info = res["file_info"].as_str().ok_or("QQ 文件上传未返回 file_info")?;
            let msg_ep = if is_group {
                format!("/v2/groups/{target_id}/messages")
            } else {
                format!("/v2/users/{target_id}/messages")
            };
            let mut msg_body = json!({
                "msg_type": 7,
                "media": { "file_info": file_info },
                "msg_seq": next_msg_seq(),
            });
            if let Some(pid) = self.claim_passive_msg_id(peer_id, is_group) {
                msg_body["msg_id"] = json!(pid);
            }
            self.api_json(reqwest::Method::POST, &msg_ep, Some(msg_body)).await.map_err(|(_, e)| e)?;
            Ok(())
        })
    }

    fn start_stream<'a>(
        &'a self,
        peer_id: &'a str,
        _opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<Box<dyn StreamSession>>, String>> {
        Box::pin(async move {
            let (is_group, openid) = parse_peer(peer_id);
            if is_group {
                return Ok(None); // QQ stream_messages is C2C-only
            }
            let Some(msg_id) = self.claim_passive_msg_id(peer_id, false) else {
                return Ok(None);
            };
            let gw = Arc::new(Self {
                account_id: self.account_id.clone(),
                app_id: self.app_id.clone(),
                app_secret: self.app_secret.clone(),
                markdown_support: AtomicBool::new(self.markdown_support.load(Ordering::Relaxed)),
                client: self.client.clone(),
                paths: self.paths.clone(),
                max_chars: self.max_chars,
                token_cache: tokio::sync::Mutex::new(self.token_cache.lock().await.clone()),
                session_state: Mutex::new((String::new(), None)),
                reply_anchors: Mutex::new(HashMap::new()),
                stopped: AtomicBool::new(false),
                stop_notify: Notify::new(),
            });
            let stream = QqC2cStream {
                gw,
                openid: openid.to_string(),
                msg_id,
                msg_seq: next_msg_seq(),
                index: AtomicU32::new(0),
                stream_msg_id: Mutex::new(None),
            };
            Ok(Some(Box::new(stream) as Box<dyn StreamSession>))
        })
    }

    fn send_approval<'a>(
        &'a self,
        peer_id: &'a str,
        prompt: &'a ApprovalPrompt,
    ) -> BoxFuture<'a, Result<Option<SentCardHandle>, String>> {
        Box::pin(async move {
            let text = format!(
                "⚠️ **操作权限确认 (#{})**\n- **会话**：{}\n- **请求**：{}\n\n> 点击下方按钮或回复 `/yes` / `/no`（或 `1` / `2`）。",
                prompt.approval_id, prompt.target_label, prompt.title
            );
            let nonce = &crate::platform::random_hex()[..6];
            let allow_data = json!({ "t": "approval", "n": prompt.approval_id, "s": nonce, "d": "allow" }).to_string();
            let deny_data = json!({ "t": "approval", "n": prompt.approval_id, "s": nonce, "d": "deny" }).to_string();
            let kb = json!({
                "content": {
                    "rows": [{
                        "buttons": [
                            {
                                "id": format!("allow_{}", prompt.approval_id),
                                "render_data": { "label": "✓ 批准执行", "visited_label": "已批准", "style": 1 },
                                "action": { "type": 1, "permission": { "type": 2 }, "click_limit": 1, "data": allow_data, "unsupport_tips": "请回复 /yes" }
                            },
                            {
                                "id": format!("deny_{}", prompt.approval_id),
                                "render_data": { "label": "✕ 拒绝执行", "visited_label": "已拒绝", "style": 0 },
                                "action": { "type": 1, "permission": { "type": 2 }, "click_limit": 1, "data": deny_data, "unsupport_tips": "请回复 /no" }
                            }
                        ]
                    }]
                }
            });
            let mid = self.send_message_payload(peer_id, &text, Some(kb), true).await?;
            Ok(mid.map(|message_id| SentCardHandle { message_id, card_id: None }))
        })
    }

    fn send_ask<'a>(
        &'a self,
        peer_id: &'a str,
        prompt: &'a AskPrompt,
    ) -> BoxFuture<'a, Result<Option<SentCardHandle>, String>> {
        Box::pin(async move {
            let mut lines = vec![
                format!("🙋 **Agent 需要你的确认 (#{})**", prompt.ask_id),
                format!("- **会话**：{}", prompt.target_label),
                String::new(),
                prompt.question.clone(),
            ];
            let mut rows = Vec::new();
            for opt in &prompt.options {
                lines.push(format!("{}. **{}**", opt.index + 1, opt.label));
                let data = json!({ "t": "question", "q": prompt.ask_id, "i": opt.index }).to_string();
                rows.push(json!({
                    "buttons": [{
                        "id": format!("ask_{}_{}", prompt.ask_id, opt.index),
                        "render_data": { "label": format!("{}. {}", opt.index + 1, opt.label), "visited_label": "已选择", "style": if opt.index == 0 { 1 } else { 0 } },
                        "action": { "type": 1, "permission": { "type": 2 }, "click_limit": 1, "data": data, "unsupport_tips": "请回复 /ask 编号" }
                    }]
                }));
            }
            lines.push(String::new());
            lines.push("> 点击按钮或回复选项编号 / `/ask <回复>` 作答。".into());
            let kb = (!rows.is_empty()).then(|| json!({ "content": { "rows": rows } }));
            let mid = self.send_message_payload(peer_id, &lines.join("\n"), kb, true).await?;
            Ok(mid.map(|message_id| SentCardHandle { message_id, card_id: None }))
        })
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.stop_notify.notify_waiters();
    }
}
