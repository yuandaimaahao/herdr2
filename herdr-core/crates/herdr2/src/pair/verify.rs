//! Diff handling, scope enforcement and dispatch summaries.

use super::types::*;
use super::{DispatchFinalizeCtx, MAX_DIFF_EXCERPT_BYTES};
use crate::checkpoint::{self, CheckpointFileStat};
use serde_json::json;
use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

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
    if let Some(stat) = super::diff_parse::parse_unified_diff_stats(section).into_iter().next() {
        return Some(stat.path);
    }
    let first = section.lines().next()?;
    let rest = first.strip_prefix("diff --git ")?;
    let b_part = rest.split(" b/").nth(1)?;
    Some(b_part.trim().to_string())
}

pub(crate) fn path_matches_filter(path: &str, filter: &str) -> bool {
    let norm = filter.trim().trim_start_matches("./").trim_end_matches('/');
    if norm.is_empty() {
        return true;
    }
    let p = path.trim().trim_start_matches("./");
    p == norm || p.strip_prefix(norm).is_some_and(|rest| rest.starts_with('/'))
}

pub(crate) fn filter_patch_for_path(patch: &str, target: &str) -> String {
    let mut out = String::new();
    for section in split_diff_sections(patch) {
        if diff_section_path(section).is_some_and(|p| path_matches_filter(&p, target)) {
            out.push_str(section);
        }
    }
    out
}

/// Truncate keeping the head (first `error[E...]`) and the tail (test summaries).
pub(super) fn head_and_tail_truncate_utf8(s: &str, max_bytes: usize) -> (String, bool) {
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
    file_matches_hint_exact(path, hint)
        || path.strip_prefix("aosp/").is_some_and(|p| file_matches_hint_exact(p, hint))
        || hint.strip_prefix("aosp/").is_some_and(|h| file_matches_hint_exact(path, h))
}

fn file_matches_hint_exact(path: &str, hint: &str) -> bool {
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

#[derive(Clone, Copy)]
enum GlobTok {
    DoubleStarSlash,
    DoubleStar,
    Star,
    Question,
    Byte(u8),
}

/// Iterative O(M*N) glob matcher enforcing path-segment boundaries on `**/` (so `**/foo.rs`
/// matches `foo.rs` and `a/b/foo.rs`, never `barfoo.rs` or `a/barfoo.rs`, #12).
pub(super) fn glob_matches(pat: &[u8], text: &[u8]) -> bool {
    let mut tokens = Vec::with_capacity(pat.len());
    let mut i = 0;
    while i < pat.len() {
        if pat[i..].starts_with(b"**/") {
            tokens.push(GlobTok::DoubleStarSlash);
            i += 3;
        } else if pat[i..].starts_with(b"**") {
            tokens.push(GlobTok::DoubleStar);
            i += 2;
        } else if pat[i] == b'*' {
            tokens.push(GlobTok::Star);
            i += 1;
        } else if pat[i] == b'?' {
            tokens.push(GlobTok::Question);
            i += 1;
        } else {
            tokens.push(GlobTok::Byte(pat[i]));
            i += 1;
        }
    }
    let n = text.len();
    let mut dp = vec![false; n + 1];
    let mut next = vec![false; n + 1];
    dp[0] = true;
    for tok in tokens {
        next.fill(false);
        match tok {
            GlobTok::DoubleStarSlash => {
                let mut seen = false;
                for j in 0..=n {
                    if dp[j] {
                        next[j] = true;
                        seen = true;
                    }
                    if seen && j > 0 && text[j - 1] == b'/' {
                        next[j] = true;
                    }
                }
            }
            GlobTok::DoubleStar => {
                let mut seen = false;
                for j in 0..=n {
                    if dp[j] {
                        seen = true;
                    }
                    if seen {
                        next[j] = true;
                    }
                }
            }
            GlobTok::Star => {
                let mut active = false;
                for j in 0..=n {
                    if dp[j] {
                        active = true;
                    }
                    if active {
                        next[j] = true;
                    }
                    if j < n && text[j] == b'/' {
                        active = false;
                    }
                }
            }
            GlobTok::Question => {
                for j in 0..n {
                    if dp[j] && text[j] != b'/' {
                        next[j + 1] = true;
                    }
                }
            }
            GlobTok::Byte(b) => {
                for j in 0..n {
                    if dp[j] && text[j] == b {
                        next[j + 1] = true;
                    }
                }
            }
        }
        std::mem::swap(&mut dp, &mut next);
    }
    dp[n]
}

/// Collateral to revert before pinning: all unhinted under `strict_files`, else vendor/node_modules.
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
        "--no-renames",
        "--full-index",
        "--no-color",
        "--no-ext-diff",
        post_ref,
        pre_ref,
        "--",
    ];
    diff_args.extend(paths.iter().map(String::as_str));
    let mut diff_cmd = crate::platform::bg_command("git");
    diff_cmd.env("GIT_LITERAL_PATHSPECS", "1").args(&diff_args).current_dir(&repo.toplevel);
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
    (local_count, external_count): (usize, usize),
    unhinted_files: &[String],
    worker_check: Option<&PairWorkerCheck>,
    breaker_tripped: bool,
    summary_line: Option<&str>,
    reverted_unhinted_files: &[String],
) -> String {
    let mut parts = Vec::new();
    match status {
        "done" | "verify_failed" | "changes_requested" => {
            if local_count == 0 && external_count != 0 {
                parts.push(format!("0 local, {} external file(s) changed", external_count));
            } else if local_count != 0 && external_count != 0 {
                parts.push(format!("{} local + {} external file(s) changed", local_count, external_count));
            } else {
                parts.push(format!("{} file(s) changed", local_count));
            }
        }
        "pending" => {
            if local_count == 0 && external_count == 0 {
                parts.push("candidate pending owner integration".into());
            } else {
                parts.push(format!(
                    "candidate pending owner integration ({} file(s); run `h2 pair merge` or `h2 pair merged --commit <sha>`)",
                    local_count + external_count
                ));
            }
        }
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
    if let Some(report) = worker_check {
        parts.push(format!(
            "worker checks {:?}: {}",
            report.status,
            report.summary.chars().take(160).collect::<String>()
        ));
    } else if matches!(status, "done" | "pending" | "changes_requested") {
        parts.push("worker checks not reported".into());
    }
    if breaker_tripped {
        parts.push("CIRCUIT BREAKER: >=2 consecutive failures — use pair takeover, edit and run pair finish".into());
    }
    if let Some(first) = summary_line.and_then(|s| s.lines().map(str::trim).find(|l| !l.is_empty())) {
        parts.push(first.chars().take(120).collect());
    }
    parts.join(" · ")
}

/// Capture the post-dispatch checkpoint + full untruncated patch + review diff excerpt against `pre_ref`.
pub(crate) async fn capture_post_checkpoint(
    ctx: &super::DispatchFinalizeCtx,
    pre_ref: &str,
) -> Option<(String, Vec<CheckpointFileStat>, String, String, bool)> {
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
    Some((post, diff.files, diff.patch, excerpt, trunc || diff.truncated))
}

/// Sends a follow-up prompt to the live paired sub-agent (ACP or CLI) and returns its `after_turn` marker.
pub(crate) async fn send_sub_followup_prompt(ctx: &super::DispatchFinalizeCtx, prompt: &str) -> Option<u64> {
    match ctx.sub_target {
        crate::runtime::TargetKey::Agent(sub_id) => {
            ctx.core.send(sub_id, prompt, false, None, Some(&ctx.main_addr)).await.ok().map(|s| s.after_turn)
        }
        crate::runtime::TargetKey::Terminal(sub_tid) => {
            let bracketed = ctx.core.lock().screens.get(&sub_tid).is_some_and(|s| s.dec_mode(2004));
            let text = if bracketed { prompt.to_string() } else { super::prompts::flatten_prompt_for_line_cli(prompt) };
            ctx.core.pty_send(sub_tid, &text, false, None).await.ok().map(|s| s.turn)
        }
    }
}

/// Merge the patch reminder reply and usage within its own turn boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn collect_patch_reply(
    ctx: &super::DispatchFinalizeCtx,
    wait: &crate::wait::WaitResult,
    is_timeout: bool,
    turn_floor: u64,
    usage: &mut PairTokenUsage,
    acp_turns: &mut super::acp_turn::AcpTurnLedger,
    sub_live: &mut bool,
    turn_entries: &mut Vec<crate::transcript::Entry>,
    post_ctx_usage: &mut Option<crate::acp::proto::AcpContextUsage>,
    pending_permission: &mut Option<crate::permissions::PublicPermission>,
    pending_question: &mut Option<crate::permissions::PublicQuestion>,
) -> Option<super::patch_file::SubResultReceipt> {
    match ctx.sub_target {
        crate::runtime::TargetKey::Agent(sub_id) => {
            let span = super::acp_turn::take_acp_turn_span_outcomes(&ctx.core, sub_id, turn_floor, ctx.after_turn);
            acp_turns.merge_span(span.iter().map(|(t, o)| (*t, o.usage.clone())).collect());
            let (reply_slice, entries_slice) =
                super::extract_acp_turn_slice(&ctx.core, sub_id, ctx.start_transcript_cursor, turn_floor);
            turn_entries.extend(entries_slice);
            let st = ctx.core.lock();
            let a = st.reg.agents.get(&sub_id);
            *sub_live = a.is_some_and(super::is_acp_sub_healthy);
            if let Some(pc) = a.and_then(|a| a.context_usage) {
                *post_ctx_usage = Some(pc);
            }
            *pending_permission = a.and_then(|a| a.pending_permission.clone());
            *pending_question = a.and_then(|a| a.pending_question.clone());
            super::patch_file::extract_and_strip_sub_receipt(&reply_slice).1
        }
        crate::runtime::TargetKey::Terminal(sub_tid) => {
            let (r2, p2, q2, live2, u2, o2, e2) =
                super::telemetry::extract_cli_sub_post_turn(ctx, sub_tid, wait, is_timeout, true).await;
            *pending_permission = p2;
            *pending_question = q2;
            *sub_live = live2;
            if u2.is_some() {
                *post_ctx_usage = u2;
            }
            usage.accumulate(&o2.usage);
            turn_entries.extend(e2);
            super::patch_file::extract_and_strip_sub_receipt(&r2).1
        }
    }
}

/// Revert collateral paths (strict: all unhinted; else vendor/node_modules) from the post
/// snapshot, then recapture `post_ref`/diff so the record reflects the reverted workspace.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn revert_collateral(
    ctx: &DispatchFinalizeCtx,
    post_ref: &mut Option<String>,
    files: &mut Vec<CheckpointFileStat>,
    raw_local_patch: &mut String,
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
        && let Some((post2, fl, raw_patch, excerpt, trunc)) = capture_post_checkpoint(ctx, pre).await
    {
        *post_ref = Some(post2);
        *files = fl;
        *raw_local_patch = raw_patch;
        *diff_excerpt = excerpt;
        *diff_truncated = trunc;
        *unhinted_files = compute_unhinted_files(files, &ctx.files_hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_unhinted_files_matches_aosp_prefixed_hints() {
        // Leading `aosp/` prefix equivalence in `compute_unhinted_files`.
        let stat = vec![CheckpointFileStat {
            path: "aosp/frameworks/base/services/Foo.java".into(),
            status: Some("M".into()),
            added: 2,
            deleted: 0,
            binary: false,
        }];
        assert!(compute_unhinted_files(&stat, &["frameworks/base/services/Foo.java".into()]).is_empty());
    }

    #[test]
    fn build_dispatch_summary_does_not_misclassify_changes_requested_as_error() {
        let summary = build_dispatch_summary("changes_requested", (1, 0), &[], None, false, None, &[]);
        assert!(summary.contains("1 file(s) changed"), "{summary}");
        assert!(!summary.contains("encountered an error"), "{summary}");
    }

    #[test]
    fn worker_failure_is_attributed_to_worker() {
        let check = PairWorkerCheck { status: PairCheckStatus::Failed, summary: "cargo test failed".into() };
        let summary = build_dispatch_summary("verify_failed", (0, 0), &[], Some(&check), true, None, &[]);
        assert!(summary.contains("worker checks Failed") && summary.contains("CIRCUIT BREAKER"));
    }

    #[test]
    fn glob_matches_enforces_segment_boundary_for_double_star_slash() {
        assert!(glob_matches(b"**/foo.rs", b"foo.rs"));
        assert!(glob_matches(b"**/foo.rs", b"a/foo.rs"));
        assert!(glob_matches(b"**/foo.rs", b"a/b/foo.rs"));
        assert!(!glob_matches(b"**/foo.rs", b"barfoo.rs"));
        assert!(!glob_matches(b"**/foo.rs", b"a/barfoo.rs"));
        assert!(glob_matches(b"src/**/mod.rs", b"src/mod.rs"));
        assert!(glob_matches(b"src/**/mod.rs", b"src/pair/mod.rs"));
        assert!(!glob_matches(b"src/**/mod.rs", b"src/xmod.rs"));
        // Quoted Git diff path filtering works too.
        let quoted = "diff --git \"a/dir with space/f.txt\" \"b/dir with space/f.txt\"\n--- \"a/dir with space/f.txt\"\n+++ \"b/dir with space/f.txt\"\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(diff_section_path(quoted).as_deref(), Some("dir with space/f.txt"));
        assert!(filter_patch_for_path(quoted, "dir with space").contains("+b"));
    }
}
