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
