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
