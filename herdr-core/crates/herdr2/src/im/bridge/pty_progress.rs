#[allow(unused_imports)]
use super::*;

/// Periodic status refresh cadence on an open `StreamSession` when a CLI is still thinking or
/// running silently with no new transcript/screen text yet, reassuring the user it hasn't hung.
pub(super) const PTY_STATUS_REFRESH: Duration = Duration::from_secs(15);

/// Max idle grace window to wait for a queued follow-up prompt (sent while the previous turn was
/// still `working`) to dequeue and create its own `Entry::User` turn before allowing settlement.
pub(super) const QUEUED_TURN_START_GRACE: Duration = Duration::from_secs(8);

/// Keepalive cadence for `send_typing(true)` on non-streaming platforms that support typing
/// indicators (e.g. WeChat, or Telegram with `stream_reply = false`).
pub(super) const PTY_TYPING_REFRESH: Duration = Duration::from_secs(8);

pub(super) struct InitialPtyFeedback {
    pub(super) watch_id: u64,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) stream: Option<Box<dyn StreamSession>>,
    pub(super) reply_opts: SendOpts,
    /// True once `reply_opts.reply_to` has already been consumed by an initial streaming card or
    /// immediate text receipt, so subsequent fallback chunks do not re-quote the message.
    pub(super) used_reply_to: bool,
    pub(super) last_rendered: String,
}

impl InitialPtyFeedback {
    pub(super) fn followup_send_opts(&self) -> SendOpts {
        if self.used_reply_to {
            SendOpts { reply_to: None, thread_id: self.reply_opts.thread_id.clone() }
        } else {
            self.reply_opts.clone()
        }
    }
}

pub(super) const FEISHU_REPLY_HEADER_PREFIX: &str = "> 🤖 **Agent** `";

pub(super) fn format_feishu_reply_header(addr: &str, meta: &ResolvedSessionMeta) -> String {
    let agent_type = display_or_placeholder(meta.agent_type.as_deref());
    let model = display_or_placeholder(meta.model.as_deref());
    let effort = display_or_placeholder(meta.effort.as_deref());
    let cwd = display_or_placeholder(meta.cwd.as_deref());
    format!(
        "> 🤖 **Agent** `{addr}` ｜ **类型** `{agent_type}` ｜ **模型** `{model}` ｜ **思考强度** `{effort}` ｜ **工作路径** `{cwd}`"
    )
}

/// Prepends (or refreshes in-place) the 5-field agent metadata header on Feishu reply messages,
/// leaving all other IM platforms unchanged.
pub(super) fn with_feishu_reply_header(
    cfg: &ImAccountConfig,
    addr: &str,
    meta: &ResolvedSessionMeta,
    body: &str,
) -> String {
    if cfg.platform != crate::im::config::ImPlatformKind::Feishu {
        return body.to_string();
    }
    let header = format_feishu_reply_header(addr, meta);
    let trimmed_start = body.trim_start();
    if trimmed_start.starts_with(FEISHU_REPLY_HEADER_PREFIX) {
        let rest = match trimmed_start.find('\n') {
            Some(nl) => trimmed_start[nl + 1..].trim_start_matches('\n'),
            None => "",
        };
        if rest.trim().is_empty() { header } else { format!("{header}\n\n{rest}") }
    } else if body.trim().is_empty() {
        header
    } else {
        format!("{header}\n\n{body}")
    }
}

pub(super) fn strip_feishu_reply_header_if_present(text: &str) -> &str {
    let trimmed = text.trim_start();
    if trimmed.starts_with(FEISHU_REPLY_HEADER_PREFIX) {
        match trimmed.find('\n') {
            Some(nl) => trimmed[nl + 1..].trim_start_matches('\n').trim(),
            None => "",
        }
    } else {
        trimmed.trim()
    }
}

pub(super) fn format_pty_dispatching_status(addr: &str, is_waking: bool) -> String {
    if is_waking {
        format!("> ⏳ **已收到消息，正在唤醒并投递给 CLI `{addr}`…**")
    } else {
        format!("> ⏳ **已收到消息，正在投递给 CLI `{addr}`…**")
    }
}

pub(super) fn format_pty_waiting_status(addr: &str, elapsed_secs: u64, working: bool) -> String {
    if working {
        if elapsed_secs == 0 {
            format!("> ⏳ **CLI `{addr}` 正在思考执行中…**")
        } else {
            format!("> ⏳ **CLI `{addr}` 正在思考执行中…（已耗时 {elapsed_secs}s）**")
        }
    } else if elapsed_secs == 0 {
        format!("> ⏳ **已发送给 CLI `{addr}`，正在等待响应…**")
    } else {
        format!("> ⏳ **已发送给 CLI `{addr}`，正在等待响应…（已等待 {elapsed_secs}s）**")
    }
}

pub(super) fn is_structured_coding_agent_type(agent_type: Option<&str>) -> bool {
    matches!(
        agent_type.map(str::trim),
        Some("claude" | "codex" | "agy" | "cursor" | "gemini" | "qwen" | "grok" | "pi" | "qoder" | "qodercn")
    )
}

/// True when a PTY session is backed by a structured coding-agent transcript (`transcript.jsonl` /
/// session JSONL), meaning live TUI screen rows contain scrollback history, spinners, and footer
/// meters that must NEVER be scraped into a streaming IM card while the agent is thinking.
pub(super) fn has_structured_cli_transcript(
    mode: &str,
    baseline: &PtyReplyBaseline,
    latest_entries: &[Entry],
    agent_type: Option<&str>,
) -> bool {
    mode == "transcript"
        || baseline.before_cursor.non_user_len > 0
        || latest_entries.iter().any(|e| !matches!(e, Entry::User { .. }))
        || is_structured_coding_agent_type(agent_type)
}

/// Guards mid-turn `StreamSession::update` calls so Feishu CardKit 2.0 never clears already-rendered
/// paragraphs to re-type unrelated intermediate tool narration from scratch.
///
/// Once real body text (non-placeholder) has been rendered in the active streaming card, mid-turn
/// `update` only pushes monotonic prefix extensions (or urgent `> ⚠️` blocked notices); final
/// authoritative replacement happens once in `StreamSession::finish` when the turn settles.
pub(super) fn should_push_pty_stream_update(last_rendered: &str, next_rendered: &str) -> bool {
    if last_rendered == next_rendered {
        return false;
    }
    let prev_body = strip_feishu_reply_header_if_present(last_rendered);
    let next_body = strip_feishu_reply_header_if_present(next_rendered);
    if next_body.is_empty() {
        return false;
    }
    if next_body.starts_with("> ⚠️") {
        return true;
    }
    let prev_core = match prev_body.rfind("\n\n> _") {
        Some(idx) => prev_body[..idx].trim_end(),
        None => prev_body,
    };
    if prev_core.is_empty()
        || prev_core.starts_with("> ⏳")
        || prev_core.starts_with("> _")
        || prev_core.starts_with("> ⚠️")
    {
        return true;
    }
    if next_body.starts_with("> ⏳") || next_body.starts_with("> _") {
        return false;
    }
    next_body.starts_with(prev_core)
}

/// Extracts the real message body a Feishu streaming card already showed the user, so a later
/// `finish` can preserve it instead of wiping it: strips the 5-field header, transient waiting /
/// activity / blocked placeholders, raw-shell previews, and trailing transient suffixes.
/// Returns `None` when the card never showed real reply text.
pub(super) fn extract_rendered_core_body(last_rendered: &str) -> Option<String> {
    let mut core = strip_feishu_reply_header_if_present(last_rendered).to_string();
    if core.is_empty()
        || core.starts_with("> ⏳")
        || core.starts_with("> _")
        || core.starts_with("> ⚠️")
        || (core.starts_with("```terminal\n") && core.contains("> ⏳ _CLI "))
    {
        return None;
    }
    if let Some(idx) = core.rfind("\n\n> _") {
        core = core[..idx].trim_end().to_string();
    }
    if let Some(idx) = core.rfind("\n\n> ⚠️ **") {
        core = core[..idx].trim_end().to_string();
    }
    let core = core.trim_end().to_string();
    (!core.is_empty()).then_some(core)
}

/// Merges a turn's final body with whatever the streaming card already rendered, so tool calls,
/// no-output fallbacks, cancellation notices, or empty turn completions never erase reply text
/// the user has already received:
/// - placeholder / empty finals keep the rendered core as-is;
/// - finals that contain the rendered core (normal accumulated growth) win unchanged;
/// - blocked-notice-only finals append to the rendered core;
/// - any other dropped-core final is appended below a `---` separator.
pub(super) fn merge_preserving_rendered_body(last_rendered: &str, final_body: &str) -> String {
    let Some(prev_core) = extract_rendered_core_body(last_rendered) else {
        return final_body.to_string();
    };
    let trimmed_final = final_body.trim();
    if trimmed_final.is_empty()
        || trimmed_final.contains("执行完成（无新增文本输出）")
        || trimmed_final.contains("本轮执行已完成（无文本输出）")
        || trimmed_final.contains("（暂无新增输出）")
        || trimmed_final.starts_with("ℹ️ 已收到后续新消息")
    {
        return prev_core;
    }
    if trimmed_final.starts_with(&prev_core) || trimmed_final.contains(&prev_core) {
        return final_body.to_string();
    }
    if trimmed_final.starts_with("> ⚠️") {
        return format!("{prev_core}\n\n{trimmed_final}");
    }
    format!("{prev_core}\n\n---\n\n{trimmed_final}")
}

fn truncate_activity_snippet(raw: &str, max_chars: usize) -> String {
    let clean = compact_activity_paths(raw.trim());
    if clean.chars().count() <= max_chars {
        clean
    } else {
        let head: String = clean.chars().take(max_chars).collect();
        format!("{head}…")
    }
}

/// Compacts deep workspace paths inside tool titles (e.g. `read_file /home/u/work/repo/src/im/feishu.rs`
/// -> `read_file …/im/feishu.rs`) so 48-char truncation preserves the actual filename instead of
/// collapsing every call in the same workspace into an identical `/home/u/work/…` prefix.
fn compact_activity_paths(s: &str) -> String {
    s.split_whitespace()
        .map(|tok| {
            let norm = tok.replace('\\', "/");
            if (norm.starts_with('/') || norm.contains(":/")) && norm.chars().count() > 28 {
                let segs: Vec<&str> = norm.split('/').filter(|p| !p.is_empty()).collect();
                if segs.len() >= 3 {
                    return format!("…/{}/{}", segs[segs.len() - 2], segs[segs.len() - 1]);
                }
            }
            tok.to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Builds the live Markdown body to push into an active `StreamSession` while a CLI turn is still
/// running. Returns `None` when nothing meaningful has changed and the periodic waiting timer isn't
/// due yet.
///
/// Prefix stability rule for Feishu CardKit 2.0 (`elements/stream_md/content`):
/// Static/accumulated text ALWAYS precedes transient activity or elapsed-seconds suffixes so
/// timer ticks and tool transitions never invalidate earlier lines and trigger full-line re-typing.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_pty_stream_preview(
    cfg: &ImAccountConfig,
    addr: &str,
    delta: &PtyTranscriptDelta,
    blocked_info: Option<&(Option<String>, String)>,
    live_screen_cleaned: &str,
    elapsed: Duration,
    working: bool,
    allow_timer_refresh: bool,
) -> Option<String> {
    if let Some((kind, msg)) = blocked_info {
        let notice = format_blocked_notice(addr, kind.as_deref(), msg);
        return Some(compose_blocked_structured_body(&notice, &delta.assistant_text, delta.question_text.as_deref()));
    }

    // 1. Structured assistant text, pending question, or execution plan is available (placed FIRST for prefix stability).
    //    When `show_activity == false` and the agent is still actively running tools (`working && awaiting_post_tool`)
    //    with only brief pre-tool chatter (non-substantive), hold off streaming disposable transition one-liners
    //    so the card doesn't flash intermediate narration before the real answer.
    let suppress_pre_tool_chatter = working
        && !cfg.show_activity
        && delta.awaiting_post_tool
        && delta.plan_text.is_none()
        && delta.question_text.is_none()
        && !is_substantive_assistant_block(&delta.assistant_text);
    if !suppress_pre_tool_chatter
        && (!delta.assistant_text.trim().is_empty() || delta.plan_text.is_some() || delta.question_text.is_some())
    {
        let mut render = compose_pty_structured_primary(delta);
        if cfg.show_activity
            && let Some(act) = &delta.last_activity
        {
            if !render.is_empty() {
                render.push_str("\n\n");
            }
            render.push_str(&format!("> _{act}_"));
        }
        if !render.trim().is_empty() {
            return Some(render);
        }
    }

    let elapsed_secs = elapsed.as_secs();

    // 2. Structured Thought / ToolCall activity before any assistant text is emitted (only when `show_activity` is enabled).
    if cfg.show_activity
        && let Some(act) = &delta.last_activity
    {
        let status = if elapsed_secs > 0 && allow_timer_refresh {
            format!("> ⏳ **CLI `{addr}` 正在处理中（{elapsed_secs}s）**")
        } else {
            format!("> ⏳ **CLI `{addr}` 正在处理中…**")
        };
        return Some(format!("> _{act}_\n{status}"));
    }

    // 3. Non-JSONL plain shell live screen delta preview (code block FIRST, static footer LAST so
    //    elapsed seconds never mutate line 1 and trigger CardKit full-block clear & re-type).
    let trimmed_screen = live_screen_cleaned.trim();
    if !trimmed_screen.is_empty() {
        let tail_lines: Vec<&str> =
            trimmed_screen.lines().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect();
        let mut snippet = tail_lines.join("\n");
        if snippet.chars().count() > 600 {
            let tail_chars: String = snippet.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect();
            snippet = format!("…\n{tail_chars}");
        }
        let safe = snippet.replace("```", "'''");
        return Some(format!("```terminal\n{safe}\n```\n\n> ⏳ _CLI `{addr}` 正在输出…_"));
    }

    // 4. Periodic waiting/thinking heartbeat inside the streaming card itself.
    if allow_timer_refresh && elapsed_secs > 0 {
        return Some(format_pty_waiting_status(addr, elapsed_secs, working));
    }

    None
}

/// Folds a freshly extracted delta into the watcher's latest delta: a transient-only change
/// (tool activity line, error note) must NEVER wipe already-deliverable reply or plan text.
/// Returns whether the watcher's change timer should reset.
pub(super) fn fold_pty_transcript_delta(latest: &mut PtyTranscriptDelta, new_delta: PtyTranscriptDelta) -> bool {
    if new_delta == *latest {
        return false;
    }
    if !new_delta.has_deliverable() && latest.has_deliverable() {
        latest.last_activity = new_delta.last_activity;
        latest.error_message = new_delta.error_message;
        latest.awaiting_post_tool = new_delta.awaiting_post_tool;
        return false;
    }
    *latest = new_delta;
    true
}

impl ConversationBridge {
    /// Evaluates and pushes an incremental PTY stream preview when throttled or due for status
    /// refresh, suppressing raw TUI screen scrapes on structured coding-agent sessions and blocking
    /// non-monotonic mid-turn card wipes.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn maybe_push_pty_stream_preview(
        &self,
        cfg: &ImAccountConfig,
        addr: &str,
        mode: &str,
        raw_mode: bool,
        baseline: &PtyReplyBaseline,
        latest_entries: &[Entry],
        latest_delta: &PtyTranscriptDelta,
        blocked_info: Option<&(Option<String>, String)>,
        last_seen: &str,
        elapsed: Duration,
        working: bool,
        feedback: &mut InitialPtyFeedback,
        last_stream_at: &mut Instant,
        last_status_refresh: &mut Instant,
    ) {
        if feedback.stream.is_none() {
            return;
        }
        let timer_due = last_status_refresh.elapsed() >= PTY_STATUS_REFRESH;
        if !timer_due && last_stream_at.elapsed() < STREAM_THROTTLE {
            return;
        }
        let agent_type = self.resolve_target_meta(addr).agent_type;
        let structured_cli = has_structured_cli_transcript(mode, baseline, latest_entries, agent_type.as_deref());
        let live_screen_cleaned = if !structured_cli
            && latest_delta.assistant_text.trim().is_empty()
            && latest_delta.plan_text.is_none()
            && latest_delta.last_activity.is_none()
            && !raw_mode
            && last_seen.trim_end() != baseline.before_screen.trim_end()
        {
            let d = extract_pty_delta(&baseline.before_screen, last_seen, Some(&baseline.sent_prompt));
            clean_terminal_output(&d)
        } else {
            String::new()
        };
        let Some(preview) = build_pty_stream_preview(
            cfg,
            addr,
            latest_delta,
            blocked_info,
            &live_screen_cleaned,
            elapsed,
            working,
            timer_due,
        ) else {
            return;
        };
        let decorated = self.decorate_feishu_reply(cfg, addr, &preview);
        if !should_push_pty_stream_update(&feedback.last_rendered, &decorated) {
            return;
        }
        *last_stream_at = Instant::now();
        if timer_due {
            *last_status_refresh = Instant::now();
        }
        if let Some(s) = &feedback.stream {
            if let Err(err) = s.update(&decorated).await {
                append_diagnostic(
                    self.host.paths(),
                    &cfg.id,
                    "warn",
                    &format!("pty stream update failed for {addr}: {err}"),
                );
            } else {
                feedback.last_rendered = decorated;
            }
        }
    }

    /// Layer-2 watcher closer: finishes the streaming card with the formatted fallback body,
    /// first preserving whatever the card already rendered (a structured reply must never be
    /// wiped by a no-output fallback), and falls back to chunked send when `finish` fails.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn finish_pty_layer2_reply(
        &self,
        cfg: &ImAccountConfig,
        gw: &Arc<dyn PlatformGateway>,
        peer_id: &str,
        addr: &str,
        feedback: &mut InitialPtyFeedback,
        body: &str,
        send_opts: SendOpts,
    ) -> bool {
        if let Some(s) = feedback.stream.take() {
            let merged = merge_preserving_rendered_body(&feedback.last_rendered, body);
            let decorated = self.decorate_feishu_reply(cfg, addr, &merged);
            if s.finish(&decorated).await.is_err() {
                self.send_chunked_for_target(cfg, gw, peer_id, Some(addr), &merged, send_opts).await.is_ok()
            } else {
                true
            }
        } else {
            self.send_chunked_for_target(cfg, gw, peer_id, Some(addr), body, send_opts).await.is_ok()
        }
    }
}

/// Overwrites the stored PTY delivery cursor with the fresh baseline snapshot (never rewinds).
pub(super) fn upsert_pty_cursor_from_baseline(
    st: &mut BridgeState,
    key: (String, String),
    baseline: &PtyReplyBaseline,
) {
    st.pty_cursors.insert(
        key,
        PtyDeliveryCursor {
            transcript: baseline.before_cursor.clone(),
            last_screen: baseline.before_screen.clone(),
            last_terminal_turn: baseline.before_terminal_turn,
            last_blocked_sig: None,
        },
    );
}

pub(super) fn parse_entries_from_rpc(v: &Value) -> Vec<Entry> {
    v.get("entries").cloned().and_then(|arr| serde_json::from_value::<Vec<Entry>>(arr).ok()).unwrap_or_default()
}

/// Finds the index of the latest genuine `Entry::User` turn boundary, ignoring any synthetic
/// trailing `Entry::User` whose timestamp is older than a preceding entry's timestamp.
pub(super) fn latest_active_user_index(entries: &[Entry]) -> Option<usize> {
    for idx in (0..entries.len()).rev() {
        if let Entry::User { ts_ms, .. } = &entries[idx] {
            let out_of_order_tail = idx + 1 == entries.len()
                && *ts_ms > 0
                && entries[..idx].iter().any(|prev| prev.ts_ms() > ts_ms.saturating_add(999));
            if !out_of_order_tail {
                return Some(idx);
            }
        }
    }
    None
}

pub(super) fn count_genuine_user_turns(entries: &[Entry]) -> usize {
    match latest_active_user_index(entries) {
        Some(last_idx) => entries[..=last_idx].iter().filter(|e| matches!(e, Entry::User { .. })).count(),
        None => 0,
    }
}

/// Evaluates whether a follow-up prompt sent while the previous CLI turn was still `working` is
/// still queued in stdin waiting for the previous turn to finish and dequeue it.
///
/// Once `count_genuine_user_turns(entries) > baseline.before_user_count` (or if the CLI stays
/// non-working past `QUEUED_TURN_START_GRACE`), flips `*queued_gate = false` and resets turn/working
/// trackers to the newly started turn.
#[allow(clippy::too_many_arguments)]
pub(super) fn update_queued_turn_gate(
    queued_gate: &mut bool,
    baseline: &PtyReplyBaseline,
    entries: &[Entry],
    cur_turn: u64,
    state_str: &str,
    non_working_since: &mut Option<Instant>,
    active_before_turn: &mut u64,
    saw_working: &mut bool,
) -> bool {
    if !*queued_gate {
        return false;
    }
    if count_genuine_user_turns(entries) > baseline.before_user_count {
        *queued_gate = false;
        *active_before_turn = cur_turn;
        *saw_working = state_str == "working";
        if state_str == "working" {
            *non_working_since = None;
        }
        return false;
    }
    if state_str != "working" && non_working_since.is_some_and(|t| t.elapsed() >= QUEUED_TURN_START_GRACE) {
        *queued_gate = false;
        return false;
    }
    true
}

pub(super) fn extract_transcript_delta(entries: &[Entry], cursor: &TranscriptCursor) -> PtyTranscriptDelta {
    extract_transcript_delta_with_floor(entries, cursor, latest_active_user_index(entries))
}

/// Collects the indices of genuine `Entry::User` turn boundaries, ignoring any out-of-order
/// synthetic trailing `Entry::User` (optimistic `merge_sent_prompts` insertions).
fn genuine_user_indices(entries: &[Entry]) -> Vec<usize> {
    let mut out = Vec::new();
    for (idx, e) in entries.iter().enumerate() {
        if let Entry::User { ts_ms, .. } = e {
            let out_of_order_tail = idx + 1 == entries.len()
                && *ts_ms > 0
                && entries[..idx].iter().any(|prev| prev.ts_ms() > ts_ms.saturating_add(999));
            if !out_of_order_tail {
                out.push(idx);
            }
        }
    }
    out
}

/// Scopes a transcript snapshot to exactly one watcher's turn: slice from `before_user_count`'s
/// own `Entry::User` up to (exclusive) the next genuine user turn, plus that turn's user floor.
/// A newly arriving Turn #N+1 therefore can neither wipe Turn #N's delta nor leak into it, and
/// the committed cursor never advances past Turn #N+1's boundary.
pub(super) fn scope_entries_to_watcher_turn(entries: &[Entry], before_user_count: usize) -> (&[Entry], Option<usize>) {
    let genuine = genuine_user_indices(entries);
    if genuine.len() > before_user_count {
        let turn_user_idx = genuine[before_user_count];
        let end_idx = genuine.get(before_user_count + 1).copied().unwrap_or(entries.len());
        (&entries[..end_idx], Some(turn_user_idx))
    } else {
        // The watcher's own `Entry::User` hasn't flushed yet (or compaction shrank the history):
        // keep the whole snapshot, floored at the latest genuine user turn.
        (entries, genuine.last().copied())
    }
}

/// [`extract_transcript_delta`] scoped to the watcher's own turn via `before_user_count`, so a
/// follow-up message arriving mid-watch never erases the in-flight answer or bleeds its reply
/// into the earlier card. `None` (or a baseline the transcript can no longer satisfy after
/// context compaction) keeps the legacy whole-snapshot behavior.
pub(super) fn extract_transcript_delta_for_turn(
    entries: &[Entry],
    cursor: &TranscriptCursor,
    before_user_count: Option<usize>,
) -> PtyTranscriptDelta {
    let Some(buc) = before_user_count else {
        return extract_transcript_delta(entries, cursor);
    };
    if genuine_user_indices(entries).len() < buc {
        // Mid-turn context compaction/truncation dropped earlier turns: keep post-compaction
        // recovery working identically instead of trusting the stale baseline.
        return extract_transcript_delta(entries, cursor);
    }
    let (scoped, floor) = scope_entries_to_watcher_turn(entries, buc);
    extract_transcript_delta_with_floor(scoped, cursor, floor)
}

fn extract_transcript_delta_with_floor(
    entries: &[Entry],
    cursor: &TranscriptCursor,
    floor_user_idx: Option<usize>,
) -> PtyTranscriptDelta {
    let non_user: Vec<(&Entry, u64)> = entries.iter().filter_map(|e| entry_fingerprint(e).map(|fp| (e, fp))).collect();

    // Hard current-turn floor: entries before the turn's own `Entry::User` belong to earlier turns
    // and can never leak, even with an empty cursor or an anchor match that landed earlier.
    let min_start = floor_user_idx
        .map_or(0, |user_idx| entries[..user_idx].iter().filter(|e| entry_fingerprint(e).is_some()).count());

    let slice: Vec<&Entry> = if cursor.non_user_len == 0
        && cursor.disk_turn == 0
        && cursor.last_ts_ms == 0
        && cursor.tail_anchors.is_empty()
    {
        non_user[min_start..].iter().map(|(e, _)| *e).collect()
    } else {
        let mut anchored_start: Option<usize> = None;
        let anchor_total = cursor.tail_anchors.len();
        for k in (1..=anchor_total).rev() {
            let suffix = &cursor.tail_anchors[anchor_total - k..];
            if non_user.len() < k {
                continue;
            }
            for idx in (0..=non_user.len() - k).rev() {
                if (0..k).all(|off| non_user[idx + off].1 == suffix[off]) {
                    anchored_start = Some(idx + k);
                    break;
                }
            }
            if anchored_start.is_some() {
                break;
            }
        }

        let floor = |idx: usize| idx.max(min_start).min(non_user.len());
        if let Some(start) = anchored_start {
            non_user[floor(start)..].iter().map(|(e, _)| *e).collect()
        } else if non_user.len() > cursor.non_user_len {
            non_user[floor(cursor.non_user_len)..].iter().map(|(e, _)| *e).collect()
        } else {
            let by_turn: Vec<&Entry> = if cursor.disk_turn > 0 {
                non_user
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i >= min_start)
                    .filter_map(|(_, (e, _))| e.turn().is_some_and(|t| t > cursor.disk_turn).then_some(*e))
                    .collect()
            } else {
                Vec::new()
            };
            if !by_turn.is_empty() {
                by_turn
            } else if cursor.last_ts_ms > 0 {
                // Fallback when context compaction / bounded transcript truncation dropped earlier
                // history so both `non_user.len()` and `turn` shrank below the pre-compaction cursor.
                non_user
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i >= min_start)
                    .filter_map(|(_, (e, _))| (e.ts_ms() > cursor.last_ts_ms).then_some(*e))
                    .collect()
            } else {
                Vec::new()
            }
        }
    };

    // Post-tool narration split: brief one-line chatter before a `ToolCall` ("Let me read file X...")
    // is intermediate narration and gets replaced once post-tool output arrives; HOWEVER, any
    // substantive answer already delivered in this turn (>= 120 chars or structured multi-line
    // Markdown) MUST be preserved across subsequent background-wakeup tool calls so a full answer
    // never vanishes from the user's streaming card!
    let mut all_assistant_parts: Vec<String> = Vec::new();
    let mut preserved_substantive: Vec<String> = Vec::new();
    let mut post_tool_assistant_parts: Vec<String> = Vec::new();
    let mut latest_plan: Option<String> = None;
    let mut question_text: Option<String> = None;
    let mut question_pending = false;
    let mut last_activity: Option<String> = None;
    let mut last_completed_tool: Option<String> = None;
    let mut saw_tool = false;
    let mut error_message: Option<String> = None;
    for entry in slice {
        match entry {
            Entry::Assistant { text, .. } => {
                let t = text.trim();
                if !t.is_empty() {
                    if !question_pending {
                        question_text = None;
                    }
                    all_assistant_parts.push(t.to_string());
                    post_tool_assistant_parts.push(t.to_string());
                }
            }
            Entry::Thought { text, .. } => {
                if let Some(rest) = text.trim().strip_prefix("[compacted]") {
                    saw_tool = true;
                    retain_substantive_before_clear(&mut preserved_substantive, &mut post_tool_assistant_parts);
                    let label = rest.trim();
                    last_activity = Some(if label.is_empty() {
                        "🗜️ 上下文已自动压缩，继续执行中…".to_string()
                    } else {
                        format!("🗜️ {label}")
                    });
                } else {
                    let first_line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                    if first_line.is_empty() {
                        last_activity = Some("💭 正在思考…".to_string());
                    } else {
                        let snippet = truncate_activity_snippet(first_line, 48);
                        last_activity = Some(format!("💭 正在思考：{snippet}"));
                    }
                }
            }
            Entry::Plan { items, .. } => {
                let lines: Vec<String> =
                    items.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| format!("- {s}")).collect();
                if !lines.is_empty() {
                    latest_plan = Some(format!("### 📋 执行计划\n{}", lines.join("\n")));
                }
            }
            Entry::ToolCall { title, tool_kind, status, detail, .. } => {
                saw_tool = true;
                retain_substantive_before_clear(&mut preserved_substantive, &mut post_tool_assistant_parts);
                let is_q = is_question_tool_entry(tool_kind.as_deref(), title);
                let is_done = matches!(status.as_str(), "completed" | "done" | "failed");
                if is_q {
                    if !is_done {
                        question_text = extract_question_entry_body(title, detail.as_deref());
                        question_pending = question_text.is_some();
                        last_activity = Some("🙋 正在等待你的回答…".to_string());
                    } else {
                        question_text = None;
                        question_pending = false;
                        last_activity = None;
                    }
                } else {
                    if !question_pending {
                        question_text = None;
                    }
                    if is_done {
                        last_activity = None;
                        if !title.trim().is_empty() {
                            last_completed_tool = Some(truncate_activity_snippet(title, 48));
                        }
                    } else if !title.trim().is_empty() {
                        last_activity = Some(format!("⚙️ 正在处理：{}", title.trim()));
                    }
                }
            }
            Entry::Error { message, .. } if !message.trim().is_empty() => {
                error_message = Some(message.trim().to_string());
            }
            _ => {}
        }
    }
    let awaiting_post_tool = saw_tool && post_tool_assistant_parts.is_empty();
    if last_activity.is_none()
        && awaiting_post_tool
        && let Some(done_title) = last_completed_tool
    {
        last_activity = Some(format!("✓ 已完成：{done_title}，正在继续分析…"));
    }
    let assistant_text = compose_preserved_and_post_tool(
        &preserved_substantive,
        &post_tool_assistant_parts,
        all_assistant_parts.last().map(String::as_str),
    );
    PtyTranscriptDelta {
        assistant_text,
        plan_text: latest_plan,
        question_text,
        last_activity,
        error_message,
        awaiting_post_tool,
    }
}

fn is_question_tool_entry(tool_kind: Option<&str>, title: &str) -> bool {
    let low_kind = tool_kind.unwrap_or("").trim().to_ascii_lowercase();
    let low_title = title.trim().to_ascii_lowercase();
    crate::status::is_question_tool_name(&low_kind) || crate::status::is_question_tool_name(&low_title)
}

fn extract_question_entry_body(title: &str, detail: Option<&str>) -> Option<String> {
    if let Some(d) = detail.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(d.to_string());
    }
    let t = title.trim();
    if t.is_empty() {
        return None;
    }
    if let Some((_, rest)) = t.split_once(':') {
        let q = rest.trim();
        if !q.is_empty() {
            return Some(format!("**问题**：{q}"));
        }
    }
    None
}

/// Extracts the active pending question body (Markdown question + numbered options) from the
/// current turn of a structured CLI transcript, even when no prior cursor was recorded.
pub(super) fn extract_latest_pending_question(entries: &[Entry]) -> Option<String> {
    let start = latest_active_user_index(entries).map_or(0, |i| i + 1);
    let mut pending: Option<String> = None;
    for entry in &entries[start..] {
        match entry {
            Entry::ToolCall { title, tool_kind, status, detail, .. }
                if is_question_tool_entry(tool_kind.as_deref(), title) =>
            {
                let is_done = matches!(status.as_str(), "completed" | "done" | "failed");
                if !is_done {
                    pending = extract_question_entry_body(title, detail.as_deref());
                } else {
                    pending = None;
                }
            }
            Entry::ToolCall { .. } => {
                // Non-question tool started after an answered question means we're past it.
            }
            _ => {}
        }
    }
    pending
}

pub(super) fn compose_pty_structured_primary(delta: &PtyTranscriptDelta) -> String {
    let base = if !delta.assistant_text.trim().is_empty() {
        delta.assistant_text.trim()
    } else {
        delta.plan_text.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("")
    };
    let q = delta.question_text.as_deref().map(str::trim).filter(|s| !s.is_empty());
    match (base.is_empty(), q) {
        (true, Some(q)) => q.to_string(),
        (false, Some(q)) if !base.contains(q) => format!("{base}\n\n{q}"),
        _ => base.to_string(),
    }
}

pub(super) fn compose_blocked_structured_body(
    notice: &str,
    assistant_text: &str,
    question_text: Option<&str>,
) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let n = notice.trim();
    if !n.is_empty() {
        parts.push(n);
    }
    let a = assistant_text.trim();
    if !a.is_empty() {
        parts.push(a);
    }
    if let Some(q) = question_text.map(str::trim).filter(|s| !s.is_empty())
        && !a.contains(q)
    {
        parts.push(q);
    }
    parts.join("\n\n")
}

/// Extracts the visible interactive prompt/question block from the tail of a raw PTY screen
/// when a blocked CLI has no structured JSONL question entry.
pub(super) fn extract_blocked_screen_prompt(screen: &str) -> String {
    let cleaned = clean_terminal_output(screen);
    if !cleaned.trim().is_empty() {
        let lines: Vec<&str> = cleaned.lines().collect();
        let take_from = lines.len().saturating_sub(28);
        return lines[take_from..].join("\n").trim().to_string();
    }
    let sanitized = crate::im::formatting::sanitize_terminal_text(screen);
    let lines: Vec<&str> = sanitized.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    let take_from = lines.len().saturating_sub(24);
    lines[take_from..].join("\n").trim().to_string()
}

fn is_substantive_assistant_block(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.chars().count() >= 120
        || trimmed.lines().count() >= 3
        || trimmed.starts_with("### ")
        || trimmed.starts_with("## ")
        || trimmed.contains("\n### ")
        || trimmed.contains("\n## ")
        || trimmed.contains("\n- ")
        || trimmed.contains("\n1. ")
        || trimmed.contains("```")
}

fn retain_substantive_before_clear(preserved: &mut Vec<String>, post_tool: &mut Vec<String>) {
    for part in post_tool.drain(..) {
        if is_substantive_assistant_block(&part) && preserved.last() != Some(&part) {
            preserved.push(part);
        }
    }
}

fn compose_preserved_and_post_tool(preserved: &[String], post_tool: &[String], last_any: Option<&str>) -> String {
    if preserved.is_empty() {
        if !post_tool.is_empty() {
            return post_tool.join("\n\n");
        }
        return last_any.unwrap_or_default().to_string();
    }
    let mut combined: Vec<&str> = preserved.iter().map(String::as_str).collect();
    for tail in post_tool {
        if combined.last().copied() != Some(tail.as_str()) {
            combined.push(tail.as_str());
        }
    }
    combined.join("\n\n---\n\n")
}

/// Decides whether a PTY reply watcher has settled and should flush its reply to IM.
///
/// Crucially:
/// - Never settles while the CLI actively reports `working` (no 90s hard cutoff).
/// - Gives slow-TTFT / starting CLIs a generous grace period before assuming no output.
/// - Settles promptly on `blocked` / `error` or after a confirmed turn increment.
pub(super) fn pty_watch_should_settle(p: &PtyWatchProgress) -> bool {
    if p.state_str == "working" {
        return false;
    }
    if p.state_str == "blocked" {
        return p.since_last_change >= Duration::from_millis(1200);
    }
    if p.state_str == "error" {
        return p.since_last_change >= Duration::from_millis(1500);
    }
    if p.reported {
        if p.cur_turn > p.before_turn {
            return p.since_last_change >= Duration::from_millis(1500)
                && p.since_non_working.is_some_and(|d| d >= Duration::from_millis(1200));
        }
        if p.saw_working {
            return p.since_last_change >= Duration::from_millis(2500)
                && p.since_non_working.is_some_and(|d| d >= Duration::from_millis(2000));
        }
        if p.has_transcript_output {
            return p.since_last_change >= Duration::from_secs(3);
        }
        return p.elapsed >= Duration::from_secs(20) && p.since_last_change >= Duration::from_secs(3);
    }
    if p.has_transcript_output || p.screen_changed {
        p.since_last_change >= Duration::from_secs(4)
    } else {
        p.elapsed >= Duration::from_secs(15)
    }
}

pub(super) fn extract_latest_assistant_from_entries(entries: &[Entry]) -> Option<String> {
    // Only the current turn matters: start right after the latest genuine `Entry::User`, drop brief
    // pre-tool chatter, and preserve substantive answers across subsequent wakeup tool calls.
    let start = latest_active_user_index(entries).map_or(0, |i| i + 1);
    let mut all: Vec<&str> = Vec::new();
    let mut preserved: Vec<String> = Vec::new();
    let mut post_tool: Vec<String> = Vec::new();
    for e in &entries[start..] {
        match e {
            Entry::Assistant { text, .. } => {
                let t = text.trim();
                if !t.is_empty() {
                    all.push(t);
                    post_tool.push(t.to_string());
                }
            }
            Entry::ToolCall { .. } => retain_substantive_before_clear(&mut preserved, &mut post_tool),
            Entry::Thought { text, .. } if text.trim_start().starts_with("[compacted]") => {
                retain_substantive_before_clear(&mut preserved, &mut post_tool);
            }
            _ => {}
        }
    }
    let out = compose_preserved_and_post_tool(&preserved, &post_tool, all.last().copied());
    (!out.trim().is_empty()).then_some(out)
}

pub(super) fn format_blocked_notice(addr: &str, kind: Option<&str>, msg: &str) -> String {
    let kind_label = match kind.map(str::trim) {
        Some("permission") => "权限确认",
        Some("question") => "交互提问",
        Some("auth") => "登录/鉴权",
        _ => "输入确认",
    };
    let detail = msg.trim();
    if detail.is_empty() {
        format!(
            "> ⚠️ **`{addr}` 正在等待{kind_label}** — 可直接回复内容继续（如 `y` / `n` / 选项编号），或发 `/raw` 查看原屏。"
        )
    } else {
        format!("> ⚠️ **`{addr}` 正在等待{kind_label}**：{detail}（可直接回复继续，或发 `/raw` 查看原屏）")
    }
}
