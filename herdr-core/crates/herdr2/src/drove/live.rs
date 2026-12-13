//! Coordinator-only observation of active deliveries. The approval path never reads this output.
use super::{delivery, http::ApiErr, integrate, types::*};
use crate::{
    runtime::Core,
    worktree::{
        self,
        visibility::{self, View},
    },
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

fn active(t: &Task) -> bool {
    t.delivery.as_ref().is_some_and(|d| d.landed.is_none())
        && !matches!(t.status, TaskStatus::Succeeded | TaskStatus::Cancelled | TaskStatus::Skipped)
        && (t.status == TaskStatus::Running || delivery::reserved(t))
}

pub(super) fn view(run: &Run, t: &Task) -> Option<View> {
    let d = t.delivery.as_ref().filter(|_| active(t))?;
    Some(View {
        owner: run.cwd.clone(),
        run_id: Some(run.id.clone()),
        id: t.id.clone(),
        key: t.key.clone(),
        worker_id: d.worker_id.clone(),
        attempt_id: Some(d.attempt_id.clone()),
        status: json!(t.status).as_str()?.into(),
        worktree: d.worktree.clone(),
        base: d.base.clone(),
        candidate: d.candidate.as_ref().map(|c| c.commit.clone()).or_else(|| d.harness_hash.clone()),
        ..View::default()
    })
}

fn unavailable(message: impl Into<String>) -> ApiErr {
    ApiErr::new(409, "live_unavailable", message)
}

fn snapshot(run: &Run, d: &Delivery, patch: bool) -> Result<(Vec<String>, String, bool), ApiErr> {
    if d.base.is_empty() {
        if d.worktree == run.cwd || !Path::new(&d.worktree).is_dir() || !integrate::is_aosp_harness(&run.cwd) {
            return Err(unavailable("No isolated harness worktree"));
        }
        let diff = integrate::run_aosp_harness_diff(&run.cwd, &d.worktree, !patch)
            .ok_or_else(|| unavailable("Harness diff unavailable"))?;
        let (text, truncated) = crate::pair::patch_file::truncate_patch_bytes_safely(
            diff.patch.as_bytes(),
            crate::pair::patch_file::MAX_SAVED_PATCH_BYTES,
        );
        return Ok((diff.changed_files, text, truncated || diff.truncated));
    }
    let diff = worktree::live_diff(Path::new(&run.cwd), Path::new(&d.worktree), &d.base, None).map_err(unavailable)?;
    Ok((diff.files.into_iter().map(|f| f.path).collect(), diff.patch, diff.truncated))
}

pub(super) async fn inspect(
    core: &Arc<Core>,
    run: Run,
    task_id: Option<&str>,
    session: Option<&str>,
) -> Result<Value, ApiErr> {
    if session.is_some_and(|s| run.coordinator.host_session != "coordinator" && run.coordinator.host_session != s) {
        return Err(ApiErr::new(403, "fenced", "Only the run coordinator can inspect worktrees"));
    }
    let core = core.clone();
    let task_id = task_id.map(str::to_owned);
    tokio::task::spawn_blocking(move || inspect_blocking(&core, &run, task_id))
        .await
        .map_err(|e| unavailable(e.to_string()))?
}

fn inspect_blocking(core: &Core, run: &Run, task_id: Option<String>) -> Result<Value, ApiErr> {
    let store = &core.drove.store;
    // A warm worktree may be reassigned while Git reads it. Discard that observation.
    let current = |t: &Task| {
        store.get_task(&t.id).is_some_and(|now| active(&now) && now.delivery == t.delivery && now.status == t.status)
    };
    if let Some(id) = task_id {
        let task = store
            .get_task(&id)
            .filter(|t| t.run_id == run.id && active(t))
            .ok_or_else(|| unavailable("No active isolated worktree for this task"))?;
        let d = task.delivery.as_ref().ok_or_else(|| unavailable("Missing delivery"))?;
        let (files, patch, truncated) = snapshot(run, d, true)?;
        if !current(&task) {
            return Err(unavailable("Delivery changed during inspection. Retry the command."));
        }
        return Ok(json!({
            "live": true, "taskId": id, "status": task.status, "delivery": d,
            "files": files, "patch": patch, "truncated": truncated
        }));
    }
    let tasks = store.list_tasks(&run.id);
    let mut views: Vec<_> = tasks
        .iter()
        .filter_map(|t| {
            let mut v = view(run, t)?;
            if v.base.is_empty() {
                match snapshot(run, t.delivery.as_ref()?, false) {
                    Ok((files, _, false)) => v.files = files,
                    _ => v.error = Some("Harness file list unavailable or incomplete".into()),
                }
            }
            Some(v)
        })
        .collect();
    visibility::observe(&mut views);
    let budget = (512 * 1024) / views.len().max(1);
    for (row, t) in views.iter_mut().zip(tasks.iter().filter(|t| active(t))) {
        row.limit_paths(budget);
        if !current(t) {
            row.files.clear();
            row.owner_overlap.clear();
            row.worker_overlap.clear();
            row.error = Some("Delivery changed. Retry the command.".into());
        }
    }
    Ok(json!({"live":true,"runId":run.id,"tasks":views}))
}
