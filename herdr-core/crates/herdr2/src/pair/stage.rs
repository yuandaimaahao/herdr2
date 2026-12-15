//! Per-dispatch worker stage: isolates steer bookkeeping per `(main, dispatch, target)` so a
//! reviewer (or a later dispatch/worker) can never adopt another stage's turn floor, and marks
//! exactly the worker-turn wait windows (initial / auto-answer / patch reminder) where `pair.steer`
//! is accepted. Everything outside those windows — pin, evidence, review — is rejected.
//! Admission (`try_begin_steer`), window opening (`stage_open_wait`) and closing
//! (`try_close_steerable`) are each atomic under ONE `stages` acquisition, so a steer can never
//! slip between a check and a reservation or past a concurrent close (review finding 1).

use super::types::{PairBinding, PairStatus};
use super::{PairRuntime, parse_sub_target};
use crate::rpc::RpcError;
use crate::runtime::TargetKey;
use std::collections::HashMap;

/// Steer bookkeeping for one active worker stage.
#[derive(Clone, Debug, Default)]
pub(crate) struct SteerSync {
    pub(super) in_flight: usize,
    pub(super) generation: u64,
    pub(super) latest_turn: Option<u64>,
    pub(super) last_interrupt_ms: Option<u64>,
}

/// The single active worker stage per main binding. `steerable` is true ONLY while Pair is
/// waiting on the worker's turn; it flips false the moment the wait closes, before
/// `scope::pin` / `evidence::collect` / the reviewer ever run.
#[derive(Clone, Debug)]
pub(crate) struct ActiveStage {
    pub(super) bound_ms: u64,
    pub(super) dispatch_id: String,
    pub(super) target: TargetKey,
    pub(super) steerable: bool,
    pub(super) steer: SteerSync,
}

/// Binding facts a steer admission must match, captured under `inner` before the atomic
/// stage reservation (the stage itself remains the authoritative gate).
pub(crate) struct SteerAdmission {
    pub bound_ms: u64,
    pub dispatch_id: String,
    pub target: Option<TargetKey>,
}

/// Marks one in-flight interrupt-steer so the waiting side waits it out instead of finalizing.
pub(crate) struct SteerInFlightGuard<'a> {
    runtime: &'a PairRuntime,
    main_addr: String,
    dispatch_id: String,
    target: TargetKey,
    finished: bool,
}

impl SteerInFlightGuard<'_> {
    pub(super) fn complete(mut self, latest_turn: u64, interrupt_ms: Option<u64>, bump_on_same_turn: bool) {
        self.finished = true;
        let mut stages = lock_stages(self.runtime);
        let Some(entry) = stage_matches_mut(&mut stages, &self.main_addr, &self.dispatch_id, &self.target) else {
            return; // Stage was cleared/replaced (reset/rebind/new dispatch): nothing to update.
        };
        let steer = &mut entry.steer;
        steer.in_flight = steer.in_flight.saturating_sub(1);
        steer.generation = steer.generation.saturating_add(1);
        // Back-to-back ACP interrupt steers can both inspect the same still-running turn before
        // `SessionCommand::Steer` reaches the actor channel, yielding identical `after_turn`
        // values even though the actor will `push_front` and execute BOTH replacement turns.
        let effective_turn = match steer.latest_turn {
            Some(prev) if bump_on_same_turn && latest_turn <= prev => prev.saturating_add(1),
            Some(prev) => prev.max(latest_turn),
            None => latest_turn,
        };
        steer.latest_turn = Some(effective_turn);
        if let Some(ms) = interrupt_ms {
            steer.last_interrupt_ms = Some(steer.last_interrupt_ms.map_or(ms, |prev| prev.max(ms)));
        }
    }
}

impl Drop for SteerInFlightGuard<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let mut stages = lock_stages(self.runtime);
        if let Some(entry) = stage_matches_mut(&mut stages, &self.main_addr, &self.dispatch_id, &self.target) {
            entry.steer.in_flight = entry.steer.in_flight.saturating_sub(1);
        }
    }
}

fn lock_stages(rt: &PairRuntime) -> std::sync::MutexGuard<'_, HashMap<String, ActiveStage>> {
    rt.stages.lock().unwrap_or_else(|p| p.into_inner())
}

fn stage_matches_mut<'m>(
    stages: &'m mut HashMap<String, ActiveStage>,
    main_addr: &str,
    dispatch_id: &str,
    target: &TargetKey,
) -> Option<&'m mut ActiveStage> {
    stages.get_mut(main_addr).filter(|s| s.dispatch_id == dispatch_id && &s.target == target)
}

impl PairRuntime {
    /// Drops the worker stage for `main_addr`: new dispatches, rebinds, resets and attempt
    /// teardown must never leave a prior worker's turn floor or generation behind (N3).
    pub(crate) fn stage_clear(&self, main_addr: &str) {
        lock_stages(self).remove(main_addr);
    }

    /// Opens a fresh worker stage for a newly attached worker. Never inherits prior steer state.
    pub(crate) fn stage_open(&self, main_addr: &str, bound_ms: u64, dispatch_id: &str, target: TargetKey) {
        lock_stages(self).insert(
            main_addr.to_string(),
            ActiveStage {
                bound_ms,
                dispatch_id: dispatch_id.to_string(),
                target,
                steerable: false,
                steer: SteerSync::default(),
            },
        );
    }

    /// Opens the steerable wait window and snapshots `(generation, latest_turn)` in the SAME
    /// lock, so no steer can slip between opening steering and snapshotting `seen_steer_gen`.
    /// A prior steer's `latest_turn` above the caller's turn marker is adopted immediately.
    /// Returns `None` (and flips nothing) when the stage does not match — a reviewer context
    /// shares `main_addr`/`dispatch_id` but never the worker target (#7).
    pub(crate) fn stage_open_wait(
        &self,
        main_addr: &str,
        dispatch_id: &str,
        target: &TargetKey,
    ) -> Option<(u64, Option<u64>)> {
        let mut stages = lock_stages(self);
        let stage = stages.get_mut(main_addr).filter(|s| s.dispatch_id == dispatch_id && &s.target == target)?;
        let snap = (stage.steer.generation, stage.steer.latest_turn);
        stage.steerable = true;
        Some(snap)
    }

    /// Atomically closes the steerable window: flips `steerable = false` ONLY when no steer is
    /// in flight, the generation still matches the waiter's snapshot, and (ACP) no steered
    /// prompt sits queued in the inbox. Returns `false` when the caller must keep waiting.
    pub(crate) fn try_close_steerable(
        &self,
        main_addr: &str,
        dispatch_id: &str,
        target: &TargetKey,
        seen_generation: u64,
        inbox_busy: bool,
    ) -> bool {
        let mut stages = lock_stages(self);
        let Some(stage) = stages.get_mut(main_addr).filter(|s| s.dispatch_id == dispatch_id && &s.target == target)
        else {
            return true; // Stage gone (reset/rebind/teardown): nothing left to close.
        };
        if !stage.steerable {
            return true;
        }
        if stage.steer.in_flight > 0 || stage.steer.generation != seen_generation || inbox_busy {
            return false;
        }
        stage.steerable = false;
        true
    }

    /// Unconditional flip used for force-closing abnormal wait exits (worker death / stall
    /// timeout) and tests. Normal closes go through `try_close_steerable`.
    pub(crate) fn stage_set_steerable(&self, main_addr: &str, dispatch_id: &str, target: &TargetKey, steerable: bool) {
        if let Some(stage) = stage_matches_mut(&mut lock_stages(self), main_addr, dispatch_id, target) {
            stage.steerable = steerable;
        }
    }

    /// Atomically validates the worker stage against the binding snapshot and reserves one
    /// in-flight steer slot under a single `stages` acquisition: admission can never slip past
    /// a concurrent close, and a close can never miss a reservation (review finding 1).
    pub(crate) fn try_begin_steer(
        &self,
        main_addr: &str,
        dispatch_id: Option<&str>,
        expect: &SteerAdmission,
    ) -> Result<SteerInFlightGuard<'_>, RpcError> {
        let mut stages = lock_stages(self);
        let stage_changed = |s: Option<&ActiveStage>| {
            s.is_none_or(|s| {
                s.dispatch_id != expect.dispatch_id || s.bound_ms != expect.bound_ms || Some(s.target) != expect.target
            })
        };
        if stage_changed(stages.get(main_addr)) {
            return Err(RpcError::invalid_params("worker dispatch changed, refresh before steering"));
        }
        let Some(stage) = stages.get_mut(main_addr) else {
            return Err(RpcError::invalid_params("worker dispatch changed, refresh before steering"));
        };
        if !stage.steerable {
            return Err(RpcError::invalid_params(
                "worker turn is not steerable right now (delivery in progress, worker idle, or dispatch changed); refresh before steering",
            ));
        }
        if let Some(id) = dispatch_id
            && stage.dispatch_id != id
        {
            return Err(RpcError::invalid_params("worker dispatch changed, refresh before steering"));
        }
        stage.steer.in_flight = stage.steer.in_flight.saturating_add(1);
        let dispatch_id = stage.dispatch_id.clone();
        let target = stage.target;
        Ok(SteerInFlightGuard { runtime: self, main_addr: main_addr.to_string(), dispatch_id, target, finished: false })
    }

    /// Steer snapshot ONLY for the exact `(main, dispatch, target)` stage: a reviewer waiting
    /// through the same call gets the default (quiet) view instead of the worker's (#7).
    pub(crate) fn steer_state(
        &self,
        main_addr: &str,
        dispatch_id: &str,
        target: &TargetKey,
    ) -> (usize, u64, Option<u64>) {
        lock_stages(self)
            .get(main_addr)
            .filter(|s| s.dispatch_id == dispatch_id && &s.target == target)
            .map_or((0, 0, None), |s| (s.steer.in_flight, s.steer.generation, s.steer.latest_turn))
    }

    /// Last internal `pair steer` interrupt marker for the exact stage, so an external interrupt
    /// during an unrelated dispatch (or on the reviewer) is never misclassified as our own.
    pub(crate) fn last_steer_interrupt_ms(
        &self,
        main_addr: &str,
        dispatch_id: &str,
        target: &TargetKey,
    ) -> Option<u64> {
        lock_stages(self)
            .get(main_addr)
            .filter(|s| s.dispatch_id == dispatch_id && &s.target == target)
            .and_then(|s| s.steer.last_interrupt_ms)
    }

    /// Stage/binding gate shared by live status hints. `inner` must NOT be held. Authoritative
    /// admission is `try_begin_steer`; this only decides whether the UI advertises `steer`.
    pub(crate) fn can_steer_worker(&self, main_addr: &str, dispatch_id: Option<&str>) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.state.bindings.get(main_addr).is_some_and(|b| self.stage_allows_steer(b, dispatch_id))
    }

    /// Binding + stage predicate: requires a live dispatch in `Dispatching` (no takeover) whose
    /// active worker stage is still inside a steerable worker turn. Caller holds `inner`.
    pub(super) fn stage_allows_steer(&self, b: &PairBinding, dispatch_id: Option<&str>) -> bool {
        self.worker_stage_matches(b, dispatch_id, false)
    }

    pub(super) fn worker_stage_matches(&self, b: &PairBinding, dispatch_id: Option<&str>, require_quiet: bool) -> bool {
        if b.status != PairStatus::Dispatching || b.takeover.is_some() {
            return false;
        }
        let stages = lock_stages(self);
        let Some(stage) = stages.get(&b.main_addr) else { return false };
        if !stage.steerable
            || (require_quiet && stage.steer.in_flight != 0)
            || stage.bound_ms != b.bound_ms
            || b.active_dispatch_id.as_deref() != Some(stage.dispatch_id.as_str())
            || b.sub_addr.as_deref().and_then(parse_sub_target) != Some(stage.target)
        {
            return false;
        }
        dispatch_id.is_none_or(|id| stage.dispatch_id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt() -> &'static PairRuntime {
        static RT: std::sync::OnceLock<&'static PairRuntime> = std::sync::OnceLock::new();
        RT.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("h2-pair-stage-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let paths = crate::paths::Paths {
                socket: dir.join("run/test.sock"),
                holder_socket: dir.join("run/holder.sock"),
                state: dir.join("state"),
                config: dir.join("config.toml"),
            };
            std::fs::create_dir_all(&paths.state).unwrap();
            Box::leak(Box::new(PairRuntime::open(&paths).expect("open runtime")))
        })
    }

    fn binding(main: &str, bound_ms: u64, active_id: Option<&str>, sub: Option<&str>) -> PairBinding {
        PairBinding {
            receipt_verifier: None,
            main_addr: main.into(),
            bound_ms,
            sub_addr: sub.map(str::to_string),
            active_dispatch_id: active_id.map(str::to_string),
            status: PairStatus::Dispatching,
            ..serde_json::from_value(serde_json::json!({
                "mainAddr": main, "cwd": "/repo", "spec": {"agent": "mock"}, "boundMs": 1, "updatedMs": 2
            }))
            .unwrap()
        }
    }

    fn admission(b: &PairBinding) -> SteerAdmission {
        SteerAdmission {
            bound_ms: b.bound_ms,
            dispatch_id: b.active_dispatch_id.clone().unwrap_or_default(),
            target: b.sub_addr.as_deref().and_then(parse_sub_target),
        }
    }

    #[test]
    fn stage_reset_clears_prior_turn_floor_and_rejects_stale_steer() {
        let rt = rt();
        let main = "a-reset";
        // Dispatch 1 raises the stage turn floor via a completed steer.
        rt.stage_open(main, 10, "dp_1", TargetKey::Agent(7));
        rt.stage_open_wait(main, "dp_1", &TargetKey::Agent(7));
        let g =
            rt.try_begin_steer(main, Some("dp_1"), &admission(&binding(main, 10, Some("dp_1"), Some("a7")))).unwrap();
        g.complete(9, Some(123), false);
        assert_eq!(rt.steer_state(main, "dp_1", &TargetKey::Agent(7)), (0, 1, Some(9)));

        // Reset/rebind clears: a new dispatch never inherits the old floor/generation (N3).
        rt.stage_clear(main);
        assert_eq!(rt.steer_state(main, "dp_1", &TargetKey::Agent(7)), (0, 0, None));
        assert_eq!(rt.last_steer_interrupt_ms(main, "dp_1", &TargetKey::Agent(7)), None);

        // A late-arriving guard from the old dispatch cannot pollute the new stage.
        let late = SteerInFlightGuard {
            runtime: rt,
            main_addr: main.into(),
            dispatch_id: "dp_1".into(),
            target: TargetKey::Agent(7),
            finished: false,
        };
        drop(late);
        rt.stage_open(main, 11, "dp_2", TargetKey::Agent(8));
        assert_eq!(rt.steer_state(main, "dp_2", &TargetKey::Agent(8)), (0, 0, None));
        rt.stage_clear(main);
    }

    #[test]
    fn steer_state_is_isolated_per_target_and_dispatch() {
        let rt = rt();
        let main = "a-iso";
        rt.stage_open(main, 10, "dp_1", TargetKey::Agent(7));
        rt.stage_open_wait(main, "dp_1", &TargetKey::Agent(7));
        let g =
            rt.try_begin_steer(main, Some("dp_1"), &admission(&binding(main, 10, Some("dp_1"), Some("a7")))).unwrap();
        g.complete(4, None, false);
        // A reviewer (different target) or another dispatch sees the quiet default view (#7).
        assert_eq!(rt.steer_state(main, "dp_1", &TargetKey::Agent(99)), (0, 0, None));
        assert_eq!(rt.steer_state(main, "dp_9", &TargetKey::Agent(7)), (0, 0, None));
        assert_eq!(rt.steer_state(main, "dp_1", &TargetKey::Agent(7)), (0, 1, Some(4)));
        // steerable flips never leak into a mismatched target.
        rt.stage_set_steerable(main, "dp_1", &TargetKey::Agent(99), false);
        assert!(rt.stages.lock().unwrap().get(main).unwrap().steerable);
        rt.stage_clear(main);
    }

    #[test]
    fn stage_allows_steer_requires_matching_steerable_stage() {
        let rt = rt();
        let main = "a-gate";
        let b = binding(main, 10, Some("dp_1"), Some("a7"));
        // No stage at all (post-review or after reset): rejected with or without id.
        assert!(!rt.stage_allows_steer(&b, None));
        assert!(!rt.stage_allows_steer(&b, Some("dp_1")));

        rt.stage_open(main, 10, "dp_1", TargetKey::Agent(7));
        // Stage exists but the worker turn already settled (pin/review): rejected (N2).
        assert!(!rt.stage_allows_steer(&b, None));
        rt.stage_open_wait(main, "dp_1", &TargetKey::Agent(7));
        assert!(rt.stage_allows_steer(&b, None));
        assert!(rt.stage_allows_steer(&b, Some("dp_1")));
        assert!(!rt.stage_allows_steer(&b, Some("dp_other")));

        // Stale binding (rebind bumped bound_ms, or worker swapped): rejected.
        assert!(!rt.stage_allows_steer(&binding(main, 11, Some("dp_1"), Some("a7")), None));
        assert!(!rt.stage_allows_steer(&binding(main, 10, Some("dp_1"), Some("a8")), None));
        assert!(!rt.stage_allows_steer(&binding(main, 10, None, Some("a7")), None));
        // Reviewing status: rejected.
        let mut rev = binding(main, 10, Some("dp_1"), Some("a7"));
        rev.status = PairStatus::Reviewing;
        assert!(!rt.stage_allows_steer(&rev, None));
        rt.stage_clear(main);
    }

    #[test]
    fn admission_is_atomic_against_close_and_inbox() {
        let rt = rt();
        let main = "a-atomic";
        let b = binding(main, 10, Some("dp_1"), Some("a7"));
        rt.stage_open(main, 10, "dp_1", TargetKey::Agent(7));

        // Opening the wait snapshots the generation atomically and adopts a stale turn floor.
        let (gen0, turn0) = rt.stage_open_wait(main, "dp_1", &TargetKey::Agent(7)).unwrap();
        assert_eq!((gen0, turn0), (0, None));

        // While a steer is in flight (slow pty_send), the close is refused — the waiter must
        // keep waiting, and the reservation blocks a second close attempt indefinitely (#1, #2).
        let guard = rt.try_begin_steer(main, Some("dp_1"), &admission(&b)).unwrap();
        assert!(!rt.try_close_steerable(main, "dp_1", &TargetKey::Agent(7), gen0, false));
        // A queued steered prompt (ACP inbox) also keeps the window open (#3).
        assert!(!rt.try_close_steerable(main, "dp_1", &TargetKey::Agent(7), gen0, true));
        // Admission still works while steerable (a back-to-back steer).
        let _guard2 = rt.try_begin_steer(main, None, &admission(&b)).unwrap();
        drop(guard);
        drop(_guard2);
        // After the guards drop, a generation advance also refuses the close until adopted.
        let g = rt.try_begin_steer(main, None, &admission(&b)).unwrap();
        g.complete(6, None, true);
        // A second ACP interrupt steer observing the same running turn bumps expected turn to 7.
        let g2 = rt.try_begin_steer(main, None, &admission(&b)).unwrap();
        g2.complete(6, None, true);
        assert!(!rt.try_close_steerable(main, "dp_1", &TargetKey::Agent(7), gen0, false));
        // Once the waiter adopts the new generation, the close flips steerable off and any
        // later admission is rejected.
        let (_, gen1, turn1) = rt.steer_state(main, "dp_1", &TargetKey::Agent(7));
        assert_eq!((gen1, turn1), (2, Some(7)));
        assert!(rt.try_close_steerable(main, "dp_1", &TargetKey::Agent(7), gen1, false));
        assert!(rt.try_begin_steer(main, None, &admission(&b)).is_err_and(|e| e.kind == "invalid_params"));
        rt.stage_clear(main);
    }
}
