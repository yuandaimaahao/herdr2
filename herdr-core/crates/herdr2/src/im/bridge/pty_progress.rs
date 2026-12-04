#[allow(unused_imports)]
use super::*;

/// Periodic status refresh cadence on an open `StreamSession` when a CLI is still thinking or
/// running silently with no new transcript/screen text yet, reassuring the user it hasn't hung.
pub(super) const PTY_STATUS_REFRESH: Duration = Duration::from_secs(5);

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

pub(super) fn format_pty_dispatching_status(addr: &str, is_waking: bool) -> String {
    if is_waking {
        format!("> ⏳ **已收到消息，正在唤醒并投递给 CLI `{addr}`…**")
    } else {
        format!("> ⏳ **已收到消息，正在投递给 CLI `{addr}`…**")
    }
}

pub(super) fn format_pty_waiting_status(addr: &str, elapsed_secs: u64, working: bool) -> String {
    if elapsed_secs == 0 {
        format!("> ⏳ **已发送给 CLI `{addr}`，正在等待响应…**")
    } else if working {
        format!("> ⏳ **CLI `{addr}` 正在思考执行中…（已耗时 {elapsed_secs}s）**")
    } else {
        format!("> ⏳ **已发送给 CLI `{addr}`，正在等待响应…（已等待 {elapsed_secs}s）**")
    }
}

fn truncate_activity_snippet(raw: &str, max_chars: usize) -> String {
    let clean = raw.trim();
    if clean.chars().count() <= max_chars {
        clean.to_string()
    } else {
        let head: String = clean.chars().take(max_chars).collect();
        format!("{head}…")
    }
}

/// Builds the live Markdown body to push into an active `StreamSession` while a CLI turn is still
/// running. Returns `None` when nothing meaningful has changed and the periodic waiting timer isn't
/// due yet.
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
        if !delta.assistant_text.trim().is_empty() {
            return Some(format!("{notice}\n\n{}", delta.assistant_text.trim()));
        }
        return Some(notice);
    }

    // 1. Structured assistant text or execution plan is available.
    if !delta.assistant_text.trim().is_empty() || delta.plan_text.is_some() {
        let mut render = String::new();
        if (cfg.show_activity || delta.awaiting_post_tool)
            && let Some(act) = &delta.last_activity
        {
            render.push_str(&format!("> _{act}_\n\n"));
        }
        if !delta.assistant_text.trim().is_empty() {
            render.push_str(&delta.assistant_text);
        } else if let Some(plan) = &delta.plan_text {
            render.push_str(plan);
        }
        if !render.trim().is_empty() {
            return Some(render);
        }
    }

    let elapsed_secs = elapsed.as_secs();

    // 2. Structured Thought / ToolCall activity before any assistant text is emitted.
    if let Some(act) = &delta.last_activity {
        let header = if elapsed_secs > 0 {
            format!("> ⏳ **CLI `{addr}` 正在处理中（{elapsed_secs}s）**")
        } else {
            format!("> ⏳ **CLI `{addr}` 正在处理中…**")
        };
        return Some(format!("{header}\n> _{act}_"));
    }

    // 3. Non-JSONL CLI / terminal live screen delta preview (e.g. `dsh`, `clean` mode, build output).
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
        let header = if elapsed_secs > 0 {
            format!("> ⏳ **CLI `{addr}` 正在输出（{elapsed_secs}s）**")
        } else {
            format!("> ⏳ **CLI `{addr}` 正在输出…**")
        };
        return Some(format!("{header}\n```terminal\n{safe}\n```"));
    }

    // 4. Periodic waiting/thinking heartbeat inside the streaming card itself.
    if allow_timer_refresh && elapsed_secs > 0 {
        return Some(format_pty_waiting_status(addr, elapsed_secs, working));
    }

    None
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

pub(super) fn extract_transcript_delta(entries: &[Entry], cursor: &TranscriptCursor) -> PtyTranscriptDelta {
    let non_user: Vec<(&Entry, u64)> = entries.iter().filter_map(|e| entry_fingerprint(e).map(|fp| (e, fp))).collect();

    // Hard current-turn floor: entries before the last `Entry::User` belong to earlier turns and
    // can never leak, even with an empty cursor or an anchor match that landed earlier.
    let min_start = entries
        .iter()
        .rposition(|e| matches!(e, Entry::User { .. }))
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

    // Post-tool narration split: assistant chatter before a `ToolCall` ("Let me read file X...")
    // is intermediate narration — once a post-tool answer arrives only it is delivered, and while
    // still in-flight only the latest pre-tool status block is shown.
    let mut all_assistant_parts: Vec<String> = Vec::new();
    let mut post_tool_assistant_parts: Vec<String> = Vec::new();
    let mut latest_plan: Option<String> = None;
    let mut last_activity: Option<String> = None;
    let mut last_completed_tool: Option<String> = None;
    let mut saw_tool = false;
    let mut error_message: Option<String> = None;
    for entry in slice {
        match entry {
            Entry::Assistant { text, .. } => {
                let t = text.trim();
                if !t.is_empty() {
                    all_assistant_parts.push(t.to_string());
                    post_tool_assistant_parts.push(t.to_string());
                }
            }
            Entry::Thought { text, .. } => {
                if let Some(rest) = text.trim().strip_prefix("[compacted]") {
                    saw_tool = true;
                    post_tool_assistant_parts.clear();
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
            Entry::ToolCall { title, status, .. } => {
                saw_tool = true;
                post_tool_assistant_parts.clear();
                if status == "completed" || status == "done" {
                    last_activity = None;
                    if !title.trim().is_empty() {
                        last_completed_tool = Some(truncate_activity_snippet(title, 48));
                    }
                } else if !title.trim().is_empty() {
                    last_activity = Some(format!("⚙️ 正在处理：{}", title.trim()));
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
    let assistant_text = if !post_tool_assistant_parts.is_empty() {
        post_tool_assistant_parts.join("\n\n")
    } else {
        all_assistant_parts.last().cloned().unwrap_or_default()
    };
    PtyTranscriptDelta { assistant_text, plan_text: latest_plan, last_activity, error_message, awaiting_post_tool }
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
    // Only the current turn matters: start right after the latest `Entry::User`, drop assistant
    // chatter that precedes tool calls, and fall back to the last assistant block while in-flight.
    let start = entries.iter().rposition(|e| matches!(e, Entry::User { .. })).map_or(0, |i| i + 1);
    let mut all: Vec<&str> = Vec::new();
    let mut post_tool: Vec<&str> = Vec::new();
    for e in &entries[start..] {
        match e {
            Entry::Assistant { text, .. } => {
                let t = text.trim();
                if !t.is_empty() {
                    all.push(t);
                    post_tool.push(t);
                }
            }
            Entry::ToolCall { .. } => post_tool.clear(),
            Entry::Thought { text, .. } if text.trim_start().starts_with("[compacted]") => post_tool.clear(),
            _ => {}
        }
    }
    let parts: &[&str] =
        if !post_tool.is_empty() { &post_tool } else { all.last().map(std::slice::from_ref).unwrap_or(&[]) };
    (!parts.is_empty()).then(|| parts.join("\n\n"))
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
