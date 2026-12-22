//! Durable store layout and ordered inbox/outbox/index structures.

use super::types::*;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Default)]
pub(crate) struct Store {
    #[serde(default)]
    pub(crate) messages: BTreeMap<String, MessageEnvelope>,
    #[serde(default)]
    pub(crate) message_status: BTreeMap<String, String>,
    /// Loaded from the append-only event log; legacy state files may still carry an inline list.
    #[serde(default, skip_serializing)]
    pub(crate) events: Vec<EventRecord>,
    #[serde(default)]
    pub(crate) tasks: BTreeMap<String, TaskRecord>,
    #[serde(default)]
    pub(crate) artifacts: BTreeMap<String, ArtifactRecord>,
    #[serde(default)]
    pub(crate) sessions: BTreeMap<String, SessionRecord>,
    #[serde(default)]
    pub(crate) next_seq: BTreeMap<String, u64>,
    #[serde(default)]
    pub(crate) commands: BTreeMap<String, CommandRecord>,
    #[serde(default)]
    pub(crate) command_index: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) inbox: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub(crate) outbox: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub(crate) last_recovery: Option<RecoveryReport>,
    /// First event index not yet appended to `events.jsonl`.
    #[serde(skip)]
    pub(crate) pending_event_from: usize,
    #[serde(skip)]
    pub(crate) message_by_idempotency: HashMap<String, String>,
    #[serde(skip)]
    pub(crate) task_by_idempotency: HashMap<String, String>,
    #[serde(skip)]
    pub(crate) events_by_session: HashMap<String, Vec<usize>>,
    #[serde(skip)]
    pub(crate) message_expiries: BTreeMap<u64, Vec<String>>,
    #[serde(skip)]
    pub(crate) artifact_expiries: BTreeMap<u64, Vec<String>>,
}

impl Store {
    /// Rebuilds ordered queues and in-memory lookup indexes from persisted records and the event log.
    pub(crate) fn rebuild_indexes(&mut self) {
        let mut ordered: Vec<MessageEnvelope> = self.messages.values().cloned().collect();
        ordered.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.message_id.cmp(&b.message_id)));
        self.inbox.clear();
        self.outbox.clear();
        for message in &ordered {
            let status = self.message_status.get(&message.message_id).map(String::as_str).unwrap_or("accepted");
            if status == "queued" || status == "accepted" {
                push_unique(self.inbox.entry(message.recipient.clone()).or_default(), &message.message_id);
            }
            push_unique(self.outbox.entry(message.sender.clone()).or_default(), &message.message_id);
        }
        self.command_index.clear();
        for (id, command) in &self.commands {
            self.command_index.insert(format!("{}:{}", command.action, command.message_id), id.clone());
        }
        self.message_by_idempotency.clear();
        for message in self.messages.values() {
            self.message_by_idempotency
                .entry(message.idempotency_key.clone())
                .or_insert_with(|| message.message_id.clone());
        }
        self.task_by_idempotency.clear();
        self.events_by_session.clear();
        self.message_expiries.clear();
        self.artifact_expiries.clear();
        for (idx, event) in self.events.iter().enumerate() {
            self.events_by_session.entry(event.session_id.clone()).or_default().push(idx);
            let seq = self.next_seq.entry(event.session_id.clone()).or_insert(0);
            *seq = (*seq).max(event.seq);
            if let (Some(key), Some(task_id)) =
                (event.payload.get("idempotency_key").and_then(Value::as_str), event.task_id.as_deref())
            {
                self.task_by_idempotency.insert(key.to_string(), task_id.to_string());
            }
        }
        let events = &self.events;
        for indices in self.events_by_session.values_mut() {
            indices.sort_by_key(|&idx| events[idx].seq);
        }
        for message in self.messages.values() {
            if let Some(at) = message.expires_at {
                self.message_expiries.entry(at).or_default().push(message.message_id.clone());
            }
        }
        for artifact in self.artifacts.values() {
            if let Some(at) = artifact.expires_at {
                self.artifact_expiries.entry(at).or_default().push(artifact.artifact_id.clone());
            }
        }
        self.pending_event_from = self.events.len();
    }

    pub(crate) fn enqueue(&mut self, recipient: &str, message_id: &str) {
        push_unique(self.inbox.entry(recipient.to_string()).or_default(), message_id);
    }

    pub(crate) fn dequeue(&mut self, recipient: &str, message_id: &str) {
        if let Some(queue) = self.inbox.get_mut(recipient) {
            queue.retain(|id| id != message_id);
            if queue.is_empty() {
                self.inbox.remove(recipient);
            }
        }
    }

    /// Ordered queued message IDs for a recipient session.
    pub(crate) fn queued_for(&self, recipient: &str) -> Vec<MessageEnvelope> {
        let Some(ids) = self.inbox.get(recipient) else {
            return Vec::new();
        };
        ids.iter()
            .filter_map(|id| {
                let message = self.messages.get(id)?;
                let status = self.message_status.get(id).map(String::as_str).unwrap_or("queued");
                (status == "queued" || status == "accepted").then(|| message.clone())
            })
            .collect()
    }

    /// Session events in ascending sequence order, starting strictly after `after`.
    pub(crate) fn events_for_session_after<'a>(
        &'a self,
        session_id: &str,
        after: Option<u64>,
    ) -> impl Iterator<Item = &'a EventRecord> + 'a {
        let indices = self.events_by_session.get(session_id).map(Vec::as_slice).unwrap_or(&[]);
        let start = after.map_or(0, |after| indices.partition_point(|&idx| self.events[idx].seq <= after));
        indices[start..].iter().map(move |&idx| &self.events[idx])
    }

    pub(crate) fn events_for_message(&self, session_id: &str, message_id: &str) -> Vec<EventRecord> {
        self.events_for_session_after(session_id, None)
            .filter(|event| event.message_id.as_deref() == Some(message_id))
            .cloned()
            .collect()
    }

    pub(crate) fn index_message_expiry(&mut self, message: &MessageEnvelope) {
        if let Some(at) = message.expires_at {
            self.message_expiries.entry(at).or_default().push(message.message_id.clone());
        }
    }

    pub(crate) fn index_artifact_expiry(&mut self, artifact: &ArtifactRecord) {
        if let Some(at) = artifact.expires_at {
            self.artifact_expiries.entry(at).or_default().push(artifact.artifact_id.clone());
        }
    }

    /// Removes and returns every id whose expiry deadline is at or before `now`.
    pub(crate) fn take_due_expiries(map: &mut BTreeMap<u64, Vec<String>>, now: u64) -> Vec<String> {
        let keep = match now.checked_add(1) {
            Some(next) => map.split_off(&next),
            None => BTreeMap::new(),
        };
        let due = std::mem::replace(map, keep);
        due.into_values().flatten().collect()
    }
}

fn push_unique(list: &mut Vec<String>, id: &str) {
    if !list.iter().any(|existing| existing == id) {
        list.push(id.to_string());
    }
}
