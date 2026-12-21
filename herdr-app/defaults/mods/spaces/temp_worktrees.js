// Pure helpers for classifying, enriching, caching, and grouping sub-agent
// temporary worktrees vs formal worktrees in the Spaces sidebar.
// Kept free of GPUI / herdr imports for direct Bun unit testing.

import { isManagedWorkerWorktreePath } from "./list_model.js";

function normPath(p) {
  return String(p ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
}

function samePath(a, b) {
  const na = normPath(a);
  const nb = normPath(b);
  return Boolean(na) && na === nb;
}

function underPath(child, parent) {
  const nc = normPath(child);
  const np = normPath(parent);
  return Boolean(nc && np) && (nc === np || nc.startsWith(`${np}/`));
}

function shortId(addr) {
  const s = String(addr ?? "").trim();
  const idx = s.lastIndexOf("/");
  return idx >= 0 ? s.slice(idx + 1) : s;
}

function baseName(p) {
  const n = normPath(p);
  if (!n) return "";
  const parts = n.split("/").filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : n;
}

function machineOfAddr(addr) {
  const s = String(addr ?? "").trim();
  const idx = s.indexOf("/");
  return idx > 0 ? s.slice(0, idx) : null;
}

function displayNameOf(rec, agentRec, paneRec) {
  const custom = agentRec?.custom_name || rec?.labels?.["herdr.name"] || paneRec?.custom_name || "";
  const semantic = agentRec?.semantic_title || rec?.semantic_title || "";
  const prog = agentRec?.program?.name || rec?.program?.name || agentRec?.app || rec?.agent || "";
  const rawTitle = agentRec?.title || rec?.title || "";
  const addr = agentRec?.address || rec?.address || "";
  return String(custom || semantic || (rawTitle && rawTitle !== addr ? rawTitle : "") || prog || shortId(addr)).trim();
}


/** Worktree's own display name: branch short name when attached, else directory/entry name. */
export function tempWorktreeDisplayName(wt, fallbackPath = "") {
  const branch = String(wt?.branch ?? "").trim();
  if (!wt?.detached && branch && branch !== "(detached)") return branch;
  const name = String(wt?.name ?? "").trim();
  if (name) return name;
  return baseName(wt?.path || fallbackPath);
}

/** Secondary sub-agent label for a temp worktree, only when a live sub-agent is bound. */
export function tempWorktreeSubLabel(wt) {
  if (!wt?.subAgentName) return "";
  const hasLive = Boolean(wt.hasLiveSub) || (Array.isArray(wt.subAgents) && wt.subAgents.some((s) => s?.live));
  return hasLive ? String(wt.subAgentName) : "";
}

/** Full tooltip for a temp worktree row: worktree name, path, bound sub-agent and main session. */
export function formatTempWorktreeTooltip(wt, tr = (en) => en) {
  if (!wt) return "";
  const title = tempWorktreeDisplayName(wt) || baseName(wt.path);
  const lines = [tr(`Temp worktree: ${title}`, `副手临时工作树：${title}`)];
  if (wt.path) lines.push(tr(`Path: ${wt.path}`, `路径：${wt.path}`));
  if (wt.subAgentName) lines.push(tr(`Sub-agent: ${wt.subAgentName}`, `副手：${wt.subAgentName}`));
  const main = wt.mainAgentName || wt.mainSpaceName || "";
  if (main) lines.push(tr(`Main session: ${main}`, `主会话：${main}`));
  return lines.join("\n");
}

export function isSubAgentTempWorktreePath(path) {
  return isManagedWorkerWorktreePath(path);
}

/**
 * Parses `h2 pair worktrees --json` output into slim metadata records,
 * discarding large `uncovered` / `recoveryRefs` / `fingerprint` fields immediately.
 */
export function parsePairWorktreesJson(stdout, machine = null) {
  if (!stdout || typeof stdout !== "string") return [];
  let parsed = null;
  try {
    parsed = JSON.parse(stdout);
  } catch {
    return [];
  }
  const entries = Array.isArray(parsed?.entries) ? parsed.entries : [];
  return entries
    .filter((e) => e && typeof e.path === "string" && e.path.trim())
    .map((e) => ({
      path: normPath(e.path),
      kind: String(e.kind ?? ""),
      state: String(e.state ?? ""),
      mainAddr: typeof e.mainAddr === "string" && e.mainAddr.trim() ? e.mainAddr.trim() : null,
      subAddr: typeof e.subAddr === "string" && e.subAddr.trim() ? e.subAddr.trim() : null,
      owner: typeof e.owner === "string" && e.owner.trim() ? normPath(e.owner) : null,
      base: typeof e.base === "string" && e.base.trim() ? e.base.trim() : null,
      reason: typeof e.reason === "string" && e.reason.trim() ? e.reason.trim() : null,
      legacyPath: Boolean(e.legacyPath),
      machine: machine ?? null,
    }));
}

function qualifyPairAddr(raw, refAddr) {
  const r = String(raw ?? "").trim();
  if (!r || r.includes("/")) return r;
  const m = machineOfAddr(refAddr);
  return m ? `${m}/${r}` : r;
}

/**
 * Enriches discovered worktree entries with category ("formal" | "temp") and,
 * for temp worktrees, live Pair sub-agent / main-agent / owner-worktree bindings.
 */
export function enrichDiscoveredWorktrees(entries, {
  pairEntries = [],
  agentsList = [],
  terminalsList = [],
  panesList = [],
  spacesList = [],
  mainFolder = "",
} = {}) {
  const pairByPath = new Map();
  for (const pe of Array.isArray(pairEntries) ? pairEntries : []) {
    if (pe?.path) pairByPath.set(`${pe.machine ?? ""}|${normPath(pe.path)}`, pe);
  }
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

  return (Array.isArray(entries) ? entries : []).map((wt) => {
    const wtPath = normPath(wt.path);
    const isTemp = Boolean(wt.isTempWorktree) || wt.category === "temp" || isManagedWorkerWorktreePath(wtPath);
    if (!isTemp) {
      return {
        ...wt,
        path: wtPath,
        category: "formal",
        isTempWorktree: false,
      };
    }

    const pe = pairByPath.get(`${wt.machine ?? ""}|${wtPath}`) ?? null;
    const subAgents = [];
    const seenSub = new Set();

    const addSub = (addr, rec = null, ag = null) => {
      if (!addr || seenSub.has(addr)) return;
      seenSub.add(addr);
      const tRec = rec ?? termByAddr.get(addr) ?? null;
      const aRec = ag ?? agentByAddr.get(addr) ?? null;
      const pRec = paneByAddr.get(addr) ?? null;
      const role = String(tRec?.labels?.["pair.role"] || "sub");
      subAgents.push({
        address: addr,
        shortId: shortId(addr),
        displayName: displayNameOf(tRec, aRec, pRec),
        role,
        kind: (aRec?.acp || tRec?.acp || /(^|\/)a[0-9a-z]+$/i.test(addr)) ? "acp" : "cli",
        live: tRec ? tRec.state !== "finished" : Boolean(aRec),
        status: aRec?.manual_status || aRec?.status || (typeof tRec?.status === "string" ? tRec.status : tRec?.status?.state) || "idle",
      });
    };

    if (pe?.subAddr) {
      const qualSub = pe.machine && !pe.subAddr.includes("/") ? `${pe.machine}/${pe.subAddr}` : pe.subAddr;
      addSub(qualSub);
    }

    for (const t of Array.isArray(terminalsList) ? terminalsList : []) {
      if (!t?.address || t?.labels?.["herdr.trashed"]) continue;
      const role = t.labels?.["pair.role"];
      const isWorker = role === "sub" || role === "reviewer" || role === "explorer"
        || Boolean(t.labels?.["drove.worker"] || t.labels?.["drove.run"]);
      if (!isWorker) continue;
      const pRec = paneByAddr.get(t.address) ?? null;
      const cwd = normPath(t.foreground?.cwd || pRec?.cwd || t.cwd || "");
      const recWt = normPath(t.lineage?.worktree_path);
      if (underPath(cwd, wtPath) || samePath(recWt, wtPath)) {
        addSub(t.address, t, agentByAddr.get(t.address) ?? null);
      }
    }

    for (const a of Array.isArray(agentsList) ? agentsList : []) {
      if (!a?.address || seenSub.has(a.address)) continue;
      const tRec = termByAddr.get(a.address) ?? null;
      if (tRec?.labels?.["herdr.trashed"]) continue;
      const role = tRec?.labels?.["pair.role"];
      if (role !== "sub" && role !== "reviewer" && role !== "explorer") continue;
      const pRec = paneByAddr.get(a.address) ?? null;
      const cwd = normPath(tRec?.foreground?.cwd || pRec?.cwd || tRec?.cwd || a.cwd || "");
      if (underPath(cwd, wtPath)) addSub(a.address, tRec, a);
    }

    let mainAddr = pe?.mainAddr
      ? (pe.machine && !pe.mainAddr.includes("/") ? `${pe.machine}/${pe.mainAddr}` : pe.mainAddr)
      : null;
    if (!mainAddr) {
      for (const s of subAgents) {
        const rawMain = termByAddr.get(s.address)?.labels?.["pair.main"];
        if (rawMain) {
          mainAddr = qualifyPairAddr(rawMain, s.address);
          break;
        }
      }
    }
    if (!mainAddr) {
      for (const t of Array.isArray(terminalsList) ? terminalsList : []) {
        const rawSub = t?.labels?.["pair.sub"];
        if (!rawSub) continue;
        const qualSub = qualifyPairAddr(rawSub, t.address);
        if (subAgents.some((s) => s.address === qualSub)) {
          mainAddr = t.address;
          break;
        }
      }
    }

    const mainTerm = mainAddr ? (termByAddr.get(mainAddr) ?? null) : null;
    const mainAgent = mainAddr ? (agentByAddr.get(mainAddr) ?? null) : null;
    const mainPane = mainAddr ? (paneByAddr.get(mainAddr) ?? null) : null;
    const mainSpace = mainAgent?.space ? (spaceById.get(mainAgent.space) ?? null) : null;
    const mainAgentFolder = normPath(
      pe?.owner
      || mainTerm?.lineage?.worktree_path
      || mainTerm?.foreground?.cwd
      || mainPane?.cwd
      || mainTerm?.cwd
      || mainAgent?.cwd
      || mainSpace?.folder
      || wt.mainFolder
      || mainFolder
      || "",
    );
    const mainAgentName = mainAddr ? displayNameOf(mainTerm, mainAgent, mainPane) : "";
    const primarySub = subAgents.find((s) => s.role === "sub") ?? subAgents[0] ?? null;
    const subLabel = primarySub ? `${primarySub.displayName} (${primarySub.shortId})` : "";
    const ownerBase = mainAgentFolder ? baseName(mainAgentFolder) : "";

    return {
      ...wt,
      path: wtPath,
      category: "temp",
      isTempWorktree: true,
      mainAgentFolder,
      mainAgentAddr: mainAddr,
      mainAgentName,
      mainSpaceId: mainAgent?.space ?? mainSpace?.id ?? null,
      mainSpaceName: mainSpace?.name || ownerBase || "",
      subAgentAddr: primarySub?.address ?? null,
      subAgentName: subLabel || primarySub?.displayName || "",
      subAgents,
      hasLiveSub: subAgents.some((s) => s.live),
      pairKind: pe?.kind || (subAgents.length > 0 ? "active" : "temp"),
      pairState: pe?.state || (primarySub?.live ? "worker_live" : ""),
      pairBase: pe?.base || null,
    };
  });
}

function inferCategoryMachine(repoKey, kids, explicitMachine) {
  if (explicitMachine !== undefined) return explicitMachine || null;
  for (const k of kids ?? []) {
    const m = k?.w?.machine ?? k?.wt?.machine ?? null;
    if (m) return m;
  }
  try {
    const parsed = JSON.parse(repoKey);
    if (Array.isArray(parsed) && typeof parsed[0] === "string" && parsed[0]) {
      return parsed[0];
    }
  } catch {}
  return null;
}

function repoKeyEncodesMachine(repoKey, machine) {
  if (!machine) return true;
  try {
    const parsed = JSON.parse(repoKey);
    return Array.isArray(parsed) && parsed[0] === machine;
  } catch {
    return false;
  }
}

/**
 * Splits a repo's child rows into formal vs temp sections with non-draggable category headers.
 * Single-category repos still show their header when temp rows are present (or always when requested).
 */
export function groupDiscoveredWorktreesByCategory(repoKey, kids, { showSingleFormal = false, machine } = {}) {
  const formal = kids.filter((k) => !(k.wt?.isTempWorktree || k.g?.isTempWorktree));
  const temp = kids.filter((k) => Boolean(k.wt?.isTempWorktree || k.g?.isTempWorktree));
  const link = (arr) => arr.map((k, n) => ({ ...k, tree: n === arr.length - 1 ? "└─" : "├─" }));
  if (temp.length === 0 && !showSingleFormal) return link(formal);
  const ownerMachine = inferCategoryMachine(repoKey, kids, machine);
  const catId = (cat) => (ownerMachine && !repoKeyEncodesMachine(repoKey, ownerMachine)
    ? `wt-cat:${ownerMachine}:${repoKey}:${cat}`
    : `wt-cat:${repoKey}:${cat}`);
  const out = [];
  if (formal.length > 0) {
    out.push({
      categoryHeader: true,
      category: "formal",
      virtual: true,
      tree: "├─",
      count: formal.length,
      w: { id: catId("formal"), name: "", folder: "", machine: ownerMachine, active: false, tabs: [] },
      g: { repo: repoKey, linked: true, isTempWorktree: false },
    });
    out.push(...link(formal));
  }
  if (temp.length > 0) {
    out.push({
      categoryHeader: true,
      category: "temp",
      virtual: true,
      tree: "├─",
      count: temp.length,
      w: { id: catId("temp"), name: "", folder: "", machine: ownerMachine, active: false, tabs: [] },
      g: { repo: repoKey, linked: true, isTempWorktree: true },
    });
    out.push(...link(temp));
  }
  return out;
}

/** Builds the `openOverlay` spec for closing a Pair sub-agent temporary worktree. */
export function buildTempWorktreeCloseOverlaySpec(wt, { mainSpace = null } = {}) {
  if (!wt?.path) return null;
  const targetMainFolder = normPath(wt.mainAgentFolder || wt.mainFolder || mainSpace?.folder || "");
  const mainSpaceName = wt.mainSpaceName
    || mainSpace?.name
    || (targetMainFolder ? baseName(targetMainFolder) : "")
    || "";
  const wtPath = normPath(wt.path);
  return {
    mod: "worktree",
    kind: "dialog",
    key: `wt-close-temp-${wt.machine ?? "local"}-${wtPath}`,
    width: 580,
    height: 580,
    props: {
      action: "close",
      space: null,
      worktreeSpaceId: null,
      worktreeName: tempWorktreeDisplayName(wt) || wt.name || "",
      worktreeFolder: wtPath,
      worktreeBranch: wt.detached ? "" : (wt.branch || ""),
      mainSpaceId: wt.mainSpaceId ?? mainSpace?.id ?? null,
      mainSpaceName,
      mainFolder: targetMainFolder,
      machine: wt.machine ?? null,
      isSessionWorktree: false,
      isTempWorktree: true,
      subAgentAddr: wt.subAgentAddr ?? null,
      subAgents: Array.isArray(wt.subAgents) ? wt.subAgents : [],
      mainAgentAddr: wt.mainAgentAddr ?? null,
      mainAgentName: wt.mainAgentName ?? "",
      deleteWorktree: true,
      deleteBranch: true,
    },
  };
}

/** Click handler for a temp worktree row: focus live sub/main agent, never call `space.new`. */
export function focusTempWorktree(wt, { run, openOverlay, mainSpace = null } = {}) {
  if (!wt) return false;
  const liveSub = (Array.isArray(wt.subAgents) ? wt.subAgents : []).find((s) => s.live)?.address ?? null;
  const target = liveSub || (wt.hasLiveSub ? wt.subAgentAddr : null) || wt.mainAgentAddr || null;
  if (target && typeof run === "function") {
    run("agent.focus", { terminal: target });
    return true;
  }
  const spec = buildTempWorktreeCloseOverlaySpec(wt, { mainSpace });
  if (spec && typeof openOverlay === "function") {
    openOverlay(spec);
    return true;
  }
  return false;
}

/** Builds enriched discovered map keyed by repo and publishes `space.discoveredWorktrees` if changed. */
export function buildAndPublishDiscoveredWorktrees(self, repoWorktrees, { pairEntries, agentsList, terminalsList, panesList, spacesList, mainByRepo, setShared }) {
  const enrichedByRepo = {};
  for (const [repo, entries] of Object.entries(repoWorktrees ?? {})) {
    enrichedByRepo[repo] = enrichDiscoveredWorktrees(entries, {
      pairEntries,
      agentsList,
      terminalsList,
      panesList,
      spacesList,
      mainFolder: mainByRepo?.get?.(repo)?.folder || entries?.[0]?.mainFolder || "",
    });
  }
  if (typeof setShared === "function") {
    const dSig = JSON.stringify(enrichedByRepo);
    if (dSig !== self._discoveredSig) {
      self._discoveredSig = dSig;
      setShared("space.discoveredWorktrees", enrichedByRepo);
    }
  }
  return enrichedByRepo;
}

/** Throttled refresh of `h2 pair worktrees --json` (5s cache TTL, discards bulky fields). */
export async function refreshPairWorktreesCache(self, h2Fn, cx) {
  const now = Date.now();
  if (typeof h2Fn !== "function" || (self._pairWtAt && now - self._pairWtAt < 5000)) return;
  self._pairWtAt = now;
  try {
    const r = await h2Fn(["pair", "worktrees", "--json"], { timeout: 8000 });
    if (r?.code === 0 && r?.stdout) {
      const next = parsePairWorktreesJson(r.stdout, null);
      if (JSON.stringify(self.pairWorktrees ?? []) !== JSON.stringify(next)) {
        self.pairWorktrees = next;
        cx?.notify?.();
      }
    }
  } catch {}
}

/** Renders a non-draggable category header row for formal vs temp worktrees. */
export function renderWorktreeCategoryRow(h_flex, div, { id, category, count, t, tr }) {
  const isTempCat = category === "temp";
  return h_flex().id(id).h(22).pl(26).pr(8).flex_none().gap(5).items_center().text_size(10).font_medium()
    .text_color(isTempCat ? "#f59e0b" : t.dim)
    .child(isTempCat ? tr("Sub-agent temp worktrees", "副手临时工作树") : tr("Formal worktrees", "正式工作树"))
    .child(div().text_color(t.dim).child(String(count)));
}
