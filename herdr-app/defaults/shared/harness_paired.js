// Paired AOSP Harness worktree helpers shared across spaces, worktree dialogs, and tests.
// Pure JS with explicit `execFn` injection so Bun unit tests can import directly without GPUI.

const repoDetectCache = new Map();
const statusCache = new Map();

const REPO_CACHE_TTL_MS = 15_000;

function trimSlash(p) {
  return String(p ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
}

function parseJsonOutput(stdout) {
  const raw = String(stdout ?? "").trim();
  if (!raw) return null;
  try {
    return JSON.parse(raw);
  } catch {}
  const lines = raw.split(/\r?\n/).reverse();
  for (const line of lines) {
    const s = line.trim();
    if (!s.startsWith("{")) continue;
    try {
      return JSON.parse(s);
    } catch {}
  }
  return null;
}

export function clearHarnessPairedCache() {
  repoDetectCache.clear();
  statusCache.clear();
}

/**
 * Pure git-only check for whether `mainFolder` is an AOSP Harness Git repository
 * (tracks `.herdr2/workspace-provider` in HEAD). Returns false for normal Git repos
 * without spawning any non-git executable.
 */
export async function isHarnessRepo(mainFolder, on, execFn) {
  const root = trimSlash(mainFolder);
  if (!root || typeof execFn !== "function") return false;
  const key = JSON.stringify([on ?? null, root]);
  const hit = repoDetectCache.get(key);
  const now = Date.now();
  if (hit && now - hit.at < REPO_CACHE_TTL_MS) return hit.value;
  try {
    const res = await execFn("git", ["cat-file", "-e", "HEAD:.herdr2/workspace-provider"], {
      cwd: root,
      on: on || undefined,
    });
    const value = res?.code === 0;
    repoDetectCache.set(key, { value, at: now });
    return value;
  } catch {
    return false;
  }
}

export async function runHarnessJson(mainFolder, args, on, execFn, timeout = 120_000) {
  const root = trimSlash(mainFolder);
  const bin = `${root}/bin/harness`;
  try {
    const res = await execFn(bin, [...args, "--json"], {
      cwd: root,
      on: on || undefined,
      timeout,
    });
    const data = parseJsonOutput(res?.stdout);
    const ok = res?.code === 0 && (data === null || data.ok !== false);
    const errText =
      (data && typeof data.error === "string" && data.error.trim()) ||
      String(res?.stderr ?? "").trim() ||
      String(res?.stdout ?? "").trim() ||
      `harness ${args[0] ?? ""} failed (exit ${res?.code ?? 1})`;
    return { ok, data, error: ok ? "" : errText };
  } catch (e) {
    return { ok: false, data: null, error: String(e?.message ?? e) };
  }
}

export async function pairedCreate(mainFolder, wtPath, branch, { reuseBranch = false, feature = null } = {}, on, execFn) {
  const args = ["worktree", "paired-create", wtPath, "--branch", branch];
  if (reuseBranch) args.push("--reuse-branch");
  if (feature) args.push("--feature", feature);
  const res = await runHarnessJson(mainFolder, args, on, execFn, 600_000);
  if (res.ok) statusCache.clear();
  return res;
}

export async function pairedStatus(mainFolder, wtTop, on, execFn, { cacheMs = 0 } = {}) {
  const root = trimSlash(mainFolder);
  const wt = trimSlash(wtTop);
  const key = JSON.stringify([on ?? null, root, wt]);
  const now = Date.now();
  if (cacheMs > 0) {
    const hit = statusCache.get(key);
    if (hit && now - hit.at < cacheMs) return hit.value;
  }
  const res = await runHarnessJson(root, ["worktree", "paired-status", wt], on, execFn, 30_000);
  if (cacheMs > 0 && res.ok) {
    statusCache.set(key, { value: res, at: now });
  }
  return res;
}

export async function pairedSync(mainFolder, wtTop, on, execFn) {
  const res = await runHarnessJson(mainFolder, ["worktree", "paired-sync", wtTop], on, execFn, 120_000);
  if (res.ok) statusCache.clear();
  return res;
}

export async function pairedRemove(
  mainFolder,
  wtTop,
  { force = false, deleteBranch = false, safeOnly = false } = {},
  on,
  execFn,
) {
  const args = ["worktree", "paired-remove", wtTop];
  if (force) args.push("--force");
  if (deleteBranch) args.push("--delete-branch");
  if (safeOnly) args.push("--safe-only");
  const res = await runHarnessJson(mainFolder, args, on, execFn, 600_000);
  if (res.ok) statusCache.clear();
  return res;
}

/**
 * Converts `paired-status` JSON output into the sidebar `mergeStatus` contract used by
 * `mods/spaces` and `mods/agents/worktree_tree.js`.
 */
export function mergeStatusFromPaired(pairedData, fallbackParentBranch = "") {
  const combined = pairedData?.combined;
  if (!combined || typeof combined !== "object") return null;
  const dirtyCount = Number(combined.dirty_count ?? combined.dirtyCount ?? 0) || 0;
  const unmergedCommits = Number(combined.unmerged_commits ?? combined.unmergedCommits ?? 0) || 0;
  const synced = pairedData?.synced !== false;
  const state = dirtyCount === 0 && unmergedCommits === 0 && synced ? "merged" : "unmerged";
  return {
    state,
    dirtyCount,
    unmergedCommits,
    parentBranch: String(combined.parent_branch ?? combined.parentBranch ?? fallbackParentBranch ?? ""),
    isPairedHarness: true,
    synced,
    syncIssues: Array.isArray(pairedData?.sync_issues) ? pairedData.sync_issues : [],
  };
}

/**
 * Normalizes `paired-status` JSON output into `summarizeChildWorktreeDiff` input fields
 * so the Close Worktree dialog displays unified Harness + AOSP changes.
 */
export function closeDiffInputsFromPaired(pairedData, fallback = {}) {
  const combined = pairedData?.combined;
  if (!combined || typeof combined !== "object") return null;
  const rawCommits = Array.isArray(combined.commits) ? combined.commits : [];
  const commits = rawCommits
    .map((c) => {
      if (typeof c === "string") {
        const idx = c.indexOf(" ");
        return idx > 0 ? { hash: c.slice(0, idx), subject: c.slice(idx + 1) } : { hash: "", subject: c };
      }
      return {
        hash: String(c?.hash ?? c?.sha ?? "").slice(0, 12),
        subject: String(c?.subject ?? c?.title ?? ""),
      };
    })
    .filter((c) => c.hash || c.subject);
  const rawDirty = Array.isArray(combined.dirty_files ?? combined.dirtyFiles)
    ? (combined.dirty_files ?? combined.dirtyFiles)
    : [];
  const dirtyFiles = rawDirty.map((entry) => {
    if (typeof entry === "string") {
      const m = /^([ MADRCU?!]{1,2})\s+(.*)$/.exec(entry);
      return m ? { code: m[1].trim() || "M", path: m[2] } : { code: "M", path: entry };
    }
    return {
      code: String(entry?.code ?? entry?.status ?? "M"),
      path: String(entry?.path ?? ""),
    };
  }).filter((d) => d.path);
  const rawDiffFiles = Array.isArray(combined.diff_files ?? combined.diffFiles)
    ? (combined.diff_files ?? combined.diffFiles)
    : [];
  const diffFiles = rawDiffFiles.map((f) => {
    if (typeof f === "string") return { path: f, stat: "" };
    return { path: String(f?.path ?? ""), stat: String(f?.stat ?? f?.change ?? "") };
  }).filter((f) => f.path);
  return {
    commits,
    totalCommits: Number(combined.total_commits ?? combined.totalCommits ?? commits.length) || commits.length,
    diffFiles,
    diffSummary: String(combined.diff_summary ?? combined.diffSummary ?? ""),
    dirtyFiles,
    parentBranch: String(combined.parent_branch ?? combined.parentBranch ?? fallback.parentBranch ?? ""),
    wtBranch: String(combined.wt_branch ?? combined.wtBranch ?? fallback.wtBranch ?? ""),
  };
}

/**
 * Extra merge prompt instructions appended when merging a paired AOSP Harness worktree.
 */
export function composePairedMergeExtraNote({ isPairedHarness, mainFolder, worktreeFolder, cleanupAfterMerge, rawExtraNote, isZh }) {
  const extra = String(rawExtraNote ?? "").trim();
  if (!isPairedHarness) return extra;
  const addon = buildPairedHarnessMergeAddon({ mainFolder, worktreeFolder, cleanupAfterMerge, isZh });
  return [addon, extra].filter(Boolean).join("\n\n");
}

export async function enrichMergeGitInfoWithPaired(gitInfo, mainFolder, worktreeFolder, machine, execFn) {
  if (!mainFolder || !worktreeFolder || !(await isHarnessRepo(mainFolder, machine, execFn))) return false;
  const pRes = await pairedStatus(mainFolder, worktreeFolder, machine, execFn);
  const comb = pRes.ok ? pRes.data?.combined : null;
  if (comb && gitInfo) {
    gitInfo.wtDirtyCount = Number(comb.dirty_count ?? comb.dirtyCount ?? gitInfo.wtDirtyCount ?? 0) || 0;
    gitInfo.aheadCount = Number(comb.unmerged_commits ?? comb.unmergedCommits ?? gitInfo.aheadCount ?? 0) || 0;
  }
  return true;
}

export function buildPairedHarnessMergeAddon({ mainFolder, worktreeFolder, cleanupAfterMerge, isZh }) {
  const main = trimSlash(mainFolder);
  const wt = trimSlash(worktreeFolder);
  if (!main || !wt) return "";
  if (isZh) {
    return [
      `AOSP Harness 配对 Worktree 同步要求：`,
      `- 该工作树同时绑定了 Harness Git 仓与对应的 AOSP 子仓 worktree，严禁只合并单侧。`,
      `- 合入前先在主目录运行 \`./bin/harness worktree paired-status "${wt}" --json\` 核对 Harness 与全部 AOSP 子仓的改动与同步状态。`,
      `- 优先在主目录通过 \`./bin/harness worktree paired-merge "${wt}"${cleanupAfterMerge ? " --cleanup --delete-branch" : ""} --json\` 同步合入 Harness 分支与全部关联 AOSP 子仓（若存在未提交改动，先在对应子仓及 Harness worktree 中整理提交后再合入）。`,
      ...(cleanupAfterMerge
        ? [`- 如需手动清理，务必使用 \`./bin/harness worktree paired-remove "${wt}" --delete-branch --json\` 同时清理 AOSP 子仓与 Harness worktree。`]
        : []),
    ].join("\n");
  }
  return [
    `Paired AOSP Harness Worktree Requirements:`,
    `- This worktree pairs the Harness Git repo with matching AOSP sub-repo worktrees. Never merge only one side.`,
    `- Before merging, run \`./bin/harness worktree paired-status "${wt}" --json\` from the main Harness root to inspect both Harness and all paired AOSP repos.`,
    `- Prefer running \`./bin/harness worktree paired-merge "${wt}"${cleanupAfterMerge ? " --cleanup --delete-branch" : ""} --json\` from the main Harness root to merge both Harness and all paired AOSP sub-repos together (commit any uncommitted changes in both sides first).`,
    ...(cleanupAfterMerge
      ? [`- If cleaning up manually, use \`./bin/harness worktree paired-remove "${wt}" --delete-branch --json\` so both AOSP and Harness worktrees are removed together.`]
      : []),
  ].join("\n");
}
