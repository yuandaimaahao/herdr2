//! A Main takeover retains the task and its checkout, but delegates no more turns.
//! Verification creates a fresh history entry. Only explicit integration writes the owner.
use super::*;
use crate::worktree;
use isolation::IsolationCtx;

fn invalid(message: &str) -> RpcError {
    RpcError::new("invalid_state", message, "inspect the latest dispatch with h2 pair status")
}

pub(super) fn check_caller(core: &Core, main: &str, caller: Option<&str>) -> Result<(), RpcError> {
    // As with merge, an interactive owner outside a session can select --main explicitly.
    if let Some(caller) = caller
        && crate::addr::local(caller, &core.info.id, &core.info.name)? != main
    {
        return Err(RpcError::invalid_params("only the bound main may manage this task"));
    }
    Ok(())
}

pub(super) fn checkout(b: &PairBinding) -> Result<IsolationCtx, RpcError> {
    let latest = b.history.last().ok_or_else(|| invalid("no task"))?;
    let dir = b
        .active_worktree
        .as_ref()
        .filter(|dir| Some(*dir) == latest.worktree.as_ref())
        .ok_or_else(|| invalid("no active checkout"))?;
    if provider::managed(Path::new(dir)) {
        return provider::retained(b, dir.into());
    }
    let owner = worktree::normalize_owner(Path::new(&b.cwd)).map_err(RpcError::internal)?;
    let worktree_dir = PathBuf::from(dir);
    worktree::validate_owned_worktree(&owner.repo_root, &worktree_dir).map_err(RpcError::internal)?;
    Ok(IsolationCtx {
        worktree_dir,
        repo_root: owner.repo_root,
        base_commit: b.active_worktree_base.clone().ok_or_else(|| invalid("missing task base"))?,
        target_branch: b.active_worktree_branch.clone().ok_or_else(|| invalid("missing target branch"))?,
        exec_subdir: b.active_worktree_subdir.clone().unwrap_or_default(),
        notice: String::new(),
    })
}

impl PairRuntime {
    pub(super) fn owner_binding(
        &self,
        core: &Core,
        main: Option<&str>,
        caller: Option<&str>,
    ) -> Result<(PairBinding, tokio::sync::OwnedMutexGuard<()>), RpcError> {
        self.assert_not_sub_caller(core, caller)?;
        let (addr, _) = resolve_main_target(core, main, caller, true)?;
        check_caller(core, &addr, caller)?;
        let guard = integration::lock_pair(self, &addr)?;
        let b = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .state
            .bindings
            .get(&addr)
            .cloned()
            .ok_or_else(|| RpcError::new("not_found", "no binding", "bind a worker first"))?;
        if b.active_dispatch_id.is_some() {
            return Err(invalid("a dispatch is still active"));
        }
        Ok((b, guard))
    }

    /// Persist the transition before advertising it or relinquishing a candidate ref.
    fn publish_owner(
        &self,
        core: &Core,
        prior: &PairBinding,
        expected: &str,
        apply: impl FnOnce(&mut PairBinding),
    ) -> Result<(), RpcError> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let main = &prior.main_addr;
        let b = inner
            .state
            .bindings
            .get_mut(main)
            .filter(|b| {
                let active = prior.takeover.as_ref().map(|_| expected);
                b.bound_ms == prior.bound_ms
                    && b.active_dispatch_id.as_deref() == active
                    && b.history.last().is_some_and(|r| r.id == expected)
            })
            .ok_or_else(|| invalid("task was superseded"))?;
        let old = b.clone();
        apply(b);
        b.updated_ms = now_ms();
        b.last_active_ms = b.updated_ms;
        let snapshot = b.clone();
        if let Err(e) = save_state(&self.state_path, &inner.state) {
            inner.state.bindings.insert(main.clone(), old);
            return Err(RpcError::internal(format!("cannot persist takeover: {e}")));
        }
        drop(inner);
        sync_main_labels(core, main, Some(&snapshot));
        self.notify_change(core);
        Ok(())
    }

    pub async fn takeover(&self, core: &Arc<Core>, p: PairTakeoverParams) -> Result<PairTakeoverResult, RpcError> {
        let (b, _guard) = self.owner_binding(core, p.main.as_deref(), p.caller.as_deref())?;
        let rec = b.history.last().filter(|r| r.id == p.dispatch_id).ok_or_else(|| invalid("stale dispatch ID"))?;
        if b.takeover.is_some() || !isolation::repairable_status(&rec.status) {
            return Err(invalid("takeover needs a failed, interrupted or rejected worker dispatch"));
        }
        let view = enrich_binding(core, b.clone());
        if view.sub_state.as_deref() == Some("working")
            || view.reviewer_state.as_deref() == Some("working")
            || view.pending_permission.is_some()
            || view.pending_question.is_some()
        {
            return Err(RpcError::new(
                "busy",
                "worker or reviewer still active",
                "resolve the prompt or reset the worker first",
            ));
        }
        let task_id = rec.task_id.clone().unwrap_or_else(|| rec.id.clone());
        let history = || b.history.iter().rev().take_while(|r| r.task_id.as_ref().unwrap_or(&r.id) == &task_id);
        let verify_cmd =
            history().find_map(|r| r.verify_cmd.clone().or_else(|| r.verify.as_ref().map(|v| v.cmd.clone())));
        let findings = history().find_map(|r| r.review.as_ref()).map(|r| r.findings.clone()).unwrap_or_default();
        let snapshot = b.clone();
        let (iso, recovery_ref, live) = tokio::task::spawn_blocking(move || {
            let iso = checkout(&snapshot)?;
            let dir = &iso.worktree_dir;
            if provider::managed(dir) {
                let c = provider::pin(&iso).map_err(RpcError::internal)?;
                let live = provider::diff(&iso.repo_root, &c.commit, None, None).map_err(RpcError::internal)?;
                return Ok((iso, Some(c.commit), live));
            }
            let live = worktree::live_diff(&iso.repo_root, dir, &iso.base_commit, None).map_err(RpcError::internal)?;
            let id = format!("takeover_{}", snapshot.history.last().unwrap().id);
            let recovery =
                worktree::reuse::save(&iso.repo_root, dir, &iso.base_commit, &id).map_err(RpcError::internal)?;
            if !live.files.is_empty() && recovery.is_none() {
                return Err(invalid("could not preserve the worker edits"));
            }
            Ok::<_, RpcError>((iso, recovery, live))
        })
        .await
        .map_err(|e| RpcError::internal(e.to_string()))??;
        let takeover = PairTakeover { task_id, dispatch_id: rec.id.clone(), verify_cmd, findings, recovery_ref };
        // Dispatch and steer check takeover. Keep the idle sessions bound so their
        // conversations remain visible and the next task can reuse them.
        self.publish_owner(core, &b, &rec.id, |current| {
            current.history.last_mut().unwrap().taken_over = true;
            current.takeover = Some(takeover.clone());
            current.status = PairStatus::Ready;
            current.binding_epoch = current.binding_epoch.saturating_add(1);
        })?;
        Ok(PairTakeoverResult {
            main_addr: b.main_addr,
            takeover,
            worktree: iso.worktree_dir.to_string_lossy().into_owned(),
            exec_cwd: iso.worktree_dir.join(&iso.exec_subdir).to_string_lossy().into_owned(),
            base_commit: iso.base_commit,
            files: isolation::changed_file_stats(&live.files),
            patch: live.patch,
            truncated: live.truncated,
        })
    }

    pub async fn verify_main(&self, core: &Arc<Core>, p: PairVerifyParams) -> Result<PairMainVerifyResult, RpcError> {
        let (b, guard) = self.owner_binding(core, p.main.as_deref(), p.caller.as_deref())?;
        let takeover = b
            .takeover
            .as_ref()
            .filter(|t| t.task_id == p.task_id)
            .ok_or_else(|| invalid("no matching Main takeover"))?;
        let prev = b
            .history
            .last()
            .filter(|r| isolation::repairable_status(&r.status))
            .ok_or_else(|| invalid("resolve the pending candidate before verifying again"))?;
        if p.dispatch_id.as_ref().is_some_and(|id| id != &prev.id) {
            return Err(invalid("dispatch changed, refresh before verifying"));
        }
        let cmd =
            p.verify_cmd.or_else(|| takeover.verify_cmd.clone()).filter(|s| !s.trim().is_empty()).ok_or_else(|| {
                RpcError::invalid_params("provide --verify for a task without a verification command")
            })?;
        let timeout = p
            .verify_timeout_sec
            .map(|t| if t == 0 { 0 } else { t.clamp(5, 86400) })
            .unwrap_or(b.spec.verify_timeout_sec);
        let snapshot = b.clone();
        let iso = tokio::task::spawn_blocking(move || checkout(&snapshot))
            .await
            .map_err(|e| RpcError::internal(e.to_string()))??;
        let record = PairDispatchRecord {
            id: crate::drove::crypto::rand_id("dp"),
            task_id: Some(p.task_id),
            by_main: true,
            external_repos: prev.external_repos.clone(),
            external_files: prev.external_files.clone(),
            verify_cmd: Some(cmd.clone()),
            task_title: prev.task_title.clone(),
            task: prev.task.clone(),
            worktree: b.active_worktree.clone(),
            status: "dispatching".into(),
            summary: "Main verification in progress".into(),
            created_ms: now_ms(),
            review_skipped_reason: Some("Main takeover, no reviewer approval".into()),
            ..Default::default()
        };
        let mut attempt = attempt::Attempt::begin(core, &b, guard, record.clone())?;
        let core = core.clone();
        tokio::spawn(async move {
            let result =
                meter::scope(&core, &b.main_addr, core.pair.finish_main(&core, &b, iso, record, cmd, timeout)).await;
            match &result {
                Ok(_) => attempt.complete(),
                Err(e) => attempt.finish(PairStatus::Error, &e.message),
            }
            result
        })
        .await
        .map_err(|e| RpcError::internal(e.to_string()))?
    }

    async fn finish_main(
        &self,
        core: &Core,
        b: &PairBinding,
        iso: IsolationCtx,
        mut record: PairDispatchRecord,
        cmd: String,
        timeout: u64,
    ) -> Result<PairMainVerifyResult, RpcError> {
        let mut scoped = scope::pin(&iso, &scope::Start::base(&iso), &[], false).await?;
        let candidate = scoped.candidate.as_ref();
        let verify = verify_env::run(&iso, self.state_dir().join("verify"), candidate, &cmd, timeout).await;
        let check = iso.clone();
        let pinned = candidate.cloned();
        let drift = tokio::task::spawn_blocking(move || isolation::drift(&check, pinned.as_ref()))
            .await
            .map_err(|e| RpcError::internal(e.to_string()))?;
        let (status, message) = if let Some(detail) = drift {
            ("workspace_changed", format!("The Main checkout changed during verification: {detail}. Verify again."))
        } else if !verify.changed_files.is_empty() {
            (
                "workspace_changed",
                format!(
                    "Verification modified {:?} in the temporary checkout. Changes discarded.",
                    verify.changed_files
                ),
            )
        } else if !verify.ok {
            (
                "verify_failed",
                format!(
                    "Main verification failed ({}). Fix the retained checkout and verify again.",
                    verify.reason.as_deref().unwrap_or("failed")
                ),
            )
        } else if let Some(c) = candidate {
            (
                "pending",
                format!(
                    "Main verification passed. Inspect pair diff --id {} before pair merge --id {} --candidate {}",
                    record.id, record.id, c.commit
                ),
            )
        } else {
            ("done", "Main verification passed with no remaining local changes.".into())
        };
        record.status = status.into();
        record.summary = message;
        if !record.external_repos.is_empty() {
            record
                .summary
                .push_str(&format!(" Local verification only. Check separately: {}", record.external_repos.join(", ")));
        }
        record.verify = Some(verify);
        record.files = candidate.map(isolation::candidate_file_stats).unwrap_or_default();
        record.post_ref = candidate
            .filter(|c| c.provider_repos.is_empty())
            .map(|c| scope::retain_commit(self, &b.main_addr, &record.id, &iso, c))
            .transpose()?;
        record.candidate = candidate.cloned();
        record.elapsed_ms = now_ms().saturating_sub(record.created_ms);
        let cli_usage = meter::cli_end(core, &b.main_addr).await;
        let expected = record.id.clone();
        self.publish_owner(core, b, &expected, |current| {
            let last = current.history.last_mut().unwrap();
            record.meter = last.meter.take().map(|mut m| {
                m.finish(status, cli_usage);
                m
            });
            *last = record.clone();
            current.status = PairStatus::Ready;
            current.active_dispatch_id = None;
            current.total_dispatches = current.total_dispatches.saturating_add(1);
            if let Some(t) = current.takeover.as_mut() {
                t.verify_cmd = Some(cmd);
            }
            if status == "done" {
                current.takeover = None;
                current.review_handoff_turn = None;
                current.review_round = 0;
                current.review_base_ref = None;
            }
            if matches!(status, "done" | "pending") {
                current.consecutive_failures = 0;
            } else if status == "verify_failed" {
                current.consecutive_failures = current.consecutive_failures.saturating_add(1);
            }
        })?;
        scoped.candidate.take();
        if let Some(old) = b.history.last().and_then(|r| r.candidate.as_ref()) {
            let _ = worktree::drop_candidate_ref(&iso.repo_root, old);
        }
        Ok(PairMainVerifyResult { main_addr: b.main_addr.clone(), dispatch_id: record.id.clone(), record })
    }
}
