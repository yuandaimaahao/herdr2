#[allow(unused_imports)]
use super::*;

/// Forks a Claude Code `.jsonl` session up to turn `to_turn` into `<fork_uuid>.jsonl`, returning
/// `(forked_path, restored_prompt)` without touching the original file.
pub fn fork_claude_jsonl(src: &Path, to_turn: u64, fork_uuid: &str) -> Result<(PathBuf, Option<String>), String> {
    let raw = std::fs::read_to_string(src).map_err(|e| format!("failed reading {}: {e}", src.display()))?;
    let mut kept_lines = Vec::new();
    let mut kept_uuids = std::collections::HashSet::new();
    let mut current_turn = 0u64;
    let mut restored_prompt: Option<String> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(mut val) = serde_json::from_str::<Value>(trimmed) else {
            kept_lines.push(trimmed.to_string());
            continue;
        };

        let is_side = val.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || val.get("isMeta").and_then(Value::as_bool) == Some(true);

        if !is_side && let Some(user_prompt) = extract_claude_user_turn_prompt(&val) {
            let next_turn = current_turn + 1;
            if next_turn == to_turn + 1 && restored_prompt.is_none() {
                restored_prompt = Some(user_prompt);
            }
            if next_turn > to_turn {
                break;
            }
            current_turn = next_turn;
        }

        if let Some(uuid) = val.get("uuid").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            kept_uuids.insert(uuid.to_string());
        }
        if let Some(obj) = val.as_object_mut()
            && obj.contains_key("sessionId")
        {
            obj.insert("sessionId".into(), Value::String(fork_uuid.to_string()));
        }
        kept_lines.push(serde_json::to_string(&val).unwrap_or_else(|_| trimmed.to_string()));
    }

    // Trim trailing queue-operation / preamble events belonging to a discarded turn
    // (e.g. a `file-history-snapshot` whose `messageId` references the truncated user turn).
    while kept_lines.last().is_some_and(|line| {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("queue-operation") => true,
            Some("file-history-snapshot") => {
                v.get("messageId").and_then(Value::as_str).is_some_and(|mid| !kept_uuids.contains(mid))
            }
            _ => false,
        }
    }) {
        kept_lines.pop();
    }

    let parent = src.parent().ok_or_else(|| format!("{} has no parent directory", src.display()))?;
    let dest = parent.join(format!("{fork_uuid}.jsonl"));
    let mut out = kept_lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    crate::paths::write_atomic(&dest, out.as_bytes()).map_err(|e| format!("failed writing {}: {e}", dest.display()))?;
    Ok((dest, restored_prompt))
}

pub(super) fn extract_claude_user_turn_prompt(v: &Value) -> Option<String> {
    if v.get("type").and_then(Value::as_str) != Some("user") {
        return None;
    }
    let content = v.pointer("/message/content")?;
    match content {
        Value::String(s) => {
            if is_claude_user_noise(s) {
                return None;
            }
            let clean = clean_claude_text(s);
            (!clean.is_empty()).then_some(clean)
        }
        Value::Array(blocks) => {
            if blocks.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")) {
                return None;
            }
            let mut parts = Vec::new();
            for block in blocks {
                if block.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(raw) = block.get("text").and_then(Value::as_str)
                    && !is_claude_user_noise(raw)
                {
                    let clean = clean_claude_text(raw);
                    if !clean.is_empty() {
                        parts.push(clean);
                    }
                }
            }
            (!parts.is_empty()).then(|| parts.join("\n\n"))
        }
        _ => None,
    }
}

/// Forks a CodeBuddy `.jsonl` session up to turn `to_turn` into `<fork_uuid>.jsonl`, returning
/// `(forked_path, restored_prompt)` without touching the original file.
pub fn fork_codebuddy_jsonl(src: &Path, to_turn: u64, fork_uuid: &str) -> Result<(PathBuf, Option<String>), String> {
    let raw = std::fs::read_to_string(src).map_err(|e| format!("failed reading {}: {e}", src.display()))?;
    let mut kept_lines = Vec::new();
    let mut kept_ids = std::collections::HashSet::new();
    let mut current_turn = 0u64;
    let mut restored_prompt: Option<String> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(mut val) = serde_json::from_str::<Value>(trimmed) else {
            kept_lines.push(trimmed.to_string());
            continue;
        };

        if let Some(user_prompt) = extract_codebuddy_user_turn_prompt(&val) {
            let next_turn = current_turn + 1;
            if next_turn == to_turn + 1 && restored_prompt.is_none() {
                restored_prompt = Some(user_prompt);
            }
            if next_turn > to_turn {
                break;
            }
            current_turn = next_turn;
        }

        if let Some(id) = val.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            kept_ids.insert(id.to_string());
        }
        if let Some(obj) = val.as_object_mut()
            && obj.contains_key("sessionId")
        {
            obj.insert("sessionId".into(), Value::String(fork_uuid.to_string()));
        }
        kept_lines.push(serde_json::to_string(&val).unwrap_or_else(|_| trimmed.to_string()));
    }

    // Trim trailing metadata / snapshot events belonging to a discarded turn.
    while kept_lines.last().is_some_and(|line| {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("queue-operation" | "session-meta") => true,
            Some("file-history-snapshot") => {
                v.get("messageId").and_then(Value::as_str).is_some_and(|mid| !kept_ids.contains(mid))
            }
            _ => false,
        }
    }) {
        kept_lines.pop();
    }

    let parent = src.parent().ok_or_else(|| format!("{} has no parent directory", src.display()))?;
    let dest = parent.join(format!("{fork_uuid}.jsonl"));
    let mut out = kept_lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    crate::paths::write_atomic(&dest, out.as_bytes()).map_err(|e| format!("failed writing {}: {e}", dest.display()))?;
    Ok((dest, restored_prompt))
}

fn extract_codebuddy_user_turn_prompt(v: &Value) -> Option<String> {
    if v.get("type").and_then(Value::as_str) != Some("message") || v.get("role").and_then(Value::as_str) != Some("user")
    {
        return None;
    }
    let content = v.get("content")?;
    match content {
        Value::String(s) => {
            if is_claude_user_noise(s) {
                return None;
            }
            let clean = clean_claude_text(s);
            (!clean.is_empty()).then_some(clean)
        }
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for block in blocks {
                let btype = block.get("type").and_then(Value::as_str);
                if matches!(btype, Some("input_text" | "text"))
                    && let Some(raw) = block.get("text").and_then(Value::as_str)
                    && !is_claude_user_noise(raw)
                {
                    let clean = clean_claude_text(raw);
                    if !clean.is_empty() {
                        parts.push(clean);
                    }
                }
            }
            (!parts.is_empty()).then(|| parts.join("\n\n"))
        }
        _ => None,
    }
}

/// Forks a Codex CLI `rollout-*.jsonl` up to `to_turn` user turns with a fresh `session_meta.payload.id`,
/// returning `(forked_path, restored_prompt)` without mutating `src`.
pub fn fork_codex_jsonl(src: &Path, to_turn: u64, fork_uuid: &str) -> Result<(PathBuf, Option<String>), String> {
    let raw = std::fs::read_to_string(src).map_err(|e| format!("failed reading {}: {e}", src.display()))?;
    let mut parsed_lines: Vec<(String, Option<Value>)> = Vec::new();
    let mut has_event_user_msg = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val = serde_json::from_str::<Value>(trimmed).ok();
        if let Some(ref v) = val
            && v.get("type").and_then(Value::as_str) == Some("event_msg")
            && v.pointer("/payload/type").and_then(Value::as_str) == Some("user_message")
        {
            has_event_user_msg = true;
        }
        parsed_lines.push((trimmed.to_string(), val));
    }

    let mut cut_idx = parsed_lines.len();
    let mut current_turn = 0u64;
    let mut restored_prompt: Option<String> = None;

    for (idx, (_, opt_v)) in parsed_lines.iter().enumerate() {
        let Some(v) = opt_v else { continue };
        let user_prompt = if has_event_user_msg {
            if v.get("type").and_then(Value::as_str) == Some("event_msg")
                && v.pointer("/payload/type").and_then(Value::as_str) == Some("user_message")
            {
                v.pointer("/payload/message")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            } else {
                None
            }
        } else {
            extract_codex_response_user_prompt(v)
        };

        if let Some(prompt_text) = user_prompt {
            let next_turn = current_turn + 1;
            if next_turn == to_turn + 1 && restored_prompt.is_none() {
                restored_prompt = Some(prompt_text);
            }
            if next_turn > to_turn {
                // Step backward past preceding per-turn wrapper lines belonging to the dropped turn.
                let mut back = idx;
                while back > 0 {
                    let Some((_, Some(prev))) = parsed_lines.get(back - 1) else { break };
                    if is_codex_turn_preamble(prev) {
                        back -= 1;
                    } else {
                        break;
                    }
                }
                cut_idx = back;
                break;
            }
            current_turn = next_turn;
        }
    }

    let mut out_lines = Vec::new();
    let mut meta_ts: Option<String> = None;
    for (raw_line, opt_v) in parsed_lines.into_iter().take(cut_idx) {
        if let Some(mut v) = opt_v {
            if v.get("type").and_then(Value::as_str) == Some("session_meta") {
                if meta_ts.is_none() {
                    meta_ts = v
                        .pointer("/payload/timestamp")
                        .or_else(|| v.get("timestamp"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                if let Some(payload) = v.get_mut("payload").and_then(Value::as_object_mut) {
                    payload.insert("id".into(), Value::String(fork_uuid.to_string()));
                    if payload.contains_key("session_id") {
                        payload.insert("session_id".into(), Value::String(fork_uuid.to_string()));
                    }
                }
            }
            out_lines.push(serde_json::to_string(&v).unwrap_or(raw_line));
        } else {
            out_lines.push(raw_line);
        }
    }

    let parent = src.parent().ok_or_else(|| format!("{} has no parent directory", src.display()))?;
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let prefix = codex_rollout_prefix(stem, meta_ts.as_deref());
    let dest = parent.join(format!("{prefix}-{fork_uuid}.jsonl"));
    let mut out = out_lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    crate::paths::write_atomic(&dest, out.as_bytes()).map_err(|e| format!("failed writing {}: {e}", dest.display()))?;
    Ok((dest, restored_prompt))
}

/// Returns a canonical `rollout-YYYY-MM-DDTHH-MM-SS` prefix required by Codex CLI's paginated
/// rollout reader, preserving `src`'s timestamp prefix when present and falling back to
/// `session_meta`'s timestamp or the current UTC clock.
pub(super) fn codex_rollout_prefix(stem: &str, meta_ts: Option<&str>) -> String {
    const PREFIX_LEN: usize = "rollout-YYYY-MM-DDTHH-MM-SS".len();
    if let Some(rest) = stem.strip_prefix("rollout-")
        && rest.len() >= 19
        && (stem.len() == PREFIX_LEN || stem.as_bytes()[PREFIX_LEN] == b'-')
        && is_codex_rollout_ts(&rest[..19], b'-')
    {
        return stem[..PREFIX_LEN].to_string();
    }
    if let Some(ts) = meta_ts
        && ts.len() >= 19
    {
        let head = &ts[..19];
        if is_codex_rollout_ts(head, b':') {
            return format!("rollout-{}", head.replace(':', "-"));
        }
        if is_codex_rollout_ts(head, b'-') {
            return format!("rollout-{head}");
        }
    }
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = crate::cron::schedule::civil_from_days(days);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    format!("rollout-{year:04}-{month:02}-{day:02}T{hour:02}-{minute:02}-{second:02}")
}

fn is_codex_rollout_ts(s: &str, time_sep: u8) -> bool {
    let b = s.as_bytes();
    b.len() == 19
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'T'
        && b[11..13].iter().all(u8::is_ascii_digit)
        && b[13] == time_sep
        && b[14..16].iter().all(u8::is_ascii_digit)
        && b[16] == time_sep
        && b[17..19].iter().all(u8::is_ascii_digit)
}

pub(super) fn extract_codex_response_user_prompt(v: &Value) -> Option<String> {
    if v.get("type").and_then(Value::as_str) != Some("response_item") {
        return None;
    }
    let payload = v.get("payload")?;
    if payload.get("type").and_then(Value::as_str) != Some("message")
        || payload.get("role").and_then(Value::as_str) != Some("user")
    {
        return None;
    }
    let arr = payload.get("content").and_then(Value::as_array)?;
    let mut parts = Vec::new();
    for b in arr {
        if b.get("type").and_then(Value::as_str) == Some("input_text")
            && let Some(t) = b.get("text").and_then(Value::as_str).map(str::trim)
            && !t.is_empty()
            && !t.starts_with("<environment_context>")
            && !t.starts_with("# AGENTS.md instructions")
            && !t.starts_with("<user_instructions>")
        {
            parts.push(t.to_string());
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

pub(super) fn is_codex_turn_preamble(v: &Value) -> bool {
    match v.get("type").and_then(Value::as_str) {
        Some("turn_context") => true,
        Some("event_msg") => matches!(v.pointer("/payload/type").and_then(Value::as_str), Some("task_started")),
        Some("response_item") => extract_codex_response_user_prompt(v).is_some(),
        _ => false,
    }
}

/// Builds a bounded portable handoff + extracts the `(to_turn + 1)` prompt from an Antigravity `agy` log.
pub fn prepare_agy_rollback(src: &Path, to_turn: u64) -> (Option<String>, Option<String>) {
    let entries = parse_cli_transcript("agy", src);
    let restored_prompt = entries.iter().find_map(|e| match e {
        Entry::User { turn, text, .. } if *turn == to_turn + 1 => {
            let clean = strip_h2_envelope(text);
            (!clean.is_empty()).then_some(clean)
        }
        _ => None,
    });
    let handoff = build_portable_handoff(&entries, to_turn, 24 * 1024);
    (handoff, restored_prompt)
}

pub(super) struct RespawnGuard {
    pub(super) core: Arc<Core>,
    pub(super) id: u32,
    pub(super) armed: bool,
}

impl Drop for RespawnGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut st = self.core.lock();
            self.core.remove_guard(&mut st, self.id);
        }
    }
}

pub(super) trait RespawnExt {
    fn remove_guard(&self, st: &mut crate::runtime::State, id: u32);
}

impl RespawnExt for Core {
    fn remove_guard(&self, st: &mut crate::runtime::State, id: u32) {
        st.pty_respawning.remove(&id);
        if let Some(t) = st.pty_reg.terminals.get_mut(&id)
            && t.reason.as_deref() == Some("rollback")
            && t.pid.is_some()
        {
            t.reason = None;
        }
    }
}

/// Rolls back a PTY terminal (`t*`): forks/rehydrates CLI memory, kills old PTY process via `holder`,
/// optionally restores workspace files, resets VT screens/viewers, and respawns cleanly in the same pane.
pub async fn rollback_pty_terminal(
    core: &Arc<Core>,
    id: u32,
    to_turn: u64,
    restore_files: bool,
    confirm: bool,
) -> Result<crate::checkpoint::CheckpointRollbackResult, crate::rpc::RpcError> {
    use crate::holder_proto as proto;
    use crate::platform::signal;
    use crate::rpc::RpcError;

    let (
        addr,
        orig_cwd,
        orig_argv,
        fg_argv,
        restart_env,
        cols,
        rows,
        identity,
        fg_pid,
        started_ms,
        cli_kind,
        sid,
        tpath,
        target_ref,
        transcript_turn,
        ref_owner,
    ) = {
        let mut st = core.lock();
        let Some(t) = st.pty_reg.terminals.get(&id).cloned() else {
            return Err(RpcError::new(
                "not_found",
                format!("terminal id {id} not found"),
                "run `h2 ps` to inspect live terminals",
            ));
        };
        if !t.is_live() {
            return Err(RpcError::new(
                "unavailable",
                format!("{} has finished; only live terminals can roll back", t.address),
                "",
            ));
        }
        if st.pty_respawning.contains(&id) {
            return Err(RpcError::new(
                "busy",
                format!("{} is already respawning from a rollback", t.address),
                "wait a moment and retry",
            ));
        }
        if t.status.as_ref().is_some_and(|s| s.state == "working") {
            return Err(RpcError::new(
                "busy",
                format!("{} is currently working; stop or interrupt it first", t.address),
                format!("interrupt {} first", t.address),
            ));
        }
        if t.holder.is_none() || st.link(id).is_none() {
            return Err(RpcError::new("unavailable", format!("{} has no active holder connection", t.address), ""));
        }
        let tc = core.target_checkpoints(&mut st, &t.address);
        let max_ckpt_turn = tc.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0);
        if to_turn > t.turn.max(max_ckpt_turn) {
            return Err(RpcError::invalid_params(format!(
                "cannot roll back {} to turn {to_turn} beyond turn {}",
                t.address,
                t.turn.max(max_ckpt_turn)
            )));
        }
        let target_ref = tc.checkpoints.iter().find(|c| c.turn == to_turn).map(|c| c.ref_name.clone());
        let transcript_turn = resolve_rollback_transcript_turn(&tc.checkpoints, to_turn);
        let ref_owner = tc.ref_namespace.clone().unwrap_or_else(|| t.address.clone());
        let cwd = t
            .foreground
            .as_ref()
            .map(|f| f.cwd.as_str())
            .filter(|s| !s.is_empty())
            .or(t.last_cwd.as_deref())
            .unwrap_or(&t.cwd)
            .to_string();
        let cli_kind = detect_terminal_cli_kind(&t, tc.cli_kind.as_deref());
        let sid = tc.cli_session_id;
        let tpath = tc.cli_transcript_path;
        let fg_argv = t.foreground.as_ref().map(|f| f.argv.clone());
        let fg_pid = t.foreground.as_ref().map(|f| f.pid as u32);
        (
            t.address,
            cwd,
            t.argv,
            fg_argv,
            t.restart_env,
            t.cols,
            t.rows,
            t.identity,
            fg_pid,
            t.program_started_ms.unwrap_or(0),
            cli_kind,
            sid,
            tpath,
            target_ref,
            transcript_turn,
            ref_owner,
        )
    };

    let repo = crate::checkpoint::probe_repo(Path::new(&orig_cwd));
    if restore_files {
        let Some(ref r) = repo else {
            return Err(RpcError::invalid_params(format!(
                "workspace `{orig_cwd}` is not a Git repository; pass --no-files"
            )));
        };
        if target_ref.is_none() {
            return Err(RpcError::invalid_params(format!("no checkpoint found for {addr} at turn {to_turn}")));
        }
        let live_snapshot = {
            let st = core.lock();
            crate::checkpoint_safety::snapshot_live_targets(&st)
        };
        crate::checkpoint_safety::enforce_restore_safety(&addr, r, &live_snapshot, confirm)?;
    }

    // Locate CLI transcript and prepare forked session / handoff BEFORE killing the live pane process.
    let transcript_src: Option<PathBuf> =
        tpath.as_deref().map(PathBuf::from).filter(|p| p.is_file()).or_else(|| match cli_kind {
            PtyCliKind::Claude => sid
                .as_deref()
                .and_then(|s| find_claude_session_file(&orig_cwd, s))
                .or_else(|| discover_cli_transcript("claude", &orig_cwd, started_ms, fg_pid, true)),
            PtyCliKind::Codebuddy => sid
                .as_deref()
                .and_then(|s| find_codebuddy_session_file(&orig_cwd, s))
                .or_else(|| discover_cli_transcript("codebuddy", &orig_cwd, started_ms, fg_pid, true)),
            PtyCliKind::Codex => sid
                .as_deref()
                .and_then(|s| find_codex_rollout_by_sid(&orig_cwd, s))
                .or_else(|| discover_cli_transcript("codex", &orig_cwd, started_ms, fg_pid, true)),
            PtyCliKind::Agy => sid
                .as_deref()
                .and_then(find_agy_transcript_by_cid)
                .or_else(|| discover_cli_transcript("agy", &orig_cwd, started_ms, fg_pid, true)),
            PtyCliKind::Generic | PtyCliKind::Zcode | PtyCliKind::Dsh => None,
        });

    let mut new_sid: Option<String> = None;
    let mut new_tpath: Option<String> = None;
    let mut new_handoff: Option<String> = None;
    let mut restored_prompt: Option<String> = None;
    let mut rewound_session = false;

    if to_turn == 0 {
        if matches!(cli_kind, PtyCliKind::Claude | PtyCliKind::Codebuddy) {
            new_sid = Some(random_uuid_v4());
        }
        // Still extract turn 1's user prompt if transcript exists so UI can pre-fill composer.
        if let Some(ref src) = transcript_src {
            match cli_kind {
                PtyCliKind::Claude => {
                    if let Ok((tmp_dest, prompt)) = fork_claude_jsonl(src, 0, &random_uuid_v4()) {
                        let _ = std::fs::remove_file(&tmp_dest);
                        restored_prompt = prompt;
                    }
                }
                PtyCliKind::Codebuddy => {
                    if let Ok((tmp_dest, prompt)) = fork_codebuddy_jsonl(src, 0, &random_uuid_v4()) {
                        let _ = std::fs::remove_file(&tmp_dest);
                        restored_prompt = prompt;
                    }
                }
                PtyCliKind::Codex => {
                    if let Ok((tmp_dest, prompt)) = fork_codex_jsonl(src, 0, &random_uuid_v4()) {
                        let _ = std::fs::remove_file(&tmp_dest);
                        restored_prompt = prompt;
                    }
                }
                PtyCliKind::Agy => {
                    let (_, prompt) = prepare_agy_rollback(src, 0);
                    restored_prompt = prompt;
                }
                PtyCliKind::Generic | PtyCliKind::Zcode | PtyCliKind::Dsh => {}
            }
        }
        rewound_session = cli_kind != PtyCliKind::Generic;
    } else if cli_kind == PtyCliKind::Zcode {
        // ZCode's conversation is its own to keep: there is nothing to cut at a turn. The
        // session is resumed as it was and told about the rollback with its next prompt.
        if let Some(s) = sid.as_deref().filter(|s| s.starts_with("sess_")) {
            new_sid = Some(s.to_string());
            new_handoff = Some(crate::zcode::rollback_note(to_turn));
            rewound_session = true;
        }
    } else if let Some(ref src) = transcript_src {
        match cli_kind {
            PtyCliKind::Claude => {
                let fork_uuid = random_uuid_v4();
                let (dest, prompt) = fork_claude_jsonl(src, transcript_turn, &fork_uuid).map_err(RpcError::internal)?;
                restored_prompt = prompt;
                if std::fs::metadata(&dest).is_ok_and(|m| m.len() > 0) {
                    new_sid = Some(fork_uuid);
                    new_tpath = Some(dest.to_string_lossy().to_string());
                    rewound_session = true;
                } else {
                    let _ = std::fs::remove_file(&dest);
                }
            }
            PtyCliKind::Codebuddy => {
                let fork_uuid = random_uuid_v4();
                let (dest, prompt) =
                    fork_codebuddy_jsonl(src, transcript_turn, &fork_uuid).map_err(RpcError::internal)?;
                restored_prompt = prompt;
                if std::fs::metadata(&dest).is_ok_and(|m| m.len() > 0) {
                    new_sid = Some(fork_uuid);
                    new_tpath = Some(dest.to_string_lossy().to_string());
                    rewound_session = true;
                } else {
                    let _ = std::fs::remove_file(&dest);
                }
            }
            PtyCliKind::Codex => {
                let fork_uuid = random_uuid_v4();
                let (dest, prompt) = fork_codex_jsonl(src, transcript_turn, &fork_uuid).map_err(RpcError::internal)?;
                restored_prompt = prompt;
                if std::fs::metadata(&dest).is_ok_and(|m| m.len() > 0) {
                    new_sid = Some(fork_uuid);
                    new_tpath = Some(dest.to_string_lossy().to_string());
                    rewound_session = true;
                } else {
                    let _ = std::fs::remove_file(&dest);
                }
            }
            PtyCliKind::Agy => {
                let (handoff, prompt) = prepare_agy_rollback(src, transcript_turn);
                new_handoff = handoff;
                restored_prompt = prompt;
                rewound_session = true;
            }
            PtyCliKind::Generic | PtyCliKind::Zcode | PtyCliKind::Dsh => {}
        }
    }

    let h2_exe = h2_exe_string();
    let new_argv = build_rollback_argv_for_terminal(
        cli_kind,
        &orig_argv,
        fg_argv.as_deref(),
        &core.hooks_dir(),
        &h2_exe,
        to_turn,
        new_sid.as_deref(),
    );

    // Guard in-flight respawn so EXITED frames do not mark the terminal permanently finished.
    let mut respawn_guard = {
        let mut st = core.lock();
        if st.link(id).is_none() {
            return Err(RpcError::new("unavailable", format!("{addr} holder disconnected"), ""));
        }
        st.pty_respawning.insert(id);
        let guard = RespawnGuard { core: Arc::clone(core), id, armed: true };
        let had_pid = st.pty_reg.terminals.get(&id).is_some_and(|t| t.pid.is_some());
        if let Some(t) = st.pty_reg.terminals.get_mut(&id) {
            t.reason = Some("rollback".into());
        }
        if had_pid && let Some(link) = st.link(id) {
            link.send(&proto::json_frame(proto::SIGNAL, id, &proto::Signal { signal: signal::TERM }));
        }
        guard
    };

    let term_deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1500);
    loop {
        let still_alive = {
            let st = core.lock();
            st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live() && t.pid.is_some())
        };
        if !still_alive || tokio::time::Instant::now() >= term_deadline {
            break;
        }
        let _ = tokio::time::timeout(std::time::Duration::from_millis(100), core.changed.notified()).await;
    }

    let still_alive = {
        let st = core.lock();
        if st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live() && t.pid.is_some()) {
            if let Some(link) = st.link(id) {
                link.send(&proto::json_frame(proto::SIGNAL, id, &proto::Signal { signal: signal::KILL }));
            }
            true
        } else {
            false
        }
    };
    if still_alive {
        let kill_deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(2000);
        loop {
            let alive = {
                let st = core.lock();
                st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live() && t.pid.is_some())
            };
            if !alive || tokio::time::Instant::now() >= kill_deadline {
                break;
            }
            let _ = tokio::time::timeout(std::time::Duration::from_millis(50), core.changed.notified()).await;
        }
    }

    if let Some(link) = core.lock().link(id) {
        link.send(&proto::frame(proto::RELEASE, id, &[]));
    }

    // Old CLI process is gone: safe to restore files and prune future hidden refs.
    if let Some(ref r) = repo {
        let dropped_refs: Vec<String> = {
            let mut st = core.lock();
            core.target_checkpoints(&mut st, &addr)
                .checkpoints
                .into_iter()
                .filter(|c| c.turn > to_turn)
                .map(|c| c.ref_name)
                .collect()
        };
        let _ckpt_guard = core.repo_ckpt_lock(&r.toplevel).lock_owned().await;
        let r_clone = r.clone();
        let ref_to_restore = target_ref.clone();
        let cwd_path = PathBuf::from(&orig_cwd);
        let ref_owner_clone = ref_owner.clone();
        let slug_clone = core.session_slug();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            if restore_files && let Some(ref ref_name) = ref_to_restore {
                crate::checkpoint::restore_checkpoint(&r_clone, ref_name, Some(&cwd_path))?;
            }
            let _ = crate::checkpoint::delete_checkpoint_refs_after(&r_clone, &slug_clone, &ref_owner_clone, to_turn);
            let _ = crate::checkpoint::delete_checkpoint_ref_names(&r_clone, &dropped_refs);
            Ok(())
        })
        .await
        .map_err(|e| RpcError::internal(format!("rollback task panicked: {e}")))?
        .map_err(RpcError::internal)?;
    }

    let settings = crate::config::load(&core.paths.config).unwrap_or_default();
    let base_env = crate::platform::program_env().await;
    let mut env = crate::api::pty_child_env(base_env, restart_env.clone());
    crate::api::codex_wayland_display_quirk(&new_argv, &restart_env, &mut env);
    let (mut env, scope, osc7577_token) = crate::api::terminal_env(core, id, &orig_cwd, env);
    if cfg!(windows) {
        crate::api::prepare_windows_pty_env(&new_argv, &mut env);
    }

    // Ensure a live, non-draining current holder exists so terminals created before a core
    // restart migrate cleanly instead of failing with `holder is draining` on rollback respawn.
    core.ensure_holder()
        .await
        .map_err(|e| RpcError::new("unavailable", format!("failed to start current holder for {addr}: {e}"), ""))?;

    let spawn_rx = {
        let mut st = core.lock();
        let target_instance = st
            .current()
            .or_else(|| st.link(id))
            .map(|l| l.instance.clone())
            .ok_or_else(|| RpcError::new("unavailable", format!("{addr} holder disconnected"), ""))?;
        let mut screen = ghostty_vt::Terminal::new(cols, rows, settings.history_bytes());
        screen.set_xtversion(&identity);
        st.screens.insert(id, screen);
        st.relays.remove(&id);
        st.pty_prompts.remove(&id);
        core.output(&mut st, id, b"\x1bc");

        let mut tc = core.target_checkpoints(&mut st, &addr);
        tc.cli_kind = Some(cli_kind.as_str().into());
        if let Some(sid_val) = new_sid {
            tc.cli_session_id = Some(sid_val);
        } else if to_turn == 0 {
            tc.cli_session_id = None;
        }
        tc.cli_transcript_path = if to_turn == 0 { None } else { new_tpath };
        tc.cli_fg_pid = None;
        tc.pending_rollback_turn = new_handoff.as_ref().map(|_| to_turn);
        tc.pending_handoff = new_handoff;
        tc.active_turn_prompt = None;
        tc.active_turn_num = None;
        tc.checkpoints.retain(|c| c.turn <= to_turn);
        core.save_target_checkpoints(&mut st, tc);

        if let Some(t) = st.pty_reg.terminals.get_mut(&id) {
            t.holder = Some(target_instance);
            t.remember_origin();
            t.last_pair_hook = None;
            t.argv = new_argv.clone();
            t.cwd = orig_cwd.clone();
            t.last_cwd = Some(orig_cwd.clone());
            t.scope = Some(scope);
            t.osc7577_token = Some(osc7577_token);
            t.foreground = None;
            t.restart_after_ms = 0;
            t.restart_delay_ms = 0;
            let _ = crate::status::reset_terminal(t);
            t.turn = to_turn;
            t.records.clear();
            t.reason = Some("rollback".into());
        }
        core.clear_manual_status_pty(&mut st, id);
        let (tx, rx) = tokio::sync::oneshot::channel();
        st.pending.insert(id, tx);
        core.save_pty(&st);
        let spawn = proto::Spawn { argv: new_argv, env, cwd: orig_cwd, cols, rows };
        st.link(id).expect("verified holder link").send(&proto::json_frame(proto::SPAWN, id, &spawn));
        rx
    };

    let spawn_ms = std::env::var("H2_SPAWN_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(10_000);
    match tokio::time::timeout(std::time::Duration::from_millis(spawn_ms), spawn_rx).await {
        Ok(Ok(Ok(_))) => {
            let mut st = core.lock();
            st.pty_respawning.remove(&id);
            respawn_guard.armed = false;
            if let Some(t) = st.pty_reg.terminals.get_mut(&id) {
                t.turn = to_turn;
            }
            core.emit_pty(&mut st, "turn", id, json!({ "turn": to_turn }));
            core.emit_pty(&mut st, "checkpoint", id, json!({ "rewound_to": to_turn, "restored_files": restore_files }));
            core.save_pty(&st);
            Ok(crate::checkpoint::CheckpointRollbackResult {
                target: addr,
                turn: to_turn,
                restored_files: restore_files,
                rewound_session,
                restored_prompt,
            })
        }
        _ => {
            core.lock().pending.remove(&id);
            Err(RpcError::new(
                "spawn_failed",
                format!("failed to respawn {addr} after rollback"),
                "check CLI binary path and cwd",
            ))
        }
    }
}
