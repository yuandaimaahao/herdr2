//! `worktree.preflight` / `worktree.merge`: merge a session worktree back into its origin
//! checkout (fast-forward, in-worktree auto-rebase, live-session conflict delegation, safe
//! cleanup), plus the `agent.run` / `terminal.run` session-worktree spawn wrappers.

use super::*;
use crate::handoff::{Lineage, LineageKind};
use crate::worktree::rebase::{AheadCommit, MergePreflight};
use crate::worktree::session::{SessionWorktreeMode, cleanup_session_worktree_safe, prepare_session_worktree};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// agent.run / terminal.run session-worktree wrappers
// ---------------------------------------------------------------------------

/// A prepared `Session` lineage plus the original setup (exec cwd + cleanup trio).
type PreparedSession = (Lineage, crate::worktree::session::SessionWorktreeSetup);

/// Prepares session-worktree isolation: cwd moves into the worktree and the `Session`
/// lineage records the trio the merge-back RPC needs later.
async fn prepare_session(
    core: Ctx<'_>,
    requested_cwd: Option<&str>,
    mode: Option<SessionWorktreeMode>,
    worktree_name: Option<&str>,
) -> Result<Option<PreparedSession>, RpcError> {
    let Some(mode) = mode else { return Ok(None) };
    let requested = crate::exec::folder(requested_cwd, false);
    let Some(setup) = prepare_session_worktree(core.core, &requested, mode, worktree_name).await? else {
        return Ok(None);
    };
    let lineage = Lineage {
        kind: LineageKind::Session,
        parent: String::new(),
        worktree_path: Some(setup.worktree_path.clone()),
        worktree_origin: Some(setup.worktree_origin.clone()),
        worktree_branch: Some(setup.worktree_branch.clone()),
        ..Default::default()
    };
    Ok(Some((lineage, setup)))
}

/// Rolls the spawn wrapper back when the session itself fails to start: the prepared
/// worktree is empty at that point, so safe cleanup removes it.
async fn discard_failed_worktree(origin: &str, wt: &str, branch: Option<&str>) {
    let o = origin.to_string();
    let w = wt.to_string();
    let b = branch.map(str::to_string);
    let _ = tokio::task::spawn_blocking(move || {
        cleanup_session_worktree_safe(&o, Path::new(&w), b.as_deref(), false);
    })
    .await;
}

/// `agent.run` entry: prepares `--worktree` isolation, then delegates to [`super::run::agent_run`].
pub(super) async fn agent_run_prepared(core: Ctx<'_>, mut p: RunParams) -> Result<RunResult, RpcError> {
    let prepared = if p.lineage.is_none() && p.on.is_none() {
        let mode = p.worktree.take();
        let name = p.worktree_name.take();
        prepare_session(core, p.cwd.as_deref(), mode, name.as_deref()).await?
    } else {
        None
    };
    let Some((lin, setup)) = prepared else { return super::run::agent_run(core, p).await };
    let cleanup_info =
        Some((setup.worktree_origin.clone(), setup.worktree_path.clone(), setup.worktree_branch.clone()));
    p.cwd = Some(setup.exec_cwd);
    p.lineage = Some(lin);
    match super::run::agent_run(core, p).await {
        Ok(r) => Ok(r),
        Err(e) => {
            if let Some((origin, wt, branch)) = cleanup_info {
                discard_failed_worktree(&origin, &wt, Some(&branch)).await;
            }
            Err(e)
        }
    }
}

/// `terminal.run` entry: same session-worktree preparation as [`agent_run_prepared`].
pub(super) async fn terminal_run_prepared(
    core: Ctx<'_>,
    mut p: TerminalRunParams,
) -> Result<TerminalRunResult, RpcError> {
    let prepared = if p.lineage.is_none() && p.on.is_none() {
        let mode = p.worktree.take();
        let name = p.worktree_name.take();
        prepare_session(core, p.cwd.as_deref(), mode, name.as_deref()).await?
    } else {
        None
    };
    let Some((lin, setup)) = prepared else { return super::pty::terminal_run(core, p).await };
    let cleanup_info =
        Some((setup.worktree_origin.clone(), setup.worktree_path.clone(), setup.worktree_branch.clone()));
    p.cwd = Some(setup.exec_cwd);
    p.lineage = Some(lin);
    match super::pty::terminal_run(core, p).await {
        Ok(r) => Ok(r),
        Err(e) => {
            if let Some((origin, wt, branch)) = cleanup_info {
                discard_failed_worktree(&origin, &wt, Some(&branch)).await;
            }
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// worktree.preflight / worktree.merge
// ---------------------------------------------------------------------------

/// `worktree.preflight` parameters: diagnose one session target's merge-back.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreePreflightParams {
    /// Session address or name (`a7`, `t3`, a label name, or `machine/t3`).
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

/// `worktree.preflight` result.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreePreflightResult {
    pub target: String,
    pub worktree_path: String,
    pub worktree_branch: String,
    pub origin_path: String,
    /// Branch the origin checkout is currently on (the merge target).
    pub target_branch: String,
    /// Uncommitted paths inside the session worktree.
    #[serde(default)]
    pub dirty_files: Vec<String>,
    /// Commits the origin gained since the merge base (newest first).
    #[serde(default)]
    pub ahead_commits: Vec<AheadCommit>,
    /// True when the session tip can be fast-forwarded right now.
    pub can_fast_forward: bool,
    /// Full trial-merge diagnostics (overlaps and textual conflicts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight: Option<MergePreflight>,
}

/// `worktree.merge` parameters.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeMergeParams {
    /// Session address or name whose worktree merges back.
    pub target: String,
    /// Remove the worktree after a successful merge (default). A live session keeps it;
    /// close (`agent.rm` / `terminal.rm`) then GCs it.
    #[serde(default = "crate::api::worktree::default_true")]
    pub cleanup: bool,
    /// On conflicts, keep the rebase paused in the worktree and hand resolution to the
    /// live session (default). Without a live session this is ignored.
    #[serde(default = "crate::api::worktree::default_true")]
    pub auto_resolve: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

fn default_true() -> bool {
    true
}

/// `worktree.merge` result.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeMergeResult {
    pub target: String,
    /// `"merged" | "up_to_date" | "dirty_worktree" | "manual_required" | "conflict" | "conflict_delegated"`.
    pub status: String,
    pub origin_path: String,
    pub target_branch: String,
    pub worktree_branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_commit: Option<String>,
    /// True when the session branch was auto-rebased onto the origin tip before merging.
    #[serde(default)]
    pub rebased: bool,
    #[serde(default)]
    pub worktree_cleaned: bool,
    /// True when cleanup was requested but deferred because the session is still live.
    #[serde(default)]
    pub cleanup_deferred: bool,
    /// True when a conflict-resolution prompt was sent to the live session.
    #[serde(default)]
    pub prompt_sent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_ref: Option<String>,
    /// Blocking or conflicted paths, depending on the status.
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight: Option<MergePreflight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// One merge-back target resolved from the runtime registries.
struct SessionTarget {
    key: TargetKey,
    addr: String,
    origin: String,
    wt: String,
    branch: Option<String>,
    live: bool,
}

fn resolve_session_target(core: &Core, target: &str) -> Result<SessionTarget, RpcError> {
    let key = resolve_any(core, target)?;
    let st = core.lock();
    let (addr, lin, live) = match &key {
        TargetKey::Agent(id) => (
            crate::agents::address(*id),
            st.reg.agents.get(id).and_then(|a| a.lineage.clone()),
            st.reg.agents.get(id).is_some_and(crate::agents::Agent::is_live),
        ),
        TargetKey::Terminal(id) => (
            crate::terminals::address(*id),
            st.pty_reg.terminals.get(id).and_then(|t| t.lineage.clone()),
            st.pty_reg.terminals.get(id).is_some_and(crate::terminals::Terminal::is_live),
        ),
    };
    drop(st);
    let lin = lin.ok_or_else(|| {
        RpcError::invalid_params(format!("{target} has no session lineage; only sessions spawned with --worktree (or a handoff fork worktree) can merge back"))
    })?;
    let origin = lin.worktree_origin.clone().unwrap_or_default();
    let wt = lin.worktree_path.clone().unwrap_or_default();
    if origin.trim().is_empty() || wt.trim().is_empty() || !Path::new(&wt).is_dir() {
        return Err(RpcError::invalid_params(format!("{addr} has no live worktree to merge back")));
    }
    Ok(SessionTarget { key, addr, origin, wt, branch: lin.worktree_branch, live })
}

/// Marks `lineage.worktree_merged = true` on the target and persists the record.
async fn mark_worktree_merged(core: Ctx<'_>, key: &TargetKey) -> Result<(), RpcError> {
    {
        let mut st = core.lock();
        match key {
            TargetKey::Agent(id) => {
                if let Some(a) = st.reg.agents.get_mut(id)
                    && let Some(ref mut lin) = a.lineage
                {
                    lin.worktree_merged = true;
                    let lin_val = serde_json::to_value(lin).unwrap_or_default();
                    core.emit(&mut st, "lineage", *id, json!({ "lineage": lin_val }));
                }
                core.save(&st);
            }
            TargetKey::Terminal(id) => {
                if let Some(t) = st.pty_reg.terminals.get_mut(id)
                    && let Some(ref mut lin) = t.lineage
                {
                    lin.worktree_merged = true;
                    let lin_val = serde_json::to_value(lin).unwrap_or_default();
                    core.emit_pty(&mut st, "lineage", *id, json!({ "lineage": lin_val }));
                }
                core.save_pty(&st);
            }
        }
        core.changed.notify_waiters();
    }
    core.flush_saved().await?;
    Ok(())
}

fn sample(files: Vec<String>) -> Vec<String> {
    files.into_iter().take(8).collect()
}

/// Builds the conflict-resolution prompt sent to the live session.
fn delegation_prompt(
    wt: &str,
    target_branch: &str,
    ahead: &[AheadCommit],
    conflict_files: &[String],
    recovery_ref: &str,
) -> String {
    let ahead_list = if ahead.is_empty() {
        "- (unavailable)".to_string()
    } else {
        ahead
            .iter()
            .map(|c| format!("- {} {}", &c.sha[..c.sha.len().min(10)], c.subject))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "Your session worktree ({wt}) is being merged back into `{target_branch}` and hit conflicts. \
         The worktree is now mid-rebase (paused; the pre-merge tip is saved at {recovery_ref}). Resolve them now.\n\n\
         Commits already on `{target_branch}` (preserve their intent):\n{ahead_list}\n\n\
         Conflicted files:\n{}\n\n\
         Instructions:\n\
         1. Read the conflicted files and both sides' commits; resolve ONLY the conflicts so the target-branch changes and your work are both preserved. Never abort the rebase, never amend or rewrite history, never switch branches.\n\
         2. `git add` the resolved files and run `GIT_EDITOR=true git rebase --continue`; repeat until the rebase finishes.\n\
         3. Leave the worktree CLEAN on your task branch and verify your changes still work (run your usual checks).\n\
         4. Tell the user when done — they will run `h2 worktree merge` again to land it.",
        conflict_files.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n"),
    )
}

/// Read-only facts gathered for a preflight report.
struct PreflightFacts {
    target_branch: String,
    dirty: Vec<String>,
    ahead: Vec<AheadCommit>,
    can_ff: bool,
    preflight: Option<MergePreflight>,
}

pub(super) async fn worktree_preflight(
    core: Ctx<'_>,
    p: WorktreePreflightParams,
) -> Result<WorktreePreflightResult, RpcError> {
    if let Some(r) = super::pair::forward_if_remote(
        core,
        p.on.as_deref(),
        "worktree.preflight",
        serde_json::to_value(&p).unwrap_or_default(),
    )
    .await?
    {
        return Ok(r);
    }
    let t = resolve_session_target(core.core, &p.target)?;
    let origin = PathBuf::from(&t.origin);
    let wt = PathBuf::from(&t.wt);
    let facts = tokio::task::spawn_blocking(move || -> Result<PreflightFacts, String> {
        let origin_head = crate::worktree::git_head_of(&origin).unwrap_or_default();
        let session_head = crate::checkpoint::run_git_bytes(&wt, &["rev-parse", "HEAD"], &[], None)
            .map(|v| String::from_utf8_lossy(&v).trim().to_string())
            .unwrap_or_default();
        let mut dirty = crate::worktree::rebase::dirty_files_in(&wt).unwrap_or_default();
        if crate::worktree::provider::paired_supported(&origin)
            && let Ok(st) = crate::worktree::provider::paired_status(&origin, &wt)
        {
            for f in st.combined.dirty_files {
                if !dirty.contains(&f) {
                    dirty.push(f);
                }
            }
        }
        let target_branch = crate::worktree::rebase::checked_out_branch_of(&origin).unwrap_or_default();
        let merge_base = if origin_head.is_empty() || session_head.is_empty() {
            String::new()
        } else {
            crate::checkpoint::run_git_bytes(&origin, &["merge-base", &origin_head, &session_head], &[], None)
                .map(|v| String::from_utf8_lossy(&v).trim().to_string())
                .unwrap_or_default()
        };
        let can_ff = dirty.is_empty() && !merge_base.is_empty() && origin_head == merge_base;
        let preflight = if can_ff || (dirty.is_empty() && !merge_base.is_empty() && origin_head != merge_base) {
            crate::worktree::rebase::preflight_merge(&origin, &merge_base, &target_branch, &session_head).ok()
        } else {
            None
        };
        Ok(PreflightFacts {
            target_branch,
            dirty,
            ahead: preflight.as_ref().map(|pf| pf.ahead_commits.clone()).unwrap_or_default(),
            can_ff,
            preflight,
        })
    })
    .await
    .map_err(|e| RpcError::internal(format!("preflight task failed: {e}")))?
    .map_err(|e| RpcError::internal(format!("preflight failed: {e}")))?;
    Ok(WorktreePreflightResult {
        target: t.addr,
        worktree_path: t.wt,
        worktree_branch: t.branch.unwrap_or_default(),
        origin_path: t.origin,
        target_branch: facts.target_branch,
        dirty_files: facts.dirty,
        ahead_commits: facts.ahead,
        can_fast_forward: facts.can_ff,
        preflight: facts.preflight,
    })
}

pub(super) async fn worktree_merge(core: Ctx<'_>, p: WorktreeMergeParams) -> Result<WorktreeMergeResult, RpcError> {
    if let Some(r) = super::pair::forward_if_remote(
        core,
        p.on.as_deref(),
        "worktree.merge",
        serde_json::to_value(&p).unwrap_or_default(),
    )
    .await?
    {
        return Ok(r);
    }
    let t = resolve_session_target(core.core, &p.target)?;
    let origin = PathBuf::from(&t.origin);
    let wt = PathBuf::from(&t.wt);
    let tag = format!("session-{}", t.addr);

    // Step 1: the worktree itself must be committed and clean; also read target_branch off-thread.
    let probe = {
        let wt = wt.clone();
        let origin = origin.clone();
        tokio::task::spawn_blocking(move || {
            let mut dirty = crate::worktree::rebase::dirty_files_in(&wt).unwrap_or_default();
            if crate::worktree::provider::paired_supported(&origin)
                && let Ok(st) = crate::worktree::provider::paired_status(&origin, &wt)
            {
                for f in st.combined.dirty_files {
                    if !dirty.contains(&f) {
                        dirty.push(f);
                    }
                }
            }
            let head = crate::checkpoint::run_git_bytes(&wt, &["rev-parse", "HEAD"], &[], None)
                .map(|v| String::from_utf8_lossy(&v).trim().to_string())
                .unwrap_or_default();
            let target_branch = crate::worktree::rebase::checked_out_branch_of(&origin).unwrap_or_default();
            (dirty, head, target_branch)
        })
        .await
        .map_err(|e| RpcError::internal(format!("merge probe task failed: {e}")))?
    };
    let base = WorktreeMergeResult {
        target: t.addr.clone(),
        origin_path: t.origin.clone(),
        target_branch: probe.2,
        worktree_branch: t.branch.clone().unwrap_or_default(),
        ..Default::default()
    };
    if !probe.0.is_empty() {
        return Ok(WorktreeMergeResult {
            status: "dirty_worktree".into(),
            files: sample(probe.0),
            hint: Some(format!(
                "commit the changes in the session worktree first (`git -C {} add -A && git -C {} commit -m \"wip\"`), then run `h2 worktree merge {}` again",
                t.wt, t.wt, t.addr
            )),
            ..base
        });
    }

    // Steps 2-8: the git-only merge-back engine.
    let auto_delegate = p.auto_resolve && t.live;
    let outcome = {
        let origin = origin.clone();
        let wt = wt.clone();
        let branch = t.branch.clone();
        tokio::task::spawn_blocking(move || {
            crate::worktree::session::merge_session_worktree(&origin, &wt, branch.as_deref(), &tag, auto_delegate)
        })
        .await
        .map_err(|e| RpcError::internal(format!("merge task failed: {e}")))?
        .map_err(|e| RpcError::internal(format!("merge failed: {e}")))?
    };
    match outcome {
        crate::worktree::session::SessionMergeOutcome::UpToDate => {
            mark_worktree_merged(core, &t.key).await?;
            let (worktree_cleaned, cleanup_deferred) = cleanup_after_merge(&origin, &t, p.cleanup).await;
            Ok(WorktreeMergeResult { status: "up_to_date".into(), worktree_cleaned, cleanup_deferred, ..base })
        }
        crate::worktree::session::SessionMergeOutcome::Merged { landed_commit, rebased, recovery_ref } => {
            mark_worktree_merged(core, &t.key).await?;
            let (worktree_cleaned, cleanup_deferred) = cleanup_after_merge(&origin, &t, p.cleanup).await;
            Ok(WorktreeMergeResult {
                status: "merged".into(),
                landed_commit: Some(landed_commit),
                rebased,
                recovery_ref,
                worktree_cleaned,
                cleanup_deferred,
                hint: Some(format!("session worktree merged; `{}` now contains the session's commits", t.origin)),
                ..base
            })
        }
        crate::worktree::session::SessionMergeOutcome::ManualRequired { files, reason } => Ok(WorktreeMergeResult {
            status: "manual_required".into(),
            files,
            reason: Some(reason),
            hint: Some("commit or move the blocking changes aside, then run `h2 worktree merge` again".into()),
            ..base
        }),
        crate::worktree::session::SessionMergeOutcome::Conflict { files, preflight, recovery_ref, .. } => {
            let ahead = preflight.ahead_commits.clone();
            if let Some(recovery_ref) = recovery_ref {
                let prompt = delegation_prompt(&t.wt, &base.target_branch, &ahead, &files, &recovery_ref);
                let sent = match &t.key {
                    TargetKey::Agent(id) => core.core.send(*id, &prompt, false, None, None).await.is_ok(),
                    TargetKey::Terminal(id) => core.core.pty_send(*id, &prompt, false, None).await.is_ok(),
                };
                Ok(WorktreeMergeResult {
                    status: "conflict_delegated".into(),
                    prompt_sent: sent,
                    recovery_ref: Some(recovery_ref),
                    files,
                    preflight: Some(preflight),
                    hint: Some(format!(
                        "the live session was asked to resolve the conflicts in its worktree; when it finishes, run `h2 worktree merge {}` again",
                        t.addr
                    )),
                    ..base
                })
            } else {
                Ok(WorktreeMergeResult {
                    status: "conflict".into(),
                    files,
                    preflight: Some(preflight),
                    hint: Some(
                        "resolve the conflicts in the session worktree (it is untouched), or rerun `h2 worktree merge` while the session is live to delegate resolution".into(),
                    ),
                    ..base
                })
            }
        }
    }
}

/// Post-merge cleanup policy: only a closed target is removed; a live one defers cleanup to
/// `agent.rm` / `terminal.rm`.
async fn cleanup_after_merge(origin: &Path, t: &SessionTarget, cleanup: bool) -> (bool, bool) {
    if !cleanup {
        return (false, false);
    }
    if t.live {
        return (false, true);
    }
    let o = origin.to_path_buf();
    let w = t.wt.clone();
    let b = t.branch.clone();
    let removed = tokio::task::spawn_blocking(move || {
        cleanup_session_worktree_safe(&o.to_string_lossy(), Path::new(&w), b.as_deref(), true)
    })
    .await
    .unwrap_or(false);
    (removed, false)
}
