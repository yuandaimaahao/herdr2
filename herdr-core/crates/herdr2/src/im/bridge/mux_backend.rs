//! The [`herdr_proto::mux::CoreMux`] backend of `ConversationBridge`: sessions
//! and RPCs across local + WSL + SSH lines, inbound/outbound channel-FS file
//! transfer with zero OS path conversion, and mirror lookups answered from
//! the mux live event cache.

#[allow(unused_imports)]
use super::*;

use base64::Engine as _;

pub(super) const MUX_RPC_TIMEOUT: Duration = Duration::from_secs(30);

/// Runs one async mux operation from a sync method. On the production
/// multi-thread runtime this parks the current worker only; on a
/// single-threaded runtime (unit tests) it must NOT `block_in_place`, so the
/// future — which is `Send` — runs on a helper thread with its own runtime.
pub(super) fn futures_block_on<F>(fut: F) -> F::Output
where
    F: std::future::Future + Send,
    F::Output: Send,
{
    let multi = tokio::runtime::Handle::try_current()
        .ok()
        .is_some_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    if multi {
        tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(fut))
    } else {
        std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                    rt.block_on(fut)
                })
                .join()
                .unwrap_or_else(|_| panic!("mux helper thread panicked"))
        })
    }
}
pub(super) const MUX_SEND_TIMEOUT: Duration = Duration::from_secs(120);

impl ConversationBridge {
    /// A bridge speaking through the shared multi-endpoint engine. Callers
    /// keep the `live_cache` updated from the mux event feed; mirror lookups
    /// and liveness checks read it synchronously.
    pub fn new_mux(
        mux: Arc<herdr_proto::mux::CoreMux>,
        config_path: PathBuf,
        state_path: PathBuf,
        live_cache: Arc<Mutex<herdr_proto::events::EventLines>>,
        host: Arc<dyn BridgeHost>,
    ) -> Arc<Self> {
        Arc::new(Self {
            backend: BridgeBackend::Mux { mux, config_path, state_path, live_cache },
            host,
            state: Mutex::new(BridgeState {
                turns: HashMap::new(),
                pty_watchers: HashMap::new(),
                pty_cursors: HashMap::new(),
                approvals: HashMap::new(),
                asks: HashMap::new(),
                notified_requests: HashMap::new(),
                meta_cache: HashMap::new(),
            }),
        })
    }

    pub(super) fn mux(&self) -> Option<&Arc<herdr_proto::mux::CoreMux>> {
        match &self.backend {
            BridgeBackend::Mux { mux, .. } => Some(mux),
            BridgeBackend::InProc(_) => None,
        }
    }

    /// The app-config path of the backend (mirrors `core.paths.config`).
    pub(super) fn config_path(&self) -> PathBuf {
        match &self.backend {
            BridgeBackend::Mux { config_path, .. } => config_path.clone(),
            BridgeBackend::InProc(core) => core.paths.config.clone(),
        }
    }

    /// How long one RPC may take: sending a prompt (run/agent.send) starts a
    /// whole session and legitimately needs far longer.
    pub(super) fn rpc_timeout_for(method: &str) -> Duration {
        match method {
            "agent.send" | "terminal.send" | "agent.run" | "terminal.run" => MUX_SEND_TIMEOUT,
            _ => MUX_RPC_TIMEOUT,
        }
    }

    /// Sessions across every connected line, exactly as `/agents` needs them.
    /// `agent.list` / `terminal.list` already carry the Phase 1B first-party
    /// `agent_type`/`model`/`effort` metadata, so this is pure parsing.
    pub(super) async fn collect_sessions_mux(&self) -> Vec<SessionEntry> {
        let mut out = Vec::new();
        let mut records = self.mux_snapshot_records();
        if records.is_none() {
            // Fall back to one direct fan-out query when the live cache is cold.
            let agents = self.call_rpc("agent.list", json!({})).await.ok();
            let terminals = self.call_rpc("terminal.list", json!({})).await.ok();
            records = Some((agents, terminals));
        }
        let Some((agents, terminals)) = records else { return out };
        let app_trash_map = load_app_trash_map(&self.config_path());
        for rec in agents.and_then(|v| v.get("agents").and_then(Value::as_array).cloned()).unwrap_or_default() {
            let Some(address) = rec.get("address").and_then(Value::as_str).map(String::from) else { continue };
            let live = rec.get("state").and_then(Value::as_str) == Some("live");
            if is_removed_mirror(&rec, live) || is_trashed_mirror(&rec, &address, live, &app_trash_map) {
                continue;
            }
            out.push(session_entry_from_record(rec, &address, live, false));
        }
        for rec in terminals.and_then(|v| v.get("terminals").and_then(Value::as_array).cloned()).unwrap_or_default() {
            let Some(address) = rec.get("address").and_then(Value::as_str).map(String::from) else { continue };
            let live = rec.get("state").and_then(Value::as_str) == Some("live");
            if is_removed_mirror(&rec, live) || is_trashed_mirror(&rec, &address, live, &app_trash_map) {
                continue;
            }
            let argv: Vec<String> = rec
                .get("argv")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            if !is_cli_agent_mirror_terminal(&rec, &argv) {
                continue;
            }
            out.push(session_entry_from_record(rec, &address, live, true));
        }
        // Meta cache fills any field the remote list did not carry yet.
        let cache = self.state.lock().unwrap_or_else(|p| p.into_inner()).meta_cache.clone();
        for entry in out.iter_mut() {
            if let Some(cached) = cache.get(&entry.address) {
                if entry.agent_type.is_none() {
                    entry.agent_type = cached.agent_type.clone();
                }
                if entry.model.is_none() {
                    entry.model = cached.model.clone();
                }
                if entry.effort.is_none() {
                    entry.effort = cached.effort.clone();
                }
            }
        }
        out
    }

    /// `(agent.list records, terminal.list records)` from the live cache.
    fn mux_snapshot_records(&self) -> Option<(Option<Value>, Option<Value>)> {
        let live_cache = match &self.backend {
            BridgeBackend::Mux { live_cache, .. } => live_cache,
            BridgeBackend::InProc(_) => return None,
        };
        let live = live_cache.lock().unwrap_or_else(|p| p.into_inner()).live();
        let agents = live.get("agents").and_then(Value::as_array).is_none_or(|a| !a.is_empty());
        let terminals = live.get("terminals").and_then(Value::as_array).is_none_or(|a| !a.is_empty());
        if !agents && !terminals {
            return None;
        }
        Some((
            Some(json!({"agents": live.get("agents").cloned().unwrap_or_default()})),
            Some(json!({"terminals": live.get("terminals").cloned().unwrap_or_default()})),
        ))
    }

    /// A mirror record (`machine/a1`, `machine/t1`, or plain local in Mux
    /// mode) straight from the live event cache — synchronous, no RPC.
    pub(super) fn lookup_mirror_mux(&self, addr: &str) -> Option<Value> {
        let live_cache = match &self.backend {
            BridgeBackend::Mux { live_cache, .. } => live_cache,
            BridgeBackend::InProc(_) => return None,
        };
        let live = live_cache.lock().unwrap_or_else(|p| p.into_inner()).live();
        for key in ["agents", "terminals"] {
            if let Some(records) = live.get(key).and_then(Value::as_array)
                && let Some(v) = records.iter().find(|v| v.get("address").and_then(Value::as_str) == Some(addr))
            {
                return Some(v.clone());
            }
        }
        None
    }

    pub(super) async fn is_target_live_mux(&self, addr: &str) -> bool {
        let Some(rec) = self.lookup_mirror_mux(addr) else { return false };
        let live = rec.get("state").and_then(Value::as_str) == Some("live");
        let app_trash_map = load_app_trash_map(&self.config_path());
        !is_removed_mirror(&rec, live) && !is_trashed_mirror(&rec, addr, live, &app_trash_map)
    }

    /// Like [`Self::lookup_mirror_mux`], but prefers the array matching the
    /// address kind (`terminals` vs `agents`) so an agent and a terminal
    /// sharing a local id on the same line resolve to the right record.
    pub(super) fn lookup_mirror_mux_for_kind(&self, addr: &str) -> Option<Value> {
        let key = match parse_target_kind(addr) {
            Some((_, TargetKey::Terminal(_))) => "terminals",
            _ => "agents",
        };
        let live_cache = match &self.backend {
            BridgeBackend::Mux { live_cache, .. } => live_cache,
            BridgeBackend::InProc(_) => return None,
        };
        let live = live_cache.lock().unwrap_or_else(|p| p.into_inner()).live();
        if let Some(records) = live.get(key).and_then(Value::as_array)
            && let Some(v) = records.iter().find(|v| v.get("address").and_then(Value::as_str) == Some(addr))
        {
            return Some(v.clone());
        }
        self.lookup_mirror_mux(addr)
    }

    /// `(agent_type, model, effort, cwd)` for any target: cached facts first,
    /// then the mux live-cache mirror record, then one `agent.read` whose
    /// `session_meta` merges into the cache, then a best-effort `agent.get` /
    /// `terminal.get` for a still-missing cwd. Merges directly (never
    /// re-enters the sync `resolve_target_meta` dispatcher).
    pub(super) async fn resolve_target_meta_mux(&self, addr: &str) -> ResolvedSessionMeta {
        let mut meta =
            self.state.lock().unwrap_or_else(|p| p.into_inner()).meta_cache.get(addr).cloned().unwrap_or_default();
        if let Some(rec) = self.lookup_mirror_mux_for_kind(addr) {
            let mirror = match parse_target_kind(addr) {
                Some((_, TargetKey::Terminal(_))) => {
                    let raw_argv = json_str_vec(rec.get("argv")).unwrap_or_default();
                    resolve_mirror_pty_session_meta(&rec, &raw_argv)
                }
                _ => resolve_mirror_acp_session_meta(&rec),
            };
            merge_cached_session_meta(&mut meta, Some(&mirror));
            // The working directory changes over time, so the live mirror
            // record always refreshes it synchronously when it carries one.
            if let Some(cwd) = mirror.cwd {
                meta.cwd = Some(cwd);
            }
        }
        if meta.agent_type.is_some() && meta.model.is_some() && meta.effort.is_some() && meta.cwd.is_some() {
            self.state.lock().unwrap_or_else(|p| p.into_inner()).meta_cache.insert(addr.to_string(), meta.clone());
            return meta;
        }
        let needs_rpc = meta.agent_type.is_none() || meta.model.is_none() || meta.effort.is_none();
        if needs_rpc && let Ok(v) = self.call_rpc("agent.read", json!({ "agent": addr, "from_turn": u64::MAX })).await {
            merge_rpc_session_meta(&mut meta, &v);
        }
        if meta.cwd.is_none() {
            let got = match parse_target_kind(addr) {
                Some((_, TargetKey::Terminal(_))) => self.call_rpc("terminal.get", json!({ "terminal": addr })).await,
                _ => self.call_rpc("agent.get", json!({ "agent": addr })).await,
            };
            if let Ok(v) = got
                && let Some(cwd) = [
                    v.pointer("/foreground/cwd").and_then(Value::as_str),
                    v.get("reported_cwd").and_then(Value::as_str),
                    v.get("last_cwd").and_then(Value::as_str),
                    v.get("cwd").and_then(Value::as_str),
                ]
                .into_iter()
                .find_map(non_empty_cwd)
            {
                meta.cwd = Some(cwd);
            }
        }
        if meta.agent_type.is_some() || meta.model.is_some() || meta.effort.is_some() || meta.cwd.is_some() {
            self.state.lock().unwrap_or_else(|p| p.into_inner()).meta_cache.insert(addr.to_string(), meta.clone());
        }
        meta
    }

    /// Forwards one inbound IM message to any target (local or `<endpoint>/...`)
    /// purely over RPCs: `agent.put` + `agent.send` for ACP sessions,
    /// `terminal.put` + `terminal.send` + the remote PTY watcher for terminals.
    pub(super) async fn deliver_message_to_target_mux(
        self: &Arc<Self>,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        msg: &InboundMessage,
        target_addr: &str,
        text: &str,
    ) {
        let reply_opts = SendOpts { reply_to: Some(msg.message_id.clone()), thread_id: msg.thread_id.clone() };
        let Some((_, kind)) = parse_target_kind(target_addr) else {
            let _ = gw.send_text(&msg.peer_id, "❌ 当前会话地址无效，请用 `/sessions` 重新选择。", reply_opts).await;
            return;
        };
        match kind {
            TargetKey::Agent(_) => {
                let sent_text = if text.is_empty() && !msg.attachments.is_empty() {
                    "请查看随消息发送的附件。".to_string()
                } else {
                    text.to_string()
                };
                let mut content: Vec<Value> = Vec::new();
                for att in &msg.attachments {
                    let Ok(bytes) = std::fs::read(&att.local_path) else { continue };
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    let staged = self
                        .call_rpc("agent.put", json!({ "agent": target_addr, "name": att.name, "data": b64 }))
                        .await;
                    let remote_path = staged.ok().and_then(|v| v.get("path").and_then(Value::as_str).map(String::from));
                    let mime = att.mime_type.as_deref().unwrap_or("application/octet-stream");
                    if att.kind == "image" && mime.starts_with("image/") && bytes.len() <= 8 << 20 {
                        content.push(json!({"type": "image", "data": b64, "mimeType": mime}));
                    }
                    if let Some(path) = &remote_path {
                        content
                            .push(json!({"type": "resource_link", "uri": format!("file://{path}"), "name": att.name}));
                    }
                }
                let from_tag = format!("im:{}", cfg.id);
                let mut params = json!({
                    "agent": target_addr,
                    "text": sent_text,
                    "steer": cfg.steer_mode,
                    "from": from_tag,
                });
                if !content.is_empty() {
                    params["content"] = Value::Array(content);
                }
                match self.call_rpc("agent.send", params).await {
                    Ok(sent) => {
                        let turn = sent.get("turn").and_then(Value::as_u64).unwrap_or(0);
                        self.register_active_turn(cfg, gw, &msg.peer_id, target_addr, turn).await;
                    }
                    Err(err) => {
                        let _ = gw
                            .send_text(
                                &msg.peer_id,
                                &format!(
                                    "❌ 发送给 `{target_addr}` 失败：{}{}",
                                    err.message,
                                    if err.hint.is_empty() { String::new() } else { format!("\n> {}", err.hint) }
                                ),
                                reply_opts,
                            )
                            .await;
                    }
                }
            }
            TargetKey::Terminal(_) => {
                let use_transcript = matches!(cfg.effective_cli_output_mode(), "auto" | "transcript");
                let mut payload_text = text.to_string();
                if !msg.attachments.is_empty() {
                    let mut staged_notes: Vec<String> = Vec::new();
                    for att in &msg.attachments {
                        let Ok(bytes) = std::fs::read(&att.local_path) else { continue };
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        if let Ok(v) = self
                            .call_rpc("terminal.put", json!({ "terminal": target_addr, "name": att.name, "data": b64 }))
                            .await
                            && let Some(path) = v.get("path").and_then(Value::as_str)
                        {
                            staged_notes.push(format!("[附件: {path}]"));
                        }
                    }
                    if !staged_notes.is_empty() {
                        if !payload_text.is_empty() {
                            payload_text.push('\n');
                        }
                        payload_text.push_str(&staged_notes.join("\n"));
                    }
                }
                let init_status = format_pty_dispatching_status(target_addr, false);
                let mut feedback =
                    self.begin_pty_turn_feedback(cfg, gw, &msg.peer_id, target_addr, reply_opts, &init_status).await;
                let bridge = Arc::clone(self);
                let cfg_clone = cfg.clone();
                let gw_clone = Arc::clone(gw);
                let peer = msg.peer_id.clone();
                let addr = target_addr.to_string();
                tokio::spawn(async move {
                    let mut baseline = bridge.capture_remote_pty_baseline(&addr, &payload_text, use_transcript).await;
                    bridge.merge_existing_pty_cursor(&cfg_clone.id, &addr, &mut baseline);
                    let is_blocked = bridge
                        .lookup_mirror_terminal(&addr)
                        .and_then(|rec| rec["status"]["state"].as_str().map(|s| s == "blocked"))
                        .unwrap_or(false);
                    let mut send_params = json!({ "terminal": addr, "text": payload_text });
                    if is_blocked {
                        send_params["force"] = json!(true);
                    }
                    match bridge.call_rpc("terminal.send", send_params).await {
                        Ok(sent) => {
                            if let Some(t) = sent.get("turn").and_then(Value::as_u64) {
                                baseline.before_terminal_turn = t;
                            }
                            baseline.sent_started = sent.get("started").and_then(Value::as_bool);
                            let waiting = format_pty_waiting_status(&addr, 0, baseline.sent_started == Some(true));
                            bridge.push_pty_feedback_status(&cfg_clone, &addr, &mut feedback, &waiting).await;
                            bridge
                                .watch_remote_pty_reply_with_feedback(
                                    &cfg_clone, &gw_clone, &peer, &addr, baseline, feedback,
                                )
                                .await;
                        }
                        Err(err) => {
                            bridge
                                .fail_pty_turn_feedback(
                                    &cfg_clone,
                                    &gw_clone,
                                    &peer,
                                    &addr,
                                    feedback,
                                    &format!("❌ 发送给终端 `{addr}` 失败：{}", err.message),
                                )
                                .await;
                        }
                    }
                });
            }
        }
    }

    /// One `[SEND_FILE: path]` directive. Local in-proc targets keep the
    /// allowlist path; everything reachable only across a line (`endpoint/...`
    /// in InProc, or anything in Mux) is fetched with `fs.read_bytes` —
    /// bytes travel, paths never get translated between operating systems.
    pub(super) async fn deliver_send_file_directive(
        &self,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        target_addr: &str,
        raw_path: &str,
        cwd: Option<&str>,
    ) -> Result<(), String> {
        let suspicious = raw_path.split(['/', '\\']).any(|seg| seg == "..")
            || [".ssh", ".gnupg", "im.secrets.json", "ai.key", ".env", "id_rsa", "id_ed25519"]
                .iter()
                .any(|s| raw_path.contains(s));
        if suspicious {
            append_diagnostic(
                self.host.paths(),
                peer_id,
                "warn",
                &format!("blocked SEND_FILE of sensitive path: {raw_path}"),
            );
            return Err(format!("{raw_path} is not allowed"));
        }
        let local_direct = self.inproc_core().is_some() && !target_addr.contains('/');
        if local_direct && let Some(safe_path) = resolve_allowed_send_file(raw_path, cwd) {
            return gw.send_media(peer_id, &safe_path, None).await;
        }
        let endpoint = target_addr.split_once('/').map(|(e, _)| e).unwrap_or("local");
        let v = self
            .call_rpc("fs.read_bytes", json!({ "path": raw_path, "cwd": cwd, "on": endpoint, "max_bytes": 16 << 20 }))
            .await
            .map_err(|e| e.message)?;
        let data = v.get("data").and_then(Value::as_str).ok_or_else(|| format!("{raw_path} returned no data"))?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| format!("{raw_path} carried invalid base64"))?;
        let ext = std::path::Path::new(raw_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let _ = self.host.paths().ensure_dirs();
        let temp_path = self.host.paths().media_dir.join(format!(
            "im-fetch-{}-{}{ext}",
            crate::runtime::now_ms(),
            crate::platform::random_hex()
        ));
        std::fs::write(&temp_path, &bytes).map_err(|e| format!("cannot stage fetched file: {e}"))?;
        let sent = gw.send_media(peer_id, &temp_path, None).await;
        let _ = std::fs::remove_file(&temp_path);
        sent
    }

    /// `/read` in Mux mode: one `agent.read` (or `terminal.read`), reusing
    /// the remote arms' shape for both local and `<endpoint>/...` targets.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn cmd_read_mux(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        target: &str,
        lines: usize,
        force_raw: bool,
        opts: SendOpts,
    ) {
        let mode = if force_raw { "raw" } else { cfg.effective_cli_output_mode() };
        let try_transcript = matches!(mode, "auto" | "transcript");
        let raw_mode = mode == "raw";
        if try_transcript && let Ok(v) = self.call_rpc("agent.read", json!({ "agent": target, "lines": lines })).await {
            self.record_rpc_session_meta(target, &v);
            if let Some(text) = v["text"].as_str().filter(|s| !s.trim().is_empty()) {
                let _ = self.send_chunked_for_target(cfg, gw, peer_id, Some(target), text, opts).await;
                return;
            }
        }
        let text = self
            .call_rpc("terminal.read", json!({ "terminal": target, "lines": lines }))
            .await
            .ok()
            .and_then(|v| v["text"].as_str().map(String::from))
            .unwrap_or_default();
        if text.trim().is_empty() {
            let _ = gw.send_text(peer_id, &format!("ℹ️ `{target}` 暂无回复内容。"), opts).await;
            return;
        }
        let content = if raw_mode { text.clone() } else { clean_terminal_output(&text) };
        let formatted = format_pty_for_im(&content, target, cfg.effective_max_chars(), raw_mode, None);
        let _ = self.send_chunked_for_target(cfg, gw, peer_id, Some(target), &formatted.body, opts).await;
    }
}

/// One session row for `/agents`, parsed straight from a fan-out record that
/// already carries the Phase 1B first-party metadata.
fn session_entry_from_record(rec: Value, address: &str, live: bool, is_pty: bool) -> SessionEntry {
    let status = rec.pointer("/status/state").and_then(Value::as_str).unwrap_or("idle").to_string();
    let status_detail = rec
        .pointer("/status/msg")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| rec.pointer("/status/kind").and_then(Value::as_str))
        .map(String::from);
    let name = rec
        .pointer("/labels/herdr.name")
        .and_then(Value::as_str)
        .or_else(|| rec.get("name").and_then(Value::as_str))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && *s != "headless" && *s != address)
        .map(String::from);
    let agent_type = rec.get("agent_type").and_then(Value::as_str).map(String::from);
    let model =
        rec.get("model").and_then(Value::as_str).and_then(crate::im::bridge::session_meta::normalize_model_value);
    let effort = rec.get("effort").and_then(Value::as_str).map(String::from);
    let summary = rec
        .get("micro_summary")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| rec.get("semantic_title").and_then(Value::as_str).filter(|s| !s.trim().is_empty()))
        .map(String::from);
    let preset_or_prog = agent_type
        .clone()
        .or_else(|| rec.get("agent").and_then(Value::as_str).map(String::from))
        .or_else(|| {
            rec.get("argv").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str).map(String::from)
        })
        .unwrap_or_else(|| if is_pty { "shell".into() } else { "acp".into() });
    let cwd = if is_pty {
        [
            rec.pointer("/foreground/cwd").and_then(Value::as_str),
            rec.get("reported_cwd").and_then(Value::as_str),
            rec.get("last_cwd").and_then(Value::as_str),
            rec.get("cwd").and_then(Value::as_str),
        ]
        .into_iter()
        .find_map(non_empty_cwd)
        .unwrap_or_default()
    } else {
        non_empty_cwd(rec.get("cwd").and_then(Value::as_str)).unwrap_or_default()
    };
    SessionEntry {
        address: address.to_string(),
        name,
        is_pty,
        cwd,
        status,
        status_detail,
        preset_or_prog,
        agent_type,
        model,
        effort,
        completed_turns: rec.get("turn").and_then(Value::as_u64).unwrap_or(0),
        completed_tasks: Vec::new(),
        summary,
        is_live: live,
        is_trashed: false,
    }
}
