// PTY blocked banner: shown in the conversation view when the terminal is
// waiting for interactive confirmation that the structured view cannot answer.

import { div, svg } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { run } from "herdr";

export function renderPtyBlockedBanner(view, { t, terminal, isTab = false, tr, ICONS, withAlpha, stopMouse, stopScroll, LANE_MAX_W, readSettings }) {
  const padX = isTab ? 20 : 28;
  const isDark = Boolean((typeof readSettings === "function" ? readSettings() : null)?.dark ?? true);
  const warnColor = t.blocked ?? "#f59e0b";
  return v_flex()
    .id("pty-blocked-banner")
    .w_full()
    .px(padX)
    .mb(6)
    .flex_none()
    .items_center()
    .child(
      h_flex()
        .w_full()
        .max_w(LANE_MAX_W)
        .px(14)
        .py(10)
        .gap(10)
        .items_center()
        .rounded(14)
        .bg(t.glass ?? withAlpha(t.popover ?? t.surface, isDark ? "e4" : "f2"))
        .border_1()
        .border_color(withAlpha(warnColor, "77"))
        .shadow_lg()
        .on_mouse_down("left", stopMouse)
        .on_scroll_wheel(stopScroll)
        .child(svg(ICONS.shield).size(15).flex_none().text_color(warnColor))
        .child(
          div()
            .flex_1()
            .min_w(0)
            .text_size(12.5)
            .font_medium()
            .text_color(t.foreground)
            .child(tr("Terminal is waiting for interactive confirmation", "终端正在等待交互确认")),
        )
        .child(
          view.pillButton(
            t,
            "pty-open-terminal",
            h_flex().gap(5).items_center().child(svg(ICONS.terminal).size(12)).child(tr("Open terminal", "打开终端")),
            () => run("terminal.view", { terminal, view: "terminal" }),
            { outlined: true, h: 26, px: 10 },
          ),
        ),
    );
}
