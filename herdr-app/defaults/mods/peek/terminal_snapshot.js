// Terminal snapshot card: semantic stage folding + footer telemetry pills + raw terminal drawer.

import { div, svg } from "gpui-kit";
import { h_flex, v_flex, TextView } from "gpui-base";
import { run, h2 } from "herdr";
import { withAlpha } from "@herdr/shared/review_model.js";
import { fenceFor } from "./markdown_helpers.js";
import {
  extractSnapshotStages,
  formatCompactTokens,
  parseAiStagesReply,
} from "./snapshot_stages.js";

const PHASE_STYLE = {
  explore: { en: "Explore", zh: "探索", color: "#3b82f6" },
  edit: { en: "Edit", zh: "修改", color: "#8b5cf6" },
  verify: { en: "Verify", zh: "验证", color: "#10b981" },
  blocker: { en: "Attention", zh: "待处理", color: "#f59e0b" },
  summary: { en: "Summary", zh: "摘要", color: "#06b6d4" },
};

function ensureSnapUiState(view) {
  if (!view._snapUiState) {
    view._snapUiState = {
      rawExpanded: new Map(),
      openStages: new Set(),
      aiCache: new Map(),
      aiInflight: new Set(),
    };
  }
  return view._snapUiState;
}

function maybeRequestAiStageSummary(view, fp, src, tr) {
  const ui = ensureSnapUiState(view);
  if (!fp || ui.aiCache.has(fp) || ui.aiInflight.has(fp)) return;
  if (typeof h2 !== "function" || !view?.cx?.spawn) return;
  const lines = src.split("\n");
  if (lines.length < 14) return;
  ui.aiInflight.add(fp);
  const excerpt = lines.slice(-36).join("\n").slice(-2600);
  const lang = tr("en", "zh");
  const prompt = JSON.stringify({
    op: "tui_telemetry",
    lang,
    data: { tail: excerpt },
  });
  view.cx.spawn(async (acx) => {
    try {
      const res = await h2(
        ["ai", "complete", "--json", "--tier", "nano", "--max-tokens", "180", `--prompt=<input>\n${prompt}\n</input>`],
        { timeout: 5000 },
      );
      if (res?.code === 0 && res.stdout) {
        const outer = JSON.parse(res.stdout);
        const parsed = parseAiStagesReply(outer?.content ?? "");
        ui.aiCache.set(fp, parsed);
        if (parsed) acx.notify();
      } else {
        ui.aiCache.set(fp, null);
      }
    } catch {
      ui.aiCache.set(fp, null);
    } finally {
      ui.aiInflight.delete(fp);
    }
  });
}

function metricPill(t, mono, label, accent) {
  return div()
    .flex_none()
    .px(6)
    .py(1)
    .rounded(5)
    .bg(withAlpha(accent, "18") ?? t.raised)
    .font_family(mono)
    .text_size(10.5)
    .text_color(accent)
    .child(label);
}

export function renderTerminalSnapshot(view, { t, item, terminal, mono, ICONS, tr, LANE_MAX_W }) {
  const src = item.text || "";
  const fence = fenceFor(src);
  const fenced = `${fence}\n${src}\n${fence}`;
  const lineLabel = tr(`${item.lineCount ?? 0} lines`, `${item.lineCount ?? 0} 行`);
  const shellBlocks = Array.isArray(item.shellBlocks) ? item.shellBlocks : [];

  const ui = ensureSnapUiState(view);
  const parsed = extractSnapshotStages(src);
  const fp = parsed.fingerprint;
  if (parsed.stages.length === 0 && shellBlocks.length === 0 && (item.lineCount ?? 0) >= 14) {
    maybeRequestAiStageSummary(view, fp, src, tr);
  }
  const aiEntry = ui.aiCache.get(fp) ?? null;
  const stages = parsed.stages.length > 0 ? parsed.stages : (aiEntry?.stages ?? []);
  const hasStages = stages.length > 0;
  const rawOpen = hasStages ? Boolean(ui.rawExpanded.get(item.id)) : true;

  const tel = parsed.telemetry;
  const telemetryPills = [];
  if (tel.tokensUsed != null) {
    const capPart = tel.contextSize ? ` / ${formatCompactTokens(tel.contextSize)}` : "";
    telemetryPills.push(metricPill(t, mono, `${formatCompactTokens(tel.tokensUsed)}${capPart} tok`, t.accent ?? "#3b82f6"));
  }
  if (tel.contextPercent != null) {
    const pctColor = tel.contextPercent >= 80 ? "#f59e0b" : (t.muted ?? "#64748b");
    telemetryPills.push(metricPill(t, mono, `${tel.contextPercent}% ctx`, pctColor));
  }
  if (tel.costUsd != null) {
    telemetryPills.push(metricPill(t, mono, `$${tel.costUsd.toFixed(2)}`, "#10b981"));
  }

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
        .min_h(32)
        .px(12)
        .py(4)
        .gap(6)
        .flex_wrap()
        .items_center()
        .justify_between()
        .border_b(1)
        .border_color(t.border)
        .child(
          h_flex()
            .gap(7)
            .flex_wrap()
            .items_center()
            .child(svg(ICONS.terminal).size(12).text_color(t.dim))
            .child(div().text_size(12).font_medium().text_color(t.muted).child(tr("Terminal snapshot", "终端画面快照")))
            .child(div().text_size(11).text_color(t.dim).child(lineLabel))
            .children(telemetryPills),
        )
        .child(
          h_flex()
            .gap(6)
            .items_center()
            .when(hasStages, (el) =>
              el.child(
                view.pillButton(
                  t,
                  `pty-snap-toggle-raw-${item.id}`,
                  rawOpen ? tr("Fold raw", "折叠原文") : tr("Raw output", "查看原文"),
                  (_e, cx) => {
                    ui.rawExpanded.set(item.id, !rawOpen);
                    (cx ?? view.cx)?.notify?.();
                  },
                  { outlined: true, h: 22, px: 8 },
                ),
              ),
            )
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
    .when(hasStages, (el) =>
      el.child(
        v_flex()
          .w_full()
          .min_w(0)
          .p(10)
          .gap(6)
          .when(rawOpen, (s) => s.border_b(1).border_color(t.border))
          .children(
            stages.map((st, idx) => {
              const meta = PHASE_STYLE[st.phase] ?? PHASE_STYLE.summary;
              const stageKey = `${item.id}:${st.id}:${idx}`;
              const expanded = ui.openStages.has(stageKey);
              const canExpand = Boolean(st.detail && st.lineCount > 1);
              return v_flex()
                .id(`snap-stage-${item.id}-${idx}`)
                .w_full()
                .min_w(0)
                .rounded(8)
                .border_1()
                .border_color(withAlpha(meta.color, "44") ?? t.border)
                .bg(withAlpha(meta.color, "0c") ?? t.raised)
                .overflow_hidden()
                .child(
                  h_flex()
                    .w_full()
                    .min_h(30)
                    .px(9)
                    .py(4)
                    .gap(7)
                    .items_center()
                    .justify_between()
                    .when(canExpand, (row) =>
                      row
                        .cursor_pointer()
                        .hover((h) => h.bg(withAlpha(meta.color, "18") ?? t.hover))
                        .on_click((_e, cx) => {
                          if (expanded) ui.openStages.delete(stageKey);
                          else ui.openStages.add(stageKey);
                          (cx ?? view.cx)?.notify?.();
                        }),
                    )
                    .child(
                      h_flex()
                        .flex_1()
                        .min_w(0)
                        .gap(7)
                        .items_center()
                        .child(
                          div()
                            .flex_none()
                            .px(6)
                            .py(1)
                            .rounded(4)
                            .bg(withAlpha(meta.color, "24") ?? t.surface)
                            .text_size(10.5)
                            .font_medium()
                            .text_color(meta.color)
                            .child(tr(meta.en, meta.zh)),
                        )
                        .child(
                          div()
                            .flex_1()
                            .min_w(0)
                            .truncate()
                            .font_family(mono)
                            .text_size(11.5)
                            .text_color(t.foreground)
                            .child(st.title),
                        ),
                    )
                    .when(canExpand, (row) =>
                      row.child(
                        div()
                          .flex_none()
                          .text_size(10.5)
                          .text_color(t.dim)
                          .child(expanded ? tr("Hide", "收起") : tr(`${st.lineCount}L`, `${st.lineCount}行`)),
                      ),
                    ),
                )
                .when(canExpand && expanded, (bodyEl) => {
                  const stFence = fenceFor(st.detail);
                  return bodyEl.child(
                    div()
                      .w_full()
                      .min_w(0)
                      .px(8)
                      .pb(6)
                      .border_t(1)
                      .border_color(t.border)
                      .font_family(mono)
                      .text_size(11.5)
                      .child(
                        TextView.markdown(`snap-stage-md-${item.id}-${idx}`, `${stFence}\n${st.detail}\n${stFence}`)
                          .w_full()
                          .min_w(0)
                          .selectable(true)
                          .scrollable(false),
                      ),
                  );
                });
            }),
          ),
      ),
    )
    .when(rawOpen && shellBlocks.length > 0, (el) =>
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
    .when(rawOpen && shellBlocks.length === 0, (el) =>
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
