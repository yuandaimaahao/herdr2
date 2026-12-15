//! Failure snapshots are private to an attempt. A fresh task never inherits one.
use super::{delivery, integrate, notify::notify_coordinator, types::*};
use crate::runtime::Core;
use std::path::Path;
use std::sync::Arc;

pub(super) fn with_workspace(prompt: String, notice: &str) -> String {
    if notice.is_empty() { prompt } else { format!("{prompt}\n\n[Workspace] {notice}") }
}

/// Must run before the task becomes Ready or its old checkout is released.
pub(super) async fn checkpoint(
    core: &Arc<Core>,
    run_id: &str,
    task_id: &str,
    attempt_id: &str,
) -> Result<Option<String>, String> {
    let store = &core.drove.store;
    let Some(d) = store
        .get_task(task_id)
        .filter(|t| t.run_id == run_id)
        .and_then(|t| t.delivery)
        .filter(|d| d.attempt_id == attempt_id && !d.base.is_empty() && d.landed.is_none())
    else {
        return Ok(None);
    };
    let Some(run) = store.get_run(run_id) else { return Ok(None) };
    let outcome = tokio::task::spawn_blocking(move || {
        crate::worktree::save_verified(Path::new(&run.cwd), Path::new(&d.worktree), &d.base, &d.attempt_id, None)
    })
    .await
    .map_err(|e| e.to_string())?;
    // A repeated checkpoint can allocate a suffixed immutable ref. Always record the exact
    // reference returned by this save; never reconstruct one from the attempt ID on retry,
    // and never erase a prior real reference on a transient failure.
    let saved: Result<Option<String>, String> = match &outcome {
        crate::worktree::RecoveryOutcome::Clean { .. } => store
            .record_checkpoint(attempt_id, None)
            .map(|()| None)
            .map_err(|e| format!("clean checkpoint could not clear its mapping: {e}")),
        crate::worktree::RecoveryOutcome::Complete { reference, .. } => {
            store
                .record_checkpoint(attempt_id, Some(reference))
                .map_err(|e| format!("recovery snapshot saved in {reference} but checkpoint mapping failed: {e}"))?;
            Ok(Some(reference.clone()))
        }
        crate::worktree::RecoveryOutcome::Incomplete { reference, .. } => {
            let summary = outcome.summary_reason();
            if let Some(r) = reference {
                if let Err(e) = store.record_checkpoint(attempt_id, Some(r)) {
                    return Err(format!("{summary}; partial recovery saved in {r} (mapping failed: {e})"));
                }
                Err(format!("{summary}; partial recovery saved in {r}"))
            } else {
                Err(summary)
            }
        }
        crate::worktree::RecoveryOutcome::Failed { reason } => Err(format!("recovery snapshot failed: {reason}")),
    };
    let note = match &saved {
        Ok(None) => return saved,
        Ok(Some(name)) => format!("Recovery: {name}"),
        Err(e) => format!("Recovery failed: {e}"),
    };
    store.update_attempt(attempt_id, |a| {
        if a.outcome == Some(Outcome::Failed)
            && let Some(failure) = &mut a.failure
        {
            failure.message.push_str(&format!("\n{note}"));
        }
    });
    saved
}

pub async fn worktree_for_task(
    core: &Arc<Core>,
    run: &Run,
    task: &Task,
    reuse_worktree: Option<&str>,
    batch: integrate::WorktreeBatch,
) -> Result<(String, Option<String>, String), String> {
    let (root, mut notice) = if let Some(d) = &task.delivery
        && delivery::reserved(task)
    {
        if !Path::new(&d.worktree).is_dir() {
            return Err("Rework checkout missing".into());
        }
        let notice = if d.provider_base.is_some() {
            crate::worktree::provider::checkout(Path::new(&run.cwd), Path::new(&d.worktree))?
        } else {
            crate::worktree::reuse::continuation(&d.base)
        };
        (d.worktree.clone(), notice)
    } else {
        let (cwd, wt, notice) = integrate::prepare_task_worktree(core, run, task, reuse_worktree, batch).await?;
        let Some(wt) = wt else { return Ok((cwd, None, notice)) };
        (wt, notice)
    };
    let cwd = if integrate::is_external(&run.cwd) {
        root.clone()
    } else {
        let owner = crate::worktree::normalize_owner(Path::new(&run.cwd))?;
        if task.kind.as_deref() != Some("exec")
            && !delivery::reserved(task)
            && let Some(previous) = &task.delivery
            && let Some(prior) = core.drove.store.get_attempt(&previous.attempt_id)
            && prior.task_id == task.id
            && prior.run_id == run.id
            && prior.outcome == Some(Outcome::Failed)
        {
            let info = if owner.branch.as_deref() == Some(previous.branch.as_str()) {
                match core.drove.store.checkpoint_ref(&prior.id) {
                    Some(reference) => crate::worktree::reuse::restore(&owner.repo_root, Path::new(&root), &reference)?,
                    None => None,
                }
            } else {
                None
            };
            notice.push('\n');
            notice.push_str(info.as_deref().unwrap_or("Retry without recovered edits. Check the current files."));
        }
        let path = Path::new(&root).join(owner.subdir);
        std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
        let actual = path.canonicalize().map_err(|e| e.to_string())?;
        if !actual.starts_with(Path::new(&root).canonicalize().map_err(|e| e.to_string())?) {
            return Err("Worker subdirectory escapes the isolated checkout".into());
        }
        actual.display().to_string()
    };
    Ok((cwd, Some(root), notice))
}

/// Runs automatic retry or marks task Failed and notifies coordinator.
pub async fn handle_task_failure(
    core: &Arc<Core>,
    run_id: &str,
    task_id: &str,
    attempt_id: &str,
    kind: FailureKind,
    message: &str,
    max_retries: u32,
) {
    let cfg = core.drove.config_snapshot();
    let recovery = checkpoint(core, run_id, task_id, attempt_id).await;
    let preserve = recovery.is_err();
    let message = match recovery {
        Ok(Some(name)) => format!("{message}\nRecovery: {name}"),
        Ok(None) => message.to_string(),
        Err(e) => format!("{message}\nRecovery failed, checkout retained for inspection: {e}"),
    };
    let effective_max_retries = if max_retries == 0 || preserve {
        0
    } else {
        core.drove
            .store
            .get_task(task_id)
            .map(|t| {
                let role_name = t
                    .assign
                    .as_ref()
                    .and_then(|a| a.role.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("coder");
                let chain_len =
                    super::config::resolve_role_config(&cfg, role_name).map_or(1, |r| 1 + r.fallbacks.len());
                max_retries.max(chain_len.saturating_sub(1) as u32).min(8)
            })
            .unwrap_or(max_retries)
    };

    let mut should_notify = false;
    let updated_task = core.drove.store.update_task(task_id, |t| {
        if matches!(t.status, TaskStatus::Cancelled | TaskStatus::Skipped | TaskStatus::Succeeded) {
            return;
        }
        t.failures += 1;
        t.exec_phase = preserve.then_some(TaskPhase::Rework);
        if kind != FailureKind::Cancelled && t.failures <= effective_max_retries {
            t.status = TaskStatus::Ready;
        } else {
            t.status = TaskStatus::Failed;
            should_notify = true;
        }
    });
    super::pool::retire_failed_explore_worker(core, task_id, attempt_id).await;
    if should_notify && let (Some(run), Some(task)) = (core.drove.store.get_run(run_id), updated_task) {
        // Propagate terminal failure to pending `AllSuccess` dependents immediately so `drove wait`
        // wakes up with a consistent settled/skipped task graph.
        for _ in 0..8 {
            let before = core.drove.store.list_tasks(run_id);
            super::scheduler::promote_pending_tasks(core, &before);
            let after = core.drove.store.list_tasks(run_id);
            if before.iter().map(|t| t.status).eq(after.iter().map(|t| t.status)) {
                break;
            }
        }
        let _ = core.drove.store.post_message(super::store::PostMessageInput {
            run_id: run.id.clone(),
            kind: MessageType::Failed,
            from: "drove".into(),
            to: "coordinator".into(),
            thread_id: None,
            task_id: Some(task.id.clone()),
            attempt_id: Some(attempt_id.into()),
            subject: format!("Task `{}` failed", task.key),
            body: Some(message.to_string()),
            options: None,
            recommend: None,
            why: None,
            raised_by: Some("scheduler".into()),
            raised_by_worker: None,
            // Persist explicit worker consent across scheduler ticks and restarts.
            // A --no-retry conclusion cannot be overridden by a Run recovery rule.
            tag: (kind == FailureKind::WorkerReported && max_retries > 0 && !preserve)
                .then(|| "worker_retry_authorized".into()),
            ai_draft: None,
            needs_action: true,
        });
        let line = format!("[drove] Task `{}` failed: {}", task.key, message);
        notify_coordinator(
            core,
            &run,
            "task_failed",
            &format!("Task `{}` failed", task.key),
            &line,
            Some(&task.id),
            Some(attempt_id),
            None,
            None,
        )
        .await;
        super::ai::spawn_run_narrator(core.clone(), run.id.clone());
    }
}
