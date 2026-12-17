use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, Modifiers, MouseButton,
    ParentElement as _, Pixels, Point, Render, Styled as _, TestAppContext, VisualTestContext,
    Window, div, point, px,
};
use gpui_base::{SelectionFormat, TextSelection, TextSelectionLayer, TextView, TextViewState};

struct TableSelectionHarness {
    text_view: Entity<TextViewState>,
    format: SelectionFormat,
    width: Pixels,
}

impl Render for TableSelectionHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "table-sel-root".into())
            .w(self.width)
            .p(px(12.))
            .child(TextSelectionLayer)
            .child(
                TextView::new(&self.text_view)
                    .selectable(true)
                    .selection_format(self.format),
            )
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.run_until_parked();
}

fn drag_select(
    cx: &mut VisualTestContext,
    start: Point<Pixels>,
    end: Point<Pixels>,
) -> String {
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    // Move through intermediate points like a real pointer drag so `did_hit_text`
    // observes glyphs crossed between `start` and `end`.
    for step in 1..=4 {
        let t = step as f32 / 4.0;
        let pt = point(
            start.x + (end.x - start.x) * t,
            start.y + (end.y - start.y) * t,
        );
        cx.simulate_mouse_move(pt, Some(MouseButton::Left), Modifiers::default());
    }
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    draw(cx);
    cx.update(|window, cx| TextSelection::selected_text(window, cx))
}

/// Regression: 3-column Markdown table with multi-line wrapped cells.
/// Dragging across multiple lines inside the 3rd (last) column — forward or
/// reversed — must select ONLY text from the 3rd column and never pull in text
/// from columns 1 or 2.
#[gpui::test]
fn markdown_table_last_column_multiline_selection_excludes_previous_columns(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_base::init);
    let md = concat!(
        "| Col1 | Col2 | Col3 |\n",
        "| --- | --- | --- |\n",
        "| FIRSTCOL alpha beta gamma delta epsilon | SECONDCOL zeta eta theta iota kappa | THIRDCOL lambda mu nu xi omicron pi rho sigma tau |\n",
    );
    let (view, cx) = cx.add_window_view(|_, cx| TableSelectionHarness {
        text_view: cx.new(|cx| TextViewState::markdown(md, cx)),
        format: SelectionFormat::Plain,
        width: px(480.),
    });
    draw(cx);

    let bounds = view.read_with(cx, |v, cx| v.text_view.read(cx).bounds());
    let col3_left = bounds.left() + bounds.size.width * 0.72;
    let col3_right = bounds.right() - px(16.);
    let row1_top = bounds.top() + px(48.);
    let row1_bottom = bounds.bottom() - px(12.);

    // Forward (top-to-bottom) drag inside column 3.
    let forward = drag_select(cx, point(col3_left, row1_top), point(col3_right, row1_bottom));
    assert!(
        forward.contains("lambda") && forward.contains("sigma"),
        "expected multi-line selection in column 3; got: {forward:?}"
    );
    assert!(
        !forward.contains("FIRSTCOL")
            && !forward.contains("alpha")
            && !forward.contains("gamma")
            && !forward.contains("epsilon"),
        "selecting column 3 must NOT select column 1 text; got: {forward:?}"
    );
    assert!(
        !forward.contains("SECONDCOL")
            && !forward.contains("zeta")
            && !forward.contains("theta")
            && !forward.contains("kappa"),
        "selecting column 3 must NOT select column 2 text; got: {forward:?}"
    );
    assert!(
        !forward.contains("Col1") && !forward.contains("Col2") && !forward.contains("Col3"),
        "selecting body row must NOT select header row; got: {forward:?}"
    );
    assert!(
        !forward.starts_with(' '),
        "unselected columns must not emit leading spaces; got: {forward:?}"
    );

    // Reversed (bottom-to-top) drag inside column 3.
    let reversed = drag_select(cx, point(col3_right, row1_bottom), point(col3_left, row1_top));
    assert!(
        reversed.contains("lambda") && reversed.contains("sigma"),
        "expected reversed multi-line selection in column 3; got: {reversed:?}"
    );
    assert!(
        !reversed.contains("alpha") && !reversed.contains("epsilon") && !reversed.contains("zeta") && !reversed.contains("kappa"),
        "reversed selection in column 3 must NOT leak into columns 1 or 2; got: {reversed:?}"
    );
}

/// Dragging across multiple lines inside column 1 or column 2 must stay inside
/// that column without leaking into sibling columns.
#[gpui::test]
fn markdown_table_middle_and_first_column_multiline_selection_stays_within_column(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_base::init);
    let md = concat!(
        "| Col1 | Col2 | Col3 |\n",
        "| --- | --- | --- |\n",
        "| FIRSTCOL alpha beta gamma delta epsilon | SECONDCOL zeta eta theta iota kappa | THIRDCOL lambda mu nu xi omicron pi rho sigma tau |\n",
    );
    let (view, cx) = cx.add_window_view(|_, cx| TableSelectionHarness {
        text_view: cx.new(|cx| TextViewState::markdown(md, cx)),
        format: SelectionFormat::Plain,
        width: px(480.),
    });
    draw(cx);

    let bounds = view.read_with(cx, |v, cx| v.text_view.read(cx).bounds());
    let row1_top = bounds.top() + px(48.);
    let row1_bottom = bounds.bottom() - px(12.);

    // Column 1 only.
    let col1 = drag_select(
        cx,
        point(bounds.left() + px(16.), row1_top),
        point(bounds.left() + bounds.size.width * 0.24, row1_bottom),
    );
    assert!(
        col1.contains("alpha") && col1.contains("delta"),
        "expected multi-line selection in column 1; got: {col1:?}"
    );
    assert!(
        !col1.contains("SECONDCOL")
            && !col1.contains("zeta")
            && !col1.contains("THIRDCOL")
            && !col1.contains("lambda"),
        "selecting column 1 must NOT select columns 2 or 3; got: {col1:?}"
    );

    // Column 2 only.
    let col2 = drag_select(
        cx,
        point(bounds.left() + bounds.size.width * 0.40, row1_top),
        point(bounds.left() + bounds.size.width * 0.62, row1_bottom),
    );
    assert!(
        col2.contains("zeta") && col2.contains("iota"),
        "expected multi-line selection in column 2; got: {col2:?}"
    );
    assert!(
        !col2.contains("FIRSTCOL")
            && !col2.contains("alpha")
            && !col2.contains("epsilon")
            && !col2.contains("THIRDCOL")
            && !col2.contains("lambda")
            && !col2.contains("sigma"),
        "selecting column 2 must NOT select columns 1 or 3; got: {col2:?}"
    );
}

/// Cells containing inline code render through `InlineFlow` rather than a plain
/// single `Inline`. Selecting multiple lines in column 3 must still exclude
/// columns 1 and 2.
#[gpui::test]
fn markdown_table_inline_code_cell_multiline_selection_excludes_previous_columns(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_base::init);
    let md = concat!(
        "| Param | Type | Description |\n",
        "| --- | --- | --- |\n",
        "| `first_key` alpha beta gamma delta | `second_type` zeta eta theta iota | `third_code` lambda mu nu xi omicron pi rho sigma |\n",
    );
    let (view, cx) = cx.add_window_view(|_, cx| TableSelectionHarness {
        text_view: cx.new(|cx| TextViewState::markdown(md, cx)),
        format: SelectionFormat::Plain,
        width: px(500.),
    });
    draw(cx);

    let bounds = view.read_with(cx, |v, cx| v.text_view.read(cx).bounds());
    let col3_left = bounds.left() + bounds.size.width * 0.72;
    let col3_right = bounds.right() - px(16.);
    let row1_top = bounds.top() + px(48.);
    let row1_bottom = bounds.bottom() - px(12.);

    let selected = drag_select(cx, point(col3_left, row1_top), point(col3_right, row1_bottom));
    assert!(
        selected.contains("lambda") && selected.contains("rho"),
        "expected multi-line selection inside InlineFlow column 3; got: {selected:?}"
    );
    assert!(
        !selected.contains("first_key")
            && !selected.contains("alpha")
            && !selected.contains("delta")
            && !selected.contains("second_type")
            && !selected.contains("zeta")
            && !selected.contains("iota"),
        "InlineFlow selection in column 3 must NOT select columns 1 or 2; got: {selected:?}"
    );
}

/// Cross-column and cross-row selections follow document reading order:
/// - Col 2 -> Col 3 (even dragging slightly upward) selects Col 2..Col 3, never Col 1.
/// - Row 1 Col 3 -> Row 2 Col 3 selects Row 1 Col 3 + Row 2 Col 1..Col 3, never Row 1 Col 1..2.
#[gpui::test]
fn markdown_table_cross_column_and_cross_row_selection_follows_reading_order(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_base::init);
    let md = concat!(
        "| Col1 | Col2 | Col3 |\n",
        "| --- | --- | --- |\n",
        "| R1C1 alpha beta gamma delta | R1C2 zeta eta theta iota | R1C3 lambda mu nu xi omicron |\n",
        "| R2C1 one two three four | R2C2 five six seven eight | R2C3 nine ten eleven twelve |\n",
    );
    let (view, cx) = cx.add_window_view(|_, cx| TableSelectionHarness {
        text_view: cx.new(|cx| TextViewState::markdown(md, cx)),
        format: SelectionFormat::Plain,
        width: px(480.),
    });
    draw(cx);

    let bounds = view.read_with(cx, |v, cx| v.text_view.read(cx).bounds());
    let body_top = bounds.top() + px(44.);
    let body_h = bounds.bottom() - body_top;
    let row1_upper = body_top + body_h * 0.12;
    let row1_lower = body_top + body_h * 0.38;
    let row2_lower = body_top + body_h * 0.85;

    // Row 1 Col 2 (lower line) -> Row 1 Col 3 (upper line): upward-right drag across columns.
    let cross_col = drag_select(
        cx,
        point(bounds.left() + bounds.size.width * 0.40, row1_lower),
        point(bounds.right() - px(16.), row1_upper),
    );
    assert!(
        !cross_col.contains("R1C1") && !cross_col.contains("alpha") && !cross_col.contains("delta"),
        "dragging from col 2 to col 3 must NOT select col 1; got: {cross_col:?}"
    );
    assert!(
        cross_col.contains("R1C3"),
        "dragging from col 2 to col 3 must include col 3; got: {cross_col:?}"
    );

    // Row 1 Col 3 -> Row 2 Col 3: must NOT select Row 1 Col 1 or Row 1 Col 2,
    // and MUST include Row 1 Col 3 plus Row 2 Col 1..Col 3 in reading order.
    let cross_row = drag_select(
        cx,
        point(bounds.left() + bounds.size.width * 0.72, row1_upper),
        point(bounds.right() - px(16.), row2_lower),
    );
    assert!(
        !cross_row.contains("R1C1")
            && !cross_row.contains("alpha")
            && !cross_row.contains("R1C2")
            && !cross_row.contains("zeta"),
        "dragging from Row 1 Col 3 to Row 2 Col 3 must NOT select Row 1 Col 1 or Col 2; got: {cross_row:?}"
    );
    assert!(
        cross_row.contains("lambda")
            && cross_row.contains("R2C1")
            && cross_row.contains("R2C2")
            && cross_row.contains("R2C3"),
        "dragging from Row 1 Col 3 to Row 2 Col 3 must include Row 1 Col 3 and Row 2 cells; got: {cross_row:?}"
    );
}

/// Selection crossing between surrounding paragraphs and a multi-line table
/// respects cell order:
/// - Above paragraph -> Row 1 Col 1 does NOT select Row 1 Col 2 or Col 3.
/// - Row 1 Col 3 -> Below paragraph does NOT select Row 1 Col 1 or Col 2.
#[gpui::test]
fn markdown_table_selection_crossing_surrounding_paragraphs_respects_columns(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_base::init);
    let md = concat!(
        "BEFORE_PARA intro line\n\n",
        "| Col1 | Col2 | Col3 |\n",
        "| --- | --- | --- |\n",
        "| R1C1 alpha beta gamma delta | R1C2 zeta eta theta iota | R1C3 lambda mu nu xi omicron |\n\n",
        "AFTER_PARA outro line\n",
    );
    let (view, cx) = cx.add_window_view(|_, cx| TableSelectionHarness {
        text_view: cx.new(|cx| TextViewState::markdown(md, cx)),
        format: SelectionFormat::Plain,
        width: px(480.),
    });
    draw(cx);

    let bounds = view.read_with(cx, |v, cx| v.text_view.read(cx).bounds());
    let before_pt = point(bounds.left() + px(2.), bounds.top() + px(10.));
    let row1_mid_y = bounds.top() + bounds.size.height * 0.56;
    let after_pt = point(bounds.right() - px(16.), bounds.bottom() - px(10.));

    // Above paragraph -> Row 1 Col 1.
    let from_above = drag_select(
        cx,
        before_pt,
        point(bounds.left() + bounds.size.width * 0.20, row1_mid_y),
    );
    assert!(
        from_above.contains("BEFORE_PARA") && from_above.contains("R1C1"),
        "expected before paragraph and Row 1 Col 1; got: {from_above:?}"
    );
    assert!(
        !from_above.contains("R1C2")
            && !from_above.contains("zeta")
            && !from_above.contains("R1C3")
            && !from_above.contains("lambda"),
        "dragging from above into Row 1 Col 1 must NOT select Col 2 or Col 3; got: {from_above:?}"
    );

    // Row 1 Col 3 -> Below paragraph.
    let to_below = drag_select(
        cx,
        point(bounds.left() + bounds.size.width * 0.72, row1_mid_y),
        after_pt,
    );
    assert!(
        to_below.contains("AFTER_PARA") && (to_below.contains("lambda") || to_below.contains("omicron")),
        "expected Row 1 Col 3 and after paragraph; got: {to_below:?}"
    );
    assert!(
        !to_below.contains("R1C1")
            && !to_below.contains("alpha")
            && !to_below.contains("R1C2")
            && !to_below.contains("zeta"),
        "dragging from Row 1 Col 3 to below must NOT select Col 1 or Col 2; got: {to_below:?}"
    );
}

/// Right-aligned / center-aligned columns with slack whitespace still belong to
/// their respective columns when dragging, and `SelectionFormat::Source` leaves
/// unselected columns empty.
#[gpui::test]
fn markdown_table_aligned_columns_and_source_format_stay_cell_scoped(cx: &mut TestAppContext) {
    cx.update(gpui_base::init);
    let md = concat!(
        "| Left | Center | Right |\n",
        "| :--- | :---: | ---: |\n",
        "| FIRST alpha beta gamma | SECOND zeta eta theta | **THIRD** lambda mu nu xi omicron pi |\n",
    );
    let (view, cx) = cx.add_window_view(|_, cx| TableSelectionHarness {
        text_view: cx.new(|cx| TextViewState::markdown(md, cx)),
        format: SelectionFormat::Source,
        width: px(520.),
    });
    draw(cx);

    let bounds = view.read_with(cx, |v, cx| v.text_view.read(cx).bounds());
    let col3_left = bounds.left() + bounds.size.width * 0.68;
    let col3_right = bounds.right() - px(16.);
    let row1_top = bounds.top() + px(48.);
    let row1_bottom = bounds.bottom() - px(12.);

    let selected = drag_select(cx, point(col3_left, row1_top), point(col3_right, row1_bottom));
    assert!(
        selected.contains("lambda"),
        "expected source selection in column 3; got: {selected:?}"
    );
    assert!(
        !selected.contains("FIRST")
            && !selected.contains("alpha")
            && !selected.contains("SECOND")
            && !selected.contains("zeta"),
        "Source selection in column 3 must NOT contain columns 1 or 2; got: {selected:?}"
    );
}

/// Scrollable (virtualized `gpui::list`) TextView — as used in Markdown file
/// preview — must also keep multi-line last-column table selection scoped to
/// column 3.
#[gpui::test]
fn markdown_table_scrollable_text_view_last_column_selection(cx: &mut TestAppContext) {
    struct ScrollableTableHarness {
        text_view: Entity<TextViewState>,
    }

    impl Render for ScrollableTableHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(500.))
                .h(px(320.))
                .p(px(12.))
                .child(TextSelectionLayer)
                .child(
                    TextView::new(&self.text_view)
                        .selectable(true)
                        .scrollable(true),
                )
        }
    }

    cx.update(gpui_base::init);
    let md = concat!(
        "| Col1 | Col2 | Col3 |\n",
        "| --- | --- | --- |\n",
        "| FIRSTCOL alpha beta gamma delta epsilon | SECONDCOL zeta eta theta iota kappa | THIRDCOL lambda mu nu xi omicron pi rho sigma tau |\n",
    );
    let (view, cx) = cx.add_window_view(|_, cx| ScrollableTableHarness {
        text_view: cx.new(|cx| TextViewState::markdown(md, cx)),
    });
    draw(cx);

    let bounds = view.read_with(cx, |v, cx| v.text_view.read(cx).bounds());
    let col3_left = bounds.left() + bounds.size.width * 0.72;
    let col3_right = bounds.right() - px(16.);
    let row1_top = bounds.top() + px(48.);
    let row1_bottom = bounds.top() + px(130.);

    let selected = drag_select(cx, point(col3_left, row1_top), point(col3_right, row1_bottom));
    assert!(
        selected.contains("lambda") && selected.contains("sigma"),
        "expected multi-line selection in scrollable table column 3; got: {selected:?}"
    );
    assert!(
        !selected.contains("FIRSTCOL")
            && !selected.contains("alpha")
            && !selected.contains("SECONDCOL")
            && !selected.contains("zeta"),
        "scrollable table column 3 selection must NOT include columns 1 or 2; got: {selected:?}"
    );
}
