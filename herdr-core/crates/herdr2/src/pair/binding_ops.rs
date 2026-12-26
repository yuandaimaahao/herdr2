//! Pair unbind, reset and query operations.
use super::*;

fn sub_is_actively_blocked_or_busy(core: &Core, b: &PairBinding) -> bool {
    let Some(sub_addr) = b.sub_addr.as_deref() else {
        return false;
    };
    let Some(tk) = parse_sub_target(sub_addr) else {
        return false;
    };
    let st = core.lock();
    match tk {
        TargetKey::Agent(id) => {
            st.reg.agents.get(&id).is_some_and(|a| {
                a.is_live() && a.status.as_ref().is_some_and(|s| s.state != "idle" && s.state != "done")
            })
        }
        TargetKey::Terminal(id) => {
            st.pty_reg.terminals.get(&id).is_some_and(|t| {
                t.is_live() && t.status.as_ref().is_some_and(|s| s.state != "idle" && s.state != "done")
            })
        }
    }
}

fn check_unbind_guard(core: &Core, b: &PairBinding) -> Result<(), RpcError> {
    if b.active_dispatch_id.is_some() {
        return Err(RpcError::new(
            "busy",
            "a dispatch is still active on this binding",
            "wait for it to finish, or pass `--force` to interrupt and unbind",
        ));
    }
    if b.takeover.is_some() {
        return Err(RpcError::new(
            "invalid_state",
            "main takeover is still active on this binding",
            "finish with `h2 pair finish` or `h2 pair rollback`, or pass `--force` to discard",
        ));
    }
    if let Some(dir) = b.active_worktree.as_deref()
        && isolation::needs_resolution(b, dir)
        && let Some(rec) = b.history.iter().rev().find(|r| r.worktree.as_deref() == Some(dir))
    {
        // A previously blocked dispatch whose worker was manually approved/resolved back to idle
        // may still be unbound cleanly when the live worktree check below proves zero edits exist.
        if rec.status == "blocked" && !sub_is_actively_blocked_or_busy(core, b) {
            return Ok(());
        }
        return Err(RpcError::new(
            "invalid_state",
            format!("dispatch {} ({}) has unresolved work in the isolated worktree", rec.id, rec.status),
            "run `h2 pair merge`, `h2 pair rollback`, `h2 pair unbind --keep-sub`, or pass `--force` to discard",
        ));
    }
    Ok(())
}

/// Checks live files in a non-Provider Git checkout so even a concluded (`done`/`merged`/no-history)
/// binding refuses non-force unbind if unexpected uncommitted or uncovered edits exist on disk.
fn check_live_checkout_clean_for_unbind(b: &PairBinding) -> Result<(), RpcError> {
    let Some(active) = b.active_worktree.as_deref() else {
        return Ok(());
    };
    let dir = Path::new(active);
    if !dir.is_dir() || provider::managed(dir) || crate::worktree::retention::is_empty_non_symlink_dir(dir) {
        return Ok(());
    }
    if b.multi_repo_manifest.is_some()
        || crate::worktree::multi_repo::task::task_checkout_manifest_path(dir).symlink_metadata().is_ok()
    {
        let checked = crate::worktree::multi_repo::task::validate_multi_repo_task_checkout(dir).and_then(|manifest| {
            for entry in &manifest.repos {
                if let Some(reason) = crate::worktree::clean_worktree_reason(&entry.worktree_path) {
                    return Err(format!("repository {} is not clean: {reason}", entry.logical_name));
                }
            }
            Ok(())
        });
        return checked.map_err(|e| {
            RpcError::new(
                "invalid_state",
                format!("multi-repository checkout {active} cannot be cleanly retired: {e}"),
                "resolve the multi-repository task branches or pass --force to retire it for quarantine inspection",
            )
        });
    }
    let latest = b.history.iter().rev().find(|r| r.worktree.as_deref() == Some(active));
    // Rolling back the owner's landing leaves the worker checkout at its pinned tree.
    // Only recognize that exact automatic landing. inspect_uncovered still checks live drift.
    let landed_candidate = latest.and_then(|r| {
        let landed = r.landed.as_ref().filter(|l| !l.manual)?;
        let candidate = r.candidate.as_ref()?;
        (r.status == "merged" || (r.status == "rolled_back" && landed.landed_commit == candidate.commit))
            .then_some(candidate)
    });
    let Some(base) = crate::worktree::reuse::read_active_base(dir)
        .or_else(|| b.active_worktree_base.clone())
        .or_else(|| crate::worktree::git_head_of(dir).ok())
    else {
        return Ok(());
    };
    match crate::worktree::reuse::inspect_uncovered(dir, &base, landed_candidate) {
        Ok((_, _, uncovered, has_coverable)) if !uncovered.is_empty() || has_coverable => Err(RpcError::new(
            "invalid_state",
            format!(
                "isolated worktree {active} has uncommitted or unmerged local edits ({} uncovered path(s))",
                uncovered.len()
            ),
            "inspect or commit them, run `h2 pair unbind --keep-sub`, or pass `--force` to discard",
        )),
        Ok(_) => Ok(()),
        Err(e) => Err(RpcError::new(
            "invalid_state",
            format!("cannot verify isolated worktree {active} is clean before unbinding: {e}"),
            "inspect the worktree manually, run `h2 pair unbind --keep-sub`, or pass `--force` to discard",
        )),
    }
}

impl PairRuntime {
    pub async fn unbind(&self, core: &Arc<Core>, p: PairUnbindParams) -> Result<PairUnbindResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        if p.kill_sub && !p.force {
            let snapshot = {
                let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner.state.bindings.get(&main_addr).cloned()
            };
            if let Some(b) = snapshot {
                check_unbind_guard(core, &b)?;
            }
        }
        let _lifecycle_guard = if p.kill_sub && p.force {
            self.interrupt_and_lock_main(core, &main_addr).await
        } else {
            self.dispatch_lock_for(&main_addr).try_lock_owned().map_err(|_| {
                RpcError::new(
                    "busy",
                    "the paired worker is in use",
                    if p.kill_sub {
                        "wait for the current operation to finish, or pass `--force` to interrupt and unbind"
                    } else {
                        "wait for the current operation before unbinding with --keep-sub"
                    },
                )
            })?
        };
        if p.kill_sub && !p.force {
            let snapshot = {
                let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner.state.bindings.get(&main_addr).cloned()
            };
            if let Some(b) = snapshot {
                check_unbind_guard(core, &b)?;
                tokio::task::spawn_blocking(move || check_live_checkout_clean_for_unbind(&b))
                    .await
                    .map_err(|e| RpcError::internal(format!("unbind check failed: {e}")))??;
            }
        }
        let removed = self.remove_binding(core, &main_addr, !p.kill_sub, p.force)?;
        self.cancel_mid_turn_bind_notice(core, &main_addr);
        let kept = removed.as_ref().filter(|_| !p.kill_sub);
        let kept_sub = kept.and_then(|b| b.sub_addr.clone());
        let retained_worktree = kept.and_then(|b| b.active_worktree.clone());
        self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).remove(&main_addr);
        self.reset_guard_state(&main_addr);
        self.stage_clear(&main_addr);

        // Clear main's `pair.*` labels immediately BEFORE terminating sub-agent processes so
        // UI subscribers never see a dead sub-agent with lingering `pair.agent` (`pair-pending` flash).
        sync_main_labels(core, &main_addr, None);
        let mut killed_sub = None;
        if p.kill_sub || removed.is_some() {
            let bound = removed
                .as_ref()
                .and_then(|b| if p.kill_sub { b.sub_addr.as_deref() } else { b.reviewer_addr.as_deref() });
            let targets = collect_live_pair_sub_targets(&core.lock(), &main_addr, bound);
            if !targets.is_empty() {
                terminate_sub_targets(core, &targets, true).await;
                if p.kill_sub {
                    killed_sub = Some(targets[0].address())
                }
            }
        }
        if let Some(ref old) = removed
            && p.kill_sub
        {
            delete_binding_patch_files(old);
            spawn_delete_all_pair_refs(core.pair.clone(), old.cwd.clone(), main_addr.clone());
            self.finish_retirement(core, &main_addr).await;
        }
        if removed.is_some() || killed_sub.is_some() {
            self.notify_change(core);
        }
        Ok(PairUnbindResult { main_addr, unbound: removed.is_some(), kept_sub, retained_worktree, killed_sub })
    }

    pub fn get(&self, core: &Core, p: PairGetParams) -> Result<PairGetResult, RpcError> {
        let (main_addr, main_cwd) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let (binding, suggested_default) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            (inner.state.bindings.get(&main_addr).cloned(), resolve_default_sub(&inner.config, &main_cwd))
        };
        let bound = binding.is_some();
        let manual_cli_main = eligibility::is_manual_main(core, &main_addr);
        Ok(PairGetResult {
            main_addr,
            manual_cli_main,
            bound,
            binding: binding.map(|b| enrich_binding(core, b)),
            suggested_default,
        })
    }

    pub fn list(&self, core: &Core) -> PairListResult {
        let (bindings, config) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let list: Vec<PairBinding> = inner.state.bindings.values().cloned().collect();
            (list, inner.config.clone())
        };
        PairListResult { bindings: bindings.into_iter().map(|b| enrich_binding(core, b)).collect(), config }
    }

    pub async fn reset(&self, core: &Arc<Core>, p: PairResetParams) -> Result<PairResetResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let _lifecycle_guard = self.interrupt_and_lock_main(core, &main_addr).await;
        let (old_sub, old_reviewer, updated) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get_mut(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            attempt::recover_interrupted(b, "dispatch interrupted by reset");
            let old = b.sub_addr.take();
            let old_rev = b.reviewer_addr.take();
            b.context_synced = false;
            b.last_synced_main_turn = 0;
            b.total_usage.context_used = 0;
            b.pending_rollback_notices.clear();
            b.last_slice_snapshot = None;
            resume::clear_sub_resume(&core.paths.state, b);
            b.status = PairStatus::Ready;
            b.active_dispatch_id = None;
            b.last_error = None;
            b.updated_ms = now_ms();
            let snapshot = b.clone();
            self.persist_state_locked(&inner.state);
            (old, old_rev, snapshot)
        };
        self.pre_inv_dedup.lock().unwrap_or_else(|p| p.into_inner()).remove(&main_addr);
        self.reset_guard_state(&main_addr);
        self.stage_clear(&main_addr);
        self.cancel_mid_turn_bind_notice(core, &main_addr);

        let mut killed_sub = None;
        if let Some(sub_addr) = old_sub
            && let Some(tk) = parse_sub_target(&sub_addr)
        {
            let was_alive = {
                let st = core.lock();
                match tk {
                    TargetKey::Agent(id) => st.reg.agents.get(&id).is_some_and(|a| a.is_live()),
                    TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()),
                }
            };
            terminate_sub_targets(core, &[tk], true).await;
            if was_alive {
                killed_sub = Some(sub_addr);
            }
        }
        let mut killed_reviewer = None;
        if let Some(rev_addr) = old_reviewer
            && let Some(tk) = parse_sub_target(&rev_addr)
        {
            let was_alive = {
                let st = core.lock();
                match tk {
                    TargetKey::Agent(id) => st.reg.agents.get(&id).is_some_and(|a| a.is_live()),
                    TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()),
                }
            };
            terminate_sub_targets(core, &[tk], true).await;
            if was_alive {
                killed_reviewer = Some(rev_addr);
            }
        }
        sync_main_labels(core, &main_addr, Some(&updated));
        self.notify_change(core);
        Ok(PairResetResult { main_addr, killed_sub, killed_reviewer, status: "ready".into() })
    }
}
