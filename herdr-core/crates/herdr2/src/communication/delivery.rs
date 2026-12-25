//! PTY/Holder delivery, ordered inbox drain, and three-phase cancel/interrupt.

use super::*;
use crate::machines::Machine;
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
        let busy =
            terminal.status.as_ref().is_some_and(|status| matches!(status.state.as_str(), "working" | "blocked"))
                || terminal.pending_permission.is_some()
                || terminal.pending_question.is_some();
        (terminal.is_live(), busy)
    };
    let busy = busy || core.pty_input_busy(id);
    Some(TargetAvailability { id, live, busy })
}

/// Inline delivery threshold: larger pastes become a compact wakeup beacon so
/// interactive CLI TUIs never fold or swallow Enter on a multi-kilobyte paste.
const MAX_INLINE_DELIVERY_BYTES: usize = 1024;
const MAX_INLINE_DELIVERY_LINES: usize = 12;
const WAKEUP_PREVIEW_LINES: usize = 6;
const WAKEUP_PREVIEW_CHARS: usize = 400;

fn render_inline_delivery_text(message: &MessageEnvelope) -> String {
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

fn bounded_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn wakeup_preview(text: &str) -> String {
    let joined = text.lines().take(WAKEUP_PREVIEW_LINES).collect::<Vec<_>>().join("\n");
    bounded_chars(&joined, WAKEUP_PREVIEW_CHARS)
}

fn wakeup_beacon_with_summary(
    message: &MessageEnvelope,
    rendered: &str,
    ai_summary: Option<&crate::ai::WakeupAiSummary>,
) -> String {
    let task_id = message.task_id.as_deref().or_else(|| message.body.get("task_id").and_then(Value::as_str));
    let mut lines = vec![format!(
        "[herdr2 wakeup] from={} kind={} to={} id={} bytes={} lines={}",
        message.sender,
        message.kind,
        message.recipient,
        message.message_id,
        rendered.len(),
        rendered.lines().count()
    )];
    if let Some(header) = rendered.lines().next().filter(|line| !line.trim().is_empty()) {
        lines.push(format!("header: {}", bounded_chars(header, 160)));
    }
    if let Some(sum) = ai_summary {
        lines.push(format!("summary: {}", bounded_chars(&sum.intent, 140)));
        for pt in sum.key_points.iter().take(3) {
            lines.push(format!("- {}", bounded_chars(pt, 100)));
        }
    } else {
        lines.push("preview:".into());
        let preview = wakeup_preview(rendered);
        if !preview.is_empty() {
            lines.extend(preview.lines().map(str::to_string));
        }
    }
    lines.push(format!("read: h2 message read --session {} --id {}", message.recipient, message.message_id));
    if let Some(task_id) = task_id {
        lines.push(format!("task: h2 task read --id {task_id}"));
        lines.push("tasks: h2 task list".into());
    }
    lines.join("\n")
}

fn wakeup_beacon(message: &MessageEnvelope, rendered: &str) -> String {
    wakeup_beacon_with_summary(message, rendered, None)
}

pub fn delivery_text(message: &MessageEnvelope) -> String {
    let rendered = render_inline_delivery_text(message);
    if rendered.len() > MAX_INLINE_DELIVERY_BYTES || rendered.lines().count() > MAX_INLINE_DELIVERY_LINES {
        wakeup_beacon(message, &rendered)
    } else {
        rendered
    }
}

pub async fn delivery_text_for_core(core: &Core, message: &MessageEnvelope) -> String {
    let rendered = render_inline_delivery_text(message);
    if rendered.len() > MAX_INLINE_DELIVERY_BYTES || rendered.lines().count() > MAX_INLINE_DELIVERY_LINES {
        let ai_sum =
            crate::ai::summarize_wakeup_beacon(&core.ai, &message.sender, &message.kind, &rendered, None).await;
        wakeup_beacon_with_summary(message, &rendered, ai_sum.as_ref())
    } else {
        rendered
    }
}

fn session_unavailable(recipient: &str) -> RpcError {
    RpcError::new(
        "session_unavailable",
        format!("session {recipient} is not available for delivery"),
        "start the session, pass --allow-queue to keep the message in its inbox, or retry later",
    )
}

fn remote_recipient(core: &Core, recipient: &str) -> Option<(Machine, String)> {
    let (prefix, remote_addr) = recipient.split_once('/')?;
    crate::terminals::parse_id(remote_addr)?;
    let machine = core.lock().machines.iter().find(|m| m.name == prefix || m.id == prefix).cloned()?;
    Some((machine, remote_addr.to_string()))
}

fn connected_remote_line(core: &Core, machine: &Machine) -> Option<Arc<crate::remote::Line>> {
    match core.lock().lines.get(&machine.id) {
        Some(crate::remote::LineState::Connected(line)) => Some(line.clone()),
        _ => None,
    }
}

async fn forward_remote_message(
    core: &Arc<Core>,
    machine: &Machine,
    remote_addr: &str,
    message: &MessageEnvelope,
    allow_queue: bool,
) -> Result<DeliveryOutcome, RpcError> {
    let Some(line) = connected_remote_line(core, machine) else {
        if allow_queue {
            return Ok(DeliveryOutcome::Queued { reason: "session_unavailable".into() });
        }
        return Err(session_unavailable(&message.recipient));
    };
    let sender = if message.sender.contains('/') {
        message.sender.clone()
    } else {
        format!("{}/{}", core.info.id, message.sender)
    };
    let params = json!({
        "session_id": remote_addr,
        "sender": sender,
        "recipient": remote_addr,
        "kind": message.kind,
        "task_id": message.task_id,
        "task_version": message.task_version,
        "reply_to": message.reply_to,
        "idempotency_key": message.idempotency_key,
        "body": message.body,
        "artifact_refs": message.artifact_refs,
        "expires_at": message.expires_at,
        "allow_queue": allow_queue,
    });
    let deadline =
        crate::config::load(&core.paths.config).unwrap_or_default().machine_timeout() + Duration::from_secs(30);
    let reply = match line.call(&machine.name, "message.send", params, deadline).await {
        Ok(reply) => reply,
        Err(err) if err.kind == "session_unavailable" && allow_queue => {
            return Ok(DeliveryOutcome::Queued { reason: "session_unavailable".into() });
        }
        Err(err) if err.kind == "unavailable" && err.message.starts_with("lost the line") => {
            if allow_queue {
                return Ok(DeliveryOutcome::Queued { reason: "session_unavailable".into() });
            }
            return Err(session_unavailable(&message.recipient));
        }
        Err(err) => return Err(err),
    };
    let status = reply["status"].as_str().unwrap_or("queued");
    let started = status == "started";
    let turn = reply["message"]["turn_id"]
        .as_str()
        .and_then(|id| id.strip_prefix("turn-"))
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0);
    let result = core.communication.mark_delivery(&message.message_id, "remote", turn, started)?;
    Ok(DeliveryOutcome::Delivered { status: result.status, turn })
}

pub(crate) fn enqueue_remote_drains(core: &Arc<Core>, machine: &Machine) {
    let prefixes = [format!("{}/", machine.name), format!("{}/", machine.id)];
    for recipient in core.communication.queued_recipients() {
        if prefixes.iter().any(|prefix| recipient.starts_with(prefix)) {
            let _ = core.jobs.send(crate::notes::Job::DrainCommunicationInbox(recipient));
        }
    }
}

async fn deliver_one(core: &Arc<Core>, message: &MessageEnvelope, source: &str) -> Result<DeliveryOutcome, RpcError> {
    let recipient = &message.recipient;
    if let Some((machine, remote_addr)) = remote_recipient(core, recipient) {
        return forward_remote_message(core, &machine, &remote_addr, message, true).await;
    }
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
    let (program, is_managed_agent, fg_cmd, raw_title, visible_tail) = {
        let st = core.lock();
        if let Some(t) = st.pty_reg.terminals.get(&available.id) {
            let detected = crate::pty_adapters::PtyCliKind::detect(&t.argv);
            let prog = if detected != crate::pty_adapters::PtyCliKind::Generic {
                Some(detected.as_str().to_string())
            } else {
                t.saved_cli.as_ref().map(|s| s.kind.clone())
            };
            let managed = prog.is_some()
                || matches!(
                    t.origin(),
                    crate::terminals::LaunchSource::Managed | crate::terminals::LaunchSource::ManagedResume
                );
            let fg = t.foreground.as_ref().map(|f| f.name.clone());
            let title = t.title.clone();
            let tail = crate::templates::visible_screen_tail(&st, available.id, 24);
            (prog, managed, fg, title, tail)
        } else {
            (None, false, None, String::new(), String::new())
        }
    };
    if let crate::ai::PtyInputReadiness::NotReady { blocker, .. } = crate::ai::check_pty_input_ready(
        &core.ai,
        program.as_deref(),
        is_managed_agent,
        fg_cmd.as_deref(),
        &raw_title,
        &visible_tail,
    )
    .await
    {
        return Ok(DeliveryOutcome::Queued { reason: blocker });
    }
    let text = delivery_text_for_core(core, message).await;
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

async fn drain_inbox_with_reason(core: &Arc<Core>, session_id: &str) -> Result<(usize, Option<String>), RpcError> {
    let lane = core.communication.drain_lock(session_id);
    let _guard = lane.lock().await;
    let mut delivered = 0usize;
    loop {
        let candidates = core.communication.inbox_messages(session_id);
        let Some(first) = candidates.first() else {
            return Ok((delivered, None));
        };
        match deliver_one(core, first, "core").await {
            Ok(DeliveryOutcome::Delivered { .. }) => delivered += 1,
            Ok(DeliveryOutcome::Queued { reason }) => return Ok((delivered, Some(reason))),
            Ok(DeliveryOutcome::Unsupported) => return Ok((delivered, None)),
            Err(err) if err.kind == "session_unavailable" => {
                return Ok((delivered, Some("session_unavailable".into())));
            }
            Err(err) => return Err(err),
        }
    }
}

/// Drains queued messages for one recipient in creation order while its input boundary is idle.
pub async fn drain_inbox(core: &Arc<Core>, session_id: &str) -> Result<usize, RpcError> {
    Ok(drain_inbox_with_reason(core, session_id).await?.0)
}

/// Delivers a freshly persisted message now, or queues it when the target is busy.
pub async fn deliver_message_now(
    core: &Arc<Core>,
    message: &MessageEnvelope,
    _source: &str,
    allow_queue: bool,
) -> Result<DeliveryOutcome, RpcError> {
    let recipient = &message.recipient;
    if let Some((machine, remote_addr)) = remote_recipient(core, recipient) {
        let lane = core.communication.drain_lock(recipient);
        let _guard = lane.lock().await;
        return forward_remote_message(core, &machine, &remote_addr, message, allow_queue).await;
    }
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
    let (_, hold_reason) = drain_inbox_with_reason(core, recipient).await?;
    let status = core.communication.message_result(&message.message_id)?.status;
    match status.as_str() {
        "delivered" | "started" => Ok(DeliveryOutcome::Delivered { status, turn: 0 }),
        _ => Ok(DeliveryOutcome::Queued { reason: hold_reason.unwrap_or_else(|| "queued".into()) }),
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
        Ok((Interrupted::StillWorking | Interrupted::Unknown, _)) | Err(_) => {
            let snapshot = {
                let st = core.lock();
                st.pty_reg.terminals.get(&available.id).filter(|t| t.is_live()).and_then(|t| {
                    if t.status.as_ref().is_some_and(|s| s.state == "working") {
                        return None;
                    }
                    let settled =
                        st.last_output.get(&available.id).is_none_or(|at| at.elapsed() >= Duration::from_millis(300));
                    let detected = crate::pty_adapters::PtyCliKind::detect(&t.argv);
                    let prog = (detected != crate::pty_adapters::PtyCliKind::Generic)
                        .then(|| detected.as_str().to_string())
                        .or_else(|| t.saved_cli.as_ref().map(|s| s.kind.clone()));
                    let tail = crate::templates::visible_screen_tail(&st, available.id, 20);
                    Some((prog, t.title.clone(), tail, settled))
                })
            };
            if let Some((prog, raw_title, tail, settled)) = snapshot {
                let verdict =
                    crate::ai::verify_post_interrupt_screen(&core.ai, prog.as_deref(), &raw_title, &tail, settled)
                        .await;
                if verdict.interrupted {
                    return ("interrupted".into(), true);
                }
            }
            ("unknown".into(), false)
        }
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
