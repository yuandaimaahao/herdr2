//! Versioned `h2 drove send` and the worker's spec-revision receipt.
use super::http::ApiErr;
use super::pool::send_to_task_worker;
use super::types::revisions::{self, SpecRevisionKind};
use crate::runtime::Core;
use serde_json::{Value, json};
use std::sync::Arc;

fn revision_error(err: String) -> ApiErr {
    if err.contains("was already superseded") {
        ApiErr::new(409, "revision_superseded", err)
    } else {
        ApiErr::new(400, "invalid_revision", err)
    }
}

pub(super) async fn send_task(core: &Arc<Core>, id: &str, body: &Value) -> Result<Value, ApiErr> {
    let task = core.drove.store.get_task(id).ok_or_else(|| ApiErr::new(404, "not_found", "Task not found"))?;
    let text = body["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiErr::new(400, "bad_request", "text must be non-empty"))?;
    let interrupt = body["interrupt"].as_bool() == Some(true);
    let kind = SpecRevisionKind::parse(body["kind"].as_str().unwrap_or("append")).map_err(revision_error)?;
    let target = body.get("targetVersion").or_else(|| body.get("target_version")).and_then(Value::as_u64);
    let (mut rev, effective) =
        revisions::apply_revision(&task.spec.change, &task.spec_revisions, task.spec_version, kind, target, text)
            .map_err(revision_error)?;
    let message = revisions::revision_message(&rev);
    let sent =
        send_to_task_worker(core, &task, &message, interrupt).await.map_err(|e| ApiErr::new(409, "send_failed", e))?;
    rev.delivered = true;
    let version = rev.version;
    let old = task.spec_version;
    let updated = core.drove.store.update_task(&task.id, |t| {
        if t.spec_version != old {
            return;
        }
        t.spec_version = version;
        t.effective_change = effective.clone();
        t.spec_revisions.push(rev.clone());
    });
    let Some(updated) = updated else {
        return Err(ApiErr::new(404, "not_found", "Task not found"));
    };
    if updated.spec_version != version {
        return Err(ApiErr::new(409, "revision_superseded", "spec changed while the revision was being delivered"));
    }
    let mut out = sent;
    if let Some(map) = out.as_object_mut() {
        map.insert("specVersion".into(), json!(version));
        map.insert("revision".into(), json!(rev));
        map.insert("effectiveChange".into(), json!(updated.effective_change));
    }
    Ok(out)
}

/// `None` when the worker omitted the field. A future version is rejected.
pub(super) fn parse_spec_revision(body: &Value, spec_version: u64) -> Result<Option<u64>, ApiErr> {
    let Some(raw) = body.get("specRevision").or_else(|| body.get("spec_revision")) else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let n = raw
        .as_u64()
        .ok_or_else(|| ApiErr::new(422, "invalid_spec_revision", "specRevision must be an integer >= 0"))?;
    if n > spec_version {
        return Err(ApiErr::new(
            422,
            "invalid_spec_revision",
            format!("specRevision {n} is newer than delivered spec v{spec_version}"),
        ));
    }
    Ok(Some(n))
}
