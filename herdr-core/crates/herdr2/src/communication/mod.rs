//! Durable CLI-to-Core communication protocol.
//!
//! The protocol deliberately keeps commands and events separate. A command is
//! accepted once it is persisted. Delivery and execution are represented by
//! later events, so a disconnected view can reconstruct the same history from
//! the Core state file.

mod artifacts;
pub(crate) mod delivery;
mod messaging;
mod pair_bridge;
mod recovery;
mod storage;
mod store;
mod tasks;
mod types;

pub use delivery::{DeliveryOutcome, delivery_text, drain_inbox, target_availability};
pub use types::*;

use crate::paths::{Paths, read_state, write_atomic};
use crate::rpc::RpcError;
use crate::runtime::now_ms;
use serde_json::Value;
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use store::Store;
use tokio::sync::Notify;

pub const MAX_BODY_BYTES: usize = 1 << 20;
/// Bodies above this threshold are stored as an artifact and replaced by a summary reference.
pub const MAX_INLINE_BODY_BYTES: usize = 16 * 1024;
pub const MAX_ARTIFACT_BYTES: usize = 8 << 20;

pub struct CommunicationRuntime {
    path: std::path::PathBuf,
    events_path: std::path::PathBuf,
    artifacts_dir: std::path::PathBuf,
    store: Mutex<Store>,
    changed: Notify,
    ids: AtomicU64,
    drain_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl CommunicationRuntime {
    pub fn open(paths: &Paths) -> io::Result<Arc<Self>> {
        let path = paths.state.join("communication.json");
        let comm_dir = paths.state.join("communication");
        let events_path = comm_dir.join("events.jsonl");
        let artifacts_dir = comm_dir.join("artifacts");
        crate::platform::private_dir(&comm_dir)?;
        crate::platform::private_dir(&artifacts_dir)?;
        let mut store: Store = read_state(&path)?;
        let had_inline_events = !store.events.is_empty();
        let mut needs_state_save = false;
        if events_path.exists() {
            let (events, dirty) = storage::read_event_log(&events_path)?;
            store.events = events;
            if dirty {
                storage::write_event_log_atomic(&events_path, &store.events)?;
            }
            if had_inline_events {
                needs_state_save = true;
            }
        } else if had_inline_events {
            storage::write_event_log_atomic(&events_path, &store.events)?;
            needs_state_save = true;
        }
        store.rebuild_indexes();
        let runtime = Arc::new(Self {
            path,
            events_path,
            artifacts_dir,
            store: Mutex::new(store),
            changed: Notify::new(),
            ids: AtomicU64::new(now_ms()),
            drain_locks: Mutex::new(HashMap::new()),
        });
        {
            let mut store = runtime.lock();
            if runtime.migrate_artifact_blobs(&mut store).map_err(|e| io::Error::other(e.message))? {
                needs_state_save = true;
            }
            if needs_state_save {
                runtime.save(&mut store).map_err(|e| io::Error::other(e.message))?;
            }
            runtime.expire_due_locked(&mut store, now_ms()).map_err(|e| io::Error::other(e.message))?;
        }
        Ok(runtime)
    }

    pub(crate) fn changed_handle(&self) -> &Notify {
        &self.changed
    }

    pub(crate) fn drain_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.drain_locks.lock().unwrap_or_else(|p| p.into_inner());
        locks.entry(session_id.to_string()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }

    pub fn has_queued(&self, session_id: &str) -> bool {
        let mut store = self.lock();
        let _ = self.expire_due_locked(&mut store, now_ms());
        store.inbox.get(session_id).is_some_and(|ids| {
            ids.iter().any(|id| {
                matches!(store.message_status.get(id).map(String::as_str).unwrap_or("queued"), "queued" | "accepted")
            })
        })
    }

    pub fn queued_recipients(&self) -> Vec<String> {
        let mut store = self.lock();
        let _ = self.expire_due_locked(&mut store, now_ms());
        store
            .inbox
            .keys()
            .filter(|recipient| {
                store.inbox[*recipient].iter().any(|id| {
                    matches!(
                        store.message_status.get(id).map(String::as_str).unwrap_or("queued"),
                        "queued" | "accepted"
                    )
                })
            })
            .cloned()
            .collect()
    }

    fn id(&self, prefix: &str) -> String {
        let n = self.ids.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}_{n:x}")
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, store: &mut Store) -> Result<(), RpcError> {
        if store.pending_event_from < store.events.len() {
            storage::append_event_log(&self.events_path, &store.events[store.pending_event_from..])
                .map_err(|e| RpcError::internal(format!("append communication events: {e}")))?;
        }
        let bytes = serde_json::to_vec(&*store)
            .map_err(|e| RpcError::internal(format!("serialize communication state: {e}")))?;
        write_atomic(&self.path, &bytes)
            .map_err(|e| RpcError::internal(format!("persist communication state: {e}")))?;
        store.pending_event_from = store.events.len();
        Ok(())
    }

    fn notify(&self) {
        self.changed.notify_waiters();
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn append_event(
        &self,
        store: &mut Store,
        session_id: &str,
        source: &str,
        kind: &str,
        message_id: Option<&str>,
        task_id: Option<&str>,
        turn_id: Option<&str>,
        payload: Value,
    ) -> EventRecord {
        let seq = store.next_seq.entry(session_id.to_string()).or_insert(0);
        *seq += 1;
        let event = EventRecord {
            event_id: self.id("evt"),
            session_id: session_id.to_string(),
            source: source.to_string(),
            kind: kind.to_string(),
            seq: *seq,
            message_id: message_id.map(str::to_string),
            task_id: task_id.map(str::to_string),
            turn_id: turn_id.map(str::to_string),
            payload,
            created_at: now_ms(),
        };
        let index = store.events.len();
        store.events.push(event.clone());
        store.events_by_session.entry(event.session_id.clone()).or_default().push(index);
        if let (Some(key), Some(task_id)) =
            (event.payload.get("idempotency_key").and_then(Value::as_str), event.task_id.as_deref())
        {
            store.task_by_idempotency.insert(key.to_string(), task_id.to_string());
        }
        event
    }

    fn is_local_mirror_session(session_id: &str) -> bool {
        !session_id.is_empty() && !session_id.contains('/')
    }

    fn should_mirror_message(message: &MessageEnvelope, kind: &str) -> bool {
        matches!(
            kind,
            "message.queued"
                | "message.delivered"
                | "turn.started"
                | "message.completed"
                | "message.failed"
                | "message.cancelled"
                | "message.unknown"
                | "message.recovery_required"
        ) && message.recipient != message.session_id
            && Self::is_local_mirror_session(&message.session_id)
            && Self::is_local_mirror_session(&message.recipient)
    }

    pub(crate) fn append_message_event(
        &self,
        store: &mut Store,
        message: &MessageEnvelope,
        source: &str,
        kind: &str,
        turn_id: Option<&str>,
        payload: Value,
    ) -> EventRecord {
        let primary = self.append_event(
            store,
            &message.session_id,
            source,
            kind,
            Some(&message.message_id),
            message.task_id.as_deref(),
            turn_id,
            payload.clone(),
        );
        if Self::should_mirror_message(message, kind) {
            self.append_event(
                store,
                &message.recipient,
                source,
                kind,
                Some(&message.message_id),
                message.task_id.as_deref(),
                turn_id,
                payload,
            );
        }
        primary
    }

    pub(crate) fn append_task_event(
        &self,
        store: &mut Store,
        session_id: &str,
        source: &str,
        kind: &str,
        task: &TaskRecord,
        payload: Value,
    ) -> EventRecord {
        let primary =
            self.append_event(store, session_id, source, kind, None, Some(&task.task_id), None, payload.clone());
        if kind.starts_with("task.") && Self::is_local_mirror_session(session_id) {
            let mut peers: Vec<&str> = Vec::new();
            for peer in [task.owner.as_str(), task.worker.as_str()] {
                if peer != session_id && Self::is_local_mirror_session(peer) && !peers.contains(&peer) {
                    peers.push(peer);
                }
            }
            for peer in peers {
                let now = now_ms();
                Self::ensure_session(store, peer, now);
                self.append_event(store, peer, source, kind, None, Some(&task.task_id), None, payload.clone());
            }
        }
        primary
    }

    pub(crate) fn ensure_session(store: &mut Store, session_id: &str, now: u64) {
        store
            .sessions
            .entry(session_id.to_string())
            .and_modify(|session| {
                session.updated_at = now;
                session.process_state = "active".into();
            })
            .or_insert_with(|| SessionRecord {
                session_id: session_id.to_string(),
                terminal_id: Some(session_id.to_string()),
                agent_kind: "cli".into(),
                cwd: None,
                machine: None,
                process_state: "active".into(),
                last_seen_seq: 0,
                created_at: now,
                updated_at: now,
                turn_seq: 0,
            });
    }

    pub fn snapshot(&self) -> CommunicationSnapshot {
        let mut store = self.lock();
        let _ = self.expire_due_locked(&mut store, now_ms());
        CommunicationSnapshot {
            messages: store.messages.values().cloned().collect(),
            events: store.events.clone(),
            tasks: store.tasks.values().cloned().collect(),
            artifacts: store.artifacts.values().cloned().collect(),
            sessions: store.sessions.values().cloned().collect(),
        }
    }
}

impl crate::runtime::Core {
    pub(crate) fn maybe_queue_communication_drain(&self, session_id: &str) {
        if self.communication.has_queued(session_id) {
            let _ = self.jobs.send(crate::notes::Job::DrainCommunicationInbox(session_id.to_string()));
            self.changed.notify_waiters();
        }
    }
}

#[cfg(test)]
mod storage_tests;
#[cfg(test)]
mod tests;
