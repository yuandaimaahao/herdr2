//! A worker may report through the local RPC instead of printing a machine trailer.
//! Only the worker stage can publish. Admission, persistence and replay use one lock.
use super::*;
use crate::crypto::sha256_hex;

fn refused(msg: &str) -> RpcError {
    RpcError::new("invalid_state", msg, "Check the current dispatch and revision. Do not repeat the work.")
}

impl PairReceiptBody {
    fn digest(&self, key: &str) -> Result<String, RpcError> {
        let data = serde_json::to_string(self).map_err(|_| RpcError::invalid_params("invalid receipt"))?;
        if self.version != 1
            || !self.complete
            || self.worker_check.summary.trim().is_empty()
            || data.len() > 16 * 1024
            || data.contains(key)
            || self
                .repos
                .iter()
                .chain(&self.targets)
                .any(|s| s.trim().is_empty() || crate::ai::compact::redact_secrets(s) != *s)
            || self.head.as_deref().is_some_and(|h| {
                // A reported task-branch HEAD must be a complete, non-degenerate object id.
                !((h.len() == 40 || h.len() == 64) && h.bytes().all(|b| b.is_ascii_hexdigit()))
                    || h.bytes().all(|b| b == b'0')
            })
            || receipt::receipt_is_prompt_template_echo(&self.as_worker_report(), &self.dispatch_id)
        {
            return Err(RpcError::invalid_params(
                "expected a complete version 1 receipt with a check summary, at most 16 KiB",
            ));
        }
        Ok(sha256_hex(data.as_bytes()))
    }

    pub(super) fn as_worker_report(&self) -> receipt::SubResultReceipt {
        receipt::SubResultReceipt {
            dispatch_id: Some(self.dispatch_id.clone()),
            task_rev: Some(self.task_rev),
            head: self.head.clone(),
            changed: self.changed,
            repos: self.repos.clone(),
            targets: self.targets.clone(),
            worker_check: Some(self.worker_check.clone()),
        }
    }
}

impl PairBinding {
    pub(super) fn matches_worker(&self, caller: &str, key: &str) -> bool {
        key.len() == 64
            && self.receipt_verifier.as_deref() == Some(sha256_hex(key.as_bytes()).as_str())
            && self.sub_addr.as_deref() == Some(caller)
    }
}

impl PairRuntime {
    pub(crate) fn record_receipt(&self, core: &Core, p: PairReceiptParams) -> Result<PairReceiptAck, RpcError> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let main_addr = p.main.clone();
        let sub_addr = p.caller.clone();
        let b = inner.state.bindings.get(&p.main).ok_or_else(|| refused("no current binding"))?;
        if !b.matches_worker(&p.caller, &p.key) {
            return Err(refused("worker identity mismatch"));
        }
        let mut report = p.report;
        let r = b
            .history
            .last()
            .filter(|r| {
                r.id == report.dispatch_id
                    && r.task_id.as_ref() == Some(&report.task_id)
                    && r.sub_addr == b.sub_addr
                    && b.binding_epoch == report.binding_epoch
            })
            .ok_or_else(|| refused("obsolete receipt identity"))?;
        let task = b
            .tasks
            .get(&report.task_id)
            .filter(|t| t.version == report.task_rev)
            .ok_or_else(|| refused("obsolete receipt revision"))?;
        let digest = report.digest(&p.key)?;
        if let Some(existing) = &r.submitted_receipt
            && existing.report.task_rev == task.version
        {
            if existing.ack.digest == digest {
                return Ok(existing.ack.clone());
            }
            return Err(refused("different receipt already recorded for this revision"));
        }
        if !mailbox::pending(&r.messages, task.version).is_empty() {
            return Err(refused("read pending decisions before submitting a result"));
        }
        if !self.worker_stage_matches(b, Some(&report.dispatch_id), true)
            || task.revisions.iter().any(|rev| {
                rev.version == report.task_rev
                    && !rev.delivered
                    && rev.dispatch_id.as_ref() == Some(&report.dispatch_id)
            })
        {
            return Err(refused("worker stage is not accepting a result"));
        }
        let now = now_ms();
        let ack = PairReceiptAck { dispatch_id: r.id.clone(), task_rev: task.version, received_ms: now, digest };
        report.worker_check.summary = crate::ai::compact::redact_secrets(&report.worker_check.summary);
        let bridge_task_id = report.task_id.clone();
        let bridge_task_rev = report.task_rev;
        let bridge_changed = report.changed;
        let bridge_worker_check = serde_json::to_value(&report.worker_check).unwrap_or_default();
        let mut next = inner.state.clone();
        let bound = next.bindings.get_mut(&p.main).expect("binding checked");
        let tr = bound.tasks.get_mut(&report.task_id).expect("task checked");
        tr.push_progress("receipt_received", Some(r.id.clone()), now);
        let record = bound.history.last_mut().expect("dispatch checked");
        record.receipt_state = Some("recorded".into());
        record.submitted_receipt = Some(PairSubmittedReceipt { ack: ack.clone(), report });
        bound.updated_ms = now;
        save_state(&self.state_path, &next)
            .map_err(|_| RpcError::new("unavailable", "receipt persistence failed", "retry the same report"))?;
        inner.state = next;
        drop(inner);
        let _ = core.communication.bridge_pair_receipt(
            &main_addr,
            &sub_addr,
            &ack.dispatch_id,
            Some(&bridge_task_id),
            bridge_task_rev,
            &ack.digest,
            bridge_changed,
            bridge_worker_check,
        );
        self.notify_change(core);
        Ok(ack)
    }

    /// A steer invalidates earlier evidence without changing the dispatch ID.
    /// A reviewer may share the dispatch ID but may never settle from a worker report.
    pub(super) fn worker_receipt(&self, ctx: &DispatchFinalizeCtx) -> Option<PairSubmittedReceipt> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let b = inner.state.bindings.get(&ctx.main_addr)?;
        let r = b.history.last()?;
        let posted = r.submitted_receipt.as_ref()?;
        (r.id == ctx.dispatch_id
            && r.sub_addr.as_deref().and_then(parse_sub_target) == Some(ctx.sub_target)
            && posted.report.task_id == ctx.task_id
            && posted.report.binding_epoch == b.binding_epoch
            && posted.report.task_rev == b.tasks.get(&ctx.task_id)?.version)
            .then(|| posted.clone())
    }
}

/// Reconciles the extracted prose trailer with an authenticated RPC receipt.
///
/// The RPC receipt (`posted`) is authenticated by `H2_PAIR_RECEIPT_KEY`, `binding_epoch`
/// and `task_rev`; when both exist, only contradictory substantive claims block settlement
/// (dispatch id, task revision, head SHA, changed flag, or worker-check status). Prose
/// differences such as `workerCheck.summary` wording stay non-conflicting, preserving the
/// authenticated verdict while retaining the union of claimed paths for review.
pub(super) fn combine(text: &mut Option<receipt::SubResultReceipt>, posted: Option<&PairSubmittedReceipt>) -> bool {
    let Some(posted) = posted else { return false };
    let incoming = posted.report.as_worker_report();
    let Some(mut old) = text.take() else {
        *text = Some(incoming);
        return false;
    };
    let conflict = old.dispatch_id.as_deref().is_some_and(|id| id != posted.report.dispatch_id)
        || old.task_rev.is_some_and(|rev| rev != posted.report.task_rev)
        || match (old.head.as_deref(), posted.report.head.as_deref()) {
            (Some(text_head), Some(posted_head)) => text_head != posted_head,
            _ => false,
        }
        || old.changed != posted.report.changed
        || old.worker_check.as_ref().is_some_and(|check| check.status != posted.report.worker_check.status);
    old.dispatch_id.get_or_insert_with(|| posted.report.dispatch_id.clone());
    let mut merged = receipt::merge_sub_receipts(Some(old), incoming);
    // Keep the authenticated check verdict (status and summary), not the prose wording.
    merged.worker_check = Some(posted.report.worker_check.clone());
    *text = Some(merged);
    conflict
}
