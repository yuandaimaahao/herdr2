// Pure state, prompt, catalog, and launch-command helpers for the Worktree Merge dialog.
// Kept free of GPUI / herdr imports for direct Bun unit testing.

import { DEFAULT_ACP_ALIAS, isNoiseModelId } from "@herdr/shared/agent_catalog.js";

export const ACP_PRESETS = [
  "claude", "codex", "agy", "cursor", "grok", "opencode", "qwen", "kimi",
  "copilot", "hermes", "glm", "zcode", "pi", "trae", "qodercn", "codebuddy", "dsh",
];

export const ACP_PRESET_SET = new Set(ACP_PRESETS);

export const ACP_ALIAS = { ...DEFAULT_ACP_ALIAS };

export const EFFORT_ORDER = ["off", "low", "medium", "high", "xhigh", "max"];

export function effortLabels(tr) {
  return {
    "": tr("Default", "默认"),
    off: tr("Off", "关闭"),
    low: tr("Low", "低"),
    medium: tr("Med", "中"),
    high: tr("High", "高"),
    xhigh: tr("XHigh", "超高"),
    max: tr("Max", "最高"),
  };
}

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

export function shortAgentId(addr) {
  const s = String(addr ?? "").trim();
  const idx = s.lastIndexOf("/");
  return idx >= 0 ? s.slice(idx + 1) : s;
}

export function stripEffortSuffix(modelId) {
  return String(modelId ?? "").replace(/-(low|medium|high|xhigh|max)$/i, "");
}

export function canonicalPresetKey(rawKey) {
  const low = String(rawKey ?? "").trim().toLowerCase();
  if (!low) return "";
  return ACP_ALIAS[low] ?? low;
}

export function presetSupportsAcp(presetKey) {
  return ACP_PRESET_SET.has(canonicalPresetKey(presetKey));
}

export function availablePresets(knownList) {
  const list = Array.isArray(knownList) ? knownList : [];
  const installed = [];
  const others = [];
  const seen = new Set();

  for (const a of list) {
    if (!a?.key) continue;
    const rawKey = String(a.key).trim().toLowerCase();
    const mapped = canonicalPresetKey(rawKey);
    if (!mapped || seen.has(mapped)) continue;
    seen.add(mapped);
    const entry = {
      key: mapped,
      rawKey,
      label: String(a.name || mapped),
      run: Array.isArray(a.run) && a.run.length > 0 ? a.run : [rawKey],
      icon: a.icon ?? null,
      tint: Boolean(a.tint),
      installed: Boolean(a.installed),
      canAcp: presetSupportsAcp(mapped),
    };
    if (entry.installed) installed.push(entry);
    else others.push(entry);
  }

  for (const k of ACP_PRESETS) {
    if (seen.has(k)) continue;
    seen.add(k);
    others.push({
      key: k,
      rawKey: k,
      label: k,
      run: [k],
      icon: null,
      tint: false,
      installed: list.length === 0,
      canAcp: true,
    });
  }

  return { installed, others, all: [...installed, ...others] };
}

export function catalogForPreset(agentCatalog, presetKey, selectedModel = "") {
  const key = canonicalPresetKey(presetKey);
  const entry = agentCatalog && typeof agentCatalog === "object" ? (agentCatalog[key] ?? null) : null;
  const rawModels = entry?.rawModels ?? entry?.models ?? [];
  const modelEfforts = entry?.modelEfforts ?? {};
  const models = [];
  const seen = new Set();
  for (const raw of rawModels) {
    if (!raw || isNoiseModelId(raw)) continue;
    if (key === "agy") {
      const base = stripEffortSuffix(raw);
      const candidate = Object.prototype.hasOwnProperty.call(modelEfforts, base) ? base : raw;
      if (!seen.has(candidate)) {
        seen.add(candidate);
        models.push(candidate);
      }
    } else if (!seen.has(raw)) {
      seen.add(raw);
      models.push(raw);
    }
  }
  const defaultModel = entry?.defaultModel && !isNoiseModelId(entry.defaultModel)
    ? (key === "agy" && Object.prototype.hasOwnProperty.call(modelEfforts, stripEffortSuffix(entry.defaultModel))
        ? stripEffortSuffix(entry.defaultModel)
        : entry.defaultModel)
    : "";
  const selectedBase = selectedModel ? (key === "agy" ? stripEffortSuffix(selectedModel) : selectedModel) : defaultModel;
  const matchedEfforts = selectedBase
    ? (modelEfforts[selectedBase] ?? modelEfforts[selectedBase.toLowerCase()])
    : null;
  const perModelEffs = Array.isArray(matchedEfforts)
    ? matchedEfforts.map((e) => String(e).toLowerCase()).filter((e) => e && e !== "default")
    : [];
  const rawEffs = perModelEffs.length > 0
    ? perModelEffs
    : (entry?.efforts?.length > 0 ? entry.efforts : ["low", "medium", "high"]);
  const efforts = [...new Set(rawEffs)].sort((a, b) => {
    const ia = EFFORT_ORDER.indexOf(a);
    const ib = EFFORT_ORDER.indexOf(b);
    return (ia === -1 ? 99 : ia) - (ib === -1 ? 99 : ib);
  });
  return {
    key,
    models,
    rawModels,
    defaultModel,
    efforts,
    defaultEffort: entry?.defaultEffort ?? "",
    modelEfforts,
  };
}

export function resolveEffectiveModel(agentCatalog, presetKey, selectedModel, selectedEffort) {
  const cat = catalogForPreset(agentCatalog, presetKey, selectedModel);
  const eff = String(selectedEffort ?? "").trim().toLowerCase();
  const model = String(selectedModel ?? "").trim();
  if (!model) {
    if (cat.key === "agy" && eff && cat.defaultModel) {
      const combined = `${cat.defaultModel}-${eff}`;
      if (cat.rawModels.includes(combined)) return combined;
    }
    return "";
  }
  if (cat.key === "agy") {
    if (eff) {
      const combined = `${model}-${eff}`;
      if (cat.rawModels.includes(combined)) return combined;
    }
    if (!cat.rawModels.includes(model)) {
      const pref = cat.defaultEffort ? `${model}-${cat.defaultEffort}` : "";
      if (pref && cat.rawModels.includes(pref)) return pref;
      const firstMatch = cat.rawModels.find((m) => m.startsWith(`${model}-`));
      if (firstMatch) return firstMatch;
    }
  }
  return model;
}

function machineOfAddress(addr) {
  const s = String(addr ?? "").trim();
  const idx = s.indexOf("/");
  return idx > 0 ? s.slice(0, idx) : null;
}

function isSubOrWorkerRecord(rec) {
  if (!rec) return false;
  const labels = rec.labels ?? {};
  const pairRole = labels["pair.role"];
  if (pairRole === "sub" || pairRole === "reviewer" || pairRole === "explorer") return true;
  if (labels["drove.worker"] || labels["drove.run"]) return true;
  const lk = String(rec.lineage?.kind ?? "").toLowerCase().replace("_", "-");
  if (lk === "side-chat") return true;
  return false;
}

/**
 * Resolves live agents running inside the main workspace (excluding the source worktree itself,
 * trashed agents, side-chats, and Pair/Drove worker sub-agents).
 */
export function resolveMainWorkspaceAgents({
  mainSpaceId = null,
  mainFolder = "",
  worktreeFolder = "",
  worktreeSpaceId = null,
  machine = null,
  agentsList = [],
  terminalsList = [],
  panesList = [],
  spacesList = [],
} = {}) {
  const normMain = normalizePath(mainFolder);
  const normWt = normalizePath(worktreeFolder);
  const wantMachine = typeof machine === "string" && machine.trim() ? machine.trim() : null;

  const termByAddr = new Map();
  for (const t of Array.isArray(terminalsList) ? terminalsList : []) {
    if (t?.address) termByAddr.set(t.address, t);
  }
  const paneByAddr = new Map();
  for (const p of Array.isArray(panesList) ? panesList : []) {
    if (p?.terminal) paneByAddr.set(p.terminal, p);
  }
  const spaceById = new Map();
  for (const s of Array.isArray(spacesList) ? spacesList : []) {
    if (s?.id) spaceById.set(s.id, s);
  }

  let effectiveMainSpaceId = mainSpaceId;
  if (!effectiveMainSpaceId && normMain) {
    for (const s of Array.isArray(spacesList) ? spacesList : []) {
      if (!s?.id || s.id === worktreeSpaceId) continue;
      const sm = typeof s.machine === "string" && s.machine.trim() ? s.machine.trim() : null;
      if (sm !== wantMachine) continue;
      if (samePath(s.folder, normMain)) {
        effectiveMainSpaceId = s.id;
        break;
      }
    }
  }

  const out = [];
  const seen = new Set();

  for (const a of Array.isArray(agentsList) ? agentsList : []) {
    const addr = a?.address;
    if (!addr || seen.has(addr)) continue;
    const rec = termByAddr.get(addr) ?? null;
    if (rec?.labels?.["herdr.trashed"] || rec?.state === "finished") continue;
    if (isSubOrWorkerRecord(rec)) continue;

    // Exclude agents that belong to the source worktree space or run inside the source worktree folder.
    if (worktreeSpaceId && a.space === worktreeSpaceId) continue;
    const pInfo = paneByAddr.get(addr) ?? null;
    const agentCwd = normalizePath(rec?.foreground?.cwd || pInfo?.cwd || rec?.cwd || a.cwd || "");
    const recWtPath = normalizePath(rec?.lineage?.worktree_path);
    if (normWt && (samePath(agentCwd, normWt) || (agentCwd && agentCwd.startsWith(`${normWt}/`)) || samePath(recWtPath, normWt))) {
      continue;
    }
    // Also exclude agents that are running in another isolated session worktree.
    if (recWtPath && !rec?.lineage?.worktree_merged && !samePath(recWtPath, normMain)) {
      continue;
    }

    const sp = a.space ? spaceById.get(a.space) : null;
    const aMachine = (typeof sp?.machine === "string" && sp.machine.trim())
      ? sp.machine.trim()
      : machineOfAddress(addr);
    if (aMachine !== wantMachine) continue;

    const matchesBySpace = Boolean(effectiveMainSpaceId && a.space === effectiveMainSpaceId);
    const matchesByFolder = Boolean(
      normMain && (
        samePath(agentCwd, normMain)
        || (agentCwd && agentCwd.startsWith(`${normMain}/`))
        || samePath(sp?.folder, normMain)
      ),
    );
    if (!matchesBySpace && !matchesByFolder) continue;

    seen.add(addr);
    const isAcp = Boolean(a.acp || rec?.acp || /(^|\/)a[0-9a-z]+$/i.test(addr));
    const custom = a.custom_name || rec?.labels?.["herdr.name"] || pInfo?.custom_name || "";
    const semantic = a.semantic_title || rec?.semantic_title || "";
    const progName = a.program?.name || rec?.program?.name || a.app || rec?.agent || "";
    const rawTitle = a.title || rec?.title || "";
    const displayName = String(custom || semantic || (rawTitle && rawTitle !== addr ? rawTitle : "") || progName || addr).trim();
    const shortId = shortAgentId(addr);
    const label = displayName !== shortId && displayName !== addr ? `${displayName} (${shortId})` : displayName;
    const rawStatus = a.manual_status || a.status || (typeof rec?.status === "string" ? rec.status : rec?.status?.state) || "idle";
    const status = rawStatus === "starting" ? "working" : (rawStatus === "error" ? "blocked" : rawStatus);

    out.push({
      address: addr,
      shortId,
      displayName,
      label,
      kind: isAcp ? "acp" : "cli",
      status,
      working: status === "working",
      program: a.program ?? rec?.program ?? null,
      cwd: agentCwd,
      spaceId: a.space ?? null,
    });
  }

  const statusOrder = { idle: 0, done: 1, working: 2, blocked: 3 };
  out.sort((x, y) => {
    const sx = statusOrder[x.status] ?? 4;
    const sy = statusOrder[y.status] ?? 4;
    if (sx !== sy) return sx - sy;
    return x.address < y.address ? -1 : x.address > y.address ? 1 : 0;
  });
  return out;
}

/**
 * Resolves live/ended agents belonging to one or more child worktrees so cleanup can
 * remove them directly (without sending them to the recycle bin).
 */
export function resolveWorktreeAgents({
  worktreeSpaceId = null,
  worktreeFolder = "",
  worktrees = null,
  machine = null,
  agentsList = [],
  terminalsList = [],
  panesList = [],
  spacesList = [],
  excludeAddresses = [],
} = {}) {
  const targets = Array.isArray(worktrees) && worktrees.length > 0
    ? worktrees.map((w) => ({
        spaceId: w?.worktreeSpaceId ?? w?.spaceId ?? null,
        folder: normalizePath(w?.worktreeFolder || w?.folder || ""),
      }))
    : [{ spaceId: worktreeSpaceId ?? null, folder: normalizePath(worktreeFolder) }];
  const validTargets = targets.filter((t) => Boolean(t.spaceId || t.folder));
  if (validTargets.length === 0) return [];

  const wantMachine = typeof machine === "string" && machine.trim() ? machine.trim() : null;
  const excluded = new Set(Array.isArray(excludeAddresses) ? excludeAddresses.filter(Boolean) : []);
  const termByAddr = new Map();
  for (const t of Array.isArray(terminalsList) ? terminalsList : []) {
    if (t?.address) termByAddr.set(t.address, t);
  }
  const paneByAddr = new Map();
  const paneSpaceByAddr = new Map();
  const spaceByTab = new Map();
  const spaceById = new Map();
  for (const s of Array.isArray(spacesList) ? spacesList : []) {
    if (!s?.id) continue;
    spaceById.set(s.id, s);
    for (const tb of s.tabs ?? []) {
      if (tb?.id) spaceByTab.set(tb.id, s.id);
    }
  }
  for (const p of Array.isArray(panesList) ? panesList : []) {
    if (!p?.terminal) continue;
    paneByAddr.set(p.terminal, p);
    const sid = spaceByTab.get(p.tab);
    if (sid) paneSpaceByAddr.set(p.terminal, sid);
  }

  const matchesTarget = (spaceId, agentCwd, recWtPath) => {
    for (const tgt of validTargets) {
      if (tgt.spaceId && spaceId && spaceId === tgt.spaceId) return tgt;
      if (tgt.folder && (
        samePath(recWtPath, tgt.folder)
        || samePath(agentCwd, tgt.folder)
        || (agentCwd && agentCwd.startsWith(`${tgt.folder}/`))
      )) {
        return tgt;
      }
    }
    return null;
  };

  const out = [];
  const seen = new Set();
  const consider = (addr, agentRec, termRec) => {
    if (!addr || seen.has(addr) || excluded.has(addr)) return;
    if (termRec?.labels?.["herdr.trashed"]) return;
    if (isSubOrWorkerRecord(termRec)) return;

    const pInfo = paneByAddr.get(addr) ?? null;
    const spaceId = agentRec?.space ?? paneSpaceByAddr.get(addr) ?? null;
    const sp = spaceId ? spaceById.get(spaceId) : null;
    const aMachine = (typeof sp?.machine === "string" && sp.machine.trim())
      ? sp.machine.trim()
      : machineOfAddress(addr);
    if (aMachine !== wantMachine) return;

    const agentCwd = normalizePath(termRec?.foreground?.cwd || pInfo?.cwd || termRec?.cwd || agentRec?.cwd || "");
    const recWtPath = normalizePath(termRec?.lineage?.worktree_path);
    const matched = matchesTarget(spaceId, agentCwd, recWtPath);
    if (!matched) return;

    seen.add(addr);
    const isAcp = Boolean(agentRec?.acp || termRec?.acp || /(^|\/)a[0-9a-z]+$/i.test(addr));
    const custom = agentRec?.custom_name || termRec?.labels?.["herdr.name"] || pInfo?.custom_name || "";
    const semantic = agentRec?.semantic_title || termRec?.semantic_title || "";
    const progName = agentRec?.program?.name || termRec?.program?.name || agentRec?.app || termRec?.agent || "";
    const rawTitle = agentRec?.title || termRec?.title || "";
    const displayName = String(custom || semantic || (rawTitle && rawTitle !== addr ? rawTitle : "") || progName || addr).trim();
    const shortId = shortAgentId(addr);
    out.push({
      address: addr,
      shortId,
      displayName,
      kind: isAcp ? "acp" : "cli",
      live: termRec ? termRec.state !== "finished" : true,
      spaceId,
      worktreeFolder: recWtPath || matched.folder || agentCwd,
    });
  };

  for (const a of Array.isArray(agentsList) ? agentsList : []) {
    if (a?.address) consider(a.address, a, termByAddr.get(a.address) ?? null);
  }
  for (const t of Array.isArray(terminalsList) ? terminalsList : []) {
    if (!t?.address || seen.has(t.address)) continue;
    const isAgent = Boolean(t.acp || /(^|\/)a[0-9a-z]+$/i.test(t.address) || t.program?.agent || t.lineage?.worktree_path);
    if (isAgent) consider(t.address, null, t);
  }

  out.sort((x, y) => (x.address < y.address ? -1 : x.address > y.address ? 1 : 0));
  return out;
}

/** Formats the CLI command to permanently terminate and remove a worktree agent (bypassing recycle bin). */
export function formatRemoveAgentCommand(addr) {
  const target = String(addr ?? "").trim();
  if (!target) return "";
  return `h2 kill "${target}" 2>/dev/null; h2 rm "${target}"`;
}

function buildCleanupLines({
  items,
  cleanupAgents = [],
  isTempWorktree = false,
  mainAgentAddr = null,
  isZh = false,
}) {
  const uniqueAgents = [];
  const seenAddr = new Set();
  for (const ag of Array.isArray(cleanupAgents) ? cleanupAgents : []) {
    const addr = String(ag?.address ?? ag ?? "").trim();
    if (!addr || seenAddr.has(addr)) continue;
    seenAddr.add(addr);
    uniqueAgents.push(typeof ag === "string" ? { address: addr, displayName: addr } : { ...ag, address: addr });
  }
  const cmds = uniqueAgents.map((ag) => formatRemoveAgentCommand(ag.address)).filter(Boolean);
  const spaceIds = [...new Set(items.map((it) => it.worktreeSpaceId).filter(Boolean))];
  const unbindCmd = isTempWorktree && mainAgentAddr ? `h2 pair unbind --main "${mainAgentAddr}"` : "";

  if (isZh) {
    const parts = [];
    if (unbindCmd) parts.push(`先执行 \`${unbindCmd}\` 解绑 Pair`);
    if (uniqueAgents.length > 0) {
      const idList = uniqueAgents.map((ag) => ag.address).join("、");
      parts.push(`${unbindCmd ? "再" : "先"}彻底移除对应的智能体（${idList}，直接删除不进回收站）：依次执行 ${cmds.map((c) => `\`${c}\``).join("；")}`);
    }
    if (spaceIds.length > 0) {
      parts.push(`如对应子工作区仍有残留壳终端未关闭，可执行 ${spaceIds.map((id) => `\`herdr2 do space.close --id "${id}" --confirmed true\``).join("、")}`);
    }
    if (items.length === 1) {
      const it = items[0];
      const brPart = it.wtBranch && it.wtBranch !== "(detached)"
        ? `并删除已合入的本地分支（\`git branch -d "${it.wtBranch}"\`）`
        : "";
      parts.push(`再移除该${isTempWorktree ? "临时" : "子"} Worktree（${it.wtPath ? `git worktree remove "${it.wtPath}"` : "git worktree remove"}）${brPart}`);
    } else {
      const rmList = items.map((it) => `${it.wtPath ? `git worktree remove "${it.wtPath}"` : "git worktree remove"}${it.wtBranch && it.wtBranch !== "(detached)" ? ` && git branch -d "${it.wtBranch}"` : ""}`);
      parts.push(`再依次移除每个已合入的子 Worktree 并删除对应本地分支：${rmList.map((c) => `\`${c}\``).join("；")}`);
    }
    return `4. 确认合入已提交且验证通过后，${parts.join("；")}。`;
  }

  const parts = [];
  if (unbindCmd) parts.push(`first unbind the pair sub-agent via \`${unbindCmd}\``);
  if (uniqueAgents.length > 0) {
    const idList = uniqueAgents.map((ag) => ag.address).join(", ");
    parts.push(`${unbindCmd ? "then" : "first"} permanently remove the corresponding agent(s) (${idList}, bypassing the recycle bin) by running ${cmds.map((c) => `\`${c}\``).join("; ")}`);
  }
  if (spaceIds.length > 0) {
    parts.push(`if any child workspace still has lingering shell tabs, close it via ${spaceIds.map((id) => `\`herdr2 do space.close --id "${id}" --confirmed true\``).join(", ")}`);
  }
  if (items.length === 1) {
    const it = items[0];
    const brPart = it.wtBranch && it.wtBranch !== "(detached)"
      ? ` and delete the merged branch (\`git branch -d "${it.wtBranch}"\`)`
      : "";
    parts.push(`then clean up the ${isTempWorktree ? "temporary" : "child"} worktree (${it.wtPath ? `git worktree remove "${it.wtPath}"` : "git worktree remove"})${brPart}`);
  } else {
    const rmList = items.map((it) => `${it.wtPath ? `git worktree remove "${it.wtPath}"` : "git worktree remove"}${it.wtBranch && it.wtBranch !== "(detached)" ? ` && git branch -d "${it.wtBranch}"` : ""}`);
    parts.push(`then remove each merged child worktree and delete its local branch: ${rmList.map((c) => `\`${c}\``).join("; ")}`);
  }
  return `4. Once the merge is committed and verified, ${parts.join("; ")}.`;
}

/**
 * Generates the merge prompt delivered to the main-workspace agent (single or batch worktrees).
 */
export function buildWorktreeMergePrompt({
  worktreeBranch = "",
  worktreeFolder = "",
  worktreeName = "",
  worktreeSpaceId = null,
  worktrees = null,
  cleanupAgents = [],
  mainFolder = "",
  mainBranch = "",
  cleanupAfterMerge = false,
  isTempWorktree = false,
  mainAgentAddr = null,
  wtHeadCommit = "",
  extraNote = "",
  isZh = false,
} = {}) {
  const mainPath = normalizePath(mainFolder);
  const targetBranch = String(mainBranch || "").trim();
  const note = String(extraNote || "").trim();

  const rawItems = Array.isArray(worktrees) && worktrees.length > 0
    ? worktrees
    : [{ worktreeBranch, worktreeFolder, worktreeName, worktreeSpaceId }];
  const items = rawItems.map((w) => {
    const wtBranch = String(w?.worktreeBranch || w?.branch || "").trim();
    const wtPath = normalizePath(w?.worktreeFolder || w?.folder || "");
    const wtLabel = wtBranch || String(w?.worktreeName || w?.label || "").trim() || folderBaseName(wtPath) || "worktree";
    return {
      wtBranch,
      wtPath,
      wtLabel,
      worktreeSpaceId: w?.worktreeSpaceId ?? w?.spaceId ?? null,
    };
  });

  if (items.length > 1) {
    const cleanupStep = cleanupAfterMerge
      ? buildCleanupLines({ items, cleanupAgents, isZh })
      : isZh
        ? `4. 合入完成后请保留这些子 Worktree 目录、原分支及对应智能体，不要自动删除。`
        : `4. Keep all child worktree directories, branches, and agents intact after merging (do not delete them).`;

    if (isZh) {
      const listLines = items.map((it, idx) =>
        `  ${idx + 1}. ${it.wtLabel}${it.wtBranch && it.wtBranch !== it.wtLabel ? `（分支：${it.wtBranch}）` : ""}${it.wtPath ? ` — 目录：${it.wtPath}` : ""}`,
      );
      const lines = [
        `请在当前主工作区依次完成以下 ${items.length} 个子 Worktree 的代码合入任务：`,
        ...listLines,
        ...(mainPath ? [`- 主工作区目录：${mainPath}`] : []),
        ...(targetBranch ? [`- 主工作区当前分支：${targetBranch}`] : []),
        ``,
        `执行步骤与要求：`,
        `1. 依次检查每个子 Worktree 和主工作区的 git status。若某个子 Worktree 有未提交改动，请先审查并在其对应分支上整理提交；主工作区若有未提交改动，不要贸然丢弃。`,
        `2. 确认主工作区位于目标分支${targetBranch ? `（${targetBranch}）` : ""}后，按顺序将上述子 Worktree 分支逐个合入主工作区当前分支。若出现合并冲突，请结合各方意图谨慎解决并确保逻辑完整。`,
        `3. 全部合入完成后检查 git diff / git log，并按需运行相关构建或测试进行统一验证。`,
        cleanupStep,
        `5. 最后逐项汇报每个子 Worktree 的合入提交摘要、解决的冲突（如有）、验证结果以及清理情况。`,
      ];
      if (note) lines.push(``, `附加说明：`, note);
      return lines.join("\n");
    }

    const listLines = items.map((it, idx) =>
      `  ${idx + 1}. ${it.wtLabel}${it.wtBranch && it.wtBranch !== it.wtLabel ? ` (branch: ${it.wtBranch})` : ""}${it.wtPath ? ` — path: ${it.wtPath}` : ""}`,
    );
    const lines = [
      `Please merge the following ${items.length} child Git worktrees into this main workspace:`,
      ...listLines,
      ...(mainPath ? [`- Main workspace path: ${mainPath}`] : []),
      ...(targetBranch ? [`- Main workspace branch: ${targetBranch}`] : []),
      ``,
      `Steps & requirements:`,
      `1. Inspect \`git status\` in each child worktree and the main workspace. If any child worktree has uncommitted changes, review and commit them cleanly on that worktree branch first; do not discard uncommitted work in the main workspace.`,
      `2. Verify the main workspace is on the intended target branch${targetBranch ? ` (${targetBranch})` : ""} and merge each child worktree branch in order. Carefully resolve any merge conflicts while preserving all intended changes.`,
      `3. After all merges land, review \`git diff\` / \`git log\` and run relevant build or test checks to verify everything together.`,
      cleanupStep,
      `5. Summarize the merged commits, resolved conflicts (if any), verification results, and cleanup status for each worktree.`,
    ];
    if (note) lines.push(``, `Additional instructions:`, note);
    return lines.join("\n");
  }

  const { wtBranch, wtPath, wtLabel } = items[0];
  const isDetached = !wtBranch || wtBranch === "(detached)";
  const commitRef = String(wtHeadCommit || "").trim();
  const mergeTargetRef = isDetached
    ? (commitRef || "HEAD")
    : wtBranch;
  const kindZh = isTempWorktree ? "临时工作树" : "子 Worktree";
  const kindZhSp = isTempWorktree ? "临时工作树" : "子 Worktree ";
  const kindEn = isTempWorktree ? "temporary worktree" : "child worktree";
  const cleanupStep = cleanupAfterMerge
    ? buildCleanupLines({ items, cleanupAgents, isTempWorktree, mainAgentAddr, isZh })
    : isZh
      ? `4. 合入完成后请保留该${kindZhSp}目录、原分支及对应智能体，不要自动删除。`
      : `4. Keep the ${kindEn} directory, branch, and agent(s) intact after merging (do not delete them).`;

  if (isZh) {
    const refDesc = isDetached
      ? `游离 HEAD${commitRef ? `（${commitRef}）` : ""}${wtPath ? ` — 目录：${wtPath}` : ""}`
      : `${wtLabel}${wtBranch !== wtLabel ? `（分支：${wtBranch}）` : ""}`;
    const mergeStep = isDetached
      ? `2. 确认主工作区位于目标分支${targetBranch ? `（${targetBranch}）` : ""}后，将${kindZh}提交 ${commitRef || `$(git -C "${wtPath}" rev-parse HEAD)`} 合入（或 cherry-pick）到当前工作树。若出现合并冲突，请结合两边意图谨慎解决并确保逻辑完整。`
      : `2. 确认主工作区位于目标分支${targetBranch ? `（${targetBranch}）` : ""}后，将${kindZhSp}分支（${mergeTargetRef}）合入主工作区当前分支。若出现合并冲突，请结合两边意图谨慎解决并确保逻辑完整。`;
    const lines = [
      `请在当前${isTempWorktree ? "上级/主 Agent 工作树" : "主工作区"}完成${kindZh}的代码合入任务：`,
      `- ${kindZhSp}名称/引用：${refDesc}`,
      ...(wtPath ? [`- ${kindZhSp}目录：${wtPath}`] : []),
      ...(mainPath ? [`- 目标工作树目录：${mainPath}`] : []),
      ...(targetBranch ? [`- 目标工作树当前分支：${targetBranch}`] : []),
      ``,
      `执行步骤与要求：`,
      `1. 先检查${kindZh}（${wtPath ? `git -C "${wtPath}" status --short` : "git status"}）和目标工作树的 git status。若${kindZhSp}中有未提交改动，请先审查并整理提交；目标工作树若有未提交改动，不要贸然丢弃。`,
      mergeStep,
      `3. 合入完成后检查 git diff / git log，并按需运行相关构建或测试进行验证。`,
      cleanupStep,
      `5. 最后汇报合入的提交摘要、解决的冲突（如有）以及验证结果。`,
    ];
    if (note) {
      lines.push(``, `附加说明：`, note);
    }
    return lines.join("\n");
  }

  const refDescEn = isDetached
    ? `detached HEAD${commitRef ? ` (${commitRef})` : ""}${wtPath ? ` — path: ${wtPath}` : ""}`
    : `${wtLabel}${wtBranch !== wtLabel ? ` (branch: ${wtBranch})` : ""}`;
  const mergeStepEn = isDetached
    ? `2. Verify the target worktree is on the intended branch${targetBranch ? ` (${targetBranch})` : ""} and merge (or cherry-pick) commit \`${commitRef || (wtPath ? `$(git -C "${wtPath}" rev-parse HEAD)` : "HEAD")}\` from the ${kindEn}. Carefully resolve any merge conflicts while preserving both sides' intent.`
    : `2. Verify the target worktree is on the intended branch${targetBranch ? ` (${targetBranch})` : ""} and merge branch \`${mergeTargetRef}\` into it. Carefully resolve any merge conflicts while preserving both sides' intent.`;
  const lines = [
    `Please merge the ${kindEn} into this ${isTempWorktree ? "parent/main agent worktree" : "main workspace"}:`,
    `- ${isTempWorktree ? "Temporary" : "Child"} worktree / ref: ${refDescEn}`,
    ...(wtPath ? [`- ${isTempWorktree ? "Temporary" : "Child"} worktree path: ${wtPath}`] : []),
    ...(mainPath ? [`- Target worktree path: ${mainPath}`] : []),
    ...(targetBranch ? [`- Target worktree branch: ${targetBranch}`] : []),
    ``,
    `Steps & requirements:`,
    `1. Inspect \`git status\` in both the ${kindEn} (${wtPath ? `git -C "${wtPath}" status --short` : kindEn}) and the target worktree. If the ${kindEn} has uncommitted changes, review and commit them cleanly first; do not discard uncommitted work in the target worktree.`,
    mergeStepEn,
    `3. Review the merged \`git diff\` / \`git log\` and run relevant build or test checks to verify the merge.`,
    cleanupStep,
    `5. Summarize the merged commits, any resolved conflicts, and verification results.`,
  ];
  if (note) {
    lines.push(``, `Additional instructions:`, note);
  }
  return lines.join("\n");
}

/**
 * Builds the `tab.new` arguments to launch a new merge agent inside the main workspace.
 * Always forces `worktree: "off"` so global auto/always worktree settings never spawn
 * another isolated worktree for the merge agent.
 */
export function buildNewAgentTabArgs({
  mainSpaceId = null,
  mainFolder = "",
  preset,
  runtimeMode = "acp",
  agentCatalog = {},
  model = "",
  effort = "",
  prompt = "",
  worktreeName = "",
  worktreeBranch = "",
  batchCount = 0,
  isZh = false,
} = {}) {
  if (!preset?.key) return null;
  const acpMode = runtimeMode === "acp" && presetSupportsAcp(preset.key);
  const effectiveModel = resolveEffectiveModel(agentCatalog, preset.key, model, effort);
  const effectiveEffort = String(effort ?? "").trim();
  const shortTarget = String(worktreeBranch || worktreeName || "worktree").trim();
  const tabName = batchCount > 1
    ? (isZh ? `合入全部 (${batchCount})` : `Merge all (${batchCount})`)
    : (isZh ? `合入: ${shortTarget}` : `Merge: ${shortTarget}`);
  const folder = normalizePath(mainFolder);

  if (acpMode) {
    const agentKey = canonicalPresetKey(preset.key);
    const args = {
      acp: true,
      agent: agentKey,
      name: tabName,
      worktree: "off",
      focus: true,
    };
    if (mainSpaceId) args.space = mainSpaceId;
    if (folder) args.folder = folder;
    if (prompt) args.task = prompt;
    if (effectiveModel) args.model = effectiveModel;
    if (effectiveEffort) args.effort = effectiveEffort;
    return { acpMode: true, args, effectiveModel, effectiveEffort };
  }

  const baseRun = Array.isArray(preset.run) && preset.run.length > 0 ? preset.run : [preset.rawKey || preset.key];
  const runArgv = preset.key === "cursor" && baseRun[0] === "agent"
    ? ["cursor-agent", ...baseRun.slice(1)]
    : baseRun;
  const args = {
    name: tabName,
    argv: runArgv,
    worktree: "off",
    focus: true,
  };
  if (mainSpaceId) args.space = mainSpaceId;
  if (folder) args.folder = folder;
  if (prompt) args.task = prompt;
  if (effectiveModel) args.model = effectiveModel;
  if (effectiveEffort) args.effort = effectiveEffort;
  return { acpMode: false, args, effectiveModel, effectiveEffort };
}
