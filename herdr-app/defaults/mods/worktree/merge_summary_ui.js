// Summary and cleanup-option UI sections extracted from WorktreeMergeController
// to keep merge_dialog.js lean and under the 48 KiB file size cap.

import { div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";

export function statusBadgeMeta(t, status, tr) {
  switch (status) {
    case "working": return { label: tr("Working", "运行中"), color: t.working ?? t.accent ?? "#3b82f6" };
    case "blocked": return { label: tr("Needs you", "待确认"), color: t.blocked ?? "#f59e0b" };
    case "done": return { label: tr("Done", "已完成"), color: t.done ?? "#22c55e" };
    default: return { label: tr("Idle", "空闲"), color: t.muted ?? t.dim };
  }
}

/** Renders the single-worktree or batch-worktree target summary card. */
export function renderMergeSummaryCard(t, {
  isBatch,
  batchItems,
  selectedKeys,
  onToggleBatchItem,
  onSelectAllBatch,
  wtLabel,
  worktreeFolder,
  mainLabel,
  mainFolder,
  mainBranch,
  gitInfo,
  accent,
  tr,
  withAlpha,
}) {
  if (isBatch) {
    const selectedCount = batchItems.filter((it) => selectedKeys.has(it.key)).length;
    const allSelected = selectedCount === batchItems.length && batchItems.length > 0;
    return v_flex()
      .id("wt-merge-batch-summary")
      .w_full()
      .min_w(0)
      .px(11)
      .py(9)
      .gap(7)
      .rounded(8)
      .bg(t.raised)
      .border_1()
      .border_color(t.border)
      .child(
        h_flex()
          .w_full()
          .min_w(0)
          .gap(8)
          .items_center()
          .justify_between()
          .child(
            h_flex()
              .min_w(0)
              .gap(5)
              .items_center()
              .child(svg("mods/workspace-chrome/branch.svg").size(13).flex_none().text_color(accent))
              .child(div().min_w(0).truncate().text_size(12.2).font_semibold().text_color(t.foreground).child(
                tr(`${selectedCount}/${batchItems.length} worktree(s) → ${mainLabel}`, `已选 ${selectedCount}/${batchItems.length} 个子 Worktree → ${mainLabel}`),
              ))
              .when(Boolean(mainBranch), (el) => el.child(
                div().flex_none().px(5).py(1).rounded(4).bg(t.background).border_1().border_color(t.border)
                  .text_size(10).text_color(t.muted).child(mainBranch),
              )),
          )
          .child(
            div()
              .id("wt-merge-batch-select-all")
              .flex_none()
              .px(6)
              .py(1.5)
              .rounded(4)
              .bg(t.background)
              .border_1()
              .border_color(t.border)
              .text_size(10.5)
              .text_color(t.muted)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .on_click((_e, cx) => { cx.stop_propagation(); onSelectAllBatch(!allSelected); cx.notify(); })
              .child(allSelected ? tr("Clear all", "取消全选") : tr("Select all", "全选")),
          ),
      )
      .child(
        v_flex()
          .id("wt-merge-batch-list")
          .w_full()
          .max_h(132)
          .gap(4)
          .overflow_y_scrollbar()
          .children(batchItems.map((it) => {
            const checked = selectedKeys.has(it.key);
            const merged = it.mergeStatus?.state === "merged";
            const statusText = merged
              ? tr("Merged", "已合入")
              : it.mergeStatus?.state === "unmerged"
                ? tr("Unmerged", "未合入")
                : "";
            const statusColor = merged ? "#22c55e" : "#f59e0b";
            return h_flex()
              .id(`wt-merge-batch-item-${it.key}`)
              .w_full()
              .min_w(0)
              .px(8)
              .py(5)
              .gap(7)
              .items_center()
              .rounded(6)
              .bg(checked ? (withAlpha(accent, "16") ?? t.selected ?? t.background) : t.background)
              .border_1()
              .border_color(checked ? accent : t.border)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover))
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .on_click((_e, cx) => { cx.stop_propagation(); onToggleBatchItem(it.key); cx.notify(); })
              .child(
                div().size(13).flex_none().rounded(3.5).border_1().border_color(checked ? accent : (t.input ?? t.border))
                  .bg(checked ? accent : t.background).flex().items_center().justify_center()
                  .text_size(9).font_bold().text_color("#ffffff").child(checked ? "✓" : ""),
              )
              .child(div().flex_1().min_w(0).truncate().text_size(11.5).font_medium().text_color(t.foreground).child(it.worktreeName || it.worktreeBranch || it.worktreeFolder))
              .when(Boolean(it.agentCount > 0), (el) => el.child(
                div().flex_none().px(4).py(0.5).rounded(4).bg(t.raised).text_size(9.5).text_color(t.dim)
                  .child(tr(`${it.agentCount} ag`, `${it.agentCount} 智能体`)),
              ))
              .when(Boolean(statusText), (el) => el.child(
                div().flex_none().px(5).py(0.5).rounded(4).bg(`${statusColor}20`).text_size(9.5).font_semibold().text_color(statusColor).child(statusText),
              ));
          })),
      );
  }

  return v_flex()
    .id("wt-merge-summary")
    .w_full()
    .min_w(0)
    .px(11)
    .py(9)
    .gap(6)
    .rounded(8)
    .bg(t.raised)
    .border_1()
    .border_color(t.border)
    .child(
      h_flex()
        .w_full()
        .min_w(0)
        .gap(8)
        .items_center()
        .child(
          h_flex()
            .flex_1()
            .min_w(0)
            .gap(5)
            .items_center()
            .child(svg("mods/workspace-chrome/branch.svg").size(13).flex_none().text_color(accent))
            .child(div().min_w(0).truncate().text_size(12.5).font_semibold().text_color(t.foreground).child(wtLabel)),
        )
        .child(div().flex_none().text_size(12).text_color(t.dim).child("→"))
        .child(
          h_flex()
            .flex_1()
            .min_w(0)
            .gap(5)
            .items_center()
            .child(svg("mods/workspace-chrome/folder.svg").size(12.5).flex_none().text_color(t.muted))
            .child(div().min_w(0).truncate().text_size(12.5).font_semibold().text_color(t.foreground).child(mainLabel))
            .when(Boolean(mainBranch), (el) => el.child(
              div().flex_none().px(5).py(1).rounded(4).bg(t.background).border_1().border_color(t.border)
                .text_size(10).text_color(t.muted).child(mainBranch),
            )),
        ),
    )
    .when(Boolean(worktreeFolder || mainFolder), (el) => el.child(
      div().w_full().min_w(0).truncate().text_size(10.5).text_color(t.dim)
        .tooltip(`${worktreeFolder} → ${mainFolder}`)
        .child(`${worktreeFolder || wtLabel} → ${mainFolder || mainLabel}`),
    ))
    .child(
      h_flex()
        .gap(6)
        .flex_wrap()
        .items_center()
        .when(gitInfo.loading, (el) => el.child(div().text_size(10.5).text_color(t.dim).child(tr("Checking git status…", "正在检查 Git 状态…"))))
        .when(!gitInfo.loading && typeof gitInfo.aheadCount === "number", (el) => el.child(
          div().px(5).py(1).rounded(4).bg(withAlpha(accent, "1a") ?? t.background).text_size(10).font_medium().text_color(accent)
            .child(
              gitInfo.aheadCount > 0
                ? tr(`${gitInfo.aheadCount} commit(s) ahead of ${mainBranch || "main"}`, `领先 ${mainBranch || "主分支"} ${gitInfo.aheadCount} 个提交`)
                : tr(`Up to date with ${mainBranch || "main"}`, `与 ${mainBranch || "主分支"} 提交同步`),
            ),
        ))
        .when(!gitInfo.loading && (gitInfo.wtDirtyCount ?? 0) > 0, (el) => el.child(
          div().px(5).py(1).rounded(4).bg("#f59e0b22").text_size(10).font_medium().text_color("#f59e0b")
            .child(tr(`${gitInfo.wtDirtyCount} uncommitted in worktree`, `子 Worktree 有 ${gitInfo.wtDirtyCount} 处未提交改动`)),
        ))
        .when(!gitInfo.loading && (gitInfo.mainDirtyCount ?? 0) > 0, (el) => el.child(
          div().px(5).py(1).rounded(4).bg("#f59e0b22").text_size(10).font_medium().text_color("#f59e0b")
            .child(tr(`${gitInfo.mainDirtyCount} uncommitted in main`, `主工作区有 ${gitInfo.mainDirtyCount} 处未提交改动`)),
        )),
    );
}

/** Renders the cleanup-after-merge checkbox card (Worktree + branch + corresponding agents). */
export function renderMergeCleanupToggle(t, {
  cleanupAfterMerge,
  cleanupAgents,
  onToggle,
  accent,
  tr,
}) {
  const agentList = Array.isArray(cleanupAgents) ? cleanupAgents : [];
  const preview = agentList.slice(0, 4).map((a) => a.shortId || a.address).join(tr(", ", "、"));
  const more = agentList.length > 4 ? ` +${agentList.length - 4}` : "";
  const detail = cleanupAfterMerge
    ? (agentList.length > 0
        ? tr(
            `After merge verification, permanently removes ${agentList.length} corresponding agent(s) (${preview}${more}, bypassing recycle bin), the worktree directory, and its local branch.`,
            `合入验证通过后，将同步彻底移除 ${agentList.length} 个对应智能体（${preview}${more}，不进回收站）、Worktree 目录及本地分支。`,
          )
        : tr(
            "After merge verification, removes the worktree directory, local branch, and any corresponding agent.",
            "合入验证通过后，同步移除 Worktree 目录、本地分支及对应智能体。",
          ))
    : tr(
        "Off by default — keeps the worktree, branch, and agents safe until you confirm.",
        "默认关闭，合入后保留子 Worktree、分支与智能体，更安全。",
      );

  return h_flex()
    .id("wt-merge-cleanup-toggle")
    .w_full()
    .px(10)
    .py(7)
    .gap(9)
    .items_center()
    .rounded(7)
    .bg(t.raised)
    .border_1()
    .border_color(cleanupAfterMerge ? accent : t.border)
    .cursor_pointer()
    .hover((s) => s.bg(t.hover))
    .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
    .on_click((_e, evCx) => {
      evCx.stop_propagation();
      onToggle();
      evCx.notify();
    })
    .child(
      div().size(14).flex_none().rounded(4).border_1().border_color(cleanupAfterMerge ? accent : (t.input ?? t.border))
        .bg(cleanupAfterMerge ? accent : t.background).flex().items_center().justify_center()
        .text_size(9.5).font_bold().text_color("#ffffff").child(cleanupAfterMerge ? "✓" : ""),
    )
    .child(
      v_flex()
        .flex_1()
        .min_w(0)
        .gap(1)
        .child(div().text_size(11.8).font_medium().text_color(t.foreground).child(
          tr("Remove worktree, branch & agents after merge", "合入后移除 Worktree、分支及对应智能体"),
        ))
        .child(div().whitespace_normal().text_size(10.5).text_color(t.dim).child(detail)),
    );
}
