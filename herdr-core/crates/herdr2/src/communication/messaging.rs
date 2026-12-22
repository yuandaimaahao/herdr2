//! Message, task, artifact and command state transitions over the durable store.

use super::*;
use serde_json::json;
use std::time::{Duration, Instant};

impl CommunicationRuntime {
    fn validate_body(body: &Value) -> Result<Vec<u8>, RpcError> {
        let bytes = serde_json::to_vec(body).map_err(|e| RpcError::invalid_params(e.to_string()))?;
        if bytes.len() > MAX_BODY_BYTES {
            return Err(RpcError::invalid_params(format!(
                "message body exceeds {MAX_BODY_BYTES} bytes, use an artifact reference"
            )));
        }
        Ok(bytes)
    }

    pub fn send(&self, p: MessageSendParams) -> Result<MessageResult, RpcError> {
        if p.session_id.trim().is_empty()
            || p.sender.trim().is_empty()
            || p.recipient.trim().is_empty()
            || p.kind.trim().is_empty()
        {
            return Err(RpcError::invalid_params("session_id, sender, recipient and kind are required"));
        }
        let raw_body = Self::validate_body(&p.body)?;
        let key = p
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.id("idem"));
        let mut store = self.lock();
        if let Some(existing) = store.message_by_idempotency.get(&key).and_then(|id| store.messages.get(id)).cloned() {
            let events = store.events_for_message(&existing.session_id, &existing.message_id);
            let status = store.message_status.get(&existing.message_id).cloned().unwrap_or_else(|| "accepted".into());
            return Ok(MessageResult::new(existing, status, true, events));
        }
        let now = now_ms();
        Self::ensure_session(&mut store, &p.session_id, now);
        Self::ensure_session(&mut store, &p.recipient, now);
        let mut body = p.body.clone();
        let mut artifact_refs = p.artifact_refs.clone();
        let mut created_artifact: Option<ArtifactRecord> = None;
        if raw_body.len() > MAX_INLINE_BODY_BYTES {
            if raw_body.len() > MAX_ARTIFACT_BYTES {
                return Err(RpcError::invalid_params(format!(
                    "message body exceeds artifact limit {MAX_ARTIFACT_BYTES} bytes"
                )));
            }
            let sha = crate::crypto::sha256_hex(&raw_body);
            let artifact_id = self.id("artifact");
            let content = String::from_utf8_lossy(&raw_body).into_owned();
            self.write_artifact_blob(&artifact_id, &content)?;
            let artifact = ArtifactRecord {
                artifact_id: artifact_id.clone(),
                kind: "message.body".into(),
                path_or_ref: format!("artifact:{artifact_id}"),
                sha256: Some(sha.clone()),
                size: raw_body.len() as u64,
                owner: p.sender.clone(),
                created_at: now,
                expires_at: p.expires_at,
                content: None,
            };
            body = json!({
                "summary": format!("body stored as artifact {artifact_id} ({} bytes)", raw_body.len()),
                "artifact_id": artifact_id,
                "sha256": sha,
                "size": raw_body.len(),
                "read_hint": format!("h2 artifact read {artifact_id} or h2 message read --id <message_id>"),
            });
            artifact_refs.push(artifact_id);
            created_artifact = Some(artifact);
        }
        let message = MessageEnvelope {
            message_id: self.id("msg"),
            session_id: p.session_id,
            sender: p.sender,
            recipient: p.recipient,
            kind: p.kind,
            task_id: p.task_id,
            task_version: p.task_version,
            turn_id: p.turn_id,
            reply_to: p.reply_to,
            idempotency_key: key,
            body,
            artifact_refs,
            created_at: now,
            expires_at: p.expires_at,
        };
        let accepted = self.append_event(
            &mut store,
            &message.session_id,
            &message.sender,
            "message.accepted",
            Some(&message.message_id),
            message.task_id.as_deref(),
            message.turn_id.as_deref(),
            json!({"status":"accepted"}),
        );
        let queued = self.append_message_event(
            &mut store,
            &message,
            &message.sender,
            "message.queued",
            message.turn_id.as_deref(),
            json!({"recipient":message.recipient}),
        );
        store.message_status.insert(message.message_id.clone(), "queued".into());
        store.messages.insert(message.message_id.clone(), message.clone());
        store.message_by_idempotency.insert(message.idempotency_key.clone(), message.message_id.clone());
        store.index_message_expiry(&message);
        store.enqueue(&message.recipient, &message.message_id);
        let out = store.outbox.entry(message.sender.clone()).or_default();
        if !out.iter().any(|id| id == &message.message_id) {
            out.push(message.message_id.clone());
        }
        if let Some(artifact) = created_artifact {
            self.append_event(
                &mut store,
                &message.session_id,
                &message.sender,
                "artifact.created",
                Some(&message.message_id),
                message.task_id.as_deref(),
                None,
                json!({"artifact_id": artifact.artifact_id, "kind": artifact.kind, "size": artifact.size, "sha256": artifact.sha256}),
            );
            store.index_artifact_expiry(&artifact);
            store.artifacts.insert(artifact.artifact_id.clone(), artifact);
        }
        if let Some(session) = store.sessions.get_mut(&message.session_id) {
            session.last_seen_seq = queued.seq;
            session.updated_at = now_ms();
        }
        self.save(&mut store)?;
        self.notify();
        Ok(MessageResult::new(message, "queued".into(), false, vec![accepted, queued]))
    }

    pub fn message_result(&self, message_id: &str) -> Result<MessageResult, RpcError> {
        let store = self.lock();
        let message = store.messages.get(message_id).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("message {message_id:?} not found"), "use `h2 message read --id`")
        })?;
        let status = store.message_status.get(message_id).cloned().unwrap_or_else(|| "accepted".into());
        let events = store.events_for_message(&message.session_id, message_id);
        Ok(MessageResult::new(message, status, false, events))
    }

    pub fn acknowledge(
        &self,
        session_id: &str,
        message_id: &str,
        status: &str,
        source: &str,
    ) -> Result<MessageResult, RpcError> {
        let mut store = self.lock();
        let message = store.messages.get(message_id).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("message {message_id:?} not found"), "use `h2 message read --id`")
        })?;
        if message.session_id != session_id && message.recipient != session_id {
            return Err(RpcError::new(
                "permission_denied",
                "message belongs to another session",
                "use the message session_id",
            ));
        }
        let (final_status, event_kind, payload) = match status {
            "delivered" => ("delivered", "message.delivered", json!({"status":"delivered"})),
            "started" => ("started", "turn.started", json!({"status":"started"})),
            "completed" => ("completed", "message.completed", json!({"status":"completed"})),
            "failed" => ("failed", "message.failed", json!({"status":"failed"})),
            "cancelled" => ("cancelled", "message.cancelled", json!({"status":"cancelled"})),
            "unknown" => ("unknown", "message.unknown", json!({"status":"unknown"})),
            "recovery_required" => {
                ("recovery_required", "message.recovery_required", json!({"status":"recovery_required"}))
            }
            "requeued" => ("queued", "message.queued", json!({"status":"queued","requeued":true})),
            "recovered" => ("completed", "message.recovered", json!({"status":"completed","recovery":"confirmed"})),
            "discarded" => ("cancelled", "message.cancelled", json!({"status":"cancelled","discarded":true})),
            _ => {
                return Err(RpcError::invalid_params(
                    "status must be delivered, started, completed, failed, cancelled, unknown, recovery_required, requeued, recovered or discarded",
                ));
            }
        };
        if store.message_status.get(message_id).is_some_and(|current| current == final_status) {
            let events: Vec<EventRecord> = store
                .events_for_message(&message.session_id, message_id)
                .into_iter()
                .filter(|event| event.kind == event_kind)
                .collect();
            return Ok(MessageResult::new(message, final_status.into(), true, events));
        }
        let event =
            self.append_message_event(&mut store, &message, source, event_kind, message.turn_id.as_deref(), payload);
        store.message_status.insert(message_id.to_string(), final_status.to_string());
        if final_status == "queued" {
            store.enqueue(&message.recipient, message_id);
            store.index_message_expiry(&message);
        } else {
            store.dequeue(&message.recipient, message_id);
        }
        if let Some(session) = store.sessions.get_mut(&message.session_id) {
            session.last_seen_seq = event.seq;
            session.updated_at = now_ms();
        }
        self.save(&mut store)?;
        self.notify();
        Ok(MessageResult::new(message, final_status.into(), false, vec![event]))
    }

    /// Records a Holder/PTY delivery and the immediate turn start when observed.
    pub fn mark_delivery(
        &self,
        message_id: &str,
        source: &str,
        turn: u64,
        started: bool,
    ) -> Result<MessageResult, RpcError> {
        let mut store = self.lock();
        let message = store.messages.get(message_id).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("message {message_id:?} not found"), "use `h2 message read --id`")
        })?;
        let turn_id = message.turn_id.clone().unwrap_or_else(|| format!("turn-{turn}"));
        if let Some(stored) = store.messages.get_mut(message_id)
            && stored.turn_id.is_none()
        {
            stored.turn_id = Some(turn_id.clone());
        }
        let mut events = Vec::new();
        let delivered = self.append_message_event(
            &mut store,
            &message,
            source,
            "message.delivered",
            Some(&turn_id),
            json!({"status":"delivered","turn":turn,"turn_id":turn_id}),
        );
        events.push(delivered);
        let final_status = if started {
            let started_event = self.append_message_event(
                &mut store,
                &message,
                source,
                "turn.started",
                Some(&turn_id),
                json!({"status":"started","turn":turn,"turn_id":turn_id}),
            );
            events.push(started_event);
            "started"
        } else {
            "delivered"
        };
        store.message_status.insert(message_id.to_string(), final_status.to_string());
        store.dequeue(&message.recipient, message_id);
        let last_seq = events.last().map_or(0, |e| e.seq);
        if let Some(session) = store.sessions.get_mut(&message.session_id) {
            session.last_seen_seq = last_seq;
            session.updated_at = now_ms();
        }
        if let Some(session) = store.sessions.get_mut(&message.recipient) {
            session.turn_seq = session.turn_seq.max(turn);
            session.updated_at = now_ms();
        }
        let updated = store.messages.get(message_id).cloned().unwrap_or(message);
        self.save(&mut store)?;
        self.notify();
        Ok(MessageResult::new(updated, final_status.into(), false, events))
    }

    pub fn inbox_messages(&self, session_id: &str) -> Vec<MessageEnvelope> {
        let mut store = self.lock();
        let _ = self.expire_due_locked(&mut store, now_ms());
        store.queued_for(session_id)
    }

    pub(crate) fn abandon_queued(&self, message_id: &str) -> Result<(), RpcError> {
        let mut store = self.lock();
        let Some(message) = store.messages.get(message_id).cloned() else {
            return Ok(());
        };
        store.message_status.insert(message_id.to_string(), "failed".into());
        store.dequeue(&message.recipient, message_id);
        self.save(&mut store)?;
        self.notify();
        Ok(())
    }

    pub fn prepare_command(
        &self,
        action: &str,
        session_id: &str,
        message_id: &str,
        source: &str,
    ) -> Result<(CommandRecord, bool), RpcError> {
        let mut store = self.lock();
        let message = store.messages.get(message_id).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("message {message_id:?} not found"), "use `h2 message read --id`")
        })?;
        if message.session_id != session_id && message.recipient != session_id {
            return Err(RpcError::new(
                "permission_denied",
                "message belongs to another session",
                "use the message session_id or recipient",
            ));
        }
        let key = format!("{action}:{message_id}");
        if let Some(existing) = store.command_index.get(&key).and_then(|id| store.commands.get(id)).cloned() {
            return Ok((existing, true));
        }
        let status = store.message_status.get(message_id).cloned().unwrap_or_else(|| "accepted".into());
        let phase = match status.as_str() {
            "queued" | "accepted" => "not_delivered",
            "delivered" => "delivered_not_started",
            "started" => "started",
            "unknown" | "recovery_required" => "unknown",
            _ => "terminal",
        };
        let command = CommandRecord {
            command_id: self.id("cmd"),
            action: action.to_string(),
            message_id: message_id.to_string(),
            session_id: message.session_id.clone(),
            phase: phase.to_string(),
            outcome: "pending".into(),
            status,
            turn_id: message.turn_id.clone(),
            created_at: now_ms(),
            payload: json!({"source": source, "recipient": message.recipient}),
        };
        store.commands.insert(command.command_id.clone(), command.clone());
        store.command_index.insert(key, command.command_id.clone());
        self.save(&mut store)?;
        Ok((command, false))
    }

    pub fn command_result(&self, command: &CommandRecord, duplicate: bool) -> Result<MessageResult, RpcError> {
        let store = self.lock();
        let message = store.messages.get(&command.message_id).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("message {:?} not found", command.message_id), "use `h2 message read`")
        })?;
        let events = store.events_for_message(&message.session_id, &command.message_id);
        Ok(MessageResult {
            message,
            status: command.status.clone(),
            duplicate,
            events,
            command_id: Some(command.command_id.clone()),
            phase: Some(command.phase.clone()),
            outcome: Some(command.outcome.clone()),
            turn_id: command.turn_id.clone(),
        })
    }

    pub fn finish_command(
        &self,
        command_id: &str,
        outcome: &str,
        new_status: &str,
        event_kind: &str,
        extra: Value,
    ) -> Result<MessageResult, RpcError> {
        let mut store = self.lock();
        let mut command = store.commands.get(command_id).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("command {command_id:?} not found"), "check the command ID")
        })?;
        let message = store.messages.get(&command.message_id).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("message {:?} not found", command.message_id), "use `h2 message read`")
        })?;
        let source = command.payload["source"].as_str().unwrap_or("core").to_string();
        command.outcome = outcome.to_string();
        command.status = new_status.to_string();
        let turn_id = extra.get("next_turn_id").and_then(Value::as_str).map(str::to_string).or(command.turn_id.clone());
        command.turn_id = turn_id.clone();
        let mut payload = json!({
            "status": new_status,
            "action": command.action,
            "command_id": command.command_id,
            "phase": command.phase,
            "outcome": outcome,
        });
        if let (Some(obj), Some(extra_obj)) = (payload.as_object_mut(), extra.as_object()) {
            for (key, value) in extra_obj {
                obj.insert(key.clone(), value.clone());
            }
        }
        let event = self.append_message_event(&mut store, &message, &source, event_kind, turn_id.as_deref(), payload);
        store.message_status.insert(command.message_id.clone(), new_status.to_string());
        if new_status == "queued" {
            store.enqueue(&message.recipient, &command.message_id);
        } else {
            store.dequeue(&message.recipient, &command.message_id);
        }
        if let Some(session) = store.sessions.get_mut(&command.session_id) {
            session.last_seen_seq = event.seq;
            session.updated_at = now_ms();
        }
        store.commands.insert(command.command_id.clone(), command.clone());
        let events = store.events_for_message(&message.session_id, &command.message_id);
        self.save(&mut store)?;
        self.notify();
        Ok(MessageResult {
            message,
            status: new_status.to_string(),
            duplicate: false,
            events,
            command_id: Some(command.command_id),
            phase: Some(command.phase),
            outcome: Some(command.outcome),
            turn_id: command.turn_id,
        })
    }

    /// Allocates the next delivery turn id for a session after an interrupt or cancel.
    pub fn allocate_next_turn(&self, session_id: &str) -> String {
        let mut store = self.lock();
        let now = now_ms();
        Self::ensure_session(&mut store, session_id, now);
        let session = store.sessions.get_mut(session_id).expect("session ensured");
        session.turn_seq = session.turn_seq.saturating_add(1);
        session.updated_at = now;
        let next = format!("turn-{}", session.turn_seq);
        let _ = self.save(&mut store);
        next
    }

    pub fn read(&self, p: MessageReadParams) -> Result<MessageReadResult, RpcError> {
        let mut store = self.lock();
        self.expire_due_locked(&mut store, now_ms())?;
        let limit = p.limit.unwrap_or(200).clamp(1, 1000);
        let events: Vec<EventRecord> = store
            .events_for_session_after(&p.session_id, p.after)
            .filter(|e| p.message_id.as_deref().is_none_or(|id| e.message_id.as_deref() == Some(id)))
            .take(limit)
            .cloned()
            .collect();
        let after = p.after.unwrap_or(0);
        let has_gap = events.first().is_some_and(|e| e.seq > after.saturating_add(1));
        let next_seq = events.last().map_or(after, |e| e.seq);
        Ok(MessageReadResult { session_id: p.session_id, events, next_seq, has_gap })
    }

    pub async fn wait(&self, p: MessageWaitParams) -> Result<MessageReadResult, RpcError> {
        let timeout = p.timeout.unwrap_or(30.0).clamp(0.0, 300.0);
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let result = self.read(MessageReadParams {
                session_id: p.session_id.clone(),
                after: p.after,
                message_id: p.message_id.clone(),
                limit: Some(1000),
            })?;
            let done = result.events.iter().any(|e| {
                p.task_id.as_deref().is_none_or(|id| e.task_id.as_deref() == Some(id))
                    && (e.kind.ends_with("completed")
                        || e.kind.ends_with("failed")
                        || e.kind.ends_with("cancelled")
                        || e.kind.ends_with("unknown")
                        || e.kind.ends_with("recovery_required"))
            });
            if !result.events.is_empty() && (p.message_id.is_some() || p.task_id.is_some() || done) {
                return Ok(result);
            }
            if Instant::now() >= deadline {
                return Ok(result);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let _ = tokio::time::timeout(remaining, changed).await;
        }
    }
}
