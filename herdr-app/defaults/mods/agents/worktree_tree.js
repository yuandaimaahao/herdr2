// Pure worktree hierarchy helpers for the Agents sidebar.
// Keeps zero GPUI / herdr imports so unit tests can import it directly.

export function normalizePath(p) {
  return String(p ?? "")
    .trim()
    .replace(/\\/g, "/")
    .replace(/\/+$/, "");
}

export function samePath(a, b) {
  const na = normalizePath(a);
  const nb = normalizePath(b);
  return Boolean(na) && na === nb;
}

export function folderBaseName(p) {
  const n = normalizePath(p);
  if (!n) return "";
  const parts = n.split("/").filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : n;
}

function spaceMachine(sp) {
  return typeof sp?.machine === "string" && sp.machine.trim() ? sp.machine.trim() : null;
}

function findMainSpaceByFolder(allSpaces, mainFolder, machine, excludeSpaceId = null) {
  const target = normalizePath(mainFolder);
  if (!target) return null;
  for (const sp of Array.isArray(allSpaces) ? allSpaces : []) {
    if (!sp?.id || sp.id === excludeSpaceId) continue;
    if (spaceMachine(sp) !== (machine ?? null)) continue;
    if (samePath(sp.folder, target)) return sp;
  }
  return null;
}


/** Worktree's own display name: branch short name when attached, else directory/entry name. */
export function tempWorktreeLabel(wt, fallbackPath = "") {
  const branch = String(wt?.branch ?? "").trim();
  if (!wt?.detached && branch && branch !== "(detached)") return branch;
  const name = String(wt?.name ?? "").trim();
  if (name) return name;
  return folderBaseName(wt?.path || fallbackPath);
}

/** Secondary sub-agent label for a temp worktree, only when a live sub-agent is bound. */
export function tempWorktreeSubLabel(wt) {
  if (!wt?.subAgentName) return "";
  const hasLive = Boolean(wt.hasLiveSub) || (Array.isArray(wt.subAgents) && wt.subAgents.some((s) => s?.live));
  return hasLive ? String(wt.subAgentName) : "";
}

/** Full tooltip for a temp worktree header: worktree name, path, bound sub-agent and main session. */
export function formatTempWorktreeTooltip(wt, tr = (en) => en) {
  if (!wt) return "";
  const title = wt.label || tempWorktreeLabel(wt) || folderBaseName(wt.worktreeFolder || wt.path || "");
  const lines = [tr(`Temp worktree: ${title}`, `副手临时工作树：${title}`)];
  const path = wt.worktreeFolder || wt.path || "";
  if (path) lines.push(tr(`Path: ${path}`, `路径：${path}`));
  if (wt.subAgentName) lines.push(tr(`Sub-agent: ${wt.subAgentName}`, `副手：${wt.subAgentName}`));
  const main = wt.mainAgentName || wt.mainName || "";
  if (main) lines.push(tr(`Main session: ${main}`, `主会话：${main}`));
  return lines.join("\n");
}

/**
 * Resolves parent-workspace metadata when `spaceId` is a linked child worktree space.
 * Primary source: `shared("space.worktrees")` published by `mods/spaces`.
 * Fallback source: `lineage.worktree_path` + `lineage.worktree_origin` on agents inside the space.
 */
export function resolveSpaceWorktreeMeta(spaceId, { spaceWorktrees, allSpaces, spaceById, members, allByAddr } = {}) {
  const sp = spaceById?.get(spaceId) ?? (Array.isArray(allSpaces) ? allSpaces.find((s) => s?.id === spaceId) : null) ?? null;
  const spMachine = spaceMachine(sp);
  const wtInfo = spaceWorktrees && typeof spaceWorktrees === "object" ? spaceWorktrees[spaceId] : null;
  if (wtInfo?.linked) {
    const machine = (typeof wtInfo.machine === "string" && wtInfo.machine.trim()) ? wtInfo.machine.trim() : spMachine;
    const parentSpace = (wtInfo.parentSpaceId && spaceById?.get(wtInfo.parentSpaceId))
      || findMainSpaceByFolder(allSpaces, wtInfo.mainFolder, machine, spaceId);
    const mainFolder = normalizePath(wtInfo.mainFolder || parentSpace?.folder || "");
    const mainName = parentSpace?.name || wtInfo.mainName || folderBaseName(mainFolder) || "";
    const worktreeFolder = normalizePath(wtInfo.worktreeFolder || sp?.folder || "");
    const branch = String(wtInfo.branch || sp?.branch || "").trim();
    const parentKey = parentSpace?.id
      ? `sp-${parentSpace.id}`
      : `wt-repo:${machine ?? "local"}:${mainFolder || wtInfo.repo || mainName}`;
    return {
      parentSpaceId: parentSpace?.id ?? null,
      parentKey,
      mainName: mainName || folderBaseName(mainFolder) || "Main",
      mainFolder,
      worktreeFolder,
      branch,
      machine,
      repo: wtInfo.repo ?? null,
      mergeStatus: wtInfo.mergeStatus ?? null,
    };
  }

  for (const a of Array.isArray(members) ? members : []) {
    const rec = allByAddr?.get(a?.address);
    const wtPath = normalizePath(rec?.lineage?.worktree_path);
    const wtOrigin = normalizePath(rec?.lineage?.worktree_origin);
    if (!wtPath || !wtOrigin || samePath(wtPath, wtOrigin)) continue;
    // Only classify the whole space as a worktree space when the space's own folder matches
    // the worktree path (or does not match the origin folder).
    const spFolder = normalizePath(sp?.folder);
    if (spFolder && samePath(spFolder, wtOrigin)) continue;
    const parentSpace = findMainSpaceByFolder(allSpaces, wtOrigin, spMachine, spaceId);
    if (!parentSpace && spFolder && !samePath(spFolder, wtPath)) continue;
    const mainName = parentSpace?.name || folderBaseName(wtOrigin) || "Main";
    const parentKey = parentSpace?.id
      ? `sp-${parentSpace.id}`
      : `wt-repo:${spMachine ?? "local"}:${wtOrigin}`;
    const mergeStatus = rec?.lineage?.worktree_merged
      ? { state: "merged", dirtyCount: 0, unmergedCommits: 0, parentBranch: parentSpace?.branch || "" }
      : null;
    return {
      parentSpaceId: parentSpace?.id ?? null,
      parentKey,
      mainName,
      mainFolder: wtOrigin,
      worktreeFolder: wtPath,
      branch: String(rec?.lineage?.worktree_branch || sp?.branch || "").trim(),
      machine: spMachine,
      repo: null,
      mergeStatus,
    };
  }

  return null;
}

/**
 * Resolves session/fork worktree metadata for an agent that shares its parent main space
 * (no separate linked space) while executing in an isolated worktree directory.
 */
export function resolveSessionWorktreeMeta(agent, rec, { spaceById } = {}) {
  const wtPath = normalizePath(rec?.lineage?.worktree_path);
  const wtOrigin = normalizePath(rec?.lineage?.worktree_origin);
  if (!wtPath || !wtOrigin || samePath(wtPath, wtOrigin)) return null;
  const sp = spaceById?.get(agent?.space) ?? null;
  const machine = spaceMachine(sp)
    ?? (typeof agent?.address === "string" && agent.address.includes("/") ? agent.address.split("/")[0].trim() : null);
  const branch = String(rec?.lineage?.worktree_branch || "").trim();
  const mergeStatus = rec?.lineage?.worktree_merged
    ? { state: "merged", dirtyCount: 0, unmergedCommits: 0, parentBranch: sp?.branch || "" }
    : null;
  return {
    id: `wt-session:${wtPath}`,
    spaceId: null,
    parentSpaceId: agent?.space ?? null,
    machine,
    label: branch || folderBaseName(wtPath),
    mainName: sp?.name || agent?.space_name || folderBaseName(wtOrigin) || "Main",
    mainFolder: wtOrigin,
    worktreeFolder: wtPath,
    branch,
    isSessionWorktree: true,
    mergeStatus,
  };
}

/**
 * Resolves merge-dialog launch metadata for any agent inside a child worktree
 * (either a linked worktree space or an in-space session worktree).
 */
export function worktreeMetaForAgent(agent, rec, { spaceWorktrees, allSpaces, spaceById, allByAddr } = {}) {
  if (!agent) return null;
  const spaceMeta = resolveSpaceWorktreeMeta(agent.space, {
    spaceWorktrees,
    allSpaces,
    spaceById,
    members: [agent],
    allByAddr,
  });
  if (spaceMeta) {
    const sp = spaceById?.get(agent.space) ?? null;
    return {
      worktreeSpaceId: agent.space,
      worktreeName: sp?.name || agent.space_name || spaceMeta.branch || folderBaseName(spaceMeta.worktreeFolder),
      worktreeFolder: spaceMeta.worktreeFolder,
      worktreeBranch: spaceMeta.branch,
      mainSpaceId: spaceMeta.parentSpaceId,
      mainSpaceName: spaceMeta.mainName,
      mainFolder: spaceMeta.mainFolder,
      machine: spaceMeta.machine,
      isSessionWorktree: false,
      mergeStatus: spaceMeta.mergeStatus ?? null,
    };
  }
  const sessionMeta = resolveSessionWorktreeMeta(agent, rec, { spaceById });
  if (sessionMeta) {
    return {
      worktreeSpaceId: null,
      worktreeName: sessionMeta.label,
      worktreeFolder: sessionMeta.worktreeFolder,
      worktreeBranch: sessionMeta.branch,
      mainSpaceId: sessionMeta.parentSpaceId,
      mainSpaceName: sessionMeta.mainName,
      mainFolder: sessionMeta.mainFolder,
      machine: sessionMeta.machine,
      isSessionWorktree: true,
      mergeStatus: sessionMeta.mergeStatus ?? null,
    };
  }
  return null;
}

/**
 * Builds the grouped-by-space hierarchy where child worktree spaces (and in-space session
 * worktrees) are mounted directly underneath their parent main workspace.
 *
 * Returns `{ groups, orderedAgents }`.
 */
export function buildGroupedSpaceTree({
  rest,
  allSpaces = [],
  spaceById = new Map(),
  allByAddr = new Map(),
  spaceWorktrees = {},
  discoveredWorktrees = {},
  hasRemote = false,
  machineOf,
  orderComparator,
}) {
  const spaceRank = new Map(allSpaces.map((s, idx) => [s.id, idx]));
  const rankOfSpace = (id) => (spaceRank.has(id) ? spaceRank.get(id) : Number.POSITIVE_INFINITY);

  const byDevice = new Map();
  for (const a of rest) {
    const m = hasRemote ? machineOf(a, spaceById) : null;
    if (!byDevice.has(m)) byDevice.set(m, new Map());
    const bySpace = byDevice.get(m);
    if (!bySpace.has(a.space)) bySpace.set(a.space, []);
    bySpace.get(a.space).push(a);
  }

  const orderedDevices = [...byDevice.keys()].sort((a, b) => {
    if (a === b) return 0;
    if (a === null) return -1;
    if (b === null) return 1;
    return a < b ? -1 : 1;
  });

  const groups = [];
  const orderedAgents = [];

  for (const dev of orderedDevices) {
    const bySpace = byDevice.get(dev);
    const orderedSpaceIds = [...bySpace.keys()].sort((a, b) => rankOfSpace(a) - rankOfSpace(b));

    const parentMap = new Map();
    const devGroups = [];

    const ensureParentGroup = ({ id, spaceId, label, rank, machine }) => {
      let grp = parentMap.get(id);
      if (!grp) {
        grp = {
          id,
          spaceId,
          machine,
          label,
          status: null,
          members: [],
          worktrees: [],
          _rank: rank,
        };
        parentMap.set(id, grp);
        devGroups.push(grp);
      }
      return grp;
    };

    // Pass 1: place non-worktree (main / regular) spaces first so their canonical order is preserved.
    const linkedSpaceEntries = [];
    for (const spaceId of orderedSpaceIds) {
      const members = [...bySpace.get(spaceId)].sort(orderComparator(`sp-${spaceId}`));
      const wtMeta = resolveSpaceWorktreeMeta(spaceId, {
        spaceWorktrees,
        allSpaces,
        spaceById,
        members,
        allByAddr,
      });
      if (wtMeta) {
        linkedSpaceEntries.push({ spaceId, members, wtMeta });
        continue;
      }
      const sp = spaceById.get(spaceId);
      const grp = ensureParentGroup({
        id: `sp-${spaceId}`,
        spaceId,
        label: sp?.name || members[0]?.space_name || "",
        rank: rankOfSpace(spaceId),
        machine: dev,
      });

      // Separate in-space session worktree agents into child worktree sub-nodes under this main space.
      const sessionMap = new Map();
      for (const a of members) {
        const rec = allByAddr.get(a.address);
        const sm = resolveSessionWorktreeMeta(a, rec, { spaceById });
        if (sm) {
          let wtNode = sessionMap.get(sm.id);
          if (!wtNode) {
            wtNode = { ...sm, members: [] };
            sessionMap.set(sm.id, wtNode);
            grp.worktrees.push(wtNode);
          }
          wtNode.members.push(a);
        } else {
          grp.members.push(a);
        }
      }
    }

    // Pass 2: mount linked child worktree spaces underneath their parent main workspace.
    for (const { spaceId, members, wtMeta } of linkedSpaceEntries) {
      const sp = spaceById.get(spaceId);
      const parentSpace = wtMeta.parentSpaceId ? spaceById.get(wtMeta.parentSpaceId) : null;
      const parentRank = wtMeta.parentSpaceId ? rankOfSpace(wtMeta.parentSpaceId) : rankOfSpace(spaceId);
      const parentGrp = ensureParentGroup({
        id: wtMeta.parentKey,
        spaceId: wtMeta.parentSpaceId,
        label: parentSpace?.name || wtMeta.mainName || "",
        rank: parentRank,
        machine: dev,
      });
      parentGrp.worktrees.push({
        id: `sp-${spaceId}`,
        spaceId,
        parentSpaceId: wtMeta.parentSpaceId,
        machine: wtMeta.machine ?? dev,
        label: sp?.name || members[0]?.space_name || wtMeta.branch || folderBaseName(wtMeta.worktreeFolder),
        mainName: parentGrp.label || wtMeta.mainName,
        mainFolder: wtMeta.mainFolder,
        worktreeFolder: wtMeta.worktreeFolder,
        branch: wtMeta.branch,
        isSessionWorktree: false,
        mergeStatus: wtMeta.mergeStatus ?? null,
        members,
        _rank: rankOfSpace(spaceId),
      });
    }

    // Pass 3: mount discovered sub-agent temporary worktrees under their owner (or repo main) workspace.
    if (discoveredWorktrees && typeof discoveredWorktrees === "object") {
      const seenTempPaths = new Set();
      for (const grp of devGroups) {
        for (const wt of grp.worktrees) {
          if (wt.worktreeFolder) seenTempPaths.add(normalizePath(wt.worktreeFolder));
        }
      }
      for (const entries of Object.values(discoveredWorktrees)) {
        for (const wt of Array.isArray(entries) ? entries : []) {
          if (!wt?.isTempWorktree || !wt?.path) continue;
          const wtMachine = typeof wt.machine === "string" && wt.machine.trim() ? wt.machine.trim() : null;
          if (hasRemote && wtMachine !== dev) continue;
          const wtPath = normalizePath(wt.path);
          if (seenTempPaths.has(wtPath)) continue;
          const ownerFolder = normalizePath(wt.mainAgentFolder || wt.mainFolder || "");
          let targetGrp = (wt.mainSpaceId && parentMap.get(`sp-${wt.mainSpaceId}`)) || null;
          if (!targetGrp && ownerFolder) {
            targetGrp = devGroups.find((grp) => {
              const sp = grp.spaceId ? spaceById.get(grp.spaceId) : null;
              return sp && samePath(sp.folder, ownerFolder);
            }) ?? null;
          }
          if (!targetGrp && wt.mainFolder) {
            const mf = normalizePath(wt.mainFolder);
            targetGrp = devGroups.find((grp) => {
              const sp = grp.spaceId ? spaceById.get(grp.spaceId) : null;
              return sp && samePath(sp.folder, mf);
            }) ?? null;
          }
          if (!targetGrp && wt.repo) {
            targetGrp = devGroups.find((grp) => {
              const info = grp.spaceId ? spaceWorktrees?.[grp.spaceId] : null;
              return info?.repo === wt.repo;
            }) ?? null;
          }
          if (!targetGrp) continue;
          seenTempPaths.add(wtPath);
          targetGrp.worktrees.push({
            id: `wt-temp:${wtPath}`,
            spaceId: null,
            parentSpaceId: targetGrp.spaceId ?? wt.mainSpaceId ?? null,
            machine: wtMachine ?? dev,
            label: tempWorktreeLabel(wt, wtPath),
            worktreeName: tempWorktreeLabel(wt, wtPath),
            subAgentName: wt.subAgentName || "",
            mainName: wt.mainSpaceName || targetGrp.label || folderBaseName(ownerFolder) || "Main",
            mainFolder: ownerFolder,
            worktreeFolder: wtPath,
            branch: wt.detached ? "" : String(wt.branch || "").trim(),
            isSessionWorktree: false,
            isTempWorktree: true,
            category: "temp",
            subAgentAddr: wt.subAgentAddr ?? null,
            subAgents: Array.isArray(wt.subAgents) ? wt.subAgents : [],
            mainAgentAddr: wt.mainAgentAddr ?? null,
            mainAgentName: wt.mainAgentName ?? "",
            hasLiveSub: Boolean(wt.hasLiveSub),
            mergeStatus: null,
            members: [],
            _rank: Number.POSITIVE_INFINITY,
          });
        }
      }
    }

    devGroups.sort((a, b) => a._rank - b._rank);
    for (const grp of devGroups) {
      grp.worktrees.sort((a, b) => (a._rank ?? Number.POSITIVE_INFINITY) - (b._rank ?? Number.POSITIVE_INFINITY));
      delete grp._rank;
      for (const wt of grp.worktrees) delete wt._rank;
      groups.push(grp);
      orderedAgents.push(...grp.members);
      for (const wt of grp.worktrees) orderedAgents.push(...wt.members);
    }
  }

  return { groups, orderedAgents };
}

/**
 * Formats a child worktree's merge status relative to its parent workspace branch
 * into badge label, colors, and explanatory tooltip.
 */
export function formatWorktreeMergeStatus(mergeStatus, tr = (en) => en) {
  if (!mergeStatus || (mergeStatus.state !== "merged" && mergeStatus.state !== "unmerged")) {
    return null;
  }
  const parentBranch = String(mergeStatus.parentBranch ?? "").trim();
  const target = parentBranch || tr("parent branch", "上级分支");
  if (mergeStatus.state === "merged") {
    return {
      state: "merged",
      needsMerge: false,
      badge: tr("Merged", "已合入"),
      color: "#22c55e",
      bg: "#22c55e1c",
      border: "#22c55e55",
      tooltip: tr(
        `All changes are already merged into ${target} — no merge needed`,
        `当前修改已全部合入上级分支 ${target}，无需执行合入`,
      ),
    };
  }
  const commits = Math.max(0, Number(mergeStatus.unmergedCommits) || 0);
  const dirty = Math.max(0, Number(mergeStatus.dirtyCount) || 0);
  let badge;
  let tooltip;
  if (commits > 0 && dirty > 0) {
    badge = tr(`Unmerged +${commits}*`, `未合入 +${commits}*`);
    tooltip = tr(
      `${commits} unmerged commit(s) and ${dirty} uncommitted change(s) not yet in ${target} — merge needed`,
      `有 ${commits} 个未合入提交与 ${dirty} 处未提交改动尚未合入上级分支 ${target}，需要执行合入`,
    );
  } else if (commits > 0) {
    badge = tr(`Unmerged +${commits}`, `未合入 +${commits}`);
    tooltip = tr(
      `${commits} commit(s) ahead of ${target} — not yet merged`,
      `领先上级分支 ${target} ${commits} 个提交，尚未合入，请执行合入`,
    );
  } else if (dirty > 0) {
    badge = tr("Unmerged*", "未合入*");
    tooltip = tr(
      `${dirty} uncommitted change(s) in this worktree — not yet merged into ${target}`,
      `子 Worktree 有 ${dirty} 处未提交改动，尚未合入上级分支 ${target}，请先提交或执行合入`,
    );
  } else {
    badge = tr("Unmerged", "未合入");
    tooltip = tr(
      `Changes are not yet merged into ${target}`,
      `当前修改尚未合入上级分支 ${target}，需要执行合入`,
    );
  }
  return {
    state: "unmerged",
    needsMerge: true,
    badge,
    color: "#f59e0b",
    bg: "#f59e0b1f",
    border: "#f59e0b55",
    tooltip,
  };
}

/** Builds the `openOverlay` spec for the Worktree Merge dialog. */
export function buildWorktreeMergeOverlaySpec(wt) {
  if (!wt) return null;
  const key = wt.spaceId || wt.worktreeSpaceId || wt.worktreeFolder || wt.id || "default";
  return {
    mod: "worktree",
    kind: "dialog",
    key: `wt-merge-${key}`,
    width: 580,
    height: 620,
    props: {
      action: "merge",
      worktreeSpaceId: wt.spaceId ?? wt.worktreeSpaceId ?? null,
      worktreeName: wt.label || wt.worktreeName || "",
      worktreeFolder: wt.worktreeFolder || "",
      worktreeBranch: wt.branch || wt.worktreeBranch || "",
      mainSpaceId: wt.parentSpaceId ?? wt.mainSpaceId ?? null,
      mainSpaceName: wt.mainName || wt.mainSpaceName || "",
      mainFolder: wt.mainFolder || "",
      machine: wt.machine ?? null,
      isSessionWorktree: Boolean(wt.isSessionWorktree),
    },
  };
}

/** Builds the `openOverlay` spec for closing a child worktree workspace or Pair temp worktree. */
export function buildWorktreeCloseOverlaySpec(wt) {
  if (!wt) return null;
  const key = wt.spaceId || wt.worktreeSpaceId || wt.worktreeFolder || wt.id || "default";
  const isTemp = Boolean(wt.isTempWorktree || wt.category === "temp");
  return {
    mod: "worktree",
    kind: "dialog",
    key: `wt-close-${isTemp ? "temp-" : ""}${key}`,
    width: 580,
    height: isTemp ? 580 : 540,
    props: {
      action: "close",
      space: wt.spaceId ?? wt.worktreeSpaceId ?? null,
      worktreeSpaceId: wt.spaceId ?? wt.worktreeSpaceId ?? null,
      worktreeName: wt.label || wt.worktreeName || "",
      worktreeFolder: wt.worktreeFolder || "",
      worktreeBranch: wt.branch || wt.worktreeBranch || "",
      mainSpaceId: wt.parentSpaceId ?? wt.mainSpaceId ?? null,
      mainSpaceName: wt.mainName || wt.mainSpaceName || "",
      mainFolder: wt.mainFolder || "",
      machine: wt.machine ?? null,
      isSessionWorktree: Boolean(wt.isSessionWorktree),
      isTempWorktree: isTemp,
      subAgentAddr: wt.subAgentAddr ?? null,
      subAgents: Array.isArray(wt.subAgents) ? wt.subAgents : [],
      mainAgentAddr: wt.mainAgentAddr ?? null,
      mainAgentName: wt.mainAgentName ?? "",
      ...(isTemp ? { deleteWorktree: true, deleteBranch: true } : {}),
    },
  };
}

/** Builds the `openOverlay` spec for removing a child worktree, its local branch, and its agents. */
export function buildWorktreeRemoveOverlaySpec(wt) {
  if (!wt) return null;
  const key = wt.spaceId || wt.worktreeSpaceId || wt.worktreeFolder || wt.id || "default";
  return {
    mod: "worktree",
    kind: "dialog",
    key: `wt-remove-${key}`,
    width: 480,
    props: {
      action: "remove",
      space: wt.spaceId ?? wt.worktreeSpaceId ?? null,
      folder: normalizePath(wt.worktreeFolder || ""),
      machine: wt.machine ?? null,
      deleteBranch: true,
      removeAgents: true,
    },
  };
}

/** Summarizes a main workspace group's formal child worktrees for the "Merge all" action button. */
export function summarizeGroupWorktreeMerge(group, tr = (en) => en) {
  const list = (Array.isArray(group?.worktrees) ? group.worktrees : []).filter((wt) => !wt?.isTempWorktree && wt?.category !== "temp");
  if (list.length === 0) return null;
  const unmerged = list.filter((wt) => wt?.mergeStatus?.state !== "merged").length;
  const mainName = group.label || list[0]?.mainName || tr("main workspace", "主工作区");
  return {
    total: list.length,
    unmerged,
    needsMerge: unmerged > 0,
    label: tr("Merge all", "合入全部"),
    tooltip: unmerged > 0
      ? tr(
          `Merge all ${list.length} worktree(s) (${unmerged} unmerged) into ${mainName}`,
          `一键合入「${mainName}」下全部 ${list.length} 个子 Worktree（${unmerged} 个未合入）`,
        )
      : tr(
          `Merge all ${list.length} worktree(s) into ${mainName}`,
          `一键合入「${mainName}」下全部 ${list.length} 个子 Worktree`,
        ),
  };
}

/** Builds the `openOverlay` spec for batch-merging all formal child worktrees under a main workspace. */
export function buildWorktreeBatchMergeOverlaySpec(group, { spaceById } = {}) {
  const list = (Array.isArray(group?.worktrees) ? group.worktrees : []).filter((wt) => !wt?.isTempWorktree && wt?.category !== "temp");
  if (list.length === 0) return null;
  const first = list[0];
  const mainSpaceId = group.spaceId ?? first.parentSpaceId ?? null;
  const mainSp = mainSpaceId ? (spaceById?.get?.(mainSpaceId) ?? null) : null;
  const mainFolder = normalizePath(mainSp?.folder || first.mainFolder || "");
  const mainSpaceName = mainSp?.name || group.label || first.mainName || folderBaseName(mainFolder) || "";
  const machine = group.machine ?? first.machine ?? null;
  const key = mainSpaceId || mainFolder || group.id || "default";
  return {
    mod: "worktree",
    kind: "dialog",
    key: `wt-merge-all-${key}`,
    width: 580,
    height: 640,
    props: {
      action: "merge",
      mainSpaceId,
      mainSpaceName,
      mainFolder,
      machine,
      worktrees: list.map((wt) => ({
        worktreeSpaceId: wt.spaceId ?? wt.worktreeSpaceId ?? null,
        worktreeName: wt.label || wt.worktreeName || "",
        worktreeFolder: normalizePath(wt.worktreeFolder || ""),
        worktreeBranch: String(wt.branch || wt.worktreeBranch || "").trim(),
        isSessionWorktree: Boolean(wt.isSessionWorktree),
        mergeStatus: wt.mergeStatus ?? null,
      })),
    },
  };
}
