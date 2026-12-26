//! Anti-amnesia refresh, path-aware tool guardrails, turn-scoped bypass, and post-turn
//! local-edit drift detection for Pair Mode.
//!
//! All state here is runtime-only (keyed by local main address). File paths from hook
//! payloads are only compared transiently against `binding.cwd` and are never persisted.

use super::*;

/// Re-inject the full Pair protocol after this many consecutive real user turns without a
/// full refresh while the worker is ready and idle.
pub(crate) const PERIODIC_FULL_REFRESH_TURNS: u32 = 8;
/// Fresh bindings (0 dispatches so far) refresh sooner so multi-turn planning sessions
/// never lose the delegation rules right before implementation begins.
pub(crate) const FRESH_FULL_REFRESH_TURNS: u32 = 4;
/// Consecutive local read calls inside the bound repo before nudging `pair explore`.
pub(crate) const REPO_READ_EXPLORE_THRESHOLD: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolClass {
    Write,
    Read,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GuardDecision {
    Allow,
    Nudge(String),
    Deny(String),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TurnSignals {
    pub refresh_full: bool,
    pub turns_since_worker_activity: u32,
    pub drift_files: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PairGuardState {
    pub turns_since_full_spec: u32,
    pub turns_since_worker_activity: u32,
    pub last_agy_steps: Option<u64>,
    pub last_acp_context_used: Option<u64>,
    pub turn_repo_reads: u32,
    pub turn_explore_nudged: bool,
    pub pending_intra_turn_reminder: Option<String>,
    pub turn_edit_strikes: u32,
    pub turn_bypassed: bool,
    pub turn_had_pair_activity: bool,
    pub turn_micro_file: Option<String>,
    pub turn_micro_lines: u32,
    pub turn_micro_exhausted: bool,
    /// Pair itself integrated/rolled back the bound repository since the last main checkpoint.
    pub pair_integration_since_checkpoint: bool,
    pub pending_drift_files: Option<u32>,
    pub active_drift_files: Option<u32>,
    pub stats: PairGuardStats,
}

impl PairGuardState {
    /// Resets state scoped to one main user turn. Called on a real new user prompt and after a
    /// completed main-turn capture (not on mid-turn `PreInvocation` steps).
    pub(crate) fn reset_turn_guard(&mut self) {
        self.turn_repo_reads = 0;
        self.turn_explore_nudged = false;
        self.pending_intra_turn_reminder = None;
        self.turn_edit_strikes = 0;
        self.turn_bypassed = false;
        self.turn_had_pair_activity = false;
        self.turn_micro_file = None;
        self.turn_micro_lines = 0;
        self.turn_micro_exhausted = false;
    }
}

pub(crate) fn classify_tool(tool_name: &str) -> ToolClass {
    let t = tool_name.trim();
    if matches!(
        t,
        "Edit"
            | "Write"
            | "MultiEdit"
            | "NotebookEdit"
            | "edit_file"
            | "write_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "apply_patch"
            | "write_to_file"
    ) {
        return ToolClass::Write;
    }
    if matches!(
        t,
        "Read"
            | "Grep"
            | "Glob"
            | "read_file"
            | "view_file"
            | "view_file_outline"
            | "view_code_item"
            | "grep_search"
            | "find_by_name"
            | "list_dir"
            | "grep"
            | "glob"
    ) {
        return ToolClass::Read;
    }
    ToolClass::Other
}

fn normalize_path(p: &str) -> String {
    let s = p.trim().replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() && s.starts_with('/') { "/".to_string() } else { trimmed.to_string() }
}

fn eq_path_prefix(a: &str, b: &str) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

fn is_under_dir(path_norm: &str, dir_norm: &str) -> bool {
    if dir_norm.is_empty() {
        return false;
    }
    if path_norm.len() < dir_norm.len() || !path_norm.is_char_boundary(dir_norm.len()) {
        return false;
    }
    if !eq_path_prefix(&path_norm[..dir_norm.len()], dir_norm) {
        return false;
    }
    path_norm.len() == dir_norm.len() || path_norm.as_bytes()[dir_norm.len()] == b'/'
}

fn resolve_lexical(raw: &str, base_norm: &str) -> String {
    let s = raw.trim().replace('\\', "/");
    let is_win_abs =
        s.len() >= 3 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':' && s.as_bytes()[2] == b'/';
    let full = if s.starts_with('/') || is_win_abs || base_norm.is_empty() { s } else { format!("{base_norm}/{s}") };
    let (prefix, rest) = if full.len() >= 3
        && full.as_bytes()[0].is_ascii_alphabetic()
        && full.as_bytes()[1] == b':'
        && full.as_bytes()[2] == b'/'
    {
        (&full[..3], &full[3..])
    } else if let Some(stripped) = full.strip_prefix('/') {
        ("/", stripped)
    } else {
        ("", full.as_str())
    };
    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    format!("{prefix}{}", stack.join("/"))
}

/// Extracts a bounded list of target file/directory paths from a tool hook payload without
/// retaining file contents, diffs, or shell command bodies.
pub(crate) fn extract_target_paths(payload: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = payload.get("target_paths").and_then(serde_json::Value::as_array) {
        for v in arr.iter().take(16) {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.push(s.to_string());
            }
        }
        return out;
    }
    let input = payload.get("tool_input").or_else(|| payload.pointer("/toolCall/args")).or_else(|| payload.get("args"));
    let Some(input) = input else {
        return out;
    };
    for key in [
        "file_path",
        "Path",
        "path",
        "TargetFile",
        "target_file",
        "notebook_path",
        "SearchPath",
        "DirectoryPath",
        "SearchDirectory",
        "directory",
    ] {
        if let Some(s) = input.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            out.push(s.to_string());
        }
    }
    if let Some(edits) = input.get("edits").and_then(serde_json::Value::as_array) {
        for ed in edits.iter().take(16) {
            for key in ["file_path", "Path", "path"] {
                if let Some(s) =
                    ed.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                {
                    out.push(s.to_string());
                }
            }
        }
    }
    out
}

/// Returns `true` when the tool call targets the paired repository (`binding_cwd`).
///
/// Cross-repo edits (e.g. a sibling repository or `/tmp`) return `false` so the main agent
/// can work outside the paired repository unhindered. When a hook omits paths altogether,
/// `payload_cwd` is checked; if absent or inside `binding_cwd`, conservatively returns `true`.
pub(crate) fn targets_bound_repo(
    binding_cwd: &str,
    active_worktree: Option<&str>,
    payload_cwd: Option<&str>,
    target_paths: &[String],
) -> bool {
    let repo_norm = normalize_path(binding_cwd);
    if repo_norm.is_empty() {
        return true;
    }
    let base_norm = payload_cwd.map(normalize_path).filter(|s| !s.is_empty()).unwrap_or_else(|| repo_norm.clone());
    let wt_norm = active_worktree.map(normalize_path).filter(|s| !s.is_empty());

    if target_paths.is_empty() {
        return is_under_dir(&base_norm, &repo_norm);
    }

    target_paths.iter().any(|raw| {
        let resolved = resolve_lexical(raw, &base_norm);
        if wt_norm.as_deref().is_some_and(|wt| is_under_dir(&resolved, wt)) {
            return false;
        }
        is_under_dir(&resolved, &repo_norm)
    })
}

fn guard_eligible(core: &Core, local: &str, b: &PairBinding) -> bool {
    eligibility::check_worker_access(core, local).is_ok()
        && matches!(b.status, PairStatus::Ready | PairStatus::Starting | PairStatus::AwaitingUser)
        && b.active_dispatch_id.is_none()
        && b.takeover.is_none()
        && b.review_handoff_turn.is_none()
}

fn binding_allows_micro_edit(b: &PairBinding, mode: PairGuardMode) -> bool {
    mode != PairGuardMode::Strict && b.history.last().is_none_or(|r| r.status != "pending")
}

fn try_allow_micro_edit(
    s: &mut PairGuardState,
    binding: &PairBinding,
    mode: PairGuardMode,
    tool_name: &str,
    payload: Option<&serde_json::Value>,
    target_paths: &[String],
    payload_cwd: Option<&str>,
) -> bool {
    if s.turn_micro_exhausted || !binding_allows_micro_edit(binding, mode) {
        return false;
    }
    let repo_norm = normalize_path(&binding.cwd);
    let base_norm = payload_cwd.map(normalize_path).filter(|p| !p.is_empty()).unwrap_or(repo_norm);
    let Some(span) =
        super::micro_edit::inspect_micro_edit(tool_name, payload, target_paths, |raw| resolve_lexical(raw, &base_norm))
    else {
        return false;
    };
    if s.turn_micro_file.as_deref().is_some_and(|prev| prev != span.norm_path) {
        return false;
    }
    let next_lines = s.turn_micro_lines.saturating_add(span.changed_lines);
    if next_lines > super::micro_edit::MAX_MICRO_EDIT_LINES {
        return false;
    }
    s.turn_micro_file = Some(span.norm_path);
    s.turn_micro_lines = next_lines;
    s.stats.micro_edit_passes = s.stats.micro_edit_passes.saturating_add(1);
    true
}

pub(crate) fn build_edit_guard_message(b: &PairBinding, mode: PairGuardMode) -> String {
    let sub = b.sub_addr.as_deref().unwrap_or("lazy");
    let dispatch_hint = "h2 pair dispatch --stdin --compact --acceptance '...' <<'EOF'\\n<task spec>\\nEOF";
    let escape = match mode {
        PairGuardMode::ConfirmOnce => {
            "If the user explicitly told you NOT to use the worker for this turn, run `h2 pair bypass --reason '...'` (or retry this edit once to confirm turn-level bypass)."
        }
        PairGuardMode::Strict => {
            "Strict guard is active: run `h2 pair bypass --reason '...'` (if the user explicitly waived delegation) or `h2 pair takeover` before editing locally."
        }
        PairGuardMode::Nudge => {
            "Unless the user explicitly told you not to use the worker, delegate this change via `h2 pair dispatch` instead of editing locally."
        }
    };
    let header_event = match mode {
        PairGuardMode::Nudge => "delegation-reminder",
        PairGuardMode::ConfirmOnce | PairGuardMode::Strict => "delegation-guard",
    };
    format!(
        "<h2-pair event=\"{header_event}\" sub=\"{sub}\">\n\
         The user configured paired worker `{sub}` for this repository ({dispatches} dispatch(es) so far). Trust the configured worker — do not bypass it because of its model tier or task size. Delegate repo changes with `{dispatch_hint}` (pass `--from-dirty` if the main worktree is dirty, or use `h2 pair explore` for read-only investigation). {escape}\n\
         </h2-pair>",
        dispatches = b.total_dispatches,
    )
}

pub(crate) fn build_explore_nudge_message(b: &PairBinding, reads: u32) -> String {
    let sub = b.sub_addr.as_deref().unwrap_or("lazy");
    format!(
        "<h2-pair event=\"explore-reminder\" sub=\"{sub}\">\n\
         You have run {reads} local read calls in this bound repository during this turn while paired worker `{sub}` is idle. Prefer `h2 pair explore \"<question>\"` to map module seams and slice boundaries (reuses the worker's context and isolated checkout), then dispatch one focused, bounded implementation slice via `h2 pair dispatch --stdin --compact` with explicit out-of-scope boundaries instead of dumping an unsliced plan.\n\
         </h2-pair>"
    )
}

pub(crate) fn build_drift_warning_message(b: &PairBinding, files: u32, _is_acp: bool) -> String {
    let sub = b.sub_addr.as_deref().unwrap_or("lazy");
    let dispatch_cmd = "`h2 pair dispatch --from-dirty --stdin --compact`";
    format!(
        "<h2-pair event=\"drift-warning\" sub=\"{sub}\" files=\"{files}\">\n\
         Previous turn modified {files} file(s) directly in the bound repository while paired worker `{sub}` stayed idle. The user configured this worker to own repo edits — trust it and delegate remaining implementation/tests via {dispatch_cmd} (or commit a checkpoint first) rather than continuing local edits.\n\
         </h2-pair>"
    )
}

pub(crate) fn build_post_tool_edit_reminder(b: &PairBinding) -> String {
    let sub = b.sub_addr.as_deref().unwrap_or("lazy");
    format!(
        "<h2-pair event=\"delegation-reminder\" sub=\"{sub}\">\n\
         You just edited the bound repository directly while paired worker `{sub}` is ready. Trust the configured worker and delegate remaining implementation and tests via `h2 pair dispatch --from-dirty --stdin --compact` (or commit first) instead of continuing local edits. If the user explicitly waived delegation for this turn, run `h2 pair bypass --reason '...'`.\n\
         </h2-pair>"
    )
}

impl PairRuntime {
    /// Clears runtime guard state when a binding is created, rebound, unbound, reset, or
    /// switched to a brand-new conversation session.
    pub(crate) fn reset_guard_state(&self, main_addr: &str) {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        self.guard.lock().unwrap_or_else(|p| p.into_inner()).remove(local);
    }

    /// Marks that the main agent actively engaged the paired workflow (dispatch, explore,
    /// merge, takeover, rollback) during the current turn, resetting silence and drift state.
    pub(crate) fn note_turn_pair_activity(&self, core: &Core, main_addr: &str) {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let notify = {
            let mut map = self.guard.lock().unwrap_or_else(|p| p.into_inner());
            let s = map.entry(local.to_string()).or_default();
            if !s.turn_had_pair_activity && (s.turn_edit_strikes > 0 || s.turn_explore_nudged) {
                s.stats.guard_conversions = s.stats.guard_conversions.saturating_add(1);
            }
            let cleared_drift = s.active_drift_files.take().is_some();
            s.pending_drift_files = None;
            s.pending_intra_turn_reminder = None;
            s.turn_had_pair_activity = true;
            s.turns_since_worker_activity = 0;
            cleared_drift
        };
        if notify {
            self.notify_change(core);
        }
    }

    /// Records that Pair itself mutated the bound repository (`merge`, `merged`, `finish` or
    /// `rollback`), exempting those files from direct-edit drift detection until the next
    /// main-turn checkpoint capture consumes it.
    pub(crate) fn note_pair_integration(&self, core: &Core, main_addr: &str) {
        self.note_turn_pair_activity(core, main_addr);
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let mut map = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        map.entry(local.to_string()).or_default().pair_integration_since_checkpoint = true;
    }

    /// Records that a full Pair protocol block was just injected into `main_addr`.
    pub(crate) fn note_full_spec_injected(&self, main_addr: &str) {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let mut map = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        let s = map.entry(local.to_string()).or_default();
        s.turns_since_full_spec = 0;
    }

    /// Advances turn-level anti-amnesia counters on a new real user turn, checking for:
    /// 1) implicit context compaction (`agy` step count drop or ACP context drop),
    /// 2) periodic full-protocol refresh after long idle stretches,
    /// 3) pending post-turn local-edit drift warnings.
    pub(crate) fn begin_real_user_turn(
        &self,
        main_addr: &str,
        b: &PairBinding,
        agy_steps: Option<u64>,
        acp_context_used: Option<u64>,
    ) -> TurnSignals {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let idle_ready = b.status == PairStatus::Ready && b.active_dispatch_id.is_none() && b.takeover.is_none();
        let mut map = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        let s = map.entry(local.to_string()).or_default();

        // Reset per-turn guardrail state on each new real user turn.
        s.reset_turn_guard();

        let mut implicit_compact = false;
        if let Some(steps) = agy_steps {
            if let Some(prev) = s.last_agy_steps
                && prev >= 8
                && steps.saturating_add(4) < prev
            {
                implicit_compact = true;
            }
            s.last_agy_steps = Some(steps);
        }
        if let Some(ctx) = acp_context_used.filter(|&c| c > 0) {
            if let Some(prev) = s.last_acp_context_used
                && prev >= 32_000
                && ctx.saturating_mul(2) < prev
            {
                implicit_compact = true;
            }
            s.last_acp_context_used = Some(ctx);
        }

        let already_injected = b.full_spec_injected_epoch >= b.binding_epoch;
        let mut refresh_full = false;
        if already_injected && idle_ready {
            s.turns_since_full_spec = s.turns_since_full_spec.saturating_add(1);
            s.turns_since_worker_activity = s.turns_since_worker_activity.saturating_add(1);
            let threshold = if is_fresh_binding(b) { FRESH_FULL_REFRESH_TURNS } else { PERIODIC_FULL_REFRESH_TURNS };
            if implicit_compact || s.turns_since_full_spec >= threshold {
                refresh_full = true;
                s.stats.periodic_refreshes = s.stats.periodic_refreshes.saturating_add(1);
            }
        } else if !idle_ready {
            s.turns_since_worker_activity = 0;
        }

        let drift_files = s.pending_drift_files.take();
        TurnSignals { refresh_full, turns_since_worker_activity: s.turns_since_worker_activity, drift_files }
    }

    /// Evaluates a `PreToolUse` hook call for a bound main CLI session.
    ///
    /// - Write tools targeting the bound repository are governed by `PairConfig::guard_mode`
    ///   (`ConfirmOnce` default, `Strict`, or `Nudge`) across the ENTIRE binding lifecycle.
    /// - Read tools targeting the bound repository count toward a one-shot `pair explore` nudge
    ///   (for `agy`, queued into `pending_intra_turn_reminder` for the next `PreInvocation`).
    /// - Tools targeting paths outside the bound repository (e.g. sibling repos) always pass.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_pre_tool_guard(
        &self,
        core: &Core,
        main_addr: &str,
        tool_name: &str,
        payload_cwd: Option<&str>,
        target_paths: &[String],
        payload: Option<&serde_json::Value>,
        queue_nudge_for_pre_invocation: bool,
    ) -> GuardDecision {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let class = classify_tool(tool_name);
        if class == ToolClass::Other {
            return GuardDecision::Allow;
        }
        let (binding, guard_mode) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(b) = inner.state.bindings.get(local).cloned() else {
                return GuardDecision::Allow;
            };
            (b, inner.config.guard_mode)
        };
        if !guard_eligible(core, local, &binding) {
            return GuardDecision::Allow;
        }
        if !targets_bound_repo(&binding.cwd, binding.active_worktree.as_deref(), payload_cwd, target_paths) {
            return GuardDecision::Allow;
        }

        let mut map = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        let s = map.entry(local.to_string()).or_default();
        if s.turn_bypassed {
            return GuardDecision::Allow;
        }

        match class {
            ToolClass::Write => {
                if try_allow_micro_edit(s, &binding, guard_mode, tool_name, payload, target_paths, payload_cwd) {
                    return GuardDecision::Allow;
                }
                s.turn_micro_exhausted = true;
                match guard_mode {
                    PairGuardMode::Nudge => {
                        let msg = build_edit_guard_message(&binding, guard_mode);
                        if queue_nudge_for_pre_invocation {
                            s.pending_intra_turn_reminder = Some(msg);
                            GuardDecision::Allow
                        } else {
                            GuardDecision::Nudge(msg)
                        }
                    }
                    PairGuardMode::ConfirmOnce => {
                        if s.turn_edit_strikes == 0 {
                            s.turn_edit_strikes = 1;
                            s.stats.guard_blocks = s.stats.guard_blocks.saturating_add(1);
                            GuardDecision::Deny(build_edit_guard_message(&binding, guard_mode))
                        } else {
                            GuardDecision::Allow
                        }
                    }
                    PairGuardMode::Strict => {
                        s.turn_edit_strikes = s.turn_edit_strikes.saturating_add(1);
                        s.stats.guard_blocks = s.stats.guard_blocks.saturating_add(1);
                        GuardDecision::Deny(build_edit_guard_message(&binding, guard_mode))
                    }
                }
            }
            ToolClass::Read => {
                if s.turn_had_pair_activity || s.turn_explore_nudged {
                    return GuardDecision::Allow;
                }
                s.turn_repo_reads = s.turn_repo_reads.saturating_add(1);
                if s.turn_repo_reads >= REPO_READ_EXPLORE_THRESHOLD {
                    s.turn_explore_nudged = true;
                    s.stats.explore_nudges = s.stats.explore_nudges.saturating_add(1);
                    let msg = build_explore_nudge_message(&binding, s.turn_repo_reads);
                    if queue_nudge_for_pre_invocation {
                        s.pending_intra_turn_reminder = Some(msg);
                        return GuardDecision::Allow;
                    }
                    return GuardDecision::Nudge(msg);
                }
                GuardDecision::Allow
            }
            ToolClass::Other => GuardDecision::Allow,
        }
    }

    /// Evaluates a `PostToolUse` hook call (used by Codex, where `PreToolUse` is not registered).
    /// Returns an optional one-shot `additionalContext` reminder for direct repo edits or
    /// repeated local repo reads.
    pub fn evaluate_post_tool_guard(
        &self,
        core: &Core,
        main_addr: &str,
        tool_name: &str,
        payload_cwd: Option<&str>,
        target_paths: &[String],
        payload: Option<&serde_json::Value>,
    ) -> Option<String> {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let class = classify_tool(tool_name);
        if class == ToolClass::Other {
            return None;
        }
        let (binding, guard_mode) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let b = inner.state.bindings.get(local).cloned()?;
            (b, inner.config.guard_mode)
        };
        if !guard_eligible(core, local, &binding) {
            return None;
        }
        if !targets_bound_repo(&binding.cwd, binding.active_worktree.as_deref(), payload_cwd, target_paths) {
            return None;
        }
        let mut map = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        let s = map.entry(local.to_string()).or_default();
        if s.turn_bypassed || s.turn_had_pair_activity {
            return None;
        }
        match class {
            ToolClass::Write => {
                if try_allow_micro_edit(s, &binding, guard_mode, tool_name, payload, target_paths, payload_cwd) {
                    return None;
                }
                s.turn_micro_exhausted = true;
                if s.turn_edit_strikes == 0 {
                    s.turn_edit_strikes = 1;
                    Some(build_post_tool_edit_reminder(&binding))
                } else {
                    None
                }
            }
            ToolClass::Read => {
                if s.turn_explore_nudged {
                    return None;
                }
                s.turn_repo_reads = s.turn_repo_reads.saturating_add(1);
                if s.turn_repo_reads >= REPO_READ_EXPLORE_THRESHOLD {
                    s.turn_explore_nudged = true;
                    s.stats.explore_nudges = s.stats.explore_nudges.saturating_add(1);
                    Some(build_explore_nudge_message(&binding, s.turn_repo_reads))
                } else {
                    None
                }
            }
            ToolClass::Other => None,
        }
    }

    /// Consumes a queued intra-turn reminder (e.g. `agy` read-threshold `pair explore` nudge)
    /// during a mid-turn `PreInvocation` step.
    pub(crate) fn take_intra_turn_reminder(&self, main_addr: &str) -> Option<String> {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let mut map = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        map.get_mut(local).and_then(|s| s.pending_intra_turn_reminder.take())
    }

    /// Records the result of a main session's post-turn checkpoint capture.
    /// When the main session mutated files in the bound repository during a turn without
    /// engaging the worker, arms a next-turn `<h2-pair event="drift-warning">` and UI indicator.
    pub fn observe_main_turn_files(&self, core: &Core, main_addr: &str, changed_files: u32) {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let eligible = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.bindings.get(local).is_some_and(|b| guard_eligible(core, local, b))
        };
        if !eligible {
            return;
        }
        let changed_ui = {
            let mut map = self.guard.lock().unwrap_or_else(|p| p.into_inner());
            let s = map.entry(local.to_string()).or_default();
            let pair_integration = std::mem::take(&mut s.pair_integration_since_checkpoint);
            let micro_exempt = changed_files == 1
                && !s.turn_micro_exhausted
                && s.turn_micro_file.is_some()
                && s.turn_edit_strikes == 0;
            let changed_ui = if changed_files == 0 || micro_exempt {
                // A clean turn or an authorized single-file micro-edit clears any stale UI drift badge.
                s.active_drift_files.take().is_some()
            } else if !pair_integration && !s.turn_had_pair_activity && !s.turn_bypassed {
                s.pending_drift_files = Some(changed_files);
                s.active_drift_files = Some(changed_files);
                s.stats.local_edit_drift_turns = s.stats.local_edit_drift_turns.saturating_add(1);
                true
            } else {
                false
            };
            // The main turn has ended: reset per-turn guard flags now instead of on mid-turn hooks.
            s.reset_turn_guard();
            changed_ui
        };
        if changed_ui {
            self.notify_change(core);
        }
    }

    /// Snapshot of runtime drift & guardrail counters for `PairAwareness`.
    pub(crate) fn guard_awareness_snapshot(&self, main_addr: &str) -> (Option<u32>, Option<PairGuardStats>) {
        let local = main_addr.rsplit_once('/').map_or(main_addr, |(_, tail)| tail);
        let map = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        let Some(s) = map.get(local) else {
            return (None, None);
        };
        let stats = (!s.stats.is_empty()).then(|| s.stats.clone());
        (s.active_drift_files, stats)
    }

    /// Grants an explicit turn-scoped bypass so the bound main session may directly edit files
    /// in the paired repository for the remainder of the current turn (e.g. when the user
    /// explicitly asked the main agent not to delegate this edit).
    pub fn bypass(&self, core: &Core, p: PairBypassParams) -> Result<PairBypassResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), true)?;
        eligibility::check_worker_access(core, &main_addr)?;
        {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if !inner.state.bindings.contains_key(&main_addr) {
                return Err(RpcError::new(
                    "not_found",
                    format!("{main_addr} has no paired sub-agent"),
                    "no bypass is needed when no sub-agent is bound",
                ));
            }
        }
        let clean_reason = p
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(240).collect::<String>());
        {
            let mut map = self.guard.lock().unwrap_or_else(|p| p.into_inner());
            let s = map.entry(main_addr.clone()).or_default();
            s.turn_bypassed = true;
            s.pending_drift_files = None;
            s.active_drift_files = None;
            s.pending_intra_turn_reminder = None;
        }
        self.notify_change(core);
        Ok(PairBypassResult { main_addr, bypassed: true, reason: clean_reason, expires: "next_turn".into() })
    }
}

#[cfg(test)]
#[path = "guard_tests.rs"]
mod tests;
