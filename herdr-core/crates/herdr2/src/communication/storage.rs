//! Append-only event log persistence and TTL expiry GC.

use super::*;
use serde_json::json;
use std::io;
use std::path::Path;

/// Reads `events.jsonl`, tolerating a truncated trailing line after a crash.
/// Returns the valid events plus whether the log needs rewriting.
pub(super) fn read_event_log(path: &Path) -> io::Result<(Vec<EventRecord>, bool)> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), false)),
        Err(err) => return Err(err),
    };
    let mut events = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut dirty = false;
    for line in text.split('\n') {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<EventRecord>(line) {
            Ok(event) => {
                if seen.insert(event.event_id.clone()) {
                    events.push(event);
                } else {
                    dirty = true;
                }
            }
            Err(_) => dirty = true,
        }
    }
    Ok((events, dirty))
}

/// Rewrites the complete event log atomically (used for legacy migration and crash cleanup).
pub(super) fn write_event_log_atomic(path: &Path, events: &[EventRecord]) -> io::Result<()> {
    let mut bytes = Vec::new();
    for event in events {
        serde_json::to_writer(&mut bytes, event).map_err(io::Error::other)?;
        bytes.push(b'\n');
    }
    write_atomic(path, &bytes)
}

/// Appends new event records as NDJSON lines to the event log.
pub(super) fn append_event_log(path: &Path, events: &[EventRecord]) -> io::Result<()> {
    use std::io::Write;
    if events.is_empty() {
        return Ok(());
    }
    let mut bytes = Vec::new();
    for event in events {
        serde_json::to_writer(&mut bytes, event).map_err(io::Error::other)?;
        bytes.push(b'\n');
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&bytes)?;
    file.sync_data()?;
    Ok(())
}

impl CommunicationRuntime {
    /// Prunes expired artifacts (and their blobs) and cancels expired queued messages.
    pub(crate) fn expire_due_locked(&self, store: &mut Store, now: u64) -> Result<bool, RpcError> {
        let mut changed = false;
        for id in Store::take_due_expiries(&mut store.artifact_expiries, now) {
            let expired =
                store.artifacts.get(&id).is_some_and(|artifact| artifact.expires_at.is_some_and(|e| e <= now));
            if !expired {
                continue;
            }
            store.artifacts.remove(&id);
            self.remove_artifact_blob(&id)?;
            changed = true;
        }
        for id in Store::take_due_expiries(&mut store.message_expiries, now) {
            let Some(message) = store.messages.get(&id).cloned() else {
                continue;
            };
            let status = store.message_status.get(&id).cloned().unwrap_or_else(|| "accepted".into());
            if !matches!(status.as_str(), "queued" | "accepted") {
                continue;
            }
            if message.expires_at.is_none_or(|expires| expires > now) {
                continue;
            }
            let event = self.append_message_event(
                store,
                &message,
                "core",
                "message.cancelled",
                message.turn_id.as_deref(),
                json!({
                    "status": "cancelled",
                    "reason": "expired",
                    "expired": true,
                    "expires_at": message.expires_at,
                }),
            );
            store.message_status.insert(id.clone(), "cancelled".into());
            store.dequeue(&message.recipient, &id);
            if let Some(session) = store.sessions.get_mut(&message.session_id) {
                session.last_seen_seq = event.seq;
                session.updated_at = now;
            }
            changed = true;
        }
        if changed {
            self.save(store)?;
            self.notify();
        }
        Ok(changed)
    }
}
