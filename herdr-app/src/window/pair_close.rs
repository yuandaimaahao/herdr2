use super::*;

impl AppWindow {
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
}
