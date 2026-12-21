// Space group header and child worktree sub-header renderers for the Agents sidebar.
// Extracted from agents/main.js to keep the sidebar modular and under file-size ratchets.

import { div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { run, openOverlay, shared } from "herdr";
import { buildWorktreeCloseOverlaySpec, formatWorktreeMergeStatus, summarizeGroupWorktreeMerge, tempWorktreeSubLabel, formatTempWorktreeTooltip } from "./worktree_tree.js";

export function renderSpaceGroupHeader(g, inDevice, {
  t,
  tr,
  byPriority,
  folded,
  rankOfStatus,
  spaceColors,
  spaceMarks,
  allMembers,
  renderStatus,
  onMergeAll,
  onNotify,
  topDivider = false,
  hoveredKey = null,
  onHover = null,
}) {
  const open = !folded.has(g.id);
  const top = allMembers.reduce((m, a) => ((rankOfStatus[a.status] ?? 0) > (rankOfStatus[m] ?? 0) ? a.status : m), null);
  const isSpaceGroup = !byPriority && g.id !== "pinned";
  const rawColor = isSpaceGroup && g.spaceId ? spaceColors[g.spaceId] : null;
  const dotColor = typeof rawColor === "string"
    ? (rawColor.startsWith("#") ? rawColor : (spaceMarks[rawColor] ?? t[rawColor] ?? t.dim))
    : null;
  const key = g.spaceId || g.id;
  // "Merge all" earns a place on the header only when several formal child worktrees share this workspace.
  const formalWorktrees = isSpaceGroup && Array.isArray(g.worktrees)
    ? g.worktrees.filter((wt) => !wt?.isTempWorktree && wt?.category !== "temp")
    : [];
  const mergeAllMeta = formalWorktrees.length >= 2
    ? summarizeGroupWorktreeMerge(g, tr)
    : null;
  const hovered = hoveredKey != null && hoveredKey === key;

  return h_flex()
    .id(g.id)
    .px(inDevice ? 6 : 8)
    .pt(topDivider ? 6 : inDevice ? 4 : 6)
    .h(topDivider ? 32 : inDevice ? 26 : 30)
    .flex_none()
    .gap(5)
    .items_center()
    .text_size(11)
    .font_medium()
    .cursor_pointer()
    .hover((s) => s.text_color(t.foreground))
    // Margin above the border keeps the divider off the previous row; the
    // balanced padding keeps the title centred in the taller divider row.
    .when(topDivider, (el) => el.mt(6).pb(2).border_t(1).border_color(t.border))
    .when(isSpaceGroup && Boolean(g.spaceId), (el) => el.on_mouse_down("right", (_e, cx) => {
      cx.stop_propagation();
      openOverlay({ mod: "menu", kind: "popup", width: 200, height: 260, props: { tab: "space", target: { id: g.spaceId } } });
    }))
    .when(isSpaceGroup && typeof onHover === "function", (el) => el.on_hover((on, cx) => onHover(key, on, cx)))
    .on_click((_e, cx) => {
      open ? folded.add(g.id) : folded.delete(g.id);
      onNotify(cx);
    })
    .child(svg(`mods/workspace-chrome/chevron-${open ? "down" : "right"}.svg`).size(11).flex_none().text_color(t.dim))
    .when(isSpaceGroup && Boolean(dotColor), (el) => el.child(div().size(7).rounded(2).flex_none().bg(dotColor)))
    .when(isSpaceGroup && !dotColor, (el) => el.child(svg("mods/workspace-chrome/folder.svg").size(11).flex_none().text_color(t.dim)))
    .child(div().truncate().text_color(isSpaceGroup ? (open ? t.foreground : t.muted) : (t[g.status] ?? t.dim)).child(g.label))
    .child(div().flex_none().text_size(10.5).text_color(t.dim).child(String(allMembers.length)))
    .child(div().flex_1())
    .when(!open, (el) => el
      .when(!byPriority && top && top !== "idle", (el2) => el2.child(renderStatus(t, { status: top }, true))))
    .when(Boolean(mergeAllMeta), (el) => el.child(
      h_flex()
        .id(`wt-merge-all-${key}`)
        .h(19)
        .px(6)
        .gap(3)
        .flex_none()
        .items_center()
        .rounded(5)
        .bg(mergeAllMeta.needsMerge ? "#f59e0b1f" : t.raised)
        .border_1()
        .border_color(mergeAllMeta.needsMerge ? "#f59e0b55" : t.border)
        .text_size(9.5)
        .font_medium()
        .text_color(mergeAllMeta.needsMerge ? "#f59e0b" : t.muted)
        .cursor_pointer()
        .hover((s) => s.bg(t.selected ?? t.hover).border_color(t.accent ?? t.border).text_color(t.foreground))
        .tooltip(mergeAllMeta.tooltip)
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          onMergeAll(g);
        })
        .child(mergeAllMeta.label),
    ))
    .when(isSpaceGroup && Boolean(g.spaceId) && hovered, (el) => el.child(
      div()
        .id(`close-space-${g.spaceId}`)
        .flex_none()
        .p(2)
        .rounded(4)
        .text_color(t.dim)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .tooltip(tr("Close workspace", "关闭工作区"))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          // A standalone linked worktree space closes through the child-workspace
          // dialog, so its worktree and branch deletion can be chosen just like in
          // the Spaces sidebar; plain workspaces close directly.
          const wt = typeof shared === "function" ? shared("space.worktrees")?.[g.spaceId] : null;
          if (wt?.linked) {
            const spec = buildWorktreeCloseOverlaySpec({
              spaceId: g.spaceId,
              label: g.label,
              worktreeFolder: wt.worktreeFolder,
              branch: wt.branch,
              parentSpaceId: wt.parentSpaceId,
              mainName: wt.mainName,
              mainFolder: wt.mainFolder,
              machine: wt.machine,
            });
            if (spec) {
              openOverlay(spec);
              return;
            }
          }
          run("space.close", { id: g.spaceId });
        })
        .child(svg("mods/pane/close.svg").size(10.5)),
    ));
}

export function renderWorktreeSubHeader(wt, {
  t,
  tr,
  folded,
  rankOfStatus,
  renderStatus,
  onMerge,
  onRemove,
  onClose,
  onNotify,
  hoveredKey = null,
  onHover = null,
}) {
  const isTemp = Boolean(wt.isTempWorktree || wt.category === "temp");
  const open = !folded.has(wt.id);
  const top = wt.members.reduce((m, a) => ((rankOfStatus[a.status] ?? 0) > (rankOfStatus[m] ?? 0) ? a.status : m), null);
  const ms = isTemp ? null : formatWorktreeMergeStatus(wt.mergeStatus, tr);
  const key = wt.spaceId || wt.id;
  const hovered = hoveredKey != null && hoveredKey === key;
  const tempSub = isTemp ? tempWorktreeSubLabel(wt) : "";
  const tempTooltip = isTemp ? formatTempWorktreeTooltip(wt, tr) : "";

  return h_flex()
    .id(wt.id)
    .px(6)
    .h(26)
    .flex_none()
    .gap(5)
    .items_center()
    .rounded(6)
    .text_size(11)
    .font_medium()
    .cursor_pointer()
    .hover((s) => s.bg(t.hover).text_color(t.foreground))
    .when(Boolean(wt.spaceId), (el) => el.on_mouse_down("right", (_e, cx) => {
      cx.stop_propagation();
      openOverlay({ mod: "menu", kind: "popup", width: 200, height: 260, props: { tab: "space", target: { id: wt.spaceId } } });
    }))
    .when(typeof onHover === "function", (el) => el.on_hover((on, cx) => onHover(key, on, cx)))
    .when(Boolean(tempTooltip), (el) => el.tooltip(tempTooltip))
    .on_click((_e, cx) => {
      if (isTemp) {
        const target = (wt.hasLiveSub ? wt.subAgentAddr : null) || wt.mainAgentAddr || null;
        if (target) run("agent.focus", { terminal: target });
        else onClose(wt);
        return;
      }
      open ? folded.add(wt.id) : folded.delete(wt.id);
      onNotify(cx);
    })
    .child(svg("mods/workspace-chrome/branch.svg").size(11.5).flex_none().text_color(isTemp ? "#f59e0b" : (ms?.needsMerge ? ms.color : t.dim)))
    .child(div().flex_initial().min_w(0).truncate().text_color(isTemp ? t.foreground : t.muted).child(wt.label))
    .when(Boolean(tempSub), (el) => el.child(
      div().flex_none().min_w(0).truncate().text_size(10).text_color(t.dim)
        .child(`${tr("sub", "副手")} · ${tempSub}`),
    ))
    .child(div().flex_1())
    .when(isTemp, (el) => el.child(
      div().flex_none().px(4).py(0.5).rounded(3).bg("#f59e0b22").text_size(9.5).font_semibold().text_color("#f59e0b")
        .child(tr("Temp", "临时")),
    ))
    .when(!isTemp && !open, (el) => el
      .child(div().flex_none().text_color(t.dim).child(String(wt.members.length)))
      .when(Boolean(top && top !== "idle"), (el2) => el2.child(renderStatus(t, { status: top }, true)))
      .child(svg("mods/workspace-chrome/chevron-right.svg").size(10.5).flex_none().text_color(t.dim)))
    .when(Boolean(ms), (el) => el.child(
      div().id(`wt-status-${key}`).h(18).px(5).flex().items_center().flex_none().rounded(4)
        .bg(ms.bg).border_1().border_color(ms.border).text_size(9.5).font_semibold().text_color(ms.color)
        .tooltip(ms.tooltip).child(ms.badge),
    ))
    // Merge stays visible while changes are unmerged; once clean it (and the
    // remove/close actions) only appear while the pointer is on the sub-header.
    .when(!isTemp && (Boolean(ms?.needsMerge) || hovered), (el) => el.child(
      h_flex()
        .id(`wt-merge-${key}`)
        .h(20)
        .px(6)
        .gap(3)
        .flex_none()
        .items_center()
        .rounded(5)
        .bg(ms?.needsMerge ? ms.bg : t.raised)
        .border_1()
        .border_color(ms?.needsMerge ? ms.border : t.border)
        .text_size(10)
        .font_medium()
        .text_color(ms?.needsMerge ? ms.color : t.muted)
        .cursor_pointer()
        .hover((s) => s.bg(t.selected ?? t.hover).border_color(t.accent ?? t.border).text_color(t.foreground))
        .tooltip(ms?.tooltip || tr(`Merge "${wt.label}" into ${wt.mainName || "main workspace"}`, `将子 Worktree「${wt.label}」合入到主工作区 ${wt.mainName || ""}`.trim()))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          onMerge(wt);
        })
        .child(tr("Merge", "合入")),
    ))
    .when(!isTemp && typeof onRemove === "function" && hovered, (el) => el.child(
      div()
        .id(`wt-remove-${key}`)
        .flex_none()
        .p(2)
        .rounded(4)
        .text_color(t.dim)
        .cursor_pointer()
        .hover((s) => s.bg("#ef444420").text_color("#ef4444"))
        .tooltip(tr(
          "Remove worktree, local branch & corresponding agents",
          "移除此 Worktree、分支及对应智能体",
        ))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          onRemove(wt);
        })
        .child(svg("mods/files/trash.svg").size(10.5)),
    ))
    .when(hovered, (el) => el.child(
      div()
        .id(`wt-close-${key}`)
        .flex_none()
        .p(2)
        .rounded(4)
        .text_color(t.dim)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .tooltip(isTemp ? tr("Close temporary worktree", "关闭临时工作树") : tr("Close child workspace", "关闭子工作区"))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          onClose(wt);
        })
        .child(svg("mods/pane/close.svg").size(10.5)),
    ));
}

/** Renders a group's child worktrees separated into formal vs sub-agent temporary sections. */
export function renderWorktreeCategoryChildren(group, { t, tr, folded, worktreeHeader, renderGroupBody }) {
  const list = Array.isArray(group?.worktrees) ? group.worktrees : [];
  const formal = list.filter((wt) => !wt?.isTempWorktree && wt?.category !== "temp");
  const temp = list.filter((wt) => Boolean(wt?.isTempWorktree || wt?.category === "temp"));
  const showHeaders = temp.length > 0;
  const catLabel = (isTemp, count) => h_flex()
    .id(`wt-cat-${group.id}-${isTemp ? "temp" : "formal"}`)
    .px(6)
    .h(20)
    .flex_none()
    .gap(5)
    .items_center()
    .text_size(10)
    .font_medium()
    .text_color(isTemp ? "#f59e0b" : t.dim)
    .child(isTemp ? tr("Sub-agent temp worktrees", "副手临时工作树") : tr("Formal worktrees", "正式工作树"))
    .child(div().text_color(t.dim).child(String(count)));
  const renderWt = (wt) => (wt.isTempWorktree || folded.has(wt.id) ? [worktreeHeader(wt)] : [worktreeHeader(wt), renderGroupBody(wt)]);
  return [
    ...(formal.length > 0 ? [...(showHeaders ? [catLabel(false, formal.length)] : []), ...formal.flatMap(renderWt)] : []),
    ...(temp.length > 0 ? [...(showHeaders ? [catLabel(true, temp.length)] : []), ...temp.flatMap(renderWt)] : []),
  ];
}
