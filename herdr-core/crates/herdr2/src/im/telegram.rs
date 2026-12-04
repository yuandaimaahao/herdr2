//! Pure-Rust Telegram Bot API gateway (Long Polling, HTML formatting, streaming editMessageText,
//! inline keyboard approvals & ask_user, media upload/download, HTTP/HTTPS/SOCKS proxy support).

use crate::im::config::{ImAccountConfig, ImAccountSecret, ImPaths, ImPlatformKind, append_diagnostic};
use crate::im::formatting::format_telegram_html;
use crate::im::platform::{
    AgentListItem, ApprovalPrompt, AskPrompt, BotIdentity, BoxFuture, ConnectionStatus, InboundAction,
    InboundActionKind, InboundAttachment, InboundEvent, InboundMessage, PlatformCapabilities, PlatformGateway,
    SendOpts, SentCardHandle, StreamSession,
};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

const POLL_TIMEOUT_SEC: u64 = 30;
const STREAM_ROLLOVER_CHARS: usize = 3800;

pub type StatusCallback = Arc<dyn Fn(ConnectionStatus, Option<String>, Option<BotIdentity>) + Send + Sync>;
pub type OffsetCallback = Arc<dyn Fn(i64) + Send + Sync>;

pub struct TelegramGateway {
    account_id: String,
    token: String,
    api_base: String,
    client: reqwest::Client,
    paths: ImPaths,
    max_chars: usize,
    offset: AtomicI64,
    stopped: AtomicBool,
    stop_notify: Notify,
}

impl TelegramGateway {
    pub fn spawn(
        cfg: &ImAccountConfig,
        secret: &ImAccountSecret,
        initial_offset: i64,
        paths: ImPaths,
        events_tx: mpsc::UnboundedSender<InboundEvent>,
        on_status: StatusCallback,
        on_offset: OffsetCallback,
    ) -> Result<Arc<Self>, String> {
        let token = secret.bot_token.trim().to_string();
        if !token.contains(':') {
            return Err("Telegram Bot Token 格式无效（应为 <bot_id>:<secret>）".into());
        }
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(POLL_TIMEOUT_SEC + 20));
        let proxy = cfg.proxy.trim();
        if !proxy.is_empty() {
            let p = reqwest::Proxy::all(proxy).map_err(|e| format!("无效代理地址 {proxy:?}: {e}"))?;
            builder = builder.proxy(p);
        }
        let client = builder.build().map_err(|e| format!("无法创建 Telegram HTTP 客户端: {e}"))?;
        let api_base = cfg.api_base.trim().trim_end_matches('/').to_string();
        let api_base = if api_base.is_empty() { "https://api.telegram.org".into() } else { api_base };

        let gw = Arc::new(Self {
            account_id: cfg.id.clone(),
            token,
            api_base,
            client,
            paths,
            max_chars: cfg.effective_max_chars().min(4096),
            offset: AtomicI64::new(initial_offset),
            stopped: AtomicBool::new(false),
            stop_notify: Notify::new(),
        });

        let runner = Arc::clone(&gw);
        tokio::spawn(async move {
            runner.run_loop(events_tx, on_status, on_offset).await;
        });

        Ok(gw)
    }

    fn url(&self, method: &str) -> String {
        format!("{}/bot{}/{method}", self.api_base, self.token)
    }

    async fn call_api(&self, method: &str, body: Value) -> Result<Value, String> {
        let resp = self
            .client
            .post(self.url(method))
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Telegram {method} 网络错误: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| format!("Telegram {method} 读取响应失败: {e}"))?;
        let json: Value =
            serde_json::from_str(&text).map_err(|e| format!("Telegram {method} JSON 解析失败 (HTTP {status}): {e}"))?;
        if json["ok"].as_bool() == Some(true) {
            Ok(json["result"].clone())
        } else {
            let code = json["error_code"].as_i64().unwrap_or(status.as_u16() as i64);
            let desc = json["description"].as_str().unwrap_or(&text);
            Err(format!("Telegram {method} 失败 ({code}): {desc}"))
        }
    }

    async fn run_loop(
        self: Arc<Self>,
        events_tx: mpsc::UnboundedSender<InboundEvent>,
        on_status: StatusCallback,
        on_offset: OffsetCallback,
    ) {
        on_status(ConnectionStatus::Starting, None, None);

        // Verify token via getMe
        let bot_info = match self.call_api("getMe", json!({})).await {
            Ok(me) => {
                let id = me["id"].as_i64().map(|n| n.to_string()).unwrap_or_default();
                let username = me["username"].as_str().map(String::from);
                let first_name = me["first_name"].as_str().unwrap_or("Telegram Bot").to_string();
                let identity = BotIdentity {
                    account_id: username.as_ref().map(|u| format!("@{u}")).unwrap_or(id),
                    display_name: first_name,
                    username,
                };
                append_diagnostic(
                    &self.paths,
                    &self.account_id,
                    "info",
                    &format!("telegram connected as {}", identity.account_id),
                );
                on_status(ConnectionStatus::Online, None, Some(identity.clone()));
                // Best-effort command menu registration
                let _ = self.register_commands().await;
                Some(identity)
            }
            Err(err) => {
                append_diagnostic(&self.paths, &self.account_id, "error", &err);
                on_status(ConnectionStatus::Error, Some(err), None);
                return;
            }
        };

        let mut backoff_secs = 2u64;
        while !self.stopped.load(Ordering::Relaxed) {
            let offset = self.offset.load(Ordering::Relaxed);
            let poll_fut = self.call_api(
                "getUpdates",
                json!({
                    "offset": offset,
                    "timeout": POLL_TIMEOUT_SEC,
                    "allowed_updates": ["message", "callback_query"],
                }),
            );
            let res = tokio::select! {
                _ = self.stop_notify.notified() => break,
                r = poll_fut => r,
            };

            match res {
                Ok(Value::Array(updates)) => {
                    backoff_secs = 2;
                    for upd in updates {
                        if let Some(uid) = upd["update_id"].as_i64() {
                            let next = uid + 1;
                            if next > self.offset.load(Ordering::Relaxed) {
                                self.offset.store(next, Ordering::Relaxed);
                                on_offset(next);
                            }
                        }
                        self.handle_update(upd, &events_tx).await;
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    if self.stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    append_diagnostic(&self.paths, &self.account_id, "warn", &format!("poll error: {err}"));
                    on_status(ConnectionStatus::Reconnecting, Some(err), bot_info.clone());
                    tokio::select! {
                        _ = self.stop_notify.notified() => break,
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(30);
                    if !self.stopped.load(Ordering::Relaxed) {
                        on_status(ConnectionStatus::Online, None, bot_info.clone());
                    }
                }
            }
        }
        on_status(ConnectionStatus::Offline, None, bot_info);
    }

    async fn register_commands(&self) -> Result<(), String> {
        let cmds = json!([
            {"command": "sessions", "description": "查看在线 ACP 智能体与终端"},
            {"command": "use", "description": "切换活动会话 (/use 1)"},
            {"command": "new", "description": "新建 ACP 会话"},
            {"command": "workspaces", "description": "查看可用工作区"},
            {"command": "read", "description": "读取最新回复或终端屏幕"},
            {"command": "diff", "description": "查看工作区改动并导出补丁"},
            {"command": "model", "description": "查看或热切模型"},
            {"command": "preset", "description": "切换默认 ACP 预设"},
            {"command": "status", "description": "查看 Herdr2 状态看板"},
            {"command": "stop", "description": "中断当前任务"},
            {"command": "end", "description": "解绑当前会话"},
            {"command": "help", "description": "查看指令帮助"},
        ]);
        let _ = self.call_api("setMyCommands", json!({"commands": cmds})).await;
        Ok(())
    }

    async fn handle_update(&self, upd: Value, events_tx: &mpsc::UnboundedSender<InboundEvent>) {
        if let Some(cb) = upd.get("callback_query") {
            let query_id = cb["id"].as_str().unwrap_or("");
            let sender_id = cb["from"]["id"].as_i64().map(|n| n.to_string()).unwrap_or_default();
            let sender_name = cb["from"]["username"]
                .as_str()
                .map(|u| format!("@{u}"))
                .or_else(|| cb["from"]["first_name"].as_str().map(String::from));
            let peer_id =
                cb["message"]["chat"]["id"].as_i64().map(|n| n.to_string()).unwrap_or_else(|| sender_id.clone());
            let message_id = cb["message"]["message_id"].as_i64().map(|n| n.to_string());
            let data = cb["data"].as_str().unwrap_or("");

            let (kind, toast) = if let Some(rest) = data.strip_prefix("approve:") {
                let id = rest.parse::<u64>().unwrap_or(0);
                (Some(InboundActionKind::Approve { approval_id: id, approve: true }), "已批准")
            } else if let Some(rest) = data.strip_prefix("reject:") {
                let id = rest.parse::<u64>().unwrap_or(0);
                (Some(InboundActionKind::Approve { approval_id: id, approve: false }), "已拒绝")
            } else if let Some(rest) = data.strip_prefix("ask:") {
                let mut parts = rest.split(':');
                let ask_id = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let opt = parts.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
                (Some(InboundActionKind::AskAnswer { ask_id, option_index: opt }), "已提交回答")
            } else if let Some(rest) = data.strip_prefix("cmd:") {
                (Some(InboundActionKind::Command { text: format!("/{}", rest.replace(':', " ")) }), "已执行")
            } else {
                (None, "")
            };

            if !query_id.is_empty() {
                let _ =
                    self.call_api("answerCallbackQuery", json!({"callback_query_id": query_id, "text": toast})).await;
            }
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
            return;
        }

        let Some(msg) = upd.get("message") else { return };
        let peer_id = msg["chat"]["id"].as_i64().map(|n| n.to_string()).unwrap_or_default();
        let sender_id = msg["from"]["id"].as_i64().map(|n| n.to_string()).unwrap_or_default();
        if peer_id.is_empty() || sender_id.is_empty() {
            return;
        }
        let sender_name = msg["from"]["username"]
            .as_str()
            .map(|u| format!("@{u}"))
            .or_else(|| msg["from"]["first_name"].as_str().map(String::from));
        let chat_type = msg["chat"]["type"].as_str().unwrap_or("private");
        let is_group = matches!(chat_type, "group" | "supergroup");
        let message_id = msg["message_id"].as_i64().map(|n| n.to_string()).unwrap_or_default();
        let text = msg["text"].as_str().or_else(|| msg["caption"].as_str()).unwrap_or("").to_string();

        let mut attachments = Vec::new();
        if let Some(photos) = msg["photo"].as_array()
            && let Some(best) = photos.last()
            && let Some(fid) = best["file_id"].as_str()
            && let Ok(att) = self.download_file(fid, "image", None, Some("image/jpeg")).await
        {
            attachments.push(att);
        }
        if let Some(doc) = msg.get("document")
            && let Some(fid) = doc["file_id"].as_str()
        {
            let name = doc["file_name"].as_str().map(String::from);
            let mime = doc["mime_type"].as_str();
            let kind = if mime.is_some_and(|m| m.starts_with("image/")) { "image" } else { "file" };
            if let Ok(att) = self.download_file(fid, kind, name.as_deref(), mime).await {
                attachments.push(att);
            }
        }

        let _ = events_tx.send(InboundEvent::Message(InboundMessage {
            account_id: self.account_id.clone(),
            peer_id,
            sender_id,
            sender_name,
            is_group,
            message_id,
            thread_id: msg["message_thread_id"].as_i64().map(|n| n.to_string()),
            text,
            attachments,
        }));
    }

    async fn download_file(
        &self,
        file_id: &str,
        kind: &str,
        file_name: Option<&str>,
        mime: Option<&str>,
    ) -> Result<InboundAttachment, String> {
        let info = self.call_api("getFile", json!({"file_id": file_id})).await?;
        let file_path = info["file_path"].as_str().ok_or("missing file_path in getFile")?;
        let download_url = format!("{}/file/bot{}/{file_path}", self.api_base, self.token);
        let bytes = self
            .client
            .get(&download_url)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .bytes()
            .await
            .map_err(|e| e.to_string())?;
        let _ = self.paths.ensure_dirs();
        let name = file_name
            .map(String::from)
            .or_else(|| std::path::Path::new(file_path).file_name().and_then(|s| s.to_str()).map(String::from))
            .unwrap_or_else(|| format!("tg_{}.bin", crate::runtime::now_ms()));
        let safe_name = name.replace(['/', '\\', '\0'], "_");
        let dest = self.paths.media_dir.join(format!("{}_{safe_name}", crate::runtime::now_ms()));
        std::fs::write(&dest, &bytes).map_err(|e| e.to_string())?;
        Ok(InboundAttachment {
            kind: kind.into(),
            name,
            mime_type: mime.map(String::from),
            local_path: dest,
            bytes: bytes.len() as u64,
        })
    }

    async fn send_message_raw(
        &self,
        chat_id: &str,
        text: &str,
        reply_markup: Option<Value>,
        reply_to: Option<&str>,
    ) -> Result<i64, String> {
        let html = format_telegram_html(text);
        let mut body = json!({
            "chat_id": chat_id,
            "text": html,
            "parse_mode": "HTML",
            "disable_web_page_preview": true,
        });
        if let Some(rm) = &reply_markup {
            body["reply_markup"] = rm.clone();
        }
        if let Some(rid) = reply_to.and_then(|s| s.parse::<i64>().ok()) {
            body["reply_to_message_id"] = json!(rid);
        }
        match self.call_api("sendMessage", body).await {
            Ok(res) => Ok(res["message_id"].as_i64().unwrap_or(0)),
            Err(err) if err.contains("can't parse") || err.contains("(400)") => {
                // Automatic plain-text fallback
                let mut plain_body = json!({
                    "chat_id": chat_id,
                    "text": text.chars().take(4096).collect::<String>(),
                    "disable_web_page_preview": true,
                });
                if let Some(rm) = reply_markup {
                    plain_body["reply_markup"] = rm;
                }
                let res = self.call_api("sendMessage", plain_body).await?;
                Ok(res["message_id"].as_i64().unwrap_or(0))
            }
            Err(err) => Err(err),
        }
    }

    async fn edit_message_raw(
        &self,
        chat_id: &str,
        message_id: i64,
        text: &str,
        reply_markup: Option<Value>,
    ) -> Result<(), String> {
        let html = format_telegram_html(text);
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": html,
            "parse_mode": "HTML",
            "disable_web_page_preview": true,
        });
        if let Some(rm) = &reply_markup {
            body["reply_markup"] = rm.clone();
        }
        match self.call_api("editMessageText", body).await {
            Ok(_) => Ok(()),
            Err(err) if err.contains("message is not modified") => Ok(()),
            Err(err) if err.contains("can't parse") || err.contains("(400)") => {
                let mut plain = json!({
                    "chat_id": chat_id,
                    "message_id": message_id,
                    "text": text.chars().take(4096).collect::<String>(),
                    "disable_web_page_preview": true,
                });
                if let Some(rm) = reply_markup {
                    plain["reply_markup"] = rm;
                }
                match self.call_api("editMessageText", plain).await {
                    Ok(_) => Ok(()),
                    Err(e) if e.contains("message is not modified") => Ok(()),
                    Err(e) => Err(e),
                }
            }
            Err(err) => Err(err),
        }
    }
}

struct TelegramStream {
    gw: Arc<TelegramGateway>,
    chat_id: String,
    state: Mutex<(Option<i64>, usize)>, // (current_message_id, committed_prefix_chars)
}

impl StreamSession for TelegramStream {
    fn update<'a>(&'a self, full_text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let (msg_id, prefix_chars) = *self.state.lock().unwrap_or_else(|p| p.into_inner());
            let slice: String = full_text.chars().skip(prefix_chars).collect();
            if slice.trim().is_empty() {
                return Ok(());
            }
            // Rollover to a fresh Telegram message bubble when approaching 4096 limit
            if slice.chars().count() > STREAM_ROLLOVER_CHARS {
                let head: String = slice.chars().take(STREAM_ROLLOVER_CHARS).collect();
                if let Some(mid) = msg_id {
                    let _ = self.gw.edit_message_raw(&self.chat_id, mid, &head, None).await;
                } else {
                    let _ = self.gw.send_message_raw(&self.chat_id, &head, None, None).await;
                }
                let next_prefix = prefix_chars + STREAM_ROLLOVER_CHARS;
                let tail: String = full_text.chars().skip(next_prefix).collect();
                let new_mid = self.gw.send_message_raw(&self.chat_id, &tail, None, None).await?;
                *self.state.lock().unwrap_or_else(|p| p.into_inner()) = (Some(new_mid), next_prefix);
                return Ok(());
            }
            if let Some(mid) = msg_id {
                self.gw.edit_message_raw(&self.chat_id, mid, &slice, None).await
            } else {
                let new_mid = self.gw.send_message_raw(&self.chat_id, &slice, None, None).await?;
                *self.state.lock().unwrap_or_else(|p| p.into_inner()) = (Some(new_mid), prefix_chars);
                Ok(())
            }
        })
    }

    fn finish<'a>(&'a self, final_text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        self.update(final_text)
    }

    fn abort<'a>(&'a self, reason: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let (msg_id, _) = *self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(mid) = msg_id {
                let _ = self.gw.edit_message_raw(&self.chat_id, mid, reason, None).await;
            }
        })
    }
}

impl PlatformGateway for TelegramGateway {
    fn kind(&self) -> ImPlatformKind {
        ImPlatformKind::Telegram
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
        opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            let mid = self.send_message_raw(peer_id, text, None, opts.reply_to.as_deref()).await?;
            Ok((mid > 0).then(|| mid.to_string()))
        })
    }

    fn send_typing<'a>(&'a self, peer_id: &'a str, active: bool) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if active {
                let _ = self.call_api("sendChatAction", json!({"chat_id": peer_id, "action": "typing"})).await;
            }
        })
    }

    fn send_media<'a>(
        &'a self,
        peer_id: &'a str,
        path: &'a std::path::Path,
        caption: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let bytes = std::fs::read(path).map_err(|e| format!("读取文件失败: {e}"))?;
            let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file.bin").to_string();
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            let is_photo = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp");
            let (method, field) = if is_photo { ("sendPhoto", "photo") } else { ("sendDocument", "document") };

            let mut form =
                Form::new().text("chat_id", peer_id.to_string()).part(field, Part::bytes(bytes).file_name(file_name));
            if let Some(cap) = caption {
                form = form.text("caption", cap.to_string());
            }
            let resp = self
                .client
                .post(self.url(method))
                .multipart(form)
                .send()
                .await
                .map_err(|e| format!("Telegram {method} 上传失败: {e}"))?;
            let text = resp.text().await.map_err(|e| e.to_string())?;
            let v: Value = serde_json::from_str(&text).unwrap_or_default();
            if v["ok"].as_bool() == Some(true) {
                Ok(())
            } else {
                Err(format!("Telegram {method} 失败: {}", v["description"].as_str().unwrap_or(&text)))
            }
        })
    }

    fn start_stream<'a>(
        &'a self,
        peer_id: &'a str,
        _opts: SendOpts,
    ) -> BoxFuture<'a, Result<Option<Box<dyn StreamSession>>, String>> {
        Box::pin(async move {
            let gw = Arc::new(Self {
                account_id: self.account_id.clone(),
                token: self.token.clone(),
                api_base: self.api_base.clone(),
                client: self.client.clone(),
                paths: self.paths.clone(),
                max_chars: self.max_chars,
                offset: AtomicI64::new(0),
                stopped: AtomicBool::new(false),
                stop_notify: Notify::new(),
            });
            let stream = TelegramStream { gw, chat_id: peer_id.to_string(), state: Mutex::new((None, 0)) };
            Ok(Some(Box::new(stream) as Box<dyn StreamSession>))
        })
    }

    fn send_approval<'a>(
        &'a self,
        peer_id: &'a str,
        prompt: &'a ApprovalPrompt,
    ) -> BoxFuture<'a, Result<Option<SentCardHandle>, String>> {
        Box::pin(async move {
            let mut text = format!(
                "⚠️ **操作权限确认 (#{})**\n- **会话**：{}\n- **请求**：{}",
                prompt.approval_id, prompt.target_label, prompt.title
            );
            if let Some(detail) = &prompt.detail
                && !detail.trim().is_empty()
            {
                text.push_str(&format!("\n- **类型**：`{}`", detail.trim()));
            }
            let markup = json!({
                "inline_keyboard": [[
                    {"text": "✓ 批准执行", "callback_data": format!("approve:{}", prompt.approval_id)},
                    {"text": "✕ 拒绝执行", "callback_data": format!("reject:{}", prompt.approval_id)},
                ]]
            });
            let mid = self.send_message_raw(peer_id, &text, Some(markup), None).await?;
            Ok((mid > 0).then(|| SentCardHandle { message_id: mid.to_string(), card_id: None }))
        })
    }

    fn resolve_approval_card<'a>(
        &'a self,
        peer_id: &'a str,
        handle: &'a SentCardHandle,
        prompt: &'a ApprovalPrompt,
        approved: bool,
        actor: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Ok(mid) = handle.message_id.parse::<i64>() else { return };
            let badge = if approved { "✅ 已批准执行" } else { "🚫 已拒绝执行" };
            let updated = format!(
                "{badge}（#{}）\n- **会话**：{}\n- **请求**：{}\n- **决议人**：{actor}",
                prompt.approval_id, prompt.target_label, prompt.title
            );
            let _ = self.edit_message_raw(peer_id, mid, &updated, Some(json!({"inline_keyboard": []}))).await;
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
                let desc = opt
                    .description
                    .as_deref()
                    .filter(|d| !d.trim().is_empty())
                    .map(|d| format!(" — {d}"))
                    .unwrap_or_default();
                lines.push(format!("{}. **{}**{desc}", opt.index + 1, opt.label));
                rows.push(vec![json!({
                    "text": format!("{}. {}", opt.index + 1, opt.label),
                    "callback_data": format!("ask:{}:{}", prompt.ask_id, opt.index),
                })]);
            }
            let markup = (!rows.is_empty()).then(|| json!({"inline_keyboard": rows}));
            let mid = self.send_message_raw(peer_id, &lines.join("\n"), markup, None).await?;
            Ok((mid > 0).then(|| SentCardHandle { message_id: mid.to_string(), card_id: None }))
        })
    }

    fn resolve_ask_card<'a>(
        &'a self,
        peer_id: &'a str,
        handle: &'a SentCardHandle,
        prompt: &'a AskPrompt,
        answer_summary: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Ok(mid) = handle.message_id.parse::<i64>() else { return };
            let updated = format!(
                "✅ **已作答 (#{})**\n- **会话**：{}\n- **问题**：{}\n- **回答**：{answer_summary}",
                prompt.ask_id, prompt.target_label, prompt.question
            );
            let _ = self.edit_message_raw(peer_id, mid, &updated, Some(json!({"inline_keyboard": []}))).await;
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
            let mut rows: Vec<Vec<Value>> = Vec::new();
            let mut cur_row: Vec<Value> = Vec::new();
            for item in items.iter().filter(|it| it.is_live).take(12) {
                let cb = format!("cmd:use:{}", item.address);
                if cb.len() > 64 {
                    continue;
                }
                let text = if item.is_active {
                    format!("✅ {}", item.address)
                } else if item.is_trashed {
                    format!("♻️ {}", item.address)
                } else {
                    format!("💬 {}", item.address)
                };
                cur_row.push(json!({ "text": text, "callback_data": cb }));
                if cur_row.len() >= 2 {
                    rows.push(std::mem::take(&mut cur_row));
                }
            }
            if !cur_row.is_empty() {
                rows.push(cur_row);
            }
            let markup = (!rows.is_empty()).then(|| json!({ "inline_keyboard": rows }));
            self.send_message_raw(peer_id, fallback_markdown, markup, opts.reply_to.as_deref()).await?;
            Ok(())
        })
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.stop_notify.notify_waiters();
    }
}
