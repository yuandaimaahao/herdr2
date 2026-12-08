use super::*;

impl AppWindow {
    /// Moves mounted ACP or CLI agents back to the background without killing or trashing them:
    /// clears `herdr.space`/`herdr.tab` mount labels, preserves `herdr.owner_space`, marks `herdr.parked`, and turns off `keep`.
    pub(super) fn park_agent_addresses(&mut self, addresses: &[String], source_space: Option<&str>, cx: &mut Context<Self>) {
        for addr in addresses {
            self.ended_acp.remove(addr);
        }
        let targets: Vec<(String, bool, Option<String>)> = addresses
            .iter()
            .filter(|a| self.live.contains_key(*a) && (is_acp_addr(a) || self.is_agent_pty(a)))
            .map(|a| {
                let machine = a.split_once('/').map(|(m, _)| m);
                let owner = source_space
                    .filter(|s| !s.is_empty())
                    .map(|s| crate::mirror::local(s, machine).to_owned())
                    .or_else(|| {
                        self.model
                            .any_pane_of(a)
                            .and_then(|p| self.model.space_of(&p))
                            .map(|s| crate::mirror::local(&s.id, machine).to_owned())
                    })
                    .or_else(|| {
                        self.live.get(a).and_then(|r| {
                            r.pointer("/labels/herdr.space")
                                .or_else(|| r.pointer("/labels/herdr.owner_space"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                        })
                    });
                (a.clone(), is_acp_addr(a), owner)
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        for (addr, _, owner) in &targets {
            if self.peeked_agent.as_deref() == Some(addr.as_str()) {
                self.peeked_agent = None;
            }
            if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut) {
                obj.insert("keep".into(), json!(false));
                let labels = obj.entry("labels").or_insert_with(|| json!({}));
                if let Some(labels) = labels.as_object_mut() {
                    labels.insert("herdr.space".into(), json!(""));
                    labels.insert("herdr.tab".into(), json!(""));
                    labels.insert("herdr.parked".into(), json!("1"));
                    if let Some(owner_sp) = owner {
                        labels.insert("herdr.owner_space".into(), json!(owner_sp));
                    }
                }
            }
        }
        if mods::publish_terminals(self.ordered_live_values()) {
            self.refresh_snapshot_mods(cx);
        }
        let core = self.core.clone();
        cx.spawn(async move |_, cx| {
            for (addr, is_acp, owner) in targets {
                let core = core.clone();
                cx.background_executor()
                    .spawn(async move {
                        let mut labels = json!({ "herdr.space": "", "herdr.tab": "", "herdr.parked": "1" });
                        if let Some(owner_sp) = owner {
                            labels["herdr.owner_space"] = json!(owner_sp);
                        }
                        if let Err(e) = Self::keep_with_labels_rpc(&core, &addr, is_acp, false, labels) {
                            tracing::warn!("park agent/terminal {addr}: {e:#}");
                        }
                    })
                    .await;
            }
        })
        .detach();
    }

    pub(super) fn is_agent_pty(&self, addr: &str) -> bool {
        !is_acp_addr(addr)
            && self.live.contains_key(addr)
            && (self.model.status(addr).is_some()
                || self.program(addr).get("agent").and_then(Value::as_bool) == Some(true))
    }

    pub(super) fn trash_snapshot(&self, addr: &str, rec: &Value) -> Value {
        let machine = addr.split_once('/').map(|(m, _)| m.to_owned());
        let prog = self.program(addr);
        let acp = is_acp_addr(addr) || rec.get("acp").and_then(Value::as_bool) == Some(true);
        let custom_name = rec
            .pointer("/labels/herdr.name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let name = rec
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let title = rec
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let semantic_title = rec
            .get("semantic_title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.ai_terminal_states
                    .get(addr)
                    .map(|c| c.semantic_title.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });
        let micro_summary = rec
            .get("micro_summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.ai_terminal_states
                    .get(addr)
                    .map(|c| c.micro_summary.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });
        let drove_display = rec
            .pointer("/labels/drove.display")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let model = rec
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let agent = rec
            .get("agent")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| self.model.agents.get(addr).and_then(|a| a.app.clone()))
            .or_else(|| prog.get("key").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned));
        let argv = rec.get("argv").cloned().unwrap_or_else(|| json!([]));
        let cwd = self
            .cwds
            .get(addr)
            .cloned()
            .or_else(|| rec.get("cwd").and_then(Value::as_str).map(str::to_owned));
        let home_dir = home();
        let pane_sp = self.model.any_pane_of(addr).and_then(|p| {
            let sp = self.model.space_of(&p)?;
            let tb = self.model.tab_of(&p)?;
            let tab_name = (!tb.name.is_empty()).then(|| tb.name.clone());
            Some((sp.id.clone(), self.model.space_name(sp, &home_dir), tab_name))
        });
        let (space, space_name, tab_name) = if let Some((sid, sname, tname)) = pane_sp {
            (Some(sid), Some(sname), tname)
        } else {
            let raw_sp = rec
                .pointer("/labels/herdr.trash_space")
                .or_else(|| rec.pointer("/labels/herdr.space"))
                .or_else(|| rec.pointer("/labels/herdr.owner_space"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| crate::mirror::qualify(s, machine.as_deref()));
            let matched = raw_sp
                .as_deref()
                .and_then(|sid| self.model.space(sid))
                .or_else(|| self.resolve_agent_space(addr, rec));
            let sid = matched.map(|s| s.id.clone()).or(raw_sp);
            let sname = matched
                .map(|s| self.model.space_name(s, &home_dir))
                .or_else(|| cwd.as_deref().and_then(|c| std::path::Path::new(c).file_name().and_then(|n| n.to_str()).filter(|s| !s.is_empty())).map(str::to_owned))
                .or_else(|| machine.clone());
            let tname = rec
                .pointer("/labels/herdr.trash_name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            (sid, sname, tname)
        };
        let trashed_at = rec
            .pointer("/labels/herdr.trashed")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or_else(model::now_ms);
        let live = rec.get("state").and_then(Value::as_str) == Some("live");
        let lineage = rec.get("lineage").cloned().unwrap_or(Value::Null);
        json!({
            "address": addr,
            "acp": acp,
            "lineage": lineage,
            "name": name,
            "custom_name": custom_name,
            "drove_display": drove_display,
            "semantic_title": semantic_title,
            "micro_summary": micro_summary,
            "title": title,
            "model": model,
            "program": prog,
            "agent": agent,
            "argv": argv,
            "cwd": cwd,
            "machine": machine,
            "space": space,
            "space_name": space_name,
            "tab_name": tab_name,
            "trashed_at": trashed_at,
            "live": live,
        })
    }

    pub(super) fn save_trash_list(&mut self, mut list: Vec<Value>, cx: &mut Context<Self>) {
        if list.len() > 30 {
            let overflow: Vec<String> = list
                .drain(30..)
                .filter_map(|v| v.get("address").and_then(Value::as_str).map(str::to_owned))
                .filter(|a| self.live.contains_key(a))
                .collect();
            if !overflow.is_empty() {
                self.kill(&overflow, cx);
            }
        }
        mods::set_shared("agents.trash".into(), Value::Array(list));
    }

    pub(super) fn sync_trashed_agents(&self) {
        let prev = mods::shared("agents.trash");
        let mut list = prev
            .as_ref()
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list.retain(|item| {
            let Some(addr) = item.get("address").and_then(Value::as_str) else {
                return true;
            };
            let restored_live = self.live.get(addr).is_some_and(|r| {
                r.get("state").and_then(Value::as_str) == Some("live") && !is_trashed_record(r)
            });
            !(restored_live && self.model.any_pane_of(addr).is_some())
        });
        let mut seen = HashSet::new();
        for item in &mut list {
            let Some(addr) = item.get("address").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            seen.insert(addr.clone());
            let live_now = !self.closing_terminals.contains_key(&addr)
                && self
                    .live
                    .get(&addr)
                    .is_some_and(|r| r.get("state").and_then(Value::as_str) == Some("live"));
            if let Some(obj) = item.as_object_mut() {
                obj.insert("live".into(), json!(live_now));
                let live_rec = self.live.get(&addr);
                if obj.get("lineage").is_none_or(Value::is_null)
                    && let Some(lin) = live_rec.and_then(|r| r.get("lineage")).filter(|v| !v.is_null())
                {
                    obj.insert("lineage".into(), lin.clone());
                }
                let is_missing_str = |obj: &serde_json::Map<String, Value>, k: &str| {
                    obj.get(k)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                };
                if is_missing_str(obj, "semantic_title")
                    && let Some(st) = live_rec
                        .and_then(|r| r.get("semantic_title"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            self.ai_terminal_states
                                .get(&addr)
                                .map(|c| c.semantic_title.trim())
                                .filter(|s| !s.is_empty())
                        })
                {
                    obj.insert("semantic_title".into(), json!(st));
                }
                if is_missing_str(obj, "micro_summary")
                    && let Some(ms) = live_rec
                        .and_then(|r| r.get("micro_summary"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            self.ai_terminal_states
                                .get(&addr)
                                .map(|c| c.micro_summary.trim())
                                .filter(|s| !s.is_empty())
                        })
                {
                    obj.insert("micro_summary".into(), json!(ms));
                }
                if is_missing_str(obj, "drove_display")
                    && let Some(dd) = live_rec
                        .and_then(|r| r.pointer("/labels/drove.display"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    obj.insert("drove_display".into(), json!(dd));
                }
                if is_missing_str(obj, "custom_name")
                    && let Some(cn) = live_rec
                        .and_then(|r| r.pointer("/labels/herdr.name"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    obj.insert("custom_name".into(), json!(cn));
                }
                if is_missing_str(obj, "model")
                    && let Some(m) = live_rec
                        .and_then(|r| r.get("model"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    obj.insert("model".into(), json!(m));
                }
                if is_missing_str(obj, "cwd")
                    && let Some(c) = self
                        .cwds
                        .get(&addr)
                        .map(String::as_str)
                        .or_else(|| live_rec.and_then(|r| r.get("cwd")).and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    obj.insert("cwd".into(), json!(c));
                }
            }
        }
        let mut extras: Vec<(String, Value)> = self
            .live
            .iter()
            .filter(|(addr, rec)| {
                !self.closing_terminals.contains_key(*addr)
                    && is_trashed_record(rec)
                    && !seen.contains(*addr)
            })
            .map(|(addr, rec)| (addr.clone(), self.trash_snapshot(addr, rec)))
            .collect();
        extras.sort_by(|a, b| {
            b.1["trashed_at"]
                .as_u64()
                .cmp(&a.1["trashed_at"].as_u64())
                .then_with(|| a.0.cmp(&b.0))
        });
        for (_, snap) in extras {
            list.insert(0, snap);
        }
        list.truncate(30);
        if list.is_empty() && prev.is_none() {
            return;
        }
        let next = Value::Array(list);
        if prev.as_ref() != Some(&next) {
            mods::set_shared("agents.trash".into(), next);
        }
    }

    pub(super) fn trash_detached(&mut self, addr: &str, entry: Value, cx: &mut Context<Self>) {
        let sub_addrs = self.collect_descendant_sub_agents(&[addr.to_owned()]);
        self.close_sub_agent_panes_and_peek(&sub_addrs, None, cx);
        self.ended_acp.remove(addr);
        if self.peeked_agent.as_deref() == Some(addr) {
            self.peeked_agent = None;
        }
        let is_acp = entry.get("acp").and_then(Value::as_bool) == Some(true) || is_acp_addr(addr);
        let trashed_at = entry
            .get("trashed_at")
            .and_then(Value::as_u64)
            .unwrap_or_else(model::now_ms)
            .to_string();
        let machine = addr.split_once('/').map(|(m, _)| m);
        let trash_space = entry
            .get("space")
            .and_then(Value::as_str)
            .map(|s| crate::mirror::local(s, machine).to_owned())
            .unwrap_or_default();
        let trash_name = entry
            .get("tab_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let is_live = self.live.contains_key(addr);
        if is_live {
            self.pending_trash.insert(addr.to_owned(), (trashed_at.clone(), Instant::now()));
            if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut) {
                obj.insert("keep".into(), json!(false));
                let labels = obj.entry("labels").or_insert_with(|| json!({}));
                if let Some(labels) = labels.as_object_mut() {
                    labels.insert("herdr.space".into(), json!(""));
                    labels.insert("herdr.tab".into(), json!(""));
                    labels.insert("herdr.parked".into(), json!("1"));
                    labels.insert("herdr.trashed".into(), json!(trashed_at));
                    labels.insert("herdr.trash_space".into(), json!(trash_space));
                    labels.insert("herdr.trash_name".into(), json!(trash_name));
                    for k in PAIR_LABEL_KEYS {
                        labels.remove(*k);
                    }
                }
            }
        }
        {
            let core = self.core.clone();
            let address = addr.to_owned();
            let labels = json!({
                "herdr.space": "",
                "herdr.tab": "",
                "herdr.parked": "1",
                "herdr.trashed": trashed_at,
                "herdr.trash_space": trash_space,
                "herdr.trash_name": trash_name,
            });
            cx.background_executor()
                .spawn(async move {
                    if is_live {
                        if let Err(e) = Self::keep_with_labels_rpc(&core, &address, is_acp, false, labels) {
                            tracing::warn!("trash agent/terminal {address}: {e:#}");
                        }
                    } else {
                        let (l_method, l_key) = if is_acp { ("agent.label", "agent") } else { ("terminal.label", "terminal") };
                        if let Err(e) = core.call(l_method, json!({ l_key: address, "labels": labels })) {
                            tracing::warn!("trash label {address}: {e:#}");
                        }
                    }
                })
                .detach();
        }
        let mut list = mods::shared("agents.trash")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        list.retain(|v| v.get("address").and_then(Value::as_str) != Some(addr));
        list.insert(0, entry);
        self.save_trash_list(list, cx);
        let live_subs: Vec<String> = sub_addrs
            .into_iter()
            .filter(|a| self.live.contains_key(a) && !self.closing_terminals.contains_key(a))
            .collect();
        if !live_subs.is_empty() {
            self.kill(&live_subs, cx);
        } else if mods::publish_terminals(self.ordered_live_values()) {
            self.refresh_snapshot_mods(cx);
        }
    }

    /// Resolves the qualified main-agent address that owns paired sub-agent `sub_addr`.
    pub(super) fn resolve_pair_main_addr(&self, sub_addr: &str, rec: Option<&Value>) -> Option<String> {
        if let Some(m) = rec
            .and_then(|r| r.pointer("/labels/pair.main"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(qualify_peer_addr(m, sub_addr));
        }
        if let Some(p) = rec
            .and_then(|r| r.get("parent"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(qualify_peer_addr(p, sub_addr));
        }
        for (addr, candidate) in &self.live {
            if candidate
                .pointer("/labels/pair.sub")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_some_and(|s| qualify_peer_addr(s, addr) == sub_addr)
            {
                return Some(addr.clone());
            }
        }
        None
    }

    /// Terminates a paired sub-agent (`pair.role=sub`) or unbinds a pending placeholder (`pair-pending:<main>`),
    /// removing it from the sidebar list and clearing its main agent's pair binding/labels without placing it in trash.
    pub(super) fn close_pair_sub_agent(
        &mut self,
        addr: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (main_addr, doomed, closed_sub) = if let Some(raw_main) = addr.strip_prefix("pair-pending:") {
            let main = raw_main.trim().to_owned();
            if main.is_empty() || (!self.live.contains_key(&main) && !self.ended_acp.contains_key(&main)) {
                return Err(format!("no running terminal {addr:?}"));
            }
            // Both pair children (sub-agent and reviewer) close with the binding.
            let mut subs: Vec<String> = self
                .live
                .iter()
                .chain(self.ended_acp.iter())
                .filter(|(a, r)| is_pair_child_record(r) && is_sub_agent_of(a, r, &main))
                .map(|(a, _)| a.clone())
                .collect();
            let descendants = self.collect_descendant_sub_agents(&subs);
            for d in descendants {
                if !subs.contains(&d) {
                    subs.push(d);
                }
            }
            let closed_sub = subs.iter().find(|a| {
                self.live
                    .get(*a)
                    .or_else(|| self.ended_acp.get(*a))
                    .is_some_and(is_pair_sub_record)
            }).cloned().or_else(|| {
                self.live
                    .get(&main)
                    .and_then(|r| r.pointer("/labels/pair.sub"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| qualify_peer_addr(s, &main))
            });
            (Some(main), subs, closed_sub)
        } else {
            let Some(rec) = self.live.get(addr).or_else(|| self.ended_acp.get(addr)).cloned() else {
                return Err(format!("no running terminal {addr:?}"));
            };
            let main = self.resolve_pair_main_addr(addr, Some(&rec));
            let mut doomed = vec![addr.to_owned()];
            for d in self.collect_descendant_sub_agents(&[addr.to_owned()]) {
                if !doomed.contains(&d) {
                    doomed.push(d);
                }
            }
            // Unbinding the sub-agent also ends the independent reviewer (`pair.unbind` kills it core-side).
            if let Some(ref main_addr) = main {
                for (a, r) in self.live.iter().chain(self.ended_acp.iter()) {
                    if is_pair_reviewer_record(r) && is_sub_agent_of(a, r, main_addr) && !doomed.contains(a) {
                        doomed.push(a.clone());
                    }
                }
            }
            (main, doomed, Some(addr.to_owned()))
        };

        let doomed_targets: Vec<(String, bool)> = doomed
            .iter()
            .map(|a| {
                let is_direct_pair_child = self
                    .live
                    .get(a)
                    .or_else(|| self.ended_acp.get(a))
                    .is_some_and(is_pair_child_record);
                (a.clone(), is_direct_pair_child)
            })
            .collect();

        self.close_sub_agent_panes_and_peek(&doomed, window, cx);

        if !doomed.is_empty() {
            let mut trash_list = mods::shared("agents.trash")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            let before = trash_list.len();
            trash_list.retain(|v| {
                v.get("address")
                    .and_then(Value::as_str)
                    .is_none_or(|a| !doomed.iter().any(|d| d == a))
            });
            if trash_list.len() != before {
                self.save_trash_list(trash_list, cx);
            }
            for a in &doomed {
                if self.live.contains_key(a) {
                    self.closing_terminals.insert(a.clone(), false);
                }
            }
        }

        if let Some(ref main) = main_addr {
            self.pending_pair_unbind.insert(main.clone(), (closed_sub, Instant::now()));
            clear_pair_labels_on_record(self.live.get_mut(main));
        }

        if mods::publish_terminals(self.ordered_live_values()) {
            self.refresh_snapshot_mods(cx);
        }

        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let mut unbind_ok = false;
            if let Some(ref main) = main_addr {
                let core_unbind = core.clone();
                let main_rpc = main.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        let (machine, local_main) = match main_rpc.split_once('/') {
                            Some((m, tail)) => (Some(m.to_owned()), tail.to_owned()),
                            None => (None, main_rpc),
                        };
                        let mut params = json!({ "main": local_main, "killSub": true });
                        if let Some(m) = machine
                            && let Some(obj) = params.as_object_mut()
                        {
                            obj.insert("on".into(), json!(m));
                        }
                        core_unbind.call("pair.unbind", params)
                    })
                    .await;
                match res {
                    Ok(_) => unbind_ok = true,
                    Err(e) => tracing::warn!("pair.unbind {main}: {e:#}"),
                }
            }

            let mut any_kill_ok = false;
            for (address, is_direct_pair_child) in doomed_targets {
                // `pair.unbind { killSub: true }` already terminates every live `pair.role=sub|reviewer`
                // child of `main` on Core; only kill non-pair descendants or fall back when `unbind` failed.
                let ok = if unbind_ok && is_direct_pair_child {
                    true
                } else {
                    let core_kill = core.clone();
                    let addr_rpc = address.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            if is_acp_addr(&addr_rpc) {
                                core_kill.call("agent.kill", json!({ "agent": addr_rpc }))
                            } else {
                                core_kill.call("terminal.kill", json!({ "terminal": addr_rpc }))
                            }
                        })
                        .await;
                    if let Err(ref e) = result {
                        tracing::warn!("close pair sub kill {address}: {e:#}");
                    }
                    result.is_ok()
                };
                if ok {
                    any_kill_ok = true;
                }
                let _ = this.update(cx, |this, _| {
                    if (ok || unbind_ok) && this.live.contains_key(&address) {
                        this.closing_terminals.insert(address, true);
                    } else {
                        this.closing_terminals.remove(&address);
                    }
                });
            }

            if !unbind_ok && !any_kill_ok
                && let Some(main) = main_addr
            {
                let _ = this.update(cx, |this, _| {
                    this.pending_pair_unbind.remove(&main);
                });
            }
        })
        .detach();

        Ok(())
    }

    /// Disables the independent reviewer (`pair-reviewer-pending:<main>` placeholder or a live
    /// `pair.role=reviewer` record) **without unbinding the sub-agent**: closes the reviewer's
    /// panes/peek, clears only `pair.reviewer.*` labels on the main session, tells the core
    /// `pair.bind { reviewerEnabled: false }`, and kills the live reviewer.
    #[allow(clippy::too_many_lines)]
    pub(super) fn close_pair_reviewer_agent(
        &mut self,
        addr: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let main_addr = if let Some(raw_main) = addr.strip_prefix("pair-reviewer-pending:") {
            let main = raw_main.trim().to_owned();
            if main.is_empty() || (!self.live.contains_key(&main) && !self.ended_acp.contains_key(&main)) {
                return Err(format!("no running terminal {addr:?}"));
            }
            Some(main)
        } else {
            let Some(rec) = self.live.get(addr).or_else(|| self.ended_acp.get(addr)).cloned() else {
                return Err(format!("no running terminal {addr:?}"));
            };
            self.resolve_pair_main_addr(addr, Some(&rec))
        };
        let doomed: Vec<String> = match &main_addr {
            Some(main) => self
                .live
                .iter()
                .chain(self.ended_acp.iter())
                .filter(|(a, r)| is_pair_reviewer_record(r) && is_sub_agent_of(a, r, main))
                .map(|(a, _)| a.clone())
                .collect(),
            None => vec![addr.to_owned()],
        };

        self.close_sub_agent_panes_and_peek(&doomed, window, cx);
        if !doomed.is_empty() {
            let mut trash_list = mods::shared("agents.trash")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            let before = trash_list.len();
            trash_list.retain(|v| {
                v.get("address")
                    .and_then(Value::as_str)
                    .is_none_or(|a| !doomed.iter().any(|d| d == a))
            });
            if trash_list.len() != before {
                self.save_trash_list(trash_list, cx);
            }
            for a in &doomed {
                if self.live.contains_key(a) {
                    self.closing_terminals.insert(a.clone(), false);
                }
            }
        }

        if let Some(ref main) = main_addr {
            clear_pair_reviewer_labels_on_record(self.live.get_mut(main));
        }

        if mods::publish_terminals(self.ordered_live_values()) {
            self.refresh_snapshot_mods(cx);
        }

        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let mut bind_ok = false;
            if let Some(ref main) = main_addr {
                let core_bind = core.clone();
                let main_rpc = main.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        let (machine, local_main) = match main_rpc.split_once('/') {
                            Some((m, tail)) => (Some(m.to_owned()), tail.to_owned()),
                            None => (None, main_rpc),
                        };
                        let mut params = json!({ "main": local_main, "reviewerEnabled": false });
                        if let Some(m) = machine
                            && let Some(obj) = params.as_object_mut()
                        {
                            obj.insert("on".into(), json!(m));
                        }
                        core_bind.call("pair.bind", params)
                    })
                    .await;
                match res {
                    Ok(_) => bind_ok = true,
                    Err(e) => tracing::warn!("pair.bind reviewer-off {main}: {e:#}"),
                }
            }

            for address in doomed {
                let core_kill = core.clone();
                let addr_rpc = address.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        if is_acp_addr(&addr_rpc) {
                            core_kill.call("agent.kill", json!({ "agent": addr_rpc }))
                        } else {
                            core_kill.call("terminal.kill", json!({ "terminal": addr_rpc }))
                        }
                    })
                    .await;
                let ok = result.is_ok();
                if !ok
                    && let Err(ref e) = result
                {
                    tracing::warn!("close pair reviewer kill {address}: {e:#}");
                }
                let _ = this.update(cx, |this, _| {
                    if (ok || bind_ok) && this.live.contains_key(&address) {
                        this.closing_terminals.insert(address, true);
                    } else {
                        this.closing_terminals.remove(&address);
                    }
                });
            }
        })
        .detach();

        Ok(())
    }

    pub(super) fn trash_agent(&mut self, addr: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if addr.starts_with("pair-reviewer-pending:")
            || self
                .live
                .get(addr)
                .or_else(|| self.ended_acp.get(addr))
                .is_some_and(is_pair_reviewer_record)
        {
            return self.close_pair_reviewer_agent(addr, Some(window), cx);
        }
        if addr.starts_with("pair-pending:")
            || self
                .live
                .get(addr)
                .or_else(|| self.ended_acp.get(addr))
                .is_some_and(is_pair_sub_record)
        {
            return self.close_pair_sub_agent(addr, Some(window), cx);
        }
        let Some(rec) = self.live.get(addr).or_else(|| self.ended_acp.get(addr)).cloned() else {
            return Err(format!("no running terminal {addr:?}"));
        };
        let is_side_chat = is_side_chat_record(&rec);
        let owner_space = (!is_side_chat).then(|| self.resolve_agent_owner_space(addr, Some(&rec))).flatten();
        let entry = self.trash_snapshot(addr, &rec);
        let sub_addrs = self.collect_descendant_sub_agents(&[addr.to_owned()]);
        let mut exclude = vec![addr.to_owned()];
        exclude.extend(sub_addrs.clone());
        self.close_sub_agent_panes_and_peek(&sub_addrs, Some(window), cx);
        if self.peeked_agent.as_deref() == Some(addr) {
            self.close_overlay("terminal-peek", window, cx);
        }
        if let Some(pane) = self.model.any_pane_of(addr) {
            let machine = self.model.space_of(&pane).and_then(|s| s.machine.as_deref());
            self.require_document(machine)?;
            let keep_space_alive = self
                .model
                .space_of(&pane)
                .is_some_and(|sp| {
                    sp.tabs.len() == 1
                        && self.model.tab_of(&pane).is_some_and(|t| t.root.panes().len() == 1)
                        && (is_side_chat || self.space_has_active_workspace_agent(&sp.id, &exclude))
                });
            if keep_space_alive {
                let space_id = self.model.space_of(&pane).map(|s| s.id.clone()).unwrap_or_default();
                let _ = self.new_tab(Some(space_id), "", None, None, None, None, true, window);
            }
            self.model.remove_pane(&pane);
        }
        self.trash_detached(addr, entry, cx);
        if let Some(sp_id) = owner_space {
            self.close_space_if_no_active_agents(&sp_id, &exclude, cx);
        }
        Ok(())
    }

    /// The `"agent.purge"` command: permanently removes an agent, and when it was a
    /// workspace agent, synchronously closes the workspace it owned once nothing active
    /// remains there.
    pub(super) fn purge_agent_command(&mut self, t: &str, confirmed: bool, person: bool, window: &mut Window, cx: &mut Context<Self>) {
        if person && !confirmed && self.fork_worktree_info(t).is_some() {
            self.prompt_purge_fork_worktree(t, window, cx);
            return;
        }
        let rec_before = self.live.get(t).or_else(|| self.ended_acp.get(t)).cloned();
        let was_already_trashed =
            rec_before.as_ref().is_some_and(is_trashed_record) || (rec_before.is_none() && self.model.any_pane_of(t).is_none());
        let is_side_chat = rec_before.as_ref().is_some_and(is_side_chat_record);
        let is_pair_child = t.starts_with("pair-pending:")
            || t.starts_with("pair-reviewer-pending:")
            || rec_before.as_ref().is_some_and(is_pair_child_record);
        let owner_space = (!was_already_trashed && !is_side_chat && !is_pair_child)
            .then(|| self.resolve_agent_owner_space(t, rec_before.as_ref()))
            .flatten();
        let sub_addrs = self.collect_descendant_sub_agents(&[t.to_owned()]);
        let mut exclude = vec![t.to_owned()];
        exclude.extend(sub_addrs);
        if self.peeked_agent.as_deref() == Some(t) {
            self.close_overlay("terminal-peek", window, cx);
        }
        if let Some(pane) = self.model.any_pane_of(t) {
            let keep_space_alive = self
                .model
                .space_of(&pane)
                .is_some_and(|sp| {
                    sp.tabs.len() == 1
                        && self.model.tab_of(&pane).is_some_and(|tab| tab.root.panes().len() == 1)
                        && (is_side_chat || is_pair_child || self.space_has_active_workspace_agent(&sp.id, &exclude))
                });
            if keep_space_alive {
                let space_id = self.model.space_of(&pane).map(|s| s.id.clone()).unwrap_or_default();
                let _ = self.new_tab(Some(space_id), "", None, None, None, None, true, window);
            }
            self.model.remove_pane(&pane);
        }
        let r = self.purge_trashed_agent(t, cx).map(|()| json!({ "purged": t }));
        if r.is_ok()
            && let Some(sp_id) = owner_space
        {
            self.close_space_if_no_active_agents(&sp_id, &exclude, cx);
        }
        self.answer(r);
    }

    /// The `"tab.close"` command. Live agents are parked (never killed or trashed), plain
    /// shells end with their tab, ended ACP entries are dropped — and an ended workspace
    /// agent on the last tab closes its space synchronously once no active workspace
    /// agents remain anywhere in it.
    pub(super) fn close_tab_command(&mut self, id: &str, confirmed: Value, person: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.model.space_of(id) else {
            self.fail(format!("no tab {id:?}"));
            return;
        };
        let space_id = p.id.clone();
        let tab_addrs = self.model.tab(id).map(|c| model::any_addresses(&c.root)).unwrap_or_default();
        let live_agents: Vec<String> = tab_addrs
            .iter()
            .filter(|addr| {
                self.live.get(*addr).is_some_and(|r| {
                    !self.closing_terminals.contains_key(*addr) && !is_trashed_record(r) && (is_acp_addr(addr) || self.is_agent_pty(addr))
                })
            })
            .cloned()
            .collect();
        let ended_agents: Vec<String> = tab_addrs
            .iter()
            .filter(|addr| !live_agents.contains(addr) && is_acp_addr(addr) && self.ended_acp.contains_key(*addr))
            .cloned()
            .collect();
        let shell_ptys: Vec<String> = tab_addrs
            .into_iter()
            .filter(|addr| !live_agents.contains(&addr) && !ended_agents.contains(&addr))
            .collect();
        let ended_workspace_agents: Vec<String> = ended_agents
            .iter()
            .filter(|a| self.is_closing_workspace_agent(a, None))
            .cloned()
            .collect();
        let drop_ended = |this: &mut Self| {
            for addr in &ended_agents {
                this.ended_acp.remove(addr);
            }
        };
        if p.tabs.len() == 1 {
            if !live_agents.is_empty()
                || (!ended_workspace_agents.is_empty() && self.space_has_active_workspace_agent(&space_id, &ended_workspace_agents))
            {
                // Closing a tab NEVER kills or trashes any agent (ACP or CLI, including worktree
                // forks): agents are parked cleanly in the background; only plain shells end with
                // their tab. Closing the last tab keeps its space alive with a fresh tab.
                let _ = self.new_tab(Some(space_id.clone()), "", None, None, None, None, true, window);
                let _ = self.model.remove_tab(id);
                if !shell_ptys.is_empty() {
                    self.kill(&shell_ptys, cx);
                }
                self.park_agent_addresses(&live_agents, Some(&space_id), cx);
                drop_ended(self);
            } else if !ended_workspace_agents.is_empty() {
                // The last tab held an ended workspace agent and no active workspace agents
                // remain: close the space synchronously, without confirmation.
                let _ = self.model.remove_tab(id);
                if !shell_ptys.is_empty() {
                    self.kill(&shell_ptys, cx);
                }
                drop_ended(self);
            } else {
                let args = json!({ "id": space_id, "confirmed": confirmed });
                self.dispatch("space.close", &args, person, window, cx);
            }
            return;
        }
        let _ = self.model.remove_tab(id);
        if !shell_ptys.is_empty() {
            self.kill(&shell_ptys, cx);
        }
        self.park_agent_addresses(&live_agents, Some(&space_id), cx);
        drop_ended(self);
        if live_agents.is_empty() && !ended_workspace_agents.is_empty() {
            self.close_space_if_no_active_agents(&space_id, &ended_workspace_agents, cx);
        }
    }

    /// Handles the terminal of a pane closed inside a multi-pane tab: live agents park
    /// (keeping their space alive), ended workspace agents may close the space once nothing
    /// active remains, plain shells die with their pane.
    pub(super) fn close_split_pane_addr(&mut self, addr: &str, space_id: Option<&str>, cx: &mut Context<Self>) {
        if self
            .live
            .get(addr)
            .is_some_and(|r| !self.closing_terminals.contains_key(addr) && !is_trashed_record(r) && (is_acp_addr(addr) || self.is_agent_pty(addr)))
        {
            self.park_agent_addresses(&[addr.to_owned()], space_id, cx);
        } else if is_acp_addr(addr) && self.ended_acp.contains_key(addr) {
            let was_ws_agent = self.is_closing_workspace_agent(addr, None);
            self.ended_acp.remove(addr);
            if was_ws_agent
                && let Some(sp_id) = space_id
            {
                self.close_space_if_no_active_agents(sp_id, &[addr.to_owned()], cx);
            }
        } else {
            self.kill(&[addr.to_owned()], cx);
        }
    }

    pub(super) fn clear_trash_labels_for_side_chat(&mut self, addr: &str, cx: &mut Context<Self>) {
        let is_acp = is_acp_addr(addr);
        self.pending_trash.insert(addr.to_owned(), (String::new(), Instant::now()));
        if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut) {
            obj.insert("keep".into(), json!(false));
            let labels = obj.entry("labels").or_insert_with(|| json!({}));
            if let Some(labels) = labels.as_object_mut() {
                labels.insert("herdr.space".into(), json!(""));
                labels.insert("herdr.tab".into(), json!(""));
                labels.insert("herdr.parked".into(), json!("1"));
                labels.insert("herdr.trashed".into(), json!(""));
                labels.insert("herdr.trash_space".into(), json!(""));
                labels.insert("herdr.trash_name".into(), json!(""));
            }
        }
        let core = self.core.clone();
        let address = addr.to_owned();
        let labels = json!({
            "herdr.space": "",
            "herdr.tab": "",
            "herdr.parked": "1",
            "herdr.trashed": "",
            "herdr.trash_space": "",
            "herdr.trash_name": "",
        });
        cx.background_executor()
            .spawn(async move {
                let _ = Self::keep_with_labels_rpc(&core, &address, is_acp, false, labels);
            })
            .detach();
        if mods::publish_terminals(self.ordered_live_values()) {
            self.refresh_snapshot_mods(cx);
        }
    }

    pub(super) fn clear_trash_labels_and_keep(&mut self, addr: &str, space_id: &str, tab_id: &str, on: Option<&str>, cx: &mut Context<Self>) {
        let is_acp = is_acp_addr(addr);
        let local_sp = crate::mirror::local(space_id, on).to_owned();
        let local_tb = crate::mirror::local(tab_id, on).to_owned();
        self.pending_trash.insert(addr.to_owned(), (String::new(), Instant::now()));
        if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut) {
            obj.insert("keep".into(), json!(true));
            if obj.get("reason").and_then(Value::as_str) == Some("parked") {
                obj.insert("reason".into(), Value::Null);
                if is_acp && obj.get("pid").is_none_or(Value::is_null) {
                    obj.insert("raw_state".into(), json!("starting"));
                    obj.insert("status".into(), json!({ "state": "starting" }));
                }
            }
            let labels = obj.entry("labels").or_insert_with(|| json!({}));
            if let Some(labels) = labels.as_object_mut() {
                labels.insert("herdr.space".into(), json!(local_sp));
                labels.insert("herdr.owner_space".into(), json!(local_sp));
                labels.insert("herdr.tab".into(), json!(local_tb));
                labels.insert("herdr.parked".into(), json!(""));
                labels.insert("herdr.trashed".into(), json!(""));
                labels.insert("herdr.trash_space".into(), json!(""));
                labels.insert("herdr.trash_name".into(), json!(""));
            }
        }
        let untrash_guard = (!is_acp).then(|| self.core.begin_untrash(addr));
        let core = self.core.clone();
        let address = addr.to_owned();
        let labels = json!({
            "herdr.space": local_sp,
            "herdr.owner_space": local_sp,
            "herdr.tab": local_tb,
            "herdr.parked": "",
            "herdr.trashed": "",
            "herdr.trash_space": "",
            "herdr.trash_name": "",
        });
        cx.background_executor()
            .spawn(async move {
                let _guard = untrash_guard;
                let _ = Self::keep_with_labels_rpc(&core, &address, is_acp, true, labels);
            })
            .detach();
        if mods::publish_terminals(self.ordered_live_values()) {
            self.refresh_snapshot_mods(cx);
        }
    }

    pub(super) fn normalize_agent_program_key(raw: &str) -> &str {
        match raw.trim() {
            "claude-code" => "claude",
            "cursor-agent" => "cursor",
            "grok-build" => "grok",
            "qwen-code" => "qwen",
            "kiro-cli" => "kiro",
            "antigravity-cli" | "agy" | "agy.real" => "antigravity",
            "zcode-cli" => "zcode",
            "traecli" | "traex" | "trae-cli" => "trae",
            "oh-my-pi" => "omp",
            other => other,
        }
    }

    pub(super) fn unwrap_shell_agent_argv(argv: Vec<String>) -> Vec<String> {
        if argv.len() > 4 {
            let sh = windows_exe_stem(&argv[0]);
            let is_posix_shell = matches!(sh.as_str(), "sh" | "bash" | "zsh" | "fish" | "dash" | "ksh");
            if is_posix_shell
                && argv[1].starts_with('-')
                && argv[1].ends_with('c')
                && (argv[3] == argv[0]
                    || windows_exe_stem(&argv[3]) == sh
                    || argv[2].contains("\"$@\"")
                    || argv[2].contains("$argv"))
            {
                return argv[4..].to_vec();
            }
        }
        if argv.len() >= 3 {
            let sh = windows_exe_stem(&argv[0]);
            if matches!(sh.as_str(), "pwsh" | "powershell")
                && argv[argv.len() - 2].eq_ignore_ascii_case("-Command")
                && let Some(words) = crate::programs::powershell_words(&argv[argv.len() - 1])
                && !words.is_empty()
            {
                return words;
            }
            if sh == "cmd"
                && let Some(pos) = argv[1..].iter().position(|a| a.eq_ignore_ascii_case("/k") || a.eq_ignore_ascii_case("/c"))
            {
                let rest = &argv[pos + 2..];
                if rest.len() == 1 {
                    if let Some(words) = crate::programs::cmd_words(&rest[0]) {
                        return words;
                    }
                } else if !rest.is_empty() {
                    return rest.to_vec();
                }
            }
        }
        argv
    }
}
