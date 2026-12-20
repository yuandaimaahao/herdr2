// Git plumbing shared by the worktree dialogs (create/open/remove/close/merge),
// split out of main.js so the close dialog and the merge flow use one proven
// implementation. Each function runs git through the app's `exec` (locally or on
// the space's machine via `on`) and answers plain results, never assumptions.

import { exec } from "herdr";
import { normalizePath, samePath } from "./merge_model.js";

export async function git(cwd, args, on, timeout) {
  try {
    const r = await exec("git", args, { cwd, on, ...(timeout === undefined ? {} : { timeout }) });
    return { ok: r.code === 0, code: r.code, out: (r.stdout ?? "").trim(), err: (r.stderr ?? r.stdout ?? "").trim() };
  } catch (e) {
    // `herdr.exec` rejects before git runs when `cwd` no longer exists (for example a
    // temporary worktree already removed by `pair unbind --force`) or git can't start.
    // Report it like a failed git run so callers can fall back to the main repo and
    // still finish closing the worktree and its agents.
    return { ok: false, code: -1, out: "", err: String(e?.message ?? e).trim() };
  }
}

// Daemon-owned Pair/Drove isolated worktrees must never be removed or opened from
// these dialogs under any circumstances (regardless of labels, restarts, shells,
// or unbind --keep-sub): their lifecycle belongs to the Pair/Drove machinery.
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

// Locale-independent check for whether a linked worktree has already been removed
// (for example, by daemon-side close-time cleanup or concurrently outside this dialog).
export async function isWorktreeAlreadyRemoved(repoMain, wtTop, on) {
  const list = await git(repoMain, ["worktree", "list", "--porcelain"], on);
  if (!list.ok || !list.out) return false;
  const target = normalizePath(wtTop);
  if (!target) return false;
  let listedCount = 0;
  for (const block of list.out.split(/\r?\n\r?\n+/)) {
    const lines = block.split(/\r?\n/);
    const raw = lines.find((l) => l.startsWith("worktree "))?.slice(9);
    if (!raw) continue;
    listedCount += 1;
    if (samePath(raw, target)) {
      if (lines.some((l) => l.startsWith("prunable"))) {
        const pruned = await git(repoMain, ["worktree", "prune"], on);
        return pruned.ok;
      }
      return false;
    }
  }
  return listedCount > 0;
}

// The submodule repos git keeps for a checkout (nested ones too, checked out
// or not): { name, dir, pinned }. `config` is the args that read its
// .gitmodules; `pinned` is the commit its parent records ("" if none).
async function modules(gitDir, config, on, out = [], parent = "") {
  const keys = await git(gitDir, ["--git-dir", gitDir, "config", ...config, "-z", "--get-regexp", "^submodule\\..*\\.path$"], on);
  if (!keys.ok) return out; // no .gitmodules, or no submodules in it
  // -z: "key\nvalue" records ended by NUL, so names and paths may hold spaces.
  for (const record of keys.out.split("\0").filter(Boolean)) {
    const at = record.indexOf("\n");
    const name = record.slice("submodule.".length, at - ".path".length);
    const dir = `${gitDir}/modules/${name}`;
    if (!(await git(gitDir, ["--git-dir", dir, "rev-parse", "--git-dir"], on)).ok) continue; // never checked out
    const pinned = await git(gitDir, ["--git-dir", gitDir, "rev-parse", `HEAD:${record.slice(at + 1)}`], on);
    // Names are only unique within their parent: nested ones carry its name.
    out.push({ name: parent + name, dir, pinned: pinned.ok ? pinned.out : "" });
    if ((await git(gitDir, ["--git-dir", dir, "cat-file", "-e", "HEAD:.gitmodules"], on)).ok) await modules(dir, ["--blob", "HEAD:.gitmodules"], on, out, `${parent + name}/`);
  }
  return out;
}

// The worktree's submodules, and the names of those with commits that exist
// nowhere else: not on a remote, and not the commit the parent pins (git
// fetches that by hash, so it is often on no remote branch here).
export async function submodules(top, on) {
  const gitDir = await git(top, ["rev-parse", "--absolute-git-dir"], on);
  if (!gitDir.ok) throw new Error(gitDir.err || "git rev-parse failed.");
  const mods = await modules(gitDir.out, ["--file", `${top}/.gitmodules`], on);
  const unpushed = [];
  for (const m of mods) {
    const local = await git(gitDir.out, ["--git-dir", m.dir, "rev-list", "-n1", "--all", "--not", "--remotes", ...(m.pinned ? [m.pinned] : [])], on);
    if (!local.ok) throw new Error(local.err || `Couldn't check submodule ${m.name}.`);
    if (local.out) unpushed.push(m.name);
  }
  return { mods, unpushed };
}

// The repo a folder belongs to: its main checkout and name, and whether
// the folder is itself a linked worktree. null outside git.
export async function repoOf(folder, on) {
  const top = await git(folder, ["rev-parse", "--show-toplevel"], on);
  const common = await git(folder, ["rev-parse", "--path-format=absolute", "--git-common-dir"], on);
  if (!top.ok || !common.ok) return null;
  const main = common.out.endsWith("/.git") ? common.out.slice(0, -5) : common.out;
  return { top: top.out, main, name: main.split("/").pop(), linked: main !== top.out };
}

// Local branch currently checked out in a worktree (if it exists as a ref), else null.
export async function currentBranch(repo, on) {
  const head = await git(repo.top, ["symbolic-ref", "--quiet", "--short", "HEAD"], on);
  if (!head.ok || !head.out) return null;
  const exists = await git(repo.main, ["show-ref", "--verify", "--quiet", `refs/heads/${head.out}`], on);
  return exists.ok ? head.out : null;
}

// True when `branch` has commits not yet merged into the main checkout's HEAD or its upstream.
export async function isBranchUnmerged(repoMain, branch, on) {
  if (!branch) return false;
  const ref = `refs/heads/${branch}`;
  const inHead = await git(repoMain, ["merge-base", "--is-ancestor", ref, "HEAD"], on);
  if (inHead.ok) return false;
  const upstream = await git(repoMain, ["rev-parse", "--verify", "--quiet", `${branch}@{upstream}`], on);
  if (upstream.ok && upstream.out) {
    const inUpstream = await git(repoMain, ["merge-base", "--is-ancestor", ref, upstream.out], on);
    if (inUpstream.ok) return false;
  }
  return true;
}
