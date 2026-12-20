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
        validate_path(&self.state_dir(), dir)?;
        let latest = b.history.iter().rev().find(|r| r.worktree.as_ref() == Some(path));
        let landed_candidate = latest
            .filter(|r| r.status == "merged" && r.landed.as_ref().is_some_and(|l| !l.manual))
            .and_then(|r| r.candidate.clone());
        let provider_concluded = latest.is_none_or(|r| matches!(r.status.as_str(), "done" | "merged" | "rolled_back"));
        let (marker_val, repo_root) = if provider::managed(dir) {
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
        let task = tokio::task::spawn_blocking(move || entry_clone.release(&state, &dir));
        let outcome = match tokio::time::timeout(Duration::from_secs(RELEASE_TIMEOUT_SECS), task).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => ReleaseOutcome::Retryable { reason: format!("cleanup task failed: {e}") },
            Err(_) => ReleaseOutcome::Retryable { reason: format!("release timed out after {RELEASE_TIMEOUT_SECS}s") },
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
    fn release(&self, state: &Path, dir: &Path) -> ReleaseOutcome {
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
        .run(dir)
    }
}
