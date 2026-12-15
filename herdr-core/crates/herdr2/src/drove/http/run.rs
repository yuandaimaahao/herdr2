use super::*;
pub(super) fn patch_run_http(
    drove: &DroveRuntime,
    headers: &BTreeMap<String, String>,
    id: &str,
    body: &Value,
    internal_admin: bool,
) -> Result<Value, ApiErr> {
    let run = drove.store.get_run(id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    let obj = body.as_object().ok_or_else(|| ApiErr::new(400, "bad_request", "body must be an object"))?;
    if !internal_admin
        && (obj.contains_key("verify")
            || obj.contains_key("goal")
            || obj.contains_key("budget")
            || obj.contains_key("maxConcurrency"))
    {
        let sec = header(headers, "x-drove-coordinator-secret", "x-co-coordinator-secret").unwrap_or("");
        if !crypto::secure_eq(sec, &drove.coordinator_secret) {
            return Err(ApiErr::new(401, "unauthorized", "missing coordinator secret"));
        }
    }
    if obj.contains_key("verify") || obj.contains_key("goal") {
        crate::drove::explore::require_editable(&run)?;
    }
    if obj.contains_key("verifyPolicy") || obj.contains_key("verifyConvergence") {
        return Err(ApiErr::new(400, "invalid_verify_policy", "verifyPolicy is fixed when the Run is created"));
    }
    let verify =
        if obj.contains_key("verify") { crate::drove::plan::field(body, "verify")? } else { run.verify.clone() };
    if let Some(policy) = run.verify_policy.as_ref()
        && obj.contains_key("verify")
    {
        let want = policy.command.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let got = verify.as_ref().map(crate::drove::verify_policy::verify_cmd).map(str::trim);
        if got != want {
            return Err(ApiErr::new(
                409,
                "verify_policy_locked",
                "verifyPolicy locks the Run verify command to the deferred full command",
            ));
        }
    }
    let goal = if obj.contains_key("goal") { crate::drove::plan::field(body, "goal")? } else { run.goal.clone() };
    if run.restricted_review()
        != (goal.as_ref().and_then(|g: &GoalPolicy| g.reviewer_access)
            == Some(crate::drove::reviewer_access::ReviewerAccess::Restricted))
    {
        return Err(ApiErr::new(409, "invalid_reviewer_access", "Choose reviewer access when creating the Run"));
    }
    crate::drove::coordinator::validate_policy(goal.as_ref(), verify.as_ref(), run.verify_policy.is_some())?;
    if obj.contains_key("goal") {
        crate::drove::store::drive::validate_graph(goal.as_ref(), &drove.store.list_tasks(id))?;
    }
    let mut budget_updated = false;
    let updated = drove
        .store
        .change_run(
            &run.id,
            |r| r.verify == run.verify && r.goal == run.goal && r.verify_policy == run.verify_policy,
            |r| {
                if let Some(name_val) = obj.get("name") {
                    if let Some(s) = name_val.as_str() {
                        let t = s.trim();
                        r.name = (!t.is_empty()).then(|| t.to_string());
                    } else if name_val.is_null() {
                        r.name = None;
                    }
                }
                if obj.contains_key("verify") {
                    r.verify = verify;
                }
                if obj.contains_key("goal") {
                    r.goal = goal;
                }
                if let Some(b) = obj.get("budget") {
                    budget_updated = true;
                    if b.is_null() {
                        r.budget = None;
                    } else if let Ok(parsed) = serde_json::from_value(b.clone()) {
                        r.budget = Some(parsed);
                    }
                }
                if let Some(mc) = obj.get("maxConcurrency").and_then(Value::as_u64)
                    && (1..=16).contains(&mc)
                {
                    r.max_concurrency = mc as u32;
                }
            },
        )
        .ok_or_else(|| ApiErr::new(409, "run_changed", "Run verification policy changed. Refresh and retry."))?;
    if budget_updated {
        drove.clear_budget_state(&run.id);
    }
    drove.wake_scheduler();
    Ok(json!(updated))
}

pub(super) async fn preflight_worktree_http(core: &Arc<Core>, body: &Value) -> Result<Value, ApiErr> {
    let cwd = body["cwd"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiErr::new(400, "bad_request", "cwd is required"))?
        .to_string();
    let raw_tasks: Vec<Value> = body["tasks"].as_array().cloned().unwrap_or_default();
    let force = body["force"].as_bool() == Some(true);
    let cfg = core.drove.config_snapshot();
    let max_concurrency = body["maxConcurrency"].as_u64().map(|v| v as u32);
    let needed = force || crate::drove::routes::tasks_need_worktree_preflight(&cfg, &[], &raw_tasks, max_concurrency);
    if !needed {
        return Ok(json!({ "ok": true, "checked": false }));
    }
    let cwd_clone = cwd.clone();
    let check = tokio::task::spawn_blocking(move || {
        crate::drove::integrate::check_drove_worktree_ready(&cwd_clone).map_err(Box::new)
    })
    .await
    .map_err(|e| ApiErr::new(500, "internal", format!("preflight join error: {e}")))?;
    match check {
        Ok(ok) => Ok(json!({
            "ok": true,
            "checked": true,
            "isExternal": ok.is_external,
            "dirtyFiles": ok.dirty_files,
            "totalDirty": ok.total_dirty,
            "dirtyWarning": ok.dirty_warning,
        })),
        Err(blocker) => {
            Err(ApiErr::new(422, "worktree_not_ready", format!("{} | 建议处理：{}", blocker.message, blocker.fix_hint)))
        }
    }
}

pub(super) async fn trash_run_http(core: &Arc<Core>, id: &str) -> Result<Value, ApiErr> {
    let drove = &core.drove;
    let run = drove.store.get_run(id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    if run.trashed_at.as_ref().is_some_and(|s| !s.is_empty()) {
        return Err(ApiErr::new(409, "invalid_state", "Run is already in trash"));
    }
    if drove
        .store
        .list_tasks(id)
        .iter()
        .any(|t| crate::drove::delivery::reserved(t) || t.exec_phase == Some(TaskPhase::Integrating))
    {
        return Err(ApiErr::new(409, "invalid_state", "Resolve or cancel pending deliveries before trashing this run"));
    }
    if drove.store.list_tasks(id).iter().any(|t| t.status == TaskStatus::Running)
        || drove.store.list_workers(Some(id)).iter().any(|w| w.state == WorkerState::Busy)
    {
        return Err(ApiErr::new(409, "invalid_state", "stop active tasks before trashing"));
    }
    crate::drove::pool::stop_run_workers(core, id).await;
    crate::drove::retention::retire_run_checkouts(core, &run);
    crate::drove::retention::flush(core, Some(id)).await;
    crate::drove::retention::cleanup_empty_run_dir(core, id);
    core.ai.evict_session_prefix(&format!("drove:run:{id}"));
    drove.cleanup_run(id);
    let prev = run.status;
    let updated = drove.store.update_run(id, |r| {
        r.status_before_trash = Some(prev);
        r.status = RunStatus::Paused;
        r.trashed_at = Some(now_iso());
    });
    Ok(json!(updated))
}

pub(super) fn restore_run_http(drove: &DroveRuntime, id: &str) -> Result<Value, ApiErr> {
    let run = drove.store.get_run(id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    if run.trashed_at.as_ref().is_none_or(String::is_empty) {
        return Err(ApiErr::new(409, "invalid_state", "Run is not in trash"));
    }
    let restore = run.status_before_trash.unwrap_or(RunStatus::Active);
    let updated = drove.store.update_run(id, |r| {
        r.status = restore;
        r.trashed_at = None;
        r.status_before_trash = None;
    });
    Ok(json!(updated))
}

pub(super) fn pause_run_http(drove: &DroveRuntime, id: &str) -> Result<Value, ApiErr> {
    let run = drove.store.get_run(id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    if run.trashed_at.is_some() || matches!(run.status, RunStatus::Done | RunStatus::Archived | RunStatus::Paused) {
        return Err(ApiErr::new(409, "invalid_state", "Run cannot be paused in its current state"));
    }
    let updated = drove.store.update_run(id, |r| {
        r.status = RunStatus::Paused;
        r.pause_reason = Some("user".into());
    });
    drove.wake_scheduler();
    Ok(json!(updated))
}

pub(super) fn resume_run_http(drove: &DroveRuntime, id: &str) -> Result<Value, ApiErr> {
    let run = drove.store.get_run(id).ok_or_else(|| ApiErr::new(404, "not_found", "Run not found"))?;
    if run.trashed_at.is_some() || run.status != RunStatus::Paused {
        return Err(ApiErr::new(409, "invalid_state", "Run is not paused"));
    }
    if run.pause_reason.as_deref() == Some("budget_exceeded") {
        let (toks, cost) = crate::drove::scheduler::compute_run_usage(&drove.store, &run);
        drove.ack_budget_pause(&run.id, toks, cost);
        for msg in drove.store.list_messages(&run.id, Some(true), true, None) {
            if msg.kind == MessageType::Budget {
                let _ = drove.store.mark_handled(&msg.id);
            }
        }
    }
    let updated = drove.store.update_run(id, |r| {
        r.status = RunStatus::Active;
        r.pause_reason = None;
    });
    drove.wake_scheduler();
    Ok(json!(updated))
}
