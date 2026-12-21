//! PTY/Holder delivery, ordered inbox drain, and three-phase cancel/interrupt.

use super::*;
use crate::pty_input::Interrupted;
use crate::rpc::RpcError;
use crate::runtime::Core;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveryOutcome {
    Delivered { status: String, turn: u64 },
    Queued { reason: String },
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetAvailability {
    pub id: u32,
    pub live: bool,
    pub busy: bool,
}

pub fn target_availability(core: &Core, address: &str) -> Option<TargetAvailability> {
    let id = crate::terminals::parse_id(address)?;
    let (live, busy) = {
        let st = core.lock();
        let terminal = st.pty_reg.terminals.get(&id)?;
        let busy = terminal.status.as_ref().is_some_and(|status| status.state == "working")
            || terminal.pending_permission.is_some()
            || terminal.pending_question.is_some();
        (terminal.is_live(), busy)
    };
    let busy = busy || core.pty_input_busy(id);
    Some(TargetAvailability { id, live, busy })
}

pub fn delivery_text(message: &MessageEnvelope) -> String {
    if message.kind == "task.dispatch"
        && let Some(objective) = message.body.get("objective").and_then(Value::as_str)
    {
        let task_id = message.body.get("task_id").and_then(Value::as_str).unwrap_or("-");
        let version = message.body.get("task_version").and_then(Value::as_u64).unwrap_or(0);
        let mut text = format!("[herdr2 task {task_id} v{version}]\nobjective: {objective}");
        for (key, label) in
            [("acceptance", "acceptance"), ("constraints", "constraints"), ("files", "files"), ("verify", "verify")]
        {
            if let Some(items) = message.body.get(key).and_then(Value::as_array)
                && !items.is_empty()
            {
                let joined = items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ");
                text.push_str(&format!("\n{label}: {joined}"));
            }
        }
        return text;
    }
    if let Some(text) = message.body.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(artifact_id) = message.body.get("artifact_id").and_then(Value::as_str) {
        let summary = message.body.get("summary").and_then(Value::as_str).unwrap_or("large body stored as artifact");
        let sha = message.body.get("sha256").and_then(Value::as_str).unwrap_or("-");
        let size = message.body.get("size").and_then(Value::as_u64).unwrap_or(0);
        return format!(
            "{summary}\nartifact: {artifact_id}\nsha256: {sha}\nsize: {size}\nread: h2 artifact read {artifact_id}"
        );
    }
    if let Some(text) = message.body.as_str() {
        return text.to_string();
    }
    serde_json::to_string_pretty(&message.body).unwrap_or_else(|_| message.body.to_string())
}

fn session_unavailable(recipient: &str) -> RpcError {
    RpcError::new(
        "session_unavailable",
        format!("session {recipient} is not available for delivery"),
        "start the session, pass --allow-queue to keep the message in its inbox, or retry later",
    )
}

async fn deliver_one(core: &Arc<Core>, message: &MessageEnvelope, source: &str) -> Result<DeliveryOutcome, RpcError> {
    let recipient = &message.recipient;
    let Some(available) = target_availability(core, recipient) else {
        if crate::terminals::parse_id(recipient).is_some() {
            return Err(session_unavailable(recipient));
        }
        return Ok(DeliveryOutcome::Unsupported);
    };
    if !available.live {
        return Err(session_unavailable(recipient));
    }
    if available.busy {
        return Ok(DeliveryOutcome::Queued { reason: "busy".into() });
    }
    let text = delivery_text(message);
    match core.pty_send(available.id, &text, false, None).await {
        Ok(sent) => {
            let started = sent.started == Some(true) || sent.status.as_deref() == Some("working");
            let result = core.communication.mark_delivery(&message.message_id, source, sent.turn, started)?;
            Ok(DeliveryOutcome::Delivered { status: result.status, turn: sent.turn })
        }
        Err(err) => match err.kind.as_str() {
            "blocked" | "status_mismatch" | "unavailable" | "busy" => Ok(DeliveryOutcome::Queued { reason: err.kind }),
            "not_found" | "finished" => Err(session_unavailable(recipient)),
            _ => Err(err),
        },
    }
}

/// Drains queued messages for one recipient in creation order while its input boundary is idle.
pub async fn drain_inbox(core: &Arc<Core>, session_id: &str) -> Result<usize, RpcError> {
    let mut delivered = 0usize;
    loop {
        let candidates = core.communication.inbox_messages(session_id);
        let Some(first) = candidates.first() else {
            return Ok(delivered);
        };
        match deliver_one(core, first, "core").await {
            Ok(DeliveryOutcome::Delivered { .. }) => delivered += 1,
            Ok(_) => return Ok(delivered),
            Err(err) if err.kind == "session_unavailable" => return Ok(delivered),
            Err(err) => return Err(err),
        }
    }
}

/// Delivers a freshly persisted message now, or queues it when the target is busy.
pub async fn deliver_message_now(
    core: &Arc<Core>,
    message: &MessageEnvelope,
    _source: &str,
    allow_queue: bool,
) -> Result<DeliveryOutcome, RpcError> {
    let recipient = &message.recipient;
    if crate::terminals::parse_id(recipient).is_some() {
        match target_availability(core, recipient) {
            None => {
                if allow_queue {
                    return Ok(DeliveryOutcome::Queued { reason: "session_unavailable".into() });
                }
                return Err(session_unavailable(recipient));
            }
            Some(available) if !available.live => {
                if allow_queue {
                    return Ok(DeliveryOutcome::Queued { reason: "session_unavailable".into() });
                }
                return Err(session_unavailable(recipient));
            }
            _ => {}
        }
    }
    drain_inbox(core, recipient).await?;
    let status = core.communication.message_result(&message.message_id)?.status;
    match status.as_str() {
        "delivered" | "started" => Ok(DeliveryOutcome::Delivered { status, turn: 0 }),
        _ => Ok(DeliveryOutcome::Queued { reason: "queued".into() }),
    }
}

async fn interrupt_target(core: &Arc<Core>, message: &MessageEnvelope) -> (String, bool) {
    let Some(available) = target_availability(core, &message.recipient) else {
        return ("unknown".into(), false);
    };
    if !available.live {
        return ("unknown".into(), false);
    }
    match core.pty_interrupt(available.id, Duration::from_secs(2)).await {
        Ok((Interrupted::Stopped | Interrupted::Exited, _)) => ("interrupted".into(), true),
        Ok((Interrupted::StillWorking | Interrupted::Unknown, _)) | Err(_) => ("unknown".into(), false),
    }
}

pub async fn cancel_or_interrupt(
    core: &Arc<Core>,
    action: &str,
    session_id: &str,
    message_id: &str,
    source: &str,
) -> Result<MessageResult, RpcError> {
    let (command, duplicate) = core.communication.prepare_command(action, session_id, message_id, source)?;
    if duplicate {
        return core.communication.command_result(&command, true);
    }
    let message = core.communication.message_result(message_id)?.message;
    match command.phase.as_str() {
        "not_delivered" | "delivered_not_started" => {
            let outcome = if action == "interrupt" {
                "cancelled"
            } else if command.phase == "delivered_not_started" {
                "discarded"
            } else {
                "cancelled"
            };
            let extra = json!({
                "phase": command.phase,
                "target_delivered": command.phase == "delivered_not_started",
            });
            core.communication.finish_command(&command.command_id, outcome, "cancelled", "message.cancelled", extra)
        }
        "started" | "unknown" => {
            let (outcome, confirmed) = interrupt_target(core, &message).await;
            let next_turn = core.communication.allocate_next_turn(&message.recipient);
            let extra = json!({
                "frozen_turn_id": message.turn_id,
                "next_turn_id": next_turn,
                "confirmed": confirmed,
                "interrupt_outcome": outcome,
                "recipient": message.recipient,
            });
            if confirmed {
                core.communication.finish_command(
                    &command.command_id,
                    "interrupted",
                    "cancelled",
                    "message.cancelled",
                    extra,
                )
            } else {
                core.communication.finish_command(&command.command_id, "unknown", "unknown", "message.unknown", extra)
            }
        }
        "terminal" => {
            let current = core.communication.message_result(message_id)?;
            core.communication.finish_command(
                &command.command_id,
                "already_terminal",
                &current.status,
                "message.acknowledged",
                json!({"terminal": true}),
            )
        }
        _ => Err(RpcError::internal("unexpected command phase")),
    }
}
