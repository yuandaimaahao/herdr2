//! Pair Reviewer: an optional independent read-only agent bound alongside a paired sub-agent.
//!
//! After each dispatch whose sub-agent turn + `verify` pass, Core lazily spawns the reviewer
//! (labels `pair.role=reviewer`, `pair.access=readonly`), sends it one audit prompt containing
//! the task spec, verify summary, sub reply summary, and the checkpoint diff, then parses its
//! JSON verdict (`approved` / `changes_requested`) and findings. An N-round circuit breaker
//! (`max_rounds`, default 2) bounds rework loops before fixes hand off to the main agent.

use super::DispatchFinalizeCtx;
use super::types::*;
use super::verify::{build_review_diff_excerpt, compute_unhinted_files};
use crate::api::run::{PairCliSpawnSpec, PairSpawnSpec, spawn_pair_agent, spawn_pair_cli_terminal};
use crate::checkpoint::{self, CheckpointFileStat};
use crate::permissions::PermissionMode;
use crate::rpc::RpcError;
use crate::runtime::{Core, TargetKey, now_ms};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_REVIEW_PATCH_BYTES: usize = 24 * 1024;
const MAX_REVIEW_REPLY_BYTES: usize = 8 * 1024;
const MAX_REVIEW_PROMPT_TASK_BYTES: usize = 4 * 1024;

/// One reviewer audit request assembled by `finalize_dispatch`.
pub(crate) struct ReviewTurnInput<'a> {
    pub reviewer: &'a PairReviewerSpec,
    pub round: u32,
    pub files: &'a [CheckpointFileStat],
    pub diff_excerpt: &'a str,
    pub verify: Option<&'a PairVerifyResult>,
    pub sub_reply: &'a str,
    pub prior_review: Option<&'a PairReviewResult>,
}

impl super::PairRuntime {
    /// Ensures a live reviewer session exists for `binding`, reusing a healthy one or spawning
    /// a fresh read-only reviewer (`a*` ACP or `t*` CLI). Reviewers spawn lazily on first review.
    /// Returns `(target, address, freshly_spawned, use_quiet)` mirroring `ensure_sub_agent`.
    pub(crate) async fn ensure_reviewer_agent(
        &self,
        core: &Arc<Core>,
        binding: &PairBinding,
    ) -> Result<(TargetKey, String, bool, bool), RpcError> {
        let rev = binding
            .spec
            .active_reviewer()
            .ok_or_else(|| RpcError::internal("reviewer is not enabled on this binding"))?;
        let custom_argv = !rev.argv.is_empty();
        if let Some(addr) = &binding.reviewer_addr
            && let Some(tk) = super::parse_sub_target(addr)
        {
            let kind_matches = matches!(
                (rev.kind, tk),
                (PairSubKind::Acp, TargetKey::Agent(_)) | (PairSubKind::Cli, TargetKey::Terminal(_))
            );
            if kind_matches && super::is_sub_target_live(&core.lock(), tk, custom_argv) {
                let use_quiet = match tk {
                    TargetKey::Terminal(tid) => super::infer_cli_use_quiet(core, tid, custom_argv),
                    TargetKey::Agent(_) => false,
                };
                return Ok((tk, addr.clone(), false, use_quiet));
            }
            // Stale/crashed reviewer: detach the address so a fresh one spawns below.
            {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(b) = inner.state.bindings.get_mut(&binding.main_addr)
                    && b.reviewer_addr.as_deref() == Some(addr.as_str())
                {
                    b.reviewer_addr = None;
                    self.persist_state_locked(&inner.state);
                }
            }
            super::terminate_sub_targets(core, &[tk], true).await;
        }

        let base_name = if rev.agent.trim().is_empty() {
            rev.argv.first().map(String::as_str).unwrap_or("cli").to_string()
        } else {
            rev.agent.clone()
        };
        let display_label = match rev.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(m) => {
                let short_m = m.rsplit('/').next().unwrap_or(m);
                format!("{base_name} · {short_m}")
            }
            None => base_name,
        };
        let mut labels = BTreeMap::new();
        labels.insert("pair.role".into(), "reviewer".into());
        labels.insert("pair.access".into(), "readonly".into());
        labels.insert("pair.main".into(), binding.main_addr.clone());
        labels.insert("pair.kind".into(), rev.kind.as_str().into());
        labels.insert("pair.display".into(), display_label.clone());
        let mut env = BTreeMap::new();
        env.insert("H2_PAIR_ROLE".into(), "reviewer".into());
        env.insert("H2_PAIR_MAIN".into(), binding.main_addr.clone());

        match rev.kind {
            PairSubKind::Acp => {
                let spawned = spawn_pair_agent(
                    core,
                    PairSpawnSpec {
                        agent: rev.agent.clone(),
                        cwd: binding.cwd.clone(),
                        parent: binding.main_addr.clone(),
                        title: display_label,
                        labels,
                        env,
                        model: rev.model.clone(),
                        effort: rev.effort.clone(),
                        fast: rev.fast,
                        permissions: PermissionMode::ApproveReads,
                        sandbox: binding.spec.sandbox,
                        system_prompt: None,
                        access: crate::drove::types::RoleAccessMode::Readonly,
                    },
                )
                .await?;
                Ok((TargetKey::Agent(spawned.agent_id), spawned.address, true, false))
            }
            PairSubKind::Cli => {
                let spawned = spawn_pair_cli_terminal(
                    core,
                    PairCliSpawnSpec {
                        agent: rev.agent.clone(),
                        argv: rev.argv.clone(),
                        cwd: binding.cwd.clone(),
                        parent: binding.main_addr.clone(),
                        title: display_label,
                        labels,
                        env,
                        model: rev.model.clone(),
                        effort: rev.effort.clone(),
                        permissions: PermissionMode::ApproveReads,
                        sandbox: binding.spec.sandbox,
                        access: crate::drove::types::RoleAccessMode::Readonly,
                    },
                )
                .await?;
                Ok((TargetKey::Terminal(spawned.agent_id), spawned.address, true, spawned.use_quiet))
            }
        }
    }
}

/// Builds the one-shot reviewer audit prompt for a dispatch review round.
pub(crate) fn build_review_prompt(
    ctx: &DispatchFinalizeCtx,
    input: &ReviewTurnInput<'_>,
    cumulative_patch: Option<&str>,
) -> String {
    let rev = input.reviewer;
    let mut body = format!(
        "[Pair Review {round}/{max_rounds} for dispatch {dispatch_id}]\n\
         You are the INDEPENDENT READ-ONLY REVIEWER auditing a sub-agent's completed work. NEVER edit, write, or delete any file — audit only (your write/execute tool requests are auto-denied).\n\
         Task spec given to the sub-agent:\n{task}",
        round = input.round,
        max_rounds = rev.max_rounds,
        dispatch_id = ctx.dispatch_id,
        task = clip(&ctx.task, MAX_REVIEW_PROMPT_TASK_BYTES),
    );
    if !ctx.files_hint.is_empty() {
        body.push_str(&format!("\n\nFocus files: {}", ctx.files_hint.join(", ")));
    }
    if let Some(acc) = ctx.acceptance.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        body.push_str(&format!("\n\nAcceptance criteria:\n{}", clip(acc, MAX_REVIEW_PROMPT_TASK_BYTES)));
    }
    if let Some(cons) = ctx.constraints.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        body.push_str(&format!("\n\nConstraints:\n{}", clip(cons, MAX_REVIEW_PROMPT_TASK_BYTES)));
    }
    if let Some(v) = input.verify {
        let outcome = if v.ok { "PASS".to_string() } else { format!("FAIL (exit {:?})", v.exit_code) };
        body.push_str(&format!("\n\nIndependent verify [{outcome}]: `{}`", v.cmd));
        if !v.output.trim().is_empty() {
            body.push_str(&format!("\nVerify output tail: {}", tail_clip(v.output.trim(), 600)));
        }
    } else {
        body.push_str("\n\nIndependent verify: none configured for this dispatch.");
    }
    if !input.sub_reply.trim().is_empty() {
        body.push_str(&format!(
            "\n\nSub-agent reply summary:\n{}",
            clip(input.sub_reply.trim(), MAX_REVIEW_PROMPT_TASK_BYTES)
        ));
    }
    if !input.files.is_empty() {
        let stat: Vec<String> =
            input.files.iter().take(24).map(|f| format!("{} (+{} / -{})", f.path, f.added, f.deleted)).collect();
        body.push_str(&format!("\n\nChanged files: {}", stat.join(", ")));
    } else if input.round == 1 {
        body.push_str(
            "\n\nNote: no local git diff was captured for this dispatch (e.g. `--review force`, or the edits \
             live in an external/remote workspace this checkpoint system cannot see). Audit using the task spec, \
             the verify output, the sub-agent reply, and read-only tools as needed to inspect the affected code.",
        );
    }

    if input.round == 1 {
        body.push_str("\n\nFull patch for this dispatch (read the actual files for full context where needed):");
        let patch =
            if input.diff_excerpt.trim().is_empty() { "(no diff excerpt captured)" } else { input.diff_excerpt.trim() };
        body.push_str(&format!("\n```diff\n{}\n```", clip(patch, MAX_REVIEW_PATCH_BYTES)));
    } else {
        body.push_str(&format!(
            "\n\nThis is REWORK REVIEW round {round}/{max_rounds}. Verify whether the prior findings below were actually resolved, then check the new delta for regressions. Do NOT re-raise resolved issues and do NOT add brand-new minor nitpicks on code the rework did not touch.",
            round = input.round,
            max_rounds = rev.max_rounds,
        ));
        if let Some(prev) = input.prior_review {
            body.push_str(&format!("\nPrior round {} findings:", prev.round));
            for f in prev.findings.iter().take(12) {
                let loc = f.file.as_deref().map(|p| format!(" `{p}`")).unwrap_or_default();
                body.push_str(&format!("\n- [{}]{} {}", f.severity, loc, f.message));
            }
            if prev.findings.is_empty() {
                body.push_str("\n- (none parsed; rely on the prior summary)");
                if !prev.summary.is_empty() {
                    body.push_str(&format!("\n- prior summary: {}", clip(&prev.summary, 600)));
                }
            }
        }
        if let Some(cum) = cumulative_patch.map(str::trim).filter(|s| !s.is_empty()) {
            body.push_str(&format!(
                "\n\nCumulative patch since review round 1:\n```diff\n{}\n```",
                clip(cum, MAX_REVIEW_PATCH_BYTES / 2)
            ));
        }
        body.push_str(&format!(
            "\n\nLatest rework delta:\n```diff\n{}\n```",
            clip(
                if input.diff_excerpt.trim().is_empty() { "(no delta captured)" } else { input.diff_excerpt.trim() },
                MAX_REVIEW_PATCH_BYTES / 2
            )
        ));
    }

    body.push_str(&format!(
        "\n\nAudit focus: requirement completeness vs the task spec and acceptance criteria; logic, concurrency, and edge-case bugs; caller/API contract regressions. Skip subjective style nitpicks.\n\
         {}\n\
         End your response with EXACTLY ONE fenced JSON block (or a <pair-review>{{...}}</pair-review> tag):\n\
         ```json\n{{\"verdict\":\"approved\"|\"changes_requested\",\"summary\":\"1-3 sentence audit conclusion\",\"findings\":[{{\"severity\":\"blocker\"|\"major\"|\"minor\",\"file\":\"path\",\"line\":1,\"message\":\"concrete defect + why it matters\"}}]}}\n\
         ```\n\
         Return an empty findings array with verdict \"approved\" when the work is correct and complete.",
        audit_guidance_line(input.files, input.diff_excerpt),
    ));
    body
}

/// Final audit-guidance sentence. With a local diff, stay patch-focused. With none captured
/// (forced review of remote/external edits), allow targeted read-only inspection of the affected
/// implementation files — never broad repo scans or build artifacts in either case.
fn audit_guidance_line(files: &[CheckpointFileStat], diff_excerpt: &str) -> &'static str {
    if files.is_empty() && diff_excerpt.trim().is_empty() {
        "No local patch was captured for this dispatch: audit from the task spec, verify output, and \
         sub-agent reply, using targeted read-only inspection of the affected implementation files \
         as needed to confirm the reported behaviour — still no broad repo scans or build artifacts."
    } else {
        "Rely primarily on the supplied patch and verify output; inspect additional source files \
         only when needed to verify caller/type contracts (no broad repo scans or build artifacts)."
    }
}

fn clip(s: &str, max_bytes: usize) -> String {
    let (out, _) = super::prompts::truncate_utf8(s.trim(), max_bytes);
    out
}

/// Last `max_bytes` of `s` (UTF-8 boundary safe, prefixed with `…` when clipped) so the
/// `test result:` / failure summary lines at the end of verify output stay visible.
fn tail_clip(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut start = s.len() - max_bytes;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &s[start..])
}

/// Resilient verdict parser: `<pair-review>` tag, last fenced JSON block, any JSON object with a
/// verdict-ish key, or a plain `VERDICT: APPROVED|CHANGES_REQUESTED` fallback line.
pub(crate) fn parse_review_reply(raw: &str) -> PairReviewResult {
    let (reply, _) = super::prompts::truncate_utf8(raw.trim(), MAX_REVIEW_REPLY_BYTES * 2);
    let mut result =
        parse_review_json_candidates(&reply).or_else(|| parse_review_verdict_line(&reply)).unwrap_or_else(|| {
            PairReviewResult {
                reviewer_addr: String::new(),
                verdict: "error".into(),
                round: 0,
                max_rounds: 0,
                handoff_to_main: false,
                summary: "reviewer reply contained no parseable verdict".into(),
                findings: Vec::new(),
                raw_reply: String::new(),
                usage: None,
                duration_ms: 0,
            }
        });
    result.raw_reply = {
        let (rr, _) = super::prompts::truncate_utf8(raw.trim(), MAX_REVIEW_REPLY_BYTES);
        rr
    };
    result
}

fn parse_review_json_candidates(reply: &str) -> Option<PairReviewResult> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(start) = reply.rfind("<pair-review>")
        && let Some(end) = reply.rfind("</pair-review>")
        && start < end
    {
        candidates.push(reply[start + "<pair-review>".len()..end].trim().to_string());
    }
    let mut fenced: Vec<String> = Vec::new();
    let mut in_block = false;
    let mut block = String::new();
    for line in reply.lines() {
        let t = line.trim();
        if t.starts_with("```") {
            if in_block {
                fenced.push(block.trim().to_string());
                block.clear();
            }
            in_block = !in_block;
            continue;
        }
        if in_block {
            block.push_str(line);
            block.push('\n');
        }
    }
    if in_block && !block.trim().is_empty() {
        fenced.push(block.trim().to_string());
    }
    // Prefer the last fenced block (models put the final answer last).
    for f in fenced.into_iter().rev() {
        candidates.push(f);
    }
    // Bare first JSON object as a last resort.
    candidates.push(reply.trim().to_string());

    for cand in candidates {
        let Some(obj) = extract_json_object(&cand) else { continue };
        let Some(verdict) = json_verdict(&obj) else { continue };
        let findings = parse_findings(&obj);
        let summary = obj
            .get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        return Some(PairReviewResult {
            reviewer_addr: String::new(),
            verdict,
            round: 0,
            max_rounds: 0,
            handoff_to_main: false,
            summary,
            findings,
            raw_reply: String::new(),
            usage: None,
            duration_ms: 0,
        });
    }
    None
}

fn extract_json_object(text: &str) -> Option<Value> {
    let start = text.find('{')?;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (idx, ch) in text[start..].char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return serde_json::from_str(&text[start..start + idx + ch.len_utf8()]).ok();
                }
            }
            _ => {}
        }
    }
    None
}

fn json_verdict(obj: &Value) -> Option<String> {
    let raw = obj
        .get("verdict")
        .or_else(|| obj.get("review_status"))
        .or_else(|| obj.get("reviewStatus"))
        .or_else(|| obj.get("status"))
        .map(|v| match v {
            Value::String(s) => s.trim().to_ascii_lowercase(),
            Value::Bool(b) => b.then_some("approved".into()).unwrap_or_else(|| "changes_requested".into()),
            _ => String::new(),
        })
        .or_else(|| obj.get("approved").and_then(Value::as_bool).map(|b| b.to_string()))?;
    let norm = raw.trim().to_ascii_lowercase().replace([' ', '-'], "_");
    match norm.as_str() {
        "approved" | "approve" | "accepted" | "accept" | "ok" | "pass" | "passed" | "true" => Some("approved".into()),
        "changes_requested" | "changesrequest" | "change_requested" | "request_changes" | "changes" | "rejected"
        | "reject" | "failed" | "false" | "needs_changes" | "needs_change" => Some("changes_requested".into()),
        _ => None,
    }
}

fn parse_findings(obj: &Value) -> Vec<PairReviewFinding> {
    let mut out = Vec::new();
    let Some(arr) = obj.get("findings").or_else(|| obj.get("issues")).and_then(Value::as_array) else {
        return out;
    };
    for f in arr.iter().take(32) {
        let Some(message) = f.get("message").or_else(|| f.get("issue")).and_then(Value::as_str) else {
            continue;
        };
        let message = message.trim().to_string();
        if message.is_empty() {
            continue;
        }
        let severity = f
            .get("severity")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| matches!(s.as_str(), "blocker" | "major" | "minor"))
            .unwrap_or_else(|| "major".into());
        out.push(PairReviewFinding {
            severity,
            file: f.get("file").or_else(|| f.get("path")).and_then(Value::as_str).map(str::to_string),
            line: f
                .get("line")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
                .and_then(|l| u32::try_from(l).ok()),
            message,
        });
    }
    out
}

fn parse_review_verdict_line(reply: &str) -> Option<PairReviewResult> {
    let line = reply.lines().rev().find(|l| l.to_ascii_lowercase().contains("verdict"))?.to_ascii_lowercase();
    let verdict = if line.contains("approved") || line.contains("approve") {
        "approved"
    } else if line.contains("changes_requested") || line.contains("changes requested") || line.contains("reject") {
        "changes_requested"
    } else {
        return None;
    };
    Some(PairReviewResult {
        reviewer_addr: String::new(),
        verdict: verdict.into(),
        round: 0,
        max_rounds: 0,
        handoff_to_main: false,
        summary: "verdict parsed from plain-text fallback line".into(),
        findings: Vec::new(),
        raw_reply: String::new(),
        usage: None,
        duration_ms: 0,
    })
}

/// Extracts the cumulative patch (`base_ref..post_ref`) used by rework review rounds.
pub(crate) async fn cumulative_patch_since_base(cwd: &str, base_ref: &str, post_ref: &str) -> Option<String> {
    let cwd = cwd.to_string();
    let base = base_ref.to_string();
    let post = post_ref.to_string();
    tokio::task::spawn_blocking(move || -> Option<String> {
        let repo = checkpoint::probe_repo(Path::new(&cwd))?;
        let diff = checkpoint::diff_checkpoints(&repo, 0, 1, &base, &post).ok()?;
        let (excerpt, _) = build_review_diff_excerpt(&diff.patch, MAX_REVIEW_PATCH_BYTES);
        (!excerpt.trim().is_empty()).then_some(excerpt)
    })
    .await
    .ok()
    .flatten()
}

/// Sends one audit prompt to the live reviewer and waits for its turn to settle.
/// Returns `(raw_reply, usage, reviewer_live)`. Freshly spawned CLI reviewers boot through
/// the same readiness gate + bracketed-paste detection as CLI sub-agents.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_reviewer_turn(
    core: &Arc<Core>,
    ctx: &DispatchFinalizeCtx,
    rev: &PairReviewerSpec,
    reviewer_target: TargetKey,
    reviewer_addr: &str,
    prompt: &str,
    freshly_spawned: bool,
    use_quiet: bool,
    pre_context_used: u64,
) -> (String, PairTokenUsage, bool) {
    let custom_argv = !rev.argv.is_empty();
    let mut rctx = DispatchFinalizeCtx {
        core: core.clone(),
        main_addr: ctx.main_addr.clone(),
        sub_target: reviewer_target,
        sub_addr: reviewer_addr.to_string(),
        sub_agent_name: rev.agent.clone(),
        custom_argv,
        cwd: ctx.cwd.clone(),
        session_slug: ctx.session_slug.clone(),
        dispatch_id: ctx.dispatch_id.clone(),
        task_title: format!("review {}", ctx.task_title),
        task: prompt.to_string(),
        files_hint: Vec::new(),
        verify_cmd: None,
        strict_files: false,
        auto_fix: false,
        acceptance: None,
        constraints: None,
        pre_ref: None,
        checkpoint_skipped: true,
        pre_context_used,
        after_turn: 0,
        stall_timeout_secs: 0.0,
        created_ms: now_ms(),
        started_at: Instant::now(),
        reviewer: None,
        prior_review: None,
        prev_review_round: 0,
        prev_review_base_ref: None,
        main_turn: 0,
        review_mode: PairReviewMode::Auto,
    };
    let send_res = match reviewer_target {
        TargetKey::Agent(id) => core.send(id, prompt, false, None, Some(&ctx.main_addr)).await.map(|s| s.after_turn),
        TargetKey::Terminal(id) => {
            // Gate a freshly booted (or still-unreported) CLI reviewer on prompt readiness,
            // then honour bracketed paste so multi-section audit prompts stay one turn.
            let (term, reported) = {
                let st = core.lock();
                let t = st.pty_reg.terminals.get(&id);
                (t.map_or(0, |t| t.turn), t.is_some_and(|t| t.reported))
            };
            let needs_initial_gate = freshly_spawned || (term == 0 && !reported);
            if needs_initial_gate {
                match super::wait_for_cli_dispatch_ready(core, id, use_quiet).await {
                    super::CliReadyOutcome::Ready => {}
                    super::CliReadyOutcome::StartupDialog(_) => {
                        let msg = "reviewer CLI is waiting on a startup confirmation dialog".to_string();
                        return (msg, PairTokenUsage::default(), true);
                    }
                    super::CliReadyOutcome::Failed(msg) => {
                        return (
                            format!("reviewer CLI failed to become ready: {msg}"),
                            PairTokenUsage::default(),
                            false,
                        );
                    }
                }
            }
            if use_quiet {
                let deadline = Instant::now() + Duration::from_millis(600);
                while Instant::now() < deadline {
                    if core.lock().screens.get(&id).is_some_and(|s| s.dec_mode(2004)) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            let bracketed = core.lock().screens.get(&id).is_some_and(|s| s.dec_mode(2004));
            let flat = if !bracketed && prompt.contains('\n') {
                super::prompts::flatten_prompt_for_line_cli(prompt)
            } else {
                prompt.to_string()
            };
            core.pty_send(id, &flat, false, None).await.map(|s| s.turn)
        }
    };
    let after_turn = match send_res {
        Ok(t) => t,
        Err(err) => return (format!("reviewer send failed: {}", err.message), PairTokenUsage::default(), false),
    };
    rctx.after_turn = after_turn;
    let wait_res = super::telemetry::wait_while_sub_working(&rctx).await;
    match reviewer_target {
        TargetKey::Agent(sub_id) => {
            let mut outcome = {
                let mut map = core.pair.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
                map.remove(&(sub_id, after_turn.saturating_add(1)))
                    .or_else(|| map.remove(&(sub_id, after_turn)))
                    .unwrap_or_default()
            };
            let st = core.lock();
            let a = st.reg.agents.get(&sub_id);
            if outcome.usage.context_used == 0
                && let Some(post_ctx) = a.and_then(|a| a.context_usage.clone())
            {
                outcome.usage.context_used = post_ctx.used;
                outcome.usage.context_size = post_ctx.size;
            }
            if outcome.usage.context_used > 0 {
                outcome.usage.delta_context_tokens = outcome.usage.context_used.saturating_sub(rctx.pre_context_used);
            }
            let reply = st.transcripts.get(&sub_id).map(|t| t.render(None, true).0).unwrap_or_default();
            let live = a.is_some_and(super::is_acp_sub_healthy);
            (reply, outcome.usage, live)
        }
        TargetKey::Terminal(sub_tid) => {
            let (reply, _, _, live, post_ctx_usage, mut outcome, _) =
                super::telemetry::extract_cli_sub_post_turn(&rctx, sub_tid, &wait_res, false).await;
            if let Some(post_ctx) = post_ctx_usage {
                outcome.usage.context_used = post_ctx.used;
                outcome.usage.context_size = post_ctx.size;
                outcome.usage.delta_context_tokens = post_ctx.used.saturating_sub(rctx.pre_context_used);
            } else if outcome.usage.context_used > 0 {
                outcome.usage.delta_context_tokens = outcome.usage.context_used.saturating_sub(rctx.pre_context_used);
            }
            (reply, outcome.usage, live)
        }
    }
}

/// Guards against an unsandboxed CLI reviewer mutating tracked files mid-review: restores the
/// working tree to the verified `post_ref` snapshot whenever the reviewer somehow edited files.
pub(crate) async fn guard_reviewer_mutations(cwd: &str, post_ref: &str) -> bool {
    let cwd = cwd.to_string();
    let post = post_ref.to_string();
    let guard_ref = format!("{post}-rvguard");
    let restored = tokio::task::spawn_blocking(move || -> Option<bool> {
        let repo = checkpoint::probe_repo(Path::new(&cwd))?;
        checkpoint::capture_checkpoint(&repo, &guard_ref).ok()?;
        let cur = checkpoint::diff_checkpoints(&repo, 0, 1, &post, &guard_ref).ok()?;
        if cur.files.is_empty() {
            let _ = checkpoint::delete_pair_ref_names(&repo, &[guard_ref]);
            return Some(false);
        }
        let outcome = checkpoint::restore_pair_checkpoint(&repo, &post, Some(&guard_ref), Some(Path::new(&cwd)), false);
        let _ = checkpoint::delete_pair_ref_names(&repo, &[guard_ref]);
        Some(outcome.is_ok())
    })
    .await
    .ok()
    .flatten();
    restored.unwrap_or(false)
}

/// True when an unsandboxed CUSTOM CLI reviewer (custom `argv`, so no built-in preset read-only
/// flags) must be refused because it has neither a post-dispatch checkpoint nor a capturable git
/// baseline to restore from — nothing would enforce its read-only isolation.
fn refuse_unsandboxed_custom_cli(
    kind: PairSubKind,
    sandbox: bool,
    has_post_ref: bool,
    custom_argv: bool,
    has_baseline: bool,
) -> bool {
    kind == PairSubKind::Cli && !sandbox && !has_post_ref && custom_argv && !has_baseline
}

/// Best-effort pre-review baseline snapshot (hidden git ref) for unsandboxed CLI reviews that
/// have no post-dispatch checkpoint (e.g. `--review force` with `auto_checkpoint=false`).
/// Returns the ref name, or `None` when `cwd` is not a git repo / capture failed.
async fn capture_pre_review_baseline(ctx: &DispatchFinalizeCtx) -> Option<String> {
    let cwd = ctx.cwd.clone();
    let ref_name = super::pair_checkpoint_ref(&ctx.session_slug, &ctx.main_addr, &ctx.dispatch_id, "rvbase");
    tokio::task::spawn_blocking(move || -> Option<String> {
        let repo = checkpoint::probe_repo(Path::new(&cwd))?;
        checkpoint::capture_checkpoint(&repo, &ref_name).ok()?;
        Some(ref_name)
    })
    .await
    .ok()
    .flatten()
}

/// True when `hints` are completely disjoint from the previous dispatch's changed `files`
/// (a brand-new slice that may start a fresh review cycle after a handoff). Requires non-empty
/// `files` so a forced review with 0 local file changes never vacuously clears a `review_handoff`
/// (callers must use `--new-task` or a new user turn instead).
pub(crate) fn hints_disjoint_from_files(hints: &[String], files: &[CheckpointFileStat]) -> bool {
    !hints.is_empty()
        && !files.is_empty()
        && files.iter().all(|f| compute_unhinted_files(std::slice::from_ref(f), hints).len() == 1)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn review_error_result(
    reviewer_addr: &str,
    round: u32,
    rev: &PairReviewerSpec,
    msg: &str,
) -> PairReviewResult {
    PairReviewResult {
        reviewer_addr: reviewer_addr.to_string(),
        verdict: "error".into(),
        round,
        max_rounds: rev.max_rounds,
        handoff_to_main: false,
        summary: format!("reviewer turn failed: {msg}"),
        findings: Vec::new(),
        raw_reply: String::new(),
        usage: None,
        duration_ms: 0,
    }
}

/// Runs one full reviewer audit turn: ensures a live reviewer, builds the round-aware prompt,
/// waits for the turn, parses the verdict, and guards against unsandboxed CLI mutations.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_dispatch_review(
    ctx: &DispatchFinalizeCtx,
    rev: &PairReviewerSpec,
    round: u32,
    base_ref: Option<String>,
    post_ref: Option<&str>,
    files: &'_ [CheckpointFileStat],
    diff_excerpt: &str,
    verify: Option<&'_ PairVerifyResult>,
    sub_reply: &str,
) -> PairReviewResult {
    let started = Instant::now();
    let binding = {
        let inner = ctx.core.pair.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.state.bindings.get(&ctx.main_addr).cloned()
    };
    let Some(binding) = binding else {
        return review_error_result("?", round, rev, "pair binding vanished before review");
    };
    // Unsandboxed CLI reviewers need a restore point. With no post-dispatch checkpoint
    // (`--review force` + `auto_checkpoint=false` / non-git cwd), capture a temporary baseline
    // git ref pre-turn; if that is impossible AND the reviewer runs a custom argv (no built-in
    // preset read-only flags), refuse to launch at all rather than run unisolated.
    let has_post_ref = post_ref.is_some_and(|p| !p.is_empty());
    let mut temp_guard_base: Option<String> = None;
    if rev.kind == PairSubKind::Cli && !binding.spec.sandbox && !has_post_ref {
        temp_guard_base = capture_pre_review_baseline(ctx).await;
    }
    if refuse_unsandboxed_custom_cli(
        rev.kind,
        binding.spec.sandbox,
        has_post_ref,
        !rev.argv.is_empty(),
        temp_guard_base.is_some(),
    ) {
        return review_error_result(
            "?",
            round,
            rev,
            "unsandboxed custom CLI reviewer requires sandbox=true or a git checkpoint for read-only isolation",
        );
    }
    let (reviewer_target, reviewer_addr, freshly_spawned, use_quiet) =
        match ctx.core.pair.ensure_reviewer_agent(&ctx.core, &binding).await {
            Ok(quadruple) => quadruple,
            Err(err) => {
                if let Some(base) = temp_guard_base {
                    super::spawn_delete_pair_refs(ctx.cwd.clone(), vec![base]);
                }
                return review_error_result("?", round, rev, &format!("failed to spawn reviewer: {}", err.message));
            }
        };
    ctx.core.pair.update_binding_state(&ctx.core, &ctx.main_addr, |b| {
        if b.reviewer_addr.as_deref() != Some(reviewer_addr.as_str()) {
            b.reviewer_addr = Some(reviewer_addr.clone());
        }
        b.reviewer_last_active_ms = now_ms();
    });

    let cumulative = if round > 1 {
        match (base_ref.as_deref(), post_ref) {
            (Some(base), Some(post)) if base != post => cumulative_patch_since_base(&ctx.cwd, base, post).await,
            _ => None,
        }
    } else {
        None
    };
    let input = ReviewTurnInput {
        reviewer: rev,
        round,
        files,
        diff_excerpt,
        verify,
        sub_reply,
        prior_review: ctx.prior_review.as_ref(),
    };
    let prompt = build_review_prompt(ctx, &input, cumulative.as_deref());
    let pre_context_used = if freshly_spawned {
        0
    } else {
        match reviewer_target {
            TargetKey::Agent(id) => ctx
                .core
                .lock()
                .reg
                .agents
                .get(&id)
                .and_then(|a| a.context_usage.as_ref().map(|c| c.used))
                .unwrap_or(binding.reviewer_total_usage.context_used),
            TargetKey::Terminal(_) => binding.reviewer_total_usage.context_used,
        }
    };
    let (raw_reply, usage, reviewer_live) = run_reviewer_turn(
        &ctx.core,
        ctx,
        rev,
        reviewer_target,
        &reviewer_addr,
        &prompt,
        freshly_spawned,
        use_quiet,
        pre_context_used,
    )
    .await;

    // An unsandboxed CLI reviewer could theoretically edit tracked files: restore the verified
    // post-dispatch snapshot so the reviewer can never corrupt the sub-agent's work. Without a
    // post ref, fall back to the temporary pre-review baseline and delete it afterwards.
    if rev.kind == PairSubKind::Cli && !binding.spec.sandbox {
        if let Some(post) = post_ref.filter(|p| !p.is_empty()) {
            guard_reviewer_mutations(&ctx.cwd, post).await;
        } else if let Some(base) = temp_guard_base {
            guard_reviewer_mutations(&ctx.cwd, &base).await;
            super::spawn_delete_pair_refs(ctx.cwd.clone(), vec![base]);
        }
    }

    let mut result = parse_review_reply(&raw_reply);
    result.reviewer_addr = reviewer_addr;
    result.round = round;
    result.max_rounds = rev.max_rounds;
    result.usage = (!usage.is_empty()).then_some(usage);
    result.duration_ms = started.elapsed().as_millis() as u64;
    if !reviewer_live && result.verdict != "error" {
        result.verdict = "error".into();
        result.summary = format!("reviewer session died during review ({})", result.summary);
    }
    match result.verdict.as_str() {
        "changes_requested" if round >= rev.max_rounds => {
            result.handoff_to_main = true;
            result.summary = format!(
                "[REVIEW HANDOFF {round}/{}] {} — audit these findings, fix the valid ones directly in the MAIN session (1 pass), then report to the user. Do NOT dispatch this subtask to the sub-agent again.",
                rev.max_rounds, result.summary
            );
        }
        "changes_requested" => {
            result.summary = format!(
                "[REVIEW {round}/{}: changes_requested] {} — audit these findings first (reject false positives), then dispatch ONLY the valid issues as rework to the paired sub-agent.",
                rev.max_rounds, result.summary
            );
        }
        _ => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json_tag_and_verdict_fallbacks() {
        let fenced = "I checked the patch.\n```json\n{\"verdict\":\"changes_requested\",\"summary\":\"bug in loop\",\"findings\":[{\"severity\":\"major\",\"file\":\"src/a.rs\",\"line\":12,\"message\":\"off-by-one\"}]}\n```";
        let r = parse_review_reply(fenced);
        assert_eq!(r.verdict, "changes_requested");
        assert_eq!(r.findings.len(), 1);
        assert_eq!(r.findings[0].severity, "major");
        assert_eq!(r.findings[0].line, Some(12));

        let tag = "<pair-review>{\"verdict\":\"approved\",\"summary\":\"ok\"}</pair-review>";
        assert_eq!(parse_review_reply(tag).verdict, "approved");

        let bare = "Verdict: APPROVED — nothing to change.";
        assert_eq!(parse_review_reply(bare).verdict, "approved");

        let garbage = "I could not produce JSON";
        let err = parse_review_reply(garbage);
        assert_eq!(err.verdict, "error");
        assert!(!err.summary.is_empty());
    }

    #[test]
    fn hints_disjoint_logic() {
        let f = |p: &str| CheckpointFileStat { path: p.into(), added: 1, deleted: 0, status: None, binary: false };
        let files = vec![f("src/a.rs"), f("src/b.rs")];
        assert!(hints_disjoint_from_files(&["src/c.rs".into()], &files));
        assert!(!hints_disjoint_from_files(&["src/a.rs".into()], &files));
        assert!(!hints_disjoint_from_files(&[], &files));
        // Zero changed files must never count as disjoint (would vacuously clear a review handoff).
        assert!(!hints_disjoint_from_files(&["src/a.rs".into()], &[]));
    }

    #[test]
    fn audit_guidance_branches_with_and_without_local_diff() {
        let with_diff = audit_guidance_line(
            &[CheckpointFileStat { path: "a.rs".into(), added: 1, deleted: 0, status: None, binary: false }],
            "diff --git a/a.rs b/a.rs",
        );
        assert!(with_diff.contains("Rely primarily on the supplied patch"), "{with_diff}");
        assert!(!with_diff.contains("targeted read-only inspection"), "{with_diff}");

        // Forced review with no local diff: targeted read-only inspection of implementation
        // files is allowed, broad scans / build artifacts still discouraged.
        let no_diff = audit_guidance_line(&[], "");
        assert!(no_diff.contains("targeted read-only inspection of the affected implementation files"), "{no_diff}");
        assert!(no_diff.contains("no broad repo scans or build artifacts"), "{no_diff}");
        assert!(!no_diff.contains("Rely primarily on the supplied patch"), "{no_diff}");
    }

    #[test]
    fn unsandboxed_custom_cli_reviewer_refused_without_checkpoint() {
        // Refused: CLI + !sandbox + no post ref + custom argv + no capturable baseline.
        assert!(refuse_unsandboxed_custom_cli(PairSubKind::Cli, false, false, true, false));
        // Allowed: a baseline was captured, the reviewer is sandboxed, or a post ref exists.
        assert!(!refuse_unsandboxed_custom_cli(PairSubKind::Cli, false, false, true, true));
        assert!(!refuse_unsandboxed_custom_cli(PairSubKind::Cli, true, false, true, false));
        assert!(!refuse_unsandboxed_custom_cli(PairSubKind::Cli, false, true, true, false));
        // Preset CLI argv (empty) may proceed best-effort without a baseline.
        assert!(!refuse_unsandboxed_custom_cli(PairSubKind::Cli, false, false, false, false));
        // ACP reviewers are permission-gated headless sessions, never refused by this guard.
        assert!(!refuse_unsandboxed_custom_cli(PairSubKind::Acp, false, false, true, false));
    }

    #[test]
    fn tail_clip_keeps_tail_visible_and_is_utf8_safe() {
        let short = "running 2 tests\ntest result: ok. 2 passed; 0 filtered out";
        assert_eq!(tail_clip(short, 600), short.to_string());

        let long = format!("{}test result: ok. 2 passed", "x".repeat(900));
        let clipped = tail_clip(&long, 100);
        assert!(clipped.starts_with('…'), "truncated tail must be marked: {clipped}");
        assert!(clipped.ends_with("test result: ok. 2 passed"), "summary line must survive: {clipped}");
        assert!(clipped.len() <= 103, "clipped length must stay within budget: {}", clipped.len());

        // Cutting inside a multi-byte character must land on a char boundary, never panic.
        let multibyte = format!("{}END", "汉".repeat(300));
        let clipped_mb = tail_clip(&multibyte, 97);
        assert!(clipped_mb.ends_with("END"), "{clipped_mb}");
        assert!(multibyte.is_char_boundary(multibyte.len() - (clipped_mb.len() - 3)));
    }
}
