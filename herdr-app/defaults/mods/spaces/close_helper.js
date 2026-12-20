// Workspace close routing helper for the Spaces sidebar.
// Keeps spaces/main.js under the 48 KiB hard cap.

import { isManagedWorkerWorktreePath } from "./list_model.js";
import { buildTempWorktreeCloseOverlaySpec } from "./temp_worktrees.js";

export function closeSpaceEntry(w, g, mainByRepo, { openOverlay, run, shared } = {}) {
  if (!w?.id) return;
  // `g` is the sidebar's live git knowledge; when it hasn't loaded yet, the
  // published worktree map knows the space is a linked child just as well.
  const wtMap = !g && typeof shared === "function" ? shared("space.worktrees") ?? {} : {};
  const linked = g?.linked ? {
    worktreeName: w.name || g.branch || "",
    worktreeFolder: g.top || w.folder || "",
    worktreeBranch: g.branch && g.branch !== "(detached)" ? g.branch : "",
    mainSpaceId: mainByRepo?.get?.(g.repo)?.id ?? null,
    mainSpaceName: mainByRepo?.get?.(g.repo)?.name || g.name || "",
    mainFolder: g.mainFolder || mainByRepo?.get?.(g.repo)?.folder || "",
    machine: w.machine ?? null,
  } : wtMap[w.id]?.linked ? {
    worktreeName: w.name || wtMap[w.id].branch || "",
    worktreeFolder: wtMap[w.id].worktreeFolder || w.folder || "",
    worktreeBranch: wtMap[w.id].branch || "",
    mainSpaceId: wtMap[w.id].parentSpaceId ?? null,
    mainSpaceName: wtMap[w.id].mainName || "",
    mainFolder: wtMap[w.id].mainFolder || "",
    machine: w.machine ?? wtMap[w.id].machine ?? null,
  } : null;
  if (linked && typeof openOverlay === "function") {
    openOverlay({
      mod: "worktree",
      kind: "dialog",
      key: `wt-close-${w.id}`,
      width: 580,
      height: 540,
      props: {
        action: "close",
        space: w.id,
        worktreeSpaceId: w.id,
        ...linked,
        isSessionWorktree: false,
      },
    });
    return;
  }
  run("space.close", { id: w.id });
}

// A discovered (not-yet-opened) worktree row has no space: its hover × opens the
// close/diff dialog with deletion pre-checked; temp worktrees route to temp mode.
export function openDiscoveredWorktreeClose(wt, { openOverlay, mainSpace = null } = {}) {
  if (!wt?.path || typeof openOverlay !== "function") return;
  if (wt.isTempWorktree || wt.category === "temp" || isManagedWorkerWorktreePath(wt.path)) {
    const spec = buildTempWorktreeCloseOverlaySpec(wt, { mainSpace });
    if (spec) openOverlay(spec);
    return;
  }
  const mainFolder = wt.mainFolder || "";
  const mainSpaceName = mainSpace?.name
    || (mainFolder ? mainFolder.replace(/\\/g, "/").replace(/\/+$/, "").split("/").pop() : "")
    || "";
  openOverlay({
    mod: "worktree",
    kind: "dialog",
    key: `wt-close-${wt.machine ?? "local"}-${wt.path}`,
    width: 580,
    height: 540,
    props: {
      action: "close",
      space: null,
      worktreeSpaceId: null,
      worktreeName: wt.name || "",
      worktreeFolder: wt.path,
      worktreeBranch: wt.detached ? "" : (wt.branch || ""),
      mainSpaceId: mainSpace?.id ?? null,
      mainSpaceName,
      mainFolder,
      machine: wt.machine ?? null,
      isSessionWorktree: false,
      deleteWorktree: true,
      deleteBranch: true,
    },
  });
}

// Renders the hover close button for a space or discovered worktree row.
export function renderSpaceCloseButton(div, svg, { w, g, virtual = false, wt = null, t, tr, onClose }) {
  const tip = virtual
    ? tr("Delete worktree or close workspace", "删除工作树或关闭工作区")
    : g?.linked
      ? tr("Close child workspace", "关闭子工作区")
      : tr("Close workspace", "关闭工作区");
  return div()
    .id(`space-close-${w.id}`)
    .flex_none()
    .p(2)
    .rounded(4)
    .text_color(t.dim)
    .cursor_pointer()
    .hover((s) => s.bg(t.hover).text_color(t.foreground))
    .tooltip(tip)
    .on_mouse_down("left", (_e, cx) => cx?.stop_propagation?.())
    .on_click((_e, cx) => {
      cx?.stop_propagation?.();
      onClose?.(cx);
    })
    .child(svg("mods/pane/close.svg").size(11));
}
