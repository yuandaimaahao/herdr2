// Shared scrollable + filterable model dropdown panel for Pair Mode (sub-agent &
// reviewer) and Handoff (Side Chat / Fork / Handoff).
//
// Keeps click/scrollbar mouse-down inside the dropdown from bubbling to outer
// dismiss handlers, stops wheel scroll chaining, shows full tooltips for long
// model IDs (e.g. `magpie/...`), and supports live filtering + custom model IDs.

import { div, svg } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { filterCatalogModels } from "./agent_catalog.js";

function defaultWithAlpha(hex, alphaHex) {
  if (typeof hex !== "string") return null;
  if (/^#[0-9a-fA-F]{6}$/.test(hex)) return `${hex}${alphaHex}`;
  if (/^#[0-9a-fA-F]{8}$/.test(hex)) return `${hex.slice(0, 7)}${alphaHex}`;
  return null;
}

/**
 * Formats a concise model count / status badge for the Model section header.
 */
export function formatModelCountBadge({ total = 0, filtered = total, filtering = false, loading = false, tr }) {
  if (loading && total === 0) return tr("Refreshing…", "刷新模型中…");
  if (total <= 0) return "";
  const countText = filtering ? `${filtered}/${total}` : `${total}`;
  return loading ? `${countText} · ${tr("Refreshing…", "刷新中…")}` : countText;
}

/**
 * Renders the expandable model list + filter/custom input panel.
 * Element IDs follow `${idPrefix}-dropdown`, `${idPrefix}-list`,
 * `${idPrefix}-opt-default`, `${idPrefix}-opt-${idx}`,
 * `${idPrefix}-custom-input`, and `${idPrefix}-custom-ok`.
 */
export function renderModelDropdownPanel(t, opts) {
  const {
    idPrefix,
    value = "",
    models = [],
    defaultModel = "",
    accent: rawAccent,
    customInput,
    onPick,
    maxListHeight = 220,
    rowFontSize = 11.8,
    applyLabel,
    defaultLabel,
    loading = false,
    tr = (en) => en,
    withAlpha = defaultWithAlpha,
  } = opts;

  const accent = rawAccent || t.accent || "#3b82f6";
  const allModels = Array.isArray(models) ? models : [];
  const rawQuery = String(customInput?.value?.() ?? "").trim();
  const visibleModels = filterCatalogModels(allModels, rawQuery);
  const showDefaultRow = !rawQuery || String(defaultLabel || defaultModel || "default").toLowerCase().includes(rawQuery.toLowerCase());
  const rowCount = (showDefaultRow ? 1 : 0) + visibleModels.length + (visibleModels.length === 0 ? 1 : 0);
  const listH = Math.min(maxListHeight, Math.max(32, rowCount * 27 + 4));
  const defText = defaultLabel || (defaultModel
    ? `${tr("Default", "默认")} (${defaultModel})`
    : tr("Default (agent choice)", "默认（跟随 Agent 配置）"));
  const btnText = applyLabel || tr("OK", "确定");
  const activeBg = withAlpha(accent, "1f") ?? t.selected ?? t.hover;

  return v_flex()
    .id(`${idPrefix}-dropdown`)
    .w_full()
    .min_w(0)
    .p(6)
    .gap(5)
    .rounded(8)
    .bg(t.background ?? t.popover)
    .border_1()
    .border_color(t.border)
    .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
    .on_scroll_wheel((_e, cx) => cx.stop_propagation())
    .child(
      div()
        .id(`${idPrefix}-list`)
        .w_full()
        .h(listH)
        .overflow_y_scrollbar()
        .child(
          v_flex()
            .w_full()
            .min_w(0)
            .gap(2)
            .when(showDefaultRow, (listEl) =>
              listEl.child(
                h_flex()
                  .id(`${idPrefix}-opt-default`)
                  .w_full()
                  .h(25)
                  .flex_none()
                  .px(8)
                  .gap(6)
                  .items_center()
                  .justify_between()
                  .rounded(5)
                  .bg(!value ? activeBg : "#00000000")
                  .text_size(rowFontSize)
                  .text_color(!value ? t.foreground : t.muted)
                  .cursor_pointer()
                  .hover((s) => s.bg(t.hover).text_color(t.foreground))
                  .tooltip(defText)
                  .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                  .on_click((_e, cx) => {
                    cx.stop_propagation();
                    onPick("");
                    cx.notify();
                  })
                  .child(div().flex_1().min_w(0).truncate().child(defText))
                  .when(!value, (ck) => ck.child(svg("mods/workspace-chrome/check.svg").size(11).flex_none().text_color(accent))),
              ),
            )
            .children(
              visibleModels.map((m, idx) => {
                const picked = value === m;
                return h_flex()
                  .id(`${idPrefix}-opt-${idx}`)
                  .w_full()
                  .h(25)
                  .flex_none()
                  .px(8)
                  .gap(6)
                  .items_center()
                  .justify_between()
                  .rounded(5)
                  .bg(picked ? activeBg : "#00000000")
                  .text_size(rowFontSize)
                  .text_color(picked ? t.foreground : t.muted)
                  .cursor_pointer()
                  .hover((s) => s.bg(t.hover).text_color(t.foreground))
                  .tooltip(m)
                  .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                  .on_click((_e, cx) => {
                    cx.stop_propagation();
                    onPick(m);
                    cx.notify();
                  })
                  .child(div().flex_1().min_w(0).truncate().child(m))
                  .when(picked, (ck) => ck.child(svg("mods/workspace-chrome/check.svg").size(11).flex_none().text_color(accent)));
              }),
            )
            .when(visibleModels.length === 0, (emptyEl) =>
              emptyEl.child(
                div()
                  .id(`${idPrefix}-empty`)
                  .w_full()
                  .px(8)
                  .py(5)
                  .flex_none()
                  .text_size(11)
                  .text_color(t.dim)
                  .child(
                    rawQuery
                      ? tr(`No match for "${rawQuery}" — press Enter or ${btnText} to apply custom ID`, `未匹配到 "${rawQuery}" — 按 Enter 或点击「${btnText}」应用自定义 ID`)
                      : loading
                        ? tr("Refreshing available models…", "正在刷新可用模型列表…")
                        : tr("No discovered models — type a custom model ID below", "暂未发现模型列表，可在下方输入自定义模型 ID"),
                  ),
              ),
            ),
        ),
    )
    .child(
      h_flex()
        .w_full()
        .min_w(0)
        .pt(5)
        .gap(6)
        .items_center()
        .border_t(1)
        .border_color(t.border)
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .child(
          Input.new(customInput)
            .id(`${idPrefix}-custom-input`)
            .flex_1()
            .min_w(0)
            .h(24)
            .px(7)
            .rounded(5)
            .border_1()
            .border_color(t.input ?? t.border)
            .bg(t.raised)
            .text_size(11.3)
            .text_color(t.foreground),
        )
        .child(
          div()
            .id(`${idPrefix}-custom-ok`)
            .h(24)
            .px(9)
            .flex_none()
            .flex()
            .items_center()
            .rounded(5)
            .bg(t.raised)
            .border_1()
            .border_color(t.border)
            .text_size(10.8)
            .text_color(t.foreground)
            .cursor_pointer()
            .hover((s) => s.bg(t.hover))
            .on_click((_e, cx) => {
              cx.stop_propagation();
              const val = String(customInput?.value?.() ?? "").trim();
              if (val) {
                onPick(val);
                cx.notify();
              }
            })
            .child(btnText),
        ),
    );
}
