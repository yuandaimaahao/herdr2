use super::*;

fn normalize_lexical_path(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::{Component, PathBuf};
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Checks whether a local directory `folder` is a linked git worktree via its `.git`
/// regular file (`gitdir: .../.git/worktrees/...`). Returns `(main_folder, branch)`.
fn resolve_local_git_worktree(folder: &str) -> Option<(String, String)> {
    let wt_dir = std::path::Path::new(folder);
    let dot_git = wt_dir.join(".git");
    if !std::fs::metadata(&dot_git).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let content = std::fs::read_to_string(&dot_git).ok()?;
    let raw_gitdir = content
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?
        .trim();
    if raw_gitdir.is_empty() {
        return None;
    }
    let gitdir_path = {
        let p = std::path::Path::new(raw_gitdir);
        if p.is_absolute() {
            normalize_lexical_path(p)
        } else {
            normalize_lexical_path(&wt_dir.join(p))
        }
    };
    let gitdir_norm = gitdir_path.to_string_lossy().replace('\\', "/");
    let Some((prefix, _)) = gitdir_norm.split_once("/.git/worktrees/") else {
        return None;
    };
    let main_folder = std::fs::read_to_string(gitdir_path.join("commondir"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .and_then(|rel| {
            let p = std::path::Path::new(&rel);
            let common = if p.is_absolute() {
                normalize_lexical_path(p)
            } else {
                normalize_lexical_path(&gitdir_path.join(p))
            };
            let common_norm = common.to_string_lossy().replace('\\', "/");
            let trimmed = common_norm.trim_end_matches('/');
            if let Some(root) = trimmed.strip_suffix("/.git") {
                Some(root.to_owned())
            } else {
                common
                    .parent()
                    .map(|par| par.to_string_lossy().replace('\\', "/"))
            }
        })
        .unwrap_or_else(|| prefix.to_owned());
    let main_folder = main_folder.trim_end_matches('/').to_owned();
    if main_folder.is_empty() || same_path(folder, &main_folder) {
        return None;
    }
    let branch = std::fs::read_to_string(gitdir_path.join("HEAD"))
        .ok()
        .and_then(|s| s.trim().strip_prefix("ref: refs/heads/").map(|b| b.trim().to_owned()))
        .unwrap_or_default();
    Some((main_folder, branch))
}

impl AppWindow {
    fn non_detached_branch(raw: &str) -> String {
        let s = raw.trim();
        if s.is_empty() || s == "(detached)" {
            String::new()
        } else {
            s.to_owned()
        }
    }

    fn space_effective_folder(&self, sp: &model::Space) -> String {
        if !sp.folder.trim().is_empty() {
            return sp.folder.trim().to_owned();
        }
        sp.tabs
            .iter()
            .flat_map(|c| c.root.panes())
            .find_map(|n| {
                self.model
                    .pane_folders
                    .get(&n.id)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| {
                        let a = n.any_terminal()?;
                        self.model
                            .folder_info
                            .get(a)
                            .map(|f| f.top.trim())
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .or_else(|| {
                                self.cwds
                                    .get(a)
                                    .map(|s| s.trim())
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                            })
                    })
            })
            .unwrap_or_default()
    }

    #[allow(clippy::too_many_arguments)]
    fn build_linked_worktree_close_spec(
        &self,
        space_id: &str,
        sp: &model::Space,
        worktree_folder: String,
        worktree_branch: String,
        main_folder: String,
        parent_space_id: Option<String>,
        main_name: String,
        machine: Option<String>,
    ) -> Value {
        let home_dir = home();
        let matched_main = parent_space_id
            .as_deref()
            .and_then(|mid| self.model.space(mid))
            .or_else(|| {
                (!main_folder.is_empty())
                    .then(|| {
                        self.model.spaces.iter().find(|s| {
                            s.id != space_id
                                && s.machine.as_deref() == machine.as_deref()
                                && same_path(&s.folder, &main_folder)
                        })
                    })
                    .flatten()
            });
        let main_space_id = parent_space_id.or_else(|| matched_main.map(|s| s.id.clone()));
        let main_space_name = if !main_name.is_empty() {
            main_name
        } else if let Some(ms) = matched_main {
            self.model.space_name(ms, &home_dir)
        } else if !main_folder.is_empty() {
            Self::wt_basename(&main_folder)
        } else {
            String::new()
        };
        let worktree_branch = Self::non_detached_branch(&worktree_branch);
        let worktree_name = if !sp.name.trim().is_empty() {
            sp.name.trim().to_owned()
        } else if !worktree_branch.is_empty() {
            worktree_branch.clone()
        } else {
            Self::wt_basename(&worktree_folder)
        };
        json!({
            "mod": "worktree",
            "kind": "dialog",
            "key": format!("wt-close-{space_id}"),
            "width": 580,
            "height": 540,
            "props": {
                "action": "close",
                "space": space_id,
                "worktreeSpaceId": space_id,
                "worktreeName": worktree_name,
                "worktreeFolder": worktree_folder,
                "worktreeBranch": worktree_branch,
                "mainSpaceId": main_space_id,
                "mainSpaceName": main_space_name,
                "mainFolder": main_folder,
                "machine": machine,
                "isSessionWorktree": false,
                "deleteWorktree": true,
                "deleteBranch": true,
            }
        })
    }

    /// Identifies whether `space_id` is a user/session linked git worktree (excluding
    /// daemon-managed Pair/Drove temp worktrees) and builds the exact `worktree` close
    /// confirmation dialog overlay spec used by the sidebar.
    pub(super) fn resolve_linked_worktree_close_spec(
        &self,
        space_id: &str,
        addr: Option<&str>,
        rec: Option<&Value>,
    ) -> Option<Value> {
        let sp = self.model.space(space_id)?;
        let sp_folder = self.space_effective_folder(sp);
        if !sp_folder.is_empty() && space_routing::is_managed_worker_worktree_path(&sp_folder) {
            return None;
        }

        // 1. Primary source (works for both local and SSH remote machines).
        if let Some(entry) = mods::shared("space.worktrees")
            .and_then(|v| v.get(space_id).cloned())
        {
            match entry.get("linked").and_then(Value::as_bool) {
                Some(true) => {
                    let wt_folder = entry
                        .get("worktreeFolder")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| sp_folder.clone());
                    if wt_folder.is_empty() || space_routing::is_managed_worker_worktree_path(&wt_folder) {
                        return None;
                    }
                    let branch = entry
                        .get("branch")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let main_folder = entry
                        .get("mainFolder")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("")
                        .to_owned();
                    let parent_space_id = entry
                        .get("parentSpaceId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let main_name = entry
                        .get("mainName")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("")
                        .to_owned();
                    let machine = sp.machine.clone().or_else(|| {
                        entry
                            .get("machine")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    });
                    return Some(self.build_linked_worktree_close_spec(
                        space_id,
                        sp,
                        wt_folder,
                        branch,
                        main_folder,
                        parent_space_id,
                        main_name,
                        machine,
                    ));
                }
                Some(false) => return None,
                None => {}
            }
        }

        // 2a. Fallback: agent's fork worktree lineage metadata (when non-managed and matching this space).
        let live_or_ended = rec
            .or_else(|| addr.and_then(|a| self.live.get(a).or_else(|| self.ended_acp.get(a))));
        let fork_info = live_or_ended
            .and_then(Self::extract_worktree_info)
            .or_else(|| addr.and_then(|a| self.fork_worktree_info(a)));
        if let Some((wt_path, wt_branch, _)) = fork_info
            && !space_routing::is_managed_worker_worktree_path(&wt_path)
            && (sp_folder.is_empty() || same_path(&sp_folder, &wt_path))
        {
            let mut main_folder = live_or_ended
                .and_then(|r| r.pointer("/lineage/worktree_origin"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            if main_folder.is_empty() && let Some(a) = addr {
                main_folder = mods::shared("agents.trash")
                    .and_then(|v| {
                        v.as_array()?
                            .iter()
                            .find(|e| e.get("address").and_then(Value::as_str) == Some(a))
                            .and_then(|e| e.pointer("/lineage/worktree_origin"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
            }
            let mut branch = wt_branch.unwrap_or_default();
            if sp.machine.is_none()
                && (main_folder.is_empty() || branch.is_empty())
                && let Some((git_main, git_branch)) = resolve_local_git_worktree(&wt_path)
            {
                if main_folder.is_empty() {
                    main_folder = git_main;
                }
                if branch.is_empty() {
                    branch = git_branch;
                }
            }
            return Some(self.build_linked_worktree_close_spec(
                space_id,
                sp,
                wt_path,
                branch,
                main_folder,
                None,
                String::new(),
                sp.machine.clone(),
            ));
        }

        // 2b. Fallback: local filesystem `.git` regular file check when `sp.machine.is_none()`.
        if sp.machine.is_none()
            && !sp_folder.is_empty()
            && let Some((main_folder, branch)) = resolve_local_git_worktree(&sp_folder)
        {
            return Some(self.build_linked_worktree_close_spec(
                space_id,
                sp,
                sp_folder,
                branch,
                main_folder,
                None,
                String::new(),
                None,
            ));
        }

        None
    }

    /// Resolves the linked-worktree close spec for any candidate agent address in `addrs`.
    pub(super) fn resolve_linked_worktree_close_spec_for_addrs(
        &self,
        space_id: &str,
        addrs: &[String],
    ) -> Option<Value> {
        for addr in addrs {
            let rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr));
            if let Some(spec) = self.resolve_linked_worktree_close_spec(space_id, Some(addr), rec) {
                return Some(spec);
            }
        }
        if addrs.is_empty() {
            return self.resolve_linked_worktree_close_spec(space_id, None, None);
        }
        None
    }

    /// Whether closing split-pane `addr` removes an ended workspace agent that leaves
    /// `space_id` with no active workspace agents remaining.
    pub(super) fn is_ended_workspace_agent_closing_space(&self, addr: &str, space_id: &str) -> bool {
        let is_live_agent = self.live.get(addr).is_some_and(|r| {
            !self.closing_terminals.contains_key(addr)
                && !is_trashed_record(r)
                && (is_acp_addr(addr) || self.is_agent_pty(addr))
        });
        !is_live_agent
            && is_acp_addr(addr)
            && self.ended_acp.contains_key(addr)
            && self.is_closing_workspace_agent(addr, None)
            && !self.space_has_active_workspace_agent(space_id, &[addr.to_owned()])
    }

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
