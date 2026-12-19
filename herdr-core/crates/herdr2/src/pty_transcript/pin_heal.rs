//! Self-healing for stale pinned PTY sessions (e.g., a CLI launched manually in a shell with
//! `codex resume <old-sid>` without Herdr2 hooks that later switches in-process to a new session).
//!
//! When a pinned transcript file stops receiving updates while the terminal receives newer
//! prompts (`h2 send` / Flash Note) or shows newer live screen text that matches a newer
//! unclaimed candidate in the same `cwd`, switch to that candidate instead of sticking to the
//! stale file.

use super::*;

pub(super) type ParsedTranscript = (Vec<Entry>, ReadSessionMeta);
pub(super) type ResolvedCandidate = (Candidate, Option<ParsedTranscript>);

pub(super) fn parse_candidate(best: &Candidate) -> ParsedTranscript {
    match best.provider {
        Provider::Claude | Provider::Qoder | Provider::QoderCn => parse_claude_jsonl(&best.path),
        Provider::Codex => parse_codex_jsonl(&best.path),
        Provider::Cursor => parse_cursor_jsonl(&best.path),
        Provider::Grok => parse_grok_jsonl(&best.path),
        Provider::Qwen => {
            if best.path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                parse_claude_jsonl(&best.path)
            } else {
                parse_gemini_json(&best.path)
            }
        }
        Provider::Pi => parse_pi_jsonl(&best.path),
        Provider::Agy => parse_agy_jsonl(&best.path),
        Provider::Codebuddy => parse_codebuddy_jsonl(&best.path),
    }
}

fn normalize_ws_text(raw: &str) -> String {
    raw.replace("\r\n", "\n").trim().to_string()
}

fn entries_contain_prompt(entries: &[Entry], prompt: &str) -> bool {
    let needle = normalize_ws_text(prompt);
    if needle.is_empty() {
        return false;
    }
    let needle_chars = needle.chars().count();
    let needle_first_line = needle.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    entries.iter().rev().any(|e| {
        let Entry::User { text, .. } = e else {
            return false;
        };
        let hay = normalize_ws_text(text);
        if hay == needle {
            return true;
        }
        if needle_chars >= 4 && hay.contains(&needle) {
            return true;
        }
        needle_first_line.chars().count() >= 10 && hay.contains(needle_first_line)
    })
}

fn distinctive_screen_lines(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in lines.iter().rev() {
        let t = raw.trim();
        if t.chars().count() < 8 {
            continue;
        }
        if t.chars().all(|c| !c.is_alphanumeric()) {
            continue;
        }
        let lower = t.to_ascii_lowercase();
        if lower.contains("shortcuts")
            || lower.contains("ask codex")
            || lower.contains("back to bottom")
            || lower.contains("context ") && lower.contains("% used")
        {
            continue;
        }
        out.push(t.to_string());
        if out.len() >= 16 {
            break;
        }
    }
    out
}

fn screen_entry_overlap(entries: &[Entry], screen_lines: &[String]) -> usize {
    if screen_lines.is_empty() {
        return 0;
    }
    let recent_texts: Vec<&str> = entries
        .iter()
        .rev()
        .filter_map(|e| match e {
            Entry::User { text, .. } | Entry::Assistant { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .take(6)
        .collect();
    if recent_texts.is_empty() {
        return 0;
    }
    screen_lines
        .iter()
        .filter(|line| {
            let l = line.as_str();
            recent_texts.iter().any(|txt| {
                txt.contains(l)
                    || txt
                        .lines()
                        .map(str::trim)
                        .any(|el| el.chars().count() >= 10 && (l.contains(el) || el.contains(l)))
            })
        })
        .count()
}

/// Checks whether `pinned` has gone stale because the CLI switched in-process to a newer
/// unclaimed session in `others`. Returns the chosen candidate along with its parsed transcript
/// when parsing already occurred so the caller never parses the same file twice.
pub(super) fn resolve_pinned_or_heal(
    snap: &PtySnapshot,
    pinned: Candidate,
    mut others: Vec<Candidate>,
) -> ResolvedCandidate {
    if others.is_empty() {
        return (pinned, None);
    }

    // Signal A: A prompt sent to this terminal (e.g. via Flash Note / `h2 send`) is newer than
    // the pinned transcript's mtime, and a newer unclaimed candidate actually recorded it.
    let newer_prompts: Vec<(u64, &str)> = snap
        .sent_prompts
        .iter()
        .rev()
        .filter(|(_, ts_ms, text)| !text.trim().is_empty() && *ts_ms > pinned.mtime_ms.saturating_add(2_000))
        .map(|(_, ts_ms, text)| (*ts_ms, text.as_str()))
        .take(4)
        .collect();
    if !newer_prompts.is_empty() {
        let min_prompt_ts = newer_prompts.iter().map(|(ts, _)| *ts).min().unwrap_or(0);
        others.retain(|c| c.mtime_ms > pinned.mtime_ms && c.mtime_ms.saturating_add(2_000) >= min_prompt_ts);
        others.sort_by_key(|c| std::cmp::Reverse(c.mtime_ms));
        for cand in others.into_iter().take(6) {
            let (entries, meta) = parse_candidate(&cand);
            if newer_prompts.iter().any(|(_, prompt)| entries_contain_prompt(&entries, prompt)) {
                return (cand, Some((entries, meta)));
            }
        }
        return (pinned, None);
    }

    // Signal B: No sent_prompts, but the terminal had live activity well after `pinned.mtime_ms`
    // and its visible screen matches a newer unclaimed candidate while NOT matching `pinned`.
    if let Some(act_ms) = snap.last_activity_ms
        && act_ms > pinned.mtime_ms.saturating_add(5_000)
        && !snap.screen_lines.is_empty()
    {
        let screen = distinctive_screen_lines(&snap.screen_lines);
        if !screen.is_empty() {
            others.retain(|c| c.mtime_ms > pinned.mtime_ms && c.mtime_ms.saturating_add(120_000) >= act_ms);
            others.sort_by_key(|c| std::cmp::Reverse(c.mtime_ms));
            if !others.is_empty() {
                let (pinned_entries, pinned_meta) = parse_candidate(&pinned);
                let pinned_hits = screen_entry_overlap(&pinned_entries, &screen);
                if pinned_hits == 0 {
                    for cand in others.into_iter().take(4) {
                        let (entries, meta) = parse_candidate(&cand);
                        if screen_entry_overlap(&entries, &screen) > 0 {
                            return (cand, Some((entries, meta)));
                        }
                    }
                }
                return (pinned, Some((pinned_entries, pinned_meta)));
            }
        }
    }

    (pinned, None)
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn path_matches_provider(path: &Path, provider: Provider) -> bool {
    if !path.is_file() {
        return false;
    }
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    match provider {
        Provider::Codex => ext == "jsonl" && codex_sid_from_header(path).is_some(),
        Provider::Agy => agy_cid_from_path(path).is_some(),
        Provider::Pi => ext == "jsonl" && pi_sid_from_header(path).is_some(),
        Provider::Grok => grok_sid_from_path(path).is_some(),
        Provider::Claude | Provider::Qoder | Provider::QoderCn | Provider::Codebuddy => {
            ext == "jsonl" && !stem.is_empty() && !stem.starts_with("agent-")
        }
        Provider::Cursor => ext == "jsonl" && !stem.is_empty(),
        Provider::Qwen => matches!(ext, "jsonl" | "json") && !stem.is_empty(),
    }
}

/// Attempts to recover when `snap.pinned_session_id` has no matching file on disk (for example,
/// when an ephemeral background helper hook overwrote `cli_session_id` while `cli_transcript_path`
/// still points to the real session file).
///
/// Order:
/// 1. `snap.pinned_transcript_path` if it matches a non-excluded candidate or a valid on-disk file
///    for `provider` (not in `excluded_session_ids`).
/// 2. Up to 6 newest non-excluded `candidates` whose parsed entries match `sent_prompts` or
///    overlap distinctive live `screen_lines` (skipping files strictly older than `session_cleared_ms`).
/// 3. `None`, so a fresh empty session never hijacks an unrelated older conversation.
pub(super) fn resolve_missing_pinned(
    snap: &PtySnapshot,
    provider: Provider,
    mut candidates: Vec<Candidate>,
) -> Option<ResolvedCandidate> {
    if let Some(ref tp) = snap.pinned_transcript_path {
        if let Some(idx) = candidates.iter().position(|c| same_path(&c.path, tp)) {
            return Some((candidates.remove(idx), None));
        }
        if path_matches_provider(tp, provider) {
            let cand = Candidate { path: tp.clone(), provider, mtime_ms: mtime_ms(tp), first_ts_ms: 0 };
            let excluded =
                candidate_session_id(&cand).as_deref().is_some_and(|sid| snap.excluded_session_ids.contains(sid));
            if !excluded {
                return Some((cand, None));
            }
        }
    }

    let prompts: Vec<&str> = snap
        .sent_prompts
        .iter()
        .rev()
        .filter(|(_, _, text)| !text.trim().is_empty())
        .map(|(_, _, text)| text.as_str())
        .take(4)
        .collect();
    let screen = distinctive_screen_lines(&snap.screen_lines);
    if prompts.is_empty() && screen.is_empty() {
        return None;
    }

    if let Some(cleared_ms) = snap.session_cleared_ms {
        let floor = cleared_ms.saturating_sub(CLEAR_SLACK_MS);
        candidates.retain(|c| c.mtime_ms >= floor);
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.mtime_ms));
    for cand in candidates.into_iter().take(6) {
        let (entries, meta) = parse_candidate(&cand);
        let prompt_hit = prompts.iter().any(|p| entries_contain_prompt(&entries, p));
        let screen_hit = !screen.is_empty() && screen_entry_overlap(&entries, &screen) > 0;
        if prompt_hit || screen_hit {
            return Some((cand, Some((entries, meta))));
        }
    }
    None
}

pub(super) fn populate_screen_lines_if_pinned(
    snap: &mut PtySnapshot,
    target: Option<&crate::terminals::Terminal>,
    st: &crate::runtime::State,
) {
    if snap.pinned_session_id.is_some()
        && let Some(t) = target
        && let Some(screen) = st.screens.get(&t.id())
    {
        let txt = crate::stitch::text(&screen.screen_rows());
        snap.screen_lines = txt.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
    }
}

/// Records a stale-pin self-healing transition so future reads stay locked onto `new_sid`:
/// marks `old_pinned_sid` in `pty_session_resets.excluded_sids` (leaving `cleared_ms` untouched
/// so the live session's earlier entries are not hidden) and re-pins checkpoints / `saved_cli`.
pub(crate) fn record_healed_session(
    core: &crate::runtime::Core,
    st: &mut crate::runtime::State,
    id: u32,
    term_addr: &str,
    old_pinned_sid: Option<&str>,
    new_sid: &str,
) {
    let Some(old_sid) = old_pinned_sid.filter(|old| *old != new_sid) else {
        return;
    };
    let fg_pid =
        st.pty_reg.terminals.get(&id).and_then(|t| t.foreground.as_ref()).and_then(|f| u32::try_from(f.pid).ok());
    {
        let reset = st.pty_session_resets.entry(id).or_default();
        if reset.fg_pid.is_some() && fg_pid.is_some() && reset.fg_pid != fg_pid {
            reset.excluded_sids.clear();
            reset.cleared_ms = 0;
        }
        reset.fg_pid = fg_pid;
        reset.excluded_sids.insert(old_sid.to_string());
        reset.excluded_sids.remove(new_sid);
    }
    let mut tc = core.target_checkpoints(st, term_addr);
    if tc.cli_session_id.as_deref() == Some(old_sid) || tc.cli_session_id.is_none() {
        let kind = tc.cli_kind.clone();
        let keep_tc_path = tc.cli_transcript_path.as_deref().is_some_and(|tp| {
            let p = Path::new(tp);
            p.is_file() && session_id_from_transcript_path(p, kind.as_deref()).as_deref() == Some(new_sid)
        });
        tc.cli_session_id = Some(new_sid.to_string());
        if !keep_tc_path {
            tc.cli_transcript_path = None;
        }
        core.save_target_checkpoints(st, tc);
    }
    if let Some(t) = st.pty_reg.terminals.get_mut(&id)
        && let Some(saved) = t.saved_cli.as_mut()
    {
        let keep_saved_path = saved.transcript_path.as_deref().is_some_and(|tp| {
            let p = Path::new(tp);
            p.is_file() && session_id_from_transcript_path(p, Some(saved.kind.as_str())).as_deref() == Some(new_sid)
        });
        saved.session_id = Some(new_sid.to_string());
        if !keep_saved_path {
            saved.transcript_path = None;
        }
        core.save_pty_soon();
    }
}
