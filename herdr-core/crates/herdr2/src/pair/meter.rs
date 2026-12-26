//! Dispatch-local accounting. No global counter subtraction across concurrent pairs.
use super::*;
use crate::acp::proto::{AcpContextUsage, AcpUsageDetail};
use std::future::Future;

#[derive(Default)]
pub(super) struct Trace {
    core: Mutex<(u64, u64, PairTokenUsage)>,
    worker_wait: Mutex<Option<u64>>,
    cli: Option<cli_telemetry::CliTurnBoundary>,
}

tokio::task_local! { static TRACE: Arc<Trace>; }

pub(super) async fn scope<F: Future>(core: &Core, main: &str, f: F) -> F::Output {
    let mut trace = Trace::default();
    if let Some(TargetKey::Terminal(tid)) = TargetKey::parse(main) {
        trace.cli = Some(cli_telemetry::capture_cli_turn_boundary(core, tid, "").await);
    }
    TRACE.scope(Arc::new(trace), f).await
}

pub(super) fn inherit<F: Future>(f: F) -> impl Future<Output = F::Output> {
    TRACE.scope(TRACE.with(Arc::clone), f)
}

pub(super) async fn worker_wait(ctx: &mut DispatchFinalizeCtx) -> crate::wait::WaitResult {
    let start = Instant::now();
    let result = wait_while_sub_working(ctx).await;
    let _ = TRACE.try_with(|t| {
        let mut elapsed = t.worker_wait.lock().unwrap_or_else(|p| p.into_inner());
        *elapsed.get_or_insert(0) += start.elapsed().as_millis() as u64;
    });
    result
}

pub(crate) fn observe(usage: &crate::ai::AiUsage, latency: u64) {
    let _ = TRACE.try_with(|t| {
        let mut v = t.core.lock().unwrap_or_else(|e| e.into_inner());
        v.0 += 1;
        v.1 = v.1.saturating_add(latency);
        v.2.accumulate(&PairTokenUsage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cached_read_tokens: usage.cached_input_tokens,
            ..Default::default()
        });
    });
}

pub(super) fn start(core: &Core, main: &str) -> PairMeter {
    let mut m = PairMeter::default();
    let st = core.lock();
    match TargetKey::parse(main) {
        Some(TargetKey::Agent(id)) => {
            if let Some(a) = st.reg.agents.get(&id)
                && a.status.as_ref().is_some_and(|s| s.state == "working")
            {
                m.main_turn = Some(a.turn + 1);
                m.main_started_ms = st.transcripts.get(&id).and_then(|tr| {
                    tr.entries().iter().rev().find_map(|e| match e {
                        crate::transcript::Entry::User { turn, ts_ms, .. } if Some(*turn) == m.main_turn => {
                            Some(*ts_ms)
                        }
                        _ => None,
                    })
                });
                m.main_context_before = a.context_usage.map(|c| c.used);
            }
        }
        Some(TargetKey::Terminal(id)) => {
            m.main_context_before = live_status::inspect_live_pty_screen(&st, id).1.map(|c| c.used)
        }
        _ => {}
    }
    m
}

pub(super) async fn cli_end(core: &Core, main: &str) -> Option<PairTokenUsage> {
    let TargetKey::Terminal(id) = TargetKey::parse(main)? else { return None };
    let boundary = TRACE.try_with(|t| t.cli.clone()).ok().flatten();
    let (pinned_path, pinned_kind, snap_opt) = {
        let mut st = core.lock();
        if let Some(t) = st.pty_reg.terminals.get(&id).cloned() {
            let mut s = crate::pty_transcript::snapshot_from_terminal(&t, None);
            crate::pty_transcript::populate_session_affinity(&mut s, &t.address, core, &mut st);
            let tc = core.target_checkpoints(&mut st, &t.address);
            if s.agent_hint.is_none() {
                s.agent_hint = tc.cli_kind.clone();
            }
            (tc.cli_transcript_path, tc.cli_kind, Some(s))
        } else {
            (None, None, None)
        }
    };
    let mut usage = PairTokenUsage::default();
    if let Some(boundary) = boundary {
        usage = tokio::task::spawn_blocking(move || {
            let resolved = boundary.jsonl_path.clone().or_else(|| {
                cli_telemetry::resolve_cli_jsonl_path(
                    pinned_path.as_deref(),
                    pinned_kind.as_deref(),
                    snap_opt.as_ref(),
                    "",
                )
            });
            if let Some(ref path) = resolved
                && std::fs::metadata(path)
                    .is_ok_and(|m| boundary.jsonl_path.is_none() || m.len() > boundary.jsonl_byte_offset)
            {
                return cli_telemetry::parse_cli_turn_token_usage_since(path, &boundary);
            }
            PairTokenUsage::default()
        })
        .await
        .unwrap_or_default();
    }
    let (_, screen_ctx, bar_model) = live_status::inspect_live_pty_screen(&core.lock(), id);
    if let Some(ctx) = screen_ctx {
        usage.context_used = ctx.used;
        usage.context_size = ctx.size;
    }
    super::cli_cost::populate_estimated_cost(&mut usage, bar_model.as_deref());
    (!usage.is_empty()).then_some(usage)
}

impl PairMeter {
    fn set_main(&mut self, mut usage: PairTokenUsage) {
        if let Some(before) = self.main_context_before {
            usage.delta_context_tokens = usage.context_used.saturating_sub(before);
        }
        self.main_usage = (!usage.is_empty()).then_some(usage);
    }

    pub(super) fn finish(&mut self, status: &str, cli: Option<PairTokenUsage>) {
        self.delivery = Some(status.to_owned());
        if let Some(u) = cli {
            self.set_main(u);
        }
        let _ = TRACE.try_with(|t| {
            let (calls, ms, u) = t.core.lock().unwrap_or_else(|e| e.into_inner()).clone();
            self.worker_wait_ms = *t.worker_wait.lock().unwrap_or_else(|e| e.into_inner());
            self.core_ai_calls = calls;
            self.core_ai_ms = ms;
            self.core_ai_usage = (!u.is_empty()).then_some(u);
        });
    }
}

impl PairRuntime {
    /// Main usage belongs to a whole protocol turn. Save once, even when several
    /// dispatches ran inside the same turn or background delivery is outstanding.
    pub(crate) fn finish_main_turn(
        &self,
        core: &Core,
        id: u32,
        turn: u64,
        ctx: Option<AcpContextUsage>,
        detail: Option<AcpUsageDetail>,
    ) {
        let main = format!("a{id}");
        self.record_sub_turn_usage(id, turn, ctx, detail);
        let usage = self
            .sub_usage_turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(id, turn))
            .unwrap_or_default()
            .usage;
        let end = now_ms();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(b) = inner.state.bindings.get_mut(&main) else { return };
        let mut changed = false;
        for m in b
            .history
            .iter_mut()
            .filter_map(|r| r.meter.as_mut())
            .filter(|m| m.main_turn == Some(turn) && !m.main_turn_closed)
        {
            m.main_turn_closed = true;
            m.main_turn_ms = m.main_started_ms.map(|t| end.saturating_sub(t));
            m.set_main(usage.clone());
            changed = true;
        }
        if changed {
            self.persist_state_locked(&inner.state);
            drop(inner);
            self.notify_change(core);
        }
    }
}

#[tokio::test]
async fn disjoint_dispatches_keep_core_usage_across_spawn() {
    async fn sample(tokens: u64) -> PairMeter {
        TRACE
            .scope(Arc::new(Trace::default()), async move {
                let usage = crate::ai::AiUsage { input_tokens: tokens, ..Default::default() };
                observe(&usage, 2);
                tokio::spawn(inherit(async move {
                    observe(&usage, 4);
                    let mut m = PairMeter::default();
                    m.finish("done", None);
                    m
                }))
                .await
                .unwrap()
            })
            .await
    }
    let (a, b) = tokio::join!(sample(7), sample(17));
    assert_eq!(a.core_ai_usage.unwrap().input_tokens, 14);
    assert_eq!(b.core_ai_usage.unwrap().input_tokens, 34);
    assert_eq!(b.core_ai_calls, 2);
    assert_eq!(a.core_ai_ms, 6);
}
