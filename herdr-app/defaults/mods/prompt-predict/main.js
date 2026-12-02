// Focused bottom popup for CLI prompt prediction (next-turn & inline completion).
// Driven by shared("predict.state") from AppWindow; keyboard navigation (Up/Down/Tab/Enter/1-3/R/Esc)
// is captured at the window level so zero keystrokes leak into the underlying PTY / Claude Code / Codex.

import { View, div, svg } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { shared, run, theme, settings } from "herdr";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

const CARD_W = 520;
const TRACK_W = CARD_W - 28;
const CYCLE_MS = 2200;
const SKY = "#0ea5e9";
const SKY_TRACK = "#0ea5e924";

function withAlpha(hex, aa) {
  if (typeof hex !== "string" || !hex.startsWith("#")) return null;
  if (hex.length === 7) return `${hex}${aa}`;
  if (hex.length === 9) return `${hex.slice(0, 7)}${aa}`;
  return null;
}

function kindBadgeColor(kind) {
  switch (kind) {
    case "verify":
      return "#10b981";
    case "fix":
      return "#f59e0b";
    case "commit":
      return "#a855f7";
    case "complete":
      return "#0ea5e9";
    default:
      return "#38bdf8";
  }
}

export default class PromptPredict extends View {
  init(_props, cx) {
    this.mountedAt = Date.now();
    this.lastId = null;
    cx?.timer?.every?.(32, (tcx) => {
      const s = shared("predict.state");
      if (s && s.stage === "predicting") tcx?.notify?.();
    });
  }

  render() {
    const state = shared("predict.state");
    if (!state || typeof state !== "object") return div();

    const now = Date.now();
    if (this.lastId !== state.id) {
      this.lastId = state.id;
      this.mountedAt = typeof state.startedAtMs === "number" ? state.startedAtMs : now;
    }

    const t = theme();
    const predicting = state.stage === "predicting";
    const mode = String(state.mode ?? "next_turn");
    const targetTitle = String(state.title ?? state.addr ?? "");
    const suggestions = Array.isArray(state.suggestions) ? state.suggestions : [];
    const selectedIdx = Math.max(0, Math.min(Number(state.selected) || 0, Math.max(0, suggestions.length - 1)));
    const elapsedMs = Math.max(0, now - this.mountedAt);
    const elapsedStr = `${(elapsedMs / 1000).toFixed(1)}s`;

    const modeBadge =
      mode === "complete"
        ? tr("Complete draft", "上下文补全")
        : tr("Next prompt", "下一步预测");

    if (predicting) {
      const phase = (elapsedMs % CYCLE_MS) / CYCLE_MS;
      const u = phase < 0.5 ? phase * 2 : (1 - phase) * 2;
      const eased = 0.5 - 0.5 * Math.cos(Math.PI * u);
      const barW = TRACK_W * 0.28;
      const barLeft = (TRACK_W - barW) * eased;
      const draftPreview = String(state.draft ?? "").trim();

      return div()
        .id("prompt-predict-host")
        .w(CARD_W + 20)
        .px(10)
        .py(8)
        .child(
          v_flex()
            .id("prompt-predict-card")
            .w(CARD_W)
            .px(14)
            .py(11)
            .gap(8)
            .rounded(12)
            .bg(t.popover)
            .border_1()
            .border_color(withAlpha(SKY, "55") ?? t.border)
            .shadow_lg()
            .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
            .child(
              h_flex()
                .items_center()
                .justify_between()
                .gap(8)
                .child(
                  h_flex()
                    .items_center()
                    .gap(7)
                    .min_w(0)
                    .child(svg("mods/workspace-chrome/spinner.svg").size(13).flex_none().spin(900).text_color(SKY))
                    .child(
                      div()
                        .text_size(12.5)
                        .font_medium()
                        .text_color(t.foreground)
                        .child(tr("Predicting prompt…", "正在预测提示词…")),
                    )
                    .child(
                      div()
                        .px(6)
                        .py(1)
                        .rounded(4)
                        .bg(withAlpha(SKY, "1e") ?? t.raised)
                        .text_size(10.5)
                        .text_color(SKY)
                        .child(modeBadge),
                    )
                    .when(Boolean(targetTitle), (el) =>
                      el.child(
                        div()
                          .truncate()
                          .max_w(160)
                          .text_size(11)
                          .text_color(t.dim)
                          .child(targetTitle),
                      ),
                    ),
                )
                .child(
                  h_flex()
                    .items_center()
                    .gap(8)
                    .flex_none()
                    .child(div().text_size(11).text_color(t.dim).child(elapsedStr))
                    .child(
                      div()
                        .id("prompt-predict-cancel")
                        .px(7)
                        .py(2)
                        .rounded(5)
                        .border_1()
                        .border_color(t.border)
                        .bg(t.surface ?? t.raised)
                        .text_size(11)
                        .text_color(t.muted)
                        .cursor_pointer()
                        .hover((s) => s.bg(t.hover).text_color(t.foreground))
                        .tooltip(tr("Cancel prediction (Esc)", "取消预测 (Esc)"))
                        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                        .on_click((_e, cx) => {
                          cx.stop_propagation();
                          run("prompt.predict_cancel");
                        })
                        .child(tr("Cancel", "取消")),
                    ),
                ),
            )
            .child(
              div()
                .w(TRACK_W)
                .h(3)
                .rounded(2)
                .bg(SKY_TRACK)
                .overflow_hidden()
                .relative()
                .child(
                  div()
                    .absolute()
                    .top(0)
                    .bottom(0)
                    .left(Math.round(barLeft * 10) / 10)
                    .w(Math.round(barW * 10) / 10)
                    .rounded(2)
                    .bg(SKY),
                ),
            )
            .when(Boolean(draftPreview), (el) =>
              el.child(
                div()
                  .truncate()
                  .text_size(11.5)
                  .text_color(t.muted)
                  .child(tr(`Draft: ${draftPreview}`, `当前草稿：${draftPreview}`)),
              ),
            ),
        );
    }

    return div()
      .id("prompt-predict-host")
      .w(CARD_W + 20)
      .px(10)
      .py(8)
      .child(
        v_flex()
          .id("prompt-predict-card")
          .w(CARD_W)
          .px(12)
          .py(10)
          .gap(8)
          .rounded(12)
          .bg(t.popover)
          .border_1()
          .border_color(withAlpha(SKY, "55") ?? t.border)
          .shadow_lg()
          .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
          .child(
            h_flex()
              .items_center()
              .justify_between()
              .gap(8)
              .child(
                h_flex()
                  .items_center()
                  .gap(6)
                  .min_w(0)
                  .child(svg("mods/peek/zap.svg").size(13).flex_none().text_color(SKY))
                  .child(
                    div()
                      .text_size(12)
                      .font_semibold()
                      .text_color(t.foreground)
                      .child(tr("Prompt Predictions", "提示词预测")),
                  )
                  .child(
                    div()
                      .px(6)
                      .py(1)
                      .rounded(4)
                      .bg(withAlpha(SKY, "1e") ?? t.raised)
                      .text_size(10)
                      .font_medium()
                      .text_color(SKY)
                      .child(modeBadge),
                  )
                  .when(Boolean(targetTitle), (el) =>
                    el.child(
                      div()
                        .truncate()
                        .max_w(160)
                        .text_size(11)
                        .text_color(t.dim)
                        .child(targetTitle),
                    ),
                  ),
              )
              .child(
                h_flex()
                  .items_center()
                  .gap(6)
                  .flex_none()
                  .child(
                    div()
                      .id("prompt-predict-refresh")
                      .px(7)
                      .py(2)
                      .rounded(5)
                      .border_1()
                      .border_color(t.border)
                      .bg(t.surface ?? t.raised)
                      .text_size(11)
                      .text_color(t.muted)
                      .cursor_pointer()
                      .hover((s) => s.bg(t.hover).text_color(t.foreground))
                      .tooltip(tr("Generate fresh predictions (R)", "换一批预测 (R)"))
                      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                      .on_click((_e, cx) => {
                        cx.stop_propagation();
                        run("prompt.predict", { terminal: state.addr, bypass_cache: true });
                      })
                      .child(tr("↻ Fresh (R)", "↻ 换一批 (R)")),
                  )
                  .child(
                    div()
                      .id("prompt-predict-close")
                      .px(5)
                      .py(1)
                      .rounded(4)
                      .text_size(12)
                      .text_color(t.dim)
                      .cursor_pointer()
                      .hover((s) => s.bg(t.hover).text_color(t.foreground))
                      .tooltip(tr("Close and return to terminal (Esc)", "关闭并返回终端 (Esc)"))
                      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                      .on_click((_e, cx) => {
                        cx.stop_propagation();
                        run("prompt.predict_cancel");
                      })
                      .child("×"),
                  ),
              ),
          )
          .child(
            v_flex()
              .gap(5)
              .w_full()
              .children(
                suggestions.map((item, idx) => {
                  const active = idx === selectedIdx;
                  const badgeColor = kindBadgeColor(String(item?.kind ?? "next"));
                  const label = String(item?.label ?? "").trim() || tr("Suggestion", "建议");
                  const text = String(item?.text ?? "").trim();
                  return v_flex()
                    .id(`prompt-predict-item-${idx}`)
                    .w_full()
                    .px(10)
                    .py(7)
                    .gap(4)
                    .rounded(8)
                    .border_1()
                    .border_color(active ? withAlpha(SKY, "88") ?? SKY : t.border)
                    .bg(active ? withAlpha(SKY, "1a") ?? t.hover : t.surface ?? t.raised)
                    .cursor_pointer()
                    .hover((s) => s.bg(withAlpha(SKY, "22") ?? t.hover))
                    .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                    .on_hover((hovered) => {
                      if (hovered && idx !== selectedIdx) {
                        run("prompt.predict_select", { index: idx });
                      }
                    })
                    .on_click((_e, cx) => {
                      cx.stop_propagation();
                      run("prompt.predict_apply", { index: idx });
                    })
                    .child(
                      h_flex()
                        .items_center()
                        .justify_between()
                        .gap(6)
                        .child(
                          h_flex()
                            .items_center()
                            .gap(6)
                            .child(
                              div()
                                .px(5)
                                .py(1)
                                .rounded(4)
                                .bg(active ? SKY : t.background)
                                .border_1()
                                .border_color(active ? SKY : t.border)
                                .text_size(10)
                                .font_semibold()
                                .text_color(active ? "#ffffff" : t.muted)
                                .child(`${idx + 1}`),
                            )
                            .child(
                              div()
                                .px(6)
                                .py(1)
                                .rounded(4)
                                .bg(withAlpha(badgeColor, "1e") ?? t.background)
                                .text_size(10.5)
                                .font_medium()
                                .text_color(badgeColor)
                                .child(label),
                            ),
                        )
                        .when(active, (r) =>
                          r.child(
                            div()
                              .text_size(10)
                              .text_color(SKY)
                              .child(tr("Tab / Enter to insert", "Tab / Enter 写入输入框")),
                          ),
                        ),
                    )
                    .child(
                      div()
                        .w_full()
                        .text_size(12)
                        .text_color(t.foreground)
                        .child(text),
                    );
                }),
              ),
          )
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .pt(2)
              .child(
                div()
                  .text_size(10.5)
                  .text_color(t.dim)
                  .child(
                    tr(
                      "↑↓ switch · Tab / Enter insert (no auto-send) · 1-3 pick · Esc cancel",
                      "↑↓ 切换 · Tab / Enter 写入（不自动发送）· 1-3 直选 · Esc 返回",
                    ),
                  ),
              ),
          ),
      );
  }
}
