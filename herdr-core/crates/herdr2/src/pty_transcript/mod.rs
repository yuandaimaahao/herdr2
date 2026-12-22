//! Structured transcript extraction for terminal-hosted coding agents (Claude Code,
//! Codex CLI, Cursor CLI, Grok CLI, Qwen Code, Pi / oh-my-pi, and Antigravity CLI)
//! plus optimistic merging of prompts sent via `h2 send`.

mod codebuddy;
mod discovery;
mod media;
mod parsers;
mod parsers_ext;
mod pin_heal;
mod question;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod tests;

pub(crate) use codebuddy::{
    codebuddy_root, codebuddy_slug, find_codebuddy_session_file, find_codebuddy_session_file_in, parse_codebuddy_jsonl,
};
pub(crate) use discovery::{
    ProcAgyProbe, claude_root, claude_slug, codex_root, created_ms, cursor_project_slug, cwd_matches,
    find_agy_transcript_by_cid, find_claude_session_file, find_codex_rollout_by_sid, grok_project_slug,
    grok_sid_from_path, mtime_ms, normalize_cwd, pick_agy_log_file, probe_agy_proc, qoder_root, sorted_subdirs_desc,
};
pub(crate) use parsers::{
    clean_claude_text, is_claude_user_noise, parse_claude_jsonl, parse_codex_jsonl, strip_system_reminders,
};
pub(crate) use parsers_ext::{
    clean_cursor_user_text, clean_grok_user_text, parse_agy_jsonl, parse_cursor_jsonl, parse_gemini_json,
    parse_grok_jsonl, parse_pi_jsonl, strip_user_request_wrapper,
};
pub(crate) use pin_heal::record_healed_session;

#[allow(unused_imports)]
use self::{codebuddy::*, discovery::*, parsers::*, parsers_ext::*, question::*};
#[allow(unused_imports)]
use crate::acp::proto::AcpContextUsage;
use crate::api::ReadSessionMeta;
use crate::drove::crypto::sha256_hex;
use crate::terminals::Terminal;
use crate::transcript::{Entry, cap_tool_detail};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 2000;
const MAX_BYTES: usize = 2 << 20;
const MTIME_SLACK_MS: u64 = 3_000;
const START_SLACK_MS: u64 = 2_000;
const CLEAR_SLACK_MS: u64 = 1_000;

#[derive(Clone, Debug, Default)]
pub struct PtySnapshot {
    pub cwd: String,
    pub started_ms: u64,
    pub agent_hint: Option<String>,
    pub sent_prompts: Vec<(u64, u64, String)>,
    pub turn: u64,
    pub resumed: bool,
    pub fg_pid: Option<u32>,
    /// Session ID pinned to this terminal (from checkpoint/hook capture), when known.
    pub pinned_session_id: Option<String>,
    /// Explicit transcript path recorded alongside `pinned_session_id` (used to self-heal
    /// when `pinned_session_id` is absent on disk, e.g. poisoned by an ephemeral helper hook).
    pub pinned_transcript_path: Option<PathBuf>,
    /// Session IDs owned by other agents/terminals (e.g. ACP side-chat/handoff agents in the same cwd)
    /// or cleared in-process via `/clear` that must never be attributed to this PTY terminal.
    pub excluded_session_ids: HashSet<String>,
    /// Epoch ms of the most recent in-process `/clear` (or `/new` / `/reset`) on this terminal;
    /// when set, discovery rejects older transcripts and never falls back to older sessions.
    pub session_cleared_ms: Option<u64>,
    /// Epoch ms of the terminal's most recent status/activity update (used for stale-pin self-healing).
    pub last_activity_ms: Option<u64>,
    /// Recent visible non-empty lines from the live terminal screen (used for stale-pin self-healing).
    pub screen_lines: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Provider {
    Claude,
    Codex,
    Cursor,
    Grok,
    Qwen,
    Pi,
    Agy,
    Qoder,
    QoderCn,
    Codebuddy,
}

impl Provider {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Cursor => "cursor",
            Provider::Grok => "grok",
            Provider::Qwen => "qwen",
            Provider::Pi => "pi",
            Provider::Agy => "agy",
            Provider::Qoder => "qoder",
            Provider::QoderCn => "qodercn",
            Provider::Codebuddy => "codebuddy",
        }
    }
}

pub(crate) fn is_valid_agy_cid(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty()
        && !matches!(s, "transcript" | "transcript_full" | "logs" | ".system_generated")
        && !s.contains('/')
        && !s.contains('\\')
        && !s.contains("..")
}

pub(crate) fn agy_cid_from_path(path: &Path) -> Option<String> {
    let logs = path.parent()?;
    if logs.file_name().and_then(|s| s.to_str()) != Some("logs") {
        return None;
    }
    let sys = logs.parent()?;
    if sys.file_name().and_then(|s| s.to_str()) != Some(".system_generated") {
        return None;
    }
    sys.parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| is_valid_agy_cid(s))
        .map(str::to_string)
}

pub(super) fn codex_sid_from_header(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    for line in BufReader::new(file).lines().take(12).flatten() {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if v.get("type").and_then(Value::as_str) == Some("session_meta")
            && let Some(sid) = v.pointer("/payload/id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            return Some(sid.to_string());
        }
    }
    None
}

pub(super) fn pi_sid_from_header(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut line = String::new();
    BufReader::new(file).read_line(&mut line).ok()?;
    let v = serde_json::from_str::<Value>(line.trim()).ok()?;
    if v.get("type").and_then(Value::as_str) == Some("session")
        && let Some(sid) = v.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
    {
        return Some(sid.to_string());
    }
    None
}

pub(crate) fn session_id_from_transcript_path(path: &Path, hint: Option<&str>) -> Option<String> {
    match hint {
        Some("agy") => agy_cid_from_path(path),
        Some("codex") => codex_sid_from_header(path),
        Some("grok") => grok_sid_from_path(path),
        Some("pi") => pi_sid_from_header(path),
        _ => agy_cid_from_path(path).or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with("agent-"))
                .map(str::to_string)
        }),
    }
}

pub(super) struct Candidate {
    pub(super) path: PathBuf,
    pub(super) provider: Provider,
    pub(super) mtime_ms: u64,
    pub(super) first_ts_ms: u64,
}

pub(super) fn candidate_session_id(c: &Candidate) -> Option<String> {
    match c.provider {
        Provider::Claude
        | Provider::Cursor
        | Provider::Qwen
        | Provider::Qoder
        | Provider::QoderCn
        | Provider::Codebuddy => c
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("agent-"))
            .map(str::to_string),
        Provider::Grok => grok_sid_from_path(&c.path),
        Provider::Codex => codex_sid_from_header(&c.path),
        Provider::Agy => agy_cid_from_path(&c.path),
        Provider::Pi => pi_sid_from_header(&c.path),
    }
}

pub(crate) fn argv_has_resume(argv: &[String]) -> bool {
    let has_flag = argv.iter().any(|arg| {
        matches!(arg.as_str(), "--resume" | "-r" | "--continue" | "-c" | "--conversation")
            || arg.starts_with("--resume=")
            || arg.starts_with("--conversation=")
    });
    if has_flag {
        return true;
    }
    let is_codex = argv.iter().any(|a| {
        let base = a.rsplit(['/', '\\']).next().unwrap_or(a).to_ascii_lowercase();
        base == "codex" || base == "codex.exe"
    });
    is_codex && argv.iter().any(|a| a == "resume")
}

pub fn snapshot_from_terminal(t: &Terminal, sent_prompts: Option<&Vec<(u64, u64, String)>>) -> PtySnapshot {
    let raw_cwd = t
        .foreground
        .as_ref()
        .map(|f| f.cwd.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| t.last_cwd.as_deref().filter(|s| !s.is_empty()))
        .unwrap_or(t.cwd.as_str());
    let cwd = normalize_cwd(raw_cwd);
    let started_ms = t.program_started_ms.unwrap_or(t.created_ms);
    let agent_hint = detect_agent_hint(t);
    let turn = t.turn;
    let fg_pid = t.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok());
    let resumed = crate::pty_adapters::terminal_active_resume_argv(t).is_some();
    PtySnapshot {
        cwd,
        started_ms,
        agent_hint,
        sent_prompts: sent_prompts.cloned().unwrap_or_default(),
        turn,
        resumed,
        fg_pid,
        pinned_session_id: None,
        pinned_transcript_path: None,
        excluded_session_ids: HashSet::new(),
        session_cleared_ms: None,
        last_activity_ms: t.status_ms,
        screen_lines: Vec::new(),
    }
}

/// Options accepted by `codex resume` that consume a separate following value token.
pub(crate) const CODEX_RESUME_VALUE_FLAGS: &[&str] = &[
    "-c",
    "--config",
    "--enable",
    "--disable",
    "--remote",
    "--remote-auth-token-env",
    "--env",
    "-i",
    "--image",
    "-m",
    "--model",
    "--local-provider",
    "-p",
    "--profile",
    "-s",
    "--sandbox",
    "-C",
    "--cd",
    "--add-dir",
    "-a",
    "--ask-for-approval",
    "--output-schema",
    "--color",
];

/// Parses the explicit `[SESSION_ID]` positional argument (and its argv index) from a
/// `codex resume [OPTIONS] [SESSION_ID] [PROMPT]` invocation, correctly skipping flags such as
/// `--dangerously-bypass-approvals-and-sandbox` or `-m <model>` placed before the session ID.
pub(crate) fn parse_codex_resume_id_pos(argv: &[String]) -> Option<(usize, String)> {
    let pos = argv.iter().position(|a| a == "resume")?;
    let mut i = pos + 1;
    let mut after_double_dash = false;
    let mut saw_last = false;
    while i < argv.len() {
        let arg = argv[i].trim();
        if arg.is_empty() {
            i += 1;
            continue;
        }
        if !after_double_dash {
            if arg == "--" {
                after_double_dash = true;
                i += 1;
                continue;
            }
            if arg == "--last" {
                saw_last = true;
                i += 1;
                continue;
            }
            if CODEX_RESUME_VALUE_FLAGS.contains(&arg) {
                i += 2;
                continue;
            }
            if arg.starts_with('-') {
                i += 1;
                continue;
            }
        }
        // With `--last`, any trailing positional argument is `[PROMPT]`, not `[SESSION_ID]`.
        if saw_last {
            return None;
        }
        // Reject multi-word free-text prompts if ever passed without a UUID/name token.
        if arg.contains(char::is_whitespace) {
            return None;
        }
        return Some((i, arg.to_string()));
    }
    None
}

pub(crate) fn parse_codex_resume_id(argv: &[String]) -> Option<String> {
    parse_codex_resume_id_pos(argv).map(|(_, sid)| sid)
}

pub(crate) fn explicit_cli_session_id_from_argv(argv: &[String], agent_hint: Option<&str>) -> Option<String> {
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].as_str();
        for flag in ["--conversation", "--session-id", "--resume", "-r"] {
            if arg == flag {
                if let Some(val) = argv.get(i + 1).map(String::as_str).map(str::trim)
                    && !val.is_empty()
                    && !val.starts_with('-')
                    && (agent_hint != Some("agy") || is_valid_agy_cid(val))
                {
                    return Some(val.to_string());
                }
            } else if let Some(val) = arg.strip_prefix(&format!("{flag}=")).map(str::trim)
                && !val.is_empty()
                && !val.starts_with('-')
                && (agent_hint != Some("agy") || is_valid_agy_cid(val))
            {
                return Some(val.to_string());
            }
        }
        i += 1;
    }
    if agent_hint == Some("codex")
        && let Some(sid) = parse_codex_resume_id(argv)
    {
        return Some(sid);
    }
    None
}

pub(crate) fn terminal_known_session_id(t: &Terminal, hint: Option<&str>) -> Option<String> {
    // Live process state wins: after an in-process `/clear` the agy conversation lock is released
    // while the stale `--conversation <old-id>` startup flag stays in `fg.argv`, so probe first
    // and never fall back to argv while a live agy process holds no lock.
    if hint == Some("agy")
        && let Some(pid) = t.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok())
    {
        match probe_agy_proc(pid) {
            ProcAgyProbe::Locked(cid) => return Some(cid),
            ProcAgyProbe::IdleNoLock => return None,
            ProcAgyProbe::Unavailable => {}
        }
    }
    if let Some(saved) = &t.saved_cli
        && let Some(sid) = saved.session_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && (hint != Some("agy") || is_valid_agy_cid(sid))
    {
        return Some(sid.to_string());
    }
    if let Some(fg) = &t.foreground
        && let Some(sid) = explicit_cli_session_id_from_argv(&fg.argv, hint)
    {
        return Some(sid);
    }
    None
}

pub(super) fn resolve_pinned_session_id<F>(
    is_agy: bool,
    agy_probe: Option<ProcAgyProbe>,
    checkpoint_sid: Option<&str>,
    fallback_known_sid: F,
    acp_sids: &HashSet<String>,
) -> Option<String>
where
    F: FnOnce() -> Option<String>,
{
    // For live `agy` processes, `/proc/<pid>/fd` presence-lock probing is the authoritative
    // source of truth: after an in-process `/clear` or `/new`, a stale `cli_session_id` left in
    // `checkpoints/<addr>.json` must never override the newly locked conversation (nor resurrect
    // the old conversation while the process holds no lock).
    if is_agy && let Some(probe) = agy_probe {
        match probe {
            ProcAgyProbe::Locked(cid) => {
                return (!acp_sids.contains(&cid)).then_some(cid);
            }
            ProcAgyProbe::IdleNoLock => return None,
            ProcAgyProbe::Unavailable => {}
        }
    }
    if let Some(sid) = checkpoint_sid.map(str::trim).filter(|s| !s.is_empty() && (!is_agy || is_valid_agy_cid(s)))
        && !acp_sids.contains(sid)
    {
        return Some(sid.to_string());
    }
    fallback_known_sid().filter(|sid| !acp_sids.contains(sid))
}

/// Populates `pinned_session_id` and `excluded_session_ids` so ACP agents (e.g. side-chat /
/// handoff / fork agents running in the same cwd) and other terminals never hijack this PTY
/// terminal's discovered session JSONL.
pub fn populate_session_affinity(
    snap: &mut PtySnapshot,
    target_addr: &str,
    core: &crate::runtime::Core,
    st: &mut crate::runtime::State,
) {
    let mut acp_sids: HashSet<String> = HashSet::new();
    for a in st.reg.agents.values() {
        if let Some(sid) = a.acp_session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            acp_sids.insert(sid.to_string());
            snap.excluded_session_ids.insert(sid.to_string());
        }
    }
    let is_agy = snap.agent_hint.as_deref() == Some("agy");
    let target = st.pty_reg.terminals.values().find(|t| t.address == target_addr).cloned();
    let active_reset = target
        .as_ref()
        .and_then(|t| st.pty_session_resets.get(&t.id()))
        .filter(|r| r.fg_pid.is_none() || snap.fg_pid.is_none() || r.fg_pid == snap.fg_pid)
        .cloned();
    let mut blocked_pin_sids = acp_sids;
    if let Some(ref reset) = active_reset {
        for sid in &reset.excluded_sids {
            snap.excluded_session_ids.insert(sid.clone());
            blocked_pin_sids.insert(sid.clone());
        }
        snap.resumed = false;
        if reset.cleared_ms > 0 {
            snap.started_ms = snap.started_ms.max(reset.cleared_ms);
            snap.session_cleared_ms = Some(reset.cleared_ms);
        }
    }
    let agy_probe = if is_agy {
        target.as_ref().and_then(|t| t.foreground.as_ref()).and_then(|f| u32::try_from(f.pid).ok()).map(probe_agy_proc)
    } else {
        None
    };
    let mut other_live_sids: HashSet<String> = HashSet::new();
    for other in st.pty_reg.terminals.values() {
        if other.address == target_addr || !other.is_live() {
            continue;
        }
        let other_hint = detect_agent_hint(other);
        if let Some(sid) = terminal_known_session_id(other, other_hint.as_deref()) {
            other_live_sids.insert(sid);
        }
    }
    let own_tc = core.target_checkpoints(st, target_addr);
    let suppress_argv_fallback = active_reset.is_some();
    let known_sid = target.as_ref().and_then(|t| {
        if suppress_argv_fallback {
            t.saved_cli
                .as_ref()
                .and_then(|s| s.session_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty() && (!is_agy || is_valid_agy_cid(s)))
                .map(str::to_string)
        } else {
            terminal_known_session_id(t, snap.agent_hint.as_deref())
        }
    });
    let live_explicit_argv_sid = (!is_agy && !suppress_argv_fallback)
        .then(|| {
            target
                .as_ref()
                .and_then(|t| t.foreground.as_ref())
                .and_then(|fg| explicit_cli_session_id_from_argv(&fg.argv, snap.agent_hint.as_deref()))
        })
        .flatten();
    let own_ckpt_sid = own_tc.cli_session_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let ckpt_collides = own_ckpt_sid.is_some_and(|sid| other_live_sids.contains(sid))
        && known_sid.as_deref().is_some_and(|ks| !other_live_sids.contains(ks) && Some(ks) != own_ckpt_sid);
    // A checkpoint session pinned by a previous CLI process must never be pinned onto a fresh,
    // non-resumed process: without this, the old conversation keeps being served after restart.
    let stale_pid_mismatch =
        own_tc.cli_fg_pid.is_some() && snap.fg_pid.is_some() && own_tc.cli_fg_pid != snap.fg_pid && !snap.resumed;
    let ckpt_pid_stale = stale_pid_mismatch
        || (snap.fg_pid.is_some()
            && own_tc.cli_fg_pid != snap.fg_pid
            && live_explicit_argv_sid
                .as_deref()
                .is_some_and(|es| !blocked_pin_sids.contains(es) && Some(es) != own_ckpt_sid));
    let effective_ckpt_sid = if ckpt_collides || ckpt_pid_stale { None } else { own_ckpt_sid };
    snap.pinned_session_id = resolve_pinned_session_id(
        is_agy,
        agy_probe,
        effective_ckpt_sid,
        || {
            if ckpt_pid_stale {
                live_explicit_argv_sid.clone().or_else(|| known_sid.clone())
            } else {
                known_sid.clone()
            }
        },
        &blocked_pin_sids,
    );
    snap.pinned_transcript_path = effective_ckpt_sid
        .filter(|sid| snap.pinned_session_id.as_deref() == Some(*sid))
        .and(own_tc.cli_transcript_path.as_deref())
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    for (addr, tc) in &st.checkpoints {
        if addr == target_addr {
            continue;
        }
        if let Some(sid) =
            tc.cli_session_id.as_deref().map(str::trim).filter(|s| !s.is_empty() && (!is_agy || is_valid_agy_cid(s)))
            && snap.pinned_session_id.as_deref() != Some(sid)
        {
            snap.excluded_session_ids.insert(sid.to_string());
        }
    }
    for sid in other_live_sids {
        if snap.pinned_session_id.as_deref() != Some(sid.as_str()) {
            snap.excluded_session_ids.insert(sid);
        }
    }
    pin_heal::populate_screen_lines_if_pinned(snap, target.as_ref(), st);
}

pub fn extract_entries(snap: &PtySnapshot) -> Vec<Entry> {
    extract_transcript(snap).0
}

pub fn extract_transcript(snap: &PtySnapshot) -> (Vec<Entry>, Option<ReadSessionMeta>) {
    let (mut entries, meta) = home_dir()
        .map(|home| extract_transcript_with_home(snap, &home, None, None))
        .unwrap_or_else(|| (Vec::new(), None));
    merge_sent_prompts(&mut entries, &snap.sent_prompts);
    cap_entries(&mut entries);
    (entries, meta)
}

/// Parses an explicit on-disk CLI transcript file (`tc.cli_transcript_path`) reported by hooks.
pub fn extract_transcript_from_path(path: &Path, kind_hint: Option<&str>) -> (Vec<Entry>, Option<ReadSessionMeta>) {
    if !path.is_file() {
        return (Vec::new(), None);
    }
    let hint = kind_hint.unwrap_or("claude").trim().to_ascii_lowercase();
    let (mut entries, mut meta) = match hint.as_str() {
        "codex" => parse_codex_jsonl(path),
        "cursor" | "cursor-agent" => parse_cursor_jsonl(path),
        "grok" => parse_grok_jsonl(path),
        "agy" | "antigravity" => parse_agy_jsonl(path),
        "pi" | "omp" => parse_pi_jsonl(path),
        "qwen" | "gemini" if path.extension().and_then(|s| s.to_str()) != Some("jsonl") => parse_gemini_json(path),
        _ => parse_claude_jsonl(path),
    };
    cap_entries(&mut entries);
    if !entries.is_empty() || !meta.is_empty() {
        if meta.provider.is_none() {
            meta.provider = Some(hint);
        }
        (entries, Some(meta))
    } else {
        (Vec::new(), None)
    }
}

#[cfg(test)]
pub(super) fn extract_entries_with_home(
    snap: &PtySnapshot,
    home: &Path,
    claude_dir_override: Option<&Path>,
    codex_dir_override: Option<&Path>,
) -> Vec<Entry> {
    extract_transcript_with_home(snap, home, claude_dir_override, codex_dir_override).0
}

pub(super) fn extract_transcript_with_home(
    snap: &PtySnapshot,
    home: &Path,
    claude_dir_override: Option<&Path>,
    codex_dir_override: Option<&Path>,
) -> (Vec<Entry>, Option<ReadSessionMeta>) {
    let norm_cwd = normalize_cwd(&snap.cwd);
    if norm_cwd.is_empty() {
        return (Vec::new(), None);
    }
    let cleared = snap.session_cleared_ms.is_some();
    let allow_older_fallback = !cleared && (snap.resumed || snap.turn > 0);
    let fg_started_ms = snap.fg_pid.and_then(proc_started_ms);
    let effective_start = if let Some(cleared_ms) = snap.session_cleared_ms {
        cleared_ms
    } else if snap.resumed {
        0
    } else {
        fg_started_ms.map_or(snap.started_ms, |f| snap.started_ms.max(f))
    };
    let min_mtime = if cleared {
        effective_start.saturating_sub(CLEAR_SLACK_MS)
    } else if snap.resumed {
        0
    } else {
        effective_start.saturating_sub(MTIME_SLACK_MS)
    };
    let start_slack_ms = if cleared { CLEAR_SLACK_MS } else { START_SLACK_MS };
    let providers = ordered_providers(snap.agent_hint.as_deref());

    for provider in providers {
        let mut candidates = match provider {
            Provider::Claude => discover_claude(
                home,
                claude_dir_override,
                &norm_cwd,
                if snap.pinned_session_id.is_some() { 0 } else { min_mtime },
            ),
            Provider::Codex => discover_codex(
                home,
                codex_dir_override,
                &norm_cwd,
                if snap.pinned_session_id.is_some() { 0 } else { min_mtime },
            ),
            Provider::Cursor => {
                discover_cursor(home, &norm_cwd, if snap.pinned_session_id.is_some() { 0 } else { min_mtime })
            }
            Provider::Grok => {
                discover_grok(home, &norm_cwd, if snap.pinned_session_id.is_some() { 0 } else { min_mtime })
            }
            Provider::Qwen => discover_qwen(home, &norm_cwd, min_mtime),
            Provider::Pi => discover_pi(home, &norm_cwd, min_mtime),
            Provider::Qoder => {
                discover_qoder(home, false, &norm_cwd, if snap.pinned_session_id.is_some() { 0 } else { min_mtime })
            }
            Provider::QoderCn => {
                discover_qoder(home, true, &norm_cwd, if snap.pinned_session_id.is_some() { 0 } else { min_mtime })
            }
            Provider::Codebuddy => {
                discover_codebuddy(home, &norm_cwd, if snap.pinned_session_id.is_some() { 0 } else { min_mtime })
            }
            Provider::Agy => {
                if let Some(cid) = snap.pinned_session_id.as_deref().filter(|s| is_valid_agy_cid(s)) {
                    let logs = home.join(".gemini/antigravity-cli/brain").join(cid).join(".system_generated/logs");
                    match pick_agy_log_file(&logs) {
                        Some(path) => vec![Candidate {
                            mtime_ms: mtime_ms(&path),
                            first_ts_ms: agy_first_ts(&path),
                            path,
                            provider: Provider::Agy,
                        }],
                        None => Vec::new(),
                    }
                } else {
                    discover_agy(home, min_mtime, snap.fg_pid)
                }
            }
        };
        if !snap.excluded_session_ids.is_empty() {
            candidates.retain(|c| {
                candidate_session_id(c).as_deref().is_none_or(|sid| !snap.excluded_session_ids.contains(sid))
            });
        }
        let pinned_hit = snap.pinned_session_id.as_deref().and_then(|wanted| {
            candidates
                .iter()
                .position(|c| candidate_session_id(c).as_deref() == Some(wanted))
                .map(|idx| candidates.remove(idx))
        });
        let (picked, preparsed) = if snap.pinned_session_id.is_some() {
            match pinned_hit {
                Some(pinned) => {
                    let (chosen, parsed) = pin_heal::resolve_pinned_or_heal(snap, pinned, candidates);
                    (Some(chosen), parsed)
                }
                None => match pin_heal::resolve_missing_pinned(snap, provider, candidates) {
                    Some((chosen, parsed)) => (Some(chosen), parsed),
                    None => (None, None),
                },
            }
        } else {
            (
                pick_best_candidate(candidates, effective_start, fg_started_ms, allow_older_fallback, start_slack_ms),
                None,
            )
        };
        if let Some(best) = picked {
            let (mut entries, mut meta) = preparsed.unwrap_or_else(|| pin_heal::parse_candidate(&best));
            // A CLI that reuses the same session file across an in-process `/clear` (or a file
            // still pinned by the pre-clear checkpoint) would otherwise resurface pre-clear
            // entries: drop everything recorded before the clear and renumber cleanly.
            if let Some(cleared_ms) = snap.session_cleared_ms {
                filter_preclear_entries(&mut entries, cleared_ms);
                if entries.is_empty() {
                    meta.session_id = None;
                }
            }
            if !entries.is_empty() || !meta.is_empty() {
                let prov = best.provider.as_str();
                meta.provider = Some(prov.to_string());
                if meta.model.is_none() || meta.reasoning_effort.is_none() {
                    let (fb_model, fb_effort) = crate::im::bridge::discover_home_model_and_effort(prov, home);
                    if meta.model.is_none() {
                        meta.model = fb_model;
                    }
                    if meta.reasoning_effort.is_none() {
                        meta.reasoning_effort = fb_effort;
                    }
                }
                return (entries, Some(meta));
            }
        }
    }
    if let Some(hint) = snap.agent_hint.as_deref() {
        let (fb_model, fb_effort) = crate::im::bridge::discover_home_model_and_effort(hint, home);
        if fb_model.is_some() || fb_effort.is_some() || cleared {
            return (
                Vec::new(),
                Some(ReadSessionMeta {
                    provider: Some(hint.to_string()),
                    model: fb_model,
                    reasoning_effort: fb_effort,
                    ..Default::default()
                }),
            );
        }
    }
    (Vec::new(), None)
}

pub(super) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).filter(|s| !s.is_empty()).map(PathBuf::from)
}

/// Newest non-empty Cursor transcript under `home`, else the newest Grok session for `cwd`.
pub(crate) fn latest_cursor_or_grok(home: &Path, cwd: &str) -> Option<(String, PathBuf)> {
    fn pick(mut found: Vec<Candidate>, hint: Option<&str>) -> Option<(String, PathBuf)> {
        found.sort_by_key(|c| c.mtime_ms);
        while let Some(c) = found.pop() {
            let Some(sid) = session_id_from_transcript_path(&c.path, hint) else {
                continue;
            };
            if std::fs::metadata(&c.path).is_ok_and(|m| m.is_file() && m.len() > 0) {
                return Some((sid, c.path));
            }
        }
        None
    }
    pick(discover_cursor(home, cwd, 0), None).or_else(|| pick(discover_grok(home, cwd, 0), Some("grok")))
}

pub(super) fn ordered_providers(hint: Option<&str>) -> Vec<Provider> {
    match hint {
        Some("claude") => vec![Provider::Claude],
        Some("codex") => vec![Provider::Codex],
        Some("cursor") => vec![Provider::Cursor],
        Some("grok") => vec![Provider::Grok],
        Some("qwen") => vec![Provider::Qwen],
        Some("pi") => vec![Provider::Pi],
        Some("agy") => vec![Provider::Agy],
        Some("qoder") => vec![Provider::Qoder],
        Some("qodercn") => vec![Provider::QoderCn],
        Some("codebuddy") => vec![Provider::Codebuddy],
        _ => Vec::new(),
    }
}

pub(super) fn hint_from_label(raw: &str) -> Option<&'static str> {
    crate::providers::pty_transcript_label_hint(raw)
}

pub(crate) fn detect_agent_hint(t: &Terminal) -> Option<String> {
    if let Some(fg) = &t.foreground
        && let Some(h) = hint_from_words(std::iter::once(fg.name.as_str()).chain(fg.argv.iter().map(String::as_str)))
    {
        return Some(h.to_string());
    }
    if let Some(h) = hint_from_words(t.argv.iter().map(String::as_str)) {
        return Some(h.to_string());
    }
    if let Some(h) = t.status.as_ref().and_then(|s| hint_from_label(&s.app)) {
        return Some(h.to_string());
    }
    let title = t.title.trim();
    if !title.contains('/')
        && !title.contains('\\')
        && let Some(h) = hint_from_label(title)
    {
        return Some(h.to_string());
    }
    None
}

pub(super) fn hint_from_single_word(raw: &str) -> Option<&'static str> {
    crate::providers::pty_transcript_hint(raw)
}

pub(super) fn first_powershell_command_token(raw: &str) -> Option<&str> {
    let rest = raw.trim_start().strip_prefix('&')?.trim_start();
    if let Some(after) = rest.strip_prefix('\'') {
        let end = after.find('\'')?;
        Some(&after[..end])
    } else if let Some(after) = rest.strip_prefix('"') {
        let end = after.find('"')?;
        Some(&after[..end])
    } else {
        rest.split_whitespace().next()
    }
}

pub(crate) fn hint_from_words<'a>(words: impl Iterator<Item = &'a str>) -> Option<&'static str> {
    for raw in words {
        if raw.starts_with('-') {
            continue;
        }
        if let Some(h) = hint_from_single_word(raw) {
            return Some(h);
        }
        if let Some(ps_cmd) = first_powershell_command_token(raw)
            && let Some(h) = hint_from_single_word(ps_cmd)
        {
            return Some(h);
        }
    }
    None
}

/// Drops entries recorded before an in-process `/clear` (floor = `cleared_ms - CLEAR_SLACK_MS`)
/// from a transcript file the CLI kept writing across the clear (same session id / pinned file):
/// timestamp-less entries before the first post-clear timestamped entry are dropped too, and if
/// no timestamped entry survives the whole transcript predates the clear and is dropped. Surviving
/// turn numbers are renumbered from 1 so pre-clear messages can never resurface.
pub(super) fn filter_preclear_entries(entries: &mut Vec<Entry>, cleared_ms: u64) {
    let floor = cleared_ms.saturating_sub(CLEAR_SLACK_MS);
    entries.retain(|e| e.ts_ms() == 0 || e.ts_ms() >= floor);
    let has_post_clear_ts = entries.iter().any(|e| e.ts_ms() > 0);
    if !has_post_clear_ts {
        entries.clear();
        return;
    }
    let cut = entries.iter().position(|e| e.ts_ms() > 0).unwrap_or(0);
    entries.drain(..cut);
    renumber_entry_turns(entries);
}

/// Renumbers surviving entries' turns to consecutive numbers starting at 1, in first-appearance
/// order, so a filtered transcript presents a clean post-clear conversation.
fn renumber_entry_turns(entries: &mut [Entry]) {
    let mut map: HashMap<u64, u64> = HashMap::new();
    let mut next = 1u64;
    for entry in entries.iter_mut() {
        let turn = match entry {
            Entry::User { turn, .. }
            | Entry::Thought { turn, .. }
            | Entry::Assistant { turn, .. }
            | Entry::ToolCall { turn, .. }
            | Entry::Plan { turn, .. }
            | Entry::Permission { turn, .. }
            | Entry::Error { turn, .. }
            | Entry::Checkpoint { turn, .. }
            | Entry::Handoff { turn, .. } => turn,
            Entry::Stderr { .. } | Entry::Rewind { .. } => continue,
        };
        let renumbered = if let Some(&n) = map.get(turn) {
            n
        } else {
            let n = next;
            next += 1;
            map.insert(*turn, n);
            n
        };
        *turn = renumbered;
    }
}

pub(crate) fn merge_sent_prompts(entries: &mut Vec<Entry>, sent_prompts: &[(u64, u64, String)]) {
    if sent_prompts.is_empty() {
        return;
    }
    let last_disk_user_ts = entries
        .iter()
        .filter_map(|e| match e {
            Entry::User { ts_ms, .. } => Some(*ts_ms),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let max_disk_entry_ts = entries.iter().map(Entry::ts_ms).max().unwrap_or(0);
    let mut recent_user_texts: Vec<String> = entries
        .iter()
        .rev()
        .filter_map(|e| match e {
            Entry::User { text, .. } => Some(text.trim().to_string()),
            _ => None,
        })
        .take(8)
        .collect();
    for (turn, ts_ms, text) in sent_prompts {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Providers like `agy` serialize `created_at` in whole seconds (truncating 0..999ms) and
        // fold multiple queued stdin lines into one `Entry::User`; also skip prompts queued while
        // an earlier turn is still emitting newer disk entries (`max_disk_entry_ts > ts_ms + 999`).
        let after_last_user = last_disk_user_ts == 0 || *ts_ms > last_disk_user_ts.saturating_add(999);
        let superseded_by_active_turn = last_disk_user_ts > 0 && max_disk_entry_ts > ts_ms.saturating_add(999);
        let already_recorded =
            recent_user_texts.iter().any(|u| u == trimmed || (trimmed.chars().count() >= 2 && u.contains(trimmed)));
        if after_last_user && !superseded_by_active_turn && !already_recorded {
            entries.push(Entry::User {
                turn: (*turn).max(1),
                from: None,
                text: text.clone(),
                attachments: media::extract_inline_image_paths(trimmed),
                ts_ms: *ts_ms,
            });
            recent_user_texts.push(trimmed.to_string());
        }
    }
}

pub(super) fn cap_entries(entries: &mut Vec<Entry>) {
    if entries.len() > MAX_ENTRIES {
        let drop_n = entries.len() - MAX_ENTRIES;
        entries.drain(0..drop_n);
    }
    let mut total_bytes: usize = entries.iter().map(entry_approx_bytes).sum();
    let mut drop_n = 0usize;
    while drop_n < entries.len() && total_bytes > MAX_BYTES {
        total_bytes -= entry_approx_bytes(&entries[drop_n]);
        drop_n += 1;
    }
    if drop_n > 0 {
        entries.drain(0..drop_n);
    }
}

pub(super) fn entry_approx_bytes(e: &Entry) -> usize {
    e.approx_bytes()
}

pub(crate) fn user_home_dir() -> Option<PathBuf> {
    home_dir()
}

/// Resolves an on-disk transcript file directly from an explicit CLI session ID.
pub(crate) fn resolve_transcript_for_sid(kind: &str, cwd: &str, sid: &str) -> Option<PathBuf> {
    let sid = sid.trim();
    if sid.is_empty() {
        return None;
    }
    match kind {
        "claude" => find_claude_session_file(cwd, sid),
        "codebuddy" => find_codebuddy_session_file(cwd, sid),
        "codex" => find_codex_rollout_by_sid(cwd, sid),
        "agy" => find_agy_transcript_by_cid(sid),
        _ => None,
    }
}

pub(crate) fn discover_cli_transcript(
    kind: &str,
    cwd: &str,
    min_mtime_ms: u64,
    fg_pid: Option<u32>,
    allow_older_fallback: bool,
) -> Option<PathBuf> {
    discover_cli_transcript_excluding(kind, cwd, min_mtime_ms, fg_pid, allow_older_fallback, &HashSet::new())
}

pub(crate) fn discover_cli_transcript_excluding(
    kind: &str,
    cwd: &str,
    min_mtime_ms: u64,
    fg_pid: Option<u32>,
    allow_older_fallback: bool,
    excluded_session_ids: &HashSet<String>,
) -> Option<PathBuf> {
    let home = home_dir()?;
    let fg_started = (!allow_older_fallback).then(|| fg_pid.and_then(proc_started_ms)).flatten();
    let effective_start =
        if allow_older_fallback { 0 } else { fg_started.map_or(min_mtime_ms, |f| min_mtime_ms.max(f)) };
    let scan_min_mtime = if allow_older_fallback { 0 } else { effective_start.saturating_sub(MTIME_SLACK_MS) };
    let mut candidates = match kind {
        "claude" => discover_claude(&home, None, cwd, scan_min_mtime),
        "codebuddy" => discover_codebuddy(&home, cwd, scan_min_mtime),
        "codex" => discover_codex(&home, None, cwd, scan_min_mtime),
        "cursor" => discover_cursor(&home, cwd, scan_min_mtime),
        "grok" => discover_grok(&home, cwd, scan_min_mtime),
        "agy" => discover_agy(&home, scan_min_mtime, fg_pid),
        _ => return None,
    };
    if !excluded_session_ids.is_empty() {
        candidates.retain(|c| candidate_session_id(c).as_deref().is_none_or(|sid| !excluded_session_ids.contains(sid)));
    }
    if !allow_older_fallback && let Some(fg_ms) = fg_started {
        // A clean non-resumed CLI session can only own transcripts created once that foreground
        // CLI process started (2s slack for filesystem/clock jitter), never a previous session.
        let strict_floor = fg_ms.saturating_sub(2_000);
        candidates.retain(|c| c.first_ts_ms > 0 && c.first_ts_ms >= strict_floor);
    }
    pick_best_candidate(candidates, effective_start, fg_started, allow_older_fallback, START_SLACK_MS).map(|c| c.path)
}

pub(crate) fn parse_cli_transcript(kind: &str, path: &Path) -> Vec<Entry> {
    match kind {
        "claude" => parse_claude_jsonl(path).0,
        "codex" => parse_codex_jsonl(path).0,
        "cursor" => parse_cursor_jsonl(path).0,
        "grok" => parse_grok_jsonl(path).0,
        "agy" => parse_agy_jsonl(path).0,
        _ => Vec::new(),
    }
}

/// Parses RFC3339 / ISO-8601 timestamps or numeric epoch milliseconds into UTC ms.
pub(crate) fn parse_ts_ms(raw: &str) -> u64 {
    let s = raw.trim();
    if s.is_empty() {
        return 0;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse::<u64>().unwrap_or(0);
    }
    let bytes = s.as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b' ') {
        return 0;
    }
    let Some(year) = s[0..4].parse::<i64>().ok() else { return 0 };
    let Some(month) = s[5..7].parse::<u32>().ok() else { return 0 };
    let Some(day) = s[8..10].parse::<u32>().ok() else { return 0 };
    if bytes[13] != b':' || bytes[16] != b':' {
        return 0;
    }
    let Some(hour) = s[11..13].parse::<i64>().ok() else { return 0 };
    let Some(min) = s[14..16].parse::<i64>().ok() else { return 0 };
    let Some(sec) = s[17..19].parse::<i64>().ok() else { return 0 };

    let mut pos = 19;
    let mut ms: i64 = 0;
    if pos < bytes.len() && bytes[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        let frac = &s[frac_start..pos];
        if !frac.is_empty() {
            let mut digits = [b'0'; 3];
            for (i, b) in frac.bytes().take(3).enumerate() {
                digits[i] = b;
            }
            ms = std::str::from_utf8(&digits).ok().and_then(|d| d.parse::<i64>().ok()).unwrap_or(0);
        }
    }

    let mut tz_offset_secs: i64 = 0;
    if pos < bytes.len() {
        if bytes[pos] == b'Z' || bytes[pos] == b'z' {
            tz_offset_secs = 0;
        } else if (bytes[pos] == b'+' || bytes[pos] == b'-') && pos + 3 <= bytes.len() {
            let sign = if bytes[pos] == b'+' { 1i64 } else { -1i64 };
            let tz_rest = &s[pos + 1..];
            let (hh, mm) = if let Some((h, m)) = tz_rest.split_once(':') {
                (h.parse::<i64>().ok().unwrap_or(0), m.get(..2).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0))
            } else if tz_rest.len() >= 4 {
                (tz_rest[..2].parse::<i64>().ok().unwrap_or(0), tz_rest[2..4].parse::<i64>().ok().unwrap_or(0))
            } else if tz_rest.len() >= 2 {
                (tz_rest[..2].parse::<i64>().ok().unwrap_or(0), 0)
            } else {
                (0, 0)
            };
            tz_offset_secs = sign * (hh * 3600 + mm * 60);
        }
    }

    let Some(days) = days_from_civil(year, month, day) else {
        return 0;
    };
    let secs = days * 86_400 + hour * 3600 + min * 60 + sec - tz_offset_secs;
    if secs < 0 { 0 } else { (secs as u64) * 1000 + (ms as u64) }
}

pub(super) fn days_from_civil(y: i64, m: u32, d: u32) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let d = i64::from(d);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}
