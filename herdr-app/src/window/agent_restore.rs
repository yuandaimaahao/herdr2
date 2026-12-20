use super::*;

impl AppWindow {
    pub(super) fn restore_trashed_agent(&mut self, addr: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let mut list = mods::shared("agents.trash")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let pos = list.iter().position(|v| v.get("address").and_then(Value::as_str) == Some(addr));
        let entry = if let Some(idx) = pos {
            list[idx].clone()
        } else if let Some(rec) = self.live.get(addr).filter(|r| is_trashed_record(r)) {
            self.trash_snapshot(addr, rec)
        } else {
            return Err(format!("no trashed agent {addr:?}"));
        };
        let machine = entry
            .get("machine")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| addr.split_once('/').map(|(m, _)| m.to_owned()));
        let on = machine.as_deref();
        self.require_document(on)?;

        let local_home = home();
        let is_remote = on.is_some();
        let wt_path = self.fork_worktree_info(addr).map(|(p, _, _)| p);
        let cwd = wt_path
            .clone()
            .or_else(|| {
                entry
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| self.live.get(addr).and_then(|r| self.agent_live_cwd(addr, r)));
        let restore_folder = cwd.as_deref().map(|c| {
            let repo_top = self
                .model
                .folder_info
                .get(addr)
                .and_then(|fi| fi.repo_top().map(str::to_owned))
                .filter(|t| path_within_or_eq(c, t))
                .or_else(|| (!is_remote).then(|| local_git_root(c, &local_home)).flatten());
            repo_top
                .as_deref()
                .filter(|t| !model::is_home_like_folder(t, &local_home, is_remote))
                .unwrap_or(c)
                .to_owned()
        });
        let target_space = if let Some(ref wt) = wt_path {
            self.model
                .spaces
                .iter()
                .find(|sp| self.space_matches_worktree(sp, wt, on))
                .map(|sp| sp.id.clone())
        } else if let Some(orig) = entry
            .get("space")
            .and_then(Value::as_str)
            .filter(|s| self.model.space(s).is_some_and(|sp| sp.machine.as_deref() == on))
        {
            Some(orig.to_owned())
        } else if let Some(ref c) = cwd {
            let repo_top = restore_folder
                .as_deref()
                .filter(|f| !same_path(f, c));
            let mut cands: Vec<&str> = Vec::with_capacity(2);
            cands.push(c.as_str());
            if let Some(rf) = repo_top {
                cands.push(rf);
            }
            self.find_best_space_for_candidates(&cands, repo_top, on, None, &local_home)
                .map(|sp| sp.id.clone())
        } else {
            self.model
                .active_space()
                .filter(|sp| sp.machine.as_deref() == on)
                .map(|sp| sp.id.clone())
                .or_else(|| {
                    self.model
                        .spaces
                        .iter()
                        .find(|sp| sp.machine.as_deref() == on)
                        .map(|sp| sp.id.clone())
                })
        };

        let custom_name = entry
            .get("custom_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let is_acp = entry.get("acp").and_then(Value::as_bool) == Some(true) || is_acp_addr(addr);
        // Only preserve an explicit user custom name on the restored tab; otherwise keep
        // the tab unnamed so both tab bar and sidebar follow live/semantic titles.
        let tab_name = custom_name.clone().unwrap_or_default();
        let is_live = self
            .live
            .get(addr)
            .is_some_and(|r| r.get("state").and_then(Value::as_str) == Some("live"));
        let is_side_chat = self
            .live
            .get(addr)
            .and_then(|r| r.pointer("/lineage/kind"))
            .or_else(|| entry.pointer("/lineage/kind"))
            .and_then(Value::as_str)
            .map(|k| k.to_ascii_lowercase().replace('_', "-"))
            .as_deref()
            == Some("side-chat");

        if is_live && is_side_chat {
            self.clear_trash_labels_for_side_chat(addr, cx);
            if let Some(idx) = pos {
                list.remove(idx);
                self.save_trash_list(list, cx);
            }
            self.open_side_chat_panel(addr, window, cx);
            return Ok(());
        }
        if is_side_chat {
            let zh = settings::get().language == settings::Language::ZhCn;
            return Err(if zh {
                "已结束的旁路会话不能恢复为标签页，请在其父 Agent 的右侧旁路面板重新发起旁路讨论".into()
            } else {
                "exited side-chat cannot be restored as a tab; start a new side-chat from its parent agent".into()
            });
        }

        if is_live {
            let ctx_id = self.model.fresh_id_on("tb", on);
            let pane_id = self.model.fresh_id_on("p", on);
            let tab = if is_acp {
                Tab::with_pane(&ctx_id, &tab_name, Self::acp_pane_node(&pane_id, addr))
            } else {
                Tab::new(&ctx_id, &tab_name, &pane_id, addr)
            };
            let space_id = match target_space {
                Some(ref sp) => {
                    if !self.model.add_tab(sp, tab) {
                        return Err(format!("no space {sp:?}"));
                    }
                    self.model.select_tab(&ctx_id);
                    self.model.focus_pane(&pane_id);
                    sp.clone()
                }
                None => {
                    let sp = self.model.fresh_id_on("sp", on);
                    let folder = restore_folder
                        .clone()
                        .or_else(|| cwd.clone())
                        .unwrap_or_else(|| if on.is_some() { String::new() } else { home() });
                    let raw_label = if wt_path.is_some() {
                        ""
                    } else {
                        entry.get("space_name").and_then(Value::as_str).unwrap_or("")
                    };
                    let default_label = if is_remote && model::is_remote_home_folder(&folder) {
                        "~".to_owned()
                    } else {
                        model::folder_name(&folder, &local_home)
                    };
                    let space_label = if !folder.is_empty() && raw_label == default_label {
                        ""
                    } else {
                        raw_label
                    };
                    self.model.add_space(&sp, space_label, &folder, tab);
                    if let Some(space) = self.model.space_mut(&sp) {
                        space.machine = machine.clone();
                    }
                    sp
                }
            };
            self.routed_cli_agents.remove(addr);
            self.clear_trash_labels_and_keep(addr, &space_id, &ctx_id, on, cx);
            if is_acp {
                self.focus_mounted_acp(addr, window, cx);
            }
            self.focused_block = None;
            self.focused_pane = None;
            if let Some(idx) = pos {
                list.remove(idx);
                self.save_trash_list(list, cx);
            }
            return Ok(());
        }

        // Dead-process fallback: relaunch using stored preset/argv and metadata.
        let prog_key = entry
            .pointer("/program/key")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && !matches!(*s, "program" | "shell" | "agent"))
            .or_else(|| {
                entry
                    .get("agent")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && !matches!(*s, "program" | "shell" | "agent"))
            })
            .or_else(|| entry.pointer("/program/name").and_then(Value::as_str).filter(|s| !s.is_empty()))
            .map(Self::normalize_agent_program_key)
            .unwrap_or_default()
            .to_owned();
        let raw_argv = entry
            .get("argv")
            .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
            .map(Self::unwrap_shell_agent_argv)
            .filter(|a| !a.is_empty());
        if is_acp {
            let is_builtin = matches!(
                prog_key.as_str(),
                "claude"
                    | "codex"
                    | "opencode"
                    | "cursor"
                    | "grok"
                    | "kimi"
                    | "qwen"
                    | "kiro"
                    | "goose"
                    | "zcode"
                    | "trae"
                    | "antigravity"
                    | "copilot"
                    | "gemini"
                    | "pi"
                    | "omp"
                    | "hermes"
                    | "glm"
                    | "dsh"
                    | "qoder"
                    | "qodercn"
                    | "codebuddy"
                    | "crush"
            );
            let mut params = json!({ "keep": true, "async_start": true });
            if is_builtin {
                params["agent"] = json!(prog_key);
            } else if let Some(argv) = raw_argv {
                params["argv"] = json!(argv);
            } else {
                return Err("cannot restore exited ACP agent: missing preset/command".into());
            }
            if let Some(name) = custom_name
                .clone()
                .or_else(|| entry.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned))
            {
                params["name"] = json!(name);
            }
            if let Some(c) = cwd {
                params["cwd"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let mut labels = serde_json::Map::new();
            labels.insert("herdr.parked".into(), json!(""));
            if let Some(ref sp) = target_space {
                let local_sp = crate::mirror::local(sp, on);
                labels.insert("herdr.space".into(), json!(local_sp));
                labels.insert("herdr.owner_space".into(), json!(local_sp));
            }
            if let Some(ref cname) = custom_name {
                labels.insert("herdr.name".into(), json!(cname));
            }
            params["labels"] = Value::Object(labels);
            let core = self.core.clone();
            let old_addr = addr.to_owned();
            let rm_addr = old_addr.clone();
            cx.spawn_in(window, async move |this, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        let out = core.call("agent.run", params)?;
                        let _ = core.call("agent.rm", json!({ "agent": rm_addr }));
                        Ok::<Value, anyhow::Error>(out)
                    })
                    .await;
                let _ = this.update_in(cx, |this, window, cx| match res {
                    Ok(_) => {
                        let mut cur = mods::shared("agents.trash")
                            .and_then(|v| v.as_array().cloned())
                            .unwrap_or_default();
                        let before = cur.len();
                        cur.retain(|v| v.get("address").and_then(Value::as_str) != Some(old_addr.as_str()));
                        if cur.len() != before {
                            this.save_trash_list(cur, cx);
                        }
                    }
                    Err(e) => {
                        tracing::warn!("restore relaunch ACP agent: {e:#}");
                        this.command_error("agent.restore", &format!("{e:#}"), window, cx);
                    }
                });
            })
            .detach();
            return Ok(());
        }

        let preset_argv = crate::programs::startable()
            .into_iter()
            .find(|p| p["key"].as_str() == Some(prog_key.as_str()))
            .and_then(|p| serde_json::from_value::<Vec<String>>(p["run"].clone()).ok())
            .filter(|a| !a.is_empty());
        let run_argv = preset_argv.or(raw_argv);
        let created = if let Some(sp) = target_space {
            self.new_tab(Some(sp), &tab_name, cwd, run_argv, None, None, worktrees::TabWorktree::default(), true, window)?
        } else {
            let folder = restore_folder.clone().or_else(|| cwd.clone());
            let raw_label = entry.get("space_name").and_then(Value::as_str).unwrap_or("");
            let sname = match folder.as_deref() {
                Some(f) if !f.is_empty() => {
                    let default_label = if is_remote && model::is_remote_home_folder(f) {
                        "~".to_owned()
                    } else {
                        model::folder_name(f, &local_home)
                    };
                    if raw_label == default_label { "" } else { raw_label }
                }
                _ => raw_label,
            };
            self.new_space(
                sname,
                folder,
                (!tab_name.is_empty()).then_some(tab_name.as_str()),
                run_argv,
                None,
                machine,
                None,
                worktrees::TabWorktree::default(),
                true,
                window,
            )?
        };
        if let (Some(new_addr), Some(cname)) = (created.get("terminal").and_then(Value::as_str), custom_name) {
            if let Some(obj) = self.live.get_mut(new_addr).and_then(Value::as_object_mut)
                && let Some(labels) = obj.entry("labels").or_insert_with(|| json!({})).as_object_mut()
            {
                labels.insert("herdr.name".into(), json!(cname));
            }
            Self::write_core_label(self.core.clone(), new_addr.to_owned(), "herdr.name", cname, cx);
        }
        if !self.live.contains_key(addr) {
            let core = self.core.clone();
            let old_addr = addr.to_owned();
            cx.background_executor()
                .spawn(async move {
                    let _ = core.call("terminal.rm", json!({ "terminal": old_addr }));
                })
                .detach();
        }
        if let Some(idx) = pos {
            list.remove(idx);
            self.save_trash_list(list, cx);
        }
        Ok(())
    }

    pub(super) fn purge_trashed_agent(&mut self, addr: &str, cx: &mut Context<Self>) -> Result<(), String> {
        if addr.starts_with("pair-reviewer-pending:")
            || self
                .live
                .get(addr)
                .or_else(|| self.ended_acp.get(addr))
                .is_some_and(is_pair_reviewer_record)
        {
            return self.close_pair_reviewer_agent(addr, None, cx);
        }
        if addr.starts_with("pair-pending:")
            || self
                .live
                .get(addr)
                .or_else(|| self.ended_acp.get(addr))
                .is_some_and(is_pair_sub_record)
        {
            return self.close_pair_sub_agent(addr, None, cx);
        }
        let mut list = mods::shared("agents.trash")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let before = list.len();
        list.retain(|v| v.get("address").and_then(Value::as_str) != Some(addr));
        let in_list = list.len() != before;
        let has_wt = self.fork_worktree_info(addr).is_some();
        let in_live = self.live.contains_key(addr);
        let in_ended = self.ended_acp.contains_key(addr);
        if !in_list && !in_live && !in_ended {
            return Err(format!("no trashed agent {addr:?}"));
        }
        if has_wt || in_live {
            self.kill_and_remove(&[addr.to_owned()], cx);
            return Ok(());
        }
        self.ended_acp.remove(addr);
        if in_list {
            self.save_trash_list(list, cx);
        }
        let core = self.core.clone();
        let a = addr.to_owned();
        cx.background_executor()
            .spawn(async move {
                if is_acp_addr(&a) {
                    let _ = core.call("agent.rm", json!({ "agent": a }));
                } else {
                    let _ = core.call("terminal.rm", json!({ "terminal": a }));
                }
            })
            .detach();
        Ok(())
    }

    pub(super) fn empty_trash(&mut self, cx: &mut Context<Self>) {
        let list = mods::shared("agents.trash")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let mut addrs: Vec<String> = list
            .iter()
            .filter_map(|v| v.get("address").and_then(Value::as_str).map(str::to_owned))
            .collect();
        for (addr, rec) in &self.live {
            if !self.closing_terminals.contains_key(addr) && is_trashed_record(rec) && !addrs.contains(addr) {
                addrs.push(addr.clone());
            }
        }
        let (wt_or_live, dead_addrs): (Vec<String>, Vec<String>) = addrs
            .into_iter()
            .partition(|a| self.fork_worktree_info(a).is_some() || self.live.contains_key(a));
        if !wt_or_live.is_empty() {
            self.kill_and_remove(&wt_or_live, cx);
        }
        self.save_trash_list(Vec::new(), cx);
        for a in &dead_addrs {
            self.ended_acp.remove(a);
        }
        if !dead_addrs.is_empty() {
            let core = self.core.clone();
            cx.background_executor()
                .spawn(async move {
                    for a in dead_addrs {
                        if is_acp_addr(&a) {
                            let _ = core.call("agent.rm", json!({ "agent": a }));
                        } else {
                            let _ = core.call("terminal.rm", json!({ "terminal": a }));
                        }
                    }
                })
                .detach();
        }
    }

    /// Sends a combined `agent.keep` / `terminal.keep` with `labels` in one atomic RPC for local
    /// sessions (single lock + single disk flush), falling back to two calls on remote machines
    /// so older remote daemons still apply label updates cleanly.
    pub(super) fn keep_with_labels_rpc(
        core: &Core,
        addr: &str,
        is_acp: bool,
        keep: bool,
        labels: Value,
    ) -> anyhow::Result<()> {
        let is_remote = addr.contains('/');
        let (l_method, key, k_method) = if is_acp {
            ("agent.label", "agent", "agent.keep")
        } else {
            ("terminal.label", "terminal", "terminal.keep")
        };
        if is_remote {
            core.call(l_method, json!({ key: addr, "labels": labels }))?;
            core.call(k_method, json!({ key: addr, "keep": keep }))?;
        } else {
            core.call(k_method, json!({ key: addr, "keep": keep, "labels": labels }))?;
        }
        Ok(())
    }

    /// Returns the number of background tabs kept attached in the active workspace:
    /// unlimited (`usize::MAX`) while host RAM is abundant so tab switches stay instant
    /// and background CLI terminals keep an active viewer without unnecessary parking;
    /// capped at `2` under memory pressure.
    pub(super) fn max_warm_bg_tabs_for(abundant: bool) -> usize {
        if abundant { usize::MAX } else { 2 }
    }

    pub(super) fn max_warm_bg_tabs() -> usize {
        Self::max_warm_bg_tabs_for(host_memory_is_abundant())
    }

    /// Number of background tabs whose already-loaded pane mods (such as structured
    /// chat views) stay warm in memory: unlimited (`usize::MAX`) while host RAM is
    /// abundant so switching tabs returns instantly without reloading transcripts or
    /// resetting scroll position; capped at `6` under memory pressure.
    pub(super) fn max_warm_bg_mod_tabs_for(abundant: bool) -> usize {
        if abundant { usize::MAX } else { 6 }
    }

    pub(super) fn max_warm_bg_mod_tabs() -> usize {
        Self::max_warm_bg_mod_tabs_for(host_memory_is_abundant())
    }

    /// Maximum live PTY agent panes kept attached outside the active workspace:
    /// unlimited (`usize::MAX`) while host RAM is abundant; capped at
    /// `term_retention::MAX_CROSS_SPACE_AGENT_TERMS` (`16`) under memory pressure.
    pub(super) fn max_cross_space_agent_terms_for(abundant: bool) -> usize {
        if abundant { usize::MAX } else { term_retention::MAX_CROSS_SPACE_AGENT_TERMS }
    }

    pub(super) fn max_cross_space_agent_terms() -> usize {
        Self::max_cross_space_agent_terms_for(host_memory_is_abundant())
    }

    /// Proactively wakes mounted/kept ACP agents that were previously parked (`reason == "parked"`)
    /// as soon as the user views or focuses their pane, overlapping ACP handshake with reading/typing.
    pub(super) fn wake_viewed_parked_agents(&mut self, addresses: &[String], cx: &mut Context<Self>) {
        const DEBOUNCE: Duration = Duration::from_secs(8);
        let core_id = Arc::as_ptr(&self.core) as usize;
        let now = Instant::now();
        let mut to_wake = Vec::new();

        let mut candidates: Vec<String> = addresses.to_vec();
        if self.shows_tab()
            && let Some(tab) = self.model.active_tab()
        {
            for p in tab.root.panes() {
                if let Some(a) = self.model.any_address_of(&p.id)
                    && !candidates.contains(&a)
                {
                    candidates.push(a);
                }
            }
        }

        WAKING_PARKED_ACP.with(|cell| {
            let mut seen = cell.borrow_mut();
            seen.retain(|_, at| now.saturating_duration_since(*at) < DEBOUNCE);
            for addr in &candidates {
                let eligible = self.live.get(addr).is_some_and(|rec| {
                    let is_acp = is_acp_addr(addr)
                        || rec.get("acp").and_then(Value::as_bool) == Some(true);
                    is_acp
                        && rec.get("state").and_then(Value::as_str) == Some("live")
                        && rec.get("reason").and_then(Value::as_str) == Some("parked")
                        && rec.get("pid").is_none_or(Value::is_null)
                        && !is_trashed_record(rec)
                        && (rec.get("keep").and_then(Value::as_bool) == Some(true)
                            || self.model.acp_pane_of(addr).is_some())
                });
                if !eligible {
                    seen.remove(&(core_id, addr.clone()));
                    continue;
                }
                let key = (core_id, addr.clone());
                if seen.contains_key(&key) {
                    continue;
                }
                seen.insert(key, now);
                to_wake.push(addr.clone());
            }
        });

        for addr in to_wake {
            if let Some(obj) = self.live.get_mut(&addr).and_then(Value::as_object_mut) {
                obj.insert("reason".into(), Value::Null);
                obj.insert("raw_state".into(), json!("starting"));
                obj.insert("status".into(), json!({ "state": "starting" }));
            }
            let core = self.core.clone();
            cx.background_executor()
                .spawn(async move {
                    if let Err(e) = core.call("agent.keep", json!({ "agent": addr, "keep": true })) {
                        tracing::debug!("eager wake parked ACP {addr}: {e:#}");
                    }
                })
                .detach();
        }
    }

    /// Auto-mounts unmounted live root ACP agents and kept root CLI agents (e.g. sessions
    /// started from Feishu/IM or `h2 terminal run --keep`) into matching or newly created spaces.
    pub(super) fn auto_mount_unmounted_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut unmounted: Vec<String> = self
            .live
            .iter()
            .filter(|(a, r)| {
                let is_acp = is_acp_addr(a) || r.get("acp").and_then(Value::as_bool) == Some(true);
                let unmounted_pane = if is_acp {
                    self.model.acp_pane_of(a).is_none()
                } else {
                    self.model.pane_of(a).is_none()
                };
                unmounted_pane
                    && !self.changing_terminals.contains(*a)
                    && !self.closing_terminals.contains_key(*a)
                    && if is_acp {
                        should_auto_mount_acp(r) || self.is_cross_space_shell_launched_acp(a, r)
                    } else {
                        should_auto_mount_cli(r)
                    }
            })
            .filter(|(a, _)| {
                let machine = a.split_once('/').map(|(m, _)| m);
                self.documents.get(machine.unwrap_or("")).is_some_and(|s| s.available)
            })
            .map(|(a, _)| a.clone())
            .collect();
        unmounted.sort();
        for addr in unmounted {
            let _ = self.keep_terminal_with_focus(&addr, "tab", false, window, cx);
        }
    }

    /// Reuses an in-flight `TerminalChange::Keep` space id when multiple unmounted agents in
    /// the same folder arrive in one `reconcile` batch, avoiding duplicate workspaces.
    pub(super) fn pending_created_space_for(&self, folder: &str, machine: Option<&str>) -> Option<String> {
        if folder.is_empty() {
            return None;
        }
        self.pending_terminals.values().find_map(|pending| {
            let TerminalChange::Keep {
                space,
                create_space: Some((pending_folder, pending_machine)),
                ..
            } = &pending.change
            else {
                return None;
            };
            (pending_machine.as_deref() == machine && same_path(pending_folder, folder))
                .then(|| space.clone())
        })
    }

    /// Re-stamps local live state after `TerminalChange::Park` finishes so a stale listing
    /// received while the park RPC was in flight cannot immediately auto-mount it back.
    pub(super) fn mark_live_parked(&mut self, address: &str) {
        if let Some(obj) = self.live.get_mut(address).and_then(Value::as_object_mut) {
            obj.insert("keep".into(), json!(false));
            let labels = obj.entry("labels").or_insert_with(|| json!({}));
            if let Some(map) = labels.as_object_mut() {
                map.insert("herdr.space".into(), json!(""));
                map.insert("herdr.tab".into(), json!(""));
                map.insert("herdr.parked".into(), json!("1"));
            }
        }
    }

    /// Dispatches an initial prompt + local image attachments via `h2 send --image` to a newly
    /// created ACP or CLI agent tab (handles native ACP image blocks and remote WSL/SSH staging).
    pub(super) fn spawn_initial_send_with_images(addr: String, task: Option<String>, images: Vec<String>) {
        if images.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            let mut cmd = crate::spawn::command(crate::core_bin::path());
            cmd.args(["send", "--json"]);
            for img in &images {
                cmd.args(["--image", img]);
            }
            cmd.arg("--").arg(&addr);
            if let Some(text) = task.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                cmd.arg(text);
            }
            let _ = cmd
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        });
    }
}

/// Returns whether `reconcile` should auto-mount an unmounted live CLI agent PTY into its own tab.
/// Mirrors `should_auto_mount_acp`, additionally requiring `keep: true` and an agent program so
/// plain shells and short-lived background commands stay unmounted unless labeled with `herdr.space`.
pub(super) fn should_auto_mount_cli(rec: &Value) -> bool {
    if rec["state"] != "live" || is_trashed_record(rec) {
        return false;
    }
    if rec.get("keep").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    if rec.pointer("/labels/herdr.parked").and_then(Value::as_str) == Some("1") {
        return false;
    }
    if is_side_chat_record(rec) || is_acp_subagent(rec) {
        return false;
    }
    if rec
        .pointer("/labels/herdr.space")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        return false;
    }
    rec.pointer("/program/agent").and_then(Value::as_bool) == Some(true)
        || rec
            .pointer("/report/app")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
}

thread_local! {
    static WAKING_PARKED_ACP: RefCell<HashMap<(usize, String), Instant>> = RefCell::new(HashMap::new());
}

fn env_host_memory_abundant() -> Option<bool> {
    let avail_mb = std::env::var("HERDR2_AVAILABLE_MEMORY_MB")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())?;
    let default_total_mb = avail_mb.saturating_mul(4).max(16 * 1024);
    let total_mb = std::env::var("HERDR2_TOTAL_MEMORY_MB")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(default_total_mb)
        .max(avail_mb)
        .max(1);
    const MIB: u64 = 1024 * 1024;
    Some(is_abundant_pair(total_mb.saturating_mul(MIB), avail_mb.saturating_mul(MIB)))
}

fn host_memory_is_abundant() -> bool {
    if let Some(abundant) = env_host_memory_abundant() {
        return abundant;
    }
    const TTL: Duration = Duration::from_secs(15);
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(Instant, bool)>>> = std::sync::OnceLock::new();
    let mutex = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = mutex.lock()
        && let Some((at, abundant)) = *guard
        && at.elapsed() < TTL
    {
        return abundant;
    }
    let abundant = probe_host_memory_abundant();
    if let Ok(mut guard) = mutex.lock() {
        *guard = Some((Instant::now(), abundant));
    }
    abundant
}

fn is_abundant_pair(total_bytes: u64, avail_bytes: u64) -> bool {
    const GIB: u64 = 1024 * 1024 * 1024;
    if total_bytes == 0 {
        return false;
    }
    let reserve = if total_bytes <= 4 * GIB {
        (total_bytes / 4).max(GIB)
    } else {
        (total_bytes / 5).clamp(3 * GIB, 6 * GIB)
    };
    avail_bytes >= reserve
}

/// Probes host memory abundance, honoring `HERDR2_AVAILABLE_MEMORY_MB` (and optional
/// `HERDR2_TOTAL_MEMORY_MB`) for deterministic testing and diagnostics.
fn probe_host_memory_abundant() -> bool {
    if let Some(abundant) = env_host_memory_abundant() {
        return abundant;
    }
    probe_os_memory_abundant()
}

#[cfg(target_os = "linux")]
fn probe_os_memory_abundant() -> bool {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else { return false };
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    for line in text.lines() {
        let Some((k, rest)) = line.split_once(':') else { continue };
        let Some(v) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) else { continue };
        match k.trim() {
            "MemTotal" => total_kb = v,
            "MemAvailable" => avail_kb = v,
            _ => {}
        }
        if total_kb > 0 && avail_kb > 0 {
            break;
        }
    }
    is_abundant_pair(total_kb.saturating_mul(1024), avail_kb.saturating_mul(1024))
}

#[cfg(target_os = "macos")]
fn probe_os_memory_abundant() -> bool {
    unsafe {
        let mut total: u64 = 0;
        let mut total_len = std::mem::size_of::<u64>();
        if libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut total).cast(),
            &raw mut total_len,
            std::ptr::null_mut(),
            0,
        ) != 0
            || total == 0
        {
            return false;
        }
        let mut free_pct: libc::c_int = 0;
        let mut pct_len = std::mem::size_of::<libc::c_int>();
        if libc::sysctlbyname(
            c"kern.memorystatus_level".as_ptr(),
            (&raw mut free_pct).cast(),
            &raw mut pct_len,
            std::ptr::null_mut(),
            0,
        ) == 0
            && (0..=100).contains(&free_pct)
        {
            let avail = total.saturating_mul(free_pct as u64) / 100;
            return is_abundant_pair(total, avail);
        }
        false
    }
}

#[cfg(windows)]
fn probe_os_memory_abundant() -> bool {
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }
    unsafe {
        let mut st: MemoryStatusEx = std::mem::zeroed();
        st.dw_length = std::mem::size_of::<MemoryStatusEx>() as u32;
        if GlobalMemoryStatusEx(&mut st) == 0 || st.ull_total_phys == 0 {
            return false;
        }
        is_abundant_pair(st.ull_total_phys, st.ull_avail_phys.min(st.ull_total_phys))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn probe_os_memory_abundant() -> bool {
    false
}
