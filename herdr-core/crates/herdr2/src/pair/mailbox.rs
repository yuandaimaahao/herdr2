//! Pair v1. The journal belongs to a dispatch. A reply clarifies an existing requirement;
//! only steer can change that requirement. Neither a message nor its acknowledgement approves work.
use super::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Progress,
    Question,
    Proposal,
    Blocked,
    Ack,
    Decision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProgressStage {
    Developing,
    Committing,
    WaitingBuild,
    Building,
    Restoring,
    WaitingDevice,
    Deploying,
    Testing,
    Fixing,
    ReadyForReview,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairMessage {
    pub sequence: u64,
    pub task_rev: u64,
    pub at_ms: u64,
    pub kind: MessageKind,
    pub message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<ProgressStage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<String>,
    /// Optional provenance marker (e.g. `"ai_extracted"` when promoted from an oral CLI prompt).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkerAction {
    Task,
    Progress,
    Ask,
    Propose,
    Blocked,
    Ack,
    Inbox,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairWorkerParams {
    pub main: String,
    pub caller: String,
    pub key: String,
    pub action: WorkerAction,
    pub dispatch_id: String,
    pub task_id: String,
    pub binding_epoch: u64,
    pub task_rev: u64,
    pub message_id: Option<String>,
    pub stage: Option<ProgressStage>,
    pub options: Option<Vec<String>>,
    pub recommended: Option<String>,
    pub text: Option<String>,
    pub after: Option<u64>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MainAction {
    Inbox,
    Wait,
    Reply,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairMailboxParams {
    pub caller: String,
    pub action: MainAction,
    pub dispatch_id: String,
    pub after: Option<u64>,
    /// Wait timeout in seconds (0-600; default 15, or 600 with `until_settled`).
    pub timeout: Option<u64>,
    /// Wait until the dispatch settles or an open decision needs attention (default timeout 600s).
    #[serde(default)]
    pub until_settled: bool,
    /// With `until_settled`, also wake on routine progress/ack messages.
    #[serde(default)]
    pub wake_on_progress: bool,
    pub task_rev: Option<u64>,
    pub reply_to: Option<String>,
    pub selected: Option<String>,
    pub text: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairMailboxResult {
    pub version: u8,
    pub dispatch_id: String,
    pub task_id: String,
    pub task_rev: u64,
    pub status: String,
    pub cursor: u64,
    pub messages: Vec<PairMessage>,
    pub pending: Vec<String>,
    pub timed_out: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<super::verification::PairVerificationSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<super::dialogue::Feedback>,
    pub can_resume: bool,
}

fn refused(reason: &str) -> RpcError {
    RpcError::new("invalid_state", reason, "Refresh the current dispatch. Do not retry obsolete messages.")
}

impl MessageKind {
    pub(super) fn needs_reply(&self) -> bool {
        matches!(self, Self::Question | Self::Proposal | Self::Blocked)
    }
}

pub(super) fn pending(messages: &[PairMessage], revision: u64) -> Vec<String> {
    messages
        .iter()
        .filter(|m| {
            m.kind.needs_reply()
                && m.task_rev == revision
                && !messages.iter().any(|r| r.reply_to.as_ref() == Some(&m.message_id))
        })
        .map(|m| m.message_id.clone())
        .collect()
}

pub(super) fn message(
    kind: MessageKind,
    rev: u64,
    id: Option<&str>,
    text: Option<&str>,
) -> Result<PairMessage, RpcError> {
    let id = id.unwrap_or_default();
    let text = text.unwrap_or_default().trim();
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c)) {
        return Err(RpcError::invalid_params("expected a 1-64 byte identifier using letters, digits, _, . or -"));
    }
    if text.is_empty() || text.len() > 2048 || crate::ai::compact::redact_secrets(text) != text {
        return Err(RpcError::invalid_params("expected 1-2048 bytes of text without credentials"));
    }
    let decision = kind == MessageKind::Decision;
    Ok(PairMessage {
        sequence: 0,
        task_rev: rev,
        at_ms: 0,
        kind,
        message_id: if decision { format!("reply:{id}") } else { id.to_owned() },
        reply_to: decision.then(|| id.to_owned()),
        text: text.to_owned(),
        stage: None,
        options: Vec::new(),
        recommended: None,
        selected: None,
        source: None,
    })
}

pub(super) fn append(messages: &mut Vec<PairMessage>, mut entry: PairMessage) -> Result<PairMessage, RpcError> {
    if let Some(old) = messages.iter().find(|m| m.message_id == entry.message_id) {
        entry.sequence = old.sequence;
        entry.at_ms = old.at_ms;
        return if *old == entry { Ok(entry) } else { Err(refused("message ID already used")) };
    }
    let unanswered = pending(messages, entry.task_rev);
    if let Some(id) = &entry.reply_to {
        if !unanswered.contains(id) {
            return Err(refused("no matching open question"));
        }
        let request = messages.iter().find(|m| m.message_id == *id).expect("pending");
        if !match &entry.selected {
            Some(option) => request.options.contains(option),
            None => request.options.is_empty(),
        } {
            return Err(RpcError::invalid_params(
                "only proposals require selected, exactly matching one offered option",
            ));
        }
    } else if messages.len() + unanswered.len() + 1 + usize::from(entry.kind.needs_reply()) > 32 {
        return Err(refused("dispatch mailbox full"));
    }
    entry.sequence = messages.len() as u64 + 1;
    entry.at_ms = now_ms();
    messages.push(entry.clone());
    Ok(entry)
}

impl PairRuntime {
    pub(crate) async fn mailbox(&self, core: &Core, p: PairMailboxParams) -> Result<PairMailboxResult, RpcError> {
        const MAX_WAIT_SECS: u64 = 600;
        const DEFAULT_WAIT_SECS: u64 = 15;
        self.assert_not_sub_caller(core, Some(&p.caller))?;
        let (mut write, timeout) = match p.action {
            MainAction::Reply => (
                Some(message(
                    MessageKind::Decision,
                    p.task_rev.ok_or_else(|| RpcError::invalid_params("reply requires taskRev"))?,
                    p.reply_to.as_deref(),
                    p.text.as_deref(),
                )?),
                0,
            ),
            MainAction::Inbox => (None, 0),
            MainAction::Wait => {
                (None, p.timeout.unwrap_or(if p.until_settled { MAX_WAIT_SECS } else { DEFAULT_WAIT_SECS }))
            }
        };
        if let Some(entry) = &mut write {
            entry.selected = p.selected;
        } else if p.selected.is_some() {
            return Err(RpcError::invalid_params("selected requires reply"));
        }
        if !matches!(p.action, MainAction::Wait) && (p.until_settled || p.wake_on_progress) {
            return Err(RpcError::invalid_params("untilSettled and wakeOnProgress require wait"));
        }
        if timeout > MAX_WAIT_SECS
            || (!matches!(p.action, MainAction::Wait) && p.timeout.is_some())
            || (write.is_none() && (p.reply_to.is_some() || p.text.is_some() || p.task_rev.is_some()))
            || (write.is_some() && p.after.is_some())
        {
            return Err(RpcError::invalid_params("invalid mailbox options (wait timeout is 0-600 seconds)"));
        }
        let wake_on_messages = !p.until_settled || p.wake_on_progress;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout);
        loop {
            // Register before observing state so a commit between the read and await is visible.
            let notified = self.mail_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let mut result = self.exchange(core, &p.caller, &p.dispatch_id, None, p.after, write.clone())?;
            if !matches!(p.action, MainAction::Wait)
                || result.status != "dispatching"
                || !result.pending.is_empty()
                || (wake_on_messages && !result.messages.is_empty())
            {
                return Ok(result);
            }
            if tokio::time::Instant::now() >= deadline {
                result.timed_out = true;
                return Ok(result);
            }
            let _ = tokio::time::timeout_at(deadline, notified).await;
        }
    }

    pub(crate) async fn worker_message(&self, core: &Core, p: PairWorkerParams) -> Result<PairMailboxResult, RpcError> {
        let kind = match p.action {
            WorkerAction::Ask => Some(MessageKind::Question),
            WorkerAction::Propose => Some(MessageKind::Proposal),
            WorkerAction::Blocked => Some(MessageKind::Blocked),
            WorkerAction::Ack => Some(MessageKind::Ack),
            WorkerAction::Progress => Some(MessageKind::Progress),
            _ => None,
        };
        let mut write =
            kind.map(|kind| message(kind, p.task_rev, p.message_id.as_deref(), p.text.as_deref())).transpose()?;
        if let Some(m) = &mut write {
            if m.message_id.contains(&p.key) || m.text.contains(&p.key) {
                return Err(refused("invalid message"));
            }
            if m.kind == MessageKind::Progress {
                m.stage = p.stage;
            } else if p.stage.is_some() {
                return Err(RpcError::invalid_params("stage is only allowed on progress messages"));
            }
            if m.kind == MessageKind::Proposal {
                m.options = p.options.clone().unwrap_or_default();
                m.recommended = p.recommended.clone();
                if !(2..=6).contains(&m.options.len())
                    || m.options.iter().enumerate().any(|(i, o)| {
                        o.trim().is_empty()
                            || o.trim() != o
                            || o.len() > 256
                            || o.contains(&p.key)
                            || o.chars().any(char::is_control)
                            || crate::ai::compact::redact_secrets(o) != *o
                            || m.options[..i].contains(o)
                    })
                    || m.recommended.as_ref().is_some_and(|o| !m.options.contains(o))
                {
                    return Err(RpcError::invalid_params(
                        "provide 2-6 unique single-line options (1-256 bytes) and optionally recommend one of them",
                    ));
                }
            }
        }
        if (write.is_none() && (p.text.is_some() || p.message_id.is_some() || p.stage.is_some()))
            || (!matches!(p.action, WorkerAction::Propose) && (p.options.is_some() || p.recommended.is_some()))
            || (p.after.is_some() && !matches!(p.action, WorkerAction::Inbox))
        {
            return Err(RpcError::invalid_params("unexpected worker message options"));
        }
        // A single bounded inbox call can wait for an outstanding decision. A synchronous
        // dispatch cannot post questions, so its calling main can never be blocked here.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let notified = self.mail_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let mut result = self.exchange(core, &p.main, &p.dispatch_id, Some(&p), p.after, write.clone())?;
            if p.after.is_none() || result.pending.is_empty() || !result.messages.is_empty() {
                return Ok(result);
            }
            if tokio::time::Instant::now() >= deadline {
                result.timed_out = true;
                return Ok(result);
            }
            let _ = tokio::time::timeout_at(deadline, notified).await;
        }
    }

    fn exchange(
        &self,
        core: &Core,
        main: &str,
        id: &str,
        worker: Option<&PairWorkerParams>,
        after: Option<u64>,
        write: Option<PairMessage>,
    ) -> Result<PairMailboxResult, RpcError> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let b = inner.state.bindings.get(main).ok_or_else(|| refused("no current binding"))?;
        let r = b.history.iter().find(|r| r.id == id).ok_or_else(|| refused("unknown dispatch"))?;
        if let Some(p) = worker
            && (p.binding_epoch != b.binding_epoch || !b.matches_worker(&p.caller, &p.key))
        {
            return Err(refused("worker identity mismatch"));
        }
        let task_id = r.task_id.as_ref().ok_or_else(|| refused("missing task"))?;
        let task = b.tasks.get(task_id).ok_or_else(|| refused("task no longer retained"))?;
        let rev = task.version;
        let paused = super::dialogue::paused(b, r, rev);
        if worker.is_some() || (write.is_some() && !paused) {
            if !self.worker_stage_matches(b, Some(id), true)
                || r.sub_addr != b.sub_addr
                || r.submitted_receipt.as_ref().is_some_and(|s| s.report.task_rev == rev)
                || task
                    .revisions
                    .iter()
                    .any(|v| v.version == rev && !v.delivered && v.dispatch_id.as_deref() == Some(id))
            {
                return Err(refused("dispatch is not accepting messages"));
            }
            if let Some(p) = worker
                && (p.task_rev != rev || p.task_id != *task_id)
            {
                return Err(refused("worker identity or revision mismatch"));
            }
        }
        let mut result = PairMailboxResult {
            version: 1,
            dispatch_id: id.to_owned(),
            task_id: task_id.clone(),
            task_rev: rev,
            status: r.status.clone(),
            cursor: r.messages.len() as u64,
            messages: Vec::new(),
            pending: Vec::new(),
            timed_out: false,
            task: None,
            verification: None,
            review: None,
            can_resume: false,
        };
        if let Some(m) = write {
            if m.task_rev != rev {
                return Err(refused("obsolete message revision"));
            }
            if m.kind.needs_reply() && r.async_notice_epoch != Some(b.binding_epoch) {
                return Err(refused("questions require asynchronous dispatch (wait=false)"));
            }
            let mut journal = r.messages.clone();
            let ack = append(&mut journal, m)?;
            result.cursor = ack.sequence;
            result.pending = pending(&journal, rev);
            result.can_resume = paused && result.pending.is_empty();
            let acknowledged = ack.kind == MessageKind::Ack;
            result.messages.push(ack.clone());
            if journal.len() != r.messages.len() {
                let bridge_task_id = task_id.clone();
                let bridge_sub_addr = r.sub_addr.clone().or_else(|| b.sub_addr.clone()).unwrap_or_default();
                let mut next = inner.state.clone();
                let binding = next.bindings.get_mut(main).expect("checked");
                binding.updated_ms = now_ms();
                if acknowledged {
                    binding.tasks.get_mut(task_id).expect("checked").acknowledge_receipt(Some(rev), binding.updated_ms);
                }
                binding.history.iter_mut().find(|r| r.id == id).expect("checked").messages = journal;
                save_state(&self.state_path, &next).map_err(|_| {
                    RpcError::new("unavailable", "mailbox persistence failed", "retry the identical message")
                })?;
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
                let _ =
                    core.communication.bridge_pair_mailbox(kind, main, &bridge_sub_addr, id, &bridge_task_id, payload);
                self.notify_change(core);
            }
        } else if worker.is_some_and(|p| matches!(p.action, WorkerAction::Task)) {
            result.review = super::dialogue::feedback(b, r);
            result.verification = r.verification.clone();
            let assignment =
                if task.goal_version > 0 { task.effective_goal.as_deref().unwrap_or(&r.task) } else { &r.task };
            result.task = Some(format!("{}\n{}", crate::ai::compact::redact_secrets(assignment), task.worker_anchor()));
        } else {
            if after.unwrap_or_default() > result.cursor {
                return Err(RpcError::invalid_params("cursor exceeds journal length"));
            }
            result.messages = r
                .messages
                .iter()
                .filter(|m| m.sequence > after.unwrap_or_default() && (worker.is_none() || m.task_rev == rev))
                .cloned()
                .collect();
            if paused || self.worker_stage_matches(b, Some(id), false) {
                result.pending = pending(&r.messages, rev);
                result.can_resume = paused && result.pending.is_empty();
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replies_are_reserved_idempotent_and_revision_scoped() {
        let mut journal = Vec::new();
        let make = |kind, rev, id: &str, text: &str| message(kind, rev, Some(id), Some(text)).unwrap();
        append(&mut journal, make(MessageKind::Question, 0, "ask", "Which?")).unwrap();
        for n in 0..30 {
            append(&mut journal, make(MessageKind::Progress, 0, &n.to_string(), "step")).unwrap();
        }
        assert!(append(&mut journal, make(MessageKind::Progress, 0, "extra", "step")).is_err());
        assert!(append(&mut journal, make(MessageKind::Decision, 1, "ask", "new rev")).is_err());
        let reply = make(MessageKind::Decision, 0, "ask", "first");
        assert_eq!(append(&mut journal, reply.clone()).unwrap(), append(&mut journal, reply).unwrap());
        assert!(append(&mut journal, make(MessageKind::Decision, 0, "ask", "second")).is_err());
        assert_eq!(journal.len(), 32);
        assert!(pending(&journal, 0).is_empty());
    }

    #[test]
    fn progress_stage_serializes_when_present_and_omits_when_absent() {
        let mut plain = message(MessageKind::Progress, 0, Some("p1"), Some("working")).unwrap();
        assert!(!serde_json::to_value(&plain).unwrap().as_object().unwrap().contains_key("stage"));
        plain.stage = Some(ProgressStage::WaitingDevice);
        let encoded = serde_json::to_value(&plain).unwrap();
        assert_eq!(encoded["stage"], "waiting_device");
        let decoded: PairMessage = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.stage, Some(ProgressStage::WaitingDevice));
    }
}
