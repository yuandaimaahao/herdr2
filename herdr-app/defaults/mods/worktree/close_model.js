// Pure diff parsing and overlay-spec helpers for closing child worktree workspaces.
// Kept free of GPUI / herdr imports for direct Bun unit testing.

export function normalizePath(p) {
  return String(p ?? "")
    .trim()
    .replace(/\\/g, "/")
    .replace(/\/+$/, "");
}

export function folderBaseName(p) {
  const n = normalizePath(p);
  if (!n) return "";
  const parts = n.split("/").filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : n;
}

const PORCELAIN_RE = /^([ MADRCU?!]{2}) (.+)$/;

/** Parses `git status --porcelain` lines into structured dirty file records. */
export function parsePorcelainFiles(stdout) {
  const out = [];
  for (const raw of String(stdout ?? "").split(/\r?\n/)) {
    const m = PORCELAIN_RE.exec(raw);
    if (!m) continue;
    const code = m[1].trim() || "M";
    const path = m[2].trim();
    if (!path) continue;
    let kind = "modified";
    if (code === "??") kind = "untracked";
    else if (code.includes("D")) kind = "deleted";
    else if (code.includes("A")) kind = "added";
    else if (code.includes("R")) kind = "renamed";
    out.push({ code, path, kind });
  }
  return out;
}

/** Parses `git log --format=%h%x09%s` into commit summary objects. */
export function parseAheadCommits(stdout) {
  const out = [];
  for (const raw of String(stdout ?? "").split(/\r?\n/)) {
    const line = raw.trim();
    if (!line) continue;
    const tab = line.indexOf("\t");
    if (tab > 0) {
      out.push({ sha: line.slice(0, tab).trim(), subject: line.slice(tab + 1).trim() });
    } else {
      const sp = line.indexOf(" ");
      if (sp > 0) out.push({ sha: line.slice(0, sp).trim(), subject: line.slice(sp + 1).trim() });
    }
  }
  return out;
}

/** Parses `git diff --stat` into per-file change rows and the summary line. */
export function parseDiffStat(stdout) {
  const files = [];
  let summary = "";
  const lines = String(stdout ?? "").split(/\r?\n/).map((l) => l.trimEnd()).filter(Boolean);
  for (const line of lines) {
    const pipe = line.lastIndexOf("|");
    if (pipe > 0) {
      const path = line.slice(0, pipe).trim();
      const changes = line.slice(pipe + 1).trim();
      if (path) files.push({ path, changes });
    } else if (/\bfiles?\s+changed\b/i.test(line)) {
      summary = line.trim();
    }
  }
  return { files, summary };
}

/** Summarizes differences between a child worktree and its parent checkout. */
export function summarizeChildWorktreeDiff({
  commits = [],
  totalCommits = null,
  diffFiles = [],
  diffSummary = "",
  dirtyFiles = [],
  parentBranch = "",
  wtBranch = "",
} = {}) {
  const commitList = Array.isArray(commits) ? commits : [];
  const fileList = Array.isArray(diffFiles) ? diffFiles : [];
  const dirtyList = Array.isArray(dirtyFiles) ? dirtyFiles : [];
  const commitCount = typeof totalCommits === "number" && Number.isFinite(totalCommits)
    ? Math.max(totalCommits, commitList.length)
    : commitList.length;
  const dirtyCount = dirtyList.length;
  const changedFileCount = fileList.length;
  const hasDiff = commitCount > 0 || dirtyCount > 0 || changedFileCount > 0;
  return {
    hasDiff,
    commitCount,
    dirtyCount,
    changedFileCount,
    parentBranch: String(parentBranch ?? "").trim(),
    wtBranch: String(wtBranch ?? "").trim(),
    commits: commitList,
    diffFiles: fileList,
    diffSummary: String(diffSummary ?? "").trim(),
    dirtyFiles: dirtyList,
  };
}

/** Builds the `openOverlay` spec for the child-workspace close + diff confirmation dialog. */
export function buildChildCloseOverlaySpec(wt) {
  if (!wt) return null;
  const key = wt.spaceId || wt.worktreeSpaceId || wt.worktreeFolder || wt.id || "default";
  return {
    mod: "worktree",
    kind: "dialog",
    key: `wt-close-${key}`,
    width: 580,
    height: 540,
    props: {
      action: "close",
      space: wt.spaceId ?? wt.worktreeSpaceId ?? wt.space ?? null,
      worktreeSpaceId: wt.spaceId ?? wt.worktreeSpaceId ?? wt.space ?? null,
      worktreeName: wt.label || wt.worktreeName || wt.name || "",
      worktreeFolder: normalizePath(wt.worktreeFolder || wt.folder || ""),
      worktreeBranch: String(wt.branch || wt.worktreeBranch || "").trim(),
      mainSpaceId: wt.parentSpaceId ?? wt.mainSpaceId ?? null,
      mainSpaceName: wt.mainName || wt.mainSpaceName || "",
      mainFolder: normalizePath(wt.mainFolder || ""),
      machine: wt.machine ?? null,
      isSessionWorktree: Boolean(wt.isSessionWorktree),
    },
  };
}

/** Builds the `openOverlay` spec to jump from "Merge & Close Workspace" into the Merge dialog with cleanup pre-checked. */
export function buildMergeAndCloseOverlaySpec(wt) {
  if (!wt) return null;
  const key = wt.worktreeSpaceId || wt.spaceId || wt.worktreeFolder || "default";
  return {
    mod: "worktree",
    kind: "dialog",
    key: `wt-merge-${key}`,
    width: 580,
    height: 620,
    props: {
      action: "merge",
      worktreeSpaceId: wt.worktreeSpaceId ?? wt.spaceId ?? null,
      worktreeName: wt.worktreeName || wt.label || "",
      worktreeFolder: normalizePath(wt.worktreeFolder || ""),
      worktreeBranch: String(wt.worktreeBranch || wt.branch || "").trim(),
      mainSpaceId: wt.mainSpaceId ?? wt.parentSpaceId ?? null,
      mainSpaceName: wt.mainSpaceName || wt.mainName || "",
      mainFolder: normalizePath(wt.mainFolder || ""),
      machine: wt.machine ?? null,
      isSessionWorktree: Boolean(wt.isSessionWorktree),
      isTempWorktree: Boolean(wt.isTempWorktree),
      preferredTargetAgent: wt.preferredTargetAgent ?? wt.mainAgentAddr ?? null,
      mainAgentAddr: wt.mainAgentAddr ?? null,
      subAgents: Array.isArray(wt.subAgents) ? wt.subAgents : [],
      wtHeadCommit: String(wt.wtHeadCommit ?? "").trim(),
      cleanupAfterMerge: true,
    },
  };
}

/** The confirm button's label for a close dialog, reflecting the chosen deletion options. */
export function closeActionLabel({
  deleteWorktree = false,
  deleteBranch = false,
  hasOpenSpace = false,
  isSessionWorktree = false,
  isTempWorktree = false,
  hasDiff = false,
} = {}, tr = (en) => en) {
  if (isTempWorktree) {
    if (!deleteWorktree) return hasDiff ? tr("Close Without Merging", "仅关闭并解绑") : tr("Close & Unbind", "关闭并解绑");
    if (deleteBranch) return tr("Close & Delete Temp Worktree + Branch", "关闭并删除临时工作树和分支");
    return tr("Close & Delete Temp Worktree", "关闭并删除临时工作树");
  }
  if (!deleteWorktree) return hasDiff ? tr("Close Without Merging", "仅关闭工作区") : tr("Close Workspace", "关闭工作区");
  const justDelete = !hasOpenSpace && !isSessionWorktree;
  if (deleteBranch) return justDelete ? tr("Delete Worktree & Branch", "删除 Worktree 和分支") : tr("Close & Delete Worktree + Branch", "关闭并删除 Worktree 和分支");
  return justDelete ? tr("Delete Worktree", "删除 Worktree") : tr("Close & Delete Worktree", "关闭并删除 Worktree");
}
