//! Coordinator-only incremental inspection of frozen task candidates: `--since-read`
//! shows only previous-tree -> current-tree deltas (reversions included), with safe full
//! fallbacks; `--record-read` acknowledges the current pending candidate explicitly.
//! Reading never mutates anything; only an explicit acknowledgement writes a receipt.
use super::delivery::candidate_patch;
use super::takeover::fenced_run;
use super::{http::ApiErr, types::*};
use crate::runtime::Core;
use crate::worktree;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

fn invalid(reason: impl Into<String>) -> ApiErr {
    ApiErr::new(409, "invalid_state", reason)
}

fn valid_tree_id(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `git diff` between two tree objects of the same repository; reversions included.
/// Byte-exact output: no trimming, no external diff drivers, no textconv rewrites.
/// `filter` is a literal path placed after `--`.
fn tree_delta(run: &Run, previous: &str, current: &str, filter: Option<&str>) -> Result<String, String> {
    if !valid_tree_id(previous) || !valid_tree_id(current) {
        return Err("receipt tree is not a valid git object name".into());
    }
    let mut args =
        vec!["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames", previous, current, "--"];
    if let Some(path) = filter {
        args.push(path);
    }
    let out = crate::checkpoint::run_git_bytes(Path::new(&run.cwd), &args, &[], None)?;
    String::from_utf8(out).map_err(|e| e.to_string())
}

/// Paths and kinds between two trees. Deletions stay visible to navigation.
fn changed_between(run: &Run, previous: &str, current: &str) -> Result<Vec<worktree::ChangedFile>, String> {
    if !valid_tree_id(previous) || !valid_tree_id(current) {
        return Err("receipt tree is not a valid git object name".into());
    }
    worktree::changed_files_between(Path::new(&run.cwd), previous, current)
}

fn candidate_files(d: &Delivery) -> Vec<worktree::ChangedFile> {
    d.candidate.as_ref().map(|c| c.changed_files.clone()).unwrap_or_default()
}

/// Cumulative files, plus deletions that exist only in the delta (a full reversion is absent from the candidate).
fn review_files(cumulative: &[worktree::ChangedFile], delta: &[worktree::ChangedFile]) -> Vec<worktree::ChangedFile> {
    let mut files = cumulative.to_vec();
    let mut seen: std::collections::BTreeSet<String> = files.iter().map(|f| f.path.clone()).collect();
    for file in delta {
        if file.change == worktree::FileChange::Deleted && seen.insert(file.path.clone()) {
            files.push(file.clone());
        }
    }
    files
}

fn attach_read(
    core: &Arc<Core>,
    task: &Task,
    out: &mut Value,
    files: &[worktree::ChangedFile],
    changed: super::inspect_nav::ChangeSet,
    filter: Option<&str>,
    complete_local_patch: bool,
) {
    if let Some(path) = filter {
        out["path"] = json!(path);
        out["filtered"] = json!(true);
    }
    // True only for an unfiltered full Git patch. Filters, deltas, unchanged and provider reads stay false.
    out["completeLocalPatch"] = json!(complete_local_patch && filter.is_none());
    let attempts = core.drove.store.list_attempts(Some(&task.run_id), Some(&task.id), None);
    out["navigation"] = json!(super::inspect_nav::build(files, changed, &super::inspect_nav::cites(task, &attempts)));
}

fn git_patch(run: &Run, d: &Delivery, filter: Option<&str>) -> Result<String, ApiErr> {
    if let Some(c) = d.candidate.as_ref() {
        let paths: Vec<&str> = filter.into_iter().collect();
        return worktree::diff_patch(Path::new(&run.cwd), c, &paths).map_err(invalid);
    }
    candidate_patch(run, d)
}

fn base_of(d: &Delivery) -> String {
    if let Some(base) = d.provider_base.as_deref() {
        return base.to_string();
    }
    d.candidate.as_ref().map_or_else(|| d.base.clone(), |c| c.base_commit.clone())
}

/// A safe literal `--path` filter: non-empty, repository-relative, no globs, no `..`,
/// no absolute prefixes, no trailing slash, no control characters or leading colon.
/// Shared by the CLI and the HTTP handler. Filtering is display-only and can never
/// produce a partial acknowledgement.
pub(in crate::drove) fn safe_filter_path(raw: &str) -> Result<&str, ApiErr> {
    let p = raw.trim();
    let bad =
        |why: &str| ApiErr::new(400, "invalid_params", format!("--path {raw:?} is not a safe literal filter: {why}"));
    if p.is_empty() {
        return Err(bad("empty"));
    }
    if p.starts_with('/') || p.len() >= 2 && p.as_bytes()[1] == b':' || p.contains('\\') || p.starts_with(':') {
        return Err(bad("must be repository-relative"));
    }
    if p.chars().any(|c| c.is_control()) {
        return Err(bad("control characters are not allowed"));
    }
    if p.contains(['*', '?', '[']) {
        return Err(bad("globs are not allowed; pass an exact repo/file path"));
    }
    if p.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return Err(bad("no empty, `.` or `..` segments"));
    }
    if p.ends_with('/') {
        return Err(bad("trailing slash; pass a file path"));
    }
    Ok(p)
}

/// Frozen evidence of a pinned provider manifest: the UNFILTERED diff (files + patch).
/// Returns (cumulative file count, unfiltered patch, evidence digest). Truncated or
/// failing diffs are rejected outright — degraded evidence must never authorize a
/// receipt or an `unchanged`.
fn provider_evidence(run: &Run, id: &str) -> Result<(Vec<worktree::ChangedFile>, String, String), ApiErr> {
    let diff = worktree::provider::diff(Path::new(&run.cwd), id, None, None)
        .map_err(|e| ApiErr::new(409, "invalid_state", format!("provider evidence unavailable: {e}")))?;
    if diff.truncated {
        return Err(ApiErr::new(
            422,
            "evidence_truncated",
            "the provider returned a truncated diff for the pinned candidate; refusing to judge evidence",
        ));
    }
    let digest = super::crypto::sha256_hex(json!([id, diff.files, diff.patch]).to_string().as_bytes());
    Ok((diff.files, diff.patch, digest))
}

/// Incremental provider-manifest branch of `--since-read`. Git semantics stay in the
/// caller; this path is taken only for deliveries pinned to `provider_base` +
/// `provider_hash`. Every full fallback still respects the requested `--path` filter;
/// filtered reads never expose the acknowledgement `evidenceDigest`.
#[allow(clippy::too_many_arguments)]
fn provider_since_read(
    core: &Arc<Core>,
    run: &Run,
    task: &Task,
    d: &Delivery,
    out: &mut Value,
    filter: Option<&str>,
) -> Result<(), ApiErr> {
    let id = d.provider_hash.as_deref().ok_or_else(|| invalid("provider candidate is not pinned"))?;
    out["base"] = json!(d.provider_base);
    let (cumulative_files, full_patch, digest) = provider_evidence(run, id)?;
    out["fileCounts"] = json!({ "cumulative": cumulative_files.len() });
    let nav_files = cumulative_files.clone();
    if filter.is_none() {
        // The digest authorizes acknowledgements; it is only shown to unfiltered reads.
        out["evidenceDigest"] = json!(digest);
    } else {
        out["path"] = json!(filter);
        out["filtered"] = json!(true);
    }
    // Display copy of the frozen evidence, honoring the filter. A provider that ignores
    // the filter (returns files outside it) fails closed instead of over-showing.
    let display_patch = |filter: Option<&str>| -> Result<String, ApiErr> {
        let Some(f) = filter else { return Ok(full_patch.clone()) };
        let shown = worktree::provider::diff(Path::new(&run.cwd), id, None, Some(f))
            .map_err(|e| ApiErr::new(409, "invalid_state", format!("filtered evidence unavailable: {e}")))?;
        if shown.truncated || shown.files.iter().any(|file| file.path != f) {
            return Err(ApiErr::new(
                422,
                "filter_not_honored",
                "the provider did not honor the literal path filter; refusing to show unfiltered material",
            ));
        }
        Ok(shown.patch)
    };
    let full_with_reason = |out: &mut Value, reason: &str, filter: Option<&str>| -> Result<(), ApiErr> {
        out["mode"] = json!("full");
        out["reason"] = json!(reason);
        out["patch"] = json!(display_patch(filter)?);
        attach_read(core, task, out, &nav_files, super::inspect_nav::ChangeSet::All, filter, false);
        Ok(())
    };
    let Some(receipt) = core.drove.store.read_receipt(&task.id) else {
        return full_with_reason(out, "first read", filter);
    };
    out["previousTree"] = json!(receipt.tree);
    if receipt.session != run.coordinator.host_session || run.coordinator.generation != receipt.generation {
        return full_with_reason(out, "coordinator changed since the last read", filter);
    }
    if d.provider_base.as_deref() != Some(receipt.base.as_str()) {
        // The actual pinned provider base moved: manifest-to-manifest comparison is void.
        return full_with_reason(out, "base changed", filter);
    }
    let Some(receipt_digest) = receipt.evidence_digest.as_deref() else {
        // Receipts from before evidence binding cannot prove what was read.
        return full_with_reason(out, "receipt predates evidence binding", filter);
    };
    if receipt.candidate == id {
        if receipt_digest == digest {
            out["mode"] = json!("unchanged");
            out["patch"] = json!("");
            attach_read(
                core,
                task,
                out,
                &cumulative_files,
                super::inspect_nav::ChangeSet::Only(Vec::new()),
                filter,
                false,
            );
            return Ok(());
        }
        // Same pinned manifest, different frozen evidence: drifted or tampered data.
        // Never reported as unchanged.
        return full_with_reason(out, "candidate evidence drifted since the last read", filter);
    }
    // The delta baseline is only trustworthy if the previous candidate's frozen evidence
    // still hashes to what the receipt acknowledged; any drift or missing prior falls
    // back to a safe full read.
    if !matches!(provider_evidence(run, &receipt.candidate), Ok((_, _, ref prev)) if prev == receipt_digest) {
        return full_with_reason(out, "previous candidate evidence drifted or unavailable", filter);
    }
    // Navigation uses the unfiltered delta. A requested `--path` only narrows the displayed patch.
    match worktree::provider::diff(Path::new(&run.cwd), id, Some(receipt.candidate.as_str()), None) {
        Ok(delta) if !delta.truncated => {
            let (patch, delta_count) = if let Some(f) = filter {
                match worktree::provider::diff(Path::new(&run.cwd), id, Some(receipt.candidate.as_str()), Some(f)) {
                    Ok(shown) if !shown.truncated && shown.files.iter().all(|file| file.path == f) => {
                        (shown.patch, shown.files.len())
                    }
                    Ok(shown) if !shown.truncated => {
                        return Err(ApiErr::new(
                            422,
                            "filter_not_honored",
                            "the provider did not honor the literal path filter; refusing to show unfiltered material",
                        ));
                    }
                    Ok(_) => return full_with_reason(out, "delta truncated", filter),
                    Err(_) => return full_with_reason(out, "delta unavailable", filter),
                }
            } else {
                (delta.patch.clone(), delta.files.len())
            };
            out["mode"] = json!("delta");
            out["patch"] = json!(patch);
            out["fileCounts"]["delta"] = json!(delta_count);
            let paths = delta.files.iter().map(|file| file.path.clone()).collect();
            let files = review_files(&cumulative_files, &delta.files);
            attach_read(core, task, out, &files, super::inspect_nav::ChangeSet::Only(paths), filter, false);
            Ok(())
        }
        Ok(_) => full_with_reason(out, "delta truncated", filter),
        Err(_) => full_with_reason(out, "delta unavailable", filter),
    }
}

/// Incremental view since the coordinator's last acknowledged read. Never mutates.
pub(super) async fn since_read_http(
    core: &Arc<Core>,
    id: &str,
    session: Option<&str>,
    body: &Value,
) -> Result<Value, ApiErr> {
    let task = core.drove.store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let run = fenced_run(core, &task, session)?;
    if task.status != TaskStatus::AwaitingApproval {
        return Err(invalid(format!(
            "Task `{}` has no frozen pending candidate; incremental inspection needs `awaiting_approval`",
            task.key
        )));
    }
    let d = task.delivery.as_ref().ok_or_else(|| invalid("No isolated delivery on the task"))?;
    let filter = body["path"].as_str().map(str::trim).filter(|s| !s.is_empty());
    if let Some(f) = filter {
        safe_filter_path(f)?;
    }
    if d.provider_base.is_some() && d.provider_hash.is_some() {
        let candidate = d.provider_hash.clone();
        let mut out = json!({
            "taskId": task.id,
            "taskKey": task.key,
            "candidate": candidate,
            "currentTree": "",
            "base": base_of(d),
        });
        provider_since_read(core, &run, &task, d, &mut out, filter)?;
        return Ok(out);
    }
    let current_tree = d.candidate.as_ref().map(|c| c.tree.clone()).unwrap_or_default();
    let candidate = d.candidate.as_ref().map(|c| c.commit.as_str()).or(d.provider_hash.as_deref());
    let mut out = json!({
        "taskId": task.id,
        "taskKey": task.key,
        "candidate": candidate,
        "currentTree": current_tree,
        "base": base_of(d),
    });
    let files = candidate_files(d);
    let full_files = files.clone();
    let full = |out: &mut Value, reason: &str| -> Result<(), ApiErr> {
        out["mode"] = json!("full");
        out["reason"] = json!(reason);
        out["patch"] = json!(git_patch(&run, d, filter)?);
        attach_read(core, &task, out, &full_files, super::inspect_nav::ChangeSet::All, filter, true);
        Ok(())
    };
    let Some(receipt) = core.drove.store.read_receipt(id) else {
        // First read: the full frozen patch, no receipt written.
        full(&mut out, "first read")?;
        return Ok(out);
    };
    out["previousTree"] = json!(receipt.tree);
    if receipt.session != run.coordinator.host_session || run.coordinator.generation != receipt.generation {
        // The coordinator identity moved (transfer or resume); the previous read is
        // not this reader's baseline anymore.
        full(&mut out, "coordinator changed since the last read")?;
        return Ok(out);
    }
    if base_of(d) != receipt.base {
        // A different base invalidates tree-to-tree comparison even when trees match.
        full(&mut out, "base changed")?;
        return Ok(out);
    }
    if current_tree.is_empty() || receipt.tree.is_empty() {
        full(&mut out, "unsupported delta (no comparable candidate tree)")?;
        return Ok(out);
    }
    if current_tree == receipt.tree {
        out["mode"] = json!("unchanged");
        out["patch"] = json!("");
        attach_read(core, &task, &mut out, &files, super::inspect_nav::ChangeSet::Only(Vec::new()), filter, false);
        return Ok(out);
    }
    let delta_files = match changed_between(&run, &receipt.tree, &current_tree) {
        Ok(delta_files) => delta_files,
        Err(_) => {
            full(&mut out, "missing previous tree")?;
            return Ok(out);
        }
    };
    match tree_delta(&run, &receipt.tree, &current_tree, filter) {
        Ok(patch) => {
            out["mode"] = json!("delta");
            out["patch"] = json!(patch);
            let paths = delta_files.iter().map(|file| file.path.clone()).collect();
            let review = review_files(&files, &delta_files);
            attach_read(core, &task, &mut out, &review, super::inspect_nav::ChangeSet::Only(paths), filter, false);
            Ok(out)
        }
        Err(_) => {
            full(&mut out, "missing previous tree")?;
            Ok(out)
        }
    }
}

/// Explicitly acknowledge the current frozen pending candidate (writes the receipt).
pub(super) async fn record_read_http(
    core: &Arc<Core>,
    id: &str,
    session: Option<&str>,
    body: &Value,
) -> Result<Value, ApiErr> {
    let task = core.drove.store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let run = fenced_run(core, &task, session)?;
    let candidate = body["candidate"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| {
        ApiErr::new(400, "candidate_required", "Pass the exact pinned candidate from h2 drove diff TASK")
    })?;
    if body["path"].as_str().map(str::trim).is_some_and(|s| !s.is_empty()) {
        return Err(ApiErr::new(
            400,
            "invalid_params",
            "acknowledgements are never partial; --path belongs to --since-read only",
        ));
    }
    // Provider manifest deliveries bind the receipt to the digest of the frozen
    // evidence, recomputed and revalidated here so a drifted candidate cannot be acked
    // against stale material.
    let mut evidence_digest: Option<String> = None;
    if let Some(d) = task.delivery.as_ref()
        && d.provider_base.is_some()
    {
        let pinned = d.provider_hash.as_deref().ok_or_else(|| invalid("provider candidate is not pinned"))?;
        let (_, _, actual) = provider_evidence(&run, pinned)?;
        let provided = body
            .get("evidenceDigest")
            .or_else(|| body.get("evidence_digest"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiErr::new(
                    400,
                    "evidence_digest_required",
                    "Provider candidates require --evidence-digest from the inspect output",
                )
            })?;
        if provided != actual {
            return Err(ApiErr::new(
                409,
                "evidence_mismatch",
                "evidence digest mismatch: the pinned candidate's frozen evidence changed since it was read",
            ));
        }
        evidence_digest = Some(actual);
    }
    let receipt = core.drove.store.record_read_receipt(
        id,
        candidate,
        evidence_digest.as_deref(),
        session.unwrap_or_default(),
        run.coordinator.generation,
    )?;
    Ok(json!({
        "ok": true,
        "taskId": task.id,
        "taskKey": task.key,
        "receipt": receipt,
        "hint": "Later h2 drove inspect TASK --since-read calls show only what changed since this read.",
    }))
}
