//! Binding delivery and main confirmation are independent, including after a
//! missed hook. Reading status projects the current evidence without writing it.
use super::*;
use crate::runtime::State;
use crate::terminals::LaunchSource;

impl PairNoticeState {
    pub fn new() -> Self {
        Self {
            revision: crate::platform::random_hex(),
            delivered: None,
            ack: None,
            samples: Vec::new(),
            wait_for_prompt: false,
        }
    }
}

impl LaunchSource {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::ManagedResume => "managed_resume",
            Self::Shell => "shell",
            Self::FreshFallback => "fresh_fallback",
            Self::Unknown => "unknown",
        }
    }
}

/// True when the terminal's own hook settings would replace Herdr2's injected hooks.
/// Same predicate Pair uses before reporting `custom_settings`.
pub(crate) fn custom_hook_settings(kind: crate::pty_adapters::PtyCliKind, args: &[String]) -> bool {
    use crate::pty_adapters::PtyCliKind;
    match kind {
        PtyCliKind::Codex => args.iter().any(|arg| {
            arg.contains("hooks.UserPromptSubmit=") && !arg.contains("checkpoint hook --source codex --phase pre")
        }),
        PtyCliKind::Claude | PtyCliKind::Codebuddy => args.iter().enumerate().any(|(i, arg)| {
            let path =
                if arg == "--settings" { args.get(i + 1).map(String::as_str) } else { arg.strip_prefix("--settings=") };
            path.is_some_and(|v| !v.ends_with("claude-hooks.json") && !v.ends_with("codebuddy-hooks.json"))
        }),
        _ => false,
    }
}

/// Milliseconds of a scoped hook-failure marker that is still newer than the last
/// successful hook or context delivery. `None` when the launch scope does not match.
pub(crate) fn hook_failure_newer(
    paths: &crate::paths::Paths,
    addr: &str,
    scope: Option<&str>,
    not_before_ms: u64,
    last_hook_ms: Option<u64>,
    delivered_ms: Option<u64>,
) -> Option<u64> {
    let scope = scope?;
    let ms = paths.hook_failure_ms(addr, scope)?;
    let seen = last_hook_ms.max(delivered_ms).unwrap_or(0);
    (ms >= not_before_ms && ms > seen).then_some(ms)
}

fn project(st: &State, b: &PairBinding, incoming_sid: Option<&str>) -> PairAwareness {
    let (source, instance, sid, hook) = match TargetKey::parse(&b.main_addr) {
        Some(TargetKey::Terminal(id)) => st.pty_reg.terminals.get(&id).map(|t| {
            let sid = st
                .pty_last_session_id
                .get(&id)
                .map(String::as_str)
                .or_else(|| t.saved_cli.as_ref()?.session_id.as_deref());
            (t.origin().label(), t.scope.as_deref(), sid, t.last_pair_hook)
        }),
        Some(TargetKey::Agent(id)) => {
            st.reg.agents.get(&id).map(|a| ("acp", a.scope.as_deref(), a.acp_session_id.as_deref(), None))
        }
        None => None,
    }
    .unwrap_or(("unknown", None, None, None));
    // The private per-spawn scope survives Core reconnection, but not process
    // recovery. Never put that token or raw CLI arguments in the public view.
    let revision = b.notice.as_ref().map_or("", |n| n.revision.as_str());
    let material = json!([
        b.main_addr,
        b.binding_epoch,
        b.bound_ms,
        revision,
        instance,
        incoming_sid.or(sid).or(b.injected_session_id.as_deref())
    ]);
    let notice_id = crate::drove::crypto::sha256_hex(material.to_string().as_bytes())[..32].to_owned();
    let acknowledged_ms =
        b.notice.as_ref().and_then(|n| n.ack.as_ref()).filter(|a| a.notice_id == notice_id).map(|a| a.acknowledged_ms);
    PairAwareness {
        launch_source: source.into(),
        cli_kind: None,
        hook_issue: None,
        last_hook_failure_ms: None,
        delivered_ms: b
            .notice
            .as_ref()
            .and_then(|n| n.samples.last())
            .filter(|s| s.notice_id == notice_id)
            .and_then(|s| s.delivered_ms),
        notice_id,
        acknowledged_ms,
        last_hook: hook.map(|h| h.0.to_owned()),
        last_hook_ms: hook.map(|h| h.1),
        local_edit_drift_files: None,
        guard_stats: None,
    }
}

pub(super) fn view(st: &State, b: &mut PairBinding) -> PairAwareness {
    let mut current = project(st, b, None);
    if let Some(TargetKey::Terminal(id)) = TargetKey::parse(&b.main_addr)
        && let Some(t) = st.pty_reg.terminals.get(&id)
    {
        use crate::pty_adapters::detect_terminal_pair_cli_kind;
        let kind = detect_terminal_pair_cli_kind(st, id);
        current.cli_kind = Some(kind.as_str().to_owned());
        let args = t.saved_cli.as_ref().map_or(&t.argv, |c| &c.cli_argv);
        if custom_hook_settings(kind, args) && current.delivered_ms.is_none() {
            current.hook_issue = Some("custom_settings".into());
        }
    }
    // Keep the last returned epoch visible during a rebind. Only invalidate a
    // claim that the *current* epoch was already returned by this process.
    let returned = b.notice.take().and_then(|n| n.delivered);
    if b.full_spec_injected_epoch == b.binding_epoch && returned.as_deref() != Some(&current.notice_id) {
        b.full_spec_injected_epoch = 0;
    }
    current
}

impl PairBinding {
    pub(super) fn renew_notice(&mut self) {
        let samples = self.notice.take().map(|n| n.samples).unwrap_or_default();
        self.notice = Some(PairNoticeState { samples, wait_for_prompt: true, ..PairNoticeState::new() });
        self.full_spec_injected_epoch = 0;
    }

    pub(super) fn observe_dispatch(&mut self, core: &Core, ms: u64) {
        let current = project(&core.lock(), self, None);
        let n = self.notice.get_or_insert_with(PairNoticeState::legacy);
        n.sample(&current.notice_id).first_dispatch_ms.get_or_insert(ms);
    }

    pub(super) fn current_notice(&mut self, core: &Core, sid: Option<&str>) -> PairAwareness {
        let current = project(&core.lock(), self, sid);
        if self.full_spec_injected_epoch == self.binding_epoch
            && self.notice.as_ref().and_then(|n| n.delivered.as_deref()) != Some(&current.notice_id)
        {
            self.full_spec_injected_epoch = 0;
        }
        current
    }

    pub(super) fn record_delivery(&mut self, current: &PairAwareness) {
        self.full_spec_injected_epoch = self.binding_epoch;
        let n = self.notice.get_or_insert_with(PairNoticeState::legacy);
        n.wait_for_prompt = false;
        n.delivered = Some(current.notice_id.clone());
        n.sample(&current.notice_id).delivered_ms.get_or_insert_with(now_ms);
    }
}

impl PairNoticeState {
    fn sample(&mut self, id: &str) -> &mut PairNoticeSample {
        if self.samples.last().is_none_or(|s| s.notice_id != id) {
            if self.samples.len() >= 32 {
                self.samples.drain(..self.samples.len() - 31);
            }
            self.samples.push(PairNoticeSample { notice_id: id.into(), ..Default::default() });
        }
        self.samples.last_mut().expect("sample inserted")
    }

    // Pre-upgrade bindings must produce the same ID on either side of their first write.
    fn legacy() -> Self {
        Self { revision: String::new(), delivered: None, ack: None, samples: Vec::new(), wait_for_prompt: false }
    }
}

pub(super) fn remind(mut text: String, current: &PairAwareness, is_acp: bool) -> String {
    if current.acknowledged_ms.is_none() {
        let id = &current.notice_id;
        let cmd = if is_acp {
            format!("h2_pair(action=acknowledge, notice_id={id})")
        } else {
            format!("h2 pair acknowledge --notice-id {id}")
        };
        let at = text.rfind("</h2-pair>").unwrap_or(text.len());
        let reminder = format!(
            "After checking the main workspace, worker and task status, confirm once via {cmd}. This does not authorize work.\n"
        );
        text.insert_str(at, &reminder);
    }
    text
}

impl PairRuntime {
    pub(crate) fn acknowledge(&self, core: &Core, p: PairAcknowledgeParams) -> Result<PairAcknowledgement, RpcError> {
        let (main, _) = resolve_main_target_checked(core, None, Some(&p.caller), true, true)?;
        eligibility::check_worker_access(core, &main)?;
        if main != p.caller {
            return Err(RpcError::invalid_params("acknowledge requires the calling main address"));
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let b = inner.state.bindings.get(&main).ok_or_else(|| RpcError::invalid_params("no current binding"))?;
        let st = core.lock();
        let current = project(&st, b, None);
        if current.notice_id != p.notice_id {
            return Err(RpcError::new("stale_notice", "the Pair notice has changed", "check current Pair status"));
        }
        if let Some(ms) = current.acknowledged_ms {
            return Ok(PairAcknowledgement { notice_id: p.notice_id, acknowledged_ms: ms });
        }
        let ack = PairAcknowledgement { notice_id: p.notice_id, acknowledged_ms: now_ms() };
        let mut next = inner.state.clone();
        let n = next.bindings.get_mut(&main).expect("checked").notice.get_or_insert_with(PairNoticeState::legacy);
        let before_delivery = n.delivered.as_ref() != Some(&ack.notice_id);
        let sample = n.sample(&ack.notice_id);
        sample.acknowledged_ms = Some(ack.acknowledged_ms);
        sample.confirmed_before_delivery = sample.delivered_ms.is_none() && before_delivery;
        n.ack = Some(ack.clone());
        drop(st);
        save_state(&self.state_path, &next)
            .map_err(|e| RpcError::internal(format!("cannot save confirmation: {e}")))?;
        inner.state = next;
        drop(inner);
        self.notify_change(core);
        Ok(ack)
    }
}
