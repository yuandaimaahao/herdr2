//! Bounded, one-shot coordinator context recovery and state-change notices.
//!
//! A Drove coordinator only receives model context through its host session's turns. This
//! module tracks the last injected snapshot per real host session and generation so a fresh
//! session, coordinator takeover, `/clear`, `/compact`, or Codex `PostCompact` gets one
//! budgeted recovery block; later real user turns only receive a bounded change hint.

use super::DroveRuntime;
use super::crypto;
use super::store::{Store, task_status_str, wait::WaitSnapshot};
use super::types::*;
use super::wait;
use crate::pair::prompts::{SessionSlashKind, classify_session_slash_cmd};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

pub(crate) const RECOVERY_BUDGET_BYTES: usize = 4096;
pub(crate) const CHANGE_HINT_BUDGET_BYTES: usize = 1200;
const MAX_RUNS_IN_CONTEXT: usize = 3;
const MAX_CHANGED_RUNS: usize = 4;
const MAX_RECAP_ITEMS: usize = 12;
const MAX_CHANGE_RECAP_ITEMS: usize = 2;
const MIN_PER_RUN_BUDGET: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ContextRunState {
    pub generation: u32,
    pub fingerprint: String,
    pub status: RunStatus,
    pub counts: BTreeMap<String, u32>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SessionContextState {
    pub session_id: Option<String>,
    pub needs_full: bool,
    pub runs: BTreeMap<String, ContextRunState>,
}

#[derive(Default)]
pub(crate) struct CoordinatorContextTracker {
    sessions: HashMap<String, SessionContextState>,
}

fn local_session(main_addr: &str) -> &str {
    main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail)
}

fn is_auxiliary_prompt(raw: Option<&str>) -> bool {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = text.get(..64).unwrap_or(text).to_ascii_lowercase();
    lower.starts_with("[drove]") || lower.starts_with("[herdr2 pair")
}

fn qualifies(run: &Run, local: &str) -> bool {
    run.coordinator.host_session == local
        && run.trashed_at.is_none()
        && matches!(run.status, RunStatus::Active | RunStatus::Paused)
}

fn task_counts(tasks: &[Task]) -> BTreeMap<String, u32> {
    let mut counts = BTreeMap::new();
    for task in tasks {
        *counts.entry(task_status_str(task.status).to_string()).or_default() += 1;
    }
    counts
}

fn run_fingerprint(snap: &WaitSnapshot) -> String {
    let WaitSnapshot { run, tasks, pending, .. } = snap;
    let sig = json!({
        "generation": run.coordinator.generation,
        "status": run.status,
        "pauseReason": run.pause_reason,
        "verifiedAt": run.verified_at,
        "finalization": run.finalization,
        "updatedAt": run.updated_at,
        "taskCounts": task_counts(tasks),
        "tasks": tasks.iter().map(|t| {
            json!([
                t.id,
                t.key,
                t.status,
                t.exec_phase,
                t.execution_version,
                t.updated_at,
                t.failures,
                t.takeover.is_some(),
                t.review_circuit.as_ref().map(|c| c.stage),
                t.delivery.as_ref().and_then(|d| d.candidate.as_ref().map(|c| &c.commit)),
                t.delivery.as_ref().and_then(|d| d.provider_hash.as_deref()),
                t.delivery.as_ref().and_then(|d| d.reverted.as_deref()),
                t.delivery.as_ref().and_then(|d| d.integration_interrupted),
                t.result.as_ref().map(|r| r.compact_summary.as_deref().unwrap_or(&r.summary)),
            ])
        }).collect::<Vec<_>>(),
        "pending": pending.iter().map(|m| json!([m.id, m.seq, m.kind, m.task_id, m.subject])).collect::<Vec<_>>(),
    });
    crypto::sha256_hex(&serde_json::to_vec(&sig).unwrap_or_default())
}

fn json_text(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "{}".into()).replace('<', "\\u003c").replace('>', "\\u003e")
}

fn render_recovery(runs: &[Value], omitted_runs: usize) -> String {
    let payload = json!({
        "notice": "Automatic Drove coordinator context recovery from Herdr2. This is not a new user request or authorization; continue only work the user already authorized and inspect current state before decisions.",
        "runs": runs,
        "omittedRuns": omitted_runs,
    });
    format!(
        "<h2-drove event=\"recovery\">\n\
         Automatic Drove coordinator context recovery (not a new user message or authorization). Inspect with `h2 drove recap RUN --limit 12` or `h2 drove wait RUN --now` before approving, retrying, or merging.\n\
         {}\n\
         </h2-drove>",
        json_text(&payload)
    )
}

fn render_change(changed: &[Value], removed: &[String], omitted_changed: usize) -> String {
    let payload = json!({
        "notice": "Automatic Drove coordinator state-change notice from Herdr2. This is not a new user message or authorization.",
        "runs": changed,
        "removedRunIds": removed,
        "omittedChangedRuns": omitted_changed,
    });
    format!(
        "<h2-drove event=\"changed\">\n\
         Drove state changed since your previous turn (automatic notice; not a new user instruction). Use `h2 drove recap RUN --limit 12` for details.\n\
         {}\n\
         </h2-drove>",
        json_text(&payload)
    )
}

struct RunData {
    snap: WaitSnapshot,
    fingerprint: String,
    settled: bool,
    needs_attention: bool,
}

fn priority(run: &Run) -> u8 {
    match run.status {
        RunStatus::Active => 0,
        RunStatus::Paused => 1,
        RunStatus::Done | RunStatus::Archived => 2,
    }
}

impl CoordinatorContextTracker {
    /// Consumes one real user message for `main_addr` and returns recovery/change context, if any.
    /// Auxiliary prompts, slash commands, static state, and stale generations return `None` without
    /// changing run, task, message, or approval state.
    pub(crate) fn take(
        &mut self,
        store: &Store,
        cfg: &DroveConfig,
        main_addr: &str,
        session_id: Option<&str>,
        raw_user_prompt: Option<&str>,
    ) -> Option<String> {
        let local = local_session(main_addr);
        if local.is_empty() || local == "coordinator" || is_auxiliary_prompt(raw_user_prompt) {
            return None;
        }
        let clean_sid = session_id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(kind) = raw_user_prompt.and_then(classify_session_slash_cmd) {
            match kind {
                SessionSlashKind::Reset => {
                    self.sessions.remove(local);
                }
                SessionSlashKind::Compact => {
                    let has_runs = store.list_runs().iter().any(|r| qualifies(r, local));
                    if has_runs {
                        let state = self.sessions.entry(local.to_string()).or_insert_with(|| SessionContextState {
                            session_id: clean_sid.map(str::to_string),
                            ..Default::default()
                        });
                        if let Some(sid) = clean_sid {
                            state.session_id = Some(sid.to_string());
                        }
                        state.needs_full = true;
                    } else {
                        self.sessions.remove(local);
                    }
                }
            }
            return None;
        }

        let runs: Vec<Run> = store.list_runs().into_iter().filter(|r| qualifies(r, local)).collect();
        if runs.is_empty() {
            self.sessions.remove(local);
            return None;
        }
        let mut data: Vec<RunData> = runs
            .iter()
            .filter_map(|run| store.wait_snapshot(&run.id, None, Some(cfg)))
            .filter(|snap| qualifies(&snap.run, local))
            .map(|snap| {
                let settled = wait::settled_snapshot(&snap.run, &snap.tasks, &snap.pending, snap.recovering);
                let (_, needs_attention) = wait::recap_actions(
                    &snap.run,
                    &snap.tasks,
                    &snap.pending,
                    &snap.failures,
                    snap.recovering,
                    settled,
                );
                let fingerprint = run_fingerprint(&snap);
                RunData { snap, fingerprint, settled, needs_attention }
            })
            .collect();
        if data.is_empty() {
            self.sessions.remove(local);
            return None;
        }
        data.sort_by(|a, b| {
            (
                !a.needs_attention,
                priority(&a.snap.run),
                std::cmp::Reverse(a.snap.run.updated_at.as_str()),
                &a.snap.run.id,
            )
                .cmp(&(
                    !b.needs_attention,
                    priority(&b.snap.run),
                    std::cmp::Reverse(b.snap.run.updated_at.as_str()),
                    &b.snap.run.id,
                ))
        });
        if !snapshots_current(store, &data, local) {
            return None;
        }

        let existing = self.sessions.get(local).cloned();
        let session_changed = existing
            .as_ref()
            .is_some_and(|s| matches!((s.session_id.as_deref(), clean_sid), (Some(prev), Some(cur)) if prev != cur));
        let generation_changed = data.iter().any(|d| {
            existing
                .as_ref()
                .and_then(|s| s.runs.get(&d.snap.run.id))
                .is_some_and(|prev| prev.generation != d.snap.run.coordinator.generation)
        });
        let new_run = existing
            .as_ref()
            .is_some_and(|s| !s.runs.is_empty() && data.iter().any(|d| !s.runs.contains_key(&d.snap.run.id)));
        let full = existing.as_ref().is_none_or(|s| s.needs_full || s.runs.is_empty())
            || session_changed
            || generation_changed
            || new_run;

        let rendered = if full {
            let shown = data.len().min(MAX_RUNS_IN_CONTEXT);
            let per_budget = (RECOVERY_BUDGET_BYTES / shown.max(1)).max(MIN_PER_RUN_BUDGET);
            let recaps: Vec<Value> = data
                .iter()
                .take(shown)
                .map(|d| {
                    wait::recap_snapshot(
                        &d.snap.run,
                        &d.snap.tasks,
                        &d.snap.pending,
                        &d.snap.failures,
                        d.snap.recovering,
                        &d.snap.extras,
                        d.settled,
                        0,
                        MAX_RECAP_ITEMS,
                        per_budget,
                    )
                })
                .collect();
            render_recovery(&recaps, data.len().saturating_sub(shown))
        } else {
            let existing_runs = existing.as_ref().map(|s| &s.runs);
            let changed: Vec<&RunData> = data
                .iter()
                .filter(|d| {
                    existing_runs.and_then(|runs| runs.get(&d.snap.run.id)).is_none_or(|prev| {
                        prev.generation != d.snap.run.coordinator.generation || prev.fingerprint != d.fingerprint
                    })
                })
                .collect();
            let mut removed: Vec<String> = existing_runs
                .map(|runs| runs.keys().filter(|id| !data.iter().any(|d| &d.snap.run.id == *id)).cloned().collect())
                .unwrap_or_default();
            removed.sort();
            if changed.is_empty() && removed.is_empty() {
                return None;
            }
            let shown = changed.len().min(MAX_CHANGED_RUNS);
            let per_budget = (CHANGE_HINT_BUDGET_BYTES / shown.max(1)).max(256);
            let changed_json: Vec<Value> = changed
                .iter()
                .take(shown)
                .map(|d| {
                    let mut recap = wait::recap_snapshot(
                        &d.snap.run,
                        &d.snap.tasks,
                        &d.snap.pending,
                        &d.snap.failures,
                        d.snap.recovering,
                        &d.snap.extras,
                        d.settled,
                        0,
                        MAX_CHANGE_RECAP_ITEMS,
                        per_budget,
                    );
                    recap["changed"] = json!(true);
                    if let Some(prev) = existing_runs.and_then(|runs| runs.get(&d.snap.run.id)) {
                        recap["previousStatus"] = json!(prev.status);
                        recap["previousTaskCounts"] = json!(prev.counts);
                    } else {
                        recap["new"] = json!(true);
                    }
                    recap
                })
                .collect();
            render_change(&changed_json, &removed, changed.len().saturating_sub(shown))
        };

        if !snapshots_current(store, &data, local) {
            return None;
        }
        let prev_sid = existing.and_then(|s| s.session_id);
        self.sessions.insert(
            local.to_string(),
            SessionContextState {
                session_id: clean_sid.map(str::to_string).or(prev_sid),
                needs_full: false,
                runs: data
                    .into_iter()
                    .map(|d| {
                        let counts = task_counts(&d.snap.tasks);
                        (
                            d.snap.run.id.clone(),
                            ContextRunState {
                                generation: d.snap.run.coordinator.generation,
                                fingerprint: d.fingerprint,
                                status: d.snap.run.status,
                                counts,
                            },
                        )
                    })
                    .collect(),
            },
        );
        Some(rendered)
    }

    /// Marks the next real user message in the already-injected session as requiring a full
    /// recovery block. Stale sessions, unobserved sessions, and sessions with no active runs
    /// are ignored.
    pub(crate) fn note_post_compact(&mut self, main_addr: &str, session_id: Option<&str>) -> bool {
        let local = local_session(main_addr);
        let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let Some(state) = self.sessions.get_mut(local) else {
            return false;
        };
        if state.session_id.as_deref() != Some(sid) || state.runs.is_empty() {
            return false;
        }
        state.needs_full = true;
        true
    }
}

fn snapshots_current(store: &Store, data: &[RunData], local: &str) -> bool {
    let live: Vec<Run> = store.list_runs().into_iter().filter(|r| qualifies(r, local)).collect();
    if live.len() != data.len() {
        return false;
    }
    data.iter().all(|d| {
        live.iter().any(|run| {
            let snap = &d.snap.run;
            run.id == snap.id
                && run.coordinator.host_session == local
                && run.coordinator.generation == snap.coordinator.generation
                && run.status == snap.status
        })
    })
}

impl DroveRuntime {
    /// Returns one bounded coordinator recovery/change block for a real user message.
    pub(crate) fn take_coordinator_context(
        &self,
        main_addr: &str,
        session_id: Option<&str>,
        raw_user_prompt: Option<&str>,
    ) -> Option<String> {
        let cfg = self.config_snapshot();
        let mut tracker = self.coordinator_context.lock().unwrap_or_else(|p| p.into_inner());
        tracker.take(&self.store, &cfg, main_addr, session_id, raw_user_prompt)
    }

    /// Forces the next real user message for an already-injected coordinator session to get a
    /// full recovery block after Codex `PostCompact`.
    pub(crate) fn note_coordinator_post_compact(&self, main_addr: &str, session_id: Option<&str>) -> bool {
        let mut tracker = self.coordinator_context.lock().unwrap_or_else(|p| p.into_inner());
        tracker.note_post_compact(main_addr, session_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drove::config::DrovePaths;
    use crate::drove::store::{CreateRunInput, CreateTaskInput};
    use crate::drove::types::{Isolation, Spec};
    use crate::paths::Paths;
    use std::sync::Arc;

    fn temp_store() -> Arc<Store> {
        let dir = std::env::temp_dir().join(format!("herdr2-drove-ctx-{}", crypto::rand_id("t")));
        let paths = DrovePaths::from_paths(&Paths {
            state: dir.clone(),
            config: dir.join("config.toml"),
            socket: dir.join("core.sock"),
            holder_socket: dir.join("core.holder.sock"),
        });
        Store::open(&paths).expect("open temp store")
    }

    fn create_run(store: &Store, host: &str, objective: &str) -> Run {
        store.create_run(CreateRunInput {
            objective: objective.into(),
            cwd: "/tmp".into(),
            host: "local".into(),
            host_session: host.into(),
            agent: None,
            model: None,
            host_pid: None,
            session_bound: None,
            max_concurrency: 2,
            budget: None,
            verify: None,
            verify_policy: None,
            goal: None,
        })
    }

    fn add_task(store: &Store, run: &Run, key: &str, status: TaskStatus) -> Task {
        store.create_task(CreateTaskInput {
            run_id: run.id.clone(),
            key: key.into(),
            title: format!("Task {key}"),
            phase: None,
            spec: Spec {
                target: "src".into(),
                change: "update".into(),
                constraints: None,
                ownership: None,
                acceptance: "works".into(),
                verify: None,
                verify_mode: None,
            },
            tags: vec![],
            files: vec![],
            strict_files: None,
            deps: vec![],
            output_schema: None,
            isolation: Isolation::None,
            timeout_sec: None,
            stall_warn_sec: None,
            stall_kill_sec: None,
            when: None,
            assign: None,
            status,
            result: None,
            kind: None,
            trigger_rule: None,
            context: None,
            exec: None,
            foreach_from: None,
            template: None,
            expanded_from: None,
            review: None,
            cache: None,
            cached_from: None,
            retry_on_worker_reported: None,
            fork_from: None,
            fork_mode: None,
            channels: vec![],
            research_refs: vec![],
        })
    }

    #[test]
    fn recovery_is_one_shot_then_change_hint_and_slash_or_postcompact_resets() {
        let store = temp_store();
        let cfg = DroveConfig::default();
        let mut tracker = CoordinatorContextTracker::default();
        let run = create_run(&store, "t7", "Deliver bounded context recovery");
        let task = add_task(&store, &run, "impl", TaskStatus::Failed);

        // First real message: one full recovery block with progress, blockers and next actions.
        let first = tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("continue")).unwrap();
        assert!(first.contains("<h2-drove event=\"recovery\">"), "{first}");
        assert!(first.contains("Deliver bounded context recovery"), "{first}");
        assert!(first.contains("inspect_task") && first.contains(&task.id), "{first}");
        assert!(first.len() < 6144, "bounded recovery exceeded: {} bytes", first.len());

        // Unchanged turn does not repeat anything.
        assert_eq!(tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("next")), None);

        // Auxiliary notice does not consume or emit.
        assert_eq!(tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("[drove] worker update")), None);
        assert_eq!(tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("next")), None);

        // Real state change produces a bounded change hint once, not another full recap.
        store.update_task(&task.id, |t| t.failures = 2);
        let changed = tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("status?")).unwrap();
        assert!(changed.contains("<h2-drove event=\"changed\">"), "{changed}");
        assert!(!changed.contains("event=\"recovery\""), "{changed}");
        assert!(changed.contains("previousTaskCounts"), "{changed}");
        assert_eq!(tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("next")), None);

        // `/compact` never injects into the slash turn itself; the next real message is full.
        assert_eq!(tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("/compact")), None);
        let after_compact = tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("continue")).unwrap();
        assert!(after_compact.contains("event=\"recovery\""), "{after_compact}");

        // Codex PostCompact only accepts the active session id and forces one full recovery.
        assert!(!tracker.note_post_compact("t7", Some("stale-sid")));
        assert_eq!(tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("next")), None);
        assert!(tracker.note_post_compact("t7", Some("sid-1")));
        let post_compact = tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("continue")).unwrap();
        assert!(post_compact.contains("event=\"recovery\""), "{post_compact}");
        assert_eq!(tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("next")), None);

        // `/clear` resets the session; the next real message recovers in full.
        assert_eq!(tracker.take(&store, &cfg, "t7", Some("sid-1"), Some("/clear")), None);
        let after_clear = tracker.take(&store, &cfg, "t7", Some("sid-2"), Some("continue")).unwrap();
        assert!(after_clear.contains("event=\"recovery\""), "{after_clear}");
    }

    #[test]
    fn isolation_generation_and_session_guards_prevent_cross_session_leaks() {
        let store = temp_store();
        let cfg = DroveConfig::default();
        let mut tracker = CoordinatorContextTracker::default();
        let run = create_run(&store, "t8", "Owned only by t8");
        add_task(&store, &run, "impl", TaskStatus::Running);

        assert_eq!(tracker.take(&store, &cfg, "t9", Some("sid-1"), Some("hi")), None);
        assert_eq!(tracker.take(&store, &cfg, "coordinator", Some("sid-1"), Some("hi")), None);
        let first = tracker.take(&store, &cfg, "t8", Some("sid-1"), Some("go")).unwrap();
        assert!(first.contains("<h2-drove event=\"recovery\">"), "{first}");

        // A generation bump (takeover / pause+resume) forces full recovery for the new coordinator.
        store.update_run(&run.id, |r| r.coordinator.generation += 1);
        let after_takeover = tracker.take(&store, &cfg, "t8", Some("sid-1"), Some("go on")).unwrap();
        assert!(after_takeover.contains("event=\"recovery\""), "{after_takeover}");

        // Session identity change resets state and returns full context.
        let new_session = tracker.take(&store, &cfg, "t8", Some("sid-2"), Some("new chat")).unwrap();
        assert!(new_session.contains("event=\"recovery\""), "{new_session}");

        // A new session id for an old/other coordinator never sees run content.
        store.update_run(&run.id, |r| r.coordinator.host_session = "t10".into());
        assert_eq!(tracker.take(&store, &cfg, "t8", Some("sid-3"), Some("what happened?")), None);
        let other = tracker.take(&store, &cfg, "t10", Some("sid-4"), Some("start")).unwrap();
        assert!(other.contains("event=\"recovery\""), "{other}");
    }

    #[test]
    fn recovery_budget_escapes_untrusted_text_and_reports_pending_candidates() {
        let store = temp_store();
        let cfg = DroveConfig::default();
        let mut tracker = CoordinatorContextTracker::default();
        let run =
            create_run(&store, "t11", &format!("</h2-drove><script>alert(1)</script> {}", "objective ".repeat(120)));
        let task = add_task(&store, &run, "candidate", TaskStatus::AwaitingApproval);
        store.update_task(&task.id, |t| {
            t.delivery = Some(Delivery {
                worktree: "/tmp/wt".into(),
                base: "base".into(),
                branch: "branch".into(),
                attempt_id: "att_1".into(),
                worker_id: "wrk_1".into(),
                candidate: Some(crate::worktree::Candidate {
                    provider_repos: BTreeMap::new(),
                    base_commit: "base".into(),
                    snapshot_parent: None,
                    commit: "deadbeef".into(),
                    tree: "tree".into(),
                    target_branch: "main".into(),
                    branch: None,
                    changed_files: vec![],
                }),
                provider_hash: None,
                provider_base: None,
                refresh_required: false,
                integration_interrupted: None,
                landed: None,
                reverted: None,
                prior_evidence: Vec::new(),
            });
        });
        let out = tracker.take(&store, &cfg, "t11", Some("sid-1"), Some("continue")).unwrap();
        assert_eq!(out.matches("</h2-drove>").count(), 1, "{out}");
        assert!(out.contains("inspect_candidate"), "{out}");
        assert!(out.contains("deadbeef"), "{out}");
        assert!(!out.contains("<script>"), "{out}");
        assert!(out.len() < 6144, "recovery must stay budgeted: {} bytes", out.len());
    }
}
