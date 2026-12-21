//! Durable CLI-to-Core communication protocol.
//!
//! The protocol deliberately keeps commands and events separate. A command is
//! accepted once it is persisted. Delivery and execution are represented by
//! later events, so a disconnected view can reconstruct the same history from
//! the Core state file.

pub(crate) mod delivery;
mod messaging;
mod pair_bridge;
mod recovery;
mod store;
mod types;

pub use delivery::{DeliveryOutcome, drain_inbox, target_availability};
pub use types::*;

use crate::paths::{Paths, read_state, write_atomic};
use crate::rpc::RpcError;
use crate::runtime::now_ms;
use serde_json::Value;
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
    store: Mutex<Store>,
    changed: Notify,
    ids: AtomicU64,
}

impl CommunicationRuntime {
    pub fn open(paths: &Paths) -> io::Result<Arc<Self>> {
        let path = paths.state.join("communication.json");
        let mut store: Store = read_state(&path)?;
        store.rebuild_indexes();
        Ok(Arc::new(Self { path, store: Mutex::new(store), changed: Notify::new(), ids: AtomicU64::new(now_ms()) }))
    }

    fn id(&self, prefix: &str) -> String {
        let n = self.ids.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}_{n:x}")
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, store: &Store) -> Result<(), RpcError> {
        let bytes =
            serde_json::to_vec(store).map_err(|e| RpcError::internal(format!("serialize communication state: {e}")))?;
        write_atomic(&self.path, &bytes).map_err(|e| RpcError::internal(format!("persist communication state: {e}")))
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
        store.events.push(event.clone());
        event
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
        let store = self.lock();
        CommunicationSnapshot {
            messages: store.messages.values().cloned().collect(),
            events: store.events.clone(),
            tasks: store.tasks.values().cloned().collect(),
            artifacts: store.artifacts.values().cloned().collect(),
            sessions: store.sessions.values().cloned().collect(),
        }
    }
}

#[cfg(test)]
mod tests;
