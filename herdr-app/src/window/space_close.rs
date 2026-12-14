use super::*;

impl AppWindow {
    /// A live ACP/CLI agent that belongs to its workspace: active agents (not side chats,
    /// paired sub-agents, or Drove workers) own the space they resolve to, and a space whose
    /// agents are all gone may close with them.
    pub(super) fn is_active_workspace_agent(&self, addr: &str, rec: &Value) -> bool {
        self.is_live_active_agent(addr, rec) && !is_side_chat_record(rec) && !is_pair_child_record(rec) && !is_drove_worker_record(rec)
    }

    /// Whether `addr` names a workspace agent at the moment of its closing (process exit,
    /// purge, or a mounted pane going away). Side chats, paired sub-agents, and Drove
    /// workers never close their workspace; plain shells never do either.
    pub(super) fn is_closing_workspace_agent(&self, addr: &str, record: Option<&Value>) -> bool {
        let rec = record.or_else(|| self.live.get(addr)).or_else(|| self.ended_acp.get(addr));
        if rec.is_some_and(|r| is_side_chat_record(r) || is_pair_child_record(r) || is_drove_worker_record(r)) {
            return false;
        }
        if is_acp_addr(addr) || rec.is_some_and(|r| r.get("acp").and_then(Value::as_bool) == Some(true)) {
            return true;
        }
        if self.is_agent_pty(addr) || self.model.agents.contains_key(addr) {
            return true;
        }
        rec.is_some_and(|r| {
            r.pointer("/program/agent").and_then(Value::as_bool) == Some(true)
                || program_of(r.get("status").unwrap_or(&Value::Null), r.get("argv"))
                    .get("agent")
                    .and_then(Value::as_bool)
                    == Some(true)
        })
    }

    /// The space an agent belongs to at call time: its mounted pane's space, else where
    /// its record resolves (labels, lineage, folder).
    pub(super) fn resolve_agent_owner_space(&self, addr: &str, rec: Option<&Value>) -> Option<String> {
        if let Some(sp) = self.model.any_pane_of(addr).and_then(|p| self.model.space_of(&p)) {
            return Some(sp.id.clone());
        }
        rec.and_then(|r| self.resolve_agent_space(addr, r)).map(|sp| sp.id.clone())
    }

    /// Whether `space_id` still holds a workspace agent that should keep it open: mounted
    /// live agents, ACP agents just born (not yet listed), and unmounted/parked live agents
    /// that resolve to it — all minus `exclude_addrs`.
    pub(super) fn space_has_active_workspace_agent(&self, space_id: &str, exclude_addrs: &[String]) -> bool {
        let Some(sp) = self.model.space(space_id) else {
            return false;
        };
        let machine = sp.machine.as_deref();
        for c in &sp.tabs {
            for n in c.root.panes() {
                let Some(a) = n.any_terminal() else { continue };
                if exclude_addrs.iter().any(|e| e == a) || self.closing_terminals.contains_key(a) {
                    continue;
                }
                if let Some(rec) = self.live.get(a) {
                    if self.is_active_workspace_agent(a, rec) {
                        return true;
                    }
                } else if n.acp_terminal().is_some() && !self.ended_acp.contains_key(a) && self.just_born(a) {
                    return true;
                }
            }
        }
        for (a, rec) in &self.live {
            if exclude_addrs.iter().any(|e| e == a) || !self.is_active_workspace_agent(a, rec) {
                continue;
            }
            if a.split_once('/').map(|(mc, _)| mc) != machine {
                continue;
            }
            if self.model.any_pane_of(a).is_some() {
                continue;
            }
            if self.resolve_agent_space(a, rec).is_some_and(|resolved| resolved.id == sp.id) {
                return true;
            }
        }
        false
    }

    /// Closes `space_id` synchronously when nothing in it would keep it alive: no mounted
    /// or parked active workspace agents (beyond `exclude_addrs`). Its plain shell PTYs are
    /// killed, its live agents are parked into the trash, its ended ACP entries dropped.
    /// Returns whether the space closed.
    pub(super) fn close_space_if_no_active_agents(&mut self, space_id: &str, exclude_addrs: &[String], cx: &mut Context<Self>) -> bool {
        let Some(sp) = self.model.space(space_id) else {
            return false;
        };
        let machine = sp.machine.clone();
        if self.require_document(machine.as_deref()).is_err() {
            return false;
        }
        if self.space_has_active_workspace_agent(space_id, exclude_addrs) {
            return false;
        }
        let addrs = self.model.remove_space(space_id);
        let mut shell_ptys: Vec<String> = Vec::new();
        for addr in addrs {
            if exclude_addrs.iter().any(|e| e == &addr) {
                continue;
            }
            self.ended_acp.remove(&addr);
            if self.live.contains_key(&addr) && !self.closing_terminals.contains_key(&addr) {
                if self.live.get(&addr).is_some_and(is_trashed_record) {
                    continue;
                }
                if is_acp_addr(&addr) || self.is_agent_pty(&addr) {
                    let Some(rec) = self.live.get(&addr).cloned() else { continue };
                    if is_side_chat_record(&rec) || is_pair_child_record(&rec) || is_drove_worker_record(&rec) {
                        shell_ptys.push(addr);
                    } else {
                        let snap = self.trash_snapshot(&addr, &rec);
                        self.trash_detached(&addr, snap, cx);
                    }
                } else {
                    shell_ptys.push(addr);
                }
            }
        }
        if !shell_ptys.is_empty() {
            self.kill(&shell_ptys, cx);
        }
        true
    }

    /// Snapshots where every live workspace agent currently belongs, before a fresh listing
    /// replaces `live`: address -> (space id, whether it was mounted in a pane).
    pub(super) fn collect_active_workspace_agent_spaces(&self) -> HashMap<String, (String, bool)> {
        let mut out = HashMap::new();
        for (addr, rec) in &self.live {
            if !self.is_active_workspace_agent(addr, rec) {
                continue;
            }
            let was_mounted = self.model.any_pane_of(addr).is_some();
            if let Some(sp_id) = self.resolve_agent_owner_space(addr, Some(rec)) {
                out.insert(addr.clone(), (sp_id, was_mounted));
            }
        }
        out
    }

    /// After a listing replaced `live`, closes the spaces of agents that went away since:
    /// unmounted/parked agents that exited, and agents trashed externally (still mounted or
    /// not). Mounted agents disappearing are confirmed via `terminal_ended`/`checked_closed`
    /// instead, so partial listings never close their spaces early.
    pub(super) fn reconcile_closed_agents_after_listing(&mut self, prev_agents: HashMap<String, (String, bool)>, cx: &mut Context<Self>) -> bool {
        let mut candidate_spaces: Vec<String> = Vec::new();
        for (addr, (sp_id, was_mounted)) in &prev_agents {
            let externally_trashed = self.live.get(addr).is_some_and(is_trashed_record);
            let unmounted_gone = !was_mounted && !self.live.contains_key(addr) && !self.just_born(addr);
            if (externally_trashed || unmounted_gone) && !candidate_spaces.contains(sp_id) {
                candidate_spaces.push(sp_id.clone());
            }
        }
        let mut closed_any = false;
        for sp_id in candidate_spaces {
            closed_any |= self.close_space_if_no_active_agents(&sp_id, &[], cx);
        }
        closed_any
    }
}
