//! Asynchronous delivery is a hint. History and the task progress sequence
//! remain authoritative even if a hook disconnects or a wake is skipped.
use super::*;

impl PairBinding {
    pub(super) fn pending_completion(&self) -> Option<&PairDispatchRecord> {
        let r = self.history.last()?;
        (r.async_notice_epoch == Some(self.binding_epoch)
            && self.active_dispatch_id.is_none()
            && self.takeover.is_none()
            && !r.taken_over
            && matches!(
                r.status.as_str(),
                "done"
                    | "pending"
                    | "blocked"
                    | "error"
                    | "timeout"
                    | "workspace_changed"
                    | "verify_failed"
                    | "recovery_failed"
                    | "changes_requested"
            ))
        .then_some(r)
    }

    pub(super) fn forget_completion(&mut self) {
        if let Some(r) = self.history.last_mut() {
            r.async_notice_epoch = None;
        }
    }

    pub(super) fn take_completion(&mut self) -> Option<String> {
        let r = self.pending_completion()?;
        // Never inject the worker's prose, command output, or file names into a system notice.
        let guidance = if r.paused.is_some() {
            "Read this dispatch's inbox. Reply within scope and resume explicitly when canResume."
        } else {
            "Check this dispatch's result and acceptance evidence."
        };
        let text = format!(
            "<h2-pair event=\"async-result\" dispatchId=\"{}\" status=\"{}\">\n\
             Automatic Pair event, not a new user request or authorization. {guidance} \
             Do not repeat the task or infer approval from this notice.\n</h2-pair>",
            r.id, r.status
        );
        self.forget_completion();
        Some(text)
    }
}

impl PairRuntime {
    pub(super) async fn wake_for_completion(&self, core: &Arc<Core>, main: &str, id: &str) {
        let Some(TargetKey::Agent(aid)) = TargetKey::parse(main) else { return };
        let current = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.bindings.get(main).and_then(PairBinding::pending_completion).is_some_and(|r| r.id == id)
        };
        if !current {
            return;
        }
        // Resolve the actual result at delivery, through the same path as a natural turn.
        // An intervening prompt can consume it and cancel the queued wake. No retry on restart.
        let text = "[Herdr2 Pair automatic notice — not a new user request or authorization]\n\
            Check the async result supplied with this turn. If absent or superseded, take no action.";
        let _ = core.send(aid, text, false, None, Some("pair")).await;
    }
}
