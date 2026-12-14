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

/// Accept both PairDispatchResult and a saved PairDispatchRecord (id, no reply).
pub(crate) fn summary(r: &Value) -> Value {
    let mut out = select(
        r,
        &[
            "mainAddr",
            "subAddr",
            "taskId",
            "status",
            "elapsedMs",
            "byMain",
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
    out["filesChanged"] = json!(files.len());
    for key in ["added", "deleted"] {
        out[key] = json!(files.iter().filter_map(|f| f[key].as_u64()).fold(0u64, u64::saturating_add));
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
    let v = &r["verify"];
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

pub(crate) fn status(r: &Value) -> Value {
    let mut out = select(r, &["mainAddr", "bound"]);
    let b = &r["binding"];
    if b.is_object() {
        let mut binding = select(
            b,
            &[
                "status",
                "subAddr",
                "subLive",
                "subState",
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
        if !b["lastError"].is_null() {
            binding["lastError"] = short(&b["lastError"]);
        }
        if let Some(last) = b["history"].as_array().and_then(|h| h.last())
            && b["activeDispatchId"].as_str().is_none_or(|active| last["id"] == active)
        {
            binding["latest"] = summary(last);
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
            out["verify"] = record["verify"].clone();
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
            for key in ["externalRepos", "externalFiles", "externalPatches", "evidenceIssues"] {
                out[key] = record.get(key).cloned().unwrap_or_else(|| json!([]));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
