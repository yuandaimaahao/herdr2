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

/** Extracts a readable error message (plus hint) from an `h2 --json` / CLI result. */
export function parseH2ErrorMessage(res, fallback = "pair unbind failed.") {
  for (const raw of [res?.stderr, res?.stdout]) {
    const s = String(raw ?? "").trim();
    if (!s) continue;
    try {
      const parsed = JSON.parse(s);
      const err = parsed?.error;
      if (err?.message) {
        return [err.message, err.hint].filter(Boolean).join(" — ");
      }
    } catch {}
  }
  return String(res?.stderr || res?.stdout || "").trim() || fallback;
}

/**
 * Returns `true` only when `pair unbind` failed because the main agent is already unbound
 * or no longer exists. Real refusals (`invalid_state`, `busy`, `internal`, etc.) return `false`.
 */
export function isNotBoundPairError(res) {
  let kind = "";
  let msg = "";
  for (const raw of [res?.stderr, res?.stdout]) {
    const s = String(raw ?? "").trim();
    if (!s) continue;
    try {
      const parsed = JSON.parse(s);
      if (parsed?.error) {
        kind = String(parsed.error.kind ?? "");
        msg = String(parsed.error.message ?? "");
        break;
      }
    } catch {}
    if (!msg) msg = s;
  }
  if (kind) return kind === "not_found";
  return /\b(not bound|already unbound|no paired|no binding|has no paired|no running terminal|not found)\b/i.test(msg);
}

/** Returns deduplicated sub-agent records including `propSubAgentAddr` if missing from `subAgents`. */
export function collectTempSubAgents(subAgents, propSubAgentAddr) {
  const out = [];
  const seen = new Set();
  for (const ag of Array.isArray(subAgents) ? subAgents : []) {
    const addr = String(ag?.address ?? "").trim();
    if (!addr || seen.has(addr)) continue;
    seen.add(addr);
    out.push(ag);
  }
  const extra = String(propSubAgentAddr ?? "").trim();
  if (extra && !seen.has(extra)) {
    out.push({ address: extra });
  }
  return out;
}

/**
 * Safely removes a leftover managed Pair/Drove temp worktree directory on local or remote OS.
 * Refuses any path that does not pass `isManagedFn`, contains `..`, equals `fallbackMain`,
 * or is a symlink / reparse point.
 */
export async function removeManagedWorktreeDir(
  execFn,
  folder,
  machine,
  fallbackMain,
  isManagedFn,
  samePathFn,
  { emptyOnly = false } = {},
) {
  const norm = normalizePath(folder);
  if (!norm || !isManagedFn(norm)) return false;
  if (/(^|\/)\.\.(\/|$)/.test(norm)) {
    throw new Error("Refusing to remove worktree path containing '..'.");
  }
  const fb = normalizePath(fallbackMain);
  if (fb && samePathFn(norm, fb)) return false;
  const opts = { on: machine || undefined };
  const isWin = /^[a-zA-Z]:[\\/]/.test(norm);

  if (isWin) {
    const winPath = norm.replace(/\//g, "\\");
    if (emptyOnly) {
      try { await execFn("cmd", ["/c", "rmdir", winPath], opts); } catch {}
      return true;
    }
    const psPath = winPath.replace(/'/g, "''");
    const cmd = `if (Test-Path -LiteralPath '${psPath}') { $i = Get-Item -LiteralPath '${psPath}' -Force; if ($i.Attributes -band [IO.FileAttributes]::ReparsePoint) { exit 42 }; Remove-Item -LiteralPath '${psPath}' -Recurse -Force }`;
    const r = await execFn("powershell", ["-NoProfile", "-NonInteractive", "-Command", cmd], opts);
    if (r?.code === 42) {
      throw new Error("Refusing to remove symlinked worktree path.");
    }
    if (r && r.code !== 0) {
      throw new Error(String(r.stderr || r.stdout || "Failed to remove leftover temp worktree directory.").trim());
    }
    return true;
  }

  if (emptyOnly) {
    try { await execFn("rmdir", ["--", norm], opts); } catch {}
    return true;
  }
  const sym = await execFn("test", ["-L", norm], opts);
  if (sym?.code === 0) {
    throw new Error("Refusing to remove symlinked worktree path.");
  }
  const rm = await execFn("rm", ["-rf", "--", norm], opts);
  if (rm && rm.code !== 0) {
    throw new Error(String(rm.stderr || rm.stdout || "Failed to remove leftover temp worktree directory.").trim());
  }
  return true;
}
