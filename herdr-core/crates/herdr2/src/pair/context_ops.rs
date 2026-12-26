//! Main-initiated sub-agent context clear and compact.
//! Slash-command choice is pure; process IO stays in the async methods.

use super::live_status::inspect_live_pty_screen;
use super::resume;
use super::types::*;
use super::{PairRuntime, is_sub_target_live, parse_sub_target, resolve_main_target, terminate_sub_targets};
use crate::acp::commands::{detect_agent_kind, known_builtin_commands};
use crate::acp::proto::AcpAvailableCommand;
use crate::rpc::RpcError;
use crate::runtime::{Core, TargetKey, now_ms};
use crate::wait::WaitSpec;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_TIMEOUT_SECS: f64 = 120.0;
const AUTO_CONTEXT_TIMEOUT_SECS: u64 = 30;
const CONTEXT_PRESSURE_PCT: u64 = 65;
const CROSS_MODULE_COMPACT_PCT: u64 = 35;
const NEW_TASK_CLEAR_PCT: u64 = 25;
const HIGH_FALLBACK_TOKENS: u64 = 120_000;
const CROSS_MODULE_FALLBACK_TOKENS: u64 = 40_000;
const NEW_TASK_FALLBACK_TOKENS: u64 = 28_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutoContextGoal {
    Clear,
    CompactOrClear,
}

/// Pure policy deciding whether Core should automatically compact or clear worker context at a
/// clean task boundary (`pair merge` completion or before a fresh non-rework `pair dispatch`).
pub(crate) fn decide_auto_context_policy(
    used: u64,
    size: u64,
    is_after_merge: bool,
    is_new_task: bool,
    is_cross_module: bool,
) -> Option<AutoContextGoal> {
    if used == 0 {
        return None;
    }
    let high_pressure = context_is_high(used, size) || (size == 0 && used >= HIGH_FALLBACK_TOKENS);
    if high_pressure {
        return Some(if is_new_task { AutoContextGoal::Clear } else { AutoContextGoal::CompactOrClear });
    }
    if !is_after_merge {
        let new_task_stale = (size > 0 && used.saturating_mul(100) >= size.saturating_mul(NEW_TASK_CLEAR_PCT))
            || used >= NEW_TASK_FALLBACK_TOKENS;
        if is_new_task && new_task_stale {
            return Some(AutoContextGoal::Clear);
        }
        let cross_mod_stale = (size > 0 && used.saturating_mul(100) >= size.saturating_mul(CROSS_MODULE_COMPACT_PCT))
            || used >= CROSS_MODULE_FALLBACK_TOKENS;
        if is_cross_module && cross_mod_stale {
            return Some(AutoContextGoal::CompactOrClear);
        }
    }
    None
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairClearParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// Seconds to wait for an in-place CLI clear to settle (1–600). Default 120.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairContextTokens {
    pub used: u64,
    pub size: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairClearResult {
    pub main_addr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_addr: Option<String>,
    pub cleared: bool,
    /// `"in_place"` | `"restarted_fallback"` | `"already_idle"`.
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_before: Option<PairContextTokens>,
    pub status: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairCompactParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairCompactResult {
    pub main_addr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_addr: Option<String>,
    pub compacted: bool,
    pub supported: bool,
    /// `"in_place"` | `"unsupported"` | `"not_running"`.
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_before: Option<PairContextTokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_after: Option<PairContextTokens>,
    pub status: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClearChoice {
    Idle,
    InPlace,
    Restart,
}

/// `running` is a live process. ACP never clears in place: a slash prompt would keep the daemon transcript.
pub(crate) fn decide_clear(running: bool, kind: PairSubKind, command: Option<&str>) -> ClearChoice {
    if !running {
        ClearChoice::Idle
    } else if kind == PairSubKind::Cli && command.is_some() {
        ClearChoice::InPlace
    } else {
        ClearChoice::Restart
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompactChoice {
    NotRunning,
    Unsupported,
    InPlace,
}

pub(crate) fn decide_compact(running: bool, command: Option<&str>) -> CompactChoice {
    if !running {
        CompactChoice::NotRunning
    } else if command.is_none() {
        CompactChoice::Unsupported
    } else {
        CompactChoice::InPlace
    }
}

pub(crate) fn compact_unsupported_diagnostics(spec: &PairSubSpec) -> (String, String) {
    let reason = if !spec.argv.is_empty() {
        "custom_command_has_no_compact".to_string()
    } else if !spec.agent.trim().is_empty() {
        format!("unsupported_preset:{}", spec.agent.trim())
    } else {
        "unsupported_worker".to_string()
    };
    let kind = spec.kind.as_str();
    let agent = spec.agent.trim();
    let label = if agent.is_empty() { kind.to_string() } else { format!("{agent} ({kind})") };
    let hint = format!("{label} has no compact command; use `h2 pair clear` to drop its context");
    (reason, hint)
}

pub(crate) fn context_not_reduced(before: Option<&PairContextTokens>, after: Option<&PairContextTokens>) -> bool {
    match (before, after) {
        (Some(before), Some(after)) => before.used > 0 && after.used > 0 && after.used >= before.used,
        _ => false,
    }
}

pub(crate) fn context_command(catalog: &[AcpAvailableCommand], names: &[&str], focus: Option<&str>) -> Option<String> {
    let hit = names
        .iter()
        .find_map(|name| catalog.iter().find(|cmd| cmd.name.eq_ignore_ascii_case(name)).map(|cmd| cmd.name.as_str()))?;
    Some(match focus.map(str::trim).filter(|s| !s.is_empty()) {
        Some(focus) => format!("/{hit} {focus}"),
        None => format!("/{hit}"),
    })
}

/// Live ACP `available_commands` win when present. Otherwise only a known preset's built-ins apply.
pub(crate) fn command_catalog(agent: &str, argv: &[String], live: &[AcpAvailableCommand]) -> Vec<AcpAvailableCommand> {
    if !live.is_empty() {
        return live.to_vec();
    }
    let preset = (!agent.trim().is_empty()).then_some(agent);
    let kind = detect_agent_kind(preset, argv, None);
    known_builtin_commands(&kind).unwrap_or_default()
}

pub(crate) fn tokens_from(used: u64, size: u64) -> Option<PairContextTokens> {
    (used > 0 || size > 0).then_some(PairContextTokens { used, size })
}

pub(crate) fn context_is_high(used: u64, size: u64) -> bool {
    size > 0 && used.saturating_mul(100) >= size.saturating_mul(CONTEXT_PRESSURE_PCT)
}

/// Drops stored sub-agent resume and context counters. Does not touch reviewer, tasks, history, or the checkout.
pub(crate) fn wipe_stored_sub_context(state: &Path, b: &mut PairBinding) {
    resume::clear_sub_resume(state, b);
    b.context_synced = false;
    b.last_synced_main_turn = 0;
    b.total_usage.context_used = 0;
    b.updated_ms = now_ms();
}

/// Forget the worker address and its stored context. Reviewer and task records stay.
pub(crate) fn detach_sub_only(state: &Path, b: &mut PairBinding) {
    b.sub_addr = None;
    wipe_stored_sub_context(state, b);
}

fn parse_timeout(raw: Option<f64>) -> Result<Duration, RpcError> {
    let secs = raw.unwrap_or(DEFAULT_TIMEOUT_SECS);
    if !secs.is_finite() || !(1.0..=600.0).contains(&secs) {
        return Err(RpcError::invalid_params("timeout must be between 1 and 600 seconds"));
    }
    Ok(Duration::from_secs_f64(secs))
}

fn clean_focus(raw: Option<&str>) -> Result<Option<String>, RpcError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
    if raw.chars().any(|c| c.is_control() && !c.is_whitespace()) {
        return Err(RpcError::invalid_params("focus contains control characters"));
    }
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(Some(flat.chars().take(240).collect()))
}

fn clip_text(raw: &str, max_chars: usize) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let clipped: String = text.chars().take(max_chars).collect();
    Some(clipped)
}

impl PairRuntime {
    fn try_lock_idle(&self, main_addr: &str) -> Result<tokio::sync::OwnedMutexGuard<()>, RpcError> {
        self.dispatch_lock_for(main_addr).try_lock_owned().map_err(|_| {
            RpcError::invalid_params("a pair dispatch is in progress; wait for it to finish or use `h2 pair reset`")
        })
    }

    fn binding_snap(&self, main_addr: &str) -> Result<PairBinding, RpcError> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).state.bindings.get(main_addr).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("{main_addr} has no paired sub-agent"), "run `h2 pair bind` first")
        })
    }

    fn reject_if_busy(b: &PairBinding) -> Result<(), RpcError> {
        if b.status == PairStatus::Dispatching || b.active_dispatch_id.is_some() {
            Err(RpcError::invalid_params(
                "pair clear/compact cannot run during an active dispatch; wait or use `h2 pair reset`",
            ))
        } else {
            Ok(())
        }
    }

    fn live_sub(core: &Core, b: &PairBinding) -> Option<TargetKey> {
        let tk = parse_sub_target(b.sub_addr.as_deref()?)?;
        let kind_ok = matches!(
            (b.spec.kind, tk),
            (PairSubKind::Acp, TargetKey::Agent(_)) | (PairSubKind::Cli, TargetKey::Terminal(_))
        );
        if !kind_ok {
            return None;
        }
        let custom = !b.spec.argv.is_empty();
        is_sub_target_live(&core.lock(), tk, custom).then_some(tk)
    }

    fn catalog_for(core: &Core, b: &PairBinding, live: Option<TargetKey>) -> Vec<AcpAvailableCommand> {
        let advertised = if let Some(TargetKey::Agent(id)) = live {
            core.lock().reg.agents.get(&id).map(|a| a.available_commands.clone()).unwrap_or_default()
        } else {
            Vec::new()
        };
        command_catalog(&b.spec.agent, &b.spec.argv, &advertised)
    }

    fn observe(core: &Core, b: &PairBinding, live: Option<TargetKey>) -> Option<PairContextTokens> {
        let measured = live.and_then(|tk| {
            let st = core.lock();
            match tk {
                TargetKey::Agent(id) => st.reg.agents.get(&id).and_then(|a| a.context_usage).map(|c| (c.used, c.size)),
                TargetKey::Terminal(id) => inspect_live_pty_screen(&st, id).1.map(|c| (c.used, c.size)),
            }
        });
        let (used, size) = measured.unwrap_or((b.total_usage.context_used, b.total_usage.context_size));
        tokens_from(used, size)
    }

    /// Persists the wipe before any process kill so a child-exit handler cannot re-harvest `sub_resume`.
    fn persist_wipe(&self, core: &Core, main_addr: &str, detach: bool) -> Option<PairBinding> {
        let state = core.paths.state.clone();
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let b = inner.state.bindings.get_mut(main_addr)?;
        if detach {
            detach_sub_only(&state, b);
        } else {
            wipe_stored_sub_context(&state, b);
        }
        let snap = b.clone();
        self.persist_state_locked(&inner.state);
        Some(snap)
    }

    fn remember_context(&self, core: &Core, main_addr: &str, after: &PairContextTokens) {
        if after.used == 0 && after.size == 0 {
            return;
        }
        self.update_binding_state(core, main_addr, |b| {
            b.total_usage.context_used = after.used;
            b.total_usage.context_size = after.size;
            b.updated_ms = now_ms();
        });
    }

    pub async fn clear(&self, core: &Arc<Core>, p: PairClearParams) -> Result<PairClearResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let _guard = self.try_lock_idle(&main_addr)?;
        let timeout = parse_timeout(p.timeout)?;
        self.execute_clear_locked(core, main_addr, timeout).await
    }

    pub(super) async fn execute_clear_locked(
        &self,
        core: &Core,
        main_addr: String,
        timeout: Duration,
    ) -> Result<PairClearResult, RpcError> {
        let snap = self.binding_snap(&main_addr)?;
        Self::reject_if_busy(&snap)?;
        let live = Self::live_sub(core, &snap);
        let before = Self::observe(core, &snap, live);
        let catalog = Self::catalog_for(core, &snap, live);
        let command = context_command(&catalog, &["clear", "new"], None);
        let sub_addr = snap.sub_addr.clone();
        let status = snap.status.as_str().to_string();
        let choice = decide_clear(live.is_some(), snap.spec.kind, command.as_deref());
        let (mode, sent, reason, updated) = match choice {
            ClearChoice::Idle => {
                let updated = self.persist_wipe(core, &main_addr, sub_addr.is_some());
                ("already_idle", None, None, updated)
            }
            ClearChoice::Restart => {
                let reason = if snap.spec.kind == PairSubKind::Acp {
                    "ACP workers keep their transcript across a slash prompt, so only the worker process was restarted"
                } else {
                    "this CLI has no in-place clear or new command, so only the worker process was restarted"
                };
                let updated = self.persist_wipe(core, &main_addr, true);
                if let (Some(tk), Some(core_arc)) = (live, core.arc()) {
                    terminate_sub_targets(&core_arc, &[tk], true).await;
                }
                ("restarted_fallback", None, Some(reason.to_string()), updated)
            }
            ClearChoice::InPlace => {
                let cmd = command.clone().unwrap_or_default();
                let TargetKey::Terminal(tid) = live.expect("in-place clear is a live CLI") else {
                    return Err(RpcError::internal("in-place clear requires a CLI worker"));
                };
                match drive_cli(core, tid, &cmd, timeout).await {
                    Ok(()) => {
                        let updated = self.persist_wipe(core, &main_addr, false);
                        ("in_place", Some(cmd), None, updated)
                    }
                    Err(err) => {
                        let updated = self.persist_wipe(core, &main_addr, true);
                        if let (Some(tk), Some(core_arc)) = (live, core.arc()) {
                            terminate_sub_targets(&core_arc, &[tk], true).await;
                        }
                        ("restarted_fallback", Some(cmd), Some(err), updated)
                    }
                }
            }
        };
        if let Some(updated) = &updated {
            super::sync_main_labels(core, &main_addr, Some(updated));
            self.notify_change(core);
        }
        Ok(PairClearResult {
            main_addr,
            sub_addr: updated.and_then(|b| b.sub_addr),
            cleared: true,
            mode: mode.into(),
            command: sent,
            fallback_reason: reason,
            context_before: before,
            status,
        })
    }

    pub async fn compact(&self, core: &Arc<Core>, p: PairCompactParams) -> Result<PairCompactResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), false)?;
        let _guard = self.try_lock_idle(&main_addr)?;
        let timeout = parse_timeout(p.timeout)?;
        let focus = clean_focus(p.focus.as_deref())?;
        self.execute_compact_locked(core, main_addr, focus, timeout).await
    }

    pub(super) async fn execute_compact_locked(
        &self,
        core: &Core,
        main_addr: String,
        focus: Option<String>,
        timeout: Duration,
    ) -> Result<PairCompactResult, RpcError> {
        let snap = self.binding_snap(&main_addr)?;
        Self::reject_if_busy(&snap)?;
        let live = Self::live_sub(core, &snap);
        let before = Self::observe(core, &snap, live);
        let status = snap.status.as_str().to_string();
        let sub_addr = snap.sub_addr.clone();
        let catalog = Self::catalog_for(core, &snap, live);
        let command = context_command(&catalog, &["compact"], focus.as_deref());
        match decide_compact(live.is_some(), command.as_deref()) {
            CompactChoice::NotRunning => Ok(PairCompactResult {
                main_addr,
                sub_addr,
                compacted: false,
                supported: false,
                mode: "not_running".into(),
                reason: Some("worker_not_running".into()),
                hint: Some("the worker is not running; dispatch once or use `h2 pair clear` after it is up".into()),
                context_before: before,
                status,
                ..PairCompactResult::default()
            }),
            CompactChoice::Unsupported => {
                let (reason, hint) = compact_unsupported_diagnostics(&snap.spec);
                Ok(PairCompactResult {
                    main_addr,
                    sub_addr,
                    compacted: false,
                    supported: false,
                    mode: "unsupported".into(),
                    reason: Some(reason),
                    hint: Some(hint),
                    context_before: before,
                    status,
                    ..PairCompactResult::default()
                })
            }
            CompactChoice::InPlace => {
                let cmd = command.clone().unwrap_or_default();
                let turn = match live.expect("compact in place needs a live worker") {
                    TargetKey::Agent(id) => {
                        let cursor = super::acp_turn::acp_transcript_cursor(core, id);
                        match core.send(id, &cmd, false, None, None).await {
                            Ok(sent) => {
                                let wait = core
                                    .wait(
                                        TargetKey::Agent(id),
                                        WaitSpec {
                                            output: None,
                                            timeout: Some(timeout),
                                            after_turn: Some(sent.after_turn),
                                        },
                                        None,
                                    )
                                    .await;
                                settle_wait("compact", wait.ended, wait.status.as_deref(), &wait.reason).map(|()| {
                                    clip_text(
                                        &super::acp_turn::extract_acp_turn_slice(core, id, cursor, sent.turn).0,
                                        240,
                                    )
                                })
                            }
                            Err(err) => Err(err.message),
                        }
                    }
                    TargetKey::Terminal(id) => match core.pty_send(id, &cmd, false, None).await {
                        Ok(sent) => {
                            let wait = core
                                .wait(
                                    TargetKey::Terminal(id),
                                    WaitSpec { output: None, timeout: Some(timeout), after_turn: Some(sent.turn) },
                                    None,
                                )
                                .await;
                            settle_wait("compact", wait.ended, wait.status.as_deref(), &wait.reason).map(|()| {
                                let st = core.lock();
                                clip_text(&inspect_live_pty_screen(&st, id).0.unwrap_or_default(), 240)
                            })
                        }
                        Err(err) => Err(err.message),
                    },
                };
                let after = Self::observe(core, &self.binding_snap(&main_addr).unwrap_or(snap), live);
                if let Some(after) = &after {
                    self.remember_context(core, &main_addr, after);
                }
                let reduced = context_not_reduced(before.as_ref(), after.as_ref());
                let (compacted, summary, reason, hint) = match turn {
                    Ok(summary) if reduced => (
                        true,
                        summary,
                        Some("no_context_reduction_observed".into()),
                        Some("worker ran /compact without reducing reported token usage; run `h2 pair clear` after merging if context stays high".into()),
                    ),
                    Ok(summary) => (true, summary, None, None),
                    Err(reason) => (
                        false,
                        None,
                        Some(reason),
                        Some("use `h2 pair clear` to reset worker context, or retry with a larger `--timeout`".into()),
                    ),
                };
                Ok(PairCompactResult {
                    main_addr,
                    sub_addr,
                    compacted,
                    supported: true,
                    mode: "in_place".into(),
                    command: Some(cmd),
                    summary,
                    reason,
                    hint,
                    context_before: before,
                    context_after: after,
                    status,
                })
            }
        }
    }

    async fn run_auto_goal(
        &self,
        core: &Core,
        main_addr: &str,
        goal: AutoContextGoal,
        focus: Option<String>,
    ) -> Option<String> {
        let timeout = Duration::from_secs(AUTO_CONTEXT_TIMEOUT_SECS);
        match goal {
            AutoContextGoal::Clear => self
                .execute_clear_locked(core, main_addr.to_string(), timeout)
                .await
                .ok()
                .filter(|r| r.cleared)
                .map(|_| "cleared".to_string()),
            AutoContextGoal::CompactOrClear => {
                if let Ok(res) = self.execute_compact_locked(core, main_addr.to_string(), focus, timeout).await
                    && res.compacted
                    && !context_not_reduced(res.context_before.as_ref(), res.context_after.as_ref())
                {
                    return Some("compacted".to_string());
                }
                self.execute_clear_locked(core, main_addr.to_string(), timeout)
                    .await
                    .ok()
                    .filter(|r| r.cleared)
                    .map(|_| "cleared".to_string())
            }
        }
    }

    /// Runs automatic worker-context governance right after a successful `pair merge` / `merged`
    /// while the caller still holds `dispatch_lock_for(main_addr)`.
    pub(super) async fn auto_govern_context_after_merge(&self, core: &Core, main_addr: &str) -> Option<String> {
        let snap = self.binding_snap(main_addr).ok()?;
        if Self::reject_if_busy(&snap).is_err() {
            return None;
        }
        let live = Self::live_sub(core, &snap);
        if live.is_none() && snap.sub_addr.is_none() {
            return None;
        }
        let obs = Self::observe(core, &snap, live)?;
        let goal = decide_auto_context_policy(obs.used, obs.size, true, false, false)?;
        let focus = super::interface_snap::compact_focus_hint(snap.last_slice_snapshot.as_ref(), None);
        self.run_auto_goal(core, main_addr, goal, focus).await
    }

    /// Runs automatic worker-context governance right before a fresh non-rework `pair dispatch`
    /// while the caller already holds `dispatch_lock_for(main_addr)`.
    pub(super) async fn auto_govern_context_before_dispatch(
        &self,
        core: &Core,
        main_addr: &str,
        p: &PairDispatchParams,
    ) -> Option<String> {
        let snap = self.binding_snap(main_addr).ok()?;
        if Self::reject_if_busy(&snap).is_err() {
            return None;
        }
        let live = Self::live_sub(core, &snap);
        if live.is_none() && snap.sub_addr.is_none() {
            return None;
        }
        let obs = Self::observe(core, &snap, live)?;
        let cross_mod = snap
            .last_slice_snapshot
            .as_ref()
            .is_some_and(|s| super::interface_snap::is_cross_module_switch(&s.module_prefixes, &p.files_hint));
        let goal = decide_auto_context_policy(obs.used, obs.size, false, p.new_task, cross_mod)?;
        let next_label = p.title.as_deref().or_else(|| p.task.lines().next());
        let focus = super::interface_snap::compact_focus_hint(snap.last_slice_snapshot.as_ref(), next_label);
        self.run_auto_goal(core, main_addr, goal, focus).await
    }
}

fn settle_wait(op: &str, ended: bool, status: Option<&str>, reason: &str) -> Result<(), String> {
    if ended && status == Some("idle") {
        Ok(())
    } else {
        Err(format!("{op} did not settle ({reason}, status={})", status.unwrap_or("unknown")))
    }
}

async fn drive_cli(core: &Core, tid: u32, cmd: &str, timeout: Duration) -> Result<(), String> {
    let sent = core.pty_send(tid, cmd, false, None).await.map_err(|e| e.message)?;
    let wait = core
        .wait(
            TargetKey::Terminal(tid),
            WaitSpec { output: None, timeout: Some(timeout), after_turn: Some(sent.turn) },
            None,
        )
        .await;
    settle_wait("clear", wait.ended, wait.status.as_deref(), &wait.reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(name: &str) -> AcpAvailableCommand {
        AcpAvailableCommand { name: name.into(), description: String::new(), input_hint: None, source: None }
    }

    #[test]
    fn resolves_clear_and_compact_per_preset_and_live_list() {
        let claude = command_catalog("claude", &[], &[]);
        assert_eq!(context_command(&claude, &["clear", "new"], None).as_deref(), Some("/clear"));
        assert_eq!(
            context_command(&claude, &["compact"], Some("keep the tests")).as_deref(),
            Some("/compact keep the tests")
        );
        let codex = command_catalog("codex", &[], &[]);
        assert_eq!(context_command(&codex, &["clear", "new"], None).as_deref(), Some("/new"));
        assert_eq!(context_command(&codex, &["compact"], None).as_deref(), Some("/compact"));
        let grok = command_catalog("grok", &[], &[]);
        assert!(context_command(&grok, &["clear", "new"], None).is_none());
        assert!(context_command(&grok, &["compact"], None).is_some());
        assert!(command_catalog("", &["python3".into(), "custom.py".into()], &[]).is_empty());
        let live = vec![cmd("compact")];
        let only_live = command_catalog("claude", &[], &live);
        assert!(context_command(&only_live, &["clear", "new"], None).is_none());
        assert_eq!(context_command(&only_live, &["compact"], Some("api")).as_deref(), Some("/compact api"));
    }

    #[test]
    fn clear_and_compact_choices_follow_plane_and_support() {
        assert_eq!(decide_clear(false, PairSubKind::Cli, Some("/clear")), ClearChoice::Idle);
        assert_eq!(decide_clear(true, PairSubKind::Cli, Some("/clear")), ClearChoice::InPlace);
        assert_eq!(decide_clear(true, PairSubKind::Cli, None), ClearChoice::Restart);
        assert_eq!(decide_clear(true, PairSubKind::Acp, Some("/clear")), ClearChoice::Restart);
        assert_eq!(decide_compact(false, Some("/compact")), CompactChoice::NotRunning);
        assert_eq!(decide_compact(true, None), CompactChoice::Unsupported);
        assert_eq!(decide_compact(true, Some("/compact")), CompactChoice::InPlace);

        // Policy-based automatic worker context governance:
        assert_eq!(decide_auto_context_policy(0, 200_000, true, false, false), None);
        assert_eq!(decide_auto_context_policy(50_000, 200_000, true, false, false), None);
        assert_eq!(
            decide_auto_context_policy(135_000, 200_000, true, false, false),
            Some(AutoContextGoal::CompactOrClear)
        );
        assert_eq!(decide_auto_context_policy(60_000, 200_000, false, true, false), Some(AutoContextGoal::Clear));
        assert_eq!(
            decide_auto_context_policy(80_000, 200_000, false, false, true),
            Some(AutoContextGoal::CompactOrClear)
        );
        assert_eq!(decide_auto_context_policy(20_000, 200_000, false, false, true), None);
        let clear_err = settle_wait("clear", false, Some("working"), "timeout").unwrap_err();
        assert!(clear_err.starts_with("clear did not settle"), "{clear_err}");
        let compact_err = settle_wait("compact", false, None, "timeout").unwrap_err();
        assert!(compact_err.starts_with("compact did not settle"), "{compact_err}");
        assert!(context_is_high(65, 100));
        assert!(!context_is_high(64, 100));
        assert!(!context_is_high(10, 0));
    }

    #[test]
    fn unsupported_compact_reports_specific_reason_and_hint() {
        let base: PairSubSpec = serde_json::from_value(serde_json::json!({"agent": ""})).unwrap();
        let (reason, hint) = compact_unsupported_diagnostics(&base);
        assert_eq!(reason, "unsupported_worker");
        assert!(hint.contains("cli") && hint.contains("h2 pair clear"), "{hint}");
        let preset = PairSubSpec { agent: "grok".into(), ..base.clone() };
        let (reason, hint) = compact_unsupported_diagnostics(&preset);
        assert_eq!(reason, "unsupported_preset:grok");
        assert!(hint.contains("grok") && hint.contains("h2 pair clear"), "{hint}");
        let custom = PairSubSpec { agent: "grok".into(), argv: vec!["custom".into()], ..base };
        let (reason, hint) = compact_unsupported_diagnostics(&custom);
        assert_eq!(reason, "custom_command_has_no_compact");
        assert!(hint.contains("cli") && hint.contains("h2 pair clear"), "{hint}");
    }

    #[test]
    fn context_reduction_requires_both_reported_usage_and_actual_drop() {
        let t = |used| PairContextTokens { used, size: 100 };
        assert!(!context_not_reduced(None, Some(&t(10))));
        assert!(!context_not_reduced(Some(&t(0)), Some(&t(10))));
        assert!(!context_not_reduced(Some(&t(10)), Some(&t(0))));
        assert!(context_not_reduced(Some(&t(10)), Some(&t(10))));
        assert!(context_not_reduced(Some(&t(10)), Some(&t(20))));
        assert!(!context_not_reduced(Some(&t(20)), Some(&t(10))));
    }

    #[test]
    fn detach_drops_only_the_worker_context() {
        let root = crate::test_tmp().join(format!("pair-ctx-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&root).unwrap();
        let mut b: PairBinding = serde_json::from_value(serde_json::json!({
            "mainAddr": "t1", "cwd": "/tmp", "spec": {"agent": "codex", "kind": "cli"},
            "boundMs": 1, "updatedMs": 1, "subAddr": "t9", "reviewerAddr": "a3",
            "activeWorktree": "/tmp/wt", "contextSynced": true, "lastSyncedMainTurn": 4,
            "totalUsage": {"contextUsed": 90, "contextSize": 100},
            "tasks": {"dp1": {"taskId": "dp1", "title": "keep", "originalGoal": "keep", "version": 0, "createdMs": 1, "updatedMs": 1}},
            "history": [{"id": "dp1", "status": "pending", "createdMs": 1, "elapsedMs": 0, "taskTitle": "keep", "task": "keep", "summary": "keep"}]
        }))
        .unwrap();
        b.sub_resume = Some(resume::PairSubResume { agent: "codex".into(), ..resume::PairSubResume::default() });
        let reviewer = b.reviewer_addr.clone();
        let tasks = b.tasks.clone();
        let history = b.history.clone();
        let worktree = b.active_worktree.clone();
        detach_sub_only(&root, &mut b);
        assert!(b.sub_addr.is_none());
        assert!(b.sub_resume.is_none());
        assert!(!b.context_synced);
        assert_eq!(b.last_synced_main_turn, 0);
        assert_eq!(b.total_usage.context_used, 0);
        assert_eq!(b.reviewer_addr, reviewer);
        assert_eq!(b.tasks, tasks);
        assert_eq!(b.history, history);
        assert_eq!(b.active_worktree, worktree);
        let _ = std::fs::remove_dir_all(root);
    }

    fn started() -> (std::path::PathBuf, Arc<Core>, String) {
        let root = crate::test_tmp().join(format!("pair-ops-{}", crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.clone(),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
        let main = {
            let mut st = core.lock();
            let id = st
                .reg
                .create(
                    crate::agents::NewAgent {
                        argv: vec!["main".into()],
                        cwd: root.to_string_lossy().into(),
                        keep: true,
                        ..Default::default()
                    },
                    1,
                )
                .unwrap();
            st.reg.agents[&id].address.clone()
        };
        (root, core, main)
    }

    fn insert(core: &Core, main: &str, extra: serde_json::Value) {
        let mut body = serde_json::json!({
            "mainAddr": main, "cwd": "/tmp", "spec": {"agent": "claude"}, "boundMs": 1, "updatedMs": 1
        });
        if let (Some(dst), Some(src)) = (body.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        let b = serde_json::from_value::<PairBinding>(body).unwrap();
        core.pair.inner.lock().unwrap().state.bindings.insert(main.to_string(), b);
    }

    #[tokio::test]
    async fn clear_rejects_active_dispatch_and_idles_without_a_worker() {
        let (root, core, main) = started();
        insert(
            &core,
            &main,
            serde_json::json!({"status": "dispatching", "activeDispatchId": "dp1", "reviewerAddr": "a9"}),
        );
        let err = core
            .pair
            .clear(&core, PairClearParams { main: Some(main.clone()), ..Default::default() })
            .await
            .unwrap_err();
        assert_eq!(err.kind, "invalid_params");
        assert_eq!(core.pair.inner.lock().unwrap().state.bindings[&main].reviewer_addr.as_deref(), Some("a9"));

        insert(
            &core,
            &main,
            serde_json::json!({
                "subAddr": "a404", "reviewerAddr": "a9", "activeWorktree": "/tmp/wt",
            "tasks": {"dp1": {"taskId": "dp1", "title": "t", "originalGoal": "t", "version": 0, "createdMs": 1, "updatedMs": 1}},
            "history": [{"id": "dp1", "status": "pending", "createdMs": 1, "elapsedMs": 0, "taskTitle": "t", "task": "t", "summary": "t"}],
                "contextSynced": true, "totalUsage": {"contextUsed": 40, "contextSize": 100}
            }),
        );
        {
            let mut inner = core.pair.inner.lock().unwrap();
            inner.state.bindings.get_mut(&main).unwrap().sub_resume =
                Some(resume::PairSubResume { agent: "claude".into(), ..Default::default() });
        }
        let cleared =
            core.pair.clear(&core, PairClearParams { main: Some(main.clone()), ..Default::default() }).await.unwrap();
        assert!(cleared.cleared);
        assert_eq!(cleared.mode, "already_idle");
        assert!(cleared.sub_addr.is_none());
        assert_eq!(cleared.context_before.as_ref().map(|c| c.used), Some(40));
        {
            let inner = core.pair.inner.lock().unwrap();
            let b = &inner.state.bindings[&main];
            assert!(b.sub_addr.is_none());
            assert!(b.sub_resume.is_none());
            assert_eq!(b.total_usage.context_used, 0);
            assert_eq!(b.reviewer_addr.as_deref(), Some("a9"));
            assert_eq!(b.active_worktree.as_deref(), Some("/tmp/wt"));
            assert!(b.tasks.contains_key("dp1"));
            assert_eq!(b.history.len(), 1);
        }
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn clear_restart_detaches_only_the_worker_and_refreshes_main_labels() {
        let (root, core, main) = started();
        let sub = {
            let mut st = core.lock();
            let id = st
                .reg
                .create(
                    crate::agents::NewAgent {
                        argv: vec!["worker".into()],
                        cwd: root.to_string_lossy().into(),
                        parent: Some(main.clone()),
                        ..Default::default()
                    },
                    2,
                )
                .unwrap();
            let addr = st.reg.agents[&id].address.clone();
            let TargetKey::Agent(main_id) = TargetKey::parse(&main).unwrap() else { panic!("main agent") };
            st.reg.agents.get_mut(&main_id).unwrap().labels.insert("pair.sub".into(), addr.clone());
            addr
        };
        insert(
            &core,
            &main,
            serde_json::json!({
                "spec": {"agent": "claude", "kind": "acp"},
                "subAddr": sub, "reviewerAddr": "a9", "activeWorktree": "/tmp/wt",
                "contextSynced": true, "lastSyncedMainTurn": 4,
                "totalUsage": {"contextUsed": 80, "contextSize": 100},
                "tasks": {"dp1": {"taskId": "dp1", "title": "keep", "originalGoal": "keep", "version": 0, "createdMs": 1, "updatedMs": 1}},
                "history": [{"id": "dp1", "status": "pending", "createdMs": 1, "elapsedMs": 0, "taskTitle": "keep", "task": "keep", "summary": "keep"}]
            }),
        );
        {
            let mut inner = core.pair.inner.lock().unwrap();
            inner.state.bindings.get_mut(&main).unwrap().sub_resume =
                Some(resume::PairSubResume { agent: "claude".into(), ..Default::default() });
        }
        let cleared =
            core.pair.clear(&core, PairClearParams { main: Some(main.clone()), ..Default::default() }).await.unwrap();
        assert!(cleared.cleared);
        assert_eq!(cleared.mode, "restarted_fallback");
        assert!(cleared.sub_addr.is_none(), "detached clear must not echo the old worker: {cleared:?}");
        {
            let inner = core.pair.inner.lock().unwrap();
            let b = &inner.state.bindings[&main];
            assert!(b.sub_addr.is_none());
            assert!(b.sub_resume.is_none());
            assert!(!b.context_synced);
            assert_eq!(b.last_synced_main_turn, 0);
            assert_eq!(b.total_usage.context_used, 0);
            assert_eq!(b.reviewer_addr.as_deref(), Some("a9"));
            assert_eq!(b.active_worktree.as_deref(), Some("/tmp/wt"));
            assert!(b.tasks.contains_key("dp1"));
            assert_eq!(b.history.len(), 1);
        }
        {
            let st = core.lock();
            let TargetKey::Agent(main_id) = TargetKey::parse(&main).unwrap() else { panic!("main agent") };
            let labels = &st.reg.agents[&main_id].labels;
            assert!(!labels.contains_key("pair.sub"), "stale worker label must be cleared: {labels:?}");
            assert_eq!(labels.get("pair.reviewer").map(String::as_str), Some("a9"));
            assert_eq!(labels.get("pair.agent").map(String::as_str), Some("claude"));
            assert_eq!(labels.get("pair.status").map(String::as_str), Some("ready"));
        }
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn compact_reports_not_running_and_unsupported_without_mutating_tasks() {
        let (root, core, main) = started();
        insert(&core, &main, serde_json::json!({"activeDispatchId": "dp9"}));
        assert_eq!(
            core.pair
                .compact(&core, PairCompactParams { main: Some(main.clone()), ..Default::default() })
                .await
                .unwrap_err()
                .kind,
            "invalid_params"
        );
        insert(
            &core,
            &main,
            serde_json::json!({
                "spec": {"agent": "", "kind": "cli", "argv": ["python3", "custom.py"]},
                "reviewerAddr": "a4",
                "tasks": {"dp1": {"taskId": "dp1", "title": "t", "originalGoal": "t", "version": 0, "createdMs": 1, "updatedMs": 1}}
            }),
        );
        let idle = core
            .pair
            .compact(
                &core,
                PairCompactParams { main: Some(main.clone()), focus: Some("keep api".into()), ..Default::default() },
            )
            .await
            .unwrap();
        assert!(!idle.compacted && !idle.supported);
        assert_eq!(idle.mode, "not_running");
        assert!(idle.hint.is_some());
        {
            let inner = core.pair.inner.lock().unwrap();
            let b = &inner.state.bindings[&main];
            assert_eq!(b.reviewer_addr.as_deref(), Some("a4"));
            assert!(b.tasks.contains_key("dp1"));
        }
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }
}
