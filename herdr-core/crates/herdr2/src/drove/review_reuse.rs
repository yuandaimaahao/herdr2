//! Prefer the last reviewer for this task, subject to the same health checks as fallback reviewers.
use super::types::*;

pub(super) fn select_warm_reviewer<'a>(
    workers: &'a [Worker],
    preferred_id: Option<&str>,
    rev_agent: &str,
    h2_agent_live: impl Fn(&Worker) -> bool,
) -> Option<&'a Worker> {
    let eligible = |w: &Worker| {
        w.state == WorkerState::Idle
            && w.role.as_deref() == Some("reviewer")
            && w.read_only_dir.is_some()
            && w.agent == rev_agent
            && w.h2_agent.is_some()
            && !super::router::is_worker_context_bloated(w)
            && h2_agent_live(w)
    };
    workers.iter().filter(|w| eligible(w)).min_by_key(|w| Some(w.id.as_str()) != preferred_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review_worker(id: &str, agent: &str, state: WorkerState, context: WorkerContext, h2_agent: &str) -> Worker {
        Worker {
            id: id.into(),
            run_id: "run_1".into(),
            agent: agent.into(),
            model: None,
            context_window: None,
            effort: None,
            fast: None,
            session_key: format!("run_1:{id}"),
            h2_agent: Some(h2_agent.into()),
            cwd: "/work/repo".into(),
            worktree: None,
            state,
            current_attempt_id: None,
            pid: None,
            fingerprint: Fingerprint::default(),
            context,
            totals: WorkerTotals::default(),
            created_at: "2026-01-01T00:00:00Z".into(),
            last_active_at: "2026-01-01T00:00:00Z".into(),
            role: Some("reviewer".into()),
            forked_from: None,
            protocol_gen: Some(1),
            read_only_dir: Some("/work/repo".into()),
        }
    }

    #[test]
    fn warm_reviewer_selection_reuses_previous_when_healthy_and_guards_fallback() {
        // Live ACP process unless the worker sits on the simulated dead agent `a_dead`.
        let live = |w: &Worker| w.h2_agent.as_deref() != Some("a_dead");
        let fresh_ctx = || WorkerContext { used: 0, size: 0 };
        // 70% of a 100k context window: over the router's 65% warm-reuse ceiling.
        let bloated_ctx = || WorkerContext { used: 70_000, size: 100_000 };

        // Healthy previous reviewer wins over another healthy idle reviewer.
        let prev = review_worker("wrk_prev", "codex", WorkerState::Idle, fresh_ctx(), "a1");
        let other = review_worker("wrk_other", "codex", WorkerState::Idle, fresh_ctx(), "a2");
        let pool = [other.clone(), prev];
        let pick = select_warm_reviewer(&pool, Some("wrk_prev"), "codex", live).unwrap();
        assert_eq!(pick.id, "wrk_prev");

        // Bloated previous reviewer is skipped; the fallback pick passes the SAME ceiling guard.
        let bloated = review_worker("wrk_prev", "codex", WorkerState::Idle, bloated_ctx(), "a1");
        let pool = [bloated, other.clone()];
        let pick = select_warm_reviewer(&pool, Some("wrk_prev"), "codex", live).unwrap();
        assert_eq!(pick.id, "wrk_other", "bloated warm reviewer must retire, not reuse");

        // Dead ACP process (crashed reviewer) is skipped even as the preferred pick.
        let dead_proc = review_worker("wrk_prev", "codex", WorkerState::Idle, fresh_ctx(), "a_dead");
        let pool = [dead_proc, other.clone()];
        let pick = select_warm_reviewer(&pool, Some("wrk_prev"), "codex", live).unwrap();
        assert_eq!(pick.id, "wrk_other");

        // Trashed/stopped (Closed) or Busy reviewers are never eligible — no fallback remains.
        let trashed = review_worker("wrk_prev", "codex", WorkerState::Closed, fresh_ctx(), "a1");
        let pool = [trashed];
        assert!(select_warm_reviewer(&pool, Some("wrk_prev"), "codex", live).is_none());
        let busy = review_worker("wrk_prev", "codex", WorkerState::Busy, fresh_ctx(), "a1");
        let pool = [busy];
        assert!(select_warm_reviewer(&pool, Some("wrk_prev"), "codex", live).is_none());

        // Agent mismatch with the candidate chain entry disqualifies the previous reviewer.
        let wrong_agent = review_worker("wrk_prev", "claude", WorkerState::Idle, fresh_ctx(), "a1");
        let pool = [wrong_agent, other.clone()];
        let pick = select_warm_reviewer(&pool, Some("wrk_prev"), "codex", live).unwrap();
        assert_eq!(pick.id, "wrk_other");

        // No preferred id: the first healthy idle reviewer serves as the fallback.
        let pool = [other];
        let pick = select_warm_reviewer(&pool, None, "codex", live).unwrap();
        assert_eq!(pick.id, "wrk_other");

        // Every reviewer unhealthy → none reused (caller respawns a fresh session).
        let bloated_other = review_worker("wrk_other", "codex", WorkerState::Idle, bloated_ctx(), "a2");
        let pool = [review_worker("wrk_prev", "codex", WorkerState::Idle, bloated_ctx(), "a1"), bloated_other];
        assert!(select_warm_reviewer(&pool, Some("wrk_prev"), "codex", live).is_none());
    }
}
