// Pure helpers for closing Pair sub-agent temporary worktrees and formatting
// bound-agent metadata inside WorktreeCloseController. Kept free of GPUI/herdr imports.

import { normalizePath, samePath, folderBaseName, shortAgentId } from "./merge_model.js";

function underPath(child, parent) {
  const nc = normalizePath(child);
  const np = normalizePath(parent);
  return Boolean(nc && np) && (nc === np || nc.startsWith(`${np}/`));
}

function machineOfAddr(addr) {
  const s = String(addr ?? "").trim();
  const idx = s.indexOf("/");
  return idx > 0 ? s.slice(0, idx) : null;
}

function qualifyAddr(raw, refAddr) {
  const r = String(raw ?? "").trim();
  if (!r || r.includes("/")) return r;
  const m = machineOfAddr(refAddr);
  return m ? `${m}/${r}` : r;
}

function displayNameOf(termRec, agentRec, paneRec, addr) {
  const custom = agentRec?.custom_name || termRec?.labels?.["herdr.name"] || paneRec?.custom_name || "";
  const semantic = agentRec?.semantic_title || termRec?.semantic_title || "";
  const prog = agentRec?.program?.name || termRec?.program?.name || agentRec?.app || termRec?.agent || "";
  const rawTitle = agentRec?.title || termRec?.title || "";
  return String(custom || semantic || (rawTitle && rawTitle !== addr ? rawTitle : "") || prog || shortAgentId(addr)).trim();
}

/**
 * Extracts one slim Pair worktree entry matching `worktreeFolder` from `h2 pair worktrees --json`,
 * immediately discarding `uncovered` and other bulky fields.
 */
export function parsePairWorktreeForPath(stdout, worktreeFolder, machine = null) {
  if (!stdout || typeof stdout !== "string" || !worktreeFolder) return null;
  let parsed = null;
  try {
    parsed = JSON.parse(stdout);
  } catch {
    return null;
  }
  const target = normalizePath(worktreeFolder);
  const entries = Array.isArray(parsed?.entries) ? parsed.entries : [];
  for (const e of entries) {
    if (!e || typeof e.path !== "string") continue;
    if (!samePath(e.path, target)) continue;
    const rawMain = typeof e.mainAddr === "string" && e.mainAddr.trim() ? e.mainAddr.trim() : null;
    const rawSub = typeof e.subAddr === "string" && e.subAddr.trim() ? e.subAddr.trim() : null;
    return {
      path: normalizePath(e.path),
      kind: String(e.kind ?? ""),
      state: String(e.state ?? ""),
      mainAddr: rawMain && machine && !rawMain.includes("/") ? `${machine}/${rawMain}` : rawMain,
      subAddr: rawSub && machine && !rawSub.includes("/") ? `${machine}/${rawSub}` : rawSub,
      owner: typeof e.owner === "string" && e.owner.trim() ? normalizePath(e.owner) : null,
      base: typeof e.base === "string" && e.base.trim() ? e.base.trim() : null,
    };
  }
  return null;
}

/**
 * Resolves sub-agent(s), parent/main agent, and the main agent's worktree folder
 * for a Pair temporary worktree (explicitly including `pair.role` sub/reviewer/explorer).
 */
export function resolveTempWorktreeContext({
  worktreeFolder = "",
  machine = null,
  pairEntry = null,
  props = {},
  agentsList = [],
  terminalsList = [],
  panesList = [],
  spacesList = [],
} = {}) {
  const wtPath = normalizePath(worktreeFolder);
  const wantMachine = typeof machine === "string" && machine.trim() ? machine.trim() : null;

  const termByAddr = new Map();
  for (const t of Array.isArray(terminalsList) ? terminalsList : []) {
    if (t?.address) termByAddr.set(t.address, t);
  }
  const agentByAddr = new Map();
  for (const a of Array.isArray(agentsList) ? agentsList : []) {
    if (a?.address) agentByAddr.set(a.address, a);
  }
  const paneByAddr = new Map();
  for (const p of Array.isArray(panesList) ? panesList : []) {
    if (p?.terminal) paneByAddr.set(p.terminal, p);
  }
  const spaceById = new Map();
  for (const s of Array.isArray(spacesList) ? spacesList : []) {
    if (s?.id) spaceById.set(s.id, s);
  }

  const subAgents = [];
  const seen = new Set();
  const pushSub = (raw, fallback = null) => {
    const addr = typeof raw === "string" ? raw.trim() : String(raw?.address ?? "").trim();
    if (!addr || seen.has(addr)) return;
    const tRec = termByAddr.get(addr) ?? null;
    const aRec = agentByAddr.get(addr) ?? null;
    const pRec = paneByAddr.get(addr) ?? null;
    const aMachine = (aRec?.space && spaceById.get(aRec.space)?.machine) || machineOfAddr(addr);
    if (wantMachine !== null && aMachine !== null && aMachine !== wantMachine) return;
    seen.add(addr);
    const isAcp = Boolean(aRec?.acp || tRec?.acp || fallback?.kind === "acp" || /(^|\/)a[0-9a-z]+$/i.test(addr));
    const rawStatus = aRec?.manual_status || aRec?.status || (typeof tRec?.status === "string" ? tRec.status : tRec?.status?.state) || fallback?.status || "idle";
    subAgents.push({
      address: addr,
      shortId: shortAgentId(addr),
      displayName: displayNameOf(tRec, aRec, pRec, addr) || fallback?.displayName || shortAgentId(addr),
      role: String(tRec?.labels?.["pair.role"] || fallback?.role || "sub"),
      kind: isAcp ? "acp" : "cli",
      live: tRec ? tRec.state !== "finished" : (aRec ? true : Boolean(fallback?.live)),
      status: rawStatus,
    });
  };

  for (const s of Array.isArray(props?.subAgents) ? props.subAgents : []) pushSub(s, s);
  if (props?.subAgentAddr) pushSub(props.subAgentAddr);
  if (pairEntry?.subAddr) pushSub(pairEntry.subAddr);

  if (wtPath) {
    for (const t of Array.isArray(terminalsList) ? terminalsList : []) {
      if (!t?.address || t?.labels?.["herdr.trashed"]) continue;
      const role = t.labels?.["pair.role"];
      const isWorker = role === "sub" || role === "reviewer" || role === "explorer"
        || Boolean(t.labels?.["drove.worker"] || t.labels?.["drove.run"]);
      if (!isWorker) continue;
      const pRec = paneByAddr.get(t.address) ?? null;
      const cwd = normalizePath(t.foreground?.cwd || pRec?.cwd || t.cwd || "");
      const recWt = normalizePath(t.lineage?.worktree_path);
      if (underPath(cwd, wtPath) || samePath(recWt, wtPath)) pushSub(t.address);
    }
    for (const a of Array.isArray(agentsList) ? agentsList : []) {
      if (!a?.address || seen.has(a.address)) continue;
      const tRec = termByAddr.get(a.address) ?? null;
      if (tRec?.labels?.["herdr.trashed"]) continue;
      const role = tRec?.labels?.["pair.role"];
      if (role !== "sub" && role !== "reviewer" && role !== "explorer") continue;
      const pRec = paneByAddr.get(a.address) ?? null;
      const cwd = normalizePath(tRec?.foreground?.cwd || pRec?.cwd || tRec?.cwd || a.cwd || "");
      if (underPath(cwd, wtPath)) pushSub(a.address);
    }
  }

  let mainAgentAddr = String(props?.mainAgentAddr || pairEntry?.mainAddr || "").trim() || null;
  if (!mainAgentAddr) {
    for (const s of subAgents) {
      const rawMain = termByAddr.get(s.address)?.labels?.["pair.main"];
      if (rawMain) {
        mainAgentAddr = qualifyAddr(rawMain, s.address);
        break;
      }
    }
  }
  if (!mainAgentAddr) {
    for (const t of Array.isArray(terminalsList) ? terminalsList : []) {
      const rawSub = t?.labels?.["pair.sub"];
      if (!rawSub) continue;
      const qualSub = qualifyAddr(rawSub, t.address);
      if (subAgents.some((s) => s.address === qualSub)) {
        mainAgentAddr = t.address;
        break;
      }
    }
  }

  const mainTerm = mainAgentAddr ? (termByAddr.get(mainAgentAddr) ?? null) : null;
  const mainAgent = mainAgentAddr ? (agentByAddr.get(mainAgentAddr) ?? null) : null;
  const mainPane = mainAgentAddr ? (paneByAddr.get(mainAgentAddr) ?? null) : null;
  const mainSpace = (props?.mainSpaceId && spaceById.get(props.mainSpaceId))
    || (mainAgent?.space && spaceById.get(mainAgent.space))
    || null;

  const propMain = normalizePath(props?.mainFolder || "");
  const resolvedMainFolder = normalizePath(
    pairEntry?.owner
    || (propMain && !samePath(propMain, wtPath) ? propMain : "")
    || mainTerm?.lineage?.worktree_path
    || mainTerm?.foreground?.cwd
    || mainPane?.cwd
    || mainTerm?.cwd
    || mainAgent?.cwd
    || mainSpace?.folder
    || "",
  );
  const matchingSpace = mainSpace ?? (resolvedMainFolder
    ? (Array.isArray(spacesList) ? spacesList : []).find((s) => (
        (typeof s.machine === "string" && s.machine.trim() ? s.machine.trim() : null) === wantMachine
        && samePath(s.folder, resolvedMainFolder)
      )) ?? null
    : null);

  return {
    subAgents,
    mainAgentAddr,
    mainAgentName: mainAgentAddr
      ? displayNameOf(mainTerm, mainAgent, mainPane, mainAgentAddr)
      : String(props?.mainAgentName || "").trim(),
    mainFolder: resolvedMainFolder,
    mainSpaceId: matchingSpace?.id ?? props?.mainSpaceId ?? null,
    mainSpaceName: matchingSpace?.name || String(props?.mainSpaceName || "").trim() || folderBaseName(resolvedMainFolder),
    hasActivePairBinding: Boolean(mainAgentAddr && (pairEntry?.kind === "active" || pairEntry?.kind === "hibernated" || subAgents.some((s) => s.live))),
  };
}

/**
 * Checks whether a temp/child worktree has unmerged commits via `git cherry`.
 * Returns `null` when output has no `+ `/` - ` markers (e.g. empty/unrecognized),
 * otherwise returns the count of `+ ` commits not yet equivalent in parent.
 */
export function countUnmergedCherryCommits(cherryStdout) {
  const lines = String(cherryStdout ?? "")
    .split(/\r?\n/)
    .filter((l) => l.startsWith("+ ") || l.startsWith("- "));
  if (lines.length === 0) return null;
  return lines.filter((l) => l.startsWith("+ ")).length;
}
