//! Per-round baseline capture, explicit increment diff, and reviewer patch selection.
//! Initial baseline (`Delivery.base`), every round's actual start (`Attempt.round_base_*`),
//! and the final cumulative candidate stay distinct; default diff/approval/merge remain cumulative.
use super::http::ApiErr;
use super::types::*;
use crate::runtime::Core;
use crate::worktree;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RoundBase {
    pub commit: String,
    pub tree: String,
}

/// Captures the actual worktree tree at attempt start before the worker/coordinator edits.
/// Git uses a hidden snapshot commit/ref; commit-backed providers use a manifest snapshot.
pub(super) fn capture_round_base(run: &Run, delivery: &Delivery) -> Result<Option<RoundBase>, String> {
    if let Some(base) = delivery.provider_base.as_deref() {
        return match worktree::provider::create(Path::new(&run.cwd), Path::new(&delivery.worktree), Some(base)) {
            Ok(pin) => Ok(Some(RoundBase { commit: pin.id, tree: pin.tree })),
            Err(_) => Ok(None),
        };
    }
    if delivery.base.is_empty() {
        return Ok(None);
    }
    worktree::validate_owned_worktree(Path::new(&run.cwd), Path::new(&delivery.worktree))?;
    let snap = worktree::pin_round_start(Path::new(&delivery.worktree), &delivery.base)?;
    Ok(Some(RoundBase { commit: snap.commit, tree: snap.tree }))
}

pub(super) fn store_attempt_round_base(core: &Core, attempt_id: &str, base: Option<&RoundBase>) {
    if let Some(base) = base {
        let _ = core.drove.store.update_attempt(attempt_id, |a| {
            a.round_base_tree = Some(base.tree.clone());
            a.round_base_commit = Some(base.commit.clone());
        });
    }
}

pub(super) struct ReviewPatches {
    pub round: String,
    pub cumulative: String,
    pub fallback_reason: Option<String>,
    /// True when this attempt itself starts from an earlier round (task rework attempt),
    /// so even its first review round must prioritize the attempt-local round diff.
    pub rework_attempt: bool,
}

/// Chooses the reviewer's primary patch and a cumulative context patch. Supported Git and
/// commit-backed provider attempts with a preserved round baseline get true round deltas:
/// within one attempt, review round >1 diffs from the prior review tree; a rework attempt
/// diffs from its own actual round start. Older/unsupported data falls back to cumulative
/// with an explicit reason.
pub(super) fn review_patches(run: &Run, delivery: &Delivery, attempt: &Attempt) -> Option<ReviewPatches> {
    if let Some(c) =
        delivery.candidate.as_ref().filter(|_| delivery.provider_base.is_none() && !delivery.base.is_empty())
    {
        let dir = Path::new(&delivery.worktree);
        let cumulative = worktree::diff_patch(dir, c, &[]).ok()?;
        let start_tree = match (attempt.round_base_tree.as_deref(), attempt.round_base_commit.as_deref()) {
            (Some(tree), Some(commit)) if worktree::round_snapshot_valid(dir, commit, tree).is_ok() => Some(tree),
            _ => None,
        };
        if let Some(tree) = start_tree {
            let initial_tree = worktree::commit_tree(dir, &delivery.base).unwrap_or_default();
            let end_tree = if attempt.id == delivery.attempt_id {
                Some(c.tree.clone())
            } else {
                attempt.review_round.as_ref().and_then(|r| r.tree_sha.clone())
            };
            let rework_attempt =
                !initial_tree.is_empty() && tree != initial_tree && end_tree.as_deref().is_some_and(|end| end != tree);
            if let Some(end) = end_tree {
                // A second review round inside the same attempt must isolate the changes
                // since the prior review tree, including reversions.
                let prior_review_tree = attempt.review_round.as_ref().and_then(|r| r.tree_sha.as_deref());
                if let Some(prev) = prior_review_tree
                    && let Ok(round) = worktree::tree_diff(dir, prev, &end)
                {
                    return Some(ReviewPatches { round, cumulative, fallback_reason: None, rework_attempt });
                }
                if let Ok(round) = worktree::tree_diff(dir, tree, &end) {
                    return Some(ReviewPatches { round, cumulative, fallback_reason: None, rework_attempt });
                }
            }
        }
        return Some(ReviewPatches {
            round: cumulative.clone(),
            cumulative,
            fallback_reason: Some(
                "round baseline snapshot unavailable; this round's patch is the author export and is not snapshot-verified"
                    .into(),
            ),
            rework_attempt: false,
        });
    }
    if delivery.provider_base.is_some() {
        let cumulative = super::delivery::candidate_patch(run, delivery).ok()?;
        if let (Some(current), Some(start)) = (delivery.provider_hash.as_deref(), attempt.round_base_commit.as_deref())
            && valid_oid(start)
            && let Ok(diff) = worktree::provider::diff(Path::new(&run.cwd), current, Some(start), None)
            && !diff.truncated
        {
            let rework_attempt =
                delivery.provider_base.as_deref().is_some_and(|base| start != base) && current != start;
            return Some(ReviewPatches { round: diff.patch, cumulative, fallback_reason: None, rework_attempt });
        }
        return Some(ReviewPatches {
            round: cumulative.clone(),
            cumulative,
            fallback_reason: Some(
                "provider round snapshot comparison unavailable; this round's patch is the author export and is not snapshot-verified"
                    .into(),
            ),
            rework_attempt: false,
        });
    }
    None
}

fn valid_oid(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn candidate_token(d: &Delivery) -> Option<&str> {
    d.candidate.as_ref().map(|c| c.commit.as_str()).or(d.provider_hash.as_deref())
}

fn base_token(d: &Delivery) -> String {
    d.provider_base.clone().unwrap_or_else(|| d.base.clone())
}

fn cumulative_response(
    task: &Task,
    d: &Delivery,
    attempt: &Attempt,
    cumulative: String,
    reason: impl Into<String>,
) -> Value {
    json!({
        "taskId": task.id,
        "taskKey": task.key,
        "status": task.status,
        "delivery": d,
        "attemptId": attempt.id,
        "mode": "cumulative",
        "roundDiff": false,
        "roundAvailable": false,
        "reason": reason.into(),
        "base": base_token(d),
        "candidate": candidate_token(d),
        "patch": cumulative,
    })
}

/// End tree of an attempt's round: the pinned candidate tree for the current delivery
/// attempt, otherwise the next non-review attempt's actual round-start snapshot (which is
/// the previous round's final state), then the pinned review tree as a last fallback.
pub(super) fn attempt_end_tree(
    dir: &Path,
    delivery: &Delivery,
    attempts: &[Attempt],
    attempt: &Attempt,
) -> Result<Option<String>, String> {
    if attempt.id == delivery.attempt_id
        && let Some(c) = delivery.candidate.as_ref()
    {
        c.validate()?;
        return Ok(Some(c.tree.clone()));
    }
    let Some(pos) = attempts.iter().position(|a| a.id == attempt.id) else { return Ok(None) };
    for next in attempts.iter().skip(pos + 1).filter(|a| a.kind.as_deref() != Some("review")) {
        if let (Some(tree), Some(commit)) = (next.round_base_tree.as_deref(), next.round_base_commit.as_deref()) {
            worktree::round_snapshot_valid(dir, commit, tree)?;
            return Ok(Some(tree.to_string()));
        }
    }
    Ok(attempt.review_round.as_ref().and_then(|r| r.tree_sha.clone()))
}

/// Explicit round-vs-start diff (`GET /api/tasks/{id}/diff?attempt[=ATTEMPT]`).
/// Default diff remains cumulative; requests for attempts without a reliable round baseline
/// return the cumulative patch plus an explicit `mode: "cumulative"` reason.
pub(super) fn attempt_diff_http(core: &Arc<Core>, id: &str, query: &BTreeMap<String, String>) -> Result<Value, ApiErr> {
    let task = core.drove.store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let run = core.drove.store.get_run(&task.run_id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    let d =
        task.delivery.as_ref().ok_or_else(|| ApiErr::new(409, "invalid_state", "No isolated delivery on the task"))?;
    let requested = query.get("attempt").map(|s| s.trim()).filter(|s| !s.is_empty());
    let attempt_id = requested.unwrap_or(d.attempt_id.as_str()).to_string();
    let attempts = core.drove.store.list_attempts(Some(&run.id), Some(&task.id), None);
    let attempt =
        attempts.iter().find(|a| a.id == attempt_id).cloned().ok_or_else(|| {
            ApiErr::new(404, "invalid_attempt", format!("Attempt {attempt_id:?} not found on this task"))
        })?;
    if attempt.kind.as_deref() == Some("review") {
        return Err(ApiErr::new(
            422,
            "invalid_attempt",
            "Round diff requires a task author/exec attempt, not a review attempt",
        ));
    }
    let cumulative = super::delivery::candidate_patch(&run, d)?;

    if let Some(c) = d.candidate.as_ref().filter(|_| d.provider_base.is_none() && !d.base.is_empty()) {
        c.validate().map_err(|e| ApiErr::new(422, "invalid_round_baseline", e))?;
        let (Some(tree), Some(commit)) = (attempt.round_base_tree.as_deref(), attempt.round_base_commit.as_deref())
        else {
            return Ok(cumulative_response(
                &task,
                d,
                &attempt,
                cumulative,
                "attempt has no preserved round baseline (older data); only cumulative candidate diff is available",
            ));
        };
        worktree::round_snapshot_valid(Path::new(&d.worktree), commit, tree).map_err(|e| {
            ApiErr::new(422, "invalid_round_baseline", format!("attempt round baseline is invalid: {e}"))
        })?;
        let end_tree = match attempt_end_tree(Path::new(&d.worktree), d, &attempts, &attempt) {
            Ok(Some(tree)) => tree,
            Ok(None) => {
                return Ok(cumulative_response(
                    &task,
                    d,
                    &attempt,
                    cumulative,
                    "attempt has no pinned end tree; only cumulative candidate diff is available",
                ));
            }
            Err(e) => {
                return Err(ApiErr::new(422, "invalid_round_baseline", format!("attempt end tree is invalid: {e}")));
            }
        };
        let patch = worktree::tree_diff(Path::new(&d.worktree), tree, &end_tree)
            .map_err(|e| ApiErr::new(422, "invalid_round_baseline", format!("round diff failed: {e}")))?;
        return Ok(json!({
            "taskId": task.id,
            "taskKey": task.key,
            "status": task.status,
            "delivery": d,
            "attemptId": attempt.id,
            "mode": "round",
            "roundDiff": true,
            "roundAvailable": true,
            "roundBaseCommit": commit,
            "roundBaseTree": tree,
            "roundEndTree": end_tree,
            "base": d.base,
            "candidate": c.commit,
            "patch": patch,
        }));
    }

    if d.provider_base.is_some() {
        if let (Some(current), Some(start)) = (d.provider_hash.as_deref(), attempt.round_base_commit.as_deref()) {
            if !valid_oid(start) {
                return Err(ApiErr::new(422, "invalid_round_baseline", "provider round base manifest id is invalid"));
            }
            match worktree::provider::diff(Path::new(&run.cwd), current, Some(start), None) {
                Ok(diff) if !diff.truncated => {
                    return Ok(json!({
                        "taskId": task.id,
                        "taskKey": task.key,
                        "status": task.status,
                        "delivery": d,
                        "attemptId": attempt.id,
                        "mode": "round",
                        "roundDiff": true,
                        "roundAvailable": true,
                        "roundBaseCommit": start,
                        "roundBaseTree": attempt.round_base_tree,
                        "base": base_token(d),
                        "candidate": current,
                        "patch": diff.patch,
                    }));
                }
                Ok(_) => {
                    return Ok(cumulative_response(
                        &task,
                        d,
                        &attempt,
                        cumulative,
                        "provider round diff was truncated; only cumulative candidate diff is available",
                    ));
                }
                Err(e) => {
                    return Ok(cumulative_response(
                        &task,
                        d,
                        &attempt,
                        cumulative,
                        format!(
                            "provider cannot reliably compare this round ({e}); only cumulative candidate diff is available"
                        ),
                    ));
                }
            }
        }
        return Ok(cumulative_response(
            &task,
            d,
            &attempt,
            cumulative,
            "attempt has no preserved provider round baseline (older data); only cumulative candidate diff is available",
        ));
    }
    if d.provider_hash.is_some() {
        return Ok(cumulative_response(
            &task,
            d,
            &attempt,
            cumulative,
            "legacy provider only supports cumulative candidate diff; round comparison unavailable",
        ));
    }
    Ok(cumulative_response(
        &task,
        d,
        &attempt,
        cumulative,
        "this delivery has no comparable round baseline; only cumulative candidate diff is available",
    ))
}

fn round_ref_oid(s: Option<&String>) -> Option<String> {
    let s = s?;
    ((s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.clone())
}

fn collect_round_commits(core: &Core, run_id: &str) -> Vec<String> {
    let mut out = Vec::new();
    for task in core.drove.store.list_tasks(run_id) {
        if let Some(hold) = task.takeover.as_ref()
            && let Some(oid) = round_ref_oid(hold.round_base_commit.as_ref())
        {
            out.push(oid);
        }
    }
    for att in core.drove.store.list_attempts(Some(run_id), None, None) {
        if let Some(oid) = round_ref_oid(att.round_base_commit.as_ref()) {
            out.push(oid);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Collects round snapshot commits owned by this Run before permanent deletion.
pub(super) fn run_round_commits(core: &Core, run_id: &str) -> Vec<String> {
    collect_round_commits(core, run_id)
}

/// Drops only round refs recorded by the deleted Run that no remaining task/attempt references,
/// validating each ref's expected object id before deletion.
pub(super) fn cleanup_run_round_refs(core: &Core, repo_root: &Path, commits: &[String]) {
    if commits.is_empty() {
        return;
    }
    let mut remaining = std::collections::HashSet::new();
    for run in core.drove.store.list_runs() {
        remaining.extend(collect_round_commits(core, &run.id));
    }
    for commit in commits {
        if remaining.contains(commit) {
            continue;
        }
        if let Err(e) = worktree::drop_round_ref(repo_root, commit) {
            eprintln!("drove: preserving round ref for {commit}: {e}");
        }
    }
}
