//! Opt-in verification convergence for a new Run. Default per-task gates are untouched.
use super::http::ApiErr;
use super::types::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn verify_cmd(v: &VerifySpec) -> &str {
    match v {
        VerifySpec::Cmd(s) => s,
        VerifySpec::Obj(o) => &o.cmd,
    }
}

fn timeout_of(v: &VerifySpec) -> u64 {
    match v {
        VerifySpec::Cmd(_) => 300,
        VerifySpec::Obj(o) => o.timeout_sec.unwrap_or(300),
    }
}

pub(super) fn parse_value(v: &Value) -> Result<VerifyPolicy, ApiErr> {
    serde_json::from_value(v.clone())
        .map_err(|e| ApiErr::new(400, "invalid_verify_policy", format!("invalid verifyPolicy: {e}")))
}

fn derive_run_verify(tasks: &[&Task], cmd: &str) -> VerifySpec {
    let specs: Vec<&VerifySpec> = tasks.iter().filter_map(|t| t.spec.verify.as_ref()).collect();
    if let Some(first) = specs.first()
        && specs.iter().all(|s| *s == *first)
    {
        return (*first).clone();
    }
    let timeout = specs.iter().map(|s| timeout_of(s)).max().unwrap_or(300);
    if specs.iter().all(|s| matches!(s, VerifySpec::Cmd(raw) if raw.trim() == cmd)) {
        return VerifySpec::Cmd(cmd.to_string());
    }
    VerifySpec::Obj(VerifySpecObj {
        cmd: cmd.to_string(),
        timeout_sec: Some(timeout),
        max_rejections: None,
        max_stagnant_rejections: None,
    })
}

/// Resolve selected tasks against the new plan, validate local fallbacks, derive the Run
/// verification when absent, and bind the normalized policy to the Run. Returns the
/// read-only preview/explanation shown by `plan --dry-run`.
pub(super) fn resolve_and_bind(run: &mut Run, tasks: &[Task]) -> Result<Value, ApiErr> {
    let Some(policy) = run.verify_policy.clone() else {
        return Ok(Value::Null);
    };
    if policy.mode.as_deref().is_some_and(|m| m != "defer_to_run") {
        return Err(ApiErr::new(400, "invalid_verify_policy", "verifyPolicy.mode only supports `defer_to_run`"));
    }
    if policy.tasks.is_empty() {
        return Err(ApiErr::new(400, "invalid_verify_policy", "verifyPolicy.tasks must list at least two task keys"));
    }
    let by_ref: BTreeMap<&str, &Task> = tasks.iter().flat_map(|t| [(t.key.as_str(), t), (t.id.as_str(), t)]).collect();
    let mut selected_keys = Vec::new();
    let mut selected = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in &policy.tasks {
        let key = raw.trim();
        let Some(task) = by_ref.get(key).copied() else {
            return Err(ApiErr::new(
                400,
                "invalid_verify_policy",
                format!("verifyPolicy references unknown task {key:?}"),
            ));
        };
        if task.template == Some(true) {
            return Err(ApiErr::new(
                400,
                "invalid_verify_policy",
                format!("verifyPolicy cannot select template task {:?}", task.key),
            ));
        }
        if !seen.insert(task.key.clone()) {
            return Err(ApiErr::new(
                400,
                "invalid_verify_policy",
                format!("verifyPolicy lists task {:?} more than once", task.key),
            ));
        }
        let Some(vspec) = task.spec.verify.as_ref() else {
            return Err(ApiErr::new(
                422,
                "verify_policy_command_mismatch",
                format!("verifyPolicy task {:?} needs a non-empty spec.verify full command", task.key),
            ));
        };
        let cmd = verify_cmd(vspec).trim();
        if cmd.is_empty() {
            return Err(ApiErr::new(
                422,
                "verify_policy_command_mismatch",
                format!("verifyPolicy task {:?} needs a non-empty spec.verify full command", task.key),
            ));
        }
        selected_keys.push(task.key.clone());
        selected.push((task, cmd.to_string()));
    }
    if selected.len() < 2 {
        return Err(ApiErr::new(
            400,
            "invalid_verify_policy",
            "verifyPolicy requires at least two tasks with the same full verification command",
        ));
    }
    let full = selected[0].1.clone();
    if selected.iter().any(|(_, c)| *c != full) {
        return Err(ApiErr::new(
            422,
            "verify_policy_command_mismatch",
            "verifyPolicy selected tasks must have the same non-empty full verification command",
        ));
    }
    let existing_cmd = run.verify.as_ref().map(verify_cmd).map(str::trim).filter(|s| !s.is_empty());
    let source = if let Some(existing) = existing_cmd {
        if existing != full {
            return Err(ApiErr::new(
                409,
                "verify_policy_conflict",
                "verifyPolicy cannot override an existing different Run verify command",
            ));
        }
        "existing"
    } else if run.verify.as_ref().is_some() {
        return Err(ApiErr::new(
            409,
            "verify_policy_conflict",
            "verifyPolicy cannot override an existing different or empty Run verify command",
        ));
    } else {
        run.verify = Some(derive_run_verify(&selected.iter().map(|(t, _)| *t).collect::<Vec<_>>(), &full));
        "derived"
    };

    let mut normalized_local = BTreeMap::new();
    for (raw_key, raw_cmd) in &policy.local_verify {
        let Some(task) = by_ref.get(raw_key.trim()).copied() else {
            return Err(ApiErr::new(
                400,
                "invalid_verify_policy",
                format!("verifyPolicy.localVerify references unselected task {raw_key:?}"),
            ));
        };
        if !selected_keys.contains(&task.key) {
            return Err(ApiErr::new(
                400,
                "invalid_verify_policy",
                format!("verifyPolicy.localVerify only applies to selected tasks ({:?})", task.key),
            ));
        }
        let cmd = raw_cmd.trim();
        if cmd.is_empty() || cmd == full {
            return Err(ApiErr::new(
                422,
                "verify_policy_local_required",
                format!(
                    "verifyPolicy.localVerify.{} must be a non-empty lightweight command different from the deferred full command",
                    task.key
                ),
            ));
        }
        normalized_local.insert(task.key.clone(), cmd.to_string());
    }
    let mut worker_check_tasks = Vec::new();
    for (task, _) in &selected {
        if task.kind.as_deref() == Some("exec") {
            if !normalized_local.contains_key(&task.key) {
                return Err(ApiErr::new(
                    422,
                    "verify_policy_local_required",
                    format!(
                        "exec task {:?} has no workerCheck fallback; provide verifyPolicy.localVerify.{} or keep per-task verification",
                        task.key, task.key
                    ),
                ));
            }
            continue;
        }
        if normalized_local.contains_key(&task.key) {
            continue;
        }
        if task.spec.verify_mode() != VerifyMode::Both {
            return Err(ApiErr::new(
                422,
                "verify_policy_local_required",
                format!(
                    "task {:?} needs verifyPolicy.localVerify.{} or spec.verifyMode `both` (passed workerCheck required) to defer its full verify",
                    task.key, task.key
                ),
            ));
        }
        worker_check_tasks.push(task.key.clone());
    }

    let mut bound = VerifyPolicy {
        mode: Some("defer_to_run".into()),
        tasks: selected_keys.clone(),
        local_verify: normalized_local.clone(),
        command: Some(full.clone()),
    };
    if policy.command.as_deref().is_some_and(|c| c.trim() != full) {
        return Err(ApiErr::new(
            422,
            "verify_policy_command_mismatch",
            "verifyPolicy.command does not match the selected tasks' verification command",
        ));
    }
    bound.command = Some(full.clone());
    run.verify_policy = Some(bound);
    let local_keys: Vec<&String> = normalized_local.keys().collect();
    Ok(json!({
        "mode": "defer_to_run",
        "tasks": selected_keys,
        "localVerifyTasks": local_keys,
        "workerCheckTasks": worker_check_tasks,
        "localVerify": normalized_local,
        "command": full,
        "runVerifySource": source,
        "timing": "final_integrated_workspace_after_all_tasks_settle",
        "risk": "Selected tasks skip only the deferred full command; each keeps its lightweight local check or required passed workerCheck. The full command runs once on the final integrated tree during Run completion, and failure blocks completion. Rollback or changed integrations invalidate prior verification; no per-task full-result cache is reused across tasks, bases or environments."
    }))
}

#[derive(Debug)]
pub(super) enum TaskPlan {
    Default,
    Local(String),
    WorkerCheckOnly,
}

/// Decide how the task-level verification gate behaves under an active convergence policy.
/// Missing/invalid local evidence or a modified/empty Run verify fails closed.
pub(super) fn task_plan(run: &Run, task: &Task) -> Result<TaskPlan, ApiErr> {
    let Some(policy) = run.verify_policy.as_ref() else {
        return Ok(TaskPlan::Default);
    };
    if !policy.tasks.iter().any(|k| k == &task.key) {
        return Ok(TaskPlan::Default);
    }
    let Some(full) = policy.command.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(ApiErr::new(422, "verify_policy_invalid", "verifyPolicy is missing its deferred command"));
    };
    let Some(task_cmd) = task.spec.verify_cmd().map(str::trim) else {
        return Ok(TaskPlan::Default);
    };
    if task_cmd != full {
        return Ok(TaskPlan::Default);
    }
    let Some(run_cmd) = run.verify.as_ref().map(verify_cmd).map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(ApiErr::new(
            422,
            "verify_policy_invalid",
            "verifyPolicy requires the configured Run verification command",
        ));
    };
    if run_cmd != full {
        return Err(ApiErr::new(
            422,
            "verify_policy_invalid",
            "Run verify command differs from the verifyPolicy deferred command",
        ));
    }
    if let Some(local) = policy.local_verify.get(&task.key).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if local == full {
            return Err(ApiErr::new(
                422,
                "verify_policy_local_required",
                "verifyPolicy.localVerify must differ from the deferred full verification command",
            ));
        }
        return Ok(TaskPlan::Local(local.to_string()));
    }
    if task.kind.as_deref() != Some("exec") && task.spec.verify_mode() != VerifyMode::Independent {
        return Ok(TaskPlan::WorkerCheckOnly);
    }
    Err(ApiErr::new(
        422,
        "verify_policy_local_required",
        format!("task {:?} has no safe local verification or required passed workerCheck", task.key),
    ))
}

/// Final completion gate: refuse to complete under a policy that no longer matches the
/// declared tasks and Run verify, so a weakened gate can never bypass the full command.
pub(super) fn validate_completion(run: &Run, tasks: &[Task]) -> Result<(), ApiErr> {
    let Some(policy) = run.verify_policy.as_ref() else {
        return Ok(());
    };
    if policy.mode.as_deref().is_some_and(|m| m != "defer_to_run") || policy.tasks.len() < 2 {
        return Err(ApiErr::new(422, "verify_policy_invalid", "invalid verifyPolicy configuration"));
    }
    let full = policy
        .command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiErr::new(422, "verify_policy_invalid", "verifyPolicy is missing its deferred command"))?;
    let run_cmd = run.verify.as_ref().map(verify_cmd).map(str::trim).filter(|s| !s.is_empty());
    if run_cmd != Some(full) {
        return Err(ApiErr::new(
            422,
            "verify_policy_invalid",
            "Run verification command no longer matches verifyPolicy; restore it before completing",
        ));
    }
    let by_key: BTreeMap<&str, &Task> = tasks.iter().map(|t| (t.key.as_str(), t)).collect();
    let mut seen = BTreeSet::new();
    for key in &policy.tasks {
        if !seen.insert(key.as_str()) {
            return Err(ApiErr::new(
                422,
                "verify_policy_invalid",
                format!("verifyPolicy lists task {key:?} more than once"),
            ));
        }
        let Some(task) = by_key.get(key.as_str()).copied() else {
            return Err(ApiErr::new(
                422,
                "verify_policy_invalid",
                format!("verifyPolicy selected task {key:?} is missing"),
            ));
        };
        if task.spec.verify_cmd().map(str::trim) != Some(full) {
            return Err(ApiErr::new(
                422,
                "verify_policy_invalid",
                format!("verifyPolicy task {key:?} changed or lost its deferred full verify command"),
            ));
        }
        let local = policy.local_verify.get(key).map(|s| s.trim());
        if let Some(local) = local
            && (local.is_empty() || local == full)
        {
            return Err(ApiErr::new(
                422,
                "verify_policy_invalid",
                format!(
                    "verifyPolicy task {key:?} localVerify must be non-empty and differ from the deferred full command"
                ),
            ));
        }
        if task.kind.as_deref() == Some("exec") {
            if local.is_none() {
                return Err(ApiErr::new(
                    422,
                    "verify_policy_invalid",
                    format!("exec verifyPolicy task {key:?} needs a distinct lightweight localVerify"),
                ));
            }
        } else if local.is_none() && task.spec.verify_mode() != VerifyMode::Both {
            return Err(ApiErr::new(
                422,
                "verify_policy_invalid",
                format!("verifyPolicy task {key:?} no longer has a local check or requires passed workerCheck"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(key: &str, kind: Option<&str>, verify: Option<VerifySpec>, mode: Option<VerifyMode>) -> Task {
        serde_json::from_value(json!({
            "id": format!("tsk_{key}"), "runId": "run_1", "key": key, "title": key,
            "kind": kind,
            "spec": {"target": key, "change": "c", "acceptance": "a", "verify": verify, "verifyMode": mode},
            "status": "ready", "failures": 0, "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    fn run() -> Run {
        serde_json::from_value(json!({
            "id": "run_1", "objective": "o", "cwd": "/tmp",
            "coordinator": {"host": "local", "hostSession": "t1", "generation": 1},
            "maxConcurrency": 2, "status": "active",
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn resolution_derives_verify_requires_local_or_both_and_preserves_existing_limits() {
        let full = VerifySpec::Obj(VerifySpecObj {
            cmd: "cargo test --all".into(),
            timeout_sec: Some(45),
            max_rejections: Some(9),
            max_stagnant_rejections: Some(4),
        });
        let a = task("a", None, Some(full.clone()), Some(VerifyMode::Both));
        let b = task("b", None, Some(VerifySpec::Cmd("cargo test --all".into())), None);
        let mut r = run();
        r.verify_policy = Some(VerifyPolicy {
            mode: None,
            tasks: vec!["a".into(), "b".into()],
            local_verify: BTreeMap::from([("b".into(), "test -f b".into())]),
            command: None,
        });
        let preview = resolve_and_bind(&mut r, &[a.clone(), b.clone()]).unwrap();
        assert_eq!(preview["tasks"], json!(["a", "b"]));
        assert_eq!(preview["workerCheckTasks"], json!(["a"]));
        assert_eq!(preview["runVerifySource"], "derived");
        assert!(r.verify.is_some());
        let plan_a = task_plan(&r, &a).unwrap();
        assert!(matches!(plan_a, TaskPlan::WorkerCheckOnly));
        let plan_b = task_plan(&r, &b).unwrap();
        assert!(matches!(plan_b, TaskPlan::Local(ref c) if c == "test -f b"));

        let mut exec_missing = task("e", Some("exec"), Some(full.clone()), None);
        exec_missing.spec.verify = Some(full.clone());
        let mut r2 = run();
        r2.verify_policy = Some(VerifyPolicy { tasks: vec!["e".into(), "b".into()], ..Default::default() });
        let err = resolve_and_bind(&mut r2, &[exec_missing, b]).unwrap_err();
        assert_eq!(err.code, "verify_policy_local_required");

        let same_local = VerifyPolicy {
            tasks: vec!["a".into(), "b".into()],
            local_verify: BTreeMap::from([("a".into(), "cargo test --all".into())]),
            ..Default::default()
        };
        let mut r3 = run();
        r3.verify_policy = Some(same_local);
        assert_eq!(
            resolve_and_bind(&mut r3, &[a, task("b", None, Some(VerifySpec::Cmd("cargo test --all".into())), None)])
                .unwrap_err()
                .code,
            "verify_policy_local_required"
        );

        // Existing different Run verify is never overwritten.
        let mut r4 = run();
        r4.verify = Some(VerifySpec::Cmd("different".into()));
        r4.verify_policy = Some(VerifyPolicy {
            tasks: vec!["a".into(), "b".into()],
            local_verify: BTreeMap::from([("a".into(), "x".into()), ("b".into(), "y".into())]),
            ..Default::default()
        });
        let err =
            resolve_and_bind(&mut r4, &[task("a", None, Some(full.clone()), None), task("b", None, Some(full), None)])
                .unwrap_err();
        assert_eq!(err.code, "verify_policy_conflict");
    }

    #[test]
    fn task_plan_and_completion_fail_closed_when_policy_or_task_changes() {
        let full = VerifySpec::Cmd("cargo test --all".into());
        let a = task("a", None, Some(full.clone()), None);
        let b = task("b", Some("exec"), Some(full.clone()), None);
        let mut r = run();
        r.verify_policy = Some(VerifyPolicy {
            tasks: vec!["a".into(), "b".into()],
            local_verify: BTreeMap::from([("a".into(), "test -f a".into()), ("b".into(), "test -f b".into())]),
            command: Some("cargo test --all".into()),
            ..Default::default()
        });
        r.verify = Some(full);
        assert!(validate_completion(&r, &[a.clone(), b.clone()]).is_ok());
        let mut changed_task = a.clone();
        changed_task.spec.verify = Some(VerifySpec::Cmd("cargo test -p a".into()));
        assert_eq!(
            validate_completion(&r, &[changed_task.clone(), b.clone()]).unwrap_err().code,
            "verify_policy_invalid"
        );
        assert!(matches!(task_plan(&r, &changed_task).unwrap(), TaskPlan::Default));
        let mut changed_run = r.clone();
        changed_run.verify = Some(VerifySpec::Cmd("weaker".into()));
        assert_eq!(
            validate_completion(&changed_run, &[a.clone(), b.clone()]).unwrap_err().code,
            "verify_policy_invalid"
        );
        assert_eq!(task_plan(&changed_run, &a).unwrap_err().code, "verify_policy_invalid");
        let mut removed = b.clone();
        removed.kind = None;
        removed.spec.verify_mode = Some(VerifyMode::Independent);
        let mut policies = r.clone();
        policies.verify_policy.as_mut().unwrap().local_verify.remove("b");
        assert_eq!(validate_completion(&policies, &[a.clone(), removed]).unwrap_err().code, "verify_policy_invalid");
        let mut local_full = r;
        local_full.verify_policy.as_mut().unwrap().local_verify.insert("a".into(), "cargo test --all".into());
        assert_eq!(validate_completion(&local_full, &[a, b]).unwrap_err().code, "verify_policy_invalid");
    }
}
