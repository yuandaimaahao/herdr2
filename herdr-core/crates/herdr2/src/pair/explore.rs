//! Read-only investigation. The default worker mode reuses the bound CLI/ACP worker, its
//! conversation context and its isolated checkout without creating a candidate or mutating
//! dispatch/review state. Restricted mode keeps the fresh read-only ACP + bwrap checkout.
use super::acp_turn::{acp_transcript_cursor, extract_acp_turn_slice, take_acp_turn_span_outcome};
use super::isolation::IsolationCtx;
use super::prompts::{build_explore_prompt, flatten_prompt_for_line_cli};
use super::telemetry::{extract_cli_sub_post_turn, wait_while_sub_working};
use super::*;
use super::{explore_env, takeover};
use crate::{permissions::PermissionMode, wait::WaitSpec, worktree};

const EXPLORE_STALL_TIMEOUT_SECS: f64 = 300.0;

fn parse(text: &str, cwd: &Path) -> Result<PairFindings, RpcError> {
    let text = text.trim();
    let text = text.strip_prefix("```json").and_then(|s| s.strip_suffix("```")).unwrap_or(text);
    let bad =
        || RpcError::invalid_params("expected a bounded investigation report with valid relative paths and lines");
    if text.len() > 12 * 1024 {
        return Err(bad());
    }
    let findings: PairFindings = serde_json::from_str(text).map_err(|_| bad())?;
    if findings.summary.trim().is_empty()
        || findings.evidence.len() > 24
        || (findings.evidence.is_empty() && findings.open_questions.iter().all(|q| q.trim().is_empty()))
    {
        return Err(bad());
    }
    for item in &findings.evidence {
        let path = Path::new(&item.path);
        if item.line == 0
            || item.reason.trim().is_empty()
            || path.as_os_str().is_empty()
            || !path.components().all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Err(bad());
        }
        let mut file = cwd.to_owned();
        for c in path.components() {
            file.push(c);
            if file.is_symlink() {
                return Err(bad());
            }
        }
        if !file.is_file()
            || file.metadata().map_err(|_| bad())?.len() > 16 * 1024 * 1024
            || std::fs::read_to_string(file).map_err(|_| bad())?.lines().nth(item.line - 1).is_none()
        {
            return Err(bad());
        }
    }
    Ok(findings)
}

fn trailing_json_object(text: &str) -> Option<&str> {
    if !text.ends_with('}') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut stack: Vec<usize> = Vec::new();
    let mut in_str = false;
    let mut esc = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => stack.push(i),
            b'}' => {
                let Some(start) = stack.pop() else { continue };
                if i + 1 == bytes.len() {
                    return Some(&text[start..]);
                }
            }
            _ => {}
        }
    }
    None
}

fn trailing_fenced_json(text: &str) -> Option<&str> {
    if !text.ends_with("```") {
        return None;
    }
    let before = &text[..text.len() - 3];
    let open = before.rfind("```")?;
    let rest = &before[open + 3..];
    let (header, body) = if let Some(body) =
        rest.strip_prefix("json").or_else(|| rest.strip_prefix("JSON")).or_else(|| rest.strip_prefix("Json"))
    {
        ("json", body)
    } else {
        match rest.find('\n') {
            Some(nl) => (&rest[..nl], &rest[nl + 1..]),
            None => (rest, ""),
        }
    };
    if !header.trim().is_empty() && !header.eq_ignore_ascii_case("json") {
        return None;
    }
    Some(body.trim())
}

/// Accepts only one report candidate from this turn's final reply: either a trailing fenced
/// JSON block or the top-level JSON object that ends the reply. Earlier JSON in progress text,
/// echoed prompts or historical replies is never consulted when the final reply is invalid.
fn report_candidate(raw: &str) -> Result<&str, RpcError> {
    let bad =
        || RpcError::invalid_params("expected a bounded investigation report with valid relative paths and lines");
    let text = raw.trim();
    if text.is_empty() {
        return Err(bad());
    }
    if let Some(body) = trailing_fenced_json(text) {
        return (!body.trim().is_empty()).then_some(body).ok_or_else(bad);
    }
    if !text.ends_with('}') {
        return Err(bad());
    }
    trailing_json_object(text).ok_or_else(bad)
}

fn parse_reply(raw: &str, cwd: &Path) -> Result<PairFindings, RpcError> {
    parse(report_candidate(raw)?, cwd)
}

fn cli_screen_text(core: &Core, tid: u32) -> String {
    // Keep enough scrollback for the 8 KiB question, 12 KiB answer and progress text.
    let text = core.screen_text(&core.lock(), tid).unwrap_or_default();
    let mut start = text.len().saturating_sub(64 * 1024);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

fn compact_text(text: &str) -> String {
    text.split_whitespace().collect()
}

/// Only a new echo can establish a turn boundary. Ignore wrapping when comparing the
/// prompt but preserve the exact whitespace and UTF-8 in the answer.
fn prompt_echo_after<'a>(pre: &str, post: &'a str, prompt: &str) -> Option<&'a str> {
    let needle = compact_text(prompt);
    if needle.is_empty() {
        return None;
    }
    let screen = compact_text(post);
    let (at, _) = screen.rmatch_indices(&needle).next()?;
    if screen.matches(&needle).count() <= compact_text(pre).matches(&needle).count() {
        return None;
    }
    let remaining = screen[at + needle.len()..].chars().count();
    let (i, c) = post.char_indices().rev().filter(|(_, c)| !c.is_whitespace()).nth(remaining)?;
    Some(&post[i + c.len_utf8()..])
}

/// Without an echo, require an append or overlapping scroll. A shared title above a
/// redrawn status line does not establish which turn produced an old report below it.
fn cli_screen_output(pre: &str, post: &str, prompt: &str) -> Result<String, RpcError> {
    let ambiguous = || {
        RpcError::invalid_params(
            "cannot isolate this CLI turn from the terminal screen; enable transcript hooks or use an ACP worker",
        )
    };
    if let Some(answer) = prompt_echo_after(pre, post, prompt) {
        return (!answer.trim().is_empty()).then(|| answer.to_owned()).ok_or_else(ambiguous);
    }
    let old: Vec<_> = pre.lines().map(str::trim_end).collect();
    let new: Vec<_> = post.lines().map(str::trim_end).collect();
    let overlap = if pre.trim().is_empty() {
        0
    } else if new.starts_with(&old) {
        old.len()
    } else {
        // Bound comparisons on terminals full of repeated progress lines.
        let max = old.len().min(new.len()).min(256);
        (2..=max).rev().find(|&n| old[old.len() - n..] == new[..n]).ok_or_else(ambiguous)?
    };
    let tail = new[overlap..].join("\n");
    if tail.trim().is_empty() {
        return Err(ambiguous());
    }
    // A clipped echo can leave only the question's JSON visible.
    if let Ok(report) = report_candidate(&tail)
        && compact_text(prompt).contains(&compact_text(report))
    {
        return Err(ambiguous());
    }
    Ok(tail)
}

fn final_assistant_text(entries: &[crate::transcript::Entry]) -> Option<Result<String, RpcError>> {
    for entry in entries.iter().rev() {
        match entry {
            crate::transcript::Entry::Assistant { text, .. } => return Some(Ok(text.trim().to_string())),
            crate::transcript::Entry::User { .. } | crate::transcript::Entry::Error { .. } => {
                return Some(Err(RpcError::invalid_params(
                    "expected a bounded investigation report with valid relative paths and lines",
                )));
            }
            _ => {}
        }
    }
    None
}

#[derive(Clone, Debug)]
struct WorktreeSnapshot {
    fingerprint: String,
    head: Option<String>,
    path_states: BTreeMap<String, Vec<u8>>,
}

fn capture_worktree(
    iso: &IsolationCtx,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<WorktreeSnapshot, String> {
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
        return Err("cancelled".into());
    }
    if crate::worktree::provider::managed(&iso.worktree_dir) {
        let root = iso.repo_root.to_string_lossy().into_owned();
        let dir = iso.worktree_dir.to_string_lossy().into_owned();
        let status = crate::worktree::provider::status(&root, &dir, false)
            .ok_or_else(|| "workspace provider status unavailable".to_string())?;
        let payload = serde_json::to_vec(&(&status.tree_sha, &status.changed_files, &status.file_hashes))
            .map_err(|e| e.to_string())?;
        let mut path_states = BTreeMap::new();
        for path in &status.changed_files {
            let state: String = match status.file_hashes.get(path) {
                Some(hash) => format!("h:{hash}"),
                None if iso.worktree_dir.join(path).symlink_metadata().is_ok() => "present".into(),
                None => "-".into(),
            };
            path_states.insert(path.clone(), state.into_bytes());
        }
        for (path, hash) in &status.file_hashes {
            path_states.entry(path.clone()).or_insert_with(|| format!("h:{hash}").into_bytes());
        }
        return Ok(WorktreeSnapshot { fingerprint: crate::crypto::sha256_hex(&payload), head: None, path_states });
    }
    let state =
        crate::worktree::revert::inspect_worktree_state_exclude_ignored(&iso.worktree_dir, &iso.base_commit, cancel)?;
    Ok(WorktreeSnapshot { fingerprint: state.fingerprint, head: Some(state.head), path_states: state.path_states })
}

async fn snapshot(
    iso: IsolationCtx,
    phase: &str,
    cancel: Arc<std::sync::atomic::AtomicBool>,
) -> Result<WorktreeSnapshot, RpcError> {
    let dir = iso.worktree_dir.to_string_lossy().into_owned();
    let phase = phase.to_string();
    tokio::task::spawn_blocking(move || capture_worktree(&iso, Some(cancel.as_ref())))
        .await
        .map_err(|e| RpcError::internal(format!("investigation {phase} check failed in {dir}: {e}")))?
        .map_err(|e| {
            if e == "cancelled" {
                RpcError::new("cancelled", "investigation was cancelled", "retry the investigation")
            } else {
                RpcError::internal(format!(
                    "cannot verify isolated worktree {phase} at {dir}: {e}; inspect `git status --short` or `h2 pair diff --live` there"
                ))
            }
        })
}

fn bounded_paths(mut paths: Vec<String>) -> String {
    paths.sort();
    paths.dedup();
    let total = paths.len();
    let mut shown = Vec::new();
    let mut used = 0usize;
    for path in paths.into_iter().take(12) {
        let clean = path.replace(['\n', '\r'], " ");
        let clipped: String = clean.chars().take(120).collect();
        if used + clipped.len() > 480 && !shown.is_empty() {
            break;
        }
        used += clipped.len() + 2;
        shown.push(clipped);
    }
    let hidden = total.saturating_sub(shown.len());
    let mut out = shown.join(", ");
    if hidden > 0 {
        out.push_str(&format!(" (+{hidden} more)"));
    }
    out
}

fn push_changed_paths<T: PartialEq>(before: &BTreeMap<String, T>, after: &BTreeMap<String, T>, out: &mut Vec<String>) {
    for (path, state) in before {
        if after.get(path) != Some(state) {
            out.push(path.clone());
        }
    }
    for path in after.keys() {
        if !before.contains_key(path) {
            out.push(path.clone());
        }
    }
}

fn drift_error(iso: &IsolationCtx, before: &WorktreeSnapshot, after: &WorktreeSnapshot) -> RpcError {
    let mut paths = Vec::new();
    let mut head_change = None;
    if before.head != after.head {
        head_change = Some(format!(
            "HEAD {} -> {}",
            before.head.as_deref().unwrap_or("unknown"),
            after.head.as_deref().unwrap_or("unknown")
        ));
    }
    push_changed_paths(&before.path_states, &after.path_states, &mut paths);
    let dir = iso.worktree_dir.display();
    let listed = bounded_paths(paths);
    let mut message = if listed.is_empty() {
        format!(
            "investigation modified or drifted the isolated worktree at {dir}; changed relative paths could not be determined; inspect the checkout with `git status --short` or `h2 pair diff --live`; findings discarded and existing files left untouched"
        )
    } else {
        format!(
            "investigation modified or drifted the isolated worktree at {dir}; changed paths: {listed}; findings discarded and existing files left untouched"
        )
    };
    if let Some(head) = head_change {
        message.push_str(&format!(" ({head})"));
    }
    RpcError::new("invalid_state", message, format!("inspect the checkout at {dir} before retrying the investigation"))
}

fn target_live(core: &Core, target: TargetKey) -> bool {
    let st = core.lock();
    match target {
        TargetKey::Agent(id) => st.reg.agents.get(&id).is_some_and(crate::agents::Agent::is_live),
        TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).is_some_and(crate::terminals::Terminal::is_live),
    }
}

fn target_active(core: &Core, target: TargetKey) -> bool {
    let st = core.lock();
    match target {
        TargetKey::Agent(id) => {
            st.reg.agents.get(&id).is_some_and(|a| {
                a.is_live()
                    && (a.status.as_ref().is_some_and(|s| !matches!(s.state.as_str(), "idle" | "done"))
                        || a.pending_permission.is_some()
                        || a.pending_question.is_some())
            }) || st.inboxes.get(&id).is_some_and(|q| !q.is_empty())
        }
        TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).is_some_and(|t| {
            t.is_live()
                && (t.status.as_ref().is_some_and(|s| !matches!(s.state.as_str(), "idle" | "done"))
                    || t.pending_permission.is_some()
                    || t.pending_question.is_some())
        }),
    }
}

/// Terminates or confirms inactive an investigation turn before releasing the dispatch lock.
async fn stop_explore_turn(core: &Arc<Core>, target: TargetKey) {
    if !target_active(core, target) {
        return;
    }
    match target {
        TargetKey::Agent(id) => {
            let _ = core.interrupt(id, Duration::from_millis(1000)).await;
        }
        TargetKey::Terminal(id) => {
            let _ = core.pty_interrupt(id, Duration::from_millis(1000)).await;
        }
    }
    if target_active(core, target) && target_live(core, target) {
        terminate_sub_targets(core, &[target], true).await;
    }
}

#[allow(clippy::too_many_arguments)]
fn investigation_ctx(
    core: &Arc<Core>,
    binding: &PairBinding,
    iso: &IsolationCtx,
    sub_target: TargetKey,
    sub_addr: &str,
    main_addr: &str,
    question: &str,
    dispatch_id: &str,
    after_turn: u64,
    start_transcript_cursor: usize,
    cli_boundary: super::cli_telemetry::CliTurnBoundary,
    created_ms: u64,
    started_at: Instant,
) -> DispatchFinalizeCtx {
    DispatchFinalizeCtx {
        core: core.clone(),
        main_addr: main_addr.to_string(),
        sub_target,
        sub_addr: sub_addr.to_string(),
        sub_agent_name: binding.spec.agent.clone(),
        custom_argv: !binding.spec.argv.is_empty(),
        cwd: iso.exec_cwd_string(),
        session_slug: core.pair.session_slug.clone(),
        dispatch_id: dispatch_id.to_string(),
        task_id: dispatch_id.to_string(),
        task_title: "Pair investigation".into(),
        task: question.to_string(),
        files_hint: Vec::new(),
        verify_cmd: None,
        verification: None,
        strict_files: false,
        acceptance: None,
        constraints: None,
        out_of_scope: None,
        slice: None,
        split_advisory: None,
        pre_ref: None,
        checkpoint_skipped: true,
        pre_context_used: 0,
        after_turn,
        start_transcript_cursor,
        cli_boundary,
        stall_timeout_secs: EXPLORE_STALL_TIMEOUT_SECS,
        created_ms,
        started_at,
        reviewer: None,
        prior_review: None,
        prev_review_round: 0,
        prev_review_base_ref: None,
        main_turn: 0,
        review_mode: PairReviewMode::Skip,
        isolation: Some(iso.clone()),
        explore_send_base: None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_worker_turn(
    core: &Arc<Core>,
    binding: &PairBinding,
    iso: &IsolationCtx,
    sub_target: TargetKey,
    sub_addr: &str,
    main_addr: &str,
    question: &str,
    prompt: &str,
    freshly_spawned: bool,
    use_quiet: bool,
) -> Result<(String, PairTokenUsage), RpcError> {
    let created_ms = now_ms();
    let started_at = Instant::now();
    let investigation_id = crate::crypto::rand_id("ex");
    match sub_target {
        TargetKey::Agent(sub_id) => {
            let start_cursor = acp_transcript_cursor(core, sub_id);
            let sent = core.send(sub_id, prompt, false, None, Some(main_addr)).await?;
            let after_turn = sent.after_turn;
            let mut ctx = investigation_ctx(
                core,
                binding,
                iso,
                sub_target,
                sub_addr,
                main_addr,
                question,
                &investigation_id,
                after_turn,
                start_cursor,
                Default::default(),
                created_ms,
                started_at,
            );
            let wait_res = wait_while_sub_working(&mut ctx).await;
            if !wait_res.ended && wait_res.reason == "timeout" {
                stop_explore_turn(core, sub_target).await;
                return Err(RpcError::new(
                    "timeout",
                    "investigation timed out",
                    "retry with a narrower question or inspect the worker",
                ));
            }
            if !wait_res.ended || !matches!(wait_res.status.as_deref(), Some("idle" | "done")) {
                stop_explore_turn(core, sub_target).await;
                return Err(RpcError::new(
                    "unavailable",
                    format!("investigation ended with {} ({:?})", wait_res.reason, wait_res.status),
                    "check the worker status and retry",
                ));
            }
            let outcome = take_acp_turn_span_outcome(core, sub_id, after_turn, ctx.after_turn);
            if outcome.cancelled {
                stop_explore_turn(core, sub_target).await;
                return Err(RpcError::new("cancelled", "investigation was cancelled", "retry the investigation"));
            }
            let reply = extract_acp_turn_slice(core, sub_id, start_cursor, after_turn).0;
            Ok((reply, outcome.usage))
        }
        TargetKey::Terminal(sub_tid) => {
            let (term, reported) = {
                let st = core.lock();
                let t = st.pty_reg.terminals.get(&sub_tid);
                (t.map_or(0, |t| t.turn), t.is_some_and(|t| t.reported))
            };
            if freshly_spawned || (term == 0 && !reported) {
                match wait_for_cli_dispatch_ready(core, sub_tid, use_quiet).await {
                    CliReadyOutcome::Ready => {}
                    CliReadyOutcome::StartupDialog(_) => {
                        return Err(RpcError::new(
                            "unavailable",
                            format!("CLI worker {sub_addr} is waiting on a startup confirmation dialog"),
                            "resolve the startup dialog in the worker terminal, then retry",
                        ));
                    }
                    CliReadyOutcome::Failed(msg) => return Err(RpcError::new("send_failed", msg, "")),
                }
            }
            if use_quiet {
                let deadline = Instant::now() + Duration::from_millis(600);
                while Instant::now() < deadline {
                    if core.lock().screens.get(&sub_tid).is_some_and(|s| s.dec_mode(2004)) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            let bracketed = core.lock().screens.get(&sub_tid).is_some_and(|s| s.dec_mode(2004));
            let flat = if !bracketed && prompt.contains('\n') {
                flatten_prompt_for_line_cli(prompt)
            } else {
                prompt.to_string()
            };
            let pre_screen = cli_screen_text(core, sub_tid);
            let boundary = super::cli_telemetry::capture_cli_turn_boundary(core, sub_tid, &binding.spec.agent).await;
            // Snapshot BOTH baselines BEFORE the send: a turn that completes without a
            // `working` pulse never advances `turn`, so the wait below settles only on a root
            // report that is fresh for THIS turn — and a fast CLI's answer can already be on
            // screen before the wait even starts, so the output baseline must also predate
            // the send or it would swallow the very output it is meant to detect.
            let send_base = {
                let st = core.lock();
                super::ExploreSendBase {
                    root_reports: st.pty_reg.terminals.get(&sub_tid).map_or(0, |t| t.root_reports),
                    pty_seq: st.output_seq.get(&sub_tid).copied().unwrap_or(0),
                }
            };
            let sent = if freshly_spawned || term == 0 {
                core.send_first_task(sub_tid, &flat).await?
            } else {
                core.pty_send(sub_tid, &flat, false, None).await?
            };
            let after_turn = sent.turn;
            let mut ctx = investigation_ctx(
                core,
                binding,
                iso,
                sub_target,
                sub_addr,
                main_addr,
                question,
                &investigation_id,
                after_turn,
                0,
                boundary,
                created_ms,
                started_at,
            );
            ctx.explore_send_base = Some(send_base);
            let wait_res = wait_while_sub_working(&mut ctx).await;
            if !wait_res.ended && wait_res.reason == "timeout" {
                stop_explore_turn(core, sub_target).await;
                return Err(RpcError::new(
                    "timeout",
                    "investigation timed out",
                    "retry with a narrower question or inspect the worker",
                ));
            }
            let (_reply, pending_perm, pending_q, cli_live, _post_ctx, outcome, turn_entries) =
                extract_cli_sub_post_turn(&ctx, sub_tid, &wait_res, false, false).await;
            if pending_perm.is_some() || pending_q.is_some() || wait_res.status.as_deref() == Some("blocked") {
                stop_explore_turn(core, sub_target).await;
                return Err(RpcError::new(
                    "blocked",
                    "CLI worker is waiting for interactive input during investigation",
                    "resolve the worker prompt, then retry",
                ));
            }
            if !wait_res.ended || !matches!(wait_res.status.as_deref(), Some("idle" | "done")) || !cli_live {
                stop_explore_turn(core, sub_target).await;
                return Err(RpcError::new(
                    "unavailable",
                    format!("investigation ended with {} ({:?})", wait_res.reason, wait_res.status),
                    "check the CLI worker status and retry",
                ));
            }
            if outcome.cancelled {
                stop_explore_turn(core, sub_target).await;
                return Err(RpcError::new("cancelled", "investigation was cancelled", "retry the investigation"));
            }
            // Prefer this turn's final structured assistant block; otherwise isolate only this
            // turn's screen output (prompt echo or scroll/append diff), never the whole screen.
            let raw_reply = match final_assistant_text(&turn_entries) {
                Some(Ok(text)) => text,
                Some(Err(err)) => return Err(err),
                None => {
                    let post_screen = cli_screen_text(core, sub_tid);
                    cli_screen_output(&pre_screen, &post_screen, &flat)?
                }
            };
            Ok((raw_reply, outcome.usage))
        }
    }
}

impl PairRuntime {
    pub async fn explore(&self, core: &Arc<Core>, p: PairExploreParams) -> Result<PairExploreResult, RpcError> {
        if p.task.trim().is_empty() || p.task.len() > MAX_SPEC_FIELD_BYTES {
            return Err(RpcError::invalid_params("provide a question of at most 8 KiB"));
        }
        match p.mode {
            PairExploreMode::Restricted => self.explore_restricted(core, p).await,
            PairExploreMode::Worker => self.explore_worker(core, p).await,
        }
    }

    fn record_exploration(&self, core: &Core, main: &str, bound_ms: u64, sample: PairExploreSample) {
        self.note_turn_pair_activity(core, main);
        self.update_binding_state(core, main, move |b| {
            if b.bound_ms != bound_ms {
                return;
            }
            if sample.mode == PairExploreMode::Worker {
                b.last_active_ms = now_ms();
            }
            b.explorations.push(sample);
            if b.explorations.len() > 32 {
                b.explorations.remove(0);
                b.explorations_trimmed = true;
            }
        });
    }

    async fn explore_restricted(&self, core: &Arc<Core>, p: PairExploreParams) -> Result<PairExploreResult, RpcError> {
        let (binding, guard) = self.owner_binding(core, p.main.as_deref(), p.caller.as_deref())?;
        eligibility::check_worker_access(core, &binding.main_addr)?;
        if binding.spec.kind != PairSubKind::Acp
            || !binding.spec.sandbox
            || crate::sandbox::sandbox_backend() != "bwrap"
        {
            return Err(RpcError::invalid_params(
                "restricted exploration requires an ACP worker, --sandbox true and working Linux bwrap",
            ));
        }
        let core = core.clone();
        // Finish cleanup even if a foreground RPC disconnects.
        tokio::spawn(async move {
            let _guard = guard;
            let (main, epoch) = (binding.main_addr.clone(), binding.bound_ms);
            let start = Instant::now();
            let result = run_restricted(core.clone(), binding, p.task).await;
            core.pair.record_exploration(&core, &main, epoch, sample(PairExploreMode::Restricted, start, &result));
            result
        })
        .await
        .map_err(|e| RpcError::internal(e.to_string()))?
    }

    async fn explore_worker(&self, core: &Arc<Core>, p: PairExploreParams) -> Result<PairExploreResult, RpcError> {
        self.assert_not_sub_caller(core, p.caller.as_deref())?;
        let (main_addr, _) = resolve_main_target(core, p.main.as_deref(), p.caller.as_deref(), true)?;
        eligibility::check_worker_access(core, &main_addr)?;
        takeover::check_caller(core, &main_addr, p.caller.as_deref())?;
        let guard = self.dispatch_lock_for(&main_addr).try_lock_owned().map_err(|_| {
            RpcError::new(
                "busy",
                format!("paired sub-agent for {main_addr} is executing a dispatch"),
                "wait for the current dispatch to finish before exploring",
            )
        })?;
        let binding = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.state.bindings.get(&main_addr).cloned().ok_or_else(|| {
                RpcError::new(
                    "not_found",
                    format!("{main_addr} has no paired sub-agent"),
                    "bind one first with `h2 pair bind --agent <preset>`",
                )
            })?
        };
        if binding.takeover.is_some() {
            return Err(RpcError::new(
                "invalid_state",
                "main owns this checkout",
                "use pair finish or rollback before exploring",
            ));
        }
        if binding.active_dispatch_id.is_some()
            || matches!(binding.status, PairStatus::Dispatching | PairStatus::Reviewing)
        {
            return Err(RpcError::new(
                "busy",
                format!("paired sub-agent for {main_addr} is busy"),
                "wait for the current dispatch to finish before exploring",
            ));
        }
        let view = enrich_binding(core, binding.clone());
        if view.sub_live
            && (matches!(view.sub_state.as_deref(), Some("working" | "blocked"))
                || view.pending_permission.is_some()
                || view.pending_question.is_some())
        {
            return Err(RpcError::new(
                "busy",
                "the paired sub-agent is still working or waiting for input",
                "wait for it to finish or resolve prompts before exploring",
            ));
        }
        if view.reviewer_live && view.reviewer_state.as_deref() == Some("working") {
            return Err(RpcError::new(
                "busy",
                "the paired reviewer is still working",
                "wait for review to finish before exploring",
            ));
        }
        if let Some(TargetKey::Agent(sub_id)) = binding.sub_addr.as_deref().and_then(super::parse_sub_target)
            && core.lock().inboxes.get(&sub_id).is_some_and(|q| !q.is_empty())
        {
            return Err(RpcError::new(
                "busy",
                "the paired sub-agent has queued input",
                "wait for the current turn to finish before exploring",
            ));
        }
        let core = core.clone();
        // Keep the worker/checkout and drift check alive for cleanup even if the caller disconnects.
        tokio::spawn(async move {
            let _guard = guard;
            let cancel = core.pair.begin_cancellable_op(&main_addr, "explore", "prepare_checkout");
            run_worker(core, binding, p.task, cancel).await
        })
        .await
        .map_err(|e| RpcError::internal(e.to_string()))?
    }
}

async fn run_restricted(
    core: Arc<Core>,
    binding: PairBinding,
    question: String,
) -> Result<PairExploreResult, RpcError> {
    let start = Instant::now();
    let owner = binding.cwd.clone();
    if crate::worktree::normalize_owner(Path::new(&owner)).is_err()
        && let Some(error) = super::isolation::multi_repo_isolation_error(&owner)
    {
        return Err(error);
    }
    let parent = core.pair.state_dir().join("explore");
    let (checkout, cwd, base) = tokio::task::spawn_blocking(move || {
        let norm = worktree::normalize_owner(Path::new(&owner))?;
        let base = worktree::snapshot::current(&norm)?.commit;
        let (checkout, cwd) = explore_env::prepare_at(&norm.repo_root, &norm.subdir, &parent, &base)?;
        Ok::<_, String>((checkout, cwd, base))
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?
    .map_err(RpcError::internal)?;
    let main = binding.main_addr.clone();
    let spec = binding.spec;
    let agent = spawn_pair_agent(
        &core,
        PairSpawnSpec {
            agent: spec.agent,
            model: spec.model,
            effort: spec.effort,
            fast: spec.fast,
            cwd: cwd.to_string_lossy().into_owned(),
            parent: main.clone(),
            title: "Pair investigation".into(),
            system_prompt: None,
            sandbox: true,
            permissions: PermissionMode::DenyAll,
            review_owner: Some(binding.cwd),
            labels: BTreeMap::from([
                ("pair.role".into(), "explorer".into()),
                ("pair.access".into(), "restricted".into()),
                ("pair.main".into(), main.clone()),
            ]),
            env: BTreeMap::from([("H2_PAIR_ROLE".into(), "explorer".into()), ("H2_PAIR_MAIN".into(), main.clone())]),
            resume: None,
        },
    )
    .await?;
    let id = agent.agent_id;
    let target = TargetKey::Agent(id);
    let prompt = build_explore_prompt(&question, &base, false, false);
    let result = async {
        let sent = core.send(id, &prompt, false, None, Some(&main)).await?;
        let wait = core
            .wait(
                target,
                WaitSpec { output: None, timeout: Some(Duration::from_secs(300)), after_turn: Some(sent.after_turn) },
                None,
            )
            .await;
        if !wait.ended || wait.status.as_deref() != Some("idle") {
            return Err(RpcError::new(
                "unavailable",
                format!("investigation ended with {} ({:?})", wait.reason, wait.status),
                "check the ACP adapter and sandbox",
            ));
        }
        Ok(extract_acp_turn_slice(&core, id, 0, sent.after_turn).0)
    }
    .await;
    let usage = take_acp_turn_span_outcome(&core, id, 0, 0).usage;
    terminate_sub_targets(&core, &[target], true).await;
    let findings = tokio::task::spawn_blocking(move || {
        let findings = result.and_then(|reply| parse_reply(&reply, &cwd));
        let changed = checkout.inspect().map_err(RpcError::internal)?;
        if !changed.is_empty() {
            return Err(RpcError::new(
                "invalid_state",
                format!("investigation modified its isolated checkout; changed paths: {}", bounded_paths(changed)),
                "inspect the change and retry the investigation",
            ));
        }
        findings
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))??;
    Ok(PairExploreResult {
        main_addr: main,
        mode: PairExploreMode::Restricted,
        worktree: None,
        base_commit: base,
        findings,
        elapsed_ms: start.elapsed().as_millis() as u64,
        usage: (!usage.is_empty()).then_some(usage),
    })
}

fn sample(mode: PairExploreMode, start: Instant, result: &Result<PairExploreResult, RpcError>) -> PairExploreSample {
    let value = result.as_ref().ok();
    PairExploreSample {
        mode,
        ok: value.is_some(),
        elapsed_ms: value.map_or_else(|| start.elapsed().as_millis() as u64, |r| r.elapsed_ms),
        usage: value.and_then(|r| r.usage.clone()),
    }
}

async fn run_worker(
    core: Arc<Core>,
    binding: PairBinding,
    question: String,
    cancel: super::bindings::OpCancelGuard,
) -> Result<PairExploreResult, RpcError> {
    let main_addr = binding.main_addr.clone();
    let bound_ms = binding.bound_ms;
    let start = Instant::now();
    let result = run_worker_inner(&core, binding, question, &cancel).await;
    // Refresh activity even on failure so the idle reaper cannot hibernate a worker just used
    // for an investigation while the binding still retains its context.
    core.pair.record_exploration(&core, &main_addr, bound_ms, sample(PairExploreMode::Worker, start, &result));
    result
}

async fn run_worker_inner(
    core: &Arc<Core>,
    binding: PairBinding,
    question: String,
    cancel: &super::bindings::OpCancelGuard,
) -> Result<PairExploreResult, RpcError> {
    let start = Instant::now();
    let main_addr = binding.main_addr.clone();
    if cancel.is_cancelled() {
        return Err(RpcError::new("cancelled", "investigation was cancelled", "retry the investigation"));
    }
    let (binding, decision) = core.pair.prepare_explore_checkout(binding).await?;
    let iso = decision.ctx;
    let base = iso.base_commit.clone();
    if cancel.is_cancelled() {
        return Err(RpcError::new("cancelled", "investigation was cancelled", "retry the investigation"));
    }
    cancel.set_phase("ensure_worker");
    let (sub_target, sub_addr, freshly_spawned, use_quiet) = core.pair.ensure_sub_agent(core, &binding).await?;
    if freshly_spawned && !super::is_main_open(core, &main_addr) {
        super::terminate_sub_targets(core, &[sub_target], true).await;
        return Err(RpcError::new("unavailable", format!("main session {main_addr} closed while starting worker"), ""));
    }
    if binding.sub_addr.as_deref() != Some(sub_addr.as_str()) {
        let bound_ms = binding.bound_ms;
        let addr = sub_addr.clone();
        core.pair.update_binding_state(core, &main_addr, move |b| {
            if b.bound_ms == bound_ms {
                b.sub_addr = Some(addr);
                b.last_active_ms = now_ms();
                b.updated_ms = b.last_active_ms;
            }
        });
    }
    let prompt = build_explore_prompt(&question, &base, true, decision.preserved);
    cancel.set_phase("snapshot_before");
    let before = snapshot(iso.clone(), "before investigation", cancel.flag()).await?;
    if cancel.is_cancelled() {
        return Err(RpcError::new("cancelled", "investigation was cancelled", "retry the investigation"));
    }
    cancel.set_phase("running_worker");
    let turn = run_worker_turn(
        core,
        &binding,
        &iso,
        sub_target,
        &sub_addr,
        &main_addr,
        &question,
        &prompt,
        freshly_spawned,
        use_quiet,
    )
    .await;
    if cancel.is_cancelled() {
        return Err(RpcError::new("cancelled", "investigation was cancelled", "retry the investigation"));
    }
    cancel.set_phase("snapshot_after");
    let after = snapshot(iso.clone(), "after investigation", cancel.flag()).await?;
    if after.fingerprint != before.fingerprint {
        return Err(drift_error(&iso, &before, &after));
    }
    let (reply, usage) = turn?;
    let cwd = iso.exec_cwd();
    let findings = tokio::task::spawn_blocking(move || parse_reply(&reply, &cwd))
        .await
        .map_err(|e| RpcError::internal(e.to_string()))??;
    Ok(PairExploreResult {
        main_addr,
        mode: PairExploreMode::Worker,
        worktree: Some(iso.worktree_dir.to_string_lossy().into_owned()),
        base_commit: base,
        findings,
        elapsed_ms: start.elapsed().as_millis() as u64,
        usage: (!usage.is_empty()).then_some(usage),
    })
}

#[test]
fn reject_bad_citations_and_unbounded_output() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (path, line) in
        [("Cargo.toml", 0), ("Cargo.toml", 99999), ("../Cargo.toml", 1), ("/etc/hosts", 1), ("missing", 1)]
    {
        let value = json!({"summary":"ok","callChain":[],"evidence":[{"path":path,"line":line,"reason":"x"}],"openQuestions":[]});
        assert!(parse(&value.to_string(), dir).is_err());
    }
    assert!(parse(&"x".repeat(13000), dir).is_err());
}

#[test]
fn only_trailing_final_report_is_accepted() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let valid = json!({
        "summary":"ok",
        "callChain":["f"],
        "evidence":[{"path":"Cargo.toml","line":1,"reason":"line"}],
        "openQuestions":[]
    })
    .to_string();
    assert_eq!(parse_reply(&valid, dir).unwrap().summary, "ok");
    assert_eq!(parse_reply(&format!("progress\n```json\n{valid}\n```\n"), dir).unwrap().summary, "ok");
    assert_eq!(parse_reply(&format!("checking files...\n{valid}"), dir).unwrap().summary, "ok");
    // A valid older report before an invalid or truncated final result is never accepted.
    assert!(parse_reply(&format!("{valid}\nnot json final"), dir).is_err());
    assert!(parse_reply(&format!("{valid}\n{{\"summary\":\"broken\"}}"), dir).is_err());
    assert!(parse_reply(&format!("{valid}\n{{\"summary\":\"truncated\""), dir).is_err());
    assert!(parse_reply(&format!("progress {valid} trailing"), dir).is_err());
    // Long runs of unmatched opening braces stay linear and never rescan.
    let mut braces = "{".repeat(20_000);
    braces.push_str(" }");
    assert!(parse_reply(&braces, dir).is_err());
}

#[test]
fn cli_screen_output_isolates_current_turn_without_full_screen_fallback() {
    let prompt = "[Pair Investigation] Read-only investigation in your worktree. Question: explain Cargo.toml";
    let pre = "old-report\nline a\nline b\nline c";
    let post = "line b\nline c\nprogress\nnew-report";
    let out = cli_screen_output(pre, post, prompt).unwrap();
    assert_eq!(out, "progress\nnew-report");
    assert!(!out.contains("old-report"));
    assert!(cli_screen_output("old-report\nline a", "unrelated screen", prompt).is_err());

    // Echoed prompt (including a valid-looking JSON report inside the question) is removed.
    let question_json = r#"{"summary":"echoed","callChain":["echo"],"evidence":[{"path":"Cargo.toml","line":1,"reason":"echo"}],"openQuestions":[]}"#;
    let echoed = format!("[Pair Investigation] Read-only investigation Question: {question_json}");
    assert!(cli_screen_output("", question_json, &echoed).is_err());
    assert!(cli_screen_output("old", &format!("old\n{echoed}"), &echoed).is_err());
    let wrapped = echoed.replace("Question:", "Question:\n");
    let post_echo = format!("old screen\n{wrapped}\nnot json final\n");
    let out = cli_screen_output("old screen", &post_echo, &echoed).unwrap();
    assert_eq!(out.trim(), "not json final");
    assert!(!out.contains("echoed"));

    // Without an echoed prompt, an append still works; repeated old echo is not treated as new.
    assert_eq!(cli_screen_output("old", "old\nfresh output", prompt).unwrap(), "fresh output");
    let prior_echo = format!("{echoed}\nold output");
    let same_echo_post = format!("{prior_echo}\nnew output");
    assert_eq!(cli_screen_output(&prior_echo, &same_echo_post, &echoed).unwrap(), "new output");

    // Shared title/status lines or a moved old report do not prove an append boundary.
    let old = r#"{"summary":"old","callChain":["old"],"evidence":[{"path":"Cargo.toml","line":1,"reason":"old"}],"openQuestions":[]}"#;
    let pre_status = format!("Title\n{old}\nstatus A");
    assert!(cli_screen_output(&pre_status, &format!("Title\n{old}\nstatus B"), prompt).is_err());
    assert!(cli_screen_output(&pre_status, &format!("Title\nstatus B\n{old}"), prompt).is_err());
    let identical = format!("Title\n{old}");
    assert!(cli_screen_output(&identical, &identical, prompt).is_err());
}

#[test]
fn final_assistant_stops_at_user_or_error_boundary() {
    use crate::transcript::Entry;
    let assistant = Entry::Assistant { turn: 1, text: "report".into(), attachments: vec![], ts_ms: 1 };
    let user = Entry::User { turn: 2, from: None, text: "next".into(), attachments: vec![], ts_ms: 2 };
    let error = Entry::Error { turn: 2, message: "failed".into(), ts_ms: 2 };
    assert_eq!(final_assistant_text(&[user.clone(), assistant.clone()]).unwrap().unwrap(), "report");
    assert!(final_assistant_text(&[assistant.clone(), user.clone()]).unwrap().is_err());
    assert!(final_assistant_text(&[assistant, error]).unwrap().is_err());
    assert!(final_assistant_text(&[user]).unwrap().is_err());
    assert!(final_assistant_text(&[]).is_none());
}

#[test]
fn unified_path_states_report_provider_deletion_and_changes() {
    let before =
        BTreeMap::from([("doc/note".to_string(), "h:aaa".to_string()), ("doc/keep".to_string(), "h:same".to_string())]);
    let after =
        BTreeMap::from([("doc/keep".to_string(), "h:same".to_string()), ("doc/new".to_string(), "h:bbb".to_string())]);
    let mut changed = Vec::new();
    push_changed_paths(&before, &after, &mut changed);
    assert!(changed.contains(&"doc/note".to_string()), "{changed:?}");
    assert!(changed.contains(&"doc/new".to_string()), "{changed:?}");
    assert!(!changed.contains(&"doc/keep".to_string()), "{changed:?}");
    let mut deleted = Vec::new();
    push_changed_paths(&before, &BTreeMap::new(), &mut deleted);
    assert!(deleted.contains(&"doc/note".to_string()), "{deleted:?}");
}

#[test]
fn bounded_paths_are_deterministic_and_capped() {
    let paths: Vec<String> = (0..20).map(|i| format!("src/file{i}.rs")).collect();
    let listed = bounded_paths(paths);
    assert!(listed.contains("src/file0.rs"), "{listed}");
    assert!(listed.contains("+8 more"), "{listed}");
    let long = vec![format!("dir/{}", "x".repeat(400))];
    assert!(bounded_paths(long).chars().count() <= 520);
}
