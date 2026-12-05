//! Pair Mode prompt builders: invisible per-turn context blocks, dispatch prompts, and
//! workspace-conflict detection for 1-to-1 Master/Sub-Agent collaboration.

use super::MAX_SPEC_FIELD_BYTES;
use super::types::*;
use crate::runtime::Core;
use serde_json::json;
use std::path::Path;
use std::time::Duration;

pub(crate) fn truncate_utf8(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_string(), true)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionSlashKind {
    Reset,
    Compact,
}

pub(crate) fn classify_session_slash_cmd(raw: &str) -> Option<SessionSlashKind> {
    let first_tok = raw.split_whitespace().next()?;
    if first_tok.eq_ignore_ascii_case("/clear")
        || first_tok.eq_ignore_ascii_case("/new")
        || first_tok.eq_ignore_ascii_case("/reset")
    {
        return Some(SessionSlashKind::Reset);
    }
    if first_tok.eq_ignore_ascii_case("/compact") {
        return Some(SessionSlashKind::Compact);
    }
    None
}

pub(crate) fn format_sub_spec_brief(spec: &PairSubSpec) -> String {
    let base = if spec.agent.trim().is_empty() {
        spec.argv.first().map(String::as_str).unwrap_or("custom").to_string()
    } else {
        spec.agent.clone()
    };
    let core = match spec.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => format!("{base} ({m})"),
        None => base,
    };
    match spec.kind {
        PairSubKind::Cli => format!("{core} [cli]"),
        PairSubKind::Acp => core,
    }
}

pub(crate) fn build_unbound_pair_notice() -> String {
    "<h2-pair event=\"unbound\">\n\
     Paired sub-agent is no longer bound to this session. Handle all file edits, tests, and verification directly in this session; do not invoke pair dispatch.\n\
     </h2-pair>"
        .into()
}

pub(crate) fn build_full_pair_context(b: &PairBinding, is_acp: bool, workspace_notice: Option<&str>) -> String {
    let sub_label = b.sub_addr.as_deref().unwrap_or("lazy");
    let spec_brief = format_sub_spec_brief(&b.spec);
    let how_to_call = if is_acp {
        "Call MCP tool `h2_pair` with `action: \"dispatch\"`, passing `task`, `files_hint` (all coupled files in one verifiable slice), `acceptance`, `constraints`, optional fast `check_cmd`, and `verify_cmd` (use `action: \"diff\"` or `\"rollback\"` as needed)."
    } else {
        "Run `h2 pair dispatch --stdin --files 'a,b' --acceptance '...' [--check '<fast-cmd>'] --verify '<cmd>' <<'EOF'\\n<task spec>\\nEOF` via shell (use single quotes on CLI flags and put code/backticks inside `<<'EOF'`; use `h2 pair diff` / `h2 pair rollback` as needed)."
    };
    let last_note = b
        .history
        .last()
        .map(|r| format!("\nLast dispatch: {} ({}) — {}", r.id, r.status, r.task_title))
        .unwrap_or_default();
    let notice_line = workspace_notice
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|n| format!("\n         ⚠ {n}"))
        .unwrap_or_default();
    let sub_plane = match b.spec.kind {
        PairSubKind::Cli => "A dedicated background CLI sub-agent",
        PairSubKind::Acp => "A dedicated headless ACP sub-agent",
    };
    format!(
        "<h2-pair event=\"bound\" main=\"{main}\" sub=\"{sub_label}\" spec=\"{spec_brief}\" status=\"{status}\">\n\
         {sub_plane} (`{sub_label}`, {spec_brief}) is bound to your workspace for 1-to-1 Pair Mode (no wall-clock time cap while actively working). Keep all user conversation in YOUR session.\n\
         1. EXPLORE LOCALLY FIRST: Use your own read/search tools first to locate target files, types, and interfaces. Never blind-dispatch vague research.\n\
         2. DELEGATION GATE (before editing files):\n\
            - KEEP LOCAL: Q&A, planning, debugging investigation, or small localized edits (1 file AND <15 lines changed, no build-fix loop).\n\
            - DELEGATE TO SUB-AGENT: multi-file edits (>=2 files), non-trivial implementations/refactors (>=20 lines), unit/integration test authoring, or compile/test/fix loops. Scope each dispatch to ONE complete, independently verifiable slice (bundle coupled interface, implementation, call-site, and test files together so the workspace compiles cleanly; split only across independent stages).\n\
         3. HOW TO DISPATCH: {how_to_call} Do NOT edit workspace files concurrently while a dispatch is running.\n\
         4. REVIEW & 2-ROUND BREAKER: Always inspect returned `diffExcerpt` and independent `verify` output before reporting completion. After 2 failed dispatches on the same subtask, rollback and finish it directly.{last_note}{notice_line}\n\
         </h2-pair>",
        main = b.main_addr,
        status = b.status.as_str(),
    )
}

pub(crate) fn build_micro_pair_anchor(b: &PairBinding, is_acp: bool, workspace_notice: Option<&str>) -> String {
    let sub_label = b.sub_addr.as_deref().unwrap_or("lazy");
    let spec_brief = format_sub_spec_brief(&b.spec);
    let call_hint = if is_acp {
        "MCP `h2_pair` (`action: \"dispatch\"`)"
    } else {
        "`h2 pair dispatch --stdin` (single-quote CLI flags)"
    };
    let blocked_note =
        if b.status == PairStatus::Blocked { " [Sub-agent currently blocked awaiting approval/answer]" } else { "" };
    let breaker_note = if b.consecutive_failures >= REWORK_CIRCUIT_BREAKER_LIMIT {
        format!(
            " [CIRCUIT BREAKER: {} consecutive failed dispatches — rollback and complete this subtask directly in main]",
            b.consecutive_failures
        )
    } else {
        String::new()
    };
    let notice_line =
        workspace_notice.map(str::trim).filter(|s| !s.is_empty()).map(|n| format!(" ⚠ {n}")).unwrap_or_default();
    format!(
        "<h2-pair sub=\"{sub_label}\" spec=\"{spec_brief}\" status=\"{status}\">\n\
         Pair sub-agent active{blocked_note}{breaker_note}: explore locally first; keep Q&A and small (<15-line, 1-file) edits local; delegate >=2-file edits, >=20-line implementations/refactors, test writing, and compile/test/fix loops (1 complete verifiable slice per dispatch — keep coupled interface/call-site/test files together) via {call_hint}; always review `diffExcerpt` & `verify`, and stop delegating after 2 failed dispatches on the same subtask.{notice_line}\n\
         </h2-pair>",
        status = b.status.as_str(),
    )
}

/// Detects a sibling session actively running heavy/destructive workspace operations
/// (build-target removal, repo-wide cleans, archives) whose working directory overlaps `cwd`,
/// so the main agent can be warned before it dispatches more concurrent work into the same tree.
pub(crate) fn detect_workspace_conflicts(
    core: &Core,
    main_addr: &str,
    sub_addr: Option<&str>,
    cwd: &str,
) -> Option<String> {
    fn local(a: &str) -> &str {
        a.rsplit_once('/').map_or(a, |(_, tail)| tail)
    }
    let cwd = cwd.trim();
    if cwd.is_empty() {
        return None;
    }
    let st = core.lock();
    let cwd_path = Path::new(cwd);
    let main_local = local(main_addr);
    let sub_local = sub_addr.map(local);
    for t in st.pty_reg.terminals.values() {
        let ta = local(&t.address);
        if ta == main_local || sub_local.is_some_and(|s| ta == s) {
            continue;
        }
        if t.labels.get("pair.main").map(|m| local(m)) == Some(main_local) {
            continue;
        }
        let Some(fg) = t.foreground.as_ref() else {
            continue;
        };
        let active_cwd = if fg.cwd.trim().is_empty() { t.cwd.trim() } else { fg.cwd.trim() };
        if active_cwd.is_empty() {
            continue;
        }
        if !Path::new(active_cwd).starts_with(cwd_path) && !cwd_path.starts_with(Path::new(active_cwd)) {
            continue;
        }
        let fg_line = fg.argv.join(" ");
        let term_line = t.argv.join(" ");
        let preview_line = if fg_line.trim().is_empty() { term_line.as_str() } else { fg_line.as_str() };
        let lower = preview_line.to_ascii_lowercase();
        let argv0 = preview_line.split_whitespace().next().unwrap_or("").rsplit('/').next().unwrap_or("");
        let heavy = (argv0 == "rm" && lower.contains("target"))
            || lower.contains("cargo clean")
            || lower.contains("git clean")
            || lower.split(' ').any(|tok| tok == "7z" || tok == "7za");
        if !heavy {
            continue;
        }
        let preview: String = preview_line.chars().take(120).collect();
        return Some(format!(
            "Sibling session {} is running `{}` in this workspace — avoid concurrent build/target contention.",
            t.address, preview
        ));
    }
    None
}

pub(crate) fn summarize_title(task: &str) -> String {
    let first_line = task.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Pair task");
    let mut out: String = first_line.chars().take(64).collect();
    if first_line.chars().count() > 64 {
        out.push('…');
    }
    out
}

pub(crate) fn build_dispatch_prompt(
    dispatch_id: &str,
    context_prefix: &str,
    p: &PairDispatchParams,
    workspace_notice: Option<&str>,
    inferred_files: &[String],
    inferred_acceptance: Option<&str>,
) -> String {
    let mut sections = Vec::new();
    if !context_prefix.trim().is_empty() {
        sections.push(context_prefix.trim().to_string());
    }
    if let Some(notice) = workspace_notice.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!("[Workspace Notice]\n{notice}"));
    }
    let mut body = format!("[Pair Dispatch {dispatch_id}]\nTask:\n{}", p.task.trim());
    if !p.files_hint.is_empty() {
        body.push_str("\n\nFocus files:\n");
        for f in &p.files_hint {
            let t = f.trim();
            if !t.is_empty() {
                body.push_str(&format!("- {t}\n"));
            }
        }
    } else if !inferred_files.is_empty() {
        body.push_str("\n\nFocus files (inferred from task):\n");
        for f in inferred_files.iter().take(8) {
            body.push_str(&format!("- {}\n", f.trim()));
        }
    }
    if let Some(acc) = p.acceptance.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let (capped, trunc) = truncate_utf8(acc, MAX_SPEC_FIELD_BYTES);
        body.push_str(&format!("\n\nAcceptance criteria:\n{capped}{}", if trunc { "\n…(truncated)" } else { "" }));
    } else if let Some(acc) = inferred_acceptance.map(str::trim).filter(|s| !s.is_empty()) {
        body.push_str(&format!("\n\nAcceptance criteria (inferred):\n{acc}"));
    }
    if let Some(cons) = p.constraints.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let (capped, trunc) = truncate_utf8(cons, MAX_SPEC_FIELD_BYTES);
        body.push_str(&format!("\n\nConstraints:\n{capped}{}", if trunc { "\n…(truncated)" } else { "" }));
    }
    let ccmd = p.check_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let vcmd = p.verify_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(ccmd) = ccmd {
        body.push_str(&format!("\n\nQuick check (fast syntax/type check): `{ccmd}`"));
    }
    if let Some(vcmd) = vcmd {
        body.push_str(&format!("\n\nIndependent verification: `{vcmd}`"));
    }
    let verify_clause = match (ccmd, vcmd) {
        (Some(ccmd), Some(_)) => format!(
            "If you need an intermediate check, use `{ccmd}`; run `Independent verification` once at the end (the harness runs `verify_cmd` independently after your turn and deduplicates it when you already ran it cleanly)."
        ),
        (None, Some(_)) => "The harness runs the exact `verify_cmd` independently right after your turn and deduplicates it when you already ran it cleanly, so run it once yourself at the end when all edits look clean.".into(),
        (Some(ccmd), None) => format!("Run `{ccmd}` once after completing your edits to confirm cleanliness."),
        (None, None) => "If you run a build or test command, run it once after completing all related edits.".into(),
    };
    body.push_str(&format!(
        "\n\nExecution rules:\n\
         - Batch-edit, verify-last: The main session has already explored the codebase. Read ONLY targeted sections of Focus files (batch read/search calls where possible) and apply ALL related edits across target files before running any build, check, or test command — never run a build/test after each single edit. Focus files are starting anchors, not a hard boundary (creating sibling submodules when modularizing is fine; avoid repo-wide formatters or mass edits outside the target scope). {verify_clause}\n\
         - Preserve full diagnostics: NEVER pipe build, check, or test commands through `| tail`, `| head`, or narrow single-line `| grep` filters (truncating pipes discard root-cause errors and mask non-zero exit codes). If output may be verbose, redirect once to a temporary log file (`<cmd> > /tmp/h2-verify.log 2>&1`) and inspect it with read/search tools — never re-run an unchanged build/test command just to view different lines.\n\
         - Reply concisely when finished with: (1) what you changed, (2) files touched, and (3) any caveats."
    ));
    sections.push(body);
    sections.join("\n\n")
}

pub(crate) fn flatten_prompt_for_line_cli(prompt: &str) -> String {
    prompt.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" | ")
}

/// Core AI enrichment for sparse dispatches (no `files_hint`, task >= 40 chars): infers concrete
/// workspace files (existing relative paths without `..`) and a 1-sentence acceptance criterion.
/// Never mutates `p.files_hint`, so the `unhinted_files` audit stays faithful to explicit hints.
pub(crate) async fn enrich_sparse_dispatch(
    ai: &crate::ai::AiRuntime,
    cwd: &str,
    p: &PairDispatchParams,
) -> (Vec<String>, Option<String>) {
    if !p.files_hint.is_empty() || p.task.trim().chars().count() < 40 || !ai.is_configured() || ai.is_circuit_open() {
        return (Vec::new(), None);
    }
    let lang = ai.preferred_prompt_lang();
    let user_prompt = crate::ai::prompts::format_op_user_message(
        "task_enrich",
        lang,
        &json!({ "task": p.task.trim().chars().take(1200).collect::<String>(), "cwd": cwd }),
    );
    let req = crate::ai::AiCompleteRequest {
        op: "task_enrich".into(),
        tier: crate::ai::AiTaskTier::Nano,
        mode: crate::ai::AiConversationMode::StatelessSharedPrefix,
        user_prompt,
        max_tokens: 256,
        timeout: Duration::from_secs(3),
        ..Default::default()
    };
    let Ok(resp) = ai.complete(req).await else {
        return (Vec::new(), None);
    };
    let Some(parsed) = crate::ai::client::extract_json_object(&resp.content) else {
        return (Vec::new(), None);
    };
    let mut files = Vec::new();
    for f in parsed["files"].as_array().map(Vec::as_slice).unwrap_or(&[]).iter().filter_map(|v| v.as_str()) {
        let f = f.trim().trim_start_matches("./");
        if f.is_empty() || f.contains("..") || f.starts_with('/') || files.len() >= 8 {
            continue;
        }
        let full = Path::new(cwd).join(f);
        if full.is_file() || full.parent().is_some_and(|d| d.is_dir()) {
            files.push(f.to_string());
        }
    }
    let acceptance = parsed["acceptance"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(300).collect::<String>());
    (files, acceptance)
}

/// Drafts an answer for the paired sub-agent's question; returns `Some` only when Core AI is
/// confident (`confidence >= 0.88`) the task/acceptance/constraints context disambiguates it.
pub(crate) async fn draft_unambiguous_question_answer(
    ai: &crate::ai::AiRuntime,
    task: &str,
    acceptance: Option<&str>,
    constraints: Option<&str>,
    q: &crate::permissions::PublicQuestion,
) -> Option<String> {
    if !ai.is_configured() || ai.is_circuit_open() {
        return None;
    }
    let mut question = q.title.trim().to_string();
    for item in &q.questions {
        if !item.question.trim().is_empty() {
            if !question.is_empty() {
                question.push('\n');
            }
            question.push_str(item.question.trim());
        }
    }
    let options: Vec<String> =
        q.questions.iter().flat_map(|i| i.options.iter().map(|o| format!("{} ({})", o.label, o.value))).collect();
    let mut context = format!("Task:\n{}", task.trim());
    if let Some(a) = acceptance.map(str::trim).filter(|s| !s.is_empty()) {
        context.push_str(&format!("\n\nAcceptance:\n{a}"));
    }
    if let Some(c) = constraints.map(str::trim).filter(|s| !s.is_empty()) {
        context.push_str(&format!("\n\nConstraints:\n{c}"));
    }
    let lang = ai.preferred_prompt_lang();
    let user_prompt = crate::ai::prompts::format_op_user_message(
        "question_draft",
        lang,
        &json!({ "question": question, "options": options, "context": context.chars().take(1200).collect::<String>() }),
    );
    let req = crate::ai::AiCompleteRequest {
        op: "question_draft".into(),
        tier: crate::ai::AiTaskTier::Fast,
        mode: crate::ai::AiConversationMode::StatelessSharedPrefix,
        user_prompt,
        max_tokens: 160,
        timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let Ok(resp) = ai.complete(req).await else {
        return None;
    };
    let Some(parsed) = crate::ai::client::extract_json_object(&resp.content) else {
        return None;
    };
    let answer = parsed["answer"].as_str().map(str::trim).unwrap_or("");
    let confidence = parsed["confidence"].as_f64().unwrap_or(0.0);
    (confidence >= 0.88 && !answer.is_empty()).then(|| answer.chars().take(500).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_prompt_includes_check_cmd_and_universal_anti_thrash_rules() {
        let params = PairDispatchParams {
            task: "Update handler and call sites".into(),
            files_hint: vec!["src/handler.ts".into(), "src/routes.ts".into()],
            check_cmd: Some("npx tsc --noEmit".into()),
            verify_cmd: Some("npm test".into()),
            ..Default::default()
        };
        let prompt = build_dispatch_prompt("dp_1", "", &params, None, &[], None);
        assert!(prompt.contains("Quick check (fast syntax/type check): `npx tsc --noEmit`"));
        assert!(prompt.contains("Independent verification: `npm test`"));
        assert!(prompt.contains("Batch-edit, verify-last:"));
        assert!(prompt.contains("Preserve full diagnostics: NEVER pipe build, check, or test commands"));
        assert!(!prompt.to_ascii_lowercase().contains("cargo"));

        let binding: PairBinding = serde_json::from_value(json!({
            "mainAddr": "t1",
            "cwd": "/tmp",
            "spec": { "agent": "claude" },
            "boundMs": 0,
            "updatedMs": 0
        }))
        .unwrap();
        let full_ctx = build_full_pair_context(&binding, true, None);
        let micro_ctx = build_micro_pair_anchor(&binding, false, None);
        assert!(full_ctx.contains("independently verifiable slice") && !full_ctx.contains("1-3 cohesive files"));
        assert!(micro_ctx.contains("1 complete verifiable slice") && !micro_ctx.contains("1-3 cohesive files"));
    }
}
