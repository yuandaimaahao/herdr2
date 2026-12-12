// Run History & Output pane renderer for the Tasks (cron) panel.
// Pure JS with zero host-module imports; UI element builders are passed in by callers.

import { formatTrashAge, formatDateTime, sanitizeCronOutputText, sanitizeCronPreviewText } from "./model.js";
import { statusColor, withAlpha } from "./groups.js";
import { runTargetOf, renderRunTargetBadge, runRowTooltip, outputFocusBtn } from "./run_target.js";
import { renderDeviceBadge } from "./machines.js";

export function renderRunsPaneView(ui, ctx) {
  const { div, svg, v_flex, h_flex, TextView } = ui;
  const { panel, theme: t, isZh: zh, tr, badgeLabel, formatDuration } = ctx;
  const accent = t.accent ?? "#5b8def";
  const danger = t.danger ?? "#e5534b";
  const isTrashView = panel.runsViewMode === "trash";
  const list = isTrashView ? panel.trashedRuns : panel.runs;
  const trashedBadgeCount = isTrashView ? panel.trashedRuns.length : panel.trashedCount;
  const hasClearableRuns = !isTrashView && panel.runs.some((r) => r.status !== "running");
  const selectedRun = panel.selectedRunId ? list.find((r) => r.run_id === panel.selectedRunId) ?? null : null;
  const now = Date.now();

  const miniBtn = (id, label, onClick, opts = {}) => {
    const toneDanger = Boolean(opts.danger);
    const toneAccent = Boolean(opts.accent);
    return div()
      .id(id)
      .h(20)
      .px(6)
      .flex_none()
      .flex()
      .items_center()
      .rounded(4)
      .text_size(10.5)
      .font_medium()
      .border_1()
      .border_color(toneDanger ? (withAlpha(danger, "66") ?? danger) : toneAccent ? accent : t.border)
      .bg(
        toneDanger
          ? (withAlpha(danger, "18") ?? t.background)
          : toneAccent
            ? (withAlpha(accent, "18") ?? t.selection ?? t.hover)
            : t.background,
      )
      .text_color(toneDanger ? danger : toneAccent ? t.foreground : t.muted)
      .cursor_pointer()
      .hover((s) =>
        s
          .bg(toneDanger ? (withAlpha(danger, "28") ?? t.hover) : t.hover)
          .text_color(toneDanger ? danger : t.foreground),
      )
      .when(Boolean(opts.tooltip), (b) => b.tooltip(opts.tooltip))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => {
        cx.stop_propagation();
        return onClick(cx);
      })
      .child(label);
  };

  const header = h_flex()
    .id("cron-runs-header")
    .flex_none()
    .h(28)
    .px(10)
    .gap(6)
    .items_center()
    .justify_between()
    .bg(t.raised)
    .border_b(1)
    .border_color(t.border)
    .child(
      h_flex()
        .gap(6)
        .items_center()
        .min_w(0)
        .when(isTrashView, (el) =>
          el
            .child(
              div()
                .id("cron-runs-back")
                .h(20)
                .px(6)
                .flex_none()
                .flex()
                .items_center()
                .rounded(4)
                .text_size(10.5)
                .text_color(t.muted)
                .bg(t.background)
                .border_1()
                .border_color(t.border)
                .cursor_pointer()
                .hover((s) => s.bg(t.hover).text_color(t.foreground))
                .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                .on_click((_e, cx) => panel.setRunsViewMode("active", cx))
                .child(tr("← Back", "← 返回")),
            )
            .child(svg("mods/workspace-chrome/archive.svg").size(12).flex_none().text_color(t.muted))
            .child(
              div()
                .text_size(11.5)
                .font_medium()
                .text_color(t.foreground)
                .truncate()
                .child(tr(`Recycle Bin (${trashedBadgeCount})`, `回收站 (${trashedBadgeCount})`)),
            ),
        )
        .when(!isTrashView, (el) =>
          el
            .child(div().text_size(11.5).font_medium().text_color(t.muted).child(tr("Run History & Output", "执行历史与输出")))
            .child(div().text_size(11).text_color(t.dim ?? t.muted).child(`${panel.runs.length}`)),
        ),
    )
    .child(
      h_flex()
        .gap(4)
        .flex_none()
        .items_center()
        .when(!isTrashView && hasClearableRuns, (el) =>
          el.child(
            miniBtn(
              "cron-runs-clear",
              tr("Clear", "清空"),
              (cx) => panel.clearJobRuns(cx),
              { tooltip: tr("Move finished runs to recycle bin", "将已结束的执行历史移入回收站") },
            ),
          ),
        )
        .when(!isTrashView, (el) =>
          el.child(
            h_flex()
              .id("cron-runs-recycle")
              .h(20)
              .px(trashedBadgeCount > 0 ? 5 : 4)
              .gap(3)
              .flex_none()
              .items_center()
              .justify_center()
              .rounded(5)
              .text_size(10.5)
              .text_color(trashedBadgeCount > 0 ? t.muted : (t.dim ?? t.muted))
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .tooltip(
                trashedBadgeCount > 0
                  ? tr(`Run recycle bin (${trashedBadgeCount})`, `执行历史回收站 (${trashedBadgeCount})`)
                  : tr("Run recycle bin", "执行历史回收站"),
              )
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .on_click((_e, cx) => panel.setRunsViewMode("trash", cx))
              .child(svg("mods/workspace-chrome/archive.svg").size(13))
              .when(trashedBadgeCount > 0, (b) =>
                b.child(div().font_semibold().text_color(t.foreground).child(String(trashedBadgeCount))),
              ),
          ),
        )
        .when(isTrashView && list.length > 0, (el) =>
          el
            .child(
              miniBtn(
                "cron-trash-restore-all",
                tr("Restore All", "全部恢复"),
                (cx) => panel.restoreAllTrashedRuns(cx),
                { accent: true, tooltip: tr("Restore all runs in recycle bin", "恢复回收站中的全部执行记录") },
              ),
            )
            .when(!panel.confirmEmptyTrash, (e2) =>
              e2.child(
                miniBtn(
                  "cron-trash-empty",
                  tr("Empty", "清空回收站"),
                  (cx) => {
                    panel.confirmEmptyTrash = true;
                    panel.confirmPurgeRunId = null;
                    cx.notify();
                  },
                  { danger: true, tooltip: tr("Permanently delete all trashed runs & outputs", "彻底清空回收站并删除归档输出文件") },
                ),
              ),
            )
            .when(panel.confirmEmptyTrash, (e2) =>
              e2
                .child(
                  miniBtn(
                    "cron-trash-empty-confirm",
                    tr("Confirm Empty", "确认清空"),
                    (cx) => panel.emptyRunsTrash(cx),
                    { danger: true },
                  ),
                )
                .child(
                  miniBtn(
                    "cron-trash-empty-cancel",
                    tr("Cancel", "取消"),
                    (cx) => {
                      panel.confirmEmptyTrash = false;
                      cx.notify();
                    },
                  ),
                ),
            ),
        ),
    );

  const hasOutputOpen = Boolean(
    panel.outputContent || panel.loadingOutput || (selectedRun && !panel.runOutputCollapsed),
  );
  const cleanedOutputContent = panel.outputContent ? sanitizeCronOutputText(panel.outputContent) : "";

  const renderOutputViewer = (runRec) => {
    const isSelConfirmingPurge = Boolean(
      isTrashView && runRec && panel.confirmPurgeRunId === runRec.run_id,
    );
    const outputKey = runRec?.run_id || panel.selectedRunId || "current";
    const runTargetRaw = runTargetOf(runRec, panel.jobs);
    const liveTarget = panel.resolveRunTarget(runRec);
    return v_flex()
      .id("cron-output-viewer")
      .flex_none()
      .w_full()
      .min_w(0)
      .p(10)
      .gap(6)
      .bg(t.raised)
      .border_b(1)
      .border_color(t.border)
      .overflow_hidden()
      .child(
        h_flex()
          .w_full()
          .min_w(0)
          .items_center()
          .justify_between()
          .gap(6)
          .child(
            h_flex()
              .items_center()
              .gap(6)
              .min_w(0)
              .child(div().flex_none().text_size(11).font_medium().text_color(t.muted).child(tr("Archived Output", "归档输出")))
              .when(Boolean(runRec?.run_id), (b) =>
                b.child(div().min_w(0).truncate().text_size(10.5).text_color(t.dim ?? t.muted).child(runRec.run_id)),
              )
              .when(isTrashView, (b) =>
                b.child(
                  div()
                    .flex_none()
                    .px(5)
                    .py(1)
                    .rounded(4)
                    .bg(t.background)
                    .border_1()
                    .border_color(t.border)
                    .text_size(10)
                    .text_color(t.dim ?? t.muted)
                    .child(tr("In Recycle Bin", "回收站")),
                ),
              ),
          )
          .child(
            h_flex()
              .gap(4)
              .flex_none()
              .items_center()
              .when(Boolean(liveTarget), (b) => b.child(outputFocusBtn(miniBtn, runTargetRaw, liveTarget, tr, () => panel.focusRunTarget(runRec))))
              .child(
                miniBtn(
                  "cron-output-collapse",
                  tr("Collapse", "收起"),
                  (cx) => panel.collapseRunOutput(cx),
                  { tooltip: tr("Collapse run output", "收起执行输出") },
                ),
              )
              .when(Boolean(runRec) && !isTrashView && runRec.status !== "running", (b) =>
                b.child(
                  miniBtn(
                    "cron-output-trash",
                    tr("Move to Bin", "移入回收站"),
                    (cx) => panel.trashRun(runRec, cx),
                    { danger: true },
                  ),
                ),
              )
              .when(Boolean(runRec) && isTrashView, (b) =>
                b
                  .child(
                    miniBtn(
                      "cron-output-restore",
                      tr("Restore", "恢复"),
                      (cx) => panel.restoreRun(runRec, cx),
                      { accent: true },
                    ),
                  )
                  .when(!isSelConfirmingPurge, (b2) =>
                    b2.child(
                      miniBtn(
                        "cron-output-purge",
                        tr("Delete Permanently", "彻底删除"),
                        (cx) => {
                          panel.confirmPurgeRunId = runRec.run_id;
                          panel.confirmEmptyTrash = false;
                          cx.notify();
                        },
                        { danger: true },
                      ),
                    ),
                  )
                  .when(isSelConfirmingPurge, (b2) =>
                    b2
                      .child(
                        miniBtn(
                          "cron-output-purge-confirm",
                          tr("Confirm Delete", "确认删除"),
                          (cx) => panel.purgeRun(runRec, cx),
                          { danger: true },
                        ),
                      )
                      .child(
                        miniBtn(
                          "cron-output-purge-cancel",
                          tr("Cancel", "取消"),
                          (cx) => {
                            panel.confirmPurgeRunId = null;
                            cx.notify();
                          },
                        ),
                      ),
                  ),
              ),
          ),
      )
      .child(
        div()
          .id("cron-output-body")
          .w_full()
          .min_w(0)
          .overflow_hidden()
          .text_size(12)
          .line_height("19px")
          .text_color(panel.loadingOutput || !cleanedOutputContent ? t.muted : t.foreground)
          .child(
            panel.loadingOutput
              ? div().w_full().min_w(0).whitespace_normal().child(tr("Loading output…", "正在加载输出…"))
              : cleanedOutputContent
                ? typeof TextView?.markdown === "function"
                  ? TextView.markdown(`cron-output-md-${outputKey}`, cleanedOutputContent, panel.mdOptions(t))
                      .w_full()
                      .min_w(0)
                      .selectable(true)
                      .scrollable(false)
                  : div().w_full().min_w(0).whitespace_normal().child(cleanedOutputContent)
                : div().w_full().min_w(0).whitespace_normal().child(tr("No readable output recorded", "暂无可读输出内容")),
          ),
      );
  };

  const renderRow = (r) => {
    const isSel = panel.selectedRunId === r.run_id;
    const isExpanded = Boolean(isSel && hasOutputOpen);
    const c = statusColor(r.status, t);
    const isConfirmingPurge = isTrashView && panel.confirmPurgeRunId === r.run_id;
    const trashAge = isTrashView && r.trashed_at_ms ? formatTrashAge(r.trashed_at_ms, now, zh) : "";
    const previewText = sanitizeCronPreviewText(r.error || r.output_preview || "");
    const hasExpandable = Boolean(r.output_path || previewText || isExpanded);
    const runTargetRaw = runTargetOf(r, panel.jobs);
    const liveTarget = panel.resolveRunTarget(r);

    return v_flex()
      .flex_none()
      .w_full()
      .min_w(0)
      .child(
        v_flex()
          .id(isTrashView ? `cron-trash-row-${r.run_id}` : `cron-run-row-${r.run_id}`)
          .flex_none()
          .w_full()
          .min_w(0)
          .px(10)
          .py(6)
          .gap(2)
          .border_b(1)
          .border_color(t.border)
          .bg(isExpanded ? (t.selection ?? t.hover) : t.background)
          .cursor_pointer()
          .hover((s) => s.bg(isExpanded ? (t.selection ?? t.hover) : t.hover))
          .tooltip(
            isExpanded
              ? tr("Click to collapse run output", "点击收起执行输出")
              : runRowTooltip(isTrashView, liveTarget, tr),
          )
          .on_click((_e, cx) => panel.toggleRunOutput(r, cx))
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .items_center()
              .gap(6)
              .text_size(11.5)
              .child(
                div()
                  .flex_none()
                  .w(10)
                  .text_size(10)
                  .text_color(isExpanded ? t.foreground : (t.dim ?? t.muted))
                  .child(hasExpandable ? (isExpanded ? "▾" : "▸") : "·"),
              )
              .child(div().size(6).rounded_full().flex_none().bg(c))
              .child(div().flex_none().font_medium().text_color(c).child(badgeLabel(r.status)))
              .when(Boolean(r.machine), (el) =>
                el.child(renderDeviceBadge({ div, svg, h_flex }, { machine: r.machine, isZh: zh, theme: t, withAlpha, compact: true })),
              )
              .child(div().flex_none().text_color(t.muted).child(r.trigger || ""))
              .when(Boolean(runTargetRaw), (el) => el.child(renderRunTargetBadge({ div, h_flex }, { runId: r.run_id, rawTarget: runTargetRaw, liveTarget, isTrashView, accent, theme: t, tr, withAlpha, onFocus: () => panel.focusRunTarget(r) })))
              .child(div().flex_1().min_w(0).truncate().text_color(t.dim ?? t.muted).child(formatDateTime(r.started_at, r.started_at_ms)))
              .when(typeof r.duration_ms === "number", (el) =>
                el.child(div().flex_none().text_color(t.dim ?? t.muted).child(formatDuration(r.duration_ms))),
              )
              .when(Boolean(trashAge), (el) =>
                el.child(
                  div()
                    .flex_none()
                    .text_size(10)
                    .text_color(t.dim ?? t.muted)
                    .child(zh ? `删除于 ${trashAge}` : `deleted ${trashAge}`),
                ),
              )
              .when(!isTrashView && r.status !== "running", (el) =>
                el.child(
                  div()
                    .id(`cron-run-trash-${r.run_id}`)
                    .size(20)
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(4)
                    .text_color(t.dim ?? t.muted)
                    .cursor_pointer()
                    .hover((s) => s.bg(t.hover).text_color(danger))
                    .tooltip(tr("Move to recycle bin", "移入回收站"))
                    .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                    .on_click((_e, cx) => {
                      cx.stop_propagation();
                      return panel.trashRun(r, cx);
                    })
                    .child(svg("mods/workspace-chrome/x.svg").size(11)),
                ),
              )
              .when(isTrashView, (el) =>
                el
                  .child(
                    miniBtn(
                      `cron-trash-restore-${r.run_id}`,
                      tr("Restore", "恢复"),
                      (cx) => panel.restoreRun(r, cx),
                      { accent: true, tooltip: tr("Restore run to history", "恢复到执行历史") },
                    ),
                  )
                  .when(!isConfirmingPurge, (e2) =>
                    e2.child(
                      div()
                        .id(`cron-trash-purge-${r.run_id}`)
                        .size(20)
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(4)
                        .text_color(t.dim ?? t.muted)
                        .cursor_pointer()
                        .hover((s) => s.bg(t.hover).text_color(danger))
                        .tooltip(tr("Delete permanently (removes archived output)", "彻底删除（同时删除归档输出文件）"))
                        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                        .on_click((_e, cx) => {
                          cx.stop_propagation();
                          panel.confirmPurgeRunId = r.run_id;
                          panel.confirmEmptyTrash = false;
                          cx.notify();
                        })
                        .child(svg("mods/workspace-chrome/x.svg").size(11)),
                    ),
                  )
                  .when(isConfirmingPurge, (e2) =>
                    e2
                      .child(
                        miniBtn(
                          `cron-trash-purge-confirm-${r.run_id}`,
                          tr("Confirm", "确认删除"),
                          (cx) => panel.purgeRun(r, cx),
                          { danger: true },
                        ),
                      )
                      .child(
                        miniBtn(
                          `cron-trash-purge-cancel-${r.run_id}`,
                          tr("Cancel", "取消"),
                          (cx) => {
                            panel.confirmPurgeRunId = null;
                            cx.notify();
                          },
                        ),
                      ),
                  ),
              ),
          )
          .when(Boolean(previewText), (el) =>
            el.child(
              div()
                .w_full()
                .min_w(0)
                .pl(16)
                .truncate()
                .text_size(11)
                .text_color(r.error ? danger : t.muted)
                .child(previewText),
            ),
          ),
      )
      .when(isExpanded, (el) => el.child(renderOutputViewer(r)));
  };

  const renderedInlineOutput = Boolean(selectedRun && hasOutputOpen);

  return v_flex()
    .id("cron-runs-pane")
    .size_full()
    .min_w(0)
    .min_h(0)
    .bg(t.background)
    .child(header)
    .child(
      div()
        .relative()
        .flex_1()
        .w_full()
        .min_w(0)
        .min_h(0)
        .overflow_hidden()
        .child(
          v_flex()
            .id("cron-runs-scroll")
            .size_full()
            .min_w(0)
            .overflow_y_scrollbar()
            .children(list.map(renderRow))
            .when(hasOutputOpen && !renderedInlineOutput, (el) => el.child(renderOutputViewer(selectedRun)))
            .when(list.length === 0, (el) =>
              el.child(
                v_flex()
                  .flex_none()
                  .w_full()
                  .min_w(0)
                  .p(14)
                  .gap(8)
                  .child(
                    div()
                      .text_size(12)
                      .text_color(t.dim ?? t.muted)
                      .whitespace_normal()
                      .child(
                        isTrashView
                          ? tr(
                              "Recycle bin is empty. Deleted run history and archived outputs can be inspected, restored, or permanently deleted here.",
                              "回收站为空，删除的执行历史与归档输出可在这里查看、恢复或彻底删除。",
                            )
                          : tr("No runs recorded yet", "暂无执行记录"),
                      ),
                  )
                  .when(!isTrashView && panel.trashedCount > 0, (el2) =>
                    el2.child(
                      h_flex()
                        .id("cron-runs-recycle-empty-btn")
                        .px(8)
                        .h(26)
                        .gap(6)
                        .items_center()
                        .rounded(6)
                        .bg(t.raised)
                        .border_1()
                        .border_color(t.border)
                        .text_size(11.5)
                        .text_color(t.foreground)
                        .cursor_pointer()
                        .hover((s) => s.bg(t.hover))
                        .on_click((_e, cx) => panel.setRunsViewMode("trash", cx))
                        .child(svg("mods/workspace-chrome/archive.svg").size(13).text_color(t.muted))
                        .child(
                          tr(
                            `Recycle bin (${panel.trashedCount} recoverable)`,
                            `打开回收站（${panel.trashedCount} 条可恢复）`,
                          ),
                        ),
                    ),
                  ),
              ),
            ),
        ),
    );
}
