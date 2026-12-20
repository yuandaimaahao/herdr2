//! Isolated rebase of a pinned Drove candidate. Never touches the owner checkout.
use super::http::ApiErr;
use super::types::*;
use crate::runtime::Core;
use crate::worktree::{self, rebase::RebaseOutcome};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

fn invalid(reason: impl Into<String>) -> ApiErr {
    ApiErr::new(409, "invalid_state", reason)
}

fn header<'a>(headers: &'a BTreeMap<String, String>, a: &str, b: &str) -> Option<&'a str> {
    headers.get(a).or_else(|| headers.get(b)).map(String::as_str)
}

/// `409 manual_required` plus read-only preflight. Preflight failure still returns the error.
pub(super) fn manual_with_preflight(repo: &Path, candidate: Option<&worktree::Candidate>, why: String) -> ApiErr {
    let Some(c) = candidate else {
        return manual_payload(&why, &[], None);
    };
    let preflight = worktree::rebase::preflight_merge(repo, &c.base_commit, &c.target_branch, &c.commit).ok();
    let files = preflight
        .as_ref()
        .map(|p| if p.conflict_files.is_empty() { p.overlapping_files.clone() } else { p.conflict_files.clone() })
        .unwrap_or_default();
    manual_payload(&why, &files, preflight)
}

pub(super) fn manual_payload(
    reason: &str,
    files: &[String],
    preflight: Option<worktree::rebase::MergePreflight>,
) -> ApiErr {
    let mut extra = json!({ "files": files });
    if let Some(p) = preflight {
        extra["preflight"] = serde_json::to_value(&p).unwrap_or(Value::Null);
    }
    ApiErr::new(
        409,
        "manual_required",
        format!(
            "{reason} {files:?}. Integrate manually with h2 drove merged <task> --candidate <reviewed-sha> --commit <landed-sha>, or run h2 drove rebase <task> [--delegate]."
        ),
    )
    .with_extra(extra)
}

pub(super) fn abort_if_paused(dir: &Path) {
    if worktree::rebase::rebase_in_progress_in(dir) {
        let _ = worktree::rebase::abort_rebase_in_worktree(dir);
    }
}

pub(super) async fn rebase_route(
    core: &Arc<Core>,
    id: &str,
    headers: &BTreeMap<String, String>,
    body: &Value,
) -> Result<Value, ApiErr> {
    if header(headers, "x-drove-worker-token", "x-co-worker-token").is_some() {
        return Err(ApiErr::new(403, "forbidden", "Worker tokens cannot rebase a delivery"));
    }
    let session = header(headers, "x-drove-coordinator", "x-co-coordinator").map(str::to_string);
    let core2 = core.clone();
    let id2 = id.to_string();
    let body2 = body.clone();
    tokio::spawn(async move { rebase_task_http(&core2, &id2, session.as_deref(), &body2).await })
        .await
        .map_err(|e| ApiErr::new(500, "internal", format!("rebase panicked: {e}")))?
}

pub(super) async fn rebase_task_http(
    core: &Arc<Core>,
    id: &str,
    session: Option<&str>,
    body: &Value,
) -> Result<Value, ApiErr> {
    let task = core.drove.store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    if task.takeover.is_some() {
        return Err(invalid("Release the coordinator takeover before rebasing"));
    }
    if task.status != TaskStatus::AwaitingApproval || task.exec_phase == Some(TaskPhase::Integrating) {
        return Err(invalid("Only an awaiting-approval delivery that is not integrating can be rebased"));
    }
    let run = super::takeover::fenced_run(core, &task, session)?;
    let delivery = task.delivery.clone().ok_or_else(|| invalid("No isolated delivery"))?;
    if delivery.provider_base.is_some() || delivery.provider_hash.is_some() || delivery.base.is_empty() {
        return Err(ApiErr::new(409, "unsupported_provider", "Provider deliveries cannot be rebased in Git"));
    }
    let old = delivery.candidate.clone().ok_or_else(|| invalid("No pinned Git candidate"))?;
    if let Some(want) = body["candidate"].as_str().map(str::trim).filter(|s| !s.is_empty())
        && want != old.commit
    {
        return Err(ApiErr::new(409, "stale_attempt", "Pass the exact pinned candidate, or omit --candidate"));
    }
    let delegate = body["delegate"].as_bool() == Some(true);
    let lock = core.drove.run_merge_lock(&run.id);
    let _guard = lock.lock().await;
    let owner = Path::new(&run.cwd).to_path_buf();
    let branch = old.target_branch.clone();
    let old_base = old.base_commit.clone();
    let target_head = tokio::task::spawn_blocking({
        let owner = owner.clone();
        let branch = branch.clone();
        move || worktree::rebase::verify_ref(&owner, &format!("refs/heads/{branch}"))
    })
    .await
    .map_err(|e| invalid(e.to_string()))?
    .map_err(invalid)?;
    if target_head == old_base {
        return Ok(json!({
            "ok": true, "status": "up_to_date", "oldBase": old_base, "newBase": target_head,
            "candidate": old.commit, "preflight": Value::Null
        }));
    }
    let preflight = worktree::rebase::preflight_merge(&owner, &old_base, &branch, &old.commit).ok();
    super::delivery::check(&run, &delivery, "rebase")?;
    let wt = Path::new(&delivery.worktree).to_path_buf();
    let tag = recovery_tag(&task.id, &old.commit);
    let onto = target_head.clone();
    let old_commit = old.commit.clone();
    let base_for_rebase = old_base.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        worktree::rebase::rebase_detached_in_worktree(&wt, &base_for_rebase, &old_commit, &onto, &tag, !delegate)
    })
    .await
    .map_err(|e| invalid(e.to_string()))?
    .map_err(invalid)?;
    match outcome {
        RebaseOutcome::Clean { new_head, new_tree, recovery_ref, changed_files, new_base, .. } => {
            finish_clean(
                core,
                &run,
                &task,
                &delivery,
                &old,
                &target_head,
                &new_head,
                &new_tree,
                &recovery_ref,
                changed_files,
                &new_base,
                preflight,
            )
            .await
        }
        RebaseOutcome::Conflict { conflict_files, recovery_ref, .. } => finish_conflict(
            core,
            &run,
            &task,
            &delivery,
            &old,
            &target_head,
            &branch,
            conflict_files,
            &recovery_ref,
            delegate,
            preflight,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
async fn finish_clean(
    core: &Arc<Core>,
    run: &Run,
    task: &Task,
    delivery: &Delivery,
    old: &worktree::Candidate,
    target_head: &str,
    new_head: &str,
    new_tree: &str,
    recovery_ref: &str,
    changed_files: Vec<worktree::ChangedFile>,
    new_base: &str,
    preflight: Option<worktree::rebase::MergePreflight>,
) -> Result<Value, ApiErr> {
    let new_candidate = worktree::Candidate {
        provider_repos: Default::default(),
        multi_repo: None,
        base_commit: new_base.to_string(),
        snapshot_parent: None,
        commit: new_head.to_string(),
        tree: new_tree.to_string(),
        target_branch: old.target_branch.clone(),
        branch: None,
        changed_files,
    };
    if let Err(err) = new_candidate.validate() {
        restore_candidate(&delivery.worktree, &old.commit);
        return Err(invalid(err));
    }
    if task.spec.verify.is_some() {
        let cancel = core.drove.task_cancel_rx(&task.id);
        if let Err(err) = super::verify::verify_replay(core, run, task, &new_candidate, cancel).await {
            restore_candidate(&delivery.worktree, &old.commit);
            return Err(ApiErr::new(
                422,
                "verify_failed",
                format!("{err}. Recovery ref {recovery_ref} still points at the previous candidate."),
            ));
        }
    }
    let wt = Path::new(&delivery.worktree).to_path_buf();
    let head = new_head.to_string();
    let base = new_base.to_string();
    let pin = new_candidate.clone();
    let attempt_id = delivery.attempt_id.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        worktree::reuse::write_active_base(&wt, &base);
        worktree::rebase::retain_commit(&wt, &head)?;
        let diff = worktree::diff_patch(&wt, &pin, &[])?;
        super::review_patch::write_patch_file(&super::review_patch::attempt_patch_path(&attempt_id), &diff);
        Ok(())
    })
    .await
    .map_err(|e| invalid(e.to_string()))?
    .map_err(|e| {
        restore_candidate(&delivery.worktree, &old.commit);
        invalid(e)
    })?;
    let evidence = evidence_of(task, old, recovery_ref, true);
    let mut next = delivery.clone();
    next.base = target_head.to_string();
    next.candidate = Some(new_candidate.clone());
    next.prior_evidence.push(evidence);
    let prior_evidence = next.prior_evidence.clone();
    let stored = core.drove.store.change_task(
        &task.id,
        |t| {
            t.status == TaskStatus::AwaitingApproval
                && t.delivery.as_ref().and_then(|d| d.candidate.as_ref()).is_some_and(|c| c.commit == old.commit)
        },
        |t| t.delivery = Some(next),
    );
    let Some(_) = stored else {
        restore_candidate(&delivery.worktree, &old.commit);
        return Err(invalid("Task changed while rebasing. The previous candidate was restored."));
    };
    let _ = worktree::drop_candidate_ref(Path::new(&run.cwd), old);
    Ok(json!({
        "ok": true, "status": "rebased", "taskId": task.id, "taskKey": task.key,
        "targetBranch": old.target_branch, "oldBase": old.base_commit, "newBase": target_head,
        "oldCandidate": old.commit, "newCandidate": new_head, "recoveryRef": recovery_ref,
        "preflight": preflight, "priorEvidence": prior_evidence, "verified": task.spec.verify.is_some()
    }))
}

#[allow(clippy::too_many_arguments)]
fn finish_conflict(
    core: &Core,
    run: &Run,
    task: &Task,
    delivery: &Delivery,
    old: &worktree::Candidate,
    target_head: &str,
    branch: &str,
    conflict_files: Vec<String>,
    recovery_ref: &str,
    delegate: bool,
    preflight: Option<worktree::rebase::MergePreflight>,
) -> Result<Value, ApiErr> {
    let hint = format!(
        "Rebase of `{}` onto {branch} at {target_head} hit conflicts in {}. Recovery ref {recovery_ref}. {}",
        task.key,
        conflict_files.join(", "),
        if delegate {
            "Resolve them in the isolated worktree, run git rebase --continue, re-verify, then call drove worker done."
        } else {
            "The rebase was aborted and the previous candidate is unchanged. Re-run with --delegate to hand the conflict to a worker."
        }
    );
    if delegate {
        let evidence = evidence_of(task, old, recovery_ref, true);
        let mut next = delivery.clone();
        next.base = target_head.to_string();
        next.candidate = None;
        next.prior_evidence.push(evidence);
        let updated = core.drove.store.change_task(
            &task.id,
            |t| {
                t.status == TaskStatus::AwaitingApproval
                    && t.delivery.as_ref().and_then(|d| d.candidate.as_ref()).is_some_and(|c| c.commit == old.commit)
            },
            |t| {
                t.delivery = Some(next);
                t.status = TaskStatus::Ready;
                t.exec_phase = Some(TaskPhase::Rework);
                t.execution_version = Some(t.execution_version.unwrap_or(0) + 1);
                t.result = None;
            },
        );
        if updated.is_none() {
            abort_if_paused(Path::new(&delivery.worktree));
            return Err(invalid("Task changed while delegating the conflict. The paused rebase was aborted."));
        }
        let _ = worktree::drop_candidate_ref(Path::new(&run.cwd), old);
        core.drove.set_task_hint(&task.id, hint.clone());
        core.drove.wake_scheduler();
    }
    Ok(json!({
        "ok": delegate, "status": "conflict", "taskId": task.id, "taskKey": task.key,
        "targetBranch": branch, "oldBase": old.base_commit, "newBase": target_head,
        "oldCandidate": old.commit, "conflictFiles": conflict_files, "recoveryRef": recovery_ref,
        "preflight": preflight, "delegated": delegate, "hint": hint
    }))
}

/// `h2 drove recovery` only accepts `drove_*` refs made of ASCII letters, digits and `_`.
fn recovery_tag(task_id: &str, commit: &str) -> String {
    let short = &commit[..commit.len().min(12)];
    let id: String = task_id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    format!("drove_rebase_{id}_{short}")
}

fn evidence_of(task: &Task, old: &worktree::Candidate, recovery_ref: &str, superseded: bool) -> PriorEvidence {
    PriorEvidence {
        old_candidate: old.commit.clone(),
        old_base: old.base_commit.clone(),
        old_tree: old.tree.clone(),
        superseded_at: now_iso(),
        recovery_ref: recovery_ref.to_string(),
        had_verify: task.spec.verify.is_some(),
        had_review: task.review.is_some() || task.review_state.as_ref().is_some_and(|s| s.approved_tree_sha.is_some()),
        superseded,
    }
}

fn restore_candidate(worktree: &str, commit: &str) {
    let dir = Path::new(worktree);
    abort_if_paused(dir);
    let _ = worktree::rebase::checkout_detached_force(dir, commit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_required_json_keeps_the_error_envelope() {
        let err = manual_payload("stale base", &["f.txt".into()], None);
        let (status, body) = err.into_json_value();
        assert_eq!(status, 409);
        assert_eq!(body["error"], "manual_required");
        assert!(body["message"].as_str().unwrap().contains("h2 drove rebase"));
        assert_eq!(body["files"][0], "f.txt");
        assert!(body.get("preflight").is_none());
    }

    #[test]
    fn recovery_tag_is_underscore_only_and_keeps_the_short_sha() {
        let tag = recovery_tag("tsk-abc/def", "0123456789abcdef");
        assert_eq!(tag, "drove_rebase_tsk_abc_def_0123456789ab");
        assert!(tag.starts_with("drove_rebase_"));
        assert!(tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    }
}
