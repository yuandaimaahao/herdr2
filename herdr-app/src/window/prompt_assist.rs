use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PolishStage {
    Polishing,
    Applying,
}

#[derive(Clone)]
pub(super) struct PolishProgress {
    pub(super) id: u64,
    pub(super) addr: String,
    pub(super) overlay_id: String,
    pub(super) preview: String,
    pub(super) line_count: usize,
    pub(super) started_at_ms: u64,
    pub(super) stage: PolishStage,
}

#[derive(Clone)]
pub(super) struct PolishUndo {
    pub(super) original: String,
    pub(super) polished: String,
    pub(super) summary: Option<String>,
    pub(super) created_at_ms: u64,
    pub(super) enter_at_after: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PredictStage {
    Predicting,
    Ready,
}

#[derive(Clone)]
pub(super) struct PredictSuggestion {
    pub(super) label: String,
    pub(super) text: String,
    pub(super) kind: String,
}

#[derive(Clone)]
pub(super) struct PredictSession {
    pub(super) id: u64,
    pub(super) addr: String,
    pub(super) overlay_id: String,
    pub(super) title: String,
    pub(super) mode: String,
    pub(super) raw_draft: String,
    pub(super) typed_at_before: Option<Instant>,
    pub(super) started_at_ms: u64,
    pub(super) stage: PredictStage,
    pub(super) suggestions: Vec<PredictSuggestion>,
    pub(super) selected: usize,
}

pub(super) fn overlay_claims_polish(kind: OverlayKind, focused: bool) -> bool {
    kind.modal_keys() || focused
}

impl AppWindow {
    /// Probes whether the configured `prompt.polish` shortcut is currently hijacked
    /// as a system-wide global hotkey by another app. If so, automatically rewrites
    /// `keys.json` to an unoccupied fallback chord, refreshes UI tooltips/settings,
    /// and notifies the user with a message dialog.
    pub(super) fn check_polish_shortcut_conflict(&mut self, defer_dialog: bool, window: &mut Window, cx: &mut Context<Self>) {
        match crate::keys::resolve_polish_conflict(&crate::keys::path()) {
            Ok(None) => {
                self.polish_conflict_notified = None;
            }
            Ok(Some(res)) => {
                match &res {
                    crate::keys::PolishShortcutResolution::Reassigned { from, to } => {
                        tracing::warn!(
                            "polish shortcut {from:?} is occupied by another app as a system global hotkey; reassigned to {to:?}"
                        );
                        match crate::keys::load() {
                            Ok(bindings) => {
                                crate::keys::install(bindings, cx);
                                let _ = std::fs::remove_file(file("keys.error"));
                            }
                            Err(e) => self.report("keys", &e),
                        }
                        self.watched.keys = mtime(&crate::keys::path());
                        self.polish_conflict_notified = None;
                        self.keys_reassigned_seq = self.keys_reassigned_seq.wrapping_add(1).max(1);
                        mods::set_shared_ephemeral(
                            "keys.reassigned".into(),
                            json!({
                                "seq": self.keys_reassigned_seq,
                                "action": crate::keys::POLISH_ACTION,
                                "from": from,
                                "to": to,
                            }),
                        );
                        self.refresh_mods(cx);
                        if defer_dialog {
                            self.pending_polish_conflict = Some(res);
                        } else {
                            self.show_polish_shortcut_conflict_dialog(res, window, cx);
                        }
                    }
                    crate::keys::PolishShortcutResolution::OccupiedNoFallback { from } => {
                        if self.polish_conflict_notified.as_deref() == Some(from.as_str()) {
                            return;
                        }
                        tracing::warn!(
                            "polish shortcut {from:?} is occupied by another app as a system global hotkey, and no fallback chord is free"
                        );
                        self.polish_conflict_notified = Some(from.clone());
                        self.keys_reassigned_seq = self.keys_reassigned_seq.wrapping_add(1).max(1);
                        mods::set_shared_ephemeral(
                            "keys.reassigned".into(),
                            json!({
                                "seq": self.keys_reassigned_seq,
                                "action": crate::keys::POLISH_ACTION,
                                "from": from,
                                "to": Value::Null,
                            }),
                        );
                        self.refresh_mods(cx);
                        if defer_dialog {
                            self.pending_polish_conflict = Some(res);
                        } else {
                            self.show_polish_shortcut_conflict_dialog(res, window, cx);
                        }
                    }
                }
            }
            Err(e) => tracing::warn!("polish shortcut conflict check failed: {e}"),
        }
    }

    pub(super) fn show_polish_shortcut_conflict_dialog(
        &mut self,
        resolution: crate::keys::PolishShortcutResolution,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_zh = self.person.language == settings::Language::ZhCn;
        let is_mac = cfg!(target_os = "macos");
        let (title, detail) = match resolution {
            crate::keys::PolishShortcutResolution::Reassigned { from, to } => {
                let from_disp = crate::keys::format_chord_display(&from, is_mac);
                let to_disp = crate::keys::format_chord_display(&to, is_mac);
                if is_zh {
                    (
                        "润色快捷键已被其他软件占用".to_owned(),
                        format!(
                            "检测到全局热键 {from_disp} 已被系统中的其他软件占用，按键无法送达 Herdr2。\n已自动将「AI 润色提示词」快捷键切换为 {to_disp}，并同步更新了配置文件（keys.json）与界面提示。\n如需改为其他组合键，可点击下方按钮打开快捷键设置。"
                        ),
                    )
                } else {
                    (
                        "Polish shortcut occupied by another app".to_owned(),
                        format!(
                            "Global hotkey {from_disp} is already registered by another app, so keypresses cannot reach Herdr2.\nAutomatically switched \"AI Polish prompt\" to {to_disp} and synced keys.json and UI hints.\nYou can change it anytime in Keyboard Shortcuts."
                        ),
                    )
                }
            }
            crate::keys::PolishShortcutResolution::OccupiedNoFallback { from } => {
                let from_disp = crate::keys::format_chord_display(&from, is_mac);
                if is_zh {
                    (
                        "润色快捷键已被其他软件占用".to_owned(),
                        format!(
                            "检测到全局热键 {from_disp} 已被系统中的其他软件占用，按键无法送达 Herdr2，且所有默认备选快捷键也均被占用。\n请点击下方按钮打开快捷键设置，手动绑定一个未冲突的组合键。"
                        ),
                    )
                } else {
                    (
                        "Polish shortcut occupied by another app".to_owned(),
                        format!(
                            "Global hotkey {from_disp} is already registered by another app and all default fallback chords are also unavailable.\nOpen Keyboard Shortcuts below to assign a free key combination."
                        ),
                    )
                }
            }
        };
        if self.overlays.iter().any(|o| o.id == "polish-shortcut-conflict") {
            self.close_overlay("polish-shortcut-conflict", window, cx);
        }
        let spec = json!({
            "mod": "confirm",
            "kind": "dialog",
            "width": 460,
            "props": {
                "title": title,
                "detail": detail,
                "hideCancel": true,
                "confirmLabel": if is_zh { "知道了" } else { "Got it" },
                "secondary": {
                    "label": if is_zh { "打开快捷键设置" } else { "Shortcut Settings" },
                    "command": { "name": "app.settings", "args": { "section": "keyboard" } },
                },
            },
        });
        self.open_overlay("polish-shortcut-conflict".into(), spec, window, cx);
    }

    pub(super) fn now_epoch_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    pub(super) fn publish_polish_state(progress: Option<&PolishProgress>, stage_changed_at_ms: u64) {
        match progress {
            Some(p) => {
                mods::set_shared("polish.active".into(), json!(p.addr));
                mods::set_shared(
                    "polish.state".into(),
                    json!({
                        "id": p.id,
                        "addr": p.addr,
                        "preview": p.preview,
                        "lineCount": p.line_count,
                        "stage": match p.stage {
                            PolishStage::Polishing => "polishing",
                            PolishStage::Applying => "applying",
                        },
                        "startedAtMs": p.started_at_ms,
                        "stageChangedAtMs": stage_changed_at_ms,
                    }),
                );
            }
            None => {
                mods::set_shared("polish.active".into(), Value::Null);
                mods::set_shared("polish.state".into(), Value::Null);
            }
        }
    }

    pub(super) fn publish_polish_undo(undo: &HashMap<String, PolishUndo>) {
        if undo.is_empty() {
            mods::set_shared("polish.undo".into(), Value::Null);
            return;
        }
        let mut map = serde_json::Map::new();
        for (addr, item) in undo {
            map.insert(
                addr.clone(),
                json!({
                    "summary": item.summary,
                    "createdAtMs": item.created_at_ms,
                }),
            );
        }
        mods::set_shared("polish.undo".into(), Value::Object(map));
    }

    pub(super) fn prune_stale_polish_undo(&mut self, cx: &Context<Self>) {
        if self.polish_undo.is_empty() {
            return;
        }
        let stale: Vec<String> = self
            .polish_undo
            .iter()
            .filter_map(|(addr, item)| {
                if !self.live.contains_key(addr) {
                    return Some(addr.clone());
                }
                if let Some(view) = self.best_terminal_view(addr, cx)
                    && view.read(cx).last_enter_at() != item.enter_at_after
                {
                    return Some(addr.clone());
                }
                None
            })
            .collect();
        if !stale.is_empty() {
            for addr in stale {
                self.polish_undo.remove(&addr);
            }
            Self::publish_polish_undo(&self.polish_undo);
        }
    }

    pub(super) fn cancel_polish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(progress) = self.polish_progress.take() {
            self.polish_inflight.remove(&progress.addr);
            Self::publish_polish_state(None, 0);
            self.close_overlay(&progress.overlay_id, window, cx);
            if let Some(view) = self.best_terminal_view(&progress.addr, cx) {
                let handle = view.read(cx).focus_handle().clone();
                window.focus(&handle, cx);
            }
            cx.notify();
        }
    }

    /// Polishes the user's current unsent input directly inside a raw CLI terminal in-place,
    /// showing a lightweight hot-reloadable JS progress card (`mods/polish-progress`).
    pub(super) fn polish_cli_terminal_in_place(&mut self, addr: String, window: &mut Window, cx: &mut Context<Self>) {
        let is_zh = self.person.language == settings::Language::ZhCn;
        let Some(view) = self.best_terminal_view(&addr, cx) else {
            let note = json!({
                "title": if is_zh { "未找到活动终端" } else { "No active terminal" },
                "body": if is_zh { "请先切换到该 CLI Agent 终端后再试。" } else { "Focus the CLI agent terminal first and retry." },
                "level": "info",
            });
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": note }), window, cx);
            return;
        };
        if self.polish_inflight.contains(&addr) {
            return;
        }
        if self.polish_progress.is_some() {
            self.cancel_polish(window, cx);
        }
        let (raw_draft, typed_at_before, focus_handle) = {
            let v = view.read(cx);
            (v.cli_input_draft(), v.last_typed_at(), v.focus_handle().clone())
        };
        let Some(raw) = raw_draft.filter(|s| !s.trim().is_empty()) else {
            window.focus(&focus_handle, cx);
            let note = json!({
                "title": if is_zh { "暂无可润色的输入" } else { "No input to polish" },
                "body": if is_zh {
                    "请先在 CLI Agent 输入框中输入提示词，再点击「润色输入」。"
                } else {
                    "Type your prompt in the CLI agent input first, then click Polish."
                },
                "level": "info",
            });
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": note }), window, cx);
            return;
        };

        self.polish_inflight.insert(addr.clone());
        self.polish_seq = self.polish_seq.wrapping_add(1);
        let req_id = self.polish_seq;
        let line_count = raw.lines().count().max(1);
        let preview = {
            let compact: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut out: String = compact.chars().take(72).collect();
            if compact.chars().count() > 72 {
                out.push('…');
            }
            out
        };
        let now_ms = Self::now_epoch_ms();
        let overlay_id = mods::new_overlay_id();
        let progress = PolishProgress {
            id: req_id,
            addr: addr.clone(),
            overlay_id: overlay_id.clone(),
            preview,
            line_count,
            started_at_ms: now_ms,
            stage: PolishStage::Polishing,
        };
        Self::publish_polish_state(Some(&progress), now_ms);
        self.polish_progress = Some(progress);
        self.open_overlay(
            overlay_id,
            json!({
                "kind": "float",
                "mod": "polish-progress",
                "at": "bottom",
                "offset": 16,
                "width": 388,
                "frame": "none",
            }),
            window,
            cx,
        );
        cx.notify();

        let cwd = self
            .live
            .get(&addr)
            .and_then(|r| r.get("cwd"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let machine = addr.split_once('/').map(|(m, _)| m.to_owned());
        let mut params = json!({
            "prompt": raw,
            "target": addr,
            "agentKind": "cli",
            "language": if is_zh { "zh-CN" } else { "en" },
        });
        if !cwd.is_empty() {
            params["context"] = json!(format!("cwd={cwd}"));
        }
        if let Some(m) = machine {
            params["on"] = json!(m);
        }
        let core = self.core.clone();
        let raw_for_replace = raw;
        cx.spawn_in(window, async move |this, cx| {
            let res = cx.background_executor().spawn(async move { core.polish_prompt(params) }).await;
            let write_wait: Option<(Duration, String, String, String, Option<String>)> = this
                .update_in(cx, |this, window, cx| {
                    // Respect user cancellation while in-flight.
                    if !this.polish_progress.as_ref().is_some_and(|p| p.id == req_id) {
                        this.polish_inflight.remove(&addr);
                        return None;
                    }
                    let finish = |this: &mut AppWindow, window: &mut Window, cx: &mut Context<AppWindow>| {
                        this.polish_inflight.remove(&addr);
                        let closed_overlay = if this.polish_progress.as_ref().is_some_and(|p| p.id == req_id) {
                            this.polish_progress.take().map(|p| p.overlay_id)
                        } else {
                            None
                        };
                        if let Some(ov_id) = closed_overlay {
                            Self::publish_polish_state(None, 0);
                            this.close_overlay(&ov_id, window, cx);
                        }
                        cx.notify();
                    };
                    let show_toast = |this: &mut AppWindow, title: &str, body: String, level: &str, window: &mut Window, cx: &mut Context<AppWindow>| {
                        let note = json!({ "title": title, "body": body, "level": level });
                        this.open_overlay(
                        mods::new_overlay_id(),
                        json!({ "kind": "toast", "width": 388, "notification": note }),
                        window,
                        cx,
                    );
                    };
                    let val = match res {
                        Ok(v) => v,
                        Err(e) => {
                            finish(this, window, cx);
                            show_toast(
                                this,
                                if is_zh { "AI 润色失败" } else { "AI polish failed" },
                                e.to_string(),
                                "error",
                                window,
                                cx,
                            );
                            return None;
                        }
                    };
                    let used_ai = val.get("usedAi").and_then(Value::as_bool) == Some(true);
                    let polished = val.get("polished").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                    if !used_ai || polished.is_empty() {
                        finish(this, window, cx);
                        let reason = val.get("fallbackReason").and_then(Value::as_str).unwrap_or("");
                        let body = match reason {
                            "ai_not_configured" => if is_zh {
                                "Core AI 尚未配置，请先在「设置 → AI 助手」中启用后再使用润色功能。".to_owned()
                            } else {
                                "Core AI is not configured. Enable it in Settings → AI Assistant first.".to_owned()
                            },
                            "ai_circuit_open" => if is_zh {
                                "Core AI 暂时熔断冷却中，请稍后重试。".to_owned()
                            } else {
                                "Core AI is temporarily cooling down after recent failures.".to_owned()
                            },
                            _ => if is_zh {
                                "AI 润色暂未返回有效结果，请重试。".to_owned()
                            } else {
                                "AI polish returned no changes. Please retry.".to_owned()
                            },
                        };
                        show_toast(
                            this,
                            if is_zh { "AI 润色不可用" } else { "AI polish unavailable" },
                            body,
                            "error",
                            window,
                            cx,
                        );
                        return None;
                    }
                    let Some(view) = this.best_terminal_view(&addr, cx) else {
                        finish(this, window, cx);
                        return None;
                    };
                    if view.read(cx).last_typed_at() != typed_at_before {
                        finish(this, window, cx);
                        show_toast(
                            this,
                            if is_zh { "已跳过替换" } else { "Skipped replacing input" },
                            if is_zh {
                                "检测到你在润色期间修改了输入，已保留你当前的输入内容。".to_owned()
                            } else {
                                "Input changed while polishing; kept your latest text.".to_owned()
                            },
                            "info",
                            window,
                            cx,
                        );
                        return None;
                    }
                    if let Some(p) = this.polish_progress.as_mut().filter(|p| p.id == req_id) {
                        p.stage = PolishStage::Applying;
                        Self::publish_polish_state(Some(p), Self::now_epoch_ms());
                        cx.notify();
                    }
                    let wait = view.update(cx, |v, cx| v.replace_cli_input_in_place(&raw_for_replace, &polished, cx));
                    let summary = val.get("summary").and_then(Value::as_str).unwrap_or("").trim();
                    let summary_opt = (!summary.is_empty()).then(|| summary.to_owned());
                    let body = if !summary.is_empty() {
                        summary.to_owned()
                    } else if is_zh {
                        "已直接写入 CLI 输入框，检查后按 Enter 发送。".to_owned()
                    } else {
                        "Written inline to CLI input — review and press Enter to send.".to_owned()
                    };
                    Some((wait, body, raw_for_replace.clone(), polished, summary_opt))
                })
                .ok()
                .flatten();

            if let Some((wait, body, original, polished, summary)) = write_wait {
                cx.background_executor().timer(wait).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.polish_inflight.remove(&addr);
                    let closed_overlay = if this.polish_progress.as_ref().is_some_and(|p| p.id == req_id) {
                        this.polish_progress.take().map(|p| p.overlay_id)
                    } else {
                        None
                    };
                    if let Some(ov_id) = closed_overlay {
                        Self::publish_polish_state(None, 0);
                        this.close_overlay(&ov_id, window, cx);
                    }
                    let enter_at_after = if let Some(view) = this.best_terminal_view(&addr, cx) {
                        let v = view.read(cx);
                        let enter_at = v.last_enter_at();
                        let handle = v.focus_handle().clone();
                        window.focus(&handle, cx);
                        enter_at
                    } else {
                        None
                    };
                    this.polish_undo.insert(
                        addr.clone(),
                        PolishUndo {
                            original,
                            polished,
                            summary,
                            created_at_ms: Self::now_epoch_ms(),
                            enter_at_after,
                        },
                    );
                    Self::publish_polish_undo(&this.polish_undo);
                    let note = json!({
                        "title": if is_zh { "✨ 已润色输入" } else { "✨ Input polished" },
                        "body": body,
                        "level": "info",
                        "timeout": 8000,
                        "actionLabel": if is_zh { "↩ 反悔恢复" } else { "↩ Undo" },
                        "actionTooltip": if is_zh {
                            "撤销本次润色并恢复润色前的内容"
                        } else {
                            "Undo last polish and restore original input"
                        },
                        "buttonAction": {
                            "name": "prompt.polish_undo",
                            "args": { "terminal": addr },
                        },
                    });
                    this.open_overlay(
                        mods::new_overlay_id(),
                        json!({ "kind": "toast", "width": 388, "notification": note }),
                        window,
                        cx,
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Reverts the last in-place CLI prompt polish for `addr` and restores the pre-polish input.
    pub(super) fn undo_cli_polish_in_place(&mut self, addr: String, window: &mut Window, cx: &mut Context<Self>) {
        let is_zh = self.person.language == settings::Language::ZhCn;
        if self.polish_inflight.contains(&addr) {
            return;
        }
        let Some(entry) = self.polish_undo.get(&addr).cloned() else {
            let note = json!({
                "title": if is_zh { "暂无可恢复的润色记录" } else { "Nothing to undo" },
                "body": if is_zh {
                    "当前终端没有可反悔恢复的上次润色内容。"
                } else {
                    "No recent prompt polish to undo in this terminal."
                },
                "level": "info",
            });
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": note }), window, cx);
            return;
        };
        let Some(view) = self.best_terminal_view(&addr, cx) else {
            self.polish_undo.remove(&addr);
            Self::publish_polish_undo(&self.polish_undo);
            return;
        };
        if view.read(cx).last_enter_at() != entry.enter_at_after {
            self.polish_undo.remove(&addr);
            Self::publish_polish_undo(&self.polish_undo);
            let note = json!({
                "title": if is_zh { "无法反悔恢复" } else { "Cannot undo polish" },
                "body": if is_zh {
                    "检测到润色后的内容已发送，无法再撤销恢复。"
                } else {
                    "The polished prompt was already submitted."
                },
                "level": "info",
            });
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": note }), window, cx);
            cx.notify();
            return;
        }

        self.polish_undo.remove(&addr);
        Self::publish_polish_undo(&self.polish_undo);
        self.polish_inflight.insert(addr.clone());

        let current_text = view
            .read(cx)
            .cli_input_draft()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| entry.polished.clone());
        let wait = view.update(cx, |v, cx| v.replace_cli_input_in_place(&current_text, &entry.original, cx));
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.polish_inflight.remove(&addr);
                if let Some(view) = this.best_terminal_view(&addr, cx) {
                    let handle = view.read(cx).focus_handle().clone();
                    window.focus(&handle, cx);
                }
                let note = json!({
                    "title": if is_zh { "↩ 已反悔恢复" } else { "↩ Restored original input" },
                    "body": if is_zh {
                        "已撤销本次润色并恢复润色前的内容。"
                    } else {
                        "Reverted the last polish and restored your original prompt."
                    },
                    "level": "info",
                });
                this.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": note }), window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn publish_predict_state(session: Option<&PredictSession>) {
        match session {
            Some(s) => {
                mods::set_shared("predict.active".into(), json!(s.addr));
                let items: Vec<Value> = s
                    .suggestions
                    .iter()
                    .map(|it| json!({ "label": it.label, "text": it.text, "kind": it.kind }))
                    .collect();
                mods::set_shared(
                    "predict.state".into(),
                    json!({
                        "id": s.id,
                        "addr": s.addr,
                        "title": s.title,
                        "mode": s.mode,
                        "draft": s.raw_draft,
                        "startedAtMs": s.started_at_ms,
                        "stage": match s.stage {
                            PredictStage::Predicting => "predicting",
                            PredictStage::Ready => "ready",
                        },
                        "selected": s.selected,
                        "suggestions": items,
                    }),
                );
            }
            None => {
                mods::set_shared("predict.active".into(), Value::Null);
                mods::set_shared("predict.state".into(), Value::Null);
            }
        }
    }

    pub(super) fn cancel_predict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prev) = self.predict_session.take() else {
            return;
        };
        self.predict_inflight.remove(&prev.addr);
        Self::publish_predict_state(None);
        self.close_overlay(&prev.overlay_id, window, cx);
        if let Some(view) = self.best_terminal_view(&prev.addr, cx) {
            let handle = view.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    pub(super) fn select_cli_prediction(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(sess) = self.predict_session.as_mut() else {
            return;
        };
        if sess.stage != PredictStage::Ready || sess.suggestions.is_empty() {
            return;
        }
        let next = index.min(sess.suggestions.len() - 1);
        if sess.selected != next {
            sess.selected = next;
            Self::publish_predict_state(Some(sess));
            cx.notify();
        }
    }

    pub(super) fn step_cli_prediction(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(sess) = self.predict_session.as_mut() else {
            return;
        };
        let len = sess.suggestions.len();
        if sess.stage != PredictStage::Ready || len == 0 {
            return;
        }
        let next = ((sess.selected as isize + delta).rem_euclid(len as isize)) as usize;
        if sess.selected != next {
            sess.selected = next;
            Self::publish_predict_state(Some(sess));
            cx.notify();
        }
    }

    /// Predicts contextual follow-up prompts or inline completions for a live CLI PTY terminal
    /// and presents them in a focused bottom popup (`mods/prompt-predict`) so keyboard navigation
    /// never collides with native CLI shortcuts (such as Claude Code / Codex Tab completion).
    pub(super) fn predict_cli_terminal(&mut self, addr: String, bypass_cache: bool, window: &mut Window, cx: &mut Context<Self>) {
        let is_zh = self.person.language == settings::Language::ZhCn;
        if self.polish_inflight.contains(&addr) {
            return;
        }
        let Some(view) = self.best_terminal_view(&addr, cx) else {
            return;
        };
        if let Some(prev) = self.predict_session.take() {
            self.predict_inflight.remove(&prev.addr);
            Self::publish_predict_state(None);
            self.close_overlay(&prev.overlay_id, window, cx);
        }

        let (raw_draft, typed_at_before) = {
            let v = view.read(cx);
            (v.cli_input_draft().unwrap_or_default(), v.last_typed_at())
        };
        let mode = if raw_draft.trim().is_empty() { "next_turn" } else { "complete" }.to_owned();
        let title = self
            .live
            .get(&addr)
            .and_then(|r| {
                r.get("semantic_title")
                    .or_else(|| r.get("name"))
                    .or_else(|| r.get("program").and_then(|p| p.get("name")))
                    .and_then(Value::as_str)
            })
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| addr.clone());

        self.predict_inflight.insert(addr.clone());
        self.predict_seq = self.predict_seq.wrapping_add(1);
        let req_id = self.predict_seq;
        let now_ms = Self::now_epoch_ms();
        let overlay_id = mods::new_overlay_id();
        let session = PredictSession {
            id: req_id,
            addr: addr.clone(),
            overlay_id: overlay_id.clone(),
            title,
            mode,
            raw_draft: raw_draft.clone(),
            typed_at_before,
            started_at_ms: now_ms,
            stage: PredictStage::Predicting,
            suggestions: Vec::new(),
            selected: 0,
        };
        Self::publish_predict_state(Some(&session));
        self.predict_session = Some(session);
        self.open_overlay(
            overlay_id,
            json!({
                "kind": "popup",
                "mod": "prompt-predict",
                "at": "bottom",
                "offset": 18,
                "width": 540,
                "frame": "none",
            }),
            window,
            cx,
        );
        cx.notify();

        let cwd = self
            .live
            .get(&addr)
            .and_then(|r| r.get("cwd"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let machine = addr.split_once('/').map(|(m, _)| m.to_owned());
        let mut params = json!({
            "target": addr,
            "agentKind": "cli",
            "language": if is_zh { "zh-CN" } else { "en" },
            "maxSuggestions": 3,
        });
        if !raw_draft.trim().is_empty() {
            params["draft"] = json!(raw_draft);
        }
        if bypass_cache {
            params["bypassCache"] = json!(true);
        }
        if !cwd.is_empty() {
            params["context"] = json!(format!("cwd={cwd}"));
        }
        if let Some(m) = machine {
            params["on"] = json!(m);
        }
        let core = self.core.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx.background_executor().spawn(async move { core.predict_prompt(params) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.predict_session.as_ref().is_some_and(|s| s.id == req_id) {
                    this.predict_inflight.remove(&addr);
                    return;
                }
                let show_err = |this: &mut AppWindow, title: &str, body: String, window: &mut Window, cx: &mut Context<AppWindow>| {
                    this.cancel_predict(window, cx);
                    let note = json!({ "title": title, "body": body, "level": "error" });
                    this.open_overlay(
                        mods::new_overlay_id(),
                        json!({ "kind": "toast", "width": 388, "notification": note }),
                        window,
                        cx,
                    );
                };
                let val = match res {
                    Ok(v) => v,
                    Err(e) => {
                        show_err(
                            this,
                            if is_zh { "AI 预测失败" } else { "AI prediction failed" },
                            e.to_string(),
                            window,
                            cx,
                        );
                        return;
                    }
                };
                this.predict_inflight.remove(&addr);
                let used_ai = val.get("usedAi").and_then(Value::as_bool) == Some(true);
                let parsed_items: Vec<PredictSuggestion> = val
                    .get("suggestions")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                let text = item.get("text").and_then(Value::as_str)?.trim();
                                if text.is_empty() {
                                    return None;
                                }
                                let label = item.get("label").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                                let kind = item.get("kind").and_then(Value::as_str).unwrap_or("next").trim().to_owned();
                                Some(PredictSuggestion { label, text: text.to_owned(), kind })
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                if !used_ai || parsed_items.is_empty() {
                    let reason = val.get("fallbackReason").and_then(Value::as_str).unwrap_or("");
                    let body = match reason {
                        "ai_not_configured" => if is_zh {
                            "Core AI 尚未配置，请先在「设置 → AI 助手」中启用后再使用预测功能。".to_owned()
                        } else {
                            "Core AI is not configured. Enable it in Settings → AI Assistant first.".to_owned()
                        },
                        "ai_circuit_open" => if is_zh {
                            "Core AI 暂时熔断冷却中，请稍后重试。".to_owned()
                        } else {
                            "Core AI is temporarily cooling down after recent failures.".to_owned()
                        },
                        _ => if is_zh {
                            "AI 预测暂未返回可用建议，请重试。".to_owned()
                        } else {
                            "AI prediction returned no usable suggestions. Please retry.".to_owned()
                        },
                    };
                    show_err(
                        this,
                        if is_zh { "AI 预测不可用" } else { "AI prediction unavailable" },
                        body,
                        window,
                        cx,
                    );
                    return;
                }

                if let Some(sess) = this.predict_session.as_mut().filter(|s| s.id == req_id) {
                    if let Some(m) = val.get("mode").and_then(Value::as_str) {
                        sess.mode = m.to_owned();
                    }
                    sess.suggestions = parsed_items;
                    sess.selected = 0;
                    sess.stage = PredictStage::Ready;
                    Self::publish_predict_state(Some(sess));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Inserts the selected predicted prompt into the target CLI terminal input box,
    /// closes the prediction popup, restores focus, and records an undo snapshot (`Ctrl+Alt+U`).
    pub(super) fn apply_cli_prediction(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let is_zh = self.person.language == settings::Language::ZhCn;
        let Some(mut sess) = self.predict_session.take() else {
            return;
        };
        if sess.stage != PredictStage::Ready || sess.suggestions.is_empty() {
            self.predict_session = Some(sess);
            return;
        }
        let idx = index.unwrap_or(sess.selected).min(sess.suggestions.len() - 1);
        let chosen = sess.suggestions[idx].clone();
        let addr = sess.addr.clone();
        self.predict_inflight.remove(&addr);
        Self::publish_predict_state(None);
        self.close_overlay(&sess.overlay_id, window, cx);

        let Some(view) = self.best_terminal_view(&addr, cx) else {
            return;
        };
        let handle = view.read(cx).focus_handle().clone();
        window.focus(&handle, cx);

        if view.read(cx).last_typed_at() != sess.typed_at_before {
            let note = json!({
                "title": if is_zh { "已跳过写入预测" } else { "Skipped inserting prediction" },
                "body": if is_zh {
                    "检测到你在预测期间修改了输入，已保留你当前手打的内容。".to_owned()
                } else {
                    "Input changed while predicting; kept your latest text.".to_owned()
                },
                "level": "info",
            });
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "width": 388, "notification": note }), window, cx);
            return;
        }

        let raw_draft = std::mem::take(&mut sess.raw_draft);
        let selected_text = chosen.text;
        let wait = if raw_draft.trim().is_empty() {
            view.update(cx, |v, cx| v.insert_cli_input_inline(&selected_text, &selected_text, cx))
        } else if let Some(suffix) = selected_text.strip_prefix(&raw_draft) {
            if suffix.is_empty() {
                Duration::from_millis(0)
            } else {
                view.update(cx, |v, cx| v.insert_cli_input_inline(suffix, &selected_text, cx))
            }
        } else {
            view.update(cx, |v, cx| v.replace_cli_input_in_place(&raw_draft, &selected_text, cx))
        };

        self.polish_inflight.insert(addr.clone());
        let label_opt = (!chosen.label.is_empty()).then_some(chosen.label);
        cx.spawn_in(window, async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.polish_inflight.remove(&addr);
                let enter_at_after = if let Some(view) = this.best_terminal_view(&addr, cx) {
                    let v = view.read(cx);
                    let enter_at = v.last_enter_at();
                    let handle = v.focus_handle().clone();
                    window.focus(&handle, cx);
                    enter_at
                } else {
                    None
                };
                this.polish_undo.insert(
                    addr.clone(),
                    PolishUndo {
                        original: raw_draft,
                        polished: selected_text,
                        summary: label_opt,
                        created_at_ms: Self::now_epoch_ms(),
                        enter_at_after,
                    },
                );
                Self::publish_polish_undo(&this.polish_undo);
                cx.notify();
            });
        })
        .detach();
    }
}
