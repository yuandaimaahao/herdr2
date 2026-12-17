//! CLI handlers for task inspection (`h2 drove inspect`), including the coordinator-only
//! incremental candidate reads (`--since-read` / `--record-read`) and the client-side
//! concise projections (`--compact` / `--section`).
use super::*;
use clap::Args;

/// Arguments for `h2 drove inspect TARGET`.
#[derive(Args)]
pub struct InspectArgs {
    /// Task key or ID.
    pub target: String,
    /// Show only what changed since your last acknowledged read of the frozen candidate.
    #[arg(long)]
    pub since_read: bool,
    /// Acknowledge the current frozen candidate as your latest read.
    #[arg(long)]
    pub record_read: bool,
    /// Exact pinned candidate commit, required with --record-read.
    #[arg(long)]
    pub candidate: Option<String>,
    /// Evidence digest from `--since-read`, required to acknowledge provider candidates.
    #[arg(long, value_name = "DIGEST")]
    pub evidence_digest: Option<String>,
    /// Restrict a `--since-read` delta to one literal repo/file path (display only).
    #[arg(long, value_name = "REPO/FILE")]
    pub path: Option<String>,
    /// Condensed one-glance projection (identity, status, candidate, check evidence); no transcript.
    #[arg(long)]
    pub compact: bool,
    /// Return only one evidence slice: verify, review, files, evidence or failure.
    #[arg(long, value_name = "SECTION")]
    pub section: Option<String>,
    /// Run ID for a task key.
    #[arg(long)]
    pub run: Option<String>,
    /// Number of recent transcript items to return (1..=200, default 30).
    #[arg(long, default_value_t = 30)]
    pub tail: usize,
    /// Target remote machine.
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
}

pub(super) fn run_inspect(paths: &Paths, a: &InspectArgs) -> Result<(Value, String), RpcError> {
    if a.record_read && a.since_read {
        return Err(RpcError::invalid_params("--record-read and --since-read are separate steps"));
    }
    if a.record_read && a.candidate.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(RpcError::invalid_params(
            "--record-read requires the exact pinned candidate from h2 drove diff TASK",
        ));
    }
    if a.candidate.is_some() && !a.record_read {
        return Err(RpcError::invalid_params("--candidate belongs to --record-read"));
    }
    if (a.record_read || a.since_read) && std::env::var_os("H2_DROVE_WORKER_ID").is_some() {
        return Err(RpcError::invalid_params("Only the coordinator can read or acknowledge candidate increments"));
    }
    if a.path.is_some() && !a.since_read {
        return Err(RpcError::invalid_params("--path filters --since-read deltas only"));
    }
    if a.evidence_digest.is_some() && !a.record_read {
        return Err(RpcError::invalid_params("--evidence-digest belongs to --record-read"));
    }
    if let Some(raw) = a.path.as_deref()
        && let Err(e) = super::super::inspect_read::safe_filter_path(raw)
    {
        return Err(RpcError::invalid_params(e.message));
    }
    if (a.compact || a.section.is_some()) && (a.record_read || a.since_read) {
        return Err(RpcError::invalid_params(
            "--compact/--section are plain projections and cannot be combined with --since-read/--record-read",
        ));
    }
    if a.compact && a.section.is_some() {
        return Err(RpcError::invalid_params("--compact already summarizes; pick either --compact or --section"));
    }
    if let Some(section) = a.section.as_deref()
        && !matches!(section, "verify" | "review" | "files" | "evidence" | "failure")
    {
        return Err(RpcError::invalid_params(format!(
            "unknown --section {section:?}; expected verify, review, files, evidence or failure"
        )));
    }
    let tid = resolve_task_id(
        paths,
        a.on.as_deref(),
        a.run.clone(),
        &a.target,
        if a.record_read { ResolveMode::Write } else { ResolveMode::Read },
    )?;
    if a.record_read {
        let mut body = json!({"candidate": a.candidate});
        if let Some(d) = a.evidence_digest.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            body["evidenceDigest"] = json!(d);
        }
        let res = proxy_call(paths, a.on.as_deref(), "POST", &format!("/api/tasks/{tid}/inspect-ack"), "", Some(body))?;
        let human = format!(
            "recorded read of {tid} at {} (candidate {})\nnext inspect --since-read shows only changes after this point",
            res["receipt"]["readAt"].as_str().unwrap_or(""),
            res["receipt"]["candidate"].as_str().unwrap_or(""),
        );
        return Ok((res, human));
    }
    if a.since_read {
        let body = a.path.as_deref().map(|p| json!({"path": p})).unwrap_or_else(|| json!({}));
        let res =
            proxy_call(paths, a.on.as_deref(), "POST", &format!("/api/tasks/{tid}/inspect-since"), "", Some(body))?;
        let human = since_read_human(&res, &a.target);
        return Ok((res, human));
    }
    let query = if a.compact || a.section.is_some() {
        // Projections drop the transcript, so fetch the smallest tail the API allows.
        "tail=1".to_string()
    } else {
        format!("tail={}", a.tail.clamp(1, 200))
    };
    let res = proxy_call(paths, a.on.as_deref(), "GET", &format!("/api/tasks/{tid}/inspect"), &query, None)?;
    let projected = if a.compact {
        json!({ "compact": compact_projection(&res) })
    } else if let Some(section) = a.section.as_deref() {
        json!({ "section": section, "data": section_projection(&res, section) })
    } else {
        res
    };
    let human = serde_json::to_string_pretty(&projected).unwrap_or_else(|_| projected.to_string());
    Ok((projected, human))
}

/// Scalar copy helpers keep projections free of whole-attempt clones.
fn att_str<'a>(att: &'a Value, key: &str) -> Option<&'a str> {
    att.get(key).and_then(Value::as_str)
}

fn att_num(att: &Value, key: &str) -> Value {
    att.get(key).cloned().unwrap_or(Value::Null)
}

/// The attempt the diagnosis selected (latest, or the failed one). May be a reviewer or
/// failure attempt rather than the author.
fn selected_attempt(diag: &Value) -> &Value {
    if diag["attempt"].is_object() {
        return &diag["attempt"];
    }
    diag["attempts"].as_array().and_then(|a| a.last()).unwrap_or(&Value::Null)
}

/// The author attempt whose edits the candidate carries: the delivery pins it via
/// `attemptId`. Falls back to the selected attempt only when it is not a review turn;
/// a missing author leaves worker-check/log evidence unknown.
fn author_attempt(diag: &Value) -> &Value {
    let task = &diag["task"];
    if let Some(id) = task["delivery"]["attemptId"].as_str()
        && let Some(found) = diag["attempts"].as_array().and_then(|list| list.iter().find(|a| a["id"] == id))
    {
        return found;
    }
    let selected = selected_attempt(diag);
    if task["delivery"]["attemptId"].is_string() && selected["id"] != task["delivery"]["attemptId"] {
        return &Value::Null;
    }
    if selected["kind"].as_str() != Some("review") { selected } else { &Value::Null }
}

/// The latest reviewer turn, if any: reviewer attempts carry `reviewRound` with the
/// explicit verdict for that round. No verdict is ever inferred from state alone.
fn reviewer_round(diag: &Value) -> Value {
    let found = diag["attempts"].as_array().and_then(|list| list.last()).map(|a| a["reviewRound"].clone());
    found
        .or_else(|| {
            let selected = selected_attempt(diag);
            (selected["reviewRound"].is_object()).then(|| selected["reviewRound"].clone())
        })
        .unwrap_or(Value::Null)
}

fn candidate_ref(task: &Value) -> Value {
    task["delivery"]["candidate"]["commit"]
        .as_str()
        .or_else(|| task["delivery"]["providerHash"].as_str())
        .map(|s| json!(s))
        .unwrap_or(Value::Null)
}

fn bound(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}

/// Identity shared by every projection. `attemptId` is the diagnosis-selected attempt;
/// `authorAttemptId` names the delivery-bound author when it differs. The full diagnosis
/// carries a transcript (`lastItems`); projections never include it.
fn identity_object(diag: &Value) -> Value {
    let task = &diag["task"];
    let selected = selected_attempt(diag);
    let author = author_attempt(diag);
    let mut out = json!({
        "taskId": task["id"],
        "taskKey": task["key"],
        "status": task["status"],
        "attemptId": att_str(selected, "id").map(|s| json!(s)).unwrap_or(Value::Null),
    });
    if let Some(author_id) = att_str(author, "id").filter(|id| Some(*id) != att_str(selected, "id")) {
        out["authorAttemptId"] = json!(author_id);
    }
    out
}

/// Bounded one-glance summary: identity, status, candidate, worker self-check status,
/// independent verify-log presence and review verdict. Evidence the author attempt does
/// not carry stays `unknown` instead of being reported as a pass.
pub(super) fn compact_projection(diag: &Value) -> Value {
    let task = &diag["task"];
    let author = author_attempt(diag);
    let identity = identity_object(diag);
    let worker_check = author
        .get("workerCheck")
        .and_then(|w| w.get("status"))
        .and_then(Value::as_str)
        .map(|s| json!(s))
        .unwrap_or(json!("unknown"));
    let verify_log = att_str(author, "verifyLogArtifactId").map(|s| json!(s)).unwrap_or(json!("unknown"));
    let review = (task["reviewState"].is_object() || !reviewer_round(diag).is_null()).then(|| {
        json!({
            "round": task["reviewState"]["round"],
            "verdict": reviewer_round(diag)["verdict"],
            "stage": task["reviewCircuit"]["stage"],
        })
    });
    let failure = diag["failure"].as_object().map(|f| {
        json!({
            "kind": f.get("kind").cloned().unwrap_or(Value::Null),
            "message": f.get("message").and_then(Value::as_str).map(|m| bound(m, 200)).unwrap_or_default(),
        })
    });
    let files_of = |k: &str| diag[k].as_array().map(|a| a.len()).unwrap_or(0);
    let mut out = json!({
        "taskId": identity["taskId"],
        "taskKey": identity["taskKey"],
        "status": identity["status"],
        "execPhase": task["execPhase"],
        "attemptId": identity["attemptId"],
        "authorAttemptId": identity["authorAttemptId"],
        "attemptOutcome": selected_attempt(diag)["outcome"],
        "candidate": candidate_ref(task),
        "workerCheck": worker_check,
        "independentLog": verify_log,
        "review": review.unwrap_or(Value::Null),
        "failure": failure.unwrap_or(Value::Null),
        "files": {
            "modified": files_of("filesModified"),
            "declared": files_of("declaredFilesModified"),
            "liveDirty": files_of("liveDirtyFiles"),
        },
    });
    attach_spec(&mut out, task, author);
    out
}

fn attach_spec(out: &mut Value, task: &Value, attempt: &Value) {
    if let Some(v) = task["specVersion"].as_u64().filter(|n| *n > 0) {
        out["specVersion"] = json!(v);
    }
    if let Some(change) = task["effectiveChange"].as_str().filter(|s| !s.is_empty()) {
        out["effectiveChange"] = json!(change);
    }
    if let Some(items) = attempt["unconfirmedRevisions"].as_array().filter(|items| !items.is_empty()) {
        out["unconfirmedRevisions"] = json!(items);
    }
}

/// One evidence slice of the same diagnosis JSON. Attempt identity is retained in every
/// section so the projection can always be attributed; the transcript never leaks.
pub(super) fn section_projection(diag: &Value, section: &str) -> Value {
    let task = &diag["task"];
    let author = author_attempt(diag);
    let selected = selected_attempt(diag);
    let mut base = identity_object(diag);
    let merge = |base: &mut Value, body: Value| {
        if let (Some(out_map), Some(body_map)) = (base.as_object_mut(), body.as_object()) {
            for (k, v) in body_map {
                out_map.insert(k.clone(), v.clone());
            }
        }
    };
    match section {
        "verify" => {
            merge(
                &mut base,
                json!({
                    "status": task["status"],
                    "verifyMode": task["spec"]["verifyMode"],
                    "verifyCmd": task["spec"]["verify"],
                    "candidate": candidate_ref(task),
                    "workerCheck": author.get("workerCheck").cloned().unwrap_or(Value::Null),
                    "verifyLogArtifactId": att_num(author, "verifyLogArtifactId"),
                    "verifyRejections": att_num(author, "verifyRejections"),
                    "stagnantRejections": att_num(author, "stagnantRejections"),
                    "verifyAiDigest": att_num(author, "verifyAiDigest"),
                }),
            );
            base
        }
        "review" => {
            merge(
                &mut base,
                json!({
                    "status": task["status"],
                    "reviewState": task["reviewState"],
                    "reviewCircuit": task["reviewCircuit"],
                    "reviewerRound": reviewer_round(diag),
                }),
            );
            base
        }
        "files" => {
            merge(
                &mut base,
                json!({
                    "filesModified": diag["filesModified"],
                    "declaredFilesModified": diag["declaredFilesModified"],
                    "liveDirtyFiles": diag["liveDirtyFiles"],
                    "patchFile": diag["patchFile"],
                    "gitStatus": diag["gitStatus"],
                    "diffTruncated": diag["diffTruncated"],
                    "diffExcerpt": diag["diffExcerpt"],
                }),
            );
            base
        }
        "evidence" => {
            merge(
                &mut base,
                json!({
                    "candidate": candidate_ref(task),
                    "patchFile": diag["patchFile"],
                    "diffExcerpt": diag["diffExcerpt"],
                    "diffTruncated": diag["diffTruncated"],
                    "verifyLogArtifactId": att_num(author, "verifyLogArtifactId"),
                    "reviewPatchArtifactId": task["reviewState"]["patchArtifactId"],
                    "reviewDeltaPatchArtifactId": reviewer_round(diag)["deltaPatchArtifactId"],
                    "lastTreeSha": att_num(author, "lastTreeSha"),
                    "workerCheck": author.get("workerCheck").cloned().unwrap_or(Value::Null),
                    "priorEvidence": task["delivery"]["priorEvidence"],
                }),
            );
            attach_spec(&mut base, task, author);
            base
        }
        "failure" => {
            merge(
                &mut base,
                json!({
                    "status": task["status"],
                    "taskFailures": task["failures"],
                    "failure": diag["failure"],
                    "attemptOutcome": att_num(selected, "outcome"),
                    "suggestion": diag["suggestion"],
                    "ai": diag["ai"],
                }),
            );
            base
        }
        _ => Value::Null,
    }
}

fn since_read_human(res: &Value, target: &str) -> String {
    let mode = res["mode"].as_str().unwrap_or("full");
    let candidate = res["candidate"].as_str().unwrap_or("");
    let mut out = match mode {
        "unchanged" => format!(
            "inspect {}: unchanged since your last read (candidate {candidate})",
            res["taskId"].as_str().unwrap_or("")
        ),
        "delta" => format!(
            "inspect {}: changed since your last read (candidate {candidate})",
            res["taskId"].as_str().unwrap_or("")
        ),
        _ => format!(
            "inspect {}: full patch ({})",
            res["taskId"].as_str().unwrap_or(""),
            res["reason"].as_str().unwrap_or(mode)
        ),
    };
    if let Some(summary) = navigation_summary(res) {
        out.push('\n');
        out.push_str(&summary);
    }
    if mode != "unchanged" {
        if let Some(patch) = res["patch"].as_str().filter(|p| !p.is_empty()) {
            out.push('\n');
            out.push_str(patch);
        }
        if let Some(digest) = res["evidenceDigest"].as_str() {
            // Unfiltered provider reads carry the digest that authorizes the ack.
            out.push_str(&format!(
                "\nacknowledge this read with: h2 drove inspect {target} --record-read --candidate {candidate} --evidence-digest {digest}"
            ));
        } else if res["filtered"] == true {
            out.push_str("\nFiltered view. Read the unfiltered candidate before acknowledging it.");
        } else if !candidate.is_empty() {
            out.push_str(&format!(
                "\nacknowledge this read with: h2 drove inspect {target} --record-read --candidate {candidate}"
            ));
        }
    }
    out
}

/// One line for the highest-priority paths. Empty navigation adds nothing.
fn navigation_summary(res: &Value) -> Option<String> {
    let nav = res.get("navigation")?.as_array().filter(|items| !items.is_empty())?;
    const SHOW: usize = 6;
    let shown: Vec<String> = nav.iter().take(SHOW).map(navigation_item).collect();
    let extra = nav.len().saturating_sub(SHOW);
    let mut summary = format!("navigation ({}): {}", nav.len(), shown.join("; "));
    if extra > 0 {
        summary.push_str(&format!("; +{extra} more"));
    }
    Some(summary)
}

fn navigation_item(entry: &Value) -> String {
    let path = entry["path"].as_str().unwrap_or("?");
    let mut marks = entry["signals"]
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>())
        .unwrap_or_default();
    if entry["changedSinceRead"].as_bool() == Some(true) {
        marks.push("changed".into());
    }
    let lines = entry["findingLines"]
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_u64).map(|n| n.to_string()).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut item = path.to_string();
    if !marks.is_empty() {
        item.push_str(" [");
        item.push_str(&marks.join(", "));
        item.push(']');
    }
    if !lines.is_empty() {
        item.push_str(" line ");
        item.push_str(&lines.join(","));
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_read_human_summarizes_nonempty_navigation() {
        let res = json!({
            "taskId": "t1",
            "mode": "full",
            "reason": "first read",
            "candidate": "abc",
            "patch": "diff --git a/src/a.rs\n",
            "completeLocalPatch": true,
            "navigation": [
                {"path": "src/a.rs", "category": "source", "signals": ["review_finding"], "findingLines": [4, 9], "changedSinceRead": true},
                {"path": "src/gone.rs", "category": "source", "signals": ["deletion"], "findingLines": [], "changedSinceRead": false}
            ]
        });
        let human = since_read_human(&res, "fix");
        assert!(human.starts_with("inspect t1: full patch (first read)\n"), "{human}");
        assert!(
            human.contains("navigation (2): src/a.rs [review_finding, changed] line 4,9; src/gone.rs [deletion]"),
            "{human}"
        );
        assert!(human.contains("diff --git a/src/a.rs"), "{human}");
        assert!(
            human.contains("acknowledge this read with: h2 drove inspect fix --record-read --candidate abc"),
            "{human}"
        );
    }

    #[test]
    fn since_read_human_skips_empty_navigation_and_caps_the_summary() {
        let unchanged = json!({"taskId": "t1", "mode": "unchanged", "candidate": "abc", "patch": "", "navigation": []});
        let human = since_read_human(&unchanged, "fix");
        assert!(!human.contains("navigation"), "{human}");
        assert!(human.contains("unchanged"), "{human}");

        let nav: Vec<_> = (0..8)
            .map(|n| json!({"path": format!("f{n}.rs"), "signals": [], "findingLines": [], "changedSinceRead": true}))
            .collect();
        let res = json!({"taskId": "t1", "mode": "delta", "candidate": "abc", "patch": "", "navigation": nav});
        let human = since_read_human(&res, "fix");
        assert!(human.contains("navigation (8):"), "{human}");
        assert!(human.contains("f0.rs [changed]"), "{human}");
        assert!(human.contains("; +2 more"), "{human}");
        assert!(!human.contains("f6.rs"), "{human}");
    }
}
