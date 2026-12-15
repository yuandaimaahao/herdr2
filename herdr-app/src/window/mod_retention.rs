use super::*;

impl AppWindow {
    pub(super) fn is_copy_shown(&self, slot: &str) -> bool {
        self.copies.get(slot).is_some_and(|c| mods::is_shown_copy(c.id))
    }

    /// Mod slots whose copy may stay alive: every one in the layout (hidden
    /// nodes, inactive stack children, hidden floats), active tab pane mods
    /// (including warm `#peek` copies when toggled to raw terminal), recently
    /// visited background tabs' already-loaded pane mods, and the overlays.
    pub(super) fn owned_mods(&self) -> HashMap<String, Instance> {
        let mut out = HashMap::new();
        let inst = |name: &String, props: &Value| Instance { name: name.clone(), props: props.clone() };
        for n in self.chrome.walk() {
            if let Some(Content::Mod { name, props }) = n.content() {
                out.insert(n.id.clone(), inst(name, props));
                if n.id == "side-chat" {
                    out.insert(
                        "side-chat#term-header".into(),
                        Instance {
                            name: "peek".into(),
                            props: json!({ "sidePanel": true, "sideTermHeader": true }),
                        },
                    );
                }
            }
            if let Kind::Stack { header: Some(h), .. } = &n.kind
                && let HeaderContent::Mod { name, props } = &h.content
            {
                out.insert(format!("{}#header", n.id), inst(name, props));
            }
            for f in &n.floating {
                if let Content::Mod { name, props } = &f.content {
                    let (slot, i) = float_mod(&f.id, name, props);
                    out.insert(slot, i);
                }
            }
        }
        // The layout's pane header, shown or not (`pane_frame` says what's drawn now).
        let header = self
            .chrome
            .walk()
            .into_iter()
            .find_map(|n| match n.content() {
                Some(Content::Context { pane: Some(f), .. }) => f.header.as_ref(),
                _ => None,
            })
            .and_then(|h| match &h.content {
                HeaderContent::Mod { name, props } => Some((name.clone(), props.clone())),
                HeaderContent::Builtin(_) => None,
            });
        let active_tab_id = self.model.active_tab().map(|c| c.id.as_str());
        if let Some(c) = self.model.active_tab() {
            for n in c.root.walk() {
                if let Some(Content::Mod { name, props }) = n.content() {
                    out.insert(n.id.clone(), inst(name, props));
                }
                if let Some(terminal) = n.terminal() {
                    let (slot, i) = Self::structured_peek_mod(&n.id, terminal);
                    let keep_warm = self.live.contains_key(terminal)
                        && self.copies.get(&slot).is_some_and(|c| c.inst == i);
                    if self.tab_pty_view(&n.id, terminal).has_chat() || keep_warm {
                        out.insert(slot, i);
                    }
                }
                if let Some((name, props)) = &header
                    && n.is_pane()
                {
                    let (slot, i) = pane_header_mod(n, name, props);
                    out.insert(slot, i);
                }
            }
        }
        // Keep already-loaded pane mods (ACP tabs and warm `#peek` chat views) alive
        // across recently visited background tabs so returning is instant and keeps scroll state.
        let max_warm_bg_mods = Self::max_warm_bg_mod_tabs();
        let mut seen_tabs: HashSet<String> = HashSet::new();
        if let Some(id) = active_tab_id {
            seen_tabs.insert(id.to_owned());
        }
        let mut warm_bg_tabs = 0usize;
        let mut candidates: Vec<&model::Tab> = Vec::new();
        for pane_id in self.pane_history.iter().rev() {
            if let Some(c) = self.model.tab_of(pane_id) {
                candidates.push(c);
            }
        }
        if let Some(space) = self.model.active_space() {
            candidates.extend(space.tabs.iter().rev());
        }
        for space in &self.model.spaces {
            candidates.extend(space.tabs.iter().rev());
        }
        for c in candidates {
            if warm_bg_tabs >= max_warm_bg_mods {
                break;
            }
            if c.settled.is_some() || !seen_tabs.insert(c.id.clone()) {
                continue;
            }
            let mut kept_any = false;
            for n in c.root.walk() {
                if let Some(Content::Mod { name, props }) = n.content() {
                    let i = inst(name, props);
                    if self.copies.get(&n.id).is_some_and(|copy| copy.inst == i) {
                        out.insert(n.id.clone(), i);
                        kept_any = true;
                    }
                }
                if let Some(terminal) = n.terminal()
                    && self.live.contains_key(terminal)
                {
                    let (slot, i) = Self::structured_peek_mod(&n.id, terminal);
                    if self.copies.get(&slot).is_some_and(|copy| copy.inst == i) {
                        out.insert(slot, i);
                        kept_any = true;
                    }
                }
            }
            if kept_any {
                warm_bg_tabs += 1;
            }
        }
        for o in &self.overlays {
            if let Some(c) = self.copies.get(&o.slot) {
                out.insert(o.slot.clone(), c.inst.clone());
            }
            if let Some(l) = &o.layout {
                for n in l.visible_blocks() {
                    if let Some(Content::Mod { name, props }) = n.content() {
                        out.insert(n.id.clone(), inst(name, props));
                    }
                }
            }
        }
        out
    }
}
