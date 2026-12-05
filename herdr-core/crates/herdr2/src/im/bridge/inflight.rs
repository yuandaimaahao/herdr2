//! Persisted in-flight IM turns (`im.inflight.json`): every turn a bridge
//! started on an agent or terminal is recorded at dispatch and removed at
//! completion, so an `im-daemon` restart can recover a still-running turn
//! and deliver its reply instead of dropping it on the floor.

#[allow(unused_imports)]
use super::*;

/// One IM-initiated turn, persisted for the lifetime of the turn.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct PersistedInflightTurn {
    pub(super) account_id: String,
    pub(super) peer_id: String,
    pub(super) target_addr: String,
    pub(super) is_pty: bool,
    /// The turn count at dispatch; a recovery sees progress as `turn > baseline_turn`.
    pub(super) baseline_turn: u64,
    pub(super) started_ms: u64,
}

const INFLIGHT_MAX_AGE_MS: u64 = 1_800_000;

impl ConversationBridge {
    /// `im.inflight.json` sits beside the backend's IM state file.
    pub(super) fn inflight_path(&self) -> PathBuf {
        match &self.backend {
            BridgeBackend::Mux { state_path, .. } => state_path.with_file_name("im.inflight.json"),
            BridgeBackend::InProc(_) => self.host.paths().state_file.with_file_name("im.inflight.json"),
        }
    }

    fn read_inflight(&self) -> Vec<PersistedInflightTurn> {
        let Ok(raw) = std::fs::read_to_string(self.inflight_path()) else { return Vec::new() };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    fn write_inflight(&self, records: &[PersistedInflightTurn]) {
        let path = self.inflight_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(records) {
            let tmp = path.with_extension(format!("tmp.{}", crate::platform::random_hex()));
            if std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &path)).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }

    /// Records a turn at dispatch (idempotent per account+target).
    pub(super) fn persist_inflight_turn(&self, rec: PersistedInflightTurn) {
        let mut records = self.read_inflight();
        records.retain(|r| !(r.account_id == rec.account_id && r.target_addr == rec.target_addr));
        records.push(rec);
        self.write_inflight(&records);
    }

    /// Clears a finished/cancelled/failed turn.
    pub(super) fn remove_inflight_turn(&self, account_id: &str, target_addr: &str) {
        let mut records = self.read_inflight();
        let before = records.len();
        records.retain(|r| !(r.account_id == account_id && r.target_addr == target_addr));
        if records.len() != before {
            self.write_inflight(&records);
        }
    }

    /// Recovers turns persisted by a previous process: entries older than 30
    /// minutes are discarded; a turn that already finished gets its reply
    /// delivered; one still running is re-armed as a live watcher.
    pub async fn recover_inflight_turns(self: &Arc<Self>) {
        let now_ms = crate::runtime::now_ms();
        let records: Vec<PersistedInflightTurn> = self
            .read_inflight()
            .into_iter()
            .filter(|r| now_ms.saturating_sub(r.started_ms) <= INFLIGHT_MAX_AGE_MS)
            .collect();
        for rec in records {
            let Some(cfg) = self.host.account_config(&rec.account_id) else { continue };
            let Some(gw) = self.host.gateway(&rec.account_id) else { continue };
            let reply_opts = SendOpts::default();
            if rec.is_pty {
                // Re-arm the remote PTY watcher (or finish instantly when the
                // terminal has already settled).
                let status = match self.call_rpc("terminal.get", json!({ "terminal": rec.target_addr })).await {
                    Ok(v) => v
                        .get("status")
                        .and_then(|s| s.get("state"))
                        .and_then(Value::as_str)
                        .unwrap_or("idle")
                        .to_string(),
                    Err(_) => "lost".to_string(),
                };
                let reply = self.call_rpc("agent.read", json!({ "agent": rec.target_addr })).await.ok();
                let text = reply.as_ref().and_then(|v| v["text"].as_str()).unwrap_or_default().trim().to_string();
                let settled = !matches!(status.as_str(), "working" | "blocked");
                if settled && !text.is_empty() {
                    let _ = self
                        .send_chunked_for_target(&cfg, &gw, &rec.peer_id, Some(&rec.target_addr), &text, reply_opts)
                        .await;
                    self.remove_inflight_turn(&rec.account_id, &rec.target_addr);
                    continue;
                }
                if status == "working" {
                    let use_transcript = matches!(cfg.effective_cli_output_mode(), "auto" | "transcript");
                    let init_status = format_pty_dispatching_status(&rec.target_addr, false);
                    let feedback = self
                        .begin_pty_turn_feedback(&cfg, &gw, &rec.peer_id, &rec.target_addr, reply_opts, &init_status)
                        .await;
                    let baseline = self.capture_remote_pty_baseline(&rec.target_addr, "", use_transcript).await;
                    let bridge = Arc::clone(self);
                    let cfg_clone = cfg.clone();
                    let addr = rec.target_addr.clone();
                    let peer = rec.peer_id.clone();
                    tokio::spawn(async move {
                        bridge
                            .watch_remote_pty_reply_with_feedback(&cfg_clone, &gw, &peer, &addr, baseline, feedback)
                            .await;
                    });
                }
                continue;
            }
            let read = match self.call_rpc("agent.get", json!({ "agent": rec.target_addr })).await {
                Ok(v) => v,
                Err(_) => {
                    // Session gone: nothing to recover.
                    self.remove_inflight_turn(&rec.account_id, &rec.target_addr);
                    continue;
                }
            };
            let turn = read.get("turn").and_then(Value::as_u64).unwrap_or(0);
            let state = read.get("status").and_then(|s| s.get("state")).and_then(Value::as_str).unwrap_or("idle");
            if state != "working" && turn > rec.baseline_turn {
                // The turn completed while we were away: deliver its reply.
                if let Ok(v) = self.call_rpc("agent.read", json!({ "agent": rec.target_addr })).await {
                    self.record_rpc_session_meta(&rec.target_addr, &v);
                    let text = v["text"].as_str().unwrap_or_default().trim().to_string();
                    if !text.is_empty() {
                        let _ = self
                            .send_chunked_for_target(&cfg, &gw, &rec.peer_id, Some(&rec.target_addr), &text, reply_opts)
                            .await;
                    }
                }
                self.remove_inflight_turn(&rec.account_id, &rec.target_addr);
            } else if state == "working" {
                // Still running: re-arm the ACP turn watcher with the recorded baseline.
                self.register_active_turn(&cfg, &gw, &rec.peer_id, &rec.target_addr, rec.baseline_turn).await;
            } else {
                self.remove_inflight_turn(&rec.account_id, &rec.target_addr);
            }
        }
    }
}
