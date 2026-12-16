//! CLI PTY per-turn transcript & usage boundaries: isolates JSONL flush detection, token
//! accounting, and parsed transcript entries strictly to the current send so fast follow-ups
//! (<2s auto-answer/patch reminder) never double-count the previous turn and timestamp-less history
//! entries on warm CLI workers never leak into `mutation_detected` or premature flush checks.

use super::types::PairTokenUsage;
use crate::runtime::Core;
use crate::transcript::Entry;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Snapshot of a CLI terminal's JSONL transcript and `agent-host` usage file captured right
/// BEFORE sending a prompt. Every post-turn reader scopes itself strictly to data appended
/// after this boundary.
#[derive(Clone, Debug, Default)]
pub(crate) struct CliTurnBoundary {
    pub jsonl_path: Option<PathBuf>,
    pub jsonl_byte_offset: u64,
    pub entry_count: usize,
    pub agent_host_usage_path: Option<PathBuf>,
    pub agent_host_turns_seen: usize,
    pub sent_ms: u64,
}

/// Captures the pre-send transcript and `agent-host` usage cursors for CLI terminal `sub_tid`.
pub(crate) async fn capture_cli_turn_boundary(core: &Core, sub_tid: u32, agent_name: &str) -> CliTurnBoundary {
    let sent_ms = crate::runtime::now_ms();
    let (snap_opt, pinned_path, pinned_kind) = {
        let mut st = core.lock();
        if let Some(t) = st.pty_reg.terminals.get(&sub_tid).cloned() {
            let mut s = crate::pty_transcript::snapshot_from_terminal(&t, None);
            crate::pty_transcript::populate_session_affinity(&mut s, &t.address, core, &mut st);
            let tc = core.target_checkpoints(&mut st, &t.address);
            if s.agent_hint.is_none() {
                s.agent_hint = tc.cli_kind.clone();
            }
            (Some(s), tc.cli_transcript_path, tc.cli_kind)
        } else {
            (None, None, None)
        }
    };
    let agent_fallback = agent_name.to_string();
    tokio::task::spawn_blocking(move || {
        let mut out = CliTurnBoundary { sent_ms, ..Default::default() };
        let resolved_jsonl =
            resolve_cli_jsonl_path(pinned_path.as_deref(), pinned_kind.as_deref(), snap_opt.as_ref(), &agent_fallback);
        if let Some(ref p) = resolved_jsonl
            && p.is_file()
        {
            out.jsonl_byte_offset = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            let hint = pinned_kind
                .as_deref()
                .or_else(|| snap_opt.as_ref().and_then(|s| s.agent_hint.as_deref()))
                .or(Some(agent_fallback.as_str()));
            let (entries, _) = crate::pty_transcript::extract_transcript_from_path(p, hint);
            out.entry_count = entries.len();
            out.jsonl_path = Some(p.clone());
        } else if let Some(ref snap) = snap_opt {
            let (entries, _) = crate::pty_transcript::extract_transcript(snap);
            out.entry_count = entries.len();
        }
        if let Some(ref snap) = snap_opt
            && let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
            && let Some(usage_path) =
                super::live_status::discover_agent_host_usage_file(&home, &snap.cwd, snap.started_ms, 0)
        {
            out.agent_host_turns_seen = super::live_status::count_agent_host_turns(&usage_path);
            out.agent_host_usage_path = Some(usage_path);
        }
        out
    })
    .await
    .unwrap_or(CliTurnBoundary { sent_ms, ..Default::default() })
}

pub(crate) fn resolve_cli_jsonl_path(
    pinned_path: Option<&str>,
    pinned_kind: Option<&str>,
    snap: Option<&crate::pty_transcript::PtySnapshot>,
    agent_fallback: &str,
) -> Option<PathBuf> {
    if let Some(p) = pinned_path.map(PathBuf::from)
        && p.is_file()
    {
        return Some(p);
    }
    let snap = snap?;
    let kind =
        pinned_kind.or(snap.agent_hint.as_deref()).or((!agent_fallback.trim().is_empty()).then_some(agent_fallback))?;
    let kind = kind.trim().to_ascii_lowercase();
    crate::pty_transcript::discover_cli_transcript(&kind, &snap.cwd, snap.started_ms, snap.fg_pid, snap.resumed)
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Restricts extracted CLI transcript entries strictly to records appended after `boundary`.
/// When the transcript file is the same one observed before sending, slices from `entry_count`
/// directly (immune to timestamp-less entries or sub-second follow-ups). When a brand-new file
/// was created by this send, keeps all entries if `boundary.jsonl_path.is_none()` or filters by
/// strict `ts_ms >= boundary.sent_ms` (dropping timestamp-less records from rotated files).
fn second_aligned_floor(sent_ms: u64) -> u64 {
    (sent_ms / 1_000) * 1_000
}

pub(crate) fn slice_cli_turn_entries(
    entries: Vec<Entry>,
    resolved_path: Option<&Path>,
    boundary: &CliTurnBoundary,
) -> Vec<Entry> {
    if let (Some(prev_p), Some(cur_p)) = (boundary.jsonl_path.as_deref(), resolved_path)
        && same_path(prev_p, cur_p)
        && entries.len() >= boundary.entry_count
    {
        return entries.into_iter().skip(boundary.entry_count).collect();
    }
    let floor = second_aligned_floor(boundary.sent_ms);
    if boundary.jsonl_path.is_none() {
        // Fresh transcript file created during this send: keep records at/after `floor` (whole
        // second alignment handles CLIs that emit `.000Z` timestamps) or timeless entries in this
        // brand-new file; if an unpinned snapshot already had entries before send, drop that prefix.
        let sliced = if boundary.entry_count > 0 && entries.len() >= boundary.entry_count {
            entries.into_iter().skip(boundary.entry_count).collect::<Vec<_>>()
        } else {
            entries
        };
        if floor == 0 {
            return sliced;
        }
        return sliced
            .into_iter()
            .filter(|e| {
                let ts = Entry::ts_ms(e);
                ts == 0 || ts >= floor
            })
            .collect();
    }
    // Different file than pre-send (e.g. rotation): require explicit timestamp >= floor so
    // stale timestamp-less records cannot bleed in.
    entries.into_iter().filter(|e| Entry::ts_ms(e) >= floor).collect()
}

/// CLI JSONL token telemetry starting from `boundary`: seeks directly to `jsonl_byte_offset`
/// when reading the same file observed before sending, so rapid follow-ups (<2s) never
/// double-count the previous turn and timestamp-less history lines are never included.
pub(crate) fn parse_cli_turn_token_usage_since(path: &Path, boundary: &CliTurnBoundary) -> PairTokenUsage {
    let same_file = boundary.jsonl_path.as_deref().is_some_and(|p| same_path(p, path));
    let start_offset = if same_file { Some(boundary.jsonl_byte_offset) } else { None };
    let allow_timeless = same_file || boundary.jsonl_path.is_none();
    parse_cli_turn_token_usage_impl(path, start_offset, second_aligned_floor(boundary.sent_ms), allow_timeless)
}

/// CLI JSONL token telemetry: Claude chunks deduped per `message.id`; Codex `token_count` summed.
#[cfg(test)]
pub(crate) fn parse_cli_turn_token_usage(path: &Path, created_floor_ms: u64) -> PairTokenUsage {
    parse_cli_turn_token_usage_impl(path, None, created_floor_ms, true)
}

fn parse_cli_turn_token_usage_impl(
    path: &Path,
    byte_offset: Option<u64>,
    created_floor_ms: u64,
    allow_timeless: bool,
) -> PairTokenUsage {
    let tok_triple = |u: &Value| {
        (
            u["input_tokens"].as_u64().unwrap_or(0),
            u["cache_read_input_tokens"].as_u64().unwrap_or(0) + u["cache_creation_input_tokens"].as_u64().unwrap_or(0),
            u["output_tokens"].as_u64().unwrap_or(0),
        )
    };
    let Ok(file) = std::fs::File::open(path) else {
        return PairTokenUsage::default();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut reader = std::io::BufReader::new(file);
    let using_offset = if let Some(off) = byte_offset
        && off <= len
    {
        if off == len {
            return PairTokenUsage::default();
        }
        reader.seek(SeekFrom::Start(off)).is_ok()
    } else {
        if len > 8 * 1024 * 1024 && reader.seek(SeekFrom::Start(len - 8 * 1024 * 1024)).is_ok() {
            let mut sink = String::new();
            let _ = reader.read_line(&mut sink);
        }
        false
    };
    let mut per_msg: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    let mut anon = (0u64, 0u64, 0u64);
    let mut codex_total: Option<u64> = None;
    let mut codex_sum = (0u64, 0u64, 0u64);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if !using_offset {
            let ts = match v.get("timestamp") {
                Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
                Some(Value::String(s)) => crate::pty_transcript::parse_ts_ms(s),
                _ => 0,
            };
            if ts == 0 {
                if !allow_timeless {
                    continue;
                }
            } else if ts < created_floor_ms {
                continue;
            }
        }
        match v.get("type").and_then(Value::as_str) {
            Some("assistant") | Some("function_call") | Some("message") => {
                let Some(msg) = v.get("message") else { continue };
                let (input, cache, output) = tok_triple(&msg["usage"]);
                if input == 0 && cache == 0 && output == 0 {
                    continue;
                }
                match msg.get("id").or_else(|| v.get("id")).and_then(Value::as_str) {
                    Some(id) => {
                        let e = per_msg.entry(id.to_string()).or_default();
                        e.0 = e.0.max(input);
                        e.1 = e.1.max(cache);
                        e.2 = e.2.max(output);
                    }
                    None => anon = (anon.0 + input, anon.1 + cache, anon.2 + output),
                }
            }
            Some("event_msg") if v["payload"]["type"] == "token_count" => {
                let total = v["payload"]["info"]["total_token_usage"]["total_tokens"]
                    .as_u64()
                    .or_else(|| v["payload"]["total_token_usage"]["total_tokens"].as_u64());
                if total.is_some() && total == codex_total {
                    continue;
                }
                codex_total = total;
                codex_sum.0 += v["payload"]["info"]["last_token_usage"]["input_tokens"].as_u64().unwrap_or(0);
                codex_sum.1 += v["payload"]["info"]["last_token_usage"]["cached_input_tokens"].as_u64().unwrap_or(0);
                codex_sum.2 += v["payload"]["info"]["last_token_usage"]["output_tokens"].as_u64().unwrap_or(0);
            }
            _ => {}
        }
    }
    let mut sum = anon;
    for e in per_msg.values() {
        sum.0 += e.0;
        sum.1 += e.1;
        sum.2 += e.2;
    }
    if sum == (0, 0, 0) {
        sum = codex_sum;
    }
    PairTokenUsage { input_tokens: sum.0, cached_read_tokens: sum.1, output_tokens: sum.2, ..Default::default() }
}

pub(crate) fn cli_supports_turn_end_marker(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "claude" | "claude-code" | "codex" | "codebuddy" | "codebuddy-code" | "cbc"
    )
}

/// Checks whether a turn-end marker has been appended to `path` AFTER `boundary`.
/// When `path` matches the pre-send file, seeks directly to `jsonl_byte_offset` so prior stop
/// markers (even timestamp-less or within the same second) can never satisfy the current wait.
pub(crate) fn cli_transcript_turn_flushed_since(path: &Path, kind: &str, boundary: &CliTurnBoundary) -> bool {
    let same_file = boundary.jsonl_path.as_deref().is_some_and(|p| same_path(p, path));
    let start_offset = if same_file { Some(boundary.jsonl_byte_offset) } else { None };
    let allow_timeless = same_file || boundary.jsonl_path.is_none();
    cli_transcript_turn_flushed_impl(path, kind, start_offset, second_aligned_floor(boundary.sent_ms), allow_timeless)
}

/// Checks whether a Claude (`stop_hook_summary`/`turn_duration`) or Codex (`task_complete`)
/// turn-end marker with `timestamp >= created_floor_ms` has been flushed to the JSONL tail.
#[cfg(test)]
pub(crate) fn cli_transcript_turn_flushed(path: &Path, kind: &str, created_floor_ms: u64) -> bool {
    cli_transcript_turn_flushed_impl(path, kind, None, created_floor_ms, true)
}

fn cli_transcript_turn_flushed_impl(
    path: &Path,
    kind: &str,
    byte_offset: Option<u64>,
    created_floor_ms: u64,
    allow_timeless: bool,
) -> bool {
    let is_claude = matches!(kind.trim().to_ascii_lowercase().as_str(), "claude" | "claude-code");
    let is_codebuddy = matches!(kind.trim().to_ascii_lowercase().as_str(), "codebuddy" | "codebuddy-code" | "cbc");
    let is_codex = kind.trim().eq_ignore_ascii_case("codex");
    if !is_claude && !is_codebuddy && !is_codex {
        return true;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut reader = std::io::BufReader::new(file);
    let using_offset = if let Some(off) = byte_offset
        && off <= len
    {
        if off == len {
            return false;
        }
        reader.seek(SeekFrom::Start(off)).is_ok()
    } else {
        if len > 32 * 1024 && reader.seek(SeekFrom::Start(len - 32 * 1024)).is_ok() {
            let mut sink = String::new();
            let _ = reader.read_line(&mut sink);
        }
        false
    };
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if !using_offset {
            let ts = match v.get("timestamp") {
                Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
                Some(Value::String(s)) => crate::pty_transcript::parse_ts_ms(s),
                _ => 0,
            };
            if ts == 0 {
                if !allow_timeless {
                    continue;
                }
            } else if ts < created_floor_ms {
                continue;
            }
        }
        if is_claude
            && v.get("type").and_then(Value::as_str) == Some("system")
            && matches!(v.get("subtype").and_then(Value::as_str), Some("stop_hook_summary" | "turn_duration"))
        {
            return true;
        }
        if is_codebuddy
            && v.get("type").and_then(Value::as_str) == Some("message")
            && v.get("role").and_then(Value::as_str) == Some("assistant")
            && v.get("status").and_then(Value::as_str) == Some("completed")
        {
            return true;
        }
        if is_codex
            && v.get("type").and_then(Value::as_str) == Some("event_msg")
            && v["payload"]["type"] == "task_complete"
        {
            return true;
        }
    }
    false
}

/// Polls briefly (up to 600ms) for a CLI turn-end marker to flush after `boundary`.
pub(crate) async fn wait_for_cli_transcript_flush(path: &Path, kind: &str, boundary: &CliTurnBoundary) {
    let deadline = Instant::now() + Duration::from_millis(600);
    loop {
        let p = path.to_path_buf();
        let k = kind.to_string();
        let b = boundary.clone();
        let flushed =
            tokio::task::spawn_blocking(move || cli_transcript_turn_flushed_since(&p, &k, &b)).await.unwrap_or(true);
        if flushed || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_turn_token_usage_claude_dedupe_and_codex_sum() {
        let dir = std::env::temp_dir().join(format!("h2-pair-tok-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.jsonl");
        let floor: u64 = 1_700_000_000_000;
        let claude = concat!(
            r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":100,"cache_read_input_tokens":10,"cache_creation_input_tokens":5,"output_tokens":40}}}"#,
            "\n",
            r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":120,"cache_read_input_tokens":20,"cache_creation_input_tokens":8,"output_tokens":90}}}"#,
            "\n",
            r#"{"type":"assistant","message":{"usage":{"input_tokens":7,"output_tokens":3}}}"#,
            "\n",
        );
        std::fs::write(&p, claude).unwrap();
        let u = parse_cli_turn_token_usage(&p, floor);
        assert_eq!((u.input_tokens, u.cached_read_tokens, u.output_tokens), (127, 28, 93));
        let past = r#"{"type":"assistant","timestamp":"1699999999999","message":{"id":"m9","usage":{"input_tokens":999,"output_tokens":999}}}"#;
        std::fs::write(&p, format!("{claude}{past}\n")).unwrap();
        assert_eq!(parse_cli_turn_token_usage(&p, floor).input_tokens, 127);

        let codex = concat!(
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":50,"cached_input_tokens":4,"output_tokens":11}},"total_token_usage":{"total_tokens":65}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":60,"cached_input_tokens":5,"output_tokens":12}},"total_token_usage":{"total_tokens":65}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":70,"cached_input_tokens":6,"output_tokens":13}},"total_token_usage":{"total_tokens":89}}}"#,
            "\n",
        );
        std::fs::write(&p, codex).unwrap();
        let u3 = parse_cli_turn_token_usage(&p, floor);
        assert_eq!((u3.input_tokens, u3.cached_read_tokens, u3.output_tokens), (120, 10, 24));

        let codex_nested = concat!(
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":50,"cached_input_tokens":4,"output_tokens":11},"total_token_usage":{"total_tokens":65}}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":50,"cached_input_tokens":4,"output_tokens":11},"total_token_usage":{"total_tokens":65}}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":70,"cached_input_tokens":6,"output_tokens":13},"total_token_usage":{"total_tokens":148}}}}"#,
            "\n",
        );
        std::fs::write(&p, codex_nested).unwrap();
        let u4 = parse_cli_turn_token_usage(&p, floor);
        assert_eq!((u4.input_tokens, u4.cached_read_tokens, u4.output_tokens), (120, 10, 24));

        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn cli_transcript_turn_flushed_detects_claude_and_codex_turn_end_markers() {
        let dir = std::env::temp_dir().join(format!("h2-pair-flush-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("claude.jsonl");
        let floor: u64 = 1_700_000_000_000;
        std::fs::write(
            &p,
            concat!(
                r#"{"type":"system","subtype":"turn_duration","timestamp":"1699999999000"}"#,
                "\n",
                r#"{"type":"assistant","timestamp":"1700000001000","message":{"content":[{"type":"thinking","thinking":"..."}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        assert!(!cli_transcript_turn_flushed(&p, "claude-code", floor));
        std::fs::write(
            &p,
            concat!(
                r#"{"type":"assistant","timestamp":"1700000002000","message":{"content":[{"type":"text","text":"done"}]}}"#,
                "\n",
                r#"{"type":"system","subtype":"stop_hook_summary","timestamp":"1700000002010"}"#,
                "\n",
            ),
        )
        .unwrap();
        assert!(cli_transcript_turn_flushed(&p, "claude", floor));

        let cp = dir.join("codex.jsonl");
        std::fs::write(&cp, r#"{"type":"response_item","timestamp":"1700000001000","payload":{"type":"message"}}"#)
            .unwrap();
        assert!(!cli_transcript_turn_flushed(&cp, "codex", floor));
        std::fs::write(&cp, r#"{"type":"event_msg","timestamp":"1700000002000","payload":{"type":"task_complete"}}"#)
            .unwrap();
        assert!(cli_transcript_turn_flushed(&cp, "codex", floor));

        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(&cp);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn cli_turn_boundary_isolates_timeless_and_subsecond_followups() {
        let dir = std::env::temp_dir().join(format!("h2-pair-bound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("warm.jsonl");

        // Turn 1 includes timestamp-less usage AND a timestamp-less stop marker AND a prior edit.
        let turn1 = concat!(
            r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":500,"output_tokens":50}}}"#,
            "\n",
            r#"{"type":"system","subtype":"stop_hook_summary"}"#,
            "\n",
        );
        std::fs::write(&p, turn1).unwrap();
        let boundary = CliTurnBoundary {
            jsonl_path: Some(p.clone()),
            jsonl_byte_offset: turn1.len() as u64,
            entry_count: 2,
            agent_host_usage_path: None,
            agent_host_turns_seen: 0,
            sent_ms: 1_700_000_000_000,
        };

        // Before Turn 2 writes anything: prior timeless stop marker must NOT satisfy flush,
        // and prior timeless tokens must NOT be counted.
        assert!(!cli_transcript_turn_flushed_since(&p, "claude", &boundary));
        let u0 = parse_cli_turn_token_usage_since(&p, &boundary);
        assert_eq!((u0.input_tokens, u0.output_tokens), (0, 0));

        // Turn 2 appends immediately (same millisecond / timeless) with its own tokens + marker.
        let turn2 = concat!(
            r#"{"type":"assistant","message":{"id":"m2","usage":{"input_tokens":200,"output_tokens":20}}}"#,
            "\n",
            r#"{"type":"system","subtype":"stop_hook_summary"}"#,
            "\n",
        );
        std::fs::write(&p, format!("{turn1}{turn2}")).unwrap();
        assert!(cli_transcript_turn_flushed_since(&p, "claude", &boundary));
        let u2 = parse_cli_turn_token_usage_since(&p, &boundary);
        assert_eq!((u2.input_tokens, u2.output_tokens), (200, 20));

        // Prior timestamp-less edit entry is excluded by `slice_cli_turn_entries`.
        let entries = vec![
            Entry::ToolCall {
                turn: 1,
                id: "t1".into(),
                title: "Edit foo.rs".into(),
                tool_kind: Some("edit".into()),
                status: "completed".into(),
                detail: None,
                attachments: Vec::new(),
                ts_ms: 0,
            },
            Entry::Assistant { turn: 1, text: "old".into(), attachments: Vec::new(), ts_ms: 0 },
            Entry::Assistant { turn: 2, text: "new".into(), attachments: Vec::new(), ts_ms: 0 },
        ];
        let sliced = slice_cli_turn_entries(entries, Some(&p), &boundary);
        assert_eq!(sliced.len(), 1);
        assert!(matches!(&sliced[0], Entry::Assistant { text, .. } if text == "new"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codebuddy_telemetry_parses_epoch_ms_usage_and_completed_message() {
        let dir = std::env::temp_dir().join(format!("h2-cb-tel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("cb.jsonl");
        let body = concat!(
            r#"{"id":"fc1","timestamp":1797395508200,"type":"function_call","callId":"c1","name":"Bash","message":{"usage":{"input_tokens":150,"output_tokens":40}}}"#,
            "\n",
            r#"{"id":"a1","timestamp":1797395508900,"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"ok"}]}"#,
            "\n",
        );
        std::fs::write(&p, body).unwrap();
        assert!(cli_transcript_turn_flushed(&p, "codebuddy", 1797395508000));
        let u = parse_cli_turn_token_usage(&p, 1797395508000);
        assert_eq!((u.input_tokens, u.output_tokens), (150, 40));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
