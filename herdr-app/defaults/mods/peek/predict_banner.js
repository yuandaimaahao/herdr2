// ACP composer prompt-prediction banner: displays all predicted prompt candidates
// (up to 3) simultaneously as full-width cards so users can read and click/pick
// any candidate directly without cycling back and forth.

import { div, svg } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";

const SKY = "#0ea5e9";

function kindColor(kind) {
  switch (kind) {
    case "verify":
      return "#10b981";
    case "fix":
      return "#f59e0b";
    case "commit":
      return "#a855f7";
    default:
      return SKY;
  }
}

export function renderAcpPredictBanner(view, { t, tr, withAlpha, withShortcut, ICONS, stopMouse }) {
  return v_flex()
    .id("acp-predict-banner")
    .w_full()
    .px(12)
    .py(8)
    .gap(6)
    .bg(withAlpha(SKY, "10") ?? t.raised)
    .border_b(1)
    .border_color(withAlpha(SKY, "36") ?? t.border)
    .on_mouse_down("left", stopMouse)
    .child(
      h_flex()
        .w_full()
        .gap(6)
        .items_center()
        .justify_between()
        .child(
          h_flex()
            .gap(6)
            .items_center()
            .min_w(0)
            .flex_1()
            .child(
              view.predictingPrompt
                ? svg(ICONS.spinner).size(12).flex_none().spin(900).text_color(SKY)
                : svg(ICONS.zap).size(12).flex_none().text_color(SKY),
            )
            .when(view.predictingPrompt, (row) =>
              row.child(
                div()
                  .text_size(11.5)
                  .text_color(t.foreground)
                  .child(tr("Predicting next prompts from context…", "正在结合上下文预测提示词…")),
              ),
            )
            .when(!view.predictingPrompt && view.predictItems.length > 0, (row) =>
              row
                .child(
                  div()
                    .text_size(11.5)
                    .font_semibold()
                    .text_color(t.foreground)
                    .child(tr("Prompt Predictions", "提示词预测")),
                )
                .child(
                  div()
                    .flex_none()
                    .px(5)
                    .py(1)
                    .rounded(4)
                    .bg(withAlpha(SKY, "20") ?? t.raised)
                    .text_size(10)
                    .font_medium()
                    .text_color(SKY)
                    .child(
                      view.predictMode === "complete"
                        ? tr("Complete", "上下文补全")
                        : tr("Next prompt", "下一步预测"),
                    ),
                ),
            ),
        )
        .child(
          h_flex()
            .gap(6)
            .items_center()
            .flex_none()
            .when(!view.predictingPrompt && view.predictItems.length > 0, (r) =>
              r
                .child(
                  div()
                    .text_size(10)
                    .text_color(t.dim)
                    .child(
                      view.predictItems.length > 1
                        ? tr(
                            "Click or Alt+1-3 pick · Tab accept · Shift+Tab/↑↓ switch · Esc",
                            "点击或 Alt+1-3 直选 · Tab 采纳 · Shift+Tab/↑↓ 切换 · Esc",
                          )
                        : tr("Click or Tab accept · Esc", "点击或 Tab 采纳 · Esc"),
                    ),
                )
                .child(
                  div()
                    .id("acp-predict-refresh")
                    .px(6)
                    .py(2)
                    .rounded(5)
                    .border_1()
                    .border_color(t.border)
                    .bg(t.background)
                    .text_size(10.5)
                    .text_color(t.muted)
                    .cursor_pointer()
                    .hover((s) => s.bg(t.hover).text_color(t.foreground))
                    .tooltip(withShortcut(tr("Generate fresh predictions", "换一批预测"), "prompt.predict"))
                    .on_mouse_down("left", stopMouse)
                    .on_click((_e, cx) => view.startPredictPrompt(cx, { bypassCache: true }))
                    .child(tr("↻ Fresh", "↻ 换一批")),
                ),
            )
            .child(
              div()
                .id("acp-predict-dismiss")
                .px(5)
                .py(1)
                .rounded(4)
                .text_size(11)
                .text_color(t.dim)
                .cursor_pointer()
                .hover((s) => s.bg(t.hover).text_color(t.foreground))
                .tooltip(tr("Dismiss prediction (Esc)", "关闭预测 (Esc)"))
                .on_mouse_down("left", stopMouse)
                .on_click((_e, cx) => view.clearPrediction(cx))
                .child("×"),
            ),
        ),
    )
    .when(!view.predictingPrompt && view.predictItems.length > 0, (box) =>
      box.child(
        v_flex()
          .w_full()
          .gap(4)
          .children(
            view.predictItems.map((item, idx) => {
              const selected = idx === view.predictIdx;
              const badgeTone = kindColor(item.kind);
              const label = item.label || tr("Suggestion", "建议");
              return h_flex()
                .id(`acp-predict-opt-${idx}`)
                .w_full()
                .px(9)
                .py(6)
                .gap(8)
                .items_start()
                .rounded(7)
                .border_1()
                .border_color(selected ? withAlpha(SKY, "88") ?? SKY : t.border)
                .bg(selected ? withAlpha(SKY, "1c") ?? t.hover : t.background)
                .cursor_pointer()
                .hover((s) => s.bg(withAlpha(SKY, "22") ?? t.hover).border_color(withAlpha(SKY, "66") ?? SKY))
                .on_mouse_down("left", stopMouse)
                .on_hover((hovered, _e, cx) => {
                  if (hovered) view.selectPredictionPreview(idx, cx);
                })
                .on_click((_e, cx) => {
                  view.acceptPrediction(idx, cx);
                })
                .child(
                  h_flex()
                    .flex_none()
                    .items_center()
                    .gap(5)
                    .pt(1)
                    .child(
                      div()
                        .px(5)
                        .py(0.5)
                        .rounded(4)
                        .bg(selected ? SKY : t.surface ?? t.raised)
                        .border_1()
                        .border_color(selected ? SKY : t.border)
                        .text_size(10)
                        .font_semibold()
                        .text_color(selected ? "#ffffff" : t.muted)
                        .child(`${idx + 1}`),
                    )
                    .child(
                      div()
                        .px(5)
                        .py(0.5)
                        .rounded(4)
                        .bg(withAlpha(badgeTone, "1e") ?? t.raised)
                        .text_size(10)
                        .font_medium()
                        .text_color(badgeTone)
                        .child(label),
                    ),
                )
                .child(
                  div()
                    .flex_1()
                    .min_w(0)
                    .text_size(12)
                    .text_color(t.foreground)
                    .child(item.text),
                )
                .when(selected, (r) =>
                  r.child(
                    div()
                      .flex_none()
                      .pt(1)
                      .text_size(10)
                      .text_color(SKY)
                      .child("Tab"),
                  ),
                );
            }),
          ),
      ),
    );
}
