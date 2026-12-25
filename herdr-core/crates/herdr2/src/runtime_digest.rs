//! Runtime orchestration for adaptive agent/terminal semantic naming (`semantic_title` + `micro_summary`).
//!
//! Enforces two invariants across ACP and PTY sessions:
//! 1. **Title stability**: once a `semantic_title` is established for a substantive user-intent
//!    fingerprint (`TitleAnchor`), subsequent tool calls, status transitions, screen scrolls,
//!    hover refreshes, or transient AI fallbacks never overwrite it; only a new substantive user
//!    turn (or upgrading from screen-only to a real structured transcript) unlocks re-evaluation.
//! 2. **Language consistency**: remembers the UI's preferred digest language so background Core
//!    refreshes and App `ai.summarize_agent` calls never ping-pong between Chinese and English.

use crate::ai::DeterministicDigest;
use crate::runtime::{Core, State, TargetKey};
use std::time::{Duration, Instant};

/// Anchors an established `semantic_title` to the substantive user-intent fingerprint that produced it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TitleAnchor {
    pub intent_fp: String,
    pub from_ai: bool,
    pub from_transcript: bool,
}

impl Core {
    /// Remembers a caller-supplied UI language (`zh-CN` / `en`) for background Core digest tasks.
    pub fn remember_digest_language(&self, st: &mut State, language: Option<&str>) {
        if let Some(raw) = language
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto") && !s.eq_ignore_ascii_case("default"))
        {
            let norm = if crate::ai::prompt_lang_code(raw) == "zh" { "zh-CN" } else { "en" };
            if st.preferred_digest_language.as_deref() != Some(norm) {
                st.preferred_digest_language = Some(norm.to_string());
            }
        }
    }

    /// Resolves the language tag to pass into `refine_agent_digest_with_lock`, preferring explicit
    /// caller language, then remembered UI language, then `None` (allowing CJK + app-settings fallback).
    pub fn resolve_digest_language(&self, st: &State, explicit: Option<&str>) -> Option<String> {
        if let Some(raw) = explicit
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto") && !s.eq_ignore_ascii_case("default"))
        {
            return Some(raw.to_string());
        }
        st.preferred_digest_language.clone()
    }

    /// Decides whether `existing_title` should be strictly locked during a digest refresh.
    ///
    /// Lazily seeds an anchor when an existing persisted `semantic_title` is encountered after
    /// restart so reconnecting never renames an established session until a new substantive turn arrives.
    pub fn should_lock_title_mut(
        st: &mut State,
        key: TargetKey,
        existing_title: Option<&str>,
        det: &DeterministicDigest,
    ) -> bool {
        let Some(existing) = existing_title.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        // Self-heal stale/boilerplate titles (e.g. "Claude Code 会话启动" or a bare auto program
        // name): never lock an invalid title, and drop any old anchor so the next digest can replace it.
        if crate::ai::digest::sanitize_semantic_title(Some(existing), None).is_none() {
            st.title_anchors.remove(&key);
            return false;
        }
        if let Some(anchor) = st.title_anchors.get(&key) {
            if det.from_transcript && !anchor.from_transcript {
                return false;
            }
            if det.title_intent_fp.is_empty() {
                return true;
            }
            if anchor.intent_fp == det.title_intent_fp && anchor.from_ai {
                return true;
            }
            return false;
        }
        // Persisted title loaded before any in-memory anchor existed: seed anchor and lock it
        // unless we are upgrading from a non-transcript state with new substantive input.
        if !det.title_intent_fp.is_empty() {
            st.title_anchors.insert(
                key,
                TitleAnchor {
                    intent_fp: det.title_intent_fp.clone(),
                    from_ai: true,
                    from_transcript: det.from_transcript,
                },
            );
        }
        true
    }

    /// Records the latest title anchor once a non-empty `semantic_title` is in place.
    pub fn record_title_anchor(
        st: &mut State,
        key: TargetKey,
        det: &DeterministicDigest,
        used_ai: bool,
        has_title: bool,
    ) {
        if !has_title || det.title_intent_fp.is_empty() {
            return;
        }
        let prev = st.title_anchors.get(&key);
        let from_ai = used_ai || prev.is_some_and(|a| a.intent_fp == det.title_intent_fp && a.from_ai);
        let from_transcript =
            det.from_transcript || prev.is_some_and(|a| a.intent_fp == det.title_intent_fp && a.from_transcript);
        st.title_anchors.insert(key, TitleAnchor { intent_fp: det.title_intent_fp.clone(), from_ai, from_transcript });
    }

    /// Updates an ACP agent's adaptive `semantic_title` / `micro_summary` and emits a `"digest"` event if changed.
    pub fn apply_digest(
        &self,
        st: &mut State,
        id: u32,
        semantic_title: Option<String>,
        micro_summary: Option<String>,
        preserve_title: bool,
    ) {
        let payload = {
            let Some(a) = st.reg.agents.get_mut(&id).filter(|a| a.is_live()) else {
                return;
            };
            let next_title = if preserve_title && a.semantic_title.is_some() {
                a.semantic_title.clone()
            } else {
                semantic_title.or_else(|| a.semantic_title.clone())
            };
            let next_summary = micro_summary.or_else(|| a.micro_summary.clone());
            if a.semantic_title == next_title && a.micro_summary == next_summary {
                return;
            }
            a.semantic_title = next_title.clone();
            a.micro_summary = next_summary.clone();
            serde_json::json!({
                "semantic_title": next_title,
                "micro_summary": next_summary,
            })
        };
        self.emit(st, "digest", id, payload);
        self.save_soon();
    }

    /// Synchronously computes and applies a 0ms deterministic digest for an ACP agent.
    pub fn refresh_agent_digest_deterministic(&self, st: &mut State, id: u32, preserve_title: bool) {
        let Some(a) = st.reg.agents.get(&id).filter(|a| a.is_live()) else {
            return;
        };
        let status = a.status.as_ref().map(|s| s.state.as_str()).unwrap_or("idle");
        let turn = a.turn;
        let pending = a.pending_permission.clone();
        let existing_title = a.semantic_title.clone();
        let entries = st.transcripts.get(&id).map(|t| t.entries()).unwrap_or(&[]);
        let is_zh = st
            .preferred_digest_language
            .as_deref()
            .map(|l| crate::ai::prompt_lang_code(l) == "zh")
            .unwrap_or_else(|| crate::ai::digest::entries_prefer_zh(entries));
        let det = crate::ai::build_deterministic_acp_digest(
            status,
            turn,
            pending.as_ref(),
            entries,
            existing_title.as_deref(),
            is_zh,
        );
        self.apply_digest(st, id, det.semantic_title.clone(), det.micro_summary.clone(), preserve_title);
        let has_title = st.reg.agents.get(&id).is_some_and(|a| a.semantic_title.is_some());
        if !preserve_title || !st.title_anchors.contains_key(&TargetKey::Agent(id)) {
            Self::record_title_anchor(st, TargetKey::Agent(id), &det, false, has_title);
        }
    }

    /// Spawns a throttled, lock-free background Core AI digest refinement for an ACP agent.
    pub fn spawn_agent_digest_ai(&self, id: u32, min_interval: Duration) {
        let Some(core) = self.self_ref.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        let cfg = self.ai.config_snapshot();
        if !cfg.enabled || !cfg.semantic_summary || cfg.base_url.trim().is_empty() || self.ai.is_circuit_open() {
            return;
        }
        let snapshot = {
            let mut st = self.lock();
            let now = Instant::now();
            if st.digest_last_ai.get(&id).is_some_and(|last| now.saturating_duration_since(*last) < min_interval) {
                return;
            }
            let Some(a) = st.reg.agents.get(&id).filter(|a| a.is_live()).cloned() else {
                return;
            };
            st.digest_last_ai.insert(id, now);
            let status = a.status.as_ref().map(|s| s.state.clone()).unwrap_or_else(|| "idle".into());
            let program = a.agent.clone().unwrap_or_else(|| "acp".into());
            let existing = a.semantic_title.clone();
            let pending = a.pending_permission.clone();
            let turn = a.turn;
            let entries = st.transcripts.get(&id).map(|t| t.entries().to_vec()).unwrap_or_default();
            let lang_pref = self.resolve_digest_language(&st, None);
            let is_zh = lang_pref
                .as_deref()
                .map(|l| crate::ai::prompt_lang_code(l) == "zh")
                .unwrap_or_else(|| crate::ai::digest::entries_prefer_zh(&entries));
            let det = crate::ai::build_deterministic_acp_digest(
                &status,
                turn,
                pending.as_ref(),
                &entries,
                existing.as_deref(),
                is_zh,
            );
            let lock_title = Self::should_lock_title_mut(&mut st, TargetKey::Agent(id), existing.as_deref(), &det);
            (a.address, program, status, turn, existing, lang_pref, det, lock_title)
        };
        tokio::spawn(async move {
            let (addr, program, status, orig_turn, existing, lang_pref, det, lock_title) = snapshot;
            let refined = crate::ai::refine_agent_digest_with_lock(
                &core.ai,
                &addr,
                &program,
                &status,
                &det,
                existing.as_deref(),
                lang_pref.as_deref(),
                lock_title,
            )
            .await;
            if refined.used_ai {
                let mut st = core.lock();
                let stale_turn = st.reg.agents.get(&id).is_some_and(|a| a.turn != orig_turn);
                let preserve_title = lock_title || stale_turn;
                core.apply_digest(&mut st, id, refined.semantic_title, refined.micro_summary, preserve_title);
                if !stale_turn {
                    let has_title = st.reg.agents.get(&id).is_some_and(|a| a.semantic_title.is_some());
                    Self::record_title_anchor(&mut st, TargetKey::Agent(id), &det, true, has_title);
                }
            }
        });
    }

    /// Updates a live PTY terminal's `semantic_title` / `micro_summary` and emits a `"digest"` event.
    pub fn apply_pty_digest(
        &self,
        st: &mut State,
        id: u32,
        semantic_title: Option<String>,
        micro_summary: Option<String>,
        preserve_title: bool,
    ) {
        let payload = {
            let Some(t) = st.pty_reg.terminals.get_mut(&id).filter(|t| t.is_live()) else {
                return;
            };
            let next_title = if preserve_title && t.semantic_title.is_some() {
                t.semantic_title.clone()
            } else {
                semantic_title.or_else(|| t.semantic_title.clone())
            };
            let next_summary = micro_summary.or_else(|| t.micro_summary.clone());
            if t.semantic_title == next_title && t.micro_summary == next_summary {
                return;
            }
            t.semantic_title = next_title.clone();
            t.micro_summary = next_summary.clone();
            serde_json::json!({
                "semantic_title": next_title,
                "micro_summary": next_summary,
            })
        };
        self.emit_pty(st, "digest", id, payload);
        self.save_pty_soon();
    }

    /// Spawns a throttled, lock-free background Core AI digest refinement for a live PTY terminal.
    /// Safe to invoke while holding `&mut State` (does not re-acquire `self.lock()` synchronously).
    pub fn spawn_pty_digest_ai_locked(
        &self,
        st: &mut State,
        id: u32,
        min_interval: Duration,
        language: Option<String>,
    ) {
        let Some(core) = self.self_ref.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        let Ok(rt_handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let cfg = self.ai.config_snapshot();
        let ai_ready =
            cfg.enabled && cfg.semantic_summary && !cfg.base_url.trim().is_empty() && !self.ai.is_circuit_open();
        let now = Instant::now();
        if st.pty_digest_last_ai.get(&id).is_some_and(|last| now.saturating_duration_since(*last) < min_interval) {
            return;
        }
        let Some(t) = st.pty_reg.terminals.get(&id).filter(|t| t.is_live()).cloned() else {
            return;
        };
        if crate::foreground::is_at_shell_root(&t) {
            return;
        }
        let has_prompts = st.pty_prompts.get(&id).is_some_and(|p| !p.is_empty());
        let has_cli_fg = t.foreground.as_ref().is_some_and(crate::foreground::is_cli_foreground);
        if t.turn == 0 && !t.reported && !has_prompts && !has_cli_fg {
            return;
        }
        st.pty_digest_last_ai.insert(id, now);
        self.remember_digest_language(st, language.as_deref());
        let resolved_lang = self.resolve_digest_language(st, language.as_deref());
        let orig_started_ms = t.program_started_ms;
        let live_title = t.title.clone();
        let status_title = t.status.as_ref().map(|s| s.title.clone()).filter(|s| !s.trim().is_empty());
        let screen_fallback = self.screen_text(st, id);
        let mut snap = crate::pty_transcript::snapshot_from_terminal(&t, st.pty_prompts.get(&id));
        let addr = t.address.clone();
        crate::pty_transcript::populate_session_affinity(&mut snap, &addr, &core, st);
        let program = effective_cli_program(&t);
        let status = t.status.as_ref().map(|s| s.state.clone()).unwrap_or_else(|| "idle".into());
        let raw_turn = t.turn;
        let turn = raw_turn.max(1);
        let existing = t.semantic_title;
        let has_sent_prompts = !snap.sent_prompts.is_empty();

        rt_handle.spawn(async move {
            let Ok((entries, _)) =
                tokio::task::spawn_blocking(move || crate::pty_transcript::extract_transcript(&snap)).await
            else {
                return;
            };
            let det = if !entries.is_empty() {
                let is_zh = resolved_lang
                    .as_deref()
                    .map(|l| crate::ai::prompt_lang_code(l) == "zh")
                    .unwrap_or_else(|| crate::ai::digest::entries_prefer_zh(&entries));
                crate::ai::build_deterministic_acp_digest(&status, turn, None, &entries, existing.as_deref(), is_zh)
            } else if let Some(ref screen) = screen_fallback {
                crate::ai::digest::build_deterministic_screen_digest_with_signals(
                    screen,
                    existing.as_deref(),
                    Some(&live_title),
                    status_title.as_deref(),
                    Some(&program),
                    raw_turn,
                )
            } else {
                crate::ai::digest::build_deterministic_screen_digest_with_signals(
                    "",
                    existing.as_deref(),
                    Some(&live_title),
                    status_title.as_deref(),
                    Some(&program),
                    raw_turn,
                )
            };
            if entries.is_empty()
                && raw_turn == 0
                && !has_sent_prompts
                && status == "idle"
                && det.semantic_title.is_none()
            {
                return;
            }
            if det.task_hint.is_empty() && det.recent_steps.is_empty() && det.semantic_title.is_none() {
                return;
            }
            let (cur_existing, lock_title) = {
                let mut st = core.lock();
                let cur_title = st.pty_reg.terminals.get(&id).and_then(|cur| cur.semantic_title.clone()).or(existing);
                let locked = Self::should_lock_title_mut(&mut st, TargetKey::Terminal(id), cur_title.as_deref(), &det);
                (cur_title, locked)
            };
            let refined = if ai_ready {
                crate::ai::refine_agent_digest_with_lock(
                    &core.ai,
                    &addr,
                    &program,
                    &status,
                    &det,
                    cur_existing.as_deref(),
                    resolved_lang.as_deref(),
                    lock_title,
                )
                .await
            } else {
                crate::ai::AgentDigestResult {
                    address: addr,
                    semantic_title: if lock_title { cur_existing.clone() } else { det.semantic_title.clone() },
                    micro_summary: det.micro_summary.clone(),
                    used_ai: false,
                    from_cache: false,
                }
            };
            if let Some(ref screen) = screen_fallback
                && !screen.trim().is_empty()
                && matches!(status.as_str(), "done" | "idle" | "blocked")
            {
                let tel = crate::ai::extract_tui_turn_telemetry(
                    &core.ai,
                    Some(&program),
                    screen,
                    ai_ready && status == "done",
                )
                .await;
                if !tel.is_empty() {
                    let mut st = core.lock();
                    if let Some(cur) = st.pty_reg.terminals.get_mut(&id)
                        && cur.is_live()
                        && cur.program_started_ms == orig_started_ms
                    {
                        cur.telemetry = Some(tel);
                    }
                }
            }
            if refined.semantic_title.is_some() || refined.micro_summary.is_some() {
                let mut st = core.lock();
                let still_same_cli = st.pty_reg.terminals.get(&id).is_some_and(|cur| {
                    cur.is_live()
                        && !crate::foreground::is_at_shell_root(cur)
                        && cur.program_started_ms == orig_started_ms
                });
                if !still_same_cli {
                    return;
                }
                let had_title = st.pty_reg.terminals.get(&id).is_some_and(|cur| cur.semantic_title.is_some());
                let existing_valid = cur_existing.as_deref().is_none_or(crate::ai::digest::title_is_valid);
                let ai_failed = ai_ready && !refined.used_ai;
                let preserve_title =
                    should_preserve_existing_title(lock_title, ai_failed, had_title, existing_valid, &det);
                core.apply_pty_digest(&mut st, id, refined.semantic_title, refined.micro_summary, preserve_title);
                let has_title = st.pty_reg.terminals.get(&id).is_some_and(|cur| cur.semantic_title.is_some());
                Self::record_title_anchor(&mut st, TargetKey::Terminal(id), &det, refined.used_ai, has_title);
            }
        });
    }
}

/// Decides whether an existing valid title must be preserved. Locked titles always stay; when AI
/// is unavailable/failed, keep a valid existing title only for a non-authoritative screen-only
/// digest, never discarding a fresh transcript or telling OSC/status title.
pub(crate) fn should_preserve_existing_title(
    lock_title: bool,
    ai_failed: bool,
    had_title: bool,
    existing_valid: bool,
    det: &DeterministicDigest,
) -> bool {
    lock_title
        || (ai_failed && had_title && existing_valid && !crate::ai::digest::deterministic_title_is_authoritative(det))
}

/// Resolves the effective CLI program name for a PTY terminal: canonical transcript/agent hint,
/// then unwrapped `bwrap ... -- <cmd>`, then OSC 7501 `status.app`, then foreground/argv fallback.
pub(crate) fn effective_cli_program(t: &crate::terminals::Terminal) -> String {
    if let Some(hint) = crate::pty_transcript::detect_agent_hint(t) {
        return hint;
    }
    let argv = t.foreground.as_ref().map(|f| f.argv.as_slice()).filter(|a| !a.is_empty()).unwrap_or(t.argv.as_slice());
    if let Some(cmd) = bwrap_inner_command(argv) {
        return cmd;
    }
    if let Some(app) = t.status.as_ref().map(|s| s.app.trim()).filter(|s| !s.is_empty()) {
        return app.to_string();
    }
    t.foreground
        .as_ref()
        .map(|f| f.name.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| t.argv.first().cloned())
        .unwrap_or_else(|| "terminal".into())
}

fn bwrap_inner_command(argv: &[String]) -> Option<String> {
    let start = argv.iter().position(|a| crate::providers::normalized_executable_stem(a) == "bwrap")?;
    let rest = &argv[start + 1..];
    let sep = rest.iter().position(|a| a == "--")?;
    rest[sep + 1..].iter().find_map(|a| {
        if a.is_empty() || a.starts_with('-') || a.contains('=') {
            return None;
        }
        let stem = crate::providers::normalized_executable_stem(a);
        if stem == "env" {
            return None;
        }
        (!stem.is_empty()).then_some(stem)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_anchor_locks_after_ai_until_new_substantive_turn_or_transcript_upgrade() {
        let mut st = State::default();
        let key = TargetKey::Terminal(7);

        let screen_det = DeterministicDigest {
            semantic_title: Some("屏幕猜测".into()),
            title_intent_fp: "screen:init".into(),
            from_transcript: false,
            ..Default::default()
        };
        assert!(!Core::should_lock_title_mut(&mut st, key, None, &screen_det));
        Core::record_title_anchor(&mut st, key, &screen_det, true, true);
        // Subsequent screen scroll keeps the exact same `screen:init` anchor -> locked.
        assert!(Core::should_lock_title_mut(&mut st, key, Some("屏幕猜测"), &screen_det));

        // Once a real structured transcript arrives, unlock to upgrade from screen-only guess.
        let tx_det_1 = DeterministicDigest {
            semantic_title: Some("修复命名抖动".into()),
            title_intent_fp: "turns:aaa".into(),
            from_transcript: true,
            ..Default::default()
        };
        assert!(!Core::should_lock_title_mut(&mut st, key, Some("屏幕猜测"), &tx_det_1));
        Core::record_title_anchor(&mut st, key, &tx_det_1, true, true);

        // Same substantive turn after 20 tool calls or status changes -> strictly locked.
        assert!(Core::should_lock_title_mut(&mut st, key, Some("修复命名抖动"), &tx_det_1));

        // New substantive user turn -> unlocks so AI can check for genuine topic shift.
        let tx_det_2 = DeterministicDigest {
            semantic_title: Some("重构搜索栏".into()),
            title_intent_fp: "turns:bbb".into(),
            from_transcript: true,
            ..Default::default()
        };
        assert!(!Core::should_lock_title_mut(&mut st, key, Some("修复命名抖动"), &tx_det_2));
    }

    #[test]
    fn persisted_title_without_anchor_seeds_and_locks_until_new_turn() {
        let mut st = State::default();
        let key = TargetKey::Agent(3);
        let det = DeterministicDigest {
            semantic_title: Some("原始提示词截断".into()),
            title_intent_fp: "turns:persisted".into(),
            from_transcript: true,
            ..Default::default()
        };
        assert!(Core::should_lock_title_mut(&mut st, key, Some("已持久化的标题"), &det));
        assert!(Core::should_lock_title_mut(&mut st, key, Some("已持久化的标题"), &det));

        let next = DeterministicDigest {
            semantic_title: Some("新任务".into()),
            title_intent_fp: "turns:new".into(),
            from_transcript: true,
            ..Default::default()
        };
        assert!(!Core::should_lock_title_mut(&mut st, key, Some("已持久化的标题"), &next));
    }

    #[test]
    fn invalid_boilerplate_title_is_never_locked_and_old_anchor_is_dropped() {
        let mut st = State::default();
        let key = TargetKey::Terminal(8);
        st.title_anchors
            .insert(key, TitleAnchor { intent_fp: "osc:old".into(), from_ai: true, from_transcript: false });
        let det = DeterministicDigest {
            semantic_title: Some("修复登录超时".into()),
            title_intent_fp: "osc:old".into(),
            from_transcript: false,
            ..Default::default()
        };
        assert!(!Core::should_lock_title_mut(&mut st, key, Some("Claude Code 会话启动"), &det));
        assert!(!st.title_anchors.contains_key(&key));
        assert!(Core::should_lock_title_mut(&mut st, key, Some("修复登录超时"), &det));
    }

    #[test]
    fn preserve_existing_title_only_for_locked_or_non_authoritative_ai_failure() {
        let screen_det = DeterministicDigest {
            semantic_title: Some("旧标题".into()),
            title_intent_fp: "screen:init".into(),
            from_transcript: false,
            ..Default::default()
        };
        let transcript_det = DeterministicDigest {
            semantic_title: Some("新任务".into()),
            title_intent_fp: "turns:abc".into(),
            from_transcript: true,
            ..Default::default()
        };
        let osc_det = DeterministicDigest {
            semantic_title: Some("OSC 标题".into()),
            title_intent_fp: "osc:abc".into(),
            from_transcript: false,
            ..Default::default()
        };
        assert!(should_preserve_existing_title(true, false, true, true, &screen_det));
        assert!(should_preserve_existing_title(false, true, true, true, &screen_det));
        assert!(!should_preserve_existing_title(false, false, true, true, &screen_det));
        assert!(!should_preserve_existing_title(false, true, true, true, &transcript_det));
        assert!(!should_preserve_existing_title(false, true, true, true, &osc_det));
        assert!(!should_preserve_existing_title(false, true, true, false, &screen_det));
        assert!(!should_preserve_existing_title(false, true, false, true, &screen_det));
    }

    #[test]
    fn effective_cli_program_unwraps_bwrap_and_uses_status_app() {
        let t = |fg_name: &str, fg_argv: Vec<&str>, status: Option<serde_json::Value>| {
            let mut v = serde_json::json!({
                "address": "t1",
                "labels": {},
                "argv": ["zsh"],
                "cwd": "/repo",
                "state": "live",
                "created_ms": 0,
                "screen": "",
                "cols": 80,
                "rows": 24,
                "foreground": { "pid": 2147483000, "name": fg_name, "argv": fg_argv, "cwd": "/repo" },
            });
            if let Some(s) = status {
                v["status"] = s;
            }
            serde_json::from_value::<crate::terminals::Terminal>(v).unwrap()
        };
        let bwrap =
            t("bwrap", vec!["bwrap", "--", "claude", "--dangerously-skip-permissions", "--session-id", "sid"], None);
        assert_eq!(effective_cli_program(&bwrap), "claude");
        let generic =
            t("some-unknown", vec!["some-unknown"], Some(serde_json::json!({"state": "working", "app": "agy"})));
        assert_eq!(effective_cli_program(&generic), "agy");
        assert_eq!(
            bwrap_inner_command(&[
                "bwrap".into(),
                "--ro-bind".into(),
                "/tmp".into(),
                "/tmp".into(),
                "--".into(),
                "/usr/bin/gemini".into(),
            ]),
            Some("gemini".into())
        );
    }
}
