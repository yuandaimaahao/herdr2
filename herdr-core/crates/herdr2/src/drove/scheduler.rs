//! DAG scheduler, foreachFrom expansion, and stall watchdog.

use super::notify::notify_coordinator;
use super::pool::dispatch_agent_task;
use super::protocol::when_matches;
use super::router::{candidate_pool_for_ai, route_task_with_preference};
use super::types::*;
use super::worktree_for_task;
use crate::runtime::Core;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

const WATCHDOG_INTERVAL: Duration = Duration::from_secs(2);

/// Event-driven scheduler loop waking on `Store::changed`, `DroveRuntime::scheduler_wake`, or 2s tick.
pub async fn run_scheduler_loop(core: Arc<Core>) {
    super::pool::reconcile_startup_workers(&core).await;
    // Read-only startup inventory after reconciliation: record unclaimed checkout directories
    // for operators; never delete or modify them. Runs off the async worker threads once.
    let scan = core.clone();
    let _ = tokio::task::spawn_blocking(move || super::retention::startup_inventory(&scan)).await;
    let collector = core.clone();
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(15));
        loop {
            tokio::select! {
                _ = collector.drove.http_stop.notified() => break,
                _ = timer.tick()=> {}
            }
            if collector.lock().stopping {
                break;
            }
            let c = collector.clone();
            let _ = tokio::task::spawn_blocking(move || super::retention::sweep(&c, None, false)).await;
        }
    });
    let mut tick = tokio::time::interval(WATCHDOG_INTERVAL);
    tick.tick().await;
    loop {
        tokio::select! {
            _ = core.drove.store.changed.notified() => {}
            _ = core.drove.scheduler_wake.notified() => {}
            _ = tick.tick() => {}
            _ = core.drove.http_stop.notified() => break,
        }
        if core.lock().stopping {
            break;
        }
        tick_once(&core).await;
    }
}

pub async fn tick_once(core: &Arc<Core>) {
    let runs = core.drove.store.list_runs();
    let cfg = core.drove.config_snapshot();
    let probed = core.drove.cached_probe();

    for run in runs {
        let has_open_workers = core
            .drove
            .store
            .list_workers(Some(&run.id))
            .iter()
            .any(|w| !matches!(w.state, WorkerState::Closed | WorkerState::Dead));
        if run.trashed_at.is_some()
            || run.status == RunStatus::Archived
            || run.pause_reason.as_deref() == Some("cancelled")
        {
            if has_open_workers {
                super::pool::stop_run_workers(core, &run.id).await;
            }
            continue;
        }
        if (has_open_workers || run.status == RunStatus::Active) && super::pool::is_coordinator_closed(core, &run) {
            super::pool::close_run_for_coordinator(core, &run).await;
            continue;
        }
        super::notify::retry_deferred(core, &run);
        if run.status != RunStatus::Active {
            if run.status == RunStatus::Paused {
                for w in core.drove.store.list_workers(Some(&run.id)) {
                    if w.state == WorkerState::Idle
                        && let Some(aid) = w.h2_agent.as_deref().and_then(crate::agents::parse_id)
                    {
                        core.park_acp_session(aid);
                    }
                }
            }
            continue;
        }
        let mut tasks = core.drove.store.list_tasks(&run.id);
        // 1. Expand any `foreachFrom` templates whose upstream dependency just succeeded.
        expand_foreach_from(core, &run, &tasks);
        tasks = core.drove.store.list_tasks(&run.id);

        // 2. Promote Pending tasks whose deps + triggerRule + when are satisfied.
        promote_pending_tasks(core, &tasks);
        tasks = core.drove.store.list_tasks(&run.id);

        // 3. Check wall-clock timeouts and silence / stall watchdog for Running tasks.
        check_running_timeouts_and_stalls(core, &run, &tasks).await;
        tasks = core.drove.store.list_tasks(&run.id);

        // 3b. Enforce Run token / cost budget before dispatching additional Ready tasks.
        if check_run_budget(core, &run).await {
            continue;
        }

        if run.goal.as_ref().is_some_and(|g| !g.recovery.is_empty())
            && tasks.iter().any(|t| t.status == TaskStatus::Failed)
        {
            match core.drove.store.drive_failure(&run, &cfg) {
                Ok(Some(id)) => {
                    core.drove.clear_task_cancel(&id);
                    core.drove.wake_scheduler();
                    continue;
                }
                Err(e) => eprintln!("drove recovery: {}", e.message),
                _ => {}
            }
        }

        if !tasks.is_empty() && tasks.iter().all(|t| is_terminal_status(t.status)) {
            super::coordinator::on_settled(core, &run, tasks);
            continue;
        }

        // 4. Recompute concurrency & dispatch Ready tasks (`exec` or `agent`).
        // Exclude workers parked in `drove worker ask` (waiting on human/coordinator reply) and
        // read-only adversarial reviewers so waiting questions never starve independent ready tasks.
        let workers = core.drove.store.list_workers(Some(&run.id));
        let busy_agents = workers
            .iter()
            .filter(|w| {
                w.state == WorkerState::Busy
                    && (w.read_only_dir.is_none()
                        || (run.exploration == Some(true) && w.role.as_deref() == Some("researcher")))
                    && !w.current_attempt_id.as_deref().is_some_and(|aid| core.drove.has_active_ask(aid))
            })
            .count() as u32;
        let running_execs =
            tasks.iter().filter(|t| t.status == TaskStatus::Running && t.kind.as_deref() == Some("exec")).count()
                as u32;
        let mut slots = run.max_concurrency.saturating_sub(busy_agents + running_execs);
        if slots == 0 {
            continue;
        }

        let ready_tasks: Vec<Task> = tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Ready && t.template != Some(true) && t.takeover.is_none())
            .cloned()
            .collect();
        let quotas = if !ready_tasks.is_empty() && cfg.magpie.enabled {
            core.drove.magpie.fetch_if_enabled(&cfg.magpie, false).await.0
        } else {
            None
        };

        // Scope one immutable baseline to this ready batch. A later DAG wave
        // sees newly accepted upstream changes, even when they remain unstaged.
        let batch = super::integrate::WorktreeBatch::default();
        for mut task in ready_tasks {
            if slots == 0 {
                break;
            }
            if !core.drove.try_reserve_task(&task.id) {
                continue;
            }
            slots -= 1;
            if let Err(e) = super::explore::validate_task(&run, &task, &cfg) {
                core.drove.release_task_reservation(&task.id);
                super::fail_or_retry_task(core, &run.id, &task.id, "", FailureKind::AgentError, &e.message, 0).await;
                continue;
            }

            if task.kind.as_deref() == Some("exec") || task_writes_workspace(&cfg, &task) {
                task.isolation = Isolation::Worktree;
                core.drove.store.change_task(
                    &task.id,
                    |t| t.status == TaskStatus::Ready && t.execution_version == task.execution_version,
                    |t| {
                        t.isolation = Isolation::Worktree;
                        t.effective_isolation = Some(Isolation::Worktree);
                        t.isolation_reason = Some("required for writable tasks".into());
                    },
                );
            }
            if task.kind.as_deref() == Some("exec") {
                let c = core.clone();
                let r = run.clone();
                let batch = batch.clone();
                tokio::spawn(async move {
                    super::exec::run_exec_task(c, r, task, batch).await;
                });
                continue;
            }

            // A worker holding a candidate must not be reset by another task.
            let reserved = core
                .drove
                .store
                .list_tasks(&run.id)
                .into_iter()
                .filter(|t| t.id != task.id && super::delivery::reserved(t))
                .filter_map(|t| t.delivery.map(|d| d.worktree))
                .collect::<HashSet<_>>();
            let current_workers: Vec<_> = core
                .drove
                .store
                .list_workers(Some(&run.id))
                .into_iter()
                .filter(|w| {
                    !w.worktree
                        .as_ref()
                        .is_some_and(|dir| reserved.contains(dir) || super::retention::pending_release_path(core, dir))
                })
                .collect();
            let ai_pref = if cfg.ai.enabled {
                if let Some((rname, pool)) =
                    candidate_pool_for_ai(&cfg, &task, &current_workers, &probed, quotas.as_deref())
                {
                    super::ai::pick_role_candidate(core, &run.id, &task, &rname, &pool).await
                } else {
                    None
                }
            } else {
                None
            };
            let mut decision = route_task_with_preference(
                &cfg,
                &task,
                &run.cwd,
                &current_workers,
                &probed,
                quotas.as_deref(),
                ai_pref.clone(),
            );
            if let Some(ref warm) = decision.warm_worker {
                let warm_live = super::pool::live_untrashed_agent_id(core, warm.h2_agent.as_deref()).is_some();
                if !warm_live {
                    let _ = core.drove.store.update_worker(&warm.id, |w| {
                        if !matches!(w.state, WorkerState::Closed | WorkerState::Dead) {
                            w.state = WorkerState::Dead;
                        }
                        w.current_attempt_id = None;
                        w.worktree = None;
                    });
                    if let Some(wt) = warm.worktree.as_deref().map(str::trim).filter(|s| !s.is_empty())
                        && !super::delivery::retained(core, &run, wt)
                    {
                        super::retention::retire(core, &run, wt);
                    }
                    decision.warm_worker = None;
                }
            }
            let reuse_wt = decision.warm_worker.as_ref().and_then(|w| w.worktree.clone());
            let effective_cwd = match worktree_for_task(core, &run, &task, reuse_wt.as_deref(), batch.clone()).await {
                Ok(prepared) => prepared,
                Err(err) => {
                    core.drove.release_task_reservation(&task.id);
                    super::fail_or_retry_task(
                        core,
                        &run.id,
                        &task.id,
                        "",
                        FailureKind::AgentError,
                        &format!("Worktree setup failed: {err}"),
                        0,
                    )
                    .await;
                    continue;
                }
            };
            if let Some(ref warm) = decision.warm_worker
                && warm.worktree.as_deref() != effective_cwd.1.as_deref()
            {
                // A failed refresh left an old checkout. Retire that exact worker so it
                // cannot be picked again for another task while its files are quarantined.
                if reuse_wt.is_some() && !super::delivery::reserved(&task) {
                    super::pool::stop_worker(core, &warm.id).await;
                }
                decision.warm_worker = None;
            }

            let retry_of = core
                .drove
                .store
                .list_attempts(None, Some(&task.id), None)
                .into_iter()
                .rev()
                .find(|a| a.kind.as_deref() != Some("review"))
                .map(|a| a.id);
            let hint = core.drove.take_task_hint(&task.id);

            let res = dispatch_agent_task(
                core,
                &run,
                &task,
                decision,
                effective_cwd.0,
                effective_cwd.1,
                effective_cwd.2,
                retry_of,
                hint,
            )
            .await;
            core.drove.release_task_reservation(&task.id);

            if let Err(err_msg) = res {
                super::fail_or_retry_task(
                    core,
                    &run.id,
                    &task.id,
                    "",
                    FailureKind::AgentError,
                    &err_msg,
                    super::MAX_AUTO_RETRIES,
                )
                .await;
            }
        }
    }
}

fn expand_foreach_from(core: &Arc<Core>, run: &Run, tasks: &[Task]) {
    for tpl in tasks {
        if tpl.template != Some(true)
            || !matches!(tpl.status, TaskStatus::Pending | TaskStatus::Ready)
            || tpl.expansion_state.as_deref() == Some("done")
        {
            continue;
        }
        let Some(ff) = &tpl.foreach_from else { continue };
        let Some(src) = tasks.iter().find(|t| t.key == ff.task || t.id == ff.task) else {
            continue;
        };
        let ready = readiness(tpl, tasks);
        if ready == TaskStatus::Pending || !is_terminal_status(src.status) {
            continue;
        }
        let arr = if ready == TaskStatus::Ready && src.status == TaskStatus::Succeeded {
            extract_foreach_array(src, ff.path.as_deref()).unwrap_or_default()
        } else {
            Vec::new()
        };
        if arr.is_empty() {
            let _ = core.drove.store.change_task(
                &tpl.id,
                |t| t == tpl,
                |t| {
                    t.expansion_state = Some("done".into());
                    t.status = TaskStatus::Skipped;
                },
            );
            continue;
        }
        // Expanded tasks embed {{item}} in the command, spec and file set.
        // A retry may reuse an ID only if it still describes the same input.
        if tasks.iter().filter(|t| t.expanded_from.as_ref() == Some(&tpl.id)).any(|child| {
            let index =
                child.key.rsplit_once('#').and_then(|(_, n)| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1));
            index.and_then(|i| arr.get(i)).is_none_or(|item| Some(item) != child.context.as_ref())
        }) {
            core.drove.store.change_task(&tpl.id, |t| t == tpl, |t| {
                t.status = TaskStatus::Failed;
                t.result = Some(TaskResult {
                    summary: "foreachFrom inputs changed after expansion. Restore the inputs or submit a new template with a different key.".into(),
                    ..Default::default()
                });
            });
            continue;
        }
        let existing: HashSet<String> = tasks.iter().map(|t| t.key.clone()).collect();
        let mut children = Vec::new();
        let mut strict_err: Option<String> = None;
        for (idx, item) in arr.into_iter().enumerate() {
            let child_key = format!("{}#{}", tpl.key, idx + 1);
            if existing.contains(&child_key) {
                continue;
            }
            let title = format!("{} [{}]", tpl.title, idx + 1);
            let item_str = match &item {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let spec: Spec = serde_json::to_value(&tpl.spec)
                .ok()
                .map(|mut v| {
                    super::routes::replace_item_in_value(&mut v, &item_str);
                    v
                })
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_else(|| {
                    let mut s = tpl.spec.clone();
                    s.target = s.target.replace("{{item}}", &item_str);
                    s.change = s.change.replace("{{item}}", &item_str);
                    s.acceptance = s.acceptance.replace("{{item}}", &item_str);
                    s
                });
            let exec: Option<ExecSpec> = tpl.exec.as_ref().and_then(|ex| {
                let mut v = serde_json::to_value(ex).ok()?;
                super::routes::replace_item_in_value(&mut v, &item_str);
                serde_json::from_value(v).ok()
            });
            let cache = tpl.cache.as_ref().and_then(|ca| {
                let mut v = serde_json::to_value(ca).ok()?;
                super::routes::replace_item_in_value(&mut v, &item_str);
                serde_json::from_value(v).ok()
            });
            let files: Vec<String> = tpl.files.iter().map(|f| f.replace("{{item}}", &item_str)).collect();
            // A strict template interpolates `{{item}}` into its files scope; a child
            // whose interpolated scope is unsafe, or that gains glob metacharacters from
            // the dynamic item, fails the whole template with no partial expansion.
            if tpl.strict_files == Some(true) {
                if let Err(msg) = super::roles::validate_strict_files_scope(&files) {
                    strict_err = Some(msg);
                    break;
                }
                for (raw, interp) in tpl.files.iter().zip(files.iter()) {
                    // The template's own globs are trusted; the dynamic item is not.
                    // Test the item directly so `pkg/{{item}}/**` still rejects an item
                    // carrying `*` or `?` even though the raw entry already has globs.
                    let interpolated = raw.contains("{{item}}") && (item_str.contains('*') || item_str.contains('?'));
                    if interpolated {
                        strict_err =
                            Some(format!("dynamic {{{{item}}}} injected glob metacharacters into entry {interp:?}"));
                        break;
                    }
                }
                if strict_err.is_some() {
                    break;
                }
            }

            children.push(super::store::Store::prepare_task(super::store::CreateTaskInput {
                run_id: run.id.clone(),
                key: child_key,
                title,
                phase: tpl.phase.clone(),
                spec,
                tags: tpl.tags.clone(),
                files,
                strict_files: tpl.strict_files,
                deps: vec![tpl.id.clone()],
                output_schema: tpl.output_schema.clone(),
                isolation: tpl.isolation,
                timeout_sec: tpl.timeout_sec,
                stall_warn_sec: tpl.stall_warn_sec,
                stall_kill_sec: tpl.stall_kill_sec,
                when: tpl.when.clone(),
                assign: tpl.assign.clone(),
                status: TaskStatus::Pending,
                result: None,
                kind: tpl.kind.clone(),
                trigger_rule: tpl.trigger_rule,
                context: Some(item),
                exec,
                foreach_from: None,
                template: None,
                expanded_from: Some(tpl.id.clone()),
                review: tpl.review.clone(),
                cache,
                cached_from: None,
                retry_on_worker_reported: tpl.retry_on_worker_reported,
                fork_from: tpl.fork_from.clone(),
                fork_mode: tpl.fork_mode.clone(),
                channels: tpl.channels.clone(),
                research_refs: tpl.research_refs.clone(),
            }));
        }
        if let Some(msg) = strict_err {
            // Mirror the changed-inputs failure: the template itself fails, nothing is
            // expanded, and the summary explains the unusable strict scope.
            core.drove.store.change_task(&tpl.id, |t| t == tpl, |t| {
                t.status = TaskStatus::Failed;
                t.result = Some(TaskResult {
                    summary: format!(
                        "strictFiles scope invalid after foreachFrom interpolation: {msg}. Fix the template files or item values."
                    ),
                    ..Default::default()
                });
            });
            continue;
        }
        if let Err(e) = core.drove.store.publish_plan(run, &mut children, super::plan::Submission::Expansion(tpl)) {
            eprintln!("drove: failed to expand {}: {}", tpl.key, e.message);
        }
    }
}

fn extract_foreach_array(task: &Task, path: Option<&str>) -> Option<Vec<Value>> {
    let data = task.result.as_ref()?.data.as_ref()?;
    let target = if let Some(p) = path.map(str::trim).filter(|s| !s.is_empty()) {
        let mut cur = data;
        for seg in p.strip_prefix("data.").unwrap_or(p).split('.').filter(|s| !s.is_empty()) {
            cur = cur.get(seg)?;
        }
        cur
    } else {
        data
    };
    target.as_array().cloned()
}

pub(super) fn promote_pending_tasks(core: &Arc<Core>, tasks: &[Task]) {
    promote_pending_tasks_in_store(&core.drove.store, tasks);
}

fn promote_pending_tasks_in_store(store: &super::store::Store, tasks: &[Task]) {
    let mut by_id = std::collections::HashMap::with_capacity(tasks.len() * 2);
    for t in tasks {
        by_id.entry(t.id.as_str()).or_insert(t);
        by_id.entry(t.key.as_str()).or_insert(t);
    }
    for task in tasks {
        if task.template == Some(true) || !matches!(task.status, TaskStatus::Pending | TaskStatus::Ready) {
            continue;
        }
        let status = readiness_with(task, tasks, |id| by_id.get(id).copied());
        if task.status != status {
            store.change_task(
                &task.id,
                |t| t.status == task.status && t.execution_version == task.execution_version,
                |t| t.status = status,
            );
        }
    }
}

/// Re-evaluate legacy Ready rows as well as newly submitted and retried work.
pub(super) fn readiness(task: &Task, tasks: &[Task]) -> TaskStatus {
    readiness_with(task, tasks, |id| tasks.iter().find(|t| t.id == id || t.key == id))
}
fn readiness_with<'a>(task: &Task, tasks: &'a [Task], find: impl Fn(&str) -> Option<&'a Task>) -> TaskStatus {
    let mut statuses = Vec::new();
    for dep in &task.deps {
        // A successful condition source alone cannot satisfy any_success.
        if task.implicit_deps.contains(dep) {
            continue;
        }
        if let Some(parent) = find(dep) {
            if parent.template == Some(true) && task.expanded_from.as_ref() != Some(&parent.id) {
                if !is_terminal_status(parent.status) {
                    return TaskStatus::Pending;
                }
                let before = statuses.len();
                statuses
                    .extend(tasks.iter().filter(|c| c.expanded_from.as_ref() == Some(&parent.id)).map(|t| t.status));
                if statuses.len() != before {
                    continue;
                }
            }
            statuses.push(parent.status);
        } else {
            let before = statuses.len();
            statuses.extend(
                tasks
                    .iter()
                    .filter(|c| c.key.strip_prefix(dep.as_str()).is_some_and(|tail| tail.starts_with('#')))
                    .map(|c| c.status),
            );
            if statuses.len() == before {
                return TaskStatus::Pending;
            }
        }
    }
    let any = task.trigger_rule == Some(TriggerRule::AnySuccess);
    if !any && statuses.iter().any(|s| matches!(s, TaskStatus::Skipped | TaskStatus::Failed | TaskStatus::Cancelled)) {
        return TaskStatus::Skipped;
    }
    if statuses.iter().any(|s| !is_terminal_status(*s)) {
        return TaskStatus::Pending;
    }
    if let Some(when) = &task.when
        && !find(&when.task).is_some_and(|t| is_terminal_status(t.status))
    {
        return TaskStatus::Pending;
    }
    if (any && !statuses.is_empty() && !statuses.contains(&TaskStatus::Succeeded))
        || !when_matches(task.when.as_ref(), tasks)
    {
        TaskStatus::Skipped
    } else {
        TaskStatus::Ready
    }
}

/// Sums total cumulative `(tokens, cost_usd)` across all attempts and control-plane AI calls of `run`.
pub fn compute_run_usage(store: &super::store::Store, run: &Run) -> (u64, f64) {
    let mut total_tokens = 0u64;
    let mut total_cost = 0.0f64;
    for att in store.list_attempts(Some(&run.id), None, None) {
        total_tokens = total_tokens.saturating_add(att.tokens.input + att.tokens.output + att.tokens.cache_read);
        if let Some(c) = att.cost.filter(|c| c.is_finite() && *c > 0.0) {
            total_cost += c;
        }
    }
    if let Some(ai) = &run.ai_usage {
        total_tokens = total_tokens.saturating_add(ai.input_tokens + ai.output_tokens + ai.cache_hit_tokens);
        if ai.cost.is_finite() && ai.cost > 0.0 {
            total_cost += ai.cost;
        }
    }
    (total_tokens, total_cost)
}

async fn check_run_budget(core: &Arc<Core>, run: &Run) -> bool {
    let Some(budget) = &run.budget else {
        return false;
    };
    let tok_cap = budget.tokens.filter(|&t| t > 0);
    let cost_cap = budget.cost.filter(|&c| c.is_finite() && c > 0.0);
    if tok_cap.is_none() && cost_cap.is_none() {
        return false;
    }

    let (used_tokens, used_cost) = compute_run_usage(&core.drove.store, run);
    let tok_exceeded = tok_cap.is_some_and(|cap| used_tokens >= cap);
    let cost_exceeded = cost_cap.is_some_and(|cap| used_cost >= cap);

    if (tok_exceeded || cost_exceeded) && !core.drove.is_budget_already_acked(&run.id, used_tokens, used_cost) {
        let reason_detail = match (tok_cap, cost_cap) {
            (Some(tc), _) if tok_exceeded => format!("tokens {used_tokens}/{tc}"),
            (_, Some(cc)) => format!("cost ${used_cost:.4}/${cc:.4}"),
            _ => format!("tokens={used_tokens}, cost=${used_cost:.4}"),
        };
        let subject = format!("Run budget exceeded ({reason_detail}) — scheduling paused");
        let body = format!(
            "Run `{}` reached its configured budget ({reason_detail}) and has been paused before dispatching new tasks.\n\
             Resume execution via `h2 drove resume {}` or raise `budget` via `PATCH /api/runs/{}`.",
            run.id, run.id, run.id
        );
        let msg = core.drove.store.post_message(super::store::PostMessageInput {
            run_id: run.id.clone(),
            kind: MessageType::Budget,
            from: "drove".into(),
            to: "coordinator".into(),
            thread_id: None,
            task_id: None,
            attempt_id: None,
            subject: subject.clone(),
            body: Some(body),
            options: Some(vec![
                "Raise budget and resume".into(),
                "Resume anyway".into(),
                "Cancel remaining tasks".into(),
            ]),
            recommend: Some(format!("Inspect usage or run `h2 drove resume {}`", run.id)),
            why: Some(format!("Configured Run budget exceeded ({reason_detail})")),
            raised_by: Some("scheduler".into()),
            raised_by_worker: None,
            tag: Some("budget_exceeded".into()),
            ai_draft: None,
            needs_action: true,
        });
        let _ = core.drove.store.update_run(&run.id, |r| {
            if r.status == RunStatus::Active {
                r.status = RunStatus::Paused;
                r.pause_reason = Some("budget_exceeded".into());
            }
        });
        core.drove.store.append_daemon_event(super::store::NewDaemonEvent {
            run_id: Some(run.id.clone()),
            task_id: None,
            attempt_id: None,
            worker_id: None,
            message_id: Some(msg.id.clone()),
            category: "schedule".into(),
            kind: "budget_exceeded".into(),
            status: "warn".into(),
            title: subject.clone(),
            detail: Some(reason_detail.clone()),
            duration_ms: None,
            tokens: None,
            cost: None,
        });
        notify_coordinator(
            core,
            run,
            "budget_exceeded",
            &subject,
            &format!(
                "[drove] [BUDGET EXCEEDED] Run `{}` paused ({reason_detail}). Resume: `h2 drove resume {}`",
                run.id, run.id
            ),
            None,
            None,
            None,
            Some(&msg.id),
        )
        .await;
        return true;
    }

    let tok_warn = tok_cap.is_some_and(|cap| used_tokens.saturating_mul(100) >= cap.saturating_mul(80));
    let cost_warn = cost_cap.is_some_and(|cap| used_cost >= cap * 0.80);
    if (tok_warn || cost_warn) && core.drove.mark_budget_warned(&run.id) {
        let detail = format!("tokens={used_tokens}, cost=${used_cost:.4}");
        let _ = core.drove.store.post_message(super::store::PostMessageInput {
            run_id: run.id.clone(),
            kind: MessageType::Budget,
            from: "drove".into(),
            to: "coordinator".into(),
            thread_id: None,
            task_id: None,
            attempt_id: None,
            subject: format!("Run `{}` reached 80% of budget ({detail})", run.id),
            body: None,
            options: None,
            recommend: None,
            why: Some("80% soft budget threshold".into()),
            raised_by: Some("scheduler".into()),
            raised_by_worker: None,
            tag: Some("budget_warn".into()),
            ai_draft: None,
            needs_action: false,
        });
        core.drove.store.append_daemon_event(super::store::NewDaemonEvent {
            run_id: Some(run.id.clone()),
            task_id: None,
            attempt_id: None,
            worker_id: None,
            message_id: None,
            category: "schedule".into(),
            kind: "budget_warn".into(),
            status: "warn".into(),
            title: format!("Run `{}` crossed 80% budget warning", run.id),
            detail: Some(detail),
            duration_ms: None,
            tokens: None,
            cost: None,
        });
    }
    false
}

async fn check_running_timeouts_and_stalls(core: &Arc<Core>, run: &Run, tasks: &[Task]) {
    let now_ms = super::now_ms_u64();
    for task in tasks {
        if task.status != TaskStatus::Running || task.template == Some(true) {
            continue;
        }
        let Some(att) =
            core.drove.store.list_attempts(None, Some(&task.id), None).into_iter().rev().find(|a| a.outcome.is_none())
        else {
            continue;
        };
        if att.worker_id == "exec" {
            continue;
        }
        let Some(worker) = core.drove.store.get_worker(&att.worker_id) else {
            continue;
        };
        if core.drove.has_active_ask(&att.id) {
            continue;
        }
        let in_completion_gate = core.drove.has_active_done(&att.id)
            || matches!(task.exec_phase, Some(TaskPhase::Verifying | TaskPhase::Review | TaskPhase::Integrating));

        // 1. Enforce wall-clock `task.timeout_sec` on agent tasks (when not inside synchronous completion gates,
        // which enforce their own bounded `verify` and `review` timeouts).
        if !in_completion_gate
            && let Some(timeout_sec) = task.timeout_sec
            && let Some(started_ms) = parse_iso_ms(&att.started_at)
        {
            let elapsed_sec = now_ms.saturating_sub(started_ms) / 1000;
            if elapsed_sec >= timeout_sec {
                // Settle attempt BEFORE `stop_worker` so `stop_worker` does not mark the task Cancelled.
                let _ = core.drove.store.update_attempt(&att.id, |a| {
                    a.outcome = Some(Outcome::Failed);
                    a.ended_at = Some(now_iso());
                    a.failure = Some(AttemptFailure {
                        kind: FailureKind::Timeout,
                        message: format!("Killed after {elapsed_sec}s wall-clock timeout (limit {timeout_sec}s)"),
                    });
                });
                super::pool::timeout_worker(
                    core,
                    &worker,
                    &att,
                    format!("Task wall-clock timeout {timeout_sec}s exceeded"),
                )
                .await;
                continue;
            }
        }

        // 2. Skip silence stall checks while `drove worker done` is actively running verify/review/merge gates.
        if in_completion_gate {
            continue;
        }

        let last_ms = parse_iso_ms(&worker.last_active_at).or_else(|| parse_iso_ms(&att.started_at)).unwrap_or(now_ms);
        let idle_sec = now_ms.saturating_sub(last_ms) / 1000;

        if let Some(kill_sec) = task.stall_kill_sec
            && idle_sec >= kill_sec
        {
            // Settle attempt BEFORE `stop_worker` so `stop_worker` does not mark the task Cancelled.
            let _ = core.drove.store.update_attempt(&att.id, |a| {
                a.outcome = Some(Outcome::Failed);
                a.ended_at = Some(now_iso());
                a.failure = Some(AttemptFailure {
                    kind: FailureKind::Timeout,
                    message: format!("Killed after {idle_sec}s inactivity"),
                });
            });
            super::pool::timeout_worker(core, &worker, &att, format!("Stall limit {kill_sec}s exceeded")).await;
            continue;
        }

        if let Some(warn_sec) = task.stall_warn_sec
            && idle_sec >= warn_sec
            && core.drove.mark_stall_warned(&att.id)
        {
            notify_coordinator(
                core,
                run,
                "stalled",
                &format!("Task `{}` quiet for {idle_sec}s", task.key),
                &format!("[drove] Task `{}` worker quiet for {idle_sec}s", task.key),
                Some(&task.id),
                Some(&att.id),
                Some(&worker.id),
                None,
            )
            .await;
        }
    }
}

pub fn is_terminal_status(s: TaskStatus) -> bool {
    matches!(s, TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Cancelled | TaskStatus::Skipped)
}

fn task_writes_workspace(cfg: &DroveConfig, task: &Task) -> bool {
    if task.kind.as_deref() == Some("exec") || task.template == Some(true) {
        return false;
    }
    let role_name = task
        .assign
        .as_ref()
        .and_then(|a| a.role.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("coder");
    let mode =
        super::config::resolve_role_config(cfg, role_name).and_then(|r| r.access).unwrap_or(RoleAccessMode::Writable);
    mode != RoleAccessMode::Readonly
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_writer_or_exec_always_requires_worktree() {
        let cfg = DroveConfig::default();
        for raw in [
            serde_json::json!({"kind":"exec"}),
            serde_json::json!({"role":"coder","isolation":"none"}),
            serde_json::json!({"role":"tester"}),
        ] {
            assert!(super::super::routes::tasks_need_worktree_preflight(&cfg, &[], &[raw], Some(1)));
        }
    }

    #[test]
    fn any_success_waits_for_all_dependencies_to_reach_terminal_state() {
        let dir = std::env::temp_dir().join(format!("herdr2-sched-any-{}", super::super::crypto::rand_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = crate::paths::Paths {
            state: dir.clone(),
            config: dir.join("config.toml"),
            socket: dir.join("core.sock"),
            holder_socket: dir.join("core.holder.sock"),
        };
        let dpaths = super::super::config::DrovePaths::from_paths(&paths);
        let store = super::super::store::Store::open(&dpaths).unwrap();
        let run = store.create_run(super::super::store::CreateRunInput {
            objective: "any_success gate".into(),
            cwd: dir.display().to_string(),
            host: "herdr2".into(),
            host_session: "t1".into(),
            agent: None,
            model: None,
            host_pid: None,
            session_bound: None,
            max_concurrency: 2,
            budget: None,
            verify: None,
            verify_policy: None,
            goal: None,
        });
        let mk_input = |key: &str, deps: Vec<String>, status: TaskStatus, rule: Option<TriggerRule>| {
            super::super::store::CreateTaskInput {
                run_id: run.id.clone(),
                key: key.into(),
                title: key.into(),
                phase: None,
                spec: Spec {
                    target: "x".into(),
                    change: "y".into(),
                    constraints: None,
                    ownership: None,
                    acceptance: "z".into(),
                    verify: None,
                    verify_mode: None,
                },
                tags: Vec::new(),
                files: Vec::new(),
                strict_files: None,
                deps,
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
                trigger_rule: rule,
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
                channels: Vec::new(),
                research_refs: Vec::new(),
            }
        };
        let d1 = store.create_task(mk_input("dep1", vec![], TaskStatus::Succeeded, None));
        let d2 = store.create_task(mk_input("dep2", vec![], TaskStatus::Running, None));
        let gate = store.create_task(mk_input(
            "final_gate",
            vec![d1.key, d2.key.clone()],
            TaskStatus::Pending,
            Some(TriggerRule::AnySuccess),
        ));

        // While dep2 is still Running, final_gate MUST stay Pending even though dep1 Succeeded.
        let snap1 = store.list_tasks(&run.id);
        promote_pending_tasks_in_store(&store, &snap1);
        assert_eq!(store.get_task(&gate.id).unwrap().status, TaskStatus::Pending);

        // Once dep2 reaches a terminal state (Failed), >=1 dep Succeeded -> promote to Ready.
        store.update_task(&d2.id, |t| t.status = TaskStatus::Failed);
        let snap2 = store.list_tasks(&run.id);
        promote_pending_tasks_in_store(&store, &snap2);
        assert_eq!(store.get_task(&gate.id).unwrap().status, TaskStatus::Ready);

        // If all deps are terminal with zero Succeeded, any_success task is Skipped.
        let gate2 = store.create_task(mk_input(
            "all_failed_gate",
            vec![d2.key],
            TaskStatus::Pending,
            Some(TriggerRule::AnySuccess),
        ));
        let snap3 = store.list_tasks(&run.id);
        promote_pending_tasks_in_store(&store, &snap3);
        assert_eq!(store.get_task(&gate2.id).unwrap().status, TaskStatus::Skipped);

        let _ = std::fs::remove_dir_all(dir);
    }
}
