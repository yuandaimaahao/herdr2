use super::*;

impl AppWindow {
    /// Suppresses stale `pair.*` / `pair.reviewer.*` snapshots while an async unbind or
    /// reviewer-off RPC is in flight, clearing suppression as soon as a fresh child appears.
    pub(super) fn reconcile_pending_pair_closes(&mut self, now_pending: Instant) {
        self.pending_pair_unbind.retain(|addr, (closed_sub, at)| {
            let Some(rec) = self.live.get(addr) else {
                return false;
            };
            let has_pair_agent = rec
                .pointer("/labels/pair.agent")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            let live_sub = rec
                .pointer("/labels/pair.sub")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| qualify_peer_addr(s, addr));
            if !has_pair_agent && live_sub.is_none() {
                return false;
            }
            if let Some(cur) = live_sub.as_deref()
                && closed_sub.as_deref() != Some(cur)
            {
                return false;
            }
            let has_new_live_sub = self.live.iter().any(|(sub_a, sub_r)| {
                !self.closing_terminals.contains_key(sub_a)
                    && is_pair_sub_record(sub_r)
                    && is_sub_agent_of(sub_a, sub_r, addr)
                    && closed_sub.as_deref() != Some(sub_a.as_str())
            });
            if has_new_live_sub {
                return false;
            }
            now_pending.saturating_duration_since(*at) < Duration::from_secs(3)
        });
        for addr in self.pending_pair_unbind.keys() {
            clear_pair_labels_on_record(self.live.get_mut(addr));
        }
        self.pending_pair_reviewer_off.retain(|addr, (closed_rev, at)| {
            let Some(rec) = self.live.get(addr) else {
                return false;
            };
            let has_rev_agent = rec
                .pointer("/labels/pair.reviewer.agent")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            let live_rev = rec
                .pointer("/labels/pair.reviewer")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| qualify_peer_addr(s, addr));
            if !has_rev_agent && live_rev.is_none() {
                return false;
            }
            if let Some(cur) = live_rev.as_deref()
                && closed_rev.as_deref() != Some(cur)
            {
                return false;
            }
            now_pending.saturating_duration_since(*at) < Duration::from_secs(3)
        });
        for addr in self.pending_pair_reviewer_off.keys() {
            clear_pair_reviewer_labels_on_record(self.live.get_mut(addr));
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
            for key in ["/labels/pair.sub", "/labels/pair.reviewer"] {
                if candidate
                    .pointer(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_some_and(|s| qualify_peer_addr(s, addr) == sub_addr)
                {
                    return Some(addr.clone());
                }
            }
        }
        None
    }

    fn main_has_unresolved_pair_work(&self, main_addr: &str) -> bool {
        let Some(rec) = self.live.get(main_addr) else {
            return false;
        };
        if rec.pointer("/labels/pair.takeover").and_then(Value::as_str) == Some("1") {
            return true;
        }
        let phase = rec.pointer("/labels/pair.phase").and_then(Value::as_str).unwrap_or("");
        if matches!(phase, "pending" | "taken_over" | "recovery_failed" | "dispatching" | "reviewing" | "blocked") {
            return true;
        }
        let status = rec.pointer("/labels/pair.status").and_then(Value::as_str).unwrap_or("");
        matches!(status, "dispatching" | "reviewing" | "blocked")
    }

    fn normalize_wt_path(path: &str) -> String {
        path.trim().replace('\\', "/").trim_end_matches('/').to_owned()
    }

    pub(super) fn wt_basename(path: &str) -> String {
        let norm = Self::normalize_wt_path(path);
        norm.rsplit('/').next().unwrap_or("").to_owned()
    }

    fn agent_display_name(rec: Option<&Value>, addr: &str) -> String {
        let short = addr.rsplit('/').next().unwrap_or(addr);
        let Some(r) = rec else {
            return short.to_owned();
        };
        for p in [
            "/custom_name",
            "/labels/herdr.name",
            "/semantic_title",
            "/program/name",
            "/app",
            "/agent",
        ] {
            if let Some(s) = r.pointer(p).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                return s.to_owned();
            }
        }
        if let Some(title) = r.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty() && *s != addr) {
            return title.to_owned();
        }
        short.to_owned()
    }

    fn pair_sub_entry(&self, addr: &str) -> Value {
        let rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr));
        let short = addr.rsplit('/').next().unwrap_or(addr);
        let role = rec
            .and_then(|r| r.pointer("/labels/pair.role"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("sub");
        let is_acp = rec
            .and_then(|r| r.get("acp"))
            .and_then(Value::as_bool)
            .unwrap_or_else(|| is_acp_addr(addr));
        let live = rec.is_some_and(|r| r.get("state").and_then(Value::as_str) != Some("finished"));
        let status = rec
            .and_then(|r| {
                r.get("status")
                    .and_then(|s| s.as_str().or_else(|| s.get("state").and_then(Value::as_str)))
            })
            .unwrap_or("idle");
        json!({
            "address": addr,
            "shortId": short,
            "displayName": Self::agent_display_name(rec, addr),
            "role": role,
            "kind": if is_acp { "acp" } else { "cli" },
            "live": live,
            "status": status,
        })
    }

    fn sub_managed_worktree_root(&self, addr: &str) -> Option<String> {
        let rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr));
        if let Some(r) = rec {
            for ptr in ["/lineage/worktree_path", "/cwd", "/foreground/cwd", "/last_cwd"] {
                if let Some(p) = r.pointer(ptr).and_then(Value::as_str)
                    && let Some(root) = space_routing::managed_worker_worktree_root(p)
                {
                    return Some(root);
                }
            }
        }
        if let Some(cwd) = self.cwds.get(addr)
            && let Some(root) = space_routing::managed_worker_worktree_root(cwd)
        {
            return Some(root);
        }
        if let Some(pane_id) = self.model.any_pane_of(addr)
            && let Some(cwd) = self.model.pane_folders.get(&pane_id)
            && let Some(root) = space_routing::managed_worker_worktree_root(cwd)
        {
            return Some(root);
        }
        None
    }

    fn resolve_pair_temp_worktree_spec(
        &self,
        addr: &str,
        main_addr: Option<&str>,
        doomed: &[String],
        closed_sub: Option<&str>,
    ) -> Option<Value> {
        let mut candidates: Vec<&str> = Vec::new();
        if let Some(s) = closed_sub {
            candidates.push(s);
        }
        for a in doomed {
            if !candidates.contains(&a.as_str()) {
                candidates.push(a.as_str());
            }
        }
        if !addr.starts_with("pair-pending:") && !candidates.contains(&addr) {
            candidates.push(addr);
        }

        let record_wt_root = candidates.iter().find_map(|a| self.sub_managed_worktree_root(a));

        let discovered = mods::shared("space.discoveredWorktrees");
        let mut matched_entry: Option<&Value> = None;
        let mut fallback_main_match: Option<&Value> = None;
        if let Some(map) = discovered.as_ref().and_then(Value::as_object) {
            for arr in map.values().filter_map(Value::as_array) {
                for entry in arr {
                    let Some(raw_path) = entry.get("path").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(entry_root) = space_routing::managed_worker_worktree_root(raw_path) else {
                        continue;
                    };
                    let is_temp = entry.get("isTempWorktree").and_then(Value::as_bool).unwrap_or(true);
                    if !is_temp {
                        continue;
                    }
                    if let Some(ref want) = record_wt_root
                        && Self::normalize_wt_path(&entry_root) == Self::normalize_wt_path(want)
                    {
                        matched_entry = Some(entry);
                        break;
                    }
                    let sub_hit = entry
                        .get("subAgentAddr")
                        .and_then(Value::as_str)
                        .is_some_and(|s| candidates.contains(&s))
                        || entry
                            .get("subAgents")
                            .and_then(Value::as_array)
                            .is_some_and(|subs| {
                                subs.iter()
                                    .filter_map(|s| s.get("address").and_then(Value::as_str))
                                    .any(|s| candidates.contains(&s))
                            });
                    if sub_hit {
                        matched_entry = Some(entry);
                        continue;
                    }
                    if fallback_main_match.is_none()
                        && let Some(m) = main_addr
                        && entry.get("mainAgentAddr").and_then(Value::as_str) == Some(m)
                    {
                        fallback_main_match = Some(entry);
                    }
                }
                if matched_entry.is_some()
                    && record_wt_root.as_deref().is_some_and(|want| {
                        matched_entry
                            .and_then(|e| e.get("path").and_then(Value::as_str))
                            .and_then(space_routing::managed_worker_worktree_root)
                            .is_some_and(|er| Self::normalize_wt_path(&er) == Self::normalize_wt_path(want))
                    })
                {
                    break;
                }
            }
        }
        let entry = matched_entry.or(fallback_main_match);
        let wt_path = entry
            .and_then(|e| e.get("path").and_then(Value::as_str))
            .and_then(space_routing::managed_worker_worktree_root)
            .or(record_wt_root)?;

        let machine = entry
            .and_then(|e| e.get("machine").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                main_addr
                    .and_then(|m| m.rsplit_once('/').map(|(mach, _)| mach.to_owned()))
                    .or_else(|| closed_sub.and_then(|s| s.rsplit_once('/').map(|(mach, _)| mach.to_owned())))
            });

        let main_rec = main_addr.and_then(|m| self.live.get(m).or_else(|| self.ended_acp.get(m)));
        let main_folder = entry
            .and_then(|e| {
                e.get("mainAgentFolder")
                    .or_else(|| e.get("mainFolder"))
                    .and_then(Value::as_str)
            })
            .filter(|s| !s.trim().is_empty())
            .map(Self::normalize_wt_path)
            .or_else(|| {
                main_rec.and_then(|r| {
                    ["/lineage/worktree_path", "/foreground/cwd", "/cwd", "/last_cwd"]
                        .into_iter()
                        .filter_map(|ptr| r.pointer(ptr).and_then(Value::as_str))
                        .find(|p| !p.trim().is_empty() && !space_routing::is_managed_worker_worktree_path(p))
                        .map(Self::normalize_wt_path)
                })
            })
            .or_else(|| {
                main_addr
                    .and_then(|m| self.cwds.get(m))
                    .filter(|p| !p.trim().is_empty() && !space_routing::is_managed_worker_worktree_path(p))
                    .map(|p| Self::normalize_wt_path(p))
            })
            .unwrap_or_default();

        let main_space = entry
            .and_then(|e| e.get("mainSpaceId").and_then(Value::as_str))
            .and_then(|id| self.model.spaces.iter().find(|s| s.id == id))
            .or_else(|| {
                (!main_folder.is_empty()).then(|| {
                    self.model.spaces.iter().find(|s| {
                        s.machine.as_deref() == machine.as_deref()
                            && Self::normalize_wt_path(&s.folder) == main_folder
                    })
                }).flatten()
            })
            .or_else(|| {
                main_rec
                    .and_then(|r| r.pointer("/labels/herdr.space").and_then(Value::as_str))
                    .and_then(|id| self.model.spaces.iter().find(|s| s.id == id))
            });

        let main_space_id = entry
            .and_then(|e| e.get("mainSpaceId").and_then(Value::as_str))
            .map(str::to_owned)
            .or_else(|| main_space.map(|s| s.id.clone()));
        let main_space_name = entry
            .and_then(|e| e.get("mainSpaceName").and_then(Value::as_str))
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| main_space.map(|s| s.name.clone()).filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| Self::wt_basename(&main_folder));

        let mut sub_agents: Vec<Value> = entry
            .and_then(|e| e.get("subAgents").and_then(Value::as_array))
            .cloned()
            .unwrap_or_default();
        for a in doomed {
            let exists = sub_agents.iter().any(|s| s.get("address").and_then(Value::as_str) == Some(a.as_str()));
            if !exists {
                sub_agents.push(self.pair_sub_entry(a));
            }
        }
        if sub_agents.is_empty()
            && let Some(s) = closed_sub
        {
            sub_agents.push(self.pair_sub_entry(s));
        }

        let sub_agent_addr = entry
            .and_then(|e| e.get("subAgentAddr").and_then(Value::as_str))
            .map(str::to_owned)
            .or_else(|| closed_sub.map(str::to_owned))
            .or_else(|| sub_agents.first().and_then(|s| s.get("address").and_then(Value::as_str)).map(str::to_owned));
        let worktree_name = entry
            .and_then(|e| e.get("subAgentName").or_else(|| e.get("name")).and_then(Value::as_str))
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                sub_agents.first().and_then(|s| {
                    let name = s.get("displayName").and_then(Value::as_str).unwrap_or("");
                    let short = s.get("shortId").and_then(Value::as_str).unwrap_or("");
                    if !name.is_empty() && !short.is_empty() {
                        Some(format!("{name} ({short})"))
                    } else if !name.is_empty() {
                        Some(name.to_owned())
                    } else {
                        None
                    }
                })
            })
            .unwrap_or_else(|| Self::wt_basename(&wt_path));
        let worktree_branch = if entry.and_then(|e| e.get("detached").and_then(Value::as_bool)) == Some(true) {
            String::new()
        } else {
            entry
                .and_then(|e| e.get("branch").and_then(Value::as_str))
                .filter(|s| !s.trim().is_empty() && *s != "(detached)")
                .unwrap_or("")
                .to_owned()
        };
        let main_agent_name = entry
            .and_then(|e| e.get("mainAgentName").and_then(Value::as_str))
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| main_addr.map(|m| Self::agent_display_name(main_rec, m)).unwrap_or_default());

        Some(json!({
            "mod": "worktree",
            "kind": "dialog",
            "key": format!("wt-close-temp-{}-{wt_path}", machine.as_deref().unwrap_or("local")),
            "width": 580,
            "height": 580,
            "props": {
                "action": "close",
                "space": Value::Null,
                "worktreeSpaceId": Value::Null,
                "worktreeName": worktree_name,
                "worktreeFolder": wt_path,
                "worktreeBranch": worktree_branch,
                "mainSpaceId": main_space_id,
                "mainSpaceName": main_space_name,
                "mainFolder": main_folder,
                "machine": machine,
                "isSessionWorktree": false,
                "isTempWorktree": true,
                "subAgentAddr": sub_agent_addr,
                "subAgents": sub_agents,
                "mainAgentAddr": main_addr,
                "mainAgentName": main_agent_name,
                "deleteWorktree": true,
                "deleteBranch": true,
            }
        }))
    }

    fn show_pair_unbind_error_toast(
        &mut self,
        main: &str,
        err: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_zh = self.person.language == settings::Language::ZhCn;
        let note = json!({
            "title": if is_zh { "解绑副手失败" } else { "Failed to unbind sub-agent" },
            "body": format!("{main}: {err}"),
            "level": "error",
        });
        self.open_overlay(
            mods::new_overlay_id(),
            json!({ "kind": "toast", "width": 388, "notification": note }),
            window,
            cx,
        );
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

        // Guard against silently destroying a pending unmerged candidate, active Main takeover,
        // or in-flight dispatch from the sidebar close button (#3): route through PairDialog.
        if let Some(ref main) = main_addr
            && self.main_has_unresolved_pair_work(main)
        {
            if let Some(win) = window {
                self.open_overlay(
                    mods::new_overlay_id(),
                    json!({
                        "mod": "pair",
                        "kind": "dialog",
                        "width": 540,
                        "props": { "main": main }
                    }),
                    win,
                    cx,
                );
                return Ok(());
            }
            return Err("resolve pending candidate, active dispatch, or main takeover before unbinding".into());
        }

        let temp_spec = if window.is_some() {
            self.resolve_pair_temp_worktree_spec(addr, main_addr.as_deref(), &doomed, closed_sub.as_deref())
        } else {
            None
        };
        if let Some(spec) = temp_spec
            && let Some(win) = window
        {
            self.open_overlay(mods::new_overlay_id(), spec, win, cx);
            return Ok(());
        }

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

        let toast_handle = window.as_ref().and_then(|w| w.window_handle().downcast::<Self>());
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

        let saved_main_labels = main_addr
            .as_ref()
            .and_then(|m| self.live.get(m))
            .and_then(|r| r.get("labels"))
            .cloned();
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
                        let (machine, local_main) = match main_rpc.rsplit_once('/') {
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
                    Err(e) => {
                        tracing::warn!("pair.unbind {main}: {e:#}");
                        let err_text = format!("{e:#}");
                        // Never bypass a Core refusal (e.g. pending candidate / takeover) by
                        // falling through to force-killing the sub-agent (#3).
                        let _ = this.update(cx, |this, cx| {
                            this.pending_pair_unbind.remove(main);
                            if let Some(ref labels) = saved_main_labels
                                && let Some(rec) = this.live.get_mut(main).and_then(Value::as_object_mut)
                            {
                                rec.insert("labels".into(), labels.clone());
                            }
                            for (a, _) in &doomed_targets {
                                this.closing_terminals.remove(a);
                            }
                            if mods::publish_terminals(this.ordered_live_values()) {
                                this.refresh_snapshot_mods(cx);
                            }
                        });
                        if let Some(wh) = toast_handle {
                            let _ = wh.update(cx, |this, window, cx| {
                                this.show_pair_unbind_error_toast(main, &err_text, window, cx);
                            });
                        }
                        return;
                    }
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

        let saved_rev_labels = main_addr
            .as_ref()
            .and_then(|m| self.live.get(m))
            .and_then(|r| r.get("labels"))
            .cloned();
        let closed_rev = if addr.starts_with("pair-reviewer-pending:") {
            doomed.first().cloned()
        } else {
            Some(addr.to_owned())
        };
        if let Some(ref main) = main_addr {
            self.pending_pair_reviewer_off.insert(main.clone(), (closed_rev, Instant::now()));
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
                        let (machine, local_main) = match main_rpc.rsplit_once('/') {
                            Some((m, tail)) => (Some(m.to_owned()), tail.to_owned()),
                            None => (None, main_rpc),
                        };
                        // Reviewer-only updates never start or interrupt the worker (#4); eager
                        // bind semantics apply only to normal worker binds.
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
                    Err(e) => {
                        tracing::warn!("pair.bind reviewer-off {main}: {e:#}");
                        let _ = this.update(cx, |this, cx| {
                            this.pending_pair_reviewer_off.remove(main);
                            if let Some(ref labels) = saved_rev_labels
                                && let Some(rec) = this.live.get_mut(main).and_then(Value::as_object_mut)
                            {
                                rec.insert("labels".into(), labels.clone());
                            }
                            for a in &doomed {
                                this.closing_terminals.remove(a);
                            }
                            if mods::publish_terminals(this.ordered_live_values()) {
                                this.refresh_snapshot_mods(cx);
                            }
                        });
                        return;
                    }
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
}
