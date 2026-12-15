//! Compile and validate a whole batch before publishing any runnable work.
use super::http::{ApiErr, is_local_session_bound, resolve_session_meta_and_entries};
use super::routes::{header, reactivate_run_if_needed, replace_item_in_value, tasks_need_worktree_preflight};
use super::store::Store;
use super::types::*;
use crate::runtime::Core;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(super) enum Submission<'a> {
    New,
    Preview,
    Append,
    Expansion(&'a Task),
}

pub(super) fn field<T: serde::de::DeserializeOwned>(v: &Value, key: &str) -> Result<Option<T>, ApiErr> {
    serde_json::from_value(v[key].clone()).map_err(|e| ApiErr::new(400, "invalid_field", format!("invalid {key}: {e}")))
}

pub(super) fn dependencies(v: &Value) -> Result<Vec<String>, ApiErr> {
    if v.is_null() {
        return Ok(vec![]);
    }
    let invalid = || ApiErr::new(400, "invalid_field", "deps must be an array of nonempty task keys or IDs");
    v.as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|d| d.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from).ok_or_else(invalid))
        .collect()
}

pub(super) async fn prepare_run(
    core: &Arc<Core>,
    headers: &BTreeMap<String, String>,
    body: &Value,
    internal_admin: bool,
) -> Result<Run, ApiErr> {
    let host_session = body["hostSession"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiErr::new(400, "bad_request", "hostSession must be a non-empty string"))?;
    if !internal_admin && header(headers, "x-drove-coordinator", "x-co-coordinator") != Some(host_session) {
        return Err(ApiErr::new(409, "fenced", "coordinator session mismatch"));
    }
    let objective = body["objective"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiErr::new(400, "bad_request", "objective must be non-empty"))?;
    let cwd = body["cwd"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiErr::new(400, "bad_request", "cwd must be non-empty"))?;
    let host = body["host"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("herdr2");
    let max_conc = field::<u64>(body, "maxConcurrency")?.unwrap_or(4);
    if !(1..=16).contains(&max_conc) {
        return Err(ApiErr::new(400, "bad_request", "maxConcurrency must be 1..16"));
    }
    let (detected_agent, detected_model, detected_pid, _, _) =
        resolve_session_meta_and_entries(core, host_session, true, false).await;
    let session_bound = is_local_session_bound(core, host_session);
    let agent = body["agent"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from).or(detected_agent);
    let model = body["model"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from).or(detected_model);
    let host_pid = body["hostPid"].as_u64().and_then(|v| u32::try_from(v).ok()).or(detected_pid);
    let mut goal_json = body.get("goal").cloned();
    let mut verify_policy: Option<VerifyPolicy> = None;
    for key in ["verifyPolicy", "verifyConvergence"] {
        if let Some(v) = body.get(key).filter(|v| !v.is_null()) {
            verify_policy = Some(super::verify_policy::parse_value(v)?);
        }
    }
    if verify_policy.is_none()
        && let Some(obj) = goal_json.as_mut().and_then(Value::as_object_mut)
    {
        for key in ["verifyPolicy", "verifyConvergence"] {
            if let Some(v) = obj.remove(key).filter(|v| !v.is_null()) {
                verify_policy = Some(super::verify_policy::parse_value(&v)?);
            }
        }
    }
    let goal: Option<GoalPolicy> = match goal_json.filter(|v| !v.is_null()) {
        Some(v) => Some(
            serde_json::from_value(v).map_err(|e| ApiErr::new(400, "invalid_field", format!("invalid goal: {e}")))?,
        ),
        None => None,
    };
    let run = Store::prepare_run(super::store::CreateRunInput {
        objective: objective.into(),
        cwd: cwd.into(),
        host: host.into(),
        host_session: host_session.into(),
        agent,
        model,
        host_pid,
        session_bound,
        max_concurrency: max_conc as u32,
        budget: field(body, "budget")?,
        verify: field(body, "verify")?,
        verify_policy,
        goal,
    });
    super::coordinator::validate_policy(run.goal.as_ref(), run.verify.as_ref(), run.verify_policy.is_some())?;
    Ok(run)
}

pub(super) async fn submit(
    core: &Arc<Core>,
    headers: &BTreeMap<String, String>,
    body: &Value,
    internal_admin: bool,
) -> Result<Value, ApiErr> {
    let run = prepare_run(core, headers, body, internal_admin).await?;
    let preview = field::<bool>(body, "dryRun")?.unwrap_or(false);
    let mut run = run;
    batch(core, &mut run, None, body, true, preview).await
}

pub(super) async fn add_tasks_http(
    core: &Arc<Core>,
    run_id: &str,
    coord_header: Option<&str>,
    body: &Value,
) -> Result<Value, ApiErr> {
    let mut run = core.drove.store.get_run(run_id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    super::explore::require_editable(&run)?;
    if run.trashed_at.is_some() {
        return Err(ApiErr::new(409, "invalid_state", "Run is in trash"));
    }
    let policy_in_goal = body
        .get("goal")
        .and_then(Value::as_object)
        .is_some_and(|g| g.contains_key("verifyPolicy") || g.contains_key("verifyConvergence"));
    if body.get("verifyPolicy").is_some() || body.get("verifyConvergence").is_some() || policy_in_goal {
        return Err(ApiErr::new(
            400,
            "invalid_verify_policy",
            "verifyPolicy can only be declared when creating a new Run plan",
        ));
    }

    batch(core, &mut run, coord_header, body, false, false).await
}

pub(super) async fn batch(
    core: &Arc<Core>,
    run: &mut Run,
    coord_header: Option<&str>,
    body: &Value,
    create: bool,
    preview: bool,
) -> Result<Value, ApiErr> {
    let raw_list: Vec<Value> = if let Some(arr) = body.get("tasks").and_then(Value::as_array) {
        arr.clone()
    } else if body.is_array() {
        body.as_array().cloned().unwrap_or_default()
    } else if !create && body.is_object() && body.get("tasks").is_none() {
        vec![body.clone()]
    } else {
        return Err(ApiErr::new(400, "bad_request", "expected task object or { tasks: [...] }"));
    };
    if raw_list.is_empty() {
        return Err(ApiErr::new(400, "bad_request", "at least one task is required"));
    }

    let mut created = Vec::new();

    for raw in &raw_list {
        let base_key = raw["key"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiErr::new(400, "bad_request", "each task must have a non-empty key"))?
            .to_string();

        if raw
            .get("foreach")
            .is_some_and(|v| v.as_array().is_none_or(|a| a.is_empty()) || !raw["foreachFrom"].is_null())
        {
            return Err(ApiErr::new(400, "invalid_field", format!("invalid foreach on {base_key}")));
        }
        if let Some(foreach_arr) = raw.get("foreach").and_then(Value::as_array) {
            // Do not copy the entire item list into each expanded child.
            let mut template = raw.clone();
            template.as_object_mut().unwrap().remove("foreach");
            for (idx, item) in foreach_arr.iter().enumerate() {
                let child_key = format!("{base_key}#{}", idx + 1);
                let mut mutated = template.clone();
                let item_str = match item {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if let Some(obj) = mutated.as_object_mut() {
                    obj.insert("key".into(), Value::String(child_key));
                    let t_base = obj.get("title").and_then(Value::as_str).unwrap_or(&base_key);
                    obj.insert("title".into(), Value::String(format!("{t_base} [{}]", idx + 1)));
                    obj.insert("context".into(), item.clone());
                    apply_foreach_item_placeholders(obj, &item_str);
                }
                created.push(prepare_task(&run.id, &mutated)?);
            }
        } else {
            created.push(prepare_task(&run.id, raw)?);
        }
    }

    let mut worktree_warning: Option<String> = None;
    let cfg = core.drove.config_snapshot();
    for task in &created {
        super::explore::validate_task(run, task, &cfg)?;
        validate_task_contract(task, &cfg)?;
        run.check_reviewer(task)?;
        if run.exploration != Some(true) {
            super::explore::validate_research_refs(core, run, task)?;
        }
    }
    let skip_preflight = !create && body["skipWorktreePreflight"].as_bool() == Some(true);
    if !skip_preflight && tasks_need_worktree_preflight(&cfg, &[], &raw_list, Some(run.max_concurrency)) {
        let cwd_check = run.cwd.clone();
        let check = tokio::task::spawn_blocking(move || {
            super::integrate::check_drove_worktree_ready(&cwd_check).map_err(Box::new)
        })
        .await
        .map_err(|e| ApiErr::new(500, "internal", format!("preflight join error: {e}")))?;
        match check {
            Ok(ok) => worktree_warning = ok.dirty_warning,
            Err(blocker) => {
                return Err(ApiErr::new(
                    422,
                    "worktree_not_ready",
                    format!("{} | 建议处理：{}", blocker.message, blocker.fix_hint),
                ));
            }
        }
    }

    let policy_preview = if create && run.verify_policy.is_some() {
        super::verify_policy::resolve_and_bind(run, &created)?
    } else {
        Value::Null
    };
    let mode = if preview {
        Submission::Preview
    } else if create {
        Submission::New
    } else {
        Submission::Append
    };
    core.drove.store.publish_plan(run, &mut created, mode)?;
    if preview {
        let labels: BTreeMap<_, _> = created.iter().map(|t| (&t.id, &t.key)).collect();
        let tasks: Vec<_> = created
            .iter()
            .map(|t| {
                let deps: Vec<_> = t.deps.iter().map(|id| labels[id]).collect();
                json!({"key": t.key, "deps": deps, "when": t.when, "foreachFrom": t.foreach_from})
            })
            .collect();
        let mut preview = json!({"dryRun":true,"tasks":tasks,"worktreeWarning":worktree_warning});
        // Advisory diagnostics: deterministic, read-only and additive to the preview.
        preview["warnings"] =
            json!(super::plan_diag::dry_run_warnings_with_policy(&created, &cfg, run.verify_policy.as_ref()));
        if !policy_preview.is_null() {
            preview["verifyPolicy"] = policy_preview;
        }
        return Ok(preview);
    }
    if create {
        super::ai::spawn_auto_title(core.clone(), run.id.clone(), run.objective.clone());
    } else {
        reactivate_run_if_needed(core, run, coord_header, body["hostSession"].as_str()).await;
    }
    for t in &created {
        super::ai::spawn_task_enrich(core.clone(), run.id.clone(), t.id.clone());
    }
    core.drove.wake_scheduler();
    let mut out = json!({"tasks":created});
    if create {
        out["run"] = json!(run);
        if !policy_preview.is_null() {
            out["verifyPolicy"] = policy_preview;
        }
    }
    if let Some(w) = worktree_warning {
        out["worktreeWarning"] = json!(w);
    }
    Ok(out)
}

fn apply_foreach_item_placeholders(obj: &mut serde_json::Map<String, Value>, item_str: &str) {
    for k in [
        "spec",
        "exec",
        "files",
        "cache",
        "target",
        "change",
        "prompt",
        "acceptance",
        "constraints",
        "ownership",
        "verify",
    ] {
        if let Some(v) = obj.get_mut(k) {
            replace_item_in_value(v, item_str);
        }
    }
}

fn prepare_task(run_id: &str, raw: &Value) -> Result<Task, ApiErr> {
    let key = raw["key"].as_str().unwrap().trim().to_string();
    let title = raw["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&key).to_string();
    if raw.get("spec").is_some_and(|v| !v.is_object()) {
        return Err(ApiErr::new(400, "invalid_field", format!("invalid spec on {key}")));
    }
    let mut spec: Spec = if raw.get("spec").is_some_and(Value::is_object) {
        serde_json::from_value(raw["spec"].clone())
            .map_err(|e| ApiErr::new(400, "invalid_field", format!("invalid spec on {key}: {e}")))?
    } else {
        Spec {
            target: raw["target"].as_str().unwrap_or("workspace").to_string(),
            change: raw["change"].as_str().or_else(|| raw["prompt"].as_str()).unwrap_or(&title).to_string(),
            constraints: raw["constraints"].as_str().map(String::from),
            ownership: raw["ownership"].as_str().map(String::from),
            acceptance: raw["acceptance"].as_str().unwrap_or("Complete cleanly").to_string(),
            verify: None,
            verify_mode: None,
        }
    };
    if let Some(verify) = field(raw, "verify")? {
        if spec.verify.as_ref().is_some_and(|other| *other != verify) {
            return Err(ApiErr::new(400, "invalid_field", format!("conflicting spec.verify and verify on {key}")));
        }
        spec.verify = Some(verify);
    }
    if let Some(mode) = field::<VerifyMode>(raw, "verifyMode")? {
        if spec.verify_mode.is_some_and(|other| other != mode) {
            return Err(ApiErr::new(
                400,
                "invalid_field",
                format!("conflicting spec.verifyMode and verifyMode on {key}"),
            ));
        }
        spec.verify_mode = Some(mode);
    }
    let deps = dependencies(&raw["deps"])?;
    let tags = field(raw, "tags")?.unwrap_or_default();
    let files = field(raw, "files")?.unwrap_or_default();
    let foreach_from: Option<ForeachFrom> = field(raw, "foreachFrom")?;
    let is_template = foreach_from.is_some();

    let mut assign: Option<Assign> = field(raw, "assign")?;
    if let Some(role) = field::<String>(raw, "role")?.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let mut a = assign.unwrap_or_default();
        if a.role.is_none() {
            a.role = Some(role.to_string());
        }
        assign = Some(a);
    }

    let fork_from = raw["forkFrom"]
        .as_str()
        .or_else(|| raw["fork"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let fork_mode = raw["forkMode"]
        .as_str()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "auto" | "native" | "package"));
    let channels: Vec<String> = raw["channels"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().trim_start_matches('#').to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let research_refs = match raw
        .get("researchRefs")
        .filter(|v| !v.is_null())
        .or_else(|| raw.get("exploreRefs").filter(|v| !v.is_null()))
    {
        Some(v) => super::explore::parse_research_refs(v)?,
        None => Vec::new(),
    };

    let initial_status = if is_template || !deps.is_empty() { TaskStatus::Pending } else { TaskStatus::Ready };

    let task = Store::prepare_task(super::store::CreateTaskInput {
        run_id: run_id.to_string(),
        key,
        title,
        phase: raw["phase"].as_str().map(String::from),
        spec,
        tags,
        files,
        deps,
        output_schema: field(raw, "outputSchema")?,
        isolation: field(raw, "isolation")?.unwrap_or(Isolation::None),
        timeout_sec: field(raw, "timeoutSec")?,
        stall_warn_sec: field(raw, "stallWarnSec")?,
        stall_kill_sec: field(raw, "stallKillSec")?,
        when: field(raw, "when")?,
        assign,
        status: initial_status,
        result: None,
        kind: field(raw, "kind")?,
        trigger_rule: field(raw, "triggerRule")?,
        context: raw.get("context").cloned(),
        exec: field(raw, "exec")?,
        foreach_from,
        template: is_template.then_some(true),
        expanded_from: None,
        review: field(raw, "review")?,
        cache: raw.get("cache").cloned(),
        cached_from: None,
        strict_files: field(raw, "strictFiles")?,
        retry_on_worker_reported: field(raw, "retryOnWorkerReported")?,
        fork_from,
        fork_mode,
        channels,
        research_refs,
    });
    Ok(task)
}

pub(super) fn validate_task_contract(task: &Task, cfg: &DroveConfig) -> Result<(), ApiErr> {
    if let Some(role) = task.assign.as_ref().and_then(|a| a.role.as_deref())
        && super::config::resolve_role_config(cfg, role).is_none()
    {
        return Err(ApiErr::new(400, "unknown_role", format!("task {:?} specifies unknown role {role:?}", task.key)));
    }
    if !matches!(task.kind.as_deref(), None | Some("exec" | "agent")) {
        return Err(ApiErr::new(400, "invalid_field", format!("{} needs kind agent or exec", task.key)));
    }
    if task.output_schema.as_ref().is_some_and(|v| !v.is_object()) {
        return Err(ApiErr::new(400, "invalid_field", format!("{} needs an object for outputSchema", task.key)));
    }
    // Verification-mode contract: `independent` (or absent) keeps the historical Core gate.
    // A worker self-report can only replace or augment it for agent tasks that explicitly opt in.
    // Task-level `strictFiles` opt-in: `files` stops being advisory and becomes the
    // hard delivery scope, so the configured scope itself must be usable.
    if task.strict_files == Some(true)
        && let Err(msg) = super::roles::validate_strict_files_scope(&task.files)
    {
        return Err(ApiErr::new(422, "invalid_strict_files", format!("{}: {msg}", task.key)));
    }
    let mode = task.spec.verify_mode();
    if mode != VerifyMode::Independent {
        if task.kind.as_deref() == Some("exec") {
            return Err(ApiErr::new(
                422,
                "unsupported_exec_verify_mode",
                format!(
                    "{}: exec tasks have no agent to self-report checks; verifyMode must stay independent",
                    task.key
                ),
            ));
        }
        let has_cmd = task.spec.verify_cmd().is_some();
        if mode == VerifyMode::Worker && has_cmd {
            return Err(ApiErr::new(
                422,
                "conflicting_verify_mode",
                format!(
                    "{}: verifyMode worker must not also set spec.verify; use mode both if the command should still run",
                    task.key
                ),
            ));
        }
        if mode == VerifyMode::Both && !has_cmd {
            return Err(ApiErr::new(
                422,
                "conflicting_verify_mode",
                format!(
                    "{}: verifyMode both requires a spec.verify command to run alongside the worker report",
                    task.key
                ),
            ));
        }
    }
    if task.kind.as_deref() != Some("exec") {
        return Ok(());
    }
    if task.review.as_ref().is_some_and(|r| r.keep_regression_tests == Some(true)) {
        return Err(ApiErr::new(
            422,
            "unsupported_exec_review",
            format!(
                "{}: keepRegressionTests would modify the verified exec candidate. Use a separate test task.",
                task.key
            ),
        ));
    }
    if task.output_schema.is_some() && task.exec.as_ref().and_then(|e| e.parse_json) == Some(false) {
        return Err(ApiErr::new(422, "invalid_field", format!("{} needs exec.parseJson for outputSchema", task.key)));
    }
    if task.exec.as_ref().is_some_and(|ex| ex.program.as_ref().or(ex.cmd.as_ref()).is_none_or(|v| v.trim().is_empty()))
    {
        return Err(ApiErr::new(400, "invalid_field", format!("{} needs exec.cmd or exec.program", task.key)));
    }
    Ok(())
}

/// Resolve forward references against the complete graph. A static foreach
/// aliases its children, but a when/foreachFrom source must be a single task.
pub(super) fn resolve_graph(existing: &[&Task], incoming: &mut [Task]) -> Result<(), ApiErr> {
    let all: Vec<_> = existing.iter().copied().chain(incoming.iter()).collect();
    let mut by_ref = BTreeMap::new();
    let mut groups = BTreeMap::<&str, Vec<usize>>::new();
    for (i, t) in all.iter().enumerate() {
        if by_ref.insert(t.key.as_str(), i).is_some() || by_ref.insert(t.id.as_str(), i).is_some() {
            return Err(ApiErr::new(409, "duplicate_key", format!("duplicate task key {:?}", t.key)));
        }
        if let Some((parent, suffix)) = t.key.rsplit_once('#')
            && suffix.parse::<usize>().is_ok()
        {
            groups.entry(parent).or_default().push(i);
        }
    }
    for (parent, children) in &groups {
        if let Some(&i) = by_ref.get(parent)
            && children.iter().any(|&idx| all[idx].expanded_from.as_ref() != Some(&all[i].id))
        {
            return Err(ApiErr::new(409, "duplicate_key", format!("ambiguous foreach key {parent}")));
        }
    }
    let mut graph = Vec::with_capacity(all.len());
    let mut explicit_counts = Vec::with_capacity(all.len());
    for t in &all {
        let mut deps = Vec::new();
        let unknown =
            |name: &str| ApiErr::new(400, "unknown_dep", format!("task {:?} references unknown task {name:?}", t.key));
        for dep in &t.deps {
            if let Some(&i) = by_ref.get(dep.as_str()) {
                deps.push(i);
            } else if let Some(group) = groups.get(dep.as_str()) {
                deps.extend(group.iter().copied());
            } else {
                return Err(unknown(dep));
            }
        }
        let mut seen = BTreeSet::new();
        deps.retain(|n| seen.insert(*n));
        explicit_counts.push(deps.len());
        for name in [t.when.as_ref().map(|w| &w.task), t.foreach_from.as_ref().map(|f| &f.task)].into_iter().flatten() {
            let i = *by_ref.get(name.as_str()).ok_or_else(|| unknown(name))?;
            if seen.insert(i) {
                deps.push(i);
            }
        }
        graph.push(deps);
    }
    // Iterative DFS keeps long chains off the call stack and reports a concrete cycle.
    let mut state = vec![0; all.len()];
    for root in 0..all.len() {
        if state[root] != 0 {
            continue;
        }
        let mut stack = vec![(root, 0)];
        state[root] = 1;
        while let Some((node, next)) = stack.last_mut() {
            let Some(&child) = graph[*node].get(*next) else {
                state[*node] = 2;
                stack.pop();
                continue;
            };
            *next += 1;
            match state[child] {
                0 => {
                    state[child] = 1;
                    stack.push((child, 0));
                }
                1 => {
                    let path = stack
                        .iter()
                        .skip_while(|(n, _)| *n != child)
                        .map(|(n, _)| all[*n].key.as_str())
                        .chain(std::iter::once(all[child].key.as_str()))
                        .collect::<Vec<_>>()
                        .join(" -> ");
                    return Err(ApiErr::new(422, "dependency_cycle", format!("dependency cycle: {path}")));
                }
                _ => {}
            }
        }
    }
    let ids: Vec<_> = all.iter().map(|t| t.id.clone()).collect();
    for (t, (edges, count)) in incoming.iter_mut().zip(graph.into_iter().zip(explicit_counts).skip(existing.len())) {
        t.deps = edges.into_iter().map(|i| ids[i].clone()).collect();
        t.implicit_deps = t.deps[count..].to_vec();
        if t.status == TaskStatus::Ready && !t.deps.is_empty() {
            t.status = TaskStatus::Pending;
        }
    }
    Ok(())
}

pub(super) fn normalize_snapshot_deps(tasks: &mut [Task]) {
    let snapshot: Vec<Task> = tasks.to_vec();
    for task in tasks.iter_mut() {
        let mut resolved = Vec::new();
        let mut push_unique = |id: String| {
            if !resolved.contains(&id) {
                resolved.push(id);
            }
        };
        let parent_tpl = task.expanded_from.as_deref().and_then(|pid| snapshot.iter().find(|c| c.id == pid));
        let parent_dep_ids: std::collections::HashSet<String> = parent_tpl
            .map(|tpl| {
                tpl.deps
                    .iter()
                    .filter_map(|pd| snapshot.iter().find(|c| &c.id == pd || &c.key == pd))
                    .map(|c| c.id.clone())
                    .collect()
            })
            .unwrap_or_default();

        for dep in &task.deps {
            if let Some(target) = snapshot.iter().find(|c| &c.id == dep || &c.key == dep) {
                if parent_dep_ids.contains(&target.id) {
                    continue;
                }
                if target.template == Some(true)
                    && task.expanded_from.as_deref() != Some(target.id.as_str())
                    && target.expansion_state.as_deref() == Some("done")
                {
                    let children: Vec<String> = snapshot
                        .iter()
                        .filter(|c| c.expanded_from.as_deref() == Some(target.id.as_str()))
                        .map(|c| c.id.clone())
                        .collect();
                    if !children.is_empty() {
                        for cid in children {
                            push_unique(cid);
                        }
                    } else {
                        push_unique(target.id.clone());
                    }
                } else {
                    push_unique(target.id.clone());
                }
            } else {
                let mut matched_foreach = false;
                for child in snapshot
                    .iter()
                    .filter(|c| c.key.strip_prefix(dep.as_str()).is_some_and(|rest| rest.starts_with('#')))
                {
                    matched_foreach = true;
                    push_unique(child.id.clone());
                }
                if !matched_foreach {
                    push_unique(dep.clone());
                }
            }
        }
        if let Some(tpl) = parent_tpl {
            push_unique(tpl.id.clone());
        }
        task.deps = resolved;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drove::scheduler::readiness;

    #[test]
    fn legacy_ready_rows_wait_for_when_and_implicit_success_does_not_satisfy_any_success() {
        let mut source = prepare_task("run", &json!({"key":"source"})).unwrap();
        let mut guarded = prepare_task("run", &json!({"key":"guarded","when":{"task":"source"}})).unwrap();
        assert_eq!(guarded.status, TaskStatus::Ready);
        assert_eq!(readiness(&guarded, std::slice::from_ref(&source)), TaskStatus::Pending);
        source.status = TaskStatus::Succeeded;
        assert_eq!(readiness(&guarded, std::slice::from_ref(&source)), TaskStatus::Ready);

        let mut failed = prepare_task("run", &json!({"key":"failed"})).unwrap();
        failed.status = TaskStatus::Failed;
        guarded.deps.push(failed.key.clone());
        guarded.trigger_rule = Some(TriggerRule::AnySuccess);
        resolve_graph(&[&source, &failed], std::slice::from_mut(&mut guarded)).unwrap();
        assert_eq!(guarded.implicit_deps, vec![source.id.clone()]);
        assert_eq!(readiness(&guarded, &[source, failed]), TaskStatus::Skipped);
    }
}
