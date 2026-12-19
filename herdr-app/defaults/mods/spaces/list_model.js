// Pure model helpers for the spaces list, split out of main.js to keep it under
// the 48 KiB cap: where a space currently is, which paths belong to daemon-managed
// worker worktrees, and the policy that decides when the list may auto-scroll.

// Daemon-owned Pair/Drove isolated worktrees must never appear in the workspace list
// under any circumstances (regardless of labels, restarts, shells, or unbind --keep-sub).
export function isManagedWorkerWorktreePath(path) {
  if (typeof path !== "string" || !path.trim()) return false;
  const segs = path.trim().replace(/\\/g, "/").split("/").filter(Boolean);
  for (let i = 0; i < segs.length; i++) {
    const seg = segs[i];
    if (seg.startsWith("herdr2-wt-")) {
      if (seg.startsWith("herdr2-wt-provider-") || seg.startsWith("herdr2-wt-harness-")) return true;
      if (i >= 1 && (segs[i - 1] === "worktrees" || segs[i - 1] === "explore" || segs[i - 1] === "verify")
        && segs.slice(0, i - 1).some((p) => p === "pair" || p === "drove" || p.includes("herdr2"))) {
        return true;
      }
      if (i >= 2 && segs[i - 2] === "worktrees" && segs.slice(0, i - 2).includes("drove")) return true;
    }
    if (seg.startsWith("drove-") && i >= 1 && segs[i - 1].endsWith(".worktrees")) return true;
  }
  return false;
}

// Where a space is now: its locked folder when an agent is open, else its active tab's focused
// terminal folder, else its first terminal's, else where it was made.
// `ps`: panes(), read once by the caller (each read copies every pane).
export function place(s, ps) {
  if (s.locked && s.folder) return s.folder;
  const nonManaged = (p) => p.cwd && !isManagedWorkerWorktreePath(p.cwd);
  const activeTab = (s.tabs ?? []).find((c) => c.active)?.id;
  if (activeTab) {
    const active = ps.find((p) => p.tab === activeTab && (p.focused || p.tab_focused) && nonManaged(p))
      ?? ps.find((p) => p.tab === activeTab && nonManaged(p));
    if (active?.cwd) return active.cwd;
  }
  const tabs = new Set((s.tabs ?? []).map((c) => c.id));
  const nonManagedCwd = ps.find((p) => tabs.has(p.tab) && nonManaged(p))?.cwd;
  if (nonManagedCwd) return nonManagedCwd;
  if (s.folder) return s.folder;
  if (activeTab) {
    const active = ps.find((p) => p.tab === activeTab && (p.focused || p.tab_focused) && p.cwd)
      ?? ps.find((p) => p.tab === activeTab && p.cwd);
    if (active?.cwd) return active.cwd;
  }
  return ps.find((p) => tabs.has(p.tab) && p.cwd)?.cwd || s.folder;
}

export const where = (s, ps) => JSON.stringify([s.machine ?? null, place(s, ps)]);
export const base = (path) => path.replace(/\/+$/, "").split("/").pop();

// A Pair worker, its reviewer or explorer, and a Drove worker can each hold a
// dedicated space. Any space backed by a daemon-managed Pair/Drove worktree path
// is ALWAYS hidden regardless of labels, snapshot completeness, or extra panes.
// For other dedicated spaces without a managed worktree path, keep the space
// visible if it also holds a regular pane or tab, or once labels are cleared.
export function managedWorkerSpaces(sp, ps, terminalsList) {
  const workers = new Set();
  for (const t of terminalsList ?? []) {
    const labels = t.labels ?? {};
    const role = labels["pair.role"];
    const drove = [labels["drove.worker"], labels["drove.run"]].some(v => typeof v === "string" && v.trim());
    if (role === "sub" || role === "reviewer" || role === "explorer" || drove) workers.add(t.address);
  }
  const workerPanes = new Map();
  for (const p of ps) {
    if (workers.has(p.terminal)) workerPanes.set(p.tab, (workerPanes.get(p.tab) ?? 0) + 1);
  }
  return new Set(sp.filter(s => {
    if (isManagedWorkerWorktreePath(s.folder)) return true;
    if (!s.folder && isManagedWorkerWorktreePath(place(s, ps))) return true;
    return (s.tabs?.length ?? 0) > 0
      && s.tabs.every(tab => tab.panes > 0 && workerPanes.get(tab.id) === tab.panes);
  }).map(s => s.id));
}

// Decides when the spaces list may scroll the active workspace into view. The list
// reveals the active row when the active space changes (or its row is first drawn),
// and after a genuine viewport shrink — but never again once the person has scrolled
// the list themselves (wheel, trackpad, scrollbar), until the active space changes.
// `scroll_to_item` only moves the list when the row is out of view, so revealing a
// visible row is always a no-op.
export class ScrollKeep {
  constructor() {
    this.revealed = null; // the active space id the list was last pointed at
    this.revealedAt = -1; // its row index then; -1 while it has no drawn row
    this.moved = false; // the person scrolled the list since the last reveal
    this.height = 0; // the viewport height seen at the last size change
  }

  // Wheel and trackpad over the list, scrollbar drags, and offset restores land here.
  userMoved() {
    this.moved = true;
  }

  // Pass the active space's id and its row index; answers the index to reveal, or
  // null to leave the list exactly where it is.
  reveal(active, at) {
    if (active !== this.revealed) {
      this.revealed = active;
      this.revealedAt = at;
      this.moved = false;
      return at >= 0 ? at : null;
    }
    const due = !this.moved && this.revealedAt < 0 && at >= 0;
    this.revealedAt = at;
    return due ? at : null;
  }

  // A genuinely smaller viewport (never the first callback, never growth) may have
  // pushed the active row out: reveal it unless the person has scrolled away.
  shrank(height, at) {
    const prev = this.height;
    this.height = height;
    if (prev > 0 && height > 0 && height < prev && !this.moved && at >= 0) return at;
    return null;
  }
}
