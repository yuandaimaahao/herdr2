use super::*;

/// Extracts the managed Pair/Drove isolated worktree root directory from `path` (even when
/// `path` points to a subdirectory inside it). User-created worktrees return `None`.
pub(super) fn managed_worker_worktree_root(path: &str) -> Option<String> {
    let norm = path.trim().replace('\\', "/");
    if norm.is_empty() {
        return None;
    }
    let prefix = if norm.starts_with("//") {
        "//"
    } else if norm.starts_with('/') {
        "/"
    } else {
        ""
    };
    let segs: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    for (i, seg) in segs.iter().enumerate() {
        let is_root = if seg.starts_with("herdr2-wt-") {
            seg.starts_with("herdr2-wt-provider-")
                || seg.starts_with("herdr2-wt-harness-")
                || (i >= 1
                    && matches!(segs[i - 1], "worktrees" | "explore" | "verify")
                    && segs[..i - 1].iter().any(|p| matches!(*p, "pair" | "drove") || p.contains("herdr2")))
                || (i >= 2 && segs[i - 2] == "worktrees" && segs[..i - 2].contains(&"drove"))
        } else {
            seg.starts_with("drove-") && i >= 1 && segs[i - 1].ends_with(".worktrees")
        };
        if is_root {
            return Some(format!("{prefix}{}", segs[..=i].join("/")));
        }
    }
    None
}

/// Returns `true` for daemon-owned Pair/Drove isolated worktree directories (or paths inside
/// them) so they never become standalone workspaces or hijack a real workspace's folder.
/// User-created worktrees (`~/.herdr/worktrees/...`, `.../worktrees/forks/...`) return `false`.
pub(super) fn is_managed_worker_worktree_path(path: &str) -> bool {
    managed_worker_worktree_root(path).is_some()
}

impl AppWindow {
    /// Synchronizes `model.pane_folders` from known live terminal/ACP `cwds` (or core records)
    /// across all panes before `publish()` or `save()` computes unnamed workspace names.
    pub(super) fn note_pane_folders(&mut self) {
        let panes: Vec<(String, String)> = self
            .model
            .tabs()
            .flat_map(|c| c.root.panes())
            .filter_map(|n| Some((n.id.clone(), n.any_terminal()?.to_owned())))
            .collect();
        self.model.pane_folders.retain(|p, _| panes.iter().any(|(id, _)| id == p));
        for (pane, addr) in panes {
            let cwd = self
                .cwds
                .get(&addr)
                .filter(|s| !s.is_empty())
                .cloned()
                .or_else(|| self.live.get(&addr).and_then(|r| self.agent_live_cwd(&addr, r)));
            if let Some(cwd) = cwd {
                self.model.pane_folders.insert(pane, cwd);
            }
        }
    }

    pub(super) fn space_matches_worktree(&self, pr: &model::Space, wt_path: &str, machine: Option<&str>) -> bool {
        if pr.machine.as_deref() != machine {
            return false;
        }
        if same_path(&pr.folder, wt_path) {
            return true;
        }
        if pr.folder.is_empty()
            && let Some(first) = pr.tabs.iter().flat_map(|c| c.root.panes()).next()
        {
            if self.model.pane_folders.get(&first.id).is_some_and(|f| same_path(f, wt_path)) {
                return true;
            }
            if let Some(addr) = first.any_terminal()
                && (self.model.folder_info.get(addr).is_some_and(|f| same_path(&f.top, wt_path))
                    || self.cwds.get(addr).is_some_and(|f| same_path(f, wt_path)))
            {
                return true;
            }
        }
        false
    }

    /// Resolves the single authoritative space for an unmounted/parked agent using strict priority tiers:
    /// 1. Isolated worktree (`lineage.worktree_path`)
    /// 2. Explicit ownership labels (`herdr.space` -> `herdr.owner_space`)
    /// 3. Parent / lineage parent space
    /// 4. Legacy `where` label space name (when uniquely matching a space on the same machine)
    /// 5. Most specific folder match across spaces on the same machine (never blindly first-match)
    pub(super) fn resolve_agent_space(&self, addr: &str, rec: &Value) -> Option<&model::Space> {
        let machine = addr.split_once('/').map(|(mc, _)| mc);
        let on_machine = |pr: &&model::Space| pr.machine.as_deref() == machine;

        // Tier 1: isolated fork worktree owns its dedicated space when one exists.
        if let Some(wt_path) = rec
            .pointer("/lineage/worktree_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Some(sp) = self.model.spaces.iter().find(|pr| self.space_matches_worktree(pr, wt_path, machine))
        {
            return Some(sp);
        }

        // Tier 2: explicit space ownership labels (checked across ALL spaces before any heuristic).
        for label_ptr in ["/labels/herdr.space", "/labels/herdr.owner_space"] {
            if let Some(local_id) = rec.pointer(label_ptr).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                && let Some(sp) = self
                    .model
                    .spaces
                    .iter()
                    .filter(on_machine)
                    .filter(|pr| !is_managed_worker_worktree_path(&pr.folder))
                    .find(|pr| crate::mirror::local(&pr.id, machine) == local_id || pr.id == local_id)
            {
                return Some(sp);
            }
        }

        // Tier 3: parent or lineage parent space.
        // Exception: when a plain shell PTY spawns an ACP agent in a different directory outside
        // the shell's space (e.g. user cd'd to path B and started an agent), do not pin the new
        // agent to the shell's space A — let folder resolution place it in space B instead.
        let rec_cwd = self.agent_live_cwd(addr, rec);
        let rec_fi = self.model.folder_info.get(addr);
        let rec_top = rec_fi.map(|f| f.top.as_str()).filter(|s| !s.is_empty());
        let rec_repo_top = rec_fi.and_then(model::FolderInfo::repo_top);
        for parent_ptr in ["/parent", "/lineage/parent", "/labels/pair.main"] {
            if let Some(parent_local) = rec.pointer(parent_ptr).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let parent_addr = if parent_local.contains('/') {
                    parent_local.to_owned()
                } else {
                    crate::mirror::qualify(parent_local, machine)
                };
                if let Some(parent_pane) = self.model.any_pane_of(&parent_addr)
                    && let Some(sp) = self.model.space_of(&parent_pane)
                    && sp.machine.as_deref() == machine
                    && !is_managed_worker_worktree_path(&sp.folder)
                {
                    if parent_ptr == "/parent"
                        && self.is_plain_shell_pty(&parent_addr)
                        && let Some(ref cwd) = rec_cwd
                        && !self.space_owns_path_excluding_pane(sp, cwd, rec_top, rec_repo_top, Some(&parent_pane))
                    {
                        continue;
                    }
                    return Some(sp);
                }
                if let Some(parent_rec) = self.live.get(&parent_addr) {
                    for label_ptr in ["/labels/herdr.space", "/labels/herdr.owner_space"] {
                        if let Some(local_id) = parent_rec.pointer(label_ptr).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                            && let Some(sp) = self
                                .model
                                .spaces
                                .iter()
                                .filter(on_machine)
                                .filter(|pr| !is_managed_worker_worktree_path(&pr.folder))
                                .find(|pr| crate::mirror::local(&pr.id, machine) == local_id || pr.id == local_id)
                        {
                            if parent_ptr == "/parent"
                                && self.is_plain_shell_pty(&parent_addr)
                                && let Some(ref cwd) = rec_cwd
                                && !self.space_owns_path_excluding_pane(sp, cwd, rec_top, rec_repo_top, None)
                            {
                                continue;
                            }
                            return Some(sp);
                        }
                    }
                }
            }
        }

        let local_home = home();

        // Tier 4: legacy `where` label (`"<space name> / <tab>"`) for agents parked before `herdr.owner_space`.
        if let Some(where_space) = rec
            .pointer("/labels/where")
            .and_then(Value::as_str)
            .and_then(|w| w.split(" / ").next())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let named: Vec<&model::Space> = self
                .model
                .spaces
                .iter()
                .filter(on_machine)
                .filter(|pr| self.model.space_name(pr, &local_home) == where_space)
                .collect();
            if named.len() == 1 {
                return Some(named[0]);
            }
        }

        // Tier 5: most specific folder match across all spaces on the same machine.
        let cwd = self.cwds.get(addr).map(String::as_str).or_else(|| rec.get("cwd").and_then(Value::as_str));
        let wt_origin = rec.pointer("/lineage/worktree_origin").and_then(Value::as_str).filter(|s| !s.is_empty());
        let top = rec_top;
        let cands: Vec<&str> = [cwd, wt_origin, top]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if cands.is_empty() {
            return None;
        }
        self.find_best_space_for_candidates(&cands, rec_repo_top, machine, None, &local_home)
    }

    pub(super) fn find_best_space_for_candidates(
        &self,
        cands: &[&str],
        cand_repo_top: Option<&str>,
        machine: Option<&str>,
        exclude_space: Option<&str>,
        local_home: &str,
    ) -> Option<&model::Space> {
        let on_machine = |pr: &&model::Space| pr.machine.as_deref() == machine && exclude_space != Some(pr.id.as_str());
        let mut best: Option<((u8, usize, u8, u8, u8), &model::Space)> = None;
        for pr in self.model.spaces.iter().filter(on_machine) {
            if is_managed_worker_worktree_path(&pr.folder) {
                continue;
            }
            let space_name = self.model.space_name(pr, local_home);
            let is_remote = machine.is_some();
            let locked_root = self.model.locked_space_folders.get(&pr.id).map(String::as_str).filter(|s| !s.is_empty());
            let concrete_root = locked_root.or_else(|| {
                (!pr.folder.is_empty() && !model::is_home_like_folder(&pr.folder, local_home, is_remote))
                    .then_some(pr.folder.as_str())
            });
            // Collect candidate roots with provenance rank:
            // locked agent folder (3) > explicit space folder (2) > pane repo/folder (1) > pane live cwd (0).
            let mut roots: Vec<(String, u8)> = Vec::new();
            let mut push_root = |f: &str, rank: u8| {
                let f = f.trim();
                if f.is_empty() {
                    return;
                }
                if let Some(existing) = roots.iter_mut().find(|(p, _)| same_path(p, f)) {
                    existing.1 = existing.1.max(rank);
                } else {
                    roots.push((f.to_owned(), rank));
                }
            };
            if let Some(locked) = locked_root {
                push_root(locked, 3);
            }
            push_root(&pr.folder, 2);
            let mut total_panes = 0usize;
            let mut matching_panes = 0usize;
            for c in &pr.tabs {
                for n in c.root.panes() {
                    let is_foreign_shell_pane = n
                        .terminal()
                        .is_some_and(|p_addr| self.is_plain_shell_pty(p_addr))
                        && concrete_root.is_some();
                    let pane_repo_top = n
                        .any_terminal()
                        .and_then(|a| self.model.folder_info.get(a).and_then(model::FolderInfo::repo_top));
                    let allows_pane_root = |f: &str| {
                        if !is_foreign_shell_pane {
                            return true;
                        }
                        let Some(base_root) = concrete_root else {
                            return true;
                        };
                        let allow_desc = !model::is_home_like_folder(base_root, local_home, is_remote);
                        path_matches_root_with_repo(f, pane_repo_top, base_root, allow_desc, is_remote)
                    };
                    let mut pane_matched = false;
                    let mut pane_has_path = false;
                    if let Some(f) = self.model.pane_folders.get(&n.id) {
                        if allows_pane_root(f) {
                            pane_has_path = true;
                            push_root(f, 1);
                            let allow_desc = !model::is_home_like_folder(f, local_home, is_remote);
                            if cands
                                .iter()
                                .any(|cand| path_matches_root_with_repo(cand, cand_repo_top, f, allow_desc, is_remote))
                            {
                                pane_matched = true;
                            }
                        }
                    }
                    if let Some(p_addr) = n.any_terminal() {
                        if let Some(f) = self.model.folder_info.get(p_addr) {
                            if allows_pane_root(&f.top) {
                                pane_has_path = true;
                                push_root(&f.top, 1);
                                let allow_desc = !model::is_home_like_folder(&f.top, local_home, is_remote);
                                if cands
                                    .iter()
                                    .any(|cand| path_matches_root_with_repo(cand, cand_repo_top, &f.top, allow_desc, is_remote))
                                {
                                    pane_matched = true;
                                }
                            }
                        }
                        if let Some(f) = self.cwds.get(p_addr) {
                            if allows_pane_root(f) {
                                pane_has_path = true;
                                push_root(f, 0);
                                let allow_desc = !model::is_home_like_folder(f, local_home, is_remote);
                                if cands
                                    .iter()
                                    .any(|cand| path_matches_root_with_repo(cand, cand_repo_top, f, allow_desc, is_remote))
                                {
                                    pane_matched = true;
                                }
                            }
                        }
                    }
                    if pane_has_path {
                        total_panes += 1;
                        if pane_matched {
                            matching_panes += 1;
                        }
                    }
                }
            }
            let pane_match_pct: u8 = if total_panes > 0 {
                ((matching_panes * 100) / total_panes) as u8
            } else {
                0
            };

            let mut space_best: Option<(u8, usize, u8, u8, u8)> = None;
            for (root, root_rank) in &roots {
                let allow_descendants = !model::is_home_like_folder(root, local_home, is_remote);
                for cand in cands {
                    if !path_matches_root_with_repo(cand, cand_repo_top, root, allow_descendants, is_remote) {
                        continue;
                    }
                    let exact = u8::from(same_path(cand, root));
                    let segments = trim_path_sep(root).split(['/', '\\']).filter(|s| !s.is_empty()).count();
                    let cand_base = std::path::Path::new(trim_path_sep(cand))
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    let name_matches = u8::from(!cand_base.is_empty() && space_name.eq_ignore_ascii_case(cand_base));
                    let score = (exact, segments, name_matches, pane_match_pct, *root_rank);
                    if space_best.is_none_or(|cur| score > cur) {
                        space_best = Some(score);
                    }
                }
            }
            if let Some(score) = space_best
                && best.is_none_or(|(cur, _)| score > cur)
            {
                best = Some((score, pr));
            }
        }
        best.map(|(_, sp)| sp)
    }

    pub(super) fn agent_live_cwd(&self, addr: &str, rec: &Value) -> Option<String> {
        self.cwds
            .get(addr)
            .map(String::as_str)
            .or_else(|| rec.pointer("/foreground/cwd").and_then(Value::as_str))
            .or_else(|| rec.get("cwd").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    pub(super) fn is_plain_shell_pty(&self, addr: &str) -> bool {
        if is_acp_addr(addr) {
            return false;
        }
        let Some(rec) = self.live.get(addr) else {
            return false;
        };
        if rec.get("acp").and_then(Value::as_bool) == Some(true) || self.is_agent_pty(addr) {
            return false;
        }
        rec.pointer("/program/shell").and_then(Value::as_bool) == Some(true)
    }

    pub(super) fn is_live_active_agent(&self, addr: &str, rec: &Value) -> bool {
        if self.closing_terminals.contains_key(addr)
            || is_trashed_record(rec)
            || rec.get("state").and_then(Value::as_str) != Some("live")
        {
            return false;
        }
        let is_acp = is_acp_addr(addr) || rec.get("acp").and_then(Value::as_bool) == Some(true);
        is_acp || self.is_agent_pty(addr)
    }

    pub(super) fn space_owns_path_excluding_pane(
        &self,
        sp: &model::Space,
        live_cwd: &str,
        top: Option<&str>,
        repo_top: Option<&str>,
        exclude_pane: Option<&str>,
    ) -> bool {
        let local_home = home();
        let is_remote = sp.machine.is_some();
        let mut roots: Vec<&str> = Vec::new();
        if let Some(locked) = self.model.locked_space_folders.get(&sp.id).map(String::as_str).filter(|s| !s.is_empty()) {
            roots.push(locked);
        }
        if !sp.folder.is_empty() {
            roots.push(sp.folder.as_str());
        }
        let has_concrete_space_root = roots
            .iter()
            .any(|r| !model::is_home_like_folder(r, &local_home, is_remote));
        for c in &sp.tabs {
            for n in c.root.panes() {
                if exclude_pane == Some(n.id.as_str()) {
                    continue;
                }
                if has_concrete_space_root && n.terminal().is_some_and(|p_addr| self.is_plain_shell_pty(p_addr)) {
                    continue;
                }
                if let Some(f) = self.model.pane_folders.get(&n.id).map(String::as_str).filter(|s| !s.is_empty()) {
                    roots.push(f);
                }
                if let Some(p_addr) = n.any_terminal() {
                    if let Some(f) = self.model.folder_info.get(p_addr).map(|fi| fi.top.as_str()).filter(|s| !s.is_empty()) {
                        roots.push(f);
                    }
                    if let Some(f) = self.cwds.get(p_addr).map(String::as_str).filter(|s| !s.is_empty()) {
                        roots.push(f);
                    }
                }
            }
        }
        if roots.is_empty() {
            return true;
        }
        roots.into_iter().any(|root| {
            let allow_desc = !model::is_home_like_folder(root, &local_home, is_remote);
            path_matches_root_with_repo(live_cwd, repo_top, root, allow_desc, is_remote)
                || top.is_some_and(|t| path_matches_root_with_repo(t, repo_top, root, allow_desc, is_remote))
        })
    }

    pub(super) fn is_cross_space_shell_launched_acp(&self, addr: &str, rec: &Value) -> bool {
        if !(is_acp_addr(addr) || rec.get("acp").and_then(Value::as_bool) == Some(true)) {
            return false;
        }
        if rec.get("state").and_then(Value::as_str) != Some("live")
            || is_trashed_record(rec)
            || is_side_chat_record(rec)
            || is_pair_child_record(rec)
            || is_drove_worker_record(rec)
            || rec.pointer("/labels/herdr.parked").and_then(Value::as_str) == Some("1")
        {
            return false;
        }
        let Some(parent_local) = rec.get("parent").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let machine = addr.split_once('/').map(|(mc, _)| mc);
        let parent_addr = if parent_local.contains('/') {
            parent_local.to_owned()
        } else {
            crate::mirror::qualify(parent_local, machine)
        };
        if !self.is_plain_shell_pty(&parent_addr) {
            return false;
        }
        let Some(parent_pane) = self.model.pane_of(&parent_addr) else {
            return false;
        };
        let Some(parent_space) = self.model.space_of(&parent_pane) else {
            return false;
        };
        if parent_space.machine.as_deref() != machine {
            return false;
        }
        let Some(cwd) = self.agent_live_cwd(addr, rec) else {
            return false;
        };
        let fi = self.model.folder_info.get(addr);
        let top = fi.map(|f| f.top.as_str()).filter(|s| !s.is_empty());
        let repo_top = fi.and_then(model::FolderInfo::repo_top);
        !self.space_owns_path_excluding_pane(parent_space, &cwd, top, repo_top, Some(&parent_pane))
    }

    pub(super) fn has_live_owned_child(&self, addr: &str) -> bool {
        let parent_space_id = self
            .model
            .any_pane_of(addr)
            .and_then(|p| self.model.space_of(&p))
            .map(|s| s.id.as_str());
        self.live.iter().any(|(child_addr, r)| {
            if self.closing_terminals.contains_key(child_addr)
                || is_trashed_record(r)
                || r.get("state").and_then(Value::as_str) != Some("live")
            {
                return false;
            }
            let pair_child = is_pair_child_record(r);
            let owned = r.get("parent").and_then(Value::as_str) == Some(addr)
                || (pair_child && is_sub_agent_of(child_addr, r, addr));
            if !owned {
                return false;
            }
            if self.is_cross_space_shell_launched_acp(child_addr, r) {
                return false;
            }
            if !pair_child
                && let Some(p_sid) = parent_space_id
                && let Some(c_sid) = self.model.any_pane_of(child_addr).and_then(|p| self.model.space_of(&p)).map(|s| s.id.as_str())
                && c_sid != p_sid
            {
                return false;
            }
            true
        })
    }

    pub(super) fn has_configured_pair_binding(&self, addr: &str) -> bool {
        self.live.get(addr).is_some_and(|r| {
            !is_trashed_record(r)
                && r.get("state").and_then(Value::as_str) == Some("live")
                && (r.pointer("/labels/pair.agent").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())
                    || r.pointer("/labels/pair.reviewer.agent")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty()))
        })
    }

    pub(super) fn space_has_other_live_agent(&self, space_id: &str, exclude_addr: &str) -> bool {
        let Some(sp) = self.model.space(space_id) else {
            return false;
        };
        let machine = sp.machine.as_deref();
        let local_id = crate::mirror::local(&sp.id, machine);
        for c in &sp.tabs {
            for n in c.root.panes() {
                if let Some(a) = n.any_terminal()
                    && a != exclude_addr
                    && self.live.get(a).is_some_and(|r| self.is_live_active_agent(a, r))
                {
                    return true;
                }
            }
        }
        self.live.iter().any(|(a, r)| {
            if a == exclude_addr || !self.is_live_active_agent(a, r) {
                return false;
            }
            if a.split_once('/').map(|(mc, _)| mc) != machine {
                return false;
            }
            if self.model.any_pane_of(a).is_some() {
                return false;
            }
            ["/labels/herdr.space", "/labels/herdr.owner_space"].iter().any(|ptr| {
                r.pointer(ptr)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .is_some_and(|id| !id.is_empty() && (id == local_id || id == sp.id))
            })
        })
    }

    /// Locks the automatic display name/folder for every space that currently has an open agent,
    /// so a terminal switching paths inside that space never renames the space.
    ///
    /// When `allow_heal_stale_folder` is true (after CLI agent relocation), a space whose persisted
    /// `folder` (or stale lock) matches NONE of its remaining active agents is healed to the active
    /// agents' canonical folder instead of keeping a stale inherited folder name.
    ///
    /// Returns `(changed, folder_updated)` where `folder_updated` indicates `sp.folder` changed and
    /// should be persisted to the layout document.
    pub(super) fn sync_locked_space_folders(&mut self, allow_heal_stale_folder: bool) -> (bool, bool) {
        let local_home = home();
        let mut space_agents: HashMap<String, Vec<String>> = HashMap::new();
        for sp in &self.model.spaces {
            if is_managed_worker_worktree_path(&sp.folder) {
                continue;
            }
            for c in &sp.tabs {
                for n in c.root.panes() {
                    let Some(addr) = n.any_terminal() else { continue };
                    let active = if let Some(rec) = self.live.get(addr) {
                        self.is_live_active_agent(addr, rec)
                            && !is_pair_child_record(rec)
                            && !is_drove_worker_record(rec)
                    } else {
                        n.acp_terminal().is_some() && !self.closing_terminals.contains_key(addr)
                    };
                    if active {
                        space_agents.entry(sp.id.clone()).or_default().push(addr.to_owned());
                    }
                }
            }
        }
        for (addr, rec) in &self.live {
            if !self.is_live_active_agent(addr, rec)
                || is_pair_child_record(rec)
                || is_drove_worker_record(rec)
                || self.model.any_pane_of(addr).is_some()
            {
                continue;
            }
            let machine = addr.split_once('/').map(|(mc, _)| mc);
            for ptr in ["/labels/herdr.space", "/labels/herdr.owner_space"] {
                if let Some(lid) = rec.pointer(ptr).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                    && let Some(sp) = self
                        .model
                        .spaces
                        .iter()
                        .find(|s| s.machine.as_deref() == machine && (crate::mirror::local(&s.id, machine) == lid || s.id == lid))
                {
                    space_agents.entry(sp.id.clone()).or_default().push(addr.clone());
                    break;
                }
            }
        }

        let mut changed = false;
        let mut folder_updated = false;
        let existing_spaces: HashSet<String> = self.model.spaces.iter().map(|s| s.id.clone()).collect();
        let before_len = self.model.locked_space_folders.len();
        self.model
            .locked_space_folders
            .retain(|sid, _| existing_spaces.contains(sid) && space_agents.contains_key(sid));
        if self.model.locked_space_folders.len() != before_len {
            changed = true;
        }

        let space_ids: Vec<String> = self.model.spaces.iter().map(|s| s.id.clone()).collect();
        for sid in space_ids {
            let Some(addrs) = space_agents.get(&sid) else { continue };
            let (sp_folder, is_remote) = match self.model.space(&sid) {
                Some(sp) => (sp.folder.clone(), sp.machine.is_some()),
                None => continue,
            };

            let agent_entries: Vec<(String, Option<String>, Option<String>)> = addrs
                .iter()
                .filter_map(|a| {
                    let rec = self.live.get(a)?;
                    let live_cwd = self.agent_live_cwd(a, rec)?;
                    let fi = self.model.folder_info.get(a);
                    let top = fi.map(|f| f.top.clone()).filter(|s| !s.is_empty());
                    let repo_top = fi.and_then(|f| f.repo_top().map(str::to_owned));
                    Some((live_cwd, top, repo_top))
                })
                .collect();

            let matches_any_agent = |root: &str| {
                if agent_entries.is_empty() {
                    return true;
                }
                let allow_desc = !model::is_home_like_folder(root, &local_home, is_remote);
                agent_entries.iter().any(|(cwd, top, repo_top)| {
                    path_matches_root_with_repo(cwd, repo_top.as_deref(), root, allow_desc, is_remote)
                        || top
                            .as_deref()
                            .is_some_and(|t| path_matches_root_with_repo(t, repo_top.as_deref(), root, allow_desc, is_remote))
                })
            };

            if let Some(existing_locked) = self
                .model
                .locked_space_folders
                .get(&sid)
                .filter(|f| !f.is_empty())
                .cloned()
            {
                if matches_any_agent(&existing_locked) {
                    if allow_heal_stale_folder
                        && !model::is_home_like_folder(&existing_locked, &local_home, is_remote)
                        && !same_path(&sp_folder, &existing_locked)
                        && (sp_folder.is_empty()
                            || model::is_home_like_folder(&sp_folder, &local_home, is_remote)
                            || !matches_any_agent(&sp_folder))
                        && let Some(sp) = self.model.space_mut(&sid)
                    {
                        sp.folder = existing_locked;
                        folder_updated = true;
                    }
                    continue;
                }
                if !allow_heal_stale_folder {
                    self.model.locked_space_folders.remove(&sid);
                    changed = true;
                    continue;
                }
            }

            let canonical_candidates: Vec<String> = agent_entries
                .iter()
                .map(|(cwd, top, repo_top)| {
                    if let Some(t) = repo_top
                        .as_deref()
                        .filter(|t| path_within_or_eq(cwd, t) && !model::is_home_like_folder(t, &local_home, is_remote))
                    {
                        t.to_owned()
                    } else if let Some(t) = top
                        .as_deref()
                        .filter(|t| path_within_or_eq(cwd, t) && !model::is_home_like_folder(t, &local_home, is_remote))
                    {
                        t.to_owned()
                    } else if !is_remote
                        && let Some(git_root) = local_git_root(cwd, &local_home)
                    {
                        git_root
                    } else {
                        cwd.clone()
                    }
                })
                .collect();

            let pick_best_agent_folder = |non_home_only: bool| -> Option<String> {
                let mut best: Option<((usize, std::cmp::Reverse<usize>), String)> = None;
                for cand in &canonical_candidates {
                    if non_home_only && model::is_home_like_folder(cand, &local_home, is_remote) {
                        continue;
                    }
                    let allow_desc = !model::is_home_like_folder(cand, &local_home, is_remote);
                    let covered = agent_entries
                        .iter()
                        .filter(|(cwd, top, repo_top)| {
                            path_matches_root_with_repo(cwd, repo_top.as_deref(), cand, allow_desc, is_remote)
                                || top.as_deref().is_some_and(|t| {
                                    path_matches_root_with_repo(t, repo_top.as_deref(), cand, allow_desc, is_remote)
                                })
                        })
                        .count();
                    let segments = trim_path_sep(cand).split(['/', '\\']).filter(|s| !s.is_empty()).count();
                    let score = (covered, std::cmp::Reverse(segments));
                    if best.as_ref().is_none_or(|(cur, _)| score > *cur) {
                        best = Some((score, cand.clone()));
                    }
                }
                best.map(|(_, path)| path)
            };

            if agent_entries.is_empty() {
                continue;
            }
            let agent_folder = pick_best_agent_folder(true).or_else(|| pick_best_agent_folder(false));
            let sp_folder_non_home =
                !sp_folder.is_empty() && !model::is_home_like_folder(&sp_folder, &local_home, is_remote);
            let sp_folder_matches_any_agent = sp_folder_non_home && matches_any_agent(&sp_folder);

            let chosen = if sp_folder_matches_any_agent {
                sp_folder.clone()
            } else if let Some(af) = agent_folder.filter(|p| !is_managed_worker_worktree_path(p)) {
                if sp_folder_non_home && !allow_heal_stale_folder {
                    continue;
                }
                af
            } else {
                sp_folder.clone()
            };
            if chosen.is_empty() || is_managed_worker_worktree_path(&chosen) {
                continue;
            }
            if !model::is_home_like_folder(&chosen, &local_home, is_remote)
                && !same_path(&sp_folder, &chosen)
                && (sp_folder.is_empty()
                    || model::is_home_like_folder(&sp_folder, &local_home, is_remote)
                    || !sp_folder_matches_any_agent)
                && let Some(sp) = self.model.space_mut(&sid)
            {
                sp.folder = chosen.clone();
                folder_updated = true;
            }
            if self.model.locked_space_folders.get(&sid) != Some(&chosen) {
                self.model.locked_space_folders.insert(sid, chosen);
                changed = true;
            }
        }
        (changed || folder_updated, folder_updated)
    }

    /// When a user opens a terminal in workspace A, switches to another path B, and starts a CLI
    /// agent C there, relocates agent C into workspace B (creating workspace B if needed).
    pub(super) fn relocate_cli_agents_to_cwd_spaces(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.draining || QUITTING.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        let local_home = home();
        let candidates: Vec<(String, String, String, String, Option<String>, Option<String>, Option<String>)> = self
            .model
            .spaces
            .iter()
            .flat_map(|sp| {
                sp.tabs.iter().flat_map(move |tb| {
                    tb.root.terminals().into_iter().filter_map(move |n| {
                        let addr = n.terminal()?;
                        Some((sp.id.clone(), sp.machine.clone(), tb.id.clone(), n.id.clone(), addr.to_owned()))
                    })
                })
            })
            .filter_map(|(sp_id, machine, _tb_id, pane_id, addr)| {
                if is_acp_addr(&addr)
                    || self.closing_terminals.contains_key(&addr)
                    || self.changing_terminals.contains(&addr)
                {
                    return None;
                }
                let rec = self.live.get(&addr)?;
                if !self.is_live_active_agent(&addr, rec)
                    || is_side_chat_record(rec)
                    || is_pair_child_record(rec)
                    || is_drove_worker_record(rec)
                {
                    return None;
                }
                if !self.documents.get(machine.as_deref().unwrap_or("")).is_some_and(|s| s.available) {
                    return None;
                }
                let live_cwd = self.agent_live_cwd(&addr, rec)?;
                if is_managed_worker_worktree_path(&live_cwd) {
                    return None;
                }
                if self
                    .routed_cli_agents
                    .get(&addr)
                    .is_some_and(|(prev_space, prev_cwd)| prev_space == &sp_id && same_path(prev_cwd, &live_cwd))
                {
                    return None;
                }
                let fi = self.model.folder_info.get(&addr);
                let top = fi.map(|f| f.top.clone()).filter(|s| !s.is_empty());
                let repo_top = fi.and_then(|f| f.repo_top().map(str::to_owned));
                Some((addr, pane_id, sp_id, live_cwd, top, repo_top, machine))
            })
            .collect();

        let mut relocated = false;
        for (addr, pane_id, src_space_id, live_cwd, top, repo_top, machine) in candidates {
            let Some(src_space) = self.model.space(&src_space_id) else {
                continue;
            };
            let is_remote = machine.is_some();
            if self.space_owns_path_excluding_pane(src_space, &live_cwd, top.as_deref(), repo_top.as_deref(), Some(&pane_id)) {
                self.routed_cli_agents.insert(addr, (src_space_id, live_cwd));
                continue;
            }
            let effective_repo_top = repo_top
                .clone()
                .filter(|t| path_within_or_eq(&live_cwd, t))
                .or_else(|| (!is_remote).then(|| local_git_root(&live_cwd, &local_home)).flatten());
            let target_folder = effective_repo_top
                .as_deref()
                .filter(|t| !model::is_home_like_folder(t, &local_home, is_remote))
                .unwrap_or(&live_cwd)
                .to_owned();
            let mut cands: Vec<&str> = Vec::with_capacity(3);
            cands.push(live_cwd.as_str());
            if !same_path(&target_folder, &live_cwd) {
                cands.push(target_folder.as_str());
            }
            if let Some(t) = top.as_deref()
                && !cands.iter().any(|c| same_path(c, t))
            {
                cands.push(t);
            }
            let existing_dest = self
                .find_best_space_for_candidates(&cands, effective_repo_top.as_deref(), machine.as_deref(), Some(&src_space_id), &local_home)
                .map(|sp| sp.id.clone());

            let src_single_pane_only = src_space.tabs.len() == 1 && src_space.tabs[0].root.panes().len() == 1;
            let src_has_other_agent = self.space_has_other_live_agent(&src_space_id, &addr);
            let src_has_other_pane_in_src_folder = !src_space.folder.is_empty()
                && !model::is_home_like_folder(&src_space.folder, &local_home, is_remote)
                && src_space.tabs.iter().flat_map(|c| c.root.panes()).any(|n| {
                    if n.id == pane_id {
                        return false;
                    }
                    let pane_folder = n
                        .any_terminal()
                        .and_then(|a| {
                            self.cwds
                                .get(a)
                                .map(String::as_str)
                                .or_else(|| self.live.get(a).and_then(|r| r.pointer("/foreground/cwd").and_then(Value::as_str)))
                        })
                        .or_else(|| self.model.pane_folders.get(&n.id).map(String::as_str));
                    let pane_fi = n.any_terminal().and_then(|a| self.model.folder_info.get(a));
                    let pane_top = pane_fi.map(|fi| fi.top.as_str()).filter(|s| !s.is_empty());
                    let pane_repo_top = pane_fi.and_then(model::FolderInfo::repo_top);
                    pane_folder.is_some_and(|f| path_matches_root_with_repo(f, pane_repo_top, &src_space.folder, true, is_remote))
                        || pane_top.is_some_and(|t| path_matches_root_with_repo(t, pane_repo_top, &src_space.folder, true, is_remote))
                });
            let src_all_other_panes_match_live_cwd = src_space.tabs.iter().flat_map(|c| c.root.panes()).all(|n| {
                if n.id == pane_id {
                    return true;
                }
                let pane_folder = n
                    .any_terminal()
                    .and_then(|a| {
                        self.cwds
                            .get(a)
                            .map(String::as_str)
                            .or_else(|| self.live.get(a).and_then(|r| r.pointer("/foreground/cwd").and_then(Value::as_str)))
                    })
                    .or_else(|| self.model.pane_folders.get(&n.id).map(String::as_str));
                let pane_repo_top = n
                    .any_terminal()
                    .and_then(|a| self.model.folder_info.get(a).and_then(model::FolderInfo::repo_top));
                let allow_desc = !model::is_home_like_folder(&target_folder, &local_home, is_remote);
                pane_folder.is_some_and(|f| path_matches_root_with_repo(f, pane_repo_top, &target_folder, allow_desc, is_remote))
            });
            let other_space_owns_src_folder = !src_space.folder.is_empty()
                && !model::is_home_like_folder(&src_space.folder, &local_home, is_remote)
                && self
                    .find_best_space_for_candidates(&[src_space.folder.as_str()], None, machine.as_deref(), Some(&src_space_id), &local_home)
                    .is_some_and(|other| {
                        same_path(&other.folder, &src_space.folder)
                            || self
                                .model
                                .locked_space_folders
                                .get(&other.id)
                                .is_some_and(|f| same_path(f, &src_space.folder))
                    });

            // Promote an unnamed space in-place when no target workspace B exists yet and the
            // space has no other agents or panes remaining in its old/inherited folder (e.g. a
            // scratch `~` space or a `+`-created space whose shell(s) cd'd to B).
            if existing_dest.is_none()
                && src_space.name.is_empty()
                && !src_has_other_agent
                && !src_has_other_pane_in_src_folder
                && (src_single_pane_only || src_all_other_panes_match_live_cwd)
            {
                if let Some(sp) = self.model.space_mut(&src_space_id) {
                    sp.folder = target_folder.clone();
                }
                self.model.locked_space_folders.insert(src_space_id.clone(), target_folder);
                self.routed_cli_agents.insert(addr, (src_space_id, live_cwd));
                relocated = true;
                continue;
            }

            let was_focused = self.focused_pane.as_deref() == Some(pane_id.as_str())
                || (self.model.active.as_deref() == Some(src_space_id.as_str())
                    && self.model.focused_pane().as_deref() == Some(pane_id.as_str()));

            // Keep workspace A alive with a fresh shell at A's folder when moving its only tab,
            // unless it was an unnamed duplicate of another space that already owns A's folder.
            let should_keep_src_space = src_single_pane_only
                && (src_has_other_agent
                    || !src_space.name.is_empty()
                    || (!other_space_owns_src_folder
                        && !src_space.folder.is_empty()
                        && !model::is_home_like_folder(&src_space.folder, &local_home, is_remote)));
            if should_keep_src_space {
                let src_folder = self
                    .model
                    .locked_space_folders
                    .get(&src_space_id)
                    .cloned()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| src_space.folder.clone());
                let _ = self.new_tab(
                    Some(src_space_id.clone()),
                    "",
                    (!src_folder.is_empty()).then_some(src_folder),
                    None,
                    None,
                    None,
                    worktrees::TabWorktree::default(),
                    false,
                    window,
                );
            }

            let (dest_space_id, create_space) = match existing_dest {
                Some(id) => (id, None),
                None => (
                    self.model.fresh_id_on("sp", machine.as_deref()),
                    Some((target_folder.clone(), machine.clone())),
                ),
            };
            let Ok(dest_tab_id) = self.model.relocate_pane_to_space(&pane_id, &dest_space_id, create_space, was_focused) else {
                continue;
            };
            self.model
                .locked_space_folders
                .entry(dest_space_id.clone())
                .or_insert_with(|| target_folder);

            let local_space = crate::mirror::local(&dest_space_id, machine.as_deref()).to_owned();
            let local_tab = crate::mirror::local(&dest_tab_id, machine.as_deref()).to_owned();
            if let Some(labels) = self
                .live
                .get_mut(&addr)
                .and_then(|r| r.get_mut("labels"))
                .and_then(Value::as_object_mut)
            {
                labels.insert("herdr.space".into(), json!(local_space));
                labels.insert("herdr.owner_space".into(), json!(local_space));
                labels.insert("herdr.tab".into(), json!(local_tab));
            }
            let core = self.core.clone();
            let addr_owned = addr.clone();
            let labels = json!({
                "herdr.space": local_space,
                "herdr.owner_space": local_space,
                "herdr.tab": local_tab,
            });
            cx.background_executor()
                .spawn(async move {
                    if let Err(e) = core.call("terminal.label", json!({ "terminal": addr_owned, "labels": labels })) {
                        tracing::warn!("terminal.label on relocate: {e:#}");
                    }
                })
                .detach();

            self.routed_cli_agents.insert(addr, (dest_space_id, live_cwd));
            relocated = true;
        }
        relocated
    }

    #[cfg(test)]
    pub(super) fn acp_matches_space(&self, addr: &str, rec: &Value, pr: &model::Space) -> bool {
        self.resolve_agent_space(addr, rec).is_some_and(|sp| sp.id == pr.id)
    }

    pub(super) fn space_acp_agents(&self, space_id: &str) -> Vec<String> {
        if self.model.space(space_id).is_none() {
            return Vec::new();
        }
        self.live
            .iter()
            .filter(|(addr, rec)| {
                !self.closing_terminals.contains_key(*addr)
                    && rec.get("acp").and_then(Value::as_bool) == Some(true)
                    && rec.get("state").and_then(Value::as_str) == Some("live")
                    && self.resolve_agent_space(addr, rec).is_some_and(|sp| sp.id == space_id)
            })
            .map(|(addr, _)| addr.clone())
            .collect()
    }
}
