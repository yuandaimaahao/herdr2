//! Steer delivery with persistent task-record revisions (§5.2): validated append/correct/
//! replace against the effective record version, delivery outcome bookkeeping (delivery is
//! never worker confirmation) and the effective-requirement anchor for worker prompts.
use super::*;
impl PairRuntime {
    pub async fn steer(&self, core: &Arc<Core>, p: PairSteerParams) -> Result<PairSteerResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        if p.text.trim().is_empty() {
            return Err(RpcError::invalid_params("steer text cannot be empty"));
        }
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let (sub_addr, admission, active_task) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            if b.takeover.is_some() {
                return Err(RpcError::invalid_params("worker dispatch changed, refresh before steering"));
            }
            if b.status != PairStatus::Dispatching {
                return Err(RpcError::invalid_params(
                    "worker turn is not steerable right now (delivery in progress, worker idle, or dispatch changed); refresh before steering",
                ));
            }
            let addr = b.sub_addr.clone().ok_or_else(|| {
                RpcError::new(
                    "not_found",
                    format!("paired sub-agent for {main_addr} is not running yet"),
                    "dispatch a task first with `h2 pair dispatch`",
                )
            })?;
            let admission = stage::SteerAdmission {
                bound_ms: b.bound_ms,
                dispatch_id: b.active_dispatch_id.clone().unwrap_or_default(),
                target: parse_sub_target(&addr),
            };
            let active_task = b.history.last().and_then(|r| r.task_id.clone());
            (addr, admission, active_task)
        };
        // Steer is accepted ONLY inside an active worker-turn wait of the live dispatch —
        // with or without `dispatch_id` — and admission reserves the in-flight slot atomically,
        // so it can never slip past a concurrent close (pin/review stay steer-free).
        let steer_guard = self.try_begin_steer(&main_addr, p.dispatch_id.as_deref(), &admission)?;
        // Persistent task-record revision (§5.2): validate the caller's view (binding object,
        // task identity, expected target version) and append the revision atomically BEFORE
        // delivery. A failed validation mutates nothing; delivery state is recorded after the
        // transport attempt and is never treated as worker confirmation.
        let rev_spec = p.revision.clone().unwrap_or_default();
        if let Some(want) = rev_spec.task_id.as_deref()
            && active_task.as_deref() != Some(want)
        {
            return Err(RpcError::invalid_params(
                "steer targets a different task than the active dispatch; refresh the task record",
            ));
        }
        let mut steer_version: Option<u64> = None;
        let mut revision_error: Option<String> = None;
        if let Some(tid) = active_task.as_deref() {
            let kind = rev_spec.kind.as_deref().unwrap_or("append");
            let dispatch_for_rev = admission.dispatch_id.clone();
            self.try_update_binding_state(core, &main_addr, |b| {
                let now = now_ms();
                // Legacy bindings predate task records: seed one from the retained task text
                // so revisions still land somewhere durable.
                if !b.tasks.contains_key(tid)
                    && let Some(goal) = b.history.last().map(|r| r.task.clone())
                {
                    b.tasks.insert(
                        tid.to_string(),
                        task_record::PairTaskRecord::refresh_from_dispatch(
                            tid,
                            &goal,
                            task_record::DispatchTaskFields::default(),
                            now,
                        ),
                    );
                }
                match b.tasks.get_mut(tid).map(|tr| {
                    let v = tr.push_revision(kind, &p.text, rev_spec.target_version, Some(&dispatch_for_rev), now)?;
                    steer_version = Some(v);
                    Ok::<(), String>(())
                }) {
                    Some(Ok(())) => {
                        // Preserve the prior acknowledgement for diagnosis. A new revision
                        // must provide its own evidence, even under the same dispatch ID.
                        if let Some(r) = b.history.last_mut()
                            && r.submitted_receipt.is_some()
                        {
                            r.receipt_state = Some("stale".into());
                        }
                    }
                    Some(Err(e)) => revision_error = Some(e),
                    None => {}
                }
            })?;
        }
        if let Some(e) = revision_error {
            return Err(RpcError::invalid_params(e));
        }
        if let (Some(tid), Some(version)) = (active_task.as_deref(), steer_version) {
            core.communication.sync_pair_task_version(tid, version);
        }
        // A steer amends the active turn. Never replay earlier commands, examples or
        // superseded text. Only rework dispatches need the recovery excerpt.
        let kind_label = match (rev_spec.kind.as_deref().unwrap_or("append"), rev_spec.target_version) {
            ("correct", Some(tv)) => format!("correct of v{tv}"),
            ("replace", Some(tv)) => format!("replace of v{tv}"),
            _ => "append".to_string(),
        };
        let outgoing = match steer_version {
            Some(v) => format!(
                "{}\n[Pair revision v{v}: {kind_label}. Confirm via pair_ack if available. Cite taskRev {v} in your final receipt.]",
                p.text.trim()
            ),
            None => p.text.clone(),
        };
        let sub_target = parse_sub_target(&sub_addr)
            .ok_or_else(|| RpcError::internal(format!("invalid sub-agent address {sub_addr}")))?;
        let (status, delivered_turn, interrupt_ms, bump_same_turn) = match sub_target {
            TargetKey::Agent(sub_id) => {
                let sent = match core.send(sub_id, &outgoing, p.interrupt, None, Some(&main_addr)).await {
                    Ok(s) => s,
                    Err(e) => {
                        self.record_steer_delivery(core, &main_addr, active_task.as_deref(), steer_version, false);
                        return Err(e);
                    }
                };
                let delivered_turn = if p.interrupt {
                    sent.after_turn.saturating_add(sent.inbox_len.saturating_sub(1) as u64)
                } else {
                    sent.after_turn
                };
                (sent.status.unwrap_or_else(|| "working".into()), delivered_turn, None, p.interrupt)
            }
            TargetKey::Terminal(sub_id) => {
                let mut int_ms = None;
                if p.interrupt {
                    let _ = core.pty_interrupt(sub_id, Duration::from_millis(1200)).await;
                    int_ms = Some(now_ms());
                }
                let sent = match core.pty_send(sub_id, &outgoing, true, None).await {
                    Ok(s) => s,
                    Err(e) => {
                        self.record_steer_delivery(core, &main_addr, active_task.as_deref(), steer_version, false);
                        return Err(e);
                    }
                };
                (sent.status.unwrap_or_else(|| "working".into()), sent.turn, int_ms, false)
            }
        };
        self.record_steer_delivery(core, &main_addr, active_task.as_deref(), steer_version, true);
        steer_guard.complete(delivered_turn, interrupt_ms, bump_same_turn);
        self.update_binding_state(core, &main_addr, |b| {
            b.last_active_ms = now_ms();
        });
        Ok(PairSteerResult { main_addr, sub_addr, delivered: true, status, task_version: steer_version })
    }

    /// Records steer delivery outcome on the task record: `delivered=false` keeps the revision
    /// unconfirmed (delivery is never worker confirmation); success adds an observable
    /// `steered` progress mark for async readability.
    fn record_steer_delivery(
        &self,
        core: &Core,
        main_addr: &str,
        task_id: Option<&str>,
        version: Option<u64>,
        delivered: bool,
    ) {
        let Some(tid) = task_id else { return };
        let Some(version) = version else { return };
        let _ = self.try_update_binding_state(core, main_addr, |b| {
            let now = now_ms();
            if let Some(tr) = b.tasks.get_mut(tid) {
                tr.mark_delivery(version, delivered, now);
                if delivered {
                    tr.push_progress("steered", Some(format!("v{version}")), now);
                }
            }
        });
    }
}
