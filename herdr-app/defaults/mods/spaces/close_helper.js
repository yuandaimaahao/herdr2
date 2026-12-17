// Workspace close routing helper for the Spaces sidebar.
// Keeps spaces/main.js under the 48 KiB hard cap.

export function closeSpaceEntry(w, g, mainByRepo, { openOverlay, run }) {
  if (!w?.id) return;
  if (g?.linked && typeof openOverlay === "function") {
    const parent = mainByRepo?.get?.(g.repo) ?? null;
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
        worktreeName: w.name || g.branch || "",
        worktreeFolder: g.top || w.folder || "",
        worktreeBranch: g.branch && g.branch !== "(detached)" ? g.branch : "",
        mainSpaceId: parent?.id ?? null,
        mainSpaceName: parent?.name || g.name || "",
        mainFolder: g.mainFolder || parent?.folder || "",
        machine: w.machine ?? null,
        isSessionWorktree: false,
      },
    });
    return;
  }
  run("space.close", { id: w.id });
}
