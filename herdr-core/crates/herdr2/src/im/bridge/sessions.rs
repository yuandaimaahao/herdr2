#[allow(unused_imports)]
use super::*;

impl ConversationBridge {
    pub(super) fn collect_sessions(&self) -> Vec<SessionEntry> {
        self.collect_sessions_with_options(false)
    }

    pub(super) fn collect_sessions_with_options(&self, include_finished: bool) -> Vec<SessionEntry> {
        let app_trash_map = load_app_trash_map(&self.core.paths.config);
        let st = self.core.lock();
        let mut regular_out = Vec::new();
        let mut trashed_out = Vec::new();
        let mut seen_addrs = std::collections::HashSet::new();

        let mut agents: Vec<_> = st
            .reg
            .agents
            .values()
            .filter(|a| {
                let is_trashed = parse_trashed_label(&a.labels).is_some()
                    || (!a.is_live() && app_trash_map.contains_key(&a.address));
                a.is_live() || is_trashed || include_finished
            })
            .collect();
        agents.sort_by(|a, b| b.is_live().cmp(&a.is_live()).then_with(|| b.created_ms.cmp(&a.created_ms)));
        let max_finished_per_kind = 10usize;
        let mut finished_agents = 0usize;
        for a in agents {
            let live = a.is_live();
            let label_trashed = parse_trashed_label(&a.labels);
            let is_trashed = label_trashed.is_some() || (!live && app_trash_map.contains_key(&a.address));
            if !live && !is_trashed {
                if finished_agents >= max_finished_per_kind {
                    continue;
                }
                finished_agents += 1;
            }
            seen_addrs.insert(a.address.clone());
            let status = if live {
                a.status.as_ref().map_or("idle", |s| s.state.as_str()).to_string()
            } else {
                "finished".to_string()
            };
            let status_detail = if live {
                a.status.as_ref().and_then(|s| {
                    if !s.msg.trim().is_empty() { Some(s.msg.trim().to_string()) } else { s.kind.clone() }
                })
            } else {
                a.reason.clone()
            };
            let preset = a.agent.clone().or_else(|| a.argv.first().cloned()).unwrap_or_else(|| "acp".into());
            let aid = a.id();
            let entries = st.transcripts.get(&aid).map(|t| t.entries().to_vec()).unwrap_or_else(|| {
                crate::transcript::load(&self.core.paths.state, &a.address)
                    .map(|t| t.entries().to_vec())
                    .unwrap_or_default()
            });
            let completed_tasks = extract_completed_tasks_from_entries(&entries, a.turn, &status);
            let summary = a
                .micro_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| a.semantic_title.as_deref().filter(|s| !s.trim().is_empty()))
                .map(String::from);
            let name = a
                .labels
                .get("herdr.name")
                .or(a.name.as_ref())
                .or_else(|| is_trashed.then(|| a.labels.get("herdr.trash_name")).flatten())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && *s != "headless" && *s != a.address)
                .map(String::from);
            let mut entry = SessionEntry {
                address: a.address.clone(),
                name,
                is_pty: false,
                cwd: a.cwd.clone(),
                status,
                status_detail,
                preset_or_prog: preset,
                completed_turns: a.turn,
                completed_tasks,
                summary,
                is_live: live,
                is_trashed,
                trashed_at: label_trashed,
            };
            if is_trashed && let Some(snap) = app_trash_map.get(&entry.address) {
                backfill_from_app_trash(&mut entry, snap);
            }
            if is_trashed {
                trashed_out.push(entry);
            } else {
                regular_out.push(entry);
            }
        }

        let mut terms: Vec<_> = st
            .pty_reg
            .terminals
            .values()
            .filter(|t| {
                let is_trashed = parse_trashed_label(&t.labels).is_some()
                    || (!t.is_live() && app_trash_map.contains_key(&t.address));
                t.is_live() || is_trashed || include_finished
            })
            .collect();
        terms.sort_by(|a, b| b.is_live().cmp(&a.is_live()).then_with(|| b.created_ms.cmp(&a.created_ms)));
        let mut finished_terms = 0usize;
        for t in terms {
            let live = t.is_live();
            let label_trashed = parse_trashed_label(&t.labels);
            let is_trashed = label_trashed.is_some() || (!live && app_trash_map.contains_key(&t.address));
            if !live && !is_trashed {
                if finished_terms >= max_finished_per_kind {
                    continue;
                }
                finished_terms += 1;
            }
            seen_addrs.insert(t.address.clone());
            let status = if live {
                t.status.as_ref().map_or("idle", |s| s.state.as_str()).to_string()
            } else {
                "finished".to_string()
            };
            let status_detail = if live {
                t.status.as_ref().and_then(|s| {
                    if !s.msg.trim().is_empty() { Some(s.msg.trim().to_string()) } else { s.kind.clone() }
                })
            } else {
                t.reason.clone()
            };
            let prog = t
                .foreground
                .as_ref()
                .filter(|f| crate::foreground::is_cli_foreground(f))
                .and_then(|f| f.argv.first().or(Some(&f.name)).cloned())
                .or_else(|| {
                    t.saved_cli.as_ref().map(|sc| sc.cli_argv.first().cloned().unwrap_or_else(|| sc.kind.clone()))
                })
                .or_else(|| crate::pty_adapters::unwrap_shell_cli_argv(&t.argv).into_iter().next())
                .or_else(|| t.argv.first().cloned())
                .unwrap_or_else(|| "shell".into());
            let cwd = t.reported_cwd.clone().or_else(|| t.last_cwd.clone()).unwrap_or_else(|| t.cwd.clone());
            let tid = t.id();
            let completed_tasks = st
                .pty_prompts
                .get(&tid)
                .map(|prompts| extract_completed_tasks_from_pty_prompts(prompts, t.turn, &status))
                .unwrap_or_default();
            let summary = t
                .micro_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| t.semantic_title.as_deref().filter(|s| !s.trim().is_empty()))
                .map(String::from);
            let name = t
                .labels
                .get("herdr.name")
                .or(t.name.as_ref())
                .or_else(|| is_trashed.then(|| t.labels.get("herdr.trash_name")).flatten())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && *s != "headless" && *s != t.address)
                .map(String::from);
            let mut entry = SessionEntry {
                address: t.address.clone(),
                name,
                is_pty: true,
                cwd,
                status,
                status_detail,
                preset_or_prog: prog,
                completed_turns: t.turn,
                completed_tasks,
                summary,
                is_live: live,
                is_trashed,
                trashed_at: label_trashed,
            };
            if is_trashed && let Some(snap) = app_trash_map.get(&entry.address) {
                backfill_from_app_trash(&mut entry, snap);
            }
            if is_trashed {
                trashed_out.push(entry);
            } else {
                regular_out.push(entry);
            }
        }

        // Include mirrored remote ACP agents & terminals so `/agents`, `/use`, `/send`, and `default_machine` work seamlessly.
        for mirror in st.mirrors.values() {
            for rec in mirror.values() {
                let Some(address) = rec["address"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let live = rec["state"].as_str() == Some("live");
                let label_trashed = parse_trashed_value(rec);
                let is_trashed = label_trashed.is_some() || (!live && app_trash_map.contains_key(address));
                if !live && !is_trashed && !include_finished {
                    continue;
                }
                seen_addrs.insert(address.to_string());
                let status = if live {
                    rec["status"]["state"].as_str().unwrap_or("idle").to_string()
                } else {
                    "finished".to_string()
                };
                let status_detail = if live {
                    rec["status"]["msg"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| rec["status"]["kind"].as_str())
                        .map(String::from)
                } else {
                    rec["reason"].as_str().map(String::from)
                };
                let preset = rec["agent"]
                    .as_str()
                    .or_else(|| rec["argv"].as_array().and_then(|a| a.first()).and_then(Value::as_str))
                    .unwrap_or("acp")
                    .to_string();
                let cwd = rec["cwd"].as_str().unwrap_or("").to_string();
                let summary = rec["micro_summary"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| rec["semantic_title"].as_str().filter(|s| !s.trim().is_empty()))
                    .map(String::from);
                let name = rec
                    .pointer("/labels/herdr.name")
                    .and_then(Value::as_str)
                    .or_else(|| rec["name"].as_str())
                    .or_else(|| {
                        is_trashed.then(|| rec.pointer("/labels/herdr.trash_name").and_then(Value::as_str)).flatten()
                    })
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "headless" && *s != address)
                    .map(String::from);
                let mut entry = SessionEntry {
                    address: address.to_string(),
                    name,
                    is_pty: false,
                    cwd,
                    status,
                    status_detail,
                    preset_or_prog: preset,
                    completed_turns: rec["turn"].as_u64().unwrap_or(0),
                    completed_tasks: Vec::new(),
                    summary,
                    is_live: live,
                    is_trashed,
                    trashed_at: label_trashed,
                };
                if is_trashed && let Some(snap) = app_trash_map.get(address) {
                    backfill_from_app_trash(&mut entry, snap);
                }
                if is_trashed {
                    trashed_out.push(entry);
                } else {
                    regular_out.push(entry);
                }
            }
        }
        for mirror in st.terminal_mirrors.values() {
            for rec in mirror.values() {
                let Some(address) = rec["address"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let live = rec["state"].as_str() == Some("live");
                let label_trashed = parse_trashed_value(rec);
                let is_trashed = label_trashed.is_some() || (!live && app_trash_map.contains_key(address));
                if !live && !is_trashed && !include_finished {
                    continue;
                }
                seen_addrs.insert(address.to_string());
                let status = if live {
                    rec["status"]["state"].as_str().unwrap_or("idle").to_string()
                } else {
                    "finished".to_string()
                };
                let status_detail = if live {
                    rec["status"]["msg"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| rec["status"]["kind"].as_str())
                        .map(String::from)
                } else {
                    rec["reason"].as_str().map(String::from)
                };
                let raw_argv: Vec<String> = rec["argv"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                let prog = crate::pty_adapters::unwrap_shell_cli_argv(&raw_argv)
                    .into_iter()
                    .next()
                    .or_else(|| raw_argv.into_iter().next())
                    .unwrap_or_else(|| "shell".into());
                let cwd = rec["reported_cwd"]
                    .as_str()
                    .or_else(|| rec["last_cwd"].as_str())
                    .or_else(|| rec["cwd"].as_str())
                    .unwrap_or("")
                    .to_string();
                let summary = rec["micro_summary"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| rec["semantic_title"].as_str().filter(|s| !s.trim().is_empty()))
                    .map(String::from);
                let name = rec
                    .pointer("/labels/herdr.name")
                    .and_then(Value::as_str)
                    .or_else(|| rec["name"].as_str())
                    .or_else(|| {
                        is_trashed.then(|| rec.pointer("/labels/herdr.trash_name").and_then(Value::as_str)).flatten()
                    })
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "headless" && *s != address)
                    .map(String::from);
                let mut entry = SessionEntry {
                    address: address.to_string(),
                    name,
                    is_pty: true,
                    cwd,
                    status,
                    status_detail,
                    preset_or_prog: prog,
                    completed_turns: rec["turn"].as_u64().unwrap_or(0),
                    completed_tasks: Vec::new(),
                    summary,
                    is_live: live,
                    is_trashed,
                    trashed_at: label_trashed,
                };
                if is_trashed && let Some(snap) = app_trash_map.get(address) {
                    backfill_from_app_trash(&mut entry, snap);
                }
                if is_trashed {
                    trashed_out.push(entry);
                } else {
                    regular_out.push(entry);
                }
            }
        }
        drop(st);

        // Include any Recycle Bin snapshots persisted in `herdr2-app/shared.json` (`agents.trash`)
        // whose Core records were already pruned or reside on an offline remote host.
        for (addr, snap) in &app_trash_map {
            if !seen_addrs.contains(addr)
                && let Some(entry) = session_entry_from_app_trash(snap)
            {
                trashed_out.push(entry);
            }
        }
        trashed_out.sort_by(|a, b| {
            b.is_live
                .cmp(&a.is_live)
                .then_with(|| b.trashed_at.unwrap_or(0).cmp(&a.trashed_at.unwrap_or(0)))
                .then_with(|| a.address.cmp(&b.address))
        });
        trashed_out.truncate(30);
        regular_out.extend(trashed_out);
        regular_out
    }

    pub(super) fn all_workspaces(&self) -> Vec<String> {
        let mut set = Vec::new();
        for w in self.host.workspaces() {
            if !set.contains(&w) {
                set.push(w);
            }
        }
        let st = self.core.lock();
        for a in st.reg.agents.values() {
            if !a.cwd.is_empty() && !set.contains(&a.cwd) {
                set.push(a.cwd.clone());
            }
        }
        for t in st.pty_reg.terminals.values() {
            if !t.cwd.is_empty() && !set.contains(&t.cwd) {
                set.push(t.cwd.clone());
            }
        }
        set
    }

    pub(super) fn render_workspaces(&self) -> String {
        let ws = self.all_workspaces();
        if ws.is_empty() {
            return "## 🗂️ 工作区列表\n\n> 暂无工作区，发送 `/addworkspace <绝对路径>` 注册项目目录。".into();
        }
        let mut lines = vec![
            format!("## 🗂️ 可用工作区（共 {} 个）", ws.len()),
            "> 使用 `/new <提示词> @序号` 在指定工作区启动会话。".into(),
            String::new(),
        ];
        for (i, w) in ws.iter().enumerate() {
            let name = Path::new(w).file_name().and_then(|s| s.to_str()).unwrap_or(w);
            lines.push(format!("- **@{}** · **{name}** · `{w}`", i + 1));
        }
        lines.join("\n")
    }

    pub(super) fn render_status(&self, cfg: &ImAccountConfig, peer_id: &str) -> String {
        let uptime_s = self.core.started.elapsed().as_secs();
        let (live_agents, live_terms) = {
            let st = self.core.lock();
            (
                st.reg.agents.values().filter(|a| a.is_live() && parse_trashed_label(&a.labels).is_none()).count(),
                st.pty_reg
                    .terminals
                    .values()
                    .filter(|t| t.is_live() && parse_trashed_label(&t.labels).is_none())
                    .count(),
            )
        };
        let mut lines = vec![
            "## 📊 Herdr2 状态看板".to_string(),
            format!("- **主机**：`{}`（运行时长 {}m {}s）", self.core.info.name, uptime_s / 60, uptime_s % 60),
            format!("- **在线会话**：{live_agents} 个 ACP 智能体 · {live_terms} 个 PTY 终端"),
            format!("- **IM 机器人**：{}（`{}`）", cfg.name, cfg.platform.as_str()),
            format!(
                "- **默认执行**：模式 `{}`{} · 主机 `{}` · Agent `{}` · 模型 `{}` · 思考强度 `{}`",
                if cfg.is_cli_mode() { "CLI (PTY)" } else { "ACP" },
                if cfg.is_cli_mode() {
                    format!("（输出 `{}`）", cfg.effective_cli_output_mode())
                } else {
                    String::new()
                },
                cfg.default_machine.as_deref().unwrap_or("本机"),
                cfg.default_preset.as_deref().unwrap_or("自动"),
                cfg.default_model.as_deref().unwrap_or("默认"),
                if cfg.default_model.as_deref().is_some_and(crate::acp::model_has_embedded_effort) {
                    "随模型"
                } else {
                    cfg.default_effort.as_deref().unwrap_or("默认")
                },
            ),
        ];
        if let Some(cwd) = &cfg.default_cwd {
            lines.push(format!("- **默认工作区**：`{cwd}`"));
        }
        if let Some(target) = self.host.active_target(&cfg.id, peer_id) {
            let st = self.core.lock();
            match parse_target_kind(&target) {
                Some((None, TargetKey::Agent(aid))) => {
                    if let Some(a) = st.reg.agents.get(&aid) {
                        lines.push(String::new());
                        lines.push(format!("### 🤖 当前绑定：`{target}`"));
                        lines.push(format!(
                            "- **状态**：`{}` · 第 {} 轮",
                            a.status.as_ref().map_or("idle", |s| s.state.as_str()),
                            a.turn
                        ));
                        if let Some(p) = &a.agent {
                            lines.push(format!("- **Preset**：`{p}`"));
                        }
                        if let Some(m) = &a.model {
                            lines.push(format!("- **模型**：`{m}`"));
                        }
                        lines.push(format!("- **工作区**：`{}`", a.cwd));
                    }
                }
                Some((Some(_), TargetKey::Agent(_))) => {
                    drop(st);
                    if let Some(rec) = self.lookup_mirror_agent(&target) {
                        lines.push(String::new());
                        lines.push(format!("### 🤖 当前绑定：`{target}`"));
                        lines.push(format!(
                            "- **状态**：`{}` · 第 {} 轮",
                            rec["status"]["state"].as_str().unwrap_or("idle"),
                            rec["turn"].as_u64().unwrap_or(0)
                        ));
                        if let Some(p) = rec["agent"].as_str() {
                            lines.push(format!("- **Preset**：`{p}`"));
                        }
                        if let Some(m) = rec["model"].as_str() {
                            lines.push(format!("- **模型**：`{m}`"));
                        }
                        if let Some(cwd) = rec["cwd"].as_str() {
                            lines.push(format!("- **工作区**：`{cwd}`"));
                        }
                    }
                }
                Some((None, TargetKey::Terminal(tid))) => {
                    if let Some(t) = st.pty_reg.terminals.get(&tid) {
                        lines.push(String::new());
                        lines.push(format!("### 🖥️ 当前绑定：`{target}`"));
                        lines.push(format!("- **状态**：`{}`", t.status.as_ref().map_or("idle", |s| s.state.as_str())));
                        lines.push(format!("- **工作区**：`{}`", t.cwd));
                    }
                }
                Some((Some(_), TargetKey::Terminal(_))) => {
                    drop(st);
                    if let Some(rec) = self.lookup_mirror_terminal(&target) {
                        lines.push(String::new());
                        lines.push(format!("### 🖥️ 当前绑定：`{target}`"));
                        lines.push(format!("- **状态**：`{}`", rec["status"]["state"].as_str().unwrap_or("idle")));
                        if let Some(cwd) = rec["cwd"].as_str() {
                            lines.push(format!("- **工作区**：`{cwd}`"));
                        }
                    }
                }
                None => {}
            }
        } else {
            lines.push("- **当前绑定**：无（发送 `/sessions` 选择或 `/new <提示词>` 新建）".into());
        }
        lines.join("\n")
    }

    pub(super) fn lookup_mirror_agent(&self, addr: &str) -> Option<Value> {
        let st = self.core.lock();
        for mirror in st.mirrors.values() {
            if let Some(v) = mirror.get(addr) {
                return Some(v.clone());
            }
            if let Some(v) = mirror.values().find(|v| v["address"].as_str() == Some(addr)) {
                return Some(v.clone());
            }
        }
        None
    }

    pub(super) fn lookup_mirror_terminal(&self, addr: &str) -> Option<Value> {
        let st = self.core.lock();
        for mirror in st.terminal_mirrors.values() {
            if let Some(v) = mirror.get(addr) {
                return Some(v.clone());
            }
            if let Some(v) = mirror.values().find(|v| v["address"].as_str() == Some(addr)) {
                return Some(v.clone());
            }
        }
        None
    }

    pub(super) fn lookup_agent_pending(
        &self,
        agent_addr: &str,
    ) -> Option<(
        String,
        String,
        Option<crate::permissions::PublicPermission>,
        Option<crate::permissions::PublicQuestion>,
    )> {
        if let Some((None, TargetKey::Agent(aid))) = parse_target_kind(agent_addr) {
            let st = self.core.lock();
            let a = st.reg.agents.get(&aid)?;
            let label =
                format!("{} · {}", Path::new(&a.cwd).file_name().and_then(|s| s.to_str()).unwrap_or(&a.cwd), a.address);
            return Some((a.address.clone(), label, a.pending_permission.clone(), a.pending_question.clone()));
        }
        let rec = self.lookup_mirror_agent(agent_addr)?;
        let addr = rec["address"].as_str().unwrap_or(agent_addr).to_string();
        let cwd = rec["cwd"].as_str().unwrap_or("");
        let label = format!("{} · {}", Path::new(cwd).file_name().and_then(|s| s.to_str()).unwrap_or(cwd), addr);
        let perm: Option<crate::permissions::PublicPermission> =
            rec.get("pending_permission").and_then(|v| serde_json::from_value(v.clone()).ok());
        let q: Option<crate::permissions::PublicQuestion> =
            rec.get("pending_question").and_then(|v| serde_json::from_value(v.clone()).ok());
        Some((addr, label, perm, q))
    }

    pub(super) fn is_target_live(&self, addr: &str) -> bool {
        match parse_target_kind(addr) {
            Some((None, TargetKey::Agent(aid))) => self
                .core
                .lock()
                .reg
                .agents
                .get(&aid)
                .is_some_and(|a| a.is_live() && parse_trashed_label(&a.labels).is_none()),
            Some((None, TargetKey::Terminal(tid))) => self
                .core
                .lock()
                .pty_reg
                .terminals
                .get(&tid)
                .is_some_and(|t| t.is_live() && parse_trashed_label(&t.labels).is_none()),
            Some((Some(_), TargetKey::Agent(_))) => self
                .lookup_mirror_agent(addr)
                .is_some_and(|v| v["state"].as_str() == Some("live") && parse_trashed_value(&v).is_none()),
            Some((Some(_), TargetKey::Terminal(_))) => self
                .lookup_mirror_terminal(addr)
                .is_some_and(|v| v["state"].as_str() == Some("live") && parse_trashed_value(&v).is_none()),
            None => false,
        }
    }

    pub(super) async fn restore_trashed_target(&self, chosen: &SessionEntry) -> SessionEntry {
        let addr = &chosen.address;
        let trash_space = match parse_target_kind(addr) {
            Some((None, TargetKey::Agent(aid))) => {
                self.core.lock().reg.agents.get(&aid).and_then(|a| a.labels.get("herdr.trash_space").cloned())
            }
            Some((None, TargetKey::Terminal(tid))) => {
                self.core.lock().pty_reg.terminals.get(&tid).and_then(|t| t.labels.get("herdr.trash_space").cloned())
            }
            Some((Some(_), TargetKey::Agent(_))) => self
                .lookup_mirror_agent(addr)
                .and_then(|v| v.pointer("/labels/herdr.trash_space").and_then(Value::as_str).map(String::from)),
            Some((Some(_), TargetKey::Terminal(_))) => self
                .lookup_mirror_terminal(addr)
                .and_then(|v| v.pointer("/labels/herdr.trash_space").and_then(Value::as_str).map(String::from)),
            None => None,
        };
        let mut labels = json!({
            "herdr.parked": "",
            "herdr.trashed": "",
            "herdr.trash_space": "",
            "herdr.trash_name": "",
        });
        if let Some(sp) = trash_space.filter(|s| !s.trim().is_empty()) {
            labels["herdr.space"] = json!(sp);
            labels["herdr.owner_space"] = json!(sp);
        }
        match parse_target_kind(addr) {
            Some((_, TargetKey::Agent(_))) => {
                let _ = self.call_rpc("agent.label", json!({ "agent": addr, "labels": labels })).await;
                let _ = self.call_rpc("agent.keep", json!({ "agent": addr, "keep": true })).await;
            }
            Some((_, TargetKey::Terminal(_))) => {
                let _ = self.call_rpc("terminal.label", json!({ "terminal": addr, "labels": labels })).await;
                let _ = self.call_rpc("terminal.keep", json!({ "terminal": addr, "keep": true })).await;
            }
            None => {}
        }
        let mut restored = chosen.clone();
        restored.is_trashed = false;
        restored.trashed_at = None;
        restored
    }

    pub(super) fn target_preset_or_prog(&self, addr: &str) -> Option<String> {
        match parse_target_kind(addr) {
            Some((None, TargetKey::Agent(aid))) => self
                .core
                .lock()
                .reg
                .agents
                .get(&aid)
                .map(|a| a.agent.clone().or_else(|| a.argv.first().cloned()).unwrap_or_else(|| "acp".into())),
            Some((None, TargetKey::Terminal(tid))) => self
                .core
                .lock()
                .pty_reg
                .terminals
                .get(&tid)
                .map(|t| t.argv.first().cloned().unwrap_or_else(|| "shell".into())),
            Some((Some(_), TargetKey::Agent(_))) => self.lookup_mirror_agent(addr).map(|rec| {
                rec["agent"]
                    .as_str()
                    .or_else(|| rec["argv"].as_array().and_then(|a| a.first()).and_then(Value::as_str))
                    .unwrap_or("acp")
                    .to_string()
            }),
            Some((Some(_), TargetKey::Terminal(_))) => self.lookup_mirror_terminal(addr).map(|rec| {
                rec["argv"].as_array().and_then(|a| a.first()).and_then(Value::as_str).unwrap_or("shell").to_string()
            }),
            None => None,
        }
    }

    pub(super) fn target_matches_defaults(&self, cfg: &ImAccountConfig, addr: &str) -> bool {
        let want_pty = cfg.is_cli_mode();
        let preferred_machine =
            cfg.default_machine.as_deref().map(str::trim).filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("local"));
        let desired_preset = cfg.default_preset.as_deref().map(str::trim).filter(|p| !p.is_empty());

        let is_pty = match parse_target_kind(addr) {
            Some((_, TargetKey::Terminal(_))) => true,
            Some((_, TargetKey::Agent(_))) => false,
            None => return false,
        };
        if is_pty != want_pty || !address_matches_machine(addr, preferred_machine) {
            return false;
        }
        let Some(preset_or_prog) = self.target_preset_or_prog(addr) else {
            return false;
        };
        session_matches_preset(&preset_or_prog, desired_preset)
    }

    pub(super) fn active_target_cwd(&self, cfg: &ImAccountConfig, peer_id: &str) -> Option<String> {
        let target = self.host.active_target(&cfg.id, peer_id)?;
        match parse_target_kind(&target) {
            Some((None, TargetKey::Agent(aid))) => self.core.lock().reg.agents.get(&aid).map(|a| a.cwd.clone()),
            Some((None, TargetKey::Terminal(tid))) => self
                .core
                .lock()
                .pty_reg
                .terminals
                .get(&tid)
                .map(|t| t.reported_cwd.clone().or_else(|| t.last_cwd.clone()).unwrap_or_else(|| t.cwd.clone())),
            Some((Some(_), TargetKey::Agent(_))) => {
                self.lookup_mirror_agent(&target).and_then(|v| v["cwd"].as_str().map(String::from))
            }
            Some((Some(_), TargetKey::Terminal(_))) => self.lookup_mirror_terminal(&target).and_then(|v| {
                v["reported_cwd"]
                    .as_str()
                    .or_else(|| v["last_cwd"].as_str())
                    .or_else(|| v["cwd"].as_str())
                    .map(String::from)
            }),
            None => None,
        }
    }

    pub(super) fn read_last_assistant_reply(&self, agent_id: u32) -> Option<String> {
        let entries = self.core.read_transcript_entries(agent_id).ok()?;
        let mut last_turn: Option<u64> = None;
        for e in entries.iter().rev() {
            if let Entry::Assistant { turn, .. } = e {
                last_turn = Some(*turn);
                break;
            }
        }
        let target_turn = last_turn?;
        let mut acc = String::new();
        for e in entries {
            if let Entry::Assistant { turn, text, .. } = e
                && turn == target_turn
            {
                acc.push_str(&text);
            }
        }
        (!acc.trim().is_empty()).then_some(acc)
    }

    pub(super) async fn turn_changes_summary(&self, agent_id: u32, cwd: &str) -> Option<String> {
        let addr = crate::agents::address(agent_id);
        self.turn_changes_summary_for_target(&addr, cwd).await
    }

    pub(super) async fn turn_changes_summary_for_target(&self, addr: &str, cwd: &str) -> Option<String> {
        // First check if Herdr2 captured a checkpoint for this turn
        let ckpt_files: Vec<String> = {
            let mut st = self.core.lock();
            let tc = self.core.target_checkpoints(&mut st, addr);
            tc.checkpoints
                .last()
                .map(|c| c.files.iter().map(|f| format!("`{}` (+{}/-{})", f.path, f.added, f.deleted)).collect())
                .unwrap_or_default()
        };
        if !ckpt_files.is_empty() {
            let preview: Vec<&str> = ckpt_files.iter().take(8).map(String::as_str).collect();
            let more =
                if ckpt_files.len() > 8 { format!(" 等共 {} 个文件", ckpt_files.len()) } else { String::new() };
            return Some(format!("> 📝 **本轮改动**：{}{more}（发 `/diff` 导出补丁）", preview.join(" · ")));
        }
        let cwd_owned = cwd.to_string();
        let (stat_out, _) = tokio::task::spawn_blocking(move || run_git_diff(&cwd_owned)).await.unwrap_or_default();
        let summary_line = stat_out.lines().last().map(str::trim).unwrap_or("");
        if summary_line.contains("changed") {
            Some(format!("> 📝 **工作区变动**：{summary_line}（发 `/diff` 查看详情）"))
        } else {
            None
        }
    }

    pub(super) fn pick_default_preset(&self) -> String {
        for candidate in ["claude", "codex", "agy", "dsh", "gemini", "opencode"] {
            if crate::acp::presets::resolve(Some(candidate), &[], None, &BTreeMap::new()).is_ok() {
                return candidate.to_string();
            }
        }
        "claude".into()
    }

    pub(super) fn collect_always_notify_accounts(&self, _addr: &str) -> Vec<String> {
        self.host.always_notify_account_ids()
    }
}

pub(super) fn compact_task_line(raw: &str, max_chars: usize) -> Option<String> {
    let stripped = crate::ai::digest::strip_h2_envelope(raw);
    let one_line: String = stripped
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if one_line.is_empty() {
        return None;
    }
    let count = one_line.chars().count();
    if count <= max_chars {
        Some(one_line)
    } else {
        let mut s: String = one_line.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        Some(s)
    }
}

pub(super) fn extract_completed_tasks_from_entries(
    entries: &[Entry],
    completed_turns: u64,
    status: &str,
) -> Vec<String> {
    let mut tasks: Vec<String> = Vec::new();
    let active_working = status == "working";
    let max_turn = entries.iter().filter_map(Entry::turn).max().unwrap_or(0);
    for entry in entries {
        if let Entry::User { turn, text, .. } = entry {
            if active_working && *turn >= max_turn && *turn > completed_turns {
                continue;
            }
            if completed_turns > 0 && *turn > completed_turns {
                continue;
            }
            if let Some(line) = compact_task_line(text, 44)
                && tasks.last().is_none_or(|prev| prev != &line)
            {
                tasks.push(line);
            }
        }
    }
    const MAX_SHOW: usize = 3;
    if tasks.len() > MAX_SHOW { tasks.split_off(tasks.len() - MAX_SHOW) } else { tasks }
}

pub(super) fn extract_completed_tasks_from_pty_prompts(
    prompts: &[(u64, u64, String)],
    completed_turns: u64,
    status: &str,
) -> Vec<String> {
    let active_working = status == "working";
    let last_idx = prompts.len().saturating_sub(1);
    let mut tasks: Vec<String> = Vec::new();
    for (idx, (turn, _, text)) in prompts.iter().enumerate() {
        if active_working && idx == last_idx && *turn >= completed_turns {
            continue;
        }
        if let Some(line) = compact_task_line(text, 44)
            && tasks.last().is_none_or(|prev| prev != &line)
        {
            tasks.push(line);
        }
    }
    const MAX_SHOW: usize = 3;
    if tasks.len() > MAX_SHOW { tasks.split_off(tasks.len() - MAX_SHOW) } else { tasks }
}

pub(super) fn format_status_badge(status: &str, detail: Option<&str>, is_live: bool) -> String {
    let base = if !is_live || status == "finished" {
        "⏹ 已结束"
    } else {
        match status {
            "working" => "🔄 执行中",
            "blocked" => "⏸️ 等待确认",
            "done" => "✅ 已完成",
            "error" => "❌ 出错",
            _ => "🟢 空闲",
        }
    };
    match detail.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => format!("{base}（{}）", truncate_chars(d, 40)),
        None => base.to_string(),
    }
}

pub(super) fn format_completed_tasks_inline(s: &SessionEntry) -> String {
    if !s.completed_tasks.is_empty() {
        let count_prefix =
            if s.completed_turns > 0 { format!("共 {} 轮 · ", s.completed_turns) } else { String::new() };
        let joined = s.completed_tasks.iter().map(|t| format!("「{t}」")).collect::<Vec<_>>().join("、");
        format!("{count_prefix}{joined}")
    } else if s.completed_turns > 0 {
        match s.summary.as_deref().filter(|t| !t.trim().is_empty()) {
            Some(sum) => format!("共 {} 轮 · {}", s.completed_turns, truncate_chars(sum, 60)),
            None => format!("已完成 {} 轮任务", s.completed_turns),
        }
    } else if let Some(sum) = s.summary.as_deref().filter(|t| !t.trim().is_empty()) {
        format!("0 轮（{}）", truncate_chars(sum, 60))
    } else {
        "暂无已完成任务".into()
    }
}

fn parse_trashed_label(labels: &BTreeMap<String, String>) -> Option<u64> {
    let raw = labels.get("herdr.trashed")?.trim();
    if raw.is_empty() { None } else { Some(raw.parse::<u64>().unwrap_or(1)) }
}

fn parse_trashed_value(rec: &Value) -> Option<u64> {
    let v = rec.pointer("/labels/herdr.trashed")?;
    if v.as_bool() == Some(true) {
        return Some(1);
    }
    let raw = v.as_str()?.trim();
    if raw.is_empty() { None } else { Some(raw.parse::<u64>().unwrap_or(1)) }
}

fn app_shared_json_path(config_path: &Path) -> Option<PathBuf> {
    if let Some(app_home) = std::env::var_os("HERDR2_APP_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(app_home).join("shared.json"));
    }
    config_path.parent().and_then(Path::parent).map(|p| p.join("herdr2-app").join("shared.json"))
}

pub(super) fn load_app_trash_map(config_path: &Path) -> HashMap<String, Value> {
    let Some(path) = app_shared_json_path(config_path) else {
        return HashMap::new();
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return HashMap::new();
    };
    let Ok(root) = serde_json::from_slice::<Value>(&bytes) else {
        return HashMap::new();
    };
    let Some(arr) = root.get("agents.trash").and_then(Value::as_array) else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(arr.len());
    for item in arr {
        if let Some(addr) = item.get("address").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            map.entry(addr.to_string()).or_insert_with(|| item.clone());
        }
    }
    map
}

fn backfill_from_app_trash(entry: &mut SessionEntry, snap: &Value) {
    if entry.name.is_none() {
        entry.name = ["custom_name", "name", "tab_name"]
            .into_iter()
            .find_map(|k| snap.get(k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "headless" && *s != entry.address && *s != entry.preset_or_prog)
            .map(String::from);
    }
    if entry.summary.is_none() {
        entry.summary = ["micro_summary", "semantic_title"]
            .into_iter()
            .find_map(|k| snap.get(k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
    }
    if entry.cwd.is_empty()
        && let Some(cwd) = snap.get("cwd").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
    {
        entry.cwd = cwd.to_string();
    }
    if entry.trashed_at.is_none() {
        entry.trashed_at = snap.get("trashed_at").and_then(Value::as_u64).or(Some(1));
    }
}

fn session_entry_from_app_trash(snap: &Value) -> Option<SessionEntry> {
    let address = snap.get("address")?.as_str()?.trim().to_string();
    if address.is_empty() {
        return None;
    }
    let local_id = address.rsplit('/').next().unwrap_or(&address);
    let acp = snap.get("acp").and_then(Value::as_bool).unwrap_or_else(|| crate::agents::id_shaped(local_id));
    let preset_or_prog = snap
        .get("agent")
        .and_then(Value::as_str)
        .or_else(|| snap.pointer("/program/key").and_then(Value::as_str))
        .or_else(|| snap.pointer("/program/name").and_then(Value::as_str))
        .or_else(|| snap.get("argv").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(if acp { "acp" } else { "shell" })
        .to_string();
    let name = ["custom_name", "name", "tab_name"]
        .into_iter()
        .find_map(|k| snap.get(k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "headless" && *s != address && *s != preset_or_prog)
        .map(String::from);
    let cwd = snap.get("cwd").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let summary = ["micro_summary", "semantic_title", "title"]
        .into_iter()
        .find_map(|k| snap.get(k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != address && *s != preset_or_prog)
        .map(String::from);
    let trashed_at = snap.get("trashed_at").and_then(Value::as_u64).or(Some(1));
    Some(SessionEntry {
        address,
        name,
        is_pty: !acp,
        cwd,
        status: "finished".into(),
        status_detail: None,
        preset_or_prog,
        completed_turns: 0,
        completed_tasks: Vec::new(),
        summary,
        is_live: false,
        is_trashed: true,
        trashed_at,
    })
}

pub(super) fn format_trashed_status_badge(is_live: bool, detail: Option<&str>) -> String {
    if is_live {
        "🗑️ 回收站（会话存活 · 可恢复）".to_string()
    } else {
        match detail.map(str::trim).filter(|d| !d.is_empty() && *d != "parked") {
            Some(d) => format!("🗑️ 回收站（已退出 · {}）", truncate_chars(d, 28)),
            None => "🗑️ 回收站（已退出）".to_string(),
        }
    }
}

pub(super) fn render_agents_markdown(
    sessions: &[SessionEntry],
    active: Option<&str>,
    include_finished: bool,
) -> String {
    if sessions.is_empty() {
        return "## 🤖 Agent 列表\n\n> 当前没有运行中的 Agent，回收站也为空。\n> 发送 `/new /你的/项目路径 [提示词]` 新建一个 Agent！".into();
    }
    let regular_count = sessions.iter().filter(|s| !s.is_trashed).count();
    let live_regular_count = sessions.iter().filter(|s| !s.is_trashed && s.is_live).count();
    let trashed_count = sessions.iter().filter(|s| s.is_trashed).count();
    let title = if include_finished {
        if trashed_count > 0 {
            format!("## 🤖 全部 Agent（在线 {live_regular_count} · 回收站 {trashed_count} / 共 {}）", sessions.len())
        } else {
            format!("## 🤖 全部 Agent（在线 {live_regular_count} / 共 {}）", sessions.len())
        }
    } else if trashed_count > 0 {
        format!("## 🤖 当前在线 Agent（共 {live_regular_count} 个 · 回收站 {trashed_count} 个）")
    } else {
        format!("## 🤖 当前在线 Agent（共 {live_regular_count} 个）")
    };
    let mut lines = vec![
        title,
        "> 发 `/use <id>` 选中并持续对话 · `/send <id> <消息>` 或 `@<id> <消息>` 直接对话 · `/new <路径> [提示词]` 新建。".into(),
    ];
    if regular_count == 0 && trashed_count > 0 {
        lines.push(String::new());
        lines.push("> 左侧智能体列表当前没有在线 Agent。".into());
    }
    let mut rendered_trash_header = false;
    for (idx, s) in sessions.iter().enumerate() {
        if s.is_trashed && !rendered_trash_header {
            rendered_trash_header = true;
            lines.push(String::new());
            lines.push("---".into());
            lines.push(String::new());
            lines.push(format!("## 🗑️ 回收站（共 {trashed_count} 个）"));
            lines.push("> 存活的回收站智能体发送 `/use <id>` 即可无损恢复并继续对话。".into());
        }
        let num = idx + 1;
        let is_active = !s.is_trashed && active == Some(s.address.as_str());
        let mark = if is_active { " · ✅ 当前对话" } else { "" };
        let icon = if s.is_trashed {
            "🗑️"
        } else if s.is_pty {
            "🖥️"
        } else {
            "🤖"
        };
        let plane = if s.is_pty { "CLI" } else { "ACP" };
        let name_part =
            s.name.as_deref().filter(|n| !n.trim().is_empty()).map(|n| format!(" ({n})")).unwrap_or_default();
        let status_badge = if s.is_trashed {
            format_trashed_status_badge(s.is_live, s.status_detail.as_deref())
        } else {
            format_status_badge(&s.status, s.status_detail.as_deref(), s.is_live)
        };
        let tasks_text = format_completed_tasks_inline(s);
        let dir_short =
            Path::new(&s.cwd).file_name().and_then(|n| n.to_str()).filter(|n| !n.is_empty()).unwrap_or(&s.cwd);
        lines.push(String::new());
        lines.push(format!("### #{num} {icon} `{}`{name_part} · {plane}/`{}`{mark}", s.address, s.preset_or_prog));
        lines.push(format!("- **当前状态**：{status_badge}"));
        lines.push(format!("- **已完成任务**：{tasks_text}"));
        lines.push(format!("- **工作路径**：{dir_short} (`{}`)", s.cwd));
    }
    if !include_finished {
        lines.push(String::new());
        lines.push("> 发送 `/agents all` 可同时查看近期已结束的 Agent。".into());
    }
    lines.join("\n")
}
