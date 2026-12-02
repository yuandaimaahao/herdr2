//! A scroll area that paints scrollbars over the element it was called on.
//!
//! This lives here rather than being imported because the shell is built on
//! `gpui-base` alone: everything it draws has to be expressible in the base
//! layer, and a dependency on `gpui-component` would put the product component
//! library underneath a runtime that is supposed to sit beside it. The scrollbar
//! itself — [`gpui_base::Scrollbar`] — is a base type; only this wrapper had to
//! come along. `gpui-component` keeps its own copy behind a
//! `ScrollableElement` trait; the shell needs one call site, so it names
//! [`Scrollable`] directly and skips the trait.

use std::{
    panic::Location,
    time::{Duration, Instant},
};

use gpui::{
    App, Div, Element, ElementId, InteractiveElement, IntoElement, Overflow, ParentElement,
    PointRefinement, RenderOnce, ScrollHandle, StatefulInteractiveElement, StyleRefinement, Styled,
    Window, div, prelude::FluentBuilder,
};
use gpui_base::{ElementExt as _, InteractiveElementExt as _, Scrollbar, ScrollbarAxis, StyledExt as _};

const BOTTOM_SNAP_EPSILON: f32 = 4.0;
const REMOUNT_RESTORE_WINDOW: Duration = Duration::from_millis(1500);

/// A scrollable element wrapper that renders the original element as the scroll area and overlays scrollbars.
#[derive(IntoElement)]
pub(crate) struct Scrollable<E: InteractiveElement + Styled + ParentElement + Element> {
    id: ElementId,
    element: E,
    axis: ScrollbarAxis,
    // HERDR: `mode(...)` on an `overflow_*_scrollbar` element.
    mode: Option<gpui_base::ScrollbarMode>,
    owned_scroll: Option<crate::entities::PlainScrollHandle>,
}

impl<E> Scrollable<E>
where
    E: InteractiveElement + Styled + ParentElement + Element,
{
    #[track_caller]
    pub(crate) fn new(element: E, axis: impl Into<ScrollbarAxis>) -> Self {
        Self {
            id: caller_id(),
            element,
            axis: axis.into(),
            mode: None,
            owned_scroll: None,
        }
    }

    pub(crate) fn track_scroll(mut self, handle: Option<crate::entities::PlainScrollHandle>) -> Self {
        self.owned_scroll = handle;
        self
    }

    pub(crate) fn mode(mut self, mode: Option<gpui_base::ScrollbarMode>) -> Self {
        self.mode = mode;
        self
    }

    /// Set a specific element id, default is the [`std::panic::Location::caller`].
    ///
    /// Only needed when one call site creates several scrollables, which would
    /// otherwise share a single scroll position.
    pub(crate) fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }
}

impl<E> Styled for Scrollable<E>
where
    E: InteractiveElement + Styled + ParentElement + Element,
{
    fn style(&mut self) -> &mut StyleRefinement {
        self.element.style()
    }
}

impl<E> ParentElement for Scrollable<E>
where
    E: InteractiveElement + Styled + ParentElement + Element,
{
    fn extend(&mut self, elements: impl IntoIterator<Item = gpui::AnyElement>) {
        self.element.extend(elements)
    }
}

impl<E> InteractiveElement for Scrollable<E>
where
    E: InteractiveElement + Styled + ParentElement + Element,
{
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.element.interactivity()
    }
}

impl<E> RenderOnce for Scrollable<E>
where
    E: InteractiveElement + Styled + ParentElement + Element + 'static,
{
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll_handle = self.owned_scroll.as_ref().map(|owned| owned.handle.clone())
            .unwrap_or_else(|| scroll_handle_for(&self.id, window, cx));

        let mounted_probe =
            window.use_keyed_state((self.id.clone(), "scroll-mounted"), cx, |_, _| false);
        let just_remounted = !*mounted_probe.read(cx);
        if just_remounted {
            mounted_probe.update(cx, |mounted, _| *mounted = true);
        }

        let requested = if let Some(owned) = self.owned_scroll.as_ref() {
            let mut st = owned.state.borrow_mut();
            let current_offset = scroll_handle.offset();
            let user_moved_y = self.axis.has_vertical()
                && st
                    .last_offset
                    .is_some_and(|prev| (current_offset.y - prev.y).abs() > gpui::px(0.5));
            let user_moved_x = self.axis.has_horizontal()
                && st
                    .last_offset
                    .is_some_and(|prev| (current_offset.x - prev.x).abs() > gpui::px(0.5));

            if user_moved_y {
                st.remount_restore = None;
                let prev_y = st.last_offset.unwrap().y;
                if current_offset.y > prev_y
                    && st.last_max_offset.y + current_offset.y > gpui::px(BOTTOM_SNAP_EPSILON)
                {
                    st.stick_to_bottom = false;
                    st.was_at_bottom = false;
                } else if st.last_max_offset.y > gpui::px(0.)
                    && st.last_max_offset.y + current_offset.y <= gpui::px(BOTTOM_SNAP_EPSILON)
                {
                    st.was_at_bottom = true;
                }
            } else if user_moved_x {
                st.remount_restore = None;
            }

            if just_remounted && !user_moved_y && !user_moved_x && st.last_offset.is_some() {
                if let Some(existing) = st.remount_restore.as_mut() {
                    existing.deadline = Instant::now() + REMOUNT_RESTORE_WINDOW;
                } else {
                    let target_offset = st.last_offset.unwrap_or(current_offset);
                    let was_at_bottom =
                        self.axis.has_vertical() && (st.stick_to_bottom || st.was_at_bottom);
                    let has_scroll = (self.axis.has_vertical() && target_offset.y < gpui::px(0.))
                        || (self.axis.has_horizontal() && target_offset.x < gpui::px(0.));
                    if was_at_bottom || has_scroll {
                        st.remount_restore = Some(crate::entities::RemountRestore {
                            was_at_bottom,
                            target_offset,
                            target_max_y: st.last_max_offset.y,
                            target_max_x: st.last_max_offset.x,
                            deadline: Instant::now() + REMOUNT_RESTORE_WINDOW,
                        });
                    }
                }
            }

            let pending_bottom = std::mem::take(&mut st.pending_bottom);
            if self.axis.has_vertical() && (pending_bottom || st.stick_to_bottom) {
                scroll_handle.scroll_to_bottom();
            } else if let Some(restore) = st.remount_restore {
                if Instant::now() <= restore.deadline {
                    if restore.was_at_bottom && self.axis.has_vertical() {
                        scroll_handle.scroll_to_bottom();
                    } else {
                        let mut desired = current_offset;
                        if self.axis.has_vertical() {
                            desired.y = restore.target_offset.y;
                        }
                        if self.axis.has_horizontal() {
                            desired.x = restore.target_offset.x;
                        }
                        scroll_handle.set_offset(desired);
                    }
                } else {
                    st.remount_restore = None;
                }
            }

            st.pending.take()
        } else {
            None
        };

        // Preserve the caller-requested size on the wrapper, while keeping the
        // caller's element as the actual scroll-tracked layout container.
        let root_style = root_style_from(&mut self.element, self.axis);

        let root_id = self.id.clone();
        let area_id = (self.id.clone(), "area");
        let content_id = (self.id.clone(), "content");
        let scrollbar_id = (self.id.clone(), "scrollbar");

        let content = self
            .element
            .id(content_id)
            .flex_none()
            .map(|this| match self.axis {
                ScrollbarAxis::Vertical => this.h_auto().min_h_full(),
                ScrollbarAxis::Horizontal => this.w_auto().min_w_full(),
                ScrollbarAxis::Both => this.size_auto().min_size_full(),
            });

        // The wrapper's area has one content child, while script indices name
        // the content's children. Measure those without changing their layout.
        let content = if let Some(index) = requested {
            let items = ScrollHandle::default();
            let measured = items.clone();
            let area = scroll_handle.clone();
            let state = self.owned_scroll.as_ref().map(|owned| owned.state.clone());
            let axis = self.axis;
            content.track_scroll(&items).on_prepaint(move |_, window, _| {
                let Some(child) = measured.bounds_for_item(index) else { return };
                let viewport = area.bounds();
                let mut offset = area.offset();
                if axis.has_horizontal() {
                    offset.x += reveal_delta(child.left(), child.right(), viewport.left(), viewport.right());
                }
                if axis.has_vertical() {
                    offset.y += reveal_delta(child.top(), child.bottom(), viewport.top(), viewport.bottom());
                }
                if offset != area.offset() {
                    window.on_next_frame(move |window, _| {
                        area.set_offset(offset);
                        if let Some(state) = &state {
                            state.borrow_mut().last_offset = Some(offset);
                        }
                        window.refresh();
                    });
                }
            })
        } else {
            content
        };

        // Keep the scroll area in the normal flow: its content size must
        // propagate to auto-sized ancestors (e.g. a Dialog that grows with
        // its content). An absolutely positioned scroll area would collapse
        // such ancestors to zero height.
        let scroll_area = div()
            .id(area_id)
            .size_full()
            .flex()
            .track_scroll(&scroll_handle)
            .map(|this| match self.axis {
                ScrollbarAxis::Vertical => this.flex_col().overflow_y_scroll(),
                ScrollbarAxis::Horizontal => this.flex_row().overflow_x_scroll(),
                ScrollbarAxis::Both => this.overflow_scroll(),
            })
            // On a single-axis area gpui otherwise remaps the other axis' delta
            // onto ours, so a purely horizontal swipe scrolls this vertically.
            .lock_scroll_axis()
            .child(content);

        // Record the post-clamp offset and max_offset after `scroll_area`
        // prepaints so the next frame can distinguish user scrolls from
        // remount clamping caused by async child layout (`TextView`, images).
        let scroll_area = if let Some(owned) = self.owned_scroll.as_ref() {
            let area = scroll_handle.clone();
            let state = owned.state.clone();
            let axis = self.axis;
            scroll_area.on_prepaint(move |_, window, _| {
                let off = area.offset();
                let max = area.max_offset();
                let callback = {
                    let mut st = state.borrow_mut();
                    let moved = st.last_offset.is_some_and(|prev| {
                        (off.x - prev.x).abs() > gpui::px(0.5)
                            || (off.y - prev.y).abs() > gpui::px(0.5)
                    });
                    st.last_offset = Some(off);
                    st.last_max_offset = max;
                    if let Some(restore) = st.remount_restore {
                        if !restore.was_at_bottom {
                            let y_done =
                                !axis.has_vertical() || max.y >= restore.target_max_y - gpui::px(1.);
                            let x_done =
                                !axis.has_horizontal() || max.x >= restore.target_max_x - gpui::px(1.);
                            if y_done && x_done {
                                st.remount_restore = None;
                            }
                        }
                    }
                    if st.remount_restore.is_none() {
                        st.was_at_bottom = axis.has_vertical()
                            && max.y > gpui::px(0.)
                            && (max.y + off.y) <= gpui::px(BOTTOM_SNAP_EPSILON);
                    }
                    if moved && st.remount_restore.is_none() {
                        st.on_scroll.clone()
                    } else {
                        None
                    }
                };
                if let Some(callback) = callback {
                    window.on_next_frame(move |window, cx| {
                        callback(window, cx);
                    });
                }
            })
        } else {
            scroll_area
        };

        div()
            .id(root_id)
            .size_full()
            .refine_style(&root_style)
            .relative()
            .child(scroll_area)
            .child(render_scrollbar(
                scrollbar_id,
                &scroll_handle,
                self.axis,
                self.mode,
                window,
                cx,
            ))
    }
}

fn reveal_delta(start: gpui::Pixels, end: gpui::Pixels, near: gpui::Pixels, far: gpui::Pixels) -> gpui::Pixels {
    if end - start > far - near || start < near {
        near - start
    } else if end > far {
        far - end
    } else {
        gpui::px(0.)
    }
}

#[inline]
#[track_caller]
fn caller_id() -> ElementId {
    ElementId::CodeLocation(*Location::caller())
}

#[inline]
fn scroll_handle_for(id: &ElementId, window: &mut Window, cx: &mut App) -> ScrollHandle {
    window
        .use_keyed_state(id.clone(), cx, |_, _| ScrollHandle::default())
        .read(cx)
        .clone()
}

/// Copies the outer layout styles from the element, so the wrapper can
/// participate in the parent's layout the same way the source element would.
///
/// The scrolled axis is marked clipped here for the same reason as in
/// `gpui_component::scroll::scrollable`: a flex item only drops its
/// content-based automatic minimum size when its own overflow is not
/// [`Overflow::Visible`], and the scrolled overflow lives on the inner scroll
/// area. Without it a scroll region used as a flex item pushes its siblings out
/// of the container instead of scrolling.
#[inline]
fn root_style_from<E>(element: &mut E, axis: ScrollbarAxis) -> StyleRefinement
where
    E: Styled,
{
    let style = element.style();
    let root = StyleRefinement {
        size: style.size.clone(),
        min_size: style.min_size.clone(),
        max_size: style.max_size.clone(),
        flex_grow: style.flex_grow,
        flex_shrink: style.flex_shrink,
        flex_basis: style.flex_basis,
        align_self: style.align_self,
        overflow: PointRefinement {
            x: axis.has_horizontal().then_some(Overflow::Hidden),
            y: axis.has_vertical().then_some(Overflow::Hidden),
        },
        ..Default::default()
    };
    // Keep max-size constraints on the outer viewport wrapper, never on the
    // inner content container — otherwise Taffy clamps the content to the
    // viewport height/width and leaves zero scrollable overflow.
    if axis.has_vertical() {
        style.max_size.height = None;
    }
    if axis.has_horizontal() {
        style.max_size.width = None;
    }
    root
}

#[inline]
fn render_scrollbar(
    id: impl Into<ElementId>,
    scroll_handle: &ScrollHandle,
    axis: ScrollbarAxis,
    mode: Option<gpui_base::ScrollbarMode>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    // Do not render scrollbar when inspector is picking elements,
    // to allow us to pick the background elements.
    let is_inspector_picking = window.is_inspector_picking(cx);
    if is_inspector_picking {
        return div();
    }

    div()
        .absolute()
        .inset_0()
        .debug_selector(|| "scrollbar-overlay".to_string())
        .child(
            Scrollbar::new(scroll_handle)
                .id(id)
                .axis(axis)
                .viewport_from_layout()
                .map(|bar| match mode {
                    Some(mode) => bar.mode(mode),
                    None => bar,
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, Context, Pixels, Render, TestAppContext, VisualTestContext, canvas, px};
    use std::{cell::Cell, rc::Rc};

    struct FlexItemScrollableTest {
        header_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
        footer_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    }

    impl Render for FlexItemScrollableTest {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let header_bounds = self.header_bounds.clone();
            let footer_bounds = self.footer_bounds.clone();
            // A fixed-height column of header, flexible scroll area, footer.
            // The content is far taller than the room left for the area, so
            // the area must shrink into the remaining 60px and scroll.
            gpui_base::v_flex()
                .w(px(100.))
                .h(px(100.))
                .child(
                    div().h(px(20.)).flex_shrink_0().child(
                        canvas(
                            move |bounds, _, _| header_bounds.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .size_full(),
                    ),
                )
                .child(Scrollable::new(
                    gpui_base::v_flex()
                        .flex_1()
                        .children((0..6).map(|_| div().h(px(50.)).flex_shrink_0())),
                    ScrollbarAxis::Vertical,
                ))
                .child(
                    div().h(px(20.)).flex_shrink_0().child(
                        canvas(
                            move |bounds, _, _| footer_bounds.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .size_full(),
                    ),
                )
        }
    }

    #[gpui::test]
    fn scrollable_flex_item_shrinks_below_its_content(cx: &mut TestAppContext) {
        // Debug selectors are disabled in release builds; capture laid-out
        // bounds directly so the Shell's release test suite checks the layout.
        let header_bounds = Rc::new(Cell::new(None));
        let footer_bounds = Rc::new(Cell::new(None));
        let (_, cx) = cx.add_window_view(|_, _| FlexItemScrollableTest {
            header_bounds: header_bounds.clone(),
            footer_bounds: footer_bounds.clone(),
        });
        let cx: &mut VisualTestContext = cx;
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });

        // Header and footer stay inside the 100px column, so the area took the
        // 60px left over instead of its content height.
        assert_eq!(
            header_bounds.get().expect("header was laid out").top(),
            px(0.)
        );
        assert_eq!(
            footer_bounds.get().expect("footer was laid out").top(),
            px(80.)
        );
    }

    #[gpui::test]
    fn scrollable_with_max_h_overflows_and_wheels(cx: &mut TestAppContext) {
        struct MaxHScrollTest {
            handle: ScrollHandle,
        }
        impl Render for MaxHScrollTest {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let rows = (0..14).map(|i| {
                    div()
                        .id(("row", i))
                        .w_full()
                        .h(px(25.))
                        .flex_none()
                        .child(format!("model-{i}"))
                });
                gpui_base::v_flex()
                    .w(px(300.))
                    .child(
                        Scrollable::new(
                            div()
                                .w_full()
                                .h(px(160.))
                                .max_h(px(160.))
                                .child(gpui_base::v_flex().w_full().gap(px(2.)).children(rows)),
                            ScrollbarAxis::Vertical,
                        )
                        .id("max-h-scroll")
                        .track_scroll(Some(crate::entities::PlainScrollHandle {
                            handle: self.handle.clone(),
                            state: Default::default(),
                        })),
                    )
            }
        }
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view(|_, _| MaxHScrollTest { handle: handle.clone() });
        let cx: &mut VisualTestContext = cx;
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
        let max_off = handle.max_offset();
        assert!(
            max_off.height > px(100.),
            "content taller than 160px must produce vertical scroll range, got max_offset={max_off:?}"
        );
        let pt = gpui::point(px(100.), px(80.));
        cx.simulate_mouse_move(pt, None, Default::default());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-120.))),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
        assert!(
            handle.offset().y < px(-50.),
            "wheel event must scroll the list vertically, got offset={:?}",
            handle.offset()
        );
    }

    #[gpui::test]
    fn scrollable_stays_at_bottom_after_page_switch_with_async_remount_collapse(cx: &mut TestAppContext) {
        struct PageSwitchScrollTest {
            handle: crate::entities::PlainScrollHandle,
            show_chat: bool,
            async_loaded: bool,
        }
        impl Render for PageSwitchScrollTest {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                if !self.show_chat {
                    return div().w(px(300.)).h(px(200.)).child("other page").into_any_element();
                }
                let loaded = self.async_loaded;
                let rows = (0..16).map(|i| {
                    // Simulate >4KB TextView blocks that measure 0px on Frame 1 after remount
                    // until their background parse finishes on Frame 2.
                    let height = if i % 2 == 0 || loaded { px(100.) } else { px(0.) };
                    div().id(("msg", i)).w_full().h(height).flex_none()
                });
                div()
                    .w(px(300.))
                    .h(px(200.))
                    .child(
                        Scrollable::new(
                            gpui_base::v_flex().w_full().children(rows),
                            ScrollbarAxis::Vertical,
                        )
                        .id("chat-transcript")
                        .track_scroll(Some(self.handle.clone())),
                    )
                    .into_any_element()
            }
        }

        let plain = crate::entities::PlainScrollHandle::default();
        let (view, cx) = cx.add_window_view(|_, _| PageSwitchScrollTest {
            handle: plain.clone(),
            show_chat: true,
            async_loaded: true,
        });
        let cx: &mut VisualTestContext = cx;
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });

        // User scrolls manually all the way to the bottom (without stick_to_bottom enabled).
        let pt = gpui::point(px(150.), px(100.));
        cx.simulate_mouse_move(pt, None, Default::default());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });

        let full_max = plain.handle.max_offset().height;
        assert!(full_max >= px(1390.), "expected full max_offset ~1400, got {full_max:?}");
        assert!(
            (plain.handle.offset().y + full_max).abs() <= px(1.),
            "should be at bottom before leaving, offset={:?} max={full_max:?}",
            plain.handle.offset()
        );

        // Switch to another page for a frame so GPUI evicts keyed states.
        view.update(cx, |v, cx| {
            v.show_chat = false;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });

        // Return to the conversation page: Frame 1 has collapsed async blocks (half height).
        view.update(cx, |v, cx| {
            v.show_chat = true;
            v.async_loaded = false;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });
        assert!(
            plain.handle.max_offset().height < full_max - px(500.),
            "frame 1 after remount should simulate collapsed async height, got {:?}",
            plain.handle.max_offset()
        );

        // Frame 2: async blocks finish parsing and expand back to full height.
        view.update(cx, |v, cx| {
            v.async_loaded = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });

        let restored_max = plain.handle.max_offset().height;
        let restored_y = plain.handle.offset().y;
        assert!(
            (restored_y + restored_max).abs() <= px(1.),
            "returning to page must keep scroll at bottom, not middle: offset={restored_y:?} max={restored_max:?}"
        );
    }

    #[gpui::test]
    fn scrollable_stick_to_bottom_disengages_on_user_wheel_up_and_follows_on_growth(cx: &mut TestAppContext) {
        struct StickyScrollTest {
            handle: crate::entities::PlainScrollHandle,
            row_count: usize,
        }
        impl Render for StickyScrollTest {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let rows = (0..self.row_count).map(|i| {
                    div().id(("row", i)).w_full().h(px(100.)).flex_none()
                });
                div().w(px(300.)).h(px(200.)).child(
                    Scrollable::new(
                        gpui_base::v_flex().w_full().children(rows),
                        ScrollbarAxis::Vertical,
                    )
                    .id("sticky-scroll")
                    .track_scroll(Some(self.handle.clone())),
                )
            }
        }

        let plain = crate::entities::PlainScrollHandle::default();
        plain.set_stick_to_bottom(true);
        let (view, cx) = cx.add_window_view(|_, _| StickyScrollTest {
            handle: plain.clone(),
            row_count: 5,
        });
        let cx: &mut VisualTestContext = cx;
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });
        assert!((plain.handle.offset().y + plain.handle.max_offset().height).abs() <= px(1.));

        // Content grows while pinned to bottom -> stays at bottom.
        view.update(cx, |v, cx| {
            v.row_count = 10;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });
        let max_at_10 = plain.handle.max_offset().height;
        assert!(max_at_10 >= px(790.));
        assert!((plain.handle.offset().y + max_at_10).abs() <= px(1.));

        // User scrolls UP via mouse wheel -> stick_to_bottom disengages.
        let pt = gpui::point(px(150.), px(100.));
        cx.simulate_mouse_move(pt, None, Default::default());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(120.))),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });
        assert!(!plain.is_stick_to_bottom(), "scrolling up must disengage stick_to_bottom");
        let after_up = plain.handle.offset().y;
        assert!(after_up > -max_at_10 + px(50.));

        // Further growth must NOT pull user back down.
        view.update(cx, |v, cx| {
            v.row_count = 14;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });
        assert!(
            (plain.handle.offset().y - after_up).abs() <= px(1.),
            "growth after user scrolled up must preserve offset: expected {after_up:?}, got {:?}",
            plain.handle.offset()
        );

        // Re-enabling stick_to_bottom snaps straight to bottom.
        plain.set_stick_to_bottom(true);
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });
        assert!((plain.handle.offset().y + plain.handle.max_offset().height).abs() <= px(1.));
    }

    #[gpui::test]
    fn scrollable_restores_mid_scroll_offset_after_async_remount_collapse(cx: &mut TestAppContext) {
        struct MidScrollRemountTest {
            handle: crate::entities::PlainScrollHandle,
            show_chat: bool,
            async_loaded: bool,
        }
        impl Render for MidScrollRemountTest {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                if !self.show_chat {
                    return div().w(px(300.)).h(px(200.)).child("other").into_any_element();
                }
                let loaded = self.async_loaded;
                let rows = (0..16).map(|i| {
                    let height = if i % 2 == 0 || loaded { px(100.) } else { px(0.) };
                    div().id(("mid-msg", i)).w_full().h(height).flex_none()
                });
                div()
                    .w(px(300.))
                    .h(px(200.))
                    .child(
                        Scrollable::new(
                            gpui_base::v_flex().w_full().children(rows),
                            ScrollbarAxis::Vertical,
                        )
                        .id("mid-transcript")
                        .track_scroll(Some(self.handle.clone())),
                    )
                    .into_any_element()
            }
        }

        let plain = crate::entities::PlainScrollHandle::default();
        let (view, cx) = cx.add_window_view(|_, _| MidScrollRemountTest {
            handle: plain.clone(),
            show_chat: true,
            async_loaded: true,
        });
        let cx: &mut VisualTestContext = cx;
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });

        // Scroll to -900px (beyond Frame-1 collapsed max of 600px, but not at bottom 1400px).
        plain.set_offset(gpui::point(px(0.), px(-900.)));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });
        assert!((plain.handle.offset().y - px(-900.)).abs() <= px(1.));

        // Switch away and return with Frame 1 collapsed, then Frame 2 expanded.
        view.update(cx, |v, cx| { v.show_chat = false; cx.notify(); });
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });

        view.update(cx, |v, cx| { v.show_chat = true; v.async_loaded = false; cx.notify(); });
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });

        view.update(cx, |v, cx| { v.async_loaded = true; cx.notify(); });
        cx.run_until_parked();
        cx.update(|window, cx| { _ = window.draw(cx); });

        assert!(
            (plain.handle.offset().y - px(-900.)).abs() <= px(1.),
            "mid-scroll offset must be restored after async remount collapse, got {:?}",
            plain.handle.offset()
        );
    }
}
