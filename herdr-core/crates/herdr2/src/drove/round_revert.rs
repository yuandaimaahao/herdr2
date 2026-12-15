//! Explicit coordinator takeover reverts of exact files to the current round's start point.
//! Preview is read-only and returns a workspace/task fingerprint token; apply requires that
//! token, persists an immutable recovery snapshot, writes only the selected regular files
//! inside the owned checkout, and invalidates the old candidate and approval evidence.
use super::http::ApiErr;
use super::inspect_read::safe_filter_path;
use super::routes::has_live_running_attempt;
use super::store::NewDaemonEvent;
use super::takeover::fenced_run;
use super::types::*;
use crate::runtime::Core;
use crate::worktree::{self, RecoveryOutcome, WorktreeState};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

fn invalid(reason: impl Into<String>) -> ApiErr {
    ApiErr::new(409, "invalid_state", reason)
}

fn stale_workspace(why: &str) -> ApiErr {
    ApiErr::new(
        409,
        "stale_workspace",
        format!(
            "{why}. The checkout, attempt, round start or task state changed; run h2 drove revert-round --dry-run again and confirm the new expectedTree."
        ),
    )
}

fn parse_files(body: &Value) -> Result<Vec<String>, ApiErr> {
    let arr = body["files"]
        .as_array()
        .ok_or_else(|| ApiErr::new(400, "invalid_params", "files must be an array of paths"))?;
    if arr.is_empty() {
        return Err(ApiErr::new(400, "invalid_params", "at least one exact file path is required"));
    }
    if arr.len() > 64 {
        return Err(ApiErr::new(400, "invalid_params", "at most 64 files may be reverted in one request"));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in arr {
        let raw = raw.as_str().ok_or_else(|| ApiErr::new(400, "invalid_params", "files entries must be strings"))?;
        let p = safe_filter_path(raw)?;
        if p != raw {
            return Err(ApiErr::new(
                400,
                "invalid_params",
                format!("--file {raw:?} must not contain surrounding whitespace"),
            ));
        }
        if worktree::is_sensitive_path(p) {
            return Err(ApiErr::new(422, "unsupported_file", format!("refusing to revert sensitive path {p:?}")));
        }
        if !seen.insert(p.to_string()) {
            return Err(ApiErr::new(400, "invalid_params", format!("duplicate file path {p:?}")));
        }
        out.push(p.to_string());
    }
    out.sort();
    Ok(out)
}

fn parse_expected_tree(body: &Value) -> Result<Option<String>, ApiErr> {
    let Some(raw) = body.get("expectedTree").filter(|v| !v.is_null()) else { return Ok(None) };
    let token =
        raw.as_str().map(str::trim).filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(
            || ApiErr::new(400, "invalid_params", "expectedTree must be the 64-char token from --dry-run"),
        )?;
    Ok(Some(token.to_string()))
}

struct Context {
    task: Task,
    run: Run,
    hold: TaskTakeover,
    delivery: Delivery,
    attempt: Attempt,
    hold_commit: String,
    hold_tree: String,
    round_commit: String,
    round_tree: String,
    end_tree: String,
}

struct RoundFile {
    path: String,
    mode: String,
    blob_oid: String,
    bytes: Vec<u8>,
    executable: bool,
    end_bytes: Option<Vec<u8>>,
    end_executable: Option<bool>,
    current_state: &'static str,
}

fn tree_file_bytes(dir: &Path, tree: &str, path: &str) -> Result<Option<(String, String, Vec<u8>)>, ApiErr> {
    match worktree::tree_regular_blob(dir, tree, path) {
        Ok(Some((mode, oid))) => {
            let bytes = worktree::read_blob(dir, &oid, worktree::ROUND_FILE_MAX_BYTES)
                .map_err(|e| ApiErr::new(422, "unsupported_file", format!("{path:?} in tree {tree}: {e}")))?;
            Ok(Some((mode, oid, bytes)))
        }
        Ok(None) => Ok(None),
        Err(e) => Err(ApiErr::new(422, "unsupported_file", format!("{path:?} in tree {tree}: {e}"))),
    }
}

fn load_context(core: &Core, id: &str, session: Option<&str>, body: &Value) -> Result<Context, ApiErr> {
    let task = core.drove.store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let run = fenced_run(core, &task, session)?;
    if run.trashed_at.is_some() || !matches!(run.status, RunStatus::Active | RunStatus::Paused) {
        return Err(invalid("Round revert needs an active or paused, untrashed run"));
    }
    let hold =
        task.takeover.as_deref().cloned().ok_or_else(|| invalid("Task is not held by a coordinator takeover"))?;
    if body["token"].as_str() != Some(hold.token.as_str()) {
        return Err(ApiErr::new(
            409,
            "stale_attempt",
            "Fencing token mismatch. Re-read the task; another coordinator generation may hold it.",
        ));
    }
    if task.status != hold.status_before
        || task.exec_phase != hold.exec_phase_before
        || task.delivery.as_ref() != hold.delivery_before.as_deref()
    {
        return Err(ApiErr::new(409, "task_changed", "The held task changed. Refresh before reverting."));
    }
    if hold.attempt_id.is_some()
        || task.status == TaskStatus::Running
        || matches!(task.exec_phase, Some(TaskPhase::Verifying | TaskPhase::Integrating))
        || has_live_running_attempt(core, &task)
    {
        return Err(ApiErr::new(409, "in_progress", "Coordinator verification or integration is still running"));
    }
    if task.review_circuit.as_ref().is_some_and(|rc| rc.stage == ReviewCircuitStage::AwaitingUserDecision) {
        return Err(ApiErr::new(
            409,
            "review_circuit_open",
            format!(
                "Task `{}` awaits an explicit user decision; resolve the review circuit before reverting files.",
                task.key
            ),
        ));
    }
    let delivery = task.delivery.clone().ok_or_else(|| invalid("No retained delivery on the held task"))?;
    if super::integrate::is_external(&run.cwd) || delivery.provider_base.is_some() || delivery.base.is_empty() {
        return Err(ApiErr::new(
            422,
            "unsupported_provider",
            "Round file revert is limited to held local Git takeover checkouts; provider/legacy deliveries are refused",
        ));
    }
    let dir = Path::new(&delivery.worktree);
    if !dir.is_dir() {
        return Err(ApiErr::new(422, "no_safe_checkout", format!("Retained checkout {} is gone", delivery.worktree)));
    }
    worktree::validate_owned_worktree(Path::new(&run.cwd), dir).map_err(|e| ApiErr::new(422, "no_safe_checkout", e))?;
    if worktree::git_head_of(dir).map_err(|e| ApiErr::new(422, "workspace_changed", e))? != delivery.base {
        return Err(ApiErr::new(
            422,
            "workspace_changed",
            format!("Retained checkout {} no longer sits on its base commit", delivery.worktree),
        ));
    }
    let (Some(hold_tree), Some(hold_commit)) = (hold.round_base_tree.clone(), hold.round_base_commit.clone()) else {
        return Err(ApiErr::new(
            422,
            "round_baseline_unavailable",
            "This takeover hold has no preserved round baseline (older data); only cumulative inspection is available",
        ));
    };
    worktree::round_snapshot_valid(dir, &hold_commit, &hold_tree)
        .map_err(|e| ApiErr::new(422, "invalid_round_baseline", format!("takeover round baseline is invalid: {e}")))?;

    let attempt_id = body["attempt"]
        .as_str()
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        })
        .ok_or_else(|| ApiErr::new(400, "invalid_attempt", "attempt must be an explicit attempt ID"))?;
    let attempts = core.drove.store.list_attempts(Some(&run.id), Some(&task.id), None);
    let attempt =
        attempts.iter().find(|a| a.id == attempt_id).cloned().ok_or_else(|| {
            ApiErr::new(404, "invalid_attempt", format!("Attempt {attempt_id:?} not found on this task"))
        })?;
    if attempt.kind.as_deref() == Some("review") {
        return Err(ApiErr::new(
            422,
            "invalid_attempt",
            "Round file revert requires an author/exec attempt, not a review attempt",
        ));
    }
    let latest =
        attempts.iter().rev().find(|a| a.kind.as_deref() != Some("review")).ok_or_else(|| {
            ApiErr::new(422, "invalid_attempt", "Task has no author/exec attempt for the current round")
        })?;
    if latest.id != attempt.id {
        return Err(ApiErr::new(
            409,
            "stale_attempt",
            format!(
                "Attempt {:?} is not the latest author/exec round attempt ({:?}); only the current round can be reverted",
                attempt.id, latest.id
            ),
        ));
    }
    let (Some(round_tree), Some(round_commit)) = (attempt.round_base_tree.clone(), attempt.round_base_commit.clone())
    else {
        return Err(ApiErr::new(
            422,
            "round_baseline_unavailable",
            "The selected attempt has no preserved round baseline (older data); refusing round file revert",
        ));
    };
    worktree::round_snapshot_valid(dir, &round_commit, &round_tree)
        .map_err(|e| ApiErr::new(422, "invalid_round_baseline", format!("attempt round baseline is invalid: {e}")))?;
    if attempt.route_reason == "coordinator_takeover" && (round_commit != hold_commit || round_tree != hold_tree) {
        return Err(ApiErr::new(
            422,
            "invalid_round_baseline",
            "coordinator attempt round start does not match the takeover baseline",
        ));
    }
    let end_tree = super::rounds::attempt_end_tree(dir, &delivery, &attempts, &attempt)
        .map_err(|e| ApiErr::new(422, "invalid_round_baseline", format!("attempt end tree is invalid: {e}")))?;
    let Some(end_tree) = end_tree else {
        return Err(ApiErr::new(
            422,
            "round_end_unavailable",
            "Cannot establish the selected attempt's final tree to guard against post-takeover edits; refusing revert",
        ));
    };
    Ok(Context { task, run, hold, delivery, attempt, hold_commit, hold_tree, round_commit, round_tree, end_tree })
}

fn inspect_state(ctx: &Context) -> Result<WorktreeState, ApiErr> {
    worktree::inspect_worktree_state(Path::new(&ctx.delivery.worktree), &ctx.delivery.base).map_err(|e| {
        ApiErr::new(422, "unsafe_workspace", format!("Cannot inspect workspace safely for round revert: {e}"))
    })
}

fn prepare_files(ctx: &Context, paths: &[String]) -> Result<Vec<RoundFile>, ApiErr> {
    let dir = Path::new(&ctx.delivery.worktree);
    let unmerged = worktree::unmerged_index_paths(dir)
        .map_err(|e| ApiErr::new(422, "unsafe_workspace", format!("Cannot inspect index: {e}")))?;
    if !unmerged.is_empty() {
        return Err(ApiErr::new(422, "staged_changes", "Index has unmerged entries; refusing to revert files"));
    }
    let staged = worktree::staged_index_paths(dir, &ctx.delivery.base)
        .map_err(|e| ApiErr::new(422, "unsafe_workspace", format!("Cannot inspect staged index state: {e}")))?;
    if !staged.is_empty() {
        return Err(ApiErr::new(
            422,
            "staged_changes",
            format!("Staged index changes are not supported for round revert: {}", staged.join(", ")),
        ));
    }
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        if worktree::ignored_untracked_path(dir, path)
            .map_err(|e| ApiErr::new(422, "unsafe_workspace", format!("Cannot inspect ignore rules: {e}")))?
        {
            return Err(ApiErr::new(422, "ignored_file", format!("Ignored file {path:?} cannot be reverted")));
        }
        if worktree::git_attributes_convert(dir, path)
            .map_err(|e| ApiErr::new(422, "unsafe_workspace", format!("Cannot inspect Git attributes: {e}")))?
        {
            return Err(ApiErr::new(
                422,
                "unsupported_git_attributes",
                format!("Git attributes or core.autocrlf may transform {path:?}; refusing a silent conversion"),
            ));
        }
        let Some((mode, oid, bytes)) = tree_file_bytes(dir, &ctx.round_tree, path)? else {
            return Err(ApiErr::new(
                422,
                "file_not_in_round_baseline",
                format!(
                    "{path:?} is not a regular file tracked at the selected attempt's round start (new/untracked/ignored)"
                ),
            ));
        };
        let end = tree_file_bytes(dir, &ctx.end_tree, path)?;
        let hold = tree_file_bytes(dir, &ctx.hold_tree, path)?;
        let end_bytes = end.as_ref().map(|(_, _, b)| b.as_slice());
        let hold_bytes = hold.as_ref().map(|(_, _, b)| b.as_slice());
        let end_exec = end.as_ref().map(|(m, _, _)| m == "100755");
        let hold_exec = hold.as_ref().map(|(m, _, _)| m == "100755");
        if end_bytes != hold_bytes || end_exec != hold_exec {
            return Err(ApiErr::new(
                409,
                "workspace_changed",
                format!(
                    "Author final state and takeover snapshot disagree for {path:?} (content or executable bit); refusing to revert from an unreliable round boundary"
                ),
            ));
        }
        let (current, current_mode) = worktree::read_round_target_state(dir, path)
            .map_err(|e| ApiErr::new(422, "unsupported_file", format!("{path:?}: {e}")))?;
        let current_exec = current_mode.map(|m| m & 0o111 != 0);
        if current.as_deref() != end_bytes || current_exec != end_exec {
            return Err(ApiErr::new(
                409,
                "target_changed",
                format!(
                    "{path:?} differs from the author attempt's final/takeover state (content, missing state or executable bit); post-takeover or concurrent edits are never overwritten"
                ),
            ));
        }
        if end_bytes == Some(bytes.as_slice()) {
            return Err(ApiErr::new(
                422,
                "no_change_in_round",
                format!(
                    "{path:?} was not changed by the selected attempt relative to its round start; nothing to revert"
                ),
            ));
        }
        out.push(RoundFile {
            path: path.clone(),
            executable: mode == "100755",
            mode,
            blob_oid: oid,
            bytes,
            end_bytes: end.map(|(_, _, b)| b),
            end_executable: end_exec,
            current_state: if current.is_some() { "modified" } else { "deleted" },
        });
    }
    Ok(out)
}

fn fingerprint_token(ctx: &Context, files: &[RoundFile], state: &WorktreeState, paths: &[String]) -> String {
    let file_rows: Vec<Value> = files
        .iter()
        .map(|f| {
            json!({
                "path": f.path,
                "mode": f.mode,
                "blobOid": f.blob_oid,
                "executable": f.executable,
                "endExecutable": f.end_executable,
                "currentState": f.current_state,
            })
        })
        .collect();
    super::crypto::sha256_hex(
        json!({
            "mode": "round_file_revert",
            "taskId": ctx.task.id,
            "taskKey": ctx.task.key,
            "runId": ctx.run.id,
            "generation": ctx.run.coordinator.generation,
            "executionVersion": ctx.task.execution_version.unwrap_or(0),
            "holdTokenHash": super::crypto::sha256_hex(ctx.hold.token.as_bytes()),
            "attemptId": ctx.attempt.id,
            "attemptRoundBaseCommit": ctx.round_commit,
            "attemptRoundBaseTree": ctx.round_tree,
            "authorEndTree": ctx.end_tree,
            "takeoverRoundBaseCommit": ctx.hold_commit,
            "takeoverRoundBaseTree": ctx.hold_tree,
            "candidate": ctx.delivery.candidate.as_ref().map(|c| c.commit.clone()),
            "paths": paths,
            "files": file_rows,
            "worktreeFingerprint": state.fingerprint,
            "head": state.head,
        })
        .to_string()
        .as_bytes(),
    )
}

fn files_json(files: &[RoundFile]) -> Vec<Value> {
    files
        .iter()
        .map(|f| {
            json!({
                "path": f.path,
                "action": "restore",
                "currentState": f.current_state,
                "mode": f.mode,
                "blobOid": f.blob_oid,
                "bytes": f.bytes.len(),
                "executable": f.executable,
            })
        })
        .collect()
}

fn context_summary(ctx: &Context) -> Value {
    json!({
        "taskId": ctx.task.id,
        "taskKey": ctx.task.key,
        "attemptId": ctx.attempt.id,
        "roundBaseCommit": ctx.round_commit,
        "roundBaseTree": ctx.round_tree,
        "authorEndTree": ctx.end_tree,
        "takeoverRoundBaseCommit": ctx.hold_commit,
        "takeoverRoundBaseTree": ctx.hold_tree,
        "base": ctx.delivery.base,
        "worktree": ctx.delivery.worktree,
    })
}

pub(super) async fn revert_round_http(
    core: &Arc<Core>,
    id: &str,
    session: Option<&str>,
    body: &Value,
) -> Result<Value, ApiErr> {
    let dry_run = body["dryRun"].as_bool() == Some(true);
    let expected = parse_expected_tree(body)?;
    if !dry_run && expected.is_none() {
        return Err(ApiErr::new(
            400,
            "invalid_params",
            "Applying a round revert requires expectedTree from h2 drove revert-round --dry-run",
        ));
    }
    let session_owned = session.map(str::to_string);
    let body_owned = body.clone();
    if dry_run {
        let core = core.clone();
        let id = id.to_string();
        return tokio::task::spawn_blocking(move || {
            revert_round_blocking(&core, &id, session_owned.as_deref(), &body_owned, true)
        })
        .await
        .map_err(|e| ApiErr::new(500, "internal", format!("round revert preview panicked: {e}")))?;
    }
    let task = core.drove.store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let run = core.drove.store.get_run(&task.run_id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    let guard = core.drove.run_merge_lock(&run.id).lock_owned().await;
    let core = core.clone();
    let id = id.to_string();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        revert_round_blocking(&core, &id, session_owned.as_deref(), &body_owned, false)
    })
    .await
    .map_err(|e| ApiErr::new(500, "internal", format!("round revert apply panicked: {e}")))?
}

fn revert_round_blocking(
    core: &Core,
    id: &str,
    session: Option<&str>,
    body: &Value,
    dry_run: bool,
) -> Result<Value, ApiErr> {
    let ctx = load_context(core, id, session, body)?;
    let paths = parse_files(body)?;
    let dir = Path::new(&ctx.delivery.worktree);
    let state = inspect_state(&ctx)?;
    let files = prepare_files(&ctx, &paths)?;
    let token = fingerprint_token(&ctx, &files, &state, &paths);
    if dry_run {
        return Ok(json!({
            "ok": true,
            "dryRun": true,
            "mode": "round_file_revert",
            "taskId": ctx.task.id,
            "taskKey": ctx.task.key,
            "attemptId": ctx.attempt.id,
            "roundBaseCommit": ctx.round_commit,
            "roundBaseTree": ctx.round_tree,
            "authorEndTree": ctx.end_tree,
            "takeoverRoundBaseCommit": ctx.hold_commit,
            "takeoverRoundBaseTree": ctx.hold_tree,
            "base": ctx.delivery.base,
            "worktree": ctx.delivery.worktree,
            "files": files_json(&files),
            "affectedPaths": paths,
            "expectedTree": token,
            "requiresReverify": true,
            "summary": format!(
                "would restore {} exact file(s) to round start {}; old candidate/evidence will be invalidated and verification required",
                files.len(),
                ctx.round_commit
            ),
        }));
    }
    let expected = parse_expected_tree(body)?
        .ok_or_else(|| ApiErr::new(400, "invalid_params", "expectedTree is required for apply"))?;
    if token != expected {
        return Err(stale_workspace("Workspace or task fingerprint changed since the dry-run preview"));
    }
    let index_before = worktree::index_digest(dir)
        .map_err(|e| ApiErr::new(422, "unsafe_workspace", format!("Cannot digest index: {e}")))?;
    let recovery_id = super::crypto::rand_id("drove_revert");
    let recovery_ref =
        match worktree::save_verified(Path::new(&ctx.run.cwd), dir, &ctx.delivery.base, &recovery_id, None) {
            RecoveryOutcome::Complete { reference, fingerprint } if fingerprint == state.fingerprint => reference,
            RecoveryOutcome::Clean { fingerprint } if fingerprint == state.fingerprint => {
                worktree::pin_recovery_ref(dir, &ctx.delivery.base, &recovery_id).map_err(|e| {
                    ApiErr::new(500, "recovery_failed", format!("Cannot persist recovery snapshot: {e}"))
                })?
            }
            RecoveryOutcome::Incomplete { reference, uncovered, .. } => {
                let sample: Vec<String> =
                    uncovered.iter().take(6).map(|u| format!("{} ({})", u.path, u.reason)).collect();
                let suffix = reference.as_deref().map(|r| format!("; partial snapshot at {r}")).unwrap_or_default();
                return Err(ApiErr::new(
                    422,
                    "recovery_incomplete",
                    format!("Cannot persist a complete recovery snapshot before revert: {}{suffix}", sample.join(", ")),
                ));
            }
            RecoveryOutcome::Failed { reason } => {
                return Err(ApiErr::new(500, "recovery_failed", format!("Cannot persist recovery snapshot: {reason}")));
            }
            _ => return Err(stale_workspace("Workspace changed while persisting the recovery snapshot")),
        };
    if !recovery_ref.starts_with("refs/herdr2/recovery/") {
        return Err(ApiErr::new(500, "recovery_failed", "Recovery snapshot did not return an immutable recovery ref"));
    }
    let after_snapshot = inspect_state(&ctx)?;
    if after_snapshot.fingerprint != state.fingerprint {
        return Err(stale_workspace("Workspace changed after the recovery snapshot"));
    }

    let old_candidate = ctx.delivery.candidate.clone();
    let mut cleaned = ctx.delivery.clone();
    cleaned.candidate = None;
    cleaned.provider_hash = None;
    cleaned.refresh_required = false;
    cleaned.integration_interrupted = None;
    let requires_rework = matches!(ctx.task.status, TaskStatus::AwaitingApproval | TaskStatus::Succeeded);
    let new_status = if requires_rework { TaskStatus::Ready } else { ctx.task.status };
    let new_phase = if requires_rework { Some(TaskPhase::Rework) } else { ctx.task.exec_phase };
    let task_before = ctx.task.clone();
    let hold_token = ctx.hold.token.clone();
    // Invalidate the old candidate/evidence BEFORE any file write inside the merge lock:
    // even a mid-write failure can no longer reuse or approve the previous evidence.
    let updated = core.drove.store.change_task(
        &task_before.id,
        |t| {
            t.takeover.as_ref().is_some_and(|k| k.token == hold_token && k.attempt_id.is_none())
                && t.status == task_before.status
                && t.exec_phase == task_before.exec_phase
                && t.execution_version == task_before.execution_version
                && t.delivery == task_before.delivery
        },
        |t| {
            t.execution_version = Some(t.execution_version.unwrap_or(0).saturating_add(1));
            t.delivery = Some(cleaned.clone());
            t.result = None;
            t.candidate_result = None;
            t.review_state = None;
            t.status = new_status;
            t.exec_phase = new_phase;
            if let Some(k) = t.takeover.as_mut() {
                k.status_before = new_status;
                k.exec_phase_before = new_phase;
                k.delivery_before = Some(Box::new(cleaned.clone()));
                k.expected_candidate = None;
                k.attempt_id = None;
            }
        },
    );
    let Some(updated) = updated else {
        return Err(ApiErr::new(
            409,
            "task_changed",
            format!(
                "Task changed while applying the round revert; no files were changed. Recovery snapshot {recovery_ref} is retained."
            ),
        ));
    };
    if let Some(c) = old_candidate.as_ref() {
        let _ = worktree::drop_candidate_ref(Path::new(&ctx.run.cwd), c);
    }
    let fail_after_invalidate = |status: u16, code: &str, why: String| -> ApiErr {
        let detail = format!(
            "{why}; old candidate/evidence were invalidated and verification is required; recovery snapshot {recovery_ref}"
        );
        core.drove.store.append_daemon_event(NewDaemonEvent {
            run_id: Some(ctx.run.id.clone()),
            task_id: Some(task_before.id.clone()),
            attempt_id: Some(ctx.attempt.id.clone()),
            worker_id: Some("coordinator".into()),
            message_id: None,
            category: "takeover".into(),
            kind: "task_round_revert".into(),
            status: "failed".into(),
            title: format!("Coordinator round revert failed on `{}`", task_before.key),
            detail: Some(detail),
            duration_ms: None,
            tokens: None,
            cost: None,
        });
        ApiErr::new(
            status,
            code,
            format!(
                "{why}. Old candidate/evidence were invalidated; verification is required. Recovery snapshot: {recovery_ref}"
            ),
        )
    };
    for f in &files {
        worktree::write_round_target(dir, &f.path, &f.bytes, f.executable, f.end_bytes.as_deref(), f.end_executable)
            .map_err(|e| {
                fail_after_invalidate(422, "revert_write_failed", format!("Reverting {:?} failed: {e}", f.path))
            })?;
    }
    for f in &files {
        let got = worktree::read_round_target(dir, &f.path).map_err(|e| {
            fail_after_invalidate(500, "revert_verify_failed", format!("Cannot read back {:?}: {e}", f.path))
        })?;
        if got.as_deref() != Some(f.bytes.as_slice()) {
            return Err(fail_after_invalidate(
                500,
                "revert_verify_failed",
                format!("Reverted file {:?} did not match the round baseline blob", f.path),
            ));
        }
    }
    let index_after = worktree::index_digest(dir).map_err(|e| {
        fail_after_invalidate(500, "revert_verify_failed", format!("Cannot digest index after revert: {e}"))
    })?;
    if index_before != index_after {
        return Err(fail_after_invalidate(
            500,
            "revert_verify_failed",
            "Index changed while reverting files (must stay untouched)".into(),
        ));
    }
    if worktree::git_head_of(dir).map_err(|e| fail_after_invalidate(500, "revert_verify_failed", e))?
        != ctx.delivery.base
    {
        return Err(fail_after_invalidate(500, "revert_verify_failed", "Checkout HEAD changed during revert".into()));
    }
    let unmerged =
        worktree::unmerged_index_paths(dir).map_err(|e| fail_after_invalidate(500, "revert_verify_failed", e))?;
    let staged = worktree::staged_index_paths(dir, &ctx.delivery.base)
        .map_err(|e| fail_after_invalidate(500, "revert_verify_failed", e))?;
    if !unmerged.is_empty() || !staged.is_empty() {
        return Err(fail_after_invalidate(
            500,
            "revert_verify_failed",
            "Index became dirty while reverting files".into(),
        ));
    }

    let detail = format!(
        "Restored {} to round start {} and invalidated the previous candidate/approval evidence; recovery snapshot {recovery_ref}",
        paths.join(", "),
        ctx.attempt.id
    );
    core.drove.store.append_daemon_event(NewDaemonEvent {
        run_id: Some(ctx.run.id.clone()),
        task_id: Some(task_before.id.clone()),
        attempt_id: Some(ctx.attempt.id.clone()),
        worker_id: Some("coordinator".into()),
        message_id: None,
        category: "takeover".into(),
        kind: "task_round_revert".into(),
        status: "ok".into(),
        title: format!("Coordinator reverted {} file(s) on `{}`", files.len(), task_before.key),
        detail: Some(detail),
        duration_ms: None,
        tokens: None,
        cost: None,
    });
    core.drove.wake_scheduler();
    Ok(json!({
        "ok": true,
        "dryRun": false,
        "mode": "round_file_revert",
        "taskId": updated.id,
        "taskKey": updated.key,
        "attemptId": ctx.attempt.id,
        "roundBaseCommit": ctx.round_commit,
        "roundBaseTree": ctx.round_tree,
        "authorEndTree": ctx.end_tree,
        "takeoverRoundBaseCommit": ctx.hold_commit,
        "takeoverRoundBaseTree": ctx.hold_tree,
        "revertedPaths": paths,
        "files": files_json(&files),
        "recoveryRef": recovery_ref,
        "requiresReverify": true,
        "candidate": Value::Null,
        "status": updated.status,
        "executionVersion": updated.execution_version,
        "invalidated": {
            "candidate": old_candidate.as_ref().map(|c| c.commit.clone()),
            "reviewState": true,
            "result": true,
            "evidence": true,
        },
        "nextActions": [
            {
                "kind": "verify",
                "taskId": updated.id,
                "hint": format!("Re-run h2 drove verify {} with the current takeover token; a fresh candidate and review/approval are required", updated.key),
            },
            {
                "kind": "diff",
                "taskId": updated.id,
                "hint": format!("Inspect the reworked round with h2 drove diff {} --run {} --attempt {}", updated.key, ctx.run.id, ctx.attempt.id),
            }
        ],
        "summary": context_summary(&ctx),
    }))
}
