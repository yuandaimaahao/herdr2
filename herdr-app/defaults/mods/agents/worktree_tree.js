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
    return {
      parentSpaceId: parentSpace?.id ?? null,
      parentKey,
      mainName,
      mainFolder: wtOrigin,
      worktreeFolder: wtPath,
      branch: String(rec?.lineage?.worktree_branch || sp?.branch || "").trim(),
      machine: spMachine,
      repo: null,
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
  if (rec?.lineage?.worktree_merged) return null;
  const sp = spaceById?.get(agent?.space) ?? null;
  const machine = spaceMachine(sp)
    ?? (typeof agent?.address === "string" && agent.address.includes("/") ? agent.address.split("/")[0].trim() : null);
  const branch = String(rec?.lineage?.worktree_branch || "").trim();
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
        members,
        _rank: rankOfSpace(spaceId),
      });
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
