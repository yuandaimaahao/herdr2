//! Pair Mode verification & dispatch bookkeeping: independent verify execution, output truncation,
//! AI digests, collateral-file reverts, verify dedupe/auto-retry policy, and summary formatting.

use super::types::*;
use super::{
    DispatchFinalizeCtx, MAX_DIFF_EXCERPT_BYTES, MAX_SUB_REPLY_BYTES, MAX_VERIFY_OUTPUT_BYTES, VERIFY_TIMEOUT_SECS,
    dispatch_elapsed_ms,
};
use crate::checkpoint::{self, CheckpointFileStat};
use serde_json::json;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

pub(crate) fn is_lockfile_path(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    matches!(
        base,
        "Cargo.lock"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "bun.lock"
            | "bun.lockb"
            | "poetry.lock"
            | "uv.lock"
            | "go.sum"
            | "Gemfile.lock"
            | "composer.lock"
    )
}

pub(crate) fn build_review_diff_excerpt(raw_patch: &str, max_bytes: usize) -> (String, bool) {
    if raw_patch.is_empty() {
        return (String::new(), false);
    }
    let mut out = String::new();
    let mut truncated = false;
    let mut skipped_lockfiles = Vec::new();

    for section in split_diff_sections(raw_patch) {
        if let Some(path) = diff_section_path(section)
            && is_lockfile_path(&path)
        {
            skipped_lockfiles.push(path);
            continue;
        }
        if out.len() + section.len() > max_bytes {
            let rem = max_bytes.saturating_sub(out.len());
            if rem > 64 {
                let (part, _) = super::prompts::truncate_utf8(section, rem);
                out.push_str(&part);
            }
            truncated = true;
            break;
        }
        out.push_str(section);
    }
    if !skipped_lockfiles.is_empty() {
        out.push_str(&format!(
            "\n# [omitted lockfile diffs: {}; inspect with `h2 pair diff --path <file>`]\n",
            skipped_lockfiles.join(", ")
        ));
    }
    (out, truncated)
}

fn split_diff_sections(patch: &str) -> Vec<&str> {
    let mut starts = Vec::new();
    let mut offset = 0usize;
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    if starts.is_empty() {
        return vec![patch];
    }
    let mut sections = Vec::with_capacity(starts.len());
    for (i, &start) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(patch.len());
        sections.push(&patch[start..end]);
    }
    sections
}

fn diff_section_path(section: &str) -> Option<String> {
    let first = section.lines().next()?;
    let rest = first.strip_prefix("diff --git ")?;
    let b_part = rest.split(" b/").nth(1)?;
    Some(b_part.trim().to_string())
}

pub(crate) fn filter_patch_for_path(patch: &str, target: &str) -> String {
    let norm = target.trim().trim_start_matches("./");
    let mut out = String::new();
    for section in split_diff_sections(patch) {
        if diff_section_path(section).is_some_and(|p| p == norm) {
            out.push_str(section);
        }
    }
    out
}

/// Truncate keeping the head (first `error[E...]`) and the tail (test summaries).
fn head_and_tail_truncate_utf8(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    const HEAD_KEEP: usize = 1536;
    const MARKER: &str = "\n…(truncated)…\n";
    let head_budget = HEAD_KEEP.min(max_bytes / 2);
    let mut head = head_budget.min(s.len());
    while head > 0 && !s.is_char_boundary(head) {
        head -= 1;
    }
    let tail_budget = max_bytes.saturating_sub(head + MARKER.len());
    if tail_budget == 0 {
        return (format!("{}\n…(truncated)…", &s[..head]), true);
    }
    let mut tail_start = s.len().saturating_sub(tail_budget);
    while tail_start < s.len() && !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start <= head {
        return (format!("{}\n…(truncated)…", &s[..head]), true);
    }
    (format!("{}{}{}", &s[..head], MARKER, &s[tail_start..]), true)
}

pub(crate) async fn run_verify_command(cwd: &str, cmd: &str) -> PairVerifyResult {
    let started = Instant::now();
    let started_ms = crate::runtime::now_ms();
    let mut command = if cfg!(windows) {
        let mut c = crate::platform::bg_tokio_command("cmd");
        c.args(["/C", cmd]);
        c
    } else {
        let mut c = crate::platform::bg_tokio_command("sh");
        c.args(["-c", cmd]);
        c
    };
    command.current_dir(cwd).stdin(std::process::Stdio::null()).kill_on_drop(true);
    // Merge stdout & stderr into a single chronological OS pipe so compiler diagnostics and test
    // output appear in their natural order (e.g. Cargo's `Compiling ... Finished ...` before `running N tests`).
    let merged_pipe = std::io::pipe().ok().and_then(|(reader, writer)| {
        let writer_err = writer.try_clone().ok()?;
        Some((reader, writer, writer_err))
    });
    if let Some((reader, writer_out, writer_err)) = merged_pipe {
        command.stdout(std::process::Stdio::from(writer_out)).stderr(std::process::Stdio::from(writer_err));
        let mut child = match command.spawn() {
            Ok(c) => c,
            Err(e) => {
                return PairVerifyResult {
                    cmd: cmd.to_string(),
                    exit_code: None,
                    ok: false,
                    output: format!("failed to spawn verify command: {e}"),
                    truncated: false,
                    duration_ms: dispatch_elapsed_ms(started_ms, started, crate::runtime::now_ms()),
                    auto_retried: false,
                    skipped_duplicate: false,
                    digest: None,
                };
            }
        };
        // Drop parent's inherited command writer handles so EOF is observed once child exits.
        drop(command);
        let read_task = tokio::task::spawn_blocking(move || {
            use std::io::Read as _;
            let mut r = reader;
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            buf
        });
        match tokio::time::timeout(Duration::from_secs(VERIFY_TIMEOUT_SECS), child.wait()).await {
            Ok(Ok(status)) => {
                let raw_bytes = tokio::time::timeout(Duration::from_secs(2), read_task)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                let combined = String::from_utf8_lossy(&raw_bytes);
                let (output, truncated) = head_and_tail_truncate_utf8(combined.trim(), MAX_VERIFY_OUTPUT_BYTES);
                return PairVerifyResult {
                    cmd: cmd.to_string(),
                    exit_code: status.code(),
                    ok: status.success(),
                    output,
                    truncated,
                    duration_ms: dispatch_elapsed_ms(started_ms, started, crate::runtime::now_ms()),
                    auto_retried: false,
                    skipped_duplicate: false,
                    digest: None,
                };
            }
            Ok(Err(e)) => {
                let _ = child.kill().await;
                return PairVerifyResult {
                    cmd: cmd.to_string(),
                    exit_code: None,
                    ok: false,
                    output: format!("verify wait failed: {e}"),
                    truncated: false,
                    duration_ms: dispatch_elapsed_ms(started_ms, started, crate::runtime::now_ms()),
                    auto_retried: false,
                    skipped_duplicate: false,
                    digest: None,
                };
            }
            Err(_) => {
                let _ = child.kill().await;
                return PairVerifyResult {
                    cmd: cmd.to_string(),
                    exit_code: None,
                    ok: false,
                    output: format!("verify command timed out after {VERIFY_TIMEOUT_SECS}s"),
                    truncated: false,
                    duration_ms: dispatch_elapsed_ms(started_ms, started, crate::runtime::now_ms()),
                    auto_retried: false,
                    skipped_duplicate: false,
                    digest: None,
                };
            }
        }
    }
    match tokio::time::timeout(Duration::from_secs(VERIFY_TIMEOUT_SECS), command.output()).await {
        Ok(Ok(out)) => {
            let mut combined = String::from_utf8_lossy(&out.stderr).to_string();
            let out_str = String::from_utf8_lossy(&out.stdout);
            if !out_str.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&out_str);
            }
            let (output, truncated) = head_and_tail_truncate_utf8(combined.trim(), MAX_VERIFY_OUTPUT_BYTES);
            PairVerifyResult {
                cmd: cmd.to_string(),
                exit_code: out.status.code(),
                ok: out.status.success(),
                output,
                truncated,
                duration_ms: dispatch_elapsed_ms(started_ms, started, crate::runtime::now_ms()),
                auto_retried: false,
                skipped_duplicate: false,
                digest: None,
            }
        }
        Ok(Err(e)) => PairVerifyResult {
            cmd: cmd.to_string(),
            exit_code: None,
            ok: false,
            output: format!("failed to spawn verify command: {e}"),
            truncated: false,
            duration_ms: dispatch_elapsed_ms(started_ms, started, crate::runtime::now_ms()),
            auto_retried: false,
            skipped_duplicate: false,
            digest: None,
        },
        Err(_) => PairVerifyResult {
            cmd: cmd.to_string(),
            exit_code: None,
            ok: false,
            output: format!("verify command timed out after {VERIFY_TIMEOUT_SECS}s"),
            truncated: false,
            duration_ms: dispatch_elapsed_ms(started_ms, started, crate::runtime::now_ms()),
            auto_retried: false,
            skipped_duplicate: false,
            digest: None,
        },
    }
}

pub(crate) fn compute_unhinted_files(files: &[CheckpointFileStat], hints: &[String]) -> Vec<String> {
    let clean_hints: Vec<String> = hints
        .iter()
        .map(|h| h.trim().replace('\\', "/").trim_start_matches("./").trim_matches('/').to_string())
        .filter(|h| !h.is_empty())
        .collect();
    if clean_hints.is_empty() || files.is_empty() {
        return Vec::new();
    }
    files
        .iter()
        .map(|f| f.path.trim().replace('\\', "/").trim_start_matches("./").to_string())
        .filter(|path| !clean_hints.iter().any(|hint| file_matches_hint(path, hint)))
        .collect()
}

fn file_matches_hint(path: &str, hint: &str) -> bool {
    if path == hint {
        return true;
    }
    if path.strip_prefix(hint).is_some_and(|rest| rest.starts_with('/')) {
        return true;
    }
    if !hint.contains('/') && !hint.contains('*') && !hint.contains('?') {
        return path.rsplit('/').next() == Some(hint);
    }
    if hint.contains('*') || hint.contains('?') {
        return glob_matches(hint.as_bytes(), path.as_bytes());
    }
    false
}

fn glob_matches(pat: &[u8], text: &[u8]) -> bool {
    if pat.is_empty() {
        return text.is_empty();
    }
    if pat.starts_with(b"**") {
        let mut rest = &pat[2..];
        if rest.first() == Some(&b'/') {
            rest = &rest[1..];
        }
        if glob_matches(rest, text) {
            return true;
        }
        return !text.is_empty() && glob_matches(pat, &text[1..]);
    }
    match pat[0] {
        b'*' => {
            if glob_matches(&pat[1..], text) {
                return true;
            }
            !text.is_empty() && text[0] != b'/' && glob_matches(pat, &text[1..])
        }
        b'?' => !text.is_empty() && text[0] != b'/' && glob_matches(&pat[1..], &text[1..]),
        ch => !text.is_empty() && text[0] == ch && glob_matches(&pat[1..], &text[1..]),
    }
}

/// Collateral to revert pre-verify: all unhinted under `strict_files`, else vendor/node_modules.
pub(crate) fn select_collateral_paths_to_revert(
    unhinted: &[String],
    hints: &[String],
    strict_files: bool,
) -> Vec<String> {
    if unhinted.is_empty() {
        return Vec::new();
    }
    if strict_files {
        return unhinted.to_vec();
    }
    let hints_blob = hints.iter().map(|h| h.to_ascii_lowercase()).collect::<Vec<_>>().join(" ");
    if hints_blob.contains("vendor") || hints_blob.contains("node_modules") {
        return Vec::new();
    }
    unhinted
        .iter()
        .filter(|p| {
            let norm = p.trim().replace('\\', "/");
            let p = norm.trim_start_matches("./");
            p.starts_with("vendor/") || p.contains("/vendor/") || p.contains("node_modules/")
        })
        .cloned()
        .collect()
}

/// Revert `paths` to `pre_ref` state via the reverse binary diff (`post_ref -> pre_ref`).
pub(crate) fn restore_paths_from_pre_ref(
    cwd: &str,
    pre_ref: &str,
    post_ref: &str,
    paths: &[String],
) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let Some(repo) = checkpoint::probe_repo(Path::new(cwd)) else {
        return Err("not a git repository".into());
    };
    let mut diff_args: Vec<&str> = vec![
        "-c",
        "core.autocrlf=false",
        "diff",
        "--binary",
        "--full-index",
        "--no-color",
        "--no-ext-diff",
        post_ref,
        pre_ref,
        "--",
    ];
    diff_args.extend(paths.iter().map(String::as_str));
    let mut diff_cmd = crate::platform::bg_command("git");
    diff_cmd.args(&diff_args).current_dir(&repo.toplevel);
    let diff_out = diff_cmd.output().map_err(|e| format!("git diff failed: {e}"))?;
    if !diff_out.status.success() {
        return Err(format!("git diff failed: {}", String::from_utf8_lossy(&diff_out.stderr).trim()));
    }
    if diff_out.stdout.is_empty() {
        return Ok(());
    }
    let mut apply_cmd = crate::platform::bg_command("git");
    apply_cmd
        .args(["-c", "core.autocrlf=false", "apply", "--whitespace=nowarn", "-"])
        .current_dir(&repo.toplevel)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = apply_cmd.spawn().map_err(|e| format!("git apply failed to spawn: {e}"))?;
    {
        let mut stdin = child.stdin.take().ok_or("git apply stdin unavailable")?;
        stdin.write_all(&diff_out.stdout).map_err(|e| format!("git apply stdin write failed: {e}"))?;
    }
    let out = child.wait_with_output().map_err(|e| format!("git apply wait failed: {e}"))?;
    if !out.status.success() {
        return Err(format!("git apply failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

/// True when the sub-agent's most recent terminal run of this exact `verify_cmd` this turn
/// completed cleanly (and no later mutation forces re-verification) — verify can be deduplicated.
pub(crate) fn sub_already_verified_cleanly(
    entries: &[crate::transcript::Entry],
    verify_cmd: &str,
    created_floor_ms: u64,
) -> bool {
    let needle = verify_cmd.trim();
    if needle.is_empty() {
        return false;
    }
    let mut last_terminal_run: Option<bool> = None;
    for e in entries {
        let crate::transcript::Entry::ToolCall { title, detail, status, tool_kind, ts_ms, .. } = e else {
            continue;
        };
        if *ts_ms != 0 && *ts_ms < created_floor_ms {
            continue;
        }
        let blob = format!("{title}\n{}", detail.as_deref().unwrap_or(""));
        if blob.contains(needle) {
            let s = status.to_ascii_lowercase();
            if matches!(s.as_str(), "completed" | "done" | "ok" | "success") {
                last_terminal_run = Some(true);
            } else if matches!(s.as_str(), "failed" | "error" | "cancelled" | "rejected" | "denied") {
                last_terminal_run = Some(false);
            }
        } else if last_terminal_run.is_some() && !matches!(tool_kind.as_deref().map(str::trim), Some("read" | "search"))
        {
            // The sub kept mutating the workspace after its verify run: force re-verification.
            last_terminal_run = None;
        }
    }
    last_terminal_run == Some(true)
}

/// Whether a self-fix retry can plausibly help: never for passing/empty output, exit 127,
/// verify timeouts, or verify-command misuse errors no code edit can fix.
pub(crate) fn should_auto_retry_verify(v: &PairVerifyResult) -> bool {
    if v.ok || v.output.trim().is_empty() || v.exit_code == Some(127) {
        return false;
    }
    !(v.output.contains("timed out after ")
        || v.output.contains("error: no library targets found")
        || v.output.contains("error: unrecognized subcommand")
        || v.output.contains("error: unexpected argument"))
}

/// AI-distill a failed verification into a 1-2 sentence root cause.
pub(crate) async fn distill_verify_failure(ai: &crate::ai::AiRuntime, cmd: &str, output: &str) -> Option<String> {
    if !ai.notes_digest_enabled() || output.trim().is_empty() {
        return None;
    }
    let lang = ai.preferred_prompt_lang();
    let user_prompt = crate::ai::prompts::format_op_user_message(
        "verify_digest",
        lang,
        &json!({ "command": cmd, "tail": crate::ai::compact::strip_and_dedup_lines(output, 30, 200, 2400) }),
    );
    let req = crate::ai::AiCompleteRequest {
        op: "verify_digest".into(),
        tier: crate::ai::AiTaskTier::Nano,
        mode: crate::ai::AiConversationMode::StatelessSharedPrefix,
        user_prompt,
        max_tokens: 96,
        timeout: Duration::from_secs(4),
        ..Default::default()
    };
    let resp = ai.complete(req).await.ok()?;
    let text = resp.content.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// First non-empty reply line that is not a pure intro header (e.g. `"……总结："`).
pub(crate) fn pick_meaningful_reply_line(sub_reply: &str) -> Option<String> {
    sub_reply
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.ends_with(':') && !l.ends_with('：'))
        .map(|l| l.chars().take(120).collect())
}

fn semantic_summary_enabled(ai: &crate::ai::AiRuntime) -> bool {
    let cfg = ai.config_snapshot();
    cfg.enabled && cfg.semantic_summary && ai.is_configured() && !ai.is_circuit_open()
}

/// AI-compact a long sub-agent reply into a <=120 char one-sentence summary.
pub(crate) async fn compact_sub_summary(
    ai: &crate::ai::AiRuntime,
    sub_reply: &str,
    files: &[CheckpointFileStat],
) -> Option<String> {
    if files.is_empty() || sub_reply.trim().chars().count() <= 200 || !semantic_summary_enabled(ai) {
        return pick_meaningful_reply_line(sub_reply);
    }
    let lang = ai.preferred_prompt_lang();
    let user_prompt = crate::ai::prompts::format_op_user_message(
        "handover_compact",
        lang,
        &json!({
            "summary": crate::ai::compact::strip_and_dedup_lines(sub_reply, 24, 200, 1600),
            "files": files.iter().map(|f| f.path.as_str()).take(12).collect::<Vec<_>>(),
        }),
    );
    let req = crate::ai::AiCompleteRequest {
        op: "handover_compact".into(),
        tier: crate::ai::AiTaskTier::Nano,
        mode: crate::ai::AiConversationMode::StatelessSharedPrefix,
        user_prompt,
        max_tokens: 64,
        timeout: Duration::from_secs(3),
        ..Default::default()
    };
    let Ok(resp) = ai.complete(req).await else {
        return pick_meaningful_reply_line(sub_reply);
    };
    let line = resp.content.lines().map(str::trim).find(|l| !l.is_empty())?;
    let compact: String = line.trim_matches('"').chars().take(120).collect();
    (!compact.is_empty()).then_some(compact)
}

pub(crate) fn build_dispatch_summary(
    status: &str,
    files: &[CheckpointFileStat],
    unhinted_files: &[String],
    verify: Option<&PairVerifyResult>,
    breaker_tripped: bool,
    summary_line: Option<&str>,
    reverted_unhinted_files: &[String],
) -> String {
    let mut parts = Vec::new();
    match status {
        "done" | "verify_failed" => parts.push(format!("{} file(s) changed", files.len())),
        "blocked" => parts.push("sub-agent blocked awaiting approval/answer".into()),
        "timeout" => parts.push("dispatch timed out (sub-agent stalled/interrupted)".into()),
        "cancelled" => parts.push("dispatch cancelled (interrupted)".into()),
        _ => parts.push("sub-agent encountered an error".into()),
    }
    if !unhinted_files.is_empty() {
        parts.push(format!("{} file(s) outside files_hint ({})", unhinted_files.len(), unhinted_files.join(", ")));
    }
    if !reverted_unhinted_files.is_empty() {
        parts.push(format!("reverted {} collateral file(s)", reverted_unhinted_files.len()));
    }
    if let Some(v) = verify {
        parts.push(if v.skipped_duplicate {
            "verify passed (deduped)".into()
        } else if v.ok && v.auto_retried {
            "verify passed (after 1 auto-fix)".into()
        } else if v.ok {
            "verify passed".into()
        } else if let Some(code) = v.exit_code {
            format!("verify failed (exit {code})")
        } else {
            "verify failed".into()
        });
    }
    if breaker_tripped {
        parts.push("CIRCUIT BREAKER: >=2 consecutive failures — rollback and finish in main session".into());
    }
    if let Some(first) = summary_line.and_then(|s| s.lines().map(str::trim).find(|l| !l.is_empty())) {
        parts.push(first.chars().take(120).collect());
    }
    parts.join(" · ")
}

/// Capture the post-dispatch checkpoint + review diff against `pre_ref`.
pub(crate) async fn capture_post_checkpoint(
    ctx: &super::DispatchFinalizeCtx,
    pre_ref: &str,
) -> Option<(String, Vec<CheckpointFileStat>, String, bool)> {
    let cwd_bg = ctx.cwd.clone();
    let pre_bg = pre_ref.to_string();
    let post_name = super::pair_checkpoint_ref(&ctx.session_slug, &ctx.main_addr, &ctx.dispatch_id, "post");
    let (post, diff) = tokio::task::spawn_blocking(move || -> Option<(String, checkpoint::CheckpointDiff)> {
        let repo = checkpoint::probe_repo(Path::new(&cwd_bg))?;
        checkpoint::capture_checkpoint(&repo, &post_name).ok()?;
        let d = checkpoint::diff_checkpoints(&repo, 0, 1, &pre_bg, &post_name).ok()?;
        Some((post_name, d))
    })
    .await
    .ok()??;
    let (excerpt, trunc) = build_review_diff_excerpt(&diff.patch, MAX_DIFF_EXCERPT_BYTES);
    Some((post, diff.files, excerpt, trunc || diff.truncated))
}

/// Send the ONE self-fix prompt (digest + verify output); returns the sub's new turn number.
pub(crate) async fn send_self_fix_prompt(
    ctx: &super::DispatchFinalizeCtx,
    cmd: &str,
    v: &PairVerifyResult,
) -> Option<u64> {
    let digest = v.digest.clone().unwrap_or_else(|| "unknown (AI digest unavailable)".into());
    let prompt = format!(
        "[Pair Dispatch {id} · verify auto-fix]\n\
         The independent verification command `{cmd}` failed after your turn.\n\n\
         Detected root cause: {digest}\n\n\
         Verification output:\n{out}\n\n\
         Fix ONLY what is needed to make `{cmd}` pass — stay within the original task scope, do not mass-edit unrelated files, and reply concisely with what you fixed.",
        id = ctx.dispatch_id,
        cmd = cmd,
        digest = digest,
        out = v.output.trim(),
    );
    match ctx.sub_target {
        crate::runtime::TargetKey::Agent(sub_id) => {
            ctx.core.send(sub_id, &prompt, false, None, Some(&ctx.main_addr)).await.ok().map(|s| s.after_turn)
        }
        crate::runtime::TargetKey::Terminal(sub_tid) => {
            let bracketed = ctx.core.lock().screens.get(&sub_tid).is_some_and(|s| s.dec_mode(2004));
            let text = if bracketed { prompt } else { super::prompts::flatten_prompt_for_line_cli(&prompt) };
            ctx.core.pty_send(sub_tid, &text, false, None).await.ok().map(|s| s.turn)
        }
    }
}

/// After a self-fix round: merge fix reply + token usage, refresh `sub_live`, append entries.
pub(crate) async fn merge_fix_reply_and_usage(
    ctx: &super::DispatchFinalizeCtx,
    sub_reply: &mut String,
    fix_usage: &mut PairTokenUsage,
    sub_live: &mut bool,
    turn_entries: &mut Vec<crate::transcript::Entry>,
) {
    match ctx.sub_target {
        crate::runtime::TargetKey::Agent(sub_id) => {
            let outcome = {
                let mut map = ctx.core.pair.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
                map.remove(&(sub_id, ctx.after_turn.saturating_add(1)))
                    .or_else(|| map.remove(&(sub_id, ctx.after_turn)))
                    .unwrap_or_default()
            };
            fix_usage.accumulate(&outcome.usage);
            let extra = outcome.summary_reply.clone().or_else(|| {
                let st = ctx.core.lock();
                st.transcripts.get(&sub_id).and_then(|t| {
                    t.entries().iter().rev().find_map(|e| match e {
                        crate::transcript::Entry::Assistant { text, .. } if !text.trim().is_empty() => {
                            Some(text.trim().to_string())
                        }
                        _ => None,
                    })
                })
            });
            if let Some(tr) = ctx.core.lock().transcripts.get(&sub_id) {
                turn_entries.extend(tr.entries().iter().cloned());
            }
            *sub_live = ctx.core.lock().reg.agents.get(&sub_id).is_some_and(super::is_acp_sub_healthy);
            if let Some(extra) = extra {
                append_fix_reply(sub_reply, &extra);
            }
        }
        crate::runtime::TargetKey::Terminal(sub_tid) => {
            let st = ctx.core.lock();
            *sub_live =
                st.pty_reg.terminals.get(&sub_tid).is_some_and(|t| super::is_pty_sub_healthy(t, ctx.custom_argv));
            let tail = super::visible_cli_screen_tail(&st, sub_tid, 16);
            drop(st);
            if !tail.trim().is_empty() {
                append_fix_reply(sub_reply, &tail);
            }
        }
    }
}

fn append_fix_reply(sub_reply: &mut String, extra: &str) {
    let extra = extra.trim();
    if extra.is_empty() || sub_reply.trim() == extra {
        return;
    }
    let combined = format!("{}\n\n[verify auto-fix reply]\n{extra}", sub_reply.trim());
    *sub_reply = super::prompts::truncate_utf8(combined.trim(), MAX_SUB_REPLY_BYTES).0;
}

/// Revert collateral paths (strict: all unhinted; else vendor/node_modules) from the post
/// snapshot, then recapture `post_ref`/diff so the record reflects the reverted workspace.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn revert_collateral(
    ctx: &DispatchFinalizeCtx,
    post_ref: &mut Option<String>,
    files: &mut Vec<CheckpointFileStat>,
    diff_excerpt: &mut String,
    diff_truncated: &mut bool,
    unhinted_files: &mut Vec<String>,
    reverted: &mut Vec<String>,
) {
    let collateral = select_collateral_paths_to_revert(unhinted_files, &ctx.files_hint, ctx.strict_files);
    let (Some(pre), Some(post)) = (ctx.pre_ref.as_deref(), post_ref.clone()) else {
        return;
    };
    if collateral.is_empty() {
        return;
    }
    let cwd_bg = ctx.cwd.clone();
    let pre_bg = pre.to_string();
    let paths_bg = collateral.clone();
    let restored = tokio::task::spawn_blocking(move || restore_paths_from_pre_ref(&cwd_bg, &pre_bg, &post, &paths_bg))
        .await
        .unwrap_or_else(|_| Err("collateral revert task panicked".into()));
    if restored.is_err() {
        return;
    }
    *reverted = collateral;
    if let Some(pre) = ctx.pre_ref.as_deref()
        && let Some((post2, fl, excerpt, trunc)) = capture_post_checkpoint(ctx, pre).await
    {
        *post_ref = Some(post2);
        *files = fl;
        *diff_excerpt = excerpt;
        *diff_truncated = trunc;
        *unhinted_files = compute_unhinted_files(files, &ctx.files_hint);
    }
}

/// Spin detection (>= 4 edits/file or >= 3 failed tools this turn) + Core AI `loop_detect`
/// arbitration; stricter deterministic thresholds when AI is off. Returns the one-shot steer text.
pub(crate) async fn spin_guard(ctx: &super::DispatchFinalizeCtx, checked_entries: &mut usize) -> Option<String> {
    let created_floor = ctx.created_ms.saturating_sub(2_000);
    let entries = collect_turn_entries(ctx).await;
    if entries.is_empty() {
        return None;
    }
    let mut per_file: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut failed_tools = 0usize;
    let mut delta: Vec<serde_json::Value> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let crate::transcript::Entry::ToolCall { title, detail, status, tool_kind, ts_ms, .. } = e else {
            continue;
        };
        if *ts_ms != 0 && *ts_ms < created_floor {
            continue;
        }
        let kind = tool_kind.as_deref().map(str::trim).unwrap_or("").to_ascii_lowercase();
        if matches!(kind.as_str(), "edit" | "write")
            || title.starts_with("Edit")
            || title.starts_with("Write")
            || title.starts_with("MultiEdit")
        {
            let key = tool_file_key(title, detail.as_deref()).unwrap_or_else(|| title.chars().take(80).collect());
            *per_file.entry(key).or_default() += 1;
        }
        if status == "failed" {
            failed_tools += 1;
        }
        if i >= *checked_entries {
            let text: String = format!("{} {}", title.trim(), detail.as_deref().map(str::trim).unwrap_or(""))
                .chars()
                .take(220)
                .collect();
            let kind = tool_kind.clone().unwrap_or_else(|| "tool".into());
            delta.push(serde_json::json!({ "id": i, "kind": kind, "text": text }));
        }
    }
    *checked_entries = entries.len();
    let max_file_edits = per_file.values().copied().max().unwrap_or(0);
    if max_file_edits < 4 && failed_tools < 3 {
        return None;
    }
    delta.truncate(40.max(delta.len().saturating_sub(40)));
    if ctx.core.ai.is_configured() && !ctx.core.ai.is_circuit_open() {
        let lang = ctx.core.ai.preferred_prompt_lang();
        let user_prompt = crate::ai::prompts::format_op_user_message(
            "loop_detect",
            lang,
            &serde_json::json!({ "delta_items": delta }),
        );
        let seed_context = serde_json::json!({
            "title": ctx.task_title,
            "files": ctx.files_hint,
            "task": ctx.task.chars().take(500).collect::<String>(),
        })
        .to_string();
        let req = crate::ai::AiCompleteRequest {
            op: "loop_detect".into(),
            tier: crate::ai::AiTaskTier::Standard,
            mode: crate::ai::AiConversationMode::Session {
                key: format!("pair:loop:{}", ctx.dispatch_id),
                seed_context: Some(seed_context),
            },
            user_prompt,
            max_tokens: 200,
            timeout: std::time::Duration::from_secs(5),
            ..Default::default()
        };
        let Ok(resp) = ctx.core.ai.complete(req).await else {
            return None;
        };
        let Some(parsed) = crate::ai::client::extract_json_object(&resp.content) else {
            return None;
        };
        let looping = parsed["looping"].as_bool().unwrap_or(false);
        let confidence = parsed["confidence"].as_f64().unwrap_or(0.0);
        let steer_hint = parsed["steer_hint"].as_str().map(str::trim).unwrap_or("");
        (looping && confidence >= 0.80 && !steer_hint.is_empty())
            .then(|| format!("[Harness Loop Guard] {}", steer_hint.chars().take(260).collect::<String>()))
    } else if !ctx.core.ai.is_configured() && (max_file_edits >= 6 || failed_tools >= 5) {
        Some(
            "[Harness Loop Guard] You are repeating the same edits or failures. Stop, re-read the failing output, change approach, and summarize what differs before retrying."
                .into(),
        )
    } else {
        None
    }
}

async fn collect_turn_entries(ctx: &super::DispatchFinalizeCtx) -> Vec<crate::transcript::Entry> {
    match ctx.sub_target {
        crate::runtime::TargetKey::Agent(id) => {
            let st = ctx.core.lock();
            st.transcripts.get(&id).map(|t| t.entries().to_vec()).unwrap_or_default()
        }
        crate::runtime::TargetKey::Terminal(tid) => {
            let (tc, agent_hint) = {
                let mut st = ctx.core.lock();
                let Some(t) = st.pty_reg.terminals.get(&tid).cloned() else { return Vec::new() };
                (ctx.core.target_checkpoints(&mut st, &t.address), ctx.sub_agent_name.clone())
            };
            let Some(ref tp) = tc.cli_transcript_path else { return Vec::new() };
            let hint = tc.cli_kind.unwrap_or(agent_hint);
            let path = std::path::PathBuf::from(tp);
            tokio::task::spawn_blocking(move || crate::pty_transcript::parse_cli_transcript(&hint, &path))
                .await
                .unwrap_or_default()
        }
    }
}

/// File identity of an edit/write call: longest path-looking token in title/detail.
fn tool_file_key(title: &str, detail: Option<&str>) -> Option<String> {
    let blob = detail.map(str::trim).filter(|d| !d.is_empty()).unwrap_or(title);
    let mut best: Option<&str> = None;
    for tok in blob.split_whitespace() {
        let t = tok.trim_matches(|c| matches!(c, '`' | '\'' | '"' | ',' | ')' | '('));
        if t.contains('/') || (t.contains('.') && !t.contains(' ')) {
            if best.is_none_or(|b| t.len() >= b.len()) {
                best = Some(t);
            }
        }
    }
    best.map(str::to_string)
}

pub(crate) async fn steer_sub_target(ctx: &super::DispatchFinalizeCtx, text: &str) {
    match ctx.sub_target {
        crate::runtime::TargetKey::Agent(id) => {
            let _ = ctx.core.send(id, text, false, None, Some(&ctx.main_addr)).await;
        }
        crate::runtime::TargetKey::Terminal(tid) => {
            let _ = ctx.core.pty_send(tid, text, false, None).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_already_cleanly_resets_after_post_verify_edit() {
        let tc = |title: &str, kind: Option<&str>, ts: u64| crate::transcript::Entry::ToolCall {
            turn: 1,
            id: "t".into(),
            title: title.into(),
            tool_kind: kind.map(str::to_string),
            status: "completed".into(),
            detail: None,
            attachments: Vec::new(),
            ts_ms: ts,
        };
        let clean = vec![tc("cargo test", Some("execute"), 10)];
        assert!(sub_already_verified_cleanly(&clean, "cargo test", 0));
        let edited = vec![
            tc("cargo test", Some("execute"), 10),
            tc("read src/main.rs", Some("read"), 11),
            tc("edit src/main.rs", Some("edit"), 12),
        ];
        assert!(!sub_already_verified_cleanly(&edited, "cargo test", 0));
        let reverified = vec![
            tc("cargo test", Some("execute"), 10),
            tc("edit src/main.rs", Some("edit"), 12),
            tc("cargo test", Some("execute"), 13),
        ];
        assert!(sub_already_verified_cleanly(&reverified, "cargo test", 0));
    }
}
