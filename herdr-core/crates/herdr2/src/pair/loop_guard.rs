//! Mid-turn anti-thrash & spin-loop guards for paired sub-agents (`[Harness Loop Guard]`).
//!
//! Enforces project- and language-agnostic runtime guardrails:
//! - Zero-edit repeated build/test runs and output-truncating pipe reruns (`| tail`, `| head`, `| grep`).
//! - Piecemeal micro-edit (`1..=2` edits) + slow build/test (`>= 4s`) alternation.
//! - Repeated single-file edit/failure spin detection with optional Core AI arbitration.

/// Active anti-thrash check invoked during sub-agent execution even while progress watermarks
/// advance (catches blind-piped command reruns and single-edit + slow-build loops mid-turn).
pub(crate) async fn anti_thrash_guard(ctx: &super::DispatchFinalizeCtx, checked_entries: &mut usize) -> Option<String> {
    let entries = collect_turn_entries(ctx).await;
    if entries.len() <= *checked_entries {
        return None;
    }
    *checked_entries = entries.len();
    detect_command_thrash(&entries, ctx.created_ms.saturating_sub(2_000))
}

/// Language- and tool-agnostic detector for two universal sub-agent thrashing patterns:
/// 1. Zero-edit repeated command / blind-pipe reruns (`| tail`, `| head`, `| grep`, etc.).
/// 2. Piecemeal micro-edit (`1..=2` edits) + slow build/test (`>= 4s`) alternation.
pub(crate) fn detect_command_thrash(entries: &[crate::transcript::Entry], created_floor_ms: u64) -> Option<String> {
    let start_idx = entries
        .iter()
        .rposition(
            |e| matches!(e, crate::transcript::Entry::User { ts_ms, .. } if *ts_ms == 0 || *ts_ms >= created_floor_ms),
        )
        .map_or(0, |idx| idx + 1);
    let slice = &entries[start_idx..];

    let mut zero_edit_runs: std::collections::BTreeMap<String, (usize, usize)> = std::collections::BTreeMap::new();
    let mut edits_since_exec = 0usize;
    let mut micro_cycles = 0usize;
    let mut slow_micro_cycles = 0usize;

    for (idx, entry) in slice.iter().enumerate() {
        let crate::transcript::Entry::ToolCall { title, detail, tool_kind, ts_ms, .. } = entry else {
            continue;
        };
        if *ts_ms != 0 && *ts_ms < created_floor_ms {
            continue;
        }
        if is_mutating_edit_tool(title, tool_kind.as_deref(), detail.as_deref()) {
            zero_edit_runs.clear();
            edits_since_exec += 1;
            continue;
        }
        let Some(raw_cmd) = extract_exec_command(title, tool_kind.as_deref(), detail.as_deref()) else {
            continue;
        };
        let Some((stem, has_truncating_pipe)) = parse_exec_stem_and_pipe(&raw_cmd) else {
            continue;
        };
        if is_readonly_inspection_stem(&stem) {
            continue;
        }

        let rec = zero_edit_runs.entry(stem.clone()).or_insert((0, 0));
        rec.0 += 1;
        if has_truncating_pipe {
            rec.1 += 1;
        }
        let (count, piped_runs) = *rec;
        if (count >= 2 && piped_runs >= 1) || count >= 3 {
            let pipe_note = if piped_runs > 0 { " (with output-truncating pipes)" } else { "" };
            return Some(format!(
                "[Harness Loop Guard] You ran `{stem}` {count} times without any file edits in between{pipe_note}. Stop re-running unchanged build/test commands or piping them through `tail`/`head`/`grep` (which hides root-cause diagnostics and masks exit codes). Redirect verbose output once to a temporary log file (`<cmd> > /tmp/h2-verify.log 2>&1`), inspect the failure there, and apply code edits before running another command."
            ));
        }

        let exec_gap_ms = (*ts_ms > 0)
            .then(|| {
                slice[idx + 1..].iter().map(crate::transcript::Entry::ts_ms).find(|&t| t >= *ts_ms).map(|t| t - *ts_ms)
            })
            .flatten()
            .unwrap_or(0);
        if (1..=2).contains(&edits_since_exec) {
            micro_cycles += 1;
            if exec_gap_ms >= 4_000 {
                slow_micro_cycles += 1;
            }
        } else if edits_since_exec >= 3 {
            micro_cycles = 0;
            slow_micro_cycles = 0;
        }
        edits_since_exec = 0;

        if (micro_cycles >= 3 && slow_micro_cycles >= 2) || micro_cycles >= 5 {
            return Some(format!(
                "[Harness Loop Guard] Detected {micro_cycles} consecutive single-edit + build/test cycles. Stop running build or test commands after individual edits: inspect all remaining diagnostics and target call sites first, batch ALL related file edits together, and run verification once at the end."
            ));
        }
    }
    None
}

fn is_mutating_edit_tool(title: &str, tool_kind: Option<&str>, detail: Option<&str>) -> bool {
    let kind = tool_kind.map(str::trim).unwrap_or("").to_ascii_lowercase();
    if matches!(kind.as_str(), "edit" | "write" | "patch" | "notebookedit")
        || title.starts_with("Edit")
        || title.starts_with("Write")
        || title.starts_with("MultiEdit")
        || title.starts_with("NotebookEdit")
        || title.starts_with("apply_patch")
    {
        return true;
    }
    if let Some(cmd) = extract_exec_command(title, tool_kind, detail) {
        let norm = cmd.trim();
        let toks: Vec<&str> = norm.split_whitespace().collect();
        let prog = toks.first().copied().unwrap_or("").rsplit('/').next().unwrap_or("");
        if matches!(prog, "sed" | "perl") && toks.iter().any(|t| *t == "-i" || t.starts_with("-i")) {
            return true;
        }
        if prog == "patch"
            || (prog == "git" && toks.get(1).is_some_and(|s| matches!(*s, "apply" | "checkout" | "restore")))
        {
            return true;
        }
    }
    false
}

fn extract_exec_command(title: &str, tool_kind: Option<&str>, detail: Option<&str>) -> Option<String> {
    let kind = tool_kind.map(str::trim).unwrap_or("").to_ascii_lowercase();
    let is_exec_kind = matches!(kind.as_str(), "execute" | "bash" | "command" | "shell");
    let t = title.trim();
    let stripped_title = t
        .strip_prefix("Bash:")
        .or_else(|| t.strip_prefix("Bash "))
        .or_else(|| t.strip_prefix("Run:"))
        .or_else(|| t.strip_prefix("Execute:"))
        .or_else(|| t.strip_prefix("$ "))
        .map(str::trim);
    if !is_exec_kind && stripped_title.is_none() {
        return None;
    }
    let candidate = stripped_title.unwrap_or(t);
    if !candidate.is_empty()
        && !matches!(candidate.to_ascii_lowercase().as_str(), "bash" | "shell" | "execute" | "command" | "run command")
    {
        return Some(candidate.to_string());
    }
    detail.and_then(|d| d.lines().map(str::trim).find(|l| !l.is_empty())).map(str::to_string)
}

fn parse_exec_stem_and_pipe(raw_cmd: &str) -> Option<(String, bool)> {
    let collapsed = raw_cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim().trim_matches('`').trim();
    if trimmed.is_empty() {
        return None;
    }
    let stages = split_unquoted_pipes(trimmed);
    let mut trunc_idx = None;
    for (idx, stage) in stages.iter().enumerate().skip(1) {
        let s = stage.trim().trim_start_matches('&').trim().trim_end_matches(')').trim();
        let prog = s.split_whitespace().next().unwrap_or("").rsplit('/').next().unwrap_or("");
        if matches!(
            prog,
            "tail" | "head" | "grep" | "egrep" | "fgrep" | "rg" | "sed" | "awk" | "cut" | "less" | "more" | "wc"
        ) {
            trunc_idx = Some(idx);
            break;
        }
    }
    let upstream = match trunc_idx {
        Some(idx) => stages[..idx].join(" | "),
        None => trimmed.to_string(),
    };
    let stem = normalize_exec_stem(&upstream);
    (!stem.is_empty()).then_some((stem, trunc_idx.is_some()))
}

fn split_unquoted_pipes(cmd: &str) -> Vec<String> {
    let bytes = cmd.as_bytes();
    let mut stages = Vec::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' && !in_single {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
        } else if b == b'"' && !in_single {
            in_double = !in_double;
        } else if b == b'|' && !in_single && !in_double {
            if i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                i += 2;
                continue;
            }
            stages.push(cmd[start..i].to_string());
            start = i + 1;
        }
        i += 1;
    }
    stages.push(cmd[start..].to_string());
    stages
}

fn normalize_exec_stem(upstream: &str) -> String {
    let mut s = upstream.trim().trim_end_matches(';').trim();
    while s.starts_with('(') && !s.ends_with(')') {
        s = s[1..].trim();
    }
    while s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        s = s[1..s.len() - 1].trim();
    }
    let raw_toks: Vec<&str> = s.split_whitespace().collect();
    let mut keep = Vec::with_capacity(raw_toks.len());
    let mut skip_next = false;
    for tok in raw_toks {
        if skip_next {
            skip_next = false;
            continue;
        }
        if matches!(tok, "2>&1" | "1>&2" | "2>/dev/null" | ">/dev/null" | "&>/dev/null") {
            continue;
        }
        if matches!(tok, ">" | ">>" | "2>" | "2>>" | "&>") {
            skip_next = true;
            continue;
        }
        keep.push(tok.trim_end_matches(';'));
    }
    keep.join(" ")
}

fn is_readonly_inspection_stem(stem: &str) -> bool {
    let mut cur = stem.trim();
    loop {
        let trimmed = cur.trim_start_matches('(').trim();
        let Some((first_seg, rest)) = trimmed.split_once("&&") else {
            cur = trimmed;
            break;
        };
        let first_prog = first_seg.split_whitespace().next().unwrap_or("");
        if matches!(first_prog, "cd" | "pushd") {
            cur = rest.trim();
        } else {
            cur = trimmed;
            break;
        }
    }
    let toks: Vec<&str> = cur.split_whitespace().collect();
    let mut idx = 0usize;
    while idx < toks.len() {
        let t = toks[idx];
        if t == "env" || (t.contains('=') && !t.starts_with('-') && !t.starts_with('.') && !t.starts_with('/')) {
            idx += 1;
        } else {
            break;
        }
    }
    let Some(&raw_prog) = toks.get(idx) else {
        return true;
    };
    let prog = raw_prog.rsplit('/').next().unwrap_or(raw_prog);
    if prog == "sed" {
        return !toks[idx + 1..].iter().any(|t| *t == "-i" || t.starts_with("-i"));
    }
    if prog == "git" {
        let mut g = idx + 1;
        while g < toks.len() {
            let t = toks[g];
            if matches!(t, "-C" | "-c" | "--git-dir" | "--work-tree") {
                g += 2;
            } else if t.starts_with('-') {
                g += 1;
            } else {
                return matches!(
                    t,
                    "status"
                        | "diff"
                        | "log"
                        | "show"
                        | "branch"
                        | "rev-parse"
                        | "ls-files"
                        | "ls-tree"
                        | "grep"
                        | "blame"
                        | "describe"
                        | "remote"
                        | "config"
                        | "tag"
                        | "shortlog"
                        | "reflog"
                );
            }
        }
        return true;
    }
    matches!(
        prog,
        "ls" | "pwd"
            | "echo"
            | "printf"
            | "cat"
            | "head"
            | "tail"
            | "wc"
            | "nl"
            | "cut"
            | "tr"
            | "sort"
            | "uniq"
            | "awk"
            | "find"
            | "rg"
            | "grep"
            | "egrep"
            | "fgrep"
            | "stat"
            | "file"
            | "realpath"
            | "readlink"
            | "dirname"
            | "basename"
            | "which"
            | "type"
            | "command"
            | "printenv"
            | "uname"
            | "whoami"
            | "id"
            | "date"
            | "true"
            | "false"
            | "test"
            | "["
            | "tree"
            | "du"
            | "df"
            | "ps"
            | "lsof"
    )
}

/// Spin detection (>= 4 edits/file or >= 3 failed tools this turn) + Core AI `loop_detect`
/// arbitration; stricter deterministic thresholds when AI is off. Returns the one-shot steer text.
pub(crate) async fn spin_guard(ctx: &super::DispatchFinalizeCtx, checked_entries: &mut usize) -> Option<String> {
    let created_floor = ctx.created_ms.saturating_sub(2_000);
    let entries = collect_turn_entries(ctx).await;
    if entries.is_empty() {
        return None;
    }
    if let Some(thrash_hint) = detect_command_thrash(&entries, created_floor) {
        *checked_entries = entries.len();
        return Some(thrash_hint);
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
    if ctx
        .core
        .pair
        .steer(
            &ctx.core,
            super::types::PairSteerParams {
                main: Some(ctx.main_addr.clone()),
                caller: None,
                text: text.to_string(),
                interrupt: false,
                on: None,
            },
        )
        .await
        .is_ok()
    {
        return;
    }
    match ctx.sub_target {
        crate::runtime::TargetKey::Agent(id) => {
            let _ = ctx.core.send(id, text, false, None, Some(&ctx.main_addr)).await;
        }
        crate::runtime::TargetKey::Terminal(tid) => {
            let _ = ctx.core.pty_send(tid, text, true, None).await;
        }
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
    fn command_thrash_catches_blind_pipe_reruns_across_ecosystems() {
        let py_reruns = vec![
            mk_tc("(cd backend && pytest tests/test_api.py 2>&1 | tail -8)", Some("execute"), 1_000),
            mk_tc("(cd backend && pytest tests/test_api.py 2>&1 | tail -25)", Some("execute"), 5_000),
        ];
        let msg = detect_command_thrash(&py_reruns, 0).expect("should flag blind-pipe rerun");
        assert!(msg.contains("[Harness Loop Guard]"));
        assert!(msg.contains("cd backend && pytest tests/test_api.py"));

        let gradle_reruns = vec![
            mk_tc("./gradlew test | grep FAILED", Some("execute"), 1_000),
            mk_tc("./gradlew test", Some("execute"), 8_000),
        ];
        assert!(detect_command_thrash(&gradle_reruns, 0).is_some());

        let ninja_reruns = vec![
            mk_tc("ninja -C out app", Some("execute"), 1_000),
            mk_tc("ninja -C out app", Some("execute"), 4_000),
            mk_tc("ninja -C out app", Some("execute"), 7_000),
        ];
        assert!(detect_command_thrash(&ninja_reruns, 0).is_some());

        let edited_between = vec![
            mk_tc("npm test | tail -10", Some("execute"), 1_000),
            mk_tc("Edit src/index.ts", Some("edit"), 3_000),
            mk_tc("npm test", Some("execute"), 4_000),
        ];
        assert!(detect_command_thrash(&edited_between, 0).is_none());

        let readonly_ops = vec![
            mk_tc("cat /tmp/h2-verify.log | head -40", Some("execute"), 1_000),
            mk_tc("cat /tmp/h2-verify.log | tail -40", Some("execute"), 2_000),
            mk_tc("(cd backend && git diff | head -30)", Some("execute"), 3_000),
            mk_tc("(cd backend && git diff | tail -30)", Some("execute"), 4_000),
            mk_tc("rg -n handler src | head -20", Some("execute"), 5_000),
            mk_tc("rg -n handler src | tail -20", Some("execute"), 6_000),
        ];
        assert!(detect_command_thrash(&readonly_ops, 0).is_none());
    }

    #[test]
    fn command_thrash_catches_piecemeal_single_edit_slow_build_cycles() {
        let piecemeal = vec![
            mk_tc("Edit src/a.go", Some("edit"), 1_000),
            mk_tc("go test ./...", Some("execute"), 2_000),
            mk_tc("Edit src/b.go", Some("edit"), 8_000),
            mk_tc("go test ./...", Some("execute"), 9_000),
            mk_tc("Edit src/c.go", Some("edit"), 16_000),
            mk_tc("go test ./...", Some("execute"), 17_000),
        ];
        let msg = detect_command_thrash(&piecemeal, 0).expect("should flag piecemeal slow build loop");
        assert!(msg.contains("single-edit + build/test cycles"));

        let batched = vec![
            mk_tc("Edit src/a.go", Some("edit"), 1_000),
            mk_tc("Edit src/b.go", Some("edit"), 2_000),
            mk_tc("Edit src/c.go", Some("edit"), 3_000),
            mk_tc("go test ./...", Some("execute"), 4_000),
        ];
        assert!(detect_command_thrash(&batched, 0).is_none());

        let fast_checks = vec![
            mk_tc("Edit src/a.py", Some("edit"), 1_000),
            mk_tc("python3 -m py_compile src/a.py", Some("execute"), 1_200),
            mk_tc("Edit src/b.py", Some("edit"), 1_600),
            mk_tc("python3 -m py_compile src/b.py", Some("execute"), 1_800),
            mk_tc("Edit src/c.py", Some("edit"), 2_200),
            mk_tc("python3 -m py_compile src/c.py", Some("execute"), 2_400),
        ];
        assert!(detect_command_thrash(&fast_checks, 0).is_none());
    }
}
