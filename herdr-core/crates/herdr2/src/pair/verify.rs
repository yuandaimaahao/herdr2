//! Pair Mode verification & dispatch bookkeeping: independent verify execution, output truncation,
//! AI digests, collateral-file reverts, verify dedupe/auto-retry policy, and summary formatting.

use super::types::*;
use super::{
    DispatchFinalizeCtx, MAX_DIFF_EXCERPT_BYTES, MAX_SUB_REPLY_BYTES, MAX_VERIFY_OUTPUT_BYTES,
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

/// Parses the `N <label>` counter on a libtest `test result:` summary line (e.g. `"0 passed;"`,
/// `"43 filtered out;"`) — the number immediately preceding the label, anywhere in the line.
/// `None` when the label has no numeric counter.
fn libtest_count(line: &str, label: &str) -> Option<u64> {
    let needle = format!(" {label}");
    let mut best: Option<u64> = None;
    let mut from = 0usize;
    while let Some(rel) = line[from..].find(&needle) {
        let at = from + rel;
        let num_start = line[..at].rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
        if num_start < at
            && let Ok(n) = line[num_start..at].parse()
        {
            best = Some(n);
        }
        from = at + needle.len();
    }
    best
}

/// True when a passing test-command output actually ran zero tests because the filter matched
/// nothing: contains `running 0 tests`, EVERY `test result:` summary reports `0 passed`, and at
/// least one summary has `N filtered out` with `N > 0`. Never fires when any target ran `>= 1`
/// passing test or when no libtest summary lines are present.
pub(crate) fn detect_zero_tests_filtered(output: &str) -> bool {
    if !output.contains("running 0 tests") {
        return false;
    }
    let summaries: Vec<&str> = output.lines().filter(|l| l.contains("test result:")).collect();
    if summaries.is_empty() {
        return false;
    }
    summaries.iter().all(|l| libtest_count(l, "passed") == Some(0))
        && summaries.iter().any(|l| libtest_count(l, "filtered out").unwrap_or(0) > 0)
}

/// Flips an exit-0 verify to a failure when the test filter matched nothing, appending an
/// explicit `[zero-tests]` note so the failure reason (and the no-auto-retry policy) stays visible.
fn zero_tests_guard(combined: &str, ok: bool) -> (String, bool) {
    if ok && detect_zero_tests_filtered(combined) {
        (
            format!(
                "{combined}\n[zero-tests] verify command exited 0 but ran 0 tests (filter matched nothing); check test filter syntax"
            ),
            false,
        )
    } else {
        (combined.to_string(), ok)
    }
}

pub(crate) async fn run_verify_command_with_timeout(
    cwd: &str,
    cmd: &str,
    timeout_secs: u64,
) -> PairVerifyResult {
    let effective_timeout_secs = if timeout_secs == 0 { 86_400 } else { timeout_secs };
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
        match tokio::time::timeout(Duration::from_secs(effective_timeout_secs), child.wait()).await {
            Ok(Ok(status)) => {
                let raw_bytes = tokio::time::timeout(Duration::from_secs(2), read_task)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                let combined = String::from_utf8_lossy(&raw_bytes);
                let (combined, ok) = zero_tests_guard(&combined, status.success());
                let (output, truncated) = head_and_tail_truncate_utf8(combined.trim(), MAX_VERIFY_OUTPUT_BYTES);
                return PairVerifyResult {
                    cmd: cmd.to_string(),
                    exit_code: status.code(),
                    ok,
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
                    output: format!("verify command timed out after {effective_timeout_secs}s"),
                    truncated: false,
                    duration_ms: dispatch_elapsed_ms(started_ms, started, crate::runtime::now_ms()),
                    auto_retried: false,
                    skipped_duplicate: false,
                    digest: None,
                };
            }
        }
    }
    match tokio::time::timeout(Duration::from_secs(effective_timeout_secs), command.output()).await {
        Ok(Ok(out)) => {
            let mut combined = String::from_utf8_lossy(&out.stderr).to_string();
            let out_str = String::from_utf8_lossy(&out.stdout);
            if !out_str.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&out_str);
            }
            let (combined, ok) = zero_tests_guard(&combined, out.status.success());
            let (output, truncated) = head_and_tail_truncate_utf8(combined.trim(), MAX_VERIFY_OUTPUT_BYTES);
            PairVerifyResult {
                cmd: cmd.to_string(),
                exit_code: out.status.code(),
                ok,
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
            output: format!("verify command timed out after {effective_timeout_secs}s"),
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

/// True when a tool call executed *after* `verify_cmd` is strictly non-mutating wrt workspace
/// source files (read/search tools, `h2 pair patch` export/record, writing the temporary
/// `herdr2-pair-diffs/*.patch` artifact, or `buildlink` read-only MCP queries), so it must NOT
/// invalidate self-verify deduplication.
fn is_non_mutating_post_verify_tool(title: &str, detail: &str, tool_kind: Option<&str>) -> bool {
    if matches!(tool_kind.map(str::trim), Some("read" | "search")) {
        return true;
    }
    let lower_title = title.to_ascii_lowercase();
    let lower_blob = format!("{lower_title}\n{}", detail.to_ascii_lowercase());
    const READONLY_BUILDLINK_TOOLS: &[&str] = &[
        "server_read",
        "server_read_many",
        "server_stat",
        "server_search",
        "server_find",
        "server_ls",
        "server_locks",
        "server_context",
    ];
    if READONLY_BUILDLINK_TOOLS.iter().any(|t| {
        lower_title == *t || lower_title.ends_with(&format!("__{t}")) || lower_title.ends_with(&format!(":{t}"))
    }) {
        return true;
    }
    if lower_blob.contains("pair patch export") || lower_blob.contains("pair patch record") {
        return true;
    }
    if lower_blob.contains("herdr2-pair-diffs")
        && !lower_blob.contains("server_edit")
        && !lower_blob.contains("server_write")
        && !lower_blob.contains("server_patch")
    {
        return true;
    }
    false
}

/// Returns the truncated output (possibly empty) of the sub-agent's most recent clean run of
/// `verify_cmd` this turn when no later mutation forces re-verification; `None` if re-verification
/// is required.
pub(crate) fn find_clean_sub_verify_output(
    entries: &[crate::transcript::Entry],
    verify_cmd: &str,
    created_floor_ms: u64,
) -> Option<(String, bool)> {
    let needle = verify_cmd.trim();
    if needle.is_empty() {
        return None;
    }
    let mut last_terminal_run: Option<(bool, String)> = None;
    for e in entries {
        let crate::transcript::Entry::ToolCall { title, detail, status, tool_kind, ts_ms, .. } = e else {
            continue;
        };
        if *ts_ms != 0 && *ts_ms < created_floor_ms {
            continue;
        }
        let detail_str = detail.as_deref().unwrap_or("");
        let blob = format!("{title}\n{detail_str}");
        if blob.contains(needle) {
            let s = status.to_ascii_lowercase();
            if matches!(s.as_str(), "completed" | "done" | "ok" | "success") {
                let raw = detail_str.trim();
                let cleaned =
                    raw.strip_prefix(title.trim()).map(str::trim).filter(|rest| !rest.is_empty()).unwrap_or(raw);
                last_terminal_run = Some((true, cleaned.to_string()));
            } else if matches!(s.as_str(), "failed" | "error" | "cancelled" | "rejected" | "denied") {
                last_terminal_run = Some((false, String::new()));
            }
        } else if last_terminal_run.is_some()
            && !is_non_mutating_post_verify_tool(title, detail_str, tool_kind.as_deref())
        {
            // The sub kept mutating the workspace after its verify run: force re-verification.
            last_terminal_run = None;
        }
    }
    match last_terminal_run {
        // A cached sub-agent run that matched 0 tests must never bypass the zero-test guard
        // via deduplication: reject it on the full untruncated output so Core re-verifies.
        Some((true, out)) if detect_zero_tests_filtered(&out) => None,
        Some((true, out)) => Some(head_and_tail_truncate_utf8(&out, MAX_VERIFY_OUTPUT_BYTES)),
        _ => None,
    }
}

/// True when the sub-agent's most recent terminal run of this exact `verify_cmd` this turn
/// completed cleanly (and no later mutation forces re-verification) — verify can be deduplicated.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn sub_already_verified_cleanly(
    entries: &[crate::transcript::Entry],
    verify_cmd: &str,
    created_floor_ms: u64,
) -> bool {
    find_clean_sub_verify_output(entries, verify_cmd, created_floor_ms).is_some()
}

/// Whether a self-fix retry can plausibly help: never for passing/empty output, exit 127,
/// verify timeouts, zero-tests filter mismatches (a code edit cannot fix a bad test filter),
/// or verify-command misuse errors no code edit can fix.
pub(crate) fn should_auto_retry_verify(v: &PairVerifyResult) -> bool {
    if v.ok || v.output.trim().is_empty() || v.exit_code == Some(127) || v.output.contains("[zero-tests]") {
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
    external_files: &[String],
    unhinted_files: &[String],
    verify: Option<&PairVerifyResult>,
    breaker_tripped: bool,
    summary_line: Option<&str>,
    reverted_unhinted_files: &[String],
) -> String {
    let mut parts = Vec::new();
    match status {
        "done" | "verify_failed" | "changes_requested" => {
            if files.is_empty() && !external_files.is_empty() {
                parts.push(format!("0 local, {} external file(s) changed", external_files.len()));
            } else if !files.is_empty() && !external_files.is_empty() {
                parts.push(format!(
                    "{} local + {} external file(s) changed",
                    files.len(),
                    external_files.len()
                ));
            } else {
                parts.push(format!("{} file(s) changed", files.len()));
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
pub(crate) async fn send_sub_followup_prompt(
    ctx: &super::DispatchFinalizeCtx,
    prompt: &str,
) -> Option<u64> {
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

/// Send the ONE self-fix prompt (digest + verify output); returns the sub's new turn number.
pub(crate) async fn send_self_fix_prompt(
    ctx: &super::DispatchFinalizeCtx,
    cmd: &str,
    v: &PairVerifyResult,
) -> Option<u64> {
    let digest = v.digest.clone().unwrap_or_else(|| "unknown (AI digest unavailable)".into());
    let patch_path = super::patch_file::dispatch_patch_path(&ctx.dispatch_id);
    let prompt = format!(
        "[Pair Dispatch {id} · verify auto-fix]\n\
         The independent verification command `{cmd}` failed after your turn.\n\n\
         Detected root cause: {digest}\n\n\
         Verification output:\n{out}\n\n\
         Fix ONLY what is needed to make `{cmd}` pass — stay within the original task scope, do not mass-edit unrelated files, refresh LOCAL `{patch}` (`h2 pair patch export --id {id} --files ...` for local/symlinked repos, or `--stdin` / local patch write for remote repos) with your fix, and reply concisely with what you fixed.",
        id = ctx.dispatch_id,
        cmd = cmd,
        digest = digest,
        out = v.output.trim(),
        patch = patch_path.display(),
    );
    send_sub_followup_prompt(ctx, &prompt).await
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

    fn mk_tc(title: &str, kind: Option<&str>, ts: u64) -> crate::transcript::Entry {
        crate::transcript::Entry::ToolCall {
            turn: 1,
            id: "t".into(),
            title: title.into(),
            tool_kind: kind.map(str::to_string),
            status: "completed".into(),
            detail: None,
            attachments: Vec::new(),
            ts_ms: ts,
        }
    }

    #[test]
    fn sub_already_cleanly_resets_after_post_verify_edit() {
        let clean = vec![mk_tc("pytest -q", Some("execute"), 10)];
        assert!(sub_already_verified_cleanly(&clean, "pytest -q", 0));
        let edited = vec![
            mk_tc("pytest -q", Some("execute"), 10),
            mk_tc("read src/app.py", Some("read"), 11),
            mk_tc("edit src/app.py", Some("edit"), 12),
        ];
        assert!(!sub_already_verified_cleanly(&edited, "pytest -q", 0));
        let reverified = vec![
            mk_tc("pytest -q", Some("execute"), 10),
            mk_tc("edit src/app.py", Some("edit"), 12),
            mk_tc("pytest -q", Some("execute"), 13),
        ];
        assert!(sub_already_verified_cleanly(&reverified, "pytest -q", 0));

        let with_out = vec![crate::transcript::Entry::ToolCall {
            turn: 1,
            id: "t".into(),
            title: "pytest -q".into(),
            tool_kind: Some("execute".into()),
            status: "completed".into(),
            detail: Some("pytest -q\n\n33 passed in 0.1s".into()),
            attachments: Vec::new(),
            ts_ms: 15,
        }];
        let (out, trunc) = find_clean_sub_verify_output(&with_out, "pytest -q", 0).unwrap();
        assert_eq!(out, "33 passed in 0.1s");
        assert!(!trunc);

        // Post-verify `.patch` export and read-only `buildlink` tools must NOT wipe deduplication.
        let with_patch_export = vec![
            mk_tc("./bin/harness check", Some("execute"), 10),
            mk_tc("mcp__buildlink__server_read", Some("other"), 11),
            mk_tc("h2 pair patch export --id dp_1 --files aosp/frameworks/base/Foo.java", Some("execute"), 12),
            mk_tc("Write /tmp/herdr2-pair-diffs/dp_1.patch", Some("edit"), 13),
        ];
        assert!(sub_already_verified_cleanly(&with_patch_export, "./bin/harness check", 0));

        // Real post-verify remote mutation (`server_edit`) MUST invalidate deduplication.
        let with_remote_edit = vec![
            mk_tc("./bin/harness check", Some("execute"), 10),
            mk_tc("mcp__buildlink__server_edit", Some("other"), 11),
        ];
        assert!(!sub_already_verified_cleanly(&with_remote_edit, "./bin/harness check", 0));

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
        let files = vec![CheckpointFileStat {
            path: "src/a.rs".into(),
            status: Some("M".into()),
            added: 5,
            deleted: 1,
            binary: false,
        }];
        let summary = build_dispatch_summary("changes_requested", &files, &[], &[], None, false, None, &[]);
        assert!(summary.contains("1 file(s) changed"), "{summary}");
        assert!(!summary.contains("encountered an error"), "{summary}");
    }

    #[test]
    fn build_dispatch_summary_reports_deduped_verify_on_done() {
        let files = vec![CheckpointFileStat {
            path: "src/b.rs".into(),
            status: Some("M".into()),
            added: 2,
            deleted: 0,
            binary: false,
        }];
        let verify = PairVerifyResult {
            cmd: "cargo test -p herdr2".into(),
            exit_code: Some(0),
            ok: true,
            output: String::new(),
            truncated: false,
            duration_ms: 5,
            auto_retried: false,
            skipped_duplicate: true,
            digest: None,
        };
        let summary = build_dispatch_summary("done", &files, &[], &[], Some(&verify), false, None, &[]);
        assert!(summary.contains("1 file(s) changed"), "{summary}");
        assert!(summary.contains("verify passed (deduped)"), "{summary}");
        assert!(!summary.contains("verify passed (after 1 auto-fix)"), "{summary}");
        assert!(!summary.contains("CIRCUIT BREAKER"), "{summary}");
    }

    #[test]
    fn build_dispatch_summary_reports_breaker_and_exit_code_on_verify_failed() {
        let files = vec![CheckpointFileStat {
            path: "src/c.rs".into(),
            status: Some("M".into()),
            added: 7,
            deleted: 3,
            binary: false,
        }];
        let verify = PairVerifyResult {
            cmd: "cargo test -p herdr2".into(),
            exit_code: Some(101),
            ok: false,
            output: "error: test failed".into(),
            truncated: false,
            duration_ms: 9,
            auto_retried: false,
            skipped_duplicate: false,
            digest: Some("off-by-one in loop bound".into()),
        };
        let summary = build_dispatch_summary(
            "verify_failed",
            &files,
            &[],
            &[],
            Some(&verify),
            true,
            Some("  loop bound off by one\nignored second line  "),
            &[],
        );
        assert!(summary.contains("1 file(s) changed"), "{summary}");
        assert!(summary.contains("verify failed (exit 101)"), "{summary}");
        assert!(
            summary.contains("CIRCUIT BREAKER: >=2 consecutive failures — rollback and finish in main session"),
            "{summary}"
        );
        assert!(summary.ends_with("loop bound off by one"), "{summary}");
    }

    #[test]
    fn zero_tests_detected_only_when_every_target_ran_zero_and_filter_matched() {
        // Single target: 0 passed + filtered out -> detected.
        let single = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 12 filtered out; finished in 0.00s";
        assert!(detect_zero_tests_filtered(single), "{single}");

        // Multi-target where one target actually ran 3 tests -> never detected.
        let multi = "running 3 tests\n...\ntest result: ok. 3 passed; 0 failed; 0 filtered out; finished in 0.01s\n\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 0.00s";
        assert!(!detect_zero_tests_filtered(multi), "{multi}");

        // Normal non-test command output -> never detected.
        assert!(!detect_zero_tests_filtered("Build finished: 42 targets compiled\nwarning: unused variable"));
        assert!(!detect_zero_tests_filtered(""));

        // `running 0 tests` but nothing filtered out (genuinely empty suite) -> not a filter mismatch.
        let no_filter = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
        assert!(!detect_zero_tests_filtered(no_filter), "{no_filter}");

        // Summary lines without a parseable passed count must not be treated as zero.
        let odd = "running 0 tests\ntest result: ok. NO-COUNT passed; 5 filtered out";
        assert!(!detect_zero_tests_filtered(odd), "{odd}");
    }

    #[test]
    fn zero_tests_guard_flips_ok_and_appends_note() {
        let passing = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 measured; 9 filtered out".to_string();
        let (out, ok) = zero_tests_guard(&passing, true);
        assert!(!ok, "exit-0 zero-test run must flip to failed: {out}");
        assert!(out.contains("[zero-tests] verify command exited 0 but ran 0 tests (filter matched nothing); check test filter syntax"), "{out}");
        assert!(out.starts_with("running 0 tests"), "original output preserved: {out}");

        // Real passing output and failing runs pass through untouched.
        let real = "running 4 tests\ntest result: ok. 4 passed; 0 filtered out".to_string();
        assert_eq!(zero_tests_guard(&real, true), (real.clone(), true));
        let failed = "running 0 tests\ntest result: ok. 0 passed; 3 filtered out".to_string();
        assert_eq!(zero_tests_guard(&failed, false), (failed, false));
    }

    #[test]
    fn zero_tests_failure_never_triggers_auto_retry() {
        let v = PairVerifyResult {
            cmd: "cargo test no_such_filter".into(),
            exit_code: Some(0),
            ok: false,
            output: "running 0 tests\ntest result: ok. 0 passed; 7 filtered out\n[zero-tests] verify command exited 0 but ran 0 tests (filter matched nothing); check test filter syntax".into(),
            truncated: false,
            duration_ms: 1,
            auto_retried: false,
            skipped_duplicate: false,
            digest: None,
        };
        assert!(!should_auto_retry_verify(&v), "bad test filter must not waste an auto-fix round");
    }

    #[test]
    fn sub_verify_dedup_rejects_zero_tests_cached_output() {
        // The sub-agent's clean run of the exact verify command matched 0 tests: deduplication
        // must NOT trust it (otherwise the cached run would bypass the zero-test guard).
        let entries = vec![crate::transcript::Entry::ToolCall {
            turn: 1,
            id: "t".into(),
            title: "cargo test nothing_matches".into(),
            tool_kind: Some("execute".into()),
            status: "completed".into(),
            detail: Some(
                "cargo test nothing_matches\n\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 0.00s".into(),
            ),
            attachments: Vec::new(),
            ts_ms: 10,
        }];
        assert!(find_clean_sub_verify_output(&entries, "cargo test nothing_matches", 0).is_none());

        // A genuinely passing cached run is still deduplicated.
        let ok_entries = vec![crate::transcript::Entry::ToolCall {
            turn: 1,
            id: "t".into(),
            title: "cargo test real_filter".into(),
            tool_kind: Some("execute".into()),
            status: "completed".into(),
            detail: Some(
                "cargo test real_filter\n\nrunning 2 tests\n\ntest result: ok. 2 passed; 0 failed; 0 filtered out"
                    .into(),
            ),
            attachments: Vec::new(),
            ts_ms: 10,
        }];
        let (out, trunc) = find_clean_sub_verify_output(&ok_entries, "cargo test real_filter", 0).unwrap();
        assert!(out.contains("2 passed"), "{out}");
        assert!(!trunc);
    }
}
