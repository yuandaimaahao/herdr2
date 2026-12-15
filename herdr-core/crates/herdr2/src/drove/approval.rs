//! Reviewed, explicit batches of pinned Git candidates. Never infer consent from a risk label.
mod semantic;
use super::{crypto, delivery, http::ApiErr, types::*};
use crate::{runtime::Core, worktree::FileChange};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    sync::Arc,
};

const PAGE: usize = 8;
const PATCH_LIMIT: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    task_id: String,
    candidate: String,
    review_id: String,
}

fn policy(run: &Run) -> &str {
    run.goal.as_ref().and_then(|g| g.batch_approval.as_deref()).unwrap_or("off")
}

pub(super) fn can_apply(run: &Run, expected: &Run) -> bool {
    run.id == expected.id
        && run.status == RunStatus::Active
        && run.pause_reason.is_none()
        && run.trashed_at.is_none()
        && run.coordinator.generation == expected.coordinator.generation
        && run.coordinator.host_session == expected.coordinator.host_session
        && run.goal == expected.goal
        && run.verify == expected.verify
        && run.verify_policy == expected.verify_policy
        && run.cwd == expected.cwd
        && matches!(policy(run), "low" | "medium")
}

fn conflict(msg: impl Into<String>) -> ApiErr {
    ApiErr::new(409, "batch_blocked", msg)
}

fn risk(t: &Task, attempt: Option<&Attempt>, patch: &str) -> (&'static str, &'static str) {
    let Some(d) = t.delivery.as_ref() else { return ("high", "missing_delivery") };
    let Some(c) = &d.candidate else { return ("high", "non_git") };
    if t.takeover.is_some() {
        return ("high", "held_by_coordinator_takeover");
    }
    if d.refresh_required
        || t.exec_phase == Some(TaskPhase::Integrating)
        || t.failures > 0
        || t.review_circuit.as_ref().is_some_and(|rc| rc.stage != ReviewCircuitStage::Cleared)
    {
        return ("high", "requires_individual_review");
    }
    if !attempt.is_some_and(|a| {
        a.task_id == t.id && a.outcome == Some(Outcome::Succeeded) && a.verify_log_artifact_id.is_some()
    }) || t.spec.verify.is_none()
    {
        return ("high", "no_verified_attempt");
    }
    if patch.is_empty() || patch.len() > PATCH_LIMIT || c.changed_files.is_empty() || c.changed_files.len() > 8 {
        return ("high", "patch_size");
    }
    if patch.lines().any(|s| {
        [
            "Binary files ",
            "GIT binary patch",
            "deleted file mode ",
            "old mode ",
            "new mode ",
            "new file mode 100755",
            "new file mode 120000",
            "new file mode 160000",
        ]
        .iter()
        .any(|p| s.starts_with(p))
            || s.starts_with("index ") && (s.ends_with(" 120000") || s.ends_with(" 160000") || s.ends_with(" 100755"))
    }) {
        return ("high", "binary_or_mode");
    }
    let mut docs = true;
    for f in &c.changed_files {
        if f.change == FileChange::Deleted || !t.files.contains(&f.path) {
            return ("high", "deleted_or_outside_declared_files");
        }
        let path = f.path.to_ascii_lowercase();
        if sensitive_declared_path(&path) {
            return ("high", "sensitive_path");
        }
        match path.rsplit_once('.').map(|(_, ext)| ext) {
            Some("md" | "txt") => {}
            Some("rs" | "ts" | "tsx" | "js" | "jsx" | "css" | "py" | "go" | "java" | "kt") => docs = false,
            _ => return ("high", "other_file_type"),
        }
    }
    if let Some(reason) = semantic::scan(patch) {
        return ("high", reason);
    }
    if docs { ("low", "verified_text") } else { ("medium", "verified_source") }
}

/// Shared sensitive-path criteria (snapshot secrets, odd characters, dot-dirs and the
/// risky filename keywords). Used by candidate risk classification and by plan-time
/// diagnostics, so both agree on what counts as sensitive.
pub(crate) fn sensitive_declared_path(lower_path: &str) -> bool {
    crate::worktree::snapshot::is_sensitive_path(lower_path)
        || !lower_path.bytes().all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
        || lower_path.split('/').any(|p| p.starts_with('.') || p.is_empty())
        || [
            "requirements",
            "cmakelists.txt",
            "constraints.txt",
            "manifest.txt",
            "pipfile",
            "secret",
            "token",
            "credential",
            "password",
            "auth",
            "permission",
            "security",
            "migration",
            "deploy",
            "workflow",
            "build.rs",
            "dockerfile",
            "config",
            "agents.md",
            "agents.local.md",
            "claude.md",
            "claude.local.md",
            "gemini.md",
            "copilot-instructions.md",
            "instructions.md",
            "agent.md",
            "skill.md",
        ]
        .iter()
        .any(|p| lower_path.contains(p))
}

/// Detect overlap with owner edits or earlier batches relative to this candidate's
/// own baseline. A later dependent task can still edit a file it inherited.
pub(super) fn check_overlap(run: &Run, c: &crate::worktree::Candidate, baseline: &str) -> Result<(), ApiErr> {
    if c.base_commit == baseline {
        return Ok(());
    }
    let changed = crate::checkpoint::run_git_bytes(
        Path::new(&run.cwd),
        &[
            "diff",
            "--no-relative",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--name-only",
            "-z",
            &c.base_commit,
            baseline,
            "--",
        ],
        &[],
        None,
    )
    .map_err(conflict)?;
    if changed.split(|b| *b == 0).any(|p| c.changed_files.iter().any(|f| p.eq_ignore_ascii_case(f.path.as_bytes()))) {
        return Err(conflict("Candidate overlaps newer workspace changes. Inspect individually."));
    }
    Ok(())
}

/// Recomputed server-side on submission. Keep the historical ten-field binding for runs
/// without verifyPolicy; only add the new policy field when a policy is present so prior
/// review IDs stay valid across the verifyPolicy upgrade.
fn review_id(run: &Run, task: &Task, attempt_id: &str, candidate: &str, patch_sha: &str, secret: &str) -> String {
    let binding = if run.verify_policy.is_some() {
        json!([
            run.id,
            run.coordinator.generation,
            run.goal,
            run.verify,
            run.verify_policy,
            task.id,
            task.execution_version,
            attempt_id,
            candidate,
            patch_sha,
            secret
        ])
    } else {
        json!([
            run.id,
            run.coordinator.generation,
            run.goal,
            run.verify,
            task.id,
            task.execution_version,
            attempt_id,
            candidate,
            patch_sha,
            secret
        ])
    };
    crypto::sha256_hex(binding.to_string().as_bytes())
}

fn inspect(core: &Core, run: &Run, t: &Task, check: bool) -> Result<Value, ApiErr> {
    let d = t.delivery.as_ref().ok_or_else(|| conflict("Missing delivery"))?;
    let token = d.candidate.as_ref().map(|c| c.commit.as_str()).or(d.provider_hash.as_deref());
    let mut row = json!({
        "taskId": t.id, "key": t.key, "candidate": token, "attemptId": d.attempt_id,
        "risk": "high", "reason": "non_git", "eligible": false
    });
    if d.integration_interrupted == Some(true) {
        row["reason"] = json!("integration_interrupted");
        return Ok(row);
    }
    let Some(c) = &d.candidate else { return Ok(row) };
    c.validate().map_err(conflict)?;
    if check {
        delivery::check(run, d, "batch preflight")?;
    }
    let bytes = crate::checkpoint::run_git_bytes(
        Path::new(&run.cwd),
        &[
            "diff",
            "--no-relative",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            &c.base_commit,
            &c.commit,
            "--",
        ],
        &[],
        None,
    )
    .map_err(conflict)?;
    let names = crate::checkpoint::run_git_bytes(
        Path::new(&run.cwd),
        &[
            "diff",
            "--no-relative",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--name-only",
            "-z",
            &c.base_commit,
            &c.commit,
            "--",
        ],
        &[],
        None,
    )
    .map_err(conflict)?;
    let paths: HashSet<_> = names.split(|b| *b == 0).filter(|p| !p.is_empty()).collect();
    if paths.len() != c.changed_files.len() || !c.changed_files.iter().all(|f| paths.contains(f.path.as_bytes())) {
        return Err(conflict("Candidate path list changed. Inspect individually."));
    }
    let attempt = core.drove.store.get_attempt(&d.attempt_id);
    let (level, reason) = match std::str::from_utf8(&bytes) {
        Ok(patch) => risk(t, attempt.as_ref(), patch),
        Err(_) => ("high", "non_utf8"),
    };
    let (level, reason) = if level != "high"
        && run.goal.as_ref().is_some_and(|g| {
            g.individual_paths.iter().any(|root| {
                let root = root.to_lowercase();
                c.changed_files.iter().any(|f| Path::new(&f.path.to_lowercase()).starts_with(&root))
            })
        }) {
        ("high", "individual_path")
    } else {
        (level, reason)
    };
    let eligible = matches!((policy(run), level), ("medium", "low" | "medium") | ("low", "low"));
    row["risk"] = json!(level);
    row["reason"] = json!(reason);
    row["truncated"] = json!(bytes.len() > PATCH_LIMIT);
    row["patch"] = json!(String::from_utf8_lossy(&bytes[..bytes.len().min(PATCH_LIMIT)]));
    row["verifyLogArtifactId"] = json!(attempt.and_then(|a| a.verify_log_artifact_id));
    row["eligible"] = json!(eligible);
    if eligible {
        row["reviewId"] = json!(review_id(
            run,
            t,
            &d.attempt_id,
            &c.commit,
            &crypto::sha256_hex(&bytes),
            &core.drove.coordinator_secret
        ));
    }
    Ok(row)
}

fn blockers(core: &Core, run: &Run, tasks: &[Task]) -> Result<(), ApiErr> {
    if !can_apply(run, run) {
        return Err(conflict("Active Run with goal.batchApproval low or medium required"));
    }
    if core.drove.store.has_pending_action(&run.id) {
        return Err(conflict("Resolve outstanding messages first"));
    }
    super::review_patch::validate_run_review_completion_guard(tasks)
}

pub(super) async fn candidates(
    core: &Arc<Core>,
    id: &str,
    session: Option<&str>,
    query: &BTreeMap<String, String>,
    body: Option<&Value>,
) -> Result<Value, ApiErr> {
    let run = core.drove.store.get_run(id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    if run.coordinator.host_session != "coordinator" && session != Some(run.coordinator.host_session.as_str()) {
        return Err(ApiErr::new(403, "fenced", "Only the run coordinator can review this batch"));
    }
    let tasks = core.drove.store.list_tasks(id);
    let allowed = blockers(core, &run, &tasks);
    let pending: Vec<_> = tasks.into_iter().filter(|t| t.status == TaskStatus::AwaitingApproval).collect();
    let worker = core.clone();
    let Some(body) = body else {
        let offset = query.get("offset").and_then(|s| s.parse::<usize>().ok()).unwrap_or_default();
        return tokio::task::spawn_blocking(move || {
            let mut rows = Vec::new();
            for t in pending.iter().skip(offset).take(PAGE) {
                let mut row = inspect(&worker, &run, t, false).unwrap_or_else(
                    |e| json!({"taskId": t.id, "key": t.key, "risk": "high", "eligible": false, "reason": e.message}),
                );
                if allowed.is_err()
                    && let Some(obj) = row.as_object_mut()
                {
                    obj.insert("eligible".into(), Value::Bool(false));
                    obj.remove("reviewId");
                }
                rows.push(row);
            }
            let next = offset.saturating_add(rows.len());
            json!({
                "runId": run.id, "policy": policy(&run), "blocked": allowed.err().map(|e| e.message),
                "total": pending.len(), "nextOffset": (next < pending.len()).then_some(next), "candidates": rows
            })
        })
        .await
        .map_err(|e| conflict(e.to_string()));
    };
    allowed?;
    let _permit = core.drove.try_complete_run(id).ok_or_else(|| conflict("Batch or completion already in progress"))?;
    let resume = if body.is_object() {
        Some(body["resume"].as_str().ok_or_else(|| conflict("Missing batch ID"))?)
    } else {
        None
    };
    let selections: Vec<Selection> =
        serde_json::from_value(if resume.is_some() { body["items"].clone() } else { body.clone() })
            .map_err(|_| ApiErr::new(400, "invalid_batch", "Expected an array of {taskId,candidate,reviewId}"))?;
    if selections.is_empty() || selections.len() > PAGE {
        return Err(ApiErr::new(400, "invalid_batch", "Select 1 to 8 candidates"));
    }
    let (run, items) = tokio::task::spawn_blocking(move || {
        let owner = crate::worktree::normalize_owner(Path::new(&run.cwd)).map_err(conflict)?;
        let baseline = crate::worktree::snapshot::current(&owner).map_err(conflict)?;
        let mut paths = HashSet::new();
        let mut items = Vec::new();
        for sel in selections {
            let task = pending
                .iter()
                .find(|t| t.id == sel.task_id)
                .ok_or_else(|| conflict("Unknown or no longer pending task"))?;
            let row = inspect(&worker, &run, task, true)?;
            if row["eligible"] != true || row["candidate"] != sel.candidate || row["reviewId"] != sel.review_id {
                return Err(conflict(format!("{} is stale or requires individual approval", task.id)));
            }
            let candidate = task
                .delivery
                .as_ref()
                .and_then(|d| d.candidate.as_ref())
                .ok_or_else(|| conflict("Batch approval requires a pinned Git candidate"))?;
            check_overlap(&run, candidate, &baseline.commit)?;
            for f in &candidate.changed_files {
                if !paths.insert(f.path.to_ascii_lowercase()) {
                    return Err(conflict("Duplicate task or overlapping files"));
                }
            }
            items.push((task.clone(), sel.candidate));
        }
        Ok((run, items))
    })
    .await
    .map_err(|e| conflict(e.to_string()))??;
    let mut batch = core.drove.store.start_batch(&run, &items, resume)?;
    let mut merged = Vec::new();
    for (i, (task, token)) in items.iter().enumerate() {
        match delivery::approve_reviewed(core, &run, task, token).await {
            Ok(value) => {
                core.drove.store.advance_batch(id, &mut batch, true)?;
                merged.push(json!({
                    "taskId": task.id, "candidate": token,
                    "landed": value["delivery"]["landed"]["landedCommit"],
                    "worktreeApplied": value["delivery"]["landed"]["worktreeApplied"]
                }));
            }
            Err(e) => {
                core.drove.store.advance_batch(id, &mut batch, false)?;
                let remaining: Vec<_> = items[i + 1..].iter().map(|(t, _)| &t.id).collect();
                return Ok(json!({
                    "ok": false, "batch":batch,"merged": merged, "remaining": remaining,
                    "failed": {"taskId": task.id, "error": e.code, "message": e.message}
                }));
            }
        }
    }
    Ok(json!({"ok": true, "batch":batch,"merged": merged}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_run(policy: Option<VerifyPolicy>) -> Run {
        serde_json::from_value(json!({
            "id": "run_compat",
            "objective": "compat",
            "cwd": "/repo",
            "coordinator": {"host": "local", "hostSession": "t1", "generation": 3},
            "maxConcurrency": 2,
            "status": "active",
            "verify": {"cmd": "cargo test"},
            "verifyPolicy": policy,
            "goal": {"batchApproval": "low"},
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    fn sample_task() -> Task {
        serde_json::from_value(json!({
            "id": "tsk_compat",
            "runId": "run_compat",
            "key": "fix",
            "title": "Fix",
            "spec": {"target": "a.txt", "change": "edit", "acceptance": "ok"},
            "status": "awaiting_approval",
            "executionVersion": 4,
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn review_id_keeps_legacy_binding_without_verify_policy_and_adds_policy_when_present() {
        let no_policy = sample_run(None);
        let task = sample_task();
        let binding = json!([
            no_policy.id,
            no_policy.coordinator.generation,
            no_policy.goal,
            no_policy.verify,
            task.id,
            task.execution_version,
            "att_1",
            "cand_1",
            "patch_sha",
            "secret"
        ]);
        assert_eq!(binding.as_array().map(Vec::len), Some(10));
        assert_eq!(
            review_id(&no_policy, &task, "att_1", "cand_1", "patch_sha", "secret"),
            crypto::sha256_hex(binding.to_string().as_bytes()),
            "runs without verifyPolicy must keep the historical reviewId binding"
        );
        let with_policy = sample_run(Some(VerifyPolicy {
            mode: Some("defer_to_run".into()),
            tasks: vec!["fix".into()],
            local_verify: BTreeMap::new(),
            command: Some("cargo test".into()),
        }));
        let policy_binding = json!([
            with_policy.id,
            with_policy.coordinator.generation,
            with_policy.goal,
            with_policy.verify,
            with_policy.verify_policy,
            task.id,
            task.execution_version,
            "att_1",
            "cand_1",
            "patch_sha",
            "secret"
        ]);
        assert_eq!(
            review_id(&with_policy, &task, "att_1", "cand_1", "patch_sha", "secret"),
            crypto::sha256_hex(policy_binding.to_string().as_bytes())
        );
        assert_ne!(
            review_id(&with_policy, &task, "att_1", "cand_1", "patch_sha", "secret"),
            review_id(&no_policy, &task, "att_1", "cand_1", "patch_sha", "secret")
        );
    }
}
