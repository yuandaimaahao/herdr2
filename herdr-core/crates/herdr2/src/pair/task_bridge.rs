//! Reverse bridge: bounded worker `h2 task update` acknowledgements, progress and blockers
//! flow into the active Pair dispatch mailbox. Completion candidates still require
//! `h2 pair receipt`; this bridge never synthesizes a candidate.

use super::mailbox::{MessageKind, append, message};
use super::*;
use crate::communication::TaskRecord;
use serde_json::Value;

const MAX_TASK_TEXT_CHARS: usize = 500;

fn clean_task_text(payload: &Value, fallback: &str) -> String {
    let candidates = ["summary", "text", "reason", "message"]
        .iter()
        .filter_map(|key| payload.get(*key).and_then(Value::as_str))
        .chain(payload.as_str());
    for raw in candidates {
        if raw.trim().is_empty() {
            continue;
        }
        let redacted = crate::ai::compact::redact_secrets(raw);
        let normalized: String = redacted.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let single_line = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
        if single_line.is_empty() {
            continue;
        }
        let bounded: String = single_line.chars().take(MAX_TASK_TEXT_CHARS).collect();
        let safe = crate::ai::compact::redact_secrets(&bounded);
        if !safe.trim().is_empty() {
            return safe;
        }
    }
    fallback.to_string()
}

impl PairRuntime {
    /// Projects a worker `h2 task update` acknowledgement/progress/blocked status into the
    /// active Pair dispatch mailbox. Non-fatal for the task update; `completed` is ignored
    /// because completion candidates must still go through `h2 pair receipt`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bridge_worker_task_update(
        &self,
        core: &Core,
        record: &TaskRecord,
        session_id: &str,
        actor: &str,
        payload: &Value,
        idempotency_key: Option<&str>,
    ) -> Result<(), RpcError> {
        if !matches!(record.status.as_str(), "acknowledged" | "progress" | "blocked") {
            return Ok(());
        }
        if record.worker.trim().is_empty() || (session_id != record.worker && actor != record.worker) {
            return Ok(());
        }
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let (owner, dispatch_id, task_id, rev, existing_len, async_dispatch, bridge_sub_addr) = {
            let Some(b) = inner.state.bindings.get(&record.owner) else { return Ok(()) };
            if b.sub_addr.as_deref() != Some(record.worker.as_str()) {
                return Ok(());
            }
            let Some(dispatch_id) = b.active_dispatch_id.as_deref() else { return Ok(()) };
            let Some(r) = b.history.iter().find(|r| r.id == dispatch_id) else { return Ok(()) };
            let task_id = r.task_id.as_deref().unwrap_or(&r.id);
            if task_id != record.task_id
                || !self.worker_stage_matches(b, Some(dispatch_id), true)
                || r.sub_addr != b.sub_addr
            {
                return Ok(());
            }
            let Some(task) = b.tasks.get(task_id) else { return Ok(()) };
            let rev = task.version;
            if r.submitted_receipt.as_ref().is_some_and(|s| s.report.task_rev == rev) {
                return Ok(());
            }
            (
                record.owner.clone(),
                dispatch_id.to_string(),
                task_id.to_string(),
                rev,
                r.messages.len(),
                r.async_notice_epoch == Some(b.binding_epoch),
                r.sub_addr.clone().or_else(|| b.sub_addr.clone()).unwrap_or_default(),
            )
        };
        let (kind, prefix, fallback) = match record.status.as_str() {
            "acknowledged" => (MessageKind::Ack, "", "task acknowledged"),
            "progress" => (MessageKind::Progress, "", "task progress"),
            "blocked" if async_dispatch => (MessageKind::Blocked, "", "task blocked"),
            "blocked" => (MessageKind::Progress, "blocked: ", "task blocked"),
            _ => return Ok(()),
        };
        let base = clean_task_text(payload, fallback);
        let text: String = format!("{prefix}{base}").chars().take(MAX_TASK_TEXT_CHARS).collect();
        let message_id = match idempotency_key {
            Some(key) => format!("tu-{}", &crate::crypto::sha256_hex(key.as_bytes())[..16]),
            None => format!("tu-{}-{}", record.status, existing_len + 1),
        };
        let mut next = inner.state.clone();
        let now = now_ms();
        let ack = {
            let binding = next.bindings.get_mut(&owner).expect("binding checked above");
            let r = binding.history.iter_mut().find(|r| r.id == dispatch_id).expect("dispatch checked above");
            let mut journal = r.messages.clone();
            let entry = message(kind, rev, Some(&message_id), Some(&text))?;
            let ack = append(&mut journal, entry)?;
            if journal.len() == r.messages.len() {
                return Ok(());
            }
            r.messages = journal;
            ack
        };
        let binding = next.bindings.get_mut(&owner).expect("binding checked above");
        if ack.kind == MessageKind::Ack {
            binding.tasks.get_mut(&task_id).expect("pair task checked above").acknowledge_receipt(Some(rev), now);
        }
        binding.updated_ms = now;
        save_state(&self.state_path, &next)
            .map_err(|_| RpcError::new("unavailable", "mailbox persistence failed", "retry the update"))?;
        inner.state = next;
        drop(inner);
        let kind = match ack.kind {
            MessageKind::Progress => "progress",
            MessageKind::Question => "question",
            MessageKind::Proposal => "proposal",
            MessageKind::Blocked => "blocked",
            MessageKind::Ack => "ack",
            MessageKind::Decision => "decision",
        };
        let payload = json!({
            "task_rev": ack.task_rev,
            "message_id": ack.message_id,
            "reply_to": ack.reply_to,
            "stage": ack.stage,
            "options": ack.options,
            "recommended": ack.recommended,
            "selected": ack.selected,
            "text": ack.text,
        });
        let _ = core.communication.bridge_pair_mailbox(kind, &owner, &bridge_sub_addr, &dispatch_id, &task_id, payload);
        self.notify_change(core);
        self.mail_changed.notify_waiters();
        Ok(())
    }
}
