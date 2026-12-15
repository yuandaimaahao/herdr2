//! Coordinator read receipts for frozen pending candidates: explicit acknowledge-only,
//! atomically compared, persisted through the same graph commit as every other mutation,
//! and never influencing approvals or execution versions.
use super::*;
use crate::drove::http::ApiErr;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn fenced() -> ApiErr {
    ApiErr::new(403, "fenced", "Only the live run coordinator session can read or acknowledge candidate increments")
}

/// A coordinator's explicitly acknowledged read of the CURRENT frozen pending candidate.
/// Stored in a separate map (never on `Task`) so it cannot invalidate approvals, batch
/// risk decisions or execution versions, and never pins additional refs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadReceipt {
    /// Candidate commit (or provider digest) that was acknowledged.
    pub candidate: String,
    /// Frozen candidate tree at read time; empty for provider deliveries.
    pub tree: String,
    /// Base commit (or provider base manifest) the candidate was pinned against.
    pub base: String,
    /// Run coordinator generation at read time (a bump forces a full fallback).
    pub generation: u32,
    /// Coordinator host session that acknowledged the read.
    pub session: String,
    /// ISO-8601 timestamp of the acknowledgement.
    pub read_at: String,
    /// SHA-256 of the frozen provider evidence (unfiltered files + patch); `None` on
    /// Git deliveries and receipts that predate evidence binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_digest: Option<String>,
}

impl Store {
    pub(in crate::drove) fn read_receipt(&self, task_id: &str) -> Option<TaskReadReceipt> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data.read_receipts.get(task_id).cloned()
    }

    /// Acknowledge the CURRENT frozen pending candidate. Task state (free, not held,
    /// not integrating), pinned candidate, and run coordinator membership + generation
    /// are all verified inside one store transaction, so a stale or foreign
    /// acknowledgement can never be written. The task itself is never mutated.
    pub(in crate::drove) fn record_read_receipt(
        &self,
        task_id: &str,
        candidate: &str,
        evidence_digest: Option<&str>,
        session: &str,
        expected_generation: u32,
    ) -> Result<TaskReadReceipt, ApiErr> {
        let mut flushed = self.flush_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let task = g.data.tasks.get(task_id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
        if task.status != TaskStatus::AwaitingApproval
            || task.takeover.is_some()
            || task.exec_phase == Some(TaskPhase::Integrating)
        {
            return Err(ApiErr::new(
                409,
                "invalid_state",
                format!("Task `{}` has no free frozen pending candidate to acknowledge", task.key),
            ));
        }
        let d = task
            .delivery
            .as_ref()
            .ok_or_else(|| ApiErr::new(409, "invalid_state", "No isolated delivery on the task"))?;
        if d.integration_interrupted.unwrap_or(false) {
            return Err(ApiErr::new(
                409,
                "invalid_state",
                "Delivery integration was interrupted; take a fresh inspect before acknowledging",
            ));
        }
        let pinned = d.candidate.as_ref().map(|c| c.commit.as_str()).or(d.provider_hash.as_deref());
        let pinned = pinned.ok_or_else(|| ApiErr::new(409, "invalid_state", "The pending candidate is not pinned"))?;
        if pinned != candidate {
            return Err(ApiErr::new(
                409,
                "stale_attempt",
                "Candidate mismatch. Pass the exact pinned candidate from h2 drove diff TASK.",
            ));
        }
        let run = g.data.runs.get(&task.run_id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
        if run.coordinator.host_session == "coordinator" || run.coordinator.host_session != session {
            return Err(fenced());
        }
        if run.coordinator.generation != expected_generation {
            return Err(ApiErr::new(
                409,
                "stale_attempt",
                "Run coordinator changed since the inspect. Refresh the candidate and retry.",
            ));
        }
        let run_id = task.run_id.clone();
        let receipt = TaskReadReceipt {
            candidate: pinned.to_string(),
            tree: d.candidate.as_ref().map_or(String::new(), |c| c.tree.clone()),
            // Provider manifests compare against their pinned base manifest; Git keeps
            // the commit base exactly as before.
            base: d.provider_base.clone().unwrap_or_else(|| d.base.clone()),
            generation: run.coordinator.generation,
            session: session.to_string(),
            read_at: now_iso(),
            evidence_digest: evidence_digest.map(str::to_string),
        };
        let previous = g.data.read_receipts.insert(task_id.to_string(), receipt.clone());
        if let Err(e) = g.commit_graph(&mut flushed) {
            // Restore the previous entry so a failed persist leaves no phantom receipt.
            match previous {
                Some(old) => {
                    g.data.read_receipts.insert(task_id.to_string(), old);
                }
                None => {
                    g.data.read_receipts.remove(task_id);
                }
            }
            return Err(e);
        }
        drop(g);
        drop(flushed);
        self.emit_change("read_receipts", Value::String(task_id.to_string()), Some(run_id));
        Ok(receipt)
    }
}
