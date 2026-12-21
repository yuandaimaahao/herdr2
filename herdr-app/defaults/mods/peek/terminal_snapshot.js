// Terminal snapshot card: raw terminal fallback shown in the conversation view.

import { div, svg } from "gpui-kit";
import { h_flex, v_flex, TextView } from "gpui-base";
import { run } from "herdr";
import { fenceFor } from "./markdown_helpers.js";

export function renderTerminalSnapshot(view, { t, item, terminal, mono, ICONS, tr, LANE_MAX_W }) {
  const src = item.text || "";
  const fence = fenceFor(src);
  const fenced = `${fence}\n${src}\n${fence}`;
  const lineLabel = tr(`${item.lineCount ?? 0} lines`, `${item.lineCount ?? 0} 行`);
  const shellBlocks = Array.isArray(item.shellBlocks) ? item.shellBlocks : [];

  return v_flex()
    .id(`acp-row-${item.id}`)
    .w_full()
    .max_w(LANE_MAX_W)
    .min_w(0)
    .flex_none()
    .rounded(12)
    .border_1()
    .border_color(t.border)
    .bg(t.popover ?? t.surface)
    .overflow_hidden()
    .child(
      h_flex()
        .h(32)
        .px(12)
        .items_center()
        .justify_between()
        .border_b(1)
        .border_color(t.border)
        .child(
          h_flex()
            .gap(7)
            .items_center()
            .child(svg(ICONS.terminal).size(12).text_color(t.dim))
            .child(div().text_size(12).font_medium().text_color(t.muted).child(tr("Terminal snapshot", "终端画面快照")))
            .child(div().text_size(11).text_color(t.dim).child(lineLabel)),
        )
        .child(
          h_flex()
            .gap(6)
            .items_center()
            .child(view.copyPill(t, `ts-${item.id}`, src, tr("Copy", "复制")))
            .when(Boolean(terminal), (el) =>
              el.child(
                view.pillButton(
                  t,
                  "pty-snap-open-terminal",
                  tr("Open terminal", "打开终端"),
                  () => run("terminal.view", { terminal, view: "terminal" }),
                  { outlined: true, h: 22, px: 8 },
                ),
              ),
            ),
        ),
    )
    .when(shellBlocks.length > 0, (el) =>
      el.child(
        v_flex()
          .w_full()
          .min_w(0)
          .p(10)
          .gap(8)
          .children(
            shellBlocks.map((sb, idx) => {
              if (sb.type === "output") {
                const outFence = fenceFor(sb.text);
                return div()
                  .min_w(0)
                  .font_family(mono)
                  .text_size(12)
                  .child(TextView.markdown(`acp-tso-${item.id}-${idx}`, `${outFence}\n${sb.text}\n${outFence}`).w_full().min_w(0).selectable(true).scrollable(false));
              }
              return v_flex()
                .w_full()
                .min_w(0)
                .gap(6)
                .child(
                  h_flex()
                    .w_full()
                    .min_h(34)
                    .px(10)
                    .py(6)
                    .gap(8)
                    .items_center()
                    .justify_between()
                    .rounded(8)
                    .border_1()
                    .border_color(t.border)
                    .bg(t.raised)
                    .child(
                      h_flex()
                        .flex_1()
                        .min_w(0)
                        .gap(6)
                        .items_center()
                        .child(div().flex_none().font_family(mono).text_size(12).text_color(t.dim).child("$"))
                        .child(div().flex_1().min_w(0).truncate().font_family(mono).text_size(12).text_color(t.foreground).child(sb.command)),
                    )
                    .child(view.copyPill(t, `cmd-${item.id}-${idx}`, sb.command, tr("Copy command", "复制命令"), true)),
                )
                .when(Boolean(sb.output), (outEl) => {
                  const outFence = fenceFor(sb.output);
                  return outEl.child(
                    div()
                      .min_w(0)
                      .font_family(mono)
                      .text_size(11.5)
                      .child(TextView.markdown(`acp-tsc-${item.id}-${idx}`, `${outFence}\n${sb.output}\n${outFence}`).w_full().min_w(0).selectable(true).scrollable(false)),
                  );
                });
            }),
          ),
      ),
    )
    .when(shellBlocks.length === 0, (el) =>
      el.child(
        v_flex()
          .w_full()
          .min_w(0)
          .px(2)
          .pb(2)
          .overflow_hidden()
          .child(
            div()
              .min_w(0)
              .m(-1)
              .font_family(mono)
              .text_size(12)
              .child(TextView.markdown(`acp-ts-${item.id}`, fenced).w_full().min_w(0).selectable(true).scrollable(false)),
          ),
      ),
    );
}
