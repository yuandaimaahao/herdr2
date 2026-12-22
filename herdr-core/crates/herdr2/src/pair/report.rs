//! Client-side views over existing dispatch and binding responses. Never change
//! the stored evidence or infer approval from a successful command exit.
use super::prompts::truncate_utf8;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, clap::ValueEnum, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Section {
    Summary,
    Verify,
    Review,
    Files,
    Evidence,
    Task,
}

/// Delivered-but-unacknowledged revisions that are still effective requirements. Computed from
/// the stored `revisions` array (never a persisted field): only DELIVERED rewrites supersede a
/// target, so a failed replacement never hides the requirement it meant to replace.
fn unconfirmed_revisions_json(tr: &Value) -> Vec<u64> {
    let Some(rs) = tr["revisions"].as_array() else { return Vec::new() };
    let superseded: Vec<u64> = rs
        .iter()
        .filter(|r| r["delivered"].as_bool().unwrap_or(false))
        .filter_map(|r| r["supersedes"].as_u64())
        .collect();
    rs.iter()
        .filter(|r| r["delivered"].as_bool().unwrap_or(false) && !r["acknowledged"].as_bool().unwrap_or(false))
        .filter_map(|r| r["version"].as_u64())
        .filter(|v| !superseded.contains(v))
        .collect()
}

fn select(source: &Value, keys: &[&str]) -> Value {
    let mut out = json!({});
    for key in keys {
        if let Some(v) = source.get(key).filter(|v| !v.is_null()) {
            out[*key] = v.clone();
        }
    }
    out
}

fn short(text: &Value) -> Value {
    let (mut s, clipped) = truncate_utf8(text.as_str().unwrap_or_default(), 384);
    if clipped {
        s.push('…');
    }
    Value::String(s)
}

fn count(value: &Value) -> usize {
    value.as_array().map_or(0, Vec::len)
}

/// Omit when both sides are unknown or zero so fresh compact status stays unchanged.
fn sub_context(used: u64, size: u64) -> Option<Value> {
    if used == 0 && size == 0 {
        return None;
    }
    let mut ctx = json!({"used": used, "size": size});
    if let Some(pct) = used.saturating_mul(100).checked_div(size) {
        ctx["percent"] = json!(pct);
    }
    Some(ctx)
}

fn verification_mismatch(r: &Value) -> bool {
    matches!((r["verify"]["verifiedCommit"].as_str(), r["candidate"]["commit"].as_str()),
        (Some(checked), Some(current)) if checked != current)
}

/// Accept both PairDispatchResult and a saved PairDispatchRecord (id, no reply).
pub(crate) fn summary(r: &Value) -> Value {
    let mut out = select(
        r,
        &[
            "mainAddr",
            "subAddr",
            "taskId",
            "slice",
            "splitAdvisory",
            "sizeMetrics",
            "status",
            "elapsedMs",
            "byMain",
            "resumedFrom",
            "pendingPermission",
            "pendingQuestion",
            "consecutiveFailures",
            "circuitBreakerTripped",
            "reviewSkippedReason",
            "workerCheck",
            "patchTruncated",
        ],
    );
    out["dispatchId"] = r.get("dispatchId").unwrap_or(&r["id"]).clone();
    // History keeps the original pending summary even after a later owner decision.
    if !matches!(r["status"].as_str(), Some("rejected" | "merged" | "rolled_back")) {
        out["summary"] = short(&r["summary"]);
    }
    if r["landed"].is_object() {
        out["landed"] = select(&r["landed"], &["worktreeApplied", "landedCommit", "manual"]);
    }
    let files = r["files"].as_array().map_or(&[][..], Vec::as_slice);
    let files_changed = files.len() as u64;
    let added = files.iter().filter_map(|f| f["added"].as_u64()).fold(0u64, u64::saturating_add);
    let deleted = files.iter().filter_map(|f| f["deleted"].as_u64()).fold(0u64, u64::saturating_add);
    out["filesChanged"] = json!(files_changed);
    out["added"] = json!(added);
    out["deleted"] = json!(deleted);
    let metrics = &r["sizeMetrics"];
    let (large, m_files, m_lines) = if metrics.is_object() {
        (
            metrics["bucket"].as_str() == Some("large"),
            metrics["filesChanged"].as_u64().unwrap_or(files_changed),
            metrics["linesAdded"].as_u64().unwrap_or(0).saturating_add(metrics["linesDeleted"].as_u64().unwrap_or(0)),
        )
    } else {
        let lines = added.saturating_add(deleted);
        (files_changed >= 10 || lines > 450, files_changed, lines)
    };
    if large {
        let failed = matches!(r["status"].as_str(), Some("verify_failed" | "changes_requested" | "error" | "timeout"));
        let hint = if failed {
            "Large broken diff: evaluate `h2 pair rollback` and re-dispatch in smaller slices with `--slice` / `--out-of-scope` rather than patching it."
        } else {
            "Large diff: inspect by path with `h2 pair diff --path <path>` before merge and prefer smaller slices with `--slice` / `--out-of-scope` next round."
        };
        out["sizeAdvisory"] = json!({"bucket":"large","files":m_files,"lines":m_lines,"hint":hint});
    }
    if r["candidate"].is_object() {
        out["candidate"] = select(&r["candidate"], &["commit", "targetBranch", "snapshotParent"]);
        if r["status"] == "pending" {
            out["inspect"] = json!("Review cumulative diff by dispatchId before merge");
        }
    }
    for key in [
        "unhintedFiles",
        "revertedUnhintedFiles",
        "externalRepos",
        "externalFiles",
        "externalPatches",
        "evidenceIssues",
    ] {
        let n = count(&r[key]);
        if n > 0 {
            out[format!("{key}Count")] = json!(n);
        }
    }
    // Explicit null distinguishes missing checks from successful checks.
    let v = if verification_mismatch(r) { &Value::Null } else { &r["verify"] };
    out["verify"] = if v.is_object() {
        let mut check = select(v, &["ok", "reason", "verifiedCommit", "exitCode", "autoRetried", "truncated"]);
        if v["cmd"].is_string() {
            check["cmd"] = short(&v["cmd"]);
        }
        if !v["digest"].is_null() {
            check["digest"] = short(&v["digest"]);
        }
        if count(&v["changedFiles"]) > 0 {
            check["changedFilesCount"] = json!(count(&v["changedFiles"]));
        }
        check
    } else {
        Value::Null
    };
    if r["verification"].is_object() {
        out["verification"] = r["verification"].clone();
    }
    if r["verificationResult"].is_object() {
        out["verificationResult"] = r["verificationResult"].clone();
    }
    if let Some(ctx) =
        sub_context(r["usage"]["contextUsed"].as_u64().unwrap_or(0), r["usage"]["contextSize"].as_u64().unwrap_or(0))
    {
        out["subContext"] = ctx;
    }
    out["acceptance"] = acceptance(r);
    let review = &r["review"];
    out["review"] = if review.is_object() {
        let mut verdict = select(review, &["verdict", "round", "maxRounds", "handoffToMain"]);
        verdict["findingsCount"] = json!(count(&review["findings"]));
        verdict
    } else {
        Value::Null
    };
    out
}

/// Per-dispatch acceptance evidence view: lifecycle phase, identity, receipt provenance, worker
/// self-report vs independent evidence (Core-run `verify`), review state, invalidation, the
/// owner's decision and real next actions. Derived ONLY from recorded fields — a self-reported
/// check is never presented as command evidence, nothing is inferred from summary strings, and
/// a receipt is only requested while the owner still has a live decision to make (never for an
/// in-flight dispatch or one that already landed or was discarded).
pub(crate) fn acceptance(r: &Value) -> Value {
    let status = r["status"].as_str().unwrap_or("").to_string();
    let taken_over = r["takenOver"].as_bool().unwrap_or(false);
    // `done` without a candidate is already concluded (nothing landed, nothing to decide) and
    // must not ask the worker for a late receipt.
    let concluded = matches!(status.as_str(), "merged" | "rejected" | "rolled_back")
        || (status == "done" && !r["candidate"].is_object());
    // Awaiting an owner decision on a finished dispatch (running/blocked/error states excluded).
    let awaiting_main =
        !concluded && !taken_over && matches!(status.as_str(), "pending" | "changes_requested" | "verify_failed");
    let phase = if taken_over {
        "taken_over"
    } else if status == "dispatching" {
        "running"
    } else if concluded {
        "concluded"
    } else if awaiting_main {
        "awaiting_main"
    } else {
        "interrupted"
    };
    let receipt_state = r["receiptState"].as_str().map(str::to_string).or_else(|| {
        // Legacy records predate receiptState: a recorded workerCheck means a receipt arrived.
        r["workerCheck"].is_object().then(|| "received".to_string())
    });
    let receipt_received = receipt_state.as_deref() == Some("received");
    let mut out = json!({
        "dispatchId": r.get("dispatchId").unwrap_or(&r["id"]).clone(),
        "taskId": r["taskId"].clone(),
        "status": status,
        "phase": phase,
        "receipt": json!({
            "state": receipt_state.as_deref().unwrap_or("missing"),
            "source": if receipt_received { "worker_self_report" } else { "none" },
        }),
    });
    let conflict = receipt_state.as_deref() == Some("conflict");
    if r["submittedReceipt"]["ack"].is_object()
        && (receipt_received || conflict || receipt_state.as_deref() == Some("recorded"))
    {
        out["receipt"]["ack"] =
            select(&r["submittedReceipt"]["ack"], &["dispatchId", "taskRev", "receivedMs", "digest"]);
    }
    let wc = r["workerCheck"].as_object();
    let verify = r["verify"].as_object().filter(|_| !verification_mismatch(r));
    out["checks"] = json!({
        // Worker's own structured report — self-report only, never command evidence.
        "selfReport": wc.map(|c| json!({
            "status": c.get("status").cloned().unwrap_or(Value::Null),
            "summary": c.get("summary").cloned().unwrap_or(Value::Null),
            "kind": "self_report",
        })).unwrap_or(Value::Null),
        // Command evidence Core itself executed in the disposable checkout.
        "independentVerify": verify.map(|v| json!({
            "ok": v.get("ok").cloned().unwrap_or(json!(false)),
            "reason": v.get("reason").cloned().unwrap_or(Value::Null),
            "cmd": v.get("cmd").cloned().unwrap_or(Value::Null),
            "exitCode": v.get("exitCode").cloned().unwrap_or(Value::Null),
            "autoRetried": v.get("autoRetried").cloned().unwrap_or(json!(false)),
            "kind": "core_executed",
        })).unwrap_or(Value::Null),
        // Provider-verified evidence (never self-reported).
        "providerVerification": r["verificationResult"].as_object().map(|_| r["verificationResult"].clone()).unwrap_or(Value::Null),
        "invalidatedByScopeCleanup": count(&r["revertedUnhintedFiles"]) > 0,
    });
    let review = r["review"].as_object();
    let reviewer_failed = review.map(|rv| rv.get("verdict").and_then(Value::as_str) == Some("error")).unwrap_or(false);
    out["review"] = json!(if let Some(rv) = review {
        let verdict = rv.get("verdict").and_then(Value::as_str).unwrap_or("");
        json!({
            "state": if verdict == "error" { "failed" } else { verdict },
            "round": rv.get("round").cloned().unwrap_or(Value::Null),
            "maxRounds": rv.get("maxRounds").cloned().unwrap_or(Value::Null),
            "handoffToMain": rv.get("handoffToMain").cloned().unwrap_or(json!(false)),
            "processFailure": reviewer_failed,
        })
    } else if r["reviewSkippedReason"].is_string() {
        json!({"state": "skipped", "reason": r["reviewSkippedReason"].clone(), "processFailure": false})
    } else {
        json!({"state": "not_requested", "processFailure": false})
    });
    out["candidate"] = json!({
        "present": r["candidate"].is_object(),
        "invalidated": matches!(status.as_str(), "workspace_changed" | "rolled_back"),
    });
    // The owner's recorded decision, when one has been made.
    out["ownerDecision"] = json!(if taken_over {
        json!("taken_over")
    } else if r["byMain"].as_bool().unwrap_or(false)
        && !verification_mismatch(r)
        && receipt_state.as_deref() != Some("superseded")
    {
        json!("verified_by_main")
    } else if status == "merged" {
        json!(if r["landed"].is_object() { "landed" } else { "merged" })
    } else if status == "rejected" {
        json!("rejected")
    } else if status == "rolled_back" {
        json!("rolled_back")
    } else {
        Value::Null
    });
    let mut blockers = Vec::<&str>::new();
    if !concluded && (verification_mismatch(r) || receipt_state.as_deref() == Some("superseded")) {
        blockers.push("candidate_requires_recheck");
    }
    if status == "blocked" {
        blockers.push("worker_awaiting_input");
    }
    if conflict {
        blockers.push("conflicting_receipts");
    }
    if status == "workspace_changed" {
        blockers.push("stale_candidate");
    }
    if receipt_state.as_deref() == Some("not_submitted") {
        blockers.push("prompt_not_submitted");
    }
    let paused = status == "changes_requested" && r["paused"].is_object();
    if paused && !taken_over {
        blockers.push("decision_pause");
    } else if awaiting_main && !receipt_received && !conflict {
        blockers.push("receipt_not_received");
    }
    if reviewer_failed && !concluded {
        blockers.push("reviewer_process_failure");
    }
    out["blockers"] = json!(blockers);
    let mut next: Vec<String> = Vec::new();
    if taken_over {
        next.push("edit in the takeover execCwd, then `h2 pair finish --id ID --task-id TASK` (or `h2 pair merged --id ID --commit SHA` after manual integration)".into());
    } else {
        match status.as_str() {
            "dispatching" => next.push("in flight: poll `h2 pair status --compact`".into()),
            "blocked" => {
                next.push("inspect `h2 read SUB` and pending options. Use `h2 approve SUB` only for an offered, authorized choice or `h2 deny SUB` to cancel.".into());
            }
            "pending" => next.push(
                "inspect `h2 pair diff --id ID`, then `h2 pair merge --id ID --candidate SHA` or `h2 pair reject`".into(),
            ),
            "changes_requested" if paused => next.push(
                "check the latest inbox, reply within scope, then use `h2 pair resume --id ID --task-rev REV` only if canResume".into()
            ),
            "changes_requested" if r["review"]["handoffToMain"] == true => {
                next.push("review limit reached: use `h2 pair takeover --id ID` to continue this task".into());
            }
            "changes_requested" | "verify_failed" => next.push(
                "re-dispatch rework (`h2 pair dispatch`), fix directly (`h2 pair takeover --id ID`) or `h2 pair reject`".into(),
            ),
            "workspace_changed" => {
                next.push("stale candidate: settle the workspace, then re-dispatch (`h2 pair dispatch`)".into());
            }
            "error" if receipt_state.as_deref() == Some("not_submitted") => {
                next.push("prompt was not sent. Check setup and authorization before any new dispatch.".into());
            }
            "error" | "timeout" if receipt_received => {
                next.push("a report arrived before interruption. Inspect retained work and the failure before deciding whether to retry".into());
            }
            "error" | "timeout" => {
                next.push("inspect `h2 pair result --id ID --section summary` (lastError), then retry the dispatch".into());
            }
            "done" if !r["candidate"].is_object() && r["byMain"] != true => next.push(
                "no candidate. Check the worker summary against the goal before treating the task as fulfilled.".into(),
            ),
            "rejected" => next.push("retained for rework or Main takeover".into()),
            "merged" | "rolled_back" | "done" => next.push("no action: concluded".into()),
            _ => {}
        }
    }
    if awaiting_main && conflict {
        next.push("reconcile worker reports and inspect all claimed paths before proceeding".into());
    } else if awaiting_main && receipt_state.as_deref() == Some("superseded") {
        next.insert(0, "Recheck the new SHA. Older checks are archived in the evidence section.".into());
    } else if awaiting_main && !receipt_received {
        next.push(
            "receipt missing: verify via `h2 pair diff --id ID`, or ask the worker to resend only the <pair-result> line with this dispatchId".into(),
        );
    }
    if reviewer_failed && !concluded && !taken_over {
        next.push(
            "reviewer process failed (not an implementation failure): verify directly or start a fresh dispatch that includes review".into(),
        );
    }
    out["nextActions"] = json!(next);
    out
}

pub(crate) fn status(r: &Value) -> Value {
    let mut out = select(r, &["mainAddr", "bound", "manualCliMain"]);
    let b = &r["binding"];
    if b.is_object() {
        let mut binding = select(
            b,
            &[
                "status",
                "subAddr",
                "subLive",
                "subState",
                "subModel",
                // Raw Core-observed delivery and dispatch facts. These never assert model
                // acknowledgement or a dispatch from instruction delivery: the main compares
                // `fullSpecInjectedEpoch` with `bindingEpoch`, while `bindNotice` only reports
                // an undelivered reminder and `totalDispatches` counts completed dispatches.
                // Legacy bindings that omit these fields keep them absent rather than 0/false.
                "bindingEpoch",
                "fullSpecInjectedEpoch",
                "bindNotice",
                "cwd",
                "awareness",
                "totalDispatches",
                "reviewerAddr",
                "reviewerState",
                "activeTask",
                "activeDispatchId",
                "consecutiveFailures",
                "reviewHandoffTurn",
                "pendingPermission",
                "pendingQuestion",
            ],
        );
        // A lazy reviewer may be configured before it has a live address.
        binding["reviewerEnabled"] = json!(b["spec"]["reviewer"]["enabled"] == true);
        if b["takeover"].is_object() {
            binding["takeover"] = select(&b["takeover"], &["taskId", "dispatchId", "recoveryRef"]);
        }
        if let Some(req) = b["spec"]["model"].as_str().filter(|s| !s.trim().is_empty()) {
            binding["requestedModel"] = json!(req);
        }
        // Bounded task-record view (§5.2): identity, effective revision version, unconfirmed
        // revisions and the observable progress tail — never full instruction text.
        if let Some(tasks) = b["tasks"].as_object() {
            let active = b["activeTask"]["taskId"]
                .as_str()
                .and_then(|id| tasks.get(id))
                .or_else(|| tasks.values().max_by_key(|tr| tr["updatedMs"].as_u64().unwrap_or(0)));
            if let Some(tr) = active {
                binding["taskRecord"] = json!({
                    "taskId": tr["taskId"],
                    "version": tr["version"],
                    "unconfirmedRevisions": unconfirmed_revisions_json(tr),
                    "progress": tr["progress"].as_array().map(|p| p.iter().rev().take(6).rev().cloned().collect::<Vec<_>>()).unwrap_or_default(),
                });
            }
        }
        if !b["lastError"].is_null() {
            binding["lastError"] = short(&b["lastError"]);
        }
        if let Some(op) = b["busyOp"].as_str().filter(|s| !s.is_empty()) {
            binding["busyOp"] = json!(op);
            if let Some(phase) = b["busyPhase"].as_str().filter(|s| !s.is_empty()) {
                binding["busyPhase"] = json!(phase);
            }
            if let Some(ms) = b["busyElapsedMs"].as_u64() {
                binding["busyElapsedMs"] = json!(ms);
            }
        }
        if let Some(ctx) =
            sub_context(b["subContextUsed"].as_u64().unwrap_or(0), b["subContextSize"].as_u64().unwrap_or(0))
        {
            binding["subContext"] = ctx;
        }
        if let Some(last) = b["history"].as_array().and_then(|h| h.last())
            && b["activeDispatchId"].as_str().is_none_or(|active| last["id"] == active)
        {
            binding["latest"] = summary(last);
            if b["mailbox"].is_object() {
                binding["mailbox"] = b["mailbox"].clone();
            }
        }
        out["binding"] = binding;
    }
    out
}

/// Never silently substitute the most recent dispatch for an expired ID.
pub(crate) fn result(r: &Value, id: &str, section: Section) -> Result<Value, String> {
    let record = r["binding"]["history"]
        .as_array()
        .and_then(|h| h.iter().find(|item| item["id"] == id && !id.trim().is_empty()))
        .ok_or_else(|| format!("dispatch {id:?} not found in this binding's retained history"))?;
    let mut out = select(record, &["taskId", "status"]);
    out["dispatchId"] = json!(id);
    match section {
        Section::Summary => return Ok(summary(record)),
        Section::Verify => {
            out["verify"] = if verification_mismatch(record) { Value::Null } else { record["verify"].clone() };
            out["verification"] = record["verification"].clone();
            out["verificationResult"] = record["verificationResult"].clone();
            out["workerCheck"] = record["workerCheck"].clone();
        }
        Section::Review => {
            out["review"] = record["review"].clone();
            out["reviewSkippedReason"] = record["reviewSkippedReason"].clone();
        }
        Section::Files => {
            for key in ["files", "unhintedFiles", "revertedUnhintedFiles"] {
                out[key] = record.get(key).cloned().unwrap_or_else(|| json!([]));
            }
        }
        Section::Evidence => {
            for key in ["externalRepos", "externalFiles", "externalPatches", "evidenceIssues", "priorEvidence"] {
                out[key] = record.get(key).cloned().unwrap_or_else(|| json!([]));
            }
        }
        Section::Task => {
            // The persistent task record lives on the binding, keyed by the record's taskId.
            // Legacy bindings without one still return identity + a readable explanation.
            let task_id = record["taskId"].as_str().unwrap_or_default().to_string();
            let tr = r["binding"]["tasks"].get(&task_id);
            let attempts = r["binding"]["history"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|a| a["taskId"] == task_id || a["id"] == id)
                .map(|a| {
                    json!({"dispatchId":a["id"],"status":a["status"],"byMain":a["byMain"]==true,
                    "workerCheck":a["workerCheck"]["status"],"verifyOk":(!verification_mismatch(a)).then_some(&a["verify"]["ok"]),
                    "review":a["review"]["verdict"],"findings":count(&a["review"]["findings"]),
                    "filesChanged":count(&a["files"]),"candidate":a["candidate"]["commit"]})
                })
                .collect::<Vec<_>>();
            out["attempts"] = json!(attempts);
            if r["binding"]["takeover"]["taskId"] == task_id {
                out["takeover"] = select(&r["binding"]["takeover"], &["taskId", "dispatchId", "recoveryRef"]);
                out["execCwd"] = r["binding"]["activeTask"]["execCwd"].clone();
            }
            out["task"] = match tr {
                Some(tr) => json!({
                    "taskId": task_id,
                    "version": tr["version"],
                    "title": tr["title"],
                    "originalGoal": tr["originalGoal"],
                    "effectiveGoal": tr.get("effectiveGoal").cloned().unwrap_or_else(|| tr["originalGoal"].clone()),
                    "goalVersion": tr.get("goalVersion").cloned().unwrap_or(json!(0)),
                    "acceptance": tr["acceptance"],
                    "constraints": tr["constraints"],
                    "scopeFiles": tr["scopeFiles"],
                    "revisions": tr["revisions"],
                    "unconfirmedRevisions": unconfirmed_revisions_json(tr),
                    "progress": tr["progress"],
                }),
                None => {
                    json!({"taskId": task_id, "version": 0, "note": "no persistent task record (legacy dispatch or record evicted)"})
                }
            };
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acceptance_view_classifies_phase_evidence_and_actions() {
        // Running: no receipt demand, no merge actions.
        let running = acceptance(&json!({"id":"dp_9", "status":"dispatching"}));
        assert_eq!(running["phase"], "running");
        assert_eq!(running["receipt"]["state"], "missing");
        assert!(running["blockers"].as_array().unwrap().is_empty());
        assert!(
            running["nextActions"].as_array().unwrap().iter().any(|a| a.as_str().unwrap().contains("status --compact"))
        );

        // Awaiting main without receipt: gated receipt guidance + real merge commands.
        let pending = acceptance(&json!({"id":"dp_9", "taskId":"dp_1", "status":"pending", "receiptState":"stale"}));
        assert_eq!(pending["phase"], "awaiting_main");
        assert_eq!(pending["receipt"]["state"], "stale");
        assert!(pending["blockers"].as_array().unwrap().contains(&json!("receipt_not_received")));
        let next = pending["nextActions"].as_array().unwrap().clone();
        assert!(next.iter().any(|a| a.as_str().unwrap().contains("pair diff --id ID")));
        assert!(next.iter().any(|a| a.as_str().unwrap().contains("pair merge --id ID --candidate SHA")));
        assert!(!next.iter().any(|a| a.as_str().unwrap().contains("re-run review")));

        // Same state but receipt received: no receipt blocker, no resend nudge.
        let ok = acceptance(&json!({"id":"dp_9", "taskId":"dp_1", "status":"pending", "receiptState":"received",
            "workerCheck":{"status":"passed","summary":"ok"},
            "verify":{"cmd":"cargo test","ok":true,"reason":"passed"},
            "review":{"verdict":"approved","round":1,"maxRounds":2,"handoffToMain":false}}));
        assert_eq!(ok["receipt"]["source"], "worker_self_report");
        assert_eq!(ok["checks"]["selfReport"]["kind"], "self_report");
        assert_eq!(ok["checks"]["independentVerify"]["kind"], "core_executed");
        assert_eq!(ok["checks"]["independentVerify"]["ok"], json!(true));
        assert_eq!(ok["review"]["state"], "approved");
        assert_eq!(ok["ownerDecision"], json!(null));
        assert!(!ok["blockers"].as_array().unwrap().contains(&json!("receipt_not_received")));

        // Concluded: landed decision recorded, no receipt nudge even though none arrived.
        let merged = acceptance(&json!({"id":"dp_9", "status":"merged", "landed":{"commit":"abc"}}));
        assert_eq!(merged["phase"], "concluded");
        assert_eq!(merged["ownerDecision"], "landed");
        assert!(!merged["blockers"].as_array().unwrap().contains(&json!("receipt_not_received")));

        // Taken over: phase and decision reflect ownership, finish-style next action only.
        let over = acceptance(&json!({"id":"dp_9", "status":"pending", "takenOver":true}));
        assert_eq!(over["phase"], "taken_over");
        assert_eq!(over["ownerDecision"], "taken_over");
        let over_next = over["nextActions"].as_array().unwrap().clone();
        assert!(over_next.iter().any(|a| a.as_str().unwrap().contains("pair finish")));
        assert!(!over_next.iter().any(|a| a.as_str().unwrap().contains("<pair-result>")));

        // Reviewer process failure is a distinct blocker and never counts as implementation failure.
        let failed = acceptance(&json!({"id":"dp_9", "taskId":"dp_1", "status":"pending", "receiptState":"received",
            "review":{"verdict":"error","round":1,"maxRounds":2,"handoffToMain":false}}));
        assert_eq!(failed["review"]["processFailure"], json!(true));
        assert!(failed["blockers"].as_array().unwrap().contains(&json!("reviewer_process_failure")));

        // Legacy record without receiptState derives "received" from workerCheck presence.
        let legacy =
            acceptance(&json!({"id":"dp_1", "status":"pending", "workerCheck":{"status":"passed","summary":"x"}}));
        assert_eq!(legacy["receipt"]["state"], "received");
        assert_eq!(legacy["phase"], "awaiting_main");
        // `done` without a candidate is concluded: no receipt nudge, no merge actions.
        let done = acceptance(&json!({"id":"dp_1", "status":"done", "workerCheck":{"status":"passed","summary":"x"}}));
        let skipped = acceptance(&json!({"id":"dp_2", "status":"done", "receiptState":"received",
            "workerCheck":{"status":"skipped","summary":"edit was denied"}}));
        assert!(skipped["ownerDecision"].is_null());
        assert_eq!(skipped["checks"]["selfReport"]["status"], "skipped");
        assert!(skipped["nextActions"][0].as_str().unwrap().contains("Check the worker summary"));
        assert_eq!(done["phase"], "concluded");
        assert!(!done["blockers"].as_array().unwrap().contains(&json!("receipt_not_received")));
        assert!(!done["nextActions"].as_array().unwrap().iter().any(|a| a.as_str().unwrap().contains("<pair-result>")));
    }

    #[test]
    fn large_delivery_keeps_decisions_and_omits_payloads() {
        let sha = "f".repeat(40);
        let raw = json!({
            "dispatchId":"dp_2", "taskId":"dp_1", "status":"pending",
            "summary": "test", "candidate":{"commit":sha, "changedFiles":[{"path":"hidden"}]},
            "subReply":"s".repeat(12*1024), "diffExcerpt":"d".repeat(16*1024),
            "files":[{"path":"x","added":4,"deleted":1},{"path":"y","added":3,"deleted":2}],
            "verify":{"cmd":"cargo test","ok":true,"verifiedCommit":sha,"output":"v".repeat(4*1024)},
            "review":{"verdict":"approved","rawReply":"hidden", "handoffToMain":false},
        });
        let compact = summary(&raw);
        let original = serde_json::to_string_pretty(&raw).unwrap().len();
        let actual = serde_json::to_string_pretty(&compact).unwrap();
        eprintln!("dispatch JSON bytes: {original} -> {}", actual.len());
        assert!(actual.len() < 2048 && actual.len() * 5 < original);
        assert!(!actual.contains("hidden"));
        assert_eq!(compact["candidate"]["commit"], sha);
        assert_eq!(compact["verify"]["verifiedCommit"], sha);
        assert_eq!(compact["filesChanged"], 2);
        assert_eq!(compact["added"], 7);
        assert_eq!(compact["deleted"], 3);
        assert_eq!(compact["review"]["verdict"], "approved");
        assert_eq!(compact["taskId"], "dp_1");
        assert_eq!(compact["dispatchId"], "dp_2");
    }

    #[test]
    fn missing_checks_and_failure_signals_survive_compaction() {
        let r = json!({
            "dispatchId":"dp", "status":"blocked", "summary":format!("a{}", "查".repeat(500)),
            "pendingPermission":{"requestId":"p"}, "pendingQuestion":{"text":"which?"},
            "reviewSkippedReason":"incomplete external evidence", "evidenceIssues":["missing"],
            "externalPatches":[{"repo":"r"}], "unhintedFiles":["x"], "revertedUnhintedFiles":["x"],
            "circuitBreakerTripped":true
        });
        let compact = summary(&r);
        assert!(compact["summary"].as_str().unwrap().ends_with('…'));
        assert_eq!(compact["verify"], Value::Null);
        assert_eq!(compact["review"], Value::Null);
        for key in ["pendingPermission", "pendingQuestion", "reviewSkippedReason", "circuitBreakerTripped"] {
            assert_eq!(compact[key], r[key]);
        }
        for key in ["evidenceIssuesCount", "externalPatchesCount", "unhintedFilesCount", "revertedUnhintedFilesCount"] {
            assert_eq!(compact[key], 1);
        }
        let failure = summary(&json!({
            "verify":{"ok":false, "reason":"workspace_changed","changedFiles":["x"],"exitCode":0},
            "review":{"verdict":"changes_requested","handoffToMain":true,"findings":[{"message":"fix"}]}
        }));
        assert_eq!(failure["verify"]["ok"], false);
        assert_eq!(failure["verify"]["changedFilesCount"], 1);
        assert_eq!(failure["review"]["handoffToMain"], true);
        assert_eq!(failure["review"]["findingsCount"], 1);
    }

    #[test]
    fn status_passes_through_live_model_notice_and_elapsed() {
        let r = json!({"bound":true,"binding":{
            "status":"dispatching", "activeDispatchId":"dp1", "totalDispatches":0,
            "subModel":{"model":"zcode/GLM-5.3[1m]","source":"cli_status_bar"},
            "bindNotice":"queued",
            "history":[{"id":"dp1","status":"dispatching","createdMs":1,
                        "elapsedMs":138000,"taskTitle":"t","task":"t","summary":"dispatch in progress"}]
        }});
        let b = &status(&r)["binding"];
        assert_eq!(b["subModel"]["model"], "zcode/GLM-5.3[1m]");
        assert_eq!(b["subModel"]["source"], "cli_status_bar");
        assert_eq!(b["bindNotice"], "queued");
        assert_eq!(b["latest"]["elapsedMs"], 138000);
        assert_eq!(b["latest"]["status"], "dispatching");
        // Old bindings without the optional fields stay compact and valid.
        let legacy = status(&json!({"bound":true,"binding":{"status":"ready","history":[]}}));
        assert!(legacy["binding"].get("subModel").is_none());
        assert!(legacy["binding"].get("bindNotice").is_none());
        assert!(legacy["binding"].get("subContext").is_none());
        let pressured = status(
            &json!({"bound":true,"binding":{"status":"ready","subContextUsed":80,"subContextSize":100,"history":[]}}),
        );
        assert_eq!(pressured["binding"]["subContext"]["percent"], 80);
        let dispatch = summary(&json!({"id":"dp","status":"pending","usage":{"contextUsed":65,"contextSize":100}}));
        assert_eq!(dispatch["subContext"]["used"], 65);
        assert!(summary(&json!({"id":"dp","status":"pending"})).get("subContext").is_none());
    }

    #[test]
    fn compact_status_separates_instruction_delivery_from_dispatch_state() {
        // Waiting: the current binding epoch's reminder has not reached the main session yet.
        let waiting = status(&json!({"bound":true,"binding":{
            "status":"ready", "bindingEpoch":2, "fullSpecInjectedEpoch":1,
            "bindNotice":"armed", "totalDispatches":0, "history":[]
        }}));
        let b = &waiting["binding"];
        assert_eq!(b["bindingEpoch"], 2);
        assert_eq!(b["fullSpecInjectedEpoch"], 1);
        assert_eq!(b["bindNotice"], "armed");
        assert_eq!(b["totalDispatches"], 0);

        // Returned: Core returned the full instructions to the CLI, still before any dispatch.
        let returned = status(&json!({"bound":true,"binding":{
            "status":"ready", "bindingEpoch":2, "fullSpecInjectedEpoch":2,
            "totalDispatches":0, "history":[]
        }}));
        let b = &returned["binding"];
        assert_eq!(b["bindingEpoch"], 2);
        assert_eq!(b["fullSpecInjectedEpoch"], 2);
        assert!(b.get("bindNotice").is_none());
        assert_eq!(b["totalDispatches"], 0);

        // Dispatched: the factual count and active ID are independent from instruction delivery.
        let dispatched = status(&json!({"bound":true,"binding":{
            "status":"dispatching", "bindingEpoch":2, "fullSpecInjectedEpoch":2,
            "totalDispatches":3, "activeDispatchId":"dp3",
            "history":[{"id":"dp3","status":"dispatching","summary":"running"}]
        }}));
        let b = &dispatched["binding"];
        assert_eq!(b["bindingEpoch"], 2);
        assert_eq!(b["fullSpecInjectedEpoch"], 2);
        assert_eq!(b["totalDispatches"], 3);
        assert_eq!(b["activeDispatchId"], "dp3");

        // Legacy bindings without these fields omit them: absent is unknown, not waiting/0/dispatched.
        let legacy = status(&json!({"bound":true,"binding":{"status":"ready","history":[]}}));
        let b = &legacy["binding"];
        for key in ["bindingEpoch", "fullSpecInjectedEpoch", "bindNotice", "totalDispatches", "activeDispatchId"] {
            assert!(b.get(key).is_none(), "legacy compact status must omit {key}");
        }
        // Explicit null is also omitted rather than reported as zero.
        let nulls = status(&json!({"bound":true,"binding":{
            "status":"ready", "bindingEpoch":null, "fullSpecInjectedEpoch":null, "totalDispatches":null
        }}));
        for key in ["bindingEpoch", "fullSpecInjectedEpoch", "totalDispatches"] {
            assert!(nulls["binding"].get(key).is_none());
        }
    }

    #[test]
    fn status_skips_old_candidates_and_result_never_falls_back() {
        let mut r = json!({"bound":true,"binding":{
            "history":[{"id":"dp_old","review":{"findings":["old"]},"externalRepos":["r"]},
                       {"id":"dp_new","status":"rejected","candidate":{"commit":"abc"},"summary":"pending merge"}],
            "activeTask":{"dispatchId":"dp_new","phase":"rejected","nextActions":["takeover"]},
            "reviewHandoffTurn":4
        }});
        let view = status(&r);
        let b = &view["binding"];
        assert!(b.get("history").is_none());
        assert!(b["latest"].get("inspect").is_none() && b["latest"].get("summary").is_none());
        assert_eq!(b["latest"]["dispatchId"], "dp_new");
        assert_eq!(b["reviewHandoffTurn"], 4);
        assert_eq!(b["activeTask"], r["binding"]["activeTask"]);
        assert_eq!(result(&r, "dp_old", Section::Review).unwrap()["review"]["findings"][0], "old");
        assert_eq!(result(&r, "dp_old", Section::Evidence).unwrap()["externalRepos"][0], "r");
        assert!(result(&r, "expired", Section::Summary).is_err());
        r["binding"]["activeDispatchId"] = json!("dp_next");
        assert!(status(&r)["binding"].get("latest").is_none());
    }

    #[test]
    fn verify_section_and_acceptance_separate_provider_evidence_from_self_report() {
        let r = json!({"bound":true,"binding":{"history":[{
            "id":"dp_v",
            "status":"verify_failed",
            "workerCheck":{"status":"passed","summary":"worker said ok"},
            "verification":{"target":"services","required":["build","deploy"]},
            "verificationResult":{
                "ok":false,
                "kind":"provider_verified",
                "target":"services",
                "candidate":"cand_v",
                "reason":"required checks not PASS: deploy=FAIL"
            }
        }]}});
        let verify_view = result(&r, "dp_v", Section::Verify).unwrap();
        assert_eq!(verify_view["workerCheck"]["status"], "passed");
        assert_eq!(verify_view["verification"]["target"], "services");
        assert_eq!(verify_view["verificationResult"]["ok"], false);
        assert_eq!(verify_view["verificationResult"]["kind"], "provider_verified");

        let summary_view = result(&r, "dp_v", Section::Summary).unwrap();
        assert_eq!(summary_view["acceptance"]["checks"]["selfReport"]["kind"], "self_report");
        assert_eq!(summary_view["acceptance"]["checks"]["providerVerification"]["kind"], "provider_verified");
        assert_eq!(summary_view["acceptance"]["checks"]["providerVerification"]["ok"], false);
    }
    #[test]
    fn summary_exposes_slice_metadata_when_present() {
        let record = json!({
            "id": "dp_s",
            "status": "pending",
            "taskId": "dp_s",
            "slice": {"index": 1, "total": 3, "label": "types", "planSummary": "plan"}
        });
        let compact = summary(&record);
        assert_eq!(compact["slice"]["index"], 1);
        assert_eq!(compact["slice"]["total"], 3);
        assert_eq!(compact["slice"]["label"], "types");
        assert_eq!(compact["slice"]["planSummary"], "plan");
        let plain = summary(&json!({"id": "dp_p", "status": "done", "taskId": "dp_p"}));
        assert!(plain.get("slice").is_none());
    }
    #[test]
    fn summary_exposes_split_advisory_size_metrics_and_large_size_advisory() {
        let record = json!({
            "id": "dp_large",
            "status": "verify_failed",
            "taskId": "dp_large",
            "splitAdvisory": {"level": "large", "score": 5, "reasons": ["task is long"], "hint": "split"},
            "sizeMetrics": {"taskBytes": 100, "filesChanged": 11, "linesAdded": 300, "linesDeleted": 200, "bucket": "large"}
        });
        let compact = summary(&record);
        assert_eq!(compact["splitAdvisory"]["level"], "large");
        assert_eq!(compact["sizeMetrics"]["bucket"], "large");
        let advisory = &compact["sizeAdvisory"];
        assert_eq!(advisory["bucket"], "large");
        assert_eq!(advisory["files"], 11);
        assert_eq!(advisory["lines"], 500);
        assert!(advisory["hint"].as_str().unwrap().contains("h2 pair rollback"), "{advisory}");

        let merged = json!({
            "id": "dp_large_ok",
            "status": "pending",
            "taskId": "dp_large_ok",
            "sizeMetrics": {"taskBytes": 10, "filesChanged": 10, "linesAdded": 10, "linesDeleted": 0, "bucket": "large"}
        });
        let hint = summary(&merged)["sizeAdvisory"]["hint"].as_str().unwrap().to_string();
        assert!(hint.contains("--path") && hint.contains("--slice"), "{hint}");

        // Legacy record without sizeMetrics infers large from file counts / lines.
        let legacy = json!({
            "id": "dp_legacy",
            "status": "done",
            "taskId": "dp_legacy",
            "files": (0..10).map(|i| json!({"path": format!("f{i}"), "added": 1, "deleted": 0})).collect::<Vec<_>>()
        });
        let legacy_summary = summary(&legacy);
        assert_eq!(legacy_summary["sizeAdvisory"]["bucket"], "large");
        assert_eq!(legacy_summary["sizeAdvisory"]["files"], 10);
        let small = json!({"id": "dp_small", "status": "done", "taskId": "dp_small",
            "sizeMetrics": {"taskBytes": 10, "filesChanged": 1, "linesAdded": 2, "linesDeleted": 1, "bucket": "small"}});
        assert!(summary(&small).get("sizeAdvisory").is_none());
    }
}
