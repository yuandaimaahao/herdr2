use super::*;

// The three native buttons plus their trailing breathing room (also used by the tabs mod).
pub(super) const TRAFFIC_LIGHT_WIDTH: f32 = 64.0;

pub(super) fn traffic_light_divider_inset(n: &Node, axis: Axis, index: usize, macos: bool, zoom: f32) -> f32 {
    if !macos || axis != Axis::Row || n.titlebar != Some(crate::layout::Titlebar::Layout) {
        return 0.0;
    }
    let Some([x, _]) = n.traffic_lights else { return 0.0 };
    let shown: Vec<_> = n.children().iter().filter(|child| !child.hidden).collect();
    let mut edge = n.padding.map_or(0.0, |padding| padding.axes().1)
        + index as f32 * (n.gap.unwrap_or(0.0) + n.divider.as_ref().map_or(0.0, |line| line.width));
    for child in shown.iter().take(index + 1) {
        let Some(Span::Px { px }) = child.size else { return 0.0 };
        edge += px;
    }
    if edge * zoom < x || edge * zoom > x + TRAFFIC_LIGHT_WIDTH {
        return 0.0;
    }
    // Keep the toolbar continuous above the rail; the divider starts with the content.
    shown.iter().skip(index).take(2).filter_map(|column| {
        let header = column.children().iter().find(|child| !child.hidden)?;
        match header.size {
            Some(Span::Px { px }) if header.window_drag => Some(px),
            _ => None,
        }
    }).reduce(f32::min).unwrap_or(0.0)
}

pub(super) fn separator_line(row: bool, width: f32, color: Hsla, top: f32) -> Div {
    div().bg(color)
        .when(row, |d| d.w(px(width)))
        .when(row && top == 0.0, |d| d.h_full())
        .when(row && top > 0.0, |d| d.absolute().top(px(top)).bottom_0())
        .when(!row, |d| d.h(px(width)).w_full())
}

pub(super) fn c(name: &str) -> Hsla {
    settings::color_or_literal(name)
}

impl AppWindow {
    // ---- rendering ---------------------------------------------------------

    pub(super) fn focused_path(&self, window: &Window, cx: &App) -> HashSet<String> {
        let mut out = HashSet::new();
        // A mod block in the layout holding the keyboard: its `focus` looks, not the pane's.
        if let Some(path) = self.focused_block.as_ref().and_then(|b| self.chrome.path_to(b)) {
            out.extend(path);
            return out;
        }
        if let Some(p) = &self.focused_pane {
            // Pane selection survives an input, float or dialog taking the keyboard.
            if self.pane_term(p).is_some_and(|t| !t.view.read(cx).owns_keyboard_focus(window, cx)) {
                return out;
            }
            if let Some(c) = self.model.active_tab()
                && let Some(path) = c.root.path_to(p)
            {
                out.extend(path);
            }
            out.insert(p.clone());
        }
        out
    }

    /// The shown tab block's pane frame, if its panes are framed now: when
    /// the tab is split, or always with `lone`.
    pub(super) fn pane_frame(&self) -> Option<&PaneFrame> {
        let frame = self.chrome.visible_blocks().into_iter().find_map(|n| match n.content() {
            Some(Content::Context { pane, .. }) => pane.as_ref(),
            _ => None,
        })?;
        let ctx = self.model.active_tab()?;
        (frame.lone || ctx.root.panes().len() > 1).then_some(frame)
    }

    /// A pane in its frame: the look, and the header mod above or below it
    /// (on hover: drawn over the terminal, so it never resizes).
    pub(super) fn frame_pane(&self, n: &Node, f: &PaneFrame, on: bool, inner: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let line = pane_size::frame_border(f, on);
        let group = SharedString::from(format!("pane-{}", n.id));
        let mut el = div().size_full().relative().flex().flex_col().overflow_hidden().group(group.clone());
        if let Some(r) = f.radius {
            el = el.rounded(settings::z(r));
        }
        if let Some(bg) = &f.background {
            el = paint(el, bg);
        }
        if let Some(l) = line {
            el = el.border(settings::z(l.width)).border_color(c(&l.color));
        }
        el = shadow(el, f.shadow.as_deref());
        let body = div().flex_1().min_h_0().flex().child(inner);
        let Some(h) = &f.header else { return el.child(body).into_any_element() };
        let head = div().flex_none().h(settings::z(pane_size::header_height(h))).w_full().flex()
            .child(self.render_slot(&format!("{}#frame", n.id), cx));
        if h.hover() {
            let head = head.absolute().left_0().right_0().opacity(0.).group_hover(group, |s| s.opacity(1.));
            let head = if h.bottom() { head.bottom_0() } else { head.top_0() };
            return el.child(body).child(head).into_any_element();
        }
        if h.bottom() { el.child(body).child(head) } else { el.child(head).child(body) }.into_any_element()
    }

    /// `frame`: how panes are wrapped here (inside a framed tab), else None.
    pub(super) fn render_node(&self, n: &Node, focused: &HashSet<String>, frame: Option<&PaneFrame>, cx: &mut Context<Self>) -> AnyElement {
        let mut el = div().relative().overflow_hidden().size_full().flex();
        let bounds_map = self.bounds.clone();
        let id = n.id.clone();
        el = el.child(canvas(move |b, _, _| { bounds_map.borrow_mut().insert(id, b); }, |_, _, _, _| {}).absolute().size_full());
        el = apply_look(el, n, focused.contains(&n.id));
        if n.window_drag {
            el = self.window_drag(el, cx);
        }
        let el = match &n.kind {
            Kind::Block { content } => {
                let inner = self.render_block(n, content, focused, cx);
                match frame.filter(|_| n.is_pane()) {
                    Some(f) => el.child(self.frame_pane(n, f, focused.contains(&n.id), inner, cx)),
                    None => el.child(inner),
                }
            }
            Kind::Row { children } | Kind::Column { children } => {
                let axis = n.axis().unwrap();
                el = if axis == Axis::Row { el.flex_row() } else { el.flex_col() };
                let shown: Vec<&Node> = children.iter().filter(|c| !c.hidden).collect();
                let gap = pane_size::gap(n, frame);
                // Weights are shares of what the fixed-size siblings leave, so they always fill it.
                let total: f32 = shown
                    .iter()
                    .map(|c| pane_size::weight(c))
                    .sum::<f32>()
                    .max(f32::EPSILON);
                for (i, child) in shown.iter().enumerate() {
                    if i > 0 {
                        el = el.child(self.separator(n, axis, gap, i - 1, cx));
                    }
                    // No clipping here: a child's shadow may fall outside it (the child clips itself).
                    let mut slot = div().relative().flex().min_w_0().min_h_0();
                    slot = sized(slot, child, axis, total);
                    el = el.child(slot.child(self.render_node(child, focused, frame, cx)));
                }
                el
            }
            Kind::Stack { header, .. } => {
                el = el.flex_col();
                let head = header.as_ref().map(|h| {
                    let height = pane_size::header_height(h);
                    let head: AnyElement = match &h.content {
                        HeaderContent::Mod { .. } => self.render_slot(&format!("{}#header", n.id), cx),
                        HeaderContent::Builtin(_) => self.builtin_tabs(n, cx),
                    };
                    (h.bottom(), div().flex_none().h(settings::z(height)).w_full().flex().child(head))
                });
                let body = match n.active_child() {
                    Some(child) => self.render_node(child, focused, frame, cx),
                    None => div().into_any_element(),
                };
                let body = div().flex_1().min_h_0().flex().child(body);
                match head {
                    Some((true, head)) => el.child(body).child(head),
                    Some((false, head)) => el.child(head).child(body),
                    None => el.child(body),
                }
            }
        };
        let row = frame.and_then(|f| f.header.as_ref()).filter(|h| !h.bottom() && !h.hover()).map(pane_size::header_height);
        el.children(self.render_floats(n, cx)).children(self.pane_grip(&n.id, row, cx)).into_any_element()
    }

    pub(super) fn render_block(&self, n: &Node, content: &Content, focused: &HashSet<String>, cx: &mut Context<Self>) -> AnyElement {
        match content {
            Content::Terminal { .. } => {
                let view = self.pane_view(&n.id);
                if view == PtyView::Peek {
                    return self.render_slot(&format!("{}#peek", n.id), cx);
                }
                let grid = match self.pane_term(&n.id).map(|t| shown_terminal(&t.view, cx)) {
                    Some(inner) => {
                        let id = n.id.clone();
                        div()
                            .size_full()
                            .on_any_mouse_down(cx.listener(move |this, _, _, cx| {
                                // Overlay terminals keep their own focus; chrome blocks share the pane focus API.
                                if this.focused_pane.as_deref() != Some(id.as_str())
                                    && (this.model.tab_of(&id).is_some() || terminal_block(&this.chrome, Some(&id)).is_some())
                                {
                                    this.model.focus_pane(&id);
                                    this.focused_pane = Some(id.clone());
                                    this.synced_model_pane = this.model.focused_pane();
                                    this.publish(cx);
                                    this.save();
                                    cx.notify();
                                }
                            }))
                            .child(inner)
                            .into_any_element()
                    }
                    None => div().into_any_element(),
                };
                if view == PtyView::Split {
                    self.render_split_view(&n.id, grid, cx)
                } else {
                    grid
                }
            }
            Content::Mod { .. } => {
                if n.id == "side-chat" && self.side_chat_terminal_mode().is_some() {
                    let term_el = match self.terms.get("side-chat#term").map(|t| (t.focus.clone(), shown_terminal(&t.view, cx))) {
                        Some((focus, inner)) => div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .bg(c("background"))
                            .on_any_mouse_down(cx.listener(move |_this, _, window, cx| {
                                focus.focus(window, cx);
                            }))
                            .child(inner)
                            .into_any_element(),
                        None => div().flex_1().min_h_0().w_full().bg(c("background")).into_any_element(),
                    };
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .bg(c("background"))
                        .child(div().flex_none().w_full().child(self.render_slot("side-chat#term-header", cx)))
                        .child(term_el)
                        .into_any_element()
                } else {
                    self.render_slot(&n.id, cx)
                }
            }
            Content::Agent { .. } => match self.shown_agent() {
                Some(addr) => match self.agent_view(&n.id, &addr) {
                    Some(t) => div().size_full().child(shown_terminal(&t.view, cx)).into_any_element(),
                    None => div().into_any_element(),
                },
                None => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(c("dim"))
                    .child("no agents yet. start claude, codex or pi in a terminal")
                    .into_any_element(),
            },
            Content::Context { .. } => match self.model.active_tab() {
                Some(c) => self.render_node(c.shown(), focused, self.pane_frame(), cx),
                None if self.documents.get("").is_some_and(|s| s.layout() == "loading") => div().size_full().into_any_element(),
                None => {
                    let key = crate::keys::listing().into_iter().find(|(_, _, a)| a == "space.new").map(|(_, k, _)| format!(" ({k})"));
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(c("dim"))
                        .child(format!("No space open. Make one{}.", key.unwrap_or_default()))
                        .into_any_element()
                }
            },
        }
    }

    fn render_split_view(&self, pane: &str, grid: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let ratio = self.split_ratio(pane);
        let id = pane.to_owned();
        let divider = div()
            .flex_none().w(settings::z(HANDLE)).h_full().cursor_col_resize()
            .flex().justify_center()
            .hover(|s| s.bg(c("hover")))
            .child(div().w(px(1.)).h_full().bg(c("border")))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                if ev.click_count == 2 {
                    this.split_ratios.remove(&id);
                    cx.notify();
                } else {
                    this.split_drag = Some(id.clone());
                }
                cx.stop_propagation();
            }));
        let column = |share| {
            let mut el = div().flex_1().min_w_0().h_full().overflow_hidden();
            el.style().flex_grow = Some(share);
            el
        };
        div().size_full().flex().flex_row()
            .child(column(ratio).child(grid))
            .child(divider)
            .child(column(1. - ratio).child(self.render_slot(&format!("{pane}#peek"), cx)))
            .into_any_element()
    }

    pub(super) fn render_slot(&self, slot: &str, cx: &mut Context<Self>) -> AnyElement {
        let in_overlay = slot.starts_with("overlay:") || self.overlays.iter().any(|o| o.layout.as_ref().is_some_and(|l| l.find(slot).is_some()));
        // A mod that is a pane in a tab: a click makes it the focused pane, and the
        // keyboard is its own (an editor, a board), like a terminal's.
        let pane_slot = slot.strip_suffix("#peek").unwrap_or(slot);
        let in_pane = self.model.tab_of(pane_slot).is_some();
        match self.copies.get(slot) {
            Some(Copy { root: Some(root), inst, .. }) => div()
                .size_full()
                .key_context(format!("Mod mod = {}", inst.name).as_str())
                .when(in_pane, |d| {
                    let id = pane_slot.to_owned();
                    d.on_any_mouse_down(cx.listener(move |this, _, _, cx| {
                        if this.focused_pane.as_deref() != Some(id.as_str()) {
                            this.model.focus_pane(&id);
                            this.focused_pane = Some(id.clone());
                            this.synced_model_pane = this.model.focused_pane();
                            this.publish(cx);
                            this.save();
                            cx.notify();
                        }
                    }))
                })
                // Bare layout clicks leave the keyboard with the pane, but an input
                // or other focusable control owns the keyboard once it takes focus.
                .when(!in_overlay && !in_pane, |d| {
                    d.capture_any_mouse_down(cx.listener(|_, _, window, cx| {
                        cx.defer_in(window, |this, window, cx| this.refocus_pane(window, cx));
                    }))
                })
                // Popups size to their content, up to the window: a column, so a mod
                // root with `min_h(0)` can shrink and scroll. Layout mods fill their block.
                // Not cached here: ShellRoot caches the mod's view itself and draws its
                // spinners over it, waking only itself (GPUI rebuilds all under a cached
                // view that changed, so a spinner step would rebuild the mod).
                .map(|d| if in_overlay { d.h_auto().min_h_0().flex().flex_col().child(root.clone()) } else { d.child(root.clone()) })
                .into_any_element(),
            Some(Copy { error, inst, .. }) => div()
                .id(SharedString::from(format!("err-{slot}")))
                .size_full()
                .p_2()
                .text_xs()
                .text_color(c("blocked"))
                .overflow_y_scroll()
                .child(format!("{} did not load:\n\n{}\n\nFix the files; Herdr2 retries on save.", inst.name, error.as_deref().unwrap_or("?")))
                .into_any_element(),
            None => div().into_any_element(),
        }
    }

    /// Plain fallback for `"header": { "content": "tabs" }`.
    pub(super) fn builtin_tabs(&self, n: &Node, cx: &mut Context<Self>) -> AnyElement {
        let active = n.active_child().map(|c| c.id.clone());
        let stack = n.id.clone();
        let mut row = div().size_full().flex().flex_row().bg(c("surface")).text_xs();
        for (i, ch) in n.children().iter().enumerate() {
            let (s, id) = (stack.clone(), ch.id.clone());
            let on = active.as_deref() == Some(ch.id.as_str());
            row = row.child(
                div()
                    .id(SharedString::from(format!("tab-{}", ch.id)))
                    .px_3()
                    .flex()
                    .items_center()
                    .text_color(if on { c("foreground") } else { c("muted") })
                    .when(on, |d| d.bg(c("raised")))
                    .on_click(cx.listener(move |this, _, w, cx| this.run("layout.select", json!({ "stack": s, "child": id }), w, cx)))
                    .child(ch.title.clone().unwrap_or_else(|| (i + 1).to_string())),
            );
        }
        row.into_any_element()
    }

    pub(super) fn separator(&self, n: &Node, axis: Axis, gap: f32, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = axis == Axis::Row;
        let zoom = settings::zoom();
        let line = n.divider.as_ref().map(|d| (d.width * zoom, c(&d.color)));
        let width = pane_size::separator_width(n, gap) * zoom;
        let mut sep = div().flex_none().relative().flex().items_center().justify_center();
        sep = if row { sep.w(px(width)).h_full() } else { sep.h(px(width)).w_full() };
        if let Some((w, color)) = line {
            let top = traffic_light_divider_inset(n, axis, index, cfg!(target_os = "macos"), zoom) * zoom;
            if top > 0.0
                && let Some(Paint::Color(background)) = n.children().iter().filter(|child| !child.hidden).nth(index).and_then(|child| child.background.as_ref())
            {
                sep = sep.bg(c(background));
            }
            sep = sep.child(separator_line(row, w, color, top));
        }
        if n.resizable() {
            let container = n.id.clone();
            let hit = HANDLE.max(width);
            sep = sep.child(
                div()
                    .absolute()
                    .when(row, |d| d.top_0().bottom_0().left(px((width - hit) / 2.0)).w(px(hit)).cursor_col_resize())
                    .when(!row, |d| d.left_0().right_0().top(px((width - hit) / 2.0)).h(px(hit)).cursor_row_resize())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            if let Some(space) = this.model.space_of(&container)
                                && this.require_document(space.machine.as_deref()).is_err() { return; }
                            this.drag = Some(Drag { container: container.clone(), index, axis });
                            cx.stop_propagation();
                        }),
                    ),
            );
        }
        sep.into_any_element()
    }

    pub(super) fn drag_to(&mut self, pos: Point<Pixels>) {
        let Some(d) = &self.drag else { return };
        let (container, index, axis) = (d.container.clone(), d.index, d.axis);
        let Some(node) = self.find_node_mut(&container).map(|n| n.clone()) else { return };
        if !node.resizable() { return; }
        let shown: Vec<&Node> = node.children().iter().filter(|c| !c.hidden).collect();
        let (Some(a), Some(b)) = (shown.get(index), shown.get(index + 1)) else { return };
        let bounds = self.bounds.borrow();
        let (Some(ba), Some(bb)) = (bounds.get(&a.id).copied(), bounds.get(&b.id).copied()) else { return };
        drop(bounds);
        let (start, p) = match axis {
            Axis::Row => (f32::from(ba.left()), f32::from(pos.x)),
            Axis::Column => (f32::from(ba.top()), f32::from(pos.y)),
        };
        let (la, lb) = match axis {
            Axis::Row => (f32::from(ba.size.width), f32::from(bb.size.width)),
            Axis::Column => (f32::from(ba.size.height), f32::from(bb.size.height)),
        };
        // Measured on screen; sizes are stored as designed (unzoomed).
        let zoom = settings::zoom();
        let (la, lb, start, p) = (la / zoom, lb / zoom, start / zoom, p / zoom);
        let total = la + lb;
        // Squeezed and zero-size siblings cannot both keep the drag minimum.
        if total <= 48.0 { return; }
        let min_a = a.min.unwrap_or(24.0).max(24.0);
        let max_a_from_b = total - b.min.unwrap_or(24.0).max(24.0);
        let max_a = a.max.map_or(max_a_from_b, |m| m.min(max_a_from_b)).clamp(24.0, total - 24.0);
        let min_a = b.max.map_or(min_a, |m| min_a.max(total - m)).clamp(24.0, total - 24.0);
        let new_a = if min_a <= max_a {
            (p - start).clamp(min_a, max_a)
        } else {
            (p - start).clamp(24.0, total - 24.0)
        };
        let (a_id, b_id) = (a.id.clone(), b.id.clone());
        let (sa, sb) = (a.size, b.size);
        let Some(parent) = self.find_node_mut(&container) else { return };
        let Some(children) = parent.children_mut() else { return };
        let set = |children: &mut Vec<Node>, id: &str, s: Span| {
            if let Some(n) = children.iter_mut().find(|n| n.id == id) {
                n.size = Some(s);
            }
        };
        match (sa, sb) {
            (Some(Span::Px { .. }), _) => set(children, &a_id, Span::Px { px: new_a.round() }),
            (_, Some(Span::Px { .. })) => set(children, &b_id, Span::Px { px: (total - new_a).round() }),
            _ => {
                let wa = match sa { Some(Span::Weight { weight }) => weight, _ => 1.0 };
                let wb = match sb { Some(Span::Weight { weight }) => weight, _ => 1.0 };
                let sum = wa + wb;
                set(children, &a_id, Span::Weight { weight: sum * new_a / total });
                set(children, &b_id, Span::Weight { weight: sum * (total - new_a) / total });
            }
        }
    }

    pub(super) fn render_overlays(&self, viewport: Size<Pixels>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let mut toast_y = 16.0;
        // Drawn last, so it stays clickable over an open dialog.
        let pill = self.render_update_pill(cx);
        if pill.is_some() {
            toast_y += UPDATE_PILL_HEIGHT + 8.0;
        }
        // Windows under dialogs, popups and toasts; each kind in the order opened
        // (a window pressed last is last: on top).
        let order = self.overlays.iter().filter(|o| o.kind == OverlayKind::Window).chain(self.overlays.iter().filter(|o| o.kind != OverlayKind::Window));
        for o in order {
            let id = o.id.clone();
            // Up to 1: a share of the window (terminals in overlays want room, not px).
            let span = |v: f32, full: Pixels| if v <= 1.0 { full * v } else { settings::z(v) };
            let (w, h) = (span(o.size.width, viewport.width), span(o.size.height, viewport.height));
            let sized = |v: f32| v > 0.0 || o.kind != OverlayKind::Window;
            let content = match &o.layout {
                Some(l) => self.render_node(l, &HashSet::new(), None, cx),
                None => self.render_slot(&o.slot, cx),
            };
            let body = div()
                .id(SharedString::from(format!("ov-{}", o.id)))
                .track_focus(&o.focus)
                // Esc stays with terminals (agents use it to interrupt) and windows.
                .when(o.layout.is_none() && o.kind.modal_keys(), |d| d.key_context("Overlay"))
                .when(sized(o.size.width), |d| d.w(w))
                .when(sized(o.size.height), |d| if o.fit { d.max_h(h) } else { d.h(h) })
                .when(!o.bare, |d| d.bg(c("popover")).border_1().border_color(c("border")).rounded(settings::z(8.0)).shadow_lg())
                .overflow_hidden()
                .flex()
                // Fit-content overlays shrink along the main axis: make it a column so a
                // dialog taller than `max_h` can shrink (and scroll) its inner content.
                .when(o.fit, |d| d.flex_col())
                // Scroll, hover and cursor stop here, not on the pane behind.
                .occlude()
                .when(o.kind != OverlayKind::Window, |d| d.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()))
                .child(content);
            match o.kind {
                OverlayKind::Window => out.push(self.render_window(o, body, viewport, cx)),
                OverlayKind::Dialog => out.push(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(hsla(0.0, 0.0, 0.0, 0.35))
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(!o.modal, |d| d.on_mouse_down(MouseButton::Left, cx.listener(move |this, _, w, cx| this.close_overlay(&id, w, cx))))
                        .child(body)
                        .into_any_element(),
                ),
                OverlayKind::Popup => {
                    let positioned = if let Some(off) = o.bottom {
                        let left_x = ((viewport.width - w) / 2.0).max(settings::z(16.0));
                        div().absolute().left(left_x).bottom(settings::z(off)).child(body).into_any_element()
                    } else {
                        let at = match o.top {
                            // Centered, hanging from `offset` px below the top (a drop-down from a bar).
                            Some(off) => point((viewport.width - w) / 2.0, settings::z(off)),
                            None => o.at,
                        };
                        position_popup(at, body).into_any_element()
                    };
                    out.push(
                        div()
                            .absolute()
                            .inset_0()
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, w, cx| this.close_overlay(&id, w, cx)))
                            .on_mouse_down(MouseButton::Right, cx.listener({
                                let id = o.id.clone();
                                move |this, _, w, cx| this.close_overlay(&id, w, cx)
                            }))
                            .child(positioned)
                            .into_any_element(),
                    );
                }
                OverlayKind::Toast => {
                    out.push(div().absolute().right(settings::z(16.0)).bottom(settings::z(toast_y)).child(body).into_any_element());
                    toast_y += o.size.height + 8.0;
                }
                OverlayKind::Float => {
                    let left_x = ((viewport.width - w) / 2.0).max(settings::z(16.0));
                    let positioned = if let Some(off) = o.bottom {
                        div().absolute().left(left_x).bottom(settings::z(off)).child(body)
                    } else if let Some(off) = o.top {
                        div().absolute().left(left_x).top(settings::z(off)).child(body)
                    } else {
                        div().absolute().left(o.at.x).top(o.at.y).child(body)
                    };
                    out.push(positioned.into_any_element());
                }
            }
        }
        out.extend(pill);
        out
    }
}

/// A view drawn again only when it changed: a terminal's output then
/// redraws that terminal, not every mod and pane in the window.
pub(crate) fn cached<V: Render>(view: &Entity<V>) -> AnyElement {
    view.clone().cached(StyleRefinement::default().size_full()).into_any_element()
}

pub(crate) fn shown_terminal(view: &Entity<TerminalView>, cx: &App) -> AnyElement {
    view.read(cx).mark_shown();
    cached(view)
}

pub(super) fn sized(slot: Div, n: &Node, axis: Axis, total_weight: f32) -> Div {
    let mut slot = slot;
    let row = axis == Axis::Row;
    match n.size {
        Some(Span::Px { px: v }) => {
            slot = slot.flex_none();
            slot = if row { slot.w(settings::z(v)).h_full() } else { slot.h(settings::z(v)).w_full() };
        }
        _ => {
            let w = pane_size::weight(n);
            let s = slot.style();
            s.flex_grow = Some(w / total_weight);
            s.flex_shrink = Some(1.0);
            s.flex_basis = Some(relative(0.).into());
            slot = if row { slot.h_full() } else { slot.w_full() };
        }
    }
    if let Some(min) = n.min {
        slot = if row { slot.min_w(settings::z(min)) } else { slot.min_h(settings::z(min)) };
    }
    if let Some(max) = n.max {
        slot = if row { slot.max_w(settings::z(max)) } else { slot.max_h(settings::z(max)) };
    }
    slot
}

pub(super) fn apply_look(el: Div, n: &Node, focused: bool) -> Div {
    let mut el = el;
    let focus = n.focus.as_ref().filter(|_| focused);
    if let Some(bg) = focus.and_then(|f| f.background.as_ref()) {
        el = el.bg(c(bg));
    } else if let Some(bg) = &n.background {
        el = paint(el, bg);
    }
    if let Some(line) = pane_size::node_border(n, focused) {
        el = el.border(settings::z(line.width)).border_color(c(&line.color));
    }
    if let Some(r) = n.radius {
        el = el.rounded(settings::z(r));
    }
    if n.padding.is_some() {
        let (y, x) = pane_size::padding(n);
        el = el.py(settings::z(y)).px(settings::z(x));
    }
    shadow(el, n.shadow.as_deref())
}

/// A color or gradient paints the element; an image is a layer behind
/// whatever comes after it (call before adding content).
pub(super) fn paint(el: Div, bg: &Paint) -> Div {
    match bg {
        Paint::Color(name) => el.bg(c(name)),
        Paint::Gradient { gradient: [a, b], angle } => el.bg(linear_gradient(*angle, linear_color_stop(c(a), 0.), linear_color_stop(c(b), 1.))),
        Paint::Image { image, fit } => {
            let fit = match fit {
                Fit::Cover => ObjectFit::Cover,
                Fit::Contain => ObjectFit::Contain,
            };
            el.child(img(mods::app_dir().join(image)).absolute().top_0().left_0().size_full().object_fit(fit))
        }
    }
}

pub(super) fn shadow(el: Div, s: Option<&str>) -> Div {
    match s {
        Some("sm") => el.shadow_sm(),
        Some("md") => el.shadow_md(),
        Some("lg") => el.shadow_lg(),
        _ => el,
    }
}

impl Render for AppWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::bench::count(&crate::bench::WINDOW);
        let _timed = crate::bench::timed(&crate::bench::WINDOW_US);
        crate::bench::frame_start();
        crate::terminal::next_frame();
        window.set_rem_size(px(settings::ui_font_size()));
        // A terminal the person clicked into becomes the focused pane.
        let clicked = self
            .terms
            .iter()
            .find(|(_, t)| t.focus.is_focused(window))
            .map(|(id, _)| id.clone());
        if clicked.is_some() && self.focused_block.take().is_some() {
            self.publish(cx);
        }
        // A window's terminal with the keyboard is what focused() reports; the pane under it stays.
        let in_window = overlay_terminal_block(&self.overlays, clicked.as_deref()).map(|n| n.id.clone());
        if in_window != self.window_terminal {
            self.window_terminal = in_window;
            self.publish(cx);
        }
        if let Some(id) = clicked
            && self.focused_pane.as_deref() != Some(id.as_str())
            && (self.model.tab_of(&id).is_some() || terminal_block(&self.chrome, Some(&id)).is_some())
        {
            self.model.focus_pane(&id);
            self.focused_pane = Some(id);
            self.synced_model_pane = self.model.focused_pane();
            self.publish(cx);
        }
        self.publish_focused_selection(window, cx);
        self.prune_stale_polish_undo(cx);
        self.tick_floats(window);
        self.apply_titlebar(window);
        self.apply_blur(window);
        if mods::publish_window(self.window_json(window)) {
            self.refresh_snapshot_mods(cx);
        }
        let focused = self.focused_path(window, cx);
        let tree = self.render_node(&self.chrome, &focused, None, cx);
        let tree = self.window_frame(tree, window, cx);
        let overlays = self.render_overlays(window.viewport_size(), cx);
        let tracker = self.float_tracker(cx);
        let win_tracker = self.window_tracker(cx);
        let pane_drag = self.pane_drag_layer(cx);
        div()
            .id("herdr")
            .track_focus(&self.focus)
            // `layout:<name>` key sections apply while that layout shows.
            .key_context(format!("Herdr layout = {}", self.layout_name).as_str())
            .size_full()
            .relative()
            .bg(c("background"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .on_action(cx.listener(|this, a: &ShellAction, w, cx| {
                if mods::shared("settings.recording_shortcut") == Some(Value::Bool(true))
                    && this.overlays.iter().any(|o| o.id == "settings")
                {
                    return;
                }
                #[cfg(any(target_os = "macos", test))]
                if matches!(a.id(), "terminal.copy" | "terminal.paste")
                    && crate::macos::dispatch_edit(a, this.terms.values().any(|t| t.view.read(cx).owns_keyboard_focus(w, cx)), w, cx) {
                    return;
                }
                // Nothing selected: the copy chord goes to the program (#216).
                if a.id() == "terminal.copy" {
                    if !this.copy_key(w, cx) {
                        cx.propagate();
                    }
                    return;
                }
                this.run_action(a.id(), w, cx);
            }))
            .on_action(cx.listener(|this, a: &crate::keys::CommandBinding, w, cx| {
                if mods::shared("settings.recording_shortcut") == Some(Value::Bool(true))
                    && this.overlays.iter().any(|o| o.id == "settings")
                {
                    return;
                }
                match a.command() {
                    Ok((name, args)) => {
                        #[cfg(target_os = "macos")]
                        if let Some(action) = crate::macos::action(&name) {
                            w.dispatch_action(action, cx);
                            return;
                        }
                        this.run_key(&name, args, w, cx);
                    }
                    Err(error) => this.command_error("Key binding", &error, w, cx),
                }
            }))
            // Ctrl (Cmd) alone shows links in the pane under the pointer, focused or not.
            .on_modifiers_changed(cx.listener(|this, _: &ModifiersChangedEvent, _, cx| {
                for t in this.terms.values() {
                    if t.view.read(cx).hovered() {
                        t.view.update(cx, |_, cx| cx.notify());
                    }
                }
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if mods::shared("settings.recording_shortcut") == Some(Value::Bool(true))
                    && this.overlays.iter().any(|o| o.id == "settings")
                {
                    let m = &ev.keystroke.modifiers;
                    let key = ev.keystroke.key.as_str();
                    let is_bare_mod = key.is_empty()
                        || matches!(
                            key,
                            "control" | "shift" | "alt" | "platform" | "super" | "meta" | "function" | "capslock"
                        );
                    if !is_bare_mod {
                        if key == "escape" && !m.control && !m.alt && !m.platform && !m.shift {
                            mods::set_shared("settings.recording_shortcut".into(), Value::Bool(false));
                        } else {
                            let chord = ev.keystroke.unparse();
                            mods::set_shared("settings.recording_shortcut".into(), Value::Bool(false));
                            if gpui::Keystroke::parse(&chord).is_ok() {
                                static REC_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                                let seq = REC_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                mods::set_shared("settings.recorded_shortcut".into(), json!({ "seq": seq, "chord": chord }));
                            }
                        }
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                }
                if let Some(stage) = this.predict_session.as_ref().map(|s| s.stage) {
                    let m = &ev.keystroke.modifiers;
                    let key = ev.keystroke.key.as_str();
                    let no_mods = !m.control && !m.alt && !m.platform && !m.shift;
                    if key == "escape" && !m.control && !m.alt && !m.platform {
                        this.cancel_predict(window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if stage == PredictStage::Ready {
                        if key == "up" && no_mods {
                            this.step_cli_prediction(-1, cx);
                            cx.stop_propagation();
                            return;
                        }
                        if key == "down" && no_mods {
                            this.step_cli_prediction(1, cx);
                            cx.stop_propagation();
                            return;
                        }
                        if key == "tab" && !m.control && !m.alt && !m.platform {
                            if m.shift {
                                this.step_cli_prediction(1, cx);
                            } else {
                                this.apply_cli_prediction(None, window, cx);
                            }
                            cx.stop_propagation();
                            return;
                        }
                        if key == "enter" && no_mods {
                            this.apply_cli_prediction(None, window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        if no_mods && matches!(key, "1" | "2" | "3") {
                            let idx = (key.as_bytes()[0] - b'1') as usize;
                            let in_range = this.predict_session.as_ref().is_some_and(|s| idx < s.suggestions.len());
                            if in_range {
                                this.apply_cli_prediction(Some(idx), window, cx);
                                cx.stop_propagation();
                                return;
                            }
                        }
                        if key == "r" && no_mods {
                            if let Some(addr) = this.predict_session.as_ref().map(|s| s.addr.clone()) {
                                this.predict_cli_terminal(addr, true, window, cx);
                                cx.stop_propagation();
                                return;
                            }
                        }
                    }
                }
                if ev.keystroke.key == "escape" {
                    if this.polish_progress.as_ref().is_some_and(|p| p.stage == PolishStage::Polishing) {
                        this.cancel_polish(window, cx);
                        cx.stop_propagation();
                    } else if this.pane_drag.is_some() {
                        this.cancel_pane_drag(cx);
                        cx.stop_propagation();
                    } else if cx.stop_active_drag(window) {
                        cx.stop_propagation();
                    }
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if ev.keystroke.key == "escape" && !m.control && !m.alt && !m.platform {
                    let window_holds_keys = window.focused(cx).is_none() || this.focus.is_focused(window);
                    let overlay_open = this.overlays.iter().any(|o| o.kind.modal_keys() || o.kind == OverlayKind::Popup);
                    if window_holds_keys
                        && this.focused_block.is_none()
                        && !overlay_open
                        && let Some(pane) = this.focused_pane.clone().or_else(|| this.model.focused_pane())
                        && let Some(addr) = this.model.any_address_of(&pane)
                        && (is_acp_addr(&addr) || this.pane_view(&pane).has_chat())
                        && matches!(this.model.status(&addr), Some("working" | "starting"))
                    {
                        let core = this.core.clone();
                        cx.background_executor()
                            .spawn(async move {
                                if let Err(e) = core.call("agent.interrupt", json!({ "agent": addr })) {
                                    tracing::warn!("escape interrupt {addr}: {e:#}");
                                }
                            })
                            .detach();
                        cx.stop_propagation();
                    }
                }
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if !this.window_active || this.overlays.iter().any(|o| o.kind.modal_keys() || o.kind == OverlayKind::Popup) {
                    return;
                }
                if matches!(
                    ev.keystroke.key.as_str(),
                    "shift" | "control" | "alt" | "platform" | "super" | "capslock" | "fn"
                ) {
                    return;
                }
                let viewed = this.viewed_addresses();
                // Typing into an open pane must also begin waking its idle-parked ACP session.
                this.wake_viewed_parked_agents(&viewed, cx);
                let done_addrs: Vec<String> = viewed
                    .into_iter()
                    .filter(|addr| this.model.status(addr) == Some("done"))
                    .collect();
                if !done_addrs.is_empty() && this.acknowledge_seen(&done_addrs, cx) {
                    this.publish(cx);
                    this.refresh_snapshot_mods(cx);
                    cx.notify();
                }
            }))
            .capture_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.pointer = ev.position;
                let blocking_overlay = this
                    .overlays
                    .iter()
                    .any(|o| (o.kind.modal_keys() || o.kind == OverlayKind::Popup) && o.id != "terminal-peek");
                if !blocking_overlay
                    && this.window_active
                    && let Some(addr) = this.agent_address_at(ev.position)
                {
                    // Clicking an open pane wakes its idle-parked ACP session in the background.
                    this.wake_viewed_parked_agents(std::slice::from_ref(&addr), cx);
                    if this.model.status(&addr) == Some("done") && this.acknowledge_seen(&[addr], cx) {
                        this.publish(cx);
                        this.refresh_snapshot_mods(cx);
                        cx.notify();
                    }
                }
                if (ev.button == MouseButton::Left || ev.button == MouseButton::Right)
                    && !this.overlays.iter().any(|o| o.kind.modal_keys() || o.kind == OverlayKind::Popup)
                {
                    let bounds = this.bounds.borrow();
                    let in_files_overlay = this.overlays.iter().any(|o| o.id == "files-preview")
                        && bounds.get("overlay:files-preview").is_some_and(|b| b.contains(&ev.position));
                    let in_files_panel = this.files_panel_visible()
                        && bounds.get("files").is_some_and(|b| b.contains(&ev.position));
                    if in_files_overlay || in_files_panel {
                        this.rename_focus = RenameFocus::Files;
                    } else if ev.button == MouseButton::Left {
                        if bounds.get("spaces").is_some_and(|b| b.contains(&ev.position)) {
                            this.rename_focus = RenameFocus::Space;
                        } else if bounds.get("agents").is_some_and(|b| b.contains(&ev.position)) {
                            if !matches!(this.rename_focus, RenameFocus::Agent(_)) {
                                this.rename_focus = RenameFocus::Agent(None);
                            }
                        } else {
                            this.rename_focus = RenameFocus::Tab;
                        }
                    }
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                this.drag_window(ev, window);
                if let Some(id) = &this.split_drag {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.split_drag = None;
                    } else if let Some(bounds) = this.bounds.borrow().get(id) {
                        let width = f32::from(bounds.size.width);
                        if width > 0. {
                            let ratio = f32::from(ev.position.x - bounds.left()) / width;
                            this.split_ratios.insert(id.clone(), ratio.clamp(0.2, 0.8));
                            cx.notify();
                        }
                    }
                    return;
                }
                if this.drag.is_none() {
                    return;
                }
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.drag = None;
                    this.save();
                    this.publish(cx);
                    return;
                }
                this.drag_to(ev.position);
                cx.notify();
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, window, cx| {
                this.drag_from = None;
                this.split_drag = None;
                if this.drag.take().is_some() {
                    this.save();
                    // Mods see the new sizes (the sidebar picks its rail by width).
                    this.publish(cx);
                    this.flush_documents(false, window, cx);
                }
            }))
            .child(tree)
            .children(overlays)
            .children(tracker)
            .children(win_tracker)
            .child(pane_drag)
            .child(crate::bench::frame_end())
    }
}
