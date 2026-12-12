//! Drove cancellation signals: one `tokio::watch` channel per task (and per run), created
//! lazily, fired by cancellation, cleared when an explicit `retry` opens a new generation.
//!
//! The atomic, generation-guarded store transitions live in [`super::store`]
//! (`cancel_task_atomic`, `transition_task_if_live`, `mark_task_running_if_ready`,
//! `mark_task_integrating_guarded`, `reactivate_task_new_generation`); this module owns the
//! in-flight signal plumbing that lets verify/review waits, the run merge lock, exec tasks,
//! and run-level completion abort promptly instead of running to completion first.

use std::collections::HashMap;
use tokio::sync::watch;

#[derive(Default)]
pub(crate) struct CancelRegistry {
    tasks: HashMap<String, watch::Sender<bool>>,
    runs: HashMap<String, watch::Sender<bool>>,
}

fn rx(map: &mut HashMap<String, watch::Sender<bool>>, key: &str) -> watch::Receiver<bool> {
    map.entry(key.to_string()).or_insert_with(|| watch::channel(false).0).subscribe()
}

/// Latches the cancellation flag. `send_replace` never fails, so the state survives even
/// while no receiver is currently subscribed (a later subscriber sees `true` immediately).
fn fire(map: &mut HashMap<String, watch::Sender<bool>>, key: &str) {
    if let Some(tx) = map.get(key) {
        tx.send_replace(true);
    }
}

/// A new generation opens a FRESH channel; the old generation's sender is dropped without
/// being reset, so receivers still held by in-flight gates of the cancelled generation keep
/// observing `true` and never un-cancel.
fn clear(map: &mut HashMap<String, watch::Sender<bool>>, key: &str) {
    map.remove(key);
}

impl crate::drove::DroveRuntime {
    /// Receiver that resolves once this task's cancellation fires.
    pub(crate) fn task_cancel_rx(&self, task_id: &str) -> watch::Receiver<bool> {
        rx(&mut self.cancel.lock().unwrap_or_else(|p| p.into_inner()).tasks, task_id)
    }

    pub(crate) fn fire_task_cancel(&self, task_id: &str) {
        fire(&mut self.cancel.lock().unwrap_or_else(|p| p.into_inner()).tasks, task_id);
    }

    /// A new generation (explicit retry) starts un-cancelled.
    pub(crate) fn clear_task_cancel(&self, task_id: &str) {
        clear(&mut self.cancel.lock().unwrap_or_else(|p| p.into_inner()).tasks, task_id);
    }

    /// Receiver that resolves once this run's cancellation fires (stops concurrent run-level
    /// verify / autoRepair / complete).
    pub(crate) fn run_cancel_rx(&self, run_id: &str) -> watch::Receiver<bool> {
        rx(&mut self.cancel.lock().unwrap_or_else(|p| p.into_inner()).runs, run_id)
    }

    pub(crate) fn clear_run_cancel(&self, id: &str) {
        clear(&mut self.cancel.lock().unwrap_or_else(|p| p.into_inner()).runs, id);
    }
    pub(crate) fn fire_run_cancel(&self, run_id: &str) {
        fire(&mut self.cancel.lock().unwrap_or_else(|p| p.into_inner()).runs, run_id);
    }

    /// Fast-fail check used between completion gates: `true` when the task's cancellation fired.
    pub(crate) fn is_task_cancel_fired(&self, task_id: &str) -> bool {
        *self.task_cancel_rx(task_id).borrow()
    }
}
