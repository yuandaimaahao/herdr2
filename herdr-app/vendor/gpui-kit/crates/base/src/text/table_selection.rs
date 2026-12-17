//! HERDR: Cell-scoped drag selection for Markdown/HTML tables.
//!
//! Without cell awareness, `Inline` evaluates drag selections as a single linear
//! vertical band across the full view width. In a multi-column table with wrapped
//! (multi-line) cells, dragging vertically inside column N therefore sweeps in
//! lines from columns 0..N-1 (and N+1..) on the same visual rows.
//!
//! Each rendered table records its prepainted row and column bounds into a shared
//! [`TableSelectionGeometry`]. During paint, every cell maps the active window
//! selection endpoints into reading order `(row, col)` and scopes its descendant
//! `Inline` / `InlineFlow` / `InlineObject` elements via [`CellSelection`].

use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Point, Window,
};

use crate::GlobalState;

/// How an active drag selection applies to the contents of one table cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CellSelection {
    /// Cell lies completely outside the selected cell range.
    None,
    /// Cell lies strictly between the start and end cells.
    Full,
    /// Selection begins in this cell at `start` and continues past it.
    ToEnd(Point<Pixels>),
    /// Selection began before this cell and ends in this cell at `end`.
    FromStart(Point<Pixels>),
    /// Both selection endpoints fall in this cell.
    Bounded(Point<Pixels>, Point<Pixels>),
}

/// Ordered position of a window point relative to a table's reading-order grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum TablePosition {
    BeforeTable,
    Cell { row: usize, col: usize },
    AfterTable,
}

/// Prepainted row and column bounds for one rendered table in the current frame.
pub(crate) struct TableSelectionGeometry {
    rows: Vec<Option<Bounds<Pixels>>>,
    /// Per `(row, col)`: `[lead_slack, cell_div, trail_slack]` prepaint bounds.
    /// Storing each part in its own slot keeps repeated prepaints idempotent.
    cell_parts: Vec<Vec<[Option<Bounds<Pixels>>; 3]>>,
}

impl TableSelectionGeometry {
    pub(crate) fn new(row_count: usize, col_count: usize) -> Self {
        Self {
            rows: vec![None; row_count],
            cell_parts: vec![vec![[None; 3]; col_count]; row_count],
        }
    }

    fn set_row_bounds(&mut self, row: usize, bounds: Bounds<Pixels>) {
        if let Some(slot) = self.rows.get_mut(row) {
            *slot = Some(bounds);
        }
    }

    fn set_cell_part_bounds(&mut self, row: usize, col: usize, part: usize, bounds: Bounds<Pixels>) {
        if let Some(parts) = self.cell_parts.get_mut(row).and_then(|r| r.get_mut(col))
            && let Some(slot) = parts.get_mut(part)
        {
            *slot = Some(bounds);
        }
    }

    fn col_x_range(&self, row: usize, col: usize) -> Option<(Pixels, Pixels)> {
        let parts = self.cell_parts.get(row)?.get(col)?;
        let mut range: Option<(Pixels, Pixels)> = None;
        for bounds in parts.iter().flatten() {
            let left = bounds.left();
            let right = bounds.right();
            range = Some(match range {
                Some((min_left, max_right)) => (min_left.min(left), max_right.max(right)),
                None => (left, right),
            });
        }
        range
    }

    fn locate_point(&self, point: Point<Pixels>) -> Option<TablePosition> {
        let first_row = (*self.rows.first()?)?;
        let last_row = (*self.rows.last()?)?;
        if point.y < first_row.top() {
            return Some(TablePosition::BeforeTable);
        }
        if point.y >= last_row.bottom() {
            return Some(TablePosition::AfterTable);
        }

        let row = self
            .rows
            .iter()
            .position(|bounds| bounds.is_some_and(|b| point.y < b.bottom()))
            .unwrap_or_else(|| self.rows.len().saturating_sub(1));

        let col_count = self.cell_parts.get(row)?.len();
        if col_count == 0 {
            return None;
        }
        let mut col = col_count - 1;
        for c in 0..col_count {
            let (_, right) = self.col_x_range(row, c)?;
            if point.x < right {
                col = c;
                break;
            }
        }
        Some(TablePosition::Cell { row, col })
    }

    pub(crate) fn cell_selection(
        &self,
        row: usize,
        col: usize,
        anchor: Point<Pixels>,
        cursor: Point<Pixels>,
    ) -> Option<CellSelection> {
        let pos_a = self.locate_point(anchor)?;
        let pos_b = self.locate_point(cursor)?;
        let cell = TablePosition::Cell { row, col };

        let ((start_pos, start_pt), (end_pos, end_pt)) = if pos_a <= pos_b {
            ((pos_a, anchor), (pos_b, cursor))
        } else {
            ((pos_b, cursor), (pos_a, anchor))
        };

        Some(if cell < start_pos || cell > end_pos {
            CellSelection::None
        } else if start_pos == cell && end_pos == cell {
            CellSelection::Bounded(start_pt, end_pt)
        } else if start_pos == cell {
            CellSelection::ToEnd(start_pt)
        } else if end_pos == cell {
            CellSelection::FromStart(end_pt)
        } else {
            CellSelection::Full
        })
    }
}

enum ObservedPart {
    Row(usize),
    CellPart { row: usize, col: usize, part: usize },
}

/// Zero-layout-impact wrapper that records prepaint bounds for a table row or
/// column slack element.
pub(crate) struct TableBoundsObserver {
    geometry: Rc<RefCell<TableSelectionGeometry>>,
    target: ObservedPart,
    content: AnyElement,
}

impl TableBoundsObserver {
    pub(crate) fn row(
        geometry: Rc<RefCell<TableSelectionGeometry>>,
        row: usize,
        content: AnyElement,
    ) -> Self {
        Self {
            geometry,
            target: ObservedPart::Row(row),
            content,
        }
    }

    pub(crate) fn cell_part(
        geometry: Rc<RefCell<TableSelectionGeometry>>,
        row: usize,
        col: usize,
        part: usize,
        content: AnyElement,
    ) -> Self {
        Self {
            geometry,
            target: ObservedPart::CellPart { row, col, part },
            content,
        }
    }
}

impl IntoElement for TableBoundsObserver {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TableBoundsObserver {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.content.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut geometry = self.geometry.borrow_mut();
        match self.target {
            ObservedPart::Row(row) => geometry.set_row_bounds(row, bounds),
            ObservedPart::CellPart { row, col, part } => {
                geometry.set_cell_part_bounds(row, col, part, bounds);
            }
        }
        drop(geometry);
        self.content.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.content.paint(window, cx);
    }
}

/// Zero-layout-impact wrapper for a table cell's `div`: records the cell's own
/// bounds in `prepaint` and pushes the cell's scoped [`CellSelection`] onto
/// [`GlobalState`] while painting its descendants.
pub(crate) struct TableCellSelectionElement {
    geometry: Rc<RefCell<TableSelectionGeometry>>,
    row: usize,
    col: usize,
    content: AnyElement,
}

impl TableCellSelectionElement {
    pub(crate) fn new(
        geometry: Rc<RefCell<TableSelectionGeometry>>,
        row: usize,
        col: usize,
        content: AnyElement,
    ) -> Self {
        Self {
            geometry,
            row,
            col,
            content,
        }
    }
}

impl IntoElement for TableCellSelectionElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TableCellSelectionElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.content.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.geometry
            .borrow_mut()
            .set_cell_part_bounds(self.row, self.col, 1, bounds);
        self.content.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let cell_selection = GlobalState::global(cx)
            .text_view_state()
            .and_then(|view| {
                let state = view.read(cx);
                if !state.is_selectable()
                    || state.is_all_selected()
                    || state.preserve_inline_selection
                    || state.multi_click_selection().is_some()
                {
                    return None;
                }
                let (anchor, cursor) = state.selection_points(cx)?;
                self.geometry
                    .borrow()
                    .cell_selection(self.row, self.col, anchor, cursor)
            });

        if let Some(selection) = cell_selection {
            GlobalState::global(cx).push_cell_selection(selection);
            self.content.paint(window, cx);
            GlobalState::global(cx).pop_cell_selection();
        } else {
            self.content.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    fn grid_3x2() -> TableSelectionGeometry {
        let mut geom = TableSelectionGeometry::new(2, 3);
        // Row 0: y = 0..40, Row 1: y = 40..120
        // Col 0: x = 0..100, Col 1: x = 100..200, Col 2: x = 200..300
        let rows = [(0., 40.), (40., 80.)];
        for (r, (y, h)) in rows.into_iter().enumerate() {
            geom.set_row_bounds(r, Bounds::new(point(px(0.), px(y)), size(px(300.), px(h))));
            for c in 0..3 {
                geom.set_cell_part_bounds(
                    r,
                    c,
                    1,
                    Bounds::new(point(px(c as f32 * 100.), px(y)), size(px(100.), px(h))),
                );
            }
        }
        geom
    }

    #[test]
    fn single_cell_multiline_selection_in_last_column_excludes_earlier_columns() {
        let geom = grid_3x2();
        let anchor = point(px(210.), px(50.));
        let cursor = point(px(280.), px(110.));

        assert_eq!(geom.cell_selection(1, 0, anchor, cursor), Some(CellSelection::None));
        assert_eq!(geom.cell_selection(1, 1, anchor, cursor), Some(CellSelection::None));
        assert_eq!(
            geom.cell_selection(1, 2, anchor, cursor),
            Some(CellSelection::Bounded(anchor, cursor))
        );
        assert_eq!(geom.cell_selection(0, 2, anchor, cursor), Some(CellSelection::None));
    }

    #[test]
    fn cross_column_drag_orders_cells_by_reading_order_even_when_dragging_up_right() {
        let geom = grid_3x2();
        // Start in col 1 near bottom, drag to col 2 near top (y decreases, col increases).
        let anchor = point(px(150.), px(105.));
        let cursor = point(px(250.), px(55.));

        assert_eq!(geom.cell_selection(1, 0, anchor, cursor), Some(CellSelection::None));
        assert_eq!(
            geom.cell_selection(1, 1, anchor, cursor),
            Some(CellSelection::ToEnd(anchor))
        );
        assert_eq!(
            geom.cell_selection(1, 2, anchor, cursor),
            Some(CellSelection::FromStart(cursor))
        );
    }

    #[test]
    fn cross_row_and_outside_table_drags_follow_reading_order() {
        let geom = grid_3x2();
        let before = point(px(50.), px(-10.));
        let in_r1_c0 = point(px(40.), px(90.));
        let after = point(px(250.), px(150.));

        // Before table -> (1, 0): header row is Full, (1, 0) is FromStart, (1, 1..2) are None.
        assert_eq!(geom.cell_selection(0, 0, before, in_r1_c0), Some(CellSelection::Full));
        assert_eq!(geom.cell_selection(0, 2, before, in_r1_c0), Some(CellSelection::Full));
        assert_eq!(
            geom.cell_selection(1, 0, before, in_r1_c0),
            Some(CellSelection::FromStart(in_r1_c0))
        );
        assert_eq!(geom.cell_selection(1, 1, before, in_r1_c0), Some(CellSelection::None));
        assert_eq!(geom.cell_selection(1, 2, before, in_r1_c0), Some(CellSelection::None));

        // Before table -> After table: every cell is Full.
        assert_eq!(geom.cell_selection(1, 1, before, after), Some(CellSelection::Full));
    }
}
