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

        let wt_path = self.fork_worktree_info(addr).map(|(p, _, _)| p);
        let target_space = if let Some(ref wt) = wt_path {
            self.model
                .spaces
                .iter()
                .find(|sp| self.space_matches_worktree(sp, wt, on))
                .map(|sp| sp.id.clone())
        } else {
            entry
                .get("space")
                .and_then(Value::as_str)
                .filter(|s| self.model.space(s).is_some_and(|sp| sp.machine.as_deref() == on))
                .map(str::to_owned)
                .or_else(|| {
                    self.model
                        .active_space()
                        .filter(|sp| sp.machine.as_deref() == on)
                        .map(|sp| sp.id.clone())
                })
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
        let cwd = wt_path.clone().or_else(|| {
            entry
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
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
                    let space_label = if wt_path.is_some() {
                        ""
                    } else {
                        entry.get("space_name").and_then(Value::as_str).unwrap_or("")
                    };
                    let folder = cwd.unwrap_or_else(|| if on.is_some() { String::new() } else { home() });
                    self.model.add_space(&sp, space_label, &folder, tab);
                    if let Some(space) = self.model.space_mut(&sp) {
                        space.machine = machine.clone();
                    }
                    sp
                }
            };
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
            self.new_tab(Some(sp), &tab_name, cwd, run_argv, None, None, true, window)?
        } else {
            let sname = entry.get("space_name").and_then(Value::as_str).unwrap_or("");
            self.new_space(
                sname,
                cwd,
                (!tab_name.is_empty()).then_some(tab_name.as_str()),
                run_argv,
                None,
                machine,
                None,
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
        if has_wt {
            self.kill_and_remove(&[addr.to_owned()], cx);
            return Ok(());
        }
        self.ended_acp.remove(addr);
        if in_list {
            self.save_trash_list(list, cx);
        }
        if in_live {
            self.kill(&[addr.to_owned()], cx);
        } else if is_acp_addr(addr) {
            let core = self.core.clone();
            let a = addr.to_owned();
            cx.background_executor()
                .spawn(async move {
                    let _ = core.call("agent.rm", json!({ "agent": a }));
                })
                .detach();
        }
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
        let (wt_addrs, normal_addrs): (Vec<String>, Vec<String>) = addrs
            .into_iter()
            .partition(|a| self.fork_worktree_info(a).is_some());
        if !wt_addrs.is_empty() {
            self.kill_and_remove(&wt_addrs, cx);
        }
        self.save_trash_list(Vec::new(), cx);
        let mut normal_live = Vec::new();
        let mut ended_acp_rm = Vec::new();
        for a in normal_addrs {
            self.ended_acp.remove(&a);
            if self.live.contains_key(&a) {
                normal_live.push(a);
            } else if is_acp_addr(&a) {
                ended_acp_rm.push(a);
            }
        }
        if !normal_live.is_empty() {
            self.kill(&normal_live, cx);
        }
        if !ended_acp_rm.is_empty() {
            let core = self.core.clone();
            cx.background_executor()
                .spawn(async move {
                    for a in ended_acp_rm {
                        let _ = core.call("agent.rm", json!({ "agent": a }));
                    }
                })
                .detach();
        }
    }
}
