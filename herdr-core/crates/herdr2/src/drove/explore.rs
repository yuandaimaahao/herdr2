//! Server-built investigation plans. A dedicated endpoint makes old targets
//! reject this request before scheduling anything with weaker permissions.
use super::{config, http::ApiErr, plan, reviewer_access, sandbox, types::*};
use crate::runtime::Core;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn require_editable(run: &Run) -> Result<(), ApiErr> {
    if run.exploration == Some(true) {
        return Err(ApiErr::new(
            409,
            "exploration_locked",
            "Exploration tasks and their execution policy are fixed. Start a new Run to change the plan.",
        ));
    }
    Ok(())
}

pub(super) fn validate_task(run: &Run, t: &Task, cfg: &DroveConfig) -> Result<(), ApiErr> {
    if run.exploration != Some(true) {
        return Ok(());
    }
    reviewer_access::require_mounts(sandbox::sandbox_backend())?;
    let role = t.assign.as_ref().and_then(|a| a.role.as_deref());
    if role != Some("researcher")
        || config::role_spec_for(cfg, role).2 != RoleAccessMode::Readonly
        || t.kind.as_deref() == Some("exec")
        || t.exec.is_some()
        || t.review.is_some()
        || t.spec.verify.is_some()
        || t.isolation != Isolation::None
        || t.fork_from.is_some()
        || run.verify.is_some()
    {
        return Err(ApiErr::new(
            422,
            "invalid_exploration",
            "Exploration requires the readonly researcher role without exec, verification, review or forks",
        ));
    }
    Ok(())
}

fn schema() -> Value {
    let strings = json!({"type":"array","items":{"type":"string"}});
    json!({"type":"object","required":["conclusions","evidence","risks","openQuestions"],
        "properties":{"conclusions":strings,"risks":strings,"openQuestions":strings,
          "evidence":{"type":"array","items":{"type":"object","required":["source","detail"],
            "properties":{"source":{"type":"string"},"line":{"type":"integer"},"detail":{"type":"string"},"callChain":strings}}}}})
}

fn build(body: &Value) -> Result<Value, ApiErr> {
    let topics = plan::field::<Vec<String>>(body, "topics")?.unwrap_or_default();
    let max = plan::field::<u64>(body, "maxConcurrency")?.unwrap_or(4);
    if !(1..=8).contains(&topics.len())
        || topics.iter().any(|s| s.trim().is_empty() || s.len() > 8192)
        || !(1..=8).contains(&max)
    {
        return Err(ApiErr::new(
            400,
            "invalid_exploration",
            "Provide 1 to 8 topics of 1 to 8192 bytes each and maxConcurrency of 1 to 8",
        ));
    }
    let tasks: Vec<_> = topics.iter().enumerate().map(|(i,topic)| json!({
        "key":format!("research-{}",i+1),"title":topic.trim().chars().take(80).collect::<String>(),
        "role":"researcher","target":"workspace","isolation":"none",
        "change":format!("Investigate without modifying files or remote state. Topic:\n{}",topic.trim()),
        "acceptance":"Return conclusions, evidence, risks and openQuestions as arrays in data. For each piece of evidence cite source (file path or reference) and detail, plus line and callChain when known. List gaps instead of guessing.",
        "outputSchema":schema()
    })).collect();
    Ok(
        json!({"hostSession":body["hostSession"],"cwd":body["cwd"],"objective":format!("Read-only research: {}",topics.join(" / ")),
        "maxConcurrency":max.min(topics.len() as u64),"tasks":tasks}),
    )
}

pub(super) async fn submit(
    core: &Arc<Core>,
    headers: &BTreeMap<String, String>,
    body: &Value,
    admin: bool,
) -> Result<Value, ApiErr> {
    let plan = build(body)?;
    let mut run = plan::prepare_run(core, headers, &plan, admin).await?;
    run.exploration = Some(true);
    plan::batch(core, &run, None, &plan, true, false).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explore_builds_fixed_tasks_and_bounds_parallelism() {
        let p = build(&json!({"topics":["甲","乙"],"verify":"bad","tasks":[{"kind":"exec"}]})).unwrap();
        assert_eq!(p["maxConcurrency"], 2);
        assert!(p.get("verify").is_none());
        assert_eq!(p["tasks"][0]["role"], "researcher");
        assert_eq!(
            p["tasks"][1]["outputSchema"]["required"],
            json!(["conclusions", "evidence", "risks", "openQuestions"])
        );
        for bad in [
            json!({"topics":[]}),
            json!({"topics":["  "]}),
            json!({"topics":["a"],"maxConcurrency":0}),
            json!({"topics":vec!["x";9]}),
        ] {
            assert!(build(&bad).is_err());
        }
    }
}
