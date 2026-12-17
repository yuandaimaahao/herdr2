//! A checkout leaves the worker pool before it enters this durable queue.
//! Discovery never authorizes cleanup. Only a recorded retirement does.
use super::store::OrphanCheckout;
use super::{delivery, now_ms_u64, types::*};
use crate::{
    runtime::Core,
    worktree::{
        UncoveredPath,
        retention::{Release, ReleaseOutcome, marker, path_within, terminal_occupies},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Checkout {
    pub run_id: String,
    pub path: String,
    pub state: String,
    pub refs: Vec<String>,
    #[serde(default)]
    marker: String,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    provider_concluded: bool,
    #[serde(default)]
    attempts: u32,
    #[serde(default)]
    retry_at_ms: u64,
    #[serde(default)]
    reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_attempt_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    uncovered: Vec<UncoveredPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery_id: Option<String>,
}

fn valid_run_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn canonical_best(path: &str) -> PathBuf {
    Path::new(path).canonicalize().unwrap_or_else(|_| PathBuf::from(path))
}

fn same_path(a: &str, b: &str) -> bool {
    a == b || canonical_best(a) == canonical_best(b)
}

fn path_under(child: &str, base: &str) -> bool {
    path_within(child, Path::new(base)) || canonical_best(child).starts_with(canonical_best(base))
}

fn managed_path(core: &Core, run_id: &str, dir: &Path) -> bool {
    let root = core.drove.paths.state_dir.join("worktrees");
    let parent = root.join(run_id);
    valid_run_id(run_id)
        && dir.is_absolute()
        && dir.parent() == Some(parent.as_path())
        && dir.file_name().is_some_and(|n| {
            let s = n.to_string_lossy();
            !s.is_empty() && s != "." && s != ".."
        })
        && !dir.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        && !root.symlink_metadata().is_ok_and(|m| m.is_symlink())
        && !parent.symlink_metadata().is_ok_and(|m| m.is_symlink())
}

fn valid_path(core: &Core, run_id: &str, dir: &Path) -> bool {
    if !managed_path(core, run_id, dir) {
        return false;
    }
    let root = core.drove.paths.state_dir.join("worktrees");
    let parent = root.join(run_id);
    if !root.is_dir() || !parent.is_dir() || dir.symlink_metadata().is_ok_and(|m| m.is_symlink()) || !dir.is_dir() {
        return false;
    }
    let (Ok(root_c), Ok(parent_c), Ok(dir_c)) = (root.canonicalize(), parent.canonicalize(), dir.canonicalize()) else {
        return false;
    };
    parent_c.parent() == Some(root_c.as_path())
        && parent_c.file_name() == Some(OsStr::new(run_id))
        && dir_c.parent() == Some(parent_c.as_path())
        && dir_c.file_name() == dir.file_name()
}

fn held(core: &Core, run_id: &str, path: &str) -> bool {
    if core.drove.store.list_workers(None).iter().any(|w| {
        if matches!(w.state, WorkerState::Closed | WorkerState::Dead) {
            return false;
        }
        w.worktree.as_deref().is_some_and(|p| same_path(p, path))
            || path_under(&w.cwd, path)
            || (matches!(w.state, WorkerState::Busy | WorkerState::Starting)
                && w.read_only_dir.as_deref().is_some_and(|p| path_under(p, path)))
    }) {
        return true;
    }
    let mut task_holds = false;
    for run in core.drove.store.list_runs() {
        if run.id != run_id {
            continue;
        }
        for t in core.drove.store.list_tasks(&run.id) {
            let Some(d) = t.delivery.as_ref() else { continue };
            if !same_path(&d.worktree, path) {
                continue;
            }
            if delivery::reserved(&t)
                || t.takeover.is_some()
                || matches!(t.status, TaskStatus::Running | TaskStatus::Blocked | TaskStatus::AwaitingApproval)
                || t.exec_phase.is_some()
            {
                task_holds = true;
                break;
            }
        }
    }
    if task_holds {
        return true;
    }
    let st = core.lock();
    st.stopping
        || st.reg.agents.values().any(|a| a.is_live() && path_under(&a.cwd, path))
        || st.pty_reg.terminals.values().any(|t| t.is_live() && terminal_occupies(t, path))
}

struct ReleaseGuard<'a> {
    core: &'a Core,
    path: String,
}

impl Drop for ReleaseGuard<'_> {
    fn drop(&mut self) {
        self.core.drove.lock_tracking().releasing.remove(&self.path);
    }
}

fn schedule_sweep(core: &Core) {
    let Some(arc) = core.arc() else { return };
    let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
    handle.spawn(async move {
        let c = arc.clone();
        let _ = tokio::task::spawn_blocking(move || sweep(&c, None, false)).await;
    });
}

/// Keep the binding between the path, owner marker and original base across restarts.
pub(super) fn retire(core: &Core, run: &Run, path: &str) {
    let dir = Path::new(path);
    if !managed_path(core, &run.id, dir) {
        eprintln!("drove: refusing to retire unmanaged checkout path {path}");
        return;
    }
    let tasks = core.drove.store.list_tasks(&run.id);
    let matching: Vec<&Delivery> =
        tasks.iter().filter_map(|t| t.delivery.as_ref()).filter(|d| same_path(&d.worktree, path)).collect();
    let delivery = matching.last().copied();
    let external = super::integrate::is_external(&run.cwd);
    let exists = dir.symlink_metadata().is_ok();
    if !exists && !external {
        if core.drove.store.retired().iter().any(|r| same_path(&r.path, path)) {
            schedule_sweep(core);
        }
        return;
    }
    let checkpoint_recovery_id = tasks
        .iter()
        .filter_map(|t| t.delivery.as_ref())
        .filter(|d| same_path(&d.worktree, path))
        .filter_map(|d| core.drove.store.get_attempt(&d.attempt_id))
        .rev()
        .find(|a| a.outcome == Some(Outcome::Failed))
        .map(|a| a.id);
    let identity = if external {
        delivery
            .and_then(|d| d.provider_hash.as_ref().or(d.provider_base.as_ref()))
            .filter(|id| !id.trim().is_empty())
            .map(|id| format!("provider={id}"))
    } else {
        marker(dir).ok()
    };
    let mut record = Checkout {
        run_id: run.id.clone(),
        path: path.to_owned(),
        state: "waiting".into(),
        refs: Vec::new(),
        marker: identity.unwrap_or_default(),
        owner: Some(run.cwd.clone()),
        base: delivery
            .filter(|d| !d.base.is_empty())
            .map(|d| d.base.clone())
            .or_else(|| exists.then(|| crate::worktree::reuse::read_active_base(dir)).flatten()),
        provider_concluded: !matching.is_empty() && matching.iter().all(|d| d.landed.is_some()),
        attempts: 0,
        retry_at_ms: 0,
        reason: String::new(),
        last_attempt_ms: None,
        uncovered: Vec::new(),
        fingerprint: None,
        recovery_id: checkpoint_recovery_id,
    };
    let path_ok = if exists { valid_path(core, &run.id, dir) } else { managed_path(core, &run.id, dir) };
    if record.marker.is_empty() || !path_ok {
        record.state = "unverified".into();
        record.reason = "Cannot establish managed checkout identity".into();
    }
    if let Err(e) = core.drove.store.save_checkout(record, true) {
        eprintln!("drove: could not register retirement of {path}: {e}");
        return;
    }
    if core.drove.store.retired().iter().any(|r| same_path(&r.path, path) && r.state == "waiting") {
        schedule_sweep(core);
    }
}

fn sweep_one(core: &Core, mut r: Checkout) {
    let path = r.path.clone();
    if !core.drove.lock_tracking().releasing.insert(path.clone()) {
        return;
    }
    let _guard = ReleaseGuard { core, path: path.clone() };
    let dir = Path::new(&path);
    let owner = core
        .drove
        .store
        .get_run(&r.run_id)
        .map(|run| run.cwd)
        .or_else(|| r.owner.clone())
        .filter(|s| !s.trim().is_empty());
    let save_ref = |r: &mut Checkout, name: Option<String>| {
        if let Some(name) = name
            && !r.refs.contains(&name)
        {
            r.refs.push(name)
        }
    };
    if held(core, &r.run_id, &path) {
        r.state = "waiting".into();
        r.reason = "Worker, terminal, reviewer or task still owns the checkout".into();
        r.retry_at_ms = now_ms_u64() + 5000;
    } else {
        let exists = dir.symlink_metadata().is_ok();
        let path_ok = if exists { valid_path(core, &r.run_id, dir) } else { managed_path(core, &r.run_id, dir) };
        if !path_ok || r.marker.is_empty() || owner.is_none() {
            r.state = "unverified".into();
            r.reason = if r.marker.is_empty() {
                "Missing or changed checkout identity".into()
            } else if owner.is_none() {
                "Missing checkout owner; preserving checkout".into()
            } else {
                "Checkout path failed managed-root validation".into()
            };
            r.retry_at_ms = 0;
        } else {
            r.attempts = r.attempts.saturating_add(1);
            r.last_attempt_ms = Some(now_ms_u64());
            let release = Release {
                owner: owner.as_deref().unwrap_or_default(),
                repo_root: None,
                marker: &r.marker,
                base: r.base.as_deref(),
                landed_candidate: None,
                provider_concluded: r.provider_concluded,
                force_discard: false,
                recovery_id: r
                    .recovery_id
                    .clone()
                    .unwrap_or_else(|| format!("drove_cleanup_{}", super::crypto::sha256_hex(r.marker.as_bytes()))),
            };
            match release.run(dir) {
                ReleaseOutcome::Released { recovery_ref } => {
                    save_ref(&mut r, recovery_ref);
                    r.state = "released".into();
                    r.reason.clear();
                    r.retry_at_ms = 0;
                    r.uncovered.clear();
                    r.fingerprint = None;
                }
                ReleaseOutcome::Quarantined { recovery_ref, uncovered, fingerprint, reason } => {
                    save_ref(&mut r, recovery_ref);
                    r.state = "quarantined".into();
                    r.reason = reason;
                    r.uncovered = uncovered;
                    r.fingerprint = fingerprint;
                    r.retry_at_ms = 0;
                }
                ReleaseOutcome::NeedsAttention { reason } => {
                    r.state = "unverified".into();
                    r.reason = reason;
                    r.retry_at_ms = 0;
                }
                ReleaseOutcome::Retryable { reason } => {
                    r.state = "retry".into();
                    r.reason = reason;
                    r.retry_at_ms = now_ms_u64() + (15_000u64 << r.attempts.min(7)).min(1_800_000);
                }
            }
        }
    }
    if let Err(e) = core.drove.store.save_checkout(r, false) {
        eprintln!("drove: retirement of {path}: {e}");
    }
}

/// True when an existing warm checkout may be reset/reused for a new task in `run_id`.
/// Requires the canonical managed path under that Run without symlinks, no pending retirement,
/// exactly one idle worker owning the checkout in this Run, and no other worker/reviewer,
/// live agent, live terminal, or stopping daemon occupying it. Unknown ownership fails closed
/// so the caller allocates a new checkout.
pub(super) fn reuse_allowed(core: &Core, run_id: &str, path: &str) -> bool {
    if path.trim().is_empty() || !valid_path(core, run_id, Path::new(path)) || pending_release_path(core, path) {
        return false;
    }
    let workers = core.drove.store.list_workers(None);
    let mut owner: Option<&Worker> = None;
    for w in &workers {
        if matches!(w.state, WorkerState::Closed | WorkerState::Dead) {
            continue;
        }
        let worktree_match = w.worktree.as_deref().is_some_and(|p| same_path(p, path));
        let cwd_in = path_under(&w.cwd, path);
        let review_in = matches!(w.state, WorkerState::Busy | WorkerState::Starting)
            && w.read_only_dir.as_deref().is_some_and(|p| path_under(p, path));
        if worktree_match {
            if w.run_id != run_id
                || w.state != WorkerState::Idle
                || w.current_attempt_id.is_some()
                || w.read_only_dir.is_some()
                || owner.is_some()
            {
                return false;
            }
            owner = Some(w);
            continue;
        }
        if cwd_in || review_in {
            return false;
        }
    }
    let Some(owner) = owner else { return false };
    for run in core.drove.store.list_runs() {
        for t in core.drove.store.list_tasks(&run.id) {
            let Some(d) = t.delivery.as_ref() else { continue };
            if !same_path(&d.worktree, path) {
                continue;
            }
            if delivery::reserved(&t)
                || t.takeover.is_some()
                || matches!(t.status, TaskStatus::Running | TaskStatus::Blocked | TaskStatus::AwaitingApproval)
                || t.exec_phase.is_some()
            {
                return false;
            }
        }
    }
    let st = core.lock();
    if st.stopping {
        return false;
    }
    let owner_agent = owner.h2_agent.as_deref();
    let owner_agent_live =
        owner_agent.is_some_and(|addr| st.reg.agents.values().any(|a| a.address == addr && a.is_live()));
    if !owner_agent_live {
        return false;
    }
    if st
        .reg
        .agents
        .values()
        .any(|a| a.is_live() && path_under(&a.cwd, path) && Some(a.address.as_str()) != owner_agent)
    {
        return false;
    }
    if st.pty_reg.terminals.values().any(|t| t.is_live() && terminal_occupies(t, path)) {
        return false;
    }
    true
}

/// True when a checkout path has a durable pending/quarantined retirement or an in-flight release.
pub(super) fn pending_release_path(core: &Core, path: &str) -> bool {
    core.drove.lock_tracking().releasing.contains(path)
        || core.drove.store.retired().iter().any(|r| r.state != "released" && same_path(&r.path, path))
}

fn run_sweep(core: &Core, filter: Option<&str>, skip_backoff: bool, retry_attention: bool) {
    let now = now_ms_u64();
    for r in core.drove.store.retired() {
        if filter.is_some_and(|id| id != r.run_id) || (!skip_backoff && r.retry_at_ms > now) {
            continue;
        }
        let due_like = matches!(r.state.as_str(), "waiting" | "retry");
        let retry_explicit = retry_attention && matches!(r.state.as_str(), "quarantined" | "unverified");
        if due_like || retry_explicit {
            sweep_one(core, r);
        }
    }
}

pub(super) fn sweep(core: &Core, filter: Option<&str>, explicit: bool) {
    run_sweep(core, filter, explicit, explicit);
}

/// Wait for already-due retirement entries after routing them through blocking I/O off the
/// async worker threads. Held or blocked entries are left for a later sweep.
pub(super) async fn flush(core: &Arc<Core>, run: Option<&str>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let c = core.clone();
        let run_owned = run.map(str::to_owned);
        let pending = tokio::task::spawn_blocking(move || {
            run_sweep(&c, run_owned.as_deref(), true, false);
            let now = now_ms_u64();
            let releasing = c.drove.lock_tracking().releasing.clone();
            c.drove.store.retired().into_iter().any(|r| {
                run_owned.as_deref().is_none_or(|id| id == r.run_id)
                    && matches!(r.state.as_str(), "waiting" | "retry")
                    && r.retry_at_ms <= now
                    && (releasing.contains(&r.path) || {
                        let dir = Path::new(&r.path);
                        let exists = dir.symlink_metadata().is_ok();
                        let ok = if exists { valid_path(&c, &r.run_id, dir) } else { managed_path(&c, &r.run_id, dir) };
                        ok && !held(&c, &r.run_id, &r.path)
                    })
            })
        })
        .await
        .unwrap_or(false);
        if !pending || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Enqueue every known checkout under one Run before the Run is trashed or permanently deleted.
pub(super) fn retire_run_checkouts(core: &Core, run: &Run) {
    for task in core.drove.store.list_tasks(&run.id) {
        if let Some(d) = task.delivery {
            retire(core, run, &d.worktree);
        }
    }
    for w in core.drove.store.list_workers(Some(&run.id)) {
        if let Some(wt) = w.worktree {
            retire(core, run, &wt);
        }
    }
}

pub(super) fn cleanup_empty_run_dir(core: &Core, run_id: &str) {
    if !valid_run_id(run_id) {
        return;
    }
    let parent = core.drove.paths.state_dir.join("worktrees").join(run_id);
    if parent.symlink_metadata().is_ok_and(|m| !m.is_symlink() && m.is_dir()) {
        let _ = std::fs::remove_dir(&parent);
    }
}

fn disk_checkout_dirs(core: &Core) -> Vec<(String, String, bool, bool)> {
    let mut out = Vec::new();
    let root = core.drove.paths.state_dir.join("worktrees");
    if root.symlink_metadata().ok().is_none_or(|m| m.is_symlink() || !m.is_dir()) {
        return out;
    }
    let Ok(runs) = std::fs::read_dir(&root) else { return out };
    for run_entry in runs.flatten() {
        let Ok(run_type) = run_entry.file_type() else { continue };
        if run_type.is_symlink() {
            let path = run_entry.path().display().to_string();
            out.push((run_entry.file_name().to_string_lossy().into_owned(), path, true, true));
            continue;
        }
        if !run_type.is_dir() {
            continue;
        }
        let run_id = run_entry.file_name().to_string_lossy().into_owned();
        let run_path = run_entry.path();
        if run_path.join(".git").symlink_metadata().is_ok() {
            out.push((run_id, run_path.display().to_string(), false, false));
            continue;
        }
        let Ok(children) = std::fs::read_dir(&run_path) else { continue };
        for child in children.flatten() {
            let Ok(kind) = child.file_type() else { continue };
            if kind.is_dir() || kind.is_symlink() {
                out.push((
                    run_id.clone(),
                    child.path().display().to_string(),
                    kind.is_symlink(),
                    kind.is_dir() || kind.is_symlink(),
                ));
            }
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

fn orphan_reason(path: &Path, symlink: bool) -> String {
    if symlink {
        return "symlink_directory".into();
    }
    let route = path
        .file_name()
        .map(|n| path.with_file_name(format!(".{}.workspace.json", n.to_string_lossy())))
        .is_some_and(|p| p.is_file());
    if route {
        "untracked_provider_orphan".into()
    } else if marker(path).is_ok() {
        "untracked_on_disk_orphan".into()
    } else {
        "unknown_unmarked_directory".into()
    }
}

fn known_checkout_paths(core: &Core) -> Vec<(String, String)> {
    let mut known = Vec::new();
    for w in core.drove.store.list_workers(None) {
        if let Some(p) = w.worktree {
            known.push((w.run_id, p));
        }
    }
    for run in core.drove.store.list_runs() {
        for t in core.drove.store.list_tasks(&run.id) {
            if let Some(d) = t.delivery {
                known.push((run.id.clone(), d.worktree));
            }
        }
    }
    for r in core.drove.store.retired() {
        known.push((r.run_id, r.path));
    }
    known
}

fn is_known(core: &Core, known: &[(String, String)], path: &str) -> bool {
    known.iter().any(|(_, p)| same_path(p, path)) || core.drove.store.retired().iter().any(|r| same_path(&r.path, path))
}

/// Startup read-only orphan inventory: records unclaimed disk directories in the private ledger
/// so operators can see them in `h2 drove worktrees`; never deletes or mutates the directories.
pub(super) fn startup_inventory(core: &Core) {
    let known = known_checkout_paths(core);
    let mut orphans = Vec::new();
    for (run_id, path, symlink, exists) in disk_checkout_dirs(core) {
        if !exists || is_known(core, &known, &path) || same_path_under_known(&known, &path) {
            continue;
        }
        let reason = orphan_reason(Path::new(&path), symlink);
        orphans.push(OrphanCheckout { run_id, path, reason, discovered_at: now_iso() });
    }
    if let Err(e) = core.drove.store.replace_orphans(orphans) {
        eprintln!("drove: orphan inventory: {e}");
    }
}

fn same_path_under_known(known: &[(String, String)], path: &str) -> bool {
    known.iter().any(|(_, p)| path_under(path, p))
}

fn inventory(core: &Core, filter: Option<&str>) -> Value {
    let mut rows = BTreeMap::new();
    let known = known_checkout_paths(core);
    for (run_id, path, symlink, exists) in disk_checkout_dirs(core) {
        if !exists || filter.is_some_and(|id| id != run_id) {
            continue;
        }
        if is_known(core, &known, &path) || same_path_under_known(&known, &path) {
            continue;
        }
        rows.insert(
            path.clone(),
            json!({
                "runId": run_id,
                "path": path,
                "state": "orphan",
                "eligible": false,
                "reason": orphan_reason(Path::new(&path), symlink),
            }),
        );
    }
    for orphan in core.drove.store.orphans() {
        if filter.is_some_and(|id| id != orphan.run_id)
            || rows.contains_key(&orphan.path)
            || Path::new(&orphan.path).symlink_metadata().is_err()
        {
            continue;
        }
        rows.insert(
            orphan.path.clone(),
            json!({
                "runId": orphan.run_id,
                "path": orphan.path,
                "state": "orphan",
                "eligible": false,
                "reason": orphan.reason,
                "discoveredAt": orphan.discovered_at,
            }),
        );
    }
    for run in core.drove.store.list_runs() {
        if filter.is_some_and(|id| id != run.id) {
            continue;
        }
        for worker in core.drove.store.list_workers(Some(&run.id)) {
            if let Some(path) = worker.worktree {
                rows.insert(
                    path.clone(),
                    json!({
                        "runId": run.id,
                        "workerId": worker.id,
                        "path": path,
                        "state": "worker",
                        "eligible": false,
                        "held": true,
                    }),
                );
            }
        }
        for task in core.drove.store.list_tasks(&run.id) {
            let active = delivery::reserved(&task)
                || task.status == TaskStatus::Running
                || matches!(task.status, TaskStatus::Blocked | TaskStatus::AwaitingApproval)
                || task.exec_phase.is_some()
                || task.takeover.is_some();
            if active && let Some(d) = task.delivery {
                rows.insert(
                    d.worktree.clone(),
                    json!({
                        "runId": run.id,
                        "taskId": task.id,
                        "path": d.worktree,
                        "state": "reserved",
                        "eligible": false,
                        "held": true,
                    }),
                );
            }
        }
    }
    for r in core.drove.store.retired() {
        if filter.is_some_and(|id| id != r.run_id) {
            continue;
        }
        let is_held = held(core, &r.run_id, &r.path);
        let eligible = matches!(r.state.as_str(), "waiting" | "quarantined" | "retry")
            && !is_held
            && valid_path(core, &r.run_id, Path::new(&r.path));
        let mut row = json!(r);
        if let Some(obj) = row.as_object_mut() {
            obj.remove("marker");
            obj.remove("owner");
            obj.remove("recoveryId");
            obj.insert("eligible".into(), json!(eligible));
            obj.insert("held".into(), json!(is_held));
        }
        rows.insert(r.path, row);
    }
    json!({"worktrees":rows.into_values().collect::<Vec<_>>()})
}

fn public_reason(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('\\') {
        return "unspecified".into();
    }
    trimmed.chars().take(120).collect()
}

fn public_refs(refs: &[String]) -> Vec<String> {
    refs.iter().filter(|r| r.starts_with("refs/") && !r.contains('\\') && !r.contains("..")).take(8).cloned().collect()
}

fn attention_item(
    state: &str,
    run_id: &str,
    reason: &str,
    uncovered: usize,
    attempts: u32,
    next_retry_ms: u64,
    refs: &[String],
) -> Value {
    json!({
        "state": state,
        "runId": run_id,
        "reason": public_reason(reason),
        "uncoveredCount": uncovered,
        "attempts": attempts,
        "nextRetryMs": next_retry_ms,
        "recoveryRefs": public_refs(refs),
    })
}

/// In-memory checkout counts for `GET /api/health`. Never canonicalizes paths or reads the disk.
pub(super) fn health_summary(core: &Core) -> Value {
    let mut occupied = std::collections::BTreeSet::new();
    for worker in core.drove.store.list_workers(None) {
        if matches!(worker.state, WorkerState::Closed | WorkerState::Dead) {
            continue;
        }
        if let Some(path) = worker.worktree {
            occupied.insert(path);
        }
    }
    for run in core.drove.store.list_runs() {
        for task in core.drove.store.list_tasks(&run.id) {
            let active = task.delivery.is_some()
                && (delivery::reserved(&task)
                    || matches!(task.status, TaskStatus::Running | TaskStatus::Blocked | TaskStatus::AwaitingApproval)
                    || task.exec_phase.is_some()
                    || task.takeover.is_some());
            if active && let Some(record) = task.delivery {
                occupied.insert(record.worktree);
            }
        }
    }
    let mut retired_n = 0u32;
    let mut quarantined = 0u32;
    let mut retry = 0u32;
    let mut unverified = 0u32;
    let mut attention = Vec::new();
    for row in core.drove.store.retired() {
        match row.state.as_str() {
            "quarantined" => quarantined += 1,
            "retry" => retry += 1,
            "unverified" => unverified += 1,
            _ => retired_n += 1,
        }
        if matches!(row.state.as_str(), "quarantined" | "retry" | "unverified") {
            attention.push((
                match row.state.as_str() {
                    "quarantined" => 0u8,
                    "unverified" => 1,
                    _ => 3,
                },
                row.run_id.clone(),
                attention_item(
                    &row.state,
                    &row.run_id,
                    &row.reason,
                    row.uncovered.len(),
                    row.attempts,
                    row.retry_at_ms,
                    &row.refs,
                ),
            ));
        }
    }
    let orphan_rows = core.drove.store.orphans();
    let orphans = orphan_rows.len() as u32;
    for orphan in orphan_rows {
        attention.push((
            2,
            orphan.run_id.clone(),
            attention_item("orphan", &orphan.run_id, &orphan.reason, 0, 0, 0, &[]),
        ));
    }
    attention.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    attention.truncate(16);
    json!({
        "occupied": occupied.len(),
        "retired": retired_n,
        "quarantined": quarantined,
        "retry": retry,
        "unverified": unverified,
        "orphans": orphans,
        "attentionItems": attention.into_iter().map(|(_, _, item)| item).collect::<Vec<_>>(),
    })
}

pub(super) async fn report(core: &Arc<Core>, run: Option<String>, apply: bool) -> Result<Value, super::http::ApiErr> {
    if run.as_ref().is_some_and(|id| core.drove.store.get_run(id).is_none()) {
        return Err(super::http::ApiErr::new(404, "not_found", "Run not found"));
    }
    let core = core.clone();
    tokio::task::spawn_blocking(move || {
        if apply {
            sweep(&core, run.as_deref(), true)
        }
        inventory(&core, run.as_deref())
    })
    .await
    .map_err(|e| super::http::ApiErr::new(500, "worktrees", e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drove::store::OrphanCheckout;
    use crate::runtime::Core;
    use crate::worktree::UncoveredPath;
    use std::sync::Arc;

    fn entry(run_id: &str, path: &str, state: &str, reason: &str, attempts: u32, retry_at_ms: u64) -> Checkout {
        Checkout {
            run_id: run_id.into(),
            path: path.into(),
            state: state.into(),
            refs: vec!["refs/herdr2/recovery/keep".into(), path.into()],
            marker: String::new(),
            owner: None,
            base: None,
            provider_concluded: false,
            attempts,
            retry_at_ms,
            reason: reason.into(),
            last_attempt_ms: None,
            uncovered: vec![UncoveredPath { path: "/var/secret/uncovered-file".into(), reason: "ignored".into() }],
            fingerprint: None,
            recovery_id: Some(path.into()),
        }
    }

    #[test]
    fn health_summary_counts_attention_without_filesystem_paths() {
        let root = crate::test_tmp().join(format!("h2-gov-{}", crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.join("state"),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core =
            Arc::new(Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap());
        let secret = [
            "/var/secret/qt-checkout",
            "/var/secret/retry-checkout",
            "/var/secret/unverified-checkout",
            "/var/secret/waiting-checkout",
            "/var/secret/orphan-dir",
            "/var/secret/uncovered-file",
        ];
        for (path, state, reason, attempts, retry_at) in [
            (secret[0], "quarantined", "coverage_gap", 2, 0),
            (secret[1], "retry", "release_busy", 1, 5_000),
            (secret[2], "unverified", "blocked /var/secret/reason", 0, 0),
            (secret[3], "waiting", "idle", 0, 0),
        ] {
            core.drove.store.save_checkout(entry("run_a", path, state, reason, attempts, retry_at), false).unwrap();
        }
        core.drove
            .store
            .replace_orphans(vec![OrphanCheckout {
                run_id: "run_b".into(),
                path: secret[4].into(),
                reason: "untracked_on_disk_orphan".into(),
                discovered_at: "2026-01-01T00:00:00Z".into(),
            }])
            .unwrap();

        let summary = health_summary(&core);
        let text = summary.to_string();
        for path in secret {
            assert!(!text.contains(path), "{path} leaked: {text}");
        }
        assert!(!text.contains("\"path\""), "{text}");
        assert_eq!(summary["occupied"], 0);
        assert_eq!(summary["retired"], 1);
        assert_eq!(summary["quarantined"], 1);
        assert_eq!(summary["retry"], 1);
        assert_eq!(summary["unverified"], 1);
        assert_eq!(summary["orphans"], 1);
        let items = summary["attentionItems"].as_array().unwrap();
        assert_eq!(items.len(), 4, "{items:?}");
        assert_eq!(items[0]["state"], "quarantined");
        assert_eq!(items[0]["uncoveredCount"], 1);
        assert_eq!(items[0]["attempts"], 2);
        assert_eq!(items[0]["recoveryRefs"], json!(["refs/herdr2/recovery/keep"]));
        assert_eq!(items[1]["state"], "unverified");
        assert_eq!(items[1]["reason"], "unspecified");
        assert_eq!(items[2]["state"], "orphan");
        assert_eq!(items[2]["runId"], "run_b");
        assert_eq!(items[3]["state"], "retry");
        assert_eq!(items[3]["nextRetryMs"], 5_000);
        let _ = std::fs::remove_dir_all(root);
    }
}
