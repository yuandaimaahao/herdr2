//! Worker completion freezes a private candidate. Only the coordinator integrates it.
use super::{http::ApiErr, integrate, notify::notify_coordinator, types::*};
use crate::{
    runtime::Core,
    worktree::{self, MergeOutcome, RepoMergeGuard},
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

fn invalid(reason: impl Into<String>) -> ApiErr {
    ApiErr::new(409, "invalid_state", reason)
}
fn stale() -> ApiErr {
    ApiErr::new(409, "stale_attempt", "The candidate changed. Inspect the task again.")
}
fn drift(phase: &str, why: impl std::fmt::Display) -> ApiErr {
    ApiErr::new(
        422,
        "workspace_changed",
        format!(
            "{phase}: {why}. Clean the isolated worktree or run h2 drove worker patch-export and repeat verification and review."
        ),
    )
}
pub(super) fn reserved(task: &Task) -> bool {
    task.status == TaskStatus::AwaitingApproval
        || task.exec_phase == Some(TaskPhase::Rework)
        || (!matches!(task.status, TaskStatus::Cancelled | TaskStatus::Succeeded | TaskStatus::Skipped)
            && task.review_circuit.as_ref().is_some_and(|c| c.handoff_to_coordinator))
}

pub(super) fn retained(core: &Core, run: &Run, dir: &str) -> bool {
    core.drove
        .store
        .list_tasks(&run.id)
        .iter()
        .any(|t| reserved(t) && t.delivery.as_ref().is_some_and(|d| d.worktree == dir))
}

pub(super) fn start(run: &Run, task: &Task, dir: Option<&str>, attempt: &Attempt) -> Result<Option<Delivery>, String> {
    let Some(dir) = dir else { return Ok(None) };
    if dir == run.cwd {
        return Err("Worker cannot use the owner checkout".into());
    }
    let (base, branch) = if integrate::is_aosp_harness(&run.cwd) {
        (String::new(), String::new())
    } else if let Some(d) = task.delivery.as_ref().filter(|d| d.worktree == dir && reserved(task)) {
        (d.base.clone(), d.branch.clone())
    } else {
        let owner = worktree::normalize_owner(Path::new(&run.cwd))?;
        (worktree::git_head_of(Path::new(dir))?, owner.branch.ok_or("A checked-out target branch is required")?)
    };
    if !base.is_empty() {
        worktree::validate_owned_worktree(Path::new(&run.cwd), Path::new(dir))?;
    }
    Ok(Some(Delivery {
        base,
        branch,
        worktree: dir.into(),
        worker_id: attempt.worker_id.clone(),
        attempt_id: attempt.id.clone(),
        candidate: None,
        harness_hash: None,
        refresh_required: false,
        landed: None,
        reverted: None,
    }))
}

fn harness(run: &Run, dir: &str) -> Result<(String, super::integrate::AospDiffResult), ApiErr> {
    let mut diff =
        integrate::run_aosp_harness_diff(&run.cwd, dir, false).ok_or_else(|| drift("harness", "unavailable diff"))?;
    diff.changed_files.sort();
    if diff.truncated
        || (diff.tree_sha.as_deref().unwrap_or_default().is_empty()
            && (diff.file_hashes.is_empty() || diff.changed_files.iter().any(|p| !diff.file_hashes.contains_key(p))))
    {
        return Err(drift("harness", "incomplete tree identity"));
    }
    let hash = super::crypto::sha256_hex(
        json!([diff.tree_sha, diff.changed_files, diff.file_hashes, diff.patch]).to_string().as_bytes(),
    );
    Ok((hash, diff))
}

/// Drop the hidden ref when a gate fails or cancellation races completion.
/// A successful pending task takes ownership until merge, reject or discard.
#[derive(Default)]
pub(super) struct TemporaryRef(pub Option<(String, worktree::Candidate)>);
impl Drop for TemporaryRef {
    fn drop(&mut self) {
        if let Some((root, c)) = &self.0 {
            let _ = worktree::drop_candidate_ref(Path::new(root), c);
        }
    }
}

pub(super) fn pin(run: &Run, delivery: &mut Delivery) -> Result<Vec<String>, ApiErr> {
    if delivery.refresh_required && !super::review_patch::has_attempt_patch(&delivery.attempt_id) {
        check(run, delivery, "before retry")?;
    }
    delivery.refresh_required = false;
    if delivery.base.is_empty() {
        let (hash, diff) = harness(run, &delivery.worktree)?;
        delivery.harness_hash = Some(hash);
        return Ok(diff.changed_files);
    }
    let wt = Path::new(&delivery.worktree);
    delivery.candidate = worktree::pin_candidate(wt, &delivery.base, &delivery.branch).map_err(invalid)?;
    let Some(c) = &delivery.candidate else { return Ok(vec![]) };
    let patch = worktree::diff_patch(wt, c, &[]).map_err(invalid)?;
    super::review_patch::write_patch_file(&super::review_patch::attempt_patch_path(&delivery.attempt_id), &patch)
        .ok_or_else(|| invalid("Cannot save candidate diff"))?;
    Ok(c.changed_files.iter().map(|f| f.path.clone()).collect())
}

pub(super) fn check(run: &Run, d: &Delivery, phase: &str) -> Result<(), ApiErr> {
    if let Some(hash) = &d.harness_hash {
        if &harness(run, &d.worktree)?.0 != hash {
            return Err(drift(phase, "harness tree changed"));
        }
    } else {
        worktree::check_workspace(Path::new(&d.worktree), &d.base, d.candidate.as_ref())
            .map_err(|e| drift(phase, e))?;
    }
    Ok(())
}

/// An identical done retry must never silently include output from a previous gate.
/// The saved tree must be restored, or the author must explicitly refresh the export.
pub(super) fn check_gate(core: &Core, run: &Run, task: &Task, d: &Delivery, phase: &str) -> Result<(), ApiErr> {
    if let Err(error) = check(run, d, phase) {
        let mut stale = d.clone();
        stale.refresh_required = true;
        let path = super::review_patch::attempt_patch_path(&d.attempt_id);
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| invalid(e.to_string()))?;
        }
        core.drove.store.change_task(
            &task.id,
            |t| {
                t.status == TaskStatus::Running
                    && t.execution_version == task.execution_version
                    && t.delivery.as_ref().is_some_and(|old| old.attempt_id == d.attempt_id)
            },
            |t| t.delivery = Some(stale),
        );
        return Err(error);
    }
    Ok(())
}

pub(super) async fn announce(core: &Arc<Core>, run: &Run, task: &Task, d: &Delivery) {
    let id = d.candidate.as_ref().map(|c| c.commit.as_str()).or(d.harness_hash.as_deref()).unwrap_or("");
    notify_coordinator(core,run,"awaiting_approval","Candidate ready",
        &format!("[drove] {} awaits your decision. Inspect with h2 drove diff {}. Merge candidate {} explicitly, record a manual commit with merged --commit, or reject for rework.",task.key,task.id,id),
        Some(&task.id),Some(&d.attempt_id),Some(&d.worker_id),None).await;
}

pub(super) fn release(run: &Run, d: &Delivery) {
    if let Some(c) = &d.candidate {
        let _ = worktree::drop_candidate_ref(Path::new(&run.cwd), c);
    }
    if d.worker_id == "exec" && Path::new(&d.worktree).exists() {
        integrate::cleanup_worktree_dir(&run.cwd, Path::new(&d.worktree));
    }
}

pub(super) async fn action(core: &Arc<Core>, id: &str, action: &str, body: &Value) -> Result<Value, ApiErr> {
    let store = &core.drove.store;
    let task = store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let run = store.get_run(&task.run_id).ok_or_else(stale)?;
    let mut d = task.delivery.clone().ok_or_else(|| invalid("No isolated delivery"))?;
    let candidate = d.candidate.as_ref();
    let token = candidate.map(|c| c.commit.as_str()).or(d.harness_hash.as_deref());
    if let Some(expected) = body["candidate"].as_str()
        && Some(expected) != token
    {
        return Err(stale());
    }
    if action == "diff" {
        let patch = if let Some(c) = candidate {
            worktree::diff_patch(Path::new(&run.cwd), c, &[]).map_err(invalid)?
        } else if d.harness_hash.is_some() {
            harness(&run, &d.worktree)?.1.patch
        } else {
            return Err(invalid("No pinned candidate to inspect"));
        };
        return Ok(json!({"delivery":d,"patch":patch,"taskId":id,"status":task.status}));
    }
    if task.exec_phase == Some(TaskPhase::Integrating) {
        return Err(ApiErr::new(409, "merge_in_progress", "Integration has started. Wait for the result."));
    }
    let pending = task.status == TaskStatus::AwaitingApproval;
    let same = |t: &Task| {
        t.status == task.status
            && t.execution_version == task.execution_version
            && t.delivery == task.delivery
            && t.exec_phase == task.exec_phase
    };
    if action == "reject" {
        if !pending {
            return Err(stale());
        }
        let reason = body["reason"].as_str().unwrap_or("Rework the pending candidate");
        let t = store
            .change_task(id, same, |t| {
                t.status = TaskStatus::Ready;
                t.exec_phase = Some(TaskPhase::Rework);
                t.result = None;
                t.execution_version = Some(t.execution_version.unwrap_or_default() + 1);
            })
            .ok_or_else(stale)?;
        if let Some(c) = candidate {
            let _ = worktree::drop_candidate_ref(Path::new(&run.cwd), c);
        }
        core.drove.set_task_hint(id, reason.into());
        core.drove.wake_scheduler();
        return Ok(json!({"task":t,"ok":true}));
    }
    if action == "rollback" {
        if pending {
            return super::routes::cancel_task_http(core, id, body).await;
        }
        if d.reverted.is_some() {
            return Ok(json!({"task":task,"ok":true}));
        }
        if task.status != TaskStatus::Succeeded {
            return Err(stale());
        }
        let record = d.landed.clone().ok_or_else(|| invalid("No isolated landed commit. Revert manually."))?;
        store.change_task(id, same, |t| t.exec_phase = Some(TaskPhase::Integrating)).ok_or_else(stale)?;
        let cwd = run.cwd.clone();
        let applied = record.worktree_applied;
        let res = tokio::task::spawn_blocking(move || {
            if applied {
                worktree::snapshot::revert_applied_delta(Path::new(&cwd), &record).map(|_| None)
            } else {
                worktree::revert_landed(Path::new(&cwd), &record).map(Some)
            }
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|x| x);
        let t = store.update_task(id, |t| {
            t.exec_phase = None;
            if let Ok(commit) = &res {
                d.reverted = Some(commit.clone().unwrap_or_else(|| "worktree".into()));
                t.delivery = Some(d);
                t.status = TaskStatus::Cancelled;
            }
        });
        let commit = res.map_err(invalid)?;
        return Ok(json!({"task":t,"worktreeReverted":applied,"revertCommit":commit}));
    }
    if !pending || run.trashed_at.is_some() || !matches!(run.status, RunStatus::Active | RunStatus::Paused) {
        return Err(stale());
    }
    let lock = core.drove.run_merge_lock(&run.id);
    let cancel = core.drove.task_cancel_rx(id);
    let _run_guard =
        tokio::select! {g=lock.lock()=>g,_=super::child::cancelled_now(cancel.clone())=>return Err(stale())};
    let guard = if action == "merge" && candidate.is_some() {
        let cwd = run.cwd.clone();
        Some(tokio::select! {
            result=tokio::task::spawn_blocking(move||RepoMergeGuard::acquire(Path::new(&cwd)))=>result.map_err(|e|invalid(e.to_string()))?.map_err(invalid)?,
            _=super::child::cancelled_now(cancel.clone())=>return Err(stale())
        })
    } else {
        None
    };
    if action == "merge" {
        check(&run, &d, "merge")?;
    }
    let replay = if action == "merge"
        && let Some(c) = candidate
    {
        let cwd = run.cwd.clone();
        let original = c.clone();
        let next = tokio::task::spawn_blocking(move || worktree::snapshot::replay(Path::new(&cwd), &original))
            .await
            .map_err(|e| invalid(e.to_string()))?
            .map_err(manual_required)?;
        if let Some(ref updated) = next {
            verify_replay(&run, &task, &d, updated, cancel.clone()).await?;
            check(&run, &d, "after combined verification")?;
        }
        next
    } else {
        None
    };
    // Claim the irreversible write only AFTER getting both locks. Cancellation wins until here.
    store.change_task(id, same, |t| t.exec_phase = Some(TaskPhase::Integrating)).ok_or_else(stale)?;
    let operation = action.to_string();
    let manual = body["commit"].as_str().unwrap_or("").to_string();
    let root = run.cwd.clone();
    let mut result = d.clone();
    let integration = tokio::task::spawn_blocking(move || {
        let owner = Path::new(&root);
        if let Some(updated) = &replay
            && !worktree::baseline_is_current(owner, &updated.base_commit)
        {
            return Err(manual_required("workspace changed during combined verification".into()));
        }
        if let Some(c) = replay.as_ref().or(result.candidate.as_ref()) {
            let record = if operation == "merged" {
                worktree::record_manual_merge(owner, &c.base_commit, &c.target_branch, &manual, Some(c))
                    .map_err(invalid)?
            } else {
                match worktree::merge_candidate_guarded(owner, c, &guard.ok_or_else(stale)?).map_err(invalid)? {
                    MergeOutcome::Merged { landed_commit, target_branch } => worktree::LandedRecord {
                        base_commit: c.base_commit.clone(),
                        target_branch,
                        landed_commit,
                        manual: false,
                        auto_revert_safe: true,
                        candidate: Some(c.clone()),
                        worktree_applied: false,
                    },
                    MergeOutcome::AppliedToWorktree { commit, target_branch, .. } => worktree::LandedRecord {
                        base_commit: c.base_commit.clone(),
                        target_branch,
                        landed_commit: commit,
                        manual: false,
                        auto_revert_safe: true,
                        candidate: Some(c.clone()),
                        worktree_applied: true,
                    },
                    MergeOutcome::ManualRequired { reason, files } => {
                        return Err(ApiErr::new(
                            409,
                            "manual_required",
                            format!(
                                "{reason} {files:?}. Integrate manually, then use h2 drove merged <task> --commit <sha>"
                            ),
                        ));
                    }
                }
            };
            result.landed = Some(record);
        } else if result.harness_hash.is_some() && operation == "merge" {
            integrate::merge_harness(&root, &result.worktree)?;
        } else {
            return Err(invalid("No Git candidate for manual registration"));
        }
        Ok(result)
    })
    .await
    .unwrap_or_else(|e| Err(invalid(e.to_string())));
    let t = store
        .change_task(
            id,
            |t| t.exec_phase == Some(TaskPhase::Integrating) && t.delivery == task.delivery,
            |t| {
                t.exec_phase = None;
                if let Ok(delivery) = &integration {
                    t.delivery = Some(delivery.clone());
                    t.status = TaskStatus::Succeeded;
                }
            },
        )
        .ok_or_else(stale)?;
    let landed = integration?;
    if landed.harness_hash.is_some() {
        super::pool::retire_ephemeral_worktree_worker(core, &landed.worker_id, false).await;
    }
    release(&run, &landed);
    if landed.worker_id != "exec"
        && store.get_worker(&landed.worker_id).is_none_or(|w| w.worktree.as_deref() != Some(landed.worktree.as_str()))
    {
        integrate::cleanup_worktree_dir(&run.cwd, Path::new(&landed.worktree));
    }
    core.drove.wake_scheduler();
    Ok(json!({"ok":true,"task":t,"delivery":landed}))
}

fn manual_required(why: String) -> ApiErr {
    ApiErr::new(
        409,
        "manual_required",
        format!("{why}. Resolve manually and register the commit with h2 drove merged."),
    )
}

// Never run a worker's verification command in the owner's checkout.
async fn verify_replay(
    run: &Run,
    task: &Task,
    d: &Delivery,
    c: &worktree::Candidate,
    cancel: tokio::sync::watch::Receiver<bool>,
) -> Result<(), ApiErr> {
    let (cmd, secs) = match task.spec.verify.as_ref() {
        Some(VerifySpec::Cmd(cmd)) => (cmd, 300),
        Some(VerifySpec::Obj(o)) => (&o.cmd, o.timeout_sec.unwrap_or(300)),
        None => return Ok(()),
    };
    if cmd.trim().is_empty() {
        return Ok(());
    }
    struct Scratch(worktree::OwnedWorktree);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = worktree::discard_owned_worktree(&self.0.repo_root, &self.0.dir);
        }
    }
    let owner = run.cwd.clone();
    let dir = d.worktree.clone();
    let commit = c.commit.clone();
    let (scratch, subdir) = tokio::task::spawn_blocking(move || {
        let norm = worktree::normalize_owner(Path::new(&owner))?;
        let parent = Path::new(&dir).parent().ok_or("missing worktree parent")?;
        worktree::create_at(&norm.repo_root, parent, &commit).map(|wt| (Scratch(wt), norm.subdir))
    })
    .await
    .map_err(|e| invalid(e.to_string()))?
    .map_err(manual_required)?;
    let cwd = scratch.0.dir.join(subdir).canonicalize().map_err(|e| invalid(e.to_string()))?;
    if !cwd.starts_with(&scratch.0.dir) {
        return Err(invalid("verification directory escapes worktree"));
    }
    let v = super::verify::run_verify_command(&cwd.to_string_lossy(), cmd, secs, cancel).await;
    if !v.success || v.cancelled {
        return Err(manual_required(format!(
            "combined verification failed: {}",
            v.combined_output.chars().take(500).collect::<String>()
        )));
    }
    worktree::check_workspace(&scratch.0.dir, &c.commit, None).map_err(manual_required)
}
