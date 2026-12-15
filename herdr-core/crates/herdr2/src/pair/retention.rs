//! Retire checkouts independently of bindings with checkout-level locking and data-loss guards.
//! A close notification may precede process exit; no directory is ever removed while owned,
//! occupied, or holding uncovered edits.
use super::*;
use crate::{runtime::State, worktree};
use std::collections::BTreeSet;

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

enum ReleaseOutcome {
    Released {
        recovery_ref: Option<String>,
    },
    Quarantined {
        recovery_ref: Option<String>,
        uncovered: Vec<worktree::UncoveredPath>,
        fingerprint: Option<String>,
        reason: String,
    },
    NeedsAttention {
        reason: String,
    },
    Retryable {
        reason: String,
    },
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

// Read the private marker without launching Git under either registry lock. The reaper
// independently verifies Git registration and resolves the marker again before removal.
pub(super) fn marker(dir: &Path) -> Result<String, String> {
    let dot = dir.join(".git");
    if dir.is_symlink() || dot.is_symlink() || !dot.is_file() {
        return Err("invalid checkout path".into());
    }
    let pointer = std::fs::read_to_string(dot).map_err(|e| e.to_string())?;
    let admin = pointer.trim_end().strip_prefix("gitdir: ").ok_or("missing gitdir")?;
    let file = dir.join(admin).join(worktree::OWNERSHIP_MARKER);
    if file.is_symlink() || !file.is_file() {
        return Err("missing private ownership marker".into());
    }
    std::fs::read_to_string(file).map_err(|e| e.to_string())
}

pub(super) fn marker_repo(body: &str) -> Option<String> {
    body.lines().find_map(|l| l.strip_prefix("repo=").map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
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

pub(super) fn terminal_occupies(t: &crate::terminals::Terminal, path: &str) -> bool {
    let p = Path::new(path);
    if Path::new(&t.cwd).starts_with(p) {
        return true;
    }
    if t.last_cwd.as_deref().is_some_and(|c| !c.is_empty() && Path::new(c).starts_with(p)) {
        return true;
    }
    if t.foreground.as_ref().is_some_and(|f| !f.cwd.is_empty() && Path::new(&f.cwd).starts_with(p)) {
        return true;
    }
    false
}

/// Checks whether a local non-Git Provider checkout contains any extra files not accounted for by
/// the provider's own `status` / `changedFiles` report.
fn find_uncovered_provider_files(owner: &Path, dir: &Path, id: &str) -> Result<Vec<worktree::UncoveredPath>, String> {
    let live = provider::live(owner, dir, id, None)?;
    let covered_names: BTreeSet<String> = live
        .files
        .iter()
        .flat_map(|f| {
            let norm = f.path.trim_start_matches("./").replace('\\', "/");
            let mut keys = vec![norm.clone()];
            if let Some((_, rest)) = norm.split_once('/') {
                keys.push(rest.to_string());
            }
            keys
        })
        .collect();

    let mut uncovered = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((cur, prefix)) = stack.pop() {
        let entries = std::fs::read_dir(&cur).map_err(|e| format!("scan provider checkout: {e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("read provider entry: {e}"))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                continue;
            }
            let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("stat {rel}: {e}"))?;
            if meta.is_symlink() {
                uncovered.push(worktree::UncoveredPath { path: rel, reason: "symlink".into() });
            } else if meta.is_dir() {
                stack.push((path, rel));
            } else if !covered_names.contains(&rel) {
                uncovered.push(worktree::UncoveredPath { path: rel, reason: "uncovered_provider_file".into() });
            }
        }
    }
    uncovered.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(uncovered)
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
        let Some(old) = next.bindings.remove(main) else { return Ok(None) };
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
        if is_provider {
            let Some(id) = crate::worktree::provider::marker_id(&self.marker) else {
                return ReleaseOutcome::NeedsAttention { reason: "missing Provider ownership marker".into() };
            };
            let owner = Path::new(&self.owner);
            if !self.force_discard {
                let caps = crate::worktree::provider::capabilities(owner);
                let has_v2_safe_release =
                    caps.iter().any(|c| c == "inspect-release") && caps.iter().any(|c| c == "release-if-unchanged");
                if has_v2_safe_release {
                    let insp = match crate::worktree::provider::inspect_release(owner, id, dir) {
                        Ok(i) => i,
                        Err(e) => {
                            return ReleaseOutcome::Quarantined {
                                recovery_ref: None,
                                uncovered: Vec::new(),
                                fingerprint: None,
                                reason: format!("Provider inspect-release failed: {e}"),
                            };
                        }
                    };
                    let mut extra = match find_uncovered_provider_files(owner, dir, id) {
                        Ok(list) => list,
                        Err(e) => {
                            return ReleaseOutcome::Quarantined {
                                recovery_ref: None,
                                uncovered: insp.uncovered,
                                fingerprint: (!insp.fingerprint.is_empty()).then_some(insp.fingerprint),
                                reason: format!("unable to verify Provider directory coverage: {e}"),
                            };
                        }
                    };
                    let mut all_uncovered = insp.uncovered;
                    for u in extra.drain(..) {
                        if !all_uncovered.iter().any(|e| e.path == u.path) {
                            all_uncovered.push(u);
                        }
                    }
                    if !all_uncovered.is_empty() {
                        return ReleaseOutcome::Quarantined {
                            recovery_ref: None,
                            uncovered: all_uncovered,
                            fingerprint: (!insp.fingerprint.is_empty()).then_some(insp.fingerprint),
                            reason: "Provider checkout contains uncovered files".into(),
                        };
                    }
                    let mut saved_ref = None;
                    let mut expected_fp = insp.fingerprint;
                    if !insp.clean {
                        if !caps.iter().any(|c| c == "save-recovery") {
                            return ReleaseOutcome::Quarantined {
                                recovery_ref: None,
                                uncovered: Vec::new(),
                                fingerprint: (!expected_fp.is_empty()).then_some(expected_fp),
                                reason: "Provider checkout is dirty and provider lacks save-recovery".into(),
                            };
                        }
                        match crate::worktree::provider::save_recovery(owner, id, dir) {
                            Ok(saved) if saved.complete && saved.uncovered.is_empty() => {
                                saved_ref = saved.reference;
                                if !saved.fingerprint.is_empty() {
                                    expected_fp = saved.fingerprint;
                                }
                            }
                            Ok(saved) => {
                                return ReleaseOutcome::Quarantined {
                                    recovery_ref: saved.reference,
                                    uncovered: saved.uncovered,
                                    fingerprint: (!saved.fingerprint.is_empty()).then_some(saved.fingerprint),
                                    reason: "Provider save-recovery did not cover all changes".into(),
                                };
                            }
                            Err(e) => {
                                return ReleaseOutcome::Retryable {
                                    reason: format!("Provider save-recovery failed: {e}"),
                                };
                            }
                        }
                    }
                    return match crate::worktree::provider::release_if_unchanged(owner, id, dir, &expected_fp) {
                        Ok(res) if res.released && res.failed_repos.is_empty() => {
                            ReleaseOutcome::Released { recovery_ref: saved_ref }
                        }
                        Ok(res) if !res.failed_repos.is_empty() => ReleaseOutcome::Retryable {
                            reason: format!(
                                "Provider partial release failed for repos: {} ({})",
                                res.failed_repos.join(", "),
                                res.reason.as_deref().unwrap_or("retryable")
                            ),
                        },
                        Ok(res) => ReleaseOutcome::Quarantined {
                            recovery_ref: saved_ref,
                            uncovered: Vec::new(),
                            fingerprint: (!expected_fp.is_empty()).then_some(expected_fp),
                            reason: res
                                .reason
                                .unwrap_or_else(|| "Provider checkout changed before release-if-unchanged".into()),
                        },
                        Err(e) => {
                            ReleaseOutcome::Retryable { reason: format!("Provider release-if-unchanged failed: {e}") }
                        }
                    };
                }
                if !self.provider_concluded || self.kept.is_some() {
                    return ReleaseOutcome::Quarantined {
                        recovery_ref: None,
                        uncovered: Vec::new(),
                        fingerprint: None,
                        reason: "Provider checkout has unresolved or kept work without full recovery verification"
                            .into(),
                    };
                }
                if let Err(e) = provider::action(owner, "check", id, Some(dir)) {
                    return ReleaseOutcome::Quarantined {
                        recovery_ref: None,
                        uncovered: Vec::new(),
                        fingerprint: None,
                        reason: format!("Provider checkout drifted since conclusion: {e}"),
                    };
                }
                match find_uncovered_provider_files(owner, dir, id) {
                    Ok(extra) if !extra.is_empty() => {
                        return ReleaseOutcome::Quarantined {
                            recovery_ref: None,
                            uncovered: extra,
                            fingerprint: None,
                            reason: "Provider checkout contains extra files not covered by provider snapshot".into(),
                        };
                    }
                    Err(e) => {
                        return ReleaseOutcome::Quarantined {
                            recovery_ref: None,
                            uncovered: Vec::new(),
                            fingerprint: None,
                            reason: format!("unable to verify Provider directory coverage: {e}"),
                        };
                    }
                    Ok(_) => {}
                }
            }
            return match provider::action(owner, "release", id, Some(dir)) {
                Ok(()) => ReleaseOutcome::Released { recovery_ref: None },
                Err(e) => ReleaseOutcome::Retryable { reason: format!("provider release failed: {e}") },
            };
        }

        // Standard Git worktree: resolve owner repo root (falling back to cached repo_root if a
        // subdirectory owner was removed while the repository itself still exists).
        let root = match worktree::normalize_owner(Path::new(&self.owner)) {
            Ok(o) => o.repo_root,
            Err(owner_err) => {
                match self.repo_root.as_deref().and_then(|r| worktree::normalize_owner(Path::new(r)).ok()) {
                    Some(o) => o.repo_root,
                    None => {
                        return ReleaseOutcome::NeedsAttention {
                            reason: format!("owner repository unavailable ({owner_err}); preserving checkout"),
                        };
                    }
                }
            }
        };
        if let Err(e) = worktree::validate_owned_worktree(&root, dir) {
            return ReleaseOutcome::NeedsAttention { reason: e };
        }
        let live_marker = match marker(dir) {
            Ok(m) => m,
            Err(e) => return ReleaseOutcome::NeedsAttention { reason: e },
        };
        if self.marker.is_empty()
            || live_marker != self.marker
            || !self.marker.starts_with(&format!("repo={}\n", root.display()))
        {
            return ReleaseOutcome::NeedsAttention { reason: "checkout ownership changed".into() };
        }

        let mut saved_ref = None;
        if !self.force_discard {
            let base = match worktree::reuse::read_active_base(dir)
                .or_else(|| self.base.clone())
                .or_else(|| worktree::git_head_of(dir).ok())
            {
                Some(b) => b,
                None => return ReleaseOutcome::NeedsAttention { reason: "missing recovery base".into() },
            };
            let recovery_id = if self.kept.is_some() {
                format!("kept_{}", crate::drove::crypto::sha256_hex(self.marker.as_bytes()))
            } else {
                format!("retired_{}", self.checkout_id)
            };
            let outcome = worktree::save_verified(&root, dir, &base, &recovery_id, self.landed_candidate.as_ref());
            match outcome {
                worktree::RecoveryOutcome::Clean { fingerprint } => {
                    if worktree::inspect_discard(dir, &base).map(|(fp, _)| fp).ok().as_deref()
                        != Some(fingerprint.as_str())
                    {
                        return ReleaseOutcome::Retryable {
                            reason: "worktree changed after clean safety inspection".into(),
                        };
                    }
                }
                worktree::RecoveryOutcome::Complete { reference, fingerprint } => {
                    if worktree::inspect_discard(dir, &base).map(|(fp, _)| fp).ok().as_deref()
                        != Some(fingerprint.as_str())
                    {
                        return ReleaseOutcome::Retryable {
                            reason: format!("worktree changed after saving recovery ref {reference}"),
                        };
                    }
                    saved_ref = Some(reference);
                }
                worktree::RecoveryOutcome::Incomplete { reference, fingerprint, uncovered } => {
                    let reason = worktree::RecoveryOutcome::Incomplete {
                        reference: reference.clone(),
                        fingerprint: String::new(),
                        uncovered: uncovered.clone(),
                    }
                    .summary_reason();
                    return ReleaseOutcome::Quarantined {
                        recovery_ref: reference,
                        uncovered,
                        fingerprint: Some(fingerprint),
                        reason,
                    };
                }
                worktree::RecoveryOutcome::Failed { reason } => {
                    return ReleaseOutcome::Retryable { reason: format!("recovery inspection failed: {reason}") };
                }
            }
        }

        match worktree::discard_owned_worktree(&root, dir) {
            Ok(()) => ReleaseOutcome::Released { recovery_ref: saved_ref },
            Err(e) => ReleaseOutcome::Retryable { reason: e },
        }
    }
}
