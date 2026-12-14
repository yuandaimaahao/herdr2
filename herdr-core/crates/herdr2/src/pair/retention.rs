//! Retire checkouts independently of bindings. A close notification may precede process exit.
use super::*;
use crate::{runtime::State, worktree};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RetiredCheckout {
    main: String,
    pub(super) owner: String,
    marker: String,
    base: Option<String>,
    kept: Option<Worker>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Worker {
    addr: String,
    created_ms: u64,
    pid: u32,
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
fn marker(dir: &Path) -> Result<String, String> {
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

fn validate_path(state_dir: &Path, dir: &Path) -> Result<(), String> {
    let parent = isolation::worktrees_root(state_dir).canonicalize().map_err(|e| e.to_string())?;
    if dir.parent() != Some(&parent) || !dir.file_name().is_some_and(|n| n.to_string_lossy().starts_with("herdr2-wt-"))
    {
        return Err("outside managed Pair worktrees".into());
    }
    if dir.canonicalize().map_err(|e| e.to_string())? != dir {
        return Err("checkout path changed".into());
    }
    Ok(())
}

impl PairRuntime {
    fn enqueue_checkout(&self, state: &mut PairStateFile, b: &PairBinding, kept: Option<Worker>) -> Result<(), String> {
        let Some(path) = &b.active_worktree else {
            return if kept.is_some() { Err("no managed checkout to retain".into()) } else { Ok(()) };
        };
        let dir = Path::new(path);
        validate_path(&self.state_dir(), dir)?;
        let marker = if provider::managed(dir) {
            let id = b
                .history
                .iter()
                .rev()
                .find(|r| r.worktree.as_ref() == Some(path))
                .and_then(|r| r.candidate.as_ref())
                .map(|c| &c.commit)
                .or(b.active_worktree_base.as_ref())
                .ok_or("missing Provider manifest")?;
            format!("provider={id}")
        } else {
            marker(dir)?
        };
        if marker.is_empty() || state.retired_worktrees.contains_key(path) {
            return Err("ambiguous checkout identity".into());
        }
        state.retired_worktrees.insert(
            path.clone(),
            RetiredCheckout {
                main: b.main_addr.clone(),
                owner: b.cwd.clone(),
                base: b.active_worktree_base.clone(),
                marker,
                kept,
            },
        );
        Ok(())
    }

    pub(super) fn retire_checkout(&self, state: &mut PairStateFile, b: &PairBinding) {
        if let Err(e) = self.enqueue_checkout(state, b, None) {
            eprintln!("pair: preserving {:?}: {e}", b.active_worktree);
        }
    }

    pub(super) fn remove_binding(&self, core: &Core, main: &str, keep: bool) -> Result<Option<PairBinding>, RpcError> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = inner.state.clone();
        let Some(old) = next.bindings.remove(main) else { return Ok(None) };
        if keep && old.active_dispatch_id.is_some() {
            return Err(RpcError::new("busy", "dispatch active", "wait before keeping a worker"));
        }
        let mut st = core.lock();
        let worker = keep.then(|| Worker::identify(&st, &old)).transpose()?;
        if keep {
            self.enqueue_checkout(&mut next, &old, worker.clone()).map_err(RpcError::internal)?;
        } else {
            self.retire_checkout(&mut next, &old);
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

    pub(super) fn repair_detached(core: &Core, st: &mut State, state: &PairStateFile) {
        for w in state.retired_worktrees.values().filter_map(|r| r.kept.as_ref()) {
            w.detach(core, st);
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
        let entries = self.inner.lock().unwrap_or_else(|p| p.into_inner()).state.retired_worktrees.clone();
        let mut pending = false;
        for (path, entry) in entries {
            let Ok(_guard) = self.dispatch_lock_for(&entry.main).try_lock_owned() else {
                pending = true;
                continue;
            };
            pending |= self.release_if_idle(core, path, entry).await;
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
            .filter(|(_, entry)| entry.main == main && entry.kept.is_none())
            .map(|(path, entry)| (path.clone(), entry.clone()))
            .collect();
        let mut pending = false;
        for (path, entry) in entries {
            pending |= self.release_if_idle(core, path, entry).await;
        }
        if pending {
            self.schedule_retirement(core)
        }
    }

    async fn release_if_idle(&self, core: &Core, path: String, entry: RetiredCheckout) -> bool {
        {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner.state.retired_worktrees.get(&path) != Some(&entry) {
                return false;
            }
            if inner.state.bindings.values().any(|b| b.active_worktree.as_ref() == Some(&path)) {
                return false;
            }
            let st = core.lock();
            let in_use = |cwd: &str, addr: &str, created: u64| {
                Path::new(cwd).starts_with(&path)
                    || entry.kept.as_ref().is_some_and(|w| w.addr == addr && w.created_ms == created)
            };
            if st.stopping
                || st.reg.agents.values().any(|a| a.is_live() && in_use(&a.cwd, &a.address, a.created_ms))
                || st.pty_reg.terminals.values().any(|t| t.is_live() && in_use(&t.cwd, &t.address, t.created_ms))
                || entry.kept.as_ref().is_some_and(|w| crate::platform::pid_alive(w.pid))
            {
                return true;
            }
        }
        let dir = PathBuf::from(&path);
        let state = self.state_dir();
        match tokio::task::spawn_blocking(move || entry.release(&state, &dir)).await {
            Ok(Ok(())) => {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner.state.retired_worktrees.remove(&path);
                self.persist_state_locked(&inner.state);
            }
            Ok(Err(e)) => eprintln!("pair: preserving {path}: {e}"),
            Err(e) => eprintln!("pair: cleanup failed for {path}: {e}"),
        }
        false
    }
}

impl RetiredCheckout {
    fn release(&self, state: &Path, dir: &Path) -> Result<(), String> {
        if dir.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return Ok(());
        }
        validate_path(state, dir)?;
        if provider::managed(dir) {
            let id = crate::worktree::provider::marker_id(&self.marker).ok_or("missing Provider ownership marker")?;
            return provider::action(Path::new(&self.owner), "release", id, Some(dir));
        }
        let root = worktree::normalize_owner(Path::new(&self.owner))?.repo_root;
        worktree::validate_owned_worktree(&root, dir)?;
        if marker(dir)? != self.marker || !self.marker.starts_with(&format!("repo={}\n", root.display())) {
            return Err("checkout ownership changed".into());
        }
        if self.kept.is_some() {
            let id = format!("kept_{}", crate::drove::crypto::sha256_hex(self.marker.as_bytes()));
            let base = self.base.as_deref().ok_or("missing recovery base")?;
            if let Some(reference) = worktree::reuse::save(&root, dir, base, &id)? {
                eprintln!("pair: saved edits from {} in {reference}", dir.display());
            }
        }
        worktree::discard_owned_worktree(&root, dir)
    }
}
