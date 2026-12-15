//! Coordinator-only incremental inspection of frozen task candidates: `--since-read`
//! shows only previous-tree -> current-tree deltas (reversions included), with safe full
//! fallbacks; `--record-read` acknowledges the current pending candidate explicitly.
//! Reading never mutates anything; only an explicit acknowledgement writes a receipt.
use super::delivery::candidate_patch;
use super::takeover::fenced_run;
use super::{http::ApiErr, types::*};
use crate::runtime::Core;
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
fn tree_delta(run: &Run, previous: &str, current: &str) -> Result<String, String> {
    if !valid_tree_id(previous) || !valid_tree_id(current) {
        return Err("receipt tree is not a valid git object name".into());
    }
    let out = crate::checkpoint::run_git_bytes(
        Path::new(&run.cwd),
        &["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames", previous, current, "--"],
        &[],
        None,
    )?;
    String::from_utf8(out).map_err(|e| e.to_string())
}

fn base_of(d: &Delivery) -> String {
    d.candidate.as_ref().map_or_else(|| d.base.clone(), |c| c.base_commit.clone())
}

/// Incremental view since the coordinator's last acknowledged read. Never mutates.
pub(super) async fn since_read_http(core: &Arc<Core>, id: &str, session: Option<&str>) -> Result<Value, ApiErr> {
    let task = core.drove.store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let run = fenced_run(core, &task, session)?;
    if task.status != TaskStatus::AwaitingApproval {
        return Err(invalid(format!(
            "Task `{}` has no frozen pending candidate; incremental inspection needs `awaiting_approval`",
            task.key
        )));
    }
    let d = task.delivery.as_ref().ok_or_else(|| invalid("No isolated delivery on the task"))?;
    let current_tree = d.candidate.as_ref().map(|c| c.tree.clone()).unwrap_or_default();
    let candidate = d.candidate.as_ref().map(|c| c.commit.as_str()).or(d.provider_hash.as_deref());
    let mut out = json!({
        "taskId": task.id,
        "taskKey": task.key,
        "candidate": candidate,
        "currentTree": current_tree,
        "base": base_of(d),
    });
    let full = |out: &mut Value, reason: &str, run: &Run, d: &Delivery| -> Result<(), ApiErr> {
        out["mode"] = json!("full");
        out["reason"] = json!(reason);
        out["patch"] = json!(candidate_patch(run, d)?);
        Ok(())
    };
    let Some(receipt) = core.drove.store.read_receipt(id) else {
        // First read: the full frozen patch, no receipt written.
        full(&mut out, "first read", &run, d)?;
        return Ok(out);
    };
    out["previousTree"] = json!(receipt.tree);
    if receipt.session != run.coordinator.host_session || run.coordinator.generation != receipt.generation {
        // The coordinator identity moved (transfer or resume); the previous read is
        // not this reader's baseline anymore.
        full(&mut out, "coordinator changed since the last read", &run, d)?;
        return Ok(out);
    }
    if base_of(d) != receipt.base {
        // A different base invalidates tree-to-tree comparison even when trees match.
        full(&mut out, "base changed", &run, d)?;
        return Ok(out);
    }
    if current_tree.is_empty() || receipt.tree.is_empty() {
        full(&mut out, "unsupported delta (no comparable candidate tree)", &run, d)?;
        return Ok(out);
    }
    if current_tree == receipt.tree {
        out["mode"] = json!("unchanged");
        out["patch"] = json!("");
        return Ok(out);
    }
    match tree_delta(&run, &receipt.tree, &current_tree) {
        Ok(patch) => {
            out["mode"] = json!("delta");
            out["patch"] = json!(patch);
            Ok(out)
        }
        Err(_) => {
            full(&mut out, "missing previous tree", &run, d)?;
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
    let receipt =
        core.drove.store.record_read_receipt(id, candidate, session.unwrap_or_default(), run.coordinator.generation)?;
    Ok(json!({
        "ok": true,
        "taskId": task.id,
        "taskKey": task.key,
        "receipt": receipt,
        "hint": "Later h2 drove inspect TASK --since-read calls show only what changed since this read.",
    }))
}
