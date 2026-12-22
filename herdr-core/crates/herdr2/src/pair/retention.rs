//! Retire checkouts independently of bindings with checkout-level locking and data-loss guards.
//! A close notification may precede process exit; no directory is ever removed while owned,
//! occupied, or holding uncovered edits.
use super::*;
use crate::{runtime::State, worktree};
use worktree::retention::ReleaseOutcome;
pub(super) use worktree::retention::{marker, marker_repo, terminal_occupies};

const RELEASE_TIMEOUT_SECS: u64 = 60;
const BASE_RETRY_BACKOFF_MS: u64 = 30_000;
const MAX_RETRY_BACKOFF_MS: u64 = 1_800_000;

fn default_checkout_id() -> String {
    crate::drove::crypto::rand_id("wt")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RetentionState {
    DetachedKept,
    WaitingForExit,
    #[default]
    Pending,
    Releasing,
    RetryableError,
    Quarantined,
    NeedsAttention,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RetiredCheckout {
    #[serde(default = "default_checkout_id")]
    pub(super) checkout_id: String,
    pub(super) main: String,
    pub(super) owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) repo_root: Option<String>,
    pub(super) marker: String,
    pub(super) base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) landed_candidate: Option<worktree::Candidate>,
    #[serde(default)]
    pub(super) provider_concluded: bool,
    #[serde(default)]
    pub(super) force_discard: bool,
    pub(super) kept: Option<Worker>,
    #[serde(default)]
    pub(super) state: RetentionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) reason: Option<String>,
    #[serde(default)]
    pub(super) retired_at_ms: u64,
    #[serde(default)]
    pub(super) attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_attempt_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) next_retry_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) recovery_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) uncovered: Vec<worktree::UncoveredPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) fingerprint: Option<String>,
    /// Persisted multi-repository aggregate checkout manifest. Present only for retired
    /// non-Git multi-repository task checkouts; old state JSON defaults this to None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) multi_repo_manifest: Option<crate::worktree::multi_repo::task::MultiRepoTaskCheckoutManifest>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Worker {
    pub(super) addr: String,
    pub(super) created_ms: u64,
    pub(super) pid: u32,
}

impl Worker {
    fn identify(st: &State, b: &PairBinding) -> Result<Self, RpcError> {
        let missing = || {
            RpcError::invalid_params("no live worker to keep, leave the binding intact or unbind without --keep-sub")
        };
        let addr = b.sub_addr.as_ref().ok_or_else(missing)?;
        let target = parse_sub_target(addr).ok_or_else(missing)?;
        if !is_sub_target_live(st, target, !b.spec.argv.is_empty()) {
            return Err(missing());
        }
        let (created_ms, pid, labels) = match target {
            TargetKey::Agent(id) => {
                let a = &st.reg.agents[&id];
                (a.created_ms, a.pid, &a.labels)
            }
            TargetKey::Terminal(id) => {
                let t = &st.pty_reg.terminals[&id];
                (t.created_ms, t.pid, &t.labels)
            }
        };
        if labels.get("pair.role").map(String::as_str) != Some("sub")
            || labels.get("pair.main").and_then(|s| s.rsplit('/').next()) != Some(&b.main_addr)
        {
            return Err(RpcError::invalid_params("worker ownership changed, keeping the binding intact"));
        }
        Ok(Self { addr: addr.clone(), created_ms, pid: pid.ok_or_else(missing)? })
    }

    fn detach(&self, core: &Core, st: &mut State) {
        match parse_sub_target(&self.addr) {
            Some(TargetKey::Agent(id)) => {
                let Some(a) = st.reg.agents.get_mut(&id) else { return };
                if a.created_ms != self.created_ms || !is_pair_child_label(&a.labels) {
                    return;
                }
                let was = a.clone();
                a.parent = None;
                a.die_with_parent = false;
                a.labels.retain(|k, _| !k.starts_with("pair."));
                let labels = json!({"labels":a.labels});
                core.save(st);
                core.emit_from(st, "labels", id, labels, Some(&was));
            }
            Some(TargetKey::Terminal(id)) => {
                let Some(t) = st.pty_reg.terminals.get_mut(&id) else { return };
                if t.created_ms != self.created_ms || !is_pair_child_label(&t.labels) {
                    return;
                }
                let was = t.clone();
                t.parent = None;
                t.die_with_parent = false;
                t.labels.retain(|k, _| !k.starts_with("pair."));
                let labels = json!({"labels":t.labels});
                core.save_pty(st);
                core.emit_pty_from(st, "labels", id, labels, Some(&was));
            }
            None => {}
        }
    }
}

fn check_root_not_symlink(root: &Path) -> Option<PathBuf> {
    if root.symlink_metadata().ok()?.is_symlink() {
        return None;
    }
    root.canonicalize().ok()
}

/// Accepts both the canonical `<state>/pair/worktrees` and legacy `<state>/pair/pair/worktrees`
/// roots without migrating live checkouts. Rejects symlinks on roots or checkout dirs.
pub(super) fn validate_path(state_dir: &Path, dir: &Path) -> Result<(), String> {
    if !dir.file_name().is_some_and(|n| n.to_string_lossy().starts_with("herdr2-wt-")) {
        return Err("outside managed Pair worktrees".into());
    }
    if dir.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        return Err("refusing symlink checkout".into());
    }
    let roots: Vec<PathBuf> = [isolation::worktrees_root(state_dir), isolation::legacy_worktrees_root(state_dir)]
        .into_iter()
        .filter_map(|r| check_root_not_symlink(&r))
        .collect();
    if roots.is_empty() {
        return Err("managed Pair worktrees root missing".into());
    }
    let parent_ok = dir.parent().is_some_and(|p| roots.iter().any(|r| r == p));
    if !parent_ok {
        return Err("outside managed Pair worktrees".into());
    }
    if dir.canonicalize().map_err(|e| e.to_string())? != dir {
        return Err("checkout path changed".into());
    }
    Ok(())
}

/// Validates a multi-repository aggregate task checkout path under
/// `<state_dir>/worktrees/tasks/<session_tag>/<task_id>` without following symlinks.
pub(super) fn validate_multi_repo_path(state_dir: &Path, dir: &Path) -> Result<(), String> {
    if !dir.file_name().is_some() {
        return Err("outside managed multi-repository task checkouts".into());
    }
    if dir.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        return Err("refusing symlink multi-repository checkout".into());
    }
    let state_root = state_dir.canonicalize().map_err(|e| format!("state directory unavailable: {e}"))?;
    let tasks_root_raw = state_root.join("worktrees").join("tasks");
    if tasks_root_raw.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        return Err("refusing symlinked multi-repository tasks root".into());
    }
    let tasks_root = tasks_root_raw.canonicalize().map_err(|e| format!("multi-repository tasks root missing: {e}"))?;
    let canonical = dir.canonicalize().map_err(|e| format!("multi-repository checkout path changed: {e}"))?;
    if canonical != dir {
        return Err("checkout path changed".into());
    }
    let relative =
        canonical.strip_prefix(&tasks_root).map_err(|_| "outside managed multi-repository tasks root".to_string())?;
    let parts: Vec<_> = relative.components().collect();
    if parts.len() != 2 || !parts.iter().all(|part| matches!(part, std::path::Component::Normal(_))) {
        return Err("outside managed multi-repository task checkout layout".into());
    }
    let manifest_path = crate::worktree::multi_repo::task::task_checkout_manifest_path(&canonical);
    let meta = manifest_path.symlink_metadata().map_err(|e| format!("missing multi-repository manifest: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("invalid multi-repository manifest path".into());
    }
    Ok(())
}

fn is_multi_repo_checkout(dir: &Path) -> bool {
    crate::worktree::multi_repo::task::task_checkout_manifest_path(dir).symlink_metadata().is_ok()
}

fn backoff_ms(attempts: u32) -> u64 {
    let shift = attempts.saturating_sub(1).min(8);
    BASE_RETRY_BACKOFF_MS.saturating_mul(1u64 << shift).min(MAX_RETRY_BACKOFF_MS)
}

impl PairRuntime {
    fn enqueue_checkout(
        &self,
        state: &mut PairStateFile,
        b: &PairBinding,
        kept: Option<Worker>,
        force_discard: bool,
        reason: &str,
    ) -> Result<(), String> {
        let Some(path) = &b.active_worktree else {
            return if kept.is_some() { Err("no managed checkout to retain".into()) } else { Ok(()) };
        };
        let dir = Path::new(path);
        let multi_repo_manifest = if b.multi_repo_manifest.is_some() || is_multi_repo_checkout(dir) {
            validate_multi_repo_path(&self.state_dir(), dir)?;
            let live = crate::worktree::multi_repo::task::validate_multi_repo_task_checkout_for_candidate(dir)
                .map_err(|e| format!("invalid multi-repository checkout: {e}"))?;
            if let Some(expected) = &b.multi_repo_manifest
                && expected != &live
            {
                return Err("multi-repository manifest changed".into());
            }
            Some(live)
        } else {
            validate_path(&self.state_dir(), dir)?;
            None
        };
        let latest = b.history.iter().rev().find(|r| r.worktree.as_ref() == Some(path));
        let landed_candidate = latest
            .filter(|r| r.status == "merged" && r.landed.as_ref().is_some_and(|l| !l.manual))
            .and_then(|r| r.candidate.clone());
        let provider_concluded = latest.is_none_or(|r| matches!(r.status.as_str(), "done" | "merged" | "rolled_back"));
        let (marker_val, repo_root) = if let Some(manifest) = &multi_repo_manifest {
            (format!("multi_repo={}", manifest.task_id), None)
        } else if provider::managed(dir) {
            let id = latest
                .and_then(|r| r.candidate.as_ref())
                .map(|c| &c.commit)
                .or(b.active_worktree_base.as_ref())
                .ok_or("missing Provider manifest")?;
            (format!("provider={id}"), None)
        } else if kept.is_none() && worktree::retention::is_empty_non_symlink_dir(dir) {
            (worktree::retention::EMPTY_DIR_MARKER.to_string(), None)
        } else {
            let m = marker(dir)?;
            let r = marker_repo(&m);
            (m, r)
        };
        if marker_val.is_empty() || state.retired_worktrees.contains_key(path) {
            return Err("ambiguous checkout identity".into());
        }
        let initial_state = if kept.is_some() { RetentionState::DetachedKept } else { RetentionState::Pending };
        state.retired_worktrees.insert(
            path.clone(),
            RetiredCheckout {
                checkout_id: default_checkout_id(),
                main: b.main_addr.clone(),
                owner: b.cwd.clone(),
                repo_root,
                base: b.active_worktree_base.clone(),
                landed_candidate,
                provider_concluded,
                force_discard,
                marker: marker_val,
                kept,
                state: initial_state,
                reason: Some(reason.to_string()),
                retired_at_ms: now_ms(),
                attempts: 0,
                last_attempt_ms: None,
                next_retry_ms: None,
                last_error: None,
                recovery_refs: Vec::new(),
                uncovered: Vec::new(),
                fingerprint: None,
                multi_repo_manifest: multi_repo_manifest.clone(),
            },
        );
        Ok(())
    }

    pub(super) fn retire_checkout(&self, state: &mut PairStateFile, b: &PairBinding) {
        self.retire_checkout_with_reason(state, b, false, "retired");
    }

    pub(super) fn retire_checkout_with_reason(
        &self,
        state: &mut PairStateFile,
        b: &PairBinding,
        force_discard: bool,
        reason: &str,
    ) {
        if let Err(e) = self.enqueue_checkout(state, b, None, force_discard, reason) {
            eprintln!("pair: preserving {:?}: {e}", b.active_worktree);
            // Never silently drop tracking when enqueue fails: record NeedsAttention so the
            // directory stays visible in `h2 pair worktrees` and never becomes an untracked orphan.
            if let Some(path) = b.active_worktree.as_ref()
                && !state.retired_worktrees.contains_key(path)
            {
                state.retired_worktrees.insert(
                    path.clone(),
                    RetiredCheckout {
                        checkout_id: default_checkout_id(),
                        main: b.main_addr.clone(),
                        owner: b.cwd.clone(),
                        repo_root: None,
                        marker: String::new(),
                        base: b.active_worktree_base.clone(),
                        landed_candidate: None,
                        provider_concluded: false,
                        force_discard: false,
                        kept: None,
                        state: RetentionState::NeedsAttention,
                        reason: Some(reason.to_string()),
                        retired_at_ms: now_ms(),
                        attempts: 0,
                        last_attempt_ms: None,
                        next_retry_ms: None,
                        last_error: Some(format!("enqueue failed: {e}")),
                        recovery_refs: Vec::new(),
                        uncovered: Vec::new(),
                        fingerprint: None,
                        multi_repo_manifest: b.multi_repo_manifest.clone(),
                    },
                );
            }
        }
    }

    pub(super) fn remove_binding(
        &self,
        core: &Core,
        main: &str,
        keep: bool,
        force_discard: bool,
    ) -> Result<Option<PairBinding>, RpcError> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = inner.state.clone();
        let Some(mut old) = next.bindings.remove(main) else { return Ok(None) };
        resume::clear_sub_resume(&core.paths.state, &mut old);
        if keep && old.active_dispatch_id.is_some() {
            return Err(RpcError::new("busy", "dispatch active", "wait before keeping a worker"));
        }
        if keep && old.takeover.is_some() {
            return Err(RpcError::new(
                "invalid_state",
                "main takeover is active; finish or roll back before unbinding with --keep-sub",
                "run `h2 pair finish` or `h2 pair rollback` first",
            ));
        }
        let mut st = core.lock();
        let worker = keep.then(|| Worker::identify(&st, &old)).transpose()?;
        if keep {
            self.enqueue_checkout(&mut next, &old, worker.clone(), false, "unbind_keep_sub")
                .map_err(RpcError::internal)?;
        } else {
            let reason = if force_discard { "unbind_force" } else { "unbind" };
            self.retire_checkout_with_reason(&mut next, &old, force_discard, reason);
        }
        if old.full_spec_injected_epoch > 0 {
            next.pending_unbind_notices.insert(main.to_string());
        }
        save_state(&self.state_path, &next).map_err(|e| RpcError::internal(format!("cannot persist unbind: {e}")))?;
        inner.state = next;
        if let Some(w) = worker {
            w.detach(core, &mut st)
        }
        Ok(Some(old))
    }

    pub(super) fn repair_detached(core: &Core, st: &mut State, state: &mut PairStateFile) {
        for r in state.retired_worktrees.values_mut() {
            if let Some(w) = r.kept.as_ref() {
                w.detach(core, st);
            }
            // Re-evaluate `Releasing` (interrupted by crash) and `NeedsAttention` (e.g. restored
            // marker/owner) once after daemon startup. Never reset `Quarantined` automatically.
            if matches!(r.state, RetentionState::Releasing | RetentionState::NeedsAttention) {
                r.state = if r.kept.is_some() { RetentionState::DetachedKept } else { RetentionState::Pending };
                r.next_retry_ms = None;
            }
        }
    }

    pub(super) fn schedule_retirement(&self, core: &Core) {
        if self.inner.lock().unwrap_or_else(|p| p.into_inner()).state.retired_worktrees.is_empty() {
            return;
        }
        let Some(core) = core.arc() else { return };
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        handle.spawn(async move {
            for delay in [100, 500, 1500] {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                if !core.pair.sweep_retired(&core).await {
                    break;
                }
            }
        });
    }

    pub(super) async fn sweep_retired(&self, core: &Arc<Core>) -> bool {
        self.sweep_retired_filtered(core, None, false).await
    }

    pub(super) async fn sweep_retired_filtered(
        &self,
        core: &Arc<Core>,
        only_checkout_id: Option<&str>,
        force_retry: bool,
    ) -> bool {
        let entries = self.inner.lock().unwrap_or_else(|p| p.into_inner()).state.retired_worktrees.clone();
        let mut pending = false;
        for (path, entry) in entries {
            if let Some(want) = only_checkout_id
                && entry.checkout_id != want
                && path != want
            {
                continue;
            }
            if !force_retry && matches!(entry.state, RetentionState::Quarantined | RetentionState::NeedsAttention) {
                continue;
            }
            if !force_retry
                && entry.state == RetentionState::RetryableError
                && entry.next_retry_ms.is_some_and(|due| now_ms() < due)
            {
                continue;
            }
            // Lock per checkout path instead of `entry.main`, so a long-running dispatch on a new
            // checkout never starves releasing an older retired checkout.
            let Ok(_guard) = self.checkout_lock_for(&path).try_lock_owned() else {
                pending = true;
                continue;
            };
            pending |= self.release_if_idle(core, path, entry, force_retry).await;
        }
        pending
    }

    /// Called under the lifecycle lock after stopping the previous workers.
    pub(super) async fn finish_retirement(&self, core: &Core, main: &str) {
        let entries: Vec<_> = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .state
            .retired_worktrees
            .iter()
            .filter(|(_, entry)| {
                entry.main == main
                    && entry.kept.is_none()
                    && !matches!(entry.state, RetentionState::Quarantined | RetentionState::NeedsAttention)
            })
            .map(|(path, entry)| (path.clone(), entry.clone()))
            .collect();
        let mut pending = false;
        for (path, entry) in entries {
            let Ok(_guard) = self.checkout_lock_for(&path).try_lock_owned() else {
                pending = true;
                continue;
            };
            pending |= self.release_if_idle(core, path, entry, false).await;
        }
        if pending {
            self.schedule_retirement(core)
        }
    }

    async fn release_if_idle(&self, core: &Core, path: String, entry: RetiredCheckout, force_retry: bool) -> bool {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(cur) = inner.state.retired_worktrees.get(&path) else {
                return false;
            };
            if cur.checkout_id != entry.checkout_id {
                return false;
            }
            if !force_retry && matches!(cur.state, RetentionState::Quarantined | RetentionState::NeedsAttention) {
                return false;
            }
            if inner.state.bindings.values().any(|b| b.active_worktree.as_ref() == Some(&path)) {
                return false;
            }
            let st = core.lock();
            let in_use_agent = |a: &crate::agents::Agent| {
                a.is_live()
                    && (Path::new(&a.cwd).starts_with(&path)
                        || entry.kept.as_ref().is_some_and(|w| w.addr == a.address && w.created_ms == a.created_ms))
            };
            let in_use_term = |t: &crate::terminals::Terminal| {
                t.is_live()
                    && (terminal_occupies(t, &path)
                        || entry.kept.as_ref().is_some_and(|w| w.addr == t.address && w.created_ms == t.created_ms))
            };
            if st.stopping
                || st.reg.agents.values().any(in_use_agent)
                || st.pty_reg.terminals.values().any(in_use_term)
                || entry.kept.as_ref().is_some_and(|w| crate::platform::pid_alive(w.pid))
            {
                let next_state =
                    if entry.kept.is_some() { RetentionState::DetachedKept } else { RetentionState::WaitingForExit };
                if let Some(slot) = inner.state.retired_worktrees.get_mut(&path)
                    && slot.state != next_state
                {
                    slot.state = next_state;
                    self.persist_state_locked(&inner.state);
                }
                return true;
            }
            drop(st);
            if let Some(slot) = inner.state.retired_worktrees.get_mut(&path) {
                slot.state = RetentionState::Releasing;
                slot.last_attempt_ms = Some(now_ms());
                self.persist_state_locked(&inner.state);
            }
        }
        let dir = PathBuf::from(&path);
        let state = self.state_dir();
        let entry_clone = entry.clone();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_bg = cancel.clone();
        let task = tokio::task::spawn_blocking(move || entry_clone.release_with_cancel(&state, &dir, Some(&cancel_bg)));
        let outcome = match tokio::time::timeout(Duration::from_secs(RELEASE_TIMEOUT_SECS), task).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => ReleaseOutcome::Retryable { reason: format!("cleanup task failed: {e}") },
            Err(_) => {
                cancel.store(true, std::sync::atomic::Ordering::Release);
                ReleaseOutcome::Retryable { reason: format!("release timed out after {RELEASE_TIMEOUT_SECS}s") }
            }
        };
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        match outcome {
            ReleaseOutcome::Released { recovery_ref } => {
                if let Some(r) = recovery_ref {
                    eprintln!("pair: saved edits from {path} in {r} before release");
                }
                if inner.state.retired_worktrees.get(&path).is_some_and(|cur| cur.checkout_id == entry.checkout_id) {
                    inner.state.retired_worktrees.remove(&path);
                    self.persist_state_locked(&inner.state);
                }
                false
            }
            ReleaseOutcome::Quarantined { recovery_ref, uncovered, fingerprint, reason } => {
                eprintln!("pair: quarantined {path}: {reason}");
                if let Some(slot) =
                    inner.state.retired_worktrees.get_mut(&path).filter(|cur| cur.checkout_id == entry.checkout_id)
                {
                    slot.state = RetentionState::Quarantined;
                    slot.last_error = Some(reason);
                    slot.uncovered = uncovered;
                    slot.fingerprint = fingerprint;
                    slot.next_retry_ms = None;
                    if let Some(r) = recovery_ref
                        && !slot.recovery_refs.contains(&r)
                    {
                        slot.recovery_refs.push(r);
                    }
                    self.persist_state_locked(&inner.state);
                }
                false
            }
            ReleaseOutcome::NeedsAttention { reason } => {
                eprintln!("pair: preserving {path} (needs attention): {reason}");
                if let Some(slot) =
                    inner.state.retired_worktrees.get_mut(&path).filter(|cur| cur.checkout_id == entry.checkout_id)
                {
                    slot.state = RetentionState::NeedsAttention;
                    slot.last_error = Some(reason);
                    slot.next_retry_ms = None;
                    self.persist_state_locked(&inner.state);
                }
                false
            }
            ReleaseOutcome::Retryable { reason } => {
                eprintln!("pair: preserving {path} (retryable): {reason}");
                if let Some(slot) =
                    inner.state.retired_worktrees.get_mut(&path).filter(|cur| cur.checkout_id == entry.checkout_id)
                {
                    slot.attempts = slot.attempts.saturating_add(1);
                    slot.state = RetentionState::RetryableError;
                    slot.last_error = Some(reason);
                    slot.next_retry_ms = Some(now_ms().saturating_add(backoff_ms(slot.attempts)));
                    self.persist_state_locked(&inner.state);
                }
                false
            }
        }
    }
}

impl RetiredCheckout {
    fn release_multi_repo(
        &self,
        state: &Path,
        dir: &Path,
        manifest: &crate::worktree::multi_repo::task::MultiRepoTaskCheckoutManifest,
    ) -> ReleaseOutcome {
        let missing = dir.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
        if missing {
            return ReleaseOutcome::Released { recovery_ref: None };
        }
        if let Err(e) = validate_multi_repo_path(state, dir) {
            return ReleaseOutcome::NeedsAttention { reason: e };
        }
        let live = match crate::worktree::multi_repo::task::validate_multi_repo_task_checkout_for_candidate(dir) {
            Ok(live) => live,
            Err(e) => {
                return ReleaseOutcome::NeedsAttention {
                    reason: format!("multi-repository checkout ownership verification failed: {e}"),
                };
            }
        };
        if &live != manifest {
            return ReleaseOutcome::NeedsAttention {
                reason: "multi-repository manifest changed since retirement".into(),
            };
        }
        match crate::worktree::multi_repo::task::validate_multi_repo_task_checkout(dir) {
            Ok(_) => {}
            Err(e) if e.contains("moved from recorded") => {
                return ReleaseOutcome::Quarantined {
                    recovery_ref: None,
                    uncovered: Vec::new(),
                    fingerprint: None,
                    reason: format!("multi-repository task branch has commits: {e}"),
                };
            }
            Err(e) => {
                return ReleaseOutcome::NeedsAttention {
                    reason: format!("multi-repository checkout verification failed: {e}"),
                };
            }
        }
        let mut dirty = Vec::new();
        for entry in &live.repos {
            if let Some(reason) = worktree::clean_worktree_reason(&entry.worktree_path) {
                dirty.push(worktree::UncoveredPath { path: entry.logical_name.clone(), reason });
            }
        }
        if !dirty.is_empty() {
            let reason =
                format!("multi-repository checkout has uncommitted changes in {} repository(ies)", dirty.len());
            return ReleaseOutcome::Quarantined { recovery_ref: None, uncovered: dirty, fingerprint: None, reason };
        }
        match crate::worktree::multi_repo::task::cleanup_multi_repo_task_checkout(dir) {
            Ok(_) => ReleaseOutcome::Released { recovery_ref: None },
            Err(e) => {
                if e.contains("refusing") || e.contains("moved") || e.contains("not clean") {
                    ReleaseOutcome::Quarantined {
                        recovery_ref: None,
                        uncovered: Vec::new(),
                        fingerprint: None,
                        reason: format!("multi-repository cleanup refused: {e}"),
                    }
                } else {
                    ReleaseOutcome::Retryable { reason: format!("multi-repository cleanup failed: {e}") }
                }
            }
        }
    }

    #[cfg(test)]
    fn release(&self, state: &Path, dir: &Path) -> ReleaseOutcome {
        self.release_with_cancel(state, dir, None)
    }

    fn release_with_cancel(
        &self,
        state: &Path,
        dir: &Path,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> ReleaseOutcome {
        if let Some(manifest) = &self.multi_repo_manifest {
            return self.release_multi_repo(state, dir, manifest);
        }
        let is_provider = provider::managed(dir) || self.marker.starts_with("provider=");
        let missing = dir.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
        if missing {
            if is_provider {
                // Local directory vanishing does not prove a remote/external Provider released it.
                let Some(id) = crate::worktree::provider::marker_id(&self.marker) else {
                    return ReleaseOutcome::NeedsAttention {
                        reason: "provider directory missing and ownership marker is invalid".into(),
                    };
                };
                return match provider::action(Path::new(&self.owner), "release", id, Some(dir)) {
                    Ok(()) => ReleaseOutcome::Released { recovery_ref: None },
                    Err(e) => ReleaseOutcome::NeedsAttention {
                        reason: format!("provider directory missing locally and remote release failed: {e}"),
                    },
                };
            }
            return ReleaseOutcome::Released { recovery_ref: None };
        }
        if let Err(e) = validate_path(state, dir) {
            return ReleaseOutcome::NeedsAttention { reason: e };
        }
        if self.marker == worktree::retention::EMPTY_DIR_MARKER {
            return match worktree::retention::remove_empty_dir(dir) {
                Ok(()) => ReleaseOutcome::Released { recovery_ref: None },
                Err(e) => ReleaseOutcome::NeedsAttention { reason: e },
            };
        }
        worktree::retention::Release {
            owner: &self.owner,
            repo_root: self.repo_root.as_deref(),
            marker: &self.marker,
            base: self.base.as_deref(),
            landed_candidate: self.landed_candidate.as_ref(),
            provider_concluded: self.provider_concluded && self.kept.is_none(),
            force_discard: self.force_discard,
            recovery_id: if self.kept.is_some() {
                format!("kept_{}", crate::drove::crypto::sha256_hex(self.marker.as_bytes()))
            } else {
                format!("retired_{}", self.checkout_id)
            },
        }
        .run_cancellable(dir, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair::types::{PairDispatchRecord, PairSubSpec};
    use crate::paths::Paths;
    use crate::worktree::multi_repo::candidate::{MULTI_REPO_CANDIDATE_TARGET_BRANCH, multi_repo_base_digest};
    use crate::worktree::multi_repo::task::{
        MULTI_REPO_TASK_MANIFEST, MultiRepoTaskCheckoutManifest, create_multi_repo_task_checkout,
        task_checkout_manifest_path,
    };
    use std::fs;
    use std::process::Command;
    use std::sync::Arc;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = crate::test_tmp().join(format!("h2-pair-retention-{label}-{}", crate::platform::random_hex()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} in {} failed: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn init_repo(path: &Path) -> String {
        fs::create_dir_all(path).unwrap();
        run_git(path, &["init", "-b", "main"]);
        fs::write(path.join("README.md"), "base\n").unwrap();
        run_git(path, &["add", "."]);
        run_git(path, &["commit", "-m", "base"]);
        run_git(path, &["config", "herdr2.pairDelivery", "commits"]);
        run_git(path, &["rev-parse", "HEAD"])
    }

    fn worktree_count(repo: &Path) -> usize {
        run_git(repo, &["worktree", "list", "--porcelain"]).lines().filter(|line| line.starts_with("worktree ")).count()
    }

    fn branch_exists(repo: &Path, branch: &str) -> bool {
        Command::new("git")
            .args(["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")])
            .current_dir(repo)
            .status()
            .unwrap()
            .success()
    }

    fn marker_path(worktree: &Path) -> PathBuf {
        let admin = run_git(worktree, &["rev-parse", "--absolute-git-dir"]);
        PathBuf::from(admin).join(crate::worktree::OWNERSHIP_MARKER)
    }

    struct Env {
        _scratch: Scratch,
        paths: Paths,
        pair_dir: PathBuf,
        manifest: MultiRepoTaskCheckoutManifest,
        binding: PairBinding,
        runtime: Arc<PairRuntime>,
        state: PairStateFile,
    }

    impl Env {
        fn new(label: &str) -> Self {
            let scratch = Scratch::new(label);
            let workspace = scratch.path.join("workspace");
            let state_root = scratch.path.join("state");
            fs::create_dir_all(&workspace).unwrap();
            fs::create_dir_all(&state_root).unwrap();
            init_repo(&workspace.join("A1"));
            init_repo(&workspace.join("group/A2"));
            let paths = Paths {
                socket: scratch.path.join("core.sock"),
                holder_socket: scratch.path.join("holder.sock"),
                state: state_root.clone(),
                config: scratch.path.join("config.toml"),
            };
            paths.create_dirs().unwrap();
            let pair_dir = paths.state.join("pair");
            fs::create_dir_all(&pair_dir).unwrap();
            let pair_dir = pair_dir.canonicalize().unwrap();
            let manifest =
                create_multi_repo_task_checkout(&workspace, &pair_dir, "t1-retire", "dp_retire_task").unwrap();
            let session_root = manifest.session_root.to_string_lossy().into_owned();
            let mut binding: PairBinding = serde_json::from_value(serde_json::json!({
                "mainAddr": "t1",
                "cwd": workspace.to_string_lossy(),
                "spec": PairSubSpec::with_agent("fake"),
                "boundMs": 1,
                "updatedMs": 1
            }))
            .unwrap();
            binding.active_worktree = Some(session_root.clone());
            binding.active_worktree_base = Some(multi_repo_base_digest(&manifest).unwrap());
            binding.active_worktree_branch = Some(MULTI_REPO_CANDIDATE_TARGET_BRANCH.to_string());
            binding.active_worktree_subdir = Some(String::new());
            binding.multi_repo_manifest = Some(manifest.clone());
            binding.history.push(PairDispatchRecord {
                id: "dp_retire_task".into(),
                task_id: Some("dp_retire_task".into()),
                worktree: Some(session_root),
                status: "done".into(),
                delivery: Some("commits".into()),
                ..Default::default()
            });
            let mut state = PairStateFile::default();
            state.bindings.insert("t1".into(), binding.clone());
            let state_path = store::state_path_from_state_dir(&paths.state);
            fs::create_dir_all(state_path.parent().unwrap()).unwrap();
            store::save_state(&state_path, &state).unwrap();
            let runtime = PairRuntime::open(&paths).unwrap();
            Self { _scratch: scratch, paths, pair_dir, manifest, binding, runtime, state }
        }

        fn retire(&mut self) -> RetiredCheckout {
            self.runtime.retire_checkout_with_reason(&mut self.state, &self.binding, false, "unbind");
            let path = self.manifest.session_root.to_string_lossy().into_owned();
            self.state.retired_worktrees.get(&path).cloned().expect("retired ledger entry")
        }
    }

    fn assert_released(outcome: ReleaseOutcome) {
        match outcome {
            ReleaseOutcome::Released { recovery_ref } => assert!(recovery_ref.is_none()),
            ReleaseOutcome::Quarantined { reason, .. } => panic!("expected released, quarantined: {reason}"),
            ReleaseOutcome::NeedsAttention { reason } => panic!("expected released, needs attention: {reason}"),
            ReleaseOutcome::Retryable { reason } => panic!("expected released, retryable: {reason}"),
        }
    }

    fn assert_quarantined(outcome: ReleaseOutcome) -> (Vec<worktree::UncoveredPath>, String) {
        match outcome {
            ReleaseOutcome::Quarantined { uncovered, reason, .. } => (uncovered, reason),
            ReleaseOutcome::Released { .. } => panic!("expected quarantined, was released"),
            ReleaseOutcome::NeedsAttention { reason } => panic!("expected quarantined, needs attention: {reason}"),
            ReleaseOutcome::Retryable { reason } => panic!("expected quarantined, retryable: {reason}"),
        }
    }

    fn assert_needs_attention(outcome: ReleaseOutcome) -> String {
        match outcome {
            ReleaseOutcome::NeedsAttention { reason } => reason,
            ReleaseOutcome::Released { .. } => panic!("expected needs attention, was released"),
            ReleaseOutcome::Quarantined { reason, .. } => panic!("expected needs attention, quarantined: {reason}"),
            ReleaseOutcome::Retryable { reason } => panic!("expected needs attention, retryable: {reason}"),
        }
    }

    #[test]
    fn retired_multi_repo_checkout_clean_release_removes_worktrees_and_branches() {
        let mut env = Env::new("clean");
        let entry = env.retire();
        assert_eq!(entry.state, RetentionState::Pending);
        assert!(entry.marker.starts_with("multi_repo="), "{}", entry.marker);
        assert_eq!(entry.multi_repo_manifest.as_ref(), Some(&env.manifest));
        assert_eq!(entry.repo_root, None);

        let serialized = serde_json::to_value(&entry).unwrap();
        assert!(serialized.get("multiRepoManifest").is_some());
        let roundtrip: RetiredCheckout = serde_json::from_value(serialized).unwrap();
        assert_eq!(roundtrip.multi_repo_manifest.as_ref(), Some(&env.manifest));

        assert_released(entry.release(&env.pair_dir, &env.manifest.session_root));
        assert!(!env.manifest.session_root.exists(), "clean aggregate checkout must be fully removed");
        assert!(!task_checkout_manifest_path(&env.manifest.session_root).exists());
        for repo in &env.manifest.repos {
            assert!(!repo.worktree_path.exists());
            assert_eq!(worktree_count(&repo.origin_root), 1);
            assert!(!branch_exists(&repo.origin_root, &repo.branch), "Core-owned task branch must be removed");
        }
        let _ = &env.paths;
    }

    #[test]
    fn retired_multi_repo_checkout_preserves_dirty_and_moved_worktrees() {
        let mut env = Env::new("dirty");
        let entry = env.retire();
        let dirty = env.manifest.repos[1].worktree_path.join("dirty.txt");
        fs::write(&dirty, "uncommitted\n").unwrap();
        let (uncovered, reason) = assert_quarantined(entry.release(&env.pair_dir, &env.manifest.session_root));
        assert_eq!(uncovered.len(), 1);
        assert_eq!(uncovered[0].path, "group/A2");
        assert!(reason.contains("uncommitted"), "{reason}");
        assert!(env.manifest.session_root.exists());
        for repo in &env.manifest.repos {
            assert!(repo.worktree_path.is_dir());
            assert!(branch_exists(&repo.origin_root, &repo.branch));
        }

        let mut env = Env::new("moved");
        let entry = env.retire();
        let moved = &env.manifest.repos[0];
        run_git(&moved.worktree_path, &["commit", "--allow-empty", "-m", "worker commit"]);
        let moved_head = run_git(&moved.worktree_path, &["rev-parse", "HEAD"]);
        let (uncovered, reason) = assert_quarantined(entry.release(&env.pair_dir, &env.manifest.session_root));
        assert!(uncovered.is_empty());
        assert!(reason.contains("commits") || reason.contains("moved"), "{reason}");
        assert!(env.manifest.session_root.exists());
        for repo in &env.manifest.repos {
            assert!(repo.worktree_path.is_dir());
            assert!(branch_exists(&repo.origin_root, &repo.branch));
        }
        assert_eq!(run_git(&moved.origin_root, &["rev-parse", &format!("refs/heads/{}", moved.branch)]), moved_head);
    }

    #[test]
    fn retired_multi_repo_checkout_needs_attention_on_tamper_and_unsafe_path() {
        // Tampered ownership marker: retirement tracking falls back to NeedsAttention and release refuses.
        let mut env = Env::new("tampered-marker");
        let marker = marker_path(&env.manifest.repos[1].worktree_path);
        let original = fs::read_to_string(&marker).unwrap();
        let tampered: String =
            original.lines().filter(|line| !line.starts_with("branch=")).collect::<Vec<_>>().join("\n");
        fs::write(&marker, tampered).unwrap();
        let entry = env.retire();
        assert_eq!(entry.state, RetentionState::NeedsAttention);
        assert!(entry.multi_repo_manifest.is_some());
        let reason = assert_needs_attention(entry.release(&env.pair_dir, &env.manifest.session_root));
        assert!(reason.contains("ownership") || reason.contains("branch") || reason.contains("marker"), "{reason}");
        assert!(env.manifest.session_root.exists());
        for repo in &env.manifest.repos {
            assert!(repo.worktree_path.is_dir());
            assert!(branch_exists(&repo.origin_root, &repo.branch));
        }
        fs::write(&marker, original).unwrap();

        // Tampered on-disk manifest after clean enqueue: release refuses and preserves everything.
        let mut env = Env::new("tampered-manifest");
        let entry = env.retire();
        let manifest_path = task_checkout_manifest_path(&env.manifest.session_root);
        let original = fs::read_to_string(&manifest_path).unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&original).unwrap();
        json["repos"][0]["base_head"] = serde_json::Value::String("0".repeat(40));
        fs::write(&manifest_path, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
        let reason = assert_needs_attention(entry.release(&env.pair_dir, &env.manifest.session_root));
        assert!(reason.contains("ownership") || reason.contains("base") || reason.contains("marker"), "{reason}");
        assert!(env.manifest.session_root.exists());
        fs::write(&manifest_path, original).unwrap();

        // A spoofed path outside the managed tasks root is never touched.
        let mut env = Env::new("spoof");
        let entry = env.retire();
        let spoof = fs::canonicalize(&env.binding.cwd).unwrap().join("A1");
        assert!(validate_multi_repo_path(&env.pair_dir, &spoof).is_err());
        let mut spoofed = entry.clone();
        spoofed.multi_repo_manifest = Some(env.manifest.clone());
        let reason = assert_needs_attention(spoofed.release(&env.pair_dir, &spoof));
        assert!(reason.contains("outside") || reason.contains("manifest") || reason.contains("changed"), "{reason}");
        assert!(spoof.join("README.md").is_file());
        assert!(env.manifest.session_root.exists());
    }

    #[test]
    fn retired_checkout_legacy_json_defaults_multi_repo_manifest_to_none() {
        let legacy = serde_json::json!({
            "checkoutId": "wt_legacy",
            "main": "t1",
            "owner": "/tmp/owner",
            "marker": "repo=/tmp/repo\nbase=x\ncreated=y\n",
            "kept": null
        });
        let entry: RetiredCheckout = serde_json::from_value(legacy).unwrap();
        assert!(entry.multi_repo_manifest.is_none());
        assert_eq!(entry.state, RetentionState::Pending);
        let serialized = serde_json::to_value(&entry).unwrap();
        assert!(serialized.get("multiRepoManifest").is_none());
        assert_eq!(MULTI_REPO_TASK_MANIFEST, "herdr2-multi-task-checkout.json");
    }
}
