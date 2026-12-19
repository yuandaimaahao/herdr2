// Workspace close routing helper for the Spaces sidebar.
// Keeps spaces/main.js under the 48 KiB hard cap.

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
