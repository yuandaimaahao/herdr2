// Pure helpers for discovering git worktrees of open repositories and merging
// them into the Spaces sidebar as virtual rows (no Herdr space id yet). Kept
// free of GPUI/herdr imports so the logic is directly unit-testable.

import { base, isManagedWorkerWorktreePath, place } from "./list_model.js";
import { groupDiscoveredWorktreesByCategory, tempWorktreeDisplayName } from "./temp_worktrees.js";

export function normPath(p) {
  return String(p ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
}

export function samePath(a, b) {
  const na = normPath(a);
  const nb = normPath(b);
  return Boolean(na) && na === nb;
}

// Parses `git worktree list --porcelain` for one repository into its linked
// worktrees, leaving out the main checkout and classifying Pair/Drove temp
// worktrees (`category: "temp"`, `isTempWorktree: true`) vs formal worktrees.
export function parseWorktreeListPorcelain(stdout, { mainFolder = "", repo = "", machine = null } = {}) {
  const main = normPath(mainFolder);
  const blocks = String(stdout ?? "").split(/\r?\n\r?\n+/).map((b) => b.trim()).filter(Boolean);
  const out = [];
  blocks.forEach((block, index) => {
    const lines = block.split(/\r?\n/);
    const path = lines.find((l) => l.startsWith("worktree "))?.slice(9).trim() ?? "";
    if (!path) return;
    if (lines.some((l) => l === "bare" || l.startsWith("prunable"))) return;
    // The main checkout is always the first block; drop it by path too in case
    // the listing was sliced or reordered.
    if (index === 0 || samePath(path, main)) return;
    const isTemp = isManagedWorkerWorktreePath(path);
    const branchLine = lines.find((l) => l.startsWith("branch "));
    const branch = branchLine ? branchLine.slice(7).trim().replace(/^refs\/heads\//, "") : "";
    out.push({
      path: normPath(path),
      branch: branch || "(detached)",
      detached: !branch,
      name: base(normPath(path)),
      mainFolder: main,
      repo,
      machine: machine ?? null,
      category: isTemp ? "temp" : "formal",
      isTempWorktree: isTemp,
    });
  });
  return out;
}

// Stable order so newly discovered rows never jitter between renders.
export function sortWorktreeEntries(entries) {
  return [...(entries ?? [])].sort((a, b) => (
    a.name < b.name ? -1 : a.name > b.name ? 1
      : a.path < b.path ? -1 : a.path > b.path ? 1 : 0
  ));
}

// A virtual row draws like a linked worktree child but has no Herdr space: its
// pseudo-space carries a stable id derived from machine + path for GPUI keys.
export function virtualWorktreeRow(wt, repo) {
  const isTemp = Boolean(wt.isTempWorktree || wt.category === "temp" || isManagedWorkerWorktreePath(wt.path));
  const id = `wt:${isTemp ? "temp:" : ""}${wt.machine ?? "local"}:${wt.path}`;
  return {
    virtual: true,
    wt: { ...wt, category: isTemp ? "temp" : "formal", isTempWorktree: isTemp },
    i: -1,
    w: {
      id,
      name: isTemp ? (tempWorktreeDisplayName(wt) || wt.name) : wt.name,
      folder: wt.path,
      machine: wt.machine ?? null,
      active: false,
      tabs: [],
    },
    g: {
      name: base(wt.mainAgentFolder || wt.mainFolder || ""),
      branch: isTemp && wt.detached ? "" : wt.branch,
      top: wt.path,
      mainFolder: wt.mainAgentFolder || wt.mainFolder,
      repo,
      linked: true,
      isTempWorktree: isTemp,
      category: isTemp ? "temp" : "formal",
      ahead: 0,
      behind: 0,
      mergeStatus: null,
    },
  };
}

const openKey = (machine, path) => `${machine ?? ""}|${normPath(path)}`;

// Merges open worktree spaces (nested under their repo's main checkout) with the
// discovered worktree rows of those repos (both formal and sub-agent temp).
export function mergeWorktreeRows(list, mainByRepo, extraByRepo, ps) {
  const mains = new Set(mainByRepo.keys());
  const nested = (r) => Boolean(r.g?.linked) && mains.has(r.g.repo)
    && (mainByRepo.get(r.g.repo)?.machine ?? null) === (r.w.machine ?? null);

  const seenOpen = new Set();
  for (const r of list) {
    const m = r.w.machine ?? null;
    if (r.g?.top) seenOpen.add(openKey(m, r.g.top));
    const at = place(r.w, ps);
    if (at) seenOpen.add(openKey(m, at));
    if (r.w.folder) seenOpen.add(openKey(m, r.w.folder));
  }
  const seenVirtual = new Set();
  const virtualByRepo = new Map();
  for (const [repo, entries] of Object.entries(extraByRepo ?? {})) {
    const rows = [];
    for (const wt of sortWorktreeEntries(entries)) {
      const k = openKey(wt.machine ?? null, wt.path);
      if (seenOpen.has(k) || seenVirtual.has(k)) continue;
      seenVirtual.add(k);
      rows.push(virtualWorktreeRow(wt, repo));
    }
    if (rows.length) virtualByRepo.set(repo, rows);
  }

  const out = [];
  const consumed = new Set();
  const placed = new Set();
  const pushParent = (r, children) => {
    const childCount = children.filter((c) => !c.categoryHeader).length;
    const hasActiveChild = children.some((c) => !c.categoryHeader && Boolean(c.w?.active));
    out.push({ ...r, tree: null, childCount, hasActiveChild });
    if (children.length) out.push(...children.map((c) => ({ ...c, parentSpaceId: r.w.id })));
  };
  for (const r of list) {
    if (consumed.has(r) || nested(r)) continue;
    const repo = r.g?.repo ?? null;
    const rowMachine = r.w.machine ?? null;
    const placeKey = `${rowMachine ?? ""}|${repo}`;
    if (r.g && !r.g.linked && repo && !placed.has(placeKey)) {
      placed.add(placeKey);
      const kids = list.filter((k) => nested(k) && k.g?.repo === repo && (k.w.machine ?? null) === rowMachine);
      kids.forEach((k) => consumed.add(k));
      const virtuals = (virtualByRepo.get(repo) ?? []).filter((v) => (v.w.machine ?? null) === rowMachine);
      pushParent(r, groupDiscoveredWorktreesByCategory(repo, [...kids, ...virtuals], { machine: rowMachine }));
      continue;
    }
    if (r.g?.linked && repo && !mains.has(repo)) {
      const extra = (virtualByRepo.get(repo) ?? []).filter((v) => (v.w.machine ?? null) === rowMachine);
      if (!extra.length) {
        pushParent(r, []);
        continue;
      }
      const later = list.filter((k) => k !== r && !consumed.has(k) && k.g?.linked && k.g.repo === repo && (k.w.machine ?? null) === rowMachine);
      later.forEach((k) => consumed.add(k));
      pushParent(r, groupDiscoveredWorktreesByCategory(repo, [...later, ...extra], { machine: rowMachine }));
      continue;
    }
    pushParent(r, []);
  }
  return out;
}

const PORCELAIN_RE = /^[ MADRCU?!]{2} /;
const SHA_RE = /^[0-9a-f]{7,64}$/i;

// Checks whether a linked worktree's working tree and commits are already merged
// into its parent checkout's current branch (`HEAD`), keeping concurrency <= 2
// per space. `execFn`/`bothFn` are the app's exec and the paired-run helper.
export async function probeMergeStatus(execFn, bothFn, top, mainFolder, on) {
  try {
    const [wtStatus, parentBranchRes] = await bothFn(
      execFn("git", ["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain"], { cwd: top, on }),
      execFn("git", ["symbolic-ref", "--short", "-q", "HEAD"], { cwd: mainFolder, on }),
    );
    const [parentHeadRes, wtHeadRes] = await bothFn(
      execFn("git", ["rev-parse", "--verify", "-q", "HEAD"], { cwd: mainFolder, on }),
      execFn("git", ["rev-parse", "--verify", "-q", "HEAD"], { cwd: top, on }),
    );
    const dirtyCount = wtStatus.code === 0
      ? wtStatus.stdout.split("\n").filter((l) => PORCELAIN_RE.test(l)).length
      : null;
    const parentBranch = parentBranchRes.code === 0 ? parentBranchRes.stdout.trim() : "";
    const parentHead = parentHeadRes.code === 0 ? parentHeadRes.stdout.trim() : "";
    const wtHead = wtHeadRes.code === 0 ? wtHeadRes.stdout.trim() : "";
    if (!SHA_RE.test(parentHead) || !SHA_RE.test(wtHead)) {
      if (typeof dirtyCount === "number" && dirtyCount > 0) {
        return { state: "unmerged", dirtyCount, unmergedCommits: 0, parentBranch };
      }
      return null;
    }
    let unmergedCommits = 0;
    if (parentHead !== wtHead) {
      const countRes = await execFn("git", ["rev-list", "--count", `${parentHead}..${wtHead}`], { cwd: mainFolder, on });
      if (countRes.code !== 0 || !/^\d+$/.test(countRes.stdout.trim())) return null;
      const ahead = Number.parseInt(countRes.stdout.trim(), 10);
      unmergedCommits = ahead;
      if (ahead > 0 && ahead <= 50) {
        const cherryRes = await execFn("git", ["cherry", parentHead, wtHead], { cwd: mainFolder, on });
        if (cherryRes.code === 0) {
          unmergedCommits = cherryRes.stdout.split("\n").filter((l) => l.startsWith("+ ")).length;
        }
      }
    }
    const dirty = typeof dirtyCount === "number" ? dirtyCount : 0;
    const state = dirty === 0 && unmergedCommits === 0 ? "merged" : "unmerged";
    return { state, dirtyCount: dirty, unmergedCommits, parentBranch };
  } catch {
    return null;
  }
}
