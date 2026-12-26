//! A Main takeover retains the task and its checkout, but delegates no more turns.
//! Finish pins and integrates the checkout under the same dispatch lock.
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
    // Commit-mode takeover: the task's PERSISTED delivery mode decides (a mid-task repository
    // config flip must not change the semantics); records without a mode are legacy snapshots.
    let task_branch = latest
        .task_id
        .clone()
        .or_else(|| Some(latest.id.clone()))
        .and_then(|task_id| worktree::task_branch_name(&task_id).ok())
        .filter(|_| latest.delivery.as_deref() == Some("commits"));
    let prev_candidate = task_branch.as_ref().and_then(|branch| {
        let task_id = latest.task_id.clone().unwrap_or_else(|| latest.id.clone());
        isolation::last_delivered_tip(b, &task_id, branch)
    });
    Ok(IsolationCtx {
        worktree_dir,
        repo_root: owner.repo_root,
        base_commit: b.active_worktree_base.clone().ok_or_else(|| invalid("missing task base"))?,
        target_branch: b.active_worktree_branch.clone().ok_or_else(|| invalid("missing target branch"))?,
        exec_subdir: b.active_worktree_subdir.clone().unwrap_or_default(),
        notice: String::new(),
        task_branch,
        prev_candidate,
        multi_repo_manifest: None,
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
        self.note_turn_pair_activity(core, &b.main_addr);
        let rec = b
            .history
            .last()
            .filter(|r| p.dispatch_id.as_ref().is_none_or(|id| id == &r.id))
            .ok_or_else(|| invalid("stale dispatch ID"))?;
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
                let reference = provider::checkpoint(&iso).map_err(RpcError::internal)?;
                let live = provider::diff(&iso.repo_root, &reference, None, None).map_err(RpcError::internal)?;
                return Ok((iso, Some(reference), live));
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
        // Commit-mode takeover: adopt the task branch at the current HEAD (keeping any
        // uncommitted edits in place) so Main works and COMMITS on it before `pair finish`;
        // Core never commits on Main's behalf.
        if let Some(branch) = iso.task_branch.clone() {
            let task_id = rec.task_id.clone().unwrap_or_else(|| rec.id.clone());
            let dir = iso.worktree_dir.clone();
            tokio::task::spawn_blocking(move || worktree::adopt_task_branch(&dir, &task_id))
                .await
                .map_err(|e| RpcError::internal(e.to_string()))?
                .map_err(|e| {
                    RpcError::new(
                        "cannot_isolate",
                        format!("cannot adopt task branch {branch}: {e}"),
                        "inspect the isolated worktree before taking over",
                    )
                })?;
        }
        let takeover =
            PairTakeover { task_id: task_id.clone(), dispatch_id: rec.id.clone(), verify_cmd, findings, recovery_ref };
        // Dispatch and steer check takeover. Keep the idle sessions bound so their
        // conversations remain visible and the next task can reuse them.
        self.publish_owner(core, &b, &rec.id, |current| {
            current.history.last_mut().unwrap().taken_over = true;
            current.takeover = Some(takeover.clone());
            current.status = PairStatus::Ready;
            current.binding_epoch = current.binding_epoch.saturating_add(1);
            // Observable progress mark: after takeover the effective requirements and next
            // actions are retrievable from `result --section task` / `status --compact`.
            if let Some(tr) = current.tasks.get_mut(&task_id) {
                tr.push_progress("takeover", Some(rec.id.clone()), crate::pair::now_ms());
            }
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

    pub async fn finish_takeover(&self, core: &Arc<Core>, p: PairFinishParams) -> Result<PairMergeResult, RpcError> {
        let (b, guard) = self.owner_binding(core, p.main.as_deref(), p.caller.as_deref())?;
        self.note_turn_pair_activity(core, &b.main_addr);
        let takeover = b
            .takeover
            .as_ref()
            .filter(|t| p.task_id.as_ref().is_none_or(|id| id == &t.task_id))
            .ok_or_else(|| invalid("no matching Main takeover"))?;
        let prev = b
            .history
            .last()
            .filter(|r| isolation::repairable_status(&r.status))
            .ok_or_else(|| invalid("resolve the pending candidate before finishing again"))?;
        if p.dispatch_id.as_ref().is_some_and(|id| id != &prev.id)
            || prev.task_id.as_ref().unwrap_or(&prev.id) != &takeover.task_id
        {
            return Err(invalid("dispatch changed, refresh before finishing"));
        }
        let snapshot = b.clone();
        let iso = tokio::task::spawn_blocking(move || checkout(&snapshot))
            .await
            .map_err(|e| RpcError::internal(e.to_string()))??;
        let verification =
            prev.verification.clone().or_else(|| b.tasks.get(&takeover.task_id).and_then(|t| t.verification.clone()));
        let record = PairDispatchRecord {
            delivery: prev.delivery.clone(),
            verify_cmd: prev.verify_cmd.clone(),
            verification,
            id: crate::crypto::rand_id("dp"),
            task_id: Some(takeover.task_id.clone()),
            by_main: true,
            external_repos: prev.external_repos.clone(),
            external_files: prev.external_files.clone(),
            task_title: prev.task_title.clone(),
            task: prev.task.clone(),
            worktree: b.active_worktree.clone(),
            status: "dispatching".into(),
            summary: "Preparing Main candidate".into(),
            created_ms: now_ms(),
            review_skipped_reason: Some("Main takeover".into()),
            ..Default::default()
        };
        let mut attempt = attempt::Attempt::begin(core, &b, guard, record.clone(), None)?;
        let core = core.clone();
        tokio::spawn(async move {
            let result = meter::scope(&core, &b.main_addr, core.pair.finish_main(&core, &b, iso, record)).await;
            match &result {
                Ok(_) => attempt.complete(),
                Err(e) if e.kind == "verification_required" => attempt.finish(PairStatus::Ready, &e.message),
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
    ) -> Result<PairMergeResult, RpcError> {
        // Strict pin: Main must have COMMITTED its takeover work on the task branch (Core
        // never stages or commits for Main); a dirty worktree fails with an actionable error.
        let mut scoped = scope::pin(&iso, &scope::Start::base(&iso), &[], false, false).await?;
        let candidate = scoped.candidate.as_ref();
        let drift = if candidate.is_none() || provider::managed(&iso.worktree_dir) {
            isolation::check_drift(Some(&iso), candidate).await
        } else {
            None
        };
        let status = if drift.is_some() {
            "workspace_changed"
        } else if candidate.is_some() {
            "dispatching"
        } else {
            "done"
        };
        record.status = status.into();
        record.summary = drift.clone().unwrap_or_else(|| {
            if candidate.is_some() { "Integrating Main changes.".into() } else { "No remaining local changes.".into() }
        });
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
                m.finish(if status == "dispatching" { "finishing" } else { status }, cli_usage);
                m
            });
            *last = record.clone();
            if status == "dispatching" {
                return;
            }
            current.status = PairStatus::Ready;
            current.active_dispatch_id = None;
            current.total_dispatches = current.total_dispatches.saturating_add(1);
            if status == "done" {
                current.takeover = None;
                current.review_handoff_turn = None;
                current.review_round = 0;
                current.review_base_ref = None;
                current.consecutive_failures = 0;
            }
        })?;
        scoped.candidate.take();
        if let Some(old) = b.history.last().and_then(|r| r.candidate.as_ref()) {
            let _ = worktree::drop_candidate_ref(&iso.repo_root, old);
        }
        if status != "dispatching" {
            return Ok(PairMergeResult {
                main_addr: b.main_addr.clone(),
                dispatch_id: record.id,
                external_repos: record.external_repos,
                merged: false,
                status: if drift.is_some() { "rejected_stale" } else { "done" }.into(),
                landed_commit: None,
                target_branch: iso.target_branch,
                reason: drift,
                files: vec![],
                preflight: None,
                partial: false,
                repos: Vec::new(),
                hint: None,
                auto_context_action: None,
            });
        }
        let expected_commit = record.candidate.as_ref().map(|c| c.commit.clone());
        let result = self.integrate_locked(core, b.main_addr.clone(), b.cwd.clone(), record, expected_commit).await?;
        if !result.merged {
            self.publish_owner(core, b, &expected, |current| {
                let last = current.history.last_mut().unwrap();
                last.status =
                    if result.status == "rejected_stale" { "workspace_changed" } else { "manual_required" }.into();
                if let Some(m) = &mut last.meter {
                    m.delivery = Some(last.status.clone());
                }
                last.elapsed_ms = now_ms().saturating_sub(last.created_ms);
                last.summary = result.reason.clone().unwrap_or_else(|| result.status.clone());
                current.active_dispatch_id = None;
                current.status = PairStatus::Ready;
                current.total_dispatches = current.total_dispatches.saturating_add(1);
            })?;
        }
        if result.merged || result.partial {
            self.note_pair_integration(core, &b.main_addr);
        }
        Ok(result)
    }
}
