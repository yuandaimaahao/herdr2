import { div, svg } from "gpui-kit";
import { v_flex, h_flex, Input, Popup } from "gpui-base";

export const sectionWidgetsMethods = {
  sectionPicker(t, id, label, items, onSelect, opts = 156, cx) {
    const o = typeof opts === "number" ? { width: opts } : (opts ?? {});
    const width = o.width ?? 156;
    const popupWidth = o.popupWidth ?? Math.max(width + 110, 320);
    const anchor = o.anchor ?? "bottom_left";
    const flex1 = Boolean(o.flex1);
    const allowCustom = Boolean(o.allowCustom);
    const key = `pick:${id}`;
    const open = this.picking === key;
    const trigger = h_flex()
      .id(`st-drp-${id}`)
      .when(flex1, (el) => el.flex_1().min_w(0))
      .when(!flex1, (el) => el.w_full().min_w(0))
      .h(28)
      .px(9)
      .rounded(7)
      .border_1()
      .border_color(open ? t.accent : (o.borderColor ?? t.border))
      .bg(t.raised)
      .cursor_pointer()
      .items_center()
      .justify_between()
      .gap(6)
      .when(Boolean(o.tooltip), (el) => el.tooltip(o.tooltip))
      .hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => {
        this.picking = open ? null : key;
        if (this.picking && allowCustom) {
          this.pickerFilter = "";
          this.pickerInput.set_value("");
          this.pickerSubmit = onSelect;
          this.pickerInput.focus();
        } else {
          this.pickerSubmit = null;
          this.handle.focus();
        }
        cx.notify();
      })
      .child(
        h_flex()
          .flex_1()
          .min_w(0)
          .gap(6)
          .items_center()
          .when(Boolean(o.icon), (el) => el.child(this.agentIconEl(t, o.icon, 13)))
          .when(o.dot !== undefined || o.dotColor !== undefined, (el) =>
            el.child(div().w(5).h(5).rounded(3).flex_none().bg(o.dotColor ?? (o.dot ? t.ansi2 : t.dim))),
          )
          .child(div().flex_1().min_w(0).truncate().text_size(12.5).text_color(t.foreground).child(label)),
      )
      .child(div().flex_none().text_size(10).text_color(t.dim).child("▾"));

    const rawQ = allowCustom ? (this.pickerFilter ?? "") : "";
    const qTrim = rawQ.trim();
    const qLower = qTrim.toLowerCase();
    const filtered = qLower
      ? items.filter((it) => String(it.label ?? "").toLowerCase().includes(qLower) || String(it.value ?? "").toLowerCase().includes(qLower))
      : items;
    const hasExact = qTrim && items.some((it) => String(it.value ?? "") === qTrim);
    const listItems = qTrim && !hasExact
      ? [{ value: qTrim, label: this.tr(`Use "${qTrim}"`, `使用「${qTrim}」`), meta: this.tr("custom", "自定义"), active: false }, ...filtered]
      : filtered;
    const rowH = 30;
    const listH = listItems.length === 0 ? 44 : Math.min(listItems.length * rowH + 8, 280);

    return Popup.new(`st-drpp-${id}`, trigger)
      .anchor(anchor)
      .flex()
      .when(flex1, (el) => el.flex_1().min_w(width))
      .when(!flex1, (el) => el.w(width).min_w(width).max_w(width).flex_none())
      .when(open, (el) =>
        el.content(
          v_flex()
            .w(popupWidth)
            .rounded(8)
            .border_1()
            .border_color(t.border)
            .bg(t.background)
            .on_mouse_down_out((_e, cx) => {
              this.picking = null;
              this.pickerSubmit = null;
              this.handle.focus();
              cx.notify();
            })
            .on_scroll_wheel((_e, cx) => cx.stop_propagation())
            .when(allowCustom, (box) =>
              box.child(
                div()
                  .px(10)
                  .py(7)
                  .border_b(1)
                  .border_color(t.border)
                  .text_size(12.5)
                  .child(Input.new(this.pickerInput).h(24).text_color(t.foreground)),
              ),
            )
            .child(
              div()
                .id(`st-drpm-${id}`)
                .h(listH)
                .p(4)
                .overflow_y_scrollbar()
                .when(listItems.length === 0, (list) =>
                  list.child(div().px(10).py(8).text_size(12).text_color(t.dim).child(this.tr("No matching options", "没有匹配项"))),
                )
                .children(
                  listItems.map((it, idx) =>
                    h_flex()
                      .id(`st-drpi-${id}-${idx}`)
                      .w_full()
                      .h(rowH)
                      .flex_none()
                      .px(9)
                      .gap(7)
                      .rounded(6)
                      .items_center()
                      .cursor_pointer()
                      .bg(it.active ? t.raised : "#00000000")
                      .hover((s) => s.bg(t.hover))
                      .on_click((_e, cx) => {
                        this.picking = null;
                        this.pickerSubmit = null;
                        this.handle.focus();
                        onSelect(it.value, cx);
                      })
                      .when(Boolean(it.tooltip), (row) => row.tooltip(it.tooltip))
                      .when(Boolean(it.icon), (row) => row.child(this.agentIconEl(t, it.icon, 13)))
                      .when(it.dot !== undefined || it.dotColor !== undefined, (row) =>
                        row.child(div().w(6).h(6).rounded(3).flex_none().bg(it.dotColor ?? (it.dot ? t.ansi2 : t.dim))),
                      )
                      .child(div().flex_1().min_w(0).truncate().text_size(12.5).text_color(it.active ? t.foreground : t.muted).child(it.label))
                      .when(Boolean(it.meta), (row) => row.child(div().flex_none().text_size(11).text_color(it.metaColor ?? t.dim).child(it.meta))),
                  ),
                ),
            ),
        ),
      );
  },

  cardRow(t, title, desc, control, first = false) {
    return h_flex()
      .w_full()
      .px(14)
      .py(11)
      .gap(16)
      .items_center()
      .justify_between()
      .when(!first, (el) => el.border_t(1).border_color(t.border))
      .child(
        v_flex()
          .flex_1()
          .min_w(0)
          .gap(2)
          .child(div().text_size(13).text_color(t.foreground).child(title))
          .when(Boolean(desc), (el) =>
            el.child(div().text_size(11.5).line_height("16px").text_color(t.dim).child(desc)),
          ),
      )
      .child(div().flex_none().child(control));
  },
};