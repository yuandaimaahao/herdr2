//! Inspecting and rolling back dispatches.
use super::*;

impl PairRuntime {
    pub async fn diff(&self, core: &Arc<Core>, p: PairDiffParams) -> Result<PairDiffResult, RpcError> {
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        if p.attempt && (p.live || p.external_repo.is_some()) {
            return Err(RpcError::invalid_params("attempt diff requires a frozen local candidate"));
        }
        if p.live && p.external_repo.is_some() {
            return Err(RpcError::invalid_params("external patches have no live view"));
        }
        if p.live {
            return self.diff_live(main_addr, p).await;
        }
        let (cwd, rec, previous_multi) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            let found = if let Some(id) = p.dispatch_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                b.history.iter().rev().find(|r| r.id == id).cloned()
            } else if p.external_repo.is_some() || p.attempt {
                // Never return a previous task's attachment for a new dispatch.
                b.history.last().cloned()
            } else {
                b.history
                    .iter()
                    .rev()
                    .find(|r| {
                        r.candidate.is_some() || (r.pre_ref.is_some() && r.post_ref.is_some()) || r.patch_file.is_some()
                    })
                    .cloned()
            };
            let rec = found
                .ok_or_else(|| RpcError::new("not_found", "no dispatch checkpoint diff found for this pair", ""))?;
            let previous_multi = p
                .attempt
                .then(|| {
                    let idx = b.history.iter().position(|r| r.id == rec.id)?;
                    let current = &b.history[idx];
                    if current.candidate.as_ref().is_none_or(|candidate| candidate.multi_repo.is_none()) {
                        return None;
                    }
                    let task_id = current.task_id.clone().unwrap_or_else(|| current.id.clone());
                    b.history[..idx]
                        .iter()
                        .rev()
                        .find(|r| {
                            r.task_id.clone().unwrap_or_else(|| r.id.clone()) == task_id
                                && r.candidate.as_ref().is_some_and(|candidate| candidate.multi_repo.is_some())
                        })
                        .and_then(|r| r.candidate.clone())
                })
                .flatten();
            (b.cwd.clone(), rec, previous_multi)
        };
        if let Some(repo) = p.external_repo.as_deref() {
            return evidence::diff(main_addr, rec, Some(repo), p.path.as_deref());
        }
        if let Some(c) = rec.candidate.as_ref().filter(|c| !c.provider_repos.is_empty()) {
            let from = if p.attempt {
                Some(rec.attempt_base.clone().ok_or_else(|| RpcError::invalid_params("no recorded rework baseline"))?)
            } else {
                None
            };
            let pre_ref = from.clone().unwrap_or_else(|| c.base_commit.clone());
            let post_ref = c.commit.clone();
            let id = post_ref.clone();
            let d = tokio::task::spawn_blocking(move || {
                provider::diff(Path::new(&cwd), &id, from.as_deref(), p.path.as_deref())
            })
            .await
            .map_err(|e| RpcError::internal(e.to_string()))?
            .map_err(RpcError::internal)?;
            return Ok(PairDiffResult {
                attempt: p.attempt,
                dispatch_id: rec.id,
                main_addr,
                pre_ref,
                post_ref,
                files: {
                    let mut stats = isolation::changed_file_stats(&d.files);
                    isolation::fill_diff_stats(&mut stats, &d.patch);
                    stats
                },
                patch: d.patch,
                truncated: d.truncated,
                live: false,
                worktree: None,
            });
        }
        let mut rec = rec;
        let mut attempt_previous_multi: Option<crate::worktree::Candidate> = None;
        if p.attempt {
            if let Some(candidate) = rec.candidate.as_ref().filter(|candidate| candidate.multi_repo.is_some()) {
                let before =
                    rec.attempt_base.as_ref().ok_or_else(|| RpcError::invalid_params("no recorded rework baseline"))?;
                if before != &candidate.base_commit {
                    let previous = previous_multi.ok_or_else(|| {
                        RpcError::new(
                            "unavailable",
                            "previous aggregate candidate is no longer retained for this attempt diff",
                            "run `h2 pair diff --id ID` for the full aggregate diff",
                        )
                    })?;
                    rec.files = isolation::changed_file_stats(
                        &crate::worktree::multi_repo::candidate::multi_repo_changed_files_between(
                            Some(&previous),
                            candidate,
                        )
                        .map_err(RpcError::internal)?,
                    );
                    attempt_previous_multi = Some(previous);
                }
            } else {
                let before =
                    rec.attempt_base.as_ref().ok_or_else(|| RpcError::invalid_params("no recorded rework baseline"))?;
                let c = rec.candidate.as_mut().ok_or_else(|| RpcError::invalid_params("no pinned candidate"))?;
                c.base_commit = before.clone();
                c.validate().map_err(RpcError::internal)?;
                rec.files = isolation::changed_file_stats(
                    &crate::worktree::changed_files_between(Path::new(&cwd), before, &c.commit)
                        .map_err(RpcError::internal)?,
                );
            }
        }
        let path_filter = p.path.clone();
        // Approval must show the exact object Git will land, even if the display patch
        // was truncated, removed or edited after verification.
        if let Some(candidate) = &rec.candidate {
            let raw = if candidate.multi_repo.is_some() {
                crate::worktree::multi_repo::candidate::multi_repo_candidate_patch(
                    candidate,
                    attempt_previous_multi.as_ref(),
                    None,
                )
                .map_err(RpcError::internal)?
            } else {
                crate::worktree::diff_patch(Path::new(&cwd), candidate, &[]).map_err(RpcError::internal)?
            };
            let (files, filtered) = if let Some(filter) =
                path_filter.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                let files = rec.files.into_iter().filter(|f| verify::path_matches_filter(&f.path, filter)).collect();
                (files, filter_patch_for_path(&raw, filter))
            } else {
                (rec.files, raw)
            };
            let (patch, truncated) =
                patch_file::truncate_patch_bytes_safely(filtered.as_bytes(), patch_file::MAX_SAVED_PATCH_BYTES);
            let pre_ref = if p.attempt {
                rec.attempt_base.clone().unwrap_or_else(|| candidate.base_commit.clone())
            } else {
                candidate.base_commit.clone()
            };
            return Ok(PairDiffResult {
                attempt: p.attempt,
                dispatch_id: rec.id,
                main_addr,
                pre_ref,
                post_ref: candidate.commit.clone(),
                files,
                patch,
                truncated,
                live: false,
                worktree: None,
            });
        }
        if !rec.external_patches.is_empty() {
            return evidence::diff(main_addr, rec, None, path_filter.as_deref());
        }
        if let Some(ref pf) = rec.patch_file
            && let Some((saved_patch, patch_truncated)) = patch_file::read_patch_file_bounded_with_status(Path::new(pf))
        {
            let all_files = patch_file::parse_unified_diff_stats(&saved_patch);
            let (files, patch) = if let Some(filter) = path_filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let filtered_files: Vec<CheckpointFileStat> =
                    all_files.into_iter().filter(|f| verify::path_matches_filter(&f.path, filter)).collect();
                let filtered_patch = filter_patch_for_path(&saved_patch, filter);
                (filtered_files, filtered_patch)
            } else {
                (all_files, saved_patch)
            };
            return Ok(PairDiffResult {
                attempt: p.attempt,
                dispatch_id: rec.id,
                main_addr,
                pre_ref: rec.pre_ref.unwrap_or_else(|| "patch-file:pre".into()),
                post_ref: rec.post_ref.unwrap_or_else(|| pf.clone()),
                files,
                patch,
                truncated: patch_truncated || rec.patch_truncated,
                live: false,
                worktree: None,
            });
        }
        let (Some(pre_ref), Some(post_ref)) = (rec.pre_ref.clone(), rec.post_ref.clone()) else {
            return Err(RpcError::new(
                "unavailable",
                format!(
                    "dispatch {} does not have checkpoint refs (non-git workspace or checkpoints disabled)",
                    rec.id
                ),
                "",
            ));
        };
        let diff = tokio::task::spawn_blocking(move || -> Result<checkpoint::CheckpointDiff, String> {
            let repo = checkpoint::probe_repo(Path::new(&cwd))
                .ok_or_else(|| format!("workspace {cwd} is not a Git repository"))?;
            checkpoint::diff_checkpoints(&repo, 0, 1, &pre_ref, &post_ref)
        })
        .await
        .map_err(|e| RpcError::internal(format!("diff task failed: {e}")))?
        .map_err(|e| RpcError::internal(format!("diff failed: {e}")))?;

        let (files, patch, truncated) =
            if let Some(filter) = path_filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let filtered_files: Vec<CheckpointFileStat> =
                    diff.files.into_iter().filter(|f| verify::path_matches_filter(&f.path, filter)).collect();
                let filtered_patch = filter_patch_for_path(&diff.patch, filter);
                (filtered_files, filtered_patch, diff.truncated)
            } else {
                (diff.files, diff.patch, diff.truncated)
            };

        Ok(PairDiffResult {
            attempt: p.attempt,
            dispatch_id: rec.id,
            main_addr,
            pre_ref: diff.from_ref,
            post_ref: diff.to_ref,
            files,
            patch,
            truncated,
            live: false,
            worktree: None,
        })
    }

    pub(super) fn live_view(&self, main: &str) -> Option<crate::worktree::visibility::View> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.state.bindings.get(main).and_then(isolation::pair_view)
    }

    async fn diff_live(&self, main_addr: String, p: PairDiffParams) -> Result<PairDiffResult, RpcError> {
        let view = self.live_view(&main_addr).ok_or_else(|| {
            RpcError::new("not_found", "no active isolated worktree for this pair", "dispatch a task first")
        })?;
        if p.dispatch_id.as_deref().map(str::trim).is_some_and(|id| !id.is_empty() && id != view.id) {
            return Err(RpcError::new("not_found", "not the active dispatch", "drop --live to inspect a pinned diff"));
        }
        let dir = view.worktree.clone();
        let base = view.base.clone();
        let live = tokio::task::spawn_blocking(move || {
            if provider::managed(Path::new(&dir)) {
                let root = Path::new(&view.owner);
                return provider::live(root, Path::new(&dir), &base, p.path.as_deref());
            }
            crate::worktree::live_diff(Path::new(&view.owner), Path::new(&dir), &base, p.path.as_deref())
        })
        .await
        .map_err(|e| RpcError::internal(format!("live diff task failed: {e}")))?
        .map_err(RpcError::internal)?;
        if !self.live_view(&main_addr).is_some_and(|v| v.id == view.id && v.worktree == view.worktree) {
            return Err(RpcError::new("unavailable", "dispatch changed during inspection", "retry the live diff"));
        }
        Ok(PairDiffResult {
            attempt: p.attempt,
            dispatch_id: view.id,
            main_addr,
            pre_ref: view.base,
            post_ref: "live".into(),
            files: {
                let mut stats = isolation::changed_file_stats(&live.files);
                isolation::fill_diff_stats(&mut stats, &live.patch);
                stats
            },
            patch: live.patch,
            truncated: live.truncated,
            live: true,
            worktree: Some(view.worktree),
        })
    }

    pub async fn rollback(&self, core: &Arc<Core>, p: PairRollbackParams) -> Result<PairRollbackResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let dry_run = p.dry_run;
        if !dry_run {
            self.note_turn_pair_activity(core, &main_addr);
        }
        // Enforce caller ownership unconditionally on rollback (not only during takeover, #8).
        takeover::check_caller(core, &main_addr, p.caller.as_deref())?;
        let lock = self.dispatch_lock_for(&main_addr);
        let _guard = lock.try_lock_owned().map_err(|_| {
            RpcError::new(
                "busy",
                format!("pair sub-agent for {main_addr} is currently dispatching"),
                "wait for it to finish or reset before rolling back",
            )
        })?;

        // v2 isolated dispatches roll back through the shared worktree API (discard unmerged /
        // revert landed); the legacy owner-checkpoint path below never runs for them.
        let v2_case: Option<(String, PairDispatchRecord)> = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(b) = inner.state.bindings.get(&main_addr) else {
                return Err(RpcError::new(
                    "not_found",
                    format!("{main_addr} has no paired sub-agent"),
                    "run `h2 pair bind` first",
                ));
            };
            if b.takeover.is_some() && !p.dry_run && p.dispatch_id.as_ref() != b.history.last().map(|r| &r.id) {
                return Err(RpcError::invalid_params("specify the latest Main dispatch with --id"));
            }
            let rec_v2 = if let Some(id) = p.dispatch_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                b.history.iter().rev().find(|r| r.id == id)
            } else {
                b.history.last()
            };
            if let Some(r) = rec_v2.filter(|r| r.worktree.is_some()) {
                if r.status == "rolled_back" {
                    return Ok(PairRollbackResult {
                        expected_tree: None,
                        dispatch_id: r.id.clone(),
                        main_addr: main_addr.clone(),
                        restored_ref: String::new(),
                        restored_files: false,
                        surgical: true,
                        status: "rolled_back".into(),
                        mode: "already_rolled_back".into(),
                        affected_files: vec![],
                        conflicts: vec![],
                        warnings: vec![],
                    });
                }
                if r.landed.is_none()
                    && (b.active_worktree != r.worktree || b.history.last().is_none_or(|last| last.id != r.id))
                {
                    return Err(RpcError::invalid_params("no active worktree for this dispatch"));
                }
                Some((b.cwd.clone(), r.clone()))
            } else {
                None
            }
        };
        if let Some((cwd, rec)) = v2_case {
            let external = rec.external_repos.join(", ");
            let mut result = self.rollback_v2(core, &main_addr, p, cwd, rec).await?;
            if !dry_run {
                self.note_pair_integration(core, &main_addr);
            }
            if !external.is_empty() {
                result
                    .warnings
                    .push(format!("Local checkout only. Check external repositories separately: {external}"));
            }
            return Ok(result);
        }

        if p.expected_tree.is_some() {
            return Err(RpcError::invalid_params("expected-tree requires an active isolated checkout"));
        }
        let (
            cwd,
            dispatch_id,
            task_title,
            touched_paths,
            pre_ref,
            post_ref,
            patch_file,
            patch_truncated,
            patch_hash,
            external_files,
            external_repos,
        ) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(&main_addr).ok_or_else(|| {
                RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
            })?;
            let rec = if let Some(id) = p.dispatch_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                b.history.iter().rev().find(|r| r.id == id)
            } else {
                b.history.iter().rev().find(|r| {
                    r.pre_ref.is_some()
                        || r.candidate.is_some()
                        || !r.external_files.is_empty()
                        || !r.external_repos.is_empty()
                })
            }
            .ok_or_else(|| RpcError::new("not_found", "no rollback checkpoint available for this pair", ""))?;
            // External-only dispatches (nothing in the main workspace repo) can never be rolled
            // back, not even with --force: there is no main-repo snapshot to restore.
            let has_external = !rec.external_files.is_empty() || !rec.external_repos.is_empty();
            if has_external && rec.files.is_empty() {
                let patch_hint = rec
                    .patch_file
                    .as_deref()
                    .map(|pf| format!("revert directly in the touched repos (patch: `{pf}`)"))
                    .unwrap_or_else(|| "revert changes directly in the touched repositories".into());
                return Err(RpcError::new(
                    "unavailable",
                    format!(
                        "dispatch {} modified external/remote repositories outside the main workspace Git repo; `h2 pair rollback` only rolls back the main workspace repository",
                        rec.id
                    ),
                    patch_hint,
                ));
            }
            let pre_ref = rec.pre_ref.clone().ok_or_else(|| {
                RpcError::new("unavailable", format!("dispatch {} has no pre-dispatch checkpoint", rec.id), "")
            })?;
            let paths: Vec<String> = rec.files.iter().map(|f| f.path.clone()).collect();
            (
                b.cwd.clone(),
                rec.id.clone(),
                rec.task_title.clone(),
                paths,
                pre_ref,
                rec.post_ref.clone(),
                rec.patch_file.clone(),
                rec.patch_truncated,
                rec.patch_hash.clone(),
                rec.external_files.clone(),
                rec.external_repos.clone(),
            )
        };

        let outcome = {
            let req = rollback::RollbackRequest {
                cwd,
                dispatch_id: dispatch_id.clone(),
                pre_ref: pre_ref.clone(),
                post_ref,
                patch_file,
                patch_truncated,
                patch_hash,
                external_files,
                external_repos,
                force: p.force,
                dry_run: p.dry_run,
            };
            tokio::task::spawn_blocking(move || rollback::execute(&req))
                .await
                .map_err(|e| RpcError::internal(format!("rollback task failed: {e}")))?
                .map_err(|r| RpcError::new(r.kind, r.message, r.hint))?
        };

        // Dry runs preview only: no workspace mutation, no record/binding state change.
        if p.dry_run {
            return Ok(PairRollbackResult {
                expected_tree: None,
                dispatch_id,
                main_addr,
                restored_ref: pre_ref,
                restored_files: false,
                surgical: outcome.surgical,
                status: "dry_run".into(),
                mode: outcome.mode.into(),
                affected_files: outcome.affected_files,
                conflicts: outcome.conflicts,
                warnings: outcome.warnings,
            });
        }

        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(b) = inner.state.bindings.get_mut(&main_addr) {
                if let Some(rec) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                    rec.status = "rolled_back".into();
                }
                b.consecutive_failures = 0;
                // A rollback voids the active review cycle: handoff blocks lift, and a rollback
                // all the way to the review base ref discards the whole cycle's rework.
                b.review_handoff_turn = None;
                if b.review_base_ref.as_deref() == Some(pre_ref.as_str()) {
                    b.review_round = 0;
                    b.review_base_ref = None;
                }
                if b.sub_addr.is_some() {
                    let files_desc = if touched_paths.is_empty() {
                        "workspace files".to_string()
                    } else {
                        touched_paths.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
                    };
                    b.pending_rollback_notices.push(format!(
                        "- Dispatch `{dispatch_id}` (\"{task_title}\") was ROLLED BACK by the main session (reverted: {files_desc}). Re-read target files from disk before making new edits; do not assume your previous edits from `{dispatch_id}` are still present."
                    ));
                    if b.pending_rollback_notices.len() > 5 {
                        let excess = b.pending_rollback_notices.len() - 5;
                        b.pending_rollback_notices.drain(..excess);
                    }
                }
                b.status = PairStatus::Ready;
                b.updated_ms = now_ms();
                let snap = b.clone();
                self.persist_state_locked(&inner.state);
                Some(snap)
            } else {
                None
            }
        };
        if let Some(b) = updated {
            sync_main_labels(core, &main_addr, Some(&b));
            self.notify_change(core);
        }
        if !p.dry_run {
            self.note_pair_integration(core, &main_addr);
        }
        Ok(PairRollbackResult {
            expected_tree: None,
            dispatch_id,
            main_addr,
            restored_ref: pre_ref,
            restored_files: true,
            surgical: outcome.surgical,
            status: "rolled_back".into(),
            mode: outcome.mode.into(),
            affected_files: outcome.affected_files,
            conflicts: outcome.conflicts,
            warnings: outcome.warnings,
        })
    }

    /// v2 rollback for isolated dispatches: discard the unmerged edits and candidate, or
    /// safely revert an auto-merged landed commit. Mixed/manual landings are refused (no
    /// automatic revert), and `--force` restoration does not exist for v2 records.
    async fn rollback_v2(
        &self,
        core: &Arc<Core>,
        main_addr: &str,
        p: PairRollbackParams,
        cwd: String,
        rec: PairDispatchRecord,
    ) -> Result<PairRollbackResult, RpcError> {
        let dispatch_id = rec.id.clone();
        let multi_candidate = rec.candidate.as_ref().filter(|candidate| candidate.multi_repo.is_some()).or_else(|| {
            rec.landed.as_ref().and_then(|landed| landed.candidate.as_ref()).filter(|c| c.multi_repo.is_some())
        });
        if let Some(multi_candidate) = multi_candidate {
            return Err(rollback::refuse_multi_repo_rollback(&dispatch_id, multi_candidate, rec.landed.is_some()));
        }
        let candidate = rec.candidate.clone();
        let touched: Vec<String> = candidate.iter().flat_map(|c| &c.changed_files).map(|f| f.path.clone()).collect();
        if p.force {
            return Err(RpcError::new(
                "invalid_params",
                format!(
                    "dispatch {dispatch_id} is an isolated v2 dispatch; `--force` snapshot restoration does not apply"
                ),
                "use plain `h2 pair rollback` to discard the unmerged edits or revert the landed commit",
            ));
        }
        let dry_run = p.dry_run;
        if let Some(landed) = rec.landed {
            if p.expected_tree.is_some() {
                return Err(RpcError::invalid_params("dispatch has landed, preview the revert again"));
            }
            let applied = landed.worktree_applied;
            let managed = landed.candidate.as_ref().is_some_and(|c| !c.provider_repos.is_empty());
            let manual = landed.manual || !landed.auto_revert_safe;
            let original = landed.landed_commit.clone();
            let mode = match (manual, applied, dry_run) {
                (true, _, _) => "v2-manual-preview",
                (_, true, true) => "v2-worktree-revert-preview",
                (_, true, false) => "v2-worktree-revert",
                (_, false, true) => "v2-revert-preview",
                (_, false, false) => "v2-revert",
            };
            let result = tokio::task::spawn_blocking(move || {
                let owner = Path::new(&cwd);
                if managed {
                    if dry_run {
                        provider::action(owner, "preview-rollback", &landed.landed_commit, None)
                            .map(|()| (touched.clone(), None))
                    } else {
                        crate::worktree::provider::rollback(owner, &landed.landed_commit)
                            .map(|r| (touched.clone(), Some(format!("provider:{}", r.receipt))))
                    }
                } else if manual {
                    Err(format!(
                        "landed commit {} was merged manually (mixed content/parent), revert manually",
                        landed.landed_commit
                    ))
                } else if applied {
                    crate::worktree::snapshot::undo(owner, &landed, dry_run).map(|paths| (paths, None))
                } else if dry_run {
                    crate::worktree::preview_revert(owner, &landed).map(|paths| (paths, None))
                } else {
                    crate::worktree::revert_landed(owner, &landed).map(|sha| {
                        let reverted_paths = crate::checkpoint::run_git_bytes(
                            owner,
                            &["diff-tree", "--no-commit-id", "--name-only", "-r", "-z", &sha],
                            &[("GIT_OPTIONAL_LOCKS", "0")],
                            None,
                        )
                        .ok()
                        .map(|bytes| {
                            bytes
                                .split(|b| *b == 0)
                                .filter(|s| !s.is_empty())
                                .map(|s| String::from_utf8_lossy(s).into_owned())
                                .collect::<Vec<_>>()
                        })
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| touched.clone());
                        (reverted_paths, Some(sha))
                    })
                }
                .map_err(|error| (error, touched))
            })
            .await
            .map_err(|e| RpcError::internal(format!("revert task failed: {e}")))?;
            let mut warnings = Vec::new();
            let (affected_files, restored_ref, conflicts) = match result {
                Ok((paths, sha)) => {
                    if dry_run && managed {
                        warnings.push("The workspace provider will recheck each repository before rollback.".into());
                    } else if dry_run && !applied {
                        warnings.push(
                            "Git will recheck before creating a revert commit. Conflicts are still possible.".into(),
                        );
                    }
                    (paths, sha.unwrap_or(original), Vec::new())
                }
                Err((e, paths)) if dry_run => (paths, original, vec![e]),
                Err((e, _)) => {
                    return Err(RpcError::new(
                        if manual { "invalid_state" } else { "conflict" },
                        e,
                        "resolve the reported state before retrying",
                    ));
                }
            };
            if !dry_run {
                self.try_update_binding_state(core, main_addr, |b| {
                    if let Some(r) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                        r.status = "rolled_back".into();
                    }
                    b.consecutive_failures = 0;
                    b.last_error = None;
                    b.status = PairStatus::Ready;
                    b.updated_ms = now_ms();
                })?;
            }
            return Ok(PairRollbackResult {
                expected_tree: None,
                dispatch_id,
                main_addr: main_addr.to_string(),
                restored_ref,
                restored_files: !dry_run,
                surgical: true,
                status: if dry_run { "dry_run".into() } else { "rolled_back".into() },
                mode: mode.into(),
                affected_files,
                conflicts,
                warnings,
            });
        }
        let binding = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .state
            .bindings
            .get(main_addr)
            .filter(|b| b.history.last().is_some_and(|r| r.id == dispatch_id) && b.active_worktree == rec.worktree)
            .cloned()
            .ok_or_else(|| RpcError::invalid_params("checkout changed, preview again"))?;
        let (expected_tree, touched) = tokio::task::spawn_blocking(move || {
            let iso = takeover::checkout(&binding)?;
            if provider::managed(&iso.worktree_dir) {
                return provider::discard_preview(&iso, dry_run, p.expected_tree.as_deref())
                    .map_err(RpcError::invalid_params);
            }
            if iso.task_branch.is_some() {
                // Commit-mode rollback is NON-DESTRUCTIVE: no forced checkout, no `git clean`,
                // no WIP clearing. The delivered chain stays on its task branch, the record is
                // marked rolled back, and the next dispatch switches to a fresh task branch.
                let Some(cand) = binding.history.last().and_then(|r| r.candidate.clone()) else {
                    return Err(RpcError::internal("commit-mode rollback needs the pinned candidate"));
                };
                if !dry_run {
                    if (binding.takeover.is_some() || p.expected_tree.is_some())
                        && p.expected_tree.as_ref() != Some(&cand.commit)
                    {
                        return Err(RpcError::new(
                            "conflict",
                            "checkout has not been confirmed or changed after preview",
                            "preview again and pass --id and --expected-tree",
                        ));
                    }
                    // The rolled-back state must be exactly the delivered chain on its task
                    // branch with a clean worktree; anything else must be resolved by
                    // committing or moving the work — Core never discards it.
                    let dir = &iso.worktree_dir;
                    let branch = cand.branch.clone().unwrap_or_default();
                    let on_branch =
                        crate::worktree::branch::head_on_branch(dir, &branch).map_err(RpcError::internal)?;
                    let head = crate::worktree::git_head_of(dir).map_err(RpcError::internal)?;
                    if !on_branch || head != cand.commit {
                        return Err(RpcError::new(
                            "worktree_protected",
                            format!("task worktree is not at the delivered HEAD {} on {branch}", cand.commit),
                            "return it to the task branch HEAD or resolve the task manually, then retry",
                        ));
                    }
                    let dirty = crate::worktree::clean_worktree_reason(dir);
                    if let Some(reason) = dirty {
                        return Err(RpcError::new(
                            "worktree_protected",
                            format!("task worktree still holds unresolved work: {reason}"),
                            "commit-mode rollback never discards work-in-progress",
                        ));
                    }
                }
                let touched: Vec<String> = cand.changed_files.iter().map(|f| f.path.clone()).collect();
                return Ok::<_, RpcError>((dry_run.then_some(cand.commit), touched));
            }
            let (tree, files) =
                crate::worktree::inspect_discard(&iso.worktree_dir, &iso.base_commit).map_err(RpcError::internal)?;
            if !dry_run {
                if (binding.takeover.is_some() || p.expected_tree.is_some()) && p.expected_tree.as_ref() != Some(&tree)
                {
                    return Err(RpcError::new(
                        "conflict",
                        "checkout has not been confirmed or changed after preview",
                        "preview again and pass --id and --expected-tree",
                    ));
                }
                crate::worktree::refresh_owned_worktree(&iso.repo_root, &iso.worktree_dir, &iso.base_commit)
                    .map_err(RpcError::internal)?;
            }
            Ok::<_, RpcError>((dry_run.then_some(tree), files))
        })
        .await
        .map_err(|e| RpcError::internal(e.to_string()))??;
        if !dry_run {
            let did = dispatch_id.clone();
            let title = rec.task_title.clone();
            let files_desc = if touched.is_empty() {
                "workspace files".to_string()
            } else {
                touched.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
            };
            // Persist state transactionally BEFORE releasing the candidate ref (N5).
            let keep_branch = rec.candidate.as_ref().and_then(|c| c.branch.clone());
            self.try_update_binding_state(core, main_addr, |b| {
                if b.sub_addr.is_some() {
                    let notice = if let Some(branch) = &keep_branch {
                        format!(
                            "- Dispatch `{did}` (title: {title}) was ROLLED BACK by the main session (NOT integrated: {files_desc}). The delivered commits remain untouched on task branch {branch}; the next dispatch starts a fresh task branch. Nothing was deleted."
                        )
                    } else {
                        format!(
                            "- Dispatch `{did}` (title: {title}) was ROLLED BACK by the main session (discarded candidate: {files_desc}). Your isolated edits were discarded; the next dispatch starts from a fresh snapshot. Do not assume edits from `{did}` are still present."
                        )
                    };
                    b.pending_rollback_notices.push(notice);
                    if b.pending_rollback_notices.len() > 5 {
                        let excess = b.pending_rollback_notices.len() - 5;
                        b.pending_rollback_notices.drain(..excess);
                    }
                }
                if let Some(r) = b.history.iter_mut().rev().find(|r| r.id == dispatch_id) {
                    r.status = "rolled_back".into();
                }
                b.takeover = None;
                b.consecutive_failures = 0;
                b.last_error = None;
                b.review_round = 0;
                b.review_base_ref = None;
                b.review_handoff_turn = None;
                b.status = PairStatus::Ready;
                b.updated_ms = now_ms();
            })?;
            if let Some(c) = candidate.clone() {
                let owner_cwd = cwd.clone();
                let _ =
                    tokio::task::spawn_blocking(move || crate::worktree::drop_candidate_ref(Path::new(&owner_cwd), &c))
                        .await;
            }
        }
        let keep_branch = rec.candidate.as_ref().and_then(|c| c.branch.clone());
        Ok(PairRollbackResult {
            expected_tree,
            dispatch_id,
            main_addr: main_addr.to_string(),
            restored_ref: candidate.map(|c| c.base_commit).unwrap_or_default(),
            restored_files: !p.dry_run && keep_branch.is_none(),
            surgical: true,
            status: if p.dry_run { "dry_run".into() } else { "rolled_back".into() },
            mode: match (&keep_branch, p.dry_run) {
                (Some(_), true) => "v2-branch-keep-preview".into(),
                (Some(_), false) => "v2-branch-keep".into(),
                (None, true) => "v2-discard-preview".into(),
                (None, false) => "v2-discard".into(),
            },
            affected_files: touched,
            conflicts: Vec::new(),
            warnings: if keep_branch.is_some() && !p.dry_run {
                vec![
                    "commit-mode rollback keeps the task branch and its commits; nothing was deleted or integrated"
                        .into(),
                ]
            } else {
                Vec::new()
            },
        })
    }
}

#[cfg(test)]
mod tests;
