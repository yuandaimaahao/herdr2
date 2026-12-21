//! Durable store layout and ordered inbox/outbox indexes.

use super::types::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Default)]
pub(crate) struct Store {
    #[serde(default)]
    pub(crate) messages: BTreeMap<String, MessageEnvelope>,
    #[serde(default)]
    pub(crate) message_status: BTreeMap<String, String>,
    #[serde(default)]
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
}

impl Store {
    /// Rebuilds ordered inbox/outbox/command indexes from persisted records.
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
}

fn push_unique(list: &mut Vec<String>, id: &str) {
    if !list.iter().any(|existing| existing == id) {
        list.push(id.to_string());
    }
}
