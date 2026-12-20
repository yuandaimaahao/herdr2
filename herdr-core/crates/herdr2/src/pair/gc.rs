//! Read-only inventory (`pair.worktrees`) and safe GC (`pair.gc`) for Pair isolated checkouts.
//!
//! Never mutates files, Git indexes, refs, or Provider state on `worktrees` or `gc --dry-run`.
//! In `apply` mode, only retired entries that pass every ownership, occupancy, and data-loss
//! safety check can be released; active bindings, hibernated bindings, live `--keep-sub` workers,
//! quarantined directories, and unverified on-disk orphans are never automatically deleted.

use super::retention::RetentionState;
use super::store::StateLoadStatus;
use super::*;
use std::collections::BTreeSet;
use std::path::Path;

fn is_legacy_path(state_dir: &Path, path: &str) -> bool {
    let legacy = isolation::legacy_worktrees_root(state_dir);
    let canon = legacy.canonicalize().unwrap_or(legacy);
    Path::new(path).parent().is_some_and(|p| p == canon)
}

fn scan_disk_orphans(state_dir: &Path, known_paths: &BTreeSet<String>) -> Vec<PairWorktreeEntry> {
    let mut out = Vec::new();
    let roots = [(isolation::worktrees_root(state_dir), false), (isolation::legacy_worktrees_root(state_dir), true)];
    for (root, legacy_flag) in roots {
        if !root.symlink_metadata().is_ok_and(|m| !m.is_symlink() && m.is_dir()) {
            continue;
        }
        let Ok(read_dir) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("herdr2-wt-") {
                continue;
            }
            let raw_path = entry.path();
            let path_str = raw_path.canonicalize().unwrap_or_else(|_| raw_path.clone()).to_string_lossy().into_owned();
            if known_paths.contains(&path_str) {
                continue;
            }
            let marker_body = retention::marker(&raw_path).ok();
            let owner = marker_body.as_deref().and_then(retention::marker_repo);
            let base = crate::worktree::reuse::read_active_base(&raw_path);
            let reason = if marker_body.is_some() {
                "untracked_on_disk_orphan"
            } else if provider::managed(&raw_path) {
                "untracked_provider_orphan"
            } else {
                "unknown_unmarked_directory"
            };
            out.push(PairWorktreeEntry {
                checkout_id: None,
                path: path_str,
                kind: "orphan".into(),
                state: "orphan".into(),
                main_addr: None,
                sub_addr: None,
                owner,
                base,
                reason: Some(reason.into()),
                last_error: None,
                attempts: 0,
                next_retry_ms: None,
                recovery_refs: Vec::new(),
                uncovered: Vec::new(),
                fingerprint: None,
                legacy_path: legacy_flag,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

impl PairRuntime {
    pub fn list_worktrees(&self, core: &Core) -> PairWorktreesResult {
        let state_dir = self.state_dir();
        let state_load_status = self.state_load_status();
        let protection_mode = matches!(state_load_status, StateLoadStatus::Corrupt | StateLoadStatus::Unreadable);
        let (bindings, retired) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            (inner.state.bindings.clone(), inner.state.retired_worktrees.clone())
        };
        let mut entries = Vec::new();
        let mut known_paths = BTreeSet::new();

        {
            let st = core.lock();
            for b in bindings.values() {
                let Some(path) = b.active_worktree.as_ref() else {
                    continue;
                };
                known_paths.insert(path.clone());
                let sub_live = b
                    .sub_addr
                    .as_deref()
                    .and_then(parse_sub_target)
                    .is_some_and(|tk| is_sub_target_live(&st, tk, !b.spec.argv.is_empty()));
                let (kind, state, reason) = if b.takeover.is_some() {
                    ("active", "takeover", "main_takeover_active")
                } else if sub_live {
                    ("active", "worker_live", "worker_live")
                } else {
                    ("hibernated", "binding_retained", "binding_retained")
                };
                entries.push(PairWorktreeEntry {
                    checkout_id: None,
                    path: path.clone(),
                    kind: kind.into(),
                    state: state.into(),
                    main_addr: Some(b.main_addr.clone()),
                    sub_addr: b.sub_addr.clone(),
                    owner: Some(b.cwd.clone()),
                    base: b.active_worktree_base.clone(),
                    reason: Some(reason.into()),
                    last_error: b.last_error.clone(),
                    attempts: 0,
                    next_retry_ms: None,
                    recovery_refs: Vec::new(),
                    uncovered: Vec::new(),
                    fingerprint: None,
                    legacy_path: is_legacy_path(&state_dir, path),
                });
            }
        }

        for (path, r) in &retired {
            known_paths.insert(path.clone());
            let state_str = match r.state {
                RetentionState::DetachedKept => "detached_kept",
                RetentionState::WaitingForExit => "waiting_for_exit",
                RetentionState::Pending => "pending",
                RetentionState::Releasing => "releasing",
                RetentionState::RetryableError => "retryable_error",
                RetentionState::Quarantined => "quarantined",
                RetentionState::NeedsAttention => "needs_attention",
            };
            entries.push(PairWorktreeEntry {
                checkout_id: Some(r.checkout_id.clone()),
                path: path.clone(),
                kind: "retired".into(),
                state: state_str.into(),
                main_addr: Some(r.main.clone()),
                sub_addr: r.kept.as_ref().map(|w| w.addr.clone()),
                owner: Some(r.owner.clone()),
                base: r.base.clone(),
                reason: r.reason.clone(),
                last_error: r.last_error.clone(),
                attempts: r.attempts,
                next_retry_ms: r.next_retry_ms,
                recovery_refs: r.recovery_refs.clone(),
                uncovered: r.uncovered.clone(),
                fingerprint: r.fingerprint.clone(),
                legacy_path: is_legacy_path(&state_dir, path),
            });
        }

        entries.extend(scan_disk_orphans(&state_dir, &known_paths));
        PairWorktreesResult { state_load_status, protection_mode, entries }
    }

    pub async fn gc(&self, core: &Arc<Core>, p: PairGcParams) -> Result<PairGcResult, RpcError> {
        if p.discard_digest.is_some() && p.checkout.is_none() {
            return Err(RpcError::invalid_params("`--discard-digest` requires `--checkout <id-or-path>`"));
        }
        let before = self.list_worktrees(core);
        let retired_before = before.entries.iter().filter(|e| e.kind == "retired").count();
        let eligible_before = before
            .entries
            .iter()
            .filter(|e| {
                e.kind == "retired"
                    && p.checkout.as_deref().is_none_or(|want| e.checkout_id.as_deref() == Some(want) || e.path == want)
                    && (p.retry
                        || p.discard_digest.is_some()
                        || matches!(e.state.as_str(), "pending" | "waiting_for_exit" | "retryable_error" | "releasing"))
            })
            .count();

        if !p.apply || before.protection_mode {
            return Ok(PairGcResult {
                applied: false,
                protection_mode: before.protection_mode,
                state_load_status: before.state_load_status,
                eligible: eligible_before,
                released: 0,
                orphans_released: 0,
                remaining: before.entries,
            });
        }

        if let (Some(checkout), Some(digest)) = (p.checkout.as_deref(), p.discard_digest.as_deref()) {
            let discarded = self.discard_quarantined_with_digest(core, checkout, digest).await?;
            let after = self.list_worktrees(core);
            return Ok(PairGcResult {
                applied: true,
                protection_mode: after.protection_mode,
                state_load_status: after.state_load_status,
                eligible: usize::from(discarded),
                released: usize::from(discarded),
                orphans_released: 0,
                remaining: after.entries,
            });
        }

        let _ = self.sweep_retired_filtered(core, p.checkout.as_deref(), p.retry).await;
        let mut orphans_released = 0usize;
        if p.include_clean_orphans {
            let orphan_paths: Vec<String> = before
                .entries
                .iter()
                .filter(|e| e.kind == "orphan" && p.checkout.as_deref().is_none_or(|want| e.path == want))
                .map(|e| e.path.clone())
                .collect();
            for path in orphan_paths {
                if self.release_clean_orphan(core, path).await {
                    orphans_released += 1;
                }
            }
        }
        let after = self.list_worktrees(core);
        let retired_after = after.entries.iter().filter(|e| e.kind == "retired").count();
        let released = retired_before.saturating_sub(retired_after);
        Ok(PairGcResult {
            applied: true,
            protection_mode: after.protection_mode,
            state_load_status: after.state_load_status,
            eligible: eligible_before,
            released,
            orphans_released,
            remaining: after.entries,
        })
    }

    /// Explicitly discards a single `quarantined` Git checkout ONLY when its live fingerprint still
    /// matches `expected_digest`, no binding/worker/terminal occupies it, and ownership is intact.
    async fn discard_quarantined_with_digest(
        &self,
        core: &Arc<Core>,
        checkout: &str,
        expected_digest: &str,
    ) -> Result<bool, RpcError> {
        use crate::worktree;
        let digest = expected_digest.trim();
        if digest.is_empty() {
            return Err(RpcError::invalid_params("`--discard-digest` must be non-empty"));
        }
        let found = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner
                .state
                .retired_worktrees
                .iter()
                .find(|(path, r)| r.checkout_id == checkout || path.as_str() == checkout)
                .map(|(p, r)| (p.clone(), r.clone()))
        };
        let Some((path, entry)) = found else {
            return Err(RpcError::new(
                "not_found",
                format!("retired checkout `{checkout}` not found"),
                "run `h2 pair worktrees` to check current checkout IDs",
            ));
        };
        if entry.state != RetentionState::Quarantined {
            return Err(RpcError::new(
                "invalid_state",
                format!("checkout `{}` is in state `{:?}`, not `quarantined`", entry.checkout_id, entry.state),
                "use `--retry` or normal `h2 pair gc --apply` for non-quarantined entries",
            ));
        }
        if entry.multi_repo_manifest.is_some() {
            return Err(RpcError::new(
                "invalid_state",
                format!(
                    "checkout `{}` is a multi-repository aggregate checkout; digest-confirmed discard is not supported",
                    entry.checkout_id
                ),
                "resolve the task branches and retry `h2 pair gc --retry --apply` for clean aggregate checkouts",
            ));
        }
        let _guard = self.checkout_lock_for(&path).try_lock_owned().map_err(|_| {
            RpcError::new("busy", format!("checkout `{}` is busy", entry.checkout_id), "try again shortly")
        })?;
        {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner.state.bindings.values().any(|b| b.active_worktree.as_ref() == Some(&path)) {
                return Err(RpcError::new("busy", "checkout is referenced by an active binding", ""));
            }
            let st = core.lock();
            if st.stopping
                || st.reg.agents.values().any(|a| a.is_live() && Path::new(&a.cwd).starts_with(&path))
                || st.pty_reg.terminals.values().any(|t| t.is_live() && retention::terminal_occupies(t, &path))
                || entry.kept.as_ref().is_some_and(|w| crate::platform::pid_alive(w.pid))
            {
                return Err(RpcError::new(
                    "busy",
                    format!("checkout `{}` is still occupied by a live agent or terminal", entry.checkout_id),
                    "close processes using this directory before discarding",
                ));
            }
        }

        let state_dir = self.state_dir();
        let dir = PathBuf::from(&path);
        let digest_owned = digest.to_string();
        let entry_clone = entry.clone();
        let res = tokio::task::spawn_blocking(move || -> Result<(), (String, Option<String>)> {
            retention::validate_path(&state_dir, &dir).map_err(|e| (e, None))?;
            if provider::managed(&dir) || entry_clone.marker.starts_with("provider=") {
                return Err(("digest-confirmed discard is only supported for standard Git checkouts".into(), None));
            }
            let root = worktree::normalize_owner(Path::new(&entry_clone.owner))
                .map(|o| o.repo_root)
                .or_else(|_| {
                    entry_clone
                        .repo_root
                        .as_deref()
                        .ok_or_else(|| "owner missing".to_string())
                        .and_then(|r| worktree::normalize_owner(Path::new(r)).map(|o| o.repo_root))
                })
                .map_err(|e| (format!("owner repository unavailable: {e}"), None))?;
            worktree::validate_owned_worktree(&root, &dir).map_err(|e| (e, None))?;
            let live_marker = retention::marker(&dir).map_err(|e| (e, None))?;
            if entry_clone.marker.is_empty()
                || live_marker != entry_clone.marker
                || !entry_clone.marker.starts_with(&format!("repo={}\n", root.display()))
            {
                return Err(("checkout ownership changed".into(), None));
            }
            let base = worktree::reuse::read_active_base(&dir)
                .or_else(|| entry_clone.base.clone())
                .or_else(|| worktree::git_head_of(&dir).ok())
                .ok_or_else(|| ("missing baseline commit for digest verification".into(), None))?;
            let (live_fp, _) = worktree::inspect_discard(&dir, &base).map_err(|e| (e, None))?;
            if live_fp != digest_owned {
                return Err((
                    format!("live checkout fingerprint changed (`{live_fp}` != `{digest_owned}`)"),
                    Some(live_fp),
                ));
            }
            let (confirm_fp, _) = worktree::inspect_discard(&dir, &base).map_err(|e| (e, None))?;
            if confirm_fp != digest_owned {
                return Err((
                    format!("checkout changed during discard confirmation (`{confirm_fp}`)"),
                    Some(confirm_fp),
                ));
            }
            worktree::discard_owned_worktree(&root, &dir).map_err(|e| (e, None))
        })
        .await
        .map_err(|e| RpcError::internal(format!("discard task failed: {e}")))?;

        match res {
            Ok(()) => {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if inner.state.retired_worktrees.get(&path).is_some_and(|cur| cur.checkout_id == entry.checkout_id) {
                    inner.state.retired_worktrees.remove(&path);
                    self.persist_state_locked(&inner.state);
                }
                Ok(true)
            }
            Err((msg, updated_fp)) => {
                if let Some(fp) = updated_fp {
                    let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(slot) =
                        inner.state.retired_worktrees.get_mut(&path).filter(|cur| cur.checkout_id == entry.checkout_id)
                    {
                        slot.fingerprint = Some(fp);
                        self.persist_state_locked(&inner.state);
                    }
                    return Err(RpcError::new(
                        "stale_digest",
                        msg,
                        "re-inspect with `h2 pair worktrees` and pass the updated fingerprint",
                    ));
                }
                Err(RpcError::new("invalid_state", msg, "inspect the worktree before retrying"))
            }
        }
    }

    /// Safely releases an on-disk orphan ONLY when:
    /// - state is healthy (caller verified `!protection_mode`)
    /// - not referenced by any binding or retired entry
    /// - not occupied by any live agent or terminal
    /// - valid ownership marker + existing owner repo + known `herdr2-base` active baseline
    /// - `save_verified` proves `RecoveryOutcome::Clean` + secondary fingerprint match
    async fn release_clean_orphan(&self, core: &Arc<Core>, path: String) -> bool {
        use crate::worktree;
        let Ok(_guard) = self.checkout_lock_for(&path).try_lock_owned() else {
            return false;
        };
        {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner.state.bindings.values().any(|b| b.active_worktree.as_ref() == Some(&path))
                || inner.state.retired_worktrees.contains_key(&path)
            {
                return false;
            }
            let st = core.lock();
            if st.stopping
                || st.reg.agents.values().any(|a| a.is_live() && Path::new(&a.cwd).starts_with(&path))
                || st.pty_reg.terminals.values().any(|t| t.is_live() && retention::terminal_occupies(t, &path))
            {
                return false;
            }
        }
        let state_dir = self.state_dir();
        let dir = PathBuf::from(&path);
        tokio::task::spawn_blocking(move || -> bool {
            if retention::validate_path(&state_dir, &dir).is_err() || provider::managed(&dir) {
                return false;
            }
            let Ok(marker_body) = retention::marker(&dir) else {
                return false;
            };
            let Some(repo_str) = retention::marker_repo(&marker_body) else {
                return false;
            };
            let Ok(owner) = worktree::normalize_owner(Path::new(&repo_str)) else {
                return false;
            };
            if worktree::validate_owned_worktree(&owner.repo_root, &dir).is_err() {
                return false;
            }
            let Some(base) = worktree::reuse::read_active_base(&dir) else {
                return false;
            };
            let outcome = worktree::save_verified(&owner.repo_root, &dir, &base, "orphan_check", None);
            let worktree::RecoveryOutcome::Clean { fingerprint } = outcome else {
                return false;
            };
            if worktree::inspect_discard(&dir, &base).map(|(fp, _)| fp).ok().as_deref() != Some(fingerprint.as_str()) {
                return false;
            }
            worktree::discard_owned_worktree(&owner.repo_root, &dir).is_ok()
        })
        .await
        .unwrap_or(false)
    }
}
